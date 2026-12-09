//! Control channel for the private `EasyTier` instance owned by `rpi-node`.
use serde_json::{Value, json};
use std::{
    io::Read,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const PROTOCOL: &str = "workrpi-easytier-credentials-v1";

pub(crate) struct Tunnel {
    directory: PathBuf,
    storage: PathBuf,
    port: u16,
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
        if std::fs::read_to_string(directory.join("protocol"))
            .as_deref()
            .ok()
            != Some(PROTOCOL)
        {
            return Err("异地连接需要支持设备凭据的 rpi-node 版本".into());
        }
        let storage = data.join("mobile-easytier-v2");
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder
            .recursive(true)
            .create(&storage)
            .map_err(|error| error.to_string())?;
        let storage = storage.canonicalize().map_err(|error| error.to_string())?;
        // Windows canonical paths may use the extended-length prefix. A path
        // beneath the configured data directory works with both runtimes.
        Ok(Some(Self {
            directory,
            storage,
            port,
        }))
    }

    pub(crate) fn start(&self) -> Result<(), String> {
        let path = self.directory.join("workrpi-secure.json");
        if path.is_file() {
            return Ok(());
        }
        let mut file =
            tempfile::NamedTempFile::new_in(&self.directory).map_err(|error| error.to_string())?;
        serde_json::to_writer(
            file.as_file_mut(),
            &json!({"storage": self.storage, "port": self.port}),
        )
        .map_err(|error| error.to_string())?;
        file.persist_noclobber(path)
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    pub(crate) fn request(&self, request: &Value) -> Result<Value, String> {
        const FAILED: &str = "EasyTier 设备凭据操作未完成";
        if !self.directory.join("workrpi-secure.json").is_file() {
            return Err("请先开启工作协同".into());
        }
        let directory = tempfile::Builder::new()
            .prefix("request-")
            .tempdir_in(&self.directory)
            .map_err(|_| FAILED)?;
        let mut file = tempfile::NamedTempFile::new_in(directory.path()).map_err(|_| FAILED)?;
        serde_json::to_writer(file.as_file_mut(), request).map_err(|_| FAILED)?;
        file.persist(directory.path().join("request.json"))
            .map_err(|_| FAILED)?;
        let response = directory.path().join("response.json");
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match std::fs::File::open(&response) {
                Ok(file) => {
                    let mut value: Value =
                        serde_json::from_reader(file.take(8192)).map_err(|_| FAILED)?;
                    // Preserve explicit JSON null for a successful revoke.
                    return value
                        .as_object_mut()
                        .and_then(|object| object.remove("result"))
                        .ok_or_else(|| FAILED.into());
                }
                Err(error)
                    if error.kind() == std::io::ErrorKind::NotFound
                        && Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(_) => return Err(FAILED.into()),
            }
        }
    }

    pub(crate) fn stop(&self) {
        let _ = std::fs::remove_file(self.directory.join("workrpi-secure.json"));
    }
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        self.stop();
    }
}
