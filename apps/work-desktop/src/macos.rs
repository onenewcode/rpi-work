use std::{cell::OnceCell, ffi::c_void, time::Duration};

use gpui::{App, AsyncApp, KeyBinding, Menu, MenuItem, Window, actions};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

const DOCK_ICON: &[u8] = include_bytes!("../../../assets/branding/rpi-macos-256.png");
const MENU_ICON: &[u8] = include_bytes!("../../../assets/branding/rpi-256.png");

actions!(workbench, [Quit]);

pub(crate) fn install_app_menu(cx: &mut App) {
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.bind_keys([KeyBinding::new("cmd-q", Quit, None)]);
    cx.set_menus(vec![Menu {
        name: crate::PRODUCT_NAME.into(),
        items: vec![MenuItem::action("退出 WorkrPi", Quit)],
    }]);
}

thread_local! {
    static APP: OnceCell<AsyncApp> = const { OnceCell::new() };
}

unsafe extern "C" {
    fn work_mac_install_icons(
        view: *mut c_void,
        dock_bytes: *const u8,
        dock_length: usize,
        menu_bytes: *const u8,
        menu_length: usize,
        open_background_mode: extern "C" fn(),
    ) -> bool;
    fn work_mac_show_workbench();
    fn work_mac_show_window(view: *mut c_void);
    fn work_mac_enter_background(view: *mut c_void) -> bool;
    fn work_mac_hide_window(view: *mut c_void) -> bool;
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
    let installed = unsafe {
        work_mac_install_icons(
            host.ns_view.as_ptr(),
            DOCK_ICON.as_ptr(),
            DOCK_ICON.len(),
            MENU_ICON.as_ptr(),
            MENU_ICON.len(),
            open_background_mode,
        )
    };
    if installed {
        APP.with(|app| {
            app.get_or_init(|| cx.to_async());
        });
        window.on_window_should_close(cx, |window, _| {
            let Ok(handle) = HasWindowHandle::window_handle(window) else {
                return true;
            };
            let RawWindowHandle::AppKit(host) = handle.as_raw() else {
                return true;
            };
            // SAFETY: This callback runs on the AppKit thread with a live NSView.
            !unsafe { work_mac_hide_window(host.ns_view.as_ptr()) }
        });
    }
}

extern "C" fn open_background_mode() {
    APP.with(|app| {
        let Some(app) = app.get() else { return };
        let _ = app.update(|cx| {
            let mut workbenches = cx.windows().into_iter().filter_map(|window| {
                let handle = window.downcast::<gpui_component::Root>()?;
                let view = crate::workbench(handle.read(cx).ok()?)?;
                Some((window, view.read(cx).is_local_workbench()))
            });
            let first = workbenches.next();
            let target = first
                .filter(|(_, local)| *local)
                .or_else(|| workbenches.find(|(_, local)| *local))
                .or(first);
            if let Some((target, _)) = target {
                let _ = target.update(cx, |root, window, cx| {
                    let Some(root) = root.downcast::<gpui_component::Root>().ok() else {
                        return;
                    };
                    let Some(view) = crate::workbench(root.read(cx)) else {
                        return;
                    };
                    if let Ok(handle) = HasWindowHandle::window_handle(window)
                        && let RawWindowHandle::AppKit(host) = handle.as_raw()
                    {
                        // SAFETY: The status menu dispatches on the AppKit main thread.
                        unsafe { work_mac_show_window(host.ns_view.as_ptr()) };
                    }
                    view.update(cx, |shell, cx| shell.show_background_mode(window, cx));
                });
            }
        });
    });
}

pub(crate) fn enter_background(window: &Window) -> bool {
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return false;
    };
    let RawWindowHandle::AppKit(host) = handle.as_raw() else {
        return false;
    };
    // SAFETY: This is called by the workbench on the AppKit thread with a live NSView.
    unsafe { work_mac_enter_background(host.ns_view.as_ptr()) }
}

pub(crate) fn show_workbench() {
    // SAFETY: This is called from GPUI's AppKit reopen handler.
    unsafe { work_mac_show_workbench() };
}
