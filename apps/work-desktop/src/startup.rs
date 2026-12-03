//! First launch uses the shared local owner and runtime installer.

use std::{path::PathBuf, sync::Arc, time::Duration};

use gpui::{
    App, Context, Div, FocusHandle, FontWeight, IntoElement, PathPromptOptions, Task, Window, div,
    prelude::*, px,
};
use work_host::setup::{DesktopSetup, Phase, RuntimeExecutable, Selection, Status};

use super::{InstallFeedback, Shell, editor::Buffer, icon};
use crate::data::{Node, Snapshot};

pub(crate) fn open(cx: &mut App) -> gpui::Result<()> {
    let setup = DesktopSetup::for_desktop(crate::agent::EXTENSION);
    crate::updates::Updates::set_local_owner(Arc::clone(&setup), cx);
    let owner = Arc::clone(&setup);
    cx.on_app_quit(move |_| {
        // Finish the child shutdown before GPUI applies its 100 ms quit deadline.
        owner.shutdown();
        std::future::ready(())
    })
    .detach();
    cx.open_window(crate::window_options(cx), |window, cx| {
        let view = cx.new(|cx| Shell::new(Snapshot::disconnected(), None, window.appearance(), cx));
        crate::prepare_workbench(&view, window, cx, false);
        view.update(cx, |shell, cx| {
            shell.show_startup_changelog(window, cx);
            shell.start_runtime(setup, window, cx);
        });
        cx.new(|cx| gpui_component::Root::new(view, window, cx))
    })?;
    Ok(())
}

pub(super) struct Setup {
    owner: Arc<DesktopSetup>,
    status: Status,
    focus: FocusHandle,
    card_focus: FocusHandle,
    path: Buffer,
    selected_path: Option<(u64, PathBuf)>,
    open: bool,
    automatic_setup: bool,
    choosing: bool,
    editing_path: bool,
    downloading: bool,
    cancelling: bool,
    loading: bool,
    read_error: Option<String>,
    _updates: Task<()>,
}

impl Setup {
    fn busy(&self) -> bool {
        self.status.busy() || self.choosing || self.loading
    }

    fn can_verify(&self) -> bool {
        !self.busy()
            && self.status.phase != Phase::Ready
            && self.path.is_committed()
            && self.executable_path().is_some()
    }

    fn can_download(&self) -> bool {
        !self.busy() && self.status.version.is_none() && self.status.can_install
    }

    fn cancel(&mut self) {
        if self.status.can_cancel() && !self.cancelling {
            self.path.finish_composition();
            self.owner.cancel();
            self.cancelling = true;
        }
    }

    fn begin(&mut self, selection: Selection) {
        self.downloading = matches!(selection, Selection::Managed);
        self.cancelling = false;
        self.read_error = None;
        self.owner.begin(selection);
        self.status = self.owner.snapshot();
    }

    fn executable_path(&self) -> Option<PathBuf> {
        if let Some((revision, path)) = &self.selected_path
            && *revision == self.path.revision
        {
            return Some(path.clone());
        }
        let path = self.path.text.trim();
        (!path.is_empty() && !path.chars().any(char::is_control)).then(|| PathBuf::from(path))
    }

    fn select_path(&mut self, path: PathBuf) {
        self.path.clear_after_send();
        self.path.replace_completion(0..0, &path.to_string_lossy());
        self.selected_path = Some((self.path.revision, path));
    }
}

