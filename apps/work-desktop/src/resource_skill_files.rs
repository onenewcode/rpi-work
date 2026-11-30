use std::collections::BTreeMap;
use std::fs::{self, File, Metadata};
use std::io::Read;
use std::path::Path;
use work_core::api::{
    NativeManagement, SKILL_ENTRY_MAX_BYTES, SKILL_IMPORT_MAX_BYTES, SKILL_IMPORT_MAX_FILES,
};

pub(super) fn read_skill_import(path: &Path) -> Result<NativeManagement, String> {
    let mut files = BTreeMap::new();
    let mut budget = SKILL_IMPORT_MAX_BYTES;
    if checked_metadata(path)?.is_dir() {
        read_directory(path, "", 1, &mut budget, &mut files)?;
    } else {
        if path.file_name().and_then(|name| name.to_str()) != Some("SKILL.md") {
            return Err("Choose a SKILL.md file or a folder containing SKILL.md.".into());
        }
        read_file(path, "SKILL.md".into(), &mut budget, &mut files)?;
    }
    if !files
        .get("SKILL.md")
        .is_some_and(|bytes| !bytes.is_empty() && std::str::from_utf8(bytes).is_ok())
    {
        return Err("The skill needs a nonempty UTF-8 SKILL.md at its root.".into());
    }
    Ok(NativeManagement::ImportSkill { files })
}

fn checked_metadata(path: &Path) -> Result<Metadata, String> {
    let metadata = fs::symlink_metadata(path).map_err(|error| error.to_string())?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err("Skill folders cannot contain reparse points.".into());
        }
    }
    if !metadata.is_file() && !metadata.is_dir() {
        return Err("Skill folders cannot contain links or special files.".into());
    }
    Ok(metadata)
}

fn read_directory(
    path: &Path,
    relative: &str,
    depth: usize,
    budget: &mut usize,
    files: &mut BTreeMap<String, Vec<u8>>,
) -> Result<(), String> {
    if depth > 12 {
        return Err("Skill folder nesting exceeds 12 levels.".into());
    }
    for entry in fs::read_dir(path).map_err(|error| error.to_string())? {
        let entry = entry.map_err(|error| error.to_string())?;
        let name = entry.file_name();
        let name = name.to_str().ok_or("Skill filenames must be UTF-8.")?;
        if name.starts_with('.') {
            continue;
        }
        if name.contains(['/', '\\']) {
            return Err("Skill filenames cannot contain path separators.".into());
        }
        let relative = if relative.is_empty() {
            name.into()
        } else {
            format!("{relative}/{name}")
        };
        let path = entry.path();
        if checked_metadata(&path)?.is_dir() {
            read_directory(&path, &relative, depth + 1, budget, files)?;
        } else {
            read_file(&path, relative, budget, files)?;
        }
    }
    Ok(())
}

fn read_file(
    path: &Path,
    relative: String,
    budget: &mut usize,
    files: &mut BTreeMap<String, Vec<u8>>,
) -> Result<(), String> {
    if files.len() >= SKILL_IMPORT_MAX_FILES {
        return Err("Skill folder exceeds 128 files.".into());
    }
    let limit = if relative == "SKILL.md" {
        (*budget).min(SKILL_ENTRY_MAX_BYTES)
    } else {
        *budget
    };
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|file| file.take((limit + 1) as u64).read_to_end(&mut bytes))
        .map_err(|error| error.to_string())?;
    if bytes.len() > limit {
        return Err("Skill exceeds the 64 KiB SKILL.md or 1 MiB total limit.".into());
    }
    *budget -= bytes.len();
    files.insert(relative, bytes);
    Ok(())
}
