use std::{
    collections::{HashMap, HashSet, VecDeque},
    time::Duration,
};

use gpui::{
    ClipboardItem, Context, Entity, FocusHandle, Hsla, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PathBuilder, Pixels, Point, SharedString, Window, canvas, div, point, prelude::*,
    px, rgb, rgba,
};
use quaker_backend::{
    ReadinessProbe, Stack, StackEdge, StackEnvVar, StackItem, StackItemInput, compute_layers,
};

use super::{QuakerApp, Tab, TabPrev, navigate_modal, stacks::parse_dotenv_lines};
use crate::{
    components::{empty_state, icon_button, primary_button, secondary_button},
    input::TextInput,
    ipc::LogStream,
    theme::{is_active_status, palette, project_color, ui_length, with_opacity},
};

pub(super) const BP_NODE_W: f32 = 240.0;
pub(super) const BP_NODE_H: f32 = 136.0;
pub(super) const BP_ENTRY_W: f32 = 148.0;
pub(super) const BP_ENTRY_H: f32 = 94.0;
pub(super) const BP_ENTRY_X: f32 = 24.0;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum StackViewTab {
    #[default]
    Blueprint,
    Env,
    Logs,
}

#[derive(Clone, Debug)]
pub(super) struct BlueprintDragState {
    pub(super) stack_id: String,
    pub(super) config_id: String,
    pub(super) start_mouse: Point<Pixels>,
    pub(super) orig_x: f32,
    pub(super) orig_y: f32,
    pub(super) moved: bool,
}

#[derive(Clone, Debug)]
pub(super) struct BlueprintPanState {
    pub(super) start_mouse: Point<Pixels>,
    pub(super) orig_x: f32,
    pub(super) orig_y: f32,
}

#[derive(Clone, Debug)]
pub(super) struct BlueprintWireDraft {
    pub(super) stack_id: String,
    pub(super) from_config_id: String,
    pub(super) cursor_world: Point<f32>,
}

pub(super) struct StackNodeConfigModal {
    pub(super) stack_id: String,
    pub(super) config_id: String,
    pub(super) node_title: String,
    pub(super) probe_kind: String,
    pub(super) target_input: Entity<TextInput>,
    pub(super) timeout_input: Entity<TextInput>,
    pub(super) delay_input: Entity<TextInput>,
    pub(super) env_input: Entity<TextInput>,
    pub(super) focus: FocusHandle,
    pub(super) previous_focus: Option<FocusHandle>,
}

pub(super) struct StackExportModal {
    pub(super) stack_name: String,
    pub(super) json_text: String,
    pub(super) focus: FocusHandle,
    pub(super) previous_focus: Option<FocusHandle>,
}

#[derive(Clone, Debug)]
pub(super) struct AggregatedLogLine {
    pub(super) config_id: String,
    pub(super) service_name: String,
    pub(super) stream: &'static str,
    pub(super) text: String,
}

pub(super) fn stack_to_item_inputs(stack: &Stack) -> Vec<StackItemInput> {
    stack
        .items
        .iter()
        .map(|item| StackItemInput {
            config_id: item.config_id.clone(),
            enabled: item.enabled,
            probe: item.probe.clone(),
            env: item.env.clone(),
            pos_x: item.pos_x,
            pos_y: item.pos_y,
        })
        .collect()
}

pub(super) fn would_create_cycle(stack: &Stack, from_id: &str, to_id: &str) -> bool {
    if from_id == to_id {
        return true;
    }
    let mut visited = HashSet::new();
    let mut queue = VecDeque::from([to_id]);
    while let Some(curr) = queue.pop_front() {
        if curr == from_id {
            return true;
        }
        if !visited.insert(curr) {
            continue;
        }
        for edge in &stack.edges {
            if edge.from_config_id == curr {
                queue.push_back(edge.to_config_id.as_str());
            }
        }
    }
    false
}

/// Computes `(entry_y, node_positions)` preserving stored coordinates or auto-laying out by DAG layer.
pub(super) fn compute_node_positions(
    stack: &Stack,
    overrides: &HashMap<String, (f32, f32)>,
) -> (f32, HashMap<String, (f32, f32)>) {
    let layers = compute_layers(stack);
    let mut cols: HashMap<usize, Vec<&StackItem>> = HashMap::new();
    for item in &stack.items {
        let l = *layers.get(&item.config_id).unwrap_or(&0);
        cols.entry(l).or_default().push(item);
    }

    let col_gap = 308.0_f32;
    let row_gap = 176.0_f32;
    let start_x = 228.0_f32;
    let max_rows = cols.values().map(Vec::len).max().unwrap_or(1);
    let center_y = (84.0 + (max_rows as f32 * row_gap) / 2.0).max(210.0);

    let mut positions = HashMap::new();
    for (l, list) in &cols {
        let total_h = (list.len().saturating_sub(1) as f32) * row_gap;
        let top_y = (center_y - total_h / 2.0 - BP_NODE_H / 2.0).max(68.0);
        for (idx, item) in list.iter().enumerate() {
            let default_x = start_x + (*l as f32) * col_gap;
            let default_y = top_y + (idx as f32) * row_gap;
            let pos = overrides
                .get(&item.config_id)
                .copied()
                .unwrap_or_else(|| {
                    (
                        item.pos_x.map(|v| v as f32).unwrap_or(default_x),
                        item.pos_y.map(|v| v as f32).unwrap_or(default_y),
                    )
                });
            positions.insert(item.config_id.clone(), pos);
        }
    }

    let entry_y = (center_y - BP_ENTRY_H / 2.0).max(120.0);
    (entry_y, positions)
}

pub(super) fn probe_summary(probe: &ReadinessProbe) -> String {
    match probe.kind.as_str() {
        "tcp" => {
            let t = probe.target.trim();
            if t.is_empty() {
                "TCP 端口".to_owned()
            } else {
                format!("TCP {}", t.strip_prefix("127.0.0.1").unwrap_or(t))
            }
        }
        "http" => {
            let t = probe.target.trim();
            if t.is_empty() {
                "HTTP 探活".to_owned()
            } else {
                let short = t
                    .strip_prefix("http://127.0.0.1")
                    .or_else(|| t.strip_prefix("http://localhost"))
                    .unwrap_or(t);
                format!("HTTP {short}")
            }
        }
        "log" => {
            let t = probe.target.trim();
            if t.is_empty() {
                "日志匹配".to_owned()
            } else {
                let preview: String = t.chars().take(14).collect();
                format!("日志 \"{preview}\"")
            }
        }
        "auto_port" => "自动监听端口".to_owned(),
        _ => "进程启动即就绪".to_owned(),
    }
}

fn node_status_label(status: &str) -> &'static str {
    match status {
        "waiting" => "等待前置",
        "starting" => "启动中…",
        "probing" => "探活中…",
        "ready" => "已就绪",
        "failed" => "探活失败",
        "blocked" => "前置阻塞",
        "rollback" => "逆序停止中",
        "skipped" => "已跳过",
        "running" => "运行中",
        _ => "未启动",
    }
}

fn node_status_hex(status: &str) -> u32 {
    match status {
        "ready" | "running" => 0x5FAD65,
        "starting" | "probing" => 0x4682F6,
        "failed" => 0xDB5C5C,
        "blocked" | "rollback" => 0xD08935,
        _ => 0x6F737A,
    }
}

fn kind_header_tint(kind: &str) -> Hsla {
    match kind {
        "maven" => with_opacity(0xD08935, 0.22),
        "node" => with_opacity(0x5FAD65, 0.22),
        "cargo" => with_opacity(0xDB5C5C, 0.20),
        _ => with_opacity(0x3574F0, 0.20),
    }
}

