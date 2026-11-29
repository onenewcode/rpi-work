//! Follow-up delivery and queue controls for the bound session.

use std::collections::{HashMap, HashSet, VecDeque};

use gpui::{Context, Div, Stateful, Window, div, prelude::*, px};
use serde_json::{Value, json};
use tokio::task::AbortHandle;
use work_client::{ClientError, QueueSnapshot};
use work_core::api::{
    HostResponse, QueueItem,
    realtime::{OperationOutcome, OperationRef, OperationStatus},
};
use work_core::{ConnectionState, RunPhase, SettlementOutcome};
use work_viewmodel::session_controls::{PendingRequests, SessionControls};
use work_viewmodel::session_receipts::{
    ResumeAdmission, command_admission, interpret_receipt, resume_admission,
};

use super::{Shell, rejected};
use crate::{
    data::{Prompt, SessionFrame},
    icons::icon,
    prompt::SubmittedDraft,
};

#[derive(Clone, Copy)]
enum RowAction {
    Send,
    Edit,
    Remove,
}

impl RowAction {
    fn appearance(self) -> (&'static str, &'static str) {
        match self {
            Self::Send => ("play", "立即发送 · 引导本轮"),
            Self::Edit => ("pencil", "放回草稿编辑"),
            Self::Remove => ("x", "移除排队消息"),
        }
    }
}

enum Cancellation {
    Remove,
    Restore(String),
    Steered,
}

enum Action {
    Enqueue(SubmittedDraft),
    Steer(String),
    Cancel {
        entry: String,
        purpose: Cancellation,
    },
    Resume,
}

