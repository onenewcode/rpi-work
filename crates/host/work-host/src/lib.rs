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
    work_client::native_config_directory().map(|root| resolve_desktop_settings(&root))
}

fn resolve_desktop_settings(root: &std::path::Path) -> std::path::PathBuf {
    use std::io::{Read, Write};

    let current = root.join("settings.json");
    if !matches!(current.symlink_metadata(), Err(error) if error.kind() == std::io::ErrorKind::NotFound)
    {
        return current;
    }
    let legacy = root.join("gpui-settings.json");
    if !legacy.is_file() {
        return current;
    }
    let migrate = || -> std::io::Result<()> {
        const MAX_BYTES: u64 = 1024 * 1024;
        let mut bytes = Vec::new();
        std::fs::File::open(&legacy)?
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        let mut staged = tempfile::NamedTempFile::new_in(root)?;
        staged.write_all(&bytes)?;
        staged.as_file().sync_all()?;
        staged
            .persist_noclobber(&current)
            .map_err(|error| error.error)?;
        Ok(())
    };
    if migrate().is_ok() || current.exists() {
        current
    } else {
        legacy
    }
}

#[cfg(test)]
mod settings_path_tests {
    use super::*;

    #[test]
    fn desktop_settings_copy_legacy_bytes_without_overwriting_current_settings() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("settings.json");
        let legacy = root.path().join("gpui-settings.json");
        let original = br#"{"locale":"en-US","unknown":true}"#;
        assert_eq!(resolve_desktop_settings(root.path()), current);
        std::fs::write(&legacy, original).unwrap();
        assert_eq!(resolve_desktop_settings(root.path()), current);
        assert_eq!(std::fs::read(&current).unwrap(), original);
        std::fs::write(&current, b"{}").unwrap();
        assert_eq!(resolve_desktop_settings(root.path()), current);
        assert_eq!(std::fs::read(&current).unwrap(), b"{}");
        assert_eq!(std::fs::read(&legacy).unwrap(), original);
    }
}
