//! Desktop supervision of the installed rpi-node and its private Work service.
use rpi_node_core::{MAX_READY_BYTES, NodeReady, NodeTransportKind};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Mutex, mpsc},
    time::{Duration, Instant},
};
use work_client::WorkClient;
use work_node_host::{
    LOCAL_CONTROL_ENDPOINT_ENV, LOCAL_CONTROL_IPC, LOCAL_CONTROL_ORIGIN, WORK_NODE_EXTENSION,
    WORK_NODE_OPERATIONS, WORK_NODE_PROTOCOL,
};

mod process_tree;

static ACTIVE: Mutex<Option<(PathBuf, WorkClient)>> = Mutex::new(None);

pub(crate) fn client() -> Option<WorkClient> {
    ACTIVE
        .lock()
        .ok()?
        .as_ref()
        .map(|(_, client)| client.clone())
}

pub(crate) fn runtime_executable() -> Option<PathBuf> {
    ACTIVE.lock().ok()?.as_ref().map(|(path, _)| path.clone())
}

pub(crate) struct LocalNode {
    process: Process,
}

impl LocalNode {
    pub async fn start(
        runtime: PathBuf,
        collaboration: bool,
        extension: &'static [u8],
    ) -> Result<Self, StartError> {
        let library = if collaboration {
            Some(installed_library()?)
        } else {
            None
        };
        let executable = runtime.clone();
        let (process, ready, capability) = tokio::task::spawn_blocking(move || {
            Process::start(&executable, library.as_deref(), extension)
        })
        .await
        .map_err(|_| "无法启动本机节点")??;
        validate_control_binding(&ready, collaboration)?;
        let connect = || {
            WorkClient::local_control_ipc(&process.endpoint, &capability)
                .map_err(|_| "本机节点私有 IPC 入口无效")
        };
        let probe = connect()?;
        tokio::time::timeout(Duration::from_secs(5), async {
            let auth = probe.auth().await.map_err(|_| "无法验证本机节点认证")?;
            let id = probe
                .node_identity()
                .await
                .map_err(|_| "无法读取本机节点身份")?;
            if !auth.authenticated || id != ready.node_id {
                return Err("本机节点身份或认证不匹配");
            }
            Ok(())
        })
        .await
        .map_err(|_| "验证本机节点超时")??;
        // The setup runtime exits after startup. The workbench opens its own pool.
        let client = connect()?;
        let mut active = ACTIVE.lock().map_err(|_| "本机节点状态不可用")?;
        if active.is_some() {
            return Err("本机节点已启动".into());
        }
        *active = Some((runtime, client));
        Ok(Self { process })
    }

    pub(crate) fn session_launcher_dir(&self) -> &Path {
        self.process.desktop_agent.path()
    }

    pub fn has_exited(&mut self) -> bool {
        self.process
            .child
            .as_mut()
            .is_some_and(|child| child.try_wait().is_ok_and(|status| status.is_some()))
    }

    pub fn shutdown(mut self) {
        if let Err(error) = self.process.stop() {
            eprintln!("{error}");
        }
    }
}

impl Drop for LocalNode {
    fn drop(&mut self) {
        if let Ok(mut active) = ACTIVE.lock() {
            *active = None;
        }
    }
}

#[derive(Debug)]
pub(crate) enum StartError {
    Missing,
    Incompatible,
    Startup(String),
}

impl From<&str> for StartError {
    fn from(message: &str) -> Self {
        Self::Startup(message.into())
    }
}

impl From<String> for StartError {
    fn from(message: String) -> Self {
        Self::Startup(message)
    }
}

pub(crate) fn installed_library() -> Result<PathBuf, StartError> {
    let agent = match std::env::var_os("RPI_CODING_AGENT_DIR") {
        Some(path) => {
            let path = PathBuf::from(path);
            if !path.is_absolute() {
                return Err("RPI_CODING_AGENT_DIR 必须是绝对路径".into());
            }
            path
        }
        None => std::env::home_dir()
            .ok_or("无法定位 rpi 的用户目录")?
            .join(".rpi/agent"),
    };
    installed_library_at(&agent)
}

#[derive(serde::Deserialize)]
struct InstalledPackage {
    name: String,
    #[serde(default)]
    artifacts: Vec<String>,
}

