//! Integration coverage for the native `WorkClient` WebSocket hub.
//!
//! These tests deliberately use the isolated RPC fixture.  They never start an
//! real Agent, model, or existing node. Session processes are dedicated stubs.
#[path = "../../../../tests/support/legacy_fixture.rs"]
mod legacy_fixture;

use futures_util::{SinkExt, StreamExt, future::join_all};
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc, time::Duration};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{Message, client::IntoClientRequest},
};
use work_client::WorkClient;
use work_core::api::realtime::{SUBPROTOCOL, ServerFrame};
use work_node_runtime::workspace::LocalWorkspace;
use work_node_service::{HttpServer, ServerConfig};

type Ws = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

struct Fixture {
    server: HttpServer,
    owner: Arc<LocalWorkspace>,
    root: tempfile::TempDir,
    cookie: String,
    sessions: [String; 2],
}

impl Fixture {
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let owner = Arc::new(
            LocalWorkspace::with_session_dir(
                PathBuf::from(env!("CARGO_BIN_EXE_work-server-rpc-fixture")),
                root.path().join("data"),
                Some(root.path().join("sessions")),
            )
            .unwrap(),
        );
        let server = HttpServer::start(
            owner.clone(),
            ServerConfig {
                bind: "127.0.0.1:0".parse().unwrap(),
                password: "isolated-client-hub".into(),
                allowed_hosts: vec![],
                node_id: "isolated-client-hub-node".into(),
                assets: None,
                web_proxy: false,
                allow_sharing: true,
            },
        )
        .unwrap();
        let project = owner
            .create_project("client hub fixture", None, false)
            .await
            .unwrap();
        let first =
            legacy_fixture::seed_legacy(&root.path().join("data"), &project.id, "client-hub-first");
        let second = legacy_fixture::seed_legacy(
            &root.path().join("data"),
            &project.id,
            "client-hub-second",
        );
        let login = reqwest::Client::new()
            .post(format!("http://{}/api/v1/auth", server.address()))
            .header("x-rpi-web", "1")
            .json(&json!({"password":"isolated-client-hub"}))
            .send()
            .await
            .unwrap();
        assert_eq!(login.status(), 200);
        let cookie = login
            .headers()
            .get("set-cookie")
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned();
        Self {
            server,
            owner,
            root,
            cookie,
            sessions: [first, second],
        }
    }

    fn request(&self) -> tokio_tungstenite::tungstenite::http::Request<()> {
        let mut request = format!("ws://{}/api/v1/realtime", self.server.address())
            .into_client_request()
            .unwrap();
        request
            .headers_mut()
            .insert("cookie", self.cookie.parse().unwrap());
        request
            .headers_mut()
            .insert("sec-websocket-protocol", SUBPROTOCOL.parse().unwrap());
        request
    }

    async fn connect(&self) -> Ws {
        let (mut ws, response) = connect_async(self.request()).await.unwrap();
        assert_eq!(response.status(), 101);
        assert_eq!(response.headers()["sec-websocket-protocol"], SUBPROTOCOL);
        loop {
            match ws.next().await.unwrap().unwrap() {
                Message::Text(text) => {
                    if matches!(
                        ServerFrame::decode_text(text.as_str()).unwrap(),
                        ServerFrame::Hello { .. }
                    ) {
                        return ws;
                    }
                }
                Message::Ping(bytes) => ws.send(Message::Pong(bytes)).await.unwrap(),
                Message::Pong(_) => {}
                other => panic!("unexpected handshake frame: {other:?}"),
            }
        }
    }

    async fn finish(mut self) {
        self.server.drain().await.unwrap();
        self.owner.shutdown().await;
        // Keep the temporary directory alive until the isolated owner has
        // stopped; the native fixture process uses it for its session files.
        drop(self.root);
    }
}

async fn close_socket(mut ws: Ws) {
    let _ = ws.close(None).await;
}

async fn client(fixture: &Fixture) -> WorkClient {
    let client = WorkClient::new(&format!("http://{}", fixture.server.address())).unwrap();
    client.login("isolated-client-hub").await.unwrap();
    client
}

