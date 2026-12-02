use super::{LocalError, WorkspaceError, conflict, digest, invalid, json};
use super::{LocalWorkspace, NativeCatalog, NativeKind, NativeReceipt, NativeScope, Service};
use crate::workspace::packages::portable_source_path;
use rpi_extcore::resources::{
    ResourceScope,
    local::{LocalResourceOperation, LocalResourceRequest, ResourceKind},
};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use work_node_api::api::{SKILL_ENTRY_MAX_BYTES, SKILL_IMPORT_MAX_BYTES, SKILL_IMPORT_MAX_FILES};

pub(super) type Files = BTreeMap<String, Vec<u8>>;

impl LocalWorkspace {
    pub(super) async fn import_skill(
        &self,
        project: &str,
        service: &Service,
        catalog: &NativeCatalog,
        files: Files,
    ) -> Result<NativeReceipt, WorkspaceError> {
        let identity = validate_skill(&files)?;
        if let Some(existing) = catalog.resources.iter().find(|entry| {
            entry.scope == NativeScope::Project
                && entry.kind == NativeKind::Skill
                && entry.name.eq_ignore_ascii_case(&identity)
        }) {
            let facts = &existing.facts;
            if !matches_import(facts, &files) {
                return Err(conflict(
                    "a project skill with this name already has different content",
                ));
            }
            return Ok(NativeReceipt {
                success: true,
                observation: json!({"data": {"outcome": "unchanged", "resource": facts}}),
                diagnostics: String::new(),
            });
        }

        let stage = tokio::task::spawn_blocking(move || stage_files(&files))
            .await
            .map_err(|_| LocalError::Initialization("Skill import worker failed".into()))??;
        let source = stage.path().canonicalize().map_err(LocalError::from)?;
        let request = LocalResourceRequest {
            project_id: project.into(),
            scope: ResourceScope::Project,
            operation: LocalResourceOperation::Install {
                kind: ResourceKind::Skill,
                name: identity,
                source,
                version: None,
            },
        };
        self.run_resource_mutation(project, NativeScope::Project, true, || {
            self.manage_local_resource(service, request.clone(), Some(&catalog.profile))
        })
        .await
    }
}

pub(super) fn validate_skill(files: &Files) -> Result<String, WorkspaceError> {
    let entry = files
        .get("SKILL.md")
        .filter(|entry| !entry.is_empty() && entry.len() <= SKILL_ENTRY_MAX_BYTES)
        .and_then(|entry| std::str::from_utf8(entry).ok())
        .ok_or_else(|| invalid("Skill requires a UTF-8 SKILL.md of at most 64 KiB"))?;
    if files.len() > SKILL_IMPORT_MAX_FILES
        || files.values().map(Vec::len).sum::<usize>() > SKILL_IMPORT_MAX_BYTES
    {
        return Err(invalid(
            "Skill import exceeds the file count or 1 MiB limit",
        ));
    }
    let mut paths = BTreeSet::new();
    for path in files.keys() {
        if !portable_source_path(path) || !paths.insert(path.to_ascii_lowercase()) {
            return Err(invalid("Skill import contains an unsafe or duplicate path"));
        }
    }
    if paths.iter().any(|path| {
        path.match_indices('/')
            .any(|(end, _)| paths.contains(&path[..end]))
    }) {
        return Err(invalid("Skill import contains a file/directory conflict"));
    }
    let text = entry.replace("\r\n", "\n").replace('\r', "\n");
    let header = text
        .strip_prefix("---\n")
        .and_then(|body| body.split_once("\n---").map(|(header, _)| header))
        .ok_or_else(|| invalid("SKILL.md requires YAML front matter with name and description"))?;
    let metadata: serde_json::Value = yaml_serde::from_str(header)
        .map_err(|_| invalid("SKILL.md contains invalid YAML front matter"))?;
    let name = metadata["name"]
        .as_str()
        .filter(|name| {
            name.len() <= 64
                && portable_source_path(name)
                && !name.starts_with('-')
                && !name.ends_with('-')
                && !name.contains("--")
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        })
        .ok_or_else(|| {
            invalid("SKILL.md name must be 1–64 lowercase letters, digits or single hyphens")
        })?;
    if !metadata["description"].as_str().is_some_and(|description| {
        !description.trim().is_empty() && description.chars().count() <= 1024
    }) {
        return Err(invalid(
            "SKILL.md requires a description of at most 1024 characters",
        ));
    }
    Ok(name.to_owned())
}

fn stage_files(files: &Files) -> Result<tempfile::TempDir, WorkspaceError> {
    let stage = tempfile::tempdir().map_err(LocalError::from)?;
    for (relative, bytes) in files {
        let path = stage.path().join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(LocalError::from)?;
        }
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .and_then(|mut file| file.write_all(bytes))
            .map_err(LocalError::from)?;
    }
    Ok(stage)
}

fn matches_import(facts: &serde_json::Value, files: &Files) -> bool {
    facts["installed"] == true
        && facts["ownership"] == "resource"
        && facts["recordedDigest"].is_string()
        && facts["recordedDigest"] == facts["observed"]["sha256"]
        && facts["selectable"]["skills"][0].is_string()
        && facts["observed"]["files"]
            .as_array()
            .is_some_and(|installed| {
                installed.len() == files.len()
                    && installed.iter().all(|file| {
                        file["path"]
                            .as_str()
                            .and_then(|path| files.get(&path.replace('\\', "/")))
                            .is_some_and(|bytes| file["sha256"] == digest(bytes))
                    })
            })
}