fn cubic_bezier_midpoint(
    p0: Point<Pixels>,
    c1: Point<Pixels>,
    c2: Point<Pixels>,
    p3: Point<Pixels>,
) -> Point<Pixels> {
    let t = 0.5_f32;
    let mt = 1.0 - t;
    let x = mt * mt * mt * f32::from(p0.x)
        + 3.0 * mt * mt * t * f32::from(c1.x)
        + 3.0 * mt * t * t * f32::from(c2.x)
        + t * t * t * f32::from(p3.x);
    let y = mt * mt * mt * f32::from(p0.y)
        + 3.0 * mt * mt * t * f32::from(c1.y)
        + 3.0 * mt * t * t * f32::from(c2.y)
        + t * t * t * f32::from(p3.y);
    point(px(x), px(y))
}

impl QuakerApp {
    pub(super) fn node_live_status(&self, stack_id: &str, item: &StackItem) -> String {
        if !item.enabled {
            return "skipped".to_owned();
        }
        if let Some(snap) = self.stacks_ui.orchestration_snapshots.get(stack_id)
            && matches!(
                snap.phase.as_str(),
                "running" | "stopping" | "failed" | "rolled_back"
            )
            && let Some(ns) = snap.nodes.iter().find(|n| n.config_id == item.config_id)
            && ns.status != "idle"
        {
            return ns.status.clone();
        }
        if let Some(cfg) = self.configs.iter().find(|c| c.id == item.config_id)
            && let Some(run) = &cfg.current_run
        {
            if run.status == "running" {
                return "ready".to_owned();
            }
            if is_active_status(&run.status) {
                return "starting".to_owned();
            }
            if run.status == "failed" {
                return "failed".to_owned();
            }
        }
        "idle".to_owned()
    }

