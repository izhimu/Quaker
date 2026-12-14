//! Atomic private file & directory persistence (`0600`/`0700`) and verbatim-clean path canonicalization.

use anyhow::{Context, Result, ensure};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

#[cfg(windows)]
pub use dunce::canonicalize;
#[cfg(not(windows))]
pub use std::fs::canonicalize;

pub fn clean_canonicalize(path: &Path) -> std::io::Result<PathBuf> {
    canonicalize(path)
}

pub fn private_dir(path: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    builder.mode(0o700);
    builder.recursive(true).create(path)?;
    let meta = fs::symlink_metadata(path)?;
    ensure!(meta.is_dir(), "不是目录 {}", path.display());
    #[cfg(unix)]
    {
        // SAFETY: geteuid has no preconditions.
        ensure!(
            meta.uid() == unsafe { libc::geteuid() },
            "不安全的目录 {}",
            path.display()
        );
        if meta.mode() & 0o7777 != 0o700 {
            fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(())
}

pub fn write_private_file(path: &Path, content: &str) -> Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .with_context(|| format!("无法创建目录 {}", parent.display()))?;
    #[cfg(unix)]
    {
        let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
    }

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("quaker.cfg");
    let tmp_path = parent.join(format!(".{file_name}.{}.tmp", uuid::Uuid::new_v4()));

    let mut open_opts = fs::OpenOptions::new();
    open_opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open_opts.mode(0o600);
    }

    let write_res = (|| -> Result<()> {
        let mut tmp_file = open_opts
            .open(&tmp_path)
            .with_context(|| format!("无法创建临时文件 {}", tmp_path.display()))?;
        tmp_file
            .write_all(content.as_bytes())
            .with_context(|| format!("无法写入临时文件 {}", tmp_path.display()))?;
        tmp_file.sync_all()?;
        drop(tmp_file);
        fs::rename(&tmp_path, path)
            .with_context(|| format!("无法原子更新 {}", path.display()))?;
        #[cfg(unix)]
        {
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
        }
        Ok(())
    })();

    if write_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    write_res
}
