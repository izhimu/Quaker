//! Quaker GPUI Desktop Workbench — unified `perch-ui` shell, frameless custom window controls,
//! compositor-verified Gaussian backdrop blur, resident system tray, and polyglot service console.

pub mod assets;
pub use assets as icons;
pub mod components;
pub mod ipc;
pub mod shell;
pub mod state;
pub mod theme;
pub mod tray;
pub mod views;
pub use views as app;

use std::{
    cell::RefCell,
    rc::Rc,
    sync::mpsc::{self, Sender},
    time::Duration,
};

use anyhow::Result;
use gpui::{App, AppContext, Bounds, KeyBinding, WindowBounds, WindowOptions, px, size};

use crate::gui::{
    assets::{APP_ICON_PATH, APP_ICON_PNG, quaker_assets},
    shell::{
        compositor_supports_window_blur, platform_titlebar_options, platform_window_background,
    },
};
use crate::platform::instance;

pub(crate) const APP_NAME: &str = "Quaker";
pub(crate) const APP_ID: &str = "dev.quaker.desktop";
/// macOS traffic-light origin `(13, 15)`: horizontally centered inside the `80px` macOS Slim Rail
/// (`13 + 54 + 13 = 80px`) and vertically centered inside `44px` headers (`15 + 14 + 15 = 44px`).
pub(crate) const MACOS_TRAFFIC_LIGHT_POS: (f32, f32) = perch_ui::shell::MACOS_SLIM_TRAFFIC_LIGHT_POS;
pub(crate) const MACOS_SLIM_RAIL_MIN_WIDTH: f32 = perch_ui::shell::SLIM_RAIL_WIDTH;
pub(crate) const MACOS_HEADER_MIN_HEIGHT: f32 = perch_ui::shell::UNIFIED_HEADER_HEIGHT;

pub fn run_gui() -> Result<()> {
    #[cfg(target_os = "linux")]
    crate::platform::desktop_entry::ensure_linux_desktop_integration();

    match instance::acquire()? {
        Some(inst) => {
            run_desktop_session(inst);
            Ok(())
        }
        None => Ok(()),
    }
}

fn secondary_key_binding<A: gpui::Action>(
    keystrokes: &str,
    action: A,
    context: Option<&str>,
    cx: &App,
) -> KeyBinding {
    let context_predicate =
        context.map(|ctx| gpui::KeyBindingContextPredicate::parse(ctx).unwrap().into());
    KeyBinding::load(
        keystrokes,
        Box::new(action),
        context_predicate,
        false,
        None,
        cx,
    )
    .unwrap()
}

fn bind_quaker_keys(cx: &mut App) {
    let bindings = [
        KeyBinding::new("tab", views::Tab, None),
        KeyBinding::new("shift-tab", views::TabPrev, None),
        secondary_key_binding("secondary-,", views::OpenSettings, None, cx),
        secondary_key_binding("secondary-b", views::ToggleSidebar, None, cx),
        secondary_key_binding("secondary-k", views::FocusSearch, None, cx),
        secondary_key_binding("secondary-f", views::FindLogs, None, cx),
        secondary_key_binding("secondary-a", views::LogSelectAll, Some("LogConsole"), cx),
        secondary_key_binding("secondary-c", views::LogCopy, Some("LogConsole"), cx),
    ];
    cx.bind_keys(bindings);
}

