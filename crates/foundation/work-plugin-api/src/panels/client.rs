//! Package client code and local assets into the sandbox document.
use std::collections::{BTreeMap, BTreeSet};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Deserialize;

use super::{MAX_HTML_BYTES, portable_path};

pub(super) const MANIFEST: &str = "panels/client.json";
const BOOTSTRAP: &str = "<script data-work-plugin-client>";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    module: String,
    #[serde(default)]
    assets: BTreeMap<String, String>,
}

pub(super) fn compile<'a>(
    description: &[u8],
    html: &mut BTreeMap<String, String>,
    read: impl Fn(&str) -> Option<&'a [u8]>,
) -> Result<BTreeSet<String>, String> {
    if description.len() > crate::MAX_MANIFEST_BYTES {
        return Err("The client manifest exceeds 64 KiB".into());
    }
    let entries: BTreeMap<String, Entry> =
        serde_json::from_slice(description).map_err(|error| error.to_string())?;
    if entries.is_empty() || entries.len() > html.len() {
        return Err("Client entries must match component HTML paths".into());
    }
    let mut paths = BTreeSet::from([MANIFEST.to_owned()]);
    for (entry, spec) in entries {
        let document = html.get_mut(&entry).ok_or("Unknown client entry")?;
        if spec.assets.len() > 32 || !spec.module.ends_with(".mjs") {
            return Err("Expected one .mjs module and at most 32 client assets".into());
        }
        let mut load = |path: &str| {
            let path = format!("panels/{path}");
            if !path.starts_with("panels/client/") || !portable_path(&path) {
                return Err(format!("Invalid client resource path: {path}"));
            }
            let bytes = read(&path)
                .filter(|bytes| bytes.len() <= MAX_HTML_BYTES)
                .ok_or_else(|| format!("Missing or oversized client resource: {path}"))?;
            paths.insert(path);
            Ok(bytes)
        };
        let module = std::str::from_utf8(load(&spec.module)?).map_err(|error| error.to_string())?;
        if module.trim().is_empty() {
            return Err("A client module cannot be empty".into());
        }
        let mut assets = BTreeMap::new();
        for (key, path) in spec.assets {
            if !work_component_api::valid_id(&key) {
                return Err("Invalid client asset name".into());
            }
            let bytes = load(&path)?;
            let value = match path.rsplit_once('.').map(|(_, extension)| extension) {
                Some("png" | "gif" | "webp" | "jpeg" | "jpg") => {
                    let mut media = path.rsplit_once('.').expect("image extension").1;
                    if media == "jpg" {
                        media = "jpeg";
                    }
                    format!("data:image/{media};base64,{}", STANDARD.encode(bytes))
                }
                Some("json" | "txt" | "css") => std::str::from_utf8(bytes)
                    .map_err(|error| error.to_string())?
                    .to_owned(),
                _ => return Err("Unsupported client asset type".into()),
            };
            assets.insert(key, value);
        }
        let payload = serde_json::to_string(&(module, assets))
            .and_then(|json| serde_json::to_string(&json))
            .map_err(|error| error.to_string())?
            .replace('<', "\\u003c");
        // Set textContent in the sandbox, so a literal closing script tag in a
        // module or asset cannot terminate the bootstrap script.
        document.push_str(BOOTSTRAP);
        document.push_str("(() => {const [code, assets] = JSON.parse(");
        document.push_str(&payload);
        document.push_str("); Object.defineProperty(globalThis, 'workPluginAssets', {value:Object.freeze(Object.assign(Object.create(null), assets))}); const module = document.createElement('script'); module.type = 'module'; module.textContent = code; document.head.append(module);})();</script>");
        if document.len() > MAX_HTML_BYTES {
            return Err("The compiled client document exceeds 64 KiB".into());
        }
    }
    Ok(paths)
}

pub(super) fn has_module(html: &str) -> bool {
    html.contains(BOOTSTRAP)
}
