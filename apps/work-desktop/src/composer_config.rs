//! Observed model and thinking choices, including initialization from a new draft.

use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    rc::Rc,
};

use gpui::{
    Bounds, Context, Corner, Div, FontWeight, MouseButton, Pixels, Task, anchored, deferred, div,
    prelude::*, px, relative,
};
use work_client::{ClientError, RuntimeState, SessionConfiguration, WorkspaceClient};
use work_core::api::realtime::OperationRef;
use work_viewmodel::config_requests::{CatalogAccess, ConfigField, bounded};
use work_viewmodel::session_controls::SessionControls;
use work_viewmodel::session_receipts::interpret_receipt;

use super::{SessionCreation, Shell, rejected};
use crate::icons::icon;

#[derive(Clone, Eq, Hash, PartialEq)]
pub(crate) enum Choice {
    Model { id: String, provider: String },
    Thinking(String),
}

impl Choice {
    fn field(&self) -> ConfigField {
        match self {
            Self::Model { .. } => ConfigField::Model,
            Self::Thinking(_) => ConfigField::Thinking,
        }
    }

    pub(super) fn matches(&self, state: &RuntimeState) -> bool {
        match self {
            Self::Model { id, provider } => {
                state.model_id.as_ref() == Some(id) && state.provider.as_ref() == Some(provider)
            }
            Self::Thinking(level) => state.thinking_level.as_ref() == Some(level),
        }
    }
}

#[derive(Clone)]
pub(crate) struct Observed {
    pub schema: SessionConfiguration,
    pub runtime: RuntimeState,
}

pub(crate) async fn observe(client: &WorkspaceClient, id: &str) -> Result<Observed, ClientError> {
    bounded("读取会话配置", async {
        let schema = client.session_configuration(id).await?;
        let runtime = client.runtime_state(id).await?;
        Ok(Observed { schema, runtime })
    })
    .await
}

pub(super) type Choices = Vec<(Choice, String)>;
pub(crate) type CatalogResult = Result<Choices, ClientError>;

pub(crate) async fn choices(
    client: &WorkspaceClient,
    id: &str,
    field: ConfigField,
) -> CatalogResult {
    let mut seen = HashSet::new();
    match field {
        ConfigField::Model => Ok(bounded("读取模型目录", client.models(id))
            .await?
            .into_iter()
            .filter(|item| !item.id.trim().is_empty() && !item.provider.trim().is_empty())
            .filter_map(|item| {
                let name = if item.name.trim().is_empty() {
                    item.id.clone()
                } else {
                    item.name
                };
                let choice = Choice::Model {
                    id: item.id,
                    provider: item.provider,
                };
                seen.insert(choice.clone()).then_some((choice, name))
            })
            .collect()),
        ConfigField::Thinking => Ok(bounded("读取思考等级", client.thinking_levels(id))
            .await?
            .into_iter()
            .filter(|level| !level.trim().is_empty())
            .filter_map(|level| {
                let label = level.clone();
                let choice = Choice::Thinking(level);
                seen.insert(choice.clone()).then_some((choice, label))
            })
            .collect()),
    }
}

#[derive(Clone)]
pub(crate) enum Evidence {
    Acknowledged,
    Receipt(OperationRef),
    Unknown,
}

pub(crate) enum ResultState {
    Verified,
    Rejected(String),
    Uncertain(Evidence, String),
}

