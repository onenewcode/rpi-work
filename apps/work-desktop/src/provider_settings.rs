//! Node-owned provider settings and write-only credentials.

use gpui::{Context, Div, FocusHandle, FontWeight, Task, Window, div, prelude::*, px};
use work_core::api::{
    CredentialLocation, ProviderAction, ProviderCatalog, ProviderEntry, ProviderMutation,
    StoredCredential,
};

use super::Shell;

#[path = "provider_definition.rs"]
mod definition;
#[path = "provider_probe.rs"]
mod probe;
#[path = "provider_quick_setup.rs"]
mod quick_setup;
#[path = "provider_switch.rs"]
mod switching;

pub(super) use definition::Field as DefinitionField;

#[derive(Default)]
pub(super) struct Panel {
    pending: Option<Task<()>>,
    catalog: Option<Result<ProviderCatalog, Option<String>>>,
    editor: Option<(String, CredentialChange)>,
    definition: Option<definition::Editor>,
    subscription: Option<quick_setup::Dialog>,
    quick_setup: Option<quick_setup::QuickSetup>,
    expanded_provider: Option<String>,
    extension_install: quick_setup::ExtensionInstall,
    definition_inputs: Option<[super::editor::SearchInput; DefinitionField::COUNT]>,
    pub(super) modal_focus: Option<FocusHandle>,
    switching: switching::Switch,
    reload_status: Option<switching::ReloadStatus>,
    unconfirmed_definition: Option<Box<definition::Draft>>,
    notice: Option<Notice>,
    needs_refresh: bool,
    writing: bool,
}

#[derive(Clone, Copy)]
enum CredentialChange {
    SetKey,
    Clear(CredentialLocation),
}

impl CredentialChange {
    fn available(self, entry: &ProviderEntry) -> bool {
        match self {
            Self::SetKey => true,
            Self::Clear(CredentialLocation::Stored) => {
                entry.stored_credential != StoredCredential::None
            }
            Self::Clear(CredentialLocation::Config) => entry.config_key_present,
        }
    }

