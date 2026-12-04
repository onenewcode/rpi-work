//! Edit the node's projected provider definitions using the workbench text input.

use gpui::{ClipboardItem, Context, Div, FontWeight, Task, Window, div, prelude::*, px};
use work_core::api::{
    ProviderAction, ProviderApi, ProviderDefinition, ProviderEntry, ProviderModel,
};

use super::{Panel, Shell, probe};
use crate::shell::{editor::SearchInput, settings::Locale};

const MAX_MODELS: usize = 128;

pub(super) enum Editor {
    Definition(Box<Draft>),
    Remove(String),
}

pub(super) struct Draft {
    original: Option<ProviderDefinition>,
    value: ProviderDefinition,
    model: Option<usize>,
    saved_models: usize,
    confirm_model_removal: bool,
    removed_model: Option<(usize, ProviderModel, bool)>,
    show_all_models: bool,
    discovered_page: usize,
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
            Self::Id => ("服务商 ID", "Provider ID"),
            Self::Name => ("服务商名称", "Provider Name"),
            Self::Endpoint => ("服务地址 URL", "Base URL"),
            Self::Key => ("新 API Key", "New API Key"),
            Self::ModelId => ("模型 ID", "Model ID"),
            Self::ModelName => ("显示名称", "Display Name"),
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
            confirm_model_removal: false,
            removed_model: None,
            show_all_models: false,
            discovered_page: 0,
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

    fn changed(&self) -> bool {
        !self.key.is_empty()
            || match &self.original {
                Some(original) => original != &self.value,
                None => {
                    !self.value.id.is_empty()
                        || !self.value.name.is_empty()
                        || !self.value.base_url.is_empty()
                        || !self.value.models.is_empty()
                        || self.value.api != ProviderApi::OpenaiCompletions
                }
            }
    }

    fn stage_model_inputs(&mut self, values: [String; 4]) {
        let mut error = None;
        for (field, value) in Field::MODEL.into_iter().zip(values) {
            if let Err(problem) = self.set(field, value) {
                error.get_or_insert(problem);
            }
        }
        self.error = error;
    }

    fn remove_model(&mut self, index: usize) {
        let saved = index < self.saved_models;
        let model = self.value.models.remove(index);
        if saved {
            self.saved_models -= 1;
        }
        self.removed_model = Some((index, model, saved));
    }

