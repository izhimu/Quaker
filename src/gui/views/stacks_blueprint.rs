use std::{
    collections::{HashMap, HashSet, VecDeque},
    time::Duration,
};

use gpui::{
    ClipboardItem, Context, Entity, FocusHandle, Focusable, Hsla, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PathBuilder, Pixels, Point, SharedString, Window, canvas, div,
    point, prelude::*, px, rgb, rgba,
};
use crate::{
    BlueprintLocalTarget, ReadinessProbe, Stack, StackEdge, StackEnvVar, StackItem,
    StackItemInput, compute_layers, parse_and_resolve_blueprint,
};

use super::{QuakerApp, Tab, TabPrev, navigate_modal};
use perch_ui::{InputChanged, TextInput};
use crate::gui::{
    components::{
        icon_button, kind_badge, primary_button, secondary_button, segmented_bar, segmented_tab,
        svg_icon,
    },
    theme::{BASE_REM_SIZE, ThemePalette, is_active_status, mix_hex, palette, ui_length, with_opacity},
};

#[inline]
fn bp_scale(window: &Window) -> f32 {
    (f32::from(window.rem_size()) / BASE_REM_SIZE).max(0.5)
}

/// Formats node-level `StackEnvVar` items into a single-line string, quoting values that contain
/// `;`, quotes, or surrounding whitespace so semicolons in JDBC URLs or `PATH` survive round-trips.
pub(super) fn format_node_inline_env(vars: &[StackEnvVar]) -> String {
    vars.iter()
        .filter(|e| e.enabled)
        .map(|e| {
            let needs_quotes = e.value.contains([';', '"', '\''])
                || e.value.starts_with(char::is_whitespace)
                || e.value.ends_with(char::is_whitespace);
            if needs_quotes {
                let escaped = e.value.replace('\\', "\\\\").replace('"', "\\\"");
                format!("{}=\"{escaped}\"", e.key)
            } else {
                format!("{}={}", e.key, e.value)
            }
        })
        .collect::<Vec<_>>()
        .join("; ")
}

