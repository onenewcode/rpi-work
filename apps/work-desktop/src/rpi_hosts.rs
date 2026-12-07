//! Settings for WorkrPi's session launch mode.
use gpui::{
    Context, Div, Entity, FocusHandle, FontWeight, PromptButton, PromptLevel, Window, div,
    prelude::*,
};
use gpui_component::input::{Input, InputState};

use super::Shell;
use crate::host_mode::{self, Preferences};

#[derive(Default)]
pub(super) struct Panel {
    preferences: Option<Preferences>,
    supported: Option<bool>,
    current: Option<u16>,
    reading: bool,
    saving: bool,
    notice: Option<(String, bool)>,
    modal: Option<Advanced>,
}

struct Advanced {
    focus: FocusHandle,
    area: Entity<InputState>,
    max: Entity<InputState>,
    idle: Entity<InputState>,
}

impl Shell {
    pub(super) fn read_rpi_host_preferences(&mut self, cx: &mut Context<Self>) {
        if !cfg!(unix) || self.rpi_hosts.reading || self.rpi_hosts.saving {
            return;
        }
        self.rpi_hosts.reading = true;
        let selected = cx
            .global::<crate::updates::Updates>()
            .host_runtime
            .as_ref()
            .map(|runtime| runtime.path.clone());
        let job = cx.background_executor().spawn(async move {
            let prefs = host_mode::read_preferences()?;
            let runtime = selected.or_else(|| work_host::setup::runtime_executable().ok());
            let supported = runtime.as_deref().is_some_and(host_mode::supported);
            let current = runtime
                .as_deref()
                .filter(|_| supported)
                .and_then(|runtime| host_mode::current_sessions(runtime, &prefs));
            Ok::<_, String>((prefs, supported, current))
        });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |shell, cx| {
                let panel = &mut shell.rpi_hosts;
                panel.reading = false;
                match result {
                    Ok((prefs, supported, current)) => {
                        panel.preferences = Some(prefs);
                        panel.supported = Some(supported);
                        panel.current = current;
                    }
                    Err(error) => panel.notice = Some((error, true)),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn save_host_preferences(
        &mut self,
        prefs: Preferences,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panel = &mut self.rpi_hosts;
        let Some(expected) = panel.preferences.clone() else {
            return;
        };
        if panel.saving || panel.reading || expected == prefs {
            return;
        }
        panel.saving = true;
        panel.notice = None;
        let save = cx.background_executor().spawn(async move {
            host_mode::save_preferences(&expected, &prefs)?;
            Ok::<_, String>(prefs)
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = save.await;
            let prompt = cx.update(|window, cx| this.update(cx, |shell, cx| {
                let supported = shell.rpi_hosts.supported == Some(true);
                shell.rpi_hosts.saving = false;
                let answer = match result {
                    Ok(saved) => {
                        shell.rpi_hosts.preferences = Some(saved);
                        shell.rpi_hosts.current = None;
                        let notice = shell.tr("已保存。新会话将使用此设置。", "Saved. New conversations will use this setting.");
                        shell.rpi_hosts.notice = Some((notice.to_owned(), false));
                        if supported && shell.node.as_ref().is_some_and(crate::data::Node::is_local) && !shell.local_node_unavailable() {
                            Some(window.prompt(PromptLevel::Warning,
                                shell.tr("将新设置应用到已有会话？", "Apply the new settings to existing conversations?"),
                                Some(shell.tr("重启会话可能中断正在执行的任务。立即应用只会重启空闲会话。选择取消后，设置只在新开的会话中生效。", "Restarting conversations can interrupt tasks. Apply now restarts idle conversations only. Cancel keeps the change for newly opened conversations.")),
                                &[PromptButton::ok(shell.tr("重启空闲会话", "Restart Idle Conversations")), PromptButton::cancel(shell.tr("取消，仅用于新会话", "Cancel and Apply to New Conversations"))], cx))
                        } else { None }
                    }
                    Err(error) => {
                        shell.rpi_hosts.notice = Some((error, true));
                        None
                    }
                };
                cx.notify();
                answer
            }));
            if let Ok(Ok(Some(answer))) = prompt && answer.await == Ok(0) {
                let _ = this.update(cx, |shell, cx| shell.apply_host_preferences(cx));
            } else {
                let _ = this.update(cx, |shell, cx| shell.read_rpi_host_preferences(cx));
            }
        }).detach();
        cx.notify();
    }

    fn apply_host_preferences(&mut self, cx: &mut Context<Self>) {
        let Some(node) = self.node.as_ref().filter(|node| node.is_local()) else {
            return;
        };
        let request = node.release_idle_session_hosts();
        self.rpi_hosts.saving = true;
        cx.spawn(async move |this, cx| {
            let report = request.await.ok().and_then(Result::ok);
            let _ = this.update(cx, |shell, cx| {
                shell.rpi_hosts.saving = false;
                let (notice, error) = match &report {
                    Some(report) if report.blocked.is_empty() => (shell.tr("空闲会话已应用新设置。", "The new settings were applied to idle conversations."), false),
                    Some(_) => (shell.tr("部分会话仍在使用，新设置会在下次打开时生效。", "Some conversations are still in use and will pick up the settings when reopened."), false),
                    None => (shell.tr("设置已保存。无法重启已有会话。", "The settings were saved. Existing conversations could not be restarted."), true),
                };
                shell.rpi_hosts.notice = Some((notice.to_owned(), error));
                if report.is_some_and(|report| shell.session.is_some_and(|index| {
                    shell.snapshot.sessions.get(index).is_some_and(|row| report.released.contains(&row.id))
                })) {
                    shell.rebind_session(cx);
                }
                shell.read_rpi_host_preferences(cx);
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    pub(super) fn rpi_host_settings(&self, cx: &mut Context<Self>) -> Div {
        let panel = &self.rpi_hosts;
        let enabled = panel.preferences.as_ref().is_none_or(|prefs| prefs.enabled);
        let ready = cfg!(unix) && panel.preferences.is_some() && !panel.reading && !panel.saving;
        div()
            .flex()
            .flex_col()
            .gap_2()
            .border_t_1()
            .border_color(self.palette.line)
            .pt_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                self.text(
                                    self.tr("Host 模式", "Host Mode"),
                                    14.0,
                                    self.palette.text,
                                )
                                .font_weight(FontWeight::MEDIUM),
                            )
                            .child(self.text(
                                self.tr(
                                    "新会话在同一 Host 域中运行。",
                                    "New conversations run in a shared Host area.",
                                ),
                                12.0,
                                self.palette.muted,
                            )),
                    )
                    .child(
                        self.setting_choice(
                            "rpi-host-advanced",
                            self.tr("高级", "Advanced"),
                            false,
                        )
                        .tab_stop(ready)
                        .when(!ready, |button| button.opacity(0.55))
                        .when(ready, |button| {
                            button.on_click(cx.listener(|shell, _, window, cx| {
                                shell.open_rpi_host_modal(window, cx)
                            }))
                        }),
                    )
                    .child(
                        self.setting_switch("rpi-host-mode", cfg!(unix) && enabled)
                            .tab_stop(ready)
                            .when(!ready, |switch| switch.opacity(0.55))
                            .when(ready, |switch| {
                                switch.on_click(cx.listener(move |shell, _, window, cx| {
                                    if let Some(mut prefs) = shell.rpi_hosts.preferences.clone() {
                                        prefs.enabled = !enabled;
                                        shell.save_host_preferences(prefs, window, cx);
                                    }
                                }))
                            }),
                    ),
            )
            .when(!cfg!(unix) || panel.supported == Some(false), |body| {
                body.child(self.text(
                    if cfg!(unix) {
                        self.tr(
                            "当前 rpi 版本暂不支持 WorkrPi Host 模式。",
                            "This rpi version does not yet support WorkrPi Host mode.",
                        )
                    } else {
                        self.tr(
                            "Host 模式目前支持 macOS 和 Linux。",
                            "Host mode is available on macOS and Linux.",
                        )
                    },
                    12.0,
                    self.palette.muted,
                ))
            })
            .when_some(panel.notice.as_ref(), |row, (notice, error)| {
                row.child(self.text(
                    notice.clone(),
                    12.0,
                    if *error {
                        self.palette.danger
                    } else {
                        self.palette.muted
                    },
                ))
            })
    }

    fn open_rpi_host_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(prefs) = self.rpi_hosts.preferences.clone() else {
            return;
        };
        let focus = cx.focus_handle();
        focus.focus(window);
        self.rpi_hosts.modal = Some(Advanced {
            focus,
            area: cx.new(|cx| InputState::new(window, cx).default_value(prefs.area)),
            max: cx
                .new(|cx| InputState::new(window, cx).default_value(prefs.max_agents.to_string())),
            idle: cx.new(|cx| {
                InputState::new(window, cx).default_value(prefs.idle_timeout_seconds.to_string())
            }),
        });
        self.read_rpi_host_preferences(cx);
        cx.notify();
    }

    pub(super) fn rpi_host_modal_focus(&self) -> Option<&FocusHandle> {
        self.rpi_hosts.modal.as_ref().map(|modal| &modal.focus)
    }

    pub(super) fn reset_rpi_host_modal(&mut self) {
        self.rpi_hosts.modal = None;
    }

    pub(super) fn close_rpi_host_modal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.rpi_hosts.modal.take().is_none() {
            return false;
        }
        self.focus_settings_title(window);
        cx.notify();
        true
    }

    pub(super) fn save_rpi_host_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(form), Some(mut prefs)) =
            (&self.rpi_hosts.modal, self.rpi_hosts.preferences.clone())
        else {
            return;
        };
        let max = form.max.read(cx).value().trim().parse();
        let idle = form.idle.read(cx).value().trim().parse();
        let (Ok(max), Ok(idle)) = (max, idle) else {
            self.rpi_hosts.notice = Some((
                self.tr(
                    "请输入有效的最大数量和闲置超时秒数。",
                    "Enter a valid session limit and idle timeout in seconds.",
                )
                .to_owned(),
                true,
            ));
            cx.notify();
            return;
        };
        prefs.area = form.area.read(cx).value().trim().to_owned();
        prefs.max_agents = max;
        prefs.idle_timeout_seconds = idle;
        self.save_host_preferences(prefs, window, cx);
    }

    pub(super) fn rpi_host_modal(
        &self,
        viewport: (f32, f32),
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let panel = &self.rpi_hosts;
        let form = panel.modal.as_ref()?;
        let ready = !panel.saving && !panel.reading;
        let field = |label: &str, input: &Entity<InputState>| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(self.text(label.to_owned(), 13.0, self.palette.text))
                .child(Input::new(input).disabled(!ready))
        };
        let count = panel
            .current
            .map_or_else(|| "—".into(), |count| count.to_string());
        let body = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(field(self.tr("域名称", "Area name"), &form.area))
            .child(field(
                self.tr("最大会话数", "Maximum conversations"),
                &form.max,
            ))
            .child(field(
                self.tr(
                    "闲置超时（秒，0 为关闭）",
                    "Idle timeout in seconds (0 disables it)",
                ),
                &form.idle,
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(self.text(
                        format!("{} {count}", self.tr("当前会话数", "Current conversations")),
                        13.0,
                        self.palette.text,
                    ))
                    .child(
                        self.dialog_button(
                            "refresh-host-count",
                            self.tr("刷新", "Refresh"),
                            ready,
                            false,
                        )
                        .when(ready, |button| {
                            button.on_click(
                                cx.listener(|shell, _, _, cx| shell.read_rpi_host_preferences(cx)),
                            )
                        }),
                    ),
            )
            .when_some(panel.notice.as_ref(), |body, (notice, error)| {
                body.child(self.text(
                    notice.clone(),
                    12.0,
                    if *error {
                        self.palette.danger
                    } else {
                        self.palette.muted
                    },
                ))
            })
            .child(
                div().flex().justify_end().child(
                    self.dialog_button("save-host-settings", self.tr("保存", "Save"), ready, true)
                        .when(ready, |button| {
                            button.on_click(cx.listener(|shell, _, window, cx| {
                                shell.save_rpi_host_settings(window, cx)
                            }))
                        }),
                ),
            );
        Some(self.settings_modal(
            (
                "rpi-host-advanced-modal",
                self.tr("Host 高级设置", "Advanced Host Settings"),
            ),
            &form.focus,
            viewport,
            body,
            Self::close_rpi_host_modal,
            cx,
        ))
    }
}
