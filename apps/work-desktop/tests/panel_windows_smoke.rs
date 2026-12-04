//! Runs the production inspector transport on a Win32 STA with the installed WebView2 runtime.

#![cfg(target_os = "windows")]

// The transport only needs a window handle and pixel bounds from GPUI. The test
// supplies those directly so opening the parent requires no GPUI renderer.
extern crate self as gpui;

#[path = "../src/plugins/panel_windows.rs"]
mod panel_windows;

use std::{
    num::NonZeroIsize,
    process::Command,
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::{Duration, Instant},
};

use panel_windows::View;
use raw_window_handle::{HandleError, HasWindowHandle, Win32WindowHandle, WindowHandle};
use serde_json::{Value, json};
use windows::{
    Win32::{
        Foundation::{HWND, RECT},
        System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
        UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, DispatchMessageW, GW_CHILD, GetClientRect, GetWindow,
            IsWindow, IsWindowVisible, MSG, PM_REMOVE, PeekMessageW, SW_SHOWNOACTIVATE, ShowWindow,
            TranslateMessage, WINDOW_EX_STYLE, WM_QUIT, WS_CLIPCHILDREN, WS_OVERLAPPEDWINDOW,
        },
    },
    core::w,
};

const CHILD_TEST: &str = "WORK_DESKTOP_WEBVIEW2_SMOKE_CHILD";
const MESSAGE_TIMEOUT: Duration = Duration::from_secs(35);
const PROCESS_TIMEOUT: Duration = Duration::from_secs(60);
const PANEL_HTML: &str = include_str!("fixtures/panel_windows_smoke.html");

#[test]
fn webview2_panel_round_trip_and_close() {
    run_isolated("webview2_panel_round_trip_and_close", round_trip_and_close);
}

#[test]
fn webview2_panel_bootstrap_failure_notifies_host() {
    run_isolated(
        "webview2_panel_bootstrap_failure_notifies_host",
        bootstrap_failure_notifies_host,
    );
}

fn run_isolated(test: &str, scenario: fn(&Window)) {
    if std::env::var(CHILD_TEST).as_deref() == Ok(test) {
        let _sta = Sta::new();
        let window = Window::new();
        scenario(&window);
        return;
    }

    let temp = tempfile::tempdir().expect("create a private test temp directory");
    let mut child = Command::new(std::env::current_exe().expect("locate the test executable"))
        .args(["--exact", test, "--nocapture"])
        .env(CHILD_TEST, test)
        .env("TEMP", temp.path())
        .env("TMP", temp.path())
        .env("RPI_WORK_CONFIG_DIR", temp.path().join("config"))
        .env_remove("WEBVIEW2_USER_DATA_FOLDER")
        .env_remove("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS")
        .spawn()
        .expect("start the isolated WebView2 test process");
    let deadline = Instant::now() + PROCESS_TIMEOUT;
    loop {
        if let Some(status) = child
            .try_wait()
            .expect("wait for the WebView2 test process")
        {
            assert!(
                status.success(),
                "{test} child process exited with {status}"
            );
            return;
        }
        if Instant::now() >= deadline {
            // This also bounds synchronous WebView2 and COM calls in the child.
            child.kill().expect("terminate the timed-out WebView2 test");
            child.wait().expect("reap the timed-out WebView2 test");
            panic!("{test} child process exceeded {PROCESS_TIMEOUT:?}");
        }
        thread::sleep(Duration::from_millis(25));
    }
}

fn round_trip_and_close(window: &Window) {
    let (view, calls) = open_panel(window, PANEL_HTML);
    let initial_theme = theme("smoke-light", "light", "#112233ff");
    let updated_theme = theme("smoke-dark", "dark", "#334455ff");
    view.set_theme(&initial_theme);
    let child = mount_panel(window, &view);

    let observe = next_call(&calls, "workspace subscription");
    assert_eq!(observe["action"], "workspace.observe");
    assert_eq!(observe["arguments"], json!({"subscribe": true}));
    let subscription = json!({
        "field": "workspace",
        "value": {"connected": true, "nodeId": "local", "project": null},
        "subscribed": true
    });
    view.reply(&json!({"id": observe["id"], "value": subscription}));
    view.set_theme(&updated_theme);
    let host_state = json!({
        "type": "hostState",
        "field": "workspace",
        "value": {"connected": true, "nodeId": "local", "project": {"id": "p1", "name": "Smoke"}}
    });
    view.event(&host_state);

    let report = next_call(
        &calls,
        "component receipt of the reply, theme update, and hostState",
    );
    assert_eq!(report["action"], "smoke.report");
    assert_ne!(report["id"], observe["id"]);
    assert_eq!(
        report["arguments"],
        json!({
            "themes": [theme_message(initial_theme), theme_message(updated_theme)],
            "result": {"type": "result", "id": "observe-workspace", "value": subscription},
            "hostState": host_state,
            "frame": {
                "url": "about:srcdoc", "origin": "null", "embedded": true,
                "worker": "undefined", "geolocation": "undefined", "topBridge": "undefined"
            }
        })
    );

    // Close while the component's report still has a pending reply.
    close_panel(window, view, child, &calls);
}

