use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
};

use gpui::{
    Context, Entity, FocusHandle, Hsla, MouseButton, Pixels, Point, SharedString, Subscription,
    Window, div, hsla, point, prelude::*, px, rgb, rgba,
};
use crate::{
    OrchestrationSnapshot, ReadinessProbe, Stack, StackActionReport, StackEnvVar, StackItemInput,
    compute_layers, resolve_env_interpolation,
};

use super::{
    QuakerApp, Tab, TabPrev, navigate_modal,
    stacks_blueprint::{
        BlueprintDragState, BlueprintPanState, BlueprintWireDraft, StackExportModal,
        StackImportModal, StackNodeConfigModal, StackViewTab, stack_to_item_inputs,
    },
};
use perch_ui::{
    InputChanged, TextInput,
    motion::{
        DURATION_FAST, DURATION_STANDARD, animated_collapse, animated_colors, animated_enter,
        animated_presence, ease_out_cubic, lerp_px, pulse_dot, rotating_chevron,
    },
};
use crate::gui::{
    components::{
        danger_button, empty_state, icon_button, kind_badge, primary_button, save_button,
        secondary_button, section_card_header, segmented_bar, segmented_pill_item, segmented_tab,
        svg_icon, waldo_hero_card_with_glow,
    },
    state::SidebarTab,
    theme::{
        is_active_status, palette, project_color, project_initials, status_indicator_color,
        status_label, ui_length, with_opacity,
    },
};

pub(super) struct StackEnvDraftRow {
    pub(super) key: Entity<TextInput>,
    pub(super) value: Entity<TextInput>,
    pub(super) enabled: bool,
    _subs: Vec<Subscription>,
}

pub(super) struct StackEnvDraft {
    pub(super) rows: Vec<StackEnvDraftRow>,
    pub(super) dirty: bool,
}

pub(super) struct StackEditorModal {
    pub(super) editing_stack_id: Option<String>,
    pub(super) name_input: Entity<TextInput>,
    pub(super) desc_input: Entity<TextInput>,
    /// Ordered list of `(project_id, config_id, enabled)` currently selected for this stack.
    pub(super) items: Vec<(String, String, bool)>,
    pub(super) focus: FocusHandle,
    pub(super) previous_focus: Option<FocusHandle>,
    pub(super) pending: bool,
    pub(super) error: Option<String>,
}

pub(super) struct StackDeleteModal {
    pub(super) stack_id: String,
    pub(super) stack_name: String,
    pub(super) focus: FocusHandle,
    pub(super) previous_focus: Option<FocusHandle>,
    pub(super) pending: bool,
    pub(super) error: Option<String>,
}

pub(super) struct StacksUiState {
    pub(super) stacks: Vec<Stack>,
    pub(super) collapsed_stacks: HashSet<String>,
    pub(super) selected_stack_id: Option<String>,
    pub(super) active_stack_context_id: Option<String>,
    pub(super) env_drafts: HashMap<String, StackEnvDraft>,
    pub(super) busy_stacks: HashSet<String>,
    pub(super) editor_modal: Option<StackEditorModal>,
    pub(super) delete_modal: Option<StackDeleteModal>,
    pub(super) last_delete_name: std::cell::RefCell<String>,
    pub(super) view_tab: StackViewTab,
    pub(super) orchestration_snapshots: HashMap<String, OrchestrationSnapshot>,
    pub(super) bp_pan: (f32, f32),
    pub(super) bp_pan_drag: Option<BlueprintPanState>,
    pub(super) bp_node_drag: Option<BlueprintDragState>,
    pub(super) bp_wire_draft: Option<BlueprintWireDraft>,
    pub(super) bp_canvas_origin: Point<Pixels>,
    pub(super) bp_pos_overrides: HashMap<String, HashMap<String, (f32, f32)>>,
    pub(super) node_config_modal: Option<StackNodeConfigModal>,
    pub(super) export_modal: Option<StackExportModal>,
    pub(super) import_modal: Option<StackImportModal>,
    pub(super) orch_poll_tasks: HashMap<String, gpui::Task<()>>,
}

impl Default for StacksUiState {
    fn default() -> Self {
        Self {
            stacks: Vec::new(),
            collapsed_stacks: HashSet::new(),
            selected_stack_id: None,
            active_stack_context_id: None,
            env_drafts: HashMap::new(),
            busy_stacks: HashSet::new(),
            editor_modal: None,
            delete_modal: None,
            last_delete_name: std::cell::RefCell::new(String::new()),
            view_tab: StackViewTab::Blueprint,
            orchestration_snapshots: HashMap::new(),
            bp_pan: (16.0, 14.0),
            bp_pan_drag: None,
            bp_node_drag: None,
            bp_wire_draft: None,
            bp_canvas_origin: point(px(0.0), px(0.0)),
            bp_pos_overrides: HashMap::new(),
            node_config_modal: None,
            export_modal: None,
            import_modal: None,
            orch_poll_tasks: HashMap::new(),
        }
    }
}

/// Parses `.env` / `KEY=VALUE` / `export KEY="VALUE"` lines into `(key, value)` pairs.
pub(super) fn parse_dotenv_lines(raw: &str) -> Vec<(String, String)> {
    let mut parsed = Vec::new();
    for line in raw.lines() {
        let mut trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("export ") {
            trimmed = rest.trim_start();
        }
        let Some((key_raw, val_raw)) = trimmed.split_once('=') else {
            continue;
        };
        let key = key_raw.trim();
        if key.is_empty()
            || key.contains(['=', '\0', '\r', '\n'])
            || key.chars().any(char::is_whitespace)
        {
            continue;
        }
        let mut val = val_raw.trim();
        if val.len() >= 2
            && ((val.starts_with('"') && val.ends_with('"'))
                || (val.starts_with('\'') && val.ends_with('\'')))
        {
            val = &val[1..val.len() - 1];
        }
        if val.contains('\0') {
            continue;
        }
        parsed.push((key.to_owned(), val.to_owned()));
    }
    parsed
}

fn config_env_value<'a>(env_entries: &'a [String], key: &str) -> Option<&'a str> {
    env_entries.iter().rev().find_map(|entry| {
        let (k, v) = entry.split_once('=')?;
        (k.trim() == key).then_some(v)
    })
}

fn summarize_stack_report(stack_name: &str, report: &StackActionReport, verb: &str) -> (bool, String) {
    let mut succeeded = 0usize;
    let mut already = 0usize;
    let mut skipped = 0usize;
    let mut failed = 0usize;
    let mut first_error = None;
    for item in &report.results {
        match item.action.as_str() {
            "started" | "stopped" => succeeded += 1,
            "already_running" | "not_running" => already += 1,
            "skipped" => skipped += 1,
            _ => {
                failed += 1;
                if first_error.is_none() {
                    first_error = item.error.clone();
                }
            }
        }
    }
    if failed > 0 {
        let detail = first_error
            .map(|msg| format!("（{msg}）"))
            .unwrap_or_default();
        (
            true,
            format!("编排组「{stack_name}」{verb}：成功 {succeeded} 个，失败 {failed} 个{detail}"),
        )
    } else if already > 0 && succeeded == 0 {
        (false, format!("编排组「{stack_name}」无状态变化（{already} 个已处于目标状态）"))
    } else if already > 0 || skipped > 0 {
        (
            false,
            format!(
                "编排组「{stack_name}」已{verb} {succeeded} 个（跳过 {count} 个）",
                count = already + skipped
            ),
        )
    } else {
        (false, format!("编排组「{stack_name}」已{verb} {succeeded} 个项目"))
    }
}

impl QuakerApp {
    pub(super) fn set_sidebar_tab(&mut self, tab: SidebarTab, cx: &mut Context<Self>) {
        if self.sidebar_tab == tab {
            return;
        }
        self.sidebar_tab = tab;
        self.close_overlays();
        if tab == SidebarTab::Stacks {
            if self.stacks_ui.selected_stack_id.is_none() {
                self.stacks_ui.selected_stack_id =
                    self.stacks_ui.stacks.first().map(|s| s.id.clone());
            }
            if let Some(id) = self.stacks_ui.selected_stack_id.clone() {
                self.ensure_stack_env_draft(&id, cx);
                if self.stacks_ui.active_stack_context_id.as_deref() != Some(id.as_str()) {
                    self.selected_config_id = None;
                    self.selected_project_id = None;
                }
            }
        } else {
            self.stacks_ui.active_stack_context_id = None;
        }
        self.save_tree_state();
        cx.notify();
    }

    #[allow(dead_code)]
    pub(super) fn any_stack_has_active_run(&self) -> bool {
        self.stacks_ui
            .stacks
            .iter()
            .any(|stack| self.stack_active_count(stack) > 0)
    }

    pub(super) fn stack_active_count(&self, stack: &Stack) -> usize {
        stack
            .items
            .iter()
            .filter(|item| {
                self.configs.iter().any(|cfg| {
                    cfg.id == item.config_id
                        && cfg
                            .current_run
                            .as_ref()
                            .is_some_and(|run| is_active_status(&run.status))
                })
            })
            .count()
    }

    pub(super) fn stack_has_failed_run(&self, stack: &Stack) -> bool {
        if self
            .stacks_ui
            .orchestration_snapshots
            .get(&stack.id)
            .is_some_and(|snap| matches!(snap.phase.as_str(), "failed" | "rolled_back"))
        {
            return true;
        }
        stack.items.iter().any(|item| {
            self.configs.iter().any(|cfg| {
                cfg.id == item.config_id
                    && cfg
                        .current_run
                        .as_ref()
                        .is_some_and(|run| matches!(run.status.as_str(), "failed" | "unknown"))
            })
        })
    }

