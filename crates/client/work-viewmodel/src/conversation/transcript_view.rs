//! Read-only conversation presentation; execution remains in the SDK projection.
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use serde::Serialize;
use serde_json::Value;
use work_core::api::events::{
    assistant_failure, content_text, has_image_content, is_visible_goal_message,
};
use work_core::{ConnectionState, MessageBlock, RunPhase, SettlementOutcome, ToolStatus};

use crate::session_controls::PendingRequests;
use crate::transcript::{OrderedRow, RowSource, history_id, message_id};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationView {
    pub observation: &'static str,
    pub observation_tone: &'static str,
    pub parts: Vec<Part>,
}
#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Part {
    Message {
        key: String,
        #[serde(rename = "readingKey", skip_serializing_if = "Option::is_none")]
        reading_key: Option<String>,
        #[serde(rename = "forkEntryId", skip_serializing_if = "Option::is_none")]
        fork_entry_id: Option<String>,
        #[serde(rename = "ratingEntryId", skip_serializing_if = "Option::is_none")]
        rating_entry_id: Option<String>,
        role: &'static str,
        text: String,
        #[serde(skip)]
        attachments: Vec<ContentRef>,
    },
    Goal {
        key: String,
        #[serde(rename = "readingKey", skip_serializing_if = "Option::is_none")]
        reading_key: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        iteration: Option<u64>,
        text: String,
    },
    Failure {
        key: String,
        detail: String,
    },
    Activity {
        key: String,
        label: &'static str,
        collapsed: bool,
        attention: bool,
        items: Vec<ActivityItem>,
    },
}
#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ActivityItem {
    Tool {
        key: String,
        block: ToolView,
    },
    Note {
        key: String,
        label: &'static str,
        text: String,
    },
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolView {
    pub id: String,
    pub name: String,
    pub arguments: String,
    #[serde(skip)]
    argument_source: Option<ContentRef>,
    pub output: String,
    pub status: &'static str,
    pub status_label: &'static str,
    #[serde(skip)]
    pub result_message: Option<usize>,
    #[serde(skip)]
    pub attachments: Vec<ContentRef>,
}

impl ToolView {
    pub fn display_arguments<'a>(&'a self, history: &'a [Value]) -> Cow<'a, str> {
        self.argument_source
            .and_then(|source| source.get(history))
            .map_or(Cow::Borrowed(self.arguments.as_str()), tool_arguments)
    }
}

fn tool_arguments(block: &Value) -> Cow<'_, str> {
    match block.get("arguments").or_else(|| block.get("input")) {
        Some(Value::String(text)) => Cow::Borrowed(text),
        Some(value) => Cow::Owned(value.to_string()),
        None => Cow::Borrowed(""),
    }
}

/// A presentation-only reference to a top-level content block in history.
#[derive(Clone, Copy)]
pub struct ContentRef {
    message: usize,
    block: Option<usize>,
}

impl ContentRef {
    #[must_use]
    pub fn get(self, history: &[Value]) -> Option<&Value> {
        let content = history.get(self.message)?.get("content")?;
        match self.block {
            Some(index) => content.get(index),
            None => Some(content),
        }
    }
}

type AttachmentFilter = fn(&Value, &str) -> bool;

#[derive(Clone, Copy, Default)]
struct PresentationOptions {
    attachment: Option<AttachmentFilter>,
    defer_tool_arguments: bool,
}

impl ActivityItem {
    fn key(&self) -> &str {
        match self {
            Self::Tool { key, .. } | Self::Note { key, .. } => key,
        }
    }
}

/// Group adjacent activity only, never claim that a display group is a run.
/// Completed tools alone cannot collapse a still-running or uncertain request.
#[must_use]
pub fn present(
    rows: &[OrderedRow],
    history: &[Value],
    blocks: &[MessageBlock],
    phase: Option<&RunPhase>,
    connection: Option<&ConnectionState>,
    pending: PendingRequests,
) -> ConversationView {
    present_with_attachments(rows, history, blocks, phase, connection, pending, None)
}

