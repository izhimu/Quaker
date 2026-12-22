use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    fs::File,
    io::{Read, Seek, SeekFrom},
    net::{TcpStream, ToSocketAddrs},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::Result;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Backend, StackActionItem, StackActionReport, invalid,
    store::{
        ReadinessProbe, Stack, StackEdge, StackEnvVar, StackItem, StackItemInput,
        validate_failure_policy, validate_probe, validate_stack_edges, validate_stack_env,
    },
};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct OrchestrationNodeState {
    pub config_id: String,
    pub status: String,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct OrchestrationSnapshot {
    pub stack_id: String,
    pub phase: String,
    pub message: String,
    pub total: usize,
    pub completed: usize,
    pub failed: usize,
    pub nodes: Vec<OrchestrationNodeState>,
}

impl OrchestrationSnapshot {
    pub fn idle(stack_id: &str) -> Self {
        Self {
            stack_id: stack_id.to_owned(),
            phase: "idle".to_owned(),
            message: String::new(),
            total: 0,
            completed: 0,
            failed: 0,
            nodes: Vec::new(),
        }
    }
}

#[derive(Default)]
pub struct OrchestrationHub {
    snapshots: Mutex<HashMap<String, OrchestrationSnapshot>>,
    cancels: Mutex<HashMap<String, Arc<AtomicBool>>>,
}

impl OrchestrationHub {
    pub fn begin(&self, stack: &Stack, phase: &str, message: &str) -> Result<Arc<AtomicBool>> {
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let mut cancels = self.cancels.lock().unwrap();
            if cancels.contains_key(&stack.id) {
                return Err(crate::Fault(
                    "BUSY",
                    format!("编排组「{}」正在执行编排操作，请稍后重试", stack.name),
                )
                .into());
            }
            cancels.insert(stack.id.clone(), Arc::clone(&cancel));
        }
        let nodes = stack
            .items
            .iter()
            .map(|item| OrchestrationNodeState {
                config_id: item.config_id.clone(),
                status: if item.enabled {
                    "waiting".to_owned()
                } else {
                    "skipped".to_owned()
                },
                detail: String::new(),
                run_id: None,
            })
            .collect();
        let total = stack.items.iter().filter(|i| i.enabled).count();
        self.snapshots.lock().unwrap().insert(
            stack.id.clone(),
            OrchestrationSnapshot {
                stack_id: stack.id.clone(),
                phase: phase.to_owned(),
                message: message.to_owned(),
                total,
                completed: 0,
                failed: 0,
                nodes,
            },
        );
        Ok(cancel)
    }

    pub fn update_node(
        &self,
        stack_id: &str,
        config_id: &str,
        status: &str,
        detail: impl Into<String>,
        run_id: Option<String>,
    ) {
        let mut map = self.snapshots.lock().unwrap();
        if let Some(snap) = map.get_mut(stack_id) {
            if let Some(node) = snap.nodes.iter_mut().find(|n| n.config_id == config_id) {
                node.status = status.to_owned();
                node.detail = detail.into();
                if run_id.is_some() {
                    node.run_id = run_id;
                }
            }
            snap.completed = snap
                .nodes
                .iter()
                .filter(|n| matches!(n.status.as_str(), "ready" | "stopped"))
                .count();
            snap.failed = snap.nodes.iter().filter(|n| n.status == "failed").count();
        }
    }

    pub fn set_phase(&self, stack_id: &str, phase: &str, message: impl Into<String>) {
        let mut map = self.snapshots.lock().unwrap();
        if let Some(snap) = map.get_mut(stack_id) {
            snap.phase = phase.to_owned();
            snap.message = message.into();
        }
    }

    pub fn finish(&self, stack_id: &str, phase: &str, message: impl Into<String>) {
        self.set_phase(stack_id, phase, message);
        self.cancels.lock().unwrap().remove(stack_id);
    }

    pub fn cancel(&self, stack_id: &str) -> OrchestrationSnapshot {
        if let Some(flag) = self.cancels.lock().unwrap().get(stack_id) {
            flag.store(true, Ordering::SeqCst);
        }
        self.set_phase(stack_id, "cancelled", "用户已取消编排执行");
        self.status(stack_id)
    }

    pub fn status(&self, stack_id: &str) -> OrchestrationSnapshot {
        self.snapshots
            .lock()
            .unwrap()
            .get(stack_id)
            .cloned()
            .unwrap_or_else(|| OrchestrationSnapshot::idle(stack_id))
    }
}

