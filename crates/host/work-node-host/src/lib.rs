//! GUI-independent ownership of the local RPC workspace and its HTTP entrance.
//!
//! Native desktop/service hosts only. Call `start` once per process and retain
//! the guard for the entire application lifetime. Web/Android are remote clients.
#![allow(clippy::missing_errors_doc)]

use std::sync::Arc;
use std::sync::{
    OnceLock,
    atomic::{AtomicBool, Ordering},
};
use work_node_runtime::workspace::LocalWorkspace;
type NodeConnection = Arc<LocalWorkspace>;
use work_node_runtime::local::LocalRuntime;

mod components;
mod easytier;
mod headless;
pub mod http;
mod ready_output;
mod service;
mod shutdown;
mod startup;
mod web_assets;
pub use headless::{run_headless, run_headless_with};
pub use ready_output::report_error;
pub use service::{LOCAL_SERVICE_FLAG, SERVICE_FLAG, run as run_node_service};
pub use startup::{StartupFailure, StartupFailureKind};
pub use work_node_api::api::{LOCAL_CONTROL_IPC, LOCAL_CONTROL_ORIGIN};

pub const LOCAL_CONTROL_ENDPOINT_ENV: &str = "RPI_WORK_LOCAL_CONTROL_ENDPOINT";

pub const WORK_NODE_EXTENSION: &str = "rpi-work-node";
pub const WORK_NODE_PROTOCOL: &str = "rpi-work";
pub const WORK_NODE_OPERATIONS: &[&str] = &[
    "project.list",
    "session.list",
    "node.sharing.read",
    "node.sharing.authorize-app",
];

/// Explicit launch configuration; credentials are intentionally not Debug/Serialize.
#[derive(Default)]
pub struct LaunchOverrides {
    pub rpi_bin: Option<std::path::PathBuf>,
    pub runtime_launcher: Option<std::path::PathBuf>,
    pub data: Option<std::path::PathBuf>,
    pub http: http::LaunchOverrides,
}

fn start_control(
    client: &NodeConnection,
    node_id: &str,
    capability: String,
    endpoint: std::path::PathBuf,
) -> Result<work_node_service::HttpServer, StartupFailure> {
    let config = work_node_service::ServerConfig {
        bind: (std::net::Ipv4Addr::LOCALHOST, 0).into(),
        password: capability.clone(),
        allowed_hosts: Vec::new(),
        node_id: node_id.into(),
        assets: None,
        web_proxy: false,
        allow_sharing: false,
    };
    work_node_service::HttpServer::start_control_ipc(client.clone(), config, capability, endpoint)
        .map_err(StartupFailure::internal)
}

static STARTED: AtomicBool = AtomicBool::new(false);
static CONNECTION: OnceLock<NodeConnection> = OnceLock::new();
static STARTUP_FAILURE: OnceLock<StartupFailure> = OnceLock::new();

/// Owns the data lock and HTTP executor for exactly one local workspace.
#[must_use = "retain this guard until application shutdown"]
pub struct LocalGuard {
    lock: Option<LocalRuntime>,
    http: Vec<work_node_service::HttpServer>,
    client: NodeConnection,
    node_id: String,
}

fn claim_start(started: &AtomicBool) -> Result<(), String> {
    started
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .map(|_| ())
        .map_err(|_| "The local host can only be started once per process".into())
}

/// Start the shared owner. HTTP startup failure is exposed by `http::sharing()`;
/// the GUI may still use local RPC. Headless mode treats HTTP failure as fatal.
/// A second call is rejected before resolving paths or creating an owner; even a
/// failed first attempt consumes the process's single startup opportunity.
#[must_use]
pub fn start() -> Option<LocalGuard> {
    start_with(LaunchOverrides::default())
}

pub fn start_with(options: LaunchOverrides) -> Option<LocalGuard> {
    let result = claim_start(&STARTED)
        .map_err(StartupFailure::internal)
        .and_then(|()| start_claimed(options, None, true));
    match result {
        Ok(guard) => Some(guard),
        Err(error) => {
            let _ = STARTUP_FAILURE.set(error);
            None
        }
    }
}

/// Desktop preparation may fail before publishing an owner. Only that failure
/// releases the startup claim, so repairing a path or a lock can be retried.
/// A successfully published owner still consumes the process's single lifetime.
pub fn try_start_with(options: LaunchOverrides) -> Result<LocalGuard, StartupFailure> {
    try_start(options, true)
}

/// Start the local owner for a one-shot local operation without any HTTP listener.
pub fn try_start_private(options: LaunchOverrides) -> Result<LocalGuard, StartupFailure> {
    try_start(options, false)
}

