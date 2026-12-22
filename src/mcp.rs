//! Native Stdio MCP server (`quaker stdio` / `quaker mcp --stdio`) exposing Quaker's
//! project discovery, live runtime telemetry, log inspection, layered configuration, and
//! DAG stack orchestration capabilities to MCP clients.

use crate::cli::lookup;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Map, Value, json};
use std::{
    io::{self, BufRead, Read, Write},
    path::Path,
};

const PROTOCOL: &str = "2025-11-25";
const SUPPORTED_PROTOCOLS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const LIMIT: usize = 256 * 1024;

/// Total number of MCP tools exposed by `quaker stdio` / `quaker mcp --stdio`.
pub const TOOL_COUNT: usize = 22;

fn annotations(read_only: bool, destructive: bool, idempotent: bool) -> Value {
    json!({
        "readOnlyHint": read_only,
        "destructiveHint": if read_only { false } else { destructive },
        "idempotentHint": if read_only { true } else { idempotent },
        "openWorldHint": false
    })
}

fn schema(properties: Value, required: &[&str]) -> Value {
    let mut obj = Map::new();
    obj.insert("type".into(), json!("object"));
    obj.insert("properties".into(), properties);
    if !required.is_empty() {
        obj.insert("required".into(), json!(required));
    }
    obj.insert("additionalProperties".into(), json!(false));
    Value::Object(obj)
}