pub(super) struct LocalRecovery {
    owner: Arc<DesktopSetup>,
    state: RecoveryState,
    _monitor: Task<()>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RecoveryState {
    Online,
    Disconnected,
    Restarting,
    Failed,
}

impl Shell {
    fn start_runtime(
        &mut self,
        owner: Arc<DesktopSetup>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut updates = owner.subscribe();
        self.overview_open = false;
        let task = cx.spawn_in(window, async move |this, cx| {
            while updates.changed().await.is_ok() {
                let status = updates.borrow_and_update().clone();
                let result = cx.update(|window, cx| {
                    this.update(cx, |shell, cx| {
                        let collaboration_open = shell.collaboration_settings_open();
                        let Some(setup) = &mut shell.startup else {
                            return false;
                        };
                        if status.phase == Phase::Ready
                            && let Some(path) = status.path.clone()
                        {
                            setup.select_path(path);
                        }
                        if !status.can_cancel() {
                            setup.cancelling = false;
                        }
                        setup.status = status;
                        if setup.automatic_setup {
                            let download_started = matches!(
                                setup.status.phase,
                                Phase::Resolving
                                    | Phase::Downloading
                                    | Phase::Verifying
                                    | Phase::Installing
                            );
                            setup.downloading |= download_started;
                            if matches!(
                                setup.status.phase,
                                Phase::NeedsRuntime | Phase::Failed | Phase::Cancelled
                            ) {
                                setup.automatic_setup = false;
                                setup.open = true;
                                setup.focus.focus(window);
                            } else if download_started && !setup.open {
                                setup.open = true;
                                setup.focus.focus(window);
                            }
                        }
                        if setup.status.phase == Phase::Ready
                            && (!setup.open || setup.automatic_setup || collaboration_open)
                        {
                            shell.load_local_runtime(window, cx);
                        }
                        cx.notify();
                        true
                    })
                });
                if !matches!(result, Ok(Ok(true))) {
                    break;
                }
            }
        });
        self.startup = Some(Setup {
            status: owner.snapshot(),
            owner,
            focus: cx.focus_handle(),
            card_focus: cx.focus_handle(),
            path: Buffer::default(),
            selected_path: None,
            open: false,
            automatic_setup: true,
            choosing: false,
            editing_path: false,
            downloading: false,
            cancelling: false,
            loading: false,
            read_error: None,
            _updates: task,
        });
        if self.changelog.is_none() {
            self.begin_automatic_runtime();
        }
    }

    pub(super) fn begin_automatic_runtime(&mut self) {
        if let Some(setup) = &mut self.startup {
            setup.begin(Selection::AutomaticInstall);
        }
    }

    pub(super) fn runtime_dialog_open(&self) -> bool {
        self.startup.as_ref().is_some_and(|setup| setup.open)
    }

    pub(super) fn runtime_path(&self) -> Option<&Buffer> {
        self.startup
            .as_ref()
            .filter(|setup| setup.open)
            .map(|setup| &setup.path)
    }

    pub(super) fn runtime_path_mut(&mut self) -> &mut Buffer {
        &mut self.startup.as_mut().expect("runtime dialog open").path
    }

    pub(super) fn verify_runtime(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(setup) = self
            .startup
            .as_mut()
            .filter(|setup| setup.open && setup.editing_path && setup.can_verify())
            && let Some(path) = setup.executable_path()
        {
            setup.focus.focus(window);
            setup.begin(Selection::File(path));
            cx.notify();
        }
    }

    fn load_local_runtime(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(setup) = self.startup.as_mut().filter(|setup| !setup.loading) else {
            return;
        };
        setup.loading = true;
        setup.read_error = None;
        let owner = Arc::clone(&setup.owner);
        let version = setup.status.version.clone();
        let installed = setup.status.installed.then(|| match &version {
            Some(version) => format!("rpi {version} 安装成功"),
            None => "rpi 安装成功".into(),
        });
        if let (Some(path), Some(version)) = (setup.status.path.clone(), version) {
            crate::updates::Updates::set_host_runtime(
                RuntimeExecutable { path, version },
                self.automatic_updates(),
                cx,
            );
        }
        cx.notify();
        let collaboration_open = self.collaboration_settings_open();
        let read = cx.background_executor().spawn(async { Node::local() });
        cx.spawn_in(window, async move |this, cx| {
            let result = read.await;
            let _ = cx.update(|window, cx| match result {
                Ok((snapshot, node)) => Self::finish_runtime(
                    snapshot,
                    node,
                    owner,
                    installed,
                    collaboration_open,
                    window,
                    cx,
                ),
                Err(error) => {
                    let _ = this.update(cx, |shell, cx| {
                        if let Some(setup) = &mut shell.startup {
                            setup.loading = false;
                            setup.read_error = Some(error);
                            setup.open = true;
                            setup.focus.focus(window);
                            cx.notify();
                        }
                    });
                }
            });
        })
        .detach();
    }

