use super::{Instance, IoCounters, Listener, NetworkCounters, ProcessIo, Snapshot};
use netstat2::{
    AddressFamilyFlags, ProtocolFlags, ProtocolSocketInfo, TcpState, iterate_sockets_info,
};
use std::{
    cell::OnceCell,
    collections::{BTreeSet, HashMap},
};
use sysinfo::{Networks, Pid, ProcessRefreshKind, RefreshKind, System};

impl Snapshot {
    pub(crate) fn new() -> Self {
        let networks = Networks::new_with_refreshed_list();
        Self {
            sampled_at: None,
            instances: Vec::new(),
            interfaces: (!networks.is_empty()).then(|| {
                networks
                    .iter()
                    .map(|(name, data)| {
                        (
                            name.clone(),
                            NetworkCounters {
                                rx: data.total_received(),
                                tx: data.total_transmitted(),
                            },
                        )
                    })
                    .collect()
            }),
            // Mounted volumes can alias a physical device; process I/O is reported separately.
            disks: None,
        }
    }
}

#[derive(Default)]
pub(crate) struct SocketTables {
    system: OnceCell<System>,
    ports: OnceCell<Ports>,
}

#[derive(Default)]
struct Ports {
    by_pid: HashMap<u32, Vec<Listener>>,
    complete: bool,
}

fn listeners() -> Ports {
    let Ok(sockets) = iterate_sockets_info(AddressFamilyFlags::all(), ProtocolFlags::all()) else {
        return Ports::default();
    };
    let mut ports = Ports {
        complete: true,
        ..Ports::default()
    };
    for socket in sockets {
        let Ok(socket) = socket else {
            ports.complete = false;
            continue;
        };
        let protocol = match &socket.protocol_socket_info {
            ProtocolSocketInfo::Tcp(tcp) if tcp.state == TcpState::Listen => "TCP",
            ProtocolSocketInfo::Udp(_) => "UDP",
            _ => continue,
        };
        let listener = Listener {
            protocol: protocol.into(),
            port: socket.local_port(),
            address: socket.local_addr().to_string(),
        };
        for pid in socket.associated_pids {
            ports.by_pid.entry(pid).or_default().push(listener.clone());
        }
    }
    ports
}

impl SocketTables {
    pub(super) fn sample(&self, instance: &mut Instance, pid: u32) {
        let system = self.system.get_or_init(|| {
            System::new_with_specifics(
                RefreshKind::nothing().with_processes(
                    ProcessRefreshKind::nothing()
                        .with_cpu()
                        .with_memory()
                        .with_disk_usage(),
                ),
            )
        });
        let root = Pid::from_u32(pid);
        if system.process(root).is_none() {
            return;
        }
        let mut children = HashMap::<Pid, Vec<Pid>>::new();
        for (pid, proc) in system.processes() {
            if let Some(parent) = proc.parent() {
                children.entry(parent).or_default().push(*pid);
            }
        }
        let ports = self.ports.get_or_init(listeners);
        let mut listening = BTreeSet::new();
        let mut outstanding = vec![root];
        let mut seen = BTreeSet::new();
        let mut memory = 0u64;
        let mut cpu_ms = 0u64;
        let mut io = Vec::new();
        while let Some(pid) = outstanding.pop() {
            if !seen.insert(pid) {
                continue;
            }
            let proc = &system.processes()[&pid];
            cpu_ms = cpu_ms.saturating_add(proc.accumulated_cpu_time());
            memory = memory.saturating_add(proc.memory());
            let disk = proc.disk_usage();
            io.push(ProcessIo {
                pid: pid.as_u32(),
                start_ticks: proc.start_time(),
                counters: IoCounters {
                    read: disk.total_read_bytes,
                    write: disk.total_written_bytes,
                },
            });
            if let Some(sockets) = ports.by_pid.get(&pid.as_u32()) {
                listening.extend(sockets.iter().cloned());
            }
            if let Some(group) = children.get(&pid) {
                outstanding.extend(
                    group.iter().copied().filter(|child| {
                        system.processes()[child].start_time() >= proc.start_time()
                    }),
                );
            }
        }
        instance.cpu_usec = cpu_ms.checked_mul(1000);
        instance.memory_bytes = Some(memory);
        instance.processes = Some(seen.len());
        instance.process_io = Some(io);
        instance.listeners = listening.into_iter().collect();
        instance.listeners_complete = ports.complete;
    }
}
