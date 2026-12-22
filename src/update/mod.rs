#[cfg(any(windows, test))]
use std::io::Seek;
use std::{
    env,
    fs::File,
    io::{self, Read, Write},
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use flate2::read::GzDecoder;
use reqwest::{StatusCode, blocking::Client, redirect::Policy};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};

pub const RELEASES_PAGE: &str = "https://github.com/izhimu/Quaker/releases";
const LATEST_RELEASE: &str = "https://api.github.com/repos/izhimu/Quaker/releases/latest";
pub(super) const VERSION: &str = env!("CARGO_PKG_VERSION");
const MAX_METADATA: u64 = 1024 * 1024;
const MAX_DOWNLOAD: u64 = 128 * 1024 * 1024;
pub(super) const MAX_EXECUTABLE: u64 = 256 * 1024 * 1024;

pub(super) enum DetectError {
    SourceBuild,
    Invalid(anyhow::Error),
}

impl From<anyhow::Error> for DetectError {
    fn from(value: anyhow::Error) -> Self {
        Self::Invalid(value)
    }
}

impl From<io::Error> for DetectError {
    fn from(value: io::Error) -> Self {
        Self::Invalid(value.into())
    }
}

pub enum Check {
    NoRelease,
    Current,
    Unavailable(Version),
    Available(Release),
}

#[derive(Clone, Debug)]
pub struct Release {
    pub version: Version,
    pub(super) filename: String,
    pub(super) size: u64,
    pub(super) sha256: String,
}

#[derive(Deserialize)]
struct GitHubRelease {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<GitHubAsset>,
}

#[derive(Deserialize)]
struct GitHubAsset {
    name: String,
    state: String,
    size: u64,
    digest: Option<String>,
}

impl GitHubRelease {
    fn select(self, current: &Version, os: &str, arch: &str, build: Option<&str>) -> Result<Check> {
        if self.draft || self.prerelease {
            return Ok(Check::NoRelease);
        }
        let version = self
            .tag_name
            .strip_prefix('v')
            .and_then(|tag| Version::parse(tag).ok())
            .filter(|version| version.pre.is_empty() && version.build.is_empty())
            .context("GitHub 正式发行版标签须使用 v主版本.次版本.修订号")?;
        if version.cmp_precedence(current).is_le() {
            return Ok(Check::Current);
        }

        if !matches!(arch, "x86_64" | "aarch64") {
            return Ok(Check::Unavailable(version));
        }
        let package = format!("quaker-{version}-{os}-{arch}");
        let filename = match (os, build) {
            ("linux", Some("headless")) => format!("{package}-headless.tar.gz"),
            ("linux", Some("deb")) => {
                let deb_arch = match arch {
                    "x86_64" => "amd64",
                    "aarch64" => "arm64",
                    _ => return Ok(Check::Unavailable(version)),
                };
                format!("quaker_{version}_{deb_arch}.deb")
            }
            ("linux", Some("rpm")) => format!("{package}.rpm"),
            ("linux", Some("appimage")) => format!("{package}.AppImage"),
            ("linux", Some("1")) => format!("{package}.tar.gz"),
            ("macos", Some("headless")) => format!("{package}-headless.tar.gz"),
            ("macos", _) => format!("{package}.dmg"),
            ("windows", Some("headless")) if arch == "x86_64" => {
                format!("{package}-headless.zip")
            }
            ("windows", Some("msi")) if arch == "x86_64" => format!("{package}.msi"),
            ("windows", _) if arch == "x86_64" => format!("{package}-portable.zip"),
            _ => return Ok(Check::Unavailable(version)),
        };
        let Some(asset) = self.assets.into_iter().find(|asset| asset.name == filename) else {
            return Ok(Check::Unavailable(version));
        };
        let Some(digest) = asset
            .digest
            .as_deref()
            .and_then(|digest| digest.strip_prefix("sha256:"))
        else {
            return Ok(Check::Unavailable(version));
        };
        if asset.state != "uploaded"
            || asset.size == 0
            || asset.size > MAX_DOWNLOAD
            || digest.len() != 64
            || !digest.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Ok(Check::Unavailable(version));
        }
        Ok(Check::Available(Release {
            version,
            filename,
            size: asset.size,
            sha256: digest.to_ascii_lowercase(),
        }))
    }
}