fn open_quaker_window(
    cx: &mut App,
    hidden_tx: Sender<views::WindowResume>,
    resume: Option<views::WindowResume>,
    initial_tray_action: Option<instance::TrayAction>,
    requests: instance::Requests,
    tray_controller: tray::TrayController,
) {
    requests.reset_window_closed();
    let persisted = state::load();
    let blur_enabled = persisted.window_blur && compositor_supports_window_blur();
    let centered = || {
        WindowBounds::Windowed(Bounds::centered(
            None,
            size(
                px(persisted.window_width as f32),
                px(persisted.window_height as f32),
            ),
            cx,
        ))
    };
    let bounds = resume
        .as_ref()
        .map(|saved| saved.bounds)
        .unwrap_or_else(centered);
    let opening = cx.open_window(
        WindowOptions {
            window_bounds: Some(bounds),
            window_min_size: Some(size(
                px(state::MIN_WINDOW_WIDTH as f32),
                px(state::MIN_WINDOW_HEIGHT as f32),
            )),
            titlebar: Some(platform_titlebar_options(
                cfg!(target_os = "windows"),
                cfg!(target_os = "macos"),
            )),
            #[cfg(target_os = "linux")]
            window_decorations: Some(gpui::WindowDecorations::Client),
            window_background: platform_window_background(
                cfg!(target_os = "linux"),
                blur_enabled,
            ),
            app_id: Some(APP_ID.into()),
            ..Default::default()
        },
        move |window, cx| {
            #[cfg(target_os = "windows")]
            shell::ensure_windows_window_visible(window);
            window.activate_window();
            cx.new(|cx| {
                let mut app = views::QuakerApp::new(
                    window,
                    cx,
                    hidden_tx,
                    resume,
                    requests,
                    tray_controller,
                );
                if let Some(action) = initial_tray_action {
                    app.handle_tray_action(action, window, cx);
                }
                app
            })
        },
    );
    cx.activate(true);
    cx.spawn(async move |cx| {
        if let Err(error) = opening.await {
            eprintln!("Failed to open Quaker desktop window: {error:#}");
            cx.update(|cx| cx.quit());
        }
    })
    .detach();
}

#[cfg(target_os = "macos")]
fn run_desktop_session(instance: instance::Instance) {
    let requests = instance.requests();
    let main_tray = Rc::new(RefCell::new(Some(tray::MainThreadTray::new(
        requests.clone(),
    ))));
    let tray_controller = main_tray
        .borrow()
        .as_ref()
        .expect("tray owner initialized")
        .controller();
    let (hidden_tx, hidden_rx) = mpsc::channel::<views::WindowResume>();
    let latest_resume: Rc<RefCell<Option<views::WindowResume>>> = Rc::new(RefCell::new(None));

    let req_for_reopen = requests.clone();
    let gpui_app = gpui_platform::application().with_assets(quaker_assets());
    gpui_app.on_reopen(move |_cx| {
        req_for_reopen.request_open();
    });

    let tray_for_run = main_tray.clone();
    let ctrl_for_run = tray_controller.clone();
    let req_for_run = requests.clone();
    let tx_for_run = hidden_tx.clone();
    let resume_store = latest_resume.clone();

    gpui_app.run(move |cx: &mut App| {
        if let Some(ref mut tray_owner) = *tray_for_run.borrow_mut() {
            tray_owner.ensure_initialized_on_ui_thread();
        }
        perch_ui::init(cx, crate::gui::theme::ThemeId::QuakerDark);
        bind_quaker_keys(cx);
        open_quaker_window(
            cx,
            tx_for_run.clone(),
            None,
            None,
            req_for_run.clone(),
            ctrl_for_run.clone(),
        );

        let tray_for_bg = tray_for_run.clone();
        cx.spawn(async move |cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(80))
                    .await;
                while let Ok(saved) = hidden_rx.try_recv() {
                    *resume_store.borrow_mut() = Some(saved);
                }
                let stop = cx.update(|cx| {
                    if let Some(ref mut tray_owner) = *tray_for_bg.borrow_mut() {
                        tray_owner.flush_native_menu_if_dirty();
                    }
                    if !cx.windows().is_empty() {
                        return false;
                    }
                    match req_for_run.take_signal() {
                        Some(instance::Signal::Quit) => {
                            let _ = tray_for_bg.borrow_mut().take();
                            cx.quit();
                            true
                        }
                        Some(instance::Signal::OpenWindow) => {
                            let resume = resume_store.borrow_mut().take();
                            open_quaker_window(
                                cx,
                                tx_for_run.clone(),
                                resume,
                                None,
                                req_for_run.clone(),
                                ctrl_for_run.clone(),
                            );
                            false
                        }
                        Some(instance::Signal::Action(action)) => {
                            let (open_win, do_quit, deferred) =
                                tray::execute_headless_tray_action(
                                    action,
                                    &ctrl_for_run,
                                    &req_for_run,
                                );
                            if let Some(ref mut tray_owner) = *tray_for_bg.borrow_mut() {
                                tray_owner.flush_native_menu_if_dirty();
                            }
                            if do_quit {
                                let _ = tray_for_bg.borrow_mut().take();
                                cx.quit();
                                return true;
                            }
                            if open_win {
                                let resume = resume_store.borrow_mut().take();
                                open_quaker_window(
                                    cx,
                                    tx_for_run.clone(),
                                    resume,
                                    deferred,
                                    req_for_run.clone(),
                                    ctrl_for_run.clone(),
                                );
                            }
                            false
                        }
                        None => false,
                    }
                });
                if stop {
                    break;
                }
            }
        })
        .detach();
    });
}

