//! Discover Maven entry points from trusted sources and launch the compiled class directly.
use crate::{
    catalog::{Target, utf8},
    env::EnvResolver,
    service::Launch,
    store::Config,
};
use anyhow::{Context, Result, ensure};
use regex::Regex;
use roxmltree::{Document, Node};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    env, fs,
    io::{ErrorKind, Write},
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
                .any(|m| crate::platform::canonicalize(m).ok().as_deref() == Some(root))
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
        if !source.is_dir() || crate::platform::canonicalize(&source)? != source {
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
                let member = crate::platform::canonicalize(&path)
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

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Runner {
    #[default]
    Auto,
    Mvnd,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum KotlinMode {
    Project,
    On,
    Off,
}

impl KotlinMode {
    fn argument(self, property: &str) -> Option<String> {
        match self {
            Self::Project => None,
            Self::On => Some(format!("-D{property}=true")),
            Self::Off => Some(format!("-D{property}=false")),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct BuildPreferences {
    pub runner: Option<Runner>,
    pub kotlin_incremental: Option<KotlinMode>,
    pub kotlin_daemon: Option<KotlinMode>,
    pub java_home: Option<PathBuf>,
    pub profile: Option<String>,
    pub env_keys: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct BuildPreferencesView {
    pub global: BuildPreferences,
    pub local: BuildPreferences,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "setting", content = "value", rename_all = "snake_case")]
pub enum BuildChange {
    Runner(Option<Runner>),
    KotlinIncremental(Option<KotlinMode>),
    KotlinDaemon(Option<KotlinMode>),
    JavaHome(Option<PathBuf>),
    Profile(Option<String>),
    Env { key: String, value: Option<String> },
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    runner: Option<Runner>,
    kotlin_incremental: Option<KotlinMode>,
    kotlin_daemon: Option<KotlinMode>,
    java_home: Option<PathBuf>,
    profile: Option<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
}
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct MavenSettings {
    global: Settings,
    programs: BTreeMap<PathBuf, Settings>,
}

impl MavenSettings {
    pub(crate) fn load() -> Result<Self> {
        let config = crate::platform::config_dir()?.join("maven.toml");
        let text = match fs::read_to_string(&config) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            result => result.with_context(|| config.display().to_string())?,
        };
        // TOML diagnostics may contain environment values.
        toml::from_str(&text).map_err(|_| anyhow::anyhow!("无法解析 {}", config.display()))
    }

    pub(crate) fn runner(&self, module: &Path) -> Runner {
        self.programs
            .get(module)
            .and_then(|p| p.runner)
            .or(self.global.runner)
            .unwrap_or_default()
    }

    pub(crate) fn has_java_home(&self, module: &Path) -> bool {
        self.global.java_home.is_some()
            || self
                .programs
                .get(module)
                .is_some_and(|p| p.java_home.is_some())
    }

    pub(crate) fn required_tool(&self, module: &Path, root: &Path) -> Option<&'static str> {
        match self.runner(module) {
            Runner::Mvnd => Some("mvnd"),
            Runner::Auto if wrapper(root).is_file() => None,
            Runner::Auto => Some("maven"),
        }
    }

    fn into_settings(mut self, module: &Path) -> Result<Settings> {
        if let Some(local) = self.programs.remove(module) {
            self.global.kotlin_incremental =
                local.kotlin_incremental.or(self.global.kotlin_incremental);
            self.global.kotlin_daemon = local.kotlin_daemon.or(self.global.kotlin_daemon);
            self.global.java_home = local.java_home.or(self.global.java_home);
            self.global.profile = local.profile.or(self.global.profile);
            self.global.env.extend(local.env);
        }
        self.global.validate()?;
        Ok(self.global)
    }
}

impl Settings {
    fn preferences(&self) -> BuildPreferences {
        BuildPreferences {
            runner: self.runner,
            kotlin_incremental: self.kotlin_incremental,
            kotlin_daemon: self.kotlin_daemon,
            java_home: self.java_home.clone(),
            profile: self.profile.clone(),
            env_keys: self.env.keys().cloned().collect(),
        }
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            !self.env.contains_key("JAVA_HOME"),
            "请使用 JDK 路径设置 JAVA_HOME"
        );
        ensure!(
            self.profile
                .as_ref()
                .is_none_or(|p| !p.trim().is_empty() && !p.contains(['\0', '\r', '\n'])),
            "无效的 Maven 应用 profile"
        );
        Ok(())
    }
}

impl MavenSettings {
    pub(crate) fn view(&self, module: Option<&Path>) -> BuildPreferencesView {
        BuildPreferencesView {
            global: self.global.preferences(),
            local: module
                .and_then(|m| self.programs.get(m))
                .map(Settings::preferences)
                .unwrap_or_default(),
        }
    }
}

pub(crate) fn update_preferences(
    module: Option<&Path>,
    change: BuildChange,
) -> Result<BuildPreferencesView> {
    let dir = crate::platform::config_dir()?;
    fs::create_dir_all(&dir)?;
    let lock = fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("maven.toml.lock"))?;
    lock.lock()?;
    let config = dir.join("maven.toml");
    let original = match fs::read_to_string(&config) {
        Err(e) if e.kind() == ErrorKind::NotFound => String::new(),
        text => text?,
    };
    let mut document = original
        .parse::<toml_edit::DocumentMut>()
        .map_err(|_| anyhow::anyhow!("无法解析 {}", config.display()))?;
    let create_table = || toml_edit::Item::Table(toml_edit::Table::new());
    let table = match module {
        Some(path) => document
            .entry("programs")
            .or_insert_with(create_table)
            .as_table_like_mut()
            .context("maven.toml 的 programs 应为表")?
            .entry(utf8(path)?)
            .or_insert_with(create_table),
        None => document.entry("global").or_insert_with(create_table),
    }
    .as_table_like_mut()
    .context("Maven 配置项应为表")?;
    if let BuildChange::Env { key, value } = change {
        ensure!(
            !key.is_empty() && !key.contains(['=', '\0']),
            "环境变量名不能为空或包含等号、空字符"
        );
        if let Some(value) = value {
            ensure!(key != "JAVA_HOME", "请使用 JDK 路径设置 JAVA_HOME");
            ensure!(!value.contains('\0'), "环境变量值不能包含空字符");
            let env = table
                .entry("env")
                .or_insert_with(create_table)
                .as_table_like_mut()
                .context("env 应为表")?;
            env.insert(&key, toml_edit::value(value));
        } else if let Some(env) = table.get_mut("env") {
            env.as_table_like_mut().context("env 应为表")?.remove(&key);
        }
    } else {
        match &change {
            BuildChange::JavaHome(Some(path)) => {
                let java = if cfg!(windows) { "java.exe" } else { "java" };
                ensure!(
                    path.is_absolute() && path.join("bin").join(java).is_file(),
                    "请选择包含 bin/java 的 JDK 绝对路径"
                );
            }
            BuildChange::Profile(Some(profile)) => ensure!(
                !profile.trim().is_empty() && !profile.contains(['\0', '\r', '\n']),
                "无效的 Maven 应用 profile"
            ),
            _ => {}
        }
        let patch = serde_json::to_value(change)?;
        let key = patch["setting"].as_str().context("缺少构建设置名称")?;
        if let Some(value) = patch["value"].as_str() {
            table.insert(key, toml_edit::value(value));
        } else {
            table.remove(key);
        }
    }
    let text = document.to_string();
    let settings: MavenSettings =
        toml::from_str(&text).map_err(|_| anyhow::anyhow!("无法解析 {}", config.display()))?;
    let mut temp = tempfile::NamedTempFile::new_in(&dir)?;
    temp.write_all(text.as_bytes())?;
    temp.persist(&config)?;
    Ok(settings.view(module))
}

pub fn validate_jvm_args(values: &[String]) -> Result<()> {
    let mut args = values.iter();
    while let Some(arg) = args.next() {
        let option = arg.split('=').next().unwrap_or(arg);
        ensure!(
            arg.starts_with('-')
                && !arg.contains('\0')
                && !(arg.starts_with("--") && option.contains(char::is_whitespace))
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
            "无效的 JVM 参数；请按 argv 项填写，启动入口和应用 profile 由 Quaker 管理"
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
                args.next().is_some_and(|v| !v.trim().is_empty()
                    && !v.starts_with(['-', '@'])
                    && !v.contains('\0')),
                "JVM 参数缺少有效值"
            );
        }
    }
    Ok(())
}

