//! Native resource/authoring wire adapter; authority remains at the node.
use crate::{ClientError, WorkClient, WorkspaceClient};
use serde_json::{Value, json};
#[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
use work_core::api::PortalApi;

impl WorkspaceClient {
    #[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
    pub async fn install_local_plugin_resources(
        &self,
        bytes: Vec<u8>,
        host_version: &str,
    ) -> Result<Vec<work_plugin_api::PluginResourceResult>, ClientError> {
        match self {
            Self::Remote(client) if client.is_local_control() => {
                let response = crate::authenticated(
                    client
                        .http
                        .post(client.url("api/v1/local/plugins")?)
                        .header("x-rpi-web", "1")
                        .header(reqwest::header::CONTENT_TYPE, "application/x-tar")
                        .query(&[("workVersion", host_version)])
                        .body(bytes),
                    client.bearer_token.as_deref(),
                )
                .send()
                .await?;
                client.decode(response).await
            }
            Self::Local(client) => {
                let host_version = host_version.to_owned();
                let archive = tokio::task::spawn_blocking(move || {
                    work_plugin_api::Archive::parse(&bytes, &host_version)
                })
                .await
                .map_err(|error| ClientError::ProtocolMismatch(error.to_string()))?
                .map_err(ClientError::ProtocolMismatch)?;
                client
                    .node_owner()
                    .install_local_plugin_resources(std::sync::Arc::new(archive))
                    .await
                    .map_err(Into::into)
            }
            Self::Remote(_) => Err(crate::unsupported(
                "install plugin archives",
                "local control required",
            )),
        }
    }

    pub async fn portal_packages(
        &self,
        query: work_core::api::PortalQuery,
    ) -> Result<work_core::api::PortalCatalog, ClientError> {
        match self {
            Self::Remote(client) => client.portal_packages(query).await,
            #[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
            Self::Local(client) => PortalApi::catalog(client.node_owner().as_ref(), query)
                .await
                .map_err(Into::into),
        }
    }

    pub async fn portal_install(
        &self,
        project: &str,
        request: work_core::api::PortalInstall,
    ) -> Result<work_core::api::PortalInstallReceipt, ClientError> {
        match self {
            Self::Remote(client) => client.portal_install(project, request).await,
            #[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
            Self::Local(client) => {
                PortalApi::install(client.node_owner().as_ref(), Some(project), request)
                    .await
                    .map_err(Into::into)
            }
        }
    }

    pub async fn portal_install_global(
        &self,
        request: work_core::api::PortalInstall,
    ) -> Result<work_core::api::PortalInstallReceipt, ClientError> {
        match self {
            Self::Remote(client) => client.post("api/v1/portal/install", json!(request)).await,
            #[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
            Self::Local(client) => PortalApi::install(client.node_owner().as_ref(), None, request)
                .await
                .map_err(Into::into),
        }
    }

    pub async fn portal_install_cancellable(
        &self,
        project: Option<&str>,
        request: work_core::api::PortalInstall,
        download: &str,
    ) -> Result<Option<work_core::api::PortalInstallReceipt>, ClientError> {
        match self {
            Self::Remote(client) => {
                let result = client
                    .post(
                        &format!("api/v1/portal/downloads/{download}"),
                        json!({"project":project,"request":request}),
                    )
                    .await;
                if !matches!(&result, Err(ClientError::Api { status, message }) if *status == reqwest::StatusCode::NOT_FOUND && message == "unknown API endpoint")
                {
                    return result;
                }
                match project {
                    Some(project) => self.portal_install(project, request).await.map(Some),
                    None => self.portal_install_global(request).await.map(Some),
                }
            }
            #[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
            Self::Local(client) => PortalApi::start_download(
                client.node_owner().as_ref(),
                project,
                request,
                download,
                "local",
            )
            .await
            .map_err(Into::into),
        }
    }

    pub async fn cancel_portal_download(
        &self,
        download: &str,
    ) -> Result<work_core::api::PortalDownloadCancel, ClientError> {
        match self {
            Self::Remote(client) => {
                client
                    .post(
                        &format!("api/v1/portal/downloads/{download}/cancel"),
                        json!({}),
                    )
                    .await
            }
            #[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
            Self::Local(client) => {
                PortalApi::cancel_download(client.node_owner().as_ref(), download, "local")
                    .map_err(Into::into)
            }
        }
    }

    pub async fn native_global_catalog(
        &self,
    ) -> Result<work_core::api::NativeCatalog, ClientError> {
        match self {
            Self::Remote(client) => client.get("api/v1/native-resources").await,
            #[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
            Self::Local(client) => client
                .node_owner()
                .native_global_catalog()
                .await
                .map_err(Into::into),
        }
    }

