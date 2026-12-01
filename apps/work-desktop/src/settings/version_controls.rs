use std::path::Path;

use gpui::{
    Context, Div, FontWeight, PathPromptOptions, PromptButton, PromptLevel, Window, div,
    prelude::*, px,
};

use super::{HostStatus, Shell, UpdateStatus, Updates, VERSION, icon};
use crate::updates::HostPathStatus;

fn app_candidate(status: &UpdateStatus) -> Option<(&str, bool)> {
    match status {
        UpdateStatus::Available(release) => Some((&release.manifest.version, false)),
        UpdateStatus::Ready { version, .. } => Some((version, true)),
        _ => None,
    }
}

impl Shell {
    pub(in crate::shell) fn titlebar_versions(&self, cx: &mut Context<Self>) -> Div {
        let update = cx.global::<Updates>();
        let app_update = app_candidate(&update.status);
        let host_update = update.host_update_candidate();
        let host_version = match &update.host_status {
            HostStatus::Staged(host) => {
                format!("{} v{}", self.tr("待启用", "Pending"), host.version)
            }
            _ => update.host_runtime.as_ref().map_or_else(
                || self.tr("宿主 —", "Host —").to_owned(),
                |host| format!("{} v{}", self.tr("宿主", "Host"), host.version),
            ),
        };
        let app_label = app_update.map(|(version, ready)| {
            if ready {
                format!(
                    "{} v{version}",
                    self.tr("重启并安装 RPI Work", "Restart and install RPI Work")
                )
            } else {
                format!(
                    "{} v{version}",
                    self.tr("下载 RPI Work", "Download RPI Work")
                )
            }
        });
        let host_label = host_update.map(|release| {
            format!(
                "{} v{}",
                self.tr("更新 rpi 宿主至", "Update rpi Host to"),
                release.version
            )
        });
        div()
            .flex()
            .flex_col()
            .w(px(123.0))
            .flex_none()
            .ml_1()
            .child(self.titlebar_version_row(
                "titlebar-app-version",
                format!("RPI Work v{VERSION}"),
                app_label,
                cx,
            ))
            .child(self.titlebar_version_row("titlebar-host-version", host_version, host_label, cx))
    }

    fn titlebar_version_row(
        &self,
        id: &'static str,
        version: String,
        update_label: Option<String>,
        cx: &mut Context<Self>,
    ) -> Div {
        let palette = self.palette;
        div()
            .flex()
            .items_center()
            .h(px(17.0))
            .min_w_0()
            .gap_0p5()
            .child(self.text(version, 11.0, palette.muted).min_w_0().truncate())
            .when_some(update_label, |row, label| {
                row.child(
                    self.navigation_tooltip(
                        self.navigation_control(
                            self.button_frame(id),
                            self.navigation_keyboard_enabled(),
                        )
                        .size(px(17.0))
                        .flex_none()
                        .rounded(px(4.0))
                        .bg(palette.hover)
                        .child(icon("arrow-up", 11.0, palette.info))
                        .on_click(cx.listener(
                            move |shell, _, window, cx| {
                                if shell.navigation_keyboard_enabled() {
                                    if id == "titlebar-app-version" {
                                        shell.confirm_app_update(window, cx);
                                    } else {
                                        shell.confirm_host_update(window, cx);
                                    }
                                }
                            },
                        )),
                        label,
                    ),
                )
            })
    }

