//! Launch WorkrPi sessions through rpi's existing local Host RPC.
use super::Preferences;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, Read as _, Write as _},
    os::unix::{
        fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
        io::AsRawFd,
        net::{SocketAddr, UnixStream},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const AGENT_DIR: &str = "RPI_CODING_AGENT_DIR";
const EXTENSION_DIRS: &str = "RPI_EXTENSIONS_DIR";
const STATE: &str = ".workrpi-host";
const AREA_PREFIX: &str = "workrpi-";
const IDLE_GRACE: Duration = Duration::from_secs(30);

fn agent_home() -> io::Result<PathBuf> {
    std::env::var_os(AGENT_DIR)
        .map(PathBuf::from)
        .or_else(|| std::env::home_dir().map(|home| home.join(".rpi/agent")))
        .filter(|path| path.is_absolute())
        .ok_or_else(|| io::Error::other("missing native agent directory"))
}

fn private_dir(path: &Path) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)?;
    let metadata = fs::symlink_metadata(path)?;
    // SAFETY: geteuid reads the effective UID and takes no pointers.
    let uid = unsafe { libc::geteuid() };
    if !metadata.is_dir() || metadata.uid() != uid || metadata.mode() & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Host directory is not private",
        ));
    }
    Ok(())
}

fn lock(path: &Path, nonblocking: bool) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    // SAFETY: geteuid reads the effective UID and takes no pointers.
    let uid = unsafe { libc::geteuid() };
    if !metadata.is_file()
        || metadata.uid() != uid
        || metadata.nlink() != 1
        || metadata.mode() & 0o077 != 0
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Host lock is not private",
        ));
    }
    let action = libc::LOCK_EX | if nonblocking { libc::LOCK_NB } else { 0 };
    // SAFETY: The descriptor remains owned by `file` throughout the call.
    if unsafe { libc::flock(file.as_raw_fd(), action) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(file)
}

fn short_hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))[..16].to_owned()
}

fn area_root(home: &Path, prefs: &Preferences) -> io::Result<PathBuf> {
    let settings = super::path().map_err(io::Error::other)?;
    let scope = short_hash(settings.as_os_str().as_encoded_bytes());
    Ok(home.join(STATE).join(scope).join(prefs.native_area()))
}

fn occupied(path: &Path) -> io::Result<usize> {
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error),
    };
    let mut count = 0;
    for entry in entries {
        let path = entry?.path();
        match lock(&path, true) {
            Ok(_guard) => fs::remove_file(path)?,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => count += 1,
            Err(error) => return Err(error),
        }
    }
    Ok(count)
}

// Callers hold the domain lock while inspecting a generation or admitting a client.
fn count(area: &Path) -> io::Result<usize> {
    let mut count = 0;
    for entry in fs::read_dir(area)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            count += occupied(&entry.path().join("sessions"))?;
        }
    }
    Ok(count)
}

pub(super) fn current(prefs: &Preferences) -> io::Result<u16> {
    let area = area_root(&agent_home()?, prefs)?;
    if !area.exists() {
        return Ok(0);
    }
    let _guard = lock(&area.join("lock"), false)?;
    u16::try_from(count(&area)?).map_err(io::Error::other)
}

fn read_text(path: &Path, limit: u64) -> io::Result<Option<String>> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid configuration file {}", path.display()),
        ));
    }
    let mut text = String::new();
    file.take(limit + 1).read_to_string(&mut text)?;
    if text.len() as u64 > limit {
        return Err(io::Error::other("configuration grew while reading"));
    }
    Ok(Some(text))
}

fn read_json(path: &Path, limit: u64) -> io::Result<Option<Value>> {
    read_text(path, limit)?
        .map(|text| serde_json::from_str(&text).map_err(io::Error::from))
        .transpose()
}

// Match native settings' support for `//` comments outside JSON strings.
fn uncomment_settings(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    for line in text.lines() {
        let mut quoted = false;
        let mut escaped = false;
        let mut end = line.len();
        for (index, byte) in line.bytes().enumerate() {
            if escaped {
                escaped = false;
                continue;
            }
            match byte {
                b'\\' if quoted => escaped = true,
                b'"' => quoted = !quoted,
                b'/' if !quoted && line.as_bytes().get(index + 1) == Some(&b'/') => {
                    end = index;
                    break;
                }
                _ => (),
            }
        }
        output.push_str(&line[..end]);
        output.push('\n');
    }
    output
}

fn session_directory(args: &[OsString], home: &Path) -> io::Result<Option<PathBuf>> {
    if args
        .iter()
        .any(|arg| arg == "--session-dir" || arg.as_encoded_bytes().starts_with(b"--session-dir="))
    {
        return Ok(None);
    }
    let settings = read_text(&home.join("settings.json"), 1024 * 1024)
        .ok()
        .flatten()
        .and_then(|text| serde_json::from_str::<Value>(&uncomment_settings(&text)).ok());
    let cwd = std::env::current_dir()?;
    let selected = settings
        .as_ref()
        .and_then(|value| value["sessionDir"].as_str())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("RPI_CODING_AGENT_SESSION_DIR").map(PathBuf::from))
        .unwrap_or_else(|| cwd.join(".rpi/sessions"));
    Ok(Some(cwd.join(selected)))
}

fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("missing Host directory"))?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

/// Publish or remove only WorkrPi's entry in the native Host configuration.
fn profile(home: &Path, name: &str, policy: &Value, publish: bool) -> io::Result<()> {
    const LIMIT: u64 = 64 * 1024;
    let _guard = lock(&home.join(STATE).join("config.lock"), false)?;
    let config = home.join("host.json");
    let path = match config.canonicalize() {
        Ok(path) => path,
        Err(error) if error.kind() == io::ErrorKind::NotFound && !config.is_symlink() => config,
        Err(error) => return Err(error),
    };
    let original = read_json(&path, LIMIT)?;
    let mut updated = original.clone().unwrap_or_else(|| json!({}));
    let root = updated
        .as_object_mut()
        .ok_or_else(|| io::Error::other("invalid native Host configuration"))?;
    let areas = root
        .entry("areas")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(|| io::Error::other("invalid native Host areas"))?;
    match (publish, areas.get(name)) {
        (true, Some(entry)) if entry != policy => {
            return Err(io::Error::other("WorkrPi Host area name is occupied"));
        }
        (true, Some(_)) => return Ok(()),
        (false, Some(entry)) if entry == policy => {
            areas.remove(name);
        }
        (false, _) => return Ok(()),
        (true, None) => {
            areas.insert(name.to_owned(), policy.clone());
        }
    }
    let output = serde_json::to_vec_pretty(&updated)?;
    if output.len() as u64 > LIMIT {
        return Err(io::Error::other("native Host configuration exceeds 64 KiB"));
    }
    if read_json(&path, LIMIT)? != original {
        return Err(io::Error::other(
            "native Host configuration changed while saving",
        ));
    }
    write(&path, &output)
}

fn socket(home: &Path, name: &str) -> PathBuf {
    home.join("local-host-v1")
        .join(format!("area-{name}"))
        .join("rpc.sock")
}

fn ready(socket: &Path) -> bool {
    UnixStream::connect(socket).is_ok()
}

fn configure_client(command: &mut Command) {
    command
        .env_remove(work_host::DESKTOP_AGENT_LIBRARY_ENV)
        .env_remove("RPI_RPC_LOCAL_HOST_STARTUP");
}

pub(super) fn launch(
    prefs: &Preferences,
    runtime: &Path,
    args: &[OsString],
    extension: &Path,
) -> Result<(), String> {
    run(prefs, runtime, args, extension).map_err(|error| format!("WorkrPi Host 启动失败：{error}"))
}

