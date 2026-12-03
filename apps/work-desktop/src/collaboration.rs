//! The connected node and credential-free nearby discovery.

use std::time::Duration;

use gpui::{
    App, ClipboardItem, Context, CursorStyle, Div, FocusHandle, FontWeight, SharedString, Stateful,
    Task, Window, WindowHandle, div, prelude::*, px,
};
use work_client::DiscoveredNode;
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
    nearby: Option<Result<Vec<DiscoveredNode>, ()>>,
    copied: Option<String>,
    local: Option<work_host::http::Sharing>,
    local_pending: Option<Task<()>>,
    setup_pending: Option<Task<()>>,
    setup_result: Option<Result<(), String>>,
    local_error: Option<String>,
    modal: Option<(Modal, FocusHandle)>,
    port_notice: Option<String>,
    password_result: Option<Result<(), String>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ConnectionList {
    Recent,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Modal {
    Discovery,
    Web,
    SharingPassword,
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
            || !self.local_collaboration_enabled()
            || self.collaboration.local_pending.is_some()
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
            Some(_) if !self.local_collaboration_enabled() => {
                return Err(self.tr(
                    "需要启用本机协同并重启 WorkrPi。",
                    "Enable Local Collaboration and restart WorkrPi first.",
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
        let sharing = self.local_access()?;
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
        } else if !sharing.listening && !sharing.status.is_empty() {
            Err(&sharing.status)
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
        if self.local_collaboration_enabled() || self.collaboration.setup_pending.is_some() {
            return;
        }
        self.collaboration.setup_result = None;
        let task = cx.background_executor().spawn(async {
            let path = work_host::setup::runtime_executable()?;
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|error| error.to_string())?;
            runtime.block_on(work_host::setup::prepare_collaboration(&path))
        });
        self.collaboration.setup_pending = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |shell, cx| {
                shell.collaboration.setup_pending = None;
                shell.collaboration.setup_result = Some(result);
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
            self.tr("要让其他设备访问本机，请启用本机协同。需要时会安装 rpi-node。", "Enable local collaboration to allow access from other devices. rpi-node will be installed if needed.")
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
                    div().child(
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
        let refresh = if !local || needs_setup || panel.local_pending.is_some() {
            self.unavailable_control(
                refresh,
                access
                    .err()
                    .unwrap_or_else(|| self.tr("正在刷新状态…", "Refreshing status…")),
            )
        } else {
            refresh.on_click(cx.listener(|shell, _, _, cx| shell.refresh_local_sharing(None, cx)))
        };
        let password =
            self.collaboration_button("set-sharing-password", self.tr("设置密码", "Set Password"));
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
                .child(self.node_sharing_entry(password, access, cx)))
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

    fn web_entry(&self, access: Result<bool, &str>, cx: &Context<Self>) -> Div {
        let address = match access {
            Ok(true) => self
                .local_access()
                .ok()
                .and_then(|sharing| normalize_address(&sharing.web.url, false).ok())
                .ok_or_else(|| self.tr("尚无可用的网页地址。", "No web address is available yet.")),
            Ok(false) => Err(self.tr("请先开启 Web 访问。", "Turn on Web Access first.")),
            Err(reason) => Err(reason),
        };
        let open = self.collaboration_button("open-web", self.tr("打开网页", "Open Web Page"));
        let (copy, open) = match address.as_deref() {
            Ok(url) => {
                let copy = self.copy_node_address(
                    "copy-web",
                    self.tr("复制网页地址", "Copy Web Address"),
                    url,
                    cx,
                );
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
            let result = read.await.map_err(|_| ());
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
        match modal {
            Modal::SharingPassword => {
                self.collaboration.password_result = None;
                self.search.focus.focus(window);
            }
            Modal::Discovery => self.refresh_nearby_nodes(cx),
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
        self.stop_nearby_discovery();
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

    pub(super) fn save_sharing_password(&mut self, cx: &mut Context<Self>) {
        let Some(node) = self.node.as_ref().filter(|node| node.is_local()) else {
            return;
        };
        if !self.editing_sharing_password()
            || self.collaboration.local_pending.is_some()
            || !self.search.buffer.is_committed()
        {
            return;
        }
        let password = &self.search.buffer.text;
        if password.trim().is_empty()
            || password.len() > 512
            || password.chars().any(char::is_control)
        {
            self.collaboration.password_result = Some(Err(self
                .tr(
                    "请输入不含控制字符的密码，最多 512 字节。",
                    "Enter a password of up to 512 bytes without control characters.",
                )
                .into()));
            cx.notify();
            return;
        }
        let read = node.save_sharing_password(std::mem::take(&mut self.search.buffer.text));
        self.search.clear();
        self.collaboration.password_result = None;
        self.collaboration.local_pending = Some(cx.spawn(async move |this, cx| {
            let result = read.await.unwrap_or_else(|error| Err(error.to_string()));
            let _ = this.update(cx, |shell, cx| {
                shell.collaboration.local_pending = None;
                shell.collaboration.password_result = Some(result);
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn sharing_password_body(&self, cx: &mut Context<Self>) -> Div {
        let palette = self.palette;
        let panel = &self.collaboration;
        let busy = panel.local_pending.is_some();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(self.text(
                self.tr(
                    "共享密码用于 WorkrPi、手机 App 和浏览器登录。新密码在下次启动 WorkrPi 时生效。",
                    "WorkrPi, the mobile app, and browsers use this shared password. The new password takes effect the next time WorkrPi starts.",
                ),
                13.0,
                palette.muted,
            ))
            .child(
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
                            "save-sharing-password",
                            if busy { self.tr("正在保存…", "Saving…") } else { self.tr("保存密码", "Save Password") },
                            !busy,
                            true,
                        )
                        .tab_index(0)
                        .on_click(cx.listener(|shell, _, _, cx| shell.save_sharing_password(cx))),
                    ),
            )
            .when_some(panel.password_result.as_ref(), |body, result| {
                let (text, color) = match result {
                    Ok(()) => (self.tr("密码已保存，重启 WorkrPi 后生效。", "Password saved. Restart WorkrPi to apply it."), palette.text),
                    Err(error) => (error.as_str(), palette.danger),
                };
                body.child(self.text(text.to_owned(), 13.0, color))
            })
    }

    pub(super) fn collaboration_modal(&self, height: f32, cx: &mut Context<Self>) -> Option<Div> {
        let (modal, scope) = self.collaboration.modal.as_ref()?;
        let (title, body) = match modal {
            Modal::SharingPassword => (
                self.tr("设置共享密码", "Set Shared Password"),
                self.sharing_password_body(cx),
            ),
            Modal::Discovery => (
                self.tr("查找附近节点", "Find Nearby Nodes"),
                self.nearby_connections(cx),
            ),
            Modal::Web => (
                self.tr("Web 访问", "Web Access"),
                self.web_settings_body(cx),
            ),
        };
        Some(self.settings_modal(
            ("collaboration-modal", title),
            scope,
            height,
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
            .child(self.web_entry(access, cx))
            .when(sharing.is_some() && access.is_err(), |body| body.child(self.work_web_setup_guide()))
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

    pub(super) fn collaboration_current_node(&self, window: &Window, cx: &Context<Self>) -> Div {
        self.local_node_setup_card(cx)
            .unwrap_or_else(|| self.current_node_card(other_nodes(window, cx), cx))
    }

    pub(super) fn collaboration_clients(&self, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(self.outgoing_connections(cx))
            .child(self.app_download(cx))
    }

    fn app_download(&self, cx: &Context<Self>) -> Div {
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
            card.child(
                div()
                    .w(px(188.0))
                    .max_w_full()
                    .child(code.element(px(188.0))),
            )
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
                    body.child(div().flex().child(self.node_address(&address).flex_1()))
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap_2()
                                .child(self.copy_node_address(
                                    "copy-current",
                                    self.tr("复制节点地址", "Copy Node Address"),
                                    &address,
                                    cx,
                                )),
                        )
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

    fn outgoing_connections(&self, cx: &Context<Self>) -> Div {
        let palette = self.palette;
        let notice = self.node_connection_notice();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(self.collaboration_heading(self.tr("连接其他节点", "Connect to Another Node")))
            .child(self.text(
                self.tr(
                    "在新窗口打开节点，继续保留当前工作。",
                    "Open a node in a new window and keep your current work open.",
                ),
                12.0,
                palette.muted,
            ))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        self.dialog_button(
                            "manual-node-address",
                            self.tr("输入地址", "Enter Address"),
                            true,
                            true,
                        )
                        .tab_index(0)
                        .on_click(cx.listener(|shell, _, window, cx| {
                            shell.show_node_connection(None, window, cx)
                        })),
                    )
                    .when(cfg!(target_os = "macos"), |row| {
                        #[cfg(target_os = "macos")]
                        let row =
                            row.child(
                                self.collaboration_button(
                                    "scan-node-address",
                                    self.tr("从二维码图片连接", "Connect from a QR Image"),
                                )
                                .on_click(cx.listener(
                                    |shell, _, window, cx| shell.choose_node_qr(window, cx),
                                )),
                            );
                        row
                    })
                    .child(
                        self.collaboration_button(
                            "nearby-nodes",
                            self.tr("查找附近节点", "Find Nearby Nodes"),
                        )
                        .on_click(cx.listener(|shell, _, window, cx| {
                            shell.open_collaboration_modal(Modal::Discovery, window, cx)
                        })),
                    )
                    .child(self.connection_list_button(
                        "recent-connections",
                        self.tr("最近连接", "Recent Connections"),
                        ConnectionList::Recent,
                        cx,
                    )),
            )
            .when_some(notice, |body, notice| {
                body.child(self.text(notice.to_owned(), 13.0, palette.muted))
            })
            .when(
                self.collaboration.connections == Some(ConnectionList::Recent),
                |body| body.child(self.recent_connections(cx)),
            )
    }

    fn connection_list_button(
        &self,
        id: &'static str,
        label: &'static str,
        list: ConnectionList,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let active = self.collaboration.connections == Some(list);
        self.collaboration_button(id, label)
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
        self.divided_group()
            .when(!loading, |group| {
                group.child(
                    div().flex().justify_end().child(
                        self.collaboration_button(
                            "refresh-nearby-nodes",
                            self.tr("重新查找", "Refresh"),
                        )
                        .on_click(cx.listener(|shell, _, _, cx| shell.refresh_nearby_nodes(cx))),
                    ),
                )
            })
            .child(self.nearby_nodes(cx))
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
                    current.then_some(self.tr("当前窗口", "Current Window")),
                    "connect-recent",
                    cx,
                )
            }))
    }

    fn nearby_nodes(&self, cx: &Context<Self>) -> Div {
        let palette = self.palette;
        let status = if self.collaboration.discovery.is_some() {
            self.tr(
                "正在查找此设备同一局域网中的节点…",
                "Looking for nodes on this local network…",
            )
        } else {
            match &self.collaboration.nearby {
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
                                Some(detail),
                                "connect-nearby",
                                cx,
                            ))
                        })
                        .peekable();
                    if rows.peek().is_some() {
                        return div().children(rows);
                    }
                    self.tr(
                        "未发现其他节点。可以直接输入地址。",
                        "No other nodes found. You can enter an address directly.",
                    )
                }
                Some(Err(())) => self.tr(
                    "局域网发现失败。可以刷新重试或直接输入地址。",
                    "Discovery failed. Refresh to retry or enter an address directly.",
                ),
                None => self.tr(
                    "刷新以查找同一局域网中发布的节点。",
                    "Refresh to look for nodes on this local network.",
                ),
            }
        };
        div().child(self.text(status, 12.0, palette.muted))
    }

    fn connection_row(
        &self,
        address: &str,
        identity: Option<&str>,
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
        let address = match access {
            Ok(true) => self.collaboration_address().ok_or_else(|| {
                self.tr(
                    "尚无可用的跨设备节点地址。",
                    "No node address for other devices is available yet.",
                )
            }),
            Ok(false) => Err(needs_sharing),
            Err(reason) => Err(reason),
        };
        let copy_label = self.tr("复制节点地址", "Copy Node Address");
        let copy = match address.as_deref() {
            Ok(address) => self.copy_node_address("copy-node", copy_label, address, cx),
            Err(reason) => {
                self.unavailable_control(self.collaboration_button("copy-node", copy_label), reason)
            }
        };
        let authorization = self.collaboration_button(
            "authorize-device",
            self.tr("App 扫码授权", "App QR Authorization"),
        );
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
                    .child(authorization)
                    .child(copy),
            )
            .when_some(address.ok(), |body, address| {
                body.child(div().flex().child(self.node_address(&address).flex_1()))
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

    fn copy_node_address(
        &self,
        kind: &'static str,
        label: &'static str,
        address: &str,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let copied = self.collaboration.copied.as_deref() == Some(kind);
        let address = address.to_owned();
        self.collaboration_button(
            kind,
            if copied {
                self.tr("已复制", "Copied")
            } else {
                label
            },
        )
        .on_click(cx.listener(move |shell, _, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(address.clone()));
            shell.collaboration.copied = Some(kind.into());
            cx.notify();
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::{app_authorization_target, matches_node};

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
