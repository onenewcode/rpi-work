//! Run with an isolated rpi host, installed node extension and Work RPC fixture.
#[path = "../../../../tests/support/legacy_fixture.rs"]
mod legacy_fixture;

use serde_json::{Value, json};
use std::sync::Arc;
use work_host::node_client;
use work_node_runtime::workspace::LocalWorkspace;
use work_node_service::{HttpServer, MobileTlsIdentity, ServerConfig};

#[tokio::test]
#[ignore = "requires isolated RPI_CODING_AGENT_DIR, RPI_WORK_RPI_BIN and WORK_RPC_FIXTURE"]
async fn extension_carries_password_http_and_pinned_qr_realtime() {
    assert_eq!(std::env::var("RPI_TEST_ISOLATED").as_deref(), Ok("1"));
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let owner = Arc::new(
        LocalWorkspace::with_session_dir(
            std::env::var_os("WORK_RPC_FIXTURE").unwrap().into(),
            data.clone(),
            Some(root.path().join("sessions")),
        )
        .unwrap(),
    );
    let config = ServerConfig {
        bind: "127.0.0.1:0".parse().unwrap(),
        password: "fixture-password".into(),
        allowed_hosts: vec![],
        node_id: "outbound-extension-fixture".into(),
        assets: None,
        web_proxy: false,
        allow_sharing: true,
    };
    let mut http = HttpServer::start(owner.clone(), config.clone()).unwrap();
    let project = owner
        .create_project("remote fixture", None, false)
        .await
        .unwrap();
    let session = legacy_fixture::seed_legacy(&data, &project.id, "proxy-session");
    let origin = format!("http://{}", http.address());
    let (client, transport) = node_client::connect(&origin, None).await.unwrap();
    assert!(
        client
            .login("fixture-password")
            .await
            .unwrap()
            .authenticated
    );
    assert_eq!(client.projects().await.unwrap()[0].id, project.id);
    assert!(!client.probe().await.unwrap().auth.authenticated);
    let state = client
        .command::<Value>(&session, json!({"type":"get_state"}))
        .await
        .unwrap();
    assert!(state.data.unwrap()["fixturePid"].is_number());
    drop(transport);
    assert!(client.health().await.is_err());

    let identity = MobileTlsIdentity::load_or_create(&data).unwrap();
    let pin = identity.certificate_sha256().to_owned();
    let mut tls = HttpServer::start_mobile_tls(
        owner.clone(),
        config,
        None,
        http.sharing_control(),
        identity,
    )
    .unwrap();
    let origin = format!("https://{}", tls.address());
    let (wrong, _transport) = node_client::connect(&origin, Some(&"0".repeat(64)))
        .await
        .unwrap();
    assert!(wrong.qr_authorization_node().await.is_err());
    let (client, _transport) = node_client::connect(&origin, Some(&pin)).await.unwrap();
    let ticket = tls.issue_qr_authorization().unwrap();
    assert_eq!(
        client.qr_authorization_node().await.unwrap().as_deref(),
        Some("outbound-extension-fixture")
    );
    assert!(
        client
            .redeem_qr_authorization(&ticket.ticket)
            .await
            .unwrap()
            .authenticated
    );
    let state = client
        .command::<Value>(&session, json!({"type":"get_state"}))
        .await
        .unwrap();
    assert!(state.data.unwrap()["fixturePid"].is_number());
    drop(client);
    tls.drain().await.unwrap();
    http.drain().await.unwrap();
    owner.shutdown().await;
}

#[tokio::test]
#[ignore = "requires an isolated empty agent directory or an extension predating outbound support"]
async fn unavailable_extension_prevents_browsing_and_outbound_tcp() {
    assert_eq!(std::env::var("RPI_TEST_ISOLATED").as_deref(), Ok("1"));
    let runtime = work_host::setup::runtime_executable().unwrap();
    assert!(!work_host::setup::supports_node_client(&runtime).await);
    let target = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", target.local_addr().unwrap());
    assert!(node_client::connect(&origin, None).await.is_err());
    assert!(node_client::discover().await.is_err());
    target.set_nonblocking(true).unwrap();
    assert_eq!(
        target.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}
