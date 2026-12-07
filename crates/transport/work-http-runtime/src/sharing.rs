//! Desktop-owned access policy, independent from listener and agent lifetimes.
use crate::totp::Totp;
use std::sync::{Arc, Mutex};
use tokio::sync::watch;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Access {
    pub enabled: bool,
    pub generation: u64,
}

#[derive(Clone)]
pub struct SharingControl(watch::Sender<Access>, Arc<Mutex<Option<Totp>>>);
impl SharingControl {
    pub fn new(enabled: bool) -> Self {
        Self(
            watch::channel(Access {
                enabled,
                generation: 0,
            })
            .0,
            Arc::default(),
        )
    }

    pub fn set_totp(&self, totp: Option<Totp>) {
        *self
            .1
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = totp;
    }

    // Called inside while_current. A failed session commit leaves the code usable.
    pub(crate) fn commit_password_login<T>(
        &self,
        provided: Option<&str>,
        commit: impl FnOnce() -> Result<T, axum::http::StatusCode>,
    ) -> Result<T, axum::http::StatusCode> {
        use axum::http::StatusCode;
        let mut policy = self
            .1
            .lock()
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        let Some(totp) = policy.as_mut() else {
            return commit();
        };
        let step = provided
            .and_then(|code| totp.verify(code))
            .ok_or(StatusCode::PRECONDITION_REQUIRED)?;
        let result = commit()?;
        totp.consume(step);
        Ok(result)
    }

    #[must_use]
    pub fn enabled(&self) -> bool {
        self.snapshot().enabled
    }
    /// Changes the access epoch, revoking old logins and streams, not agent work.
    pub fn set_enabled(&self, enabled: bool) {
        self.0.send_if_modified(|access| {
            if access.enabled == enabled {
                return false;
            }
            access.enabled = enabled;
            access.generation = access.generation.wrapping_add(1);
            true
        });
    }
    /// Invalidate current credentials while preserving the sharing switch.
    pub fn revoke_access(&self) {
        self.0
            .send_modify(|access| access.generation = access.generation.wrapping_add(1));
    }
    pub fn snapshot(&self) -> Access {
        *self.0.borrow()
    }
    pub fn subscribe(&self) -> watch::Receiver<Access> {
        self.0.subscribe()
    }
    pub fn permits(&self, access: Access) -> bool {
        access.enabled && self.snapshot() == access
    }
    /// A short synchronous commit, preventing a stale login from pruning a
    /// newer epoch's tokens. The closure must never await or change policy.
    pub fn while_current<T>(&self, access: Access, commit: impl FnOnce() -> T) -> Option<T> {
        let current = self.0.borrow();
        if access.enabled && *current == access {
            Some(commit())
        } else {
            None
        }
    }
}
