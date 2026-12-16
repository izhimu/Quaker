//! Always-resident cross-platform system tray (`Linux` StatusNotifierItem via `ksni`;
//! `Windows` Shell_NotifyIconW and `macOS` NSStatusBar via `tray-icon`).
//!
//! Registered once at desktop startup and kept alive for the entire process lifetime so the tray
//! icon stays continuously visible both while the main window is open and while hidden to the tray.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
#[cfg(target_os = "linux")]
use std::sync::{LazyLock, Mutex};

use image::{ImageFormat, imageops::FilterType};

use crate::{gui::{APP_ICON_PNG, APP_ID, APP_NAME}, platform::instance::Requests};

const TRAY_LABEL_OPEN: &str = "显示主窗口";
const TRAY_LABEL_QUIT: &str = "退出 Quaker";
#[cfg(not(target_os = "linux"))]
const TRAY_MENU_OPEN_ID: &str = "open";
#[cfg(not(target_os = "linux"))]
const TRAY_MENU_QUIT_ID: &str = "quit";

/// Thread-safe handle shared with `QuakerApp` so views can inspect tray availability (and on Linux
/// retry D-Bus `StatusNotifierWatcher` registration if the desktop tray started late).
#[derive(Clone)]
pub struct TrayController {
    available: Arc<AtomicBool>,
    #[cfg(target_os = "linux")]
    linux: Arc<LinuxResidentTray>,
}

impl TrayController {
    #[inline]
    pub fn is_available(&self) -> bool {
        self.available.load(Ordering::Acquire)
    }

    #[cfg(target_os = "linux")]
    pub async fn ensure_registered(&self) -> bool {
        if self.is_available() {
            return true;
        }
        self.linux.try_register(&self.available).await
    }

    #[cfg(not(target_os = "linux"))]
    pub async fn ensure_registered(&self) -> bool {
        self.is_available()
    }
}

/// Main-thread owner of the resident tray icon; dropping it unregisters the tray icon on exit.
pub struct MainThreadTray {
    controller: TrayController,
    #[cfg(not(target_os = "linux"))]
    _tray: Option<tray_icon::TrayIcon>,
    #[cfg(not(target_os = "linux"))]
    init_attempted: bool,
    #[cfg(not(target_os = "linux"))]
    requests: Requests,
}

impl MainThreadTray {
    pub fn new(requests: Requests) -> Self {
        let available = Arc::new(AtomicBool::new(false));

        #[cfg(target_os = "linux")]
        {
            let linux = Arc::new(LinuxResidentTray {
                requests,
                handle: Mutex::new(None),
            });
            let controller = TrayController {
                available: available.clone(),
                linux: linux.clone(),
            };
            // Spawn non-blocking registration immediately so the tray icon appears as soon as
            // Quaker launches and remains resident while the window is open and closed.
            let _ = std::thread::Builder::new()
                .name("quaker-tray-init".into())
                .spawn(move || {
                    futures_lite::future::block_on(linux.try_register(&available));
                });
            Self { controller }
        }

        #[cfg(not(target_os = "linux"))]
        {
            let controller = TrayController { available };
            Self {
                controller,
                _tray: None,
                init_attempted: false,
                requests,
            }
        }
    }

    pub fn controller(&self) -> TrayController {
        self.controller.clone()
    }

    /// Ensures the native Windows (`Shell_NotifyIconW`) or macOS (`NSStatusBar`) tray icon is
    /// created once inside GPUI's `Application::run` callback (after STA OLE / `NSApp` setup).
    pub fn ensure_initialized_on_ui_thread(&mut self) {
        #[cfg(not(target_os = "linux"))]
        if !self.init_attempted {
            self.init_attempted = true;
            if let Some(tray) = spawn_native_tray(self.requests.clone()) {
                self._tray = Some(tray);
                self.controller.available.store(true, Ordering::Release);
            }
        }
    }
}

