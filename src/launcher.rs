use std::{
    env,
    fs::OpenOptions,
    io::{self, ErrorKind},
    os::unix::{fs::OpenOptionsExt, net::UnixStream, process::CommandExt},
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};

fn connect(path: &Path) -> io::Result<Option<UnixStream>> {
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
    if let Some(stream) = connect(socket)? {
        return Ok(stream);
    }
    let dir = socket
        .parent()
        .filter(|p| p.is_absolute())
        .context("需要绝对 socket 路径")?;
    super::private_dir(dir)?;
    let activation = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(dir.join("activation.lock"))?;
    activation.lock()?;
    if let Some(stream) = connect(socket)? {
        return Ok(stream);
    }

    let log_path = dir.join("daemon.log");
    let log = OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(&log_path)?;
    let mut command = Command::new(env::current_exe()?);
    command
        .arg("--daemon")
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log);
    // SAFETY: setsid is async-signal-safe; detaching the controlling terminal
    // lets the daemon survive both window closure and terminal hangup.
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