fn installed_library_at(agent: &Path) -> Result<PathBuf, StartError> {
    let stem = format!("{}rpi_node", std::env::consts::DLL_PREFIX);
    let suffix = std::env::consts::DLL_SUFFIX;
    let legacy = format!("{stem}{suffix}");
    let registry = match std::fs::read(agent.join("native-packages.json")) {
        Ok(bytes) => serde_json::from_slice::<Vec<InstalledPackage>>(&bytes)
            .map_err(|error| format!("无法解析 rpi 扩展安装记录：{error}"))?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(format!("无法读取 rpi 扩展安装记录：{error}").into()),
    };
    let mut packages = registry.iter().filter(|package| package.name == "rpi-node");
    let package = packages.next();
    if packages.next().is_some() {
        return Err("rpi-node 存在多条安装记录。".into());
    }
    let artifact = match package.map(|package| package.artifacts.as_slice()) {
        None | Some([]) => legacy.as_str(),
        Some([name])
            if name == &legacy
                || name
                    .strip_prefix(&format!("{stem}-v"))
                    .is_some_and(|versioned| {
                        versioned.strip_suffix(suffix).is_some_and(|part| {
                            !part.is_empty()
                                && part.bytes().all(|byte| {
                                    byte.is_ascii_alphanumeric() || b"._-".contains(&byte)
                                })
                        })
                    }) =>
        {
            name
        }
        _ => return Err("rpi-node 安装记录中的库文件名无效。".into()),
    };
    let path = agent.join("extensions").join(artifact);
    match path.metadata() {
        Ok(metadata) if metadata.is_file() => Ok(path),
        Ok(_) => Err(StartError::Incompatible),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Err(StartError::Missing),
        Err(error) => Err(format!("无法读取已安装的 rpi-node：{error}").into()),
    }
}

pub(crate) fn extension_command(runtime: &Path, library: &Path) -> Result<Command, String> {
    // Finder can launch the desktop from `/`, where rpi cannot create its resource lease.
    let directory = work_update::native::rpi_runtime::install_dir()?;
    std::fs::create_dir_all(&directory)
        .map_err(|error| format!("无法准备节点扩展工作目录：{error}"))?;
    let mut command = Command::new(runtime);
    command
        .current_dir(directory)
        .args([
            "--local-only",
            "--no-session",
            "--no-skills",
            "--no-prompt-templates",
            "--no-context-files",
            // Older rpi hosts resolve a model before dispatching a stdio extension.
            // These CLI arguments apply only to the supervisor process. Work agent
            // sessions load the user's actual model and credentials independently.
            "--provider",
            "openai",
            "--model",
            "gpt-6-astra",
            "--base-url",
            "http://127.0.0.1:1/v1",
            "--api-key",
            "local-work-node",
        ])
        .arg("--extension")
        .arg(library);

    Ok(command)
}

fn prepare_desktop_agent(
    directory: &Path,
    extension: &[u8],
) -> Result<(PathBuf, PathBuf), StartError> {
    #[cfg(unix)]
    let endpoint = directory.join("work.sock");
    #[cfg(windows)]
    let endpoint = PathBuf::from(format!(
        r"\\.\pipe\workrpi-{}",
        work_http_runtime::random_secret()?
    ));
    let extension_path = directory.join(format!(
        "{}work_desktop_agent{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX,
    ));
    std::fs::write(&extension_path, extension)
        .map_err(|error| format!("无法准备内置桌面扩展：{error}"))?;
    Ok((endpoint, extension_path))
}

struct Process {
    child: Option<Child>,
    tree: Option<process_tree::Tree>,
    endpoint: PathBuf,
    desktop_agent: tempfile::TempDir,
}