pub(crate) fn tool_definitions() -> Vec<Value> {
    vec![
        // ── Read-Only Discovery, Telemetry & Log Tools (11) ──
        json!({
            "name": "quaker_resolve_path",
            "description": "查找绝对源码文件或目录路径所属的已登记项目，以及各所属项目组的所有成员和启动入口。",
            "annotations": annotations(true, false, true),
            "inputSchema": schema(
                json!({
                    "path": {
                        "type": "string",
                        "description": "本机已存在的源码文件或目录绝对路径。"
                    }
                }),
                &["path"]
            )
        }),
        json!({
            "name": "quaker_group_projects",
            "description": "按已知项目组 ID 查询成员项目、源码目录和启动入口。",
            "annotations": annotations(true, false, true),
            "inputSchema": schema(
                json!({
                    "group_id": {
                        "type": "string",
                        "description": "项目组 ID。"
                    }
                }),
                &["group_id"]
            )
        }),
        json!({
            "name": "quaker_workspace",
            "description": "获取 Quaker 工作区全景快照，一次性返回全部启动入口配置（configs）、已登记项目（projects）、项目组（groups）与服务编排组（stacks）。",
            "annotations": annotations(true, false, true),
            "inputSchema": schema(json!({}), &[])
        }),
        json!({
            "name": "quaker_list",
            "description": "列出已登记的启动入口配置及当前活跃运行实例，支持按项目类型或仅活跃运行实例筛选。",
            "annotations": annotations(true, false, true),
            "inputSchema": schema(
                json!({
                    "kind": {
                        "type": "string",
                        "enum": ["maven", "gradle", "cargo", "node"],
                        "description": "可选：按项目类型筛选（maven / gradle / cargo / node）。"
                    },
                    "only_active": {
                        "type": "boolean",
                        "description": "可选：为 true 时仅返回当前有活跃运行实例的启动配置。"
                    }
                }),
                &[]
            )
        }),
        json!({
            "name": "quaker_status",
            "description": "查询单个启动入口的配置详情及实时运行实例指标（PID、监听端口、CPU、内存；未运行时 instance 为 null）。",
            "annotations": annotations(true, false, true),
            "inputSchema": schema(
                json!({
                    "config_id": {
                        "type": "string",
                        "description": "启动入口配置 ID。"
                    }
                }),
                &["config_id"]
            )
        }),
        json!({
            "name": "quaker_dashboard",
            "description": "获取实时运行看板快照，包含所有活跃托管实例的 PID、进程数、监听端口、CPU、内存、磁盘 I/O 与网络吞吐指标。",
            "annotations": annotations(true, false, true),
            "inputSchema": schema(json!({}), &[])
        }),
        json!({
            "name": "quaker_runs",
            "description": "按从新到旧列出指定启动入口的历史运行记录（run_id、状态、详情与所属编排组）。",
            "annotations": annotations(true, false, true),
            "inputSchema": schema(
                json!({
                    "config_id": {
                        "type": "string",
                        "description": "启动入口配置 ID。"
                    }
                }),
                &["config_id"]
            )
        }),
        json!({
            "name": "quaker_logs",
            "description": "读取指定运行记录最近 64 KiB 日志输出（编译报错查 build，运行时排查查 stdout 与 stderr）。",
            "annotations": annotations(true, false, true),
            "inputSchema": schema(
                json!({
                    "run_id": {
                        "type": "string",
                        "description": "运行记录 ID。"
                    },
                    "stream": {
                        "type": "string",
                        "enum": ["stdout", "stderr", "build"],
                        "description": "日志流类型：stdout（默认）、stderr 或 build。"
                    }
                }),
                &["run_id"]
            )
        }),
        json!({
            "name": "quaker_stacks",
            "description": "查询服务编排组：不传 stack_id 时列出全部编排组；传入 stack_id 时返回该编排组详情与实时 DAG 编排状态，设 export_blueprint=true 时导出跨机器 v2-blueprint JSON。",
            "annotations": annotations(true, false, true),
            "inputSchema": schema(
                json!({
                    "stack_id": {
                        "type": "string",
                        "description": "可选：指定编排组 ID。"
                    },
                    "export_blueprint": {
                        "type": "boolean",
                        "description": "可选：需配合 stack_id 使用，为 true 时导出 quaker.orchestration/v2-blueprint 蓝图 JSON。"
                    }
                }),
                &[]
            )
        }),
        json!({
            "name": "quaker_env_check",
            "description": "检测本机运行环境与工具链状态（JDK、Maven、mvnd、Gradle、Node.js、Bun、pnpm、Yarn、Rust）及已登记项目的缺失环境提醒。",
            "annotations": annotations(true, false, true),
            "inputSchema": schema(
                json!({
                    "refresh": {
                        "type": "boolean",
                        "description": "可选：为 true 时强制重新探测本机工具链而不使用缓存。"
                    }
                }),
                &[]
            )
        }),
        json!({
            "name": "quaker_log_retention",
            "description": "查询历史运行日志磁盘占用统计（总字节数、可清理字节数、过期运行数）及当前自动保留清理策略。",
            "annotations": annotations(true, false, true),
            "inputSchema": schema(json!({}), &[])
        }),
        // ── Mutating Service, Stack, Project & Config Tools (11) ──
        json!({
            "name": "quaker_start",
            "description": "构建（Maven / Cargo 如需）并启动指定启动入口；若已在运行则直接返回当前运行实例。",
            "annotations": annotations(false, false, false),
            "inputSchema": schema(
                json!({
                    "config_id": {
                        "type": "string",
                        "description": "启动入口配置 ID。"
                    },
                    "stack_id": {
                        "type": "string",
                        "description": "可选：关联的编排组 ID（应用该编排组的环境变量覆盖）。"
                    }
                }),
                &["config_id"]
            )
        }),
        json!({
            "name": "quaker_stop",
            "description": "停止指定启动入口的活跃运行实例；省略 run_id 时自动查询并停止当前活跃实例。",
            "annotations": annotations(false, true, true),
            "inputSchema": schema(
                json!({
                    "config_id": {
                        "type": "string",
                        "description": "启动入口配置 ID。"
                    },
                    "run_id": {
                        "type": "string",
                        "description": "可选：预期停止的运行记录 ID（防止 STALE_RUN 竞态误停新实例）。"
                    }
                }),
                &["config_id"]
            )
        }),
        json!({
            "name": "quaker_restart",
            "description": "先停止指定启动入口的当前活跃实例（若存在），再重新构建并启动，返回新的运行记录。",
            "annotations": annotations(false, true, false),
            "inputSchema": schema(
                json!({
                    "config_id": {
                        "type": "string",
                        "description": "启动入口配置 ID。"
                    },
                    "run_id": {
                        "type": "string",
                        "description": "可选：预期停止的当前运行记录 ID。"
                    }
                }),
                &["config_id"]
            )
        }),
        json!({
            "name": "quaker_stack_action",
            "description": "执行服务编排组生命周期操作：start（按 DAG 依赖分层并发启动并校验就绪探针）、stop（按依赖逆序停止）、restart（重启编排组）或 cancel（取消正在执行的编排任务）。",
            "annotations": annotations(false, true, false),
            "inputSchema": schema(
                json!({
                    "stack_id": {
                        "type": "string",
                        "description": "编排组 ID。"
                    },
                    "action": {
                        "type": "string",
                        "enum": ["start", "stop", "restart", "cancel"],
                        "description": "要执行的编排动作。"
                    }
                }),
                &["stack_id", "action"]
            )
        }),
        json!({
            "name": "quaker_create_stack",
            "description": "创建新的服务编排组，支持指定成员启动入口、组级环境变量（KEY=VALUE）、失败策略与 DAG 依赖连线。",
            "annotations": annotations(false, false, false),
            "inputSchema": schema(
                json!({
                    "name": {
                        "type": "string",
                        "description": "编排组名称。"
                    },
                    "description": {
                        "type": "string",
                        "description": "可选：编排组说明。"
                    },
                    "config_ids": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "可选：包含的启动入口 config_id 列表。"
                    },
                    "env": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "可选：组级环境变量列表，每项格式为 KEY=VALUE（支持 ${VAR} 引用）。"
                    },
                    "failure_policy": {
                        "type": "string",
                        "enum": ["abort", "continue", "rollback"],
                        "description": "可选：节点启动失败策略（默认 abort）。"
                    },
                    "edges": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "required": ["from_config_id", "to_config_id"],
                            "properties": {
                                "from_config_id": { "type": "string" },
                                "to_config_id": { "type": "string" }
                            },
                            "additionalProperties": false
                        },
                        "description": "可选：DAG 依赖边（from_config_id 就绪后才启动 to_config_id）。"
                    }
                }),
                &["name"]
            )
        }),
        json!({
            "name": "quaker_import_stack",
            "description": "导入 quaker.orchestration/v2-blueprint 编排蓝图（通过 blueprint 对象或 blueprint_path 文件路径传入），自动按项目名、入口名与类型匹配本机启动入口并重映射 DAG 依赖边。",
            "annotations": annotations(false, false, false),
            "inputSchema": schema(
                json!({
                    "blueprint": {
                        "type": "object",
                        "description": "可选：v2-blueprint 蓝图 JSON 对象（与 blueprint_path 二选一）。"
                    },
                    "blueprint_path": {
                        "type": "string",
                        "description": "可选：本机 v2-blueprint JSON 文件绝对路径（与 blueprint 二选一）。"
                    },
                    "name": {
                        "type": "string",
                        "description": "可选：导入后的新编排组名称。"
                    }
                }),
                &[]
            )
        }),
        json!({
            "name": "quaker_import_project",
            "description": "导入本地 Maven / Gradle / Cargo / Node(Bun) 项目目录（scan_group=false），或递归扫描父目录并创建/更新项目组（scan_group=true）。",
            "annotations": annotations(false, false, true),
            "inputSchema": schema(
                json!({
                    "path": {
                        "type": "string",
                        "description": "项目目录或扫描根目录的绝对路径。"
                    },
                    "scan_group": {
                        "type": "boolean",
                        "description": "可选：为 true 时递归扫描父目录并创建或更新同名项目组（默认 false）。"
                    }
                }),
                &["path"]
            )
        }),
        json!({
            "name": "quaker_configure",
            "description": "按层配置或重置启动参数（优先级：target 启动入口 > project 项目 > type 项目类型 > 默认值），支持应用参数（app）、Maven JVM 参数（jvm）与环境变量（env，格式 KEY=VALUE）。",
            "annotations": annotations(false, false, true),
            "inputSchema": schema(
                json!({
                    "scope": {
                        "type": "string",
                        "enum": ["target", "project", "type"],
                        "description": "配置层级：target（单个启动入口）、project（项目级）或 type（全局项目类型级）。"
                    },
                    "target_id": {
                        "type": "string",
                        "description": "目标标识：target 层传 config_id，project 层传 project_id，type 层传 maven / gradle / cargo / node。"
                    },
                    "argument_kind": {
                        "type": "string",
                        "enum": ["app", "jvm", "env"],
                        "description": "可选：参数类别，app（默认）、jvm（仅 maven / gradle）或 env（KEY=VALUE 列表）。"
                    },
                    "mode": {
                        "type": "string",
                        "enum": ["set", "inherit", "empty"],
                        "description": "写入模式：set（设为 args 列表）、inherit（恢复继承上层）或 empty（显式设为空列表）。"
                    },
                    "args": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "当 mode=set 时传入的参数列表（例如 [\"--port\", \"8080\"] 或 [\"RUST_LOG=debug\"]）。"
                    }
                }),
                &["scope", "target_id", "mode"]
            )
        }),
        json!({
            "name": "quaker_cleanup_logs",
            "description": "更新历史运行日志自动保留策略（auto_cleanup、max_age_days、max_total_mb，0 表示不限制）和/或立即清理已结束的历史运行日志（运行中实例不受影响）。",
            "annotations": annotations(false, true, true),
            "inputSchema": schema(
                json!({
                    "run_cleanup": {
                        "type": "boolean",
                        "description": "可选：是否立即执行日志清理（未修改策略时默认 true；仅修改策略且不想立即清理时可设 false）。"
                    },
                    "force_all": {
                        "type": "boolean",
                        "description": "可选：为 true 时清理全部已结束（exited / failed）的历史运行日志，忽略未过期条件。"
                    },
                    "auto_cleanup": {
                        "type": "boolean",
                        "description": "可选：更新后台自动清理开关。"
                    },
                    "max_age_days": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "可选：更新日志最大保留天数（0 表示不按天数淘汰）。"
                    },
                    "max_total_mb": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "可选：更新历史日志总容量上限 MiB（0 表示不按容量淘汰）。"
                    }
                }),
                &[]
            )
        }),
        json!({
            "name": "quaker_watch",
            "description": "查询或切换启动入口的源码监听零停机热重载（编译失败不断服）及前端 HMR 状态：仅传 config_id（或不传）时返回热重载能力与实时 HMR 遥测；传入 enabled=true/false 时开启或关闭指定入口的源码监听。",
            "annotations": annotations(false, false, true),
            "inputSchema": schema(
                json!({
                    "config_id": {
                        "type": "string",
                        "description": "可选：启动入口配置 ID（设置 enabled 时必填；省略时返回全部入口的热重载状态映射）。"
                    },
                    "enabled": {
                        "type": "boolean",
                        "description": "可选：设为 true 开启源码监听自动构建热切换，设为 false 关闭；省略时仅查询状态。"
                    }
                }),
                &[]
            )
        }),
        json!({
            "name": "quaker_hotswap",
            "description": "对运行中的 Maven / Gradle JVM 服务执行增量编译与字节码热更新（Instrumentation.redefineClasses 零停机替换方法体，PID 与内存态保持不变；若检测到 Spring Boot DevTools 则自动触发增量上下文热重载；若包含新增字段/方法签名变更则返回 HOTSWAP_STRUCTURAL_CHANGE 提示完整重启）。",
            "annotations": annotations(false, false, false),
            "inputSchema": schema(
                json!({
                    "config_id": {
                        "type": "string",
                        "description": "运行中的 Maven 或 Gradle 启动入口配置 ID。"
                    }
                }),
                &["config_id"]
            )
        }),
    ]
}