/// Allow a renderer to claim specific content blocks without serializing their payloads.
#[must_use]
pub fn present_with_attachments(
    rows: &[OrderedRow],
    history: &[Value],
    blocks: &[MessageBlock],
    phase: Option<&RunPhase>,
    connection: Option<&ConnectionState>,
    pending: PendingRequests,
    attachment: Option<AttachmentFilter>,
) -> ConversationView {
    present_conversation(
        rows,
        history,
        blocks,
        phase,
        connection,
        pending,
        PresentationOptions {
            attachment,
            ..PresentationOptions::default()
        },
    )
}

/// Keep historical tool arguments in the supplied history until a card displays them.
/// Consumers must resolve them against the same history used to present the rows.
#[must_use]
pub fn present_with_history_refs(
    rows: &[OrderedRow],
    history: &[Value],
    blocks: &[MessageBlock],
    phase: Option<&RunPhase>,
    connection: Option<&ConnectionState>,
    pending: PendingRequests,
    attachment: AttachmentFilter,
) -> ConversationView {
    present_conversation(
        rows,
        history,
        blocks,
        phase,
        connection,
        pending,
        PresentationOptions {
            attachment: Some(attachment),
            defer_tool_arguments: true,
        },
    )
}

fn present_conversation(
    rows: &[OrderedRow],
    history: &[Value],
    blocks: &[MessageBlock],
    phase: Option<&RunPhase>,
    connection: Option<&ConnectionState>,
    pending: PendingRequests,
    options: PresentationOptions,
) -> ConversationView {
    let (observation, observation_tone, collapsed) = observation(phase, connection, pending);
    let results: HashMap<_, _> = history
        .iter()
        .enumerate()
        .filter(|(_, message)| {
            matches!(
                message.get("role").and_then(Value::as_str),
                Some("tool" | "toolResult" | "tool_result")
            )
        })
        .filter_map(|(index, message)| {
            Some((message.get("toolCallId")?.as_str()?, (index, message)))
        })
        .collect();
    let mut builder = Builder {
        live_tools: blocks
            .iter()
            .filter_map(|block| match block {
                MessageBlock::ToolCall {
                    id,
                    name,
                    output,
                    status,
                    ..
                } => Some((id.as_str(), (name.as_str(), output.as_str(), status))),
                _ => None,
            })
            .collect(),
        parts: Vec::new(),
        activity: Vec::new(),
        seen_tools: HashSet::new(),
        collapsed,
        streaming_tail: false,
        attachment: options.attachment,
        defer_tool_arguments: options.defer_tool_arguments,
    };
    for (index, row) in rows.iter().enumerate() {
        builder.streaming_tail = index + 1 == rows.len() && phase == Some(&RunPhase::Text);
        match row.source {
            RowSource::History(index) => {
                if let Some(message) = history.get(index) {
                    builder.history(message, index, row.key, &results);
                }
            }
            RowSource::Projection(index) => {
                if let Some(block) = blocks.get(index) {
                    builder.block(block, row.key);
                }
            }
        }
    }
    builder.flush();
    ConversationView {
        observation,
        observation_tone,
        parts: builder.parts,
    }
}