pub(crate) async fn update(
    client: &WorkspaceClient,
    id: &str,
    choice: &Choice,
    evidence: Option<Evidence>,
) -> ResultState {
    if let Some(evidence) = evidence {
        match evidence {
            Evidence::Receipt(operation) => {
                let command = match choice.field() {
                    ConfigField::Model => "set_model",
                    ConfigField::Thinking => "set_thinking_level",
                };
                let receipt = bounded("核对配置回执", client.operation_status(&operation))
                    .await
                    .map(|status| interpret_receipt(status, Some(command), false));
                match receipt {
                    Ok(Some(Ok(()))) => (),
                    Ok(Some(Err(error))) => return ResultState::Rejected(error),
                    Ok(None) => {
                        return ResultState::Uncertain(
                            Evidence::Receipt(operation),
                            "节点尚未确认配置写入结果。".into(),
                        );
                    }
                    Err(error) => {
                        return ResultState::Uncertain(
                            Evidence::Receipt(operation),
                            error.to_string(),
                        );
                    }
                }
            }
            Evidence::Acknowledged => (),
            Evidence::Unknown => {
                return ResultState::Uncertain(
                    evidence,
                    "配置结果未知，节点未返回可核对的回执。".into(),
                );
            }
        }
    } else {
        let result = match choice {
            Choice::Model {
                id: model,
                provider,
            } => {
                bounded(
                    "配置模型",
                    client.set_model_with_provider(id, model, provider),
                )
                .await
            }
            Choice::Thinking(level) => {
                bounded(
                    "保存思考等级",
                    client.command_data(
                        id,
                        "set_thinking_level",
                        serde_json::json!({"level": level, "rememberDefault": true}),
                    ),
                )
                .await
            }
        };
        match result {
            Ok(_) => (),
            Err(ClientError::OperationOutcomeUnknown { operation }) => {
                return ResultState::Uncertain(
                    Evidence::Receipt(operation),
                    "配置结果未知，可核对节点回执。".into(),
                );
            }
            Err(error) if rejected(&error) => return ResultState::Rejected(error.to_string()),
            Err(error) => return ResultState::Uncertain(Evidence::Unknown, error.to_string()),
        }
    }
    match bounded("核对当前会话配置", client.runtime_state(id)).await {
        Ok(runtime) if choice.matches(&runtime) => ResultState::Verified,
        Ok(_) => ResultState::Uncertain(
            Evidence::Acknowledged,
            "节点已受理，当前配置值有待确认。".into(),
        ),
        Err(error) => ResultState::Uncertain(
            Evidence::Acknowledged,
            format!("节点已受理，读取当前配置失败：{error}"),
        ),
    }
}

#[derive(Default)]
pub(crate) struct Panel {
    pub observed: Option<Observed>,
    last_observed: Option<Observed>,
    cached_choices: [Option<Choices>; 2],
    pub(super) open_after_bind: Option<ConfigField>,
    observation: Option<Task<()>>,
    observation_revision: u64,
    menu: Option<Menu>,
    catalog: Option<Task<()>>,
    updates: HashMap<usize, Update>,
}

struct Menu {
    field: ConfigField,
    choices: Option<Result<Choices, String>>,
    dragging_level: Option<usize>,
}

#[derive(Default)]
struct Update {
    task: Option<Task<()>>,
    recovery: Option<(Choice, Evidence)>,
    pending_choices: [Option<Choice>; 2],
    notice: Option<String>,
}

fn field_index(field: ConfigField) -> usize {
    match field {
        ConfigField::Model => 0,
        ConfigField::Thinking => 1,
    }
}

fn field_supported(field: ConfigField, observed: &Observed) -> bool {
    let access = CatalogAccess::for_configuration(&observed.schema);
    field.reported_by(&observed.runtime)
        && match field {
            ConfigField::Model => access.models_read && access.models_write,
            ConfigField::Thinking => access.thinking_read && access.thinking_write,
        }
}

impl Panel {
    pub(super) fn reset_session(&mut self) {
        self.reset_observation();
        self.last_observed = None;
        self.cached_choices = Default::default();
    }

    pub(super) fn displayed_observation(&self) -> Option<&Observed> {
        self.observed.as_ref().or(self.last_observed.as_ref())
    }

    pub(super) fn pending_choice(
        &self,
        session: Option<usize>,
        field: ConfigField,
    ) -> Option<&Choice> {
        self.updates.get(&session?)?.pending_choices[field_index(field)].as_ref()
    }

    pub(super) fn has_pending_choices(&self, session: Option<usize>) -> bool {
        session
            .and_then(|index| self.updates.get(&index))
            .is_some_and(|update| update.pending_choices.iter().any(Option::is_some))
    }

    pub fn reset_observation(&mut self) {
        self.catalog = None;
        self.menu = None;
        self.observed = None;
        self.observation = None;
        self.observation_revision += 1;
    }

    pub(super) fn observation_revision(&self) -> u64 {
        self.observation_revision
    }

    pub(super) fn observing(&self) -> bool {
        self.observation.is_some()
    }

    pub fn menu_open(&self) -> bool {
        self.menu.is_some()
    }

    pub fn close_menu(&mut self) -> bool {
        self.catalog = None;
        let waiting = self.open_after_bind.take().is_some();
        self.menu.take().is_some() || waiting
    }

