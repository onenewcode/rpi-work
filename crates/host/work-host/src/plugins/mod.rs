//! Device-wide `RpiWork` plugin registrations and legacy manifests.
#![allow(clippy::missing_errors_doc)]

use std::{
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
};

pub mod catalog;
mod legacy;
mod preferences;
mod store;

pub use legacy::{LegacyCatalog, Plugin, Prompt};
pub use preferences::Preferences;
pub use store::{ExportError, InspectorAdmission, Record, Store};

fn settings_directory() -> Result<PathBuf, String> {
    work_client::native_config_directory().ok_or_else(|| "Plugin settings path unavailable".into())
}

fn open_lock(path: &Path) -> Result<File, String> {
    fs::create_dir_all(path.parent().ok_or("Plugin settings parent unavailable")?)
        .map_err(|error| error.to_string())?;
    File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(|error| error.to_string())
}

fn write_settings(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path.parent().ok_or("Plugin settings parent unavailable")?;
    let mut stage = tempfile::NamedTempFile::new_in(parent).map_err(|error| error.to_string())?;
    stage
        .write_all(bytes)
        .and_then(|()| stage.flush())
        .and_then(|()| stage.as_file().sync_all())
        .map_err(|error| error.to_string())?;
    stage.persist(path).map_err(|error| error.to_string())?;
    Ok(())
}

#[must_use]
pub fn legacy_catalog() -> LegacyCatalog {
    settings_directory()
        .as_deref()
        .map_or_else(|_| LegacyCatalog::default(), legacy_catalog_at)
}

fn legacy_catalog_at(directory: &Path) -> LegacyCatalog {
    LegacyCatalog::load(&directory.join("gpui-plugins"))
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
