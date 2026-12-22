//! Discover Gradle (Groovy & Kotlin DSL, single & multi-project) JVM entry points
//! and launch the compiled application directly via `java` without orphan wrapper processes.

use crate::{
    catalog::{Target, utf8},
    env::EnvResolver,
    jvm::{
        class_exists_in_classpath, discover_jvm_source_mains, is_valid_jvm_class_name,
        strip_jvm_comments,
    },
    maven::MavenSettings,
    service::Launch,
    store::Config,
};
use anyhow::{Context, Result, ensure};
use regex::Regex;
use std::{
    collections::{BTreeMap, HashSet},
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::LazyLock,
};

pub const QUARKUS_FAST_JAR_BIN: &str = "quarkus-app";

const INIT_SCRIPT: &str = r#"allprojects { proj ->
    proj.plugins.withType(org.gradle.api.plugins.JavaBasePlugin) {
        proj.tasks.register("quakerRuntimeClasspath") { task ->
            def sourceSets = proj.extensions.findByType(org.gradle.api.tasks.SourceSetContainer)
            def mainSourceSet = sourceSets != null ? sourceSets.findByName("main") : null
            if (mainSourceSet != null) {
                def cpFiles = mainSourceSet.runtimeClasspath
                task.dependsOn(mainSourceSet.classesTaskName)
                task.inputs.files(cpFiles)
                def outFile = proj.layout.buildDirectory.file("quaker-classpath.txt")
                task.outputs.file(outFile)
                task.doLast {
                    def f = outFile.get().asFile
                    f.parentFile.mkdirs()
                    f.setText(cpFiles.files.collect { it.absolutePath }.join(java.io.File.pathSeparator), "UTF-8")
                }
            }
        }
    }
}
"#;

static ROOT_NAME_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"rootProject\s*\.\s*name\s*=\s*["']([^"'\r\n]+)["']"#).unwrap()
});

static INCLUDE_PAREN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?s)\binclude\s*\(([^)]*)\)"#).unwrap()
});

static INCLUDE_BARE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?m)^\s*include\s+([^\r\n(][^\r\n]*)$"#).unwrap()
});

static QUOTED_STR_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"["']([^"'\r\n]+)["']"#).unwrap()
});

static PROJECT_DIR_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"project\s*\(\s*["'](:?[^"'\r\n]+)["']\s*\)\s*\.\s*projectDir\s*=\s*(?:file|File)\s*\(\s*(?:(?:settingsDir|rootDir)\s*,\s*)?["']([^"'\r\n]+)["']\s*\)"#,
    )
    .unwrap()
});

static MAIN_CLASS_DECL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?:mainClass\s*\.\s*(?:set|value)\s*\(\s*|mainClass(?:Name)?\s*=\s*|["']Main-Class["']\s*(?::|to|,)\s*)["']([A-Za-z_$][\w$]*(?:\.[A-Za-z_$][\w$]*)+)["']"#,
    )
    .unwrap()
});

static QUARKUS_PLUGIN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?:id\s*\(?\s*["']io\.quarkus["']|apply\s+plugin\s*:\s*["']io\.quarkus["'])"#)
        .unwrap()
});

pub fn wrapper(root: &Path) -> PathBuf {
    root.join(if cfg!(windows) {
        "gradlew.bat"
    } else {
        "gradlew"
    })
}

pub fn has_gradle_files(dir: &Path, include_settings_only: bool) -> bool {
    module_build_file(dir).ok().flatten().is_some()
        || (include_settings_only && settings_file(dir).ok().flatten().is_some())
}

