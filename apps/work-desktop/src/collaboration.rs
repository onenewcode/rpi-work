//! The connected node and credential-free nearby discovery.

use std::time::Duration;

use gpui::{
    Animation, AnimationExt, App, ClipboardItem, Context, CursorStyle, Div, Entity, FocusHandle,
    Focusable, FontWeight, SharedString, Stateful, Task, Window, WindowHandle, div, prelude::*, px,
};
use gpui_component::input::{Input, InputEvent, InputState};
use work_host::node_client::{self, DiscoveredNode};
use work_viewmodel::connection::normalize_address;

use super::{Shell, feature_entries::WEB_PACKAGE, node_share::Qr};
use crate::data::{AbortRead, Node};
use crate::icons::{icon, remote_node_icon};

const WEB_INSTALL: &str = "rpi install rpi-web";
const WEB_GUIDE: &str = "https://github.com/pi-rust/rpi-extension/tree/main/packages/rpi-web";

#[derive(Default)]
pub(super) struct Panel {
    connections: Option<ConnectionList>,
    pub(super) remote_online: bool,
    health_poll: Option<Task<()>>,
    discovery: Option<Task<()>>,
    relay_pending: Option<Task<()>>,
    relay_devices: Option<Result<Vec<String>, String>>,
    nearby: Option<Result<Vec<DiscoveredNode>, String>>,
    client_check: Option<Task<()>>,
    client_ready: bool,
    client_installed: bool,
    client_install: Option<Task<()>>,
    client_install_error: Option<String>,
    copied: Option<String>,
    local: Option<work_host::http::Sharing>,
    local_pending: Option<Task<()>>,
    setup_pending: Option<Task<()>>,
    setup_result: Option<Result<(), String>>,
    local_error: Option<String>,
    modal: Option<(Modal, FocusHandle)>,
    port_notice: Option<String>,
    sharing_settings_result: Option<Result<&'static str, String>>,
    sharing_settings_notice: Option<&'static str>,
    web_domain_input: Option<Entity<InputState>>,
    device_name_input: Option<Entity<InputState>>,
    login_code_required: Option<bool>,
    authenticator_setup: Option<AuthenticatorSetup>,
    enrollment_code: Option<Entity<InputState>>,
    login_code_task: Option<Task<()>>,
    enrollment_expiry: Option<Task<()>>,
}

struct AuthenticatorSetup {
    qr: Qr,
    uri: String,
    key: String,
    copied: Option<AuthenticatorField>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AuthenticatorField {
    Key,
    Uri,
}

impl AuthenticatorSetup {
    fn new(uri: String) -> Result<Self, String> {
        let invalid = "本机节点返回了无效的验证器配置";
        let url = reqwest::Url::parse(&uri).map_err(|_| invalid)?;
        let key = url
            .query_pairs()
            .find(|(name, _)| name == "secret")
            .map(|(_, key)| key.into_owned())
            .filter(|key| {
                !key.is_empty()
                    && key
                        .bytes()
                        .all(|byte| matches!(byte, b'A'..=b'Z' | b'2'..=b'7'))
            })
            .ok_or(invalid)?;
        let qr = Qr::encode(&uri).map_err(|_| "无法生成验证器二维码")?;
        Ok(Self {
            qr,
            uri,
            key,
            copied: None,
        })
    }

    fn value(&self, field: AuthenticatorField) -> &str {
        match field {
            AuthenticatorField::Key => &self.key,
            AuthenticatorField::Uri => &self.uri,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ConnectionList {
    Recent,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Modal {
    Web,
    SharingPassword,
    DeviceName,
}

pub(super) struct OpenNode {
    pub(super) window: WindowHandle<gpui_component::Root>,
    pub(super) local: bool,
    online: bool,
    pub(super) address: Option<String>,
    identity: Option<String>,
}

fn matches_node(
    address: &str,
    identity: Option<&str>,
    other_address: Option<&str>,
    other_identity: Option<&str>,
) -> bool {
    match (identity, other_identity) {
        (Some(identity), Some(other)) => identity == other,
        _ => other_address == Some(address),
    }
}

fn web_domain_origin(value: &str) -> Result<String, String> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(String::new());
    }
    let origin = if value.contains("://") {
        value.to_owned()
    } else {
        format!("https://{value}")
    };
    if origin.len() > 2048
        || origin
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return Err("Web 公网地址过长或包含无效字符。".into());
    }
    let (url, authority) = work_host::http::public_address(&origin)?;
    if !url.starts_with("https://") || authority.ends_with(":0") {
        return Err("Web 公网地址必须使用 HTTPS 和有效端口。".into());
    }
    Ok(url)
}

fn app_authorization_target(sharing: &work_host::http::Sharing) -> Option<(String, &str)> {
    if !sharing.listening || !sharing.enabled {
        return None;
    }
    let address = normalize_address(&sharing.app_url, true).ok()?;
    let node_id = sharing.node_id.as_str();
    (address.starts_with("https://")
        && !node_id.trim().is_empty()
        && !node_id.chars().any(char::is_control))
    .then_some((address, node_id))
}

pub(super) fn other_nodes(window: &Window, cx: &App) -> Vec<OpenNode> {
    let mut nodes = cx
        .windows()
        .into_iter()
        .filter(|handle| *handle != window.window_handle())
        .filter_map(|handle| {
            let window = handle.downcast::<gpui_component::Root>()?;
            let view = crate::workbench(window.read(cx).ok()?)?;
            let shell = view.read(cx);
            let local = shell.node.as_ref()?.is_local();
            Some(OpenNode {
                window,
                local,
                online: shell.collaboration.remote_online,
                address: shell.collaboration_address(),
                identity: shell.collaboration_identity().map(str::to_owned),
            })
        })
        .collect::<Vec<_>>();
    nodes.sort_by(|a, b| (!a.local, &a.address).cmp(&(!b.local, &b.address)));
    nodes
}

pub(super) fn find_open_node(
    address: &str,
    identity: Option<&str>,
    window: &Window,
    cx: &App,
) -> Option<WindowHandle<gpui_component::Root>> {
    other_nodes(window, cx)
        .into_iter()
        .find(|node| {
            matches_node(
                address,
                identity,
                node.address.as_deref(),
                node.identity.as_deref(),
            )
        })
        .map(|node| node.window)
}

impl Shell {
    pub(super) fn start_remote_health(&mut self, cx: &mut Context<Self>) {
        if self.node.as_ref().is_none_or(Node::is_local) {
            return;
        }
        self.collaboration.remote_online = true;
        let background = cx.background_executor().clone();
        self.collaboration.health_poll = Some(cx.spawn(async move |this, cx| {
            loop {
                background.timer(Duration::from_secs(10)).await;
                let Ok(Some(read)) = this.update(cx, |shell, _| {
                    shell.node.as_ref().map(Node::read_remote_health)
                }) else {
                    break;
                };
                let abort = AbortRead(read.abort_handle());
                let online = read.await.unwrap_or(false);
                drop(abort);
                let result = this.update(cx, |shell, cx| {
                    if shell.collaboration.remote_online != online {
                        shell.collaboration.remote_online = online;
                        cx.notify();
                        cx.defer(|cx| {
                            for handle in cx
                                .windows()
                                .into_iter()
                                .filter_map(|handle| handle.downcast::<gpui_component::Root>())
                            {
                                if handle
                                    .read(cx)
                                    .ok()
                                    .and_then(crate::workbench)
                                    .is_some_and(|view| view.read(cx).settings.open)
                                {
                                    let _ = handle.update(cx, |_, window, _| window.refresh());
                                }
                            }
                        });
                    }
                });
                if result.is_err() {
                    break;
                }
            }
        }));
    }

    pub(super) fn remote_health_label(&self, online: bool) -> &'static str {
        if online {
            self.tr("在线", "Online")
        } else {
            self.tr("离线", "Offline")
        }
    }

    pub(super) fn is_current_node(&self, address: &str, identity: Option<&str>) -> bool {
        self.node.is_some()
            && matches_node(
                address,
                identity,
                self.collaboration_address().as_deref(),
                self.collaboration_identity(),
            )
    }

    pub(crate) fn collaboration_activated(&mut self, cx: &mut Context<Self>) {
        if self.collaboration_settings_open() {
            self.check_node_client(cx);
        }
        if self.settings.open {
            self.read_connection_history();
            cx.notify();
        }
    }