/// Computes 0-based topological layers for all items in a stack.
pub fn compute_layers(stack: &Stack) -> HashMap<String, usize> {
    let valid: HashSet<&str> = stack.items.iter().map(|i| i.config_id.as_str()).collect();
    let mut indeg: HashMap<&str, usize> = valid.iter().map(|&id| (id, 0)).collect();
    let mut out: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut layer: HashMap<String, usize> = valid.iter().map(|&id| (id.to_owned(), 0)).collect();

    for edge in &stack.edges {
        if valid.contains(edge.from_config_id.as_str())
            && valid.contains(edge.to_config_id.as_str())
        {
            out.entry(edge.from_config_id.as_str())
                .or_default()
                .push(edge.to_config_id.as_str());
            *indeg.entry(edge.to_config_id.as_str()).or_default() += 1;
        }
    }

    let mut q: VecDeque<&str> = indeg
        .iter()
        .filter_map(|(&id, &d)| (d == 0).then_some(id))
        .collect();
    while let Some(u) = q.pop_front() {
        let u_layer = *layer.get(u).unwrap_or(&0);
        if let Some(children) = out.get(u) {
            for &v in children {
                let entry = layer.entry(v.to_owned()).or_insert(0);
                *entry = (*entry).max(u_layer + 1);
                if let Some(d) = indeg.get_mut(v) {
                    *d = d.saturating_sub(1);
                    if *d == 0 {
                        q.push_back(v);
                    }
                }
            }
        }
    }
    layer
}

pub const BLUEPRINT_SCHEMA_V2: &str = "quaker.orchestration/v2-blueprint";

pub fn export_stack_blueprint(stack: &Stack) -> Value {
    json!({
        "schema": BLUEPRINT_SCHEMA_V2,
        "id": stack.id,
        "name": stack.name,
        "description": stack.description,
        "failure_policy": stack.failure_policy,
        "env": stack.env,
        "nodes": stack.items.iter().map(|item| {
            json!({
                "config_id": item.config_id,
                "project_name": item.project_name,
                "target_name": item.target_name,
                "kind": item.kind,
                "enabled": item.enabled,
                "position": { "x": item.pos_x, "y": item.pos_y },
                "probe": item.probe,
                "env": item.env,
            })
        }).collect::<Vec<_>>(),
        "edges": stack.edges,
    })
}

#[derive(Clone, Debug)]
pub struct BlueprintLocalTarget {
    pub config_id: String,
    pub project_name: String,
    pub target_name: String,
    pub kind: String,
}

#[derive(Clone, Debug)]
pub struct ResolvedBlueprint {
    pub name: String,
    pub description: String,
    pub failure_policy: String,
    pub env: Vec<StackEnvVar>,
    pub items: Vec<StackItemInput>,
    pub edges: Vec<StackEdge>,
    pub matched_nodes: usize,
    pub unmatched_nodes: Vec<String>,
    pub skipped_edges: usize,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ImportStackResult {
    pub stack: Stack,
    pub matched_nodes: usize,
    pub unmatched_nodes: Vec<String>,
    pub imported_edges: usize,
    pub skipped_edges: usize,
}

#[derive(Deserialize)]
struct BlueprintPosition {
    #[serde(default)]
    x: Option<f64>,
    #[serde(default)]
    y: Option<f64>,
}

fn default_node_enabled() -> bool {
    true
}

#[derive(Deserialize)]
struct BlueprintNodePayload {
    #[serde(default)]
    config_id: String,
    #[serde(default)]
    project_name: String,
    #[serde(default)]
    target_name: String,
    #[serde(default)]
    kind: String,
    #[serde(default = "default_node_enabled")]
    enabled: bool,
    #[serde(default)]
    position: Option<BlueprintPosition>,
    #[serde(default)]
    probe: ReadinessProbe,
    #[serde(default)]
    env: Vec<StackEnvVar>,
}

#[derive(Deserialize)]
struct BlueprintPayload {
    #[serde(default)]
    schema: Option<String>,
    #[serde(default)]
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    failure_policy: Option<String>,
    #[serde(default)]
    env: Vec<StackEnvVar>,
    #[serde(default)]
    nodes: Vec<BlueprintNodePayload>,
    #[serde(default)]
    edges: Vec<StackEdge>,
}

fn resolve_blueprint_node(
    node: &BlueprintNodePayload,
    local_targets: &[BlueprintLocalTarget],
) -> Option<String> {
    let cid = node.config_id.trim();
    if !cid.is_empty()
        && let Some(found) = local_targets.iter().find(|t| t.config_id == cid)
    {
        return Some(found.config_id.clone());
    }
    let proj = node.project_name.trim();
    let target = node.target_name.trim();
    let kind = node.kind.trim();
    if !proj.is_empty() && !target.is_empty() {
        if !kind.is_empty() {
            let mut exact = local_targets.iter().filter(|t| {
                t.project_name == proj && t.target_name == target && t.kind == kind
            });
            if let (Some(first), None) = (exact.next(), exact.next()) {
                return Some(first.config_id.clone());
            }
        }
        let mut by_name = local_targets
            .iter()
            .filter(|t| t.project_name == proj && t.target_name == target);
        if let (Some(first), None) = (by_name.next(), by_name.next()) {
            return Some(first.config_id.clone());
        }
    }
    None
}

pub fn parse_and_resolve_blueprint(
    raw: &Value,
    name_override: Option<&str>,
    local_targets: &[BlueprintLocalTarget],
) -> Result<ResolvedBlueprint> {
    let owned_value;
    let payload_value = match raw {
        Value::String(text) => {
            owned_value = serde_json::from_str::<Value>(text)
                .map_err(|e| invalid(format!("蓝图 JSON 解析失败：{e}")))?;
            &owned_value
        }
        other => other,
    };
    anyhow::ensure!(
        payload_value.is_object(),
        invalid("蓝图 JSON 顶层必须是对象")
    );
    let payload: BlueprintPayload = serde_json::from_value(payload_value.clone())
        .map_err(|e| invalid(format!("蓝图结构无效：{e}")))?;
    if let Some(schema) = payload.schema.as_deref().map(str::trim)
        && !schema.is_empty()
    {
        anyhow::ensure!(
            schema == BLUEPRINT_SCHEMA_V2,
            invalid(format!("不支持的蓝图协议版本：{schema}"))
        );
    }
    let name = name_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| payload.name.trim())
        .to_owned();
    anyhow::ensure!(!name.is_empty(), invalid("编排组名称不能为空"));

