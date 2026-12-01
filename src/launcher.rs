use crate::platform::UnixStream;
#[cfg(target_os = "macos")]
use std::env;
#[cfg(unix)]
use std::os::unix::{fs::OpenOptionsExt, process::CommandExt};
use std::{
    fs::OpenOptions,
    io::{self, ErrorKind},
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};

fn connect(path: &Path) -> io::Result<Option<UnixStream>> {
    #[cfg(windows)]
    if matches!(std::fs::symlink_metadata(path), Err(ref e) if e.kind() == ErrorKind::NotFound) {
        return Ok(None);
    }
    match UnixStream::connect(path) {
        Ok(stream) => Ok(Some(stream)),
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) => {
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

/// The desktop calls this before sending an IPC request. The same executable
/// has a headless entry point so activation works after relocating the bundle.
pub fn connect_or_start(socket: &Path) -> Result<UnixStream> {
    let dir = socket
        .parent()
        .filter(|p| p.is_absolute())
        .context("需要绝对 socket 路径")?;
    super::private_dir(dir)?;
    if let Some(stream) = connect(socket)? {
        return Ok(stream);
    }
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    options.mode(0o600);
    let activation = options
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("activation.lock"))?;
    activation.lock()?;
    if let Some(stream) = connect(socket)? {
        return Ok(stream);
    }

    let log_path = dir.join("daemon.log");
    let log = options.append(true).create(true).open(&log_path)?;
    let mut command = Command::new(crate::platform::executable_path()?);
    command
        .arg("--daemon")
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x08000000); // CREATE_NO_WINDOW
    #[cfg(target_os = "macos")]
    {
        // Finder launches apps without the shell's Cargo and Homebrew paths.
        let mut paths: Vec<_> =
            env::split_paths(&env::var_os("PATH").unwrap_or_default()).collect();
        for path in [
            crate::platform::home_dir()?.join(".cargo/bin"),
            "/opt/homebrew/bin".into(),
            "/usr/local/bin".into(),
        ] {
            if path.is_dir() && !paths.contains(&path) {
                paths.push(path);
            }
        }
        command.env("PATH", env::join_paths(paths)?);
    }
    // SAFETY: setsid is async-signal-safe; detaching the controlling terminal
    // lets the daemon survive both window closure and terminal hangup.
    #[cfg(unix)]
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command.spawn().context("启动 Quaker 后台")?;
    // Reap the child even if the GUI stays open across a daemon restart.
    thread::spawn(move || {
        let _ = child.wait();
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(stream) = connect(socket)? {
            return Ok(stream);
        }
        if Instant::now() >= deadline {
            bail!("等待 Quaker 后台超时，启动日志位于 {}", log_path.display());
        }
        thread::sleep(Duration::from_millis(40));
    }
}