fn observation(
    phase: Option<&RunPhase>,
    connection: Option<&ConnectionState>,
    pending: PendingRequests,
) -> (&'static str, &'static str, bool) {
    if connection.is_some_and(|value| *value != ConnectionState::Online) {
        return ("连接恢复中，等待新观察", "warning", false);
    }
    if pending.uncertain {
        return ("请求结果尚未核实", "warning", false);
    }
    if pending.configuring {
        return ("正在核对会话配置", "active", false);
    }
    if pending.submitting || pending.awaiting_reply || pending.cancelling {
        return ("请求尚待运行结算观察", "active", false);
    }
    let (label, tone) = match phase {
        None => ("尚无运行阶段观察", "muted"),
        Some(RunPhase::Ready) => ("会话就绪", "muted"),
        Some(RunPhase::Accepted | RunPhase::Preparing | RunPhase::Text | RunPhase::Tool) => {
            ("运行中", "active")
        }
        Some(RunPhase::AwaitingInput) => ("等待输入", "warning"),
        Some(RunPhase::AwaitingSettlement) => ("等待结算", "active"),
        Some(RunPhase::Cancelling) => ("停止请求处理中", "warning"),
        Some(RunPhase::Settled(outcome)) => match outcome {
            SettlementOutcome::Completed => ("已完成", "success"),
            SettlementOutcome::Failed => ("运行失败", "danger"),
            SettlementOutcome::Interrupted => ("已中断", "warning"),
            SettlementOutcome::Suspended => ("已挂起", "warning"),
            SettlementOutcome::Compacted => ("已压缩", "muted"),
            SettlementOutcome::Declined => ("已拒绝", "warning"),
            SettlementOutcome::Unknown(_) => ("结算结果未知", "warning"),
        },
    };
    (
        label,
        tone,
        matches!(phase, Some(RunPhase::Settled(SettlementOutcome::Completed))),
    )
}

// Some model endpoints send an explicit leading reasoning block in the text channel.
// Limit the fallback to that position so Markdown examples keep their literal tags.
fn tagged_reasoning(text: &str, streaming: bool) -> Option<(&str, &str)> {
    let first_line = text.trim_start_matches(['\r', '\n']);
    let tagged = first_line.trim_start_matches(' ');
    if first_line.len() - tagged.len() >= 4 {
        return None;
    }
    for (open, close) in [
        ("<think>", "</think>"),
        ("<thinking>", "</thinking>"),
        ("<reasoning>", "</reasoning>"),
    ] {
        if let Some(rest) = tagged.strip_prefix(open) {
            if let Some((reasoning, answer)) = rest.split_once(close) {
                return Some((reasoning.trim(), answer.trim_start_matches(['\r', '\n'])));
            }
            let reasoning = rest
                .rfind('<')
                .filter(|&index| streaming && close.starts_with(&rest[index..]))
                .map_or(rest, |index| &rest[..index]);
            return Some((reasoning.trim(), ""));
        }
        if streaming && !tagged.is_empty() && open.starts_with(tagged) {
            return Some(("", ""));
        }
    }
    None
}

struct Builder<'a> {
    live_tools: HashMap<&'a str, (&'a str, &'a str, &'a ToolStatus)>,
    parts: Vec<Part>,
    activity: Vec<ActivityItem>,
    seen_tools: HashSet<String>,
    collapsed: bool,
    streaming_tail: bool,
    attachment: Option<AttachmentFilter>,
    defer_tool_arguments: bool,
}
fn goal_objective(text: &str) -> Option<&str> {
    let (_, body) = text.split_once("\n<goal_objective>\n")?;
    let (objective, guard) = body.split_once("\n</goal_objective>\n\n<goal_id>\n")?;
    let (id, instructions) = guard.split_once("\n</goal_id>\n")?;
    let has_rules = instructions.starts_with("\nGoal-mode rules:\n")
        || instructions.contains("\n\nGoal-mode rules:\n");
    (!id.trim().is_empty() && has_rules).then_some(objective.trim())
}

fn legacy_goal_iteration(text: &str) -> Option<u64> {
    let heading = text.split_once("\n\n")?.0;
    match heading {
        "Work on the active goal until it is complete." => Some(1),
        "The completion claim for the active goal was reviewed by an external verifier and rejected. Keep working on the same goal; do not narrow the objective to make the rejection go away."
        | "The goal was waiting for an external event and the user resumed it. Recheck that external state before continuing."
        | "The active goal objective was updated and supersedes every previous objective. Do not keep working on work that only served the previous objective." => {
            Some(0)
        }
        heading
            if heading
                .strip_prefix("The user explicitly resumed the ")
                .and_then(|rest| rest.strip_suffix(" goal. Continue working toward it."))
                .is_some_and(|status| {
                    matches!(
                        status,
                        "paused" | "blocked" | "waiting" | "usage_limited" | "budget_limited"
                    )
                }) =>
        {
            Some(0)
        }
        heading => heading
            .strip_prefix(
                "Continue the active goal until it is complete. This is automatic continuation #",
            )?
            .strip_suffix("; the full objective persists across turns.")?
            .parse()
            .ok(),
    }
}

