//! Desktop supervision of an explicitly loaded native Work node extension.
use rpi_node_core::{MAX_READY_BYTES, NodeReady, NodeTransportKind};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Mutex, mpsc},
    time::{Duration, Instant},
};
use work_client::WorkClient;
use work_node_host::{WORK_NODE_EXTENSION, WORK_NODE_OPERATIONS, WORK_NODE_PROTOCOL};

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
    pub async fn start(runtime: PathBuf, bundled: Option<&'static [u8]>) -> Result<Self, String> {
        let executable = runtime.clone();
        let (process, ready, capability) = tokio::task::spawn_blocking(move || {
            let library = Library::resolve(bundled)?;
            Process::start(&executable, library)
        })
        .await
        .map_err(|_| "无法启动本机节点扩展")??;
        let address = control_address(&ready)?;
        let connect = || {
            WorkClient::local_control(address, &capability)
                .map_err(|_| "本机节点发布了无效的私有入口")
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

struct Library {
    path: PathBuf,
    _staging: Option<tempfile::TempDir>,
}

impl Library {
    fn resolve(bundled: Option<&[u8]>) -> Result<Self, String> {
        let filename = format!(
            "{}work_node_host{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_SUFFIX
        );
        let explicit = std::env::var_os("RPI_WORK_NODE_EXTENSION").map(PathBuf::from);
        if let Some(path) = explicit {
            let path = path
                .canonicalize()
                .ok()
                .filter(|path| path.is_file())
                .ok_or("RPI_WORK_NODE_EXTENSION 指向的节点扩展不可用")?;
            return Ok(Self {
                path,
                _staging: None,
            });
        }
        if let Some(bytes) = bundled {
            let staging = tempfile::Builder::new()
                .prefix("rpi-work-node-")
                .tempdir()
                .map_err(|_| "无法创建本机节点扩展目录")?;
            let path = staging.path().join(&filename);
            std::fs::write(&path, bytes).map_err(|_| "无法准备内置本机节点扩展")?;
            return Ok(Self {
                path,
                _staging: Some(staging),
            });
        }
        let adjacent = std::env::current_exe()
            .ok()
            .and_then(|path| path.parent().map(|parent| parent.join(&filename)));
        let installed = std::env::var_os("RPI_CODING_AGENT_DIR")
            .map(PathBuf::from)
            .or_else(|| std::env::home_dir().map(|home| home.join(".rpi/agent")))
            .map(|dir| dir.join("extensions").join(&filename));
        [adjacent, installed]
            .into_iter()
            .flatten()
            .find(|path| path.is_file())
            .map(|path| Self {
                path,
                _staging: None,
            })
            .ok_or_else(|| {
                "未找到 Work 节点扩展。请使用附带扩展的桌面包，或设置 RPI_WORK_NODE_EXTENSION。"
                    .into()
            })
    }
}

struct Process {
    child: Option<Child>,
    tree: Option<process_tree::Tree>,
    _library: Library,
}

impl Process {
    fn start(runtime: &Path, library: Library) -> Result<(Self, NodeReady, String), String> {
        let capability = work_http_runtime::random_secret()?;
        let mut command = Command::new(runtime);
        command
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
            .arg(&library.path)
            .arg("--work-node")
            .env("RPI_WORK_RPI_BIN", runtime)
            // Desktop checks the managed runtime version independently of rpi startup.
            .env("RPI_DISABLE_UPDATE_CHECK", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Ok(desktop) = std::env::current_exe() {
            command.env("RPI_WORK_DESKTOP_EXECUTABLE", desktop);
        }
        process_tree::configure(&mut command);
        let mut child = command.spawn().map_err(|_| "无法启动 rpi 本机节点扩展")?;
        let tree = match process_tree::Tree::attach(&child) {
            Ok(tree) => tree,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        };
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let mut process = Self {
            child: Some(child),
            tree: Some(tree),
            _library: library,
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
        let (send, receive) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("work-node-ready".into())
            .spawn(move || {
                let result = read_frame(&mut stdout, |line| rpi_node::decode_ready_line(line).ok());
                let _ = send.send(result);
                let _ = io::copy(&mut stdout, &mut io::sink());
            })
            .map_err(|_| "无法等待本机节点就绪")?;
        let stdin = process
            .child
            .as_mut()
            .and_then(|child| child.stdin.as_mut())
            .ok_or("本机节点缺少控制管道")?;
        writeln!(stdin, "{capability}").map_err(|_| "无法初始化本机节点私有通道")?;
        if let Ok(Ok(ready)) = receive.recv_timeout(Duration::from_secs(45)) {
            return Ok((process, ready, capability));
        }
        let _ = process.stop();
        Err(diagnostics
            .recv_timeout(Duration::from_millis(100))
            .unwrap_or_else(|_| {
                "本机 Work 节点扩展未就绪。请确认所选 rpi 支持原生节点扩展。".into()
            }))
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

fn control_address(ready: &NodeReady) -> Result<&str, String> {
    if ready.extension.extension_id != WORK_NODE_EXTENSION
        || !WORK_NODE_OPERATIONS.iter().all(|operation| {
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
    let mut bindings = ready.bindings.iter().filter(|binding| {
        binding.protocol.as_str() == WORK_NODE_PROTOCOL && binding.version == "1"
    });
    let address = bindings
        .clone()
        .find(|binding| {
            binding.transport.kind == NodeTransportKind::Http
                && binding.transport.path.as_deref() == Some("/api/v1")
        })
        .and_then(|binding| binding.transport.origin.as_deref())
        .ok_or("本机节点缺少 Work 私有入口")?;
    if !bindings.any(|binding| {
        binding.transport.kind == NodeTransportKind::WebSocket
            && binding.transport.origin.as_deref() == Some(address)
            && binding.transport.path.as_deref() == Some("/api/v1/realtime")
    }) {
        return Err("本机节点缺少 Work 实时连接入口".into());
    }
    Ok(address)
}
