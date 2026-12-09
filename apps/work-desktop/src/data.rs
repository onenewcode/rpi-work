//! Workbench data from an authenticated Work node or the layout sample.

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::{AbortHandle, JoinHandle};
use work_client::{
    ClientError, MessagePage, MessagePageInfo, MessageSummaryPage, MessageSummaryQuery,
    MessageWindowPage, MessageWindowQuery, Project, ProjectFolders, SessionAccess,
    SessionConnection, SessionEvent, WorkspaceClient, canonical_entry_id,
};
use work_core::api::realtime::{OperationRef, OperationStatus};
use work_core::api::{
    HostResponse, NativeCatalog, PendingDialog, PortalInstallReceipt, ProviderCatalog,
    ProviderMutation, ProviderReceipt, SessionActivity, SessionSlashCommands, SessionSummary,
};
use work_core::{ApplyResult, MessageBlock, RunProjection, ToolStatus};
use work_viewmodel::observability::metrics::{Context, MessageUsage, Metrics};

#[path = "resource_skill_files.rs"]
mod resource_skill_files;
use resource_skill_files::read_skill_import;

type PortalInstallResult = (
    Result<Option<PortalInstallReceipt>, ClientError>,
    Option<NativeCatalog>,
);

// Dropping a Tokio JoinHandle alone detaches the read.
pub(super) struct AbortRead(pub(super) AbortHandle);

impl Drop for AbortRead {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[derive(Clone)]
pub(super) enum HistoryQuery {
    Summaries(MessageSummaryQuery),
    Earlier(String),
    Window(MessageWindowQuery),
}

pub(super) enum HistoryPage {
    Summaries(MessageSummaryPage),
    Earlier(MessagePage),
    Window(MessageWindowPage),
}

pub struct ProjectItem {
    pub id: String,
    pub name: String,
    pub path: String,
    // Keep the index stable for drafts, history, and in-flight callbacks.
    pub(super) removed: bool,
}

impl From<Project> for ProjectItem {
    fn from(project: Project) -> Self {
        Self {
            id: project.id,
            name: project.name,
            path: project.path,
            removed: false,
        }
    }
}

pub struct SessionItem {
    pub id: String,
    pub project_id: String,
    pub title: String,
    pub created_at: u64,
    pub updated_at: u64,
    pub archived: bool,
    // Keep the slot stable for drafts, navigation history and in-flight callbacks.
    pub(super) deleted: bool,
    pub(super) project_removed: bool,
    pub pinned: bool,
    pub activity: Option<SessionActivity>,
    pub(super) catalog_run: CatalogRun,
}

#[derive(Clone, Default)]
pub(super) struct CatalogRun {
    pub(super) cursor: u64,
    pub(super) settlement: Option<Value>,
}

pub(super) struct SettlementReplay {
    pub(super) session_id: String,
    pub(super) after: u64,
    pub(super) through: u64,
    pub(super) settlement: Value,
}

impl SessionItem {
    pub(super) fn visible(&self) -> bool {
        !self.archived && !self.deleted && !self.project_removed
    }
}

impl From<SessionSummary> for SessionItem {
    fn from(session: SessionSummary) -> Self {
        Self {
            id: session.session_id,
            project_id: session.project_id.unwrap_or_default(),
            title: session.title.unwrap_or_default(),
            created_at: session.created_at,
            updated_at: session.updated_at,
            archived: session.archived,
            deleted: false,
            project_removed: false,
            pinned: session.pinned,
            activity: session.activity,
            catalog_run: CatalogRun {
                cursor: session.last_seq,
                settlement: session.latest_settlement,
            },
        }
    }
}

pub(crate) struct ProviderWrite {
    pub receipt: Option<ProviderReceipt>,
    pub observed: Option<ProviderCatalog>,
}

pub enum Creation {
    Created(SessionItem),
    WriteFailed(ClientError),
    ReadFailed { id: String, error: ClientError },
}

/// Initial project and session list. Sample conversations are supplied only in sample mode.
pub struct Snapshot {
    pub node: String,
    pub node_id: Option<String>,
    pub mode: String,
    pub projects: Vec<ProjectItem>,
    pub sessions: Vec<SessionItem>,
    /// Canonical history messages (the `Value` shape the client already uses).
    pub history: Arc<Vec<Value>>,
    /// Append-only run projection blocks for the selected session.
    pub blocks: Vec<MessageBlock>,
    pub metrics: Metrics,
    pub context: Context,
}

impl Snapshot {
    pub(super) fn registered_projects(&self) -> impl Iterator<Item = (usize, &ProjectItem)> {
        self.projects
            .iter()
            .enumerate()
            .filter(|(_, project)| !project.removed)
    }

    fn connected(
        origin: String,
        node_id: Option<String>,
        projects: Vec<Project>,
        sessions: Vec<SessionSummary>,
    ) -> Self {
        Self {
            node: origin,
            node_id,
            mode: "已连接节点".into(),
            projects: projects.into_iter().map(ProjectItem::from).collect(),
            sessions: sessions.into_iter().map(SessionItem::from).collect(),
            history: Arc::default(),
            blocks: Vec::new(),
            metrics: Metrics::default(),
            context: Context::default(),
        }
    }

    pub(super) fn disconnected() -> Self {
        let mut snapshot = Self::connected(String::new(), None, Vec::new(), Vec::new());
        snapshot.mode = "未连接".into();
        snapshot
    }

    /// Same content as the browser fixture: two projects, four sessions, one
    /// seeded run with a read + bash tool pair.
    pub fn fixture() -> Self {
        let read_output = "pub fn theme() { /* test fixture */ }";
        Self {
            node: "fixture-node".into(),
            node_id: None,
            mode: "示例 · 未连接".into(),
            projects: vec![
                ProjectItem {
                    id: "rpi-work".into(),
                    name: "rpi-work".into(),
                    path: String::new(),
                    removed: false,
                },
                ProjectItem {
                    id: "pi-rust".into(),
                    name: "pi-rust".into(),
                    path: String::new(),
                    removed: false,
                },
            ],
            sessions: vec![
                SessionItem {
                    id: "dark".into(),
                    project_id: "rpi-work".into(),
                    title: "为工作台添加深色模式".into(),
                    created_at: 1_792_910_000_000,
                    updated_at: 1_792_910_000_000,
                    archived: false,
                    deleted: false,
                    project_removed: false,
                    pinned: false,
                    activity: Some(SessionActivity::Inactive),
                    catalog_run: CatalogRun::default(),
                },
                SessionItem {
                    id: "architecture".into(),
                    project_id: "rpi-work".into(),
                    title: "梳理 Agent 架构".into(),
                    created_at: 1_792_900_000_000,
                    updated_at: 1_792_900_000_000,
                    archived: false,
                    deleted: false,
                    project_removed: false,
                    pinned: false,
                    activity: Some(SessionActivity::Inactive),
                    catalog_run: CatalogRun::default(),
                },
                SessionItem {
                    id: "mobile".into(),
                    project_id: "rpi-work".into(),
                    title: "检查手机端布局".into(),
                    created_at: 1_792_890_000_000,
                    updated_at: 1_792_890_000_000,
                    archived: false,
                    deleted: false,
                    project_removed: false,
                    pinned: false,
                    activity: Some(SessionActivity::Inactive),
                    catalog_run: CatalogRun::default(),
                },
                SessionItem {
                    id: "rpc".into(),
                    project_id: "pi-rust".into(),
                    title: "验证 RPC 事件协议".into(),
                    created_at: 1_792_880_000_000,
                    updated_at: 1_792_880_000_000,
                    archived: false,
                    deleted: false,
                    project_removed: false,
                    pinned: false,
                    activity: Some(SessionActivity::Inactive),
                    catalog_run: CatalogRun::default(),
                },
            ],
            history: Arc::new(vec![json!({
                "id": "user-dark",
                "role": "user",
                "content": "帮我为工作台增加一个深色主题，并保持手机端可用。",
            })]),
            blocks: vec![
                MessageBlock::Text {
                    id: "answer".into(),
                    text: "主题切换已经准备好，接下来运行组件测试。".into(),
                },
                MessageBlock::ToolCall {
                    id: "read-1".into(),
                    name: "read".into(),
                    arguments: json!({ "path": "src/theme.rs" }).to_string(),
                    output: read_output.into(),
                    status: ToolStatus::Completed,
                },
                MessageBlock::ToolCall {
                    id: "shell-1".into(),
                    name: "bash".into(),
                    arguments:
                        json!({ "command": "cargo test --manifest-path apps/work-desktop/Cargo.toml" })
                            .to_string(),
                    output: "12 passed; 0 failed (test fixture)".into(),
                    status: ToolStatus::Completed,
                },
            ],
            metrics: Metrics::session(Some(&json!({
                "uncachedTokens": 8000,
                "cacheReadTokens": 24000,
                "cacheWriteTokens": 4800,
                "outputTokens": 4800,
                "costTotal": 0.0184,
                "requests": 3,
            }))),
            context: Context::reported(Some(&json!({
                "tokens": 38000,
                "window": 100000,
                "percent": 38,
                "threshold": 84000,
            }))),
        }
    }
}

pub(super) struct ResourceManagement {
    pub receipt: Result<work_core::api::NativeReceipt, ClientError>,
    pub observed: Option<work_core::api::NativeCatalog>,
}

pub(super) struct SessionResourceWrite {
    pub receipt: Result<work_core::api::NativeOperation, ClientError>,
    pub observed: Option<work_core::api::NativeSessionResources>,
}

pub(super) struct ProjectResourceWrite {
    pub receipt: Result<work_core::api::NativeOperation, ClientError>,
    pub observed: Option<work_core::api::NativeProjectResources>,
}

pub(crate) struct NodeAuthorization {
    pub(crate) ticket: String,
    pub(crate) node_id: String,
    pub(crate) expires_at: u64,
    pub(crate) certificate_pin: Option<String>,
}

#[derive(Clone)]
pub enum Prompt {
    Text(String),
    Command {
        kind: &'static str,
        payload: Value,
    },
    Attachments {
        content: Value,
        project_files: Option<(
            std::path::PathBuf,
            Vec<crate::shell::attachments::Attachment>,
        )>,
    },
}

impl Prompt {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Text(_) | Self::Attachments { .. } => "prompt",
            Self::Command { kind, .. } => kind,
        }
    }
}

