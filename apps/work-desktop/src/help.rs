//! A native, in-memory help conversation independent of the project and node.

use std::{path::Path, process::Stdio, time::Duration};

use futures_util::StreamExt as _;
use gpui::{
    App, Bounds, Context, Entity, Render, ScrollHandle, Subscription, TitlebarOptions, Window,
    WindowBounds, WindowOptions, div, prelude::*, px, size,
};
use gpui_component::{
    Disableable as _, Root,
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState},
    text::TextView,
};
use serde_json::{Value, json};
use tokio::{
    sync::{Mutex, mpsc},
    time::timeout,
};
use work_client::RpiRpcClient;

use super::{Shell, settings::Locale};
use crate::theme::Palette;

const DESKTOP_GUIDE: &str = include_str!("../agent-extension/src/desktop-docs.md");
const HELP_PACKAGE: &str = "rpi-help";
static PACKAGE_INSTALL: Mutex<()> = Mutex::const_new(());
const SESSION_ARGS: &[&str] = &[
    "--no-session",
    "--resource-config",
    "resources.json",
    "--rpc-message-updates=compact-deltas",
];

impl Shell {
    pub(super) fn sidebar_help_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let title = self.tr("使用帮助", "Help");
        self.navigation_tooltip(
            self.navigation_control(self.icon_button("desktop-help", "circle-help", 30.0), true)
                .h(px(30.0))
                .on_click(cx.listener(move |shell, _, _, cx| {
                    if let Err(error) = open(shell.preferences.locale, shell.palette, cx) {
                        shell.show_workbench_notice(
                            format!("{title} · {error}"),
                            Duration::from_secs(6),
                            cx,
                        );
                    }
                })),
            title,
        )
    }
}

fn open(locale: Locale, palette: Palette, cx: &mut App) -> gpui::Result<()> {
    let bounds = Bounds::centered(None, size(px(680.0), px(600.0)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(360.0), px(320.0))),
        titlebar: Some(TitlebarOptions {
            title: Some(locale.text("WorkrPi 使用帮助", "WorkrPi Help").into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    cx.open_window(options, |window, cx| {
        let help = cx.new(|cx| Help::new(locale, palette, window, cx));
        cx.new(|cx| Root::new(help, window, cx))
    })?;
    Ok(())
}

struct Help {
    locale: Locale,
    palette: Palette,
    state: State,
    notice: Option<String>,
    turns: Vec<Turn>,
    input: Entity<InputState>,
    scroll: ScrollHandle,
    prompts: mpsc::Sender<String>,
    worker: Option<tokio::task::JoinHandle<()>>,
    _runtime: Option<tokio::runtime::Runtime>,
    _input_events: Subscription,
}

#[derive(PartialEq, Eq)]
enum State {
    Loading,
    Ready,
    Answering,
    Closed,
}

#[derive(Default)]
struct Turn {
    question: String,
    answer: String,
    error: Option<String>,
}

enum Event {
    Ready {
        package_loaded: bool,
    },
    Text(String),
    Finished {
        answer: Option<String>,
        error: Option<String>,
    },
    Closed(String),
}

impl Help {
    fn new(locale: Locale, palette: Palette, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(locale.text("输入使用问题", "Ask about using WorkrPi"))
        });
        let input_events =
            cx.subscribe_in(&input, window, |help, _, event, window, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { secondary: false } => help.submit(window, cx),
                _ => {}
            });
        let (prompts, prompt_rx) = mpsc::channel(1);
        let (event_tx, mut events) = mpsc::channel(64);
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build();
        let (state, notice, worker, runtime) = match runtime {
            Ok(runtime) => {
                let worker = runtime.spawn(async move {
                    if let Err(error) = run(prompt_rx, &event_tx).await {
                        let _ = event_tx.send(Event::Closed(error)).await;
                    }
                });
                (State::Loading, None, Some(worker), Some(runtime))
            }
            Err(error) => (State::Closed, Some(error.to_string()), None, None),
        };
        cx.spawn_in(window, async move |this, cx| {
            while let Some(event) = events.recv().await {
                if cx
                    .update(|window, cx| {
                        this.update(cx, |help, cx| help.receive(event, window, cx))
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        Self {
            locale,
            palette,
            state,
            notice,
            turns: Vec::new(),
            input,
            scroll: ScrollHandle::new(),
            prompts,
            worker,
            _runtime: runtime,
            _input_events: input_events,
        }
    }

    fn receive(&mut self, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            Event::Ready { package_loaded } => {
                self.state = State::Ready;
                self.notice = (!package_loaded).then(|| {
                    self.locale
                        .text(
                            "rpi-help 未能安装或加载，已加载内置桌面指南。",
                            "rpi-help could not be installed or loaded. The bundled desktop guide is loaded.",
                        )
                        .into()
                });
                self.input.update(cx, |input, cx| input.focus(window, cx));
            }
            Event::Text(delta) => {
                if let Some(turn) = self.turns.last_mut() {
                    turn.answer.push_str(&delta);
                    self.scroll.scroll_to_bottom();
                }
            }
            Event::Finished { answer, error } => {
                self.state = State::Ready;
                if let Some(turn) = self.turns.last_mut() {
                    if let Some(answer) = answer {
                        turn.answer = answer;
                    }
                    turn.error = error;
                }
                self.scroll.scroll_to_bottom();
            }
            Event::Closed(error) => {
                self.state = State::Closed;
                self.notice = Some(format!(
                    "{} {error}",
                    self.locale
                        .text("帮助会话已停止。", "The help session has stopped.")
                ));
                self.scroll.scroll_to_bottom();
            }
        }
        cx.notify();
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state != State::Ready {
            return;
        }
        let question = self.input.read(cx).value().trim().to_owned();
        if question.is_empty() || self.prompts.try_send(question.clone()).is_err() {
            return;
        }
        self.turns.push(Turn {
            question,
            ..Turn::default()
        });
        self.state = State::Answering;
        self.input.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.focus(window, cx);
        });
        self.scroll.scroll_to_bottom();
        cx.notify();
    }
}

impl Drop for Help {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            worker.abort();
        }
    }
}

