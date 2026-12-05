//! A dedicated InPrivate WebView2 child for an inspector's sandboxed component.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    io::{self, Write},
    num::NonZeroIsize,
    panic::{AssertUnwindSafe, catch_unwind},
    rc::{Rc, Weak},
};

use gpui::{Bounds, Pixels, Window};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use webview2_com::{CoTaskMemPWSTR, Microsoft::Web::WebView2::Win32::*, *};
use windows::{
    Win32::{
        Foundation::{E_FAIL, E_POINTER, HWND, RECT},
        System::Com::IStream,
        UI::{
            Shell::SHCreateMemStream,
            WindowsAndMessaging::{
                CreateWindowExW, DestroyWindow, KillTimer, SW_HIDE, SWP_NOACTIVATE, SWP_NOZORDER,
                SWP_SHOWWINDOW, SetTimer, SetWindowPos, ShowWindow, WS_CHILD, WS_CLIPCHILDREN,
                WS_CLIPSIBLINGS, WS_EX_NOPARENTNOTIFY,
            },
        },
    },
    core::{BOOL, HSTRING, Interface, PWSTR, Result as ComResult, w},
};

const MAX_HTML: usize = 64 * 1024;
const MAX_ARGUMENTS: usize = 16 * 1024;
const MAX_REQUEST: usize = MAX_ARGUMENTS + 512;
const MAX_OUTBOUND: usize = 64 * 1024 + 512;
const MAX_PENDING: usize = 8;
const SETUP_TIMEOUT_MS: u32 = 20_000;
const HANDSHAKE_TIMEOUT_MS: u32 = 8_000;
const BROWSER_ARGS: &str = concat!(
    "--disable-background-networking --dns-prefetch-disable --no-pings ",
    "--host-resolver-rules=\"MAP * ~NOTFOUND\" ",
    "--force-webrtc-ip-handling-policy=disable_non_proxied_udp ",
    "--disable-features=SpeculationRulesPrefetch,Prerender2"
);
const ENTRY: &str = "https://work-inspector.invalid/";
const COMPONENT: &str = "about:srcdoc";
const OUTER_DOCUMENT: &str = "<!doctype html><meta charset='utf-8'>\
    <meta name='referrer' content='no-referrer'>\
    <meta http-equiv='x-dns-prefetch-control' content='off'>\
    <style>html,body{margin:0;width:100%;height:100%;overflow:hidden}\
    iframe{display:block;border:0;width:100%;height:100%}</style><body></body>";
