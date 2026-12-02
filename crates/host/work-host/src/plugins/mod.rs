//! Device-wide `RpiWork` plugin registrations and legacy manifests.
#![allow(clippy::missing_errors_doc)]

use std::path::PathBuf;

mod legacy;
mod store;

pub use legacy::{LegacyCatalog, Plugin, Prompt};
pub use store::{Record, Store};

fn settings_path(name: &str) -> Result<PathBuf, String> {
    work_client::native_config_directory()
        .map(|directory| directory.join(name))
        .ok_or_else(|| "Plugin settings path unavailable".into())
}

#[must_use]
pub fn legacy_catalog() -> LegacyCatalog {
    settings_path("gpui-plugins")
        .as_deref()
        .map_or_else(|_| LegacyCatalog::default(), LegacyCatalog::load)
}

#[must_use]
pub fn is_builtin(token: &str) -> bool {
    matches!(token, "/new" | "/status" | "/review" | "/compact")
}

/// Open the same local owner used by Work, without sharing or a network listener.
/// Its data lock prevents changes from a second owner while Work is open.
pub fn start_resource_owner() -> Result<crate::LocalGuard, String> {
    let runtime = crate::setup::runtime_executable()?;
    work_node_host::try_start_private(crate::LaunchOverrides {
        rpi_bin: Some(runtime),
        ..Default::default()
    })
    .map_err(|error| {
        if error.kind == crate::StartupFailureKind::DataLocked {
            "The local Work node is running. Close the local desktop or headless node and retry."
                .into()
        } else {
            error.message
        }
    })
}
