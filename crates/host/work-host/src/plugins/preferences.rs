//! Local device preferences for archive plugin contributions.
use std::{collections::BTreeMap, fs::File, io::ErrorKind, path::Path};

use fs2::FileExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use work_plugin_api::canonical_plugin_id;

use super::{open_lock, settings_directory, write_settings};

const PREFERENCES_FILE: &str = "gpui-plugin-preferences.json";

/// A snapshot of this device's plugin contribution settings.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Preferences {
    #[serde(default)]
    revision: u64,
    #[serde(default)]
    plugins: BTreeMap<String, BTreeMap<String, ContributionPreferences>>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
struct ContributionPreferences {
    #[serde(default)]
    hidden: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    order: Option<i32>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    values: BTreeMap<String, Value>,
}

impl Preferences {
    pub fn load() -> Result<Self, String> {
        Self::load_at(&settings_directory()?)
    }

    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    #[must_use]
    pub fn value(&self, plugin: &str, contribution: &str, field: &str) -> Option<&Value> {
        self.contribution(plugin, contribution)?.values.get(field)
    }

    #[must_use]
    pub fn is_hidden(&self, plugin: &str, contribution: &str) -> bool {
        self.contribution(plugin, contribution)
            .is_some_and(|preferences| preferences.hidden)
    }

    #[must_use]
    pub fn order(&self, plugin: &str, contribution: &str) -> Option<i32> {
        self.contribution(plugin, contribution)?.order
    }

    /// Save a field value and return the updated snapshot. This call blocks.
    pub fn set_value(
        plugin: &str,
        contribution: &str,
        field: &str,
        value: Value,
    ) -> Result<Self, String> {
        Self::update_at(
            &settings_directory()?,
            plugin,
            contribution,
            |preferences| {
                preferences.values.insert(field.into(), value);
            },
        )
    }

    /// Save contribution visibility and return the updated snapshot. This call blocks.
    pub fn set_hidden(plugin: &str, contribution: &str, hidden: bool) -> Result<Self, String> {
        Self::update_at(
            &settings_directory()?,
            plugin,
            contribution,
            |preferences| {
                preferences.hidden = hidden;
            },
        )
    }

    /// Set or clear the contribution's order and return the updated snapshot. This call blocks.
    pub fn set_order(plugin: &str, contribution: &str, order: Option<i32>) -> Result<Self, String> {
        Self::update_at(
            &settings_directory()?,
            plugin,
            contribution,
            |preferences| {
                preferences.order = order;
            },
        )
    }

    fn contribution(&self, plugin: &str, contribution: &str) -> Option<&ContributionPreferences> {
        self.plugins
            .get(canonical_plugin_id(plugin))?
            .get(contribution)
    }

    fn load_at(directory: &Path) -> Result<Self, String> {
        match File::open(directory.join(PREFERENCES_FILE)) {
            Ok(file) => serde_json::from_reader(file).map_err(|error| error.to_string()),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error.to_string()),
        }
    }

    fn update_at(
        directory: &Path,
        plugin: &str,
        contribution: &str,
        edit: impl FnOnce(&mut ContributionPreferences),
    ) -> Result<Self, String> {
        let lock = open_lock(&directory.join("gpui-plugin-preferences.lock"))?;
        FileExt::lock_exclusive(&lock)
            .map_err(|error| format!("Plugin preferences lock unavailable: {error}"))?;
        let mut snapshot = Self::load_at(directory)?;
        let preferences = snapshot
            .plugins
            .entry(canonical_plugin_id(plugin).into())
            .or_default()
            .entry(contribution.into())
            .or_default();
        edit(preferences);
        snapshot.revision = snapshot
            .revision
            .checked_add(1)
            .ok_or("Plugin preferences revision exhausted")?;
        let bytes = serde_json::to_vec(&snapshot).map_err(|error| error.to_string())?;
        write_settings(&directory.join(PREFERENCES_FILE), &bytes)?;
        Ok(snapshot)
    }
}