    pub fn pending(
        &self,
        index: usize,
        requests: &mut work_viewmodel::session_controls::PendingRequests,
    ) {
        if let Some(update) = self.updates.get(&index) {
            requests.configuring |= update.task.is_some();
            requests.uncertain |= update.recovery.is_some();
        }
    }
}

impl Shell {
    pub(super) fn can_choose_config(&self, field: ConfigField) -> bool {
        let Some(index) = self.session else {
            return false;
        };
        let panel = &self.composer_config;
        panel
            .displayed_observation()
            .is_some_and(|observed| field_supported(field, observed))
            && !panel
                .updates
                .get(&index)
                .is_some_and(|update| update.task.is_some() || update.recovery.is_some())
            && (self.config_observation_target().is_some()
                || panel.cached_choices[field_index(field)]
                    .as_ref()
                    .is_some_and(|choices| !choices.is_empty()))
    }

    pub(super) fn apply_pending_config(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.session else { return };
        if !self.composer_config.has_pending_choices(Some(index)) {
            return;
        }
        let controls = self.session_controls();
        let Some(observed) = &self.composer_config.observed else {
            return;
        };
        if !controls.online || controls.busy {
            return;
        }
        let update = self
            .composer_config
            .updates
            .get_mut(&index)
            .expect("pending choices exist");
        let Some(slot) = update
            .pending_choices
            .iter_mut()
            .find(|slot| slot.is_some())
        else {
            return;
        };
        let choice = slot.as_ref().expect("pending slot");
        if !field_supported(choice.field(), observed) {
            update.pending_choices = Default::default();
            update.notice = Some("本会话不再支持所选配置，已保留草稿和排队消息。".into());
            self.queue.pause_deferred(index);
            cx.notify();
            return;
        }
        if !enabled(choice.field(), &controls) {
            return;
        }
        let choice = slot.take().expect("pending slot");
        if matches!(choice, Choice::Model { .. }) && choice.matches(&observed.runtime) {
            self.apply_pending_config(cx);
            return;
        }
        self.submit_config(choice, None, cx);
    }

    pub(super) fn cached_config_choices(&self, field: ConfigField) -> Option<&Choices> {
        self.composer_config.cached_choices[field_index(field)].as_ref()
    }

    pub(super) fn remember_config_choices(&mut self, field: ConfigField, choices: &Choices) {
        self.composer_config.cached_choices[field_index(field)] = Some(choices.clone());
    }

    pub(super) fn config_observation_target(&self) -> Option<(&crate::data::Node, &str)> {
        if self.local_node_unavailable() {
            return None;
        }
        let (node, frame) = self.node.as_ref().zip(self.frame.as_ref())?;
        let index = self.session?;
        let writing = self
            .composer_config
            .updates
            .get(&index)
            .is_some_and(|update| update.task.is_some());
        (frame.access.is_some()
            && frame.projection.connection == work_core::ConnectionState::Online
            && !writing)
            .then_some((node, frame.session_id.as_str()))
    }

    pub(super) fn can_refresh_config(&self) -> bool {
        !self.composer_config.observing() && self.config_observation_target().is_some()
    }

    pub(super) fn observe_config(&mut self, cx: &mut Context<Self>) {
        self.composer_config.reset_observation();
        let Some((node, id)) = self.config_observation_target() else {
            return;
        };
        let work = node.observe_config(id.to_owned());
        self.composer_config.observation = Some(cx.spawn(async move |this, cx| {
            let observed = work.await.ok().and_then(Result::ok);
            let _ = this.update(cx, |shell, cx| {
                shell.composer_config.observation = None;
                if let Some(observed) = observed.as_ref() {
                    shell.composer_config.last_observed = Some(observed.clone());
                }
                shell.composer_config.observed = observed;
                if let Some(field) = shell.composer_config.open_after_bind.take()
                    && shell.navigation_keyboard_enabled()
                {
                    if enabled(field, &shell.session_controls()) {
                        shell.toggle_config(field, cx);
                    } else if let Some(index) = shell.session {
                        shell
                            .composer_config
                            .updates
                            .entry(index)
                            .or_default()
                            .notice = Some(
                            match field {
                                ConfigField::Model => "当前会话暂时无法选择模型。",
                                ConfigField::Thinking => "当前会话暂时无法选择思考等级。",
                            }
                            .into(),
                        );
                    }
                }
                shell.send_deferred_prompt(cx);
                cx.notify();
            });
        }));
    }

