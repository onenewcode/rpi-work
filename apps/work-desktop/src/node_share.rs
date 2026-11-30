//! One-time authorization and QR import for node connections.

use std::{
    rc::Rc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use gpui::{
    Bounds, Context, FocusHandle, FontWeight, Pixels, Task, Window, canvas, div, fill, point,
    prelude::*, px, size,
};
use work_host::http::MobileAuthorization;
#[cfg(any(target_os = "macos", test))]
use work_viewmodel::connection::normalize_address;

use super::Shell;
#[cfg(any(target_os = "macos", test))]
use crate::data::NodeAuthorization;

pub(super) struct Share {
    pub(super) open: bool,
    pub(super) trigger: FocusHandle,
    pub(super) scope: FocusHandle,
    pending: Option<Task<()>>,
    ready: Option<(String, Qr)>,
    expiry: Option<Task<()>>,
    error: Option<String>,
}

impl Share {
    pub(super) fn new(cx: &Context<Shell>) -> Self {
        Self {
            open: false,
            trigger: cx.focus_handle(),
            scope: cx.focus_handle(),
            pending: None,
            ready: None,
            expiry: None,
            error: None,
        }
    }
}

#[derive(Clone)]
struct Qr {
    side: usize,
    modules: Rc<[u8]>,
}

#[cfg(target_os = "macos")]
fn encode_qr(payload: &str) -> Option<Qr> {
    unsafe extern "C" {
        fn work_qr_modules(
            bytes: *const u8,
            length: usize,
            modules: *mut u8,
            capacity: usize,
        ) -> usize;
    }
    const MAX_SIDE: usize = 185;
    let mut modules = vec![0; MAX_SIDE * MAX_SIDE];
    // The native encoder fills at most `capacity` bytes and borrows both buffers for this call.
    let side = unsafe {
        work_qr_modules(
            payload.as_ptr(),
            payload.len(),
            modules.as_mut_ptr(),
            modules.len(),
        )
    };
    if !(1..=MAX_SIDE).contains(&side) {
        return None;
    }
    modules.truncate(side * side);
    Some(Qr {
        side,
        modules: modules.into(),
    })
}

#[cfg(not(target_os = "macos"))]
fn encode_qr(_: &str) -> Option<Qr> {
    None
}

#[cfg(any(target_os = "macos", test))]
pub(super) enum NodeCode {
    Address(String),
    Authorization(String, NodeAuthorization),
}

#[cfg(target_os = "macos")]
pub(super) fn scan_node_code(path: std::path::PathBuf) -> Result<NodeCode, String> {
    use std::io::Read;

    unsafe extern "C" {
        fn work_scan_qr(bytes: *const u8, length: usize, text: *mut u8, capacity: usize) -> usize;
    }
    const MAX_IMAGE: u64 = 20 * 1024 * 1024;
    if !std::fs::metadata(&path).is_ok_and(|info| info.is_file()) {
        return Err("请选择一张图片。".into());
    }
    let mut image = Vec::new();
    let file = std::fs::File::open(path).map_err(|_| "无法打开图片。")?;
    file.take(MAX_IMAGE + 1)
        .read_to_end(&mut image)
        .map_err(|_| "无法读取图片。")?;
    if image.len() as u64 > MAX_IMAGE {
        return Err("图片不能超过 20 MB。".into());
    }
    let mut text = [0; 8192];
    // Vision reads the image synchronously and copies at most `capacity` bytes.
    let count = unsafe { work_scan_qr(image.as_ptr(), image.len(), text.as_mut_ptr(), text.len()) };
    let raw = text
        .get(..count)
        .filter(|text| !text.is_empty())
        .and_then(|text| std::str::from_utf8(text).ok())
        .ok_or("请选择含有一个清晰二维码的图片。")?;
    parse_node_code(raw, unix_seconds())
}

#[cfg(any(target_os = "macos", test))]
fn parse_node_code(raw: &str, now: u64) -> Result<NodeCode, String> {
    let decoded = work_viewmodel::qr::open(raw)?;
    if !decoded.starts_with('{') {
        return normalize_address(&decoded, true).map(NodeCode::Address);
    }
    let value: serde_json::Value =
        serde_json::from_str(&decoded).map_err(|_| "无法解析节点二维码。")?;
    let version = value["v"].as_u64();
    let kind = value["type"].as_str();
    if (version, kind) == (Some(2), Some("rpi-work-node-auth")) {
        return Err("请使用 RPI Work App 扫描此授权二维码。".into());
    }
    let address = normalize_address(
        value["address"].as_str().ok_or("二维码缺少节点地址。")?,
        true,
    )?;
    let fields = value.as_object().map(|object| object.len());
    match (version, kind, fields) {
        (Some(1), Some("rpi-work-node-address"), Some(3)) => Ok(NodeCode::Address(address)),
        (Some(1), Some("rpi-work-node-auth"), Some(6)) => {
            let ticket = value["ticket"]
                .as_str()
                .filter(|ticket| {
                    ticket.len() == 64
                        && ticket
                            .bytes()
                            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
                })
                .ok_or("二维码中的授权凭据无效。")?;
            let node_id = value["nodeId"]
                .as_str()
                .filter(|id| !id.trim().is_empty() && !id.chars().any(char::is_control))
                .ok_or("二维码中的节点标识无效。")?;
            let expires_at = value["expiresAt"]
                .as_u64()
                .filter(|expiry| *expiry > now && *expiry <= now.saturating_add(180))
                .ok_or("二维码已过期或时间无效，请重新扫码。")?;
            Ok(NodeCode::Authorization(
                address,
                NodeAuthorization {
                    ticket: ticket.into(),
                    node_id: node_id.into(),
                    expires_at,
                },
            ))
        }
        _ => Err("请选择 RPI Work 节点地址或授权二维码。".into()),
    }
}

impl Qr {
    fn element(&self) -> impl IntoElement {
        let code = self.clone();
        canvas(
            |_, _, _| (),
            move |bounds: Bounds<Pixels>, (), window, _| {
                let max_side = bounds.size.width.min(bounds.size.height);
                let module = (max_side / (code.side + 8) as f32).floor();
                let side = module * (code.side + 8) as f32;
                let origin = bounds.origin
                    + point(
                        (bounds.size.width - side) / 2.0,
                        (bounds.size.height - side) / 2.0,
                    );
                window.paint_quad(fill(Bounds::new(origin, size(side, side)), gpui::white()));
                for (row, modules) in code.modules.chunks_exact(code.side).enumerate() {
                    for (column, _) in modules
                        .iter()
                        .enumerate()
                        .filter(|(_, value)| **value < 128)
                    {
                        let position =
                            origin + point(module * (column + 4) as f32, module * (row + 4) as f32);
                        window.paint_quad(fill(
                            Bounds::new(position, size(module, module)),
                            gpui::black(),
                        ));
                    }
                }
            },
        )
        .w_full()
        .h(px(208.0))
    }
}

fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

fn authorization_payload(
    address: &str,
    expected: &str,
    grant: MobileAuthorization,
    now: u64,
) -> Result<String, String> {
    if grant.node_id != expected {
        return Err("授权的节点与分享地址不匹配。".into());
    }
    if grant.ticket.is_empty()
        || grant.expires_at <= now
        || grant.expires_at > now.saturating_add(120)
    {
        return Err("授权已过期或有效期无效。".into());
    }
    Ok(serde_json::json!({
        "v": 2,
        "type": "rpi-work-node-auth",
        "address": address,
        "ticket": grant.ticket,
        "expiresAt": grant.expires_at,
        "nodeId": grant.node_id,
        "certSha256": grant.cert_sha256,
    })
    .to_string())
}

impl Shell {
    pub(super) fn show_node_share(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reset_node_share();
        self.node_share.open = true;
        self.node_share.scope.focus(window);
        cx.notify();
    }

    pub(super) fn reset_node_share(&mut self) {
        let share = &mut self.node_share;
        share.open = false;
        share.pending = None;
        share.ready = None;
        share.expiry = None;
        share.error = None;
    }

    pub(super) fn node_share_busy(&self) -> bool {
        self.node_share.pending.is_some()
    }

    pub(super) fn close_node_share(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reset_node_share();
        self.input_dragging = false;
        self.node_share.trigger.focus(window);
        cx.notify();
    }

    fn generate_node_qr(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.node_share.open || self.node_share.ready.is_some() || self.node_share_busy() {
            return;
        }
        let (Some(node), Some((address, expected))) = (&self.node, self.app_authorization_target())
        else {
            return;
        };
        let expected = expected.to_owned();
        let issuance = node.issue_mobile_authorization(address.clone());
        self.node_share.error = None;
        window.prevent_default();
        self.node_share.scope.focus(window);
        self.node_share.pending = Some(cx.spawn_in(window, async move |this, cx| {
            let result = issuance
                .await
                .unwrap_or_else(|_| Err("无法签发授权。".into()))
                .and_then(|grant| {
                    let expiry = grant.expires_at;
                    let payload =
                        authorization_payload(&address, &expected, grant, unix_seconds())?;
                    encode_qr(&payload)
                        .map(|code| (code, expiry))
                        .ok_or_else(|| "无法生成授权二维码。".into())
                });
            let _ = cx.update(|window, cx| {
                let _ = this.update(cx, |shell, cx| {
                    shell.node_share.pending = None;
                    match result {
                        Ok((code, expiry)) => {
                            shell.node_share.ready = Some((address, code));
                            shell.node_share.scope.focus(window);
                            let delay = Duration::from_secs(expiry.saturating_sub(unix_seconds()));
                            let timer = cx.background_executor().timer(delay);
                            shell.node_share.expiry = Some(cx.spawn(async move |this, cx| {
                                timer.await;
                                let _ = this.update(cx, |shell, cx| {
                                    shell.node_share.ready = None;
                                    shell.node_share.error =
                                        Some("授权已过期，请重新签发。".into());
                                    cx.notify();
                                });
                            }));
                        }
                        Err(error) => shell.node_share.error = Some(error),
                    }
                    cx.notify();
                });
            });
        }));
        cx.notify();
    }

    pub(super) fn node_share_dialog(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette;
        let share = &self.node_share;
        let busy = self.node_share_busy();
        let ready = share.ready.is_some();
        let target = self.app_authorization_target();
        let can_issue = target.is_some() && !busy;
        let summary = self.tr(
            "请使用可信设备上的 RPI Work App 扫码。授权仅可使用一次，最多有效两分钟。",
            "Scan with the RPI Work App on a trusted device. The code can be used once and expires within two minutes.",
        );
        let dialog = div()
            .id("node-share-dialog")
            .track_focus(&share.scope)
            .tab_index(0)
            .tab_stop(false)
            .tab_group()
            .on_key_down(
                cx.listener(|shell, event: &gpui::KeyDownEvent, window, cx| {
                    if shell.node_share.scope.is_focused(window)
                        && event.keystroke.key == "enter"
                        && !event.is_held
                        && !event.keystroke.modifiers.modified()
                    {
                        shell.generate_node_qr(window, cx);
                        cx.stop_propagation();
                    }
                }),
            )
            .w_full()
            .max_w(px(440.0))
            .max_h_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_3()
            .p(px(20.0))
            .rounded(px(16.0))
            .border_1()
            .border_color(palette.line)
            .bg(palette.bg)
            .shadow_lg()
            .child(
                self.text(
                    self.tr("App 扫码授权", "App QR Authorization"),
                    17.0,
                    palette.text,
                )
                .font_weight(FontWeight::SEMIBOLD),
            )
            .child(self.text(summary, 13.0, palette.muted))
            .when_some(share.ready.as_ref(), |dialog, (address, code)| {
                dialog
                    .child(code.element())
                    .child(self.text(address.clone(), 12.0, palette.muted).truncate())
            })
            .when(!ready, |dialog| match target {
                Some((address, _)) => dialog
                    .child(self.text(
                        self.tr("App HTTPS 地址", "App HTTPS Address"),
                        13.0,
                        palette.text,
                    ))
                    .child(self.text(address, 12.0, palette.muted)),
                None => dialog.child(self.text(
                    self.tr(
                        "本机 App HTTPS 地址不可用。",
                        "The local App HTTPS address is unavailable.",
                    ),
                    13.0,
                    palette.muted,
                )),
            })
            .when_some(share.error.as_ref(), |dialog, error| {
                dialog.child(self.text(error.clone(), 13.0, palette.danger))
            })
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        self.dialog_button(
                            "close-node-authorization",
                            if ready {
                                self.tr("完成", "Done")
                            } else {
                                self.tr("取消", "Cancel")
                            },
                            true,
                            ready,
                        )
                        .tab_index(0)
                        .on_click(
                            cx.listener(|shell, _, window, cx| shell.close_node_share(window, cx)),
                        ),
                    )
                    .when(!ready, |actions| {
                        let label = if busy {
                            self.tr("正在签发…", "Issuing…")
                        } else {
                            self.tr("签发授权", "Issue Code")
                        };
                        actions.child(
                            self.dialog_button("issue-node-authorization", label, can_issue, true)
                                .when(can_issue, |button| {
                                    button.tab_index(0).on_click(cx.listener(
                                        |shell, _, window, cx| shell.generate_node_qr(window, cx),
                                    ))
                                }),
                        )
                    }),
            );
        div()
            .id("node-share-scrim")
            .absolute()
            .inset_0()
            .occlude()
            .bg(gpui::rgba(if self.dark { 0x00000070 } else { 0x00000030 }))
            .flex()
            .items_center()
            .justify_center()
            .p_4()
            .child(dialog)
    }
}

