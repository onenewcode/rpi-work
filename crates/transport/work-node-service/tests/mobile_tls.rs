#[path = "../../../../tests/support/legacy_fixture.rs"]
mod legacy_fixture;

use futures_util::StreamExt;
use reqwest::{Client, Response, StatusCode};
use rustls::{RootCertStore, pki_types::CertificateDer};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, sync::Arc, time::Duration};
use tokio::{net::TcpStream, time::timeout};
use tokio_rustls::TlsConnector;
use tokio_tungstenite::{
    client_async,
    tungstenite::{Message, client::IntoClientRequest},
};
use work_core::api::realtime::{SUBPROTOCOL, ServerFrame};
use work_node_runtime::workspace::LocalWorkspace;
use work_node_service::{HttpServer, MobileTlsIdentity, ServerConfig};

const TEST_PASSWORD: &str = "mobile-tls-fixture-only";
const IDENTITY_FILE: &str = "mobile-tls-identity.json";
const AUTH: &str = "/api/v1/auth";
const REDEEM: &str = "/api/v1/auth/qr/redeem";
const PROJECTS: &str = "/api/v1/projects";

#[test]
fn concurrent_initialization_persists_a_single_private_identity() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path();
    let barrier = std::sync::Barrier::new(4);
    std::thread::scope(|scope| {
        let loads: Vec<_> = (0..4)
            .map(|_| {
                scope.spawn(|| {
                    barrier.wait();
                    MobileTlsIdentity::load_or_create(data).unwrap()
                })
            })
            .collect();
        let saved = MobileTlsIdentity::load_or_create(data).unwrap();
        for load in loads {
            assert_eq!(
                load.join().unwrap().certificate_sha256(),
                saved.certificate_sha256()
            );
        }
    });
    assert_eq!(fs::read_dir(data).unwrap().count(), 1);
    let path = data.join(IDENTITY_FILE);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(MobileTlsIdentity::load_or_create(data).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    }
    fs::write(&path, b"damaged identity").unwrap();
    assert!(MobileTlsIdentity::load_or_create(data).is_err());
    assert_eq!(fs::read(path).unwrap(), b"damaged identity");
}

async fn post(client: &Client, origin: &str, path: &str, body: Value) -> Response {
    client
        .post(format!("{origin}{path}"))
        .header("x-rpi-web", "1")
        .json(&body)
        .send()
        .await
        .unwrap()
}

async fn projects(client: &Client, origin: &str, cookie: &str) -> StatusCode {
    client
        .get(format!("{origin}{PROJECTS}"))
        .header("cookie", cookie)
        .send()
        .await
        .unwrap()
        .status()
}

fn auth_cookie(response: &Response, secure: bool) -> &str {
    assert_eq!(response.status(), StatusCode::OK);
    let cookie = response.headers()["set-cookie"].to_str().unwrap();
    assert_eq!(
        cookie.split(';').any(|attr| attr.trim() == "Secure"),
        secure
    );
    cookie.split(';').next().unwrap()
}