    pub(super) fn save_stack_blueprint(
        &mut self,
        stack_id: String,
        items: Option<Vec<StackItemInput>>,
        failure_policy: Option<String>,
        edges: Option<Vec<StackEdge>>,
        notice: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let sid = stack_id.clone();
        let task = cx.background_executor().spawn(async move {
            client.update_stack(sid, None, None, items, None, failure_policy, edges)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(updated) => {
                        this.connected = true;
                        this.stacks_ui.bp_pos_overrides.remove(&updated.id);
                        if let Some(slot) = this
                            .stacks_ui
                            .stacks
                            .iter_mut()
                            .find(|s| s.id == updated.id)
                        {
                            *slot = updated;
                        }
                        if let Some(msg) = notice {
                            this.set_notice(msg, cx);
                        }
                        this.refresh_quiet(cx);
                    }
                    Err(error) => {
                        this.stacks_ui.bp_pos_overrides.remove(&stack_id);
                        this.set_error(error, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn auto_layout_stack(&mut self, stack_id: String, cx: &mut Context<Self>) {
        let Some(stack) = self
            .stacks_ui
            .stacks
            .iter()
            .find(|s| s.id == stack_id)
            .cloned()
        else {
            return;
        };
        let empty = HashMap::new();
        let mut cleared = stack.clone();
        for item in &mut cleared.items {
            item.pos_x = None;
            item.pos_y = None;
        }
        let (_, positions) = compute_node_positions(&cleared, &empty);
        let mut items = stack_to_item_inputs(&stack);
        for item in &mut items {
            if let Some(&(x, y)) = positions.get(&item.config_id) {
                item.pos_x = Some(x as f64);
                item.pos_y = Some(y as f64);
            }
        }
        self.stacks_ui.bp_pan = (16.0, 14.0);
        self.save_stack_blueprint(
            stack_id,
            Some(items),
            None,
            None,
            Some("已按 DAG 拓扑层级自动排列蓝图节点".into()),
            cx,
        );
    }

    pub(super) fn clone_stack_action(&mut self, stack_id: String, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let task = cx
            .background_executor()
            .spawn(async move { client.clone_stack(&stack_id, None) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(cloned) => {
                        this.connected = true;
                        let name = cloned.name.clone();
                        let id = cloned.id.clone();
                        this.stacks_ui.stacks.push(cloned);
                        this.stacks_ui.selected_stack_id = Some(id.clone());
                        this.ensure_stack_env_draft(&id, cx);
                        this.set_notice(format!("已复制编排组「{name}」"), cx);
                        this.refresh_quiet(cx);
                    }
                    Err(error) => this.set_error(error, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn cancel_stack_orchestration(&mut self, stack_id: String, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let sid = stack_id.clone();
        let task = cx
            .background_executor()
            .spawn(async move { client.cancel_stack_orchestration(&sid) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(snap) => {
                        this.stacks_ui
                            .orchestration_snapshots
                            .insert(stack_id, snap);
                        this.set_warning("已请求取消当前编排执行", cx);
                    }
                    Err(error) => this.set_error(error, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn start_orchestration_polling(&mut self, stack_id: String, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(320))
                    .await;
                let still_busy = this
                    .update(cx, |this, _| this.stacks_ui.busy_stacks.contains(&stack_id))
                    .unwrap_or(false);
                let client_clone = client.clone();
                let sid = stack_id.clone();
                let snap_result = cx
                    .background_executor()
                    .spawn(async move { client_clone.stack_orchestration_status(&sid) })
                    .await;
                let should_continue = this
                    .update(cx, |this, cx| {
                        if let Ok(snap) = snap_result {
                            let active = matches!(snap.phase.as_str(), "running" | "stopping");
                            this.stacks_ui
                                .orchestration_snapshots
                                .insert(stack_id.clone(), snap);
                            cx.notify();
                            still_busy || active
                        } else {
                            still_busy
                        }
                    })
                    .unwrap_or(false);
                if !should_continue {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn open_stack_node_modal(
        &mut self,
        stack_id: String,
        config_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(item) = self
            .stacks_ui
            .stacks
            .iter()
            .find(|s| s.id == stack_id)
            .and_then(|s| s.items.iter().find(|i| i.config_id == config_id))
            .cloned()
        else {
            return;
        };
        self.close_overlays();
        let node_title = if item.target_name.is_empty() || item.target_name == item.project_name {
            item.project_name.clone()
        } else {
            format!("{} · {}", item.project_name, item.target_name)
        };
        let env_text = item
            .env
            .iter()
            .filter(|e| e.enabled)
            .map(|e| format!("{}={}", e.key, e.value))
            .collect::<Vec<_>>()
            .join("; ");
        let target_input = cx.new(|cx| {
            TextInput::new(
                cx,
                &item.probe.target,
                "例如 :8080 / http://127.0.0.1:8080/health / 日志正则",
            )
        });
        let timeout_input =
            cx.new(|cx| TextInput::new(cx, &item.probe.timeout_secs.to_string(), "30"));
        let delay_input =
            cx.new(|cx| TextInput::new(cx, &item.probe.delay_secs.to_string(), "0"));
        let env_input = cx.new(|cx| {
            TextInput::new(
                cx,
                &env_text,
                "KEY=VALUE，多个用分号 ; 分隔（支持 ${VAR}）",
            )
        });
        let focus = cx.focus_handle();
        let previous_focus = window.focused(cx);
        window.focus(&focus);
        self.stacks_ui.node_config_modal = Some(StackNodeConfigModal {
            stack_id,
            config_id,
            node_title,
            probe_kind: item.probe.kind.clone(),
            target_input,
            timeout_input,
            delay_input,
            env_input,
            focus,
            previous_focus,
        });
        cx.notify();
    }

    pub(super) fn cancel_stack_node_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(modal) = self.stacks_ui.node_config_modal.take() {
            window.focus(modal.previous_focus.as_ref().unwrap_or(&self.tree_focus));
            cx.notify();
        }
    }

    fn submit_stack_node_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(modal) = self.stacks_ui.node_config_modal.as_ref() else {
            return;
        };
        let stack_id = modal.stack_id.clone();
        let config_id = modal.config_id.clone();
        let probe_kind = modal.probe_kind.clone();
        let target = modal.target_input.read(cx).text().trim().to_owned();
        let timeout_secs = modal
            .timeout_input
            .read(cx)
            .text()
            .trim()
            .parse::<u64>()
            .unwrap_or(30)
            .clamp(3, 600);
        let delay_secs = modal
            .delay_input
            .read(cx)
            .text()
            .trim()
            .parse::<u64>()
            .unwrap_or(0)
            .min(120);
        let env_raw = modal.env_input.read(cx).text().replace(';', "\n");
        let node_env: Vec<StackEnvVar> = parse_dotenv_lines(&env_raw)
            .into_iter()
            .map(|(key, value)| StackEnvVar {
                key,
                value,
                enabled: true,
            })
            .collect();

        let Some(stack) = self
            .stacks_ui
            .stacks
            .iter()
            .find(|s| s.id == stack_id)
            .cloned()
        else {
            self.cancel_stack_node_modal(window, cx);
            return;
        };
        let mut items = stack_to_item_inputs(&stack);
        if let Some(item) = items.iter_mut().find(|i| i.config_id == config_id) {
            item.probe = ReadinessProbe {
                kind: probe_kind,
                target,
                timeout_secs,
                delay_secs,
            };
            item.env = node_env;
        }
        self.cancel_stack_node_modal(window, cx);
        self.save_stack_blueprint(
            stack_id,
            Some(items),
            None,
            None,
            Some("已保存节点就绪探针与专属环境变量".into()),
            cx,
        );
    }

    pub(super) fn open_stack_export_modal(
        &mut self,
        stack_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let stack_name = self
            .stacks_ui
            .stacks
            .iter()
            .find(|s| s.id == stack_id)
            .map(|s| s.name.clone())
            .unwrap_or_else(|| stack_id.clone());
        let task = cx
            .background_executor()
            .spawn(async move { client.export_stack(&stack_id) });
        cx.spawn_in(window, async move |view, cx| {
            let result = task.await;
            let _ = cx.update(|window, cx| {
                let _ = view.update(cx, |this, cx| match result {
                    Ok(val) => {
                        let json_text =
                            serde_json::to_string_pretty(&val).unwrap_or_else(|_| val.to_string());
                        let focus = cx.focus_handle();
                        let previous_focus = window.focused(cx);
                        window.focus(&focus);
                        this.stacks_ui.export_modal = Some(StackExportModal {
                            stack_name,
                            json_text,
                            focus,
                            previous_focus,
                        });
                        cx.notify();
                    }
                    Err(error) => this.set_error(error, cx),
                });
            });
        })
        .detach();
    }

    pub(super) fn cancel_stack_export_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(modal) = self.stacks_ui.export_modal.take() {
            window.focus(modal.previous_focus.as_ref().unwrap_or(&self.tree_focus));
            cx.notify();
        }
    }

    pub(super) fn refresh_stack_aggregated_logs(
        &mut self,
        stack_id: String,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let Some(stack) = self.stacks_ui.stacks.iter().find(|s| s.id == stack_id) else {
            return;
        };
        let targets: Vec<(String, String, String)> = stack
            .items
            .iter()
            .filter_map(|item| {
                let run_id = self
                    .configs
                    .iter()
                    .find(|c| c.id == item.config_id)
                    .and_then(|c| c.current_run.as_ref())
                    .map(|r| r.id.clone())
                    .or_else(|| {
                        self.stacks_ui
                            .orchestration_snapshots
                            .get(&stack_id)
                            .and_then(|s| s.nodes.iter().find(|n| n.config_id == item.config_id))
                            .and_then(|n| n.run_id.clone())
                    })?;
                let svc = if item.target_name.is_empty() || item.target_name == item.project_name {
                    item.project_name.clone()
                } else {
                    format!("{}:{}", item.project_name, item.target_name)
                };
                Some((item.config_id.clone(), svc, run_id))
            })
            .collect();

        let task = cx.background_executor().spawn(async move {
            let mut lines = Vec::new();
            for (config_id, svc, run_id) in targets {
                for (stream, label) in [(LogStream::Stdout, "stdout"), (LogStream::Stderr, "stderr")]
                {
                    if let Ok(out) = client.logs(run_id.clone(), stream) {
                        for line in out
                            .text
                            .lines()
                            .rev()
                            .take(45)
                            .collect::<Vec<_>>()
                            .into_iter()
                            .rev()
                        {
                            if !line.trim().is_empty() {
                                lines.push(AggregatedLogLine {
                                    config_id: config_id.clone(),
                                    service_name: svc.clone(),
                                    stream: label,
                                    text: line.to_owned(),
                                });
                            }
                        }
                    }
                }
            }
            lines
        });
        cx.spawn(async move |this, cx| {
            let lines = task.await;
            let _ = this.update(cx, |this, cx| {
                this.stacks_ui.aggregated_logs = lines;
                cx.notify();
            });
        })
        .detach();
    }

    /// Renders the interactive GPUI Blueprint DAG canvas.
    pub(super) fn render_stack_blueprint_canvas(
        &self,
        stack: &Stack,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let p = palette();
        let stack_id = stack.id.clone();
        let pan = self.stacks_ui.bp_pan;
        let overrides = self
            .stacks_ui
            .bp_pos_overrides
            .get(&stack.id)
            .cloned()
            .unwrap_or_default();
        let (entry_y, positions) = compute_node_positions(stack, &overrides);
        let layers = compute_layers(stack);
        let max_layer = layers.values().copied().max().unwrap_or(0);
        let busy = self.stacks_ui.busy_stacks.contains(&stack.id);

        #[derive(Clone)]
        struct WireDraw {
            p0: Point<Pixels>,
            c1: Point<Pixels>,
            c2: Point<Pixels>,
            p3: Point<Pixels>,
            color: Hsla,
            dashed: bool,
            width: f32,
        }

        let mut wires_to_draw: Vec<WireDraw> = Vec::new();
        let mut edge_midpoints: Vec<(String, String, Point<Pixels>)> = Vec::new();

        // 1. Entry trigger -> root nodes
        let entry_out = point(
            px(BP_ENTRY_X + BP_ENTRY_W + pan.0),
            px(entry_y + BP_ENTRY_H - 18.0 + pan.1),
        );
        let entry_active = self
            .stacks_ui
            .orchestration_snapshots
            .get(&stack.id)
            .is_some_and(|s| s.phase == "running");

        for item in &stack.items {
            let has_in = stack.edges.iter().any(|e| e.to_config_id == item.config_id);
            if !has_in
                && let Some(&(nx, ny)) = positions.get(&item.config_id)
            {
                let target_in = point(px(nx + pan.0), px(ny + BP_NODE_H - 18.0 + pan.1));
                let dx = (f32::from(target_in.x) - f32::from(entry_out.x))
                    .abs()
                    .mul_add(0.45, 0.0)
                    .max(54.0);
                let c1 = point(entry_out.x + px(dx), entry_out.y);
                let c2 = point(target_in.x - px(dx), target_in.y);
                let st = self.node_live_status(&stack.id, item);
                let color: Hsla = if st == "ready" {
                    rgb(0x5FAD65).into()
                } else if entry_active || st == "starting" || st == "probing" {
                    rgb(0x4682F6).into()
                } else {
                    rgb(0x495062).into()
                };
                wires_to_draw.push(WireDraw {
                    p0: entry_out,
                    c1,
                    c2,
                    p3: target_in,
                    color,
                    dashed: true,
                    width: 1.8,
                });
            }
        }

        // 2. Explicit dependency edges
        for edge in &stack.edges {
            let (Some(&(fx, fy)), Some(&(tx, ty))) = (
                positions.get(&edge.from_config_id),
                positions.get(&edge.to_config_id),
            ) else {
                continue;
            };
            let p0 = point(
                px(fx + BP_NODE_W + pan.0),
                px(fy + BP_NODE_H - 18.0 + pan.1),
            );
            let p3 = point(px(tx + pan.0), px(ty + BP_NODE_H - 18.0 + pan.1));
            let dx = (f32::from(p3.x) - f32::from(p0.x))
                .abs()
                .mul_add(0.48, 0.0)
                .max(64.0);
            let c1 = point(p0.x + px(dx), p0.y);
            let c2 = point(p3.x - px(dx), p3.y);

            let from_st = stack
                .items
                .iter()
                .find(|i| i.config_id == edge.from_config_id)
                .map(|i| self.node_live_status(&stack.id, i))
                .unwrap_or_default();
            let to_st = stack
                .items
                .iter()
                .find(|i| i.config_id == edge.to_config_id)
                .map(|i| self.node_live_status(&stack.id, i))
                .unwrap_or_default();

            let (color, dashed, width): (Hsla, bool, f32) = if to_st == "rollback" {
                (rgb(0xD08935).into(), false, 2.8)
            } else if from_st == "failed" {
                (rgb(0xDB5C5C).into(), true, 2.5)
            } else if from_st == "ready"
                && (to_st == "ready" || to_st == "starting" || to_st == "probing")
            {
                (rgb(0x5FAD65).into(), false, 2.6)
            } else if from_st == "ready" {
                (rgb(0x4682F6).into(), false, 2.4)
            } else {
                (rgb(0x5B6273).into(), false, 2.2)
            };

            let mid = cubic_bezier_midpoint(p0, c1, c2, p3);
            edge_midpoints.push((edge.from_config_id.clone(), edge.to_config_id.clone(), mid));
            wires_to_draw.push(WireDraw {
                p0,
                c1,
                c2,
                p3,
                color,
                dashed,
                width,
            });
        }

        // 3. Live wiring draft curve
        let draft_wire = self.stacks_ui.bp_wire_draft.as_ref().and_then(|draft| {
            if draft.stack_id != stack.id {
                return None;
            }
            let &(fx, fy) = positions.get(&draft.from_config_id)?;
            let p0 = point(
                px(fx + BP_NODE_W + pan.0),
                px(fy + BP_NODE_H - 18.0 + pan.1),
            );
            let p3 = point(
                px(draft.cursor_world.x + pan.0),
                px(draft.cursor_world.y + pan.1),
            );
            let dx = (f32::from(p3.x) - f32::from(p0.x))
                .abs()
                .mul_add(0.45, 0.0)
                .max(54.0);
            Some(WireDraw {
                p0,
                c1: point(p0.x + px(dx), p0.y),
                c2: point(p3.x - px(dx), p3.y),
                p3,
                color: rgb(0x4682F6).into(),
                dashed: true,
                width: 2.5,
            })
        });

        let pan_for_paint = pan;
        let wire_canvas = canvas(
            move |bounds, _window, _cx| bounds,
            move |bounds, _, window, _cx| {
                // Engineering dot grid
                let step = 26.0_f32;
                let ox = ((pan_for_paint.0 % step) + step) % step;
                let oy = ((pan_for_paint.1 % step) + step) % step;
                let dot_color: Hsla = rgba(0xFFFFFF18).into();
                let mut y = oy;
                while y < f32::from(bounds.size.height) {
                    let mut x = ox;
                    while x < f32::from(bounds.size.width) {
                        window.paint_quad(gpui::fill(
                            gpui::Bounds::new(
                                bounds.origin + point(px(x), px(y)),
                                gpui::size(px(1.5), px(1.5)),
                            ),
                            dot_color,
                        ));
                        x += step;
                    }
                    y += step;
                }

                // Bezier dependency wires + arrowheads
                let origin = bounds.origin;
                let all_wires = wires_to_draw.into_iter().chain(draft_wire);
                for w in all_wires {
                    let mut pb = PathBuilder::stroke(px(w.width));
                    if w.dashed {
                        pb = pb.dash_array(&[px(6.0), px(5.0)]);
                    }
                    let p0 = origin + w.p0;
                    let c1 = origin + w.c1;
                    let c2 = origin + w.c2;
                    let p3 = origin + w.p3;
                    pb.move_to(p0);
                    pb.cubic_bezier_to(p3, c1, c2);
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, w.color);
                    }
                    let mut arrow = PathBuilder::fill();
                    arrow.move_to(p3);
                    arrow.line_to(point(p3.x - px(8.0), p3.y - px(4.5)));
                    arrow.line_to(point(p3.x - px(8.0), p3.y + px(4.5)));
                    arrow.close();
                    if let Ok(path) = arrow.build() {
                        window.paint_path(path, w.color);
                    }
                }
            },
        )
        .size_full()
        .absolute()
        .inset_0();

        let is_wiring = self.stacks_ui.bp_wire_draft.is_some();
        let wiring_from_id = self
            .stacks_ui
            .bp_wire_draft
            .as_ref()
            .map(|d| d.from_config_id.clone());

        let sid_up = stack_id.clone();
        let mut board = div()
            .id(SharedString::from(format!("bp-canvas-{}", stack.id)))
            .relative()
            .flex_1()
            .min_h(ui_length(440.0))
            .overflow_hidden()
            .bg(rgb(0x16181C))
            .border_1()
            .border_color(rgb(p.border))
            .rounded_md()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _w, cx| {
                    if this.stacks_ui.bp_wire_draft.take().is_some() {
                        cx.notify();
                        return;
                    }
                    this.stacks_ui.bp_pan_drag = Some(BlueprintPanState {
                        start_mouse: event.position,
                        orig_x: this.stacks_ui.bp_pan.0,
                        orig_y: this.stacks_ui.bp_pan.1,
                    });
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _w, cx| {
                if let Some(pan_drag) = &this.stacks_ui.bp_pan_drag {
                    let dx = f32::from(event.position.x - pan_drag.start_mouse.x);
                    let dy = f32::from(event.position.y - pan_drag.start_mouse.y);
                    this.stacks_ui.bp_pan = (pan_drag.orig_x + dx, pan_drag.orig_y + dy);
                    cx.notify();
                    return;
                }
                if let Some(drag) = this.stacks_ui.bp_node_drag.as_mut() {
                    let dx = f32::from(event.position.x - drag.start_mouse.x);
                    let dy = f32::from(event.position.y - drag.start_mouse.y);
                    if dx.abs() > 2.0 || dy.abs() > 2.0 {
                        drag.moved = true;
                    }
                    let nx = (drag.orig_x + dx).max(195.0);
                    let ny = (drag.orig_y + dy).max(58.0);
                    this.stacks_ui
                        .bp_pos_overrides
                        .entry(drag.stack_id.clone())
                        .or_default()
                        .insert(drag.config_id.clone(), (nx, ny));
                    cx.notify();
                    return;
                }
                if let Some(draft) = this.stacks_ui.bp_wire_draft.as_mut() {
                    let origin = this.stacks_ui.bp_canvas_origin;
                    draft.cursor_world = point(
                        f32::from(event.position.x - origin.x) - this.stacks_ui.bp_pan.0,
                        f32::from(event.position.y - origin.y) - this.stacks_ui.bp_pan.1,
                    );
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _event: &MouseUpEvent, _w, cx| {
                    this.stacks_ui.bp_pan_drag = None;
                    if let Some(drag) = this.stacks_ui.bp_node_drag.take()
                        && drag.moved
                        && let Some(stack) = this
                            .stacks_ui
                            .stacks
                            .iter()
                            .find(|s| s.id == drag.stack_id)
                            .cloned()
                    {
                        let mut items = stack_to_item_inputs(&stack);
                        if let Some(pos) = this
                            .stacks_ui
                            .bp_pos_overrides
                            .get(&drag.stack_id)
                            .and_then(|m| m.get(&drag.config_id))
                            .copied()
                            && let Some(item) =
                                items.iter_mut().find(|i| i.config_id == drag.config_id)
                        {
                            item.pos_x = Some(pos.0 as f64);
                            item.pos_y = Some(pos.1 as f64);
                        }
                        this.save_stack_blueprint(sid_up.clone(), Some(items), None, None, None, cx);
                    }
                }),
            );

        // Track canvas origin for live wire preview
        let view_entity = cx.entity().downgrade();
        let origin_tracker = canvas(
            move |bounds, _window, cx| {
                if let Some(entity) = view_entity.upgrade() {
                    let _ = entity.update(cx, |this, _| {
                        this.stacks_ui.bp_canvas_origin = bounds.origin;
                    });
                }
            },
            |_, _, _, _| {},
        )
        .size_full()
        .absolute()
        .inset_0();

        board = board.child(origin_tracker).child(wire_canvas);

        // Layer 1: Execution Layer Column Guides
        for l in 0..=max_layer {
            let count = stack
                .items
                .iter()
                .filter(|i| *layers.get(&i.config_id).unwrap_or(&0) == l)
                .count();
            if count == 0 {
                continue;
            }
            let left = 214.0 + (l as f32) * 308.0 + pan.0;
            board = board.child(
                div()
                    .absolute()
                    .left(px(left))
                    .top(px(52.0 + pan.1))
                    .bottom(px(18.0))
                    .w(px(266.0))
                    .rounded_lg()
                    .border_1()
                    .border_color(rgba(0xFFFFFF12))
                    .bg(rgba(0xFFFFFF04))
                    .px_2p5()
                    .py_1p5()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .text_size(ui_length(10.5))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(0x7A7F8A))
                            .child(format!("执行层级 {}", l + 1))
                            .child(
                                div()
                                    .px_1p5()
                                    .py(px(1.0))
                                    .rounded(px(4.0))
                                    .bg(rgba(0xFFFFFF0B))
                                    .text_size(ui_length(10.0))
                                    .text_color(rgb(p.muted))
                                    .child(format!("{count} 节点并发")),
                            ),
                    ),
            );
        }

        // Layer 2: Clickable Midpoint Delete Badges on Explicit Edges
        if !busy {
            for (idx, (from_id, to_id, mid)) in edge_midpoints.into_iter().enumerate() {
                let sid_del = stack.id.clone();
                board = board.child(
                    div()
                        .id(("edge-del", idx))
                        .absolute()
                        .left(mid.x - px(9.0))
                        .top(mid.y - px(9.0))
                        .w(px(18.0))
                        .h(px(18.0))
                        .rounded_full()
                        .bg(rgb(0x272024))
                        .border_1()
                        .border_color(rgba(0xDB5C5C99))
                        .hover(|s| s.bg(rgb(0xDB5C5C)).border_color(rgb(0xFFFFFF)))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .text_size(ui_length(10.5))
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_color(rgb(0xF6A2A2))
                        .child("×")
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _e, _w, cx| {
                                cx.stop_propagation();
                                if let Some(st) =
                                    this.stacks_ui.stacks.iter().find(|s| s.id == sid_del)
                                {
                                    let next_edges: Vec<StackEdge> = st
                                        .edges
                                        .iter()
                                        .filter(|e| {
                                            !(e.from_config_id == from_id
                                                && e.to_config_id == to_id)
                                        })
                                        .cloned()
                                        .collect();
                                    this.save_stack_blueprint(
                                        sid_del.clone(),
                                        None,
                                        None,
                                        Some(next_edges),
                                        Some("已断开节点依赖连线".into()),
                                        cx,
                                    );
                                }
                            }),
                        ),
                );
            }
        }

        // Layer 3: Entry Trigger Node ("▶ 编排入口")
        board = board.child(
            div()
                .absolute()
                .left(px(BP_ENTRY_X + pan.0))
                .top(px(entry_y + pan.1))
                .w(px(BP_ENTRY_W))
                .rounded_lg()
                .bg(rgb(0x1F2738))
                .border_1()
                .border_color(if entry_active {
                    rgba(0x4682F6FF)
                } else {
                    rgba(0x3574F088)
                })
                .shadow_md()
                .child(
                    div()
                        .px_2p5()
                        .py_1p5()
                        .rounded_t_lg()
                        .bg(rgba(0x3574F038))
                        .border_b_1()
                        .border_color(rgba(0xFFFFFF12))
                        .text_size(ui_length(12.0))
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_color(rgb(0xFFFFFF))
                        .child("▶ 编排入口"),
                )
                .child(
                    div()
                        .px_2p5()
                        .py_2()
                        .flex()
                        .flex_col()
                        .gap_1p5()
                        .child(
                            div()
                                .text_size(ui_length(10.5))
                                .text_color(rgb(p.muted))
                                .child("一键启动触发源"),
                        )
                        .child(
                            div()
                                .pt_1()
                                .border_t_1()
                                .border_color(rgba(0xFFFFFF0E))
                                .flex()
                                .items_center()
                                .justify_end()
                                .gap_1p5()
                                .text_size(ui_length(10.5))
                                .text_color(rgb(0x9BB8F8))
                                .child("触发")
                                .child(
                                    div()
                                        .w(px(11.0))
                                        .h(px(11.0))
                                        .rounded_full()
                                        .bg(rgb(0x3574F0))
                                        .border_2()
                                        .border_color(rgb(0xA4C2FF)),
                                ),
                        ),
                ),
        );

        // Layer 4: Service Nodes
        for (idx, item) in stack.items.iter().enumerate() {
            let &(nx, ny) = positions.get(&item.config_id).unwrap_or(&(228.0, 96.0));
            let live_st = self.node_live_status(&stack.id, item);
            let st_hex = node_status_hex(&live_st);
            let in_cnt = stack
                .edges
                .iter()
                .filter(|e| e.to_config_id == item.config_id)
                .count();
            let out_cnt = stack
                .edges
                .iter()
                .filter(|e| e.from_config_id == item.config_id)
                .count();
            let env_cnt = item.env.iter().filter(|e| e.enabled).count();
            let is_valid_drop = wiring_from_id.as_deref().is_some_and(|from_id| {
                from_id != item.config_id && !would_create_cycle(stack, from_id, &item.config_id)
            });

            let border_color: Hsla = if is_valid_drop {
                rgb(0x4682F6).into()
            } else if live_st == "ready" {
                rgb(0x5FAD65).into()
            } else if live_st == "failed" {
                rgb(0xDB5C5C).into()
            } else if live_st == "starting" || live_st == "probing" {
                rgb(0x4682F6).into()
            } else if live_st == "blocked" || live_st == "rollback" {
                rgb(0xD08935).into()
            } else {
                rgb(0x3E424C).into()
            };

            let title = if item.target_name.is_empty() || item.target_name == item.project_name {
                item.project_name.clone()
            } else {
                item.target_name.clone()
            };

            let sid_drag = stack.id.clone();
            let cid_drag = item.config_id.clone();
            let sid_toggle = stack.id.clone();
            let cid_toggle = item.config_id.clone();
            let sid_edit = stack.id.clone();
            let cid_edit = item.config_id.clone();
            let sid_edit2 = stack.id.clone();
            let cid_edit2 = item.config_id.clone();
            let sid_in = stack.id.clone();
            let cid_in = item.config_id.clone();
            let sid_out = stack.id.clone();
            let cid_out = item.config_id.clone();

            let mut node_card = div()
                .id(("bp-node", idx))
                .absolute()
                .left(px(nx + pan.0))
                .top(px(ny + pan.1))
                .w(px(BP_NODE_W))
                .rounded_lg()
                .bg(rgb(0x23262C))
                .border_1()
                .border_color(border_color)
                .shadow_md()
                .when(!item.enabled, |d| d.opacity(0.52));

            if is_wiring {
                let sid_drop = stack.id.clone();
                let cid_drop = item.config_id.clone();
                node_card = node_card.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _e, _w, cx| {
                        cx.stop_propagation();
                        this.complete_blueprint_wire(&sid_drop, &cid_drop, cx);
                    }),
                );
            }

            let header = div()
                .id(("bp-head", idx))
                .px_2p5()
                .py_1p5()
                .rounded_t_lg()
                .bg(kind_header_tint(&item.kind))
                .border_b_1()
                .border_color(rgba(0xFFFFFF10))
                .flex()
                .items_center()
                .justify_between()
                .gap_1p5()
                .cursor_grab()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, e: &MouseDownEvent, _w, cx| {
                        cx.stop_propagation();
                        if this.stacks_ui.bp_wire_draft.is_some() {
                            this.complete_blueprint_wire(&sid_drag, &cid_drag, cx);
                            return;
                        }
                        this.stacks_ui.bp_node_drag = Some(BlueprintDragState {
                            stack_id: sid_drag.clone(),
                            config_id: cid_drag.clone(),
                            start_mouse: e.position,
                            orig_x: nx,
                            orig_y: ny,
                            moved: false,
                        });
                    }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .min_w_0()
                        .flex_1()
                        .child(div().w(px(7.0)).h(px(7.0)).rounded_full().bg(rgb(st_hex)))
                        .child(
                            div()
                                .text_size(ui_length(12.0))
                                .font_weight(gpui::FontWeight::BOLD)
                                .text_color(rgb(p.text))
                                .truncate()
                                .child(title),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(
                            div()
                                .id(("bp-toggle", idx))
                                .px_1p5()
                                .py(px(1.0))
                                .rounded(px(4.0))
                                .bg(rgba(0x00000033))
                                .hover(|s| s.bg(rgba(0xFFFFFF1A)))
                                .cursor_pointer()
                                .text_size(ui_length(10.5))
                                .text_color(if item.enabled {
                                    rgb(0x9CE6A2)
                                } else {
                                    rgb(p.subtle_text)
                                })
                                .child(if item.enabled { "✓" } else { "○" })
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _e, _w, cx| {
                                        cx.stop_propagation();
                                        if this.stacks_ui.busy_stacks.contains(&sid_toggle) {
                                            return;
                                        }
                                        if let Some(st) = this
                                            .stacks_ui
                                            .stacks
                                            .iter()
                                            .find(|s| s.id == sid_toggle)
                                            .cloned()
                                        {
                                            let mut items = stack_to_item_inputs(&st);
                                            if let Some(it) =
                                                items.iter_mut().find(|i| i.config_id == cid_toggle)
                                            {
                                                it.enabled = !it.enabled;
                                            }
                                            this.save_stack_blueprint(
                                                sid_toggle.clone(),
                                                Some(items),
                                                None,
                                                None,
                                                None,
                                                cx,
                                            );
                                        }
                                    }),
                                ),
                        )
                        .child(
                            div()
                                .id(("bp-cfg", idx))
                                .px_1p5()
                                .py(px(1.0))
                                .rounded(px(4.0))
                                .bg(rgba(0x00000033))
                                .hover(|s| s.bg(rgba(0xFFFFFF1A)))
                                .cursor_pointer()
                                .text_size(ui_length(10.5))
                                .text_color(rgb(p.muted))
                                .child("⚙")
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _e, window, cx| {
                                        cx.stop_propagation();
                                        this.open_stack_node_modal(
                                            sid_edit.clone(),
                                            cid_edit.clone(),
                                            window,
                                            cx,
                                        );
                                    }),
                                ),
                        ),
                );

            let body = div()
                .px_2p5()
                .py_2()
                .flex()
                .flex_col()
                .gap_1p5()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_1()
                        .child(
                            div()
                                .text_size(ui_length(10.5))
                                .text_color(rgb(p.muted))
                                .truncate()
                                .child(format!("{} · {}", item.project_name, item.kind)),
                        )
                        .child(
                            div()
                                .px_1p5()
                                .py(px(1.0))
                                .rounded_full()
                                .bg(with_opacity(st_hex, 0.18))
                                .text_size(ui_length(10.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(rgb(st_hex))
                                .child(node_status_label(&live_st)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .flex_wrap()
                        .child(
                            div()
                                .id(("bp-probe", idx))
                                .px_1p5()
                                .py(px(2.0))
                                .rounded(px(4.0))
                                .bg(rgb(0x1B1D22))
                                .border_1()
                                .border_color(rgb(0x353841))
                                .hover(|s| s.border_color(rgb(p.accent)))
                                .cursor_pointer()
                                .text_size(ui_length(10.0))
                                .text_color(rgb(0xC7CBD4))
                                .child(format!("探针: {}", probe_summary(&item.probe)))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _e, window, cx| {
                                        cx.stop_propagation();
                                        this.open_stack_node_modal(
                                            sid_edit2.clone(),
                                            cid_edit2.clone(),
                                            window,
                                            cx,
                                        );
                                    }),
                                ),
                        )
                        .when(env_cnt > 0, |row| {
                            row.child(
                                div()
                                    .px_1p5()
                                    .py(px(2.0))
                                    .rounded(px(4.0))
                                    .bg(rgba(0x9B72F224))
                                    .border_1()
                                    .border_color(rgba(0x9B72F258))
                                    .text_size(ui_length(10.0))
                                    .text_color(rgb(0xC9B2FF))
                                    .child(format!("ENV +{env_cnt}")),
                            )
                        }),
                )
                .child(
                    div()
                        .pt_1p5()
                        .border_t_1()
                        .border_color(rgba(0xFFFFFF0D))
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_size(ui_length(10.0))
                        .text_color(rgb(p.subtle_text))
                        .child(
                            div()
                                .id(("bp-pin-in", idx))
                                .flex()
                                .items_center()
                                .gap_1()
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _e, _w, cx| {
                                        cx.stop_propagation();
                                        if this.stacks_ui.bp_wire_draft.is_some() {
                                            this.complete_blueprint_wire(&sid_in, &cid_in, cx);
                                        }
                                    }),
                                )
                                .child(
                                    div()
                                        .w(px(12.0))
                                        .h(px(12.0))
                                        .rounded_full()
                                        .bg(if in_cnt > 0 || is_valid_drop {
                                            rgb(0x3574F0)
                                        } else {
                                            rgb(0x1B1E24)
                                        })
                                        .border_2()
                                        .border_color(if is_valid_drop {
                                            rgb(0xFFFFFF)
                                        } else if in_cnt > 0 {
                                            rgb(0x9BB8F8)
                                        } else {
                                            rgb(0x6E7585)
                                        }),
                                )
                                .child(if in_cnt > 0 {
                                    format!("前置依赖 ({in_cnt})")
                                } else {
                                    "前置依赖".to_owned()
                                }),
                        )
                        .child(
                            div()
                                .id(("bp-pin-out", idx))
                                .flex()
                                .items_center()
                                .gap_1()
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, e: &MouseDownEvent, _w, cx| {
                                        cx.stop_propagation();
                                        if this.stacks_ui.busy_stacks.contains(&sid_out) {
                                            this.set_warning("编排执行期间暂不可修改连线", cx);
                                            return;
                                        }
                                        let origin = this.stacks_ui.bp_canvas_origin;
                                        this.stacks_ui.bp_wire_draft = Some(BlueprintWireDraft {
                                            stack_id: sid_out.clone(),
                                            from_config_id: cid_out.clone(),
                                            cursor_world: point(
                                                f32::from(e.position.x - origin.x)
                                                    - this.stacks_ui.bp_pan.0,
                                                f32::from(e.position.y - origin.y)
                                                    - this.stacks_ui.bp_pan.1,
                                            ),
                                        });
                                        cx.notify();
                                    }),
                                )
                                .child("就绪输出")
                                .child(
                                    div()
                                        .w(px(12.0))
                                        .h(px(12.0))
                                        .rounded_full()
                                        .bg(if live_st == "ready" {
                                            rgb(0x5FAD65)
                                        } else if out_cnt > 0
                                            || wiring_from_id.as_deref()
                                                == Some(item.config_id.as_str())
                                        {
                                            rgb(0x3574F0)
                                        } else {
                                            rgb(0x1B1E24)
                                        })
                                        .border_2()
                                        .border_color(if live_st == "ready" {
                                            rgb(0xA4E8AA)
                                        } else if out_cnt > 0 {
                                            rgb(0x9BB8F8)
                                        } else {
                                            rgb(0x6E7585)
                                        }),
                                ),
                        ),
                );

            node_card = node_card.child(header).child(body);
            board = board.child(node_card);
        }

        // Layer 5: Floating Canvas Toolbar
        let sid_layout = stack.id.clone();
        let sid_members = stack.id.clone();
        let toolbar = div()
            .absolute()
            .top_2p5()
            .left_2p5()
            .right_2p5()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(rgba(0x232529EA))
                    .border_1()
                    .border_color(rgb(p.border))
                    .child(secondary_button(
                        "bp-auto-layout",
                        None,
                        "一键自动布局".into(),
                        !busy && !stack.items.is_empty(),
                        cx.listener(move |this, _, _w, cx| {
                            this.auto_layout_stack(sid_layout.clone(), cx);
                        }),
                    ))
                    .child(secondary_button(
                        "bp-center",
                        None,
                        "居中视图".into(),
                        true,
                        cx.listener(|this, _, _w, cx| {
                            this.stacks_ui.bp_pan = (16.0, 14.0);
                            cx.notify();
                        }),
                    ))
                    .child(secondary_button(
                        "bp-manage-members",
                        Some("icons/plus.svg"),
                        "管理服务节点".into(),
                        !busy,
                        cx.listener(move |this, _, window, cx| {
                            this.open_stack_editor(Some(sid_members.clone()), window, cx);
                        }),
                    )),
            )
            .child(
                div()
                    .px_2p5()
                    .py_1()
                    .rounded_md()
                    .bg(rgba(0x232529E6))
                    .border_1()
                    .border_color(if is_wiring {
                        rgb(p.accent)
                    } else {
                        rgb(p.border)
                    })
                    .text_size(ui_length(11.0))
                    .text_color(if is_wiring {
                        rgb(0x9CC0FF)
                    } else {
                        rgb(p.muted)
                    })
                    .child(if is_wiring {
                        "连线模式：点击任意下游节点完成依赖连接（点击空白取消）"
                    } else {
                        "拖拽节点标题移动 · 点击右侧 ● 连线到下游节点 · 点击连线 × 删除"
                    }),
            );

        board.child(toolbar)
    }

    fn complete_blueprint_wire(
        &mut self,
        stack_id: &str,
        target_config_id: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(draft) = self.stacks_ui.bp_wire_draft.take() else {
            return;
        };
        if draft.stack_id != stack_id || draft.from_config_id == target_config_id {
            cx.notify();
            return;
        }
        let Some(stack) = self
            .stacks_ui
            .stacks
            .iter()
            .find(|s| s.id == stack_id)
            .cloned()
        else {
            cx.notify();
            return;
        };
        if would_create_cycle(&stack, &draft.from_config_id, target_config_id) {
            self.set_warning("无法连接：会产生循环依赖（DAG 禁止成环）", cx);
            cx.notify();
            return;
        }
        if stack.edges.iter().any(|e| {
            e.from_config_id == draft.from_config_id && e.to_config_id == target_config_id
        }) {
            self.set_notice("这两个节点之间已存在依赖连线", cx);
            cx.notify();
            return;
        }
        let mut next_edges = stack.edges.clone();
        next_edges.push(StackEdge {
            from_config_id: draft.from_config_id,
            to_config_id: target_config_id.to_owned(),
        });
        self.save_stack_blueprint(
            stack_id.to_owned(),
            None,
            None,
            Some(next_edges),
            Some("已建立编排依赖连线".into()),
            cx,
        );
    }

    pub(super) fn render_stack_aggregated_logs(
        &self,
        stack: &Stack,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let p = palette();
        let sid = stack.id.clone();
        let active_filter = self.stacks_ui.log_filter_config_id.clone();

        let mut chips = div().flex().items_center().gap_1p5().flex_wrap().child(
            div()
                .id("log-filter-all")
                .px_2p5()
                .py_1()
                .rounded_full()
                .cursor_pointer()
                .text_size(ui_length(11.0))
                .border_1()
                .border_color(if active_filter.is_none() {
                    rgb(p.accent)
                } else {
                    rgb(p.border)
                })
                .bg(if active_filter.is_none() {
                    rgb(p.selection)
                } else {
                    rgb(p.surface)
                })
                .text_color(if active_filter.is_none() {
                    rgb(0xFFFFFF)
                } else {
                    rgb(p.muted)
                })
                .child("全部服务")
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _w, cx| {
                        this.stacks_ui.log_filter_config_id = None;
                        cx.notify();
                    }),
                ),
        );

        for (idx, item) in stack.items.iter().enumerate() {
            let selected = active_filter.as_deref() == Some(item.config_id.as_str());
            let cid = item.config_id.clone();
            let label = if item.target_name.is_empty() || item.target_name == item.project_name {
                item.project_name.clone()
            } else {
                item.target_name.clone()
            };
            chips = chips.child(
                div()
                    .id(("log-filter-item", idx))
                    .px_2p5()
                    .py_1()
                    .rounded_full()
                    .cursor_pointer()
                    .text_size(ui_length(11.0))
                    .border_1()
                    .border_color(if selected {
                        rgb(p.accent)
                    } else {
                        rgb(p.border)
                    })
                    .bg(if selected {
                        rgb(p.selection)
                    } else {
                        rgb(p.surface)
                    })
                    .text_color(if selected {
                        rgb(0xFFFFFF)
                    } else {
                        rgb(p.muted)
                    })
                    .child(label)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _w, cx| {
                            this.stacks_ui.log_filter_config_id = Some(cid.clone());
                            cx.notify();
                        }),
                    ),
            );
        }

        let filtered: Vec<&AggregatedLogLine> = self
            .stacks_ui
            .aggregated_logs
            .iter()
            .filter(|line| {
                active_filter
                    .as_deref()
                    .is_none_or(|cid| line.config_id == cid)
            })
            .collect();

        let mut console = div()
            .id("stack-agg-log-console")
            .flex_1()
            .min_h(ui_length(360.0))
            .overflow_y_scroll()
            .bg(rgb(p.console_bg))
            .border_1()
            .border_color(rgb(p.border))
            .rounded_md()
            .p_3()
            .flex()
            .flex_col()
            .gap_1();

        if filtered.is_empty() {
            console = console.child(empty_state(
                "icons/terminal.svg",
                "暂无聚合日志",
                "启动编排组后点击右上角「刷新日志」，即可同屏查看所有服务的交错输出。",
            ));
        } else {
            for line in filtered {
                let svc_color = project_color(&line.service_name);
                let text_color = if line.stream == "stderr" {
                    rgb(0xF59B9B)
                } else {
                    rgb(p.text)
                };
                console = console.child(
                    div()
                        .flex()
                        .items_start()
                        .gap_2()
                        .text_size(ui_length(11.5))
                        .child(
                            div()
                                .flex_none()
                                .min_w(ui_length(130.0))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(rgb(svc_color))
                                .child(format!("[{}]", line.service_name)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_color(text_color)
                                .child(line.text.clone()),
                        ),
                );
            }
        }

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_2p5()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(chips)
                    .child(secondary_button(
                        "stack-logs-refresh",
                        Some("icons/refresh.svg"),
                        "刷新日志".into(),
                        true,
                        cx.listener(move |this, _, _w, cx| {
                            this.refresh_stack_aggregated_logs(sid.clone(), cx);
                        }),
                    )),
            )
            .child(console)
    }

    pub(super) fn render_stack_node_modal(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(modal) = self.stacks_ui.node_config_modal.as_ref() else {
            return div().into_any_element();
        };
        let p = palette();
        let probe_options = [
            ("started", "进程启动即就绪"),
            ("tcp", "TCP 端口连通"),
            ("http", "HTTP 健康检查"),
            ("log", "日志正则匹配"),
            ("auto_port", "自动监听端口"),
        ];

        let mut kind_row = div().flex().items_center().gap_1p5().flex_wrap();
        for (kind, label) in probe_options {
            let active = modal.probe_kind == kind;
            let k_owned = kind.to_owned();
            kind_row = kind_row.child(
                div()
                    .id(SharedString::from(format!("probe-kind-{kind}")))
                    .px_2p5()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .border_1()
                    .border_color(if active { rgb(p.accent) } else { rgb(p.border) })
                    .bg(if active {
                        rgb(p.selection)
                    } else {
                        rgb(p.surface)
                    })
                    .text_size(ui_length(11.5))
                    .text_color(if active {
                        rgb(0xFFFFFF)
                    } else {
                        rgb(p.text)
                    })
                    .child(label)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _w, cx| {
                            if let Some(m) = this.stacks_ui.node_config_modal.as_mut() {
                                m.probe_kind = k_owned.clone();
                                cx.notify();
                            }
                        }),
                    ),
            );
        }

        let focus_tab = modal.focus.clone();
        let focus_tab_prev = modal.focus.clone();
        div()
            .id("stack-node-modal-backdrop")
            .track_focus(&modal.focus)
            .key_context("Modal")
            .on_action(cx.listener(move |_, _: &Tab, w, cx| navigate_modal(&focus_tab, w, cx, false)))
            .on_action(cx.listener(move |_, _: &TabPrev, w, cx| navigate_modal(&focus_tab_prev, w, cx, true)))
            .absolute()
            .inset_0()
            .bg(rgba(0x00000088))
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, w, cx| {
                    this.cancel_stack_node_modal(w, cx);
                }),
            )
            .child(
                div()
                    .w(ui_length(540.0))
                    .bg(rgb(p.panel))
                    .border_1()
                    .border_color(rgb(p.border))
                    .rounded_lg()
                    .shadow_lg()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .px_4()
                            .py_3()
                            .border_b_1()
                            .border_color(rgb(p.border))
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(ui_length(14.0))
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(rgb(p.text))
                                    .child(format!("节点编排配置 — {}", modal.node_title)),
                            )
                            .child(icon_button(
                                "close-node-modal",
                                "icons/x.svg",
                                "关闭",
                                true,
                                cx.listener(|this, _, w, cx| {
                                    this.cancel_stack_node_modal(w, cx);
                                }),
                            )),
                    )
                    .child(
                        div()
                            .p_4()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1p5()
                                    .child(
                                        div()
                                            .text_size(ui_length(11.5))
                                            .text_color(rgb(p.muted))
                                            .child("就绪探针类型（前置节点通过探活后才触发下游）"),
                                    )
                                    .child(kind_row),
                            )
                            .when(
                                matches!(modal.probe_kind.as_str(), "tcp" | "http" | "log"),
                                |body| {
                                    body.child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap_1()
                                            .child(
                                                div()
                                                    .text_size(ui_length(11.5))
                                                    .text_color(rgb(p.muted))
                                                    .child(match modal.probe_kind.as_str() {
                                                        "tcp" => "TCP 目标（如 :8080 或 127.0.0.1:8080）",
                                                        "http" => "HTTP 健康检查 URL（如 http://127.0.0.1:8080/actuator/health）",
                                                        _ => "日志正则或关键字（如 Started Application）",
                                                    }),
                                            )
                                            .child(modal.target_input.clone()),
                                    )
                                },
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .child(
                                        div()
                                            .flex_1()
                                            .flex()
                                            .flex_col()
                                            .gap_1()
                                            .child(
                                                div()
                                                    .text_size(ui_length(11.5))
                                                    .text_color(rgb(p.muted))
                                                    .child("探活超时（秒）"),
                                            )
                                            .child(modal.timeout_input.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .flex()
                                            .flex_col()
                                            .gap_1()
                                            .child(
                                                div()
                                                    .text_size(ui_length(11.5))
                                                    .text_color(rgb(p.muted))
                                                    .child("启动后延时（秒）"),
                                            )
                                            .child(modal.delay_input.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(
                                        div()
                                            .text_size(ui_length(11.5))
                                            .text_color(rgb(p.muted))
                                            .child("节点专属环境变量覆盖（KEY=VALUE，多个用分号 ; 分隔，支持 ${VAR}）"),
                                    )
                                    .child(modal.env_input.clone()),
                            ),
                    )
                    .child(
                        div()
                            .px_4()
                            .py_3()
                            .border_t_1()
                            .border_color(rgb(p.border))
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .child(secondary_button(
                                "cancel-node-cfg",
                                None,
                                "取消".into(),
                                true,
                                cx.listener(|this, _, w, cx| {
                                    this.cancel_stack_node_modal(w, cx);
                                }),
                            ))
                            .child(primary_button(
                                "save-node-cfg",
                                None,
                                "保存节点配置".into(),
                                true,
                                cx.listener(|this, _, w, cx| {
                                    this.submit_stack_node_modal(w, cx);
                                }),
                            )),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn render_stack_export_modal(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(modal) = self.stacks_ui.export_modal.as_ref() else {
            return div().into_any_element();
        };
        let p = palette();
        let json_copy = modal.json_text.clone();

        div()
            .id("stack-export-modal-backdrop")
            .track_focus(&modal.focus)
            .key_context("Modal")
            .absolute()
            .inset_0()
            .bg(rgba(0x00000088))
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, w, cx| {
                    this.cancel_stack_export_modal(w, cx);
                }),
            )
            .child(
                div()
                    .w(ui_length(600.0))
                    .max_h(ui_length(560.0))
                    .bg(rgb(p.panel))
                    .border_1()
                    .border_color(rgb(p.border))
                    .rounded_lg()
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .px_4()
                            .py_3()
                            .border_b_1()
                            .border_color(rgb(p.border))
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(ui_length(14.0))
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(rgb(p.text))
                                    .child(format!("导出蓝图 JSON — {}", modal.stack_name)),
                            )
                            .child(icon_button(
                                "close-export-modal",
                                "icons/x.svg",
                                "关闭",
                                true,
                                cx.listener(|this, _, w, cx| {
                                    this.cancel_stack_export_modal(w, cx);
                                }),
                            )),
                    )
                    .child(
                        div()
                            .id("export-json-scroll")
                            .flex_1()
                            .min_h(ui_length(240.0))
                            .max_h(ui_length(380.0))
                            .overflow_y_scroll()
                            .m_4()
                            .p_3()
                            .rounded_md()
                            .bg(rgb(p.console_bg))
                            .border_1()
                            .border_color(rgb(p.border))
                            .text_size(ui_length(11.5))
                            .text_color(rgb(0xC7D4F0))
                            .child(modal.json_text.clone()),
                    )
                    .child(
                        div()
                            .px_4()
                            .py_3()
                            .border_t_1()
                            .border_color(rgb(p.border))
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .child(secondary_button(
                                "copy-export-json",
                                None,
                                "复制 JSON".into(),
                                true,
                                cx.listener(move |this, _, _w, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        json_copy.clone(),
                                    ));
                                    this.set_notice("已复制蓝图 JSON 到剪贴板", cx);
                                }),
                            ))
                            .child(primary_button(
                                "done-export-json",
                                None,
                                "关闭".into(),
                                true,
                                cx.listener(|this, _, w, cx| {
                                    this.cancel_stack_export_modal(w, cx);
                                }),
                            )),
                    ),
            )
            .into_any_element()
    }
}