    let failure_policy =
        validate_failure_policy(payload.failure_policy.as_deref().unwrap_or("abort"))?.to_owned();
    let env = validate_stack_env(&payload.env)?;

    let mut id_map: HashMap<String, String> = HashMap::new();
    let mut used_ids: HashSet<String> = HashSet::new();
    let mut items = Vec::new();
    let mut unmatched_nodes = Vec::new();

    for node in &payload.nodes {
        match resolve_blueprint_node(node, local_targets) {
            Some(local_id) => {
                if !node.config_id.trim().is_empty() {
                    id_map.insert(node.config_id.trim().to_owned(), local_id.clone());
                }
                if !used_ids.insert(local_id.clone()) {
                    continue;
                }
                let probe = validate_probe(&node.probe)?;
                let node_env = validate_stack_env(&node.env)?;
                items.push(StackItemInput {
                    config_id: local_id,
                    enabled: node.enabled,
                    probe,
                    env: node_env,
                    pos_x: node.position.as_ref().and_then(|p| p.x),
                    pos_y: node.position.as_ref().and_then(|p| p.y),
                });
            }
            None => {
                let label = if !node.project_name.trim().is_empty()
                    || !node.target_name.trim().is_empty()
                {
                    if node.kind.trim().is_empty() {
                        format!("{} / {}", node.project_name.trim(), node.target_name.trim())
                    } else {
                        format!(
                            "{} / {} ({})",
                            node.project_name.trim(),
                            node.target_name.trim(),
                            node.kind.trim()
                        )
                    }
                } else {
                    node.config_id.trim().to_owned()
                };
                unmatched_nodes.push(label);
            }
        }
    }

    anyhow::ensure!(
        payload.nodes.is_empty() || !items.is_empty(),
        invalid("本机尚未登记蓝图中的任何启动入口，请先导入对应项目目录后再导入编排蓝图")
    );

    let valid_set: HashSet<&str> = items.iter().map(|i| i.config_id.as_str()).collect();
    let mut mapped_edges = Vec::new();
    let mut skipped_edges = 0usize;
    for edge in &payload.edges {
        let from_raw = edge.from_config_id.trim();
        let to_raw = edge.to_config_id.trim();
        let from = id_map
            .get(from_raw)
            .map(String::as_str)
            .or_else(|| valid_set.contains(from_raw).then_some(from_raw));
        let to = id_map
            .get(to_raw)
            .map(String::as_str)
            .or_else(|| valid_set.contains(to_raw).then_some(to_raw));
        match (from, to) {
            (Some(f), Some(t)) if f != t => mapped_edges.push(StackEdge {
                from_config_id: f.to_owned(),
                to_config_id: t.to_owned(),
            }),
            _ => skipped_edges += 1,
        }
    }
    let edges = validate_stack_edges(&valid_set, &mapped_edges)?;

    Ok(ResolvedBlueprint {
        name,
        description: payload.description.trim().to_owned(),
        failure_policy,
        env,
        matched_nodes: items.len(),
        items,
        edges,
        unmatched_nodes,
        skipped_edges,
    })
}

fn interruptible_sleep(duration: Duration, cancel: &AtomicBool) -> bool {
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        if cancel.load(Ordering::SeqCst) {
            return false;
        }
        let rem = deadline.saturating_duration_since(Instant::now());
        std::thread::sleep(rem.min(Duration::from_millis(150)));
    }
    !cancel.load(Ordering::SeqCst)
}

fn normalize_tcp_target(target: &str) -> String {
    let t = target.trim();
    if t.starts_with(':') {
        format!("127.0.0.1{t}")
    } else if t.chars().all(|c| c.is_ascii_digit()) && !t.is_empty() {
        format!("127.0.0.1:{t}")
    } else {
        t.to_owned()
    }
}

fn check_tcp_once(target: &str) -> bool {
    let addr_str = normalize_tcp_target(target);
    let Ok(addrs) = addr_str.to_socket_addrs() else {
        return false;
    };
    for addr in addrs {
        if TcpStream::connect_timeout(&addr, Duration::from_millis(600)).is_ok() {
            return true;
        }
    }
    false
}

