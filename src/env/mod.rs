pub mod config;
pub mod installer;
pub mod probe;
pub mod providers;

use crate::{
    Fault,
    adapter::{AdapterRegistry, ProjectChecks},
    maven::{MavenSettings, Runner},
    store::{Config, Store},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

pub use config::{EnvConfig, ManagedToolchain, MirrorPreset, ResolutionPolicy};
pub use installer::InstallStrategy;

const CHECK_CACHE_TTL: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EnvCategory {
    Runtime,
    BuildTool,
    PackageManager,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EnvStatus {
    Available,
    Partial,
    Missing,
    Disabled,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EnvSource {
    ConfigOverride,
    SystemPath,
    UserManager,
    QuakerManaged,
}

/// Static descriptor for a runtime environment or toolchain provider.
#[derive(Clone, Debug)]
pub struct EnvDescriptor {
    pub id: &'static str,
    pub name: &'static str,
    pub category: EnvCategory,
    pub category_label: &'static str,
    pub recommended_version: &'static str,
    pub related_kinds: &'static [&'static str],
    pub dependencies: &'static [&'static str],
    pub default_enabled: bool,
    pub installable: bool,
}

/// Probe result for a single environment.
#[derive(Clone, Debug)]
pub struct EnvProbeResult {
    pub status: EnvStatus,
    pub version: Option<String>,
    pub source: Option<EnvSource>,
    pub path: Option<PathBuf>,
    pub home_dir: Option<PathBuf>,
    pub hint: Option<String>,
}

/// Context passed to `EnvironmentProvider::probe` and `resolve`.
#[derive(Clone, Copy)]
pub struct ProbeContext<'a> {
    pub config: &'a EnvConfig,
    pub search_dirs: &'a [(PathBuf, EnvSource)],
}

/// Resolved executable and extra environment variables for launching builds/apps.
#[derive(Clone, Debug)]
pub struct ResolvedEnv {
    pub env_id: &'static str,
    pub executable: PathBuf,
    pub source: EnvSource,
    pub version: Option<String>,
    pub env_vars: BTreeMap<String, String>,
    pub path_prepend: Option<PathBuf>,
}

