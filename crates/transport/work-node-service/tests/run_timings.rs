#![cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]

#[path = "../../../../tests/support/legacy_fixture.rs"]
mod legacy_fixture;

use reqwest::StatusCode;
use serde_json::{Value, json};
use std::sync::Arc;
use work_client::{ClientError, LocalWorkspace, RunTiming, WorkClient, WorkspaceClient};
use work_node_api::api::{NodeApi, RunTimingsQuery};
use work_node_service::{HttpServer, ServerConfig};

#[tokio::test]
async fn run_timings_reads_native_records_locally_and_over_authenticated_http() {
    tokio::task::LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let transcripts = root.path().join("transcripts");
        std::fs::create_dir(&transcripts).unwrap();
        let local = Arc::new(LocalWorkspace::with_session_dir(
            root.path().join("must-not-start"), data.clone(), Some(transcripts.clone()),
        ).unwrap());
        let owner = local.node_owner();
        let project = owner.create_project("timings fixture", None, false).await.unwrap();
        let id = legacy_fixture::seed_legacy(&data, &project.id, "01234567-89ab-4cde-8012-3456789abcde");
        let transcript = transcripts.join(format!("{id}.jsonl"));
        let mut records = vec![
            json!({"kind":"header","version":4,"id":id}),
            json!({"kind":"record","type":"operation_started","id":"run","timestamp":1234,"lane":"main","intent":{"kind":"run"}}),
            json!({"kind":"entry","type":"message","id":"earlier","lane":"main","message":{"role":"assistant","content":"working"}}),
        ];
        // The final entry falls after the first native scan's record budget.
        records.extend(std::iter::repeat_n(json!({"kind":"record","type":"ignored"}), 4096));
        records.extend([
            json!({"kind":"entry","type":"message","id":"final","lane":"main","message":{"role":"assistant","content":"done","timestamp":3300}}),
            json!({"kind":"record","type":"operation_finished","id":"finish","runId":"run","timestamp":4567,"lane":"main","outcome":"completed"}),
        ]);
        let mut original = String::new();
        for row in &records {
            use std::fmt::Write as _;
            writeln!(original, "{row}").unwrap();
        }
        std::fs::write(&transcript, &original).unwrap();
        let registry = data.join("rpc/projects").join(&project.id).join("sessions.json");
        let registry_before = std::fs::read(&registry).unwrap();

        let entry_ids = vec!["earlier".into(), "final".into()];
        let query = RunTimingsQuery { entry_ids: entry_ids.clone(), cursor: None };
        let first = NodeApi::run_timings_page(local.as_ref(), &id, query.clone()).await.unwrap();
        assert!(!first.complete && first.timings.is_empty());
        assert!(first.cursor.is_some());
        let embedded = WorkspaceClient::Local(local);
        let expected = vec![RunTiming { final_entry_id: "final".into(), elapsed_ms: 3333 }];
        assert_eq!(embedded.run_timings(&id, &entry_ids).await.unwrap(), expected);

        let mut server = HttpServer::start(owner.clone(), ServerConfig {
            bind: "127.0.0.1:0".parse().unwrap(), password: "timings-fixture".into(),
            allowed_hosts: vec![], node_id: "timings-isolated".into(), assets: None,
            web_proxy: false, allow_sharing: true,
        }).unwrap();
        let base = format!("http://{}/", server.address());
        let http = WorkClient::new(&base).unwrap();
        let remote = WorkspaceClient::from(http.clone());
        assert!(matches!(remote.run_timings(&id, &entry_ids).await, Err(ClientError::Api { status: StatusCode::UNAUTHORIZED, .. })));
        http.login("timings-fixture").await.unwrap();
        assert_eq!(remote.run_timings(&id, &entry_ids).await.unwrap(), expected);
        assert_eq!(NodeApi::run_timings_page(&remote, &id, query).await.unwrap().timings, expected);

        let raw = reqwest::Client::builder().cookie_store(true).build().unwrap();
        raw.post(format!("{base}api/v1/auth")).header("x-rpi-web", "1")
            .json(&json!({"password":"timings-fixture"})).send().await.unwrap().error_for_status().unwrap();
        let endpoint = format!("{base}api/v1/sessions/{id}/run-timings/query");
        let post = |query: Value| raw.post(&endpoint).header("x-rpi-web", "1").json(&query);
        for invalid in [
            json!({"entryIds":["same", "same"]}),
            json!({"entryIds":["é".repeat(129)]}),
            json!({"entryIds":[""]}),
            json!({"entryIds": (0..401).map(|id| id.to_string()).collect::<Vec<_>>()}),
            json!({"cursor":"x".repeat(129)}),
            json!({"extra":true}),
        ] {
            assert_eq!(post(invalid).send().await.unwrap().status(), StatusCode::BAD_REQUEST);
        }
        let response = post(json!({"entryIds":["final"], "cursor":"stale"})).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let response = post(json!({"entryIds":["final"]})).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[reqwest::header::CACHE_CONTROL], "no-store");
        assert_eq!(response.json::<Value>().await.unwrap()["timings"], json!(expected));
        assert_eq!(std::fs::read_to_string(transcript).unwrap(), original);
        assert_eq!(std::fs::read(registry).unwrap(), registry_before);
        server.drain().await.unwrap();
        owner.shutdown().await;
    }).await;
}
