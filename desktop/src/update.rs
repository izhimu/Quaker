#[cfg(target_os = "linux")]
use std::io::Write;
use std::{env, io::Read, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use reqwest::{StatusCode, blocking::Client, redirect::Policy};
use semver::Version;
use serde::Deserialize;
#[cfg(target_os = "linux")]
use sha2::{Digest, Sha256};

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
    filename: String,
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

        if !matches!(arch, "x86_64" | "aarch64") {
            return Ok(Check::Unavailable(version));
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
            ("linux", Some("1")) => format!("{package}.tar.gz"),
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
            || asset.size > MAX_DOWNLOAD
            || digest.len() != 64
            || !digest.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Ok(Check::Unavailable(version));
        }
        Ok(Check::Available(Release {
            version,
            #[cfg(target_os = "linux")]
            filename,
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
    check_at(&client()?, LATEST_RELEASE)
}

fn check_at(client: &Client, endpoint: &str) -> Result<Check> {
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
        option_env!("QUAKER_RELEASE_BUILD"),
    )
}

mod controller;
#[cfg(target_os = "linux")]
mod linux;
pub use controller::{UpdatePhase, UpdateSnapshot, Updater};
#[cfg(target_os = "linux")]
pub use linux::wait_for_old_desktop;

pub fn manual_install_hint() -> Option<&'static str> {
    #[cfg(windows)]
    return Some("请在 GitHub Releases 下载与当前安装方式对应的 MSI、Setup.exe 或便携 ZIP。");
    #[cfg(target_os = "macos")]
    return Some("请下载对应架构的 DMG，退出 Quaker 后替换应用。");
    #[cfg(target_os = "linux")]
    static SUPPORTED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    #[cfg(target_os = "linux")]
    if *SUPPORTED.get_or_init(|| linux::Installation::detect().is_ok()) {
        None
    } else {
        Some("无法确认当前安装或所需安装工具，请通过 GitHub Releases 手动升级。")
    }
}

// Keep the existing settings entry point until the controller is bound by the UI.
impl Release {
    pub fn install(&self) -> Result<()> {
        Updater::default().install_release(self.clone())
    }
}

#[cfg(all(test, target_os = "linux"))]
#[path = "../tests/update/mod.rs"]
mod tests;
