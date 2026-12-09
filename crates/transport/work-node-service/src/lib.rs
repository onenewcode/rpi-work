//! Authenticated HTTP access to an existing desktop workspace. Never a second owner.
use std::{net::SocketAddr, path::PathBuf, sync::Arc};
use tokio::sync::{mpsc, oneshot, watch};
use tower_http::compression::CompressionLayer;
use work_node_runtime::workspace::LocalWorkspace;
mod executor;
mod local_ipc;
mod mobile_tls;
mod node_discovery;
mod realtime;
mod routes;
pub use mobile_tls::MobileTlsIdentity;
pub(crate) use work_http_runtime::access;
pub(crate) use work_http_runtime::security;
pub use work_http_runtime::security::PasswordVerifier;
pub use work_http_runtime::totp::Totp;
pub use work_http_runtime::{QrAuthorization, SharingControl, public_address, random_secret};

#[derive(Clone)]
pub struct ServerConfig {
    pub bind: SocketAddr,
    pub password: String,
    pub allowed_hosts: Vec<String>,
    pub node_id: String,
    pub assets: Option<PathBuf>,
    /// Declare a hosted Web entrance served by a same-origin reverse proxy.
    pub web_proxy: bool,
    /// Host policy supplied by the owner (saved preference or first-run default).
    pub allow_sharing: bool,
}
pub(crate) struct ServerState {
    pub workspace: Arc<LocalWorkspace>,
    pub access: Arc<access::AccessState>,
    pub assets: Option<PathBuf>,
    pub web_proxy: bool,
    pub requests: mpsc::Sender<executor::ExecutorRequest>,
    pub admission: access::Admission,
    pub realtime: Arc<realtime::RealtimeState>,
    discovery_name: DiscoveryName,
}
impl std::ops::Deref for ServerState {
    type Target = access::AccessState;
    fn deref(&self) -> &Self::Target {
        &self.access
    }
}
/// The display name exposed by a listener while the owner enables LAN discovery.
#[derive(Clone, Default)]
pub struct DiscoveryName(Arc<std::sync::RwLock<Option<String>>>);

impl DiscoveryName {
    pub fn set(&self, name: Option<&str>) {
        *self
            .0
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = name.map(str::to_owned);
    }

    fn get(&self) -> Option<String> {
        self.0.read().ok()?.clone()
    }
}