/// Extensible runtime environment / toolchain provider interface.
pub trait EnvironmentProvider: Send + Sync {
    fn descriptor(&self) -> &EnvDescriptor;
    fn probe(&self, ctx: &ProbeContext<'_>) -> EnvProbeResult;
    fn resolve(&self, ctx: &ProbeContext<'_>) -> Result<ResolvedEnv>;
    fn install_strategy(&self) -> Option<InstallStrategy>;
}

/// Registry holding all supported environment providers.
pub struct EnvRegistry {
    providers: Vec<Box<dyn EnvironmentProvider>>,
}

impl EnvRegistry {
    pub fn builtin() -> Self {
        Self {
            providers: providers::builtin_providers(),
        }
    }

    pub fn providers(&self) -> &[Box<dyn EnvironmentProvider>] {
        &self.providers
    }

    pub fn get(&self, id: &str) -> Option<&dyn EnvironmentProvider> {
        self.providers
            .iter()
            .find(|p| p.descriptor().id == id)
            .map(|p| p.as_ref())
    }
}

/// Helper used by project adapters and `EnvManager` to locate active toolchains.
pub struct EnvResolver {
    registry: EnvRegistry,
    config: EnvConfig,
    search_dirs: Vec<(PathBuf, EnvSource)>,
    probe_cache: Mutex<BTreeMap<String, Option<EnvProbeResult>>>,
    resolutions: Mutex<BTreeMap<&'static str, Result<ResolvedEnv, String>>>,
}

impl EnvResolver {
    pub fn load() -> Result<Self> {
        Ok(Self::from_config(EnvConfig::load()?))
    }

    pub fn from_config(config: EnvConfig) -> Self {
        let search_dirs = probe::search_directories(config.scan_user_managers);
        Self {
            registry: EnvRegistry::builtin(),
            config,
            search_dirs,
            probe_cache: Mutex::default(),
            resolutions: Mutex::default(),
        }
    }

    pub fn config(&self) -> &EnvConfig {
        &self.config
    }

    pub fn registry(&self) -> &EnvRegistry {
        &self.registry
    }

    pub fn is_enabled(&self, env_id: &str) -> bool {
        let default = self
            .registry
            .get(env_id)
            .is_some_and(|p| p.descriptor().default_enabled);
        self.config.is_enabled(env_id, default)
    }

    pub fn probe(&self, env_id: &str) -> Option<EnvProbeResult> {
        if let Some(cached) = self.probe_cache.lock().unwrap().get(env_id).cloned() {
            return cached;
        }
        let provider = self.registry.get(env_id)?;
        let ctx = ProbeContext {
            config: &self.config,
            search_dirs: &self.search_dirs,
        };
        let result = Some(provider.probe(&ctx));
        self.probe_cache
            .lock()
            .unwrap()
            .insert(env_id.to_owned(), result.clone());
        result
    }

    pub fn resolve(&self, env_id: &str) -> Result<ResolvedEnv> {
        let provider = self
            .registry
            .get(env_id)
            .with_context(|| format!("未知运行环境：{env_id}"))?;
        let ctx = ProbeContext {
            config: &self.config,
            search_dirs: &self.search_dirs,
        };
        let desc = provider.descriptor();
        self.resolutions
            .lock()
            .unwrap()
            .entry(desc.id)
            .or_insert_with(|| provider.resolve(&ctx).map_err(|err| err.to_string()))
            .clone()
            .map_err(|detail| toolchain_missing(env_id, desc.name, &detail))
    }

    pub(crate) fn resolve_maven(&self, java_home: &Path) -> Result<ResolvedEnv> {
        let ctx = ProbeContext {
            config: &self.config,
            search_dirs: &self.search_dirs,
        };
        providers::maven_with_home(&ctx, java_home)
            .map_err(|error| toolchain_missing("maven", "Apache Maven", &error.to_string()))
    }

    /// Merge resolved `path_prepend` directories with the current process `PATH`.
    pub fn merged_path(&self, prepends: &[PathBuf]) -> Result<std::ffi::OsString> {
        let mut dirs: Vec<PathBuf> = prepends
            .iter()
            .filter(|dir| !dir.as_os_str().is_empty())
            .cloned()
            .collect();
        for (dir, _) in &self.search_dirs {
            if !dirs.contains(dir) {
                dirs.push(dir.clone());
            }
        }
        if let Some(existing) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&existing) {
                if !dirs.contains(&dir) {
                    dirs.push(dir);
                }
            }
        }
        Ok(std::env::join_paths(dirs)?)
    }
}

