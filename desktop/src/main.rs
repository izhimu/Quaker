mod app;
mod components;
#[cfg(target_os = "linux")]
mod desktop_entry;
mod input;
#[cfg(target_os = "linux")]
mod instance;
mod ipc;
mod motion;
mod state;
mod theme;
#[cfg(target_os = "linux")]
mod tray;
mod update;

use std::borrow::Cow;
#[cfg(target_os = "linux")]
use std::{
    sync::mpsc::{self, Sender},
    time::Duration,
};

use gpui::{
    App, AppContext, Application, AssetSource, Bounds, KeyBinding, SharedString, TitlebarOptions,
    WindowBackgroundAppearance, WindowBounds, WindowOptions, px, size,
};
use input::{
    Backspace, Copy, Cut, Delete, End, Home, Left, Paste, Right, SelectAll, SelectLeft,
    SelectRight, ShowCharacterPalette,
};

struct Assets;

const APP_ID: &str = "dev.quaker.desktop";
const APP_ICON_PATH: &str = "quaker-icon-stack.png";
const APP_ICON_PNG: &[u8] = include_bytes!("../assets/quaker-icon-stack.png");

macro_rules! icon_assets {
    ($($name:literal),* $(,)?) => {
        impl AssetSource for Assets {
            fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
                Ok(match path {
                    APP_ICON_PATH => Some(Cow::Borrowed(APP_ICON_PNG)),
                    $(concat!("icons/", $name) => Some(Cow::Borrowed(include_bytes!(concat!("../assets/icons/", $name)))),)*
                    _ => None,
                })
            }

            fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
                Ok(match path {
                    "icons" => vec![$($name.into()),*],
                    _ => Vec::new(),
                })
            }
        }
    };
}

icon_assets!(
    "alert.svg",
    "bell.svg",
    "box.svg",
    "check.svg",
    "chevron-down.svg",
    "chevron-right.svg",
    "collapse-all.svg",
    "copy.svg",
    "expand-all.svg",
    "folder.svg",
    "follow.svg",
    "history.svg",
    "layers.svg",
    "more.svg",
    "panel-left.svg",
    "play.svg",
    "plus.svg",
    "refresh.svg",
    "search.svg",
    "settings.svg",
    "sliders.svg",
    "stop.svg",
    "terminal.svg",
    "trash.svg",
    "users.svg",
    "win-close.svg",
    "win-max.svg",
    "win-min.svg",
    "x.svg",
);

fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if let Some(result) = quaker_backend::cli::dispatch(&args) {
        if let Err(error) = result {
            eprintln!("Quaker: {error:#}");
            std::process::exit(1);
        }
        return;
    }
    match args.as_slice() {
        [] => {}
        #[cfg(target_os = "linux")]
        [arg] if arg == "--after-update" => {
            if let Err(error) = update::wait_for_old_desktop() {
                eprintln!("Quaker: {error:#}");
                std::process::exit(1);
            }
        }
        [m, mode] if m == "mcp" && mode == "--stdio" => {
            if let Err(error) = quaker_backend::mcp::run() {
                eprintln!("Quaker MCP: {error:#}");
                std::process::exit(1);
            }
            return;
        }
        [arg] if arg == "--daemon" => {
            if let Err(error) = quaker_backend::run() {
                eprintln!("Quaker: {error:#}");
                std::process::exit(1);
            }
            return;
        }
        [arg] if arg == "--version" => {
            println!("Quaker {}", env!("CARGO_PKG_VERSION"));
            return;
        }
        #[cfg(target_os = "linux")]
        [arg] if arg == "--install-desktop" => {
            if let Err(error) = desktop_entry::install() {
                eprintln!("Quaker: {error:#}");
                std::process::exit(1);
            }
            return;
        }
        [arg] if arg == "--help" => {
            println!("Usage: quaker [--help | --version | <command>]\nLaunch the Quaker desktop application.\n\nCommands:");
            #[cfg(target_os = "linux")]
            println!("  --install-desktop             Install the Linux application menu entry and desktop shortcut");
            println!("{}", quaker_backend::cli::HELP);
            return;
        }
        _ => {
            eprintln!("Unknown arguments. See quaker --help.");
            std::process::exit(2);
        }
    }
    #[cfg(windows)]
    // SAFETY: the GUI has finished argument dispatch and no longer needs a console.
    unsafe {
        windows_sys::Win32::System::Console::FreeConsole();
    }
    #[cfg(not(target_os = "linux"))]
    run_window();
    #[cfg(target_os = "linux")]
    match instance::acquire() {
        Ok(Some(instance)) => linux_window_loop(instance),
        Ok(None) => {}
        Err(error) => {
            eprintln!("Quaker: {error:#}");
            std::process::exit(1);
        }
    }
}