pub(super) fn client() -> Result<Client> {
    Ok(Client::builder()
        .user_agent(concat!("Quaker/", env!("CARGO_PKG_VERSION")))
        .https_only(true)
        .connect_timeout(Duration::from_secs(10))
        .redirect(Policy::custom(|attempt| {
            if attempt.previous().len() < 5
                && attempt.url().scheme() == "https"
                && attempt.url().port().is_none()
                && matches!(
                    attempt.url().host_str(),
                    Some(
                        "api.github.com"
                            | "github.com"
                            | "release-assets.githubusercontent.com"
                            | "objects.githubusercontent.com"
                    )
                )
            {
                attempt.follow()
            } else {
                attempt.error("GitHub 发行请求重定向无效")
            }
        }))
        .build()?)
}

pub fn check() -> Result<Check> {
    check_for_build(option_env!("QUAKER_RELEASE_BUILD"))
}

pub(super) fn check_for_build(target_build: Option<&str>) -> Result<Check> {
    check_at(&client()?, LATEST_RELEASE, target_build)
}

fn check_at(client: &Client, endpoint: &str, target_build: Option<&str>) -> Result<Check> {
    let response = client
        .get(endpoint)
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2026-03-10")
        .timeout(Duration::from_secs(20))
        .send()
        .context("无法连接 GitHub Releases")?;
    match response.status() {
        StatusCode::NOT_FOUND => return Ok(Check::NoRelease),
        StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS => {
            bail!("GitHub 暂时限制了更新查询，请稍后重试")
        }
        StatusCode::OK => {}
        status => bail!("GitHub 更新查询返回 HTTP {status}"),
    }
    let mut body = Vec::new();
    response
        .take(MAX_METADATA + 1)
        .read_to_end(&mut body)
        .context("读取 GitHub 发行信息失败")?;
    ensure!(body.len() as u64 <= MAX_METADATA, "GitHub 发行信息过大");
    let release: GitHubRelease =
        serde_json::from_slice(&body).context("GitHub 发行信息无法解析")?;
    release.select(
        &Version::parse(VERSION)?,
        env::consts::OS,
        env::consts::ARCH,
        target_build,
    )
}

pub(super) fn run_command_output(command: &mut Command) -> Result<String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let result = command
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("无法运行 {}", command.get_program().to_string_lossy()))?;
    ensure!(
        result.status.success(),
        "{} {}：{}",
        command.get_program().to_string_lossy(),
        result.status,
        String::from_utf8_lossy(&result.stderr)
            .trim()
            .chars()
            .take(1024)
            .collect::<String>()
    );
    Ok(String::from_utf8(result.stdout)?.trim_end().to_owned())
}

pub(super) fn verify_version(path: &Path, version: &str) -> Result<()> {
    ensure!(
        run_command_output(Command::new(path).arg("--version"))? == format!("Quaker {version}"),
        "Quaker 无法运行或版本与发行标签不一致"
    );
    Ok(())
}

pub(super) fn download_and_verify_release(
    release: &Release,
    updater: &Updater,
    payload: &Path,
) -> Result<()> {
    let mut file = File::create_new(payload)?;
    let url = format!(
        "{RELEASES_PAGE}/download/v{}/{}",
        release.version, release.filename
    );
    let response = client()?
        .get(url)
        .timeout(Duration::from_secs(180))
        .send()
        .map_err(reqwest::Error::without_url)
        .context("无法下载 GitHub 发行包")?;
    ensure!(
        response.status() == StatusCode::OK,
        "GitHub 下载返回 HTTP {}",
        response.status()
    );
    release.verify_download(response, &mut file, |phase, bytes| {
        updater.progress(phase, bytes)
    })?;
    file.sync_all()?;
    Ok(())
}

