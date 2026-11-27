//! Discover Maven entry points from trusted sources and launch the compiled class directly.
use crate::{
    catalog::{Target, utf8},
    service::Launch,
    store::Config,
};
use anyhow::{Context, Result, ensure};
use regex::Regex;
use roxmltree::{Document, Node};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    env, fs,
    io::ErrorKind,
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    sync::LazyLock,
};

fn child_text<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    node.children()
        .find(|n| n.has_tag_name(name))?
        .text()
        .map(str::trim)
}

fn declared_modules(dir: &Path, project: Node<'_, '_>) -> Result<Vec<PathBuf>> {
    let mut modules = Vec::new();
    for item in project
        .children()
        .filter(|n| n.has_tag_name("modules"))
        .flat_map(|n| n.children())
        .filter(|n| n.has_tag_name("module"))
    {
        let path = dir.join(item.text().context("Maven module 路径为空")?.trim());
        let module = if path.file_name().is_some_and(|n| n == "pom.xml") {
            path.parent().context("无效的模块 POM")?
        } else {
            &path
        };
        modules.push(module.to_owned());
    }
    Ok(modules)
}

fn reactor(module: &Path) -> Result<PathBuf> {
    if module.join(".git").exists() {
        return Ok(module.to_owned());
    }
    let mut root = module;
    for ancestor in module.ancestors().skip(1) {
        let pom = ancestor.join("pom.xml");
        if pom.is_file() {
            let xml = fs::read_to_string(&pom)?;
            let doc = Document::parse(&xml).with_context(|| pom.display().to_string())?;
            if declared_modules(ancestor, doc.root_element())?
                .iter()
                .any(|m| m.canonicalize().ok().as_deref() == Some(root))
            {
                root = ancestor;
            }
        }
        if ancestor.join(".git").exists() {
            break;
        }
    }
    Ok(root.to_owned())
}

static PACKAGE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^\s*package\s+([\w.]+)").unwrap());
static JAVA_MAIN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bstatic\s+void\s+main\s*\(").unwrap());
static KOTLIN_MAIN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^fun\s+main\s*\(").unwrap());
static BOOT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^\s*@(?:org\.springframework\.boot\.autoconfigure\.)?SpringBootApplication\b")
        .unwrap()
});
static JVM_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"@file:JvmName\("([\w$]+)"\)"#).unwrap());

fn boot_classes(module: &Path) -> Result<BTreeSet<String>> {
    let mut classes = BTreeSet::new();
    for (folder, extension) in [("java", "java"), ("kotlin", "kt")] {
        let source = module.join("src/main").join(folder);
        if !source.is_dir() || source.canonicalize()? != source {
            continue;
        }
        let mut stack = vec![source];
        while let Some(dir) = stack.pop() {
            for entry in fs::read_dir(dir)? {
                let entry = entry?;
                let path = entry.path();
                let ty = entry.file_type()?;
                if ty.is_dir() {
                    stack.push(path);
                    continue;
                }
                if !ty.is_file() || path.extension().and_then(|e| e.to_str()) != Some(extension) {
                    continue;
                }
                let body = fs::read_to_string(&path)?;
                if !BOOT.is_match(&body) {
                    continue;
                }
                let stem = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .context("无效源码文件名")?;
                let name = if extension == "java" && JAVA_MAIN.is_match(&body) {
                    stem.to_owned()
                } else if extension == "kt" && KOTLIN_MAIN.is_match(&body) {
                    JVM_NAME
                        .captures(&body)
                        .map(|m| m[1].to_owned())
                        .unwrap_or_else(|| format!("{stem}Kt"))
                } else {
                    continue;
                };
                let class = PACKAGE
                    .captures(&body)
                    .map(|m| format!("{}.{}", &m[1], name))
                    .unwrap_or(name);
                classes.insert(class);
            }
        }
    }
    Ok(classes)
}

