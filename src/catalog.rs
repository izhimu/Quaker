//! Discover runnable source packages without following directory symlinks.
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};

use crate::{cargo, maven, node};

pub struct Target {
    pub kind: &'static str,
    pub root: String,
    pub package: String,
    pub bin: String,
    pub manifest: String,
}

impl Target {
    pub fn directory(&self) -> &Path {
        Path::new(&self.manifest)
            .parent()
            .expect("absolute manifest")
    }
}

pub fn directory(path: &Path) -> Result<PathBuf> {
    ensure!(path.is_absolute(), "请选择绝对目录路径");
    let path = crate::platform::canonicalize(path)
        .with_context(|| path.display().to_string())?;
    ensure!(path.is_dir(), "所选路径不是目录");
    Ok(path)
}

pub fn utf8(path: &Path) -> Result<&str> {
    path.to_str().context("路径需要使用 UTF-8")
}

pub(crate) fn local_manifest(dir: &Path, name: &str) -> Result<bool> {
    match fs::symlink_metadata(dir.join(name)) {
        Ok(metadata) => Ok(metadata.is_file()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

#[derive(Serialize)]
pub struct Warning {
    pub path: PathBuf,
    pub message: String,
}

pub struct Discovery {
    pub targets: Vec<Target>,
    pub warnings: Vec<Warning>,
}

impl Discovery {
    fn read(
        &mut self,
        path: &Path,
        recursive: bool,
        load: impl FnOnce() -> Result<Vec<Target>>,
    ) -> Result<()> {
        match load() {
            Ok(targets) => self.targets.extend(targets),
            Err(e) if recursive => self.warnings.push(Warning {
                path: path.to_owned(),
                message: format!("{e:#}"),
            }),
            Err(e) => return Err(e),
        }
        Ok(())
    }
}

pub(crate) fn children(dir: &Path, pending: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with('.')
            && !matches!(
                name.as_ref(),
                "target" | "node_modules" | "dist" | "build" | "out" | "vendor" | "coverage"
            )
            && entry.file_type()?.is_dir()
        {
            pending.push(entry.path());
        }
    }
    Ok(())
}

pub fn discover(root: &Path, recursive: bool) -> Result<Discovery> {
    let mut pending = vec![root.to_owned()];
    let mut seen = HashSet::new();
    let mut found = Discovery {
        targets: Vec::new(),
        warnings: Vec::new(),
    };
    while let Some(dir) = pending.pop() {
        if !seen.contains(&dir) {
            found.read(&dir.join("Cargo.toml"), recursive, || {
                if !local_manifest(&dir, "Cargo.toml")? {
                    return Ok(Vec::new());
                }
                let members = cargo::discover(&dir)?
                    .into_iter()
                    .filter(|t| t.directory().starts_with(root))
                    .collect::<Vec<_>>();
                seen.extend(members.iter().map(|t| t.directory().to_owned()));
                Ok(members)
            })?;
        }
        found.read(&dir.join("pom.xml"), recursive, || {
            if local_manifest(&dir, "pom.xml")? {
                maven::discover(&dir, !recursive)
            } else {
                Ok(Vec::new())
            }
        })?;
        found.read(&dir.join("package.json"), recursive, || {
            node::discover(&dir, !recursive)
        })?;
        if recursive && let Err(e) = children(&dir, &mut pending) {
            found.warnings.push(Warning {
                path: dir,
                message: format!("{e:#}"),
            });
        }
    }
    found
        .targets
        .sort_by(|a, b| (&a.manifest, &a.bin).cmp(&(&b.manifest, &b.bin)));
    found
        .targets
        .dedup_by(|a, b| a.manifest == b.manifest && a.bin == b.bin);
    found.warnings.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(found)
}
