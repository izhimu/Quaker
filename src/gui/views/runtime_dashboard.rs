use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{
    Context, Hsla, PathBuilder, SharedString, Task, Window, canvas, div, point, prelude::*, px,
    rgb, rgba,
};
use crate::runtime::{Instance, IoCounters, NetworkCounters, Snapshot};

use super::{QuakerApp, Tab, TabPrev, navigate_modal};
use perch_ui::motion::{
    DURATION_FAST, DURATION_STANDARD, animated_enter, animated_presence, ease_out_cubic, lerp_px,
    pulse_dot, with_focus_visible,
};
use crate::gui::{
    components::{
        empty_state, empty_state_loading, icon_button, kind_badge, status_badge, svg_icon,
    },
    theme::{
        is_active_status, palette, status_indicator_color, status_label, ui_length, with_opacity,
    },
};

const INTERVAL: Duration = Duration::from_secs(2);
const SPARKLINE_MAX_SAMPLES: usize = 14;

#[derive(Clone, Debug)]
pub(super) struct ServiceLiveMetrics {
    pub pid: Option<u32>,
    #[allow(dead_code)]
    pub processes: Option<usize>,
    pub listeners: Vec<(String, String)>,
    pub cpu_display: String,
    pub memory_display: String,
}

#[derive(Default)]
pub(super) struct RuntimeDashboard {
    open: bool,
    presence_active: Rc<Cell<bool>>,
    current: Option<(Instant, Snapshot)>,
    previous: Option<(Instant, Snapshot)>,
    cpu_history: VecDeque<f64>,
    mem_history: VecDeque<f64>,
    error: Option<String>,
    generation: u64,
    pub(super) _poll: Option<Task<()>>,
}

impl RuntimeDashboard {
    pub(super) fn is_open(&self) -> bool {
        self.open
    }

    pub(super) fn has_error(&self) -> bool {
        self.error.is_some()
    }

    pub(super) fn clear_samples(&mut self) {
        self.generation += 1;
        self.current = None;
        self.previous = None;
        self.cpu_history.clear();
        self.mem_history.clear();
        self.error = None;
        self._poll = None;
    }

    pub(super) fn reset_with_error(&mut self, message: String) {
        self.generation += 1;
        self.current = None;
        self.previous = None;
        self.cpu_history.clear();
        self.mem_history.clear();
        self.error = Some(message);
        self._poll = None;
    }

    pub(super) fn evict_instance(&mut self, config_id: &str, run_id: &str) {
        if let Some((_, snapshot)) = &mut self.current {
            snapshot
                .instances
                .retain(|row| !(row.config_id == config_id && row.run_id == run_id));
        }
    }

    fn trigger_totals(&self, connected: bool) -> TriggerTotals {
        if !connected || self.error.is_some() {
            return TriggerTotals::unavailable();
        }
        let Some((_, snapshot)) = &self.current else {
            return TriggerTotals::unavailable();
        };
        let unique = dedup_instances(&snapshot.instances);
        let totals = ActiveTotals::from_instances(&unique);
        TriggerTotals::from_active_totals(&totals)
    }

    fn apply_snapshot(&mut self, generation: u64, sampled_at: Instant, snapshot: Snapshot) -> bool {
        if generation != self.generation {
            return false;
        }
        if let Some((_, current)) = &self.current
            && !should_accept_sampled_at(current.sampled_at, snapshot.sampled_at)
        {
            return false;
        }
        let unique = dedup_instances(&snapshot.instances);
        let totals = ActiveTotals::from_instances(&unique);
        if let MetricTotal::Complete { total, .. } | MetricTotal::Partial { total, .. } = totals.cpu
        {
            if self.cpu_history.len() >= SPARKLINE_MAX_SAMPLES {
                self.cpu_history.pop_front();
            }
            self.cpu_history.push_back(total);
        }
        if let MetricTotal::Complete { total, .. } | MetricTotal::Partial { total, .. } =
            totals.memory
        {
            if self.mem_history.len() >= SPARKLINE_MAX_SAMPLES {
                self.mem_history.pop_front();
            }
            self.mem_history.push_back(total as f64);
        }
        self.previous = self.current.replace((sampled_at, snapshot));
        self.error = None;
        true
    }

    fn apply_error(&mut self, generation: u64, message: String) {
        if generation != self.generation {
            return;
        }
        self.current = None;
        self.previous = None;
        self.cpu_history.clear();
        self.mem_history.clear();
        self.error = Some(message);
    }
}

fn should_accept_sampled_at(previous: Option<u64>, next: Option<u64>) -> bool {
    !matches!((previous, next), (Some(prev), Some(curr)) if curr < prev)
}

fn valid_cpu_percent(value: Option<f64>) -> Option<f64> {
    value.filter(|pct| pct.is_finite() && *pct >= 0.0)
}

impl QuakerApp {
    pub(super) fn refresh_runtime_dashboard_now(&mut self, cx: &mut Context<Self>) {
        if self.runtime_dashboard._poll.take().is_some() {
            self.runtime_dashboard.generation += 1;
        }
        self.sync_runtime_dashboard_polling(cx);
    }

    pub(super) fn sync_runtime_dashboard_polling(&mut self, cx: &mut Context<Self>) {
        let should_poll =
            self.runtime_dashboard.open || (self.connected && self.has_active_work());
        if !should_poll {
            self.runtime_dashboard.clear_samples();
            return;
        }
        if self.runtime_dashboard._poll.is_some() {
            return;
        }
        let Some(client) = self.client.clone() else {
            if self.runtime_dashboard.open {
                self.runtime_dashboard
                    .reset_with_error("无法定位 Quaker 后台".into());
            } else {
                self.runtime_dashboard.clear_samples();
            }
            return;
        };
        self.runtime_dashboard.generation += 1;
        let generation = self.runtime_dashboard.generation;
        self.runtime_dashboard.error = None;
        self.runtime_dashboard._poll = Some(cx.spawn(async move |this, cx| {
            loop {
                let client = client.clone();
                let task = cx.background_executor().spawn(async move {
                    let sampled_at = Instant::now();
                    client
                        .runtime_dashboard()
                        .map(|snapshot| (sampled_at, snapshot))
                });
                let result = task.await;
                let keep_going = this.update(cx, |this, cx| {
                    let still_active =
                        this.runtime_dashboard.open || (this.connected && this.has_active_work());
                    if !still_active || generation != this.runtime_dashboard.generation {
                        if !still_active {
                            this.runtime_dashboard.clear_samples();
                            cx.notify();
                        }
                        return false;
                    }
                    match result {
                        Ok((sampled_at, snapshot)) => {
                            this.runtime_dashboard
                                .apply_snapshot(generation, sampled_at, snapshot);
                        }
                        Err(error) => {
                            if !this.runtime_dashboard.open && error.transport {
                                this.connected = false;
                                this.env_ui.check = Default::default();
                                this.runtime_dashboard.clear_samples();
                                cx.notify();
                                return false;
                            }
                            let unsupported =
                                error.code == crate::gui::ipc::IpcError::BACKEND_UPDATE_REQUIRED;
                            this.runtime_dashboard
                                .apply_error(generation, error.message);
                            if unsupported {
                                this.runtime_dashboard._poll = None;
                                cx.notify();
                                return false;
                            }
                        }
                    }
                    cx.notify();
                    true
                });
                if !matches!(keep_going, Ok(true)) {
                    break;
                }
                cx.background_executor().timer(INTERVAL).await;
            }
        }));
    }

