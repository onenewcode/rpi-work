//! Configuration for the HTTP entrance to the existing desktop owner.
use std::{
    io::Write,
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};
use work_node_runtime::workspace::LocalWorkspace;
type NodeConnection = Arc<LocalWorkspace>;
use rpi_node::{MdnsAdvertisement, MdnsDiscoveryProvider};
use rpi_node_core::NodeIdentity;
use work_node_service::{
    DiscoveryName, HttpServer, MobileTlsIdentity, PasswordVerifier, ServerConfig, SharingControl,
    Totp,
};
#[path = "local_http_address.rs"]
mod address;
#[path = "http_configuration.rs"]
mod configuration;
#[path = "sharing_preference.rs"]
mod preference;
use work_http_component::{Configuration, Configure};
pub use work_http_component::{WebAccess, WebPort, WebPublicUrl};

/// Extension startup overrides; never serialize or log the password.
#[derive(Default)]
pub struct LaunchOverrides {
    pub bind: Option<IpAddr>,
    pub port: Option<u16>,
    pub assets: Option<PathBuf>,
    pub password: Option<String>,
}

#[derive(Clone, Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "The snapshot exposes independent listener, sharing and relay status flags"
)]
pub struct Sharing {
    pub listening: bool,
    pub enabled: bool,
    pub status: String,
    pub warning: String,
    pub public_url: String,
    /// Advertised HTTPS origin of the dedicated App listener.
    pub app_url: String,
    pub address_hint: String,
    pub password: String,
    /// Actual bound HTTP origin (including the OS-selected port), not a QR suggestion.
    pub address: String,
    /// Persistent identity from the owner's data directory.
    pub node_id: String,
    /// Static assets or an explicitly configured same-origin Web proxy.
    pub web_hosted: bool,
    pub web: WebAccess,
    pub discovery_enabled: Option<bool>,
    /// A supported but unconfigured name is represented by an empty string.
    pub device_name: Option<String>,
    pub login_code_required: Option<bool>,
    pub relay_available: bool,
    pub web_port: Option<WebPort>,
    pub web_public_url: Option<WebPublicUrl>,
}
type QrIssuer = Arc<dyn Fn() -> Result<work_node_service::QrAuthorization, String> + Send + Sync>;
pub use work_http_component::MobileAuthorization;

struct MobileIssuer {
    issue: QrIssuer,
    issue_relay: Option<QrIssuer>,
    cert_sha256: String,
    tunnel: Option<Arc<crate::easytier::Tunnel>>,
}

struct PreparedSharing {
    servers: Vec<HttpServer>,
    info: Sharing,
    mobile_issuer: Result<MobileIssuer, String>,
    preference: PathBuf,
    configuration: Configuration,
}

struct OwnedSharing {
    info: Sharing,
    issuer: Option<QrIssuer>,
    mobile_issuer: Result<MobileIssuer, String>,
    control: Option<SharingControl>,
    web_control: Option<SharingControl>,
    password_verifiers: Vec<PasswordVerifier>,
    discovery: Option<MdnsState>,
    web_preference: PathBuf,
    web_port_file: PathBuf,
    discovery_preference: PathBuf,
    startup_web_port: Result<Option<u16>, String>,
    startup_web_public_url: String,
    preference: Option<PathBuf>,
    configuration_file: PathBuf,
    configuration: Configuration,
    restart_required: bool,
    pending_totp: Option<(Totp, Instant)>,
}
struct MdnsState {
    provider: Option<MdnsDiscoveryProvider>,
    advertisement: Option<MdnsAdvertisement>,
    identity: NodeIdentity,
    port: u16,
    name: DiscoveryName,
}

impl MdnsState {
    fn new(node_id: String, owner_epoch: String, server: &HttpServer) -> Self {
        Self {
            provider: None,
            advertisement: None,
            identity: NodeIdentity {
                node_id,
                owner_epoch,
            },
            port: server.address().port(),
            name: server.discovery_name(),
        }
    }

    fn publish_name(&self, info: &Sharing) {
        self.name.set(info.device_name.as_deref().filter(|name| {
            info.enabled && info.discovery_enabled == Some(true) && !name.is_empty()
        }));
    }

    fn set_enabled(&mut self, enabled: bool) -> Result<(), String> {
        if enabled {
            if self.provider.is_none() {
                self.provider = Some(
                    MdnsDiscoveryProvider::new()
                        .map_err(|error| format!("无法启动节点发现：{error}"))?,
                );
            }
            if self.advertisement.is_none() {
                let provider = self.provider.as_ref().expect("provider initialized");
                self.advertisement = Some(
                    provider
                        .publish_http(&self.identity, self.port)
                        .map_err(|error| format!("无法发布节点发现：{error}"))?,
                );
            }
        } else if let Some(advertisement) = self.advertisement.take() {
            advertisement
                .stop()
                .map_err(|error| format!("无法停止节点发现：{error}"))?;
        }
        Ok(())
    }
}