#[cfg(test)]
mod tests {
    use super::{MobileAuthorization, NodeCode, authorization_payload, parse_node_code};

    #[test]
    fn app_authorization_qr_includes_the_pin_and_requires_a_matching_node_and_short_expiry() {
        let grant = |node: &str, expires_at| MobileAuthorization {
            ticket: "a".repeat(64),
            expires_at,
            node_id: node.into(),
            cert_sha256: "b".repeat(64),
        };
        let address = "https://work.example.invalid:13032";
        let payload = authorization_payload(address, "node-a", grant("node-a", 120), 60).unwrap();
        let value: serde_json::Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(
            value,
            serde_json::json!({
                "v": 2,
                "type": "rpi-work-node-auth",
                "address": address,
                "ticket": "a".repeat(64),
                "expiresAt": 120,
                "nodeId": "node-a",
                "certSha256": "b".repeat(64),
            })
        );
        let encoded = work_viewmodel::qr::seal(&payload);
        for raw in [&payload, &encoded] {
            assert_eq!(
                parse_node_code(raw, 60).err().as_deref(),
                Some("请使用 RPI Work App 扫描此授权二维码。")
            );
        }
        assert!(authorization_payload(address, "node-a", grant("node-b", 120), 60).is_err());
        assert!(authorization_payload(address, "node-a", grant("node-a", 60), 60).is_err());
        assert!(authorization_payload(address, "node-a", grant("node-a", 180), 60).is_ok());
        assert!(authorization_payload(address, "node-a", grant("node-a", 181), 60).is_err());
    }

