use std::{collections::HashSet, rc::Rc};

use gpui::{
    App, ClickEvent, Context, ElementId, FocusHandle, Hsla, SharedString, Window, div, hsla,
    prelude::*, rgb, rgba,
};

use super::{QuakerApp, Tab, TabPrev, navigate_modal};
use crate::{
    components::{
        danger_button, icon_button, secondary_button, section_card_header, spinning_icon_button,
        svg_icon,
    },
    ipc::{DeletedRun, IpcError, Run},
    motion::{
        DURATION_FAST, DURATION_MICRO, DURATION_STANDARD, animated_bool, animated_collapse,
        animated_enter, animated_presence, ease_out_cubic, lerp_color, lerp_px, pulse_dot,
        spinning_icon, with_focus_visible,
    },
    theme::{
        is_active_status, palette, status_indicator_color, status_label, ui_length, with_opacity,
    },
};

pub(super) const HISTORY_WIDTH: f32 = 248.;
const COMPACT_HISTORY_WIDTH: f32 = 204.;

#[derive(Clone)]
enum RunDeletionKind {
    Single(Run),
    Batch {
        config_id: String,
        run_ids: Vec<String>,
    },
}

#[derive(Clone)]
pub(super) struct RunDeletionSnapshot {
    title: SharedString,
    description: SharedString,
    detail: SharedString,
    error: Option<String>,
}

pub(super) struct RunDeletion {
    kind: RunDeletionKind,
    focus: FocusHandle,
    previous_focus: Option<FocusHandle>,
    pending: bool,
    error: Option<String>,
}

enum DeletionResult {
    Single(Result<DeletedRun, IpcError>),
    Batch(Result<quaker_backend::DeletedRuns, IpcError>),
}

/// Collects selected, deletable (`exited` / `failed`) run IDs for `config_id` in list order.
pub(super) fn collect_deletable_run_ids(
    runs: &[Run],
    config_id: &str,
    selected: &HashSet<String>,
) -> Vec<String> {
    runs.iter()
        .filter(|run| {
            run.config_id == config_id && run.can_delete() && selected.contains(&run.id)
        })
        .map(|run| run.id.clone())
        .collect()
}

/// Retains only run IDs that still exist in `runs` (optionally for `config_id`) and can be deleted.
pub(super) fn retain_valid_run_selection(
    selected: &mut HashSet<String>,
    runs: &[Run],
    config_id: Option<&str>,
) {
    selected.retain(|id| {
        runs.iter().any(|run| {
            &run.id == id
                && run.can_delete()
                && config_id.is_none_or(|expected| run.config_id == expected)
        })
    });
}

/// Toggles batch selection across all deletable runs for `config_id`.
pub(super) fn toggle_select_all_deletable(
    selected: &mut HashSet<String>,
    runs: &[Run],
    config_id: &str,
) {
    let deletable: Vec<String> = runs
        .iter()
        .filter(|run| run.config_id == config_id && run.can_delete())
        .map(|run| run.id.clone())
        .collect();
    if deletable.is_empty() {
        selected.clear();
        return;
    }
    let all_selected = deletable.iter().all(|id| selected.contains(id));
    if all_selected {
        selected.clear();
    } else {
        selected.clear();
        selected.extend(deletable);
    }
}

/// Formats completion notification severity (`is_warning`) and message for batch deletion.
pub(super) fn batch_delete_feedback(
    deleted_count: usize,
    cleanup_pending: bool,
) -> (bool, String) {
    match (deleted_count, cleanup_pending) {
        (0, true) => (
            true,
            "所选运行记录已不存在。部分日志将在后台下次启动时清理。".to_string(),
        ),
        (0, false) => (true, "所选运行记录已不存在。".to_string()),
        (count, true) => (
            true,
            format!("已删除 {count} 条运行记录。部分日志将在后台下次启动时清理。"),
        ),
        (count, false) => (false, format!("已删除 {count} 条运行记录和日志。")),
    }
}

/// Applies deleted run IDs to local list and selection state; returns `true` when the viewed
/// history log must be cleared because `viewing_run_id` was deleted.
pub(super) fn apply_deleted_runs_to_state(
    runs: &mut Vec<Run>,
    selected_for_delete: &mut HashSet<String>,
    viewing_run_id: &mut Option<String>,
    deleted_ids: &[String],
) -> bool {
    let deleted_set: HashSet<&str> = deleted_ids.iter().map(String::as_str).collect();
    runs.retain(|entry| !deleted_set.contains(entry.id.as_str()));
    selected_for_delete.retain(|id| !deleted_set.contains(id.as_str()));
    if viewing_run_id
        .as_deref()
        .is_some_and(|id| deleted_set.contains(id))
    {
        *viewing_run_id = None;
        true
    } else {
        false
    }
}