fn module_build_file(dir: &Path) -> Result<Option<PathBuf>> {
    for name in ["build.gradle.kts", "build.gradle"] {
        let candidate = dir.join(name);
        match fs::symlink_metadata(&candidate) {
            Ok(meta) => {
                ensure!(
                    !meta.file_type().is_symlink(),
                    "不支持符号链接 Gradle 构建文件：{}",
                    candidate.display()
                );
                if meta.is_file() {
                    return Ok(Some(candidate));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(None)
}

fn settings_file(dir: &Path) -> Result<Option<PathBuf>> {
    for name in ["settings.gradle.kts", "settings.gradle"] {
        let candidate = dir.join(name);
        match fs::symlink_metadata(&candidate) {
            Ok(meta) => {
                ensure!(
                    !meta.file_type().is_symlink(),
                    "不支持符号链接 Gradle 设置文件：{}",
                    candidate.display()
                );
                if meta.is_file() {
                    return Ok(Some(candidate));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(None)
}

#[derive(Default)]
struct WorkspaceSettings {
    root_name: Option<String>,
    /// `(gradle_project_path, subproject_dir)` where `gradle_project_path` starts with `:` (e.g. `:services:api`).
    subprojects: Vec<(String, PathBuf)>,
}

fn normalize_gradle_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_matches(':');
    if trimmed.is_empty() {
        return None;
    }
    Some(format!(":{trimmed}"))
}

fn parse_workspace_settings(root: &Path) -> Result<Option<WorkspaceSettings>> {
    let Some(path) = settings_file(root)? else {
        return Ok(None);
    };
    let raw = fs::read_to_string(&path).with_context(|| path.display().to_string())?;
    let cleaned = strip_jvm_comments(&raw);
    let root_name = ROOT_NAME_RE
        .captures(&cleaned)
        .map(|m| m[1].trim().to_owned())
        .filter(|s| !s.is_empty());

    let mut custom_dirs: BTreeMap<String, PathBuf> = BTreeMap::new();
    for caps in PROJECT_DIR_RE.captures_iter(&cleaned) {
        if let Some(proj_path) = normalize_gradle_path(&caps[1]) {
            custom_dirs.insert(proj_path, root.join(caps[2].trim()));
        }
    }

    let mut included: Vec<String> = Vec::new();
    for caps in INCLUDE_PAREN_RE.captures_iter(&cleaned) {
        for q in QUOTED_STR_RE.captures_iter(&caps[1]) {
            if let Some(proj_path) = normalize_gradle_path(&q[1])
                && !included.contains(&proj_path)
            {
                included.push(proj_path);
            }
        }
    }
    for caps in INCLUDE_BARE_RE.captures_iter(&cleaned) {
        for q in QUOTED_STR_RE.captures_iter(&caps[1]) {
            if let Some(proj_path) = normalize_gradle_path(&q[1])
                && !included.contains(&proj_path)
            {
                included.push(proj_path);
            }
        }
    }

    let mut subprojects = Vec::with_capacity(included.len());
    for proj_path in included {
        let dir = custom_dirs.remove(&proj_path).unwrap_or_else(|| {
            let rel = proj_path.trim_start_matches(':').replace(':', "/");
            root.join(rel)
        });
        subprojects.push((proj_path, dir));
    }

    Ok(Some(WorkspaceSettings {
        root_name,
        subprojects,
    }))
}

/// Resolves `(workspace_root, gradle_project_path, module_display_name)` for `module`.
fn resolve_gradle_hierarchy(module: &Path) -> Result<(PathBuf, String, String)> {
    let default_name = module
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("gradle-app")
        .to_owned();

    let mut root = module.to_owned();
    let mut project_path = String::new();
    let mut root_name_opt: Option<String> = None;

    for ancestor in module.ancestors() {
        if let Some(ws) = parse_workspace_settings(ancestor)? {
            if ancestor == module {
                root = ancestor.to_owned();
                root_name_opt = ws.root_name;
                break;
            }
            for (gpath, subdir) in &ws.subprojects {
                if crate::platform::canonicalize(subdir).ok().as_deref() == Some(module) {
                    root = ancestor.to_owned();
                    project_path = gpath.clone();
                    root_name_opt = ws.root_name;
                    break;
                }
            }
            if !project_path.is_empty() {
                break;
            }
        }
        if ancestor.join(".git").exists() {
            break;
        }
    }

    let package_name = if module == root {
        root_name_opt.unwrap_or(default_name)
    } else {
        default_name
    };
    Ok((root, project_path, package_name))
}

pub fn discover(dir: &Path, descend_subprojects: bool) -> Result<Vec<Target>> {
    let dir_buf = crate::platform::canonicalize(dir)?;
    let dir = dir_buf.as_path();
    let mut pending = vec![dir.to_owned()];
    let mut seen = HashSet::new();
    let mut targets = Vec::new();

    while let Some(module) = pending.pop() {
        if !seen.insert(module.clone()) {
            continue;
        }

        if descend_subprojects && let Some(ws) = parse_workspace_settings(&module)? {
            for (_, subdir) in ws.subprojects {
                if !subdir.exists() {
                    continue;
                }
                let member = crate::platform::canonicalize(&subdir)
                    .with_context(|| format!("Gradle 子模块 {}", subdir.display()))?;
                ensure!(
                    member.starts_with(dir),
                    "Gradle 子模块位于所选目录之外：{}",
                    member.display()
                );
                pending.push(member);
            }
        }

        let Some(build_file) = module_build_file(&module)? else {
            continue;
        };
        let raw_script =
            fs::read_to_string(&build_file).with_context(|| build_file.display().to_string())?;
        let cleaned_script = strip_jvm_comments(&raw_script);

        let mut mains = discover_jvm_source_mains(&module)?;
        for caps in MAIN_CLASS_DECL_RE.captures_iter(&cleaned_script) {
            let candidate = caps[1].trim();
            if is_valid_jvm_class_name(candidate) {
                mains.insert(candidate.to_owned());
            }
        }
        if mains.is_empty() && QUARKUS_PLUGIN_RE.is_match(&cleaned_script) {
            mains.insert(QUARKUS_FAST_JAR_BIN.to_owned());
        }
        if mains.is_empty() {
            continue;
        }

        let (root, _, package) = resolve_gradle_hierarchy(&module)?;
        for main in mains {
            targets.push(Target {
                kind: "gradle",
                root: utf8(&root)?.into(),
                package: package.clone(),
                bin: main,
                manifest: utf8(&build_file)?.into(),
            });
        }
    }

    Ok(targets)
}

pub fn required_tool(root: &Path) -> Option<&'static str> {
    if wrapper(root).is_file() {
        None
    } else {
        Some("gradle")
    }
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
        .context("缺少 Gradle 模块路径")?;
    ensure!(
        discover(module, false)?
            .iter()
            .any(|t| t.root == cfg.root && t.bin == cfg.bin && t.package == cfg.package),
        "Gradle 模块或主类已变更，请重新导入"
    );

    let (_, project_path, _) = resolve_gradle_hierarchy(module)?;
    let task_prefix = if project_path.is_empty() {
        ":".to_owned()
    } else {
        format!("{project_path}:")
    };

    let mut module_opts = MavenSettings::load()
        .ok()
        .and_then(|s| s.into_settings(module).ok());
    let cfg_env = crate::store::env_entries_to_map(&cfg.env);
    let opts_profile = module_opts
        .as_ref()
        .and_then(|o| o.profile.as_deref());
    let explicit_profile = extra_env
        .get("SPRING_PROFILES_ACTIVE")
        .or_else(|| extra_env.get("QUARKUS_PROFILE"))
        .is_some_and(|s| !s.trim().is_empty())
        || cfg
            .args
            .iter()
            .any(|a| a.starts_with("--spring.profiles.active="))
        || cfg_env
            .get("SPRING_PROFILES_ACTIVE")
            .or_else(|| cfg_env.get("QUARKUS_PROFILE"))
            .is_some_and(|s| !s.trim().is_empty())
        || opts_profile.is_some();
    let profile = extra_env
        .get("SPRING_PROFILES_ACTIVE")
        .or_else(|| extra_env.get("QUARKUS_PROFILE"))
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
                .or_else(|| cfg_env.get("QUARKUS_PROFILE"))
                .map(String::as_str)
                .filter(|s| !s.trim().is_empty())
        })
        .or(opts_profile)
        .unwrap_or("dev")
        .to_owned();

    let mut launch_env = module_opts
        .as_mut()
        .map(|o| std::mem::take(&mut o.env))
        .unwrap_or_default();
    launch_env.extend(cfg_env);
    launch_env.extend(extra_env.clone());

    let mut path_prepends = Vec::new();
    let explicit_java_home = launch_env
        .get("JAVA_HOME")
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .or_else(|| module_opts.and_then(|o| o.java_home));

    let java_name = if cfg!(windows) { "java.exe" } else { "java" };
    let java = if let Some(home) = explicit_java_home {
        let bin = home.join("bin").join(java_name);
        ensure!(
            home.is_absolute() && bin.is_file(),
            "无效的 Java Home：{}",
            home.display()
        );
        launch_env.insert("JAVA_HOME".into(), utf8(&home)?.into());
        path_prepends.push(home.join("bin"));
        bin
    } else if let Some(home) = env::var_os("JAVA_HOME")
        .map(PathBuf::from)
        .filter(|h| h.is_absolute() && h.join("bin").join(java_name).is_file())
    {
        launch_env.insert("JAVA_HOME".into(), utf8(&home)?.into());
        path_prepends.push(home.join("bin"));
        home.join("bin").join(java_name)
    } else {
        let resolved = resolver.resolve("jdk")?;
        launch_env.extend(resolved.env_vars);
        if let Some(dir) = resolved.path_prepend {
            path_prepends.push(dir);
        }
        resolved.executable
    };

    for (key, value) in &launch_env {
        ensure!(
            !key.is_empty() && !key.contains(['=', '\0']) && !value.contains('\0'),
            "无效的 Gradle 环境变量"
        );
    }

    let gradle_program = if let Some(tool) = required_tool(root) {
        let resolved = resolver.resolve(tool)?;
        if let Some(dir) = resolved.path_prepend {
            path_prepends.push(dir);
        }
        resolved.executable
    } else {
        wrapper(root)
    };

    if !launch_env.contains_key("PATH")
        && let Ok(merged) = resolver.merged_path(&path_prepends)
        && let Ok(utf8_path) = merged.into_string()
    {
        launch_env.insert("PATH".into(), utf8_path);
    }

    fs::create_dir_all(root.join("build"))?;
    let lock = fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(root.join("build/.quaker-gradle.lock"))?;
    lock.try_lock().context("Gradle 工作区正在构建")?;

    let output = fs::File::create(logs.join("build"))?;
    let mut cmd = Command::new(&gradle_program);
    crate::platform::configure_background_command(&mut cmd);
    cmd.current_dir(root)
        .envs(&launch_env)
        .stdin(Stdio::null())
        .stdout(output.try_clone()?)
        .stderr(output)
        .args(["--console=plain"]);

    if cfg.bin == QUARKUS_FAST_JAR_BIN {
        let task = format!("{task_prefix}quarkusBuild");
        let status = cmd
            .arg(&task)
            .status()
            .with_context(|| format!("调用 Gradle 构建程序 {}", gradle_program.display()))?;
        ensure!(
            status.success(),
            "Gradle Quarkus 构建失败（{status}），请查看构建输出"
        );
        let fast_jar = module.join("build/quarkus-app/quarkus-run.jar");
        ensure!(
            fast_jar.is_file(),
            "未找到 Quarkus 构建产物 {}",
            fast_jar.display()
        );
        let mut argv = cfg.jvm_args.clone();
        argv.extend([
            format!("-Dquarkus.profile={profile}"),
            "-jar".into(),
            utf8(&fast_jar)?.to_owned(),
        ]);
        argv.extend(cfg.args.iter().cloned());
        return Ok({
            let _ = crate::hotswap::write_baseline(logs, "gradle", &java, &[], true);
            Launch {
                executable: java,
                args: argv,
                cwd: root.to_owned(),
                env: launch_env,
            }
        });
    }

    let init_script_path = logs.join("quaker-classpath.init.gradle");
    fs::write(&init_script_path, INIT_SCRIPT).context("写入 Gradle 运行时类路径脚本失败")?;
    let cp_task = format!("{task_prefix}quakerRuntimeClasspath");
    let status = cmd
        .arg("-I")
        .arg(&init_script_path)
        .arg(&cp_task)
        .status()
        .with_context(|| format!("调用 Gradle 构建程序 {}", gradle_program.display()))?;
    ensure!(
        status.success(),
        "Gradle 编译失败（{status}），请查看构建输出"
    );

    let cp_file = module.join("build/quaker-classpath.txt");
    let raw_cp = fs::read_to_string(&cp_file).context("读取 Gradle 运行时 classpath 失败")?;
    let entries: Vec<PathBuf> = env::split_paths(raw_cp.trim())
        .filter(|p| !p.as_os_str().is_empty())
        .collect();
    ensure!(
        class_exists_in_classpath(&cfg.bin, &entries),
        "未在 Gradle 编译产物或依赖中找到主类 {}，请检查 mainClass 配置",
        cfg.bin
    );
    let _ = crate::hotswap::write_baseline(logs, "gradle", &java, &entries, false);
    let cp = env::join_paths(&entries)?
        .into_string()
        .map_err(|_| anyhow::anyhow!("classpath 需要 UTF-8"))?;

    let mut argv = cfg.jvm_args.clone();
    if crate::maven::should_inject_spring_profile(&entries, explicit_profile, &cfg.jvm_args) {
        argv.push(format!("-Dspring.profiles.active={profile}"));
    }
    argv.extend(["-cp".into(), cp, cfg.bin.clone()]);
    argv.extend(cfg.args.iter().cloned());

    Ok(Launch {
        executable: java,
        args: argv,
        cwd: root.to_owned(),
        env: launch_env,
    })
}

pub fn compile_for_hotswap(
    cfg: &Config,
    build_log_path: &Path,
    resolver: &EnvResolver,
    extra_env: &BTreeMap<String, String>,
) -> Result<()> {
    let root = Path::new(&cfg.root);
    let module = Path::new(&cfg.manifest)
        .parent()
        .context("缺少 Gradle 模块路径")?;
    ensure!(
        cfg.bin != QUARKUS_FAST_JAR_BIN,
        "Quarkus 打包 JAR 模式不支持标准 JVM 类重定义，请使用源码监听重载"
    );
    let (_, project_path, _) = resolve_gradle_hierarchy(module)?;
    let task_prefix = if project_path.is_empty() {
        ":".to_owned()
    } else {
        format!("{project_path}:")
    };
    let mut module_opts = MavenSettings::load()
        .ok()
        .and_then(|s| s.into_settings(module).ok());
    let cfg_env = crate::store::env_entries_to_map(&cfg.env);
    let mut launch_env = module_opts
        .as_mut()
        .map(|o| std::mem::take(&mut o.env))
        .unwrap_or_default();
    launch_env.extend(cfg_env);
    launch_env.extend(extra_env.clone());

    let mut path_prepends = Vec::new();
    let explicit_java_home = launch_env
        .get("JAVA_HOME")
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .or_else(|| module_opts.and_then(|o| o.java_home));
    let java_name = if cfg!(windows) { "java.exe" } else { "java" };
    if let Some(home) = explicit_java_home {
        ensure!(
            home.is_absolute() && home.join("bin").join(java_name).is_file(),
            "无效的 Java Home：{}",
            home.display()
        );
        launch_env.insert("JAVA_HOME".into(), utf8(&home)?.into());
        path_prepends.push(home.join("bin"));
    } else if let Some(home) = env::var_os("JAVA_HOME")
        .map(PathBuf::from)
        .filter(|h| h.is_absolute() && h.join("bin").join(java_name).is_file())
    {
        launch_env.insert("JAVA_HOME".into(), utf8(&home)?.into());
        path_prepends.push(home.join("bin"));
    } else {
        let resolved = resolver.resolve("jdk")?;
        launch_env.extend(resolved.env_vars);
        if let Some(dir) = resolved.path_prepend {
            path_prepends.push(dir);
        }
    }

    let gradle_program = if let Some(tool) = required_tool(root) {
        let resolved = resolver.resolve(tool)?;
        if let Some(dir) = resolved.path_prepend {
            path_prepends.push(dir);
        }
        resolved.executable
    } else {
        wrapper(root)
    };
    if !launch_env.contains_key("PATH")
        && let Ok(merged) = resolver.merged_path(&path_prepends)
        && let Ok(utf8_path) = merged.into_string()
    {
        launch_env.insert("PATH".into(), utf8_path);
    }

    fs::create_dir_all(root.join("build"))?;
    let lock = fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(root.join("build/.quaker-gradle.lock"))?;
    lock.try_lock().context("Gradle 工作区正在构建")?;

    let output = fs::File::options()
        .create(true)
        .append(true)
        .open(build_log_path)?;
    let mut cmd = Command::new(&gradle_program);
    crate::platform::configure_background_command(&mut cmd);
    let classes_task = format!("{task_prefix}classes");
    let status = cmd
        .current_dir(root)
        .envs(&launch_env)
        .stdin(Stdio::null())
        .stdout(output.try_clone()?)
        .stderr(output)
        .args(["--console=plain", &classes_task])
        .status()
        .with_context(|| format!("调用 Gradle 增量编译 {}", gradle_program.display()))?;
    ensure!(
        status.success(),
        "Gradle 增量编译失败（{status}），请查看构建日志"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn discovers_gradle_multi_project_kotlin_ktor_spring_and_quarkus() {
        let root = std::env::temp_dir().join(format!("quaker-gradle-test-{}", Uuid::new_v4()));
        let api = root.join("services/api");
        let quarkus = root.join("modules/edge");
        let shared = root.join("libs/shared");
        fs::create_dir_all(api.join("src/main/kotlin/demo")).unwrap();
        fs::create_dir_all(&quarkus).unwrap();
        fs::create_dir_all(shared.join("src/main/kotlin/demo")).unwrap();

        fs::write(
            root.join("settings.gradle.kts"),
            r#"
            rootProject.name = "polyglot-jvm"
            include(
                ":services:api",
                ":edge-gw",
                ":libs:shared"
            )
            project(":edge-gw").projectDir = file("modules/edge")
            "#,
        )
        .unwrap();

        // Subproject 1: Ktor Kotlin DSL with declared EngineMain + source main
        fs::write(
            api.join("build.gradle.kts"),
            r#"
            plugins {
                kotlin("jvm")
                id("io.ktor.plugin") version "3.0.0"
                application
            }
            application {
                mainClass.set("io.ktor.server.netty.EngineMain")
            }
            "#,
        )
        .unwrap();
        fs::write(
            api.join("src/main/kotlin/demo/Application.kt"),
            "package demo\nfun main(args: Array<String>) {}\n",
        )
        .unwrap();

        // Subproject 2: Quarkus Groovy DSL without custom Java/Kotlin main class
        fs::write(
            quarkus.join("build.gradle"),
            "plugins {\n    id 'java'\n    id 'io.quarkus'\n}\n",
        )
        .unwrap();

        // Subproject 3: Shared library without main -> must produce 0 launch targets
        fs::write(
            shared.join("build.gradle.kts"),
            "plugins { kotlin(\"jvm\") }\n",
        )
        .unwrap();
        fs::write(
            shared.join("src/main/kotlin/demo/Helper.kt"),
            "package demo\nfun helper() = 42\n",
        )
        .unwrap();

        let targets = discover(&root, true).unwrap();
        let summary: Vec<(&str, &str, &str)> = targets
            .iter()
            .map(|t| (t.kind, t.package.as_str(), t.bin.as_str()))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("gradle", "edge", "quarkus-app"),
                ("gradle", "api", "demo.ApplicationKt"),
                ("gradle", "api", "io.ktor.server.netty.EngineMain"),
            ]
        );
        assert!(targets.iter().all(|t| Path::new(&t.root) == crate::platform::canonicalize(&root).unwrap()));

        // Direct import of subproject resolves the same workspace root and project path
        let api_canon = crate::platform::canonicalize(&api).unwrap();
        let (resolved_root, proj_path, pkg) = resolve_gradle_hierarchy(&api_canon).unwrap();
        assert_eq!(resolved_root, crate::platform::canonicalize(&root).unwrap());
        assert_eq!(proj_path, ":services:api");
        assert_eq!(pkg, "api");

        let _ = fs::remove_dir_all(&root);
    }
}
