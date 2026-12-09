//! Public discovery metadata is not installation or execution authority.
use std::future::Future;

use serde::{Deserialize, Serialize};

use super::{NativeCopySource, NativeKind, NativeReceipt, NativeScope};

/// Portal operations on the existing node owner. The caller supplies an
/// authenticated principal for download operations. The owner scopes each
/// download to that principal and validates installation targets.
pub trait PortalApi {
    type Error;

    fn catalog(
        &self,
        query: PortalQuery,
    ) -> impl Future<Output = Result<PortalCatalog, Self::Error>>;

    fn install(
        &self,
        project: Option<&str>,
        request: PortalInstall,
    ) -> impl Future<Output = Result<PortalInstallReceipt, Self::Error>>;

    fn start_download(
        &self,
        project: Option<&str>,
        request: PortalInstall,
        download: &str,
        principal: &str,
    ) -> impl Future<Output = Result<Option<PortalInstallReceipt>, Self::Error>>;

    fn cancel_download(
        &self,
        download: &str,
        principal: &str,
    ) -> Result<PortalDownloadCancel, Self::Error>;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct PortalQuery {
    #[serde(rename = "type")]
    pub kind: String,
    pub category: String,
    pub q: String,
    pub sort: String,
    pub lang: String,
    pub page: u32,
    pub per_page: u32,
}
impl Default for PortalQuery {
    fn default() -> Self {
        Self {
            kind: String::new(),
            category: String::new(),
            q: String::new(),
            sort: "name".into(),
            lang: "zh".into(),
            page: 1,
            per_page: 24,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortalPackage {
    pub name: String,
    pub version: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub repository: String,
    #[serde(default)]
    pub build_mode: String,
    #[serde(default)]
    pub name_zh: String,
    #[serde(default)]
    pub name_en: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub description_zh: String,
    #[serde(default)]
    pub description_en: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub category: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortalMeta {
    pub total: u64,
    pub page: u32,
    #[serde(alias = "per_page")]
    pub per_page: u32,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PortalCatalog {
    pub items: Vec<PortalPackage>,
    pub meta: PortalMeta,
}

/// An explicitly reviewed exact identity, never a shell command or URL to execute.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PortalInstall {
    pub name: String,
    pub version: String,
    pub repository: String,
    pub scope: NativeScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<NativeKind>,
    #[serde(default)]
    pub trusted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<PortalUpdate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy: Option<NativeCopySource>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PortalDownloadCancel {
    Cancelled,
    Installing,
    Missing,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PortalUpdate {
    pub reference: String,
    pub version: String,
}

/// The verified portal identity attached by the owner to a catalog resource.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortalOrigin {
    pub kind: NativeKind,
    pub repository: String,
}

impl PortalOrigin {
    #[must_use]
    pub fn installed_kind(&self) -> NativeKind {
        match self.kind {
            NativeKind::Skill | NativeKind::Package => NativeKind::Package,
            NativeKind::Extension => NativeKind::Extension,
        }
    }

    #[must_use]
    pub fn catalog_kind(&self) -> &'static str {
        match self.kind {
            NativeKind::Skill => "skill",
            NativeKind::Package => "package",
            NativeKind::Extension => "extension",
        }
    }
}

#[must_use]
pub fn newer_resource_version(candidate: &str, current: &str) -> bool {
    semver::Version::parse(candidate)
        .ok()
        .zip(semver::Version::parse(current).ok())
        .is_some_and(|(candidate, current)| candidate.cmp_precedence(&current).is_gt())
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortalInstallReceipt {
    pub native: NativeReceipt,
    /// Acquisition receipt from the isolated upstream installer.
    pub provenance: serde_json::Value,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn accepts_real_portal_snake_case_meta_and_camel_case_node_wire() {
        let catalog: PortalCatalog = serde_json::from_value(serde_json::json!({
            "items": [], "meta": {"total": 0, "page": 1, "per_page": 24}
        }))
        .unwrap();
        assert_eq!(catalog.meta.per_page, 24);
        let wire = serde_json::to_value(catalog).unwrap();
        assert_eq!(wire["meta"]["perPage"], 24);
        assert!(serde_json::from_value::<PortalCatalog>(wire).is_ok());
    }
}
