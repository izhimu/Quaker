use crate::{catalog::Target, env::EnvResolver, store::Config};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::Value;
use std::{
    fs::File,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

#[derive(Deserialize)]
struct Metadata {
    workspace_root: String,
    workspace_members: Vec<String>,
    packages: Vec<Package>,
}
#[derive(Deserialize)]
struct Package {
    id: String,
    name: String,
    manifest_path: String,
    targets: Vec<Binary>,
}
#[derive(Deserialize)]
struct Binary {
    name: String,
    kind: Vec<String>,
}

pub fn discover_with_env(path: &Path, resolver: Option<&EnvResolver>) -> Result<Vec<Target>> {
    let path = crate::platform::canonicalize(path)?;
    ensure!(path.join("Cargo.toml").is_file(), "所选目录缺少 Cargo.toml");
    let mut cmd = if let Some(resolver) = resolver {
        let resolved = resolver.resolve("rust")?;
        let mut c = Command::new(resolved.executable);
        if let Some(prepend) = resolved.path_prepend
            && let Ok(merged) = resolver.merged_path(&[prepend])
        {
            c.env("PATH", merged);
        }
        c
    } else {
        Command::new("cargo")
    };
    crate::platform::configure_background_command(&mut cmd);
    let output = cmd
        .current_dir(path)
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .output()
        .context("调用 Cargo metadata")?;
    ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let metadata: Metadata = serde_json::from_slice(&output.stdout)?;
    let workspace = crate::platform::canonicalize(&metadata.workspace_root)?;
    let mut targets = Vec::new();
    for package in metadata.packages {
        if !metadata.workspace_members.contains(&package.id) {
            continue;
        }
        let manifest = crate::platform::canonicalize(&package.manifest_path)?;
        ensure!(
            manifest.starts_with(&workspace),
            "工作区成员超出根目录：{}",
            manifest.display()
        );
        for target in package
            .targets
            .into_iter()
            .filter(|t| t.kind.iter().any(|k| k == "bin"))
        {
            targets.push(Target {
                kind: "cargo",
                root: crate::catalog::utf8(&workspace)?.to_owned(),
                package: package.name.clone(),
                bin: target.name,
                manifest: crate::catalog::utf8(&manifest)?.into(),
            });
        }
    }
    Ok(targets)
}

pub fn build(config: &Config, log: &Path, resolver: &EnvResolver) -> Result<PathBuf> {
    let resolved = resolver.resolve("rust")?;
    let mut file = File::options().create(true).append(true).open(log)?;
    let mut cmd = Command::new(&resolved.executable);
    if let Some(prepend) = resolved.path_prepend
        && let Ok(merged) = resolver.merged_path(&[prepend])
    {
        cmd.env("PATH", merged);
    }
    crate::platform::configure_background_command(&mut cmd);
    let mut child = cmd
        .current_dir(&config.root)
        .args([
            "build",
            "--manifest-path",
            &config.manifest,
            "--package",
            &config.package,
            "--bin",
            &config.bin,
            "--message-format=json-render-diagnostics",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(file.try_clone()?)
        .spawn()
        .context("启动 Cargo 构建")?;
    let mut executable = None;
    let parsed = (|| -> Result<()> {
        for line in BufReader::new(child.stdout.take().unwrap()).lines() {
            let line = line?;
            let Ok(v) = serde_json::from_str::<Value>(&line) else {
                writeln!(file, "{line}")?;
                continue;
            };
            if v["reason"] == "compiler-artifact"
                && v["target"]["name"] == config.bin
                && v["manifest_path"].as_str().is_some_and(|reported| {
                    Path::new(reported) == Path::new(&config.manifest)
                        || crate::platform::canonicalize(reported).ok().as_deref()
                            == Some(Path::new(&config.manifest))
                })
                && v["target"]["kind"]
                    .as_array()
                    .is_some_and(|k| k.iter().any(|t| t == "bin"))
            {
                executable = v["executable"].as_str().map(PathBuf::from);
            }
        }
        Ok(())
    })();
    let status = child.wait()?;
    parsed?;
    ensure!(
        status.success(),
        "Cargo 构建失败（{status}），请查看构建输出"
    );
    executable
        .filter(|p| p.is_file())
        .context("Cargo 未报告所选目标的可执行产物")
}