const BRIDGE: &str = include_str!("panel_bridge.js");
const DOCUMENT_POLICIES: &[(windows::core::PCWSTR, windows::core::PCWSTR)] = &[
    (
        w!("Page.setInterceptFileChooserDialog"),
        w!(r#"{"enabled":true}"#),
    ),
    (
        w!("Network.emulateNetworkConditions"),
        w!(r#"{"offline":true,"latency":0,"downloadThroughput":0,"uploadThroughput":0}"#),
    ),
];

thread_local! {
    static BOOTSTRAPS: RefCell<HashMap<usize, Weak<Host>>> = RefCell::default();
}

// Runs only in the trusted main document, after its exact navigation completes.
const TOP_SHIM: &str = r#"
    const native = window.chrome.webview;
    const send = native.postMessage.bind(native);
    Object.defineProperty(window, 'webkit', { value: Object.freeze({
        messageHandlers: Object.freeze({ workInspectorPanel: Object.freeze({
            postMessage(message) {
                send(message);
            }
        }) })
    }) });
    native.addEventListener('message', ({data}) => {
        if (data?.type === 'theme') window.workInspectorPanelTheme(JSON.stringify(data.payload));
        if (data?.type === 'event') window.workInspectorPanelEvent(JSON.stringify(data.payload));
        if (data?.type === 'reply') window.workInspectorPanelReply(JSON.stringify(data.payload));
    });
"#;

// The shared bridge puts CSP ahead of this script. Keep HTML in a string until
// Chromium-specific checks and restrictions have also run in the actual frame.
const FRAME_GUARD: &str = r#"
    if (window === window.top || location.href !== 'about:srcdoc' || window.origin !== 'null') return;
    const disable = (target, name) => Object.defineProperty(target, name,
        { value: undefined, configurable: false, writable: false });
    for (const name of ['Worker', 'SharedWorker', 'RTCPeerConnection', 'webkitRTCPeerConnection',
        'WebTransport', 'WebSocket', 'fetchLater', 'showOpenFilePicker', 'showSaveFilePicker',
        'showDirectoryPicker', 'queryLocalFonts']) disable(window, name);
    for (const name of ['serviceWorker', 'mediaDevices', 'geolocation', 'clipboard', 'sendBeacon']) {
        disable(navigator, name);
    }
    disable(HTMLInputElement.prototype, 'showPicker');
    window.addEventListener('click', event => {
        if (event.composedPath().some(node => node instanceof HTMLInputElement && node.type === 'file')) {
            event.preventDefault();
            event.stopImmediatePropagation();
        }
    }, true);
    for (const name of ['dragenter', 'dragover', 'drop']) {
        window.addEventListener(name, event => {
            event.preventDefault();
            event.stopImmediatePropagation();
        }, true);
    }
"#;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Entry,
    Loading(u64),
    ConfiguringDocument,
    Handshake,
    Ready,
    Revoked,
}

struct Panel {
    page: ICoreWebView2,
    controller: ICoreWebView2Controller,
    host: Weak<Host>,
    stage: Cell<Stage>,
    allow_component_navigation: Cell<bool>,
    html: RefCell<Option<String>>,
    theme: RefCell<Option<String>>,
    pending: RefCell<HashSet<String>>,
    message_token: Cell<Option<i64>>,
}

struct Host {
    child: HWND,
    parent: NonZeroIsize,
    bounds: Cell<Option<(i32, i32, i32, i32)>>,
    timer: Cell<Option<usize>>,
    stopped: Cell<bool>,
    panel: RefCell<Option<Rc<Panel>>>,
    html: RefCell<Option<String>>,
    theme: RefCell<Option<String>>,
    on_call: Box<dyn Fn(String)>,
    data_directory: Rc<tempfile::TempDir>,
}

pub(crate) struct View(Rc<Host>);

impl View {
    pub(crate) fn new(
        window: &Window,
        html: &str,
        on_call: impl Fn(String) + 'static,
    ) -> std::result::Result<Self, String> {
        let parent = hwnd(window).ok_or("Inspector panels require a Win32 window")?;
        if html.len() > MAX_HTML {
            return Err("Inspector panel HTML exceeds 64 KiB".into());
        }
        let data_directory = tempfile::Builder::new()
            .prefix("work-inspector-")
            .tempdir()
            .map_err(setup_error)?;
        // SAFETY: The creating STA owns the parent and the hidden child HWND.
        let child = unsafe {
            CreateWindowExW(
                WS_EX_NOPARENTNOTIFY,
                w!("STATIC"),
                w!(""),
                WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
                0,
                0,
                0,
                0,
                Some(HWND(parent.get() as *mut _)),
                None,
                None,
                None,
            )
        }
        .map_err(setup_error)?;
        let view = Self(Rc::new(Host {
            child,
            parent,
            bounds: Cell::new(None),
            timer: Cell::new(None),
            stopped: Cell::new(false),
            panel: RefCell::new(None),
            html: RefCell::new(Some(html.to_owned())),
            theme: RefCell::new(None),
            on_call: Box::new(on_call),
            data_directory: Rc::new(data_directory),
        }));
        view.0.start_timer(SETUP_TIMEOUT_MS).map_err(setup_error)?;
        view.0.create_environment().map_err(setup_error)?;
        Ok(view)
    }

    pub(crate) fn mount(&self, window: &Window, bounds: Bounds<Pixels>) {
        let view = &self.0;
        if view.stopped.get() {
            return;
        }
        let scale = window.scale_factor();
        let physical = |value: Pixels| (f32::from(value) * scale).round() as i32;
        let width = physical(bounds.size.width);
        let height = physical(bounds.size.height);
        let bounds = (hwnd(window) == Some(view.parent) && width > 0 && height > 0).then(|| {
            (
                physical(bounds.origin.x),
                physical(bounds.origin.y),
                width,
                height,
            )
        });
        if view.bounds.replace(bounds) == bounds {
            return;
        }
        if view.apply_bounds().is_err() {
            view.fail();
        }
    }

    pub(crate) fn set_theme(&self, theme: &Value) {
        let Some(message) = encode("theme", theme) else {
            return;
        };
        let panel = self.0.panel.borrow().clone();
        match panel {
            Some(panel) if panel.stage.get() == Stage::Ready => panel.send(&message),
            Some(panel) if panel.stage.get() != Stage::Revoked => {
                panel.theme.replace(Some(message));
            }
            None if !self.0.stopped.get() => {
                self.0.theme.replace(Some(message));
            }
            _ => {}
        }
    }

    pub(crate) fn event(&self, event: &Value) {
        let panel = self.0.panel.borrow().clone();
        if let Some(panel) = panel.filter(|p| p.stage.get() == Stage::Ready)
            && let Some(message) = encode("event", event)
        {
            panel.send(&message);
        }
    }

    pub(crate) fn reply(&self, response: &Value) {
        let Some(id) = response.get("id").and_then(Value::as_str) else {
            return;
        };
        let panel = self.0.panel.borrow().clone();
        let Some(panel) =
            panel.filter(|p| p.stage.get() == Stage::Ready && p.pending.borrow_mut().remove(id))
        else {
            return;
        };
        let message = encode("reply", response).or_else(|| {
            encode(
                "reply",
                &json!({"id": id, "error": "Component response too large"}),
            )
        });
        if let Some(message) = message {
            panel.send(&message);
        }
    }
}

impl Drop for View {
    fn drop(&mut self) {
        self.0.stop();
        // SAFETY: The view owns this child, and WebView2 has been closed on its STA.
        let _ = unsafe { DestroyWindow(self.0.child) };
    }
}

impl Host {
    fn create_environment(self: &Rc<Self>) -> ComResult<()> {
        let weak = Rc::downgrade(self);
        let directory = Rc::clone(&self.data_directory);
        let path = HSTRING::from(directory.path());
        let options = CoreWebView2EnvironmentOptions::default();
        // SAFETY: GPUI initializes OLE on this STA. The native completion handlers
        // return through its message loop without pumping messages inside GPUI.
        unsafe {
            options.set_additional_browser_arguments(BROWSER_ARGS.to_owned());
            options.set_are_browser_extensions_enabled(false);
            CreateCoreWebView2EnvironmentWithOptions(
                windows::core::PCWSTR::null(),
                &path,
                &ICoreWebView2EnvironmentOptions::from(options),
                &CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
                    move |status, environment| {
                        let _directory = &directory;
                        if let Some(view) = weak.upgrade().filter(|view| !view.stopped.get()) {
                            let result = status.and_then(|()| {
                                view.create_controller(environment.ok_or(E_POINTER)?)
                            });
                            if result.is_err() {
                                view.fail();
                            }
                        }
                        Ok(())
                    },
                )),
            )
        }
    }

    fn create_controller(self: &Rc<Self>, environment: ICoreWebView2Environment) -> ComResult<()> {
        let weak = Rc::downgrade(self);
        let directory = Rc::clone(&self.data_directory);
        // SAFETY: The environment and child HWND belong to this STA. InPrivate
        // support is required before making any component content available.
        unsafe {
            let env = environment.cast::<ICoreWebView2Environment10>()?;
            let options = env.CreateCoreWebView2ControllerOptions()?;
            options.SetIsInPrivateModeEnabled(true)?;
            env.CreateCoreWebView2ControllerWithOptions(
                self.child,
                &options,
                &CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
                    move |status, controller| {
                        let _directory = &directory;
                        if let Some(view) = weak.upgrade().filter(|view| !view.stopped.get()) {
                            let result = status.and_then(|()| {
                                view.attach_controller(
                                    &environment,
                                    controller.as_ref().ok_or(E_POINTER)?,
                                )
                            });
                            if result.is_err() {
                                if let Some(controller) = controller {
                                    let _ = controller.Close();
                                }
                                view.fail();
                            }
                        } else if let Some(controller) = controller {
                            let _ = controller.Close();
                        }
                        Ok(())
                    },
                )),
            )
        }
    }

    fn attach_controller(
        self: &Rc<Self>,
        environment: &ICoreWebView2Environment,
        controller: &ICoreWebView2Controller,
    ) -> ComResult<()> {
        // SAFETY: The callback runs on the view's STA. Keep the controller hidden
        // until policy handlers are registered and layout has placed the child.
        let page = unsafe {
            controller.SetIsVisible(false)?;
            controller.CoreWebView2()?
        };
        let panel = Rc::new(Panel {
            page,
            controller: controller.clone(),
            host: Rc::downgrade(self),
            stage: Cell::new(Stage::Entry),
            allow_component_navigation: Cell::new(false),
            html: RefCell::new(self.html.borrow_mut().take()),
            theme: RefCell::new(self.theme.borrow_mut().take()),
            pending: RefCell::new(HashSet::new()),
            message_token: Cell::new(None),
        });
        self.panel.replace(Some(Rc::clone(&panel)));
        panel.message_token.set(Some(panel.configure(environment)?));
        self.start_timer(HANDSHAKE_TIMEOUT_MS)?;
        self.apply_bounds()?;
        // SAFETY: The installed resource handler serves only this fixed document
        // from memory. ARM64 can crash mounting sandboxed srcdoc in about:blank.
        unsafe { panel.page.Navigate(&HSTRING::from(ENTRY)) }
    }

    fn apply_bounds(&self) -> ComResult<()> {
        let panel = self.panel.borrow().clone();
        // SAFETY: The child and controller belong to this STA. Position the
        // child in parent coordinates and size the controller within the child.
        unsafe {
            let Some((x, y, width, height)) = self.bounds.get() else {
                let _ = ShowWindow(self.child, SW_HIDE);
                if let Some(panel) = panel {
                    panel.controller.SetIsVisible(false)?;
                }
                return Ok(());
            };
            SetWindowPos(
                self.child,
                None,
                x,
                y,
                width,
                height,
                SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW,
            )?;
            if let Some(panel) = panel {
                panel.controller.SetBounds(RECT {
                    left: 0,
                    top: 0,
                    right: width,
                    bottom: height,
                })?;
                panel.controller.SetIsVisible(true)?;
            }
            Ok(())
        }
    }

    fn start_timer(self: &Rc<Self>, milliseconds: u32) -> ComResult<()> {
        self.stop_timer();
        // SAFETY: The timer dispatches on this STA and looks up a weak reference.
        let id = unsafe { SetTimer(None, 0, milliseconds, Some(bootstrap_timeout)) };
        if id == 0 {
            return Err(windows::core::Error::from_thread());
        }
        self.timer.set(Some(id));
        BOOTSTRAPS.with_borrow_mut(|timers| timers.insert(id, Rc::downgrade(self)));
        Ok(())
    }

    fn stop_timer(&self) {
        if let Some(id) = self.timer.take() {
            BOOTSTRAPS.with_borrow_mut(|timers| timers.remove(&id));
            // SAFETY: The timer was registered on this STA without an HWND.
            let _ = unsafe { KillTimer(None, id) };
        }
    }

    fn stop(&self) -> bool {
        if self.stopped.replace(true) {
            return false;
        }
        self.stop_timer();
        self.html.borrow_mut().take();
        self.theme.borrow_mut().take();
        let panel = self.panel.borrow_mut().take();
        if let Some(panel) = panel {
            panel.revoke();
        }
        // SAFETY: The hidden child stays owned by the view until it drops.
        let _ = unsafe { ShowWindow(self.child, SW_HIDE) };
        true
    }

    fn fail(&self) {
        if self.stop() {
            self.deliver(String::new());
        }
    }

    fn deliver(&self, message: String) -> bool {
        catch_unwind(AssertUnwindSafe(|| (self.on_call)(message))).is_ok()
    }
}

