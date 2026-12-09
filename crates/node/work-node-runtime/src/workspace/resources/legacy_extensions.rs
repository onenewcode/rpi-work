//! Resolve global `rpi install` records to the crate names accepted by `rpi uninstall`.
use super::{
    LocalResourceResult, LocalWorkspace, Path, Service, Value, WorkspaceError, conflict, json,
    plain_directory,
};
use crate::workspace::package_cli::invoke;
use rpi_extcore::resources::{ResourceError, ResourceErrorKind, ResourceResult};
use serde::Deserialize;
use std::{collections::BTreeMap, fs::File, io::Read};
use work_node_api::api::{NativeCatalog, NativeKind, NativeResource, NativeScope};

const MAX_REGISTRY_BYTES: u64 = 256 * 1024;

#[derive(Deserialize)]
struct InstalledPackage {
    name: String,
    #[serde(default)]
    artifacts: Vec<String>,
    prebuilt: Option<Value>,
}

fn installed_packages(root: &Path) -> Option<Vec<InstalledPackage>> {
    if !root.is_absolute() || plain_directory(root, false).is_err() {
        return None;
    }
    let registry = root.join("native-packages.json");
    let metadata = std::fs::symlink_metadata(&registry).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_REGISTRY_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    File::open(registry)
        .ok()?
        .take(MAX_REGISTRY_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_REGISTRY_BYTES {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

fn legacy_artifact(facts: &Value) -> Option<&Path> {
    if facts["kind"] != "extension"
        || facts["ownership"] != "legacy-native"
        || facts["installed"] != true
    {
        return None;
    }
    library_path(facts)
}

fn library_path(facts: &Value) -> Option<&Path> {
    let path = Path::new(facts["path"].as_str()?);
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    matches!(extension.as_str(), "dll" | "so" | "dylib" | "pyd").then_some(path)
}

pub(super) fn add_uninstall_packages(items: &mut [Value]) {
    let Some(directory) = items
        .iter()
        .find_map(|facts| legacy_artifact(facts)?.parent())
    else {
        return;
    };
    let Some(packages) = directory
        .file_name()
        .filter(|name| *name == "extensions")
        .and_then(|_| installed_packages(directory.parent()?))
    else {
        return;
    };
    let directory = directory.to_path_buf();
    let mut owners = BTreeMap::new();
    for package in &packages {
        let name = package.name.as_str();
        let valid_name = !name.is_empty()
            && !name.starts_with('-')
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte));
        let single_library = package.artifacts.len() == 1
            && package
                .prebuilt
                .as_ref()
                .and_then(Value::as_object)
                .is_some_and(|prebuilt| {
                    prebuilt
                        .get("assets")
                        .is_none_or(|assets| assets.as_array().is_some_and(Vec::is_empty))
                });
        for artifact in &package.artifacts {
            owners
                .entry(artifact.as_str())
                .and_modify(|owner| *owner = None)
                .or_insert(valid_name.then_some((name, single_library)));
        }
    }
    // The catalog name is a library stem. Only an exact registered artifact gives us its crate name.
    for facts in items {
        let Some(path) = legacy_artifact(facts).and_then(|path| path.strip_prefix(&directory).ok())
        else {
            continue;
        };
        let Some(Some((package, single_library))) = path.to_str().and_then(|name| owners.get(name))
        else {
            continue;
        };
        facts["uninstallPackage"] = json!(package);
        if *single_library {
            facts["copyPackage"] = json!(package);
        }
    }
}

fn normalized(name: &str) -> String {
    name.replace('-', "_").to_ascii_lowercase()
}

fn is_versioned_library(resource: &NativeResource, package: &str) -> bool {
    let Some(path) = library_path(&resource.facts) else {
        return false;
    };
    // `rpi uninstall` also removes retired versioned libraries for the same crate.
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .and_then(|stem| stem.rsplit_once('-'))
        .and_then(|(versioned, token)| {
            let (prefix, _) = versioned.rsplit_once("-v")?;
            Some(
                token.len() == 32
                    && token.bytes().all(|byte| byte.is_ascii_hexdigit())
                    && normalized(prefix.trim_start_matches("lib")) == package,
            )
        })
        .unwrap_or(false)
}

impl LocalWorkspace {
    pub(super) fn legacy_uninstall_targets<'a>(
        catalog: &'a NativeCatalog,
        resource: &'a NativeResource,
    ) -> Result<(&'a str, Vec<&'a NativeResource>), WorkspaceError> {
        let package = resource.facts["uninstallPackage"]
            .as_str()
            .filter(|_| resource.scope == NativeScope::Global)
            .ok_or_else(|| conflict("extension uninstall requires a registered global artifact"))?;
        let normalized_package = normalized(package);
        let mut targets = vec![resource];
        for candidate in catalog.resources.iter().filter(|candidate| {
            candidate.reference != resource.reference
                && candidate.scope == NativeScope::Global
                && candidate.kind == NativeKind::Extension
                && (candidate.facts["uninstallPackage"] == package
                    || is_versioned_library(candidate, &normalized_package))
        }) {
            if candidate.facts["ownership"] != "unmanaged"
                && candidate.facts["uninstallPackage"] != package
            {
                return Err(conflict(
                    "a versioned library is owned by another installation",
                ));
            }
            targets.push(candidate);
        }
        Ok((package, targets))
    }
}

pub(super) async fn uninstall(
    service: &Service,
    resource: &NativeResource,
    package: &str,
) -> ResourceResult<LocalResourceResult> {
    let bin = service.config.rpi_bin.clone();
    let cwd = service.config.project.clone();
    let args = ["uninstall".into(), package.into()];
    let (success, _, stderr) = tokio::task::spawn_blocking(move || invoke(&bin, &cwd, &args))
        .await
        .map_err(|_| ResourceError {
            kind: ResourceErrorKind::Unavailable,
            message: "native uninstall worker failed".into(),
        })??;
    let outcome = if success {
        "removed"
    } else if String::from_utf8_lossy(&stderr).contains("resource scope is in use") {
        "inUse"
    } else {
        "rejected"
    };
    Ok(LocalResourceResult {
        success,
        diagnostics: String::new(),
        observation: json!({
            "operation": "remove", "scope": resource.scope, "kind": resource.kind,
            "name": resource.name, "data": {"outcome": outcome},
        }),
    })
}