fn tools() -> Value {
    json!({ "tools": tool_definitions() })
}

fn is_known_tool(name: &str) -> bool {
    matches!(
        name,
        "quaker_resolve_path"
            | "quaker_group_projects"
            | "quaker_workspace"
            | "quaker_list"
            | "quaker_status"
            | "quaker_dashboard"
            | "quaker_runs"
            | "quaker_logs"
            | "quaker_stacks"
            | "quaker_env_check"
            | "quaker_log_retention"
            | "quaker_start"
            | "quaker_stop"
            | "quaker_restart"
            | "quaker_stack_action"
            | "quaker_create_stack"
            | "quaker_import_stack"
            | "quaker_import_project"
            | "quaker_configure"
            | "quaker_cleanup_logs"
            | "quaker_watch"
            | "quaker_hotswap"
    )
}

fn ensure_allowed_keys(args: &Map<String, Value>, allowed: &[&str]) -> Result<()> {
    for key in args.keys() {
        ensure!(
            allowed.contains(&key.as_str()),
            "INVALID: 未知参数字段 {key}"
        );
    }
    Ok(())
}

fn req_str<'a>(args: &'a Map<String, Value>, key: &str) -> Result<&'a str> {
    let val = args
        .get(key)
        .and_then(Value::as_str)
        .with_context(|| format!("INVALID: 缺少必填字符串参数 {key}"))?;
    ensure!(!val.trim().is_empty(), "INVALID: 参数 {key} 不能为空");
    Ok(val)
}

fn opt_str<'a>(args: &'a Map<String, Value>, key: &str) -> Result<Option<&'a str>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => {
            ensure!(!s.trim().is_empty(), "INVALID: 参数 {key} 不能为空字符串");
            Ok(Some(s.as_str()))
        }
        Some(_) => bail!("INVALID: 参数 {key} 必须是字符串"),
    }
}