static SHARING: OnceLock<Mutex<OwnedSharing>> = OnceLock::new();
pub fn sharing() -> Sharing {
    SHARING
        .get()
        .and_then(|s| s.lock().ok())
        .map(|s| s.info.clone())
        .unwrap_or_default()
}
pub fn configuration() -> (Option<Configuration>, bool) {
    SHARING
        .get()
        .and_then(|s| s.lock().ok())
        .map_or((None, false), |s| {
            (Some(s.configuration.clone()), s.restart_required)
        })
}
pub fn configure(request: Configure) -> Result<(), String> {
    let mut state = SHARING
        .get()
        .ok_or("节点尚未准备好")?
        .lock()
        .map_err(|_| "共享状态不可用")?;
    let password_changed = request.new_password.is_some();
    let configuration_changed = request.configuration.is_some();
    let web_public_url_changed = request.web_public_url.is_some();
    let login_code_changed = request.login_code_required.is_some();
    let device_name_changed = request.device_name.is_some();
    if device_name_changed && state.info.device_name.is_none() {
        return Err("本机节点目前无法设置设备名称。".into());
    }
    if login_code_changed && state.control.is_none() {
        return Err("请先启动本机协同节点".into());
    }
    if web_public_url_changed
        && state
            .info
            .web_public_url
            .as_ref()
            .is_none_or(|status| status.overridden)
    {
        return Err("Web 公网地址由 RPI_WORK_WEB_PUBLIC_URL 指定或当前不可配置。".into());
    }
    let enrollment = if request.login_code_required == Some(true) {
        let totp = state
            .pending_totp
            .as_ref()
            .filter(|(_, expires)| Instant::now() < *expires)
            .map(|(totp, _)| totp)
            .ok_or("请重新生成验证器绑定二维码")?;
        let code = request
            .enrollment_code
            .as_deref()
            .ok_or("请输入验证器上的 6 位验证码")?;
        let step = totp.verify(code).ok_or("验证码无效或已过期，请重试")?;
        Some((totp.secret(), step))
    } else {
        None
    };
    let saved = configuration::save_with_totp(
        &state.configuration_file,
        request,
        enrollment.map(|pair| pair.0),
    )?;
    if device_name_changed {
        state.info.device_name = Some(saved.device_name.unwrap_or_default());
        if let Some(discovery) = &state.discovery {
            discovery.publish_name(&state.info);
        }
    }
    if web_public_url_changed {
        let configured = saved.web_public_url.unwrap_or_default();
        let restart_required = configured != state.startup_web_public_url;
        if let Some(status) = state.info.web_public_url.as_mut() {
            status.configured = configured;
            status.restart_required = restart_required;
        }
    }
    if let Some(digest) = saved.password_digest.filter(|_| password_changed) {
        for verifier in &state.password_verifiers {
            verifier.replace(digest);
        }
        // The regular and App TLS listeners share one access epoch. The Web
        // listener owns a separate epoch. Both also fence prior QR tickets.
        for control in state.control.iter().chain(&state.web_control) {
            control.revoke_access();
        }
        state.info.password.clear();
    }
    if login_code_changed && let Some(control) = &state.control {
        let totp = enrollment.map(|(secret, step)| {
            let mut totp = Totp::new(secret);
            totp.consume(step);
            totp
        });
        control.set_totp(totp);
        state.pending_totp = None;
        state.info.login_code_required = Some(saved.totp_secret.is_some());
    }
    if let Some(saved) = saved.configuration.filter(|_| configuration_changed) {
        state.restart_required |= saved != state.configuration;
        state.configuration = saved;
    }
    Ok(())
}
pub(crate) fn begin_two_factor_setup() -> Result<String, String> {
    let mut state = SHARING
        .get()
        .ok_or("节点尚未准备好")?
        .lock()
        .map_err(|_| "共享状态不可用")?;
    if state.control.is_none() || state.info.login_code_required != Some(false) {
        return Err("请先关闭现有两步验证，再绑定验证器".into());
    }
    let totp = Totp::generate()?;
    let uri = totp.provisioning_uri();
    state.pending_totp = Some((totp, Instant::now() + Duration::from_secs(300)));
    Ok(uri)
}

