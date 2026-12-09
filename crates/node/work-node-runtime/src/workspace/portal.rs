//! Online discovery/acquisition only. The configured native executable verifies
//! the prebuilt protocol in an isolated store; native management still owns install,
//! in-use fences and receipts. No catalog-provided command is parsed or executed.
use super::resources::{conflict, digest, immutable, invalid, plain_directory};
use super::{LocalError, LocalWorkspace, Path, PathBuf, WorkspaceError};
use futures_util::StreamExt;
mod download;
pub(super) use download::Downloads;
use download::{Lease, cancelled};
use serde::de::DeserializeOwned;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{io::Read, process::Stdio, time::Duration};
use work_downloads::{
    NetworkSettings, Url, append_path, official_cdn_asset, optional_url, required_url,
};
use work_node_api::api::{
    NativeKind, NativeManagement, NativeReceipt, NativeResource, NativeScope, PortalApi,
    PortalCatalog, PortalDownloadCancel, PortalInstall, PortalInstallReceipt, PortalOrigin,
    PortalPackage, PortalQuery, ProviderExtensionInstall, ProviderExtensionStatus,
    newer_resource_version,
};

const PROVIDER: &str = "rpi-provider";
const LEGACY_PROVIDERS: &str = "rpi-providers";
const PROVIDER_PACKAGES: &[&str] = &[PROVIDER, LEGACY_PROVIDERS];
const PROVIDERS_REPO: &str = "https://github.com/pi-rust/rpi-extension";

const MAX_JSON: usize = 1024 * 1024;
const MAX_LIBRARY: u64 = 128 * 1024 * 1024;

