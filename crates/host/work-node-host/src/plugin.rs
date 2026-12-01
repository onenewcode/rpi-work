//! Work service binding for the installable rpi node host.
use crate::{LaunchOverrides, LocalGuard, StartupFailure};
use rpi_node::{NodeExtension, NodeFuture, NodeHost, NodeHostContext, NodeInstance};
use rpi_node_core::{
    CapabilityBinding, EventCursor, NodeError, NodeErrorCode, NodeEventStream, NodeIdentity,
    NodeManifest, NodeRequest, NodeResponse, NodeRole, NodeTransport, ProtocolBinding,
};
use rpi_plugin_sdk::stdio::{InputLine, StdinLines};
use rpi_plugin_sdk::{EventTag, RuntimeActionId, StablePluginEvent, StbStringRef};
use serde_json::{Value, json};
use std::{
    ffi::c_void,
    io::IsTerminal,
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};
use tokio::sync::watch;

const FLAG: &str = "work-node";
static WORKER: Mutex<Option<Worker>> = Mutex::new(None);

struct Worker {
    host: rpi_plugin_sdk::PluginApi,
    stop: watch::Sender<bool>,
    thread: Option<thread::JoinHandle<()>>,
}

fn action(host: rpi_plugin_sdk::PluginApi, id: RuntimeActionId, args: &Value) -> Option<Value> {
    let (code, body) = rpi_plugin_sdk::call_action!(host, id, &args.to_string());
    if code == 0 {
        serde_json::from_str(&body).ok()
    } else {
        None
    }
}

fn enabled(host: rpi_plugin_sdk::PluginApi, name: &str) -> bool {
    action(host, RuntimeActionId::GetCliFlag, &json!({"name": name}))
        .and_then(|value| value.get("value").cloned())
        .is_some_and(|value| match value {
            Value::Bool(enabled) => enabled,
            Value::String(value) => {
                !value.trim().is_empty() && !value.eq_ignore_ascii_case("false")
            }
            _ => false,
        })
}

fn finish(host: rpi_plugin_sdk::PluginApi, code: i32) {
    let _ = action(
        host,
        RuntimeActionId::StdioLifecycle,
        &json!({"op":"finish","exitCode":code}),
    );
}

extern "C" fn start(_: StablePluginEvent, _: *mut c_void) -> i32 {
    rpi_plugin_sdk::guard_or(1, || {
        let mut slot = WORKER
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(worker) = slot.as_mut() else {
            return 1;
        };
        if worker.thread.is_some() || *worker.stop.borrow() {
            return 0;
        }
        let host = worker.host;
        if [
            "node",
            "acp",
            "http",
            "mcp",
            "web",
            "webserver",
            "webui",
            "server",
        ]
        .iter()
        .any(|flag| enabled(host, flag))
        {
            crate::report_error("[rpi-work-node] --work-node requires exclusive stdio");
            finish(host, 2);
            return 0;
        }
        let stop = worker.stop.subscribe();
        match thread::Builder::new()
            .name("rpi-work-node".into())
            .spawn(move || {
                let result = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|error| error.to_string())
                    .and_then(|runtime| runtime.block_on(serve(stop)));
                if let Err(error) = &result {
                    crate::report_error(&format!("[rpi-work-node] {error}"));
                }
                finish(host, i32::from(result.is_err()));
            }) {
            Ok(thread) => worker.thread = Some(thread),
            Err(_) => finish(host, 1),
        }
        0
    })
}

extern "C" fn begin_shutdown(_: *mut c_void) {
    rpi_plugin_sdk::guard_or((), || {
        if let Some(worker) = WORKER
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
        {
            worker.stop.send_replace(true);
        }
    });
}

extern "C" fn finish_shutdown(_: *mut c_void) -> i32 {
    rpi_plugin_sdk::guard_or(1, || {
        let mut slot = WORKER
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(worker) = slot.as_mut() else {
            return 0;
        };
        worker.stop.send_replace(true);
        let failed = worker
            .thread
            .take()
            .is_some_and(|thread| thread.join().is_err());
        *slot = None;
        i32::from(failed)
    })
}

extern "C" fn stop(_: StablePluginEvent, context: *mut c_void) -> i32 {
    finish_shutdown(context)
}

