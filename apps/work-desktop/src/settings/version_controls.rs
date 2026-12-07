use std::path::Path;

use gpui::{
    Context, Div, FontWeight, PathPromptOptions, PromptButton, PromptLevel, Window, div,
    prelude::*, px,
};
use work_update::native::gpui::{NetworkField, NetworkSettings};

use super::{Field, HostStatus, InstallFeedback, SaveStatus, Shell, UpdateStatus, Updates};
use crate::{
    icons::icon,
    shell::editor::SearchInput,
    updates::{HostInstallProgress, HostPathStatus, HostReload},
};

pub(in crate::shell) struct NetworkForm {
    github_prefix: SearchInput,
    proxy: SearchInput,
    cdn: SearchInput,
    error: Option<&'static str>,
}

impl NetworkForm {
    pub(in crate::shell) fn input(&self, field: NetworkField) -> &SearchInput {
        match field {
            NetworkField::Proxy => &self.proxy,
            NetworkField::Cdn => &self.cdn,
            NetworkField::GitHubPrefix => &self.github_prefix,
        }
    }

    pub(in crate::shell) fn input_mut(&mut self, field: NetworkField) -> &mut SearchInput {
        match field {
            NetworkField::Proxy => &mut self.proxy,
            NetworkField::Cdn => &mut self.cdn,
            NetworkField::GitHubPrefix => &mut self.github_prefix,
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
    pub(super) fn ensure_download_network_form(&mut self, cx: &mut Context<Self>) {
        if self.settings.update_network_form.is_some() {
            return;
        }
        let network = self.download_network();
        let mut proxy = SearchInput::new(cx);
        proxy.set_value(network.proxy().unwrap_or_default());
        let mut cdn = SearchInput::new(cx);
        cdn.set_value(network.cdn().unwrap_or_default());
        let mut github_prefix = SearchInput::new(cx);
        github_prefix.set_value(network.github_prefix().unwrap_or_default());
        self.settings.update_network_form = Some(NetworkForm {
            proxy,
            cdn,
            github_prefix,
            error: None,
        });
    }

    fn save_update_network(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &self.settings.update_network_form else {
            return;
        };
        let network = NetworkSettings::parse(
            &form.proxy.buffer.text,
            &form.cdn.buffer.text,
            &form.github_prefix.buffer.text,
        );
        let error = match network {
            Ok(network) => {
                let previous = std::mem::replace(&mut self.preferences.update_network, network);
                if self.settings.file.save(&mut self.preferences).is_ok() {
                    self.device_preferences_changed();
                    self.settings.save_status = SaveStatus::Saved;
                    self.sync_update_network(cx);
                    let form = self.settings.update_network_form.as_mut().unwrap();
                    let network = &self.preferences.update_network;
                    form.proxy.set_value(network.proxy().unwrap_or_default());
                    form.cdn.set_value(network.cdn().unwrap_or_default());
                    form.github_prefix
                        .set_value(network.github_prefix().unwrap_or_default());
                    form.error = None;
                    cx.notify();
                    return;
                }
                self.preferences.update_network = previous;
                self.tr(
                    "保存下载网络设置失败。",
                    "Could not save download network settings.",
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
            Err(NetworkField::GitHubPrefix) => {
                form.github_prefix.focus.focus(window);
                self.tr(
                    "请输入 HTTPS 加速源地址。",
                    "Enter an HTTPS accelerator URL.",
                )
            }
        };
        if let Some(form) = &mut self.settings.update_network_form {
            form.error = Some(error);
        }
        cx.notify();
    }

    pub(super) fn download_network_settings(&self, window: &Window, cx: &Context<Self>) -> Div {
        let Some(form) = &self.settings.update_network_form else {
            return div();
        };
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
        let sources = std::iter::once((self.tr("直连", "Direct"), ""))
            .chain(work_host::GITHUB_PREFIX_PRESETS.iter().copied())
            .enumerate()
            .map(|(index, (label, url))| {
                let selected = form.github_prefix.buffer.text.trim().trim_end_matches('/')
                    == url.trim_end_matches('/');
                self.setting_choice(("download-source", index), label, selected)
                    .on_click(cx.listener(move |shell, _, _, cx| {
                        if let Some(form) = &mut shell.settings.update_network_form {
                            form.github_prefix.set_value(url);
                            form.error = None;
                            cx.notify();
                        }
                    }))
            });
        let changed = NetworkSettings::parse(
            &form.proxy.buffer.text,
            &form.cdn.buffer.text,
            &form.github_prefix.buffer.text,
        )
        .map_or(true, |network| network != *self.download_network());
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(self.text(
                self.tr(
                    "应用更新、rpi 宿主和本机资源库的下载共用此设置。",
                    "App updates, the rpi host, and the local resource library share these download settings.",
                ),
                13.0,
                palette.muted,
            ))
            .child(self.text(self.tr("GitHub 加速源", "GitHub Accelerator"), 14.0, palette.text))
            .child(div().flex().flex_wrap().gap_2().children(sources))
            .child(field(
                NetworkField::GitHubPrefix,
                self.tr("加速源地址", "Accelerator URL"),
                self.tr("清空加速源地址", "Clear accelerator URL"),
                "clear-github-prefix",
            ))
            .child(field(
                NetworkField::Proxy,
                self.tr("代理地址", "Proxy URL"),
                self.tr("清空代理地址", "Clear proxy URL"),
                "clear-update-proxy",
            ))
            .child(self.text(
                self.tr("代理留空时使用系统网络设置。", "Leave the proxy blank to use the default network settings."),
                12.0,
                palette.muted,
            ))
            .when(!form.cdn.buffer.text.is_empty() || self.download_network().cdn().is_some(), |body| {
                body.child(field(
                    NetworkField::Cdn,
                    self.tr("原桌面更新 CDN", "Existing Desktop Updates CDN"),
                    self.tr("清空原桌面更新 CDN", "Clear existing desktop updates CDN"),
                    "clear-update-cdn",
                ))
            })
            .when_some(form.error, |body, error| body.child(self.text(error, 13.0, palette.danger)))
            .child(div().flex().justify_end().child(
                self.dialog_button("save-update-network", self.tr("保存", "Save"), changed, true)
                    .when(changed, |button| button.tab_index(0).on_click(cx.listener(|shell, _, window, cx| {
                        shell.save_update_network(window, cx);
                    })))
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
                "将下载并验证官方 rpi 版本。新会话自动使用新版，已有会话可以在空闲后重启。",
                "Download and verify the official rpi release. New conversations use it automatically. Existing conversations can restart once idle.",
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

    fn restart_idle_session_hosts(&mut self, cx: &mut Context<Self>) {
        let update = cx.global::<Updates>();
        let Some(node) = self.node.as_ref().filter(|node| node.is_local()) else {
            return;
        };
        if !matches!(
            update.host_reload,
            Some(HostReload::Ready | HostReload::Blocked | HostReload::Failed)
        ) || matches!(update.host_status, HostStatus::Installing { .. })
            || self.local_node_unavailable()
        {
            return;
        }
        let work = node.release_idle_session_hosts();
        cx.global_mut::<Updates>().host_reload = Some(HostReload::Restarting);
        cx.spawn(async move |this, cx| {
            let report = work.await.ok().and_then(Result::ok);
            let _ = cx.update(|cx| {
                cx.global_mut::<Updates>().host_reload = Some(match &report {
                    Some(report) if report.blocked.is_empty() => HostReload::Done,
                    Some(_) => HostReload::Blocked,
                    None => HostReload::Failed,
                });
                let _ = this.update(cx, |shell, cx| {
                    if shell.node.as_ref().is_some_and(|node| node.is_local())
                        && report.is_some_and(|report| {
                            shell.session.is_some_and(|index| {
                                report.released.contains(&shell.snapshot.sessions[index].id)
                            })
                        })
                    {
                        shell.rebind_session(cx);
                    }
                });
            });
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
            HostStatus::Installing { version, progress } => match progress {
                HostInstallProgress::Preparing => format!(
                    "{} v{version}",
                    self.tr("正在准备下载", "Preparing download")
                ),
                HostInstallProgress::Downloading(percent) => format!(
                    "{} v{version} · {percent}%",
                    self.tr("正在下载", "Downloading")
                ),
                HostInstallProgress::Verifying => {
                    format!("{} v{version}", self.tr("正在校验", "Verifying"))
                }
                HostInstallProgress::Extracting => format!(
                    "{} v{version}",
                    self.tr("正在解压并验证宿主", "Extracting and validating host")
                ),
            },
            HostStatus::Installed(host) => format!(
                "v{} {}",
                host.version,
                self.tr(
                    "已安装，新会话将自动使用此版本。",
                    "installed. New conversations use this version automatically."
                )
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
                    HostStatus::Installed(_) => self.install_feedback(
                        "settings-host-update-status",
                        status,
                        InstallFeedback::Success,
                    ),
                    HostStatus::Failed { .. } => self.text(status, 13.0, palette.danger),
                    _ => self.text(status, 13.0, palette.muted),
                }
                .mt_1(),
            )
            .map(|details| match update.host_status {
                HostStatus::Installing {
                    progress: HostInstallProgress::Downloading(percent),
                    ..
                } => details.child(self.install_progress_bar(percent).mt_2().max_w(px(280.0))),
                _ => details,
            })
            .when_some(update.host_reload, |details, reload| {
                let message = match reload {
                    HostReload::Ready => self.tr(
                        "已有会话可在空闲后重启，历史会保留。",
                        "Restart existing conversations when idle. Their history is preserved.",
                    ),
                    HostReload::Restarting => {
                        self.tr("正在重启空闲会话宿主…", "Restarting idle session hosts…")
                    }
                    HostReload::Done => self.tr(
                        "已重启空闲会话宿主。",
                        "Idle session hosts have been restarted.",
                    ),
                    HostReload::Blocked => self.tr(
                        "部分会话仍在运行或排队。请在结束后重试。",
                        "Some conversations are running or queued. Retry after they finish.",
                    ),
                    HostReload::Failed => self.tr(
                        "未能确认会话重启结果，请重试。",
                        "Could not confirm the session restart. Try again.",
                    ),
                };
                details.child(self.text(message, 13.0, palette.muted).mt_1())
            })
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
            .when(
                matches!(
                    update.host_reload,
                    Some(HostReload::Ready | HostReload::Blocked | HostReload::Failed)
                ) && !matches!(update.host_status, HostStatus::Installing { .. })
                    && self.node.as_ref().is_some_and(|node| node.is_local())
                    && !self.local_node_unavailable(),
                |actions| {
                    actions.child(
                        self.setting_choice(
                            "settings-restart-idle-sessions",
                            self.tr("重启空闲会话", "Restart Idle Conversations"),
                            false,
                        )
                        .on_click(
                            cx.listener(|shell, _, _, cx| shell.restart_idle_session_hosts(cx)),
                        ),
                    )
                },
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