fn bootstrap_failure_notifies_host(window: &Window) {
    // A static component document never sends the ready handshake. This exercises
    // the real bootstrap timer and the empty message used by the host for fallback.
    let started = Instant::now();
    let (view, calls) = open_panel(window, "<p>Waiting for component initialization</p>");
    let child = mount_panel(window, &view);
    assert_eq!(next_message(&calls, "bootstrap failure notification"), "");
    assert!(
        started.elapsed() >= Duration::from_secs(8),
        "WebView2 failed before the handshake timer expired"
    );
    close_panel(window, view, child, &calls);
}

#[test]
fn windows_dashboard_archive_grants_and_revocation() {
    run_isolated(
        "windows_dashboard_archive_grants_and_revocation",
        dashboard_grants,
    );
}

fn dashboard_grants(window: &Window) {
    use work_host::plugins::Store;
    use work_plugin_api::{Archive, Contribution, UiSlot};

    let bytes = include_bytes!("../../../examples/work-plugin-token-usage/token-usage-1.0.1.tar");
    let archive = Archive::parse(bytes, env!("CARGO_PKG_VERSION")).unwrap();
    assert!(Store::install(&archive, None, None).is_err());
    assert!(Store::load().unwrap().records().is_empty());
    let grants = ["desktop.usageNodes".into(), "desktop.queryUsage".into()].into();
    let store = Store::install_with_inspector_grants(&archive, None, None, grants)
        .unwrap()
        .commit_with_archive(bytes)
        .unwrap();
    let record = &store.records()[0];
    assert_eq!(record.sha256, archive.sha256());
    assert!(
        Store::admit_inspector_call(
            store.revision,
            &record.manifest.id,
            &"0".repeat(64),
            "desktop.usageNodes",
        )
        .is_err()
    );
    let bundle = record.inspector_bundle().unwrap().unwrap();
    let (view, calls) = open_panel(window, bundle.html("token-usage").unwrap());
    let child = mount_panel(window, &view);
    let nodes = next_call(&calls, "installed dashboard node list");
    assert_eq!(nodes["action"], "list-nodes");
    let capability = &bundle.actions()["list-nodes"].capability;
    let admit = |revision, cap: &str| {
        Store::admit_inspector_call(revision, &record.manifest.id, &record.sha256, cap)
    };
    {
        let _admission = admit(store.revision, capability).unwrap();
        view.reply(&json!({"id": nodes["id"], "value": [{"id":"fixture", "name":"Fixture node"}]}));
    }
    let query = next_call(&calls, "installed dashboard usage query");
    assert_eq!(query["action"], "query-usage");
    assert_eq!(query["arguments"]["nodeId"], "fixture");
    let capability = &bundle.actions()["query-usage"].capability;
    {
        let _admission = admit(store.revision, capability).unwrap();
        view.reply(&json!({"id": query["id"], "value": {"sessions": []}}));
    }
    let revoked = Store::revoke_inspector_grants(record).unwrap();
    assert!(admit(store.revision, capability).is_err());
    assert!(admit(revoked.revision, capability).is_err());
    close_panel(window, view, child, &calls);
    let registered = &revoked.records()[0];
    assert!(registered.inspector_bundle().unwrap().is_none());
    assert!(
        registered
            .manifest
            .contributions
            .iter()
            .any(|entry| matches!(entry,
        Contribution::Ui { id, slot: UiSlot::InspectorTabs, text: Some(text), .. }
            if id == "token-usage" && text.contains("View recorded token usage")))
    );
}

fn theme(id: &str, mode: &str, accent: &str) -> Value {
    json!({"id": id, "mode": mode, "values": {"--accent": accent}})
}

fn theme_message(mut theme: Value) -> Value {
    theme["type"] = json!("theme");
    theme
}

fn open_panel(window: &Window, html: &str) -> (View, Receiver<String>) {
    let (tx, rx) = mpsc::channel();
    let view = View::new(window, html, move |message| {
        let _ = tx.send(message);
    })
    .unwrap_or_else(|error| panic!("create the production inspector WebView2: {error}"));
    (view, rx)
}