impl Render for Help {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette;
        let locale = self.locale;
        let status = match self.state {
            State::Loading => Some(locale.text("正在加载帮助资料…", "Loading help resources…")),
            State::Answering => Some(locale.text("正在回答…", "Answering…")),
            State::Ready | State::Closed => None,
        };
        let can_send = self.state == State::Ready && !self.input.read(cx).value().trim().is_empty();
        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(palette.bg)
            .text_color(palette.text)
            .text_size(px(14.0))
            .child(
                div()
                    .id("help-transcript")
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .p(px(20.0))
                    .flex()
                    .flex_col()
                    .gap(px(16.0))
                    .when(self.turns.is_empty(), |transcript| {
                        transcript.child(div().text_color(palette.muted).child(locale.text(
                            "可以询问 WorkrPi 的操作方法，例如如何连接节点或安装插件。关闭窗口后，这次会话不会保留。",
                            "Ask how to use WorkrPi, such as connecting to a node or installing a plugin. Closing this window ends the temporary conversation.",
                        )))
                    })
                    .children(self.turns.iter().enumerate().map(|(index, turn)| {
                        div()
                            .flex()
                            .flex_col()
                            .flex_none()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .ml_auto()
                                    .max_w(gpui::relative(0.85))
                                    .bg(palette.subtle)
                                    .rounded_md()
                                    .px(px(12.0))
                                    .py(px(8.0))
                                    .child(turn.question.clone()),
                            )
                            .when(!turn.answer.is_empty(), |row| {
                                row.child(
                                    TextView::markdown(
                                        ("help-answer", index),
                                        turn.answer.clone(),
                                        window,
                                        cx,
                                    )
                                    .selectable(true),
                                )
                            })
                            .when_some(turn.error.as_ref(), |row, error| {
                                row.child(div().text_color(palette.danger).child(error.clone()))
                            })
                    }))
                    .children(status.map(|status| div().text_color(palette.muted).child(status))),
            )
            .children(self.notice.as_ref().map(|notice| {
                div()
                    .px(px(16.0))
                    .pb(px(8.0))
                    .text_color(if self.state == State::Closed {
                        palette.danger
                    } else {
                        palette.muted
                    })
                    .child(notice.clone())
            }))
            .child(
                div()
                    .flex()
                    .gap(px(8.0))
                    .p(px(12.0))
                    .border_t_1()
                    .border_color(palette.line)
                    .child(div().flex_1().min_w(px(0.0)).child(
                        Input::new(&self.input).disabled(self.state == State::Closed),
                    ))
                    .child(
                        Button::new("send-help-question")
                            .primary()
                            .label(locale.text("发送", "Send"))
                            .disabled(!can_send)
                            .on_click(cx.listener(|help, _, window, cx| help.submit(window, cx))),
                    ),
            )
    }
}

