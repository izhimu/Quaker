use super::{EnvSource, HostCheck};
use regex::Regex;
use std::{
    env, fs,
    io::{Read, Seek},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::LazyLock,
    thread,
    time::{Duration, Instant},
};

const PROBE_TIMEOUT: Duration = Duration::from_secs(3);

/// Check whether `path` is a regular file with executable permissions (on Unix).
pub fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Platform-aware candidate filenames for an executable tool (e.g. `.exe`/`.cmd` on Windows).
pub fn executable_candidates(name: &str) -> Vec<String> {
    #[cfg(windows)]
    {
        vec![
            format!("{name}.exe"),
            format!("{name}.cmd"),
            format!("{name}.bat"),
            name.to_owned(),
        ]
    }
    #[cfg(not(windows))]
    {
        vec![name.to_owned()]
    }
}

/// Find the first executable matching any name inside `dir`.
pub fn find_in_dir(dir: &Path, names: &[&str]) -> Option<PathBuf> {
    for name in names {
        for candidate in executable_candidates(name) {
            let full = dir.join(candidate);
            if is_executable_file(&full) {
                return Some(full);
            }
        }
    }
    None
}

/// Collect candidate search directories from `PATH` and common user-space toolchain managers.
pub fn search_directories(scan_user_managers: bool) -> Vec<(PathBuf, EnvSource)> {
    let mut dirs = Vec::new();
    let mut push = |path: PathBuf, source: EnvSource| {
        if path.is_dir() && !dirs.iter().any(|(existing, _)| existing == &path) {
            dirs.push((path, source));
        }
    };

    if let Some(path_var) = env::var_os("PATH") {
        for dir in env::split_paths(&path_var).filter(|p| p.is_absolute()) {
            push(dir, EnvSource::SystemPath);
        }
    }

    if !scan_user_managers {
        return dirs;
    }

    if let Ok(home) = crate::platform::home_dir() {
        for rel in [
            ".cargo/bin",
            ".bun/bin",
            ".sdkman/candidates/java/current/bin",
            ".sdkman/candidates/maven/current/bin",
            ".sdkman/candidates/mvnd/current/bin",
            ".sdkman/candidates/gradle/current/bin",
            ".local/share/fnm/aliases/default/bin",
            ".fnm/aliases/default/bin",
            ".volta/bin",
            ".local/share/pnpm",
            ".local/share/mise/shims",
            ".asdf/shims",
        ] {
            push(home.join(rel), EnvSource::UserManager);
        }

        // Scan NVM node versions descending so newer releases take precedence.
        let nvm_dir = home.join(".nvm/versions/node");
        if let Ok(entries) = fs::read_dir(&nvm_dir) {
            let mut versions: Vec<_> = entries
                .filter_map(Result::ok)
                .map(|entry| entry.path().join("bin"))
                .filter(|path| path.is_dir())
                .collect();
            versions.sort();
            versions.reverse();
            for bin in versions {
                push(bin, EnvSource::UserManager);
            }
        }
    }

    #[cfg(target_os = "macos")]
    {
        for dir in ["/opt/homebrew/bin", "/usr/local/bin"] {
            push(PathBuf::from(dir), EnvSource::UserManager);
        }
        if let Ok(entries) = fs::read_dir("/Library/Java/JavaVirtualMachines") {
            for entry in entries.filter_map(Result::ok) {
                push(entry.path().join("Contents/Home/bin"), EnvSource::UserManager);
            }
        }
    }

    #[cfg(target_os = "linux")]
    {
        push(PathBuf::from("/usr/local/bin"), EnvSource::UserManager);
        if let Ok(entries) = fs::read_dir("/usr/lib/jvm") {
            let mut jvms: Vec<_> = entries
                .filter_map(Result::ok)
                .map(|entry| entry.path().join("bin"))
                .filter(|path| path.is_dir())
                .collect();
            jvms.sort();
            for bin in jvms {
                push(bin, EnvSource::UserManager);
            }
        }
    }

    #[cfg(windows)]
    {
        if let Some(local) = env::var_os("LOCALAPPDATA").map(PathBuf::from) {
            push(local.join("pnpm"), EnvSource::UserManager);
        }
        if let Some(pf) = env::var_os("ProgramFiles").map(PathBuf::from) {
            push(pf.join("nodejs"), EnvSource::SystemPath);
            for vendor in ["Eclipse Adoptium", "Java", "Microsoft"] {
                if let Ok(entries) = fs::read_dir(pf.join(vendor)) {
                    for entry in entries.filter_map(Result::ok) {
                        push(entry.path().join("bin"), EnvSource::UserManager);
                    }
                }
            }
        }
    }

    dirs
}

/// Run a short-lived version probe with bounded timeout so a hung tool never stalls IPC.
pub fn run_probe_command(
    program: &Path,
    args: &[&str],
    extra_env: &[(&str, &Path)],
) -> Option<(bool, String)> {
    run_probe_command_with_timeout(program, args, extra_env, PROBE_TIMEOUT)
}

fn run_probe_command_with_timeout(
    program: &Path,
    args: &[&str],
    extra_env: &[(&str, &Path)],
    timeout: Duration,
) -> Option<(bool, String)> {
    // Some tools wait for their output to drain before exiting. A temporary
    // file lets the deadline apply even when the output exceeds a pipe buffer.
    let mut capture = tempfile::tempfile().ok()?;
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(capture.try_clone().ok()?)
        .stderr(capture.try_clone().ok()?);
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let mut child = cmd.spawn().ok()?;
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(5)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    capture.rewind().ok()?;
    let mut output = Vec::new();
    capture.take(64 * 1024).read_to_end(&mut output).ok()?;
    Some((status.success(), String::from_utf8_lossy(&output).into_owned()))
}

