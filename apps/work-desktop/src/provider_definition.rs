//! Edit the node's projected provider definitions using the workbench text input.

use gpui::{Context, Div, FontWeight, Task, Window, div, prelude::*, px};
use work_core::api::{
    ProviderAction, ProviderApi, ProviderDefinition, ProviderEntry, ProviderModel,
};

use super::{Panel, Shell, probe};
use crate::shell::{editor::SearchInput, settings::Locale};

pub(super) enum Editor {
    Definition(Box<Draft>),
    Remove(String),
}

pub(super) struct Draft {
    original: Option<ProviderDefinition>,
    value: ProviderDefinition,
    model: Option<usize>,
    saved_models: usize,
    error: Option<&'static str>,
    key: String,
    discovered: Vec<String>,
    probe: Option<ProbeJob>,
    probe_status: Option<Result<ProbeStatus, String>>,
}

enum ProbeStatus {
    ModelsFetched,
    NoModels,
    ModelPassed,
}

struct ProbeJob {
    _task: Task<()>,
    abort: tokio::task::AbortHandle,
    loading_models: bool,
}

impl Drop for ProbeJob {
    fn drop(&mut self) {
        self.abort.abort();
    }
}

enum ModelSelection {
    Existing(usize),
    Manual,
    Discovered(usize),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::shell) enum Field {
    Id,
    Name,
    Endpoint,
    Key,
    ModelId,
    ModelName,
    ContextWindow,
    MaxTokens,
}

impl Field {
    const PROVIDER: [Self; 4] = [Self::Id, Self::Name, Self::Endpoint, Self::Key];
    const MODEL: [Self; 4] = [
        Self::ModelId,
        Self::ModelName,
        Self::ContextWindow,
        Self::MaxTokens,
    ];
    pub(in crate::shell) const COUNT: usize = Self::PROVIDER.len() + Self::MODEL.len();

    fn all() -> impl Iterator<Item = Self> {
        Self::PROVIDER.into_iter().chain(Self::MODEL)
    }

    pub(in crate::shell) fn label(self, locale: Locale) -> &'static str {
        let (chinese, english) = match self {
            Self::Id => ("供应商 ID", "Provider ID"),
            Self::Name => ("供应商名称", "Provider Name"),
            Self::Endpoint => ("服务地址 URL", "Base URL"),
            Self::Key => ("API 密钥", "API Key"),
            Self::ModelId => ("模型 ID", "Model ID"),
            Self::ModelName => ("模型名称", "Model Name"),
            Self::ContextWindow => ("上下文窗口", "Context Window"),
            Self::MaxTokens => ("最大输出 Token", "Max Output Tokens"),
        };
        locale.text(chinese, english)
    }
}

impl Draft {
    fn new(original: Option<ProviderDefinition>) -> Self {
        let value = original.clone().unwrap_or_else(|| ProviderDefinition {
            id: String::new(),
            name: String::new(),
            api: ProviderApi::OpenaiCompletions,
            base_url: String::new(),
            models: Vec::new(),
        });
        Self {
            saved_models: value.models.len(),
            original,
            value,
            model: None,
            error: None,
            key: String::new(),
            discovered: Vec::new(),
            probe: None,
            probe_status: None,
        }
    }

    fn model(&self) -> &ProviderModel {
        &self.value.models[self.model.expect("model editor is open")]
    }

    fn model_mut(&mut self) -> &mut ProviderModel {
        &mut self.value.models[self.model.expect("model editor is open")]
    }

    fn value(&self, field: Field) -> String {
        match field {
            Field::Id => self.value.id.clone(),
            Field::Name => self.value.name.clone(),
            Field::Endpoint => self.value.base_url.clone(),
            Field::Key => self.key.clone(),
            Field::ModelId => self.model().id.clone(),
            Field::ModelName => self.model().name.clone(),
            Field::ContextWindow => self
                .model()
                .context_window
                .map(|v| v.to_string())
                .unwrap_or_default(),
            Field::MaxTokens => self
                .model()
                .max_tokens
                .map(|v| v.to_string())
                .unwrap_or_default(),
        }
    }