/// Construct a standardized `TOOLCHAIN_MISSING` error understood by IPC, CLI, and Desktop UI.
pub fn toolchain_missing(env_id: &str, env_name: &str, detail: &str) -> anyhow::Error {
    Fault(
        "TOOLCHAIN_MISSING",
        format!("缺少 {env_name} 运行环境 [{env_id}]：{detail}"),
    )
    .into()
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct EnvItem {
    pub id: String,
    pub name: String,
    pub category: EnvCategory,
    pub category_label: String,
    pub enabled: bool,
    pub status: EnvStatus,
    pub version: Option<String>,
    pub recommended_version: String,
    pub source: Option<EnvSource>,
    pub path: Option<PathBuf>,
    pub home_dir: Option<PathBuf>,
    pub installable: bool,
    pub can_uninstall: bool,
    pub dependencies: Vec<String>,
    pub related_projects: usize,
    pub hint: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct HostCheck {
    pub id: String,
    pub name: String,
    pub ok: bool,
    pub detail: String,
    pub hint: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ProjectEnvIssue {
    pub project_id: String,
    pub project_name: String,
    pub kind: String,
    pub env_id: Option<String>,
    pub message: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct EnvCheckSnapshot {
    pub checked_at_ms: u64,
    pub auto_preflight_check: bool,
    pub scan_user_managers: bool,
    pub policy: ResolutionPolicy,
    pub mirror: MirrorPreset,
    pub custom_mirror_url: Option<String>,
    pub toolchains_dir: PathBuf,
    pub host_checks: Vec<HostCheck>,
    pub environments: Vec<EnvItem>,
    pub project_issues: Vec<ProjectEnvIssue>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallPhase {
    Queued,
    FetchingMetadata,
    Downloading,
    Verifying,
    Extracting,
    Configuring,
    Done,
    Failed,
    Cancelled,
}

impl InstallPhase {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Cancelled)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct EnvInstallJob {
    pub job_id: String,
    pub env_id: String,
    pub env_name: String,
    pub version: Option<String>,
    pub phase: InstallPhase,
    pub downloaded_bytes: Option<u64>,
    pub total_bytes: Option<u64>,
    pub message: String,
    pub retryable: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnvConfigPatch {
    pub auto_preflight_check: Option<bool>,
    pub scan_user_managers: Option<bool>,
    pub policy: Option<ResolutionPolicy>,
    pub mirror: Option<MirrorPreset>,
    pub custom_mirror_url: Option<Option<String>>,
    #[serde(default)]
    pub toggle_env: Option<(String, bool)>,
}

struct JobEntry {
    reserved_envs: Vec<String>,
    committing: bool,
    snapshot: EnvInstallJob,
    cancel: Arc<AtomicBool>,
}

#[derive(Default)]
struct CheckCache {
    generation: u64,
    snapshot: Option<(Instant, EnvCheckSnapshot)>,
}

impl CheckCache {
    fn invalidate(&mut self) {
        self.generation += 1;
        self.snapshot = None;
    }
}

#[derive(Default)]
pub struct EnvManager {
    jobs: Arc<Mutex<Vec<JobEntry>>>,
    cached_check: Arc<Mutex<CheckCache>>,
}

impl EnvManager {
    pub fn invalidate_cache(&self) {
        self.cached_check.lock().unwrap().invalidate();
    }

    pub fn check(
        &self,
        db: &Store,
        adapters: &AdapterRegistry,
        refresh: bool,
    ) -> Result<EnvCheckSnapshot> {
        let generation = {
            let cache = self.cached_check.lock().unwrap();
            if !refresh
                && let Some((at, snap)) = &cache.snapshot
                && at.elapsed() < CHECK_CACHE_TTL
            {
                return Ok(snap.clone());
            }
            cache.generation
        };

        let resolver = EnvResolver::load()?;
        let cfg = resolver.config();
        let projects = db.project_prereqs()?;

        let mut actively_required_envs: HashSet<&'static str> = HashSet::new();
        let preflight_maven = projects
            .iter()
            .any(|p| p.kind == "maven")
            .then(|| MavenSettings::load().ok())
            .flatten();
        for p in &projects {
            let root = std::path::Path::new(&p.root);
            match p.kind.as_str() {
                "maven" => {
                    actively_required_envs.insert("jdk");
                    if let Some(ref settings) = preflight_maven {
                        if let Some(tool) = settings.required_tool(p.module_dir(), root) {
                            actively_required_envs.insert(tool);
                        }
                    } else {
                        actively_required_envs.insert("maven");
                    }
                }
                "gradle" => {
                    actively_required_envs.insert("jdk");
                    if let Some(tool) = crate::gradle::required_tool(root) {
                        actively_required_envs.insert(tool);
                    }
                }
                "cargo" => {
                    actively_required_envs.insert("rust");
                }
                "node" => match crate::node::detect_manager(root).unwrap_or("npm") {
                    "bun" => {
                        actively_required_envs.insert("bun");
                    }
                    "pnpm" => {
                        actively_required_envs.insert("node");
                        actively_required_envs.insert("pnpm");
                    }
                    "yarn" => {
                        actively_required_envs.insert("node");
                        actively_required_envs.insert("yarn");
                    }
                    _ => {
                        actively_required_envs.insert("node");
                    }
                },
                _ => {}
            }
        }
        let effective_enabled = |desc: &EnvDescriptor| -> bool {
            cfg.enabled_envs
                .get(desc.id)
                .copied()
                .unwrap_or_else(|| desc.default_enabled || actively_required_envs.contains(desc.id))
        };

        let ctx = ProbeContext {
            config: cfg,
            search_dirs: &resolver.search_dirs,
        };

        let providers = resolver.registry().providers();
        let (probe_results, host_checks) = std::thread::scope(|scope| {
            let host_handle = scope.spawn(probe::check_host_capabilities);
            let handles: Vec<_> = providers
                .iter()
                .map(|provider| {
                    let desc = provider.descriptor();
                    let enabled = effective_enabled(desc);
                    scope.spawn(move || {
                        if enabled {
                            provider.probe(&ctx)
                        } else {
                            EnvProbeResult {
                                status: EnvStatus::Disabled,
                                version: None,
                                source: None,
                                path: None,
                                home_dir: None,
                                hint: Some("已关闭检查；需要时可随时打开开关".into()),
                            }
                        }
                    })
                })
                .collect();
            let results: Vec<_> = handles
                .into_iter()
                .map(|h| h.join().expect("env probe thread"))
                .collect();
            let hosts = host_handle.join().expect("host check thread");
            (results, hosts)
        });

        let checks = ProjectChecks {
            missing: providers
                .iter()
                .zip(&probe_results)
                .filter(|(_, probe)| probe.status == EnvStatus::Missing)
                .map(|(provider, _)| provider.descriptor().id)
                .collect(),
            maven: std::cell::LazyCell::new(MavenSettings::load),
        };
        let mut environments = Vec::with_capacity(providers.len());
        for (provider, probe_result) in providers.iter().zip(probe_results) {
            let desc = provider.descriptor();
            let enabled = effective_enabled(desc);
            let related_projects = projects
                .iter()
                .filter(|p| desc.related_kinds.contains(&p.kind.as_str()))
                .filter(|p| match desc.id {
                    "maven" | "mvnd" => checks.maven.as_ref().is_ok_and(|settings| {
                        (settings.runner(p.module_dir()) == Runner::Mvnd) == (desc.id == "mvnd")
                    }),
                    "bun" | "pnpm" | "yarn" => {
                        crate::node::detect_manager(std::path::Path::new(&p.root)).ok()
                            == Some(desc.id)
                    }
                    "node" => {
                        crate::node::detect_manager(std::path::Path::new(&p.root)).ok()
                            != Some("bun")
                    }
                    _ => true,
                })
                .map(|p| &p.project_id)
                .collect::<HashSet<_>>()
                .len();
            let can_uninstall = cfg.managed.contains_key(desc.id) && desc.id != "rust";
            environments.push(EnvItem {
                id: desc.id.to_owned(),
                name: desc.name.to_owned(),
                category: desc.category,
                category_label: desc.category_label.to_owned(),
                enabled,
                status: probe_result.status,
                version: probe_result.version,
                recommended_version: desc.recommended_version.to_owned(),
                source: probe_result.source,
                path: probe_result.path,
                home_dir: probe_result.home_dir,
                installable: desc.installable,
                can_uninstall,
                dependencies: desc.dependencies.iter().map(|s| (*s).to_owned()).collect(),
                related_projects,
                hint: probe_result.hint,
            });
        }

        // Cross-check: if JDK is missing, mark available Maven / Gradle as Partial so hint stays accurate.
        let jdk_missing = environments
            .iter()
            .any(|e| e.id == "jdk" && e.enabled && e.status == EnvStatus::Missing);
        if jdk_missing {
            for tool_id in ["maven", "gradle"] {
                if let Some(item) = environments.iter_mut().find(|e| e.id == tool_id)
                    && item.status == EnvStatus::Available
                {
                    item.status = EnvStatus::Partial;
                    item.hint = Some(format!(
                        "已找到 {}，但缺少可用 JDK（JAVA_HOME）",
                        if tool_id == "maven" { "mvn" } else { "gradle" }
                    ));
                }
            }
        }

        let mut project_issues = Vec::new();
        let mut seen_issues = HashSet::new();
        for project in &projects {
            if let Some(adapter) = adapters.get(&project.kind) {
                for issue in adapter.check_prereqs(project, &checks) {
                    let key = (
                        issue.project_id.clone(),
                        issue.env_id.clone(),
                        issue.message.clone(),
                    );
                    if seen_issues.insert(key) {
                        project_issues.push(issue);
                    }
                }
            }
        }

        let checked_at_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;

        let snapshot = EnvCheckSnapshot {
            checked_at_ms,
            auto_preflight_check: cfg.auto_preflight_check,
            scan_user_managers: cfg.scan_user_managers,
            policy: cfg.policy,
            mirror: cfg.mirror,
            custom_mirror_url: cfg.custom_mirror_url.clone(),
            toolchains_dir: crate::platform::toolchains_dir()?,
            host_checks,
            environments,
            project_issues,
        };

        let mut cache = self.cached_check.lock().unwrap();
        if cache.generation == generation {
            cache.snapshot = Some((Instant::now(), snapshot.clone()));
        }
        Ok(snapshot)
    }

    pub fn configure(&self, patch: EnvConfigPatch) -> Result<EnvConfig> {
        let mut cache = self.cached_check.lock().unwrap();
        let mut cfg = EnvConfig::load()?;
        let registry = EnvRegistry::builtin();
        if let Some(auto) = patch.auto_preflight_check {
            cfg.auto_preflight_check = auto;
        }
        if let Some(scan) = patch.scan_user_managers {
            cfg.scan_user_managers = scan;
        }
        if let Some(policy) = patch.policy {
            cfg.policy = policy;
        }
        if let Some(mirror) = patch.mirror {
            cfg.mirror = mirror;
        }
        if let Some(url) = patch.custom_mirror_url {
            cfg.custom_mirror_url = url;
        }
        if let Some((env_id, enabled)) = patch.toggle_env {
            ensure!(
                registry.get(&env_id).is_some(),
                crate::invalid(format!("未知运行环境 {env_id}"))
            );
            cfg.enabled_envs.insert(env_id, enabled);
        }
        cfg.save().map_err(crate::invalid)?;
        cache.invalidate();
        Ok(cfg)
    }

    pub fn start_install(
        &self,
        env_id: &str,
        version: Option<String>,
        include_deps: bool,
    ) -> Result<EnvInstallJob> {
        let registry = EnvRegistry::builtin();
        let provider = registry
            .get(env_id)
            .ok_or_else(|| crate::invalid(format!("未知运行环境：{env_id}")))?;
        let desc = provider.descriptor();
        ensure!(
            desc.installable && provider.install_strategy().is_some(),
            crate::invalid(format!("{} 不支持自动安装", desc.name))
        );

        // Determine install queue (missing dependencies first when requested).
        let mut queue: Vec<(String, Option<String>)> = Vec::new();
        if include_deps && !desc.dependencies.is_empty() {
            let resolver = EnvResolver::load()?;
            for &dep_id in desc.dependencies {
                let dep_missing = resolver
                    .probe(dep_id)
                    .is_none_or(|p| p.status == EnvStatus::Missing);
                if dep_missing {
                    queue.push((dep_id.to_owned(), None));
                }
            }
        }
        queue.push((env_id.to_owned(), version.clone()));

        let job_id = Uuid::new_v4().to_string();
        let cancel = Arc::new(AtomicBool::new(false));
        let initial = EnvInstallJob {
            job_id: job_id.clone(),
            env_id: env_id.to_owned(),
            env_name: desc.name.to_owned(),
            version,
            phase: InstallPhase::Queued,
            downloaded_bytes: None,
            total_bytes: None,
            message: "已加入安装队列…".into(),
            retryable: false,
        };

        {
            let mut jobs = self.jobs.lock().unwrap();
            let busy = jobs.iter().any(|j| {
                !j.snapshot.phase.is_terminal()
                    && queue.iter().any(|(id, _)| j.reserved_envs.contains(id))
            });
            if busy {
                return Err(Fault("BUSY", format!("{} 正在安装中", desc.name)).into());
            }
            let mut cache = self.cached_check.lock().unwrap();
            let mut cfg = EnvConfig::load()?;
            for (id, _) in &queue {
                cfg.enabled_envs.insert(id.clone(), true);
            }
            cfg.save()?;
            cache.invalidate();

            // Keep history bounded so repeated installs don't grow unbounded.
            if jobs.len() >= 16 {
                jobs.retain(|j| !j.snapshot.phase.is_terminal());
            }
            jobs.push(JobEntry {
                reserved_envs: queue.iter().map(|(id, _)| id.clone()).collect(),
                committing: false,
                snapshot: initial.clone(),
                cancel: Arc::clone(&cancel),
            });
        }

        let jobs_ref = Arc::clone(&self.jobs);
        let cached_check = Arc::clone(&self.cached_check);
        let job_id_bg = job_id.clone();
        let total_steps = queue.len();

        std::thread::spawn(move || {
            let registry = EnvRegistry::builtin();
            let mut final_error: Option<String> = None;

            for (idx, (step_id, step_ver)) in queue.into_iter().enumerate() {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                let Some(step_provider) = registry.get(&step_id) else {
                    final_error = Some(format!("未知运行环境：{step_id}"));
                    break;
                };
                let Some(strategy) = step_provider.install_strategy() else {
                    final_error = Some(format!(
                        "{} 不支持自动安装",
                        step_provider.descriptor().name
                    ));
                    break;
                };
                let prefix = if total_steps > 1 {
                    format!("步骤 {}/{total_steps} · ", idx + 1)
                } else {
                    String::new()
                };

                let Ok(current_cfg) = EnvConfig::load() else {
                    final_error = Some("读取 toolchains.toml 失败".into());
                    break;
                };
                let resolver = EnvResolver::from_config(current_cfg.clone());
                let mut progress_cb = |phase: InstallPhase,
                                       downloaded: Option<u64>,
                                       total: Option<u64>,
                                       msg: String| {
                    let mut jobs = jobs_ref.lock().unwrap();
                    if let Some(entry) = jobs.iter_mut().find(|j| j.snapshot.job_id == job_id_bg) {
                        entry.snapshot.phase = phase;
                        entry.snapshot.downloaded_bytes = downloaded;
                        entry.snapshot.total_bytes = total;
                        entry.snapshot.message = format!("{prefix}{msg}");
                    }
                };
                let begin_commit = || {
                    let mut jobs = jobs_ref.lock().unwrap();
                    let entry = jobs
                        .iter_mut()
                        .find(|job| job.snapshot.job_id == job_id_bg)
                        .context("安装任务不存在")?;
                    ensure!(!cancel.load(Ordering::Relaxed), "安装已取消");
                    entry.committing = true;
                    Ok(())
                };
                let mut install_ctx = installer::InstallContext {
                    env_id: &step_id,
                    version: step_ver.as_deref(),
                    mirror: current_cfg.mirror,
                    custom_mirror_url: current_cfg.custom_mirror_url.as_deref(),
                    cancel: &cancel,
                    begin_commit: &begin_commit,
                    resolver: &resolver,
                    on_progress: &mut progress_cb,
                };

                let result = installer::execute_install(&strategy, &mut install_ctx, |managed| {
                    let mut cache = cached_check.lock().unwrap();
                    let mut updated = EnvConfig::load()?;
                    let previous = updated.managed.insert(step_id.clone(), managed);
                    updated.save()?;
                    cache.invalidate();
                    Ok(previous)
                });
                if let Err(err) = result {
                    final_error = Some(format!("{err:#}"));
                    break;
                }
                if idx + 1 < total_steps {
                    let mut jobs = jobs_ref.lock().unwrap();
                    if let Some(entry) =
                        jobs.iter_mut().find(|job| job.snapshot.job_id == job_id_bg)
                    {
                        entry.committing = false;
                    }
                }
            }

            let mut jobs = jobs_ref.lock().unwrap();
            if let Some(entry) = jobs.iter_mut().find(|j| j.snapshot.job_id == job_id_bg) {
                if cancel.load(Ordering::Relaxed) {
                    entry.snapshot.phase = InstallPhase::Cancelled;
                    entry.snapshot.message = "安装已取消".into();
                    entry.snapshot.retryable = true;
                } else if let Some(err) = final_error {
                    entry.snapshot.phase = InstallPhase::Failed;
                    entry.snapshot.message = err;
                    entry.snapshot.retryable = true;
                } else {
                    entry.snapshot.phase = InstallPhase::Done;
                    entry.snapshot.message = "安装与校验完成，已立即可用。".into();
                    entry.snapshot.retryable = false;
                }
            }
        });

        Ok(initial)
    }

    pub fn install_status(&self, job_id: Option<&str>) -> Vec<EnvInstallJob> {
        let jobs = self.jobs.lock().unwrap();
        jobs.iter()
            .filter(|j| job_id.is_none_or(|id| j.snapshot.job_id == id))
            .map(|j| j.snapshot.clone())
            .collect()
    }

    pub fn cancel_install(&self, job_id: &str) -> Result<EnvInstallJob> {
        let mut jobs = self.jobs.lock().unwrap();
        let entry = jobs
            .iter_mut()
            .find(|j| j.snapshot.job_id == job_id)
            .ok_or_else(|| Fault("NOT_FOUND", "安装任务不存在".into()))?;
        ensure!(
            !entry.snapshot.phase.is_terminal(),
            crate::invalid("该安装任务已结束")
        );
        ensure!(
            !entry.committing,
            Fault("BUSY", "安装正在生效，请等待完成".into())
        );
        entry.cancel.store(true, Ordering::Relaxed);
        entry.snapshot.message = "正在取消安装…".into();
        Ok(entry.snapshot.clone())
    }

    pub fn uninstall(&self, env_id: &str, active_configs: &[Config]) -> Result<()> {
        ensure!(
            env_id != "rust",
            crate::invalid("Rust 工具链由 rustup 管理，请使用 rustup self uninstall")
        );
        let jobs = self.jobs.lock().unwrap();
        if jobs.iter().any(|j| {
            !j.snapshot.phase.is_terminal() && j.reserved_envs.iter().any(|id| id == env_id)
        }) {
            return Err(Fault("BUSY", "该工具链正在安装中，无法卸载".into()).into());
        }
        let registry = EnvRegistry::builtin();
        {
            let provider = registry
                .get(env_id)
                .ok_or_else(|| crate::invalid("未知运行环境"))?;
            let related = provider.descriptor().related_kinds;
            let in_use = active_configs
                .iter()
                .any(|c| c.current_run.is_some() && related.contains(&c.kind.as_str()));
            if in_use {
                return Err(
                    Fault("BUSY", "当前有运行中或构建中的关联实例，无法卸载".into()).into(),
                );
            }
        }

        let mut cache = self.cached_check.lock().unwrap();
        let mut cfg = EnvConfig::load()?;
        let managed = cfg
            .managed
            .remove(env_id)
            .ok_or_else(|| Fault("NOT_FOUND", "未找到 Quaker 托管的该工具链版本".into()))?;
        let root = crate::platform::toolchains_dir()?;
        installer::check_managed_location(&root, env_id, &managed.install_dir)?;
        if managed.install_dir.exists() {
            fs::remove_dir_all(&managed.install_dir)
                .with_context(|| format!("移除托管目录 {} 失败", managed.install_dir.display()))?;
        }
        cfg.save()?;
        cache.invalidate();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolver_respects_policy_between_system_and_managed() {
        let dir = tempfile::tempdir().unwrap();
        let sys_dir = dir.path().join("sys");
        let mgr_dir = dir.path().join("mgr");
        fs::create_dir_all(&sys_dir).unwrap();
        fs::create_dir_all(&mgr_dir).unwrap();

        let bin_name = if cfg!(windows) { "node.cmd" } else { "node" };
        let sys_bin = sys_dir.join(bin_name);
        let mgr_bin = mgr_dir.join(bin_name);
        let script = if cfg!(windows) {
            "@echo off\r\necho v20.11.0\r\n"
        } else {
            "#!/bin/sh\necho v20.11.0\n"
        };
        let mgr_script = if cfg!(windows) {
            "@echo off\r\necho v22.14.0\r\n"
        } else {
            "#!/bin/sh\necho v22.14.0\n"
        };
        fs::write(&sys_bin, script).unwrap();
        fs::write(&mgr_bin, mgr_script).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&sys_bin, fs::Permissions::from_mode(0o755)).unwrap();
            fs::set_permissions(&mgr_bin, fs::Permissions::from_mode(0o755)).unwrap();
        }

        let mut cfg = EnvConfig {
            scan_user_managers: false,
            policy: ResolutionPolicy::SystemFirst,
            managed: BTreeMap::from([(
                "node".into(),
                ManagedToolchain {
                    version: "22.14.0".into(),
                    install_dir: mgr_dir.clone(),
                    executable: mgr_bin.clone(),
                    home_dir: None,
                },
            )]),
            ..EnvConfig::default()
        };

        let search = vec![(sys_dir.clone(), EnvSource::SystemPath)];
        let provider = providers::NodeProvider::default();

        let sys_res = provider
            .resolve(&ProbeContext {
                config: &cfg,
                search_dirs: &search,
            })
            .unwrap();
        assert_eq!(sys_res.source, EnvSource::SystemPath);
        assert_eq!(sys_res.executable, sys_bin);

        cfg.policy = ResolutionPolicy::ManagedFirst;
        let mgr_res = provider
            .resolve(&ProbeContext {
                config: &cfg,
                search_dirs: &search,
            })
            .unwrap();
        assert_eq!(mgr_res.source, EnvSource::QuakerManaged);
        assert_eq!(mgr_res.executable, mgr_bin);
    }
}
