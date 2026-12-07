//! WorkrPi session Host preferences and native runtime queries.
use std::{
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Mutex,
    time::Duration,
};

use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt;

const POLICY_ENV: &str = "RPI_LOCAL_HOST_POLICY";
static SAVE_LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Preferences {
    pub enabled: bool,
    pub area: String,
    pub max_agents: u16,
    pub idle_timeout_seconds: u32,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            enabled: true,
            area: "WorkrPi".into(),
            max_agents: 256,
            idle_timeout_seconds: 0,
        }
    }
}

impl Preferences {
    fn validate(&self) -> bool {
        (1..=32).contains(&self.area.len())
            && self.area.as_bytes()[0].is_ascii_alphanumeric()
            && self
                .area
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            && (1..=256).contains(&self.max_agents)
    }

    fn native_area(&self) -> String {
        self.area.to_ascii_lowercase()
    }
}

fn path() -> Result<PathBuf, String> {
    work_host::desktop_settings_path()
        .map(|path| path.with_file_name("gpui-host.json"))
        .ok_or_else(|| "无法定位 WorkrPi 设置目录".into())
}

fn read(path: &Path) -> Result<Preferences, String> {
    let invalid = || "无法读取 WorkrPi Host 设置".to_owned();
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = match options.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Preferences::default()),
        Err(_) => return Err(invalid()),
    };
    let metadata = file.metadata().map_err(|_| invalid())?;
    if !metadata.is_file() || metadata.len() > 4096 {
        return Err(invalid());
    }
    let prefs: Preferences = serde_json::from_reader(file.take(4096)).map_err(|_| invalid())?;
    if !prefs.validate() {
        return Err(invalid());
    }
    Ok(prefs)
}

pub(super) fn read_preferences() -> Result<Preferences, String> {
    read(&path()?)
}

pub(super) fn save_preferences(expected: &Preferences, prefs: &Preferences) -> Result<(), String> {
    if !prefs.validate() {
        return Err("域名称须为 1–32 个字母、数字、连字符或下划线，且以字母或数字开头。最大数量须为 1–256。".into());
    }
    let path = path()?;
    let _guard = SAVE_LOCK.lock().map_err(|_| "Host 设置暂不可用")?;
    if &read(&path)? != expected {
        return Err("Host 设置已在其他窗口修改。请刷新后重试。".into());
    }
    let parent = path.parent().ok_or("无法定位 WorkrPi 设置目录")?;
    let failed = |_| "无法保存 WorkrPi Host 设置";
    std::fs::create_dir_all(parent).map_err(failed)?;
    let mut file = tempfile::NamedTempFile::new_in(parent).map_err(failed)?;
    let bytes = serde_json::to_vec_pretty(prefs).map_err(|_| "无法编码 WorkrPi Host 设置")?;
    file.write_all(&bytes).map_err(failed)?;
    file.as_file().sync_all().map_err(failed)?;
    file.persist(path)
        .map_err(|_| "无法更新 WorkrPi Host 设置")?;
    Ok(())
}

fn query(runtime: &Path, args: &[&str], policy: Option<&Path>) -> Option<Vec<u8>> {
    let executor = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()?;
    executor.block_on(async {
        let mut command = rpi_extcore::process::background_command(runtime);
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        if let Some(policy) = policy {
            command.env(POLICY_ENV, policy);
        }
        let mut child = command.spawn().ok()?;
        tokio::time::timeout(Duration::from_secs(5), async {
            let mut bytes = Vec::new();
            child
                .stdout
                .take()?
                .take(64 * 1024)
                .read_to_end(&mut bytes)
                .await
                .ok()?;
            child.wait().await.ok()?.success().then_some(bytes)
        })
        .await
        .ok()?
    })
}

pub(super) fn supported(runtime: &Path) -> bool {
    cfg!(unix)
        && query(runtime, &["--help"], None).is_some_and(|bytes| {
            String::from_utf8_lossy(&bytes)
                .lines()
                .any(|line| line.trim_start().starts_with(POLICY_ENV))
        })
}

pub(super) fn current_sessions(runtime: &Path, prefs: &Preferences) -> Option<u16> {
    let bytes = query(
        runtime,
        &["__rpi_local_host_status", &prefs.native_area()],
        Some(&path().ok()?),
    )?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    u16::try_from(value["current"].as_u64()?).ok()
}

pub(crate) fn configure_launch(command: &mut Command, runtime: &Path) -> Result<(), String> {
    command.env_remove(POLICY_ENV);
    if !supported(runtime) {
        return Ok(());
    }
    let policy = path()?;
    let prefs = read(&policy)?;
    if prefs.enabled {
        command
            .arg(format!("--host={}", prefs.native_area()))
            .env(POLICY_ENV, policy);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_defaults_and_validation() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("host.json");
        let defaults = read(&path).unwrap();
        assert!(defaults.enabled);
        assert_eq!(defaults.native_area(), "workrpi");
        assert_eq!(defaults.max_agents, 256);
        assert_eq!(defaults.idle_timeout_seconds, 0);
        std::fs::write(
            &path,
            r#"{"enabled":false,"area":"My-Team","maxAgents":1,"idleTimeoutSeconds":90}"#,
        )
        .unwrap();
        let prefs = read(&path).unwrap();
        assert!(!prefs.enabled);
        assert_eq!(prefs.native_area(), "my-team");
        assert_eq!(prefs.idle_timeout_seconds, 90);
        for invalid in [
            r#"{"maxAgents":257}"#,
            r#"{"area":"../work"}"#,
            r#"{"area":""}"#,
        ] {
            std::fs::write(&path, invalid).unwrap();
            assert!(read(&path).is_err());
        }
    }
}