/// A desktop-lifetime executor. Listener shutdown leaves the executor alive;
/// only drop this guard AFTER workspace.shutdown().await has stopped children.
pub struct HttpServer {
    shutdown: watch::Sender<bool>,
    drained: watch::Receiver<bool>,
    finish: Option<oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
    address: Option<SocketAddr>,
    sharing: SharingControl,
    discovery_name: DiscoveryName,
    password_verifier: Option<PasswordVerifier>,
    pairing: Arc<access::Pairing>,
    realtime: Arc<realtime::RealtimeState>,
    admission: access::Admission,
}
impl HttpServer {
    /// # Errors
    /// Returns an error for invalid configuration, unavailable assets or bind failure.
    pub fn start(workspace: Arc<LocalWorkspace>, config: ServerConfig) -> Result<Self, String> {
        Self::start_inner(workspace, config, None, None, false, None, None)
    }
    /// A separately controlled browser entrance over the same workspace owner.
    /// Disabled Web access also blocks static assets and hosted-entry discovery.
    /// # Errors
    /// Returns an error when assets or listener configuration are unavailable.
    pub fn start_web(
        workspace: Arc<LocalWorkspace>,
        config: ServerConfig,
        digest: Option<[u8; 32]>,
    ) -> Result<Self, String> {
        if config.assets.is_none() && !config.web_proxy {
            return Err("Work Web 资源尚未准备好".into());
        }
        if config
            .assets
            .as_ref()
            .is_some_and(|root| !root.join("index.html").is_file())
        {
            return Err("Work Web 资源不完整，缺少 index.html".into());
        }
        Self::start_inner(workspace, config, None, digest, true, None, None)
    }
    /// Start public transport using a saved password verifier.
    ///
    /// # Errors
    /// Returns an error if the listener cannot bind or initialize.
    pub fn start_with_password_digest(
        workspace: Arc<LocalWorkspace>,
        config: ServerConfig,
        digest: [u8; 32],
    ) -> Result<Self, String> {
        Self::start_inner(workspace, config, None, Some(digest), false, None, None)
    }
    /// Start public collaboration with the owner's policy already installed.
    ///
    /// # Errors
    /// Returns an error if the listener cannot bind or initialize.
    pub fn start_collaboration(
        workspace: Arc<LocalWorkspace>,
        config: ServerConfig,
        digest: Option<[u8; 32]>,
        sharing: SharingControl,
    ) -> Result<Self, String> {
        Self::start_inner(workspace, config, None, digest, false, None, Some(sharing))
    }
    /// Private parent/client entrance to the SAME owner. Public sharing policy
    /// cannot disable this listener or grant its component privileges.
    /// Start private local control for the same workspace owner.
    ///
    /// # Errors
    /// Returns an error for a non-loopback bind or listener startup failure.
    pub fn start_control(
        workspace: Arc<LocalWorkspace>,
        config: ServerConfig,
        capability: String,
    ) -> Result<Self, String> {
        if !config.bind.ip().is_loopback() || config.assets.is_some() || config.web_proxy {
            return Err("Local control must bind loopback without Web assets".into());
        }
        Self::start_inner(
            workspace,
            config,
            Some((capability, None)),
            None,
            false,
            None,
            None,
        )
    }
    /// Start the desktop's private control listener on a supervisor-owned IPC endpoint.
    ///
    /// # Errors
    /// Returns an error if Web assets are configured or the IPC endpoint cannot bind.
    pub fn start_control_ipc(
        workspace: Arc<LocalWorkspace>,
        config: ServerConfig,
        capability: String,
        endpoint: PathBuf,
    ) -> Result<Self, String> {
        if config.assets.is_some() || config.web_proxy {
            return Err("Local control cannot serve Web assets".into());
        }
        Self::start_inner(
            workspace,
            config,
            Some((capability, Some(endpoint))),
            None,
            false,
            None,
            None,
        )
    }
    /// Start the App HTTPS entrance with its own credentials and pairing tickets.
    /// Pass the main HTTP server's sharing control to share enable and revoke decisions.
    ///
    /// # Errors
    /// Returns an error if the listener cannot bind or initialize.
    pub fn start_mobile_tls(
        workspace: Arc<LocalWorkspace>,
        config: ServerConfig,
        digest: Option<[u8; 32]>,
        sharing: SharingControl,
        identity: MobileTlsIdentity,
    ) -> Result<Self, String> {
        Self::start_inner(
            workspace,
            config,
            None,
            digest,
            false,
            Some(identity),
            Some(sharing),
        )
    }
    #[allow(clippy::too_many_lines)] // Listener setup retains one cleanup owner.
    fn start_inner(
        workspace: Arc<LocalWorkspace>,
        mut config: ServerConfig,
        control: Option<(String, Option<PathBuf>)>,
        password_digest: Option<[u8; 32]>,
        web_entrance: bool,
        mobile_identity: Option<MobileTlsIdentity>,
        sharing: Option<SharingControl>,
    ) -> Result<Self, String> {
        if config.password.is_empty() && password_digest.is_none() {
            return Err("HTTP password must not be empty".into());
        }
        if config.node_id.is_empty() {
            return Err("node identity must not be empty".into());
        }
        if let Some(root) = &config.assets {
            let root = root
                .canonicalize()
                .map_err(|_| "HTTP assets directory is unavailable")?;
            if !root.is_dir() {
                return Err("HTTP assets path is not a directory".into());
            }
            config.assets = Some(root);
        }
        let sharing = sharing
            .unwrap_or_else(|| SharingControl::new(control.is_some() || config.allow_sharing));
        let access = sharing.clone();
        let discovery_name = DiscoveryName::default();
        let listener_discovery_name = discovery_name.clone();
        let pairing = Arc::new(access::Pairing::new(config.node_id.clone()));
        let pairing_state = pairing.clone();
        let realtime = Arc::new(realtime::RealtimeState::new());
        let realtime_state = realtime.clone();
        let admission =
            access::Admission::new(64).map_err(|_| "invalid HTTP admission limit".to_string())?;
        let admission_state = admission.clone();
        let (shutdown, stopped) = watch::channel(false);
        let (drained_tx, drained) = watch::channel(false);
        let (finish, finished) = oneshot::channel();
        let (ready, prepared) = std::sync::mpsc::sync_channel(1);
        let thread=std::thread::Builder::new().name("desktop-workspace-http".into()).spawn(move || {
            let runtime=match tokio::runtime::Builder::new_current_thread().enable_all().build(){
                Ok(rt)=>rt,Err(e)=>{let _=ready.send(Err(e.to_string()));return;}
            };
            runtime.block_on(tokio::task::LocalSet::new().run_until(async move {
                let endpoint = control.as_ref().and_then(|(_, endpoint)| endpoint.as_deref());
                let (listener, address) = match bind_listener(endpoint, &mut config).await {
                    Ok(bound) => bound,
                    Err(error) => { let _ = ready.send(Err(error)); return; }
                };
                // Cookies scope to the host instead of the port. Use a distinct name
                // on mobile TLS, while pairing and discovery retain the owner node ID.
                let mobile_cookie_scope = mobile_identity.as_ref().map(|_| format!("mobile-tls:{}", config.node_id));
                let cookie_scope = mobile_cookie_scope.as_deref().unwrap_or(&config.node_id);
                let security=match control {
                    Some((capability, _))=>security::Security::new_control(&capability,config.allowed_hosts,&config.node_id,access.snapshot()),
                    None=>match password_digest {Some(digest)=>security::Security::from_password_digest(digest,config.allowed_hosts,cookie_scope),None=>security::Security::new(&config.password,config.allowed_hosts,cookie_scope)},
                };
                let security=match security{Ok(s)=>s,Err(e)=>{let _=ready.send(Err(e));return;}};
                let password_verifier = security.password_verifier();
                let (requests,mut pending)=mpsc::channel::<executor::ExecutorRequest>(128);
                let state=Arc::new(ServerState{workspace,access:Arc::new(access::AccessState{security,shutdown:stopped.clone(),node_id:config.node_id,sharing:access,pairing:pairing_state}),assets:config.assets,web_proxy:config.web_proxy,requests,admission:admission_state,realtime:realtime_state,discovery_name:listener_discovery_name});
                let worker_state=state.clone();
                let (listener_done,mut listener_closed)=watch::channel(false);
                tokio::task::spawn_local(async move {
                    let mut tasks=tokio::task::JoinSet::new();
                    loop {
                        tokio::select! {
                            biased;
                            _=listener_closed.changed()=>break,
                            Some(_)=tasks.join_next(), if !tasks.is_empty()=>{},
                            Some(request)=pending.recv()=>{
                                let state=worker_state.clone();
                                tasks.spawn_local(async move {executor::execute(state,request).await;});
                            }
                        }
                    }
                    pending.close();
                    while let Some(request)=pending.recv().await { executor::execute(worker_state.clone(),request).await; }
                    // Client cancellation may have dropped its reply receiver;
                    // do not shut down the workspace before the underlying RPC
                    // request has finished too.
                    while tasks.join_next().await.is_some() {}
                    let _=drained_tx.send(true);
                });
                let app=routes::router(state.access.clone())
                    .layer(CompressionLayer::new().br(true).gzip(true))
                    .layer(axum::middleware::from_fn_with_state(state.access.clone(),security::guard))
                    .layer(axum::middleware::from_fn_with_state((web_entrance,state.access.clone()),web_access))
                    .with_state(state);
                let serving = tokio::spawn(async move {
                    let mut stopped = stopped;
                    let shutdown_signal = async move {
                        if !*stopped.borrow() {
                            let _ = stopped.changed().await;
                        }
                    };
                    let _ = match (listener, mobile_identity) {
                        (BoundListener::Tcp(listener), Some(identity)) => {
                            let listener = mobile_tls::MobileTlsListener::new(listener, identity);
                            let app = app.layer(axum::middleware::from_fn(mobile_tls::secure_cookies));
                            axum::serve(listener, app).with_graceful_shutdown(shutdown_signal).await
                        }
                        (BoundListener::Tcp(listener), None) => {
                            axum::serve(listener, app).with_graceful_shutdown(shutdown_signal).await
                        }
                        (BoundListener::Ipc(listener), _) => {
                            axum::serve(listener, app).with_graceful_shutdown(shutdown_signal).await
                        }
                    };
                    let _ = listener_done.send(true);
                });
                let _=ready.send(Ok((address, password_verifier)));
                let _=finished.await;
                serving.abort();
            }));
        }).map_err(|e|e.to_string())?;
        match prepared
            .recv()
            .map_err(|_| "HTTP startup thread exited".to_string())?
        {
            Ok((address, password_verifier)) => Ok(Self {
                shutdown,
                drained,
                finish: Some(finish),
                thread: Some(thread),
                address,
                sharing,
                discovery_name,
                password_verifier,
                pairing,
                realtime,
                admission,
            }),
            Err(e) => {
                let _ = thread.join();
                Err(e)
            }
        }
    }
    /// Network address when the server was started with a TCP listener.
    #[must_use]
    pub fn tcp_address(&self) -> Option<SocketAddr> {
        self.address
    }