    pub(super) fn open_runtime_dashboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_overlays();
        window.focus(&self.dashboard_focus);
        self.runtime_dashboard.open = true;
        self.sync_runtime_dashboard_polling(cx);
        cx.notify();
    }

    pub(super) fn live_metrics_for_config(&self, config_id: &str) -> Option<ServiceLiveMetrics> {
        if !self.connected || self.runtime_dashboard.error.is_some() {
            return None;
        }
        let (_, snapshot) = self.runtime_dashboard.current.as_ref()?;
        let row = snapshot
            .instances
            .iter()
            .find(|inst| inst.config_id == config_id && is_active_status(&inst.status))?;
        let listeners = row
            .listeners
            .iter()
            .map(|port| {
                let addr = if port.address.contains(':') {
                    format!("[{}]:{}", port.address, port.port)
                } else {
                    format!("{}:{}", port.address, port.port)
                };
                (port.protocol.to_uppercase(), addr)
            })
            .collect();
        Some(ServiceLiveMetrics {
            pid: row.pid,
            processes: row.processes,
            listeners,
            cpu_display: percent(valid_cpu_percent(row.cpu_percent)),
            memory_display: amount(row.memory_bytes.map(|b| b as f64)),
        })
    }

    fn jump_to_runtime_instance(
        &mut self,
        config_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.runtime_dashboard.open = false;
        self.sync_runtime_dashboard_polling(cx);
        if let Some(project_id) = self
            .configs
            .iter()
            .find(|config| config.id == config_id)
            .map(|config| config.project_id.clone())
        {
            let mut tree_changed = self.collapsed_projects.remove(&project_id);
            for group in &self.groups {
                if group
                    .projects
                    .iter()
                    .any(|project| project.id == project_id)
                    && self.collapsed_groups.remove(&group.id)
                {
                    tree_changed = true;
                }
            }
            if tree_changed {
                self.save_tree_state();
            }
        }
        self.select_config(config_id, cx);
        window.focus(&self.tree_focus);
        cx.notify();
    }

    pub(super) fn close_runtime_dashboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let displayed_count = self.runtime_trigger_count();
        let cached_count = self.running_count();
        self.runtime_dashboard.open = false;
        self.sync_runtime_dashboard_polling(cx);
        if displayed_count > 0 && cached_count > 0 {
            window.focus(&self.dashboard_trigger_focus);
        } else {
            window.focus(&self.tree_focus);
        }
        if displayed_count != cached_count {
            self.refresh_quiet(cx);
        }
        cx.notify();
    }

    pub(super) fn runtime_trigger_count(&self) -> usize {
        self.runtime_dashboard
            .current
            .as_ref()
            .filter(|_| self.connected && self.runtime_dashboard.error.is_none())
            .map_or_else(
                || self.running_count(),
                |(_, snapshot)| {
                    dedup_instances(&snapshot.instances)
                        .into_iter()
                        .filter(|row| is_active_status(&row.status))
                        .count()
                },
            )
    }

    pub(super) fn render_runtime_trigger(
        &self,
        running: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let c = palette();
        let focus = self.dashboard_trigger_focus.clone();
        let totals = self.runtime_dashboard.trigger_totals(self.connected);
        let live_connected = self.connected && !self.runtime_dashboard.has_error();
        let dot_color = if running > 0 && live_connected {
            c.success_bright
        } else if !self.connected {
            c.danger
        } else {
            c.subtle_text
        };
        let open = cx.listener(|this, _, window, cx| this.open_runtime_dashboard(window, cx));
        let open_key = cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                this.open_runtime_dashboard(window, cx);
                cx.stop_propagation();
            }
        });
        with_focus_visible(move |show_focus| {
            let totals = totals.clone();
            div()
                .id("open-runtime-dashboard")
                .track_focus(&focus)
                .tab_index(0)
                .h(ui_length(30.))
                .px_2p5()
                .flex()
                .items_center()
                .gap_1p5()
                .rounded(ui_length(9.))
                .bg(rgb(c.surface))
                .border_1()
                .border_color(rgb(c.border))
                .when(show_focus, |el| {
                    el.focus(move |style| style.border_color(rgb(c.accent)))
                })
                .cursor_pointer()
                .hover(move |style| style.bg(rgb(c.elevated)).border_color(rgb(c.subtle_text)))
                .active(|style| style.opacity(0.84))
                .on_click(open)
                .on_key_down(open_key)
                .child(pulse_dot(
                    "header-running-dot",
                    dot_color,
                    running > 0 && live_connected,
                    6.,
                ))
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(rgb(c.text))
                        .whitespace_nowrap()
                        .child(running.to_string()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(c.muted))
                        .whitespace_nowrap()
                        .child("运行中"),
                )
                .when(running > 0, |pill| {
                    pill.child(
                        div()
                            .text_xs()
                            .text_color(rgb(c.subtle_text))
                            .child("·"),
                    )
                    .child(render_trigger_metric("CPU", totals.cpu))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(c.subtle_text))
                            .child("·"),
                    )
                    .child(render_trigger_metric("", totals.memory))
                })
                .into_any_element()
        })
    }

    pub(super) fn render_runtime_dashboard(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let c = palette();
        let open = self.runtime_dashboard.open;
        let show_body = open || self.runtime_dashboard.presence_active.get();
        let on_jump = Rc::new(cx.listener(|this, config_id: &str, window, cx| {
            this.jump_to_runtime_instance(config_id.to_string(), window, cx);
        }));
        let body = show_body.then(|| {
            let dashboard = &self.runtime_dashboard;
            if let Some(error) = &dashboard.error {
                let error = error.clone();
                animated_enter(
                    "runtime-dashboard-state-error",
                    DURATION_FAST,
                    ease_out_cubic,
                    move |delta| {
                        div()
                            .flex_1()
                            .opacity(delta)
                            .bg(rgb(c.background))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(empty_state(
                                "icons/alert.svg",
                                "无法读取运行数据",
                                error.clone(),
                            ))
                            .into_any_element()
                    },
                )
                .into_any_element()
            } else if let Some((sampled_at, snapshot)) = &dashboard.current {
                let on_jump = Rc::clone(&on_jump);
                let cpu_hist: Vec<f64> = dashboard.cpu_history.iter().copied().collect();
                let mem_hist: Vec<f64> = dashboard.mem_history.iter().copied().collect();
                let content = render_snapshot(
                    *sampled_at,
                    snapshot,
                    dashboard.previous.as_ref(),
                    &cpu_hist,
                    &mem_hist,
                    move |config_id, window, cx| {
                        let config_id: SharedString = config_id.to_owned().into();
                        // Dispatch via helper closure invoked by click handler
                        on_jump_helper(&on_jump, &config_id, window, cx);
                    },
                );
                let slot = Rc::new(RefCell::new(Some(content)));
                animated_enter(
                    "runtime-dashboard-state-snapshot",
                    DURATION_FAST,
                    ease_out_cubic,
                    move |delta| {
                        let inner = slot.borrow_mut().take().unwrap_or_else(div);
                        div()
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .opacity(delta)
                            .child(inner)
                            .into_any_element()
                    },
                )
                .into_any_element()
            } else {
                animated_enter(
                    "runtime-dashboard-state-loading",
                    DURATION_FAST,
                    ease_out_cubic,
                    move |delta| {
                        div()
                            .flex_1()
                            .opacity(delta)
                            .bg(rgb(c.background))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(empty_state_loading(
                                "runtime-dashboard-loading",
                                "正在采集运行数据",
                                "正在读取本机进程与监听端口",
                            ))
                            .into_any_element()
                    },
                )
                .into_any_element()
            }
        });
        let body_slot = Rc::new(RefCell::new(body));
        let dashboard_focus = self.dashboard_focus.clone();
        let on_close_backdrop = Rc::new(cx.listener(|this, _, window, cx| {
            this.close_runtime_dashboard(window, cx);
        }));
        let on_close_btn = Rc::new(cx.listener(|this, _, window, cx| {
            this.close_runtime_dashboard(window, cx);
        }));
        let on_tab = Rc::new(cx.listener(|this, _: &Tab, window, cx| {
            navigate_modal(&this.dashboard_focus, window, cx, false);
        }));
        let on_tab_prev = Rc::new(cx.listener(|this, _: &TabPrev, window, cx| {
            navigate_modal(&this.dashboard_focus, window, cx, true);
        }));

        let inner_corners = self.window_inner_corners;
        animated_presence(
            "runtime-dashboard-presence",
            open,
            DURATION_STANDARD,
            DURATION_FAST,
            move |progress, is_open| {
                let on_close_backdrop = Rc::clone(&on_close_backdrop);
                let on_close_btn = Rc::clone(&on_close_btn);
                let on_tab = Rc::clone(&on_tab);
                let on_tab_prev = Rc::clone(&on_tab_prev);
                let body_slot = Rc::clone(&body_slot);
                let dashboard_focus = dashboard_focus.clone();
                let inner = body_slot.borrow_mut().take().unwrap_or_else(|| div().into_any_element());

                perch_ui::components::apply_stateful_corners(
                    div()
                        .id("runtime-dashboard-backdrop")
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
                            gpui::MouseButton::Left,
                            move |event, window, cx| on_close_backdrop(event, window, cx),
                        )
                    })
                    .child(
                        div()
                            .id("runtime-dashboard")
                            .track_focus(&dashboard_focus)
                            .tab_group()
                            .tab_stop(false)
                            .opacity(progress)
                            .mt(lerp_px(18., 0., progress))
                            .mb(lerp_px(-18., 0., progress))
                            .when(is_open, |modal| {
                                modal
                                    .on_action(move |action, window, cx| {
                                        on_tab(action, window, cx)
                                    })
                                    .on_action(move |action, window, cx| {
                                        on_tab_prev(action, window, cx)
                                    })
                                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                            })
                            .w(ui_length(1080.))
                            .h(ui_length(700.))
                            .max_w_full()
                            .max_h_full()
                            .flex()
                            .flex_col()
                            .overflow_hidden()
                            .rounded_xl()
                            .border_1()
                            .border_color(rgb(c.border))
                            .bg(rgb(c.panel))
                            .shadow_lg()
                            .child(
                                div()
                                    .h(ui_length(62.))
                                    .px_5()
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_3()
                                    .border_b_1()
                                    .border_color(rgb(c.border_subtle))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_3()
                                            .min_w_0()
                                            .child(
                                                div()
                                                    .w(ui_length(34.))
                                                    .h(ui_length(34.))
                                                    .flex_none()
                                                    .rounded(ui_length(10.))
                                                    .bg(with_opacity(c.accent, 0.13))
                                                    .border_1()
                                                    .border_color(with_opacity(c.accent, 0.22))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .child(svg_icon(
                                                        "icons/activity.svg",
                                                        16.,
                                                        c.accent,
                                                    )),
                                            )
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .flex()
                                                    .flex_col()
                                                    .gap_0p5()
                                                    .child(
                                                        div()
                                                            .text_sm()
                                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                                            .text_color(rgb(c.text))
                                                            .child("运行看板"),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .text_color(rgb(c.subtle_text))
                                                            .truncate()
                                                            .child("托管实例资源、监听端口与 I/O 吞吐 · 每 2 秒自动采样"),
                                                    ),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .child(status_badge(Some("running"), "LIVE".into()))
                                            .child(icon_button(
                                                "close-runtime-dashboard",
                                                "icons/x.svg",
                                                "关闭运行概览",
                                                is_open,
                                                move |event, window, cx| {
                                                    on_close_btn(event, window, cx)
                                                },
                                            )),
                                    ),
                            )
                            .child(inner),
                    )
                    .into_any_element()
            },
        )
        .track_active(Rc::clone(&self.runtime_dashboard.presence_active))
    }
}

