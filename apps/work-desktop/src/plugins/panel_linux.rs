//! An ephemeral WebKitGTK view mounted in the GPUI X11 window.

use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    ffi::CString,
    os::unix::ffi::OsStrExt,
    panic::{AssertUnwindSafe, catch_unwind},
    ptr,
    rc::Rc,
    time::Duration,
};

use gpui::{AnyWindowHandle, Bounds, Pixels, Window};
use gtk::{
    glib::{self, translate::*},
    prelude::*,
};
use javascriptcore::ValueExt;
use serde::Deserialize;
use serde_json::Value;
use webkit2gtk::{
    AuthenticationRequestExt, DownloadExt, FileChooserRequestExt, LoadEvent,
    NavigationPolicyDecision, NavigationPolicyDecisionExt, NavigationType, NetworkProxyMode,
    NetworkProxySettings, PermissionRequestExt, PolicyDecisionExt, PolicyDecisionType,
    ResponsePolicyDecision, ResponsePolicyDecisionExt, SettingsExt, URIRequestExt,
    UserContentInjectedFrames, UserContentManager, UserContentManagerExt, UserScript,
    UserScriptInjectionTime, WebContextExt, WebViewExt, WebsiteDataManagerExt, ffi, gio,
};
use wry::{
    Rect, WebViewBuilder, WebViewExtUnix,
    dpi::{PhysicalPosition, PhysicalSize},
};
use x11rb::{
    connection::Connection,
    protocol::xproto::{ConnectionExt, InputFocus},
    rust_connection::RustConnection,
};

const BRIDGE: &str = include_str!("panel_bridge.js");
const WORLD: &str = "WorkInspectorPanel";
const HANDLER: &str = "workInspectorPanel";
const MAX_HTML: usize = 64 * 1024;
const MAX_ARGUMENTS: usize = 16 * 1024;
const MAX_MESSAGE: usize = MAX_ARGUMENTS + 512;
const MAX_PENDING: usize = 8;
const OUTER_DOCUMENT: &str = "<!doctype html><meta charset='utf-8'>\
    <meta name='referrer' content='no-referrer'>\
    <meta http-equiv='x-dns-prefetch-control' content='off'>\
    <style>html,body{margin:0;width:100%;height:100%;overflow:hidden}\
    iframe{display:block;border:0;width:100%;height:100%}</style><body></body>";
const RESOURCE_RULES: &[u8] = br#"[
    {"trigger":{"url-filter":".*"},"action":{"type":"block"}},
    {"trigger":{"url-filter":"^about:blank$"},"action":{"type":"ignore-previous-rules"}},
    {"trigger":{"url-filter":"^about:srcdoc$"},"action":{"type":"ignore-previous-rules"}},
    {"trigger":{"url-filter":"^data:","resource-type":["image"]},"action":{"type":"ignore-previous-rules"}}
]"#;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Configuring,
    Loading,
    Handshake,
    Ready,
    Revoked,
}

struct Panel {
    page: webkit2gtk::WebView,
    controller: UserContentManager,
    cancel: gio::Cancellable,
    stage: Cell<Stage>,
    bootstrap_navigation: Cell<Option<&'static str>>,
    html: RefCell<Option<String>>,
    theme: RefCell<Option<String>>,
    pending: RefCell<HashSet<String>>,
    on_call: Box<dyn Fn(String)>,
}