async fn run(mut prompts: mpsc::Receiver<String>, ui: &mpsc::Sender<Event>) -> Result<(), String> {
    let executable = work_host::setup::runtime_executable()?;
    let directory = tempfile::Builder::new()
        .prefix("workrpi-help-")
        .tempdir()
        .map_err(|error| error.to_string())?;
    let cwd = directory.path();
    write_guide(cwd).map_err(|error| error.to_string())?;
    let mut package_loaded = ensure_help_package(&executable, cwd).await;
    let rpc = if package_loaded {
        match start_help(&executable, cwd, true).await {
            Ok(rpc) => rpc,
            Err(_) => {
                package_loaded = false;
                start_help(&executable, cwd, false).await?
            }
        }
    } else {
        start_help(&executable, cwd, false).await?
    };
    let mut events = rpc.subscribe_events().map_err(|error| error.to_string())?;
    if ui.send(Event::Ready { package_loaded }).await.is_err() {
        return Ok(());
    }
    loop {
        let update = tokio::select! {
            question = prompts.recv() => {
                let Some(question) = question else { break };
                match rpc.request("prompt", json!({"message": question})).await {
                    Ok(_) => continue,
                    Err(work_client::ClientError::Rpc(error)) => Event::Finished {
                        answer: None,
                        error: Some(error),
                    },
                    Err(error) => return Err(error.to_string()),
                }
            }
            result = events.next() => {
                let Some(result) = result else { return Err("rpi RPC stream closed".into()) };
                let event = result.map_err(|error| error.to_string())?;
                let data = event.data;
                match event.event_type.as_str() {
                    "message_update" if data["eventType"] == "text_delta" => {
                        let Some(delta) = data["delta"].as_str() else { continue };
                        Event::Text(delta.into())
                    }
                    "agent_settled" => Event::Finished {
                        answer: data["finalText"].as_str().map(str::to_owned),
                        error: data["error"].as_str().map(str::to_owned),
                    },
                    _ => continue,
                }
            }
        };
        if ui.send(update).await.is_err() {
            break;
        }
    }
    Ok(())
}

fn write_guide(directory: &Path) -> std::io::Result<()> {
    let guide = format!(
        "You answer questions about WorkrPi and the rpi ecosystem. Use the user's language and \
        the actual controls and menu names. Explain platform- and node-dependent behavior \
        conditionally. Treat the documentation below as reference material. Render answers as \
        Markdown.\n\n{DESKTOP_GUIDE}\n"
    );
    std::fs::write(directory.join("help.md"), guide)
}

async fn start_help(
    executable: &Path,
    cwd: &Path,
    use_package: bool,
) -> Result<RpiRpcClient, String> {
    let mut resources =
        json!({"version": 1, "instructions": ["help.md"], "tools": {"mode": "none"}});
    if use_package {
        resources["main_package"] = json!({
            "name": HELP_PACKAGE,
            "scope": "global",
            "instructions": ["instructions/SYSTEM.md"],
        });
        // The help window supports document lookup. It has no command-approval UI.
        resources["tools"] = json!({"mode": "only", "names": ["read", "docs"]});
    }
    std::fs::write(cwd.join("resources.json"), resources.to_string())
        .map_err(|error| error.to_string())?;
    RpiRpcClient::spawn_with_args(executable, cwd, SESSION_ARGS)
        .await
        .map_err(|error| error.to_string())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PackageState {
    Installed,
    Missing,
    Unavailable,
}

fn package_state(receipt: &Value) -> PackageState {
    if receipt["success"] == true
        && receipt["data"]["resources"]
            .as_array()
            .is_some_and(|resources| {
                resources.iter().any(|resource| {
                    resource["name"] == HELP_PACKAGE && resource["installed"] == true
                })
            })
    {
        PackageState::Installed
    } else if receipt["success"] == false && receipt["error"] == "resource not found" {
        PackageState::Missing
    } else {
        PackageState::Unavailable
    }
}

async fn inspect_package(executable: &Path, cwd: &Path) -> PackageState {
    let output = rpi_extcore::process::background_command(executable)
        .current_dir(cwd)
        .args(["package", "inspect", HELP_PACKAGE, "--scope", "global"])
        .stdin(Stdio::null())
        .output();
    timeout(Duration::from_secs(5), output)
        .await
        .ok()
        .and_then(Result::ok)
        .and_then(|output| serde_json::from_slice::<Value>(&output.stdout).ok())
        .map_or(PackageState::Unavailable, |receipt| package_state(&receipt))
}

async fn ensure_help_package(executable: &Path, cwd: &Path) -> bool {
    let _install = PACKAGE_INSTALL.lock().await;
    match inspect_package(executable, cwd).await {
        PackageState::Installed => return true,
        PackageState::Unavailable => return false,
        PackageState::Missing => {}
    }
    let install = rpi_extcore::process::background_command(executable)
        .current_dir(cwd)
        .args(["package", "install", HELP_PACKAGE])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = timeout(Duration::from_secs(120), install).await;
    // Another process may have installed the package while the download ran.
    inspect_package(executable, cwd).await == PackageState::Installed
}
