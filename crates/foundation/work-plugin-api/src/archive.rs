use crate::{
    InspectorBundle, MAX_MANIFEST_BYTES, Manifest, NativeKind, Source, panels::COMPONENT_MANIFEST,
};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{Cursor, Read},
    path::Path,
};

pub const MAX_ARCHIVE_BYTES: usize = 32 * 1024 * 1024;
const MAX_ENTRIES: usize = 512;

pub struct Archive {
    manifest: Manifest,
    sha256: String,
    files: BTreeMap<String, Vec<u8>>,
    inspector: Option<InspectorBundle>,
}

impl Archive {
    pub fn read(path: &Path, host_version: &str) -> Result<(Self, Vec<u8>), String> {
        let bytes = Self::read_bytes(path)?;
        let archive = Self::parse(&bytes, host_version)?;
        Ok((archive, bytes))
    }

    pub fn read_bytes(path: &Path) -> Result<Vec<u8>, String> {
        let metadata = path.metadata().map_err(|error| error.to_string())?;
        if !metadata.is_file() || metadata.len() > MAX_ARCHIVE_BYTES as u64 {
            return Err("Select a regular tar file of at most 32 MiB".into());
        }
        let mut bytes = Vec::new();
        File::open(path)
            .and_then(|file| {
                file.take(MAX_ARCHIVE_BYTES as u64 + 1)
                    .read_to_end(&mut bytes)
            })
            .map_err(|error| error.to_string())?;
        if bytes.len() > MAX_ARCHIVE_BYTES {
            return Err("Select a regular tar file of at most 32 MiB".into());
        }
        Ok(bytes)
    }

    pub fn digest(bytes: &[u8]) -> String {
        format!("{:x}", Sha256::digest(bytes))
    }

    pub fn parse(bytes: &[u8], host_version: &str) -> Result<Self, String> {
        if bytes.len() > MAX_ARCHIVE_BYTES || bytes.len() % 512 != 0 {
            return Err("Expected an uncompressed tar of at most 32 MiB".into());
        }
        let mut tar = tar::Archive::new(Cursor::new(bytes));
        let mut files = BTreeMap::new();
        let mut entries = BTreeSet::new();
        let mut path_cases = BTreeMap::new();
        for entry in tar.entries().map_err(|error| error.to_string())?.raw(true) {
            let mut entry = entry.map_err(|error| error.to_string())?;
            let kind = entry.header().entry_type();
            if entry.header().as_ustar().is_none() {
                return Err("Plugin archives require POSIX ustar headers".into());
            }
            if !(kind.is_file() || (kind.is_dir() && entry.size() == 0)) {
                return Err(
                    "Only regular files and directories are allowed in plugin tar files".into(),
                );
            }
            let raw = entry.path_bytes();
            let path = std::str::from_utf8(&raw).map_err(|error| error.to_string())?;
            let path = if kind.is_dir() {
                path.strip_suffix('/').unwrap_or(path)
            } else {
                path
            };
            if !portable_path(path)
                || !entries.insert(path.to_owned())
                || entries.len() > MAX_ENTRIES
            {
                return Err(format!(
                    "Invalid, duplicate or excessive tar entries: {path}"
                ));
            }
            let parts =
                std::iter::once(path).chain(path.match_indices('/').map(|(end, _)| &path[..end]));
            for part in parts {
                if path_cases
                    .insert(part.to_ascii_lowercase(), part.to_owned())
                    .is_some_and(|previous| previous != part)
                {
                    return Err(format!("Case collision in tar path: {part}"));
                }
            }
            if kind.is_file() {
                let path = path.to_owned();
                let size = entry.size();
                if size > bytes.len() as u64
                    || (path == "plugin.json" && size > MAX_MANIFEST_BYTES as u64)
                {
                    return Err(format!("Oversized tar entry: {path}"));
                }
                let mut content = Vec::new();
                entry
                    .read_to_end(&mut content)
                    .map_err(|error| error.to_string())?;
                if content.len() as u64 != size {
                    return Err(format!("Truncated tar entry: {path}"));
                }
                files.insert(path, content);
            }
        }
        let end = tar.into_inner().position() as usize;
        if end < 512
            || bytes
                .get(end - 512..)
                .is_none_or(|rest| rest.len() < 1024 || rest.iter().any(|&byte| byte != 0))
        {
            return Err("Invalid tar end marker or trailing data".into());
        }
        let mut directories = BTreeSet::new();
        for path in files.keys() {
            for (end, _) in path.match_indices('/') {
                if files.contains_key(&path[..end]) {
                    return Err(format!("File/directory collision at {}", &path[..end]));
                }
                directories.insert(&path[..end]);
            }
        }
        if entries
            .iter()
            .any(|path| !files.contains_key(path) && !directories.contains(path.as_str()))
        {
            return Err("Empty tar directories are unsupported".into());
        }
        let manifest: Manifest = serde_json::from_slice(
            &files
                .remove("plugin.json")
                .ok_or("Missing root plugin.json")?,
        )
        .map_err(|error| error.to_string())?;
        manifest.validate(host_version)?;
        let inspector = files
            .get(COMPONENT_MANIFEST)
            .map(|component| {
                InspectorBundle::from_archive(&manifest, component, |path| {
                    files.get(path).map(Vec::as_slice)
                })
            })
            .transpose()?;
        let archive = Self {
            manifest,
            sha256: Self::digest(bytes),
            files,
            inspector,
        };
        archive.validate_contents()?;
        Ok(archive)
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    pub fn sha256(&self) -> &str {
        &self.sha256
    }

    pub fn inspector_bundle(&self) -> Option<&InspectorBundle> {
        self.inspector.as_ref()
    }

    pub fn file(&self, path: &str) -> Option<&[u8]> {
        self.files.get(path).map(Vec::as_slice)
    }

    pub fn files_under<'a>(&'a self, path: &str) -> impl Iterator<Item = (&'a str, &'a [u8])> {
        let prefix = format!("{path}/");
        self.files
            .range(prefix.clone()..)
            .take_while(move |(key, _)| key.starts_with(&prefix))
            .map(move |(key, bytes)| (&key[path.len() + 1..], bytes.as_slice()))
    }

