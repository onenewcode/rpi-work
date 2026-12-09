//! Device-wide archive plugin registrations. Native resources have their own owner.
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
};

use fs2::FileExt;
use serde::{Deserialize, Serialize};
use work_plugin_api::{
    Archive, Contribution, InspectorBundle, MAX_ARCHIVE_BYTES, Manifest, canonical_plugin_id,
    is_digest,
};

use super::{is_builtin, legacy_catalog_at, open_lock, settings_directory, write_settings};

const MAX_BYTES: u64 = 1024 * 1024;
const MAX_PLUGINS: usize = 24;
const V1_FILE: &str = "gpui-plugin-archives.json";
const V2_FILE: &str = "gpui-plugin-archives-v2.json";

#[derive(Clone, Copy, Default)]
enum Format {
    #[default]
    V1,
    V2,
}

impl Format {
    fn path(self, directory: &Path) -> PathBuf {
        directory.join(match self {
            Self::V1 => V1_FILE,
            Self::V2 => V2_FILE,
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub manifest: Manifest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    pub sha256: String,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub development: bool,
    /// Capabilities approved for this record's archive SHA-256.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub inspector_grants: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    inspector_bundle_sha256: Option<String>,
}

impl Record {
    pub fn inspector_html(&self, contribution: &str) -> Result<Option<String>, String> {
        self.inspector_html_at(&settings_directory()?, contribution)
    }

    fn inspector_html_at(
        &self,
        directory: &Path,
        contribution: &str,
    ) -> Result<Option<String>, String> {
        Ok(self
            .inspector_bundle_at(directory)?
            .and_then(|bundle| bundle.html(contribution).map(str::to_owned)))
    }

    /// Loads the inspector for this snapshot. Action dispatch must use the current registry.
    pub fn inspector_bundle(&self) -> Result<Option<InspectorBundle>, String> {
        self.inspector_bundle_at(&settings_directory()?)
    }

    fn inspector_bundle_at(&self, directory: &Path) -> Result<Option<InspectorBundle>, String> {
        if !self.enabled || self.manifest.schema_version != 2 {
            return Ok(None);
        }
        let path = inspector_path(directory, &self.sha256)?;
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_file() => {}
            Ok(_) => return Err("Expected a regular desktop component file".into()),
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.to_string()),
        }
        let file = match File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.to_string()),
        };
        let mut bytes = Vec::new();
        file.take(InspectorBundle::MAX_STORED_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| error.to_string())?;
        let bundle = InspectorBundle::from_stored(&bytes, &self.manifest)?;
        match &self.inspector_bundle_sha256 {
            Some(expected) if expected != bundle.sha256() => {
                return Err("Desktop inspector bundle SHA-256 does not match the registry".into());
            }
            None if !bundle.actions().is_empty() => {
                return Err(
                    "An inspector with actions requires a registered bundle SHA-256".into(),
                );
            }
            _ => {}
        }
        if !bundle.actions().is_empty() && self.inspector_grants.is_empty() {
            return Ok(None);
        }
        validate_inspector_grants(Some(&bundle), &self.inspector_grants)?;
        Ok(Some(bundle))
    }
}

fn validate_inspector_grants(
    inspector: Option<&InspectorBundle>,
    grants: &BTreeSet<String>,
) -> Result<(), String> {
    let requested: BTreeSet<_> = inspector
        .into_iter()
        .flat_map(|bundle| bundle.actions().values())
        .map(|action| action.capability.as_str())
        .collect();
    let granted: BTreeSet<_> = grants.iter().map(String::as_str).collect();
    if requested != granted {
        let missing: Vec<_> = requested.difference(&granted).copied().collect();
        let unexpected: Vec<_> = granted.difference(&requested).copied().collect();
        return Err(format!(
            "Inspector grants must match the requested capabilities exactly (missing: {missing:?}, unexpected: {unexpected:?})"
        ));
    }
    Ok(())
}