fn unavailable(message: &'static str) -> WorkspaceError {
    LocalError::PortalUnavailable(message).into()
}
fn repository(value: &str) -> Option<&str> {
    let slug = value.strip_prefix("https://github.com/")?;
    let mut parts = slug.split('/');
    let valid = |part: &str| {
        !part.is_empty()
            && part.len() <= 100
            && part != "."
            && part != ".."
            && !part.starts_with('-')
            && !part
                .rsplit_once('.')
                .is_some_and(|(_, suffix)| suffix.eq_ignore_ascii_case("git"))
            && part
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
    };
    (valid(parts.next()?) && valid(parts.next()?) && parts.next().is_none()).then_some(slug)
}
fn validate_request(request: &PortalInstall) -> Result<(), WorkspaceError> {
    let name = &request.name;
    if !request.trusted {
        return Err(invalid(
            "explicit trust authorization is required for online resources",
        ));
    }
    if name.is_empty()
        || name.len() > 96
        || !name.starts_with(|c: char| c.is_ascii_alphanumeric())
        || !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
        || request.version.len() > 128
        || semver::Version::parse(&request.version).is_err()
        || repository(&request.repository).is_none()
    {
        return Err(invalid(
            "expected exact package name, semantic version and HTTPS GitHub owner/repository",
        ));
    }
    if request.copy.is_some() && request.update.is_some() {
        return Err(invalid("a portal copy requires an empty destination"));
    }
    if let Some(update) = &request.update
        && (update.reference.len() != 64
            || !update
                .reference
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit())
            || !newer_resource_version(&request.version, &update.version))
    {
        return Err(invalid(
            "expected the exact installed reference and a newer release",
        ));
    }
    Ok(())
}
fn catalog_query(query: &PortalQuery) -> Result<Vec<(&'static str, String)>, WorkspaceError> {
    if !matches!(query.kind.as_str(), "" | "extension" | "skill" | "package")
        || !matches!(query.sort.as_str(), "name" | "recent" | "downloads")
        || !matches!(query.lang.as_str(), "zh" | "en")
        || query.category.len() > 96
        || query.q.len() > 256
        || query
            .category
            .chars()
            .chain(query.q.chars())
            .any(char::is_control)
        || query.page == 0
        || query.page > 10_000
        || !(1..=100).contains(&query.per_page)
    {
        return Err(invalid("invalid portal filter or pagination"));
    }
    Ok(vec![
        ("type", query.kind.clone()),
        ("category", query.category.clone()),
        ("q", query.q.clone()),
        ("sort", query.sort.clone()),
        ("lang", query.lang.clone()),
        ("page", query.page.to_string()),
        ("perPage", query.per_page.to_string()),
    ])
}
fn client(network: Option<&NetworkSettings>) -> Result<reqwest::Client, WorkspaceError> {
    let builder = reqwest::Client::builder();
    let builder = match network {
        Some(network) => network
            .configure(builder)
            .map_err(|_| unavailable("portal download proxy unavailable"))?,
        None => builder,
    };
    builder
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(concat!("rpi-work/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|_| unavailable("portal HTTP client unavailable"))
}
fn endpoint(kind: &str, name: Option<&str>) -> Result<Url, WorkspaceError> {
    let setting = match kind {
        "skill" => Some("RPI_WORK_SKILLS_PORTAL_URL"),
        "extension" => Some("RPI_WORK_EXTENSIONS_PORTAL_URL"),
        "package" => Some("RPI_WORK_PACKAGES_PORTAL_URL"),
        _ => None,
    };
    let configured = setting
        .map(optional_url)
        .transpose()
        .map_err(|error| invalid(&error))?
        .flatten();
    let base = configured
        .map_or_else(|| required_url("RPI_PORTAL_URL"), Ok)
        .map_err(|error| invalid(&error))?;
    Ok(match name {
        Some(name) => append_path(base, &["api", "packages", name]),
        None => append_path(base, &["api", "packages"]),
    })
}

fn extension_cdn(request: &PortalInstall) -> Result<Option<Url>, WorkspaceError> {
    let override_url = optional_url("RPI_CDN_BASE_URL").map_err(|error| invalid(&error))?;
    if std::env::var_os("RPI_CDN_BASE_URL").is_none()
        && PROVIDER_PACKAGES.contains(&request.name.as_str())
        && request.repository == PROVIDERS_REPO
    {
        return optional_url("RPI_WORK_PROVIDER_CDN_URL").map_err(|error| invalid(&error));
    }
    Ok(override_url)
}

async fn fetch<T: DeserializeOwned>(request: reqwest::RequestBuilder) -> Result<T, WorkspaceError> {
    let response = request
        .send()
        .await
        .map_err(|_| unavailable("portal unavailable"))?;
    if !response.status().is_success() {
        return Err(unavailable(
            "portal returned an unsuccessful status; refresh the catalog",
        ));
    }
    if response
        .content_length()
        .is_some_and(|len| len > MAX_JSON as u64)
    {
        return Err(unavailable("portal JSON exceeds size limit"));
    }
    let mut bytes = Vec::new();
    let mut chunks = response.bytes_stream();
    while let Some(chunk) = chunks.next().await {
        let chunk = chunk.map_err(|_| unavailable("portal response interrupted"))?;
        if bytes.len() + chunk.len() > MAX_JSON {
            return Err(unavailable("portal JSON exceeds size limit"));
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| unavailable("portal returned invalid metadata"))
}

fn copy_origin_path(data: &Path, facts: &Value) -> Option<PathBuf> {
    for field in [
        "path",
        "source",
        "recordedDigest",
        "kind",
        "name",
        "scope",
        "version",
    ] {
        facts[field].as_str()?;
    }
    let identity = serde_json::to_vec(
        &[
            "path",
            "source",
            "recordedDigest",
            "kind",
            "name",
            "scope",
            "version",
        ]
        .map(|field| &facts[field]),
    )
    .ok()?;
    Some(
        data.join("artifacts/portal-copies")
            .join(format!("{}.json", digest(&identity))),
    )
}

pub(super) fn record_copy_origin(
    data: &Path,
    receipt: &NativeReceipt,
    origin: &PortalOrigin,
) -> Result<(), WorkspaceError> {
    let facts = &receipt.observation["data"]["resource"];
    let path = copy_origin_path(data, facts)
        .ok_or_else(|| conflict("copied resource receipt is missing its provenance identity"))?;
    let bytes = serde_json::to_vec(origin).map_err(LocalError::from)?;
    immutable(&path, &bytes)
}

pub(super) fn installed_portal_origin(
    data: &Path,
    resource: &NativeResource,
) -> Option<PortalOrigin> {
    if resource.facts["ownership"] != "resource" || resource.facts["installed"] != true {
        return None;
    }
    if let Some(path) = copy_origin_path(data, &resource.facts)
        && path
            .parent()
            .is_some_and(|parent| plain_directory(parent, false).is_ok())
        && let Ok(value) = read_json(&path)
        && let Ok(origin) = serde_json::from_value::<PortalOrigin>(value)
        && origin.installed_kind() == resource.kind
        && repository(&origin.repository).is_some()
    {
        return Some(origin);
    }
    let root = data.join("artifacts/portal");
    let source = Path::new(resource.facts["source"].as_str()?)
        .strip_prefix(&root)
        .ok()?;
    let mut parts = source.components();
    let stage_name = parts.next()?.as_os_str().to_str()?;
    if !stage_name.starts_with("acquire-") || parts.next()?.as_os_str() != "agent" {
        return None;
    }
    let stage = root.join(stage_name);
    plain_directory(&stage, false).ok()?;
    let previous: PortalInstall =
        serde_json::from_value(read_json(&stage.join("request.json")).ok()?).ok()?;
    let origin = PortalOrigin {
        kind: previous.kind.unwrap_or(NativeKind::Extension),
        repository: previous.repository,
    };
    (repository(&origin.repository).is_some()
        && source
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_)))
        && origin.installed_kind() == resource.kind
        && previous.scope == resource.scope
        && previous.name == resource.name
        && resource.facts["version"] == previous.version)
        .then_some(origin)
}

pub(super) fn matches_portal_update(request: &PortalInstall, resource: &NativeResource) -> bool {
    let origin = PortalOrigin {
        kind: request.kind.unwrap_or(NativeKind::Extension),
        repository: request.repository.clone(),
    };
    request.update.as_ref().is_some_and(|update| {
        resource.reference == update.reference
            && resource.scope == request.scope
            && resource.kind == origin.installed_kind()
            && resource.name == request.name
            && resource.facts["version"] == update.version
            && resource.facts["portal"] == serde_json::json!(origin)
    })
}

pub(super) fn matches_portal_copy(request: &PortalInstall, resource: &NativeResource) -> bool {
    let origin = PortalOrigin {
        kind: request.kind.unwrap_or(NativeKind::Extension),
        repository: request.repository.clone(),
    };
    resource.kind == origin.installed_kind()
        && resource.copy_name() == Some(request.name.as_str())
        && resource.facts["version"] == request.version
        && resource.facts["portal"] == serde_json::json!(origin)
}

