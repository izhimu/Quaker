mod app;
mod components;
mod desktop_entry;
mod input;
mod ipc;
mod motion;
mod state;
mod theme;
mod tray;
mod update;

use std::{borrow::Cow, sync::mpsc::{self, Sender}};

use gpui::{
    App, AppContext, Application, AssetSource, Bounds, KeyBinding, SharedString, TitlebarOptions,
    WindowBackgroundAppearance, WindowBounds, WindowDecorations, WindowOptions, px, size,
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
        [arg] if arg == "--install-desktop" => {
            if let Err(error) = desktop_entry::install() {
                eprintln!("Quaker: {error:#}");
                std::process::exit(1);
            }
            return;
        }
        [arg] if arg == "--help" => {
            println!(
                "Usage: quaker [--help | --version | --install-desktop | <command>]\nLaunch the Quaker desktop application.\n\nCommands:\n  --install-desktop             Install the Linux application menu entry and desktop shortcut\n{}",
                quaker_backend::cli::HELP
            );
            return;
        }
        _ => {
            eprintln!("Unknown arguments. See quaker --help.");
            std::process::exit(2);
        }
    }
    let (minimize, minimized) = mpsc::channel::<app::MinimizedWindow>();
    let mut resume = None;
    loop {
        run_window(minimize.clone(), resume);
        // GPUI 0.2.2 stops its Linux window loop when the last window closes.
        let Ok(hidden) = minimized.try_recv() else {
            break;
        };
        match hidden.session.wait() {
            tray::Action::OpenWindow => resume = Some(hidden.resume),
            tray::Action::Quit => break,
        }
    }
}

fn run_window(minimize: Sender<app::MinimizedWindow>, resume: Option<app::WindowResume>) {
    Application::new().with_assets(Assets).run(move |cx: &mut App| {
        cx.bind_keys([
            KeyBinding::new("tab", app::Tab, None),
            KeyBinding::new("shift-tab", app::TabPrev, None),
            KeyBinding::new("ctrl-b", app::ToggleSidebar, None),
            KeyBinding::new("backspace", Backspace, Some("TextInput")),
            KeyBinding::new("delete", Delete, Some("TextInput")),
            KeyBinding::new("left", Left, Some("TextInput")),
            KeyBinding::new("right", Right, Some("TextInput")),
            KeyBinding::new("shift-left", SelectLeft, Some("TextInput")),
            KeyBinding::new("shift-right", SelectRight, Some("TextInput")),
            KeyBinding::new("ctrl-a", SelectAll, Some("TextInput")),
            KeyBinding::new("ctrl-v", Paste, Some("TextInput")),
            KeyBinding::new("ctrl-c", Copy, Some("TextInput")),
            KeyBinding::new("ctrl-x", Cut, Some("TextInput")),
            KeyBinding::new("ctrl-a", SelectAll, Some("LogConsole")),
            KeyBinding::new("ctrl-c", Copy, Some("LogConsole")),
            KeyBinding::new("home", Home, Some("TextInput")),
            KeyBinding::new("end", End, Some("TextInput")),
            KeyBinding::new("ctrl-space", ShowCharacterPalette, Some("TextInput")),
        ]);

        let bounds = resume.as_ref().map(|state| state.bounds).unwrap_or_else(|| {
            WindowBounds::Windowed(Bounds::centered(None, size(px(1280.), px(820.)), cx))
        });
        cx.open_window(
            WindowOptions {
                window_bounds: Some(bounds),
                window_min_size: Some(size(px(960.), px(640.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Quaker".into()),
                    ..Default::default()
                }),
                window_decorations: Some(WindowDecorations::Client),
                window_background: WindowBackgroundAppearance::Transparent,
                app_id: Some(APP_ID.into()),
                ..Default::default()
            },
            |window, cx| cx.new(|cx| app::QuakerApp::new(window, cx, minimize, resume)),
        )
        .unwrap();
        cx.activate(true);
    });
}