fn on_jump_helper<F>(callback: &Rc<F>, config_id: &str, window: &mut Window, cx: &mut gpui::App)
where
    F: Fn(&str, &mut Window, &mut gpui::App) + ?Sized,
{
    callback(config_id, window, cx);
}

#[derive(Clone, Debug, PartialEq)]
enum MetricTotal<T> {
    NoActive,
    Unavailable,
    Partial {
        total: T,
        sampled: usize,
        active: usize,
    },
    Complete {
        total: T,
        active: usize,
    },
}

#[derive(Clone, Debug, PartialEq)]
struct ActiveTotals {
    active_instances: usize,
    cpu: MetricTotal<f64>,
    memory: MetricTotal<u128>,
}

fn dedup_instances(instances: &[Instance]) -> Vec<&Instance> {
    let mut seen = HashSet::with_capacity(instances.len());
    instances
        .iter()
        .filter(|row| seen.insert((row.config_id.as_str(), row.run_id.as_str())))
        .collect()
}

impl ActiveTotals {
    fn from_instances(instances: &[&Instance]) -> Self {
        let mut active_instances = 0usize;
        let mut cpu_sum = 0.0f64;
        let mut cpu_sampled = 0usize;
        let mut memory_sum = 0u128;
        let mut memory_sampled = 0usize;

        for row in instances.iter().copied() {
            if !is_active_status(&row.status) {
                continue;
            }
            active_instances += 1;
            if let Some(cpu_pct) = valid_cpu_percent(row.cpu_percent) {
                cpu_sum += cpu_pct;
                cpu_sampled += 1;
            }
            if let Some(bytes) = row.memory_bytes {
                memory_sum = memory_sum.saturating_add(u128::from(bytes));
                memory_sampled += 1;
            }
        }

        let cpu = classify_total(active_instances, cpu_sampled, cpu_sum);
        let memory = classify_total(active_instances, memory_sampled, memory_sum);

        Self {
            active_instances,
            cpu,
            memory,
        }
    }
}

