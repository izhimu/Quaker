use crate::{service::Observation, store::Config};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs,
    io::{self, ErrorKind},
    net::{Ipv4Addr, Ipv6Addr},
    path::{Component, Path, PathBuf},
};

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

impl Snapshot {
    pub(crate) fn new() -> Self {
        Self {
            instances: Vec::new(),
            interfaces: fs::read_to_string("/proc/net/dev")
                .ok()
                .and_then(|text| interface_counters(&text)),
            disks: disk_counters(),
        }
    }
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
            if let Some(group) = observation.control_group {
                instance.sample_control_group(&group, tables);
            }
        }
        Some(instance)
    }

    fn sample_control_group(&mut self, group: &str, tables: &mut SocketTables) {
        let Some(relative) = group.strip_prefix('/') else {
            return;
        };
        if relative.is_empty()
            || !Path::new(relative)
                .components()
                .all(|part| matches!(part, Component::Normal(_)))
        {
            return;
        }
        let path = Path::new("/sys/fs/cgroup").join(relative);
        let Ok(directory) = fs::File::open(&path) else {
            return;
        };
        use std::os::fd::AsRawFd;
        // Hold the original cgroup open while reading, even if systemd removes its path.
        let rooted = PathBuf::from(format!("/proc/self/fd/{}", directory.as_raw_fd()));
        self.cpu_usec = fs::read_to_string(rooted.join("cpu.stat"))
            .ok()
            .and_then(|text| {
                text.lines()
                    .find_map(|line| line.strip_prefix("usage_usec ")?.parse().ok())
            });
        self.memory_bytes = fs::read_to_string(rooted.join("memory.current"))
            .ok()
            .and_then(|text| text.trim().parse().ok());
        self.io = fs::read_to_string(rooted.join("io.stat"))
            .ok()
            .and_then(|text| io_counters(&text));

        let mut pids = BTreeSet::new();
        let complete = group_pids(&rooted, &mut pids).is_ok();
        self.processes = complete.then_some(pids.len());

        // The system manager may leave the I/O controller undelegated to user services.
        if self.io.is_none() && complete {
            self.process_io = pids
                .iter()
                .map(|&pid| read_process_io(pid, group))
                .collect();
        }

        let mut listeners = BTreeSet::new();
        self.listeners_complete = complete;
        for pid in pids {
            if tables.collect(pid, group, &mut listeners).is_err() {
                self.listeners_complete = false;
            }
        }
        self.listeners = listeners.into_iter().collect();
    }
}

fn read_process_io(pid: u32, group: &str) -> Option<ProcessIo> {
    let process = PathBuf::from("/proc").join(pid.to_string());
    let start_ticks = || -> Option<u64> {
        let stat = fs::read_to_string(process.join("stat")).ok()?;
        // The process name may contain spaces and parentheses. Field 22 is
        // the twentieth field after the closing parenthesis.
        stat.rsplit_once(')')?
            .1
            .split_whitespace()
            .nth(19)?
            .parse()
            .ok()
    };
    let start = start_ticks()?;
    let text = fs::read_to_string(process.join("io")).ok()?;
    if start_ticks()? != start || !process_in_group(&process, group).ok()? {
        return None;
    }
    let counter = |prefix: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(prefix)?.trim().parse().ok())
    };
    Some(ProcessIo {
        pid,
        start_ticks: start,
        counters: IoCounters {
            read: counter("read_bytes:")?,
            write: counter("write_bytes:")?,
        },
    })
}

fn io_counters(text: &str) -> Option<IoCounters> {
    let mut counters = IoCounters { read: 0, write: 0 };
    for line in text.lines() {
        let mut read = None;
        let mut write = None;
        for field in line.split_whitespace().skip(1) {
            if let Some(value) = field.strip_prefix("rbytes=") {
                read = value.parse::<u64>().ok();
            } else if let Some(value) = field.strip_prefix("wbytes=") {
                write = value.parse::<u64>().ok();
            }
        }
        counters.read = counters.read.checked_add(read?)?;
        counters.write = counters.write.checked_add(write?)?;
    }
    Some(counters)
}

fn interface_counters(text: &str) -> Option<BTreeMap<String, NetworkCounters>> {
    text.lines()
        .skip(2)
        .map(|line| {
            let (name, fields) = line.rsplit_once(':')?;
            let mut fields = fields.split_whitespace();
            let rx = fields.next()?.parse().ok()?;
            let tx = fields.nth(7)?.parse().ok()?;
            Some((name.trim().into(), NetworkCounters { rx, tx }))
        })
        .collect()
}

fn disk_counters() -> Option<BTreeMap<String, IoCounters>> {
    let mut disks = BTreeMap::new();
    for entry in fs::read_dir("/sys/block").ok()? {
        let entry = entry.ok()?;
        let path = entry.path();
        // Skip virtual layers and partitions to avoid counting the same I/O twice.
        if !path.join("device").exists() {
            continue;
        }
        let stats = fs::read_to_string(path.join("stat")).ok()?;
        let mut fields = stats.split_whitespace();
        let sectors_to_bytes = |value: &str| value.parse::<u64>().ok()?.checked_mul(512);
        let read = sectors_to_bytes(fields.nth(2)?)?;
        let write = sectors_to_bytes(fields.nth(3)?)?;
        disks.insert(
            entry.file_name().into_string().ok()?,
            IoCounters { read, write },
        );
    }
    Some(disks)
}

