use crate::{
    catalog::{Target, children, local_manifest, utf8},
    env::{EnvResolver, probe::find_in_dir, toolchain_missing},
    service::Launch,
};
use anyhow::{Context, Result, ensure};
use globset::GlobBuilder;
use regex::Regex;
use serde::Deserialize;
use std::{collections::BTreeMap, fs, path::Path, sync::LazyLock};

#[derive(Deserialize)]
struct Package {
    name: Option<String>,
    #[serde(default)]
    scripts: BTreeMap<String, serde_json::Value>,
}

static FRAMEWORK_SERVER_CMD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?x)
        (?:^|[;&|\s])
        (?:npx\s+|pnpx\s+|bunx\s+)?
        (?:
            next\s+(?:dev|start)\b
          | nux[ti]\s+(?:dev|preview)\b
          | astro\s+(?:dev|preview)\b
          | (?:remix\s+vite:dev|react-router\s+dev|svelte-kit\s+dev)\b
          | nest\s+start\b
          | wrangler\s+(?:pages\s+)?dev\b
          | storybook\s+dev\b
          | vitepress\s+(?:dev|preview)\b
          | docusaurus\s+(?:start|serve)\b
          | (?:rsbuild|rspack|umi|electron-vite)\s+(?:dev|preview)\b
          | (?:cargo\s+)?tauri\s+dev\b
          | tsx\s+watch\b
          | ts-node-dev\b
          | nodemon\b
          | bun\s+(?:run\s+)?--(?:watch|hot)\b
          | node\s+--watch\b
        )",
    )
    .unwrap()
});

fn is_vite_server_cmd(cmd: &str) -> bool {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?:^|[;&|\s])(?:npx\s+|pnpx\s+|bunx\s+)?vite(?:\s+([^\s;&|]+))?").unwrap()
    });
    RE.captures_iter(cmd)
        .any(|caps| match caps.get(1).map(|m| m.as_str()) {
            None => true,
            Some(arg) if arg.starts_with('-') => true,
            Some("dev" | "serve" | "preview") => true,
            Some("build" | "optimize") => false,
            Some(_) => false,
        })
}

fn is_lifecycle_or_non_service_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "install"
            | "preinstall"
            | "postinstall"
            | "prepare"
            | "prepublish"
            | "prepublishonly"
            | "prepack"
            | "postpack"
            | "version"
            | "postversion"
            | "dependencies"
    ) {
        return true;
    }
    for prefix in ["pre", "post"] {
        if let Some(rest) = lower.strip_prefix(prefix)
            && matches!(
                rest,
                "build" | "test" | "start" | "dev" | "serve" | "lint" | "check" | "deploy"
            )
        {
            return true;
        }
    }
    lower.split([':', '-', '_', '.']).any(|seg| {
        matches!(
            seg,
            "build"
                | "compile"
                | "bundle"
                | "typecheck"
                | "tsc"
                | "lint"
                | "eslint"
                | "oxlint"
                | "biome"
                | "format"
                | "fmt"
                | "prettier"
                | "test"
                | "vitest"
                | "jest"
                | "playwright"
                | "cypress"
                | "e2e"
                | "coverage"
                | "clean"
                | "release"
                | "publish"
                | "deploy"
                | "codegen"
                | "generate"
                | "gen"
                | "migrate"
                | "seed"
                | "check"
                | "ci"
        )
    })
}

pub fn is_runnable_script(bin: &str, script_cmd: &str) -> bool {
    let cmd = script_cmd.trim();
    if cmd.is_empty() {
        return false;
    }
    let family = bin.split(':').next().unwrap_or(bin);
    if matches!(
        family,
        "dev" | "develop" | "serve" | "server" | "start" | "preview" | "storybook"
    ) || matches!(bin, "watch" | "playground")
        || bin.ends_with(":dev")
        || bin.ends_with(":serve")
        || bin.ends_with(":start")
        || bin.ends_with(":preview")
        || bin.ends_with(":watch")
        || bin.ends_with("-dev")
        || bin.ends_with("-serve")
        || bin.ends_with("-preview")
    {
        return true;
    }

    if is_lifecycle_or_non_service_name(bin) {
        return false;
    }

    FRAMEWORK_SERVER_CMD_RE.is_match(cmd) || is_vite_server_cmd(cmd)
}