#[tokio::test]
async fn supervised_local_client_uses_the_same_owner_over_private_http_and_ws() {
    let f = Fixture::new().await;
    let capability = "private-client-integration-0123456789";
    let mut private = HttpServer::start_control(
        f.owner.clone(),
        ServerConfig {
            bind: "127.0.0.1:0".parse().unwrap(),
            password: capability.into(),
            allowed_hosts: vec![],
            node_id: "isolated-client-hub-node".into(),
            assets: None,
            web_proxy: false,
            allow_sharing: true,
        },
        capability.into(),
    )
    .unwrap();
    let local =
        WorkClient::local_control(&format!("http://{}/", private.address()), capability).unwrap();
    assert!(local.is_local_control());
    assert!(local.auth().await.unwrap().authenticated);
    assert!(local.remembered_session(0).is_none());
    let request = |address| {
        reqwest::Client::new()
            .post(format!(
                "http://{address}/api/v1/local/plugins?workVersion=0.1.34"
            ))
            .header("x-rpi-web", "1")
            .body("invalid tar")
    };
    assert_eq!(
        request(private.address()).send().await.unwrap().status(),
        401
    );
    assert_eq!(
        request(f.server.address())
            .header("cookie", &f.cookie)
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    assert_eq!(
        request(private.address())
            .header("x-rpi-node-control", capability)
            .send()
            .await
            .unwrap()
            .status(),
        400
    );
    assert!(
        local
            .projects()
            .await
            .unwrap()
            .iter()
            .any(|p| p.name == "client hub fixture")
    );
    let response = local
        .command::<Value>(&f.sessions[0], json!({"type":"get_state"}))
        .await
        .unwrap();
    assert!(response.success);
    f.server.sharing_control().set_enabled(false);
    assert!(local.auth().await.unwrap().authenticated);
    assert!(
        local
            .command::<Value>(&f.sessions[0], json!({"type":"get_state"}))
            .await
            .unwrap()
            .success
    );
    let facade = work_client::WorkspaceClient::Remote(local.clone());
    assert!(facade.is_local());
    assert!(WorkClient::local_control("http://example.com/", capability).is_err());
    assert!(WorkClient::local_control("http://127.0.0.1/escape", capability).is_err());
    verify_private_session_with_history(&f, &local).await;
    private.drain().await.unwrap();
    drop((local, facade));
    f.finish().await;
}

#[tokio::test]
async fn supervised_local_client_uses_ipc_for_requests_and_realtime() {
    let f = Fixture::new().await;
    let capability = "private-ipc-integration-0123456789abcdef";
    #[cfg(unix)]
    let endpoint = f.root.path().join("work.sock");
    #[cfg(windows)]
    let endpoint = PathBuf::from(format!(
        r"\\.\pipe\workrpi-{}",
        work_node_service::random_secret().unwrap()
    ));
    let mut private = HttpServer::start_control_ipc(
        f.owner.clone(),
        ServerConfig {
            bind: "127.0.0.1:0".parse().unwrap(),
            password: capability.into(),
            allowed_hosts: vec![],
            node_id: "isolated-client-hub-node".into(),
            assets: None,
            web_proxy: false,
            allow_sharing: false,
        },
        capability.into(),
        endpoint.clone(),
    )
    .unwrap();
    assert!(private.tcp_address().is_none());
    let unauthorized =
        WorkClient::local_control_ipc(&endpoint, "incorrect-capability-0123456789abcdef").unwrap();
    assert!(
        matches!(unauthorized.projects().await, Err(work_client::ClientError::Api { status, .. }) if status.as_u16() == 401)
    );
    let local = WorkClient::local_control_ipc(&endpoint, capability).unwrap();
    assert!(local.is_local_control());
    assert!(local.auth().await.unwrap().authenticated);
    f.server.sharing_control().set_enabled(false);
    for projects in join_all((0..8).map(|_| local.projects())).await {
        assert!(
            projects
                .unwrap()
                .iter()
                .any(|p| p.name == "client hub fixture")
        );
    }
    assert!(
        local
            .command::<Value>(&f.sessions[0], json!({"type": "get_state"}))
            .await
            .unwrap()
            .success
    );
    verify_private_session_with_history(&f, &local).await;
    private.drain().await.unwrap();
    f.finish().await;
}

async fn verify_private_session_with_history(f: &Fixture, local: &WorkClient) {
    let id = &f.sessions[0];
    let mut history = f
        .owner
        .subscribe(id, f.owner.snapshot(id).await.unwrap().last_seq)
        .await
        .unwrap();
    for _ in 0..32 {
        assert!(
            f.owner
                .prompt(id, "build replay history")
                .await
                .unwrap()
                .success
        );
        // The prompt response acknowledges admission. Wait for the run to settle
        // before sending the next prompt so the fixture exercises replay alone.
        tokio::time::timeout(Duration::from_secs(5), async {
            while history.next().await.unwrap().unwrap().event_type != "agent_settled" {}
        })
        .await
        .expect("fixture prompt did not settle");
    }
    drop(history);
    let snapshot = f.owner.snapshot(id).await.unwrap();
    assert!(snapshot.last_seq > 64);
    let mut connection = local.connect_session(id.clone()).await.unwrap();
    // Leave the subscription unpolled as a busy desktop would. A subscription
    // starting at zero can overflow the 64-event buffer on covered history.
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(local.prompt(id, "after snapshot").await.unwrap().success);
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let event = connection.next().await.unwrap().unwrap();
            assert_eq!(
                connection.projection().connection,
                work_core::ConnectionState::Online
            );
            if event.wire.event_type == "agent_settled" {
                assert!(event.wire.seq.unwrap() > snapshot.last_seq);
                break;
            }
        }
    })
    .await
    .unwrap();
}

