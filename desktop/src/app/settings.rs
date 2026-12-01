mod font_picker;

pub(super) use font_picker::TerminalFontPicker;

use std::{ops::RangeInclusive, path::PathBuf, process::Command, rc::Rc, time::Duration};

use gpui::{
    Context, Entity, Focusable, KeyDownEvent, SharedString, Subscription, Task, TextSystem, Window,
    div, font, prelude::*, px, relative, rgb,
};
use quaker_backend::{
    ArgumentKind,
    cli::{
        Check, SKILL, SkillInstallAction, SkillInstallState, SkillStatusReport,
        install_skill as install_quaker_skill, skill_install_path, skill_status,
    },
};

use super::{
    EditorScope, JVM_ARGUMENTS_HINT, NotificationKind, QuakerApp, argument_kind_bar,
    argument_source_label, runtime_dashboard::format_bytes,
};
use crate::{
    components::{
        icon_button, key_hint, kind_badge, primary_button, save_button, secondary_button,
        segmented_bar, segmented_tab, spinning_secondary_button, status_badge, svg_icon,
        toggle_switch,
    },
    input::TextInput,
    motion::{
        DURATION_FAST, animated_bool, animated_collapse, animated_enter, ease_out_cubic,
        env_reduce_motion, lerp_color, lerp_px, set_reduced, spinning_icon,
    },
    state::{self, AppearancePreferences},
    theme::{
        ACCENT, BACKGROUND, BORDER_SUBTLE, CONSOLE_BG, DANGER, MUTED, PANEL, SUBTLE_TEXT, SUCCESS,
        SUCCESS_BRIGHT, SURFACE, TEXT, WARNING, kind_label, ui_length, with_opacity,
    },
    update::{self, UpdatePhase, UpdateSnapshot, Updater},
};

const SKILL_CHECK_KEY: &str = "settings:skill-check";
const SKILL_INSTALL_KEY: &str = "settings:skill-install";

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum SettingsTab {
    Appearance,
    TypeDefaults,
    RuntimeLogs,
    Ai,
    Diagnostics,
    Updates,
}

impl SettingsTab {
    pub(super) const NAVIGATION: [(Self, &'static str, &'static str); 6] = [
        (Self::Appearance, "icons/layers.svg", "外观与交互"),
        (Self::TypeDefaults, "icons/sliders.svg", "全局启动参数"),
        (Self::RuntimeLogs, "icons/terminal.svg", "运行与日志"),
        (Self::Ai, "icons/box.svg", "AI 接入"),
        (Self::Diagnostics, "icons/settings.svg", "后台与诊断"),
        (Self::Updates, "icons/refresh.svg", "软件更新"),
    ];
}

const UPDATE_POLL_INTERVAL: Duration = Duration::from_millis(150);

#[derive(Default)]
pub(super) struct UpdateUiState {
    updater: Option<Updater>,
    snapshot: Option<UpdateSnapshot>,
    in_flight: bool,
    restarting: bool,
    poll_task: Option<Task<()>>,
}

impl UpdateUiState {
    fn should_poll(&self) -> bool {
        self.in_flight
            || self.snapshot.as_ref().is_some_and(|snapshot| {
                matches!(
                    snapshot.phase,
                    UpdatePhase::Checking
                        | UpdatePhase::Downloading
                        | UpdatePhase::Verifying
                        | UpdatePhase::Installing
                )
            })
    }
}

#[derive(Clone, Copy)]
enum AppearanceNumber {
    Zoom,
    UiFont,
    TerminalFont,
}

impl AppearanceNumber {
    const ALL: [Self; 3] = [Self::Zoom, Self::UiFont, Self::TerminalFont];

    fn details(self) -> (&'static str, &'static str, RangeInclusive<u16>, u16) {
        match self {
            Self::Zoom => ("界面缩放", "%", AppearancePreferences::ZOOM_RANGE, 5),
            Self::UiFont => (
                "界面字体大小",
                "px",
                AppearancePreferences::UI_FONT_RANGE,
                1,
            ),
            Self::TerminalFont => (
                "终端字体大小",
                "px",
                AppearancePreferences::TERMINAL_FONT_RANGE,
                1,
            ),
        }
    }

    fn value(self, appearance: &AppearancePreferences) -> u16 {
        match self {
            Self::Zoom => appearance.zoom_percent,
            Self::UiFont => appearance.ui_font_size,
            Self::TerminalFont => appearance.terminal_font_size,
        }
    }

    fn set_value(self, appearance: &mut AppearancePreferences, value: u16) {
        match self {
            Self::Zoom => appearance.zoom_percent = value,
            Self::UiFont => appearance.ui_font_size = value,
            Self::TerminalFont => appearance.terminal_font_size = value,
        }
    }
}

pub(super) struct AppearanceInputs {
    fields: [Entity<TextInput>; 3],
    _blur_subscriptions: [Subscription; 3],
}

impl AppearanceInputs {
    pub(super) fn new(
        appearance: &AppearancePreferences,
        window: &mut Window,
        cx: &mut Context<QuakerApp>,
    ) -> Self {
        let fields = AppearanceNumber::ALL.map(|setting| {
            let value = setting.value(appearance).to_string();
            cx.new(|cx| TextInput::new(cx, &value, ""))
        });
        let blur_subscriptions = AppearanceNumber::ALL.map(|setting| {
            let focus = fields[setting as usize].read(cx).focus_handle(cx);
            cx.on_blur(&focus, window, move |_, window, cx| {
                // GPUI delivers focus changes while drawing, before it can schedule another frame.
                cx.defer_in(window, move |app, _, cx| {
                    app.apply_appearance_number(setting, cx);
                });
            })
        });
        Self {
            fields,
            _blur_subscriptions: blur_subscriptions,
        }
    }

    fn field(&self, setting: AppearanceNumber) -> &Entity<TextInput> {
        &self.fields[setting as usize]
    }

    fn set_text(&self, setting: AppearanceNumber, value: u16, cx: &mut Context<QuakerApp>) {
        self.field(setting)
            .update(cx, |input, cx| input.set_text(&value.to_string(), cx));
    }
}

pub(super) fn matching_font(text_system: &TextSystem, name: &str) -> Option<String> {
    let family = text_system
        .all_font_names()
        .into_iter()
        .find(|family| family.eq_ignore_ascii_case(name))?;
    font_is_available(text_system, &family).then_some(family)
}

fn font_is_available(text_system: &TextSystem, family: &str) -> bool {
    // GPUI includes fallback names in the list even when their fonts are missing.
    let requested = font(family.to_owned());
    text_system
        .get_font_for_id(text_system.resolve_font(&requested))
        .is_some_and(|resolved| resolved.family == requested.family)
}

pub(super) fn default_terminal_font(fonts: &[String]) -> SharedString {
    [
        "DejaVu Sans Mono",
        "Liberation Mono",
        "Noto Sans Mono",
        "JetBrains Mono",
        "Lilex",
    ]
    .into_iter()
    .find(|family| fonts.iter().any(|available| available == family))
    .unwrap_or("monospace")
    .into()
}

impl QuakerApp {
    pub(super) fn select_settings_tab(&mut self, tab: SettingsTab, cx: &mut Context<Self>) {
        self.settings_tab = tab;
        self.terminal_font_picker.close();
        self.settings_feedback = None;
        if tab == SettingsTab::TypeDefaults {
            self.ensure_settings_type_editor(cx);
        } else if tab == SettingsTab::Ai {
            self.check_skill_status(cx);
        }
        if tab == SettingsTab::Updates {
            self.on_open_updates_view(cx);
        } else {
            self.on_leave_updates_view();
        }
        cx.notify();
    }

    fn copy_setting(&mut self, text: String, message: &'static str, cx: &mut Context<Self>) {
        self.settings_feedback = Some((NotificationKind::Info, message.into()));
        self.copy_text(text, message, cx);
    }

    pub(super) fn save_preferences(&mut self, cx: &mut Context<Self>) {
        self.settings_feedback = match self.write_ui_state() {
            Ok(()) => None,
            Err(error) => {
                let message = format!("偏好已在当前窗口生效，保存失败：{error}");
                self.push_notification(NotificationKind::Error, message.clone());
                Some((NotificationKind::Error, message))
            }
        };
        cx.notify();
    }

    fn apply_appearance_number(&mut self, setting: AppearanceNumber, cx: &mut Context<Self>) {
        let current = setting.value(&self.appearance);
        let text = self.appearance_inputs.field(setting).read(cx).text();
        if text == current.to_string() {
            return;
        }
        let (label, unit, range, _) = setting.details();
        let value = text
            .trim()
            .parse::<u16>()
            .ok()
            .filter(|value| range.contains(value));
        if let Some(value) = value {
            self.save_appearance_number(setting, value, cx);
        } else {
            self.appearance_inputs.set_text(setting, current, cx);
            self.settings_feedback = Some((
                NotificationKind::Error,
                format!(
                    "{label}请输入 {}–{} {unit} 范围内的整数。",
                    range.start(),
                    range.end(),
                ),
            ));
            cx.notify();
        }
    }

