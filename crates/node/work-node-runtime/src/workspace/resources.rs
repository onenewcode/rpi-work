//! Authorization/resolution only. Lifecycle, selection journal and install engine are core/native.
use super::{
    Arc, LocalError, LocalWorkspace, Path, PathBuf, Registry, ReplyKind, Service, Value,
    WorkspaceError, json, service, unsupported, workspace,
};
use fs2::FileExt;
use rpi_extcore::resources::{
    ApplyResourcesRequest, MainPackage, NativeBinding, ResourceError, ResourceErrorKind,
    ResourceHistoryCursor, ResourceHistoryRequest, ResourceObservation, ResourceOperation,
    ResourceOperationStatus, ResourceResult, ResourceScope, ResourceSelection, ResourceTools,
    local::{
        LocalResourceOperation, LocalResourceRequest, LocalResourceResult, ResourceKind,
        capabilities,
    },
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use work_node_api::api::{
    NativeApply, NativeCatalog, NativeConfiguration, NativeCopySource, NativeCreate, NativeDesired,
    NativeKind, NativeManagement, NativeOperation, NativeOperationStatus, NativeProjectResources,
    NativeReadiness, NativeReceipt, NativeReference, NativeReleaseBlock, NativeReleaseReport,
    NativeResource, NativeResourceReferences, NativeResourceUsage, NativeScope, NativeSelection,
    NativeSessionResources, NativeTools,
};

mod legacy_extensions;
mod plugin_install;
mod skill_import;

fn installed_global_extension(catalog: &NativeCatalog, name: &str) -> bool {
    catalog.resources.iter().any(|entry| {
        entry.scope == NativeScope::Global
            && entry.kind == NativeKind::Extension
            && entry.facts["installed"] == true
            && (entry.name == name || entry.facts["uninstallPackage"] == name)
    })
}

pub(super) fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn resource_reference(
    project: &str,
    scope: NativeScope,
    kind: NativeKind,
    name: &str,
    facts: &Value,
) -> Result<String, WorkspaceError> {
    let identity = json!([
        project,
        scope,
        kind,
        name,
        facts["recordedDigest"],
        facts["path"]
    ]);
    let identity = if facts["ownership"] == "legacy-native" {
        json!([
            identity,
            facts["uninstallPackage"],
            facts["version"],
            facts["observed"]["sha256"]
        ])
    } else {
        identity
    };
    Ok(digest(
        &serde_json::to_vec(&identity).map_err(LocalError::from)?,
    ))
}

fn resource_scope_busy(result: &LocalResourceResult) -> bool {
    !result.success
        && (result.observation["data"]["outcome"] == "inUse"
            || result.observation["error"]
                .as_str()
                .is_some_and(|error| error.contains("resource scope is in use")))
}

fn selection_references(selection: &ResourceSelection, resource: &NativeResource) -> bool {
    let paths = match resource.kind {
        NativeKind::Package => {
            return selection.main_package.as_ref().is_some_and(|package| {
                package.name.eq_ignore_ascii_case(&resource.name)
                    && package
                        .scope
                        .is_none_or(|saved| saved == scope(resource.scope))
            });
        }
        NativeKind::Skill => &selection.skills,
        NativeKind::Extension => &selection.extensions,
    };
    let Some(path) = resource.facts["path"].as_str().map(Path::new) else {
        return false;
    };
    let matches = |selected: &Path, installed: &Path| {
        selected == installed
            || (resource.kind == NativeKind::Skill && selected.starts_with(installed))
    };
    let canonical = path.canonicalize().ok();
    paths.iter().map(Path::new).any(|selected| {
        matches(selected, path)
            || canonical.as_ref().is_some_and(|installed| {
                selected
                    .canonicalize()
                    .is_ok_and(|selected| matches(&selected, installed))
            })
    })
}

pub(super) fn invalid(message: &str) -> WorkspaceError {
    LocalError::InvalidInput(message.into()).into()
}
pub(super) fn conflict(message: &str) -> WorkspaceError {
    LocalError::Service {
        kind: ReplyKind::Conflict,
        message: message.into(),
    }
    .into()
}
pub(super) fn resource_error(error: ResourceError) -> WorkspaceError {
    let kind = match error.kind {
        ResourceErrorKind::InvalidInput => ReplyKind::InvalidInput,
        ResourceErrorKind::Conflict => ReplyKind::Conflict,
        ResourceErrorKind::Unsupported => ReplyKind::Unsupported,
        ResourceErrorKind::LimitExceeded => ReplyKind::LimitExceeded,
        ResourceErrorKind::Unavailable | ResourceErrorKind::Storage => ReplyKind::Unavailable,
    };
    LocalError::Service {
        kind,
        message: error.message,
    }
    .into()
}
fn scope(s: NativeScope) -> ResourceScope {
    match s {
        NativeScope::Project => ResourceScope::Project,
        NativeScope::Global => ResourceScope::Global,
    }
}
fn kind(k: NativeKind) -> ResourceKind {
    match k {
        NativeKind::Package => ResourceKind::Package,
        NativeKind::Skill => ResourceKind::Skill,
        NativeKind::Extension => ResourceKind::Extension,
    }
}
pub(super) fn safe_relative(value: &str) -> Result<PathBuf, WorkspaceError> {
    if value.is_empty()
        || value.len() > 240
        || value.contains('\\')
        || value.contains(':')
        || value.chars().any(char::is_control)
    {
        return Err(invalid("expected bounded project-relative path"));
    }
    let path = Path::new(value);
    if path
        .components()
        .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        return Err(invalid("relative path traversal rejected"));
    }
    Ok(path.into())
}
/// Refuse symlink/junction ancestors before source or immutable IO. This is
/// a bounded cooperative check, not protection from malicious concurrent OS
/// writers swapping directory entries after admission (documented limitation).
pub(super) fn plain_directory(path: &Path, create: bool) -> Result<(), WorkspaceError> {
    let ancestors: Vec<_> = path
        .ancestors()
        .filter(|p| !p.as_os_str().is_empty())
        .collect();
    if ancestors.len() > 64 {
        return Err(invalid("directory nesting exceeds limit"));
    }
    for directory in ancestors.into_iter().rev() {
        let meta = match std::fs::symlink_metadata(directory) {
            Ok(meta) => meta,
            Err(e) if create && e.kind() == std::io::ErrorKind::NotFound => {
                match std::fs::create_dir(directory) {
                    Ok(()) => (),
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => (),
                    Err(error) => return Err(LocalError::from(error).into()),
                }
                std::fs::symlink_metadata(directory).map_err(LocalError::from)?
            }
            Err(e) => return Err(LocalError::from(e).into()),
        };
        if !meta.is_dir() || meta.file_type().is_symlink() {
            return Err(invalid("directory symlink/special file rejected"));
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 {
                return Err(invalid("directory reparse point rejected"));
            }
        }
    }
    Ok(())
}
fn observation_matches(actual: &Value, saved: &ResourceObservation) -> bool {
    actual["hostId"] == saved.generation
        && serde_json::from_value::<NativeBinding>(actual["binding"].clone())
            .is_ok_and(|binding| binding == saved.binding)
}
/// Publish a fully synced same-filesystem staging inode without replacing an
/// existing identity. A failed publication retains staging bytes for diagnosis.
pub(super) fn immutable(path: &Path, bytes: &[u8]) -> Result<(), WorkspaceError> {
    use std::io::{Read, Write};
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    if bytes.len() > 8 * 1024 * 1024 {
        return Err(invalid("immutable content exceeds 8 MiB"));
    }
    let parent = path.parent().ok_or_else(|| invalid("missing parent"))?;
    plain_directory(parent, true)?;
    let compare = || -> Result<(), WorkspaceError> {
        let meta = std::fs::symlink_metadata(path).map_err(LocalError::from)?;
        if !meta.is_file() || meta.file_type().is_symlink() || meta.len() != bytes.len() as u64 {
            return Err(conflict(
                "immutable identity differs; original bytes retained",
            ));
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 {
                return Err(invalid("immutable reparse point rejected"));
            }
        }
        let mut actual = Vec::new();
        std::fs::File::open(path)
            .map_err(LocalError::from)?
            .take(bytes.len() as u64 + 1)
            .read_to_end(&mut actual)
            .map_err(LocalError::from)?;
        if actual != bytes {
            return Err(conflict(
                "immutable content/provenance differs; original retained",
            ));
        }
        Ok(())
    };
    if path.try_exists().map_err(LocalError::from)? {
        return compare();
    }
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let stage = parent.join(format!(".rpi-work-stage-{}-{time}-{n}", std::process::id()));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&stage)
        .map_err(LocalError::from)?;
    file.write_all(bytes).map_err(LocalError::from)?;
    file.sync_all().map_err(LocalError::from)?;
    drop(file);
    // hard_link is no-replace and atomic on supported local filesystems. We do
    // not fall back to create+write(final) on unsupported/network filesystems.
    match std::fs::hard_link(&stage, path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => compare()?,
        Err(e) => {
            eprintln!(
                "immutable hard_link failed: kind={:?} os={:?}; staging retained",
                e.kind(),
                e.raw_os_error()
            );
            return Err(LocalError::from(e).into());
        }
    }
    std::fs::remove_file(stage).map_err(|e| {
        eprintln!(
            "immutable stage cleanup failed: kind={:?} os={:?}; final/staging retained",
            e.kind(),
            e.raw_os_error()
        );
        LocalError::from(e)
    })?;
    Ok(())
}
impl LocalWorkspace {
    pub(super) fn native_service(&self, id: &str) -> Result<Arc<Service>, WorkspaceError> {
        if self.contains_agent_session(id)? {
            return Err(unsupported("exact native resources", "acp"));
        }
        self.session_service(id)
    }
    async fn catalog_for_scopes(
        &self,
        service: &Service,
        scopes: &[NativeScope],
    ) -> Result<NativeCatalog, WorkspaceError> {
        let profile = capabilities(
            self.inner.executable.clone(),
            service.config.project.clone(),
        )
        .await
        .map_err(resource_error)?
        .profile;
        let project = workspace::Project::new(&service.config.project)
            .map_err(LocalError::from)?
            .id;
        let mut resources = Vec::new();
        let mut diagnostics = Vec::new();
        for &s in scopes {
            let mut receipt = self
                .manage_local_resource(
                    service,
                    LocalResourceRequest {
                        project_id: project.clone(),
                        scope: scope(s),
                        operation: LocalResourceOperation::List,
                    },
                    Some(&profile),
                )
                .await
                .map_err(resource_error)?;
            if !receipt.success {
                return Err(conflict(&format!(
                    "native catalog refused: {}",
                    receipt.observation
                )));
            }
            if !receipt.diagnostics.is_empty() {
                diagnostics.push(receipt.diagnostics);
            }
            let items = receipt.observation["data"]["resources"]
                .as_array_mut()
                .ok_or_else(|| invalid("invalid native catalog resources"))?;
            if s == NativeScope::Global {
                legacy_extensions::add_uninstall_packages(items);
            }
            for facts in std::mem::take(items) {
                let k: NativeKind =
                    serde_json::from_value(facts["kind"].clone()).map_err(LocalError::from)?;
                let name = facts["name"]
                    .as_str()
                    .ok_or_else(|| invalid("invalid installed name"))?
                    .to_owned();
                let reference = resource_reference(&project, s, k, &name, &facts)?;
                let mut resource = NativeResource {
                    reference,
                    scope: s,
                    kind: k,
                    name,
                    facts,
                };
                if let Some(facts) = resource.facts.as_object_mut() {
                    facts.remove("portal");
                    facts.remove("copySupported");
                }
                if resource.copy_name().is_some() {
                    resource.facts["copySupported"] = json!(true);
                }
                if let Some(origin) =
                    super::portal::installed_portal_origin(&self.inner.data, &resource)
                {
                    resource.facts["portal"] = json!(origin);
                }
                resources.push(resource);
            }
        }
        Ok(NativeCatalog {
            protects_saved_references: true,
            manages_global_resources: true,
            profile,
            resources,
            diagnostics,
        })
    }
    pub(super) async fn catalog_for(
        &self,
        service: &Service,
    ) -> Result<NativeCatalog, WorkspaceError> {
        self.catalog_for_scopes(service, &[NativeScope::Project, NativeScope::Global])
            .await
    }
    async fn project_catalog_for(
        &self,
        service: &Service,
    ) -> Result<NativeCatalog, WorkspaceError> {
        self.catalog_for_scopes(service, &[NativeScope::Project])
            .await
    }
    pub async fn native_catalog(&self, project: &str) -> Result<NativeCatalog, WorkspaceError> {
        let _lease = self.inner.lifecycle.read().await;
        let service = self.project_service(project)?;
        self.catalog_for(&service).await
    }
    pub async fn native_global_catalog(&self) -> Result<NativeCatalog, WorkspaceError> {
        let _lease = self.inner.lifecycle.read().await;
        let service = self.service_for_root(&self.inner.control_root)?;
        self.catalog_for_scopes(&service, &[NativeScope::Global])
            .await
    }

