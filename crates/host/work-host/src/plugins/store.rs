//! Device-wide archive plugin registrations. Native resources have their own owner.
use std::{
    fs,
    fs::File,
    io::{Read, Write},
};

use fs2::FileExt;
use serde::{Deserialize, Serialize};
use work_plugin_api::{Archive, Contribution, Manifest, canonical_plugin_id, is_digest};

use super::{is_builtin, legacy_catalog, settings_path};

const MAX_BYTES: u64 = 1024 * 1024;
const MAX_PLUGINS: usize = 24;
const STORE_FILE: &str = "gpui-plugin-archives.json";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub manifest: Manifest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    pub sha256: String,
    pub enabled: bool,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Store {
    #[serde(default)]
    pub revision: u64,
    records: Vec<Record>,
}

impl Store {
    pub fn load() -> Result<Self, String> {
        let path = settings_path(STORE_FILE)?;
        let store: Self = match File::open(path) {
            Ok(file) => {
                let mut bytes = Vec::new();
                file.take(MAX_BYTES + 1)
                    .read_to_end(&mut bytes)
                    .map_err(|error| error.to_string())?;
                if bytes.len() as u64 > MAX_BYTES {
                    return Err("The plugin registration exceeds the device storage limit".into());
                }
                serde_json::from_slice(&bytes).map_err(|error| error.to_string())?
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(error) => return Err(error.to_string()),
        };
        let mut ids = std::collections::HashSet::new();
        if store.records.len() > MAX_PLUGINS
            || store
                .records
                .iter()
                .any(|record| !is_digest(&record.sha256) || !ids.insert(&record.manifest.id))
        {
            return Err("Invalid installed plugin records".into());
        }
        Ok(store)
    }

    #[must_use]
    pub fn records(&self) -> &[Record] {
        &self.records
    }

    pub fn install(
        current: &Archive,
        source: Option<String>,
        previous: Option<&Record>,
    ) -> Result<Pending, String> {
        let lock = lock()?;
        let mut store = Self::load()?;
        let manifest = current.manifest();
        check_commands(&store, manifest)?;
        let id = canonical_plugin_id(&manifest.id);
        let installed = store
            .records
            .iter_mut()
            .find(|record| canonical_plugin_id(&record.manifest.id) == id);
        check_previous(installed.as_deref(), previous)?;
        if let Some(record) = installed {
            if manifest.id != record.manifest.id && manifest.id != id {
                return Err(format!("This plugin is already registered as {id}"));
            }
            let incoming =
                semver::Version::parse(&manifest.version).map_err(|error| error.to_string())?;
            let installed = semver::Version::parse(&record.manifest.version)
                .map_err(|error| error.to_string())?;
            match incoming.cmp_precedence(&installed) {
                std::cmp::Ordering::Less => {
                    return Err("Cannot downgrade the installed plugin".into());
                }
                std::cmp::Ordering::Equal if record.sha256 != current.sha256() => {
                    return Err("This plugin version is already registered with a different archive SHA-256".into());
                }
                _ => {}
            }
            record.manifest = manifest.clone();
            record.sha256 = current.sha256().into();
            if source.is_some() {
                record.source = source;
            }
        } else {
            if store.records.len() >= MAX_PLUGINS {
                return Err("The device plugin registry is full".into());
            }
            store.records.push(Record {
                manifest: manifest.clone(),
                source,
                sha256: current.sha256().into(),
                enabled: true,
            });
        }
        store
            .records
            .sort_by(|left, right| left.manifest.id.cmp(&right.manifest.id));
        store.bump_revision()?;
        store.serialized()?;
        Ok(Pending { store, _lock: lock })
    }

    pub fn change(id: &str, enable: Option<bool>, host_version: &str) -> Result<Self, String> {
        let _lock = lock()?;
        let mut store = Self::load()?;
        let position = store
            .records
            .iter()
            .position(|record| record.manifest.id == id)
            .ok_or("Plugin registration changed. Refresh the list.")?;
        if let Some(enable) = enable {
            if enable {
                let manifest = &store.records[position].manifest;
                manifest.validate(host_version)?;
                check_commands(&store, manifest)?;
            }
            store.records[position].enabled = enable;
        } else {
            store.records.remove(position);
        }
        store.bump_revision()?;
        store.save()?;
        Ok(store)
    }

    pub fn remove(previous: &Record) -> Result<(), String> {
        Self::edit_record(previous, |records, index| {
            records.remove(index);
        })
    }

    pub fn set_source(previous: &Record, source: String) -> Result<(), String> {
        Self::edit_record(previous, |records, index| {
            records[index].source = Some(source);
        })
    }

    fn edit_record(
        previous: &Record,
        edit: impl FnOnce(&mut Vec<Record>, usize),
    ) -> Result<(), String> {
        let _lock = lock()?;
        let mut store = Self::load()?;
        let index = store
            .records
            .iter()
            .position(|record| record.manifest.id == previous.manifest.id);
        check_previous(index.map(|index| &store.records[index]), Some(previous))?;
        edit(&mut store.records, index.expect("registration validated"));
        store.bump_revision()?;
        store.save()
    }

    fn bump_revision(&mut self) -> Result<(), String> {
        self.revision = self
            .revision
            .checked_add(1)
            .ok_or("Plugin registry revision exhausted")?;
        Ok(())
    }

    fn serialized(&self) -> Result<serde_json::Value, String> {
        let value = serde_json::to_value(self).map_err(|error| error.to_string())?;
        let bytes = serde_json::to_vec(&value).map_err(|error| error.to_string())?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err("The plugin registration exceeds the device storage limit".into());
        }
        Ok(value)
    }

    fn save(&self) -> Result<(), String> {
        let path = settings_path(STORE_FILE)?;
        let parent = path.parent().ok_or("Plugin settings parent unavailable")?;
        let value = self.serialized()?;
        let mut stage =
            tempfile::NamedTempFile::new_in(parent).map_err(|error| error.to_string())?;
        serde_json::to_writer(&mut stage, &value).map_err(|error| error.to_string())?;
        stage
            .flush()
            .and_then(|()| stage.as_file().sync_all())
            .map_err(|error| error.to_string())?;
        stage.persist(path).map_err(|error| error.to_string())?;
        Ok(())
    }
}

#[must_use = "commit the registration after installing its native resources"]
pub struct Pending {
    store: Store,
    _lock: File,
}

impl Pending {
    pub fn commit(self) -> Result<Store, String> {
        self.store.save()?;
        Ok(self.store)
    }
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

fn lock() -> Result<File, String> {
    let path = settings_path("gpui-plugin-archives.lock")?;
    fs::create_dir_all(path.parent().ok_or("Plugin settings parent unavailable")?)
        .map_err(|error| error.to_string())?;
    let file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(|error| error.to_string())?;
    FileExt::try_lock_exclusive(&file)
        .map_err(|error| format!("Plugin registry is busy or unavailable: {error}"))?;
    Ok(file)
}

fn check_commands(store: &Store, manifest: &Manifest) -> Result<(), String> {
    let legacy = legacy_catalog();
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