    fn toggle_config(&mut self, field: ConfigField, cx: &mut Context<Self>) {
        if self.can_start_welcome_session() {
            self.create_session(SessionCreation::Configure(field), cx);
            return;
        }
        if self
            .composer_config
            .menu
            .as_ref()
            .is_some_and(|menu| menu.field == field)
        {
            self.composer_config.close_menu();
            cx.notify();
            return;
        }
        if !self.can_choose_config(field) {
            return;
        }
        let work = self
            .config_observation_target()
            .map(|(node, id)| node.config_choices(id.to_owned(), field));
        self.composer_config.catalog = None;
        self.composer_config.menu = Some(Menu {
            field,
            choices: self.composer_config.cached_choices[field_index(field)]
                .clone()
                .map(Ok),
            dragging_level: None,
        });
        let Some(work) = work else {
            cx.notify();
            return;
        };
        self.composer_config.catalog = Some(cx.spawn(async move |this, cx| {
            let result = work
                .await
                .map_err(|error| error.to_string())
                .and_then(|result| result.map_err(|error| error.to_string()));
            let _ = this.update(cx, |shell, cx| {
                let panel = &mut shell.composer_config;
                panel.catalog = None;
                let cached = &mut panel.cached_choices[field_index(field)];
                if let Ok(items) = &result {
                    *cached = Some(items.clone());
                }
                if let Some(menu) = panel.menu.as_mut().filter(|menu| menu.field == field) {
                    menu.choices = Some(result.or_else(|error| cached.clone().ok_or(error)));
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn change_config(&mut self, choice: Choice, cx: &mut Context<Self>) {
        let Some(index) = self.session else { return };
        let field = choice.field();
        if !self.can_choose_config(field) {
            return;
        }
        let panel = &mut self.composer_config;
        panel.close_menu();
        let unchanged = field == ConfigField::Model
            && panel
                .observed
                .as_ref()
                .is_some_and(|observed| choice.matches(&observed.runtime));
        let update = panel.updates.entry(index).or_default();
        update.notice = None;
        update.pending_choices[field_index(field)] = (!unchanged).then_some(choice);
        self.send_deferred_prompt(cx);
        cx.notify();
    }

    fn config_recovery(&self, controls: &SessionControls) -> Option<&(Choice, Evidence)> {
        if !controls.online {
            return None;
        }
        self.session
            .and_then(|index| self.composer_config.updates.get(&index))
            .filter(|update| update.task.is_none())
            .and_then(|update| update.recovery.as_ref())
            .filter(|(_, evidence)| !matches!(evidence, Evidence::Unknown))
    }

    pub(super) fn can_check_config(&self, controls: &SessionControls) -> bool {
        self.config_recovery(controls).is_some()
    }

    pub(super) fn check_config(&mut self, cx: &mut Context<Self>) {
        if let Some((choice, evidence)) = self.config_recovery(&self.session_controls()).cloned() {
            self.submit_config(choice, Some(evidence), cx);
        }
    }

    fn submit_config(
        &mut self,
        choice: Choice,
        evidence: Option<Evidence>,
        cx: &mut Context<Self>,
    ) {
        let Some((node, index)) = self.node.as_ref().zip(self.session) else {
            return;
        };
        let Some(frame) = self.frame.as_ref() else {
            return;
        };
        let field = choice.field();
        let work = node.update_config(frame.session_id.clone(), choice.clone(), evidence);
        self.composer_config.reset_observation();
        let update = self.composer_config.updates.entry(index).or_default();
        update.notice = None;
        update.task = Some(cx.spawn(async move |this, cx| {
            let result = work.await.unwrap_or_else(|error| {
                ResultState::Uncertain(Evidence::Unknown, error.to_string())
            });
            let _ = this.update(cx, |shell, cx| {
                let update = shell.composer_config.updates.entry(index).or_default();
                update.task = None;
                update.recovery = None;
                match result {
                    ResultState::Verified => (),
                    ResultState::Rejected(message) => {
                        update.pending_choices = Default::default();
                        update.notice = Some(format!("配置被拒绝：{message}"));
                        shell.queue.pause_deferred(index);
                    }
                    ResultState::Uncertain(evidence, message) => {
                        update.recovery = Some((choice, evidence));
                        update.notice = Some(message);
                    }
                }
                if shell.session == Some(index) {
                    if field == ConfigField::Model {
                        shell.composer_config.cached_choices[field_index(ConfigField::Thinking)] =
                            None;
                    }
                    shell.observe_config(cx);
                    shell.refresh_session_usage(cx);
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn config_notice(&self) -> Option<&str> {
        let update = self.composer_config.updates.get(&self.session?)?;
        if update.task.is_some() {
            Some(self.tr(
                "正在提交并核对会话配置…",
                "Submitting and verifying session configuration…",
            ))
        } else {
            update.notice.as_deref().or_else(|| {
                update.pending_choices.iter().any(Option::is_some).then(|| {
                    self.tr(
                        "配置待应用 · 会话空闲后生效",
                        "Settings pending · Apply when the session is idle",
                    )
                })
            })
        }
    }

    pub(super) fn config_toolbar(&self, controls: &SessionControls, cx: &mut Context<Self>) -> Div {
        let palette = self.palette;
        let observed = self.composer_config.displayed_observation();
        let loading = self.creating_session.is_some()
            || self.composer_config.observing()
            || (self.node.is_some()
                && self.session.is_some()
                && self.frame.is_none()
                && self.load_error.is_none());
        let pending_model = self
            .composer_config
            .pending_choice(self.session, ConfigField::Model);
        let pending_thinking = self
            .composer_config
            .pending_choice(self.session, ConfigField::Thinking);
        let model = pending_model
            .and_then(|choice| match choice {
                Choice::Model { id, .. } => Some(id.as_str()),
                _ => None,
            })
            .or_else(|| observed.and_then(|item| item.runtime.model_id.as_deref()))
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| {
                if loading {
                    self.tr("正在加载模型…", "Loading model…")
                } else {
                    self.tr("模型", "Model")
                }
            });
        let thinking = pending_thinking
            .and_then(|choice| match choice {
                Choice::Thinking(level) => Some(level.as_str()),
                _ => None,
            })
            .or_else(|| observed.and_then(|item| item.runtime.thinking_level.as_deref()))
            .filter(|value| !value.trim().is_empty())
            .map(|level| self.thinking_label(level));
        div()
            .flex()
            .items_center()
            .gap(px(2.0))
            .child(self.config_control(model, thinking, cx))
            .when(self.can_check_config(controls), |bar| {
                bar.child(
                    self.button("verify-config", self.tr("核对配置", "Verify Settings"))
                        .on_click(cx.listener(|shell, _, _, cx| shell.check_config(cx))),
                )
            })
            .text_color(palette.muted)
    }

    fn config_control(&self, model: &str, thinking: Option<&str>, cx: &mut Context<Self>) -> Div {
        let palette = self.palette;
        let welcome = self.can_start_welcome_session();
        let can_choose_model = self.can_choose_config(ConfigField::Model);
        let can_choose_thinking = self.can_choose_config(ConfigField::Thinking);
        let field = if can_choose_thinking {
            ConfigField::Thinking
        } else {
            ConfigField::Model
        };
        let available = can_choose_model || can_choose_thinking || welcome;
        let menu = self.composer_config.menu.as_ref().filter(|_| available);
        let button = self
            .button("select-model", "")
            .px_2()
            .gap(px(6.0))
            .rounded_full()
            .when(menu.is_some(), |button| button.bg(palette.hover))
            .child(
                self.text(model.to_owned(), 13.0, palette.text)
                    .max_w(px(138.0))
                    .truncate(),
            )
            .when(
                self.composer_config.has_pending_choices(self.session),
                |button| button.child(icon("clock", 12.0, palette.info).flex_none()),
            )
            .when_some(thinking, |button, label| {
                button.child(
                    self.text(label.to_owned(), 12.0, palette.muted)
                        .max_w(px(76.0))
                        .truncate(),
                )
            })
            .when(available, |button| {
                button
                    .tab_index(0)
                    .focus(|button| button.bg(palette.hover))
                    .child(icon("chevron-down", 10.0, palette.muted))
                    .on_click(cx.listener(move |shell, _, _, cx| {
                        if shell.composer_config.close_menu() {
                            cx.notify();
                        } else {
                            shell.toggle_config(field, cx);
                        }
                    }))
            })
            .when(!available, |button| button.cursor_default());
        div()
            .relative()
            .flex_none()
            .child(self.navigation_tooltip(
                button,
                self.tr("模型与思考等级", "Model and Thinking Level"),
            ))
            .when_some(menu, |control, menu| {
                let trigger_bounds = Rc::new(Cell::new(None));
                control
                    .on_children_prepainted({
                        let trigger_bounds = trigger_bounds.clone();
                        move |children, _, _| trigger_bounds.set(children.first().copied())
                    })
                    .child(
                        div().absolute().left_0().bottom(px(34.0)).child(deferred(
                            anchored()
                                .anchor(Corner::BottomLeft)
                                .snap_to_window_with_margin(px(8.0))
                                .child(self.config_menu(menu, model, trigger_bounds, cx)),
                        )),
                    )
            })
    }

    fn config_menu(
        &self,
        menu: &Menu,
        model: &str,
        trigger_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let palette = self.palette;
        let is_model_menu = menu.field == ConfigField::Model;
        let empty = match &menu.choices {
            None => Some(self.tr("正在读取选项…", "Loading options…")),
            Some(Ok(items)) if items.is_empty() => {
                Some(self.tr("节点未返回可选项", "The node returned no options"))
            }
            Some(Err(error)) => Some(error.as_str()),
            _ => None,
        };
        let options = menu
            .choices
            .as_ref()
            .and_then(|result| result.as_ref().ok())
            .map_or(&[][..], Vec::as_slice);
        div()
            .id("config-menu")
            .flex()
            .flex_col()
            .w(px(306.0))
            .max_h(px(if is_model_menu { 270.0 } else { 252.0 }))
            .gap(px(2.0))
            .overflow_y_scroll()
            .occlude()
            .on_mouse_down_out(
                cx.listener(move |shell, event: &gpui::MouseDownEvent, _, cx| {
                    // Leave the trigger's click to toggle the menu after this capture handler.
                    if !trigger_bounds
                        .get()
                        .is_some_and(|bounds| bounds.contains(&event.position))
                        && shell.composer_config.close_menu()
                    {
                        cx.notify();
                    }
                }),
            )
            .bg(palette.bg)
            .rounded(px(10.0))
            .border_1()
            .border_color(palette.line)
            .shadow_md()
            .p(px(5.0))
            .when_some(empty, |menu, text| {
                menu.child(self.text(text.to_owned(), 12.0, palette.muted).p_2())
            })
            .when(
                self.composer_config.has_pending_choices(self.session),
                |menu| {
                    menu.child(
                        self.button(
                            "discard-pending-config",
                            self.tr("取消待应用设置", "Discard Pending Settings"),
                        )
                        .justify_start()
                        .tab_index(0)
                        .on_click(cx.listener(|shell, _, _, cx| {
                            if let Some(update) = shell
                                .session
                                .and_then(|index| shell.composer_config.updates.get_mut(&index))
                            {
                                update.pending_choices = Default::default();
                            }
                            shell.composer_config.close_menu();
                            shell.send_deferred_prompt(cx);
                            cx.notify();
                        })),
                    )
                },
            )
            .when(
                is_model_menu && self.can_choose_config(ConfigField::Thinking),
                |body| {
                    body.child(
                        self.button("config-back-to-thinking", "")
                            .justify_start()
                            .gap_1()
                            .tab_index(0)
                            .focus(|button| button.bg(palette.hover))
                            .child(icon("chevron-left", 12.0, palette.muted))
                            .child(self.text(
                                self.tr("思考等级", "Thinking Level"),
                                12.0,
                                palette.muted,
                            ))
                            .on_click(cx.listener(|shell, _, _, cx| {
                                shell.toggle_config(ConfigField::Thinking, cx)
                            })),
                    )
                },
            )
            .when(!is_model_menu, |body| {
                body.child(self.thinking_slider(
                    menu,
                    options,
                    model,
                    self.can_choose_config(ConfigField::Model),
                    cx,
                ))
            })
            .children(options.iter().enumerate().filter(|_| is_model_menu).map(
                |(index, (choice, label))| {
                    let panel = &self.composer_config;
                    let selected = panel
                        .pending_choice(self.session, ConfigField::Model)
                        .map_or_else(
                            || {
                                panel
                                    .displayed_observation()
                                    .is_some_and(|current| choice.matches(&current.runtime))
                            },
                            |pending| pending == choice,
                        );
                    let label = label.as_str();
                    let provider = match choice {
                        Choice::Model { provider, .. } => Some(provider.as_str()),
                        Choice::Thinking(_) => None,
                    };
                    let choice = choice.clone();
                    let row = div()
                        .id(("config-option", index))
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap_2()
                        .rounded(px(6.0))
                        .px_2()
                        .h(px(36.0))
                        .tab_index(0)
                        .focus(|row| row.bg(palette.hover))
                        .cursor_pointer()
                        .when(selected, |row| row.bg(palette.subtle))
                        .hover(move |style| style.bg(palette.hover))
                        .child(
                            self.text(label.to_owned(), 13.0, palette.text)
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .when(selected, |name| name.font_weight(FontWeight::MEDIUM)),
                        )
                        .when_some(provider, |row, provider| {
                            row.child(
                                div()
                                    .flex_none()
                                    .max_w(px(78.0))
                                    .rounded(px(4.0))
                                    .bg(palette.bg)
                                    .border_1()
                                    .border_color(palette.line)
                                    .px(px(5.0))
                                    .child(
                                        self.text(provider.to_owned(), 11.0, palette.muted)
                                            .truncate(),
                                    ),
                            )
                        })
                        .child(
                            div()
                                .flex()
                                .flex_none()
                                .w(px(16.0))
                                .justify_center()
                                .when(selected, |slot| {
                                    slot.child(icon("check", 14.0, palette.text))
                                }),
                        )
                        .on_click(cx.listener(move |shell, _, _, cx| {
                            shell.change_config(choice.clone(), cx)
                        }));
                    row.when_some(provider, |row, provider| {
                        self.navigation_tooltip(row, format!("{label} · {provider}"))
                    })
                },
            ))
    }
    fn thinking_slider(
        &self,
        menu: &Menu,
        options: &[(Choice, String)],
        model: &str,
        can_switch_model: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let palette = self.palette;
        let selected = menu.dragging_level.or_else(|| {
            let panel = &self.composer_config;
            if let Some(pending) = panel.pending_choice(self.session, ConfigField::Thinking) {
                return options.iter().position(|(choice, _)| choice == pending);
            }
            let state = &panel.displayed_observation()?.runtime;
            options.iter().position(|(choice, _)| choice.matches(state))
        });
        let label = selected
            .and_then(|index| options.get(index))
            .and_then(|(choice, _)| match choice {
                Choice::Thinking(level) => Some(self.thinking_label(level)),
                Choice::Model { .. } => None,
            });
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        self.text(self.tr("思考等级", "Thinking Level"), 13.0, palette.text)
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .when_some(label, |row, label| {
                        row.child(self.text(label.to_owned(), 13.0, palette.info))
                    }),
            )
            .child(
                self.button("config-switch-model", "")
                    .justify_start()
                    .gap_1()
                    .px_0()
                    .child(
                        self.text(model.to_owned(), 12.0, palette.muted)
                            .min_w_0()
                            .truncate(),
                    )
                    .when(can_switch_model, |button| {
                        button
                            .tab_index(0)
                            .focus(|button| button.bg(palette.hover))
                            .child(icon("chevron-right", 12.0, palette.muted))
                            .on_click(cx.listener(|shell, _, _, cx| {
                                shell.toggle_config(ConfigField::Model, cx)
                            }))
                    }),
            );
        if options.is_empty() {
            return body;
        }
        let bounds = Rc::new(Cell::new(None));
        let count = options.len();
        let track = div()
            .id("thinking-track")
            .relative()
            .h(px(24.0))
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener({
                    let bounds = bounds.clone();
                    move |shell, event: &gpui::MouseDownEvent, _, cx| {
                        shell.preview_thinking_level(bounds.get(), event.position.x, count, cx);
                    }
                }),
            )
            .on_mouse_move(cx.listener({
                let bounds = bounds.clone();
                move |shell, event: &gpui::MouseMoveEvent, _, cx| {
                    if event.pressed_button == Some(MouseButton::Left)
                        && shell
                            .composer_config
                            .menu
                            .as_ref()
                            .is_some_and(|menu| menu.dragging_level.is_some())
                    {
                        shell.preview_thinking_level(bounds.get(), event.position.x, count, cx);
                    }
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener({
                    let bounds = bounds.clone();
                    move |shell, event: &gpui::MouseUpEvent, _, cx| {
                        if shell
                            .composer_config
                            .menu
                            .as_ref()
                            .is_some_and(|menu| menu.dragging_level.is_some())
                        {
                            shell.preview_thinking_level(bounds.get(), event.position.x, count, cx);
                            shell.commit_thinking_level(cx);
                        }
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|shell, _, _, cx| {
                    if let Some(menu) = &mut shell.composer_config.menu
                        && menu.dragging_level.take().is_some()
                    {
                        cx.notify();
                    }
                }),
            )
            .child(
                div()
                    .absolute()
                    .left(px(10.0))
                    .right(px(10.0))
                    .top(px(10.0))
                    .h(px(4.0))
                    .rounded_full()
                    .bg(palette.line)
                    .when_some(selected, |track, index| {
                        track.child(
                            div()
                                .h_full()
                                .rounded_full()
                                .bg(palette.info)
                                .w(relative(level_position(index, count))),
                        )
                    })
                    .children((0..count).map(|index| {
                        let active = selected == Some(index);
                        let size = if active { 12.0 } else { 6.0 };
                        div()
                            .absolute()
                            .left(relative(level_position(index, count)))
                            .top(px(2.0 - size / 2.0))
                            .ml(px(-size / 2.0))
                            .size(px(size))
                            .rounded_full()
                            .bg(if active { palette.info } else { palette.muted })
                    })),
            );
        body.child(
            div()
                .on_children_prepainted(move |children, _, _| {
                    bounds.set(children.first().copied());
                })
                .child(track),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap_1()
                .children(options.iter().enumerate().map(|(index, (choice, label))| {
                    let choice = choice.clone();
                    let label = self.thinking_label(label);
                    let active = selected == Some(index);
                    self.button(("thinking-level", index), "")
                        .h(px(24.0))
                        .px(px(5.0))
                        .tab_index(0)
                        .focus(|button| button.bg(palette.hover))
                        .when(active, |button| button.bg(palette.subtle))
                        .child(self.text(
                            label.to_owned(),
                            11.0,
                            if active { palette.info } else { palette.muted },
                        ))
                        .on_click(cx.listener(move |shell, _, _, cx| {
                            shell.change_config(choice.clone(), cx)
                        }))
                })),
        )
    }

    fn preview_thinking_level(
        &mut self,
        bounds: Option<Bounds<Pixels>>,
        x: Pixels,
        count: usize,
        cx: &mut Context<Self>,
    ) {
        let (Some(bounds), Some(menu)) = (bounds, &mut self.composer_config.menu) else {
            return;
        };
        if menu.field != ConfigField::Thinking {
            return;
        }
        let index = nearest_level(
            f32::from(x - bounds.left()) - 10.0,
            f32::from(bounds.size.width) - 20.0,
            count,
        );
        if menu.dragging_level != Some(index) {
            menu.dragging_level = Some(index);
            cx.notify();
        }
    }

    fn commit_thinking_level(&mut self, cx: &mut Context<Self>) {
        let choice = self.composer_config.menu.as_mut().and_then(|menu| {
            let index = menu.dragging_level.take()?;
            menu.choices
                .as_ref()?
                .as_ref()
                .ok()?
                .get(index)
                .map(|(choice, _)| choice.clone())
        });
        if let Some(choice) = choice {
            self.change_config(choice, cx);
        }
    }

    pub(super) fn thinking_label<'a>(&self, level: &'a str) -> &'a str {
        match level {
            "off" => self.tr("关闭", "Off"),
            "minimal" => self.tr("极低", "Minimal"),
            "low" => self.tr("低", "Low"),
            "medium" => self.tr("中", "Medium"),
            "high" => self.tr("高", "High"),
            "xhigh" => self.tr("极高", "Extra High"),
            "max" => self.tr("最高", "Max"),
            _ => level,
        }
    }
}

fn enabled(field: ConfigField, controls: &SessionControls) -> bool {
    match field {
        ConfigField::Model => controls.model,
        ConfigField::Thinking => controls.thinking,
    }
}

fn level_position(index: usize, count: usize) -> f32 {
    if count <= 1 {
        0.5
    } else {
        index as f32 / (count - 1) as f32
    }
}

fn nearest_level(x: f32, width: f32, count: usize) -> usize {
    let fraction = (x / width.max(1.0)).clamp(0.0, 1.0);
    (fraction * count.saturating_sub(1) as f32).round() as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slider_snaps_to_reported_levels_and_clamps_the_edges() {
        assert_eq!(nearest_level(-5.0, 200.0, 5), 0);
        assert_eq!(nearest_level(124.0, 200.0, 5), 2);
        assert_eq!(nearest_level(126.0, 200.0, 5), 3);
        assert_eq!(nearest_level(240.0, 200.0, 5), 4);
        assert_eq!(nearest_level(100.0, 200.0, 1), 0);
        assert_eq!(level_position(0, 1), 0.5);
    }
}