pub(super) enum NodeOpenError {
    VerificationCodeRequired,
    Other(String),
}

impl From<String> for NodeOpenError {
    fn from(error: String) -> Self {
        Self::Other(error)
    }
}

pub struct Node {
    client: WorkspaceClient,
    _connection: Option<work_host::node_client::Connection>,
    runtime: tokio::runtime::Runtime,
}

impl Node {
    pub fn connect(origin: &str, password: Option<&str>) -> Result<(Snapshot, Self), String> {
        let runtime = Self::runtime()?;
        let (client, connection) =
            runtime.block_on(work_host::node_client::connect(origin, None))?;
        let client = WorkspaceClient::Remote(client);
        let snapshot = runtime.block_on(async {
            let auth = client
                .auth()
                .await
                .map_err(|error| format!("读取认证状态失败：{error}"))?;
            if auth.required && !auth.authenticated {
                let password = password.ok_or("节点需要密码：设置 RPI_WORK_PASSWORD 后重试")?;
                client
                    .login_with_code(
                        password,
                        std::env::var("RPI_WORK_VERIFICATION_CODE").ok().as_deref(),
                    )
                    .await
                    .map_err(|error| format!("登录失败：{error}"))?;
            }
            let projects = client
                .projects()
                .await
                .map_err(|error| format!("项目读取失败：{error}"))?;
            let sessions = client
                .sessions()
                .await
                .map_err(|error| format!("会话读取失败：{error}"))?;
            let node_id =
                work_viewmodel::config_requests::bounded("读取节点身份", client.node_identity())
                    .await
                    .ok();
            Ok::<_, String>(Snapshot::connected(
                origin.to_owned(),
                node_id,
                projects,
                sessions,
            ))
        })?;
        Ok((
            snapshot,
            Self {
                client,
                runtime,
                _connection: Some(connection),
            },
        ))
    }

    pub(super) fn local() -> Result<(Snapshot, Self), String> {
        let client = work_host::client().ok_or("本机工作区尚未就绪。")?;
        let runtime = Self::runtime()?;
        let mut snapshot = runtime
            .block_on(async {
                use work_viewmodel::config_requests::bounded;

                let (projects, sessions) = tokio::join!(
                    bounded("读取本机项目", client.projects()),
                    bounded("读取本机会话", client.sessions()),
                );
                Ok::<_, ClientError>(Snapshot::connected(
                    "rpi-work://local".into(),
                    None,
                    projects?,
                    sessions?,
                ))
            })
            .map_err(|error| error.to_string())?;
        snapshot.mode = "此电脑".into();
        Ok((
            snapshot,
            Self {
                client,
                runtime,
                _connection: None,
            },
        ))
    }

    fn runtime() -> Result<tokio::runtime::Runtime, String> {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .map_err(|error| format!("无法创建运行时：{error}"))
    }

    pub(super) fn open(
        origin: String,
        expected: Option<String>,
        credential: Option<String>,
        verification_code: Option<String>,
        authorization: Option<NodeAuthorization>,
    ) -> Result<Option<(Snapshot, Self)>, NodeOpenError> {
        use work_viewmodel::connection::{ConnectionOutcome, open_with_code, with_timeout};

        let runtime = Self::runtime()?;
        let pin = authorization
            .as_ref()
            .and_then(|code| code.certificate_pin.as_deref());
        let (client, connection) =
            runtime.block_on(work_host::node_client::connect(&origin, pin))?;
        let client = WorkspaceClient::Remote(client);
        let using_authorization = authorization.is_some();
        let expected = authorization
            .as_ref()
            .map(|code| code.node_id.clone())
            .or(expected);
        let opened = runtime.block_on(async {
            if let Some(code) = authorization {
                let expired = || {
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_or(true, |elapsed| code.expires_at <= elapsed.as_secs())
                };
                if expired() {
                    return Err("授权已过期，请重新扫码。".into());
                }
                let authorized = with_timeout(async {
                    if client.qr_authorization_node().await?.as_deref() != Some(&code.node_id)
                        || expired()
                    {
                        return Ok(false);
                    }
                    client
                        .redeem_qr_authorization(&code.ticket)
                        .await
                        .map(|auth| auth.authenticated)
                })
                .await;
                if !matches!(authorized, Ok(Ok(true))) {
                    return Err("授权失败，请生成新的二维码后重试。".into());
                }
            } else if let Some(expected) = expected.as_deref() {
                let observed = with_timeout(client.node_identity()).await?.ok();
                if observed.as_deref() != Some(expected) {
                    return Err("发现的节点身份已变化，请刷新附近节点。".into());
                }
            }
            open_with_code(client.clone(), credential, verification_code).await
        })?;
        match opened {
            ConnectionOutcome::PasswordRequired(_) if using_authorization => Err(
                NodeOpenError::Other("节点未确认授权，请生成新的二维码后重试。".into()),
            ),
            ConnectionOutcome::PasswordRequired(_) => Ok(None),
            ConnectionOutcome::VerificationCodeRequired => {
                Err(NodeOpenError::VerificationCodeRequired)
            }
            ConnectionOutcome::Ready(workspace) => {
                if expected.is_some() && expected != workspace.node_id {
                    return Err(NodeOpenError::Other(
                        "发现的节点身份已变化，请刷新附近节点。".into(),
                    ));
                }
                let snapshot = Snapshot::connected(
                    origin,
                    workspace.node_id,
                    workspace.projects,
                    workspace.sessions,
                );
                Ok(Some((
                    snapshot,
                    Self {
                        client,
                        runtime,
                        _connection: Some(connection),
                    },
                )))
            }
        }
    }

    pub(super) fn read_remote_health(&self) -> JoinHandle<bool> {
        let client = self.client.clone();
        self.runtime.spawn(async move {
            tokio::time::timeout(std::time::Duration::from_secs(3), client.health())
                .await
                .is_ok_and(|health| health.is_ok_and(|health| health.ok))
        })
    }

    pub(super) fn plugin_capability(
        &self,
        capability: String,
        arguments: serde_json::Value,
    ) -> JoinHandle<Result<serde_json::Value, String>> {
        let client = self.client.clone();
        self.runtime.spawn(async move {
            work_viewmodel::config_requests::bounded(
                "Invoke inspector capability",
                client.component_capability_bound(&capability, arguments),
            )
            .await
            .map_err(|error| error.to_string())
        })
    }

