mod adapter;
mod cargo;
mod catalog;
pub mod cli;
#[cfg(all(target_os = "linux", feature = "gui"))]
pub use platform::desktop_entry;
pub mod env;
mod gradle;
#[cfg(feature = "gui")]
pub mod gui;
pub mod hotswap;
mod jvm;
pub mod launcher;
mod maven;
pub use maven::{BuildChange, BuildPreferences, BuildPreferencesView, KotlinMode, Runner};
pub mod mcp;
mod node;
pub mod orchestration;
pub mod platform;
pub mod reload;
pub mod runtime;
mod service;
mod store;
pub mod update;
pub use orchestration::{
    BlueprintLocalTarget, ImportStackResult, OrchestrationNodeState, OrchestrationSnapshot,
    ResolvedBlueprint, compute_layers, parse_and_resolve_blueprint,
};
pub use store::{
    ReadinessProbe, Stack, StackEdge, StackEnvVar, StackItem, StackItemInput,
    effective_stack_member_env, resolve_env_interpolation,
};

use anyhow::{Context, Result, ensure};
use platform::{UnixListener, UnixStream};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::{
    collections::HashSet,
    fmt,
    fs::{self, File},
    io::{BufRead, BufReader, ErrorKind, Read, Seek, SeekFrom, Write},
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex, RwLock, mpsc},
    time::{Duration, SystemTime},
};
use store::{Config, Run, Store};

#[derive(Debug)]
struct Fault(&'static str, String);
impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.1)
    }
}
impl std::error::Error for Fault {}
fn invalid(e: impl fmt::Display) -> Fault {
    Fault("INVALID", e.to_string())
}
fn system(e: impl fmt::Display) -> Fault {
    Fault("SYSTEM", e.to_string())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    version: u32,
    method: String,
    params: Value,
}