impl Panel {
    fn configure(self: &Rc<Self>, environment: &ICoreWebView2Environment) -> ComResult<i64> {
        // SAFETY: The controller, COM interfaces and handlers are confined to
        // the creating STA. No component HTML has been handed to WebView2 yet.
        unsafe {
            let mut private = BOOL::default();
            self.page
                .cast::<ICoreWebView2_13>()?
                .Profile()?
                .IsInPrivateModeEnabled(&mut private)?;
            if !private.as_bool() {
                return Err(windows::core::Error::new(
                    E_FAIL,
                    "WebView2 did not create an InPrivate profile",
                ));
            }
            self.controller
                .cast::<ICoreWebView2Controller4>()?
                .SetAllowExternalDrop(false)?;
            let settings = self.page.Settings()?;
            settings.SetAreDevToolsEnabled(false)?;
            settings.SetAreHostObjectsAllowed(false)?;
            settings.SetAreDefaultContextMenusEnabled(false)?;
            settings.SetAreDefaultScriptDialogsEnabled(false)?;
            settings.SetIsBuiltInErrorPageEnabled(false)?;
            settings.SetIsStatusBarEnabled(false)?;
            settings.SetIsZoomControlEnabled(false)?;
            settings.SetIsWebMessageEnabled(true)?;
            settings
                .cast::<ICoreWebView2Settings3>()?
                .SetAreBrowserAcceleratorKeysEnabled(false)?;
            let autofill = settings.cast::<ICoreWebView2Settings4>()?;
            autofill.SetIsPasswordAutosaveEnabled(false)?;
            autofill.SetIsGeneralAutofillEnabled(false)?;
            settings
                .cast::<ICoreWebView2Settings9>()?
                .SetIsNonClientRegionSupportEnabled(false)?;

            let environment = environment.clone();
            let denied = environment.CreateWebResourceResponse(
                None::<&IStream>,
                403,
                w!("Forbidden"),
                w!("Cache-Control: no-store"),
            )?;
            let mut token = 0;
            let weak = Rc::downgrade(self);
            self.page.add_WebResourceRequested(
                &WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
                    let panel = weak.upgrade();
                    let result = (|| {
                        let args = args.ok_or(E_POINTER)?;
                        if panel
                            .as_ref()
                            .is_some_and(|p| matches!(p.stage.get(), Stage::Loading(_)))
                        {
                            let mut context = COREWEBVIEW2_WEB_RESOURCE_CONTEXT::default();
                            args.ResourceContext(&mut context)?;
                            if context == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT {
                                let request = args.Request()?;
                                if read_wide(ENTRY.len(), |out| request.Uri(out))?.as_deref()
                                    == Some(ENTRY)
                                {
                                    let stream = SHCreateMemStream(Some(OUTER_DOCUMENT.as_bytes()))
                                        .ok_or_else(|| windows::core::Error::from(E_FAIL))?;
                                    let response = environment.CreateWebResourceResponse(
                                        &stream,
                                        200,
                                        w!("OK"),
                                        w!("Content-Type: text/html; charset=utf-8\r\nCache-Control: no-store"),
                                    )?;
                                    return args.SetResponse(&response);
                                }
                            }
                        }
                        args.SetResponse(&denied)
                    })();
                    enforce(panel, result)
                })),
                &mut token,
            )?;
            // The legacy filter misses some iframe and worker traffic. Require the
            // source-aware interface to deny requests from the component, including workers.
            self.page
                .cast::<ICoreWebView2_22>()?
                .AddWebResourceRequestedFilterWithRequestSourceKinds(
                    w!("*"),
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
                    COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_ALL,
                )?;

            let weak = Rc::downgrade(self);
            self.page.add_NavigationStarting(
                &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                    let result = (|| {
                        let args = args.ok_or(E_POINTER)?;
                        if let Some(panel) =
                            weak.upgrade().filter(|p| p.stage.get() == Stage::Entry)
                        {
                            if read_wide(ENTRY.len(), |out| args.Uri(out))?.as_deref()
                                == Some(ENTRY)
                            {
                                let mut id = 0;
                                args.NavigationId(&mut id)?;
                                panel.stage.set(Stage::Loading(id));
                                return Ok(());
                            }
                        }
                        args.SetCancel(true)
                    })();
                    enforce(weak.upgrade(), result)
                })),
                &mut token,
            )?;
            let weak = Rc::downgrade(self);
            self.page.add_FrameNavigationStarting(
                &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                    let result = (|| {
                        let args = args.ok_or(E_POINTER)?;
                        if let Some(panel) = weak.upgrade().filter(|p| {
                            p.stage.get() == Stage::Handshake && p.allow_component_navigation.get()
                        }) {
                            if read_wide(COMPONENT.len(), |out| args.Uri(out))?.as_deref()
                                == Some(COMPONENT)
                            {
                                panel.allow_component_navigation.set(false);
                                return Ok(());
                            }
                        }
                        args.SetCancel(true)
                    })();
                    enforce(weak.upgrade(), result)
                })),
                &mut token,
            )?;
            let weak = Rc::downgrade(self);
            self.page.add_NewWindowRequested(
                &NewWindowRequestedEventHandler::create(Box::new(move |_, args| {
                    enforce(
                        weak.upgrade(),
                        args.ok_or(E_POINTER.into())
                            .and_then(|args| args.SetHandled(true)),
                    )
                })),
                &mut token,
            )?;
            let weak = Rc::downgrade(self);
            self.page.add_PermissionRequested(
                &PermissionRequestedEventHandler::create(Box::new(move |_, args| {
                    let result = (|| {
                        let args = args.ok_or(E_POINTER)?;
                        args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY)?;
                        args.cast::<ICoreWebView2PermissionRequestedEventArgs3>()?
                            .SetSavesInProfile(false)
                    })();
                    enforce(weak.upgrade(), result)
                })),
                &mut token,
            )?;
            let weak = Rc::downgrade(self);
            self.page.cast::<ICoreWebView2_4>()?.add_DownloadStarting(
                &DownloadStartingEventHandler::create(Box::new(move |_, args| {
                    let result = (|| {
                        let args = args.ok_or(E_POINTER)?;
                        args.SetCancel(true)?;
                        args.SetHandled(true)
                    })();
                    enforce(weak.upgrade(), result)
                })),
                &mut token,
            )?;
            let weak = Rc::downgrade(self);
            self.page
                .cast::<ICoreWebView2_18>()?
                .add_LaunchingExternalUriScheme(
                    &LaunchingExternalUriSchemeEventHandler::create(Box::new(move |_, args| {
                        enforce(
                            weak.upgrade(),
                            args.ok_or(E_POINTER.into())
                                .and_then(|args| args.SetCancel(true)),
                        )
                    })),
                    &mut token,
                )?;
            let weak = Rc::downgrade(self);
            self.page.cast::<ICoreWebView2_25>()?.add_SaveAsUIShowing(
                &SaveAsUIShowingEventHandler::create(Box::new(move |_, args| {
                    let result = (|| {
                        let args = args.ok_or(E_POINTER)?;
                        args.SetCancel(true)?;
                        args.SetSuppressDefaultDialog(true)
                    })();
                    enforce(weak.upgrade(), result)
                })),
                &mut token,
            )?;
            let weak = Rc::downgrade(self);
            self.page.add_ProcessFailed(
                &ProcessFailedEventHandler::create(Box::new(move |_, _args| {
                    #[cfg(test)]
                    if let Some(args) = _args {
                        let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
                        let _ = args.ProcessFailedKind(&mut kind);
                        let mut reason = COREWEBVIEW2_PROCESS_FAILED_REASON::default();
                        let mut code = 0;
                        if let Ok(details) = args.cast::<ICoreWebView2ProcessFailedEventArgs2>() {
                            let _ = details.Reason(&mut reason);
                            let _ = details.ExitCode(&mut code);
                        }
                        eprintln!(
                            "WebView2 process failure kind {}, reason {}, exit {code:#x}",
                            kind.0, reason.0
                        );
                    }
                    if let Some(panel) = weak.upgrade() {
                        panel.fail();
                    }
                    Ok(())
                })),
                &mut token,
            )?;
            let weak = Rc::downgrade(self);
            self.page.add_NavigationCompleted(
                &NavigationCompletedEventHandler::create(Box::new(move |_, args| {
                    if let Some(panel) = weak.upgrade() {
                        let result = args
                            .ok_or(E_POINTER.into())
                            .and_then(|args| panel.navigation_completed(&args));
                        enforce(Some(panel), result)?;
                    }
                    Ok(())
                })),
                &mut token,
            )?;

            let weak = Rc::downgrade(self);
            self.page.add_WebMessageReceived(
                &WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
                    if let (Some(panel), Some(args)) = (weak.upgrade(), args) {
                        panel.receive(&args);
                    }
                    Ok(())
                })),
                &mut token,
            )?;
            Ok(token)
        }
    }

    fn navigation_completed(
        self: &Rc<Self>,
        args: &ICoreWebView2NavigationCompletedEventArgs,
    ) -> ComResult<()> {
        let Stage::Loading(expected_id) = self.stage.get() else {
            return Ok(());
        };
        // SAFETY: Only this view's registered STA callback calls this method.
        unsafe {
            let mut id = 0;
            args.NavigationId(&mut id)?;
            if id != expected_id {
                return Ok(());
            }
            let mut success = BOOL::default();
            args.IsSuccess(&mut success)?;
            if !success.as_bool()
                || read_wide(ENTRY.len(), |out| self.page.Source(out))?.as_deref() != Some(ENTRY)
            {
                self.fail();
                return Ok(());
            }
        }
        self.stage.set(Stage::ConfiguringDocument);
        self.apply_document_policies(DOCUMENT_POLICIES)
    }

    fn apply_document_policies(
        self: &Rc<Self>,
        policies: &'static [(windows::core::PCWSTR, windows::core::PCWSTR)],
    ) -> ComResult<()> {
        let Some((&(method, parameters), remaining)) = policies.split_first() else {
            return self.load_component();
        };
        let weak = Rc::downgrade(self);
        // SAFETY: Only the verified top document exists, and the call and completion
        // run on the owning STA. A failed command leaves the component unloaded.
        unsafe {
            self.page.CallDevToolsProtocolMethod(
                method,
                parameters,
                &CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |status, _| {
                    if let Some(panel) = weak
                        .upgrade()
                        .filter(|p| p.stage.get() == Stage::ConfiguringDocument)
                    {
                        let result = status.and_then(|()| panel.apply_document_policies(remaining));
                        enforce(Some(panel), result)?;
                    }
                    Ok(())
                })),
            )
        }
    }

    fn load_component(self: &Rc<Self>) -> ComResult<()> {
        let Some(html) = self.html.borrow_mut().take() else {
            self.fail();
            return Ok(());
        };
        let html_literal = serde_json::to_string(&html)
            .expect("serialize inspector HTML")
            .replace('<', "\\u003c");
        let guarded_html = format!(
            "<script>(() => {{ 'use strict'; {FRAME_GUARD}\n document.write({html_literal}); }})();</script>"
        );
        let mount_argument =
            serde_json::to_string(&guarded_html).expect("serialize inspector bootstrap");
        let entry = serde_json::to_string(ENTRY).expect("serialize inspector document URL");
        let script = format!(
            "(() => {{ 'use strict'; if (window !== window.top || location.href !== {entry}) return false; {TOP_SHIM}\n{BRIDGE}\n window.workInspectorPanelMount({mount_argument}); return true; }})()"
        );
        self.allow_component_navigation.set(true);
        self.stage.set(Stage::Handshake);
        let weak = Rc::downgrade(self);
        // SAFETY: All policies are active, and execution targets the main document on this STA.
        unsafe {
            self.page.ExecuteScript(
                &HSTRING::from(script),
                &ExecuteScriptCompletedHandler::create(Box::new(move |status, value| {
                    if status.is_err() || value != "true" {
                        if let Some(panel) = weak.upgrade() {
                            panel.fail();
                        }
                    }
                    Ok(())
                })),
            )
        }
    }

    fn receive(&self, args: &ICoreWebView2WebMessageReceivedEventArgs) {
        if !matches!(self.stage.get(), Stage::Handshake | Stage::Ready) {
            return;
        }
        // WebView2 delivers frame messages to a separate frame interface. Only
        // subscribe to the main document and also verify the exact source URI.
        // SAFETY: Callback arguments are valid for these STA calls.
        let message = unsafe {
            if read_wide(ENTRY.len(), |out| args.Source(out))
                .ok()
                .flatten()
                .as_deref()
                != Some(ENTRY)
            {
                return;
            }
            // JSON-encoded strings preserve embedded NULs and may expand escapes.
            read_wide(MAX_REQUEST * 6 + 2, |out| args.WebMessageAsJson(out))
        };
        let Ok(Some(message)) = message else { return };
        let Ok(message) = serde_json::from_str::<String>(&message) else {
            return;
        };
        if self.stage.get() == Stage::Handshake {
            if message == "ready" && !self.allow_component_navigation.get() {
                self.stage.set(Stage::Ready);
                if let Some(host) = self.host.upgrade() {
                    host.stop_timer();
                }
                let theme = self.theme.borrow_mut().take();
                if let Some(theme) = theme {
                    self.send(&theme);
                }
            }
            return;
        }
        let Some(id) = request_id(&message) else {
            return;
        };
        let id = id.to_owned();
        {
            let mut pending = self.pending.borrow_mut();
            if pending.len() >= MAX_PENDING || !pending.insert(id.clone()) {
                return;
            }
        }
        if !self
            .host
            .upgrade()
            .is_some_and(|host| host.deliver(message))
        {
            self.pending.borrow_mut().remove(&id);
        }
    }

    fn send(&self, json: &str) {
        // SAFETY: This API sends JSON to the top document on the creating STA.
        if unsafe { self.page.PostWebMessageAsJson(&HSTRING::from(json)) }.is_err() {
            self.fail();
        }
    }

    fn revoke(&self) {
        if self.stage.replace(Stage::Revoked) == Stage::Revoked {
            return;
        }
        self.allow_component_navigation.set(false);
        self.pending.borrow_mut().clear();
        self.html.borrow_mut().take();
        self.theme.borrow_mut().take();
        // SAFETY: The controller and page belong to this STA. Disable scripting
        // messages and hide the child before notifying the owner of failure.
        unsafe {
            let _ = self.controller.SetIsVisible(false);
            if let Ok(settings) = self.page.Settings() {
                let _ = settings.SetIsWebMessageEnabled(false);
            }
            if let Some(token) = self.message_token.take() {
                let _ = self.page.remove_WebMessageReceived(token);
            }
            let _ = self.page.Stop();
            let _ = self.controller.Close();
        }
    }

    fn fail(&self) {
        if let Some(host) = self.host.upgrade() {
            host.fail();
        }
    }
}

