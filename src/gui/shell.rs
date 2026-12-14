//! Unified frameless window chrome, Wayland/GNOME Gaussian blur capability detection & fallback,
//! and Win32 DWM / macOS AppKit window appearance synchronization.

use crate::gui::{APP_ID, APP_NAME, MACOS_TRAFFIC_LIGHT_POS};
#[cfg(target_os = "linux")]
use crate::platform::paths::user_home_dir;
use gpui::{TitlebarOptions, WindowBackgroundAppearance, point, px};
#[cfg(any(unix, test))]
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(unix)]
use std::time::{Duration, Instant};

/// Cached native OS window frame & backdrop blur state so DWM / AppKit / Wayland updates run only on change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NativeChromeSyncState {
    pub is_dark: bool,
    pub blur_enabled: bool,
    pub caption_colorref: u32,
    pub text_colorref: u32,
    pub border_colorref: u32,
}

#[cfg(any(target_os = "windows", test))]
#[inline]
pub(crate) fn windows_direct_composition_disabled() -> bool {
    cfg!(target_os = "windows")
        && std::env::var_os("GPUI_DISABLE_DIRECT_COMPOSITION")
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WindowBlurEnvOverride {
    ForceEnable,
    ForceDisable,
}

#[inline]
pub(crate) fn parse_window_blur_env_override(raw: Option<&str>) -> Option<WindowBlurEnvOverride> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
        None
    } else if matches!(trimmed, "1")
        || trimmed.eq_ignore_ascii_case("true")
        || trimmed.eq_ignore_ascii_case("yes")
        || trimmed.eq_ignore_ascii_case("on")
        || trimmed.eq_ignore_ascii_case("force")
    {
        Some(WindowBlurEnvOverride::ForceEnable)
    } else if matches!(trimmed, "0")
        || trimmed.eq_ignore_ascii_case("false")
        || trimmed.eq_ignore_ascii_case("no")
        || trimmed.eq_ignore_ascii_case("off")
    {
        Some(WindowBlurEnvOverride::ForceDisable)
    } else {
        None
    }
}

static COMPOSITOR_WINDOW_BLUR_CACHE: OnceLock<AtomicBool> = OnceLock::new();

#[inline]
pub(crate) fn compositor_supports_window_blur() -> bool {
    COMPOSITOR_WINDOW_BLUR_CACHE
        .get_or_init(|| AtomicBool::new(detect_compositor_window_blur_support()))
        .load(Ordering::Relaxed)
}

#[allow(dead_code)]
pub(crate) fn refresh_compositor_window_blur_support() -> bool {
    let supported = detect_compositor_window_blur_support();
    COMPOSITOR_WINDOW_BLUR_CACHE
        .get_or_init(|| AtomicBool::new(supported))
        .store(supported, Ordering::Relaxed);
    supported
}

fn detect_compositor_window_blur_support() -> bool {
    let env_val = std::env::var("QUAKER_WINDOW_BLUR")
        .ok()
        .or_else(|| std::env::var("WALDO_WINDOW_BLUR").ok());
    if let Some(ov) = parse_window_blur_env_override(env_val.as_deref()) {
        return ov == WindowBlurEnvOverride::ForceEnable;
    }
    #[cfg(target_os = "macos")]
    {
        true
    }
    #[cfg(target_os = "windows")]
    {
        !windows_direct_composition_disabled()
    }
    #[cfg(target_os = "linux")]
    {
        detect_linux_compositor_window_blur_support()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        false
    }
}

#[cfg(any(unix, test))]
fn resolve_wayland_socket_path(
    wayland_display: Option<&std::ffi::OsStr>,
    xdg_runtime_dir: Option<&std::ffi::OsStr>,
    xdg_session_type: Option<&std::ffi::OsStr>,
) -> Option<PathBuf> {
    let display = wayland_display.filter(|v| !v.is_empty()).or_else(|| {
        let is_wayland = xdg_session_type.is_some_and(|s| s.eq_ignore_ascii_case("wayland"));
        is_wayland.then(|| std::ffi::OsStr::new("wayland-0"))
    })?;
    let display_path = PathBuf::from(display);
    if display_path.is_absolute() {
        return Some(display_path);
    }
    let runtime_dir = PathBuf::from(xdg_runtime_dir.filter(|v| !v.is_empty())?);
    Some(runtime_dir.join(display_path))
}

