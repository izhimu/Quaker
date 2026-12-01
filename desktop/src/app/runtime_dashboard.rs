use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap, HashSet},
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{Context, Hsla, SharedString, Task, Window, div, prelude::*, px, rgb, rgba};
use quaker_backend::runtime::{Instance, IoCounters, NetworkCounters, Snapshot};

use super::{QuakerApp, Tab, TabPrev, navigate_modal};
use crate::{
    components::{
        empty_state, empty_state_loading, icon_button, kind_badge, svg_icon,
    },
    motion::{
        DURATION_FAST, DURATION_MICRO, DURATION_STANDARD, animated_enter, animated_presence,
        ease_out_cubic, lerp_px, pulse_dot, with_focus_visible,
    },
    theme::{
        ACCENT, ACCENT_HOVER, BACKGROUND, BORDER, BORDER_SUBTLE, HOVER, MUTED, PANEL, SUBTLE_TEXT,
        SUCCESS_BRIGHT, SURFACE, TEXT, WARNING, is_active_status, status_indicator_color,
        status_label, ui_length, with_opacity,
    },
};

const INTERVAL: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(super) struct RuntimeDashboard {
    open: bool,
    current: Option<(Instant, Snapshot)>,
    previous: Option<(Instant, Snapshot)>,
    error: Option<String>,
    generation: u64,
    _poll: Option<Task<()>>,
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
        self.error = None;
        self._poll = None;
    }

    pub(super) fn reset_with_error(&mut self, message: String) {
        self.generation += 1;
        self.current = None;
        self.previous = None;
        self.error = Some(message);
        self._poll = None;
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
    pub(super) fn sync_runtime_dashboard_polling(&mut self, cx: &mut Context<Self>) {
        if !self.runtime_dashboard.open {
            self.runtime_dashboard.clear_samples();
            return;
        }
        if self.runtime_dashboard._poll.is_some() {
            return;
        }
        let Some(client) = self.client.clone() else {
            self.runtime_dashboard.error = Some("无法定位 Quaker 后台".into());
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
                    let still_active = this.runtime_dashboard.open;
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
                            this.runtime_dashboard
                                .apply_error(generation, error.message);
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

    fn open_runtime_dashboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_overlays();
        window.focus(&self.dashboard_focus);
        self.runtime_dashboard.open = true;
        self.sync_runtime_dashboard_polling(cx);
        cx.notify();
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
            .filter(|_| self.runtime_dashboard.error.is_none())
            .map_or_else(
                || self.running_count(),
                |(_, snapshot)| {
                    snapshot
                        .instances
                        .iter()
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
        let focus = self.dashboard_trigger_focus.clone();
        let open = cx.listener(|this, _, window, cx| this.open_runtime_dashboard(window, cx));
        with_focus_visible(move |show_focus| {
            div()
                .id("open-runtime-dashboard")
                .track_focus(&focus)
                .tab_index(0)
                .h(ui_length(26.))
                .px_2()
                .flex()
                .items_center()
                .gap_1p5()
                .rounded_md()
                .when(show_focus, |el| {
                    el.focus(|style| style.border_1().border_color(rgb(ACCENT)))
                })
                .cursor_pointer()
                .hover(|style| style.bg(rgb(HOVER)))
                .active(|style| style.opacity(0.8))
                .on_click(open)
                .child(svg_icon("icons/layers.svg", 14., MUTED))
                .child(pulse_dot("header-running-dot", SUCCESS_BRIGHT, true, 6.))
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(rgb(TEXT))
                        .whitespace_nowrap()
                        .child(running.to_string()),
                )
                .into_any_element()
        })
    }

    pub(super) fn render_runtime_dashboard(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let open = self.runtime_dashboard.open;
        let on_jump = Rc::new(cx.listener(|this, config_id: &str, window, cx| {
            this.jump_to_runtime_instance(config_id.to_string(), window, cx);
        }));
        let body = open.then(|| {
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
                            .bg(rgb(BACKGROUND))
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
                let content = render_snapshot(
                    *sampled_at,
                    snapshot,
                    dashboard.previous.as_ref(),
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
                    |delta| {
                        div()
                            .flex_1()
                            .opacity(delta)
                            .bg(rgb(BACKGROUND))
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

        animated_presence(
            "runtime-dashboard-presence",
            open,
            DURATION_STANDARD,
            DURATION_MICRO,
            move |progress, is_open| {
                let on_close_backdrop = Rc::clone(&on_close_backdrop);
                let on_close_btn = Rc::clone(&on_close_btn);
                let on_tab = Rc::clone(&on_tab);
                let on_tab_prev = Rc::clone(&on_tab_prev);
                let body_slot = Rc::clone(&body_slot);
                let dashboard_focus = dashboard_focus.clone();
                let inner = body_slot.borrow_mut().take().unwrap_or_else(|| div().into_any_element());

                div()
                    .id("runtime-dashboard-backdrop")
                    .absolute()
                    .inset_0()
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
                            .mt(lerp_px(14., 0., progress))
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
                            .border_color(rgb(BORDER))
                            .bg(rgb(PANEL))
                            .shadow_lg()
                            .child(
                                div()
                                    .h(ui_length(54.))
                                    .px_5()
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_3()
                                    .border_b_1()
                                    .border_color(rgb(BORDER))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2p5()
                                            .min_w_0()
                                            .child(
                                                div()
                                                    .w(ui_length(28.))
                                                    .h(ui_length(28.))
                                                    .flex_none()
                                                    .rounded_md()
                                                    .bg(with_opacity(ACCENT, 0.14))
                                                    .border_1()
                                                    .border_color(with_opacity(ACCENT, 0.28))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .child(svg_icon(
                                                        "icons/layers.svg",
                                                        15.,
                                                        ACCENT,
                                                    )),
                                            )
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .flex()
                                                    .flex_col()
                                                    .child(
                                                        div()
                                                            .text_sm()
                                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                                            .text_color(rgb(TEXT))
                                                            .child("运行看板"),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .text_color(rgb(MUTED))
                                                            .truncate()
                                                            .child("托管实例实时资源、监听端口与 I/O 吞吐 · 每 2 秒自动采样"),
                                                    ),
                                            ),
                                    )
                                    .child(icon_button(
                                        "close-runtime-dashboard",
                                        "icons/x.svg",
                                        is_open,
                                        move |event, window, cx| {
                                            on_close_btn(event, window, cx)
                                        },
                                    )),
                            )
                            .child(inner),
                    )
                    .into_any_element()
            },
        )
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
    let totals = ActiveTotals::from_instances(&unique_instances);
    let (mut read, mut write) = (Total::default(), Total::default());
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
    let (disk_label, disk_badge) = if instance_disk.is_some() {
        ("实例磁盘 I/O", read.coverage_badge(count))
    } else {
        (
            "本机磁盘 I/O",
            snapshot
                .disks
                .as_ref()
                .map_or_else(|| "—".into(), |d| format!("{} 盘", d.len())),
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

    let cpu_summary = build_cpu_summary(&totals.cpu, snapshot.sampled_at.is_some());
    let mem_summary = build_memory_summary(&totals.memory);

    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .p_5()
        .gap_3()
        .bg(rgb(BACKGROUND))
        .child(
            div()
                .flex()
                .flex_none()
                .gap_3()
                .child(summary_total_card(cpu_summary))
                .child(summary_total_card(mem_summary)),
        )
        .child(
            div()
                .flex()
                .flex_none()
                .gap_3()
                .child(telemetry_strip_card(
                    disk_label,
                    "icons/layers.svg",
                    WARNING,
                    disk_badge,
                    instance_disk.or(local_disk),
                    "读",
                    "写",
                ))
                .child(telemetry_strip_card(
                    "本机网络",
                    "icons/terminal.svg",
                    ACCENT_HOVER,
                    net_badge,
                    local_network,
                    "收",
                    "发",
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
                .border_color(rgb(BORDER_SUBTLE))
                .bg(rgb(SURFACE))
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .px_4()
                        .h(ui_length(42.))
                        .bg(rgb(PANEL))
                        .border_b_1()
                        .border_color(rgb(BORDER_SUBTLE))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(rgb(TEXT))
                                        .child("托管实例"),
                                )
                                .when(active_running > 0, |row| {
                                    row.child(summary_pill(
                                        format!("{active_running} 运行中"),
                                        SUCCESS_BRIGHT,
                                    ))
                                })
                                .when(active_transitional > 0, |row| {
                                    row.child(summary_pill(
                                        format!("{active_transitional} 构建/过渡"),
                                        WARNING,
                                    ))
                                })
                                .child(
                                    div()
                                        .px_2()
                                        .py_0p5()
                                        .rounded_full()
                                        .bg(rgb(BACKGROUND))
                                        .border_1()
                                        .border_color(rgb(BORDER_SUBTLE))
                                        .text_xs()
                                        .text_color(rgb(MUTED))
                                        .child(format!("{count} 实例 · {port_summary}")),
                                ),
                        )
                        .when(count > 0, |header| {
                            header.child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(SUBTLE_TEXT))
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
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap_3()
        .px_4()
        .py_2()
        .bg(rgb(BACKGROUND))
        .border_b_1()
        .border_color(rgb(BORDER_SUBTLE))
        .text_xs()
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(rgb(SUBTLE_TEXT))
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

struct TotalCardModel {
    label: &'static str,
    icon: &'static str,
    accent: u32,
    border_tint: Option<u32>,
    badge: String,
    badge_tone: Option<u32>,
    value: String,
    value_muted: bool,
    detail: String,
    detail_color: u32,
}

fn build_cpu_summary(total: &MetricTotal<f64>, has_sampled_at: bool) -> TotalCardModel {
    match total {
        MetricTotal::NoActive => TotalCardModel {
            label: "运行项目 CPU 合计",
            icon: "icons/sliders.svg",
            accent: ACCENT,
            border_tint: None,
            badge: "无活动项目".into(),
            badge_tone: None,
            value: "—".into(),
            value_muted: true,
            detail: "当前没有运行中的项目实例".into(),
            detail_color: SUBTLE_TEXT,
        },
        MetricTotal::Unavailable => TotalCardModel {
            label: "运行项目 CPU 合计",
            icon: "icons/sliders.svg",
            accent: ACCENT,
            border_tint: None,
            badge: "暂无数据".into(),
            badge_tone: None,
            value: "—".into(),
            value_muted: true,
            detail: if has_sampled_at {
                "等待第 2 份采样完成以计算 CPU".into()
            } else {
                "后台暂未上报 CPU 采样".into()
            },
            detail_color: SUBTLE_TEXT,
        },
        MetricTotal::Partial {
            total,
            sampled,
            active,
        } => TotalCardModel {
            label: "运行项目 CPU 合计",
            icon: "icons/sliders.svg",
            accent: ACCENT,
            border_tint: Some(WARNING),
            badge: format!("仅已采样 {sampled}/{active}"),
            badge_tone: Some(WARNING),
            value: format!("{total:.1}%"),
            value_muted: false,
            detail: format!("仅覆盖已采样 {sampled} / {active} 个活动项目 · 单核 100%"),
            detail_color: WARNING,
        },
        MetricTotal::Complete { total, active } => TotalCardModel {
            label: "运行项目 CPU 合计",
            icon: "icons/sliders.svg",
            accent: ACCENT,
            border_tint: Some(ACCENT),
            badge: format!("已采样 {active}/{active}"),
            badge_tone: Some(SUCCESS_BRIGHT),
            value: format!("{total:.1}%"),
            value_muted: false,
            detail: format!("已聚合全部 {active} 个活动项目 · 单核 100%"),
            detail_color: SUBTLE_TEXT,
        },
    }
}

fn build_memory_summary(total: &MetricTotal<u128>) -> TotalCardModel {
    match total {
        MetricTotal::NoActive => TotalCardModel {
            label: "运行项目内存合计",
            icon: "icons/box.svg",
            accent: SUCCESS_BRIGHT,
            border_tint: None,
            badge: "无活动项目".into(),
            badge_tone: None,
            value: "—".into(),
            value_muted: true,
            detail: "当前没有运行中的项目实例".into(),
            detail_color: SUBTLE_TEXT,
        },
        MetricTotal::Unavailable => TotalCardModel {
            label: "运行项目内存合计",
            icon: "icons/box.svg",
            accent: SUCCESS_BRIGHT,
            border_tint: None,
            badge: "暂无数据".into(),
            badge_tone: None,
            value: "—".into(),
            value_muted: true,
            detail: "暂未采到活动项目内存用量数据".into(),
            detail_color: SUBTLE_TEXT,
        },
        MetricTotal::Partial {
            total,
            sampled,
            active,
        } => TotalCardModel {
            label: "运行项目内存合计",
            icon: "icons/box.svg",
            accent: SUCCESS_BRIGHT,
            border_tint: Some(WARNING),
            badge: format!("仅已采样 {sampled}/{active}"),
            badge_tone: Some(WARNING),
            value: format_bytes(*total as f64),
            value_muted: false,
            detail: format!("内存用量 · 仅覆盖已采样 {sampled} / {active} 个活动项目"),
            detail_color: WARNING,
        },
        MetricTotal::Complete { total, active } => TotalCardModel {
            label: "运行项目内存合计",
            icon: "icons/box.svg",
            accent: SUCCESS_BRIGHT,
            border_tint: Some(SUCCESS_BRIGHT),
            badge: format!("已采样 {active}/{active}"),
            badge_tone: Some(SUCCESS_BRIGHT),
            value: format_bytes(*total as f64),
            value_muted: false,
            detail: format!("内存用量 · 已聚合全部 {active} 个活动项目"),
            detail_color: SUBTLE_TEXT,
        },
    }
}

fn summary_total_card(model: TotalCardModel) -> gpui::Div {
    let border_color = match model.border_tint {
        Some(color) => with_opacity(color, 0.34),
        None => rgb(BORDER_SUBTLE).into(),
    };
    let (badge_bg, badge_border, badge_text): (Hsla, Hsla, Hsla) = match model.badge_tone {
        Some(color) => (
            with_opacity(color, 0.14),
            with_opacity(color, 0.32),
            rgb(color).into(),
        ),
        None => (
            rgb(BACKGROUND).into(),
            rgb(BORDER_SUBTLE).into(),
            rgb(SUBTLE_TEXT).into(),
        ),
    };

    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_2()
        .px_4()
        .py_3()
        .rounded_lg()
        .bg(rgb(SURFACE))
        .border_1()
        .border_color(border_color)
        .child(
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
                                .w(ui_length(24.))
                                .h(ui_length(24.))
                                .flex_none()
                                .rounded_md()
                                .bg(with_opacity(model.accent, 0.16))
                                .border_1()
                                .border_color(with_opacity(model.accent, 0.28))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(svg_icon(model.icon, 13., model.accent)),
                        )
                        .child(
                            div()
                                .text_xs()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(rgb(TEXT))
                                .truncate()
                                .child(model.label),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .px_2()
                        .py_0p5()
                        .rounded_full()
                        .bg(badge_bg)
                        .border_1()
                        .border_color(badge_border)
                        .text_xs()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(badge_text)
                        .whitespace_nowrap()
                        .child(model.badge),
                ),
        )
        .child(
            div()
                .text_size(ui_length(22.))
                .line_height(ui_length(26.))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(rgb(if model.value_muted { MUTED } else { TEXT }))
                .truncate()
                .child(model.value),
        )
        .child(
            div()
                .text_xs()
                .text_color(rgb(model.detail_color))
                .truncate()
                .child(model.detail),
        )
}

fn telemetry_strip_card(
    label: &'static str,
    icon: &'static str,
    accent: u32,
    badge: String,
    pair: Option<(f64, f64)>,
    first_tag: &'static str,
    second_tag: &'static str,
) -> gpui::Div {
    let values = match pair {
        Some((first, second)) => div()
            .flex()
            .items_center()
            .gap_2p5()
            .min_w_0()
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap_1()
                    .min_w_0()
                    .child(div().text_xs().text_color(rgb(SUBTLE_TEXT)).child(first_tag))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(TEXT))
                            .whitespace_nowrap()
                            .child(rate(first)),
                    ),
            )
            .child(div().w(px(1.)).h(ui_length(12.)).bg(rgb(BORDER_SUBTLE)))
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap_1()
                    .min_w_0()
                    .child(div().text_xs().text_color(rgb(SUBTLE_TEXT)).child(second_tag))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(TEXT))
                            .whitespace_nowrap()
                            .child(rate(second)),
                    ),
            ),
        None => div()
            .text_xs()
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(rgb(MUTED))
            .child("—"),
    };

    div()
        .flex_1()
        .min_w_0()
        .h(ui_length(40.))
        .px_3p5()
        .rounded_lg()
        .bg(rgb(SURFACE))
        .border_1()
        .border_color(rgb(BORDER_SUBTLE))
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .min_w_0()
                .child(svg_icon(icon, 13., accent))
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(rgb(MUTED))
                        .truncate()
                        .child(label),
                )
                .child(
                    div()
                        .flex_none()
                        .px_1p5()
                        .py_0p5()
                        .rounded_sm()
                        .bg(rgb(BACKGROUND))
                        .border_1()
                        .border_color(rgb(BORDER_SUBTLE))
                        .text_xs()
                        .text_color(rgb(SUBTLE_TEXT))
                        .whitespace_nowrap()
                        .child(badge),
                ),
        )
        .child(values)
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
                .min_w_0()
                .flex()
                .items_center()
                .gap_1p5()
                .child(
                    div()
                        .flex_none()
                        .px_1p5()
                        .py_0p5()
                        .rounded_sm()
                        .bg(rgb(BACKGROUND))
                        .border_1()
                        .border_color(rgb(BORDER_SUBTLE))
                        .text_size(ui_length(10.))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(rgb(SUBTLE_TEXT))
                        .child(port.protocol.to_uppercase()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(rgb(TEXT))
                        .truncate()
                        .child(address),
                )
        }))
        .when(row.listeners.is_empty() && row.listeners_complete, |cell| {
            cell.child(div().text_color(rgb(SUBTLE_TEXT)).child("无监听端口"))
        })
        .when(!row.listeners_complete, |cell| {
            let label = if row.listeners.is_empty() {
                "端口数据不可用"
            } else {
                "端口数据不完整"
            };
            cell.child(div().text_color(rgb(SUBTLE_TEXT)).child(label))
        });

    let config_id = row.config_id.clone();
    let run_id = row.run_id.clone();
    let kind = row.kind.clone();
    let status = row.status.clone();
    let status_color = status_indicator_color(&status);
    let active = is_active_status(&status);
    let cpu_color = match cpu {
        Some(value) if value >= 80.0 => WARNING,
        Some(_) => TEXT,
        None => MUTED,
    };
    let cpu_cell = value_cell(72., percent(cpu), cpu_color);
    let mem_value = amount(memory);
    let mem_color = if mem_value == "—" { MUTED } else { TEXT };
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
                        el.focus(|style| style.border_1().border_color(rgb(ACCENT)))
                    })
                    .flex()
                    .items_start()
                    .gap_3()
                    .px_4()
                    .py_3()
                    .text_xs()
                    .border_b_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .cursor_pointer()
                    .hover(|style| style.bg(rgb(HOVER)))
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
                                            .text_color(rgb(TEXT))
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
                                                    .text_color(rgb(SUBTLE_TEXT))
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
        None => value_cell(width, "—".into(), MUTED),
    }
}

