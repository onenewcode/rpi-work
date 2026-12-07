//! App pairing metadata for the `EasyTier` instance owned by the `rpi-node` extension.
use sha2::{Digest as _, Sha256};
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
};
use work_http_component::EasyTierProfile;
use work_node_service::random_secret;

pub(crate) struct Tunnel {
    directory: PathBuf,
    profile: EasyTierProfile,
}

impl Tunnel {
    pub(crate) fn configured(data: &Path, port: u16) -> Result<Option<Self>, String> {
        let Some(directory) = std::env::var_os("RPI_NODE_EASYTIER_CONTROL_DIR").map(PathBuf::from)
        else {
            return Ok(None);
        };
        if !directory.is_absolute() || !directory.is_dir() {
            return Err("rpi-node 的 EasyTier 控制目录无效".into());
        }
        let relay_address =
            std::fs::read_to_string(directory.join("relay")).map_err(|error| error.to_string())?;
        let relay = url::Url::parse(&relay_address).map_err(|_| "EasyTier 中继地址无效")?;
        if !matches!(relay.scheme(), "tcp" | "udp")
            || relay.host_str().is_none_or(str::is_empty)
            || relay.port().is_none_or(|port| port == 0)
            || !relay.username().is_empty()
            || relay.password().is_some()
            || !relay.path().is_empty()
            || relay.query().is_some()
            || relay.fragment().is_some()
            || relay.as_str().len() > 512
        {
            return Err("EasyTier 中继地址须使用 tcp:// 或 udp:// 并指定端口".into());
        }
        let secret = persistent_key(data)?;
        let identity = format!("{:x}", Sha256::digest(secret.as_bytes()));
        Ok(Some(Self {
            directory,
            profile: EasyTierProfile {
                relay: relay_address,
                network: format!("work-{}", &identity[..32]),
                secret,
                port,
            },
        }))
    }

    pub(crate) fn start(&self) -> Result<(), String> {
        let path = self.directory.join("workrpi.json");
        if path.is_file() {
            return Ok(());
        }
        let mut file =
            tempfile::NamedTempFile::new_in(&self.directory).map_err(|error| error.to_string())?;
        serde_json::to_writer(file.as_file_mut(), &self.profile)
            .map_err(|error| error.to_string())?;
        file.persist_noclobber(path)
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    pub(crate) fn profile(&self) -> EasyTierProfile {
        self.profile.clone()
    }

    pub(crate) fn stop(&self) {
        let _ = std::fs::remove_file(self.directory.join("workrpi.json"));
    }
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        self.stop();
    }
}

fn persistent_key(data: &Path) -> Result<String, String> {
    let path = data.join("mobile-easytier.key");
    match std::fs::File::open(&path) {
        Ok(file) => {
            let mut key = String::new();
            file.take(65)
                .read_to_string(&mut key)
                .map_err(|error| error.to_string())?;
            if key.len() != 64
                || !key
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
            {
                return Err("EasyTier 本机密钥无效".into());
            }
            Ok(key)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let key = random_secret()?;
            let mut file =
                tempfile::NamedTempFile::new_in(data).map_err(|error| error.to_string())?;
            file.write_all(key.as_bytes())
                .map_err(|error| error.to_string())?;
            file.as_file()
                .sync_all()
                .map_err(|error| error.to_string())?;
            file.persist_noclobber(path)
                .map_err(|error| error.to_string())?;
            Ok(key)
        }
        Err(error) => Err(error.to_string()),
    }
}