#[cfg(any(unix, test))]
fn parse_wayland_registry_global_interface(payload: &[u8]) -> Option<&str> {
    if payload.len() < 12 {
        return None;
    }
    let str_len = u32::from_ne_bytes(payload[4..8].try_into().ok()?) as usize;
    if str_len == 0 {
        return None;
    }
    let padded_len = (str_len + 3) & !3;
    if payload.len() < 8 + padded_len + 4 {
        return None;
    }
    let raw_str = &payload[8..8 + str_len];
    let without_nul = raw_str.strip_suffix(&[0]).unwrap_or(raw_str);
    std::str::from_utf8(without_nul).ok()
}

#[cfg(unix)]
fn wayland_socket_advertises_global(socket_path: &std::path::Path, target_interface: &str) -> bool {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;

    let Ok(mut stream) = UnixStream::connect(socket_path) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(150)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(150)));

    let mut req = [0u8; 24];
    req[0..4].copy_from_slice(&1u32.to_ne_bytes());
    req[4..8].copy_from_slice(&((12u32 << 16) | 1u32).to_ne_bytes());
    req[8..12].copy_from_slice(&2u32.to_ne_bytes());
    req[12..16].copy_from_slice(&1u32.to_ne_bytes());
    req[16..20].copy_from_slice(&((12u32 << 16) | 0u32).to_ne_bytes());
    req[20..24].copy_from_slice(&3u32.to_ne_bytes());
    if stream.write_all(&req).is_err() || stream.flush().is_err() {
        return false;
    }

    let deadline = Instant::now() + Duration::from_millis(250);
    let mut buf = Vec::with_capacity(4096);
    let mut scratch = [0u8; 2048];
    let mut cursor = 0usize;
    let mut parsed_msgs = 0usize;

    while Instant::now() < deadline && parsed_msgs < 1024 {
        while buf.len().saturating_sub(cursor) >= 8 {
            let sender_id = u32::from_ne_bytes(buf[cursor..cursor + 4].try_into().unwrap());
            let word1 = u32::from_ne_bytes(buf[cursor + 4..cursor + 8].try_into().unwrap());
            let opcode = (word1 & 0xffff) as u16;
            let msg_size = (word1 >> 16) as usize;
            if !(8..=4096).contains(&msg_size) {
                return false;
            }
            if buf.len() - cursor < msg_size {
                break;
            }
            let payload = &buf[cursor + 8..cursor + msg_size];
            cursor += msg_size;
            parsed_msgs += 1;

            if sender_id == 2
                && opcode == 0
                && parse_wayland_registry_global_interface(payload) == Some(target_interface)
            {
                return true;
            }
            if sender_id == 3 && opcode == 0 {
                return false;
            }
        }
        if cursor > 0 {
            buf.drain(..cursor);
            cursor = 0;
        }
        match stream.read(&mut scratch) {
            Ok(0) | Err(_) => break,
            Ok(n) => buf.extend_from_slice(&scratch[..n]),
        }
    }
    false
}

#[cfg(any(target_os = "linux", test))]
fn gnome_extension_info_is_active(gdbus_stdout: &str) -> bool {
    let has_active_state = gdbus_stdout.contains("'state': <1.0>")
        || gdbus_stdout.contains("'state': <uint32 1>")
        || gdbus_stdout.contains("'state': <1>");
    let is_enabled = gdbus_stdout.contains("'enabled': <true>");
    has_active_state || (is_enabled && !gdbus_stdout.contains("'state': <"))
}

#[cfg(any(target_os = "linux", test))]
fn parse_gvariant_quoted_strings(raw_list: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut active_quote: Option<char> = None;
    let mut current = String::new();
    let mut escaped = false;
    for ch in raw_list.chars() {
        if let Some(q) = active_quote {
            if escaped {
                current.push(ch);
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                items.push(std::mem::take(&mut current));
                active_quote = None;
            } else {
                current.push(ch);
            }
        } else if ch == '\'' || ch == '"' {
            active_quote = Some(ch);
        }
    }
    items
}