/// Fifteen independently authenticated sockets leave exactly the 16th node
/// slot.  Both subscriptions and both kinds of command must then share the
/// `WorkClient` hub; dropping one stream must not tear down the other.
#[tokio::test]
async fn cloned_clients_share_the_sixteenth_socket_and_subscription_lifetime() {
    let f = Fixture::new().await;
    let mut occupied = Vec::new();
    for _ in 0..15 {
        occupied.push(f.connect().await);
    }

    let client = client(&f).await;
    let clone = client.clone();
    let first = client.subscribe(&f.sessions[0], 0).await.unwrap();
    let mut second = clone.subscribe(&f.sessions[1], 0).await.unwrap();

    let query_client = client.clone();
    let mutation_client = client.clone();
    let (query, mutation) = tokio::join!(
        query_client.command::<Value>(&f.sessions[0], json!({"type":"get_state"})),
        mutation_client.command::<Value>(
            &f.sessions[1],
            json!({"type":"set_thinking_level","level":"medium"}),
        ),
    );
    assert!(query.unwrap().success);
    let mutation = mutation.unwrap();
    assert!(mutation.success);
    assert_eq!(mutation.data.unwrap()["request"]["level"], "medium");

    // Put a post-subscription event in the second stream after the first one
    // is dropped.  A shared hub must keep the second consumer alive.
    drop(first);
    f.owner
        .command::<Value>(
            &f.sessions[1],
            json!({"type":"prompt","message":"hub-drop-isolation"}),
        )
        .await
        .unwrap();
    let saw_settled = tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(event) = second.next().await {
            if event.unwrap().event_type == "agent_settled" {
                return true;
            }
        }
        false
    })
    .await
    .unwrap();
    assert!(
        saw_settled,
        "the surviving subscription must receive events"
    );

    drop(second);
    drop(clone);
    drop(client);
    for ws in occupied {
        close_socket(ws).await;
    }
    f.finish().await;
}

/// Logout increments the client's realtime epoch before the HTTP lease is
/// revoked.  A queued event from the old stream must therefore never escape
/// the fence, while a subsequent login can establish a fresh subscription.
#[tokio::test]
async fn logout_fences_cached_stream_and_relogin_can_subscribe() {
    let f = Fixture::new().await;
    let client = client(&f).await;
    let mut old = client.subscribe(&f.sessions[0], 0).await.unwrap();
    assert_eq!(old.next().await.unwrap().unwrap().event_type, "ready");

    f.owner
        .command::<Value>(
            &f.sessions[0],
            json!({"type":"prompt","message":"hub-logout-fence"}),
        )
        .await
        .unwrap();
    // Allow the native fixture's deterministic event batch to reach the
    // client's bounded queue before logout; the queued values are intentional.
    tokio::time::sleep(Duration::from_millis(50)).await;
    let state = client.logout().await.unwrap();
    assert!(!state.authenticated);

    let old_result = tokio::time::timeout(Duration::from_secs(3), old.next())
        .await
        .unwrap();
    assert!(
        matches!(old_result, None | Some(Err(_))),
        "logout must fence cached events, got {old_result:?}"
    );

    client.login("isolated-client-hub").await.unwrap();
    let mut fresh = client.subscribe(&f.sessions[0], 0).await.unwrap();
    assert_eq!(fresh.next().await.unwrap().unwrap().event_type, "ready");

    drop(fresh);
    drop(old);
    drop(client);
    f.finish().await;
}

/// Read-only queries use the hub's query path rather than the 32-operation
/// reservation pool.  A large concurrent read burst must not prevent a
/// mutation from reserving and executing on the same socket.
#[tokio::test]
async fn concurrent_get_state_queries_do_not_consume_mutation_reservations() {
    let f = Fixture::new().await;
    let client = client(&f).await;
    let reads = async {
        // Stay within the intentional 16-pending/32-queued admission bounds.
        // A client hub must reject excess work, not grow an unbounded queue.
        for _ in 0..8 {
            let batch = (0..8)
                .map(|_| client.command::<Value>(&f.sessions[0], json!({"type":"get_state"})));
            for result in join_all(batch).await {
                assert!(result.unwrap().success);
            }
        }
    };
    let mutation_client = client.clone();
    let mutation = tokio::spawn(async move {
        mutation_client
            .command::<Value>(
                "client-hub-first",
                json!({"type":"set_thinking_level","level":"high"}),
            )
            .await
    });
    let ((), mutation) = tokio::join!(reads, mutation);
    let mutation = mutation.unwrap().unwrap();
    assert!(mutation.success);
    assert_eq!(mutation.data.unwrap()["request"]["level"], "high");

    drop(client);
    f.finish().await;
}
