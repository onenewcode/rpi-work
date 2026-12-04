//! Dedicated inspector transport. The caller owns action authorization and panel lifetime.
//! Keep each view attached to its creating GPUI window and drop it when the panel closes.

#[cfg(target_os = "macos")]
mod mac {
    use std::{
        cell::RefCell,
        collections::HashSet,
        ffi::c_void,
        panic::{AssertUnwindSafe, catch_unwind},
        ptr::{self, NonNull},
        rc::Rc,
    };

    use gpui::{Bounds, Pixels, Window};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use serde::Deserialize;
    use serde_json::Value;

    const BRIDGE: &str = include_str!("panel_bridge.js");
    const MAX_HTML: usize = 64 * 1024;
    const MAX_ARGUMENTS: usize = 16 * 1024;
    const MAX_MESSAGE: usize = MAX_ARGUMENTS + 512;
    const MAX_PENDING: usize = 8;

    unsafe extern "C" {
        fn work_panel_create(
            host: *mut c_void,
            html: *const u8,
            html_len: usize,
            bridge: *const u8,
            bridge_len: usize,
            context: *const c_void,
            callback: unsafe extern "C" fn(*const c_void, *const u8, usize),
        ) -> *mut c_void;
        fn work_panel_mount(view: *mut c_void, host: *mut c_void, x: f64, y: f64, w: f64, h: f64);
        fn work_panel_reply(view: *mut c_void, json: *const u8, len: usize);
        fn work_panel_theme(view: *mut c_void, json: *const u8, len: usize);
        fn work_panel_event(view: *mut c_void, json: *const u8, len: usize);
        fn work_panel_destroy(view: *mut c_void);
    }

    struct Calls {
        on_call: Box<dyn Fn(String)>,
        pending: RefCell<HashSet<String>>,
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
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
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
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        {
            return None;
        }
        // The bridge writes the validated ASCII IDs verbatim and the argument last.
        // Count the original wire bytes, including JSON escaping and whitespace.
        let prefix = format!(
            r#"{{"id":"{}","action":"{}","arguments":"#,
            request.id, request.action
        );
        let argument = message.strip_prefix(&prefix)?.strip_suffix('}')?;
        (argument.len() <= MAX_ARGUMENTS).then_some(request.id)
    }

    unsafe extern "C" fn called(context: *const c_void, bytes: *const u8, len: usize) {
        if context.is_null() || len > MAX_MESSAGE || (bytes.is_null() && len != 0) {
            return;
        }
        let context = context.cast::<Calls>();
        // SAFETY: The native owner stops callbacks before dropping its strong reference.
        // Retain across on_call, which may synchronously drop the owning View.
        let calls = unsafe {
            Rc::increment_strong_count(context);
            Rc::from_raw(context)
        };
        if len == 0 {
            let _ = catch_unwind(AssertUnwindSafe(|| (calls.on_call)(String::new())));
            return;
        }
        // SAFETY: AppKit lends the NSData bytes for this call only.
        let Ok(message) = std::str::from_utf8(unsafe { std::slice::from_raw_parts(bytes, len) })
        else {
            return;
        };
        let Some(id) = request_id(message) else {
            return;
        };
        {
            let mut pending = calls.pending.borrow_mut();
            if pending.len() >= MAX_PENDING || !pending.insert(id.to_owned()) {
                return;
            }
        }
        // Rust panics must not unwind through WebKit. Release the request if the caller panics.
        if catch_unwind(AssertUnwindSafe(|| (calls.on_call)(message.to_owned()))).is_err() {
            calls.pending.borrow_mut().remove(id);
        }
    }

    fn host(window: &Window) -> Option<NonNull<c_void>> {
        match HasWindowHandle::window_handle(window).ok()?.as_raw() {
            RawWindowHandle::AppKit(host) => Some(host.ns_view),
            _ => None,
        }
    }

    pub(crate) struct View {
        native: NonNull<c_void>,
        calls: Rc<Calls>,
    }

