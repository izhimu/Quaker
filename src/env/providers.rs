use super::{
    EnvCategory, EnvDescriptor, EnvProbeResult, EnvSource, EnvStatus, EnvironmentProvider,
    InstallStrategy, ProbeContext, ResolutionPolicy, ResolvedEnv,
    installer::{
        ArchiveSpec, BUN_DEFAULT_VERSION, BUN_INSTALLABLE, BootstrapSpec, GRADLE_DEFAULT_VERSION,
        PackageManagerSpec, resolve_bun_archive, resolve_gradle_archive, resolve_jdk_archive,
        resolve_maven_archive, resolve_node_archive,
    },
    probe::{extract_version, find_in_dir, is_executable_file, run_probe_command},
};
use anyhow::{Context, Result, ensure};
use std::{
    collections::BTreeMap,
    env,
    path::{Path, PathBuf},
};

struct Candidate {
    executable: PathBuf,
    source: EnvSource,
    home_dir: Option<PathBuf>,
}

fn managed_candidate(ctx: &ProbeContext<'_>, env_id: &str) -> Option<Candidate> {
    let managed = ctx.config.managed.get(env_id)?;
    if !is_executable_file(&managed.executable) {
        return None;
    }
    Some(Candidate {
        executable: managed.executable.clone(),
        source: EnvSource::QuakerManaged,
        home_dir: managed.home_dir.clone(),
    })
}

fn system_candidates(ctx: &ProbeContext<'_>, bin_names: &[&str]) -> Vec<Candidate> {
    let mut found = Vec::new();
    for (dir, source) in ctx.search_dirs {
        if let Some(executable) = find_in_dir(dir, bin_names)
            && !found.iter().any(|c: &Candidate| c.executable == executable)
        {
            found.push(Candidate {
                executable,
                source: *source,
                home_dir: None,
            });
        }
    }
    found
}

fn ordered_candidates(
    ctx: &ProbeContext<'_>,
    env_id: &str,
    bin_names: &[&str],
    extra_system: Vec<Candidate>,
) -> Vec<Candidate> {
    let managed = managed_candidate(ctx, env_id);
    let mut system = extra_system;
    for cand in system_candidates(ctx, bin_names) {
        if !system.iter().any(|c| c.executable == cand.executable) {
            system.push(cand);
        }
    }
    let mut ordered = Vec::new();
    match ctx.config.policy {
        ResolutionPolicy::SystemFirst => {
            ordered.extend(system);
            if let Some(m) = managed {
                ordered.push(m);
            }
        }
        ResolutionPolicy::ManagedFirst => {
            if let Some(m) = managed {
                ordered.push(m);
            }
            ordered.extend(system);
        }
    }
    ordered
}

fn derive_java_home(executable: &Path) -> Option<PathBuf> {
    let resolved =
        crate::platform::canonicalize(executable).unwrap_or_else(|_| executable.to_path_buf());
    let bin_dir = resolved.parent()?;
    let home = bin_dir.parent()?;
    home.join("bin").is_dir().then(|| home.to_path_buf())
}

fn probe_standard(
    ctx: &ProbeContext<'_>,
    env_id: &str,
    bin_names: &[&str],
    version_args: &[&str],
    extra_env: &[(&str, &Path)],
    missing_hint: &str,
) -> EnvProbeResult {
    let candidates = ordered_candidates(ctx, env_id, bin_names, Vec::new());
    for cand in candidates {
        if let Some((ok, output)) = run_probe_command(&cand.executable, version_args, extra_env)
            && ok
        {
            let version = extract_version(&output);
            return EnvProbeResult {
                status: EnvStatus::Available,
                version,
                source: Some(cand.source),
                path: Some(cand.executable),
                home_dir: cand.home_dir,
                hint: None,
            };
        }
    }
    EnvProbeResult {
        status: EnvStatus::Missing,
        version: None,
        source: None,
        path: None,
        home_dir: None,
        hint: Some(missing_hint.to_owned()),
    }
}

