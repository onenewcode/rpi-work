//! Repository discovery, status, history, and mutations.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use work_node_api::api::{GitCommit, ProjectGit, ProjectGitAction};

use super::command::{
    DIAGNOSTIC_LIMIT, GIT_TIMEOUT, OUTPUT_LIMIT, checked, git, git_command, lines, optional_text,
    run, text, text_line,
};
use super::index::{IndexLock, Snapshot};
use super::{LocalError, WorkspaceError, git_error};

const PULL_TIMEOUT: Duration = Duration::from_secs(60);
const PATCH_LIMIT: usize = 128 * 1024;
const COMMIT_LIMIT: &str = "--max-count=50";
const ACTIVE_OPERATIONS: [&str; 6] = [
    "MERGE_HEAD",
    "CHERRY_PICK_HEAD",
    "REVERT_HEAD",
    "rebase-apply",
    "rebase-merge",
    "sequencer",
];

pub(super) struct Repository<'a> {
    pub(super) root: &'a Path,
    pub(super) index: PathBuf,
    pub(super) objects: String,
}

impl<'a> Repository<'a> {
    pub(super) async fn open(root: &'a Path) -> Result<Self, WorkspaceError> {
        let mut command = git_command(root);
        let output = run(
            command.args(["rev-parse", "--is-inside-work-tree", "--show-prefix"]),
            GIT_TIMEOUT,
            DIAGNOSTIC_LIMIT,
        )
        .await?;
        if !output.status.success() || lines(&output.stdout) != ["true", ""] {
            return Err(git_error(
                "The registered project directory must be the root of a Git working tree",
            ));
        }
        let paths = git(
            root,
            &[
                "rev-parse",
                "--path-format=absolute",
                "--git-path",
                "index",
                "--git-path",
                "objects",
            ],
        )
        .await?;
        let paths = std::str::from_utf8(&paths)
            .map_err(|_| git_error("Git returned a non-UTF-8 repository path"))?;
        let paths = lines(paths.as_bytes());
        let [index, objects] = paths.as_slice() else {
            return Err(git_error("Git returned invalid repository paths"));
        };
        Ok(Self {
            root,
            index: PathBuf::from(index),
            objects: (*objects).to_owned(),
        })
    }

    pub(super) async fn state(&self) -> Result<ProjectGit, WorkspaceError> {
        let (symbolic, head) = tokio::try_join!(self.symbolic_head(), self.head())?;
        let branch = symbolic
            .as_deref()
            .and_then(|name| name.strip_prefix("refs/heads/"))
            .map(str::to_owned);
        let snapshot = Snapshot::copy(self)?;
        let base = snapshot.base(head.as_deref()).await?;
        let names = snapshot
            .diff(
                &base,
                &["--name-only", "-z", "--diff-filter=ACDMRT"],
                OUTPUT_LIMIT,
            )
            .await?;
        let staged = names.iter().filter(|&&byte| byte == 0).count();
        let index_tree = if snapshot.has_conflicts().await? {
            None
        } else {
            Some(snapshot.tree().await?)
        };
        let upstream = match symbolic.as_deref() {
            Some(reference) if branch.is_some() => self
                .upstream(reference)
                .await?
                .map(|upstream| upstream.name),
            _ => None,
        };
        let commits = match head {
            Some(head) => self.commits(&head).await?,
            None => Vec::new(),
        };
        Ok(ProjectGit {
            branch,
            upstream,
            staged,
            commits,
            index_tree,
        })
    }

    /// Reads the staged patch and its tree ID from the same private index snapshot.
    pub(super) async fn staged_patch(&self) -> Result<(String, String), WorkspaceError> {
        let head = self.head().await?;
        let snapshot = Snapshot::copy(self)?;
        let tree = snapshot.tree().await?;
        let base = snapshot.base(head.as_deref()).await?;
        let patch = snapshot.diff(&base, &["--patch"], PATCH_LIMIT).await?;
        if patch.is_empty() {
            return Err(git_error("Stage changes before drafting a Git commit"));
        }
        Ok((tree, String::from_utf8_lossy(&patch).into_owned()))
    }

    async fn symbolic_head(&self) -> Result<Option<String>, WorkspaceError> {
        let mut command = git_command(self.root);
        optional_text(
            "symbolic-ref",
            run(
                command.args(["symbolic-ref", "--quiet", "HEAD"]),
                GIT_TIMEOUT,
                DIAGNOSTIC_LIMIT,
            )
            .await?,
        )
    }

