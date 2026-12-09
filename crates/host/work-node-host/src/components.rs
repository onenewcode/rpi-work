//! Bind a component to the existing owner; UI and action semantics live in its package.
use std::sync::Arc;
use work_node_runtime::workspace::LocalWorkspace;
struct RemoteAccess;
impl work_http_component::RemoteAccessOwner for RemoteAccess {
    fn snapshot(&self) -> work_http_component::Snapshot {
        let s = crate::http::sharing();
        let (configuration, restart_required) = crate::http::configuration();
        work_http_component::Snapshot {
            listening: s.listening,
            enabled: s.enabled,
            status: s.status,
            warning: s.warning,
            public_url: s.public_url,
            app_url: s.app_url,
            address: s.address,
            can_configure: false,
            address_hint: s.address_hint,
            node_id: s.node_id,
            web_hosted: s.web_hosted,
            web: s.web,
            configuration,
            restart_required,
            discovery_enabled: s.discovery_enabled,
            device_name: s.device_name,
            login_code_required: s.login_code_required,
            relay_available: s.relay_available,
            web_port: s.web_port,
            web_public_url: s.web_public_url,
        }
    }
    fn set_enabled(&self, enabled: bool) -> Result<(), String> {
        crate::http::set_shared(enabled).map(|_| ())
    }
    fn set_web_enabled(&self, enabled: bool) -> Result<(), String> {
        crate::http::set_web_enabled(enabled).map(|_| ())
    }
    fn set_discovery_enabled(&self, enabled: bool) -> Result<(), String> {
        crate::http::set_discovery_enabled(enabled)
    }
    fn set_web_port(&self, port: Option<u16>) -> Result<(), String> {
        crate::http::set_web_port(port)
    }
    fn configure(&self, request: work_http_component::Configure) -> Result<(), String> {
        crate::http::configure(request)
    }
    fn begin_two_factor_setup(&self) -> Result<String, String> {
        crate::http::begin_two_factor_setup()
    }
    fn issue_authorization(&self) -> Result<work_http_component::Authorization, String> {
        let grant = crate::http::issue_qr_authorization()?;
        Ok(work_http_component::Authorization {
            ticket: grant.ticket,
            expires_at: grant.expires_at,
            node_id: grant.node_id,
        })
    }
    fn relay_credentials(&self, revoke: Option<&str>) -> Result<serde_json::Value, String> {
        crate::http::relay_credentials(revoke)
    }
    fn issue_app_authorization(
        &self,
        address: &str,
        allow_relay: bool,
    ) -> Result<work_http_component::MobileAuthorization, String> {
        crate::http::issue_mobile_authorization_with_relay(address, allow_relay)
    }
}
pub(crate) fn register(client: &Arc<LocalWorkspace>) -> Result<(), String> {
    work_http_component::register(client.component_host(), Arc::new(RemoteAccess))
}