    fn set(&mut self, field: Field, value: String) -> Result<(), &'static str> {
        match field {
            Field::Id => self.value.id = value,
            Field::Name => self.value.name = value,
            Field::Endpoint => {
                if self.value.base_url != value {
                    self.reset_probe();
                }
                self.value.base_url = value;
            }
            Field::Key => {
                if !valid_text(&value, 8192) || value.chars().any(char::is_whitespace) {
                    return Err("API 密钥最多 8192 字节，且不能包含空白或控制字符。");
                }
                if self.key != value {
                    self.reset_probe();
                }
                self.key = value;
            }
            Field::ModelId => self.model_mut().id = value,
            Field::ModelName => self.model_mut().name = value,
            Field::ContextWindow => self.model_mut().context_window = token_count(&value)?,
            Field::MaxTokens => self.model_mut().max_tokens = token_count(&value)?,
        }
        Ok(())
    }

    fn clear_probe_feedback(&mut self) {
        self.probe = None;
        self.probe_status = None;
    }

    fn reset_probe(&mut self) {
        self.clear_probe_feedback();
        self.discovered.clear();
    }

    pub(super) fn clear_submission(&mut self) {
        self.key.clear();
        self.reset_probe();
    }

    fn validate(&self) -> Result<(), &'static str> {
        let definition = &self.value;
        if definition.id.is_empty()
            || definition.id.len() > 96
            || matches!(definition.id.as_str(), "." | "..")
            || !definition
                .id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
        {
            return Err("供应商 ID 须为 1–96 个字母、数字或 -_.，且不能为 . 或 ..。");
        }
        if !valid_text(&definition.name, 160) {
            return Err("供应商名称最多 160 字节，且不能包含控制字符。");
        }
        let url = &definition.base_url;
        let authority = url
            .strip_prefix("https://")
            .or_else(|| url.strip_prefix("http://"))
            .and_then(|rest| rest.split('/').next())
            .unwrap_or_default();
        if authority.is_empty()
            || authority.contains('@')
            || url.contains(['?', '#', '\\'])
            || url.len() > 2048
            || url.chars().any(|ch| ch.is_whitespace() || ch.is_control())
        {
            return Err("请输入 HTTP(S) 服务地址，地址中不能包含凭据、查询、片段或空白。");
        }
        let mut ids = std::collections::BTreeSet::new();
        if definition.models.iter().any(|model| {
            model.id.is_empty()
                || model.id.trim() != model.id
                || !valid_text(&model.id, 200)
                || !valid_text(&model.name, 200)
                || !ids.insert(&model.id)
        }) {
            return Err("模型 ID 须唯一且无首尾空白，ID 和名称最多 200 字节。");
        }
        if definition.models.iter().any(|model| {
            model
                .context_window
                .zip(model.max_tokens)
                .is_some_and(|(window, max)| max > window)
        }) {
            return Err("最大输出 Token 不能超过上下文窗口。");
        }
        Ok(())
    }
}

fn valid_text(value: &str, max: usize) -> bool {
    value.len() <= max && !value.chars().any(char::is_control)
}

fn token_count(value: &str) -> Result<Option<u64>, &'static str> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    match value.parse::<u64>() {
        Ok(count @ 1..=100_000_000) => Ok(Some(count)),
        _ => Err("Token 数须为 1–100000000 的整数，可留空。"),
    }
}

impl Panel {
    pub(in crate::shell) fn definition_input(&self, field: Field) -> &SearchInput {
        &self
            .definition_inputs
            .as_ref()
            .expect("provider definition is open")[field as usize]
    }

    pub(in crate::shell) fn definition_input_mut(&mut self, field: Field) -> &mut SearchInput {
        &mut self
            .definition_inputs
            .as_mut()
            .expect("provider definition is open")[field as usize]
    }

    pub(in crate::shell) fn focused_definition_field(&self, window: &Window) -> Option<Field> {
        let inputs = self.definition_inputs.as_ref()?;
        Field::all().find(|&field| inputs[field as usize].focus.is_focused(window))
    }

    fn load_definition_inputs(&mut self, cx: &Context<Shell>) {
        let Some(Editor::Definition(draft)) = &self.definition else {
            return;
        };
        let mut inputs = std::array::from_fn(|_| SearchInput::new(cx));
        for field in Field::PROVIDER {
            inputs[field as usize]
                .buffer
                .replace(None, &draft.value(field));
        }
        self.definition_inputs = Some(inputs);
    }