enum VersionCheck {
    Required,
    SelectInstallation,
}

fn resolve_standard(
    ctx: &ProbeContext<'_>,
    env_id: &'static str,
    bin_names: &[&str],
    check: VersionCheck,
    version_args: &[&str],
    extra_env: &[(&str, &Path)],
) -> Result<ResolvedEnv> {
    let candidates = ordered_candidates(ctx, env_id, bin_names, Vec::new());
    let preferred = candidates
        .first()
        .with_context(|| format!("未在 PATH、用户目录或 Quaker 托管目录找到 {env_id}"))?;
    // A version probe helps choose between installations. A cold or unsupported
    // version command must not prevent the real build from running.
    let verify = || {
        candidates.iter().find_map(|candidate| {
            let (ok, output) = run_probe_command(&candidate.executable, version_args, extra_env)?;
            ok.then(|| (candidate, extract_version(&output)))
        })
    };
    let (selected, version) = match check {
        VersionCheck::Required => verify().with_context(|| {
            format!("已找到 {}，但 {env_id} 版本检查未成功", preferred.executable.display())
        })?,
        VersionCheck::SelectInstallation if candidates.len() > 1 => {
            verify().unwrap_or((preferred, None))
        }
        VersionCheck::SelectInstallation => (preferred, None),
    };
    Ok(ResolvedEnv {
        env_id,
        executable: selected.executable.clone(),
        source: selected.source,
        version,
        env_vars: BTreeMap::new(),
        path_prepend: selected.executable.parent().map(Path::to_path_buf),
    })
}

// =========================================================================
// JDK Provider
// =========================================================================

pub struct JdkProvider {
    desc: EnvDescriptor,
}

impl Default for JdkProvider {
    fn default() -> Self {
        Self {
            desc: EnvDescriptor {
                id: "jdk",
                name: "Java (JDK)",
                category: EnvCategory::Runtime,
                category_label: "Java / Kotlin",
                recommended_version: "21",
                related_kinds: &["maven", "gradle"],
                dependencies: &[],
                default_enabled: true,
                installable: true,
            },
        }
    }
}

impl JdkProvider {
    fn candidates(&self, ctx: &ProbeContext<'_>) -> Vec<Candidate> {
        let mut extra = Vec::new();
        if let Some(java_home) = env::var_os("JAVA_HOME").map(PathBuf::from)
            && let Some(java_bin) = find_in_dir(&java_home.join("bin"), &["java"])
        {
            extra.push(Candidate {
                executable: java_bin,
                source: EnvSource::SystemPath,
                home_dir: Some(java_home),
            });
        }
        ordered_candidates(ctx, self.desc.id, &["java"], extra)
    }

    fn resolve_jdk_candidate(&self, ctx: &ProbeContext<'_>) -> Result<ResolvedEnv> {
        for cand in self.candidates(ctx) {
            if let Some((ok, output)) = run_probe_command(&cand.executable, &["-version"], &[])
                && ok
            {
                let home = cand.home_dir.or_else(|| derive_java_home(&cand.executable));
                let mut env_vars = BTreeMap::new();
                if let Some(ref h) = home
                    && let Some(utf8_home) = h.to_str()
                {
                    env_vars.insert("JAVA_HOME".into(), utf8_home.to_owned());
                }
                let path_prepend = cand.executable.parent().map(Path::to_path_buf);
                return Ok(ResolvedEnv {
                    env_id: "jdk",
                    executable: cand.executable,
                    source: cand.source,
                    version: extract_version(&output),
                    env_vars,
                    path_prepend,
                });
            }
        }
        anyhow::bail!("未检测到可用的 Java / JDK（可安装 Temurin JDK 21）")
    }
}

impl EnvironmentProvider for JdkProvider {
    fn descriptor(&self) -> &EnvDescriptor {
        &self.desc
    }

