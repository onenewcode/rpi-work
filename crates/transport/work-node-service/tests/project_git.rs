use std::{path::Path, process::Command, sync::Arc};

use serde_json::json;
use work_client::{ClientError, ProjectGitAction, WorkClient, WorkspaceClient};
use work_node_runtime::workspace::LocalWorkspace;
use work_node_service::{HttpServer, ServerConfig};

fn git(root: &Path, args: &[&str]) {
    let result = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
}

async fn assert_public_git_unavailable(address: std::net::SocketAddr, project_id: &str) {
    let raw = reqwest::Client::builder()
        .cookie_store(true)
        .no_proxy()
        .build()
        .unwrap();
    assert_eq!(
        raw.post(format!("http://{address}/api/v1/auth"))
            .header("x-rpi-web", "1")
            .json(&json!({"password": "public-git-fixture"}))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    let url = format!("http://{address}/api/v1/local/projects/{project_id}/git");
    for request in [
        raw.get(&url),
        raw.post(format!("{url}/action"))
            .json(&json!({"type": "branch", "name": "forbidden"})),
        raw.post(format!("{url}/draft"))
            .json(&json!({"model": null})),
    ] {
        assert_eq!(
            request
                .header("x-rpi-web", "1")
                .send()
                .await
                .unwrap()
                .status(),
            404
        );
    }
}

#[tokio::test]
async fn git_actions_use_the_authenticated_private_ipc_entrance() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("Git project");
    std::fs::create_dir(&root).unwrap();
    git(&root, &["init", "--initial-branch=main"]);
    git(&root, &["config", "user.name", "Git Test"]);
    git(&root, &["config", "user.email", "git@example.invalid"]);
    git(&root, &["config", "commit.gpgSign", "false"]);
    let owner = Arc::new(
        LocalWorkspace::new(temp.path().join("unused-rpi"), temp.path().join("data")).unwrap(),
    );
    let project = owner
        .create_project("Git project", Some(root.to_str().unwrap()), false)
        .await
        .unwrap();
    let capability = "private-git-fixture-0123456789abcdef";
    let config = ServerConfig {
        bind: "127.0.0.1:0".parse().unwrap(),
        password: "public-git-fixture".into(),
        allowed_hosts: vec![],
        node_id: "git-fixture".into(),
        assets: None,
        web_proxy: false,
        allow_sharing: true,
    };
    let mut public = HttpServer::start(owner.clone(), config.clone()).unwrap();
    #[cfg(unix)]
    let endpoint = temp.path().join("work.sock");
    #[cfg(windows)]
    let endpoint = std::path::PathBuf::from(format!(
        r"\\.\pipe\workrpi-{}",
        work_node_service::random_secret().unwrap()
    ));
    let mut private =
        HttpServer::start_control_ipc(owner.clone(), config, capability.into(), endpoint.clone())
            .unwrap();
    let local =
        WorkspaceClient::from(WorkClient::local_control_ipc(&endpoint, capability).unwrap());
    assert!(local.is_local());

    assert_public_git_unavailable(public.address(), &project.id).await;

    let initial = local.project_git(&project.id).await.unwrap();
    assert_eq!(initial.branch.as_deref(), Some("main"));
    assert_eq!(initial.staged, 0);
    assert!(matches!(
        local.project_git_draft(&project.id, None).await.unwrap_err(),
        ClientError::Api { status, message }
            if status.as_u16() == 400 && message.contains("Stage changes before drafting")
    ));
    let branch = local
        .project_git_action(
            &project.id,
            ProjectGitAction::Branch {
                name: "topic/http".into(),
            },
        )
        .await
        .unwrap();
    assert_eq!(branch.branch.as_deref(), Some("topic/http"));
    std::fs::write(root.join("file.txt"), "staged change\n").unwrap();
    git(&root, &["add", "file.txt"]);
    let staged = local.project_git(&project.id).await.unwrap();
    assert_eq!(staged.staged, 1);
    let committed = local
        .project_git_action(
            &project.id,
            ProjectGitAction::Commit {
                message: "Commit through private HTTP".into(),
                index_tree: staged.index_tree.unwrap(),
            },
        )
        .await
        .unwrap();
    assert_eq!(committed.staged, 0);
    assert_eq!(committed.commits[0].subject, "Commit through private HTTP");
    assert_eq!(local.project_git(&project.id).await.unwrap(), committed);

    private.drain().await.unwrap();
    public.drain().await.unwrap();
    owner.shutdown().await;
}
