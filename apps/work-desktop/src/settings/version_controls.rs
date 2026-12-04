use std::path::Path;

use gpui::{
    Context, Div, FocusHandle, FontWeight, PathPromptOptions, PromptButton, PromptLevel, Stateful,
    Window, div, prelude::*, px,
};
use work_update::native::gpui::{NetworkField, NetworkSettings};

use super::{Field, HostStatus, InstallFeedback, SaveStatus, Shell, UpdateStatus, Updates};
use crate::{icons::icon, shell::editor::SearchInput, updates::HostPathStatus};

pub(in crate::shell) struct NetworkForm {
    scope: FocusHandle,
    proxy: SearchInput,
    cdn: SearchInput,
    error: Option<&'static str>,
}

impl NetworkForm {
    pub(in crate::shell) fn input(&self, field: NetworkField) -> &SearchInput {
        match field {
            NetworkField::Proxy => &self.proxy,
            NetworkField::Cdn => &self.cdn,
        }
    }

    pub(in crate::shell) fn input_mut(&mut self, field: NetworkField) -> &mut SearchInput {
        match field {
            NetworkField::Proxy => &mut self.proxy,
            NetworkField::Cdn => &mut self.cdn,
        }
    }
}

fn app_candidate(status: &UpdateStatus) -> Option<(&str, bool)> {
    match status {
        UpdateStatus::Available(release) => Some((&release.manifest.version, false)),
        UpdateStatus::Ready { version, .. } => Some((version, true)),
        _ => None,
    }
}

impl Shell {
    pub(super) fn update_network_button(&self, cx: &Context<Self>) -> Stateful<Div> {
        self.setting_choice(
            "settings-update-network",
            self.tr("代理设置和 CDN 加速", "Proxy and CDN Settings"),
            false,
        )
        .track_focus(&self.settings.update_network_button)
        .on_click(cx.listener(|shell, _, window, cx| {
            shell.open_update_network(window, cx);
        }))
    }

    fn open_update_network(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let network = &self.preferences.update_network;
        let mut proxy = SearchInput::new(cx);
        proxy.set_value(network.proxy().unwrap_or_default());
        let mut cdn = SearchInput::new(cx);
        cdn.set_value(network.cdn().unwrap_or_default());
        proxy.focus.focus(window);
        self.settings.update_network_form = Some(NetworkForm {
            scope: cx.focus_handle(),
            proxy,
            cdn,
            error: None,
        });
        cx.notify();
    }

    pub(super) fn update_network_modal_focus(&self) -> Option<&FocusHandle> {
        self.settings
            .update_network_form
            .as_ref()
            .map(|form| &form.scope)
    }

    pub(super) fn close_update_network(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.settings.update_network_form.take().is_none() {
            return false;
        }
        self.settings.update_network_button.focus(window);
        cx.notify();
        true
    }

    fn save_update_network(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &self.settings.update_network_form else {
            return;
        };
        let network = NetworkSettings::parse(&form.proxy.buffer.text, &form.cdn.buffer.text);
        let error = match network {
            Ok(network) => {
                let previous = std::mem::replace(&mut self.preferences.update_network, network);
                if self.settings.file.save(&mut self.preferences).is_ok() {
                    self.device_preferences_changed();
                    self.settings.save_status = SaveStatus::Saved;
                    self.sync_update_network(cx);
                    self.close_update_network(window, cx);
                    return;
                }
                self.preferences.update_network = previous;
                self.tr(
                    "保存更新网络设置失败。",
                    "Could not save update network settings.",
                )
            }
            Err(NetworkField::Proxy) => {
                form.proxy.focus.focus(window);
                self.tr(
                    "请输入仅含主机和端口的 HTTP、HTTPS、SOCKS5 或 SOCKS5H 代理地址。",
                    "Enter an HTTP, HTTPS, SOCKS5, or SOCKS5H proxy URL with a host and optional port.",
                )
            }
            Err(NetworkField::Cdn) => {
                form.cdn.focus.focus(window);
                self.tr(
                    "请输入 CDN 的 HTTPS 发布目录地址。",
                    "Enter the HTTPS releases directory of the CDN.",
                )
            }
        };
        if let Some(form) = &mut self.settings.update_network_form {
            form.error = Some(error);
        }
        cx.notify();
    }