#[cfg(not(target_os = "macos"))]
fn run_desktop_session(instance: instance::Instance) {
    let requests = instance.requests();
    let main_tray = Rc::new(RefCell::new(tray::MainThreadTray::new(requests.clone())));
    let tray_controller = main_tray.borrow().controller();
    let (hidden_tx, hidden_rx) = mpsc::channel::<views::WindowResume>();
    let mut resume = None;
    let mut pending_tray_action: Option<instance::TrayAction> = None;

    loop {
        let tray_for_run = main_tray.clone();
        let ctrl_for_run = tray_controller.clone();
        let req_for_run = requests.clone();
        let tx_for_run = hidden_tx.clone();
        let next_resume = resume.take();
        let next_action = pending_tray_action.take();

        gpui_platform::application()
            .with_assets(quaker_assets())
            .run(move |cx: &mut App| {
                tray_for_run.borrow_mut().ensure_initialized_on_ui_thread();
                perch_ui::init(cx, crate::gui::theme::ThemeId::QuakerDark);
                bind_quaker_keys(cx);
                let tray_bg = tray_for_run.clone();
                cx.spawn(async move |cx| {
                    loop {
                        cx.background_executor()
                            .timer(Duration::from_millis(250))
                            .await;
                        let keep = cx.update(|cx| {
                            tray_bg.borrow_mut().flush_native_menu_if_dirty();
                            !cx.windows().is_empty()
                        });
                        if !keep {
                            break;
                        }
                    }
                })
                .detach();
                open_quaker_window(
                    cx,
                    tx_for_run,
                    next_resume,
                    next_action,
                    req_for_run,
                    ctrl_for_run,
                );
            });

        let mut latest_hidden = None;
        while let Ok(saved) = hidden_rx.try_recv() {
            latest_hidden = Some(saved);
        }
        let Some(saved_resume) = latest_hidden else {
            break;
        };
        if matches!(requests.take_signal(), Some(instance::Signal::Quit)) {
            break;
        }

        let should_reopen = loop {
            tray::pump_windows_tray_messages();
            main_tray.borrow_mut().flush_native_menu_if_dirty();
            let wait_slice = if cfg!(windows) {
                Duration::from_millis(50)
            } else {
                Duration::from_millis(250)
            };
            match requests.wait_timeout_for_signal(wait_slice) {
                Some(instance::Signal::OpenWindow) => break true,
                Some(instance::Signal::Action(action)) => {
                    let (open_win, do_quit, deferred) =
                        tray::execute_headless_tray_action(action, &tray_controller, &requests);
                    main_tray.borrow_mut().flush_native_menu_if_dirty();
                    if do_quit {
                        break false;
                    }
                    if open_win {
                        pending_tray_action = deferred;
                        break true;
                    }
                }
                Some(instance::Signal::Quit) => break false,
                None => {}
            }
        };

        if should_reopen {
            resume = Some(saved_resume);
        } else {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::AssetSource;
    use perch_ui::IconName;

    #[test]
    fn quaker_assets_serve_stack_logo_and_unified_perch_icons() {
        let assets = quaker_assets();
        assert!(assets.load(APP_ICON_PATH).unwrap().is_some());
        for &icon in IconName::ALL {
            let bytes = assets
                .load(icon.path())
                .expect("asset load ok")
                .unwrap_or_else(|| panic!("missing icon {}", icon.path()));
            assert!(bytes.starts_with(b"<svg"), "invalid SVG for {:?}", icon);
        }
        assert_eq!(assets.list("icons").unwrap().len(), IconName::ALL.len());
    }
}
