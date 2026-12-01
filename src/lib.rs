mod cargo;
mod catalog;
pub mod cli;
pub mod launcher;
mod maven;
pub mod mcp;
mod node;
pub mod platform;
pub mod runtime;
mod service;
mod store;

use anyhow::{Context, Result, ensure};
use platform::{UnixListener, UnixStream};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::{
    collections::HashSet,
    fmt,
    fs::{self, File},
    io::{BufRead, BufReader, ErrorKind, Read, Seek, SeekFrom, Write},
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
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

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ArgumentKind {
    #[default]
    App,
    Jvm,
}

impl ArgumentKind {
    fn check_project_kind(self, kind: &str) -> Result<()> {
        ensure!(
            self != Self::Jvm || kind == "maven",
            invalid("JVM 参数仅支持 Maven 项目")
        );
        Ok(())
    }

    fn settings_key(self, kind: &str) -> Result<&str> {
        validate_kind(kind)?;
        self.check_project_kind(kind)?;
        Ok(match self {
            Self::App => kind,
            Self::Jvm => "maven:jvm",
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

#[derive(Deserialize, Serialize)]
pub struct DeletedRuns {
    pub deleted_count: usize,
    pub cleanup_pending: bool,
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

fn validate_kind(kind: &str) -> Result<()> {
    ensure!(
        matches!(kind, "cargo" | "node" | "maven"),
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
    if argument_kind == ArgumentKind::Jvm {
        maven::validate_jvm_args(values).map_err(invalid)?;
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

    fn start(&self, id: &str) -> Result<Run> {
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
        let run = self.db.create_run(id)?;
        let dir = self.runs.join(&run.id);
        let prepared = (|| -> Result<_> {
            #[cfg(unix)]
            fs::DirBuilder::new().mode(0o700).create(&dir)?;
            #[cfg(windows)]
            fs::create_dir(&dir)?;
            for stream in ["build", "stdout", "stderr"] {
                File::create(dir.join(stream))?;
            }
            let result = match cfg.kind.as_str() {
                "node" => return node::command(&cfg).map_err(|e| invalid(e).into()),
                "maven" => maven::build(&cfg, &dir),
                "cargo" => cargo::build(&cfg, &dir.join("build"))
                    .and_then(|exe| service::Launch::module(&cfg, exe, Vec::new())),
                kind => return Err(invalid(format!("未知启动类型 {kind}")).into()),
            };
            result.map_err(|e| Fault("BUILD_FAILED", format!("{e:#}")).into())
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
        let result = self.db.delete_runs(config_id, run_ids, |ids| {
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
        });
        let deleted = result.inspect_err(|_| {
            for (staged, live) in moved {
                if let Err(error) = fs::rename(&staged, &live) {
                    eprintln!("恢复运行日志 {} 失败：{error}", live.display());
                }
            }
        })?;
        let mut cleanup_pending = false;
        for id in &deleted {
            cleanup_pending |= !remove_staged_logs(&self.pending_log_deletions.join(id));
        }
        Ok(DeletedRuns {
            deleted_count: deleted.len(),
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
        if req.version != 1 {
            return Err(invalid("不支持的协议版本").into());
        }
        let p = req.params;
        Ok(match req.method.as_str() {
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
                let found = catalog::discover(&root, recursive).map_err(invalid)?;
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
                self.db.set_type_args(key, args.as_deref())?;
                type_settings(&input.kind, args)
            }
            "type_settings" => {
                let input: ByType = decode(p)?;
                let key = input.argument_kind.settings_key(&input.kind)?;
                type_settings(&input.kind, self.db.type_args(key)?)
            }
            "start" => json!(self.start(&decode::<ByConfig>(p)?.config_id)?),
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

fn serve(backend: &Backend, mut stream: UnixStream) -> Result<()> {
    const LIMIT: u64 = 256 * 1024;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;
    let result = (|| -> Result<Value> {
        let mut input = Vec::new();
        BufReader::new(&stream)
            .take(LIMIT + 1)
            .read_until(b'\n', &mut input)?;
        if input.len() as u64 > LIMIT || !input.ends_with(b"\n") {
            return Err(invalid("请求过大或缺少换行").into());
        }
        backend.handle(serde_json::from_slice(&input).map_err(invalid)?)
    })();
    let reply = match result {
        Ok(data) => json!({"ok":true,"data":data}),
        Err(e) => {
            json!({"ok":false,"error":{"code":e.downcast_ref::<Fault>().map_or("INTERNAL",|f|f.0),"message":format!("{e:#}")}})
        }
    };
    serde_json::to_writer(&mut stream, &reply)?;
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
    let backend = Arc::new(Backend {
        db: Store::open(&state.join("state.db"))?,
        runs,
        pending_log_deletions,
        busy: Mutex::default(),
        cpu_history: Mutex::default(),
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
    for stream in listener.incoming() {
        let stream = stream?;
        let backend = backend.clone();
        std::thread::spawn(move || {
            if let Err(e) = serve(&backend, stream) {
                eprintln!("IPC: {e:#}");
            }
        });
    }
    Ok(())
}
