//! Node-owned provider settings and write-only credentials.

use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, HashMap},
    rc::Rc,
};

use gpui::{Context, Div, FocusHandle, FontWeight, Task, Window, div, prelude::*, px};
use work_core::api::{
    CredentialLocation, ProviderAction, ProviderCatalog, ProviderEntry, ProviderMutation,
    StoredCredential,
};

use super::Shell;

#[path = "provider_cards.rs"]
mod cards;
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
    extension_install: quick_setup::ExtensionInstall,
    definition_inputs: Option<[super::editor::SearchInput; DefinitionField::COUNT]>,
    pub(super) model_search: Option<super::editor::SearchInput>,
    visible_models: BTreeMap<String, usize>,
    managing: Option<String>,
    discard_confirmation: bool,
    focus_regions: RefCell<HashMap<gpui::ElementId, FocusHandle>>,
    pub(super) reveal_focus: Rc<Cell<bool>>,
    modal_scroll: gpui::ScrollHandle,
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
        self.editor.is_some()
            || self.definition.is_some()
            || self.subscription.is_some()
            || self.quick_setup.is_some()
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
        self.quick_setup = None;
        self.definition_inputs = None;
        self.modal_focus = None;
        self.discard_confirmation = false;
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
        self.provider_settings
            .model_search
            .get_or_insert_with(|| super::editor::SearchInput::new(cx));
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
        if self.provider_settings.discard_confirmation {
            self.provider_settings.discard_confirmation = false;
            self.focus_provider_modal(window, cx);
            cx.notify();
            return;
        }
        if self.provider_settings.definition_dirty() {
            self.provider_settings.discard_confirmation = true;
            self.focus_provider_modal(window, cx);
            cx.notify();
            return;
        }
        self.discard_provider_edit(window, cx);
    }

    fn discard_provider_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.provider_settings.leave();
        self.search.clear();
        self.focus_settings_title(window);
        cx.notify();
    }

    pub(super) fn activate_provider_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.provider_settings.discard_confirmation {
            return;
        }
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
        let form = if panel.discard_confirmation {
            self.provider_discard_form(cx)
        } else if let Some(setup) = &panel.quick_setup {
            self.provider_quick_setup(setup, cx)
        } else if let Some((id, change)) = &panel.editor {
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
                                .track_scroll(&panel.modal_scroll)
                                .p_5()
                                .child(form),
                        )
                        .when_some(
                            (!panel.discard_confirmation)
                                .then_some(panel)
                                .and_then(|panel| {
                                    panel.definition.as_ref().and_then(|editor| {
                                        self.provider_definition_submit_label(editor)
                                    })
                                }),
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
                        )
                        .when_some(
                            panel
                                .editor
                                .as_ref()
                                .filter(|_| !panel.discard_confirmation),
                            |dialog, (_, change)| {
                                dialog.child(
                                    div()
                                        .flex_none()
                                        .border_t_1()
                                        .border_color(palette.line)
                                        .px_5()
                                        .py_3()
                                        .child(self.provider_credential_footer(*change, cx)),
                                )
                            },
                        ),
                ),
        )
    }

    pub(super) fn provider_settings(&self, cx: &mut Context<Self>) -> Div {
        let panel = &self.provider_settings;
        let palette = self.palette;
        let pending = panel.pending.is_some();
        let body =
            div()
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
                        .child(
                            self.text(self.tr("模型服务商", "Model Providers"), 15.0, palette.text)
                                .font_weight(FontWeight::SEMIBOLD),
                        )
                        .when(self.node.is_some(), |heading| {
                            heading.child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap_2()
                                    .child(
                                        self.setting_choice(
                                            "refresh-providers",
                                            self.tr("刷新", "Refresh"),
                                            false,
                                        )
                                        .when(pending, |button| button.opacity(0.6))
                                        .on_click(
                                            cx.listener(|shell, _, _, cx| {
                                                shell.read_provider_catalog(cx)
                                            }),
                                        ),
                                    )
                                    .when(panel.writable_catalog().is_some(), |actions| {
                                        actions
                                            .child(
                                                self.setting_choice(
                                                    "provider-quick-setup",
                                                    self.tr("快速配置", "Quick Setup"),
                                                    false,
                                                )
                                                .on_click(cx.listener(|shell, _, window, cx| {
                                                    shell.open_provider_quick_setup(window, cx);
                                                })),
                                            )
                                            .child(
                                                self.setting_choice(
                                                    "add-provider-definition",
                                                    self.tr("添加服务商", "Add Provider"),
                                                    false,
                                                )
                                                .on_click(cx.listener(|shell, _, window, cx| {
                                                    shell.open_provider_definition(
                                                        None, false, window, cx,
                                                    )
                                                })),
                                            )
                                    }),
                            )
                        }),
                );
        let body = body.child(self.text(
            self.tr(
                "按服务商管理连接、凭据和模型。编辑弹窗中的更改统一应用；连接测试与保存状态分别显示。",
                "Manage connections, credentials and models by provider. Apply changes in each editor; connection tests and saved settings have separate states.",
            ),
            13.0,
            palette.muted,
        ));
        let body = body.when_some(panel.notice, |body, notice| {
            let message = match notice {
                Notice::Saved {
                    requires_restart: true,
                } => self.tr("更改已保存并回读确认。在会话模型选项中重载节点空闲会话宿主后，运行时才会读取新配置；保存不会切换本会话模型。", "Changes saved and confirmed. Reload idle node session hosts in the session model options to read the new settings at runtime. Saving does not switch this session’s model."),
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
                    "尚未添加服务商。点击“添加服务商”配置兼容接口，或使用“快速配置”接入预置服务商。",
                    "No providers yet. Choose Add Provider to configure a compatible endpoint, or Quick Setup for a preset provider.",
                ),
                13.0,
                palette.muted,
            )),
            Some(Ok(catalog)) => body
                .when(panel.model_search.is_some(), |body| body.child(self.provider_model_search(cx)))
                .child(self.provider_cards(&catalog.providers, cx)),
        }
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
        let heading = match change {
            CredentialChange::SetKey => {
                self.tr("更换授权 API Key", "Replace Authorization API Key")
            }
            CredentialChange::Clear(CredentialLocation::Stored) => {
                self.tr("删除授权文件中的凭据", "Delete Authorization Credentials")
            }
            CredentialChange::Clear(CredentialLocation::Config) => {
                self.tr("删除服务商配置中的凭据", "Delete Configuration Credentials")
            }
        };
        let entry = self
            .provider_settings
            .catalog
            .as_ref()
            .and_then(|catalog| catalog.as_ref().ok())
            .and_then(|catalog| catalog.providers.iter().find(|entry| entry.id == id));
        let name = entry
            .and_then(|entry| entry.definition.as_ref())
            .map(|definition| definition.name.trim())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| quick_setup::provider_name(id));
        let current = self.session.is_some()
            && self
                .composer_config
                .observed
                .as_ref()
                .is_some_and(|observed| observed.runtime.provider.as_deref() == Some(id));
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                self.text(heading, 15.0, palette.text)
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .child(self.text(format!("{name} · {id}"), 13.0, palette.text))
            .child(self.text(match change {
                CredentialChange::SetKey => self.tr("仅更新此节点授权文件中该服务商的 API Key。输入新 Key 后点击应用；取消不会修改已保存的凭据。", "Update this provider’s API key in the node’s authorization file. Enter a new key and apply; cancelling preserves saved credentials."),
                CredentialChange::Clear(CredentialLocation::Stored) => self.tr("仅删除此服务商在节点授权文件中保存的凭据。服务商配置内的 Key、环境变量和远端订阅授权会保留；此操作无法撤销。", "Delete only this provider’s saved authorization credentials on the node. Configuration keys, environment variables and remote subscription grants remain. This cannot be undone."),
                CredentialChange::Clear(CredentialLocation::Config) => self.tr("仅删除此服务商配置中保存的凭据，模型和连接设置会保留。单独的授权凭据及环境变量不受影响；此操作无法撤销。", "Delete only the credentials saved in this provider’s configuration. Models, connection settings, separate authorization credentials and environment variables remain. This cannot be undone."),
            }, 13.0, palette.muted))
            .when(current, |form| form.child(self.text(
                self.tr("本会话正在使用此服务商。更改在会话宿主重载后生效；若无其他有效凭据，后续模型调用可能失败。可取消并先切换本会话模型。", "This session uses this provider. Changes take effect after session hosts reload. Without another valid credential, later model calls may fail. Cancel to switch this session’s model first."),
                13.0, palette.danger,
            )))
            .when(matches!(change, CredentialChange::SetKey) && entry.is_some_and(|entry| matches!(entry.stored_credential, StoredCredential::OAuth | StoredCredential::Other)), |form| form.child(self.text(
                self.tr("应用新 API Key 会替换此服务商已保存的订阅登录或其他授权凭据。", "Applying a new API key replaces this provider’s saved subscription sign-in or other authorization credentials."), 13.0, palette.danger,
            )))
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
    }

    fn provider_credential_footer(&self, change: CredentialChange, cx: &mut Context<Self>) -> Div {
        let deleting = matches!(change, CredentialChange::Clear(_));
        div()
            .flex()
            .flex_wrap()
            .justify_end()
            .gap_2()
            .child(
                self.provider_button("cancel-provider-edit", self.tr("取消", "Cancel"))
                    .on_click(
                        cx.listener(|shell, _, window, cx| shell.cancel_provider_edit(window, cx)),
                    ),
            )
            .child(
                self.provider_button(
                    "submit-provider-credential",
                    if deleting {
                        self.tr("确认删除凭据", "Delete Credentials")
                    } else {
                        self.tr("应用新 API Key", "Apply New API Key")
                    },
                )
                .when(deleting, |button| button.border_color(self.palette.danger))
                .on_click(
                    cx.listener(|shell, _, window, cx| shell.submit_credential_change(window, cx)),
                ),
            )
    }

    fn provider_discard_form(&self, cx: &mut Context<Self>) -> Div {
        div().flex().flex_col().gap_3()
            .child(self.text(self.tr("放弃未应用的更改？", "Discard Unapplied Changes?"), 16.0, self.palette.text).font_weight(FontWeight::SEMIBOLD))
            .child(self.text(self.tr("服务商及模型的编辑尚未保存。继续编辑以保留草稿，或放弃本次更改。节点上已保存的配置不会被修改。", "Provider and model edits have not been saved. Continue editing to keep the draft, or discard these changes. Saved node settings remain unchanged."), 13.0, self.palette.muted))
            .child(div().flex().flex_wrap().justify_end().gap_2()
                .child(self.provider_button("continue-provider-edit", self.tr("继续编辑", "Continue Editing"))
                    .on_click(cx.listener(|shell, _, window, cx| shell.cancel_provider_edit(window, cx))))
                .child(self.provider_button("discard-provider-edit", self.tr("放弃更改", "Discard Changes"))
                    .border_color(self.palette.danger)
                    .on_click(cx.listener(|shell, _, window, cx| shell.discard_provider_edit(window, cx)))))
    }
}
