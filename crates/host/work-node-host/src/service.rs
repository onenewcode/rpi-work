//! Private Work service started by the official rpi-node supervisor.
use crate::{
    LOCAL_CONTROL_ENDPOINT_ENV, LOCAL_CONTROL_IPC, LOCAL_CONTROL_ORIGIN, LaunchOverrides,
    LocalGuard, StartupFailure,
};
use rpi_node::{NodeExtension, NodeFuture, NodeHost, NodeHostContext, NodeInstance};
use rpi_node_core::{
    CapabilityBinding, EventCursor, NodeError, NodeErrorCode, NodeEventStream, NodeIdentity,
    NodeManifest, NodeRequest, NodeResponse, NodeRole, NodeTransport, ProtocolBinding,
};
use rpi_plugin_sdk::stdio::{InputLine, StdinLines};
use std::{
    io::IsTerminal,
    sync::{Arc, Mutex},
    time::Duration,
};

pub const SERVICE_FLAG: &str = "--rpi-node-service";
pub const LOCAL_SERVICE_FLAG: &str = "--rpi-work-local-service";

async fn handoff(input: &mut StdinLines) -> Result<Option<String>, String> {
    if std::io::stdin().is_terminal() {
        return Err("--rpi-node-service requires a control pipe from the supervisor".into());
    }
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match input
                .poll_line()
                .map_err(|_| "Cannot read Work node control handoff")?
            {
                InputLine::Eof => return Ok(None),
                InputLine::Pending => tokio::time::sleep(Duration::from_millis(25)).await,
                InputLine::Line(line) => {
                    if line.len() != 64 || !line.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                        return Err("Invalid Work node control handoff".into());
                    }
                    return Ok(Some(line));
                }
            }
        }
    })
    .await
    .map_err(|_| "Work node control handoff timed out")?
}

pub async fn run(collaboration: bool, options: LaunchOverrides) -> Result<(), String> {
    let mut input = StdinLines::default();
    let Some(capability) = handoff(&mut input).await? else {
        return Ok(());
    };
    let endpoint = std::env::var_os(LOCAL_CONTROL_ENDPOINT_ENV)
        .map(std::path::PathBuf::from)
        .ok_or("Work node IPC endpoint is missing")?;
    crate::claim_start(&crate::STARTED)?;
    let guard = crate::start_claimed(options, Some((capability, endpoint)), collaboration)
        .map_err(|error: StartupFailure| error.message)?;
    let identity = NodeIdentity {
        node_id: guard.node_id.clone(),
        owner_epoch: guard.client.remote_operations().owner_epoch().into(),
    };
    let manifest = manifest(collaboration);
    let extension = WorkExtension {
        manifest,
        guard: Mutex::new(Some(guard)),
    };
    let node = NodeHost::start(&extension, identity)
        .await
        .map_err(|error| error.to_string())?;
    let line = node.ready_line().map_err(|error| error.to_string());
    let result = match line {
        Ok(line) => {
            let wait = async {
                loop {
                    match input
                        .poll_line()
                        .map_err(|_| "Work node control pipe failed")?
                    {
                        InputLine::Eof => return Ok(()),
                        InputLine::Pending | InputLine::Line(_) => {
                            tokio::time::sleep(Duration::from_millis(25)).await;
                        }
                    }
                }
            };
            tokio::pin!(wait);
            crate::ready_output::publish_and_wait(line.as_bytes(), wait.as_mut()).await
        }
        Err(error) => Err(error),
    };
    let shutdown = node.shutdown().await;
    result.and_then(|()| shutdown.map_err(|error| error.to_string()))
}

fn manifest(collaboration: bool) -> NodeManifest {
    let mut http = NodeTransport::http(LOCAL_CONTROL_ORIGIN);
    http.path = Some("/api/v1".into());
    let mut websocket = NodeTransport::websocket(LOCAL_CONTROL_ORIGIN, "/api/v1/realtime");
    websocket.subprotocol = Some(work_node_api::api::realtime::SUBPROTOCOL.into());
    NodeManifest {
        extension_id: crate::WORK_NODE_EXTENSION.into(),
        extension_version: env!("CARGO_PKG_VERSION").into(),
        protocol: rpi_node_core::PROTOCOL.into(),
        protocol_version: rpi_node_core::VERSION,
        roles: vec![NodeRole::Workspace, NodeRole::Agent],
        bindings: [http, websocket]
            .into_iter()
            .map(|transport| ProtocolBinding {
                protocol: crate::WORK_NODE_PROTOCOL.into(),
                version: "1".into(),
                transport,
                descriptor: Some(LOCAL_CONTROL_IPC.into()),
            })
            .collect(),
        capabilities: crate::WORK_NODE_OPERATIONS
            .iter()
            .filter(|operation| collaboration || !operation.starts_with("node.sharing."))
            .map(|operation| CapabilityBinding {
                namespace: "work".into(),
                operation: (*operation).into(),
                protocol: crate::WORK_NODE_PROTOCOL.into(),
                version: Some("1".into()),
            })
            .collect(),
    }
}

struct WorkExtension {
    manifest: NodeManifest,
    guard: Mutex<Option<LocalGuard>>,
}

impl NodeExtension for WorkExtension {
    fn manifest(&self) -> NodeManifest {
        self.manifest.clone()
    }

    fn start(&self, _: NodeHostContext) -> NodeFuture<'_, Arc<dyn NodeInstance>> {
        Box::pin(async {
            let guard = self
                .guard
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
                .ok_or_else(|| {
                    NodeError::new(NodeErrorCode::Conflict, "Work owner already started")
                })?;
            Ok(Arc::new(WorkInstance {
                capabilities: self.manifest.capabilities.clone(),
                guard: Mutex::new(Some(guard)),
            }) as Arc<dyn NodeInstance>)
        })
    }
}

struct WorkInstance {
    capabilities: Vec<CapabilityBinding>,
    guard: Mutex<Option<LocalGuard>>,
}

impl NodeInstance for WorkInstance {
    fn capabilities(&self) -> Vec<CapabilityBinding> {
        self.capabilities.clone()
    }
    fn query(&self, _: NodeRequest) -> NodeFuture<'_, NodeResponse> {
        use_bound_transport()
    }
    fn mutate(&self, _: NodeRequest) -> NodeFuture<'_, NodeResponse> {
        use_bound_transport()
    }
    fn subscribe(&self, _: Option<EventCursor>) -> NodeEventStream {
        Box::pin(futures_util::stream::empty())
    }
    fn shutdown(&self) -> NodeFuture<'_, ()> {
        Box::pin(async {
            let guard = self
                .guard
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            guard
                .map_or(Ok(()), LocalGuard::checked_shutdown)
                .map_err(|error| NodeError::new(NodeErrorCode::Unavailable, error))
        })
    }
}

fn use_bound_transport() -> NodeFuture<'static, NodeResponse> {
    Box::pin(async {
        Err(NodeError::new(
            NodeErrorCode::Unsupported,
            "Use the advertised Work IPC binding",
        ))
    })
}