    pub(super) fn plugin_usage_query(
        &self,
        client: WorkspaceClient,
        query: work_core::api::usage::UsageQuery,
    ) -> JoinHandle<Result<Value, String>> {
        self.runtime.spawn(async move {
            let mut report = tokio::time::timeout(
                std::time::Duration::from_secs(20),
                client.usage_query(query),
            )
            .await
            .map_err(|_| "The usage query timed out".to_owned())?
            .map_err(|_| "Usage reporting is unavailable on this node".to_owned())?;
            let mut bytes = 0;
            for (index, row) in report.sessions.iter().enumerate() {
                bytes += serde_json::to_vec(row)
                    .map_err(|error| error.to_string())?
                    .len()
                    + 1;
                if bytes > 60 * 1024 {
                    report.sessions.truncate(index);
                    report.truncated = true;
                    break;
                }
            }
            serde_json::to_value(report).map_err(|error| error.to_string())
        })
    }

    pub(super) fn local_sharing(
        &self,
        change: Option<(&'static str, bool)>,
    ) -> JoinHandle<(work_host::http::Sharing, Option<String>)> {
        let client = self.client.clone();
        self.runtime.spawn(async move {
            let error = if let Some((capability, enabled)) = change {
                work_viewmodel::config_requests::bounded(
                    "更新本机协同权限",
                    client
                        .component_capability(capability, serde_json::json!({"enabled": enabled})),
                )
                .await
                .err()
                .map(|error| error.to_string())
            } else {
                None
            };
            (work_host::http::sharing().await, error)
        })
    }

    pub(super) fn save_sharing_settings(
        &self,
        password: Option<String>,
        web_public_url: Option<String>,
        login_code_required: Option<bool>,
        enrollment_code: Option<String>,
    ) -> JoinHandle<Result<work_host::http::Sharing, String>> {
        let mut args = serde_json::json!({});
        if let Some(password) = password {
            args["newPassword"] = password.into();
        }
        if let Some(url) = web_public_url {
            args["webPublicUrl"] = url.into();
        }
        if let Some(required) = login_code_required {
            args["loginCodeRequired"] = required.into();
        }
        if let Some(code) = enrollment_code {
            args["enrollmentCode"] = code.into();
        }
        self.configure_sharing(args)
    }

    pub(super) fn save_device_name(
        &self,
        name: String,
    ) -> JoinHandle<Result<work_host::http::Sharing, String>> {
        self.configure_sharing(serde_json::json!({"deviceName": name}))
    }

    fn configure_sharing(
        &self,
        args: serde_json::Value,
    ) -> JoinHandle<Result<work_host::http::Sharing, String>> {
        let client = self.client.clone();
        self.runtime.spawn(async move {
            work_viewmodel::config_requests::bounded(
                "保存共享设置",
                client.component_capability("node.sharing.configure", args),
            )
            .await
            .map_err(|error| error.to_string())?;
            Ok(work_host::http::sharing().await)
        })
    }

    pub(super) fn begin_two_factor_setup(&self) -> JoinHandle<Result<String, String>> {
        let client = self.client.clone();
        self.runtime.spawn(async move {
            let response = work_viewmodel::config_requests::bounded(
                "绑定验证器",
                client.component_capability("node.sharing.two-factor-setup", serde_json::json!({})),
            )
            .await
            .map_err(|error| error.to_string())?;
            response
                .as_str()
                .filter(|uri| uri.starts_with("otpauth://totp/") && uri.len() <= 512)
                .map(str::to_owned)
                .ok_or_else(|| "本机节点返回了无效的验证器配置".into())
        })
    }

    pub(super) fn configure_web_port(
        &self,
        port: Option<u16>,
    ) -> JoinHandle<(work_host::http::Sharing, Option<String>)> {
        let client = self.client.clone();
        self.runtime.spawn(async move {
            let error = work_viewmodel::config_requests::bounded(
                "保存本机 Web 端口",
                client.component_capability("node.web.port", serde_json::json!({"port": port})),
            )
            .await
            .err()
            .map(|error| error.to_string());
            (work_host::http::sharing().await, error)
        })
    }

    pub(super) fn relay_credentials(
        &self,
        revoke: Option<String>,
    ) -> JoinHandle<Result<Vec<String>, String>> {
        let client = self.client.clone();
        self.runtime.spawn(async move {
            let result = work_viewmodel::config_requests::bounded(
                "管理 EasyTier 异地设备",
                client.component_capability(
                    "node.easytier.credentials",
                    serde_json::json!({"revoke": revoke}),
                ),
            )
            .await
            .map_err(|error| error.to_string())?;
            let devices = result
                .as_array()
                .ok_or("本机节点返回了无效的 EasyTier 设备列表")?;
            devices
                .iter()
                .map(|device| {
                    device["id"]
                        .as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| "本机节点返回了无效的 EasyTier 设备标识".into())
                })
                .collect()
        })
    }

    pub(super) fn discover_nearby() -> Result<Vec<work_host::node_client::DiscoveredNode>, String> {
        Self::runtime()?.block_on(work_host::node_client::discover())
    }

    pub(super) fn issue_mobile_authorization(
        &self,
        address: String,
        allow_relay: bool,
    ) -> JoinHandle<Result<work_host::http::MobileAuthorization, String>> {
        let client = self.client.clone();
        self.runtime.spawn(async move {
            if !client.is_local() {
                return Err("请在所属电脑签发授权。".into());
            }
            let result = work_viewmodel::config_requests::bounded(
                "签发本机 App 授权",
                client.component_capability(
                    "node.sharing.authorize-app",
                    if allow_relay {
                        serde_json::json!({ "address": address, "allowRelay": true })
                    } else {
                        serde_json::json!({ "address": address })
                    },
                ),
            )
            .await
            .map_err(|error| error.to_string())?;
            serde_json::from_value(result).map_err(|_| "本机节点返回了无效的 App 授权。".into())
        })
    }

    pub(super) fn provider_request_runtime(&self) -> &tokio::runtime::Runtime {
        &self.runtime
    }

    pub(super) fn read_provider_catalog(
        &self,
    ) -> JoinHandle<Result<work_core::api::ProviderCatalog, ClientError>> {
        let client = self.client.clone();
        self.runtime.spawn(async move {
            work_viewmodel::config_requests::bounded("读取模型供应商", client.provider_catalog())
                .await
        })
    }

    pub(super) fn release_idle_session_hosts(
        &self,
    ) -> JoinHandle<Result<work_core::api::NativeReleaseReport, ClientError>> {
        let client = self.client.clone();
        self.runtime.spawn(async move {
            work_viewmodel::config_requests::bounded(
                "重启空闲会话宿主",
                client.provider_release_hosts(),
            )
            .await
        })
    }

    pub(super) fn mutate_provider(&self, request: ProviderMutation) -> JoinHandle<ProviderWrite> {
        use work_viewmodel::config_requests::bounded;

        let client = self.client.clone();
        self.runtime.spawn(async move {
            let receipt = bounded("保存模型供应商配置", client.provider_mutate(request))
                .await
                .ok();
            let observed = bounded("回读模型供应商配置", client.provider_catalog())
                .await
                .ok();
            ProviderWrite { receipt, observed }
        })
    }

    pub(super) fn resource_client(&self) -> WorkspaceClient {
        self.client.clone()
    }

    pub(super) fn read_install_projects(
        &self,
        client: WorkspaceClient,
    ) -> JoinHandle<Result<Vec<Project>, ClientError>> {
        self.runtime.spawn(async move {
            work_viewmodel::config_requests::bounded("读取安装目标项目", client.projects()).await
        })
    }

    pub(super) fn read_native_catalog(
        &self,
        project: Option<String>,
    ) -> JoinHandle<Result<work_core::api::NativeCatalog, ClientError>> {
        let client = self.resource_client();
        match project {
            Some(project) => self.read_install_catalog(client, project),
            None => self.read_global_install_catalog(client),
        }
    }

    pub(super) fn read_install_catalog(
        &self,
        client: WorkspaceClient,
        project: String,
    ) -> JoinHandle<Result<work_core::api::NativeCatalog, ClientError>> {
        self.runtime.spawn(async move {
            work_viewmodel::config_requests::bounded(
                "读取资源目录",
                client.native_catalog(&project),
            )
            .await
        })
    }

