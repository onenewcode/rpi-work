//! Download sources configured by the process owner.

use std::{collections::BTreeMap, sync::OnceLock};
pub use url::Url;

#[cfg(not(target_arch = "wasm32"))]
mod network;
#[cfg(not(target_arch = "wasm32"))]
pub use network::{
    DESKTOP_SETTINGS_ENV, GITHUB_PREFIX_PRESETS, NetworkField, NetworkSettings, OFFICIAL_ASSET_CDN,
    official_cdn_asset,
};

const DEFAULTS: &str = include_str!("../../../../config/downloads.json");

fn defaults() -> &'static BTreeMap<String, Option<String>> {
    static VALUES: OnceLock<BTreeMap<String, Option<String>>> = OnceLock::new();
    VALUES.get_or_init(|| serde_json::from_str(DEFAULTS).expect("valid bundled download settings"))
}

pub fn optional_url(key: &str) -> Result<Option<Url>, String> {
    #[cfg(not(target_arch = "wasm32"))]
    let override_value = match std::env::var(key) {
        Ok(value) => Some(value),
        Err(std::env::VarError::NotPresent) => None,
        Err(std::env::VarError::NotUnicode(_)) => return Err(format!("Invalid {key} URL")),
    };
    #[cfg(target_arch = "wasm32")]
    let override_value: Option<String> = None;
    let default = defaults()
        .get(key)
        .ok_or_else(|| format!("Unknown download setting {key}"))?;
    let build_value = match key {
        "RPI_WORK_UPDATE_METADATA_URL" => option_env!("RPI_WORK_UPDATE_METADATA_URL"),
        "RPI_WORK_UPDATE_RELEASES_URL" => option_env!("RPI_WORK_UPDATE_RELEASES_URL"),
        _ => None,
    };
    override_value
        .as_deref()
        .or(build_value.filter(|value| !value.trim().is_empty()))
        .or(default.as_deref())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| parse_url(key, value))
        .transpose()
}

pub fn bundled_url(key: &str) -> Result<Url, String> {
    let value = defaults()
        .get(key)
        .and_then(Option::as_deref)
        .ok_or_else(|| format!("Missing bundled {key} URL"))?;
    parse_url(key, value)
}

pub fn required_url(key: &str) -> Result<Url, String> {
    optional_url(key)?.ok_or_else(|| format!("Missing {key} URL"))
}

pub fn parse_url(key: &str, value: &str) -> Result<Url, String> {
    let invalid = || format!("Invalid {key} URL");
    let (scheme, rest) = value.split_once("://").ok_or_else(invalid)?;
    let authority = rest.split('/').next().unwrap_or_default();
    let https = scheme.eq_ignore_ascii_case("https");
    let http = scheme.eq_ignore_ascii_case("http");
    if !(https || http)
        || authority.is_empty()
        || authority.contains('@')
        || value.contains(['\\', '?', '#'])
        || value
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err(invalid());
    }
    let url = Url::parse(value).map_err(|_| invalid())?;
    let host = url.host_str().ok_or_else(invalid)?;
    let local_mirror = matches!(
        key,
        "RPI_WORK_PACKAGE_RELEASES_URL"
            | "RPI_WORK_PLUGIN_INDEX_URL"
            | "RPI_WORK_PLUGIN_CDN_INDEX_URL"
    ) && matches!(host, "127.0.0.1" | "[::1]" | "localhost");
    if https || key.ends_with("PORTAL_URL") || local_mirror {
        Ok(url)
    } else {
        Err(invalid())
    }
}

/// Append path segments to a validated download source, preserving mirror prefixes.
#[must_use]
pub fn append_path(mut base: Url, segments: &[&str]) -> Url {
    base.path_segments_mut()
        .expect("HTTP(S) download source")
        .pop_if_empty()
        .extend(segments.iter().copied());
    base
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_urls_and_mirror_prefixes_are_valid() {
        for (key, value) in defaults() {
            if let Some(value) = value
                && key.ends_with("_URL")
            {
                assert!(parse_url(key, value).is_ok(), "{key}");
            }
        }
        let base = parse_url(
            "RPI_WORK_UPDATE_RELEASES_URL",
            "https://mirror.test/prefix/",
        )
        .unwrap();
        assert_eq!(
            append_path(base, &["download", "v0.1.34", "gpui-update.json"]).as_str(),
            "https://mirror.test/prefix/download/v0.1.34/gpui-update.json"
        );
    }

    #[test]
    fn rejects_credentials_and_keeps_http_for_catalogs() {
        for value in [
            "https://user@mirror.test",
            "https://@mirror.test",
            "https:///mirror.test",
            "https://mirror.test?",
            "https://mirror.test#",
            "https://mirror.test\\path",
            "file:///tmp",
        ] {
            assert!(parse_url("RPI_PORTAL_URL", value).is_err(), "{value}");
        }
        assert!(
            parse_url(
                "RPI_WORK_SKILLS_PORTAL_URL",
                "http://localhost:9100/catalog"
            )
            .is_ok()
        );
        assert!(
            parse_url(
                "RPI_WORK_UPDATE_RELEASES_URL",
                "http://localhost:9100/releases"
            )
            .is_err()
        );
        assert!(
            parse_url(
                "RPI_WORK_PACKAGE_RELEASES_URL",
                "http://127.0.0.1:9100/mirror"
            )
            .is_ok()
        );
        assert!(parse_url("RPI_WORK_PACKAGE_RELEASES_URL", "http://mirror.test/mirror").is_err());
    }
}