    #[test]
    fn previously_generated_authorization_codes_can_still_be_imported() {
        let address = "http://work.example.invalid:13031";
        let payload = serde_json::json!({
            "v": 1,
            "type": "rpi-work-node-auth",
            "address": address,
            "ticket": "a".repeat(64),
            "expiresAt": 120,
            "nodeId": "node-a",
        })
        .to_string();
        let encoded = work_viewmodel::qr::seal(&payload);
        for raw in [&payload, &encoded] {
            let Ok(NodeCode::Authorization(scanned, code)) = parse_node_code(raw, 60) else {
                panic!("expected a desktop authorization QR");
            };
            assert_eq!(scanned, address);
            assert_eq!(code.node_id, "node-a");
            assert_eq!(code.expires_at, 120);
            assert_eq!(code.ticket, "a".repeat(64));
            assert!(parse_node_code(raw, 120).is_err());
        }
    }

    #[test]
    fn previously_generated_address_codes_can_still_be_imported() {
        let address = "https://work.example.invalid";
        let encoded = work_viewmodel::qr::seal(
            r#"{"v":1,"type":"rpi-work-node-address","address":"https://work.example.invalid"}"#,
        );
        for raw in [address, &encoded] {
            assert!(matches!(
                parse_node_code(raw, 60),
                Ok(NodeCode::Address(scanned)) if scanned == address
            ));
        }
    }
}