fn classify_total<T>(active: usize, sampled: usize, total: T) -> MetricTotal<T> {
    if active == 0 {
        MetricTotal::NoActive
    } else if sampled == 0 {
        MetricTotal::Unavailable
    } else if sampled < active {
        MetricTotal::Partial {
            total,
            sampled,
            active,
        }
    } else {
        MetricTotal::Complete { total, active }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct TriggerMetricDisplay {
    value: String,
    partial: Option<String>,
    muted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct TriggerTotals {
    cpu: TriggerMetricDisplay,
    memory: TriggerMetricDisplay,
}

impl TriggerTotals {
    fn unavailable() -> Self {
        Self {
            cpu: TriggerMetricDisplay {
                value: "—".into(),
                partial: None,
                muted: true,
            },
            memory: TriggerMetricDisplay {
                value: "—".into(),
                partial: None,
                muted: true,
            },
        }
    }

    fn from_active_totals(totals: &ActiveTotals) -> Self {
        let cpu = match &totals.cpu {
            MetricTotal::NoActive | MetricTotal::Unavailable => TriggerMetricDisplay {
                value: "—".into(),
                partial: None,
                muted: true,
            },
            MetricTotal::Partial {
                total,
                sampled,
                active,
            } => TriggerMetricDisplay {
                value: format!("{total:.1}%"),
                partial: Some(format!("{sampled}/{active}")),
                muted: false,
            },
            MetricTotal::Complete { total, .. } => TriggerMetricDisplay {
                value: format!("{total:.1}%"),
                partial: None,
                muted: false,
            },
        };
        let memory = match &totals.memory {
            MetricTotal::NoActive | MetricTotal::Unavailable => TriggerMetricDisplay {
                value: "—".into(),
                partial: None,
                muted: true,
            },
            MetricTotal::Partial {
                total,
                sampled,
                active,
            } => TriggerMetricDisplay {
                value: format_bytes(*total as f64),
                partial: Some(format!("{sampled}/{active}")),
                muted: false,
            },
            MetricTotal::Complete { total, .. } => TriggerMetricDisplay {
                value: format_bytes(*total as f64),
                partial: None,
                muted: false,
            },
        };
        Self { cpu, memory }
    }
}

fn render_trigger_metric(label: &'static str, metric: TriggerMetricDisplay) -> gpui::Div {
    let c = palette();
    div()
        .flex()
        .items_center()
        .gap_1()
        .when(!label.is_empty(), |row| {
            row.child(
                div()
                    .text_size(ui_length(11.))
                    .text_color(rgb(c.subtle_text))
                    .whitespace_nowrap()
                    .child(label),
            )
        })
        .child(
            div()
                .text_xs()
                .font_weight(if metric.muted {
                    gpui::FontWeight::NORMAL
                } else {
                    gpui::FontWeight::MEDIUM
                })
                .text_color(rgb(if metric.muted { c.muted } else { c.text }))
                .whitespace_nowrap()
                .child(metric.value),
        )
        .when_some(metric.partial, |row, partial| {
            row.child(
                div()
                    .text_size(ui_length(10.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(rgb(c.warning))
                    .whitespace_nowrap()
                    .child(partial),
            )
        })
}

#[derive(Default)]
struct Total {
    value: f64,
    count: usize,
}

impl Total {
    fn record(&mut self, value: Option<f64>) {
        if let Some(value) = value {
            self.value += value;
            self.count += 1;
        }
    }

    fn get(&self) -> Option<f64> {
        (self.count != 0).then_some(self.value)
    }

    fn coverage_badge(&self, rows: usize) -> String {
        format!("{}/{rows}", self.count)
    }
}

fn render_snapshot(
    sampled_at: Instant,
    snapshot: &Snapshot,
    previous: Option<&(Instant, Snapshot)>,
    cpu_history: &[f64],
    mem_history: &[f64],
    on_select: impl Fn(&str, &mut Window, &mut gpui::App) + 'static,
) -> gpui::Div {
    let on_select = Rc::new(on_select);
    let seconds = previous
        .map(|(time, _)| sampled_at.duration_since(*time).as_secs_f64())
        .filter(|seconds| *seconds > 0.0);
    let old_rows: HashMap<_, _> = previous
        .into_iter()
        .flat_map(|(_, old)| &old.instances)
        .map(|row| ((row.config_id.as_str(), row.run_id.as_str()), row))
        .collect();
    let unique_instances = dedup_instances(&snapshot.instances);
    let (mut cpu, mut memory, mut read, mut write) = (
        Total::default(),
        Total::default(),
        Total::default(),
        Total::default(),
    );
    let mut listeners = 0;
    let mut partial_listeners = false;
    let mut active_running = 0usize;
    let mut active_transitional = 0usize;
    let rows: Vec<_> = unique_instances
        .iter()
        .copied()
        .map(|row| {
            match row.status.as_str() {
                "running" => active_running += 1,
                "building" | "starting" | "stopping" => active_transitional += 1,
                _ => {}
            }
            let old = old_rows
                .get(&(row.config_id.as_str(), row.run_id.as_str()))
                .copied();
            let elapsed = seconds.unwrap_or(1.);
            let cpu_pct = valid_cpu_percent(row.cpu_percent);
            let disk = old.and_then(|old| instance_disk_rate(row, old, elapsed));
            let network = row
                .network
                .zip(old.and_then(|r| r.network))
                .and_then(|(new, old)| network_rate(new, old, elapsed));
            let memory_bytes = row.memory_bytes.map(|bytes| bytes as f64);
            cpu.record(cpu_pct);
            memory.record(memory_bytes);
            read.record(disk.map(|(read, _)| read));
            write.record(disk.map(|(_, write)| write));
            listeners += row.listeners.len();
            partial_listeners |= !row.listeners_complete;
            let on_select = Rc::clone(&on_select);
            render_instance(row, cpu_pct, memory_bytes, disk, network, move |id, w, cx| {
                on_select(id, w, cx)
            })
        })
        .collect();
    let count = rows.len();
    let local_network = seconds.and_then(|elapsed| {
        total_rate(
            snapshot.interfaces.as_ref()?,
            previous?.1.interfaces.as_ref()?,
            elapsed,
            network_rate,
        )
    });
    let local_disk = seconds.and_then(|elapsed| {
        total_rate(
            snapshot.disks.as_ref()?,
            previous?.1.disks.as_ref()?,
            elapsed,
            disk_rate,
        )
    });
    let instance_disk = read.get().zip(write.get());
    let (disk_label, disk_badge, disk_detail) = if instance_disk.is_some() {
        (
            "实例磁盘 I/O",
            read.coverage_badge(count),
            "控制组与稳定进程合计".to_string(),
        )
    } else {
        (
            "本机磁盘 I/O",
            snapshot
                .disks
                .as_ref()
                .map_or_else(|| "—".into(), |d| format!("{} 盘", d.len())),
            "本机块设备读写合计".to_string(),
        )
    };
    let net_badge = snapshot
        .interfaces
        .as_ref()
        .map_or_else(|| "—".into(), |n| format!("{} 接口", n.len()));
    let port_summary = if partial_listeners {
        format!("已发现 {listeners} 端点")
    } else {
        format!("{listeners} 监听端点")
    };
    let cpu_sub = if count == 0 {
        "暂无托管实例".to_string()
    } else if cpu.count == 0 {
        if snapshot.sampled_at.is_none() {
            "后台暂未上报 CPU 采样".to_string()
        } else {
            "等待第 2 份样本采样".to_string()
        }
    } else {
        format!("已采样 {} / {count} 个实例", cpu.count)
    };
    let mem_sub = format!("常驻内存 · 已采样 {} / {count}", memory.count);

    let c = palette();
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .p_5()
        .gap_3p5()
        .bg(rgb(c.background))
        .child(
            div()
                .flex()
                .flex_none()
                .gap_3()
                .child(metric_card_single(
                    "实例 CPU",
                    "icons/cpu.svg",
                    c.accent,
                    cpu.coverage_badge(count),
                    percent(cpu.get()),
                    cpu_sub,
                    cpu_history,
                ))
                .child(metric_card_single(
                    "实例内存",
                    "icons/box.svg",
                    c.success_bright,
                    memory.coverage_badge(count),
                    amount(memory.get()),
                    mem_sub,
                    mem_history,
                ))
                .child(metric_card_pair(
                    disk_label,
                    "icons/download.svg",
                    c.warning,
                    disk_badge,
                    instance_disk.or(local_disk),
                    "读",
                    "写",
                    disk_detail,
                ))
                .child(metric_card_pair(
                    "本机网络",
                    "icons/globe.svg",
                    c.accent_hover,
                    net_badge,
                    local_network,
                    "↓",
                    "↑",
                    "本机网络接口合计（含回环）".into(),
                )),
        )
        .child(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .rounded_lg()
                .overflow_hidden()
                .border_1()
                .border_color(rgb(c.border_subtle))
                .bg(rgb(c.surface))
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .px_4()
                        .h(ui_length(42.))
                        .bg(rgb(c.panel))
                        .border_b_1()
                        .border_color(rgb(c.border_subtle))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(rgb(c.text))
                                        .child("托管实例"),
                                )
                                .when(active_running > 0, |row| {
                                    row.child(summary_pill(
                                        format!("{active_running} 运行中"),
                                        c.success_bright,
                                    ))
                                })
                                .when(active_transitional > 0, |row| {
                                    row.child(summary_pill(
                                        format!("{active_transitional} 构建/过渡"),
                                        c.warning,
                                    ))
                                })
                                .child(
                                    div()
                                        .px_2()
                                        .py_0p5()
                                        .rounded_full()
                                        .bg(rgb(c.background))
                                        .border_1()
                                        .border_color(rgb(c.border_subtle))
                                        .text_xs()
                                        .text_color(rgb(c.muted))
                                        .child(format!("{count} 实例 · {port_summary}")),
                                ),
                        )
                        .when(count > 0, |header| {
                            header.child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(c.subtle_text))
                                    .child("点击实例可跳转至对应日志"),
                            )
                        }),
                )
                .when(count > 0, |table| {
                    table.child(
                        div()
                            .id("runtime-instances-table")
                            .flex_1()
                            .min_h_0()
                            .overflow_x_scroll()
                            .child(
                                div()
                                    .min_w(ui_length(800.))
                                    .h_full()
                                    .flex()
                                    .flex_col()
                                    .child(runtime_table_header())
                                    .child(
                                        div()
                                            .id("runtime-instances")
                                            .flex_1()
                                            .min_h_0()
                                            .overflow_y_scroll()
                                            .children(rows),
                                    ),
                            ),
                    )
                })
                .when(count == 0, |table| {
                    table.child(animated_enter(
                        "runtime-instances-empty",
                        DURATION_FAST,
                        ease_out_cubic,
                        |delta| {
                            div()
                                .flex_1()
                                .min_h_0()
                                .opacity(delta)
                                .mt(lerp_px(4., 0., delta))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(empty_state(
                                    "icons/box.svg",
                                    "暂无托管实例",
                                    "启动项目后，可在这里实时查看端口监听与资源占用",
                                ))
                                .into_any_element()
                        },
                    ))
                }),
        )
}

