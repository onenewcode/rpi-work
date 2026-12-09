//! Follow-up delivery and queue controls for the bound session.

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AnyElement, Context, Corner, Div, SharedString, Stateful, Window, div,
    prelude::*, px,
};
use gpui_component::{
    Icon, Sizable,
    button::{Button, ButtonVariants},
    menu::{DropdownMenu, PopupMenuItem},
};
use rpi_extcore::prompt::PromptBlock;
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

use super::{DraftKey, Shell, attachments::Attachment, message_attachments, rejected};
use crate::{
    data::SessionFrame,
    icons::icon,
    prompt::{Draft, SubmittedDraft},
};

#[derive(Clone, Copy)]
enum RowAction {
    Send,
    Edit,
    Remove,
}

impl RowAction {
    fn appearance(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Send => (
                "play",
                "立即发送\n当前轮结束后优先发送",
                "Send now\nSend first when the current turn ends",
            ),
            Self::Edit => ("pencil", "撤回编辑", "Withdraw and edit"),
            Self::Remove => ("x", "移除排队消息", "Remove queued message"),
        }
    }
}

enum Cancellation {
    Remove,
    Restore(QueuedMessage),
    SendNext(QueuedMessage),
}

enum Action {
    Enqueue(SubmittedDraft),
    Cancel {
        entry: String,
        purpose: Cancellation,
    },
    Resume,
}

