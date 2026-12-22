use super::{
    EnvResolver, InstallPhase, MirrorPreset, config::ManagedToolchain, probe::executable_candidates,
};
use anyhow::{Context, Result, bail, ensure};
use command_group::CommandGroup;
use flate2::read::GzDecoder;
use reqwest::{Url, blocking::Client, redirect::Policy};
use serde::Deserialize;
use sha2::{Digest, Sha256, Sha512};
use std::{
    env,
    fs::{self, File},
    io::{BufWriter, Read, Write},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tar::Archive;
use zip::ZipArchive;

const MAX_METADATA_BYTES: u64 = 8 * 1024 * 1024;
const MAX_ARCHIVE_BYTES: u64 = 512 * 1024 * 1024;
const DOWNLOAD_CHUNK_SIZE: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ArchiveFormat {
    TarGz,
    Zip,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChecksumKind {
    Sha256,
    Sha512,
}

/// Resolved downloadable archive with mandatory cryptographic digest.
#[derive(Clone, Debug)]
pub struct ResolvedArchive {
    pub version: String,
    pub url: String,
    pub checksum_url_or_hex: ChecksumSource,
    pub checksum_kind: ChecksumKind,
    pub format: ArchiveFormat,
    pub total_bytes: Option<u64>,
    pub strip_top_dir: bool,
    pub macos_jdk_home: bool,
    pub executable_rel: String,
}

#[derive(Clone, Debug)]
pub enum ChecksumSource {
    Hex(String),
    Url {
        url: String,
        filename: Option<String>,
    },
}

/// Metadata + archive resolver function for a downloadable toolchain.
pub struct ArchiveSpec {
    pub resolve: fn(
        version: Option<&str>,
        mirror: MirrorPreset,
        custom_mirror_url: Option<&str>,
        client: &Client,
    ) -> Result<ResolvedArchive>,
}

/// Strategy for tools installed via Node/npm into a Quaker-managed prefix.
pub struct PackageManagerSpec {
    pub package_name: &'static str,
    pub bin_name: &'static str,
    pub default_version: &'static str,
}

/// Strategy for tools installed via a verified bootstrap executable (e.g. `rustup-init`).
pub struct BootstrapSpec {
    pub tool_name: &'static str,
}

/// Reusable installation strategy implemented by each `EnvironmentProvider`.
pub enum InstallStrategy {
    Archive(ArchiveSpec),
    PackageManager(PackageManagerSpec),
    Bootstrap(BootstrapSpec),
}

pub struct InstallContext<'a> {
    pub env_id: &'a str,
    pub version: Option<&'a str>,
    pub mirror: MirrorPreset,
    pub custom_mirror_url: Option<&'a str>,
    pub cancel: &'a Arc<AtomicBool>,
    pub begin_commit: &'a dyn Fn() -> Result<()>,
    pub resolver: &'a EnvResolver,
    pub on_progress: &'a mut dyn FnMut(InstallPhase, Option<u64>, Option<u64>, String),
}

fn is_allowed_redirect_host(host: &str, custom_host: Option<&str>) -> bool {
    matches!(
        host,
        "api.adoptium.net"
            | "github.com"
            | "objects.githubusercontent.com"
            | "release-assets.githubusercontent.com"
            | "dlcdn.apache.org"
            | "archive.apache.org"
            | "downloads.apache.org"
            | "services.gradle.org"
            | "downloads.gradle-dn.com"
            | "nodejs.org"
            | "static.rust-lang.org"
            | "mirrors.tuna.tsinghua.edu.cn"
            | "mirrors.aliyun.com"
            | "maven.aliyun.com"
            | "mirrors.cloud.tencent.com"
            | "npmmirror.com"
            | "cdn.npmmirror.com"
            | "registry.npmmirror.com"
            | "rsproxy.cn"
    ) || custom_host == Some(host)
}

/// Build an HTTPS-only client with a strict host allowlist for redirects.
pub fn build_http_client(custom_mirror_url: Option<&str>) -> Result<Client> {
    let custom_host = custom_mirror_url
        .and_then(|u| Url::parse(u).ok())
        .and_then(|u| u.host_str().map(str::to_ascii_lowercase));

    Ok(Client::builder()
        .user_agent(concat!("Quaker/", env!("CARGO_PKG_VERSION")))
        .https_only(true)
        .connect_timeout(Duration::from_secs(15))
        .redirect(Policy::custom(move |attempt| {
            let host = attempt.url().host_str().map(str::to_ascii_lowercase);
            let allowed_host = host
                .as_deref()
                .is_some_and(|h| is_allowed_redirect_host(h, custom_host.as_deref()));
            if attempt.previous().len() < 6
                && attempt.url().scheme() == "https"
                && attempt.url().port().is_none()
                && allowed_host
            {
                attempt.follow()
            } else {
                attempt.error("不允许的重定向目标")
            }
        }))
        .build()?)
}

// Tool IDs come from the registry. Version components may come from remote metadata.
fn validate_version(version: &str) -> Result<()> {
    ensure!(
        version.starts_with(|c: char| c.is_ascii_digit())
            && version
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b".-_+".contains(&c))
            && !version.ends_with('.'),
        "无效的工具链版本"
    );
    Ok(())
}

fn is_plain_directory(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return false;
        }
    }
    metadata.is_dir()
}

fn managed_directory(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir)?;
    ensure!(
        is_plain_directory(&fs::symlink_metadata(dir)?),
        "无效的托管目录：{}",
        dir.display()
    );
    Ok(())
}