    pub(super) fn read_global_install_catalog(
        &self,
        client: WorkspaceClient,
    ) -> JoinHandle<Result<work_core::api::NativeCatalog, ClientError>> {
        self.runtime.spawn(async move {
            work_viewmodel::config_requests::bounded(
                "读取节点全局资源目录",
                client.native_global_catalog(),
            )
            .await
        })
    }

    pub(super) fn read_portal_catalog(
        &self,
        query: work_core::api::PortalQuery,
    ) -> JoinHandle<Result<work_core::api::PortalCatalog, ClientError>> {
        let client = self.client.clone();
        self.runtime
            .spawn(async move { client.portal_packages(query).await })
    }

    pub(super) fn read_resource_offers(
        &self,
        kinds: Vec<&'static str>,
    ) -> JoinHandle<Result<Vec<work_core::api::PortalPackage>, ClientError>> {
        let client = self.client.clone();
        self.runtime.spawn(async move {
            work_viewmodel::config_requests::bounded("读取资源发行版本", async {
                let mut offers = Vec::new();
                for kind in kinds {
                    let mut query = work_core::api::PortalQuery {
                        kind: kind.into(),
                        per_page: 100,
                        ..Default::default()
                    };
                    loop {
                        let catalog = client.portal_packages(query.clone()).await?;
                        let pages = catalog
                            .meta
                            .total
                            .div_ceil(u64::from(catalog.meta.per_page.max(1)));
                        let empty = catalog.items.is_empty();
                        offers.extend(catalog.items);
                        if empty || u64::from(query.page) >= pages || query.page == 10_000 {
                            break;
                        }
                        query.page += 1;
                    }
                }
                Ok(offers)
            })
            .await
        })
    }

    pub(super) fn install_portal_resource(
        &self,
        client: WorkspaceClient,
        project: Option<String>,
        request: work_core::api::PortalInstall,
        download: String,
        checking: oneshot::Sender<()>,
    ) -> JoinHandle<PortalInstallResult> {
        self.runtime.spawn(async move {
            let receipt = client
                .portal_install_cancellable(project.as_deref(), request, &download)
                .await;
            if matches!(receipt, Ok(None)) {
                return (receipt, None);
            }
            let _ = checking.send(());
            let observed = work_viewmodel::config_requests::bounded("回读资源目录", async {
                match project.as_deref() {
                    Some(project) => client.native_catalog(project).await,
                    None => client.native_global_catalog().await,
                }
            })
            .await
            .ok();
            (receipt, observed)
        })
    }

    pub(super) fn cancel_portal_download(
        &self,
        client: WorkspaceClient,
        download: String,
    ) -> JoinHandle<Result<work_core::api::PortalDownloadCancel, ClientError>> {
        self.runtime.spawn(async move {
            work_viewmodel::config_requests::bounded(
                "取消资源下载",
                client.cancel_portal_download(&download),
            )
            .await
        })
    }

    pub(super) fn read_native_resource_references(
        &self,
        project: Option<String>,
        reference: String,
    ) -> JoinHandle<Result<work_core::api::NativeResourceReferences, ClientError>> {
        let client = self.resource_client();
        self.runtime.spawn(async move {
            work_viewmodel::config_requests::bounded("检查资源引用", async {
                match project {
                    Some(project) => {
                        client
                            .native_resource_references(&project, &reference)
                            .await
                    }
                    None => client.native_global_resource_references(&reference).await,
                }
            })
            .await
        })
    }

    pub(super) fn manage_native_resource(
        &self,
        client: WorkspaceClient,
        project: Option<String>,
        request: work_core::api::NativeManagement,
        checking: oneshot::Sender<()>,
    ) -> JoinHandle<ResourceManagement> {
        use work_viewmodel::config_requests::bounded;
        self.runtime.spawn(async move {
            // Resource writes can wait behind another mutation on the node.
            let receipt = client.native_manage_at(project.as_deref(), request).await;
            let _ = checking.send(());
            let observed = bounded("回读资源目录", client.native_catalog_at(project.as_deref()))
                .await
                .ok();
            ResourceManagement { receipt, observed }
        })
    }

    pub(super) fn install_plugin_resources(
        client: WorkspaceClient,
        bytes: Vec<u8>,
        host_version: &str,
    ) -> Result<Vec<work_plugin_api::PluginResourceResult>, String> {
        Self::runtime()?
            .block_on(client.install_local_plugin_resources(bytes, host_version))
            .map_err(|error| error.to_string())
    }

    pub(super) fn import_native_skill(
        &self,
        project: String,
        path: std::path::PathBuf,
    ) -> JoinHandle<Result<ResourceManagement, String>> {
        use work_viewmodel::config_requests::bounded;
        let client = self.resource_client();
        self.runtime.spawn(async move {
            let request = tokio::task::spawn_blocking(move || read_skill_import(&path))
                .await
                .map_err(|error| error.to_string())??;
            let receipt = bounded("导入项目技能", client.native_manage(&project, request)).await;
            let observed = bounded("回读资源目录", client.native_catalog(&project))
                .await
                .ok();
            Ok(ResourceManagement { receipt, observed })
        })
    }

    pub(super) fn read_project_resources(
        &self,
        project: String,
    ) -> JoinHandle<Result<work_core::api::NativeProjectResources, ClientError>> {
        let client = self.resource_client();
        self.runtime.spawn(async move {
            work_viewmodel::config_requests::bounded(
                "读取项目默认资源",
                client.native_project_resources(&project),
            )
            .await
        })
    }

    pub(super) fn write_project_resources(
        &self,
        project: String,
        request: work_core::api::NativeApply,
    ) -> JoinHandle<ProjectResourceWrite> {
        use work_viewmodel::config_requests::bounded;
        let client = self.resource_client();
        self.runtime.spawn(async move {
            let receipt = bounded(
                "保存项目默认资源",
                client.native_apply_project(&project, request),
            )
            .await;
            let observed = bounded(
                "回读项目默认资源",
                client.native_project_resources(&project),
            )
            .await
            .ok();
            ProjectResourceWrite { receipt, observed }
        })
    }

    pub(super) fn read_session_resources(
        &self,
        session: String,
    ) -> JoinHandle<Result<work_core::api::NativeSessionResources, ClientError>> {
        let client = self.client.clone();
        self.runtime.spawn(async move {
            work_viewmodel::config_requests::bounded(
                "读取会话资源配置",
                client.native_session_resources(&session),
            )
            .await
        })
    }

    pub(super) fn open_resource_session(
        &self,
        session: String,
    ) -> JoinHandle<Result<SessionSummary, ClientError>> {
        let client = self.client.clone();
        self.runtime.spawn(async move {
            work_viewmodel::config_requests::bounded("打开原会话", client.open_session(&session))
                .await
        })
    }

    pub(super) fn write_session_resources(
        &self,
        session: String,
        request: work_core::api::NativeApply,
    ) -> JoinHandle<SessionResourceWrite> {
        use work_viewmodel::config_requests::bounded;
        let client = self.client.clone();
        self.runtime.spawn(async move {
            let receipt = bounded("保存会话资源配置", client.native_apply(&session, request)).await;
            let observed = bounded(
                "回读会话资源配置",
                client.native_session_resources(&session),
            )
            .await
            .ok();
            SessionResourceWrite { receipt, observed }
        })
    }

    pub(super) fn inspect_native_resource(
        &self,
        project: Option<String>,
        reference: String,
    ) -> JoinHandle<Result<work_core::api::NativeReceipt, ClientError>> {
        let client = self.client.clone();
        self.runtime.spawn(async move {
            let request = work_core::api::NativeManagement::Inspect { reference };
            work_viewmodel::config_requests::bounded(
                "检查已安装资源",
                client.native_manage_at(project.as_deref(), request),
            )
            .await
        })
    }

    pub fn is_local(&self) -> bool {
        self.client.is_local()
    }

    pub(super) fn sessions(&self) -> JoinHandle<Result<Vec<SessionItem>, ClientError>> {
        let client = self.client.clone();
        self.runtime.spawn(async move {
            work_viewmodel::config_requests::bounded("读取会话状态", client.sessions())
                .await
                .map(|sessions| sessions.into_iter().map(SessionItem::from).collect())
        })
    }