impl Action {
    fn command(&self) -> &'static str {
        match self {
            Self::Enqueue(_) => "queue_message",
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
        let requires_acceptance = reply.success && matches!(self, Self::Enqueue(_));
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
                "alreadycleared" if !matches!(purpose, Cancellation::Remove) => {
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

// The native queue accepts text. Keep attachments with the local entry until
// its session admits the prompt or the user takes it back into the composer.
struct QueuedMessage {
    text: String,
    attachments: Vec<Attachment>,
}

impl QueuedMessage {
    fn from_node(item: &QueueItem) -> Option<Self> {
        if !can_take_node_item(item) {
            return None;
        }
        let content = node_item_content(item);
        let text = if !item.text.trim().is_empty() {
            item.text.clone()
        } else if let Some(text) = content.and_then(Value::as_str) {
            text.to_owned()
        } else {
            content
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|block| block["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n")
        };
        let attachments = content
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|block| block["type"] == "image")
            .map(message_attachments::draft_attachment)
            .collect::<Option<Vec<_>>>()?;
        Some(Self { text, attachments })
    }

    fn images(&self) -> impl Iterator<Item = (&str, &str)> {
        self.attachments
            .iter()
            .filter_map(|attachment| match &attachment.block {
                PromptBlock::Image { mime_type, data }
                    if message_attachments::image_format(mime_type).is_some()
                        && !data.is_empty() =>
                {
                    Some((mime_type.as_str(), data.as_str()))
                }
                _ => None,
            })
    }

    fn restore(&mut self, draft: &mut Draft) -> Result<(), String> {
        draft.try_add_attachments(&mut self.attachments)?;
        draft.input.append_paragraphs(&self.text);
        draft.attachment_notice = None;
        draft.notice = Some("排队消息已放回草稿。".into());
        Ok(())
    }
}

fn node_item_content(item: &QueueItem) -> Option<&Value> {
    let message = item.message.as_ref()?;
    message
        .get("content")
        .or_else(|| message.get("message")?.get("content"))
}

fn node_item_preview(item: &QueueItem) -> Option<&str> {
    queue_preview_line(&item.text).or_else(|| {
        let content = node_item_content(item)?;
        if let Some(text) = content.as_str() {
            queue_preview_line(text)
        } else {
            content
                .as_array()?
                .iter()
                .find_map(|block| queue_preview_line(block.get("text")?.as_str()?))
        }
    })
}

fn can_take_node_item(item: &QueueItem) -> bool {
    let Some(content) = node_item_content(item) else {
        return item.message.as_ref().is_none_or(Value::is_null) && !item.text.trim().is_empty();
    };
    if content.is_string() {
        return node_item_preview(item).is_some();
    }
    content.as_array().is_some_and(|blocks| {
        let mut image = false;
        blocks.iter().all(|block| match block["type"].as_str() {
            Some("text") => block["text"].is_string(),
            Some("image")
                if block["data"].as_str().is_some_and(|data| !data.is_empty())
                    && block["mimeType"]
                        .as_str()
                        .or_else(|| block["mediaType"].as_str())
                        .is_some() =>
            {
                image = true;
                true
            }
            _ => false,
        }) && (image || node_item_preview(item).is_some())
    })
}

struct DeferredPrompt {
    id: u64,
    message: QueuedMessage,
    label: String,
    priority: bool,
    stage: DeferredStage,
}

impl DeferredPrompt {
    fn send_feedback(&self, submitting: bool) -> Option<SendFeedback> {
        match (&self.stage, self.priority, submitting) {
            (DeferredStage::Waiting, true, _) => Some(SendFeedback::WaitingForTurn),
            (DeferredStage::Sending, true, true) => Some(SendFeedback::Sending),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SendFeedback {
    WaitingForTurn,
    Sending,
}

#[derive(Debug, PartialEq, Eq)]
enum DeferredStage {
    Waiting,
    Sending,
    Paused,
}

#[derive(Clone)]
enum QueueEntry {
    Node(String),
    Deferred(u64),
}

fn queue_preview_line(text: &str) -> Option<&str> {
    text.lines().map(str::trim).find(|line| !line.is_empty())
}

fn queued_images(content: &Value) -> impl Iterator<Item = (&str, &str)> {
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|block| {
            if block["type"] != "image" {
                return None;
            }
            let mime = block["mimeType"]
                .as_str()
                .or_else(|| block["mediaType"].as_str())?;
            let data = block["data"].as_str()?;
            (message_attachments::image_format(mime).is_some() && !data.is_empty())
                .then_some((mime, data))
        })
}

const MAX_DEFERRED_PROMPTS: usize = 8;

#[derive(Default)]
pub(super) struct Panel {
    deferred: HashMap<usize, VecDeque<DeferredPrompt>>,
    next_deferred_id: u64,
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
    fn node_item(&self, id: &str) -> Option<&QueueItem> {
        self.snapshot
            .as_ref()?
            .items
            .iter()
            .find(|item| item.entry_id == id)
    }

    fn entry_image(
        &self,
        index: usize,
        entry: &QueueEntry,
        ordinal: usize,
    ) -> Option<(&str, &str)> {
        match entry {
            QueueEntry::Node(id) => {
                queued_images(node_item_content(self.node_item(id)?)?).nth(ordinal)
            }
            QueueEntry::Deferred(id) => self
                .deferred
                .get(&index)?
                .iter()
                .find(|entry| entry.id == *id)?
                .message
                .images()
                .nth(ordinal),
        }
    }

    fn push_deferred(
        &mut self,
        index: usize,
        message: QueuedMessage,
        label: String,
        priority: bool,
        stage: DeferredStage,
    ) {
        self.next_deferred_id = self.next_deferred_id.wrapping_add(1);
        let entry = DeferredPrompt {
            id: self.next_deferred_id,
            message,
            label,
            priority,
            stage,
        };
        let queue = self.deferred.entry(index).or_default();
        if priority {
            let position = usize::from(
                queue
                    .front()
                    .is_some_and(|first| first.stage == DeferredStage::Sending),
            );
            queue.insert(position, entry);
        } else {
            queue.push_back(entry);
        }
    }

    fn prioritize(&mut self, index: usize, id: u64) -> bool {
        let Some(queue) = self.deferred.get_mut(&index) else {
            return false;
        };
        let Some(position) = queue
            .iter()
            .position(|entry| entry.id == id && entry.stage != DeferredStage::Sending)
        else {
            return false;
        };
        let mut entry = queue.remove(position).expect("queue position was checked");
        entry.priority = true;
        entry.stage = DeferredStage::Waiting;
        let position = usize::from(
            queue
                .front()
                .is_some_and(|first| first.stage == DeferredStage::Sending),
        );
        queue.insert(position, entry);
        true
    }

    fn take_deferred(&mut self, index: usize, position: usize) -> Option<DeferredPrompt> {
        let entries = self.deferred.get_mut(&index)?;
        let entry = entries.remove(position)?;
        if entries.is_empty() {
            self.deferred.remove(&index);
        } else if position == 0 && entry.stage == DeferredStage::Paused && !entries[0].priority {
            entries[0].stage = DeferredStage::Paused;
        }
        Some(entry)
    }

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

    fn recalling_to_send(&self, index: usize, id: &str) -> bool {
        self.requests.get(&index).is_some_and(|request| {
            matches!(request.stage, Stage::Sending)
                && matches!(
                    &request.action,
                    Action::Cancel {
                        entry,
                        purpose: Cancellation::SendNext(_),
                    } if entry == id
                )
        })
    }

    pub(super) fn pending_count(&self) -> Option<u64> {
        (!self.read_failed).then_some(self.snapshot.as_ref()?.count)
    }

    fn has_messages(&self, index: usize) -> bool {
        self.has_deferred(index)
            || self
                .snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.count > 0 || !snapshot.items.is_empty())
    }

    fn shows_panel(&self, index: usize) -> bool {
        self.has_messages(index) || self.read_failed || self.notice(index).is_some()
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
            && self.pending_text_question().is_none()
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
        if draft.attachments.is_empty()
            && !self.queue.has_deferred(index)
            && !self.composer_config.has_pending_choices(Some(index))
        {
            let action = Action::Enqueue(submitted);
            let payload = json!({"type":action.command(),"message":message,"deliverAs":"followUp"});
            self.start_queue_operation(index, action, payload, cx);
            return;
        }
        let result =
            if self.queue.deferred.get(&index).map_or(0, VecDeque::len) >= MAX_DEFERRED_PROMPTS {
                Err(self
                    .tr("本机后续消息已满。", "The desktop queue is full.")
                    .to_owned())
            } else {
                self.attachment_prompt(index, message.clone(), &draft.attachments)
            };
        if let Err(error) = result {
            self.drafts.entry(key).or_default().attachment_notice = Some(error);
            cx.notify();
            return;
        }
        let label = self.queued_label(&message);
        let message = QueuedMessage {
            text: message,
            attachments: draft.attachments.clone(),
        };
        self.queue
            .push_deferred(index, message, label, false, DeferredStage::Waiting);
        let draft = self.drafts.entry(key).or_default();
        draft.clear_submitted(submitted);
        draft.attachment_notice = None;
        self.queue.notices.remove(&index);
        if let Some(storage) = &mut self.draft_storage {
            storage.persist(key, &self.drafts, &self.queue);
        }
        cx.notify();
    }

    fn queued_label(&self, text: &str) -> String {
        queue_preview_line(text)
            .unwrap_or_else(|| self.tr("附件", "Attachments"))
            .to_owned()
    }

    pub(super) fn send_deferred_prompt(&mut self, cx: &mut Context<Self>) {
        self.apply_pending_config(cx);
        let Some(index) = self.session else { return };
        let Some(entry) = self
            .queue
            .deferred
            .get(&index)
            .and_then(VecDeque::front)
            .filter(|entry| entry.stage == DeferredStage::Waiting)
        else {
            return;
        };
        let controls = self.session_controls();
        if !controls.send
            || (!entry.priority
                && ((controls.resume_pending.is_some()
                    && !self.queue.skipped_resume.contains(&index))
                    || (controls.queue_read
                        && (self.queue.read.is_some() || self.queue.pending_count() != Some(0)))))
        {
            return;
        }
        // A priority entry is an explicit new prompt. Normal follow-ups still
        // respect the node's queue and the option to resume a stopped run.
        let input = self.attachment_prompt(
            index,
            entry.message.text.clone(),
            &entry.message.attachments,
        );
        let entry = self
            .queue
            .deferred
            .get_mut(&index)
            .and_then(VecDeque::front_mut)
            .expect("queue head was checked");
        match input {
            Ok(input) => {
                entry.stage = DeferredStage::Sending;
                self.submit_prompt(index, input, false, cx);
            }
            Err(error) => {
                entry.stage = DeferredStage::Paused;
                self.queue.notices.insert(index, error);
                cx.notify();
            }
        }
    }

    fn deferred_row_action(
        &mut self,
        index: usize,
        id: u64,
        action: RowAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.session != Some(index) {
            return;
        }
        if matches!(action, RowAction::Send) {
            if self.queue.prioritize(index, id) {
                self.queue.clear_notice(index);
                self.send_deferred_prompt(cx);
                cx.notify();
            }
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
        if matches!(action, RowAction::Edit) {
            let key = DraftKey::Session(index);
            let draft = self.drafts.entry(key).or_default();
            if let Err(error) = entries[position].message.restore(draft) {
                self.queue.notices.insert(index, error);
                cx.notify();
                return;
            }
            self.focus_composer(window);
            if let Some(storage) = &mut self.draft_storage {
                storage.persist(key, &self.drafts, &self.queue);
            }
        }
        self.queue.take_deferred(index, position);
        self.queue.clear_notice(index);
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

    fn queue_row_action(
        &mut self,
        index: usize,
        entry: QueueEntry,
        action: RowAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = match entry {
            QueueEntry::Deferred(id) => {
                self.deferred_row_action(index, id, action, window, cx);
                return;
            }
            QueueEntry::Node(id) => id,
        };
        let controls = self.session_controls();
        let Some(item) = self.queue.node_item(&id).filter(|item| {
            self.session == Some(index) && self.queued_row_available(index, item, &controls)
        }) else {
            return;
        };
        let purpose = match action {
            RowAction::Remove => Cancellation::Remove,
            RowAction::Edit | RowAction::Send => {
                let Some(message) = QueuedMessage::from_node(item) else {
                    return;
                };
                if matches!(action, RowAction::Edit) {
                    self.focus_composer(window);
                    Cancellation::Restore(message)
                } else {
                    Cancellation::SendNext(message)
                }
            }
        };
        self.cancel_queued(index, id, purpose, cx);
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
                    match purpose {
                        Cancellation::Restore(mut message) => {
                            let key = DraftKey::Session(index);
                            match message.restore(self.drafts.entry(key).or_default()) {
                                Ok(()) => {
                                    if let Some(storage) = &mut self.draft_storage {
                                        storage.persist(key, &self.drafts, &self.queue);
                                    }
                                }
                                Err(error) => {
                                    let label = self.queued_label(&message.text);
                                    self.queue.push_deferred(
                                        index,
                                        message,
                                        label,
                                        true,
                                        DeferredStage::Paused,
                                    );
                                    self.queue.notices.insert(
                                        index,
                                        format!("已撤回到本机队列，暂时无法放回草稿。{error}"),
                                    );
                                }
                            }
                        }
                        Cancellation::SendNext(message) => {
                            let label = self.queued_label(&message.text);
                            self.queue.push_deferred(
                                index,
                                message,
                                label,
                                true,
                                DeferredStage::Waiting,
                            );
                        }
                        Cancellation::Remove => {}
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
                self.queue.notices.insert(index, error);
            }
        }
        if self.session == Some(index) {
            self.refresh_queue(cx);
            self.send_deferred_prompt(cx);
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
        entry: QueueEntry,
        action: RowAction,
        enabled: bool,
        feedback: Option<SendFeedback>,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let palette = self.palette;
        let (shape, chinese, english) = action.appearance();
        let label = match feedback {
            Some(SendFeedback::WaitingForTurn) => {
                self.tr("等待下一轮发送", "Sending on the next turn")
            }
            Some(SendFeedback::Sending) => self.tr("正在发送", "Sending"),
            None => self.tr(chinese, english),
        };
        let button = div()
            .id(shape)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(28.0))
            .rounded(px(6.0))
            .when(feedback.is_some(), |button| {
                button.child(icon("spinner", 15.0, palette.muted).with_animation(
                    "queue-send-spinner",
                    Animation::new(Duration::from_millis(900)).repeat(),
                    |ring, progress| {
                        ring.with_transformation(gpui::Transformation::rotate(gpui::radians(
                            progress * std::f32::consts::TAU,
                        )))
                    },
                ))
            })
            .when(feedback.is_none(), |button| {
                button.child(icon(
                    shape,
                    15.0,
                    if enabled { palette.muted } else { palette.line },
                ))
            })
            .when(enabled, |button| {
                button
                    .cursor_pointer()
                    .tab_index(0)
                    .hover(move |style| style.bg(palette.hover))
                    .focus(|style| style.bg(palette.hover))
                    .on_click(cx.listener(move |shell, _, window, cx| {
                        shell.queue_row_action(index, entry.clone(), action, window, cx);
                    }))
            });
        self.navigation_tooltip(button, label)
    }

    fn preview_queued_image(
        &self,
        index: usize,
        entry: QueueEntry,
        ordinal: usize,
        label: String,
        cx: &mut Context<Self>,
    ) {
        if self.session != Some(index) {
            return;
        }
        let Some((mime, data)) = self.queue.entry_image(index, &entry, ordinal) else {
            return;
        };
        Self::preview_encoded_image(
            label,
            mime,
            data.to_owned(),
            move |shell| {
                shell.session == Some(index)
                    && shell.queue.entry_image(index, &entry, ordinal).is_some()
            },
            cx,
        );
    }

    fn queue_image_button(
        &self,
        index: usize,
        entry: QueueEntry,
        count: usize,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let label = self.tr("预览图片", "Preview image");
        let keyboard = self.navigation_keyboard_enabled() && self.overlay.is_none();
        match count {
            0 => None,
            1 => Some(
                self.navigation_tooltip(
                    self.navigation_control(
                        self.icon_button("preview-queued-image", "image", 26.0),
                        keyboard,
                    )
                    .on_click(cx.listener(move |shell, _, _, cx| {
                        shell.preview_queued_image(index, entry.clone(), 0, label.into(), cx);
                    })),
                    label,
                )
                .into_any_element(),
            ),
            _ => {
                let shell = cx.weak_entity();
                let image = self.tr("图片", "Image");
                Some(
                    Button::new("preview-queued-images")
                        .icon(Icon::empty().path("image"))
                        .tooltip(self.tr("预览图片", "Preview images"))
                        .tab_stop(keyboard)
                        .ghost()
                        .xsmall()
                        .compact()
                        .dropdown_menu_with_anchor(Corner::TopLeft, move |menu, _, _| {
                            (0..count).fold(menu, |menu, ordinal| {
                                let shell = shell.clone();
                                let entry = entry.clone();
                                let label = format!("{image} {}", ordinal + 1);
                                menu.item(PopupMenuItem::new(label.clone()).on_click(
                                    move |_, _, cx| {
                                        let _ = shell.update(cx, |shell, cx| {
                                            shell.preview_queued_image(
                                                index,
                                                entry.clone(),
                                                ordinal,
                                                label.clone(),
                                                cx,
                                            );
                                        });
                                    },
                                ))
                            })
                        })
                        .into_any_element(),
                )
            }
        }
    }

    fn deferred_queue_row(
        &self,
        index: usize,
        entry: &DeferredPrompt,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let palette = self.palette;
        let id = entry.id;
        let target = QueueEntry::Deferred(id);
        let preview =
            self.queue_image_button(index, target.clone(), entry.message.images().count(), cx);
        let show_attachment_icon = preview.is_none() && !entry.message.attachments.is_empty();
        let available = entry.stage != DeferredStage::Sending;
        let feedback = entry.send_feedback(
            self.drafts
                .get(&DraftKey::Session(index))
                .is_some_and(|draft| draft.pending().submitting),
        );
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
            .children(preview)
            .when(show_attachment_icon, |row| {
                row.child(icon("paperclip", 14.0, palette.muted))
            })
            .child(
                self.text(entry.label.clone(), 13.0, palette.text)
                    .flex_1()
                    .min_w_0()
                    .line_clamp(1)
                    .truncate(),
            )
            .when(
                entry.priority && entry.stage == DeferredStage::Waiting,
                |row| {
                    row.child(
                        self.text(self.tr("下一轮", "Next turn"), 11.0, palette.muted)
                            .flex_none(),
                    )
                },
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(2.0))
                    .child(self.queue_row_button(
                        index,
                        target.clone(),
                        RowAction::Send,
                        available,
                        feedback,
                        cx,
                    ))
                    .child(self.queue_row_button(
                        index,
                        target.clone(),
                        RowAction::Edit,
                        available,
                        None,
                        cx,
                    ))
                    .child(self.queue_row_button(
                        index,
                        target,
                        RowAction::Remove,
                        available,
                        None,
                        cx,
                    )),
            )
    }

    pub(super) fn resume_run_button(
        &self,
        controls: &SessionControls,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Stateful<Div>> {
        let index = self.session?;
        let enabled = controls.resume_pending?;
        if self.queue.skipped_resume.contains(&index) {
            return None;
        }
        let hover = self.palette.hover;
        Some(
            self.button("resume-run", self.tr("继续运行", "Resume Run"))
                .when(enabled, |button| {
                    button
                        .tab_index(0)
                        .focus(move |button| button.bg(hover))
                        .on_click(cx.listener(move |shell, _, _, cx| shell.resume_queue(index, cx)))
                }),
        )
    }

    pub(super) fn queue_panel(&self, controls: &SessionControls, cx: &mut Context<Self>) -> Div {
        let panel = div().flex().flex_col();
        let Some(index) = self.session.filter(|index| self.queue.shows_panel(*index)) else {
            return panel;
        };
        let snapshot = self.queue.snapshot.as_ref();
        let deferred = self.queue.deferred.get(&index);
        let count = snapshot
            .map_or(0, |snapshot| snapshot.count)
            .saturating_add(deferred.map_or(0, |queue| queue.len() as u64));
        let non_text = self.tr("非文本消息", "Non-text message");
        let first = deferred
            .and_then(VecDeque::front)
            .filter(|entry| entry.priority)
            .map(|entry| entry.label.as_str())
            .or_else(|| {
                snapshot
                    .and_then(|snapshot| snapshot.items.first())
                    .map(|item| node_item_preview(item).unwrap_or(non_text))
            })
            .or_else(|| {
                deferred
                    .and_then(VecDeque::front)
                    .map(|entry| entry.label.as_str())
            });
        let notice = self.queue.notice(index);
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
                            .line_clamp(1)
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
            header.when(count > 0, |header| {
                header.child(heading.min_h(px(28.0)).px_2())
            })
        };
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
                            deferred
                                .into_iter()
                                .flatten()
                                .filter(|entry| entry.priority)
                                .map(|entry| self.deferred_queue_row(index, entry, cx)),
                        )
                        .children(
                            snapshot
                                .into_iter()
                                .flat_map(|snapshot| &snapshot.items)
                                .map(|item| {
                                    let available =
                                        self.queued_row_available(index, item, controls);
                                    let editable = available && can_take_node_item(item);
                                    let feedback = self
                                        .queue
                                        .recalling_to_send(index, &item.entry_id)
                                        .then_some(SendFeedback::Sending);
                                    let text = node_item_preview(item).unwrap_or(non_text);
                                    let entry = QueueEntry::Node(item.entry_id.clone());
                                    div()
                                        .id(SharedString::from(format!(
                                            "queue-entry:{}",
                                            item.entry_id
                                        )))
                                        .flex()
                                        .w_full()
                                        .min_h(px(34.0))
                                        .items_center()
                                        .gap_2()
                                        .pl_2()
                                        .pr_1()
                                        .rounded(px(6.0))
                                        .bg(palette.bg)
                                        .children(self.queue_image_button(
                                            index,
                                            entry.clone(),
                                            node_item_content(item).map_or(0, |content| {
                                                queued_images(content).count()
                                            }),
                                            cx,
                                        ))
                                        .child(
                                            self.text(text.to_owned(), 13.0, palette.text)
                                                .flex_1()
                                                .min_w_0()
                                                .line_clamp(1)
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
                                                    entry.clone(),
                                                    RowAction::Send,
                                                    editable,
                                                    feedback,
                                                    cx,
                                                ))
                                                .child(self.queue_row_button(
                                                    index,
                                                    entry.clone(),
                                                    RowAction::Edit,
                                                    editable,
                                                    None,
                                                    cx,
                                                ))
                                                .child(self.queue_row_button(
                                                    index,
                                                    entry,
                                                    RowAction::Remove,
                                                    available,
                                                    None,
                                                    cx,
                                                )),
                                        )
                                }),
                        )
                        .children(
                            deferred
                                .into_iter()
                                .flatten()
                                .filter(|entry| !entry.priority)
                                .map(|entry| self.deferred_queue_row(index, entry, cx)),
                        ),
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
    fn an_empty_queue_hides_the_panel_and_reappears_for_messages_or_read_errors() {
        let mut panel = Panel {
            snapshot: Some(QueueSnapshot {
                count: 0,
                items: vec![],
            }),
            ..Panel::default()
        };
        assert!(!panel.shows_panel(0));

        panel.snapshot.as_mut().unwrap().count = 1;
        assert!(panel.shows_panel(0));
        panel.snapshot.as_mut().unwrap().count = 0;
        assert!(!panel.shows_panel(0));

        panel.read_failed = true;
        assert!(panel.shows_panel(0));
        panel.read_failed = false;
        panel.push_deferred(
            0,
            QueuedMessage {
                text: "later".into(),
                attachments: vec![],
            },
            "later".into(),
            false,
            DeferredStage::Waiting,
        );
        assert!(panel.shows_panel(0));
        panel.take_deferred(0, 0);
        assert!(!panel.shows_panel(0));
    }

    #[test]
    fn queue_preview_skips_blank_lines_and_uses_one_line() {
        assert_eq!(
            queue_preview_line("\n \t\r\n 第一行 \r\n第二行"),
            Some("第一行")
        );
        assert_eq!(queue_preview_line("\n \t\n"), None);
    }

    #[test]
    fn queued_preview_lists_only_supported_images_in_message_order() {
        let content = json!([
            {"type": "text", "text": "Two screenshots"},
            {"type": "image", "mimeType": "image/png", "data": "first"},
            {"type": "image", "mimeType": "image/webp", "data": ""},
            {"type": "image", "mimeType": "image/svg+xml", "data": "unsupported"},
            {"type": "image", "mediaType": "image/jpeg", "data": "second"},
        ]);
        let images: Vec<_> = queued_images(&content).collect();
        assert_eq!(images, [("image/png", "first"), ("image/jpeg", "second")]);
    }

    #[test]
    fn deferred_prompt_keeps_its_picture_until_the_node_accepts_it() {
        let mut panel = Panel::default();
        let image = Attachment::inline(
            "Screenshot.png".into(),
            PromptBlock::Image {
                mime_type: "image/png".into(),
                data: "fixture".into(),
            },
        );
        panel.push_deferred(
            0,
            QueuedMessage {
                text: String::new(),
                attachments: vec![image],
            },
            "Screenshot".into(),
            false,
            DeferredStage::Sending,
        );
        panel.push_deferred(
            0,
            QueuedMessage {
                text: "Next message".into(),
                attachments: vec![],
            },
            "Next message".into(),
            false,
            DeferredStage::Waiting,
        );
        panel.finish_deferred(0, false);
        let entry = &mut panel.deferred.get_mut(&0).unwrap()[0];
        assert_eq!(entry.stage, DeferredStage::Paused);
        assert_eq!(
            entry.message.images().next(),
            Some(("image/png", "fixture"))
        );
        entry.stage = DeferredStage::Sending;
        panel.pause_deferred(0);
        panel.finish_deferred(0, true);
        assert_eq!(panel.deferred[&0][0].id, 2);
        assert_eq!(panel.deferred[&0][0].stage, DeferredStage::Paused);
        panel.finish_deferred(0, true);
        assert_eq!(panel.deferred[&0].len(), 1);
    }

    #[test]
    fn node_withdrawal_restores_nested_text_and_images_after_cancel() {
        use base64::{Engine, engine::general_purpose::STANDARD};
        let mut png = Vec::new();
        image::ImageEncoder::write_image(
            image::codecs::png::PngEncoder::new(&mut png),
            &[20, 40, 60, 255],
            1,
            1,
            image::ExtendedColorType::Rgba8,
        )
        .unwrap();
        let item: QueueItem = serde_json::from_value(json!({
            "entryId":"q", "queue":"followUp", "text":"", "status":"queued",
            "message":{"type":"message", "message":{"role":"user", "content":[
                {"type":"text", "text":"Queued text"},
                {"type":"image", "mimeType":"image/png", "data":STANDARD.encode(png)}
            ]}}
        }))
        .unwrap();
        let message = QueuedMessage::from_node(&item).unwrap();
        assert_eq!(node_item_preview(&item), Some("Queued text"));
        let action = Action::Cancel {
            entry: item.entry_id,
            purpose: Cancellation::Restore(message),
        };
        for outcome in ["alreadyconsumed", "alreadycleared"] {
            assert!(matches!(
                action.admission(response(
                    "cancel_queued",
                    json!({"entryId":"q", "outcome":outcome})
                )),
                Some(Err(_))
            ));
        }
        assert_eq!(
            action.admission(response(
                "cancel_queued",
                json!({"entryId":"q", "outcome":"cancelled"})
            )),
            Some(Ok(Admission::Complete))
        );
        let Action::Cancel {
            purpose: Cancellation::Restore(mut message),
            ..
        } = action
        else {
            unreachable!()
        };
        let mut draft = Draft::default();
        draft.input.replace(None, "Existing draft");
        message.restore(&mut draft).unwrap();
        assert_eq!(draft.input.text, "Existing draft\n\nQueued text");
        assert_eq!(draft.attachments.len(), 1);
    }

    #[test]
    fn next_turn_priority_keeps_inflight_head_and_reorders_waiting_messages() {
        let mut panel = Panel::default();
        for (text, stage) in [
            ("In flight", DeferredStage::Sending),
            ("First", DeferredStage::Waiting),
            ("Selected", DeferredStage::Paused),
        ] {
            panel.push_deferred(
                0,
                QueuedMessage {
                    text: text.into(),
                    attachments: vec![],
                },
                text.into(),
                false,
                stage,
            );
        }
        assert!(!panel.prioritize(0, 1));
        assert!(panel.prioritize(0, 3));
        assert_eq!(
            panel.deferred[&0]
                .iter()
                .map(|entry| entry.id)
                .collect::<Vec<_>>(),
            [1, 3, 2]
        );
        panel.finish_deferred(0, true);
        let priority = &mut panel.deferred.get_mut(&0).unwrap()[0];
        assert!(priority.priority);
        assert_eq!(priority.stage, DeferredStage::Waiting);
        assert_eq!(
            priority.send_feedback(false),
            Some(SendFeedback::WaitingForTurn)
        );
        priority.stage = DeferredStage::Sending;
        assert_eq!(priority.send_feedback(true), Some(SendFeedback::Sending));
        assert_eq!(priority.send_feedback(false), None);
        panel.finish_deferred(0, false);
        assert_eq!(panel.deferred[&0][0].send_feedback(false), None);
        assert_eq!(panel.deferred[&0][1].send_feedback(false), None);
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
            compaction_active: None,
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