    pub async fn native_catalog_at(
        &self,
        project: Option<&str>,
    ) -> Result<work_core::api::NativeCatalog, ClientError> {
        match project {
            Some(project) => self.native_catalog(project).await,
            None => self.native_global_catalog().await,
        }
    }

    pub async fn native_global_resource_references(
        &self,
        reference: &str,
    ) -> Result<work_core::api::NativeResourceReferences, ClientError> {
        match self {
            Self::Remote(client) => {
                client
                    .get(&format!("api/v1/native-resources/{reference}/references"))
                    .await
            }
            #[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
            Self::Local(client) => client
                .node_owner()
                .native_global_resource_references(reference)
                .await
                .map_err(Into::into),
        }
    }

    pub async fn native_manage_at(
        &self,
        project: Option<&str>,
        request: work_core::api::NativeManagement,
    ) -> Result<work_core::api::NativeReceipt, ClientError> {
        if let Some(project) = project {
            return self.native_manage(project, request).await;
        }
        match self {
            Self::Remote(client) => client.post("api/v1/native-resources", json!(request)).await,
            #[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
            Self::Local(client) => client
                .node_owner()
                .native_manage_global(request)
                .await
                .map_err(Into::into),
        }
    }

    pub async fn native_session_resources(
        &self,
        session: &str,
    ) -> Result<work_core::api::NativeSessionResources, ClientError> {
        match self {
            Self::Remote(client) => client.native_session_resources(session).await,
            #[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
            Self::Local(client) => client
                .node_owner()
                .native_session_resources(session)
                .await
                .map_err(Into::into),
        }
    }

    pub async fn native_apply(
        &self,
        session: &str,
        request: work_core::api::NativeApply,
    ) -> Result<work_core::api::NativeOperation, ClientError> {
        match self {
            Self::Remote(client) => client.native_apply(session, request).await,
            #[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
            Self::Local(client) => client
                .node_owner()
                .native_apply(session, request)
                .await
                .map_err(Into::into),
        }
    }

    pub async fn native_catalog(
        &self,
        project: &str,
    ) -> Result<work_core::api::NativeCatalog, ClientError> {
        match self {
            Self::Remote(client) => client.native_catalog(project).await,
            #[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
            Self::Local(client) => client
                .node_owner()
                .native_catalog(project)
                .await
                .map_err(Into::into),
        }
    }

    pub async fn native_resource_references(
        &self,
        project: &str,
        reference: &str,
    ) -> Result<work_core::api::NativeResourceReferences, ClientError> {
        match self {
            Self::Remote(client) => client.native_resource_references(project, reference).await,
            #[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
            Self::Local(client) => client
                .node_owner()
                .native_resource_references(project, reference)
                .await
                .map_err(Into::into),
        }
    }

    pub async fn native_project_resources(
        &self,
        project: &str,
    ) -> Result<work_core::api::NativeProjectResources, ClientError> {
        match self {
            Self::Remote(client) => client.native_project_resources(project).await,
            #[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
            Self::Local(client) => client
                .node_owner()
                .native_project_resources(project)
                .await
                .map_err(Into::into),
        }
    }

    pub async fn native_apply_project(
        &self,
        project: &str,
        request: work_core::api::NativeApply,
    ) -> Result<work_core::api::NativeOperation, ClientError> {
        match self {
            Self::Remote(client) => client.native_apply_project(project, request).await,
            #[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
            Self::Local(client) => client
                .node_owner()
                .native_apply_project(project, request)
                .await
                .map_err(Into::into),
        }
    }

    pub async fn native_create(
        &self,
        project: &str,
        request: work_core::api::NativeCreate,
    ) -> Result<String, ClientError> {
        match self {
            Self::Remote(client) => client.native_create(project, request).await,
            #[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
            Self::Local(client) => client
                .node_owner()
                .native_create(project, request)
                .await
                .map_err(Into::into),
        }
    }

    pub async fn native_manage(
        &self,
        project: &str,
        request: work_core::api::NativeManagement,
    ) -> Result<work_core::api::NativeReceipt, ClientError> {
        match self {
            Self::Remote(client) => client.native_manage(project, request).await,
            #[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
            Self::Local(client) => client
                .node_owner()
                .native_manage(project, request)
                .await
                .map_err(Into::into),
        }
    }
}

