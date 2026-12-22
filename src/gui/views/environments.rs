use std::{rc::Rc, time::Duration};

use gpui::{Context, Entity, SharedString, Task, Window, div, prelude::*, px, rgb};
use crate::env::{
    EnvCategory, EnvCheckSnapshot, EnvInstallJob, EnvItem, EnvSource, EnvStatus, InstallPhase,
    MirrorPreset, ResolutionPolicy,
};
use serde_json::json;

use super::{
    NotificationKind, QuakerApp,
    settings::{
        SettingsTab, copyable_path_row, describe_download_progress, kv_row,
        render_update_progress, settings_card, settings_notice_banner, settings_page_header,
        settings_toggle_row,
    },
};
use perch_ui::{
    TextInput,
    motion::{
        DURATION_FAST, DURATION_STANDARD, animated_collapse, animated_presence, lerp_px,
        spinning_icon,
    },
};
use crate::gui::{
    components::{
        danger_button, primary_button, secondary_button, segmented_bar, segmented_tab,
        spinning_secondary_button, status_badge, svg_icon, toggle_switch,
    },
    ipc::IpcError,
    theme::{palette, ui_length, with_opacity},
};

const ENV_POLL_INTERVAL: Duration = Duration::from_millis(150);

#[derive(Clone, Debug)]
pub(super) struct ToolchainAlert {
    pub(super) config_id: Option<String>,
    pub(super) env_id: Option<String>,
    pub(super) message: String,
}

#[derive(Default)]
pub(super) struct EnvCheckState {
    task: Option<Task<()>>,
    error: Option<IpcError>,
}

impl EnvCheckState {
    fn can_start(&self, refresh: bool) -> bool {
        self.task.is_none()
            && (refresh || self.error.as_ref().is_none_or(|e| {
                e.code != IpcError::BACKEND_UPDATE_REQUIRED
            }))
    }
}

pub(super) struct EnvUiState {
    pub(super) snapshot: Option<EnvCheckSnapshot>,
    pub(super) preflight_skipped: bool,
    pub(super) check: EnvCheckState,
    pub(super) jobs: Vec<EnvInstallJob>,
    pub(super) filter_enabled_only: bool,
    pub(super) dep_confirm_env: Option<String>,
    pub(super) highlighted_env: Option<String>,
    pub(super) custom_mirror_input: Entity<TextInput>,
    pub(super) custom_mirror_open: bool,
    pub(super) uninstall_confirm: Option<(String, String)>,
    pub(super) last_uninstall_confirm: Option<(String, String)>,
    pub(super) poll_task: Option<Task<()>>,
}

impl EnvUiState {
    pub(super) fn new(cx: &mut Context<QuakerApp>) -> Self {
        let custom_mirror_input =
            cx.new(|cx| TextInput::new(cx, "", "https://mirrors.example.com"));
        Self {
            snapshot: None,
            preflight_skipped: false,
            check: EnvCheckState::default(),
            jobs: Vec::new(),
            filter_enabled_only: false,
            dep_confirm_env: None,
            highlighted_env: None,
            custom_mirror_input,
            custom_mirror_open: false,
            uninstall_confirm: None,
            last_uninstall_confirm: None,
            poll_task: None,
        }
    }

    pub(super) fn has_active_jobs(&self) -> bool {
        self.jobs.iter().any(|j| !j.phase.is_terminal())
    }

    pub(super) fn active_job_for(&self, env_id: &str) -> Option<&EnvInstallJob> {
        self.jobs
            .iter()
            .rev()
            .find(|j| j.env_id == env_id && !j.phase.is_terminal())
    }
}

pub(super) fn parse_toolchain_missing_env_id(message: &str) -> Option<String> {
    let start = message.find('[')? + 1;
    let end = start + message[start..].find(']')?;
    let id = message[start..end].trim();
    (!id.is_empty()).then(|| id.to_owned())
}

fn source_label(source: EnvSource) -> &'static str {
    match source {
        EnvSource::ConfigOverride => "配置指定",
        EnvSource::SystemPath => "系统 PATH",
        EnvSource::UserManager => "用户工具目录",
        EnvSource::QuakerManaged => "Quaker 托管",
    }
}

fn category_tag(category: EnvCategory, label: &str) -> SharedString {
    match category {
        EnvCategory::Runtime => format!("{label} · 运行时").into(),
        EnvCategory::BuildTool => format!("{label} · 构建工具").into(),
        EnvCategory::PackageManager => format!("{label} · 包管理器").into(),
    }
}

fn missing_dependencies<'a>(item: &EnvItem, all: &'a [EnvItem]) -> Vec<&'a EnvItem> {
    item.dependencies
        .iter()
        .filter_map(|dep_id| all.iter().find(|candidate| &candidate.id == dep_id))
        .filter(|dep| matches!(dep.status, EnvStatus::Missing | EnvStatus::Disabled))
        .collect()
}

impl QuakerApp {
    pub(super) fn env_nav_dot(&self) -> Option<u32> {
        let c = palette();
        if self.env_ui.has_active_jobs() {
            return Some(c.accent);
        }
        let snapshot = self.env_ui.snapshot.as_ref()?;
        let has_missing_needed = snapshot.environments.iter().any(|item| {
            item.enabled
                && item.related_projects > 0
                && matches!(item.status, EnvStatus::Missing | EnvStatus::Partial)
        });
        has_missing_needed.then_some(c.warning)
    }