fn summary_pill(label: String, color: u32) -> gpui::Div {
    div()
        .px_2()
        .py_0p5()
        .rounded_full()
        .bg(with_opacity(color, 0.12))
        .border_1()
        .border_color(with_opacity(color, 0.28))
        .text_xs()
        .text_color(rgb(color))
        .whitespace_nowrap()
        .child(label)
}

fn runtime_table_header() -> gpui::Div {
    let c = palette();
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap_3()
        .px_4()
        .py_2()
        .bg(rgb(c.background))
        .border_b_1()
        .border_color(rgb(c.border_subtle))
        .text_xs()
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(rgb(c.subtle_text))
        .child(div().flex_1().min_w_0().child("启动入口"))
        .child(div().w(ui_length(210.)).flex_none().child("监听端口"))
        .children(
            [
                (72., "CPU"),
                (88., "内存"),
                (124., "磁盘 I/O"),
                (124., "实例网络"),
            ]
            .map(|(width, label)| {
                div()
                    .w(ui_length(width))
                    .flex_none()
                    .flex()
                    .justify_end()
                    .child(label)
            }),
        )
}

fn metric_card_header(
    label: &'static str,
    icon: &'static str,
    accent: u32,
    badge: String,
) -> gpui::Div {
    let c = palette();
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .min_w_0()
                .child(
                    div()
                        .w(ui_length(22.))
                        .h(ui_length(22.))
                        .flex_none()
                        .rounded_md()
                        .bg(with_opacity(accent, 0.14))
                        .border_1()
                        .border_color(with_opacity(accent, 0.24))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(svg_icon(icon, 12., accent)),
                )
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(rgb(c.muted))
                        .truncate()
                        .child(label),
                ),
        )
        .child(
            div()
                .flex_none()
                .px_1p5()
                .py_0p5()
                .rounded_sm()
                .bg(rgb(c.background))
                .border_1()
                .border_color(rgb(c.border_subtle))
                .text_xs()
                .text_color(rgb(c.subtle_text))
                .whitespace_nowrap()
                .child(badge),
        )
}

fn metric_sparkline(samples: &[f64], color: u32) -> gpui::AnyElement {
    if samples.len() < 2 {
        return div().into_any_element();
    }
    let pts: Vec<f64> = samples.to_vec();
    let stroke = with_opacity(color, 0.65);
    canvas(
        |bounds, _, _| bounds,
        move |bounds, _, window, _| {
            let w = f32::from(bounds.size.width).max(1.0);
            let h = f32::from(bounds.size.height).max(1.0);
            let min = pts.iter().copied().fold(f64::INFINITY, f64::min);
            let max = pts.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            let span = (max - min).max(0.001);
            let mut pb = PathBuilder::stroke(px(1.5));
            for (i, &val) in pts.iter().enumerate() {
                let x = (i as f32 / (pts.len() - 1) as f32) * w;
                let norm = if (max - min).abs() < 1e-6 {
                    0.35
                } else {
                    ((val - min) / span) as f32
                };
                let y = h - (2.0 + norm * (h - 4.0));
                let pt = bounds.origin + point(px(x), px(y));
                if i == 0 {
                    pb.move_to(pt);
                } else {
                    pb.line_to(pt);
                }
            }
            if let Ok(path) = pb.build() {
                window.paint_path(path, stroke);
            }
        },
    )
    .w(ui_length(72.))
    .h(ui_length(28.))
    .into_any_element()
}

fn metric_card_single(
    label: &'static str,
    icon: &'static str,
    accent: u32,
    badge: String,
    value: String,
    detail: String,
    sparkline: &[f64],
) -> gpui::Div {
    let c = palette();
    div()
        .relative()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_2()
        .p_3p5()
        .rounded(ui_length(11.))
        .bg(rgb(c.surface))
        .border_1()
        .border_color(rgb(c.border_subtle))
        .overflow_hidden()
        .child(metric_card_header(label, icon, accent, badge))
        .child(
            div()
                .mt_1()
                .font_family("monospace")
                .text_lg()
                .line_height(ui_length(24.))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(rgb(if value == "—" { c.muted } else { c.text }))
                .truncate()
                .child(value),
        )
        .child(
            div()
                .text_xs()
                .text_color(rgb(c.subtle_text))
                .truncate()
                .child(detail),
        )
        .when(sparkline.len() >= 2, |card| {
            card.child(
                div()
                    .absolute()
                    .right_2p5()
                    .bottom_2p5()
                    .child(metric_sparkline(sparkline, accent)),
            )
        })
}

