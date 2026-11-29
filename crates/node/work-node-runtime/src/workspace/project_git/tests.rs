use std::{
    fs,
    path::{Path, PathBuf},
};

use super::command::{git, text_line};
use super::repository::Repository;
use super::{LocalError, LocalWorkspace, ProjectGit, ProjectGitAction, WorkspaceError};

struct Fixture {
    directory: tempfile::TempDir,
    root: PathBuf,
    owner: LocalWorkspace,
    id: String,
}

impl Fixture {
    async fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("project with spaces");
        fs::create_dir(&root).unwrap();
        git(&root, &["init", "--initial-branch=main"])
            .await
            .unwrap();
        configure(&root).await;
        let owner = LocalWorkspace::new("unused-by-git-test".into(), directory.path().join("data"))
            .unwrap();
        let project = owner.register_project("Git project", &root).unwrap();
        Self {
            directory,
            root,
            owner,
            id: project.id,
        }
    }

    async fn git(&self, args: &[&str]) -> String {
        text_line(&git(&self.root, args).await.unwrap())
    }

    async fn state(&self) -> ProjectGit {
        self.owner.project_git(&self.id).await.unwrap()
    }

    async fn action(&self, action: ProjectGitAction) -> Result<ProjectGit, WorkspaceError> {
        self.owner.project_git_action(&self.id, action).await
    }
}

async fn configure(root: &Path) {
    for (key, value) in [
        ("user.name", "Fixture Author"),
        ("user.email", "git@example.invalid"),
        ("commit.gpgSign", "false"),
        ("core.autocrlf", "false"),
    ] {
        git(root, &["config", key, value]).await.unwrap();
    }
}

#[tokio::test]
async fn unborn_branch_and_commit_applies_only_the_validated_index_tree() {
    let fixture = Fixture::new().await;
    let initial = fixture.state().await;
    assert_eq!(initial.branch.as_deref(), Some("main"));
    assert_eq!(initial.staged, 0);
    assert_eq!(initial.commits.len(), 0);
    assert!(!fixture.root.join(".git/index").exists());
    let branch = fixture
        .action(ProjectGitAction::Branch {
            name: "topic/first".into(),
        })
        .await
        .unwrap();
    assert_eq!(branch.branch.as_deref(), Some("topic/first"));

    let path = fixture.root.join("file.txt");
    fs::write(&path, "first staged revision\n").unwrap();
    fixture.git(&["add", "file.txt"]).await;
    fs::write(&path, "unstaged working copy\n").unwrap();
    let index = fixture.root.join(".git/index");
    let index_before = fs::read(&index).unwrap();
    let (old_tree, staged_diff) = Repository::open(&fixture.root)
        .await
        .unwrap()
        .staged_patch()
        .await
        .unwrap();
    assert_eq!(
        fixture.state().await.index_tree.as_deref(),
        Some(old_tree.as_str())
    );
    assert!(staged_diff.contains("+first staged revision"));
    assert!(!staged_diff.contains("unstaged working copy"));
    assert_eq!(fs::read(&index).unwrap(), index_before);
    assert!(
        !fixture
            .root
            .join(".git/objects")
            .join(&old_tree[..2])
            .join(&old_tree[2..])
            .exists()
    );

    fixture.git(&["add", "file.txt"]).await;
    fs::write(&path, "changed after staging\n").unwrap();
    let error = fixture
        .action(ProjectGitAction::Commit {
            message: "Stale".into(),
            index_tree: old_tree,
        })
        .await
        .unwrap_err();
    assert!(error.to_string().contains("staged changes have changed"));
    let staged = fixture.state().await;
    assert_eq!(staged.commits.len(), 0);
    assert_eq!(staged.staged, 1);
    let committed = fixture
        .action(ProjectGitAction::Commit {
            message: "First commit\n\nMore detail".into(),
            index_tree: staged.index_tree.unwrap(),
        })
        .await
        .unwrap();
    assert_eq!(committed.staged, 0);
    assert_eq!(committed.commits.len(), 1);
    assert_eq!(committed.commits[0].subject, "First commit");
    assert_eq!(committed.commits[0].author, "Fixture Author");
    assert_eq!(
        fixture.git(&["show", "HEAD:file.txt"]).await,
        "unstaged working copy"
    );
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "changed after staging\n"
    );
    assert!(!fixture.root.join(".git/index.lock").exists());
}