    fn finish_runtime(
        snapshot: Snapshot,
        node: Node,
        owner: Arc<DesktopSetup>,
        installed: Option<String>,
        collaboration_open: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        let view = cx.new(|cx| Shell::new(snapshot, Some(node), window.appearance(), cx));
        window.replace_root(cx, |window, cx| {
            gpui_component::Root::new(view.clone(), window, cx)
        });
        crate::prepare_workbench(&view, window, cx, true);
        view.update(cx, |shell, cx| {
            shell.monitor_local_runtime(owner, window, cx);
            if let Some(message) = installed {
                shell.show_workbench_notice(message, Duration::from_secs(6), cx);
            }
            if collaboration_open {
                shell.open_collaboration_settings(window, cx);
            }
        });
    }

    fn monitor_local_runtime(
        &mut self,
        owner: Arc<DesktopSetup>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut updates = owner.subscribe();
        let initial = updates.borrow_and_update().phase;
        let monitor = cx.spawn_in(window, async move |this, cx| {
            while updates.changed().await.is_ok() {
                let phase = updates.borrow_and_update().phase;
                let result = cx.update(|window, cx| {
                    this.update(cx, |shell, cx| {
                        let Some(recovery) = &mut shell.local_recovery else {
                            return;
                        };
                        match phase {
                            Phase::Failed | Phase::NeedsRuntime | Phase::Cancelled
                                if recovery.state == RecoveryState::Restarting =>
                            {
                                recovery.state = RecoveryState::Failed;
                            }
                            Phase::Failed => recovery.state = RecoveryState::Disconnected,
                            Phase::Ready if recovery.state == RecoveryState::Restarting => {
                                shell.reconnect_local_client(window, cx);
                            }
                            _ => return,
                        }
                        cx.notify();
                    })
                });
                if !matches!(result, Ok(Ok(()))) {
                    break;
                }
            }
        });
        self.local_recovery = Some(LocalRecovery {
            owner,
            state: if initial == Phase::Failed {
                RecoveryState::Disconnected
            } else {
                RecoveryState::Online
            },
            _monitor: monitor,
        });
    }

    fn restart_local_node(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(recovery) = self.local_recovery.as_mut().filter(|recovery| {
            matches!(
                recovery.state,
                RecoveryState::Disconnected | RecoveryState::Failed
            )
        }) else {
            return;
        };
        let status = recovery.owner.snapshot();
        recovery.state = RecoveryState::Restarting;
        if status.phase == Phase::Ready {
            self.reconnect_local_client(window, cx);
        } else if let Some(path) = status.path {
            recovery.owner.begin(Selection::Reconnect(path));
        } else {
            recovery.owner.begin(Selection::Automatic);
        }
        if self.settings.open {
            self.focus_settings_title(window);
        } else {
            self.focus_composer(window);
        }
        cx.notify();
    }

    fn reconnect_local_client(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let read = cx.background_executor().spawn(async { Node::local() });
        cx.spawn_in(window, async move |this, cx| {
            let result = read.await;
            let _ = cx.update(|_, cx| {
                this.update(cx, |shell, cx| {
                    let Some(recovery) = shell.local_recovery.as_mut().filter(|recovery| {
                        recovery.state == RecoveryState::Restarting
                            && recovery.owner.snapshot().phase == Phase::Ready
                    }) else {
                        return;
                    };
                    match result {
                        Ok((_snapshot, node)) => {
                            recovery.state = RecoveryState::Online;
                            shell.node = Some(node);
                            shell.rebind_session(cx);
                            if shell.collaboration_settings_open() {
                                shell.refresh_local_sharing(None, cx);
                            }
                        }
                        Err(error) => {
                            eprintln!("Unable to reconnect to Work node: {error}");
                            recovery.state = RecoveryState::Failed;
                        }
                    }
                    cx.notify();
                })
            });
        })
        .detach();
    }

    pub(super) fn local_collaboration_enabled(&self) -> bool {
        self.local_recovery.as_ref().is_some_and(|recovery| {
            recovery.state == RecoveryState::Online && recovery.owner.snapshot().collaboration
        })
    }

    pub(super) fn local_collaboration_error(&self) -> Option<String> {
        self.local_recovery
            .as_ref()?
            .owner
            .snapshot()
            .collaboration_error
    }

