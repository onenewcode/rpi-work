//! Native launcher for sessions owned by the supervised desktop node.
use std::{
    ffi::{OsStr, OsString},
    path::PathBuf,
    process::Command,
};
use work_host::{DESKTOP_AGENT_LIBRARY_ENV, LaunchOverrides};

pub(crate) const EXTENSION: &[u8] = include_bytes!(env!("RPI_WORK_DESKTOP_AGENT"));

pub(crate) fn node_options() -> std::io::Result<LaunchOverrides> {
    let runtime_launcher = std::env::var_os(DESKTOP_AGENT_LIBRARY_ENV)
        .map(|_| std::env::current_exe())
        .transpose()?;
    Ok(LaunchOverrides {
        runtime_launcher,
        ..LaunchOverrides::default()
    })
}

fn legacy_rpc(args: &[OsString]) -> bool {
    let rpc = args
        .windows(2)
        .any(|pair| pair[0] == "--mode" && pair[1] == "rpc");
    // Native exact selections describe the full resource set. The native CLI
    // rejects an explicit extension flag alongside a configuration or transition.
    rpc && !args
        .iter()
        .any(|arg| arg == "--resource-config" || arg == "--resource-transition")
}

pub(crate) fn forward(extension: &OsStr) -> Result<i32, String> {
    let runtime = std::env::var_os("RPI_WORK_RPI_BIN")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or("Missing native runtime for the desktop session launcher")?;
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let runtime = work_host::setup::session_runtime_path(runtime, std::path::Path::new(extension));
    if args
        .windows(2)
        .any(|pair| pair[0] == "--mode" && pair[1] == "rpc")
    {
        crate::host_mode::launch(&runtime, &args, std::path::Path::new(extension))?;
    }
    let mut command = Command::new(&runtime);
    command.args(&args).env_remove(DESKTOP_AGENT_LIBRARY_ENV);
    if legacy_rpc(&args) {
        command.arg("--extension").arg(extension);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        Err(command.exec().to_string())
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        // The extcore job owns both this launcher and its native child.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
        command
            .status()
            .map(|status| status.code().unwrap_or(1))
            .map_err(|error| error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_the_extension_only_to_legacy_rpc_processes() {
        for (args, expected) in [
            (&["--mode", "rpc", "--session-id", "existing"][..], true),
            (&["--mode", "rpc", "--fork", "previous"][..], true),
            (
                &["--mode", "rpc", "--resource-config", "exact.json"][..],
                false,
            ),
            (
                &["--mode", "rpc", "--resource-transition", "next.json"][..],
                false,
            ),
            (&["extension", "list"][..], false),
        ] {
            assert_eq!(
                legacy_rpc(&args.iter().map(OsString::from).collect::<Vec<_>>()),
                expected,
                "{args:?}"
            );
        }
    }
}