impl Release {
    pub(super) fn verify_download(
        &self,
        source: impl Read,
        file: &mut File,
        mut progress: impl FnMut(UpdatePhase, u64) -> Result<()>,
    ) -> Result<()> {
        let mut source = source.take(self.size + 1);
        let mut digest = Sha256::new();
        let mut bytes = 0;
        let mut buffer = [0; 64 * 1024];
        loop {
            let count = source.read(&mut buffer).context("读取发行包失败")?;
            if count == 0 {
                break;
            }
            bytes += count as u64;
            ensure!(bytes <= self.size, "发行包超过 GitHub 记录的大小");
            progress(UpdatePhase::Downloading, bytes)?;
            digest.update(&buffer[..count]);
            file.write_all(&buffer[..count])?;
        }
        progress(UpdatePhase::Verifying, bytes)?;
        ensure!(bytes == self.size, "发行包大小与 GitHub 记录不一致");
        ensure!(
            format!("{:x}", digest.finalize()) == self.sha256,
            "发行包 SHA-256 校验失败"
        );
        Ok(())
    }

    #[cfg(unix)]
    pub(super) fn extract_executable(&self, archive: impl Read, output: &mut File) -> Result<()> {
        let package = self
            .filename
            .strip_suffix(".tar.gz")
            .context("不是便携发行包")?;
        let expected = format!("{package}/quaker");
        let mut archive =
            tar::Archive::new(GzDecoder::new(archive).take(MAX_EXECUTABLE + 1024 * 1024));
        let mut found = false;
        // Read only the named regular file. Never use archive paths or permissions on disk.
        for entry in archive.entries()?.raw(true) {
            let mut entry = entry?;
            if entry.path_bytes().as_ref() != expected.as_bytes() {
                continue;
            }
            ensure!(
                !found && entry.header().entry_type().is_file(),
                "发行包中的 Quaker 文件无效"
            );
            let size = entry.size();
            ensure!(
                (1..=MAX_EXECUTABLE).contains(&size),
                "发行包中的 Quaker 文件大小无效"
            );
            ensure!(
                io::copy(&mut entry, output)? == size,
                "发行包中的 Quaker 文件不完整"
            );
            found = true;
        }
        ensure!(found, "发行包缺少 Quaker 可执行文件");
        Ok(())
    }

    #[cfg(any(windows, test))]
    pub(super) fn extract_zip_executable<R: Read + Seek>(
        &self,
        archive: R,
        binary_name: &str,
        output: &mut File,
    ) -> Result<()> {
        let package_stem = self
            .filename
            .strip_suffix(".zip")
            .context("不是有效的 ZIP 发行包")?;
        let nested_expected = format!("{package_stem}/{binary_name}");
        let mut zip = zip::ZipArchive::new(archive).context("无法解析 ZIP 发行包")?;
        let mut matched_idx = None;
        for idx in 0..zip.len() {
            let entry = zip.by_index(idx).context("读取 ZIP 条目失败")?;
            let normalized = entry.name().replace('\\', "/");
            if normalized.eq_ignore_ascii_case(binary_name)
                || normalized.eq_ignore_ascii_case(&nested_expected)
            {
                ensure!(
                    matched_idx.is_none(),
                    "ZIP 发行包中存在重复的 {binary_name}"
                );
                ensure!(!entry.is_dir(), "ZIP 发行包中的 {binary_name} 不是普通文件");
                ensure!(
                    (1..=MAX_EXECUTABLE).contains(&entry.size()),
                    "ZIP 发行包中的 {binary_name} 文件大小无效"
                );
                matched_idx = Some((idx, entry.size()));
            }
        }
        let (idx, expected_size) =
            matched_idx.with_context(|| format!("ZIP 发行包缺少 {binary_name}"))?;
        let entry = zip.by_index(idx)?;
        let mut limited = entry.take(expected_size + 1);
        let written = io::copy(&mut limited, output).context("解压 ZIP 可执行文件失败")?;
        ensure!(
            written == expected_size,
            "ZIP 发行包中的 {binary_name} 解压大小不匹配"
        );
        Ok(())
    }
}

