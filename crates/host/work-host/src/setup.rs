//! Desktop runtime preparation, owned by the launch stack through final shutdown.
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    thread::JoinHandle,
    time::Duration,
};

use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    process::Command,
    sync::watch,
};
use work_downloads::NetworkSettings;
use work_update::native::rpi_runtime::{self, RuntimeInstallProgress};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Checking,
    NeedsRuntime,
    Resolving,
    Downloading,
    Verifying,
    Installing,
    Starting,
    Ready,
    Failed,
    Cancelled,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub phase: Phase,
    pub message: String,
    pub path: Option<PathBuf>,
    pub version: Option<String>,
    pub received: u64,
    pub total: u64,
    pub installed: bool,
    pub can_install: bool,
    pub collaboration: bool,
    pub collaboration_error: Option<String>,
}

impl Status {
    #[must_use]
    pub fn busy(&self) -> bool {
        !matches!(
            self.phase,
            Phase::NeedsRuntime | Phase::Ready | Phase::Failed | Phase::Cancelled
        )
    }

    #[must_use]
    pub fn can_cancel(&self) -> bool {
        self.busy() && self.phase != Phase::Starting
    }
}

#[derive(Clone, Debug)]
pub enum Selection {
    Automatic,
    AutomaticInstall,
    Managed,
    File(PathBuf),
    Reconnect(PathBuf),
}

enum Owner {
    Embedded(crate::LocalGuard),
    Extension(crate::local_node::LocalNode),
}

impl Owner {
    fn shutdown(self) {
        match self {
            Self::Embedded(guard) => guard.shutdown(),
            Self::Extension(guard) => guard.shutdown(),
        }
    }
}

enum NodeSource {
    Embedded,
    Desktop(&'static [u8]),
}

impl NodeSource {
    async fn start(&self, runtime: PathBuf) -> Result<(Owner, bool, Option<String>), Failure> {
        use crate::local_node::LocalNode;
        match self {
            Self::Embedded => crate::try_start_with(crate::LaunchOverrides {
                rpi_bin: Some(runtime),
                ..Default::default()
            })
            .map(|guard| (Owner::Embedded(guard), false, None))
            .map_err(Failure::from_startup),
            Self::Desktop(extension) => {
                let mut error = None;
                if collaboration_requested() {
                    match LocalNode::start(runtime.clone(), true, extension).await {
                        Ok(guard) => return Ok((Owner::Extension(guard), true, None)),
                        Err(reason) => error = Some(node_error(reason)),
                    }
                }
                LocalNode::start(runtime, false, extension)
                    .await
                    .map(|guard| (Owner::Extension(guard), false, error))
                    .map_err(|error| Failure::startup(node_error(error)))
            }
        }
    }
}

fn node_error(error: crate::local_node::StartError) -> String {
    use crate::local_node::StartError;
    match error {
        StartError::Missing => "尚未安装 rpi-node。本机协同需要该扩展。".into(),
        StartError::Incompatible => "当前 rpi-node 不支持托管 Work 服务，需要兼容版本。".into(),
        StartError::Startup(message) => message,
    }
}

#[derive(Default)]
struct Control {
    worker: Option<JoinHandle<()>>,
    cancel: Option<watch::Sender<bool>>,
    guard: Option<Owner>,
    closed: bool,
}

pub struct DesktopSetup {
    status: watch::Sender<Status>,
    control: Mutex<Control>,
    node: NodeSource,
}

#[derive(Debug)]
struct Failure {
    message: String,
    can_install: bool,
    phase: Phase,
}

impl Failure {
    fn runtime(message: String) -> Self {
        Self {
            message,
            can_install: true,
            phase: Phase::Failed,
        }
    }

    fn startup(message: String) -> Self {
        Self {
            message,
            can_install: false,
            phase: Phase::Failed,
        }
    }

    fn from_startup(error: crate::StartupFailure) -> Self {
        Self {
            message: error.message,
            can_install: error.can_install,
            phase: Phase::Failed,
        }
    }