    pub(super) fn confirm_app_update(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((version, ready)) = app_candidate(&cx.global::<Updates>().status) else {
            return;
        };
        let version = version.to_owned();
        let (action, detail) = if ready {
            (
                self.tr("重启并安装", "Restart and Install"),
                self.tr("重启会关闭所有工作台窗口。请先保存草稿，并等待正在运行的任务结束。", "Restarting closes all workbench windows. Save drafts and wait for running tasks to finish."),
            )
        } else {
            (
                self.tr("下载更新", "Download Update"),
                self.tr(
                    "下载完成后，可在方便时重启并安装。",
                    "After the download, restart and install when you’re ready.",
                ),
            )
        };
        let answer = window.prompt(
            if ready {
                PromptLevel::Warning
            } else {
                PromptLevel::Info
            },
            &format!("{action} · RPI Work v{version}"),
            Some(detail),
            &[
                PromptButton::ok(action),
                PromptButton::cancel(self.tr("稍后", "Later")),
            ],
            cx,
        );
        cx.spawn(async move |_, cx| {
            if answer.await == Ok(0) {
                let _ = cx.update(|cx| {
                    if app_candidate(&cx.global::<Updates>().status)
                        == Some((version.as_str(), ready))
                    {
                        if ready {
                            Updates::install(cx)
                        } else {
                            Updates::download(cx)
                        }
                    }
                });
            }
        })
        .detach();
    }

    fn confirm_host_update(&self, window: &mut Window, cx: &mut Context<Self>) {
        let update = cx.global::<Updates>();
        let Some(release) = update.host_update_candidate() else {
            return;
        };
        let Some(current) = &update.host_runtime else {
            return;
        };
        let current = &current.version;
        let version = release.version.clone();
        let action = self.tr("更新宿主", "Update Host");
        let answer = window.prompt(
            PromptLevel::Info,
            &format!("{action} · v{current} → v{version}"),
            Some(self.tr(
                "将下载并验证官方 rpi 版本。下次打开 RPI Work 时启用，当前会话可继续运行。",
                "Download and verify the official rpi release. It takes effect the next time you open RPI Work. Current conversations can keep running.",
            )),
            &[PromptButton::ok(action), PromptButton::cancel(self.tr("稍后", "Later"))],
            cx,
        );
        cx.spawn(async move |_, cx| {
            if answer.await == Ok(0) {
                let _ = cx.update(|cx| Updates::install_host(&version, cx));
            }
        })
        .detach();
    }

