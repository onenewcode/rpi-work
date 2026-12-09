//! Offline admission/typed-port regression. A nonexistent native executable makes
//! any accidental install/host launch a test failure; no public network is needed.
use std::sync::Arc;
use work_client::{LocalWorkspace, WorkClient, WorkspaceClient};
use work_core::api::{
    NativeScope, NodeApi, NodeErrorKind, PortalDownloadCancel, PortalInstall, PortalQuery,
};
use work_node_service::{HttpServer, ServerConfig};

fn request() -> PortalInstall {
    PortalInstall {
        name: "rpi-todo".into(),
        version: "0.3.4".into(),
        repository: "https://github.com/pi-rust/rpi-extension".into(),
        scope: NativeScope::Project,
        kind: None,
        trusted: false,
        update: None,
        copy: None,
    }
}
async fn check_port(port: &dyn NodeApi, project: &str) {
    let query = PortalQuery {
        per_page: 101,
        ..PortalQuery::default()
    };
    assert_eq!(
        port.portal_packages(query).await.unwrap_err().kind,
        NodeErrorKind::InvalidInput
    );
    assert_eq!(
        port.portal_install(project, request())
            .await
            .unwrap_err()
            .kind,
        NodeErrorKind::InvalidInput
    );
    let mut hostile = request();
    hostile.trusted = true;
    hostile.name = "--build;whoami".into();
    assert_eq!(
        port.portal_install(project, hostile)
            .await
            .unwrap_err()
            .kind,
        NodeErrorKind::InvalidInput
    );
    let mut reviewed = request();
    reviewed.trusted = true;
    assert_eq!(
        port.portal_install("missing-project", reviewed)
            .await
            .unwrap_err()
            .kind,
        NodeErrorKind::NotFound
    );
}
#[expect(
    clippy::too_many_lines,
    reason = "Check the admission cases against the same server and client session"
)]
async fn check_http_admission(base: &str, project: &str) {
    let raw = reqwest::Client::builder()
        .cookie_store(true)
        .no_proxy()
        .build()
        .unwrap();
    let url = format!("{base}/api/v1/projects/{project}/portal/install");
    let download_url = format!("{base}/api/v1/portal/downloads/{}", "a".repeat(64));
    let cancel_url = format!("{download_url}/cancel");
    assert_eq!(
        raw.post(&cancel_url)
            .header("x-rpi-web", "1")
            .json(&serde_json::json!({}))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        raw.post(&url)
            .header("x-rpi-web", "1")
            .json(&request())
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        raw.post(format!("{base}/api/v1/auth"))
            .header("x-rpi-web", "1")
            .json(&serde_json::json!({"password":"portal-fixture-only"}))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        raw.post(&url)
            .json(&request())
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(
        raw.post(&url)
            .header("x-rpi-web", "1")
            .header("Origin", "https://foreign.invalid")
            .json(&request())
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    let mut unknown = serde_json::to_value(request()).unwrap();
    unknown["command"] = serde_json::json!("rpi install something --build");
    assert_eq!(
        raw.post(&url)
            .header("x-rpi-web", "1")
            .json(&unknown)
            .send()
            .await
            .unwrap()
            .status(),
        400
    );
    assert_eq!(
        raw.get(format!("{base}/api/v1/portal/packages?perPage=invalid"))
            .send()
            .await
            .unwrap()
            .status(),
        400
    );
    let invalid = serde_json::json!({"project":project,"request":request()});
    let mut forged = invalid.clone();
    forged["principal"] = serde_json::json!("local");
    for (payload, diagnostic) in [
        (forged, "invalid typed resource request"),
        (invalid, "explicit trust authorization is required"),
    ] {
        let rejected = raw
            .post(&download_url)
            .header("x-rpi-web", "1")
            .json(&payload)
            .send()
            .await
            .unwrap();
        assert_eq!(rejected.status(), 400);
        let error: serde_json::Value = rejected.json().await.unwrap();
        assert!(
            error["error"].as_str().unwrap().contains(diagnostic),
            "{error}"
        );
    }
    let cancelled: PortalDownloadCancel = raw
        .post(&cancel_url)
        .header("x-rpi-web", "1")
        .json(&serde_json::json!({}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cancelled, PortalDownloadCancel::Missing);
}
#[tokio::test]
async fn portal_ports_share_owner_and_fail_closed_before_network_or_native_execution() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let local = Arc::new(
                LocalWorkspace::new(root.path().join("must-not-run"), root.path().join("node"))
                    .unwrap(),
            );
            let owner = local.node_owner();
            let local_port = WorkspaceClient::Local(local.clone());
            let mut server = HttpServer::start(
                owner.clone(),
                ServerConfig {
                    bind: "127.0.0.1:0".parse().unwrap(),
                    password: "portal-fixture-only".into(),
                    allowed_hosts: vec![],
                    node_id: "portal-admission".into(),
                    assets: None,
                    web_proxy: false,
                    allow_sharing: true,
                },
            )
            .unwrap();
            let base = format!("http://{}", server.address());
            let http = WorkClient::new(&format!("{base}/")).unwrap();
            assert_eq!(
                NodeApi::portal_packages(&http, PortalQuery::default())
                    .await
                    .unwrap_err()
                    .kind,
                NodeErrorKind::AccessDenied
            );
            assert_eq!(local.projects().await.unwrap(), []);
            let remote = WorkspaceClient::Remote(http.clone());
            assert!(matches!(
                remote.portal_install_global(request()).await,
                Err(work_client::ClientError::Api { status, .. }) if status.as_u16() == 401
            ));
            assert_eq!(
                NodeApi::portal_install(&http, "no-project", request())
                    .await
                    .unwrap_err()
                    .kind,
                NodeErrorKind::AccessDenied
            );
            http.login("portal-fixture-only").await.unwrap();
            let mut project_scope = request();
            project_scope.trusted = true;
            for client in [&local_port, &remote] {
                let error = client
                    .portal_install_global(project_scope.clone())
                    .await
                    .unwrap_err();
                assert!(
                    error.to_string().contains("requires global scope"),
                    "{error}"
                );
            }
            let project = local.create_project("portal", None, false).await.unwrap();
            for port in [
                &local_port as &dyn NodeApi,
                &remote,
                local.as_ref(),
                owner.as_ref(),
                &http,
            ] {
                check_port(port, &project.id).await;
            }
            check_http_admission(&base, &project.id).await;
            assert!(!root.path().join("node/artifacts/portal").exists());
            server.drain().await.unwrap();
            owner.shutdown().await;
        })
        .await;
}