fn group_pids(path: &Path, result: &mut BTreeSet<u32>) -> io::Result<()> {
    let mut groups = vec![path.to_owned()];
    let mut incomplete = None;
    while let Some(group) = groups.pop() {
        let scan = (|| {
            result.extend(
                fs::read_to_string(group.join("cgroup.procs"))?
                    .split_whitespace()
                    .filter_map(|pid| pid.parse::<u32>().ok()),
            );
            for entry in group.read_dir()? {
                let entry = entry?;
                if entry.file_type()?.is_dir() {
                    groups.push(entry.path());
                }
            }
            Ok(())
        })();
        if let Err(error) = scan {
            incomplete = Some(error);
        }
    }
    incomplete.map_or(Ok(()), Err)
}

#[derive(Default)]
pub(crate) struct SocketTables(HashMap<PathBuf, HashMap<u64, Listener>>);

impl SocketTables {
    fn collect(
        &mut self,
        pid: u32,
        group: &str,
        listeners: &mut BTreeSet<Listener>,
    ) -> io::Result<()> {
        let process = PathBuf::from("/proc").join(pid.to_string());
        if !process_in_group(&process, group)? {
            return Err(ErrorKind::NotFound.into());
        }
        let mut inodes = HashSet::new();
        for fd in process.join("fd").read_dir()? {
            match fd?.path().read_link() {
                Ok(target) => {
                    if let Some(inode) = socket_inode(&target) {
                        inodes.insert(inode);
                    }
                }
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        if inodes.is_empty() {
            return Ok(());
        }
        let namespace = process.join("ns/net").read_link()?;
        if !self.0.contains_key(&namespace) {
            let table = read_socket_table(&process)?;
            if process.join("ns/net").read_link()? != namespace {
                return Err(ErrorKind::NotFound.into());
            }
            self.0.insert(namespace.clone(), table);
        }
        if !process_in_group(&process, group)? {
            return Err(ErrorKind::NotFound.into());
        }
        for inode in inodes {
            if let Some(listener) = self.0[&namespace].get(&inode) {
                listeners.insert(listener.clone());
            }
        }
        Ok(())
    }
}

fn process_in_group(process: &Path, group: &str) -> io::Result<bool> {
    let cgroup = fs::read_to_string(process.join("cgroup"))?;
    Ok(cgroup.lines().any(|line| {
        line.strip_prefix("0::").is_some_and(|path| {
            path == group
                || path
                    .strip_prefix(group)
                    .is_some_and(|tail| tail.starts_with('/'))
        })
    }))
}

fn socket_inode(path: &Path) -> Option<u64> {
    path.to_str()?
        .strip_prefix("socket:[")?
        .strip_suffix(']')?
        .parse()
        .ok()
}

fn read_socket_table(process: &Path) -> io::Result<HashMap<u64, Listener>> {
    let mut table = HashMap::new();
    for (file, protocol, ipv6) in [
        ("tcp", "TCP", false),
        ("tcp6", "TCP", true),
        ("udp", "UDP", false),
        ("udp6", "UDP", true),
    ] {
        let text = match fs::read_to_string(process.join("net").join(file)) {
            Ok(text) => text,
            Err(e) if ipv6 && e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        table.extend(
            text.lines()
                .skip(1)
                .filter_map(|line| parse_socket(line, protocol, ipv6)),
        );
    }
    Ok(table)
}

fn parse_socket(line: &str, protocol: &'static str, ipv6: bool) -> Option<(u64, Listener)> {
    let mut fields = line.split_whitespace().skip(1);
    let (address, port) = fields.next()?.split_once(':')?;
    let remote = fields.next()?;
    let state = fields.next()?;
    let is_listener = match protocol {
        "TCP" => state == "0A",
        // UDP has no LISTEN state. Include bound, unconnected sockets.
        "UDP" => state == "07" && remote.bytes().all(|b| matches!(b, b'0' | b':')),
        _ => false,
    };
    let port = u16::from_str_radix(port, 16).ok()?;
    if port == 0 || !is_listener {
        return None;
    }
    let inode = fields.nth(5)?.parse().ok()?;
    let address = if ipv6 {
        let mut bytes = [0; 16];
        for (index, chunk) in bytes.chunks_exact_mut(4).enumerate() {
            let word = address.get(index * 8..(index + 1) * 8)?;
            chunk.copy_from_slice(&u32::from_str_radix(word, 16).ok()?.to_ne_bytes());
        }
        Ipv6Addr::from(bytes).to_string()
    } else {
        Ipv4Addr::from(u32::from_str_radix(address, 16).ok()?.to_ne_bytes()).to_string()
    };
    Some((
        inode,
        Listener {
            port,
            protocol: protocol.into(),
            address,
        },
    ))
}
