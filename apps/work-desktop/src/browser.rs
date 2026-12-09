//! Workbench webpage tabs backed by system web views.

use gpui::{AnyElement, App, Context, Window, prelude::*, px};
use work_viewmodel::conversation::markdown::safe_href;

use super::{Shell, project_files::Tab};
use crate::icons::icon;

#[cfg(target_os = "macos")]
use mac::Surface;
#[cfg(not(target_os = "macos"))]
#[path = "browser_system.rs"]
mod system;
#[cfg(not(target_os = "macos"))]
use system::Surface;
#[cfg(target_os = "linux")]
pub(in crate::shell) use system::build_embedded_child;

#[derive(Default)]
pub(super) struct Tabs {
    next_id: u64,
    items: Vec<(u64, Surface)>,
    #[cfg(target_os = "linux")]
    gtk_events: Option<gpui::Task<()>>,
}

impl Tabs {
    pub(super) fn restore_composer_focus(&self) {
        for (_, surface) in &self.items {
            surface.restore_focus();
        }
    }

    pub(super) fn hide_inactive(
        &self,
        active: Option<u64>,
        window: &Window,
        cx: &mut Context<Shell>,
    ) {
        for (id, surface) in &self.items {
            if Some(*id) != active {
                let surface = surface.clone();
                window.defer(cx, move |_, _| surface.hide());
            }
        }
    }
}

