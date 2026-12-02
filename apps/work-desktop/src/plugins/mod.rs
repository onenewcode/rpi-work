//! Device-local GPUI plugin contributions for the composer and settings.
use std::{collections::HashSet, ops::Deref};

use work_host::plugins::{
    LegacyCatalog, Plugin, Prompt, Store as Registry, is_builtin, legacy_catalog,
};
use work_plugin_api::Contribution;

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
}

impl Catalog {
    pub fn load_local() -> Self {
        let mut catalog = Self {
            legacy: legacy_catalog(),
            ..Self::default()
        };
        match Registry::load() {
            Ok(store) => catalog.set_archives(Store(store)),
            Err(error) => catalog.archive_error = Some(error),
        }
        for problem in catalog.problems() {
            eprintln!("桌面插件：{problem}");
        }
        catalog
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
                    Contribution::SettingsPanel { .. } => None,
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