impl Action {
    fn command(&self) -> &'static str {
        match self {
            Self::Enqueue(_) | Self::Steer(_) => "queue_message",
            Self::Cancel { .. } => "cancel_queued",
            Self::Resume => "resume_pending",
        }
    }

    fn admission(&self, reply: HostResponse<Value>) -> Option<Result<Admission, String>> {
        if matches!(self, Self::Resume) {
            return resume_admission(reply).map(|result| {
                result.map(|admission| match admission {
                    ResumeAdmission::Accepted => Admission::Running,
                    ResumeAdmission::Skipped => Admission::NothingToResume,
                })
            });
        }
        let data = reply.data.clone();
        let requires_acceptance =
            reply.success && matches!(self, Self::Enqueue(_) | Self::Steer(_));
        if let Err(error) = command_admission(reply, Some(self.command()), requires_acceptance)? {
            return Some(Err(error));
        }
        if let Self::Cancel { entry, purpose } = self {
            let data = data?;
            if data["entryId"].as_str()? != entry {
                return None;
            }
            return match data["outcome"].as_str()? {
                "cancelled" => Some(Ok(Admission::Complete)),
                "alreadycleared" if matches!(purpose, Cancellation::Restore(_)) => {
                    Some(Err("这条消息已从队列移除。".into()))
                }
                "alreadycleared" => Some(Ok(Admission::Complete)),
                "alreadyconsumed" => Some(Err("节点已开始处理原排队消息。".into())),
                _ => None,
            };
        }
        Some(Ok(Admission::Complete))
    }

    fn receipt(&self, status: OperationStatus) -> Option<Result<Admission, String>> {
        if let OperationStatus::KnownResult {
            outcome: OperationOutcome::Succeeded { value },
        } = status
        {
            return self.admission(serde_json::from_value(value).ok()?);
        }
        interpret_receipt(status, Some(self.command()), false)?
            .err()
            .map(Err)
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Admission {
    Complete,
    Running,
    NothingToResume,
}

enum Stage {
    Sending,
    Unknown(Option<OperationRef>),
    Running,
}

struct Request {
    action: Action,
    stage: Stage,
    saw_activity: bool,
    settled: bool,
    checking: bool,
}

// The native queue accepts text. Keep ordered content in the window until its
// session is idle, then send it through the same prompt path as direct input.
struct DeferredPrompt {
    id: u64,
    input: Prompt,
    label: String,
    has_attachments: bool,
    stage: DeferredStage,
}

#[derive(Debug, PartialEq, Eq)]
enum DeferredStage {
    Waiting,
    Sending,
    Paused,
}

const MAX_DEFERRED_PROMPTS: usize = 8;

#[derive(Default)]
pub(super) struct Panel {
    deferred: HashMap<usize, VecDeque<DeferredPrompt>>,
    next_deferred_id: u64,
    steered: HashMap<usize, HashSet<String>>,
    collapsed: bool,
    requests: HashMap<usize, Request>,
    notices: HashMap<usize, String>,
    skipped_resume: HashSet<usize>,
    snapshot: Option<QueueSnapshot>,
    read: Option<AbortHandle>,
    read_revision: u64,
    read_failed: bool,
}

impl Panel {
    pub(super) fn has_deferred(&self, index: usize) -> bool {
        self.deferred.contains_key(&index)
    }

    pub(super) fn pause_deferred(&mut self, index: usize) {
        if let Some(entry) = self
            .deferred
            .get_mut(&index)
            .into_iter()
            .flatten()
            .find(|entry| entry.stage != DeferredStage::Sending)
        {
            entry.stage = DeferredStage::Paused;
        }
    }

    pub(super) fn finish_deferred(&mut self, index: usize, accepted: bool) {
        let Some(queue) = self.deferred.get_mut(&index) else {
            return;
        };
        let Some(entry) = queue
            .front_mut()
            .filter(|entry| entry.stage == DeferredStage::Sending)
        else {
            return;
        };
        if accepted {
            queue.pop_front();
            if queue.is_empty() {
                self.deferred.remove(&index);
            }
        } else {
            entry.stage = DeferredStage::Paused;
        }
    }

    pub(super) fn enqueue_unconfirmed(&self, index: usize) -> bool {
        self.requests
            .get(&index)
            .is_some_and(|request| matches!(request.action, Action::Enqueue(_)))
    }

    pub(super) fn operation_pending(&self, index: usize) -> bool {
        self.requests.contains_key(&index)
    }

    pub(super) fn pending_count(&self) -> Option<u64> {
        (!self.read_failed).then_some(self.snapshot.as_ref()?.count)
    }

    pub(super) fn select(&mut self) {
        self.collapsed = false;
        self.snapshot = None;
        self.read_failed = false;
        self.cancel_read();
    }

    fn cancel_read(&mut self) {
        self.read_revision = self.read_revision.wrapping_add(1);
        if let Some(read) = self.read.take() {
            read.abort();
        }
    }

    pub(super) fn pending(&self, index: usize, pending: &mut PendingRequests) {
        if let Some(request) = self.requests.get(&index) {
            pending.submitting |= matches!(request.stage, Stage::Sending);
            pending.uncertain |= matches!(request.stage, Stage::Unknown(_));
            pending.awaiting_reply |= matches!(request.stage, Stage::Running);
        }
    }

    pub(super) fn observe(&mut self, index: usize, frame: &SessionFrame) {
        if frame.projection.connection != ConnectionState::Online {
            self.cancel_read();
            return;
        }
        if frame.event == "agent_settled"
            && matches!(
                frame.projection.phase,
                RunPhase::Settled(SettlementOutcome::Interrupted | SettlementOutcome::Suspended)
            )
        {
            self.pause_deferred(index);
        }
        if !frame.pending_resume || frame.event == "agent_settled" {
            self.skipped_resume.remove(&index);
        }
        let Some(request) = self.requests.get_mut(&index) else {
            return;
        };
        if !matches!(request.action, Action::Resume) {
            return;
        }
        match frame.projection.phase {
            RunPhase::Settled(_)
                if request.saw_activity
                    && matches!(
                        frame.event.as_str(),
                        "agent_settled" | "connection_online" | ""
                    ) =>
            {
                request.settled = true;
                if matches!(request.stage, Stage::Running) {
                    self.requests.remove(&index);
                }
            }
            RunPhase::Ready | RunPhase::Settled(_) => {}
            _ if !matches!(frame.event.as_str(), "" | "access" | "connection_online") => {
                request.saw_activity = true;
            }
            _ => {}
        }
    }

    pub(super) fn clear_notice(&mut self, index: usize) {
        self.notices.remove(&index);
    }

    pub(super) fn notice(&self, index: usize) -> Option<&str> {
        if let Some(request) = self.requests.get(&index) {
            return Some(if request.checking {
                "正在核对队列操作回执…"
            } else {
                match request.stage {
                    Stage::Sending => "正在等待节点确认队列操作…",
                    Stage::Unknown(Some(_)) => "队列操作结果未知，请核对回执。",
                    Stage::Unknown(None) => "队列操作结果未知，尚无可核对的回执。",
                    Stage::Running => "节点已受理恢复请求，等待运行结算…",
                }
            });
        }
        self.notices.get(&index).map(String::as_str)
    }
}

impl Shell {
    pub(super) fn refresh_queue(&mut self, cx: &mut Context<Self>) {
        let (Some(node), Some(index), Some(frame)) = (&self.node, self.session, &self.frame) else {
            return;
        };
        if !self.session_controls().queue_read {
            return;
        }
        let read = node.read_queue(frame.session_id.clone());
        self.queue.cancel_read();
        let revision = self.queue.read_revision;
        self.queue.read = Some(read.abort_handle());
        cx.spawn(async move |this, cx| {
            let result = read.await;
            let _ = this.update(cx, move |shell, cx| {
                if shell.session != Some(index) || shell.queue.read_revision != revision {
                    return;
                }
                shell.queue.read = None;
                shell.queue.read_failed = match result {
                    Ok(Ok(snapshot)) => {
                        if let Some(entries) = shell.queue.steered.get_mut(&index) {
                            entries.retain(|entry| {
                                snapshot.items.iter().any(|item| &item.entry_id == entry)
                            });
                            if entries.is_empty() {
                                shell.queue.steered.remove(&index);
                            }
                        }
                        shell.queue.snapshot = Some(snapshot);
                        false
                    }
                    _ => true,
                };
                shell.send_deferred_prompt(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn queue_available(&self, controls: &SessionControls) -> bool {
        controls.queue
            && self
                .session
                .is_some_and(|index| !self.queue.requests.contains_key(&index))
    }

    pub(super) fn queue_active(&self) -> bool {
        self.frame.as_ref().is_some_and(|frame| {
            !matches!(
                frame.projection.phase,
                RunPhase::Ready | RunPhase::Settled(_) | RunPhase::Cancelling
            ) && frame.access.as_ref().is_some_and(|access| {
                access.descriptor.supports("queue") && access.supports_command("queue_message")
            })
        })
    }

    pub(super) fn can_enqueue(&self, controls: &SessionControls) -> bool {
        self.queue_available(controls)
            && self.queue_active()
            && !self.selecting_attachments.contains(&self.draft_key())
            && self.drafts.get(&self.draft_key()).is_some_and(|draft| {
                draft.can_send() && (draft.attachments.is_empty() || self.supports_attachments())
            })
    }

    pub(super) fn enqueue(&mut self, cx: &mut Context<Self>) {
        if !self.can_enqueue(&self.session_controls()) {
            return;
        }
        let key = self.draft_key();
        let Some((index, draft)) = self.session.zip(self.drafts.get(&key)) else {
            return;
        };
        let message = draft.message();
        let submitted = draft.submitted();
        if draft.attachments.is_empty() && !self.queue.has_deferred(index) {
            let action = Action::Enqueue(submitted);
            let payload = json!({"type":action.command(),"message":message,"deliverAs":"followUp"});
            self.start_queue_operation(index, action, payload, cx);
            return;
        }
        let deferred_count = self.queue.deferred.get(&index).map_or(0, VecDeque::len);
        let input = if deferred_count >= MAX_DEFERRED_PROMPTS {
            Err(self
                .tr("本机后续消息已满。", "The desktop queue is full.")
                .to_owned())
        } else {
            self.attachment_prompt(index, message.clone(), &draft.attachments)
        };
        let input = match input {
            Ok(input) => input,
            Err(error) => {
                self.drafts.entry(key).or_default().attachment_notice = Some(error);
                cx.notify();
                return;
            }
        };
        let label = message
            .lines()
            .find(|line| !line.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| self.tr("附件", "Attachments").to_owned());
        self.queue.next_deferred_id = self.queue.next_deferred_id.wrapping_add(1);
        self.queue
            .deferred
            .entry(index)
            .or_default()
            .push_back(DeferredPrompt {
                id: self.queue.next_deferred_id,
                input,
                label,
                has_attachments: !draft.attachments.is_empty(),
                stage: DeferredStage::Waiting,
            });
        let draft = self.drafts.entry(key).or_default();
        draft.clear_submitted(submitted);
        draft.attachment_notice = None;
        self.queue.notices.remove(&index);
        if let Some(storage) = &mut self.draft_storage {
            storage.persist(key, &self.drafts, &self.queue);
        }
        cx.notify();
    }

    pub(super) fn send_deferred_prompt(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.session.filter(|&index| self.queue.has_deferred(index)) else {
            return;
        };
        let controls = self.session_controls();
        if !controls.send
            || (controls.resume_pending.is_some() && !self.queue.skipped_resume.contains(&index))
            || (controls.queue_read
                && (self.queue.read.is_some() || self.queue.pending_count() != Some(0)))
        {
            return;
        }
        let Some(entry) = self
            .queue
            .deferred
            .get_mut(&index)
            .and_then(VecDeque::front_mut)
            .filter(|entry| entry.stage == DeferredStage::Waiting)
        else {
            return;
        };
        entry.stage = DeferredStage::Sending;
        let input = entry.input.clone();
        self.submit_prompt(index, input, false, cx);
    }

    fn deferred_row_action(&mut self, index: usize, id: u64, resume: bool, cx: &mut Context<Self>) {
        if self.session != Some(index) {
            return;
        }
        let Some(entries) = self.queue.deferred.get_mut(&index) else {
            return;
        };
        let Some(position) = entries
            .iter()
            .position(|entry| entry.id == id && entry.stage != DeferredStage::Sending)
        else {
            return;
        };
        if resume {
            entries[position].stage = DeferredStage::Waiting;
        } else {
            let paused = entries
                .remove(position)
                .is_some_and(|entry| entry.stage == DeferredStage::Paused);
            if entries.is_empty() {
                self.queue.deferred.remove(&index);
            } else if position == 0 && paused {
                entries[0].stage = DeferredStage::Paused;
            }
        }
        self.send_deferred_prompt(cx);
        cx.notify();
    }

    fn queued_row_available(
        &self,
        index: usize,
        item: &QueueItem,
        controls: &SessionControls,
    ) -> bool {
        controls.cancel_queued
            && !self.queue.operation_pending(index)
            && !self.queue.read_failed
            && matches!(item.status.as_deref(), None | Some("queued" | "pending"))
    }

    fn can_edit_queued_text(&self, index: usize, item: &QueueItem) -> bool {
        matches!(
            item.queue.as_str(),
            "followUp" | "follow_up" | "nextRun" | "nextTurn" | "steer"
        ) && !item.text.trim().is_empty()
            && !self
                .queue
                .steered
                .get(&index)
                .is_some_and(|entries| entries.contains(&item.entry_id))
            && item.message.as_ref().is_none_or(|message| {
                let content = &message["content"];
                content.is_string()
                    || content.as_array().is_some_and(|blocks| {
                        blocks
                            .iter()
                            .all(|block| block["type"] == "text" && block["text"].is_string())
                    })
            })
    }

    fn can_steer_queued(&self, index: usize, item: &QueueItem, controls: &SessionControls) -> bool {
        controls.queue
            && self.queue_active()
            && item.queue != "steer"
            && self.can_edit_queued_text(index, item)
    }

    fn queue_row_action(
        &mut self,
        index: usize,
        entry: String,
        action: RowAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let controls = self.session_controls();
        let Some(item) = self
            .queue
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.items.iter().find(|item| item.entry_id == entry))
            .filter(|item| {
                self.session == Some(index) && self.queued_row_available(index, item, &controls)
            })
        else {
            return;
        };
        match action {
            RowAction::Send if self.can_steer_queued(index, item, &controls) => {
                let action = Action::Steer(entry);
                let payload =
                    json!({"type":action.command(),"message":item.text,"deliverAs":"steer"});
                self.start_queue_operation(index, action, payload, cx);
            }
            RowAction::Edit if self.can_edit_queued_text(index, item) => {
                let text = item.text.clone();
                self.focus_composer(window);
                self.cancel_queued(index, entry, Cancellation::Restore(text), cx);
            }
            RowAction::Remove => self.cancel_queued(index, entry, Cancellation::Remove, cx),
            _ => {}
        }
    }

    fn cancel_queued(
        &mut self,
        index: usize,
        entry: String,
        purpose: Cancellation,
        cx: &mut Context<Self>,
    ) {
        let payload = json!({"type":"cancel_queued","entryId":entry});
        self.start_queue_operation(index, Action::Cancel { entry, purpose }, payload, cx);
    }

    fn resume_queue(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.session != Some(index)
            || self.queue.requests.contains_key(&index)
            || self.queue.skipped_resume.contains(&index)
            || self.session_controls().resume_pending != Some(true)
        {
            return;
        }
        let action = Action::Resume;
        self.start_queue_operation(index, action, json!({"type":"resume_pending"}), cx);
    }

    fn start_queue_operation(
        &mut self,
        index: usize,
        action: Action,
        payload: Value,
        cx: &mut Context<Self>,
    ) {
        let (Some(node), Some(session)) = (&self.node, self.snapshot.sessions.get(index)) else {
            return;
        };
        let session_id = session.id.clone();
        let enqueue = matches!(action, Action::Enqueue(_));
        self.queue.notices.remove(&index);
        self.queue.requests.insert(
            index,
            Request {
                action,
                stage: Stage::Sending,
                saw_activity: false,
                settled: false,
                checking: false,
            },
        );
        if enqueue && let Some(storage) = &mut self.draft_storage {
            storage.persist(super::DraftKey::Session(index), &self.drafts, &self.queue);
        }
        let task = node.queue_command(session_id, payload);
        cx.spawn(async move |this, cx| {
            let reply = task.await;
            let _ = this.update(cx, move |shell, cx| {
                let Some(request) = shell.queue.requests.get_mut(&index) else {
                    return;
                };
                let outcome = match reply {
                    Ok(Ok(reply)) => request.action.admission(reply),
                    Ok(Err(ClientError::OperationOutcomeUnknown { operation })) => {
                        request.stage = Stage::Unknown(Some(operation));
                        cx.notify();
                        return;
                    }
                    Ok(Err(error)) if rejected(&error) => Some(Err(error.to_string())),
                    _ => None,
                };
                if let Some(outcome) = outcome {
                    shell.finish_queue_operation(index, outcome, cx);
                } else {
                    request.stage = Stage::Unknown(None);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn finish_queue_operation(
        &mut self,
        index: usize,
        outcome: Result<Admission, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(mut request) = self.queue.requests.remove(&index) else {
            return;
        };
        match outcome {
            Ok(Admission::Complete) => match request.action {
                Action::Enqueue(submitted) => {
                    self.drafts
                        .entry(super::DraftKey::Session(index))
                        .or_default()
                        .clear_submitted(submitted);
                }
                Action::Steer(entry) => {
                    // Keep the original until the node confirms it accepted the steering message.
                    self.queue
                        .steered
                        .entry(index)
                        .or_default()
                        .insert(entry.clone());
                    self.cancel_queued(index, entry, Cancellation::Steered, cx);
                    return;
                }
                Action::Cancel { entry, purpose } => {
                    if self.session == Some(index)
                        && let Some(snapshot) = &mut self.queue.snapshot
                        && let Some(position) = snapshot
                            .items
                            .iter()
                            .position(|item| item.entry_id == entry)
                    {
                        snapshot.items.remove(position);
                        snapshot.count = snapshot.count.saturating_sub(1);
                    }
                    if let Cancellation::Restore(text) = purpose {
                        let key = super::DraftKey::Session(index);
                        let draft = self.drafts.entry(key).or_default();
                        draft.input.append_paragraphs(&text);
                        draft.notice = Some("排队消息已放回草稿。".into());
                        if let Some(storage) = &mut self.draft_storage {
                            storage.persist(key, &self.drafts, &self.queue);
                        }
                    }
                }
                Action::Resume => {}
            },
            Ok(Admission::NothingToResume) => {
                if !request.settled {
                    self.queue.skipped_resume.insert(index);
                    self.queue
                        .notices
                        .insert(index, "节点确认没有待恢复的运行。".into());
                }
            }
            Ok(Admission::Running) => {
                if !request.settled {
                    request.stage = Stage::Running;
                    self.queue.requests.insert(index, request);
                }
            }
            Err(error) => {
                let error = if matches!(
                    request.action,
                    Action::Cancel {
                        purpose: Cancellation::Steered,
                        ..
                    }
                ) {
                    format!("引导消息已受理，原排队消息的移除未完成。{error}")
                } else {
                    error
                };
                self.queue.notices.insert(index, error);
            }
        }
        if self.session == Some(index) {
            self.refresh_queue(cx);
        }
        cx.notify();
    }

    fn check_queue_operation(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(node) = self
            .node
            .as_ref()
            .filter(|_| self.session == Some(index) && self.session_controls().online)
        else {
            return;
        };
        let Some(request) = self
            .queue
            .requests
            .get_mut(&index)
            .filter(|request| !request.checking)
        else {
            return;
        };
        let Stage::Unknown(Some(operation)) = &request.stage else {
            return;
        };
        let task = node.receipt(operation.clone());
        request.checking = true;
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, move |shell, cx| {
                let Some(request) = shell.queue.requests.get_mut(&index) else {
                    return;
                };
                request.checking = false;
                if let Some(outcome) = result
                    .ok()
                    .and_then(Result::ok)
                    .and_then(|status| request.action.receipt(status))
                {
                    shell.finish_queue_operation(index, outcome, cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn queue_row_button(
        &self,
        index: usize,
        item: &QueueItem,
        action: RowAction,
        enabled: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let palette = self.palette;
        let (shape, label) = action.appearance();
        let id = item.entry_id.clone();
        let button = div()
            .id(gpui::SharedString::from(format!("queue-{shape}-{id}")))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(28.0))
            .rounded(px(6.0))
            .child(icon(
                shape,
                15.0,
                if enabled { palette.muted } else { palette.line },
            ))
            .when(enabled, |button| {
                button
                    .cursor_pointer()
                    .tab_index(0)
                    .hover(move |style| style.bg(palette.hover))
                    .focus(|style| style.bg(palette.hover))
                    .on_click(cx.listener(move |shell, _, window, cx| {
                        shell.queue_row_action(index, id.clone(), action, window, cx);
                    }))
            });
        self.navigation_tooltip(button, label)
    }

    pub(super) fn queue_panel(&self, controls: &SessionControls, cx: &mut Context<Self>) -> Div {
        let panel = div().flex().flex_col();
        let Some(index) = self.session else {
            return panel;
        };
        let resume = controls
            .resume_pending
            .filter(|_| !self.queue.skipped_resume.contains(&index));
        let snapshot = self.queue.snapshot.as_ref();
        let deferred = self.queue.deferred.get(&index);
        let count = snapshot
            .map_or(0, |snapshot| snapshot.count)
            .saturating_add(deferred.map_or(0, |queue| queue.len() as u64));
        let first = snapshot
            .and_then(|snapshot| snapshot.items.first())
            .map(|item| item.text.as_str())
            .or_else(|| {
                deferred
                    .and_then(VecDeque::front)
                    .map(|entry| entry.label.as_str())
            });
        let notice = self.queue.notice(index);
        if count == 0
            && first.is_none()
            && resume.is_none()
            && !self.queue.read_failed
            && notice.is_none()
        {
            return panel;
        }
        let palette = self.palette;
        let can_check = controls.online
            && self.queue.requests.get(&index).is_some_and(|request| {
                !request.checking && matches!(request.stage, Stage::Unknown(Some(_)))
            });
        let heading = div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap_2()
            .child(icon("list-checks", 15.0, palette.muted))
            .child(self.text("后续消息", 12.0, palette.text).flex_none())
            .when(count > 0, |heading| {
                heading.child(
                    self.text(count.to_string(), 11.0, palette.muted)
                        .flex_none()
                        .rounded_full()
                        .px_2()
                        .bg(palette.bg),
                )
            })
            .when_some(
                first.filter(|_| self.queue.collapsed),
                |heading, preview| {
                    heading.child(
                        self.text(preview.to_owned(), 12.0, palette.muted)
                            .min_w_0()
                            .truncate(),
                    )
                },
            );
        let mut header = div().flex().flex_wrap().items_center().gap_1();
        header = if first.is_some() {
            header.child(
                self.button("queue-expand", "")
                    .flex_1()
                    .min_w_0()
                    .justify_start()
                    .gap_2()
                    .px_2()
                    .tab_index(0)
                    .focus(|button| button.bg(palette.hover))
                    .child(heading)
                    .child(icon(
                        if self.queue.collapsed {
                            "chevron-right"
                        } else {
                            "chevron-down"
                        },
                        13.0,
                        palette.muted,
                    ))
                    .on_click(cx.listener(move |shell, _, _, cx| {
                        if shell.session == Some(index) {
                            shell.queue.collapsed = !shell.queue.collapsed;
                            cx.notify();
                        }
                    })),
            )
        } else {
            header.child(heading.min_h(px(28.0)).px_2())
        };
        if let Some(enabled) = resume {
            header = header.child(self.button("queue-resume", "继续队列").when(
                enabled,
                |button| {
                    button
                        .tab_index(0)
                        .focus(|button| button.bg(palette.hover))
                        .on_click(cx.listener(move |shell, _, _, cx| shell.resume_queue(index, cx)))
                },
            ));
        }
        if self.queue.read_failed {
            header = header
                .child(self.text("队列读取失败", 11.0, palette.muted))
                .when(controls.queue_read && self.queue.read.is_none(), |bar| {
                    bar.child(
                        self.button("queue-refresh", "重新读取")
                            .on_click(cx.listener(|shell, _, _, cx| shell.refresh_queue(cx))),
                    )
                });
        }
        if can_check {
            header = header.child(
                self.button("queue-receipt", "核对回执")
                    .tab_index(0)
                    .focus(|button| button.bg(palette.hover))
                    .on_click(
                        cx.listener(move |shell, _, _, cx| shell.check_queue_operation(index, cx)),
                    ),
            );
        }
        panel
            .bg(palette.side)
            .border_1()
            .border_color(palette.line)
            .rounded(px(12.0))
            .p_1()
            .mb_2()
            .child(header)
            .when_some(notice, |panel, notice| {
                panel.child(
                    self.text(notice.to_owned(), 12.0, palette.muted)
                        .px_2()
                        .py_1(),
                )
            })
            .when(first.is_some() && !self.queue.collapsed, |panel| {
                panel.child(
                    div()
                        .id("queue-messages")
                        .flex()
                        .flex_col()
                        .gap_1()
                        .pt_1()
                        .w_full()
                        .px_1()
                        .overflow_y_scroll()
                        .max_h(px(132.0))
                        .children(
                            snapshot
                                .into_iter()
                                .flat_map(|snapshot| &snapshot.items)
                                .map(|item| {
                                    let available =
                                        self.queued_row_available(index, item, controls);
                                    let editable =
                                        available && self.can_edit_queued_text(index, item);
                                    let send =
                                        available && self.can_steer_queued(index, item, controls);
                                    let text = item
                                        .text
                                        .lines()
                                        .find(|line| !line.trim().is_empty())
                                        .unwrap_or("非文本消息");
                                    div()
                                        .flex()
                                        .w_full()
                                        .min_h(px(34.0))
                                        .items_center()
                                        .gap_2()
                                        .pl_2()
                                        .pr_1()
                                        .rounded(px(6.0))
                                        .bg(palette.bg)
                                        .child(
                                            self.text(text.to_owned(), 13.0, palette.text)
                                                .flex_1()
                                                .min_w_0()
                                                .truncate(),
                                        )
                                        .when(item.queue == "steer", |row| {
                                            row.child(
                                                self.text("引导本轮", 11.0, palette.muted)
                                                    .flex_none(),
                                            )
                                        })
                                        .child(
                                            div()
                                                .flex()
                                                .flex_none()
                                                .items_center()
                                                .gap(px(2.0))
                                                .child(self.queue_row_button(
                                                    index,
                                                    item,
                                                    RowAction::Send,
                                                    send,
                                                    cx,
                                                ))
                                                .child(self.queue_row_button(
                                                    index,
                                                    item,
                                                    RowAction::Edit,
                                                    editable,
                                                    cx,
                                                ))
                                                .child(self.queue_row_button(
                                                    index,
                                                    item,
                                                    RowAction::Remove,
                                                    available,
                                                    cx,
                                                )),
                                        )
                                }),
                        )
                        .children(deferred.into_iter().flatten().map(|entry| {
                            let id = entry.id;
                            div()
                                .id(("deferred-prompt", id))
                                .flex()
                                .min_w_0()
                                .items_center()
                                .gap_2()
                                .min_h(px(34.0))
                                .px_2()
                                .rounded(px(6.0))
                                .bg(palette.bg)
                                .when(entry.has_attachments, |row| {
                                    row.child(icon("image", 14.0, palette.muted))
                                })
                                .child(
                                    self.text(entry.label.clone(), 13.0, palette.text)
                                        .flex_1()
                                        .min_w_0()
                                        .truncate(),
                                )
                                .when(entry.stage == DeferredStage::Sending, |row| {
                                    row.child(icon("clock", 14.0, palette.muted))
                                })
                                .when(entry.stage == DeferredStage::Paused, |row| {
                                    row.child(
                                        self.navigation_tooltip(
                                            self.navigation_control(
                                                self.icon_button("retry-deferred", "play", 26.0),
                                                true,
                                            )
                                            .on_click(
                                                cx.listener(move |shell, _, _, cx| {
                                                    shell.deferred_row_action(index, id, true, cx)
                                                }),
                                            ),
                                            self.tr("继续发送", "Resume sending"),
                                        ),
                                    )
                                })
                                .when(entry.stage != DeferredStage::Sending, |row| {
                                    row.child(
                                        self.navigation_tooltip(
                                            self.navigation_control(
                                                self.icon_button("remove-deferred", "x", 26.0),
                                                true,
                                            )
                                            .on_click(
                                                cx.listener(move |shell, _, _, cx| {
                                                    shell.deferred_row_action(index, id, false, cx)
                                                }),
                                            ),
                                            self.tr("移除排队消息", "Remove queued message"),
                                        ),
                                    )
                                })
                        })),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prompt::Draft;
    use work_core::RunProjection;

    fn response(command: &str, data: Value) -> HostResponse<Value> {
        serde_json::from_value(json!({
            "type": "response",
            "success": true,
            "command": command,
            "data": data,
        }))
        .unwrap()
    }

    #[test]
    fn deferred_prompt_keeps_its_picture_until_the_node_accepts_it() {
        let mut panel = Panel::default();
        let image = json!({"type":"image", "mimeType":"image/png", "data":"fixture"});
        panel.deferred.insert(
            0,
            VecDeque::from([
                DeferredPrompt {
                    id: 1,
                    input: Prompt::Attachments {
                        content: json!([image.clone()]),
                        project_files: None,
                    },
                    label: "Screenshot".into(),
                    has_attachments: true,
                    stage: DeferredStage::Sending,
                },
                DeferredPrompt {
                    id: 2,
                    input: Prompt::Text("Next message".into()),
                    label: "Next message".into(),
                    has_attachments: false,
                    stage: DeferredStage::Waiting,
                },
            ]),
        );
        panel.finish_deferred(0, false);
        let entry = &mut panel.deferred.get_mut(&0).unwrap()[0];
        assert_eq!(entry.stage, DeferredStage::Paused);
        assert!(matches!(&entry.input, Prompt::Attachments { content, .. } if content[0] == image));
        entry.stage = DeferredStage::Sending;
        panel.pause_deferred(0);
        panel.finish_deferred(0, true);
        assert_eq!(panel.deferred[&0][0].id, 2);
        assert_eq!(panel.deferred[&0][0].stage, DeferredStage::Paused);
        panel.finish_deferred(0, true);
        assert_eq!(panel.deferred[&0].len(), 1);
    }

    #[test]
    fn queue_acknowledgements_match_command_and_entry() {
        let enqueue = Action::Enqueue(Draft::default().submitted());
        for data in [json!({}), json!({"accepted": "true"})] {
            assert_eq!(enqueue.admission(response("queue_message", data)), None);
        }
        assert_eq!(
            enqueue.admission(response("prompt", json!({"accepted": true}))),
            None
        );
        let accepted = response("queue_message", json!({"accepted": true}));
        assert_eq!(
            enqueue.admission(accepted.clone()),
            Some(Ok(Admission::Complete))
        );
        assert_eq!(
            enqueue.receipt(OperationStatus::KnownResult {
                outcome: OperationOutcome::Succeeded {
                    value: json!(accepted)
                },
            }),
            Some(Ok(Admission::Complete))
        );
        let cancel = Action::Cancel {
            entry: "entry-a".into(),
            purpose: Cancellation::Remove,
        };
        assert_eq!(
            cancel.admission(response(
                "cancel_queued",
                json!({"entryId": "entry-b", "outcome": "cancelled"})
            )),
            None
        );
        assert!(matches!(
            cancel.admission(response(
                "cancel_queued",
                json!({"entryId": "entry-a", "outcome": "alreadyconsumed"})
            )),
            Some(Err(_))
        ));
        assert_eq!(
            Action::Resume.admission(response("resume_pending", json!({"resumed": false}))),
            Some(Ok(Admission::NothingToResume))
        );
    }

    #[test]
    fn resume_ignores_old_settlements_and_records_settlement_before_ack() {
        let mut panel = Panel::default();
        panel.requests.insert(
            0,
            Request {
                action: Action::Resume,
                stage: Stage::Sending,
                saw_activity: false,
                settled: false,
                checking: false,
            },
        );
        let mut frame = SessionFrame {
            session_id: "session".into(),
            history: Default::default(),
            message_page: Default::default(),
            projection: RunProjection::new("session"),
            access: None,
            dialogs: Vec::new(),
            pending_resume: true,
            event: "connection_online".into(),
            tool_call_id: None,
            observed_at: std::time::Instant::now(),
        };
        frame.projection.phase = RunPhase::Settled(SettlementOutcome::Interrupted);
        panel.observe(0, &frame);
        assert!(!panel.requests[&0].settled);
        frame.event = "agent_start".into();
        frame.projection.phase = RunPhase::Accepted;
        panel.observe(0, &frame);
        frame.event = "agent_settled".into();
        frame.projection.phase = RunPhase::Settled(SettlementOutcome::Completed);
        panel.observe(0, &frame);
        assert!(panel.requests[&0].settled);
    }
}