    pub(super) fn refresh_local_sharing(
        &mut self,
        change: Option<(&'static str, bool)>,
        cx: &mut Context<Self>,
    ) {
        let Some(node) = self.node.as_ref().filter(|node| node.is_local()) else {
            return;
        };
        if self.local_node_unavailable()
            || self.collaboration.local_pending.is_some()
            || (change.is_some_and(|(capability, _)| capability != "node.web.write")
                && !self.local_collaboration_enabled())
        {
            return;
        }
        self.collaboration.local_error = None;
        let result = node.local_sharing(change);
        self.collaboration.local_pending = Some(cx.spawn(async move |this, cx| {
            let result = result.await;
            let _ = this.update(cx, |shell, cx| {
                let initialize_port = shell.editing_web_port()
                    && shell
                        .collaboration
                        .local
                        .as_ref()
                        .is_none_or(|sharing| sharing.web_port.is_none());
                let panel = &mut shell.collaboration;
                panel.local_pending = None;
                match result {
                    Ok((sharing, error)) => {
                        if initialize_port
                            && let Some(port) = sharing
                                .web_port
                                .as_ref()
                                .and_then(|status| status.configured)
                        {
                            shell.search.buffer.replace(None, &port.to_string());
                        }
                        panel.local = Some(sharing);
                        panel.local_error = error;
                    }
                    Err(error) => panel.local_error = Some(error.to_string()),
                }
                #[cfg(target_os = "macos")]
                shell.background_sharing_loaded(cx);
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn collaboration_address(&self) -> Option<String> {
        if self.node.as_ref()?.is_local() {
            let sharing = self
                .collaboration
                .local
                .as_ref()
                .filter(|sharing| sharing.enabled)?;
            normalize_address(&sharing.public_url, true).ok()
        } else {
            normalize_address(&self.snapshot.node, false).ok()
        }
    }

    pub(super) fn relay_available(&self) -> bool {
        self.local_access()
            .is_ok_and(|sharing| sharing.enabled && sharing.relay_available)
    }

    pub(super) fn app_authorization_target(&self) -> Option<(String, &str)> {
        if !self.node.as_ref()?.is_local()
            || !self.local_collaboration_enabled()
            || self.collaboration.local_pending.is_some()
        {
            return None;
        }
        app_authorization_target(self.collaboration.local.as_ref()?)
    }

    pub(super) fn collaboration_identity(&self) -> Option<&str> {
        if self.node.as_ref()?.is_local() {
            let identity = &self.collaboration.local.as_ref()?.node_id;
            (!identity.is_empty() && !identity.chars().any(char::is_control))
                .then_some(identity.as_str())
        } else {
            self.snapshot
                .node_id
                .as_deref()
                .filter(|id| !id.is_empty() && !id.chars().any(char::is_control))
        }
    }

    pub(super) fn stop_nearby_discovery(&mut self) {
        self.collaboration.discovery = None;
        self.collaboration.nearby = None;
    }

    fn local_access(&self) -> Result<&work_host::http::Sharing, &str> {
        if self.local_node_unavailable() {
            return Err(self.tr("重连本机节点后可用。", "Reconnect the local node first."));
        }
        match self.node.as_ref() {
            None => {
                return Err(self.tr("打开本机工作台后可用。", "Open the local workbench first."));
            }
            Some(node) if !node.is_local() => {
                return Err(self.tr(
                    "请在该节点所属的电脑上管理访问权限。",
                    "Manage access on the computer that hosts this node.",
                ));
            }
            Some(_) => (),
        }
        if let Some(sharing) = self.collaboration.local.as_ref() {
            Ok(sharing)
        } else if self.collaboration.local_pending.is_some() {
            Err(self.tr("正在读取本机访问状态…", "Checking local access…"))
        } else {
            Err(self.tr(
                "本机访问状态未知，请刷新状态。",
                "Local access status is unknown. Refresh status to check again.",
            ))
        }
    }

    fn sharing_access(&self) -> Result<bool, &str> {
        let sharing = self.local_access();
        if self.node.as_ref().is_some_and(Node::is_local)
            && !self.local_node_unavailable()
            && !self.local_collaboration_enabled()
        {
            return Err(self.tr(
                "需要启用本机协同并重启 WorkrPi。",
                "Enable Local Collaboration and restart WorkrPi first.",
            ));
        }
        let sharing = sharing?;
        if sharing.listening {
            Ok(sharing.enabled)
        } else if sharing.status.is_empty() {
            Err(self.tr(
                "本机协同入口未就绪。",
                "The local collaboration endpoint is unavailable.",
            ))
        } else {
            Err(&sharing.status)
        }
    }

    fn web_access(&self) -> Result<bool, &str> {
        let sharing = self.local_access()?;
        if sharing.web.listening {
            Ok(sharing.web.enabled)
        } else if !sharing.web.status.is_empty() {
            Err(&sharing.web.status)
        } else {
            Err(self.tr(
                "Work 网页入口未就绪。",
                "The Work web endpoint is unavailable.",
            ))
        }
    }

    fn discovery_access(&self) -> Result<bool, &str> {
        if !self.sharing_access()? {
            return Err(self.tr(
                "请先开启「允许 WorkrPi 连接」。",
                "Turn on Allow WorkrPi Connections first.",
            ));
        }
        self.local_access()?.discovery_enabled.ok_or_else(|| {
            self.tr(
                "当前 rpi-node 未提供局域网发现功能。",
                "The current rpi-node does not provide LAN discovery.",
            )
        })
    }

    fn access_switch(
        &self,
        capability: &'static str,
        state: Result<bool, &str>,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let switch = self.setting_switch(capability, state == Ok(true));
        match state {
            Ok(enabled) if self.collaboration.local_pending.is_none() => {
                switch.on_click(cx.listener(move |shell, _, _, cx| {
                    shell.refresh_local_sharing(Some((capability, !enabled)), cx)
                }))
            }
            state => self.unavailable_control(
                switch,
                state
                    .err()
                    .unwrap_or_else(|| self.tr("正在更新本机访问状态…", "Updating local access…")),
            ),
        }
    }

    fn unavailable_control(&self, button: Stateful<Div>, reason: &str) -> Stateful<Div> {
        self.navigation_tooltip(
            button
                .opacity(0.55)
                .tab_stop(false)
                .cursor(CursorStyle::OperationNotAllowed),
            reason.to_owned(),
        )
    }

    fn prepare_local_collaboration(&mut self, cx: &mut Context<Self>) {
        if self.local_collaboration_enabled()
            || self.collaboration.setup_pending.is_some()
            || self.collaboration.client_install.is_some()
        {
            return;
        }
        self.collaboration.setup_result = None;
        let network = self.download_network().clone();
        let task = cx.background_executor().spawn(async move {
            let path = work_host::setup::runtime_executable()?;
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|error| error.to_string())?;
            runtime.block_on(work_host::setup::prepare_collaboration(&path, &network))
        });
        self.collaboration.setup_pending = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |shell, cx| {
                shell.collaboration.setup_pending = None;
                shell.collaboration.setup_result = Some(result);
                shell.check_node_client(cx);
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn local_collaboration_setup(&self, cx: &Context<Self>) -> Div {
        let palette = self.palette;
        let panel = &self.collaboration;
        let pending = panel.setup_pending.is_some();
        let ready = panel.setup_result.as_ref().is_some_and(Result::is_ok);
        let error = match &panel.setup_result {
            Some(Err(error)) => Some(error.clone()),
            None if !pending => self.local_collaboration_error(),
            _ => None,
        };
        let detail = if ready {
            self.tr(
                "rpi-node 已就绪。重启后可在此管理本机共享和 App 授权。",
                "rpi-node is ready. Restart to manage local sharing and App authorization here.",
            )
        } else if pending {
            self.tr(
                "正在检查或安装 rpi-node…",
                "Checking or installing rpi-node…",
            )
        } else {
            self.tr(
                "启用本机协同并重启 WorkrPi 后，可设置哪些设备能连接本机。",
                "Enable local collaboration and restart WorkrPi to manage incoming connections.",
            )
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(self.text(detail, 13.0, palette.muted))
            .when_some(error, |body, error| {
                body.child(self.bounded_install_error(
                    "collaboration-install-error",
                    self.text(error, 13.0, palette.danger),
                ))
            })
            .when(!pending, |body| {
                let label = if ready {
                    self.tr("重启 WorkrPi", "Restart WorkrPi")
                } else {
                    self.tr("启用本机协同", "Enable Local Collaboration")
                };
                body.child(
                    div().flex().child(
                        self.collaboration_button("enable-local-collaboration", label)
                            .tab_stop(true)
                            .on_click(cx.listener(move |shell, _, _, cx| {
                                if ready {
                                    cx.restart();
                                } else {
                                    shell.prepare_local_collaboration(cx);
                                }
                            })),
                    ),
                )
            })
    }

    pub(super) fn local_sharing_settings(&self, cx: &Context<Self>) -> Div {
        let palette = self.palette;
        let panel = &self.collaboration;
        let local =
            self.node.as_ref().is_some_and(Node::is_local) && !self.local_node_unavailable();
        let needs_setup = local && !self.local_collaboration_enabled();
        let access = self.sharing_access();
        let refresh = self.collaboration_button(
            "refresh-local-sharing",
            self.tr("刷新状态", "Refresh Status"),
        );
        let refresh = if !local || panel.local_pending.is_some() {
            self.unavailable_control(
                refresh,
                access
                    .err()
                    .unwrap_or_else(|| self.tr("正在刷新状态…", "Refreshing status…")),
            )
        } else {
            refresh.on_click(cx.listener(|shell, _, _, cx| shell.refresh_local_sharing(None, cx)))
        };
        let password = self.collaboration_button(
            "set-sharing-password",
            self.tr("共享密码与域名", "Shared Password and Domain"),
        );
        let password = match access {
            Ok(_) if panel.local_pending.is_none() => {
                password.on_click(cx.listener(|shell, _, window, cx| {
                    shell.open_collaboration_modal(Modal::SharingPassword, window, cx);
                }))
            }
            _ => self.unavailable_control(
                password,
                access
                    .err()
                    .unwrap_or_else(|| self.tr("正在更新本机访问状态…", "Updating local access…")),
            ),
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().flex().items_center().justify_between().gap_2()
                .child(self.collaboration_heading(self.tr("其他设备访问本机", "Access from Other Devices")))
                .child(refresh))
            .when(needs_setup, |body| body.child(self.local_collaboration_setup(cx)))
            .child(self.divided_group()
                .child(div().flex().items_center().gap_2()
                    .child(div().flex_1().min_w_0()
                        .child(self.collaboration_heading(self.tr("允许 WorkrPi 连接", "Allow WorkrPi Connections")))
                        .child(self.text(self.tr(
                            "允许其他 WorkrPi 客户端连接本机。",
                            "Allow other WorkrPi clients to connect to this computer.",
                        ), 12.0, palette.muted)))
                    .child(self.access_switch("node.sharing.write", access, cx)))
                .when_some(access.err().or(panel.local_error.as_deref()), |group, reason| {
                    group.child(self.text(reason.to_owned(), 12.0, palette.muted))
                })
                .when_some(self.local_access().ok().filter(|sharing| !sharing.warning.is_empty()), |group, sharing| {
                    group.child(self.text(sharing.warning.clone(), 12.0, palette.danger))
                })
                .child(self.node_sharing_entry(password, access, cx))
                .when_some(panel.sharing_settings_notice, |group, notice| {
                    group.child(self.text(notice, 12.0, palette.muted))
                }))
            .when(self.relay_available(), |body| {
                body.child(self.relay_device_settings(cx))
            })
    }

    fn update_relay_devices(&mut self, revoke: Option<String>, cx: &mut Context<Self>) {
        if self.collaboration.relay_pending.is_some() {
            return;
        }
        let Some(node) = self.node.as_ref().filter(|node| node.is_local()) else {
            return;
        };
        let request = node.relay_credentials(revoke);
        self.collaboration.relay_pending = Some(cx.spawn(async move |this, cx| {
            let devices = request
                .await
                .unwrap_or_else(|_| Err("无法读取异地设备".into()));
            let _ = this.update(cx, |shell, cx| {
                shell.collaboration.relay_pending = None;
                shell.collaboration.relay_devices = Some(devices);
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn relay_device_settings(&self, cx: &Context<Self>) -> Div {
        let busy = self.collaboration.relay_pending.is_some();
        let refresh = if busy {
            self.tr("正在更新…", "Updating…")
        } else {
            self.tr("查看异地设备", "View Remote Devices")
        };
        let mut group = self.divided_group().child(
            self.dialog_button("easytier-list-devices", refresh, !busy, false)
                .when(!busy, |button| {
                    button.on_click(
                        cx.listener(|shell, _, _, cx| shell.update_relay_devices(None, cx)),
                    )
                }),
        );
        if let Some(result) = self.collaboration.relay_devices.as_ref() {
            match result {
                Ok(devices) if devices.is_empty() => {
                    group = group.child(self.text(
                        self.tr("还没有授权异地设备。", "No devices have remote access."),
                        12.0,
                        self.palette.muted,
                    ));
                }
                Ok(devices) => {
                    group = group.children(devices.iter().map(|id| {
                        let credential_id = id.clone();
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(self.text(
                                id.get(..8).unwrap_or(id).to_owned(),
                                12.0,
                                self.palette.text,
                            ))
                            .child(
                                self.dialog_button(
                                    "easytier-revoke-device",
                                    self.tr("撤销异地访问", "Revoke Remote Access"),
                                    !busy,
                                    false,
                                )
                                .id(gpui::SharedString::from(format!("easytier-revoke-{id}")))
                                .when(!busy, |button| {
                                    button.on_click(cx.listener(move |shell, _, _, cx| {
                                        shell.update_relay_devices(Some(credential_id.clone()), cx)
                                    }))
                                }),
                            )
                    }));
                }
                Err(error) => {
                    group = group.child(self.text(error.clone(), 12.0, self.palette.danger));
                }
            }
        }
        group
    }

    fn divided_group(&self) -> Div {
        div()
            .flex()
            .flex_col()
            .gap_2()
            .border_t_1()
            .border_color(self.palette.line)
            .pt_3()
            .pb_1()
    }

    pub(super) fn local_web_address(&self) -> Result<String, &str> {
        if !self.web_access()? {
            return Err(self.tr("请先开启 Web 访问。", "Turn on Web Access first."));
        }
        normalize_address(&self.local_access()?.web.url, false)
            .map_err(|_| self.tr("尚无可用的网页地址。", "No web address is available yet."))
    }

    pub(super) fn sharing_status_pending(&self) -> bool {
        self.collaboration.local_pending.is_some()
    }

    fn web_entry(&self, cx: &Context<Self>) -> Div {
        let address = self.local_web_address();
        let open = self.collaboration_button("open-web", self.tr("打开网页", "Open Web Page"));
        let (copy, open) = match address.as_deref() {
            Ok(url) => {
                let copy = self.copy_web_address(url, cx);
                let url = url.to_owned();
                (copy, open.on_click(move |_, _, cx| cx.open_url(&url)))
            }
            Err(reason) => (
                self.unavailable_control(
                    self.collaboration_button(
                        "copy-web",
                        self.tr("复制网页地址", "Copy Web Address"),
                    ),
                    reason,
                ),
                self.unavailable_control(open, reason),
            ),
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .when_some(address.ok(), |group, address| {
                group
                    .child(div().flex().child(self.node_address(&address).flex_1()))
                    .when(normalize_address(&address, true).is_err(), |group| {
                        group.child(self.text(
                            self.tr(
                                "此网页地址仅供本机访问。",
                                "This web address is only accessible on this computer.",
                            ),
                            12.0,
                            self.palette.muted,
                        ))
                    })
            })
            .child(div().flex().flex_wrap().gap_2().child(copy).child(open))
    }

    fn refresh_nearby_nodes(&mut self, cx: &mut Context<Self>) {
        if self.collaboration.discovery.is_some() {
            return;
        }
        self.collaboration.copied = None;
        let read = cx
            .background_executor()
            .spawn(async { Node::discover_nearby() });
        self.collaboration.discovery = Some(cx.spawn(async move |this, cx| {
            let result = read.await;
            let _ = this.update(cx, |shell, cx| {
                shell.collaboration.discovery = None;
                shell.collaboration.nearby = Some(result);
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn editing_web_port(&self) -> bool {
        self.collaboration
            .modal
            .as_ref()
            .is_some_and(|(modal, _)| *modal == Modal::Web)
    }

    pub(super) fn editing_sharing_password(&self) -> bool {
        self.collaboration
            .modal
            .as_ref()
            .is_some_and(|(modal, _)| *modal == Modal::SharingPassword)
    }

    fn open_collaboration_modal(
        &mut self,
        modal: Modal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let scope = cx.focus_handle();
        scope.focus(window);
        self.search.clear();
        self.collaboration.port_notice = None;
        self.collaboration.copied = None;
        self.collaboration.modal = Some((modal, scope));
        self.collaboration.sharing_settings_result = None;
        match modal {
            Modal::DeviceName => {
                let current = self.device_name().unwrap_or_default().to_owned();
                let input = cx.new(|cx| InputState::new(window, cx).default_value(current));
                cx.subscribe(&input, |shell, _, event, cx| match event {
                    InputEvent::Change => cx.notify(),
                    InputEvent::PressEnter { secondary: false } => shell.save_device_name(cx),
                    _ => {}
                })
                .detach();
                input.update(cx, |input, cx| input.focus(window, cx));
                self.collaboration.device_name_input = Some(input);
            }
            Modal::SharingPassword => {
                self.collaboration.sharing_settings_notice = None;
                self.collaboration.login_code_required = self
                    .collaboration
                    .local
                    .as_ref()
                    .and_then(|sharing| sharing.login_code_required);
                self.collaboration.web_domain_input = self
                    .collaboration
                    .local
                    .as_ref()
                    .and_then(|sharing| sharing.web_public_url.as_ref())
                    .map(|status| {
                        let current = status.configured.clone();
                        cx.new(|cx| {
                            InputState::new(window, cx)
                                .default_value(current)
                                .placeholder("https://work.example.com")
                        })
                    });
                self.search.focus.focus(window);
            }
            Modal::Web => {
                if let Some(port) = self
                    .collaboration
                    .local
                    .as_ref()
                    .and_then(|sharing| sharing.web_port.as_ref())
                    .and_then(|port| port.configured)
                {
                    self.search.buffer.replace(None, &port.to_string());
                }
                self.read_collaboration_status(cx);
            }
        }
        cx.notify();
    }

    pub(super) fn reset_collaboration_modal(&mut self) {
        if self.editing_sharing_password() {
            self.search.clear();
        }
        self.collaboration.modal = None;
        self.collaboration.web_domain_input = None;
        self.collaboration.device_name_input = None;
        self.collaboration.login_code_required = None;
        self.collaboration.authenticator_setup = None;
        self.collaboration.enrollment_code = None;
        self.collaboration.login_code_task = None;
        self.collaboration.enrollment_expiry = None;
    }

    pub(super) fn close_collaboration_modal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.collaboration.modal.is_none() {
            return false;
        }
        self.reset_collaboration_modal();
        self.search.clear();
        self.focus_settings_title(window);
        cx.notify();
        true
    }

    pub(super) fn collaboration_modal_focus(&self) -> Option<&FocusHandle> {
        self.collaboration.modal.as_ref().map(|(_, scope)| scope)
    }

    fn device_name(&self) -> Result<&str, &str> {
        self.local_access()?.device_name.as_deref().ok_or_else(|| {
            self.tr(
                "本机协同节点未提供设备名称设置。",
                "The local collaboration node does not support device names.",
            )
        })
    }

    pub(super) fn device_name_settings_control(&self, cx: &Context<Self>) -> Div {
        let name = self.device_name();
        let edit = self.collaboration_button("edit-device-name", self.tr("编辑", "Edit"));
        let edit = match name {
            Ok(_) if !self.sharing_status_pending() => {
                edit.on_click(cx.listener(|shell, _, window, cx| {
                    shell.open_collaboration_modal(Modal::DeviceName, window, cx)
                }))
            }
            state => self.unavailable_control(
                edit,
                state
                    .err()
                    .unwrap_or_else(|| self.tr("正在更新…", "Updating…")),
            ),
        };
        div()
            .flex()
            .items_center()
            .gap_2()
            .max_w(px(280.0))
            .min_w_0()
            .when_some(name.ok().filter(|name| !name.is_empty()), |row, name| {
                row.child(
                    self.text(name.to_owned(), 13.0, self.palette.muted)
                        .min_w_0(),
                )
            })
            .child(edit)
    }

    fn save_device_name(&mut self, cx: &mut Context<Self>) {
        if self.sharing_status_pending() {
            return;
        }
        let (Some(input), Some(node), Ok(current)) = (
            self.collaboration.device_name_input.as_ref(),
            self.node.as_ref().filter(|node| node.is_local()),
            self.device_name(),
        ) else {
            return;
        };
        let name = input.read(cx).value();
        if name.trim() == current {
            return;
        }
        let read = node.save_device_name(name.to_string());
        let name = name.trim().to_owned();
        self.collaboration.sharing_settings_result = None;
        self.collaboration.local_pending = Some(cx.spawn(async move |this, cx| {
            let result = read.await.unwrap_or_else(|error| Err(error.to_string()));
            let _ = this.update(cx, |shell, cx| {
                shell.collaboration.local_pending = None;
                shell.collaboration.sharing_settings_result =
                    Some(result.and_then(|sharing| {
                        if sharing.device_name.as_deref() != Some(name.as_str()) {
                            return Err(shell.tr(
                            "节点未能确认设备名称，请刷新后核对。",
                            "The node could not confirm the device name. Refresh to check it.",
                        ).into());
                        }
                        shell.collaboration.local = Some(sharing);
                        Ok(shell.tr("设备名称已保存。", "Device name saved."))
                    }));
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn collaboration_input(
        &self,
        input: &Entity<InputState>,
        disabled: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> Input {
        let palette = self.palette;
        let focused = !disabled && input.read(cx).focus_handle(cx).is_focused(window);
        Input::new(input)
            .appearance(false)
            .disabled(disabled)
            .w_full()
            .min_w_0()
            .h(px(34.0))
            .px_2()
            .py_0()
            .rounded(px(7.0))
            .border_1()
            .border_color(if focused { palette.info } else { palette.line })
            .bg(if disabled { palette.subtle } else { palette.bg })
            .text_size(px(13.0))
    }

    fn device_name_body(&self, window: &Window, cx: &Context<Self>) -> Div {
        let panel = &self.collaboration;
        let busy = self.sharing_status_pending();
        let changed = panel
            .device_name_input
            .as_ref()
            .zip(self.device_name().ok())
            .is_some_and(|(input, current)| input.read(cx).value().trim() != current);
        div().w_full().min_w_0().flex().flex_col().gap_3()
            .child(self.text(self.tr(
                "附近设备刷新查找后会显示新名称。留空时显示节点地址。",
                "Nearby devices will see the new name when they search again. Leave it blank to show the node address.",
            ), 13.0, self.palette.muted))
            .when_some(panel.device_name_input.as_ref(), |body, input| {
                body.child(self.collaboration_input(input, busy, window, cx))
            })
            .when_some(panel.sharing_settings_result.as_ref(), |body, result| {
                let (text, color) = match result {
                    Ok(text) => (*text, self.palette.text),
                    Err(error) => (error.as_str(), self.palette.danger),
                };
                body.child(self.text(text.to_owned(), 13.0, color))
            })
            .child(div().flex().justify_end().child(
                self.dialog_button(
                    "save-device-name",
                    if busy { self.tr("正在保存…", "Saving…") } else { self.tr("保存", "Save") },
                    changed && !busy,
                    true,
                ).when(changed && !busy, |button| {
                    button.tab_index(0).on_click(cx.listener(|shell, _, _, cx| shell.save_device_name(cx)))
                }),
            ))
    }

    pub(super) fn discovery_settings_control(&self, cx: &Context<Self>) -> Stateful<Div> {
        self.access_switch("node.discovery.write", self.discovery_access(), cx)
    }

    pub(super) fn web_settings_control(&self, cx: &Context<Self>) -> Div {
        let access = self.web_access();
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(self.access_switch("node.web.write", access, cx))
            .child(
                self.setting_choice(
                    "web-access-settings",
                    self.tr("Web 设置", "Web Settings"),
                    false,
                )
                .on_click(cx.listener(|shell, _, window, cx| {
                    shell.open_collaboration_modal(Modal::Web, window, cx)
                })),
            )
    }

    pub(super) fn save_web_port(&mut self, cx: &mut Context<Self>) {
        let Some(node) = self.node.as_ref().filter(|node| node.is_local()) else {
            return;
        };
        if self.collaboration.local_pending.is_some() || !self.search.buffer.is_committed() {
            return;
        }
        if self
            .collaboration
            .local
            .as_ref()
            .and_then(|sharing| sharing.web_port.as_ref())
            .is_none_or(|status| status.overridden)
        {
            return;
        }
        let draft = self.search.buffer.text.trim();
        let port = if draft.is_empty() {
            None
        } else if let Ok(port @ 1..=65535) = draft.parse::<u16>() {
            Some(port)
        } else {
            self.collaboration.port_notice = Some(
                self.tr(
                    "请输入 1 到 65535 之间的端口。",
                    "Enter a port between 1 and 65535.",
                )
                .into(),
            );
            cx.notify();
            return;
        };
        self.collaboration.port_notice = None;
        self.collaboration.local_error = None;
        let result = node.configure_web_port(port);
        self.collaboration.local_pending = Some(cx.spawn(async move |this, cx| {
            let result = result.await;
            let _ = this.update(cx, |shell, cx| {
                shell.collaboration.local_pending = None;
                match result {
                    Ok((sharing, error)) => {
                        shell.collaboration.port_notice = if error.is_none()
                            && sharing
                                .web_port
                                .as_ref()
                                .is_some_and(|status| status.configured == port)
                        {
                            Some(shell.tr("端口设置已保存。", "Port settings saved.").into())
                        } else {
                            error.or_else(|| {
                                Some(
                                    shell
                                        .tr(
                                            "无法确认端口保存结果。",
                                            "Could not verify the saved port.",
                                        )
                                        .into(),
                                )
                            })
                        };
                        shell.collaboration.local = Some(sharing);
                    }
                    Err(error) => shell.collaboration.port_notice = Some(error.to_string()),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn save_sharing_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(node), Some((Modal::SharingPassword, scope))) = (
            self.node.as_ref().filter(|node| node.is_local()),
            self.collaboration.modal.as_ref(),
        ) else {
            return;
        };
        if self.collaboration.local_pending.is_some() || !self.search.buffer.is_committed() {
            return;
        }
        let scope = scope.clone();
        let password = &self.search.buffer.text;
        if !password.is_empty()
            && (password.trim().is_empty()
                || password.len() > 512
                || password.chars().any(char::is_control))
        {
            self.collaboration.sharing_settings_result = Some(Err(self
                .tr(
                    "请输入不含控制字符的密码，最多 512 字节。",
                    "Enter a password of up to 512 bytes without control characters.",
                )
                .into()));
            cx.notify();
            return;
        }
        let domain = self.collaboration.web_domain_input.as_ref().zip(
            self.collaboration
                .local
                .as_ref()
                .and_then(|sharing| sharing.web_public_url.as_ref())
                .filter(|status| !status.overridden),
        );
        let web_public_url = if let Some((input, status)) = domain {
            match web_domain_origin(input.read(cx).value().as_ref()) {
                Ok(origin) => (origin != status.configured).then_some(origin),
                Err(error) => {
                    self.collaboration.sharing_settings_result = Some(Err(error));
                    cx.notify();
                    return;
                }
            }
        } else {
            None
        };
        let login_code_required = self.login_code_change();
        if password.is_empty() && web_public_url.is_none() && login_code_required.is_none() {
            return;
        }
        let enrollment_code = self
            .collaboration
            .enrollment_code
            .as_ref()
            .filter(|_| login_code_required == Some(true))
            .map(|input| input.read(cx).value().trim().to_owned());
        if login_code_required == Some(true)
            && !enrollment_code.as_ref().is_some_and(|code| {
                code.len() == 6 && code.bytes().all(|byte| byte.is_ascii_digit())
            })
        {
            self.collaboration.sharing_settings_result = Some(Err(self
                .tr(
                    "请输入验证器上的 6 位验证码。",
                    "Enter the six-digit code from your authenticator.",
                )
                .into()));
            cx.notify();
            return;
        }
        let password_changed = !password.is_empty();
        let password = password_changed.then(|| std::mem::take(&mut self.search.buffer.text));
        let read = node.save_sharing_settings(
            password,
            web_public_url.clone(),
            login_code_required,
            enrollment_code,
        );
        self.search.clear();
        self.collaboration.sharing_settings_result = None;
        self.collaboration.local_pending = Some(cx.spawn_in(window, async move |this, cx| {
            let result = read.await.unwrap_or_else(|error| Err(error.to_string()));
            let _ = cx.update(|window, cx| {
                let _ = this.update(cx, |shell, cx| {
                    shell.collaboration.local_pending = None;
                    let result = result.and_then(|sharing| {
                        shell.confirm_sharing_settings(
                            sharing,
                            web_public_url.as_deref(),
                            login_code_required,
                            password_changed,
                        )
                    });
                    if shell.collaboration.modal.as_ref() == Some(&(Modal::SharingPassword, scope))
                    {
                        match result {
                            Ok(notice) => {
                                shell.collaboration.sharing_settings_notice = Some(notice);
                                shell.close_collaboration_modal(window, cx);
                            }
                            Err(error) => {
                                shell.collaboration.sharing_settings_result = Some(Err(error));
                            }
                        }
                    }
                    cx.notify();
                });
            });
        }));
        cx.notify();
    }

    fn confirm_sharing_settings(
        &mut self,
        sharing: work_host::http::Sharing,
        web_public_url: Option<&str>,
        login_code_required: Option<bool>,
        password_changed: bool,
    ) -> Result<&'static str, String> {
        let status = sharing.web_public_url.as_ref();
        if let Some(expected) = web_public_url
            && status.is_none_or(|status| status.configured != expected)
        {
            return Err(self
                .tr(
                    "节点未能确认公网域名，请刷新后核对。",
                    "The node could not confirm the public domain. Refresh to check it.",
                )
                .into());
        }
        if login_code_required.is_some() && sharing.login_code_required != login_code_required {
            return Err(self
                .tr(
                    "节点未能确认验证码设置。",
                    "The node could not confirm the verification setting.",
                )
                .into());
        }
        let restart =
            web_public_url.is_some() && status.is_some_and(|status| status.restart_required);
        self.collaboration.local = Some(sharing);
        if login_code_required.is_some() && web_public_url.is_none() && !password_changed {
            return Ok(self.tr("验证码设置已保存。", "Verification setting saved."));
        }
        Ok(match (password_changed, restart) {
            (true, true) => self.tr(
                "新密码已生效。域名将在本机节点重启后生效。",
                "The new password is active. The domain takes effect after the local node restarts.",
            ),
            (true, false) => self.tr("新密码已生效。", "The new password is active."),
            (false, true) => self.tr(
                "域名已保存，将在本机节点重启后生效。",
                "The domain was saved and takes effect after the local node restarts.",
            ),
            (false, false) => self.tr("域名已保存。", "The domain was saved."),
        })
    }

    fn login_code_change(&self) -> Option<bool> {
        let saved = self
            .collaboration
            .local
            .as_ref()
            .and_then(|sharing| sharing.login_code_required);
        self.collaboration
            .login_code_required
            .filter(|required| Some(*required) != saved)
    }

    fn begin_two_factor_setup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(node) = self.node.as_ref() else {
            return;
        };
        let issue = node.begin_two_factor_setup();
        self.collaboration.authenticator_setup = None;
        self.collaboration.enrollment_expiry = None;
        let placeholder = self.tr("6 位验证码", "Six-digit code");
        self.collaboration.enrollment_code =
            Some(cx.new(|cx| InputState::new(window, cx).placeholder(placeholder)));
        self.collaboration.sharing_settings_result = None;
        self.collaboration.login_code_task = Some(cx.spawn(async move |this, cx| {
            let result = issue
                .await
                .unwrap_or_else(|_| Err("无法绑定验证器".into()))
                .and_then(AuthenticatorSetup::new);
            let _ = this.update(cx, |shell, cx| {
                shell.collaboration.login_code_task = None;
                match result {
                    Ok(setup) => {
                        shell.collaboration.authenticator_setup = Some(setup);
                        let timer = cx.background_executor().timer(Duration::from_secs(300));
                        shell.collaboration.enrollment_expiry =
                            Some(cx.spawn(async move |this, cx| {
                                timer.await;
                                let _ = this.update(cx, |shell, cx| {
                                    shell.collaboration.authenticator_setup = None;
                                    shell.collaboration.enrollment_code = None;
                                    cx.notify();
                                });
                            }));
                    }
                    Err(error) => shell.collaboration.sharing_settings_result = Some(Err(error)),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn authenticator_enrollment(
        &self,
        setup: &AuthenticatorSetup,
        code_input: Input,
        cx: &Context<Self>,
    ) -> Div {
        let copy_buttons = [
            (
                AuthenticatorField::Key,
                "copy-authenticator-key",
                self.tr("复制设置密钥", "Copy Setup Key"),
            ),
            (
                AuthenticatorField::Uri,
                "copy-authenticator-uri",
                self.tr("复制配置链接", "Copy Setup URI"),
            ),
        ];
        let controls = copy_buttons.map(|(field, id, label)| {
            let label = if setup.copied == Some(field) {
                self.tr("已复制", "Copied")
            } else {
                label
            };
            self.collaboration_button(id, label)
                .on_click(cx.listener(move |shell, _, _, cx| {
                    if let Some(setup) = shell.collaboration.authenticator_setup.as_mut() {
                        cx.write_to_clipboard(ClipboardItem::new_string(
                            setup.value(field).to_owned(),
                        ));
                        setup.copied = Some(field);
                        cx.notify();
                    }
                }))
        });
        let palette = self.palette;
        div().flex().flex_wrap().items_center().justify_center().gap_4().p_3()
            .rounded(px(8.0)).border_1().border_color(palette.line).bg(palette.side)
            .child(div().w(px(256.0)).max_w_full().flex_none().child(setup.qr.element(px(256.0))))
            .child(div().flex().flex_col().flex_1().min_w(px(180.0)).max_w_full().gap_2()
                .child(self.text(self.tr(
                    "在验证器中扫描二维码，或手动粘贴设置密钥。然后输入验证器显示的 6 位验证码并保存。",
                    "Scan the QR code in your authenticator or paste the setup key manually. Then enter the six-digit code and save.",
                ), 12.0, palette.muted))
                .child(div().flex().flex_wrap().gap_2().children(controls))
                .child(code_input))
    }

    fn sharing_password_body(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let palette = self.palette;
        let panel = &self.collaboration;
        let busy = panel.local_pending.is_some();
        let status = panel
            .local
            .as_ref()
            .and_then(|sharing| sharing.web_public_url.as_ref());
        let changed = panel
            .web_domain_input
            .as_ref()
            .zip(status)
            .is_some_and(|(input, status)| {
                !status.overridden
                    && web_domain_origin(input.read(cx).value().as_ref())
                        .map_or(true, |origin| origin != status.configured)
            });
        let requires_enrollment = self.login_code_change() == Some(true);
        let can_save = !busy
            && (!requires_enrollment || panel.authenticator_setup.is_some())
            && (!self.search.buffer.text.is_empty()
                || changed
                || self.login_code_change().is_some());
        let can_issue = !busy && panel.login_code_task.is_none();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(self.text(
                self.tr(
                    "共享密码用于 WorkrPi、手机 App 和浏览器登录。留空保留原密码。更改立即生效，已连接的客户端需要重新认证。",
                    "The shared password is used by WorkrPi, mobile apps and browsers. Leave it blank to keep the current password. Changes apply immediately and connected clients must sign in again.",
                ),
                13.0,
                palette.muted,
            ))
            .child(
                div().flex().flex_col().gap_1().min_w_0()
                    .child(self.text(self.tr("新共享密码", "New shared password"), 13.0, palette.text))
                    .child(
                        div().flex().items_center().min_w_0().h(px(34.0)).px_2()
                            .rounded(px(7.0)).border_1().border_color(palette.line)
                            .on_mouse_down(gpui::MouseButton::Left, cx.listener(|shell, _, window, _| {
                                shell.search.focus.focus(window);
                            }))
                            .child(self.search_input_element(cx)),
                    ),
            )
            .when_some(panel.login_code_required, |body, required| {
                body.child(div().flex().flex_col().gap_2()
                    .child(div().flex().items_center().justify_between().gap_2()
                        .child(self.text(self.tr("两步验证（2FA）", "Two-Factor Authentication"), 13.0, palette.text))
                        .child(
                            self.setting_switch("require-login-code", required).flex_none()
                                .when(!can_issue, |switch| switch.opacity(0.55).tab_stop(false))
                                .when(can_issue, |switch| switch.on_click(cx.listener(move |shell, _, window, cx| {
                                    shell.collaboration.login_code_required = Some(!required);
                                    if shell.login_code_change() == Some(true) && shell.collaboration.authenticator_setup.is_none() {
                                        shell.begin_two_factor_setup(window, cx);
                                    }
                                    cx.notify();
                                }))),
                        ))
                    .when(required, |group| group.child(self.text(self.tr(
                        "设备密码登录需输入验证器的动态验证码。WorkrPi 扫码授权照常使用。",
                        "Device password sign-in requires an authenticator code. WorkrPi QR authorization works as usual.",
                    ), 12.0, palette.muted)))
                    .when(requires_enrollment, |group| group
                        .when_some(panel.authenticator_setup.as_ref().zip(panel.enrollment_code.as_ref()), |group, (setup, input)| {
                            group.child(self.authenticator_enrollment(setup, self.collaboration_input(input, busy, window, cx), cx))
                        })
                        .when(panel.authenticator_setup.is_none(), |group| group.child(
                            self.dialog_button("issue-login-code", self.tr("生成绑定二维码", "Generate Setup QR Code"), can_issue, false)
                                .when(can_issue, |button| button.on_click(cx.listener(|shell, _, window, cx| shell.begin_two_factor_setup(window, cx)))))))
                )
            })
            .when_some(panel.web_domain_input.as_ref().zip(status), |body, (input, status)| {
                let guidance = if status.overridden {
                    self.tr("公网地址由环境变量 RPI_WORK_WEB_PUBLIC_URL 指定。", "The public address is set by RPI_WORK_WEB_PUBLIC_URL.")
                } else {
                    self.tr("已配置 HTTPS 反向代理时填写域名。留空恢复默认地址，重启本机节点后生效。", "Enter a domain if you already have an HTTPS reverse proxy. Leave it blank to use the default address. Changes take effect after the local node restarts.")
                };
                body.child(div().flex().flex_col().gap_1().min_w_0()
                    .child(self.text(self.tr("Web 公网域名（可选）", "Public Web domain (optional)"), 13.0, palette.text))
                    .child(self.collaboration_input(input, status.overridden || busy, window, cx))
                    .child(self.text(guidance, 12.0, palette.muted)))
            })
            .when_some(panel.sharing_settings_result.as_ref(), |body, result| {
                let (text, color) = match result {
                    Ok(text) => (*text, palette.text),
                    Err(error) => (error.as_str(), palette.danger),
                };
                body.child(self.text(text.to_owned(), 13.0, color))
            })
            .child(div().flex().justify_end().child(
                self.dialog_button(
                    "save-sharing-settings",
                    if busy { self.tr("正在保存…", "Saving…") } else { self.tr("保存", "Save") },
                    can_save,
                    true,
                )
                .when(can_save, |button| button.tab_index(0).on_click(cx.listener(|shell, _, window, cx| shell.save_sharing_settings(window, cx))))
            ))
    }

    pub(super) fn collaboration_modal(
        &self,
        viewport: (f32, f32),
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let (modal, scope) = self.collaboration.modal.as_ref()?;
        let (id, title, body) = match modal {
            Modal::DeviceName => (
                "collaboration-device-name",
                self.tr("设备名称", "Device Name"),
                self.device_name_body(window, cx),
            ),
            Modal::SharingPassword => (
                "collaboration-sharing-password",
                self.tr("共享密码与域名", "Shared Password and Domain"),
                self.sharing_password_body(window, cx),
            ),
            Modal::Web => (
                "collaboration-web-access",
                self.tr("Web 访问", "Web Access"),
                self.web_settings_body(cx),
            ),
        };
        Some(self.settings_modal(
            (id, title),
            scope,
            viewport,
            body,
            Self::close_collaboration_modal,
            cx,
        ))
    }

    fn web_settings_body(&self, cx: &mut Context<Self>) -> Div {
        let panel = &self.collaboration;
        let palette = self.palette;
        let access = self.web_access();
        let sharing = self.local_access().ok();
        div().flex().flex_col().gap_3()
            .child(div().flex().items_center().justify_between().gap_2()
                .child(self.collaboration_heading(self.tr("Work 网页入口", "Work Web Endpoint")))
                .child(self.access_switch("node.web.write", access, cx)))
            .child(self.text(match access {
                Ok(true) => self.tr("本机 Web 访问已开启。", "Local web access is enabled."),
                Ok(false) => self.tr("本机 Web 入口已就绪，开启后可从浏览器访问。", "The local web endpoint is ready. Turn on access to connect in a browser."),
                Err(reason) => reason,
            }.to_owned(), 13.0, palette.muted))
            .child(self.web_entry(cx))
            .when(access.is_ok(), |body| {
                body.child(div().flex().child(
                    self.collaboration_button("set-web-password", self.tr("共享密码与域名", "Shared Password and Domain"))
                        .on_click(cx.listener(|shell, _, window, cx| {
                            shell.open_collaboration_modal(Modal::SharingPassword, window, cx);
                        })),
                ))
            })
            .when_some(panel.local_error.as_ref(), |body, error| {
                body.child(self.text(error.clone(), 12.0, palette.danger))
            })
            .when(sharing.is_some_and(|state| !state.web_hosted) && access.is_err(), |body| body.child(self.work_web_setup_guide()))
            .when_some(sharing.and_then(|sharing| sharing.web_port.as_ref()), |body, state| {
            let editable = !state.overridden;
            body.child(self.text(self.tr("监听端口", "Listening Port"), 14.0, palette.text))
                .when_some(state.listening, |body, port| {
                    body.child(self.text(
                        format!("{} {port}", self.tr("当前端口", "Current port")),
                        12.0,
                        palette.muted,
                    ))
                })
                .when(state.restart_required, |body| {
                    body.child(self.text(
                        self.tr(
                            "端口将在下次启动本机节点时生效。",
                            "The new port takes effect the next time the local node starts.",
                        ),
                        12.0,
                        palette.muted,
                    ))
                })
                .when(!editable, |body| {
                    body.child(self.text(
                        self.tr(
                            "端口由环境变量指定。",
                            "The port is set by an environment variable.",
                        ),
                        12.0,
                        palette.muted,
                    ))
                })
                .when(editable, |body| {
                    body.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .flex_1()
                                    .min_w_0()
                                    .h(px(34.0))
                                    .px_2()
                                    .rounded(px(7.0))
                                    .border_1()
                                    .border_color(palette.line)
                                    .child(self.search_input_element(cx)),
                            )
                            .child(
                                self.dialog_button(
                                    "save-web-port",
                                    self.tr("保存端口", "Save Port"),
                                    panel.local_pending.is_none(),
                                    true,
                                )
                                .tab_index(0)
                                .when(
                                    panel.local_pending.is_none(),
                                    |button| {
                                        button.on_click(
                                            cx.listener(|shell, _, _, cx| shell.save_web_port(cx)),
                                        )
                                    },
                                ),
                            ),
                    )
                })
        })
        .when_some(
            panel.port_notice.as_ref().or(panel.local_error.as_ref()),
            |body, notice| body.child(self.text(notice.clone(), 12.0, palette.text)),
        )
        .child(self.web_extension_settings(cx))
    }

    fn work_web_setup_guide(&self) -> Div {
        div().flex().flex_col().gap_2().child(
            self.collaboration_heading(self.tr("准备 Work 网页入口", "Set Up the Work Web Endpoint")),
        ).child(self.text(self.tr(
            "如果缺少 Work 网页资源，将兼容的网页包解压至应用的 web 目录，或通过 RPI_WORK_HTTP_ASSETS 指定解压目录，然后重启 WorkrPi。",
            "If Work web assets are missing, extract a compatible bundle into the application’s web directory or set RPI_WORK_HTTP_ASSETS to the extracted directory, then restart WorkrPi.",
        ), 12.0, self.palette.muted)).child(div().flex().child(
            self.collaboration_button("work-web-guide", self.tr("查看 Work 网页配置", "Work Web Setup Guide"))
                .on_click(|_, _, cx| cx.open_url("https://github.com/pi-rust/rpi-work/blob/main/docs/guides/desktop-http.md#独立入口和后台运行")),
        ))
    }

    fn web_extension_settings(&self, cx: &Context<Self>) -> Div {
        let installed = self.confirmed_extension(WEB_PACKAGE);
        let status = self.extension_status(WEB_PACKAGE);
        let refresh = self.collaboration_button(
            "recheck-web-extension",
            self.tr("刷新状态", "Refresh Status"),
        );
        let refresh = if self.node.is_some() {
            refresh.on_click(cx.listener(|shell, _, _, cx| shell.read_collaboration_status(cx)))
        } else {
            self.unavailable_control(refresh, status)
        };
        let (detail, guide) = if installed {
            (
                self.tr(
                    "首次使用时，在项目目录运行 rpi --webserver=init。之后用 rpi --webserver 启动，打开终端显示的地址。",
                    "Run rpi --webserver=init once in the project directory. Start with rpi --webserver and open the address printed in the terminal.",
                ),
                self.tr("rpi-web 使用说明", "rpi-web Usage Guide"),
            )
        } else {
            (
                self.tr(
                    "如需安装，请在当前节点的终端运行安装命令，再点「刷新状态」。",
                    "To install, run the install command in a terminal on the current node, then click Refresh Status.",
                ),
                self.tr("rpi-web 安装说明", "rpi-web Install Guide"),
            )
        };
        let heading = self
            .collaboration_heading(self.tr("独立 rpi-web 扩展", "Standalone rpi-web Extension"));
        let actions = div()
            .flex()
            .flex_wrap()
            .gap_2()
            .when(!installed, |row| {
                row.child(
                    self.collaboration_button(
                        "copy-web-install",
                        self.tr("复制安装命令", "Copy Install Command"),
                    )
                    .on_click(cx.listener(|shell, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(WEB_INSTALL.into()));
                        shell.collaboration.copied = Some("web-install".into());
                        cx.notify();
                    })),
                )
            })
            .child(
                self.collaboration_button("open-web-install-guide", guide)
                    .on_click(|_, _, cx| cx.open_url(WEB_GUIDE)),
            );
        self.divided_group()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(heading)
                    .child(refresh),
            )
            .child(self.text(status, 13.0, self.palette.text))
            .child(self.text(detail, 12.0, self.palette.muted))
            .child(actions)
            .when(
                !installed && self.collaboration.copied.as_deref() == Some("web-install"),
                |body| {
                    body.child(self.text(
                        self.tr("已复制安装命令。", "Install command copied."),
                        12.0,
                        self.palette.muted,
                    ))
                },
            )
    }

    pub(super) fn collaboration_node_details(
        &self,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<Div> {
        if let Some(setup) = self.local_node_setup_card(cx) {
            return Some(setup);
        }
        let windows = other_nodes(window, cx);
        (self.local_node_unavailable()
            || !self.node.as_ref().is_some_and(Node::is_local)
            || !windows.is_empty())
        .then(|| self.current_node_card(windows, cx))
    }

    pub(super) fn app_download(&self, cx: &Context<Self>) -> Div {
        let palette = self.palette;
        let card = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_4()
            .p_4()
            .rounded(px(10.0))
            .border_1()
            .border_color(palette.line);
        let description = div().flex().flex_col().gap_2().child(
            self.collaboration_heading(self.tr("下载 WorkrPi App", "Download the WorkrPi App")),
        );
        let Ok(url) = work_update::app_download_url() else {
            return card.child(description.child(self.text(
                self.tr(
                    "App 下载地址配置无效。",
                    "The App download address is invalid.",
                ),
                13.0,
                palette.danger,
            )));
        };
        let code = Qr::encode(url.as_str()).ok();
        card.child(
            description
                .flex_grow()
                .child(self.text(
                    if code.is_some() {
                        self.tr(
                            "用手机相机扫码下载。",
                            "Scan with your phone camera to download.",
                        )
                    } else {
                        self.tr("通过链接下载。", "Use the link to download.")
                    },
                    13.0,
                    palette.muted,
                ))
                .child(
                    div().flex().child(
                        self.collaboration_button(
                            "app-download-link",
                            self.tr("下载 Android APK", "Download Android APK"),
                        )
                        .child(icon("arrow-up-right", 13.0, palette.muted))
                        .on_click(cx.listener(move |_, _, _, cx| cx.open_url(url.as_str()))),
                    ),
                ),
        )
        .when_some(code, |card, code| {
            let side = code.compact_side();
            card.child(div().w(side).max_w_full().child(code.element(side)))
        })
    }

    fn current_node_card(&self, windows: Vec<OpenNode>, cx: &Context<Self>) -> Div {
        let palette = self.palette;
        let local = self.node.as_ref().is_some_and(Node::is_local);
        let title = match &self.node {
            Some(_) if local => self.tr("这台电脑", "This Computer"),
            Some(_) => self.tr("远程节点", "Remote Node"),
            None => self.tr("未连接", "Disconnected"),
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_4()
            .rounded(px(10.0))
            .border_1()
            .border_color(palette.line)
            .bg(palette.subtle)
            .child(self.collaboration_heading(self.tr("当前节点", "Current Node")))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(self.navigation_tooltip(
                        self.navigation_node_icon(18.0).id("current-node-status"),
                        self.navigation_node_status_tooltip(title),
                    ))
                    .child(self.text(title, 14.0, palette.text)),
            )
            .children(self.local_node_recovery_status(true, cx))
            .when(!local, |body| {
                body.when_some(self.collaboration_address(), |body, address| {
                    body.child(self.copyable_node_address("copy-current", &address, cx))
                })
            })
            .when(!windows.is_empty(), |body| {
                body.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .mt_1()
                        .pt_2()
                        .border_t_1()
                        .border_color(palette.line)
                        .child(self.text(self.tr("其他窗口", "Other Windows"), 12.0, palette.muted))
                        .children(windows.into_iter().enumerate().map(|(index, node)| {
                            let target = node.window;
                            let handle: gpui::AnyWindowHandle = target.into();
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .py_1()
                                .child(if node.local {
                                    div()
                                        .child(icon("laptop", 16.0, palette.muted))
                                        .into_any_element()
                                } else {
                                    self.navigation_tooltip(
                                        remote_node_icon(16.0, palette.muted, node.online)
                                            .id(("other-node-status", index)),
                                        self.remote_health_label(node.online),
                                    )
                                    .into_any_element()
                                })
                                .child(div().flex_1().min_w_0().child(if node.local {
                                    self.text(
                                        self.tr("这台电脑", "This Computer"),
                                        13.0,
                                        palette.text,
                                    )
                                } else {
                                    self.node_address(
                                        node.address
                                            .as_deref()
                                            .unwrap_or(self.tr("远程节点", "Remote Node")),
                                    )
                                }))
                                .child(
                                    self.collaboration_button(
                                        SharedString::from(format!(
                                            "switch-node-{:?}",
                                            handle.window_id()
                                        )),
                                        self.tr("切换窗口", "Switch Window"),
                                    )
                                    .on_click(cx.listener(
                                        move |_, _, window, cx| {
                                            window.defer(cx, move |_, cx| {
                                                let _ = target.update(cx, |_, window, _| {
                                                    window.activate_window()
                                                });
                                            });
                                        },
                                    )),
                                )
                        })),
                )
            })
    }

    pub(super) fn check_node_client(&mut self, cx: &mut Context<Self>) {
        if self.collaboration.client_check.is_some() || self.collaboration.client_install.is_some()
        {
            return;
        }
        let check = cx.background_executor().spawn(async {
            let installed = node_client::installed();
            let ready = installed
                && work_host::setup::runtime_executable()
                    .ok()
                    .is_some_and(|path| {
                        tokio::runtime::Builder::new_current_thread()
                            .enable_all()
                            .build()
                            .is_ok_and(|rt| {
                                rt.block_on(work_host::setup::supports_node_client(&path))
                            })
                    });
            (installed, ready)
        });
        self.collaboration.client_check = Some(cx.spawn(async move |this, cx| {
            let (installed, ready) = check.await;
            let _ = this.update(cx, |shell, cx| {
                shell.collaboration.client_check = None;
                shell.collaboration.client_ready = ready;
                shell.collaboration.client_installed = installed;
                cx.notify();
            });
        }));
    }

    pub(super) fn node_client_ready(&self) -> bool {
        self.collaboration.client_ready && self.collaboration.client_install.is_none()
    }

    pub(super) fn node_client_setup(&self, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().flex().child(self.node_client_install_button(cx)))
            .children(self.node_client_install_error())
    }

    fn node_client_install_error(&self) -> Option<Div> {
        self.collaboration
            .client_install_error
            .as_ref()
            .map(|error| {
                self.bounded_install_error(
                    "node-client-install-error",
                    self.text(error.clone(), 13.0, self.palette.danger),
                )
            })
    }

    fn node_client_install_button(&self, cx: &Context<Self>) -> Stateful<Div> {
        let panel = &self.collaboration;
        let checking = panel.client_check.is_some();
        let installing = panel.client_install.is_some() || panel.setup_pending.is_some();
        let label = if checking {
            self.tr("正在检查 rpi-node…", "Checking rpi-node…")
        } else if installing {
            self.tr("正在安装 rpi-node…", "Installing rpi-node…")
        } else if panel.client_installed {
            self.tr("更新 rpi-node", "Update rpi-node")
        } else {
            self.tr("安装 rpi-node", "Install rpi-node")
        };
        self.dialog_button("install-node-client", label, !checking && !installing, true)
            .when(!checking && !installing, |button| {
                button
                    .tab_index(0)
                    .on_click(cx.listener(|shell, _, _, cx| shell.install_node_client(cx)))
            })
    }

    fn install_node_client(&mut self, cx: &mut Context<Self>) {
        if self.collaboration.client_install.is_some() || self.collaboration.setup_pending.is_some()
        {
            return;
        }
        self.collaboration.client_install_error = None;
        let network = self.download_network().clone();
        let install = cx.background_executor().spawn(async move {
            let path = work_host::setup::runtime_executable()?;
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|error| error.to_string())?
                .block_on(work_host::setup::prepare_node_client(&path, &network))
        });
        self.collaboration.client_install = Some(cx.spawn(async move |this, cx| {
            let error = install.await.err();
            let _ = this.update(cx, |shell, cx| {
                shell.collaboration.client_install = None;
                shell.collaboration.client_install_error = error;
                shell.check_node_client(cx);
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn show_node_host_controls(&self) -> bool {
        self.node_client_ready()
            || self.collaboration.client_installed
            || self.local_collaboration_enabled()
    }

    pub(super) fn collaboration_install_card(&self, narrow: bool, cx: &Context<Self>) -> Div {
        let palette = self.palette;
        let installed = self.collaboration.client_installed;
        let title = if installed {
            self.tr(
                "更新 rpi-node 以连接其他节点",
                "Update rpi-node to connect to other nodes",
            )
        } else {
            self.tr(
                "节点协同需要 rpi-node",
                "Node collaboration requires rpi-node",
            )
        };
        let description = if installed {
            self.tr(
                "当前版本缺少查找或连接其他节点所需的功能。",
                "This version lacks nearby discovery or outgoing connections.",
            )
        } else {
            self.tr("连接其他节点和允许其他 WorkrPi 设备访问本机，都需要在这台电脑上安装扩展。", "Install the extension on this computer to connect to other nodes or allow other WorkrPi devices to connect here.")
        };

        let header = div()
            .flex()
            .items_start()
            .gap_3()
            .p_4()
            .bg(palette.side)
            .child(
                div()
                    .size(px(36.0))
                    .rounded_full()
                    .bg(palette.subtle)
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon("laptop-phone", 21.0, palette.muted)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(self.collaboration_heading(title))
                    .child(self.text(description, 12.0, palette.muted))
                    .when(narrow, |text| {
                        text.child(
                            div()
                                .flex()
                                .mt_1()
                                .child(self.node_client_install_button(cx)),
                        )
                    }),
            )
            .when(!narrow, |header| {
                header.child(self.node_client_install_button(cx))
            });
        let capability = |shape: &'static str, title: &'static str, detail: &'static str| {
            div()
                .flex()
                .items_start()
                .gap_3()
                .px_4()
                .py_3()
                .border_t_1()
                .border_color(palette.line)
                .child(icon(shape, 16.0, palette.muted))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(self.collaboration_heading(title))
                        .child(self.text(detail, 12.0, palette.muted)),
                )
        };
        div().rounded(px(10.0)).border_1().border_color(palette.line).overflow_hidden().child(header)
            .children(self.node_client_install_error().map(|error| error.mx_4().my_2()))
            .child(capability("nearby-radar", self.tr("连接其他节点", "Connect to Another Node"),
                self.tr("查找附近节点，也可通过地址或二维码连接。", "Find nearby nodes or connect using an address or QR image.")))
            .when(!installed, |card| card.child(capability("laptop", self.tr("其他设备访问本机", "Access from Other Devices"),
                self.tr("安装后可启用本机协同。重启 WorkrPi，再打开「允许 WorkrPi 连接」。", "After installation, enable local collaboration, restart WorkrPi, then turn on Allow WorkrPi Connections."))))
    }

    pub(super) fn outgoing_connections(&self, narrow: bool, cx: &Context<Self>) -> Div {
        let palette = self.palette;
        let methods =
            div()
                .flex()
                .gap_2()
                .justify_center()
                .p_3()
                .bg(palette.side)
                .border_color(palette.line)
                .when(narrow, |buttons| {
                    buttons.flex_wrap().justify_start().border_t_1()
                })
                .when(!narrow, |buttons| {
                    buttons.w(px(194.0)).flex_none().flex_col().border_l_1()
                })
                .child(
                    self.connection_method(
                        "manual-node-address",
                        "keyboard",
                        self.tr("输入地址", "Enter Address"),
                    )
                    .on_click(cx.listener(|shell, _, window, cx| {
                        shell.show_node_connection(None, window, cx)
                    })),
                )
                .child(
                    self.connection_method(
                        "scan-node-address",
                        "qr-image",
                        self.tr("从二维码图片连接", "Connect from a QR Image"),
                    )
                    .on_click(cx.listener(|shell, _, window, cx| shell.choose_node_qr(window, cx))),
                );
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        self.collaboration_heading(
                            self.tr("连接其他节点", "Connect to Another Node"),
                        ),
                    )
                    .child(self.connection_list_button(
                        "recent-connections",
                        self.tr("最近连接", "Recent Connections"),
                        ConnectionList::Recent,
                        cx,
                    )),
            )
            .when(
                self.collaboration.connections == Some(ConnectionList::Recent),
                |body| body.child(self.recent_connections(cx)),
            )
            .child(
                div()
                    .flex()
                    .border_1()
                    .border_color(palette.line)
                    .rounded(px(10.0))
                    .overflow_hidden()
                    .when(narrow, |card| card.flex_col())
                    .child(
                        self.nearby_connections(cx)
                            .min_w_0()
                            .when(!narrow, |near| near.flex_1()),
                    )
                    .child(methods),
            )
            .when_some(self.node_connection_notice(), |body, notice| {
                body.child(self.text(notice.to_owned(), 13.0, palette.muted))
            })
    }

    fn connection_method(
        &self,
        id: &'static str,
        shape: &'static str,
        label: &'static str,
    ) -> Stateful<Div> {
        self.collaboration_button(id, "")
            .gap(px(6.0))
            .child(icon(shape, 14.0, self.palette.muted))
            .child(self.text(label, 12.0, self.palette.text))
    }

    fn connection_list_button(
        &self,
        id: &'static str,
        label: &'static str,
        list: ConnectionList,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let active = self.collaboration.connections == Some(list);
        self.button(id, label)
            .tab_index(0)
            .border_1()
            .border_color(self.palette.bg)
            .focus(|button| button.border_color(self.palette.strong_line))
            .gap_1()
            .when(active, |button| button.bg(self.palette.hover))
            .child(icon(
                if active {
                    "chevron-down"
                } else {
                    "chevron-right"
                },
                12.0,
                self.palette.muted,
            ))
            .on_click(cx.listener(move |shell, _, _, cx| {
                shell.collaboration.connections =
                    (shell.collaboration.connections != Some(list)).then_some(list);
                cx.notify();
            }))
    }

    fn nearby_connections(&self, cx: &Context<Self>) -> Div {
        let loading = self.collaboration.discovery.is_some();
        let palette = self.palette;
        let radar = icon("nearby-radar", 25.0, palette.info);
        let mark = div()
            .size(px(36.0))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .bg(palette.info.opacity(0.06));
        let mark = if loading {
            mark.child(radar.with_animation(
                "nearby-radar-sweep",
                Animation::new(Duration::from_millis(2200)).repeat(),
                |icon, progress| {
                    icon.with_transformation(gpui::Transformation::rotate(gpui::radians(
                        progress * std::f32::consts::TAU,
                    )))
                },
            ))
        } else {
            mark.child(radar)
        };
        let label = if loading {
            self.tr("查找中…", "Searching…")
        } else if self.collaboration.nearby.is_some() {
            self.tr("重新查找", "Search Again")
        } else {
            self.tr("开始查找", "Find Nodes")
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div().flex().items_center().gap_2().child(mark).child(
                            div()
                                .child(
                                    self.collaboration_heading(self.tr("附近节点", "Nearby Nodes")),
                                )
                                .child(self.text(
                                    self.tr(
                                        "查找同一局域网中的其他电脑",
                                        "Find other computers on this network",
                                    ),
                                    12.0,
                                    palette.muted,
                                )),
                        ),
                    )
                    .child(
                        self.dialog_button("nearby-nodes", label, !loading, true)
                            .when(!loading, |button| {
                                button.tab_index(0).on_click(
                                    cx.listener(|shell, _, _, cx| shell.refresh_nearby_nodes(cx)),
                                )
                            }),
                    ),
            )
            .when(self.collaboration.nearby.is_some(), |card| {
                let rows = self.nearby_nodes(cx);
                if loading {
                    return card.child(rows);
                }
                card.child(rows.with_animation(
                    "nearby-results-appear",
                    Animation::new(Duration::from_millis(180)),
                    |rows, progress| rows.opacity(0.65 + 0.35 * progress),
                ))
            })
    }

    fn recent_connections(&self, cx: &Context<Self>) -> Div {
        let palette = self.palette;
        let recent = &self.node_connection.history.recent;
        self.divided_group()
            .when(!recent.is_empty(), |body| {
                body.child(
                    div().flex().justify_end().child(
                        self.collaboration_button(
                            "clear-node-history",
                            self.tr("清除记录", "Clear History"),
                        )
                        .on_click(
                            cx.listener(|shell, _, _, cx| shell.clear_connection_history(cx)),
                        ),
                    ),
                )
            })
            .when(recent.is_empty(), |body| {
                body.child(self.text(
                    self.tr("暂无远程连接记录。", "No recent remote connections."),
                    12.0,
                    palette.muted,
                ))
            })
            .children(self.node_connection.history.recent.iter().map(|address| {
                let current = self.is_current_node(address, None);
                self.connection_row(
                    address,
                    None,
                    None,
                    current.then_some(self.tr("当前窗口", "Current Window")),
                    "connect-recent",
                    cx,
                )
            }))
    }

    fn nearby_nodes(&self, cx: &Context<Self>) -> Div {
        let palette = self.palette;
        let status = match &self.collaboration.nearby {
            Some(Ok(nodes)) => {
                let mut rows = nodes
                    .iter()
                    .filter_map(|node| {
                        let address = normalize_address(&node.endpoint, false).ok()?;
                        let identity = node.probe.node_id();
                        if self.is_current_node(&address, Some(identity)) {
                            return None;
                        }
                        let detail = if node.probe.auth.required {
                            self.tr("需要节点密码", "Node password required")
                        } else {
                            self.tr("无需登录", "No login required")
                        };
                        Some(self.connection_row(
                            &address,
                            Some(identity),
                            node.probe.device_name.as_deref(),
                            Some(detail),
                            "connect-nearby",
                            cx,
                        ))
                    })
                    .peekable();
                if rows.peek().is_some() {
                    return div().child(
                        div()
                            .id("nearby-results")
                            .max_h(px(240.0))
                            .overflow_y_scroll()
                            .children(rows),
                    );
                }
                self.tr(
                    "未发现其他节点。可以直接输入地址。",
                    "No other nodes found. You can enter an address directly.",
                )
            }
            Some(Err(error)) => {
                return div().child(self.text(error.clone(), 12.0, palette.danger));
            }
            None => return div(),
        };
        div().child(self.text(status, 12.0, palette.muted))
    }

    fn connection_row(
        &self,
        address: &str,
        identity: Option<&str>,
        name: Option<&str>,
        detail: Option<&str>,
        kind: &str,
        cx: &Context<Self>,
    ) -> Div {
        let palette = self.palette;
        div()
            .flex()
            .items_center()
            .gap_2()
            .py_1()
            .border_t_1()
            .border_color(palette.line)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .when_some(name, |text, name| {
                        text.child(
                            self.text(name.to_owned(), 14.0, palette.text)
                                .font_weight(FontWeight::MEDIUM),
                        )
                    })
                    .child(self.node_address(address))
                    .when_some(detail, |text, detail| {
                        text.child(self.text(detail.to_owned(), 12.0, palette.muted))
                    }),
            )
            .when(!self.is_current_node(address, identity), |row| {
                let target = (address.to_owned(), identity.map(str::to_owned));
                row.child(
                    self.collaboration_button(
                        SharedString::from(format!("{kind}-{address}")),
                        self.tr("连接", "Connect"),
                    )
                    .on_click(cx.listener(move |shell, _, window, cx| {
                        shell.close_collaboration_modal(window, cx);
                        shell.show_node_connection(Some(target.clone()), window, cx)
                    })),
                )
            })
    }

    fn node_sharing_entry(
        &self,
        password: Stateful<Div>,
        access: Result<bool, &str>,
        cx: &Context<Self>,
    ) -> Div {
        let needs_sharing = self.tr(
            "请先开启「允许 WorkrPi 连接」。",
            "Turn on Allow WorkrPi Connections first.",
        );
        let address = if access == Ok(true) {
            self.collaboration_address()
        } else {
            None
        };
        let authorization =
            self.collaboration_button("authorize-device", self.tr("扫码授权", "QR Authorization"));
        let authorization = if self.app_authorization_target().is_some() && access == Ok(true) {
            authorization
                .track_focus(&self.node_share.trigger.clone().tab_stop(true))
                .on_click(cx.listener(|shell, _, window, cx| shell.show_node_share(window, cx)))
        } else {
            let reason = match access {
                Err(reason) => reason,
                Ok(false) => needs_sharing,
                Ok(true) if self.collaboration.local_pending.is_some() => {
                    self.tr("正在更新本机访问状态…", "Updating local access…")
                }
                Ok(true) => self
                    .collaboration
                    .local
                    .as_ref()
                    .map(|sharing| sharing.address_hint.as_str())
                    .filter(|hint| !hint.is_empty())
                    .unwrap_or_else(|| {
                        self.tr(
                            "App HTTPS 入口未就绪。",
                            "The App HTTPS endpoint is unavailable.",
                        )
                    }),
            };
            self.unavailable_control(authorization, reason)
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(password)
                    .child(authorization),
            )
            .when_some(address, |body, address| {
                body.child(self.copyable_node_address("copy-node", &address, cx))
            })
    }

    fn collaboration_heading(&self, title: &'static str) -> Div {
        self.text(title, 14.0, self.palette.text)
            .font_weight(FontWeight::SEMIBOLD)
    }

    fn collaboration_button(
        &self,
        id: impl Into<gpui::ElementId>,
        label: &'static str,
    ) -> gpui::Stateful<Div> {
        self.button(id, label)
            .border_1()
            .border_color(self.palette.line)
            .tab_index(0)
            .focus(|button| button.border_color(self.palette.strong_line))
            .flex_none()
    }

    fn node_address(&self, address: &str) -> Div {
        self.text(address.to_owned(), 12.0, self.palette.text)
            .font_family("Menlo")
            .min_w_0()
            .truncate()
    }

    fn copyable_node_address(&self, id: &'static str, address: &str, cx: &Context<Self>) -> Div {
        let palette = self.palette;
        let key = format!("{id}/{address}");
        let copied = self.collaboration.copied.as_deref() == Some(key.as_str());
        let label = if copied {
            self.tr("已复制", "Copied")
        } else {
            self.tr("复制节点地址", "Copy Node Address")
        };
        let button = self
            .button_frame(id)
            .size(px(26.0))
            .px_0()
            .tab_index(0)
            .hover(move |button| button.bg(palette.hover))
            .focus(move |button| button.bg(palette.hover))
            .child(icon(
                if copied { "check" } else { "copy" },
                14.0,
                if copied {
                    palette.success
                } else {
                    palette.muted
                },
            ))
            .on_click(cx.listener({
                let address = address.to_owned();
                move |shell, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(address.clone()));
                    shell.collaboration.copied = Some(key.clone());
                    cx.notify();
                }
            }));
        div()
            .flex()
            .items_center()
            .gap_1()
            .min_w_0()
            .child(self.node_address(address))
            .child(self.navigation_tooltip(button, label))
    }

    fn copy_web_address(&self, address: &str, cx: &Context<Self>) -> Stateful<Div> {
        let copied = self.collaboration.copied.as_deref() == Some("copy-web");
        let address = address.to_owned();
        self.collaboration_button(
            "copy-web",
            if copied {
                self.tr("已复制", "Copied")
            } else {
                self.tr("复制网页地址", "Copy Web Address")
            },
        )
        .on_click(cx.listener(move |shell, _, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(address.clone()));
            shell.collaboration.copied = Some("copy-web".into());
            cx.notify();
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AuthenticatorField, AuthenticatorSetup, app_authorization_target, matches_node,
        web_domain_origin,
    };

    #[test]
    fn manual_authenticator_setup_accepts_standard_and_older_uris() {
        let key = "A".repeat(32);
        for params in ["", "&algorithm=SHA1&digits=6&period=30"] {
            let uri = format!(
                "otpauth://totp/WorkrPi:Device%20login?secret={key}&issuer=WorkrPi{params}"
            );
            let setup = AuthenticatorSetup::new(uri.clone()).unwrap();
            assert_eq!(setup.value(AuthenticatorField::Key), key);
            assert_eq!(setup.value(AuthenticatorField::Uri), uri);
        }
        assert!(AuthenticatorSetup::new("otpauth://totp/WorkrPi?issuer=WorkrPi".into()).is_err());
    }

    #[test]
    fn web_domain_field_accepts_a_bare_host_and_a_blank_reset() {
        assert_eq!(
            web_domain_origin("  work.example.com  ").unwrap(),
            "https://work.example.com/"
        );
        assert_eq!(
            web_domain_origin("work.example.com:8443").unwrap(),
            "https://work.example.com:8443/"
        );
        assert_eq!(web_domain_origin(" ").unwrap(), "");
        assert!(web_domain_origin("https://work.example.com/?query=1").is_err());
        assert!(web_domain_origin("http://work.example.com").is_err());
    }

    #[test]
    fn app_authorization_requires_enabled_sharing_and_its_own_https_origin() {
        let mut sharing = work_host::http::Sharing {
            listening: true,
            enabled: true,
            public_url: "http://computer:13031".into(),
            node_id: "node-a".into(),
            ..Default::default()
        };
        assert!(app_authorization_target(&sharing).is_none());
        sharing.app_url = sharing.public_url.clone();
        assert!(app_authorization_target(&sharing).is_none());
        sharing.app_url = "https://computer:13032/".into();
        assert_eq!(
            app_authorization_target(&sharing),
            Some(("https://computer:13032".into(), "node-a"))
        );
        sharing.enabled = false;
        assert!(app_authorization_target(&sharing).is_none());
    }

    #[test]
    fn verified_identity_joins_aliases_and_distinguishes_reassigned_addresses() {
        let address = "http://computer:13031";
        assert!(matches_node(
            address,
            Some("a"),
            Some("https://proxy"),
            Some("a")
        ));
        assert!(!matches_node(address, Some("a"), Some(address), Some("b")));
        assert!(matches_node(address, None, Some(address), Some("a")));
        assert!(!matches_node(
            address,
            None,
            Some("https://proxy"),
            Some("a")
        ));
    }
}