fn format_run_id_summary(run_ids: &[String]) -> String {
    if run_ids.len() <= 3 {
        run_ids.join(" · ")
    } else {
        format!("{} · {} 等 {} 条", run_ids[0], run_ids[1], run_ids.len())
    }
}

fn deletion_modal_copy(kind: &RunDeletionKind) -> (SharedString, SharedString, SharedString) {
    match kind {
        RunDeletionKind::Single(run) => (
            "删除运行记录？".into(),
            "这条运行记录及其构建输出、标准输出和标准错误将永久删除。".into(),
            run.id.clone().into(),
        ),
        RunDeletionKind::Batch { run_ids, .. } => {
            let count = run_ids.len();
            (
                format!("删除 {count} 条运行记录？").into(),
                format!("将永久删除选中的 {count} 条已结束运行记录及其构建输出、标准输出和标准错误。")
                    .into(),
                format_run_id_summary(run_ids).into(),
            )
        }
    }
}

fn run_checkbox(
    id: impl Into<ElementId>,
    checked: bool,
    enabled: bool,
    on_toggle: Option<Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>>,
) -> impl IntoElement {
    let c = palette();
    let el_id: ElementId = id.into();
    let anim_id = (el_id.clone(), "check-anim");
    if !enabled {
        return div()
            .id(el_id)
            .w(ui_length(18.))
            .h(ui_length(18.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .w(ui_length(14.))
                    .h(ui_length(14.))
                    .rounded_sm()
                    .border_1()
                    .border_color(rgb(c.border))
                    .opacity(0.25),
            )
            .into_any_element();
    }

    animated_bool(anim_id, checked, DURATION_MICRO, ease_out_cubic, move |t| {
        let on_toggle = on_toggle.clone();
        let el_id = el_id.clone();
        with_focus_visible(move |show_focus| {
            div()
                .id(el_id)
                .tab_index(0)
                .when(show_focus, |el| {
                    el.focus(move |style| style.border_1().border_color(rgb(c.accent)))
                })
                .w(ui_length(18.))
                .h(ui_length(18.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded_sm()
                .cursor_pointer()
                .hover(move |style| style.bg(rgb(c.hover)))
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .when_some(on_toggle, |el, handler| {
                    el.on_click(move |event, window, cx| {
                        handler(event, window, cx);
                        cx.stop_propagation();
                    })
                })
                .child(
                    div()
                        .w(ui_length(14.))
                        .h(ui_length(14.))
                        .rounded_sm()
                        .border_1()
                        .border_color(lerp_color(rgb(c.muted), rgb(c.accent), t))
                        .bg(lerp_color(hsla(0., 0., 0., 0.), rgb(c.accent), t))
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(t > 0.15, |box_el| {
                            box_el.child(div().opacity(t).child(svg_icon(
                                "icons/check.svg",
                                10.,
                                c.white,
                            )))
                        }),
                )
                .into_any_element()
        })
        .into_any_element()
    })
    .into_any_element()
}

impl QuakerApp {
    pub(super) fn toggle_run_history(&mut self, cx: &mut Context<Self>) {
        self.run_history_open = !self.run_history_open;
        cx.notify();
    }

    pub(super) fn toggle_run_history_selection(
        &mut self,
        run_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.run_deletion.is_some() {
            return;
        }
        let Some(config_id) = self.selected_config_id.as_deref() else {
            return;
        };
        let is_deletable = self
            .runs
            .iter()
            .any(|run| run.id == run_id && run.config_id == config_id && run.can_delete());
        if !is_deletable {
            return;
        }
        if !self.run_history_selected.remove(&run_id) {
            self.run_history_selected.insert(run_id);
        }
        cx.notify();
    }

    pub(super) fn toggle_all_deletable_runs(&mut self, cx: &mut Context<Self>) {
        if self.run_deletion.is_some() {
            return;
        }
        let Some(config_id) = self.selected_config_id.as_deref() else {
            return;
        };
        toggle_select_all_deletable(&mut self.run_history_selected, &self.runs, config_id);
        cx.notify();
    }

    pub(super) fn clear_run_history_selection(&mut self) {
        self.run_history_selected.clear();
        if self
            .run_deletion
            .as_ref()
            .is_some_and(|dialog| !dialog.pending)
        {
            self.run_deletion = None;
        }
    }

    pub(super) fn prune_run_history_selection(&mut self) {
        retain_valid_run_selection(
            &mut self.run_history_selected,
            &self.runs,
            self.selected_config_id.as_deref(),
        );
    }

    fn open_run_deletion_modal(
        &mut self,
        kind: RunDeletionKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.connected || self.run_deletion.is_some() {
            return;
        }
        self.close_overlays();
        let focus = cx.focus_handle();
        let previous_focus = window.focused(cx);
        window.focus(&focus);
        self.run_deletion = Some(RunDeletion {
            kind,
            focus,
            previous_focus,
            pending: false,
            error: None,
        });
        cx.notify();
    }

    pub(super) fn request_run_deletion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(run) = self.selected_run().filter(|run| run.can_delete()).cloned() else {
            return;
        };
        self.open_run_deletion_modal(RunDeletionKind::Single(run), window, cx);
    }

    pub(super) fn request_batch_run_deletion(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(config_id) = self.selected_config_id.clone() else {
            return;
        };
        let run_ids =
            collect_deletable_run_ids(&self.runs, &config_id, &self.run_history_selected);
        if run_ids.is_empty() {
            return;
        }
        self.open_run_deletion_modal(
            RunDeletionKind::Batch { config_id, run_ids },
            window,
            cx,
        );
    }

    pub(super) fn cancel_run_deletion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .run_deletion
            .as_ref()
            .is_some_and(|dialog| !dialog.pending)
            && let Some(dialog) = self.run_deletion.take()
        {
            if self.close_prompt.is_none() {
                window.focus(dialog.previous_focus.as_ref().unwrap_or(&self.tree_focus));
            }
            cx.notify();
        }
    }

    fn confirm_run_deletion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(dialog), Some(client)) = (self.run_deletion.as_mut(), self.client.clone()) else {
            return;
        };
        if dialog.pending {
            return;
        }
        dialog.pending = true;
        dialog.error = None;
        let kind = dialog.kind.clone();
        cx.notify();

        let (config_id, target_ids) = match &kind {
            RunDeletionKind::Single(run) => (run.config_id.clone(), vec![run.id.clone()]),
            RunDeletionKind::Batch { config_id, run_ids } => (config_id.clone(), run_ids.clone()),
        };

        let task = cx.background_executor().spawn({
            let kind = kind.clone();
            async move {
                match kind {
                    RunDeletionKind::Single(run) => {
                        DeletionResult::Single(client.delete_run(&run.config_id, &run.id))
                    }
                    RunDeletionKind::Batch { config_id, run_ids } => {
                        DeletionResult::Batch(client.delete_runs(&config_id, &run_ids))
                    }
                }
            }
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = task.await;
            let _ = cx.update(|window, cx| {
                let _ = view.update(cx, |this, cx| {
                    let same_config =
                        this.selected_config_id.as_deref() == Some(config_id.as_str());
                    let outcome: Result<(bool, String), IpcError> = match result {
                        DeletionResult::Single(Ok(reply)) => Ok((
                            reply.cleanup_pending,
                            if reply.cleanup_pending {
                                "运行记录已删除。后台将在下次启动时重试清理日志。"
                            } else {
                                "运行记录和日志已删除。"
                            }
                            .to_string(),
                        )),
                        DeletionResult::Single(Err(error)) if error.code == "NOT_FOUND" => {
                            Ok((true, "这条运行记录已不存在。".to_string()))
                        }
                        DeletionResult::Batch(Ok(reply)) => {
                            Ok(batch_delete_feedback(reply.deleted_count, reply.cleanup_pending))
                        }
                        DeletionResult::Single(Err(error))
                        | DeletionResult::Batch(Err(error)) => Err(error),
                    };

                    match outcome {
                        Ok((is_warning, message)) => {
                            if let Some(dialog) = this.run_deletion.as_mut() {
                                dialog.pending = false;
                            }
                            this.cancel_run_deletion(window, cx);
                            if is_warning {
                                this.set_warning(message, cx);
                            } else {
                                this.set_notice(message, cx);
                            }
                            if same_config {
                                let cleared_logs = apply_deleted_runs_to_state(
                                    &mut this.runs,
                                    &mut this.run_history_selected,
                                    &mut this.selected_run_id,
                                    &target_ids,
                                );
                                if cleared_logs {
                                    this.logs_generation += 1;
                                    this.clear_logs();
                                }
                                this.load_runs(cx);
                            } else {
                                this.refresh_runs_in_background(&config_id, cx);
                            }
                        }
                        Err(error) => {
                            if same_config
                                && let Some(dialog) = this.run_deletion.as_mut()
                            {
                                dialog.pending = false;
                                dialog.error = Some(error.message);
                            } else {
                                if let Some(dialog) = this.run_deletion.as_mut() {
                                    dialog.pending = false;
                                }
                                this.cancel_run_deletion(window, cx);
                                this.set_error(error, cx);
                            }
                        }
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }

    fn refresh_runs_in_background(&self, config_id: &str, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let config_id = config_id.to_owned();
        let task = cx.background_executor().spawn({
            let config_id = config_id.clone();
            async move { client.runs(config_id) }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.selected_config_id.as_deref() != Some(config_id.as_str()) {
                    return;
                }
                if let Ok(runs) = result {
                    this.connected = true;
                    this.runs = runs;
                    retain_valid_run_selection(
                        &mut this.run_history_selected,
                        &this.runs,
                        Some(&config_id),
                    );
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn render_run_history_toggle_button(
        &self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let c = palette();
        let open = self.run_history_open;
        let count = self.runs.len();
        let on_click = Rc::new(cx.listener(|this, _, _, cx| {
            this.toggle_run_history(cx);
        }));
        animated_bool(
            "run-history-toggle-anim",
            open,
            DURATION_FAST,
            ease_out_cubic,
            move |t| {
                let on_click = Rc::clone(&on_click);
                let bg = lerp_color(rgb(c.panel), rgb(c.selection), t);
                let border = lerp_color(rgb(c.border), with_opacity(c.accent, 0.55), t);
                let icon_color = if open { c.accent } else { c.muted };
                with_focus_visible(move |show_focus| {
                    div()
                        .id("toggle-run-history")
                        .tab_index(0)
                        .when(show_focus, |el| {
                            el.focus(move |style| style.border_1().border_color(rgb(c.accent)))
                        })
                        .flex_none()
                        .h(ui_length(30.))
                        .px_3()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap_1p5()
                        .rounded_md()
                        .border_1()
                        .border_color(border)
                        .bg(bg)
                        .text_color(rgb(c.text))
                        .text_xs()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .cursor_pointer()
                        .hover(move |style| {
                            if open {
                                style.bg(rgb(c.selection)).border_color(rgb(c.accent))
                            } else {
                                style.bg(rgb(c.hover)).border_color(rgb(c.muted))
                            }
                        })
                        .active(|style| style.opacity(0.86))
                        .on_click(move |event, window, cx| on_click(event, window, cx))
                        .child(svg_icon("icons/history.svg", 13., icon_color))
                        .child(div().whitespace_nowrap().child("运行历史"))
                        .when(count > 0, |btn| {
                            btn.child(
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded_full()
                                    .bg(rgb(if open { c.surface } else { c.background }))
                                    .text_xs()
                                    .text_color(rgb(c.muted))
                                    .child(format!("{count}")),
                            )
                        })
                        .into_any_element()
                })
                .into_any_element()
            },
        )
    }

    pub(super) fn render_run_history_panel(
        &self,
        cx: &mut Context<Self>,
        compact: bool,
    ) -> impl IntoElement + use<> {
        let c = palette();
        let history_open = self.run_history_open;
        let history_width = if compact {
            COMPACT_HISTORY_WIDTH
        } else {
            HISTORY_WIDTH
        };
        let selected_run = self.selected_run().cloned();
        let config_id = self.selected_config_id.as_deref().unwrap_or("");
        let deletable_count = self
            .runs
            .iter()
            .filter(|run| run.config_id == config_id && run.can_delete())
            .count();
        let selected_count = self
            .runs
            .iter()
            .filter(|run| {
                run.config_id == config_id
                    && run.can_delete()
                    && self.run_history_selected.contains(&run.id)
            })
            .count();
        let all_checked = deletable_count > 0 && selected_count == deletable_count;
        let select_all_enabled = deletable_count > 0 && self.run_deletion.is_none();
        let batch_delete_enabled =
            self.connected && selected_count > 0 && self.run_deletion.is_none();
        let delete_label: SharedString = if selected_count > 0 {
            format!("删除 ({selected_count})").into()
        } else {
            "批量删除".into()
        };
        let select_label = if selected_count > 0 {
            format!("已选 {selected_count}/{deletable_count}")
        } else if deletable_count > 0 {
            format!("全选 ({deletable_count})")
        } else {
            "无可删记录".to_string()
        };
        let on_toggle_all: Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)> =
            Rc::new(cx.listener(|this, _, _, cx| {
                this.toggle_all_deletable_runs(cx);
            }));

        let history_card = div()
            .w(ui_length(history_width))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .border_1()
            .border_color(rgb(c.border))
            .rounded_lg()
            .bg(rgb(c.surface))
            .overflow_hidden()
            .child(
                section_card_header("icons/history.svg", "运行历史")
                    .when(compact, |header| header.h_auto().py_2().flex_wrap())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .when(!self.runs.is_empty(), |row| {
                                row.child(
                                    div()
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded_full()
                                        .bg(rgb(c.background))
                                        .text_xs()
                                        .text_color(rgb(c.muted))
                                        .child(format!("{}", self.runs.len())),
                                )
                                .child(icon_button(
                                    "delete-selected-run",
                                    "icons/trash.svg",
                                    "删除运行记录",
                                    self.connected
                                        && self.run_deletion.is_none()
                                        && selected_run.as_ref().is_some_and(Run::can_delete),
                                    cx.listener(|this, _, window, cx| {
                                        this.request_run_deletion(window, cx);
                                    }),
                                ))
                            })
                            .child(spinning_icon_button(
                                "refresh-runs",
                                "icons/refresh.svg",
                                "刷新运行历史",
                                !self.runs_loading,
                                self.runs_loading,
                                cx.listener(|this, _, _, cx| this.load_runs(cx)),
                            ))
                            .child(icon_button(
                                "collapse-run-history",
                                "icons/x.svg",
                                "收起运行历史",
                                true,
                                cx.listener(|this, _, _, cx| this.toggle_run_history(cx)),
                            )),
                    ),
            )
            .when(!self.runs.is_empty(), |card| {
                let on_toggle_all = Rc::clone(&on_toggle_all);
                card.child(
                    div()
                        .id("run-history-batch-bar")
                        .px_2p5()
                        .py_1p5()
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .when(compact, |row| row.flex_wrap())
                        .border_b_1()
                        .border_color(rgb(c.border_subtle))
                        .bg(rgb(c.panel))
                        .child({
                            let on_toggle_all_row = Rc::clone(&on_toggle_all);
                            let on_toggle_all_box: Option<
                                Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>,
                            > = select_all_enabled.then(|| Rc::clone(&on_toggle_all));
                            div()
                                .id("run-history-select-all-row")
                                .min_w_0()
                                .flex_1()
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .rounded_sm()
                                .when(select_all_enabled, |row| {
                                    row.cursor_pointer()
                                        .hover(move |style| style.bg(rgb(c.hover)))
                                        .on_click(move |event, window, cx| {
                                            on_toggle_all_row(event, window, cx);
                                        })
                                })
                                .child(run_checkbox(
                                    "select-all-runs",
                                    all_checked,
                                    select_all_enabled,
                                    on_toggle_all_box,
                                ))
                                .child(
                                    div()
                                        .min_w_0()
                                        .text_xs()
                                        .text_color(rgb(if select_all_enabled {
                                            c.text
                                        } else {
                                            c.subtle_text
                                        }))
                                        .truncate()
                                        .child(select_label),
                                )
                        })
                        .child(danger_button(
                            "batch-delete-runs",
                            delete_label,
                            batch_delete_enabled,
                            cx.listener(|this, _, window, cx| {
                                this.request_batch_run_deletion(window, cx);
                            }),
                        )),
                )
            })
            .child(
                div()
                    .id("run-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_2()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .when(self.runs.is_empty() && !self.runs_loading, |container| {
                        container.child(animated_enter(
                            "run-list-empty",
                            DURATION_FAST,
                            ease_out_cubic,
                            |delta| {
                                div()
                                    .p_5()
                                    .opacity(delta)
                                    .mt(lerp_px(4., 0., delta))
                                    .text_center()
                                    .text_xs()
                                    .text_color(rgb(c.muted))
                                    .child("暂无运行记录")
                                    .into_any_element()
                            },
                        ))
                    })
                    .when(self.runs.is_empty() && self.runs_loading, |container| {
                        container.child(animated_enter(
                            "run-list-loading",
                            DURATION_FAST,
                            ease_out_cubic,
                            move |delta| {
                                div()
                                    .p_5()
                                    .opacity(delta)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .gap_2()
                                    .child(spinning_icon(
                                        "runs-loading-spin",
                                        true,
                                        "icons/refresh.svg",
                                        13.,
                                        c.accent,
                                    ))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(rgb(c.muted))
                                            .child("加载中…"),
                                    )
                                    .into_any_element()
                            },
                        ))
                    })
                    .children(self.runs.iter().map(|run| {
                        let selected = self.selected_run_id.as_deref() == Some(run.id.as_str());
                        let can_delete = run.can_delete();
                        let checked = can_delete && self.run_history_selected.contains(&run.id);
                        let id = run.id.clone();
                        let check_id = run.id.clone();
                        let run_id = run.id.clone();
                        let run_id_anim = SharedString::from(format!("run-enter-{}", run.id));
                        let run_status = run.status.clone();
                        let run_detail = run.detail.clone();
                        let status_color = status_indicator_color(&run.status);
                        let run_active = is_active_status(&run.status);
                        let on_select = Rc::new(cx.listener(move |this, _, _, cx| {
                            this.select_run(id.clone(), cx);
                        }));
                        let on_toggle_check: Option<
                            Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>,
                        > = can_delete.then(|| {
                            Rc::new(cx.listener(move |this, _, _, cx| {
                                this.toggle_run_history_selection(check_id.clone(), cx);
                            })) as Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>
                        });
                        animated_enter(
                            run_id_anim,
                            DURATION_FAST,
                            ease_out_cubic,
                            move |enter_delta| {
                                let on_select = Rc::clone(&on_select);
                                let on_toggle_check = on_toggle_check.clone();
                                let run_id = run_id.clone();
                                let run_status = run_status.clone();
                                let run_detail = run_detail.clone();
                                div()
                                    .opacity(0.45 + 0.55 * enter_delta)
                                    .mt(lerp_px(-4., 0., enter_delta))
                                    .child(animated_bool(
                                        SharedString::from(format!("run-anim-{}", run_id)),
                                        selected,
                                        DURATION_FAST,
                                        ease_out_cubic,
                                        move |sel_t| {
                                            let on_select = Rc::clone(&on_select);
                                            let on_toggle_check = on_toggle_check.clone();
                                            let run_id = run_id.clone();
                                            let run_status = run_status.clone();
                                            let run_detail = run_detail.clone();
                                            let bg = lerp_color(
                                                rgb(c.background),
                                                rgb(c.selection),
                                                sel_t,
                                            );
                                            let border = lerp_color(
                                                rgb(c.border_subtle),
                                                with_opacity(c.accent, 0.45),
                                                sel_t,
                                            );
                                            let id_color =
                                                lerp_color(rgb(c.muted), rgb(c.text), sel_t);
                                            with_focus_visible(move |show_focus| {
                                                div()
                                                    .id(SharedString::from(format!(
                                                        "run-{run_id}"
                                                    )))
                                                    .tab_index(0)
                                                    .when(show_focus, |el| {
                                                        el.focus(move |style| {
                                                            style.border_color(rgb(c.accent))
                                                        })
                                                    })
                                                    .px_2()
                                                    .py_2()
                                                    .flex()
                                                    .items_start()
                                                    .gap_1p5()
                                                    .rounded_md()
                                                    .border_1()
                                                    .border_color(border)
                                                    .bg(bg)
                                                    .cursor_pointer()
                                                    .hover(move |style| {
                                                        if selected {
                                                            style
                                                                .bg(rgb(c.selection))
                                                                .border_color(with_opacity(
                                                                    c.accent, 0.6,
                                                                ))
                                                        } else {
                                                            style
                                                                .bg(rgb(c.hover))
                                                                .border_color(rgb(c.border))
                                                        }
                                                    })
                                                    .active(|style| style.opacity(0.88))
                                                    .on_click(move |event, window, cx| {
                                                        on_select(event, window, cx)
                                                    })
                                                    .child(run_checkbox(
                                                        SharedString::from(format!(
                                                            "run-check-{run_id}"
                                                        )),
                                                        checked,
                                                        can_delete,
                                                        on_toggle_check,
                                                    ))
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .flex()
                                                            .flex_col()
                                                            .gap_1()
                                                            .child(
                                                                div()
                                                                    .flex()
                                                                    .items_center()
                                                                    .gap_1p5()
                                                                    .child(pulse_dot(
                                                                        SharedString::from(
                                                                            format!(
                                                                                "run-dot-{run_id}"
                                                                            ),
                                                                        ),
                                                                        status_color,
                                                                        run_active,
                                                                        6.,
                                                                    ))
                                                                    .child(
                                                                        div()
                                                                            .text_xs()
                                                                            .font_weight(
                                                                                gpui::FontWeight::MEDIUM,
                                                                            )
                                                                            .text_color(rgb(c.text))
                                                                            .whitespace_nowrap()
                                                                            .child(status_label(
                                                                                &run_status,
                                                                            )),
                                                                    ),
                                                            )
                                                            .child(
                                                                div()
                                                                    .font_family("monospace")
                                                                    .text_xs()
                                                                    .text_color(id_color)
                                                                    .truncate()
                                                                    .child(run_id.clone()),
                                                            )
                                                            .when(
                                                                !run_detail.is_empty(),
                                                                |col| {
                                                                    col.child(
                                                                        div()
                                                                            .text_xs()
                                                                            .text_color(rgb(
                                                                                c.subtle_text,
                                                                            ))
                                                                            .truncate()
                                                                            .child(
                                                                                run_detail.clone(),
                                                                            ),
                                                                    )
                                                                },
                                                            ),
                                                    )
                                                    .into_any_element()
                                            })
                                            .into_any_element()
                                        },
                                    ))
                                    .into_any_element()
                            },
                        )
                    })),
            )
            .into_any_element();

        let panel_slot = Rc::new(std::cell::RefCell::new(Some(history_card)));
        animated_bool(
            "run-history-collapse-anim",
            history_open,
            DURATION_FAST,
            ease_out_cubic,
            move |t| {
                if t <= 0.001 && !history_open {
                    return div().flex_none().into_any_element();
                }
                let card = panel_slot
                    .borrow_mut()
                    .take()
                    .unwrap_or_else(|| div().into_any_element());
                div()
                    .w(if t >= 0.999 && history_open {
                        ui_length(history_width)
                    } else {
                        ui_length(history_width * t)
                    })
                    .mr(ui_length(10. * t))
                    .h_full()
                    .flex_none()
                    .overflow_hidden()
                    .opacity(0.45 + 0.55 * t)
                    .child(card)
                    .into_any_element()
            },
        )
    }

    pub(super) fn render_run_deletion(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let open = self.run_deletion.is_some();
        if let Some(dialog) = &self.run_deletion {
            let (title, description, detail) = deletion_modal_copy(&dialog.kind);
            *self.last_run_deletion.borrow_mut() = Some(RunDeletionSnapshot {
                title,
                description,
                detail,
                error: dialog.error.clone(),
            });
        }
        let Some(snapshot) = self
            .run_deletion
            .as_ref()
            .map(|dialog| {
                let (title, description, detail) = deletion_modal_copy(&dialog.kind);
                RunDeletionSnapshot {
                    title,
                    description,
                    detail,
                    error: dialog.error.clone(),
                }
            })
            .or_else(|| self.last_run_deletion.borrow().clone())
        else {
            return div().into_any_element();
        };
        let pending = self
            .run_deletion
            .as_ref()
            .is_some_and(|dialog| dialog.pending);
        let focus = self.run_deletion.as_ref().map(|dialog| dialog.focus.clone());
        let on_cancel = Rc::new(cx.listener(|this, _, window, cx| {
            this.cancel_run_deletion(window, cx)
        }));
        let on_confirm = Rc::new(cx.listener(|this, _, window, cx| {
            this.confirm_run_deletion(window, cx)
        }));
        let on_tab = Rc::new(cx.listener(|this, _: &Tab, window, cx| {
            if let Some(dialog) = &this.run_deletion {
                navigate_modal(&dialog.focus, window, cx, false);
            }
        }));
        let on_tab_prev = Rc::new(cx.listener(|this, _: &TabPrev, window, cx| {
            if let Some(dialog) = &this.run_deletion {
                navigate_modal(&dialog.focus, window, cx, true);
            }
        }));

        let c = palette();
        animated_presence(
            "delete-run-modal-presence",
            open,
            DURATION_STANDARD,
            DURATION_FAST,
            move |progress, is_open| {
                let on_cancel = Rc::clone(&on_cancel);
                let on_confirm = Rc::clone(&on_confirm);
                let on_tab = Rc::clone(&on_tab);
                let on_tab_prev = Rc::clone(&on_tab_prev);
                let focus = focus.clone();
                let snapshot = snapshot.clone();
                let err_text = snapshot.error.clone().unwrap_or_default();

                div()
                    .id("delete-run-backdrop")
                    .absolute()
                    .inset_0()
                    .p_5()
                    .bg(Hsla::from(rgba(0x00000077)).opacity(progress))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(is_open, |backdrop| backdrop.occlude())
                    .child(
                        div()
                            .id("delete-run-dialog")
                            .when_some(focus, |el, focus| el.track_focus(&focus))
                            .tab_group()
                            .tab_stop(false)
                            .opacity(progress)
                            .mt(lerp_px(12., 0., progress))
                            .when(is_open, |card| {
                                card.on_action(move |action, window, cx| on_tab(action, window, cx))
                                    .on_action(move |action, window, cx| {
                                        on_tab_prev(action, window, cx)
                                    })
                                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                            })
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
                            .gap_3()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(rgb(c.text))
                                    .child(snapshot.title),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(c.muted))
                                    .child(snapshot.description),
                            )
                            .child(
                                div()
                                    .font_family("monospace")
                                    .text_xs()
                                    .text_color(rgb(c.muted))
                                    .truncate()
                                    .child(snapshot.detail),
                            )
                            .child(animated_collapse(
                                "delete-run-error-collapse",
                                snapshot.error.is_some(),
                                DURATION_FAST,
                                div()
                                    .text_xs()
                                    .text_color(rgb(c.danger))
                                    .child(err_text),
                            ))
                            .child(
                                div()
                                    .flex()
                                    .justify_end()
                                    .gap_2()
                                    .child(secondary_button(
                                        "cancel-run-delete",
                                        None,
                                        "取消".into(),
                                        is_open && !pending,
                                        move |event, window, cx| on_cancel(event, window, cx),
                                    ))
                                    .child(danger_button(
                                        "confirm-run-delete",
                                        if pending {
                                            "正在删除…"
                                        } else {
                                            "删除"
                                        }
                                        .into(),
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

    fn run(id: &str, config_id: &str, status: &str) -> Run {
        Run {
            id: id.into(),
            config_id: config_id.into(),
            status: status.into(),
            detail: String::new(),
            stack_id: None,
            stack_name: None,
            env_fingerprint: None,
        }
    }

    #[test]
    fn collects_and_retains_only_finished_runs_for_active_config() {
        let runs = vec![
            run("r-running", "cfg-a", "running"),
            run("r-exited", "cfg-a", "exited"),
            run("r-failed", "cfg-a", "failed"),
            run("r-other", "cfg-b", "exited"),
        ];
        let mut selected = HashSet::from([
            "r-running".into(),
            "r-exited".into(),
            "r-failed".into(),
            "r-other".into(),
            "r-missing".into(),
        ]);

        assert_eq!(
            collect_deletable_run_ids(&runs, "cfg-a", &selected),
            vec!["r-exited", "r-failed"]
        );

        retain_valid_run_selection(&mut selected, &runs, Some("cfg-a"));
        assert_eq!(
            selected,
            HashSet::from(["r-exited".to_string(), "r-failed".to_string()])
        );
    }

    #[test]
    fn toggle_select_all_only_targets_deletable_runs_for_current_config() {
        let runs = vec![
            run("r-build", "cfg-a", "building"),
            run("r-1", "cfg-a", "exited"),
            run("r-2", "cfg-a", "failed"),
            run("r-other", "cfg-b", "exited"),
        ];
        let mut selected = HashSet::new();

        toggle_select_all_deletable(&mut selected, &runs, "cfg-a");
        assert_eq!(
            selected,
            HashSet::from(["r-1".to_string(), "r-2".to_string()])
        );

        // Partial selection still completes to all deletable items on toggle.
        selected.remove("r-2");
        toggle_select_all_deletable(&mut selected, &runs, "cfg-a");
        assert_eq!(
            selected,
            HashSet::from(["r-1".to_string(), "r-2".to_string()])
        );

        // Full selection clears on toggle.
        toggle_select_all_deletable(&mut selected, &runs, "cfg-a");
        assert!(selected.is_empty());
    }

    #[test]
    fn apply_deleted_runs_only_clears_viewed_logs_when_viewing_deleted_run() {
        let mut runs = vec![
            run("r-live", "cfg-a", "running"),
            run("r-old-1", "cfg-a", "exited"),
            run("r-old-2", "cfg-a", "failed"),
        ];
        let mut selected = HashSet::from(["r-old-1".to_string(), "r-old-2".to_string()]);
        let mut viewing_live = Some("r-live".to_string());

        let cleared_live = apply_deleted_runs_to_state(
            &mut runs,
            &mut selected,
            &mut viewing_live,
            &["r-old-1".into(), "r-old-2".into()],
        );
        assert!(!cleared_live);
        assert_eq!(viewing_live.as_deref(), Some("r-live"));
        assert!(selected.is_empty());
        assert_eq!(runs.len(), 1);

        let mut runs = vec![
            run("r-live", "cfg-a", "running"),
            run("r-old-1", "cfg-a", "exited"),
            run("r-old-2", "cfg-a", "failed"),
        ];
        let mut selected = HashSet::from(["r-old-1".to_string()]);
        let mut viewing_unselected = Some("r-old-2".to_string());
        let cleared_unselected = apply_deleted_runs_to_state(
            &mut runs,
            &mut selected,
            &mut viewing_unselected,
            &["r-old-1".into()],
        );
        assert!(!cleared_unselected);
        assert_eq!(viewing_unselected.as_deref(), Some("r-old-2"));
        assert_eq!(
            runs.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            vec!["r-live", "r-old-2"]
        );

        let mut runs = vec![
            run("r-live", "cfg-a", "running"),
            run("r-old-1", "cfg-a", "exited"),
        ];
        let mut selected = HashSet::from(["r-old-1".to_string()]);
        let mut viewing_deleted = Some("r-old-1".to_string());
        let cleared_history = apply_deleted_runs_to_state(
            &mut runs,
            &mut selected,
            &mut viewing_deleted,
            &["r-old-1".into()],
        );
        assert!(cleared_history);
        assert_eq!(viewing_deleted, None);
    }

    #[test]
    fn toggle_select_all_clears_when_no_deletable_runs_exist() {
        let runs = vec![run("r-active", "cfg-a", "running")];
        let mut selected = HashSet::from(["stale-id".to_string()]);
        toggle_select_all_deletable(&mut selected, &runs, "cfg-a");
        assert!(selected.is_empty());
    }

    #[test]
    fn batch_delete_feedback_reports_cleanup_pending_and_counts() {
        assert_eq!(
            batch_delete_feedback(3, false),
            (false, "已删除 3 条运行记录和日志。".to_string())
        );
        assert_eq!(
            batch_delete_feedback(2, true),
            (
                true,
                "已删除 2 条运行记录。部分日志将在后台下次启动时清理。".to_string()
            )
        );
        assert_eq!(
            batch_delete_feedback(0, false),
            (true, "所选运行记录已不存在。".to_string())
        );
        assert_eq!(
            batch_delete_feedback(0, true),
            (
                true,
                "所选运行记录已不存在。部分日志将在后台下次启动时清理。".to_string()
            )
        );
    }

    #[test]
    fn deletion_modal_copy_displays_batch_count() {
        let kind = RunDeletionKind::Batch {
            config_id: "cfg-a".into(),
            run_ids: vec!["r-1".into(), "r-2".into(), "r-3".into(), "r-4".into()],
        };
        let (title, desc, detail) = deletion_modal_copy(&kind);
        assert!(title.contains("4 条"));
        assert!(desc.contains("4 条"));
        assert!(detail.contains("4 条"));
    }
}
