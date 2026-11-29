//! Opt-in online-install acceptance host. Explicit binary and isolated roots only.
use sha2::{Digest, Sha256};
use std::{
    io::{self, Write},
    path::PathBuf,
    sync::Arc,
};
use work_node_runtime::workspace::LocalWorkspace;
use work_node_service::{HttpServer, ServerConfig};

async fn serve() {
    let root =
        PathBuf::from(std::env::var_os("WORK_PORTAL_TEST_ROOT").expect("isolated root required"));
    let bin = PathBuf::from(
        std::env::var_os("WORK_PORTAL_NATIVE_BIN").expect("explicit native executable required"),
    );
    assert!(root.is_absolute() && root.is_dir() && bin.is_absolute() && bin.is_file());
    let expected =
        std::env::var("WORK_PORTAL_NATIVE_SHA256").expect("reviewed binary digest required");
    assert_eq!(
        format!("{:x}", Sha256::digest(std::fs::read(&bin).unwrap())),
        expected
    );
    let agent = PathBuf::from(
        std::env::var_os("RPI_CODING_AGENT_DIR").expect("isolated agent root required"),
    );
    assert!(agent.starts_with(&root));
    let owner = Arc::new(
        LocalWorkspace::with_session_dir(bin, root.join("node"), Some(root.join("sessions")))
            .unwrap(),
    );
    std::fs::create_dir_all(root.join("project")).unwrap();
    let project = owner
        .create_project("Portal acceptance", root.join("project").to_str(), false)
        .await
        .unwrap();
    let mut server = HttpServer::start(
        owner.clone(),
        ServerConfig {
            bind: "127.0.0.1:0".parse().unwrap(),
            password: "portal-loopback-only".into(),
            allowed_hosts: vec![],
            node_id: "isolated-portal-test".into(),
            assets: std::env::var_os("WORK_PORTAL_ASSETS").map(PathBuf::from),
            web_proxy: false,
            allow_sharing: true,
        },
    )
    .unwrap();
    println!(
        "{}",
        serde_json::json!({"url":format!("http://{}", server.address()), "projectId":project.id})
    );
    io::stdout().flush().unwrap();
    let (done, wait) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let _ = io::stdin().read_line(&mut line);
        let _ = done.send(());
    });
    let _ = wait.await;
    server.drain().await.unwrap();
    owner.shutdown().await;
}
#[tokio::main(flavor = "current_thread")]
async fn main() {
    tokio::task::LocalSet::new().run_until(serve()).await;
}