    pub(super) fn replay_session_settlements(
        &self,
        requests: Vec<SettlementReplay>,
    ) -> JoinHandle<Vec<(String, Option<bool>)>> {
        let client = self.client.clone();
        self.runtime.spawn(async move {
            let mut tasks = tokio::task::JoinSet::new();
            let mut requests = requests.into_iter();
            let mut results = Vec::new();
            loop {
                while tasks.len() < 4 {
                    let Some(request) = requests.next() else {
                        break;
                    };
                    let client = client.clone();
                    tasks.spawn(async move {
                        let result = tokio::time::timeout(
                            std::time::Duration::from_secs(2),
                            replay_settlement(&client, &request),
                        )
                        .await
                        .ok()
                        .and_then(Result::ok);
                        (request.session_id, result)
                    });
                }
                match tasks.join_next().await {
                    Some(Ok(result)) => results.push(result),
                    Some(Err(_)) => continue,
                    None => return results,
                }
            }
        })
    }

    pub(super) fn read_turn_timings(
        &self,
        session: String,
        entries: Vec<String>,
    ) -> JoinHandle<Result<Vec<work_client::RunTiming>, ClientError>> {
        let client = self.client.clone();
        self.runtime.spawn(async move {
            work_viewmodel::config_requests::bounded(
                "读取回复耗时",
                client.run_timings(&session, &entries),
            )
            .await
        })
    }

    pub(super) fn read_session_status(
        &self,
        id: String,
    ) -> JoinHandle<Result<SessionSummary, ClientError>> {
        let client = self.client.clone();
        self.runtime.spawn(async move {
            work_viewmodel::config_requests::bounded("读取会话状态", client.get_session(&id)).await
        })
    }

    pub(super) fn fork_session(
        &self,
        request: crate::shell::session_fork::Request,
        readback: Option<String>,
    ) -> JoinHandle<(
        crate::shell::session_fork::Request,
        crate::shell::session_fork::Outcome,
    )> {
        let client = self.client.clone();
        self.runtime.spawn(async move {
            let outcome = request.run(&client, readback).await;
            (request, outcome)
        })
    }

    pub fn watch(
        &self,
        id: String,
    ) -> (
        mpsc::Receiver<Result<SessionFrame, ClientError>>,
        AbortHandle,
    ) {
        let client = self.client.clone();
        let (output, rx) = mpsc::channel(4);
        let task = self.runtime.spawn(async move {
            if let Err(error) = watch_session(&client, &id, &output).await {
                let _ = output.send(Err(error)).await;
            }
        });
        (rx, task.abort_handle())
    }

    pub fn create_session(
        &self,
        project_id: String,
        known_id: Option<String>,
        verify_listing: bool,
    ) -> JoinHandle<Creation> {
        use work_viewmodel::config_requests::bounded;

        let client = self.client.clone();
        self.runtime.spawn(async move {
            let id = match known_id {
                Some(id) => id,
                None => match bounded("新建对话", client.create_session(Some(&project_id))).await
                {
                    Ok(id) if !id.trim().is_empty() => id,
                    Ok(_) => {
                        return Creation::WriteFailed(ClientError::Protocol(
                            "节点未返回会话标识".into(),
                        ));
                    }
                    Err(error) => return Creation::WriteFailed(error),
                },
            };
            let summary = bounded("核对新会话", client.get_session(&id))
                .await
                .and_then(|summary| {
                    if summary.session_id == id
                        && summary.project_id.as_deref() == Some(project_id.as_str())
                    {
                        Ok(summary)
                    } else {
                        Err(ClientError::Protocol("新会话身份与请求不一致".into()))
                    }
                });
            let summary = match summary {
                Ok(summary) if verify_listing => bounded("核对独立审阅会话列表", client.sessions())
                    .await
                    .and_then(|listed| {
                        listed
                            .into_iter()
                            .find(|item| {
                                item.session_id == summary.session_id
                                    && !item.archived
                                    && item.project_id == summary.project_id
                            })
                            .ok_or_else(|| {
                                ClientError::Protocol("会话列表尚未确认新的独立审阅会话".into())
                            })
                    }),
                other => other,
            };
            match summary {
                Ok(summary) => Creation::Created(summary.into()),
                Err(error) => Creation::ReadFailed { id, error },
            }
        })
    }

    pub(crate) fn read_capabilities(
        &self,
    ) -> JoinHandle<Result<work_core::api::Capabilities, ClientError>> {
        let client = self.client.clone();
        self.runtime.spawn(async move {
            work_viewmodel::config_requests::bounded("读取节点操作能力", client.capabilities())
                .await
        })
    }

    pub(crate) fn edit_session(
        &self,
        request: crate::shell::session_management::Request,
        verify_only: bool,
    ) -> JoinHandle<crate::shell::session_management::Outcome> {
        let client = self.client.clone();
        self.runtime
            .spawn(async move { request.run(&client, verify_only).await })
    }

    pub fn observe_config(
        &self,
        id: String,
    ) -> JoinHandle<Result<crate::shell::composer_config::Observed, ClientError>> {
        let client = self.client.clone();
        self.runtime
            .spawn(async move { crate::shell::composer_config::observe(&client, &id).await })
    }

    pub fn config_choices(
        &self,
        id: String,
        field: work_viewmodel::config_requests::ConfigField,
    ) -> JoinHandle<crate::shell::composer_config::CatalogResult> {
        let client = self.client.clone();
        self.runtime
            .spawn(async move { crate::shell::composer_config::choices(&client, &id, field).await })
    }

    pub fn update_config(
        &self,
        id: String,
        choice: crate::shell::composer_config::Choice,
        evidence: Option<crate::shell::composer_config::Evidence>,
    ) -> JoinHandle<crate::shell::composer_config::ResultState> {
        let client = self.client.clone();
        self.runtime.spawn(async move {
            crate::shell::composer_config::update(&client, &id, &choice, evidence).await
        })
    }

    pub fn project_folders(&self, path: String) -> JoinHandle<Result<ProjectFolders, ClientError>> {
        let client = self.client.clone();
        self.runtime.spawn(async move {
            work_viewmodel::config_requests::bounded("读取节点目录", client.project_folders(&path))
                .await
        })
    }

    pub fn register_project(
        &self,
        request: crate::shell::project_management::Registration,
    ) -> JoinHandle<crate::shell::project_management::ResultState> {
        let client = self.client.clone();
        self.runtime
            .spawn(async move { request.run(&client).await })
    }

    pub fn remove_project(&self, id: String) -> JoinHandle<Result<(), ClientError>> {
        let client = self.client.clone();
        self.runtime.spawn(async move {
            let result =
                work_viewmodel::config_requests::bounded("移除项目", client.remove_project(&id))
                    .await;
            if result.is_err()
                && work_viewmodel::config_requests::bounded("核对项目列表", client.projects())
                    .await
                    .is_ok_and(|projects| projects.iter().all(|project| project.id != id))
            {
                return Ok(());
            }
            result
        })
    }

    pub fn rename_project(&self, id: String, name: String) -> JoinHandle<Result<Project, String>> {
        let client = self.client.clone();
        self.runtime.spawn(async move {
            crate::shell::project_management::rename(&client, &id, &name).await
        })
    }

    pub(super) fn project_git(
        &self,
        id: String,
        request: crate::shell::git_plugin::Request,
    ) -> JoinHandle<Result<crate::shell::git_plugin::Response, ClientError>> {
        let client = self.client.clone();
        self.runtime
            .spawn(async move { request.run(&client, &id).await })
    }

    pub fn read_project(
        &self,
        id: String,
        route: crate::shell::project_files::Route,
    ) -> JoinHandle<Result<crate::shell::project_files::Contents, ClientError>> {
        let client = self.client.clone();
        self.runtime
            .spawn(async move { route.read(&client, &id).await })
    }

    pub(super) fn save_project_file(
        &self,
        project: String,
        request: work_core::api::ProjectFileSave,
    ) -> JoinHandle<Result<(), ClientError>> {
        let client = self.client.clone();
        self.runtime.spawn(async move {
            work_viewmodel::config_requests::bounded(
                "保存项目文件",
                client.save_project_file(&project, request),
            )
            .await
        })
    }

    pub(crate) fn project_line_counts(
        &self,
        project: String,
        files: Vec<work_core::api::ChangedFile>,
    ) -> (
        mpsc::Receiver<(String, work_viewmodel::diff_view::LineCounts)>,
        AbortHandle,
    ) {
        let client = self.client.clone();
        let (output, receiver) = mpsc::channel(4);
        let task = self.runtime.spawn(async move {
            crate::shell::project_files::read_line_counts(&client, &project, files, output).await;
        });
        (receiver, task.abort_handle())
    }

