//! Device-local GPUI plugin registrations.
#[cfg(target_os = "linux")]
mod panel_linux;
mod panel_native;
#[cfg(target_os = "windows")]
mod panel_windows;
mod ui;
use std::{
    collections::{HashMap, HashSet},
    ops::Deref,
};
pub(super) use ui::{DevicePreferences, Input, State, Surface};

use ui::{Entry, Key};
use work_host::plugins::{
    LegacyCatalog, Plugin, Preferences, Prompt, Store as Registry, is_builtin, legacy_catalog,
};
use work_plugin_api::{Contribution, UiField, UiSlot, slots::SlotComponentId};

pub(super) const HOST_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Default)]
pub(super) struct Store(pub(super) Registry);

impl gpui::Global for Store {}

impl Deref for Store {
    type Target = Registry;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

#[derive(Default)]
pub(super) struct Catalog {
    legacy: LegacyCatalog,
    archive_error: Option<String>,
    archive_prompts: Vec<Prompt>,
    pub(super) archives: Store,
    pub(super) preferences: Preferences,
    outlets: HashMap<UiSlot, Vec<(usize, usize)>>,
    nested: ui::NestedState,
    has_host_slots: bool,
}

impl Catalog {
    pub fn load_local() -> Self {
        let mut catalog = Self {
            legacy: legacy_catalog(),
            ..Self::default()
        };
        match Preferences::load() {
            Ok(preferences) => catalog.preferences = preferences,
            Err(error) => eprintln!("桌面插件偏好：{error}"),
        }
        match Registry::load() {
            Ok(store) => catalog.set_archives(Store(store)),
            Err(error) => catalog.archive_error = Some(error),
        }
        for problem in catalog.problems() {
            eprintln!("桌面插件：{problem}");
        }
        catalog
    }

    pub(super) fn set_legacy(&mut self, legacy: LegacyCatalog) {
        self.legacy = legacy;
        self.set_archives(self.archives.clone());
    }

    pub(super) fn set_archives(&mut self, store: Store) {
        self.archive_error = None;
        self.archive_prompts.clear();
        let mut tokens: HashSet<String> = self
            .legacy
            .plugins
            .iter()
            .flat_map(|plugin| &plugin.prompts)
            .map(|prompt| prompt.token.clone())
            .collect();
        for record in store.records() {
            if !record.enabled
                || record.manifest.validate(HOST_VERSION).is_err()
                || self
                    .legacy
                    .plugins
                    .iter()
                    .any(|plugin| plugin.id == record.manifest.id)
            {
                continue;
            }
            let prompts: Vec<_> = record
                .manifest
                .contributions
                .iter()
                .filter_map(|item| match item {
                    Contribution::PromptTemplate {
                        command,
                        label,
                        text,
                        ..
                    } => Some(Prompt {
                        token: format!("/{command}"),
                        label: label.clone(),
                        text: text.replace("\r\n", "\n").replace('\r', "\n"),
                    }),
                    Contribution::SettingsPanel { .. } | Contribution::Ui { .. } => None,
                })
                .collect();
            if prompts
                .iter()
                .any(|prompt| is_builtin(&prompt.token) || tokens.contains(&prompt.token))
            {
                continue;
            }
            tokens.extend(prompts.iter().map(|prompt| prompt.token.clone()));
            self.archive_prompts.extend(prompts);
        }
        self.archives = store;
        self.reindex();
    }

    pub(super) fn set_preferences(&mut self, preferences: Preferences) {
        self.preferences = preferences;
        self.reindex();
    }

    fn reindex(&mut self) {
        self.outlets.clear();
        let records = self.archives.records();
        for (record_index, record) in records.iter().enumerate() {
            if !record.enabled || record.manifest.validate(HOST_VERSION).is_err() {
                continue;
            }
            for (item_index, item) in record.manifest.contributions.iter().enumerate() {
                if let Contribution::Ui { id, slot, when, .. } = item
                    && !self.preferences.is_hidden(&record.manifest.id, id)
                    && when.as_ref().is_none_or(|condition| {
                        let default =
                            record
                                .manifest
                                .contributions
                                .iter()
                                .find_map(|item| match item {
                                    Contribution::Ui { id, fields, .. }
                                        if *id == condition.section =>
                                    {
                                        fields.iter().find_map(|field| match field {
                                            UiField::Toggle { id, default, .. }
                                                if *id == condition.field =>
                                            {
                                                Some(*default)
                                            }
                                            _ => None,
                                        })
                                    }
                                    _ => None,
                                });
                        self.preferences
                            .value(&record.manifest.id, &condition.section, &condition.field)
                            .and_then(serde_json::Value::as_bool)
                            .or(default)
                            == Some(condition.equals)
                    })
                {
                    self.outlets
                        .entry(*slot)
                        .or_default()
                        .push((record_index, item_index));
                }
            }
        }
        for entries in self.outlets.values_mut() {
            entries.sort_by_key(|&(record, item)| {
                let manifest = &records[record].manifest;
                let Contribution::Ui { id, order, .. } = &manifest.contributions[item] else {
                    unreachable!("only UI contributions are indexed")
                };
                (
                    self.preferences.order(&manifest.id, id).unwrap_or(*order),
                    &manifest.id,
                    id,
                )
            });
        }
        use work_plugin_api::slots::{HOST_SLOT_OWNER, SlotDeclaration, SlotManifest, SlotMode};
        let mut registrations = HashMap::new();
        self.has_host_slots = records.iter().any(|record| {
            record.enabled
                && record.manifest.slots.contributions.iter().any(|item| {
                    work_plugin_api::canonical_plugin_id(&item.target.owner) == HOST_SLOT_OWNER
                })
        });
        if self.has_host_slots {
            let slots = ui::HOST_OUTLETS
                .iter()
                .map(|&(_, name)| SlotDeclaration {
                    id: name.into(),
                    component: name.into(),
                    mode: SlotMode::List,
                })
                .collect();
            registrations.insert(
                HOST_SLOT_OWNER.to_owned(),
                (
                    String::new(),
                    SlotManifest {
                        declarations: slots,
                        contributions: Vec::new(),
                    },
                ),
            );
        }
        for (index, record) in records.iter().enumerate() {
            if record.enabled
                && !record.manifest.slots.is_empty()
                && record.manifest.validate(HOST_VERSION).is_ok()
            {
                let mut slots = record.manifest.slots.clone();
                slots.contributions.retain(|placement| {
                    self.outlets
                        .get(&UiSlot::NestedComponents)
                        .into_iter()
                        .flatten()
                        .any(|(owner, item)| {
                            *owner == index
                                && matches!(
                                    &record.manifest.contributions[*item],
                                    Contribution::Ui { id, .. } if *id == placement.component
                                )
                        })
                });
                registrations.insert(record.manifest.id.clone(), (record.sha256.clone(), slots));
            }
        }
        self.nested.register(registrations);
    }