#[cfg(target_os = "linux")]
fn linux_window_loop(instance: instance::Instance) {
    let requests = instance.requests();
    let (minimize, minimized) = mpsc::channel::<app::MinimizedWindow>();
    let mut resume = None;
    loop {
        run_window(minimize.clone(), resume, requests.clone());
        // GPUI 0.2.2 stops its Linux window loop when the last window closes.
        let Ok(hidden) = minimized.try_recv() else {
            break;
        };
        match hidden.session.wait(&requests) {
            tray::Action::OpenWindow => resume = Some(hidden.resume),
            tray::Action::Quit => break,
        }
    }
}

fn run_window(
    #[cfg(target_os = "linux")] minimize: Sender<app::MinimizedWindow>,
    #[cfg(target_os = "linux")] resume: Option<app::WindowResume>,
    #[cfg(target_os = "linux")] requests: instance::Requests,
) {
    Application::new().with_assets(Assets).run(move |cx: &mut App| {
        cx.bind_keys([
            KeyBinding::new("tab", app::Tab, None),
            KeyBinding::new("shift-tab", app::TabPrev, None),
            KeyBinding::new("secondary-b", app::ToggleSidebar, None),
            KeyBinding::new("backspace", Backspace, Some("TextInput")),
            KeyBinding::new("delete", Delete, Some("TextInput")),
            KeyBinding::new("left", Left, Some("TextInput")),
            KeyBinding::new("right", Right, Some("TextInput")),
            KeyBinding::new("shift-left", SelectLeft, Some("TextInput")),
            KeyBinding::new("shift-right", SelectRight, Some("TextInput")),
            KeyBinding::new("secondary-a", SelectAll, Some("TextInput")),
            KeyBinding::new("secondary-v", Paste, Some("TextInput")),
            KeyBinding::new("secondary-c", Copy, Some("TextInput")),
            KeyBinding::new("secondary-x", Cut, Some("TextInput")),
            KeyBinding::new("secondary-a", SelectAll, Some("LogConsole")),
            KeyBinding::new("secondary-c", Copy, Some("LogConsole")),
            KeyBinding::new("home", Home, Some("TextInput")),
            KeyBinding::new("end", End, Some("TextInput")),
            KeyBinding::new("ctrl-space", ShowCharacterPalette, Some("TextInput")),
        ]);

        let centered = || {
            WindowBounds::Windowed(Bounds::centered(None, size(px(1280.), px(820.)), cx))
        };
        #[cfg(target_os = "linux")]
        let bounds = resume.as_ref().map(|state| state.bounds).unwrap_or_else(centered);
        #[cfg(not(target_os = "linux"))]
        let bounds = centered();
        let _window = cx.open_window(
            WindowOptions {
                window_bounds: Some(bounds),
                window_min_size: Some(size(px(960.), px(640.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Quaker".into()),
                    ..Default::default()
                }),
                #[cfg(target_os = "linux")]
                window_decorations: Some(gpui::WindowDecorations::Client),
                window_background: WindowBackgroundAppearance::Transparent,
                app_id: Some(APP_ID.into()),
                ..Default::default()
            },
            |window, cx| cx.new(|cx| {
                #[cfg(target_os = "linux")]
                let view = app::QuakerApp::new(window, cx, minimize, resume);
                #[cfg(not(target_os = "linux"))]
                let view = app::QuakerApp::new(window, cx);
                view
            }),
        )
        .unwrap();
        #[cfg(target_os = "linux")]
        cx.spawn(async move |cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                if !requests.take() {
                    continue;
                }
                let _ = cx.update(|cx| {
                    _window.update(cx, |_, window, _| window.activate_window())
                });
            }
        })
        .detach();
        cx.activate(true);
    });
}