/// Fixed argv, same binary as the node host, no shell/build/force flags. HOME and
/// registry are isolated even when invoked from a desktop with existing installs.
fn installer(
    executable: &Path,
    stage: &Path,
    request: &PortalInstall,
    manifest: Option<&Url>,
    cdn: Option<&Url>,
    network: Option<&NetworkSettings>,
) -> Result<tokio::process::Command, WorkspaceError> {
    validate_request(request)?;
    let mut command = rpi_extcore::process::background_command(executable);
    command.env_clear();
    // OS loader and explicitly configured outbound-network settings only; never
    // inherit provider keys or RPI flags. Proxy credentials stay in environment,
    // never in argv, receipts or responses.
    for key in [
        "PATH",
        "SystemRoot",
        "WINDIR",
        "SYSTEMROOT",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "NO_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
        "no_proxy",
        "SSL_CERT_FILE",
        "SSL_CERT_DIR",
    ] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    if let Some(network) = network {
        command.envs(network.command_env());
    } else if let Some(prefix) = std::env::var_os("RPI_GITHUB_DOWNLOAD_PREFIX") {
        command.env("RPI_GITHUB_DOWNLOAD_PREFIX", prefix);
    }
    command
        .current_dir(stage)
        .env("HOME", stage)
        .env("USERPROFILE", stage)
        .env("RPI_CODING_AGENT_DIR", stage.join("agent"))
        .stdin(Stdio::null());
    if let Some(manifest) = manifest {
        command.args([
            "package",
            "install",
            &request.name,
            "--manifest",
            manifest.as_str(),
            "--scope",
            "global",
        ]);
    } else {
        command.args([
            "install",
            &request.name,
            "--github",
            repository(&request.repository).unwrap(),
            "--version",
            &request.version,
        ]);
        if let Some(cdn) = cdn {
            command.args(["--cdn", cdn.as_str()]);
        }
    }
    Ok(command)
}

fn package_manifest_url(base: Url, request: &PortalInstall) -> Url {
    let repo = repository(&request.repository).expect("validated portal repository");
    let (owner, repo) = repo.split_once('/').expect("validated repository slug");
    let (tag, filename) = if request.kind == Some(NativeKind::Skill) {
        (
            format!("v{}", request.version),
            format!("{}.json", request.name),
        )
    } else {
        (
            format!("{}-v{}", request.name, request.version),
            "release.json".into(),
        )
    };
    append_path(
        base,
        &[owner, repo, "releases", "download", &tag, &filename],
    )
}