    fn choose_host_path(&self, cx: &mut Context<Self>) {
        if !Updates::begin_host_path_choice(cx) {
            return;
        }
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(
                self.tr("选择 rpi 可执行文件", "Choose rpi Executable")
                    .into(),
            ),
        });
        let picker_error = self.tr("无法打开文件选择器。", "Could not open the file picker.");
        cx.spawn(async move |_, cx| {
            let selection = match picker.await {
                Ok(Ok(paths)) => Ok(paths.and_then(|paths| paths.into_iter().next())),
                _ => Err(picker_error.to_owned()),
            };
            let _ = cx.update(|cx| Updates::finish_host_path_choice(selection, cx));
        })
        .detach();
    }

    fn host_path_line(&self, id: &'static str, label: &str, path: &Path) -> Div {
        let text = format!("{label} · {}", path.display());
        div().mt_1().child(
            self.navigation_tooltip(
                self.text(text.clone(), 13.0, self.palette.muted)
                    .id(id)
                    .truncate(),
                text,
            ),
        )
    }

    pub(super) fn host_update_settings(&self, cx: &mut Context<Self>) -> Div {
        let palette = self.palette;
        let update = cx.global::<Updates>();
        let heading = update.host_runtime.as_ref().map_or_else(
            || self.tr("rpi 宿主", "rpi Host").to_owned(),
            |host| format!("{} v{}", self.tr("rpi 宿主", "rpi Host"), host.version),
        );
        let status = match &update.host_status {
            HostStatus::Idle if update.host_runtime.is_none() => self
                .tr(
                    "连接本机 rpi 后可查看版本和检查更新。",
                    "Connect to a local rpi host to see its version and check for updates.",
                )
                .to_owned(),
            HostStatus::Idle => self.tr("尚未检查更新。", "No update check yet.").to_owned(),
            HostStatus::Checking => self
                .tr("正在检查宿主更新…", "Checking for host updates…")
                .to_owned(),
            HostStatus::Current => self
                .tr("已是最新版本。", "You’re on the latest version.")
                .to_owned(),
            HostStatus::Available(release) => format!(
                "{} v{}",
                self.tr("可更新至", "Update available"),
                release.version
            ),
            HostStatus::Installing(version) => format!(
                "{} v{version}",
                self.tr("正在下载并验证", "Downloading and verifying")
            ),
            HostStatus::Staged(host) => format!(
                "v{} {}",
                host.version,
                self.tr(
                    "已准备就绪，下次启动本机工作台时启用。",
                    "is ready and will be used the next time you launch the local workbench."
                )
            ),
            HostStatus::Failed { error, .. } => format!(
                "{} · {error}",
                self.tr("宿主更新失败", "Host update failed")
            ),
        };
        let details = div()
            .child(
                self.text(heading, 14.0, palette.text)
                    .font_weight(FontWeight::MEDIUM),
            )
            .map(
                |details| match (&update.host_runtime, &update.host_status) {
                    (Some(host), _) => details.child(self.host_path_line(
                        "current-host-path",
                        self.tr("当前路径", "Current Path"),
                        &host.path,
                    )),
                    (None, HostStatus::Staged(_)) => details,
                    (None, _) => details.when_some(
                        update.configured_host_path.as_deref(),
                        |details, path| {
                            details.child(self.host_path_line(
                                "configured-host-path",
                                self.tr("已配置路径", "Configured Path"),
                                path,
                            ))
                        },
                    ),
                },
            )
            .when_some(update.staged_host(), |details, host| {
                details.child(self.host_path_line(
                    "staged-host-path",
                    self.tr("待启用路径", "Pending Path"),
                    &host.path,
                ))
            })
            .child(
                self.text(
                    status,
                    13.0,
                    if matches!(update.host_status, HostStatus::Failed { .. }) {
                        palette.danger
                    } else {
                        palette.muted
                    },
                )
                .mt_1(),
            )
            .map(|details| match &update.host_path_status {
                HostPathStatus::Verifying => details.child(
                    self.text(
                        self.tr("正在验证 rpi 可执行文件…", "Verifying the rpi executable…"),
                        13.0,
                        palette.muted,
                    )
                    .mt_1(),
                ),
                HostPathStatus::Failed(error) => {
                    details.child(self.text(error.clone(), 13.0, palette.danger).mt_1())
                }
                _ => details,
            });
        div()
            .flex()
            .flex_col()
            .gap_2()
            .border_t_1()
            .border_color(palette.line)
            .py_3()
            .child(details)
            .child(self.host_update_actions(cx))
    }

    fn host_update_actions(&self, cx: &mut Context<Self>) -> Div {
        let update = cx.global::<Updates>();
        let can_choose = update.can_choose_host_path();
        div()
            .flex()
            .flex_wrap()
            .gap_2()
            .child(
                self.dialog_button(
                    "settings-choose-rpi-path",
                    self.tr("选择 rpi 路径", "Choose rpi Path"),
                    can_choose,
                    false,
                )
                .h(px(if self.settings.compact { 44.0 } else { 34.0 }))
                .when(can_choose, |button| {
                    button
                        .tab_index(0)
                        .on_click(cx.listener(|shell, _, _, cx| shell.choose_host_path(cx)))
                }),
            )
            .when(update.can_check_host(), |actions| {
                actions.child(
                    self.setting_choice(
                        "settings-check-host-update",
                        self.tr("检查更新", "Check for Updates"),
                        false,
                    )
                    .on_click(cx.listener(|_, _, _, cx| Updates::check_host(cx))),
                )
            })
            .when(update.host_update_candidate().is_some(), |actions| {
                actions.child(
                    self.setting_choice(
                        "settings-install-host-update",
                        self.tr("更新宿主", "Update Host"),
                        true,
                    )
                    .on_click(
                        cx.listener(|shell, _, window, cx| shell.confirm_host_update(window, cx)),
                    ),
                )
            })
    }
}