    fn save_appearance_number(
        &mut self,
        setting: AppearanceNumber,
        value: u16,
        cx: &mut Context<Self>,
    ) {
        self.appearance_inputs.set_text(setting, value, cx);
        setting.set_value(&mut self.appearance, value);
        self.save_preferences(cx);
    }

    fn step_appearance_number(
        &mut self,
        setting: AppearanceNumber,
        increase: bool,
        cx: &mut Context<Self>,
    ) {
        let (_, _, range, step) = setting.details();
        let text = self.appearance_inputs.field(setting).read(cx).text();
        let current = text
            .trim()
            .parse::<u16>()
            .ok()
            .filter(|value| range.contains(value))
            .unwrap_or_else(|| setting.value(&self.appearance));
        let value = if increase {
            current.saturating_add(step).min(*range.end())
        } else {
            current.saturating_sub(step).max(*range.start())
        };
        self.save_appearance_number(setting, value, cx);
    }

    fn render_appearance_number(
        &self,
        setting: AppearanceNumber,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let (label, unit, range, _) = setting.details();
        let value = setting.value(&self.appearance);
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .text_sm()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(label),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(secondary_button(
                        ("appearance-decrease", setting as usize),
                        None,
                        "−".into(),
                        value > *range.start(),
                        cx.listener(move |this, _, _, cx| {
                            this.step_appearance_number(setting, false, cx)
                        }),
                    ))
                    .child(
                        div()
                            .w(ui_length(54.))
                            .overflow_hidden()
                            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                                if event.keystroke.key == "enter" {
                                    this.apply_appearance_number(setting, cx);
                                    cx.stop_propagation();
                                }
                            }))
                            .child(self.appearance_inputs.field(setting).clone()),
                    )
                    .child(
                        div()
                            .w(ui_length(14.))
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(unit),
                    )
                    .child(secondary_button(
                        ("appearance-increase", setting as usize),
                        None,
                        "+".into(),
                        value < *range.end(),
                        cx.listener(move |this, _, _, cx| {
                            this.step_appearance_number(setting, true, cx)
                        }),
                    )),
            )
    }

    fn render_display_preferences(&self, cx: &mut Context<Self>) -> gpui::Div {
        settings_card("缩放与字体")
            .children(
                AppearanceNumber::ALL.map(|setting| self.render_appearance_number(setting, cx)),
            )
            .child(settings_detail("输入整数后按 Enter 或离开输入框保存。"))
            .child(self.render_terminal_font_picker(cx))
            .child(div().flex().child(secondary_button(
                "reset-display-preferences",
                None,
                "恢复默认".into(),
                true,
                cx.listener(|this, _, _, cx| {
                    this.appearance = AppearancePreferences::default();
                    for setting in AppearanceNumber::ALL {
                        this.appearance_inputs.set_text(
                            setting,
                            setting.value(&this.appearance),
                            cx,
                        );
                    }
                    this.terminal_font_picker.close();
                    this.save_preferences(cx);
                }),
            )))
    }

    fn check_cli(&mut self, executable: PathBuf, cx: &mut Context<Self>) {
        const KEY: &str = "settings:cli-check";
        if !self.pending.insert(KEY.into()) {
            return;
        }
        self.cli_check = None;
        self.settings_feedback = None;
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            let output = Command::new(executable)
                .arg("check")
                .output()
                .map_err(|error| format!("无法运行 Quaker CLI：{error}"))?;
            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr);
                return Err(if stderr.trim().is_empty() {
                    format!("Quaker CLI 退出：{}", output.status)
                } else {
                    stderr.trim().to_owned()
                });
            }
            serde_json::from_slice::<Check>(&output.stdout)
                .map_err(|error| format!("CLI 返回了无效的检查结果：{error}"))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.pending.remove(KEY);
                this.cli_check = Some(result);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn check_skill_status(&mut self, cx: &mut Context<Self>) {
        if !self.pending.insert(SKILL_CHECK_KEY.into()) {
            return;
        }
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async { skill_status().map_err(|error| format!("{error:#}")) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.pending.remove(SKILL_CHECK_KEY);
                this.skill_status = Some(result);
                cx.notify();
            });
        })
        .detach();
    }

    fn install_skill(&mut self, cx: &mut Context<Self>) {
        if !self.pending.insert(SKILL_INSTALL_KEY.into()) {
            return;
        }
        self.settings_feedback = None;
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async { install_quaker_skill().map_err(|error| format!("{error:#}")) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.pending.remove(SKILL_INSTALL_KEY);
                match result {
                    Ok(report) => {
                        let legacy_note = if report.removed_legacy {
                            "（已清理旧版 quaker-projects Skill）"
                        } else {
                            ""
                        };
                        let message = match report.action {
                            SkillInstallAction::Installed => {
                                format!("Skill 已安装到 {}{legacy_note}", report.path.display())
                            }
                            SkillInstallAction::Updated => {
                                format!("Skill 已更新到 {}{legacy_note}", report.path.display())
                            }
                            SkillInstallAction::Unchanged => {
                                format!(
                                    "Skill 已是最新版本（{}）{legacy_note}",
                                    report.path.display()
                                )
                            }
                        };
                        this.skill_status = Some(Ok(SkillStatusReport {
                            name: report.name,
                            path: report.path,
                            status: report.status,
                            legacy_path: None,
                        }));
                        this.settings_feedback = Some((NotificationKind::Info, message));
                        this.check_skill_status(cx);
                    }
                    Err(error) => {
                        this.settings_feedback = Some((
                            NotificationKind::Error,
                            format!("安装/更新 Skill 失败：{error}"),
                        ));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn init_updater(&mut self, cx: &mut Context<Self>) {
        let task = cx.background_executor().spawn(async { Updater::default() });
        cx.spawn(async move |this, cx| {
            let updater = task.await;
            let _ = this.update(cx, |this, cx| {
                this.update_ui.updater = Some(updater);
                this.sync_update_snapshot();
                if this.settings_open && this.settings_tab == SettingsTab::Updates {
                    this.ensure_update_polling(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn sync_update_snapshot(&mut self) {
        if let Some(updater) = &self.update_ui.updater {
            self.update_ui.snapshot = Some(updater.snapshot());
        }
    }

    pub(super) fn on_open_updates_view(&mut self, cx: &mut Context<Self>) {
        self.sync_update_snapshot();
        self.ensure_update_polling(cx);
    }

    pub(super) fn on_leave_updates_view(&mut self) {
        self.update_ui.poll_task = None;
    }

    fn ensure_update_polling(&mut self, cx: &mut Context<Self>) {
        let should_poll = self.settings_open
            && self.settings_tab == SettingsTab::Updates
            && self.update_ui.should_poll();
        if !should_poll {
            self.update_ui.poll_task = None;
            return;
        }
        if self.update_ui.poll_task.is_some() {
            return;
        }
        self.update_ui.poll_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(UPDATE_POLL_INTERVAL).await;
                let keep_going = this
                    .update(cx, |this, cx| {
                        this.sync_update_snapshot();
                        let active = this.settings_open
                            && this.settings_tab == SettingsTab::Updates
                            && this.update_ui.should_poll();
                        if !active {
                            this.update_ui.poll_task = None;
                        }
                        cx.notify();
                        active
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        }));
    }

    fn check_for_update(&mut self, cx: &mut Context<Self>) {
        let Some(updater) = self.update_ui.updater.clone() else {
            return;
        };
        if self.update_ui.in_flight || self.update_ui.restarting {
            return;
        }
        let snapshot = updater.snapshot();
        self.update_ui.snapshot = Some(snapshot.clone());
        if !matches!(
            snapshot.phase,
            UpdatePhase::Idle | UpdatePhase::Available | UpdatePhase::Failed
        ) {
            return;
        }
        self.update_ui.in_flight = true;
        self.ensure_update_polling(cx);
        cx.notify();
        let task = cx.background_executor().spawn(async move { updater.check() });
        cx.spawn(async move |this, cx| {
            let _result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.update_ui.in_flight = false;
                this.update_ui.poll_task = None;
                this.sync_update_snapshot();
                cx.notify();
            });
        })
        .detach();
    }

    fn install_update(&mut self, cx: &mut Context<Self>) {
        let Some(updater) = self.update_ui.updater.clone() else {
            return;
        };
        if self.update_ui.in_flight || self.update_ui.restarting {
            return;
        }
        let snapshot = updater.snapshot();
        self.update_ui.snapshot = Some(snapshot.clone());
        if !snapshot.supported || snapshot.phase != UpdatePhase::Available {
            return;
        }
        self.update_ui.in_flight = true;
        self.ensure_update_polling(cx);
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { updater.install() });
        cx.spawn(async move |this, cx| {
            let _result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.update_ui.in_flight = false;
                this.update_ui.poll_task = None;
                this.sync_update_snapshot();
                cx.notify();
            });
        })
        .detach();
    }

    fn cancel_update_install(&mut self, cx: &mut Context<Self>) {
        let Some(updater) = &self.update_ui.updater else {
            return;
        };
        if updater.cancel() {
            self.sync_update_snapshot();
            cx.notify();
        }
    }

    fn restart_for_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(updater) = self.update_ui.updater.clone() else {
            return;
        };
        if self.update_ui.in_flight || self.update_ui.restarting {
            return;
        }
        let snapshot = updater.snapshot();
        self.update_ui.snapshot = Some(snapshot.clone());
        if snapshot.phase != UpdatePhase::ReadyToRestart {
            return;
        }
        self.update_ui.restarting = true;
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { updater.restart() });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = cx.update(|window, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.update_ui.restarting = false;
                    this.sync_update_snapshot();
                    if result.is_ok() {
                        this.quit_desktop(window, cx);
                    } else {
                        cx.notify();
                    }
                });
            });
        })
        .detach();
    }

    pub(super) fn render_settings_updates(&self, cx: &mut Context<Self>) -> gpui::Div {
        let snapshot = self.update_ui.snapshot.as_ref();
        let in_flight = self.update_ui.in_flight;
        let restarting = self.update_ui.restarting;
        let phase = snapshot.map(|snap| effective_update_phase(snap, in_flight));
        let current_version = snapshot
            .map(|snap| snap.current_version.as_str())
            .unwrap_or(env!("CARGO_PKG_VERSION"));
        let header_badge = match (snapshot, phase) {
            (Some(_), Some(UpdatePhase::ReadyToRestart)) => {
                Some(status_badge(Some("running"), "待重启生效".into()).into_any_element())
            }
            (Some(snap), Some(UpdatePhase::Available)) if snap.supported => {
                Some(status_badge(Some("building"), "发现新版本".into()).into_any_element())
            }
            (Some(_), Some(UpdatePhase::Failed)) => {
                Some(status_badge(Some("failed"), "更新失败".into()).into_any_element())
            }
            _ => None,
        };

        let mut card = settings_card("版本信息").child(kv_row(
            "当前运行版本",
            format!("Quaker {current_version}"),
        ));
        if let Some(target_version) = snapshot.and_then(|snap| snap.target_version.as_deref()) {
            card = card.child(kv_row("目标版本", format!("Quaker {target_version}")));
        }

        let card = match (snapshot, phase) {
            (None, _) => card
                .child(div().text_xs().text_color(rgb(MUTED)).child("正在检测当前安装方式…"))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(spinning_secondary_button(
                            "settings-check-update",
                            "icons/refresh.svg",
                            "检查更新".into(),
                            false,
                            false,
                            |_, _, _| {},
                        ))
                        .child(secondary_button(
                            "settings-open-releases",
                            None,
                            "查看 GitHub 发行版".into(),
                            true,
                            |_, _, cx| cx.open_url(update::RELEASES_PAGE),
                        )),
                ),
            (Some(snap), Some(phase)) => {
                let cancelling = snap.message.as_deref() == Some("正在取消下载。");
                let card = match phase {
                    UpdatePhase::Idle => {
                        let status = snap.message.as_deref().map(|message| {
                            let color = if !snap.supported && snap.target_version.is_none() {
                                MUTED
                            } else {
                                TEXT
                            };
                            (message.to_owned(), color)
                        });
                        card.when_some(status, |card, (message, color)| {
                            card.child(div().text_xs().text_color(rgb(color)).child(message))
                        })
                    }
                    UpdatePhase::Checking => card.child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child("正在从 GitHub Releases 检查最新版本…"),
                    ),
                    UpdatePhase::Available => {
                        let (message, color) = if snap.supported {
                            let msg = snap.message.clone().unwrap_or_else(|| {
                                format!(
                                    "发现新版本 {}，确认后将在应用内直接下载、校验并安装。",
                                    snap.target_version.as_deref().unwrap_or_default()
                                )
                            });
                            (msg, TEXT)
                        } else {
                            let msg = snap
                                .message
                                .clone()
                                .unwrap_or_else(|| "当前安装需通过 GitHub Releases 手动升级。".into());
                            (msg, MUTED)
                        };
                        card.child(div().text_xs().text_color(rgb(color)).child(message))
                    }
                    UpdatePhase::Downloading => {
                        let progress = describe_download_progress(
                            snap.downloaded_bytes,
                            snap.total_bytes,
                        );
                        let stage = if cancelling {
                            "正在取消下载…"
                        } else {
                            "正在下载更新包…"
                        };
                        card.child(render_update_progress(stage, progress, false))
                    }
                    UpdatePhase::Verifying => {
                        let progress = describe_download_progress(
                            snap.downloaded_bytes,
                            snap.total_bytes,
                        );
                        card.child(render_update_progress(
                            "正在校验文件大小与 SHA-256 摘要…",
                            progress,
                            false,
                        ))
                    }
                    UpdatePhase::Installing => {
                        let progress = describe_download_progress(
                            snap.downloaded_bytes,
                            snap.total_bytes,
                        );
                        card.child(render_update_progress(
                            "正在安装并验证新版 Quaker，请保持应用打开…",
                            progress,
                            true,
                        ))
                    }
                    UpdatePhase::ReadyToRestart => {
                        if snap.retryable {
                            let msg = snap
                                .message
                                .as_deref()
                                .unwrap_or("启动新版 Quaker 失败，可以重试。");
                            card.child(settings_notice_banner(true, msg.to_owned()))
                        } else {
                            let msg = format!(
                                "已完成 {} 安装与验证。点击「立即重启」切换到新版，现有服务与后台会继续运行。",
                                snap.target_version.as_deref().unwrap_or("新版本")
                            );
                            card.child(settings_notice_banner(false, msg))
                        }
                    }
                    UpdatePhase::Failed => {
                        let msg = snap.message.as_deref().unwrap_or("检查或安装更新失败");
                        card.child(settings_notice_banner(true, msg.to_owned()))
                    }
                };

                let mut actions = div().flex().flex_wrap().items_center().gap_2();
                match phase {
                    UpdatePhase::Idle
                    | UpdatePhase::Checking
                    | UpdatePhase::Available
                    | UpdatePhase::Failed => {
                        let checking = phase == UpdatePhase::Checking;
                        let can_check = !in_flight
                            && !restarting
                            && (phase != UpdatePhase::Failed || snap.retryable);
                        let check_label = if checking {
                            "正在检查…"
                        } else if phase == UpdatePhase::Failed && snap.retryable {
                            "重试"
                        } else {
                            "检查更新"
                        };
                        actions = actions.child(spinning_secondary_button(
                            "settings-check-update",
                            "icons/refresh.svg",
                            check_label.into(),
                            can_check,
                            checking,
                            cx.listener(|this, _, _, cx| this.check_for_update(cx)),
                        ));
                        if phase == UpdatePhase::Available && snap.supported {
                            let on_install = Rc::new(cx.listener(|this, _, _, cx| {
                                this.install_update(cx);
                            }));
                            actions = actions.child(animated_enter(
                                "settings-install-btn-enter",
                                DURATION_FAST,
                                ease_out_cubic,
                                move |delta| {
                                    let on_install = Rc::clone(&on_install);
                                    div()
                                        .opacity(delta)
                                        .child(primary_button(
                                            "settings-install-update",
                                            None,
                                            "下载并安装".into(),
                                            !in_flight && !restarting,
                                            move |e, w, cx| on_install(e, w, cx),
                                        ))
                                        .into_any_element()
                                },
                            ));
                        }
                        if !snap.supported && snap.target_version.is_some() && !checking {
                            actions = actions.child(primary_button(
                                "settings-open-releases",
                                None,
                                "查看 GitHub 发行版".into(),
                                true,
                                |_, _, cx| cx.open_url(update::RELEASES_PAGE),
                            ));
                        } else {
                            actions = actions.child(secondary_button(
                                "settings-open-releases",
                                None,
                                "查看 GitHub 发行版".into(),
                                true,
                                |_, _, cx| cx.open_url(update::RELEASES_PAGE),
                            ));
                        }
                    }
                    UpdatePhase::Downloading => {
                        actions = actions.child(secondary_button(
                            "settings-cancel-update",
                            None,
                            if cancelling {
                                "正在取消…"
                            } else {
                                "取消下载"
                            }
                            .into(),
                            !cancelling,
                            cx.listener(|this, _, _, cx| this.cancel_update_install(cx)),
                        ));
                    }
                    UpdatePhase::Verifying | UpdatePhase::Installing => {}
                    UpdatePhase::ReadyToRestart => {
                        let restart_label = if restarting {
                            "正在重启…"
                        } else if snap.retryable {
                            "重试重启"
                        } else {
                            "立即重启"
                        };
                        actions = actions.child(primary_button(
                            "settings-restart-update",
                            Some("icons/refresh.svg"),
                            restart_label.into(),
                            !restarting,
                            cx.listener(|this, _, window, cx| this.restart_for_update(window, cx)),
                        ));
                    }
                }
                card.child(actions)
            }
            _ => unreachable!(),
        };

        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(settings_page_header(
                "软件更新",
                "从 GitHub Releases 获取正式版本。",
                header_badge,
            ))
            .child(card)
    }

    pub(super) fn render_settings_appearance(&self, cx: &mut Context<Self>) -> gpui::Div {
        let forced_motion = env_reduce_motion();
        let collapsed_groups = self.collapsed_groups.len();
        let collapsed_projects = self.collapsed_projects.len();
        let has_collapsed = collapsed_groups > 0 || collapsed_projects > 0;
        let has_tree_nodes = !self.groups.is_empty() || !self.projects.is_empty();
        let tree_summary = if !has_tree_nodes {
            "当前工作区暂无项目组或项目。".to_string()
        } else if has_collapsed {
            format!("当前已折叠 {collapsed_groups} 个项目组、{collapsed_projects} 个项目。")
        } else {
            "当前所有项目组与项目均已展开。".to_string()
        };

        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(settings_page_header(
                "外观与交互",
                "管理缩放、字体、窗口行为与界面动效。",
                None,
            ))
            .child(self.render_display_preferences(cx))
            .child(settings_card("窗口行为").child(settings_toggle_row(
                "toggle-prefer-tray",
                if cfg!(target_os = "linux") { "关闭弹窗中优先显示「收起到托盘」" } else { "关闭弹窗中优先显示「最小化窗口」" },
                "关闭此选项后，突出显示「退出 Quaker」。",
                self.prefer_tray,
                true,
                cx.listener(|this, _, _, cx| {
                    this.prefer_tray = !this.prefer_tray;
                    this.save_preferences(cx);
                }),
            )))
            .child(
                settings_card("动画与无障碍")
                    .when(forced_motion, |card| {
                        card.child(settings_notice_banner(
                            false,
                            "已通过环境变量 QUAKER_REDUCE_MOTION 强制开启减弱动画。",
                        ))
                    })
                    .child(settings_toggle_row(
                        "toggle-reduce-motion",
                        "减弱界面动画",
                        "关闭连续脉冲与滑动过渡，界面状态切换即时响应。",
                        forced_motion || self.reduce_motion,
                        !forced_motion,
                        cx.listener(|this, _, _, cx| {
                            this.reduce_motion = !this.reduce_motion;
                            set_reduced(cx, this.reduce_motion);
                            if let Some(console) = &this.logs {
                                console.update(cx, |_, cx| cx.notify());
                            }
                            this.save_preferences(cx);
                        }),
                    ))
                    .child(div().h(px(1.)).bg(rgb(BORDER_SUBTLE)))
                    .child(settings_toggle_row(
                        "toggle-smooth-scroll",
                        "平滑滚动",
                        "控制实时日志跟随与「回到最新」的滚动动画；减弱动画开启时自动跳过动画。",
                        self.smooth_scroll,
                        true,
                        cx.listener(|this, _, _, cx| {
                            this.smooth_scroll = !this.smooth_scroll;
                            if let Some(console) = &this.logs {
                                let enabled = this.smooth_scroll;
                                console.update(cx, |console, cx| {
                                    console.set_smooth_scroll(enabled, cx);
                                });
                            }
                            this.save_preferences(cx);
                        }),
                    )),
            )
            .child(
                settings_card("项目树显示").child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_4()
                        .py_1()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .text_size(ui_length(13.))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(rgb(TEXT))
                                        .child("侧栏折叠状态"),
                                )
                                .child(div().text_xs().text_color(rgb(MUTED)).child(tree_summary)),
                        )
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(secondary_button(
                                    "settings-expand-all-tree",
                                    Some("icons/expand-all.svg"),
                                    "全部展开".into(),
                                    has_collapsed,
                                    cx.listener(|this, _, _, cx| {
                                        this.expand_all_tree(cx);
                                        this.settings_feedback = Some((
                                            NotificationKind::Info,
                                            "已展开所有项目组与项目".into(),
                                        ));
                                    }),
                                ))
                                .child(secondary_button(
                                    "settings-collapse-all-tree",
                                    Some("icons/collapse-all.svg"),
                                    "全部折叠".into(),
                                    has_tree_nodes,
                                    cx.listener(|this, _, _, cx| {
                                        this.collapse_all_tree(cx);
                                        this.settings_feedback = Some((
                                            NotificationKind::Info,
                                            "已折叠所有项目组与项目".into(),
                                        ));
                                    }),
                                )),
                        ),
                ),
            )
            .child(
                settings_card("键盘导航参考").child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_x_6()
                        .gap_y_2p5()
                        .child(key_hint("↑ / ↓", "移动项目树焦点"))
                        .child(key_hint("← / →", "折叠或展开节点"))
                        .child(key_hint("Enter", "打开项目或入口"))
                        .child(key_hint("Space", "多选模式勾选项目"))
                        .child(key_hint("Tab / Shift+Tab", "切换界面焦点"))
                        .child(key_hint("Esc", "关闭弹窗或退出多选")),
                ),
            )
    }

    pub(super) fn render_settings_type_defaults(&self, cx: &mut Context<Self>) -> gpui::Div {
        let kind = self.settings_kind.clone();
        let is_jvm = self.settings_argument_kind == ArgumentKind::Jvm;
        let key = self.settings_editor_key();
        let loading = self.pending.contains(&format!("settings:{key}"));
        let saving = self.pending.contains(&format!("configure:{key}"));
        let draft = self.drafts.get(&key);
        let inputs = draft.map(|draft| draft.inputs.clone()).unwrap_or_default();
        let dirty = draft.is_some_and(|draft| draft.dirty);
        let restoring = draft.is_some_and(|draft| draft.inherit);
        let configured = self.scope_settings.get(&key).is_some_and(Option::is_some);
        let legacy = self.legacy_type_settings.contains(&key);
        let read_failed = draft.is_none()
            && self.settings_feedback.as_ref().is_some_and(|(kind, _)| {
                matches!(kind, NotificationKind::Error)
            });

        let badge = draft.map(|_| {
            animated_bool(
                "settings-dirty-badge-anim",
                dirty,
                DURATION_FAST,
                ease_out_cubic,
                move |t| {
                    div()
                        .px_2()
                        .py_0p5()
                        .rounded_sm()
                        .border_1()
                        .border_color(lerp_color(
                            rgb(BORDER_SUBTLE),
                            with_opacity(WARNING, 0.35),
                            t,
                        ))
                        .bg(lerp_color(
                            rgb(SURFACE),
                            with_opacity(WARNING, 0.16),
                            t,
                        ))
                        .text_xs()
                        .text_color(lerp_color(rgb(MUTED), rgb(WARNING), t))
                        .child(if dirty {
                            "未保存"
                        } else if legacy {
                            "旧版后台"
                        } else if configured {
                            "已覆盖"
                        } else {
                            "使用默认"
                        })
                        .into_any_element()
                },
            )
            .into_any_element()
        });

        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(settings_page_header(
                "全局启动参数",
                "按项目类型配置默认参数，每行填写一个参数。优先级从高到低为启动入口、项目、类型默认。",
                badge,
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .rounded_lg()
                    .border_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .bg(rgb(SURFACE))
                    .overflow_hidden()
                    .child(
                        div()
                            .px_4()
                            .py_3()
                            .bg(rgb(PANEL))
                            .border_b_1()
                            .border_color(rgb(BORDER_SUBTLE))
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child({
                                let kinds = ["maven", "cargo", "node"];
                                let selected_idx = kinds
                                    .iter()
                                    .position(|item| *item == self.settings_kind)
                                    .unwrap_or(0);
                                segmented_bar(
                                    "settings-kind-bar",
                                    selected_idx,
                                    BACKGROUND,
                                    kinds
                                        .into_iter()
                                        .map(|item| {
                                            segmented_tab(
                                                SharedString::from(format!("settings-kind-{item}")),
                                                kind_label(item),
                                                self.settings_kind == item,
                                                true,
                                                26.,
                                                cx.listener(move |this, _, _, cx| {
                                                    this.settings_kind = item.into();
                                                    if item != "maven" {
                                                        this.settings_argument_kind = ArgumentKind::App;
                                                    }
                                                    this.settings_feedback = None;
                                                    this.ensure_settings_type_editor(cx);
                                                    cx.notify();
                                                }),
                                            )
                                            .into_any_element()
                                        })
                                        .collect(),
                                )
                            })
                            .when(kind == "maven", |row| {
                                row.child(argument_kind_bar(
                                    "settings-argument-kind-bar",
                                    self.settings_argument_kind,
                                    |this, kind, cx| {
                                        this.settings_argument_kind = kind;
                                        this.settings_feedback = None;
                                        this.ensure_settings_type_editor(cx);
                                        cx.notify();
                                    },
                                    cx,
                                ))
                            })
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_2()
                                    .when(dirty, |row| {
                                        let discard_key = key.clone();
                                        let discard_kind = kind.clone();
                                        let on_discard = Rc::new(cx.listener(move |this, _, _, cx| {
                                            this.discard_draft_for(
                                                &discard_key,
                                                EditorScope::Type,
                                                None,
                                                discard_kind.clone(),
                                                cx,
                                            );
                                        }));
                                        row.child(animated_enter(
                                            "settings-discard-enter",
                                            DURATION_FAST,
                                            ease_out_cubic,
                                            move |delta| {
                                                let on_discard = Rc::clone(&on_discard);
                                                div()
                                                    .opacity(delta)
                                                    .child(secondary_button(
                                                        "settings-discard-args",
                                                        None,
                                                        "放弃草稿".into(),
                                                        !saving,
                                                        move |event, window, cx| {
                                                            on_discard(event, window, cx)
                                                        },
                                                    ))
                                                    .into_any_element()
                                            },
                                        ))
                                    })
                                    .child({
                                        let add_key = key.clone();
                                        secondary_button(
                                            "settings-add-arg",
                                            Some("icons/plus.svg"),
                                            "添加参数".into(),
                                            !saving && draft.is_some(),
                                            cx.listener(move |this, _, _, cx| {
                                                this.add_argument_for(&add_key, cx);
                                            }),
                                        )
                                    })
                                    .when(is_jvm, |row| {
                                        let paste_key = key.clone();
                                        row.child(secondary_button(
                                            "settings-paste-jvm-arguments",
                                            Some("icons/copy.svg"),
                                            "批量粘贴".into(),
                                            !saving && draft.is_some(),
                                            cx.listener(move |this, _, _, cx| {
                                                this.paste_jvm_arguments(&paste_key, cx);
                                            }),
                                        ))
                                    })
                                    .child({
                                        let clear_key = key.clone();
                                        secondary_button(
                                            "settings-empty-type-args",
                                            None,
                                            "使用空参数".into(),
                                            !saving
                                                && draft.is_some()
                                                && (!configured || restoring || !inputs.is_empty()),
                                            cx.listener(move |this, _, _, cx| {
                                                if let Some(draft) = this.drafts.get_mut(&clear_key)
                                                {
                                                    draft.inputs.clear();
                                                    draft.inherit = false;
                                                    draft.dirty = true;
                                                }
                                                cx.notify();
                                            }),
                                        )
                                    })
                                    .when(configured && !legacy, |row| {
                                        let reset_key = key.clone();
                                        row.child(secondary_button(
                                            "settings-reset-type-args",
                                            None,
                                            "恢复默认".into(),
                                            !saving && !dirty,
                                            cx.listener(move |this, _, _, cx| {
                                                if let Some(draft) = this.drafts.get_mut(&reset_key)
                                                {
                                                    draft.inputs.clear();
                                                    draft.inherit = true;
                                                    draft.dirty = true;
                                                }
                                                cx.notify();
                                            }),
                                        ))
                                    })
                                    .child({
                                        let save_key = key.clone();
                                        let save_kind = kind.clone();
                                        save_button(
                                            "settings-save-args",
                                            dirty,
                                            saving,
                                            !saving && draft.is_some(),
                                            cx.listener(move |this, _, _, cx| {
                                                this.save_editor_for(
                                                    save_key.clone(),
                                                    EditorScope::Type,
                                                    None,
                                                    None,
                                                    save_kind.clone(),
                                                    false,
                                                    cx,
                                                );
                                            }),
                                        )
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .p_4()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .when(is_jvm && !read_failed, |container| {
                                container.child(settings_detail(JVM_ARGUMENTS_HINT))
                            })
                            .when(legacy, |container| {
                                container.child(settings_detail(
                                    "当前后台支持读取和保存应用参数。恢复类型默认值需要使用新版 Quaker 重启后台。",
                                ))
                            })
                            .when(loading, |container| {
                                container.child(
                                    div()
                                        .py_6()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .gap_2()
                                        .child(spinning_icon(
                                            "settings-args-loading-spin",
                                            true,
                                            "icons/refresh.svg",
                                            14.,
                                            ACCENT,
                                        ))
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(rgb(MUTED))
                                                .child("正在读取类型默认参数…"),
                                        ),
                                )
                            })
                            .when(!loading, |container| {
                                let kind_pane_id =
                                    SharedString::from(format!("settings-kind-pane-{key}"));
                                let list_el = Rc::new(std::cell::RefCell::new(Some(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_2()
                                        .when(inputs.is_empty() && draft.is_some(), |list| {
                                            list.child(
                                                div()
                                                    .p_4()
                                                    .rounded_md()
                                                    .bg(rgb(BACKGROUND))
                                                    .border_1()
                                                    .border_color(rgb(BORDER_SUBTLE))
                                                    .text_xs()
                                                    .text_color(rgb(MUTED))
                                                    .child(if restoring {
                                                        "保存后将移除该类型的参数覆盖，恢复为系统默认行为。"
                                                    } else if dirty || configured {
                                                        "当前配置为显式空参数列表。"
                                                    } else if legacy {
                                                        "当前类型没有应用参数。"
                                                    } else if is_jvm {
                                                        "暂无额外的 JVM 参数。"
                                                    } else {
                                                        "暂无类型默认应用参数。"
                                                    }),
                                            )
                                        })
                                        .when(draft.is_none(), |list| {
                                            list.child(
                                                div()
                                                    .p_4()
                                                    .rounded_md()
                                                    .bg(rgb(BACKGROUND))
                                                    .border_1()
                                                    .border_color(rgb(BORDER_SUBTLE))
                                                    .flex()
                                                    .items_center()
                                                    .justify_between()
                                                    .gap_3()
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .text_color(rgb(MUTED))
                                                            .child("类型参数暂未加载。"),
                                                    )
                                                    .child(secondary_button(
                                                        "settings-retry-load-args",
                                                        Some("icons/refresh.svg"),
                                                        "重新读取".into(),
                                                        self.client.is_some(),
                                                        cx.listener(|this, _, _, cx| {
                                                            this.settings_feedback = None;
                                                            this.ensure_settings_type_editor(cx);
                                                            cx.notify();
                                                        }),
                                                    )),
                                            )
                                        })
                                        .children(inputs.iter().enumerate().map(|(index, input)| {
                                            let remove_key = key.clone();
                                            let row_id = ("settings-arg-row", input.entity_id());
                                            let input_clone = input.clone();
                                            let on_remove =
                                                Rc::new(cx.listener(move |this, _, _, cx| {
                                                    this.remove_argument_for(&remove_key, index, cx);
                                                }));
                                            animated_enter(
                                                row_id,
                                                DURATION_FAST,
                                                ease_out_cubic,
                                                move |delta| {
                                                    let on_remove = Rc::clone(&on_remove);
                                                    div()
                                                        .opacity(delta)
                                                        .mt(lerp_px(-4., 0., delta))
                                                        .flex()
                                                        .items_center()
                                                        .gap_2p5()
                                                        .child(
                                                            div()
                                                                .w(ui_length(26.))
                                                                .text_right()
                                                                .text_xs()
                                                                .font_family("monospace")
                                                                .text_color(rgb(SUBTLE_TEXT))
                                                                .child(format!("{}", index + 1)),
                                                        )
                                                        .child(
                                                            div()
                                                                .flex_1()
                                                                .min_w_0()
                                                                .child(input_clone.clone()),
                                                        )
                                                        .child(icon_button(
                                                            SharedString::from(format!(
                                                                "settings-remove-arg-{index}"
                                                            )),
                                                            "icons/x.svg",
                                                            true,
                                                            move |event, window, cx| {
                                                                on_remove(event, window, cx)
                                                            },
                                                        ))
                                                        .into_any_element()
                                                },
                                            )
                                        }))
                                        .into_any_element(),
                                )));
                                container.child(animated_enter(
                                    kind_pane_id,
                                    DURATION_FAST,
                                    ease_out_cubic,
                                    move |delta| {
                                        let inner = list_el
                                            .borrow_mut()
                                            .take()
                                            .unwrap_or_else(|| div().into_any_element());
                                        div()
                                            .opacity(delta)
                                            .mt(lerp_px(4., 0., delta))
                                            .child(inner)
                                            .into_any_element()
                                    },
                                ))
                            }),
                    ),
            )
            .child(self.render_settings_args_source())
    }

    pub(super) fn render_settings_args_source(&self) -> gpui::Div {
        let is_jvm = self.settings_argument_kind == ArgumentKind::Jvm;
        let label = if is_jvm {
            "当前选中入口的额外 JVM 参数"
        } else {
            "当前选中入口的应用参数"
        };
        let Some(config) = self.selected_config() else {
            return settings_card(label).child(settings_detail(
                "在主工作区选中启动入口后，这里会展示该入口最终生效的参数来源与参数列表。",
            ));
        };
        if is_jvm && config.kind != "maven" {
            return settings_card(label).child(settings_detail("请选择一个 Maven 启动入口。"));
        }
        let (args, source) = config.arguments(self.settings_argument_kind);
        let card = settings_card(label).child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .min_w_0()
                        .child(kind_badge(&config.kind))
                        .child(
                            div()
                                .text_size(ui_length(13.))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(rgb(TEXT))
                                .truncate()
                                .child(config.name.clone()),
                        ),
                )
                .child(
                    div()
                        .px_2()
                        .py_0p5()
                        .rounded_sm()
                        .bg(rgb(BACKGROUND))
                        .border_1()
                        .border_color(rgb(BORDER_SUBTLE))
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child(format!(
                            "来源：{} · {} 个参数",
                            argument_source_label(source),
                            args.len()
                        )),
                ),
        );
        if args.is_empty() {
            return card.child(settings_detail("当前入口在此分类下没有配置生效的参数。"));
        }
        card.child(
            div()
                .id("settings-effective-args-preview")
                .max_h(ui_length(140.))
                .overflow_y_scroll()
                .p_3()
                .rounded_md()
                .bg(rgb(BACKGROUND))
                .border_1()
                .border_color(rgb(BORDER_SUBTLE))
                .flex()
                .flex_col()
                .gap_1()
                .children(args.iter().enumerate().map(|(index, arg)| {
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .w(ui_length(22.))
                                .text_right()
                                .text_xs()
                                .font_family("monospace")
                                .text_color(rgb(SUBTLE_TEXT))
                                .child(format!("{}", index + 1)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .font_family("monospace")
                                .text_xs()
                                .text_color(rgb(TEXT))
                                .child(arg.clone()),
                        )
                })),
        )
    }

    pub(super) fn render_settings_runtime_logs(&self, cx: &mut Context<Self>) -> gpui::Div {
        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(settings_page_header(
                "运行与日志",
                "配置服务构建运行期间的状态同步频率与输出视图切换行为。",
                None,
            ))
            .child(
                settings_card("实时监控与输出切换")
                    .child(settings_toggle_row(
                        "toggle-auto-poll-logs",
                        "自动刷新运行状态与日志",
                        "构建或运行期间每 1.5 秒自动同步服务状态与当前日志流。",
                        self.auto_poll_logs,
                        true,
                        cx.listener(|this, _, _, cx| {
                            this.auto_poll_logs = !this.auto_poll_logs;
                            if this.auto_poll_logs {
                                this.ensure_live_polling(cx);
                            }
                            this.save_preferences(cx);
                        }),
                    ))
                    .child(div().h(px(1.)).bg(rgb(BORDER_SUBTLE)))
                    .child(settings_toggle_row(
                        "toggle-auto-switch-stdout",
                        "运行后自动切换到标准输出",
                        "当前选中入口由构建阶段进入运行状态时，自动从构建输出切到标准输出。",
                        self.auto_switch_stdout,
                        true,
                        cx.listener(|this, _, _, cx| {
                            this.auto_switch_stdout = !this.auto_switch_stdout;
                            this.save_preferences(cx);
                        }),
                    )),
            )
    }

    pub(super) fn render_settings_ai(&self, cx: &mut Context<Self>) -> gpui::Div {
        let executable = quaker_backend::platform::executable_path();
        let copy_path = executable
            .as_ref()
            .ok()
            .and_then(|path| path.to_str())
            .map(str::to_owned);
        let executable_display = match &executable {
            Ok(path) => path.display().to_string(),
            Err(error) => format!("无法定位：{error}"),
        };
        let checking = self.pending.contains("settings:cli-check");
        let checking_skill = self.pending.contains(SKILL_CHECK_KEY);
        let installing = self.pending.contains(SKILL_INSTALL_KEY);
        let skill_path_display = self
            .skill_status
            .as_ref()
            .and_then(|res| res.as_ref().ok())
            .map(|report| report.path.display().to_string())
            .or_else(|| skill_install_path().ok().map(|p| p.display().to_string()))
            .unwrap_or_else(|| "~/.agents/skills/quaker/SKILL.md".into());
        let (skill_badge_label, skill_badge_color, skill_banner) = if checking_skill {
            ("正在检查…", WARNING, None)
        } else {
            match &self.skill_status {
                Some(Ok(report)) => {
                    let legacy_hint = if report.legacy_path.is_some() {
                        " 检测到旧版 quaker-projects Skill，安装或更新时将自动清理。"
                    } else {
                        ""
                    };
                    match report.status {
                        SkillInstallState::NotInstalled => (
                            "未安装",
                            MUTED,
                            Some((
                                false,
                                format!("尚未安装 quaker Skill，点击「安装 Skill」即可部署。{legacy_hint}"),
                            )),
                        ),
                        SkillInstallState::Installed => (
                            "已安装",
                            SUCCESS_BRIGHT,
                            Some((
                                false,
                                if report.legacy_path.is_some() {
                                    format!("已安装最新版本的 quaker Skill。{legacy_hint}")
                                } else {
                                    "已安装最新版本的 quaker Skill。".into()
                                },
                            )),
                        ),
                        SkillInstallState::UpdateAvailable => (
                            "可更新",
                            WARNING,
                            Some((
                                false,
                                format!(
                                    "检测到本地 Skill 与当前 Quaker 版本不一致，点击「更新 Skill」即可升级。{legacy_hint}"
                                ),
                            )),
                        ),
                    }
                }
                Some(Err(error)) => (
                    "检查失败",
                    DANGER,
                    Some((true, format!("检查 Skill 状态失败：{error}"))),
                ),
                None => ("待检查", MUTED, None),
            }
        };
        let (install_btn_label, install_btn_enabled) = if installing {
            let is_update = matches!(
                &self.skill_status,
                Some(Ok(report)) if report.status == SkillInstallState::UpdateAvailable
            );
            (
                if is_update {
                    "正在更新…"
                } else {
                    "正在安装…"
                },
                false,
            )
        } else {
            match &self.skill_status {
                Some(Ok(report))
                    if report.status == SkillInstallState::Installed
                        && report.legacy_path.is_none() =>
                {
                    ("已安装", false)
                }
                Some(Ok(report))
                    if report.status == SkillInstallState::UpdateAvailable
                        || report.legacy_path.is_some() =>
                {
                    ("更新 Skill", !checking_skill)
                }
                _ => ("安装 Skill", !checking_skill),
            }
        };

        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(settings_page_header(
                "AI 接入",
                "配置 quaker Skill 与本地 CLI，使 AI 助手能够查询项目组、监控运行状态、启停服务并排查日志。",
                None,
            ))
            .child(
                settings_card("Quaker CLI 与连通性检查")
                    .child(copyable_path_row(
                        "settings-copy-cli-inline",
                        "Quaker CLI 可执行文件路径",
                        None,
                        executable_display,
                        copy_path.clone(),
                        cx.listener({
                            let copy_path = copy_path.clone();
                            move |this, _, _, cx| {
                                if let Some(path) = &copy_path {
                                    this.copy_setting(path.clone(), "已复制 CLI 路径", cx);
                                }
                            }
                        }),
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(spinning_secondary_button(
                                "settings-check-cli",
                                "icons/refresh.svg",
                                if checking { "正在检查…" } else { "检查本地 CLI" }.into(),
                                executable.is_ok() && !checking,
                                checking,
                                cx.listener(move |this, _, _, cx| {
                                    if let Ok(path) = &executable {
                                        this.check_cli(path.clone(), cx);
                                    }
                                }),
                            ))
                            .child(secondary_button(
                                "settings-copy-cli-path",
                                Some("icons/copy.svg"),
                                "复制 CLI 路径".into(),
                                copy_path.is_some(),
                                cx.listener(move |this, _, _, cx| {
                                    if let Some(path) = &copy_path {
                                        this.copy_setting(path.clone(), "已复制 CLI 路径", cx);
                                    }
                                }),
                            )),
                    )
                    .child({
                        let current_banner = self.cli_check.as_ref().map(|result| match result {
                            Ok(check) => (
                                false,
                                format!(
                                    "本地 CLI 连通正常 · 后台已登记 {} 个项目。",
                                    check.registered_projects
                                ),
                            ),
                            Err(error) => (true, format!("本地 CLI 检查失败：{error}")),
                        });
                        if let Some(banner) = &current_banner {
                            *self.last_cli_check_banner.borrow_mut() = Some(banner.clone());
                        }
                        let (is_error, message) = current_banner
                            .clone()
                            .or_else(|| self.last_cli_check_banner.borrow().clone())
                            .unwrap_or((false, String::new()));
                        animated_collapse(
                            "settings-cli-check-collapse",
                            current_banner.is_some(),
                            DURATION_FAST,
                            settings_notice_banner(is_error, message),
                        )
                    }),
            )
            .child(
                settings_card("Agent Skill（quaker/SKILL.md）")
                    .child(settings_detail(
                        "默认安装到 ~/.agents/skills/quaker/SKILL.md。支持查询项目组与运行状态、启停/重启服务、读取构建与运行日志及管理参数。",
                    ))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .px_3()
                            .py_2()
                            .rounded_md()
                            .bg(rgb(BACKGROUND))
                            .border_1()
                            .border_color(rgb(BORDER_SUBTLE))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .font_family("monospace")
                                    .text_xs()
                                    .text_color(rgb(TEXT))
                                    .truncate()
                                    .child(skill_path_display),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .px_2()
                                    .py_0p5()
                                    .rounded_sm()
                                    .bg(with_opacity(skill_badge_color, 0.14))
                                    .border_1()
                                    .border_color(with_opacity(skill_badge_color, 0.35))
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(rgb(skill_badge_color))
                                    .child(skill_badge_label),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(spinning_secondary_button(
                                "settings-check-skill",
                                "icons/refresh.svg",
                                if checking_skill {
                                    "正在检查…"
                                } else {
                                    "检查状态"
                                }
                                .into(),
                                !checking_skill && !installing,
                                checking_skill,
                                cx.listener(|this, _, _, cx| this.check_skill_status(cx)),
                            ))
                            .child(primary_button(
                                "settings-install-skill",
                                None,
                                install_btn_label.into(),
                                install_btn_enabled,
                                cx.listener(|this, _, _, cx| this.install_skill(cx)),
                            ))
                            .child(secondary_button(
                                "settings-copy-skill",
                                Some("icons/copy.svg"),
                                "复制 Skill 内容".into(),
                                true,
                                cx.listener(|this, _, _, cx| {
                                    this.copy_setting(SKILL.into(), "已复制 SKILL.md 内容", cx);
                                }),
                            )),
                    )
                    .when_some(skill_banner, |card, (is_error, message)| {
                        card.child(settings_notice_banner(is_error, message))
                    })
                    .child(
                        div()
                            .id("settings-skill-preview")
                            .max_h(ui_length(160.))
                            .overflow_y_scroll()
                            .p_3()
                            .rounded_md()
                            .bg(rgb(CONSOLE_BG))
                            .border_1()
                            .border_color(rgb(BORDER_SUBTLE))
                            .font_family("monospace")
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(SKILL),
                    ),
            )
    }

    pub(super) fn render_settings_diagnostics(&self, cx: &mut Context<Self>) -> gpui::Div {
        let status = if self.list_loading {
            "正在同步…"
        } else if self.connected {
            "后台已连接"
        } else {
            "未连接"
        };
        let socket = self.client.as_ref().map(|client| client.socket_path());
        let socket_copy = socket.as_ref().map(|path| path.display().to_string());
        let socket_display = socket_copy
            .clone()
            .unwrap_or_else(|| "未定位到用户 IPC 目录".into());

        let daemon_log_path = socket
            .and_then(|path| path.parent())
            .map(|path| path.join("daemon.log"));
        let log_exists = daemon_log_path.as_ref().is_some_and(|path| path.is_file());
        let daemon_log_copy = daemon_log_path
            .as_ref()
            .map(|path| path.display().to_string());
        let daemon_log = daemon_log_copy
            .clone()
            .unwrap_or_else(|| "不可用".into());
        let log_badge = daemon_log_path.as_ref().map(|_| {
            if log_exists { "已生成" } else { "未找到" }
        });

        let state_path = state::state_file_path();
        let state_exists = state_path.as_ref().is_some_and(|path| path.is_file());
        let state_copy = state_path.as_ref().map(|path| path.display().to_string());
        let desktop_state = state_copy.clone().unwrap_or_else(|| "不可用".into());
        let state_badge = state_path.as_ref().map(|_| {
            if state_exists { "已保存" } else { "未生成" }
        });

        let version = format!(
            "Quaker {} · {} / {}",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            std::env::consts::ARCH
        );
        let connection_error = self
            .error
            .as_ref()
            .filter(|error| error.transport && !self.list_loading && !self.connected);
        let mut report = format!(
            "{version}\n连接状态：{status}\n控制 Socket：{socket_display}\n后台启动日志：{daemon_log}\n桌面状态文件：{desktop_state}"
        );
        if let Some(error) = connection_error {
            report.push_str(&format!("\n错误代码：{}\n错误信息：{}", error.code, error.message));
        }

        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(settings_page_header(
                "后台与诊断",
                "查看守护进程连接状态、工作区统计概览以及本地日志与状态文件路径。",
                Some(
                    status_badge(
                        (self.connected && !self.list_loading).then_some("running"),
                        status.into(),
                    )
                    .into_any_element(),
                ),
            ))
            .child(animated_collapse(
                "settings-diag-err-collapse",
                connection_error.is_some(),
                DURATION_FAST,
                settings_notice_banner(
                    true,
                    connection_error
                        .map(|error| format!("{} · {}", error.code, error.message))
                        .unwrap_or_default(),
                ),
            ))
            .child(
                settings_card("工作区概览与连接操作")
                    .child(
                        div()
                            .flex()
                            .gap_3()
                            .child(settings_stat_tile("已登记项目", self.projects.len(), TEXT))
                            .child(settings_stat_tile("项目组", self.groups.len(), TEXT))
                            .child(settings_stat_tile("启动入口", self.configs.len(), TEXT))
                            .child(settings_stat_tile(
                                "运行中实例",
                                self.running_count(),
                                if self.running_count() > 0 {
                                    SUCCESS_BRIGHT
                                } else {
                                    MUTED
                                },
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .child(spinning_secondary_button(
                                "settings-refresh-workspace",
                                "icons/refresh.svg",
                                if self.list_loading {
                                    "正在同步…"
                                } else {
                                    "重连并刷新项目"
                                }
                                .into(),
                                self.client.is_some() && !self.list_loading,
                                self.list_loading,
                                cx.listener(|this, _, _, cx| {
                                    this.settings_feedback = None;
                                    this.refresh(cx);
                                }),
                            ))
                            .child(secondary_button(
                                "settings-copy-diagnostics",
                                Some("icons/copy.svg"),
                                "复制完整诊断信息".into(),
                                true,
                                cx.listener(move |this, _, _, cx| {
                                    this.copy_setting(report.clone(), "已复制诊断信息", cx);
                                }),
                            )),
                    ),
            )
            .child(
                settings_card("环境与运行文件")
                    .child(kv_row("软件版本", version))
                    .child(div().h(px(1.)).bg(rgb(BORDER_SUBTLE)))
                    .child(copyable_path_row(
                        "settings-copy-socket-path",
                        "控制 Socket",
                        None,
                        socket_display,
                        socket_copy.clone(),
                        cx.listener(move |this, _, _, cx| {
                            if let Some(path) = &socket_copy {
                                this.copy_setting(path.clone(), "已复制控制 Socket 路径", cx);
                            }
                        }),
                    ))
                    .child(copyable_path_row(
                        "settings-copy-state-path",
                        "桌面状态文件",
                        state_badge,
                        desktop_state,
                        state_copy.clone(),
                        cx.listener(move |this, _, _, cx| {
                            if let Some(path) = &state_copy {
                                this.copy_setting(path.clone(), "已复制桌面状态文件路径", cx);
                            }
                        }),
                    ))
                    .child(copyable_path_row(
                        "settings-copy-daemon-log-path",
                        "后台启动日志",
                        log_badge,
                        daemon_log,
                        daemon_log_copy.clone(),
                        cx.listener(move |this, _, _, cx| {
                            if let Some(path) = &daemon_log_copy {
                                this.copy_setting(path.clone(), "已复制后台日志路径", cx);
                            }
                        }),
                    )),
            )
    }
}

fn settings_page_header(
    title: &'static str,
    description: &'static str,
    right: Option<gpui::AnyElement>,
) -> gpui::Div {
    div()
        .pb_3()
        .border_b_1()
        .border_color(rgb(BORDER_SUBTLE))
        .flex()
        .items_start()
        .justify_between()
        .gap_4()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_base()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(rgb(TEXT))
                        .child(title),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child(description),
                ),
        )
        .when_some(right, |header, element| {
            header.child(div().flex_none().child(element))
        })
}