    fn validate_contents(&self) -> Result<(), String> {
        let mut claimed = BTreeSet::new();
        for resource in &self.manifest.resources {
            match &resource.source {
                Source::Bundled { path } => {
                    if !resource_path(path) || self.file(path).is_some() {
                        return Err(format!("Invalid resource directory: {path}"));
                    }
                    let mut count = 0;
                    for (relative, _) in self.files_under(path) {
                        if resource.kind == NativeKind::Package
                            && !relative.split_once('/').is_some_and(|(root, _)| {
                                matches!(root, "prompts" | "skills" | "themes")
                            })
                        {
                            return Err(format!("Unexpected Package file in {path}: {relative}"));
                        }
                        claim(&mut claimed, format!("{path}/{relative}"))?;
                        count += 1;
                    }
                    if count == 0
                        || (resource.kind == NativeKind::Skill
                            && self.file(&format!("{path}/SKILL.md")).is_none())
                    {
                        return Err(format!("Missing resource content in {path}"));
                    }
                }
                Source::Prebuilt { targets } => {
                    for (target, path) in targets {
                        let suffix = match target.split_once('-') {
                            Some(("macos", "aarch64" | "x86_64")) => ".dylib",
                            Some(("windows", "aarch64" | "x86_64")) => ".dll",
                            Some(("linux", "aarch64" | "x86_64")) => ".so",
                            _ => return Err(format!("Unsupported extension target: {target}")),
                        };
                        if !resource_path(path)
                            || !path.ends_with(suffix)
                            || self.file(path).is_none_or(<[u8]>::is_empty)
                        {
                            return Err(format!("Missing or invalid library for {target}: {path}"));
                        }
                        claim(&mut claimed, path.clone())?;
                    }
                    resource.local_path()?;
                }
                Source::Global { .. } => (),
            }
        }
        if let Some(bundle) = &self.inspector {
            claim(&mut claimed, COMPONENT_MANIFEST.into())?;
            for path in bundle.paths() {
                claim(&mut claimed, path)?;
            }
        }
        if claimed.len() != self.files.len() {
            return Err(
                "Every payload file must belong to exactly one resource or component panel".into(),
            );
        }
        Ok(())
    }
}

fn claim(claimed: &mut BTreeSet<String>, path: String) -> Result<(), String> {
    if !claimed.insert(path.clone()) {
        return Err(format!("Overlapping resource paths at {path}"));
    }
    Ok(())
}

fn resource_path(path: &str) -> bool {
    path.starts_with("resources/") && portable_path(path)
}

pub(super) fn portable_part(part: &str) -> bool {
    let base = part
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    !part.is_empty()
        && part.len() <= 96
        && !part.starts_with('.')
        && !part.ends_with('.')
        && part
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        && !matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        && !(base.len() == 4
            && (base.starts_with("COM") || base.starts_with("LPT"))
            && base.as_bytes()[3].is_ascii_digit())
}

pub(super) fn portable_path(path: &str) -> bool {
    path.len() <= 160 && path.split('/').count() <= 12 && path.split('/').all(portable_part)
}
