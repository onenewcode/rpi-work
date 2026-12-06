//! Typed session configuration access; failures never fall back to native RPC.
use crate::{ClientError, SessionConfiguration, WorkClient, WorkspaceClient, realtime_mutation};
use serde_json::{Value, json};

impl WorkClient {
    pub async fn session_configuration(
        &self,
        id: &str,
    ) -> Result<SessionConfiguration, ClientError> {
        self.get_url(self.session_url(id, &["configuration"])?)
            .await
    }

    pub async fn set_session_config_option(
        &self,
        id: &str,
        config_id: &str,
        value: Value,
    ) -> Result<Value, ClientError> {
        realtime_mutation(
            self,
            id,
            work_core::api::realtime::RealtimeOperationKind::SetConfiguration,
            json!({"configId": config_id, "value": value}),
        )
        .await
    }
}

#[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
impl crate::LocalWorkspace {
    pub async fn session_configuration(
        &self,
        id: &str,
    ) -> Result<SessionConfiguration, ClientError> {
        self.node_owner()
            .session_configuration(id)
            .await
            .map_err(Into::into)
    }

    pub async fn set_session_config_option(
        &self,
        id: &str,
        config_id: &str,
        value: Value,
    ) -> Result<Value, ClientError> {
        self.node_owner()
            .set_session_config_option(id, config_id, value)
            .await
            .map_err(Into::into)
    }
}

impl WorkspaceClient {
    pub async fn session_configuration(
        &self,
        id: &str,
    ) -> Result<SessionConfiguration, ClientError> {
        match self {
            Self::Remote(client) => client.session_configuration(id).await,
            #[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
            Self::Local(client) => client.session_configuration(id).await,
        }
    }

    pub async fn set_session_config_option(
        &self,
        id: &str,
        config_id: &str,
        value: Value,
    ) -> Result<Value, ClientError> {
        match self {
            Self::Remote(client) => client.set_session_config_option(id, config_id, value).await,
            #[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
            Self::Local(client) => client.set_session_config_option(id, config_id, value).await,
        }
    }
}
