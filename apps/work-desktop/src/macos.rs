use std::{ffi::c_void, time::Duration};

use gpui::{App, Window};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

const ICON: &[u8] = include_bytes!("../../../assets/branding/rpi-256.png");

unsafe extern "C" {
    fn work_mac_install_icons(view: *mut c_void, bytes: *const u8, length: usize) -> bool;
    fn work_mac_show_workbench();
    fn work_mac_hide_workbench() -> bool;
    fn work_mac_double_click_interval() -> f64;
}

pub(crate) fn double_click_interval() -> Duration {
    // SAFETY: Called from the AppKit event thread. The function takes no pointers.
    Duration::from_secs_f64(unsafe { work_mac_double_click_interval() })
}

pub(crate) fn install(window: &Window, cx: &App) {
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::AppKit(host) = handle.as_raw() else {
        return;
    };
    // SAFETY: GPUI calls this on the AppKit thread. The handle borrows a live NSView
    // and AppKit copies the static PNG bytes before returning.
    let installed =
        unsafe { work_mac_install_icons(host.ns_view.as_ptr(), ICON.as_ptr(), ICON.len()) };
    if installed {
        window.on_window_should_close(cx, |_, _| {
            // SAFETY: GPUI invokes this callback on the AppKit thread.
            !unsafe { work_mac_hide_workbench() }
        });
    }
}

pub(crate) fn show_workbench() {
    // SAFETY: This is called from GPUI's AppKit reopen handler.
    unsafe { work_mac_show_workbench() };
}