    pub async fn native_resource_references(
        &self,
        project: &str,
        reference: &str,
    ) -> Result<NativeResourceReferences, WorkspaceError> {
        let _lease = self.inner.lifecycle.read().await;
        let service = self.project_service(project)?;
        let catalog = self.catalog_for(&service).await?;
        self.resource_reference_report(project, &catalog, reference)
    }

    pub async fn native_global_resource_references(
        &self,
        reference: &str,
    ) -> Result<NativeResourceReferences, WorkspaceError> {
        let _lease = self.inner.lifecycle.read().await;
        let service = self.service_for_root(&self.inner.control_root)?;
        let project = workspace::Project::new(&service.config.project).map_err(LocalError::from)?;
        let catalog = self
            .catalog_for_scopes(&service, &[NativeScope::Global])
            .await?;
        self.resource_reference_report(&project.id, &catalog, reference)
    }

    fn resource_reference_report(
        &self,
        project: &str,
        catalog: &NativeCatalog,
        reference: &str,
    ) -> Result<NativeResourceReferences, WorkspaceError> {
        const DISPLAY_LIMIT: usize = 128;
        let resource = Self::resolve(catalog, reference, None)?;
        let targets = if resource.kind == NativeKind::Extension
            && resource.facts["ownership"] == "legacy-native"
        {
            Self::legacy_uninstall_targets(catalog, resource)?.1
        } else {
            vec![resource]
        };
        let mut entries =
            self.resource_references(project, resource.scope, &targets, DISPLAY_LIMIT + 1)?;
        let more = entries.len() > DISPLAY_LIMIT;
        entries.truncate(DISPLAY_LIMIT);
        Ok(NativeResourceReferences { entries, more })
    }