fn check_http_once(client: &reqwest::blocking::Client, target: &str) -> bool {
    let url = if target.starts_with("http://") || target.starts_with("https://") {
        target.to_owned()
    } else if target.starts_with(':') {
        format!("http://127.0.0.1{target}")
    } else {
        format!("http://{target}")
    };
    match client.get(&url).send() {
        Ok(resp) => resp.status().as_u16() < 400,
        Err(_) => false,
    }
}

fn read_recent_log_text(run_dir: &Path) -> String {
    let mut combined = String::new();
    for stream in ["stdout", "stderr"] {
        if let Ok(mut file) = File::open(run_dir.join(stream))
            && let Ok(meta) = file.metadata()
        {
            let len = meta.len();
            let start = len.saturating_sub(128 * 1024);
            let _ = file.seek(SeekFrom::Start(start));
            let mut buf = Vec::new();
            if file.take(len - start).read_to_end(&mut buf).is_ok() {
                combined.push_str(&String::from_utf8_lossy(&buf));
                combined.push('\n');
            }
        }
    }
    combined
}

impl Backend {
    pub(crate) fn wait_for_probe(
        &self,
        config_id: &str,
        run_id: &str,
        probe: &ReadinessProbe,
        cancel: &AtomicBool,
    ) -> Result<(), String> {
        if probe.delay_secs > 0
            && !interruptible_sleep(Duration::from_secs(probe.delay_secs), cancel)
        {
            return Err("已取消编排".to_owned());
        }

        if probe.kind == "started" {
            return Ok(());
        }

        let timeout = Duration::from_secs(probe.timeout_secs.max(3));
        let deadline = Instant::now() + timeout;

        let http_client = if probe.kind == "http" {
            reqwest::blocking::Client::builder()
                .timeout(Duration::from_secs(2))
                .build()
                .ok()
        } else {
            None
        };
        let log_regex = if probe.kind == "log" && !probe.target.is_empty() {
            Regex::new(&probe.target).ok()
        } else {
            None
        };

        loop {
            if cancel.load(Ordering::SeqCst) {
                return Err("已取消编排".to_owned());
            }

            // Fail fast if process already exited or failed
            if let Ok(cfg) = self.refresh(config_id) {
                let alive = cfg
                    .current_run
                    .as_ref()
                    .is_some_and(|r| r.id == run_id && matches!(r.status.as_str(), "running" | "starting" | "building"));
                if !alive {
                    return Err("进程在就绪探活完成前已退出".to_owned());
                }
            }

            let ready = match probe.kind.as_str() {
                "tcp" => !probe.target.is_empty() && check_tcp_once(&probe.target),
                "http" => {
                    !probe.target.is_empty()
                        && http_client
                            .as_ref()
                            .is_some_and(|client| check_http_once(client, &probe.target))
                }
                "log" => {
                    if probe.target.is_empty() {
                        true
                    } else {
                        let text = read_recent_log_text(&self.runs.join(run_id));
                        match &log_regex {
                            Some(re) => re.is_match(&text),
                            None => text.contains(&probe.target),
                        }
                    }
                }
                "auto_port" => self
                    .runtime_dashboard()
                    .ok()
                    .and_then(|snap| {
                        snap.instances
                            .into_iter()
                            .find(|inst| inst.run_id == run_id)
                    })
                    .is_some_and(|inst| !inst.listeners.is_empty()),
                _ => true,
            };

            if ready {
                return Ok(());
            }

            if Instant::now() >= deadline {
                return Err(format!(
                    "就绪探针超时（{} {}，超过 {}s）",
                    probe.kind, probe.target, probe.timeout_secs
                ));
            }

            if !interruptible_sleep(Duration::from_millis(300), cancel) {
                return Err("已取消编排".to_owned());
            }
        }
    }