/// The owner-only action. Remote/Web clients cannot change this policy.
pub fn set_shared(enabled: bool) -> Result<Sharing, String> {
    let mut state = SHARING
        .get()
        .ok_or("桌面 HTTP 尚未准备好")?
        .lock()
        .map_err(|_| "共享状态不可用")?;
    let control = state
        .control
        .clone()
        .ok_or("桌面 HTTP 入口不可用，请检查监听配置")?;
    let path = state.preference.as_ref().ok_or("共享设置不可用")?;
    preference::save(path, enabled)?;
    control.set_enabled(enabled);
    state.info.enabled = control.enabled();
    update_discovery(&mut state);
    update_mobile_tunnel(&mut state.mobile_issuer, enabled);
    Ok(state.info.clone())
}
fn update_discovery(state: &mut OwnedSharing) {
    state.info.warning.clear();
    if let Some(discovery) = state.discovery.as_mut() {
        discovery.publish_name(&state.info);
        if let Err(error) =
            discovery.set_enabled(state.info.enabled && state.info.discovery_enabled == Some(true))
        {
            state.info.warning = format!("局域网节点发现不可用：{error}");
        }
    }
}
pub fn set_discovery_enabled(enabled: bool) -> Result<(), String> {
    let mut state = SHARING
        .get()
        .ok_or("节点尚未准备好")?
        .lock()
        .map_err(|_| "共享状态不可用")?;
    preference::save(&state.discovery_preference, enabled)?;
    state.info.discovery_enabled = Some(enabled);
    update_discovery(&mut state);
    Ok(())
}
pub fn set_web_port(port: Option<u16>) -> Result<(), String> {
    let mut state = SHARING
        .get()
        .ok_or("节点尚未准备好")?
        .lock()
        .map_err(|_| "Web 状态不可用")?;
    let status = state.info.web_port.as_ref().ok_or("Web 端口不可配置")?;
    if status.overridden {
        return Err("Web 端口由 RPI_WORK_WEB_LISTEN_PORT 指定。".into());
    }
    if port == Some(0) {
        return Err("请输入 1 到 65535 之间的端口。".into());
    }
    save_web_port(&state.web_port_file, port)?;
    let restart_required = state.startup_web_port.as_ref() != Ok(&port);
    if let Some(status) = state.info.web_port.as_mut() {
        status.configured = port;
        status.restart_required = restart_required;
    }
    Ok(())
}

pub fn set_web_enabled(enabled: bool) -> Result<Sharing, String> {
    let mut state = SHARING
        .get()
        .ok_or("节点尚未准备好")?
        .lock()
        .map_err(|_| "Web 状态不可用")?;
    let control = state
        .web_control
        .clone()
        .ok_or_else(|| format!("Web 入口不可用。{}", state.info.web.status))?;
    preference::save(&state.web_preference, enabled)?;
    control.set_enabled(enabled);
    state.info.web.enabled = control.enabled();
    Ok(state.info.clone())
}

/// Explicit desktop-owner delegation; never exported as an HTTP policy handle.
pub fn issue_qr_authorization() -> Result<work_node_service::QrAuthorization, String> {
    let state = SHARING
        .get()
        .ok_or("桌面 HTTP 尚未准备好")?
        .lock()
        .map_err(|_| "共享状态不可用")?;
    if !state.info.listening || !state.info.enabled {
        return Err("请先开启这台电脑的共享".into());
    }
    state.issuer.as_ref().ok_or("桌面授权入口不可用")?()
}

/// Issue a ticket for the configured App HTTPS origin from the in-process owner.
pub fn issue_mobile_authorization(address: &str) -> Result<MobileAuthorization, String> {
    issue_mobile_authorization_with_relay(address, false)
}

pub fn issue_mobile_authorization_with_relay(
    address: &str,
    allow_relay: bool,
) -> Result<MobileAuthorization, String> {
    let state = SHARING
        .get()
        .ok_or("App TLS 入口不可用：本机节点尚未准备好")?
        .lock()
        .map_err(|_| "共享状态不可用")?;
    state.mobile_issuer.as_ref().map_err(Clone::clone)?;
    if state.info.app_url.is_empty() {
        return Err(state.info.address_hint.clone());
    }
    if address::mobile_https_origin(address)?.0 != state.info.app_url {
        return Err("App 授权地址必须与本机配置的 App HTTPS 地址一致".into());
    }
    if !state.info.enabled {
        return Err("请先开启这台电脑的共享".into());
    }
    let issuer = state.mobile_issuer.as_ref().map_err(Clone::clone)?;
    let issue = if allow_relay {
        issuer
            .issue_relay
            .as_ref()
            .ok_or("本机未启用 EasyTier 异地连接")?
    } else {
        &issuer.issue
    };
    let grant = issue()?;
    Ok(MobileAuthorization {
        ticket: grant.ticket,
        expires_at: grant.expires_at,
        node_id: grant.node_id,
        cert_sha256: issuer.cert_sha256.clone(),
        allow_relay,
    })
}