pub(super) fn settings_card(title: &'static str) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap_3p5()
        .p_4()
        .rounded_lg()
        .bg(rgb(SURFACE))
        .border_1()
        .border_color(rgb(BORDER_SUBTLE))
        .child(
            div()
                .text_sm()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(rgb(TEXT))
                .child(title),
        )
}

fn settings_detail(message: &'static str) -> gpui::Div {
    div().text_xs().text_color(rgb(MUTED)).child(message)
}

fn settings_toggle_row(
    id: impl Into<gpui::ElementId>,
    title: &'static str,
    detail: &'static str,
    enabled: bool,
    interactive: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_4()
        .py_1()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_size(ui_length(13.))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(rgb(TEXT))
                        .child(title),
                )
                .child(div().text_xs().text_color(rgb(MUTED)).child(detail)),
        )
        .child(
            div()
                .flex_none()
                .when(!interactive, |el| el.opacity(0.55))
                .child(toggle_switch(id, enabled, move |event, window, cx| {
                    if interactive {
                        on_click(event, window, cx);
                    }
                })),
        )
}

pub(super) fn kv_row(label: &'static str, value: impl Into<SharedString>) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_4()
        .py_0p5()
        .child(
            div()
                .flex_none()
                .text_xs()
                .text_color(rgb(MUTED))
                .child(label),
        )
        .child(
            div()
                .min_w_0()
                .text_xs()
                .text_color(rgb(TEXT))
                .text_right()
                .truncate()
                .child(value.into()),
        )
}

