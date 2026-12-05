use super::*;
use sha2::{Digest, Sha256};
use std::{
    io::{BufRead, BufReader, Cursor},
    net::{TcpListener, TcpStream},
    sync::mpsc,
    time::Duration,
};

fn archive() -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file(runtime_filename(), zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(b"verified fixture executable").unwrap();
    zip.finish().unwrap().into_inner()
}

fn http_request_path(reader: impl Read) -> Option<String> {
    let mut reader = BufReader::new(reader.take(4096));
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let mut words = line.split_whitespace();
    if words.next()? != "GET" {
        return None;
    }
    let path = words.next()?.to_owned();
    loop {
        line.clear();
        if reader.read_line(&mut line).ok()? == 0 {
            return None;
        }
        if line == "\r\n" {
            return Some(path);
        }
    }
}

#[test]
fn mock_server_reads_requests_split_across_reads() {
    let bytes = Cursor::new(b"GET /archive HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
    struct Chunks<T>(T);
    impl<T: Read> Read for Chunks<T> {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            let limit = buffer.len().min(4);
            self.0.read(&mut buffer[..limit])
        }
    }
    assert_eq!(
        http_request_path(Chunks(bytes)).as_deref(),
        Some("/archive")
    );
}

struct Server {
    address: String,
    stop: mpsc::Sender<()>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Server {
    fn new(archive: Vec<u8>, checksum: String, slow: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let (stop, stopped) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            loop {
                if stopped.try_recv().is_ok() {
                    return;
                }
                let (mut socket, _) = match listener.accept() {
                    Ok(connection) => connection,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        if stopped.recv_timeout(Duration::from_millis(5)).is_ok() {
                            return;
                        }
                        continue;
                    }
                    Err(error) => panic!("{error}"),
                };
                // Accepted sockets can inherit the listener's nonblocking mode.
                socket.set_nonblocking(false).unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let body = match http_request_path(&mut socket).as_deref() {
                    Some("/archive") => archive.as_slice(),
                    Some("/checksum") => checksum.as_bytes(),
                    _ => continue,
                };
                let mut response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )
                .into_bytes();
                response.extend_from_slice(if slow { &body[..1] } else { body });
                let _ = socket.write_all(&response);
                if slow {
                    let _ = stopped.recv();
                    return;
                }
            }
        });
        Self {
            address,
            stop,
            worker: Some(worker),
        }
    }
}

fn fixture_client() -> reqwest::Client {
    reqwest::Client::builder().no_proxy().build().unwrap()
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        // Also wake a pending accept on platforms without useful polling.
        let _ = TcpStream::connect(self.address.trim_start_matches("http://"));
        if let Some(worker) = self.worker.take() {
            worker.join().unwrap();
        }
    }
}

fn release(server: &Server, archive: &[u8]) -> RuntimeRelease {
    RuntimeRelease {
        version: "1.2.3".into(),
        target: "x86_64-pc-windows-msvc".into(),
        archive_name: "rpi-fixture.zip".into(),
        archive_size: archive.len() as u64,
        archive_sha256: format!("{:x}", Sha256::digest(archive)),
        archive_url: format!("{}/archive", server.address),
        checksum_url: format!("{}/checksum", server.address),
    }
}

fn no_staging(directory: &Path) -> bool {
    fs::read_dir(directory).unwrap().all(|entry| {
        !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".rpi-")
    })
}

static DIRECT_NETWORK: std::sync::LazyLock<NetworkSettings> =
    std::sync::LazyLock::new(NetworkSettings::direct);