pub(crate) fn relay_credentials(revoke: Option<&str>) -> Result<serde_json::Value, String> {
    let tunnel = SHARING
        .get()
        .and_then(|s| s.lock().ok())
        .and_then(|state| state.mobile_issuer.as_ref().ok()?.tunnel.clone())
        .ok_or("EasyTier 异地连接未启用")?;
    if let Some(id) = revoke {
        tunnel.request(&serde_json::json!({"op": "revoke", "id": id}))?;
    }
    tunnel.request(&serde_json::json!({"op": "list"}))
}

fn update_mobile_tunnel(issuer: &mut Result<MobileIssuer, String>, enabled: bool) {
    if let Ok(issuer) = issuer
        && let Some(tunnel) = issuer.tunnel.as_mut()
    {
        if enabled {
            if let Err(error) = tunnel.start() {
                eprintln!("{error}");
            }
        } else {
            tunnel.stop();
        }
    }
}

fn start_discovery(
    client: &NodeConnection,
    servers: &[HttpServer],
    info: &mut Sharing,
    preference: Result<bool, String>,
) -> Option<MdnsState> {
    let enabled = preference == Ok(true);
    info.discovery_enabled = Some(enabled);
    let discovery = servers.first().filter(|_| info.listening).map(|server| {
        let mut discovery = MdnsState::new(
            info.node_id.clone(),
            client.remote_operations().owner_epoch().to_owned(),
            server,
        );
        discovery.publish_name(info);
        if let Err(error) = discovery.set_enabled(info.enabled && enabled) {
            info.warning = format!("局域网节点发现不可用：{error}");
        }
        discovery
    });
    if let Err(error) = preference {
        info.warning = error;
    }
    discovery
}

#[expect(
    clippy::too_many_lines,
    reason = "Keep startup state and its failure fallback initialized together"
)]
pub(crate) fn start(
    client: &NodeConnection,
    data: &Path,
    options: &LaunchOverrides,
    collaboration: bool,
) -> Vec<HttpServer> {
    let web_port_file = data.join("web-port.json");
    let discovery_preference = data.join("discovery-sharing.json");
    let startup_web_port = read_web_port(&web_port_file);
    let mut web_port = WebPort {
        configured: startup_web_port.as_ref().copied().unwrap_or_default(),
        overridden: std::env::var_os("RPI_WORK_WEB_LISTEN_PORT").is_some(),
        ..WebPort::default()
    };
    let result = prepare(
        client,
        data,
        options,
        startup_web_port.clone(),
        collaboration,
    );
    match result {
        Ok(PreparedSharing {
            servers,
            mut info,
            mut mobile_issuer,
            preference,
            configuration,
        }) => {
            update_mobile_tunnel(&mut mobile_issuer, info.enabled);
            info.relay_available = mobile_issuer
                .as_ref()
                .is_ok_and(|issuer| issuer.tunnel.is_some());
            let control = sharing_control(servers.first(), info.listening);
            let web_control = sharing_control(servers.last(), info.web.listening);
            let discovery = if collaboration {
                start_saved_discovery(client, &servers, &mut info, &discovery_preference)
            } else {
                None
            };
            web_port.listening = servers
                .last()
                .filter(|_| info.web.listening)
                .map(|server| server.address().port());
            info.web_port = Some(web_port);
            let _ = SHARING.set(Mutex::new(OwnedSharing {
                issuer: servers
                    .first()
                    .filter(|_| info.listening)
                    .map(HttpServer::qr_authorization_issuer),
                mobile_issuer,
                startup_web_public_url: info
                    .web_public_url
                    .as_ref()
                    .map(|status| status.configured.clone())
                    .unwrap_or_default(),
                info,
                control,
                web_control,
                password_verifiers: servers
                    .iter()
                    .filter_map(HttpServer::password_verifier)
                    .collect(),
                discovery,
                web_preference: data.join("web-sharing.json"),
                web_port_file,
                discovery_preference,
                startup_web_port,
                preference: Some(preference),
                configuration_file: data.join("http-component.json"),
                configuration,
                restart_required: false,
                pending_totp: None,
            }));
            servers
        }
        Err(error) => {
            let mobile_error = format!("App TLS 入口不可用：{error}");
            let _ = SHARING.set(Mutex::new(OwnedSharing {
                info: Sharing {
                    status: error.clone(),
                    address_hint: mobile_error.clone(),
                    web: work_http_component::WebAccess {
                        status: error,
                        ..Default::default()
                    },
                    ..Sharing::default()
                },
                control: None,
                web_control: None,
                password_verifiers: Vec::new(),
                discovery: None,
                web_preference: data.join("web-sharing.json"),
                web_port_file,
                discovery_preference,
                startup_web_port,
                startup_web_public_url: String::new(),
                issuer: None,
                mobile_issuer: Err(mobile_error),
                preference: None,
                configuration_file: data.join("http-component.json"),
                configuration: load_sharing_configuration(data),
                restart_required: false,
                pending_totp: None,
            }));
            Vec::new()
        }
    }
}