#[allow(clippy::too_many_arguments)]
fn metric_card_pair(
    label: &'static str,
    icon: &'static str,
    accent: u32,
    badge: String,
    pair: Option<(f64, f64)>,
    first_tag: &'static str,
    second_tag: &'static str,
    detail: String,
) -> gpui::Div {
    let c = palette();
    let body = match pair {
        Some((first, second)) => div()
            .h(ui_length(24.))
            .flex()
            .items_center()
            .gap_2p5()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_end()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .line_height(ui_length(14.))
                            .text_color(rgb(c.subtle_text))
                            .child(first_tag),
                    )
                    .child(
                        div()
                            .text_sm()
                            .line_height(ui_length(16.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(c.text))
                            .truncate()
                            .child(rate(first)),
                    ),
            )
            .child(div().w(px(1.)).h(ui_length(16.)).bg(rgb(c.border_subtle)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_end()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .line_height(ui_length(14.))
                            .text_color(rgb(c.subtle_text))
                            .child(second_tag),
                    )
                    .child(
                        div()
                            .text_sm()
                            .line_height(ui_length(16.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(c.text))
                            .truncate()
                            .child(rate(second)),
                    ),
            ),
        None => div()
            .h(ui_length(24.))
            .flex()
            .items_center()
            .text_lg()
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(rgb(c.muted))
            .child("—"),
    };
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_2()
        .p_3p5()
        .rounded_lg()
        .bg(rgb(c.surface))
        .border_1()
        .border_color(rgb(c.border_subtle))
        .child(metric_card_header(label, icon, accent, badge))
        .child(body)
        .child(
            div()
                .text_xs()
                .text_color(rgb(c.subtle_text))
                .truncate()
                .child(detail),
        )
}

fn split_instance_name(name: &str) -> (Option<&str>, &str) {
    match name.split_once(" / ") {
        Some((project, entry)) if !entry.trim().is_empty() => (Some(project.trim()), entry.trim()),
        _ => (None, name),
    }
}

fn render_instance(
    row: &Instance,
    cpu: Option<f64>,
    memory: Option<f64>,
    disk: Option<(f64, f64)>,
    network: Option<(f64, f64)>,
    on_select: impl Fn(&str, &mut Window, &mut gpui::App) + 'static,
) -> impl IntoElement {
    let c = palette();
    let (project_prefix, entry_name) = split_instance_name(&row.name);
    let entry_name = entry_name.to_owned();
    let project_prefix = project_prefix.map(str::to_owned);
    let pid = row.pid.map(|pid| format!("PID {pid}"));
    let processes = row.processes.map(|count| format!("{count} 进程"));
    let meta = [project_prefix, pid, processes]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
    let ports = div()
        .w(ui_length(210.))
        .flex_none()
        .flex()
        .flex_col()
        .gap_1()
        .children(row.listeners.iter().map(|port| {
            let address = if port.address.contains(':') {
                format!("[{}]:{}", port.address, port.port)
            } else {
                format!("{}:{}", port.address, port.port)
            };
            div()
                .flex()
                .items_center()
                .child(
                    div()
                        .px_2()
                        .py_1()
                        .rounded(ui_length(5.))
                        .bg(rgb(c.background))
                        .border_1()
                        .border_color(rgb(c.border_subtle))
                        .font_family("monospace")
                        .text_size(ui_length(11.))
                        .text_color(rgb(c.accent))
                        .truncate()
                        .child(format!("{} {address}", port.protocol.to_uppercase())),
                )
        }))
        .when(row.listeners.is_empty() && row.listeners_complete, |cell| {
            cell.child(div().text_color(rgb(c.subtle_text)).child("无监听端口"))
        })
        .when(!row.listeners_complete, |cell| {
            let label = if row.listeners.is_empty() {
                "端口数据不可用"
            } else {
                "端口数据不完整"
            };
            cell.child(div().text_color(rgb(c.subtle_text)).child(label))
        });

    let config_id = row.config_id.clone();
    let run_id = row.run_id.clone();
    let kind = row.kind.clone();
    let status = row.status.clone();
    let status_color = status_indicator_color(&status);
    let active = is_active_status(&status);
    let cpu_color = match cpu {
        Some(value) if value >= 80.0 => c.warning,
        Some(_) => c.text,
        None => c.muted,
    };
    let cpu_cell = value_cell(72., percent(cpu), cpu_color);
    let mem_value = amount(memory);
    let mem_color = if mem_value == "—" { c.muted } else { c.text };
    let mem_cell = value_cell(88., mem_value, mem_color);
    let disk_cell = pair_cell(124., disk, "读", "写");
    let net_cell = pair_cell(124., network, "收", "发");
    let ports_slot = Rc::new(RefCell::new(Some(ports)));
    let cpu_slot = Rc::new(RefCell::new(Some(cpu_cell)));
    let mem_slot = Rc::new(RefCell::new(Some(mem_cell)));
    let disk_slot = Rc::new(RefCell::new(Some(disk_cell)));
    let net_slot = Rc::new(RefCell::new(Some(net_cell)));

    let on_select = Rc::new(on_select);
    let enter_id = (
        gpui::ElementId::from("runtime-instance-enter"),
        SharedString::from(run_id.clone()),
    );
    animated_enter(enter_id, DURATION_FAST, ease_out_cubic, move |delta| {
        let on_select = Rc::clone(&on_select);
        let ports_slot = Rc::clone(&ports_slot);
        let cpu_slot = Rc::clone(&cpu_slot);
        let mem_slot = Rc::clone(&mem_slot);
        let disk_slot = Rc::clone(&disk_slot);
        let net_slot = Rc::clone(&net_slot);
        let config_id = config_id.clone();
        let run_id = run_id.clone();
        let meta = meta.clone();
        let kind = kind.clone();
        let status = status.clone();
        let entry_name = entry_name.clone();
        let ports = ports_slot.borrow_mut().take().unwrap_or_else(div);
        let cpu_cell = cpu_slot.borrow_mut().take().unwrap_or_else(div);
        let mem_cell = mem_slot.borrow_mut().take().unwrap_or_else(div);
        let disk_cell = disk_slot.borrow_mut().take().unwrap_or_else(div);
        let net_cell = net_slot.borrow_mut().take().unwrap_or_else(div);
        div()
            .opacity(0.45 + 0.55 * delta)
            .mt(lerp_px(-4., 0., delta))
            .child(with_focus_visible(move |show_focus| {
                let config_id = config_id.clone();
                let dot_id = SharedString::from(format!("runtime-instance-dot-{run_id}"));
                let meta = meta.clone();
                let non_running_label = (status != "running").then(|| status_label(&status));
                div()
                    .id((
                        gpui::ElementId::from("runtime-instance"),
                        SharedString::from(run_id),
                    ))
                    .tab_index(0)
                    .when(show_focus, |el| {
                        el.focus(move |style| style.border_1().border_color(rgb(c.accent)))
                    })
                    .flex()
                    .items_start()
                    .gap_3()
                    .px_4()
                    .py_3()
                    .text_xs()
                    .border_b_1()
                    .border_color(rgb(c.border_subtle))
                    .cursor_pointer()
                    .hover(move |style| style.bg(rgb(c.hover)))
                    .active(|style| style.opacity(0.85))
                    .on_click(move |_, window, cx| on_select(&config_id, window, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .min_w_0()
                                    .child(pulse_dot(dot_id, status_color, active, 6.))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(rgb(c.text))
                                            .truncate()
                                            .child(entry_name),
                                    )
                                    .child(kind_badge(&kind)),
                            )
                            .when(non_running_label.is_some() || !meta.is_empty(), |col| {
                                col.child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .min_w_0()
                                        .when_some(non_running_label, |row, label| {
                                            row.child(
                                                div()
                                                    .flex_none()
                                                    .text_color(rgb(status_color))
                                                    .whitespace_nowrap()
                                                    .child(label),
                                            )
                                        })
                                        .when(!meta.is_empty(), |row| {
                                            row.child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .text_color(rgb(c.subtle_text))
                                                    .truncate()
                                                    .child(meta),
                                            )
                                        }),
                                )
                            }),
                    )
                    .child(ports)
                    .child(cpu_cell)
                    .child(mem_cell)
                    .child(disk_cell)
                    .child(net_cell)
                    .into_any_element()
            }))
            .into_any_element()
    })
}