fn wrapper(root: &Path) -> PathBuf {
    root.join(if cfg!(windows) { "mvnw.cmd" } else { "mvnw" })
}

pub fn build(
    cfg: &Config,
    logs: &Path,
    resolver: &EnvResolver,
    extra_env: &BTreeMap<String, String>,
) -> Result<Launch> {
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
    let settings = MavenSettings::load()?;
    let tool = settings.required_tool(module, root);
    let mut opts = settings.into_settings(module)?;
    let cfg_env = crate::store::env_entries_to_map(&cfg.env);
    let profile = extra_env
        .get("SPRING_PROFILES_ACTIVE")
        .map(String::as_str)
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            cfg.args
                .iter()
                .rev()
                .find_map(|a| a.strip_prefix("--spring.profiles.active="))
        })
        .or_else(|| {
            cfg_env
                .get("SPRING_PROFILES_ACTIVE")
                .map(String::as_str)
                .filter(|s| !s.trim().is_empty())
        })
        .or(opts.profile.as_deref())
        .unwrap_or("dev")
        .to_owned();
    opts.env.extend(cfg_env);
    opts.env.extend(extra_env.clone());
    let mut path_prepends = Vec::new();
    let java_home = opts
        .java_home
        .or_else(|| env::var_os("JAVA_HOME").map(PathBuf::from));
    let java_name = if cfg!(windows) { "java.exe" } else { "java" };
    let java = if let Some(home) = java_home {
        ensure!(
            home.is_absolute() && home.join("bin").join(java_name).is_file(),
            "无效的 Java Home：{}",
            home.display()
        );
        opts.env.insert("JAVA_HOME".into(), utf8(&home)?.into());
        path_prepends.push(home.join("bin"));
        home.join("bin").join(java_name)
    } else {
        let resolved = resolver.resolve("jdk")?;
        opts.env.extend(resolved.env_vars);
        if let Some(dir) = resolved.path_prepend {
            path_prepends.push(dir);
        }
        resolved.executable
    };
    for (key, value) in &opts.env {
        ensure!(
            !key.is_empty() && !key.contains(['=', '\0']) && !value.contains('\0'),
            "无效的 Maven 环境变量"
        );
    }
    let mvn_program = if let Some(tool) = tool {
        let resolved = match (tool, opts.env.get("JAVA_HOME")) {
            ("maven", Some(home)) => resolver.resolve_maven(Path::new(home))?,
            _ => resolver.resolve(tool)?,
        };
        if let Some(dir) = resolved.path_prepend {
            path_prepends.push(dir);
        }
        resolved.executable
    } else {
        wrapper(root)
    };
    let mut mvn = Command::new(&mvn_program);
    crate::platform::configure_background_command(&mut mvn);
    if tool == Some("mvnd") {
        mvn.arg("-T1");
    }
    for (mode, property) in [
        (opts.kotlin_incremental, "kotlin.compiler.incremental"),
        (opts.kotlin_daemon, "kotlin.compiler.daemon"),
    ] {
        if let Some(arg) = mode.and_then(|mode| mode.argument(property)) {
            mvn.arg(arg);
        }
    }
    if !opts.env.contains_key("PATH")
        && let Ok(merged) = resolver.merged_path(&path_prepends)
    {
        mvn.env("PATH", merged);
    }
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
    // Protect reactor output from concurrent Quaker builds across backend processes.
    fs::create_dir_all(root.join("target"))?;
    let lock = fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(root.join("target/.quaker-maven.lock"))?;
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
        .with_context(|| format!("调用 Maven 构建程序 {}", mvn_program.display()))?;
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
    let mut argv = cfg.jvm_args.clone();
    argv.extend([
        format!("-Dspring.profiles.active={profile}"),
        "-cp".into(),
        cp.into_string()
            .map_err(|_| anyhow::anyhow!("classpath 需要 UTF-8"))?,
        cfg.bin.clone(),
    ]);
    argv.extend(cfg.args.iter().cloned());
    Ok(Launch {
        executable: java,
        args: argv,
        cwd: root.to_owned(),
        env: opts.env,
    })
}