fn sharing_control(server: Option<&HttpServer>, listening: bool) -> Option<SharingControl> {
    server
        .filter(|_| listening)
        .map(HttpServer::sharing_control)
}

fn start_saved_discovery(
    client: &NodeConnection,
    servers: &[HttpServer],
    info: &mut Sharing,
    path: &Path,
) -> Option<MdnsState> {
    let preference = match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(true),
        _ => preference::load(path),
    };
    start_discovery(client, servers, info, preference)
}

fn load_sharing_configuration(data: &Path) -> Configuration {
    configuration::load(&data.join("http-component.json"))
        .ok()
        .flatten()
        .and_then(|saved| saved.configuration)
        .unwrap_or_default()
}

pub(crate) fn node_identity(data: &Path) -> Result<String, String> {
    let identity = data.join("node-id");
    if identity.exists() {
        return std::fs::read_to_string(&identity)
            .map(|id| id.trim().to_owned())
            .map_err(|_| "cannot read node identity".into());
    }
    let id = work_node_service::random_secret()?;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&identity)
        .map_err(|_| "cannot create node identity")?;
    file.write_all(id.as_bytes())
        .and_then(|()| file.sync_all())
        .map_err(|_| "cannot save node identity")?;
    Ok(id)
}

#[allow(clippy::too_many_lines)] // Validate configuration before publishing a single owner listener.
fn prepare(
    client: &NodeConnection,
    data: &Path,
    options: &LaunchOverrides,
    saved_web_port: Result<Option<u16>, String>,
    collaboration: bool,
) -> Result<PreparedSharing, String> {
    let workspace = client;
    let saved = configuration::load(&data.join("http-component.json"))?;
    let saved_configuration = saved
        .as_ref()
        .and_then(|saved| saved.configuration.as_ref());
    let bind = options
        .bind
        .map(|v| v.to_string())
        .or_else(|| saved_configuration.map(|config| config.bind.clone()))
        .or_else(|| std::env::var("RPI_WORK_HTTP_BIND").ok())
        .unwrap_or_else(|| address::DEFAULT_BIND.to_string())
        .parse::<IpAddr>()
        .map_err(|_| "RPI_WORK_HTTP_BIND must be an IP address")?;
    let port = options
        .port
        .map(|v| v.to_string())
        .or_else(|| saved_configuration.map(|config| config.port.to_string()))
        .or_else(|| std::env::var("RPI_WORK_HTTP_PORT").ok())
        .unwrap_or_else(|| "13031".into())
        .parse::<u16>()
        .map_err(|_| "invalid RPI_WORK_HTTP_PORT")?;
    let password = match options
        .password
        .clone()
        .ok_or(std::env::VarError::NotPresent)
        .or_else(|_| std::env::var("RPI_WORK_HTTP_PASSWORD"))
        .or_else(|_| std::env::var("RPI_HTTP_PASSWORD"))
    {
        Ok(value) if value.is_empty() => return Err("HTTP password must not be empty".into()),
        Ok(value) => value,
        Err(_) => work_node_service::random_secret()?,
    };
    let mut allowed_hosts: Vec<String> = std::env::var("RPI_WORK_HTTP_ALLOWED_HOSTS")
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    let public_override = if collaboration {
        match saved_configuration {
            Some(config) => (!config.public_url.is_empty()).then(|| config.public_url.clone()),
            None => std::env::var("RPI_WORK_HTTP_PUBLIC_URL").ok(),
        }
    } else {
        None
    };
    let public_url = match public_override {
        Some(value) => {
            let (url, authority) = work_node_service::public_address(&value)?;
            if bind.is_loopback()
                && std::env::var("RPI_WORK_HTTP_ALLOWED_HOSTS")
                    .unwrap_or_default()
                    .is_empty()
            {
                return Err("局域网分享需显式配置监听地址，或为同源反向代理配置 RPI_WORK_HTTP_ALLOWED_HOSTS".into());
            }
            allowed_hosts.push(authority);
            url
        }
        None => String::new(),
    };
    let node_id = node_identity(data)?;
    let preference_file = data.join("sharing.json");
    let (enabled, preference_warning) = if collaboration {
        match preference::load(&preference_file) {
            Ok(enabled) => (enabled, String::new()),
            Err(warning) => (false, warning),
        }
    } else {
        (false, String::new())
    };
    let selected_assets = options
        .assets
        .clone()
        .or_else(|| std::env::var_os("RPI_WORK_HTTP_ASSETS").map(PathBuf::from));
    let (assets, asset_error) = if selected_assets.is_some() {
        (selected_assets, None)
    } else {
        match crate::web_assets::prepare(data) {
            Ok(assets) => (assets.or_else(bundled_web_assets), None),
            Err(error) => (None, Some(error)),
        }
    };
    let web_port = match std::env::var("RPI_WORK_HTTP_WEB_PORT") {
        Ok(value) if !value.trim().is_empty() => Some(
            value
                .parse::<u16>()
                .ok()
                .filter(|port| *port != 0)
                .ok_or("RPI_WORK_HTTP_WEB_PORT must be a nonzero port")?,
        ),
        _ => None,
    };
    let routed_ip = address::routed_lan_ipv4();
    let legacy_address = address::suggest_remote(
        (!public_url.is_empty()).then_some(public_url.as_str()),
        SocketAddr::new(bind, port),
        None,
        routed_ip,
    )?;
    if let Some(host) = &legacy_address.direct_host {
        allowed_hosts.push(host.clone());
    }
    if bind.is_unspecified() && bind.is_ipv4() {
        // Preserve the same-origin dev proxy and local diagnostics when the
        // default listener expands from loopback to LAN. No wildcard Hosts.
        allowed_hosts.push(format!("127.0.0.1:{port}"));
        allowed_hosts.push(format!("localhost:{port}"));
    }
    let web_hosted = assets.is_some() || web_port.is_some();
    let web_config = ServerConfig {
        bind: SocketAddr::new(bind, port),
        password: password.clone(),
        allowed_hosts,
        node_id: node_id.clone(),
        assets: assets.clone(),
        web_proxy: web_port.is_some(),
        allow_sharing: enabled,
    };
    let mut config = web_config.clone();
    config.assets = None;
    config.web_proxy = false;
    let password_digest = saved
        .as_ref()
        .and_then(|s| s.password_digest)
        .filter(|_| options.password.is_none());
    let totp_secret = saved.as_ref().and_then(|saved| saved.totp_secret);
    let login_code_required = totp_secret.is_some();
    let remote = collaboration.then(|| {
        let sharing = SharingControl::new(enabled);
        sharing.set_totp(totp_secret.map(Totp::new));
        HttpServer::start_collaboration(workspace.clone(), config.clone(), password_digest, sharing)
    });
    let legacy_address = if let Some(Ok(server)) = &remote
        && port == 0
    {
        address::suggest_remote(
            (!public_url.is_empty()).then_some(public_url.as_str()),
            SocketAddr::new(bind, server.address().port()),
            None,
            routed_ip,
        )?
    } else {
        legacy_address
    };
    let listening = matches!(&remote, Some(Ok(_)));
    let (status, bound_address) = match &remote {
        Some(Ok(server)) => (
            format!(
                "桌面 HTTP · {} · 与本机 RPC 共用会话和运行任务",
                server.address()
            ),
            format!("http://{}/", server.address()),
        ),
        Some(Err(error)) => (error.clone(), String::new()),
        None => (String::new(), String::new()),
    };
    let web_override = std::env::var("RPI_WORK_WEB_PUBLIC_URL").ok();
    let configured_web_url = web_override.as_deref().or_else(|| {
        saved
            .as_ref()
            .and_then(|saved| saved.web_public_url.as_deref())
    });
    // Bind Web first so the new default App port cannot displace an existing Web entrance.
    let web_result = match asset_error {
        Some(error) => Err(error),
        None => prepare_web(
            client,
            data,
            web_config,
            password_digest,
            web_port,
            saved_web_port,
            configured_web_url,
        ),
    };
    let mobile_result = remote.as_ref().map(|remote| {
        remote
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|main| prepare_mobile(client, data, config, password_digest, main, routed_ip))
    });
    let mut servers: Vec<_> = remote.and_then(Result::ok).into_iter().collect();
    let (app_url, address_hint, mobile_issuer) = match mobile_result {
        Some(Ok((server, url, issuer))) => {
            servers.push(server);
            let hint = if url.is_empty() {
                "未找到可用于 App TLS 的局域网地址，请配置 RPI_WORK_APP_TLS_PUBLIC_URL。"
            } else {
                "App 授权使用独立的 HTTPS 入口，请确认手机可以访问该地址。"
            };
            (url, hint.into(), Ok(issuer))
        }
        Some(Err(error)) => {
            let error = format!("App TLS 入口不可用：{error}");
            (String::new(), error.clone(), Err(error))
        }
        None => (String::new(), String::new(), Err("请先启用本机协同".into())),
    };
    let web = match web_result {
        Ok((server, web)) => {
            servers.push(server);
            web
        }
        Err(status) => WebAccess {
            status,
            ..WebAccess::default()
        },
    };
    Ok(PreparedSharing {
        servers,
        info: Sharing {
            listening,
            enabled: listening && enabled,
            login_code_required: listening.then_some(login_code_required),
            device_name: collaboration.then(|| {
                saved
                    .as_ref()
                    .and_then(|saved| saved.device_name.clone())
                    .unwrap_or_default()
            }),
            status,
            warning: preference_warning,
            public_url: if collaboration {
                legacy_address.url
            } else {
                String::new()
            },
            app_url,
            address_hint,
            password,
            address: bound_address,
            node_id,
            web_hosted,
            web,
            web_public_url: Some(WebPublicUrl {
                configured: configured_web_url.unwrap_or_default().to_owned(),
                overridden: web_override.is_some(),
                restart_required: false,
            }),
            ..Sharing::default()
        },
        mobile_issuer,
        preference: preference_file,
        configuration: Configuration {
            bind: bind.to_string(),
            port,
            public_url,
        },
    })
}