    pub(super) fn header_env_badge(&self) -> Option<String> {
        let job = self.env_ui.jobs.iter().find(|j| !j.phase.is_terminal())?;
        let suffix = match (job.downloaded_bytes, job.total_bytes) {
            (Some(d), Some(t)) if t > 0 => {
                format!("{:.0}%", (d as f64 / t as f64 * 100.0).clamp(0.0, 100.0))
            }
            _ => match job.phase {
                InstallPhase::Verifying => "校验中".into(),
                InstallPhase::Extracting | InstallPhase::Configuring => "配置中".into(),
                _ => "安装中".into(),
            },
        };
        Some(format!("安装 {} · {suffix}", job.env_name))
    }

    pub(super) fn open_environments_settings(
        &mut self,
        highlight_env_id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.env_ui.highlighted_env = highlight_env_id;
        self.settings_open = true;
        self.select_settings_tab(SettingsTab::Environments, cx);
        window.focus(&self.settings_focus, cx);
        cx.notify();
    }

    pub(super) fn check_environments(&mut self, refresh: bool, cx: &mut Context<Self>) {
        if !self.env_ui.check.can_start(refresh) {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        self.env_ui.check.error = None;
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { client.env_check(refresh) });
        self.env_ui.check.task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.env_ui.check.task = None;
                match result {
                    Ok(Some(snapshot)) => {
                        this.env_ui.preflight_skipped = false;
                        this.env_ui.custom_mirror_open = snapshot.mirror == MirrorPreset::Custom;
                        if let Some(url) = &snapshot.custom_mirror_url {
                            let existing = this.env_ui.custom_mirror_input.read(cx).text().to_owned();
                            if existing.is_empty() {
                                this.env_ui
                                    .custom_mirror_input
                                    .update(cx, |input, cx| input.set_text(url, cx));
                            }
                        }
                        if let Some(alert) = &this.toolchain_alert
                            && let Some(env_id) = &alert.env_id
                            && snapshot.environments.iter().any(|item| {
                                &item.id == env_id && item.status == EnvStatus::Available
                            })
                        {
                            this.toolchain_alert = None;
                        }
                        this.env_ui.snapshot = Some(snapshot);
                        if refresh && this.settings_open && this.settings_tab == SettingsTab::Environments {
                            this.settings_feedback =
                                Some((NotificationKind::Info, "已完成运行环境检测".into()));
                        }
                    }
                    Ok(None) => {
                        this.env_ui.preflight_skipped = true;
                        if let Some(snapshot) = &mut this.env_ui.snapshot {
                            snapshot.auto_preflight_check = false;
                        }
                    }
                    Err(error) => {
                        this.env_ui.check.error = Some(error);
                    }
                }
                cx.notify();
            });
        }));
    }

    pub(super) fn configure_env(
        &mut self,
        params: serde_json::Value,
        feedback: &'static str,
        recheck: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = self.client.clone() else {
            return;
        };
        if let Some(snap) = &mut self.env_ui.snapshot {
            if let Some(auto) = params.get("auto_preflight_check").and_then(|v| v.as_bool()) {
                snap.auto_preflight_check = auto;
            }
            if let Some(scan) = params.get("scan_user_managers").and_then(|v| v.as_bool()) {
                snap.scan_user_managers = scan;
            }
            if let Some(policy) = params.get("policy").and_then(|v| v.as_str()) {
                snap.policy = if policy == "managed_first" {
                    ResolutionPolicy::ManagedFirst
                } else {
                    ResolutionPolicy::SystemFirst
                };
            }
            if let Some(mirror) = params.get("mirror").and_then(|v| v.as_str()) {
                snap.mirror = match mirror {
                    "cn" => MirrorPreset::Cn,
                    "custom" => MirrorPreset::Custom,
                    _ => MirrorPreset::Official,
                };
                self.env_ui.custom_mirror_open = snap.mirror == MirrorPreset::Custom;
            }
            if let Some(pair) = params.get("toggle_env").and_then(|v| v.as_array())
                && let (Some(id), Some(enabled)) = (
                    pair.first().and_then(|v| v.as_str()),
                    pair.get(1).and_then(|v| v.as_bool()),
                )
                && let Some(item) = snap.environments.iter_mut().find(|e| e.id == id)
            {
                item.enabled = enabled;
                if !enabled {
                    item.status = EnvStatus::Disabled;
                    item.version = None;
                    item.source = None;
                    item.path = None;
                    item.home_dir = None;
                    item.hint = Some("已关闭检查；需要时可随时打开开关".into());
                } else {
                    item.hint = Some("正在检测…".into());
                }
            }
        }
        self.settings_feedback = Some((NotificationKind::Info, feedback.into()));
        cx.notify();

        let task = cx
            .background_executor()
            .spawn(async move { client.env_configure(params) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(_) => {
                        if recheck {
                            this.check_environments(true, cx);
                        }
                    }
                    Err(error) => {
                        this.settings_feedback = Some((NotificationKind::Error, error.message));
                        this.check_environments(false, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn start_env_install(
        &mut self,
        env_id: String,
        include_deps: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = self.client.clone() else {
            return;
        };
        self.env_ui.dep_confirm_env = None;
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { client.env_install(&env_id, None, include_deps) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(job) => {
                        this.env_ui.jobs.retain(|j| j.job_id != job.job_id);
                        this.env_ui.jobs.push(job);
                        this.ensure_env_poll_task(cx);
                    }
                    Err(error) => {
                        this.settings_feedback = Some((NotificationKind::Error, error.message));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn cancel_env_install(&mut self, job_id: String, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let task = cx
            .background_executor()
            .spawn(async move { client.env_cancel_install(&job_id) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(job) => {
                        if let Some(existing) = this
                            .env_ui
                            .jobs
                            .iter_mut()
                            .find(|j| j.job_id == job.job_id)
                        {
                            *existing = job;
                        }
                    }
                    Err(error) => {
                        this.settings_feedback = Some((NotificationKind::Error, error.message));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn confirm_uninstall_env(&mut self, env_id: String, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        self.env_ui.uninstall_confirm = None;
        let task = cx
            .background_executor()
            .spawn(async move { client.env_uninstall(&env_id) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(()) => {
                        this.settings_feedback = Some((
                            NotificationKind::Info,
                            "已移除 Quaker 托管的工具链".into(),
                        ));
                        this.check_environments(true, cx);
                    }
                    Err(error) => {
                        this.settings_feedback = Some((NotificationKind::Error, error.message));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn ensure_env_poll_task(&mut self, cx: &mut Context<Self>) {
        if self.env_ui.poll_task.is_some() || !self.env_ui.has_active_jobs() {
            return;
        }
        self.env_ui.poll_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(ENV_POLL_INTERVAL).await;
                let Some(client) = this.update(cx, |this, _| this.client.clone()).ok().flatten()
                else {
                    break;
                };
                let status = cx
                    .background_executor()
                    .spawn(async move { client.env_install_status(None) })
                    .await;
                let keep_polling = this
                    .update(cx, |this, cx| {
                        let Ok(jobs) = status else {
                            this.env_ui.poll_task = None;
                            return false;
                        };
                        let prev_active = this.env_ui.has_active_jobs();
                        for job in &jobs {
                            if let Some(prev) = this
                                .env_ui
                                .jobs
                                .iter()
                                .find(|j| j.job_id == job.job_id)
                                && !prev.phase.is_terminal()
                                && job.phase.is_terminal()
                            {
                                match job.phase {
                                    InstallPhase::Done => {
                                        let msg = format!("{} 安装完成，已立即可用", job.env_name);
                                        this.push_notification(NotificationKind::Info, msg.clone(), cx);
                                        this.settings_feedback =
                                            Some((NotificationKind::Info, msg));
                                    }
                                    InstallPhase::Failed => {
                                        let msg = format!("{} 安装失败：{}", job.env_name, job.message);
                                        this.push_notification(NotificationKind::Error, msg.clone(), cx);
                                        this.settings_feedback =
                                            Some((NotificationKind::Error, msg));
                                    }
                                    InstallPhase::Cancelled => {
                                        this.settings_feedback = Some((
                                            NotificationKind::Warn,
                                            format!("已取消 {} 安装", job.env_name),
                                        ));
                                    }
                                    _ => {}
                                }
                            }
                        }
                        this.env_ui.jobs = jobs;
                        let still_active = this.env_ui.has_active_jobs();
                        if prev_active && !still_active {
                            this.env_ui.poll_task = None;
                            this.check_environments(true, cx);
                        }
                        cx.notify();
                        still_active
                    })
                    .unwrap_or(false);
                if !keep_polling {
                    break;
                }
            }
        }));
    }

    pub(super) fn render_settings_environments(&self, cx: &mut Context<Self>) -> gpui::Div {
        let snapshot = self.env_ui.snapshot.as_ref();
        let checking = self.env_ui.check.task.is_some();
        let missing_enabled = snapshot
            .map(|snap| {
                snap.environments
                    .iter()
                    .filter(|item| {
                        item.enabled
                            && item.related_projects > 0
                            && matches!(item.status, EnvStatus::Missing | EnvStatus::Partial)
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();

        let header_badge = if self.env_ui.has_active_jobs() {
            Some(status_badge(Some("building"), "正在安装…".into()).into_any_element())
        } else if checking {
            Some(status_badge(Some("building"), "正在检测…".into()).into_any_element())
        } else if snapshot.is_some() && !missing_enabled.is_empty() {
            Some(
                status_badge(
                    Some("building"),
                    format!("已启用项缺少 {} 个", missing_enabled.len()),
                )
                .into_any_element(),
            )
        } else if snapshot.is_some() {
            Some(status_badge(Some("running"), "已启用项就绪".into()).into_any_element())
        } else {
            None
        };

        let mut root = div()
            .flex()
            .flex_col()
            .gap_5()
            .child(
                div()
                    .flex()
                    .items_start()
                    .justify_between()
                    .gap_4()
                    .child(div().flex_1().min_w_0().child(settings_page_header(
                        "运行环境",
                        "按需启用需要检查的语言与工具链；未启用项不参与检查与告警，需要时可单独安装。",
                        header_badge,
                    )))
                    .child(spinning_secondary_button(
                        "settings-recheck-env",
                        "icons/refresh.svg",
                        if checking { "检测中…" } else { "重新检测" }.into(),
                        self.connected && !checking,
                        checking,
                        cx.listener(|this, _, _, cx| {
                            this.check_environments(true, cx);
                        }),
                    )),
            );

        let c = palette();
        if let Some(error) = &self.env_ui.check.error {
            root = root.child(settings_notice_banner(true, error.message.clone()));
        }

        root = root.child(animated_collapse(
            "env-rechecking-collapse",
            snapshot.is_some() && checking,
            DURATION_FAST,
            div()
                .px_3()
                .py_2()
                .rounded_md()
                .bg(with_opacity(c.accent, 0.10))
                .border_1()
                .border_color(with_opacity(c.accent, 0.30))
                .flex()
                .items_center()
                .gap_2()
                .child(spinning_icon(
                    "env-recheck-inline-spin",
                    true,
                    "icons/refresh.svg",
                    13.,
                    c.accent,
                ))
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(c.text))
                        .child("正在并发刷新本机工具链与宿主环境状态…"),
                ),
        ));

        if !missing_enabled.is_empty() {
            let names: Vec<_> = missing_enabled.iter().map(|i| i.name.as_str()).collect();
            root = root.child(
                div()
                    .px_3()
                    .py_2p5()
                    .rounded_md()
                    .bg(with_opacity(c.warning, 0.12))
                    .border_1()
                    .border_color(with_opacity(c.warning, 0.38))
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(svg_icon("icons/alert.svg", 14., c.warning))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .text_color(rgb(c.warning))
                            .child(format!(
                                "已启用检查的环境中，当前已登记项目缺少：{}。可在下方按需单独安装或关闭不需要的环境开关。",
                                names.join("、")
                            )),
                    ),
            );
        }

        root = root.child(self.render_maven_build_settings(cx));

        let Some(snap) = snapshot else {
            if self.env_ui.preflight_skipped {
                root = root.child(settings_toggle_row(
                    "toggle-env-auto-preflight", "启用运行环境自动预检",
                    "自动检测已关闭，仍可手动检测本机工具链。", false, self.connected,
                    cx.listener(|this, _, _, cx| this.configure_env(
                        json!({ "auto_preflight_check": true }), "已开启运行环境自动预检", true, cx
                    )),
                ));
            }
            return root.child(
                settings_card("环境检测")
                    .child(
                        div()
                            .p_3()
                            .rounded_md()
                            .bg(rgb(c.background))
                            .border_1()
                            .border_color(rgb(c.border_subtle))
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(spinning_icon(
                                "env-initial-loading-spin",
                                checking,
                                "icons/refresh.svg",
                                16.,
                                c.accent,
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .text_color(rgb(c.text))
                                            .child(if checking {
                                                "正在并发检测本机运行环境…"
                                            } else {
                                                "尚未执行运行环境检测"
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(rgb(c.muted))
                                            .child(if checking {
                                                "正在探测 JDK、Maven、Node.js、pnpm、Rust 与宿主系统能力"
                                            } else {
                                                "点击右上角「重新检测」开始扫描本机工具链。"
                                            }),
                                    ),
                            ),
                    )
                    .when(checking, |card| {
                        card.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .children((0..3).map(|_| {
                                    div()
                                        .h(ui_length(44.))
                                        .rounded_md()
                                        .bg(rgb(c.background))
                                        .border_1()
                                        .border_color(rgb(c.border_subtle))
                                        .opacity(0.55)
                                })),
                        )
                    }),
            );
        };

        // Strategy & global toggles card
        let policy_card = settings_card("检查开关与环境策略")
            .child(settings_toggle_row(
                "toggle-env-auto-preflight",
                "启用运行环境自动预检",
                "导入项目或启动前校验对应语言已启用的环境；关闭后仅在手动检测或构建真实失败时提示。",
                snap.auto_preflight_check,
                true,
                cx.listener({
                    let next = !snap.auto_preflight_check;
                    move |this, _, _, cx| {
                        this.configure_env(
                            json!({ "auto_preflight_check": next }),
                            if next {
                                "已开启运行环境自动预检"
                            } else {
                                "已关闭运行环境自动预检"
                            },
                            next,
                            cx,
                        );
                    }
                }),
            ))
            .child(div().h(px(1.)).bg(rgb(c.border_subtle)))
            .child(settings_toggle_row(
                "toggle-env-scan-managers",
                "自动发现用户态工具目录",
                "除系统 PATH 外，补充扫描 NVM、SDKMAN、fnm、mise、rustup 等常见用户目录。",
                snap.scan_user_managers,
                true,
                cx.listener({
                    let next = !snap.scan_user_managers;
                    move |this, _, _, cx| {
                        this.configure_env(
                            json!({ "scan_user_managers": next }),
                            if next {
                                "已开启用户态工具目录扫描"
                            } else {
                                "已关闭用户态工具目录扫描"
                            },
                            true,
                            cx,
                        );
                    }
                }),
            ))
            .child(div().h(px(1.)).bg(rgb(c.border_subtle)))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_size(ui_length(13.))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(rgb(c.text))
                                    .child("工具链解析优先级"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(c.muted))
                                    .child("同时存在系统版本与 Quaker 托管版本时的默认选用顺序"),
                            ),
                    )
                    .child(segmented_bar(
                        "env-policy-bar",
                        if snap.policy == ResolutionPolicy::SystemFirst {
                            0
                        } else {
                            1
                        },
                        c.background,
                        vec![
                            segmented_tab(
                                "env-policy-system",
                                "优先系统环境",
                                snap.policy == ResolutionPolicy::SystemFirst,
                                true,
                                24.,
                                cx.listener(|this, _, _, cx| {
                                    this.configure_env(
                                        json!({ "policy": "system_first" }),
                                        "已切换为优先使用系统环境",
                                        true,
                                        cx,
                                    );
                                }),
                            )
                            .into_any_element(),
                            segmented_tab(
                                "env-policy-managed",
                                "优先 Quaker 托管",
                                snap.policy == ResolutionPolicy::ManagedFirst,
                                true,
                                24.,
                                cx.listener(|this, _, _, cx| {
                                    this.configure_env(
                                        json!({ "policy": "managed_first" }),
                                        "已切换为优先使用 Quaker 托管环境",
                                        true,
                                        cx,
                                    );
                                }),
                            )
                            .into_any_element(),
                        ],
                    )),
            )
            .child(div().h(px(1.)).bg(rgb(c.border_subtle)))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_size(ui_length(13.))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(rgb(c.text))
                                    .child("下载源预设"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(c.muted))
                                    .child("下载归档均强制校验 SHA-256 / SHA-512 摘要"),
                            ),
                    )
                    .child(segmented_bar(
                        "env-mirror-bar",
                        match snap.mirror {
                            MirrorPreset::Official => 0,
                            MirrorPreset::Cn => 1,
                            MirrorPreset::Custom => 2,
                        },
                        c.background,
                        vec![
                            segmented_tab(
                                "env-mirror-official",
                                "官方源",
                                snap.mirror == MirrorPreset::Official,
                                true,
                                24.,
                                cx.listener(|this, _, _, cx| {
                                    this.configure_env(
                                        json!({ "mirror": "official" }),
                                        "已切换为官方下载源",
                                        false,
                                        cx,
                                    );
                                }),
                            )
                            .into_any_element(),
                            segmented_tab(
                                "env-mirror-cn",
                                "国内镜像",
                                snap.mirror == MirrorPreset::Cn,
                                true,
                                24.,
                                cx.listener(|this, _, _, cx| {
                                    this.configure_env(
                                        json!({ "mirror": "cn" }),
                                        "已切换为国内镜像源",
                                        false,
                                        cx,
                                    );
                                }),
                            )
                            .into_any_element(),
                            segmented_tab(
                                "env-mirror-custom",
                                "自定义",
                                snap.mirror == MirrorPreset::Custom || self.env_ui.custom_mirror_open,
                                true,
                                24.,
                                cx.listener(|this, _, _, cx| {
                                    this.env_ui.custom_mirror_open = true;
                                    let url = this.env_ui.custom_mirror_input.read(cx).text().trim().to_owned();
                                    if url.starts_with("https://") {
                                        this.configure_env(
                                            json!({ "mirror": "custom", "custom_mirror_url": url }),
                                            "已切换为自定义镜像源",
                                            false,
                                            cx,
                                        );
                                    } else {
                                        this.settings_feedback = Some((
                                            NotificationKind::Warn,
                                            "请在下方填写有效的 https:// 镜像地址并点击保存".into(),
                                        ));
                                        cx.notify();
                                    }
                                }),
                            )
                            .into_any_element(),
                        ],
                    )),
            )
            .child(animated_collapse(
                "env-custom-mirror-collapse",
                snap.mirror == MirrorPreset::Custom || self.env_ui.custom_mirror_open,
                DURATION_FAST,
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(self.env_ui.custom_mirror_input.clone()))
                    .child(secondary_button(
                        "env-save-custom-mirror",
                        None,
                        "设为自定义镜像".into(),
                        true,
                        cx.listener(|this, _, _, cx| {
                            let url = this.env_ui.custom_mirror_input.read(cx).text().trim().to_owned();
                            this.configure_env(
                                json!({ "mirror": "custom", "custom_mirror_url": url }),
                                "已保存自定义镜像地址",
                                false,
                                cx,
                            );
                        }),
                    )),
            ));

        // Data-driven environment list card
        let filter_only = self.env_ui.filter_enabled_only;
        let mut tools_card = div()
            .flex()
            .flex_col()
            .gap_3p5()
            .p_4()
            .rounded_lg()
            .bg(rgb(c.surface))
            .border_1()
            .border_color(rgb(c.border_subtle))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(rgb(c.text))
                                    .child("各语言与工具链环境"),
                            )
                            .child(
                                div()
                                    .font_family("monospace")
                                    .text_xs()
                                    .text_color(rgb(c.subtle_text))
                                    .child(format!("托管目录：{}", snap.toolchains_dir.display())),
                            ),
                    )
                    .child(segmented_bar(
                        "env-filter-bar",
                        usize::from(filter_only),
                        c.background,
                        vec![
                            segmented_tab(
                                "env-filter-all",
                                "全部",
                                !filter_only,
                                true,
                                24.,
                                cx.listener(|this, _, _, cx| {
                                    this.env_ui.filter_enabled_only = false;
                                    cx.notify();
                                }),
                            )
                            .into_any_element(),
                            segmented_tab(
                                "env-filter-enabled",
                                "仅已启用",
                                filter_only,
                                true,
                                24.,
                                cx.listener(|this, _, _, cx| {
                                    this.env_ui.filter_enabled_only = true;
                                    cx.notify();
                                }),
                            )
                            .into_any_element(),
                        ],
                    )),
            );

        for item in snap
            .environments
            .iter()
            .filter(|item| !filter_only || item.enabled)
        {
            tools_card = tools_card.child(self.render_env_card(item, &snap.environments, cx));
        }

        // Host system capabilities card
        let mut host_card = settings_card("宿主系统运行能力");
        for (idx, host) in snap.host_checks.iter().enumerate() {
            if idx > 0 {
                host_card = host_card.child(div().h(px(1.)).bg(rgb(c.border_subtle)));
            }
            host_card = host_card.child(kv_row(host.name.clone(), host.detail.clone()));
            if !host.ok
                && let Some(hint) = &host.hint
            {
                host_card = host_card.child(settings_notice_banner(true, hint.clone()));
            }
        }

        root.child(policy_card).child(tools_card).child(host_card)
    }

    fn render_env_card(
        &self,
        item: &EnvItem,
        all_items: &[EnvItem],
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let c = palette();
        let env_id = item.id.clone();
        let active_job = self.env_ui.active_job_for(&item.id);
        let highlighted = self.env_ui.highlighted_env.as_deref() == Some(item.id.as_str());
        let border_color = if highlighted {
            rgb(c.accent)
        } else {
            rgb(c.border_subtle)
        };

        let (badge_status, badge_label) = if !item.enabled {
            (None, "未启用检查".to_owned())
        } else if active_job.is_some() {
            (Some("building"), "安装中".to_owned())
        } else {
            match item.status {
                EnvStatus::Available => (Some("running"), "已就绪".to_owned()),
                EnvStatus::Partial => (Some("building"), "部分可用".to_owned()),
                EnvStatus::Missing if item.related_projects > 0 => {
                    (Some("building"), "项目缺失".to_owned())
                }
                EnvStatus::Missing => (None, "未安装".to_owned()),
                EnvStatus::Disabled => (None, "未启用检查".to_owned()),
            }
        };

        let mut meta = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                div()
                    .text_size(ui_length(13.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(c.text))
                    .child(item.name.clone()),
            )
            .child(
                div()
                    .px_1p5()
                    .py_0p5()
                    .rounded_sm()
                    .bg(rgb(c.panel))
                    .text_xs()
                    .text_color(rgb(c.muted))
                    .child(category_tag(item.category, &item.category_label)),
            )
            .child(status_badge(badge_status, badge_label));

        if item.enabled
            && let Some(ver) = &item.version
        {
            meta = meta.child(
                div()
                    .px_1p5()
                    .py_0p5()
                    .rounded_sm()
                    .bg(rgb(c.surface))
                    .border_1()
                    .border_color(rgb(c.border_subtle))
                    .font_family("monospace")
                    .text_xs()
                    .text_color(rgb(c.text))
                    .child(ver.clone()),
            );
        }

        if item.enabled
            && let Some(source) = item.source
        {
            let is_managed = source == EnvSource::QuakerManaged;
            meta = meta.child(
                div()
                    .px_1p5()
                    .py_0p5()
                    .rounded_sm()
                    .bg(if is_managed {
                        with_opacity(c.accent, 0.14)
                    } else {
                        rgb(c.panel).into()
                    })
                    .text_xs()
                    .text_color(rgb(if is_managed { c.accent } else { c.muted }))
                    .child(source_label(source)),
            );
        }

        let mut right_actions = div().flex_none().flex().items_center().gap_2();
        if item.enabled {
            if let Some(job) = active_job {
                if matches!(
                    job.phase,
                    InstallPhase::Queued | InstallPhase::FetchingMetadata | InstallPhase::Downloading
                ) {
                    let job_id = job.job_id.clone();
                    right_actions = right_actions.child(secondary_button(
                        SharedString::from(format!("env-cancel-{}", item.id)),
                        None,
                        "取消".into(),
                        true,
                        cx.listener(move |this, _, _, cx| {
                            this.cancel_env_install(job_id.clone(), cx);
                        }),
                    ));
                }
            } else if item.installable {
                if matches!(item.status, EnvStatus::Missing | EnvStatus::Partial) {
                    let has_missing_deps = !missing_dependencies(item, all_items).is_empty();
                    let id_click = env_id.clone();
                    let label = format!("安装 ({})", item.recommended_version);
                    right_actions = right_actions.child(primary_button(
                        SharedString::from(format!("env-install-{}", item.id)),
                        None,
                        label.into(),
                        true,
                        cx.listener(move |this, _, _, cx| {
                            if !has_missing_deps {
                                this.start_env_install(id_click.clone(), false, cx);
                            } else {
                                this.env_ui.dep_confirm_env = Some(id_click.clone());
                                cx.notify();
                            }
                        }),
                    ));
                } else if item.can_uninstall {
                    let id_click = env_id.clone();
                    let name_click = item.name.clone();
                    right_actions = right_actions.child(danger_button(
                        SharedString::from(format!("env-uninstall-{}", item.id)),
                        "卸载".into(),
                        true,
                        cx.listener(move |this, _, _, cx| {
                            let confirm = (id_click.clone(), name_click.clone());
                            this.env_ui.last_uninstall_confirm = Some(confirm.clone());
                            this.env_ui.uninstall_confirm = Some(confirm);
                            cx.notify();
                        }),
                    ));
                } else {
                    let id_click = env_id.clone();
                    right_actions = right_actions.child(secondary_button(
                        SharedString::from(format!("env-install-managed-{}", item.id)),
                        None,
                        "安装托管版".into(),
                        true,
                        cx.listener(move |this, _, _, cx| {
                            this.start_env_install(id_click.clone(), false, cx);
                        }),
                    ));
                }
            }
        }

        let toggle_id = env_id.clone();
        let next_enabled = !item.enabled;
        right_actions = right_actions.child(toggle_switch(
            SharedString::from(format!("env-toggle-{}", item.id)),
            item.enabled,
            cx.listener(move |this, _, _, cx| {
                this.env_ui.dep_confirm_env = None;
                this.configure_env(
                    json!({ "toggle_env": [toggle_id.clone(), next_enabled] }),
                    if next_enabled {
                        "已启用该环境检查"
                    } else {
                        "已关闭该环境检查"
                    },
                    next_enabled,
                    cx,
                );
            }),
        ));

        let mut card = div()
            .p_3()
            .rounded_md()
            .bg(rgb(c.background))
            .border_1()
            .border_color(border_color)
            .when(!item.enabled, |el| el.opacity(0.68))
            .flex()
            .flex_col()
            .gap_2p5()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(meta)
                    .child(right_actions),
            );

        if item.enabled {
            let display_path = item
                .home_dir
                .as_ref()
                .or(item.path.as_ref())
                .map(|p| p.display().to_string());
            if let Some(path_str) = display_path {
                let copy_id = SharedString::from(format!("env-copy-path-{}", item.id));
                let row_label: &'static str = if item.home_dir.is_some() {
                    "JAVA_HOME"
                } else {
                    "可执行路径"
                };
                let path_for_copy = path_str.clone();
                card = card.child(copyable_path_row(
                    copy_id,
                    row_label,
                    None,
                    path_str,
                    Some(path_for_copy.clone()),
                    cx.listener(move |this, _, _, cx| {
                        this.copy_setting(path_for_copy.clone(), "已复制环境路径", cx);
                    }),
                ));
            }

            let dep_open = self.env_ui.dep_confirm_env.as_deref() == Some(item.id.as_str());
            if dep_open {
                let deps = missing_dependencies(item, all_items);
                let dep_names = deps
                    .iter()
                    .map(|d| d.name.as_str())
                    .collect::<Vec<_>>()
                    .join("、");
                let id_self = env_id.clone();
                let id_deps = env_id.clone();
                card = card.child(animated_collapse(
                    SharedString::from(format!("env-dep-collapse-{}", item.id)),
                    true,
                    DURATION_FAST,
                    div()
                        .p_3()
                        .rounded_md()
                        .bg(with_opacity(c.accent, 0.10))
                        .border_1()
                        .border_color(with_opacity(c.accent, 0.35))
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap_0p5()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(rgb(c.text))
                                        .child(format!("检测到前置依赖缺失：{dep_names}")),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(c.muted))
                                        .child(format!("{} 依赖 {} 才能正常运行，是否一并安装？", item.name, dep_names)),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(secondary_button(
                                    SharedString::from(format!("env-dep-only-{}", item.id)),
                                    None,
                                    format!("仅安装 {}", item.name).into(),
                                    true,
                                    cx.listener(move |this, _, _, cx| {
                                        this.start_env_install(id_self.clone(), false, cx);
                                    }),
                                ))
                                .child(primary_button(
                                    SharedString::from(format!("env-dep-with-{}", item.id)),
                                    None,
                                    "连带安装依赖".into(),
                                    true,
                                    cx.listener(move |this, _, _, cx| {
                                        this.start_env_install(id_deps.clone(), true, cx);
                                    }),
                                )),
                        ),
                ));
            }

            if let Some(job) = active_job {
                let progress = describe_download_progress(job.downloaded_bytes, job.total_bytes);
                let is_final = matches!(
                    job.phase,
                    InstallPhase::Verifying | InstallPhase::Extracting | InstallPhase::Configuring
                );
                card = card.child(render_update_progress(
                    job.message.clone(),
                    progress,
                    is_final,
                ));
            }
        }

        let footer_text = if !item.enabled {
            "已关闭该环境检查；不会计入项目缺项提醒。".to_owned()
        } else if let Some(hint) = &item.hint {
            if item.related_projects > 0 {
                format!("关联 {} 个已登记项目 · {hint}", item.related_projects)
            } else {
                hint.clone()
            }
        } else if item.related_projects > 0 {
            format!("关联 {} 个已登记项目", item.related_projects)
        } else {
            "未检测到关联项目，可按需保留或关闭开关".to_owned()
        };

        card.child(div().text_xs().text_color(rgb(c.muted)).child(footer_text))
    }

    pub(super) fn render_env_uninstall_confirmation(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let active = self.env_ui.uninstall_confirm.clone();
        let shown = active
            .clone()
            .or_else(|| self.env_ui.last_uninstall_confirm.clone());
        let open = active.is_some();
        let (env_id, env_name) = shown.unwrap_or_default();

        let on_backdrop_cancel = Rc::new(cx.listener(|this, _, _, cx| {
            this.env_ui.uninstall_confirm = None;
            cx.notify();
        }));
        let on_cancel = Rc::new(cx.listener(|this, _, _, cx| {
            this.env_ui.uninstall_confirm = None;
            cx.notify();
        }));
        let env_id_confirm = env_id.clone();
        let on_confirm = Rc::new(cx.listener(move |this, _, _, cx| {
            this.confirm_uninstall_env(env_id_confirm.clone(), cx);
        }));

        let c = palette();
        let inner_corners = self.window_inner_corners;
        animated_presence(
            "env-uninstall-confirm-presence",
            open,
            DURATION_STANDARD,
            DURATION_FAST,
            move |progress, is_open| {
                let on_backdrop_cancel = Rc::clone(&on_backdrop_cancel);
                let on_cancel = Rc::clone(&on_cancel);
                let on_confirm = Rc::clone(&on_confirm);
                perch_ui::components::apply_stateful_corners(
                    div()
                        .id("env-uninstall-backdrop")
                        .absolute()
                        .inset_0(),
                    inner_corners,
                )
                    .when(is_open, |overlay| {
                        let on_backdrop_cancel = Rc::clone(&on_backdrop_cancel);
                        overlay.occlude().on_mouse_down(
                            gpui::MouseButton::Left,
                            move |event, window, cx| {
                                on_backdrop_cancel(event, window, cx);
                            },
                        )
                    })
                    .bg(with_opacity(0x000000, 0.52 * progress))
                    .flex()
                    .items_center()
                    .justify_center()
                    .p_5()
                    .child(
                        div()
                            .w(ui_length(400.))
                            .max_w_full()
                            .p_5()
                            .rounded_xl()
                            .bg(rgb(c.panel))
                            .border_1()
                            .border_color(rgb(c.border))
                            .shadow_lg()
                            .opacity(progress)
                            .mt(lerp_px(10., 0., progress))
                            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .flex()
                            .flex_col()
                            .gap_3()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(rgb(c.text))
                                    .child(format!("卸载 Quaker 托管的 {env_name}")),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(c.muted))
                                    .child("仅删除 Quaker 托管目录下的工具链文件，不影响系统环境或已登记项目。"),
                            )
                            .child(
                                div()
                                    .flex()
                                    .justify_end()
                                    .gap_2()
                                    .pt_1()
                                    .child(secondary_button(
                                        "env-uninstall-cancel",
                                        None,
                                        "取消".into(),
                                        is_open,
                                        move |e, w, cx| on_cancel(e, w, cx),
                                    ))
                                    .child(danger_button(
                                        "env-uninstall-confirm",
                                        "确认卸载".into(),
                                        is_open,
                                        move |e, w, cx| on_confirm(e, w, cx),
                                    )),
                            ),
                    )
                    .into_any_element()
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsupported_environment_check_allows_manual_retry_and_reconnect() {
        let mut check = EnvCheckState {
            error: Some(IpcError {
                code: IpcError::BACKEND_UPDATE_REQUIRED.into(),
                message: String::new(),
                transport: false,
            }),
            ..Default::default()
        };
        assert!(!check.can_start(false));
        assert!(check.can_start(true));
        check = EnvCheckState::default();
        assert!(check.can_start(false));
    }

    #[test]
    fn parses_toolchain_missing_env_id_and_dependencies() {
        assert_eq!(
            parse_toolchain_missing_env_id("缺少 Apache Maven 运行环境 [maven]：未找到"),
            Some("maven".into())
        );
        assert_eq!(parse_toolchain_missing_env_id("普通错误"), None);

        let jdk = EnvItem {
            id: "jdk".into(),
            name: "Java (JDK)".into(),
            category: EnvCategory::Runtime,
            category_label: "Java / Kotlin".into(),
            enabled: true,
            status: EnvStatus::Missing,
            version: None,
            recommended_version: "21".into(),
            source: None,
            path: None,
            home_dir: None,
            installable: true,
            can_uninstall: false,
            dependencies: vec![],
            related_projects: 1,
            hint: None,
        };
        let maven = EnvItem {
            id: "maven".into(),
            name: "Apache Maven".into(),
            category: EnvCategory::BuildTool,
            category_label: "Java / Kotlin".into(),
            enabled: true,
            status: EnvStatus::Missing,
            version: None,
            recommended_version: "3.9.9".into(),
            source: None,
            path: None,
            home_dir: None,
            installable: true,
            can_uninstall: false,
            dependencies: vec!["jdk".into()],
            related_projects: 1,
            hint: None,
        };
        let items = [jdk, maven.clone()];
        let deps = missing_dependencies(&maven, &items);
        assert_eq!(deps.len(), 1);
        assert_eq!(deps[0].id, "jdk");
    }
}
