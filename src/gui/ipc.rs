use std::{
    collections::BTreeMap,
    fmt, fs,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use crate::{
    ArgumentKind, Stack, StackActionReport, StackEnvVar, StackItemInput,
    env::{EnvCheckSnapshot, EnvConfig, EnvInstallJob},
    hotswap::HotswapReport,
    reload::ReloadStateView,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

const PROTOCOL_VERSION: u8 = 1;
const MAX_RESPONSE_BYTES: u64 = 1024 * 1024;

#[derive(Clone, Debug)]
pub struct IpcClient {
    socket_path: PathBuf,
    supports_snapshot: Arc<AtomicBool>,
    supports_incremental_logs: Arc<AtomicBool>,
}

#[derive(Deserialize)]
pub struct WorkspaceSnapshot {
    pub configs: Vec<Config>,
    pub projects: Vec<Project>,
    pub groups: Vec<Group>,
    #[serde(default)]
    pub stacks: Vec<Stack>,
    #[serde(default)]
    pub reload_states: BTreeMap<String, ReloadStateView>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Config {
    pub id: String,
    pub project_id: String,
    pub kind: String,
    pub args_source: String,
    pub name: String,
    pub root: String,
    pub package: String,
    pub bin: String,
    pub args: Vec<String>,
    #[serde(default)]
    pub jvm_args: Vec<String>,
    #[serde(default)]
    pub jvm_args_source: String,
    #[serde(default)]
    pub env: Vec<String>,
    #[serde(default)]
    pub env_source: String,
    pub current_run: Option<Run>,
}

impl Config {
    pub fn arguments(&self, kind: ArgumentKind) -> (&[String], &str) {
        match kind {
            ArgumentKind::App => (&self.args, &self.args_source),
            ArgumentKind::Jvm => (&self.jvm_args, &self.jvm_args_source),
            ArgumentKind::Env => (&self.env, &self.env_source),
        }
    }
}

fn argument_params(mut params: Value, kind: ArgumentKind) -> Value {
    if kind != ArgumentKind::App {
        params["argument_kind"] = json!(kind);
    }
    params
}

#[derive(Clone, Debug, Deserialize)]
pub struct Project {
    pub id: String,
    pub path: String,
    pub name: String,
    pub kind: String,
    pub targets: Vec<ProjectTarget>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ProjectTarget {
    pub config_id: String,
    pub name: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Group {
    pub id: String,
    pub name: String,
    pub projects: Vec<Project>,
    #[serde(default)]
    pub warnings: Vec<ScanWarning>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ScanWarning {
    pub path: String,
    pub message: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct TypeSettings {
    pub args: Vec<String>,
    pub configured: Option<bool>,
}

impl TypeSettings {
    pub fn into_override(self) -> Option<Vec<String>> {
        // Older v1 daemons report [] for both inherited and explicit empty settings.
        self.configured
            .unwrap_or(!self.args.is_empty())
            .then_some(self.args)
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct ProjectSettings {
    pub args: Option<Vec<String>>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Run {
    pub id: String,
    pub config_id: String,
    pub status: String,
    pub detail: String,
    #[serde(default)]
    pub stack_id: Option<String>,
    #[serde(default)]
    pub stack_name: Option<String>,
    #[serde(default)]
    pub env_fingerprint: Option<String>,
}

#[derive(Deserialize)]
pub struct DeletedRun {
    pub cleanup_pending: bool,
}

impl Run {
    pub fn can_delete(&self) -> bool {
        matches!(self.status.as_str(), "exited" | "failed")
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LogStream {
    Build,
    Stdout,
    Stderr,
}

impl LogStream {
    pub const ALL: [Self; 3] = [Self::Build, Self::Stdout, Self::Stderr];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Build => "build",
            Self::Stdout => "stdout",
            Self::Stderr => "stderr",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Build => "构建输出",
            Self::Stdout => "标准输出",
            Self::Stderr => "标准错误",
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct LogOutput {
    pub text: String,
    pub truncated: bool,
    #[serde(default)]
    pub file_len: Option<u64>,
    #[serde(default)]
    pub unchanged: bool,
}

#[derive(Clone, Debug)]
pub struct IpcError {
    pub code: String,
    pub message: String,
    pub transport: bool,
}

impl IpcError {
    pub const BACKEND_UPDATE_REQUIRED: &'static str = "BACKEND_UPDATE_REQUIRED";
    pub const JVM_UPDATE_MESSAGE: &'static str =
        "当前后台版本不支持 JVM 参数。请使用新版 Quaker 重启后台后重试。";

    fn transport(message: impl Into<String>) -> Self {
        Self {
            code: "DISCONNECTED".into(),
            message: message.into(),
            transport: true,
        }
    }

    fn protocol(message: impl Into<String>) -> Self {
        Self {
            code: "INVALID_RESPONSE".into(),
            message: message.into(),
            transport: false,
        }
    }

    fn backend(error: ResponseError, method: &str, params: &Value) -> Self {
        if error.code == "INVALID" {
            let message = if params["argument_kind"] == "jvm"
                && error.message.contains("unknown field `argument_kind`")
            {
                Some(Self::JVM_UPDATE_MESSAGE)
            } else if params["argument_kind"] == "env"
                && (error.message.contains("unknown variant `env`")
                    || error.message.contains("unknown field `argument_kind`"))
            {
                Some("当前后台版本不支持环境变量参数。请使用新版 Quaker 重启后台后重试。")
            } else if matches!(
                method,
                "stacks"
                    | "stack"
                    | "create_stack"
                    | "update_stack"
                    | "delete_stack"
                    | "clone_stack"
                    | "export_stack"
                    | "import_stack"
                    | "stack_orchestration_status"
                    | "cancel_stack_orchestration"
                    | "start_stack"
                    | "stop_stack"
                    | "restart_stack"
            ) && error.message == "未知方法"
            {
                Some("当前后台版本不支持编排蓝图功能。请使用新版 Quaker 重启后台后重试。")
            } else if method == "type_configure"
                && params["args"].is_null()
                && error.message == "invalid type: null, expected a sequence"
            {
                Some("当前后台版本不支持恢复类型默认参数。请使用新版 Quaker 重启后台后重试。")
            } else if method == "delete_run" && error.message == "未知方法" {
                Some("当前后台版本不支持删除运行记录。请使用新版 Quaker 重启后台后重试。")
            } else if method == "delete_runs" && error.message == "未知方法" {
                Some("当前后台版本不支持批量删除运行记录。请使用新版 Quaker 重启后台后重试。")
            } else if matches!(
                method,
                "log_retention_status" | "set_log_retention" | "cleanup_logs"
            ) && error.message == "未知方法"
            {
                Some("当前后台版本不支持日志保留策略与自动清理。请使用新版 Quaker 重启后台后重试。")
            } else if method == "delete_project" && error.message == "未知方法" {
                Some("当前后台版本不支持删除项目。请使用新版 Quaker 重启后台后重试。")
            } else if method == "prepare_daemon_restart" && error.message == "未知方法" {
                Some("当前后台版本不支持从设置重启。请先手动退出旧后台，再点击「重连并刷新项目」。")
            } else if method == "runtime_dashboard" && error.message == "未知方法" {
                Some("当前后台版本不支持运行看板。请使用新版 Quaker 重启后台后重试。")
            } else if matches!(
                method,
                "env_check" | "env_preflight"
                    | "maven_build_settings"
                    | "maven_build_configure"
                    | "env_configure"
                    | "env_install"
                    | "env_install_status"
                    | "env_cancel_install"
                    | "env_uninstall"
            ) && error.message == "未知方法"
            {
                Some("当前后台版本不支持运行环境检查与安装。请使用新版 Quaker 重启后台后重试。")
            } else if matches!(method, "reload_status" | "set_watch" | "hotswap")
                && error.message == "未知方法"
            {
                Some("当前后台版本不支持源码监听与字节码热更新。请前往设置点击「重启后台服务」后重试。")
            } else {
                None
            };
            if let Some(message) = message {
                return Self {
                    code: Self::BACKEND_UPDATE_REQUIRED.into(),
                    message: message.into(),
                    transport: false,
                };
            }
        }
        Self {
            code: error.code,
            message: error.message,
            transport: false,
        }
    }
}

impl fmt::Display for IpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}] {}", self.code, self.message)
    }
}

#[derive(Serialize)]
struct Request<'a> {
    version: u8,
    method: &'a str,
    params: &'a Value,
}

#[derive(Deserialize)]
struct Response {
    ok: bool,
    #[serde(default)]
    data: Option<Value>,
    #[serde(default)]
    error: Option<ResponseError>,
}

#[derive(Deserialize)]
struct ResponseError {
    code: String,
    message: String,
}

impl IpcClient {
    pub fn from_runtime_dir() -> Result<Self, IpcError> {
        Ok(Self {
            socket_path: crate::platform::socket_path()
                .map_err(|error| IpcError::transport(error.to_string()))?,
            supports_snapshot: Arc::new(AtomicBool::new(true)),
            supports_incremental_logs: Arc::new(AtomicBool::new(true)),
        })
    }

    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    pub fn list(&self) -> Result<Vec<Config>, IpcError> {
        self.call("list", json!({}))
    }

    /// Fetches `{ configs, projects, groups, stacks }` in a single IPC round-trip,
    /// seamlessly falling back to 4 legacy calls if connected to an older daemon.
    pub fn workspace_snapshot(&self) -> Result<WorkspaceSnapshot, IpcError> {
        if self.supports_snapshot.load(Ordering::Relaxed) {
            match self.call::<WorkspaceSnapshot>("workspace_snapshot", json!({})) {
                Ok(snapshot) => return Ok(snapshot),
                Err(error)
                    if !error.transport && error.message.contains("未知方法") =>
                {
                    self.supports_snapshot.store(false, Ordering::Relaxed);
                }
                Err(error) => return Err(error),
            }
        }
        Ok(WorkspaceSnapshot {
            configs: self.list()?,
            projects: self.projects()?,
            groups: self.groups()?,
            stacks: self.stacks().unwrap_or_default(),
            reload_states: BTreeMap::new(),
        })
    }

    pub fn restart_backend(&self) -> Result<(), IpcError> {
        #[derive(Deserialize)]
        struct DaemonInfo {
            pid: u32,
        }
        let previous: DaemonInfo = self.call("prepare_daemon_restart", json!({}))?;
        // The old listener has closed. The normal activation path starts or joins its successor.
        let current: DaemonInfo = self.call("daemon_info", json!({}))?;
        if current.pid == previous.pid {
            return Err(IpcError::protocol("仍连接到原后台进程，请重新尝试"));
        }
        self.supports_snapshot.store(true, Ordering::Relaxed);
        self.supports_incremental_logs
            .store(true, Ordering::Relaxed);
        Ok(())
    }

    pub fn runtime_dashboard(&self) -> Result<crate::runtime::Snapshot, IpcError> {
        self.call("runtime_dashboard", json!({}))
    }

    pub fn projects(&self) -> Result<Vec<Project>, IpcError> {
        self.call("projects", json!({}))
    }

    pub fn delete_project(
        &self,
        project_id: &str,
    ) -> Result<crate::DeletedProject, IpcError> {
        self.call("delete_project", json!({ "project_id": project_id }))
    }

    pub fn groups(&self) -> Result<Vec<Group>, IpcError> {
        self.call("groups", json!({}))
    }

    pub fn scan_group(&self, path: String) -> Result<Group, IpcError> {
        self.call("scan_group", json!({ "path": path }))
    }

    pub fn create_group(&self, name: String, project_ids: Vec<String>) -> Result<Group, IpcError> {
        self.call(
            "create_group",
            json!({ "name": name, "project_ids": project_ids }),
        )
    }

    pub fn add_to_group(
        &self,
        group_id: String,
        project_ids: Vec<String>,
    ) -> Result<Group, IpcError> {
        self.call(
            "add_to_group",
            json!({ "group_id": group_id, "project_ids": project_ids }),
        )
    }

    pub fn remove_from_group(
        &self,
        group_id: String,
        project_ids: Vec<String>,
    ) -> Result<Group, IpcError> {
        self.call(
            "remove_from_group",
            json!({ "group_id": group_id, "project_ids": project_ids }),
        )
    }

    pub fn type_settings(
        &self,
        kind: String,
        argument_kind: ArgumentKind,
    ) -> Result<TypeSettings, IpcError> {
        self.call(
            "type_settings",
            argument_params(json!({ "kind": kind }), argument_kind),
        )
    }

    pub fn type_configure(
        &self,
        kind: String,
        argument_kind: ArgumentKind,
        args: Option<Vec<String>>,
    ) -> Result<TypeSettings, IpcError> {
        self.call(
            "type_configure",
            argument_params(json!({ "kind": kind, "args": args }), argument_kind),
        )
    }

    pub fn project_settings(
        &self,
        project_id: String,
        argument_kind: ArgumentKind,
    ) -> Result<ProjectSettings, IpcError> {
        self.call(
            "project_settings",
            argument_params(json!({ "project_id": project_id }), argument_kind),
        )
    }

    pub fn project_configure(
        &self,
        project_id: String,
        argument_kind: ArgumentKind,
        args: Option<Vec<String>>,
    ) -> Result<ProjectSettings, IpcError> {
        self.call(
            "project_configure",
            argument_params(
                json!({ "project_id": project_id, "args": args }),
                argument_kind,
            ),
        )
    }

    pub fn import(&self, path: String) -> Result<Vec<Config>, IpcError> {
        match fs::metadata(&path) {
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => {
                return Err(IpcError {
                    code: "INVALID".into(),
                    message: "所选路径不是目录".into(),
                    transport: false,
                });
            }
            Err(error) => {
                return Err(IpcError {
                    code: "INVALID".into(),
                    message: format!("无法访问所选项目目录：{error}"),
                    transport: false,
                });
            }
        }
        self.call("import", json!({ "path": path }))
    }

    pub fn configure(
        &self,
        config_id: String,
        argument_kind: ArgumentKind,
        args: Option<Vec<String>>,
    ) -> Result<Config, IpcError> {
        self.call(
            "configure",
            argument_params(
                json!({ "config_id": config_id, "args": args }),
                argument_kind,
            ),
        )
    }

    pub fn start_with_stack(
        &self,
        config_id: String,
        stack_id: Option<String>,
    ) -> Result<Run, IpcError> {
        let mut params = json!({ "config_id": config_id });
        if let Some(stack_id) = stack_id {
            params["stack_id"] = json!(stack_id);
        }
        self.call("start", params)
    }

    pub fn stacks(&self) -> Result<Vec<Stack>, IpcError> {
        self.call("stacks", json!({}))
    }

    pub fn create_stack(
        &self,
        name: String,
        description: String,
        items: Vec<StackItemInput>,
        env: Vec<StackEnvVar>,
    ) -> Result<Stack, IpcError> {
        self.call(
            "create_stack",
            json!({
                "name": name,
                "description": description,
                "items": items,
                "env": env,
            }),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_stack(
        &self,
        stack_id: String,
        name: Option<String>,
        description: Option<String>,
        items: Option<Vec<StackItemInput>>,
        env: Option<Vec<StackEnvVar>>,
        failure_policy: Option<String>,
        edges: Option<Vec<crate::StackEdge>>,
    ) -> Result<Stack, IpcError> {
        let mut params = json!({ "stack_id": stack_id });
        if let Some(name) = name {
            params["name"] = json!(name);
        }
        if let Some(description) = description {
            params["description"] = json!(description);
        }
        if let Some(items) = items {
            params["items"] = json!(items);
        }
        if let Some(env) = env {
            params["env"] = json!(env);
        }
        if let Some(failure_policy) = failure_policy {
            params["failure_policy"] = json!(failure_policy);
        }
        if let Some(edges) = edges {
            params["edges"] = json!(edges);
        }
        self.call("update_stack", params)
    }

    pub fn clone_stack(
        &self,
        stack_id: &str,
        name: Option<String>,
    ) -> Result<Stack, IpcError> {
        let mut params = json!({ "stack_id": stack_id });
        if let Some(name) = name {
            params["name"] = json!(name);
        }
        self.call("clone_stack", params)
    }

    pub fn export_stack(&self, stack_id: &str) -> Result<Value, IpcError> {
        self.call("export_stack", json!({ "stack_id": stack_id }))
    }

    pub fn import_stack(
        &self,
        blueprint: Value,
        name: Option<String>,
    ) -> Result<crate::ImportStackResult, IpcError> {
        self.call(
            "import_stack",
            json!({ "blueprint": blueprint, "name": name }),
        )
    }

    pub fn stack_orchestration_status(
        &self,
        stack_id: &str,
    ) -> Result<crate::OrchestrationSnapshot, IpcError> {
        self.call("stack_orchestration_status", json!({ "stack_id": stack_id }))
    }

    pub fn cancel_stack_orchestration(
        &self,
        stack_id: &str,
    ) -> Result<crate::OrchestrationSnapshot, IpcError> {
        self.call("cancel_stack_orchestration", json!({ "stack_id": stack_id }))
    }

    pub fn delete_stack(&self, stack_id: &str) -> Result<(), IpcError> {
        let _: Value = self.call("delete_stack", json!({ "stack_id": stack_id }))?;
        Ok(())
    }

    pub fn start_stack(&self, stack_id: &str) -> Result<StackActionReport, IpcError> {
        self.call("start_stack", json!({ "stack_id": stack_id }))
    }

    pub fn restart_stack(&self, stack_id: &str) -> Result<StackActionReport, IpcError> {
        self.call("restart_stack", json!({ "stack_id": stack_id }))
    }

    pub fn stop_stack(&self, stack_id: &str) -> Result<StackActionReport, IpcError> {
        self.call("stop_stack", json!({ "stack_id": stack_id }))
    }

    pub fn stop(&self, config_id: String, run_id: String) -> Result<Run, IpcError> {
        self.call("stop", json!({ "config_id": config_id, "run_id": run_id }))
    }

    pub fn runs(&self, config_id: String) -> Result<Vec<Run>, IpcError> {
        self.call("runs", json!({ "config_id": config_id }))
    }

    pub fn delete_run(&self, config_id: &str, run_id: &str) -> Result<DeletedRun, IpcError> {
        self.call(
            "delete_run",
            json!({ "config_id": config_id, "run_id": run_id }),
        )
    }

    pub fn delete_runs(
        &self,
        config_id: &str,
        run_ids: &[String],
    ) -> Result<crate::DeletedRuns, IpcError> {
        self.call(
            "delete_runs",
            json!({ "config_id": config_id, "run_ids": run_ids }),
        )
    }

    pub fn log_retention_status(&self) -> Result<crate::LogStorageStats, IpcError> {
        self.call("log_retention_status", json!({}))
    }

    pub fn set_log_retention(
        &self,
        policy: &crate::LogRetentionPolicy,
    ) -> Result<crate::LogStorageStats, IpcError> {
        self.call("set_log_retention", serde_json::to_value(policy).unwrap_or_else(|_| json!({})))
    }

    pub fn cleanup_logs(&self, force_all: bool) -> Result<crate::LogCleanupReport, IpcError> {
        self.call("cleanup_logs", json!({ "force_all": force_all }))
    }

    pub fn logs(&self, run_id: String, stream: LogStream) -> Result<LogOutput, IpcError> {
        self.call(
            "logs",
            json!({ "run_id": run_id, "stream": stream.as_str() }),
        )
    }

    /// Queries log tail with an optional `known_len` byte cursor so the daemon skips
    /// disk reads and 64 KiB JSON payloads whenever the log file length is unchanged.
    pub fn logs_since(
        &self,
        run_id: String,
        stream: LogStream,
        known_len: Option<u64>,
    ) -> Result<LogOutput, IpcError> {
        if let Some(len) = known_len
            && self.supports_incremental_logs.load(Ordering::Relaxed)
        {
            match self.call::<LogOutput>(
                "logs",
                json!({
                    "run_id": run_id,
                    "stream": stream.as_str(),
                    "known_len": len,
                }),
            ) {
                Ok(output) => return Ok(output),
                Err(error)
                    if !error.transport && error.message.contains("known_len") =>
                {
                    self.supports_incremental_logs
                        .store(false, Ordering::Relaxed);
                }
                Err(error) => return Err(error),
            }
        }
        self.logs(run_id, stream)
    }

    pub fn maven_preferences(
        &self, project_id: Option<&str>, change: Option<crate::BuildChange>,
    ) -> Result<crate::BuildPreferencesView, IpcError> {
        let method = if change.is_some() { "maven_build_configure" } else { "maven_build_settings" };
        self.call(method, json!({ "project_id": project_id, "change": change }))
    }

    pub fn env_check(&self, manual: bool) -> Result<Option<EnvCheckSnapshot>, IpcError> {
        if manual {
            return self.call("env_check", json!({ "refresh": true })).map(Some);
        }
        #[derive(Deserialize)]
        struct Preflight { snapshot: Option<EnvCheckSnapshot> }
        let response: Preflight = self.call("env_preflight", json!({}))?;
        Ok(response.snapshot)
    }

    pub fn env_configure(&self, params: Value) -> Result<EnvConfig, IpcError> {
        self.call("env_configure", params)
    }

    pub fn env_install(
        &self,
        env_id: &str,
        version: Option<&str>,
        include_deps: bool,
    ) -> Result<EnvInstallJob, IpcError> {
        self.call(
            "env_install",
            json!({
                "env_id": env_id,
                "version": version,
                "include_deps": include_deps,
            }),
        )
    }

    pub fn env_install_status(&self, job_id: Option<&str>) -> Result<Vec<EnvInstallJob>, IpcError> {
        self.call("env_install_status", json!({ "job_id": job_id }))
    }

    pub fn env_cancel_install(&self, job_id: &str) -> Result<EnvInstallJob, IpcError> {
        self.call("env_cancel_install", json!({ "job_id": job_id }))
    }

    pub fn env_uninstall(&self, env_id: &str) -> Result<(), IpcError> {
        let _: Value = self.call("env_uninstall", json!({ "env_id": env_id }))?;
        Ok(())
    }

    pub fn set_watch(&self, config_id: &str, enabled: bool) -> Result<ReloadStateView, IpcError> {
        self.call(
            "set_watch",
            json!({ "config_id": config_id, "enabled": enabled }),
        )
    }

    pub fn hotswap(&self, config_id: &str) -> Result<HotswapReport, IpcError> {
        self.call("hotswap", json!({ "config_id": config_id }))
    }

    fn call<T: DeserializeOwned>(&self, method: &str, params: Value) -> Result<T, IpcError> {
        let mut stream =
            crate::launcher::connect_or_start(&self.socket_path).map_err(|error| {
                IpcError::transport(format!(
                    "无法连接 Quaker 后台（{}）：{error:#}。请检查启动日志后重连",
                    self.socket_path.display()
                ))
            })?;

        if matches!(
            method,
            "runtime_dashboard" | "prepare_daemon_restart" | "daemon_info"
        ) {
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(12)))
                .map_err(|error| IpcError::transport(format!("设置 IPC 读取超时失败：{error}")))?;
        } else if method == "hotswap" {
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(180)))
                .map_err(|error| IpcError::transport(format!("设置 IPC 读取超时失败：{error}")))?;
        }
        let request = serde_json::to_vec(&Request {
            version: PROTOCOL_VERSION,
            method,
            params: &params,
        })
        .map_err(|error| IpcError::protocol(format!("无法编码请求：{error}")))?;
        stream
            .write_all(&request)
            .and_then(|()| stream.write_all(b"\n"))
            .and_then(|()| stream.flush())
            .map_err(|error| IpcError::transport(format!("向 quakerd 发送请求失败：{error}")))?;

        let mut response = String::new();
        let bytes = BufReader::new(stream)
            .take(MAX_RESPONSE_BYTES + 1)
            .read_line(&mut response)
            .map_err(|error| IpcError::transport(format!("读取 quakerd 响应失败：{error}")))?;
        if bytes == 0 {
            return Err(IpcError::transport("quakerd 未返回响应，连接已关闭"));
        }
        if bytes as u64 > MAX_RESPONSE_BYTES || !response.ends_with('\n') {
            return Err(IpcError::protocol("quakerd 响应超过 1 MiB 或不是完整单行"));
        }

        let response: Response = serde_json::from_str(response.trim_end_matches(['\r', '\n']))
            .map_err(|error| IpcError::protocol(format!("quakerd 返回了无效 JSON：{error}")))?;
        if response.ok {
            let data = response
                .data
                .ok_or_else(|| IpcError::protocol("quakerd 成功响应缺少 data"))?;
            serde_json::from_value(data).map_err(|error| {
                IpcError::protocol(format!("{method} 的响应 data 不符合 IPC v1：{error}"))
            })
        } else {
            let error = response
                .error
                .ok_or_else(|| IpcError::protocol("quakerd 失败响应缺少 error"))?;
            Err(IpcError::backend(error, method, &params))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::TypeSettings;
    use serde_json::{from_value, json};

    #[test]
    fn type_settings_accept_legacy_responses_without_configured() {
        let legacy: TypeSettings =
            from_value(json!({"kind": "maven", "args": ["--server.port=8081"]})).unwrap();
        assert_eq!(legacy.configured, None);
        assert_eq!(
            legacy.into_override(),
            Some(vec!["--server.port=8081".into()])
        );

        let legacy_empty: TypeSettings = from_value(json!({"kind": "cargo", "args": []})).unwrap();
        assert_eq!(legacy_empty.into_override(), None);
    }

    #[test]
    fn type_settings_preserve_explicit_empty_overrides() {
        let explicit: TypeSettings =
            from_value(json!({"kind": "cargo", "args": [], "configured": true})).unwrap();
        let inherited: TypeSettings =
            from_value(json!({"kind": "cargo", "args": [], "configured": false})).unwrap();
        assert_eq!(explicit.into_override(), Some(vec![]));
        assert_eq!(inherited.into_override(), None);
        assert!(from_value::<TypeSettings>(json!({"configured": false})).is_err());
    }

    #[test]
    fn delete_project_unknown_method_maps_to_backend_update_required() {
        let err = super::IpcError::backend(
            super::ResponseError {
                code: "INVALID".into(),
                message: "未知方法".into(),
            },
            "delete_project",
            &json!({"project_id": "proj-1"}),
        );
        assert_eq!(err.code, super::IpcError::BACKEND_UPDATE_REQUIRED);
        assert!(err.message.contains("删除项目"));
    }
}