    fn probe(&self, ctx: &ProbeContext<'_>) -> EnvProbeResult {
        match self.resolve_jdk_candidate(ctx) {
            Ok(resolved) => {
                let home_dir = resolved.env_vars.get("JAVA_HOME").map(PathBuf::from);
                EnvProbeResult {
                    status: EnvStatus::Available,
                    version: resolved.version,
                    source: Some(resolved.source),
                    path: Some(resolved.executable),
                    home_dir,
                    hint: None,
                }
            }
            Err(_) => EnvProbeResult {
                status: EnvStatus::Missing,
                version: None,
                source: None,
                path: None,
                home_dir: None,
                hint: Some("Maven / Gradle 等 Java 与 Kotlin 项目构建运行需要 JDK".into()),
            },
        }
    }

    fn resolve(&self, ctx: &ProbeContext<'_>) -> Result<ResolvedEnv> {
        self.resolve_jdk_candidate(ctx)
    }

    fn install_strategy(&self) -> Option<InstallStrategy> {
        Some(InstallStrategy::Archive(ArchiveSpec {
            resolve: resolve_jdk_archive,
        }))
    }
}

// =========================================================================
// Maven Provider
// =========================================================================

pub struct MavenProvider {
    desc: EnvDescriptor,
}

impl Default for MavenProvider {
    fn default() -> Self {
        Self {
            desc: EnvDescriptor {
                id: "maven",
                name: "Apache Maven",
                category: EnvCategory::BuildTool,
                category_label: "Java / Kotlin",
                recommended_version: "3.9.9",
                related_kinds: &["maven"],
                dependencies: &["jdk"],
                default_enabled: true,
                installable: true,
            },
        }
    }
}

pub(super) fn maven_with_home(ctx: &ProbeContext<'_>, home: &Path) -> Result<ResolvedEnv> {
    resolve_standard(
        ctx,
        "maven",
        &["mvn"],
        VersionCheck::SelectInstallation,
        &["-version"],
        &[("JAVA_HOME", home)],
    )
}

impl EnvironmentProvider for MavenProvider {
    fn descriptor(&self) -> &EnvDescriptor {
        &self.desc
    }

    fn probe(&self, ctx: &ProbeContext<'_>) -> EnvProbeResult {
        let configured_java_home = ctx
            .config
            .managed
            .get("jdk")
            .and_then(|m| m.home_dir.clone())
            .or_else(|| env::var_os("JAVA_HOME").map(PathBuf::from));
        let extra_env_owned: Vec<(&str, &Path)> = configured_java_home
            .as_deref()
            .map(|h| vec![("JAVA_HOME", h)])
            .unwrap_or_default();

        // Check raw binary presence first so we can distinguish Missing vs Partial (mvn exists without JDK).
        let candidates = ordered_candidates(ctx, "maven", &["mvn"], Vec::new());
        for cand in candidates {
            if let Some((ok, output)) =
                run_probe_command(&cand.executable, &["-version"], &extra_env_owned)
            {
                if ok {
                    return EnvProbeResult {
                        status: EnvStatus::Available,
                        version: extract_version(&output),
                        source: Some(cand.source),
                        path: Some(cand.executable),
                        home_dir: None,
                        hint: None,
                    };
                }
                return EnvProbeResult {
                    status: EnvStatus::Partial,
                    version: None,
                    source: Some(cand.source),
                    path: Some(cand.executable),
                    home_dir: None,
                    hint: Some("已找到 mvn，但缺少可用 JDK（JAVA_HOME）".into()),
                };
            }
            if is_executable_file(&cand.executable) {
                return EnvProbeResult {
                    status: EnvStatus::Partial,
                    version: None,
                    source: Some(cand.source),
                    path: Some(cand.executable),
                    home_dir: None,
                    hint: Some("已找到 mvn，但因缺少 JDK 无法运行 Maven".into()),
                };
            }
        }

        EnvProbeResult {
            status: EnvStatus::Missing,
            version: None,
            source: None,
            path: None,
            home_dir: None,
            hint: Some("不含 mvnw 的 Maven 项目需要全局或 Quaker 托管的 mvn".into()),
        }
    }

