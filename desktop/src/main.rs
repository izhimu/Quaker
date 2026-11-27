mod app;
mod input;
mod ipc;

use gpui::{
    App, AppContext, Application, Bounds, Focusable, KeyBinding, TitlebarOptions,
    WindowBackgroundAppearance, WindowBounds, WindowDecorations, WindowOptions, px, size,
};
use input::{
    Backspace, Copy, Cut, Delete, End, Home, Left, Paste, Right, SelectAll, SelectLeft,
    SelectRight, ShowCharacterPalette,
};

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
    Application::new().run(|cx: &mut App| {
        cx.bind_keys([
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
            |window, cx| {
                let view = cx.new(|cx| app::QuakerApp::new(window, cx));
                window.focus(&view.read(cx).import_input.focus_handle(cx));
                view
            },
        )
        .unwrap();
        cx.activate(true);
    });
}