#[tokio::test]
async fn verified_preparation_keeps_old_binary_until_atomic_activation() {
    let root = tempfile::tempdir().unwrap();
    let final_binary = root.path().join(runtime_filename());
    fs::write(&final_binary, b"existing runtime").unwrap();
    let archive = archive();
    let server = Server::new(
        archive.clone(),
        format!("{:x}  fixture.zip", Sha256::digest(&archive)),
        false,
    );
    let metadata = release(&server, &archive);
    let mut events = Vec::new();
    let prepared = prepare_archive(
        metadata.clone(),
        root.path().into(),
        lock_install(root.path()).unwrap(),
        fixture_client(),
        &DIRECT_NETWORK,
        |event| events.push(event),
    )
    .await
    .unwrap();
    assert_eq!(fs::read(&final_binary).unwrap(), b"existing runtime");
    assert_eq!(
        fs::read(prepared.executable()).unwrap(),
        b"verified fixture executable"
    );
    assert!(
        lock_install(root.path()).is_err(),
        "preparation owns the installer lock through validation"
    );
    drop(prepared);
    assert_eq!(fs::read(&final_binary).unwrap(), b"existing runtime");
    assert!(
        no_staging(root.path()),
        "discarding preparation removes all staging files"
    );
    assert!(events.contains(&RuntimeInstallProgress::Verifying));
    assert!(events.contains(&RuntimeInstallProgress::Extracting));
    let prepared = prepare_archive(
        metadata,
        root.path().into(),
        lock_install(root.path()).unwrap(),
        fixture_client(),
        &DIRECT_NETWORK,
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(prepared.activate().unwrap(), final_binary);
    assert_eq!(
        fs::read(&final_binary).unwrap(),
        b"verified fixture executable"
    );
    assert!(no_staging(root.path()));
    assert!(lock_install(root.path()).is_ok());
}

#[tokio::test]
async fn a_versioned_update_keeps_the_current_executable_and_selects_under_lock() {
    let root = tempfile::tempdir().unwrap();
    let current = root.path().join(runtime_filename());
    fs::write(&current, b"current executable").unwrap();
    let archive = archive();
    let server = Server::new(
        archive.clone(),
        format!("{:x}  fixture.zip", Sha256::digest(&archive)),
        false,
    );
    let metadata = release(&server, &archive);
    assert!(metadata.is_newer_than("1.2.3-rc.1"));
    assert!(!metadata.is_newer_than("1.2.3"));
    let prepared = prepare_archive(
        metadata,
        root.path().into(),
        lock_install(root.path()).unwrap(),
        fixture_client(),
        &DIRECT_NETWORK,
        |_| {},
    )
    .await
    .unwrap();
    prepared
        .activate_versioned(|path| {
            assert!(lock_install(root.path()).is_err());
            assert_eq!(
                path,
                root.path().join("versions/1.2.3").join(runtime_filename())
            );
            assert_eq!(fs::read(path).unwrap(), b"verified fixture executable");
            assert_eq!(fs::read(&current).unwrap(), b"current executable");
            Ok(())
        })
        .unwrap();
    assert!(no_staging(root.path()));
    assert!(lock_install(root.path()).is_ok());
}

#[tokio::test]
async fn invalid_digest_and_checksum_leave_existing_runtime_and_release_lock() {
    let root = tempfile::tempdir().unwrap();
    let final_binary = root.path().join(runtime_filename());
    fs::write(&final_binary, b"existing runtime").unwrap();
    let archive = archive();
    let server = Server::new(archive.clone(), "0".repeat(64), false);
    let mut metadata = release(&server, &archive);
    metadata.archive_sha256 = "1".repeat(64);
    let result = prepare_archive(
        metadata,
        root.path().into(),
        lock_install(root.path()).unwrap(),
        fixture_client(),
        &DIRECT_NETWORK,
        |_| {},
    )
    .await;
    let error = result.err().unwrap().message;
    assert!(error.contains("SHA-256"), "{error}");
    let result = prepare_archive(
        release(&server, &archive),
        root.path().into(),
        lock_install(root.path()).unwrap(),
        fixture_client(),
        &DIRECT_NETWORK,
        |_| {},
    )
    .await;
    let error = result.err().unwrap().message;
    assert!(error.contains("校验文件"), "{error}");
    assert_eq!(fs::read(final_binary).unwrap(), b"existing runtime");
    assert!(no_staging(root.path()));
    assert!(lock_install(root.path()).is_ok());
}

#[tokio::test]
async fn interrupted_download_cleans_staging_and_can_be_retried() {
    let root = tempfile::tempdir().unwrap();
    let archive = archive();
    let server = Server::new(archive.clone(), String::new(), true);
    let directory = root.path().to_owned();
    let metadata = release(&server, &archive);
    let lock = lock_install(root.path()).unwrap();
    let (ready, mut received) = tokio::sync::mpsc::unbounded_channel();
    let task = tokio::spawn(prepare_archive(
        metadata,
        directory,
        lock,
        fixture_client(),
        &DIRECT_NETWORK,
        move |event| {
            if matches!(event, RuntimeInstallProgress::Downloading { received, .. } if received > 0)
            {
                let _ = ready.send(());
            }
        },
    ));
    if tokio::time::timeout(Duration::from_secs(5), received.recv())
        .await
        .expect("fixture did not start transferring the archive")
        .is_none()
    {
        let error = task.await.unwrap().err();
        panic!("download finished before receiving the fixture byte: {error:?}");
    }
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    drop(server);
    assert!(no_staging(root.path()));
    assert!(!root.path().join(runtime_filename()).exists());

    let server = Server::new(
        archive.clone(),
        format!("{:x}  fixture.zip", Sha256::digest(&archive)),
        false,
    );
    let prepared = prepare_archive(
        release(&server, &archive),
        root.path().into(),
        lock_install(root.path()).unwrap(),
        fixture_client(),
        &DIRECT_NETWORK,
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(
        fs::read(prepared.activate().unwrap()).unwrap(),
        b"verified fixture executable"
    );
    assert!(no_staging(root.path()));
}

#[test]
fn tar_extraction_accepts_release_root_and_rejects_parent_traversal() {
    let root = tempfile::tempdir().unwrap();
    let server = Server::new(Vec::new(), String::new(), false);
    let mut metadata = release(&server, &[]);
    metadata.target = "aarch64-apple-darwin".into();
    let path = root.path().join("archive.tar.gz");
    let binary = b"fixture runtime";
    for (name, accepted) in [
        (format!("./{}", runtime_filename()), true),
        (format!("./../{}", runtime_filename()), false),
    ] {
        let encoder = flate2::write::GzEncoder::new(
            fs::File::create(&path).unwrap(),
            flate2::Compression::fast(),
        );
        let mut archive = tar::Builder::new(encoder);
        let mut directory = tar::Header::new_ustar();
        directory.set_entry_type(tar::EntryType::Directory);
        directory.set_size(0);
        directory.set_path(".").unwrap();
        directory.set_cksum();
        archive.append(&directory, &[][..]).unwrap();
        let mut executable = tar::Header::new_ustar();
        executable.set_size(u64::try_from(binary.len()).unwrap());
        // Preserve the literal prefix written by the release packaging command.
        executable.as_mut_bytes()[..name.len()].copy_from_slice(name.as_bytes());
        executable.set_cksum();
        archive.append(&executable, &binary[..]).unwrap();
        archive.into_inner().unwrap().finish().unwrap();
        let mut output = tempfile::NamedTempFile::new_in(root.path()).unwrap();
        let result = extract_binary(&path, output.as_file_mut(), &metadata);
        if accepted {
            result.unwrap();
            assert_eq!(fs::read(output.path()).unwrap(), binary);
        } else {
            assert!(result.unwrap_err().contains("不安全路径"));
            assert_eq!(output.as_file().metadata().unwrap().len(), 0);
        }
    }
}

#[test]
fn extraction_rejects_escaping_paths_and_never_writes_outside_staging() {
    let root = tempfile::tempdir().unwrap();
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file(
        format!("../{}", runtime_filename()),
        zip::write::SimpleFileOptions::default(),
    )
    .unwrap();
    zip.write_all(b"invalid").unwrap();
    let archive = zip.finish().unwrap().into_inner();
    let server = Server::new(Vec::new(), String::new(), false);
    let metadata = release(&server, &archive);
    let path = root.path().join("archive.zip");
    fs::write(&path, archive).unwrap();
    let mut output = tempfile::tempfile().unwrap();
    assert!(
        extract_binary(&path, &mut output, &metadata)
            .unwrap_err()
            .contains("路径")
    );
    assert!(!root.path().join(runtime_filename()).exists());
}