    fn observed(self, entry: Option<&ProviderEntry>) -> bool {
        match self {
            Self::SetKey => {
                entry.is_some_and(|entry| entry.stored_credential == StoredCredential::ApiKey)
            }
            Self::Clear(location) => {
                entry.is_none_or(|entry| !Self::Clear(location).available(entry))
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Notice {
    Saved { requires_restart: bool },
    Unconfirmed,
    SubscriptionUnconfirmed,
    InvalidKey,
}

impl Panel {
    pub(super) fn editing(&self) -> bool {
        self.editor.is_some() || self.definition.is_some() || self.subscription.is_some()
    }

    pub(super) fn entering_subscription_callback(&self) -> bool {
        self.subscription
            .as_ref()
            .is_some_and(quick_setup::Dialog::accepting_callback)
    }

    pub(super) fn masking_credential(&self) -> bool {
        matches!(self.editor, Some((_, CredentialChange::SetKey)))
            || self.entering_subscription_callback()
    }

    pub(super) fn reloading(&self) -> bool {
        matches!(self.reload_status, Some(switching::ReloadStatus::Pending))
    }

    pub(super) fn leave(&mut self) {
        self.editor = None;
        self.definition = None;
        self.subscription = None;
        self.definition_inputs = None;
        self.modal_focus = None;
        self.switching = switching::Switch::default();
        if matches!(self.notice, Some(Notice::InvalidKey)) {
            self.notice = None;
        }
    }

    fn writable_catalog(&self) -> Option<&ProviderCatalog> {
        if self.pending.is_some() || self.needs_refresh {
            return None;
        }
        self.catalog
            .as_ref()?
            .as_ref()
            .ok()
            .filter(|catalog| !catalog.revision.is_empty())
    }
}

impl Shell {
    pub(super) fn read_provider_catalog(&mut self, cx: &mut Context<Self>) {
        if self.provider_settings.pending.is_some() || self.provider_settings.editing() {
            return;
        }
        let Some(node) = &self.node else {
            return;
        };
        let read = node.read_provider_catalog();
        self.provider_settings.catalog = None;
        self.provider_settings.pending = Some(cx.spawn(async move |this, cx| {
            let result = match read.await {
                Ok(result) => result.map_err(|error| Some(error.to_string())),
                Err(_) => Err(None),
            };
            let _ = this.update(cx, |shell, cx| {
                let panel = &mut shell.provider_settings;
                panel.pending = None;
                if result.is_ok() {
                    panel.needs_refresh = false;
                }
                panel.catalog = Some(result);
                cx.notify();
            });
        }));
        self.load_quick_providers(cx);
        cx.notify();
    }

    fn open_credential_editor(
        &mut self,
        id: &str,
        change: CredentialChange,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panel = &mut self.provider_settings;
        if panel.editing()
            || !panel.writable_catalog().is_some_and(|catalog| {
                catalog
                    .providers
                    .iter()
                    .any(|entry| entry.id == id && change.available(entry))
            })
        {
            return;
        }
        self.begin_credential_edit(id, change, window, cx);
    }

    fn begin_credential_edit(
        &mut self,
        id: &str,
        change: CredentialChange,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.provider_settings.editor = Some((id.to_owned(), change));
        self.provider_settings.notice = None;
        self.search.clear();
        self.focus_provider_modal(window, cx);
        if self.provider_settings.masking_credential() {
            self.search.focus.focus(window);
        }
        cx.notify();
    }

    pub(super) fn cancel_provider_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.provider_settings.leave();
        self.search.clear();
        self.focus_settings_title(window);
        cx.notify();
    }

    pub(super) fn activate_provider_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.provider_settings.subscription.is_some() {
            self.submit_subscription(window, cx);
        } else {
            self.submit_credential_change(window, cx);
        }
    }

    fn submit_credential_change(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let panel = &mut self.provider_settings;
        let Some((id, change)) = panel.editor.clone() else {
            return;
        };
        if panel.writable_catalog().is_none() || !self.search.buffer.is_committed() {
            return;
        }
        let action = match change {
            CredentialChange::SetKey => {
                let key = std::mem::take(&mut self.search.buffer.text);
                self.search.clear();
                if key.trim().is_empty() || key.len() > 8192 || key.chars().any(char::is_control) {
                    panel.notice = Some(Notice::InvalidKey);
                    cx.notify();
                    return;
                }
                ProviderAction::SetKey {
                    id: id.clone(),
                    key,
                }
            }
            CredentialChange::Clear(location) => ProviderAction::ClearCredential {
                id: id.clone(),
                location,
            },
        };
        self.write_provider(action, id, move |entry| change.observed(entry), window, cx);
    }

    fn write_provider(
        &mut self,
        action: ProviderAction,
        id: String,
        matches: impl FnOnce(Option<&ProviderEntry>) -> bool + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panel = &mut self.provider_settings;
        let Some(catalog) = panel.writable_catalog() else {
            return;
        };
        let Some(node) = &self.node else { return };
        let write = node.mutate_provider(ProviderMutation {
            expected_revision: catalog.revision.clone(),
            action,
        });
        let submitted_definition = match panel.definition.take() {
            Some(definition::Editor::Definition(mut draft)) => {
                draft.clear_submission();
                Some(draft)
            }
            _ => None,
        };
        panel.leave();
        panel.notice = None;
        panel.reload_status = None;
        panel.writing = true;
        panel.pending = Some(cx.spawn(async move |this, cx| {
            let result = write.await.ok();
            let _ = this.update(cx, |shell, cx| {
                let panel = &mut shell.provider_settings;
                panel.pending = None;
                panel.writing = false;
                let (receipt, observed) =
                    result.map_or((None, None), |result| (result.receipt, result.observed));
                let confirmed = receipt.and_then(|receipt| {
                    let catalog = observed.as_ref()?;
                    (!catalog.revision.is_empty()
                        && catalog.revision == receipt.catalog.revision
                        && matches(catalog.providers.iter().find(|entry| entry.id == id)))
                    .then_some(receipt)
                });
                panel.needs_refresh = confirmed.is_none();
                if submitted_definition.is_some() {
                    panel.unconfirmed_definition =
                        submitted_definition.filter(|_| panel.needs_refresh);
                }
                panel.notice = Some(match confirmed {
                    Some(receipt) => Notice::Saved {
                        requires_restart: receipt.requires_restart,
                    },
                    None => Notice::Unconfirmed,
                });
                panel.catalog = Some(observed.ok_or(None));
                cx.notify();
            });
        }));
        self.search.clear();
        self.focus_settings_title(window);
        cx.notify();
    }

    fn focus_provider_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.provider_settings
            .modal_focus
            .get_or_insert_with(|| cx.focus_handle())
            .focus(window);
    }

    pub(super) fn provider_modal(&self, height: f32, cx: &mut Context<Self>) -> Option<Div> {
        let panel = &self.provider_settings;
        let focus = panel.modal_focus.as_ref()?;
        let form = if let Some((id, change)) = &panel.editor {
            self.provider_credential_form(id, *change, cx)
        } else if let Some(dialog) = &panel.subscription {
            self.subscription_form(dialog, cx)
        } else {
            self.provider_definition_form(panel.definition.as_ref()?, cx)
        };
        let palette = self.palette;
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .p_4()
                .bg(gpui::rgba(if self.dark { 0x00000088 } else { 0x00000040 }))
                .child(
                    div()
                        .id("provider-modal")
                        .track_focus(focus)
                        .tab_group()
                        .tab_index(0)
                        .tab_stop(false)
                        .w_full()
                        .max_w(px(640.0))
                        .max_h(px((height - 32.0).max(0.0)))
                        .flex()
                        .flex_col()
                        .overflow_hidden()
                        .rounded(px(16.0))
                        .border_1()
                        .border_color(palette.line)
                        .bg(palette.bg)
                        .shadow_lg()
                        .child(
                            div()
                                .id("provider-modal-form")
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .p_5()
                                .child(form),
                        )
                        .when_some(
                            panel
                                .definition
                                .as_ref()
                                .and_then(|editor| self.provider_definition_submit_label(editor)),
                            |dialog, label| {
                                dialog.child(
                                    div()
                                        .flex_none()
                                        .border_t_1()
                                        .border_color(palette.line)
                                        .px_5()
                                        .py_3()
                                        .child(self.provider_definition_footer(label, cx)),
                                )
                            },
                        ),
                ),
        )
    }