    fn undo_model_removal(&mut self) {
        if self.removed_model.is_some() && self.value.models.len() >= MAX_MODELS {
            self.error = Some("每个服务商最多可配置 128 个模型，无法撤销本次移除。");
            return;
        }
        if let Some((index, model, saved)) = self.removed_model.take() {
            self.value.models.insert(index, model);
            if saved {
                self.saved_models += 1;
            }
            self.error = None;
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
            Field::ModelId => {
                if self.model().id != value {
                    self.clear_probe_feedback();
                }
                self.model_mut().id = value;
            }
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
        self.discovered_page = 0;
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
            return Err("服务商 ID 须为 1–96 个字母、数字或 -_.，且不能为 . 或 ..。");
        }
        if !valid_text(&definition.name, 160) {
            return Err("服务商名称最多 160 字节，且不能包含控制字符。");
        }
        if definition.models.len() > MAX_MODELS {
            return Err("每个服务商最多可配置 128 个模型。");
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

fn provider_form_error(error: &'static str, locale: Locale) -> &'static str {
    let english = match error {
        "API 密钥最多 8192 字节，且不能包含空白或控制字符。" => {
            "API keys must be at most 8192 bytes and contain no whitespace or control characters."
        }
        "服务商 ID 须为 1–96 个字母、数字或 -_.，且不能为 . 或 ..。" => {
            "Provider IDs must use 1–96 ASCII letters, digits or -_. and cannot equal a single or double dot."
        }
        "服务商名称最多 160 字节，且不能包含控制字符。" => {
            "Provider names must be at most 160 bytes and contain no control characters."
        }
        "每个服务商最多可配置 128 个模型。" => {
            "A provider can have at most 128 models."
        }
        "每个服务商最多可配置 128 个模型，无法撤销本次移除。" => {
            "This provider already has the maximum of 128 models. This removal cannot be undone."
        }
        "请输入 HTTP(S) 服务地址，地址中不能包含凭据、查询、片段或空白。" => {
            "Enter an HTTP(S) base URL without credentials, a query, a fragment or whitespace."
        }
        "模型 ID 须唯一且无首尾空白，ID 和名称最多 200 字节。" => {
            "Model IDs must be unique with no leading or trailing whitespace. IDs and names must be at most 200 bytes."
        }
        "最大输出 Token 不能超过上下文窗口。" => {
            "Maximum output tokens cannot exceed the context window."
        }
        "Token 数须为 1–100000000 的整数，可留空。" => {
            "Enter a token count from 1 to 100000000, or leave it blank."
        }
        "此 ID 已有服务商配置，请从目录打开对应条目。" => {
            "This provider ID is already configured. Open its existing entry in the catalog."
        }
        "请先填写模型 ID。" => "Enter a model ID first.",
        _ => error,
    };
    locale.text(error, english)
}

fn model_capabilities(model: &ProviderModel, locale: Locale) -> String {
    let mut details = Vec::new();
    if let Some(context) = model.context_window {
        details.push(format!("{} {context}", locale.text("上下文", "Context")));
    }
    if let Some(output) = model.max_tokens {
        details.push(format!(
            "{} {output}",
            locale.text("最大输出", "Max output")
        ));
    }
    if model.reasoning {
        details.push(locale.text("推理", "Reasoning").to_owned());
    }
    details.join(" · ")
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

    pub(super) fn definition_dirty(&self) -> bool {
        let Some(Editor::Definition(draft)) = &self.definition else {
            return false;
        };
        if draft.changed() {
            return true;
        }
        let Some(inputs) = &self.definition_inputs else {
            return false;
        };
        Field::PROVIDER
            .into_iter()
            .chain(
                draft
                    .model
                    .is_some()
                    .then_some(Field::MODEL)
                    .into_iter()
                    .flatten(),
            )
            .any(|field| {
                let buffer = &inputs[field as usize].buffer;
                !buffer.is_committed() || buffer.text != draft.value(field)
            })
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

    pub(super) fn open_provider_model_editor(
        &mut self,
        id: &str,
        model: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.provider_settings.editing() {
            return;
        }
        self.open_provider_definition(Some(id), false, window, cx);
        if self.provider_settings.definition_draft().is_some() {
            self.show_provider_model(
                model.map_or(ModelSelection::Manual, ModelSelection::Existing),
                window,
                cx,
            );
        }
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
        } else if models.len() < MAX_MODELS {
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
        draft.confirm_model_removal = false;
        draft.show_all_models |= index >= 8;
        draft.model = Some(index);
        for field in Field::MODEL {
            let input = &mut inputs[field as usize];
            input.set_value(&draft.value(field));
        }
        self.focus_provider_modal(window, cx);
        cx.notify();
    }

    fn close_provider_model(&mut self, remove: bool, window: &mut Window, cx: &mut Context<Self>) {
        if remove
            && let (Some(Editor::Definition(draft)), Some(inputs)) = (
                &mut self.provider_settings.definition,
                &self.provider_settings.definition_inputs,
            )
            && draft.model.is_some()
        {
            if Field::MODEL
                .into_iter()
                .any(|field| !inputs[field as usize].buffer.is_committed())
            {
                return;
            }
            draft.stage_model_inputs(
                Field::MODEL.map(|field| inputs[field as usize].buffer.text.clone()),
            );
        }
        if remove
            && let Some(draft) = self.provider_settings.definition_draft()
            && !draft.confirm_model_removal
        {
            draft.confirm_model_removal = true;
            self.focus_provider_modal(window, cx);
            cx.notify();
            return;
        }
        if (remove || self.commit_provider_fields())
            && let Some(draft) = self.provider_settings.definition_draft()
            && let Some(index) = draft.model.take()
        {
            if remove {
                draft.remove_model(index);
            }
            draft.confirm_model_removal = false;
            draft.error = None;
            draft.clear_probe_feedback();
            self.focus_provider_modal(window, cx);
        }
        cx.notify();
    }

    fn save_provider_definition(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(
            self.provider_settings.definition.as_ref(),
            Some(Editor::Definition(draft)) if draft.model.is_some()
        ) {
            self.close_provider_model(false, window, cx);
            return;
        }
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
            .then_some("此 ID 已有服务商配置，请从目录打开对应条目。")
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
                .unwrap_or_else(|_| Err("服务商请求未完成。".into()));
            let _ = this.update(cx, |shell, cx| {
                let Some(draft) = shell.provider_settings.definition_draft() else {
                    return;
                };
                draft.probe = None;
                draft.probe_status = Some(match result {
                    Ok(probe::Output::Models(models)) => {
                        draft.discovered = models;
                        draft.discovered_page = 0;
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
                self.text(
                    format!("{} · {}", self.tr("模型", "Models"), index),
                    14.0,
                    self.palette.text,
                )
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
                    .when(index < MAX_MODELS, |row| {
                        row.child(
                            self.provider_button(
                                "provider-add-model",
                                self.tr("添加模型", "Add Model"),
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
                        self.tr("本次表单的模型调用测试成功，尚未保存配置。", "Model call passed with this form’s values. Configuration is not saved yet.").to_owned(),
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
                            "已获取模型列表；这不代表模型调用测试通过。选择模型后可单独测试。",
                            "Models fetched. Select a model and test it to verify model calls.",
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
            .flex()
            .flex_col()
            .gap_1()
            .border_1()
            .border_color(palette.line)
            .rounded(px(8.0))
            .p_1()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .p_1()
                    .child(self.text(
                        format!(
                            "{} · {} / {}",
                            self.tr("服务返回的模型", "Discovered models"),
                            draft.discovered_page + 1,
                            draft.discovered.len().div_ceil(12)
                        ),
                        12.0,
                        palette.muted,
                    ))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .when(draft.discovered_page > 0, |actions| {
                                actions.child(
                                    self.provider_button(
                                        "previous-discovered-provider-models",
                                        self.tr("上一页", "Previous"),
                                    )
                                    .on_click(cx.listener(
                                        |shell, _, _, cx| {
                                            if let Some(draft) =
                                                shell.provider_settings.definition_draft()
                                            {
                                                draft.discovered_page =
                                                    draft.discovered_page.saturating_sub(1);
                                                cx.notify();
                                            }
                                        },
                                    )),
                                )
                            })
                            .when(
                                (draft.discovered_page + 1) * 12 < draft.discovered.len(),
                                |actions| {
                                    actions.child(
                                        self.provider_button(
                                            "next-discovered-provider-models",
                                            self.tr("下一页", "Next"),
                                        )
                                        .on_click(
                                            cx.listener(|shell, _, _, cx| {
                                                if let Some(draft) =
                                                    shell.provider_settings.definition_draft()
                                                {
                                                    if (draft.discovered_page + 1) * 12
                                                        < draft.discovered.len()
                                                    {
                                                        draft.discovered_page += 1;
                                                    }
                                                    cx.notify();
                                                }
                                            }),
                                        ),
                                    )
                                },
                            ),
                    ),
            )
            .children(
                draft
                    .discovered
                    .iter()
                    .enumerate()
                    .skip(draft.discovered_page * 12)
                    .take(12)
                    .map(|(index, id)| {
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
                            .when(
                                selected || draft.value.models.len() < MAX_MODELS,
                                |button| {
                                    button.on_click(cx.listener(move |shell, _, window, cx| {
                                        shell.show_provider_model(
                                            ModelSelection::Discovered(index),
                                            window,
                                            cx,
                                        )
                                    }))
                                },
                            )
                    }),
            )
    }

    pub(super) fn provider_definition_submit_label(&self, editor: &Editor) -> Option<&'static str> {
        match editor {
            Editor::Remove(_) => Some(self.tr("确认移除服务商", "Remove Provider")),
            Editor::Definition(draft) if draft.model.is_none() => {
                Some(self.tr("应用更改", "Apply Changes"))
            }
            Editor::Definition(_) => Some(self.tr("完成模型编辑", "Done Editing Model")),
        }
    }

    pub(super) fn provider_definition_actions(
        &self,
        entry: &ProviderEntry,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::Stateful<Div>> {
        [
            (
                false,
                self.tr("编辑服务商", "Edit Provider"),
                entry.definition.is_some(),
            ),
            (
                true,
                self.tr("移除服务商", "Remove Provider"),
                entry.configured,
            ),
        ]
        .into_iter()
        .filter(|(_, _, visible)| *visible)
        .map(|(remove, label, _)| {
            let id = entry.id.clone();
            self.provider_button(
                gpui::SharedString::from(format!("provider-definition-{remove}-{id}")),
                if remove { "" } else { label },
            )
            .when(remove, |button| {
                button.border_color(self.palette.danger).child(self.text(
                    label,
                    12.0,
                    self.palette.danger,
                ))
            })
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
                let entry = self
                    .provider_settings
                    .catalog
                    .as_ref()
                    .and_then(|catalog| catalog.as_ref().ok())
                    .and_then(|catalog| catalog.providers.iter().find(|entry| entry.id == *id));
                let name = entry
                    .and_then(|entry| entry.definition.as_ref())
                    .map(|definition| definition.name.trim())
                    .filter(|name| !name.is_empty())
                    .unwrap_or(id);
                let current = self
                    .composer_config
                    .observed
                    .as_ref()
                    .is_some_and(|observed| {
                        observed.runtime.provider.as_deref() == Some(id.as_str())
                    });
                return body
                    .child(self.text(self.tr("移除服务商", "Remove Provider"), 16.0, palette.text)
                        .font_weight(FontWeight::SEMIBOLD))
                    .child(self.text(format!("{name} · {id}"), 14.0, palette.text).min_w_0())
                    .child(self.text(
                        self.tr(
                            "将从节点配置中删除此服务商的自定义连接、所有自定义模型及配置中的 API Key。此操作无法在界面中撤销。",
                            "This deletes the provider’s custom connection, all custom models and the API key in its configuration. This cannot be undone here.",
                        ),
                        13.0,
                        palette.muted,
                    ))
                    .child(self.text(
                        self.tr(
                            "单独保存的授权凭据、环境变量和内置服务商不会删除；删除自定义覆盖配置后，内置模型仍可能可用。",
                            "Separately saved authorization, environment variables and built-in providers remain. Built-in models may still be available after this custom override is removed.",
                        ),
                        13.0,
                        palette.muted,
                    ))
                    .when(current, |form| {
                        form.child(self.text(
                            self.tr(
                                "此服务商正在被本会话使用。确认移除不会立即切换会话；重载节点空闲会话宿主后，自定义模型调用可能失败。请先取消并切换到其他可用服务商，或确认移除并暂停相关调用。",
                                "This session uses this provider. Removal does not switch the session immediately; custom model calls may fail after idle node session hosts reload. Cancel and switch to another available provider, or confirm removal and pause affected calls.",
                            ),
                            13.0,
                            palette.danger,
                        ))
                    });
            }
        };
        let body = body
            .when_some(draft.error, |form, error| {
                form.child(self.text(provider_form_error(error, self.preferences.locale), 13.0, palette.danger))
            })
            .child(self.text(
                if self.provider_settings.definition_dirty() {
                    self.tr("有未应用的更改 · 取消将丢弃本次编辑", "Unapplied changes · Cancel discards this edit")
                } else {
                    self.tr("在此编辑连接与模型，点击“应用更改”后保存到节点。", "Edit the connection and models here, then apply changes to save them to the node.")
                },
                12.0,
                palette.muted,
            ));
        if draft.model.is_some() {
            self.provider_model_form(body, draft, cx)
        } else {
            let label = if draft.original.is_some() {
                self.tr("编辑服务商", "Edit Provider")
            } else {
                self.tr("添加服务商", "Add Provider")
            };
            body.child(
                self.text(label, 16.0, palette.text)
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .child(self.text(
                self.tr("连接信息", "Connection"), 14.0, palette.text,
            ).font_weight(FontWeight::SEMIBOLD))
            .child(self.provider_field(draft, Field::Id, draft.original.is_none(), cx))
            .child(self.provider_field(draft, Field::Name, true, cx))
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
            .child(self.provider_field(draft, Field::Endpoint, true, cx))
            .child(self.provider_field(draft, Field::Key, true, cx))
            .child(self.text(
                self.tr(
                    "输入新 API Key 才会替换此服务商配置中的密钥；留空保持不变。已保存的密钥不会回显。单独保存的授权凭据不受此字段影响。",
                    "Enter a new API key to replace the key in this provider’s configuration; leave it blank to keep it. Saved keys are never shown. Separately saved authorization is unaffected.",
                ),
                12.0,
                palette.muted,
            ))
            .child(self.text(
                self.tr(
                    "获取模型和测试仅使用本表单的地址、协议与新 API Key，不读取节点已保存的密钥或环境变量；留空时不发送密钥。测试会发起一次实际模型请求，可能产生费用。",
                    "Fetch and test use only this form’s URL, protocol and new API key. Saved node keys and environment variables are not read; a blank key sends no key. Testing makes a real model request and may incur a charge.",
                ),
                12.0,
                palette.muted,
            ))
            .child(self.provider_model_actions(draft, cx))
            .child(self.provider_probe_status(draft))
            .when(!draft.discovered.is_empty(), |form| {
                form.child(self.discovered_models(draft, cx))
            })
            .when(draft.value.models.is_empty(), |form| {
                form.child(self.text(
                    self.tr("尚未添加自定义模型。请添加模型 ID，或先获取模型列表。", "No custom models yet. Add a model ID or fetch the model list."),
                    13.0,
                    palette.muted,
                ))
            })
            .when_some(draft.removed_model.as_ref(), |form, (_, model, _)| {
                form.child(
                    div().flex().flex_wrap().items_center().gap_2()
                        .child(self.text(
                            format!("{} {}", self.tr("待移除：", "Removal pending:"), model.id),
                            12.0, palette.muted,
                        ).min_w_0())
                        .child(self.provider_button("undo-provider-model-removal", self.tr("撤销移除", "Undo Removal"))
                            .on_click(cx.listener(|shell, _, _, cx| {
                                if let Some(draft) = shell.provider_settings.definition_draft() {
                                    draft.undo_model_removal();
                                    cx.notify();
                                }
                            }))),
                )
            })
            .children(draft.value.models.iter().enumerate()
                .take(if draft.show_all_models { usize::MAX } else { 8 })
                .map(|(index, model)| {
                    self.provider_edit_model_row(index, model, cx)
                }))
            .when(draft.value.models.len() > 8, |form| {
                form.child(
                    self.provider_button(
                        "expand-provider-editor-models",
                        if draft.show_all_models { self.tr("收起模型列表", "Show Fewer Models") } else { self.tr("显示全部模型", "Show All Models") },
                    ).on_click(cx.listener(|shell, _, _, cx| {
                        if let Some(draft) = shell.provider_settings.definition_draft() {
                            draft.show_all_models = !draft.show_all_models;
                            cx.notify();
                        }
                    })),
                )
            })
            .child(self.text(
                self.tr("应用只保存此服务商配置，不会切换当前会话模型。保存后需重载节点空闲会话宿主才能更新运行中的配置。", "Apply saves only this provider’s configuration and does not switch the current session model. Reload idle node session hosts after saving to update runtime configuration."),
                12.0,
                palette.muted,
            ))
        }
    }

    fn provider_edit_model_row(
        &self,
        index: usize,
        model: &ProviderModel,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let palette = self.palette;
        let capabilities = model_capabilities(model, self.preferences.locale);
        let id = if model.id.is_empty() {
            self.tr("未填写模型 ID", "Model ID is empty").to_owned()
        } else {
            model.id.clone()
        };
        self.navigation_tooltip(
            self.button(("provider-model", index), "")
                .w_full()
                .min_w_0()
                .h_auto()
                .min_h(px(52.0))
                .py_2()
                .justify_between()
                .gap_2()
                .border_1()
                .border_color(palette.line)
                .tab_index(0)
                .focus(|button| button.border_color(palette.strong_line))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            self.text(id.clone(), 13.0, palette.text)
                                .font_family(crate::shell::rich_text::CODE_FONT)
                                .min_w_0()
                                .truncate(),
                        )
                        .when(!model.name.trim().is_empty(), |row| {
                            row.child(
                                self.text(model.name.clone(), 12.0, palette.muted)
                                    .truncate(),
                            )
                        })
                        .when(!capabilities.is_empty(), |row| {
                            row.child(self.text(capabilities, 11.0, palette.muted).min_w_0())
                        }),
                )
                .child(
                    self.text(self.tr("编辑", "Edit"), 12.0, palette.muted)
                        .flex_none(),
                )
                .on_click(cx.listener(move |shell, _, window, cx| {
                    shell.show_provider_model(ModelSelection::Existing(index), window, cx)
                })),
            id,
        )
    }

    fn provider_model_form(&self, body: Div, draft: &Draft, cx: &mut Context<Self>) -> Div {
        let palette = self.palette;
        let model = draft.model();
        let id_editable = draft.model.is_some_and(|index| index >= draft.saved_models);
        body.child(
            self.text(self.tr("编辑模型", "Edit Model"), 16.0, palette.text)
                .font_weight(FontWeight::SEMIBOLD),
        )
        .child(self.text(
            format!("{} · {}", self.tr("所属服务商", "Provider"), draft.value.id),
            12.0,
            palette.muted,
        ).min_w_0())
        .child(self.provider_field(draft, Field::ModelId, id_editable, cx))
        .when(!id_editable, |form| {
            form.child(self.text(
                self.tr("已保存的 Model ID 不可修改；如需更换，请添加新模型。", "A saved Model ID cannot be changed. Add a new model to use another ID."),
                12.0,
                palette.muted,
            ))
        })
        .child(self.provider_field(draft, Field::ModelName, true, cx))
        .child(self.provider_field(draft, Field::ContextWindow, true, cx))
        .child(self.provider_field(draft, Field::MaxTokens, true, cx))
        .child(self.text(
            self.tr("能力参数来自此配置，请按服务商文档填写；未知时可留空。", "These capabilities come from this configuration. Use values from the provider’s documentation, or leave unknown values blank."),
            12.0,
            palette.muted,
        ))
        .child(self.text(
            self.tr("测试只使用本表单的连接信息与本次输入的新 API Key，不读取节点已保存的密钥；测试会发起实际请求，可能产生费用。", "Testing uses only this form’s connection and the new API key entered for this edit. Saved node keys are not read. It makes a real request and may incur a charge."),
            12.0,
            palette.muted,
        ))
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
                            self.tr("推理能力 · 开", "Reasoning · On")
                        } else {
                            self.tr("推理能力 · 关", "Reasoning · Off")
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
                .when(!draft.confirm_model_removal, |actions| {
                    actions.child(
                        self.provider_button("provider-remove-model", "")
                            .border_color(palette.danger)
                            .child(self.text(self.tr("移除模型", "Remove Model"), 12.0, palette.danger))
                            .on_click(cx.listener(|shell, _, window, cx| {
                                shell.close_provider_model(true, window, cx)
                            })),
                    )
                }),
        )
        .when(draft.confirm_model_removal, |form| {
            form.child(
                div().flex().flex_col().gap_2().p_3()
                    .border_1().border_color(palette.danger).rounded(px(8.0))
                    .child(self.text(
                        format!("{} {}", self.tr("移除模型：", "Remove model:"), model.id),
                        13.0,
                        palette.text,
                    ).min_w_0())
                    .when(draft.error.is_some(), |confirmation| {
                        confirmation.child(self.text(
                            self.tr("有字段未通过校验。移除并撤销时保留有效输入，无效字段恢复为之前的值。", "Some fields are invalid. Removing and undoing will preserve valid edits and restore the previous values for invalid fields."),
                            12.0,
                            palette.danger,
                        ))
                    })
                    .child(self.text(
                        self.tr("移除只修改本次草稿，应用更改后才会写入节点。返回服务商后可撤销本次移除；取消整个编辑也会保留已保存的模型。", "Removal changes only this draft until you apply it. You can undo it on the provider form, or cancel this edit to keep the saved model."),
                        12.0,
                        palette.muted,
                    ))
                    .child(
                        div().flex().flex_wrap().justify_end().gap_2()
                            .child(self.provider_button("keep-provider-model", self.tr("继续编辑", "Keep Editing"))
                                .on_click(cx.listener(|shell, _, _, cx| {
                                    if let Some(draft) = shell.provider_settings.definition_draft() {
                                        draft.confirm_model_removal = false;
                                        cx.notify();
                                    }
                                })))
                            .child(self.provider_button("confirm-provider-model-removal", "")
                                .border_color(palette.danger)
                                .child(self.text(self.tr("确认移除模型", "Remove Model"), 12.0, palette.danger))
                                .on_click(cx.listener(|shell, _, window, cx| {
                                    shell.close_provider_model(true, window, cx)
                                }))),
                    ),
            )
        })
        .child(self.text(
            self.tr("完成模型编辑后返回服务商，再点击“应用更改”保存。当前会话模型保持不变。", "Finish editing to return to the provider, then apply changes to save. The current session model stays the same."),
            12.0,
            palette.muted,
        ))
    }

    fn provider_field(
        &self,
        draft: &Draft,
        field: Field,
        editable: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let palette = self.palette;
        let row = div().min_w_0().flex().flex_col().gap_1().child(self.text(
            field.label(self.preferences.locale),
            13.0,
            palette.text,
        ));
        if editable {
            row.child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .child(self.provider_definition_input(field, cx)),
            )
        } else {
            let value = draft.value(field);
            let copied = value.clone();
            row.child(
                div()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        self.text(value.clone(), 13.0, palette.muted)
                            .flex_1()
                            .min_w_0()
                            .truncate(),
                    )
                    .child(
                        self.navigation_tooltip(
                            self.provider_button(
                                ("copy-provider-definition-field", field as usize),
                                self.tr("复制", "Copy"),
                            )
                            .on_click(cx.listener(
                                move |_, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        copied.clone(),
                                    ));
                                },
                            )),
                            value,
                        ),
                    ),
            )
        }
    }

    pub(super) fn provider_definition_footer(
        &self,
        label: &'static str,
        cx: &mut Context<Self>,
    ) -> Div {
        let removing = matches!(self.provider_settings.definition, Some(Editor::Remove(_)));
        div()
            .flex()
            .flex_wrap()
            .justify_end()
            .gap_2()
            .child(
                self.provider_button("cancel-provider-definition", self.tr("取消", "Cancel"))
                    .on_click(
                        cx.listener(|shell, _, window, cx| shell.cancel_provider_edit(window, cx)),
                    ),
            )
            .child(
                self.provider_button("save-provider-definition", "")
                    .when(removing, |button| button.border_color(self.palette.danger))
                    .when(!removing, |button| {
                        button
                            .bg(self.palette.subtle)
                            .border_color(self.palette.strong_line)
                    })
                    .child(self.text(
                        label,
                        12.0,
                        if removing {
                            self.palette.danger
                        } else {
                            self.palette.text
                        },
                    ))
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

    fn definition_with_models() -> ProviderDefinition {
        ProviderDefinition {
            id: "fixture".into(),
            name: "Fixture".into(),
            api: ProviderApi::OpenaiResponses,
            base_url: "https://fixture.invalid/v1".into(),
            models: ["first", "second"]
                .map(|id| ProviderModel {
                    id: id.into(),
                    name: id.into(),
                    reasoning: false,
                    context_window: Some(8192),
                    max_tokens: Some(1024),
                })
                .to_vec(),
        }
    }

    #[test]
    fn removing_and_undoing_a_saved_model_restores_order_and_identity() {
        let original = definition_with_models();
        let mut draft = Draft::new(Some(original.clone()));
        draft.remove_model(0);
        assert_eq!(draft.saved_models, 1);
        assert_eq!(draft.value.models[0].id, "second");
        assert!(draft.changed());

        draft.undo_model_removal();
        assert_eq!(draft.saved_models, 2);
        assert_eq!(draft.value, original);
        assert!(!draft.changed());
        assert!(draft.removed_model.is_none());
    }

    #[test]
    fn removal_undo_preserves_latest_valid_model_input() {
        let mut draft = Draft::new(Some(definition_with_models()));
        draft.model = Some(0);
        draft.stage_model_inputs([
            "first".into(),
            "Latest display name".into(),
            "16384".into(),
            "2048".into(),
        ]);
        draft.remove_model(0);
        draft.model = None;
        draft.undo_model_removal();
        let model = &draft.value.models[0];
        assert_eq!(model.name, "Latest display name");
        assert_eq!(model.context_window, Some(16384));
        assert_eq!(model.max_tokens, Some(2048));
        assert_eq!(draft.saved_models, 2);
    }

    #[test]
    fn invalid_new_model_can_be_removed_without_losing_other_valid_fields() {
        let mut draft = Draft::new(None);
        draft
            .value
            .models
            .push(definition_with_models().models.remove(0));
        draft.model = Some(0);
        draft.stage_model_inputs([
            "".into(),
            "New name".into(),
            "invalid".into(),
            "2048".into(),
        ]);
        assert!(draft.error.is_some());
        draft.remove_model(0);
        assert!(draft.value.models.is_empty());
        draft.model = None;
        draft.undo_model_removal();
        assert!(draft.value.models[0].id.is_empty());
        assert_eq!(draft.value.models[0].name, "New name");
        assert_eq!(draft.value.models[0].context_window, Some(8192));
        assert_eq!(draft.value.models[0].max_tokens, Some(2048));
        assert_eq!(draft.saved_models, 0);
    }

    #[test]
    fn undoing_a_new_model_removal_keeps_saved_ids_read_only() {
        let mut draft = Draft::new(Some(definition_with_models()));
        let mut added = draft.value.models[0].clone();
        added.id = "new".into();
        draft.value.models.push(added.clone());
        draft.remove_model(2);
        assert_eq!(draft.saved_models, 2);
        draft.undo_model_removal();
        assert_eq!(draft.saved_models, 2);
        assert_eq!(draft.value.models[2], added);
        assert!(draft.changed());
    }

    #[test]
    fn undoing_removal_at_the_model_limit_preserves_the_draft_and_undo_record() {
        let mut original = definition_with_models();
        let template = original.models[0].clone();
        original.models = (0..MAX_MODELS)
            .map(|index| ProviderModel {
                id: format!("model-{index}"),
                ..template.clone()
            })
            .collect();
        let mut draft = Draft::new(Some(original));
        draft.remove_model(0);
        draft.value.models.push(ProviderModel {
            id: "replacement".into(),
            ..template
        });
        let before_undo = draft.value.clone();

        draft.undo_model_removal();

        assert_eq!(draft.value, before_undo);
        assert_eq!(draft.saved_models, MAX_MODELS - 1);
        assert_eq!(draft.removed_model.as_ref().unwrap().1.id, "model-0");
        assert!(draft.error.is_some());
        assert!(draft.validate().is_ok());
    }

    #[test]
    fn validation_enforces_the_nodes_model_limit() {
        let mut definition = definition_with_models();
        let template = definition.models[0].clone();
        definition.models = (0..MAX_MODELS)
            .map(|index| ProviderModel {
                id: format!("model-{index}"),
                ..template.clone()
            })
            .collect();
        let mut draft = Draft::new(Some(definition));
        assert!(draft.validate().is_ok());

        draft.value.models.push(ProviderModel {
            id: "overflow".into(),
            ..template
        });
        assert!(draft.validate().is_err());
    }

    #[test]
    fn untouched_key_is_blank_and_submission_recovery_clears_new_key() {
        let mut draft = Draft::new(Some(definition_with_models()));
        assert!(draft.key.is_empty());
        assert!(!draft.changed());
        draft.set(Field::Key, "fixture-new-key".into()).unwrap();
        assert!(draft.changed());
        draft.clear_submission();
        assert!(draft.key.is_empty());
        assert!(!draft.changed());
    }

    #[test]
    fn changing_model_id_discards_previous_probe_success() {
        let mut draft = Draft::new(Some(definition_with_models()));
        draft.model = Some(0);
        draft.probe_status = Some(Ok(ProbeStatus::ModelPassed));
        draft.set(Field::ModelId, "different".into()).unwrap();
        assert!(draft.probe_status.is_none());
    }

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