fn prepare_mobile(
    client: &NodeConnection,
    data: &Path,
    mut config: ServerConfig,
    digest: Option<[u8; 32]>,
    main: &HttpServer,
    routed_ip: Option<std::net::Ipv4Addr>,
) -> Result<(HttpServer, String, MobileIssuer), String> {
    let port = match std::env::var("RPI_WORK_APP_TLS_PORT") {
        Err(std::env::VarError::NotPresent) => 13033,
        value => value
            .ok()
            .and_then(|value| value.parse::<u16>().ok())
            .filter(|port| *port != 0)
            .ok_or("RPI_WORK_APP_TLS_PORT must be a nonzero port")?,
    };
    config.bind.set_port(port);
    let public_url = match std::env::var("RPI_WORK_APP_TLS_PUBLIC_URL") {
        Ok(value) => Some(value),
        Err(std::env::VarError::NotPresent) => None,
        Err(std::env::VarError::NotUnicode(_)) => {
            return Err("RPI_WORK_APP_TLS_PUBLIC_URL must be an HTTPS origin".into());
        }
    };
    let tunnel = if config.bind.ip().is_unspecified() || config.bind.ip().is_loopback() {
        match crate::easytier::Tunnel::configured(data, port) {
            Ok(tunnel) => tunnel,
            Err(error) => {
                eprintln!("{error}");
                None
            }
        }
    } else {
        None
    };
    let origin = address::suggest_mobile_tls(public_url.as_deref(), config.bind, routed_ip)?;
    let (url, allowed_hosts) = origin.map_or_else(
        || (String::new(), Vec::new()),
        |(url, authority)| (url, vec![authority]),
    );
    config.allowed_hosts = allowed_hosts;
    let identity = MobileTlsIdentity::load_or_create(data)?;
    let cert_sha256 = identity.certificate_sha256().to_owned();
    let server = HttpServer::start_mobile_tls(
        client.clone(),
        config,
        digest,
        main.sharing_control(),
        identity,
    )?;
    let tunnel = tunnel.map(Arc::new);
    if let Some(tunnel) = &tunnel {
        let tunnel = tunnel.clone();
        server.set_relay_issuer(Arc::new(move || {
            tunnel.request(&serde_json::json!({"op": "issue"})).ok()
        }));
    }
    let issuer = MobileIssuer {
        issue: server.qr_authorization_issuer(),
        issue_relay: tunnel
            .as_ref()
            .map(|_| server.qr_authorization_issuer_with_relay(true)),
        cert_sha256,
        tunnel,
    };
    Ok((server, url, issuer))
}