    fn resolve(&self, ctx: &ProbeContext<'_>) -> Result<ResolvedEnv> {
        let jdk_home = JdkProvider::default()
            .resolve(ctx)
            .ok()
            .and_then(|j| j.env_vars.get("JAVA_HOME").map(PathBuf::from));
        let extra_env: Vec<(&str, &Path)> = jdk_home
            .as_deref()
            .map(|h| vec![("JAVA_HOME", h)])
            .unwrap_or_default();
        resolve_standard(
            ctx,
            "maven",
            &["mvn"],
            VersionCheck::SelectInstallation,
            &["-version"],
            &extra_env,
        )
    }

    fn install_strategy(&self) -> Option<InstallStrategy> {
        Some(InstallStrategy::Archive(ArchiveSpec {
            resolve: resolve_maven_archive,
        }))
    }
}

struct MvndProvider;

impl EnvironmentProvider for MvndProvider {
    fn descriptor(&self) -> &EnvDescriptor {
        &EnvDescriptor {
            id: "mvnd",
            name: "Apache Maven Daemon (mvnd)",
            category: EnvCategory::BuildTool,
            category_label: "Java / Kotlin",
            recommended_version: super::installer::MVND_VERSION,
            related_kinds: &["maven"],
            dependencies: &["jdk"],
            default_enabled: false,
            installable: super::installer::MVND_INSTALLABLE,
        }
    }

    fn probe(&self, ctx: &ProbeContext<'_>) -> EnvProbeResult {
        probe_standard(
            ctx,
            "mvnd",
            &["mvnd"],
            &["--version"],
            &[],
            "可在此安装托管版，也可使用后台 PATH 中的 mvnd",
        )
    }

    fn resolve(&self, ctx: &ProbeContext<'_>) -> Result<ResolvedEnv> {
        // Running a separate version command on every launch defeats fast warm builds.
        let candidate = ordered_candidates(ctx, "mvnd", &["mvnd"], Vec::new())
            .into_iter()
            .next()
            .context("请前往设置 → 运行环境安装 Maven Daemon，或选择自动构建")?;
        Ok(ResolvedEnv {
            env_id: "mvnd",
            path_prepend: candidate.executable.parent().map(Path::to_path_buf),
            executable: candidate.executable,
            source: candidate.source,
            version: None,
            env_vars: BTreeMap::new(),
        })
    }

    fn install_strategy(&self) -> Option<InstallStrategy> {
        Some(InstallStrategy::Archive(ArchiveSpec {
            resolve: super::installer::resolve_mvnd_archive,
        }))
    }
}

pub struct GradleProvider {
    desc: EnvDescriptor,
}

impl Default for GradleProvider {
    fn default() -> Self {
        Self {
            desc: EnvDescriptor {
                id: "gradle",
                name: "Gradle",
                category: EnvCategory::BuildTool,
                category_label: "Java / Kotlin",
                recommended_version: GRADLE_DEFAULT_VERSION,
                related_kinds: &["gradle"],
                dependencies: &["jdk"],
                default_enabled: false,
                installable: true,
            },
        }
    }
}

impl EnvironmentProvider for GradleProvider {
    fn descriptor(&self) -> &EnvDescriptor {
        &self.desc
    }

