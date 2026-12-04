//! Provider cards and a model search independent of settings navigation search.

use gpui::{
    ClipboardItem, Context, Div, ElementId, FontWeight, SharedString, Window, div, point,
    prelude::*, px,
};
use work_core::api::{
    CredentialLocation, ProviderApi, ProviderEntry, ProviderModel, StoredCredential,
};

use super::{CredentialChange, Panel, Shell, quick_setup};

const PREVIEW_MODELS: usize = 4;
const MODEL_PAGE: usize = 8;

fn matches_model(model: &ProviderModel, query: &str) -> bool {
    model.id.to_lowercase().contains(query) || model.name.to_lowercase().contains(query)
}

impl Panel {
    fn model_query(&self) -> String {
        self.model_search
            .as_ref()
            .map_or_else(String::new, |input| input.buffer.text.trim().to_lowercase())
    }
}

impl Shell {
    /// Reveal the focused group after Tab without adding another scroll container.
    pub(super) fn provider_focus_region(
        &self,
        id: impl Into<ElementId>,
        child: impl IntoElement,
        cx: &Context<Self>,
    ) -> Div {
        let focus = self
            .provider_settings
            .focus_regions
            .borrow_mut()
            .entry(id.into())
            .or_insert_with(|| cx.focus_handle())
            .clone();
        let requested = self.provider_settings.reveal_focus.clone();
        let scroll = if self.provider_settings.editing() {
            self.provider_settings.modal_scroll.clone()
        } else {
            self.settings.content_scroll.clone()
        };
        div()
            .min_w_0()
            .track_focus(&focus)
            .tab_index(0)
            .tab_stop(false)
            .on_children_prepainted(move |children, window, cx| {
                if !requested.get() || !focus.contains_focused(window, cx) {
                    return;
                }
                let Some(bounds) = children.first() else {
                    return;
                };
                requested.set(false);
                let viewport = scroll.bounds();
                let top = viewport.top() + px(8.0);
                let bottom = viewport.bottom() - px(8.0);
                let delta = if bounds.top() < top {
                    top - bounds.top()
                } else if bounds.bottom() > bottom {
                    bottom - bounds.bottom()
                } else {
                    px(0.0)
                };
                if delta != px(0.0) {
                    let scroll = scroll.clone();
                    window.defer(cx, move |window, _| {
                        scroll.set_offset(point(px(0.0), scroll.offset().y + delta));
                        window.refresh();
                    });
                }
            })
            .child(child)
    }

    pub(in crate::shell) fn clear_provider_model_search(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(input) = &mut self.provider_settings.model_search else {
            return false;
        };
        if !input.focus.is_focused(window) || input.buffer.text.is_empty() {
            return false;
        }
        input.clear();
        cx.notify();
        true
    }

