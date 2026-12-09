use crate::{
    catalog::{Target, children, local_manifest, utf8},
    env::{EnvResolver, probe::find_in_dir, toolchain_missing},
    service::Launch,
};
use anyhow::{Context, Result, ensure};
use globset::GlobBuilder;
use serde::Deserialize;
use std::{collections::BTreeMap, fs, path::Path};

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
    for (bin, script) in &package.scripts {
        let family = bin.split(':').next().unwrap_or(bin);
        if (matches!(family, "dev" | "serve" | "start" | "preview")
            || bin.ends_with(":dev")
            || bin.ends_with(":preview"))
            && script.as_str().is_some_and(|s| !s.trim().is_empty())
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

pub fn detect_manager(dir: &Path) -> Result<&'static str> {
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
            ("pnpm-workspace.yaml", "pnpm"),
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
    Ok(manager)
}

pub fn has_node_modules(dir: &Path) -> bool {
    for ancestor in dir.ancestors() {
        if ancestor.join("node_modules").is_dir() {
            return true;
        }
        if ancestor.join(".git").exists() {
            break;
        }
    }
    false
}

pub fn command(
    cfg: &crate::store::Config,
    resolver: &EnvResolver,
    extra_env: &BTreeMap<String, String>,
) -> Result<Launch> {
    let dir = Path::new(&cfg.root);
    ensure!(
        node(dir)?.iter().any(|t| t.bin == cfg.bin),
        "启动脚本已移除：{}",
        cfg.bin
    );
    let manager = detect_manager(dir)?;
    let node_env = resolver.resolve("node")?;
    let mut prepends = Vec::new();
    if let Some(dir) = node_env.path_prepend {
        prepends.push(dir);
    }

    let executable = if manager == "npm" {
        let node_dir = node_env
            .executable
            .parent()
            .context("无效的 Node 可执行路径")?;
        find_in_dir(node_dir, &["npm"]).ok_or_else(|| {
            toolchain_missing("node", "Node.js", "未在 Node 安装目录找到 npm")
        })?
    } else {
        let mgr_env = resolver.resolve(manager)?;
        if let Some(dir) = mgr_env.path_prepend {
            prepends.push(dir);
        }
        mgr_env.executable
    };

    let mut args = vec!["run".into(), cfg.bin.clone()];
    if manager == "npm" {
        args.push("--".into());
    }
    let path = resolver
        .merged_path(&prepends)?
        .into_string()
        .map_err(|_| anyhow::anyhow!("PATH 需要有效的 UTF-8"))?;
    let mut plan = Launch::module(cfg, executable, args)?;
    plan.env.insert("PATH".into(), path);
    plan.env.extend(crate::store::env_entries_to_map(&cfg.env));
    plan.env.extend(extra_env.clone());
    Ok(plan)
}

#[derive(Deserialize)]
struct PnpmWorkspace {
    #[serde(default)]
    packages: Vec<String>,
}

fn workspace_patterns(dir: &Path) -> Result<Vec<String>> {
    if local_manifest(dir, "pnpm-workspace.yaml")? {
        let ws: PnpmWorkspace = serde_yaml::from_slice(&fs::read(dir.join("pnpm-workspace.yaml"))?)
            .context("解析 pnpm-workspace.yaml")?;
        return Ok(ws.packages);
    }
    if !local_manifest(dir, "package.json")? {
        return Ok(Vec::new());
    }
    let pkg: serde_json::Value = serde_json::from_slice(&fs::read(dir.join("package.json"))?)?;
    let Some(ws) = pkg.get("workspaces") else {
        return Ok(Vec::new());
    };
    serde_json::from_value(ws.get("packages").unwrap_or(ws).clone())
        .context("解析 workspaces.packages")
}

pub fn discover(dir: &Path, include_workspace: bool) -> Result<Vec<Target>> {
    let mut targets = if local_manifest(dir, "package.json")? {
        node(dir)?
    } else {
        Vec::new()
    };
    if !include_workspace {
        return Ok(targets);
    }
    let mut patterns = Vec::new();
    for pattern in workspace_patterns(dir)? {
        let (exclude, pattern) = pattern
            .strip_prefix('!')
            .map_or((false, pattern.as_str()), |p| (true, p));
        let matcher = GlobBuilder::new(
            pattern
                .strip_prefix("./")
                .unwrap_or(pattern)
                .trim_end_matches('/'),
        )
        .literal_separator(true)
        .build()?
        .compile_matcher();
        patterns.push((exclude, matcher));
    }
    if patterns.is_empty() {
        return Ok(targets);
    }
    let mut pending = Vec::new();
    children(dir, &mut pending)?;
    while let Some(member) = pending.pop() {
        let relative = member.strip_prefix(dir)?;
        if patterns
            .iter()
            .any(|(exclude, m)| !exclude && m.is_match(relative))
            && !patterns
                .iter()
                .any(|(exclude, m)| *exclude && m.is_match(relative))
            && local_manifest(&member, "package.json")?
        {
            targets.extend(node(&member)?);
        }
        children(&member, &mut pending)?;
    }
    Ok(targets)
}
