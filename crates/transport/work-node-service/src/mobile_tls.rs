use axum::{
    extract::Request,
    http::{HeaderValue, header},
    middleware::Next,
    response::Response,
    serve::Listener,
};
use rustls::{
    ServerConfig,
    pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    net::SocketAddr,
    path::Path,
    sync::Arc,
    time::Duration,
};
use tokio::{
    net::{TcpListener, TcpStream},
    task::JoinSet,
    time::timeout,
};
use tokio_rustls::{TlsAcceptor, server::TlsStream};

#[cfg(windows)]
mod windows;

const IDENTITY_FILE: &str = "mobile-tls-identity.json";
const MAX_IDENTITY_BYTES: u64 = 16 * 1024;
const MAX_HANDSHAKES: usize = 32;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

/// The persistent, self-signed certificate for the owner's direct App entrance.
pub struct MobileTlsIdentity {
    config: Arc<ServerConfig>,
    certificate_sha256: String,
}

#[derive(Deserialize, Serialize)]
struct StoredIdentity {
    certificate_der: Vec<u8>,
    private_key_pkcs8_der: Vec<u8>,
}

impl MobileTlsIdentity {
    /// Loads the existing identity or publishes a new certificate and key atomically.
    ///
    /// # Errors
    /// Returns an error if the owner data directory or identity is inaccessible,
    /// the identity lacks private permissions, or its certificate or key is invalid.
    pub fn load_or_create(data: &Path) -> Result<Self, String> {
        fs::create_dir_all(data).map_err(|error| storage_error(&error))?;
        let data = data.canonicalize().map_err(|error| storage_error(&error))?;
        let path = data.join(IDENTITY_FILE);
        if let Some(identity) = read_identity(&path)? {
            return Self::from_stored(identity);
        }

        let rcgen::CertifiedKey { cert, key_pair } = rcgen::generate_simple_self_signed(vec![
            "localhost".into(),
            "127.0.0.1".into(),
            "::1".into(),
        ])
        .map_err(|error| format!("Could not generate mobile TLS identity: {error}"))?;
        let stored = StoredIdentity {
            certificate_der: cert.der().to_vec(),
            private_key_pkcs8_der: key_pair.serialize_der(),
        };
        let mut temporary = private_tempfile(&data).map_err(|error| storage_error(&error))?;
        serde_json::to_writer(&mut temporary, &stored)
            .map_err(|error| format!("Could not write mobile TLS identity: {error}"))?;
        temporary.flush().map_err(|error| storage_error(&error))?;
        temporary
            .as_file()
            .sync_all()
            .map_err(|error| storage_error(&error))?;
        let identity = Self::from_stored(stored)?;
        match temporary.persist_noclobber(&path) {
            Ok(_) => {
                #[cfg(unix)]
                File::open(data)
                    .and_then(|dir| dir.sync_all())
                    .map_err(|error| storage_error(&error))?;
                Ok(identity)
            }
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
                // Another caller published a complete identity while we generated ours.
                let stored = read_identity(&path)?.ok_or("Mobile TLS identity disappeared")?;
                Self::from_stored(stored)
            }
            Err(error) => Err(storage_error(&error.error)),
        }
    }

    /// Lowercase SHA-256 fingerprint of the leaf certificate's DER bytes.
    #[must_use]
    pub fn certificate_sha256(&self) -> &str {
        &self.certificate_sha256
    }

    fn from_stored(identity: StoredIdentity) -> Result<Self, String> {
        let certificate_sha256 = format!("{:x}", Sha256::digest(&identity.certificate_der));
        let mut config =
            ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_protocol_versions(&[&rustls::version::TLS13])
                .map_err(|error| format!("Could not configure mobile TLS: {error}"))?
                .with_no_client_auth()
                .with_single_cert(
                    vec![identity.certificate_der.into()],
                    PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(identity.private_key_pkcs8_der)),
                )
                .map_err(|error| format!("Invalid mobile TLS certificate or key: {error}"))?;
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        config.max_early_data_size = 0;
        config.send_tls13_tickets = 0;
        Ok(Self {
            config: Arc::new(config),
            certificate_sha256,
        })
    }
}

fn read_identity(path: &Path) -> Result<Option<StoredIdentity>, String> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => return Err("Mobile TLS identity must be a regular file".into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(storage_error(&error)),
    }
    let file = File::open(path).map_err(|error| storage_error(&error))?;
    let metadata = file.metadata().map_err(|error| storage_error(&error))?;
    if !metadata.is_file()
        || !private_permissions(&file, &metadata).map_err(|error| storage_error(&error))?
    {
        return Err("Mobile TLS identity must have private file permissions".into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_IDENTITY_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| storage_error(&error))?;
    if bytes.len() as u64 > MAX_IDENTITY_BYTES {
        return Err("Mobile TLS identity is too large".into());
    }
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|_| "Invalid mobile TLS identity file".into())
}

fn storage_error(error: &io::Error) -> String {
    format!("Mobile TLS identity storage failed: {error}")
}

#[cfg(unix)]
fn private_tempfile(data: &Path) -> io::Result<tempfile::NamedTempFile> {
    use std::os::unix::fs::PermissionsExt;
    tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o600))
        .tempfile_in(data)
}

#[cfg(unix)]
#[allow(clippy::unnecessary_wraps)] // The Windows ACL query can fail.
fn private_permissions(_file: &File, metadata: &fs::Metadata) -> io::Result<bool> {
    use std::os::unix::fs::PermissionsExt;
    Ok(metadata.permissions().mode().trailing_zeros() >= 6)
}

#[cfg(windows)]
use windows::{private_permissions, private_tempfile};

pub(crate) struct MobileTlsListener {
    listener: TcpListener,
    acceptor: TlsAcceptor,
    handshakes: JoinSet<io::Result<(TlsStream<TcpStream>, SocketAddr)>>,
}

impl MobileTlsListener {
    pub(crate) fn new(listener: TcpListener, identity: MobileTlsIdentity) -> Self {
        Self {
            listener,
            acceptor: TlsAcceptor::from(identity.config),
            handshakes: JoinSet::new(),
        }
    }
}

impl Listener for MobileTlsListener {
    type Io = TlsStream<TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            tokio::select! {
                completed = self.handshakes.join_next(), if !self.handshakes.is_empty() => {
                    if let Some(Ok(Ok(connection))) = completed {
                        return connection;
                    }
                }
                (stream, address) = Listener::accept(&mut self.listener),
                    if self.handshakes.len() < MAX_HANDSHAKES =>
                {
                    let handshake = self.acceptor.accept(stream);
                    self.handshakes.spawn(async move {
                        let stream = timeout(HANDSHAKE_TIMEOUT, handshake).await??;
                        Ok((stream, address))
                    });
                }
            }
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        self.listener.local_addr()
    }
}

pub(crate) async fn secure_cookies(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    let cookies: Vec<_> = headers
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|value| {
            let mut bytes = value.as_bytes().to_vec();
            bytes.extend_from_slice(b"; Secure");
            let mut cookie = HeaderValue::from_bytes(&bytes).expect("valid Set-Cookie suffix");
            cookie.set_sensitive(true);
            cookie
        })
        .collect();
    headers.remove(header::SET_COOKIE);
    for cookie in cookies {
        headers.append(header::SET_COOKIE, cookie);
    }
    response
}