    pub(crate) fn run_dag_start(
        &self,
        stack_id: &str,
        restart_running: bool,
    ) -> Result<StackActionReport> {
        let stack = self.db.stack(stack_id)?;
        let cancel = self
            .orchestration
            .begin(&stack, "running", "正在按 DAG 蓝图编排启动服务…")?;

        let item_map: HashMap<String, &StackItem> = stack
            .items
            .iter()
            .map(|i| (i.config_id.clone(), i))
            .collect();
        let enabled_ids: HashSet<String> = stack
            .items
            .iter()
            .filter(|i| i.enabled)
            .map(|i| i.config_id.clone())
            .collect();

        // Build enabled upstream/downstream adjacency
        let mut upstreams: HashMap<String, Vec<String>> = HashMap::new();
        let mut downstreams: HashMap<String, Vec<String>> = HashMap::new();
        for id in &enabled_ids {
            upstreams.insert(id.clone(), Vec::new());
            downstreams.insert(id.clone(), Vec::new());
        }
        for edge in &stack.edges {
            if enabled_ids.contains(&edge.from_config_id)
                && enabled_ids.contains(&edge.to_config_id)
            {
                upstreams
                    .entry(edge.to_config_id.clone())
                    .or_default()
                    .push(edge.from_config_id.clone());
                downstreams
                    .entry(edge.from_config_id.clone())
                    .or_default()
                    .push(edge.to_config_id.clone());
            }
        }

        #[derive(Clone, Copy, PartialEq, Eq)]
        enum NodeSlot {
            Waiting,
            InFlight,
            Ready,
            Failed,
            Blocked,
        }

        let mut states: HashMap<String, NodeSlot> = enabled_ids
            .iter()
            .map(|id| (id.clone(), NodeSlot::Waiting))
            .collect();
        let mut outcomes: HashMap<String, StackActionItem> = HashMap::new();
        for item in &stack.items {
            if !item.enabled {
                outcomes.insert(
                    item.config_id.clone(),
                    StackActionItem {
                        config_id: item.config_id.clone(),
                        action: "skipped".to_owned(),
                        run: None,
                        error: None,
                    },
                );
            }
        }

        let mut started_in_this_run: Vec<(String, String)> = Vec::new();
        let mut aborted = false;
        let mut should_rollback = false;

        let (tx, rx) = std::sync::mpsc::channel::<(String, StackActionItem, bool)>();

        std::thread::scope(|scope| {
            let mut in_flight = 0usize;

            loop {
                // Schedule all Waiting nodes whose enabled upstreams are all Ready
                if !aborted && !cancel.load(Ordering::SeqCst) {
                    let ready_to_launch: Vec<String> = stack
                        .items
                        .iter()
                        .filter(|i| i.enabled)
                        .map(|i| i.config_id.clone())
                        .filter(|cid| {
                            states.get(cid) == Some(&NodeSlot::Waiting)
                                && upstreams
                                    .get(cid)
                                    .map(|ups| {
                                        ups.iter().all(|u| states.get(u) == Some(&NodeSlot::Ready))
                                    })
                                    .unwrap_or(true)
                        })
                        .collect();

                    for cid in ready_to_launch {
                        states.insert(cid.clone(), NodeSlot::InFlight);
                        in_flight += 1;
                        let probe = item_map
                            .get(&cid)
                            .map(|i| i.probe.clone())
                            .unwrap_or_default();
                        let tx = tx.clone();
                        let cancel_ref = Arc::clone(&cancel);
                        let stack_id_owned = stack.id.clone();

                        self.orchestration.update_node(
                            &stack_id_owned,
                            &cid,
                            "starting",
                            "正在启动进程…",
                            None,
                        );

                        scope.spawn(move || {
                            let mut outcome =
                                self.start_stack_member(&cid, &stack_id_owned, restart_running);
                            let newly_started = outcome.action == "started";

                            if matches!(outcome.action.as_str(), "started" | "already_running")
                                && let Some(run) = &outcome.run
                            {
                                if probe.kind != "started" {
                                    self.orchestration.update_node(
                                        &stack_id_owned,
                                        &cid,
                                        "probing",
                                        format!("探活中 ({} {})", probe.kind, probe.target),
                                        Some(run.id.clone()),
                                    );
                                }
                                if let Err(probe_err) =
                                    self.wait_for_probe(&cid, &run.id, &probe, &cancel_ref)
                                {
                                    outcome.action = "failed".to_owned();
                                    outcome.error = Some(probe_err);
                                }
                            }
                            let _ = tx.send((cid, outcome, newly_started));
                        });
                    }
                }

                if in_flight == 0 {
                    break;
                }

                let Ok((cid, outcome, newly_started)) = rx.recv() else {
                    break;
                };
                in_flight -= 1;

                if outcome.action == "failed" {
                    states.insert(cid.clone(), NodeSlot::Failed);
                    self.orchestration.update_node(
                        &stack.id,
                        &cid,
                        "failed",
                        outcome.error.clone().unwrap_or_default(),
                        outcome.run.as_ref().map(|r| r.id.clone()),
                    );
                    if newly_started && let Some(run) = &outcome.run {
                        started_in_this_run.push((cid.clone(), run.id.clone()));
                    }
                    outcomes.insert(cid.clone(), outcome);

                    // Mark transitive downstreams blocked
                    let mut q = VecDeque::from([cid.clone()]);
                    while let Some(u) = q.pop_front() {
                        if let Some(children) = downstreams.get(&u) {
                            for v in children {
                                if states.get(v) == Some(&NodeSlot::Waiting) {
                                    states.insert(v.clone(), NodeSlot::Blocked);
                                    self.orchestration.update_node(
                                        &stack.id,
                                        v,
                                        "blocked",
                                        "前置依赖失败，已阻塞",
                                        None,
                                    );
                                    outcomes.insert(
                                        v.clone(),
                                        StackActionItem {
                                            config_id: v.clone(),
                                            action: "skipped".to_owned(),
                                            run: None,
                                            error: Some("前置依赖节点失败".to_owned()),
                                        },
                                    );
                                    q.push_back(v.clone());
                                }
                            }
                        }
                    }

                    match stack.failure_policy.as_str() {
                        "rollback" => {
                            aborted = true;
                            should_rollback = true;
                            cancel.store(true, Ordering::SeqCst);
                        }
                        "abort" => {
                            aborted = true;
                        }
                        _ => {} // "continue"
                    }
                } else {
                    states.insert(cid.clone(), NodeSlot::Ready);
                    self.orchestration.update_node(
                        &stack.id,
                        &cid,
                        "ready",
                        "已就绪",
                        outcome.run.as_ref().map(|r| r.id.clone()),
                    );
                    if newly_started && let Some(run) = &outcome.run {
                        started_in_this_run.push((cid.clone(), run.id.clone()));
                    }
                    outcomes.insert(cid, outcome);
                }
            }
        });

        // Mark any remaining Waiting nodes as skipped when aborted/cancelled
        for item in &stack.items {
            if item.enabled && !outcomes.contains_key(&item.config_id) {
                let reason = if cancel.load(Ordering::SeqCst) && !should_rollback {
                    "已取消编排"
                } else {
                    "遇错中止未启动"
                };
                self.orchestration
                    .update_node(&stack.id, &item.config_id, "blocked", reason, None);
                outcomes.insert(
                    item.config_id.clone(),
                    StackActionItem {
                        config_id: item.config_id.clone(),
                        action: "skipped".to_owned(),
                        run: None,
                        error: Some(reason.to_owned()),
                    },
                );
            }
        }

        // Rollback newly started services in reverse order if requested
        if should_rollback && !started_in_this_run.is_empty() {
            self.orchestration
                .set_phase(&stack.id, "stopping", "探活失败，正在自动回滚已启动节点…");
            for (cid, run_id) in started_in_this_run.into_iter().rev() {
                self.orchestration
                    .update_node(&stack.id, &cid, "rollback", "回滚停止中…", None);
                let _ = self.stop(&cid, &run_id);
                self.orchestration
                    .update_node(&stack.id, &cid, "stopped", "已回滚停止", None);
            }
            self.orchestration
                .finish(&stack.id, "rolled_back", "已触发失败自动回滚并清理已启动服务");
        } else if cancel.load(Ordering::SeqCst) {
            self.orchestration
                .finish(&stack.id, "cancelled", "编排执行已取消");
        } else {
            let failed = outcomes.values().filter(|o| o.action == "failed").count();
            if failed > 0 {
                self.orchestration.finish(
                    &stack.id,
                    "failed",
                    format!("编排结束，有 {failed} 个节点失败"),
                );
            } else {
                self.orchestration
                    .finish(&stack.id, "done", "蓝图编排全部节点已就绪");
            }
        }

        let results = stack
            .items
            .iter()
            .filter_map(|i| outcomes.remove(&i.config_id))
            .collect();
        Ok(StackActionReport {
            stack_id: stack.id,
            results,
        })
    }

