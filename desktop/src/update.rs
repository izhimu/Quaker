use std::{env, io::Read, time::Duration};
#[cfg(target_os = "linux")]
use std::{
    fs::{self, File, Permissions},
    io::{self, Seek, Write},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::Path,
    process::Command,
};

use anyhow::{Context, Result, bail, ensure};
#[cfg(target_os = "linux")]
use flate2::read::GzDecoder;
use reqwest::{StatusCode, blocking::Client, redirect::Policy};
use semver::Version;
use serde::Deserialize;
#[cfg(target_os = "linux")]
use sha2::{Digest, Sha256};
#[cfg(target_os = "linux")]
use tempfile::NamedTempFile;

pub const RELEASES_PAGE: &str = "https://github.com/izhimu/Quaker/releases";
const LATEST_RELEASE: &str = "https://api.github.com/repos/izhimu/Quaker/releases/latest";
const VERSION: &str = env!("CARGO_PKG_VERSION");
const MAX_METADATA: u64 = 1024 * 1024;
const MAX_DOWNLOAD: u64 = 128 * 1024 * 1024;
#[cfg(target_os = "linux")]
const MAX_EXECUTABLE: u64 = 256 * 1024 * 1024;

pub enum Check {
    NoRelease,
    Current,
    Unavailable(Version),
    Available(Release),
}

#[derive(Clone)]
pub struct Release {
    pub version: Version,
    #[cfg(target_os = "linux")]
    package: String,
    #[cfg(target_os = "linux")]
    size: u64,
    #[cfg(target_os = "linux")]
    sha256: String,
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

        let package = format!("quaker-{version}-{os}-{arch}");
        let filename = match (os, build) {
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
            ("linux", _) => format!("{package}.tar.gz"),
            ("windows", _) => format!("{package}.msi"),
            ("macos", _) => format!("{package}.dmg"),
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
            || (filename.ends_with(".tar.gz") && asset.size > MAX_DOWNLOAD)
            || digest.len() != 64
            || !digest.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Ok(Check::Unavailable(version));
        }
        Ok(Check::Available(Release {
            version,
            #[cfg(target_os = "linux")]
            package,
            #[cfg(target_os = "linux")]
            size: asset.size,
            #[cfg(target_os = "linux")]
            sha256: digest.to_ascii_lowercase(),
        }))
    }
}

fn client() -> Result<Client> {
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
    let response = client()?
        .get(LATEST_RELEASE)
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
        option_env!("QUAKER_RELEASE_BUILD"),
    )
}

pub fn manual_install_hint() -> Option<&'static str> {
    #[cfg(windows)]
    return Some("请在 GitHub Releases 下载新版 MSI、Setup.exe 或便携 ZIP，沿用当前安装方式升级。");
    #[cfg(target_os = "macos")]
    return Some("请在 GitHub Releases 下载对应架构的 DMG，退出 Quaker 后替换应用。");
    #[cfg(target_os = "linux")]
    match option_env!("QUAKER_RELEASE_BUILD") {
        Some("1") => None,
        Some("rpm") => Some("请下载新版 .rpm 并通过软件包管理器升级。"),
        Some("appimage") => Some("请下载新版 AppImage，退出 Quaker 后替换原文件并赋予执行权限。"),
        Some("deb") => Some("此版本由软件包管理器管理。请下载新版 .deb 并通过软件包管理器升级。"),
        _ => Some("当前是源码构建。可在 GitHub 下载便携包。"),
    }
}

#[cfg(not(target_os = "linux"))]
impl Release {
    pub fn install(&self) -> Result<()> {
        bail!("请通过 GitHub Releases 安装新版本")
    }
}

#[cfg(target_os = "linux")]
impl Release {
    fn download(&self) -> Result<File> {
        let url = format!(
            "{RELEASES_PAGE}/download/v{}/{}.tar.gz",
            self.version, self.package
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
        let mut file = tempfile::tempfile().context("无法创建发行包临时文件")?;
        self.verify_download(response, &mut file)?;
        file.rewind()?;
        Ok(file)
    }

    fn verify_download(&self, source: impl Read, file: &mut File) -> Result<()> {
        let mut source = source.take(self.size + 1);
        let mut digest = Sha256::new();
        let mut buffer = [0; 64 * 1024];
        loop {
            let count = source.read(&mut buffer).context("读取发行包失败")?;
            if count == 0 {
                break;
            }
            digest.update(&buffer[..count]);
            file.write_all(&buffer[..count])?;
        }
        ensure!(source.limit() == 1, "发行包大小与 GitHub 记录不一致");
        ensure!(
            format!("{:x}", digest.finalize()) == self.sha256,
            "发行包 SHA-256 校验失败"
        );
        Ok(())
    }

    fn extract_executable(&self, archive: impl Read, output: &mut File) -> Result<()> {
        let expected = format!("{}/quaker", self.package);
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

    pub fn install(&self) -> Result<()> {
        if let Some(hint) = manual_install_hint() {
            bail!("{hint}");
        }
        let installed = env::current_exe().context("无法定位当前 Quaker 文件")?;
        self.install_at(&installed, &fs::metadata("/proc/self/exe")?, || {
            self.download()
        })
    }

    fn install_at(
        &self,
        installed: &Path,
        running: &fs::Metadata,
        download: impl FnOnce() -> Result<File>,
    ) -> Result<()> {
        let dir = installed.parent().context("无法定位 Quaker 安装目录")?;
        let current = File::open(installed).context("无法打开当前安装，请重新打开 Quaker")?;
        current.try_lock().context("此安装正在更新，请稍后重试")?;
        let on_disk = fs::symlink_metadata(installed)?;
        ensure!(
            on_disk.is_file() && (on_disk.dev(), on_disk.ino()) == (running.dev(), running.ino()),
            "当前安装已被替换，请重新打开 Quaker"
        );

        let staging = tempfile::Builder::new()
            .prefix(".quaker-update-")
            .tempdir_in(dir)
            .context("无法写入 Quaker 安装目录，可从 GitHub 手动安装")?;
        let mut executable = NamedTempFile::new_in(staging.path())?;
        self.extract_executable(download()?, executable.as_file_mut())
            .context("无法读取发行包中的 Quaker 文件")?;
        executable
            .as_file()
            .set_permissions(Permissions::from_mode(on_disk.mode() & 0o777))?;
        executable.as_file().sync_all()?;
        let executable = executable.into_temp_path();
        let version = Command::new(executable.as_os_str())
            .arg("--version")
            .output()
            .context("无法运行新版本，请检查此系统的运行库")?;
        ensure!(
            version.status.success()
                && version.stdout == format!("Quaker {}\n", self.version).as_bytes(),
            "发行包中的 Quaker 无法运行或版本与标签不一致"
        );

        let backup = staging.path().join("previous");
        fs::hard_link(installed, &backup).context("无法备份当前 Quaker 文件")?;
        fs::rename(backup, dir.join("quaker.previous")).context("无法保存上一版 Quaker")?;
        executable
            .persist(installed)
            .context("无法替换 Quaker 文件")?;
        Ok(())
    }
}

#[cfg(all(test, target_os = "linux"))]
#[path = "../tests/update/mod.rs"]
mod tests;
