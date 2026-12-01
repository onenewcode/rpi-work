//! Run the installed provider extension's native login on the owning node.
use super::{
    LocalError, LocalWorkspace, Path, WorkspaceError, catalog, conflict, invalid,
    lock_provider_files, snapshot, storage,
};
use rpi_extcore::reply::ReplyKind;
use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    sync::oneshot,
    task::JoinHandle,
    time::{Instant, timeout, timeout_at},
};
use work_node_api::api::{
    ProviderReceipt, StoredCredential, SubscriptionCancel, SubscriptionChallenge,
    SubscriptionExchange, SubscriptionProvider, SubscriptionStart,
};

const START_TIMEOUT: Duration = Duration::from_secs(15);
const EXCHANGE_TIMEOUT: Duration = Duration::from_secs(40);
const LOGIN_TIMEOUT: Duration = Duration::from_secs(9 * 60);
const OUTPUT_LIMIT: u64 = 32 * 1024;

pub(super) struct Login {
    flow_id: String,
    provider: SubscriptionProvider,
    revision: String,
    deadline: Instant,
    input: Option<oneshot::Sender<String>>,
    child: JoinHandle<Result<(), WorkspaceError>>,
}

impl Drop for Login {
    fn drop(&mut self) {
        self.child.abort();
    }
}

fn unavailable() -> WorkspaceError {
    LocalError::Unsupported(
        "subscription login unavailable; check the node's rpi-providers extension".into(),
    )
    .into()
}

fn rejected() -> WorkspaceError {
    LocalError::Service {
        kind: ReplyKind::InvalidInput,
        message: "subscription login failed; start a new authorization".into(),
    }
    .into()
}

fn flow_id() -> Result<String, WorkspaceError> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| storage())?;
    Ok(format!("{:032x}", u128::from_be_bytes(bytes)))
}

type LoginOutput = BufReader<tokio::io::Take<tokio::process::ChildStdout>>;

async fn authorization_url(
    provider: SubscriptionProvider,
    stdout: &mut LoginOutput,
) -> Result<String, WorkspaceError> {
    let mut line = String::new();
    while stdout
        .read_line(&mut line)
        .await
        .map_err(|_| unavailable())?
        != 0
    {
        let candidate = line.trim();
        if provider.accepts_authorization_url(candidate) {
            return Ok(candidate.to_owned());
        }
        line.clear();
    }
    Err(unavailable())
}

async fn launch(
    executable: &Path,
    root: &Path,
    cwd: &Path,
    provider: SubscriptionProvider,
    revision: String,
) -> Result<(Login, SubscriptionChallenge), WorkspaceError> {
    let flow_id = flow_id()?;
    let mut command = rpi_extcore::process::background_command(executable);
    #[cfg(unix)]
    detach_from_terminal(&mut command);
    let mut child = command
        .args(["auth", "login", "--provider", provider.id()])
        .current_dir(cwd)
        .env("RPI_CODING_AGENT_DIR", root)
        .env_remove("RPI_SESSION_ID")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| unavailable())?;
    let mut stdin = child.stdin.take().ok_or_else(unavailable)?;
    let mut stdout = BufReader::new(
        child
            .stdout
            .take()
            .ok_or_else(unavailable)?
            .take(OUTPUT_LIMIT),
    );
    let url = timeout(START_TIMEOUT, authorization_url(provider, &mut stdout))
        .await
        .map_err(|_| unavailable())??;
    let deadline = Instant::now() + LOGIN_TIMEOUT;
    let (input, callback) = oneshot::channel::<String>();
    let child = tokio::spawn(async move {
        let callback = tokio::select! {
            result = timeout_at(deadline, callback) => result.map_err(|_| rejected())?.map_err(|_| rejected())?,
            _ = child.wait() => return Err(rejected()),
        };
        timeout(EXCHANGE_TIMEOUT, async {
            stdin
                .write_all(callback.as_bytes())
                .await
                .map_err(|_| rejected())?;
            stdin.write_all(b"\n").await.map_err(|_| rejected())?;
            drop(stdin);
            // Drain only bounded output. The native CLI's text is never sent to clients.
            tokio::io::copy(&mut stdout, &mut tokio::io::sink())
                .await
                .map_err(|_| rejected())?;
            drop(stdout);
            let status = child.wait().await.map_err(|_| rejected())?;
            status.success().then_some(()).ok_or_else(rejected)
        })
        .await
        .map_err(|_| rejected())?
    });
    Ok((
        Login {
            flow_id: flow_id.clone(),
            provider,
            revision,
            deadline,
            input: Some(input),
            child,
        },
        SubscriptionChallenge { flow_id, url },
    ))
}