pub(super) fn check_managed_location(root: &Path, env_id: &str, dir: &Path) -> Result<()> {
    let parent = root.join(env_id);
    let name = dir
        .file_name()
        .and_then(|name| name.to_str())
        .context("无效的托管路径")?;
    if name != "latest" {
        validate_version(name)?;
    }
    ensure!(dir.parent() == Some(parent.as_path()), "无效的托管路径");
    managed_directory(root)?;
    managed_directory(&parent)?;
    match fs::symlink_metadata(dir) {
        Ok(meta) => ensure!(
            is_plain_directory(&meta),
            "无效的托管目录：{}",
            dir.display()
        ),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    Ok(())
}

pub fn execute_install(
    strategy: &InstallStrategy,
    ctx: &mut InstallContext<'_>,
    register: impl FnOnce(ManagedToolchain) -> Result<Option<ManagedToolchain>>,
) -> Result<()> {
    let root = crate::platform::toolchains_dir()?;
    managed_directory(&root)?;
    let staging = root.join(".staging");
    managed_directory(&staging)?;
    let job = tempfile::Builder::new()
        .prefix(&format!("{}-", ctx.env_id))
        .tempdir_in(staging)?;
    let mut managed = match strategy {
        InstallStrategy::Archive(spec) => install_archive(spec, ctx, job.path())?,
        InstallStrategy::PackageManager(spec) => {
            install_via_package_manager(spec, ctx, job.path())?
        }
        InstallStrategy::Bootstrap(spec) => {
            return register(install_via_bootstrap(spec, ctx, job.path())?).map(|_| ());
        }
    };
    validate_version(&managed.version)?;
    let parent = root.join(ctx.env_id);
    let mut target = parent.join(&managed.version);
    check_managed_location(&root, ctx.env_id, &target)?;
    if target.exists() {
        // Readers and the persisted configuration keep using the old directory
        // until the new payload is complete and the configuration swap succeeds.
        target = parent.join(format!("{}-{}", managed.version, uuid::Uuid::new_v4()));
        check_managed_location(&root, ctx.env_id, &target)?;
        ensure!(!target.exists(), "安装目录已存在");
    }
    let payload = managed.install_dir;
    managed.executable = target.join(managed.executable.strip_prefix(&payload)?);
    if let Some(home) = &mut managed.home_dir {
        *home = target.join(home.strip_prefix(&payload)?);
    }
    managed.install_dir = target.clone();
    (ctx.begin_commit)()?;
    fs::rename(&payload, &target)?;
    let previous = match register(managed) {
        Ok(previous) => previous,
        Err(error) => {
            fs::remove_dir_all(&target).context("清理未登记的安装失败")?;
            return Err(error);
        }
    };
    if let Some(previous) = previous
        && previous.install_dir != target
        && check_managed_location(&root, ctx.env_id, &previous.install_dir).is_ok()
        && previous.install_dir.exists()
        && let Err(error) = fs::remove_dir_all(&previous.install_dir)
    {
        eprintln!(
            "清理旧托管目录 {} 失败：{error}",
            previous.install_dir.display()
        );
    }
    Ok(())
}

fn check_cancelled(cancel: &AtomicBool) -> Result<()> {
    ensure!(!cancel.load(Ordering::Relaxed), "安装已取消");
    Ok(())
}

fn read_bounded_text(client: &Client, url: &str) -> Result<String> {
    let response = client
        .get(url)
        .timeout(Duration::from_secs(20))
        .send()
        .with_context(|| format!("请求 {url} 失败"))?;
    ensure!(
        response.status().is_success(),
        "请求 {url} 返回 HTTP {}",
        response.status()
    );
    let mut buf = Vec::new();
    response
        .take(MAX_METADATA_BYTES + 1)
        .read_to_end(&mut buf)?;
    ensure!(buf.len() as u64 <= MAX_METADATA_BYTES, "响应元数据过大");
    Ok(String::from_utf8(buf)?)
}

fn resolve_checksum(client: &Client, source: &ChecksumSource) -> Result<String> {
    match source {
        ChecksumSource::Hex(hex) => normalize_hex(hex),
        ChecksumSource::Url { url, filename } => {
            let text = read_bounded_text(client, url)?;
            if let Some(target_file) = filename {
                for line in text.lines() {
                    let parts: Vec<_> = line.split_whitespace().collect();
                    if parts.len() >= 2 && parts[1].trim_start_matches('*') == target_file.as_str()
                    {
                        return normalize_hex(parts[0]);
                    }
                }
                bail!("校验清单中未找到 {target_file}");
            }
            let first = text.split_whitespace().next().context("校验文件为空")?;
            normalize_hex(first)
        }
    }
}

fn normalize_hex(raw: &str) -> Result<String> {
    let trimmed = raw.trim().to_ascii_lowercase();
    ensure!(
        !trimmed.is_empty() && trimmed.bytes().all(|b| b.is_ascii_hexdigit()),
        "无效的校验和格式"
    );
    Ok(trimmed)
}

fn download_file(
    client: &Client,
    url: &str,
    dest: &Path,
    expected_total: Option<u64>,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(u64, Option<u64>),
) -> Result<u64> {
    let mut response = client
        .get(url)
        .timeout(Duration::from_secs(300))
        .send()
        .with_context(|| format!("下载 {url} 失败"))?;
    ensure!(
        response.status().is_success(),
        "下载返回 HTTP {}",
        response.status()
    );
    let total = response.content_length().or(expected_total);
    let mut writer = BufWriter::new(File::create(dest)?);
    let mut buf = [0u8; DOWNLOAD_CHUNK_SIZE];
    let mut downloaded = 0u64;
    on_progress(0, total);
    loop {
        check_cancelled(cancel)?;
        let read = response.read(&mut buf)?;
        if read == 0 {
            break;
        }
        downloaded += read as u64;
        ensure!(downloaded <= MAX_ARCHIVE_BYTES, "安装包大小超过安全限制");
        writer.write_all(&buf[..read])?;
        on_progress(downloaded, total);
    }
    writer.flush()?;
    Ok(downloaded)
}

pub(crate) fn verify_digest(path: &Path, kind: ChecksumKind, expected_hex: &str) -> Result<()> {
    let mut file = File::open(path)?;
    let mut buf = [0u8; DOWNLOAD_CHUNK_SIZE];
    let actual = match kind {
        ChecksumKind::Sha256 => {
            let mut hasher = Sha256::new();
            loop {
                let n = file.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
            }
            hex_encode(&hasher.finalize())
        }
        ChecksumKind::Sha512 => {
            let mut hasher = Sha512::new();
            loop {
                let n = file.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
            }
            hex_encode(&hasher.finalize())
        }
    };
    ensure!(
        actual == expected_hex.to_ascii_lowercase(),
        "校验和不匹配：期望 {expected_hex}，实际 {actual}"
    );
    Ok(())
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// Validate a relative archive member path to prevent zip-slip / path traversal.
fn sanitized_relative_path(raw: &Path) -> Result<Option<PathBuf>> {
    let mut clean = PathBuf::new();
    for component in raw.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => clean.push(part),
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                bail!("归档包含非法路径：{}", raw.display());
            }
        }
    }
    if clean.as_os_str().is_empty() {
        Ok(None)
    } else {
        Ok(Some(clean))
    }
}