    impl View {
        pub(crate) fn new(
            window: &Window,
            html: &str,
            on_call: impl Fn(String) + 'static,
        ) -> Result<Self, String> {
            let host = host(window).ok_or("Inspector panels require an AppKit window")?;
            if html.len() > MAX_HTML {
                return Err("Inspector panel HTML exceeds 64 KiB".into());
            }
            let calls = Rc::new(Calls {
                on_call: Box::new(on_call),
                pending: RefCell::new(HashSet::new()),
            });
            // SAFETY: GPUI owns the host NSView. Native holds it weakly and copies
            // both strings. The callback context is retained by View until revoke.
            let native = NonNull::new(unsafe {
                work_panel_create(
                    host.as_ptr(),
                    html.as_ptr(),
                    html.len(),
                    BRIDGE.as_ptr(),
                    BRIDGE.len(),
                    Rc::as_ptr(&calls).cast(),
                    called,
                )
            })
            .ok_or("Unable to create the isolated inspector panel")?;
            Ok(Self { native, calls })
        }

        pub(crate) fn mount(&self, window: &Window, bounds: Bounds<Pixels>) {
            // SAFETY: GPUI and View use AppKit on the main thread. Native checks
            // that the borrowed parent is the host supplied at creation.
            unsafe {
                work_panel_mount(
                    self.native.as_ptr(),
                    host(window).map_or(ptr::null_mut(), NonNull::as_ptr),
                    bounds.origin.x.into(),
                    bounds.origin.y.into(),
                    bounds.size.width.into(),
                    bounds.size.height.into(),
                )
            };
        }

        pub(crate) fn set_theme(&self, theme: &Value) {
            let json = theme.to_string();
            // SAFETY: Native copies the UTF-8 bytes while the main-thread view is live.
            unsafe { work_panel_theme(self.native.as_ptr(), json.as_ptr(), json.len()) };
        }

        pub(crate) fn event(&self, event: &Value) {
            let json = event.to_string();
            // SAFETY: Native copies the UTF-8 bytes on the owning AppKit thread.
            unsafe { work_panel_event(self.native.as_ptr(), json.as_ptr(), json.len()) };
        }

        /// Reply with the `id` passed to `on_call` and either `value` or a string `error`.
        /// IDs are per view and may differ from the IDs in the component's port messages.
        pub(crate) fn reply(&self, response: &Value) {
            let Some(id) = response.get("id").and_then(Value::as_str) else {
                return;
            };
            if !valid_id(id) || !self.calls.pending.borrow_mut().remove(id) {
                return;
            }
            let json = response.to_string();
            // SAFETY: Native copies the UTF-8 bytes before returning and sends
            // them as a JavaScript argument to the trusted main frame only.
            unsafe { work_panel_reply(self.native.as_ptr(), json.as_ptr(), json.len()) };
        }
    }

    impl Drop for View {
        fn drop(&mut self) {
            // SAFETY: The view is uniquely owned on the AppKit thread. Native
            // revokes IPC and releases the retained view before Calls is dropped.
            unsafe { work_panel_destroy(self.native.as_ptr()) };
        }
    }
}

#[cfg(target_os = "macos")]
pub(crate) use mac::View;

#[cfg(target_os = "linux")]
pub(crate) use super::panel_linux::View;

#[cfg(target_os = "windows")]
pub(crate) use super::panel_windows::View;

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
pub(crate) struct View;

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
impl View {
    pub(crate) fn new(
        _window: &gpui::Window,
        _html: &str,
        _on_call: impl Fn(String) + 'static,
    ) -> Result<Self, String> {
        Err("Interactive inspector panels are unavailable on this platform".into())
    }

    pub(crate) fn mount(&self, _window: &gpui::Window, _bounds: gpui::Bounds<gpui::Pixels>) {}

    pub(crate) fn set_theme(&self, _theme: &serde_json::Value) {}

    pub(crate) fn event(&self, _event: &serde_json::Value) {}

    pub(crate) fn reply(&self, _response: &serde_json::Value) {}
}
