//! Scoped local snapshots through the native package, skill, and extension CLIs.
use super::{LocalWorkspace, Path, Service, Value, json};
use rpi_extcore::resources::{
    ResourceError, ResourceErrorKind, ResourceResult, ResourceScope,
    local::{
        LocalResourceOperation, LocalResourceRequest, LocalResourceResult, ResourceKind,
        capabilities,
    },
};
use std::{
    ffi::OsString,
    fs::File,
    io::{Read, Seek, SeekFrom},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const MAX_RESULT: u64 = 256 * 1024;
const MAX_DIAGNOSTICS: u64 = 16 * 1024;
const KINDS: [&str; 3] = ["package", "skill", "extension"];

impl LocalWorkspace {
    pub(super) async fn manage_local_resource(
        &self,
        service: &Service,
        request: LocalResourceRequest,
        profile: Option<&Value>,
    ) -> ResourceResult<LocalResourceResult> {
        let bin = service.config.rpi_bin.clone();
        let cwd = service.config.project.clone();
        let discovered;
        let profile = if let Some(profile) = profile {
            profile
        } else {
            discovered = capabilities(bin.clone(), cwd.clone()).await?.profile;
            &discovered
        };
        let management = &profile["management"];
        // Hosts can advertise both command layouts during the transition.
        if management["commands"].is_null()
            && management["recoveryCommand"].is_null()
            && management["command"] == "resource"
        {
            return service.manage_resources(request).await;
        }

        let permit = self
            .inner
            .resource_workers
            .clone()
            .try_acquire_owned()
            .map_err(|_| {
                error(
                    ResourceErrorKind::Conflict,
                    "resource management at capacity",
                )
            })?;
        let management = management.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let commands = commands(&management, &request)?;
            let mut results = commands.iter().map(|command| command.run(&bin, &cwd));
            if matches!(request.operation, LocalResourceOperation::List) {
                return catalog_results(scope_name(request.scope), results);
            }
            results.next().ok_or_else(unsupported_management)?
        })
        .await
        .map_err(|_| unavailable("resource management worker failed"))?
    }
}

fn catalog_results(
    scope: &str,
    results: impl Iterator<Item = ResourceResult<LocalResourceResult>>,
) -> ResourceResult<LocalResourceResult> {
    let mut diagnostics = String::new();
    let mut resources = Vec::new();
    let mut notices = Vec::new();
    for result in results {
        let result = result?;
        diagnostics.push_str(&result.diagnostics);
        if !result.success {
            return Ok(LocalResourceResult {
                diagnostics,
                ..result
            });
        }
        let data = &result.observation["data"];
        let items = data["resources"]
            .as_array()
            .ok_or_else(|| unavailable("invalid native catalog resources"))?;
        resources.extend(items.iter().cloned());
        if let Some(items) = data["diagnostics"].as_array() {
            for item in items {
                if !notices.contains(item) {
                    notices.push(item.clone());
                }
            }
        }
    }
    Ok(LocalResourceResult {
        success: true,
        observation: json!({
            "version": 1, "success": true, "operation": "list",
            "scope": scope, "kind": null, "name": null,
            "data": { "outcome": "observed", "resources": resources, "diagnostics": notices }
        }),
        diagnostics,
    })
}

fn scope_name(scope: ResourceScope) -> &'static str {
    match scope {
        ResourceScope::Project => "project",
        ResourceScope::Global => "global",
    }
}

struct SnapshotCommand {
    command: &'static str,
    operation: &'static str,
    scope: &'static str,
    name: Option<String>,
    source: Option<std::path::PathBuf>,
    version: Option<String>,
}

#[allow(clippy::too_many_lines)]
fn commands(
    management: &Value,
    request: &LocalResourceRequest,
) -> ResourceResult<Vec<SnapshotCommand>> {
    use LocalResourceOperation::{Inspect, Install, List, Recover, Reinstall, Remove, Update};
    let (operation, identity, source) = match &request.operation {
        List => ("list", None, None),
        Recover => ("recover", None, None),
        Inspect { kind, name } => ("inspect", Some((kind, name)), None),
        Remove { kind, name } => ("remove", Some((kind, name)), None),
        Install {
            kind,
            name,
            source,
            version,
        } => ("install", Some((kind, name)), Some((source, version))),
        Update {
            kind,
            name,
            source,
            version,
        } => ("update", Some((kind, name)), Some((source, version))),
        Reinstall {
            kind,
            name,
            source,
            version,
        } => ("reinstall", Some((kind, name)), Some((source, version))),
    };
    let scope = scope_name(request.scope);
    let supports = |key: &str, value: &str| {
        management[key]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item == value))
    };
    if management["version"] != 1
        || management["localSnapshotsOnly"] != true
        || management["explicitScopeRequired"] != true
        || management["network"] != false
        || management["build"] != false
        || !supports("operations", operation)
        || !supports("scopes", scope)
    {
        return Err(unsupported_management());
    }

    let (kinds, name) = if let Some((kind, name)) = identity {
        let command = match kind {
            ResourceKind::Package => "package",
            ResourceKind::Skill => "skill",
            ResourceKind::Extension => "extension",
        };
        if name.is_empty()
            || name.len() > 96
            || name.starts_with('-')
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
        {
            return Err(error(
                ResourceErrorKind::InvalidInput,
                "invalid native resource name",
            ));
        }
        (vec![command], Some(name.clone()))
    } else if operation == "recover" {
        if management["recoveryCommand"] != json!(["package", "recover"]) {
            return Err(unsupported_management());
        }
        (vec!["package"], None)
    } else {
        (KINDS.to_vec(), None)
    };

    let (source, version) = if let Some((source, version)) = source {
        if !source.is_absolute()
            || version.as_ref().is_some_and(|version| {
                version.len() > 128
                    || version.starts_with('-')
                    || version.chars().any(char::is_control)
            })
        {
            return Err(error(
                ResourceErrorKind::InvalidInput,
                "invalid native snapshot source or version",
            ));
        }
        (Some(source.clone()), version.clone())
    } else {
        (None, None)
    };

    kinds
        .into_iter()
        .map(|command| {
            if operation != "recover"
                && (management["commands"][command] != command || !supports("kinds", command))
            {
                return Err(unsupported_management());
            }
            Ok(SnapshotCommand {
                command,
                operation,
                scope,
                name: name.clone(),
                source: source.clone(),
                version: version.clone(),
            })
        })
        .collect()
}