pub(crate) fn extract_archive_safe(
    archive_path: &Path,
    format: ArchiveFormat,
    dest_dir: &Path,
    strip_top_dir: bool,
) -> Result<()> {
    let unpack_dir = dest_dir.join("_unpack");
    fs::create_dir_all(&unpack_dir)?;

    let mut symlinks = Vec::new();
    match format {
        ArchiveFormat::TarGz => {
            let file = File::open(archive_path)?;
            let decoder = GzDecoder::new(file);
            let mut archive = Archive::new(decoder);
            for entry in archive.entries()? {
                let mut entry = entry?;
                let rel = entry.path()?.into_owned();
                let Some(clean) = sanitized_relative_path(&rel)? else {
                    continue;
                };
                let kind = entry.header().entry_type();
                if kind.is_symlink() {
                    let target = entry.link_name()?.context("缺少链接目标")?.into_owned();
                    fs::create_dir_all(unpack_dir.join(&clean).parent().context("缺少父目录")?)?;
                    symlinks.push((clean, target));
                } else if kind.is_hard_link() {
                    let target = entry.link_name()?.context("缺少硬链接目标")?;
                    let relative = sanitized_relative_path(&target)?.context("缺少硬链接目标")?;
                    let source = unpack_dir.join(relative);
                    ensure!(source.is_file(), "归档中的硬链接目标无效");
                    let dest = unpack_dir.join(clean);
                    fs::create_dir_all(dest.parent().context("缺少父目录")?)?;
                    fs::hard_link(source, dest)?;
                } else {
                    ensure!(kind.is_dir() || kind.is_file(), "不支持的归档条目");
                    ensure!(entry.unpack_in(&unpack_dir)?, "无效的归档路径");
                }
            }
        }
        ArchiveFormat::Zip => {
            let file = File::open(archive_path)?;
            let mut archive = ZipArchive::new(file)?;
            for i in 0..archive.len() {
                let mut entry = archive.by_index(i)?;
                let Some(enclosed) = entry.enclosed_name() else {
                    bail!("ZIP 归档包含非法路径：{}", entry.name());
                };
                let out_path = unpack_dir.join(enclosed);
                if entry.is_dir() {
                    fs::create_dir_all(&out_path)?;
                } else {
                    if let Some(parent) = out_path.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    let mut out_file = File::create(&out_path)?;
                    std::io::copy(&mut entry, &mut out_file)?;
                    #[cfg(unix)]
                    if let Some(mode) = entry.unix_mode() {
                        use std::os::unix::fs::PermissionsExt;
                        let _ = fs::set_permissions(&out_path, fs::Permissions::from_mode(mode));
                    }
                }
            }
        }
    }

    let source_root = if strip_top_dir {
        let mut children: Vec<_> = fs::read_dir(&unpack_dir)?
            .filter_map(Result::ok)
            .map(|e| e.path())
            .collect();
        if children.len() == 1 && children[0].is_dir() {
            children.pop().unwrap()
        } else {
            unpack_dir.clone()
        }
    } else {
        unpack_dir.clone()
    };

    // Install links last so regular entries can never write through an archive symlink.
    let canonical_root = fs::canonicalize(&source_root)?;
    for (link, target) in &symlinks {
        ensure!(
            !target
                .components()
                .any(|part| matches!(part, Component::Prefix(_) | Component::RootDir)),
            "归档包含绝对链接目标"
        );
        let link = unpack_dir.join(link);
        ensure!(link.starts_with(&source_root), "归档链接超出安装目录");
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link)?;
        #[cfg(windows)]
        std::os::windows::fs::symlink_file(target, link)?;
    }
    // Check every hop (including parent components) in the final, stripped layout.
    for (link, target) in symlinks {
        let mut path = unpack_dir.join(link);
        path.pop();
        for part in target.components() {
            path.push(part);
            ensure!(
                fs::canonicalize(&path)?.starts_with(&canonical_root),
                "归档链接超出安装目录"
            );
        }
    }

    let final_payload = dest_dir.join("payload");
    fs::rename(&source_root, &final_payload)?;
    let _ = fs::remove_dir_all(&unpack_dir);
    Ok(())
}