    pub(crate) fn run_dag_stop(&self, stack_id: &str) -> Result<StackActionReport> {
        let stack = self.db.stack(stack_id)?;
        let _cancel = self
            .orchestration
            .begin(&stack, "stopping", "正在按依赖逆序停止服务…")?;
        let layers = compute_layers(&stack);
        let mut by_layer: BTreeMap<usize, Vec<(usize, String)>> = BTreeMap::new();
        for (idx, item) in stack.items.iter().enumerate() {
            let l = *layers.get(&item.config_id).unwrap_or(&0);
            by_layer
                .entry(l)
                .or_default()
                .push((idx, item.config_id.clone()));
        }

        let collected: Mutex<HashMap<usize, StackActionItem>> = Mutex::default();
        // Reverse order: highest layer (leaf nodes) stopped first -> root nodes stopped last
        for (_layer, members) in by_layer.into_iter().rev() {
            std::thread::scope(|scope| {
                for (idx, config_id) in members {
                    let collected = &collected;
                    let stack_id_owned = stack.id.clone();
                    scope.spawn(move || {
                        self.orchestration.update_node(
                            &stack_id_owned,
                            &config_id,
                            "rollback",
                            "正在逆序停止…",
                            None,
                        );
                        let outcome = match self.view(&config_id) {
                            Ok(cfg) => match cfg.current_run {
                                Some(active) => match self.stop(&config_id, &active.id) {
                                    Ok(run) => {
                                        self.orchestration.update_node(
                                            &stack_id_owned,
                                            &config_id,
                                            "stopped",
                                            "已停止",
                                            Some(run.id.clone()),
                                        );
                                        StackActionItem {
                                            config_id,
                                            action: "stopped".to_owned(),
                                            run: Some(run),
                                            error: None,
                                        }
                                    }
                                    Err(error) => {
                                        self.orchestration.update_node(
                                            &stack_id_owned,
                                            &config_id,
                                            "failed",
                                            error.to_string(),
                                            None,
                                        );
                                        StackActionItem {
                                            config_id,
                                            action: "failed".to_owned(),
                                            run: None,
                                            error: Some(error.to_string()),
                                        }
                                    }
                                },
                                None => {
                                    self.orchestration.update_node(
                                        &stack_id_owned,
                                        &config_id,
                                        "stopped",
                                        "未运行",
                                        None,
                                    );
                                    StackActionItem {
                                        config_id,
                                        action: "not_running".to_owned(),
                                        run: None,
                                        error: None,
                                    }
                                }
                            },
                            Err(error) => StackActionItem {
                                config_id,
                                action: "failed".to_owned(),
                                run: None,
                                error: Some(error.to_string()),
                            },
                        };
                        collected.lock().unwrap().insert(idx, outcome);
                    });
                }
            });
        }

        self.orchestration
            .finish(&stack.id, "done", "逆序停止已完成");

        let mut map = collected.into_inner().unwrap();
        let results = (0..stack.items.len())
            .filter_map(|idx| map.remove(&idx))
            .collect();
        Ok(StackActionReport {
            stack_id: stack.id,
            results,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{
        StackEnvVar, StackEdge, effective_stack_member_env, resolve_env_interpolation,
        validate_stack_edges,
    };

    fn make_item(cid: &str, env: Vec<StackEnvVar>) -> StackItem {
        StackItem {
            project_id: format!("p-{cid}"),
            project_name: format!("proj-{cid}"),
            project_path: format!("/tmp/{cid}"),
            kind: "cargo".to_owned(),
            config_id: cid.to_owned(),
            target_name: cid.to_owned(),
            enabled: true,
            probe: ReadinessProbe::default(),
            env,
            pos_x: None,
            pos_y: None,
        }
    }

    #[test]
    fn dag_cycle_detection_rejects_cycles_and_self_loops() {
        let valid: HashSet<&str> = ["a", "b", "c"].into_iter().collect();
        // Valid DAG: a -> b -> c, a -> c
        let ok = validate_stack_edges(
            &valid,
            &[
                StackEdge { from_config_id: "a".into(), to_config_id: "b".into() },
                StackEdge { from_config_id: "b".into(), to_config_id: "c".into() },
                StackEdge { from_config_id: "a".into(), to_config_id: "c".into() },
            ],
        );
        assert!(ok.is_ok());
        assert_eq!(ok.unwrap().len(), 3);

        // Cycle: a -> b -> c -> a
        let cycle = validate_stack_edges(
            &valid,
            &[
                StackEdge { from_config_id: "a".into(), to_config_id: "b".into() },
                StackEdge { from_config_id: "b".into(), to_config_id: "c".into() },
                StackEdge { from_config_id: "c".into(), to_config_id: "a".into() },
            ],
        );
        assert!(cycle.is_err());

        // Self-loop: a -> a
        let self_loop = validate_stack_edges(
            &valid,
            &[StackEdge { from_config_id: "a".into(), to_config_id: "a".into() }],
        );
        assert!(self_loop.is_err());
    }

    #[test]
    fn compute_layers_handles_fan_in_dag() {
        let stack = Stack {
            id: "s1".into(),
            name: "test".into(),
            description: String::new(),
            failure_policy: "abort".into(),
            env: Vec::new(),
            env_fingerprint: String::new(),
            items: vec![
                make_item("gw", vec![]),
                make_item("auth", vec![]),
                make_item("order", vec![]),
                make_item("web", vec![]),
            ],
            edges: vec![
                StackEdge { from_config_id: "gw".into(), to_config_id: "order".into() },
                StackEdge { from_config_id: "auth".into(), to_config_id: "order".into() },
                StackEdge { from_config_id: "order".into(), to_config_id: "web".into() },
            ],
        };
        let layers = compute_layers(&stack);
        assert_eq!(layers.get("gw"), Some(&0));
        assert_eq!(layers.get("auth"), Some(&0));
        assert_eq!(layers.get("order"), Some(&1));
        assert_eq!(layers.get("web"), Some(&2));
    }

    #[test]
    fn env_interpolation_and_member_override_work() {
        let mut raw = BTreeMap::new();
        raw.insert("PORT".into(), "8080".into());
        raw.insert("API_URL".into(), "http://127.0.0.1:${PORT}/api".into());
        raw.insert("UNKNOWN_REF".into(), "${DOES_NOT_EXIST}".into());
        let resolved = resolve_env_interpolation(&raw);
        assert_eq!(
            resolved.get("API_URL").map(String::as_str),
            Some("http://127.0.0.1:8080/api")
        );
        assert_eq!(
            resolved.get("UNKNOWN_REF").map(String::as_str),
            Some("${DOES_NOT_EXIST}")
        );

        let stack = Stack {
            id: "s1".into(),
            name: "test".into(),
            description: String::new(),
            failure_policy: "abort".into(),
            env: vec![
                StackEnvVar { key: "GATEWAY_PORT".into(), value: "8080".into(), enabled: true },
                StackEnvVar { key: "LOG_LEVEL".into(), value: "INFO".into(), enabled: true },
            ],
            env_fingerprint: String::new(),
            items: vec![make_item(
                "order",
                vec![
                    StackEnvVar { key: "LOG_LEVEL".into(), value: "DEBUG".into(), enabled: true },
                    StackEnvVar {
                        key: "GW_ADDR".into(),
                        value: "http://127.0.0.1:${GATEWAY_PORT}".into(),
                        enabled: true,
                    },
                ],
            )],
            edges: Vec::new(),
        };
        let eff = effective_stack_member_env(&stack, "order");
        assert_eq!(eff.get("LOG_LEVEL").map(String::as_str), Some("DEBUG"));
        assert_eq!(
            eff.get("GW_ADDR").map(String::as_str),
            Some("http://127.0.0.1:8080")
        );
    }

    #[test]
    fn blueprint_roundtrip_resolves_cross_machine_nodes_and_remaps_edges() {
        let exported = export_stack_blueprint(&Stack {
            id: "orig-stack".into(),
            name: "核心微服务".into(),
            description: "前后端联调".into(),
            failure_policy: "rollback".into(),
            env: vec![StackEnvVar {
                key: "PROFILE".into(),
                value: "dev".into(),
                enabled: true,
            }],
            env_fingerprint: String::new(),
            items: vec![
                StackItem {
                    project_id: "p1".into(),
                    project_name: "auth-service".into(),
                    project_path: "/tmp/auth".into(),
                    kind: "maven".into(),
                    config_id: "remote-auth-id".into(),
                    target_name: "AuthApp".into(),
                    enabled: true,
                    probe: ReadinessProbe {
                        kind: "tcp".into(),
                        target: ":8081".into(),
                        timeout_secs: 45,
                        delay_secs: 1,
                    },
                    env: vec![],
                    pos_x: Some(120.0),
                    pos_y: Some(80.0),
                },
                StackItem {
                    project_id: "p2".into(),
                    project_name: "web-ui".into(),
                    project_path: "/tmp/web".into(),
                    kind: "node".into(),
                    config_id: "remote-web-id".into(),
                    target_name: "dev".into(),
                    enabled: true,
                    probe: ReadinessProbe::default(),
                    env: vec![],
                    pos_x: Some(460.0),
                    pos_y: Some(80.0),
                },
                StackItem {
                    project_id: "p3".into(),
                    project_name: "missing-svc".into(),
                    project_path: "/tmp/missing".into(),
                    kind: "cargo".into(),
                    config_id: "remote-missing-id".into(),
                    target_name: "worker".into(),
                    enabled: true,
                    probe: ReadinessProbe::default(),
                    env: vec![],
                    pos_x: None,
                    pos_y: None,
                },
            ],
            edges: vec![
                StackEdge {
                    from_config_id: "remote-auth-id".into(),
                    to_config_id: "remote-web-id".into(),
                },
                StackEdge {
                    from_config_id: "remote-auth-id".into(),
                    to_config_id: "remote-missing-id".into(),
                },
            ],
        });

        let local = vec![
            BlueprintLocalTarget {
                config_id: "local-auth-id".into(),
                project_name: "auth-service".into(),
                target_name: "AuthApp".into(),
                kind: "maven".into(),
            },
            BlueprintLocalTarget {
                config_id: "local-web-id".into(),
                project_name: "web-ui".into(),
                target_name: "dev".into(),
                kind: "node".into(),
            },
        ];

        let resolved = parse_and_resolve_blueprint(&exported, Some("导入副本"), &local).unwrap();
        assert_eq!(resolved.name, "导入副本");
        assert_eq!(resolved.failure_policy, "rollback");
        assert_eq!(resolved.matched_nodes, 2);
        assert_eq!(resolved.unmatched_nodes, vec!["missing-svc / worker (cargo)"]);
        assert_eq!(resolved.edges.len(), 1);
        assert_eq!(resolved.edges[0].from_config_id, "local-auth-id");
        assert_eq!(resolved.edges[0].to_config_id, "local-web-id");
        assert_eq!(resolved.skipped_edges, 1);
        assert_eq!(resolved.items[0].probe.target, ":8081");
        assert_eq!(resolved.items[0].pos_x, Some(120.0));

        // Rejects non-empty blueprint when 0 nodes match any local registered project/target.
        let err = parse_and_resolve_blueprint(&exported, Some("空匹配"), &[]).unwrap_err();
        assert!(err.to_string().contains("本机尚未登记蓝图中的任何启动入口"));
    }

    #[test]
    fn orchestration_hub_rejects_concurrent_runs_on_same_stack_until_finished() {
        let hub = OrchestrationHub::default();
        let stack = Stack {
            id: "stack-1".into(),
            name: "Fullstack".into(),
            description: String::new(),
            failure_policy: "abort".into(),
            env: vec![],
            env_fingerprint: String::new(),
            items: vec![make_item("svc-a", vec![])],
            edges: vec![],
        };

        let first_cancel = hub.begin(&stack, "running", "first").unwrap();
        let second = hub.begin(&stack, "stopping", "second");
        assert!(second.is_err());
        let fault = second.unwrap_err().downcast::<crate::Fault>().unwrap();
        assert_eq!(fault.0, "BUSY");

        // Cancelling still targets the active first run.
        hub.cancel(&stack.id);
        assert!(first_cancel.load(Ordering::SeqCst));

        // After finishing, a new orchestration can begin cleanly.
        hub.finish(&stack.id, "done", "completed");
        assert!(hub.begin(&stack, "running", "third").is_ok());
    }
}