#[cfg(target_os = "linux")]
impl Drop for MainThreadTray {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.controller.linux.handle.lock()
            && let Some(handle) = guard.take()
        {
            drop(handle.shutdown());
        }
    }
}

#[cfg(target_os = "linux")]
static LINUX_ICON_PIXMAPS: LazyLock<Vec<ksni::Icon>> = LazyLock::new(|| {
    let image = image::load_from_memory_with_format(APP_ICON_PNG, ImageFormat::Png)
        .expect("bundled Quaker app icon is a valid PNG");
    [24, 48]
        .into_iter()
        .map(|size| {
            let mut data = image
                .resize_exact(size, size, FilterType::Lanczos3)
                .into_rgba8()
                .into_raw();
            // StatusNotifierItem uses ARGB32 in network byte order.
            for pixel in data.as_chunks_mut::<4>().0 {
                pixel.rotate_right(1);
            }
            ksni::Icon {
                width: size as i32,
                height: size as i32,
                data,
            }
        })
        .collect()
});

#[cfg(target_os = "linux")]
struct LinuxResidentTray {
    requests: Requests,
    handle: Mutex<Option<ksni::Handle<QuakerSniTray>>>,
}

#[cfg(target_os = "linux")]
impl LinuxResidentTray {
    async fn try_register(&self, available: &Arc<AtomicBool>) -> bool {
        use ksni::TrayMethods;

        if available.load(Ordering::Acquire) {
            return true;
        }
        let tray = QuakerSniTray {
            requests: self.requests.clone(),
            available: available.clone(),
        };
        let Ok(new_handle) = tray.spawn().await else {
            return false;
        };
        let mut guard = self.handle.lock().unwrap();
        if guard.is_some() && available.load(Ordering::Acquire) {
            drop(new_handle.shutdown());
        } else {
            if let Some(old_handle) = guard.replace(new_handle) {
                drop(old_handle.shutdown());
            }
            available.store(true, Ordering::Release);
        }
        true
    }
}

#[cfg(target_os = "linux")]
struct QuakerSniTray {
    requests: Requests,
    available: Arc<AtomicBool>,
}

#[cfg(target_os = "linux")]
impl ksni::Tray for QuakerSniTray {
    fn id(&self) -> String {
        APP_ID.into()
    }

    fn title(&self) -> String {
        APP_NAME.into()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        LINUX_ICON_PIXMAPS.clone()
    }

    fn activate(&mut self, _: i32, _: i32) {
        self.requests.request_open();
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::StandardItem;
        vec![
            StandardItem {
                label: TRAY_LABEL_OPEN.into(),
                activate: Box::new(|tray: &mut Self| tray.requests.request_open()),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: TRAY_LABEL_QUIT.into(),
                activate: Box::new(|tray: &mut Self| tray.requests.request_quit()),
                ..Default::default()
            }
            .into(),
        ]
    }

    fn watcher_online(&self) {
        self.available.store(true, Ordering::Release);
    }

    fn watcher_offline(&self, _: ksni::OfflineReason) -> bool {
        // GNOME Shell disables extensions (including AppIndicator / StatusNotifierWatcher) on
        // screen lock and re-enables them on unlock. Keep the resident service alive so ksni
        // automatically re-registers when the watcher returns, without waking the hidden window.
        self.available.store(false, Ordering::Release);
        true
    }
}

