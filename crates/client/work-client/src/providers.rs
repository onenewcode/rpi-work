//! Provider wire adapters. Configuration authority remains with the node owner.
use crate::{ClientError, WorkClient, WorkspaceClient};
use serde_json::json;
use work_core::api::{
    NativeKind, NativeReleaseReport, NativeScope, ProviderCatalog, ProviderExtensionInstall,
    ProviderExtensionStatus, ProviderMutation, ProviderReceipt, SubscriptionCancel,
    SubscriptionChallenge, SubscriptionExchange, SubscriptionStart,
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
    pub async fn provider_available(&self) -> Result<Vec<String>, ClientError> {
        self.get("api/v1/providers/available").await
    }

    pub async fn provider_catalog(&self) -> Result<ProviderCatalog, ClientError> {
        self.get("api/v1/providers").await
    }

    pub async fn provider_mutate(
        &self,
        request: ProviderMutation,
    ) -> Result<ProviderReceipt, ClientError> {
        self.post("api/v1/providers", json!(request))
            .await
            .map_err(provider_error)
    }

    /// `None` means an older node has no project catalog to check.
    pub async fn provider_extension_installed(&self) -> Result<Option<bool>, ClientError> {
        const NAME: &str = "rpi-providers";

        #[derive(serde::Deserialize)]
        struct Response {
            installed: bool,
        }
        match self
            .get::<Response>("api/v1/providers/install-extension")
            .await
        {
            Ok(status) => return Ok(Some(status.installed)),
            Err(ClientError::Api { status, .. }) if matches!(status.as_u16(), 404 | 405) => {}
            Err(error) => return Err(provider_error(error)),
        }

        // The global entries in a project's native catalog are node-wide.
        let Some(project) = self
            .projects()
            .await
            .map_err(provider_error)?
            .into_iter()
            .next()
        else {
            return Ok(None);
        };
        let catalog = match self.native_catalog(&project.id).await {
            Ok(catalog) => catalog,
            Err(ClientError::Api { status, .. }) if matches!(status.as_u16(), 404 | 405) => {
                return Ok(None);
            }
            Err(error) => return Err(provider_error(error)),
        };
        Ok(Some(catalog.resources.iter().any(|entry| {
            entry.scope == NativeScope::Global
                && entry.kind == NativeKind::Extension
                && entry.facts["installed"] == true
                && (entry.name == NAME || entry.facts["uninstallPackage"] == NAME)
        })))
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
    pub async fn provider_available(&self) -> Result<Vec<String>, ClientError> {
        match self {
            Self::Remote(client) => client.provider_available().await,
            #[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
            Self::Local(client) => client
                .node_owner()
                .provider_available()
                .await
                .map_err(Into::into),
        }
    }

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

    pub async fn provider_extension_installed(&self) -> Result<Option<bool>, ClientError> {
        match self {
            Self::Remote(client) => client.provider_extension_installed().await,
            #[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
            Self::Local(client) => client
                .node_owner()
                .provider_extension_installed()
                .await
                .map(Some)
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
