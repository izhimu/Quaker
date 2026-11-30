//! Headless commands used by the Quaker project discovery skill.

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    env,
    ffi::OsString,
    io::{self, BufRead, BufReader, Read, Write},
    path::PathBuf,
    time::Duration,
};

pub const SKILL: &str = include_str!("../skills/quaker-projects/SKILL.md");
pub const HELP: &str = "  resolve-path <absolute-path>  Find the registered project and its groups\n  group-projects <group-id>     List a group's projects and launch entries\n  check                         Check the local backend connection\n  skill                         Print the Quaker project discovery SKILL.md";

#[derive(Debug, Deserialize, Serialize)]
pub struct Check {
    pub registered_projects: usize,
}

/// Return None for arguments owned by the desktop or daemon entry point.
pub fn dispatch(args: &[OsString]) -> Option<Result<()>> {
    let command = args.first()?.to_str()?;
    match command {
        "resolve-path" | "group-projects" | "check" | "skill" => Some(run(command, &args[1..])),
        _ => None,
    }
}

fn run(command: &str, args: &[OsString]) -> Result<()> {
    let result = match (command, args) {
        ("resolve-path", [path]) => {
            let path = PathBuf::from(path);
            ensure!(path.is_absolute(), "INVALID: 需要绝对路径");
            let path = path.to_str().context("INVALID: 路径必须是有效的 UTF-8")?;
            lookup("resolve_path", &json!({"path": path}))?
        }
        ("group-projects", [group_id]) => {
            let group_id = group_id
                .to_str()
                .filter(|id| !id.trim().is_empty())
                .context("INVALID: 需要有效的项目组 ID")?;
            lookup("group", &json!({"group_id": group_id}))?
        }
        ("check", []) => {
            let projects = lookup("projects", &json!({}))?;
            let projects = projects.as_array().context("项目列表响应格式无效")?;
            serde_json::to_value(Check {
                registered_projects: projects.len(),
            })?
        }
        ("skill", []) => {
            io::stdout().lock().write_all(SKILL.as_bytes())?;
            return Ok(());
        }
        _ => bail!("参数无效，请使用 --help"),
    };
    let mut out = io::stdout().lock();
    serde_json::to_writer(&mut out, &result)?;
    out.write_all(b"\n")?;
    Ok(())
}

pub(crate) fn lookup(method: &str, params: &Value) -> Result<Value> {
    let socket = PathBuf::from(env::var_os("XDG_RUNTIME_DIR").context("缺少 XDG_RUNTIME_DIR")?)
        .join("quaker/control.sock");
    ensure!(socket.is_absolute(), "XDG_RUNTIME_DIR 必须为绝对路径");
    let mut stream = crate::launcher::connect_or_start(&socket)?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;
    serde_json::to_writer(
        &mut stream,
        &json!({"version":1,"method":method,"params":params}),
    )?;
    stream.write_all(b"\n")?;
    let mut line = Vec::new();
    const MAX_RESPONSE_BYTES: u64 = 4 * 1024 * 1024;
    BufReader::new(stream)
        .take(MAX_RESPONSE_BYTES + 1)
        .read_until(b'\n', &mut line)?;
    ensure!(
        line.ends_with(b"\n") && line.len() as u64 <= MAX_RESPONSE_BYTES,
        "项目查询响应过大或不完整"
    );
    let reply: Value = serde_json::from_slice(&line)?;
    ensure!(
        reply["ok"] == true,
        "{}: {}",
        reply["error"]["code"]
            .as_str()
            .unwrap_or("INVALID_RESPONSE"),
        reply["error"]["message"]
            .as_str()
            .unwrap_or("后台响应格式无效")
    );
    reply.get("data").cloned().context("后台成功响应缺少 data")
}