fn inspector_path(directory: &Path, sha256: &str) -> Result<PathBuf, String> {
    if !is_digest(sha256) {
        return Err("Invalid plugin archive SHA-256".into());
    }
    Ok(directory
        .join("gpui-plugin-inspectors")
        .join(format!("{sha256}.json")))
}

fn archive_path(directory: &Path, sha256: &str) -> Result<PathBuf, String> {
    if !is_digest(sha256) {
        return Err("Invalid plugin archive SHA-256".into());
    }
    Ok(directory
        .join("gpui-plugin-tars")
        .join(format!("{sha256}.tar")))
}

fn retire_artifacts(directory: &Path, sha256: &str) {
    for path in [
        inspector_path(directory, sha256),
        archive_path(directory, sha256),
    ]
    .into_iter()
    .flatten()
    {
        if let Err(error) = fs::remove_file(path)
            && error.kind() != ErrorKind::NotFound
        {
            eprintln!("Desktop plugin cleanup: {error}");
        }
    }
}

#[derive(Debug)]
pub enum ExportError {
    MissingArchive,
    DestinationExists,
    Failed(String),
}

/// Device-wide archive registrations shared by the desktop and CLI.
///
/// The first committed v2 manifest copies the active registry into the v2 file.
/// Older clients can still open the v1 file as a rollback snapshot. Once v2 exists,
/// current clients use it exclusively, even when empty. Edits by an older client
/// affect only its v1 view, so removed plugins cannot reappear in the current view.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Store {
    #[serde(default)]
    pub revision: u64,
    records: Vec<Record>,
    #[serde(skip)]
    format: Format,
}

impl Store {
    pub fn load() -> Result<Self, String> {
        Self::load_at(&settings_directory()?)
    }

    fn load_at(directory: &Path) -> Result<Self, String> {
        if let Some(store) = Self::read_at(directory, Format::V2)? {
            return Ok(store);
        }
        let fallback = Self::read_at(directory, Format::V1);
        // A concurrent migration can commit while reading the v1 snapshot.
        if let Some(store) = Self::read_at(directory, Format::V2)? {
            return Ok(store);
        }
        Ok(fallback?.unwrap_or_default())
    }

