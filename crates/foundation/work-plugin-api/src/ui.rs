use super::{Contribution, identifier, text};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub enum UiSlot {
    #[serde(rename = "home.cards")]
    HomeCards,
    #[serde(rename = "sidebar.entries")]
    SidebarEntries,
    #[serde(rename = "sidebar.rail.actions")]
    SidebarRailActions,
    #[serde(rename = "sidebar.footer.actions")]
    SidebarFooterActions,
    #[serde(rename = "conversation.message.actions")]
    ConversationMessageActions,
    #[serde(rename = "conversation.turn.after")]
    ConversationTurnAfter,
    #[serde(rename = "conversation.tool.result")]
    ConversationToolResult,
    #[serde(rename = "inspector.tabs")]
    InspectorTabs,
    #[serde(rename = "composer.actions")]
    ComposerActions,
    #[serde(rename = "composer.footer.items")]
    ComposerFooterItems,
    #[serde(rename = "settings.menu.items")]
    SettingsMenuItems,
    #[serde(rename = "settings.sections")]
    SettingsSections,
    #[serde(rename = "nested.components")]
    NestedComponents,
    #[serde(rename = "session.row.menu")]
    SessionRowMenu,
    #[serde(rename = "session.title.view")]
    SessionTitleView,
    #[serde(rename = "inspector.menu")]
    InspectorMenu,
    #[serde(rename = "composer.controls")]
    ComposerControls,
    #[serde(rename = "markdown.code.block")]
    MarkdownCodeBlock,
    #[serde(rename = "markdown.code.after")]
    MarkdownCodeAfter,
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UiScope {
    #[default]
    Device,
    Project,
    SessionMaybe,
    Session,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UiIcon {
    Clock,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UiMetric {
    InputTokens,
    OutputTokens,
    ContextPercent,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum UiAction {
    OpenPanel { target: String },
    OpenSettings { target: String },
    InsertDraft { text: String },
    CopyText { text: String },
    CopyMessage {},
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum UiField {
    Toggle {
        id: String,
        label: String,
        default: bool,
    },
    Choice {
        id: String,
        label: String,
        options: Vec<String>,
        default: String,
    },
}

/// Visibility condition referencing a toggle on this plugin's settings page.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UiCondition {
    pub section: String,
    pub field: String,
    pub equals: bool,
}

impl UiSlot {
    fn requires_session(self) -> bool {
        matches!(
            self,
            Self::ConversationMessageActions
                | Self::ConversationTurnAfter
                | Self::ConversationToolResult
        )
    }

    fn requires_action(self) -> bool {
        matches!(
            self,
            Self::SidebarEntries
                | Self::SidebarRailActions
                | Self::SidebarFooterActions
                | Self::ConversationMessageActions
                | Self::ComposerActions
                | Self::SettingsMenuItems
        )
    }
}

impl UiScope {
    fn permits_target(self, target: Self) -> bool {
        match target {
            Self::Device => true,
            Self::Project | Self::SessionMaybe => self != Self::Device,
            Self::Session => self == Self::Session,
        }
    }
}

impl UiAction {
    fn valid_in(&self, slot: UiSlot) -> bool {
        if matches!(slot, UiSlot::InspectorTabs | UiSlot::SettingsSections) {
            return false;
        }
        if matches!(slot, UiSlot::SidebarRailActions | UiSlot::SettingsMenuItems) {
            return self.target().is_some();
        }
        match self {
            Self::OpenPanel { .. } | Self::OpenSettings { .. } => true,
            Self::InsertDraft { text: body } | Self::CopyText { text: body } => {
                text(body, 4096, true)
            }
            Self::CopyMessage {} => slot == UiSlot::ConversationMessageActions,
        }
    }

    fn target(&self) -> Option<(&str, UiSlot)> {
        match self {
            Self::OpenPanel { target } => Some((target, UiSlot::InspectorTabs)),
            Self::OpenSettings { target } => Some((target, UiSlot::SettingsSections)),
            _ => None,
        }
    }
}

pub(super) fn valid_contribution(contribution: &Contribution) -> bool {
    let Contribution::Ui {
        slot,
        title,
        scope,
        text: body,
        metric,
        tool,
        icon,
        action,
        fields,
        ..
    } = contribution
    else {
        return false;
    };

    if !text(title, 120, false)
        || body.as_deref().is_some_and(|body| !text(body, 2048, true))
        || ((slot.requires_session() || metric.is_some()) && *scope != UiScope::Session)
        || (icon.is_some() != (*slot == UiSlot::SidebarRailActions))
        || (*slot == UiSlot::SidebarRailActions && (body.is_some() || metric.is_some()))
        || match tool {
            Some(tool) => {
                !matches!(
                    slot,
                    UiSlot::ConversationToolResult
                        | UiSlot::MarkdownCodeBlock
                        | UiSlot::MarkdownCodeAfter
                ) || !valid_tool_name(tool)
            }
            None => *slot == UiSlot::ConversationToolResult,
        }
        || match action {
            Some(action) => !action.valid_in(*slot),
            None => slot.requires_action(),
        }
    {
        return false;
    }

    fields.is_empty() || (*slot == UiSlot::SettingsSections && valid_fields(fields))
}

fn valid_tool_name(tool: &str) -> bool {
    (1..=64).contains(&tool.len())
        && tool
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
        && tool.bytes().any(|byte| byte.is_ascii_alphanumeric())
}

fn valid_fields(fields: &[UiField]) -> bool {
    let mut ids = BTreeSet::new();
    fields.len() <= 8
        && fields.iter().all(|field| {
            let (id, label) = match field {
                UiField::Toggle { id, label, .. } => (id, label),
                UiField::Choice {
                    id,
                    label,
                    options,
                    default,
                } => {
                    let mut choices = BTreeSet::new();
                    if options.len() > 8
                        || !options
                            .iter()
                            .all(|option| text(option, 120, false) && choices.insert(option))
                        || !choices.contains(default)
                    {
                        return false;
                    }
                    (id, label)
                }
            };
            identifier(id, 64, false) && ids.insert(id) && text(label, 120, false)
        })
}

pub(super) fn validate_targets(contributions: &[Contribution]) -> Result<(), String> {
    let targets: BTreeMap<_, _> = contributions
        .iter()
        .filter_map(|contribution| match contribution {
            Contribution::Ui {
                id, slot, scope, ..
            } => Some((id.as_str(), (*slot, *scope))),
            _ => None,
        })
        .collect();

    for contribution in contributions {
        if let Contribution::Ui {
            id,
            slot,
            when: Some(condition),
            ..
        } = contribution
        {
            let valid = *slot != UiSlot::SettingsSections && contributions.iter().any(|item| {
                matches!(item, Contribution::Ui { id, slot: UiSlot::SettingsSections, fields, .. }
                    if *id == condition.section && fields.iter().any(|field| matches!(field,
                        UiField::Toggle { id, .. } if *id == condition.field)))
            });
            if !valid {
                return Err(format!("Invalid toggle condition for contribution {id}"));
            }
        }
        let Contribution::Ui {
            id,
            scope,
            action: Some(action),
            ..
        } = contribution
        else {
            continue;
        };
        let Some((target, expected_slot)) = action.target() else {
            continue;
        };
        if !targets.get(target).is_some_and(|(slot, target_scope)| {
            *slot == expected_slot && scope.permits_target(*target_scope)
        }) {
            return Err(format!(
                "Invalid action target {target:?} for contribution {id}"
            ));
        }
    }
    Ok(())
}
