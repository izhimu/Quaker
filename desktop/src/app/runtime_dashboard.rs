use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap},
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

pub(super) struct RuntimeDashboard {
    current: Option<(Instant, Snapshot)>,
    previous: Option<(Instant, Snapshot)>,
    error: Option<String>,
    _poll: Option<Task<()>>,
}

impl QuakerApp {
    fn open_runtime_dashboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_overlays();
        window.focus(&self.dashboard_focus);
        let poll = self.client.clone().map(|client| {
            cx.spawn(async move |this, cx| {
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
                        let Some(dashboard) = &mut this.runtime_dashboard else {
                            return false;
                        };
                        match result {
                            Ok(sample) => {
                                dashboard.previous = dashboard.current.replace(sample);
                                dashboard.error = None;
                            }
                            Err(error) => {
                                dashboard.current = None;
                                dashboard.previous = None;
                                dashboard.error = Some(error.message);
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
            })
        });
        self.runtime_dashboard = Some(RuntimeDashboard {
            current: None,
            previous: None,
            error: poll.is_none().then(|| "无法定位 Quaker 后台".into()),
            _poll: poll,
        });
        cx.notify();
    }

    fn jump_to_runtime_instance(
        &mut self,
        config_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.runtime_dashboard = None;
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
        self.runtime_dashboard = None;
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
            .as_ref()
            .and_then(|dashboard| dashboard.current.as_ref())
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
        let open = self.runtime_dashboard.is_some();
        let on_jump = Rc::new(cx.listener(|this, config_id: &str, window, cx| {
            this.jump_to_runtime_instance(config_id.to_string(), window, cx);
        }));
        let body = self.runtime_dashboard.as_ref().map(|dashboard| {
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
        .map(|row| (row.run_id.as_str(), row))
        .collect();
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
    let rows: Vec<_> = snapshot
        .instances
        .iter()
        .map(|row| {
            match row.status.as_str() {
                "running" => active_running += 1,
                "building" | "starting" | "stopping" => active_transitional += 1,
                _ => {}
            }
            let old = old_rows.get(row.run_id.as_str()).copied();
            let elapsed = seconds.unwrap_or(1.);
            let cpu_pct = delta(row.cpu_usec.zip(old.and_then(|r| r.cpu_usec)), elapsed)
                .map(|usec| usec / 10_000.);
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
    let cpu_sub = if previous.is_none() {
        "等待第 2 份样本计算速率".to_string()
    } else {
        format!("已采样 {} / {count} 个实例", cpu.count)
    };
    let mem_sub = format!("常驻内存 · 已采样 {} / {count}", memory.count);

    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .p_5()
        .gap_3p5()
        .bg(rgb(BACKGROUND))
        .child(
            div()
                .flex()
                .flex_none()
                .gap_3()
                .child(metric_card_single(
                    "实例 CPU",
                    "icons/sliders.svg",
                    ACCENT,
                    cpu.coverage_badge(count),
                    percent(cpu.get()),
                    cpu_sub,
                ))
                .child(metric_card_single(
                    "实例内存",
                    "icons/box.svg",
                    SUCCESS_BRIGHT,
                    memory.coverage_badge(count),
                    amount(memory.get()),
                    mem_sub,
                ))
                .child(metric_card_pair(
                    disk_label,
                    "icons/layers.svg",
                    WARNING,
                    disk_badge,
                    instance_disk.or(local_disk),
                    "读",
                    "写",
                    disk_detail,
                ))
                .child(metric_card_pair(
                    "本机网络",
                    "icons/terminal.svg",
                    ACCENT_HOVER,
                    net_badge,
                    local_network,
                    "收",
                    "发",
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

fn metric_card_header(
    label: &'static str,
    icon: &'static str,
    accent: u32,
    badge: String,
) -> gpui::Div {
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
                        .text_color(rgb(MUTED))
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
                .bg(rgb(BACKGROUND))
                .border_1()
                .border_color(rgb(BORDER_SUBTLE))
                .text_xs()
                .text_color(rgb(SUBTLE_TEXT))
                .whitespace_nowrap()
                .child(badge),
        )
}

fn metric_card_single(
    label: &'static str,
    icon: &'static str,
    accent: u32,
    badge: String,
    value: String,
    detail: String,
) -> gpui::Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_2()
        .p_3p5()
        .rounded_lg()
        .bg(rgb(SURFACE))
        .border_1()
        .border_color(rgb(BORDER_SUBTLE))
        .child(metric_card_header(label, icon, accent, badge))
        .child(
            div()
                .text_lg()
                .line_height(ui_length(24.))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(rgb(if value == "—" { MUTED } else { TEXT }))
                .truncate()
                .child(value),
        )
        .child(
            div()
                .text_xs()
                .text_color(rgb(SUBTLE_TEXT))
                .truncate()
                .child(detail),
        )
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
                    .items_baseline()
                    .gap_1()
                    .child(div().text_xs().text_color(rgb(SUBTLE_TEXT)).child(first_tag))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(TEXT))
                            .truncate()
                            .child(rate(first)),
                    ),
            )
            .child(div().w(px(1.)).h(ui_length(16.)).bg(rgb(BORDER_SUBTLE)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_baseline()
                    .gap_1()
                    .child(div().text_xs().text_color(rgb(SUBTLE_TEXT)).child(second_tag))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(TEXT))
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
            .text_color(rgb(MUTED))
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
        .bg(rgb(SURFACE))
        .border_1()
        .border_color(rgb(BORDER_SUBTLE))
        .child(metric_card_header(label, icon, accent, badge))
        .child(body)
        .child(
            div()
                .text_xs()
                .text_color(rgb(SUBTLE_TEXT))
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

fn percent(value: Option<f64>) -> String {
    value.map_or("—".into(), |n| format!("{n:.1}%"))
}

fn amount(value: Option<f64>) -> String {
    value.map_or("—".into(), bytes)
}

fn rate(value: f64) -> String {
    format!("{}/s", bytes(value))
}

fn bytes(mut value: f64) -> String {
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
        assert_eq!(bytes(512.0), "512 B");
        assert_eq!(bytes(1536.0), "1.5 KiB");
        assert_eq!(rate(2.0 * 1024.0 * 1024.0), "2.0 MiB/s");
        assert_eq!(percent(Some(12.34)), "12.3%");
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
}