    async fn head(&self) -> Result<Option<String>, WorkspaceError> {
        let mut command = git_command(self.root);
        optional_text(
            "rev-parse",
            run(
                command.args(["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]),
                GIT_TIMEOUT,
                DIAGNOSTIC_LIMIT,
            )
            .await?,
        )
    }

    async fn upstream(&self, reference: &str) -> Result<Option<Upstream>, WorkspaceError> {
        let output = git(self.root, &[
            "for-each-ref",
            "--format=%(refname)%00%(upstream:short)%00%(upstream:remotename)%00%(upstream:remoteref)",
            reference,
        ]).await?;
        for line in lines(&output) {
            if let [name, upstream, remote, remote_ref] =
                line.split('\0').collect::<Vec<_>>().as_slice()
            {
                if *name == reference && !upstream.is_empty() {
                    return Ok(Some(Upstream {
                        name: (*upstream).to_owned(),
                        remote: (*remote).to_owned(),
                        remote_ref: (*remote_ref).to_owned(),
                    }));
                }
            }
        }
        Ok(None)
    }

    async fn commits(&self, head: &str) -> Result<Vec<GitCommit>, WorkspaceError> {
        let output = git(
            self.root,
            &[
                "log",
                COMMIT_LIMIT,
                "--no-notes",
                "--no-show-signature",
                "-z",
                "--format=%H%x00%s%x00%an%x00%aI",
                head,
                "--",
            ],
        )
        .await?;
        let fields = output
            .strip_suffix(&[0])
            .ok_or_else(|| git_error("Git returned incomplete commit history"))?;
        let mut fields = fields.split(|byte| *byte == 0);
        let mut commits = Vec::new();
        while let Some(id) = fields.next() {
            let (Some(subject), Some(author), Some(date)) =
                (fields.next(), fields.next(), fields.next())
            else {
                return Err(git_error("Git returned incomplete commit history"));
            };
            commits.push(GitCommit {
                id: text(id),
                subject: text(subject),
                author: text(author),
                date: text(date),
            });
        }
        Ok(commits)
    }

    pub(super) async fn apply(&self, action: ProjectGitAction) -> Result<(), WorkspaceError> {
        self.require_idle().await?;
        match action {
            ProjectGitAction::Pull => self.pull().await?,
            ProjectGitAction::Branch { name } => self.branch(&name).await?,
            ProjectGitAction::Commit {
                message,
                index_tree,
            } => {
                self.commit(&message, &index_tree).await?;
            }
        }
        Ok(())
    }

    async fn require_idle(&self) -> Result<(), WorkspaceError> {
        let mut arguments = vec!["rev-parse", "--path-format=absolute"];
        for name in ACTIVE_OPERATIONS {
            arguments.extend(["--git-path", name]);
        }
        let paths = git(self.root, &arguments).await?;
        for path in lines(&paths) {
            if Path::new(&path).try_exists().map_err(LocalError::from)? {
                return Err(git_error("Finish the current Git operation first"));
            }
        }
        Ok(())
    }

    async fn branch(&self, name: &str) -> Result<(), WorkspaceError> {
        if name.is_empty() || name.len() > 1024 || name.starts_with('-') || name.contains('\0') {
            return Err(git_error("Enter a valid new Git branch name"));
        }
        let reference = format!("refs/heads/{name}");
        git(self.root, &["check-ref-format", &reference]).await?;
        git(self.root, &["switch", "--no-track", "-c", name]).await?;
        Ok(())
    }

    async fn pull(&self) -> Result<(), WorkspaceError> {
        let reference = self
            .symbolic_head()
            .await?
            .ok_or_else(|| git_error("Switch to a branch with an upstream before pulling"))?;
        let upstream = self
            .upstream(&reference)
            .await?
            .ok_or_else(|| git_error("The current branch has no configured upstream"))?;
        if upstream.remote.is_empty() || !upstream.remote_ref.starts_with("refs/") {
            return Err(git_error("The current branch has no fetchable upstream"));
        }
        let mut command = git_command(self.root);
        checked(
            "pull",
            run(
                command.args([
                    "pull",
                    "--ff-only",
                    "--no-rebase",
                    "--no-autostash",
                    "--no-recurse-submodules",
                    "--no-tags",
                    "--",
                    &upstream.remote,
                    &upstream.remote_ref,
                ]),
                PULL_TIMEOUT,
                OUTPUT_LIMIT,
            )
            .await?,
        )?;
        Ok(())
    }

    async fn commit(&self, message: &str, expected_tree: &str) -> Result<(), WorkspaceError> {
        let message = message.trim();
        if message.is_empty() || message.len() > 16 * 1024 || message.contains('\0') {
            return Err(git_error("Enter a Git commit message of at most 16 KiB"));
        }
        // Hold Git's index lock while validating, materializing the tree and advancing HEAD.
        let _lock = IndexLock::acquire(&self.index)?;
        self.require_idle().await?;
        let head = self.head().await?;
        let snapshot = Snapshot::copy(self)?;
        if snapshot.tree().await? != expected_tree {
            return Err(git_error(
                "The staged changes have changed. Refresh Git state before committing",
            ));
        }
        let base = snapshot.base(head.as_deref()).await?;
        if snapshot
            .diff(&base, &["--name-only", "-z"], OUTPUT_LIMIT)
            .await?
            .is_empty()
        {
            return Err(git_error("Stage changes before committing"));
        }
        // The validation snapshot can cache trees stored only in its private object directory.
        let tree = Snapshot::copy(self)?.materialize().await?;
        if tree != expected_tree {
            return Err(git_error(
                "The staged changes have changed. Refresh Git state before committing",
            ));
        }
        let mut signing = git_command(self.root);
        let signed = optional_text(
            "config",
            run(
                signing.args(["config", "--type=bool", "--get", "commit.gpgSign"]),
                GIT_TIMEOUT,
                DIAGNOSTIC_LIMIT,
            )
            .await?,
        )?;
        let mut args = vec!["commit-tree", &tree, "-m", message];
        if signed.as_deref() == Some("true") {
            args.push("-S");
        }
        if let Some(parent) = &head {
            args.extend(["-p", parent]);
        }
        let commit = text_line(&git(self.root, &args).await?);
        let absent = "0".repeat(tree.len());
        let previous = head.as_deref().unwrap_or(&absent);
        git(
            self.root,
            &[
                "update-ref",
                "-m",
                "commit from RPI Work",
                "HEAD",
                &commit,
                previous,
            ],
        )
        .await?;
        Ok(())
    }
}

struct Upstream {
    name: String,
    remote: String,
    remote_ref: String,
}