    /// # Panics
    /// Panics for a local IPC listener, which has no network address.
    #[must_use]
    pub fn address(&self) -> SocketAddr {
        self.tcp_address().expect("TCP listener address")
    }
    #[must_use]
    pub fn password_verifier(&self) -> Option<PasswordVerifier> {
        self.password_verifier.clone()
    }

    #[must_use]
    pub fn sharing_control(&self) -> SharingControl {
        self.sharing.clone()
    }

    #[must_use]
    pub fn discovery_name(&self) -> DiscoveryName {
        self.discovery_name.clone()
    }
    /// Explicit owner-requested delegation. No HTTP sharing control is exposed.
    /// # Errors
    /// Fails when sharing is disabled, shutdown has begun, or bounded capacity is exhausted.
    pub fn issue_qr_authorization(&self) -> Result<QrAuthorization, String> {
        if *self.shutdown.borrow() {
            return Err("HTTP server is shutting down".into());
        }
        self.pairing.issue(&self.sharing, self.sharing.snapshot())
    }
    /// Configure credential issuance on the dedicated App TLS entrance.
    pub fn set_relay_issuer(&self, issuer: work_http_runtime::pairing::RelayIssuer) {
        self.pairing.set_relay_issuer(issuer);
    }

    /// Owner-only issuer without transferring ownership of the server guard.
    /// Issuance still checks shutdown and the current sharing generation.
    #[must_use]
    pub fn qr_authorization_issuer(
        &self,
    ) -> Arc<dyn Fn() -> Result<QrAuthorization, String> + Send + Sync> {
        self.qr_authorization_issuer_with_relay(false)
    }