    pub(super) fn local_node_unavailable(&self) -> bool {
        self.local_recovery
            .as_ref()
            .is_some_and(|recovery| recovery.state != RecoveryState::Online)
    }

    pub(super) fn local_node_recovery_status(
        &self,
        keyboard_enabled: bool,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let palette = self.palette;
        let (message, action, color) = match self.local_recovery.as_ref()?.state {
            RecoveryState::Online => return None,
            RecoveryState::Disconnected => (
                self.tr("本机节点已断开", "Local node disconnected"),
                Some(self.tr("重启节点", "Restart Node")),
                palette.warning,
            ),
            RecoveryState::Restarting => (
                self.tr("正在重启本机节点…", "Restarting the local node…"),
                None,
                palette.muted,
            ),
            RecoveryState::Failed => (
                self.tr("无法恢复本机节点", "Could not reconnect to the local node"),
                Some(self.tr("重试", "Retry")),
                palette.warning,
            ),
        };
        Some(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .min_h(px(28.0))
                .gap_x_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().flex_none().size(px(6.0)).rounded_full().bg(color))
                        .child(self.text(message, 12.0, palette.muted)),
                )
                .when_some(action, |row, label| {
                    row.child(
                        self.button("restart-local-node", "")
                            .px(px(6.0))
                            .tab_index(0)
                            .tab_stop(keyboard_enabled)
                            .focus(move |style| style.bg(palette.hover))
                            .child(
                                self.text(label, 12.0, palette.text)
                                    .font_weight(FontWeight::MEDIUM),
                            )
                            .on_click(cx.listener(|shell, _, window, cx| {
                                shell.restart_local_node(window, cx);
                            })),
                    )
                }),
        )
    }

    fn close_runtime_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(setup) = &mut self.startup else {
            return;
        };
        if setup.choosing || setup.loading || setup.status.phase == Phase::Starting {
            return;
        }
        if setup.status.can_cancel() {
            setup.cancel();
            cx.notify();
            return;
        }
        setup.automatic_setup = false;
        setup.open = false;
        setup.path.finish_composition();
        let card_focus = setup.card_focus.clone();
        if self.collaboration_settings_open() {
            self.focus_settings_title(window);
        } else {
            card_focus.focus(window);
        }
        cx.notify();
    }

    fn choose_runtime_path(
        &mut self,
        directory: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(setup) = self.startup.as_mut().filter(|setup| !setup.busy()) else {
            return;
        };
        setup.choosing = true;
        setup.focus.focus(window);
        cx.notify();
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: !directory,
            directories: directory,
            multiple: false,
            prompt: Some(
                if directory {
                    "选择 rpi 安装目录"
                } else {
                    "选择 rpi 可执行文件"
                }
                .into(),
            ),
        });
        cx.spawn_in(window, async move |this, cx| {
            let selection = picker
                .await
                .ok()
                .and_then(Result::ok)
                .flatten()
                .and_then(|paths| paths.into_iter().next());
            let _ = cx.update(|window, cx| {
                let _ = this.update(cx, |shell, cx| {
                    let Some(setup) = &mut shell.startup else {
                        return;
                    };
                    setup.choosing = false;
                    if let Some(path) = selection {
                        setup.select_path(path);
                    }
                    shell.focus_composer(window);
                    cx.notify();
                });
            });
        })
        .detach();
    }

    pub(super) fn local_node_setup_card(&self, cx: &Context<Self>) -> Option<Div> {
        let setup = self.startup.as_ref()?;
        let palette = self.palette;
        let label = if setup.status.phase == Phase::Ready {
            self.tr("打开本机节点", "Open Local Node")
        } else {
            self.tr("安装或配置 rpi", "Install or Configure rpi")
        };
        let status = self.text(
            setup
                .read_error
                .as_ref()
                .unwrap_or(&setup.status.message)
                .clone(),
            12.0,
            palette.muted,
        );
        let status = if setup.read_error.is_some() || setup.status.phase == Phase::Failed {
            self.bounded_install_error("local-node-setup-error", status)
        } else {
            status
        };
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .p_4()
                .rounded(px(10.0))
                .border_1()
                .border_color(palette.line)
                .bg(palette.subtle)
                .child(
                    self.text(self.tr("设置本机节点", "Set Up the Local Node"), 14.0, palette.text)
                        .font_weight(FontWeight::SEMIBOLD),
                )
                .child(self.text(
                    self.tr(
                        "安装 rpi 或选择已有安装。验证成功后将打开本机工作区。",
                        "Install rpi or choose an existing installation. The local workspace opens after verification.",
                    ),
                    13.0,
                    palette.muted,
                ))
                .child(status)
                .child(div().child(
                    self.runtime_button("setup-local-node", label, !setup.busy(), true)
                        .on_click(cx.listener(|shell, _, window, cx| {
                            shell.show_runtime_dialog(false, window, cx);
                        })),
                )),
        )
    }

    pub(super) fn runtime_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let setup = self.startup.as_ref().expect("runtime setup");
        let palette = self.palette;
        let status = match setup.status.phase {
            Phase::Ready => "rpi 已配置",
            Phase::NeedsRuntime => "未找到 rpi",
            Phase::Failed | Phase::Cancelled => "rpi 待配置",
            Phase::Checking if !setup.open => "正在检查 rpi…",
            _ => "正在设置 rpi…",
        };
        div()
            .flex()
            .flex_col()
            .gap_1()
            .mx_1()
            .mb_2()
            .p(px(10.0))
            .min_h(px(108.0))
            .rounded(px(9.0))
            .border_1()
            .border_color(palette.line)
            .bg(palette.bg)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(icon("terminal", 14.0, palette.muted))
                    .child(
                        self.text(status, 12.0, palette.text)
                            .font_weight(FontWeight::SEMIBOLD),
                    ),
            )
            .child(self.text(
                if setup.busy() {
                    setup.status.message.clone()
                } else {
                    "下载 rpi，或选择已有程序 / 安装目录。".into()
                },
                11.0,
                palette.muted,
            ))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .child(
                        self.runtime_button(
                            "runtime-open",
                            if setup.status.phase == Phase::Ready {
                                "查看配置"
                            } else {
                                "配置 rpi"
                            },
                            !setup.busy(),
                            false,
                        )
                        .h(px(26.0))
                        .px(px(6.0))
                        .text_size(px(11.0))
                        .track_focus(&setup.card_focus.clone().tab_stop(!setup.busy()))
                        .on_click(cx.listener(|shell, _, window, cx| {
                            shell.show_runtime_dialog(false, window, cx)
                        })),
                    )
                    .when(setup.status.phase != Phase::Ready, |row| {
                        row.child(
                            self.runtime_button(
                                "runtime-locate",
                                "选择已有路径",
                                !setup.busy(),
                                false,
                            )
                            .h(px(26.0))
                            .px(px(6.0))
                            .text_size(px(11.0))
                            .on_click(cx.listener(
                                |shell, _, window, cx| shell.show_runtime_dialog(true, window, cx),
                            )),
                        )
                    }),
            )
    }

    fn show_runtime_dialog(
        &mut self,
        edit_path: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(setup) = self.startup.as_mut().filter(|setup| !setup.busy()) else {
            return;
        };
        setup.open = true;
        setup.automatic_setup = false;
        setup.editing_path = edit_path;
        if edit_path {
            self.focus_composer(window);
        } else {
            setup.focus.focus(window);
        }
        cx.notify();
    }

    fn runtime_button(
        &self,
        id: &'static str,
        label: &'static str,
        enabled: bool,
        primary: bool,
    ) -> gpui::Stateful<Div> {
        self.dialog_button(id, label, enabled, primary)
            .tab_index(0)
            .tab_stop(enabled)
    }

    pub(super) fn runtime_dialog(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let setup = self.startup.as_ref().expect("runtime dialog open");
        let palette = self.palette;
        let busy = setup.busy();
        let ready = setup.status.phase == Phase::Ready;
        let editable = !busy && !ready;
        let closable = !setup.choosing && !setup.loading && setup.status.phase != Phase::Starting;
        let downloadable = setup.can_download();
        let verifiable = setup.can_verify();
        let message = if setup.choosing {
            "正在选择 rpi 安装位置…"
        } else if setup.loading {
            "正在打开工作台…"
        } else {
            setup.read_error.as_deref().unwrap_or(&setup.status.message)
        };
        let message = if setup.cancelling {
            "正在取消…"
        } else if setup.downloading && setup.status.phase == Phase::Cancelled {
            "已取消下载。可以重新下载，或选择已有路径。"
        } else {
            message
        };
        let failed = setup.read_error.is_some() || setup.status.phase == Phase::Failed;
        let close = self
            .icon_button("runtime-close", "x", 30.0)
            .h(px(30.0))
            .tab_index(0)
            .tab_stop(closable)
            .when(!closable, |button| button.opacity(0.5))
            .on_click(cx.listener(|shell, _, window, cx| shell.close_runtime_dialog(window, cx)));
        let heading = div()
            .flex()
            .items_center()
            .justify_between()
            .child(
                self.text("配置 rpi", 15.0, palette.text)
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .child(self.navigation_tooltip(close, "关闭 rpi 配置"));
        let feedback = if failed {
            Some(InstallFeedback::Failed)
        } else if busy {
            Some(InstallFeedback::Working)
        } else if setup.status.installed && ready {
            Some(InstallFeedback::Success)
        } else {
            None
        };
        let status_text = feedback.map_or_else(
            || self.text(message.to_owned(), 13.0, palette.text),
            |state| self.install_feedback("runtime-install-status", message.to_owned(), state),
        );
        let status_text = if failed {
            self.bounded_install_error("runtime-install-error", status_text)
        } else {
            status_text
        };
        let phase = div()
            .rounded(px(8.0))
            .border_1()
            .border_color(palette.line)
            .bg(palette.subtle)
            .px_3()
            .py(px(10.0))
            .child(status_text)
            .when_some(setup.status.version.as_ref(), |status, version| {
                status.child(self.text(format!("rpi {version}"), 12.0, palette.muted))
            });
        let path = div()
            .flex()
            .flex_col()
            .flex_1()
            .justify_center()
            .min_w_0()
            .min_h(px(36.0))
            .border_1()
            .border_color(palette.strong_line)
            .rounded(px(6.0))
            .px(px(5.0))
            .py(px(5.0))
            .when(editable, |field| field.child(self.input_element(cx)))
            .when(!editable, |field| {
                let value = if setup.path.text.is_empty() {
                    "输入 rpi 程序或安装目录的路径".into()
                } else {
                    setup.path.text.clone()
                };
                field.child(self.text(value, 13.0, palette.muted).px_1().truncate())
            });
        let download = self
            .runtime_button(
                "runtime-download",
                if setup.downloading {
                    "重新下载 rpi"
                } else {
                    "下载并安装 rpi"
                },
                downloadable,
                true,
            )
            .on_click(cx.listener(|shell, _, window, cx| {
                if let Some(setup) = shell.startup.as_mut().filter(|setup| setup.can_download()) {
                    setup.path.finish_composition();
                    setup.editing_path = false;
                    setup.focus.focus(window);
                    setup.begin(Selection::Managed);
                    cx.notify();
                }
            }));
        let choices = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .when(downloadable, |row| row.child(download))
            .child(
                self.runtime_button("runtime-use-path", "选择已有路径", !busy, false)
                    .on_click(cx.listener(|shell, _, window, cx| {
                        shell.show_runtime_dialog(true, window, cx);
                    })),
            );
        let options = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(self.text("rpi 路径", 12.0, palette.text))
            .child(path)
            .when(!ready, |options| {
                options.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(
                            self.runtime_button(
                                "runtime-choose-file",
                                "选择 rpi 程序",
                                editable,
                                false,
                            )
                            .on_click(cx.listener(
                                |shell, _, window, cx| shell.choose_runtime_path(false, window, cx),
                            )),
                        )
                        .child(
                            self.runtime_button(
                                "runtime-choose-dir",
                                "选择安装目录",
                                editable,
                                false,
                            )
                            .on_click(cx.listener(
                                |shell, _, window, cx| shell.choose_runtime_path(true, window, cx),
                            )),
                        )
                        .child(
                            self.runtime_button("runtime-verify", "验证 rpi", verifiable, true)
                                .on_click(cx.listener(|shell, _, window, cx| {
                                    shell.verify_runtime(window, cx);
                                })),
                        ),
                )
            });
        let actions = div()
            .flex()
            .flex_wrap()
            .justify_end()
            .gap_2()
            .mt_1()
            .when(!busy && !ready, |row| {
                row.child(
                    self.runtime_button("runtime-remote", "连接远程节点", true, false)
                        .on_click(cx.listener(|shell, _, window, cx| {
                            shell.close_runtime_dialog(window, cx);
                            if !shell.runtime_dialog_open() {
                                crate::updates::Updates::start(shell.automatic_updates(), cx);
                                shell.open_connection_settings(window, cx);
                            }
                        })),
                )
            })
            .when(!busy && !ready, |row| {
                row.child(
                    self.runtime_button("runtime-recheck", "重新检测", true, false)
                        .on_click(cx.listener(|shell, _, window, cx| {
                            if let Some(setup) =
                                shell.startup.as_mut().filter(|setup| !setup.busy())
                            {
                                setup.path.finish_composition();
                                setup.editing_path = false;
                                setup.focus.focus(window);
                                setup.begin(Selection::Automatic);
                                cx.notify();
                            }
                        })),
                )
            })
            .when(setup.status.can_cancel(), |row| {
                let label = if setup.cancelling {
                    "正在取消…"
                } else if setup.downloading {
                    "取消下载"
                } else {
                    "取消检查"
                };
                row.child(
                    self.runtime_button("runtime-cancel", label, !setup.cancelling, false)
                        .on_click(cx.listener(|shell, _, window, cx| {
                            shell.close_runtime_dialog(window, cx);
                        })),
                )
            })
            .when(ready, |row| {
                row.child(
                    self.runtime_button(
                        "runtime-done",
                        if setup.loading {
                            "正在打开…"
                        } else {
                            "返回工作台"
                        },
                        !busy,
                        true,
                    )
                    .on_click(
                        cx.listener(|shell, _, window, cx| shell.load_local_runtime(window, cx)),
                    ),
                )
            });
        let dialog = div()
            .id("runtime-dialog")
            .track_focus(&setup.focus)
            .tab_group()
            .w_full()
            .max_w(px(560.0))
            .max_h_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_3()
            .p(px(22.0))
            .bg(palette.bg)
            .border_1()
            .border_color(palette.strong_line)
            .rounded(px(13.0))
            .shadow_lg()
            .capture_key_down(
                cx.listener(|shell, event: &gpui::KeyDownEvent, window, cx| {
                    let key = event.keystroke.key.as_str();
                    if key == "escape" && !shell.composer_is_marked() {
                        shell.close_runtime_dialog(window, cx);
                        cx.stop_propagation();
                    } else if key == "tab"
                        && let Some(setup) = &shell.startup
                    {
                        let initial = window.focused(cx);
                        loop {
                            if event.keystroke.modifiers.shift {
                                window.focus_prev();
                            } else {
                                window.focus_next();
                            }
                            if setup.focus.contains_focused(window, cx)
                                || window.focused(cx) == initial
                            {
                                break;
                            }
                        }
                        cx.stop_propagation();
                    }
                }),
            )
            .child(heading)
            .child(self.text("验证 rpi 后打开本机工作区。", 12.0, palette.muted))
            .child(phase)
            .when(!busy && !ready, |dialog| dialog.child(choices))
            .when(ready || setup.editing_path, |dialog| dialog.child(options))
            .when(
                setup.status.phase == Phase::Downloading && !setup.cancelling,
                |dialog| {
                    let progress = setup
                        .status
                        .received
                        .saturating_mul(100)
                        .checked_div(setup.status.total)
                        .map(|percent| percent.min(100));
                    let label = progress.map_or_else(
                        || {
                            format!(
                                "正在下载 · {:.1} MB",
                                setup.status.received as f64 / 1_000_000.0
                            )
                        },
                        |percent| format!("正在下载 · {percent}%"),
                    );
                    dialog
                        .child(self.text(label, 12.0, palette.muted))
                        .when_some(progress, |dialog, percent| {
                            dialog.child(self.install_progress_bar(percent))
                        })
                },
            )
            .child(actions);
        div()
            .absolute()
            .inset_0()
            .occlude()
            .bg(gpui::rgba(0x00000055))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .px_3()
            .py_4()
            .child(dialog)
    }
}
