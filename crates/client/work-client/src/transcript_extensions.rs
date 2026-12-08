//! Normalize supported extension messages at the client transcript boundary.

use serde::Serialize;
use serde_json::Value;
use work_core::api::events::content_text;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum NoticePhase {
    Started,
    Resumed,
    Continued,
    Status,
}

impl NoticePhase {
    #[must_use]
    pub fn starts_turn(self) -> bool {
        self != Self::Status
    }
}

pub struct ExtensionNotice {
    pub namespace: &'static str,
    pub source: &'static str,
    pub phase: NoticePhase,
    pub text: String,
}

type Decode = fn(&Value) -> Option<(NoticePhase, String)>;

struct Extension {
    kind: &'static str,
    source: &'static str,
    decode: Decode,
    legacy: Option<Decode>,
}

const EXTENSIONS: &[Extension] = &[
    Extension {
        kind: "goal",
        source: "Goal",
        decode: goal_notice,
        legacy: Some(legacy_goal_notice),
    },
    #[cfg(test)]
    Extension {
        kind: "test-checkpoint",
        source: "Checkpoint",
        decode: |message| Some((NoticePhase::Status, content_text(&message["content"]))),
        legacy: None,
    },
];

pub(crate) fn custom_kind(message: &Value) -> Option<&str> {
    if super::message_role(message) != Some("custom") {
        return None;
    }
    message["data"]["customType"].as_str()
}

fn visible_extension(message: &Value) -> Option<&'static Extension> {
    let kind = custom_kind(message)?;
    if message["data"]["display"].as_bool() != Some(true) {
        return None;
    }
    EXTENSIONS.iter().find(|entry| entry.kind == kind)
}

pub(crate) fn visible_kind(message: &Value) -> Option<&'static str> {
    visible_extension(message).map(|extension| extension.kind)
}

/// Decode the public portion of an extension transcript entry.
#[must_use]
pub fn extension_notice(message: &Value) -> Option<ExtensionNotice> {
    let (extension, (phase, text)) = match super::message_role(message)? {
        "custom" => {
            let extension = visible_extension(message)?;
            (extension, (extension.decode)(message)?)
        }
        "user" => EXTENSIONS.iter().find_map(|extension| {
            let decode = extension.legacy?;
            Some((extension, decode(message)?))
        })?,
        _ => return None,
    };
    Some(ExtensionNotice {
        namespace: extension.kind,
        source: extension.source,
        phase,
        text,
    })
}

fn goal_notice(message: &Value) -> Option<(NoticePhase, String)> {
    let details = &message["data"]["details"];
    let iteration = details["status"]
        .is_null()
        .then(|| details["iteration"].as_u64())
        .flatten();
    let source = content_text(&message["content"]);
    let (iteration, text) = match goal_objective(&source) {
        Some(objective) => (
            iteration.or_else(|| legacy_goal_iteration(&source)),
            unescape_goal_objective(objective),
        ),
        None if iteration.is_some() => (
            iteration,
            details["title"].as_str().unwrap_or_default().to_owned(),
        ),
        None => (None, source),
    };
    let phase = goal_phase(iteration);
    (phase.starts_turn() || !text.trim().is_empty()).then_some((phase, text))
}

fn legacy_goal_notice(message: &Value) -> Option<(NoticePhase, String)> {
    // Older rpi-goal releases used a user entry. A single text block is required.
    let content = &message["content"];
    let source = content
        .as_str()
        .or_else(|| match content.as_array()?.as_slice() {
            [block] if block["type"] == "text" => block["text"].as_str(),
            _ => None,
        })?;
    let phase = goal_phase(Some(legacy_goal_iteration(source)?));
    Some((phase, unescape_goal_objective(goal_objective(source)?)))
}

fn goal_phase(iteration: Option<u64>) -> NoticePhase {
    match iteration {
        Some(0) => NoticePhase::Resumed,
        Some(1) => NoticePhase::Started,
        Some(_) => NoticePhase::Continued,
        None => NoticePhase::Status,
    }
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