fn install_archive(
    spec: &ArchiveSpec,
    ctx: &mut InstallContext<'_>,
    staging_dir: &Path,
) -> Result<ManagedToolchain> {
    check_cancelled(ctx.cancel)?;
    (ctx.on_progress)(
        InstallPhase::FetchingMetadata,
        None,
        None,
        "正在获取版本元数据与校验清单…".into(),
    );

    let client = build_http_client(ctx.custom_mirror_url)?;
    let resolved = (spec.resolve)(ctx.version, ctx.mirror, ctx.custom_mirror_url, &client)?;
    validate_version(&resolved.version)?;
    let expected_hex = resolve_checksum(&client, &resolved.checksum_url_or_hex)?;

    check_cancelled(ctx.cancel)?;
    let archive_path = staging_dir.join("download.archive");
    (ctx.on_progress)(
        InstallPhase::Downloading,
        Some(0),
        resolved.total_bytes,
        format!("正在下载 {} {}…", ctx.env_id, resolved.version),
    );
    let bytes = download_file(
        &client,
        &resolved.url,
        &archive_path,
        resolved.total_bytes,
        ctx.cancel,
        &mut |downloaded, total| {
            (ctx.on_progress)(
                InstallPhase::Downloading,
                Some(downloaded),
                total,
                format!("正在下载 {} {}…", ctx.env_id, resolved.version),
            );
        },
    )?;

    check_cancelled(ctx.cancel)?;
    (ctx.on_progress)(
        InstallPhase::Verifying,
        Some(bytes),
        Some(bytes),
        "正在校验文件完整性…".into(),
    );
    verify_digest(&archive_path, resolved.checksum_kind, &expected_hex)?;

    check_cancelled(ctx.cancel)?;
    (ctx.on_progress)(
        InstallPhase::Extracting,
        Some(bytes),
        Some(bytes),
        "正在安全解压至 Quaker 托管目录…".into(),
    );
    extract_archive_safe(
        &archive_path,
        resolved.format,
        staging_dir,
        resolved.strip_top_dir,
    )?;

    (ctx.on_progress)(
        InstallPhase::Configuring,
        Some(bytes),
        Some(bytes),
        "正在写入托管环境配置…".into(),
    );
    let final_dir = staging_dir.join("payload");
    let home_dir = if resolved.macos_jdk_home && final_dir.join("Contents/Home").is_dir() {
        Some(final_dir.join("Contents/Home"))
    } else if resolved.macos_jdk_home {
        Some(final_dir.clone())
    } else {
        None
    };

    let base_for_exec = home_dir.as_deref().unwrap_or(&final_dir);
    let executable = base_for_exec.join(&resolved.executable_rel);
    ensure!(
        executable.is_file(),
        "安装完成但未找到可执行文件：{}",
        executable.display()
    );

    Ok(ManagedToolchain {
        version: resolved.version,
        install_dir: final_dir,
        executable,
        home_dir,
    })
}

