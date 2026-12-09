use std::{future::Future, path::PathBuf, sync::Arc, time::Duration};

use gpui::{App, Global};
use tokio::{runtime::Runtime, sync::mpsc, task::AbortHandle};
use work_host::setup::{self, DesktopSetup, RuntimeExecutable};
use work_update::{
    Release,
    native::{
        gpui::{self as installer, NetworkSettings},
        rpi_runtime::{self, RuntimeInstallProgress, RuntimeRelease},
    },
};

pub(crate) const VERSION: &str = env!("CARGO_PKG_VERSION");
const INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

pub(crate) enum Status {
    Idle,
    Checking,
    Current,
    Available(Release),
    Downloading {
        version: String,
        percent: u64,
    },
    Ready {
        version: String,
        update: Arc<installer::Prepared>,
    },
    Installing,
    Installed,
    Failed(String),
}

impl Status {
    pub fn download_message(version: &str, percent: u64) -> String {
        if percent >= 100 {
            format!("v{version} 已下载 100%，正在校验…")
        } else {
            format!("正在下载 v{version} · {percent}%")
        }
    }
}

pub(crate) enum HostStatus {
    Idle,
    Checking,
    Current,
    Available(RuntimeRelease),
    Installing {
        version: String,
        progress: HostInstallProgress,
    },
    Installed(RuntimeExecutable),
    Staged(RuntimeExecutable),
    Failed {
        error: String,
        retry: Option<RuntimeRelease>,
    },
}

impl HostStatus {
    pub fn can_check(&self) -> bool {
        matches!(
            self,
            Self::Idle
                | Self::Current
                | Self::Available(_)
                | Self::Installed(_)
                | Self::Failed { .. }
        )
    }