    pub(super) fn read_slash_commands(
        &self,
        session: String,
    ) -> JoinHandle<Result<SessionSlashCommands, ClientError>> {
        let client = self.client.clone();
        self.runtime.spawn(async move {
            work_viewmodel::config_requests::bounded(
                "读取斜杠命令",
                client.session_slash_commands(&session),
            )
            .await
        })
    }

    pub(super) fn btw(&self, id: String, args: String) -> JoinHandle<Result<String, String>> {
        let client = self.client.clone();
        self.runtime.spawn(async move {
            let reply: HostResponse<Value> = work_viewmodel::config_requests::bounded(
                "执行旁问命令",
                client.command(
                    &id,
                    json!({"type":"execute_command", "command":"btw", "args":args}),
                ),
            )
            .await
            .map_err(|error| error.to_string())?;
            if reply.response_type != "response" || reply.command != "execute_command" {
                return Err("无法核对旁问命令的回执。".into());
            }
            if !reply.success {
                return Err(reply.error.unwrap_or_else(|| "旁问命令执行失败。".into()));
            }
            let data = reply.data.ok_or("节点没有返回旁问内容。")?;
            let text = data["text"]
                .as_str()
                .filter(|text| !text.trim().is_empty())
                .ok_or("节点没有返回旁问内容。")?;
            if text.starts_with("Unable to run /btw:") {
                return Err(text.to_owned());
            }
            Ok(text.to_owned())
        })
    }

    pub fn prompt(
        &self,
        id: String,
        input: Prompt,
    ) -> JoinHandle<Result<Result<HostResponse<Value>, ClientError>, String>> {
        let client = self.client.clone();
        self.runtime.spawn(async move {
            Ok(match input {
                Prompt::Text(text) => client.prompt(&id, &text).await,
                Prompt::Command { kind, payload } => {
                    client
                        .command(&id, work_core::api::payload_with_type(kind, payload))
                        .await
                }
                Prompt::Attachments {
                    content,
                    project_files,
                } => {
                    if let Some((root, items)) = project_files {
                        tokio::task::spawn_blocking(move || {
                            crate::shell::attachments::stage_project_attachments(&root, &items)
                        })
                        .await
                        .map_err(|_| "准备项目附件失败。".to_owned())??;
                    }
                    client.prompt_content(&id, &content).await
                }
            })
        })
    }

    pub(super) fn read_message_history(
        &self,
        id: String,
        query: HistoryQuery,
    ) -> JoinHandle<Result<HistoryPage, ClientError>> {
        let client = self.client.clone();
        self.runtime.spawn(async move {
            work_viewmodel::config_requests::bounded("读取历史消息", async {
                match query {
                    HistoryQuery::Summaries(query) => client
                        .message_summaries(&id, &query)
                        .await
                        .map(HistoryPage::Summaries),
                    HistoryQuery::Earlier(before_id) => client
                        .message_page(&id, work_client::MESSAGE_PAGE_SIZE, &before_id)
                        .await
                        .map(HistoryPage::Earlier),
                    HistoryQuery::Window(query) => client
                        .message_window(&id, &query)
                        .await
                        .map(HistoryPage::Window),
                }
            })
            .await
        })
    }

    pub(super) fn read_latest_compaction(
        &self,
        id: String,
        previous: Option<CompactionDetails>,
    ) -> JoinHandle<Option<CompactionDetails>> {
        let client = self.client.clone();
        self.runtime.spawn(async move {
            // The progress event may precede the write of the native compaction entry.
            for wait in [250, 750] {
                tokio::time::sleep(Duration::from_millis(wait)).await;
                let snapshot = work_viewmodel::config_requests::bounded(
                    "读取压缩记录",
                    client.snapshot_with_limit(&id, 12),
                )
                .await
                .ok()?;
                let details = CompactionDetails::from_snapshot(snapshot);
                if details.is_some() && details != previous {
                    return details;
                }
            }
            None
        })
    }

    pub(super) fn read_runtime_state(
        &self,
        id: String,
    ) -> JoinHandle<Result<work_client::RuntimeState, ClientError>> {
        let client = self.client.clone();
        self.runtime.spawn(async move {
            work_viewmodel::config_requests::bounded("读取会话上下文", client.runtime_state(&id))
                .await
        })
    }

    pub(super) fn read_model_context_window(
        &self,
        id: String,
        provider: String,
        model_id: String,
    ) -> JoinHandle<Result<Option<u64>, ClientError>> {
        let client = self.client.clone();
        self.runtime.spawn(async move {
            work_viewmodel::config_requests::bounded("读取模型上下文窗口", async {
                Ok(client.models(&id).await?.into_iter().find_map(|model| {
                    (model.id == model_id && model.provider == provider)
                        .then_some(model.context_window.filter(|window| *window > 0))
                        .flatten()
                }))
            })
            .await
        })
    }

    pub(super) fn read_usage_prefix(
        &self,
        id: String,
        before: String,
    ) -> (watch::Receiver<UsagePrefix>, AbortRead) {
        let (sender, receiver) = watch::channel(UsagePrefix::default());
        let client = self.client.clone();
        let task = self.runtime.spawn(async move {
            let _ = read_message_usage(
                before,
                async |cursor| {
                    work_viewmodel::config_requests::bounded(
                        "读取历史 Token 用量",
                        client.message_page(&id, work_client::MESSAGE_PAGE_SIZE, &cursor),
                    )
                    .await
                },
                |progress| sender.send(progress).is_ok(),
            )
            .await;
        });
        (receiver, AbortRead(task.abort_handle()))
    }

    pub fn read_queue(
        &self,
        id: String,
    ) -> JoinHandle<Result<work_client::QueueSnapshot, ClientError>> {
        let client = self.client.clone();
        self.runtime.spawn(async move {
            work_viewmodel::config_requests::bounded("读取消息队列", client.queue(&id, false)).await
        })
    }

    pub fn queue_command(
        &self,
        id: String,
        command: Value,
    ) -> JoinHandle<Result<HostResponse<Value>, ClientError>> {
        let client = self.client.clone();
        self.runtime
            .spawn(async move { client.command(&id, command).await })
    }

    pub fn control(
        &self,
        id: String,
        action: crate::shell::session_action::Action,
    ) -> JoinHandle<Result<crate::shell::session_action::ControlAdmission, ClientError>> {
        use crate::shell::session_action::{Action, abort_admission, dialog_admission};

        let client = self.client.clone();
        self.runtime.spawn(async move {
            match action {
                Action::Abort => client.abort(&id).await.map(abort_admission),
                Action::Reply { request_id, answer } => {
                    let reply = client
                        .dialog_response(&id, &request_id, answer.payload())
                        .await?;
                    Ok(dialog_admission(&reply).map(|result| result.map(|()| None)))
                }
            }
        })
    }

    pub fn receipt(
        &self,
        operation: OperationRef,
    ) -> JoinHandle<Result<OperationStatus, ClientError>> {
        let client = self.client.clone();
        self.runtime.spawn(async move {
            work_viewmodel::config_requests::bounded(
                "读取操作回执",
                client.operation_status(&operation),
            )
            .await
        })
    }
}

#[derive(Clone, Default)]
pub(super) struct UsagePrefix {
    pub(super) usage: MessageUsage,
    pub(super) entries: usize,
    pub(super) complete: bool,
}

async fn read_message_usage<F>(
    mut before: String,
    mut fetch: impl FnMut(String) -> F,
    mut publish: impl FnMut(UsagePrefix) -> bool,
) -> Result<(), ClientError>
where
    F: std::future::Future<Output = Result<MessagePage, ClientError>>,
{
    let mut progress = UsagePrefix::default();
    let mut seen = std::collections::HashSet::from([before.clone()]);
    // The initial page's total also bounds the immutable prefix before the cursor.
    let mut scan_limit = None;
    let mut pages = 0;
    loop {
        let page = fetch(before).await?;
        let limit = *scan_limit.get_or_insert(page.total);
        if (pages > 0 && page.messages.is_empty())
            || page.messages.iter().any(|message| {
                message["entryId"]
                    .as_str()
                    .is_none_or(|id| !seen.insert(id.to_owned()))
            })
            || seen.len() as u64 > limit
        {
            return Err(ClientError::Protocol("历史 Token 分页不连续".into()));
        }
        progress.usage.extend(&page.messages);
        progress.entries += page.messages.len();
        progress.complete = !page.has_more;
        pages += 1;
        if (progress.complete || pages % 8 == 1) && !publish(progress.clone()) {
            return Ok(());
        }
        if progress.complete {
            return Ok(());
        }
        let Some(first) = page.first_id.filter(|_| !page.messages.is_empty()) else {
            return Err(ClientError::Protocol("历史 Token 分页缺少游标".into()));
        };
        before = first;
    }
}