pub fn discover(dir: &Path, descend_modules: bool) -> Result<Vec<Target>> {
    let mut pending = vec![dir.to_owned()];
    let mut seen = HashSet::new();
    let mut targets = Vec::new();
    while let Some(module) = pending.pop() {
        if !seen.insert(module.clone()) {
            continue;
        }
        let pom = module.join("pom.xml");
        ensure!(!pom.is_symlink(), "不支持符号链接 POM：{}", pom.display());
        let xml = fs::read_to_string(&pom)?;
        let doc = Document::parse(&xml).with_context(|| pom.display().to_string())?;
        let project = doc.root_element();
        if descend_modules {
            for path in declared_modules(&module, project)? {
                let member = path
                    .canonicalize()
                    .with_context(|| format!("Maven 模块 {}", path.display()))?;
                ensure!(
                    member.starts_with(dir),
                    "Maven 模块位于所选目录之外：{}",
                    member.display()
                );
                pending.push(member);
            }
        }
        if child_text(project, "packaging") == Some("pom") {
            continue;
        }
        let mut mains = boot_classes(&module)?;
        let properties = project.children().find(|n| n.has_tag_name("properties"));
        for node in project
            .descendants()
            .filter(|n| n.has_tag_name("mainClass") || n.has_tag_name("start-class"))
        {
            let Some(mut name) = node.text().map(str::trim) else {
                continue;
            };
            if let Some(key) = name.strip_prefix("${").and_then(|v| v.strip_suffix('}')) {
                let Some(value) = properties.and_then(|p| child_text(p, key)) else {
                    continue;
                };
                name = value;
            }
            if name.split('.').all(|part| {
                !part.is_empty()
                    && part
                        .chars()
                        .all(|c| c.is_alphanumeric() || matches!(c, '_' | '$'))
            }) {
                mains.insert(name.to_owned());
            }
        }
        if mains.is_empty() {
            continue;
        }
        let root = reactor(&module)?;
        let artifact = child_text(project, "artifactId").context("POM 缺少 artifactId")?;
        for main in mains {
            targets.push(Target {
                kind: "maven",
                root: utf8(&root)?.into(),
                package: artifact.into(),
                bin: main,
                manifest: utf8(&pom)?.into(),
            });
        }
    }
    Ok(targets)
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    java_home: Option<PathBuf>,
    profile: Option<String>,
    jvm_args: Option<Vec<String>>,
    app_args: Option<Vec<String>>,
    #[serde(default)]
    env: BTreeMap<String, String>,
}
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Jdock {
    global: Settings,
    programs: BTreeMap<PathBuf, Settings>,
}

fn settings(module: &Path) -> Result<Settings> {
    let config = env::var_os("XDG_CONFIG_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|p| PathBuf::from(p).join(".config")))
        .context("缺少配置目录")?
        .join("jdock/config.toml");
    let text = match fs::read_to_string(&config) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Settings::default()),
        result => result.with_context(|| config.display().to_string())?,
    };
    // TOML diagnostics can contain environment values. Keep those out of IPC and logs.
    let mut cfg: Jdock =
        toml::from_str(&text).map_err(|_| anyhow::anyhow!("无法解析 {}", config.display()))?;
    let mut global = cfg.global;
    if let Some(local) = cfg.programs.remove(module) {
        global.java_home = local.java_home.or(global.java_home);
        global.profile = local.profile.or(global.profile);
        global.jvm_args = local.jvm_args.or(global.jvm_args);
        global.app_args = local.app_args.or(global.app_args);
        global.env.extend(local.env);
    }
    global.validate()?;
    Ok(global)
}

impl Settings {
    fn validate(&self) -> Result<()> {
        ensure!(
            !self.env.contains_key("JAVA_HOME"),
            "请通过 JDock java_home 设置 JDK"
        );
        ensure!(
            self.profile
                .as_ref()
                .is_none_or(|p| !p.trim().is_empty() && !p.contains(['\0', '\r', '\n'])),
            "无效的 JDock profile"
        );
        ensure!(
            self.app_args.iter().flatten().all(|s| !s.contains('\0')),
            "JDock 应用参数包含 NUL"
        );
        let mut args = self.jvm_args.iter().flatten();
        while let Some(arg) = args.next() {
            let option = arg.split('=').next().unwrap_or(arg);
            ensure!(
                arg.starts_with('-')
                    && !arg.contains('\0')
                    && !matches!(
                        option,
                        "-jar"
                            | "-cp"
                            | "-classpath"
                            | "--class-path"
                            | "-m"
                            | "--module"
                            | "--source"
                            | "--dry-run"
                            | "-version"
                            | "--version"
                            | "-help"
                            | "--help"
                            | "-h"
                            | "-?"
                            | "-X"
                            | "-Dspring.profiles.active"
                    ),
                "JDock jvm_args 中包含改变启动入口、profile 或退出 JVM 的参数"
            );
            if matches!(
                arg.as_str(),
                "--add-opens"
                    | "--add-exports"
                    | "--add-reads"
                    | "--add-modules"
                    | "--limit-modules"
                    | "--patch-module"
                    | "--module-path"
                    | "-p"
                    | "--upgrade-module-path"
                    | "--enable-native-access"
            ) {
                ensure!(
                    args.next()
                        .is_some_and(|v| !v.is_empty() && !v.starts_with('-') && !v.contains('\0')),
                    "JDock JVM 参数缺少有效值"
                );
            }
        }
        Ok(())
    }
}

