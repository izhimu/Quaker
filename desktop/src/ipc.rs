use std::{
    env, fmt, fs,
    io::{BufRead, BufReader, Read, Write},
    path::PathBuf,
};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

const PROTOCOL_VERSION: u8 = 1;
const MAX_RESPONSE_BYTES: u64 = 1024 * 1024;

#[derive(Clone, Debug)]
pub struct IpcClient {
    socket_path: PathBuf,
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
    pub current_run: Option<Run>,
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
}

#[derive(Clone, Debug)]
pub struct IpcError {
    pub code: String,
    pub message: String,
    pub transport: bool,
}

impl IpcError {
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
    params: Value,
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
        let runtime_dir = env::var_os("XDG_RUNTIME_DIR").ok_or_else(|| {
            IpcError::transport("未设置 XDG_RUNTIME_DIR，无法定位 quakerd 控制 socket")
        })?;
        Ok(Self {
            socket_path: PathBuf::from(runtime_dir)
                .join("quaker")
                .join("control.sock"),
        })
    }

    pub fn list(&self) -> Result<Vec<Config>, IpcError> {
        self.call("list", json!({}))
    }

    pub fn projects(&self) -> Result<Vec<Project>, IpcError> {
        self.call("projects", json!({}))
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

    pub fn type_settings(&self, kind: String) -> Result<TypeSettings, IpcError> {
        self.call("type_settings", json!({ "kind": kind }))
    }

    pub fn type_configure(
        &self,
        kind: String,
        args: Vec<String>,
    ) -> Result<TypeSettings, IpcError> {
        self.call("type_configure", json!({ "kind": kind, "args": args }))
    }

    pub fn project_settings(&self, project_id: String) -> Result<ProjectSettings, IpcError> {
        self.call("project_settings", json!({ "project_id": project_id }))
    }

    pub fn project_configure(
        &self,
        project_id: String,
        args: Option<Vec<String>>,
    ) -> Result<ProjectSettings, IpcError> {
        self.call(
            "project_configure",
            json!({ "project_id": project_id, "args": args }),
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
        args: Option<Vec<String>>,
    ) -> Result<Config, IpcError> {
        self.call("configure", json!({ "config_id": config_id, "args": args }))
    }

    pub fn start(&self, config_id: String) -> Result<Run, IpcError> {
        self.call("start", json!({ "config_id": config_id }))
    }

    pub fn stop(&self, config_id: String, run_id: String) -> Result<Run, IpcError> {
        self.call("stop", json!({ "config_id": config_id, "run_id": run_id }))
    }

    pub fn runs(&self, config_id: String) -> Result<Vec<Run>, IpcError> {
        self.call("runs", json!({ "config_id": config_id }))
    }

    pub fn logs(&self, run_id: String, stream: LogStream) -> Result<LogOutput, IpcError> {
        self.call(
            "logs",
            json!({ "run_id": run_id, "stream": stream.as_str() }),
        )
    }

    fn call<T: DeserializeOwned>(&self, method: &str, params: Value) -> Result<T, IpcError> {
        let mut stream =
            quaker_backend::launcher::connect_or_start(&self.socket_path).map_err(|error| {
                IpcError::transport(format!(
                    "无法连接 Quaker 后台（{}）：{error:#}。请检查启动日志后重连",
                    self.socket_path.display()
                ))
            })?;

        let request = serde_json::to_vec(&Request {
            version: PROTOCOL_VERSION,
            method,
            params,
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
            serde_json::from_value(data)
                .map_err(|error| IpcError::protocol(format!("响应 data 不符合 IPC v1：{error}")))
        } else {
            let error = response
                .error
                .ok_or_else(|| IpcError::protocol("quakerd 失败响应缺少 error"))?;
            Err(IpcError {
                code: error.code,
                message: error.message,
                transport: false,
            })
        }
    }
}
