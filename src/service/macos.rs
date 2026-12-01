use super::{Launch, Observation};
use crate::store::Run;
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    env,
    path::Path,
    process::{Command, Output},
    thread,
    time::{Duration, Instant},
};

fn domain() -> String {
    // SAFETY: geteuid has no preconditions.
    format!("user/{}", unsafe { libc::geteuid() })
}

fn label(id: &str) -> String {
    format!("dev.quaker.run.{id}")
}

fn launchctl(args: &[&str]) -> Result<Output> {
    Command::new("/bin/launchctl")
        .args(args)
        .output()
        .context("调用 launchctl")
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct Agent<'a> {
    label: String,
    program_arguments: Vec<&'a str>,
    working_directory: &'a Path,
    environment_variables: BTreeMap<String, String>,
    standard_out_path: std::path::PathBuf,
    standard_error_path: std::path::PathBuf,
    run_at_load: bool,
    limit_load_to_session_type: &'static str,
}

pub fn launch(run: &Run, plan: &Launch, logs: &Path) -> Result<()> {
    let mut program_arguments = vec![plan.executable.to_str().context("程序路径需要 UTF-8")?];
    program_arguments.extend(plan.args.iter().map(String::as_str));
    let mut environment_variables = BTreeMap::new();
    for name in [
        "PATH",
        "HOME",
        "TMPDIR",
        "LANG",
        "LC_ALL",
        "JAVA_HOME",
        "CARGO_HOME",
        "RUSTUP_HOME",
        "NODE_OPTIONS",
    ] {
        if let Ok(value) = env::var(name) {
            environment_variables.insert(name.to_owned(), value);
        }
    }
    environment_variables.extend(plan.env.clone());
    let agent = Agent {
        label: label(&run.id),
        program_arguments,
        environment_variables,
        working_directory: &plan.cwd,
        standard_out_path: logs.join("stdout"),
        standard_error_path: logs.join("stderr"),
        run_at_load: true,
        limit_load_to_session_type: "Background",
    };
    // launchd consumes the plist synchronously; keep environment values out of history.
    let plist = tempfile::Builder::new()
        .prefix("quaker-")
        .suffix(".plist")
        .tempfile()?;
    plist::to_writer_xml(plist.as_file(), &agent)?;
    let path = plist.path().to_str().context("plist 路径需要 UTF-8")?;
    let output = launchctl(&["bootstrap", &domain(), path])?;
    ensure!(
        output.status.success(),
        "launchctl bootstrap: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

fn service_missing(output: &Output) -> bool {
    output.status.code() == Some(113)
        || String::from_utf8_lossy(&output.stderr).contains("Could not find service")
}

pub fn observe(run: &Run) -> Result<Observation> {
    let target = format!("{}/{}", domain(), label(&run.id));
    let output = launchctl(&["print", &target])?;
    if !output.status.success() {
        // launchctl returns ESRCH (113 on some versions) for a missing service.
        let message = String::from_utf8_lossy(&output.stderr);
        ensure!(service_missing(&output), "launchctl print: {message}");
        return Ok(Observation::native(
            "exited",
            "launchd 服务已结束".into(),
            &run.id,
            None,
        ));
    }
    let text = std::str::from_utf8(&output.stdout)?;
    // Read only top-level fields; nested coalitions can also have a pid or state.
    let field = |name: &str| {
        text.lines()
            .filter_map(|line| line.strip_prefix('\t'))
            .filter_map(|line| line.split_once(" = "))
            .find(|(key, _)| *key == name)
            .map(|(_, val)| val)
    };
    let pid = field("pid").and_then(|p| p.parse().ok());
    let (status, detail) = match field("state") {
        Some("running") if pid.is_some() => ("running", String::new()),
        Some("SIGTERMed") => ("stopping", String::new()),
        Some("not running" | "exited") => {
            let code = field("last exit code");
            let status = if code == Some("0") {
                "exited"
            } else {
                "failed"
            };
            let detail = format!(
                "launchd: {}",
                code.or_else(|| field("last terminating signal"))
                    .unwrap_or("已结束")
            );
            stop(&run.id)?;
            (status, detail)
        }
        Some("spawn scheduled" | "spawning" | "waiting" | "running" | "spawned" | "xpcproxy") => {
            ("starting", String::new())
        }
        state => (
            "unknown",
            format!("launchd 状态：{}", state.unwrap_or("未知")),
        ),
    };
    Ok(Observation::native(status, detail, &run.id, pid))
}

pub fn stop(id: &str) -> Result<()> {
    let target = format!("{}/{}", domain(), label(id));
    let out = launchctl(&["bootout", &target])?;
    if service_missing(&out) {
        return Ok(());
    }
    ensure!(
        out.status.success(),
        "launchctl bootout: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    // bootout returns while launchd may still report SIGTERMed and own the job.
    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        let output = launchctl(&["print", &target])?;
        if service_missing(&output) {
            return Ok(());
        }
        ensure!(
            output.status.success(),
            "launchctl print: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        ensure!(
            Instant::now() < deadline,
            "等待 launchd 移除服务 {target} 超时"
        );
        thread::sleep(Duration::from_millis(100));
    }
}