fn node(dir: &Path) -> Result<Vec<Target>> {
    let manifest = dir.join("package.json");
    let package: Package = serde_json::from_slice(&fs::read(&manifest)?)
        .with_context(|| manifest.display().to_string())?;
    let mut result = Vec::new();
    for (bin, script) in &package.scripts {
        if let Some(cmd) = script.as_str()
            && is_runnable_script(bin, cmd)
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
                let raw_name = spec
                    .trim()
                    .trim_start_matches('^')
                    .split('@')
                    .next()
                    .unwrap_or("");
                manager = match raw_name {
                    "bun" => "bun",
                    "pnpm" => "pnpm",
                    "yarn" => "yarn",
                    "npm" => "npm",
                    _ => anyhow::bail!("不支持的包管理器：{spec}"),
                };
                break;
            }
        }
        let lock = [
            ("bun.lock", "bun"),
            ("bun.lockb", "bun"),
            ("pnpm-lock.yaml", "pnpm"),
            ("pnpm-workspace.yaml", "pnpm"),
            ("yarn.lock", "yarn"),
            (".yarnrc.yml", "yarn"),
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
        if ancestor.join("node_modules").is_dir()
            || ancestor.join(".pnp.cjs").is_file()
            || ancestor.join(".pnp.js").is_file()
        {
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
    let mut prepends = Vec::new();

    let executable = if manager == "bun" {
        let bun_env = resolver.resolve("bun")?;
        if let Some(d) = bun_env.path_prepend {
            prepends.push(d);
        }
        // Append Node.js bin dir after Bun if installed so hybrid scripts shelling out to `node` work too.
        if let Ok(node_env) = resolver.resolve("node")
            && let Some(d) = node_env.path_prepend
            && !prepends.contains(&d)
        {
            prepends.push(d);
        }
        bun_env.executable
    } else {
        let node_env = resolver.resolve("node")?;
        if let Some(d) = node_env.path_prepend {
            prepends.push(d);
        }
        if manager == "npm" {
            let node_dir = node_env
                .executable
                .parent()
                .context("无效的 Node 可执行路径")?;
            find_in_dir(node_dir, &["npm"]).ok_or_else(|| {
                toolchain_missing("node", "Node.js", "未在 Node 安装目录找到 npm")
            })?
        } else {
            let mgr_env = resolver.resolve(manager)?;
            if let Some(d) = mgr_env.path_prepend
                && !prepends.contains(&d)
            {
                prepends.push(d);
            }
            mgr_env.executable
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn detects_bun_corepack_and_yarn_pnp_layouts() {
        let root = std::env::temp_dir().join(format!("quaker-node-mgr-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();

        fs::write(
            root.join("package.json"),
            r#"{"name":"bun-app","packageManager":"bun@1.2.4"}"#,
        )
        .unwrap();
        assert_eq!(detect_manager(&root).unwrap(), "bun");

        fs::write(
            root.join("package.json"),
            r#"{"name":"pnpm-app","packageManager":"^pnpm@9.15.0"}"#,
        )
        .unwrap();
        assert_eq!(detect_manager(&root).unwrap(), "pnpm");

        fs::write(root.join("package.json"), r#"{"name":"lock-app"}"#).unwrap();
        fs::write(root.join("bun.lock"), "{}").unwrap();
        assert_eq!(detect_manager(&root).unwrap(), "bun");

        assert!(!has_node_modules(&root));
        fs::write(root.join(".pnp.cjs"), "// yarn berry pnp").unwrap();
        assert!(has_node_modules(&root));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn recognizes_fullstack_js_framework_scripts_and_skips_build_lint_test() {
        assert!(is_runnable_script("dev", "vite"));
        assert!(is_runnable_script("dev:test", "node server.js"));
        assert!(is_runnable_script("start:debug", "nest start --debug --watch"));
        assert!(is_runnable_script("web", "next dev --turbopack"));
        assert!(is_runnable_script("ssr", "nuxi dev"));
        assert!(is_runnable_script("worker", "wrangler dev"));
        assert!(is_runnable_script("api", "tsx watch src/index.ts"));
        assert!(is_runnable_script("edge", "bun --hot src/server.ts"));
        assert!(is_runnable_script("desktop", "electron-vite dev"));
        assert!(is_runnable_script("tauri:dev", "tauri dev"));
        assert!(is_runnable_script("storybook", "storybook dev -p 6006"));
        assert!(is_runnable_script("ui", "vite --port 3000"));

        assert!(!is_runnable_script("build", "vite build"));
        assert!(!is_runnable_script("web:build", "next build"));
        assert!(!is_runnable_script("lint", "eslint ."));
        assert!(!is_runnable_script("typecheck", "tsc --noEmit"));
        assert!(!is_runnable_script("test", "vitest"));
        assert!(!is_runnable_script("postinstall", "prisma generate"));
        assert!(!is_runnable_script("prestart", "npm run build"));
    }
}