fn unsupported_management() -> ResourceError {
    error(
        ResourceErrorKind::Unsupported,
        "native management kind/scope/operation unsupported",
    )
}

impl SnapshotCommand {
    fn run(&self, bin: &Path, cwd: &Path) -> ResourceResult<LocalResourceResult> {
        let mut args: Vec<OsString> = vec![self.command.into(), self.operation.into()];
        if let Some(name) = &self.name {
            args.push(name.into());
        }
        args.extend(["--scope".into(), self.scope.into()]);
        if let Some(path) = &self.source {
            args.extend(["--path".into(), path.as_os_str().into()]);
        }
        if let Some(version) = &self.version {
            args.extend(["--version".into(), version.into()]);
        }
        let (ok, raw, stderr) = invoke(bin, cwd, &args)?;
        let observation: Value = serde_json::from_slice(&raw)
            .map_err(|_| unavailable("invalid native snapshot JSON"))?;
        if observation["version"] != 1
            || observation["success"].as_bool() != Some(ok)
            || (!ok && !observation["error"].is_string())
        {
            return Err(unavailable("invalid native snapshot envelope"));
        }
        let kind = (self.operation != "recover").then_some(self.command);
        for (key, expected) in [
            ("operation", Some(self.operation)),
            ("scope", Some(self.scope)),
            ("kind", kind),
            ("name", self.name.as_deref()),
        ] {
            let actual = &observation[key];
            if !ok && actual.is_null() {
                continue;
            }
            if *actual != json!(expected) {
                return Err(unavailable("native snapshot request context differs"));
            }
        }
        if self.operation == "list" && ok {
            let items = observation["data"]["resources"]
                .as_array()
                .ok_or_else(|| unavailable("invalid native snapshot list"))?;
            if items
                .iter()
                .any(|item| item["scope"] != self.scope || item["kind"] != self.command)
            {
                return Err(unavailable("native snapshot list context differs"));
            }
        }
        Ok(LocalResourceResult {
            success: ok,
            observation,
            diagnostics: String::from_utf8_lossy(&stderr).into_owned(),
        })
    }
}

pub(super) fn invoke(
    bin: &Path,
    cwd: &Path,
    args: &[OsString],
) -> ResourceResult<(bool, Vec<u8>, Vec<u8>)> {
    // Spool to regular files so descendants cannot keep pipe readers open.
    let mut stdout = tempfile::tempfile().map_err(io_error)?;
    let mut stderr = tempfile::tempfile().map_err(io_error)?;
    let mut command = Command::new(bin);
    command
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(stdout.try_clone().map_err(io_error)?)
        .stderr(stderr.try_clone().map_err(io_error)?);
    let mut tree = rpi_mcp_core::ProcessTree::spawn(&mut command).map_err(io_error)?;
    let deadline = Instant::now() + Duration::from_secs(30);
    let status = loop {
        check_size(&stdout, MAX_RESULT)?;
        check_size(&stderr, MAX_DIAGNOSTICS)?;
        if let Some(status) = tree.child_mut().try_wait().map_err(io_error)? {
            break status;
        }
        if Instant::now() >= deadline {
            return Err(unavailable("native snapshot command timed out"));
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    tree.stop();
    Ok((
        status.success(),
        read_output(&mut stdout, MAX_RESULT)?,
        read_output(&mut stderr, MAX_DIAGNOSTICS)?,
    ))
}

fn check_size(file: &File, limit: u64) -> ResourceResult<()> {
    if file.metadata().map_err(io_error)?.len() > limit {
        return Err(error(
            ResourceErrorKind::LimitExceeded,
            "native snapshot output limit exceeded",
        ));
    }
    Ok(())
}

fn read_output(file: &mut File, limit: u64) -> ResourceResult<Vec<u8>> {
    check_size(file, limit)?;
    file.seek(SeekFrom::Start(0)).map_err(io_error)?;
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(io_error)?;
    if bytes.len() as u64 > limit {
        return Err(error(
            ResourceErrorKind::LimitExceeded,
            "native snapshot output limit exceeded",
        ));
    }
    Ok(bytes)
}

#[allow(clippy::needless_pass_by_value)] // Adapter for Result::map_err.
fn io_error(error: std::io::Error) -> ResourceError {
    unavailable(error.to_string())
}

fn unavailable(message: impl Into<String>) -> ResourceError {
    error(ResourceErrorKind::Unavailable, message)
}

fn error(kind: ResourceErrorKind, message: impl Into<String>) -> ResourceError {
    ResourceError {
        kind,
        message: message.into(),
    }
}
