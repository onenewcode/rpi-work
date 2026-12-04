//! Component Bundle attachments for declarative inspector outlets.

use std::collections::{BTreeMap, BTreeSet};

pub use work_component_api::Action as InspectorAction;
use work_component_api::{Bundle, Manifest as ComponentManifest};

use crate::archive::portable_path;
use crate::{Contribution, Manifest, UiSlot};

mod client;

pub(super) const COMPONENT_MANIFEST: &str = "panels/component.json";
const MAX_HTML_BYTES: usize = 64 * 1024;

pub struct InspectorBundle(Bundle, BTreeSet<String>);

impl InspectorBundle {
    pub const MAX_STORED_BYTES: usize = work_component_api::MAX_BUNDLE;

    pub(super) fn from_archive<'a>(
        manifest: &Manifest,
        component: &[u8],
        read: impl Fn(&str) -> Option<&'a [u8]>,
    ) -> Result<Self, String> {
        if component.len() > crate::MAX_MANIFEST_BYTES {
            return Err("The desktop component manifest exceeds 64 KiB".into());
        }
        let component: ComponentManifest =
            serde_json::from_slice(component).map_err(|error| error.to_string())?;
        if !(1..=16).contains(&component.panels.len()) {
            return Err("The desktop component requires 1 to 16 panels".into());
        }
        let mut files = BTreeMap::new();
        for entry in Self::entries(&component) {
            let path = format!("panels/{entry}");
            let bytes = read(&path).ok_or_else(|| format!("Missing component entry: {path}"))?;
            if bytes.len() > MAX_HTML_BYTES {
                return Err(format!("Component entry exceeds 64 KiB: {path}"));
            }
            let html = std::str::from_utf8(bytes)
                .map_err(|_| format!("Component entry must be UTF-8: {path}"))?;
            files.insert(entry.to_owned(), html.to_owned());
        }
        let paths = read(client::MANIFEST)
            .map(|description| client::compile(description, &mut files, &read))
            .transpose()?
            .unwrap_or_default();
        let bundle = Bundle::new_desktop_inspector(component, files)?;
        Self::bind(bundle, manifest, paths)
    }

    pub fn from_stored(bytes: &[u8], manifest: &Manifest) -> Result<Self, String> {
        if bytes.len() > Self::MAX_STORED_BYTES {
            return Err("The stored desktop component exceeds the size limit".into());
        }
        let bundle: Bundle = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
        bundle.validate_desktop_inspector()?;
        Self::bind(bundle, manifest, BTreeSet::new())
    }

    pub fn to_stored(&self) -> Result<Vec<u8>, String> {
        serde_json::to_vec(&self.0).map_err(|error| error.to_string())
    }

    pub fn sha256(&self) -> &str {
        &self.0.sha256
    }

    pub fn actions(&self) -> &BTreeMap<String, InspectorAction> {
        &self.0.manifest.actions
    }

    pub fn html(&self, contribution: &str) -> Option<&str> {
        let panel = self
            .0
            .manifest
            .panels
            .iter()
            .find(|panel| panel.id == contribution)?;
        self.0.files.get(&panel.entry).map(String::as_str)
    }

    pub fn is_interactive(&self, contribution: &str) -> bool {
        !self.actions().is_empty() || self.html(contribution).is_some_and(client::has_module)
    }

    pub(super) fn paths(&self) -> impl Iterator<Item = String> + '_ {
        self.0
            .files
            .keys()
            .map(|entry| format!("panels/{entry}"))
            .chain(self.1.iter().cloned())
    }

    fn entries(component: &ComponentManifest) -> BTreeSet<&str> {
        component
            .panels
            .iter()
            .map(|panel| panel.entry.as_str())
            .collect()
    }

    fn bind(bundle: Bundle, manifest: &Manifest, paths: BTreeSet<String>) -> Result<Self, String> {
        let component = &bundle.manifest;
        if manifest.schema_version != 2
            || component.id != manifest.id
            || component.version != manifest.version
        {
            return Err(
                "The desktop component requires schema v2 and the same plugin ID and version"
                    .into(),
            );
        }
        if component.panels.iter().any(|panel| {
            !manifest.contributions.iter().any(|item| {
                matches!(item, Contribution::Ui { id, slot: UiSlot::InspectorTabs, .. } if *id == panel.id)
            })
        }) {
            return Err("Each component panel must match an inspector.tabs contribution ID".into());
        }
        if Self::entries(component).len() != bundle.files.len()
            || bundle.files.iter().any(|(entry, html)| {
                !portable_path(&format!("panels/{entry}"))
                    || html.trim().is_empty()
                    || html.len() > MAX_HTML_BYTES
            })
        {
            return Err(
                "Component entries must be referenced portable HTML files of at most 64 KiB".into(),
            );
        }
        Ok(Self(bundle, paths))
    }
}