fn register(api: &rpi_plugin_sdk::PluginApi) -> i32 {
    let (Some(register_flag), Some(declare), Some(handler)) =
        (api.register_flag, api.declare, api.register_event_handler)
    else {
        return 1;
    };
    let code = register_flag(
        StbStringRef::from_str(FLAG),
        StbStringRef::from_str("Serve a supervised local Work workspace"),
    );
    if code != 0 || !enabled(*api, FLAG) {
        return code;
    }
    if action(
        *api,
        RuntimeActionId::StdioLifecycle,
        &json!({"op":"status"}),
    )
    .is_none()
    {
        return 1;
    }
    let context = std::ptr::null_mut();
    let mut slot = WORKER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if slot.is_some() {
        return 1;
    }
    if let Some(lifecycle) = api.register_plugin_lifecycle {
        let code = lifecycle(begin_shutdown, finish_shutdown, context);
        if code != 0 {
            return code;
        }
    }
    let code = handler(EventTag::SessionShutdown, stop, context);
    if code != 0 {
        return code;
    }
    let code = handler(EventTag::SessionStart, start, context);
    if code != 0 {
        return code;
    }
    let code = declare(StbStringRef::from_str(
        r#"{"ownsStdio":true,"requiresAgent":false}"#,
    ));
    if code != 0 {
        return code;
    }
    *slot = Some(Worker {
        host: *api,
        stop: watch::channel(false).0,
        thread: None,
    });
    0
}

rpi_plugin_sdk::export_shared_plugin!(register);

async fn poll_delay(stop: &mut watch::Receiver<bool>) -> bool {
    tokio::select! {
        _ = stop.changed() => false,
        () = tokio::time::sleep(Duration::from_millis(25)) => true,
    }
}

async fn handoff(stop: &mut watch::Receiver<bool>) -> Result<Option<String>, String> {
    if std::io::stdin().is_terminal() {
        return Err("--work-node requires a control pipe from the supervisor".into());
    }
    let mut input = StdinLines::default();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !*stop.borrow() {
            match input
                .poll_line()
                .map_err(|_| "Cannot read Work node control handoff")?
            {
                InputLine::Eof => return Ok(None),
                InputLine::Pending => {
                    if !poll_delay(stop).await {
                        return Ok(None);
                    }
                }
                InputLine::Line(line) => {
                    if line.len() != 64 || !line.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                        return Err("Invalid Work node control handoff".into());
                    }
                    return Ok(Some(line));
                }
            }
        }
        Ok(None)
    })
    .await
    .map_err(|_| "Work node control handoff timed out")?
}

async fn serve(mut stop: watch::Receiver<bool>) -> Result<(), String> {
    let Some(capability) = handoff(&mut stop).await? else {
        return Ok(());
    };
    crate::claim_start(&crate::STARTED)?;
    let guard = crate::start_claimed(LaunchOverrides::default(), Some(capability))
        .map_err(|error: StartupFailure| error.message)?;
    let control = guard
        .http
        .last()
        .ok_or("Work node control listener is missing")?;
    let identity = NodeIdentity {
        node_id: guard.node_id.clone(),
        owner_epoch: guard.client.remote_operations().owner_epoch().into(),
    };
    let manifest = manifest(format!("http://{}/", control.address()));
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
                while !*stop.borrow() {
                    match StdinLines::default()
                        .poll_line()
                        .map_err(|_| "Work node control pipe failed")?
                    {
                        InputLine::Eof => break,
                        InputLine::Pending | InputLine::Line(_) => {
                            if !poll_delay(&mut stop).await {
                                break;
                            }
                        }
                    }
                }
                Ok(())
            };
            tokio::pin!(wait);
            crate::ready_output::publish_and_wait(line.as_bytes(), wait.as_mut()).await
        }
        Err(error) => Err(error),
    };
    let shutdown = node.shutdown().await;
    result.and_then(|()| shutdown.map_err(|error| error.to_string()))
}

fn manifest(origin: String) -> NodeManifest {
    let mut http = NodeTransport::http(origin.clone());
    http.path = Some("/api/v1".into());
    let mut websocket = NodeTransport::websocket(origin, "/api/v1/realtime");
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
                descriptor: None,
            })
            .collect(),
        capabilities: crate::WORK_NODE_OPERATIONS
            .iter()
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
            "Use the advertised Work HTTP or WebSocket binding",
        ))
    })
}
