//! Save an existing UTF-8 file through the local workspace owner.

use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::Path,
    sync::Mutex,
};

use work_node_api::api::{PROJECT_TEXT_MAX_BYTES, ProjectFileSave};

use super::{
    LocalError, LocalWorkspace, WorkspaceError,
    directory::browsable,
    resources::{conflict, digest, invalid, plain_directory},
};

// Compare and publish under one lock for concurrent saves through this owner.
static SAVES: Mutex<()> = Mutex::new(());

impl LocalWorkspace {
    pub async fn save_project_file(
        &self,
        project_id: &str,
        request: ProjectFileSave,
    ) -> Result<(), WorkspaceError> {
        let root = self.project_root(project_id)?;
        tokio::task::spawn_blocking(move || save(&root, &request))
            .await
            .map_err(|_| invalid("project file save worker failed"))?
    }
}

fn read(file: File) -> Result<Vec<u8>, WorkspaceError> {
    let mut bytes = Vec::new();
    file.take(PROJECT_TEXT_MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(LocalError::from)?;
    if bytes.len() > PROJECT_TEXT_MAX_BYTES
        || bytes.contains(&0)
        || std::str::from_utf8(&bytes).is_err()
    {
        return Err(invalid(
            "project editing requires a UTF-8 text file up to 1 MiB",
        ));
    }
    Ok(bytes)
}

fn open_existing(path: &Path) -> Result<File, WorkspaceError> {
    let parent = path
        .parent()
        .ok_or_else(|| invalid("missing project file directory"))?;
    plain_directory(parent, false)?;
    let metadata = fs::symlink_metadata(path).map_err(LocalError::from)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err(invalid("project file reparse point rejected"));
        }
    }
    if !metadata.is_file() {
        return Err(invalid("project editing requires an existing regular file"));
    }
    let mut options = OpenOptions::new();
    options.read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path).map_err(LocalError::from)?;
    if !file.metadata().map_err(LocalError::from)?.is_file() {
        return Err(invalid("project editing requires an existing regular file"));
    }
    Ok(file)
}

fn save(root: &Path, request: &ProjectFileSave) -> Result<(), WorkspaceError> {
    let relative = Path::new(&request.path);
    if request.path.is_empty()
        || request.path.contains(['\\', ':'])
        || request.path.chars().any(char::is_control)
        || !browsable(relative)
    {
        return Err(invalid("expected a browsable project-relative path"));
    }
    let content = request.content.as_bytes();
    if content.len() > PROJECT_TEXT_MAX_BYTES || content.contains(&0) {
        return Err(invalid(
            "project editing requires a UTF-8 text file up to 1 MiB",
        ));
    }
    if request.expected_sha256.len() != 64
        || !request
            .expected_sha256
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(invalid("invalid project file revision"));
    }

    let _save = SAVES.lock().map_err(|_| LocalError::Poisoned)?;
    let path = fs::canonicalize(root)
        .map_err(LocalError::from)?
        .join(relative);
    let file = open_existing(&path)?;
    let metadata = file.metadata().map_err(LocalError::from)?;
    let before = read(file)?;
    if before == content {
        return Ok(());
    }
    let changed = || conflict("project file changed on disk");
    if digest(&before) != request.expected_sha256 {
        return Err(changed());
    }

    let mut stage = tempfile::Builder::new()
        .prefix(".rpi-work-save-")
        .tempfile_in(path.parent().expect("validated project file parent"))
        .map_err(LocalError::from)?;
    stage.write_all(content).map_err(LocalError::from)?;
    stage
        .as_file()
        .set_permissions(metadata.permissions())
        .map_err(LocalError::from)?;
    stage.as_file().sync_all().map_err(LocalError::from)?;
    // Detect other editors and agents that wrote while the replacement was staged.
    if read(open_existing(&path)?)? != before {
        return Err(changed());
    }
    stage
        .persist(&path)
        .map_err(|error| LocalError::from(error.error))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(path: &str, before: &str, content: &str) -> ProjectFileSave {
        ProjectFileSave {
            path: path.into(),
            expected_sha256: digest(before.as_bytes()),
            content: content.into(),
        }
    }

    #[test]
    fn conditional_saves_preserve_bytes_and_refuse_conflicts_and_hidden_paths() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("main.rs");
        fs::write(&path, "// 旧\r\n").unwrap();
        save(root.path(), &request("main.rs", "// 旧\r\n", "// 新\r\n")).unwrap();
        save(root.path(), &request("main.rs", "// 旧\r\n", "// 新\r\n")).unwrap();
        assert!(matches!(
            save(root.path(), &request("main.rs", "// 旧\r\n", "losing edit")),
            Err(WorkspaceError::Local(LocalError::Service {
                kind: super::super::ReplyKind::Conflict,
                ..
            }))
        ));
        assert_eq!(fs::read_to_string(path).unwrap(), "// 新\r\n");
        for path in ["../main.rs", ".git/config", ".ENV.local", "missing"] {
            assert!(save(root.path(), &request(path, "", "payload")).is_err());
        }
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinks_and_preserves_executable_mode() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let project = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let outside = other.path().join("script.sh");
        fs::write(&outside, "outside").unwrap();
        let script = project.path().join("script.sh");
        fs::write(&script, "old").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        symlink(&outside, project.path().join("linked.sh")).unwrap();
        symlink(other.path(), project.path().join("linked-dir")).unwrap();
        for path in ["linked.sh", "linked-dir/script.sh"] {
            assert!(save(project.path(), &request(path, "outside", "changed")).is_err());
        }
        save(project.path(), &request("script.sh", "old", "new")).unwrap();
        assert_eq!(
            script.metadata().unwrap().permissions().mode() & 0o777,
            0o755
        );
        assert_eq!(fs::read_to_string(outside).unwrap(), "outside");
    }
}
