//! Remote-access panel and action protocol. Runtime ownership stays with the
//! supplied node. Custom UI is packaged independently of the client renderer.
use std::collections::BTreeMap;
use work_component_api::{Action, Bundle, Manifest, Panel};
pub fn bundle() -> Result<Bundle, String> {
    Bundle::new(
        Manifest {
            schema_version: 1,
            runtime: None,
            id: "rpi-http".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            title: "远程访问".into(),
            description: "让其他设备访问当前节点，共享已有工作空间和任务。".into(),
            panels: vec![Panel {
                id: "remote-access".into(),
                title: "远程访问".into(),
                slot: "settings".into(),
                entry: "index.html".into(),
                protocol: 1,
            }],
            actions: BTreeMap::from([
                (
                    "status".into(),
                    Action {
                        capability: "node.sharing.read".into(),
                        local_only: false,
                    },
                ),
                (
                    "issue-authorization".into(),
                    Action {
                        capability: "node.sharing.authorize".into(),
                        local_only: true,
                    },
                ),
                (
                    "issue-app-authorization".into(),
                    Action {
                        capability: "node.sharing.authorize-app".into(),
                        local_only: true,
                    },
                ),
                (
                    "begin-two-factor-setup".into(),
                    Action {
                        capability: "node.sharing.two-factor-setup".into(),
                        local_only: true,
                    },
                ),
                (
                    "configure".into(),
                    Action {
                        capability: "node.sharing.configure".into(),
                        local_only: true,
                    },
                ),
                (
                    "set-enabled".into(),
                    Action {
                        capability: "node.sharing.write".into(),
                        local_only: true,
                    },
                ),
                (
                    "set-discovery-enabled".into(),
                    Action {
                        capability: "node.discovery.write".into(),
                        local_only: true,
                    },
                ),
                (
                    "set-web-port".into(),
                    Action {
                        capability: "node.web.port".into(),
                        local_only: true,
                    },
                ),
                (
                    "set-web-enabled".into(),
                    Action {
                        capability: "node.web.write".into(),
                        local_only: true,
                    },
                ),
            ]),
        },
        BTreeMap::from([("index.html".into(), include_str!("../ui/index.html").into())]),
    )
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Snapshot {
    pub listening: bool,
    pub enabled: bool,
    pub status: String,
    pub warning: String,
    pub public_url: String,
    pub app_url: String,
    pub address: String,
    pub can_configure: bool,
    #[serde(default)]
    pub address_hint: String,
    #[serde(default)]
    pub node_id: String,
    #[serde(default)]
    pub web_hosted: bool,
    #[serde(default)]
    pub web: WebAccess,
    #[serde(default)]
    pub configuration: Option<Configuration>,
    #[serde(default)]
    pub restart_required: bool,
    #[serde(default)]
    pub discovery_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login_code_required: Option<bool>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub relay_available: bool,
    #[serde(default)]
    pub web_port: Option<WebPort>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_public_url: Option<WebPublicUrl>,
}
#[derive(Clone, Default, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebPort {
    pub configured: Option<u16>,
    pub listening: Option<u16>,
    pub overridden: bool,
    pub restart_required: bool,
}
#[derive(Clone, Default, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebPublicUrl {
    pub configured: String,
    pub overridden: bool,
    pub restart_required: bool,
}
#[derive(Clone, Default, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WebAccess {
    pub listening: bool,
    pub enabled: bool,
    pub url: String,
    pub status: String,
}
#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Configuration {
    pub bind: String,
    pub port: u16,
    pub public_url: String,
}
impl Default for Configuration {
    fn default() -> Self {
        Self {
            bind: "0.0.0.0".into(),
            port: 13031,
            public_url: String::new(),
        }
    }
}
// Never derive Debug/Serialize on a request retaining a new password.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Configure {
    pub configuration: Option<Configuration>,
    pub new_password: Option<String>,
    pub login_code_required: Option<bool>,
    pub enrollment_code: Option<String>,
    /// Omitted preserves the setting. An empty string clears the saved domain.
    pub web_public_url: Option<String>,
    /// Omitted preserves the name. An empty string restores the address label.
    pub device_name: Option<String>,
}
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Authorization {
    pub ticket: String,
    pub expires_at: u64,
    pub node_id: String,
}
/// A one-time App ticket bound to the owner's TLS certificate.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileAuthorization {
    pub ticket: String,
    /// Unix epoch seconds.
    pub expires_at: u64,
    pub node_id: String,
    pub cert_sha256: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_relay: bool,
}