impl Panel {
    fn start(
        page: webkit2gtk::WebView,
        html: &str,
        on_call: impl Fn(String) + 'static,
    ) -> Result<Rc<Self>, String> {
        let context = page
            .context()
            .ok_or("Inspector panel has no WebKit context")?;
        let data = context
            .website_data_manager()
            .ok_or("Inspector panel has no data manager")?;
        if !page.is_ephemeral() || !context.is_ephemeral() || !data.is_ephemeral() {
            return Err("Inspector panel requires an ephemeral WebKit context".into());
        }
        let controller = page
            .user_content_manager()
            .ok_or("Inspector panel has no content manager")?;
        let settings =
            WebViewExt::settings(&page).ok_or("Inspector panel has no WebKit settings")?;
        settings.set_enable_developer_extras(false);
        settings.set_javascript_can_open_windows_automatically(false);
        settings.set_javascript_can_access_clipboard(false);
        settings.set_allow_file_access_from_file_urls(false);
        settings.set_allow_universal_access_from_file_urls(false);
        settings.set_enable_hyperlink_auditing(false);
        settings.set_enable_media(false);
        settings.set_enable_media_stream(false);
        settings.set_enable_webrtc(false);
        settings.set_enable_fullscreen(false);
        data.set_persistent_credential_storage_enabled(false);
        // WebKit's resource filter does not cover speculative connections.
        // In this private data manager every outbound HTTP route requires a
        // proxy, with no bypass list. Port zero has no receiving socket.
        let mut proxy = NetworkProxySettings::new(Some("http://127.0.0.1:0"), &[]);
        data.set_network_proxy_settings(NetworkProxyMode::Custom, Some(&mut proxy));
        page.drag_dest_unset();
        context.connect_download_started(|_, download| download.cancel());
        page.connect_context_menu(|_, _, _, _| true);
        page.connect_create(|_, _| None);
        page.connect_permission_request(|_, request| {
            request.deny();
            true
        });
        page.connect_run_file_chooser(|_, request| {
            request.cancel();
            true
        });
        page.connect_script_dialog(|_, _| true);
        page.connect_authenticate(|_, request| {
            request.cancel();
            true
        });

        // Wry installs its default handler and script even without an IPC callback.
        controller.unregister_script_message_handler("ipc");
        controller.remove_all_scripts();
        controller.add_script(&UserScript::for_world(
            BRIDGE,
            UserContentInjectedFrames::TopFrame,
            UserScriptInjectionTime::Start,
            WORLD,
            &[],
            &[],
        ));

        let panel = Rc::new(Self {
            page,
            controller,
            cancel: gio::Cancellable::new(),
            stage: Cell::new(Stage::Configuring),
            bootstrap_navigation: Cell::new(None),
            html: RefCell::new(Some(
                serde_json::to_string(html).expect("serialize panel HTML"),
            )),
            theme: RefCell::new(None),
            pending: RefCell::new(HashSet::new()),
            on_call: Box::new(on_call),
        });
        let weak = Rc::downgrade(&panel);
        panel
            .controller
            .connect_script_message_received(Some(HANDLER), move |_, result| {
                if let Some(panel) = weak.upgrade() {
                    if let Some(value) = result.js_value().filter(ValueExt::is_string) {
                        if let Some(bytes) = value.to_string_as_bytes() {
                            if let Ok(message) = std::str::from_utf8(bytes.as_ref()) {
                                panel.receive(message);
                            }
                        }
                    }
                }
            });
        if !panel
            .controller
            .register_script_message_handler_in_world(HANDLER, WORLD)
        {
            return Err("Unable to register the isolated inspector bridge".into());
        }

        let weak = Rc::downgrade(&panel);
        panel.page.connect_decide_policy(move |_, decision, kind| {
            if weak
                .upgrade()
                .is_some_and(|panel| panel.allow_navigation(decision, kind))
            {
                decision.use_();
            } else {
                decision.ignore();
            }
            true
        });
        let weak = Rc::downgrade(&panel);
        panel.page.connect_load_changed(move |page, event| {
            if event == LoadEvent::Finished {
                if let Some(panel) = weak
                    .upgrade()
                    .filter(|panel| panel.stage.get() == Stage::Loading)
                {
                    if page.uri().as_deref() != Some("about:blank") {
                        panel.fail();
                        return;
                    }
                    let Some(html) = panel.html.borrow_mut().take() else {
                        return;
                    };
                    panel.bootstrap_navigation.set(Some("about:srcdoc"));
                    panel.stage.set(Stage::Handshake);
                    panel.send(
                        "globalThis.workInspectorPanelMount(JSON.parse(json));",
                        &html,
                    );
                }
            }
        });
        let weak = Rc::downgrade(&panel);
        panel.page.connect_load_failed(move |_, _, _, _| {
            if let Some(panel) = weak
                .upgrade()
                .filter(|panel| panel.stage.get() == Stage::Loading)
            {
                panel.fail();
            }
            true
        });
        let weak = Rc::downgrade(&panel);
        panel.page.connect_web_process_terminated(move |_, _| {
            if let Some(panel) = weak.upgrade() {
                panel.fail();
            }
        });
        panel.compile_rules()?;
        let weak = Rc::downgrade(&panel);
        glib::timeout_add_local_once(Duration::from_secs(8), move || {
            if let Some(panel) = weak
                .upgrade()
                .filter(|panel| panel.stage.get() != Stage::Ready)
            {
                panel.fail();
            }
        });
        Ok(panel)
    }