fn value_cell(width: f32, value: String, color: u32) -> gpui::Div {
    div()
        .w(ui_length(width))
        .flex_none()
        .flex()
        .justify_end()
        .font_weight(if value == "—" {
            gpui::FontWeight::NORMAL
        } else {
            gpui::FontWeight::MEDIUM
        })
        .text_color(rgb(color))
        .child(value)
}

fn pair_cell(width: f32, pair: Option<(f64, f64)>, first: &str, second: &str) -> gpui::Div {
    match pair {
        Some((a, b)) => div()
            .w(ui_length(width))
            .flex_none()
            .flex()
            .flex_col()
            .items_end()
            .gap_1()
            .child(pair_row(first, a))
            .child(pair_row(second, b)),
        None => value_cell(width, "—".into(), palette().muted),
    }
}

fn pair_row(label: &str, value: f64) -> gpui::Div {
    let c = palette();
    div()
        .flex()
        .items_center()
        .justify_end()
        .gap_1p5()
        .child(div().text_color(rgb(c.subtle_text)).child(label.to_owned()))
        .child(
            div()
                .min_w(ui_length(68.))
                .flex()
                .justify_end()
                .text_color(rgb(c.text))
                .child(rate(value)),
        )
}

fn delta(values: Option<(u64, u64)>, seconds: f64) -> Option<f64> {
    let (new, old) = values?;
    Some(new.checked_sub(old)? as f64 / seconds)
}

fn disk_rate(new: IoCounters, old: IoCounters, seconds: f64) -> Option<(f64, f64)> {
    Some((
        delta(Some((new.read, old.read)), seconds)?,
        delta(Some((new.write, old.write)), seconds)?,
    ))
}

fn instance_disk_rate(new: &Instance, old: &Instance, seconds: f64) -> Option<(f64, f64)> {
    if let Some((new, old)) = new.io.zip(old.io) {
        return disk_rate(new, old, seconds);
    }
    let (new, old) = new.process_io.as_ref().zip(old.process_io.as_ref())?;
    if new.len() != old.len() {
        return None;
    }
    new.iter()
        .zip(old)
        .try_fold((0., 0.), |(read, write), (new, old)| {
            if (new.pid, new.start_ticks) != (old.pid, old.start_ticks) {
                return None;
            }
            let (r, w) = disk_rate(new.counters, old.counters, seconds)?;
            Some((read + r, write + w))
        })
}

fn network_rate(new: NetworkCounters, old: NetworkCounters, seconds: f64) -> Option<(f64, f64)> {
    Some((
        delta(Some((new.rx, old.rx)), seconds)?,
        delta(Some((new.tx, old.tx)), seconds)?,
    ))
}

fn total_rate<T: Copy>(
    new: &BTreeMap<String, T>,
    old: &BTreeMap<String, T>,
    seconds: f64,
    rate: impl Fn(T, T, f64) -> Option<(f64, f64)>,
) -> Option<(f64, f64)> {
    if new.is_empty() || !new.keys().eq(old.keys()) {
        return None;
    }
    new.values()
        .zip(old.values())
        .try_fold((0., 0.), |(a, b), (&new, &old)| {
            let (first, second) = rate(new, old, seconds)?;
            Some((a + first, b + second))
        })
}

pub(super) fn format_percent(value: Option<f64>) -> String {
    valid_cpu_percent(value).map_or("—".into(), |n| format!("{n:.1}%"))
}

fn percent(value: Option<f64>) -> String {
    format_percent(value)
}

fn amount(value: Option<f64>) -> String {
    value.map_or("—".into(), format_bytes)
}

fn rate(value: f64) -> String {
    format!("{}/s", format_bytes(value))
}