#[cfg(any(target_os = "linux", test))]
fn gnome_blur_my_shell_covers_app_id(applications_dconf: &str, app_id: &str) -> bool {
    let mut blur_enabled = true;
    let mut enable_all = false;
    let mut whitelist: Option<Vec<String>> = None;
    let mut blacklist: Vec<String> = Vec::new();

    for raw_line in applications_dconf.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('[') || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        match key {
            "blur" => blur_enabled = val == "true",
            "enable-all" => enable_all = val == "true",
            "whitelist" => whitelist = Some(parse_gvariant_quoted_strings(val)),
            "blacklist" => blacklist = parse_gvariant_quoted_strings(val),
            _ => {}
        }
    }

    if !blur_enabled {
        return false;
    }
    let matches_app = |entry: &str| {
        let e = entry.trim();
        e.eq_ignore_ascii_case(app_id)
            || e.eq_ignore_ascii_case("quaker")
            || e.eq_ignore_ascii_case("dev.quaker.desktop.desktop")
    };
    if enable_all {
        !blacklist.iter().any(|item| matches_app(item))
    } else if let Some(wl) = whitelist {
        wl.iter().any(|item| matches_app(item))
    } else {
        false
    }
}

#[cfg(target_os = "linux")]
fn gnome_extension_installed_on_disk(uuid: &str) -> bool {
    let rel = format!("gnome-shell/extensions/{uuid}");
    if let Some(data_home) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        if PathBuf::from(data_home).join(&rel).is_dir() {
            return true;
        }
    } else if user_home_dir().join(".local/share").join(&rel).is_dir() {
        return true;
    }
    let data_dirs = std::env::var_os("XDG_DATA_DIRS")
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| std::ffi::OsStr::new("/usr/local/share:/usr/share").to_os_string());
    std::env::split_paths(&data_dirs).any(|dir| dir.join(&rel).is_dir())
}

