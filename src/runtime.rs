use crate::{service::Observation, store::Config};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub(crate) use linux::SocketTables;
#[cfg(not(target_os = "linux"))]
mod native;
#[cfg(not(target_os = "linux"))]
pub(crate) use native::SocketTables;

#[derive(Deserialize, Serialize)]
pub struct Snapshot {
    pub instances: Vec<Instance>,
    pub interfaces: Option<BTreeMap<String, NetworkCounters>>,
    pub disks: Option<BTreeMap<String, IoCounters>>,
}

#[derive(Deserialize, Serialize)]
pub struct Instance {
    pub config_id: String,
    pub run_id: String,
    pub name: String,
    pub kind: String,
    pub status: String,
    pub pid: Option<u32>,
    pub processes: Option<usize>,
    pub listeners: Vec<Listener>,
    pub listeners_complete: bool,
    pub cpu_usec: Option<u64>,
    pub memory_bytes: Option<u64>,
    pub io: Option<IoCounters>,
    pub process_io: Option<Vec<ProcessIo>>,
    pub network: Option<NetworkCounters>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Deserialize, Serialize)]
pub struct Listener {
    pub port: u16,
    pub protocol: String,
    pub address: String,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
pub struct IoCounters {
    pub read: u64,
    pub write: u64,
}

#[derive(Deserialize, Serialize)]
pub struct ProcessIo {
    pub pid: u32,
    pub start_ticks: u64,
    pub counters: IoCounters,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
pub struct NetworkCounters {
    pub rx: u64,
    pub tx: u64,
}

impl Instance {
    pub(crate) fn sample(
        config: Config,
        observation: Option<Observation>,
        tables: &mut SocketTables,
    ) -> Option<Self> {
        let run = config.current_run?;
        let mut instance = Self {
            config_id: config.id,
            run_id: run.id,
            name: config.name,
            kind: config.kind,
            status: run.status,
            pid: None,
            processes: None,
            listeners: Vec::new(),
            listeners_complete: false,
            cpu_usec: None,
            memory_bytes: None,
            io: None,
            process_io: None,
            network: None,
        };
        if let Some(observation) = observation.filter(|obs| obs.invocation.is_some()) {
            instance.pid = observation.main_pid;
            instance.network = observation.network;
            #[cfg(not(target_os = "linux"))]
            if let Some(pid) = instance.pid { tables.sample(&mut instance, pid); }
            #[cfg(target_os = "linux")]
            if let Some(group) = observation.control_group {
                instance.sample_control_group(&group, tables);
            }
        }
        Some(instance)
    }
}
