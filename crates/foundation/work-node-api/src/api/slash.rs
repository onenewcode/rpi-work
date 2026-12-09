use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSlashCommands {
    pub commands: Vec<SlashCommand>,
    pub incomplete: bool,
    /// The skills were read from the live session instead of a node catalog.
    #[serde(default)]
    pub skills_complete: bool,
    /// Project and global skill names that the session has not reported as loaded.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skill_suggestions: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SlashCommand {
    pub name: String,
    pub description: String,
    pub kind: SlashCommandKind,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_args: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SlashCommandKind {
    Extension,
    Package,
    Skill,
}

/// Slash tokens are single words. Colons and underscores are used by native commands.
#[must_use]
pub fn is_slash_name(name: &str) -> bool {
    !name.is_empty()
        && name.split(':').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        })
}