#[cfg(not(target_os = "linux"))]
fn spawn_native_tray(requests: Requests) -> Option<tray_icon::TrayIcon> {
    use tray_icon::{
        Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent,
        menu::{Menu, MenuEvent, MenuItem},
    };

    const ICON_SIZE: u32 = 48;
    let rgba = image::load_from_memory_with_format(APP_ICON_PNG, ImageFormat::Png)
        .ok()?
        .resize_exact(ICON_SIZE, ICON_SIZE, FilterType::Lanczos3)
        .into_rgba8()
        .into_raw();
    let icon = Icon::from_rgba(rgba, ICON_SIZE, ICON_SIZE).ok()?;

    let menu = Menu::new();
    menu.append_items(&[
        &MenuItem::with_id(TRAY_MENU_OPEN_ID, TRAY_LABEL_OPEN, true, None),
        &MenuItem::with_id(TRAY_MENU_QUIT_ID, TRAY_LABEL_QUIT, true, None),
    ])
    .ok()?;

    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(cfg!(target_os = "macos"))
        .with_autosave_name(APP_ID)
        .with_tooltip(APP_NAME)
        .with_icon(icon)
        .build()
        .ok()?;

    let req_menu = requests.clone();
    std::thread::Builder::new()
        .name("quaker-tray-menu".into())
        .spawn(move || {
            let recv = MenuEvent::receiver();
            while let Ok(ev) = recv.recv() {
                match ev.id().0.as_str() {
                    TRAY_MENU_OPEN_ID => req_menu.request_open(),
                    TRAY_MENU_QUIT_ID => req_menu.request_quit(),
                    _ => {}
                }
            }
        })
        .ok()?;

    if !cfg!(target_os = "macos") {
        std::thread::Builder::new()
            .name("quaker-tray-click".into())
            .spawn(move || {
                let recv = TrayIconEvent::receiver();
                while let Ok(ev) = recv.recv() {
                    let should_open = matches!(
                        ev,
                        TrayIconEvent::Click {
                            button: MouseButton::Left,
                            button_state: MouseButtonState::Up,
                            ..
                        } | TrayIconEvent::DoubleClick {
                            button: MouseButton::Left,
                            ..
                        }
                    );
                    if should_open {
                        requests.request_open();
                    }
                }
            })
            .ok()?;
    }

    Some(tray)
}

#[cfg(windows)]
pub fn pump_windows_tray_messages() {
    #[repr(C)]
    #[derive(Default)]
    struct PointW {
        x: i32,
        y: i32,
    }
    #[repr(C)]
    #[derive(Default)]
    struct MsgW {
        hwnd: *mut core::ffi::c_void,
        message: u32,
        wparam: usize,
        lparam: isize,
        time: u32,
        pt: PointW,
    }
    const PM_REMOVE: u32 = 0x0001;
    unsafe extern "system" {
        fn PeekMessageW(
            lp_msg: *mut MsgW,
            h_wnd: *mut core::ffi::c_void,
            w_msg_filter_min: u32,
            w_msg_filter_max: u32,
            w_remove_msg: u32,
        ) -> i32;
        fn TranslateMessage(lp_msg: *const MsgW) -> i32;
        fn DispatchMessageW(lp_msg: *const MsgW) -> isize;
    }
    // SAFETY: Drains the main thread's Win32 message queue while GPUI's window loop is paused so
    // `tray-icon`'s hidden message HWND processes clicks and context menus without delay.
    unsafe {
        let mut msg = MsgW::default();
        while PeekMessageW(&mut msg, core::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
            let _ = TranslateMessage(&msg);
            let _ = DispatchMessageW(&msg);
        }
    }
}

#[cfg(not(windows))]
pub fn pump_windows_tray_messages() {}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::platform::instance::Signal;
    use ksni::Tray;

    #[test]
    fn watcher_offline_keeps_window_hidden_and_tracks_availability() {
        let requests = Requests::default();
        let available = Arc::new(AtomicBool::new(true));
        let mut tray = QuakerSniTray {
            requests: requests.clone(),
            available: available.clone(),
        };

        assert!(tray.watcher_offline(ksni::OfflineReason::No));
        assert!(!available.load(Ordering::Acquire));
        assert_eq!(requests.take_signal(), None);

        tray.watcher_online();
        assert!(available.load(Ordering::Acquire));
        assert_eq!(requests.take_signal(), None);

        tray.activate(0, 0);
        assert_eq!(requests.take_signal(), Some(Signal::OpenWindow));
    }
}