    fn missing_runtime() -> Self {
        Self {
            message: "没有找到 rpi。请选择下载并安装，或指定已有的 rpi 路径。".into(),
            can_install: true,
            phase: Phase::NeedsRuntime,
        }
    }

    fn cancelled() -> Self {
        Self {
            message: "已取消准备运行环境。可以重新下载，或指定已有的 rpi 路径。".into(),
            can_install: true,
            phase: Phase::Cancelled,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Preference {
    path: PathBuf,
    // An explicit user choice may replace this particular invalid environment
    // override. A later changed environment override takes precedence again.
    replaced_override: Option<PathBuf>,
    // The private launcher directory identifies the live owner. A fresh owner
    // starts from `path` and ignores overrides belonging to a previous launch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    session_update: Option<SessionUpdate>,
}

#[derive(Serialize, Deserialize)]
struct SessionUpdate {
    launcher_dir: PathBuf,
    path: PathBuf,
}

impl DesktopSetup {
    #[must_use]
    pub fn new() -> Arc<Self> {
        Self::with_source(NodeSource::Embedded)
    }

    #[must_use]
    pub fn for_desktop(extension: &'static [u8]) -> Arc<Self> {
        Self::with_source(NodeSource::Desktop(extension))
    }

    fn with_source(node: NodeSource) -> Arc<Self> {
        Arc::new(Self {
            status: watch::channel(Status {
                message: "正在检查 rpi 运行环境…".into(),
                ..Status::default()
            })
            .0,
            control: Mutex::new(Control::default()),
            node,
        })
    }

    pub fn snapshot(&self) -> Status {
        self.status.borrow().clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<Status> {
        self.status.subscribe()
    }

    pub fn begin(self: &Arc<Self>, selection: Selection) {
        let mut control = self
            .control
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if control.closed || control.cancel.is_some() || control.guard.is_some() {
            return;
        }
        let (cancel, receiver) = watch::channel(false);
        control.cancel = Some(cancel);
        let mut status = if matches!(selection, Selection::Reconnect(_)) {
            self.snapshot()
        } else {
            Status::default()
        };
        status.phase = Phase::Checking;
        status.message = "正在检查 rpi 运行环境…".into();
        self.status.send_replace(status);
        let setup = Arc::clone(self);
        control.worker =
            Some(std::thread::spawn(
                move || match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime.block_on(setup.run(selection, receiver)),
                    Err(error) => {
                        setup.finish_failure(Failure::startup(format!(
                            "无法创建运行环境准备任务：{error}"
                        )));
                    }
                },
            ));
    }

    async fn run(&self, selection: Selection, mut cancel: watch::Receiver<bool>) {
        let ((guard, collaboration, collaboration_error), installed) =
            match self.prepare(selection, cancel.clone()).await {
                Ok(ready) => ready,
                Err(error) => {
                    self.finish_failure(error);
                    return;
                }
            };
        let supervised = matches!(guard, Owner::Extension(_));
        {
            let mut control = self
                .control
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if control.closed {
                drop(control);
                guard.shutdown();
                return;
            }
            control.guard = Some(guard);
            if !supervised {
                control.cancel = None;
            }
            let mut status = self.snapshot();
            status.phase = Phase::Ready;
            status.installed = installed;
            status.collaboration = collaboration;
            status.collaboration_error = collaboration_error;
            status.message = if installed {
                "安装成功，本机工作区已就绪。".into()
            } else {
                "本机工作区已就绪".into()
            };
            self.status.send_replace(status);
        }
        if !supervised {
            return;
        }
        loop {
            tokio::select! {
                biased;
                _ = cancel.changed() => return,
                () = tokio::time::sleep(Duration::from_millis(400)) => {}
            }
            let exited = {
                let mut control = self
                    .control
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(Owner::Extension(guard)) = &mut control.guard
                    && guard.has_exited()
                {
                    control.guard.take()
                } else {
                    None
                }
            };
            if let Some(guard) = exited {
                guard.shutdown();
                self.finish_failure(Failure::startup("本机 Work 节点已退出。".into()));
                return;
            }
        }
    }

    fn finish_failure(&self, error: Failure) {
        let mut control = self
            .control
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        control.cancel = None;
        if !control.closed {
            let mut status = self.snapshot();
            status.phase = error.phase;
            status.message = error.message;
            status.can_install = error.can_install;
            self.status.send_replace(status);
        }
    }

    pub fn cancel(&self) {
        let control = self
            .control
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.snapshot().can_cancel()
            && let Some(cancel) = &control.cancel
        {
            cancel.send_replace(true);
        }
    }

    /// The launch stack calls this before its event loop exits. A worker racing
    /// shutdown retains and shuts down its own guard instead of publishing it.
    pub fn shutdown(&self) {
        let (worker, guard) = {
            let mut control = self
                .control
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            control.closed = true;
            if let Some(cancel) = &control.cancel {
                cancel.send_replace(true);
            }
            (control.worker.take(), control.guard.take())
        };
        if let Some(worker) = worker {
            let _ = worker.join();
        }
        if let Some(guard) = guard {
            guard.shutdown();
        }
    }

    fn update(&self, phase: Phase, message: &str) {
        let mut status = self.snapshot();
        status.phase = phase;
        status.message = message.into();
        self.status.send_replace(status);
    }

    async fn prepare(
        &self,
        selection: Selection,
        mut cancel: watch::Receiver<bool>,
    ) -> Result<((Owner, bool, Option<String>), bool), Failure> {
        let mut prepared = None;
        let local = match resolve(&selection).map_err(Failure::runtime)? {
            None if matches!(
                selection,
                Selection::Automatic | Selection::AutomaticInstall
            ) =>
            {
                find_with_system_command(&mut cancel).await?
            }
            result => result,
        };
        let path = if let Some(path) = local {
            path
        } else if matches!(selection, Selection::Managed | Selection::AutomaticInstall) {
            ensure_running(&cancel)?;
            self.update(Phase::Resolving, "正在获取 rpi 安装包信息…");
            let network = match self.node {
                NodeSource::Desktop(_) => crate::desktop_settings_path()
                    .map_or_else(NetworkSettings::default, |path| {
                        NetworkSettings::read_desktop(&path)
                    }),
                NodeSource::Embedded => NetworkSettings::direct(),
            };
            let mut retry = 0u32;
            loop {
                ensure_running(&cancel)?;
                let result = tokio::select! {
                    biased;
                    _ = cancel.changed() => return Err(Failure::cancelled()),
                    result = rpi_runtime::prepare_latest(&network, |event| self.install_progress(event, retry)) => result,
                };
                match result {
                    Ok(runtime) => {
                        let path = runtime.executable().to_owned();
                        prepared = Some(runtime);
                        break path;
                    }
                    Err(error) if error.retryable && retry < 2 => {
                        retry += 1;
                        self.update(
                            Phase::Resolving,
                            &format!("网络暂时不可用，正在进行第 {retry}/2 次重试…"),
                        );
                        tokio::select! {
                            biased;
                            _ = cancel.changed() => return Err(Failure::cancelled()),
                            () = tokio::time::sleep(Duration::from_secs(u64::from(retry) * 2)) => {}
                        }
                    }
                    Err(error) => return Err(Failure::runtime(error.to_string())),
                }
            }
        } else {
            return Err(Failure::missing_runtime());
        };
        ensure_running(&cancel)?;
        let path = std::fs::canonicalize(path)
            .map_err(|error| Failure::runtime(format!("无法定位 rpi 程序：{error}")))?;
        let mut status = self.snapshot();
        status.path = prepared.is_none().then_some(path.clone());
        status.phase = Phase::Checking;
        status.message = "正在验证 rpi 版本与 RPC 能力…".into();
        self.status.send_replace(status);
        let version = probe(&path, &mut cancel).await?;
        if prepared
            .as_ref()
            .is_some_and(|runtime| runtime.release.version != version)
        {
            return Err(Failure::runtime(
                "下载程序的版本与发布信息不一致，原有版本已保留。".into(),
            ));
        }
        {
            // Serialize the final cancellation check with cancel() before activation.
            let _control = self
                .control
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            ensure_running(&cancel)?;
            self.update(Phase::Starting, "正在启动本机工作空间…");
        }
        let prepared_install = prepared.is_some();
        let path = if let Some(runtime) = prepared {
            runtime.activate().map_err(Failure::runtime)?
        } else {
            path
        };
        let mut status = self.snapshot();
        status.path = Some(path.clone());
        status.version = Some(version);
        self.status.send_replace(status);
        ensure_running(&cancel)?;
        let owner = self.node.start(path.clone()).await?;
        if prepared_install || matches!(selection, Selection::File(_)) {
            // Failure to save a preference must never discard a live owner.
            if let Err(error) = save_preference(&path) {
                eprintln!("Unable to save rpi selection: {error}");
            }
        }
        Ok((owner, prepared_install))
    }

    fn install_progress(&self, event: RuntimeInstallProgress, retry: u32) {
        let mut status = self.snapshot();
        (status.phase, status.message) = match event {
            RuntimeInstallProgress::Resolving => {
                (Phase::Resolving, "正在获取 rpi 安装包信息…".into())
            }
            RuntimeInstallProgress::Downloading { received, total } => {
                status.received = received;
                status.total = total;
                (
                    Phase::Downloading,
                    if retry == 0 {
                        "正在下载 rpi…".into()
                    } else {
                        format!("正在重新下载 rpi（第 {retry}/2 次重试）…")
                    },
                )
            }
            RuntimeInstallProgress::Verifying => (Phase::Verifying, "正在校验下载文件…".into()),
            RuntimeInstallProgress::Extracting => (Phase::Installing, "正在解压 rpi…".into()),
        };
        self.status.send_replace(status);
    }
}

fn ensure_running(cancel: &watch::Receiver<bool>) -> Result<(), Failure> {
    if *cancel.borrow() {
        Err(Failure::cancelled())
    } else {
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeExecutable {
    pub path: PathBuf,
    pub version: String,
}

/// Verify a user-selected executable and save it for the next local desktop launch.
///
/// # Errors
/// Returns an error if the file cannot be resolved, verified, or saved.
pub async fn stage_runtime_path(path: PathBuf) -> Result<RuntimeExecutable, String> {
    let path =
        std::fs::canonicalize(path).map_err(|error| format!("无法定位 rpi 程序：{error}"))?;
    let (_cancel, mut receiver) = watch::channel(false);
    let version = probe(&path, &mut receiver)
        .await
        .map_err(|error| error.message)?;
    save_preference(&path)?;
    Ok(RuntimeExecutable { path, version })
}

impl DesktopSetup {
    /// Install a verified release and select it for newly launched session hosts.
    /// The current node and already-running RPC hosts retain their executables.
    ///
    /// # Errors
    /// Download, validation or committing the new selection can fail.
    pub async fn install_runtime_update(
        &self,
        release: rpi_runtime::RuntimeRelease,
        network: &NetworkSettings,
        progress: impl FnMut(RuntimeInstallProgress),
    ) -> Result<RuntimeExecutable, String> {
        let prepared = rpi_runtime::prepare_release(release, network, progress)
            .await
            .map_err(|error| error.to_string())?;
        let (_cancel, mut receiver) = watch::channel(false);
        let version = probe(prepared.executable(), &mut receiver)
            .await
            .map_err(|error| error.message)?;
        if version != prepared.release.version {
            return Err("下载程序的版本与发布信息不一致，原有版本已保留。".into());
        }
        let control = self.control.lock().map_err(|_| "本机节点状态不可用")?;
        let Some(Owner::Extension(node)) = &control.guard else {
            return Err("请恢复本机工作区连接后重试宿主更新。".into());
        };
        let path = prepared.activate_versioned(|path| {
            write_preference(
                path,
                Some(SessionUpdate {
                    launcher_dir: node.session_launcher_dir().to_owned(),
                    path: path.to_owned(),
                }),
            )
        })?;
        // If the node later exits, its existing recovery flow starts with the updated runtime.
        self.status.send_modify(|status| {
            status.path = Some(path.clone());
            status.version = Some(version.clone());
        });
        Ok(RuntimeExecutable { path, version })
    }
}

/// Resolve the executable for a child spawned by this specific desktop node.
#[must_use]
pub fn session_runtime_path(initial: PathBuf, extension: &Path) -> PathBuf {
    read_preference()
        .and_then(|saved| saved.session_update)
        .filter(|update| {
            extension.parent() == Some(update.launcher_dir.as_path()) && update.path.is_absolute()
        })
        .map_or(initial, |update| update.path)
}

fn preference_path() -> Result<PathBuf, String> {
    Ok(rpi_runtime::install_dir()?.join("selection.json"))
}

fn read_preference() -> Option<Preference> {
    let bytes = std::fs::read(preference_path().ok()?).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn save_preference(path: &Path) -> Result<(), String> {
    write_preference(
        path,
        read_preference().and_then(|saved| saved.session_update),
    )
}

fn write_preference(path: &Path, session_update: Option<SessionUpdate>) -> Result<(), String> {
    use std::io::Write;
    let destination = preference_path()?;
    let directory = destination.parent().ok_or("无法定位运行环境配置目录")?;
    std::fs::create_dir_all(directory).map_err(|error| error.to_string())?;
    let preference = Preference {
        path: path.to_owned(),
        replaced_override: std::env::var_os("RPI_WORK_RPI_BIN").map(PathBuf::from),
        session_update,
    };
    let mut file = tempfile::NamedTempFile::new_in(directory).map_err(|error| error.to_string())?;
    file.write_all(&serde_json::to_vec(&preference).map_err(|error| error.to_string())?)
        .map_err(|error| error.to_string())?;
    file.as_file()
        .sync_all()
        .map_err(|error| error.to_string())?;
    file.persist(destination)
        .map_err(|error| error.to_string())?;
    Ok(())
}

/// Resolve the active desktop runtime or look up the configured local installation.
///
/// # Errors
/// Returns an error when the executable is missing or its path cannot be resolved.
pub fn runtime_executable() -> Result<PathBuf, String> {
    if let Some(path) = crate::local_node::runtime_executable() {
        return Ok(path);
    }
    if let Some(owner) = work_node_host::client() {
        return std::fs::canonicalize(owner.runtime_executable())
            .map_err(|_| "无法定位工作台使用的 rpi 程序。".into());
    }
    resolve(&Selection::Automatic)?
        .and_then(|path| path.canonicalize().ok())
        .ok_or_else(|| "找不到本机 rpi 程序。".into())
}

/// Return the explicitly configured path, including a path that needs repair.
#[must_use]
pub fn configured_runtime_path() -> Option<PathBuf> {
    let explicit = std::env::var_os("RPI_WORK_RPI_BIN").map(PathBuf::from);
    read_preference()
        .filter(|saved| explicit.is_none() || saved.replaced_override == explicit)
        .map(|saved| saved.path)
        .or(explicit)
}

fn resolve(selection: &Selection) -> Result<Option<PathBuf>, String> {
    let path = match selection {
        Selection::File(path) if path.is_dir() => {
            Some(path.join(if cfg!(windows) { "rpi.exe" } else { "rpi" }))
        }
        Selection::File(path) | Selection::Reconnect(path) => Some(path.clone()),
        Selection::Managed => return Ok(None),
        Selection::Automatic | Selection::AutomaticInstall => {
            if let Some(path) = configured_runtime_path() {
                Some(path)
            } else {
                let application = std::env::current_exe().map_err(|error| error.to_string())?;
                return Ok(work_node_runtime::desktop::find_runtime(
                    "rpi",
                    None,
                    application.parent().ok_or("无法定位应用目录")?,
                ));
            }
        }
    };
    path.map(|path| {
        if path.is_file() {
            Ok(path)
        } else {
            Err(format!("找不到配置的 rpi 程序：{}", path.display()))
        }
    })
    .transpose()
}

async fn find_with_system_command(
    cancel: &mut watch::Receiver<bool>,
) -> Result<Option<PathBuf>, Failure> {
    ensure_running(cancel)?;
    #[cfg(target_os = "macos")]
    let (mut command, absent_codes) = {
        let mut command = Command::new("/usr/bin/whereis");
        // The system's whereis also invokes manpath, even in binary-only mode.
        let path = std::env::var_os("PATH").unwrap_or_default();
        let path = std::env::join_paths(
            [PathBuf::from("/usr/bin"), PathBuf::from("/bin")]
                .into_iter()
                .chain(std::env::split_paths(&path)),
        )
        .map_err(|error| Failure::runtime(format!("无法查找 rpi：{error}")))?;
        command.args(["-b", "-q", "rpi"]).env("PATH", path);
        (command, &[][..])
    };
    #[cfg(windows)]
    let (mut command, absent_codes) = {
        let system = std::env::var_os("SystemRoot")
            .ok_or_else(|| Failure::runtime("无法找到 Windows 系统目录。".into()))?;
        let mut command = Command::new(PathBuf::from(system).join("System32/where.exe"));
        command
            .arg("$PATH:rpi.exe")
            .creation_flags(CREATE_NO_WINDOW);
        (command, &[1][..])
    };
    #[cfg(not(any(target_os = "macos", windows)))]
    let (mut command, absent_codes) = {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "command -v rpi"]);
        // dash returns 127 for a missing command, while bash returns 1.
        (command, &[1, 127][..])
    };
    command.stdin(Stdio::null()).kill_on_drop(true);
    let output = tokio::select! {
        biased;
        _ = cancel.changed() => return Err(Failure::cancelled()),
        result = tokio::time::timeout(Duration::from_secs(5), command.output()) => {
            result.map_err(|_| Failure::runtime("系统查找 rpi 超时。".into()))?
                .map_err(|error| Failure::runtime(format!("无法运行系统命令查找 rpi：{error}")))?
        }
    };
    let reported_absence = output
        .status
        .code()
        .is_some_and(|code| absent_codes.contains(&code));
    if !output.status.success() && !reported_absence {
        return Err(Failure::runtime(format!(
            "系统查找 rpi 失败：{}",
            output.status
        )));
    }
    let stdout = std::str::from_utf8(&output.stdout)
        .map_err(|_| Failure::runtime("系统命令返回的 rpi 路径无法读取。".into()))?;
    if let Some(path) = stdout
        .lines()
        .map(PathBuf::from)
        .find(|path| path.is_absolute() && path.is_file())
    {
        return Ok(Some(path));
    }
    if stdout.trim().is_empty() {
        return Ok(None);
    }
    Err(Failure::runtime("系统命令返回的 rpi 路径不可用。".into()))
}

fn collaboration_preference() -> Result<PathBuf, String> {
    Ok(rpi_runtime::install_dir()?.join("work-collaboration"))
}

fn collaboration_requested() -> bool {
    collaboration_preference().is_ok_and(|path| path.is_file())
}

/// Prepare the optional node on explicit request. The active workspace keeps
/// running until the next launch, when the desktop can start it under rpi-node.
///
/// # Errors
/// An install, compatibility check, or preference write can fail.
pub async fn prepare_collaboration(path: &Path, network: &NetworkSettings) -> Result<(), String> {
    if !supports_collaboration(path).await {
        install_node(path, network).await?;
        if !supports_collaboration(path).await {
            return Err("已安装的 rpi-node 不支持托管 Work 服务。需要等待兼容版本发布。".into());
        }
    }
    let preference = collaboration_preference()?;
    if let Some(directory) = preference.parent() {
        std::fs::create_dir_all(directory).map_err(|error| error.to_string())?;
    }
    std::fs::write(preference, b"enabled\n").map_err(|error| error.to_string())
}

/// Install the extension for outgoing connections without publishing a local node.
///
/// # Errors
/// The install or the outbound capability check can fail.
pub async fn prepare_node_client(path: &Path, network: &NetworkSettings) -> Result<(), String> {
    if !supports_node_client(path).await {
        install_node(path, network).await?;
        if !supports_node_client(path).await {
            return Err(
                "已安装的 rpi-node 版本暂不支持查找和连接其他节点。请安装支持此功能的版本。".into(),
            );
        }
    }
    Ok(())
}

async fn install_node(path: &Path, network: &NetworkSettings) -> Result<(), String> {
    let install = |cdn: Option<&str>| {
        let mut command = Command::new(path);
        command.args(["install", "rpi-node", "--github", "pi-rust/rpi-extension"]);
        command.envs(network.command_env());
        if let Some(cdn) = cdn {
            command.args(["--cdn", cdn]);
        }
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .kill_on_drop(true);
        #[cfg(windows)]
        command.creation_flags(CREATE_NO_WINDOW);
        async move { command.output().await }
    };
    let cdn = work_downloads::optional_url("RPI_CDN_BASE_URL")?;
    let output = if let Some(cdn) = cdn {
        match tokio::time::timeout(Duration::from_secs(55), install(Some(cdn.as_str()))).await {
            Ok(result) => Ok(result),
            Err(_) => tokio::time::timeout(Duration::from_secs(120), install(Some(""))).await,
        }
    } else {
        tokio::time::timeout(Duration::from_secs(180), install(None)).await
    }
    .map_err(|_| "安装 rpi-node 超时。")?
    .map_err(|error| format!("无法运行 rpi-node 安装程序：{error}"))?;
    if !output.status.success() {
        let details: String = String::from_utf8_lossy(&output.stderr)
            .trim()
            .chars()
            .take(600)
            .collect();
        return Err(format!("rpi-node 安装失败（{}）。{details}", output.status));
    }
    Ok(())
}

pub async fn supports_node_client(runtime: &Path) -> bool {
    supports_node_modes(runtime, &["browse", "connect"]).await
}

async fn supports_collaboration(runtime: &Path) -> bool {
    supports_node_modes(runtime, &["service"]).await
}

async fn supports_node_modes(runtime: &Path, modes: &[&str]) -> bool {
    use crate::local_node::{extension_command, installed_library};
    let Ok(library) = installed_library() else {
        return false;
    };
    let Ok(command) = extension_command(runtime, &library) else {
        return false;
    };
    let mut command = Command::from(command);
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);
    command
        .arg("--node=help")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    tokio::time::timeout(Duration::from_secs(10), command.output())
        .await
        .ok()
        .and_then(Result::ok)
        .is_some_and(|output| {
            output.status.success()
                && String::from_utf8_lossy(&output.stdout).lines().any(|line| {
                    line.starts_with("Usage: rpi --node[")
                        && modes
                            .iter()
                            .all(|mode| line.split(['=', '|', ']']).any(|part| part == *mode))
                })
        })
}

fn probe_command(path: &Path, directory: &Path) -> Command {
    let mut command = Command::new(path);
    command
        .current_dir(directory)
        .env("RPI_CODING_AGENT_DIR", directory.join("agent"))
        .env("RPI_WORK_DATA_DIR", directory.join("work"))
        .env("RPI_OFFLINE", "1")
        .env_remove("RPI_SESSION_ID")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);
    command
}

async fn probe(path: &Path, cancel: &mut watch::Receiver<bool>) -> Result<String, Failure> {
    let directory = tempfile::tempdir().map_err(|error| Failure::runtime(error.to_string()))?;
    // rpi resolves a model before publishing RPC readiness. An isolated local
    // provider allows this handshake before the user's first model configuration.
    // The offline probe only reads readiness and then terminates the child.
    let agent = directory.path().join("agent");
    std::fs::create_dir(&agent).map_err(|error| Failure::runtime(error.to_string()))?;
    let models = serde_json::json!({
        "providers": {
            "work-runtime-check": {
                "api": "openai-completions",
                "baseUrl": "http://127.0.0.1:1",
                "apiKey": "runtime-handshake-only",
                "models": [{
                    "id": "handshake",
                    "name": "Runtime handshake",
                    "reasoning": false,
                    "input": ["text"],
                    "contextWindow": 4096,
                    "maxTokens": 16,
                    "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0}
                }]
            }
        }
    });
    std::fs::write(agent.join("models.json"), models.to_string())
        .map_err(|error| Failure::runtime(error.to_string()))?;
    let path = std::fs::canonicalize(path).map_err(|error| Failure::runtime(error.to_string()))?;
    let mut child = probe_command(&path, directory.path())
        .arg("--version")
        .spawn()
        .map_err(|error| Failure::runtime(format!("无法执行 rpi：{error}")))?;
    let mut output = child
        .stdout
        .take()
        .ok_or_else(|| Failure::runtime("无法读取 rpi 版本".into()))?
        .take(4096);
    let mut bytes = Vec::new();
    let version = tokio::select! {
        biased;
        _ = cancel.changed() => Err(Failure::cancelled()),
        result = tokio::time::timeout(Duration::from_secs(10), async {
            output.read_to_end(&mut bytes).await.map_err(|error| Failure::runtime(error.to_string()))?;
            let status = child.wait().await.map_err(|error| Failure::runtime(error.to_string()))?;
            if !status.success() { return Err(Failure::runtime("rpi 版本检查失败，请选择可用的程序。".into())); }
            parse_version(&bytes).map_err(Failure::runtime)
        }) => result.unwrap_or_else(|_| Err(Failure::runtime("rpi 版本检查超时".into()))),
    };
    let _ = child.kill().await;
    let _ = child.wait().await;
    let version = version?;
    ensure_running(cancel)?;
    let mut child = probe_command(&path, directory.path())
        .args([
            "--mode",
            "rpc",
            "--no-extensions",
            "--no-skills",
            "--no-prompt-templates",
            "--no-context-files",
            "--no-themes",
            "--provider",
            "work-runtime-check",
            "--model",
            "handshake",
        ])
        .spawn()
        .map_err(|error| Failure::runtime(format!("无法启动 rpi RPC：{error}")))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| Failure::runtime("无法读取 rpi RPC".into()))?;
    let mut reader = BufReader::new(stdout.take(1_048_576));
    let mut line = Vec::new();
    let result = tokio::select! {
        biased;
        _ = cancel.changed() => Err(Failure::cancelled()),
        result = tokio::time::timeout(Duration::from_secs(15), reader.read_until(b'\n', &mut line)) => {
            match result {
                Ok(Ok(_)) => validate_ready(&line).map_err(Failure::runtime),
                Ok(Err(error)) => Err(Failure::runtime(format!("rpi RPC 读取失败：{error}"))),
                Err(_) => Err(Failure::runtime("rpi RPC 就绪检查超时".into())),
            }
        }
    };
    let _ = child.kill().await;
    let _ = child.wait().await;
    result?;
    Ok(version)
}

fn parse_version(bytes: &[u8]) -> Result<String, String> {
    let text = std::str::from_utf8(bytes).map_err(|_| "rpi 版本输出无效")?;
    // Require the program identity as well as a semver to reject unrelated CLIs.
    if !text
        .split_whitespace()
        .any(|word| word.eq_ignore_ascii_case("rpi"))
    {
        return Err("所选程序未报告 rpi 版本，请选择正确的 rpi 可执行文件。".into());
    }
    text.split_whitespace()
        .find_map(|word| semver::Version::parse(word.trim_start_matches('v')).ok())
        .map(|version| version.to_string())
        .ok_or_else(|| "无法识别 rpi 版本".into())
}

fn validate_ready(line: &[u8]) -> Result<(), String> {
    let ready: serde_json::Value =
        serde_json::from_slice(line).map_err(|_| "rpi 未返回有效的 RPC 就绪信息")?;
    let commands = ready["supportedCommands"].as_array();
    if ready["type"] != "ready"
        || ready["protocol"] != "rpi"
        || !["prompt", "get_state"].iter().all(|required| {
            commands.is_some_and(|commands| commands.iter().any(|command| command == required))
        })
    {
        return Err("rpi 版本缺少工作台需要的 RPC 能力，请选择兼容版本。".into());
    }
    Ok(())
}
