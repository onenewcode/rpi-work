//! System WebView hosted in a child window on Windows and Linux/X11.

use std::{cell::RefCell, rc::Rc};

use gpui::{Bounds, Entity, Pixels, SharedString, Subscription, Window};
use gpui_component::input::InputState;
#[cfg(target_os = "linux")]
use raw_window_handle::HasWindowHandle;
use work_viewmodel::conversation::markdown::safe_href;
use wry::{
    NewWindowResponse, Rect, WebView, WebViewBuilder,
    dpi::{PhysicalPosition, PhysicalSize},
};

#[derive(Clone)]
pub(super) struct Surface {
    pub(super) address: Entity<InputState>,
    state: Rc<RefCell<State>>,
    _address_events: Rc<Subscription>,
}

#[derive(Default)]
struct State {
    url: Option<String>,
    loaded: Option<String>,
    notice: Option<SharedString>,
    native: Option<NativeView>,
}

struct NativeView {
    view: WebView,
    bounds: Rect,
    visible: bool,
}

impl Surface {
    pub(super) fn new(address: Entity<InputState>, address_events: Subscription) -> Self {
        Self {
            address,
            state: Rc::default(),
            _address_events: Rc::new(address_events),
        }
    }

    pub(super) fn navigate(&self, url: String) {
        let mut state = self.state.borrow_mut();
        state.url = Some(url);
        state.loaded = None;
        state.notice = None;
    }

    pub(super) fn notice(&self) -> Option<SharedString> {
        self.state.borrow().notice.clone()
    }

    pub(super) fn set_notice(&self, notice: Option<SharedString>) {
        self.state.borrow_mut().notice = notice;
    }

    pub(super) fn mount(&self, window: &mut Window, bounds: Bounds<Pixels>, failure: &str) {
        let mut state = self.state.borrow_mut();
        let Some(url) = state.url.clone() else { return };
        if bounds.size.width <= gpui::px(0.) || bounds.size.height <= gpui::px(0.) {
            hide(&mut state);
            return;
        }
        // A failed mount can be retried explicitly by submitting the address again.
        let navigate = state.loaded.as_ref() != Some(&url);
        state.loaded = Some(url.clone());
        let scale = window.scale_factor();
        let physical = |pixels: Pixels| (f32::from(pixels) * scale).round();
        let bounds = Rect {
            position: PhysicalPosition::new(
                physical(bounds.origin.x) as i32,
                physical(bounds.origin.y) as i32,
            )
            .into(),
            size: PhysicalSize::new(
                physical(bounds.size.width).max(1.0) as u32,
                physical(bounds.size.height).max(1.0) as u32,
            )
            .into(),
        };
        if let Some(native) = &mut state.native {
            let result = (|| {
                if native.bounds.position != bounds.position || native.bounds.size != bounds.size {
                    native.view.set_bounds(bounds)?;
                    native.bounds = bounds;
                }
                if navigate {
                    native.view.load_url(&url)?;
                }
                if !native.visible {
                    native.view.set_visible(true)?;
                    native.visible = true;
                }
                Ok::<_, wry::Error>(())
            })();
            if let Err(error) = result {
                hide(&mut state);
                state.notice = Some(format!("{failure} {error}").into());
                window.refresh();
            }
        } else if navigate {
            match create(window, &url, bounds) {
                Ok(view) => {
                    state.native = Some(NativeView {
                        view,
                        bounds,
                        visible: true,
                    })
                }
                Err(error) => {
                    state.notice = Some(format!("{failure} {error}").into());
                    window.refresh();
                }
            }
        }
    }

    pub(super) fn restore_focus(&self) {
        if let Some(native) = self
            .state
            .borrow()
            .native
            .as_ref()
            .filter(|native| native.visible)
        {
            let _ = native.view.focus_parent();
        }
    }

    pub(super) fn hide(&self) {
        hide(&mut self.state.borrow_mut());
    }
}

fn hide(state: &mut State) {
    if let Some(native) = state.native.as_mut().filter(|native| native.visible) {
        let _ = native.view.set_visible(false);
        native.visible = false;
    }
}