#[cfg(not(target_arch = "wasm32"))]
pub trait RemoteAccessOwner: Send + Sync {
    fn snapshot(&self) -> Snapshot;
    fn set_enabled(&self, enabled: bool) -> Result<(), String>;
    fn set_web_enabled(&self, _enabled: bool) -> Result<(), String> {
        Err("当前节点尚未提供独立 Web 访问控制，请升级节点。".into())
    }
    fn set_discovery_enabled(&self, _enabled: bool) -> Result<(), String> {
        Err("节点不支持设置发现权限。".into())
    }
    fn set_web_port(&self, _port: Option<u16>) -> Result<(), String> {
        Err("节点不支持设置 Web 端口。".into())
    }
    fn configure(&self, _request: Configure) -> Result<(), String> {
        Err("Configuration is unavailable".into())
    }
    fn begin_two_factor_setup(&self) -> Result<String, String> {
        Err("节点不支持连接验证码".into())
    }
    fn issue_authorization(&self) -> Result<Authorization, String> {
        Err("Authorization is unavailable".into())
    }
    fn relay_credentials(&self, _revoke: Option<&str>) -> Result<serde_json::Value, String> {
        Err("当前节点不支持 EasyTier 设备凭据管理".into())
    }
    fn issue_app_authorization(
        &self,
        _address: &str,
        _allow_relay: bool,
    ) -> Result<MobileAuthorization, String> {
        Err("App authorization is unavailable".into())
    }
}
#[cfg(not(target_arch = "wasm32"))]
pub fn register(
    host: &work_component_api::host::Host,
    owner: std::sync::Arc<dyn RemoteAccessOwner>,
) -> Result<(), String> {
    let read = owner.clone();
    let authorize = owner.clone();
    let authorize_app = owner.clone();
    let login_code = owner.clone();
    host.register_capability(
        "node.sharing.two-factor-setup",
        true,
        std::sync::Arc::new(move |args, _| {
            if !args.as_object().is_some_and(serde_json::Map::is_empty) {
                return Err("验证码请求参数无效".into());
            }
            Ok(serde_json::Value::String(
                login_code.begin_two_factor_setup()?,
            ))
        }),
    )?;
    let configure = owner.clone();
    let web = owner.clone();
    let discovery = owner.clone();
    host.register_capability(
        "node.discovery.write",
        true,
        std::sync::Arc::new(move |args, _| {
            #[derive(serde::Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Set {
                enabled: bool,
            }
            let request: Set =
                serde_json::from_value(args).map_err(|_| "Expected enabled boolean")?;
            discovery.set_discovery_enabled(request.enabled)?;
            Ok(serde_json::Value::Null)
        }),
    )?;
    let relay = owner.clone();
    host.register_capability(
        "node.easytier.credentials",
        true,
        std::sync::Arc::new(move |args, _| {
            #[derive(serde::Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Request {
                revoke: Option<String>,
            }
            let request: Request =
                serde_json::from_value(args).map_err(|_| "无效的 EasyTier 管理请求")?;
            relay.relay_credentials(request.revoke.as_deref())
        }),
    )?;
    let web_port = owner.clone();
    host.register_capability(
        "node.web.port",
        true,
        std::sync::Arc::new(move |args, _| {
            #[derive(serde::Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Set {
                port: serde_json::Value,
            }
            let request: Set = serde_json::from_value(args).map_err(|_| "Expected port")?;
            let port = serde_json::from_value::<Option<u16>>(request.port)
                .map_err(|_| "无效的 Web 端口")?;
            web_port.set_web_port(port)?;
            Ok(serde_json::Value::Null)
        }),
    )?;
    host.register_capability(
        "node.web.write",
        true,
        std::sync::Arc::new(move |args, local| {
            #[derive(serde::Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Set {
                enabled: bool,
            }
            let request: Set =
                serde_json::from_value(args).map_err(|_| "Expected enabled boolean")?;
            web.set_web_enabled(request.enabled)?;
            let mut snapshot = web.snapshot();
            snapshot.can_configure = local;
            serde_json::to_value(snapshot).map_err(|e| e.to_string())
        }),
    )?;
    host.register_capability(
        "node.sharing.configure",
        true,
        std::sync::Arc::new(move |args, local| {
            let request: Configure =
                serde_json::from_value(args).map_err(|_| "Expected node sharing settings")?;
            configure.configure(request)?;
            let mut snapshot = configure.snapshot();
            snapshot.can_configure = local;
            serde_json::to_value(snapshot)
                .map_err(|_| "Cannot encode listener configuration".into())
        }),
    )?;
    host.register_capability(
        "node.sharing.authorize",
        true,
        std::sync::Arc::new(move |args, _| {
            if !args.as_object().is_some_and(serde_json::Map::is_empty) {
                return Err("Expected empty authorization arguments".into());
            }
            serde_json::to_value(authorize.issue_authorization()?)
                .map_err(|_| "Cannot encode authorization".into())
        }),
    )?;
    host.register_capability(
        "node.sharing.authorize-app",
        true,
        std::sync::Arc::new(move |args, _| {
            #[derive(serde::Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Request {
                address: String,
                #[serde(default, rename = "allowRelay")]
                allow_relay: bool,
            }
            let request: Request =
                serde_json::from_value(args).map_err(|_| "Expected App HTTPS address")?;
            serde_json::to_value(
                authorize_app.issue_app_authorization(&request.address, request.allow_relay)?,
            )
            .map_err(|_| "Cannot encode App authorization".into())
        }),
    )?;
    host.register_capability(
        "node.sharing.read",
        false,
        std::sync::Arc::new(move |args, local| {
            if !args.as_object().is_some_and(serde_json::Map::is_empty) {
                return Err("Expected empty status arguments".into());
            }
            let mut s = read.snapshot();
            s.can_configure = local;
            serde_json::to_value(s).map_err(|e| e.to_string())
        }),
    )?;
    host.register_capability(
        "node.sharing.write",
        true,
        std::sync::Arc::new(move |args, local| {
            #[derive(serde::Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Set {
                enabled: bool,
            }
            let request: Set =
                serde_json::from_value(args).map_err(|_| "Expected enabled boolean")?;
            owner.set_enabled(request.enabled)?;
            let mut s = owner.snapshot();
            s.can_configure = local;
            serde_json::to_value(s).map_err(|e| e.to_string())
        }),
    )?;
    host.register_builtin(bundle()?)
}