#[cfg(target_os = "macos")]
pub(super) fn unix_dir_is_writable(dir: &Path) -> bool {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let Ok(c_path) = CString::new(dir.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `c_path` is a valid NUL-terminated path string.
    unsafe { libc::access(c_path.as_ptr(), libc::W_OK | libc::X_OK) == 0 }
}

#[cfg(unix)]
pub(super) fn unix_restart_handoff(path: &Path, version: &str) -> Result<()> {
    use std::os::{fd::OwnedFd, unix::net::UnixStream};
    use std::sync::Mutex;

    // Keep the writer alive through GPUI view teardown and until actual process exit.
    static HANDOFF: Mutex<Option<UnixStream>> = Mutex::new(None);
    let mut handoff = HANDOFF.lock().unwrap();
    ensure!(handoff.is_none(), "已安排重启");
    verify_version(path, version)?;
    let (mut parent, child) = UnixStream::pair()?;
    parent.set_read_timeout(Some(Duration::from_secs(20)))?;
    let mut process = Command::new(path)
        .arg("--after-update")
        .stdin(Stdio::from(OwnedFd::from(child)))
        .spawn()
        .context("无法启动新版桌面")?;
    let mut ready = [0; 1];
    let handshake = parent
        .read_exact(&mut ready)
        .context("新版桌面未确认启动")
        .and_then(|()| {
            ensure!(ready == [1], "新版桌面重启握手失败");
            Ok(())
        });
    if let Err(error) = handshake {
        drop(parent);
        let _ = process.kill();
        let _ = process.wait();
        return Err(error);
    }
    parent.write_all(&[1])?;
    *handoff = Some(parent);
    Ok(())
}

/// A new executable starts successfully before the old GUI is asked to quit.
/// An EOF before the commit byte means the scheduling attempt was abandoned.
#[cfg(unix)]
pub fn wait_for_old_desktop() -> Result<()> {
    use std::os::{fd::AsFd, unix::net::UnixStream};

    let mut parent = UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?);
    parent.write_all(&[1])?;
    let mut commit = [0; 1];
    parent.read_exact(&mut commit)?;
    ensure!(commit == [1], "重启未确认");
    ensure!(parent.read(&mut commit)? == 0, "重启握手无效");
    Ok(())
}

/// On Windows, waits for the old Quaker desktop PID to release its single-instance lock and tray icon.
#[cfg(windows)]
pub fn wait_for_old_process_pid(old_pid: u32) {
    if old_pid == 0 || old_pid == std::process::id() {
        return;
    }
    const SYNCHRONIZE: u32 = 0x0010_0000;
    unsafe extern "system" {
        fn OpenProcess(
            dw_desired_access: u32,
            b_inherit_handle: i32,
            dw_process_id: u32,
        ) -> *mut core::ffi::c_void;
        fn WaitForSingleObject(h_handle: *mut core::ffi::c_void, dw_milliseconds: u32) -> u32;
        fn CloseHandle(h_object: *mut core::ffi::c_void) -> i32;
    }
    // SAFETY: `OpenProcess(SYNCHRONIZE)` returns NULL if already exited; handle is waited with a 20s bound and closed.
    unsafe {
        let handle = OpenProcess(SYNCHRONIZE, 0, old_pid);
        if !handle.is_null() {
            let _ = WaitForSingleObject(handle, 20_000);
            let _ = CloseHandle(handle);
        }
    }
    std::thread::sleep(Duration::from_millis(120));
}

mod controller;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

pub use controller::{UpdatePhase, UpdateSnapshot, Updater};

#[cfg(test)]
mod tests;

pub fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.2} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}