const JAVA_OPENS: &[&str] = &[
    "java.lang",
    "java.lang.reflect",
    "java.lang.invoke",
    "java.math",
    "sun.net.util",
    "java.io",
    "java.net",
    "java.nio",
    "java.security",
    "java.text",
    "java.time",
    "java.util",
    "java.util.concurrent",
    "java.util.concurrent.atomic",
];

pub fn build(cfg: &Config, logs: &Path) -> Result<Launch> {
    let root = Path::new(&cfg.root);
    let module = Path::new(&cfg.manifest)
        .parent()
        .context("缺少 Maven 模块路径")?;
    ensure!(
        discover(module, false)?
            .iter()
            .any(|t| t.root == cfg.root && t.bin == cfg.bin && t.package == cfg.package),
        "Maven 模块或主类已变更，请重新导入"
    );
    let mut opts = settings(module)?;
    let args = if cfg.args_source == "default" {
        opts.app_args.take().unwrap_or_default()
    } else {
        cfg.args.clone()
    };
    let profile = args
        .iter()
        .rev()
        .find_map(|a| a.strip_prefix("--spring.profiles.active="))
        .or(opts.profile.as_deref())
        .unwrap_or("dev");
    let java_home = opts
        .java_home
        .or_else(|| env::var_os("JAVA_HOME").map(PathBuf::from));
    let java = if let Some(home) = java_home {
        ensure!(
            home.is_absolute() && home.join("bin/java").is_file(),
            "无效的 Java Home：{}",
            home.display()
        );
        opts.env.insert("JAVA_HOME".into(), utf8(&home)?.into());
        home.join("bin/java")
    } else {
        PathBuf::from("java")
    };
    for (key, value) in &opts.env {
        ensure!(
            !key.is_empty() && !key.contains(['=', '\0']) && !value.contains('\0'),
            "无效的 JDock 环境变量"
        );
    }
    let wrapper = root.join("mvnw");
    let mut mvn = Command::new(if wrapper.is_file() {
        wrapper
    } else {
        "mvn".into()
    });
    let output = fs::File::create(logs.join("build"))?;
    mvn.current_dir(root)
        .envs(&opts.env)
        .stdin(Stdio::null())
        .stdout(output.try_clone()?)
        .stderr(output)
        .args(["-B", "-DskipTests"]);
    if module != root {
        mvn.arg("-pl").arg(module.strip_prefix(root)?).arg("-am");
    }
    // Use JDock's reactor lock so the two tools cannot compile into the same classes concurrently.
    fs::create_dir_all(root.join("target"))?;
    let lock = fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(root.join("target/.jdock.lock"))?;
    lock.try_lock().context("Maven 工作区正在构建")?;
    let status = mvn
        .arg(format!("-Dprofiles.active={profile}"))
        .args([
            "compile",
            "dependency:build-classpath",
            "-DincludeScope=runtime",
            "-Dmdep.outputFile=target/quaker-classpath.txt",
            "-Dmdep.regenerateFile=true",
        ])
        .status()
        .context("调用 Maven 或项目 mvnw")?;
    ensure!(
        status.success(),
        "Maven 编译失败（{status}），请查看构建输出"
    );
    let classes = module.join("target/classes");
    let main = PathBuf::from(cfg.bin.replace('.', "/")).with_extension("class");
    ensure!(
        main.components().all(|c| matches!(c, Component::Normal(_)))
            && classes.join(&main).is_file(),
        "未编译出主类 {}，请检查模块的 mainClass",
        cfg.bin
    );
    let deps = fs::read_to_string(module.join("target/quaker-classpath.txt"))
        .context("读取 Maven 运行时 classpath")?;
    let cp = env::join_paths(
        std::iter::once(classes)
            .chain(env::split_paths(deps.trim()).filter(|p| !p.as_os_str().is_empty())),
    )?;
    let mut argv: Vec<String> = JAVA_OPENS
        .iter()
        .map(|p| format!("--add-opens=java.base/{p}=ALL-UNNAMED"))
        .collect();
    argv.extend(opts.jvm_args.unwrap_or_default());
    argv.extend([
        format!("-Dspring.profiles.active={profile}"),
        "-cp".into(),
        cp.into_string()
            .map_err(|_| anyhow::anyhow!("classpath 需要 UTF-8"))?,
        cfg.bin.clone(),
    ]);
    argv.extend(args);
    Ok(Launch {
        executable: java,
        args: argv,
        cwd: root.to_owned(),
        env: opts.env,
    })
}
