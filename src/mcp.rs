//! Read-only project discovery over MCP stdio.
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    env,
    io::{self, BufRead, BufReader, Read, Write},
    path::PathBuf,
    time::Duration,
};

const PROTOCOL: &str = "2025-11-25";
const LIMIT: usize = 256 * 1024;

fn tools() -> Value {
    let tool = |name: &str, description: &str, key: &str| {
        json!({
            "name":name, "description":description, "annotations":{"readOnlyHint":true},
            "inputSchema":{"type":"object","required":[key],"properties":{(key):{"type":"string"}},"additionalProperties":false}
        })
    };
    json!({"tools":[
        tool("quaker_resolve_path","查找绝对源码路径所属的已登记项目，以及各所属项目组的所有成员和启动入口。","path"),
        tool("quaker_group_projects","按已知项目组 ID 查询成员项目、源码目录和启动入口。","group_id")
    ]})
}

fn lookup(method: &str, params: &Value) -> Result<Value> {
    let socket = PathBuf::from(env::var_os("XDG_RUNTIME_DIR").context("缺少 XDG_RUNTIME_DIR")?)
        .join("quaker/control.sock");
    let mut stream = crate::launcher::connect_or_start(&socket)?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    serde_json::to_writer(
        &mut stream,
        &json!({"version":1,"method":method,"params":params}),
    )?;
    stream.write_all(b"\n")?;
    let mut line = Vec::new();
    BufReader::new(stream)
        .take(4 * 1024 * 1024 + 1)
        .read_until(b'\n', &mut line)?;
    ensure!(
        line.ends_with(b"\n") && line.len() <= 4 * 1024 * 1024,
        "项目查询响应过大或不完整"
    );
    let reply: Value = serde_json::from_slice(&line)?;
    ensure!(
        reply["ok"] == true,
        "{}: {}",
        reply["error"]["code"],
        reply["error"]["message"]
    );
    Ok(reply["data"].clone())
}

#[derive(PartialEq)]
enum Phase {
    New,
    Initialized,
    Ready,
}

fn failure(id: &Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}

fn handle(request: Value, phase: &mut Phase) -> Option<Value> {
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
            if !(params["protocolVersion"].is_string()
                && params["capabilities"].is_object()
                && params["clientInfo"]["name"].is_string()
                && params["clientInfo"]["version"].is_string())
            {
                return Some(failure(id, -32602, "Invalid initialize parameters"));
            }
            *phase = Phase::Initialized;
            json!({"protocolVersion":PROTOCOL,"capabilities":{"tools":{}},"serverInfo":{"name":"quaker","version":env!("CARGO_PKG_VERSION")}})
        }
        "ping" => json!({}),
        _ if *phase != Phase::Ready => return Some(failure(id, -32600, "Initialization required")),
        "tools/list" => tools(),
        "tools/call" => {
            let backend = match params["name"].as_str() {
                Some("quaker_resolve_path") => "resolve_path",
                Some("quaker_group_projects") => "group",
                _ => return Some(failure(id, -32602, "Unknown tool")),
            };
            match lookup(backend, &params["arguments"]) {
                Ok(data) => {
                    json!({"content":[{"type":"text","text":data.to_string()}],"structuredContent":data})
                }
                Err(error) => {
                    json!({"isError":true,"content":[{"type":"text","text":format!("{error:#}")}]})
                }
            }
        }
        _ => return Some(failure(id, -32601, "Method not found")),
    };
    Some(json!({"jsonrpc":"2.0","id":id,"result":result}))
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