unsafe extern "system" fn bootstrap_timeout(_: HWND, _: u32, id: usize, _: u32) {
    let host = BOOTSTRAPS.with_borrow(|timers| timers.get(&id).and_then(Weak::upgrade));
    if let Some(host) = host {
        host.fail();
    }
}

fn enforce(panel: Option<Rc<Panel>>, result: ComResult<()>) -> ComResult<()> {
    if result.is_err() {
        if let Some(panel) = panel {
            panel.fail();
        }
    }
    result
}

fn hwnd(window: &Window) -> Option<NonZeroIsize> {
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(host) => Some(host.hwnd),
        _ => None,
    }
}

fn setup_error(error: impl std::fmt::Display) -> String {
    format!("Unable to create the isolated Windows inspector panel ({error})")
}

fn read_wide(
    max_units: usize,
    read: impl FnOnce(*mut PWSTR) -> ComResult<()>,
) -> ComResult<Option<String>> {
    let mut raw = PWSTR::null();
    let result = read(&mut raw);
    let owned = CoTaskMemPWSTR::from(raw);
    result?;
    let ptr = owned.as_ref().as_pcwstr().as_ptr();
    if ptr.is_null() {
        return Ok(None);
    }
    // SAFETY: The COM getter returns a NUL-terminated, CoTaskMem-owned string;
    // stop at the terminator or the cap, whichever comes first.
    for index in 0..=max_units {
        if unsafe { *ptr.add(index) } == 0 {
            let units = unsafe { std::slice::from_raw_parts(ptr, index) };
            return Ok(String::from_utf16(units).ok());
        }
    }
    Ok(None)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request<'a> {
    id: &'a str,
    action: &'a str,
    #[serde(rename = "arguments")]
    _arguments: serde::de::IgnoredAny,
}

