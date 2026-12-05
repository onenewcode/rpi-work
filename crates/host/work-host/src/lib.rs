//! Work owns its local workspace; HTTP is an optional transport over that owner.
pub use work_node_host::{
    LOCAL_SERVICE_FLAG, LaunchOverrides, LocalGuard, SERVICE_FLAG, StartupFailure,
    StartupFailureKind, report_error, run_headless, run_node_service, start, startup_error,
    startup_failure, try_start_with,
};
/// Private handoff from the desktop owner to its node process and rpi launcher.
pub const DESKTOP_AGENT_LIBRARY_ENV: &str = "RPI_WORK_DESKTOP_AGENT_LIBRARY";

pub mod http;
mod local_node;
pub mod node_client;
pub mod plugins;
pub mod setup;
pub use work_downloads::GITHUB_PREFIX_PRESETS;

/// Connect to the supervised node, or to an owner started by a library caller.
#[must_use]
pub fn client() -> Option<work_client::WorkspaceClient> {
    if let Some(client) = local_node::client() {
        return Some(client.into());
    }
    work_node_host::client().map(|owner| {
        work_client::WorkspaceClient::Local(std::sync::Arc::new(
            work_client::LocalWorkspace::from_node_owner(owner),
        ))
    })
}

/// Shared preference file owned by the desktop, including download settings.
#[must_use]
pub fn desktop_settings_path() -> Option<std::path::PathBuf> {
    work_client::native_config_directory().map(|root| root.join("gpui-settings.json"))
}