    pub(super) fn can_resume_definition(&self) -> bool {
        let Some(catalog) = self.writable_catalog() else {
            return false;
        };
        let Some(draft) = self.unconfirmed_definition.as_ref() else {
            return false;
        };
        let current = catalog
            .providers
            .iter()
            .find(|entry| entry.id == draft.value.id);
        match draft.original.as_ref() {
            Some(original) => current.and_then(|entry| entry.definition.as_ref()) == Some(original),
            None => current.is_none_or(|entry| !entry.configured),
        }
    }

    fn definition_draft(&mut self) -> Option<&mut Draft> {
        match self.definition.as_mut()? {
            Editor::Definition(draft) => Some(draft.as_mut()),
            Editor::Remove(_) => None,
        }
    }
}

impl Shell {
    pub(super) fn resume_provider_definition(
        &mut self,
        _: &gpui::ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panel = &mut self.provider_settings;
        if panel.editing() || !panel.can_resume_definition() {
            return;
        }
        panel.definition = panel.unconfirmed_definition.take().map(Editor::Definition);
        panel.load_definition_inputs(cx);
        self.search.clear();
        self.focus_provider_modal(window, cx);
        cx.notify();
    }

    pub(super) fn open_provider_definition(
        &mut self,
        id: Option<&str>,
        remove: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panel = &mut self.provider_settings;
        let Some(catalog) = panel.writable_catalog() else {
            return;
        };
        if panel.editing() {
            return;
        }
        panel.definition = Some(match id {
            None => Editor::Definition(Box::new(Draft::new(None))),
            Some(id) => {
                let Some(entry) = catalog.providers.iter().find(|entry| entry.id == id) else {
                    return;
                };
                if remove && entry.configured {
                    Editor::Remove(id.to_owned())
                } else if let Some(definition) = &entry.definition {
                    Editor::Definition(Box::new(Draft::new(Some(definition.clone()))))
                } else {
                    return;
                }
            }
        });
        panel.notice = None;
        panel.load_definition_inputs(cx);
        self.search.clear();
        self.focus_provider_modal(window, cx);
        cx.notify();
    }

    pub(super) fn open_provider_template(
        &mut self,
        template: ProviderDefinition,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panel = &self.provider_settings;
        let Some(catalog) = panel.writable_catalog() else {
            return;
        };
        if panel.editing() {
            return;
        }
        if catalog
            .providers
            .iter()
            .any(|entry| entry.id == template.id && entry.configured)
        {
            self.open_provider_definition(Some(&template.id), false, window, cx);
            return;
        }
        self.open_provider_definition(None, false, window, cx);
        if let Some(draft) = self.provider_settings.definition_draft() {
            draft.value = template;
            self.provider_settings.load_definition_inputs(cx);
            if let Some(inputs) = &self.provider_settings.definition_inputs {
                inputs[Field::Key as usize].focus.focus(window);
            }
        }
        cx.notify();
    }

    fn commit_provider_fields(&mut self) -> bool {
        let panel = &mut self.provider_settings;
        let (Some(Editor::Definition(draft)), Some(inputs)) =
            (&mut panel.definition, &panel.definition_inputs)
        else {
            return false;
        };
        let fields = if draft.model.is_some() {
            Field::MODEL
        } else {
            Field::PROVIDER
        };
        for field in fields {
            let buffer = &inputs[field as usize].buffer;
            if !buffer.is_committed() {
                return false;
            }
            if let Err(error) = draft.set(field, buffer.text.clone()) {
                draft.error = Some(error);
                return false;
            }
        }
        draft.error = None;
        true
    }

    fn show_provider_model(
        &mut self,
        selection: ModelSelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.commit_provider_fields() {
            cx.notify();
            return;
        }
        let panel = &mut self.provider_settings;
        let (Some(Editor::Definition(draft)), Some(inputs)) =
            (&mut panel.definition, &mut panel.definition_inputs)
        else {
            return;
        };
        let models = &mut draft.value.models;
        let (existing, id) = match selection {
            ModelSelection::Existing(index) if index < models.len() => (Some(index), String::new()),
            ModelSelection::Existing(_) => return,
            ModelSelection::Manual => (None, String::new()),
            ModelSelection::Discovered(index) => {
                let Some(id) = draft.discovered.get(index) else {
                    return;
                };
                (models.iter().position(|model| model.id == *id), id.clone())
            }
        };
        let index = if let Some(index) = existing {
            index
        } else if models.len() < 128 {
            models.push(ProviderModel {
                id,
                name: String::new(),
                reasoning: false,
                context_window: None,
                max_tokens: None,
            });
            models.len() - 1
        } else {
            return;
        };
        draft.clear_probe_feedback();
        draft.model = Some(index);
        for field in Field::MODEL {
            let input = &mut inputs[field as usize];
            input.set_value(&draft.value(field));
        }
        self.focus_provider_modal(window, cx);
        cx.notify();
    }

