//! Native GPUI workbench for WorkrPi.
//!
//! Everything renderer-independent comes from `work-viewmodel`; this binary only
//! provides windowing, layout and input.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod agent;
mod data;
#[path = "rpi_hosts/control.rs"]
mod host_mode;
mod icons;
#[cfg(target_os = "macos")]
mod macos;
mod prompt;
mod shell;
mod theme;
mod updates;

use gpui::{
    App, AppContext as _, Application, Bounds, TitlebarOptions, WindowBounds, WindowOptions, point,
    px, size,
};
use shell::Shell;

const PRODUCT_NAME: &str = "WorkrPi";

fn main() {
    #[cfg(target_os = "windows")]
    if std::env::var_os("GPUI_DISABLE_DIRECT_COMPOSITION").is_none() {
        // GPUI 0.2's topmost DirectComposition target covers native inspector
        // child windows. Its HWND swap chain supports these WebView2 controls.
        // SAFETY: This is the entry point, before starting any other threads.
        unsafe { std::env::set_var("GPUI_DISABLE_DIRECT_COMPOSITION", "1") };
    }
    let first = std::env::args_os().nth(1);
    #[cfg(unix)]
    if first.as_deref() == Some(std::ffi::OsStr::new(host_mode::SUPERVISOR)) {
        if let Err(error) = host_mode::supervise(std::env::args_os().skip(2)) {
            work_host::report_error(&format!("[rpi-work-host] {error}"));
            std::process::exit(1);
        }
        return;
    }
    let service = first.as_deref() == Some(std::ffi::OsStr::new(work_host::SERVICE_FLAG));
    if service || first.as_deref() == Some(std::ffi::OsStr::new(work_host::LOCAL_SERVICE_FLAG)) {
        let result = agent::node_options()
            .and_then(|options| {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map(|runtime| (runtime, options))
            })
            .map_err(|error| error.to_string())
            .and_then(|(runtime, options)| {
                runtime.block_on(work_host::run_node_service(service, options))
            });
        if let Err(error) = result {
            work_host::report_error(&format!("[rpi-work-node] {error}"));
            std::process::exit(1);
        }
        return;
    }
    if let Some(extension) = std::env::var_os(work_host::DESKTOP_AGENT_LIBRARY_ENV) {
        match agent::forward(&extension) {
            Ok(code) => std::process::exit(code),
            Err(error) => {
                work_host::report_error(&format!("[rpi-work-agent] {error}"));
                std::process::exit(1);
            }
        }
    }
    if first.as_deref() == Some(std::ffi::OsStr::new(work_update::native::gpui::APPLY_FLAG)) {
        let result = std::env::args_os()
            .nth(2)
            .ok_or_else(|| "缺少更新安装计划".to_owned())
            .and_then(|path| work_update::native::gpui::run_helper(std::path::Path::new(&path)));
        if let Err(error) = result {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return;
    }
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if matches!(arguments.as_slice(), [flag] if flag == "--help" || flag == "-h") {
        println!("{}", help());
        return;
    }
    let target = match parse(&arguments) {
        Ok(target) => target,
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(2);
        }
    };
    let workspace = match target {
        Target::Local => None,
        Target::Fixture => Some((data::Snapshot::fixture(), None)),
        Target::Connect(origin) => {
            let password = std::env::var("RPI_WORK_PASSWORD").ok();
            match data::Node::connect(&origin, password.as_deref()) {
                Ok((snapshot, node)) => Some((snapshot, Some(node))),
                Err(error) => {
                    eprintln!("连接 {origin} 失败：{error}");
                    std::process::exit(1);
                }
            }
        }
    };

    let app = Application::new().with_assets(icons::Icons);
    #[cfg(target_os = "macos")]
    app.on_reopen(|_| macos::show_workbench());
    app.run(move |cx: &mut App| {
        gpui_component::init(cx);
        shell::editor::bind_keys(cx);
        shell::project_management::bind_keys(cx);
        #[cfg(target_os = "macos")]
        macos::install_app_menu(cx);
        updates::Updates::initialize(arguments, cx);
        if let Some((snapshot, node)) = workspace {
            open_workbench(snapshot, node, cx).expect("open workbench window");
        } else {
            shell::startup::open(cx).expect("open startup window");
        }
        cx.activate(true);
    });
}

