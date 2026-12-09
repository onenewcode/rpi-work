use super::{LocalError, WorkspaceError, conflict, invalid};
use std::{collections::HashMap, sync::Mutex};
use tokio::sync::{Semaphore, watch};
use work_node_api::api::PortalDownloadCancel;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Downloading,
    Cancelled,
    Installing,
}

struct Job {
    owner: String,
    phase: watch::Sender<Phase>,
}

pub(crate) struct Downloads {
    active: Mutex<HashMap<String, Job>>,
    pub(super) slots: Semaphore,
}

impl Default for Downloads {
    fn default() -> Self {
        Self {
            active: Mutex::default(),
            slots: Semaphore::new(4),
        }
    }
}

pub(super) struct Lease<'a> {
    downloads: &'a Downloads,
    id: &'a str,
    phase: watch::Sender<Phase>,
}

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        if let Ok(mut active) = self.downloads.active.lock() {
            active.remove(self.id);
        }
    }
}

impl Lease<'_> {
    pub(super) fn begin_install(&self) -> bool {
        self.phase.send_if_modified(|phase| {
            if *phase != Phase::Downloading {
                return false;
            }
            *phase = Phase::Installing;
            true
        })
    }
}

impl Downloads {
    pub(super) fn register<'a>(
        &'a self,
        id: &'a str,
        owner: &str,
    ) -> Result<Lease<'a>, WorkspaceError> {
        if id.len() != 64 || !id.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')) {
            return Err(invalid("invalid portal download identifier"));
        }
        let mut active = self.active.lock().map_err(|_| LocalError::Poisoned)?;
        if active.len() >= 16 || active.contains_key(id) {
            return Err(conflict(
                "too many active downloads or a duplicate download identifier",
            ));
        }
        let (phase, _) = watch::channel(Phase::Downloading);
        active.insert(
            id.to_owned(),
            Job {
                owner: owner.to_owned(),
                phase: phase.clone(),
            },
        );
        Ok(Lease {
            downloads: self,
            id,
            phase,
        })
    }

    pub(super) fn cancel(
        &self,
        id: &str,
        owner: &str,
    ) -> Result<PortalDownloadCancel, WorkspaceError> {
        let active = self.active.lock().map_err(|_| LocalError::Poisoned)?;
        let Some(job) = active.get(id).filter(|job| job.owner == owner) else {
            return Ok(PortalDownloadCancel::Missing);
        };
        let mut outcome = PortalDownloadCancel::Cancelled;
        job.phase.send_if_modified(|phase| match phase {
            Phase::Downloading => {
                *phase = Phase::Cancelled;
                true
            }
            Phase::Cancelled => false,
            Phase::Installing => {
                outcome = PortalDownloadCancel::Installing;
                false
            }
        });
        Ok(outcome)
    }
}

pub(super) async fn cancelled(download: Option<&Lease<'_>>) {
    if let Some(download) = download {
        let _ = download
            .phase
            .subscribe()
            .wait_for(|phase| *phase == Phase::Cancelled)
            .await;
    } else {
        std::future::pending::<()>().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cancellation_is_scoped_and_cannot_interrupt_an_install() {
        let downloads = Downloads::default();
        let first_id = "0".repeat(64);
        let second_id = "1".repeat(64);
        let first = downloads.register(&first_id, "desktop-a").unwrap();
        let second = downloads.register(&second_id, "desktop-b").unwrap();
        assert_eq!(
            downloads.cancel(&first_id, "desktop-b").unwrap(),
            PortalDownloadCancel::Missing
        );
        assert_eq!(
            downloads.cancel(&first_id, "desktop-a").unwrap(),
            PortalDownloadCancel::Cancelled
        );
        cancelled(Some(&first)).await;
        assert!(!first.begin_install());
        assert!(second.begin_install());
        assert_eq!(
            downloads.cancel(&second_id, "desktop-b").unwrap(),
            PortalDownloadCancel::Installing
        );
        drop(first);
        assert_eq!(
            downloads.cancel(&first_id, "desktop-a").unwrap(),
            PortalDownloadCancel::Missing
        );
    }
}