#[cfg(target_os = "linux")]
fn probe_gnome_blur_my_shell_for_app(app_id: &str) -> bool {
    use std::process::{Command, Stdio};

    const UUID: &str = "blur-my-shell@aunetx";
    if !gnome_extension_installed_on_disk(UUID) {
        return false;
    }

    let ext_active = Command::new("gdbus")
        .args([
            "call",
            "--session",
            "--dest",
            "org.gnome.Shell.Extensions",
            "--object-path",
            "/org/gnome/Shell/Extensions",
            "--method",
            "org.gnome.Shell.Extensions.GetExtensionInfo",
            UUID,
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .is_some_and(|o| gnome_extension_info_is_active(&String::from_utf8_lossy(&o.stdout)));
    if !ext_active {
        return false;
    }

    Command::new("dconf")
        .args(["dump", "/org/gnome/shell/extensions/blur-my-shell/applications/"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .is_some_and(|o| {
            gnome_blur_my_shell_covers_app_id(&String::from_utf8_lossy(&o.stdout), app_id)
        })
}

#[cfg(target_os = "linux")]
fn detect_linux_compositor_window_blur_support() -> bool {
    if let Some(sock) = resolve_wayland_socket_path(
        std::env::var_os("WAYLAND_DISPLAY").as_deref(),
        std::env::var_os("XDG_RUNTIME_DIR").as_deref(),
        std::env::var_os("XDG_SESSION_TYPE").as_deref(),
    ) && wayland_socket_advertises_global(&sock, "org_kde_kwin_blur_manager")
    {
        return true;
    }

    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    if desktop
        .split(':')
        .any(|part| part.eq_ignore_ascii_case("GNOME"))
        && probe_gnome_blur_my_shell_for_app(APP_ID)
    {
        return true;
    }
    false
}

/// Window controls policy:
/// - **macOS**: uses genuine native macOS traffic lights (`false`)
/// - **Windows**: unified custom Minimize / Maximize-Restore / Close controls (`true`) unless DirectComposition is disabled
/// - **Linux**: unified custom Minimize / Maximize-Restore / Close controls when CSD is active
#[inline]
pub(crate) fn should_show_custom_window_controls(
    is_macos: bool,
    is_windows: bool,
    decorations: gpui::Decorations,
) -> bool {
    if is_macos {
        false
    } else if is_windows {
        #[cfg(target_os = "windows")]
        {
            !windows_direct_composition_disabled()
        }
        #[cfg(not(target_os = "windows"))]
        {
            true
        }
    } else {
        matches!(decorations, gpui::Decorations::Client { .. })
    }
}

#[inline]
pub(crate) fn uses_custom_window_controls(window: &gpui::Window) -> bool {
    should_show_custom_window_controls(
        cfg!(target_os = "macos"),
        cfg!(target_os = "windows"),
        window.window_decorations(),
    )
}

#[inline]
pub(crate) fn macos_traffic_light_inset_active(is_macos: bool, is_fullscreen: bool) -> bool {
    is_macos && !is_fullscreen
}

#[inline]
pub(crate) const fn hex_to_win32_colorref(rgb_hex: u32) -> u32 {
    let r = (rgb_hex >> 16) & 0xff;
    let g = (rgb_hex >> 8) & 0xff;
    let b = rgb_hex & 0xff;
    (b << 16) | (g << 8) | r
}

pub(crate) fn platform_titlebar_options(_is_windows: bool, is_macos: bool) -> TitlebarOptions {
    #[cfg(target_os = "windows")]
    let appears_transparent = !windows_direct_composition_disabled();
    #[cfg(not(target_os = "windows"))]
    let appears_transparent = true;

    TitlebarOptions {
        title: Some(APP_NAME.into()),
        appears_transparent,
        traffic_light_position: is_macos
            .then(|| point(px(MACOS_TRAFFIC_LIGHT_POS.0), px(MACOS_TRAFFIC_LIGHT_POS.1))),
    }
}

#[inline]
pub(crate) fn platform_window_background(
    is_linux: bool,
    blur_enabled: bool,
) -> WindowBackgroundAppearance {
    if blur_enabled {
        WindowBackgroundAppearance::Blurred
    } else if is_linux {
        WindowBackgroundAppearance::Transparent
    } else {
        WindowBackgroundAppearance::Opaque
    }
}

pub(crate) fn handle_custom_titlebar_mouse_down(
    ev: &gpui::MouseDownEvent,
    window: &mut gpui::Window,
) {
    #[cfg(target_os = "linux")]
    if matches!(
        window.window_decorations(),
        gpui::Decorations::Client { .. }
    ) {
        if ev.click_count >= 2 {
            window.zoom_window();
        } else {
            window.start_window_move();
        }
    }

    #[cfg(target_os = "macos")]
    {
        if ev.click_count >= 2 {
            window.titlebar_double_click();
        } else {
            start_macos_window_drag(window);
        }
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let _ = (ev, window);
}

#[cfg_attr(not(any(target_os = "windows", target_os = "macos")), allow(dead_code))]
fn raw_platform_window_handle(window: &gpui::Window) -> Option<raw_window_handle::RawWindowHandle> {
    raw_window_handle::HasWindowHandle::window_handle(window)
        .ok()
        .map(|h| h.as_raw())
}

#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)]
fn start_macos_window_drag(window: &gpui::Window) {
    use objc::{class, msg_send, runtime::Object, sel, sel_impl};
    use raw_window_handle::RawWindowHandle;

    const NS_EVENT_TYPE_LEFT_MOUSE_DOWN: usize = 1;

    let Some(RawWindowHandle::AppKit(appkit)) = raw_platform_window_handle(window) else {
        return;
    };
    // SAFETY: GPUI dispatches `on_mouse_down` synchronously on the main AppKit thread while `GPUIView`
    // and its `NSWindow` are alive; checking `NSEventTypeLeftMouseDown` guarantees `currentEvent` is valid.
    unsafe {
        let ns_view = appkit.ns_view.as_ptr().cast::<Object>();
        if ns_view.is_null() {
            return;
        }
        let ns_window: *mut Object = msg_send![ns_view, window];
        if ns_window.is_null() {
            return;
        }
        let ns_app: *mut Object = msg_send![class!(NSApplication), sharedApplication];
        if ns_app.is_null() {
            return;
        }
        let current_event: *mut Object = msg_send![ns_app, currentEvent];
        if current_event.is_null() {
            return;
        }
        let event_type: usize = msg_send![current_event, type];
        if event_type == NS_EVENT_TYPE_LEFT_MOUSE_DOWN {
            let _: () = msg_send![ns_window, performWindowDragWithEvent: current_event];
        }
    }
}

pub(crate) fn sync_native_window_chrome(
    window: &gpui::Window,
    cache: &mut Option<NativeChromeSyncState>,
    is_dark: bool,
    blur_enabled: bool,
    caption_hex: u32,
    text_hex: u32,
    border_hex: u32,
) {
    let next = NativeChromeSyncState {
        is_dark,
        blur_enabled,
        caption_colorref: hex_to_win32_colorref(caption_hex),
        text_colorref: hex_to_win32_colorref(text_hex),
        border_colorref: hex_to_win32_colorref(border_hex),
    };
    if *cache == Some(next) {
        return;
    }
    let prev_dark = cache.map(|s| s.is_dark);
    let prev_blur = cache.map(|s| s.blur_enabled);
    *cache = Some(next);

    if prev_blur != Some(blur_enabled) {
        window.set_background_appearance(platform_window_background(
            cfg!(target_os = "linux"),
            blur_enabled,
        ));
    }

    #[cfg(target_os = "windows")]
    {
        let _ = prev_dark;
        apply_windows_dwm_chrome(window, next);
    }

    #[cfg(target_os = "macos")]
    if prev_dark != Some(is_dark) {
        apply_macos_window_appearance(window, is_dark);
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let _ = (window, prev_dark);
}

#[cfg(target_os = "windows")]
fn apply_windows_dwm_chrome(window: &gpui::Window, state: NativeChromeSyncState) {
    use raw_window_handle::RawWindowHandle;

    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    const DWMWA_BORDER_COLOR: u32 = 34;
    const DWMWA_CAPTION_COLOR: u32 = 35;
    const DWMWA_TEXT_COLOR: u32 = 36;
    const DWMWA_SYSTEMBACKDROP_TYPE: u32 = 38;
    const DWMWCP_ROUND: u32 = 2;
    const DWMSBT_NONE: u32 = 1;
    const DWMSBT_TRANSIENTWINDOW: u32 = 3;

    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: *mut core::ffi::c_void,
            dw_attribute: u32,
            pv_attribute: *const core::ffi::c_void,
            cb_attribute: u32,
        ) -> i32;
    }

    let Some(RawWindowHandle::Win32(win32)) = raw_platform_window_handle(window) else {
        return;
    };
    let hwnd = win32.hwnd.get() as *mut core::ffi::c_void;
    let dark_bool: i32 = i32::from(state.is_dark);
    let corner_pref: u32 = DWMWCP_ROUND;
    let backdrop_type: u32 = if state.blur_enabled && !windows_direct_composition_disabled() {
        DWMSBT_TRANSIENTWINDOW
    } else {
        DWMSBT_NONE
    };
    // SAFETY: `hwnd` is a live Win32 window handle owned by GPUI on the UI thread.
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&raw const dark_bool).cast(),
            core::mem::size_of::<i32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&raw const corner_pref).cast(),
            core::mem::size_of::<u32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            (&raw const backdrop_type).cast(),
            core::mem::size_of::<u32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            (&raw const state.border_colorref).cast(),
            core::mem::size_of::<u32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_CAPTION_COLOR,
            (&raw const state.caption_colorref).cast(),
            core::mem::size_of::<u32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_TEXT_COLOR,
            (&raw const state.text_colorref).cast(),
            core::mem::size_of::<u32>() as u32,
        );
    }
}

