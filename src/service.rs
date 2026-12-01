use crate::store::Config;
use anyhow::{Context, Result};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::{launch, observe, stop};
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::{launch, observe, stop};
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{launch, observe, stop};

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

pub struct Observation {
    pub status: &'static str,
    pub detail: String,
    pub invocation: Option<String>,
    #[cfg(target_os = "linux")]
    pub control_group: Option<String>,
    pub main_pid: Option<u32>,
    pub network: Option<crate::runtime::NetworkCounters>,
}

#[cfg(not(target_os = "linux"))]
impl Observation {
    fn native(status: &'static str, detail: String, id: &str, pid: Option<u32>) -> Self {
        Self {
            status,
            detail,
            invocation: pid.map(|_| id.to_owned()),
            main_pid: pid,
            network: None,
        }
    }
}
