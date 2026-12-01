//! Provider wire adapters. Configuration authority remains with the node owner.
use crate::{ClientError, WorkClient, WorkspaceClient};
use serde_json::json;
use work_core::api::{
    NativeReleaseReport, ProviderCatalog, ProviderExtensionInstall, ProviderExtensionStatus,
    ProviderMutation, ProviderReceipt, SubscriptionCancel, SubscriptionChallenge,
    SubscriptionExchange, SubscriptionStart,
};

// A peer may echo a write-only key in its error body; never expose that body.
fn provider_error(error: ClientError) -> ClientError {
    match error {
        ClientError::Api { status, .. } => ClientError::Api {
            status,
            message: "provider operation failed".into(),
        },
        error => error,
    }
}

impl WorkClient {
    pub async fn provider_catalog(&self) -> Result<ProviderCatalog, ClientError> {
        self.get("api/v1/providers").await.map_err(provider_error)
    }

    pub async fn provider_mutate(
        &self,
        request: ProviderMutation,
    ) -> Result<ProviderReceipt, ClientError> {
        self.post("api/v1/providers", json!(request))
            .await
            .map_err(provider_error)
    }

    pub async fn provider_extension_install(
        &self,
        request: ProviderExtensionInstall,
    ) -> Result<ProviderExtensionStatus, ClientError> {
        self.post("api/v1/providers/install-extension", json!(request))
            .await
            .map_err(provider_error)
    }

    pub async fn provider_subscription_start(
        &self,
        request: SubscriptionStart,
    ) -> Result<SubscriptionChallenge, ClientError> {
        self.post("api/v1/providers/subscription/start", json!(request))
            .await
            .map_err(provider_error)
    }

    pub async fn provider_subscription_exchange(
        &self,
        request: SubscriptionExchange,
    ) -> Result<ProviderReceipt, ClientError> {
        self.post("api/v1/providers/subscription/exchange", json!(request))
            .await
            .map_err(provider_error)
    }

    pub async fn provider_subscription_cancel(
        &self,
        request: SubscriptionCancel,
    ) -> Result<(), ClientError> {
        self.post::<serde_json::Value>("api/v1/providers/subscription/cancel", json!(request))
            .await
            .map(|_| ())
            .map_err(provider_error)
    }

    pub async fn provider_release_hosts(&self) -> Result<NativeReleaseReport, ClientError> {
        self.post("api/v1/providers/release-idle-hosts", json!({}))
            .await
            .map_err(provider_error)
    }
}

impl WorkspaceClient {
    pub async fn provider_catalog(&self) -> Result<ProviderCatalog, ClientError> {
        match self {
            Self::Remote(client) => client.provider_catalog().await,
            #[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
            Self::Local(client) => client
                .node_owner()
                .provider_catalog()
                .await
                .map_err(Into::into),
        }
    }

    pub async fn provider_mutate(
        &self,
        request: ProviderMutation,
    ) -> Result<ProviderReceipt, ClientError> {
        match self {
            Self::Remote(client) => client.provider_mutate(request).await,
            #[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
            Self::Local(client) => client
                .node_owner()
                .provider_mutate(request)
                .await
                .map_err(Into::into),
        }
    }

    pub async fn provider_extension_install(
        &self,
        request: ProviderExtensionInstall,
    ) -> Result<ProviderExtensionStatus, ClientError> {
        match self {
            Self::Remote(client) => client.provider_extension_install(request).await,
            #[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
            Self::Local(client) => client
                .node_owner()
                .provider_extension_install(request)
                .await
                .map_err(Into::into),
        }
    }

    pub async fn provider_subscription_start(
        &self,
        request: SubscriptionStart,
    ) -> Result<SubscriptionChallenge, ClientError> {
        match self {
            Self::Remote(client) => client.provider_subscription_start(request).await,
            #[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
            Self::Local(client) => client
                .node_owner()
                .provider_subscription_start(request)
                .await
                .map_err(Into::into),
        }
    }

    pub async fn provider_subscription_exchange(
        &self,
        request: SubscriptionExchange,
    ) -> Result<ProviderReceipt, ClientError> {
        match self {
            Self::Remote(client) => client.provider_subscription_exchange(request).await,
            #[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
            Self::Local(client) => client
                .node_owner()
                .provider_subscription_exchange(request)
                .await
                .map_err(Into::into),
        }
    }

    pub async fn provider_subscription_cancel(
        &self,
        request: SubscriptionCancel,
    ) -> Result<(), ClientError> {
        match self {
            Self::Remote(client) => client.provider_subscription_cancel(request).await,
            #[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
            Self::Local(client) => {
                client
                    .node_owner()
                    .provider_subscription_cancel(request)
                    .await;
                Ok(())
            }
        }
    }

    pub async fn provider_release_hosts(&self) -> Result<NativeReleaseReport, ClientError> {
        match self {
            Self::Remote(client) => client.provider_release_hosts().await,
            #[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
            Self::Local(client) => client
                .node_owner()
                .provider_release_hosts()
                .await
                .map_err(Into::into),
        }
    }
}