    fn allow_navigation(
        &self,
        decision: &webkit2gtk::PolicyDecision,
        kind: PolicyDecisionType,
    ) -> bool {
        match kind {
            PolicyDecisionType::NavigationAction => {
                let Some(expected) = self.bootstrap_navigation.get() else {
                    return false;
                };
                let Some(mut action) = decision
                    .downcast_ref::<NavigationPolicyDecision>()
                    .and_then(NavigationPolicyDecisionExt::navigation_action)
                else {
                    return false;
                };
                if action.navigation_type() != NavigationType::Other
                    || action.is_redirect()
                    || action
                        .request()
                        .and_then(|request| request.uri())
                        .as_deref()
                        != Some(expected)
                {
                    return false;
                }
                self.bootstrap_navigation.set(None);
                true
            }
            PolicyDecisionType::Response => {
                let Some(response) = decision.downcast_ref::<ResponsePolicyDecision>() else {
                    return false;
                };
                let expected = match (self.stage.get(), response.is_main_frame_main_resource()) {
                    (Stage::Loading, true) => "about:blank",
                    (Stage::Handshake, false) => "about:srcdoc",
                    _ => return false,
                };
                response.is_mime_type_supported()
                    && response
                        .request()
                        .and_then(|request| request.uri())
                        .as_deref()
                        == Some(expected)
            }
            _ => false,
        }
    }

    fn compile_rules(self: &Rc<Self>) -> Result<(), String> {
        let directory = tempfile::Builder::new()
            .prefix("work-inspector-rules-")
            .tempdir()
            .map_err(|error| error.to_string())?;
        let path = CString::new(directory.path().as_os_str().as_bytes())
            .map_err(|error| error.to_string())?;
        let source = glib::Bytes::from_static(RESOURCE_RULES);
        let weak = Rc::downgrade(self);
        type Completion = Box<dyn FnOnce(*mut ffi::WebKitUserContentFilter)>;
        let finish: Completion = Box::new(move |filter| {
            let _directory = directory;
            if let Some(panel) = weak
                .upgrade()
                .filter(|panel| panel.stage.get() == Stage::Configuring)
            {
                if filter.is_null() {
                    panel.fail();
                } else {
                    // SAFETY: The callback owns the filter and add_filter retains it.
                    unsafe {
                        ffi::webkit_user_content_manager_add_filter(
                            panel.controller.as_ptr(),
                            filter,
                        )
                    };
                    panel.bootstrap_navigation.set(Some("about:blank"));
                    panel.stage.set(Stage::Loading);
                    panel.page.load_html(OUTER_DOCUMENT, None);
                }
            }
        });

        unsafe extern "C" fn compiled(
            store: *mut glib::gobject_ffi::GObject,
            result: *mut gio::ffi::GAsyncResult,
            callback: glib::ffi::gpointer,
        ) {
            // SAFETY: GIO returns our callback once, with the source store and result alive.
            let callback = unsafe { Box::from_raw(callback.cast::<Completion>()) };
            let filter = unsafe {
                ffi::webkit_user_content_filter_store_save_finish(
                    store.cast(),
                    result,
                    ptr::null_mut(),
                )
            };
            callback(filter);
            if !filter.is_null() {
                // SAFETY: save_finish transferred a full reference to the callback.
                unsafe { ffi::webkit_user_content_filter_unref(filter) };
            }
        }

        // SAFETY: Path and source outlive the call. GIO retains the store, bytes and
        // cancellable for its operation, then returns the allocated callback to compiled.
        unsafe {
            let store = ffi::webkit_user_content_filter_store_new(path.as_ptr());
            if store.is_null() {
                return Err("Unable to create the inspector content filter store".into());
            }
            let owner: glib::Object = from_glib_full(store.cast::<glib::gobject_ffi::GObject>());
            ffi::webkit_user_content_filter_store_save(
                store,
                c"work-inspector-panel".as_ptr(),
                source.to_glib_none().0,
                self.cancel.as_ptr(),
                Some(compiled),
                Box::into_raw(Box::new(finish)).cast(),
            );
            drop(owner);
        }
        Ok(())
    }