    fn resolve<'a>(
        catalog: &'a NativeCatalog,
        reference: &str,
        expected: Option<NativeKind>,
    ) -> Result<&'a NativeResource, WorkspaceError> {
        catalog
            .resources
            .iter()
            .find(|r| r.reference == reference && expected.is_none_or(|k| k == r.kind))
            .ok_or_else(|| {
                conflict("installed reference changed or is outside this project; refresh catalog")
            })
    }
    fn authorized_source(
        &self,
        service: &Service,
        source: &str,
    ) -> Result<PathBuf, WorkspaceError> {
        // Local means the execution node, not the browser. No arbitrary DLL/argv session paths.
        let path = Path::new(source);
        let path = if path.is_absolute() {
            path.into()
        } else {
            service.config.project.join(safe_relative(source)?)
        };
        let canonical = std::fs::canonicalize(path).map_err(LocalError::from)?;
        let project = std::fs::canonicalize(&service.config.project).map_err(LocalError::from)?;
        let shipped = self.inner.data.join("shipped");
        let published = self.inner.data.join("artifacts");
        if !canonical.starts_with(project)
            && !canonical.starts_with(shipped)
            && !canonical.starts_with(published)
        {
            return Err(LocalError::Service {
                kind: ReplyKind::AccessDenied,
                message:
                    "source must be inside authorized project or node-owned shipped/artifact roots"
                        .into(),
            }
            .into());
        }
        Ok(canonical)
    }
    pub async fn native_manage(
        &self,
        project: &str,
        request: NativeManagement,
    ) -> Result<NativeReceipt, WorkspaceError> {
        self.manage_resource_request(project, request, false).await
    }

    pub async fn native_manage_global(
        &self,
        request: NativeManagement,
    ) -> Result<NativeReceipt, WorkspaceError> {
        if !matches!(
            request,
            NativeManagement::Inspect { .. } | NativeManagement::Remove { .. }
        ) {
            return Err(invalid(
                "global resource management supports inspection and removal",
            ));
        }
        self.manage_resource_at(None, request, false, None).await
    }

    pub(super) async fn global_extension_exists(
        &self,
        service: &Service,
        names: &[&str],
    ) -> Result<bool, WorkspaceError> {
        let catalog = self
            .catalog_for_scopes(service, &[NativeScope::Global])
            .await?;
        Ok(names
            .iter()
            .any(|name| installed_global_extension(&catalog, name)))
    }

    pub(super) async fn install_global_extension(
        &self,
        service: Arc<Service>,
        name: String,
        source: PathBuf,
        version: String,
    ) -> Result<Option<NativeReceipt>, WorkspaceError> {
        let lease = self.inner.lifecycle.clone().write_owned().await;
        let owner = self.clone();
        tokio::spawn(async move {
            let _lease = lease;
            drop(owner.lock()?);
            let catalog = owner
                .catalog_for_scopes(&service, &[NativeScope::Global])
                .await?;
            if installed_global_extension(&catalog, &name) {
                return Ok(None);
            }
            let source = owner.authorized_source(&service, &source.to_string_lossy())?;
            let project = workspace::Project::new(&service.config.project)
                .map_err(LocalError::from)?
                .id;
            let request = LocalResourceRequest {
                project_id: project.clone(),
                scope: ResourceScope::Global,
                operation: LocalResourceOperation::Install {
                    kind: ResourceKind::Extension,
                    name: name.clone(),
                    source,
                    version: Some(version),
                },
            };
            let receipt = owner
                .run_resource_mutation(&project, NativeScope::Global, true, || {
                    owner.manage_local_resource(&service, request.clone(), Some(&catalog.profile))
                })
                .await?;
            if receipt.success && !owner.global_extension_exists(&service, &[&name]).await? {
                return Err(conflict(
                    "could not confirm the extension in the node's global catalog",
                ));
            }
            Ok(Some(receipt))
        })
        .await
        .map_err(|_| {
            LocalError::Initialization("global extension installation worker failed".into())
        })?
    }

    pub(super) async fn manage_resource_request(
        &self,
        project: &str,
        request: NativeManagement,
        retry_after_idle_release: bool,
    ) -> Result<NativeReceipt, WorkspaceError> {
        self.manage_resource_at(Some(project), request, retry_after_idle_release, None)
            .await
    }

    async fn copy_source(
        &self,
        source: &NativeCopySource,
        target_project: Option<&str>,
        target_catalog: &NativeCatalog,
    ) -> Result<NativeResource, WorkspaceError> {
        if source.project.as_deref() == target_project {
            return Self::resolve(target_catalog, &source.reference, None).cloned();
        }
        let catalog = if let Some(project) = &source.project {
            let service = self.project_service(project)?;
            self.catalog_for(&service).await?
        } else {
            let service = self.service_for_root(&self.inner.control_root)?;
            self.catalog_for_scopes(&service, &[NativeScope::Global])
                .await?
        };
        Self::resolve(&catalog, &source.reference, None).cloned()
    }

    pub(super) async fn manage_resource_at(
        &self,
        project: Option<&str>,
        request: NativeManagement,
        retry_after_idle_release: bool,
        portal_request: Option<work_node_api::api::PortalInstall>,
    ) -> Result<NativeReceipt, WorkspaceError> {
        if project.is_none()
            && !portal_request
                .as_ref()
                .is_some_and(|update| update.scope == NativeScope::Global)
            && !matches!(
                request,
                NativeManagement::Install {
                    scope: NativeScope::Global,
                    ..
                } | NativeManagement::Copy {
                    scope: NativeScope::Global,
                    ..
                } | NativeManagement::Inspect { .. }
                    | NativeManagement::Remove { .. }
            )
        {
            return Err(invalid(
                "node-only resource management requires global scope",
            ));
        }
        if matches!(request, NativeManagement::Inspect { .. }) {
            let _lease = self.inner.lifecycle.read().await;
            return self.manage_resource(project, request, false, None).await;
        }
        let lease = self.inner.lifecycle.clone().write_owned().await;
        let owner = self.clone();
        let project = project.map(str::to_owned);
        // Keep the lease until the native worker settles, even if the caller disconnects.
        tokio::spawn(async move {
            let _lease = lease;
            owner
                .manage_resource(
                    project.as_deref(),
                    request,
                    retry_after_idle_release,
                    portal_request.as_ref(),
                )
                .await
        })
        .await
        .map_err(|_| {
            LocalError::Initialization("native resource management worker failed".into())
        })?
    }

    #[allow(clippy::too_many_lines)]
    async fn manage_resource(
        &self,
        project: Option<&str>,
        request: NativeManagement,
        retry_after_idle_release: bool,
        portal_request: Option<&work_node_api::api::PortalInstall>,
    ) -> Result<NativeReceipt, WorkspaceError> {
        let target_project = project;
        let (service, catalog, project) = if let Some(project) = project {
            let service = self.project_service(project)?;
            let catalog = self.catalog_for(&service).await?;
            (service, catalog, project.to_owned())
        } else {
            let service = self.service_for_root(&self.inner.control_root)?;
            let catalog = self
                .catalog_for_scopes(&service, &[NativeScope::Global])
                .await?;
            let control = workspace::Project::new(&service.config.project)
                .map_err(LocalError::from)?
                .id;
            (service, catalog, control)
        };
        let project = project.as_str();
        let mut copy_origin = None;
        let mut copy_extension = false;
        let (s, operation) = match request {
            NativeManagement::ImportSkill { files } => {
                return self.import_skill(project, &service, &catalog, files).await;
            }
            NativeManagement::Recover { scope: s } => (s, LocalResourceOperation::Recover),
            NativeManagement::Inspect { ref reference } => {
                let r = Self::resolve(&catalog, reference, None)?;
                (
                    r.scope,
                    LocalResourceOperation::Inspect {
                        kind: kind(r.kind),
                        name: r.name.clone(),
                    },
                )
            }
            NativeManagement::Remove { ref reference } => {
                let r = Self::resolve(&catalog, reference, None)?;
                if r.kind == NativeKind::Extension && r.facts["installed"] == true {
                    return self
                        .remove_installed_extension(project, &service, &catalog, r)
                        .await;
                }
                self.check_resource_references(project, r)?;
                (
                    r.scope,
                    LocalResourceOperation::Remove {
                        kind: kind(r.kind),
                        name: r.name.clone(),
                    },
                )
            }
            NativeManagement::Install {
                scope: s,
                kind: k,
                name,
                source,
                version,
                trusted,
            } => {
                if !trusted {
                    return Err(invalid(
                        "explicit trusted-source authorization required; install does not compile",
                    ));
                }
                let source = self.authorized_source(&service, &source)?;
                if let Some(existing) = catalog.resources.iter().find(|resource| {
                    resource.scope == s
                        && resource.kind == k
                        && resource.name.eq_ignore_ascii_case(&name)
                }) {
                    self.check_resource_references(project, existing)?;
                }
                (
                    s,
                    LocalResourceOperation::Install {
                        kind: kind(k),
                        name,
                        source,
                        version,
                    },
                )
            }
            NativeManagement::Copy {
                source,
                scope: s,
                trusted,
            } => {
                if !trusted {
                    return Err(invalid(
                        "explicit trusted-source authorization required for resource copy",
                    ));
                }
                let resource = self.copy_source(&source, target_project, &catalog).await?;
                let name = resource.copy_name().ok_or_else(|| {
                    conflict("installed source is incomplete or has changed; refresh the resource catalog")
                })?;
                if portal_request
                    .is_some_and(|request| !super::portal::matches_portal_copy(request, &resource))
                {
                    return Err(conflict(
                        "installed source does not match the reviewed portal release",
                    ));
                }
                if catalog.resources.iter().any(|item| {
                    item.scope == s
                        && item.kind == resource.kind
                        && item.name.eq_ignore_ascii_case(name)
                }) {
                    return Err(conflict(
                        "the destination already has a resource with this name",
                    ));
                }
                // This path comes from the node's freshly resolved native catalog.
                // Native installation validates and snapshots the full source tree.
                let source = PathBuf::from(resource.facts["path"].as_str().unwrap_or_default());
                if !source.is_absolute() {
                    return Err(invalid("installed resource path must be absolute"));
                }
                copy_extension = resource.kind == NativeKind::Extension;
                copy_origin = super::portal::installed_portal_origin(&self.inner.data, &resource);
                (
                    s,
                    LocalResourceOperation::Install {
                        kind: kind(resource.kind),
                        name: name.to_owned(),
                        source,
                        version: resource.facts["version"].as_str().map(str::to_owned),
                    },
                )
            }
            NativeManagement::Update {
                ref reference,
                ref source,
                ref version,
                trusted,
            }
            | NativeManagement::Reinstall {
                ref reference,
                ref source,
                ref version,
                trusted,
            } => {
                if !trusted {
                    return Err(invalid("explicit trusted-source authorization required"));
                }
                let r = Self::resolve(&catalog, reference, None)?;
                if portal_request
                    .is_some_and(|update| !super::portal::matches_portal_update(update, r))
                {
                    return Err(conflict(
                        "installed portal resource changed; refresh and review the update again",
                    ));
                }
                let source = self.authorized_source(&service, source)?;
                self.check_resource_references(project, r)?;
                let op = if matches!(request, NativeManagement::Update { .. }) {
                    LocalResourceOperation::Update {
                        kind: kind(r.kind),
                        name: r.name.clone(),
                        source,
                        version: version.clone(),
                    }
                } else {
                    LocalResourceOperation::Reinstall {
                        kind: kind(r.kind),
                        name: r.name.clone(),
                        source,
                        version: version.clone(),
                    }
                };
                (r.scope, op)
            }
        };
        let run = || {
            self.manage_local_resource(
                &service,
                LocalResourceRequest {
                    project_id: project.into(),
                    scope: scope(s),
                    operation: operation.clone(),
                },
                Some(&catalog.profile),
            )
        };
        let result = self
            .run_resource_mutation(project, s, retry_after_idle_release || copy_extension, run)
            .await?;
        if let Some(origin) = copy_origin.filter(|_| result.success) {
            super::portal::record_copy_origin(&self.inner.data, &result, &origin)?;
        }
        Ok(result)
    }
    async fn remove_installed_extension(
        &self,
        project: &str,
        service: &Service,
        catalog: &NativeCatalog,
        resource: &NativeResource,
    ) -> Result<NativeReceipt, WorkspaceError> {
        let legacy_package = if resource.facts["ownership"] == "legacy-native" {
            let (package, targets) = Self::legacy_uninstall_targets(catalog, resource)?;
            self.ensure_resources_unreferenced(project, resource.scope, &targets)?;
            Some(package)
        } else {
            self.check_resource_references(project, resource)?;
            None
        };
        let run = || async {
            if let Some(package) = legacy_package {
                return legacy_extensions::uninstall(service, resource, package).await;
            }
            self.manage_local_resource(
                service,
                LocalResourceRequest {
                    project_id: project.into(),
                    scope: scope(resource.scope),
                    operation: LocalResourceOperation::Remove {
                        kind: ResourceKind::Extension,
                        name: resource.name.clone(),
                    },
                },
                Some(&catalog.profile),
            )
            .await
        };
        self.run_resource_mutation(project, resource.scope, true, run)
            .await
    }

    async fn run_resource_mutation<Fut>(
        &self,
        project: &str,
        scope: NativeScope,
        retry_after_idle_release: bool,
        run: impl Fn() -> Fut,
    ) -> Result<NativeReceipt, WorkspaceError>
    where
        Fut: Future<Output = ResourceResult<LocalResourceResult>>,
    {
        let mut result = run().await.map_err(resource_error)?;
        if retry_after_idle_release && resource_scope_busy(&result) {
            // Retire idle Work hosts only after native management reports a lease conflict.
            let release = self.release_resource_hosts(project, scope).await?;
            if release.blocked.is_empty() && !release.released.is_empty() {
                result = run().await.unwrap_or_else(|_| LocalResourceResult {
                    success: false,
                    observation: json!({"data": {"outcome": "unconfirmed"}}),
                    diagnostics: String::new(),
                });
            }
            if !release.released.is_empty() {
                result.observation["releasedSessions"] = json!(release.released);
            }
        }
        if retry_after_idle_release && resource_scope_busy(&result) {
            result.observation["data"] = json!({"outcome": "inUse"});
        }
        Ok(NativeReceipt {
            success: result.success,
            observation: result.observation,
            diagnostics: result.diagnostics,
        })
    }

    fn check_resource_references(
        &self,
        project: &str,
        resource: &NativeResource,
    ) -> Result<(), WorkspaceError> {
        self.ensure_resources_unreferenced(project, resource.scope, &[resource])
    }

    fn ensure_resources_unreferenced(
        &self,
        project: &str,
        scope: NativeScope,
        resources: &[&NativeResource],
    ) -> Result<(), WorkspaceError> {
        match self
            .resource_references(project, scope, resources, 1)?
            .first()
        {
            Some(NativeResourceUsage::ProjectDefault { .. }) => Err(conflict(
                "resource is referenced by a saved project configuration",
            )),
            Some(NativeResourceUsage::Session { .. }) => Err(conflict(
                "resource is referenced by a saved session configuration",
            )),
            None => Ok(()),
        }
    }

    fn resource_references(
        &self,
        project: &str,
        scope: NativeScope,
        resources: &[&NativeResource],
        limit: usize,
    ) -> Result<Vec<NativeResourceUsage>, WorkspaceError> {
        let mut entries = Vec::new();
        if scope == NativeScope::Project {
            self.collect_project_references(project, resources, limit, &mut entries)?;
            return Ok(entries);
        }

        // Saved references survive archival and an unavailable project root.
        let projects = self.inner.data.join("rpc/projects");
        plain_directory(&projects, false)?;
        for entry in std::fs::read_dir(projects).map_err(LocalError::from)? {
            let entry = entry.map_err(LocalError::from)?;
            let entry_type = entry.file_type().map_err(LocalError::from)?;
            if entry_type.is_symlink() {
                return Err(invalid("project registry directory symlink rejected"));
            }
            if entry_type.is_dir() {
                let name = entry.file_name();
                let id = name
                    .to_str()
                    .ok_or_else(|| invalid("invalid project registry identity"))?;
                self.collect_project_references(id, resources, limit, &mut entries)?;
                if entries.len() == limit {
                    break;
                }
            }
        }
        Ok(entries)
    }

    fn collect_project_references(
        &self,
        project: &str,
        resources: &[&NativeResource],
        limit: usize,
        entries: &mut Vec<NativeResourceUsage>,
    ) -> Result<(), WorkspaceError> {
        if let Some(intent) = self.read_project_resource_intent(project)? {
            for resource in resources {
                let reference = resource_reference(
                    project,
                    resource.scope,
                    resource.kind,
                    &resource.name,
                    &resource.facts,
                )?;
                if intent.target.main_package == reference
                    || intent.target.skills.contains(&reference)
                    || intent.target.extensions.contains(&reference)
                {
                    entries.push(NativeResourceUsage::ProjectDefault {
                        project_id: project.into(),
                    });
                    break;
                }
            }
        }
        if entries.len() == limit {
            return Ok(());
        }
        let registry =
            Registry::load(self.registry_path(project)).map_err(LocalError::Initialization)?;
        let references = |selection: &ResourceSelection| {
            resources
                .iter()
                .any(|resource| selection_references(selection, resource))
        };
        for entry in registry.entries() {
            let Some(configuration) = registry.resource_configuration(&entry.session_id) else {
                continue;
            };
            let saved = configuration.revision != 0 && references(&configuration.selection);
            let pending = configuration.operations.iter().any(|operation| {
                matches!(
                    operation.status,
                    ResourceOperationStatus::Pending | ResourceOperationStatus::Blocked
                ) && references(&operation.request.target)
            });
            if saved || pending {
                entries.push(NativeResourceUsage::Session {
                    project_id: project.into(),
                    session_id: entry.session_id.clone(),
                    title: entry
                        .title
                        .as_ref()
                        .map(|title| title.chars().take(160).collect()),
                    archived: registry.preferences(&entry.session_id).archived,
                    saved,
                    pending,
                });
                if entries.len() == limit {
                    break;
                }
            }
        }
        Ok(())
    }

    pub(super) async fn resolve_selection(
        &self,
        service: &Service,
        target: NativeSelection,
    ) -> Result<ResourceSelection, WorkspaceError> {
        let catalog = self.catalog_for(service).await?;
        let main = Self::resolve(&catalog, &target.main_package, Some(NativeKind::Package))?;
        if main.facts["ownership"] != "resource" || main.facts["installed"] != true {
            return Err(invalid("select a native manager-owned installed Package"));
        }
        let root = PathBuf::from(
            main.facts["path"]
                .as_str()
                .ok_or_else(|| invalid("missing installed root"))?,
        );
        let root = std::fs::canonicalize(root).map_err(LocalError::from)?;
        for instruction in &target.package_instructions {
            let path = std::fs::canonicalize(root.join(safe_relative(instruction)?))
                .map_err(LocalError::from)?;
            if !path.starts_with(&root) || !path.is_file() {
                return Err(invalid(
                    "Package instruction escapes installed canonical root",
                ));
            }
        }
        let paths = |references: &[String], expected| -> Result<Vec<String>, WorkspaceError> {
            references
                .iter()
                .map(|reference| {
                    let r = Self::resolve(&catalog, reference, Some(expected))?;
                    if r.facts["ownership"] != "resource" || r.facts["installed"] != true {
                        return Err(invalid("resource is not manager-owned installed content"));
                    }
                    let field = if expected == NativeKind::Skill {
                        "skills"
                    } else {
                        "extensions"
                    };
                    r.facts["selectable"][field][0]
                        .as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| invalid("native resource has no selectable entry"))
                })
                .collect()
        };
        if target.supplementary_instructions.len() > 64 * 1024 {
            return Err(invalid(
                "supplementary instruction text exceeds native 64 KiB",
            ));
        }
        let mut instructions = Vec::new();
        if !target.supplementary_instructions.is_empty() {
            let bytes = target.supplementary_instructions.as_bytes();
            let path = self
                .inner
                .data
                .join("instructions")
                .join(format!("{}.md", digest(bytes)));
            immutable(&path, bytes)?;
            instructions.push(path.to_string_lossy().into_owned());
        }
        let selection = ResourceSelection {
            version: 1,
            main_package: Some(MainPackage {
                name: main.name.clone(),
                scope: Some(scope(main.scope)),
                instructions: target.package_instructions,
            }),
            skills: paths(&target.skills, NativeKind::Skill)?,
            extensions: paths(&target.extensions, NativeKind::Extension)?,
            instructions,
            tools: serde_json::from_value(
                serde_json::to_value(target.tools).map_err(LocalError::from)?,
            )
            .map_err(LocalError::from)?,
        };
        selection.validate().map_err(resource_error)?;
        Ok(selection)
    }
    pub async fn native_session_resources(
        &self,
        id: &str,
    ) -> Result<NativeSessionResources, WorkspaceError> {
        let _lease = self.inner.lifecycle.read().await;
        let service = self.native_service(id)?;
        let catalog = self.catalog_for(&service).await?;
        let saved = service
            .resource_configuration(id)
            .await
            .map_err(resource_error)?;
        let operations: Vec<_> = service
            .resource_operations(id)
            .await
            .map_err(resource_error)?
            .iter()
            .map(|op| self.project_operation(&catalog, op, id))
            .collect();
        let configuration = saved.as_ref().map(|c| NativeConfiguration {
            revision: c.revision,
            desired: self.project_selection(&catalog, &c.selection),
            historical_observation: c.observation.as_ref().map(|o| o.body.clone()),
        });
        let (actual, diagnostic) = match service.live_session(id).await {
            Some(host) => match host.resource_state().await { Ok(state) => (Some(state.body), None), Err(e) => (None, Some(e.to_string())) },
            None => (None, Some("No live verified host; saved observations are historical. Read blocked history or reopen/recover the original operation.".into())),
        };
        let pending = operations.last().filter(|op| {
            matches!(
                op.status,
                NativeOperationStatus::Pending | NativeOperationStatus::Blocked
            )
        });
        let readiness = if let Some(op) = pending {
            if op.status == NativeOperationStatus::Pending {
                NativeReadiness::Applying
            } else {
                NativeReadiness::Blocked
            }
        } else if configuration.is_none() {
            NativeReadiness::Legacy
        } else if actual.as_ref().is_some_and(|a| {
            saved
                .as_ref()
                .and_then(|c| c.observation.as_ref())
                .is_some_and(|o| observation_matches(a, o))
        }) {
            NativeReadiness::Verified
        } else if actual.is_some() {
            NativeReadiness::Unknown
        } else {
            NativeReadiness::Closed
        };
        let executable = match readiness {
            NativeReadiness::Verified => Some(true),
            NativeReadiness::Legacy | NativeReadiness::Unknown => None,
            _ => Some(false),
        };
        let generation = actual
            .as_ref()
            .and_then(|a| a["hostId"].as_str())
            .map(str::to_owned);
        Ok(NativeSessionResources {
            configuration,
            operations,
            readiness,
            executable,
            actual,
            generation,
            diagnostic,
        })
    }
    pub async fn native_apply(
        &self,
        id: &str,
        request: NativeApply,
    ) -> Result<NativeOperation, WorkspaceError> {
        let lease = self.inner.lifecycle.clone().read_owned().await;
        let owner = self.clone();
        let id = id.to_owned();
        tokio::spawn(async move {
            let _lease = lease;
            owner.apply_session_resources(&id, request).await
        })
        .await
        .map_err(|_| {
            LocalError::Initialization("session resource configuration worker failed".into())
        })?
    }
    async fn apply_session_resources(
        &self,
        id: &str,
        request: NativeApply,
    ) -> Result<NativeOperation, WorkspaceError> {
        let service = self.native_service(id)?;
        let intent_path = self.resource_intent_path(id, &request.operation_id);
        let intent = match read_intent_bytes(&intent_path) {
            Ok(bytes) if bytes.len() <= 128 * 1024 => {
                let intent: WorkIntent =
                    serde_json::from_slice(&bytes).map_err(LocalError::from)?;
                if intent.request != request {
                    return Err(conflict(
                        "operation ID is already bound to different application payload",
                    ));
                }
                // The application can persist intent before core admits it. Resolve a
                // still-unadmitted retry against the current catalog before binding it.
                if service
                    .resource_operation(id, &request.operation_id)
                    .await
                    .map_err(resource_error)?
                    .is_none()
                    && self
                        .resolve_selection(&service, request.target.clone())
                        .await?
                        != intent.native.target
                {
                    return Err(conflict(
                        "saved resource intent no longer resolves to the original selection",
                    ));
                }
                intent
            }
            Ok(_) => {
                return Err(invalid(
                    "stored application resource intent exceeds budget; original retained",
                ));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let target = self
                    .resolve_selection(&service, request.target.clone())
                    .await?;
                let native = ApplyResourcesRequest {
                    expected_revision: request.expected_revision,
                    operation_id: request.operation_id.clone(),
                    target,
                    supersedes_operation_id: request.supersedes_operation_id.clone(),
                };
                let intent = WorkIntent { request, native };
                let bytes = serde_json::to_vec(&intent).map_err(LocalError::from)?;
                if bytes.len() > 128 * 1024 {
                    return Err(invalid(
                        "application resource intent exceeds 128 KiB after encoding; shorten the selection/text before execution",
                    ));
                }
                immutable(&intent_path, &bytes)?;
                intent
            }
            Err(e) => return Err(LocalError::from(e).into()),
        };
        // The cached resolution is immutable and admitted only for the IDENTICAL
        // original application request. Core-owned operations retain their original binding.
        let result = service
            .apply_resources(id.into(), intent.native)
            .await
            .map_err(resource_error)?;
        // A replacement has a new host generation; existing streams must resync normally.
        let catalog = self.catalog_for(&service).await?;
        Ok(self.project_operation(&catalog, &result, id))
    }
    pub(super) async fn project_default_selection(
        &self,
        service: &Service,
        project: &str,
    ) -> Result<Option<ResourceSelection>, WorkspaceError> {
        if let Some(intent) = self.read_project_resource_intent(project)? {
            return self
                .resolve_selection(service, intent.target)
                .await
                .map(Some);
        }
        // Normal session creation must not install or repair a Package as a side
        // effect. Reuse the shipped Package only when it is already an exact,
        // manager-owned project resource; otherwise let the native host choose its
        // ordinary default.
        let catalog = self.project_catalog_for(service).await?;
        let name = "rpi-work-base";
        let Some(existing) = catalog.resources.iter().find(|r| {
            r.scope == NativeScope::Project && r.kind == NativeKind::Package && r.name == name
        }) else {
            return Ok(None);
        };
        if existing.facts["ownership"] != "resource"
            || existing.facts["installed"] != true
            || existing.facts["version"] != "1.0.0"
            || existing.facts["recordedDigest"] != existing.facts["observed"]["sha256"]
        {
            return Ok(None);
        }
        Ok(Some(Self::shipped_resource_selection(name)))
    }

    pub async fn native_project_resources(
        &self,
        project: &str,
    ) -> Result<NativeProjectResources, WorkspaceError> {
        let _lease = self.inner.lifecycle.read().await;
        let service = self.project_service(project)?;
        let intent = self.read_project_resource_intent(project)?;
        let diagnostic = if let Some(value) = intent.as_ref() {
            self.resolve_selection(&service, value.target.clone())
                .await
                .err()
                .map(|error| error.to_string())
        } else {
            None
        };
        Ok(NativeProjectResources {
            revision: intent.as_ref().map_or(0, |value| value.revision),
            selection: intent.map(|value| value.target),
            diagnostic,
        })
    }
    pub async fn native_apply_project(
        &self,
        project: &str,
        request: NativeApply,
    ) -> Result<NativeOperation, WorkspaceError> {
        let _lease = self.inner.lifecycle.read().await;
        let service = self.project_service(project)?;
        // Resolve before changing the project binding so an invalid/deleted resource
        // cannot become the default for future sessions.
        let target = self
            .resolve_selection(&service, request.target.clone())
            .await?;
        let catalog = self.catalog_for(&service).await?;
        let result_revision =
            commit_project_resource_intent(&self.project_resource_path(project), &request)?;
        Ok(NativeOperation {
            retry: None,
            operation_id: request.operation_id,
            expected_revision: request.expected_revision,
            target: self.project_selection(&catalog, &target),
            supersedes_operation_id: request.supersedes_operation_id,
            status: NativeOperationStatus::Applied,
            result_revision: Some(result_revision),
            error: None,
            generation: None,
        })
    }
    pub async fn native_create(
        &self,
        project: &str,
        request: NativeCreate,
    ) -> Result<String, WorkspaceError> {
        let lease = self.inner.lifecycle.clone().read_owned().await;
        let service = self.project_service(project)?;
        let selection = match request.selection {
            Some(target) => self.resolve_selection(&service, target).await?,
            None => match self.read_project_resource_intent(project)? {
                Some(intent) => self.resolve_selection(&service, intent.target).await?,
                None => self.shipped_selection(&service, request.developer).await?,
            },
        };
        let request = service::CreateSessionRequest {
            project_id: Some(project.into()),
            resources: Some(selection),
        };
        let result: Value = self.publish_session(service, request, lease).await?;
        result["sessionId"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| invalid("native create omitted session identity"))
    }
    pub async fn native_release(
        &self,
        project: &str,
        s: NativeScope,
    ) -> Result<NativeReleaseReport, WorkspaceError> {
        let _lease = self.inner.lifecycle.read().await;
        self.project_root(project)?;
        self.release_resource_hosts(project, s).await
    }

    async fn release_resource_hosts(
        &self,
        project: &str,
        s: NativeScope,
    ) -> Result<NativeReleaseReport, WorkspaceError> {
        let services: Vec<_> = if s == NativeScope::Global {
            // Independent core owners cannot provide a batch transaction. Report
            // partial release truthfully; active/Ask/queued owners refuse in core.
            let state = self.lock()?;
            state.services.values().cloned().collect()
        } else {
            vec![self.project_service(project)?]
        };
        let mut report = NativeReleaseReport {
            released: vec![],
            blocked: vec![],
        };
        for service in services {
            let pid = workspace::Project::new(&service.config.project)
                .map_err(LocalError::from)?
                .id;
            match service.release_idle_resources(pid.clone(), scope(s)).await {
                Ok(ids) => report.released.extend(ids),
                Err(error) => report.blocked.push(NativeReleaseBlock {
                    project_id: pid,
                    diagnostic: error.message,
                }),
            }
        }
        Ok(report)
    }
    pub async fn native_saved_history(
        &self,
        id: &str,
        cursor: Option<String>,
    ) -> Result<Value, WorkspaceError> {
        let _lease = self.inner.lifecycle.read().await;
        let service = self.native_service(id)?;
        // Cursor is validated by the core/native reader, not interpreted as a path.
        let cursor: Option<ResourceHistoryCursor> = cursor
            .map(|s| serde_json::from_str(&s))
            .transpose()
            .map_err(LocalError::from)?;
        let request = ResourceHistoryRequest { limit: 64, cursor };
        serde_json::to_value(
            service
                .resource_saved_history(id.into(), request)
                .await
                .map_err(resource_error)?,
        )
        .map_err(LocalError::from)
        .map_err(Into::into)
    }
    pub(super) async fn shipped_selection(
        &self,
        service: &Service,
        developer: bool,
    ) -> Result<ResourceSelection, WorkspaceError> {
        let (name, files) = if developer {
            ("rpi-work-developer", DEVELOPER)
        } else {
            ("rpi-work-base", BASE)
        };
        let source = self.inner.data.join("shipped").join("1.0.0").join(name);
        for (path, bytes) in files {
            immutable(&source.join(path), bytes.as_bytes())?;
        }
        // Session creation only needs the project-owned shipped Package. Do not
        // enumerate the global catalog here: an unrelated oversized global
        // resource must not prevent creating a session.
        let catalog = self.project_catalog_for(service).await?;
        if let Some(existing) = catalog.resources.iter().find(|r| {
            r.scope == NativeScope::Project && r.kind == NativeKind::Package && r.name == name
        }) {
            let recorded = existing.facts["source"].as_str().map(PathBuf::from);
            if existing.facts["ownership"] != "resource"
                || recorded
                    .as_ref()
                    .and_then(|p| std::fs::canonicalize(p).ok())
                    != std::fs::canonicalize(&source).ok()
                || existing.facts["version"] != "1.0.0"
                || existing.facts["recordedDigest"] != existing.facts["observed"]["sha256"]
            {
                return Err(conflict(
                    "shipped Package identity/content is owned by different bytes; inspect and explicitly repair, never overwrite",
                ));
            }
        } else {
            let pid = workspace::Project::new(&service.config.project)
                .map_err(LocalError::from)?
                .id;
            let result = self
                .manage_local_resource(
                    service,
                    LocalResourceRequest {
                        project_id: pid,
                        scope: ResourceScope::Project,
                        operation: LocalResourceOperation::Install {
                            kind: ResourceKind::Package,
                            name: name.into(),
                            source,
                            version: Some("1.0.0".into()),
                        },
                    },
                    Some(&catalog.profile),
                )
                .await
                .map_err(resource_error)?;
            if !result.success {
                return Err(conflict(&format!(
                    "shipped install refused (release owned idle hosts explicitly if leased): {}",
                    result.observation
                )));
            }
        }
        Ok(Self::shipped_resource_selection(name))
    }
    fn shipped_resource_selection(name: &str) -> ResourceSelection {
        ResourceSelection {
            version: 1,
            main_package: Some(MainPackage {
                name: name.into(),
                scope: Some(ResourceScope::Project),
                instructions: vec!["prompts/system.md".into()],
            }),
            skills: vec![],
            extensions: vec![],
            instructions: vec![],
            tools: ResourceTools::Default {},
        }
    }
}
pub(super) const BASE: &[(&str, &str)] = &[
    (
        "prompts/system.md",
        include_str!("../../assets/packages/base/prompts/system.md"),
    ),
    (
        "skills/work-basics/SKILL.md",
        include_str!("../../assets/packages/base/skills/work-basics/SKILL.md"),
    ),
    (
        "PROVENANCE.md",
        "RPI Work shipped base Package, version 1.0.0. Resource-only canonical native layout. Source: assets/packages/base. No build or executable payload.\n",
    ),
];
pub(super) const DEVELOPER: &[(&str, &str)] = &[
    (
        "prompts/system.md",
        include_str!("../../assets/packages/developer/prompts/system.md"),
    ),
    (
        "skills/resource-authoring/SKILL.md",
        include_str!("../../assets/packages/developer/skills/resource-authoring/SKILL.md"),
    ),
    (
        "skills/resource-authoring/references/layout.md",
        include_str!(
            "../../assets/packages/developer/skills/resource-authoring/references/layout.md"
        ),
    ),
    (
        "skills/resource-authoring/templates/system.md",
        "Explain the resource's purpose and concrete operating rules here. Do not claim permissions or tools not actually loaded.\n",
    ),
    (
        "PROVENANCE.md",
        "RPI Work shipped developer Package, version 1.0.0. Resource-only canonical native layout. Source: assets/packages/developer. No build or executable payload.\n",
    ),
];
impl LocalWorkspace {
    fn project_selection(
        &self,
        catalog: &NativeCatalog,
        selection: &ResourceSelection,
    ) -> NativeDesired {
        let reference = |identity: &str, expected: NativeKind, s: Option<ResourceScope>| {
            let found = catalog.resources.iter().find(|r| {
                r.kind == expected
                    && if expected == NativeKind::Package {
                        r.name == identity && scope(r.scope) == s.unwrap_or(ResourceScope::Project)
                    } else {
                        let field = if expected == NativeKind::Skill {
                            "skills"
                        } else {
                            "extensions"
                        };
                        r.facts["selectable"][field]
                            .as_array()
                            .is_some_and(|a| a.iter().any(|p| p.as_str() == Some(identity)))
                    }
            });
            NativeReference { reference: found.map(|r| r.reference.clone()), identity: identity.into(), diagnostic: found.is_none().then(|| "Unresolved installed identity; saved intent retained, not executable authority".into()) }
        };
        let supplementary_instructions = if selection.instructions.is_empty() {
            Some(String::new())
        } else {
            selection
                .instructions
                .iter()
                .map(|p| {
                    let path = Path::new(p);
                    if !path.starts_with(self.inner.data.join("instructions")) {
                        return None;
                    }
                    let metadata = std::fs::symlink_metadata(path).ok()?;
                    if !metadata.is_file() || metadata.len() > 65536 {
                        return None;
                    }
                    std::fs::read_to_string(path).ok()
                })
                .collect::<Option<Vec<_>>>()
                .map(|s| s.join("\n"))
        };
        NativeDesired {
            main_package: selection
                .main_package
                .as_ref()
                .map(|p| reference(&p.name, NativeKind::Package, p.scope)),
            package_instructions: selection
                .main_package
                .as_ref()
                .map_or_else(Vec::new, |p| p.instructions.clone()),
            skills: selection
                .skills
                .iter()
                .map(|p| reference(p, NativeKind::Skill, None))
                .collect(),
            extensions: selection
                .extensions
                .iter()
                .map(|p| reference(p, NativeKind::Extension, None))
                .collect(),
            tools: match &selection.tools {
                ResourceTools::Default {} => NativeTools::Default {},
                ResourceTools::None {} => NativeTools::None {},
                ResourceTools::Only { names } => NativeTools::Only {
                    names: names.clone(),
                },
            },
            supplementary_instructions,
        }
    }
    fn project_resource_path(&self, project: &str) -> PathBuf {
        self.inner
            .data
            .join("project-resource-config")
            .join(format!("{}.json", digest(project.as_bytes())))
    }
    fn read_project_resource_intent(
        &self,
        project: &str,
    ) -> Result<Option<ProjectResourceIntent>, WorkspaceError> {
        read_project_resource_intent(&self.project_resource_path(project))
    }
    fn resource_intent_path(&self, id: &str, operation: &str) -> PathBuf {
        self.inner
            .data
            .join("resource-intents")
            .join(digest(id.as_bytes()))
            .join(format!("{}.json", digest(operation.as_bytes())))
    }
    fn project_operation(
        &self,
        catalog: &NativeCatalog,
        op: &ResourceOperation,
        id: &str,
    ) -> NativeOperation {
        let retry = (|| {
            use std::io::Read;
            let path = self.resource_intent_path(id, &op.request.operation_id);
            let file = std::fs::File::open(path).ok()?;
            if file.metadata().ok()?.len() > 128 * 1024 {
                return None;
            }
            let mut bytes = Vec::new();
            file.take(128 * 1024 + 1).read_to_end(&mut bytes).ok()?;
            let intent: WorkIntent = serde_json::from_slice(&bytes).ok()?;
            (intent.native == op.request).then_some(intent.request)
        })();
        NativeOperation {
            retry,
            operation_id: op.request.operation_id.clone(),
            expected_revision: op.request.expected_revision,
            target: self.project_selection(catalog, &op.request.target),
            supersedes_operation_id: op.request.supersedes_operation_id.clone(),
            status: match op.status {
                ResourceOperationStatus::Pending => NativeOperationStatus::Pending,
                ResourceOperationStatus::Blocked => NativeOperationStatus::Blocked,
                ResourceOperationStatus::Applied => NativeOperationStatus::Applied,
                ResourceOperationStatus::Superseded => NativeOperationStatus::Superseded,
            },
            result_revision: op.result_revision,
            error: op.error.clone(),
            generation: op.observation.as_ref().map(|o| o.generation.clone()),
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectResourceIntent {
    revision: u64,
    operation_id: String,
    target: NativeSelection,
}

fn read_project_resource_intent(
    path: &Path,
) -> Result<Option<ProjectResourceIntent>, WorkspaceError> {
    match read_intent_bytes(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(LocalError::from)
            .map_err(Into::into),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(LocalError::from(error).into()),
    }
}

fn commit_project_resource_intent(
    path: &Path,
    request: &NativeApply,
) -> Result<u64, WorkspaceError> {
    use std::io::Write;

    let parent = path
        .parent()
        .ok_or_else(|| invalid("missing project resource configuration parent"))?;
    plain_directory(parent, true)?;
    let lock_path = path.with_extension("lock");
    if std::fs::symlink_metadata(&lock_path)
        .is_ok_and(|meta| !meta.is_file() || meta.file_type().is_symlink())
    {
        return Err(invalid("invalid project resource configuration lock"));
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let lock = options.open(&lock_path).map_err(LocalError::from)?;
    FileExt::try_lock_exclusive(&lock).map_err(|error| {
        if error.kind() == fs2::lock_contended_error().kind() {
            conflict("project resource configuration is busy; refresh before retrying")
        } else {
            LocalError::from(error).into()
        }
    })?;
    let _lock = super::WorkspaceFileLock(lock);
    let current = read_project_resource_intent(path)?;
    if let Some(current) = current
        .as_ref()
        .filter(|current| current.operation_id == request.operation_id)
    {
        return if current.target == request.target {
            Ok(current.revision)
        } else {
            Err(conflict(
                "project resource operation ID already used for a different selection",
            ))
        };
    }
    let revision = current.as_ref().map_or(0, |value| value.revision);
    if request.expected_revision != revision {
        return Err(conflict(
            "project resource revision changed; refresh and retry",
        ));
    }
    let revision = revision
        .checked_add(1)
        .ok_or_else(|| conflict("project resource revision exhausted"))?;
    let intent = ProjectResourceIntent {
        revision,
        operation_id: request.operation_id.clone(),
        target: request.target.clone(),
    };
    let bytes = serde_json::to_vec(&intent).map_err(LocalError::from)?;
    if bytes.len() > 128 * 1024 {
        return Err(invalid("project resource configuration exceeds 128 KiB"));
    }
    let mut nonce = [0; 16];
    getrandom::fill(&mut nonce).map_err(|_| {
        LocalError::Initialization("project resource staging entropy unavailable".into())
    })?;
    let temporary = parent.join(format!(".{}.tmp", digest(&nonce)));
    let mut stage = options
        .create_new(true)
        .open(&temporary)
        .map_err(LocalError::from)?;
    let result = (|| {
        stage.write_all(&bytes)?;
        stage.sync_all()?;
        drop(stage);
        std::fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result.map_err(LocalError::from)?;
    Ok(revision)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkIntent {
    request: NativeApply,
    native: ApplyResourcesRequest,
}

fn read_intent_bytes(path: &Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.is_file() || meta.file_type().is_symlink() || meta.len() > 128 * 1024 {
        return Err(std::io::Error::other("invalid bounded resource intent"));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(128 * 1024 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > 128 * 1024 {
        return Err(std::io::Error::other("resource intent exceeds bound"));
    }
    Ok(bytes)
}
#[cfg(test)]
mod tests;