    #[must_use]
    pub fn qr_authorization_issuer_with_relay(
        &self,
        allow_relay: bool,
    ) -> Arc<dyn Fn() -> Result<QrAuthorization, String> + Send + Sync> {
        let pairing = self.pairing.clone();
        let sharing = self.sharing.clone();
        let shutdown = self.shutdown.subscribe();
        Arc::new(move || {
            if *shutdown.borrow() {
                return Err("HTTP server is shutting down".into());
            }
            pairing.issue_with_relay(&sharing, sharing.snapshot(), allow_relay)
        })
    }
    pub fn begin_shutdown(&self) {
        let _ = self.shutdown.send(true);
    }
    /// # Errors
    /// Returns an error if active owner operations or upgraded WS connections
    /// cannot drain within five seconds.
    pub async fn drain(&mut self) -> Result<(), String> {
        self.begin_shutdown();
        self.admission.begin_drain().await;
        self.realtime.begin_drain().await;
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while !*self.drained.borrow() {
                self.drained
                    .changed()
                    .await
                    .map_err(|_| "HTTP executor exited")?;
            }
            self.admission.wait_drained().await;
            self.realtime.wait_closed().await.map_err(str::to_owned)
        })
        .await
        .map_err(|_| "HTTP drain timeout".to_string())?
    }
}
enum BoundListener {
    Tcp(tokio::net::TcpListener),
    Ipc(local_ipc::Listener),
}

async fn bind_listener(
    endpoint: Option<&std::path::Path>,
    config: &mut ServerConfig,
) -> Result<(BoundListener, Option<SocketAddr>), String> {
    if let Some(endpoint) = endpoint {
        let listener = local_ipc::Listener::bind(endpoint)
            .map_err(|error| format!("本机 IPC 监听启动失败：{error}"))?;
        let authority = work_node_api::api::LOCAL_CONTROL_ORIGIN
            .trim_start_matches("http://")
            .trim_end_matches('/');
        config.allowed_hosts.push(authority.into());
        return Ok((BoundListener::Ipc(listener), None));
    }
    let listener = tokio::net::TcpListener::bind(config.bind)
        .await
        .map_err(|error| format!("桌面 HTTP 绑定失败（不会连接占用端口的其他节点）：{error}"))?;
    let address = listener.local_addr().map_err(|error| error.to_string())?;
    config.allowed_hosts.push(address.to_string());
    if config.bind.port() == 0 {
        for host in &mut config.allowed_hosts {
            if let Some(name) = host.strip_suffix(":0") {
                *host = format!("{name}:{}", address.port());
            }
        }
    }
    if address.ip().is_loopback() {
        config
            .allowed_hosts
            .push(format!("localhost:{}", address.port()));
    }
    Ok((BoundListener::Tcp(listener), Some(address)))
}

async fn web_access(
    axum::extract::State((web, state)): axum::extract::State<(bool, Arc<access::AccessState>)>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    // The separate listener makes this policy independent of client headers.
    if web && !state.sharing.enabled() {
        return (
            axum::http::StatusCode::FORBIDDEN,
            [(axum::http::header::CACHE_CONTROL, "no-store")],
            "Web 访问已关闭，请在节点桌面开启。",
        )
            .into_response();
    }
    next.run(request).await
}
impl Drop for HttpServer {
    fn drop(&mut self) {
        self.begin_shutdown();
        if let Some(finish) = self.finish.take() {
            let _ = finish.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