fn try_start(options: LaunchOverrides, collaboration: bool) -> Result<LocalGuard, StartupFailure> {
    claim_start(&STARTED).map_err(StartupFailure::internal)?;
    let result = start_claimed(options, None, collaboration);
    if result.is_err() {
        STARTED.store(false, Ordering::Release);
    }
    result
}

fn start_claimed(
    options: LaunchOverrides,
    control: Option<(String, std::path::PathBuf)>,
    collaboration: bool,
) -> Result<LocalGuard, StartupFailure> {
    let runtime = LocalRuntime::prepare_with(options.rpi_bin, options.data)
        .map_err(StartupFailure::from_prepare)?;
    let data = runtime.data.clone();
    // Finish fallible preparation before creating HTTP executors or publishing
    // the owner. A returned error leaves no live child or background service.
    let node_id = http::node_identity(&data).map_err(StartupFailure::internal)?;
    let client = Arc::new(
        match options.runtime_launcher {
            Some(launcher) => LocalWorkspace::with_runtime_launcher(
                runtime.rpi.clone(),
                runtime.data.clone(),
                launcher,
            ),
            None => LocalWorkspace::new(runtime.rpi.clone(), runtime.data.clone()),
        }
        .map_err(|error| StartupFailure::internal(error.to_string()))?,
    );
    components::register(&client).map_err(StartupFailure::internal)?;
    let private = control
        .map(|(capability, endpoint)| start_control(&client, &node_id, capability, endpoint))
        .transpose()?;
    let mut guard = LocalGuard {
        lock: Some(runtime),
        http: Vec::new(),
        client,
        node_id,
    };
    if collaboration || private.is_some() {
        guard.http = http::start(&guard.client, &data, &options.http, collaboration);
    }
    if let Some(private) = private {
        guard.http.push(private);
    }
    let _ = CONNECTION.set(guard.client.clone());
    Ok(guard)
}

/// The exact local facade passed to the HTTP server, never a second owner.
pub fn client() -> Option<NodeConnection> {
    CONNECTION.get().cloned()
}

#[must_use]
pub fn startup_failure() -> Option<&'static StartupFailure> {
    STARTUP_FAILURE.get()
}

#[must_use]
pub fn startup_error() -> Option<&'static str> {
    startup_failure().map(|failure| failure.message.as_str())
}

impl LocalGuard {
    #[must_use]
    pub fn node_id(&self) -> &str {
        &self.node_id
    }
    /// Compatibility entry point for GUI lifecycle hooks. Failures are reported
    /// to stderr; service callers must use `checked_shutdown` and propagate Err.
    pub fn shutdown(self) {
        if let Err(error) = self.checked_shutdown() {
            eprintln!("{error}");
        }
    }

    /// Wait at most ten seconds, without driving an executor on itself.
    /// Success means HTTP drained, workspace children stopped, HTTP executor
    /// dropped, then the `LocalRuntime` lock released, in exactly that order.
    /// On timeout the cleanup worker keeps ownership until cleanup completes;
    /// on executor/drain failure or panic ownership is retained until exit.
    pub fn checked_shutdown(self) -> Result<(), String> {
        shutdown::run_retaining(self, std::time::Duration::from_secs(10), |guard| {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| "Unable to create shutdown executor; data lock retained until exit")?;
            runtime.block_on(async {
                for server in &mut guard.http {
                    server.begin_shutdown();
                }
                for server in &mut guard.http {
                    server.drain().await?;
                }
                guard.client.shutdown().await;
                Ok::<(), String>(())
            })?;
            // Do not drop the HTTP runtime while workspace children can still
            // depend on tasks running there. On drain failure retain both.
            drop(std::mem::take(&mut guard.http));
            drop(runtime);
            drop(guard.lock.take());
            http::mark_stopped();
            Ok(())
        })
    }
}

impl Drop for LocalGuard {
    fn drop(&mut self) {
        if let Some(lock) = self.lock.take() {
            Self {
                lock: Some(lock),
                http: std::mem::take(&mut self.http),
                client: self.client.clone(),
                node_id: self.node_id.clone(),
            }
            .shutdown();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_start_claim_can_succeed_even_after_failure_or_stop() {
        let started = AtomicBool::new(false);
        assert!(claim_start(&started).is_ok());
        assert!(claim_start(&started).is_err());
        assert!(claim_start(&started).is_err());
    }

    #[test]
    fn simultaneous_start_claims_cannot_create_two_owners() {
        let started = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let first = scope.spawn(|| claim_start(&started).is_ok());
            let second = scope.spawn(|| claim_start(&started).is_ok());
            assert_ne!(first.join().unwrap(), second.join().unwrap());
        });
    }
}
