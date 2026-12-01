use serde_json::Value;
use work_client::{AcpClient, RpiRpcClient};

// Compile a console-subsystem fixture so Windows can report whether the child
// got a console even with stdio redirected to the protocol pipes.
const FIXTURE: &str = r#"
use std::io::{self, BufRead, Write};

#[cfg(windows)]
fn has_console() -> bool {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetConsoleWindow() -> *mut std::ffi::c_void;
    }
    // SAFETY: GetConsoleWindow takes no arguments and returns this process's window.
    !unsafe { GetConsoleWindow() }.is_null()
}

#[cfg(not(windows))]
fn has_console() -> bool { false }

fn main() {
    let rpc = std::env::args().any(|arg| arg == "rpc");
    let console = has_console();
    if rpc {
        println!("{{\"type\":\"ready\",\"protocol\":\"rpi\",\"supportedCommands\":[\"get_state\"]}}");
        io::stdout().flush().unwrap();
    }
    for line in io::stdin().lock().lines() {
        let line = line.unwrap();
        let (_, tail) = line.split_once("\"id\":").unwrap();
        let id: u64 = tail.split([',', '}']).next().unwrap().parse().unwrap();
        if rpc {
            println!("{{\"type\":\"response\",\"id\":{id},\"success\":true,\"data\":{{\"console\":{console}}}}}");
        } else {
            println!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{{\"protocolVersion\":1,\"console\":{console}}}}}");
        }
        io::stdout().flush().unwrap();
    }
}
"#;

#[tokio::test]
async fn agent_protocols_use_pipes_without_a_windows_console() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("agent.rs");
    let executable = directory
        .path()
        .join(format!("agent fixture{}", std::env::consts::EXE_SUFFIX));
    std::fs::write(&source, FIXTURE).unwrap();
    let output = std::process::Command::new("rustc")
        .arg("--edition=2024")
        .arg(&source)
        .arg("-o")
        .arg(&executable)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let rpc = RpiRpcClient::spawn(&executable, directory.path())
        .await
        .unwrap();
    let rpc_response = rpc.request("get_state", Value::Null).await;
    rpc.stop().await.unwrap();
    assert_eq!(rpc_response.unwrap()["console"], false, "rpi RPC");

    let acp = AcpClient::spawn(&executable, &[], directory.path())
        .await
        .unwrap();
    let acp_response = acp.request("session/list", Value::Null).await;
    acp.stop().await.unwrap();
    assert_eq!(acp_response.unwrap()["console"], false, "ACP agent");
}