fn install_via_package_manager(
    spec: &PackageManagerSpec,
    ctx: &mut InstallContext<'_>,
    staging_dir: &Path,
) -> Result<ManagedToolchain> {
    check_cancelled(ctx.cancel)?;
    (ctx.on_progress)(
        InstallPhase::FetchingMetadata,
        None,
        None,
        format!("正在检查 Node.js / npm 以安装 {}…", spec.package_name),
    );
    let node_env = ctx
        .resolver
        .resolve("node")
        .context("安装此包管理器需要先安装 Node.js")?;
    let node_bin_dir = node_env
        .executable
        .parent()
        .context("无效的 Node 可执行路径")?;
    let npm_bin = crate::env::probe::find_in_dir(node_bin_dir, &["npm"])
        .context("未在 Node 目录中找到 npm")?;

    let prefix_dir = staging_dir.join("payload");
    fs::create_dir_all(&prefix_dir)?;

    (ctx.on_progress)(
        InstallPhase::Downloading,
        None,
        None,
        format!("正在通过 npm 安装 {}…", spec.package_name),
    );
    let joined_path = ctx.resolver.merged_path(&[node_bin_dir.to_owned()])?;

    let pkg_spec = match ctx.version {
        Some(v) if !v.trim().is_empty() => format!("{}@{v}", spec.package_name),
        _ => format!("{}@{}", spec.package_name, spec.default_version),
    };
    let mut cmd = Command::new(&npm_bin);
    cmd.arg("install")
        .arg("-g")
        .arg(&pkg_spec)
        .arg("--prefix")
        .arg(&prefix_dir)
        .env("PATH", &joined_path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    match ctx.mirror {
        MirrorPreset::Cn => {
            cmd.args(["--registry", "https://registry.npmmirror.com"]);
        }
        MirrorPreset::Custom => {
            if let Some(url) = ctx.custom_mirror_url {
                cmd.args(["--registry", url]);
            }
        }
        MirrorPreset::Official => {}
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }

    let stderr_path = staging_dir.join("npm.stderr");
    cmd.stdout(Stdio::null())
        .stderr(File::create(&stderr_path)?);
    let mut child = cmd.group_spawn().context("执行 npm install 失败")?;
    loop {
        if ctx.cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            child.wait()?;
            bail!("安装已取消");
        }
        if let Some(status) = child.try_wait()? {
            ensure!(
                status.success(),
                "安装 {} 失败：{}",
                spec.package_name,
                String::from_utf8_lossy(&fs::read(stderr_path)?).trim()
            );
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    (ctx.on_progress)(
        InstallPhase::Configuring,
        None,
        None,
        "正在验证可执行入口…".into(),
    );
    let bin_search_dir = if cfg!(windows) {
        prefix_dir.clone()
    } else {
        prefix_dir.join("bin")
    };
    let executable = executable_candidates(spec.bin_name)
        .into_iter()
        .map(|name| bin_search_dir.join(name))
        .find(|p| p.is_file())
        .with_context(|| format!("安装后未找到 {} 可执行文件", spec.bin_name))?;

    let version = crate::env::probe::run_probe_command(
        &executable,
        &["--version"],
        &[("PATH", Path::new(&joined_path))],
    )
    .and_then(|(ok, out)| {
        ok.then(|| crate::env::probe::extract_version(&out))
            .flatten()
    })
    .context("已安装的包管理器无法报告版本")?;

    Ok(ManagedToolchain {
        version,
        install_dir: prefix_dir,
        executable,
        home_dir: None,
    })
}

fn rust_target_triple() -> Result<&'static str> {
    match (env::consts::OS, env::consts::ARCH) {
        ("linux", "x86_64") => Ok("x86_64-unknown-linux-gnu"),
        ("linux", "aarch64") => Ok("aarch64-unknown-linux-gnu"),
        ("macos", "x86_64") => Ok("x86_64-apple-darwin"),
        ("macos", "aarch64") => Ok("aarch64-apple-darwin"),
        ("windows", "x86_64") => Ok("x86_64-pc-windows-msvc"),
        ("windows", "aarch64") => Ok("aarch64-pc-windows-msvc"),
        (os, arch) => bail!("不支持自动安装 Rust 的平台：{os}/{arch}"),
    }
}

fn install_via_bootstrap(
    _spec: &BootstrapSpec,
    ctx: &mut InstallContext<'_>,
    staging_dir: &Path,
) -> Result<ManagedToolchain> {
    check_cancelled(ctx.cancel)?;
    let triple = rust_target_triple()?;
    let bin_name = if cfg!(windows) {
        "rustup-init.exe"
    } else {
        "rustup-init"
    };
    let base = match ctx.mirror {
        MirrorPreset::Cn => "https://rsproxy.cn/rustup",
        MirrorPreset::Custom => ctx
            .custom_mirror_url
            .unwrap_or("https://static.rust-lang.org/rustup"),
        MirrorPreset::Official => "https://static.rust-lang.org/rustup",
    };
    let url = format!("{base}/dist/{triple}/{bin_name}");
    let sha_url = format!("{url}.sha256");

    (ctx.on_progress)(
        InstallPhase::FetchingMetadata,
        None,
        None,
        "正在获取 rustup-init 校验信息…".into(),
    );
    let client = build_http_client(ctx.custom_mirror_url)?;
    let expected_hex = resolve_checksum(
        &client,
        &ChecksumSource::Url {
            url: sha_url,
            filename: None,
        },
    )?;

    let init_path = staging_dir.join(bin_name);
    (ctx.on_progress)(
        InstallPhase::Downloading,
        Some(0),
        None,
        "正在下载 rustup-init…".into(),
    );
    let bytes = download_file(
        &client,
        &url,
        &init_path,
        None,
        ctx.cancel,
        &mut |downloaded, total| {
            (ctx.on_progress)(
                InstallPhase::Downloading,
                Some(downloaded),
                total,
                "正在下载 rustup-init…".into(),
            );
        },
    )?;

    (ctx.on_progress)(
        InstallPhase::Verifying,
        Some(bytes),
        Some(bytes),
        "正在校验 rustup-init SHA-256…".into(),
    );
    verify_digest(&init_path, ChecksumKind::Sha256, &expected_hex)?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&init_path, fs::Permissions::from_mode(0o755))?;
    }

    (ctx.on_progress)(
        InstallPhase::Extracting,
        Some(bytes),
        Some(bytes),
        "正在运行 rustup-init 安装 stable 工具链…".into(),
    );
    // rustup modifies the user installation in place. Finish this step once started.
    (ctx.begin_commit)()?;
    let mut cmd = Command::new(&init_path);
    cmd.args(["-y", "--no-modify-path", "--default-toolchain", "stable"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if ctx.mirror == MirrorPreset::Cn {
        cmd.env("RUSTUP_DIST_SERVER", "https://rsproxy.cn")
            .env("RUSTUP_UPDATE_ROOT", "https://rsproxy.cn/rustup");
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let output = cmd.output().context("执行 rustup-init 失败")?;
    ensure!(
        output.status.success(),
        "rustup-init 安装失败：{}",
        String::from_utf8_lossy(&output.stderr).trim()
    );

    let cargo_home = crate::platform::home_dir()?.join(".cargo");
    let cargo_bin = cargo_home
        .join("bin")
        .join(if cfg!(windows) { "cargo.exe" } else { "cargo" });
    ensure!(
        cargo_bin.is_file(),
        "未找到安装后的 cargo：{}",
        cargo_bin.display()
    );

    let version = crate::env::probe::run_probe_command(&cargo_bin, &["--version"], &[])
        .and_then(|(_, out)| crate::env::probe::extract_version(&out))
        .unwrap_or_else(|| "stable".into());

    Ok(ManagedToolchain {
        version,
        install_dir: cargo_home,
        executable: cargo_bin,
        home_dir: None,
    })
}

// =========================================================================
// Official + Mirror Metadata Resolvers
// =========================================================================

#[derive(Deserialize)]
struct AdoptiumAsset {
    binary: AdoptiumBinary,
    version: AdoptiumVersion,
}
#[derive(Deserialize)]
struct AdoptiumBinary {
    package: AdoptiumPackage,
}
#[derive(Deserialize)]
struct AdoptiumPackage {
    name: String,
    link: String,
    checksum: String,
    size: u64,
}
#[derive(Deserialize)]
struct AdoptiumVersion {
    semver: String,
}

pub fn resolve_jdk_archive(
    version: Option<&str>,
    mirror: MirrorPreset,
    custom_mirror_url: Option<&str>,
    client: &Client,
) -> Result<ResolvedArchive> {
    let feature = version
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .unwrap_or("21");
    let os = match env::consts::OS {
        "linux" => "linux",
        "macos" => "mac",
        "windows" => "windows",
        other => bail!("不支持自动安装 JDK 的平台：{other}"),
    };
    let arch = match env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "aarch64",
        other => bail!("不支持自动安装 JDK 的架构：{other}"),
    };
    let api_url = format!(
        "https://api.adoptium.net/v3/assets/latest/{feature}/hotspot?architecture={arch}&image_type=jdk&os={os}&vendor=eclipse"
    );
    let body = read_bounded_text(client, &api_url)?;
    let mut assets: Vec<AdoptiumAsset> =
        serde_json::from_str(&body).context("解析 Adoptium JDK 元数据失败")?;
    let asset = assets.pop().context("Adoptium 未返回匹配当前平台的 JDK")?;
    let pkg = asset.binary.package;

    let download_url = match mirror {
        MirrorPreset::Official => pkg.link,
        MirrorPreset::Cn => format!(
            "https://mirrors.tuna.tsinghua.edu.cn/Adoptium/{feature}/jdk/{arch}/{os}/{}",
            pkg.name
        ),
        MirrorPreset::Custom => {
            let base = custom_mirror_url.context("缺少自定义镜像 URL")?;
            format!("{base}/Adoptium/{feature}/jdk/{arch}/{os}/{}", pkg.name)
        }
    };

    Ok(ResolvedArchive {
        version: asset.version.semver,
        url: download_url,
        checksum_url_or_hex: ChecksumSource::Hex(pkg.checksum),
        checksum_kind: ChecksumKind::Sha256,
        format: if cfg!(windows) {
            ArchiveFormat::Zip
        } else {
            ArchiveFormat::TarGz
        },
        total_bytes: Some(pkg.size),
        strip_top_dir: true,
        macos_jdk_home: cfg!(target_os = "macos"),
        executable_rel: if cfg!(windows) {
            "bin/java.exe".into()
        } else {
            "bin/java".into()
        },
    })
}

pub const MVND_VERSION: &str = "1.0.6";
pub const MVND_INSTALLABLE: bool = cfg!(any(
    all(
        any(target_os = "linux", target_os = "macos"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    all(windows, target_arch = "x86_64")
));

pub fn resolve_mvnd_archive(
    version: Option<&str>,
    mirror: MirrorPreset,
    custom_mirror_url: Option<&str>,
    _client: &Client,
) -> Result<ResolvedArchive> {
    ensure!(MVND_INSTALLABLE, "当前平台没有官方 mvnd 安装包");
    let version = version.unwrap_or(MVND_VERSION);
    ensure!(
        version.starts_with(|c: char| c.is_ascii_digit())
            && version
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'.' || c == b'-'),
        "无效的 mvnd 版本"
    );
    let os = if cfg!(target_os = "macos") {
        "darwin"
    } else {
        env::consts::OS
    };
    let arch = if cfg!(target_arch = "x86_64") {
        "amd64"
    } else {
        "aarch64"
    };
    let (ext, format, executable) = if cfg!(windows) {
        ("zip", ArchiveFormat::Zip, "bin/mvnd.exe")
    } else {
        ("tar.gz", ArchiveFormat::TarGz, "bin/mvnd")
    };
    let file = format!("maven/mvnd/{version}/maven-mvnd-{version}-{os}-{arch}.{ext}");
    let base = match mirror {
        MirrorPreset::Official => "https://downloads.apache.org",
        MirrorPreset::Cn => "https://mirrors.tuna.tsinghua.edu.cn/apache",
        MirrorPreset::Custom => custom_mirror_url.context("缺少自定义镜像 URL")?,
    };
    Ok(ResolvedArchive {
        version: version.into(),
        url: format!("{base}/{file}"),
        checksum_url_or_hex: ChecksumSource::Url {
            url: format!("https://downloads.apache.org/{file}.sha512"),
            filename: None,
        },
        checksum_kind: ChecksumKind::Sha512,
        format,
        total_bytes: None,
        strip_top_dir: true,
        macos_jdk_home: false,
        executable_rel: executable.into(),
    })
}

pub fn resolve_maven_archive(
    version: Option<&str>,
    mirror: MirrorPreset,
    custom_mirror_url: Option<&str>,
    _client: &Client,
) -> Result<ResolvedArchive> {
    let ver = version
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .unwrap_or("3.9.9");
    validate_version(ver)?;
    let ext = if cfg!(windows) { "zip" } else { "tar.gz" };
    let filename = format!("apache-maven-{ver}-bin.{ext}");
    let rel = format!("maven/maven-3/{ver}/binaries/{filename}");
    let url = match mirror {
        MirrorPreset::Official => format!("https://archive.apache.org/dist/{rel}"),
        MirrorPreset::Cn => format!(
            "https://maven.aliyun.com/repository/central/org/apache/maven/apache-maven/{ver}/{filename}"
        ),
        MirrorPreset::Custom => {
            let base = custom_mirror_url.context("缺少自定义镜像 URL")?;
            format!("{base}/{rel}")
        }
    };
    let checksum_url = format!("https://archive.apache.org/dist/{rel}.sha512");
    Ok(ResolvedArchive {
        version: ver.to_owned(),
        url,
        checksum_url_or_hex: ChecksumSource::Url {
            url: checksum_url,
            filename: None,
        },
        checksum_kind: ChecksumKind::Sha512,
        format: if cfg!(windows) {
            ArchiveFormat::Zip
        } else {
            ArchiveFormat::TarGz
        },
        total_bytes: None,
        strip_top_dir: true,
        macos_jdk_home: false,
        executable_rel: if cfg!(windows) {
            "bin/mvn.cmd".into()
        } else {
            "bin/mvn".into()
        },
    })
}

pub const GRADLE_DEFAULT_VERSION: &str = "8.12.1";

pub fn resolve_gradle_archive(
    version: Option<&str>,
    mirror: MirrorPreset,
    custom_mirror_url: Option<&str>,
    _client: &Client,
) -> Result<ResolvedArchive> {
    let ver = version
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .unwrap_or(GRADLE_DEFAULT_VERSION);
    validate_version(ver)?;
    let filename = format!("gradle-{ver}-bin.zip");
    let url = match mirror {
        MirrorPreset::Official => format!("https://services.gradle.org/distributions/{filename}"),
        MirrorPreset::Cn => format!("https://mirrors.cloud.tencent.com/gradle/{filename}"),
        MirrorPreset::Custom => {
            let base = custom_mirror_url.context("缺少自定义镜像 URL")?;
            format!("{base}/gradle/{filename}")
        }
    };
    let checksum_url = format!("https://services.gradle.org/distributions/{filename}.sha256");
    Ok(ResolvedArchive {
        version: ver.to_owned(),
        url,
        checksum_url_or_hex: ChecksumSource::Url {
            url: checksum_url,
            filename: None,
        },
        checksum_kind: ChecksumKind::Sha256,
        format: ArchiveFormat::Zip,
        total_bytes: None,
        strip_top_dir: true,
        macos_jdk_home: false,
        executable_rel: if cfg!(windows) {
            "bin/gradle.bat".into()
        } else {
            "bin/gradle".into()
        },
    })
}

pub const BUN_DEFAULT_VERSION: &str = "1.2.4";
pub const BUN_INSTALLABLE: bool = cfg!(any(
    all(
        any(target_os = "linux", target_os = "macos"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    all(windows, target_arch = "x86_64")
));

pub fn resolve_bun_archive(
    version: Option<&str>,
    mirror: MirrorPreset,
    custom_mirror_url: Option<&str>,
    _client: &Client,
) -> Result<ResolvedArchive> {
    ensure!(BUN_INSTALLABLE, "当前平台暂不支持自动安装官方 Bun 归档");
    let raw_ver = version
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .unwrap_or(BUN_DEFAULT_VERSION);
    let ver = raw_ver.strip_prefix('v').unwrap_or(raw_ver);
    validate_version(ver)?;
    let os = if cfg!(target_os = "macos") {
        "darwin"
    } else if cfg!(windows) {
        "windows"
    } else {
        "linux"
    };
    let arch = if cfg!(target_arch = "x86_64") {
        "x64"
    } else {
        "aarch64"
    };
    let filename = format!("bun-{os}-{arch}.zip");
    let release_base = match mirror {
        MirrorPreset::Official | MirrorPreset::Cn => {
            format!("https://github.com/oven-sh/bun/releases/download/bun-v{ver}")
        }
        MirrorPreset::Custom => {
            let base = custom_mirror_url.context("缺少自定义镜像 URL")?;
            format!("{base}/bun/bun-v{ver}")
        }
    };
    Ok(ResolvedArchive {
        version: ver.to_owned(),
        url: format!("{release_base}/{filename}"),
        checksum_url_or_hex: ChecksumSource::Url {
            url: format!(
                "https://github.com/oven-sh/bun/releases/download/bun-v{ver}/SHASUMS256.txt"
            ),
            filename: Some(filename),
        },
        checksum_kind: ChecksumKind::Sha256,
        format: ArchiveFormat::Zip,
        total_bytes: None,
        strip_top_dir: true,
        macos_jdk_home: false,
        executable_rel: if cfg!(windows) {
            "bun.exe".into()
        } else {
            "bun".into()
        },
    })
}

#[derive(Deserialize)]
struct NodeDistEntry {
    version: String,
    #[serde(default)]
    lts: serde_json::Value,
}

pub fn resolve_node_archive(
    version: Option<&str>,
    mirror: MirrorPreset,
    custom_mirror_url: Option<&str>,
    client: &Client,
) -> Result<ResolvedArchive> {
    let base = match mirror {
        MirrorPreset::Official => "https://nodejs.org/dist",
        MirrorPreset::Cn => "https://npmmirror.com/mirrors/node",
        MirrorPreset::Custom => custom_mirror_url.context("缺少自定义镜像 URL")?,
    };
    let index_text = read_bounded_text(client, &format!("{base}/index.json"))?;
    let entries: Vec<NodeDistEntry> =
        serde_json::from_str(&index_text).context("解析 Node.js 版本索引失败")?;
    let chosen = match version.map(str::trim).filter(|v| !v.is_empty()) {
        Some(requested) => {
            let normalized = if requested.starts_with('v') {
                requested.to_owned()
            } else {
                format!("v{requested}")
            };
            entries
                .into_iter()
                .find(|e| {
                    e.version == normalized || e.version.starts_with(&format!("{normalized}."))
                })
                .with_context(|| format!("未找到 Node.js 版本 {requested}"))?
        }
        None => entries
            .into_iter()
            .find(|e| {
                !matches!(
                    e.lts,
                    serde_json::Value::Bool(false) | serde_json::Value::Null
                )
            })
            .context("未找到可用 Node.js LTS 版本")?,
    };

    let (os, ext, format, exec_rel) = match env::consts::OS {
        "linux" => ("linux", "tar.gz", ArchiveFormat::TarGz, "bin/node"),
        "macos" => ("darwin", "tar.gz", ArchiveFormat::TarGz, "bin/node"),
        "windows" => ("win", "zip", ArchiveFormat::Zip, "node.exe"),
        other => bail!("不支持自动安装 Node.js 的平台：{other}"),
    };
    let arch = match env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => bail!("不支持自动安装 Node.js 的架构：{other}"),
    };
    let filename = format!("node-{}-{os}-{arch}.{ext}", chosen.version);
    let url = format!("{base}/{}/{filename}", chosen.version);
    let checksum_url = format!("{base}/{}/SHASUMS256.txt", chosen.version);

    Ok(ResolvedArchive {
        version: chosen.version.trim_start_matches('v').to_owned(),
        url,
        checksum_url_or_hex: ChecksumSource::Url {
            url: checksum_url,
            filename: Some(filename),
        },
        checksum_kind: ChecksumKind::Sha256,
        format,
        total_bytes: None,
        strip_top_dir: true,
        macos_jdk_home: false,
        executable_rel: exec_rel.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compression, write::GzEncoder};
    use tar::Builder;
    use zip::write::SimpleFileOptions;

    #[test]
    fn verifies_sha256_and_sha512_digests() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sample.bin");
        fs::write(&file, b"quaker-toolchain-payload").unwrap();

        let sha256 = hex_encode(&Sha256::digest(b"quaker-toolchain-payload"));
        let sha512 = hex_encode(&Sha512::digest(b"quaker-toolchain-payload"));
        verify_digest(&file, ChecksumKind::Sha256, &sha256).unwrap();
        verify_digest(&file, ChecksumKind::Sha512, &sha512).unwrap();
        assert!(verify_digest(&file, ChecksumKind::Sha256, &"0".repeat(64)).is_err());
    }

    #[test]
    fn extracts_safe_tar_gz_and_strips_single_top_dir() {
        let dir = tempfile::tempdir().unwrap();
        let tgz = dir.path().join("maven.tar.gz");
        {
            let gz = GzEncoder::new(File::create(&tgz).unwrap(), Compression::default());
            let mut tar = Builder::new(gz);
            let mut header = tar::Header::new_gnu();
            let content = b"#!/bin/sh\necho 3.9.9\n";
            header.set_size(content.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            tar.append_data(&mut header, "apache-maven-3.9.9/bin/mvn", &content[..])
                .unwrap();
            tar.finish().unwrap();
        }
        let dest = dir.path().join("out");
        fs::create_dir_all(&dest).unwrap();
        extract_archive_safe(&tgz, ArchiveFormat::TarGz, &dest, true).unwrap();
        assert!(dest.join("payload/bin/mvn").is_file());
    }

    #[cfg(unix)]
    #[test]
    fn extracts_relative_links_in_stripped_node_layout() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("node.tar.gz");
        let mut tar = Builder::new(GzEncoder::new(
            File::create(&archive).unwrap(),
            Compression::default(),
        ));
        let mut link = tar::Header::new_gnu();
        link.set_entry_type(tar::EntryType::Symlink);
        link.set_size(0);
        link.set_mode(0o777);
        tar.append_link(&mut link, "node/bin/npm", "../lib/npm.js")
            .unwrap();
        let mut file = tar::Header::new_gnu();
        file.set_size(3);
        file.set_mode(0o755);
        tar.append_data(&mut file, "node/lib/npm.js", &b"npm"[..])
            .unwrap();
        tar.into_inner().unwrap().finish().unwrap();
        extract_archive_safe(&archive, ArchiveFormat::TarGz, dir.path(), true).unwrap();
        let npm = dir.path().join("payload/bin/npm");
        assert!(npm.is_symlink());
        assert_eq!(fs::read(npm).unwrap(), b"npm");
    }

    #[test]
    fn restricts_versions_and_locations_to_managed_children() {
        for version in ["", ".", "..", "1/2", "1\\\\2", "/1", "1:2", "1."] {
            assert!(validate_version(version).is_err());
        }
        assert!(validate_version("21.0.5+11-LTS").is_ok());
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("toolchains");
        assert!(check_managed_location(&root, "node", &root.join("node/22.14.0")).is_ok());
        assert!(check_managed_location(&root, "node", &root.join("jdk/21")).is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(temp.path(), root.join("maven")).unwrap();
            assert!(check_managed_location(&root, "maven", &root.join("maven/3.9.9")).is_err());
        }
    }

    #[test]
    fn rejects_zip_slip_traversal_entries() {
        let dir = tempfile::tempdir().unwrap();
        let zip_path = dir.path().join("evil.zip");
        {
            let mut writer = zip::ZipWriter::new(File::create(&zip_path).unwrap());
            writer
                .start_file("../../escape.txt", SimpleFileOptions::default())
                .unwrap();
            writer.write_all(b"boom").unwrap();
            writer.finish().unwrap();
        }
        let dest = dir.path().join("out");
        fs::create_dir_all(&dest).unwrap();
        assert!(extract_archive_safe(&zip_path, ArchiveFormat::Zip, &dest, false).is_err());
        assert!(!dir.path().join("escape.txt").exists());
    }

    #[test]
    fn maven_archive_urls_adapt_to_mirror_presets() {
        let client = build_http_client(None).unwrap();
        let off =
            resolve_maven_archive(Some("3.9.9"), MirrorPreset::Official, None, &client).unwrap();
        assert!(off.url.starts_with("https://archive.apache.org/dist/"));
        let cn = resolve_maven_archive(None, MirrorPreset::Cn, None, &client).unwrap();
        assert!(
            cn.url
                .starts_with("https://maven.aliyun.com/repository/central/")
        );
        let custom = resolve_maven_archive(
            Some("3.9.8"),
            MirrorPreset::Custom,
            Some("https://mirror.example.com"),
            &client,
        )
        .unwrap();
        assert!(custom.url.starts_with("https://mirror.example.com/maven/"));
    }

    #[test]
    fn redirect_allowlist_permits_gradle_cdn_and_blocks_untrusted_hosts() {
        assert!(is_allowed_redirect_host("services.gradle.org", None));
        assert!(is_allowed_redirect_host("downloads.gradle-dn.com", None));
        assert!(is_allowed_redirect_host("mirrors.cloud.tencent.com", None));
        assert!(is_allowed_redirect_host(
            "corp-mirror.internal",
            Some("corp-mirror.internal")
        ));
        assert!(!is_allowed_redirect_host("evil.example.org", None));
    }
}
