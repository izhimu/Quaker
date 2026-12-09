mod adapter;
mod cargo;
mod catalog;
pub mod cli;
pub mod env;
pub mod launcher;
mod maven;
pub use maven::{BuildChange, BuildPreferences, BuildPreferencesView, KotlinMode, Runner};
pub mod mcp;
mod node;
pub mod platform;
pub mod runtime;
mod service;
mod store;
pub use store::{Stack, StackEnvVar, StackItem, StackItemInput};

use anyhow::{Context, Result, ensure};
use platform::{UnixListener, UnixStream};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fmt,
    fs::{self, File},
    io::{BufRead, BufReader, ErrorKind, Read, Seek, SeekFrom, Write},
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex, RwLock, mpsc},
    time::Duration,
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
        let supports_jvm = adapter::AdapterRegistry::builtin()
            .get(kind)
            .is_some_and(|a| a.metadata().supports_jvm_args);
        ensure!(
            self != Self::Jvm || supports_jvm,
            invalid("JVM 参数仅支持 Maven 项目")
        );
        Ok(())
    }

    fn settings_key(self, kind: &str) -> Result<String> {
        validate_kind(kind)?;
        self.check_project_kind(kind)?;
        Ok(match self {
            Self::App => kind.to_owned(),
            Self::Jvm => "maven:jvm".to_owned(),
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
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EnvByIdParams {
    env_id: String,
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

struct Backend {
    db: Store,
    runs: PathBuf,
    pending_log_deletions: PathBuf,
    busy: Mutex<HashSet<String>>,
    cpu_history: Mutex<runtime::CpuHistory>,
    adapters: adapter::AdapterRegistry,
    env_mgr: env::EnvManager,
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

    fn refresh(&self, id: &str) -> Result<Config> {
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
            .map(|s| store::stack_env_to_map(&s.env))
            .unwrap_or_default();
        let run = self.db.create_run(
            id,
            stack.as_ref().map(|s| s.id.as_str()),
            stack.as_ref().map(|s| s.name.as_str()),
            stack.as_ref().map(|s| s.env_fingerprint.as_str()),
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
        self.db.run(&run.id)
    }

    fn start_stack(&self, stack_id: &str, restart_running: bool) -> Result<StackActionReport> {
        let stack = self.db.stack(stack_id)?;
        let mut results: Vec<Option<StackActionItem>> = vec![None; stack.items.len()];
        let mut buckets: BTreeMap<String, Vec<(usize, String)>> = BTreeMap::new();
        for (idx, item) in stack.items.iter().enumerate() {
            if !item.enabled {
                results[idx] = Some(StackActionItem {
                    config_id: item.config_id.clone(),
                    action: "skipped".into(),
                    run: None,
                    error: None,
                });
                continue;
            }
            match self.db.config(&item.config_id) {
                Ok(cfg) => {
                    buckets
                        .entry(cfg.root)
                        .or_default()
                        .push((idx, item.config_id.clone()));
                }
                Err(error) => {
                    results[idx] = Some(StackActionItem {
                        config_id: item.config_id.clone(),
                        action: "failed".into(),
                        run: None,
                        error: Some(error.to_string()),
                    });
                }
            }
        }
        let collected: Mutex<HashMap<usize, StackActionItem>> = Mutex::default();
        std::thread::scope(|scope| {
            for (_, bucket) in buckets {
                let collected = &collected;
                scope.spawn(move || {
                    for (idx, config_id) in bucket {
                        let outcome = self.start_stack_member(&config_id, stack_id, restart_running);
                        collected.lock().unwrap().insert(idx, outcome);
                    }
                });
            }
        });
        for (idx, item) in collected.into_inner().unwrap() {
            results[idx] = Some(item);
        }
        Ok(StackActionReport {
            stack_id: stack.id,
            results: results.into_iter().flatten().collect(),
        })
    }

    fn start_stack_member(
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
        let stack = self.db.stack(stack_id)?;
        let collected: Mutex<HashMap<usize, StackActionItem>> = Mutex::default();
        std::thread::scope(|scope| {
            for (idx, item) in stack.items.iter().enumerate() {
                let collected = &collected;
                let config_id = item.config_id.clone();
                scope.spawn(move || {
                    let outcome = match self.view(&config_id) {
                        Ok(cfg) => match cfg.current_run {
                            Some(active) => match self.stop(&config_id, &active.id) {
                                Ok(run) => StackActionItem {
                                    config_id,
                                    action: "stopped".into(),
                                    run: Some(run),
                                    error: None,
                                },
                                Err(error) => StackActionItem {
                                    config_id,
                                    action: "failed".into(),
                                    run: None,
                                    error: Some(error.to_string()),
                                },
                            },
                            None => StackActionItem {
                                config_id,
                                action: "not_running".into(),
                                run: None,
                                error: None,
                            },
                        },
                        Err(error) => StackActionItem {
                            config_id,
                            action: "failed".into(),
                            run: None,
                            error: Some(error.to_string()),
                        },
                    };
                    collected.lock().unwrap().insert(idx, outcome);
                });
            }
        });
        let mut map = collected.into_inner().unwrap();
        let results = (0..stack.items.len())
            .filter_map(|idx| map.remove(&idx))
            .collect();
        Ok(StackActionReport {
            stack_id: stack.id,
            results,
        })
    }

    fn stop(&self, id: &str, expected: &str) -> Result<Run> {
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
                )?)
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
                tail(file)?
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

fn tail(mut file: File) -> Result<Value> {
    let len = file.metadata()?.len();
    let start = len.saturating_sub(64 * 1024);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    file.take(len - start).read_to_end(&mut bytes)?;
    Ok(json!({"text":String::from_utf8_lossy(&bytes),"truncated":start>0}))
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

fn private_dir(path: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    builder.mode(0o700);
    builder.recursive(true).create(path)?;
    let meta = fs::symlink_metadata(path)?;
    ensure!(meta.is_dir(), "不是目录 {}", path.display());
    #[cfg(unix)]
    {
        // SAFETY: geteuid has no preconditions.
        ensure!(
            meta.uid() == unsafe { libc::geteuid() },
            "不安全的目录 {}",
            path.display()
        );
        if meta.mode() & 0o7777 != 0o700 {
            fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(())
}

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
        runs,
        pending_log_deletions,
        busy: Mutex::default(),
        cpu_history: Mutex::default(),
        adapters: adapter::AdapterRegistry::builtin(),
        env_mgr: env::EnvManager::default(),
        restart_reply: RwLock::new(Some(restart_tx)),
    });
    if let Err(error) = backend.recover_log_deletions() {
        eprintln!("恢复运行日志删除失败：{error:#}");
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