fn is_valid_env_key_prefix(rest: &str) -> bool {
    let trimmed = rest.trim_start();
    let Some((cand, _)) = trimmed.split_once('=') else {
        return false;
    };
    let key = cand.trim_end();
    !key.is_empty()
        && !key.as_bytes()[0].is_ascii_digit()
        && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Parses inline node `KEY=VALUE` entries separated by `;` or newlines without truncating values
/// that contain semicolons inside quotes or unquoted paths (e.g. `PATH=C:\a;C:\b; MODE=dev`).
pub(super) fn parse_node_inline_env(raw: &str) -> Vec<StackEnvVar> {
    let mut segments = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut chars = raw.chars().peekable();

    while let Some(ch) = chars.next() {
        if let Some(q) = quote {
            if q == '"' && ch == '\\' {
                current.push(ch);
                if let Some(next_ch) = chars.next() {
                    current.push(next_ch);
                }
                continue;
            }
            if ch == q {
                quote = None;
            }
            current.push(ch);
            continue;
        }
        match ch {
            '"' | '\'' => {
                quote = Some(ch);
                current.push(ch);
            }
            '\n' | '\r' => {
                if !current.trim().is_empty() {
                    segments.push(std::mem::take(&mut current));
                } else {
                    current.clear();
                }
            }
            ';' => {
                let remaining: String = chars.clone().collect();
                if remaining.trim().is_empty() || is_valid_env_key_prefix(&remaining) {
                    if !current.trim().is_empty() {
                        segments.push(std::mem::take(&mut current));
                    } else {
                        current.clear();
                    }
                } else {
                    current.push(ch);
                }
            }
            _ => current.push(ch),
        }
    }
    if !current.trim().is_empty() {
        segments.push(current);
    }

    let mut out = Vec::new();
    for seg in segments {
        let mut trimmed = seg.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("export ") {
            trimmed = rest.trim_start();
        }
        let Some((k_raw, v_raw)) = trimmed.split_once('=') else {
            continue;
        };
        let key = k_raw.trim();
        if key.is_empty()
            || key.contains(['=', '\0', '\r', '\n'])
            || key.chars().any(char::is_whitespace)
        {
            continue;
        }
        let v_trimmed = v_raw.trim();
        let value = if v_trimmed.len() >= 2
            && v_trimmed.starts_with('"')
            && v_trimmed.ends_with('"')
        {
            let inner = &v_trimmed[1..v_trimmed.len() - 1];
            let mut unescaped = String::with_capacity(inner.len());
            let mut it = inner.chars();
            while let Some(c) = it.next() {
                if c == '\\' {
                    if let Some(nc) = it.next() {
                        unescaped.push(nc);
                    }
                } else {
                    unescaped.push(c);
                }
            }
            unescaped
        } else if v_trimmed.len() >= 2 && v_trimmed.starts_with('\'') && v_trimmed.ends_with('\'')
        {
            v_trimmed[1..v_trimmed.len() - 1].to_owned()
        } else {
            v_trimmed.to_owned()
        };
        if value.contains('\0') {
            continue;
        }
        out.push(StackEnvVar {
            key: key.to_owned(),
            value,
            enabled: true,
        });
    }
    out
}

pub(super) const BP_NODE_W: f32 = 248.0;
pub(super) const BP_NODE_H: f32 = 138.0;
pub(super) const BP_ENTRY_W: f32 = 152.0;
pub(super) const BP_ENTRY_H: f32 = 96.0;
pub(super) const BP_ENTRY_X: f32 = 24.0;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum StackViewTab {
    #[default]
    Blueprint,
    Env,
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

pub(super) struct StackImportModal {
    pub(super) name_input: Entity<TextInput>,
    pub(super) json_input: Entity<TextInput>,
    pub(super) focus: FocusHandle,
    pub(super) previous_focus: Option<FocusHandle>,
    pub(super) pending: bool,
    pub(super) error: Option<String>,
    pub(super) _subs: Vec<gpui::Subscription>,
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

    let col_gap = 316.0_f32;
    let row_gap = 178.0_f32;
    let start_x = 232.0_f32;
    let max_rows = cols.values().map(Vec::len).max().unwrap_or(1);
    let center_y = (88.0 + (max_rows as f32 * row_gap) / 2.0).max(210.0);

    let mut positions = HashMap::new();
    for (l, list) in &cols {
        let total_h = (list.len().saturating_sub(1) as f32) * row_gap;
        let top_y = (center_y - total_h / 2.0 - BP_NODE_H / 2.0).max(72.0);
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
        "starting" => "启动中",
        "probing" => "探活中",
        "ready" => "已就绪",
        "failed" => "探活失败",
        "blocked" => "前置阻塞",
        "rollback" => "停止中",
        "skipped" => "已跳过",
        "running" => "运行中",
        _ => "未启动",
    }
}

fn node_status_hex(status: &str, p: &ThemePalette) -> u32 {
    match status {
        "ready" | "running" => p.success_bright,
        "starting" | "probing" => p.accent,
        "failed" => p.danger,
        "blocked" | "rollback" => p.warning,
        _ => p.subtle_text,
    }
}

fn cubic_bezier_midpoint(
    p0: Point<f32>,
    c1: Point<f32>,
    c2: Point<f32>,
    p3: Point<f32>,
) -> Point<f32> {
    let t = 0.5_f32;
    let mt = 1.0 - t;
    let x = mt * mt * mt * p0.x
        + 3.0 * mt * mt * t * c1.x
        + 3.0 * mt * t * t * c2.x
        + t * t * t * p3.x;
    let y = mt * mt * mt * p0.y
        + 3.0 * mt * mt * t * c1.y
        + 3.0 * mt * t * t * c2.y
        + t * t * t * p3.y;
    point(x, y)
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
        if self.stacks_ui.orch_poll_tasks.contains_key(&stack_id) {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        let key = stack_id.clone();
        let task = cx.spawn(async move |this, cx| {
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
                        let cont = if let Ok(snap) = snap_result {
                            let active = matches!(snap.phase.as_str(), "running" | "stopping");
                            this.stacks_ui
                                .orchestration_snapshots
                                .insert(stack_id.clone(), snap);
                            cx.notify();
                            still_busy || active
                        } else {
                            still_busy
                        };
                        if !cont {
                            this.stacks_ui.orch_poll_tasks.remove(&stack_id);
                        }
                        cont
                    })
                    .unwrap_or(false);
                if !should_continue {
                    break;
                }
            }
        });
        self.stacks_ui.orch_poll_tasks.insert(key, task);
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
        let env_text = format_node_inline_env(&item.env);
        let target_input = cx.new(|cx| {
            TextInput::new(
                cx,
                &item.probe.target,
                "例如 :8080 / http://127.0.0.1:8080/health / 日志正则",
            )
        });
        let timeout_input =
            cx.new(|cx| TextInput::new(cx, item.probe.timeout_secs.to_string(), "30"));
        let delay_input =
            cx.new(|cx| TextInput::new(cx, item.probe.delay_secs.to_string(), "0"));
        let env_input = cx.new(|cx| {
            TextInput::new(
                cx,
                &env_text,
                "KEY=VALUE，多个用分号 ; 分隔（支持 ${VAR}）",
            )
        });
        let focus = cx.focus_handle();
        let previous_focus = window.focused(cx);
        window.focus(&focus, cx);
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
            window.focus(modal.previous_focus.as_ref().unwrap_or(&self.tree_focus), cx);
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
        let node_env = parse_node_inline_env(&modal.env_input.read(cx).text());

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
                        window.focus(&focus, cx);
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
            window.focus(modal.previous_focus.as_ref().unwrap_or(&self.tree_focus), cx);
            cx.notify();
        }
    }

    pub(super) fn open_stack_import_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let initial_json = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .filter(|text| {
                let trimmed = text.trim();
                trimmed.starts_with('{') && trimmed.contains("quaker.orchestration")
            })
            .unwrap_or_default();
        let name_input = cx.new(|cx| TextInput::new(cx, "", "留空则沿用蓝图中的编排组名称"));
        let json_input = cx.new(|cx| {
            TextInput::new(
                cx,
                &initial_json,
                "粘贴 quaker.orchestration/v2-blueprint JSON 内容…",
            )
        });
        let sub_name = cx.subscribe(&name_input, |this, _, _: &InputChanged, cx| {
            if let Some(modal) = &mut this.stacks_ui.import_modal {
                modal.error = None;
            }
            cx.notify();
        });
        let sub_json = cx.subscribe(&json_input, |this, _, _: &InputChanged, cx| {
            if let Some(modal) = &mut this.stacks_ui.import_modal {
                modal.error = None;
            }
            cx.notify();
        });
        let previous_focus = window.focused(cx);
        let focus = cx.focus_handle();
        let input_focus = json_input.focus_handle(cx);
        self.stacks_ui.import_modal = Some(StackImportModal {
            name_input,
            json_input,
            focus,
            previous_focus,
            pending: false,
            error: None,
            _subs: vec![sub_name, sub_json],
        });
        window.focus(&input_focus, cx);
        cx.notify();
    }

    pub(super) fn cancel_stack_import_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(modal) = self.stacks_ui.import_modal.take() {
            window.focus(modal.previous_focus.as_ref().unwrap_or(&self.tree_focus), cx);
            cx.notify();
        }
    }

    pub(super) fn paste_blueprint_from_clipboard(&mut self, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            if let Some(modal) = &mut self.stacks_ui.import_modal {
                modal.error = Some("剪贴板中没有文本内容".to_owned());
                cx.notify();
            }
            return;
        };
        if let Some(modal) = &mut self.stacks_ui.import_modal {
            modal.error = None;
            modal
                .json_input
                .update(cx, |input, cx| input.set_text(text.trim(), cx));
            cx.notify();
        }
    }

    pub(super) fn local_blueprint_targets(&self) -> Vec<BlueprintLocalTarget> {
        self.projects
            .iter()
            .flat_map(|proj| {
                let project_name = proj.name.clone();
                let kind = proj.kind.clone();
                proj.targets.iter().map(move |t| BlueprintLocalTarget {
                    config_id: t.config_id.clone(),
                    project_name: project_name.clone(),
                    target_name: t.name.clone(),
                    kind: kind.clone(),
                })
            })
            .collect()
    }

    pub(super) fn submit_stack_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let (raw_json, name_override) = {
            let Some(modal) = &mut self.stacks_ui.import_modal else {
                return;
            };
            if modal.pending {
                return;
            }
            let raw = modal.json_input.read(cx).text();
            if raw.trim().is_empty() {
                modal.error = Some("请先粘贴编排蓝图 JSON".to_owned());
                cx.notify();
                return;
            }
            let name = modal.name_input.read(cx).text().trim().to_owned();
            let name_opt = (!name.is_empty()).then_some(name);
            (raw, name_opt)
        };
        let parsed_value: serde_json::Value = match serde_json::from_str(raw_json.trim()) {
            Ok(v) => v,
            Err(e) => {
                if let Some(modal) = &mut self.stacks_ui.import_modal {
                    modal.error = Some(format!("JSON 格式无效：{e}"));
                }
                cx.notify();
                return;
            }
        };
        if let Some(modal) = &mut self.stacks_ui.import_modal {
            modal.pending = true;
            modal.error = None;
        }
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { client.import_stack(parsed_value, name_override) });
        let prev_focus = self
            .stacks_ui
            .import_modal
            .as_ref()
            .and_then(|m| m.previous_focus.clone());
        let tree_focus = self.tree_focus.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = cx.update(|window, cx| {
                let _ = this.update(cx, |this, cx| {
                    match result {
                        Ok(imported) => {
                            this.connected = true;
                            this.stacks_ui.import_modal = None;
                            this.stacks_ui.selected_stack_id = Some(imported.stack.id.clone());
                            this.stacks_ui.active_stack_context_id = None;
                            this.selected_config_id = None;
                            this.selected_project_id = None;
                            this.set_sidebar_tab(crate::gui::state::SidebarTab::Stacks, cx);
                            let notice = if imported.unmatched_nodes.is_empty() {
                                format!(
                                    "已导入编排组「{}」（{} 个节点，{} 条依赖）",
                                    imported.stack.name,
                                    imported.matched_nodes,
                                    imported.imported_edges
                                )
                            } else {
                                format!(
                                    "已导入编排组「{}」（匹配 {} 个节点，{} 个本机未找到：{}）",
                                    imported.stack.name,
                                    imported.matched_nodes,
                                    imported.unmatched_nodes.len(),
                                    imported.unmatched_nodes.join("、")
                                )
                            };
                            this.set_notice(notice, cx);
                            this.refresh_quiet(cx);
                            window.focus(prev_focus.as_ref().unwrap_or(&tree_focus), cx);
                        }
                        Err(error) => {
                            if let Some(modal) = &mut this.stacks_ui.import_modal {
                                modal.pending = false;
                                modal.error = Some(error.message);
                            }
                        }
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }

    /// Renders the interactive GPUI Blueprint DAG canvas aligned with docs/ui-design.md.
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
            p0: Point<f32>,
            c1: Point<f32>,
            c2: Point<f32>,
            p3: Point<f32>,
            color: Hsla,
            dashed: bool,
            width: f32,
        }

        let mut wires_to_draw: Vec<WireDraw> = Vec::new();
        let mut edge_midpoints: Vec<(String, String, Point<f32>)> = Vec::new();

        // 1. Entry trigger -> root nodes
        let entry_out = point(
            BP_ENTRY_X + BP_ENTRY_W + pan.0,
            entry_y + BP_ENTRY_H - 18.0 + pan.1,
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
                let target_in = point(nx + pan.0, ny + BP_NODE_H - 18.0 + pan.1);
                let dx = (target_in.x - entry_out.x)
                    .abs()
                    .mul_add(0.45, 0.0)
                    .max(54.0);
                let c1 = point(entry_out.x + dx, entry_out.y);
                let c2 = point(target_in.x - dx, target_in.y);
                let st = self.node_live_status(&stack.id, item);
                let color: Hsla = if st == "ready" {
                    rgb(p.success_bright).into()
                } else if entry_active || st == "starting" || st == "probing" {
                    rgb(p.accent).into()
                } else {
                    with_opacity(p.subtle_text, 0.72)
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
                fx + BP_NODE_W + pan.0,
                fy + BP_NODE_H - 18.0 + pan.1,
            );
            let p3 = point(tx + pan.0, ty + BP_NODE_H - 18.0 + pan.1);
            let dx = (p3.x - p0.x)
                .abs()
                .mul_add(0.48, 0.0)
                .max(64.0);
            let c1 = point(p0.x + dx, p0.y);
            let c2 = point(p3.x - dx, p3.y);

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
                (rgb(p.warning).into(), false, 2.5)
            } else if from_st == "failed" {
                (rgb(p.danger).into(), true, 2.4)
            } else if from_st == "ready"
                && (to_st == "ready" || to_st == "starting" || to_st == "probing")
            {
                (rgb(p.success_bright).into(), false, 2.5)
            } else if from_st == "ready" {
                (rgb(p.accent).into(), false, 2.3)
            } else {
                (with_opacity(p.muted, 0.65), false, 2.1)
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
                fx + BP_NODE_W + pan.0,
                fy + BP_NODE_H - 18.0 + pan.1,
            );
            let p3 = point(
                draft.cursor_world.x + pan.0,
                draft.cursor_world.y + pan.1,
            );
            let dx = (p3.x - p0.x)
                .abs()
                .mul_add(0.45, 0.0)
                .max(54.0);
            Some(WireDraw {
                p0,
                c1: point(p0.x + dx, p0.y),
                c2: point(p3.x - dx, p3.y),
                p3,
                color: rgb(p.accent).into(),
                dashed: true,
                width: 2.4,
            })
        });

        let pan_for_paint = pan;
        let dot_color = with_opacity(p.muted, 0.22);
        let wire_canvas = canvas(
            move |bounds, _window, _cx| bounds,
            move |bounds, _, window, _cx| {
                let s = bp_scale(window);
                // Engineering dot grid (theme-adaptive, 28px logical pitch scaled by ui_length)
                let step = 28.0_f32 * s;
                let w = f32::from(bounds.size.width);
                let h = f32::from(bounds.size.height);
                let dot_size = gpui::size(px(1.5), px(1.5));
                let ox = (((pan_for_paint.0 * s) % step) + step) % step;
                let oy = (((pan_for_paint.1 * s) % step) + step) % step;
                let mut y = oy;
                while y < h {
                    let mut x = ox;
                    while x < w {
                        window.paint_quad(gpui::fill(
                            gpui::Bounds::new(bounds.origin + point(px(x), px(y)), dot_size),
                            dot_color,
                        ));
                        x += step;
                    }
                    y += step;
                }

                // Bezier dependency wires + arrowheads
                let origin = bounds.origin;
                let to_px = |pt: Point<f32>| origin + point(px(pt.x * s), px(pt.y * s));
                let all_wires = wires_to_draw.into_iter().chain(draft_wire);
                for w in all_wires {
                    let mut pb = PathBuilder::stroke(px(w.width));
                    if w.dashed {
                        pb = pb.dash_array(&[px(6.0), px(5.0)]);
                    }
                    let p0 = to_px(w.p0);
                    let c1 = to_px(w.c1);
                    let c2 = to_px(w.c2);
                    let p3 = to_px(w.p3);
                    pb.move_to(p0);
                    pb.cubic_bezier_to(p3, c1, c2);
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, w.color);
                    }
                    let mut arrow = PathBuilder::fill();
                    arrow.move_to(p3);
                    arrow.line_to(point(p3.x - px(7.5 * s), p3.y - px(4.0 * s)));
                    arrow.line_to(point(p3.x - px(7.5 * s), p3.y + px(4.0 * s)));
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
            .bg(rgb(p.console_bg))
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
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                let s = bp_scale(window);
                if let Some(pan_drag) = &this.stacks_ui.bp_pan_drag {
                    let dx = f32::from(event.position.x - pan_drag.start_mouse.x) / s;
                    let dy = f32::from(event.position.y - pan_drag.start_mouse.y) / s;
                    this.stacks_ui.bp_pan = (pan_drag.orig_x + dx, pan_drag.orig_y + dy);
                    cx.notify();
                    return;
                }
                if let Some(drag) = this.stacks_ui.bp_node_drag.as_mut() {
                    let dx = f32::from(event.position.x - drag.start_mouse.x) / s;
                    let dy = f32::from(event.position.y - drag.start_mouse.y) / s;
                    if dx.abs() > 2.0 || dy.abs() > 2.0 {
                        drag.moved = true;
                    }
                    let nx = (drag.orig_x + dx).max(198.0);
                    let ny = (drag.orig_y + dy).max(60.0);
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
                        f32::from(event.position.x - origin.x) / s - this.stacks_ui.bp_pan.0,
                        f32::from(event.position.y - origin.y) / s - this.stacks_ui.bp_pan.1,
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
                    entity.update(cx, |this, _| {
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

        // Layer 1: Auto-computed Execution Layer Column Guides
        for l in 0..=max_layer {
            let count = stack
                .items
                .iter()
                .filter(|i| *layers.get(&i.config_id).unwrap_or(&0) == l)
                .count();
            if count == 0 {
                continue;
            }
            let left = 218.0 + (l as f32) * 316.0 + pan.0;
            board = board.child(
                div()
                    .absolute()
                    .left(ui_length(left))
                    .top(ui_length(56.0 + pan.1))
                    .bottom(ui_length(16.0))
                    .w(ui_length(276.0))
                    .rounded_lg()
                    .border_1()
                    .border_color(rgb(p.border_subtle))
                    .bg(with_opacity(p.surface, 0.36))
                    .px_3()
                    .py_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_xs()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(rgb(p.subtle_text))
                            .whitespace_nowrap()
                            .child(format!("执行层级 {}", l + 1))
                            .child(
                                div()
                                    .px_1p5()
                                    .py(px(1.0))
                                    .rounded_sm()
                                    .bg(rgb(p.background))
                                    .border_1()
                                    .border_color(rgb(p.border_subtle))
                                    .text_size(ui_length(10.5))
                                    .text_color(rgb(p.muted))
                                    .whitespace_nowrap()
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
                        .left(ui_length(mid.x - 9.0))
                        .top(ui_length(mid.y - 9.0))
                        .w(ui_length(18.0))
                        .h(ui_length(18.0))
                        .rounded_full()
                        .bg(rgb(p.elevated))
                        .border_1()
                        .border_color(rgb(p.border))
                        .hover(move |s| {
                            s.bg(with_opacity(p.danger, 0.22))
                                .border_color(rgb(p.danger))
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .child(svg_icon("icons/x.svg", 9., p.muted))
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

        // Layer 3: Entry Trigger Node ("编排入口")
        board = board.child(
            div()
                .absolute()
                .left(ui_length(BP_ENTRY_X + pan.0))
                .top(ui_length(entry_y + pan.1))
                .w(ui_length(BP_ENTRY_W))
                .rounded_lg()
                .bg(rgb(p.surface))
                .border_1()
                .border_color(if entry_active {
                    rgb(p.accent).into()
                } else {
                    with_opacity(p.accent, 0.5)
                })
                .child(
                    div()
                        .px_3()
                        .py_2()
                        .rounded_t_lg()
                        .bg(with_opacity(p.accent, 0.14))
                        .border_b_1()
                        .border_color(rgb(p.border_subtle))
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .child(svg_icon("icons/play.svg", 12., p.accent))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(rgb(p.text))
                                .whitespace_nowrap()
                                .child("编排入口"),
                        ),
                )
                .child(
                    div()
                        .px_3()
                        .py_2()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .text_size(ui_length(11.0))
                                .text_color(rgb(p.muted))
                                .whitespace_nowrap()
                                .child("一键启动触发源"),
                        )
                        .child(
                            div()
                                .pt_1p5()
                                .border_t_1()
                                .border_color(rgb(p.border_subtle))
                                .flex()
                                .items_center()
                                .justify_end()
                                .gap_1p5()
                                .text_size(ui_length(11.0))
                                .text_color(rgb(p.accent))
                                .whitespace_nowrap()
                                .child("触发")
                                .child(
                                    div()
                                        .w(px(10.0))
                                        .h(px(10.0))
                                        .rounded_full()
                                        .bg(rgb(p.accent))
                                        .border_2()
                                        .border_color(with_opacity(p.accent, 0.45)),
                                ),
                        ),
                ),
        );

        // Layer 4: Service Nodes (Flat hierarchy using SURFACE / PANEL / BORDER tokens)
        for (idx, item) in stack.items.iter().enumerate() {
            let &(nx, ny) = positions.get(&item.config_id).unwrap_or(&(232.0, 96.0));
            let live_st = self.node_live_status(&stack.id, item);
            let st_hex = node_status_hex(&live_st, &p);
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
                rgb(p.accent).into()
            } else if live_st == "ready" {
                with_opacity(p.success_bright, 0.52)
            } else if live_st == "failed" {
                with_opacity(p.danger, 0.65)
            } else if live_st == "starting" || live_st == "probing" {
                with_opacity(p.accent, 0.62)
            } else if live_st == "blocked" || live_st == "rollback" {
                with_opacity(p.warning, 0.62)
            } else {
                rgb(p.border).into()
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
                .left(ui_length(nx + pan.0))
                .top(ui_length(ny + pan.1))
                .w(ui_length(BP_NODE_W))
                .rounded(ui_length(11.))
                .bg(rgb(p.surface))
                .border_1()
                .border_color(border_color)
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
                .px_3()
                .py_2()
                .rounded_t(ui_length(11.))
                .bg(rgb(mix_hex(p.surface, p.panel, 0.48)))
                .border_b_1()
                .border_color(rgb(p.border_subtle))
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
                        .child(
                            div()
                                .w(px(7.0))
                                .h(px(7.0))
                                .flex_none()
                                .rounded_full()
                                .bg(rgb(st_hex)),
                        )
                        .child(
                            div()
                                .text_xs()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(rgb(p.text))
                                .truncate()
                                .child(title),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(
                            div()
                                .id(("bp-toggle", idx))
                                .w(px(20.0))
                                .h(px(20.0))
                                .rounded_sm()
                                .bg(if item.enabled {
                                    with_opacity(p.accent, 0.16)
                                } else {
                                    rgb(p.background).into()
                                })
                                .border_1()
                                .border_color(if item.enabled {
                                    with_opacity(p.accent, 0.4)
                                } else {
                                    rgb(p.border_subtle).into()
                                })
                                .hover(move |s| s.bg(rgb(p.hover)))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .when(item.enabled, |d| {
                                    d.child(svg_icon("icons/check.svg", 10., p.accent))
                                })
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
                                .w(px(20.0))
                                .h(px(20.0))
                                .rounded_sm()
                                .bg(rgb(p.background))
                                .border_1()
                                .border_color(rgb(p.border_subtle))
                                .hover(move |s| s.bg(rgb(p.hover)))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .child(svg_icon("icons/sliders.svg", 11., p.muted))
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
                .px_3()
                .py_2()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_1p5()
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .child(kind_badge(&item.kind))
                                .child(
                                    div()
                                        .text_size(ui_length(11.0))
                                        .text_color(rgb(p.muted))
                                        .truncate()
                                        .child(item.project_name.clone()),
                                ),
                        )
                        .child(
                            div()
                                .flex_none()
                                .px_1p5()
                                .py(px(1.0))
                                .rounded_full()
                                .bg(with_opacity(st_hex, 0.16))
                                .text_size(ui_length(10.5))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(rgb(st_hex))
                                .whitespace_nowrap()
                                .child(node_status_label(&live_st)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .flex_wrap()
                        .child(
                            div()
                                .id(("bp-probe", idx))
                                .px_1p5()
                                .py(px(2.0))
                                .rounded_sm()
                                .bg(rgb(p.background))
                                .border_1()
                                .border_color(rgb(p.border_subtle))
                                .hover(move |s| s.border_color(rgb(p.accent)))
                                .cursor_pointer()
                                .text_size(ui_length(10.5))
                                .text_color(rgb(p.muted))
                                .whitespace_nowrap()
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
                                    .rounded_sm()
                                    .bg(with_opacity(p.accent, 0.14))
                                    .border_1()
                                    .border_color(with_opacity(p.accent, 0.32))
                                    .text_size(ui_length(10.5))
                                    .text_color(rgb(p.accent))
                                    .whitespace_nowrap()
                                    .child(format!("ENV +{env_cnt}")),
                            )
                        }),
                )
                .child(
                    div()
                        .pt_1p5()
                        .border_t_1()
                        .border_color(rgb(p.border_subtle))
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_size(ui_length(10.5))
                        .text_color(rgb(p.subtle_text))
                        .child(
                            div()
                                .id(("bp-pin-in", idx))
                                .flex()
                                .items_center()
                                .gap_1()
                                .cursor_pointer()
                                .whitespace_nowrap()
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
                                        .w(px(11.0))
                                        .h(px(11.0))
                                        .rounded_full()
                                        .bg(if in_cnt > 0 || is_valid_drop {
                                            rgb(p.accent)
                                        } else {
                                            rgb(p.background)
                                        })
                                        .border_2()
                                        .border_color(if is_valid_drop {
                                            rgb(p.white)
                                        } else if in_cnt > 0 {
                                            rgb(p.accent)
                                        } else {
                                            rgb(p.muted)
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
                                .whitespace_nowrap()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                                        cx.stop_propagation();
                                        if this.stacks_ui.busy_stacks.contains(&sid_out) {
                                            this.set_warning("编排执行期间暂不可修改连线", cx);
                                            return;
                                        }
                                        let s = bp_scale(window);
                                        let origin = this.stacks_ui.bp_canvas_origin;
                                        this.stacks_ui.bp_wire_draft = Some(BlueprintWireDraft {
                                            stack_id: sid_out.clone(),
                                            from_config_id: cid_out.clone(),
                                            cursor_world: point(
                                                f32::from(e.position.x - origin.x) / s
                                                    - this.stacks_ui.bp_pan.0,
                                                f32::from(e.position.y - origin.y) / s
                                                    - this.stacks_ui.bp_pan.1,
                                            ),
                                        });
                                        cx.notify();
                                    }),
                                )
                                .child("就绪输出")
                                .child(
                                    div()
                                        .w(px(11.0))
                                        .h(px(11.0))
                                        .rounded_full()
                                        .bg(if live_st == "ready" {
                                            rgb(p.success_bright)
                                        } else if out_cnt > 0
                                            || wiring_from_id.as_deref()
                                                == Some(item.config_id.as_str())
                                        {
                                            rgb(p.accent)
                                        } else {
                                            rgb(p.background)
                                        })
                                        .border_2()
                                        .border_color(if live_st == "ready" {
                                            rgb(p.success_bright)
                                        } else if out_cnt > 0 {
                                            rgb(p.accent)
                                        } else {
                                            rgb(p.muted)
                                        }),
                                ),
                        ),
                );

            node_card = node_card.child(header).child(body);
            board = board.child(node_card);
        }

        // Layer 5: Floating Canvas Tools (top-right) & Contextual Wiring Banner (only while wiring)
        let sid_layout = stack.id.clone();
        let sid_members = stack.id.clone();
        let tools_pill = div()
            .absolute()
            .top_3p5()
            .right_3p5()
            .flex()
            .items_center()
            .gap_1p5()
            .p_1p5()
            .rounded(ui_length(9.))
            .bg(rgb(p.panel))
            .border_1()
            .border_color(rgb(p.border))
            .shadow_md()
            .child(secondary_button(
                "bp-auto-layout",
                None,
                "自动布局".into(),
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
                "管理节点".into(),
                !busy,
                cx.listener(move |this, _, window, cx| {
                    this.open_stack_editor(Some(sid_members.clone()), window, cx);
                }),
            ));

        board.child(tools_pill).when(is_wiring, |b| {
            b.child(
                div()
                    .absolute()
                    .bottom_3p5()
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .px_3()
                            .py_1p5()
                            .rounded_full()
                            .bg(rgb(p.panel))
                            .border_1()
                            .border_color(rgb(p.accent))
                            .shadow_sm()
                            .text_size(ui_length(11.))
                            .text_color(rgb(p.accent))
                            .whitespace_nowrap()
                            .child("连线模式：点击下游节点完成依赖连接（点击空白或按 Esc 取消）"),
                    ),
            )
        })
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

    pub(super) fn render_stack_node_modal(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(modal) = self.stacks_ui.node_config_modal.as_ref() else {
            return div().into_any_element();
        };
        let p = palette();
        let probe_options: [(&str, &'static str); 5] = [
            ("started", "拉起即就绪"),
            ("tcp", "TCP 端口"),
            ("http", "HTTP 探活"),
            ("log", "日志匹配"),
            ("auto_port", "自动端口"),
        ];
        let selected_probe_idx = probe_options
            .iter()
            .position(|(k, _)| *k == modal.probe_kind)
            .unwrap_or(0);
        let probe_tabs = probe_options
            .iter()
            .map(|&(kind, label)| {
                let k_owned = kind.to_owned();
                segmented_tab(
                    SharedString::from(format!("probe-kind-{kind}")),
                    label,
                    modal.probe_kind == kind,
                    true,
                    26.,
                    cx.listener(move |this, _, _w, cx| {
                        if let Some(m) = this.stacks_ui.node_config_modal.as_mut() {
                            m.probe_kind = k_owned.clone();
                            cx.notify();
                        }
                    }),
                )
                .into_any_element()
            })
            .collect();

        let focus_tab = modal.focus.clone();
        let focus_tab_prev = modal.focus.clone();
        perch_ui::components::apply_stateful_corners(
            div().id("stack-node-modal-backdrop").absolute().inset_0(),
            self.window_inner_corners,
        )
            .occlude()
            .track_focus(&modal.focus)
            .key_context("Modal")
            .on_action(
                cx.listener(move |_, _: &Tab, w, cx| navigate_modal(&focus_tab, w, cx, false)),
            )
            .on_action(
                cx.listener(move |_, _: &TabPrev, w, cx| {
                    navigate_modal(&focus_tab_prev, w, cx, true)
                }),
            )
            .bg(rgba(0x00000088))
            .flex()
            .items_center()
            .justify_center()
            .p_5()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, w, cx| {
                    this.cancel_stack_node_modal(w, cx);
                }),
            )
            .child(
                div()
                    .w(ui_length(560.0))
                    .max_w_full()
                    .bg(rgb(p.panel))
                    .border_1()
                    .border_color(rgb(p.border))
                    .rounded_xl()
                    .shadow_lg()
                    .overflow_hidden()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .h(ui_length(52.0))
                            .px_4()
                            .border_b_1()
                            .border_color(rgb(p.border))
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2p5()
                                    .child(
                                        div()
                                            .w(ui_length(26.0))
                                            .h(ui_length(26.0))
                                            .rounded_md()
                                            .bg(with_opacity(p.accent, 0.16))
                                            .border_1()
                                            .border_color(with_opacity(p.accent, 0.34))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(svg_icon("icons/sliders.svg", 13., p.accent)),
                                    )
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(rgb(p.text))
                                            .child(format!("节点编排配置 — {}", modal.node_title)),
                                    ),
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
                            .bg(rgb(p.background))
                            .flex()
                            .flex_col()
                            .gap_3p5()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1p5()
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(rgb(p.muted))
                                            .child("就绪探针类型（前置节点通过探活后自动放行下游）"),
                                    )
                                    .child(segmented_bar(
                                        "node-probe-kind-bar",
                                        selected_probe_idx,
                                        p.surface,
                                        probe_tabs,
                                    )),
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
                                                    .text_xs()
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
                                                    .text_xs()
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
                                                    .text_xs()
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
                                            .text_xs()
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

        perch_ui::components::apply_stateful_corners(
            div().id("stack-export-modal-backdrop").absolute().inset_0(),
            self.window_inner_corners,
        )
            .occlude()
            .bg(rgba(0x00000088))
            .flex()
            .items_center()
            .justify_center()
            .p_5()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, w, cx| {
                    this.cancel_stack_export_modal(w, cx);
                }),
            )
            .child(
                div()
                    .id("stack-export-dialog")
                    .track_focus(&modal.focus)
                    .key_context("Modal")
                    .tab_group()
                    .tab_stop(false)
                    .on_action(cx.listener(|this, _: &Tab, w, cx| {
                        if let Some(m) = &this.stacks_ui.export_modal {
                            navigate_modal(&m.focus, w, cx, false);
                        }
                    }))
                    .on_action(cx.listener(|this, _: &TabPrev, w, cx| {
                        if let Some(m) = &this.stacks_ui.export_modal {
                            navigate_modal(&m.focus, w, cx, true);
                        }
                    }))
                    .w(ui_length(600.0))
                    .max_w_full()
                    .max_h(ui_length(560.0))
                    .bg(rgb(p.panel))
                    .border_1()
                    .border_color(rgb(p.border))
                    .rounded_xl()
                    .shadow_lg()
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .h(ui_length(52.0))
                            .px_4()
                            .border_b_1()
                            .border_color(rgb(p.border))
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2p5()
                                    .child(
                                        div()
                                            .w(ui_length(26.0))
                                            .h(ui_length(26.0))
                                            .rounded_md()
                                            .bg(with_opacity(p.accent, 0.16))
                                            .border_1()
                                            .border_color(with_opacity(p.accent, 0.34))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(svg_icon("icons/layers.svg", 13., p.accent)),
                                    )
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(rgb(p.text))
                                            .child(format!("导出蓝图 JSON — {}", modal.stack_name)),
                                    ),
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
                            .border_color(rgb(p.border_subtle))
                            .font_family("monospace")
                            .text_xs()
                            .text_color(rgb(p.text))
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
                                Some("icons/copy.svg"),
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

    pub(super) fn render_stack_import_modal(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(modal) = self.stacks_ui.import_modal.as_ref() else {
            return div().into_any_element();
        };
        let p = palette();
        let raw_text = modal.json_input.read(cx).text();
        let name_text = modal.name_input.read(cx).text();
        let preview = if raw_text.trim().is_empty() {
            None
        } else {
            let local = self.local_blueprint_targets();
            let name_opt = (!name_text.trim().is_empty()).then_some(name_text.trim());
            Some(
                serde_json::from_str::<serde_json::Value>(raw_text.trim())
                    .map_err(|e| format!("JSON 格式无效：{e}"))
                    .and_then(|v| {
                        parse_and_resolve_blueprint(&v, name_opt, &local)
                            .map_err(|e| format!("{e:#}"))
                    }),
            )
        };
        let can_submit = !modal.pending && matches!(preview, Some(Ok(_)));

        perch_ui::components::apply_stateful_corners(
            div().id("stack-import-modal-backdrop").absolute().inset_0(),
            self.window_inner_corners,
        )
        .occlude()
        .bg(rgba(0x00000088))
        .flex()
        .items_center()
        .justify_center()
        .p_5()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, w, cx| {
                if this
                    .stacks_ui
                    .import_modal
                    .as_ref()
                    .is_none_or(|m| !m.pending)
                {
                    this.cancel_stack_import_modal(w, cx);
                }
            }),
        )
        .child(
            div()
                .id("stack-import-dialog")
                .track_focus(&modal.focus)
                .key_context("Modal")
                .tab_group()
                .tab_stop(false)
                .on_action(cx.listener(|this, _: &Tab, w, cx| {
                    if let Some(m) = &this.stacks_ui.import_modal {
                        navigate_modal(&m.focus, w, cx, false);
                    }
                }))
                .on_action(cx.listener(|this, _: &TabPrev, w, cx| {
                    if let Some(m) = &this.stacks_ui.import_modal {
                        navigate_modal(&m.focus, w, cx, true);
                    }
                }))
                .w(ui_length(600.0))
                .max_w_full()
                .max_h(ui_length(600.0))
                .bg(rgb(p.panel))
                .border_1()
                .border_color(rgb(p.border))
                .rounded_xl()
                .shadow_lg()
                .overflow_hidden()
                .flex()
                .flex_col()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .h(ui_length(52.0))
                        .px_4()
                        .border_b_1()
                        .border_color(rgb(p.border))
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2p5()
                                .child(
                                    div()
                                        .w(ui_length(26.0))
                                        .h(ui_length(26.0))
                                        .rounded_md()
                                        .bg(with_opacity(p.accent, 0.16))
                                        .border_1()
                                        .border_color(with_opacity(p.accent, 0.34))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(svg_icon("icons/layers.svg", 13., p.accent)),
                                )
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(rgb(p.text))
                                        .child("导入编排蓝图 JSON"),
                                ),
                        )
                        .child(icon_button(
                            "close-import-modal",
                            "icons/x.svg",
                            "关闭",
                            true,
                            cx.listener(|this, _, w, cx| {
                                this.cancel_stack_import_modal(w, cx);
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
                                .gap_1()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(rgb(p.muted))
                                        .child("自定义名称（可选）"),
                                )
                                .child(modal.name_input.clone()),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_weight(gpui::FontWeight::MEDIUM)
                                                .text_color(rgb(p.muted))
                                                .child("蓝图 JSON（支持跨机按项目/入口名自动匹配）"),
                                        )
                                        .child(secondary_button(
                                            "paste-blueprint-json",
                                            Some("icons/copy.svg"),
                                            "从剪贴板粘贴".into(),
                                            !modal.pending,
                                            cx.listener(|this, _, _, cx| {
                                                this.paste_blueprint_from_clipboard(cx);
                                            }),
                                        )),
                                )
                                .child(modal.json_input.clone()),
                        )
                        .when_some(preview, |body, res| match res {
                            Ok(resolved) => {
                                let has_unmatched = !resolved.unmatched_nodes.is_empty();
                                body.child(
                                    div()
                                        .p_3()
                                        .rounded_md()
                                        .bg(rgb(p.surface))
                                        .border_1()
                                        .border_color(if has_unmatched {
                                            with_opacity(p.warning, 0.45)
                                        } else {
                                            with_opacity(p.success, 0.45)
                                        })
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(rgb(p.text))
                                                .child(format!(
                                                    "预览：「{}」· 匹配 {} 个本地节点 · {} 条依赖 · {} 个环境变量",
                                                    resolved.name,
                                                    resolved.matched_nodes,
                                                    resolved.edges.len(),
                                                    resolved.env.len(),
                                                )),
                                        )
                                        .when(has_unmatched, |box_el| {
                                            box_el.child(
                                                div()
                                                    .text_size(ui_length(11.))
                                                    .text_color(rgb(p.warning))
                                                    .child(format!(
                                                        "本机未找到 {} 个节点（将跳过并忽略其关联连线）：{}",
                                                        resolved.unmatched_nodes.len(),
                                                        resolved.unmatched_nodes.join("、"),
                                                    )),
                                            )
                                        }),
                                )
                            }
                            Err(msg) => body.child(
                                div()
                                    .p_2p5()
                                    .rounded_md()
                                    .bg(with_opacity(p.danger, 0.12))
                                    .border_1()
                                    .border_color(with_opacity(p.danger, 0.36))
                                    .text_xs()
                                    .text_color(rgb(p.danger))
                                    .child(msg),
                            ),
                        })
                        .when_some(modal.error.clone(), |body, err| {
                            body.child(
                                div()
                                    .p_2p5()
                                    .rounded_md()
                                    .bg(with_opacity(p.danger, 0.12))
                                    .border_1()
                                    .border_color(with_opacity(p.danger, 0.36))
                                    .text_xs()
                                    .text_color(rgb(p.danger))
                                    .child(err),
                            )
                        }),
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
                            "cancel-import-json",
                            None,
                            "取消".into(),
                            !modal.pending,
                            cx.listener(|this, _, w, cx| {
                                this.cancel_stack_import_modal(w, cx);
                            }),
                        ))
                        .child(primary_button(
                            "confirm-import-json",
                            Some("icons/layers.svg"),
                            if modal.pending { "正在导入…" } else { "导入蓝图" }.into(),
                            can_submit,
                            cx.listener(|this, _, w, cx| {
                                this.submit_stack_import(w, cx);
                            }),
                        )),
                ),
        )
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_inline_env_preserves_semicolons_in_jdbc_urls_and_paths() {
        let vars = vec![
            StackEnvVar {
                key: "SPRING_DATASOURCE_URL".into(),
                value: "jdbc:mysql://127.0.0.1:3306/app?useSSL=false;serverTimezone=UTC".into(),
                enabled: true,
            },
            StackEnvVar {
                key: "API_PORT".into(),
                value: "8081".into(),
                enabled: true,
            },
        ];
        let formatted = format_node_inline_env(&vars);
        assert_eq!(
            formatted,
            r#"SPRING_DATASOURCE_URL="jdbc:mysql://127.0.0.1:3306/app?useSSL=false;serverTimezone=UTC"; API_PORT=8081"#
        );
        assert_eq!(parse_node_inline_env(&formatted), vars);

        // Unquoted Windows-style semicolon path followed by another KEY=VALUE entry
        let win_parsed =
            parse_node_inline_env(r"EXTRA_PATH=C:\Tools\bin;D:\Sdk\bin; APP_MODE=staging");
        assert_eq!(
            win_parsed,
            vec![
                StackEnvVar {
                    key: "EXTRA_PATH".into(),
                    value: r"C:\Tools\bin;D:\Sdk\bin".into(),
                    enabled: true,
                },
                StackEnvVar {
                    key: "APP_MODE".into(),
                    value: "staging".into(),
                    enabled: true,
                },
            ]
        );
    }
}