fn request_id(message: &str) -> Option<&str> {
    if message.len() > MAX_REQUEST {
        return None;
    }
    let request: Request<'_> = serde_json::from_str(message).ok()?;
    let valid = |name: &str, max: usize, punctuation: &[u8]| {
        !name.is_empty()
            && name.len() <= max
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || punctuation.contains(&b))
    };
    if !valid(request.id, 64, b"-_")
        || !valid(request.action, 96, b"-_.")
        || matches!(request.action, "." | "..")
    {
        return None;
    }
    let prefix = format!(
        r#"{{"id":"{}","action":"{}","arguments":"#,
        request.id, request.action
    );
    let argument = message.strip_prefix(&prefix)?.strip_suffix('}')?;
    (argument.len() <= MAX_ARGUMENTS).then_some(request.id)
}

struct BoundedJson(Vec<u8>);

impl Write for BoundedJson {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_OUTBOUND - self.0.len() {
            return Err(io::Error::other("Inspector message exceeds its limit"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn encode(kind: &str, payload: &Value) -> Option<String> {
    #[derive(Serialize)]
    struct Envelope<'a> {
        #[serde(rename = "type")]
        kind: &'a str,
        payload: &'a Value,
    }

    let mut bytes = BoundedJson(Vec::new());
    serde_json::to_writer(&mut bytes, &Envelope { kind, payload }).ok()?;
    String::from_utf8(bytes.0).ok()
}
