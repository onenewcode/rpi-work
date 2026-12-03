//! Versioned archive contract shared by the desktop preview and node installer.
mod archive;

pub use archive::{Archive, MAX_ARCHIVE_BYTES};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
pub use work_node_api::api::NativeKind;

pub const MAX_MANIFEST_BYTES: usize = 64 * 1024;

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PluginResourceResult {
    pub name: String,
    pub kind: NativeKind,
    pub reused: bool,
    pub sha256: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Manifest {
    pub schema_version: u32,
    pub id: String,
    pub version: String,
    pub name: String,
    pub engines: Engines,
    #[serde(default)]
    pub resources: Vec<Resource>,
    #[serde(default)]
    pub contributions: Vec<Contribution>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Engines {
    pub work: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Resource {
    pub kind: NativeKind,
    pub name: String,
    pub version: String,
    pub source: Source,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
pub enum Source {
    Bundled { path: String },
    Prebuilt { targets: BTreeMap<String, String> },
    Global { sha256: String },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
pub enum Contribution {
    PromptTemplate {
        id: String,
        command: String,
        label: String,
        text: String,
    },
    SettingsPanel {
        id: String,
        title: String,
        fields: Vec<PanelField>,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PanelField {
    pub label: String,
    pub text: String,
}

pub fn kind_name(kind: NativeKind) -> &'static str {
    match kind {
        NativeKind::Package => "Package",
        NativeKind::Skill => "Skill",
        NativeKind::Extension => "Extension",
    }
}

fn text(value: &str, max: usize, multiline: bool) -> bool {
    !value.trim().is_empty()
        && value.len() <= max
        && !value
            .chars()
            .any(|ch| ch.is_control() && !(multiline && matches!(ch, '\n' | '\r' | '\t')))
}

fn identifier(value: &str, max: usize, dots: bool) -> bool {
    value.len() <= max
        && value.split('.').all(|part| {
            part.starts_with(|ch: char| ch.is_ascii_lowercase())
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
                && !part.ends_with('-')
        })
        && (dots || !value.contains('.'))
}

pub fn is_plugin_id(value: &str) -> bool {
    identifier(value, 64, true)
}

/// Canonical ID for the already-published Review Workbench plugin.
pub fn canonical_plugin_id(value: &str) -> &str {
    match value {
        "pi-rust.review-workbench" => "review-workbench",
        _ => value,
    }
}

pub fn is_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

impl Manifest {
    pub fn validate(&self, host_version: &str) -> Result<(), String> {
        let compatible = semver::VersionReq::parse(&self.engines.work)
            .ok()
            .zip(semver::Version::parse(host_version).ok())
            .is_some_and(|(required, host)| required.matches(&host));
        if self.schema_version != 1 || self.engines.work.len() > 128 || !compatible {
            return Err(format!(
                "Unsupported plugin schema or Work requirement ({host_version})"
            ));
        }
        if !is_plugin_id(&self.id)
            || semver::Version::parse(&self.version).is_err()
            || !text(&self.name, 120, false)
            || self.resources.len() > 16
            || self.contributions.len() > 8
            || (self.resources.is_empty() && self.contributions.is_empty())
        {
            return Err("Invalid plugin identity, name or contribution count".into());
        }
        let mut resources = BTreeSet::new();
        for resource in &self.resources {
            if !identifier(&resource.name, 64, false)
                || !archive::portable_part(&resource.name)
                || semver::Version::parse(&resource.version).is_err()
                || !resources.insert((kind_name(resource.kind), &resource.name))
                || match &resource.source {
                    Source::Bundled { .. } => resource.kind == NativeKind::Extension,
                    Source::Prebuilt { targets } => {
                        resource.kind != NativeKind::Extension
                            || targets.is_empty()
                            || targets.len() > 8
                    }
                    Source::Global { sha256 } => !is_digest(sha256),
                }
            {
                return Err(format!("Invalid or duplicate resource {}", resource.name));
            }
        }
        let mut ids = BTreeSet::new();
        let mut commands = BTreeSet::new();
        for contribution in &self.contributions {
            let (id, valid) = match contribution {
                Contribution::PromptTemplate {
                    id,
                    command,
                    label,
                    text: body,
                } => (
                    id,
                    identifier(command, 24, false)
                        && commands.insert(command)
                        && text(label, 120, false)
                        && text(body, 4096, true),
                ),
                Contribution::SettingsPanel { id, title, fields } => (
                    id,
                    text(title, 120, false)
                        && (1..=8).contains(&fields.len())
                        && fields.iter().all(|field| {
                            text(&field.label, 120, false) && text(&field.text, 2048, true)
                        }),
                ),
            };
            if !valid || !identifier(id, 64, false) || !ids.insert(id) {
                return Err(format!("Invalid or duplicate contribution {id}"));
            }
        }
        Ok(())
    }
}

pub fn target() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

impl Resource {
    pub fn local_path(&self) -> Result<Option<&str>, String> {
        match &self.source {
            Source::Bundled { path } => Ok(Some(path)),
            Source::Prebuilt { targets } => targets
                .get(&target())
                .map(|path| Some(path.as_str()))
                .ok_or_else(|| format!("{} has no prebuilt extension for {}", self.name, target())),
            Source::Global { .. } => Ok(None),
        }
    }
}