    fn receive(self: &Rc<Self>, message: &str) {
        if self.stage.get() == Stage::Handshake && message == "ready" {
            self.bootstrap_navigation.set(None);
            self.stage.set(Stage::Ready);
            self.send_theme();
            return;
        }
        if self.stage.get() != Stage::Ready {
            return;
        }
        let Some(id) = request_id(message) else {
            return;
        };
        {
            let mut pending = self.pending.borrow_mut();
            if pending.len() >= MAX_PENDING || !pending.insert(id.to_owned()) {
                return;
            }
        }
        if catch_unwind(AssertUnwindSafe(|| (self.on_call)(message.to_owned()))).is_err() {
            self.pending.borrow_mut().remove(id);
        }
    }

    fn send(self: &Rc<Self>, script: &str, json: &str) {
        let arguments = glib::VariantDict::new(None);
        arguments.insert("json", json);
        let weak = Rc::downgrade(self);
        self.page.call_async_javascript_function(
            script,
            Some(&arguments.end()),
            Some(WORLD),
            None,
            Some(&self.cancel),
            move |result| {
                if result.is_err() {
                    if let Some(panel) = weak.upgrade() {
                        panel.fail();
                    }
                }
            },
        );
    }

    fn send_theme(self: &Rc<Self>) {
        if self.stage.get() == Stage::Ready {
            if let Some(json) = self.theme.borrow().as_deref() {
                self.send("globalThis.workInspectorPanelTheme(json);", json);
            }
        }
    }

    fn revoke(&self) -> bool {
        if self.stage.replace(Stage::Revoked) == Stage::Revoked {
            return false;
        }
        self.bootstrap_navigation.set(None);
        self.pending.borrow_mut().clear();
        self.html.borrow_mut().take();
        self.theme.borrow_mut().take();
        self.controller
            .unregister_script_message_handler_in_world(HANDLER, WORLD);
        self.controller.remove_all_scripts();
        self.cancel.cancel();
        self.page.stop_loading();
        self.page.hide();
        true
    }