fn trusted_client(der: &[u8]) -> reqwest::ClientBuilder {
    Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(3))
        .tls_built_in_root_certs(false)
        .add_root_certificate(reqwest::Certificate::from_der(der).unwrap())
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // The two listeners share one owner throughout the revocation scenario.
async fn tls_auth_is_isolated_and_both_entrances_revoke_together() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let owner = Arc::new(
        LocalWorkspace::with_session_dir(
            env!("CARGO_BIN_EXE_work-server-rpc-fixture").into(),
            data.clone(),
            Some(root.path().join("transcripts")),
        )
        .unwrap(),
    );
    let config = ServerConfig {
        bind: "127.0.0.1:0".parse().unwrap(),
        password: TEST_PASSWORD.into(),
        allowed_hosts: vec![],
        node_id: "mobile-tls-test-node".into(),
        assets: None,
        web_proxy: false,
        allow_sharing: false,
    };
    let mut main = HttpServer::start(owner.clone(), config.clone()).unwrap();
    let sharing = main.sharing_control();
    let identity = MobileTlsIdentity::load_or_create(&data).unwrap();
    let pin = identity.certificate_sha256().to_owned();
    let stored: Value =
        serde_json::from_slice(&fs::read(data.join(IDENTITY_FILE)).unwrap()).unwrap();
    let der: Vec<u8> = serde_json::from_value(stored["certificate_der"].clone()).unwrap();
    let mut mobile = HttpServer::start_mobile_tls(
        owner.clone(),
        ServerConfig {
            password: String::new(),
            allow_sharing: true,
            ..config
        },
        Some(Sha256::digest(TEST_PASSWORD).into()),
        sharing.clone(),
        identity,
    )
    .unwrap();
    let main_origin = format!("http://{}", main.address());
    let mobile_origin = format!("https://{}", mobile.address());
    let client = trusted_client(&der).tls_info(true).build().unwrap();
    let plaintext = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap();
    let login = json!({"username":"work", "password":TEST_PASSWORD});
    let first = post(&client, &mobile_origin, AUTH, login.clone()).await;
    assert_eq!(first.status(), StatusCode::FORBIDDEN);
    let peer_der = first
        .extensions()
        .get::<reqwest::tls::TlsInfo>()
        .unwrap()
        .peer_certificate()
        .unwrap();
    assert_eq!(pin, format!("{:x}", Sha256::digest(peer_der)));
    assert!(main.issue_qr_authorization().is_err());
    assert!(mobile.issue_qr_authorization().is_err());
    assert!(
        plaintext
            .get(format!("{mobile_origin}{AUTH}"))
            .send()
            .await
            .is_err()
    );
    assert!(
        plaintext
            .post(format!("http://{}{AUTH}", mobile.address()))
            .header("x-rpi-web", "1")
            .json(&login)
            .send()
            .await
            .is_err()
    );
    let tls12 = trusted_client(&der)
        .max_tls_version(reqwest::tls::Version::TLS_1_2)
        .build()
        .unwrap();
    assert!(
        tls12
            .get(format!("{mobile_origin}{AUTH}"))
            .send()
            .await
            .is_err()
    );

    sharing.set_enabled(true);
    // A TCP peer that never starts TLS must not block valid clients or drain.
    let stalled = TcpStream::connect(mobile.address()).await.unwrap();
    let main_login = post(&plaintext, &main_origin, AUTH, login.clone()).await;
    let main_cookie = auth_cookie(&main_login, false);
    let mobile_login = post(&client, &mobile_origin, AUTH, login.clone()).await;
    auth_cookie(&mobile_login, true);
    sharing.set_totp(Some(work_node_service::Totp::new([11; 20])));
    for (http, origin) in [(&plaintext, &main_origin), (&client, &mobile_origin)] {
        assert_eq!(
            post(http, origin, AUTH, login.clone()).await.status(),
            StatusCode::PRECONDITION_REQUIRED
        );
        let mut malformed = login.clone();
        malformed["verificationCode"] = json!("not-a-code");
        assert_eq!(
            post(http, origin, AUTH, malformed).await.status(),
            StatusCode::PRECONDITION_REQUIRED
        );
    }
    mobile.set_relay_issuer(Arc::new(|| Some(json!({"id": "test-credential"}))));
    let ticket = mobile.qr_authorization_issuer_with_relay(true)().unwrap();
    let redeem = json!({"ticket": ticket.ticket, "easyTier": true});
    assert_eq!(
        post(&plaintext, &main_origin, REDEEM, redeem.clone())
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let mobile_login = post(&client, &mobile_origin, REDEEM, redeem.clone()).await;
    let mobile_cookie = auth_cookie(&mobile_login, true).to_owned();
    assert_eq!(mobile_login.headers()["cache-control"], "no-store");
    assert_eq!(
        mobile_login.json::<Value>().await.unwrap()["easyTier"]["id"],
        "test-credential"
    );
    let mobile_cookie = mobile_cookie.as_str();
    assert_eq!(
        post(&client, &mobile_origin, REDEEM, redeem).await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        projects(&client, &mobile_origin, mobile_cookie).await,
        StatusCode::OK
    );
    assert_eq!(
        projects(&plaintext, &main_origin, main_cookie).await,
        StatusCode::OK
    );
    assert_eq!(
        projects(&plaintext, &main_origin, mobile_cookie).await,
        StatusCode::UNAUTHORIZED
    );
    let (main_name, _) = main_cookie.split_once('=').unwrap();
    let (mobile_name, mobile_token) = mobile_cookie.split_once('=').unwrap();
    assert_ne!(main_name, mobile_name);
    assert_eq!(
        projects(
            &plaintext,
            &main_origin,
            &format!("{main_name}={mobile_token}")
        )
        .await,
        StatusCode::UNAUTHORIZED
    );
    let logout = client
        .delete(format!("{mobile_origin}{AUTH}"))
        .header("x-rpi-web", "1")
        .send()
        .await
        .unwrap();
    assert!(auth_cookie(&logout, true).ends_with('='));

    let stale = mobile.issue_qr_authorization().unwrap();
    sharing.set_enabled(false);
    assert_eq!(
        projects(&plaintext, &main_origin, main_cookie).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        projects(&client, &mobile_origin, mobile_cookie).await,
        StatusCode::FORBIDDEN
    );
    sharing.set_enabled(true);
    assert_eq!(
        projects(&plaintext, &main_origin, main_cookie).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        projects(&client, &mobile_origin, mobile_cookie).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        post(
            &client,
            &mobile_origin,
            REDEEM,
            json!({"ticket": stale.ticket})
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED
    );

    let fresh = mobile.issue_qr_authorization().unwrap();
    let login = post(
        &client,
        &mobile_origin,
        REDEEM,
        json!({"ticket": fresh.ticket}),
    )
    .await;
    let mut roots = RootCertStore::empty();
    roots.add(CertificateDer::from(der)).unwrap();
    let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_protocol_versions(&[&rustls::version::TLS13])
    .unwrap()
    .with_root_certificates(roots)
    .with_no_client_auth();
    let stream = TcpStream::connect(mobile.address()).await.unwrap();
    let stream = TlsConnector::from(Arc::new(tls))
        .connect(mobile.address().ip().into(), stream)
        .await
        .unwrap();
    assert_eq!(
        stream.get_ref().1.protocol_version(),
        Some(rustls::ProtocolVersion::TLSv1_3)
    );
    let mut request = format!("wss://{}/api/v1/realtime", mobile.address())
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("cookie", auth_cookie(&login, true).parse().unwrap());
    request
        .headers_mut()
        .insert("sec-websocket-protocol", SUBPROTOCOL.parse().unwrap());
    let (mut ws, response) = client_async(request, stream).await.unwrap();
    assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);
    let message = timeout(Duration::from_secs(3), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let ServerFrame::Hello { hello, .. } =
        ServerFrame::decode_text(message.to_text().unwrap()).unwrap()
    else {
        panic!("expected realtime hello over TLS");
    };
    assert_eq!(hello.node_id, "mobile-tls-test-node");

    let project = owner
        .create_project("desktop QR", None, false)
        .await
        .unwrap();
    let session = legacy_fixture::seed_legacy(&data, &project.id, "desktop-qr");
    owner.open_session(&session).await.unwrap();
    let grant = mobile.issue_qr_authorization().unwrap();
    let wrong_pin =
        work_client::WorkClient::new_with_certificate_pin(&mobile_origin, &"0".repeat(64)).unwrap();
    assert!(wrong_pin.qr_authorization_node().await.is_err());
    assert!(
        wrong_pin
            .redeem_qr_authorization(&grant.ticket)
            .await
            .is_err()
    );
    assert!(work_client::WorkClient::new_with_certificate_pin(&main_origin, &pin).is_err());

    let desktop = work_client::WorkClient::new_with_certificate_pin(&mobile_origin, &pin).unwrap();
    assert_eq!(
        desktop.qr_authorization_node().await.unwrap().as_deref(),
        Some(grant.node_id.as_str())
    );
    assert!(
        desktop
            .redeem_qr_authorization(&grant.ticket)
            .await
            .unwrap()
            .authenticated
    );
    assert_eq!(desktop.projects().await.unwrap(), vec![project]);
    let mut events = timeout(Duration::from_secs(3), desktop.subscribe(&session, 0))
        .await
        .unwrap()
        .unwrap();
    let response = owner
        .command::<Value>(&session, json!({"type":"prompt","message":"desktop-qr"}))
        .await
        .unwrap();
    assert!(response.success);
    timeout(Duration::from_secs(5), async {
        while let Some(event) = events.next().await {
            if event.unwrap().event_type == "agent_settled" {
                return;
            }
        }
        panic!("expected a realtime settlement over the pinned desktop connection");
    })
    .await
    .unwrap();
    let other_device =
        work_client::WorkClient::new_with_certificate_pin(&mobile_origin, &pin).unwrap();
    assert!(
        other_device
            .redeem_qr_authorization(&grant.ticket)
            .await
            .is_err()
    );

    let digest = Sha256::digest(b"replacement-for-tls-test").into();
    main.password_verifier().unwrap().replace(digest);
    mobile.password_verifier().unwrap().replace(digest);
    sharing.revoke_access();
    assert!(sharing.enabled());
    assert!(desktop.projects().await.is_err());
    timeout(Duration::from_secs(3), async {
        while events.next().await.is_some() {}
    })
    .await
    .unwrap();
    timeout(Duration::from_secs(3), async {
        while let Some(Ok(message)) = ws.next().await {
            if matches!(message, Message::Close(_)) {
                break;
            }
        }
    })
    .await
    .unwrap();
    mobile.drain().await.unwrap();
    drop(stalled);
    main.drain().await.unwrap();
    owner.shutdown().await;
}
