//! Cross-platform OS directories, atomic private filesystem helpers, single-instance locks,
//! Linux XDG desktop integration, and Win32 hybrid GUI/CLI console handling.

#[cfg(target_os = "linux")]
pub mod desktop_entry;
pub mod fs;
pub mod instance;
pub mod paths;
pub mod windows_entry;

#[cfg(unix)]
pub use std::os::unix::net::{UnixListener, UnixStream};
#[cfg(windows)]
pub use uds_windows::{UnixListener, UnixStream};

pub(crate) use fs::canonicalize;
pub use fs::{clean_canonicalize, private_dir, write_private_file};
pub use paths::{
    config_dir, data_dir, executable_path, home_dir, socket_path, state_dir, toolchains_dir,
    user_home_dir,
};

/// Suppresses console window creation (`CREATE_NO_WINDOW`) on Windows when spawning
/// short-lived toolchain probes or build subprocesses from a GUI or detached daemon process.
pub fn configure_background_command(cmd: &mut std::process::Command) -> &mut std::process::Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}