pub(super) fn copyable_path_row(
    copy_id: &'static str,
    label: &'static str,
    status_tag: Option<&'static str>,
    display_value: String,
    copy_value: Option<String>,
    on_copy: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap_1p5()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(div().text_xs().text_color(rgb(MUTED)).child(label))
                .when_some(status_tag, |row, tag| {
                    row.child(
                        div()
                            .px_1p5()
                            .py_0p5()
                            .rounded_sm()
                            .bg(rgb(BACKGROUND))
                            .border_1()
                            .border_color(rgb(BORDER_SUBTLE))
                            .text_xs()
                            .text_color(rgb(SUBTLE_TEXT))
                            .child(tag),
                    )
                }),
        )
        .child(
            div()
                .px_3()
                .py_1p5()
                .rounded_md()
                .bg(rgb(BACKGROUND))
                .border_1()
                .border_color(rgb(BORDER_SUBTLE))
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .font_family("monospace")
                        .text_xs()
                        .text_color(rgb(TEXT))
                        .truncate()
                        .child(display_value),
                )
                .child(icon_button(
                    copy_id,
                    "icons/copy.svg",
                    copy_value.is_some(),
                    on_copy,
                )),
        )
}

fn settings_stat_tile(label: &'static str, value: usize, value_color: u32) -> impl IntoElement {
    div()
        .flex_1()
        .min_w_0()
        .px_3()
        .py_2p5()
        .rounded_md()
        .bg(rgb(BACKGROUND))
        .border_1()
        .border_color(rgb(BORDER_SUBTLE))
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_xs()
                .text_color(rgb(MUTED))
                .truncate()
                .child(label),
        )
        .child(
            div()
                .text_lg()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(rgb(value_color))
                .child(format!("{value}")),
        )
}

