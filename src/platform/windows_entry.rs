//! Win32 GUI-subsystem parent-console re-attachment and modal crash/error reporting.

#[cfg(all(windows, feature = "gui"))]
use crate::platform::paths::state_dir;
#[cfg(all(windows, feature = "gui"))]
use std::io::Write;
#[cfg(all(windows, feature = "gui"))]
use std::path::PathBuf;

#[cfg(all(windows, feature = "gui"))]
pub fn configure_windows_gpui_defaults() {
    // Windows unifies with Linux on frameless custom window controls (`appears_transparent: true`)
    // paired with DirectComposition (`DXGI_ALPHA_MODE_PREMULTIPLIED`) so DWM Acrylic / Gaussian
    // backdrop blur (`WindowBackgroundAppearance::Blurred`) renders smoothly. Users on legacy RDP
    // or software VMs can still set `GPUI_DISABLE_DIRECT_COMPOSITION=1` in their environment.
}

#[cfg(not(all(windows, feature = "gui")))]
pub fn configure_windows_gpui_defaults() {}

#[cfg(all(windows, feature = "gui"))]
pub fn attach_windows_parent_console_if_cli() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        return;
    }
    if matches!(args.as_slice(), [a] if a == "--daemon" || a.eq_ignore_ascii_case("gui"))
        || matches!(args.as_slice(), [a, b] if a == "mcp" && b == "--stdio")
        || matches!(args.as_slice(), [a] if a.eq_ignore_ascii_case("stdio"))
    {
        return;
    }

    const ATTACH_PARENT_PROCESS: u32 = 0xFFFF_FFFF;
    const STD_INPUT_HANDLE: u32 = 0xFFFF_FFF6;
    const STD_OUTPUT_HANDLE: u32 = 0xFFFF_FFF5;
    const STD_ERROR_HANDLE: u32 = 0xFFFF_FFF4;
    const FILE_TYPE_UNKNOWN: u32 = 0;

    unsafe extern "system" {
        fn AttachConsole(dw_process_id: u32) -> i32;
        fn GetStdHandle(n_std_handle: u32) -> *mut core::ffi::c_void;
        fn SetStdHandle(n_std_handle: u32, h_handle: *mut core::ffi::c_void) -> i32;
        fn GetFileType(h_file: *mut core::ffi::c_void) -> u32;
    }

    // SAFETY: Standard Win32 `kernel32` handle inspection & restoration around `AttachConsole`.
    unsafe {
        let is_valid_handle = |h: *mut core::ffi::c_void| -> bool {
            !h.is_null() && (h as isize) != -1 && GetFileType(h) != FILE_TYPE_UNKNOWN
        };
        let saved_in = GetStdHandle(STD_INPUT_HANDLE);
        let saved_out = GetStdHandle(STD_OUTPUT_HANDLE);
        let saved_err = GetStdHandle(STD_ERROR_HANDLE);
        let has_in = is_valid_handle(saved_in);
        let has_out = is_valid_handle(saved_out);
        let has_err = is_valid_handle(saved_err);

        if has_out && has_err {
            return;
        }

        if AttachConsole(ATTACH_PARENT_PROCESS) != 0 {
            if has_in {
                let _ = SetStdHandle(STD_INPUT_HANDLE, saved_in);
            }
            if has_out {
                let _ = SetStdHandle(STD_OUTPUT_HANDLE, saved_out);
            }
            if has_err {
                let _ = SetStdHandle(STD_ERROR_HANDLE, saved_err);
            }
        }
    }
}

#[cfg(not(all(windows, feature = "gui")))]
pub fn attach_windows_parent_console_if_cli() {}

#[cfg(all(windows, feature = "gui"))]
fn is_windows_gui_invocation_without_console() -> bool {
    unsafe extern "system" {
        fn GetConsoleWindow() -> *mut core::ffi::c_void;
    }
    // SAFETY: `GetConsoleWindow` takes no arguments and returns NULL when no console is attached.
    let has_console = !unsafe { GetConsoleWindow() }.is_null();
    if has_console {
        return false;
    }
    let mut args = std::env::args();
    let _ = args.next();
    match args.next() {
        None => true,
        Some(first) => first.eq_ignore_ascii_case("gui"),
    }
}

#[cfg(all(windows, feature = "gui"))]
fn write_windows_startup_error_log(kind: &str, details: &str) -> Option<PathBuf> {
    let dir = state_dir().ok()?;
    let _ = std::fs::create_dir_all(&dir);
    let log_path = dir.join("desktop-crash.log");
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
    {
        let _ = writeln!(
            file,
            "Quaker v{} ({kind}):\n{details}\n",
            env!("CARGO_PKG_VERSION")
        );
    }
    Some(log_path)
}

#[cfg(all(windows, feature = "gui"))]
fn show_windows_error_message_box(title: &str, body: &str) {
    const MB_OK: u32 = 0x0000_0000;
    const MB_ICONERROR: u32 = 0x0000_0010;
    const MB_SETFOREGROUND: u32 = 0x0001_0000;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn MessageBoxW(
            hwnd: *mut core::ffi::c_void,
            lp_text: *const u16,
            lp_caption: *const u16,
            u_type: u32,
        ) -> i32;
    }

    let title_w: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let body_w: Vec<u16> = body.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: Null-terminated UTF-16 slices outlive the modal `MessageBoxW` call.
    unsafe {
        let _ = MessageBoxW(
            core::ptr::null_mut(),
            body_w.as_ptr(),
            title_w.as_ptr(),
            MB_OK | MB_ICONERROR | MB_SETFOREGROUND,
        );
    }
}

#[cfg(all(windows, feature = "gui"))]
pub fn install_windows_gui_panic_hook() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        prev(info);
        let msg = info.to_string();
        let _ = write_windows_startup_error_log("PANIC", &msg);
        if is_windows_gui_invocation_without_console() {
            let body = format!("Quaker 桌面端遇到未预期错误：\n\n{msg}");
            show_windows_error_message_box("Quaker 启动异常", &body);
        }
    }));
}

#[cfg(not(all(windows, feature = "gui")))]
pub fn install_windows_gui_panic_hook() {}

pub fn report_fatal_startup_error(err: &anyhow::Error) {
    eprintln!("{err:#}");
    #[cfg(all(windows, feature = "gui"))]
    if is_windows_gui_invocation_without_console() {
        let details = format!("{err:#}");
        let _ = write_windows_startup_error_log("ERROR", &details);
        let body = format!("Quaker 启动失败：\n\n{details}");
        show_windows_error_message_box("Quaker 无法打开", &body);
    }
}