#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)]
fn apply_macos_window_appearance(window: &gpui::Window, is_dark: bool) {
    use objc::{class, msg_send, runtime::Object, sel, sel_impl};
    use raw_window_handle::RawWindowHandle;

    let Some(RawWindowHandle::AppKit(appkit)) = raw_platform_window_handle(window) else {
        return;
    };
    let name_cstr = if is_dark {
        c"NSAppearanceNameDarkAqua"
    } else {
        c"NSAppearanceNameAqua"
    };
    // SAFETY: Runs on the main AppKit thread against GPUI's live `NSView`.
    unsafe {
        let ns_view = appkit.ns_view.as_ptr().cast::<Object>();
        if ns_view.is_null() {
            return;
        }
        let ns_window: *mut Object = msg_send![ns_view, window];
        if ns_window.is_null() {
            return;
        }
        let ns_name: *mut Object =
            msg_send![class!(NSString), stringWithUTF8String: name_cstr.as_ptr()];
        if ns_name.is_null() {
            return;
        }
        let appearance: *mut Object = msg_send![class!(NSAppearance), appearanceNamed: ns_name];
        if !appearance.is_null() {
            let _: () = msg_send![ns_window, setAppearance: appearance];
        }
    }
}

#[cfg(target_os = "windows")]
pub(crate) fn ensure_windows_window_visible(window: &gpui::Window) {
    use raw_window_handle::RawWindowHandle;

    const SW_SHOWNORMAL: i32 = 1;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn IsWindowVisible(hwnd: *mut core::ffi::c_void) -> i32;
        fn ShowWindow(hwnd: *mut core::ffi::c_void, n_cmd_show: i32) -> i32;
    }

    let Some(RawWindowHandle::Win32(win32)) = raw_platform_window_handle(window) else {
        return;
    };
    let hwnd = win32.hwnd.get() as *mut core::ffi::c_void;
    // SAFETY: `hwnd` is GPUI's live Win32 window on the UI thread.
    unsafe {
        if IsWindowVisible(hwnd) == 0 {
            let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cross_platform_native_vs_custom_window_chrome_policy() {
        let client_dec = gpui::Decorations::Client {
            tiling: gpui::Tiling::default(),
        };
        let server_dec = gpui::Decorations::Server;

        assert!(!should_show_custom_window_controls(true, false, client_dec));
        assert!(!should_show_custom_window_controls(true, false, server_dec));
        assert!(should_show_custom_window_controls(false, true, client_dec));
        assert!(should_show_custom_window_controls(false, true, server_dec));
        assert!(should_show_custom_window_controls(false, false, client_dec));
        assert!(!should_show_custom_window_controls(false, false, server_dec));

        let win_tb = platform_titlebar_options(true, false);
        assert_eq!(win_tb.title.as_ref().map(AsRef::as_ref), Some("Quaker"));
        assert!(win_tb.appears_transparent);
        assert!(win_tb.traffic_light_position.is_none());

        let mac_tb = platform_titlebar_options(false, true);
        assert!(mac_tb.appears_transparent);
        assert_eq!(
            mac_tb.traffic_light_position,
            Some(point(
                px(MACOS_TRAFFIC_LIGHT_POS.0),
                px(MACOS_TRAFFIC_LIGHT_POS.1),
            ))
        );

        assert!(matches!(
            platform_window_background(true, true),
            WindowBackgroundAppearance::Blurred
        ));
        assert!(matches!(
            platform_window_background(true, false),
            WindowBackgroundAppearance::Transparent
        ));
        assert!(matches!(
            platform_window_background(false, false),
            WindowBackgroundAppearance::Opaque
        ));

        assert!(macos_traffic_light_inset_active(true, false));
        assert!(!macos_traffic_light_inset_active(true, true));
        assert_eq!(hex_to_win32_colorref(0x131920), 0x0020_1913);
    }

    #[test]
    fn linux_compositor_blur_detection_and_gnome_fallback_parsers() {
        assert!(!windows_direct_composition_disabled());
        assert_eq!(
            parse_window_blur_env_override(Some("1")),
            Some(WindowBlurEnvOverride::ForceEnable)
        );
        assert_eq!(
            parse_window_blur_env_override(Some("0")),
            Some(WindowBlurEnvOverride::ForceDisable)
        );
        assert_eq!(parse_window_blur_env_override(Some("auto")), None);

        let unwhitelisted = "[/]\nblur=true\nenable-all=false\nwhitelist=['tabby']\n";
        assert!(!gnome_blur_my_shell_covers_app_id(unwhitelisted, APP_ID));

        let whitelisted = "[/]\nblur=true\nenable-all=false\nwhitelist=['dev.quaker.desktop']\n";
        assert!(gnome_blur_my_shell_covers_app_id(whitelisted, APP_ID));
    }
}