impl WorkClient {
    pub async fn package_catalog(
        &self,
        project: &str,
    ) -> Result<work_core::api::PackageCatalog, ClientError> {
        self.get(&format!("api/v1/projects/{project}/packages"))
            .await
    }
    pub async fn package_bundle(
        &self,
        project: &str,
        package: work_core::api::PackageRef,
    ) -> Result<work_core::api::PackageBundle, ClientError> {
        self.post(
            &format!("api/v1/projects/{project}/packages/bundle"),
            json!(package),
        )
        .await
    }
    pub async fn package_acquire(
        &self,
        project: &str,
        package: work_core::api::PackageRef,
    ) -> Result<work_core::api::PackageAcquisition, ClientError> {
        self.post(
            &format!("api/v1/projects/{project}/packages/acquire"),
            json!(package),
        )
        .await
    }
    pub async fn package_install(
        &self,
        project: &str,
        request: work_core::api::PackageInstall,
    ) -> Result<work_core::api::NativeReceipt, ClientError> {
        self.post(
            &format!("api/v1/projects/{project}/packages/install"),
            json!(request),
        )
        .await
    }
    /// Public discovery is performed by the same execution-node owner on all clients.
    pub async fn portal_packages(
        &self,
        filters: work_core::api::PortalQuery,
    ) -> Result<work_core::api::PortalCatalog, ClientError> {
        let values = serde_json::to_value(filters)
            .map_err(|_| ClientError::Protocol("invalid portal filters".into()))?;
        let query = {
            let mut serializer = url::form_urlencoded::Serializer::new(String::new());
            for (key, value) in values
                .as_object()
                .ok_or_else(|| ClientError::Protocol("invalid portal filter object".into()))?
            {
                let text = value
                    .as_str()
                    .map_or_else(|| value.to_string(), str::to_owned);
                serializer.append_pair(key, &text);
            }
            serializer.finish()
        };
        self.get(&format!("api/v1/portal/packages?{query}")).await
    }
    pub async fn portal_install(
        &self,
        project: &str,
        request: work_core::api::PortalInstall,
    ) -> Result<work_core::api::PortalInstallReceipt, ClientError> {
        self.post(
            &format!("api/v1/projects/{project}/portal/install"),
            json!(request),
        )
        .await
    }
    pub async fn native_catalog(
        &self,
        project: &str,
    ) -> Result<work_core::api::NativeCatalog, ClientError> {
        self.get(&format!("api/v1/projects/{project}/native-resources"))
            .await
    }
    pub async fn native_resource_references(
        &self,
        project: &str,
        reference: &str,
    ) -> Result<work_core::api::NativeResourceReferences, ClientError> {
        self.get(&format!(
            "api/v1/projects/{project}/native-resources/{reference}/references"
        ))
        .await
    }

    pub async fn native_project_resources(
        &self,
        project: &str,
    ) -> Result<work_core::api::NativeProjectResources, ClientError> {
        self.get(&format!("api/v1/projects/{project}/native-resource-config"))
            .await
    }
    pub async fn native_apply_project(
        &self,
        project: &str,
        request: work_core::api::NativeApply,
    ) -> Result<work_core::api::NativeOperation, ClientError> {
        self.post(
            &format!("api/v1/projects/{project}/native-resource-config"),
            json!(request),
        )
        .await
    }
    pub async fn native_manage(
        &self,
        project: &str,
        request: work_core::api::NativeManagement,
    ) -> Result<work_core::api::NativeReceipt, ClientError> {
        self.post(
            &format!("api/v1/projects/{project}/native-resources"),
            json!(request),
        )
        .await
    }
    pub async fn native_session_resources(
        &self,
        id: &str,
    ) -> Result<work_core::api::NativeSessionResources, ClientError> {
        self.get_url(self.session_url(id, &["resources"])?).await
    }
    pub async fn native_apply(
        &self,
        id: &str,
        request: work_core::api::NativeApply,
    ) -> Result<work_core::api::NativeOperation, ClientError> {
        self.post_url(self.session_url(id, &["resources"])?, json!(request))
            .await
    }
    pub async fn native_create(
        &self,
        project: &str,
        request: work_core::api::NativeCreate,
    ) -> Result<String, ClientError> {
        self.post::<Value>(
            &format!("api/v1/projects/{project}/resource-sessions"),
            json!(request),
        )
        .await
        .and_then(|v| {
            v["sessionId"]
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| ClientError::Protocol("missing created session identity".into()))
        })
    }
    pub async fn native_release(
        &self,
        project: &str,
        scope: work_core::api::NativeScope,
    ) -> Result<work_core::api::NativeReleaseReport, ClientError> {
        self.post(
            &format!("api/v1/projects/{project}/release-idle-resource-hosts"),
            json!({"scope":scope}),
        )
        .await
    }
    pub async fn native_saved_history(
        &self,
        id: &str,
        cursor: Option<String>,
    ) -> Result<Value, ClientError> {
        self.post_url(
            self.session_url(id, &["saved-resource-history"])?,
            json!({"cursor":cursor}),
        )
        .await
    }
    pub async fn authoring(
        &self,
        project: &str,
        request: work_core::api::AuthoringRequest,
    ) -> Result<work_core::api::AuthoringState, ClientError> {
        self.post(
            &format!("api/v1/projects/{project}/authoring"),
            json!(request),
        )
        .await
    }
}