impl Process {
    fn start(
        runtime: &Path,
        library: Option<&Path>,
        extension: &[u8],
    ) -> Result<(Self, NodeReady, String), StartError> {
        let capability = work_http_runtime::random_secret()?;
        let desktop = std::env::current_exe().map_err(|_| "无法定位 RpiWork 程序")?;
        let desktop_agent = tempfile::Builder::new()
            .prefix("rpiw-")
            .tempdir()
            .map_err(|error| format!("无法准备内置桌面扩展：{error}"))?;
        let (endpoint, extension_path) = prepare_desktop_agent(desktop_agent.path(), extension)?;
        let mut command = if let Some(library) = library {
            let mut command = extension_command(runtime, library)?;
            command
                .arg("--node=service")
                .env("RPI_NODE_SERVICE_EXECUTABLE", desktop)
                .env(
                    "RPI_NODE_EASYTIER",
                    std::env::var_os("RPI_NODE_EASYTIER").unwrap_or_else(|| "1".into()),
                );
            command
        } else {
            let mut command = Command::new(desktop);
            command.arg(work_node_host::LOCAL_SERVICE_FLAG);
            command
        };
        if let Some(path) = crate::desktop_settings_path() {
            command.env(work_downloads::DESKTOP_SETTINGS_ENV, path);
        }
        command
            .env("RPI_WORK_RPI_BIN", runtime)
            .env(LOCAL_CONTROL_ENDPOINT_ENV, &endpoint)
            .env(crate::DESKTOP_AGENT_LIBRARY_ENV, extension_path)
            // Desktop checks the managed runtime version independently of rpi startup.
            .env("RPI_DISABLE_UPDATE_CHECK", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        process_tree::configure(&mut command);
        let mut child = command.spawn().map_err(|_| "无法启动 rpi 本机节点扩展")?;
        let tree = match process_tree::Tree::attach(&child) {
            Ok(tree) => tree,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error.into());
            }
        };
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let mut process = Self {
            child: Some(child),
            tree: Some(tree),
            endpoint,
            desktop_agent,
        };
        let mut stdout = BufReader::new(stdout.ok_or("本机节点缺少就绪管道")?);
        let mut stderr = BufReader::new(stderr.ok_or("本机节点缺少诊断管道")?);
        let (diagnostic, diagnostics) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("work-node-diagnostics".into())
            .spawn(move || {
                if let Ok(message) = read_frame(&mut stderr, |line| {
                    line.strip_prefix("[rpi-work-node] ").map(str::to_owned)
                }) {
                    let _ = diagnostic.try_send(message);
                }
                let _ = io::copy(&mut stderr, &mut io::sink());
            })
            .map_err(|_| "无法监听本机节点诊断")?;
        let supervised = library.is_some();
        let (start, started) = mpsc::sync_channel(1);
        let (send, receive) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("work-node-ready".into())
            .spawn(move || {
                if !supervised || start.send(read_frame(&mut stdout, service_frame)).is_ok() {
                    let result =
                        read_frame(&mut stdout, |line| rpi_node::decode_ready_line(line).ok());
                    let _ = send.send(result);
                }
                let _ = io::copy(&mut stdout, &mut io::sink());
            })
            .map_err(|_| "无法等待本机节点就绪")?;
        let stdin = process
            .child
            .as_mut()
            .and_then(|child| child.stdin.as_mut())
            .ok_or("本机节点缺少控制管道")?;
        writeln!(stdin, "{capability}").map_err(|_| "无法初始化本机节点私有通道")?;
        if supervised && !matches!(started.recv_timeout(Duration::from_secs(15)), Ok(Ok(()))) {
            return Err(StartError::Incompatible);
        }
        if let Ok(Ok(ready)) = receive.recv_timeout(Duration::from_secs(30)) {
            return Ok((process, ready, capability));
        }
        let _ = process.stop();
        Err(diagnostics
            .recv_timeout(Duration::from_millis(100))
            .unwrap_or_else(|_| "本机 Work 服务未能就绪。".into())
            .into())
    }

    fn stop(&mut self) -> Result<(), String> {
        let Some(mut child) = self.child.take() else {
            return Ok(());
        };
        drop(child.stdin.take());
        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    self.tree.take();
                    return if status.success() {
                        Ok(())
                    } else {
                        Err("本机节点扩展异常退出".into())
                    };
                }
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                _ => {
                    self.tree.take();
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("本机节点扩展关闭超时，已结束受管进程".into());
                }
            }
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

fn service_frame(line: &str) -> Option<()> {
    let value: serde_json::Value = serde_json::from_str(line).ok()?;
    (value["type"] == "node_service" && value["protocol"] == "rpi-node" && value["version"] == 1)
        .then_some(())
}