fn create(window: &mut Window, url: &str, bounds: Rect) -> Result<WebView, String> {
    let builder = WebViewBuilder::new()
        .with_bounds(bounds)
        .with_incognito(true)
        .with_focused(false)
        .with_url(url)
        .with_navigation_handler(|url| safe_href(&url).is_some())
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
        .with_download_started_handler(|_, _| false);
    let view = build_embedded_child(window, builder)?;
    view.set_bounds(bounds).map_err(|error| error.to_string())?;
    Ok(view)
}

#[cfg(target_os = "linux")]
pub(crate) fn build_embedded_child(
    window: &mut Window,
    builder: WebViewBuilder<'_>,
) -> Result<WebView, String> {
    if !can_embed() {
        return Err("Embedded WebKit requires an X11 window".into());
    }
    // GPUI 0.2.2's public X11 HasWindowHandle panics. Identify this GPUI window
    // through a temporary title, independent of focus and window manager state.
    let marker = format!(
        "{} {:?}",
        crate::PRODUCT_NAME,
        Window::window_handle(window).window_id()
    );
    window.set_window_title(&marker);
    let xid = workbench_xid(&marker);
    window.set_window_title(crate::PRODUCT_NAME);
    let parent = X11Parent {
        _window: window,
        xid: xid.map_err(|error| error.to_string())?.into(),
    };
    if !gtk::is_initialized_main_thread() {
        gtk::gdk::set_allowed_backends("x11");
        gtk::init().map_err(|error| error.to_string())?;
    }
    builder
        .build_as_child(&parent)
        .map_err(|error| error.to_string())
}

#[cfg(target_os = "windows")]
fn build_embedded_child(window: &Window, builder: WebViewBuilder<'_>) -> Result<WebView, String> {
    builder
        .build_as_child(window)
        .map_err(|error| error.to_string())
}

pub(super) fn can_embed() -> bool {
    #[cfg(target_os = "linux")]
    {
        gpui::guess_compositor() == "X11"
    }
    #[cfg(target_os = "windows")]
    {
        true
    }
}

#[cfg(target_os = "linux")]
struct X11Parent<'a> {
    _window: &'a Window,
    xid: libc::c_ulong,
}

#[cfg(target_os = "linux")]
impl HasWindowHandle for X11Parent<'_> {
    fn window_handle(
        &self,
    ) -> Result<raw_window_handle::WindowHandle<'_>, raw_window_handle::HandleError> {
        let handle = raw_window_handle::XlibWindowHandle::new(self.xid);
        // SAFETY: The synthesized Xlib handle borrows the live GPUI X11 window for this call.
        Ok(unsafe { raw_window_handle::WindowHandle::borrow_raw(handle.into()) })
    }
}

#[cfg(target_os = "linux")]
fn workbench_xid(marker: &str) -> Result<u32, Box<dyn std::error::Error>> {
    use x11rb::{
        connection::Connection,
        protocol::xproto::{AtomEnum, ConnectionExt},
    };
    let (connection, screen) = x11rb::connect(None)?;
    let root = connection.setup().roots[screen].root;
    let clients = connection
        .intern_atom(true, b"_NET_CLIENT_LIST")?
        .reply()?
        .atom;
    let pid = connection.intern_atom(true, b"_NET_WM_PID")?.reply()?.atom;
    if pid == 0 {
        return Err("X11 window ownership is unavailable".into());
    }
    let mut windows = if clients == 0 {
        Vec::new()
    } else {
        connection
            .get_property(false, root, clients, AtomEnum::WINDOW, 0, 4096)?
            .reply()?
            .value32()
            .into_iter()
            .flatten()
            .collect()
    };
    windows.extend(connection.query_tree(root)?.reply()?.children);
    if windows.len() > 8192 {
        return Err("X11 root window has too many children".into());
    }
    windows.sort_unstable();
    windows.dedup();
    let mut matched = None;
    for xid in windows {
        let title = connection
            .get_property(false, xid, AtomEnum::WM_NAME, AtomEnum::STRING, 0, 64)?
            .reply();
        if !title.is_ok_and(|title| title.value == marker.as_bytes()) {
            continue;
        }
        let owner = connection
            .get_property(false, xid, pid, AtomEnum::CARDINAL, 0, 1)?
            .reply();
        if owner.ok().and_then(|reply| reply.value32()?.next()) == Some(std::process::id())
            && matched.replace(xid).is_some()
        {
            return Err("Ambiguous WorkrPi X11 window".into());
        }
    }
    matched.ok_or_else(|| "Could not identify the WorkrPi X11 window".into())
}
