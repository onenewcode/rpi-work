//! Model switching for the currently opened session.

use gpui::{ClipboardItem, Context, Div, FontWeight, Task, div, prelude::*, px};
use work_viewmodel::config_requests::ConfigField;

use super::Shell;
use crate::shell::composer_config::{Choice, Choices};

const SESSION_MODEL_PAGE: usize = 8;

#[derive(Default)]
pub(super) struct Switch {
    menu: Option<Menu>,
}

struct Menu {
    revision: u64,
    catalog: Catalog,
    visible_models: usize,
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
        let section = div()
            .min_w_0()
            .w_full()
            .flex()
            .flex_col()
            .gap_3()
            .rounded(px(12.0))
            .border_1()
            .border_color(palette.line)
            .bg(palette.subtle)
            .p_4()
            .child(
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
        let can_choose_model = self.can_choose_config(ConfigField::Model);
        let revision = self.composer_config.observation_revision();
        let menu = self
            .provider_settings
            .switching
            .menu(revision)
            .filter(|_| can_choose_model);
        let observed = self.composer_config.displayed_observation();
        let provider = observed
            .and_then(|observed| observed.runtime.provider.as_deref())
            .filter(|provider| !provider.trim().is_empty());
        let model = observed
            .and_then(|observed| observed.runtime.model_id.as_deref())
            .filter(|model| !model.trim().is_empty());
        let status = match observed {
            Some(_)
                if self.composer_config.observed.is_some()
                    && provider.is_some()
                    && model.is_some() =>
            {
                self.tr("会话模型已读取", "Session model read")
            }
            _ if self.composer_config.observing() => {
                self.tr("正在读取会话模型…", "Reading session model…")
            }
            _ => self.tr("会话模型待核对", "Session model needs checking"),
        };
        let reload = self.provider_settings.reload_status;
        let notice = self.config_notice().or_else(|| {
            if observed.is_some() && !can_choose_model {
                Some(self.tr(
                    "当前会话暂时无法切换模型。",
                    "Model switching is currently unavailable for this session.",
                ))
            } else {
                None
            }
        });
        section
            .child(self.provider_focus_region(
                "provider-session-summary-focus",
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(self.text(self.tr("服务商", "Provider"), 12.0, palette.muted).w(px(76.0)).flex_none())
                            .child(
                                self.text(
                                    provider.unwrap_or_else(|| self.tr("尚未读取", "Not read yet")).to_owned(),
                                    14.0,
                                    palette.text,
                                )
                                .min_w_0()
                                .truncate(),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(self.text("Model ID", 12.0, palette.muted).w(px(76.0)).flex_none())
                            .child(
                                self.text(
                                    model.unwrap_or_else(|| self.tr("尚未读取", "Not read yet")).to_owned(),
                                    15.0,
                                    palette.text,
                                )
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD),
                            )
                            .when_some(model, |row, model| {
                                let model = model.to_owned();
                                let full_model = model.clone();
                                row.child(self.navigation_tooltip(
                                    self.setting_choice(
                                        "copy-provider-session-model",
                                        self.tr("复制模型 ID", "Copy Model ID"),
                                        false,
                                    )
                                    .flex_none()
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(model.clone()));
                                    })),
                                    full_model,
                                ))
                            }),
                    ),
                cx,
            ))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        self.text(status, 12.0, palette.muted)
                            .px_2()
                            .py_1()
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(palette.line),
                    )
                    .child(self.text(
                        self.tr("连接可用性需单独测试。", "Connection availability requires a separate test."),
                        12.0,
                        palette.muted,
                    )),
            )
            .child(self.text(
                self.tr(
                    "切换仅影响本会话的后续消息；服务商配置需单独保存。",
                    "Switching applies to future messages in this session. Provider settings are saved separately.",
                ),
                12.0,
                palette.muted,
            ))
            .child(self.provider_focus_region(
                "provider-session-actions-focus",
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .when(can_choose_model, |actions| {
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
                        actions.child(self.navigation_tooltip(
                            self.setting_choice(
                                "refresh-provider-session",
                                self.tr("核对本会话模型", "Check Session Model"),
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
                            self.tr(
                                "重新读取本会话实际使用的服务商和模型，不更改配置或刷新模型列表。",
                                "Read this session's actual provider and model again without changing settings or refreshing model options.",
                            ),
                        ))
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
                cx,
            ))
            .when_some(notice.filter(|_| !self.provider_settings.reloading()), |section, notice| {
                section.child(self.text(notice.to_owned(), 13.0, palette.muted))
            })
            .when_some(reload, |section, reload| {
                let message = match reload {
                    ReloadStatus::Pending => self.tr("正在释放节点的空闲会话宿主，以重新读取服务商配置…", "Releasing idle session hosts on this node to reread provider settings…"),
                    ReloadStatus::Reloaded => self.tr("节点的空闲会话宿主已释放，后续使用时会读取已保存的服务商配置。可重新打开模型选项。", "Idle session hosts on this node were released and will read saved provider settings when used again. Reopen model options to check."),
                    ReloadStatus::NoHosts => self.tr("节点没有可释放的空闲会话宿主。", "The node had no idle session hosts to release."),
                    ReloadStatus::Blocked => self.tr("部分会话宿主暂时无法释放。请等待运行结束和队列清空后重试。此操作影响整个节点的空闲会话宿主。", "Some session hosts could not be released. Wait for runs to finish and queues to empty before retrying. This affects idle session hosts across the node."),
                    ReloadStatus::Unconfirmed => self.tr("未能确认节点会话宿主的重载结果。可核对本会话模型，或重新读取模型选项。", "Could not confirm the node session host reload. Check this session's model or reload model options."),
                };
                section.child(self.text(message, 13.0, palette.muted))
            })
            .when_some(menu, |section, menu| {
                section.child(self.provider_session_model_options(menu, cx))
            })
    }

    fn toggle_provider_session_models(&mut self, revision: u64, cx: &mut Context<Self>) {
        if self.composer_config.observation_revision() != revision
            || !self.can_choose_config(ConfigField::Model)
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
        if self.composer_config.observation_revision() != revision
            || !self.can_choose_config(ConfigField::Model)
        {
            return;
        }
        let cached = self.cached_config_choices(ConfigField::Model).cloned();
        let Some((node, id)) = self.config_observation_target() else {
            if let Some(items) = cached {
                self.provider_settings.switching.menu = Some(Menu {
                    revision,
                    catalog: Catalog::Ready(Ok(items)),
                    visible_models: SESSION_MODEL_PAGE,
                });
                cx.notify();
            }
            return;
        };
        let work = node.config_choices(id.to_owned(), ConfigField::Model);
        let task = cx.spawn(async move |this, cx| {
            let result = work
                .await
                .map_err(|error| error.to_string())
                .and_then(|result| result.map_err(|error| error.to_string()));
            let _ = this.update(cx, |shell, cx| {
                if shell.composer_config.observation_revision() != revision {
                    return;
                }
                if let Ok(items) = &result {
                    shell.remember_config_choices(ConfigField::Model, items);
                }
                if let Some(menu) = shell.provider_settings.switching.menu.as_mut()
                    && menu.revision == revision
                {
                    menu.catalog = Catalog::Ready(result.or_else(|error| cached.ok_or(error)));
                    cx.notify();
                }
            });
        });
        self.provider_settings.switching.menu = Some(Menu {
            revision,
            catalog: Catalog::Loading { _task: task },
            visible_models: SESSION_MODEL_PAGE,
        });
        cx.notify();
    }

    fn provider_session_model_options(&self, menu: &Menu, cx: &mut Context<Self>) -> Div {
        let palette = self.palette;
        let revision = menu.revision;
        let limit = menu.visible_models;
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
                list.child(self.provider_focus_region(
                    "provider-session-options-actions-focus",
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
                                    self.tr("重载节点空闲会话宿主", "Reload Idle Node Session Hosts"),
                                    false,
                                )
                                .on_click(cx.listener(move |shell, _, _, cx| {
                                    shell.reload_provider_hosts(revision, cx);
                                })),
                                self.tr(
                                    "影响整个节点的空闲会话宿主：释放后，它们会在下次使用时读取已保存的服务商配置。正在运行的会话不会被中断。",
                                    "Affects idle session hosts across this node. They read saved provider settings when used again. Running sessions are not interrupted.",
                                ),
                            ))
                        }),
                    cx,
                ))
            })
            .child(self.text(
                self.tr(
                    "刷新模型选项只更新本会话的可选列表；重载会影响此节点的空闲会话宿主。",
                    "Refreshing model options updates this session's list. Reloading affects idle session hosts across this node.",
                ),
                12.0,
                palette.muted,
            ))
            .when_some(status, |list, status| {
                list.child(self.text(status.to_owned(), 13.0, palette.muted))
            })
            .when_some(items, |list, items| {
                let count = items
                    .iter()
                    .filter(|(choice, _)| matches!(choice, Choice::Model { .. }))
                    .count();
                list.child(
                    div()
                        .id("provider-session-model-options")
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(self.text(
                            format!(
                                "{} {} / {count}",
                                self.tr("显示模型", "Models shown"),
                                count.min(limit),
                            ),
                            12.0,
                            palette.muted,
                        ))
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
                                let selected = self.composer_config.pending_choice(self.session, ConfigField::Model).map_or_else(
                                    || self.composer_config.displayed_observation().is_some_and(|observed| choice.matches(&observed.runtime)),
                                    |pending| pending == choice,
                                );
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
                                Some(self.provider_focus_region(
                                    ("provider-session-option-focus", index),
                                    self.navigation_tooltip(row, label),
                                    cx,
                                ))
                            },
                        ).take(limit))
                        .when(count > limit || limit > SESSION_MODEL_PAGE, |options| {
                            options.child(self.provider_focus_region(
                                "provider-session-options-pagination-focus",
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap_2()
                                    .when(count > limit, |actions| {
                                        actions.child(
                                            self.setting_choice(
                                                "more-provider-session-models",
                                                self.tr("显示更多模型", "Show More Models"),
                                                false,
                                            )
                                            .on_click(cx.listener(move |shell, _, window, cx| {
                                                shell.resize_provider_session_models(revision, true, window, cx);
                                            })),
                                        )
                                    })
                                    .when(limit > SESSION_MODEL_PAGE, |actions| {
                                        actions.child(
                                            self.setting_choice(
                                                "collapse-provider-session-models",
                                                self.tr("收起模型列表", "Collapse Models"),
                                                false,
                                            )
                                            .on_click(cx.listener(move |shell, _, window, cx| {
                                                shell.resize_provider_session_models(revision, false, window, cx);
                                            })),
                                        )
                                    }),
                                cx,
                            ))
                        }),
                )
            })
    }

    fn resize_provider_session_models(
        &mut self,
        revision: u64,
        expand: bool,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        if self.composer_config.observation_revision() != revision
            || !self.can_choose_config(ConfigField::Model)
        {
            return;
        }
        if let Some(menu) = self.provider_settings.switching.menu.as_mut()
            && menu.revision == revision
        {
            menu.visible_models = if expand {
                menu.visible_models.saturating_add(SESSION_MODEL_PAGE)
            } else {
                SESSION_MODEL_PAGE
            };
            if let Some(focus) =
                self.provider_settings
                    .focus_regions
                    .borrow()
                    .get(&gpui::ElementId::from(
                        "provider-session-options-pagination-focus",
                    ))
            {
                focus.focus(window);
            }
            self.provider_settings.reveal_focus.set(true);
            cx.notify();
        }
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
        let work = node.release_idle_session_hosts();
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
        if self.composer_config.observation_revision() != revision
            || !self.can_choose_config(ConfigField::Model)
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