fn open_workbench(
    snapshot: data::Snapshot,
    node: Option<data::Node>,
    cx: &mut App,
) -> gpui::Result<gpui::WindowHandle<gpui_component::Root>> {
    cx.open_window(window_options(cx), |window, cx| {
        let connected = node.is_some();
        let view = cx.new(|cx| Shell::new(snapshot, node, window.appearance(), cx));
        prepare_workbench(&view, window, cx, true);
        if connected {
            view.update(cx, |shell, cx| shell.show_startup_changelog(window, cx));
        }
        cx.new(|cx| gpui_component::Root::new(view, window, cx))
    })
}

fn workbench(root: &gpui_component::Root) -> Option<gpui::Entity<Shell>> {
    root.view().clone().downcast::<Shell>().ok()
}

fn window_options(cx: &App) -> WindowOptions {
    let bounds = Bounds::centered(None, size(px(1440.0), px(940.0)), cx);
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(520.0), px(480.0))),
        titlebar: Some(TitlebarOptions {
            title: Some(PRODUCT_NAME.into()),
            appears_transparent: cfg!(target_os = "macos"),
            traffic_light_position: Some(point(px(12.0), px(13.0))),
        }),
        ..Default::default()
    }
}

fn prepare_workbench(
    view: &gpui::Entity<Shell>,
    window: &mut gpui::Window,
    cx: &mut App,
    ready: bool,
) {
    #[cfg(target_os = "macos")]
    macos::install(window, cx);
    #[cfg(target_os = "linux")]
    window.set_app_id("com.pirust.rpiwork");
    let workbench = view.downgrade();
    window
        .observe_window_appearance(move |_, cx| {
            let _ = workbench.update(cx, |_, cx| cx.notify());
        })
        .detach();
    view.update(cx, |shell, cx| {
        cx.observe_global::<updates::Updates>(|_, cx| cx.notify())
            .detach();
        shell.sync_update_network(cx);
        shell.watch_plugin_development_archive(cx);
        if ready {
            updates::Updates::start(shell.automatic_updates(), cx);
        }
        cx.observe_window_activation(window, |shell, window, cx| {
            cx.notify();
            if window.is_window_active() {
                shell.collaboration_activated(cx);
                shell.refresh_plugin_registrations(cx);
            } else if !shell.plugin_panel_window_active(window) {
                shell.suspend_plugin_inspector();
            }
        })
        .detach();
        shell.focus_composer(window);
    });
}

enum Target {
    Local,
    Fixture,
    Connect(String),
}

fn parse(arguments: &[String]) -> Result<Target, String> {
    match arguments {
        [] => Ok(Target::Local),
        [flag] if flag == "--sample" => Ok(Target::Fixture),
        [flag, origin] if flag == "--connect" => Ok(Target::Connect(origin.clone())),
        _ => Err(help()),
    }
}

fn help() -> String {
    let executable = std::env::current_exe().ok();
    let name = executable
        .as_deref()
        .and_then(std::path::Path::file_name)
        .and_then(std::ffi::OsStr::to_str)
        .unwrap_or(env!("CARGO_BIN_NAME"));
    format!(
        "{PRODUCT_NAME} 桌面工作台\n\
用法：{name} [--sample | --connect HTTP(S)_ORIGIN]\n\
默认：检测 rpi 并打开本机工作区。\n\
--sample：打开布局样例。\n\
--connect：连接已运行的节点（密码从 RPI_WORK_PASSWORD 读取）。"
    )
}
