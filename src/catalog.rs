//! Discover runnable source packages without following directory symlinks.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::{Path, PathBuf},
};

use crate::cargo;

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
    let path = path
        .canonicalize()
        .with_context(|| path.display().to_string())?;
    ensure!(path.is_dir(), "所选路径不是目录");
    Ok(path)
}

pub fn utf8(path: &Path) -> Result<&str> {
    path.to_str().context("路径需要使用 UTF-8")
}

#[derive(Deserialize)]
struct Package {
    name: Option<String>,
    #[serde(default)]
    scripts: BTreeMap<String, serde_json::Value>,
}

fn node(dir: &Path) -> Result<Vec<Target>> {
    let manifest = dir.join("package.json");
    let package: Package = serde_json::from_slice(&fs::read(&manifest)?)
        .with_context(|| manifest.display().to_string())?;
    let mut result = Vec::new();
    for bin in ["dev", "start", "serve"] {
        if package
            .scripts
            .get(bin)
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.trim().is_empty())
        {
            result.push(Target {
                kind: "node",
                root: utf8(dir)?.into(),
                package: package.name.clone().unwrap_or_else(|| {
                    dir.file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned()
                }),
                bin: bin.into(),
                manifest: utf8(&manifest)?.into(),
            });
        }
    }
    Ok(result)
}

pub fn node_command(cfg: &crate::store::Config) -> Result<(PathBuf, Vec<String>)> {
    let dir = Path::new(&cfg.root);
    ensure!(
        node(dir)?.iter().any(|t| t.bin == cfg.bin),
        "启动脚本已移除：{}",
        cfg.bin
    );
    let mut manager = "npm";
    for ancestor in dir.ancestors() {
        let manifest = ancestor.join("package.json");
        if manifest.is_file() {
            let pkg: serde_json::Value = serde_json::from_slice(&fs::read(&manifest)?)?;
            if let Some(spec) = pkg["packageManager"].as_str() {
                manager = match spec.split('@').next() {
                    Some("pnpm") => "pnpm",
                    Some("yarn") => "yarn",
                    Some("npm") => "npm",
                    _ => anyhow::bail!("不支持的包管理器：{spec}"),
                };
                break;
            }
        }
        let lock = [
            ("pnpm-lock.yaml", "pnpm"),
            ("yarn.lock", "yarn"),
            ("package-lock.json", "npm"),
            ("npm-shrinkwrap.json", "npm"),
        ]
        .into_iter()
        .find(|(file, _)| ancestor.join(file).is_file());
        if let Some((_, name)) = lock {
            manager = name;
            break;
        }
        if ancestor.join(".git").exists() {
            break;
        }
    }
    let mut args = vec!["run".into(), cfg.bin.clone()];
    if manager == "npm" {
        args.push("--".into());
    }
    Ok((PathBuf::from(manager), args))
}

fn local_manifest(dir: &Path, name: &str) -> Result<bool> {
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

fn children(dir: &Path, pending: &mut Vec<PathBuf>) -> Result<()> {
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
        found.read(&dir.join("package.json"), recursive, || {
            if local_manifest(&dir, "package.json")? {
                node(&dir)
            } else {
                Ok(Vec::new())
            }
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