fn bundled_web_assets() -> Option<PathBuf> {
    let exe = std::env::var_os("RPI_WORK_DESKTOP_EXECUTABLE")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::current_exe().ok())?;
    let parent = exe.parent()?;
    [parent.join("web"), parent.join("../Resources/web")]
        .into_iter()
        .find(|path| path.join("index.html").is_file())
}

fn read_web_port(path: &Path) -> Result<Option<u16>, String> {
    match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Ok(metadata) if metadata.is_file() && metadata.len() <= 64 => {}
        _ => return Err("无法读取 Web 端口设置".into()),
    }
    let bytes = std::fs::read(path).map_err(|_| "无法读取 Web 端口设置")?;
    serde_json::from_slice::<Option<u16>>(&bytes)
        .ok()
        .filter(|port| *port != Some(0))
        .ok_or_else(|| "Web 端口设置无效，请重新保存。".into())
}

fn save_web_port(path: &Path, port: Option<u16>) -> Result<(), String> {
    let mut temporary = tempfile::NamedTempFile::new_in(path.parent().ok_or("Web 设置目录不可用")?)
        .map_err(|_| "无法保存 Web 端口")?;
    temporary
        .write_all(
            port.map_or_else(|| "null".into(), |port| port.to_string())
                .as_bytes(),
        )
        .and_then(|()| temporary.as_file().sync_all())
        .map_err(|_| "无法保存 Web 端口")?;
    temporary.persist(path).map_err(|_| "无法更新 Web 端口")?;
    Ok(())
}

