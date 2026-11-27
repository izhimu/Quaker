mod cargo;
mod catalog;
pub mod launcher;
mod maven;
pub mod mcp;
mod node;
mod service;
mod store;

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    env, fmt,
    fs::{self, File},
    io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
    os::unix::{
        fs::{DirBuilderExt, MetadataExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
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
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Configure {
    config_id: String,
    args: Value,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Stop {
    config_id: String,
    run_id: String,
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
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectArgs {
    project_id: String,
    args: Value,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TypeArgs {
    kind: String,
    args: Vec<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ByType {
    kind: String,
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

fn override_args(value: Value) -> Result<Option<Vec<String>>> {
    let args: Option<Vec<String>> = decode(value)?;
    valid_args(args.as_deref().unwrap_or_default())?;
    Ok(args)
}

fn decode<T: serde::de::DeserializeOwned>(v: Value) -> Result<T> {
    Ok(serde_json::from_value(v).map_err(invalid)?)
}

struct Backend {
    db: Store,
    runs: PathBuf,
    busy: Mutex<HashSet<String>>,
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
        let cfg = self.db.config(id)?;
        if let Some(run) = &cfg.current_run {
            let observed = service::observe(run);
            let (status, detail) = match observed {
                Ok(obs) => {
                    if run.invocation.is_none()
                        && let Some(invocation) = obs.invocation
                    {
                        self.db.bind_invocation(&run.id, &invocation)?;
                    }
                    (obs.status, obs.detail)
                }
                Err(e) => ("unknown", e.to_string()),
            };
            if run.status != status || run.detail != detail {
                self.db.set(&run.id, status, &detail)?;
            }
            return self.db.config(id);
        }
        Ok(cfg)
    }

    fn view(&self, id: &str) -> Result<Config> {
        let Ok(_guard) = self.reserve(id) else {
            return self.db.config(id);
        };
        self.refresh(id)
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
        // Serialize builds and the handoff to systemd for shared workspace outputs.
        let workspace_key = format!("workspace:{}", cfg.root);
        let _workspace_guard = self.reserve(&workspace_key)?;
        let run = self.db.create_run(id)?;
        let dir = self.runs.join(&run.id);
        let prepared = (|| -> Result<_> {
            fs::DirBuilder::new().mode(0o700).create(&dir)?;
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
                self.db
                    .configure(&input.config_id, override_args(input.args)?.as_deref())?;
                json!(self.view(&input.config_id)?)
            }
            "project_settings" => {
                let input: ByProject = decode(p)?;
                json!({"project_id":input.project_id, "args":self.db.project_args(&input.project_id)?})
            }
            "project_configure" => {
                let input: ProjectArgs = decode(p)?;
                let args = override_args(input.args)?;
                self.db
                    .set_project_args(&input.project_id, args.as_deref())?;
                json!({"project_id":input.project_id, "args":args})
            }
            "type_configure" => {
                let input: TypeArgs = decode(p)?;
                validate_kind(&input.kind)?;
                valid_args(&input.args)?;
                self.db.set_type_args(&input.kind, &input.args)?;
                json!({"kind":input.kind,"args":input.args})
            }
            "type_settings" => {
                let input: ByType = decode(p)?;
                validate_kind(&input.kind)?;
                json!({"kind":input.kind,"args":self.db.type_args(&input.kind)?})
            }
            "start" => json!(self.start(&decode::<ByConfig>(p)?.config_id)?),
            "stop" => {
                let input: Stop = decode(p)?;
                json!(self.stop(&input.config_id, &input.run_id)?)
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
                tail(&self.runs.join(run.id).join(input.stream))?
            }
            _ => return Err(invalid("未知方法").into()),
        })
    }
}

fn ensure_stopped(run: &Run) -> Result<()> {
    if !matches!(run.status.as_str(), "exited" | "failed") {
        return Err(system(format!("停止后状态为 {} {}", run.status, run.detail)).into());
    }
    Ok(())
}

fn tail(path: &Path) -> Result<Value> {
    let mut file = File::open(path).context("日志文件不可用")?;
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
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)?;
    let meta = fs::symlink_metadata(path)?;
    ensure!(
        meta.is_dir() && meta.uid() == fs::metadata("/proc/self")?.uid(),
        "不安全的目录 {}",
        path.display()
    );
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

/// Run the per-user IPC server in the current process.
pub fn run() -> Result<()> {
    let runtime = PathBuf::from(env::var_os("XDG_RUNTIME_DIR").context("缺少 XDG_RUNTIME_DIR")?)
        .join("quaker");
    let state = env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|d| PathBuf::from(d).join(".local/state")))
        .context("缺少状态目录")?
        .join("quaker");
    ensure!(
        runtime.is_absolute() && state.is_absolute(),
        "XDG 路径必须为绝对路径"
    );
    private_dir(&runtime)?;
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
    let backend = Arc::new(Backend {
        db: Store::open(&state.join("state.db"))?,
        runs,
        busy: Mutex::default(),
    });
    let socket = runtime.join("control.sock");
    if socket.try_exists()? {
        fs::remove_file(&socket)?;
    }
    let listener = UnixListener::bind(&socket)?;
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o600))?;
    eprintln!("Quaker IPC v1: {}", socket.display());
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