static VERSION_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?:^|[\s"v=:(])(\d+\.\d+(?:\.\d+)?(?:[-+_.\w]*)?)"#).unwrap());

/// Extract the first version-like token from CLI version output.
pub fn extract_version(output: &str) -> Option<String> {
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(caps) = VERSION_RE.captures(trimmed) {
            return Some(caps[1].to_owned());
        }
    }
    None
}

/// Derive JDK major feature version (e.g. `1.8.0_412` -> `8`, `21.0.5+11` -> `21`).
pub fn parse_java_major(version: &str) -> Option<u32> {
    let mut parts = version.split(['.', '_', '+', '-']);
    let first: u32 = parts.next()?.parse().ok()?;
    if first == 1 {
        parts.next()?.parse().ok()
    } else {
        Some(first)
    }
}

/// Check host OS process management prerequisites (read-only).
pub fn check_host_capabilities() -> Vec<HostCheck> {
    #[cfg(target_os = "linux")]
    {
        let systemd_ok = run_probe_command(Path::new("systemctl"), &["--user", "is-system-running"], &[])
            .is_some_and(|(_, text)| !text.trim().is_empty())
            || run_probe_command(Path::new("systemctl"), &["--user", "show-environment"], &[])
                .is_some_and(|(ok, _)| ok);
        let expand_ok = run_probe_command(Path::new("systemd-run"), &["--help"], &[])
            .is_some_and(|(ok, text)| ok && text.contains("--expand-environment"));
        let dbus_ok = env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some()
            || env::var_os("XDG_RUNTIME_DIR")
                .map(PathBuf::from)
                .is_some_and(|dir| dir.join("bus").exists());

        vec![
            HostCheck {
                id: "systemd_user".into(),
                name: "systemd 用户服务".into(),
                ok: systemd_ok && expand_ok,
                detail: if systemd_ok && expand_ok {
                    "正常 · 支持 --expand-environment=no".into()
                } else if !systemd_ok {
                    "无法连接 systemd --user 会话管理器".into()
                } else {
                    "systemd-run 版本过旧，缺少 --expand-environment=no 支持".into()
                },
                hint: (!systemd_ok || !expand_ok)
                    .then(|| "请确认在完整桌面/用户 systemd 会话中运行，并升级 systemd 至 248+".into()),
            },
            HostCheck {
                id: "user_dbus".into(),
                name: "用户 D-Bus 会话".into(),
                ok: dbus_ok,
                detail: if dbus_ok {
                    "正常".into()
                } else {
                    "未检测到 XDG_RUNTIME_DIR/bus 或 DBUS_SESSION_BUS_ADDRESS".into()
                },
                hint: (!dbus_ok).then(|| "请确认当前用户存在活跃的 D-Bus 用户会话".into()),
            },
        ]
    }
    #[cfg(target_os = "macos")]
    {
        let launchctl_ok = Path::new("/bin/launchctl").is_file();
        vec![HostCheck {
            id: "launchctl".into(),
            name: "macOS launchd 用户域".into(),
            ok: launchctl_ok,
            detail: if launchctl_ok {
                "正常 · /bin/launchctl 可用".into()
            } else {
                "缺少 /bin/launchctl".into()
            },
            hint: None,
        }]
    }
    #[cfg(windows)]
    {
        let af_unix_ok = crate::platform::socket_path()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .is_some_and(|dir| {
                let _ = fs::create_dir_all(&dir);
                let probe = dir.join(".af-unix-probe.sock");
                let _ = fs::remove_file(&probe);
                let ok = crate::platform::UnixListener::bind(&probe).is_ok();
                let _ = fs::remove_file(&probe);
                ok
            });
        vec![HostCheck {
            id: "af_unix".into(),
            name: "Windows AF_UNIX Socket 支持".into(),
            ok: af_unix_ok,
            detail: if af_unix_ok {
                "正常".into()
            } else {
                "当前环境不支持 AF_UNIX 本地套接字".into()
            },
            hint: (!af_unix_ok).then(|| "需要 Windows 10 1803 或更高版本".into()),
        }]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_can_finish_after_writing_more_than_a_pipe_buffer() {
        #[cfg(unix)]
        let (program, args) = ("head", vec!["-c", "1048576", "/dev/zero"]);
        #[cfg(windows)]
        let (program, args) = (
            "powershell.exe",
            vec!["-NoProfile", "-Command", "[Console]::Write('x' * 1048576)"],
        );
        let (success, output) =
            run_probe_command_with_timeout(Path::new(program), &args, &[], Duration::from_secs(15))
                .unwrap();
        assert!(success);
        assert_eq!(output.len(), 64 * 1024);
    }

    #[test]
    fn parses_versions_and_java_majors() {
        assert_eq!(
            extract_version(r#"openjdk version "21.0.5" 2024-10-15"#).as_deref(),
            Some("21.0.5")
        );
        assert_eq!(
            extract_version("Apache Maven 3.9.9 (8e8579a2)").as_deref(),
            Some("3.9.9")
        );
        assert_eq!(extract_version("v22.14.0").as_deref(), Some("22.14.0"));
        assert_eq!(extract_version("cargo 1.89.0 (c24e10642 2025-06-23)").as_deref(), Some("1.89.0"));

        assert_eq!(parse_java_major("1.8.0_412"), Some(8));
        assert_eq!(parse_java_major("21.0.5+11"), Some(21));
        assert_eq!(parse_java_major("17.0.13"), Some(17));
    }
}
