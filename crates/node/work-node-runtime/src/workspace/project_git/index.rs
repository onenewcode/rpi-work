//! Git index locking and snapshots for staged-only reads and commits.

use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};
use tokio::process::Command;

use super::command::{DIAGNOSTIC_LIMIT, GIT_TIMEOUT, checked, git_command, run, text_line};
use super::repository::Repository;
use super::{LocalError, WorkspaceError, git_error};

pub(super) struct IndexLock(PathBuf);

impl IndexLock {
    pub(super) fn acquire(index: &Path) -> Result<Self, WorkspaceError> {
        let mut path = index.as_os_str().to_owned();
        path.push(".lock");
        let path = PathBuf::from(path);
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|error| {
                if error.kind() == ErrorKind::AlreadyExists {
                    git_error("The Git index is locked by another operation")
                } else {
                    LocalError::from(error).into()
                }
            })?;
        Ok(Self(path))
    }
}

impl Drop for IndexLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

pub(super) struct Snapshot<'a> {
    repo: &'a Repository<'a>,
    directory: tempfile::TempDir,
}

impl<'a> Snapshot<'a> {
    pub(super) fn copy(repo: &'a Repository<'a>) -> Result<Self, WorkspaceError> {
        let directory = tempfile::tempdir().map_err(LocalError::from)?;
        fs::create_dir(directory.path().join("objects")).map_err(LocalError::from)?;
        match fs::copy(&repo.index, directory.path().join("index")) {
            Ok(_) => (),
            Err(error) if error.kind() == ErrorKind::NotFound => (),
            Err(error) => return Err(LocalError::from(error).into()),
        }
        Ok(Self { repo, directory })
    }

    fn command(&self, temporary_objects: bool) -> Command {
        let mut command = git_command(self.repo.root);
        command.env("GIT_INDEX_FILE", self.directory.path().join("index"));
        if temporary_objects {
            // Git accepts a C-quoted alternate so path-list separators stay literal.
            let alternate = self.repo.objects.replace('\\', "\\\\").replace('"', "\\\"");
            command
                .env(
                    "GIT_OBJECT_DIRECTORY",
                    self.directory.path().join("objects"),
                )
                .env(
                    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
                    format!("\"{alternate}\""),
                );
        }
        command
    }

    pub(super) async fn tree(&self) -> Result<String, WorkspaceError> {
        self.write_tree(true).await
    }

    pub(super) async fn materialize(&self) -> Result<String, WorkspaceError> {
        self.write_tree(false).await
    }

    async fn write_tree(&self, temporary_objects: bool) -> Result<String, WorkspaceError> {
        let output = run(
            self.command(temporary_objects).arg("write-tree"),
            GIT_TIMEOUT,
            DIAGNOSTIC_LIMIT,
        )
        .await?;
        Ok(text_line(&checked("write-tree", output)?))
    }

    pub(super) async fn base(&self, head: Option<&str>) -> Result<String, WorkspaceError> {
        if let Some(head) = head {
            return Ok(head.to_owned());
        }
        let output = run(
            self.command(true).arg("mktree"),
            GIT_TIMEOUT,
            DIAGNOSTIC_LIMIT,
        )
        .await?;
        Ok(text_line(&checked("mktree", output)?))
    }

    pub(super) async fn has_conflicts(&self) -> Result<bool, WorkspaceError> {
        let output = run(
            self.command(true).args([
                "diff",
                "--cached",
                "--quiet",
                "--no-ext-diff",
                "--diff-filter=U",
                "--",
            ]),
            GIT_TIMEOUT,
            DIAGNOSTIC_LIMIT,
        )
        .await?;
        if output.status.code() == Some(1) {
            return Ok(true);
        }
        checked("diff", output)?;
        Ok(false)
    }

    pub(super) async fn diff(
        &self,
        base: &str,
        options: &[&str],
        limit: usize,
    ) -> Result<Vec<u8>, WorkspaceError> {
        self.diff_snapshot(base, None, options, limit).await
    }

    pub(super) async fn diff_tree(
        &self,
        base: &str,
        tree: &str,
        limit: usize,
    ) -> Result<Vec<u8>, WorkspaceError> {
        self.diff_snapshot(base, Some(tree), &["--patch"], limit)
            .await
    }

    async fn diff_snapshot(
        &self,
        base: &str,
        tree: Option<&str>,
        options: &[&str],
        limit: usize,
    ) -> Result<Vec<u8>, WorkspaceError> {
        let mut command = self.command(true);
        command
            .arg("diff")
            .args([
                "--no-ext-diff",
                "--no-textconv",
                "--no-color",
                "--find-renames",
                "--ignore-submodules=none",
            ])
            .args(options);
        if let Some(tree) = tree {
            // Compare object contents, without Git's index-to-worktree stat shortcut.
            command.args([base, tree]);
        } else {
            command.args(["--cached", base]);
        }
        command.arg("--");
        checked("diff", run(&mut command, GIT_TIMEOUT, limit).await?)
    }
}