fn settings_notice_banner(is_error: bool, message: impl Into<SharedString>) -> impl IntoElement {
    let (accent, icon_path) = if is_error {
        (DANGER, "icons/alert.svg")
    } else {
        (SUCCESS, "icons/check.svg")
    };
    let text_color = if is_error { DANGER } else { SUCCESS_BRIGHT };
    div()
        .px_3()
        .py_2p5()
        .rounded_md()
        .bg(with_opacity(accent, 0.12))
        .border_1()
        .border_color(with_opacity(accent, 0.35))
        .flex()
        .items_center()
        .gap_2()
        .child(svg_icon(icon_path, 14., text_color))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_xs()
                .text_color(rgb(text_color))
                .child(message.into()),
        )
}

#[derive(Debug, PartialEq)]
struct DownloadProgress {
    label: String,
    ratio: Option<f32>,
}

fn effective_update_phase(snapshot: &UpdateSnapshot, in_flight: bool) -> UpdatePhase {
    if !in_flight {
        return snapshot.phase;
    }
    match snapshot.phase {
        UpdatePhase::Idle | UpdatePhase::Failed => UpdatePhase::Checking,
        UpdatePhase::Available => UpdatePhase::Downloading,
        phase => phase,
    }
}

fn describe_download_progress(
    downloaded_bytes: Option<u64>,
    total_bytes: Option<u64>,
) -> DownloadProgress {
    match (downloaded_bytes, total_bytes) {
        (Some(downloaded), Some(total)) if total > 0 => {
            let ratio = (downloaded as f64 / total as f64).clamp(0.0, 1.0);
            DownloadProgress {
                label: format!(
                    "{} / {}（{:.0}%）",
                    format_bytes(downloaded as f64),
                    format_bytes(total as f64),
                    ratio * 100.0
                ),
                ratio: Some(ratio as f32),
            }
        }
        (None, Some(total)) if total > 0 => DownloadProgress {
            label: format!("0 B / {}（0%）", format_bytes(total as f64)),
            ratio: Some(0.0),
        },
        (Some(downloaded), _) => DownloadProgress {
            label: format!("已接收 {}（总大小未知）", format_bytes(downloaded as f64)),
            ratio: None,
        },
        (None, _) => DownloadProgress {
            label: "总大小未知，等待数据…".into(),
            ratio: None,
        },
    }
}