    pub(super) fn provider_model_search(&self, cx: &mut Context<Self>) -> Div {
        let palette = self.palette;
        let row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w(px(140.0))
                    .flex()
                    .items_center()
                    .min_h(px(44.0))
                    .px_2()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(palette.strong_line)
                    .child(self.provider_model_search_input(cx)),
            )
            .when(!self.provider_settings.model_query().is_empty(), |row| {
                row.child(
                    self.provider_button(
                        "clear-provider-model-search",
                        self.tr("清除搜索", "Clear Search"),
                    )
                    .on_click(cx.listener(|shell, _, window, cx| {
                        if let Some(input) = &mut shell.provider_settings.model_search {
                            input.clear();
                            input.focus.focus(window);
                        }
                        cx.notify();
                    })),
                )
            });
        self.provider_focus_region("provider-search-region", row, cx)
    }

    pub(super) fn provider_cards(
        &self,
        providers: &[ProviderEntry],
        cx: &mut Context<Self>,
    ) -> Div {
        let query = self.provider_settings.model_query();
        let matching: Vec<_> = providers
            .iter()
            .filter(|provider| {
                query.is_empty()
                    || provider.definition.as_ref().is_some_and(|definition| {
                        definition
                            .models
                            .iter()
                            .any(|model| matches_model(model, &query))
                    })
            })
            .collect();
        let model_count = providers
            .iter()
            .filter_map(|provider| provider.definition.as_ref())
            .flat_map(|definition| &definition.models)
            .filter(|model| matches_model(model, &query))
            .count();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(self.text(
                if query.is_empty() {
                    format!(
                        "{} {} · {} {}",
                        providers.len(),
                        self.tr("家服务商", "providers"),
                        model_count,
                        self.tr("个自定义模型", "custom models")
                    )
                } else {
                    format!(
                        "{} {} · {} {}",
                        model_count,
                        self.tr("个匹配模型", "matching models"),
                        matching.len(),
                        self.tr("家服务商", "providers")
                    )
                },
                12.0,
                self.palette.muted,
            ))
            .when(matching.is_empty(), |body| {
                body.child(self.text(
                    self.tr(
                        "没有匹配的模型。请尝试其他 ID 或显示名称，或清除搜索。",
                        "No matching models. Try another ID or display name, or clear the search.",
                    ),
                    13.0,
                    self.palette.muted,
                ))
            })
            .children(
                matching
                    .into_iter()
                    .map(|provider| self.provider_card(provider, &query, cx)),
            )
    }

    fn provider_card(&self, provider: &ProviderEntry, query: &str, cx: &mut Context<Self>) -> Div {
        let palette = self.palette;
        let name = provider
            .definition
            .as_ref()
            .map(|definition| definition.name.trim())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| quick_setup::provider_name(&provider.id));
        let current = self.session.is_some()
            && self
                .composer_config
                .observed
                .as_ref()
                .is_some_and(|observed| {
                    observed.runtime.provider.as_deref() == Some(provider.id.as_str())
                });
        let managing = self.provider_settings.managing.as_deref() == Some(provider.id.as_str());
        let writable = self.provider_settings.writable_catalog().is_some();
        let count = provider
            .definition
            .as_ref()
            .map_or(0, |definition| definition.models.len());
        let id = provider.id.clone();
        div()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_3()
            .rounded(px(12.0))
            .border_1()
            .border_color(if current {
                palette.strong_line
            } else {
                palette.line
            })
            .bg(palette.bg)
            .p_4()
            .child(
                self.provider_focus_region(
                    SharedString::from(format!("provider-heading-region-{}", provider.id)),
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .min_w_0()
                                .flex_1()
                                .child(self.provider_logo(&provider.id))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .child(
                                            self.text(name.to_owned(), 15.0, palette.text)
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .truncate(),
                                        )
                                        .child(
                                            self.text(provider.id.clone(), 12.0, palette.muted)
                                                .truncate(),
                                        ),
                                ),
                        )
                        .when(current, |row| {
                            row.child(self.text(
                                self.tr("本会话使用中", "Used by This Session"),
                                12.0,
                                palette.success,
                            ))
                        })
                        .child(
                            self.setting_choice(
                                SharedString::from(format!("manage-provider-{id}")),
                                if managing {
                                    self.tr("收起管理", "Close Management")
                                } else {
                                    self.tr("管理", "Manage")
                                },
                                managing,
                            )
                            .on_click(cx.listener(
                                move |shell, _, _, cx| {
                                    shell.provider_settings.managing =
                                        (!managing).then(|| id.clone());
                                    cx.notify();
                                },
                            )),
                        ),
                    cx,
                ),
            )
            .child(self.text(
                format!(
                    "{} · {count} {}",
                    if provider.configured {
                        self.tr("自定义服务商配置", "Custom provider configuration")
                    } else {
                        self.tr("已保存授权记录", "Saved authorization record")
                    },
                    self.tr("个自定义模型", "custom models")
                ),
                12.0,
                palette.muted,
            ))
            .child(self.provider_credential_status(provider))
            .child(self.text(
                self.tr(
                    "连接状态：未检测 · 保存凭据不代表连接可用",
                    "Connection: not tested · Saved credentials do not confirm connectivity",
                ),
                12.0,
                palette.muted,
            ))
            .when_some(provider.diagnostic.as_ref(), |card, diagnostic| {
                card.child(self.text(diagnostic.clone(), 12.0, palette.danger))
            })
            .when(managing, |card| {
                let management = self.provider_management(provider, writable, cx);
                card.child(self.provider_focus_region(
                    SharedString::from(format!("provider-management-region-{}", provider.id)),
                    management,
                    cx,
                ))
            })
            .child(self.provider_models(provider, query, writable, cx))
    }

    fn provider_credential_status(&self, provider: &ProviderEntry) -> Div {
        let palette = self.palette;
        let stored = match provider.stored_credential {
            StoredCredential::None => self.tr(
                "授权文件：未保存凭据",
                "Authorization file: no saved credentials",
            ),
            StoredCredential::ApiKey => self.tr(
                "授权文件：API Key 已保存  ••••••••",
                "Authorization file: API key saved  ••••••••",
            ),
            StoredCredential::OAuth => self.tr(
                "授权文件：订阅登录已保存  ••••••••",
                "Authorization file: subscription sign-in saved  ••••••••",
            ),
            StoredCredential::Other => self.tr(
                "授权文件：凭据已保存  •••••••••",
                "Authorization file: credentials saved  ••••••••",
            ),
        };
        div().flex().flex_col().gap_1()
            .child(self.text(stored, 13.0, palette.text))
            .when(provider.config_key_present, |status| status.child(self.text(
                self.tr("服务商配置：已配置凭据来源", "Provider configuration: credential source configured"), 13.0, palette.text,
            )))
            .when(provider.stored_credential == StoredCredential::None && !provider.config_key_present, |status| status.child(self.text(
                self.tr("可添加 API Key；节点也可能使用环境变量或其他运行配置。", "Add an API key. The node may also use environment variables or other runtime settings."), 12.0, palette.muted,
            )))
    }

    fn provider_management(
        &self,
        provider: &ProviderEntry,
        writable: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let palette = self.palette;
        div().flex().flex_col().gap_2().border_t_1().border_color(palette.line).pt_3()
            .when_some(provider.definition.as_ref(), |body, definition| {
                let protocol = match definition.api {
                    ProviderApi::AnthropicMessages => "Anthropic Messages",
                    ProviderApi::OpenaiCompletions => "OpenAI Completions",
                    ProviderApi::OpenaiResponses => "OpenAI Responses",
                };
                body.child(self.text(format!("{}: {protocol}", self.tr("接口协议", "API protocol")), 12.0, palette.muted))
                    .child(self.text(format!("Base URL: {}", definition.base_url), 12.0, palette.muted).min_w_0().truncate())
            })
            .child(self.text(self.tr("更换授权 API Key 保存到此服务商的授权文件；服务商配置中的 Key 请通过“编辑服务商”修改。", "Replace the authorization API key in this provider's authorization file. Use Edit Provider to change the key in its configuration."), 12.0, palette.muted))
            .when(writable, |body| body.child(
                div().flex().flex_wrap().gap_2()
                    .children(self.provider_definition_actions(provider, cx))
                    .children([
                        ("provider-key", if provider.stored_credential == StoredCredential::None { self.tr("添加授权 API Key", "Add Authorization API Key") } else { self.tr("更换授权 API Key", "Replace Authorization API Key") }, CredentialChange::SetKey),
                        ("provider-clear-stored", self.tr("删除授权文件中的凭据", "Delete Authorization Credentials"), CredentialChange::Clear(CredentialLocation::Stored)),
                        ("provider-clear-config", self.tr("删除服务商配置中的凭据", "Delete Configuration Credentials"), CredentialChange::Clear(CredentialLocation::Config)),
                    ].into_iter().filter(|(_, _, change)| change.available(provider)).map(|(button, label, change)| {
                        let id = provider.id.clone();
                        self.provider_button(SharedString::from(format!("{button}-{id}")), label)
                            .when(matches!(change, CredentialChange::Clear(_)), |button| button.border_color(palette.danger).text_color(palette.danger))
                            .on_click(cx.listener(move |shell, _, window, cx| shell.open_credential_editor(&id, change, window, cx)))
                    })),
            ))
    }

    fn provider_models(
        &self,
        provider: &ProviderEntry,
        query: &str,
        writable: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let palette = self.palette;
        let current_model = self
            .composer_config
            .observed
            .as_ref()
            .filter(|observed| {
                self.session.is_some()
                    && observed.runtime.provider.as_deref() == Some(provider.id.as_str())
            })
            .and_then(|observed| observed.runtime.model_id.as_deref());
        let mut models: Vec<_> = provider
            .definition
            .as_ref()
            .into_iter()
            .flat_map(|definition| definition.models.iter().enumerate())
            .filter(|(_, model)| matches_model(model, query))
            .collect();
        models.sort_by_key(|(_, model)| Some(model.id.as_str()) != current_model);
        let count = models.len();
        let limit = self
            .provider_settings
            .visible_models
            .get(&provider.id)
            .copied()
            .unwrap_or(PREVIEW_MODELS);
        let id = provider.id.clone();
        div().flex().flex_col().gap_2().min_w_0().border_t_1().border_color(palette.line).pt_3()
            .child(self.provider_focus_region(SharedString::from(format!("provider-model-heading-region-{}", provider.id)), div().flex().flex_wrap().items_center().justify_between().gap_2()
                .child(self.text(format!("{} · {count}", self.tr("模型", "Models")), 13.0, palette.text).font_weight(FontWeight::SEMIBOLD))
                .when(writable && provider.definition.is_some(), |heading| heading.child(
                    self.setting_choice(SharedString::from(format!("add-provider-model-{id}")), self.tr("添加模型", "Add Model"), false)
                        .on_click(cx.listener(move |shell, _, window, cx| shell.open_provider_model_editor(&id, None, window, cx))),
                )), cx))
            .when(count == 0, |list| list.child(self.text(
                if provider.definition.is_none() {
                    self.tr("未提供可编辑的模型列表。内置模型请在会话模型选择器中查看。", "No editable model list is available. Find built-in models in the session model selector.")
                } else if !query.is_empty() {
                    self.tr("没有匹配的模型。", "No matching models.")
                } else {
                    self.tr("尚未添加模型。点击“添加模型”填写精确的 Model ID。", "No models yet. Choose Add Model and enter an exact model ID.")
                }, 12.0, palette.muted,
            )))
            .children(models.into_iter().take(limit).map(|(index, model)| {
                let provider_id = provider.id.clone();
                let copy_id = model.id.clone();
                let mut metadata = Vec::new();
                if model.reasoning { metadata.push(self.tr("支持推理", "Reasoning").to_owned()); }
                if let Some(context) = model.context_window { metadata.push(format!("{} {context}", self.tr("上下文", "Context"))); }
                if let Some(max) = model.max_tokens { metadata.push(format!("{} {max}", self.tr("最大输出", "Max output"))); }
                let row = div().min_w_0().flex().flex_wrap().items_center().gap_2().py_2()
                    .child(div().flex_1().min_w(px(120.0))
                        .child(self.text(model.id.clone(), 13.0, palette.text).font_family(crate::shell::rich_text::CODE_FONT).truncate())
                        .when(!model.name.trim().is_empty() && model.name != model.id, |row| row.child(self.text(model.name.clone(), 12.0, palette.muted).truncate()))
                        .when(!metadata.is_empty(), |row| row.child(self.text(metadata.join(" · "), 11.0, palette.muted))))
                    .when(Some(model.id.as_str()) == current_model, |row| row.child(self.text(self.tr("本会话", "This Session"), 11.0, palette.success)))
                    .child(self.navigation_tooltip(
                        self.setting_choice(SharedString::from(format!("copy-provider-model-{}-{index}", provider.id)), self.tr("复制 ID", "Copy ID"), false)
                            .on_click(cx.listener(move |_, _, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(copy_id.clone())))),
                        model.id.clone(),
                    ))
                    .when(writable, |row| row.child(
                        self.setting_choice(SharedString::from(format!("edit-provider-model-{}-{index}", provider.id)), self.tr("编辑", "Edit"), false)
                            .on_click(cx.listener(move |shell, _, window, cx| shell.open_provider_model_editor(&provider_id, Some(index), window, cx))),
                    ));
                self.provider_focus_region(SharedString::from(format!("provider-model-region-{}-{index}", provider.id)), row, cx)
            }))
            .when(count > limit || limit > PREVIEW_MODELS, |list| {
                list.child(self.provider_focus_region(SharedString::from(format!("provider-model-pagination-region-{}", provider.id)), div().flex().flex_wrap().gap_2()
                    .when(count > limit, |actions| {
                        let id = provider.id.clone();
                        actions.child(self.setting_choice(SharedString::from(format!("more-provider-models-{id}")), self.tr("显示更多模型", "Show More Models"), false)
                            .on_click(cx.listener(move |shell, _, _, cx| {
                                shell.provider_settings.visible_models.insert(id.clone(), limit.saturating_add(MODEL_PAGE));
                                cx.notify();
                            })))
                    })
                    .when(limit > PREVIEW_MODELS, |actions| {
                        let id = provider.id.clone();
                        actions.child(self.setting_choice(SharedString::from(format!("collapse-provider-models-{id}")), self.tr("收起模型列表", "Collapse Models"), false)
                            .on_click(cx.listener(move |shell, _, _, cx| {
                                shell.provider_settings.visible_models.remove(&id);
                                cx.notify();
                            })))
                    }), cx))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_search_matches_exact_ids_and_display_names_without_case_sensitivity() {
        let model = ProviderModel {
            id: "group/Cheap-First".into(),
            name: "快速模型 Alpha".into(),
            reasoning: false,
            context_window: None,
            max_tokens: None,
        };
        assert!(matches_model(&model, "group/cheap"));
        assert!(matches_model(&model, "快速模型"));
        assert!(matches_model(&model, "alpha"));
        assert!(!matches_model(&model, "unknown"));
        assert!(matches_model(&model, ""));
    }
}