    fn probe(&self, ctx: &ProbeContext<'_>) -> EnvProbeResult {
        let configured_java_home = ctx
            .config
            .managed
            .get("jdk")
            .and_then(|m| m.home_dir.clone())
            .or_else(|| env::var_os("JAVA_HOME").map(PathBuf::from));
        let extra_env_owned: Vec<(&str, &Path)> = configured_java_home
            .as_deref()
            .map(|h| vec![("JAVA_HOME", h)])
            .unwrap_or_default();

        let candidates = ordered_candidates(ctx, "gradle", &["gradle"], Vec::new());
        for cand in candidates {
            if let Some((ok, output)) =
                run_probe_command(&cand.executable, &["--version"], &extra_env_owned)
            {
                if ok {
                    return EnvProbeResult {
                        status: EnvStatus::Available,
                        version: extract_version(&output),
                        source: Some(cand.source),
                        path: Some(cand.executable),
                        home_dir: None,
                        hint: None,
                    };
                }
                return EnvProbeResult {
                    status: EnvStatus::Partial,
                    version: None,
                    source: Some(cand.source),
                    path: Some(cand.executable),
                    home_dir: None,
                    hint: Some("已找到 gradle，但缺少可用 JDK（JAVA_HOME）".into()),
                };
            }
            if is_executable_file(&cand.executable) {
                return EnvProbeResult {
                    status: EnvStatus::Partial,
                    version: None,
                    source: Some(cand.source),
                    path: Some(cand.executable),
                    home_dir: None,
                    hint: Some("已找到 gradle，但因缺少 JDK 无法运行 Gradle".into()),
                };
            }
        }

        EnvProbeResult {
            status: EnvStatus::Missing,
            version: None,
            source: None,
            path: None,
            home_dir: None,
            hint: Some("不含 gradlew 的 Gradle 项目需要全局或 Quaker 托管的 gradle".into()),
        }
    }

    fn resolve(&self, ctx: &ProbeContext<'_>) -> Result<ResolvedEnv> {
        let jdk_home = JdkProvider::default()
            .resolve(ctx)
            .ok()
            .and_then(|j| j.env_vars.get("JAVA_HOME").map(PathBuf::from));
        let extra_env: Vec<(&str, &Path)> = jdk_home
            .as_deref()
            .map(|h| vec![("JAVA_HOME", h)])
            .unwrap_or_default();
        resolve_standard(
            ctx,
            "gradle",
            &["gradle"],
            VersionCheck::SelectInstallation,
            &["--version"],
            &extra_env,
        )
    }

    fn install_strategy(&self) -> Option<InstallStrategy> {
        Some(InstallStrategy::Archive(ArchiveSpec {
            resolve: resolve_gradle_archive,
        }))
    }
}

// =========================================================================
// Node.js, pnpm, Yarn, Rust Providers
// =========================================================================

pub struct NodeProvider {
    desc: EnvDescriptor,
}

impl Default for NodeProvider {
    fn default() -> Self {
        Self {
            desc: EnvDescriptor {
                id: "node",
                name: "Node.js",
                category: EnvCategory::Runtime,
                category_label: "前端",
                recommended_version: "22",
                related_kinds: &["node"],
                dependencies: &[],
                default_enabled: true,
                installable: true,
            },
        }
    }
}

impl EnvironmentProvider for NodeProvider {
    fn descriptor(&self) -> &EnvDescriptor {
        &self.desc
    }

    fn probe(&self, ctx: &ProbeContext<'_>) -> EnvProbeResult {
        probe_standard(
            ctx,
            "node",
            &["node"],
            &["--version"],
            &[],
            "Vue / React 等前端开发脚本需要 Node.js（附带 npm）",
        )
    }

    fn resolve(&self, ctx: &ProbeContext<'_>) -> Result<ResolvedEnv> {
        resolve_standard(
            ctx,
            "node",
            &["node"],
            VersionCheck::SelectInstallation,
            &["--version"],
            &[],
        )
    }

    fn install_strategy(&self) -> Option<InstallStrategy> {
        Some(InstallStrategy::Archive(ArchiveSpec {
            resolve: resolve_node_archive,
        }))
    }
}

// Package manager launchers commonly use /usr/bin/env node. Include the Node
// candidates in resolution order even when the daemon was launched outside a shell.
fn node_search_path(ctx: &ProbeContext<'_>) -> Result<std::ffi::OsString> {
    let candidates = ordered_candidates(ctx, "node", &["node"], Vec::new());
    let node_dirs = candidates
        .iter()
        .filter_map(|candidate| candidate.executable.parent());
    let path = env::var_os("PATH").unwrap_or_default();
    Ok(env::join_paths(
        node_dirs.map(Path::to_owned).chain(env::split_paths(&path)),
    )?)
}