    pub fn candidate(&self) -> Option<&RuntimeRelease> {
        match self {
            Self::Available(release) => Some(release),
            Self::Failed { retry, .. } => retry.as_ref(),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HostInstallProgress {
    Preparing,
    Downloading(u64),
    Verifying,
    Extracting,
}

impl From<RuntimeInstallProgress> for HostInstallProgress {
    fn from(event: RuntimeInstallProgress) -> Self {
        match event {
            RuntimeInstallProgress::Resolving => Self::Preparing,
            RuntimeInstallProgress::Downloading { received, total } => {
                Self::Downloading((received.saturating_mul(100) / total.max(1)).min(100))
            }
            RuntimeInstallProgress::Verifying => Self::Verifying,
            RuntimeInstallProgress::Extracting => Self::Extracting,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum HostReload {
    Ready,
    Restarting,
    Done,
    Blocked,
    Failed,
}

pub(crate) enum HostPathStatus {
    Idle,
    Choosing,
    Verifying,
    Failed(String),
}

pub(crate) struct Updates {
    pub enabled: bool,
    pub install_support: installer::InstallSupport,
    pub status: Status,
    pub install_problem: Option<String>,
    pub host_runtime: Option<RuntimeExecutable>,
    pub configured_host_path: Option<PathBuf>,
    pub host_status: HostStatus,
    pub host_path_status: HostPathStatus,
    pub host_reload: Option<HostReload>,
    host_job: u64,
    runtime: Option<Runtime>,
    automatic: bool,
    network: NetworkSettings,
    started: bool,
    active: Option<Job>,
    serial: u64,
    arguments: Vec<String>,
    local_owner: Option<Arc<DesktopSetup>>,
}

struct Job {
    serial: u64,
    automatic: bool,
    abort: AbortHandle,
}

enum Event {
    Downloading { version: String, percent: u64 },
    Finished(Result<Status, String>),
}

impl Global for Updates {}

impl Updates {
    pub fn initialize(arguments: Vec<String>, cx: &mut App) {
        let distribution = option_env!("RPI_WORK_GPUI_DISTRIBUTION") == Some("1")
            && !arguments.iter().any(|argument| argument == "--sample");
        let install_support = if distribution {
            installer::install_support()
        } else {
            installer::InstallSupport::UnsupportedBuild
        };
        let enabled = install_support == installer::InstallSupport::Available;
        let (runtime, problem) = if enabled {
            match Self::runtime() {
                Ok(runtime) => (Some(runtime), None),
                Err(error) => (None, Some(error.to_string())),
            }
        } else {
            (None, None)
        };
        let previous_error = std::env::var(installer::RESULT_ENV).ok();
        let status = if let Some(error) = previous_error {
            Status::Failed(format!("安装失败：{error}"))
        } else if installer::previous_install_succeeded() {
            Status::Installed
        } else {
            problem.map_or(Status::Idle, Status::Failed)
        };
        cx.set_global(Self {
            enabled: runtime.is_some(),
            install_support,
            status,
            install_problem: None,
            host_runtime: None,
            configured_host_path: setup::configured_runtime_path(),
            host_status: HostStatus::Idle,
            host_path_status: HostPathStatus::Idle,
            host_reload: None,
            host_job: 0,
            runtime,
            automatic: true,
            network: NetworkSettings::default(),
            started: false,
            active: None,
            serial: 0,
            arguments,
            local_owner: None,
        });
        let cleanup_delay = cx.background_executor().timer(Duration::from_secs(1));
        cx.background_executor()
            .spawn(async {
                cleanup_delay.await;
                installer::cleanup_previous_helper();
            })
            .detach();
    }

    fn runtime() -> std::io::Result<Runtime> {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .worker_threads(1)
            .build()
    }

    pub fn set_local_owner(owner: Arc<DesktopSetup>, cx: &mut App) {
        let state = cx.global_mut::<Self>();
        state.local_owner = Some(owner);
        if state.runtime.is_none() {
            match Self::runtime() {
                Ok(runtime) => state.runtime = Some(runtime),
                Err(error) => {
                    state.host_status = HostStatus::Failed {
                        error: error.to_string(),
                        retry: None,
                    }
                }
            }
        }
    }

    pub fn set_host_runtime(host: RuntimeExecutable, automatic: bool, cx: &mut App) {
        let state = cx.global_mut::<Self>();
        if state.host_runtime.as_ref() == Some(&host) {
            return;
        }
        state.host_runtime = Some(host);
        if automatic {
            Self::check_host(cx);
        }
    }

    fn choosing_host_path(&self) -> bool {
        matches!(
            self.host_path_status,
            HostPathStatus::Choosing | HostPathStatus::Verifying
        )
    }

    pub fn can_choose_host_path(&self) -> bool {
        !self.choosing_host_path()
            && !matches!(self.host_status, HostStatus::Installing { .. })
            && self
                .local_owner
                .as_ref()
                .is_none_or(|owner| !owner.snapshot().busy())
    }

    pub fn begin_host_path_choice(cx: &mut App) -> bool {
        let state = cx.global_mut::<Self>();
        if !state.can_choose_host_path() {
            return false;
        }
        state.host_path_status = HostPathStatus::Choosing;
        true
    }

    pub fn finish_host_path_choice(selection: Result<Option<PathBuf>, String>, cx: &mut App) {
        let state = cx.global_mut::<Self>();
        let path = match selection {
            Ok(Some(path)) => path,
            Ok(None) => {
                state.host_path_status = HostPathStatus::Idle;
                return;
            }
            Err(error) => {
                state.host_path_status = HostPathStatus::Failed(error);
                return;
            }
        };
        if state.runtime.is_none() {
            match Self::runtime() {
                Ok(runtime) => state.runtime = Some(runtime),
                Err(error) => {
                    state.host_path_status = HostPathStatus::Failed(error.to_string());
                    return;
                }
            }
        }
        let Some(runtime) = &state.runtime else {
            return;
        };
        state.host_path_status = HostPathStatus::Verifying;
        let verify = runtime.spawn(setup::stage_runtime_path(path));
        cx.spawn(async move |cx| {
            let result = verify
                .await
                .map_err(|error| error.to_string())
                .and_then(std::convert::identity);
            let _ = cx.update(|cx| {
                let state = cx.global_mut::<Self>();
                match result {
                    Ok(host) => {
                        state.configured_host_path = Some(host.path.clone());
                        state.host_path_status = HostPathStatus::Idle;
                        if state.host_runtime.as_ref() != Some(&host) {
                            state.host_job += 1;
                            state.host_status = HostStatus::Staged(host);
                        } else if matches!(state.host_status, HostStatus::Staged(_)) {
                            state.host_status = HostStatus::Idle;
                        }
                    }
                    Err(error) => state.host_path_status = HostPathStatus::Failed(error),
                }
            });
        })
        .detach();
    }

    pub fn can_check_host(&self) -> bool {
        self.runtime.is_some()
            && self.host_runtime.is_some()
            && !self.choosing_host_path()
            && self.host_status.can_check()
    }

    pub fn staged_host(&self) -> Option<&RuntimeExecutable> {
        match &self.host_status {
            HostStatus::Staged(host) => Some(host),
            _ => None,
        }
    }

    pub fn host_update_candidate(&self) -> Option<&RuntimeRelease> {
        if self.choosing_host_path() || self.host_reload == Some(HostReload::Restarting) {
            return None;
        }
        self.host_status.candidate()
    }

    pub fn check_host(cx: &mut App) {
        let state = cx.global_mut::<Self>();
        let (Some(runtime), Some(host)) = (&state.runtime, &state.host_runtime) else {
            return;
        };
        if !state.can_check_host() {
            return;
        }
        let version = host.version.clone();
        let network = state.network.clone();
        state.host_status = HostStatus::Checking;
        let check = runtime.spawn(async move {
            let release = rpi_runtime::latest(&network).await?;
            Ok(if release.is_newer_than(&version) {
                HostStatus::Available(release)
            } else {
                HostStatus::Current
            })
        });
        Self::finish_host_job(check, None, None, cx);
    }

    pub fn install_host(expected: &str, cx: &mut App) {
        let state = cx.global_mut::<Self>();
        let (Some(runtime), Some(release), Some(owner)) = (
            &state.runtime,
            state.host_update_candidate(),
            state.local_owner.clone(),
        ) else {
            return;
        };
        if release.version != expected {
            return;
        }
        let release = release.clone();
        let retry = release.clone();
        let network = state.network.clone();
        state.host_status = HostStatus::Installing {
            version: release.version.clone(),
            progress: HostInstallProgress::Preparing,
        };
        let (send, progress) = tokio::sync::watch::channel(HostInstallProgress::Preparing);
        let install = runtime.spawn(async move {
            owner
                .install_runtime_update(release, &network, |event| {
                    send.send_if_modified(|current| {
                        let next = event.into();
                        if *current == next {
                            return false;
                        }
                        *current = next;
                        true
                    });
                })
                .await
                .map(HostStatus::Installed)
        });
        Self::finish_host_job(install, Some(retry), Some(progress), cx);
    }

    fn finish_host_job(
        job: tokio::task::JoinHandle<Result<HostStatus, String>>,
        retry: Option<RuntimeRelease>,
        progress: Option<tokio::sync::watch::Receiver<HostInstallProgress>>,
        cx: &mut App,
    ) {
        let state = cx.global_mut::<Self>();
        state.host_job += 1;
        let host_job = state.host_job;
        cx.spawn(async move |cx| {
            if let Some(mut progress) = progress {
                while progress.changed().await.is_ok() {
                    let next = *progress.borrow_and_update();
                    if cx
                        .update(|cx| {
                            let state = cx.global_mut::<Self>();
                            if state.host_job == host_job
                                && let HostStatus::Installing { progress, .. } =
                                    &mut state.host_status
                            {
                                *progress = next;
                            }
                        })
                        .is_err()
                    {
                        return;
                    }
                }
            }
            let status = job
                .await
                .map_err(|error| error.to_string())
                .and_then(std::convert::identity)
                .unwrap_or_else(|error| HostStatus::Failed { error, retry });
            let _ = cx.update(|cx| {
                let state = cx.global_mut::<Self>();
                if state.host_job != host_job {
                    return;
                }
                if let HostStatus::Installed(host) = &status {
                    state.configured_host_path = Some(host.path.clone());
                    state.host_runtime = Some(host.clone());
                    state.host_reload = Some(HostReload::Ready);
                }
                state.host_status = status;
            });
        })
        .detach();
    }

    pub fn start(automatic: bool, cx: &mut App) {
        let state = cx.global_mut::<Self>();
        if !state.enabled || state.started {
            return;
        }
        state.started = true;
        state.automatic = automatic;
        // Keep the restart result visible until the next manual check or interval.
        if automatic && matches!(state.status, Status::Idle) {
            Self::check(true, cx);
        }
        let clock = cx.background_executor().clone();
        cx.spawn(async move |cx| {
            loop {
                clock.timer(INTERVAL).await;
                if cx.update(|cx| Self::check(true, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn set_automatic(enabled: bool, cx: &mut App) {
        let state = cx.global_mut::<Self>();
        if !state.started || !state.enabled || state.automatic == enabled {
            return;
        }
        state.automatic = enabled;
        if enabled {
            Self::check(true, cx);
        } else if state.active.as_ref().is_some_and(|job| job.automatic)
            && let Some(job) = state.active.take()
        {
            job.abort.abort();
            state.status = Status::Idle;
        }
    }

    pub fn set_network(network: NetworkSettings, cx: &mut App) {
        if cx.global::<Self>().network != network {
            cx.global_mut::<Self>().network = network;
        }
    }

    pub fn busy(&self) -> bool {
        matches!(
            self.status,
            Status::Checking | Status::Downloading { .. } | Status::Installing
        )
    }

    pub fn check(automatic: bool, cx: &mut App) {
        let state = cx.global::<Self>();
        if !state.enabled
            || state.busy()
            || matches!(state.status, Status::Ready { .. })
            || automatic && !state.automatic
        {
            return;
        }
        let download = state.automatic;
        let network = state.network.clone();
        Self::run(Status::Checking, automatic, cx, move |events| async move {
            match installer::check(VERSION, &network)
                .await
                .map_err(|error| format!("检查更新失败：{error}"))?
            {
                Some(release) if download => Self::fetch(release, &network, &events).await,
                Some(release) => Ok(Status::Available(release)),
                None => Ok(Status::Current),
            }
        });
    }

    pub fn download(cx: &mut App) {
        let state = cx.global::<Self>();
        let Status::Available(release) = &state.status else {
            return;
        };
        let release = release.clone();
        let network = state.network.clone();
        Self::run(
            Status::Downloading {
                version: release.manifest.version.clone(),
                percent: 0,
            },
            false,
            cx,
            move |events| async move { Self::fetch(release, &network, &events).await },
        );
    }

    async fn fetch(
        release: Release,
        network: &NetworkSettings,
        events: &mpsc::UnboundedSender<Event>,
    ) -> Result<Status, String> {
        let version = release.manifest.version.clone();
        let mut percent = 0;
        let _ = events.send(Event::Downloading {
            version: version.clone(),
            percent,
        });
        let update = installer::download(release, network, |received, total| {
            let next = received.saturating_mul(100) / total.max(1);
            if next != percent {
                percent = next;
                let _ = events.send(Event::Downloading {
                    version: version.clone(),
                    percent,
                });
            }
        })
        .await
        .map_err(|error| format!("下载更新失败：{error}"))?;
        Ok(Status::Ready {
            version,
            update: Arc::new(update),
        })
    }

    fn run<F>(
        initial: Status,
        automatic: bool,
        cx: &mut App,
        run: impl FnOnce(mpsc::UnboundedSender<Event>) -> F,
    ) where
        F: Future<Output = Result<Status, String>> + Send + 'static,
    {
        let state = cx.global_mut::<Self>();
        let Some(runtime) = &state.runtime else {
            return;
        };
        let (send, mut events) = mpsc::unbounded_channel();
        let operation = run(send.clone());
        let task = runtime.spawn(async move {
            let result = operation.await;
            let _ = send.send(Event::Finished(result));
        });
        state.serial += 1;
        let serial = state.serial;
        state.status = initial;
        state.active = Some(Job {
            serial,
            automatic,
            abort: task.abort_handle(),
        });
        cx.spawn(async move |cx| {
            while let Some(event) = events.recv().await {
                if cx
                    .update(|cx| {
                        let state = cx.global_mut::<Self>();
                        if state.active.as_ref().is_none_or(|job| job.serial != serial) {
                            return;
                        }
                        match event {
                            Event::Downloading { version, percent } => {
                                state.status = Status::Downloading { version, percent }
                            }
                            Event::Finished(result) => {
                                state.active = None;
                                state.status = result.unwrap_or_else(Status::Failed);
                            }
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
            let _ = cx.update(|cx| {
                let state = cx.global_mut::<Self>();
                if state
                    .active
                    .as_ref()
                    .is_some_and(|job| job.serial == serial)
                {
                    state.active = None;
                    state.status = Status::Failed("更新任务意外结束，请重试。".into());
                }
            });
        })
        .detach();
    }

    pub fn install(cx: &mut App) {
        let state = cx.global_mut::<Self>();
        let Status::Ready { version, update } = &state.status else {
            return;
        };
        let update = update.clone();
        let version = version.clone();
        let arguments = state.arguments.clone();
        let owner = state.local_owner.clone();
        state.status = Status::Installing;
        state.install_problem = None;
        let install = cx.background_executor().spawn(async move {
            let result = installer::start_install(&update, arguments);
            if result.is_ok()
                && let Some(owner) = owner
            {
                owner.shutdown();
            }
            (result, update)
        });
        cx.spawn(async move |cx| {
            let (result, update) = install.await;
            let _ = cx.update(|cx| match result {
                Ok(()) => {
                    drop(update);
                    cx.quit();
                }
                Err(error) => {
                    let state = cx.global_mut::<Self>();
                    state.status = Status::Ready { version, update };
                    // Keep the verified package for another attempt.
                    state.install_problem = Some(error);
                }
            });
        })
        .detach();
    }
}
