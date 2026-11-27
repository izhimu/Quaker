mod app;
mod input;
mod ipc;

use std::borrow::Cow;

use gpui::{
    App, AppContext, Application, AssetSource, Bounds, KeyBinding, SharedString, TitlebarOptions,
    WindowBackgroundAppearance, WindowBounds, WindowDecorations, WindowOptions, px, size,
};
use input::{
    Backspace, Copy, Cut, Delete, End, Home, Left, Paste, Right, SelectAll, SelectLeft,
    SelectRight, ShowCharacterPalette,
};

struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        Ok(match path {
            "icons/bell.svg" => Some(Cow::Borrowed(include_bytes!("../assets/icons/bell.svg"))),
            _ => None,
        })
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(match path {
            "icons" => vec!["bell.svg".into()],
            _ => Vec::new(),
        })
    }
}

fn main() {
    match std::env::args_os().skip(1).collect::<Vec<_>>().as_slice() {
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
        [arg] if arg == "--help" => {
            println!(
                "quaker [--help | --version | mcp --stdio]\nLaunch the Quaker desktop application."
            );
            return;
        }
        _ => {
            eprintln!("Unknown arguments. See quaker --help.");
            std::process::exit(2);
        }
    }
    Application::new().with_assets(Assets).run(|cx: &mut App| {
        cx.bind_keys([
            KeyBinding::new("tab", app::Tab, None),
            KeyBinding::new("shift-tab", app::TabPrev, None),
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
            KeyBinding::new("home", Home, Some("TextInput")),
            KeyBinding::new("end", End, Some("TextInput")),
            KeyBinding::new("ctrl-space", ShowCharacterPalette, Some("TextInput")),
        ]);

        let bounds = Bounds::centered(None, size(px(1280.), px(820.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(960.), px(640.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Quaker".into()),
                    ..Default::default()
                }),
                window_decorations: Some(WindowDecorations::Client),
                window_background: WindowBackgroundAppearance::Transparent,
                app_id: Some("dev.quaker.desktop".into()),
                ..Default::default()
            },
            |window, cx| cx.new(|cx| app::QuakerApp::new(window, cx)),
        )
        .unwrap();
        cx.activate(true);
    });
}