    fn close_provider_model(&mut self, remove: bool, window: &mut Window, cx: &mut Context<Self>) {
        if (remove || self.commit_provider_fields())
            && let Some(draft) = self.provider_settings.definition_draft()
            && let Some(index) = draft.model.take()
        {
            if remove {
                draft.value.models.remove(index);
                if index < draft.saved_models {
                    draft.saved_models -= 1;
                }
            }
            draft.error = None;
            draft.clear_probe_feedback();
            self.focus_provider_modal(window, cx);
        }
        cx.notify();
    }

    fn save_provider_definition(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Editor::Remove(id)) = &self.provider_settings.definition {
            let id = id.clone();
            self.write_provider(
                ProviderAction::RemoveConfig { id: id.clone() },
                id,
                |entry| entry.is_none_or(|entry| !entry.configured),
                window,
                cx,
            );
            return;
        }
        if !self.commit_provider_fields() {
            cx.notify();
            return;
        }
        let panel = &mut self.provider_settings;
        let Some(catalog) = panel.writable_catalog() else {
            return;
        };
        let Some(Editor::Definition(draft)) = &panel.definition else {
            return;
        };
        let error = draft.validate().err().or_else(|| {
            (draft.original.is_none()
                && catalog
                    .providers
                    .iter()
                    .any(|entry| entry.id == draft.value.id && entry.configured))
            .then_some("此 ID 已有供应商定义，请从目录打开对应条目。")
        });
        if let Some(error) = error {
            if let Some(draft) = panel.definition_draft() {
                draft.error = Some(error);
            }
            cx.notify();
            return;
        }
        let definition = draft.value.clone();
        let with_key = !draft.key.is_empty();
        let action = if with_key {
            ProviderAction::UpsertWithKey {
                definition: definition.clone(),
                key: draft.key.clone(),
            }
        } else {
            ProviderAction::Upsert {
                definition: definition.clone(),
            }
        };
        self.write_provider(
            action,
            definition.id.clone(),
            move |entry| {
                entry.is_some_and(|entry| {
                    entry.definition.as_ref() == Some(&definition)
                        && (!with_key || entry.config_key_present)
                })
            },
            window,
            cx,
        );
    }

    fn run_provider_probe(&mut self, list: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.commit_provider_fields() {
            cx.notify();
            return;
        }
        let (Some(node), Some(draft)) = (&self.node, self.provider_settings.definition_draft())
        else {
            return;
        };
        if draft.probe.is_some() {
            return;
        }
        let request = if list {
            probe::Request::Models
        } else {
            let Some(index) = draft.model else { return };
            let model = draft.value.models[index].id.clone();
            if model.trim().is_empty() {
                draft.error = Some("请先填写模型 ID。");
                cx.notify();
                return;
            }
            probe::Request::Test(model)
        };
        let task = node.provider_request_runtime().spawn(probe::run(
            draft.value.api,
            draft.value.base_url.clone(),
            draft.key.clone(),
            request,
        ));
        let abort = task.abort_handle();
        draft.error = None;
        draft.probe_status = None;
        let task = cx.spawn(async move |this, cx| {
            let result = task
                .await
                .unwrap_or_else(|_| Err("供应商请求未完成。".into()));
            let _ = this.update(cx, |shell, cx| {
                let Some(draft) = shell.provider_settings.definition_draft() else {
                    return;
                };
                draft.probe = None;
                draft.probe_status = Some(match result {
                    Ok(probe::Output::Models(models)) => {
                        draft.discovered = models;
                        Ok(if draft.discovered.is_empty() {
                            ProbeStatus::NoModels
                        } else {
                            ProbeStatus::ModelsFetched
                        })
                    }
                    Ok(probe::Output::Tested) => Ok(ProbeStatus::ModelPassed),
                    Err(error) => Err(error),
                });
                cx.notify();
            });
        });
        draft.probe = Some(ProbeJob {
            _task: task,
            abort,
            loading_models: list,
        });
        self.focus_provider_modal(window, cx);
        cx.notify();
    }

    fn provider_model_actions(&self, draft: &Draft, cx: &mut Context<Self>) -> Div {
        let index = draft.value.models.len();
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                self.text(self.tr("模型", "Models"), 14.0, self.palette.text)
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        self.provider_button(
                            "fetch-provider-models",
                            self.tr("获取模型列表", "Fetch Models"),
                        )
                        .when(draft.probe.is_some(), |button| button.opacity(0.55))
                        .on_click(cx.listener(|shell, _, window, cx| {
                            shell.run_provider_probe(true, window, cx)
                        })),
                    )
                    .when(index < 128, |row| {
                        row.child(
                            self.provider_button(
                                "provider-add-model",
                                self.tr("手动添加模型", "Add Model Manually"),
                            )
                            .on_click(cx.listener(
                                move |shell, _, window, cx| {
                                    shell.show_provider_model(ModelSelection::Manual, window, cx)
                                },
                            )),
                        )
                    }),
            )
    }

    fn provider_probe_status(&self, draft: &Draft) -> Div {
        let palette = self.palette;
        div()
            .when_some(draft.probe.as_ref(), |row, job| {
                row.child(self.text(
                    if job.loading_models {
                        self.tr("正在获取模型列表…", "Fetching model list…")
                    } else {
                        self.tr("正在测试模型…", "Testing model…")
                    },
                    13.0,
                    palette.muted,
                ))
            })
            .when_some(draft.probe_status.as_ref(), |row, status| {
                let (text, color) = match status {
                    Ok(ProbeStatus::ModelPassed) => (
                        self.tr("模型测试成功。", "Model test passed.").to_owned(),
                        palette.success,
                    ),
                    Ok(ProbeStatus::NoModels) => (
                        self.tr(
                            "服务未返回可用模型。",
                            "The endpoint returned no usable models.",
                        )
                        .to_owned(),
                        palette.muted,
                    ),
                    Ok(ProbeStatus::ModelsFetched) => (
                        self.tr(
                            "已获取模型列表。点击模型可将其添加到供应商。",
                            "Models fetched. Select a model to add it.",
                        )
                        .to_owned(),
                        palette.success,
                    ),
                    Err(error) => (error.clone(), palette.danger),
                };
                row.child(self.text(text, 13.0, color))
            })
    }

    fn discovered_models(&self, draft: &Draft, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette;
        div()
            .id("discovered-provider-models")
            .max_h(px(166.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1()
            .border_1()
            .border_color(palette.line)
            .rounded(px(8.0))
            .p_1()
            .children(draft.discovered.iter().enumerate().map(|(index, id)| {
                let selected = draft.value.models.iter().any(|model| model.id == *id);
                self.button(("discovered-provider-model", index), "")
                    .flex_none()
                    .h(px(36.0))
                    .justify_between()
                    .gap_2()
                    .tab_index(0)
                    .focus(|button| button.bg(palette.hover))
                    .child(
                        self.text(id.clone(), 13.0, palette.text)
                            .min_w_0()
                            .truncate(),
                    )
                    .child(
                        self.text(
                            if selected {
                                self.tr("已添加", "Added")
                            } else {
                                self.tr("添加", "Add")
                            },
                            12.0,
                            palette.muted,
                        )
                        .flex_none(),
                    )
                    .when(selected || draft.value.models.len() < 128, |button| {
                        button.on_click(cx.listener(move |shell, _, window, cx| {
                            shell.show_provider_model(ModelSelection::Discovered(index), window, cx)
                        }))
                    })
            }))
    }

    pub(super) fn provider_definition_submit_label(&self, editor: &Editor) -> Option<&'static str> {
        match editor {
            Editor::Remove(_) => Some(self.tr("确认移除", "Confirm Removal")),
            Editor::Definition(draft) if draft.model.is_none() => {
                Some(self.tr("保存供应商", "Save Provider"))
            }
            Editor::Definition(_) => None,
        }
    }

    pub(super) fn provider_definition_actions(
        &self,
        entry: &ProviderEntry,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::Stateful<Div>> {
        [
            (false, "编辑定义", entry.definition.is_some()),
            (true, "移除定义", entry.configured),
        ]
        .into_iter()
        .filter(|(_, _, visible)| *visible)
        .map(|(remove, label, _)| {
            let id = entry.id.clone();
            self.provider_button(
                gpui::SharedString::from(format!("provider-definition-{remove}-{id}")),
                label,
            )
            .on_click(cx.listener(move |shell, _, window, cx| {
                shell.open_provider_definition(Some(&id), remove, window, cx)
            }))
        })
        .collect()
    }

    pub(super) fn provider_definition_form(&self, editor: &Editor, cx: &mut Context<Self>) -> Div {
        let palette = self.palette;
        let body = div().flex().flex_col().gap_3();
        let draft = match editor {
            Editor::Definition(draft) => draft,
            Editor::Remove(id) => {
                return body
                    .child(self.text("移除供应商定义", 16.0, palette.text))
                    .child(self.text(id.clone(), 13.0, palette.muted))
                    .child(self.text(
                        "此操作会移除定义、其中的模型及定义内的凭据。单独保存的凭据会保留。",
                        13.0,
                        palette.muted,
                    ));
            }
        };
        let body = body.when_some(draft.error, |form, error| {
            form.child(self.text(error, 13.0, palette.danger))
        });
        if draft.model.is_some() {
            self.provider_model_form(body, draft, cx)
        } else {
            let label = if draft.original.is_some() {
                self.tr("编辑供应商", "Edit Provider")
            } else {
                self.tr("添加供应商", "Add Provider")
            };
            body.child(
                self.text(label, 16.0, palette.text)
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .child(self.provider_field(draft, Field::Id, draft.original.is_none(), cx))
            .child(self.provider_field(draft, Field::Name, true, cx))
            .child(self.provider_field(draft, Field::Endpoint, true, cx))
            .child(self.provider_field(draft, Field::Key, true, cx))
            .child(self.text(self.tr("API 协议", "API Protocol"), 13.0, palette.text))
            .child(
                div().flex().flex_wrap().gap_2().children(
                    [
                        (
                            "provider-api-completions",
                            "OpenAI Completions",
                            ProviderApi::OpenaiCompletions,
                        ),
                        (
                            "provider-api-responses",
                            "OpenAI Responses",
                            ProviderApi::OpenaiResponses,
                        ),
                        (
                            "provider-api-anthropic",
                            "Anthropic Messages",
                            ProviderApi::AnthropicMessages,
                        ),
                    ]
                    .map(|(id, label, api)| {
                        self.provider_button(id, label)
                            .when(draft.value.api == api, |button| {
                                button.bg(palette.subtle).border_color(palette.strong_line)
                            })
                            .on_click(cx.listener(move |shell, _, _, cx| {
                                if let Some(draft) = shell.provider_settings.definition_draft()
                                    && draft.value.api != api
                                {
                                    draft.value.api = api;
                                    draft.reset_probe();
                                    cx.notify();
                                }
                            }))
                    }),
                ),
            )
            .child(self.provider_model_actions(draft, cx))
            .child(self.provider_probe_status(draft))
            .when(!draft.discovered.is_empty(), |form| {
                form.child(self.discovered_models(draft, cx))
            })
            .children(draft.value.models.iter().enumerate().map(|(index, model)| {
                let label = if model.id.is_empty() {
                    "未填写模型 ID"
                } else {
                    &model.id
                };
                self.button(("provider-model", index), label)
                    .h(px(44.0))
                    .justify_start()
                    .border_1()
                    .border_color(palette.line)
                    .tab_index(0)
                    .focus(|button| button.border_color(palette.strong_line))
                    .on_click(cx.listener(move |shell, _, window, cx| {
                        shell.show_provider_model(ModelSelection::Existing(index), window, cx)
                    }))
            }))
        }
    }

    fn provider_model_form(&self, body: Div, draft: &Draft, cx: &mut Context<Self>) -> Div {
        let palette = self.palette;
        let model = draft.model();
        let id_editable = draft.model.is_some_and(|index| index >= draft.saved_models);
        body.child(
            self.text(self.tr("模型定义", "Model Definition"), 16.0, palette.text)
                .font_weight(FontWeight::SEMIBOLD),
        )
        .child(self.provider_field(draft, Field::ModelId, id_editable, cx))
        .child(self.provider_field(draft, Field::ModelName, true, cx))
        .child(self.provider_field(draft, Field::ContextWindow, true, cx))
        .child(self.provider_field(draft, Field::MaxTokens, true, cx))
        .child(self.provider_probe_status(draft))
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .child(
                    self.provider_button(
                        "provider-model-reasoning",
                        if model.reasoning {
                            self.tr("推理模型 · 开", "Reasoning · On")
                        } else {
                            self.tr("推理模型 · 关", "Reasoning · Off")
                        },
                    )
                    .on_click(cx.listener(|shell, _, _, cx| {
                        if let Some(draft) = shell.provider_settings.definition_draft() {
                            let model = draft.model_mut();
                            model.reasoning = !model.reasoning;
                            cx.notify();
                        }
                    })),
                )
                .child(
                    self.provider_button("test-provider-model", self.tr("测试模型", "Test Model"))
                        .when(draft.probe.is_some(), |button| button.opacity(0.55))
                        .on_click(cx.listener(|shell, _, window, cx| {
                            shell.run_provider_probe(false, window, cx)
                        })),
                )
                .child(
                    self.provider_button(
                        "provider-remove-model",
                        self.tr("从定义移除模型", "Remove Model"),
                    )
                    .on_click(cx.listener(|shell, _, window, cx| {
                        shell.close_provider_model(true, window, cx)
                    })),
                )
                .child(
                    self.provider_button(
                        "provider-back-to-definition",
                        self.tr("返回供应商", "Back to Provider"),
                    )
                    .on_click(cx.listener(|shell, _, window, cx| {
                        shell.close_provider_model(false, window, cx)
                    })),
                ),
        )
    }

    fn provider_field(
        &self,
        draft: &Draft,
        field: Field,
        editable: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let palette = self.palette;
        let row = div().flex().items_center().gap_2().child(
            self.text(field.label(self.preferences.locale), 13.0, palette.text)
                .w(px(113.0))
                .flex_none(),
        );
        if editable {
            row.child(self.provider_definition_input(field, cx))
        } else {
            row.child(
                self.text(draft.value(field), 13.0, palette.muted)
                    .truncate(),
            )
        }
    }

    pub(super) fn provider_definition_footer(
        &self,
        label: &'static str,
        cx: &mut Context<Self>,
    ) -> Div {
        div()
            .flex()
            .justify_end()
            .gap_2()
            .child(
                self.provider_button("cancel-provider-definition", self.tr("取消", "Cancel"))
                    .on_click(
                        cx.listener(|shell, _, window, cx| shell.cancel_provider_edit(window, cx)),
                    ),
            )
            .child(
                self.provider_button("save-provider-definition", label)
                    .on_click(cx.listener(|shell, _, window, cx| {
                        shell.save_provider_definition(window, cx)
                    })),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use work_core::api::{ProviderCatalog, StoredCredential};

    #[test]
    fn unconfirmed_edit_can_resume_only_against_its_original_definition() {
        let original = ProviderDefinition {
            id: "fixture".into(),
            name: "Original".into(),
            api: ProviderApi::OpenaiResponses,
            base_url: "https://fixture.invalid".into(),
            models: Vec::new(),
        };
        let mut draft = Draft::new(Some(original.clone()));
        draft.value.name = "Edited".into();
        let mut panel = Panel {
            unconfirmed_definition: Some(Box::new(draft)),
            needs_refresh: true,
            catalog: Some(Ok(ProviderCatalog {
                revision: "latest".into(),
                providers: vec![ProviderEntry {
                    id: original.id.clone(),
                    definition: Some(original),
                    configured: true,
                    config_key_present: false,
                    stored_credential: StoredCredential::None,
                    diagnostic: None,
                }],
            })),
            ..Panel::default()
        };
        assert!(!panel.can_resume_definition());
        panel.needs_refresh = false;
        assert!(panel.can_resume_definition());
        let catalog = panel.catalog.as_mut().unwrap().as_mut().unwrap();
        catalog.providers[0].definition.as_mut().unwrap().name = "Other writer".into();
        assert!(!panel.can_resume_definition());
    }
}