fn prepare_web(
    client: &NodeConnection,
    data: &Path,
    mut config: ServerConfig,
    digest: Option<[u8; 32]>,
    proxy_port: Option<u16>,
    saved_port: Result<Option<u16>, String>,
    public_url: Option<&str>,
) -> Result<(HttpServer, work_http_component::WebAccess), String> {
    let port = match std::env::var("RPI_WORK_WEB_LISTEN_PORT") {
        Ok(port) => port
            .parse::<u16>()
            .map_err(|_| "RPI_WORK_WEB_LISTEN_PORT 无效")?,
        Err(std::env::VarError::NotUnicode(_)) => {
            return Err("RPI_WORK_WEB_LISTEN_PORT 无效".into());
        }
        Err(std::env::VarError::NotPresent) => match saved_port? {
            Some(port) => port,
            None if config.bind.port() == 0 => 0,
            None => config
                .bind
                .port()
                .checked_add(1)
                .ok_or("Web 端口超出范围，请配置 RPI_WORK_WEB_LISTEN_PORT")?,
        },
    };
    config.bind.set_port(port);
    // Each entrance has its own origin allowlist and authentication epoch.
    config.allowed_hosts = vec![format!("localhost:{port}"), format!("127.0.0.1:{port}")];
    let suggestion = address::suggest(
        public_url,
        config.bind,
        config.assets.is_some(),
        proxy_port,
        address::routed_lan_ipv4(),
    )?;
    if let Some(host) = &suggestion.direct_host {
        config.allowed_hosts.push(host.clone());
    }
    if let Some(url) = public_url {
        config
            .allowed_hosts
            .push(work_node_service::public_address(url)?.1);
    }
    let (enabled, warning) = match preference::load(&data.join("web-sharing.json")) {
        Ok(value) => (value, String::new()),
        Err(error) => (false, error),
    };
    config.allow_sharing = enabled;
    let bind = config.bind;
    let server = HttpServer::start_web(client.clone(), config, digest)?;
    let url = if proxy_port.is_some() || public_url.is_some() {
        suggestion.url
    } else if bind.ip().is_loopback() {
        format!("http://{}/", server.address())
    } else if port == 0 {
        address::suggest(
            None,
            server.address(),
            true,
            None,
            address::routed_lan_ipv4(),
        )?
        .url
    } else {
        suggestion.url
    };
    Ok((
        server,
        work_http_component::WebAccess {
            listening: true,
            enabled,
            url,
            status: warning,
        },
    ))
}

/// Clear published liveness only after the executor and workspace stopped.
pub(crate) fn mark_stopped() {
    if let Some(state) = SHARING.get() {
        if let Ok(mut state) = state.lock() {
            state.info.listening = false;
            state.info.enabled = false;
            state.info.web.enabled = false;
            state.info.web.listening = false;
            if let Some(port) = state.info.web_port.as_mut() {
                port.listening = None;
            }
            state.info.status = "HTTP and workspace stopped".into();
            state.control = None;
            state.web_control = None;
            state.issuer = None;
            state.info.app_url.clear();
            state.info.relay_available = false;
            update_mobile_tunnel(&mut state.mobile_issuer, false);
            state.info.address_hint = "App TLS 入口已停止".into();
            state.mobile_issuer = Err(state.info.address_hint.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_port_preferences_can_restore_the_default_and_repair_an_invalid_file() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("web-port.json");
        assert_eq!(read_web_port(&path).unwrap(), None);
        std::fs::write(&path, "0").unwrap();
        assert!(read_web_port(&path).is_err());
        save_web_port(&path, Some(23841)).unwrap();
        assert_eq!(read_web_port(&path).unwrap(), Some(23841));
        save_web_port(&path, None).unwrap();
        assert_eq!(read_web_port(&path).unwrap(), None);
    }

    #[test]
    fn node_identity_is_persisted_without_an_agent_or_global_environment() {
        let root = tempfile::tempdir().unwrap();
        let first = node_identity(root.path()).unwrap();
        assert_ne!(first, "");
        assert_eq!(node_identity(root.path()).unwrap(), first);
        assert_eq!(
            std::fs::read_to_string(root.path().join("node-id")).unwrap(),
            first
        );
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
    }

    #[test]
    fn stored_node_identity_is_reused_and_unreadable_identity_is_not_replaced() {
        let root = tempfile::tempdir().unwrap();
        let identity = root.path().join("node-id");
        std::fs::write(&identity, "existing-id\n").unwrap();
        assert_eq!(node_identity(root.path()).unwrap(), "existing-id");
        assert_eq!(std::fs::read_to_string(&identity).unwrap(), "existing-id\n");
        std::fs::remove_file(&identity).unwrap();
        std::fs::create_dir(&identity).unwrap();
        assert!(node_identity(root.path()).is_err());
        assert!(identity.is_dir());
    }
}