fn opt_bool(args: &Map<String, Value>, key: &str) -> Result<Option<bool>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => bail!("INVALID: 参数 {key} 必须是布尔值"),
    }
}

fn opt_u64(args: &Map<String, Value>, key: &str) -> Result<Option<u64>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n
            .as_u64()
            .map(Some)
            .with_context(|| format!("INVALID: 参数 {key} 必须是非负整数")),
        Some(_) => bail!("INVALID: 参数 {key} 必须是非负整数"),
    }
}

fn opt_string_vec(args: &Map<String, Value>, key: &str) -> Result<Option<Vec<String>>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| {
                item.as_str()
                    .map(str::to_owned)
                    .with_context(|| format!("INVALID: 参数 {key} 的元素必须是字符串"))
            })
            .collect::<Result<Vec<_>>>()
            .map(Some),
        Some(_) => bail!("INVALID: 参数 {key} 必须是字符串数组"),
    }
}

fn req_abs_path<'a>(args: &'a Map<String, Value>, key: &str) -> Result<&'a str> {
    let raw = req_str(args, key)?;
    ensure!(
        Path::new(raw).is_absolute(),
        "INVALID: {key} 必须是绝对路径: {raw}"
    );
    Ok(raw)
}

fn active_run_id_with<F>(config_id: &str, rpc: &mut F) -> Result<Option<String>>
where
    F: FnMut(&str, &Value) -> Result<Value>,
{
    let configs = rpc("list", &json!({}))?;
    let list = configs.as_array().context("配置列表响应格式无效")?;
    let config = list
        .iter()
        .find(|item| item["id"].as_str() == Some(config_id))
        .context("NOT_FOUND: 配置不存在")?;
    Ok(config["current_run"]["id"].as_str().map(str::to_owned))
}