    fn fail(&self) {
        if self.revoke() {
            let _ = catch_unwind(AssertUnwindSafe(|| (self.on_call)(String::new())));
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request<'a> {
    id: &'a str,
    action: &'a str,
    #[serde(rename = "arguments")]
    _arguments: serde::de::IgnoredAny,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
}

fn request_id(message: &str) -> Option<&str> {
    if message.len() > MAX_MESSAGE {
        return None;
    }
    let request: Request<'_> = serde_json::from_str(message).ok()?;
    if !valid_id(request.id)
        || request.action.is_empty()
        || request.action.len() > 96
        || matches!(request.action, "." | "..")
        || !request
            .action
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
    {
        return None;
    }
    // The bridge serializes these validated ASCII fields verbatim and the argument last.
    let prefix = format!(
        r#"{{"id":"{}","action":"{}","arguments":"#,
        request.id, request.action
    );
    let argument = message.strip_prefix(&prefix)?.strip_suffix('}')?;
    (argument.len() <= MAX_ARGUMENTS).then_some(request.id)
}

pub(crate) struct View {
    view: wry::WebView,
    host: AnyWindowHandle,
    panel: Rc<Panel>,
    x11: RustConnection,
    bounds: Cell<Option<Rect>>,
    visible: Cell<bool>,
}

impl View {
    pub(crate) fn new(
        window: &mut Window,
        html: &str,
        on_call: impl Fn(String) + 'static,
    ) -> Result<Self, String> {
        if html.len() > MAX_HTML {
            return Err("Inspector panel HTML exceeds 64 KiB".into());
        }
        let builder = WebViewBuilder::new()
            .with_incognito(true)
            .with_focused(false)
            .with_visible(false);
        let (x11, _) = x11rb::connect(None).map_err(|error| error.to_string())?;
        let view = crate::shell::browser::build_embedded_child(window, builder)?;
        let panel = Panel::start(view.webview(), html, on_call)?;
        Ok(Self {
            view,
            host: window.window_handle(),
            panel,
            x11,
            bounds: Cell::new(None),
            visible: Cell::new(false),
        })
    }

    pub(crate) fn mount(&self, window: &Window, bounds: Bounds<Pixels>) {
        let physical = |pixels: Pixels| (f32::from(pixels) * window.scale_factor()).round();
        let x = physical(bounds.origin.x);
        let y = physical(bounds.origin.y);
        let width = physical(bounds.size.width);
        let height = physical(bounds.size.height);
        if self.panel.stage.get() == Stage::Revoked
            || window.window_handle() != self.host
            || ![x, y, width, height].into_iter().all(f32::is_finite)
            || width <= 0.0
            || height <= 0.0
        {
            self.hide();
            return;
        }
        let rect = Rect {
            position: PhysicalPosition::new(x as i32, y as i32).into(),
            size: PhysicalSize::new(width as u32, height as u32).into(),
        };
        if !self.visible.get() {
            if self.view.set_visible(true).is_err() {
                self.panel.fail();
                return;
            }
            self.visible.set(true);
        }
        let previous = self.bounds.get();
        if previous.is_none_or(|old| old.position != rect.position || old.size != rect.size) {
            if self.view.set_bounds(rect).is_err() {
                self.hide();
                self.panel.fail();
                return;
            }
            // The foreign GTK toplevel does not propagate X11's new allocation
            // to WebKit's own child window when the panel is first shown.
            let scale = f64::from(self.panel.page.scale_factor().max(1));
            let logical = rect.size.to_logical::<i32>(scale);
            let allocation = gtk::Allocation::new(0, 0, logical.width, logical.height);
            self.panel.page.size_allocate(&allocation);
            self.bounds.set(Some(rect));
        }
    }

    pub(crate) fn set_theme(&self, theme: &Value) {
        if self.panel.stage.get() != Stage::Revoked {
            let json = theme.to_string();
            if self.panel.theme.borrow().as_deref() != Some(json.as_str()) {
                self.panel.theme.replace(Some(json));
                self.panel.send_theme();
            }
        }
    }

    pub(crate) fn event(&self, event: &Value) {
        if self.panel.stage.get() == Stage::Ready {
            self.panel.send(
                "globalThis.workInspectorPanelEvent(json);",
                &event.to_string(),
            );
        }
    }

    pub(crate) fn reply(&self, response: &Value) {
        let Some(id) = response.get("id").and_then(Value::as_str) else {
            return;
        };
        if self.panel.stage.get() == Stage::Ready
            && valid_id(id)
            && self.panel.pending.borrow_mut().remove(id)
        {
            self.panel.send(
                "globalThis.workInspectorPanelReply(json);",
                &response.to_string(),
            );
        }
    }

    // GPUI reports an inactive toplevel during X11 focus transfers to this child.
    pub(crate) fn has_native_focus(&self) -> bool {
        self.visible.get() && self.focused_container().is_some()
    }

    pub(crate) fn focus_workbench(&self) {
        let Some(container) = self.focused_container() else {
            return;
        };
        if let Some(tree) = self
            .x11
            .query_tree(container)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            && tree.parent != tree.root
        {
            let _ = self
                .x11
                .set_input_focus(InputFocus::PARENT, tree.parent, x11rb::CURRENT_TIME);
            let _ = self.x11.flush();
        }
    }

    fn focused_container(&self) -> Option<u32> {
        fn xid(window: gtk::gdk::Window) -> Option<u32> {
            u32::try_from(window.downcast::<gdkx11::X11Window>().ok()?.xid()).ok()
        }
        let container = xid(self.panel.page.toplevel()?.window()?)?;
        let focus = self.x11.get_input_focus().ok()?.reply().ok()?.focus;
        (focus == container || self.panel.page.window().and_then(xid) == Some(focus))
            .then_some(container)
    }

    fn hide(&self) {
        if self.visible.replace(false) {
            self.bounds.set(None);
            self.focus_workbench();
            let _ = self.view.set_visible(false);
        }
    }
}

impl Drop for View {
    fn drop(&mut self) {
        self.hide();
        self.panel.revoke();
    }
}
