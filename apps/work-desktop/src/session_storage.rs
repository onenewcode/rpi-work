//! Device-local records scoped to a verified node and stable workspace identifiers.

use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use gpui::BackgroundExecutor;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::data::Snapshot;

const MAX_BYTES: u64 = 1024 * 1024;

/// Serializes writes to one checkpoint and retains only the latest queued value.
pub(super) struct CheckpointWriter<T> {
    inner: Arc<WriterState<T>>,
}

struct WriterState<T> {
    path: PathBuf,
    write: fn(&Path, &T) -> io::Result<()>,
    description: &'static str,
    queue: Mutex<WriteQueue<T>>,
    disk: Mutex<()>,
    failed: AtomicBool,
}

struct WriteQueue<T> {
    pending: Option<T>,
    running: bool,
}

impl<T> Clone for CheckpointWriter<T> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl<T: Send + 'static> CheckpointWriter<T> {
    pub(super) fn new(
        path: PathBuf,
        write: fn(&Path, &T) -> io::Result<()>,
        description: &'static str,
    ) -> Self {
        Self {
            inner: Arc::new(WriterState {
                path,
                write,
                description,
                queue: Mutex::new(WriteQueue {
                    pending: None,
                    running: false,
                }),
                disk: Mutex::new(()),
                failed: AtomicBool::new(false),
            }),
        }
    }

    pub(super) fn failed(&self) -> bool {
        self.inner.failed.load(Ordering::Relaxed)
    }

    pub(super) fn busy(&self) -> bool {
        self.inner.queue.lock().unwrap().running
    }

    pub(super) fn enqueue(&self, value: T, executor: &BackgroundExecutor) {
        self.enqueue_after(value, executor, Duration::ZERO);
    }

    pub(super) fn enqueue_after(&self, value: T, executor: &BackgroundExecutor, delay: Duration) {
        let mut queue = self.inner.queue.lock().unwrap();
        queue.pending = Some(value);
        if queue.running {
            return;
        }
        queue.running = true;
        drop(queue);
        let writer = self.clone();
        let delay = (!delay.is_zero()).then(|| executor.timer(delay));
        executor
            .spawn(async move {
                if let Some(delay) = delay {
                    delay.await;
                }
                writer.flush();
            })
            .detach();
    }

    pub(super) fn flush(&self) {
        loop {
            let _disk = self.inner.disk.lock().unwrap();
            let mut queue = self.inner.queue.lock().unwrap();
            let Some(value) = queue.pending.take() else {
                queue.running = false;
                return;
            };
            drop(queue);
            self.write(&value);
        }
    }

    pub(super) fn write_now(&self, value: T) -> bool {
        let _disk = self.inner.disk.lock().unwrap();
        self.inner.queue.lock().unwrap().pending = None;
        self.write(&value)
    }

    fn write(&self, value: &T) -> bool {
        match (self.inner.write)(&self.inner.path, value) {
            Ok(()) => {
                self.inner.failed.store(false, Ordering::Relaxed);
                true
            }
            Err(error) => {
                if !self.inner.failed.swap(true, Ordering::Relaxed) {
                    eprintln!("Could not save {}: {error}", self.inner.description);
                }
                false
            }
        }
    }
}

pub(super) fn node_scope(snapshot: &Snapshot) -> Option<String> {
    if snapshot.node == "rpi-work://local" {
        Some("local".into())
    } else {
        let id = snapshot.node_id.as_ref().filter(|id| !id.is_empty())?;
        Some(format!("node:{id}"))
    }
}

pub(super) fn directory(name: &str) -> Option<PathBuf> {
    Some(work_viewmodel::connection::native_path()?.with_file_name(name))
}

pub(super) fn file(directory: &Path, node: &str, project: &str, session: Option<&str>) -> PathBuf {
    let mut hash = Sha256::new();
    for part in [node, project].into_iter().chain(session) {
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part.as_bytes());
    }
    directory.join(format!("{:x}.json", hash.finalize()))
}

pub(super) fn read(path: &Path) -> io::Result<Option<Value>> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(io::Error::other("session record exceeds storage limit"));
    }
    Ok(Some(serde_json::from_slice(&bytes)?))
}

pub(super) fn write(path: &Path, value: &Value) -> io::Result<()> {
    let bytes = serde_json::to_vec(value)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(io::Error::other("session record exceeds storage limit"));
    }
    let parent = path.parent().ok_or(io::ErrorKind::NotFound)?;
    fs::create_dir_all(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(&bytes)?;
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn final_write_supersedes_pending_checkpoint() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("checkpoint.json");
        let writer = CheckpointWriter::new(path.clone(), write, "test checkpoint");
        writer.inner.queue.lock().unwrap().pending = Some(json!("old"));
        assert!(writer.write_now(json!("new")));
        writer.flush();
        assert_eq!(read(&path).unwrap(), Some(json!("new")));
    }
}
