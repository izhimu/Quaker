use super::*;
use flate2::read::GzDecoder;
use std::{
    fs::{self, File, Metadata, Permissions},
    io::{self},
    os::{
        fd::{AsFd, OwnedFd},
        unix::{
            fs::{MetadataExt, PermissionsExt},
            net::UnixStream,
        },
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Mutex,
};
use tempfile::NamedTempFile;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Format {
    Tar,
    AppImage,
    Deb,
    Rpm,
}

pub(super) struct Installation {
    format: Format,
    path: PathBuf,
    identity: (u64, u64),
}

fn identity(meta: &Metadata) -> (u64, u64) {
    (meta.dev(), meta.ino())
}

fn output(command: &mut Command) -> Result<String> {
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

fn verify_version(path: &Path, version: &str) -> Result<()> {
    ensure!(
        output(Command::new(path).arg("--version"))? == format!("Quaker {version}"),
        "Quaker 无法运行或版本与发行标签不一致"
    );
    Ok(())
}

impl Installation {
    pub(super) fn detect() -> Result<Self> {
        ensure!(
            matches!(env::consts::ARCH, "x86_64" | "aarch64"),
            "当前架构需手动安装"
        );
        let exe = env::current_exe()?;
        let (format, path) = match option_env!("QUAKER_RELEASE_BUILD") {
            Some("1") => (Format::Tar, exe),
            Some("appimage") => {
                let path = quaker_backend::platform::executable_path()?;
                ensure!(path != exe, "请从原始 AppImage 文件启动");
                (Format::AppImage, path)
            }
            Some(build @ ("deb" | "rpm")) => {
                ensure!(
                    exe == Path::new("/usr/bin/quaker"),
                    "当前文件不在软件包的安装路径"
                );
                ensure!(
                    Path::new("/usr/bin/pkexec").is_file(),
                    "需要安装 polkit 的 pkexec"
                );
                let format = if build == "deb" {
                    Format::Deb
                } else {
                    Format::Rpm
                };
                ensure!(
                    Path::new(format.manager()).is_file(),
                    "缺少安装所需的系统软件包管理器"
                );
                format.verify_owner(&exe)?;
                (format, exe)
            }
            _ => bail!("当前是源码构建，请手动安装发行版"),
        };
        let meta = fs::symlink_metadata(&path)?;
        ensure!(meta.is_file(), "当前安装路径不是普通文件");
        if format != Format::AppImage {
            ensure!(
                identity(&meta) == identity(&fs::metadata("/proc/self/exe")?),
                "当前安装已被替换，请重新打开"
            );
        }
        Ok(Self {
            format,
            path,
            identity: identity(&meta),
        })
    }

    pub(super) fn install(&self, release: &Release, updater: &Updater) -> Result<()> {
        let lock = File::open(&self.path).context("无法打开安装文件，请重新检查安装")?;
        lock.try_lock().context("此安装正在更新，请稍后重试")?;
        self.check_identity()?;
        verify_version(&self.path, VERSION)?;
        let staging = tempfile::Builder::new()
            .prefix("quaker-download-")
            .tempdir()?;
        let payload = staging.path().join(&release.filename);
        let mut file = File::create_new(&payload)?;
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
        drop(file);
        self.check_identity()?;
        updater.progress(UpdatePhase::Installing, release.size)?;
        match self.format {
            Format::Tar | Format::AppImage => self.replace(release, &payload),
            format => {
                format.verify_owner(&self.path)?;
                format.verify_package(&payload, &release.version)?;
                format.install_package(&payload)?;
                verify_version(&self.path, &release.version.to_string())
            }
        }
    }

    fn check_identity(&self) -> Result<()> {
        let current = fs::symlink_metadata(&self.path)?;
        ensure!(
            current.is_file() && identity(&current) == self.identity,
            "当前安装已被替换，请重新打开 Quaker"
        );
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn portable_fixture(path: &Path) -> Result<Self> {
        Ok(Self {
            format: Format::Tar,
            path: path.to_owned(),
            identity: identity(&path.metadata()?),
        })
    }

    pub(super) fn replace(&self, release: &Release, payload: &Path) -> Result<()> {
        let dir = self.path.parent().context("无法定位安装目录")?;
        let staging = tempfile::Builder::new()
            .prefix(".quaker-update-")
            .tempdir_in(dir)
            .context("无法写入 Quaker 安装目录")?;
        let mut executable = NamedTempFile::new_in(staging.path())?;
        let mut input = File::open(payload)?;
        if self.format == Format::Tar {
            release.extract_executable(input, executable.as_file_mut())?;
        } else {
            io::copy(&mut input, executable.as_file_mut())?;
        }
        let mode = fs::metadata(&self.path)?.mode() & 0o777;
        executable
            .as_file()
            .set_permissions(Permissions::from_mode(mode))?;
        executable.as_file().sync_all()?;
        // Close the writable descriptor before executing the staged binary/image.
        let executable = executable.into_temp_path();
        verify_version(executable.as_ref(), &release.version.to_string())?;
        self.check_identity()?;
        let mut backup_name = self.path.file_name().context("缺少安装文件名")?.to_owned();
        backup_name.push(".previous");
        let backup = staging.path().join("previous");
        fs::hard_link(&self.path, &backup).context("无法备份当前 Quaker 文件")?;
        fs::rename(backup, dir.join(backup_name)).context("无法保存上一版 Quaker")?;
        executable
            .persist(&self.path)
            .context("无法替换 Quaker 文件")?;
        Ok(())
    }

    pub(super) fn restart(&self, version: &str) -> Result<()> {
        // Keep the writer alive through GPUI view teardown and until actual process exit.
        static HANDOFF: Mutex<Option<UnixStream>> = Mutex::new(None);
        let mut handoff = HANDOFF.lock().unwrap();
        ensure!(handoff.is_none(), "已安排重启");
        verify_version(&self.path, version)?;
        let (mut parent, child) = UnixStream::pair()?;
        parent.set_read_timeout(Some(Duration::from_secs(20)))?;
        let mut process = Command::new(&self.path)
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
}

// A new executable starts successfully before the old GUI is asked to quit.
// An EOF before the commit byte means the scheduling attempt was abandoned.
pub fn wait_for_old_desktop() -> Result<()> {
    let mut parent = UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?);
    parent.write_all(&[1])?;
    let mut commit = [0; 1];
    parent.read_exact(&mut commit)?;
    ensure!(commit == [1], "重启未确认");
    ensure!(parent.read(&mut commit)? == 0, "重启握手无效");
    Ok(())
}

impl Format {
    fn manager(self) -> &'static str {
        match self {
            Self::Deb => "/usr/bin/apt-get",
            Self::Rpm => "/usr/bin/dnf",
            _ => unreachable!(),
        }
    }

    fn verify_owner(self, path: &Path) -> Result<()> {
        match self {
            Self::Deb => {
                let owner = output(Command::new("/usr/bin/dpkg-query").arg("-S").arg(path))?;
                ensure!(
                    owner == "quaker: /usr/bin/quaker",
                    "当前文件不属于 Quaker DEB"
                );
                let state = output(Command::new("/usr/bin/dpkg-query").args([
                    "-W",
                    "-f=${Status} ${Version} ${Architecture}",
                    "quaker",
                ]))?;
                ensure!(
                    state == format!("install ok installed {VERSION} {}", deb_arch()),
                    "DEB 安装状态、版本或架构不匹配"
                );
            }
            Self::Rpm => {
                let owner = output(
                    Command::new("/usr/bin/rpm")
                        .args(["-qf", "--qf", "%{NAME} %{VERSION} %{ARCH}"])
                        .arg(path),
                )?;
                ensure!(
                    owner == format!("quaker {VERSION} {}", env::consts::ARCH),
                    "RPM 安装状态、版本或架构不匹配"
                );
            }
            _ => unreachable!(),
        }
        Ok(())
    }

    fn verify_package(self, path: &Path, version: &Version) -> Result<()> {
        match self {
            Self::Deb => {
                let info = output(
                    Command::new("/usr/bin/dpkg-deb")
                        .arg("--show")
                        .arg("--showformat=${Package} ${Version} ${Architecture}")
                        .arg(path),
                )?;
                ensure!(
                    info == format!("quaker {version} {}", deb_arch()),
                    "DEB 包身份不匹配"
                );
            }
            Self::Rpm => {
                let info = output(
                    Command::new("/usr/bin/rpm")
                        .args(["-qp", "--qf", "%{NAME} %{VERSION} %{ARCH}"])
                        .arg(path),
                )?;
                ensure!(
                    info == format!("quaker {version} {}", env::consts::ARCH),
                    "RPM 包身份不匹配"
                );
            }
            _ => unreachable!(),
        }
        Ok(())
    }

    fn install_package(self, payload: &Path) -> Result<()> {
        let mut command = Command::new("/usr/bin/pkexec");
        command.args(["--disable-internal-agent", self.manager()]);
        match self {
            Self::Deb => command.args([
                "-y",
                "--no-remove",
                "--only-upgrade",
                "--no-install-recommends",
                "install",
            ]),
            Self::Rpm => command.args(["-y", "upgrade"]),
            _ => unreachable!(),
        };
        let result = command
            .arg(payload)
            .stdin(Stdio::null())
            .output()
            .context("无法启动系统安装授权")?;
        ensure!(
            !matches!(result.status.code(), Some(126 | 127)),
            "系统安装授权已取消、被拒绝或不可用"
        );
        ensure!(
            result.status.success(),
            "系统软件包安装失败（{}）：{}",
            result.status,
            String::from_utf8_lossy(&result.stderr)
                .trim()
                .chars()
                .take(1024)
                .collect::<String>()
        );
        Ok(())
    }
}

fn deb_arch() -> &'static str {
    match env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        _ => "unsupported",
    }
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
    fn extract_executable(&self, archive: impl Read, output: &mut File) -> Result<()> {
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
}
