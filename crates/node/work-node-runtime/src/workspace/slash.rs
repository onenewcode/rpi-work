use std::{collections::BTreeSet, time::Duration};

use rpi_extcore::host::HostSession;
use serde_json::{Value, json};
use work_node_api::api::{
    NativeKind, SessionSlashCommands, SlashCommand, SlashCommandKind, is_slash_name,
};

use super::{LocalError, LocalWorkspace, Service, SessionSummary, WorkspaceError, decode, service};

const GET_AVAILABLE_SKILLS: &str = "get_available_skills";

impl LocalWorkspace {
    pub async fn session_slash_commands(
        &self,
        id: &str,
    ) -> Result<SessionSlashCommands, WorkspaceError> {
        let lease = self.inner.lifecycle.read().await;
        super::local(self.lock().map(|_| ()))?;
        if self.contains_agent_session(id)? {
            return Ok(SessionSlashCommands::default());
        }
        let service = self.session_service(id)?;
        let _: SessionSummary = decode(service::open_session(&service, id.into()).await)?;
        let host = service
            .live_session(id)
            .await
            .ok_or_else(|| LocalError::NotFound(format!("live session {id}")))?;
        drop(lease);

        let reports_live_skills = host.supports_command(GET_AVAILABLE_SKILLS)
            || host.ready()["resourceState"]["enabled"] == true;
        let (extensions, packages, mut skills) = tokio::join!(
            command_list(
                &host,
                "get_commands",
                "execute_command",
                SlashCommandKind::Extension
            ),
            command_list(
                &host,
                "list_package_commands",
                "invoke_package_command",
                SlashCommandKind::Package
            ),
            self.skill_names(&host, &service),
        );
        let skills_complete = reports_live_skills && skills.is_some();
        let incomplete =
            extensions.is_none() || packages.is_none() || reports_live_skills && !skills_complete;
        let skill_suggestions = if reports_live_skills {
            Vec::new()
        } else {
            skills.take().unwrap_or_default()
        };
        let skill_commands = skills.into_iter().flatten().map(|name| SlashCommand {
            name: format!("skill:{name}"),
            description: String::new(),
            kind: SlashCommandKind::Skill,
            required_args: Vec::new(),
        });
        Ok(SessionSlashCommands {
            commands: extensions
                .into_iter()
                .flatten()
                .chain(packages.into_iter().flatten())
                .chain(skill_commands)
                .collect(),
            incomplete,
            skills_complete,
            skill_suggestions,
        })
    }

    async fn skill_names(&self, host: &HostSession, service: &Service) -> Option<Vec<String>> {
        let mut names = BTreeSet::new();
        if host.supports_command(GET_AVAILABLE_SKILLS) {
            let state = host
                .command(GET_AVAILABLE_SKILLS, json!({}), Duration::from_secs(3))
                .await
                .ok()?;
            names.extend(
                state["skills"]
                    .as_array()?
                    .iter()
                    .filter_map(|skill| skill.as_str().map(str::to_owned)),
            );
        } else if host.ready()["resourceState"]["enabled"] == true {
            let state = host.resource_state().await.ok()?;
            names.extend(
                state.body["loadedSkills"]
                    .as_array()?
                    .iter()
                    .filter_map(|skill| skill["name"].as_str().map(str::to_owned)),
            );
        } else {
            // Older ordinary hosts do not expose their live skill registry.
            // Use candidates from the node's existing project and global inventory.
            let catalog = self.catalog_for(service).await.ok()?;
            names.extend(catalog.resources.into_iter().filter_map(|resource| {
                let has_entry = resource.facts["observed"]["files"]
                    .as_array()
                    .is_some_and(|files| files.iter().any(|file| file["path"] == "SKILL.md"));
                (resource.kind == NativeKind::Skill && has_entry).then_some(resource.name)
            }));
        }
        Some(
            names
                .into_iter()
                .filter(|name| is_slash_name(name))
                .collect(),
        )
    }
}

async fn command_list(
    host: &HostSession,
    read: &str,
    execute: &str,
    kind: SlashCommandKind,
) -> Option<Vec<SlashCommand>> {
    if !host.supports_command(read) || !host.supports_command(execute) {
        return Some(Vec::new());
    }
    let data = host
        .command(read, json!({}), Duration::from_secs(3))
        .await
        .ok()?;
    Some(
        data["commands"]
            .as_array()?
            .iter()
            .filter_map(|entry: &Value| {
                let name = entry["name"].as_str()?.trim_start_matches('/');
                if !is_slash_name(name)
                    || kind == SlashCommandKind::Package && entry["kind"] != "prompt"
                {
                    return None;
                }
                let required_args = entry["args"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .filter(|(_, schema)| schema["required"] == true)
                    .map(|(name, _)| name.clone())
                    .collect();
                Some(SlashCommand {
                    name: name.into(),
                    description: entry["description"].as_str().unwrap_or_default().into(),
                    kind,
                    required_args,
                })
            })
            .collect(),
    )
}

pub(super) fn validate_invocation(kind: &str, payload: &Value) -> Result<(), LocalError> {
    let valid = payload.as_object().is_some_and(|fields| {
        fields
            .keys()
            .all(|key| matches!(key.as_str(), "type" | "id" | "command" | "args"))
            && payload["command"].as_str().is_some_and(is_slash_name)
            && fields.get("args").is_none_or(|args| {
                if kind == "execute_command" {
                    args.is_string()
                } else {
                    args.as_object()
                        .is_some_and(|args| args.values().all(Value::is_string))
                }
            })
    });
    if valid {
        Ok(())
    } else {
        Err(LocalError::InvalidInput(
            "invalid slash command invocation".into(),
        ))
    }
}