fn unescape_goal_objective(objective: &str) -> String {
    objective
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

impl Builder<'_> {
    fn goal(&mut self, message: &Value, key: u64) -> bool {
        let content = &message["content"];
        let (iteration, text) = if is_visible_goal_message(message) {
            let details = &message["data"]["details"];
            let iteration = details["status"]
                .is_null()
                .then(|| details["iteration"].as_u64())
                .flatten();
            let source = content_text(content);
            match goal_objective(&source) {
                Some(objective) => (
                    iteration.or_else(|| legacy_goal_iteration(&source)),
                    unescape_goal_objective(objective),
                ),
                None if iteration.is_some() => (
                    iteration,
                    details["title"].as_str().unwrap_or_default().to_owned(),
                ),
                None => (None, source),
            }
        } else {
            // Older rpi-goal versions stored generated turns as user text.
            // Require the full prompt shape and never reinterpret attached content.
            let source = content
                .as_str()
                .or_else(|| match content.as_array()?.as_slice() {
                    [block] if block["type"] == "text" => block["text"].as_str(),
                    _ => None,
                });
            let Some((iteration, objective)) = source
                .filter(|_| {
                    message
                        .get("role")
                        .or_else(|| message.get("kind"))
                        .and_then(Value::as_str)
                        == Some("user")
                })
                .and_then(|source| Some((legacy_goal_iteration(source)?, goal_objective(source)?)))
            else {
                return false;
            };
            (Some(iteration), unescape_goal_objective(objective))
        };
        if iteration.is_some() || !text.trim().is_empty() {
            self.flush();
            self.parts.push(Part::Goal {
                key: format!("goal/row/{key}"),
                reading_key: work_client::canonical_entry_id(message)
                    .map(|id| format!("goal/{id}")),
                iteration,
                text,
            });
        }
        true
    }

    fn attachment_refs(&self, content: &Value, message: usize, role: &str) -> Vec<ContentRef> {
        let Some(claim) = self.attachment else {
            return Vec::new();
        };
        match content {
            Value::Array(blocks) => blocks
                .iter()
                .enumerate()
                .filter(|(_, value)| claim(value, role))
                .map(|(block, _)| ContentRef {
                    message,
                    block: Some(block),
                })
                .collect(),
            value if claim(value, role) => vec![ContentRef {
                message,
                block: None,
            }],
            _ => Vec::new(),
        }
    }

    fn public_text(&self, content: &Value, role: &str) -> String {
        match self.attachment {
            Some(claim) if claim(content, role) => String::new(),
            Some(claim) if content.is_array() => content
                .as_array()
                .into_iter()
                .flatten()
                .filter(|value| !claim(value, role))
                .map(content_text)
                .collect(),
            _ => content_text(content),
        }
    }

    fn flush(&mut self) {
        if let Some(first) = self.activity.first() {
            let anchor = self
                .activity
                .iter()
                .find(|item| matches!(item, ActivityItem::Tool { .. }))
                .unwrap_or(first);
            let attention = self.activity.iter().any(|item| matches!(item, ActivityItem::Tool { block, .. } if block.status != "completed"));
            self.parts.push(Part::Activity {
                key: format!("activity/{}", anchor.key()),
                label: "工具与思考过程",
                collapsed: self.collapsed && !attention,
                attention,
                items: std::mem::take(&mut self.activity),
            });
        }
    }
    fn text(
        &mut self,
        key: String,
        reading_key: Option<String>,
        fork_entry_id: Option<&str>,
        role: &'static str,
        mut text: String,
        attachments: Vec<ContentRef>,
    ) {
        if role == "assistant"
            && let Some((reasoning, answer)) = tagged_reasoning(&text, self.streaming_tail)
        {
            if !reasoning.is_empty() {
                self.activity.push(ActivityItem::Note {
                    key: format!("{key}/thinking"),
                    label: "思考过程",
                    text: reasoning.to_owned(),
                });
            }
            let answer_start = text.len() - answer.len();
            text.drain(..answer_start);
        }
        if !text.trim().is_empty() || !attachments.is_empty() {
            self.flush();
            self.parts.push(Part::Message {
                key,
                reading_key,
                fork_entry_id: fork_entry_id.map(str::to_owned),
                rating_entry_id: None,
                role,
                text,
                attachments,
            });
        }
    }
    fn tool(&mut self, block: ToolView) {
        if !block.name.trim().is_empty() && self.seen_tools.insert(block.id.clone()) {
            self.activity.push(ActivityItem::Tool {
                key: format!("tool/{}", block.id),
                block,
            });
        }
    }
    fn history(
        &mut self,
        message: &Value,
        index: usize,
        key: u64,
        results: &HashMap<&str, (usize, &Value)>,
    ) {
        if self.goal(message, key) {
            return;
        }
        let role = match message.get("role").and_then(Value::as_str) {
            Some("user") => "user",
            Some("assistant") => "assistant",
            _ => return,
        };
        let content = &message["content"];
        let id = history_id(message, index);
        // Ordered row keys and index-based fallback IDs are local to a view.
        let durable = message_id(message).is_some_and(|id| !id.is_empty());
        let fork_entry = work_client::canonical_entry_id(message);
        let first_part = self.parts.len();
        if role == "user" || !content.is_array() {
            let (identity, reading_key) = if role == "user" {
                (format!("row/{key}"), durable.then(|| format!("user/{id}")))
            } else {
                let identity = format!("text/{id}-text-0");
                let reading_key = durable.then(|| identity.clone());
                (identity, reading_key)
            };
            let mut text = self.public_text(content, role);
            if self.attachment.is_none() && role == "user" && has_image_content(content) {
                text.truncate(text.trim_end().len());
                if !text.is_empty() {
                    text.push_str("\n\n");
                }
                text.push_str("[图片附件]");
            }
            let attachments = self.attachment_refs(content, index, role);
            self.text(identity, reading_key, fork_entry, role, text, attachments);
            if role == "assistant" {
                self.mark_rating(first_part, fork_entry);
                if let Some(detail) = assistant_failure(message) {
                    self.failure(&id, detail);
                }
            }
            return;
        }
        for (part, value) in content.as_array().into_iter().flatten().enumerate() {
            match value.get("type").and_then(Value::as_str) {
                Some("toolCall" | "tool_call" | "tool_use") => {
                    let Some(call) = value
                        .get("id")
                        .or_else(|| value.get("toolCallId"))
                        .and_then(Value::as_str)
                    else {
                        continue;
                    };
                    let result = results.get(call).copied();
                    let live = self.live_tools.get(call).copied();
                    let Some(name) = [
                        value.get("name").and_then(Value::as_str),
                        live.map(|(name, _, _)| name),
                        result
                            .and_then(|(_, result)| result.get("toolName").and_then(Value::as_str)),
                    ]
                    .into_iter()
                    .flatten()
                    .find(|name| !name.trim().is_empty()) else {
                        continue;
                    };
                    let status = result
                        .and_then(|(_, result)| result.get("isError"))
                        .and_then(Value::as_bool)
                        .map_or_else(
                            || live.map_or("unknown", |(_, _, status)| tool_status(status)),
                            |is_error| if is_error { "failed" } else { "completed" },
                        );
                    let (arguments, argument_source) = if self.defer_tool_arguments {
                        (
                            String::new(),
                            Some(ContentRef {
                                message: index,
                                block: Some(part),
                            }),
                        )
                    } else {
                        (tool_arguments(value).into_owned(), None)
                    };
                    self.tool(ToolView {
                        id: call.into(),
                        name: name.into(),
                        arguments,
                        argument_source,
                        output: result.map_or_else(
                            || live.map_or(String::new(), |(_, output, _)| output.to_owned()),
                            |(_, result)| self.public_text(&result["content"], "tool"),
                        ),
                        status,
                        status_label: tool_label(status),
                        result_message: result.map(|(index, _)| index),
                        attachments: result.map_or_else(Vec::new, |(index, result)| {
                            self.attachment_refs(&result["content"], index, "tool")
                        }),
                    });
                }
                Some("thinking")
                    if value.get("redacted").and_then(Value::as_bool) != Some(true) =>
                {
                    if let Some(text) = value
                        .get("thinking")
                        .and_then(Value::as_str)
                        .filter(|text| !text.is_empty())
                    {
                        self.activity.push(ActivityItem::Note {
                            key: format!("{id}-thinking-{part}"),
                            label: "思考过程",
                            text: text.into(),
                        });
                    }
                }
                _ => {
                    let identity = format!("text/{id}-text-{part}");
                    let reading_key = durable.then(|| identity.clone());
                    let attachments = if self.attachment.is_some_and(|claim| claim(value, role)) {
                        vec![ContentRef {
                            message: index,
                            block: Some(part),
                        }]
                    } else {
                        Vec::new()
                    };
                    let text = if attachments.is_empty() {
                        content_text(value)
                    } else {
                        String::new()
                    };
                    self.text(identity, reading_key, fork_entry, role, text, attachments);
                }
            }
        }
        self.mark_rating(first_part, fork_entry);
        if let Some(detail) = assistant_failure(message) {
            self.failure(&id, detail);
        }
    }

    fn failure(&mut self, message_id: &str, detail: &str) {
        self.flush();
        self.parts.push(Part::Failure {
            key: format!("failure/{message_id}"),
            detail: detail.into(),
        });
    }
    // A canonical entry may yield several message parts around tool calls.
    // Give the complete reply one rating target at its last visible part.
    fn mark_rating(&mut self, first_part: usize, entry_id: Option<&str>) {
        if let Some(id) = entry_id
            && let Some(Part::Message {
                rating_entry_id, ..
            }) = self.parts[first_part..].last_mut()
        {
            *rating_entry_id = Some(id.to_owned());
        }
    }
    fn block(&mut self, block: &MessageBlock, _key: u64) {
        match block {
            MessageBlock::Text { id, text } | MessageBlock::PublicSummary { id, text } => {
                self.text(
                    format!("text/{id}"),
                    None,
                    None,
                    "assistant",
                    text.clone(),
                    Vec::new(),
                );
            }
            MessageBlock::Failure { id, detail } => {
                self.failure(id.strip_suffix("-failure").unwrap_or(id), detail);
            }
            MessageBlock::Thinking { id, text } => {
                if !text.trim().is_empty() {
                    self.activity.push(ActivityItem::Note {
                        key: id.clone(),
                        label: "思考过程",
                        text: text.clone(),
                    });
                }
            }
            MessageBlock::ToolCall {
                id,
                name,
                arguments,
                output,
                status,
            } => {
                let status = tool_status(status);
                self.tool(ToolView {
                    id: id.clone(),
                    name: name.clone(),
                    arguments: arguments.clone(),
                    argument_source: None,
                    output: output.clone(),
                    status,
                    status_label: tool_label(status),
                    result_message: None,
                    attachments: Vec::new(),
                });
            }
        }
    }
}
fn tool_status(status: &ToolStatus) -> &'static str {
    match status {
        ToolStatus::Running => "running",
        ToolStatus::Completed => "completed",
        ToolStatus::Failed => "failed",
        ToolStatus::Cancelled => "cancelled",
    }
}

fn tool_label(status: &str) -> &'static str {
    match status {
        "running" => "运行中",
        "completed" => "已完成",
        "failed" => "失败",
        "cancelled" => "已取消",
        _ => "结果未观察",
    }
}

#[cfg(test)]
mod tests;
