//! Model switching for the currently opened session.

use gpui::{Context, Div, FontWeight, Task, div, prelude::*, px};
use work_viewmodel::config_requests::ConfigField;

use super::Shell;
use crate::shell::composer_config::{Choice, Choices};

#[derive(Default)]
pub(super) struct Switch {
    menu: Option<Menu>,
}

struct Menu {
    revision: u64,
    catalog: Catalog,
}

enum Catalog {
    Loading { _task: Task<()> },
    Ready(Result<Choices, String>),
}

#[derive(Clone, Copy)]
pub(super) enum ReloadStatus {
    Pending,
    Reloaded,
    NoHosts,
    Blocked,
    Unconfirmed,
}

impl Switch {
    fn menu(&self, revision: u64) -> Option<&Menu> {
        self.menu.as_ref().filter(|menu| menu.revision == revision)
    }
}

impl Shell {
    pub(super) fn provider_session_settings(&self, cx: &mut Context<Self>) -> Div {
        let palette = self.palette;
        let section = div().flex().flex_col().gap_2().child(
            self.text(
                self.tr("当前会话模型", "Current Session Model"),
                15.0,
                palette.text,
            )
            .font_weight(FontWeight::SEMIBOLD),
        );
        if self.session.is_none() {
            return section.child(self.text(
                self.tr("没有打开的会话。", "No session is open."),
                13.0,
                palette.muted,
            ));
        }

        let controls = self.session_controls();
        let revision = self.composer_config.observation_revision();
        let menu = self
            .provider_settings
            .switching
            .menu(revision)
            .filter(|_| controls.model);
        let observed = self.composer_config.observed.as_ref();
        let current = match observed {
            Some(observed) => {
                let provider = observed
                    .runtime
                    .provider
                    .as_deref()
                    .filter(|provider| !provider.trim().is_empty())
                    .unwrap_or_else(|| self.tr("未知供应商", "Unknown provider"));
                let model = observed
                    .runtime
                    .model_id
                    .as_deref()
                    .filter(|model| !model.trim().is_empty())
                    .unwrap_or_else(|| self.tr("未知模型", "Unknown model"));
                format!("{provider} · {model}")
            }
            None if self.composer_config.observing() => self
                .tr("正在读取会话模型…", "Loading the session model…")
                .to_owned(),
            None => self
                .tr(
                    "当前会话模型暂不可用。",
                    "The current session model is unavailable.",
                )
                .to_owned(),
        };
        let reload = self.provider_settings.reload_status;
        let notice = self.config_notice().or_else(|| {
            if controls.busy {
                Some(self.tr(
                    "会话空闲后可切换模型。",
                    "Model switching is available when the session is idle.",
                ))
            } else if observed.is_some() && !controls.model {
                Some(self.tr(
                    "当前会话暂时无法切换模型。",
                    "Model switching is currently unavailable for this session.",
                ))
            } else {
                None
            }
        });
        section
            .child(self.text(current, 14.0, palette.text))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .when(controls.model, |actions| {
                        let label = if menu.is_some() {
                            self.tr("关闭模型选项", "Close Model Options")
                        } else {
                            self.tr("切换模型", "Switch Model")
                        };
                        actions.child(
                            self.setting_choice("provider-session-model", label, menu.is_some())
                                .on_click(cx.listener(move |shell, _, _, cx| {
                                    shell.toggle_provider_session_models(revision, cx);
                                })),
                        )
                    })
                    .when(!self.provider_settings.reloading() && self.can_refresh_config(), |actions| {
                        actions.child(
                            self.setting_choice(
                                "refresh-provider-session",
                                self.tr("刷新会话模型", "Refresh Session Model"),
                                false,
                            )
                            .on_click(cx.listener(
                                move |shell, _, _, cx| {
                                    if shell.composer_config.observation_revision() == revision
                                        && shell.can_refresh_config()
                                    {
                                        shell.observe_config(cx);
                                        cx.notify();
                                    }
                                },
                            )),
                        )
                    })
                    .when(self.can_check_config(&controls), |actions| {
                        actions.child(
                            self.setting_choice(
                                "verify-provider-session-model",
                                self.tr("核对会话配置", "Verify Session Configuration"),
                                false,
                            )
                            .on_click(cx.listener(|shell, _, _, cx| shell.check_config(cx))),
                        )
                    }),
            )
            .when_some(notice.filter(|_| !self.provider_settings.reloading()), |section, notice| {
                section.child(self.text(notice.to_owned(), 13.0, palette.muted))
            })
            .when_some(reload, |section, reload| {
                let message = match reload {
                    ReloadStatus::Pending => self.tr("正在重载节点供应商…", "Reloading node providers…"),
                    ReloadStatus::Reloaded => self.tr("节点供应商已重载。可打开模型选项查看可用模型。", "Node providers reloaded. Open the model options to see available models."),
                    ReloadStatus::NoHosts => self.tr("节点没有可重载的会话宿主。", "The node had no session hosts to reload."),
                    ReloadStatus::Blocked => self.tr("有会话宿主暂时无法重载。请等待运行结算和队列清空后重试。", "Some session hosts could not reload. Wait for runs to finish and queues to empty before retrying."),
                    ReloadStatus::Unconfirmed => self.tr("未能确认供应商重载结果。请刷新会话模型核对。", "Could not confirm the provider reload. Refresh the session model to check its state."),
                };
                section.child(self.text(message, 13.0, palette.muted))
            })
            .when_some(menu, |section, menu| {
                section.child(self.provider_session_model_options(menu, cx))
            })
    }

    fn toggle_provider_session_models(&mut self, revision: u64, cx: &mut Context<Self>) {
        if self.composer_config.observation_revision() != revision || !self.session_controls().model
        {
            return;
        }
        let switching = &mut self.provider_settings.switching;
        if switching.menu(revision).is_some() {
            switching.menu = None;
            cx.notify();
        } else {
            self.load_provider_session_models(revision, cx);
        }
    }

    fn load_provider_session_models(&mut self, revision: u64, cx: &mut Context<Self>) {
        if self.composer_config.observation_revision() != revision || !self.session_controls().model
        {
            return;
        }
        let Some((node, frame)) = self.node.as_ref().zip(self.frame.as_ref()) else {
            return;
        };
        let work = node.config_choices(frame.session_id.clone(), ConfigField::Model);
        let task = cx.spawn(async move |this, cx| {
            let result = work
                .await
                .map_err(|error| error.to_string())
                .and_then(|result| result.map_err(|error| error.to_string()));
            let _ = this.update(cx, |shell, cx| {
                if shell.composer_config.observation_revision() == revision
                    && let Some(menu) = shell.provider_settings.switching.menu.as_mut()
                    && menu.revision == revision
                {
                    menu.catalog = Catalog::Ready(result);
                    cx.notify();
                }
            });
        });
        self.provider_settings.switching.menu = Some(Menu {
            revision,
            catalog: Catalog::Loading { _task: task },
        });
        cx.notify();
    }

    fn provider_session_model_options(&self, menu: &Menu, cx: &mut Context<Self>) -> Div {
        let palette = self.palette;
        let revision = menu.revision;
        let (items, status) = match &menu.catalog {
            Catalog::Loading { .. } => (
                None,
                Some(self.tr("正在读取模型选项…", "Loading model options…")),
            ),
            Catalog::Ready(Err(error)) => (None, Some(error.as_str())),
            Catalog::Ready(Ok(items)) if items.is_empty() => (
                None,
                Some(self.tr(
                    "会话未返回可选模型。",
                    "The session reported no model options.",
                )),
            ),
            Catalog::Ready(Ok(items)) => (Some(items), None),
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .rounded(px(8.0))
            .border_1()
            .border_color(palette.line)
            .p_2()
            .when(matches!(menu.catalog, Catalog::Ready(_)), |list| {
                list.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(
                            self.setting_choice(
                                "refresh-provider-session-model-options",
                                self.tr("刷新模型选项", "Refresh Model Options"),
                                false,
                            )
                            .on_click(cx.listener(move |shell, _, _, cx| {
                                if shell.provider_settings.switching.menu(revision).is_some() {
                                    shell.load_provider_session_models(revision, cx);
                                }
                            })),
                        )
                        .when(self.provider_settings.pending.is_none(), |actions| {
                            actions.child(self.navigation_tooltip(
                                self.setting_choice(
                                    "reload-node-providers",
                                    self.tr("重载节点供应商", "Reload Node Providers"),
                                    false,
                                )
                                .on_click(cx.listener(move |shell, _, _, cx| {
                                    shell.reload_provider_hosts(revision, cx);
                                })),
                                self.tr(
                                    "释放此节点的空闲会话宿主，让它们重新读取已保存的供应商配置",
                                    "Release idle session hosts on this node so they reread saved provider configuration",
                                ),
                            ))
                        }),
                )
            })
            .when_some(status, |list, status| {
                list.child(self.text(status.to_owned(), 13.0, palette.muted))
            })
            .when_some(items, |list, items| {
                list.child(
                    div()
                        .id("provider-session-model-options")
                        .flex()
                        .flex_col()
                        .gap_1()
                        .max_h(px(240.0))
                        .overflow_y_scroll()
                        .children(items.iter().enumerate().filter_map(
                            |(index, (choice, name))| {
                                let Choice::Model { id, provider } = choice else {
                                    return None;
                                };
                                let label = if name == id {
                                    format!("{provider} · {name}")
                                } else {
                                    format!("{provider} · {name} ({id})")
                                };
                                let selected = self
                                    .composer_config
                                    .observed
                                    .as_ref()
                                    .is_some_and(|observed| choice.matches(&observed.runtime));
                                let row = self
                                    .setting_choice(
                                        ("provider-session-model-option", index),
                                        "",
                                        selected,
                                    )
                                    .flex_none()
                                    .w_full()
                                    .justify_start()
                                    .child(
                                        self.text(label.clone(), 13.0, palette.text)
                                            .min_w_0()
                                            .truncate(),
                                    )
                                    .when(!selected, |row| {
                                        let choice = choice.clone();
                                        row.on_click(cx.listener(move |shell, _, _, cx| {
                                            shell.choose_provider_session_model(
                                                revision, &choice, cx,
                                            );
                                        }))
                                    })
                                    .when(selected, |row| row.cursor_default());
                                Some(self.navigation_tooltip(row, label))
                            },
                        )),
                )
            })
    }

    fn reload_provider_hosts(&mut self, revision: u64, cx: &mut Context<Self>) {
        if self.composer_config.observation_revision() != revision
            || !self.session_controls().model
            || self.provider_settings.pending.is_some()
            || self.provider_settings.editing()
        {
            return;
        }
        let Some(node) = &self.node else { return };
        let work = node.reload_providers();
        let panel = &mut self.provider_settings;
        panel.switching.menu = None;
        panel.reload_status = Some(ReloadStatus::Pending);
        panel.pending = Some(cx.spawn(async move |this, cx| {
            let result = work.await.ok().and_then(Result::ok);
            let _ = this.update(cx, |shell, cx| {
                let status = match &result {
                    Some(report) if !report.blocked.is_empty() => ReloadStatus::Blocked,
                    Some(report) if !report.released.is_empty() => ReloadStatus::Reloaded,
                    Some(_) => ReloadStatus::NoHosts,
                    None => ReloadStatus::Unconfirmed,
                };
                shell.provider_settings.pending = None;
                shell.provider_settings.reload_status = Some(status);
                if result.is_some_and(|report| {
                    shell.session.is_some_and(|index| {
                        report.released.contains(&shell.snapshot.sessions[index].id)
                    })
                }) {
                    shell.rebind_session(cx);
                } else {
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    fn choose_provider_session_model(
        &mut self,
        revision: u64,
        choice: &Choice,
        cx: &mut Context<Self>,
    ) {
        if self.composer_config.observation_revision() != revision || !self.session_controls().model
        {
            return;
        }
        let offered = self.provider_settings.switching.menu(revision).is_some_and(|menu| {
            matches!(&menu.catalog, Catalog::Ready(Ok(items)) if items.iter().any(|(candidate, _)| candidate == choice))
        });
        if offered {
            self.provider_settings.switching.menu = None;
            self.change_config(choice.clone(), cx);
        }
    }
}