    pub(super) fn provider_settings(&self, width: f32, cx: &mut Context<Self>) -> Div {
        let panel = &self.provider_settings;
        let palette = self.palette;
        let pending = panel.pending.is_some();
        let body = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(self.provider_session_settings(cx))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .mt_2()
                    .child(
                        self.text(
                            self.tr("节点模型供应商", "Node Model Providers"),
                            15.0,
                            palette.text,
                        )
                        .font_weight(FontWeight::SEMIBOLD),
                    )
                    .when(self.node.is_some(), |heading| {
                        heading.child(
                            self.setting_choice(
                                "refresh-providers",
                                self.tr("刷新", "Refresh"),
                                false,
                            )
                            .when(pending, |button| button.opacity(0.6).tab_stop(false))
                            .when(!pending, |button| {
                                button.on_click(
                                    cx.listener(|shell, _, _, cx| shell.read_provider_catalog(cx)),
                                )
                            }),
                        )
                    }),
            );
        let body = body.when_some(panel.notice, |body, notice| {
            let message = match notice {
                Notice::Saved {
                    requires_restart: true,
                } => self.tr("已回读确认保存状态。当前会话可在「切换模型」中重载节点供应商。", "Save confirmed. Use Reload Node Providers under Switch Model to update the current session."),
                Notice::Saved {
                    requires_restart: false,
                } => self.tr("已回读确认保存状态。", "Save confirmed."),
                Notice::Unconfirmed if panel.needs_refresh => {
                    self.tr("上次操作结果待核对。请刷新目录，检查节点保存的配置。", "The previous operation is unconfirmed. Refresh to check the node’s saved configuration.")
                }
                Notice::Unconfirmed => self.tr("目录已刷新。上次操作仍缺少可核对的回执。", "Catalog refreshed. The previous operation is still unconfirmed."),
                Notice::SubscriptionUnconfirmed => self.tr("订阅登录未能确认。请刷新节点配置，再重新授权。", "Subscription sign-in could not be confirmed. Refresh the node configuration before trying again."),
                Notice::InvalidKey => return body,
            };
            body.child(self.text(message, 13.0, palette.muted))
        });
        let body = body.when(panel.can_resume_definition(), |body| {
            body.child(
                div().child(
                    self.provider_button(
                        "restore-provider-definition",
                        self.tr("恢复上次编辑", "Resume Editing"),
                    )
                    .on_click(cx.listener(Shell::resume_provider_definition)),
                ),
            )
        });
        let body = body.when(panel.writing, |body| {
            body.child(self.text(
                self.tr(
                    "正在保存并核对节点配置…",
                    "Saving and verifying node configuration…",
                ),
                13.0,
                palette.muted,
            ))
        });
        let body =
            match &panel.catalog {
                None if self.node.is_none() => body.child(self.text(
                    self.tr(
                        "连接节点后可查看供应商。",
                        "Connect to a node to view its providers.",
                    ),
                    13.0,
                    palette.muted,
                )),
                None if pending => body.child(self.text(
                    self.tr("正在读取节点配置…", "Loading node configuration…"),
                    13.0,
                    palette.muted,
                )),
                None => body,
                Some(Err(detail)) => body
                    .child(self.text(
                        self.tr(
                            "无法读取节点的供应商配置。可刷新重试。",
                            "Could not load the node’s providers. Refresh to retry.",
                        ),
                        13.0,
                        palette.danger,
                    ))
                    .when_some(detail.as_ref(), |body, detail| {
                        body.child(self.text(detail.clone(), 13.0, palette.danger))
                    }),
                Some(Ok(catalog)) if catalog.providers.is_empty() => body.child(self.text(
                    self.tr(
                        "节点未报告已保存的供应商配置。",
                        "The node reported no saved provider configurations.",
                    ),
                    13.0,
                    palette.muted,
                )),
                Some(Ok(catalog)) => {
                    body.child(
                        div()
                            .flex()
                            .flex_col()
                            .overflow_hidden()
                            .rounded(px(8.0))
                            .border_1()
                            .border_color(palette.line)
                            .children(catalog.providers.iter().enumerate().map(
                                |(index, provider)| {
                                    div()
                                        .when(index > 0, |row| {
                                            row.border_t_1().border_color(palette.line)
                                        })
                                        .child(self.provider_row(provider, width < 560.0, cx))
                                },
                            )),
                    )
                }
            };
        body.when_some(
            panel
                .catalog
                .as_ref()
                .and_then(|catalog| catalog.as_ref().ok()),
            |body, catalog| body.child(self.provider_directory(catalog, width, cx)),
        )
    }

    fn provider_row(&self, provider: &ProviderEntry, narrow: bool, cx: &mut Context<Self>) -> Div {
        let palette = self.palette;
        let name = quick_setup::entry_name(&provider.id, Some(provider));
        let expanded =
            self.provider_settings.expanded_provider.as_deref() == Some(provider.id.as_str());
        let current = self
            .composer_config
            .observed
            .as_ref()
            .is_some_and(|observed| {
                observed.runtime.provider.as_deref() == Some(provider.id.as_str())
            });
        let credential = match (provider.stored_credential, provider.config_key_present) {
            (StoredCredential::None, false) => {
                self.tr("未报告已保存的凭据", "No saved credentials reported")
            }
            (StoredCredential::None, true) => {
                self.tr("定义含凭据配置", "The definition includes credentials")
            }
            (StoredCredential::ApiKey, _) => {
                self.tr("节点已保存 API 密钥", "The node has a saved API key")
            }
            (StoredCredential::OAuth, _) => self.tr(
                "节点已保存 OAuth 凭据",
                "The node has saved OAuth credentials",
            ),
            (StoredCredential::Other, _) => {
                self.tr("节点已保存凭据", "The node has saved credentials")
            }
        };
        let metadata = provider.definition.as_ref().map(|definition| {
            let count = definition.models.len();
            let model_label = if count == 1 {
                self.tr("个模型", "model")
            } else {
                self.tr("个模型", "models")
            };
            let models = format!("{count} {model_label}");
            reqwest::Url::parse(&definition.base_url)
                .ok()
                .and_then(|url| url.host_str().map(str::to_owned))
                .map(|host| format!("{host} · {models}"))
                .unwrap_or(models)
        });
        let id = provider.id.clone();
        div()
            .flex()
            .flex_col()
            .child(
                self.button(
                    gpui::SharedString::from(format!("provider-details-{id}")),
                    "",
                )
                .w_full()
                .h_auto()
                .min_h(px(52.0))
                .rounded(px(0.0))
                .px_3()
                .py_2()
                .gap_3()
                .justify_start()
                .border_1()
                .border_color(gpui::transparent_black())
                .tab_index(0)
                .focus(move |button| button.border_color(palette.strong_line))
                .child(self.provider_logo(&provider.id))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(self.text(name.to_owned(), 14.0, palette.text).truncate())
                        .when_some(metadata, |label, metadata| {
                            label.child(self.text(metadata, 12.0, palette.muted).truncate())
                        })
                        .when(narrow, |label| {
                            label.child(self.text(credential, 12.0, palette.muted))
                        }),
                )
                .when(current, |row| {
                    row.child(
                        self.text(self.tr("当前使用", "In Use"), 12.0, palette.success)
                            .flex_none(),
                    )
                })
                .when(!narrow, |row| {
                    row.child(self.text(credential, 12.0, palette.muted).flex_none())
                })
                .child(div().flex_none().child(crate::icons::icon(
                    if expanded {
                        "chevron-down"
                    } else {
                        "chevron-right"
                    },
                    14.0,
                    palette.muted,
                )))
                .on_click(cx.listener(move |shell, _, _, cx| {
                    let selected = &mut shell.provider_settings.expanded_provider;
                    *selected = (selected.as_deref() != Some(id.as_str())).then(|| id.clone());
                    cx.notify();
                })),
            )
            .when(expanded, |row| {
                row.child(self.provider_details(provider, cx))
            })
    }

    fn provider_details(&self, provider: &ProviderEntry, cx: &mut Context<Self>) -> Div {
        let palette = self.palette;
        div()
            .flex()
            .flex_col()
            .gap_2()
            .px_3()
            .py_3()
            .border_t_1()
            .border_color(palette.line)
            .bg(palette.side)
            .when_some(
                provider
                    .definition
                    .as_ref()
                    .filter(|definition| !definition.models.is_empty()),
                |details, definition| {
                    details
                        .child(self.text(self.tr("模型", "Models"), 13.0, palette.muted))
                        .child(div().flex().flex_wrap().gap_2().children(
                            definition.models.iter().map(|model| {
                                let name = model.name.trim();
                                self.text(
                                    if name.is_empty() { &model.id } else { name }.to_owned(),
                                    13.0,
                                    palette.text,
                                )
                                .max_w_full()
                                .truncate()
                                .px_2()
                                .py_1()
                                .rounded(px(5.0))
                                .bg(palette.hover)
                            }),
                        ))
                },
            )
            .when(
                provider.configured && provider.definition.is_none(),
                |details| {
                    details.child(self.text(
                        self.tr(
                            "节点未提供可显示的模型定义。",
                            "The node provided no model definitions to display.",
                        ),
                        12.0,
                        palette.muted,
                    ))
                },
            )
            .when(
                self.provider_settings.writable_catalog().is_some(),
                |details| {
                    let set_label = if provider.stored_credential == StoredCredential::None {
                        self.tr("添加 API 密钥", "Add API Key")
                    } else {
                        self.tr("替换已保存凭据", "Replace Saved Credentials")
                    };
                    details.child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .children(self.provider_definition_actions(provider, cx))
                            .children(
                                [
                                    ("provider-key", set_label, CredentialChange::SetKey),
                                    (
                                        "provider-clear-stored",
                                        self.tr("清除已保存凭据", "Clear Saved Credentials"),
                                        CredentialChange::Clear(CredentialLocation::Stored),
                                    ),
                                    (
                                        "provider-clear-config",
                                        self.tr(
                                            "清除定义内凭据",
                                            "Clear Credentials from Definition",
                                        ),
                                        CredentialChange::Clear(CredentialLocation::Config),
                                    ),
                                ]
                                .into_iter()
                                .filter(|(_, _, change)| change.available(provider))
                                .map(|(button, label, change)| {
                                    let id = provider.id.clone();
                                    self.provider_button(
                                        gpui::SharedString::from(format!("{button}-{id}")),
                                        label,
                                    )
                                    .on_click(cx.listener(
                                        move |shell, _, window, cx| {
                                            shell.open_credential_editor(&id, change, window, cx)
                                        },
                                    ))
                                }),
                            ),
                    )
                },
            )
    }

    fn provider_button(
        &self,
        id: impl Into<gpui::ElementId>,
        label: &'static str,
    ) -> gpui::Stateful<Div> {
        let palette = self.palette;
        self.button(id, label)
            .h(px(44.0))
            .border_1()
            .border_color(palette.line)
            .tab_index(0)
            .focus(|button| button.border_color(palette.strong_line))
    }

    fn provider_credential_form(
        &self,
        id: &str,
        change: CredentialChange,
        cx: &mut Context<Self>,
    ) -> Div {
        let palette = self.palette;
        let (heading, label) = match change {
            CredentialChange::SetKey => (
                self.tr("保存 API 密钥", "Save API Key"),
                self.tr("保存密钥", "Save Key"),
            ),
            CredentialChange::Clear(CredentialLocation::Stored) => (
                self.tr("清除已保存凭据", "Clear Saved Credentials"),
                self.tr("确认清除", "Confirm Removal"),
            ),
            CredentialChange::Clear(CredentialLocation::Config) => (
                self.tr(
                    "清除供应商定义内的凭据",
                    "Clear Credentials from Provider Definition",
                ),
                self.tr("确认清除", "Confirm Removal"),
            ),
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                self.text(heading, 15.0, palette.text)
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .child(self.text(quick_setup::provider_name(id).to_owned(), 13.0, palette.muted))
            .when(matches!(change, CredentialChange::SetKey), |form| {
                form.child(
                    div()
                        .flex()
                        .items_center()
                        .h(px(44.0))
                        .px_2()
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(palette.strong_line)
                        .child(self.search_input_element(cx)),
                )
            })
            .when(
                matches!(self.provider_settings.notice, Some(Notice::InvalidKey)),
                |form| {
                    form.child(self.text(
                        self.tr("请输入非空 API 密钥，最多 8192 字节且不得含控制字符。", "Enter a nonempty API key of up to 8192 bytes with no control characters."),
                        13.0,
                        palette.danger,
                    ))
                },
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        self.provider_button("cancel-provider-edit", self.tr("取消", "Cancel"))
                            .on_click(cx.listener(|shell, _, window, cx| {
                                shell.cancel_provider_edit(window, cx)
                            })),
                    )
                    .child(
                        self.provider_button("submit-provider-credential", label)
                            .on_click(cx.listener(|shell, _, window, cx| {
                                shell.submit_credential_change(window, cx)
                            })),
                    ),
            )
    }
}