pub(super) fn format_bytes(mut value: f64) -> String {
    for unit in ["B", "KiB", "MiB", "GiB", "TiB"] {
        if value < 1024. || unit == "TiB" {
            return if unit == "B" {
                format!("{value:.0} {unit}")
            } else {
                format!("{value:.1} {unit}")
            };
        }
        value /= 1024.;
    }
    unreachable!()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_instance(
        config_id: &str,
        run_id: &str,
        cpu_percent: Option<f64>,
        memory_bytes: Option<u64>,
    ) -> Instance {
        Instance {
            config_id: config_id.into(),
            run_id: run_id.into(),
            name: "proj / svc".into(),
            kind: "cargo".into(),
            status: "running".into(),
            pid: Some(100),
            processes: Some(1),
            listeners: Vec::new(),
            listeners_complete: true,
            cpu_usec: Some(500),
            cpu_percent,
            memory_bytes,
            io: None,
            process_io: None,
            network: None,
        }
    }

    fn sample_snapshot(sampled_at: Option<u64>, instances: Vec<Instance>) -> Snapshot {
        Snapshot {
            sampled_at,
            instances,
            interfaces: None,
            disks: None,
        }
    }

    #[test]
    fn splits_project_prefix_from_instance_name() {
        assert_eq!(
            split_instance_name("hdgf-server / com.example.App"),
            (Some("hdgf-server"), "com.example.App")
        );
        assert_eq!(split_instance_name("single-entry"), (None, "single-entry"));
        assert_eq!(split_instance_name("proj / "), (None, "proj / "));
    }

    #[test]
    fn formats_bytes_and_rates_with_consistent_units() {
        assert_eq!(format_bytes(0.0), "0 B");
        assert_eq!(format_bytes(512.0), "512 B");
        assert_eq!(format_bytes(1536.0), "1.5 KiB");
        assert_eq!(rate(2.0 * 1024.0 * 1024.0), "2.0 MiB/s");
        assert_eq!(percent(Some(0.0)), "0.0%");
        assert_eq!(percent(Some(12.34)), "12.3%");
        assert_eq!(percent(Some(145.67)), "145.7%");
        assert_eq!(percent(Some(-1.0)), "—");
        assert_eq!(percent(Some(f64::NAN)), "—");
        assert_eq!(percent(None), "—");
    }

    #[test]
    fn delta_and_total_coverage_handle_missing_or_reset_counters() {
        assert_eq!(delta(Some((300, 100)), 2.0), Some(100.0));
        assert_eq!(delta(Some((50, 100)), 2.0), None);
        assert_eq!(delta(None, 2.0), None);

        let mut total = Total::default();
        total.record(Some(10.0));
        total.record(None);
        total.record(Some(15.0));
        assert_eq!(total.get(), Some(25.0));
        assert_eq!(total.coverage_badge(3), "2/3");
    }

    #[test]
    fn runtime_dashboard_rejects_older_samples_and_clears_on_error_or_reset() {
        let mut dashboard = RuntimeDashboard::default();
        let generation = dashboard.generation;

        // First sample: cpu_percent is None (first observation), memory is 0 B (real zero)
        let first = sample_snapshot(
            Some(2000),
            vec![sample_instance("cfg-1", "run-1", None, Some(0))],
        );
        assert!(dashboard.apply_snapshot(generation, Instant::now(), first));
        assert_eq!(dashboard.current.as_ref().unwrap().1.sampled_at, Some(2000));

        // Older sampled_at is rejected
        let stale = sample_snapshot(
            Some(1000),
            vec![sample_instance("cfg-1", "run-1", Some(99.0), Some(999))],
        );
        assert!(!dashboard.apply_snapshot(generation, Instant::now(), stale));
        assert_eq!(dashboard.current.as_ref().unwrap().1.sampled_at, Some(2000));

        // Newer sampled_at updates current snapshot, including > 100% CPU
        let newer = sample_snapshot(
            Some(4000),
            vec![sample_instance("cfg-1", "run-1", Some(164.2), Some(2048))],
        );
        assert!(dashboard.apply_snapshot(generation, Instant::now(), newer));
        assert_eq!(dashboard.current.as_ref().unwrap().1.sampled_at, Some(4000));

        // IPC error clears stale metrics
        dashboard.apply_error(generation, "ipc disconnected".into());
        assert!(dashboard.current.is_none());
        assert!(dashboard.previous.is_none());
        assert_eq!(dashboard.error.as_deref(), Some("ipc disconnected"));

        // Legacy daemon omitting sampled_at and cpu_percent stays accepted and clears error
        let legacy = sample_snapshot(
            None,
            vec![sample_instance("cfg-1", "run-1", None, Some(4096))],
        );
        assert!(dashboard.apply_snapshot(generation, Instant::now(), legacy));
        assert!(!dashboard.has_error());
        assert_eq!(dashboard.current.as_ref().unwrap().1.instances.len(), 1);

        // reset_with_error clears samples and invalidates older generation responses
        dashboard.reset_with_error("transport lost".into());
        assert!(dashboard.current.is_none());
        assert_eq!(dashboard.error.as_deref(), Some("transport lost"));
        assert!(!dashboard.apply_snapshot(
            generation,
            Instant::now(),
            sample_snapshot(
                Some(5000),
                vec![sample_instance("cfg-1", "run-1", Some(10.0), Some(1024))]
            ),
        ));

        // clear_samples wipes everything cleanly
        dashboard.clear_samples();
        assert!(dashboard.current.is_none());
        assert!(dashboard.previous.is_none());
        assert!(!dashboard.has_error());
    }

    #[test]
    fn active_totals_and_trigger_display_handle_zero_partial_legacy_and_disconnect() {
        // Empty snapshot -> NoActive -> muted dashes
        let empty = dedup_instances(&[]);
        let totals = ActiveTotals::from_instances(&empty);
        assert_eq!(totals.active_instances, 0);
        assert_eq!(totals.cpu, MetricTotal::NoActive);
        assert_eq!(totals.memory, MetricTotal::NoActive);
        assert_eq!(
            TriggerTotals::from_active_totals(&totals),
            TriggerTotals::unavailable()
        );

        // Inactive-only snapshot -> NoActive (never sums exited rows)
        let mut exited = sample_instance("cfg-1", "run-1", Some(55.0), Some(1024));
        exited.status = "exited".into();
        let inactive = vec![exited];
        let deduped = dedup_instances(&inactive);
        let totals = ActiveTotals::from_instances(&deduped);
        assert_eq!(totals.active_instances, 0);
        assert_eq!(totals.cpu, MetricTotal::NoActive);
        assert_eq!(totals.memory, MetricTotal::NoActive);

        // Valid zero CPU & 0 B memory -> Complete with real zeros, never treated as missing
        let zero_a = sample_instance("cfg-1", "run-1", Some(0.0), Some(0));
        let zero_b = sample_instance("cfg-2", "run-2", Some(0.0), Some(0));
        let zero_list = vec![zero_a, zero_b];
        let deduped = dedup_instances(&zero_list);
        let totals = ActiveTotals::from_instances(&deduped);
        assert_eq!(
            totals.cpu,
            MetricTotal::Complete {
                total: 0.0,
                active: 2
            }
        );
        assert_eq!(
            totals.memory,
            MetricTotal::Complete {
                total: 0,
                active: 2
            }
        );
        let zero_display = TriggerTotals::from_active_totals(&totals);
        assert_eq!(zero_display.cpu.value, "0.0%");
        assert!(!zero_display.cpu.muted);
        assert_eq!(zero_display.cpu.partial, None);
        assert_eq!(zero_display.memory.value, "0 B");
        assert!(!zero_display.memory.muted);
        assert_eq!(zero_display.memory.partial, None);

        // Deduplicates identical (config_id, run_id), allows >100% CPU, ignores invalid negative/NaN,
        // and marks partial coverage explicitly while keeping full memory coverage separate.
        let inst1 = sample_instance("cfg-1", "run-1", Some(125.5), Some(1024));
        let inst1_dup = sample_instance("cfg-1", "run-1", Some(125.5), Some(1024));
        let mut inst2 = sample_instance("cfg-2", "run-2", None, Some(2048));
        inst2.status = "starting".into();
        let inst3_invalid_cpu = sample_instance("cfg-3", "run-3", Some(f64::NAN), Some(1024));
        let mut inst4_exited = sample_instance("cfg-4", "run-4", Some(88.0), Some(4096));
        inst4_exited.status = "exited".into();

        let mixed = vec![inst1, inst1_dup, inst2, inst3_invalid_cpu, inst4_exited];
        let deduped = dedup_instances(&mixed);
        assert_eq!(deduped.len(), 4);
        let totals = ActiveTotals::from_instances(&deduped);
        assert_eq!(totals.active_instances, 3);
        assert_eq!(
            totals.cpu,
            MetricTotal::Partial {
                total: 125.5,
                sampled: 1,
                active: 3
            }
        );
        assert_eq!(
            totals.memory,
            MetricTotal::Complete {
                total: 4096,
                active: 3
            }
        );
        let mixed_display = TriggerTotals::from_active_totals(&totals);
        assert_eq!(mixed_display.cpu.value, "125.5%");
        assert_eq!(mixed_display.cpu.partial.as_deref(), Some("1/3"));
        assert!(!mixed_display.cpu.muted);
        assert_eq!(mixed_display.memory.value, "4.0 KiB");
        assert_eq!(mixed_display.memory.partial, None);
        assert!(!mixed_display.memory.muted);

        // Legacy daemon without sampled_at and cpu_percent keeps memory visible while CPU is "—"
        let legacy = vec![sample_instance("cfg-1", "run-1", None, Some(2048))];
        let deduped = dedup_instances(&legacy);
        let totals = ActiveTotals::from_instances(&deduped);
        assert_eq!(totals.cpu, MetricTotal::Unavailable);
        assert_eq!(
            totals.memory,
            MetricTotal::Complete {
                total: 2048,
                active: 1
            }
        );
        let legacy_display = TriggerTotals::from_active_totals(&totals);
        assert_eq!(legacy_display.cpu.value, "—");
        assert!(legacy_display.cpu.muted);
        assert_eq!(legacy_display.memory.value, "2.0 KiB");
        assert!(!legacy_display.memory.muted);

        // Disconnected or error state clears stale numbers from trigger totals,
        // and evict_instance drops stopped service without wiping remaining running service
        let mut dashboard = RuntimeDashboard::default();
        let generation = dashboard.generation;
        assert!(dashboard.apply_snapshot(
            generation,
            Instant::now(),
            sample_snapshot(
                Some(2000),
                vec![
                    sample_instance("cfg-1", "run-1", Some(12.0), Some(1024)),
                    sample_instance("cfg-2", "run-2", Some(8.0), Some(2048)),
                ],
            ),
        ));
        let connected_totals = dashboard.trigger_totals(true);
        assert_eq!(connected_totals.cpu.value, "20.0%");
        assert_eq!(connected_totals.memory.value, "3.0 KiB");
        assert_eq!(dashboard.trigger_totals(false), TriggerTotals::unavailable());

        dashboard.evict_instance("cfg-2", "run-2");
        let after_evict = dashboard.trigger_totals(true);
        assert_eq!(after_evict.cpu.value, "12.0%");
        assert_eq!(after_evict.memory.value, "1.0 KiB");
    }
}