    fn read_at(directory: &Path, format: Format) -> Result<Option<Self>, String> {
        let file = match File::open(format.path(directory)) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.to_string()),
        };
        let mut bytes = Vec::new();
        file.take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| error.to_string())?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err("The plugin registration exceeds the device storage limit".into());
        }
        let mut store: Self = serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
        store.format = format;
        let mut ids = std::collections::HashSet::new();
        if store.records.len() > MAX_PLUGINS
            || store
                .records
                .iter()
                .any(|record| !is_digest(&record.sha256) || !ids.insert(&record.manifest.id))
        {
            return Err("Invalid installed plugin records".into());
        }
        Ok(Some(store))
    }

    #[must_use]
    pub fn records(&self) -> &[Record] {
        &self.records
    }

    /// Admit an action against the current registry. Hold the guard until local
    /// dispatch starts so a concurrent registry writer cannot revoke in between.
    pub fn admit_inspector_call(
        revision: u64,
        plugin: &str,
        sha256: &str,
        capability: &str,
    ) -> Result<InspectorAdmission, String> {
        Self::admit_inspector_call_at(&settings_directory()?, revision, plugin, sha256, capability)
    }

    fn admit_inspector_call_at(
        directory: &Path,
        revision: u64,
        plugin: &str,
        sha256: &str,
        capability: &str,
    ) -> Result<InspectorAdmission, String> {
        let file = open_lock(&directory.join("gpui-plugin-archives.lock"))?;
        FileExt::try_lock_shared(&file)
            .map_err(|error| format!("Plugin registry is busy or unavailable: {error}"))?;
        let store = Self::load_at(directory)?;
        if store.revision != revision
            || !store.records.iter().any(|record| {
                record.enabled
                    && record.manifest.id == plugin
                    && record.sha256 == sha256
                    && record.inspector_grants.contains(capability)
            })
        {
            return Err("Inspector capability grant changed".into());
        }
        Ok(InspectorAdmission { _lock: file })
    }

    pub fn install(
        current: &Archive,
        source: Option<String>,
        previous: Option<&Record>,
    ) -> Result<Pending, String> {
        Self::install_with_inspector_grants(current, source, previous, BTreeSet::new())
    }

    pub fn install_with_inspector_grants(
        current: &Archive,
        source: Option<String>,
        previous: Option<&Record>,
        grants: BTreeSet<String>,
    ) -> Result<Pending, String> {
        Self::install_archive_at(&settings_directory()?, current, source, previous, grants)
    }

    pub fn export_archive(record: &Record, destination: &Path) -> Result<(), ExportError> {
        let directory = settings_directory().map_err(ExportError::Failed)?;
        Self::export_archive_at(&directory, record, destination)
    }

    fn export_archive_at(
        directory: &Path,
        record: &Record,
        destination: &Path,
    ) -> Result<(), ExportError> {
        let bytes = {
            let _lock = lock(directory).map_err(ExportError::Failed)?;
            let store = Self::load_at(directory).map_err(ExportError::Failed)?;
            let current = store
                .records
                .iter()
                .find(|current| current.manifest.id == record.manifest.id);
            check_previous(current, Some(record)).map_err(ExportError::Failed)?;
            let source = archive_path(directory, &record.sha256).map_err(ExportError::Failed)?;
            match fs::symlink_metadata(&source) {
                Ok(metadata) if metadata.is_file() => (),
                Ok(_) => {
                    return Err(ExportError::Failed(
                        "Expected a regular cached plugin TAR".into(),
                    ));
                }
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    return Err(ExportError::MissingArchive);
                }
                Err(error) => return Err(ExportError::Failed(error.to_string())),
            }
            let bytes = Archive::read_bytes(&source).map_err(ExportError::Failed)?;
            if Archive::digest(&bytes) != record.sha256 {
                return Err(ExportError::Failed(
                    "Cached plugin TAR SHA-256 does not match its registration".into(),
                ));
            }
            bytes
        };
        let parent = destination
            .parent()
            .ok_or_else(|| ExportError::Failed("Missing export directory".into()))?;
        let mut stage = tempfile::NamedTempFile::new_in(parent)
            .map_err(|error| ExportError::Failed(error.to_string()))?;
        stage
            .write_all(&bytes)
            .and_then(|()| stage.as_file().sync_all())
            .map_err(|error| ExportError::Failed(error.to_string()))?;
        stage.persist_noclobber(destination).map_err(|error| {
            if error.error.kind() == ErrorKind::AlreadyExists {
                ExportError::DestinationExists
            } else {
                ExportError::Failed(error.to_string())
            }
        })?;
        Ok(())
    }

    /// Refresh an explicitly selected development archive or unload it when removed.
    pub fn reload_development_archive(path: &Path, host_version: &str) -> Result<Self, String> {
        Self::reload_development_archive_at(&settings_directory()?, path, host_version)
    }

    fn reload_development_archive_at(
        directory: &Path,
        path: &Path,
        host_version: &str,
    ) -> Result<Self, String> {
        if !path.is_absolute() {
            return Err("Select an absolute development archive path".into());
        }
        let source = path
            .to_str()
            .ok_or("Development archive path must be UTF-8")?;
        match fs::metadata(path) {
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return Self::unload_missing_development_archive(directory, path, source);
            }
            Err(error) => return Err(error.to_string()),
            Ok(_) => {}
        }
        let (archive, bytes) = Archive::read(path, host_version)?;
        if archive.manifest().needs_local_resources()
            || archive
                .inspector_bundle()
                .is_some_and(|bundle| !bundle.actions().is_empty())
        {
            return Err(
                "Development reload requires an archive without native resources or panel grants"
                    .into(),
            );
        }
        let current = Self::load_at(directory)?;
        if current.records().iter().any(|record| {
            record.development
                && record.source.as_deref() == Some(source)
                && record.sha256 == archive.sha256()
        }) && archive_path(directory, archive.sha256())?.is_file()
        {
            return Ok(current);
        }
        Self::install_archive_with_mode(
            directory,
            &archive,
            Some(source.to_owned()),
            None,
            BTreeSet::new(),
            true,
        )?
        .commit_with_archive(&bytes)
    }

    fn unload_missing_development_archive(
        directory: &Path,
        path: &Path,
        source: &str,
    ) -> Result<Self, String> {
        let _lock = lock(directory)?;
        let mut store = Self::load_at(directory)?;
        match fs::metadata(path) {
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error.to_string()),
            Ok(_) => return Ok(store),
        }
        let mut retired = BTreeSet::new();
        store.records.retain(|record| {
            if record.development && record.source.as_deref() == Some(source) {
                retired.insert(record.sha256.clone());
                false
            } else {
                true
            }
        });
        if !retired.is_empty() {
            store.bump_revision()?;
            store.save_at(directory)?;
            for digest in retired {
                if !store.records.iter().any(|record| record.sha256 == digest) {
                    retire_artifacts(directory, &digest);
                }
            }
        }
        Ok(store)
    }

    fn install_archive_at(
        directory: &Path,
        current: &Archive,
        source: Option<String>,
        previous: Option<&Record>,
        grants: BTreeSet<String>,
    ) -> Result<Pending, String> {
        Self::install_archive_with_mode(directory, current, source, previous, grants, false)
    }

    fn install_archive_with_mode(
        directory: &Path,
        current: &Archive,
        source: Option<String>,
        previous: Option<&Record>,
        grants: BTreeSet<String>,
        development: bool,
    ) -> Result<Pending, String> {
        let inspector = current.inspector_bundle();
        validate_inspector_grants(inspector, &grants)?;
        let record = Record {
            manifest: current.manifest().clone(),
            source,
            sha256: current.sha256().into(),
            enabled: true,
            development,
            inspector_grants: grants,
            inspector_bundle_sha256: inspector.map(|bundle| bundle.sha256().to_owned()),
        };
        let mut pending = Self::install_at(directory, record, previous)?;
        if let Some(inspector) = inspector {
            pending.inspector = Some((
                inspector_path(directory, current.sha256())?,
                inspector.to_stored()?,
            ));
        }
        Ok(pending)
    }

    fn install_at(
        directory: &Path,
        mut incoming: Record,
        previous: Option<&Record>,
    ) -> Result<Pending, String> {
        let lock = lock(directory)?;
        let mut store = Self::load_at(directory)?;
        let manifest = &incoming.manifest;
        check_commands(&store, manifest, directory)?;
        let id = canonical_plugin_id(&manifest.id);
        let schema_version = manifest.schema_version;
        let installed = store
            .records
            .iter_mut()
            .find(|record| canonical_plugin_id(&record.manifest.id) == id);
        check_previous(installed.as_deref(), previous)?;
        if let Some(record) = installed.as_ref() {
            if incoming.development != record.development
                || (incoming.development && incoming.source != record.source)
            {
                return Err(
                    "Remove the existing plugin before changing its installation source".into(),
                );
            }
        }
        let sha256 = incoming.sha256.clone();
        let cleanup_new = installed
            .as_ref()
            .is_none_or(|record| record.sha256 != incoming.sha256);
        let retired = installed
            .as_ref()
            .filter(|record| record.sha256 != incoming.sha256)
            .map(|record| record.sha256.clone());
        if let Some(record) = installed {
            if manifest.id != record.manifest.id && manifest.id != id {
                return Err(format!("This plugin is already registered as {id}"));
            }
            let incoming_version =
                semver::Version::parse(&manifest.version).map_err(|error| error.to_string())?;
            let installed_version = semver::Version::parse(&record.manifest.version)
                .map_err(|error| error.to_string())?;
            match incoming_version.cmp_precedence(&installed_version) {
                std::cmp::Ordering::Less => {
                    return Err("Cannot downgrade the installed plugin".into());
                }
                std::cmp::Ordering::Equal if cleanup_new && !incoming.development => {
                    return Err("This plugin version is already registered with a different archive SHA-256".into());
                }
                _ => {}
            }
            incoming.enabled = record.enabled;
            if incoming.source.is_none() {
                incoming.source = record.source.take();
            }
            *record = incoming;
        } else {
            if store.records.len() >= MAX_PLUGINS {
                return Err("The device plugin registry is full".into());
            }
            store.records.push(incoming);
        }
        store
            .records
            .sort_by(|left, right| left.manifest.id.cmp(&right.manifest.id));
        if schema_version >= 2 {
            store.format = Format::V2;
        }
        store.bump_revision()?;
        let path = store.format.path(directory);
        let bytes = store.serialized()?;
        Ok(Pending {
            store,
            path,
            bytes,
            sha256,
            inspector: None,
            cleanup_new,
            retired,
            _lock: lock,
        })
    }

    pub fn change(id: &str, enable: Option<bool>, host_version: &str) -> Result<Self, String> {
        Self::change_at(&settings_directory()?, id, enable, host_version)
    }

    fn change_at(
        directory: &Path,
        id: &str,
        enable: Option<bool>,
        host_version: &str,
    ) -> Result<Self, String> {
        let _lock = lock(directory)?;
        let mut store = Self::load_at(directory)?;
        let position = store
            .records
            .iter()
            .position(|record| record.manifest.id == id)
            .ok_or("Plugin registration changed. Refresh the list.")?;
        let mut removed = None;
        if let Some(enable) = enable {
            if enable {
                let manifest = &store.records[position].manifest;
                manifest.validate(host_version)?;
                check_commands(&store, manifest, directory)?;
            }
            store.records[position].enabled = enable;
        } else {
            removed = Some(store.records.remove(position));
        }
        store.bump_revision()?;
        store.save_at(directory)?;
        if let Some(removed) = removed {
            retire_artifacts(directory, &removed.sha256);
        }
        Ok(store)
    }

    pub fn revoke_inspector_grants(previous: &Record) -> Result<Self, String> {
        Self::edit_record_at(&settings_directory()?, previous, |records, index| {
            records[index].inspector_grants.clear();
        })
    }

    pub fn remove(previous: &Record) -> Result<(), String> {
        Self::uninstall(previous).map(|_| ())
    }

    pub fn uninstall(previous: &Record) -> Result<Self, String> {
        Self::edit_record_at(&settings_directory()?, previous, |records, index| {
            records.remove(index);
        })
    }

    pub fn set_source(previous: &Record, source: String) -> Result<(), String> {
        Self::edit_record_at(&settings_directory()?, previous, |records, index| {
            records[index].source = Some(source);
        })
        .map(|_| ())
    }

    fn edit_record_at(
        directory: &Path,
        previous: &Record,
        edit: impl FnOnce(&mut Vec<Record>, usize),
    ) -> Result<Self, String> {
        let _lock = lock(directory)?;
        let mut store = Self::load_at(directory)?;
        let index = store
            .records
            .iter()
            .position(|record| record.manifest.id == previous.manifest.id);
        check_previous(index.map(|index| &store.records[index]), Some(previous))?;
        edit(&mut store.records, index.expect("registration validated"));
        store.bump_revision()?;
        store.save_at(directory)?;
        if !store
            .records
            .iter()
            .any(|record| record.sha256 == previous.sha256)
        {
            retire_artifacts(directory, &previous.sha256);
        }
        Ok(store)
    }

    fn bump_revision(&mut self) -> Result<(), String> {
        self.revision = self
            .revision
            .checked_add(1)
            .ok_or("Plugin registry revision exhausted")?;
        Ok(())
    }

    fn serialized(&self) -> Result<Vec<u8>, String> {
        let bytes = serde_json::to_vec(self).map_err(|error| error.to_string())?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err("The plugin registration exceeds the device storage limit".into());
        }
        Ok(bytes)
    }

    fn save_at(&self, directory: &Path) -> Result<(), String> {
        write_settings(&self.format.path(directory), &self.serialized()?)
    }
}