#[cfg(unix)]
#[allow(unsafe_code)]
fn detach_from_terminal(command: &mut tokio::process::Command) {
    // SAFETY: The hook only calls setsid and reads errno. Without it, rpi's
    // API-key fallback can open /dev/tty and consume the node terminal's input.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

impl super::Store {
    pub(in crate::workspace) async fn cancel_subscription(&self) {
        *self.login.lock().await = None;
    }
}

impl LocalWorkspace {
    pub async fn provider_subscription_start(
        &self,
        request: SubscriptionStart,
    ) -> Result<SubscriptionChallenge, WorkspaceError> {
        if self.provider_catalog().await?.revision != request.expected_revision {
            return Err(conflict(
                "provider catalog changed; refresh before signing in",
            ));
        }
        let _lease = self.inner.lifecycle.read().await;
        drop(self.lock()?);
        let store = &self.inner.providers;
        let mut slot = store.login.lock().await;
        if slot
            .as_ref()
            .is_some_and(|login| login.deadline > Instant::now() && !login.child.is_finished())
        {
            return Err(conflict("another subscription sign-in is in progress"));
        }
        *slot = None;
        let executable = &self.inner.executable;
        // Bare executable names are resolved from PATH by Command.
        let executable = if executable.components().count() > 1 && executable.is_relative() {
            std::fs::canonicalize(executable).map_err(|_| unavailable())?
        } else {
            executable.clone()
        };
        let (login, challenge) = launch(
            &executable,
            store.root()?,
            &self.inner.control_root,
            request.provider,
            request.expected_revision,
        )
        .await?;
        *slot = Some(login);
        Ok(challenge)
    }

    pub async fn provider_subscription_exchange(
        &self,
        request: SubscriptionExchange,
    ) -> Result<ProviderReceipt, WorkspaceError> {
        let callback = request.callback.trim();
        if callback.is_empty()
            || callback.len() > 8192
            || callback
                .chars()
                .any(|ch| ch.is_control() || ch.is_whitespace())
        {
            return Err(invalid("invalid subscription callback"));
        }
        let _lease = self.inner.lifecycle.read().await;
        drop(self.lock()?);
        let store = &self.inner.providers;
        let mut slot = store.login.lock().await;
        let Some(mut login) = slot
            .take_if(|login| login.flow_id == request.flow_id && login.deadline > Instant::now())
        else {
            return Err(conflict("subscription sign-in expired; start again"));
        };
        let _gate = store.gate.lock().await;
        let _file_lock = lock_provider_files(store)?;
        let before = snapshot(store)?;
        if before.revision != login.revision {
            return Err(conflict(
                "provider catalog changed; refresh before signing in again",
            ));
        }
        login
            .input
            .take()
            .ok_or_else(rejected)?
            .send(callback.to_owned())
            .map_err(|_| rejected())?;
        (&mut login.child).await.map_err(|_| rejected())??;
        let saved = snapshot(store)?;
        if saved.revision == before.revision
            || !saved.auth.get(login.provider.id()).is_some_and(|entry| {
                entry["type"] == "oauth"
                    && entry["access"]
                        .as_str()
                        .is_some_and(|access| !access.is_empty())
            })
        {
            return Err(rejected());
        }
        let catalog = catalog(&saved);
        debug_assert!(
            catalog
                .providers
                .iter()
                .any(|entry| entry.id == login.provider.id()
                    && entry.stored_credential == StoredCredential::OAuth)
        );
        Ok(ProviderReceipt {
            catalog,
            requires_restart: true,
        })
    }

    pub async fn provider_subscription_cancel(&self, request: SubscriptionCancel) {
        let mut slot = self.inner.providers.login.lock().await;
        if slot
            .as_ref()
            .is_some_and(|login| login.flow_id == request.flow_id)
        {
            *slot = None;
        }
    }
}