fn render_update_progress(
    stage: &'static str,
    progress: DownloadProgress,
    installing: bool,
) -> impl IntoElement {
    let accent = if installing { SUCCESS_BRIGHT } else { ACCENT };
    let bar = match progress.ratio {
        Some(ratio) => div()
            .h(ui_length(6.))
            .w_full()
            .rounded_full()
            .overflow_hidden()
            .bg(rgb(BACKGROUND))
            .border_1()
            .border_color(rgb(BORDER_SUBTLE))
            .child(
                div()
                    .h_full()
                    .w(relative(ratio))
                    .rounded_full()
                    .bg(rgb(accent)),
            )
            .into_any_element(),
        None => div()
            .text_xs()
            .text_color(rgb(SUBTLE_TEXT))
            .child("未提供总字节数，无法预估剩余百分比。")
            .into_any_element(),
    };

    div()
        .flex()
        .flex_col()
        .gap_2()
        .p_3()
        .rounded_md()
        .bg(rgb(BACKGROUND))
        .border_1()
        .border_color(rgb(BORDER_SUBTLE))
        .child(
            div()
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
                        .child(spinning_icon(
                            "settings-update-stage-spin",
                            true,
                            "icons/refresh.svg",
                            13.,
                            accent,
                        ))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(rgb(TEXT))
                                .truncate()
                                .child(stage),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .whitespace_nowrap()
                        .child(progress.label),
                ),
        )
        .child(bar)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describes_known_and_unknown_total_download_progress_honestly() {
        let known = describe_download_progress(Some(512), Some(1024));
        assert_eq!(known.label, "512 B / 1.0 KiB（50%）");
        assert_eq!(known.ratio, Some(0.5));

        let unknown_bytes = describe_download_progress(Some(2048), None);
        assert_eq!(unknown_bytes.label, "已接收 2.0 KiB（总大小未知）");
        assert_eq!(unknown_bytes.ratio, None);

        let zero_total = describe_download_progress(Some(256), Some(0));
        assert_eq!(zero_total.label, "已接收 256 B（总大小未知）");
        assert_eq!(zero_total.ratio, None);

        let empty_unknown = describe_download_progress(None, None);
        assert_eq!(empty_unknown.label, "总大小未知，等待数据…");
        assert_eq!(empty_unknown.ratio, None);
    }

    #[test]
    fn effective_update_phase_masks_dispatch_lag_without_altering_active_phases() {
        let mut snap = UpdateSnapshot {
            current_version: "0.1.1".into(),
            target_version: Some("0.1.2".into()),
            supported: true,
            phase: UpdatePhase::Idle,
            downloaded_bytes: None,
            total_bytes: None,
            message: None,
            retryable: false,
        };
        assert_eq!(effective_update_phase(&snap, false), UpdatePhase::Idle);
        assert_eq!(effective_update_phase(&snap, true), UpdatePhase::Checking);

        snap.phase = UpdatePhase::Available;
        assert_eq!(effective_update_phase(&snap, true), UpdatePhase::Downloading);

        snap.phase = UpdatePhase::Verifying;
        assert_eq!(effective_update_phase(&snap, true), UpdatePhase::Verifying);

        snap.phase = UpdatePhase::Failed;
        assert_eq!(effective_update_phase(&snap, true), UpdatePhase::Checking);
    }
}
