//! Desktop bridge to the installed rpi-node extension's outbound operations.
use std::{collections::HashSet, process::Stdio, time::Duration};

use futures_util::{StreamExt, stream};
use rpi_node_core::{DiscoveryObservation, MAX_READY_BYTES, NodeTransportKind};
use serde_json::Value;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, Command},
    time::timeout,
};
use work_client::{NodeProbe, WorkClient};

use crate::{local_node, setup};

const START_TIMEOUT: Duration = Duration::from_secs(12);
const UPDATE_REQUIRED: &str = "请安装或更新支持远程连接的 rpi-node 扩展后重试。";

#[must_use]
pub fn installed() -> bool {
    local_node::installed_library().is_ok()
}

fn command(mode: &str) -> Result<Command, String> {
    let library = local_node::installed_library().map_err(|_| UPDATE_REQUIRED)?;
    let runtime = setup::runtime_executable()?;
    let mut process = local_node::extension_command(&runtime, &library)?;
    process
        .arg(mode)
        .env("RPI_DISABLE_UPDATE_CHECK", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut process = Command::from(process);
    #[cfg(windows)]
    process.creation_flags(0x0800_0000);
    process.kill_on_drop(true);
    Ok(process)
}

/// Owns the extension process, TCP listener and private stdin control pipe.
pub struct Connection {
    _process: Child,
}

/// Create an HTTP(S)/WebSocket client whose TCP connections all go through rpi-node.
///
/// # Errors
/// The extension may be unavailable, incompatible, or fail to start.
pub async fn connect(origin: &str, pin: Option<&str>) -> Result<(WorkClient, Connection), String> {
    let endpoint = url::Url::parse(origin).map_err(|_| "节点地址无效。")?;
    let (host, port) = endpoint
        .host_str()
        .zip(endpoint.port_or_known_default())
        .filter(|_| {
            matches!(endpoint.scheme(), "http" | "https")
                && endpoint.username().is_empty()
                && endpoint.password().is_none()
                && endpoint.path() == "/"
                && endpoint.query().is_none()
                && endpoint.fragment().is_none()
        })
        .ok_or("节点地址无效。")?;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let token = work_http_runtime::random_secret()?;
    let mut process = command("--node=connect")?
        .env("RPI_NODE_CONNECT_HOST", host)
        .env("RPI_NODE_CONNECT_PORT", port.to_string())
        .spawn()
        .map_err(|_| UPDATE_REQUIRED)?;
    let pipe = process.stdin.as_mut().ok_or(UPDATE_REQUIRED)?;
    timeout(
        START_TIMEOUT,
        pipe.write_all(format!("{token}\n").as_bytes()),
    )
    .await
    .map_err(|_| UPDATE_REQUIRED)?
    .map_err(|_| UPDATE_REQUIRED)?;
    let frame = receive(&mut process, "node_connect", MAX_READY_BYTES).await?;
    let port = frame["port"]
        .as_u64()
        .and_then(|port| u16::try_from(port).ok())
        .filter(|port| *port != 0)
        .ok_or(UPDATE_REQUIRED)?;
    let client = WorkClient::via_node_extension(origin, pin, port, token)
        .map_err(|_| "节点地址或授权证书指纹无效。")?;
    Ok((client, Connection { _process: process }))
}

pub struct DiscoveredNode {
    pub endpoint: String,
    pub probe: NodeProbe,
}

/// Browse through the extension and validate Work nodes with fresh clients.
///
/// # Errors
/// Discovery can fail when the extension is unavailable or cannot browse.
pub async fn discover() -> Result<Vec<DiscoveredNode>, String> {
    let mut process = command("--node=browse")?
        .spawn()
        .map_err(|_| UPDATE_REQUIRED)?;
    let frame = receive(&mut process, "node_browse", 4 * MAX_READY_BYTES).await?;
    let observations: Vec<DiscoveryObservation> =
        serde_json::from_value(frame["observations"].clone()).map_err(|_| UPDATE_REQUIRED)?;
    if observations.len() > rpi_node_core::MAX_DISCOVERY_OBSERVATIONS {
        return Err(UPDATE_REQUIRED.into());
    }
    let mut valid = stream::iter(observations.into_iter().map(probe)).buffer_unordered(8);
    let mut nodes = Vec::new();
    let mut seen = HashSet::new();
    while let Some(node) = valid.next().await {
        if let Some(node) = node
            && seen.insert(node.probe.node_id().to_owned())
        {
            nodes.push(node);
        }
    }
    nodes.sort_by(|a, b| a.endpoint.cmp(&b.endpoint));
    Ok(nodes)
}

async fn probe(observation: DiscoveryObservation) -> Option<DiscoveredNode> {
    observation.validate().ok()?;
    let binding = observation.transport.as_ref()?;
    if binding.kind != NodeTransportKind::Http {
        return None;
    }
    let origin = binding.origin.as_deref()?;
    let (client, _connection) = connect(origin, None).await.ok()?;
    let probe = client.probe().await.ok()?;
    if observation
        .identity
        .is_some_and(|id| id.node_id != probe.node_id())
    {
        return None;
    }
    Some(DiscoveredNode {
        endpoint: probe.endpoint.clone(),
        probe,
    })
}

async fn receive(process: &mut Child, kind: &str, limit: usize) -> Result<Value, String> {
    let stdout = process.stdout.take().ok_or(UPDATE_REQUIRED)?;
    timeout(START_TIMEOUT, async {
        let mut stdout = BufReader::new(stdout).take(limit as u64);
        let mut line = Vec::new();
        loop {
            line.clear();
            stdout
                .read_until(b'\n', &mut line)
                .await
                .map_err(|_| UPDATE_REQUIRED)?;
            if !line.ends_with(b"\n") {
                return Err(UPDATE_REQUIRED.into());
            }
            if let Ok(frame) = serde_json::from_slice::<Value>(&line)
                && frame["type"] == kind
                && frame["protocol"] == rpi_node_core::PROTOCOL
                && frame["version"] == rpi_node_core::VERSION
            {
                return Ok(frame);
            }
        }
    })
    .await
    .map_err(|_| UPDATE_REQUIRED)?
}