impl Shell {
    pub(super) fn browser_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette;
        gpui::div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .children(self.browser.items.iter().map(|(id, _)| {
                let id = *id;
                let tab = Tab::Browser(id);
                gpui::div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .rounded(px(7.0))
                    .when(self.files.tab == tab, |row| row.bg(palette.subtle))
                    .child(
                        self.navigation_control(
                            self.button(("browser-tab", id), ""),
                            self.project_keyboard_enabled(),
                        )
                        .gap(px(5.0))
                        .child(icon("globe", 13.0, palette.muted))
                        .child(self.text(
                            format!("{} {id}", self.tr("网页", "Webpage")),
                            12.0,
                            palette.text,
                        ))
                        .on_click(
                            cx.listener(move |shell, _, _, cx| shell.show_project_tab(tab, cx)),
                        ),
                    )
                    .child(
                        self.navigation_tooltip(
                            self.navigation_control(
                                self.button(("close-browser-tab", id), "")
                                    .w(px(24.0))
                                    .px_0()
                                    .child(icon("x", 14.0, palette.muted)),
                                self.project_keyboard_enabled(),
                            ),
                            format!("{} {id}", self.tr("关闭网页", "Close Webpage")),
                        )
                        .on_click(cx.listener(
                            move |shell, _, window, cx| {
                                if let Some(index) =
                                    shell.browser.items.iter().position(|(key, _)| *key == id)
                                {
                                    let (_, surface) = shell.browser.items.remove(index);
                                    window.defer(cx, move |_, _| drop(surface));
                                    if shell.files.tab == tab {
                                        let next =
                                            shell
                                                .browser
                                                .items
                                                .get(index.min(
                                                    shell.browser.items.len().saturating_sub(1),
                                                ))
                                                .map_or(Tab::Files, |(key, _)| Tab::Browser(*key));
                                        shell.show_project_tab(next, cx);
                                    }
                                    shell.inspector_focus.focus(window);
                                    cx.notify();
                                }
                            },
                        )),
                    )
            }))
            .child(
                self.navigation_tooltip(
                    self.navigation_control(
                        self.icon_button("add-browser-tab", "plus", 24.0),
                        self.project_keyboard_enabled(),
                    ),
                    self.tr("打开网页", "Open Webpage"),
                )
                .on_click(cx.listener(|shell, _, window, cx| {
                    shell.add_browser_tab(None, window, cx);
                })),
            )
    }

    pub(super) fn open_browser_from_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self
            .files
            .tab
            .browser_id()
            .or_else(|| self.browser.items.last().map(|(id, _)| *id))
        {
            self.show_project_tab(Tab::Browser(id), cx);
        } else {
            self.add_browser_tab(None, window, cx);
        }
    }

    pub(super) fn open_message_link(url: &str, window: &mut Window, cx: &mut App) {
        let Some(url) = safe_href(url) else { return };
        #[cfg(not(target_os = "macos"))]
        if !system::can_embed() {
            cx.open_url(&url);
            return;
        }
        let shell = window
            .root::<gpui_component::Root>()
            .flatten()
            .and_then(|root| crate::workbench(root.read(cx)));
        if let Some(shell) = shell {
            shell.update(cx, |shell, cx| {
                shell.add_browser_tab(Some(url), window, cx);
                cx.notify();
            });
        } else {
            cx.open_url(&url);
        }
    }

    #[cfg(target_os = "macos")]
    fn add_browser_tab(
        &mut self,
        url: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (sender, mut selection) = tokio::sync::mpsc::channel(4);
        let Some(surface) = mac::Surface::new(sender) else {
            if let Some(url) = url {
                cx.open_url(&url);
            }
            return;
        };
        if let Some(url) = url {
            self.reveal_inspector(window);
            surface.navigate(&url);
        }
        self.browser.next_id += 1;
        let id = self.browser.next_id;
        self.browser.items.push((id, surface));
        self.show_project_tab(Tab::Browser(id), cx);
        cx.spawn_in(window, async move |this, cx| {
            while let Some(selected) = selection.recv().await {
                let _ = cx.update(|window, cx| {
                    let _ = this.update(cx, |shell, cx| {
                        let visible = if shell
                            .inspector_uses_drawer(f32::from(window.viewport_size().width))
                        {
                            shell.overlay == Some(super::Overlay::Inspector)
                        } else {
                            shell.desktop_inspector_open()
                        };
                        if visible
                            && !shell.immersive
                            && !shell.search_input_open()
                            && !shell.session_context.open
                            && !shell.composer_config.menu_open()
                            && shell.files.tab == Tab::Browser(id)
                            && shell.navigation_revision == selected.scope
                            && shell.frame.is_some()
                            && shell.session.is_some()
                        {
                            shell.open_page_comment(selected.location, window, cx);
                        }
                    });
                });
            }
        })
        .detach();
    }

    #[cfg(not(target_os = "macos"))]
    fn add_browser_tab(
        &mut self,
        url: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use gpui_component::input::{InputEvent, InputState};
        let placeholder = self.tr("输入 HTTP(S) 地址", "Enter an HTTP(S) address");
        let address = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        self.browser.next_id += 1;
        let id = self.browser.next_id;
        let address_events = cx.subscribe(&address, move |shell, _, event, cx| {
            if matches!(event, InputEvent::PressEnter { secondary: false }) {
                shell.navigate_browser(id, cx);
            }
        });
        self.browser
            .items
            .push((id, Surface::new(address.clone(), address_events)));
        self.show_project_tab(Tab::Browser(id), cx);
        if let Some(url) = url {
            self.reveal_inspector(window);
            address.update(cx, |input, cx| input.set_value(url, window, cx));
            self.navigate_browser(id, cx);
        } else {
            address.update(cx, |input, cx| input.focus(window, cx));
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn navigate_browser(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some((_, surface)) = self.browser.items.iter().find(|(key, _)| *key == id) else {
            return;
        };
        if let Some(url) = safe_href(surface.address.read(cx).value().trim()) {
            if !system::can_embed() {
                surface.set_notice(None);
                cx.open_url(&url);
                cx.notify();
                return;
            }
            surface.navigate(url);
            #[cfg(target_os = "linux")]
            self.ensure_gtk_events(cx);
        } else {
            surface.hide();
            surface.set_notice(Some(
                self.tr(
                    "请输入完整的 HTTP(S) 地址。",
                    "Enter a complete HTTP(S) address.",
                )
                .into(),
            ));
        }
        cx.notify();
    }

    #[cfg(target_os = "linux")]
    pub(in crate::shell) fn ensure_gtk_events(&mut self, cx: &mut Context<Self>) {
        if self.browser.gtk_events.is_some() {
            return;
        }
        let timer = cx.background_executor().clone();
        self.browser.gtk_events = Some(cx.spawn(async move |_, _| {
            loop {
                timer.timer(std::time::Duration::from_millis(16)).await;
                if gtk::is_initialized_main_thread() {
                    for _ in 0..32 {
                        if !gtk::events_pending() {
                            break;
                        }
                        gtk::main_iteration_do(false);
                    }
                }
            }
        }));
    }

    pub(super) fn browser_surface_available(&self) -> bool {
        self.project_keyboard_enabled() && !self.composer_config.menu_open()
    }

    pub(super) fn browser_contents(&self, id: u64, cx: &Context<Self>) -> AnyElement {
        #[cfg(target_os = "macos")]
        let _ = cx;
        if !self.browser_surface_available() {
            return gpui::div().flex_1().into_any_element();
        }
        let Some((_, surface)) = self.browser.items.iter().find(|(key, _)| *key == id) else {
            return gpui::div().into_any_element();
        };
        #[cfg(not(target_os = "macos"))]
        {
            self.system_browser_contents(id, surface, cx)
        }
        #[cfg(target_os = "macos")]
        {
            let dark = self.dark;
            let scope = self.navigation_revision;
            let annotatable = self.frame.is_some() && self.session.is_some();
            let surface = surface.clone();
            gpui::canvas(
                |_, _, _| (),
                move |bounds, (), window, cx| {
                    // AppKit responder changes run after the GPUI element tree has been drawn.
                    window.defer(cx, move |window, _| {
                        surface.mount(window, bounds, dark, scope, annotatable)
                    });
                },
            )
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .into_any_element()
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn system_browser_contents(
        &self,
        id: u64,
        surface: &Surface,
        cx: &Context<Self>,
    ) -> AnyElement {
        use gpui_component::input::Input;
        let address = surface.address.clone();
        let external = address.clone();
        let preview = surface.clone();
        let notice = surface.notice();
        let failure = self.tr(
            "无法在右栏显示。可以用默认浏览器打开。",
            "Could not show the page here. You can open it in your default browser.",
        );
        let palette = self.palette;
        let keyboard = self.project_keyboard_enabled();
        gpui::div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .child(
                gpui::div()
                    .id(("webpage-address", id))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_1()
                    .p_2()
                    .border_b_1()
                    .border_color(palette.line)
                    .child(gpui::div().flex_1().min_w_0().child(Input::new(&address)))
                    .when(system::can_embed(), |toolbar| {
                        toolbar.child(
                            self.navigation_control(
                                self.button("preview-webpage", self.tr("预览", "Preview")),
                                keyboard,
                            )
                            .on_click(
                                cx.listener(move |shell, _, _, cx| shell.navigate_browser(id, cx)),
                            ),
                        )
                    })
                    .child(
                        self.navigation_control(
                            self.button(
                                "open-webpage-externally",
                                self.tr("默认浏览器", "Default Browser"),
                            ),
                            keyboard,
                        )
                        .on_click(move |_, _, cx| {
                            let entered = external.read(cx).value();
                            if let Some(url) = safe_href(entered.trim()) {
                                cx.open_url(&url);
                            }
                        }),
                    ),
            )
            .child(if let Some(notice) = notice {
                gpui::div()
                    .p_3()
                    .text_size(px(12.))
                    .text_color(palette.muted)
                    .child(notice)
                    .into_any_element()
            } else {
                gpui::canvas(
                    |_, _, _| (),
                    move |bounds, (), window, cx| {
                        window.defer(cx, move |window, _| preview.mount(window, bounds, failure));
                    },
                )
                .flex_1()
                .min_h_0()
                .w_full()
                .into_any_element()
            })
            .into_any_element()
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::{
        ffi::{CStr, CString, c_char, c_void},
        ptr::NonNull,
        rc::Rc,
    };
    use tokio::sync::mpsc::Sender;

    use gpui::{Bounds, Pixels, Window};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    unsafe extern "C" {
        fn work_browser_create(
            context: *const c_void,
            callback: unsafe extern "C" fn(*const c_void, u64, *const c_char),
        ) -> *mut c_void;
        fn work_browser_mount(
            view: *mut c_void,
            parent: *mut c_void,
            x: f64,
            y: f64,
            width: f64,
            height: f64,
            dark: bool,
            scope: u64,
            annotatable: bool,
        );
        fn work_browser_navigate(view: *mut c_void, url: *const c_char);
        fn work_browser_restore_focus(view: *mut c_void);
        fn work_browser_hide(view: *mut c_void);
        fn work_browser_destroy(view: *mut c_void);
    }

    pub(super) struct Selection {
        pub(super) scope: u64,
        pub(super) location: String,
    }

    unsafe extern "C" fn selected(context: *const c_void, scope: u64, location: *const c_char) {
        // SAFETY: WorkBrowser borrows the boxed sender until destroy, and the string for this call only.
        let sender = unsafe { &*context.cast::<Sender<Selection>>() };
        let location = unsafe { CStr::from_ptr(location) };
        if let Ok(location) = location.to_str() {
            let _ = sender.try_send(Selection {
                scope,
                location: location.to_owned(),
            });
        }
    }

    #[derive(Clone)]
    pub(super) struct Surface(Rc<View>);

    struct View {
        native: NonNull<c_void>,
        _sender: Box<Sender<Selection>>,
    }

    impl Surface {
        pub(super) fn new(sender: Sender<Selection>) -> Option<Self> {
            let sender = Box::new(sender);
            // SAFETY: GPUI invokes the click handler on the AppKit main thread. The allocation
            // stays live until View::drop clears the native callback.
            let native = NonNull::new(unsafe {
                work_browser_create(std::ptr::from_ref(&*sender).cast(), selected)
            })?;
            Some(Self(Rc::new(View {
                native,
                _sender: sender,
            })))
        }

        pub(super) fn mount(
            &self,
            window: &Window,
            bounds: Bounds<Pixels>,
            dark: bool,
            scope: u64,
            annotatable: bool,
        ) {
            let Ok(handle) = HasWindowHandle::window_handle(window) else {
                return;
            };
            let RawWindowHandle::AppKit(host) = handle.as_raw() else {
                return;
            };
            if bounds.size.width <= gpui::px(0.0) || bounds.size.height <= gpui::px(0.0) {
                self.hide();
                return;
            }
            // SAFETY: The handle borrows the NSView from this live GPUI window. The surface
            // is owned by the Rc and all AppKit access is on the main thread.
            unsafe {
                work_browser_mount(
                    self.0.native.as_ptr(),
                    host.ns_view.as_ptr(),
                    bounds.origin.x.into(),
                    bounds.origin.y.into(),
                    bounds.size.width.into(),
                    bounds.size.height.into(),
                    dark,
                    scope,
                    annotatable,
                );
            }
        }

        pub(super) fn navigate(&self, url: &str) {
            let Ok(url) = CString::new(url) else { return };
            // SAFETY: The surface is retained and AppKit copies the URL on the main thread.
            unsafe { work_browser_navigate(self.0.native.as_ptr(), url.as_ptr()) };
        }

        pub(super) fn restore_focus(&self) {
            // SAFETY: This surface is retained and focus changes run on AppKit's main thread.
            unsafe { work_browser_restore_focus(self.0.native.as_ptr()) };
        }

        pub(super) fn hide(&self) {
            // SAFETY: The Rc retains the AppKit view and its use stays on the main thread.
            unsafe { work_browser_hide(self.0.native.as_ptr()) };
        }
    }

    impl Drop for View {
        fn drop(&mut self) {
            // SAFETY: Only the final Rc drop releases the retained native view.
            unsafe { work_browser_destroy(self.native.as_ptr()) };
        }
    }
}
