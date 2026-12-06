#![cfg(not(target_arch = "wasm32"))]

use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    thread::{self, JoinHandle},
    time::Duration,
};
use work_client::{ClientError, RunTiming, WorkspaceClient};

fn legacy_http(responses: Vec<(u16, Value)>) -> (WorkspaceClient, JoinHandle<Vec<Value>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        responses.into_iter().map(|(status, body)| {
            let (mut socket, _) = listener.accept().unwrap();
            socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut reader = BufReader::new(&socket);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert_eq!(line, "POST /api/v1/sessions/fixture/run-timings/query HTTP/1.1\r\n");
            let mut length = None;
            loop {
                line.clear();
                assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = Some(value.trim().parse().unwrap());
                }
            }
            let mut bytes = vec![0; length.unwrap()];
            reader.read_exact(&mut bytes).unwrap();
            let body = body.to_string();
            write!(socket, "HTTP/1.1 {status} Fixture\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            serde_json::from_slice(&bytes).unwrap()
        }).collect()
    });
    (
        WorkspaceClient::new(&format!("http://{address}/")).unwrap(),
        server,
    )
}

#[tokio::test]
async fn legacy_http_uses_post_and_continues_with_the_native_cursor() {
    let first = json!({"runId":"a", "lane":"main", "finalEntryId":"first", "elapsedMs":0});
    let final_entry = json!({"runId":"b", "lane":"main", "finalEntryId":"final", "elapsedMs":1600});
    let (client, server) = legacy_http(vec![
        (
            200,
            json!({"timings":[first],"complete":false,"cursor":"generation","scannedBytes":10,"totalBytes":20}),
        ),
        (
            200,
            json!({"timings":[first, final_entry],"complete":true,"cursor":"generation","scannedBytes":20,"totalBytes":20}),
        ),
    ]);
    assert_eq!(
        client
            .run_timings("fixture", &["first".into(), "final".into()])
            .await
            .unwrap(),
        [
            RunTiming {
                final_entry_id: "first".into(),
                elapsed_ms: 0
            },
            RunTiming {
                final_entry_id: "final".into(),
                elapsed_ms: 1600
            },
        ]
    );
    assert_eq!(
        server.join().unwrap(),
        [
            json!({"entryIds":["first", "final"]}),
            json!({"entryIds":["first", "final"], "cursor":"generation"}),
        ]
    );
}

#[tokio::test]
async fn legacy_http_stops_after_four_pages_and_maps_compatibility_errors() {
    let final_timing = RunTiming {
        final_entry_id: "final".into(),
        elapsed_ms: 9,
    };
    let (client, server) = legacy_http((1..=4).map(|scanned| (200, json!({
        "timings": if scanned == 4 { std::slice::from_ref(&final_timing) } else { &[] },
        "complete":false, "cursor":"generation", "scannedBytes":scanned,"totalBytes":10,
    }))).collect());
    let entry_ids = ["final".into(), "missing".into()];
    assert_eq!(
        client.run_timings("fixture", &entry_ids).await.unwrap(),
        [final_timing]
    );
    assert_eq!(server.join().unwrap().len(), 4);

    for (status, message) in [
        (404, "unknown API endpoint"),
        (501, "unsupported"),
        (409, "cursor changed"),
        (404, "unknown session"),
    ] {
        let (client, server) = legacy_http(vec![(status, json!({"error":message}))]);
        let error = client.run_timings("fixture", &entry_ids).await.unwrap_err();
        if matches!(message, "unknown API endpoint" | "unsupported") {
            assert!(matches!(error, ClientError::Unsupported { .. }));
        } else {
            assert!(matches!(error, ClientError::Api { status: actual, .. } if actual == status));
        }
        server.join().unwrap();
    }
}
