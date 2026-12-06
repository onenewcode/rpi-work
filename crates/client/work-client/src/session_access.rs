//! Effective session operations observed from the bound node runtime.
//! Access errors are explicit: never infer support or fall back to raw RPC.
use crate::{ClientError, SessionAccess, WorkClient, WorkspaceClient};
use work_core::api::SessionSlashCommands;

impl WorkClient {
    pub async fn session_access(&self, id: &str) -> Result<SessionAccess, ClientError> {
        self.get_url(self.session_url(id, &["access"])?).await
    }
}

#[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
impl crate::LocalWorkspace {
    pub async fn session_access(&self, id: &str) -> Result<SessionAccess, ClientError> {
        self.node_owner()
            .session_access(id)
            .await
            .map_err(Into::into)
    }
}

impl WorkspaceClient {
    pub async fn session_slash_commands(
        &self,
        id: &str,
    ) -> Result<SessionSlashCommands, ClientError> {
        match self {
            Self::Remote(client) => {
                client
                    .get_url(client.session_url(id, &["slash-commands"])?)
                    .await
            }
            #[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
            Self::Local(client) => client
                .node_owner()
                .session_slash_commands(id)
                .await
                .map_err(Into::into),
        }
    }

    pub async fn session_access(&self, id: &str) -> Result<SessionAccess, ClientError> {
        match self {
            Self::Remote(client) => client.session_access(id).await,
            #[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
            Self::Local(client) => client.session_access(id).await,
        }
    }
}