    pub(super) fn update_network_modal(
        &self,
        height: f32,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let form = self.settings.update_network_form.as_ref()?;
        let palette = self.palette;
        let field = |field, label, clear_label, id| {
            let input = form.input(field);
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(self.text(label, 13.0, palette.text))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .min_w_0()
                        .min_h(px(42.0))
                        .px_2()
                        .rounded(px(6.0))
                        .border_1()
                        .border_color(if input.focus.is_focused(window) {
                            palette.info
                        } else {
                            palette.line
                        })
                        .bg(palette.subtle)
                        .child(self.update_network_input(field, cx))
                        .when(!input.buffer.text.is_empty(), |row| {
                            row.child(
                                self.navigation_tooltip(
                                    self.button(id, "")
                                        .child(icon("x", 14.0, palette.muted))
                                        .on_click(cx.listener(move |shell, _, window, cx| {
                                            if let Some(form) =
                                                &mut shell.settings.update_network_form
                                            {
                                                let input = form.input_mut(field);
                                                input.clear();
                                                input.focus.focus(window);
                                                cx.notify();
                                            }
                                        })),
                                    clear_label,
                                ),
                            )
                        }),
                )
        };
        let content = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(self.text(
                self.tr(
                    "用于检查和下载 WorkrPi 更新。留空则使用默认设置。",
                    "Used to check for and download WorkrPi updates. Leave either field blank to use its default.",
                ),
                13.0,
                palette.muted,
            ))
            .child(field(
                NetworkField::Proxy,
                self.tr("代理地址", "Proxy URL"),
                self.tr("清空代理地址", "Clear proxy URL"),
                "clear-update-proxy",
            ))
            .child(field(
                NetworkField::Cdn,
                self.tr("CDN 发布目录", "CDN Releases URL"),
                self.tr("清空 CDN 发布目录", "Clear CDN releases URL"),
                "clear-update-cdn",
            ))
            .child(self.text(
                self.tr("CDN 发布目录需提供 latest.json 和对应版本的下载文件。", "The CDN releases directory must provide latest.json and the versioned download files."),
                12.0,
                palette.muted,
            ))
            .when_some(form.error, |panel, error| {
                panel.child(self.text(error, 13.0, palette.danger))
            })
            .child(
                div().flex().flex_wrap().justify_end().gap_2()
                    .child(
                        self.dialog_button("cancel-update-network", self.tr("取消", "Cancel"), true, false)
                            .tab_index(0)
                            .on_click(cx.listener(|shell, _, window, cx| {
                                shell.close_update_network(window, cx);
                            })),
                    )
                    .child(
                        self.dialog_button("save-update-network", self.tr("保存", "Save"), true, true)
                            .tab_index(0)
                            .on_click(cx.listener(|shell, _, window, cx| {
                                shell.save_update_network(window, cx);
                            })),
                    ),
            );
        Some(self.settings_modal(
            (
                "update-network-modal",
                self.tr("代理设置和 CDN 加速", "Proxy and CDN Settings"),
            ),
            &form.scope,
            height,
            content,
            Self::close_update_network,
            cx,
        ))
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
            &format!("{action} · WorkrPi v{version}"),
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
                "将下载并验证官方 rpi 版本。下次打开 WorkrPi 时启用，当前会话可继续运行。",
                "Download and verify the official rpi release. It takes effect the next time you open WorkrPi. Current conversations can keep running.",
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
        let text = format!("{label} · {}", super::host_path::display(path));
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
                match &update.host_status {
                    HostStatus::Available(_) | HostStatus::Staged(_) => self.install_feedback(
                        "settings-host-update-status",
                        status,
                        InstallFeedback::UpdateAvailable,
                    ),
                    HostStatus::Failed { .. } => self.text(status, 13.0, palette.danger),
                    _ => self.text(status, 13.0, palette.muted),
                }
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
        let can_install = update.host_update_candidate().is_some();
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
                .when(
                    !can_install && self.settings.target == Some(Field::HostUpdate),
                    |button| button.track_focus(&self.settings.target_focus),
                )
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
            .when(can_install, |actions| {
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
