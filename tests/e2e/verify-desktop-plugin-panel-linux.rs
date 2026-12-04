//! Standalone X11 smoke test for the production Linux inspector panel.

extern crate self as gpui;

use std::{
    cell::RefCell,
    net::TcpListener,
    rc::Rc,
    time::{Duration, Instant},
};

use gdkx11::X11Window;
use gtk::prelude::*;
use raw_window_handle::{HandleError, HasWindowHandle, WindowHandle, XlibWindowHandle};
use serde_json::{Value, json};
use x11rb::protocol::xproto::{ConnectionExt, InputFocus, MapState};

#[path = "../../apps/work-desktop/src/plugins/panel_linux.rs"]
mod host_impl;

mod shell {
    pub(crate) mod browser {
        pub(crate) fn build_embedded_child(
            window: &mut crate::Window,
            builder: wry::WebViewBuilder<'_>,
        ) -> Result<wry::WebView, String> {
            builder
                .build_as_child(window)
                .map_err(|error| error.to_string())
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct AnyWindowHandle(u64);

pub struct Point<T> {
    pub x: T,
    pub y: T,
}
pub struct Size<T> {
    pub width: T,
    pub height: T,
}
pub struct Bounds<T> {
    pub origin: Point<T>,
    pub size: Size<T>,
}
pub type Pixels = f32;

pub struct Window {
    widget: gtk::Window,
    xid: u64,
}

impl Window {
    fn new() -> Self {
        let widget = gtk::Window::new(gtk::WindowType::Toplevel);
        widget.set_default_size(320, 240);
        widget.show();
        let xid = widget
            .window()
            .unwrap()
            .downcast::<X11Window>()
            .unwrap()
            .xid();
        Self { widget, xid }
    }

    pub fn window_handle(&self) -> AnyWindowHandle {
        AnyWindowHandle(self.xid)
    }
    pub fn scale_factor(&self) -> f32 {
        self.widget.scale_factor() as f32
    }
}

impl HasWindowHandle for Window {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        // SAFETY: The GTK window owns this X11 ID and outlives the borrowed handle.
        Ok(unsafe { WindowHandle::borrow_raw(XlibWindowHandle::new(self.xid).into()) })
    }
}

fn pump() {
    while gtk::events_pending() {
        gtk::main_iteration_do(false);
    }
    std::thread::sleep(Duration::from_millis(2));
}

fn wait_for(check: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(12);
    while !check() {
        assert!(
            Instant::now() < deadline,
            "Timed out waiting for the inspector panel"
        );
        pump();
    }
}

fn main() {
    gtk::gdk::set_allowed_backends("x11");
    gtk::init().unwrap();
    let mut window = Window::new();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let html = r#"
        <link rel="preconnect" href="REMOTE/preconnect">
        <link rel="dns-prefetch" href="REMOTE/dns">
        <link rel="prefetch" href="REMOTE/prefetch">
        <link rel="stylesheet" href="REMOTE/styles">
        <script src="REMOTE/script"></script>
        <img src="REMOTE/image">
        <style>#local { color: rgb(1, 2, 3); }</style>
        <div id="local">Local panel</div>
        <script>
        let attemptedIPC = false;
        try {
            window.webkit.messageHandlers.workInspectorPanel.postMessage(
                '{"id":"forged","action":"forged","arguments":null}');
            attemptedIPC = true;
        } catch {}
        let firstTheme;
        let liveTheme;
        let hostState;
        let oversized;
        let overPending;
        let verify;
        window.addEventListener('message', event => {
            if (event.source !== parent || event.data.type !== 'rpi-component-init') return;
            const port = event.ports[0];
            const call = (id, action, args) => port.postMessage({type:'call',id,action,arguments:args});
            port.onmessage = ({data}) => {
                if (data.type === 'theme' && !firstTheme) {
                    firstTheme = data.mode;
                    call('oversized', 'oversized', '界'.repeat(6000));
                    for (let i = 0; i < 9; i++) call('local' + i, 'held', i);
                } else if (data.type === 'theme') liveTheme = data.mode;
                else if (data.type === 'hostState') hostState = data.value;
                else if (data.id === 'oversized') oversized = data.error;
                else if (data.id === 'local8') overPending = data.error;
                else if (data.id === 'local0') {
                    verify = data.value;
                    const image = new Image();
                    image.onload = () => {
                        call('summary', 'summary', {
                            isolated: !attemptedIPC && origin === 'null' && !window.ipc,
                            styled: getComputedStyle(document.querySelector('#local')).color === 'rgb(1, 2, 3)',
                            image: image.naturalWidth,
                            firstTheme, liveTheme, hostState, oversized, overPending, verify
                        });
                        setTimeout(() => call('after', 'afterDrop', null), 500);
                        fetch('REMOTE/fetch').catch(() => {});
                        const link = document.createElement('a');
                        link.href = 'REMOTE/download';
                        link.ping = 'REMOTE/ping';
                        link.download = 'blocked';
                        link.target = '_blank';
                        document.body.append(link);
                        link.click();
                        window.open('REMOTE/popup');
                        location.href = 'REMOTE/navigation';
                    };
                    image.src = 'data:image/svg+xml,%3Csvg xmlns="http://www.w3.org/2000/svg" width="2" height="2"/%3E';
                }
            };
            port.start();
        });
        parent.postMessage({type:'rpi-component-ready',protocol:1}, '*');
        </script>
    "#.replace("REMOTE", &url);
    let messages = Rc::new(RefCell::new(Vec::<Value>::new()));
    let observed = messages.clone();
    let view = host_impl::View::new(&mut window, &html, move |message| {
        observed
            .borrow_mut()
            .push(serde_json::from_str(&message).unwrap_or(Value::Null));
    })
    .unwrap();
    view.set_theme(&json!({"mode":"dark"}));
    view.mount(
        &window,
        Bounds {
            origin: Point { x: 8., y: 8. },
            size: Size {
                width: 300.,
                height: 220.,
            },
        },
    );
    wait_for(|| messages.borrow().len() >= 8 || messages.borrow().contains(&Value::Null));
    assert_eq!(
        messages.borrow().len(),
        8,
        "Unexpected startup messages: {:?}",
        messages.borrow()
    );
    assert!(
        messages
            .borrow()
            .iter()
            .all(|message| message["action"] == "held")
    );
    let (x11, _) = x11rb::connect(None).unwrap();
    let parent = window.xid.try_into().unwrap();
    let embedded = x11
        .query_tree(parent)
        .unwrap()
        .reply()
        .unwrap()
        .children
        .into_iter()
        .find(|&child| {
            x11.get_window_attributes(child)
                .unwrap()
                .reply()
                .unwrap()
                .map_state
                == MapState::VIEWABLE
                && x11.get_geometry(child).unwrap().reply().unwrap().width == 300
        })
        .expect("The embedded child is mapped");
    x11.set_input_focus(InputFocus::PARENT, embedded, x11rb::CURRENT_TIME)
        .unwrap()
        .check()
        .unwrap();
    wait_for(|| view.has_native_focus());
    view.focus_workbench();
    wait_for(|| x11.get_input_focus().unwrap().reply().unwrap().focus == parent);
    assert!(!view.has_native_focus());

    let first_id = messages.borrow()[0]["id"].clone();
    view.set_theme(&json!({"mode":"light"}));
    view.event(&json!({"type":"hostState","field":"session","value":{"id":"fixture"}}));
    view.reply(&json!({"id": first_id, "value":"passed\n\0"}));
    wait_for(|| messages.borrow().len() >= 9);
    assert_eq!(messages.borrow()[8]["action"], "summary");
    assert_eq!(
        messages.borrow()[8]["arguments"],
        json!({
            "isolated": true,
            "styled": true,
            "image": 2,
            "firstTheme": "dark",
            "liveTheme": "light",
            "hostState": {"id": "fixture"},
            "oversized": "Component request too large",
            "overPending": "Too many component requests",
            "verify": "passed\n\0"
        })
    );
    drop(view);
    let end = Instant::now() + Duration::from_millis(700);
    while Instant::now() < end {
        pump();
    }
    assert_eq!(messages.borrow().len(), 9, "Callback delivered after drop");
    match listener.accept() {
        Ok((mut peer, address)) => {
            use std::io::Read;
            let _ = peer.set_read_timeout(Some(Duration::from_millis(250)));
            let mut bytes = [0; 512];
            let length = peer.read(&mut bytes).unwrap_or(0);
            panic!(
                "Inspector contacted {address}: {:?}",
                String::from_utf8_lossy(&bytes[..length])
            );
        }
        Err(error) => assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock),
    }
    println!("Linux/X11 inspector WebKitGTK smoke test passed");
}
