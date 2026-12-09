//! Native workspace backed directly by the published rpi-extcore service.
use crate::runtime::RuntimeError;
use async_stream::try_stream;
use futures_util::StreamExt;
use rpi_extcore::{
    events::{self, StreamItem},
    registry::Registry,
    reply::{IntoReply, ReplyKind},
    service::{self, BackendConfig, Service},
    workspace,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::pin::Pin;
use std::{
    collections::HashMap,
    ffi::OsString,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use work_node_api::api::{
    AuthState, AuthStatus, Capabilities, Diff, FileContent, FileListing, GitStatus, Health,
    History, HostResponse, ModelDescriptor, Project, ProjectFolder, ProjectFolders,
    QueueCancellation, QueueMutation, QueueSnapshot, RuntimeState, SessionActivity, SessionBranch,
    SessionMutation, SessionPreferences, SessionSummary, Snapshot, ToolCatalog, WireEvent,
    payload_with_type,
};
use work_node_api::{AgentDescriptor, CapabilitySet, TransportIdentity};
mod access;
mod agents;
mod api;
mod authoring;
mod command_allowlist;
mod components;
mod configuration;
mod directory;
mod migration;
pub mod operations;
mod package_cli;
mod packages;
mod portal;
mod project_file_save;
mod project_git;
mod providers;
mod resources;
mod slash;
mod usage;
use migration::{load_aliases, migrate_registries};

#[derive(Debug, thiserror::Error)]
pub enum LocalError {
    #[error("local workspace I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("authoring filesystem operation failed; retain editor/recovery bytes: {0}")]
    AuthoringIo(#[source] std::io::Error),
    #[error("invalid local workspace data: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid local workspace input: {0}")]
    InvalidInput(String),
    #[error("local workspace item not found: {0}")]
    NotFound(String),
    #[error("project is already registered: {0}")]
    DuplicateProject(String),
    #[error("native service initialization failed: {0}")]
    Initialization(String),
    #[error("native service returned {kind:?}: {message}")]
    Service { kind: ReplyKind, message: String },
    #[error("native operation is unsupported: {0}")]
    Unsupported(String),
    /// Controlled public diagnostic, never upstream stderr or credentials.
    #[error("portal operation unavailable: {0}")]
    PortalUnavailable(&'static str),
    /// Controlled diagnostic for a provider read failure.
    #[error("{0}")]
    ProviderUnavailable(&'static str),
    #[error("local workspace has been shut down")]
    Shutdown,
    #[error("local workspace state lock was poisoned")]
    Poisoned,
}

/// Workspace/application errors, distinct from transport and HTTP access errors.
#[derive(Debug, thiserror::Error)]
pub enum WorkspaceError {
    #[error(transparent)]
    Local(#[from] LocalError),
    #[error(transparent)]
    Runtime(#[from] RuntimeError),
}

struct WorkspaceFileLock(std::fs::File);

impl Drop for WorkspaceFileLock {
    fn drop(&mut self) {
        // A subprocess forked by another thread may briefly inherit the descriptor.
        let _ = fs2::FileExt::unlock(&self.0);
    }
}

pub type WorkspaceEventStream =
    Pin<Box<dyn futures_core::Stream<Item = Result<WireEvent, WorkspaceError>> + Send>>;
pub use agents::PreparedAgent;

fn unsupported(operation: &str, protocol: &str) -> WorkspaceError {
    RuntimeError::Unsupported {
        operation: operation.into(),
        protocol: protocol.into(),
    }
    .into()
}

#[derive(Clone, Serialize, Deserialize)]
struct Alias {
    name: String,
    path: PathBuf,
    // Prevent older catalogues from restoring a removed registration on restart.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    removed_project_id: Option<String>,
}
struct State {
    aliases: Vec<Alias>,
    services: HashMap<String, Arc<Service>>,
    native_commands: HashMap<PathBuf, usize>,
    closed: bool,
}

impl State {
    fn registered_projects(&self) -> impl Iterator<Item = &Alias> {
        self.aliases
            .iter()
            .filter(|alias| alias.removed_project_id.is_none())
    }
}

struct NativeCommand<'a> {
    state: &'a Mutex<State>,
    root: &'a Path,
}

impl Drop for NativeCommand<'_> {
    fn drop(&mut self) {
        if let Ok(mut state) = self.state.lock()
            && let Some(count) = state.native_commands.get_mut(self.root)
        {
            *count -= 1;
            if *count == 0 {
                state.native_commands.remove(self.root);
            }
        }
    }
}
struct Inner {
    executable: PathBuf,
    runtime_launcher: Option<PathBuf>,
    data: PathBuf,
    control_root: PathBuf,
    projects_root: PathBuf,
    state: Mutex<State>,
    // Separate from Alias so existing catalogs and legacy migration stay compatible.
    project_cache: Mutex<HashMap<PathBuf, Project>>,
    control: tokio::sync::Mutex<Option<String>>,
    // Read leases permit independent projects to run concurrently. Shutdown and
    // native resource mutations take exclusive leases.
    lifecycle: Arc<tokio::sync::RwLock<()>>,
    session_dir: Option<PathBuf>,
    agents: Arc<agents::Manager>,
    authoring: tokio::sync::Mutex<()>,
    resource_workers: Arc<tokio::sync::Semaphore>,
    usage_query: tokio::sync::Mutex<()>,
    packages: tokio::sync::Mutex<()>,
    portal_install: tokio::sync::Mutex<()>,
    portal_downloads: portal::Downloads,
    providers: providers::Store,
    thinking_preference: tokio::sync::Mutex<()>,
    remote_operations: operations::RemoteOperations,
    components: work_component_api::host::Host,
}

/// A cloneable native backend. No listener, HTTP client, or realtime transport is used.
#[derive(Clone)]
pub struct LocalWorkspace {
    inner: Arc<Inner>,
}

fn local<T>(result: Result<T, LocalError>) -> Result<T, WorkspaceError> {
    result.map_err(WorkspaceError::Local)
}
fn active_project_removal() -> WorkspaceError {
    LocalError::Service {
        kind: ReplyKind::Conflict,
        message: "Wait for this project's conversations to finish before removing it.".into(),
    }
    .into()
}
fn decode<T: for<'de> Deserialize<'de>>(reply: impl IntoReply) -> Result<T, WorkspaceError> {
    let reply = reply.into_reply();
    if !matches!(
        reply.kind,
        ReplyKind::Success | ReplyKind::Created | ReplyKind::Empty
    ) {
        return Err(WorkspaceError::Local(LocalError::Service {
            kind: reply.kind,
            message: reply
                .value
                .get("error")
                .and_then(Value::as_str)
                .map_or_else(|| reply.value.to_string(), str::to_owned),
        }));
    }
    local(serde_json::from_value(reply.value).map_err(LocalError::from))
}
fn decode_tool_program<T: Serialize>(
    reply: Result<T, (ReplyKind, Value)>,
) -> Result<Value, WorkspaceError> {
    let reply = reply.and_then(|value| {
        serde_json::to_value(value).map_err(|error| {
            (
                ReplyKind::Internal,
                json!({"error": format!("tool program response serialization failed: {error}")}),
            )
        })
    });
    decode(reply)
}
fn alias_name(name: &str) -> Result<String, LocalError> {
    let name = name.trim();
    if name.is_empty() || name.chars().any(char::is_control) {
        return Err(LocalError::InvalidInput(
            "project name must be nonempty and contain no control characters".into(),
        ));
    }
    Ok(name.to_owned())
}

/// Resolve the default directory for project browsing and new projects.
/// An explicit override is authoritative: an invalid value fails startup rather
/// than silently falling back to the application data directory.
fn resolve_projects_root(data: &Path, configured: Option<OsString>) -> Result<PathBuf, LocalError> {
    let Some(configured) = configured else {
        return Ok(data.join("managed-projects"));
    };
    if configured.is_empty() {
        return Err(LocalError::InvalidInput(
            "RPI_WORK_PROJECTS_ROOT must not be empty".into(),
        ));
    }
    let path = PathBuf::from(configured);
    if !path.is_absolute() {
        return Err(LocalError::InvalidInput(
            "RPI_WORK_PROJECTS_ROOT must be an absolute directory".into(),
        ));
    }
    std::fs::create_dir_all(&path)?;
    std::fs::canonicalize(path).map_err(LocalError::from)
}
fn public_project(alias: &Alias) -> Result<Project, LocalError> {
    let core = workspace::Project::new(&alias.path)?;
    Ok(Project {
        id: core.id,
        name: alias.name.clone(),
        path: core.path,
    })
}

struct CreatedDirectory {
    path: PathBuf,
    registered: bool,
}
impl Drop for CreatedDirectory {
    fn drop(&mut self) {
        if !self.registered {
            // Only remove our Git metadata and an otherwise empty directory;
            // never recursively delete files another actor may have added.
            let _ = std::fs::remove_dir_all(self.path.join(".git"));
            let _ = std::fs::remove_dir(&self.path);
        }
    }
}

// Match the remote workspace's async façade, even for synchronous local operations,
// preserving execution on poll rather than performing work when creating the future.
#[allow(clippy::unused_async, clippy::unused_async_trait_impl)]
impl LocalWorkspace {
    pub fn new(executable: PathBuf, data: PathBuf) -> Result<Self, WorkspaceError> {
        Self::with_session_dir(executable, data, None)
    }

    /// The configured executable used by this local workspace.
    #[must_use]
    pub fn runtime_executable(&self) -> &Path {
        &self.inner.executable
    }

    /// Override the host transcript directory (useful for isolated installations
    /// and smoke tests). None preserves access to legacy native transcripts.
    pub fn with_session_dir(
        executable: PathBuf,
        data: PathBuf,
        session_dir: Option<PathBuf>,
    ) -> Result<Self, WorkspaceError> {
        Self::with_session_dir_and_projects_root(
            executable,
            data,
            session_dir,
            std::env::var_os("RPI_WORK_PROJECTS_ROOT"),
            None,
        )
    }

    /// Use a frontend-owned native launcher for the workspace service.
    /// Runtime information and unrelated subprocesses still use the selected executable.
    pub fn with_runtime_launcher(
        executable: PathBuf,
        data: PathBuf,
        launcher: PathBuf,
    ) -> Result<Self, WorkspaceError> {
        Self::with_session_dir_and_projects_root(
            executable,
            data,
            None,
            std::env::var_os("RPI_WORK_PROJECTS_ROOT"),
            Some(launcher),
        )
    }

    fn with_session_dir_and_projects_root(
        executable: PathBuf,
        data: PathBuf,
        session_dir: Option<PathBuf>,
        projects_root: Option<OsString>,
        runtime_launcher: Option<PathBuf>,
    ) -> Result<Self, WorkspaceError> {
        local((|| {
            std::fs::create_dir_all(&data)?;
            let data = std::fs::canonicalize(data)?;
            std::fs::create_dir_all(data.join("rpc"))?;
            let aliases = load_aliases(&data)?;
            let projects_root = resolve_projects_root(&data, projects_root)?;
            let mut project_cache: HashMap<PathBuf, Project> =
                match std::fs::read(data.join("rpc/project-cache.json")) {
                    Ok(bytes) => serde_json::from_slice(&bytes)?,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => HashMap::new(),
                    Err(error) => return Err(error.into()),
                };
            for alias in aliases
                .iter()
                .filter(|alias| alias.removed_project_id.is_none())
            {
                if let Ok(project) = public_project(alias) {
                    project_cache.insert(alias.path.clone(), project);
                }
            }
            Self::save_project_cache(&data, &project_cache)?;
            migrate_registries(&data, &aliases)?;
            let control_root = data.join("rpc").join("control");
            std::fs::create_dir_all(&control_root)?;
            let control_root = std::fs::canonicalize(control_root)?;
            Ok(Self {
                inner: Arc::new(Inner {
                    components: work_component_api::host::Host::open(data.join("components"))
                        .map_err(LocalError::Initialization)?,
                    agents: Arc::new(agents::Manager::new(&data)?),
                    authoring: tokio::sync::Mutex::new(()),
                    resource_workers: Arc::new(tokio::sync::Semaphore::new(4)),
                    usage_query: tokio::sync::Mutex::new(()),
                    packages: tokio::sync::Mutex::new(()),
                    portal_install: tokio::sync::Mutex::new(()),
                    portal_downloads: portal::Downloads::default(),
                    providers: providers::Store::new()?,
                    thinking_preference: tokio::sync::Mutex::new(()),
                    remote_operations: operations::RemoteOperations::new().map_err(|_| {
                        LocalError::Initialization("remote operation entropy unavailable".into())
                    })?,
                    executable,
                    runtime_launcher,
                    data,
                    control_root,
                    projects_root,
                    state: Mutex::new(State {
                        aliases,
                        services: HashMap::new(),
                        native_commands: HashMap::new(),
                        closed: false,
                    }),
                    project_cache: Mutex::new(project_cache),
                    control: tokio::sync::Mutex::new(None),
                    lifecycle: Arc::new(tokio::sync::RwLock::new(())),
                    session_dir,
                }),
            })
        })())
    }

    /// Receipts belong to this owner, surviving HTTP listener and socket changes.
    #[must_use]
    pub fn remote_operations(&self) -> &operations::RemoteOperations {
        &self.inner.remote_operations
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, State>, LocalError> {
        let state = self.inner.state.lock().map_err(|_| LocalError::Poisoned)?;
        if state.closed {
            return Err(LocalError::Shutdown);
        }
        Ok(state)
    }
    fn save_aliases(&self, aliases: &[Alias]) -> Result<(), LocalError> {
        let path = self.inner.data.join("rpc/projects.json");
        let temporary = path.with_extension("json.tmp");
        std::fs::write(&temporary, serde_json::to_vec_pretty(aliases)?)?;
        std::fs::rename(temporary, path)?;
        Ok(())
    }
    fn save_project_cache(
        data: &Path,
        cache: &HashMap<PathBuf, Project>,
    ) -> Result<(), LocalError> {
        let path = data.join("rpc/project-cache.json");
        let temporary = path.with_extension("json.tmp");
        std::fs::write(&temporary, serde_json::to_vec_pretty(cache)?)?;
        std::fs::rename(temporary, path)?;
        Ok(())
    }
    fn public_project(&self, alias: &Alias) -> Result<Project, LocalError> {
        public_project(alias).or_else(|error| {
            let cache = self
                .inner
                .project_cache
                .lock()
                .map_err(|_| LocalError::Poisoned)?;
            let mut project = cache.get(&alias.path).cloned().ok_or(error)?;
            project.name.clone_from(&alias.name);
            Ok(project)
        })
    }
    fn registry_path(&self, id: &str) -> PathBuf {
        self.inner
            .data
            .join("rpc")
            .join("projects")
            .join(id)
            .join("sessions.json")
    }
    fn service_for_root(&self, root: &Path) -> Result<Arc<Service>, LocalError> {
        let project = workspace::Project::new(root)?;
        self.service_for_project(project)
    }

    fn service_for_project(&self, project: workspace::Project) -> Result<Arc<Service>, LocalError> {
        let mut state = self.lock()?;
        if let Some(service) = state.services.get(&project.id) {
            return Ok(service.clone());
        }
        if project.root != self.inner.control_root
            && state
                .aliases
                .iter()
                .any(|alias| alias.removed_project_id.as_deref() == Some(project.id.as_str()))
        {
            return Err(LocalError::NotFound(format!("project {}", project.id)));
        }
        let registry = self.registry_path(&project.id);
        std::fs::create_dir_all(registry.parent().expect("registry parent"))?;
        // Always explicit: never inherit the process's current working directory.
        let config = BackendConfig {
            project: project.root,
            projects: Vec::new(),
            projects_root: Some(self.inner.projects_root.clone()),
            rpi_bin: self
                .inner
                .runtime_launcher
                .as_ref()
                .unwrap_or(&self.inner.executable)
                .clone(),
            session_dir: self.inner.session_dir.clone(),
            registry,
        };
        let service =
            Service::new(config).map_err(|e| LocalError::Initialization(e.to_string()))?;
        state.services.insert(project.id, service.clone());
        Ok(service)
    }
    fn project_root(&self, id: &str) -> Result<PathBuf, LocalError> {
        for alias in self.lock()?.registered_projects() {
            if self
                .public_project(alias)
                .is_ok_and(|project| project.id == id)
            {
                return Ok(alias.path.clone());
            }
        }
        Err(LocalError::NotFound(format!("project {id}")))
    }
    fn project_service(&self, id: &str) -> Result<Arc<Service>, WorkspaceError> {
        local(
            self.project_root(id)
                .and_then(|root| self.service_for_root(&root)),
        )
    }
    fn roots(&self) -> Result<Vec<PathBuf>, LocalError> {
        let mut roots: Vec<_> = self
            .lock()?
            .registered_projects()
            .map(|a| a.path.clone())
            .collect();
        roots.push(self.inner.control_root.clone());
        Ok(roots)
    }
    fn contains_agent_session(&self, id: &str) -> Result<bool, WorkspaceError> {
        let Some(session) = self.inner.agents.find_summary(id)? else {
            return Ok(false);
        };
        if let Some(project) = session.project_id
            && local(self.lock())?
                .aliases
                .iter()
                .any(|alias| alias.removed_project_id.as_deref() == Some(project.as_str()))
        {
            return Err(LocalError::NotFound(format!("session {id}")).into());
        }
        Ok(true)
    }

    fn session_service(&self, id: &str) -> Result<Arc<Service>, WorkspaceError> {
        local((|| {
            for root in self.roots()? {
                // An unavailable drive must not hide sessions in other projects.
                let Ok(project) = workspace::Project::new(&root) else {
                    continue;
                };
                let registry = Registry::load(self.registry_path(&project.id))
                    .map_err(LocalError::Initialization)?;
                if registry.get(id).is_some() {
                    return self.service_for_project(project);
                }
            }
            Err(LocalError::NotFound(format!("session {id}")))
        })())
    }

    #[must_use]
    pub fn descriptor(&self) -> AgentDescriptor {
        AgentDescriptor {
            identity: TransportIdentity {
                protocol: "rpi".into(),
                version: None,
                transport: "native".into(),
                agent_name: Some("rpi".into()),
            },
            capabilities: CapabilitySet::http_default(),
        }
    }
    pub async fn health(&self) -> Result<Health, WorkspaceError> {
        local(self.lock().map(|_| ()))?;
        Ok(Health {
            ok: true,
            service: Some("rpi-extcore".into()),
            version: Some("17ba89c0098f018db76e22051fe8c73e2792dc1c".into()),
            protocol: Some("rpi".into()),
        })
    }
    pub async fn auth(&self) -> Result<AuthState, WorkspaceError> {
        local(self.lock().map(|_| ()))?;
        Ok(AuthState {
            required: false,
            authenticated: true,
        })
    }
    pub async fn login(&self, _password: &str) -> Result<AuthState, WorkspaceError> {
        Err(WorkspaceError::Local(LocalError::Unsupported(
            "workspace password login (native access uses OS permissions)".into(),
        )))
    }
    pub async fn logout(&self) -> Result<AuthState, WorkspaceError> {
        Err(WorkspaceError::Local(LocalError::Unsupported(
            "workspace password logout (native access uses OS permissions)".into(),
        )))
    }
    pub async fn capabilities(&self) -> Result<Capabilities, WorkspaceError> {
        decode(rpi_extcore::protocol::capabilities())
    }
    pub async fn projects(&self) -> Result<Vec<Project>, WorkspaceError> {
        let state = local(self.lock())?;
        // Legacy aliases that were already inaccessible on first upgrade have
        // no known core ID yet. Keep them on disk; expose them once accessible.
        Ok(state
            .registered_projects()
            .filter_map(|alias| self.public_project(alias).ok())
            .collect())
    }
    pub async fn create_project(
        &self,
        name: &str,
        path: Option<&str>,
        init_git: bool,
    ) -> Result<Project, WorkspaceError> {
        if let Some(path) = path {
            let _lease = self.inner.lifecycle.read().await;
            return self.register_project(name, Path::new(path));
        }
        let name = local(alias_name(name))?;
        if Path::new(&name).components().count() != 1
            || name == "."
            || name == ".."
            || name.contains(['/', char::from(92), ':'])
        {
            return Err(WorkspaceError::Local(LocalError::InvalidInput(
                "new project name must be a single directory name".into(),
            )));
        }
        let root = self.inner.projects_root.clone();
        local(std::fs::create_dir_all(&root).map_err(LocalError::from))?;
        self.create_project_directory(&name, &root.join(&name), init_git)
            .await
    }
    fn register_project(&self, name: &str, path: &Path) -> Result<Project, WorkspaceError> {
        local((|| {
            let name = alias_name(name)?;
            let core = workspace::Project::new(path).map_err(|error| match error.kind() {
                std::io::ErrorKind::NotFound
                | std::io::ErrorKind::NotADirectory
                | std::io::ErrorKind::InvalidInput => {
                    LocalError::InvalidInput("Choose an existing project directory.".into())
                }
                std::io::ErrorKind::PermissionDenied => LocalError::InvalidInput(
                    "Choose a project directory the node can access.".into(),
                ),
                _ => LocalError::Io(error),
            })?;
            let mut state = self.lock()?;
            if let Some(existing) = state
                .registered_projects()
                .filter_map(|alias| self.public_project(alias).ok())
                .find(|p| p.id == core.id)
            {
                return Ok(existing);
            }
            let alias = Alias {
                name,
                path: core.root,
                removed_project_id: None,
            };
            let project = public_project(&alias)?;
            {
                let mut cache = self
                    .inner
                    .project_cache
                    .lock()
                    .map_err(|_| LocalError::Poisoned)?;
                cache.insert(alias.path.clone(), project.clone());
                Self::save_project_cache(&self.inner.data, &cache)?;
            }
            let mut aliases = state.aliases.clone();
            aliases.retain(|previous| {
                previous.path != alias.path
                    && previous.removed_project_id.as_deref() != Some(project.id.as_str())
            });
            aliases.push(alias);
            self.save_aliases(&aliases)?;
            state.aliases = aliases;
            Ok(project)
        })())
    }
    /// Create a directory at an explicitly selected absolute path, then register it.
    pub async fn create_project_directory(
        &self,
        name: &str,
        path: &Path,
        init_git: bool,
    ) -> Result<Project, WorkspaceError> {
        local(alias_name(name))?;
        if !path.is_absolute() {
            return Err(WorkspaceError::Local(LocalError::InvalidInput(
                "select an absolute project directory".into(),
            )));
        }
        local(self.lock().map(|_| ()))?;
        local(std::fs::create_dir(path).map_err(LocalError::from))?;
        let mut created = CreatedDirectory {
            path: path.into(),
            registered: false,
        };
        if init_git {
            let outcome = tokio::time::timeout(
                Duration::from_secs(15),
                rpi_extcore::process::background_command("git")
                    .args(["-c", "core.fsmonitor=false", "init", "--quiet"])
                    .arg(path)
                    .stdin(std::process::Stdio::null())
                    .kill_on_drop(true)
                    .output(),
            )
            .await;
            if !matches!(outcome, Ok(Ok(ref output)) if output.status.success()) {
                return Err(WorkspaceError::Local(LocalError::Initialization(
                    "git initialization failed; new directory registration was rolled back".into(),
                )));
            }
        }
        let _lease = self.inner.lifecycle.read().await;
        let project = self.register_project(name, path)?;
        created.registered = true;
        Ok(project)
    }
    pub async fn rename_project(
        &self,
        project_id: &str,
        name: &str,
    ) -> Result<Project, WorkspaceError> {
        local((|| {
            let name = alias_name(name)?;
            let mut state = self.lock()?;
            let mut aliases = state.aliases.clone();
            let alias = aliases
                .iter_mut()
                .filter(|alias| alias.removed_project_id.is_none())
                .find(|a| self.public_project(a).is_ok_and(|p| p.id == project_id))
                .ok_or_else(|| LocalError::NotFound(format!("project {project_id}")))?;
            alias.name = name;
            let project = self.public_project(alias)?;
            self.save_aliases(&aliases)?;
            state.aliases = aliases;
            Ok(project)
        })())
    }
    /// Unregister the project while preserving its directory and session registry.
    pub async fn remove_project(&self, project_id: &str) -> Result<(), WorkspaceError> {
        let lease = self.inner.lifecycle.clone().write_owned().await;
        let root = match self.project_root(project_id) {
            Ok(root) => root,
            Err(LocalError::NotFound(_)) => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        let service = {
            let state = local(self.lock())?;
            let service = state.services.get(project_id);
            if service
                .is_some_and(|service| state.native_commands.contains_key(&service.config.project))
            {
                return Err(active_project_removal());
            }
            service.cloned()
        };
        if let Some(service) = &service
            && Self::project_sessions(service)
                .await?
                .iter()
                .any(|session| {
                    matches!(
                        session.activity,
                        Some(SessionActivity::Running | SessionActivity::AwaitingApproval)
                    )
                })
        {
            return Err(active_project_removal());
        }
        let mut retired = None;
        self.inner.agents.unregister_project(project_id, || {
            local((|| {
                let mut state = self.lock()?;
                let mut aliases = state.aliases.clone();
                for alias in aliases.iter_mut().filter(|alias| alias.path == root) {
                    alias.removed_project_id = Some(project_id.into());
                }
                self.save_aliases(&aliases)?;
                state.aliases = aliases;
                // The internal control service also serves node settings if its directory
                // was registered as a project.
                if state
                    .services
                    .get(project_id)
                    .is_some_and(|service| service.config.project != self.inner.control_root)
                {
                    retired = state.services.remove(project_id);
                }
                Ok(())
            })())
        })?;
        if let Some(service) = retired {
            // Keep retirement alive after request cancellation and serialize reopening
            // with the old host's final writes to the session registry.
            tokio::spawn(async move {
                let _lease = lease;
                service.shutdown().await;
            })
            .await
            .map_err(|_| LocalError::Initialization("project retirement worker failed".into()))?;
        }
        Ok(())
    }

    /// Browse an explicit directory; empty selects the configured projects root.
    pub async fn project_folders(&self, path: &str) -> Result<ProjectFolders, WorkspaceError> {
        local((|| {
            let root = if path.is_empty() {
                self.inner.projects_root.clone()
            } else {
                PathBuf::from(path)
            };
            if path.is_empty() {
                std::fs::create_dir_all(&root)?;
            }
            let root = std::fs::canonicalize(root)?;
            let mut folders = Vec::new();
            for entry in std::fs::read_dir(&root)? {
                let entry = entry?;
                if entry.file_type()?.is_dir() {
                    folders.push(ProjectFolder {
                        name: entry.file_name().to_string_lossy().into(),
                        path: entry.path().to_string_lossy().into(),
                    });
                }
            }
            folders.sort_by(|a, b| a.name.cmp(&b.name));
            Ok(ProjectFolders {
                root: root.to_string_lossy().into(),
                path: root.to_string_lossy().into(),
                folders,
            })
        })())
    }
    pub async fn files(&self, project_id: &str, path: &str) -> Result<FileListing, WorkspaceError> {
        let service = self.project_service(project_id)?;
        decode(
            service::project_files(
                &service,
                project_id.into(),
                service::FileQuery {
                    path: path.into(),
                    root: String::new(),
                    staged: false,
                },
            )
            .await,
        )
    }
    pub async fn file(&self, project_id: &str, path: &str) -> Result<FileContent, WorkspaceError> {
        let service = self.project_service(project_id)?;
        decode(
            service::project_file(
                &service,
                project_id.into(),
                service::FileQuery {
                    path: path.into(),
                    root: String::new(),
                    staged: false,
                },
            )
            .await,
        )
    }
    pub async fn image(
        &self,
        project_id: &str,
        path: &str,
    ) -> Result<work_node_api::api::ProjectImage, WorkspaceError> {
        let service = self.project_service(project_id)?;
        let image = service::project_image(
            &service,
            project_id.into(),
            service::FileQuery {
                path: path.into(),
                root: String::new(),
                staged: false,
            },
        )
        .await
        .map_err(|(kind, value)| {
            WorkspaceError::Local(LocalError::Service {
                kind,
                message: value
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("project image read failed")
                    .to_owned(),
            })
        })?;
        Ok(work_node_api::api::ProjectImage {
            bytes: image.bytes,
            media_type: image.media_type.to_owned(),
        })
    }
    pub async fn git_status(&self, project_id: &str) -> Result<GitStatus, WorkspaceError> {
        let service = self.project_service(project_id)?;
        decode(service::project_status(&service, project_id.into()).await)
    }
    pub async fn diff(
        &self,
        project_id: &str,
        path: &str,
        staged: bool,
    ) -> Result<Diff, WorkspaceError> {
        let service = self.project_service(project_id)?;
        decode(
            service::project_diff(
                &service,
                project_id.into(),
                service::FileQuery {
                    path: path.into(),
                    root: String::new(),
                    staged,
                },
            )
            .await,
        )
    }
    pub async fn agent_backends(
        &self,
    ) -> Result<Vec<work_node_api::api::AgentBackendOption>, WorkspaceError> {
        local(self.lock().map(|_| ()))?;
        Ok(agents::Manager::backends())
    }
    pub async fn session_agent_binding(
        &self,
        id: &str,
    ) -> Result<work_node_api::api::SessionAgentBinding, WorkspaceError> {
        local(self.lock().map(|_| ()))?;
        if self.contains_agent_session(id)? {
            return self.inner.agents.binding(id);
        }
        self.get_session(id).await?;
        Ok(work_node_api::api::SessionAgentBinding {
            backend: "rpi".into(),
            external_session_id: None,
        })
    }
    pub async fn create_session_with_backend(
        &self,
        project: Option<&str>,
        backend: &str,
    ) -> Result<String, WorkspaceError> {
        if backend == "rpi" {
            return self.create_session(project).await;
        }
        let _lease = self.inner.lifecycle.read().await;
        local(self.lock().map(|_| ()))?;
        let root = match project {
            Some(id) => local(self.project_root(id))?,
            None => local(
                self.lock()
                    .map(|s| s.registered_projects().next().map(|a| a.path.clone())),
            )?
            .unwrap_or_else(|| self.inner.control_root.clone()),
        };
        let bound_project = workspace::Project::new(&root).map_err(LocalError::from)?.id;
        self.inner
            .agents
            .create(Some(bound_project), root, backend)
            .await
    }
    pub async fn prepare_agent_session(
        &self,
        id: &str,
    ) -> Result<Option<PreparedAgent>, WorkspaceError> {
        let _lease = self.inner.lifecycle.read().await;
        local(self.lock().map(|_| ()))?;
        if self.contains_agent_session(id)? {
            return self.inner.agents.prepare(id, false).await.map(Some);
        }
        self.get_session(id).await?;
        Ok(None)
    }
    async fn project_sessions(service: &Service) -> Result<Vec<SessionSummary>, WorkspaceError> {
        #[derive(Deserialize)]
        struct Listing {
            sessions: Vec<SessionSummary>,
        }
        let mut listing: Listing =
            decode(service::list_sessions(service, service::SessionListQuery::default()).await)?;
        for summary in &mut listing.sessions {
            // extcore reports awaiting_input until a live dialog closes or the run settles.
            summary.activity = Some(match summary.status.as_str() {
                "running" => SessionActivity::Running,
                "awaiting_input" => SessionActivity::AwaitingApproval,
                "ready" | "closed" | "offline" => SessionActivity::Inactive,
                _ => SessionActivity::Unknown,
            });
        }
        Ok(listing.sessions)
    }

    pub async fn sessions(&self) -> Result<Vec<SessionSummary>, WorkspaceError> {
        let mut sessions = Vec::new();
        let aliases = local(self.lock().map(|state| state.aliases.clone()))?;
        for alias in aliases
            .iter()
            .filter(|alias| alias.removed_project_id.is_none())
        {
            if let Ok(project) = workspace::Project::new(&alias.path) {
                let service = match self.service_for_project(project) {
                    Ok(service) => service,
                    Err(LocalError::NotFound(_)) => continue,
                    Err(error) => return Err(error.into()),
                };
                sessions.extend(Self::project_sessions(&service).await?);
            }
        }
        let removed: std::collections::HashSet<_> = aliases
            .iter()
            .filter_map(|alias| alias.removed_project_id.as_deref())
            .collect();
        sessions.extend(
            self.inner
                .agents
                .summaries()?
                .into_iter()
                .filter(|session| {
                    session
                        .project_id
                        .as_deref()
                        .is_none_or(|project| !removed.contains(project))
                }),
        );
        Ok(sessions)
    }
    pub async fn create_session(&self, project_id: Option<&str>) -> Result<String, WorkspaceError> {
        #[derive(Deserialize)]
        struct Created {
            #[serde(rename = "sessionId")]
            session_id: String,
        }
        let lease = self.inner.lifecycle.clone().read_owned().await;
        let service = if let Some(id) = project_id {
            self.project_service(id)?
        } else {
            let root = local(
                self.lock()
                    .map(|s| s.registered_projects().next().map(|a| a.path.clone())),
            )?
            .unwrap_or_else(|| self.inner.control_root.clone());
            local(self.service_for_root(&root))?
        };
        // Ordinary session creation never installs or repairs resources. A project
        // default is already an explicit node-owned selection; without one, let
        // the native host use its ordinary backend default.
        let resources = if let Some(project) = project_id {
            self.project_default_selection(&service, project).await?
        } else {
            None
        };
        let request = service::CreateSessionRequest {
            project_id: project_id.map(str::to_owned),
            resources,
        };
        let result: Created = self.publish_session(service, request, lease).await?;
        Ok(result.session_id)
    }
    // The core admits an independent worker. Hold the workspace lease until
    // it publishes the resource snapshot, even after disconnection.
    async fn publish_session<T: for<'de> Deserialize<'de>>(
        &self,
        service: Arc<Service>,
        request: service::CreateSessionRequest,
        lease: tokio::sync::OwnedRwLockReadGuard<()>,
    ) -> Result<T, WorkspaceError> {
        let reply = tokio::spawn(async move {
            let _lease = lease;
            service::create_session(&service, request).await
        })
        .await
        .map_err(|_| LocalError::Initialization("session creation worker failed".into()))?;
        decode(reply)
    }
    pub async fn control_session(&self) -> Result<String, WorkspaceError> {
        let _lease = self.inner.lifecycle.read().await;
        let mut control = self.inner.control.lock().await;
        local(self.lock().map(|_| ()))?;
        if let Some(id) = control.as_ref() {
            return Ok(id.clone());
        }
        let service = local(self.service_for_root(&self.inner.control_root))?;
        let registry = local(
            Registry::load(service.config.registry.clone()).map_err(LocalError::Initialization),
        )?;
        if let Some(entry) = registry.entries().first() {
            let _: SessionSummary =
                decode(service::open_session(&service, entry.session_id.clone()).await)?;
            *control = Some(entry.session_id.clone());
        } else {
            let value: Value = decode(
                service::create_session(&service, service::CreateSessionRequest::default()).await,
            )?;
            let id = value
                .get("sessionId")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    WorkspaceError::Local(LocalError::Initialization(
                        "create_session omitted sessionId".into(),
                    ))
                })?;
            *control = Some(id.into());
        }
        control.clone().ok_or_else(|| {
            WorkspaceError::Local(LocalError::Initialization(
                "control session was not assigned".into(),
            ))
        })
    }
    pub async fn get_session(&self, session_id: &str) -> Result<SessionSummary, WorkspaceError> {
        local(self.lock().map(|_| ()))?;
        if self.contains_agent_session(session_id)? {
            return self.inner.agents.summary(session_id);
        }
        let service = self.session_service(session_id)?;
        let summary = decode(service::get_session(&service, session_id.into()).await)?;
        Self::enrich_summary(&service, summary)
    }

    fn enrich_summary(
        service: &Service,
        mut summary: SessionSummary,
    ) -> Result<SessionSummary, WorkspaceError> {
        let registry = local(
            Registry::load(service.config.registry.clone()).map_err(LocalError::Initialization),
        )?;
        if let Some(entry) = registry.get(&summary.session_id) {
            summary.project_id.clone_from(&entry.project_id);
            let prefs = registry.preferences(&summary.session_id);
            summary.pinned = prefs.pinned;
            summary.archived = prefs.archived;
        }
        Ok(summary)
    }
    pub async fn rename_session(
        &self,
        session_id: &str,
        title: &str,
    ) -> Result<SessionMutation, WorkspaceError> {
        local(self.lock().map(|_| ()))?;
        if self.contains_agent_session(session_id)? {
            return self.inner.agents.rename(session_id, title);
        }
        let service = self.session_service(session_id)?;
        decode(
            service::rename_session(
                &service,
                session_id.into(),
                service::RenameRequest {
                    title: title.into(),
                },
            )
            .await,
        )
    }
    pub async fn session_preferences(
        &self,
        session_id: &str,
        archived: Option<bool>,
        pinned: Option<bool>,
    ) -> Result<SessionPreferences, WorkspaceError> {
        local(self.lock().map(|_| ()))?;
        if self.contains_agent_session(session_id)? {
            return self.inner.agents.preferences(session_id, archived, pinned);
        }
        let service = self.session_service(session_id)?;
        decode(
            service::session_metadata(
                &service,
                session_id.into(),
                service::MetadataRequest {
                    archived,
                    pinned,
                    tags: None,
                },
            )
            .await,
        )
    }
    pub async fn fork_session(
        &self,
        session_id: &str,
        entry_id: Option<&str>,
        title: Option<&str>,
    ) -> Result<SessionMutation, WorkspaceError> {
        let lease = self.inner.lifecycle.clone().read_owned().await;
        if self.contains_agent_session(session_id)? {
            return Err(unsupported("fork_session", "acp"));
        }
        let service = self.session_service(session_id)?;
        let session_id = session_id.to_owned();
        let request = service::ForkRequest {
            entry_id: entry_id.map(str::to_owned),
            title: title.map(str::to_owned),
        };
        let reply = tokio::spawn(async move {
            let _lease = lease;
            service::fork_session(&service, session_id, request).await
        })
        .await
        .map_err(|_| LocalError::Initialization("session fork worker failed".into()))?;
        decode(reply)
    }
    pub async fn clone_session(
        &self,
        session_id: &str,
        title: Option<&str>,
    ) -> Result<SessionMutation, WorkspaceError> {
        let lease = self.inner.lifecycle.clone().read_owned().await;
        if self.contains_agent_session(session_id)? {
            return Err(unsupported("clone_session", "acp"));
        }
        let service = self.session_service(session_id)?;
        let session_id = session_id.to_owned();
        let request = service::ForkRequest {
            entry_id: None,
            title: title.map(str::to_owned),
        };
        let reply = tokio::spawn(async move {
            let _lease = lease;
            service::clone_session(&service, session_id, request).await
        })
        .await
        .map_err(|_| LocalError::Initialization("session clone worker failed".into()))?;
        decode(reply)
    }
    pub async fn delete_session(&self, session_id: &str) -> Result<(), WorkspaceError> {
        let _lease = self.inner.lifecycle.read().await;
        local(self.lock().map(|_| ()))?;
        if self.contains_agent_session(session_id)? {
            return self.inner.agents.delete(session_id).await;
        }
        let service = self.session_service(session_id)?;
        let _: Value = decode(service::delete_session(&service, session_id.into()).await)?;
        Ok(())
    }
    pub async fn open_session(&self, session_id: &str) -> Result<SessionSummary, WorkspaceError> {
        let _lease = self.inner.lifecycle.read().await;
        local(self.lock().map(|_| ()))?;
        if self.contains_agent_session(session_id)? {
            self.inner.agents.prepare(session_id, false).await?;
            return self.inner.agents.summary(session_id);
        }
        let service = self.session_service(session_id)?;
        let summary = decode(service::open_session(&service, session_id.into()).await)?;
        Self::enrich_summary(&service, summary)
    }
    pub async fn snapshot(&self, session_id: &str) -> Result<Snapshot, WorkspaceError> {
        local(self.lock().map(|_| ()))?;
        if self.contains_agent_session(session_id)? {
            return self.inner.agents.snapshot(session_id);
        }
        let service = self.session_service(session_id)?;
        decode(service::snapshot(&service, session_id.into()).await)
    }
    pub async fn run_timings_page(
        &self,
        session: &str,
        query: work_node_api::api::RunTimingsQuery,
    ) -> Result<work_node_api::api::RunTimingsPage, WorkspaceError> {
        let _lease = self.inner.lifecycle.read().await;
        local(self.lock().map(|_| ()))?;
        if self.contains_agent_session(session)? {
            return Err(unsupported("run_timings", "acp"));
        }
        let service = self.session_service(session)?;
        let query = service::RunTimingsQuery {
            entry_ids: query.entry_ids,
            cursor: query.cursor,
        };
        decode(service::run_timings(&service, session.into(), query).await)
    }

    pub async fn tool_program_children(
        &self,
        session_id: &str,
        payload: Value,
    ) -> Result<Value, WorkspaceError> {
        if self.contains_agent_session(session_id)? {
            return Err(unsupported("tool_program_children", "acp"));
        }
        let request: rpi_extcore::service::tool_program_queries::ChildPageQuery =
            serde_json::from_value(payload).map_err(LocalError::from)?;
        let service = self.session_service(session_id)?;
        decode_tool_program(service::child_summaries(&service, session_id.into(), request).await)
    }

    pub async fn tool_program_phases(
        &self,
        session_id: &str,
        payload: Value,
    ) -> Result<Value, WorkspaceError> {
        if self.contains_agent_session(session_id)? {
            return Err(unsupported("tool_program_phases", "acp"));
        }
        let request: rpi_extcore::service::tool_program_queries::ChildPhaseQuery =
            serde_json::from_value(payload).map_err(LocalError::from)?;
        let service = self.session_service(session_id)?;
        decode_tool_program(service::child_phases(&service, session_id.into(), request).await)
    }

    pub async fn tool_program_body(
        &self,
        session_id: &str,
        payload: Value,
    ) -> Result<Value, WorkspaceError> {
        if self.contains_agent_session(session_id)? {
            return Err(unsupported("tool_program_body", "acp"));
        }
        let request: rpi_extcore::service::tool_program_queries::ChildBodyQuery =
            serde_json::from_value(payload).map_err(LocalError::from)?;
        let service = self.session_service(session_id)?;
        decode_tool_program(service::child_body(&service, session_id.into(), request).await)
    }

    pub async fn tool_program_snapshot(
        &self,
        session_id: &str,
        payload: Value,
    ) -> Result<Value, WorkspaceError> {
        if self.contains_agent_session(session_id)? {
            return Err(unsupported("tool_program_snapshot", "acp"));
        }
        let request: rpi_extcore::service::ChildSnapshotQuery =
            serde_json::from_value(payload).map_err(LocalError::from)?;
        let service = self.session_service(session_id)?;
        decode_tool_program(service::child_snapshot(&service, session_id.into(), request).await)
    }

    pub async fn snapshot_with_limit(
        &self,
        session_id: &str,
        limit: u64,
    ) -> Result<Snapshot, WorkspaceError> {
        local(self.lock().map(|_| ()))?;
        if self.contains_agent_session(session_id)? {
            return Err(unsupported("message_pagination", "acp"));
        }
        let limit = usize::try_from(limit)
            .map_err(|_| unsupported("message_pagination", "snapshot limit exceeds usize"))?;
        let service = self.session_service(session_id)?;
        decode(
            service::snapshot_with_options(
                &service,
                session_id.into(),
                service::SnapshotOptions {
                    limit: Some(limit),
                    ..Default::default()
                },
            )
            .await,
        )
    }
    #[expect(
        clippy::too_many_lines,
        reason = "Keep command validation, admission and dispatch lease ordering together"
    )]
    pub async fn command<T: for<'de> Deserialize<'de>>(
        &self,
        session_id: &str,
        payload: Value,
    ) -> Result<HostResponse<T>, WorkspaceError> {
        if self.contains_agent_session(session_id)? {
            let ordered = payload.get("contentBlocks").is_some();
            if payload.get("images").is_some() {
                return Err(unsupported("images", "acp; use contentBlocks"));
            }
            let kind = payload["type"].as_str().unwrap_or_default();
            if !matches!(kind, "prompt" | "abort" | "cancel") {
                return Err(unsupported(kind, "acp"));
            }
            let client = self
                .prepare_agent_session(session_id)
                .await?
                .ok_or_else(|| unsupported(kind, "acp"))?;
            if ordered {
                if !client.supports_prompt_content() {
                    return Err(unsupported("prompt_content", "acp agent image capability"));
                }
                access::validate_prompt_content(&payload, &access::native_prompt_profile())?;
            }
            let value = client.request(session_id, kind, payload.clone()).await?;
            return Ok(HostResponse {
                response_type: "response".into(),
                id: None,
                command: kind.into(),
                success: true,
                data: Some(local(
                    serde_json::from_value(value).map_err(LocalError::from),
                )?),
                error: None,
            });
        }
        let ordered = payload.get("contentBlocks").is_some();
        if payload.get("images").is_some() {
            return Err(WorkspaceError::Local(LocalError::InvalidInput(
                "images alias is unsupported; use contentBlocks".into(),
            )));
        }
        let mut command: rpi_extcore::protocol::ApiCommand =
            local(serde_json::from_value(payload.clone()).map_err(LocalError::from))?;
        let remember_thinking = command.kind == "set_thinking_level"
            && command.payload.remove("rememberDefault") == Some(Value::Bool(true));
        if !command_allowlist::allowed_commands().any(|allowed| allowed == command.kind) {
            return Err(WorkspaceError::Local(LocalError::Unsupported(command.kind)));
        }
        if command_allowlist::is_slash_invocation(&command.kind) {
            slash::validate_invocation(&command.kind, &payload)?;
        }
        let lease = self.inner.lifecycle.read().await;
        let service = self.session_service(session_id)?;
        let _: SessionSummary = decode(service::open_session(&service, session_id.into()).await)?;
        let host = service.live_session(session_id).await.ok_or_else(|| {
            WorkspaceError::Local(LocalError::NotFound(format!("live session {session_id}")))
        })?;
        if !host.supports_command(&command.kind) {
            return Err(WorkspaceError::Local(LocalError::Unsupported(format!(
                "host did not advertise {}",
                command.kind
            ))));
        }
        // Shutdown may interrupt an unresponsive request. Project removal instead
        // rejects commands already admitted to the selected native service.
        let root = service.config.project.as_path();
        *local(self.lock())?
            .native_commands
            .entry(root.into())
            .or_default() += 1;
        let _command = NativeCommand {
            state: &self.inner.state,
            root,
        };
        if ordered {
            let advertised = host.ready()["promptContent"].clone();
            let profile = if rpi_extcore::prompt::PromptProfile::from_ready(&advertised).is_ok() {
                advertised
            } else {
                access::native_prompt_profile()
            };
            access::validate_prompt_content(&payload, &profile)?;
            drop(lease);
            // HostSession::send does not validate prompts and replaces id with
            // a UUID. The validator reserves that exact envelope size above.
            let response = host.send(payload).await.map_err(|_| {
                WorkspaceError::Local(LocalError::Service {
                    kind: ReplyKind::HostUnavailable,
                    message: "native ordered prompt unavailable".into(),
                })
            })?;
            return local(serde_json::from_value(response).map_err(LocalError::from));
        }
        // The host is guaranteed live after open, but waiting for its response
        // must not prevent shutdown from stopping an unresponsive child.
        drop(lease);
        // Send explicitly supported newer RPCs to the host admitted above.
        if command_allowlist::requires_compatibility_bridge(&command.kind) {
            service.touch_session(session_id).await;
            let request_id = rpi_extcore::protocol::command_id(&command);
            let mut value = local(serde_json::to_value(&command).map_err(LocalError::from))?;
            value["id"] = request_id;
            let response = host.send(value).await.map_err(|_| {
                WorkspaceError::Local(LocalError::Service {
                    kind: ReplyKind::HostUnavailable,
                    message: format!("native {} unavailable", command.kind),
                })
            })?;
            return local(serde_json::from_value(response).map_err(LocalError::from));
        }
        if !remember_thinking {
            return decode(service::command(&service, session_id.into(), command).await);
        }
        let _preference = self.inner.thinking_preference.lock().await;
        let level = command
            .payload
            .get("level")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let (kind, mut response) = service::command(&service, session_id.into(), command).await;
        if kind == ReplyKind::Success && response["success"] == true {
            let confirmed = response["data"]["thinkingLevel"].as_str();
            let error = match confirmed.zip(level.as_deref()) {
                Some((actual, requested)) if actual == requested => self
                    .inner
                    .providers
                    .save_default_thinking(actual)
                    .err()
                    .map(|error| error.to_string()),
                _ => Some("native response did not confirm the requested level".into()),
            };
            if let Some(error) = error {
                response["success"] = json!(false);
                response["error"] = json!(format!(
                    "Could not save the default thinking level: {error}"
                ));
            }
        }
        decode((kind, response))
    }
    pub async fn command_data<T: for<'de> Deserialize<'de>>(
        &self,
        session_id: &str,
        command: &str,
        payload: Value,
    ) -> Result<T, WorkspaceError> {
        let response: HostResponse<T> = self
            .command(session_id, payload_with_type(command, payload))
            .await?;
        if !response.success {
            let message = response
                .error
                .unwrap_or_else(|| format!("{command} failed"));
            return Err(WorkspaceError::Local(LocalError::Service {
                // Match the native bounded-read branch pin conflict contract;
                // do not reclassify failures from unrelated raw commands.
                kind: if command_allowlist::is_timeline_read(command)
                    && message.contains("branch_changed:")
                {
                    ReplyKind::Conflict
                } else {
                    ReplyKind::InvalidInput
                },
                message,
            }));
        }
        response.data.ok_or_else(|| {
            WorkspaceError::Local(LocalError::Service {
                kind: ReplyKind::Internal,
                message: format!("{command} returned no data"),
            })
        })
    }
    pub async fn refresh_auth(&self, provider: &str) -> Result<Value, WorkspaceError> {
        let id = self.control_session().await?;
        let service = self.session_service(&id)?;
        let host = service
            .live_session(&id)
            .await
            .ok_or_else(|| WorkspaceError::Local(LocalError::NotFound("control host".into())))?;
        if !host.supports_command("oauth") {
            return Err(WorkspaceError::Local(LocalError::Unsupported(
                "host did not advertise oauth".into(),
            )));
        }
        self.command_data(
            &id,
            "oauth",
            json!({ "provider": provider, "action": "refresh" }),
        )
        .await
    }
    pub async fn subscribe(
        &self,
        session_id: &str,
        after: u64,
    ) -> Result<WorkspaceEventStream, WorkspaceError> {
        let _lease = self.inner.lifecycle.read().await;
        local(self.lock().map(|_| ()))?;
        if self.contains_agent_session(session_id)? {
            return self
                .inner
                .agents
                .prepare(session_id, false)
                .await?
                .subscribe(session_id, after)
                .await;
        }
        let service = self.session_service(session_id)?;
        let _: SessionSummary = decode(service::open_session(&service, session_id.into()).await)?;
        let subscription = service
            .subscribe_events(session_id, Some(after))
            .await
            .ok_or_else(|| {
                WorkspaceError::Local(LocalError::NotFound(format!("session {session_id}")))
            })?;
        let stream = try_stream! {
            let _service = service;
            yield WireEvent { id: None, seq: None, event_type: "ready".into(), data: subscription.ready };
            if subscription.gap {
                yield WireEvent { id: None, seq: None, event_type: "resync_required".into(), data: json!({"type":"resync_required"}) };
            }
            let events = events::replay_stream(subscription.replay, subscription.receiver, subscription.after);
            futures_util::pin_mut!(events);
            while let Some(item) = events.next().await {
                match item {
                    StreamItem::Event(event) => {
                        let event_type = event.value.get("type").and_then(Value::as_str).unwrap_or("unknown").to_owned();
                        yield WireEvent { id: Some(event.seq.to_string()), seq: Some(event.seq), event_type, data: event.value };
                    }
                    StreamItem::ResyncRequired { dropped } => {
                        yield WireEvent { id: None, seq: None, event_type: "resync_required".into(), data: json!({"type":"resync_required", "dropped": dropped}) };
                    }
                }
            }
        };
        Ok(Box::pin(stream))
    }
    /// Stop all children without closing the project catalog. The same facade
    /// can reopen persisted sessions after cleanup releases its lifecycle lease.
    pub async fn suspend(&self) {
        self.stop(false).await;
    }

    pub async fn shutdown(&self) {
        self.stop(true).await;
    }

    async fn stop(&self, permanent: bool) {
        let inner = self.inner.clone();
        // Spawn before acquiring the lease: cancelling even a queued caller must
        // not abandon cleanup. Reopening serializes behind this exclusive lease.
        let cleanup = tokio::spawn(async move {
            let _lease = inner.lifecycle.clone().write_owned().await;
            if permanent {
                inner.remote_operations.close();
            }
            let services = if let Ok(mut state) = inner.state.lock() {
                state.closed |= permanent;
                state
                    .services
                    .drain()
                    .map(|(_, service)| service)
                    .collect::<Vec<_>>()
            } else {
                Vec::new()
            };
            // No state or control mutex may be held while awaiting child exit.
            *inner.control.lock().await = None;
            inner.providers.cancel_subscription().await;
            inner.agents.shutdown().await;
            futures_util::future::join_all(services.iter().map(|service| service.shutdown())).await;
        });
        let _ = cleanup.await;
    }
}
impl Drop for Inner {
    fn drop(&mut self) {
        self.remote_operations.close();
        let services = self
            .state
            .get_mut()
            .map(|state| {
                state
                    .services
                    .drain()
                    .map(|(_, service)| service)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let agents = self.agents.clone();
        let cleanup = async move {
            agents.shutdown().await;
            futures_util::future::join_all(services.iter().map(|service| service.shutdown())).await;
        };
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(cleanup);
        } else {
            let _ = std::thread::Builder::new()
                .name("local-workspace-cleanup".into())
                .spawn(move || {
                    if let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                    {
                        runtime.block_on(async {
                            let _ = tokio::time::timeout(Duration::from_secs(5), cleanup).await;
                        });
                    }
                });
        }
    }
}

impl LocalWorkspace {
    pub async fn session_branch(&self, session_id: &str) -> Result<SessionBranch, WorkspaceError> {
        self.command_data(session_id, "get_session_branch", Value::Null)
            .await
    }

    pub async fn history(
        &self,
        session_id: &str,
        after_seq: Option<u64>,
        before_seq: Option<u64>,
        limit: u64,
    ) -> Result<History, WorkspaceError> {
        self.command_data(
            session_id,
            "get_history",
            json!({ "afterSeq": after_seq, "beforeSeq": before_seq, "limit": limit }),
        )
        .await
    }

    pub async fn runtime_state(&self, session_id: &str) -> Result<RuntimeState, WorkspaceError> {
        self.command_data(session_id, "get_state", Value::Null)
            .await
    }

    /// Read the explicitly reported active-tools field without allowing the
    /// `RuntimeState` serde default to turn a missing field into an empty list.
    pub async fn active_tools_state(
        &self,
        session_id: &str,
    ) -> Result<Vec<String>, WorkspaceError> {
        let state: Value = self
            .command_data(session_id, "get_state", Value::Null)
            .await?;
        let tools = state
            .get("activeTools")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                WorkspaceError::Local(LocalError::InvalidInput(
                    "get_state omitted activeTools".into(),
                ))
            })?;
        tools
            .iter()
            .map(|tool| {
                tool.as_str().map(str::to_owned).ok_or_else(|| {
                    WorkspaceError::Local(LocalError::InvalidInput(
                        "get_state returned an invalid activeTools entry".into(),
                    ))
                })
            })
            .collect()
    }

    pub async fn models(&self, session_id: &str) -> Result<Vec<ModelDescriptor>, WorkspaceError> {
        #[derive(Deserialize)]
        struct Response {
            models: Vec<ModelDescriptor>,
        }
        Ok(self
            .command_data::<Response>(session_id, "get_available_models", Value::Null)
            .await?
            .models)
    }

    pub async fn auth_status(&self, session_id: &str) -> Result<AuthStatus, WorkspaceError> {
        self.command_data(session_id, "get_auth_status", Value::Null)
            .await
    }

    pub async fn thinking_levels(&self, session_id: &str) -> Result<Vec<String>, WorkspaceError> {
        #[derive(Deserialize)]
        struct Response {
            levels: Vec<String>,
        }
        Ok(self
            .command_data::<Response>(session_id, "get_available_thinking_levels", Value::Null)
            .await?
            .levels)
    }

    pub async fn tools(&self, session_id: &str) -> Result<ToolCatalog, WorkspaceError> {
        self.command_data(session_id, "get_available_tools", Value::Null)
            .await
    }

    pub async fn set_model(
        &self,
        session_id: &str,
        model_id: &str,
    ) -> Result<Value, WorkspaceError> {
        self.set_model_with_provider(session_id, model_id, "").await
    }

    /// Forward the reported provider so duplicate catalog ids stay unambiguous.
    pub async fn set_model_with_provider(
        &self,
        session_id: &str,
        model_id: &str,
        provider: &str,
    ) -> Result<Value, WorkspaceError> {
        let mut payload = json!({ "modelId": model_id });
        if !provider.trim().is_empty() {
            payload["provider"] = json!(provider);
        }
        self.command_data(session_id, "set_model", payload).await
    }

    pub async fn set_thinking_level(
        &self,
        session_id: &str,
        level: &str,
    ) -> Result<Value, WorkspaceError> {
        self.command_data(session_id, "set_thinking_level", json!({ "level": level }))
            .await
    }

    pub async fn set_active_tools(
        &self,
        session_id: &str,
        tools: &[String],
    ) -> Result<Value, WorkspaceError> {
        if !self.contains_agent_session(session_id)? {
            let service = self.session_service(session_id)?;
            if service
                .resource_configuration(session_id)
                .await
                .map_err(resources::resource_error)?
                .is_some()
                || !service
                    .resource_operations(session_id)
                    .await
                    .map_err(resources::resource_error)?
                    .is_empty()
            {
                return Err(unsupported(
                    "set_active_tools: use versioned exact resource apply",
                    "rpi-exact",
                ));
            }
        }
        self.command_data(session_id, "set_active_tools", json!({ "tools": tools }))
            .await
    }

    pub async fn resume_pending(&self, session_id: &str) -> Result<Value, WorkspaceError> {
        self.command_data(session_id, "resume_pending", Value::Null)
            .await
    }

    pub async fn compact(
        &self,
        session_id: &str,
        custom_instructions: Option<&str>,
    ) -> Result<Value, WorkspaceError> {
        self.command_data(
            session_id,
            "compact",
            json!({ "customInstructions": custom_instructions }),
        )
        .await
    }

    pub async fn queue(
        &self,
        session_id: &str,
        include_completed: bool,
    ) -> Result<QueueSnapshot, WorkspaceError> {
        self.command_data(
            session_id,
            "get_queue",
            json!({ "includeCompleted": include_completed }),
        )
        .await
    }

    pub async fn queue_message(
        &self,
        session_id: &str,
        message: &str,
        deliver_as: &str,
    ) -> Result<QueueMutation, WorkspaceError> {
        self.command_data(
            session_id,
            "queue_message",
            json!({ "message": message, "deliverAs": deliver_as }),
        )
        .await
    }

    pub async fn cancel_queued(
        &self,
        session_id: &str,
        entry_id: &str,
    ) -> Result<QueueCancellation, WorkspaceError> {
        self.command_data(session_id, "cancel_queued", json!({ "entryId": entry_id }))
            .await
    }

    pub async fn clear_queue(&self, session_id: &str) -> Result<Value, WorkspaceError> {
        self.command_data(session_id, "clear_queue", Value::Null)
            .await
    }

    pub async fn dialog_response(
        &self,
        session_id: &str,
        request_id: &str,
        value: Value,
    ) -> Result<Value, WorkspaceError> {
        if let Some(result) = self
            .agent_dialog_response(session_id, request_id, Some(&value))
            .await?
        {
            return Ok(result);
        }
        self.command_data(
            session_id,
            "ui_dialog_response",
            json!({ "requestId": request_id, "answer": value }),
        )
        .await
    }

    pub async fn cancel_dialog(
        &self,
        session_id: &str,
        request_id: &str,
    ) -> Result<Value, WorkspaceError> {
        if let Some(result) = self
            .agent_dialog_response(session_id, request_id, None)
            .await?
        {
            return Ok(result);
        }
        self.command_data(
            session_id,
            "ui_dialog_response",
            json!({ "requestId": request_id, "cancelled": true }),
        )
        .await
    }

    pub async fn prompt(
        &self,
        session_id: &str,
        message: &str,
    ) -> Result<HostResponse<Value>, WorkspaceError> {
        self.command(session_id, json!({ "type": "prompt", "message": message }))
            .await
    }

    pub async fn prompt_content(
        &self,
        session_id: &str,
        content_blocks: &Value,
    ) -> Result<HostResponse<Value>, WorkspaceError> {
        self.command(
            session_id,
            json!({"type": "prompt", "contentBlocks": content_blocks}),
        )
        .await
    }

    pub async fn abort(&self, session_id: &str) -> Result<HostResponse<Value>, WorkspaceError> {
        self.command(session_id, json!({ "type": "abort" })).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "rpi-local-workspace-{}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(std::fs::canonicalize(path).unwrap())
        }
        fn client(&self) -> LocalWorkspace {
            LocalWorkspace::new("not-started-by-project-tests".into(), self.0.join("data")).unwrap()
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn run<F: std::future::Future>(future: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(future)
    }
    #[test]
    fn arbitrary_existing_directory_aliases_survive_rename_and_restart() {
        let fixture = Fixture::new();
        let directory = fixture.0.join("outside-managed-root");
        std::fs::create_dir(&directory).unwrap();
        let client = fixture.client();
        let project =
            run(client.create_project("A friendly alias", directory.to_str(), false)).unwrap();
        assert_eq!(project.id, workspace::Project::new(&directory).unwrap().id);
        assert_eq!(project.name, "A friendly alias");
        assert!(
            client.inner.state.lock().unwrap().services.is_empty(),
            "registration must not create a service or launch a host"
        );
        let renamed = run(client.rename_project(&project.id, "Renamed alias")).unwrap();
        assert_eq!(project.id, renamed.id);
        assert_eq!(project.path, renamed.path);
        drop(client);
        let restarted = fixture.client();
        assert_eq!(run(restarted.projects()).unwrap(), vec![renamed]);
        assert!(
            directory.is_dir(),
            "alias rename must not move the directory"
        );
    }
    #[test]
    fn removed_project_hides_agent_sessions_by_id_until_reregistered() {
        let fixture = Fixture::new();
        let directory = fixture.0.join("agent-project");
        std::fs::create_dir(&directory).unwrap();
        let client = fixture.client();
        let project =
            run(client.create_project("Agent project", directory.to_str(), false)).unwrap();
        let registry = fixture.0.join("data/rpc/agent-sessions.json");
        std::fs::write(
            &registry,
            serde_json::to_vec(&json!({
                "schemaVersion": 1,
                "records": {"existing-agent": {
                    "binding": {"backend": "codex"},
                    "cwd": directory,
                    "summary": {
                        "sessionId": "existing-agent", "projectId": project.id,
                        "title": "A preserved conversation", "status": "idle",
                        "createdAt": 1, "updatedAt": 1, "lastSeq": 0
                    }
                }}
            }))
            .unwrap(),
        )
        .unwrap();
        drop(client);
        let client = fixture.client();
        assert!(run(client.get_session("existing-agent")).is_ok());
        run(client.remove_project(&project.id)).unwrap();
        drop(client);

        let restarted = fixture.client();
        assert_eq!(run(restarted.sessions()).unwrap(), []);
        assert!(matches!(
            run(restarted.snapshot("existing-agent")),
            Err(WorkspaceError::Local(LocalError::NotFound(_)))
        ));
        assert!(matches!(
            run(restarted.delete_session("existing-agent")),
            Err(WorkspaceError::Local(LocalError::NotFound(_)))
        ));
        let restored =
            run(restarted.create_project("Agent project", directory.to_str(), false)).unwrap();
        assert_eq!(restored.id, project.id);
        let session = run(restarted.get_session("existing-agent")).unwrap();
        assert_eq!(session.title.as_deref(), Some("A preserved conversation"));
    }

    #[test]
    fn canonical_duplicate_registration_reuses_original_alias() {
        let fixture = Fixture::new();
        let directory = fixture.0.join("existing");
        std::fs::create_dir(&directory).unwrap();
        let client = fixture.client();
        let first = run(client.create_project("First", directory.to_str(), false)).unwrap();
        let alternate = directory.join(".");
        assert_eq!(
            run(client.create_project("Second", alternate.to_str(), false)).unwrap(),
            first
        );
        assert_eq!(run(client.projects()).unwrap().len(), 1);
    }
    #[test]
    fn configured_projects_root_scopes_browse_and_default_creation() {
        let fixture = Fixture::new();
        let projects = fixture.0.join("user-work");
        std::fs::create_dir_all(projects.join("visible")).unwrap();
        let client = LocalWorkspace::with_session_dir_and_projects_root(
            "not-started-by-project-tests".into(),
            fixture.0.join("data"),
            None,
            Some(projects.clone().into_os_string()),
            None,
        )
        .unwrap();
        let listing = run(client.project_folders("")).unwrap();
        let canonical = std::fs::canonicalize(&projects).unwrap();
        assert_eq!(Path::new(&listing.root), canonical.as_path());
        assert_eq!(listing.folders.len(), 1);
        assert_eq!(listing.folders[0].name, "visible");
        let created = run(client.create_project("New project", None, false)).unwrap();
        assert_eq!(Path::new(&created.path), canonical.join("New project"));
    }

    #[test]
    fn invalid_projects_root_is_rejected_without_fallback() {
        let data = Path::new("/tmp/rpi-work-test-data");
        assert!(
            resolve_projects_root(data, Some(OsString::from("relative-work"))).is_err(),
            "relative projects root must fail"
        );
        assert!(
            resolve_projects_root(data, Some(OsString::new())).is_err(),
            "empty projects root must fail"
        );
        assert_eq!(
            resolve_projects_root(data, None).unwrap(),
            data.join("managed-projects")
        );
    }

    #[test]
    fn explicit_creation_and_managed_creation_are_distinct_from_open() {
        let fixture = Fixture::new();
        let client = fixture.client();
        let explicit = fixture.0.join("explicit-new-directory");
        let created =
            run(client.create_project_directory("Explicit alias", &explicit, false)).unwrap();
        assert!(explicit.is_dir());
        assert_eq!(created.name, "Explicit alias");
        assert!(run(client.create_project_directory("No overwrite", &explicit, false)).is_err());
        let managed = run(client.create_project("Managed", None, false)).unwrap();
        assert!(Path::new(&managed.path).is_dir());
        let missing = fixture.0.join("not-created-by-open");
        assert!(run(client.create_project("Missing", missing.to_str(), false)).is_err());
        assert!(!missing.exists());
        assert!(
            run(client.create_project_directory("Relative", Path::new("relative-project"), false))
                .is_err()
        );
        assert_eq!(run(client.projects()).unwrap().len(), 2);
    }
    #[test]
    fn failed_registration_rolls_back_only_new_directory() {
        let fixture = Fixture::new();
        let client = fixture.client();
        // Force alias persistence to fail after directory creation.
        std::fs::create_dir(fixture.0.join("data/rpc/projects.json")).unwrap();
        let path = fixture.0.join("rolled-back");
        assert!(run(client.create_project_directory("Alias", &path, false)).is_err());
        assert!(!path.exists());
        assert_eq!(run(client.projects()).unwrap().len(), 0);
        let existing = fixture.0.join("existing");
        std::fs::create_dir(&existing).unwrap();
        std::fs::write(existing.join("keep.txt"), "untouched").unwrap();
        assert!(run(client.create_project_directory("Alias", &existing, true)).is_err());
        assert_eq!(
            std::fs::read_to_string(existing.join("keep.txt")).unwrap(),
            "untouched"
        );
    }

    #[test]
    fn offline_summary_preserves_registry_project_and_preferences() {
        let fixture = Fixture::new();
        let directory = fixture.0.join("project");
        std::fs::create_dir(&directory).unwrap();
        let client = fixture.client();
        let project = run(client.create_project("Alias", directory.to_str(), false)).unwrap();
        let service = client.project_service(&project.id).unwrap();
        std::fs::write(
            &service.config.registry,
            serde_json::to_vec(&json!({
                "sessions": [{"sessionId": "offline", "projectId": project.id, "title": "Title"}],
                "preferences": {"offline": {"pinned": true, "archived": true}}
            }))
            .unwrap(),
        )
        .unwrap();
        // A new service must load the on-disk registry, not a fabricated host.
        run(client.shutdown());
        let restarted = fixture.client();
        let summary = run(restarted.get_session("offline")).unwrap();
        assert_eq!(summary.project_id, Some(project.id));
        assert!(summary.archived && summary.pinned);
        assert_eq!(summary.title.as_deref(), Some("Title"));
        assert_eq!(summary.status, "offline");
        run(restarted.shutdown());
    }

    #[test]
    fn shutdown_waits_for_host_start_lease_and_is_permanent() {
        run(async {
            let fixture = Fixture::new();
            let client = fixture.client();
            let lease = client.inner.lifecycle.read().await;
            let shutdown = client.shutdown();
            tokio::pin!(shutdown);
            assert!(
                tokio::time::timeout(Duration::from_millis(10), &mut shutdown)
                    .await
                    .is_err()
            );
            assert!(client.health().await.is_ok());
            drop(lease);
            shutdown.await;
            client.shutdown().await;
            assert!(matches!(
                client.create_session(None).await,
                Err(WorkspaceError::Local(LocalError::Shutdown))
            ));
            assert!(
                fixture.client().health().await.is_ok(),
                "restart requires a new facade"
            );
        });
    }

    #[test]
    fn services_use_explicit_canonical_roots_and_per_project_registries() {
        let fixture = Fixture::new();
        let directory = fixture.0.join("project");
        std::fs::create_dir(&directory).unwrap();
        let client = fixture.client();
        let project = run(client.create_project("Alias", directory.to_str(), false)).unwrap();
        let service = client.project_service(&project.id).unwrap();
        assert_eq!(
            service.config.project,
            std::fs::canonicalize(directory).unwrap()
        );
        assert_eq!(
            service.config.registry,
            fixture
                .0
                .join("data/rpc/projects")
                .join(project.id)
                .join("sessions.json")
        );
        run(client.shutdown());
        assert!(matches!(
            run(client.projects()),
            Err(WorkspaceError::Local(LocalError::Shutdown))
        ));
    }
}