fn run(prefs: &Preferences, runtime: &Path, args: &[OsString], extension: &Path) -> io::Result<()> {
    let home = agent_home()?;
    fs::create_dir_all(&home)?;
    let home = home.canonicalize()?;
    let area = area_root(&home, prefs)?;
    let policy =
        json!({"maxAgents": prefs.max_agents, "idleTimeoutSeconds": prefs.idle_timeout_seconds});
    let exact = args.iter().any(|arg| {
        let flag = arg.as_encoded_bytes().split(|byte| *byte == b'=').next();
        matches!(flag, Some(b"--resource-config" | b"--resource-transition"))
    });
    let library = if exact {
        Vec::new()
    } else {
        fs::read(extension)?
    };
    let key = serde_json::to_vec(&(
        area.as_os_str().as_encoded_bytes(),
        &policy,
        runtime.as_os_str().as_encoded_bytes(),
        fs::metadata(runtime)?.modified()?,
        exact,
        short_hash(&library),
        std::env::var_os(EXTENSION_DIRS).map(|value| value.as_encoded_bytes().to_vec()),
    ))?;
    let name = format!("{AREA_PREFIX}{}", short_hash(&key));
    let socket = socket(&home, &name);
    SocketAddr::from_pathname(&socket)?;
    let generation = area.join(&name);
    let sessions = generation.join("sessions");
    let directory = session_directory(args, &home)?;
    private_dir(&home.join(STATE))?;
    private_dir(&area)?;
    let lease = {
        let _guard = lock(&area.join("lock"), false)?;
        if count(&area)? >= usize::from(prefs.max_agents) {
            return Err(io::Error::other(format!(
                "Host 域已达最大会话数 {}",
                prefs.max_agents
            )));
        }
        private_dir(&sessions)?;
        let token = tempfile::Builder::new()
            .prefix("session-")
            .tempfile_in(&sessions)?;
        let (_, path) = token.keep()?;
        let lease = lock(&path, false)?;
        if !ready(&socket) {
            // Keep the extension image available for the daemon's lifetime, since
            // the desktop node may replace its launcher directory on restart.
            let mut extension_dirs = Vec::new();
            if !exact {
                let dir = generation.join("extensions");
                private_dir(&dir)?;
                let file = extension
                    .file_name()
                    .ok_or_else(|| io::Error::other("missing desktop extension name"))?;
                write(&dir.join(file), &library)?;
                extension_dirs.push(dir);
                if let Some(extra) = std::env::var_os(EXTENSION_DIRS) {
                    extension_dirs.extend(std::env::split_paths(&extra));
                }
            }
            let extension_dirs = std::env::join_paths(extension_dirs).map_err(io::Error::other)?;
            write(
                &generation.join("policy.json"),
                &serde_json::to_vec(&policy)?,
            )?;
            profile(&home, &name, &policy, true)?;
            let mut command = Command::new(std::env::current_exe()?);
            configure_client(&mut command);
            let mut supervisor = command
                .arg(super::SUPERVISOR)
                .arg(runtime)
                .arg(&generation)
                .env(EXTENSION_DIRS, extension_dirs)
                .process_group(0)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?;
            let started = Instant::now();
            while !ready(&socket) {
                if supervisor.try_wait()?.is_some() || started.elapsed() > Duration::from_secs(8) {
                    return Err(io::Error::other("native Host did not become ready"));
                }
                thread::sleep(Duration::from_millis(50));
            }
            thread::spawn(move || {
                let _ = supervisor.wait();
            });
        }
        lease
    };
    let mut command = Command::new(runtime);
    configure_client(&mut command);
    command.arg(format!("--host={name}")).args(args);
    if let Some(directory) = directory {
        command.arg("--session-dir").arg(directory);
    }
    // Keep the RPC PID that WorkrPi already owns. The lease follows the native
    // client across exec and is released when the client disconnects or dies.
    // SAFETY: The callback only updates an owned descriptor's close-on-exec flag.
    unsafe {
        command.pre_exec(move || {
            if libc::fcntl(lease.as_raw_fd(), libc::F_SETFD, 0) == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    Err(command.exec())
}

pub(super) fn supervise(runtime: &Path, generation: &Path) -> io::Result<()> {
    let home = agent_home()?.canonicalize()?;
    let valid = |path: &Path| -> Option<()> {
        let suffix = path.file_name()?.to_str()?.strip_prefix(AREA_PREFIX)?;
        if suffix.len() != 16 || !suffix.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        let relative = path.strip_prefix(home.join(STATE)).ok()?;
        (relative.components().count() == 3
            && relative
                .components()
                .all(|part| matches!(part, std::path::Component::Normal(_))))
        .then_some(())
    };
    if valid(generation).is_none() {
        return Err(io::Error::other("invalid WorkrPi Host directory"));
    }
    private_dir(generation)?;
    let area = generation.parent().unwrap();
    let name = generation.file_name().unwrap().to_str().unwrap();
    let _owner = lock(&generation.join("owner.lock"), true)?;
    let policy = read_json(&generation.join("policy.json"), 4096)?
        .ok_or_else(|| io::Error::other("missing WorkrPi Host policy"))?;
    let mut command = Command::new(runtime);
    configure_client(&mut command);
    let mut host = command
        .args(["__rpi_local_host", name])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let mut idle = Instant::now();
    let drained = (|| -> io::Result<()> {
        loop {
            thread::sleep(Duration::from_secs(1));
            let _guard = lock(&area.join("lock"), false)?;
            let exited = host.try_wait()?.is_some();
            if occupied(&generation.join("sessions"))? > 0 && !exited {
                idle = Instant::now();
                continue;
            }
            if !exited && idle.elapsed() < IDLE_GRACE {
                continue;
            }
            if !exited {
                host.kill()?;
                host.wait()?;
            }
            // Another rpi client can win native startup if the supervisor is
            // killed externally. Leave its configuration alone if it is live.
            if !ready(&socket(&home, name)) && occupied(&generation.join("sessions"))? == 0 {
                profile(&home, name, &policy, false)?;
                fs::remove_dir_all(generation)?;
            }
            return Ok(());
        }
    })();
    if host.try_wait()?.is_none() {
        let _ = host.kill();
        let _ = host.wait();
    }
    drained
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_live_launchers_and_discards_completed_slots() {
        let root = tempfile::tempdir().unwrap();
        let live = root.path().join("live");
        let stale = root.path().join("stale");
        let holder = lock(&live, false).unwrap();
        drop(lock(&stale, false).unwrap());
        assert_eq!(occupied(root.path()).unwrap(), 1);
        assert!(live.exists());
        assert!(!stale.exists());
        drop(holder);
        assert_eq!(occupied(root.path()).unwrap(), 0);
        assert!(!live.exists());
    }
}
