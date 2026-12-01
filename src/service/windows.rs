use super::{Launch, Observation};
use crate::store::Run;
use anyhow::{Context, Result};
use command_group::{CommandGroup, GroupChild};
use std::{
    collections::HashMap,
    fs::OpenOptions,
    path::Path,
    process::{Command, Stdio},
    sync::{LazyLock, Mutex},
};

// Each handle owns one kill-on-close Job Object. A daemon crash closes the
// handles in the kernel, so a restarted daemon never signals a recycled PID.
static JOBS: LazyLock<Mutex<HashMap<String, GroupChild>>> = LazyLock::new(Mutex::default);

pub fn launch(run: &Run, plan: &Launch, logs: &Path) -> Result<()> {
    let log = |name| OpenOptions::new().append(true).open(logs.join(name));
    let child = Command::new(&plan.executable)
        .args(&plan.args)
        .envs(&plan.env)
        .current_dir(&plan.cwd)
        .stdin(Stdio::null())
        .stdout(log("stdout")?)
        .stderr(log("stderr")?)
        .group()
        .kill_on_drop(true)
        .creation_flags(0x08000000)
        .spawn()
        .context("启动 Windows 作业")?;
    JOBS.lock().unwrap().insert(run.id.clone(), child);
    Ok(())
}

pub fn observe(run: &Run) -> Result<Observation> {
    let mut jobs = JOBS.lock().unwrap();
    let Some(child) = jobs.get_mut(&run.id) else {
        return Ok(Observation::native(
            "exited",
            "作业已结束".into(),
            &run.id,
            None,
        ));
    };
    if let Some(status) = child.inner().try_wait()? {
        jobs.remove(&run.id);
        let state = if status.success() || run.status == "stopping" {
            "exited"
        } else {
            "failed"
        };
        return Ok(Observation::native(
            state,
            status.to_string(),
            &run.id,
            None,
        ));
    }
    Ok(Observation::native(
        "running",
        String::new(),
        &run.id,
        Some(child.id()),
    ))
}

pub fn stop(id: &str) -> Result<()> {
    let mut jobs = JOBS.lock().unwrap();
    if let Some(job) = jobs.get_mut(id) {
        job.kill()?;
        job.inner().wait()?;
    }
    Ok(())
}
