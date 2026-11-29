//! Git process environment, output limits, and diagnostics.

use std::{
    io,
    path::Path,
    process::{ExitStatus, Stdio},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
};

use super::{WorkspaceError, git_error};

pub(super) const GIT_TIMEOUT: Duration = Duration::from_secs(15);
pub(super) const OUTPUT_LIMIT: usize = 1024 * 1024;
pub(super) const DIAGNOSTIC_LIMIT: usize = 16 * 1024;

pub(super) fn git_command(root: &Path) -> Command {
    let mut command = rpi_extcore::process::background_command("git");
    command
        .current_dir(root)
        .args([
            "--no-pager",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.splitIndex=false",
            "-c",
            "core.sharedIndexExpire=never",
            "-c",
            "gc.auto=0",
            "-c",
            "maintenance.auto=false",
        ])
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env_remove("GIT_CONFIG")
        .env_remove("GIT_CONFIG_COUNT")
        .env_remove("GIT_CONFIG_PARAMETERS")
        .env_remove("GIT_DIR")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_IMPLICIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
        .env_remove("GIT_GRAFT_FILE")
        .env_remove("GIT_PREFIX")
        .env_remove("GIT_SHALLOW_FILE")
        .env_remove("GIT_NAMESPACE")
        .env_remove("GIT_QUARANTINE_PATH")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command
}

pub(super) async fn git(root: &Path, arguments: &[&str]) -> Result<Vec<u8>, WorkspaceError> {
    checked(
        arguments[0],
        run(git_command(root).args(arguments), GIT_TIMEOUT, OUTPUT_LIMIT).await?,
    )
}

pub(super) struct GitOutput {
    pub(super) status: ExitStatus,
    pub(super) stdout: Vec<u8>,
    stderr: Vec<u8>,
}

pub(super) async fn run(
    command: &mut Command,
    timeout: Duration,
    output_limit: usize,
) -> Result<GitOutput, WorkspaceError> {
    let mut child = command
        .spawn()
        .map_err(|error| git_error(format!("Could not launch Git: {error}")))?;
    let stdout = child.stdout.take().expect("piped Git stdout");
    let stderr = child.stderr.take().expect("piped Git stderr");
    let (status, stdout, stderr) = tokio::time::timeout(timeout, async {
        tokio::try_join!(
            child.wait(),
            read_bounded(stdout, output_limit),
            read_bounded(stderr, DIAGNOSTIC_LIMIT)
        )
    })
    .await
    .map_err(|_| git_error("Git operation timed out"))?
    .map_err(|error| git_error(format!("Could not read Git output: {error}")))?;
    Ok(GitOutput {
        status,
        stdout,
        stderr,
    })
}

pub(super) async fn read_bounded(
    pipe: impl AsyncRead + Unpin,
    limit: usize,
) -> io::Result<Vec<u8>> {
    let mut output = Vec::new();
    pipe.take((limit + 1) as u64)
        .read_to_end(&mut output)
        .await?;
    if output.len() > limit {
        return Err(io::Error::other(format!("output exceeded {limit} bytes")));
    }
    Ok(output)
}

pub(super) fn checked(operation: &str, output: GitOutput) -> Result<Vec<u8>, WorkspaceError> {
    if output.status.success() {
        return Ok(output.stdout);
    }
    let detail = text_line(&output.stderr);
    if detail.is_empty() {
        Err(git_error(format!(
            "Git {operation} failed ({})",
            output.status
        )))
    } else {
        Err(git_error(format!("Git {operation} failed: {detail}")))
    }
}

pub(super) fn optional_text(
    operation: &str,
    output: GitOutput,
) -> Result<Option<String>, WorkspaceError> {
    if output.status.code() == Some(1) && output.stderr.is_empty() {
        Ok(None)
    } else {
        checked(operation, output).map(|bytes| Some(text_line(&bytes)))
    }
}

pub(super) fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

pub(super) fn text_line(bytes: &[u8]) -> String {
    text(bytes).trim_end_matches(['\n', '\r']).to_owned()
}

pub(super) fn lines(bytes: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(bytes)
        .lines()
        .map(str::to_owned)
        .collect()
}