    pub(super) fn sync_stacks_after_refresh(&mut self, stacks: Vec<Stack>, cx: &mut Context<Self>) {
        self.stacks_ui.stacks = stacks;
        let valid_ids: HashSet<&str> = self
            .stacks_ui
            .stacks
            .iter()
            .map(|s| s.id.as_str())
            .collect();
        let prev_collapsed = self.stacks_ui.collapsed_stacks.len();
        self.stacks_ui
            .collapsed_stacks
            .retain(|id| valid_ids.contains(id.as_str()));
        if self.stacks_ui.collapsed_stacks.len() != prev_collapsed {
            self.save_tree_state();
        }
        self.stacks_ui
            .env_drafts
            .retain(|id, _| valid_ids.contains(id.as_str()));
        if self
            .stacks_ui
            .selected_stack_id
            .as_deref()
            .is_some_and(|id| !valid_ids.contains(id))
        {
            self.stacks_ui.selected_stack_id =
                self.stacks_ui.stacks.first().map(|s| s.id.clone());
        }
        if self
            .stacks_ui
            .active_stack_context_id
            .as_deref()
            .is_some_and(|id| !valid_ids.contains(id))
        {
            self.stacks_ui.active_stack_context_id = None;
        }
        if self.sidebar_tab == SidebarTab::Stacks && self.stacks_ui.selected_stack_id.is_none() {
            self.stacks_ui.selected_stack_id =
                self.stacks_ui.stacks.first().map(|s| s.id.clone());
        }
        let ids_to_refresh: Vec<String> = self
            .stacks_ui
            .stacks
            .iter()
            .filter(|s| {
                self.stacks_ui
                    .env_drafts
                    .get(&s.id)
                    .is_some_and(|draft| !draft.dirty)
            })
            .map(|s| s.id.clone())
            .collect();
        for id in ids_to_refresh {
            self.rebuild_stack_env_draft(&id, cx);
        }
        if let Some(id) = self.stacks_ui.selected_stack_id.clone() {
            self.ensure_stack_env_draft(&id, cx);
        }
    }

    pub(super) fn select_stack(&mut self, stack_id: String, cx: &mut Context<Self>) {
        self.stacks_ui.selected_stack_id = Some(stack_id.clone());
        self.stacks_ui.active_stack_context_id = None;
        self.selected_config_id = None;
        self.selected_project_id = None;
        self.ensure_stack_env_draft(&stack_id, cx);
        cx.notify();
    }

    pub(super) fn select_stack_member(
        &mut self,
        stack_id: String,
        config_id: String,
        cx: &mut Context<Self>,
    ) {
        self.stacks_ui.selected_stack_id = Some(stack_id.clone());
        self.stacks_ui.active_stack_context_id = Some(stack_id);
        self.select_config(config_id, cx);
    }

    pub(super) fn toggle_stack_collapse(&mut self, stack_id: String, cx: &mut Context<Self>) {
        if !self.stacks_ui.collapsed_stacks.remove(&stack_id) {
            self.stacks_ui.collapsed_stacks.insert(stack_id);
        }
        self.save_tree_state();
        cx.notify();
    }

    pub(super) fn expand_all_stacks(&mut self, cx: &mut Context<Self>) {
        self.stacks_ui.collapsed_stacks.clear();
        self.save_tree_state();
        cx.notify();
    }

    pub(super) fn collapse_all_stacks(&mut self, cx: &mut Context<Self>) {
        self.stacks_ui
            .collapsed_stacks
            .extend(self.stacks_ui.stacks.iter().map(|s| s.id.clone()));
        self.save_tree_state();
        cx.notify();
    }

    fn new_stack_env_row(
        &self,
        stack_id: &str,
        key: &str,
        value: &str,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> StackEnvDraftRow {
        let key_input = cx.new(|cx| TextInput::new(cx, key, "变量名，如 SPRING_PROFILES_ACTIVE"));
        let val_input = cx.new(|cx| TextInput::new(cx, value, "变量值"));
        let sid1 = stack_id.to_owned();
        let sub1 = cx.subscribe(&key_input, move |this, _, _: &InputChanged, cx| {
            if let Some(draft) = this.stacks_ui.env_drafts.get_mut(&sid1) {
                draft.dirty = true;
            }
            cx.notify();
        });
        let sid2 = stack_id.to_owned();
        let sub2 = cx.subscribe(&val_input, move |this, _, _: &InputChanged, cx| {
            if let Some(draft) = this.stacks_ui.env_drafts.get_mut(&sid2) {
                draft.dirty = true;
            }
            cx.notify();
        });
        StackEnvDraftRow {
            key: key_input,
            value: val_input,
            enabled,
            _subs: vec![sub1, sub2],
        }
    }

    pub(super) fn ensure_stack_env_draft(&mut self, stack_id: &str, cx: &mut Context<Self>) {
        if self.stacks_ui.env_drafts.contains_key(stack_id) {
            return;
        }
        self.rebuild_stack_env_draft(stack_id, cx);
    }

    fn rebuild_stack_env_draft(&mut self, stack_id: &str, cx: &mut Context<Self>) {
        let Some(env) = self
            .stacks_ui
            .stacks
            .iter()
            .find(|s| s.id == stack_id)
            .map(|s| s.env.clone())
        else {
            return;
        };
        let rows = env
            .into_iter()
            .map(|entry| {
                self.new_stack_env_row(stack_id, &entry.key, &entry.value, entry.enabled, cx)
            })
            .collect();
        self.stacks_ui
            .env_drafts
            .insert(stack_id.to_owned(), StackEnvDraft { rows, dirty: false });
    }

    fn add_stack_env_row(&mut self, stack_id: &str, cx: &mut Context<Self>) {
        self.ensure_stack_env_draft(stack_id, cx);
        let row = self.new_stack_env_row(stack_id, "", "", true, cx);
        if let Some(draft) = self.stacks_ui.env_drafts.get_mut(stack_id) {
            draft.rows.push(row);
            draft.dirty = true;
        }
        cx.notify();
    }

    fn paste_stack_env_from_clipboard(&mut self, stack_id: &str, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            self.set_warning("剪贴板中没有文本内容", cx);
            return;
        };
        let parsed = parse_dotenv_lines(&text);
        if parsed.is_empty() {
            self.set_warning("未在剪贴板中识别到有效的 KEY=VALUE 环境变量行", cx);
            return;
        }
        self.ensure_stack_env_draft(stack_id, cx);
        let count = parsed.len();
        for (key, value) in parsed {
            let existing_idx = self.stacks_ui.env_drafts.get(stack_id).and_then(|draft| {
                draft
                    .rows
                    .iter()
                    .position(|row| row.key.read(cx).text().trim() == key)
            });
            if let Some(idx) = existing_idx {
                if let Some(draft) = self.stacks_ui.env_drafts.get_mut(stack_id) {
                    draft.rows[idx].enabled = true;
                    let val_entity = draft.rows[idx].value.clone();
                    draft.dirty = true;
                    val_entity.update(cx, |input, cx| input.set_text(&value, cx));
                }
            } else {
                let row = self.new_stack_env_row(stack_id, &key, &value, true, cx);
                if let Some(draft) = self.stacks_ui.env_drafts.get_mut(stack_id) {
                    draft.rows.push(row);
                    draft.dirty = true;
                }
            }
        }
        self.set_notice(format!("已从剪贴板解析并合入 {count} 项环境变量，请点击「保存」生效"), cx);
        cx.notify();
    }