pub struct PnpmProvider {
    desc: EnvDescriptor,
}

impl Default for PnpmProvider {
    fn default() -> Self {
        Self {
            desc: EnvDescriptor {
                id: "pnpm",
                name: "pnpm",
                category: EnvCategory::PackageManager,
                category_label: "前端",
                recommended_version: "latest",
                related_kinds: &["node"],
                dependencies: &["node"],
                default_enabled: true,
                installable: true,
            },
        }
    }
}

impl EnvironmentProvider for PnpmProvider {
    fn descriptor(&self) -> &EnvDescriptor {
        &self.desc
    }

    fn probe(&self, ctx: &ProbeContext<'_>) -> EnvProbeResult {
        let path = node_search_path(ctx).ok();
        let env = path.as_ref().map(|p| [("PATH", Path::new(p))]);
        probe_standard(
            ctx,
            "pnpm",
            &["pnpm"],
            &["--version"],
            env.as_ref().map_or(&[], |vars| vars.as_slice()),
            "使用 pnpm-lock.yaml 或 pnpm-workspace.yaml 的前端项目需要 pnpm",
        )
    }

    fn resolve(&self, ctx: &ProbeContext<'_>) -> Result<ResolvedEnv> {
        let path = node_search_path(ctx)?;
        resolve_standard(
            ctx,
            "pnpm",
            &["pnpm"],
            VersionCheck::Required,
            &["--version"],
            &[("PATH", Path::new(&path))],
        )
    }

    fn install_strategy(&self) -> Option<InstallStrategy> {
        Some(InstallStrategy::PackageManager(PackageManagerSpec {
            package_name: "pnpm",
            bin_name: "pnpm",
            default_version: "latest",
        }))
    }
}

pub struct YarnProvider {
    desc: EnvDescriptor,
}

impl Default for YarnProvider {
    fn default() -> Self {
        Self {
            desc: EnvDescriptor {
                id: "yarn",
                name: "Yarn",
                category: EnvCategory::PackageManager,
                category_label: "前端",
                recommended_version: "1.22.22",
                related_kinds: &["node"],
                dependencies: &["node"],
                default_enabled: false,
                installable: true,
            },
        }
    }
}

impl EnvironmentProvider for YarnProvider {
    fn descriptor(&self) -> &EnvDescriptor {
        &self.desc
    }

    fn probe(&self, ctx: &ProbeContext<'_>) -> EnvProbeResult {
        let path = node_search_path(ctx).ok();
        let env = path.as_ref().map(|p| [("PATH", Path::new(p))]);
        probe_standard(
            ctx,
            "yarn",
            &["yarn"],
            &["--version"],
            env.as_ref().map_or(&[], |vars| vars.as_slice()),
            "使用 yarn.lock 的前端项目需要 Yarn",
        )
    }

    fn resolve(&self, ctx: &ProbeContext<'_>) -> Result<ResolvedEnv> {
        let path = node_search_path(ctx)?;
        resolve_standard(
            ctx,
            "yarn",
            &["yarn"],
            VersionCheck::Required,
            &["--version"],
            &[("PATH", Path::new(&path))],
        )
    }

    fn install_strategy(&self) -> Option<InstallStrategy> {
        Some(InstallStrategy::PackageManager(PackageManagerSpec {
            package_name: "yarn",
            bin_name: "yarn",
            default_version: "1.22.22",
        }))
    }
}

pub struct BunProvider {
    desc: EnvDescriptor,
}

impl Default for BunProvider {
    fn default() -> Self {
        Self {
            desc: EnvDescriptor {
                id: "bun",
                name: "Bun",
                category: EnvCategory::Runtime,
                category_label: "前端",
                recommended_version: BUN_DEFAULT_VERSION,
                related_kinds: &["node"],
                dependencies: &[],
                default_enabled: false,
                installable: BUN_INSTALLABLE,
            },
        }
    }
}

