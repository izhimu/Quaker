//! Shared per-user locations for the daemon, CLI and desktop.
use anyhow::{Context, Result, ensure};
use std::{env, path::PathBuf};

#[cfg(unix)]
pub(crate) use std::os::unix::net::{UnixListener, UnixStream};
#[cfg(windows)]
pub(crate) use uds_windows::{UnixListener, UnixStream};

/// Path users and subprocesses can still launch after an AppImage is unmounted.
pub fn executable_path() -> std::io::Result<PathBuf> {
    let executable = env::current_exe()?;
    #[cfg(target_os = "linux")]
    if option_env!("QUAKER_RELEASE_BUILD") == Some("appimage")
        && let (Some(dir), Some(image)) = (variable("APPDIR"), variable("APPIMAGE"))
        && dir.join("usr/bin/quaker") == executable
        && image.is_absolute()
    {
        return Ok(image);
    }
    Ok(executable)
}

pub fn home_dir() -> Result<PathBuf> {
    env::home_dir()
        .filter(|p| p.is_absolute())
        .context("缺少用户主目录")
}

fn location(base: Option<PathBuf>, name: &str) -> Result<PathBuf> {
    let base = base.with_context(|| format!("缺少{name}目录"))?;
    ensure!(base.is_absolute(), "{name}目录必须为绝对路径");
    Ok(base.join("quaker"))
}

#[cfg(not(target_os = "macos"))]
fn variable(key: &str) -> Option<PathBuf> {
    env::var_os(key)
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
}

pub fn socket_path() -> Result<PathBuf> {
    #[cfg(target_os = "linux")]
    let base = variable("XDG_RUNTIME_DIR");
    #[cfg(target_os = "macos")]
    let base = Some(env::temp_dir());
    #[cfg(windows)]
    let base = variable("LOCALAPPDATA");
    Ok(location(base, "IPC")?.join("control.sock"))
}

pub fn state_dir() -> Result<PathBuf> {
    #[cfg(target_os = "linux")]
    let base =
        variable("XDG_STATE_HOME").or_else(|| home_dir().ok().map(|p| p.join(".local/state")));
    #[cfg(target_os = "macos")]
    let base = Some(home_dir()?.join("Library/Application Support"));
    #[cfg(windows)]
    let base = variable("LOCALAPPDATA");
    location(base, "状态")
}

pub fn config_dir() -> Result<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        location(
            variable("XDG_CONFIG_HOME").or_else(|| home_dir().ok().map(|p| p.join(".config"))),
            "配置",
        )
    }
    #[cfg(not(target_os = "linux"))]
    {
        state_dir()
    }
}

pub fn data_dir() -> Result<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        location(
            variable("XDG_DATA_HOME").or_else(|| home_dir().ok().map(|p| p.join(".local/share"))),
            "数据",
        )
    }
    #[cfg(not(target_os = "linux"))]
    {
        state_dir()
    }
}

pub fn toolchains_dir() -> Result<PathBuf> {
    Ok(data_dir()?.join("toolchains"))
}

#[cfg(windows)]
pub(crate) use dunce::canonicalize;
#[cfg(not(windows))]
pub(crate) use std::fs::canonicalize;