fn pair_row(label: &str, value: f64) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .justify_end()
        .gap_1p5()
        .child(div().text_color(rgb(SUBTLE_TEXT)).child(label.to_owned()))
        .child(
            div()
                .min_w(ui_length(68.))
                .flex()
                .justify_end()
                .text_color(rgb(TEXT))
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
    fn active_totals_deduplicate_filter_inactive_preserve_zero_and_distinguish_partial() {
        // Empty snapshot -> NoActive
        let empty = dedup_instances(&[]);
        let totals = ActiveTotals::from_instances(&empty);
        assert_eq!(totals.active_instances, 0);
        assert_eq!(totals.cpu, MetricTotal::NoActive);
        assert_eq!(totals.memory, MetricTotal::NoActive);
        assert_eq!(build_cpu_summary(&totals.cpu, true).badge, "无活动项目");
        assert_eq!(build_memory_summary(&totals.memory).badge, "无活动项目");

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
        assert_eq!(build_cpu_summary(&totals.cpu, true).value, "0.0%");
        assert_eq!(build_memory_summary(&totals.memory).value, "0 B");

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
        let cpu_card = build_cpu_summary(&totals.cpu, true);
        assert_eq!(cpu_card.value, "125.5%");
        assert_eq!(cpu_card.badge, "仅已采样 1/3");
        assert!(cpu_card.detail.contains("仅覆盖已采样 1 / 3"));

        let mem_card = build_memory_summary(&totals.memory);
        assert_eq!(mem_card.value, "4.0 KiB");
        assert_eq!(mem_card.badge, "已采样 3/3");
        assert!(mem_card.detail.contains("内存用量"));
        assert!(!mem_card.detail.contains("常驻内存"));

        let mem_partial = build_memory_summary(&MetricTotal::Partial {
            total: 2048,
            sampled: 1,
            active: 2,
        });
        assert_eq!(mem_partial.badge, "仅已采样 1/2");
        assert!(mem_partial.detail.contains("内存用量"));
        assert!(mem_partial.detail.contains("仅覆盖已采样 1 / 2"));

        // Legacy daemon without sampled_at and cpu_percent -> Unavailable CPU with distinct message
        let legacy = vec![sample_instance("cfg-1", "run-1", None, None)];
        let deduped = dedup_instances(&legacy);
        let totals = ActiveTotals::from_instances(&deduped);
        assert_eq!(totals.cpu, MetricTotal::Unavailable);
        assert_eq!(totals.memory, MetricTotal::Unavailable);
        assert_eq!(
            build_cpu_summary(&totals.cpu, false).detail,
            "后台暂未上报 CPU 采样"
        );
        assert_eq!(
            build_cpu_summary(&totals.cpu, true).detail,
            "等待第 2 份采样完成以计算 CPU"
        );
        assert_eq!(
            build_memory_summary(&totals.memory).detail,
            "暂未采到活动项目内存用量数据"
        );
    }
}