// Explicit input structs keep unexpected parameters from silently changing intent.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Import {
    path: PathBuf,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ByConfig {
    config_id: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StartParams {
    config_id: String,
    #[serde(default)]
    stack_id: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ArgumentKind {
    #[default]
    App,
    Jvm,
    Env,
}

impl ArgumentKind {
    fn check_project_kind(self, kind: &str) -> Result<()> {
        ensure!(
            self != Self::Jvm || adapter::supports_jvm_args(kind),
            invalid("JVM 参数仅支持 Maven 或 Gradle 项目")
        );
        Ok(())
    }

    fn settings_key(self, kind: &str) -> Result<String> {
        validate_kind(kind)?;
        self.check_project_kind(kind)?;
        Ok(match self {
            Self::App => kind.to_owned(),
            Self::Jvm => format!("{kind}:jvm"),
            Self::Env => format!("{kind}:env"),
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Configure {
    config_id: String,
    args: Value,
    #[serde(default)]
    argument_kind: ArgumentKind,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ByRun {
    config_id: String,
    run_id: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ByRuns {
    config_id: String,
    run_ids: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct DeletedRuns {
    pub deleted_count: usize,
    pub cleanup_pending: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct DeletedProject {
    pub project_id: String,
    pub deleted_configs: usize,
    pub deleted_runs: usize,
    pub cleanup_pending: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeleteProjectParams {
    project_id: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ByStack {
    stack_id: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateStackParams {
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    items: Vec<StackItemInput>,
    #[serde(default)]
    env: Vec<StackEnvVar>,
    #[serde(default)]
    failure_policy: Option<String>,
    #[serde(default)]
    edges: Option<Vec<StackEdge>>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateStackParams {
    stack_id: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    items: Option<Vec<StackItemInput>>,
    #[serde(default)]
    env: Option<Vec<StackEnvVar>>,
    #[serde(default)]
    failure_policy: Option<String>,
    #[serde(default)]
    edges: Option<Vec<StackEdge>>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CloneStackParams {
    stack_id: String,
    #[serde(default)]
    name: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct StackActionItem {
    pub config_id: String,
    pub action: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run: Option<Run>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct StackActionReport {
    pub stack_id: String,
    pub results: Vec<StackActionItem>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Logs {
    run_id: String,
    stream: String,
    #[serde(default)]
    known_len: Option<u64>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateGroup {
    name: String,
    #[serde(default)]
    project_ids: Vec<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Members {
    group_id: String,
    project_ids: Vec<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ByGroup {
    group_id: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ByProject {
    project_id: String,
    #[serde(default)]
    argument_kind: ArgumentKind,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectArgs {
    project_id: String,
    args: Value,
    #[serde(default)]
    argument_kind: ArgumentKind,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TypeArgs {
    kind: String,
    args: Value,
    #[serde(default)]
    argument_kind: ArgumentKind,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ByType {
    kind: String,
    #[serde(default)]
    argument_kind: ArgumentKind,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct EnvCheckParams {
    #[serde(default)]
    refresh: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EnvInstallParams {
    env_id: String,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    include_deps: bool,
}
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct EnvInstallStatusParams {
    #[serde(default)]
    job_id: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EnvByJobParams {
    job_id: String,
}
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LogRetentionPolicy {
    #[serde(default = "default_retention_auto")]
    pub auto_cleanup: bool,
    /// Maximum age in days for finished run logs (`0` disables age-based pruning).
    #[serde(default = "default_retention_days")]
    pub max_age_days: u32,
    /// Maximum total size in MiB across finished run logs (`0` disables size-based pruning).
    #[serde(default = "default_retention_mb")]
    pub max_total_mb: u64,
}

fn default_retention_auto() -> bool {
    true
}

fn default_retention_days() -> u32 {
    7
}

fn default_retention_mb() -> u64 {
    1024
}

impl Default for LogRetentionPolicy {
    fn default() -> Self {
        Self {
            auto_cleanup: default_retention_auto(),
            max_age_days: default_retention_days(),
            max_total_mb: default_retention_mb(),
        }
    }
}

impl LogRetentionPolicy {
    pub fn normalized(self) -> Self {
        Self {
            auto_cleanup: self.auto_cleanup,
            max_age_days: self.max_age_days.min(365),
            max_total_mb: self.max_total_mb.min(102_400),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct LogStorageStats {
    pub total_bytes: u64,
    pub cleanable_bytes: u64,
    pub finished_runs: usize,
    pub active_runs: usize,
    pub expired_runs: usize,
    pub expired_bytes: u64,
    pub policy: LogRetentionPolicy,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct LogCleanupReport {
    pub deleted_runs: usize,
    pub freed_bytes: u64,
    pub cleanup_pending: bool,
    pub stats: LogStorageStats,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ImportStackParams {
    blueprint: Value,
    #[serde(default)]
    name: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct CleanupLogsParams {
    #[serde(default)]
    force_all: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EnvByIdParams {
    env_id: String,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReloadStatusParams {
    #[serde(default)]
    config_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetWatchParams {
    config_id: String,
    enabled: bool,
}

fn validate_kind(kind: &str) -> Result<()> {
    ensure!(
        adapter::AdapterRegistry::builtin().get(kind).is_some(),
        invalid("未知项目类型")
    );
    Ok(())
}

fn valid_args(args: &[String]) -> Result<()> {
    ensure!(
        !args.iter().any(|s| s.contains('\0')),
        invalid("参数包含 NUL")
    );
    Ok(())
}

fn override_args(value: Value, argument_kind: ArgumentKind) -> Result<Option<Vec<String>>> {
    let args: Option<Vec<String>> = decode(value)?;
    let values = args.as_deref().unwrap_or_default();
    valid_args(values)?;
    match argument_kind {
        ArgumentKind::Jvm => maven::validate_jvm_args(values).map_err(invalid)?,
        ArgumentKind::Env => {
            for entry in values {
                store::validate_env_entry(entry)?;
            }
        }
        ArgumentKind::App => {}
    }
    Ok(args)
}

fn decode<T: serde::de::DeserializeOwned>(v: Value) -> Result<T> {
    Ok(serde_json::from_value(v).map_err(invalid)?)
}

pub(crate) struct Backend {
    pub(crate) db: Store,
    pub(crate) state_dir: PathBuf,
    pub(crate) runs: PathBuf,
    pending_log_deletions: PathBuf,
    retention_path: PathBuf,
    busy: Mutex<HashSet<String>>,
    cpu_history: Mutex<runtime::CpuHistory>,
    adapters: adapter::AdapterRegistry,
    env_mgr: env::EnvManager,
    pub(crate) orchestration: orchestration::OrchestrationHub,
    pub(crate) watch_hub: reload::WatchHub,
    // Taking the sender closes admission to new requests.
    restart_reply: RwLock<Option<mpsc::Sender<UnixStream>>>,
}
struct Reservation<'a> {
    backend: &'a Backend,
    key: String,
}
impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        self.backend.busy.lock().unwrap().remove(&self.key);
    }
}
impl Backend {
    fn reserve(&self, id: &str) -> Result<Reservation<'_>> {
        if !self.busy.lock().unwrap().insert(id.into()) {
            return Err(Fault("BUSY", "该配置有操作正在执行".into()).into());
        }
        Ok(Reservation {
            backend: self,
            key: id.into(),
        })
    }

    pub(crate) fn refresh(&self, id: &str) -> Result<Config> {
        self.refresh_observed(id).map(|(config, _)| config)
    }

    fn refresh_observed(&self, id: &str) -> Result<(Config, Option<service::Observation>)> {
        let cfg = self.db.config(id)?;
        if let Some(run) = &cfg.current_run {
            let observed = service::observe(run);
            let (status, detail, observation) = match observed {
                Ok(obs) => {
                    if run.invocation.is_none()
                        && let Some(invocation) = &obs.invocation
                    {
                        self.db.bind_invocation(&run.id, invocation)?;
                    }
                    (obs.status, obs.detail.clone(), Some(obs))
                }
                Err(e) => ("unknown", e.to_string(), None),
            };
            if run.status != status || run.detail != detail {
                self.db.set(&run.id, status, &detail)?;
            }
            return Ok((self.db.config(id)?, observation));
        }
        Ok((cfg, None))
    }

    fn view(&self, id: &str) -> Result<Config> {
        let Ok(_guard) = self.reserve(id) else {
            return self.db.config(id);
        };
        self.refresh(id)
    }

    fn runtime_dashboard(&self) -> Result<runtime::Snapshot> {
        // Serialize concurrent clients so a delayed response cannot seed an older baseline.
        let mut history = self.cpu_history.lock().unwrap();
        let mut snapshot = match self.collect_runtime_snapshot() {
            Ok(snapshot) => snapshot,
            Err(error) => {
                *history = runtime::CpuHistory::default();
                return Err(error);
            }
        };
        history.finish(&mut snapshot);
        Ok(snapshot)
    }

    fn collect_runtime_snapshot(&self) -> Result<runtime::Snapshot> {
        let mut snapshot = runtime::Snapshot::new();
        let mut sockets = runtime::SocketTables::default();
        for id in self.db.active_config_ids()? {
            let (config, observation) = match self.reserve(&id) {
                Ok(_guard) => self.refresh_observed(&id)?,
                Err(_) => {
                    let config = self.db.config(&id)?;
                    // Native managers may reap a finished process while observing it.
                    // Leave that transition to the request holding the reservation.
                    #[cfg(not(target_os = "linux"))]
                    let observation = None;
                    #[cfg(target_os = "linux")]
                    let observation = config
                        .current_run
                        .as_ref()
                        .filter(|run| run.invocation.is_some())
                        .and_then(|run| service::observe(run).ok());
                    (config, observation)
                }
            };
            if let Some(instance) = runtime::Instance::sample(config, observation, &mut sockets) {
                snapshot.instances.push(instance);
            }
        }
        Ok(snapshot)
    }

    fn start(&self, id: &str, stack_id: Option<&str>) -> Result<Run> {
        let stack = stack_id.map(|sid| self.db.stack(sid)).transpose()?;
        let _guard = self.reserve(id)?;
        let cfg = self.refresh(id)?;
        if let Some(run) = cfg.current_run {
            if run.status == "running" {
                return Ok(run);
            }
            return Err(Fault("BUSY", format!("实例 {} 当前为 {}", run.id, run.status)).into());
        }
        // Serialize builds and the handoff to the process manager for shared workspace outputs.
        let workspace_key = format!("workspace:{}", cfg.root);
        let _workspace_guard = self.reserve(&workspace_key)?;
        let extra_env = stack
            .as_ref()
            .map(|s| store::effective_stack_member_env(s, id))
            .unwrap_or_default();
        let env_fingerprint = stack
            .as_ref()
            .map(|_| store::stack_env_map_fingerprint(&extra_env));
        let run = self.db.create_run(
            id,
            stack.as_ref().map(|s| s.id.as_str()),
            stack.as_ref().map(|s| s.name.as_str()),
            env_fingerprint.as_deref(),
        )?;
        let dir = self.runs.join(&run.id);
        let prepared = (|| -> Result<_> {
            #[cfg(unix)]
            fs::DirBuilder::new().mode(0o700).create(&dir)?;
            #[cfg(windows)]
            fs::create_dir(&dir)?;
            for stream in ["build", "stdout", "stderr"] {
                File::create(dir.join(stream))?;
            }
            let adapter = self
                .adapters
                .get(&cfg.kind)
                .ok_or_else(|| invalid(format!("未知启动类型 {}", cfg.kind)))?;
            let resolver = env::EnvResolver::load()?;
            let result = adapter.prepare_launch(&cfg, &dir, &resolver, &extra_env);
            result.map_err(|e| {
                if e.is::<Fault>() {
                    e
                } else if adapter.metadata().has_build_step {
                    Fault("BUILD_FAILED", format!("{e:#}")).into()
                } else {
                    invalid(e).into()
                }
            })
        })();
        let plan = match prepared {
            Ok(p) => p,
            Err(e) => {
                self.db.set(&run.id, "failed", &e.to_string())?;
                return Err(e);
            }
        };
        self.db.set(&run.id, "starting", "")?;
        if let Err(e) = service::launch(&run, &plan, &dir) {
            // A transport error can arrive after the manager accepted the unit.
            let (status, detail) = match service::observe(&run) {
                Ok(obs) if obs.status == "exited" => ("failed", e.to_string()),
                Ok(obs) => (obs.status, format!("{e}; {}", obs.detail)),
                Err(check) => ("unknown", format!("{e}; {check}")),
            };
            self.db.set(&run.id, status, &detail)?;
            return Err(system(e).into());
        }
        self.refresh(id)?;
        self.watch_hub.clear_watch_error_on_manual_action(id);
        self.watch_hub.notify_change();
        self.db.run(&run.id)
    }

    fn reload_states_map(&self, configs: &[Config]) -> Result<std::collections::BTreeMap<String, reload::ReloadStateView>> {
        let watched = self.db.watched_config_ids()?;
        Ok(self.watch_hub.snapshot_for_configs(configs, &watched, &self.runs))
    }

    fn reload_state_for(&self, config_id: &str) -> Result<reload::ReloadStateView> {
        let cfg = self.view(config_id)?;
        let watched = self.db.watched_config_ids()?;
        Ok(self
            .watch_hub
            .snapshot_for_configs(std::slice::from_ref(&cfg), &watched, &self.runs)
            .remove(config_id)
            .unwrap_or_default())
    }

    fn set_watch(&self, config_id: &str, enabled: bool) -> Result<reload::ReloadStateView> {
        let cfg = self.view(config_id)?;
        let cap = reload::detect_reload_capability(&cfg);
        if enabled && !cap.supports_watch {
            return Err(invalid(format!(
                "启动入口「{}」已由 {} 提供原生模块级热更新，无需启用 Quaker 进程重载监听",
                cfg.name, cap.label
            ))
            .into());
        }
        self.db.set_watch_enabled(config_id, enabled)?;
        if !enabled {
            self.watch_hub
                .set_watch_phase(config_id, "idle", None, None, false);
        }
        self.watch_hub.notify_change();
        self.reload_state_for(config_id)
    }

    /// Zero-downtime source-watch reload ("build before swap / 编译失败不断服"):
    /// compiles into a staging log directory **while `expected_run_id` keeps running**.
    /// If compilation fails, `expected_run_id` remains untouched (`watch_phase = "build_failed"`).
    /// Only after a verified build succeeds do we stop `expected_run_id` and launch the new run.
    pub(crate) fn reload_running_on_watch(
        &self,
        config_id: &str,
        expected_run_id: &str,
        changed_file: &str,
    ) -> std::result::Result<Option<Run>, String> {
        let Ok(_guard) = self.reserve(config_id) else {
            return Err("__BUSY_RETRY__".into());
        };
        let cfg = self.refresh(config_id).map_err(|e| format!("{e:#}"))?;
        let Some(active_run) = cfg.current_run.clone() else {
            return Err("服务已停止".into());
        };
        if active_run.id != expected_run_id || active_run.status != "running" {
            return Err("运行实例状态已变更".into());
        }

        let workspace_key = format!("workspace:{}", cfg.root);
        let Ok(_workspace_guard) = self.reserve(&workspace_key) else {
            return Err("__BUSY_RETRY__".into());
        };

        let extra_env = active_run
            .stack_id
            .as_deref()
            .and_then(|sid| self.db.stack(sid).ok())
            .map(|s| store::effective_stack_member_env(&s, config_id))
            .unwrap_or_default();

        self.watch_hub.set_watch_phase(
            config_id,
            "rebuilding",
            Some(changed_file.to_owned()),
            None,
            false,
        );

        let resolver = match env::EnvResolver::load() {
            Ok(r) => r,
            Err(e) => {
                let msg = format!("{e:#}");
                self.watch_hub.set_watch_phase(
                    config_id,
                    "build_failed",
                    Some(changed_file.to_owned()),
                    Some(msg.clone()),
                    false,
                );
                return Err(msg);
            }
        };

        // Spring Boot DevTools co-existence: compile classes in-place so DevTools ClassPathWatcher
        // performs sub-second ApplicationContext reload without restarting the JVM process!
        let active_run_dir = self.runs.join(&active_run.id);
        if matches!(cfg.kind.as_str(), "maven" | "gradle")
            && let Ok(mut baseline) = hotswap::load_baseline(&active_run_dir)
            && baseline.has_spring_devtools
        {
            let compile_res = if cfg.kind == "maven" {
                maven::compile_for_hotswap(&cfg, &active_run_dir.join("build"), &resolver, &extra_env)
            } else {
                gradle::compile_for_hotswap(&cfg, &active_run_dir.join("build"), &resolver, &extra_env)
            };
            return match compile_res {
                Ok(()) => {
                    if let Ok(next_hashes) = hotswap::snapshot_class_hashes(&baseline.classes_dirs) {
                        baseline.class_hashes = next_hashes;
                        let _ = hotswap::save_baseline(&active_run_dir, &baseline);
                    }
                    self.watch_hub.set_watch_phase(
                        config_id,
                        "reloaded",
                        Some(changed_file.to_owned()),
                        None,
                        true,
                    );
                    Ok(None)
                }
                Err(e) => {
                    let msg = format!("{e:#}");
                    self.watch_hub.set_watch_phase(
                        config_id,
                        "build_failed",
                        Some(changed_file.to_owned()),
                        Some(msg.clone()),
                        false,
                    );
                    Err(msg)
                }
            };
        }

        // Stage build into a temporary directory while the existing instance keeps serving!
        let staging_dir = match tempfile::Builder::new()
            .prefix("watch-stage-")
            .tempdir_in(&self.runs)
        {
            Ok(d) => d,
            Err(e) => {
                let msg = format!("创建增量构建暂存目录失败：{e}");
                self.watch_hub.set_watch_phase(
                    config_id,
                    "build_failed",
                    Some(changed_file.to_owned()),
                    Some(msg.clone()),
                    false,
                );
                return Err(msg);
            }
        };
        for stream in ["build", "stdout", "stderr"] {
            let _ = File::create(staging_dir.path().join(stream));
        }
        let Some(adapter) = self.adapters.get(&cfg.kind) else {
            let msg = format!("未知启动类型 {}", cfg.kind);
            self.watch_hub.set_watch_phase(
                config_id,
                "build_failed",
                Some(changed_file.to_owned()),
                Some(msg.clone()),
                false,
            );
            return Err(msg);
        };

        let plan = match adapter.prepare_launch(&cfg, staging_dir.path(), &resolver, &extra_env) {
            Ok(plan) => plan,
            Err(e) => {
                // Append failed build diagnostics to the active run's build log for easy inspection,
                // while keeping `active_run` 100% alive and uninterrupted!
                if let Ok(failed_log) = fs::read(staging_dir.path().join("build"))
                    && !failed_log.is_empty()
                    && let Ok(mut live_build) = File::options()
                        .create(true)
                        .append(true)
                        .open(active_run_dir.join("build"))
                {
                    let _ = writeln!(
                        live_build,
                        "\n[Quaker 源码监听] 增量构建失败（{changed_file}），已保留旧实例继续运行："
                    );
                    let _ = live_build.write_all(&failed_log);
                }
                let msg = format!("{e:#}");
                self.watch_hub.set_watch_phase(
                    config_id,
                    "build_failed",
                    Some(changed_file.to_owned()),
                    Some(msg.clone()),
                    false,
                );
                return Err(msg);
            }
        };

        // Re-verify active run is still the expected running instance before stopping & swapping.
        let latest_cfg = self.refresh(config_id).map_err(|e| format!("{e:#}"))?;
        let Some(still_active) = latest_cfg.current_run else {
            return Err("服务在增量构建期间已退出".into());
        };
        if still_active.id != expected_run_id {
            return Err("运行实例已切换".into());
        }

        let _ = self.db.set(expected_run_id, "stopping", "源码变更自动热重载");
        let stopped = service::stop(expected_run_id);
        let _ = self.refresh(config_id);
        if let Err(e) = stopped {
            let msg = format!("停止旧实例失败：{e:#}");
            self.watch_hub.set_watch_phase(
                config_id,
                "build_failed",
                Some(changed_file.to_owned()),
                Some(msg.clone()),
                false,
            );
            return Err(msg);
        }

        let new_run = self
            .db
            .create_run(
                config_id,
                active_run.stack_id.as_deref(),
                active_run.stack_name.as_deref(),
                active_run.env_fingerprint.as_deref(),
            )
            .map_err(|e| format!("{e:#}"))?;
        let new_dir = self.runs.join(&new_run.id);
        let staged_path = staging_dir.keep();
        if let Err(e) = fs::rename(&staged_path, &new_dir) {
            let _ = fs::remove_dir_all(&staged_path);
            let _ = self.db.set(&new_run.id, "failed", &e.to_string());
            let msg = format!("切换新运行目录失败：{e}");
            self.watch_hub.set_watch_phase(
                config_id,
                "build_failed",
                Some(changed_file.to_owned()),
                Some(msg.clone()),
                false,
            );
            return Err(msg);
        }
        #[cfg(unix)]
        let _ = fs::set_permissions(&new_dir, fs::Permissions::from_mode(0o700));

        let _ = self.db.set(&new_run.id, "starting", "");
        if let Err(e) = service::launch(&new_run, &plan, &new_dir) {
            let (status, detail) = match service::observe(&new_run) {
                Ok(obs) if obs.status == "exited" => ("failed", e.to_string()),
                Ok(obs) => (obs.status, format!("{e}; {}", obs.detail)),
                Err(check) => ("unknown", format!("{e}; {check}")),
            };
            let _ = self.db.set(&new_run.id, status, &detail);
            let msg = format!("启动新实例失败：{e:#}");
            self.watch_hub.set_watch_phase(
                config_id,
                "build_failed",
                Some(changed_file.to_owned()),
                Some(msg.clone()),
                false,
            );
            return Err(msg);
        }

        let _ = self.refresh(config_id);
        self.watch_hub.set_watch_phase(
            config_id,
            "reloaded",
            Some(changed_file.to_owned()),
            None,
            true,
        );
        self.db.run(&new_run.id).map(Some).map_err(|e| format!("{e:#}"))
    }

    fn hotswap(&self, config_id: &str) -> Result<hotswap::HotswapReport> {
        let _guard = self.reserve(config_id)?;
        let (cfg, observation) = self.refresh_observed(config_id)?;
        ensure!(
            matches!(cfg.kind.as_str(), "maven" | "gradle"),
            invalid("JVM 字节码热更新仅支持 Maven 或 Gradle 项目")
        );
        let run = cfg
            .current_run
            .clone()
            .filter(|r| r.status == "running")
            .ok_or_else(|| invalid("该 JVM 服务当前未处于运行中（running），无法执行热更新"))?;
        let pid = observation
            .and_then(|obs| obs.main_pid)
            .filter(|&p| p > 0)
            .ok_or_else(|| system("无法获取目标 JVM 主进程 PID"))?;

        let workspace_key = format!("workspace:{}", cfg.root);
        let _workspace_guard = self.reserve(&workspace_key)?;

        let run_dir = self.runs.join(&run.id);
        let mut baseline = hotswap::load_baseline(&run_dir).map_err(invalid)?;
        ensure!(
            !baseline.is_packaged_jar,
            invalid("打包型可执行 JAR（如 Quarkus fast-jar）不支持标准 JVM 类重定义，请启用源码监听重载")
        );

        let extra_env = run
            .stack_id
            .as_deref()
            .and_then(|sid| self.db.stack(sid).ok())
            .map(|s| store::effective_stack_member_env(&s, config_id))
            .unwrap_or_default();
        let resolver = env::EnvResolver::load()?;
        let build_log = run_dir.join("build");
        let compile_res = if cfg.kind == "maven" {
            maven::compile_for_hotswap(&cfg, &build_log, &resolver, &extra_env)
        } else {
            gradle::compile_for_hotswap(&cfg, &build_log, &resolver, &extra_env)
        };
        if let Err(e) = compile_res {
            return Err(Fault("BUILD_FAILED", format!("{e:#}")).into());
        }

        let diff = hotswap::diff_classes(&baseline)?;
        if diff.changed_or_added.is_empty() && diff.removed.is_empty() {
            let msg = "未检测到已修改的字节码类（0 个 .class 变更）".to_owned();
            self.watch_hub.record_hotswap_summary(config_id, msg.clone());
            return Ok(hotswap::HotswapReport {
                config_id: config_id.to_owned(),
                run_id: run.id,
                pid,
                mode: "no_changes".into(),
                updated_classes: Vec::new(),
                pending_load_classes: Vec::new(),
                removed_classes: Vec::new(),
                message: msg,
            });
        }

        // Spring Boot DevTools co-existence: let DevTools ClassPathWatcher reload the context
        // cleanly instead of colliding with RestartClassLoader via JVMTI redefineClasses!
        if baseline.has_spring_devtools {
            let changed_names: Vec<String> = diff
                .changed_or_added
                .into_iter()
                .map(|(n, _)| n)
                .collect();
            baseline.class_hashes = diff.next_hashes;
            hotswap::save_baseline(&run_dir, &baseline)?;
            let msg = format!(
                "已完成增量编译（{} 个类变更），已交由 Spring Boot DevTools 自动热重载上下文",
                changed_names.len() + diff.removed.len()
            );
            self.watch_hub.record_hotswap_summary(config_id, msg.clone());
            return Ok(hotswap::HotswapReport {
                config_id: config_id.to_owned(),
                run_id: run.id,
                pid,
                mode: "devtools_triggered".into(),
                updated_classes: changed_names,
                pending_load_classes: Vec::new(),
                removed_classes: diff.removed,
                message: msg,
            });
        }

        if diff.changed_or_added.is_empty() && !diff.removed.is_empty() {
            return Err(Fault(
                "HOTSWAP_STRUCTURAL_CHANGE",
                format!(
                    "检测到类文件被删除（{}），JVM 运行期无法卸载已加载类，请重启服务",
                    diff.removed.join(", ")
                ),
            )
            .into());
        }

        match hotswap::attach_and_redefine(
            &self.state_dir,
            &run_dir,
            &baseline.java_executable,
            pid,
            &diff.changed_or_added,
        ) {
            Ok(hotswap::AgentOutcome::Redefined { updated, pending }) => {
                baseline.class_hashes = diff.next_hashes;
                hotswap::save_baseline(&run_dir, &baseline)?;
                let msg = if !updated.is_empty() && !pending.is_empty() {
                    format!(
                        "已热更新 {} 个已加载类，另有 {} 个新类将在首次调用时按需加载",
                        updated.len(),
                        pending.len()
                    )
                } else if !updated.is_empty() {
                    format!("已热更新 {} 个 JVM 类（PID {pid} 零中断）", updated.len())
                } else {
                    format!("已编译 {} 个未加载新类，将在首次调用时加载", pending.len())
                };
                self.watch_hub.record_hotswap_summary(config_id, msg.clone());
                Ok(hotswap::HotswapReport {
                    config_id: config_id.to_owned(),
                    run_id: run.id,
                    pid,
                    mode: "redefined".into(),
                    updated_classes: updated,
                    pending_load_classes: pending,
                    removed_classes: diff.removed,
                    message: msg,
                })
            }
            Ok(hotswap::AgentOutcome::StructuralChange(reason)) => {
                Err(Fault("HOTSWAP_STRUCTURAL_CHANGE", reason).into())
            }
            Ok(hotswap::AgentOutcome::Failed(reason)) => {
                Err(Fault("HOTSWAP_FAILED", reason).into())
            }
            Err(e) => Err(Fault("HOTSWAP_FAILED", format!("{e:#}")).into()),
        }
    }

    fn start_stack(&self, stack_id: &str, restart_running: bool) -> Result<StackActionReport> {
        self.run_dag_start(stack_id, restart_running)
    }

    pub(crate) fn start_stack_member(
        &self,
        config_id: &str,
        stack_id: &str,
        restart_running: bool,
    ) -> StackActionItem {
        let existing = match self.view(config_id) {
            Ok(cfg) => cfg.current_run,
            Err(error) => {
                return StackActionItem {
                    config_id: config_id.to_owned(),
                    action: "failed".into(),
                    run: None,
                    error: Some(error.to_string()),
                };
            }
        };
        if let Some(active) = existing {
            if restart_running {
                if let Err(error) = self.stop(config_id, &active.id) {
                    return StackActionItem {
                        config_id: config_id.to_owned(),
                        action: "failed".into(),
                        run: None,
                        error: Some(error.to_string()),
                    };
                }
            } else if active.status == "running" {
                return StackActionItem {
                    config_id: config_id.to_owned(),
                    action: "already_running".into(),
                    run: Some(active),
                    error: None,
                };
            }
        }
        match self.start(config_id, Some(stack_id)) {
            Ok(run) => StackActionItem {
                config_id: config_id.to_owned(),
                action: "started".into(),
                run: Some(run),
                error: None,
            },
            Err(error) => StackActionItem {
                config_id: config_id.to_owned(),
                action: "failed".into(),
                run: None,
                error: Some(error.to_string()),
            },
        }
    }

    fn stop_stack(&self, stack_id: &str) -> Result<StackActionReport> {
        self.run_dag_stop(stack_id)
    }

    pub(crate) fn stop(&self, id: &str, expected: &str) -> Result<Run> {
        let _guard = self.reserve(id)?;
        let cfg = self.refresh(id)?;
        let run = cfg
            .current_run
            .filter(|r| r.id == expected)
            .ok_or(Fault("STALE_RUN", "当前活跃实例与请求不一致".into()))?;
        if run.status == "unknown" {
            return Err(system(run.detail).into());
        }
        self.db.set(expected, "stopping", "")?;
        let stopped = service::stop(expected);
        self.refresh(id)?;
        stopped.map_err(system)?;
        let run = self.db.run(expected)?;
        ensure_stopped(&run)?;
        Ok(run)
    }

    fn stage_run_logs(&self, ids: &[String], moved: &mut Vec<(PathBuf, PathBuf)>) -> Result<()> {
        for id in ids {
            let live = self.runs.join(id);
            let staged = self.pending_log_deletions.join(id);
            match fs::rename(&live, &staged) {
                Ok(()) => moved.push((staged, live)),
                Err(error) if error.kind() == ErrorKind::NotFound && !live.try_exists()? => {}
                Err(error) => return Err(system(format!("移出运行日志失败：{error}")).into()),
            }
        }
        Ok(())
    }

    fn restore_staged_logs(moved: Vec<(PathBuf, PathBuf)>) {
        for (staged, live) in moved {
            if let Err(error) = fs::rename(&staged, &live) {
                eprintln!("恢复运行日志 {} 失败：{error}", live.display());
            }
        }
    }

    fn cleanup_staged_logs(&self, ids: &[String]) -> bool {
        let mut cleanup_pending = false;
        for id in ids {
            cleanup_pending |= !remove_staged_logs(&self.pending_log_deletions.join(id));
        }
        cleanup_pending
    }

    fn delete_runs(&self, config_id: &str, run_ids: &[String]) -> Result<DeletedRuns> {
        ensure!(
            !config_id.trim().is_empty(),
            invalid("启动入口 ID 不能为空")
        );
        ensure!(!run_ids.is_empty(), invalid("请选择要删除的运行记录"));
        for id in run_ids {
            let mut components = Path::new(id).components();
            ensure!(
                !id.trim().is_empty()
                    && !id.contains('\0')
                    && matches!(components.next(), Some(Component::Normal(name)) if name == id.as_str())
                    && components.next().is_none(),
                invalid("无效的运行记录 ID")
            );
        }
        let _guard = self.reserve(config_id)?;
        let mut moved = Vec::new();
        let result = self
            .db
            .delete_runs(config_id, run_ids, |ids| self.stage_run_logs(ids, &mut moved));
        let deleted = match result {
            Ok(deleted) => deleted,
            Err(error) => {
                Self::restore_staged_logs(moved);
                return Err(error);
            }
        };
        let cleanup_pending = self.cleanup_staged_logs(&deleted);
        Ok(DeletedRuns {
            deleted_count: deleted.len(),
            cleanup_pending,
        })
    }

    fn delete_project(&self, project_id: &str) -> Result<DeletedProject> {
        ensure!(!project_id.trim().is_empty(), invalid("项目 ID 不能为空"));
        let project_key = format!("project:{project_id}");
        let _project_guard = self
            .reserve(&project_key)
            .map_err(|_| Fault("BUSY", "该项目有操作正在执行".into()))?;
        let config_ids = self.db.project_config_ids(project_id)?;
        let mut config_guards = Vec::with_capacity(config_ids.len());
        for config_id in &config_ids {
            let guard = self
                .reserve(config_id)
                .map_err(|_| Fault("BUSY", "该项目有操作正在执行".into()))?;
            config_guards.push(guard);
        }
        for config_id in &config_ids {
            if self.refresh(config_id)?.current_run.is_some() {
                return Err(
                    Fault("BUSY", "该项目仍有正在运行或未结束的实例，请先停止后再删除".into())
                        .into(),
                );
            }
        }
        let mut moved = Vec::new();
        let result = self
            .db
            .delete_project(project_id, &config_ids, |ids| self.stage_run_logs(ids, &mut moved));
        let (deleted_configs, deleted_runs) = match result {
            Ok(deleted) => deleted,
            Err(error) => {
                Self::restore_staged_logs(moved);
                return Err(error);
            }
        };
        let cleanup_pending = self.cleanup_staged_logs(&deleted_runs);
        self.watch_hub.remove_configs(&config_ids);
        self.watch_hub.notify_change();
        self.env_mgr.invalidate_cache();
        Ok(DeletedProject {
            project_id: project_id.to_owned(),
            deleted_configs,
            deleted_runs: deleted_runs.len(),
            cleanup_pending,
        })
    }

    fn recover_log_deletions(&self) -> Result<()> {
        for entry in fs::read_dir(&self.pending_log_deletions)? {
            let entry = entry?;
            let filename = entry.file_name();
            let Some(run_id) = filename.to_str() else {
                continue;
            };
            if self.db.find_run(run_id)?.is_some() {
                let live = self.runs.join(&filename);
                if !live.try_exists()?
                    && let Err(error) = fs::rename(entry.path(), live)
                {
                    eprintln!("恢复运行日志 {run_id} 失败：{error}");
                }
            } else {
                remove_staged_logs(&entry.path());
            }
        }
        Ok(())
    }

    fn load_log_retention(&self) -> LogRetentionPolicy {
        fs::read_to_string(&self.retention_path)
            .ok()
            .and_then(|raw| serde_json::from_str::<LogRetentionPolicy>(&raw).ok())
            .map(LogRetentionPolicy::normalized)
            .unwrap_or_default()
    }

    fn save_log_retention(&self, policy: LogRetentionPolicy) -> Result<LogRetentionPolicy> {
        let normalized = policy.normalized();
        let data = serde_json::to_string_pretty(&normalized)?;
        let parent = self
            .retention_path
            .parent()
            .context("无效的日志保留策略目录")?;
        fs::create_dir_all(parent)?;
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        std::io::Write::write_all(&mut temp, data.as_bytes())?;
        temp.persist(&self.retention_path)?;
        Ok(normalized)
    }

    fn inspect_runs_for_retention(&self) -> Result<(Vec<RetentionCandidate>, usize, u64)> {
        let rows = self.db.list_runs_for_retention()?;
        let mut finished = Vec::new();
        let mut active_runs = 0usize;
        let mut active_bytes = 0u64;
        for (order, (run_id, config_id, status)) in rows.into_iter().enumerate() {
            let (bytes, modified) = inspect_log_dir(&self.runs.join(&run_id));
            if matches!(status.as_str(), "exited" | "failed") {
                finished.push(RetentionCandidate {
                    run_id,
                    config_id,
                    bytes,
                    modified,
                    order,
                });
            } else {
                active_runs += 1;
                active_bytes = active_bytes.saturating_add(bytes);
            }
        }
        Ok((finished, active_runs, active_bytes))
    }

    fn log_storage_stats(&self) -> Result<LogStorageStats> {
        let policy = self.load_log_retention();
        let (finished, active_runs, active_bytes) = self.inspect_runs_for_retention()?;
        let cleanable_bytes: u64 = finished
            .iter()
            .fold(0u64, |acc, r| acc.saturating_add(r.bytes));
        let total_bytes = active_bytes.saturating_add(cleanable_bytes);
        let expired = select_runs_for_retention(&finished, &policy, SystemTime::now());
        let expired_bytes = expired
            .iter()
            .fold(0u64, |acc, r| acc.saturating_add(r.bytes));
        Ok(LogStorageStats {
            total_bytes,
            cleanable_bytes,
            finished_runs: finished.len(),
            active_runs,
            expired_runs: expired.len(),
            expired_bytes,
            policy,
        })
    }

    fn cleanup_logs(&self, force_all: bool) -> Result<LogCleanupReport> {
        let policy = self.load_log_retention();
        let (finished, _, _) = self.inspect_runs_for_retention()?;
        let selected: Vec<RetentionCandidate> = if force_all {
            finished
        } else {
            select_runs_for_retention(&finished, &policy, SystemTime::now())
        };
        let busy_configs: HashSet<String> = self.busy.lock().unwrap().clone();
        let mut candidates = Vec::new();
        let mut expected_bytes = 0u64;
        for item in selected {
            if !busy_configs.contains(&item.config_id) {
                expected_bytes = expected_bytes.saturating_add(item.bytes);
                candidates.push(item);
            }
        }
        let ids: Vec<String> = candidates.iter().map(|c| c.run_id.clone()).collect();
        let mut moved = Vec::new();
        let deleted = match self
            .db
            .delete_finished_runs_by_ids(&ids, |ids| self.stage_run_logs(ids, &mut moved))
        {
            Ok(deleted) => deleted,
            Err(error) => {
                Self::restore_staged_logs(moved);
                return Err(error);
            }
        };
        let deleted_set: HashSet<&str> = deleted.iter().map(String::as_str).collect();
        let freed_bytes = if deleted.len() == candidates.len() {
            expected_bytes
        } else {
            candidates
                .iter()
                .filter(|c| deleted_set.contains(c.run_id.as_str()))
                .fold(0u64, |acc, c| acc.saturating_add(c.bytes))
        };
        let cleanup_pending = self.cleanup_staged_logs(&deleted);
        let stats = self.log_storage_stats()?;
        Ok(LogCleanupReport {
            deleted_runs: deleted.len(),
            freed_bytes,
            cleanup_pending,
            stats,
        })
    }

    fn handle(&self, req: Request) -> Result<Value> {
        let p = req.params;
        Ok(match req.method.as_str() {
            "daemon_info" => {
                let _: Empty = decode(p)?;
                json!({"pid": std::process::id()})
            }
            "list" => {
                let _: Empty = decode(p)?;
                let mut configs = Vec::new();
                for id in self.db.ids()? {
                    configs.push(self.view(&id)?)
                }
                json!(configs)
            }
            "workspace_snapshot" => {
                let _: Empty = decode(p)?;
                let mut configs = Vec::new();
                for id in self.db.ids()? {
                    configs.push(self.view(&id)?);
                }
                let reload_states = self.reload_states_map(&configs)?;
                json!({
                    "configs": configs,
                    "projects": self.db.projects()?,
                    "groups": self.db.groups()?,
                    "stacks": self.db.stacks()?,
                    "reload_states": reload_states,
                })
            }
            "reload_status" => {
                let input: ReloadStatusParams = decode(p)?;
                if let Some(config_id) = input.config_id {
                    json!(self.reload_state_for(&config_id)?)
                } else {
                    let mut configs = Vec::new();
                    for id in self.db.ids()? {
                        configs.push(self.view(&id)?);
                    }
                    json!(self.reload_states_map(&configs)?)
                }
            }
            "set_watch" => {
                let input: SetWatchParams = decode(p)?;
                json!(self.set_watch(&input.config_id, input.enabled)?)
            }
            "hotswap" => {
                let input: ByConfig = decode(p)?;
                json!(self.hotswap(&input.config_id)?)
            }
            "runtime_dashboard" => {
                let _: Empty = decode(p)?;
                json!(self.runtime_dashboard()?)
            }
            "import" | "scan_group" => {
                let input: Import = decode(p)?;
                let root = catalog::directory(&input.path).map_err(invalid)?;
                let recursive = req.method == "scan_group";
                let resolver = env::EnvResolver::load()?;
                let found = catalog::discover(&root, recursive, &self.adapters, &resolver)
                    .map_err(|e| if e.is::<Fault>() { e } else { invalid(e).into() })?;
                if recursive && found.targets.is_empty() {
                    let detail = found
                        .warnings
                        .first()
                        .map(|w| format!("：{} {}", w.path.display(), w.message))
                        .unwrap_or_default();
                    return Err(invalid(format!("目录中没有可识别的启动入口{detail}")).into());
                }
                let (ids, group) = self
                    .db
                    .import(&found.targets, recursive.then_some(root.as_path()))?;
                self.env_mgr.invalidate_cache();
                if let Some(id) = group {
                    let mut result = json!(self.db.group(&id)?);
                    if !found.warnings.is_empty() {
                        result["warnings"] = json!(found.warnings);
                    }
                    result
                } else {
                    json!(
                        ids.iter()
                            .map(|id| self.view(id))
                            .collect::<Result<Vec<_>>>()?
                    )
                }
            }
            "projects" => {
                let _: Empty = decode(p)?;
                json!(self.db.projects()?)
            }
            "delete_project" => {
                let input: DeleteProjectParams = decode(p)?;
                json!(self.delete_project(&input.project_id)?)
            }
            "groups" => {
                let _: Empty = decode(p)?;
                json!(self.db.groups()?)
            }
            "group" => json!(self.db.group(&decode::<ByGroup>(p)?.group_id)?),
            "resolve_path" => self.db.resolve(&decode::<Import>(p)?.path)?,
            "create_group" => {
                let input: CreateGroup = decode(p)?;
                json!(
                    self.db
                        .edit_group(None, Some(&input.name), &input.project_ids, true)?
                )
            }
            "add_to_group" | "remove_from_group" => {
                let input: Members = decode(p)?;
                json!(self.db.edit_group(
                    Some(&input.group_id),
                    None,
                    &input.project_ids,
                    req.method == "add_to_group"
                )?)
            }
            "configure" => {
                let input: Configure = decode(p)?;
                let args = override_args(input.args, input.argument_kind)?;
                self.db
                    .configure(&input.config_id, input.argument_kind, args.as_deref())?;
                json!(self.view(&input.config_id)?)
            }
            "project_settings" => {
                let input: ByProject = decode(p)?;
                let args = self
                    .db
                    .project_args(&input.project_id, input.argument_kind)?;
                json!({"project_id":input.project_id, "args":args})
            }
            "project_configure" => {
                let input: ProjectArgs = decode(p)?;
                let args = override_args(input.args, input.argument_kind)?;
                self.db.set_project_args(
                    &input.project_id,
                    input.argument_kind,
                    args.as_deref(),
                )?;
                json!({"project_id":input.project_id, "args":args})
            }
            "type_configure" => {
                let input: TypeArgs = decode(p)?;
                let key = input.argument_kind.settings_key(&input.kind)?;
                let args = override_args(input.args, input.argument_kind)?;
                self.db.set_type_args(&key, args.as_deref())?;
                type_settings(&input.kind, args)
            }
            "type_settings" => {
                let input: ByType = decode(p)?;
                let key = input.argument_kind.settings_key(&input.kind)?;
                type_settings(&input.kind, self.db.type_args(&key)?)
            }
            "stacks" => {
                let _: Empty = decode(p)?;
                json!(self.db.stacks()?)
            }
            "stack" => json!(self.db.stack(&decode::<ByStack>(p)?.stack_id)?),
            "create_stack" => {
                let input: CreateStackParams = decode(p)?;
                json!(self.db.create_stack(
                    &input.name,
                    &input.description,
                    &input.items,
                    &input.env,
                    input.failure_policy.as_deref(),
                    input.edges.as_deref(),
                )?)
            }
            "update_stack" => {
                let input: UpdateStackParams = decode(p)?;
                json!(self.db.update_stack(
                    &input.stack_id,
                    input.name.as_deref(),
                    input.description.as_deref(),
                    input.items.as_deref(),
                    input.env.as_deref(),
                    input.failure_policy.as_deref(),
                    input.edges.as_deref(),
                )?)
            }
            "clone_stack" => {
                let input: CloneStackParams = decode(p)?;
                json!(self.db.clone_stack(&input.stack_id, input.name.as_deref())?)
            }
            "export_stack" => {
                let input: ByStack = decode(p)?;
                let stack = self.db.stack(&input.stack_id)?;
                orchestration::export_stack_blueprint(&stack)
            }
            "import_stack" => {
                let input: ImportStackParams = decode(p)?;
                let projects = self.db.projects()?;
                let local_targets: Vec<BlueprintLocalTarget> = projects
                    .into_iter()
                    .flat_map(|proj| {
                        let project_name = proj.name;
                        let kind = proj.kind;
                        proj.targets.into_iter().map(move |t| BlueprintLocalTarget {
                            config_id: t.config_id,
                            project_name: project_name.clone(),
                            target_name: t.name,
                            kind: kind.clone(),
                        })
                    })
                    .collect();
                let resolved = parse_and_resolve_blueprint(
                    &input.blueprint,
                    input.name.as_deref(),
                    &local_targets,
                )?;
                let imported_edges = resolved.edges.len();
                let stack = self.db.create_stack(
                    &resolved.name,
                    &resolved.description,
                    &resolved.items,
                    &resolved.env,
                    Some(&resolved.failure_policy),
                    Some(&resolved.edges),
                )?;
                json!(ImportStackResult {
                    stack,
                    matched_nodes: resolved.matched_nodes,
                    unmatched_nodes: resolved.unmatched_nodes,
                    imported_edges,
                    skipped_edges: resolved.skipped_edges,
                })
            }
            "stack_orchestration_status" => {
                let input: ByStack = decode(p)?;
                json!(self.orchestration.status(&input.stack_id))
            }
            "cancel_stack_orchestration" => {
                let input: ByStack = decode(p)?;
                json!(self.orchestration.cancel(&input.stack_id))
            }
            "delete_stack" => {
                let input: ByStack = decode(p)?;
                self.db.delete_stack(&input.stack_id)?;
                json!({ "stack_id": input.stack_id })
            }
            "start_stack" => {
                let input: ByStack = decode(p)?;
                json!(self.start_stack(&input.stack_id, false)?)
            }
            "restart_stack" => {
                let input: ByStack = decode(p)?;
                json!(self.start_stack(&input.stack_id, true)?)
            }
            "stop_stack" => {
                let input: ByStack = decode(p)?;
                json!(self.stop_stack(&input.stack_id)?)
            }
            "start" => {
                let input: StartParams = decode(p)?;
                json!(self.start(&input.config_id, input.stack_id.as_deref())?)
            }
            "stop" => {
                let input: ByRun = decode(p)?;
                json!(self.stop(&input.config_id, &input.run_id)?)
            }
            "delete_run" => {
                let input: ByRun = decode(p)?;
                let deleted =
                    self.delete_runs(&input.config_id, std::slice::from_ref(&input.run_id))?;
                ensure!(
                    deleted.deleted_count == 1,
                    Fault("NOT_FOUND", "运行记录不存在".into())
                );
                json!({"run_id": input.run_id, "cleanup_pending": deleted.cleanup_pending})
            }
            "delete_runs" => {
                let input: ByRuns = decode(p)?;
                json!(self.delete_runs(&input.config_id, &input.run_ids)?)
            }
            "log_retention_status" => {
                let _: Empty = decode(p)?;
                json!(self.log_storage_stats()?)
            }
            "set_log_retention" => {
                let policy: LogRetentionPolicy = decode(p)?;
                let _ = self.save_log_retention(policy)?;
                json!(self.log_storage_stats()?)
            }
            "cleanup_logs" => {
                let input: CleanupLogsParams = decode(p)?;
                json!(self.cleanup_logs(input.force_all)?)
            }
            "runs" => {
                let id = decode::<ByConfig>(p)?.config_id;
                self.view(&id)?;
                json!(self.db.history(&id)?)
            }
            "logs" => {
                let input: Logs = decode(p)?;
                if !matches!(input.stream.as_str(), "stdout" | "stderr" | "build") {
                    return Err(invalid("未知日志流").into());
                }
                let run = self.db.run(&input.run_id)?;
                let file = match File::open(self.runs.join(&run.id).join(&input.stream)) {
                    Err(error) if error.kind() == ErrorKind::NotFound => {
                        // A reader may have fetched the record while its logs were being staged.
                        match File::open(
                            self.pending_log_deletions.join(&run.id).join(&input.stream),
                        ) {
                            Err(error) if error.kind() == ErrorKind::NotFound => {
                                self.db.run(&run.id)?;
                                Err(error)
                            }
                            result => result,
                        }
                    }
                    result => result,
                }
                .context("日志文件不可用")?;
                tail(file, input.known_len)?
            }
            "maven_build_settings" | "maven_build_configure" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Params {
                    project_id: Option<String>,
                    change: Option<BuildChange>,
                }
                let input: Params = decode(p)?;
                let module = input.project_id.as_deref().map(|id| self.db.maven_module(id)).transpose()?;
                let view = if req.method == "maven_build_configure" {
                    let change = input.change.ok_or_else(|| invalid("缺少构建设置"))?;
                    let view = maven::update_preferences(module.as_deref(), change)?;
                    self.env_mgr.invalidate_cache();
                    view
                } else {
                    ensure!(input.change.is_none(), invalid("读取构建设置时不能提交修改"));
                    maven::MavenSettings::load()?.view(module.as_deref())
                };
                json!(view)
            }
            "env_preflight" => {
                let _: Empty = decode(p)?;
                let snapshot = if env::EnvConfig::load()?.auto_preflight_check {
                    Some(self.env_mgr.check(&self.db, &self.adapters, false)?)
                } else {
                    None
                };
                json!({ "snapshot": snapshot })
            }
            "env_check" => {
                let input: EnvCheckParams = decode(p)?;
                json!(self.env_mgr.check(&self.db, &self.adapters, input.refresh)?)
            }
            "env_configure" => {
                let patch: env::EnvConfigPatch = decode(p)?;
                json!(self.env_mgr.configure(patch)?)
            }
            "env_install" => {
                let input: EnvInstallParams = decode(p)?;
                json!(
                    self.env_mgr
                        .start_install(&input.env_id, input.version, input.include_deps)?
                )
            }
            "env_install_status" => {
                let input: EnvInstallStatusParams = decode(p)?;
                json!(self.env_mgr.install_status(input.job_id.as_deref()))
            }
            "env_cancel_install" => {
                let input: EnvByJobParams = decode(p)?;
                json!(self.env_mgr.cancel_install(&input.job_id)?)
            }
            "env_uninstall" => {
                let input: EnvByIdParams = decode(p)?;
                let mut configs = Vec::new();
                for id in self.db.ids()? {
                    configs.push(self.view(&id)?);
                }
                self.env_mgr.uninstall(&input.env_id, &configs)?;
                json!({ "env_id": input.env_id, "removed": true })
            }
            _ => return Err(invalid("未知方法").into()),
        })
    }
}

fn remove_staged_logs(path: &Path) -> bool {
    match fs::remove_dir_all(path) {
        Ok(()) => true,
        Err(error) if error.kind() == ErrorKind::NotFound => true,
        Err(error) => {
            eprintln!("清理运行日志 {} 失败：{error}", path.display());
            false
        }
    }
}

fn type_settings(kind: &str, args: Option<Vec<String>>) -> Value {
    json!({"kind": kind, "configured": args.is_some(), "args": args.unwrap_or_default()})
}

fn ensure_stopped(run: &Run) -> Result<()> {
    if !matches!(run.status.as_str(), "exited" | "failed") {
        return Err(system(format!("停止后状态为 {} {}", run.status, run.detail)).into());
    }
    Ok(())
}

fn tail(mut file: File, known_len: Option<u64>) -> Result<Value> {
    const WINDOW_BYTES: u64 = 64 * 1024;
    let len = file.metadata()?.len();
    if known_len == Some(len) {
        return Ok(json!({
            "text": "",
            "truncated": len > WINDOW_BYTES,
            "file_len": len,
            "unchanged": true,
        }));
    }
    let start = len.saturating_sub(WINDOW_BYTES);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::with_capacity((len - start) as usize);
    file.take(len - start).read_to_end(&mut bytes)?;
    Ok(json!({
        "text": String::from_utf8_lossy(&bytes),
        "truncated": start > 0,
        "file_len": len,
        "unchanged": false,
    }))
}

fn read_request(stream: &UnixStream) -> Result<Request> {
    const LIMIT: u64 = 256 * 1024;
    let mut input = Vec::new();
    BufReader::new(stream)
        .take(LIMIT + 1)
        .read_until(b'\n', &mut input)?;
    ensure!(
        input.len() as u64 <= LIMIT && input.ends_with(b"\n"),
        invalid("请求过大或缺少换行")
    );
    let req: Request = serde_json::from_slice(&input).map_err(invalid)?;
    ensure!(req.version == 1, invalid("不支持的协议版本"));
    Ok(req)
}

fn prepare_restart(backend: &Backend, stream: &UnixStream, params: Value) -> Result<()> {
    let _: Empty = decode(params)?;
    let mut sender = backend
        .restart_reply
        .try_write()
        .map_err(|_| Fault("BUSY", "后台正在处理请求，请稍后重试".into()))?;
    ensure!(sender.is_some(), Fault("BUSY", "后台正在重启".into()));
    ensure!(
        backend
            .env_mgr
            .install_status(None)
            .iter()
            .all(|job| job.phase.is_terminal()),
        Fault("BUSY", "运行环境正在安装，请等待安装结束后重启后台".into())
    );
    // Windows Job Objects are terminated when the daemon closes their handles.
    #[cfg(windows)]
    for id in backend.db.active_config_ids()? {
        ensure!(
            backend.refresh(&id)?.current_run.is_none(),
            Fault("BUSY", "请先停止运行中的项目，再重启 Windows 后台".into())
        );
    }
    let socket = platform::socket_path()?;
    let reply = stream.try_clone()?;
    sender
        .take()
        .unwrap()
        .send(reply)
        .context("后台监听已结束")?;
    // Wake an idle accept. If another connection already woke it, the listener
    // may have closed by now. The listener owns the acknowledgement in either case.
    let _ = UnixStream::connect(socket);
    Ok(())
}

fn serve(backend: &Backend, mut stream: UnixStream) -> Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;
    let req = match read_request(&stream) {
        Ok(req) => req,
        Err(error) => return write_reply(&mut stream, Err(error)),
    };
    if req.method == "prepare_daemon_restart" {
        return match prepare_restart(backend, &stream, req.params) {
            Ok(()) => Ok(()), // The listener replies once it has released both locks.
            Err(error) => write_reply(&mut stream, Err(error)),
        };
    }
    let sender = backend.restart_reply.read().unwrap();
    let result = if sender.is_none() {
        Err(Fault("BUSY", "后台正在重启".into()).into())
    } else {
        backend.handle(req)
    };
    write_reply(&mut stream, result)
}

fn write_reply(stream: &mut UnixStream, result: Result<Value>) -> Result<()> {
    let reply = match result {
        Ok(data) => json!({"ok":true,"data":data}),
        Err(e) => {
            json!({"ok":false,"error":{"code":e.downcast_ref::<Fault>().map_or("INTERNAL",|f|f.0),"message":format!("{e:#}")}})
        }
    };
    serde_json::to_writer(&mut *stream, &reply)?;
    stream.write_all(b"\n")?;
    Ok(())
}

pub(crate) use platform::private_dir;

/// Run the per-user IPC server in the current process.
pub fn run() -> Result<()> {
    let socket = platform::socket_path()?;
    let runtime = socket.parent().context("缺少 IPC 目录")?;
    let state = platform::state_dir()?;
    private_dir(runtime)?;
    private_dir(&state)?;
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(runtime.join("daemon.lock"))?;
    lock.try_lock().context("此用户已有后台进程")?;
    let state_lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(state.join("state.lock"))?;
    state_lock.try_lock().context("状态库已在使用")?;
    let runs = state.join("runs");
    private_dir(&runs)?;
    let pending_log_deletions = state.join("pending-run-deletions");
    private_dir(&pending_log_deletions)?;
    let (restart_tx, restart_rx) = mpsc::channel();
    let backend = Arc::new(Backend {
        db: Store::open(&state.join("state.db"))?,
        state_dir: state.clone(),
        runs,
        pending_log_deletions,
        retention_path: state.join("log-retention.json"),
        busy: Mutex::default(),
        cpu_history: Mutex::default(),
        adapters: adapter::AdapterRegistry::builtin(),
        env_mgr: env::EnvManager::default(),
        orchestration: orchestration::OrchestrationHub::default(),
        watch_hub: reload::WatchHub::default(),
        restart_reply: RwLock::new(Some(restart_tx)),
    });
    if let Err(error) = backend.recover_log_deletions() {
        eprintln!("恢复运行日志删除失败：{error:#}");
    }
    if let Ok(active_ids) = backend.db.active_config_ids() {
        for id in active_ids {
            let _ = backend.refresh(&id);
        }
    }
    reload::spawn_watch_worker(backend.clone());
    if backend.load_log_retention().auto_cleanup
        && let Err(error) = backend.cleanup_logs(false)
    {
        eprintln!("启动自动清理过期日志失败：{error:#}");
    }
    {
        let bg = backend.clone();
        let _ = std::thread::Builder::new()
            .name("quaker-log-retention".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(Duration::from_secs(6 * 3600));
                    if bg.restart_reply.read().unwrap().is_none() {
                        break;
                    }
                    if bg.load_log_retention().auto_cleanup
                        && let Err(error) = bg.cleanup_logs(false)
                    {
                        eprintln!("定时清理过期日志失败：{error:#}");
                    }
                }
            });
    }
    match fs::remove_file(&socket) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let listener = UnixListener::bind(&socket)?;
    #[cfg(unix)]
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o600))?;
    eprintln!(
        "Quaker IPC v1: {} (pid {})",
        socket.display(),
        std::process::id()
    );
    let mut reply = loop {
        let (stream, _) = listener.accept()?;
        if let Ok(reply) = restart_rx.try_recv() {
            break reply;
        }
        let backend = backend.clone();
        std::thread::spawn(move || {
            if let Err(e) = serve(&backend, stream) {
                eprintln!("IPC: {e:#}");
            }
        });
    };
    drop(state_lock);
    drop(lock);
    drop(listener);
    write_reply(&mut reply, Ok(json!({"pid": std::process::id()})))
}

#[derive(Clone, Debug)]
struct RetentionCandidate {
    run_id: String,
    config_id: String,
    bytes: u64,
    modified: Option<SystemTime>,
    order: usize,
}

fn inspect_log_dir(dir: &Path) -> (u64, Option<SystemTime>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return (0, None);
    };
    let mut total = 0u64;
    let mut newest: Option<SystemTime> = fs::metadata(dir).ok().and_then(|m| m.modified().ok());
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_file() {
            total = total.saturating_add(meta.len());
            if let Ok(mtime) = meta.modified()
                && newest.is_none_or(|prev| mtime > prev)
            {
                newest = Some(mtime);
            }
        }
    }
    (total, newest)
}

fn select_runs_for_retention(
    finished: &[RetentionCandidate],
    policy: &LogRetentionPolicy,
    now: SystemTime,
) -> Vec<RetentionCandidate> {
    let mut remove = vec![false; finished.len()];
    if policy.max_age_days > 0 {
        let max_age = Duration::from_secs(u64::from(policy.max_age_days) * 86_400);
        for (idx, item) in finished.iter().enumerate() {
            if let Some(mtime) = item.modified
                && now.duration_since(mtime).unwrap_or_default() >= max_age
            {
                remove[idx] = true;
            }
        }
    }
    if policy.max_total_mb > 0 {
        let limit_bytes = policy.max_total_mb.saturating_mul(1024 * 1024);
        let mut remaining: Vec<usize> = (0..finished.len()).filter(|&i| !remove[i]).collect();
        remaining.sort_by(|&a, &b| {
            finished[a]
                .modified
                .cmp(&finished[b].modified)
                .then_with(|| finished[a].order.cmp(&finished[b].order))
        });
        let mut total_remaining: u64 = remaining
            .iter()
            .fold(0u64, |acc, &i| acc.saturating_add(finished[i].bytes));
        for idx in remaining {
            if total_remaining <= limit_bytes {
                break;
            }
            remove[idx] = true;
            total_remaining = total_remaining.saturating_sub(finished[idx].bytes);
        }
    }
    finished
        .iter()
        .enumerate()
        .filter_map(|(i, item)| remove[i].then_some(item.clone()))
        .collect()
}

#[cfg(test)]
mod perf_tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn tail_skips_disk_read_when_known_len_matches_and_reads_on_growth() {
        let mut tmp = tempfile::tempfile().unwrap();
        tmp.write_all(b"hello world\n").unwrap();
        tmp.flush().unwrap();

        let first = tail(tmp.try_clone().unwrap(), None).unwrap();
        assert_eq!(first["unchanged"], false);
        assert_eq!(first["file_len"], 12);
        assert_eq!(first["text"], "hello world\n");

        let skipped = tail(tmp.try_clone().unwrap(), Some(12)).unwrap();
        assert_eq!(skipped["unchanged"], true);
        assert_eq!(skipped["file_len"], 12);
        assert_eq!(skipped["text"], "");

        tmp.write_all(b"line 2\n").unwrap();
        tmp.flush().unwrap();
        let grown = tail(tmp, Some(12)).unwrap();
        assert_eq!(grown["unchanged"], false);
        assert_eq!(grown["file_len"], 19);
        assert_eq!(grown["text"], "hello world\nline 2\n");
    }

    #[test]
    fn log_retention_selects_expired_and_oversized_oldest_runs_only() {
        let now = SystemTime::now();
        let day = Duration::from_secs(86_400);
        let mb = 1024 * 1024;
        let candidates = vec![
            RetentionCandidate {
                run_id: "old-age".into(),
                config_id: "c1".into(),
                bytes: 2 * mb,
                modified: Some(now - day * 10),
                order: 0,
            },
            RetentionCandidate {
                run_id: "recent-oldest".into(),
                config_id: "c1".into(),
                bytes: 3 * mb,
                modified: Some(now - day * 2),
                order: 1,
            },
            RetentionCandidate {
                run_id: "recent-newest".into(),
                config_id: "c2".into(),
                bytes: 2 * mb,
                modified: Some(now - Duration::from_secs(60)),
                order: 2,
            },
        ];

        // Age > 7d removes `old-age`; remaining 5 MiB > 3 MiB limit evicts `recent-oldest`.
        let policy = LogRetentionPolicy {
            auto_cleanup: true,
            max_age_days: 7,
            max_total_mb: 3,
        };
        let picked = select_runs_for_retention(&candidates, &policy, now);
        let ids: Vec<&str> = picked.iter().map(|c| c.run_id.as_str()).collect();
        assert_eq!(ids, vec!["old-age", "recent-oldest"]);

        // Zero disables both limits.
        let unlimited = LogRetentionPolicy {
            auto_cleanup: true,
            max_age_days: 0,
            max_total_mb: 0,
        };
        assert!(select_runs_for_retention(&candidates, &unlimited, now).is_empty());
    }
}