// Read only the catalog's newly observed cursor range, without loading a transcript.
async fn replay_settlement(
    client: &WorkspaceClient,
    request: &SettlementReplay,
) -> Result<bool, ClientError> {
    let mut stream = client.subscribe(&request.session_id, request.after).await?;
    while let Some(event) = std::future::poll_fn(|cx| stream.as_mut().poll_next(cx)).await {
        let event = event?;
        if event.event_type == "resync_required" {
            return Ok(false);
        }
        let Some(seq) = event.seq else { continue };
        if seq > request.after
            && seq <= request.through
            && event.event_type == "agent_settled"
            && event.data == request.settlement
        {
            return Ok(true);
        }
        if seq >= request.through {
            return Ok(false);
        }
    }
    Err(ClientError::Protocol("会话事件流已结束".into()))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CompactionDetails {
    entry: Option<String>,
    pub(super) summary: Option<String>,
    pub(super) tokens_before: Option<u64>,
    pub(super) tokens_after: Option<u64>,
    pub(super) retained_messages: Option<u64>,
}

impl CompactionDetails {
    fn read(value: &serde_json::Value, entry: Option<&str>) -> Self {
        Self {
            entry: entry.filter(|id| !id.is_empty()).map(str::to_owned),
            summary: value["summary"]
                .as_str()
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(str::to_owned),
            tokens_before: value["tokensBefore"].as_u64(),
            tokens_after: value["tokensAfter"].as_u64(),
            retained_messages: value["retainedMessages"].as_u64(),
        }
    }

    pub(super) fn latest_message(messages: &[serde_json::Value]) -> Option<&serde_json::Value> {
        messages.iter().rev().find(|message| {
            matches!(
                message["role"].as_str(),
                Some("compaction" | "compactionSummary")
            )
        })
    }

    pub(super) fn latest(messages: &[serde_json::Value]) -> Option<Self> {
        let message = Self::latest_message(messages)?;
        Some(Self::read(message, canonical_entry_id(message)))
    }

    pub(super) fn has_details(&self) -> bool {
        self.summary.is_some()
            || self.tokens_before.is_some()
            || self.tokens_after.is_some()
            || self.retained_messages.is_some()
    }

    fn from_snapshot(snapshot: work_client::Snapshot) -> Option<Self> {
        let mut record = Self::latest(&snapshot.messages);
        if let Some(settlement) = snapshot
            .latest_settlement
            .filter(|value| value["outcome"] == "compacted")
        {
            let settled = Self::read(&settlement, settlement["leafId"].as_str());
            match record.as_mut() {
                None => return Some(settled),
                Some(record) if record.entry == settled.entry && settled.entry.is_some() => {
                    record.summary = record.summary.take().or(settled.summary);
                    record.tokens_before = record.tokens_before.or(settled.tokens_before);
                    record.tokens_after = record.tokens_after.or(settled.tokens_after);
                    record.retained_messages =
                        record.retained_messages.or(settled.retained_messages);
                }
                _ => (),
            }
        }
        record
    }
}

pub struct SessionFrame {
    pub session_id: String,
    pub history: Arc<Vec<Value>>,
    pub message_page: MessagePageInfo,
    pub projection: RunProjection,
    pub access: Option<SessionAccess>,
    pub dialogs: Vec<PendingDialog>,
    pub pending_resume: bool,
    pub event: String,
    pub tool_call_id: Option<String>,
    pub compaction_active: Option<bool>,
    pub observed_at: Instant,
}

impl SessionFrame {
    pub(super) fn stream_frame_interval(&self) -> Duration {
        // A growing paragraph is reshaped by GPUI each time its text changes.
        // Give large replies more time between draws while retaining the regular
        // cadence for short replies and all control frames.
        const LARGE_REPLY_BYTES: usize = 32 * 1024;
        match self.projection.blocks.last() {
            Some(MessageBlock::Text { text, .. }) if text.len() >= LARGE_REPLY_BYTES => {
                Duration::from_millis(100)
            }
            _ => Duration::from_millis(33),
        }
    }

    // Connection has already applied every event. Consecutive text snapshots can
    // share one render, while phase boundaries and control events keep their order.
    pub(super) async fn coalesce_updates(
        mut self,
        updates: &mut mpsc::Receiver<Result<Self, ClientError>>,
        deadline: impl std::future::Future<Output = ()>,
    ) -> (Self, Option<Result<Self, ClientError>>) {
        tokio::pin!(deadline);
        loop {
            tokio::select! {
                biased;
                _ = &mut deadline => return (self, None),
                next = updates.recv() => match next {
                    Some(Ok(frame)) if frame.event == "message_update"
                        && frame.projection.connection == self.projection.connection
                        && frame.projection.phase == self.projection.phase
                        && frame.pending_resume == self.pending_resume => self = frame,
                    boundary => return (self, boundary),
                },
            }
        }
    }

    fn capture(
        connection: &SessionConnection,
        access: Option<&SessionAccess>,
        event: String,
    ) -> Self {
        Self {
            observed_at: Instant::now(),
            tool_call_id: None,
            compaction_active: None,
            session_id: connection.session_id().into(),
            history: connection.shared_messages(),
            message_page: connection.message_page_info().clone(),
            projection: connection.projection().display_snapshot(),
            access: access.cloned(),
            dialogs: connection.pending_dialogs().to_vec(),
            pending_resume: connection.pending_resume(),
            event,
        }
    }
}

async fn watch_session(
    client: &WorkspaceClient,
    id: &str,
    output: &mpsc::Sender<Result<SessionFrame, ClientError>>,
) -> Result<(), ClientError> {
    use work_viewmodel::config_requests::bounded;
    let initial_access = bounded("读取会话能力", client.session_access(id)).await?;
    let mut connection = client
        .connect_session_with_access(id, &initial_access)
        .await?;
    let mut access = Some(initial_access);
    if output
        .send(Ok(SessionFrame::capture(
            &connection,
            access.as_ref(),
            String::new(),
        )))
        .await
        .is_err()
    {
        return Ok(());
    }
    const TEXT_SNAPSHOT_INTERVAL: Duration = Duration::from_millis(16);
    let mut next_text_snapshot = tokio::time::Instant::now();
    while let Some(mut event) = connection.next().await? {
        if matches!(
            event.applied,
            ApplyResult::IgnoredStale | ApplyResult::IgnoredDuplicate
        ) {
            continue;
        }
        let streaming =
            event.is_text_delta() && connection.projection().phase == work_core::RunPhase::Text;
        let batch_error = if streaming {
            coalesce_text_deltas(&mut connection, &mut event, next_text_snapshot)
                .await
                .err()
        } else {
            None
        };
        let kind = event.wire.event_type;
        let refresh = kind == "agent_settled";
        match kind.as_str() {
            "connection_online" => access = Some(connection.subscription_access().clone()),
            "agent_settled"
            | "connection_offline"
            | "connection_reconnecting"
            | "resync_required" => {
                access = None;
            }
            _ => {}
        }
        let mut frame = SessionFrame::capture(&connection, access.as_ref(), kind);
        if frame.event == "compaction_progress"
            && matches!(event.wire.data["lane"].as_str(), None | Some("main"))
        {
            frame.compaction_active = event.wire.data["active"].as_bool();
        }
        if matches!(
            frame.event.as_str(),
            "tool_execution_start" | "tool_execution_end"
        ) {
            frame.tool_call_id = event.wire.data["toolCallId"]
                .as_str()
                .filter(|id| !id.is_empty())
                .map(str::to_owned);
        }
        if output.send(Ok(frame)).await.is_err() {
            return Ok(());
        }
        if let Some(error) = batch_error {
            return Err(error);
        }
        if streaming {
            next_text_snapshot = tokio::time::Instant::now() + TEXT_SNAPSHOT_INTERVAL;
        }
        if refresh {
            access = bounded("读取会话能力", client.session_access(id))
                .await
                .ok();
            if output
                .send(Ok(SessionFrame::capture(
                    &connection,
                    access.as_ref(),
                    "access".into(),
                )))
                .await
                .is_err()
            {
                return Ok(());
            }
        }
    }
    Err(ClientError::Protocol("会话事件流已结束".into()))
}

// Apply every delta on the connection before cloning the latest projection.
// A control event remains queued for watch_session to deliver in order.
async fn coalesce_text_deltas(
    connection: &mut SessionConnection,
    last: &mut SessionEvent,
    deadline: tokio::time::Instant,
) -> Result<(), ClientError> {
    if tokio::time::Instant::now() >= deadline {
        return Ok(());
    }
    let timer = tokio::time::sleep_until(deadline);
    tokio::pin!(timer);
    loop {
        tokio::select! {
            biased;
            _ = &mut timer => return Ok(()),
            next = connection.next_text_delta() => {
                let Some(event) = next? else { return Ok(()); };
                if event.applied == ApplyResult::Applied {
                    *last = event;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compaction_details_use_public_history_and_only_merge_matching_settlements() {
        let snapshot = |settlement| {
            serde_json::from_value(json!({
            "sessionId": "session",
            "messages": [
                {"role": "compaction", "entryId": "old", "tokensBefore": 20000},
                {"role": "compaction", "entryId": "new", "tokensBefore": 18000, "retainedMessages": 0,
                 "retainedTail": [{"role": "assistant", "content": "private"}]},
                {"role": "assistant", "entryId": "reply", "summary": "unrelated"}
            ],
            "latestSettlement": settlement,
        })).unwrap()
        };
        let details = CompactionDetails::from_snapshot(snapshot(json!({
            "outcome": "compacted", "leafId": "new", "summary": "Public summary", "tokensAfter": 1200,
        }))).unwrap();
        assert_eq!(details.entry.as_deref(), Some("new"));
        assert_eq!(details.tokens_before, Some(18000));
        assert_eq!(details.tokens_after, Some(1200));
        assert_eq!(details.retained_messages, Some(0));
        assert_eq!(details.summary.as_deref(), Some("Public summary"));
        let details = CompactionDetails::from_snapshot(snapshot(json!({
            "outcome": "compacted", "leafId": "old", "summary": "Previous summary",
        })))
        .unwrap();
        assert_eq!(details.summary, None);
        assert_eq!(details.tokens_after, None);
        assert!(
            CompactionDetails::from_snapshot(
                serde_json::from_value(json!({
                    "sessionId": "session", "latestSettlement": {"outcome": "declined"},
                }))
                .unwrap()
            )
            .is_none()
        );
    }

    fn frame(event: &str, sequence: u64) -> SessionFrame {
        let mut projection = RunProjection::new("session");
        projection.cursor = Some(sequence);
        SessionFrame {
            session_id: "session".into(),
            history: Default::default(),
            message_page: Default::default(),
            projection,
            access: None,
            dialogs: Vec::new(),
            pending_resume: false,
            event: event.into(),
            tool_call_id: None,
            compaction_active: None,
            observed_at: Instant::now(),
        }
    }

    #[test]
    fn message_usage_walks_back_from_the_loaded_window_and_rejects_overlap() {
        fn page(before: &str, id: &str, tokens: u64, has_more: bool) -> MessagePage {
            let page = MessagePage {
                messages: vec![json!({
                    "entryId": id, "role": "assistant", "usage": {"totalTokens": tokens}
                })],
                total: 4,
                first_id: Some(id.into()),
                last_id: Some(id.into()),
                before_id: Some(before.into()),
                has_more,
            };
            page.validate_before(before).unwrap();
            page
        }

        Node::runtime().unwrap().block_on(async {
            let mut prefix = UsagePrefix::default();
            read_message_usage(
                "tail".into(),
                async |cursor| {
                    Ok(match cursor.as_str() {
                        "tail" => page(&cursor, "middle", 20, true),
                        "middle" => page(&cursor, "first", 10, false),
                        _ => panic!("unexpected cursor {cursor}"),
                    })
                },
                |update| {
                    prefix = update;
                    true
                },
            )
            .await
            .unwrap();
            assert!(prefix.complete);
            prefix.usage.extend(&[json!({
                "entryId": "tail", "role": "assistant", "usage": {"totalTokens": 30}
            })]);
            assert_eq!(prefix.usage.into_metrics().total, Some(60.0));

            let overlap = read_message_usage(
                "tail".into(),
                async |cursor| {
                    Ok(match cursor.as_str() {
                        "tail" => page(&cursor, "middle", 20, true),
                        "middle" => page(&cursor, "tail", 30, false),
                        _ => panic!("unexpected cursor {cursor}"),
                    })
                },
                |update| {
                    assert!(!update.complete);
                    true
                },
            )
            .await;
            assert!(overlap.is_err());
        });
    }

    #[test]
    fn message_usage_keeps_scanning_after_sixteen_pages() {
        Node::runtime().unwrap().block_on(async {
            let mut updates = Vec::new();
            read_message_usage(
                "240".into(),
                async |cursor| {
                    let index = cursor.parse::<u64>().unwrap() - 1;
                    let entry_id = index.to_string();
                    let page = MessagePage {
                        messages: vec![json!({
                            "entryId": entry_id, "role": "assistant", "usage": {
                                "input": 2, "cacheRead": 8, "cacheWrite": 0, "output": 1,
                            },
                        })],
                        total: 241,
                        first_id: Some(entry_id.clone()),
                        last_id: Some(entry_id),
                        before_id: Some(cursor.clone()),
                        has_more: index > 0,
                    };
                    page.validate_before(&cursor)?;
                    Ok(page)
                },
                |update| {
                    updates.push(update);
                    true
                },
            )
            .await
            .unwrap();
            assert!(
                updates
                    .iter()
                    .any(|update| !update.complete && update.entries > 16)
            );
            let result = updates.pop().unwrap();
            assert!(result.complete);
            assert_eq!(result.entries, 240);
            let counts = result.usage.into_metrics();
            assert_eq!(counts.input, Some(2400.0));
            assert_eq!(counts.output, Some(240.0));
            assert_eq!(counts.cached, Some(1920.0));
        });
    }

    #[test]
    fn streaming_batch_keeps_latest_text_and_delivers_control_events_in_order() {
        Node::runtime().unwrap().block_on(async {
            let (sender, mut receiver) = mpsc::channel(4);
            for (event, sequence) in [
                ("message_update", 2),
                ("tool_execution_start", 3),
                ("message_update", 4),
            ] {
                assert!(sender.try_send(Ok(frame(event, sequence))).is_ok());
            }
            let (update, boundary) = frame("message_update", 1)
                .coalesce_updates(&mut receiver, std::future::pending())
                .await;
            assert_eq!(update.projection.cursor, Some(2));
            assert_eq!(boundary.unwrap().unwrap().event, "tool_execution_start");
            assert_eq!(
                receiver.recv().await.unwrap().unwrap().projection.cursor,
                Some(4)
            );
        });
    }

    #[test]
    fn streaming_batch_publishes_the_last_text_when_the_deadline_is_ready() {
        Node::runtime().unwrap().block_on(async {
            let (_sender, mut receiver) = mpsc::channel(1);
            let (update, boundary) = frame("message_update", 1)
                .coalesce_updates(&mut receiver, std::future::ready(()))
                .await;
            assert_eq!(update.projection.cursor, Some(1));
            assert!(boundary.is_none());
        });
    }

    #[test]
    fn streaming_interval_only_slows_for_a_large_tail() {
        let mut frame = frame("message_update", 1);
        frame.projection.blocks.push(MessageBlock::Text {
            id: "older".into(),
            text: "x".repeat(40 * 1024),
        });
        frame.projection.blocks.push(MessageBlock::Text {
            id: "streaming".into(),
            text: "short".into(),
        });
        assert_eq!(frame.stream_frame_interval(), Duration::from_millis(33));
        let Some(MessageBlock::Text { text, .. }) = frame.projection.blocks.last_mut() else {
            panic!("missing streaming block");
        };
        text.push_str(&"流".repeat(12 * 1024));
        assert_eq!(frame.stream_frame_interval(), Duration::from_millis(100));
    }
}