fn mount_panel(window: &Window, view: &View) -> HWND {
    // SAFETY: The fresh parent is owned by this thread and only the panel adds a child.
    let child = unsafe { GetWindow(window.0, GW_CHILD) }.expect("find the WebView2 container");
    assert!(!unsafe { IsWindowVisible(child) }.as_bool());
    view.mount(
        window,
        Bounds {
            origin: Point {
                x: Pixels(10.0),
                y: Pixels(15.0),
            },
            size: Size {
                width: Pixels(240.0),
                height: Pixels(160.0),
            },
        },
    );
    let mut rect = RECT::default();
    // SAFETY: The same child is still owned by the live view on this STA.
    unsafe { GetClientRect(child, &mut rect) }.expect("read WebView2 container bounds");
    assert_eq!((rect.right, rect.bottom), (240, 160));
    assert!(unsafe { IsWindowVisible(child) }.as_bool());
    child
}

fn close_panel(window: &Window, view: View, child: HWND, calls: &Receiver<String>) {
    drop(view);
    pump_messages();
    // The sole sender belongs to the panel. Disconnection proves the callback
    // was released and no further calls or fallback notifications were queued.
    assert_eq!(calls.try_recv(), Err(TryRecvError::Disconnected));
    // SAFETY: IsWindow accepts a previously destroyed window handle.
    assert!(!unsafe { IsWindow(Some(child)) }.as_bool());
    assert!(unsafe { IsWindow(Some(window.0)) }.as_bool());
}

fn next_call(calls: &Receiver<String>, phase: &str) -> Value {
    let message = next_message(calls, phase);
    assert!(
        !message.is_empty(),
        "panel failed while waiting for {phase}"
    );
    let request: Value = serde_json::from_str(&message).expect("decode the component request");
    assert!(request["id"].as_str().is_some_and(|id| !id.is_empty()));
    request
}

fn next_message(calls: &Receiver<String>, phase: &str) -> String {
    let deadline = Instant::now() + MESSAGE_TIMEOUT;
    loop {
        match calls.try_recv() {
            Ok(message) => return message,
            Err(TryRecvError::Disconnected) => {
                panic!("panel disconnected while waiting for {phase}")
            }
            Err(TryRecvError::Empty) => {}
        }
        assert!(Instant::now() < deadline, "timed out waiting for {phase}");
        pump_messages();
    }
}

fn pump_messages() {
    // SAFETY: WebView2 callbacks and bootstrap timers dispatch on the owning STA.
    unsafe {
        let mut message = MSG::default();
        for _ in 0..64 {
            if !PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                break;
            }
            assert_ne!(
                message.message, WM_QUIT,
                "the WebView2 STA was asked to quit"
            );
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    thread::sleep(Duration::from_millis(5));
}

struct Sta;

impl Sta {
    fn new() -> Self {
        // SAFETY: The test runs on a fresh thread dedicated to this STA.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
            .ok()
            .expect("initialize the WebView2 STA");
        Self
    }
}

impl Drop for Sta {
    fn drop(&mut self) {
        // SAFETY: Balances the successful initialization on this thread.
        unsafe { CoUninitialize() };
    }
}

struct Window(HWND);

impl Window {
    fn new() -> Self {
        // SAFETY: STATIC is a built-in Win32 class. This window is created and
        // destroyed on the same thread, and outlives its WebView2 children.
        let hwnd = unsafe {
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("STATIC"),
                w!("Inspector WebView2 smoke test"),
                WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
                0,
                0,
                360,
                260,
                None,
                None,
                None,
                None,
            )
            .expect("create the Win32 parent window");
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            hwnd
        };
        Self(hwnd)
    }

    fn scale_factor(&self) -> f32 {
        // The test passes physical coordinates to this DPI-unaware parent.
        1.0
    }
}

impl HasWindowHandle for Window {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let hwnd = NonZeroIsize::new(self.0.0 as isize).expect("valid Win32 handle");
        // SAFETY: The window owns the HWND for the lifetime of this borrow.
        Ok(unsafe { WindowHandle::borrow_raw(Win32WindowHandle::new(hwnd).into()) })
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: The window belongs to this STA and the child has been dropped.
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

struct Pixels(f32);

impl From<Pixels> for f32 {
    fn from(value: Pixels) -> Self {
        value.0
    }
}

struct Bounds<T> {
    origin: Point<T>,
    size: Size<T>,
}

struct Point<T> {
    x: T,
    y: T,
}

struct Size<T> {
    width: T,
    height: T,
}