    pub(super) fn has_transcript_outlets(&self) -> bool {
        self.has_host_slots
            || [
                UiSlot::ConversationMessageActions,
                UiSlot::ConversationTurnAfter,
                UiSlot::ConversationToolResult,
                UiSlot::MarkdownCodeBlock,
                UiSlot::MarkdownCodeAfter,
            ]
            .iter()
            .any(|slot| self.outlets.contains_key(slot))
    }

    pub(in crate::shell) fn begin_frame(&mut self) {
        self.nested.begin_frame();
    }

    pub(in crate::shell) fn end_frame(&mut self) {
        self.nested.end_frame();
    }

    fn nested_slots<'a>(&'a self, component: &'a SlotComponentId) -> impl Iterator<Item = &'a str> {
        self.archives
            .records()
            .iter()
            .filter(|record| record.enabled && record.manifest.id == component.plugin)
            .flat_map(|record| &record.manifest.slots.declarations)
            .filter(|slot| slot.component == component.component)
            .map(|slot| slot.id.as_str())
    }

    fn entries(&self, slot: UiSlot) -> impl Iterator<Item = Entry<'_>> {
        self.outlets
            .get(&slot)
            .into_iter()
            .flatten()
            .map(|&(record, item)| {
                let manifest = &self.archives.records()[record].manifest;
                Entry {
                    plugin: &manifest.id,
                    view: &manifest.contributions[item],
                }
            })
    }

    fn entry(&self, key: &Key, slot: UiSlot) -> Option<Entry<'_>> {
        self.entries(slot).find(|entry| {
            entry.plugin == key.plugin
                && matches!(entry.view, Contribution::Ui { id, .. } if *id == key.contribution)
        })
    }

    pub(super) fn legacy(&self) -> &[Plugin] {
        &self.legacy.plugins
    }

    pub(super) fn problems(&self) -> impl Iterator<Item = &String> {
        self.legacy.problems.iter().chain(self.archive_error.iter())
    }

    pub fn prompts(&self) -> impl Iterator<Item = &Prompt> {
        self.legacy.prompts().chain(&self.archive_prompts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn outlets_follow_registration_and_preference_snapshots() {
        let manifest: serde_json::Value = serde_json::from_slice(include_bytes!(
            "../../../../examples/work-plugin-ui/plugin.json"
        ))
        .unwrap();
        let extra = json!({
            "schemaVersion": 2,
            "id": "a-review-workbench",
            "version": "1.0.0",
            "name": "Review",
            "engines": { "work": ">=0.1.37, <0.2.0" },
            "contributions": [{
                "type": "ui", "id": "home", "slot": "home.cards", "title": "Review"
            }]
        });
        let registry = |enabled| {
            Store(
                serde_json::from_value(json!({"records": [
                    {"manifest": manifest, "enabled": enabled, "sha256": "a".repeat(64)},
                    {"manifest": extra, "enabled": true, "sha256": "b".repeat(64)}
                ]}))
                .unwrap(),
            )
        };
        let mut catalog = Catalog::default();
        catalog.set_archives(registry(true));
        assert_eq!(
            catalog.entries(UiSlot::HomeCards).next().unwrap().plugin,
            "a-review-workbench"
        );
        assert_eq!(catalog.entries(UiSlot::ConversationTurnAfter).count(), 1);

        catalog.set_preferences(
            serde_json::from_value(json!({"plugins": {
                "review-workbench-ui": {
                    "home": {"order": -5},
                    "sidebar": {"hidden": true},
                    "review-settings": {"values": {"show-reply-cards": false}}
                }
            }}))
            .unwrap(),
        );
        assert_eq!(
            catalog.entries(UiSlot::HomeCards).next().unwrap().plugin,
            "review-workbench-ui"
        );
        assert_eq!(catalog.entries(UiSlot::SidebarEntries).count(), 0);
        assert_eq!(catalog.entries(UiSlot::ConversationTurnAfter).count(), 0);

        catalog.set_archives(registry(false));
        assert_eq!(catalog.entries(UiSlot::HomeCards).count(), 1);
        assert_eq!(catalog.entries(UiSlot::InspectorTabs).count(), 0);
    }
}