    fn save_stack_env(&mut self, stack_id: String, cx: &mut Context<Self>) {
        if self.stacks_ui.busy_stacks.contains(&stack_id) {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        let Some(draft) = self.stacks_ui.env_drafts.get(&stack_id) else {
            return;
        };
        let mut env = Vec::new();
        for row in &draft.rows {
            let key = row.key.read(cx).text().trim().to_owned();
            let value = row.value.read(cx).text();
            if key.is_empty() && value.trim().is_empty() {
                continue;
            }
            env.push(StackEnvVar {
                key,
                value,
                enabled: row.enabled,
            });
        }
        self.stacks_ui.busy_stacks.insert(stack_id.clone());
        self.start_orchestration_polling(stack_id.clone(), cx);
        cx.notify();
        let sid = stack_id.clone();
        let task = cx
            .background_executor()
            .spawn(async move { client.update_stack(sid, None, None, None, Some(env), None, None) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.stacks_ui.busy_stacks.remove(&stack_id);
                match result {
                    Ok(updated) => {
                        this.connected = true;
                        if let Some(slot) = this
                            .stacks_ui
                            .stacks
                            .iter_mut()
                            .find(|s| s.id == updated.id)
                        {
                            *slot = updated.clone();
                        }
                        this.rebuild_stack_env_draft(&stack_id, cx);
                        this.set_notice(format!("已保存编排组「{}」环境变量", updated.name), cx);
                        this.refresh_quiet(cx);
                    }
                    Err(error) => this.set_error(error, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    #[allow(dead_code)]
    fn update_stack_items(
        &mut self,
        stack_id: String,
        items: Vec<StackItemInput>,
        cx: &mut Context<Self>,
    ) {
        if self.stacks_ui.busy_stacks.contains(&stack_id) {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        self.stacks_ui.busy_stacks.insert(stack_id.clone());
        self.start_orchestration_polling(stack_id.clone(), cx);
        cx.notify();
        let sid = stack_id.clone();
        let task = cx
            .background_executor()
            .spawn(async move { client.update_stack(sid, None, None, Some(items), None, None, None) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.stacks_ui.busy_stacks.remove(&stack_id);
                match result {
                    Ok(updated) => {
                        this.connected = true;
                        if let Some(slot) = this
                            .stacks_ui
                            .stacks
                            .iter_mut()
                            .find(|s| s.id == updated.id)
                        {
                            *slot = updated;
                        }
                        this.refresh_quiet(cx);
                    }
                    Err(error) => this.set_error(error, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn run_stack_action(
        &mut self,
        stack_id: String,
        action: &'static str,
        cx: &mut Context<Self>,
    ) {
        if self.stacks_ui.busy_stacks.contains(&stack_id) {
            return;
        }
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
        self.stacks_ui.busy_stacks.insert(stack_id.clone());
        self.start_orchestration_polling(stack_id.clone(), cx);
        cx.notify();
        let sid = stack_id.clone();
        let task = cx.background_executor().spawn(async move {
            match action {
                "start" => client.start_stack(&sid),
                "restart" => client.restart_stack(&sid),
                _ => client.stop_stack(&sid),
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.stacks_ui.busy_stacks.remove(&stack_id);
                match result {
                    Ok(report) => {
                        this.connected = true;
                        let verb = match action {
                            "start" => "启动",
                            "restart" => "重启",
                            _ => "停止",
                        };
                        let (is_warn, msg) = summarize_stack_report(&stack_name, &report, verb);
                        if is_warn {
                            this.set_warning(msg, cx);
                        } else {
                            this.set_notice(msg, cx);
                        }
                        this.refresh(cx);
                    }
                    Err(error) => this.set_error(error, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn open_stack_editor(
        &mut self,
        editing_stack_id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.stacks_ui.editor_modal.is_some() {
            return;
        }
        self.close_overlays();
        let existing = editing_stack_id
            .as_deref()
            .and_then(|id| self.stacks_ui.stacks.iter().find(|s| s.id == id))
            .cloned();
        let name_val = existing
            .as_ref()
            .map(|s| s.name.as_str())
            .unwrap_or("");
        let desc_val = existing
            .as_ref()
            .map(|s| s.description.as_str())
            .unwrap_or("");
        let items: Vec<(String, String, bool)> = existing
            .as_ref()
            .map(|s| {
                s.items
                    .iter()
                    .map(|item| (item.project_id.clone(), item.config_id.clone(), item.enabled))
                    .collect()
            })
            .unwrap_or_default();
        let name_input = cx.new(|cx| TextInput::new(cx, name_val, "例如：订单全栈本地联调"));
        let desc_input =
            cx.new(|cx| TextInput::new(cx, desc_val, "可选备注，例如：网关 + 后端 + 管理台"));
        let focus = cx.focus_handle();
        let previous_focus = window.focused(cx);
        window.focus(&focus);
        self.stacks_ui.editor_modal = Some(StackEditorModal {
            editing_stack_id,
            name_input,
            desc_input,
            items,
            focus,
            previous_focus,
            pending: false,
            error: None,
        });
        cx.notify();
    }

    pub(super) fn cancel_stack_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .stacks_ui
            .editor_modal
            .as_ref()
            .is_some_and(|m| !m.pending)
            && let Some(modal) = self.stacks_ui.editor_modal.take()
        {
            if self.close_prompt.is_none() {
                window.focus(modal.previous_focus.as_ref().unwrap_or(&self.tree_focus));
            }
            cx.notify();
        }
    }

    fn submit_stack_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            if let Some(modal) = self.stacks_ui.editor_modal.as_mut() {
                modal.error = Some("请先连接 Quaker 后台".into());
                cx.notify();
            }
            return;
        };
        let Some(modal) = self.stacks_ui.editor_modal.as_mut() else {
            return;
        };
        if modal.pending {
            return;
        }
        let name = modal.name_input.read(cx).text().trim().to_owned();
        let description = modal.desc_input.read(cx).text().trim().to_owned();
        if name.is_empty() {
            modal.error = Some("请输入编排组名称".into());
            cx.notify();
            return;
        }
        let existing_items: HashMap<String, crate::StackItem> = modal
            .editing_stack_id
            .as_deref()
            .and_then(|id| self.stacks_ui.stacks.iter().find(|s| s.id == id))
            .map(|s| {
                s.items
                    .iter()
                    .map(|it| (it.config_id.clone(), it.clone()))
                    .collect()
            })
            .unwrap_or_default();
        let items: Vec<StackItemInput> = modal
            .items
            .iter()
            .map(|(_, config_id, enabled)| {
                let prev = existing_items.get(config_id);
                StackItemInput {
                    config_id: config_id.clone(),
                    enabled: *enabled,
                    probe: prev.map(|p| p.probe.clone()).unwrap_or_default(),
                    env: prev.map(|p| p.env.clone()).unwrap_or_default(),
                    pos_x: prev.and_then(|p| p.pos_x),
                    pos_y: prev.and_then(|p| p.pos_y),
                }
            })
            .collect();
        let editing_id = modal.editing_stack_id.clone();
        modal.pending = true;
        modal.error = None;
        cx.notify();

        let task = cx.background_executor().spawn(async move {
            if let Some(stack_id) = editing_id {
                client.update_stack(
                    stack_id,
                    Some(name),
                    Some(description),
                    Some(items),
                    None,
                    None,
                    None,
                )
            } else {
                client.create_stack(name, description, items, Vec::new())
            }
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = task.await;
            let _ = cx.update(|window, cx| {
                let _ = view.update(cx, |this, cx| match result {
                    Ok(saved) => {
                        let is_new = this
                            .stacks_ui
                            .editor_modal
                            .as_ref()
                            .is_some_and(|m| m.editing_stack_id.is_none());
                        if let Some(modal) = this.stacks_ui.editor_modal.as_mut() {
                            modal.pending = false;
                        }
                        this.cancel_stack_editor(window, cx);
                        this.connected = true;
                        this.sidebar_tab = SidebarTab::Stacks;
                        this.stacks_ui.selected_stack_id = Some(saved.id.clone());
                        this.stacks_ui.active_stack_context_id = None;
                        this.selected_config_id = None;
                        this.selected_project_id = None;
                        if let Some(slot) = this
                            .stacks_ui
                            .stacks
                            .iter_mut()
                            .find(|s| s.id == saved.id)
                        {
                            *slot = saved.clone();
                        } else {
                            this.stacks_ui.stacks.push(saved.clone());
                        }
                        this.ensure_stack_env_draft(&saved.id, cx);
                        this.save_tree_state();
                        this.set_notice(
                            if is_new {
                                format!("已创建编排组「{}」", saved.name)
                            } else {
                                format!("已更新编排组「{}」", saved.name)
                            },
                            cx,
                        );
                        this.refresh_quiet(cx);
                    }
                    Err(error) => {
                        if let Some(modal) = this.stacks_ui.editor_modal.as_mut() {
                            modal.pending = false;
                            modal.error = Some(error.message);
                        }
                        cx.notify();
                    }
                });
            });
        })
        .detach();
    }

    pub(super) fn request_stack_deletion(
        &mut self,
        stack_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.stacks_ui.delete_modal.is_some() {
            return;
        }
        let Some(stack_name) = self
            .stacks_ui
            .stacks
            .iter()
            .find(|s| s.id == stack_id)
            .map(|s| s.name.clone())
        else {
            return;
        };
        self.close_overlays();
        let focus = cx.focus_handle();
        let previous_focus = window.focused(cx);
        window.focus(&focus);
        self.stacks_ui.delete_modal = Some(StackDeleteModal {
            stack_id,
            stack_name,
            focus,
            previous_focus,
            pending: false,
            error: None,
        });
        cx.notify();
    }

    pub(super) fn cancel_stack_deletion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .stacks_ui
            .delete_modal
            .as_ref()
            .is_some_and(|m| !m.pending)
            && let Some(modal) = self.stacks_ui.delete_modal.take()
        {
            if self.close_prompt.is_none() {
                window.focus(modal.previous_focus.as_ref().unwrap_or(&self.tree_focus));
            }
            cx.notify();
        }
    }

    fn confirm_stack_deletion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let Some(modal) = self.stacks_ui.delete_modal.as_mut() else {
            return;
        };
        if modal.pending {
            return;
        }
        let stack_id = modal.stack_id.clone();
        let stack_name = modal.stack_name.clone();
        modal.pending = true;
        modal.error = None;
        cx.notify();

        let task = cx.background_executor().spawn({
            let stack_id = stack_id.clone();
            async move { client.delete_stack(&stack_id) }
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = task.await;
            let _ = cx.update(|window, cx| {
                let _ = view.update(cx, |this, cx| match result {
                    Ok(()) => {
                        if let Some(modal) = this.stacks_ui.delete_modal.as_mut() {
                            modal.pending = false;
                        }
                        this.cancel_stack_deletion(window, cx);
                        this.stacks_ui.stacks.retain(|s| s.id != stack_id);
                        this.stacks_ui.env_drafts.remove(&stack_id);
                        if this.stacks_ui.selected_stack_id.as_deref() == Some(stack_id.as_str()) {
                            this.stacks_ui.selected_stack_id =
                                this.stacks_ui.stacks.first().map(|s| s.id.clone());
                        }
                        if this.stacks_ui.active_stack_context_id.as_deref()
                            == Some(stack_id.as_str())
                        {
                            this.stacks_ui.active_stack_context_id = None;
                        }
                        this.set_notice(format!("已删除编排组「{stack_name}」"), cx);
                        this.refresh_quiet(cx);
                    }
                    Err(error) => {
                        if let Some(modal) = this.stacks_ui.delete_modal.as_mut() {
                            modal.pending = false;
                            modal.error = Some(error.message);
                        }
                        cx.notify();
                    }
                });
            });
        })
        .detach();
    }

    pub(super) fn render_stacks_sidebar_list(
        &self,
        query: &str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let status_filter = self.sidebar_status_filter;
        let filtered: Vec<&Stack> = self
            .stacks_ui
            .stacks
            .iter()
            .filter(|stack| {
                let status_ok = match status_filter {
                    super::SidebarStatusFilter::All => true,
                    super::SidebarStatusFilter::Running => self.stack_active_count(stack) > 0,
                    super::SidebarStatusFilter::Failed => self.stack_has_failed_run(stack),
                };
                status_ok
                    && (query.is_empty()
                        || stack.name.to_lowercase().contains(query)
                        || stack.description.to_lowercase().contains(query)
                        || stack.items.iter().any(|item| {
                            item.project_name.to_lowercase().contains(query)
                                || item.target_name.to_lowercase().contains(query)
                        }))
            })
            .collect();

        div()
            .id("stacks-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px_1p5()
            .py_2()
            .when(self.stacks_ui.stacks.is_empty(), |container| {
                container.child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_3()
                        .child(empty_state(
                            "icons/layers.svg",
                            "暂无编排组",
                            "可将分散在各仓库的前后端项目编排到一组，统一覆盖环境变量并一键启动。",
                        ))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(primary_button(
                                    "sidebar-empty-new-stack",
                                    Some("icons/plus.svg"),
                                    "新建编排组".into(),
                                    true,
                                    cx.listener(|this, _, window, cx| {
                                        this.open_stack_editor(None, window, cx);
                                    }),
                                ))
                                .child(secondary_button(
                                    "sidebar-empty-import-stack",
                                    Some("icons/layers.svg"),
                                    "导入蓝图".into(),
                                    true,
                                    cx.listener(|this, _, window, cx| {
                                        this.open_stack_import_modal(window, cx);
                                    }),
                                )),
                        ),
                )
            })
            .when(!self.stacks_ui.stacks.is_empty() && filtered.is_empty(), |container| {
                container.child(empty_state(
                    "icons/search.svg",
                    "无匹配编排组",
                    "尝试更改搜索词，或清空过滤条件。",
                ))
            })
            .children(filtered.into_iter().map(|stack| {
                self.render_stack_sidebar_node(stack, query, cx)
            }))
    }

    fn render_stack_sidebar_node(
        &self,
        stack: &Stack,
        query: &str,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let c = palette();
        let stack_id = stack.id.clone();
        let collapsed = self.stacks_ui.collapsed_stacks.contains(&stack.id)
            && !self.has_active_sidebar_filter(query);
        let selected = self.stacks_ui.selected_stack_id.as_deref() == Some(stack.id.as_str())
            && self.selected_config_id.is_none();
        let has_selected_child =
            self.stacks_ui.active_stack_context_id.as_deref() == Some(stack.id.as_str())
                && self.selected_config_id.is_some();
        let enabled_count = stack.items.iter().filter(|i| i.enabled).count();
        let active_count = self.stack_active_count(stack);
        let env_count = stack
            .env
            .iter()
            .filter(|e| e.enabled && !e.key.trim().is_empty())
            .count();
        let layers = compute_layers(stack);
        let max_layers = if stack.items.is_empty() {
            0
        } else {
            layers.values().copied().max().unwrap_or(0) + 1
        };
        let all_active = enabled_count > 0 && active_count >= enabled_count;
        let busy = self.stacks_ui.busy_stacks.contains(&stack.id);

        let (cap_bg, cap_border, cap_bar, _) = c.nav_capsule_colors();
        let is_stack_highlighted = selected || has_selected_child;
        let target_bg = if selected {
            rgb(cap_bg).into()
        } else if has_selected_child {
            with_opacity(c.accent, 0.08)
        } else {
            hsla(0., 0., 0., 0.)
        };
        let target_border = if selected {
            rgb(cap_border).into()
        } else if has_selected_child {
            with_opacity(c.accent, 0.28)
        } else {
            rgb(c.border_subtle).into()
        };

        let sid_select = stack_id.clone();
        let on_select = Rc::new(cx.listener(move |this, _, _, cx| {
            this.select_stack(sid_select.clone(), cx);
        }));
        let sid_toggle = stack_id.clone();
        let on_toggle = Rc::new(cx.listener(move |this, _, _, cx| {
            this.toggle_stack_collapse(sid_toggle.clone(), cx);
            cx.stop_propagation();
        }));
        let sid_action = stack_id.clone();
        let on_quick_action = Rc::new(cx.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            this.run_stack_action(
                sid_action.clone(),
                if all_active { "stop" } else { "start" },
                cx,
            );
        }));
        let stack_name = stack.name.clone();
        let sid_row = stack_id.clone();

        let members_list = div()
            .mt_2()
            .pt_1p5()
            .border_t_1()
            .border_color(rgb(c.border_subtle))
            .flex()
            .flex_col()
            .gap_0p5()
            .children(stack.items.iter().map(|item| {
                let cfg = self.configs.iter().find(|c| c.id == item.config_id);
                let is_selected = self.stacks_ui.active_stack_context_id.as_deref()
                    == Some(stack.id.as_str())
                    && self.selected_config_id.as_deref() == Some(item.config_id.as_str());
                let status_color = cfg
                    .and_then(|c| c.current_run.as_ref())
                    .map(|r| status_indicator_color(&r.status))
                    .unwrap_or(c.subtle_text);
                let active = cfg
                    .and_then(|c| c.current_run.as_ref())
                    .is_some_and(|r| is_active_status(&r.status));
                let sid = stack.id.clone();
                let cid = item.config_id.clone();
                div()
                    .id(SharedString::from(format!(
                        "stack-member-{}-{}",
                        stack.id, item.config_id
                    )))
                    .h(ui_length(26.))
                    .px_1p5()
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded(ui_length(6.))
                    .cursor_pointer()
                    .when(!item.enabled, |el| el.opacity(0.5))
                    .bg(if is_selected {
                        rgb(c.elevated).into()
                    } else {
                        hsla(0., 0., 0., 0.)
                    })
                    .hover(move |style| {
                        style.bg(if is_selected {
                            rgb(c.elevated)
                        } else {
                            rgb(c.surface)
                        })
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.select_stack_member(sid.clone(), cid.clone(), cx);
                    }))
                    .child(pulse_dot(
                        SharedString::from(format!(
                            "stack-member-dot-{}-{}",
                            stack.id, item.config_id
                        )),
                        status_color,
                        active,
                        6.,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .text_color(rgb(if is_selected { c.text } else { c.muted }))
                            .truncate()
                            .child(item.project_name.clone()),
                    )
                    .child(kind_badge(&item.kind))
            }));
        let members_slot = Rc::new(std::cell::RefCell::new(Some(members_list)));
        let show_members = !collapsed && !stack.items.is_empty();

        div()
            .flex()
            .flex_col()
            .mb_2()
            .child(animated_colors(
                SharedString::from(format!("stack-row-anim-{stack_id}")),
                [target_bg, target_border],
                DURATION_FAST,
                ease_out_cubic,
                move |[card_bg, card_border]| {
                    let on_select = Rc::clone(&on_select);
                    let on_toggle = Rc::clone(&on_toggle);
                    let on_quick_action = Rc::clone(&on_quick_action);
                    let members_slot = Rc::clone(&members_slot);
                    let stack_name = stack_name.clone();
                    let sid_row = sid_row.clone();
                    div()
                        .id(SharedString::from(format!("stack-row-{sid_row}")))
                        .p_2p5()
                        .flex()
                        .flex_col()
                        .rounded(ui_length(10.))
                        .border_1()
                        .border_color(card_border)
                        .bg(card_bg)
                        .cursor_pointer()
                        .hover(move |style| {
                            if selected || has_selected_child {
                                style.border_color(with_opacity(c.accent, 0.4))
                            } else {
                                style.bg(rgb(c.surface)).border_color(rgb(c.border))
                            }
                        })
                        .on_click(move |event, window, cx| on_select(event, window, cx))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .when(is_stack_highlighted, |row| {
                                    row.child(
                                        div()
                                            .w(px(3.))
                                            .h(ui_length(16.))
                                            .rounded_full()
                                            .flex_none()
                                            .bg(rgb(cap_bar)),
                                    )
                                })
                                .child(
                                    div()
                                        .id(SharedString::from(format!("toggle-stack-{sid_row}")))
                                        .w(ui_length(18.))
                                        .h(ui_length(18.))
                                        .flex_none()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded_sm()
                                        .cursor_pointer()
                                        .hover(move |style| style.bg(with_opacity(c.text, 0.08)))
                                        .on_click(move |event, window, cx| {
                                            on_toggle(event, window, cx)
                                        })
                                        .child(rotating_chevron(
                                            SharedString::from(format!(
                                                "stack-chevron-{sid_row}"
                                            )),
                                            !collapsed,
                                            11.,
                                            c.subtle_text,
                                        )),
                                )
                                .child(svg_icon("icons/layers.svg", 13., c.accent))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_xs()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(rgb(c.text))
                                        .truncate()
                                        .child(stack_name),
                                )
                                .when(active_count > 0, |row| {
                                    row.child(pulse_dot(
                                        SharedString::from(format!("stack-active-dot-{sid_row}")),
                                        c.success_bright,
                                        true,
                                        6.,
                                    ))
                                })
                                .child(icon_button(
                                    SharedString::from(format!("stack-quick-action-{sid_row}")),
                                    if all_active {
                                        "icons/stop.svg"
                                    } else {
                                        "icons/play.svg"
                                    },
                                    if all_active {
                                        "逆序停止"
                                    } else {
                                        "一键启动"
                                    },
                                    !busy && (all_active || enabled_count > 0),
                                    move |event, window, cx| on_quick_action(event, window, cx),
                                )),
                        )
                        .child(
                            div()
                                .mt_0p5()
                                .pl_5()
                                .text_size(ui_length(10.5))
                                .text_color(rgb(c.subtle_text))
                                .truncate()
                                .child(if env_count > 0 {
                                    format!(
                                        "{active_count}/{enabled_count} 运行 · {max_layers} 层 · {env_count} ENV"
                                    )
                                } else {
                                    format!("{active_count}/{enabled_count} 运行 · {max_layers} 层")
                                }),
                        )
                        .child(animated_collapse(
                            SharedString::from(format!("stack-collapse-{sid_row}")),
                            show_members,
                            DURATION_FAST,
                            members_slot.borrow_mut().take().unwrap_or_else(div),
                        ))
                        .into_any_element()
                },
            ))
    }

    pub(super) fn render_stack_overview(&self, cx: &mut Context<Self>) -> gpui::Div {
        let c = palette();
        let Some(stack) = self
            .stacks_ui
            .selected_stack_id
            .as_deref()
            .and_then(|id| self.stacks_ui.stacks.iter().find(|s| s.id == id))
            .cloned()
        else {
            return div()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_3()
                        .child(empty_state(
                            "icons/layers.svg",
                            "选择一个编排组，或新建编排组",
                            "通过编排组关联任意已导入项目，配置统一环境变量并一键启动整套前后端服务。",
                        ))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(primary_button(
                                    "workspace-empty-new-stack",
                                    Some("icons/plus.svg"),
                                    "新建编排组".into(),
                                    true,
                                    cx.listener(|this, _, window, cx| {
                                        this.open_stack_editor(None, window, cx);
                                    }),
                                ))
                                .child(secondary_button(
                                    "workspace-empty-import-stack",
                                    Some("icons/layers.svg"),
                                    "导入蓝图".into(),
                                    true,
                                    cx.listener(|this, _, window, cx| {
                                        this.open_stack_import_modal(window, cx);
                                    }),
                                )),
                        ),
                );
        };

        let stack_id = stack.id.clone();
        let enabled_count = stack.items.iter().filter(|i| i.enabled).count();
        let active_count = self.stack_active_count(&stack);
        let all_active = enabled_count > 0 && active_count >= enabled_count;
        let busy = self.stacks_ui.busy_stacks.contains(&stack_id);
        let draft = self.stacks_ui.env_drafts.get(&stack_id);
        let env_dirty = draft.is_some_and(|d| d.dirty);
        let view_tab = self.stacks_ui.view_tab;
        let layers = compute_layers(&stack);
        let max_layers = if stack.items.is_empty() {
            0
        } else {
            layers.values().copied().max().unwrap_or(0) + 1
        };
        let orch_snap = self.stacks_ui.orchestration_snapshots.get(&stack_id).cloned();

        let sid_edit = stack_id.clone();
        let sid_delete = stack_id.clone();
        let sid_clone = stack_id.clone();
        let sid_export = stack_id.clone();
        let sid_start = stack_id.clone();
        let sid_restart = stack_id.clone();
        let sid_stop = stack_id.clone();
        let sid_cancel = stack_id.clone();
        let sid_add_env = stack_id.clone();
        let sid_paste_env = stack_id.clone();
        let sid_save_env = stack_id.clone();
        let sid_empty_add = stack_id.clone();

        // Failure policy segmented_bar (uses Quaker's native sliding capsule + whitespace_nowrap)
        let policies: [(&str, &'static str); 3] = [
            ("abort", "遇错中止"),
            ("continue", "继续分支"),
            ("rollback", "失败回滚"),
        ];
        let policy_idx = policies
            .iter()
            .position(|(code, _)| *code == stack.failure_policy)
            .unwrap_or(0);
        let policy_tabs = policies
            .iter()
            .map(|&(code, label)| {
                let sid_p = stack_id.clone();
                let code_owned = code.to_owned();
                segmented_tab(
                    SharedString::from(format!("policy-pill-{code}")),
                    label,
                    stack.failure_policy == code,
                    !busy,
                    24.,
                    cx.listener(move |this, _, _w, cx| {
                        if this.stacks_ui.busy_stacks.contains(&sid_p) {
                            return;
                        }
                        this.save_stack_blueprint(
                            sid_p.clone(),
                            None,
                            Some(code_owned.clone()),
                            None,
                            Some(format!("失败策略已切换为「{label}」")),
                            cx,
                        );
                    }),
                )
                .into_any_element()
            })
            .collect();
        let policy_pills = segmented_bar("stack-policy-bar", policy_idx, c.background, policy_tabs);

        // Live pipeline strip derived from theme tokens via with_opacity
        let pipeline_strip = orch_snap.and_then(|snap| {
            if snap.phase == "idle" {
                return None;
            }
            let is_live = matches!(snap.phase.as_str(), "running" | "stopping");
            let is_err = matches!(snap.phase.as_str(), "failed" | "cancelled" | "rolled_back");
            let accent_hex = if is_err {
                c.danger
            } else if snap.phase == "done" {
                c.success_bright
            } else {
                c.accent
            };
            let pct = if snap.total == 0 {
                0.0
            } else {
                ((snap.completed + snap.failed) as f32 / snap.total as f32).clamp(0.05, 1.0)
            };
            let sid_c = sid_cancel.clone();
            Some(
                div()
                    .flex_none()
                    .px_4()
                    .py_2()
                    .bg(with_opacity(accent_hex, 0.12))
                    .border_b_1()
                    .border_color(with_opacity(accent_hex, 0.35))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap_2p5()
                            .child(pulse_dot(
                                SharedString::from(format!("orch-dot-{stack_id}")),
                                accent_hex,
                                is_live,
                                7.,
                            ))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(rgb(c.text))
                                    .whitespace_nowrap()
                                    .child(snap.message.clone()),
                            )
                            .child(
                                div()
                                    .w(ui_length(140.))
                                    .h(px(6.0))
                                    .flex_none()
                                    .rounded_full()
                                    .bg(rgb(c.background))
                                    .border_1()
                                    .border_color(rgb(c.border_subtle))
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .h_full()
                                            .w(px(140.0 * pct))
                                            .bg(rgb(accent_hex)),
                                    ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(c.muted))
                                    .whitespace_nowrap()
                                    .child(format!(
                                        "{} / {} 完成{}",
                                        snap.completed,
                                        snap.total,
                                        if snap.failed > 0 {
                                            format!(" · {} 失败", snap.failed)
                                        } else {
                                            String::new()
                                        }
                                    )),
                            ),
                    )
                    .when(is_live, |row| {
                        row.child(danger_button(
                            "stack-cancel-orch",
                            "取消编排".into(),
                            true,
                            cx.listener(move |this, _, _w, cx| {
                                this.cancel_stack_orchestration(sid_c.clone(), cx);
                            }),
                        ))
                    }),
            )
        });

        let env_count = stack
            .env
            .iter()
            .filter(|e| e.enabled && !e.key.trim().is_empty())
            .count();
        // 2 Sub-Tabs bar (编排蓝图 / 环境变量) using Waldo gliding segmented_bar
        let view_tab_idx = usize::from(view_tab == StackViewTab::Env);
        let view_tabs = vec![
            segmented_pill_item(
                "stack-subtab-blueprint",
                "编排蓝图",
                view_tab == StackViewTab::Blueprint,
                None,
                25.,
                false,
                cx.listener(|this, _, _w, cx| {
                    this.stacks_ui.view_tab = StackViewTab::Blueprint;
                    cx.notify();
                }),
            )
            .into_any_element(),
            segmented_pill_item(
                "stack-subtab-env",
                "环境变量",
                view_tab == StackViewTab::Env,
                (env_count > 0).then(|| (env_count.to_string(), false)),
                25.,
                false,
                cx.listener(|this, _, _w, cx| {
                    this.stacks_ui.view_tab = StackViewTab::Env;
                    cx.notify();
                }),
            )
            .into_any_element(),
        ];

        let sub_tabs = div()
            .min_h(ui_length(46.))
            .flex_none()
            .px_4()
            .py_2()
            .bg(rgb(c.surface))
            .border_b_1()
            .border_color(rgb(c.border_subtle))
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_3()
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(segmented_bar(
                        "stack-view-tab-bar",
                        view_tab_idx,
                        c.background,
                        view_tabs,
                    ))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(c.subtle_text))
                                    .whitespace_nowrap()
                                    .child("失败策略"),
                            )
                            .child(policy_pills),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_size(ui_length(11.))
                            .text_color(rgb(c.subtle_text))
                            .whitespace_nowrap()
                            .child(if stack.edges.is_empty() {
                                format!("{} 节点", stack.items.len())
                            } else {
                                format!("{} 节点 · {} 依赖", stack.items.len(), stack.edges.len())
                            }),
                    )
                    .child(icon_button(
                        "stack-delete-btn",
                        "icons/trash.svg",
                        "删除编排组",
                        !busy,
                        cx.listener(move |this, _, window, cx| {
                            this.request_stack_deletion(sid_delete.clone(), window, cx);
                        }),
                    )),
            );

        // Compute live ${VAR} interpolation preview for Env tab
        let mut raw_env_map = std::collections::BTreeMap::new();
        if let Some(d) = draft {
            for row in &d.rows {
                if row.enabled {
                    let k = row.key.read(cx).text().trim().to_owned();
                    let v = row.value.read(cx).text();
                    if !k.is_empty() {
                        raw_env_map.insert(k, v);
                    }
                }
            }
        }
        let resolved_env_map = resolve_env_interpolation(&raw_env_map);

        let body_content = match view_tab {
            StackViewTab::Blueprint => {
                if stack.items.is_empty() {
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap_3()
                        .p_4()
                        .child(empty_state(
                            "icons/layers.svg",
                            "蓝图画布为空",
                            "点击下方按钮关联项目服务节点，即可在蓝图上连线编排启动顺序与就绪探针。",
                        ))
                        .child(primary_button(
                            "bp-empty-add-members",
                            Some("icons/plus.svg"),
                            "添加服务节点".into(),
                            !busy,
                            cx.listener(move |this, _, window, cx| {
                                this.open_stack_editor(Some(sid_empty_add.clone()), window, cx);
                            }),
                        ))
                        .into_any_element()
                } else {
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .child(self.render_stack_blueprint_canvas(&stack, cx))
                        .into_any_element()
                }
            }
            StackViewTab::Env => div()
                .id("stack-env-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p_4()
                .flex()
                .flex_col()
                .gap_4()
                .child(
                    div()
                        .rounded_lg()
                        .border_1()
                        .border_color(rgb(c.border))
                        .bg(rgb(c.surface))
                        .overflow_hidden()
                        .child(
                            section_card_header("icons/sliders.svg", "编排组环境变量覆盖")
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_1p5()
                                        .child(secondary_button(
                                            "stack-paste-env",
                                            Some("icons/copy.svg"),
                                            "批量粘贴 .env".into(),
                                            !busy,
                                            cx.listener(move |this, _, _, cx| {
                                                this.paste_stack_env_from_clipboard(
                                                    &sid_paste_env,
                                                    cx,
                                                );
                                            }),
                                        ))
                                        .child(secondary_button(
                                            "stack-add-env",
                                            Some("icons/plus.svg"),
                                            "添加变量".into(),
                                            !busy,
                                            cx.listener(move |this, _, _, cx| {
                                                this.add_stack_env_row(&sid_add_env, cx);
                                            }),
                                        ))
                                        .child(save_button(
                                            "stack-save-env",
                                            env_dirty,
                                            busy,
                                            !busy,
                                            cx.listener(move |this, _, _, cx| {
                                                this.save_stack_env(sid_save_env.clone(), cx);
                                            }),
                                        )),
                                ),
                        )
                        .child(
                            div()
                                .p_3()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(c.muted))
                                        .child("支持 ${VAR} 跨变量插值（如 VITE_API_PROXY=http://127.0.0.1:${GATEWAY_PORT}）；合并顺序：类型默认 → 项目级 → 启动入口 → 编排组全局 → 节点专属 ENV。"),
                                )
                                .when(
                                    draft.is_none_or(|d| d.rows.is_empty()),
                                    |box_el| {
                                        box_el.child(
                                            div()
                                                .p_3()
                                                .rounded_md()
                                                .bg(rgb(c.background))
                                                .border_1()
                                                .border_color(rgb(c.border_subtle))
                                                .text_xs()
                                                .text_color(rgb(c.muted))
                                                .child("暂无编排组环境变量，点击「添加变量」或「批量粘贴 .env」添加。"),
                                        )
                                    },
                                )
                                .when_some(draft, |box_el, draft| {
                                    box_el.children(draft.rows.iter().enumerate().map(
                                        |(idx, row)| {
                                            self.render_stack_env_row(
                                                &stack, idx, row, busy, cx,
                                            )
                                        },
                                    ))
                                }),
                        ),
                )
                .when(!resolved_env_map.is_empty(), |col| {
                    col.child(
                        div()
                            .rounded_lg()
                            .border_1()
                            .border_color(rgb(c.border))
                            .bg(rgb(c.surface))
                            .overflow_hidden()
                            .child(section_card_header("icons/check.svg", "${VAR} 实时插值解析预览"))
                            .child(
                                div()
                                    .p_3()
                                    .flex()
                                    .flex_col()
                                    .gap_1p5()
                                    .children(resolved_env_map.iter().map(|(k, v)| {
                                        let raw = raw_env_map.get(k).map(String::as_str).unwrap_or("");
                                        let changed = raw != v.as_str();
                                        div()
                                            .px_2p5()
                                            .py_1()
                                            .rounded_sm()
                                            .bg(rgb(c.background))
                                            .border_1()
                                            .border_color(rgb(c.border_subtle))
                                            .flex()
                                            .items_center()
                                            .gap_1p5()
                                            .font_family("monospace")
                                            .text_xs()
                                            .child(
                                                div()
                                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                                    .text_color(rgb(c.accent))
                                                    .child(k.clone()),
                                            )
                                            .child(div().text_color(rgb(c.subtle_text)).child("="))
                                            .child(
                                                div()
                                                    .text_color(rgb(c.success_bright))
                                                    .child(v.clone()),
                                            )
                                            .when(changed, |r| {
                                                r.child(
                                                    div()
                                                        .text_size(ui_length(10.5))
                                                        .text_color(rgb(c.subtle_text))
                                                        .child(format!("(原值: {raw})")),
                                                )
                                            })
                                    })),
                            ),
                    )
                })
                .into_any_element(),
        };

        let custom_desc = (!stack.description.trim().is_empty()).then(|| stack.description.clone());
        let stack_live = active_count > 0 || busy;
        let glow_time = stack_live.then(|| self.last_glow_time.get()).flatten();
        let body_slot = Rc::new(std::cell::RefCell::new(Some(body_content)));
        let subview_enter_id = SharedString::from(format!(
            "stack-subview-{}-{:?}",
            stack_id, view_tab
        ));

        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .px_4()
            .py_3p5()
            .gap_3()
            .flex()
            .flex_col()
            .child(
                div().flex_none().child(waldo_hero_card_with_glow(
                    glow_time,
                    stack_live,
                    div()
                        .px_4()
                        .py_3()
                        .flex()
                        .flex_col()
                        .gap_2p5()
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .justify_between()
                                .gap_3()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(ui_length(240.))
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child(
                                            div()
                                                .w_full()
                                                .min_w_0()
                                                .flex()
                                                .items_center()
                                                .gap_2()
                                                .child(
                                                    div()
                                                        .min_w_0()
                                                        .text_size(ui_length(18.))
                                                        .font_weight(gpui::FontWeight::BOLD)
                                                        .text_color(rgb(c.text))
                                                        .truncate()
                                                        .child(stack.name.clone()),
                                                )
                                                .child(
                                                    div()
                                                        .flex_none()
                                                        .h(ui_length(23.))
                                                        .px_2p5()
                                                        .rounded(ui_length(7.))
                                                        .bg(if active_count > 0 {
                                                            with_opacity(c.success, 0.12)
                                                        } else {
                                                            rgb(c.surface).into()
                                                        })
                                                        .border_1()
                                                        .border_color(if active_count > 0 {
                                                            with_opacity(c.success, 0.26)
                                                        } else {
                                                            rgb(c.border).into()
                                                        })
                                                        .flex()
                                                        .items_center()
                                                        .gap_1p5()
                                                        .text_size(ui_length(11.))
                                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                                        .text_color(rgb(if active_count > 0 {
                                                            c.success_bright
                                                        } else {
                                                            c.muted
                                                        }))
                                                        .whitespace_nowrap()
                                                        .child(pulse_dot(
                                                            SharedString::from(format!(
                                                                "stack-hdr-dot-{stack_id}"
                                                            )),
                                                            if active_count > 0 {
                                                                c.success_bright
                                                            } else {
                                                                c.subtle_text
                                                            },
                                                            active_count > 0 || busy,
                                                            6.,
                                                        ))
                                                        .child(format!(
                                                            "{active_count}/{enabled_count} 已就绪"
                                                        )),
                                                )
                                                .when(max_layers > 0, |row| {
                                                    row.child(
                                                        div()
                                                            .text_size(ui_length(11.5))
                                                            .text_color(rgb(c.muted))
                                                            .whitespace_nowrap()
                                                            .child(format!("· {max_layers} 层级")),
                                                    )
                                                }),
                                        )
                                        .when_some(custom_desc, |col, desc| {
                                            col.child(
                                                div()
                                                    .text_xs()
                                                    .text_color(rgb(c.muted))
                                                    .truncate()
                                                    .child(desc),
                                            )
                                        }),
                                )
                            .child(
                                div()
                                    .flex_none()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_1p5()
                                    .child(secondary_button(
                                        "stack-clone-btn",
                                        Some("icons/copy.svg"),
                                        "克隆".into(),
                                        !busy,
                                        cx.listener(move |this, _, _, cx| {
                                            this.clone_stack_action(sid_clone.clone(), cx);
                                        }),
                                    ))
                                    .child(secondary_button(
                                        "stack-import-btn",
                                        Some("icons/layers.svg"),
                                        "导入蓝图".into(),
                                        true,
                                        cx.listener(|this, _, window, cx| {
                                            this.open_stack_import_modal(window, cx);
                                        }),
                                    ))
                                    .child(secondary_button(
                                        "stack-export-btn",
                                        Some("icons/download.svg"),
                                        "导出 JSON".into(),
                                        true,
                                        cx.listener(move |this, _, window, cx| {
                                            this.open_stack_export_modal(
                                                sid_export.clone(),
                                                window,
                                                cx,
                                            );
                                        }),
                                    ))
                                    .child(secondary_button(
                                        "stack-edit-members",
                                        Some("icons/edit.svg"),
                                        "编辑".into(),
                                        !busy,
                                        cx.listener(move |this, _, window, cx| {
                                            this.open_stack_editor(
                                                Some(sid_edit.clone()),
                                                window,
                                                cx,
                                            );
                                        }),
                                    ))
                                    .when(active_count > 0, |row| {
                                        row.child(secondary_button(
                                            "stack-restart-all",
                                            Some("icons/refresh.svg"),
                                            "重启".into(),
                                            !busy && enabled_count > 0,
                                            cx.listener(move |this, _, _, cx| {
                                                this.run_stack_action(
                                                    sid_restart.clone(),
                                                    "restart",
                                                    cx,
                                                );
                                            }),
                                        ))
                                        .child(danger_button(
                                            "stack-stop-all",
                                            "逆序停止".into(),
                                            !busy,
                                            cx.listener(move |this, _, _, cx| {
                                                this.run_stack_action(sid_stop.clone(), "stop", cx);
                                            }),
                                        ))
                                    })
                                    .when(!all_active, |row| {
                                        row.child(primary_button(
                                            "stack-start-all",
                                            Some("icons/play.svg"),
                                            if busy {
                                                "编排中…".into()
                                            } else if active_count > 0 {
                                                format!(
                                                    "启动剩余 ({})",
                                                    enabled_count.saturating_sub(active_count)
                                                )
                                                .into()
                                            } else {
                                                format!("一键启动 ({enabled_count})").into()
                                            },
                                            !busy && enabled_count > 0,
                                            cx.listener(move |this, _, _, cx| {
                                                this.run_stack_action(
                                                    sid_start.clone(),
                                                    "start",
                                                    cx,
                                                );
                                            }),
                                        ))
                                    }),
                            ),
                    )
                    .when_some(pipeline_strip, |hero, strip| {
                        hero.child(strip.rounded(ui_length(9.)).border_1())
                    }),
                )),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .rounded(ui_length(15.))
                    .border_1()
                    .border_color(rgb(c.border))
                    .bg(rgb(c.surface))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .child(sub_tabs)
                    .child(animated_enter(
                        subview_enter_id,
                        DURATION_FAST,
                        ease_out_cubic,
                        move |delta| {
                            let inner = body_slot
                                .borrow_mut()
                                .take()
                                .unwrap_or_else(|| div().into_any_element());
                            div()
                                .flex_1()
                                .min_h_0()
                                .flex()
                                .flex_col()
                                .opacity(0.45 + 0.55 * delta)
                                .pt(lerp_px(3., 0., delta))
                                .child(inner)
                                .into_any_element()
                        },
                    )),
            )
    }

    #[allow(dead_code)]
    fn render_stack_member_row(
        &self,
        stack: &Stack,
        idx: usize,
        item: &crate::StackItem,
        active_stack_env_keys: &HashSet<String>,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let c = palette();
        let cfg = self.configs.iter().find(|c| c.id == item.config_id);
        let active_run = cfg.and_then(|c| c.current_run.as_ref());
        let status_color = active_run
            .map(|r| status_indicator_color(&r.status))
            .unwrap_or(c.subtle_text);
        let is_running = active_run.is_some_and(|r| is_active_status(&r.status));
        let status_text = active_run
            .map(|r| status_label(&r.status))
            .unwrap_or_else(|| "未启动".to_string());

        let override_count = cfg
            .map(|config| {
                active_stack_env_keys
                    .iter()
                    .filter(|key| config_env_value(&config.env, key).is_some())
                    .count()
            })
            .unwrap_or(0);
        let stale_env = active_run.is_some_and(|run| {
            is_active_status(&run.status)
                && (run.stack_id.as_deref() != Some(stack.id.as_str())
                    || run.env_fingerprint.as_deref() != Some(stack.env_fingerprint.as_str()))
        });

        let project_targets: Vec<(String, String)> = self
            .projects
            .iter()
            .find(|p| p.id == item.project_id)
            .map(|p| {
                p.targets
                    .iter()
                    .map(|t| (t.config_id.clone(), t.name.clone()))
                    .collect()
            })
            .unwrap_or_default();

        let toggle_items: Vec<StackItemInput> = {
            let mut list = stack_to_item_inputs(stack);
            if let Some(it) = list.get_mut(idx) {
                it.enabled = !it.enabled;
            }
            list
        };
        let sid_toggle = stack.id.clone();

        let move_up_items = (idx > 0).then(|| {
            let mut next = stack_to_item_inputs(stack);
            next.swap(idx - 1, idx);
            next
        });
        let move_down_items = (idx + 1 < stack.items.len()).then(|| {
            let mut next = stack_to_item_inputs(stack);
            next.swap(idx, idx + 1);
            next
        });

        let next_target_items = if project_targets.len() > 1 {
            let cur_pos = project_targets
                .iter()
                .position(|(cid, _)| cid == &item.config_id)
                .unwrap_or(0);
            let next_cid = project_targets[(cur_pos + 1) % project_targets.len()]
                .0
                .clone();
            let mut next = stack_to_item_inputs(stack);
            if let Some(it) = next.get_mut(idx) {
                it.config_id = next_cid;
                it.probe = ReadinessProbe::default();
            }
            Some(next)
        } else {
            None
        };

        let sid_up = stack.id.clone();
        let sid_down = stack.id.clone();
        let sid_target = stack.id.clone();
        let sid_logs = stack.id.clone();
        let cid_logs = item.config_id.clone();
        let color = project_color(&item.project_id);

        div()
            .px_3()
            .py_2()
            .rounded_md()
            .bg(rgb(c.background))
            .border_1()
            .border_color(rgb(c.border_subtle))
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .when(!item.enabled, |row| row.opacity(0.55))
            .child(
                div()
                    .flex_1()
                    .min_w(ui_length(220.))
                    .flex()
                    .items_center()
                    .gap_2p5()
                    .child(
                        div()
                            .id(SharedString::from(format!("stack-item-enable-{idx}")))
                            .w(ui_length(16.))
                            .h(ui_length(16.))
                            .flex_none()
                            .rounded_sm()
                            .border_1()
                            .border_color(rgb(if item.enabled { c.accent } else { c.muted }))
                            .when(item.enabled, |b| {
                                b.bg(rgb(c.accent))
                                    .child(svg_icon("icons/check.svg", 10., c.white))
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.update_stack_items(
                                    sid_toggle.clone(),
                                    toggle_items.clone(),
                                    cx,
                                );
                            })),
                    )
                    .child(
                        div()
                            .w(ui_length(22.))
                            .h(ui_length(22.))
                            .flex_none()
                            .rounded_md()
                            .bg(rgb(color))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_xs()
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(rgb(c.white))
                            .child(project_initials(&item.project_name)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(rgb(c.text))
                                            .truncate()
                                            .child(item.project_name.clone()),
                                    )
                                    .child(kind_badge(&item.kind))
                                    .child(
                                        div()
                                            .px_1p5()
                                            .py_0p5()
                                            .rounded_sm()
                                            .bg(rgb(c.surface))
                                            .border_1()
                                            .border_color(rgb(c.border_subtle))
                                            .font_family("monospace")
                                            .text_xs()
                                            .text_color(rgb(c.muted))
                                            .child(item.target_name.clone()),
                                    )
                                    .when_some(next_target_items, |row, next_items| {
                                        row.child(secondary_button(
                                            SharedString::from(format!("stack-switch-target-{idx}")),
                                            None,
                                            "切换入口".into(),
                                            !busy,
                                            cx.listener(move |this, _, _, cx| {
                                                this.update_stack_items(
                                                    sid_target.clone(),
                                                    next_items.clone(),
                                                    cx,
                                                );
                                            }),
                                        ))
                                    }),
                            )
                            .child(
                                div()
                                    .font_family("monospace")
                                    .text_xs()
                                    .text_color(rgb(c.subtle_text))
                                    .truncate()
                                    .child(item.project_path.clone()),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .when(override_count > 0, |row| {
                        row.child(
                            div()
                                .px_1p5()
                                .py_0p5()
                                .rounded_sm()
                                .bg(with_opacity(c.accent, 0.14))
                                .border_1()
                                .border_color(with_opacity(c.accent, 0.34))
                                .text_xs()
                                .text_color(rgb(c.accent))
                                .child(format!("覆盖 {override_count} 项 ENV")),
                        )
                    })
                    .when(stale_env, |row| {
                        row.child(
                            div()
                                .px_1p5()
                                .py_0p5()
                                .rounded_sm()
                                .bg(with_opacity(c.warning, 0.14))
                                .border_1()
                                .border_color(with_opacity(c.warning, 0.38))
                                .text_xs()
                                .text_color(rgb(c.warning))
                                .child("环境待重启生效"),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(pulse_dot(
                                SharedString::from(format!("stack-ov-dot-{idx}")),
                                status_color,
                                is_running,
                                6.,
                            ))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(status_color))
                                    .whitespace_nowrap()
                                    .child(status_text),
                            ),
                    )
                    .when_some(move_up_items, |row, items| {
                        row.child(secondary_button(
                            SharedString::from(format!("stack-move-up-{idx}")),
                            None,
                            "↑".into(),
                            !busy,
                            cx.listener(move |this, _, _, cx| {
                                this.update_stack_items(sid_up.clone(), items.clone(), cx);
                            }),
                        ))
                    })
                    .when_some(move_down_items, |row, items| {
                        row.child(secondary_button(
                            SharedString::from(format!("stack-move-down-{idx}")),
                            None,
                            "↓".into(),
                            !busy,
                            cx.listener(move |this, _, _, cx| {
                                this.update_stack_items(sid_down.clone(), items.clone(), cx);
                            }),
                        ))
                    })
                    .child(secondary_button(
                        SharedString::from(format!("stack-open-logs-{idx}")),
                        Some("icons/terminal.svg"),
                        "查看日志".into(),
                        true,
                        cx.listener(move |this, _, _, cx| {
                            this.select_stack_member(sid_logs.clone(), cid_logs.clone(), cx);
                        }),
                    )),
            )
    }

    fn render_stack_env_row(
        &self,
        stack: &Stack,
        idx: usize,
        row: &StackEnvDraftRow,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let c = palette();
        let sid_toggle = stack.id.clone();
        let sid_remove = stack.id.clone();
        let key_text = row.key.read(cx).text();
        let key_trimmed = key_text.trim();
        let overridden_projects: Vec<String> = if key_trimmed.is_empty() {
            Vec::new()
        } else {
            stack
                .items
                .iter()
                .filter_map(|item| {
                    let cfg = self.configs.iter().find(|c| c.id == item.config_id)?;
                    config_env_value(&cfg.env, key_trimmed).map(|_| item.project_name.clone())
                })
                .collect()
        };
        let impact_label = if key_trimmed.is_empty() {
            (c.subtle_text, "填写变量名".to_string())
        } else if !overridden_projects.is_empty() {
            (c.accent, format!("覆盖 {}", overridden_projects.join("、")))
        } else {
            (c.muted, "新增注入组内项目".to_string())
        };

        div()
            .px_2()
            .py_1p5()
            .rounded_md()
            .bg(rgb(c.background))
            .border_1()
            .border_color(rgb(c.border_subtle))
            .flex()
            .items_center()
            .gap_2()
            .when(!row.enabled, |el| el.opacity(0.5))
            .child(
                div()
                    .id(SharedString::from(format!("stack-env-enable-{idx}")))
                    .w(ui_length(16.))
                    .h(ui_length(16.))
                    .flex_none()
                    .rounded_sm()
                    .border_1()
                    .border_color(rgb(if row.enabled { c.accent } else { c.muted }))
                    .when(row.enabled, |b| {
                        b.bg(rgb(c.accent))
                            .child(svg_icon("icons/check.svg", 10., c.white))
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(draft) = this.stacks_ui.env_drafts.get_mut(&sid_toggle)
                            && let Some(entry) = draft.rows.get_mut(idx)
                        {
                            entry.enabled = !entry.enabled;
                            draft.dirty = true;
                            cx.notify();
                        }
                    })),
            )
            .child(div().w(ui_length(200.)).min_w_0().child(row.key.clone()))
            .child(
                div()
                    .font_family("monospace")
                    .text_xs()
                    .text_color(rgb(c.subtle_text))
                    .child("="),
            )
            .child(div().flex_1().min_w_0().child(row.value.clone()))
            .child(
                div()
                    .max_w(ui_length(180.))
                    .text_xs()
                    .text_color(rgb(impact_label.0))
                    .truncate()
                    .child(impact_label.1),
            )
            .child(icon_button(
                SharedString::from(format!("stack-env-remove-{idx}")),
                "icons/x.svg",
                "移除环境变量",
                !busy,
                cx.listener(move |this, _, _, cx| {
                    if let Some(draft) = this.stacks_ui.env_drafts.get_mut(&sid_remove)
                        && idx < draft.rows.len()
                    {
                        draft.rows.remove(idx);
                        draft.dirty = true;
                        cx.notify();
                    }
                }),
            ))
    }

    pub(super) fn render_stack_editor_modal(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let open = self.stacks_ui.editor_modal.is_some();
        let Some(modal) = &self.stacks_ui.editor_modal else {
            return div().into_any_element();
        };
        let c = palette();
        let is_edit = modal.editing_stack_id.is_some();
        let name_input = modal.name_input.clone();
        let desc_input = modal.desc_input.clone();
        let selected_items = modal.items.clone();
        let pending = modal.pending;
        let error = modal.error.clone();
        let focus = modal.focus.clone();

        let on_cancel_backdrop = Rc::new(cx.listener(|this, _, window, cx| {
            this.cancel_stack_editor(window, cx);
        }));
        let on_cancel_btn = Rc::new(cx.listener(|this, _, window, cx| {
            this.cancel_stack_editor(window, cx);
        }));
        let on_submit = Rc::new(cx.listener(|this, _, window, cx| {
            this.submit_stack_editor(window, cx);
        }));
        let on_tab = Rc::new(cx.listener(|this, _: &Tab, window, cx| {
            if let Some(m) = &this.stacks_ui.editor_modal {
                navigate_modal(&m.focus, window, cx, false);
            }
        }));
        let on_tab_prev = Rc::new(cx.listener(|this, _: &TabPrev, window, cx| {
            if let Some(m) = &this.stacks_ui.editor_modal {
                navigate_modal(&m.focus, window, cx, true);
            }
        }));

        let projects = self.projects.clone();
        let project_rows: Vec<_> = projects
            .iter()
            .filter(|p| !p.targets.is_empty())
            .map(|project| {
                let is_checked = selected_items
                    .iter()
                    .any(|(pid, _, _)| pid == &project.id);
                let pid = project.id.clone();
                let default_cid = project.targets[0].config_id.clone();
                let color = project_color(&project.id);
                div()
                    .id(SharedString::from(format!("stack-pick-proj-{}", project.id)))
                    .px_2p5()
                    .py_2()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(if is_checked { c.accent } else { c.border_subtle }))
                    .bg(if is_checked {
                        with_opacity(c.selection, 0.45)
                    } else {
                        rgb(c.surface).into()
                    })
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(m) = this.stacks_ui.editor_modal.as_mut() {
                            if let Some(pos) = m.items.iter().position(|(id, _, _)| id == &pid) {
                                m.items.remove(pos);
                            } else {
                                m.items.push((pid.clone(), default_cid.clone(), true));
                            }
                            cx.notify();
                        }
                    }))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .w(ui_length(15.))
                                    .h(ui_length(15.))
                                    .flex_none()
                                    .rounded_sm()
                                    .border_1()
                                    .border_color(rgb(if is_checked { c.accent } else { c.muted }))
                                    .when(is_checked, |b| {
                                        b.bg(rgb(c.accent))
                                            .child(svg_icon("icons/check.svg", 10., c.white))
                                    })
                                    .flex()
                                    .items_center()
                                    .justify_center(),
                            )
                            .child(
                                div()
                                    .w(ui_length(20.))
                                    .h(ui_length(20.))
                                    .flex_none()
                                    .rounded_sm()
                                    .bg(rgb(color))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(rgb(c.white))
                                    .child(project_initials(&project.name)),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(rgb(c.text))
                                    .truncate()
                                    .child(project.name.clone()),
                            )
                            .child(kind_badge(&project.kind)),
                    )
                    .child(
                        div()
                            .max_w(ui_length(210.))
                            .font_family("monospace")
                            .text_xs()
                            .text_color(rgb(c.subtle_text))
                            .truncate()
                            .child(project.path.clone()),
                    )
            })
            .collect();

        let picker_slot = Rc::new(std::cell::RefCell::new(Some(project_rows)));
        let inner_corners = self.window_inner_corners;

        animated_presence(
            "stack-editor-modal-presence",
            open,
            DURATION_STANDARD,
            DURATION_FAST,
            move |progress, is_open| {
                let on_cancel_backdrop = Rc::clone(&on_cancel_backdrop);
                let on_cancel_btn = Rc::clone(&on_cancel_btn);
                let on_submit = Rc::clone(&on_submit);
                let on_tab = Rc::clone(&on_tab);
                let on_tab_prev = Rc::clone(&on_tab_prev);
                let focus = focus.clone();
                let name_input = name_input.clone();
                let desc_input = desc_input.clone();
                let error = error.clone();
                let rows = picker_slot.borrow_mut().take().unwrap_or_default();

                perch_ui::components::apply_stateful_corners(
                    div()
                        .id("stack-editor-backdrop")
                        .absolute()
                        .inset_0(),
                    inner_corners,
                )
                    .p_5()
                    .bg(Hsla::from(rgba(0x00000088)).opacity(progress))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(is_open, |backdrop| {
                        backdrop.occlude().on_mouse_down(
                            MouseButton::Left,
                            move |event, window, cx| {
                                if !pending {
                                    on_cancel_backdrop(event, window, cx);
                                }
                            },
                        )
                    })
                    .child(
                        div()
                            .id("stack-editor-dialog")
                            .track_focus(&focus)
                            .tab_group()
                            .tab_stop(false)
                            .opacity(progress)
                            .mt(lerp_px(14., 0., progress))
                            .w(ui_length(560.))
                            .max_w_full()
                            .rounded_xl()
                            .border_1()
                            .border_color(rgb(c.border))
                            .bg(rgb(c.panel))
                            .shadow_lg()
                            .overflow_hidden()
                            .flex()
                            .flex_col()
                            .when(is_open, |card| {
                                card.on_action(move |action, window, cx| {
                                    on_tab(action, window, cx)
                                })
                                .on_action(move |action, window, cx| {
                                    on_tab_prev(action, window, cx)
                                })
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation()
                                })
                            })
                            .child(
                                div()
                                    .h(ui_length(48.))
                                    .px_5()
                                    .border_b_1()
                                    .border_color(rgb(c.border))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(rgb(c.text))
                                            .child(if is_edit { "编辑编排组" } else { "新建编排组" }),
                                    ),
                            )
                            .child(
                                div()
                                    .p_5()
                                    .bg(rgb(c.background))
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
                                                    .font_weight(gpui::FontWeight::MEDIUM)
                                                    .text_color(rgb(c.text))
                                                    .child("编排组名称"),
                                            )
                                            .child(name_input),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap_1p5()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_weight(gpui::FontWeight::MEDIUM)
                                                    .text_color(rgb(c.text))
                                                    .child("备注说明（可选）"),
                                            )
                                            .child(desc_input),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap_1p5()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_weight(gpui::FontWeight::MEDIUM)
                                                    .text_color(rgb(c.text))
                                                    .child("关联项目主体（可跨目录自由勾选）"),
                                            )
                                            .child(
                                                div()
                                                    .id("stack-project-picker-list")
                                                    .max_h(ui_length(220.))
                                                    .overflow_y_scroll()
                                                    .flex()
                                                    .flex_col()
                                                    .gap_1p5()
                                                    .when(rows.is_empty(), |box_el| {
                                                        box_el.child(
                                                            div()
                                                                .p_3()
                                                                .text_xs()
                                                                .text_color(rgb(c.muted))
                                                                .child("尚未导入任何项目，请先在「项目」标签页导入目录。"),
                                                        )
                                                    })
                                                    .children(rows),
                                            ),
                                    )
                                    .when_some(error, |box_el, msg| {
                                        box_el.child(
                                            div()
                                                .text_xs()
                                                .text_color(rgb(c.danger))
                                                .child(msg),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .px_5()
                                    .py_3()
                                    .border_t_1()
                                    .border_color(rgb(c.border))
                                    .flex()
                                    .justify_end()
                                    .gap_2()
                                    .child(secondary_button(
                                        "cancel-stack-editor",
                                        None,
                                        "取消".into(),
                                        is_open && !pending,
                                        move |event, window, cx| on_cancel_btn(event, window, cx),
                                    ))
                                    .child(primary_button(
                                        "submit-stack-editor",
                                        None,
                                        if pending { "保存中…" } else { "保存编排组" }.into(),
                                        is_open && !pending,
                                        move |event, window, cx| on_submit(event, window, cx),
                                    )),
                            ),
                    )
                    .into_any_element()
            },
        )
        .into_any_element()
    }

    pub(super) fn render_stack_delete_modal(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let open = self.stacks_ui.delete_modal.is_some();
        if let Some(m) = &self.stacks_ui.delete_modal {
            *self.stacks_ui.last_delete_name.borrow_mut() = m.stack_name.clone();
        }
        let stack_name = self
            .stacks_ui
            .delete_modal
            .as_ref()
            .map(|m| m.stack_name.clone())
            .unwrap_or_else(|| self.stacks_ui.last_delete_name.borrow().clone());
        let pending = self
            .stacks_ui
            .delete_modal
            .as_ref()
            .is_some_and(|m| m.pending);
        let error = self
            .stacks_ui
            .delete_modal
            .as_ref()
            .and_then(|m| m.error.clone());
        let focus = self
            .stacks_ui
            .delete_modal
            .as_ref()
            .map(|m| m.focus.clone());

        let on_cancel_backdrop = Rc::new(cx.listener(|this, _, window, cx| {
            this.cancel_stack_deletion(window, cx);
        }));
        let on_cancel_btn = Rc::new(cx.listener(|this, _, window, cx| {
            this.cancel_stack_deletion(window, cx);
        }));
        let on_confirm = Rc::new(cx.listener(|this, _, window, cx| {
            this.confirm_stack_deletion(window, cx);
        }));

        let c = palette();
        let inner_corners = self.window_inner_corners;
        animated_presence(
            "stack-delete-modal-presence",
            open,
            DURATION_STANDARD,
            DURATION_FAST,
            move |progress, is_open| {
                let on_cancel_backdrop = Rc::clone(&on_cancel_backdrop);
                let on_cancel_btn = Rc::clone(&on_cancel_btn);
                let on_confirm = Rc::clone(&on_confirm);
                let stack_name = stack_name.clone();
                let error = error.clone();
                let focus = focus.clone();

                perch_ui::components::apply_stateful_corners(
                    div()
                        .id("stack-delete-backdrop")
                        .absolute()
                        .inset_0(),
                    inner_corners,
                )
                    .p_5()
                    .bg(Hsla::from(rgba(0x00000077)).opacity(progress))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(is_open, |backdrop| {
                        backdrop.occlude().on_mouse_down(
                            MouseButton::Left,
                            move |event, window, cx| {
                                if !pending {
                                    on_cancel_backdrop(event, window, cx);
                                }
                            },
                        )
                    })
                    .child(
                        div()
                            .id("stack-delete-dialog")
                            .when_some(focus, |el, f| el.track_focus(&f))
                            .opacity(progress)
                            .mt(lerp_px(12., 0., progress))
                            .w(ui_length(400.))
                            .max_w_full()
                            .p_5()
                            .rounded_lg()
                            .border_1()
                            .border_color(rgb(c.border))
                            .bg(rgb(c.panel))
                            .shadow_lg()
                            .flex()
                            .flex_col()
                            .gap_3p5()
                            .when(is_open, |card| {
                                card.on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation()
                                })
                            })
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(svg_icon("icons/trash.svg", 16., c.danger))
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(rgb(c.text))
                                            .child("删除编排组"),
                                    ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(c.muted))
                                    .child(format!(
                                        "确认删除编排组「{stack_name}」吗？仅移除该逻辑编排组与组级环境变量，关联的项目主体、源码目录和正在运行的服务均不受影响。"
                                    )),
                            )
                            .when_some(error, |box_el, msg| {
                                box_el.child(div().text_xs().text_color(rgb(c.danger)).child(msg))
                            })
                            .child(
                                div()
                                    .flex()
                                    .justify_end()
                                    .gap_2()
                                    .child(secondary_button(
                                        "cancel-stack-delete",
                                        None,
                                        "取消".into(),
                                        is_open && !pending,
                                        move |event, window, cx| on_cancel_btn(event, window, cx),
                                    ))
                                    .child(danger_button(
                                        "confirm-stack-delete",
                                        if pending { "正在删除…" } else { "删除编排组" }.into(),
                                        is_open && !pending,
                                        move |event, window, cx| on_confirm(event, window, cx),
                                    )),
                            ),
                    )
                    .into_any_element()
            },
        )
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_dotenv_lines_with_export_quotes_and_comments() {
        let input = r#"
            # comment
            SPRING_PROFILES_ACTIVE=test
            export DB_HOST="10.0.4.18"
            VITE_API_PROXY='http://127.0.0.1:8080'
            INVALID KEY=value
            EMPTY_VAL=
        "#;
        let parsed = parse_dotenv_lines(input);
        assert_eq!(
            parsed,
            vec![
                ("SPRING_PROFILES_ACTIVE".into(), "test".into()),
                ("DB_HOST".into(), "10.0.4.18".into()),
                ("VITE_API_PROXY".into(), "http://127.0.0.1:8080".into()),
                ("EMPTY_VAL".into(), "".into()),
            ]
        );
    }
}
