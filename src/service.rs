use crate::store::{Config, Run};
use anyhow::{Context, Result, ensure};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

fn unit(id: &str) -> String {
    format!("quaker-{id}.service")
}

fn diagnostic(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr)
        .trim()
        .chars()
        .take(4096)
        .collect()
}

pub struct Launch {
    pub executable: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: BTreeMap<String, String>,
}

impl Launch {
    pub fn module(cfg: &Config, executable: PathBuf, mut prefix: Vec<String>) -> Result<Self> {
        prefix.extend_from_slice(&cfg.args);
        Ok(Self {
            executable,
            args: prefix,
            cwd: Path::new(&cfg.manifest)
                .parent()
                .context("无模块目录")?
                .into(),
            env: BTreeMap::new(),
        })
    }
}

pub fn launch(run: &Run, plan: &Launch, logs: &Path) -> Result<()> {
    // Transient unit properties are passed over the user bus as literal paths.
    let stdio = |name: &str| logs.join(name).display().to_string();
    let result = Command::new("systemd-run")
        .args([
            "--user",
            "--quiet",
            "--service-type=exec",
            "--expand-environment=no",
            "--property=KillMode=control-group",
            "--property=SendSIGKILL=no",
            "--property=TimeoutStopSec=10s",
            "--property=ExitType=cgroup",
            "--property=MemoryAccounting=yes",
            "--property=IOAccounting=yes",
            "--property=IPAccounting=yes",
            "--unit",
            &unit(&run.id),
        ])
        .arg("--working-directory")
        .arg(&plan.cwd)
        .envs(&plan.env)
        .args(plan.env.keys().map(|k| format!("--setenv={k}")))
        .arg(format!(
            "--property=StandardOutput=append:{}",
            stdio("stdout")
        ))
        .arg(format!(
            "--property=StandardError=append:{}",
            stdio("stderr")
        ))
        .arg("--")
        .arg(&plan.executable)
        .args(&plan.args)
        .output()
        .context("调用 systemd-run")?;
    ensure!(
        result.status.success(),
        "systemd-run ({}): {}",
        result.status,
        diagnostic(&result)
    );
    Ok(())
}

pub struct Observation {
    pub status: &'static str,
    pub detail: String,
    pub invocation: Option<String>,
    pub control_group: Option<String>,
    pub main_pid: Option<u32>,
    pub network: Option<crate::runtime::NetworkCounters>,
}

pub fn observe(run: &Run) -> Result<Observation> {
    let output = Command::new("systemctl")
        .args([
            "--user",
            "show",
            "--property=LoadState,ActiveState,Result,ControlGroup,InvocationID,ExecMainStatus,MainPID,IPIngressBytes,IPEgressBytes",
            &unit(&run.id),
        ])
        .output()
        .context("读取 systemd 用户服务状态")?;
    let text = std::str::from_utf8(&output.stdout)?;
    let fields: HashMap<_, _> = text.lines().filter_map(|l| l.split_once('=')).collect();
    if fields.get("LoadState") == Some(&"not-found") {
        return Ok(Observation {
            status: "exited",
            detail: "服务已退出，退出码未知".into(),
            invocation: None,
            control_group: None,
            main_pid: None,
            network: None,
        });
    }
    ensure!(
        output.status.success(),
        "systemctl: {}",
        diagnostic(&output)
    );
    let invocation = fields
        .get("InvocationID")
        .copied()
        .filter(|s| !s.is_empty());
    if let (Some(expected), Some(actual)) = (run.invocation.as_deref(), invocation)
        && expected != actual
    {
        return Ok(Observation {
            status: "exited",
            detail: "unit 已被其他实例替换".into(),
            invocation: None,
            control_group: None,
            main_pid: None,
            network: None,
        });
    }
    let state = fields.get("ActiveState").copied().unwrap_or("");
    if matches!(state, "inactive" | "failed")
        && let Some(group) = fields.get("ControlGroup").filter(|s| !s.is_empty())
    {
        let events = Path::new("/sys/fs/cgroup")
            .join(group.trim_start_matches('/'))
            .join("cgroup.events");
        match fs::read_to_string(events) {
            Ok(s) if s.lines().any(|l| l == "populated 1") => {
                return Ok(Observation {
                    status: "unknown",
                    detail: "控制组仍有存活进程".into(),
                    invocation: None,
                    control_group: None,
                    main_pid: None,
                    network: None,
                });
            }
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
    }
    let (status, detail) = match state {
        "active" if invocation.is_none() => ("unknown", "缺少 systemd 实例身份".into()),
        "active" => ("running", String::new()),
        "activating" | "reloading" => ("starting", String::new()),
        "deactivating" => ("stopping", String::new()),
        "inactive" => ("exited", "服务已退出".into()),
        "failed" if run.status == "stopping" && fields.get("Result") == Some(&"exit-code") => (
            "exited",
            format!(
                "已停止，主进程退出码 {}",
                fields.get("ExecMainStatus").unwrap_or(&"未知")
            ),
        ),
        "failed" => (
            "failed",
            format!("systemd: {}", fields.get("Result").unwrap_or(&"unknown")),
        ),
        _ => ("unknown", format!("systemd 状态：{state}")),
    };
    Ok(Observation {
        status,
        detail,
        invocation: invocation.map(str::to_owned),
        control_group: fields
            .get("ControlGroup")
            .filter(|path| !path.is_empty())
            .map(|path| (*path).to_owned()),
        main_pid: fields
            .get("MainPID")
            .and_then(|pid| pid.parse().ok())
            .filter(|pid| *pid != 0),
        network: fields
            .get("IPIngressBytes")
            .and_then(|value| value.parse::<u64>().ok())
            .zip(
                fields
                    .get("IPEgressBytes")
                    .and_then(|value| value.parse::<u64>().ok()),
            )
            .filter(|&(rx, tx)| rx != u64::MAX && tx != u64::MAX)
            .map(|(rx, tx)| crate::runtime::NetworkCounters { rx, tx }),
    })
}

pub fn stop(id: &str) -> Result<()> {
    let out = Command::new("systemctl")
        .args(["--user", "stop", &unit(id)])
        .output()?;
    ensure!(out.status.success(), "systemctl stop: {}", diagnostic(&out));
    Ok(())
}