fn read_json(path: &Path) -> Result<Value, WorkspaceError> {
    let meta = std::fs::symlink_metadata(path).map_err(LocalError::from)?;
    if !meta.is_file() || meta.file_type().is_symlink() || meta.len() > MAX_JSON as u64 {
        return Err(invalid("invalid staged acquisition receipt"));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .map_err(LocalError::from)?
        .take(MAX_JSON as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(LocalError::from)?;
    if bytes.len() > MAX_JSON {
        return Err(invalid("staged ledger exceeds limit"));
    }
    serde_json::from_slice(&bytes).map_err(|_| invalid("invalid staged acquisition receipt JSON"))
}
// The upstream installer verifies archive/original-library hashes BEFORE its
// mandatory macOS ad-hoc re-sign. Its ledger deliberately retains the original
// distribution digest. That digest is not the post-sign on-disk digest.
#[cfg(target_os = "macos")]
fn native_signing_transform(path: &Path) -> bool {
    let verified = std::process::Command::new("/usr/bin/codesign")
        .args(["--verify", "--strict"])
        .arg(path)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    if !verified {
        return false;
    }
    std::process::Command::new("/usr/bin/codesign")
        .arg("-dv")
        .arg(path)
        .output()
        .is_ok_and(|result| {
            result.status.success() && {
                let detail = String::from_utf8_lossy(&result.stderr);
                detail.lines().any(|s| s == "Identifier=com.rpi.native")
                    && detail.lines().any(|s| s == "Signature=adhoc")
            }
        })
}
#[cfg(not(target_os = "macos"))]
fn native_signing_transform(_path: &Path) -> bool {
    false
}

fn verified_library(
    stage: &Path,
    request: &PortalInstall,
) -> Result<(PathBuf, Value), WorkspaceError> {
    let agent = stage.join("agent");
    plain_directory(&agent, false)?;
    let ledger = read_json(&agent.join("native-packages.json"))?;
    let records = ledger
        .as_array()
        .ok_or_else(|| invalid("invalid prebuilt records"))?;
    if records.len() != 1 {
        return Err(invalid("isolated prebuilt store must contain one package"));
    }
    let record = &records[0];
    let prebuilt = &record["prebuilt"];
    if record["name"] != request.name
        || record["version"] != request.version
        || prebuilt["repository"] != request.repository
        || !prebuilt["target"].is_string()
        || !prebuilt["plugin_abi"].is_u64()
        || !prebuilt["manifest_sha256"].is_string()
    {
        return Err(invalid(
            "verified prebuilt identity does not match the reviewed request",
        ));
    }
    // Native extension installation currently copies ONE library, not sidecars.
    // Reject rather than silently produce an installation with missing runtime files.
    if prebuilt
        .get("assets")
        .is_some_and(|assets| assets.as_array().is_none_or(|a| !a.is_empty()))
    {
        return Err(invalid(
            "this extension requires runtime assets; this native import lane supports single-library extensions only",
        ));
    }
    let artifacts = record["artifacts"]
        .as_array()
        .ok_or_else(|| invalid("missing prebuilt artifacts"))?;
    if artifacts.len() != 1 {
        return Err(invalid("expected one verified native library"));
    }
    let filename = artifacts[0]
        .as_str()
        .ok_or_else(|| invalid("invalid native artifact name"))?;
    if filename.len() > 240
        || filename.starts_with('.')
        || !filename
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        || Path::new(filename).extension().and_then(|s| s.to_str())
            != Some(std::env::consts::DLL_EXTENSION)
    {
        return Err(invalid("nonportable native artifact path rejected"));
    }
    let extensions = agent.join("extensions");
    plain_directory(&extensions, false)?;
    let path = extensions.join(filename);
    let meta = std::fs::symlink_metadata(&path).map_err(LocalError::from)?;
    if !meta.is_file()
        || meta.file_type().is_symlink()
        || meta.len() == 0
        || meta.len() > MAX_LIBRARY
    {
        return Err(invalid("invalid native library file or size"));
    }
    let mut hash = Sha256::new();
    let mut file = std::fs::File::open(&path)
        .map_err(LocalError::from)?
        .take(MAX_LIBRARY + 1);
    let mut buf = [0; 8 * 1024];
    let mut size = 0u64;
    loop {
        let count = file.read(&mut buf).map_err(LocalError::from)?;
        if count == 0 {
            break;
        }
        size += count as u64;
        hash.update(&buf[..count]);
    }
    let actual = format!("{:x}", hash.finalize());
    if size != meta.len() || size > MAX_LIBRARY {
        return Err(invalid("staged library changed during readback"));
    }
    let transformed = prebuilt["library_sha256"] != actual;
    if transformed && !native_signing_transform(&path) {
        return Err(invalid(
            "staged library differs from verified prebuilt record without a supported native signing transformation",
        ));
    }
    let mut provenance = record.clone();
    provenance["stagedLibrarySha256"] = Value::String(actual);
    provenance["nativeAdhocResigned"] = Value::Bool(transformed);
    Ok((path, provenance))
}

fn verified_package(
    stage: &Path,
    request: &PortalInstall,
    manifest_url: &Url,
) -> Result<(PathBuf, Value), WorkspaceError> {
    let receipt = read_json(&stage.join("acquisition.json"))?;
    let facts = &receipt["data"]["resource"];
    let digest = facts["recordedDigest"]
        .as_str()
        .filter(|value| value.len() == 64);
    if receipt["success"] != true
        || receipt["operation"] != "install"
        || receipt["name"] != request.name
        || receipt["kind"] != "package"
        || receipt["scope"] != "global"
        || receipt["data"]["outcome"] != "installed"
        || facts["name"] != request.name
        || facts["version"] != request.version
        || facts["installed"] != true
        || facts["source"] != manifest_url.as_str()
        || digest.is_none_or(|digest| facts["observed"]["sha256"] != digest)
    {
        return Err(invalid(
            "staged Package receipt does not match the reviewed release",
        ));
    }
    let path = facts["path"]
        .as_str()
        .map(PathBuf::from)
        .ok_or_else(|| invalid("staged Package is missing its installed path"))?;
    let agent = stage.join("agent");
    plain_directory(&path, false)?;
    let source = path.canonicalize().map_err(LocalError::from)?;
    let agent = agent.canonicalize().map_err(LocalError::from)?;
    if source == agent || !source.starts_with(&agent) {
        return Err(invalid(
            "staged Package is outside the isolated agent store",
        ));
    }
    let manifest = read_json(&source.join("rpi-package.json"))?;
    if manifest["name"] != request.name || manifest["version"] != request.version {
        return Err(invalid(
            "staged Package manifest does not match the reviewed release",
        ));
    }
    Ok((source, receipt))
}

impl PortalApi for LocalWorkspace {
    type Error = WorkspaceError;

    async fn catalog(&self, query: PortalQuery) -> Result<PortalCatalog, Self::Error> {
        self.portal_packages(query).await
    }

    async fn install(
        &self,
        project: Option<&str>,
        request: PortalInstall,
    ) -> Result<PortalInstallReceipt, Self::Error> {
        self.portal_install_at(project, request, None)
            .await?
            .ok_or_else(|| conflict("portal download cancelled"))
    }

    async fn start_download(
        &self,
        project: Option<&str>,
        request: PortalInstall,
        download: &str,
        principal: &str,
    ) -> Result<Option<PortalInstallReceipt>, Self::Error> {
        self.portal_install_cancellable(project, request, download, principal)
            .await
    }

    fn cancel_download(
        &self,
        download: &str,
        principal: &str,
    ) -> Result<PortalDownloadCancel, Self::Error> {
        self.cancel_portal_download(download, principal)
    }
}

impl LocalWorkspace {
    pub async fn portal_packages(
        &self,
        query: PortalQuery,
    ) -> Result<PortalCatalog, WorkspaceError> {
        let filters = catalog_query(&query)?;
        let network = NetworkSettings::for_node();
        let catalog: PortalCatalog = fetch(
            client(network.as_ref())?
                .get(endpoint(&query.kind, None)?)
                .query(&filters),
        )
        .await?;
        if catalog.items.len() > query.per_page as usize || catalog.meta.page != query.page {
            return Err(unavailable("portal returned invalid pagination"));
        }
        Ok(catalog)
    }
    pub async fn portal_install(
        &self,
        project: &str,
        request: PortalInstall,
    ) -> Result<PortalInstallReceipt, WorkspaceError> {
        PortalApi::install(self, Some(project), request).await
    }

    pub async fn portal_install_global(
        &self,
        request: PortalInstall,
    ) -> Result<PortalInstallReceipt, WorkspaceError> {
        PortalApi::install(self, None, request).await
    }

    pub async fn portal_install_cancellable(
        &self,
        project: Option<&str>,
        request: PortalInstall,
        id: &str,
        owner: &str,
    ) -> Result<Option<PortalInstallReceipt>, WorkspaceError> {
        let download = self.inner.portal_downloads.register(id, owner)?;
        self.portal_install_at(project, request, Some(&download))
            .await
    }

    pub fn cancel_portal_download(
        &self,
        id: &str,
        owner: &str,
    ) -> Result<PortalDownloadCancel, WorkspaceError> {
        self.inner.portal_downloads.cancel(id, owner)
    }

    #[expect(
        clippy::too_many_lines,
        reason = "Keep authorization, cancellation and the native install commit in one flow"
    )]
    async fn portal_install_at(
        &self,
        project: Option<&str>,
        request: PortalInstall,
        download: Option<&Lease<'_>>,
    ) -> Result<Option<PortalInstallReceipt>, WorkspaceError> {
        validate_request(&request)?;
        // Authorize the target before network, staging or process side effects.
        match project {
            Some(project) => {
                self.project_service(project)?;
            }
            None if request.scope == NativeScope::Global => {
                self.service_for_root(&self.inner.control_root)?;
            }
            None => return Err(invalid("node-only installation requires global scope")),
        }
        if let Some(source) = request.copy.clone() {
            let _serial = tokio::select! {
                biased;
                () = cancelled(download) => return Ok(None),
                lock = self.inner.portal_install.lock() => lock,
            };
            if download.is_some_and(|download| !download.begin_install()) {
                return Ok(None);
            }
            let provenance = serde_json::json!({"copiedFrom": source});
            let operation = NativeManagement::Copy {
                source,
                scope: request.scope,
                trusted: true,
            };
            let native = self
                .manage_resource_at(project, operation, true, Some(request))
                .await?;
            return Ok(Some(PortalInstallReceipt { native, provenance }));
        }
        let kind = request.kind.unwrap_or(NativeKind::Extension);
        let catalog = match kind {
            NativeKind::Package => "package",
            NativeKind::Skill => "skill",
            NativeKind::Extension => "extension",
        };
        let network = NetworkSettings::for_node();
        let prepare = async {
            let slot = self
                .inner
                .portal_downloads
                .slots
                .acquire()
                .await
                .map_err(|_| LocalError::Shutdown)?;
            let package: PortalPackage =
                fetch(client(network.as_ref())?.get(endpoint(catalog, Some(&request.name))?))
                    .await?;
            if package.name != request.name
                || package.version != request.version
                || package.repository != request.repository
            {
                return Err(invalid(
                    "portal identity/version changed; refresh and explicitly review again",
                ));
            }
            if package.build_mode != "prebuilt" || package.kind != catalog {
                return Err(invalid(
                    "portal resource type changed or no prebuilt release is available",
                ));
            }
            if request.update.is_some() {
                let current = match project {
                    Some(project) => self.native_catalog(project).await?,
                    None => self.native_global_catalog().await?,
                };
                if !current
                    .resources
                    .iter()
                    .any(|resource| matches_portal_update(&request, resource))
                {
                    return Err(conflict(
                        "installed portal resource changed; refresh and review the update again",
                    ));
                }
            }
            Ok(slot)
        };
        let slot = tokio::select! {
            biased;
            () = cancelled(download) => return Ok(None),
            result = prepare => result?,
        };
        let stage = self
            .acquire_portal_release(&request, network.as_ref(), download)
            .await?;
        drop(slot);
        let Some((stage, source, provenance)) = stage else {
            return Ok(None);
        };
        let _serial = tokio::select! {
            biased;
            () = cancelled(download) => return Ok(None),
            lock = self.inner.portal_install.lock() => lock,
        };
        if download.is_some_and(|download| !download.begin_install()) {
            return Ok(None);
        }
        // Keep the staged source across uncertain native commits.
        let stage = stage.keep();
        // Each skill catalog entry is a versioned Package containing a set of skills.
        let installed_kind = match kind {
            NativeKind::Skill | NativeKind::Package => NativeKind::Package,
            NativeKind::Extension => NativeKind::Extension,
        };
        let source = source.to_string_lossy().into_owned();
        let operation = match &request.update {
            Some(update) => NativeManagement::Update {
                reference: update.reference.clone(),
                source,
                version: Some(request.version.clone()),
                trusted: true,
            },
            None => NativeManagement::Install {
                scope: request.scope,
                kind: installed_kind,
                name: request.name.clone(),
                source,
                version: Some(request.version.clone()),
                trusted: true,
            },
        };
        // The native scope lease is shared by packages, skills and extensions.
        let native = self
            .manage_resource_at(
                project,
                operation,
                true,
                request.update.is_some().then_some(request),
            )
            .await?;
        let receipt = PortalInstallReceipt { native, provenance };
        std::fs::write(
            stage.join("receipt.json"),
            serde_json::to_vec(&receipt).map_err(LocalError::from)?,
        )
        .map_err(LocalError::from)?;
        Ok(Some(receipt))
    }

    pub async fn provider_extension_installed(&self) -> Result<bool, WorkspaceError> {
        let _lease = self.inner.lifecycle.read().await;
        let service = self.service_for_root(&self.inner.control_root)?;
        self.global_extension_exists(&service, PROVIDER_PACKAGES)
            .await
    }

    pub async fn provider_extension_install(
        &self,
        request: ProviderExtensionInstall,
    ) -> Result<ProviderExtensionStatus, WorkspaceError> {
        if !request.trusted {
            return Err(invalid(
                "explicit trust authorization is required for the provider extension",
            ));
        }
        let service = {
            let _lease = self.inner.lifecycle.read().await;
            let service = self.service_for_root(&self.inner.control_root)?;
            if self
                .global_extension_exists(&service, PROVIDER_PACKAGES)
                .await?
            {
                return Ok(ProviderExtensionStatus::AlreadyInstalled);
            }
            service
        };
        let network = NetworkSettings::for_node();
        let package: PortalPackage =
            fetch(client(network.as_ref())?.get(endpoint("extension", Some(PROVIDER))?)).await?;
        if package.name != PROVIDER
            || package.repository != PROVIDERS_REPO
            || package.kind != "extension"
            || package.build_mode != "prebuilt"
        {
            return Err(unavailable(
                "official rpi-provider prebuilt release unavailable",
            ));
        }
        let request = PortalInstall {
            name: PROVIDER.into(),
            version: package.version,
            repository: PROVIDERS_REPO.into(),
            scope: NativeScope::Global,
            kind: Some(NativeKind::Extension),
            trusted: true,
            update: None,
            copy: None,
        };
        validate_request(&request)?;
        let (stage, source, provenance) = self
            .acquire_portal_release(&request, network.as_ref(), None)
            .await?
            .ok_or_else(|| conflict("provider download cancelled"))?;
        let _serial = self.inner.portal_install.lock().await;
        let stage = stage.keep();
        let Some(native) = self
            .install_global_extension(service, request.name, source, request.version.clone())
            .await?
        else {
            return Ok(ProviderExtensionStatus::AlreadyInstalled);
        };
        let success = native.success;
        let receipt = PortalInstallReceipt { native, provenance };
        std::fs::write(
            stage.join("receipt.json"),
            serde_json::to_vec(&receipt).map_err(LocalError::from)?,
        )
        .map_err(LocalError::from)?;
        if !success {
            return Err(unavailable(
                "native installation of rpi-provider failed; see the node's portal receipt",
            ));
        }
        Ok(ProviderExtensionStatus::Installed {
            version: request.version,
        })
    }

    async fn acquire_portal_release(
        &self,
        request: &PortalInstall,
        network: Option<&NetworkSettings>,
        download: Option<&Lease<'_>>,
    ) -> Result<Option<(tempfile::TempDir, PathBuf, Value)>, WorkspaceError> {
        let (manifest, cdn) = match request.kind {
            Some(NativeKind::Package | NativeKind::Skill) => {
                let base = required_url("RPI_WORK_PACKAGE_RELEASES_URL")
                    .map_err(|error| invalid(&error))?;
                (Some(package_manifest_url(base, request)), None)
            }
            _ => (None, extension_cdn(request)?),
        };
        if let Some(mirror) = manifest.as_ref().and_then(official_cdn_asset)
            && let Ok(Ok(acquisition)) = tokio::time::timeout(
                Duration::from_secs(30),
                self.acquire_portal_from(request, network, Some(mirror), None, download),
            )
            .await
        {
            return Ok(acquisition);
        }
        if let Some(cdn) = cdn {
            // Older hosts allow a single CDN request to outlive our whole
            // acquisition budget. Restart a stalled download in a fresh stage.
            if let Ok(result) = tokio::time::timeout(
                Duration::from_secs(55),
                self.acquire_portal_from(request, network, None, Some(cdn), download),
            )
            .await
            {
                return result;
            }
        }
        self.acquire_portal_from(request, network, manifest, None, download)
            .await
    }

    async fn acquire_portal_from(
        &self,
        request: &PortalInstall,
        network: Option<&NetworkSettings>,
        manifest: Option<Url>,
        cdn: Option<Url>,
        download: Option<&Lease<'_>>,
    ) -> Result<Option<(tempfile::TempDir, PathBuf, Value)>, WorkspaceError> {
        let root = std::fs::canonicalize(&self.inner.data)
            .map_err(LocalError::from)?
            .join("artifacts/portal");
        plain_directory(&root, true)?;
        let stage = tempfile::Builder::new()
            .prefix("acquire-")
            .tempdir_in(&root)
            .map_err(LocalError::from)?;
        let path = stage.path();
        std::fs::write(
            path.join("request.json"),
            serde_json::to_vec(request).map_err(LocalError::from)?,
        )
        .map_err(LocalError::from)?;
        let executable = std::fs::canonicalize(&self.inner.executable).map_err(LocalError::from)?;
        let log = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(path.join("installer.log"))
            .map_err(LocalError::from)?;
        let mut command = installer(
            &executable,
            path,
            request,
            manifest.as_ref(),
            cdn.as_ref(),
            network,
        )?;
        let output = if manifest.is_some() {
            std::fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(path.join("acquisition.json"))
                .map_err(LocalError::from)?
        } else {
            log.try_clone().map_err(LocalError::from)?
        };
        command.stdout(output).stderr(log).kill_on_drop(true);
        let mut child = command.spawn().map_err(LocalError::from)?;
        let status = tokio::select! {
            biased;
            () = cancelled(download) => {
                let _ = child.kill().await;
                let _ = child.wait().await;
                return Ok(None);
            }
            result = tokio::time::timeout(Duration::from_secs(120), child.wait()) => result,
        };
        let status = if let Ok(status) = status {
            status.map_err(LocalError::from)?
        } else {
            let _ = child.kill().await;
            let _ = child.wait().await;
            let _ = stage.keep();
            return Err(unavailable(
                "prebuilt acquisition timed out; no native installation was attempted",
            ));
        };
        if !status.success() {
            let _ = stage.keep();
            return Err(unavailable(
                "prebuilt acquisition failed (platform, SDK ABI, release or network); no native installation was attempted. Inspect the node portal staging installer.log",
            ));
        }
        let verify_request = request.clone();
        tokio::task::spawn_blocking(move || {
            let verified = match manifest {
                Some(url) => verified_package(stage.path(), &verify_request, &url),
                None => verified_library(stage.path(), &verify_request),
            };
            match verified {
                Ok((source, provenance)) => Ok(Some((stage, source, provenance))),
                Err(error) => {
                    let _ = stage.keep();
                    Err(error)
                }
            }
        })
        .await
        .map_err(|_| unavailable("prebuilt verification worker failed"))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use work_node_api::api::NativeScope;
    fn request() -> PortalInstall {
        PortalInstall {
            name: "rpi-todo".into(),
            version: "0.3.4".into(),
            repository: "https://github.com/pi-rust/rpi-extension".into(),
            scope: NativeScope::Project,
            kind: None,
            trusted: true,
            update: None,
            copy: None,
        }
    }
    #[test]
    fn portal_update_is_pinned_to_the_owned_installation_and_a_newer_release() {
        use work_node_api::api::PortalUpdate;
        let root = tempfile::tempdir().unwrap();
        let data = root.path().canonicalize().unwrap();
        let stage = data.join("artifacts/portal/acquire-original");
        std::fs::create_dir_all(stage.join("agent/extensions")).unwrap();
        let original = request();
        std::fs::write(
            stage.join("request.json"),
            serde_json::to_vec(&original).unwrap(),
        )
        .unwrap();
        let reference = "1".repeat(64);
        let mut resource = NativeResource {
            reference: reference.clone(),
            scope: original.scope,
            kind: NativeKind::Extension,
            name: original.name.clone(),
            facts: serde_json::json!({
                "ownership": "resource", "installed": true, "version": original.version,
                "source": stage.join("agent/extensions/library")
            }),
        };
        let origin = installed_portal_origin(&data, &resource).unwrap();
        resource.facts["portal"] = serde_json::json!(origin);
        let mut update = PortalInstall {
            version: "0.3.10".into(),
            update: Some(PortalUpdate {
                reference,
                version: original.version.clone(),
            }),
            ..original
        };
        assert!(validate_request(&update).is_ok());
        assert!(matches_portal_update(&update, &resource));
        resource.scope = NativeScope::Global;
        assert!(installed_portal_origin(&data, &resource).is_none());
        assert!(!matches_portal_update(&update, &resource));
        resource.scope = NativeScope::Project;
        resource.facts["version"] = serde_json::json!("0.3.5");
        assert!(!matches_portal_update(&update, &resource));
        resource.facts["version"] = serde_json::json!("0.3.4");
        update.repository = "https://github.com/example/other".into();
        assert!(!matches_portal_update(&update, &resource));
        update.version = "0.3.3".into();
        assert!(validate_request(&update).is_err());
        resource.facts["source"] = serde_json::json!(data.join("local/library"));
        assert!(installed_portal_origin(&data, &resource).is_none());
    }

    #[test]
    fn command_is_structured_pinned_and_isolated() {
        let req = request();
        let cdn = Url::parse("https://mirror.test/extensions").unwrap();
        let network =
            NetworkSettings::parse("http://127.0.0.1:7890", "", "https://gh-proxy.org").unwrap();
        let command = installer(
            Path::new("/native/rpi"),
            Path::new("/owned/stage"),
            &req,
            None,
            Some(&cdn),
            Some(&network),
        )
        .unwrap();
        let command = command.as_std();
        assert_eq!(
            command
                .get_args()
                .map(|s| s.to_str().unwrap())
                .collect::<Vec<_>>(),
            [
                "install",
                "rpi-todo",
                "--github",
                "pi-rust/rpi-extension",
                "--version",
                "0.3.4",
                "--cdn",
                "https://mirror.test/extensions"
            ]
        );
        let env: std::collections::HashMap<_, _> = command.get_envs().collect();
        for (key, value) in network.command_env() {
            assert_eq!(
                env.get(std::ffi::OsStr::new(key)),
                Some(&Some(std::ffi::OsStr::new(value)))
            );
        }
        assert_eq!(
            env.get(std::ffi::OsStr::new("RPI_CODING_AGENT_DIR"))
                .unwrap()
                .unwrap(),
            Path::new("/owned/stage/agent").as_os_str()
        );
    }
    #[test]
    fn staged_package_must_match_reviewed_release_and_stay_in_the_agent_store() {
        let mut req = request();
        req.kind = Some(NativeKind::Package);
        req.scope = NativeScope::Global;
        let stage = tempfile::tempdir().unwrap();
        let stage = stage.path().canonicalize().unwrap();
        let source = stage.join("agent/packages").join(&req.name);
        std::fs::create_dir_all(&source).unwrap();
        std::fs::write(
            source.join("rpi-package.json"),
            json!({"name": req.name, "version": req.version}).to_string(),
        )
        .unwrap();
        let release = "https://mirror.test/packages/pi-rust/rpi-extension/releases/download/rpi-todo-v0.3.4/release.json";
        let manifest =
            package_manifest_url(Url::parse("https://mirror.test/packages/").unwrap(), &req);
        let command = installer(
            Path::new("/native/rpi"),
            &stage,
            &req,
            Some(&manifest),
            None,
            Some(&NetworkSettings::default()),
        )
        .unwrap();
        assert_eq!(
            command.as_std().get_args().collect::<Vec<_>>(),
            [
                "package",
                "install",
                "rpi-todo",
                "--manifest",
                release,
                "--scope",
                "global"
            ]
        );
        let hash = "a".repeat(64);
        let mut receipt = json!({
            "success": true, "name": req.name, "kind": "package", "scope": "global", "operation": "install",
            "data": {"outcome": "installed", "resource": {
                "name": req.name, "version": req.version, "installed": true, "path": source,
                "source": release, "recordedDigest": hash, "observed": {"sha256": hash}
            }}
        });
        let save = |receipt: &Value| {
            std::fs::write(stage.join("acquisition.json"), receipt.to_string()).unwrap();
        };
        save(&receipt);
        assert_eq!(
            verified_package(&stage, &req, &manifest).unwrap().0,
            source.canonicalize().unwrap()
        );
        receipt["data"]["resource"]["version"] = json!("0.3.5");
        save(&receipt);
        assert!(verified_package(&stage, &req, &manifest).is_err());
        receipt["data"]["resource"]["version"] = json!(req.version);
        receipt["data"]["resource"]["path"] = json!(stage);
        save(&receipt);
        assert!(verified_package(&stage, &req, &manifest).is_err());
    }

    #[test]
    fn skill_bundle_uses_its_versioned_release_manifest() {
        let req = PortalInstall {
            name: "rpi-skills-rust".into(),
            repository: "https://github.com/pi-rust/rpi-skills".into(),
            kind: Some(NativeKind::Skill),
            ..request()
        };
        let manifest = package_manifest_url(Url::parse("https://github.com/").unwrap(), &req);
        let expected =
            "https://github.com/pi-rust/rpi-skills/releases/download/v0.3.4/rpi-skills-rust.json";
        assert_eq!(manifest.as_str(), expected);
        let command = installer(
            Path::new("/native/rpi"),
            Path::new("/owned/stage"),
            &req,
            Some(&manifest),
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            command.as_std().get_args().collect::<Vec<_>>(),
            [
                "package",
                "install",
                "rpi-skills-rust",
                "--manifest",
                expected,
                "--scope",
                "global"
            ]
        );
    }

    #[test]
    fn refuses_untrusted_or_command_like_sources() {
        let mut req = request();
        req.trusted = false;
        assert!(validate_request(&req).is_err());
        for value in ["--build", "x;touch tmp", "../x", "x y"] {
            let mut req = request();
            req.name = value.into();
            assert!(validate_request(&req).is_err());
        }
        for value in [
            "https://evil.invalid/pi-rust/rpi-extension",
            "https://github.com/owner/repo/extra",
            "https://github.com/owner/repo?x=y",
            "https://github.com/owner/repo.git",
            "https://github.com/../repo",
        ] {
            let mut req = request();
            req.repository = value.into();
            assert!(validate_request(&req).is_err());
        }
        let mut req = request();
        req.version = "latest".into();
        assert!(validate_request(&req).is_err());
    }
    #[test]
    fn filters_are_bounded_and_pagination_explicit() {
        assert!(catalog_query(&PortalQuery::default()).is_ok());
        let mut query = PortalQuery {
            per_page: 101,
            ..PortalQuery::default()
        };
        assert!(catalog_query(&query).is_err());
        query.per_page = 24;
        query.page = 0;
        assert!(catalog_query(&query).is_err());
    }
    #[test]
    fn staged_ledger_must_match_bytes_identity_and_single_library() {
        let root = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(root.path()).unwrap();
        let extensions = root.join("agent/extensions");
        std::fs::create_dir_all(&extensions).unwrap();
        let filename = format!("todo.{}", std::env::consts::DLL_EXTENSION);
        std::fs::write(extensions.join(&filename), b"verified bytes").unwrap();
        let hash = format!("{:x}", Sha256::digest(b"verified bytes"));
        let req = request();
        let mut record = json!({"name": req.name, "version": req.version, "artifacts": [filename], "prebuilt": {"repository":req.repository, "target":"test", "manifest_sha256":"a".repeat(64), "plugin_abi":4, "library_sha256":hash}});
        let save = |r: &Value| {
            std::fs::write(
                root.join("agent/native-packages.json"),
                serde_json::to_vec(&vec![r]).unwrap(),
            )
            .unwrap();
        };
        save(&record);
        assert!(verified_library(&root, &req).is_ok());
        record["prebuilt"]["assets"] = json!([{"path":"runtime/main.mjs"}]);
        save(&record);
        assert!(verified_library(&root, &req).is_err());
        record["prebuilt"]["assets"] = json!([]);
        save(&record);
        std::fs::write(extensions.join(&filename), b"tampered bytes").unwrap();
        assert!(verified_library(&root, &req).is_err());
    }
}