#[must_use = "hold the admission through dispatch"]
pub struct InspectorAdmission {
    _lock: File,
}

#[must_use = "commit the registration after installing its native resources"]
pub struct Pending {
    store: Store,
    path: PathBuf,
    bytes: Vec<u8>,
    sha256: String,
    inspector: Option<(PathBuf, Vec<u8>)>,
    cleanup_new: bool,
    retired: Option<String>,
    _lock: File,
}

impl Pending {
    pub fn commit(self) -> Result<Store, String> {
        self.commit_inner(None)
    }

    pub fn commit_with_archive(self, archive: &[u8]) -> Result<Store, String> {
        if archive.len() > MAX_ARCHIVE_BYTES || Archive::digest(archive) != self.sha256 {
            return Err("Plugin TAR SHA-256 does not match its registration".into());
        }
        self.commit_inner(Some(archive))
    }

    fn commit_inner(self, archive: Option<&[u8]>) -> Result<Store, String> {
        let directory = self
            .path
            .parent()
            .ok_or("Missing plugin settings directory")?;
        let result = (|| {
            if let Some((path, bytes)) = &self.inspector {
                save_artifact(path, bytes)?;
            }
            if let Some(archive) = archive {
                save_artifact(&archive_path(directory, &self.sha256)?, archive)?;
            }
            write_settings(&self.path, &self.bytes)
        })();
        if let Err(error) = result {
            if self.cleanup_new {
                retire_artifacts(directory, &self.sha256);
            }
            return Err(error);
        }
        if let Some(retired) = &self.retired {
            retire_artifacts(directory, retired);
        }
        Ok(self.store)
    }
}