impl EnvironmentProvider for BunProvider {
    fn descriptor(&self) -> &EnvDescriptor {
        &self.desc
    }

    fn probe(&self, ctx: &ProbeContext<'_>) -> EnvProbeResult {
        probe_standard(
            ctx,
            "bun",
            &["bun"],
            &["--version"],
            &[],
            "使用 bun.lock / bun.lockb 或 packageManager=bun 的 JS/TS 全栈项目需要 Bun",
        )
    }

    fn resolve(&self, ctx: &ProbeContext<'_>) -> Result<ResolvedEnv> {
        resolve_standard(
            ctx,
            "bun",
            &["bun"],
            VersionCheck::SelectInstallation,
            &["--version"],
            &[],
        )
    }

    fn install_strategy(&self) -> Option<InstallStrategy> {
        BUN_INSTALLABLE.then_some(InstallStrategy::Archive(ArchiveSpec {
            resolve: resolve_bun_archive,
        }))
    }
}

pub struct RustProvider {
    desc: EnvDescriptor,
}

impl Default for RustProvider {
    fn default() -> Self {
        Self {
            desc: EnvDescriptor {
                id: "rust",
                name: "Rust (Cargo)",
                category: EnvCategory::Runtime,
                category_label: "Rust",
                recommended_version: "stable",
                related_kinds: &["cargo"],
                dependencies: &[],
                default_enabled: true,
                installable: true,
            },
        }
    }
}

impl EnvironmentProvider for RustProvider {
    fn descriptor(&self) -> &EnvDescriptor {
        &self.desc
    }

    fn probe(&self, ctx: &ProbeContext<'_>) -> EnvProbeResult {
        probe_standard(
            ctx,
            "rust",
            &["cargo"],
            &["--version"],
            &[],
            "Cargo / Rust 项目发现、编译与运行需要 Rust 工具链",
        )
    }

    fn resolve(&self, ctx: &ProbeContext<'_>) -> Result<ResolvedEnv> {
        let resolved = resolve_standard(
            ctx,
            "rust",
            &["cargo"],
            VersionCheck::Required,
            &["--version"],
            &[],
        )?;
        let cargo_dir = resolved.executable.parent().context("无效的 cargo 路径")?;
        ensure!(
            find_in_dir(cargo_dir, &["rustc"]).is_some()
                || !system_candidates(ctx, &["rustc"]).is_empty(),
            "已找到 cargo 但缺少 rustc 编译器"
        );
        Ok(resolved)
    }

    fn install_strategy(&self) -> Option<InstallStrategy> {
        Some(InstallStrategy::Bootstrap(BootstrapSpec {
            tool_name: "rustup-init",
        }))
    }
}

pub fn builtin_providers() -> Vec<Box<dyn EnvironmentProvider>> {
    vec![
        Box::new(JdkProvider::default()),
        Box::new(MavenProvider::default()),
        Box::new(MvndProvider),
        Box::new(GradleProvider::default()),
        Box::new(NodeProvider::default()),
        Box::new(BunProvider::default()),
        Box::new(PnpmProvider::default()),
        Box::new(YarnProvider::default()),
        Box::new(RustProvider::default()),
    ]
}

#[cfg(test)]
mod tests {
    use crate::env::EnvRegistry;

    #[test]
    fn registry_contains_expected_providers_and_dependencies() {
        let reg = EnvRegistry::builtin();
        assert!(reg.get("jdk").is_some());
        assert_eq!(
            reg.get("maven").unwrap().descriptor().dependencies,
            &["jdk"]
        );
        assert_eq!(
            reg.get("gradle").unwrap().descriptor().dependencies,
            &["jdk"]
        );
        assert!(reg.get("bun").is_some());
        assert_eq!(
            reg.get("pnpm").unwrap().descriptor().dependencies,
            &["node"]
        );
        assert!(!reg.get("yarn").unwrap().descriptor().default_enabled);
        assert!(reg.get("rust").unwrap().descriptor().default_enabled);
    }
}