fn dispatch_tool_with<F>(name: &str, args: &Map<String, Value>, mut rpc: F) -> Result<Value>
where
    F: FnMut(&str, &Value) -> Result<Value>,
{
    match name {
        "quaker_resolve_path" => {
            ensure_allowed_keys(args, &["path"])?;
            let path = req_abs_path(args, "path")?;
            rpc("resolve_path", &json!({ "path": path }))
        }
        "quaker_group_projects" => {
            ensure_allowed_keys(args, &["group_id"])?;
            let group_id = req_str(args, "group_id")?;
            rpc("group", &json!({ "group_id": group_id }))
        }
        "quaker_workspace" => {
            ensure_allowed_keys(args, &[])?;
            rpc("workspace_snapshot", &json!({}))
        }
        "quaker_list" => {
            ensure_allowed_keys(args, &["kind", "only_active"])?;
            let kind = opt_str(args, "kind")?;
            if let Some(k) = kind {
                ensure!(
                    crate::adapter::BUILTIN_KINDS.contains(&k),
                    "INVALID: kind 仅支持 maven、gradle、cargo 或 node"
                );
            }
            let only_active = opt_bool(args, "only_active")?.unwrap_or(false);
            let configs = rpc("list", &json!({}))?;
            if kind.is_none() && !only_active {
                return Ok(configs);
            }
            let filtered: Vec<Value> = configs
                .as_array()
                .context("配置列表响应格式无效")?
                .iter()
                .filter(|cfg| {
                    kind.is_none_or(|k| cfg["kind"].as_str() == Some(k))
                        && (!only_active || !cfg["current_run"].is_null())
                })
                .cloned()
                .collect();
            Ok(Value::Array(filtered))
        }
        "quaker_status" => {
            ensure_allowed_keys(args, &["config_id"])?;
            let config_id = req_str(args, "config_id")?;
            let configs = rpc("list", &json!({}))?;
            let config = configs
                .as_array()
                .context("配置列表响应格式无效")?
                .iter()
                .find(|item| item["id"].as_str() == Some(config_id))
                .cloned()
                .context("NOT_FOUND: 配置不存在")?;
            let instance = if config["current_run"].is_null() {
                Value::Null
            } else {
                let dashboard = rpc("runtime_dashboard", &json!({}))?;
                dashboard["instances"]
                    .as_array()
                    .and_then(|items| {
                        items
                            .iter()
                            .find(|item| item["config_id"].as_str() == Some(config_id))
                            .cloned()
                    })
                    .unwrap_or(Value::Null)
            };
            Ok(json!({ "config": config, "instance": instance }))
        }
        "quaker_dashboard" => {
            ensure_allowed_keys(args, &[])?;
            rpc("runtime_dashboard", &json!({}))
        }
        "quaker_runs" => {
            ensure_allowed_keys(args, &["config_id"])?;
            let config_id = req_str(args, "config_id")?;
            rpc("runs", &json!({ "config_id": config_id }))
        }
        "quaker_logs" => {
            ensure_allowed_keys(args, &["run_id", "stream"])?;
            let run_id = req_str(args, "run_id")?;
            let stream = opt_str(args, "stream")?.unwrap_or("stdout");
            ensure!(
                matches!(stream, "stdout" | "stderr" | "build"),
                "INVALID: stream 仅支持 stdout、stderr 或 build"
            );
            rpc("logs", &json!({ "run_id": run_id, "stream": stream }))
        }
        "quaker_stacks" => {
            ensure_allowed_keys(args, &["stack_id", "export_blueprint"])?;
            let stack_id = opt_str(args, "stack_id")?;
            let export_bp = opt_bool(args, "export_blueprint")?.unwrap_or(false);
            match (stack_id, export_bp) {
                (None, false) => rpc("stacks", &json!({})),
                (None, true) => bail!("INVALID: export_blueprint=true 时必须提供 stack_id"),
                (Some(id), true) => rpc("export_stack", &json!({ "stack_id": id })),
                (Some(id), false) => {
                    let stack = rpc("stack", &json!({ "stack_id": id }))?;
                    let orch = rpc("stack_orchestration_status", &json!({ "stack_id": id }))?;
                    Ok(json!({
                        "stack": stack,
                        "orchestration_status": orch
                    }))
                }
            }
        }
        "quaker_env_check" => {
            ensure_allowed_keys(args, &["refresh"])?;
            let refresh = opt_bool(args, "refresh")?.unwrap_or(false);
            rpc("env_check", &json!({ "refresh": refresh }))
        }
        "quaker_log_retention" => {
            ensure_allowed_keys(args, &[])?;
            rpc("log_retention_status", &json!({}))
        }
        "quaker_start" => {
            ensure_allowed_keys(args, &["config_id", "stack_id"])?;
            let config_id = req_str(args, "config_id")?;
            let stack_id = opt_str(args, "stack_id")?;
            let mut payload = json!({ "config_id": config_id });
            if let Some(sid) = stack_id {
                payload["stack_id"] = json!(sid);
            }
            rpc("start", &payload)
        }
        "quaker_stop" => {
            ensure_allowed_keys(args, &["config_id", "run_id"])?;
            let config_id = req_str(args, "config_id")?;
            let run_id = match opt_str(args, "run_id")? {
                Some(id) => id.to_owned(),
                None => active_run_id_with(config_id, &mut rpc)?
                    .context("INVALID: 该配置当前没有运行中的实例")?,
            };
            rpc("stop", &json!({ "config_id": config_id, "run_id": run_id }))
        }
        "quaker_restart" => {
            ensure_allowed_keys(args, &["config_id", "run_id"])?;
            let config_id = req_str(args, "config_id")?;
            let run_to_stop = match opt_str(args, "run_id")? {
                Some(id) => Some(id.to_owned()),
                None => active_run_id_with(config_id, &mut rpc)?,
            };
            if let Some(run_id) = run_to_stop {
                rpc("stop", &json!({ "config_id": config_id, "run_id": run_id }))?;
            }
            rpc("start", &json!({ "config_id": config_id }))
        }
        "quaker_stack_action" => {
            ensure_allowed_keys(args, &["stack_id", "action"])?;
            let stack_id = req_str(args, "stack_id")?;
            let action = req_str(args, "action")?;
            let method = match action {
                "start" => "start_stack",
                "stop" => "stop_stack",
                "restart" => "restart_stack",
                "cancel" => "cancel_stack_orchestration",
                _ => bail!("INVALID: action 仅支持 start、stop、restart 或 cancel"),
            };
            rpc(method, &json!({ "stack_id": stack_id }))
        }
        "quaker_create_stack" => {
            ensure_allowed_keys(
                args,
                &[
                    "name",
                    "description",
                    "config_ids",
                    "env",
                    "failure_policy",
                    "edges",
                ],
            )?;
            let name = req_str(args, "name")?;
            let description = match args.get("description") {
                None | Some(Value::Null) => "",
                Some(Value::String(s)) => s.as_str(),
                Some(_) => bail!("INVALID: 参数 description 必须是字符串"),
            };
            let items: Vec<Value> = opt_string_vec(args, "config_ids")?
                .unwrap_or_default()
                .into_iter()
                .map(|cid| {
                    ensure!(!cid.trim().is_empty(), "INVALID: config_ids 包含空字符串");
                    Ok(json!({ "config_id": cid, "enabled": true }))
                })
                .collect::<Result<Vec<_>>>()?;
            let env: Vec<Value> = opt_string_vec(args, "env")?
                .unwrap_or_default()
                .into_iter()
                .map(|entry| {
                    let (k, v) = entry
                        .split_once('=')
                        .context("INVALID: env 每项格式必须为 KEY=VALUE")?;
                    ensure!(!k.trim().is_empty(), "INVALID: 环境变量名不能为空");
                    Ok(json!({ "key": k, "value": v, "enabled": true }))
                })
                .collect::<Result<Vec<_>>>()?;
            let failure_policy = opt_str(args, "failure_policy")?;
            if let Some(fp) = failure_policy {
                ensure!(
                    matches!(fp, "abort" | "continue" | "rollback"),
                    "INVALID: failure_policy 仅支持 abort、continue 或 rollback"
                );
            }
            let mut payload = json!({
                "name": name,
                "description": description,
                "items": items,
                "env": env,
            });
            if let Some(fp) = failure_policy {
                payload["failure_policy"] = json!(fp);
            }
            if let Some(edges) = args.get("edges").filter(|v| !v.is_null()) {
                ensure!(edges.is_array(), "INVALID: 参数 edges 必须是对象数组");
                payload["edges"] = edges.clone();
            }
            rpc("create_stack", &payload)
        }
        "quaker_import_stack" => {
            ensure_allowed_keys(args, &["blueprint", "blueprint_path", "name"])?;
            let name = opt_str(args, "name")?;
            let has_obj = args.get("blueprint").is_some_and(|v| !v.is_null());
            let path_opt = opt_str(args, "blueprint_path")?;
            ensure!(
                has_obj != path_opt.is_some(),
                "INVALID: 请在 blueprint 与 blueprint_path 中二选一提供编排蓝图"
            );
            let blueprint = if let Some(path) = path_opt {
                ensure!(
                    Path::new(path).is_absolute(),
                    "INVALID: blueprint_path 必须是绝对路径: {path}"
                );
                const MAX_BLUEPRINT_BYTES: u64 = 2 * 1024 * 1024;
                let file = std::fs::File::open(path)
                    .with_context(|| format!("无法读取蓝图文件 {path}"))?;
                let mut buf = Vec::new();
                std::io::Read::take(file, MAX_BLUEPRINT_BYTES + 1)
                    .read_to_end(&mut buf)
                    .with_context(|| format!("无法读取蓝图文件 {path}"))?;
                ensure!(
                    (buf.len() as u64) <= MAX_BLUEPRINT_BYTES,
                    "INVALID: 蓝图文件超出 2 MiB 大小限制: {path}"
                );
                let raw = String::from_utf8(buf)
                    .context("INVALID: 蓝图文件必须为 UTF-8 编码")?;
                serde_json::from_str::<Value>(&raw).context("INVALID: 蓝图文件 JSON 格式无效")?
            } else {
                match args.get("blueprint").unwrap() {
                    Value::Object(_) => args.get("blueprint").unwrap().clone(),
                    Value::String(raw) => serde_json::from_str::<Value>(raw)
                        .context("INVALID: blueprint JSON 字符串格式无效")?,
                    _ => bail!("INVALID: blueprint 必须是 JSON 对象"),
                }
            };
            rpc(
                "import_stack",
                &json!({ "blueprint": blueprint, "name": name }),
            )
        }
        "quaker_import_project" => {
            ensure_allowed_keys(args, &["path", "scan_group"])?;
            let path = req_abs_path(args, "path")?;
            let scan_group = opt_bool(args, "scan_group")?.unwrap_or(false);
            let method = if scan_group { "scan_group" } else { "import" };
            rpc(method, &json!({ "path": path }))
        }
        "quaker_configure" => {
            ensure_allowed_keys(
                args,
                &["scope", "target_id", "argument_kind", "mode", "args"],
            )?;
            let scope = req_str(args, "scope")?;
            let target_id = req_str(args, "target_id")?;
            let argument_kind = opt_str(args, "argument_kind")?.unwrap_or("app");
            ensure!(
                matches!(argument_kind, "app" | "jvm" | "env"),
                "INVALID: argument_kind 仅支持 app、jvm 或 env"
            );
            let mode = req_str(args, "mode")?;
            let provided_args = opt_string_vec(args, "args")?;
            let args_value = match mode {
                "inherit" => {
                    ensure!(
                        provided_args.is_none(),
                        "INVALID: mode=inherit 时不能同时提供 args"
                    );
                    Value::Null
                }
                "empty" => {
                    ensure!(
                        provided_args.as_ref().is_none_or(Vec::is_empty),
                        "INVALID: mode=empty 时不能提供非空 args"
                    );
                    json!([])
                }
                "set" => {
                    let list = provided_args
                        .context("INVALID: mode=set 时必须提供字符串数组参数 args")?;
                    json!(list)
                }
                _ => bail!("INVALID: mode 仅支持 set、inherit 或 empty"),
            };
            match scope {
                "target" => rpc(
                    "configure",
                    &json!({
                        "config_id": target_id,
                        "argument_kind": argument_kind,
                        "args": args_value
                    }),
                ),
                "project" => rpc(
                    "project_configure",
                    &json!({
                        "project_id": target_id,
                        "argument_kind": argument_kind,
                        "args": args_value
                    }),
                ),
                "type" => rpc(
                    "type_configure",
                    &json!({
                        "kind": target_id,
                        "argument_kind": argument_kind,
                        "args": args_value
                    }),
                ),
                _ => bail!("INVALID: scope 仅支持 target、project 或 type"),
            }
        }
        "quaker_cleanup_logs" => {
            ensure_allowed_keys(
                args,
                &[
                    "run_cleanup",
                    "force_all",
                    "auto_cleanup",
                    "max_age_days",
                    "max_total_mb",
                ],
            )?;
            let force_all = opt_bool(args, "force_all")?.unwrap_or(false);
            let auto_cleanup = opt_bool(args, "auto_cleanup")?;
            let max_age_days = opt_u64(args, "max_age_days")?;
            let max_total_mb = opt_u64(args, "max_total_mb")?;
            let has_policy_patch =
                auto_cleanup.is_some() || max_age_days.is_some() || max_total_mb.is_some();
            let run_cleanup =
                opt_bool(args, "run_cleanup")?.unwrap_or(!has_policy_patch || force_all);

            let mut updated_stats = None;
            if has_policy_patch {
                let current: crate::LogStorageStats =
                    serde_json::from_value(rpc("log_retention_status", &json!({}))?)?;
                let mut policy = current.policy;
                if let Some(auto) = auto_cleanup {
                    policy.auto_cleanup = auto;
                }
                if let Some(days) = max_age_days {
                    policy.max_age_days = u32::try_from(days).unwrap_or(u32::MAX);
                }
                if let Some(mb) = max_total_mb {
                    policy.max_total_mb = mb;
                }
                updated_stats = Some(rpc("set_log_retention", &serde_json::to_value(&policy)?)?);
            }

            if run_cleanup {
                rpc("cleanup_logs", &json!({ "force_all": force_all }))
            } else {
                let stats = match updated_stats {
                    Some(s) => s,
                    None => rpc("log_retention_status", &json!({}))?,
                };
                Ok(json!({
                    "deleted_runs": 0,
                    "freed_bytes": 0,
                    "cleanup_pending": false,
                    "stats": stats
                }))
            }
        }
        "quaker_watch" => {
            ensure_allowed_keys(args, &["config_id", "enabled"])?;
            let config_id = opt_str(args, "config_id")?;
            let enabled = opt_bool(args, "enabled")?;
            match (config_id, enabled) {
                (Some(cid), Some(en)) => {
                    rpc("set_watch", &json!({ "config_id": cid, "enabled": en }))
                }
                (None, Some(_)) => bail!("INVALID: 设置 enabled 开关时必须同时指定 config_id"),
                (Some(cid), None) => rpc("reload_status", &json!({ "config_id": cid })),
                (None, None) => rpc("reload_status", &json!({})),
            }
        }
        "quaker_hotswap" => {
            ensure_allowed_keys(args, &["config_id"])?;
            let config_id = req_str(args, "config_id")?;
            rpc("hotswap", &json!({ "config_id": config_id }))
        }
        _ => bail!("Unknown tool: {name}"),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Phase {
    New,
    Initialized,
    Ready,
}

fn failure(id: &Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}

fn negotiate_protocol(requested: &str) -> &'static str {
    SUPPORTED_PROTOCOLS
        .iter()
        .copied()
        .find(|&supported| supported == requested)
        .unwrap_or(PROTOCOL)
}

fn handle_with<F>(request: Value, phase: &mut Phase, rpc: F) -> Option<Value>
where
    F: FnMut(&str, &Value) -> Result<Value>,
{
    let id = &request["id"];
    let Some(method) = request["method"]
        .as_str()
        .filter(|_| request["jsonrpc"] == "2.0")
    else {
        return Some(failure(&Value::Null, -32600, "Invalid request"));
    };
    if request.get("id").is_none() {
        if method == "notifications/initialized" && *phase == Phase::Initialized {
            *phase = Phase::Ready;
        }
        return None;
    }
    if !(id.is_string() || id.is_i64() || id.is_u64()) {
        return Some(failure(&Value::Null, -32600, "Invalid request ID"));
    }
    let params = &request["params"];
    let result = match method {
        "initialize" if *phase == Phase::New => {
            let Some(requested_proto) = params["protocolVersion"].as_str() else {
                return Some(failure(id, -32602, "Invalid initialize parameters"));
            };
            if !(params["capabilities"].is_object()
                && params["clientInfo"]["name"].is_string()
                && params["clientInfo"]["version"].is_string())
            {
                return Some(failure(id, -32602, "Invalid initialize parameters"));
            }
            *phase = Phase::Initialized;
            let negotiated = negotiate_protocol(requested_proto);
            json!({
                "protocolVersion": negotiated,
                "capabilities": { "tools": {} },
                "serverInfo": {
                    "name": "quaker",
                    "version": env!("CARGO_PKG_VERSION")
                }
            })
        }
        "ping" => json!({}),
        _ if *phase != Phase::Ready => return Some(failure(id, -32600, "Initialization required")),
        "tools/list" => tools(),
        "tools/call" => {
            let Some(tool_name) = params["name"].as_str().filter(|n| is_known_tool(n)) else {
                return Some(failure(id, -32602, "Unknown tool"));
            };
            let empty_args = Map::new();
            let args_map = match params.get("arguments") {
                None | Some(Value::Null) => &empty_args,
                Some(Value::Object(map)) => map,
                Some(_) => return Some(failure(id, -32602, "Invalid tool arguments")),
            };
            match dispatch_tool_with(tool_name, args_map, rpc) {
                Ok(data) => json!({
                    "content": [{ "type": "text", "text": data.to_string() }],
                    "structuredContent": data
                }),
                Err(error) => json!({
                    "isError": true,
                    "content": [{ "type": "text", "text": format!("{error:#}") }]
                }),
            }
        }
        _ => return Some(failure(id, -32601, "Method not found")),
    };
    Some(json!({"jsonrpc":"2.0","id":id,"result":result}))
}

fn handle(request: Value, phase: &mut Phase) -> Option<Value> {
    handle_with(request, phase, lookup)
}

/// Serve until the client closes stdin. Stdout contains protocol messages only.
pub fn run() -> Result<()> {
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut phase = Phase::New;
    let mut line = Vec::new();
    loop {
        line.clear();
        if (&mut input)
            .take((LIMIT + 1) as u64)
            .read_until(b'\n', &mut line)?
            == 0
        {
            return Ok(());
        }
        ensure!(line.len() <= LIMIT, "MCP 消息超出大小限制");
        let reply = match serde_json::from_slice(&line) {
            Ok(request) => handle(request, &mut phase),
            Err(_) => Some(failure(&Value::Null, -32700, "Parse error")),
        };
        if let Some(reply) = reply {
            serde_json::to_writer(&mut output, &reply)?;
            output.write_all(b"\n")?;
            output.flush()?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn tool_catalog_has_strict_schemas_and_clean_read_write_annotations() {
        let defs = tool_definitions();
        assert_eq!(defs.len(), TOOL_COUNT);

        let mut seen = HashSet::new();
        let mut read_only_count = 0usize;
        let mut mutating_count = 0usize;

        for tool in &defs {
            let name = tool["name"].as_str().expect("tool name");
            assert!(name.starts_with("quaker_"), "unexpected prefix: {name}");
            assert!(is_known_tool(name), "is_known_tool missing {name}");
            assert!(seen.insert(name), "duplicate tool {name}");
            assert!(
                !tool["description"].as_str().unwrap_or("").is_empty(),
                "empty description on {name}"
            );

            let ann = tool["annotations"].as_object().expect("annotations");
            let ro = ann["readOnlyHint"].as_bool().expect("readOnlyHint");
            let destructive = ann["destructiveHint"].as_bool().expect("destructiveHint");
            if ro {
                read_only_count += 1;
                assert!(!destructive, "read-only tool {name} marked destructive");
            } else {
                mutating_count += 1;
            }

            let schema = tool["inputSchema"].as_object().expect("inputSchema");
            assert_eq!(schema.get("type").and_then(Value::as_str), Some("object"));
            assert_eq!(
                schema.get("additionalProperties").and_then(Value::as_bool),
                Some(false)
            );
            let props = schema["properties"].as_object().expect("properties");
            for (prop_name, prop_val) in props {
                assert!(
                    prop_val.get("type").and_then(Value::as_str).is_some(),
                    "property {name}.{prop_name} missing explicit JSON Schema type"
                );
            }
            if let Some(reqs) = schema.get("required").and_then(Value::as_array) {
                for req in reqs {
                    let key = req.as_str().expect("required key str");
                    assert!(
                        props.contains_key(key),
                        "required key {key} missing in {name}.properties"
                    );
                }
            }
        }

        assert_eq!(read_only_count, 11);
        assert_eq!(mutating_count, 11);
    }

    #[test]
    fn protocol_handshake_negotiates_versions_and_rejects_unknown_tools() {
        let mut phase = Phase::New;
        let pre_init = handle_with(
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
            &mut phase,
            |_, _| unreachable!(),
        )
        .unwrap();
        assert_eq!(pre_init["error"]["code"], -32600);

        let init = handle_with(
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2024-11-05",
                    "capabilities": {},
                    "clientInfo": { "name": "test-client", "version": "1.0" }
                }
            }),
            &mut phase,
            |_, _| unreachable!(),
        )
        .unwrap();
        assert_eq!(init["result"]["protocolVersion"], "2024-11-05");
        assert_eq!(phase, Phase::Initialized);

        assert!(
            handle_with(
                json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
                &mut phase,
                |_, _| unreachable!(),
            )
            .is_none()
        );
        assert_eq!(phase, Phase::Ready);

        let unknown = handle_with(
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": { "name": "start", "arguments": { "config_id": "c1" } }
            }),
            &mut phase,
            |_, _| unreachable!(),
        )
        .unwrap();
        assert_eq!(unknown["error"]["code"], -32602);
    }

    #[test]
    fn tool_dispatch_maps_queries_mutations_and_validation_errors() {
        let mut phase = Phase::Ready;
        let mut calls: Vec<(String, Value)> = Vec::new();
        let mut mock_rpc = |method: &str, params: &Value| -> Result<Value> {
            calls.push((method.to_owned(), params.clone()));
            Ok(match method {
                "list" => json!([
                    {
                        "id": "cfg-rust",
                        "kind": "cargo",
                        "current_run": { "id": "run-live", "status": "running" }
                    },
                    {
                        "id": "cfg-web",
                        "kind": "node",
                        "current_run": Value::Null
                    }
                ]),
                "runtime_dashboard" => json!({
                    "instances": [
                        { "config_id": "cfg-rust", "run_id": "run-live", "pid": 4242 }
                    ]
                }),
                "stack" => json!({ "id": "stk-1", "name": "dev-stack" }),
                "stack_orchestration_status" => json!({ "phase": "idle" }),
                "log_retention_status" => serde_json::to_value(crate::LogStorageStats {
                    total_bytes: 2048,
                    cleanable_bytes: 1024,
                    finished_runs: 2,
                    active_runs: 1,
                    expired_runs: 1,
                    expired_bytes: 512,
                    policy: crate::LogRetentionPolicy::default(),
                })
                .unwrap(),
                "set_log_retention" => json!({ "policy_saved": params }),
                "cleanup_logs" => json!({ "deleted_runs": 2, "force_all": params["force_all"] }),
                _ => json!({ "method": method, "params": params }),
            })
        };

        // 1. Filtered quaker_list
        let list_res = handle_with(
            json!({
                "jsonrpc": "2.0",
                "id": 10,
                "method": "tools/call",
                "params": {
                    "name": "quaker_list",
                    "arguments": { "only_active": true }
                }
            }),
            &mut phase,
            &mut mock_rpc,
        )
        .unwrap();
        assert_eq!(
            list_res["result"]["structuredContent"].as_array().unwrap().len(),
            1
        );

        // 2. quaker_status joins config + live instance
        let status_res = handle_with(
            json!({
                "jsonrpc": "2.0",
                "id": 11,
                "method": "tools/call",
                "params": {
                    "name": "quaker_status",
                    "arguments": { "config_id": "cfg-rust" }
                }
            }),
            &mut phase,
            &mut mock_rpc,
        )
        .unwrap();
        assert_eq!(
            status_res["result"]["structuredContent"]["instance"]["pid"],
            4242
        );

        // 3. quaker_stop resolves active run_id when omitted
        let stop_res = handle_with(
            json!({
                "jsonrpc": "2.0",
                "id": 12,
                "method": "tools/call",
                "params": {
                    "name": "quaker_stop",
                    "arguments": { "config_id": "cfg-rust" }
                }
            }),
            &mut phase,
            &mut mock_rpc,
        )
        .unwrap();
        assert_eq!(
            stop_res["result"]["structuredContent"]["params"]["run_id"],
            "run-live"
        );

        // 4. quaker_configure validates mode & dispatches layered args
        let cfg_res = handle_with(
            json!({
                "jsonrpc": "2.0",
                "id": 13,
                "method": "tools/call",
                "params": {
                    "name": "quaker_configure",
                    "arguments": {
                        "scope": "project",
                        "target_id": "proj-1",
                        "argument_kind": "env",
                        "mode": "set",
                        "args": ["RUST_LOG=info"]
                    }
                }
            }),
            &mut phase,
            &mut mock_rpc,
        )
        .unwrap();
        assert_eq!(
            cfg_res["result"]["structuredContent"]["method"],
            "project_configure"
        );

        // 5. quaker_cleanup_logs policy-only update (run_cleanup = false)
        let ret_res = handle_with(
            json!({
                "jsonrpc": "2.0",
                "id": 14,
                "method": "tools/call",
                "params": {
                    "name": "quaker_cleanup_logs",
                    "arguments": {
                        "max_age_days": 14,
                        "run_cleanup": false
                    }
                }
            }),
            &mut phase,
            &mut mock_rpc,
        )
        .unwrap();
        assert_eq!(ret_res["result"]["structuredContent"]["deleted_runs"], 0);

        // 6. Relative path rejected with isError: true
        let bad_path = handle_with(
            json!({
                "jsonrpc": "2.0",
                "id": 15,
                "method": "tools/call",
                "params": {
                    "name": "quaker_resolve_path",
                    "arguments": { "path": "relative/src/main.rs" }
                }
            }),
            &mut phase,
            &mut mock_rpc,
        )
        .unwrap();
        assert_eq!(bad_path["result"]["isError"], true);
    }
}