fn save_artifact(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path.parent().ok_or("Missing plugin artifact directory")?;
    fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    write_settings(path, bytes)
}

fn check_previous(installed: Option<&Record>, previous: Option<&Record>) -> Result<(), String> {
    if let Some(previous) = previous
        && installed.is_none_or(|record| {
            record.sha256 != previous.sha256 || record.source != previous.source
        })
    {
        return Err("Plugin registration changed during the operation. Retry the command.".into());
    }
    Ok(())
}

fn lock(directory: &Path) -> Result<File, String> {
    let file = open_lock(&directory.join("gpui-plugin-archives.lock"))?;
    FileExt::try_lock_exclusive(&file)
        .map_err(|error| format!("Plugin registry is busy or unavailable: {error}"))?;
    Ok(file)
}

fn check_commands(store: &Store, manifest: &Manifest, directory: &Path) -> Result<(), String> {
    let legacy = legacy_catalog_at(directory);
    if legacy.plugins.iter().any(|plugin| plugin.id == manifest.id) {
        return Err(format!(
            "Plugin ID {} is used by a legacy desktop plugin",
            manifest.id
        ));
    }
    for contribution in &manifest.contributions {
        let Contribution::PromptTemplate { command, .. } = contribution else {
            continue;
        };
        let token = format!("/{command}");
        let id = canonical_plugin_id(&manifest.id);
        let registered = store.records.iter().filter(|entry| canonical_plugin_id(&entry.manifest.id) != id)
            .flat_map(|entry| &entry.manifest.contributions).any(|contribution| {
                matches!(contribution, Contribution::PromptTemplate { command: existing, .. } if existing == command)
            });
        if is_builtin(&token) || legacy.prompts().any(|prompt| prompt.token == token) || registered
        {
            return Err(format!("Slash command {token} is already reserved"));
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