fn read_frame<R: BufRead, T>(
    input: &mut R,
    mut parse: impl FnMut(&str) -> Option<T>,
) -> Result<T, String> {
    let mut remaining = input.take((MAX_READY_BYTES * 2) as u64);
    let mut line = Vec::new();
    loop {
        line.clear();
        let size = remaining
            .by_ref()
            .take(MAX_READY_BYTES as u64)
            .read_until(b'\n', &mut line)
            .map_err(|_| "读取本机节点启动帧失败")?;
        if size == 0 || !line.ends_with(b"\n") {
            return Err("缺少完整的本机节点启动帧".into());
        }
        if let Ok(line) = std::str::from_utf8(&line)
            && let Some(value) = parse(line.trim_end_matches(['\r', '\n']))
        {
            return Ok(value);
        }
    }
}

fn validate_control_binding(ready: &NodeReady, collaboration: bool) -> Result<(), String> {
    if ready.extension.extension_id != WORK_NODE_EXTENSION
        || !WORK_NODE_OPERATIONS
            .iter()
            .filter(|operation| collaboration || !operation.starts_with("node.sharing."))
            .all(|operation| {
                ready.capabilities.iter().any(|capability| {
                    capability.namespace == "work"
                        && capability.operation == *operation
                        && capability.protocol.as_str() == WORK_NODE_PROTOCOL
                        && capability.version.as_deref() == Some("1")
                })
            })
    {
        return Err("所选节点扩展缺少 Work 工作区能力".into());
    }
    let bindings = ready.bindings.iter().filter(|binding| {
        binding.protocol.as_str() == WORK_NODE_PROTOCOL
            && binding.version == "1"
            && binding.descriptor.as_deref() == Some(LOCAL_CONTROL_IPC)
            && binding.transport.origin.as_deref() == Some(LOCAL_CONTROL_ORIGIN)
    });
    for (kind, path) in [
        (NodeTransportKind::Http, "/api/v1"),
        (NodeTransportKind::WebSocket, "/api/v1/realtime"),
    ] {
        if !bindings.clone().any(|binding| {
            binding.transport.kind == kind && binding.transport.path.as_deref() == Some(path)
        }) {
            return Err("本机节点缺少 Work 私有 IPC 入口".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_registered_artifact_when_a_legacy_library_also_exists() {
        let agent = tempfile::tempdir().unwrap();
        let extensions = agent.path().join("extensions");
        std::fs::create_dir(&extensions).unwrap();
        let stem = format!("{}rpi_node", std::env::consts::DLL_PREFIX);
        let suffix = std::env::consts::DLL_SUFFIX;
        let legacy = extensions.join(format!("{stem}{suffix}"));
        std::fs::write(&legacy, []).unwrap();
        assert_eq!(installed_library_at(agent.path()).unwrap(), legacy);

        let artifact = format!("{stem}-v0.1.3-1234abcd{suffix}");
        let registered = extensions.join(&artifact);
        std::fs::write(&registered, []).unwrap();
        let registry = agent.path().join("native-packages.json");
        let record = serde_json::json!([{ "name": "rpi-node", "artifacts": [artifact] }]);
        std::fs::write(&registry, record.to_string()).unwrap();
        assert_eq!(installed_library_at(agent.path()).unwrap(), registered);
        std::fs::remove_file(&registered).unwrap();
        assert!(matches!(
            installed_library_at(agent.path()),
            Err(StartError::Missing)
        ));
    }

    #[test]
    fn rejects_unsafe_registered_library_names() {
        let agent = tempfile::tempdir().unwrap();
        let suffix = std::env::consts::DLL_SUFFIX;
        let stem = format!("{}rpi_node", std::env::consts::DLL_PREFIX);
        let record = serde_json::json!([
            { "name": "rpi-node", "artifacts": [format!("{stem}-v../outside{suffix}")] }
        ]);
        std::fs::write(
            agent.path().join("native-packages.json"),
            record.to_string(),
        )
        .unwrap();
        assert!(matches!(
            installed_library_at(agent.path()),
            Err(StartError::Startup(_))
        ));
    }
}