#[tokio::test]
async fn commits_a_staged_change_alongside_unchanged_tracked_files() {
    let fixture = Fixture::new().await;
    fs::write(fixture.root.join("file.txt"), "original\n").unwrap();
    fs::write(fixture.root.join("other.txt"), "unchanged\n").unwrap();
    fixture.git(&["add", "file.txt", "other.txt"]).await;
    fixture.git(&["commit", "-m", "Initial"]).await;
    fs::write(fixture.root.join("file.txt"), "staged\n").unwrap();
    fixture.git(&["add", "file.txt"]).await;

    let state = fixture.state().await;
    let result = fixture
        .action(ProjectGitAction::Commit {
            message: "Update file".into(),
            index_tree: state.index_tree.unwrap(),
        })
        .await
        .unwrap();
    assert_eq!(result.staged, 0);
    assert_eq!(result.commits[0].subject, "Update file");
    assert_eq!(fixture.git(&["show", "HEAD:other.txt"]).await, "unchanged");
}

#[tokio::test]
async fn refuses_existing_branch_and_registered_nested_directory() {
    let fixture = Fixture::new().await;
    fixture
        .git(&["commit", "--allow-empty", "-m", "Initial"])
        .await;
    fixture.git(&["branch", "existing"]).await;
    assert!(
        fixture
            .action(ProjectGitAction::Branch {
                name: "existing".into()
            })
            .await
            .is_err()
    );
    assert!(
        fixture
            .action(ProjectGitAction::Branch {
                name: "@{-1}".into()
            })
            .await
            .is_err()
    );
    assert_eq!(fixture.state().await.branch.as_deref(), Some("main"));
    assert!(matches!(
        fixture.owner.project_git("unknown").await,
        Err(WorkspaceError::Local(LocalError::NotFound(_)))
    ));
    let nested = fixture.root.join("nested");
    fs::create_dir(&nested).unwrap();
    let project = fixture.owner.register_project("Nested", &nested).unwrap();
    assert!(fixture.owner.project_git(&project.id).await.is_err());
}

#[tokio::test]
async fn pulls_only_current_upstream_and_refuses_divergence_with_rebase_configured() {
    let fixture = Fixture::new().await;
    fixture
        .git(&["commit", "--allow-empty", "-m", "Initial"])
        .await;
    assert!(fixture.action(ProjectGitAction::Pull).await.is_err());
    let remote = fixture.directory.path().join("remote.git");
    let peer = fixture.directory.path().join("peer");
    fixture
        .git(&[
            "init",
            "--bare",
            "--initial-branch=main",
            remote.to_str().unwrap(),
        ])
        .await;
    fixture
        .git(&["remote", "add", "origin", remote.to_str().unwrap()])
        .await;
    fixture
        .git(&["push", "--set-upstream", "origin", "main"])
        .await;
    fixture
        .git(&["clone", remote.to_str().unwrap(), peer.to_str().unwrap()])
        .await;
    configure(&peer).await;
    git(&peer, &["commit", "--allow-empty", "-m", "Remote change"])
        .await
        .unwrap();
    git(&peer, &["branch", "unrelated"]).await.unwrap();
    git(&peer, &["push", "origin", "main", "unrelated"])
        .await
        .unwrap();
    fixture.git(&["config", "pull.rebase", "true"]).await;
    fixture.git(&["config", "pull.autostash", "true"]).await;
    let state = fixture.action(ProjectGitAction::Pull).await.unwrap();
    assert_eq!(state.upstream.as_deref(), Some("origin/main"));
    assert_eq!(state.commits[0].subject, "Remote change");
    assert!(
        git(
            &fixture.root,
            &["show-ref", "--verify", "refs/remotes/origin/unrelated"]
        )
        .await
        .is_err()
    );

    fixture
        .git(&["commit", "--allow-empty", "-m", "Local divergence"])
        .await;
    git(
        &peer,
        &["commit", "--allow-empty", "-m", "Remote divergence"],
    )
    .await
    .unwrap();
    git(&peer, &["push"]).await.unwrap();
    let before = fixture.git(&["rev-parse", "HEAD"]).await;
    assert!(fixture.action(ProjectGitAction::Pull).await.is_err());
    assert_eq!(fixture.git(&["rev-parse", "HEAD"]).await, before);
    assert!(!fixture.root.join(".git/rebase-merge").exists());
    assert!(!fixture.root.join(".git/MERGE_HEAD").exists());
}
