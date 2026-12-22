use crate::update::{self, UpdatePhase, UpdateSnapshot, Updater};
mod font_picker;

pub(super) use font_picker::TerminalFontPicker;

use std::{ops::RangeInclusive, path::PathBuf, process::Command, rc::Rc, time::Duration};

use crate::{
    ArgumentKind,
    cli::{
        Check, SKILL, SkillInstallAction, SkillInstallState, SkillStatusReport,
        install_skill as install_quaker_skill, skill_install_path, skill_status,
    },
};
use gpui::{
    Context, Entity, Focusable, KeyDownEvent, SharedString, Subscription, Task, TextSystem, Window,
    div, font, prelude::*, px, relative, rgb,
};

use super::{
    EditorScope, JVM_ARGUMENTS_HINT, NotificationKind, QuakerApp, argument_kind_bar,
    argument_source_label, runtime_dashboard::format_bytes,
};
use crate::gui::{
    components::{
        danger_button, icon_button, key_hint, kind_badge, primary_button, save_button,
        secondary_button, segmented_bar, segmented_tab, spinning_secondary_button, status_badge,
        svg_icon,
    },
    state::{self, AppearancePreferences},
    theme::{
        ThemeDefinition, ThemeId, ThemeMode, ThemePalette, all_themes, kind_label, palette,
        theme_definition, ui_length, with_opacity,
    },
};
use perch_ui::{
    TextInput,
    color::lerp_color,
    motion::{
        DURATION_FAST, animated_bool, animated_collapse, animated_enter, ease_out_cubic,
        env_reduce_motion, lerp_px, set_reduced, spinning_icon, with_focus_visible,
    },
};

const SKILL_CHECK_KEY: &str = "settings:skill-check";
const SKILL_INSTALL_KEY: &str = "settings:skill-install";

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum SettingsTab {
    Appearance,
    TypeDefaults,
    RuntimeLogs,
    Environments,
    Ai,
    Diagnostics,
    Updates,
}

impl SettingsTab {
    pub(super) const NAVIGATION: [(Self, &'static str, &'static str); 7] = [
        (Self::Appearance, "icons/layers.svg", "外观与交互"),
        (Self::TypeDefaults, "icons/sliders.svg", "全局启动参数"),
        (Self::RuntimeLogs, "icons/terminal.svg", "运行与日志"),
        (Self::Environments, "icons/cpu.svg", "运行环境"),
        (Self::Ai, "icons/code.svg", "AI 接入"),
        (Self::Diagnostics, "icons/activity.svg", "后台与诊断"),
        (Self::Updates, "icons/refresh.svg", "软件更新"),
    ];
}

const UPDATE_POLL_INTERVAL: Duration = Duration::from_millis(150);
const AUTO_UPDATE_INITIAL_DELAY: Duration = Duration::from_secs(2);
const AUTO_UPDATE_CHECK_INTERVAL: Duration = Duration::from_secs(12 * 60 * 60);

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum UpdateInFlight {
    Check,
    Install,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum UpdateBadgeState {
    Available { version: String },
    InProgress { label: String },
    ReadyToRestart { version: String },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct UpdatePromptContent {
    pub(super) version: String,
    pub(super) current_version: String,
    pub(super) ready_to_restart: bool,
    pub(super) can_install_in_app: bool,
}

#[derive(Default)]
pub(super) struct UpdateUiState {
    pub(super) updater: Option<Updater>,
    pub(super) snapshot: Option<UpdateSnapshot>,
    pub(super) in_flight: Option<UpdateInFlight>,
    restarting: bool,
    pub(super) poll_task: Option<Task<()>>,
    pub(super) auto_check_task: Option<Task<()>>,
    pub(super) auto_checked_once: bool,
    pub(super) prompt_open: bool,
    pub(super) prompted_version: Option<String>,
    pub(super) notified_version: Option<String>,
    pub(super) notified_ready_version: Option<String>,
    pub(super) last_prompt_content: std::cell::RefCell<Option<UpdatePromptContent>>,
}

impl UpdateUiState {
    fn should_poll(&self) -> bool {
        self.in_flight.is_some()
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

    pub(super) fn snapshot_for_resume(&self) -> Option<UpdateResumeSnapshot> {
        let updater = self.updater.clone()?;
        Some(UpdateResumeSnapshot {
            updater,
            auto_checked_once: self.auto_checked_once,
            prompt_open: self.prompt_open,
            prompted_version: self.prompted_version.clone(),
            notified_version: self.notified_version.clone(),
            notified_ready_version: self.notified_ready_version.clone(),
        })
    }

    pub(super) fn restore_from_resume(&mut self, resume: UpdateResumeSnapshot) {
        self.updater = Some(resume.updater);
        self.auto_checked_once = resume.auto_checked_once;
        self.prompt_open = resume.prompt_open;
        self.prompted_version = resume.prompted_version;
        self.notified_version = resume.notified_version;
        self.notified_ready_version = resume.notified_ready_version;
    }
}

pub(super) struct UpdateResumeSnapshot {
    updater: Updater,
    auto_checked_once: bool,
    prompt_open: bool,
    prompted_version: Option<String>,
    notified_version: Option<String>,
    notified_ready_version: Option<String>,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum ThemeFilter {
    All,
    Dark,
    Light,
}

impl ThemeFilter {
    const ALL: [Self; 3] = [Self::All, Self::Dark, Self::Light];

    const fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Dark => "深色",
            Self::Light => "浅色",
        }
    }

    fn matches(self, mode: ThemeMode) -> bool {
        match self {
            Self::All => true,
            Self::Dark => mode == ThemeMode::Dark,
            Self::Light => mode == ThemeMode::Light,
        }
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
        } else if tab == SettingsTab::Environments {
            self.check_environments(false, cx);
            self.load_maven_build_settings(cx);
        } else if tab == SettingsTab::RuntimeLogs {
            self.load_log_retention_stats(cx);
        } else if tab == SettingsTab::Ai {
            self.check_skill_status(cx);
        }
        if tab != SettingsTab::Environments {
            self.env_ui.highlighted_env = None;
        }
        if tab == SettingsTab::Updates {
            self.on_open_updates_view(cx);
        } else {
            self.on_leave_updates_view();
        }
        cx.notify();
    }

    pub(super) fn copy_setting(
        &mut self,
        text: String,
        message: &'static str,
        cx: &mut Context<Self>,
    ) {
        self.settings_feedback = Some((NotificationKind::Info, message.into()));
        self.copy_text(text, message, cx);
    }

    pub(super) fn save_preferences(&mut self, cx: &mut Context<Self>) {
        self.settings_feedback = match self.write_ui_state() {
            Ok(()) => None,
            Err(error) => {
                let message = format!("偏好已在当前窗口生效，保存失败：{error}");
                self.push_notification(NotificationKind::Error, message.clone(), cx);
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
                            .text_color(rgb(palette().muted))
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

    pub(super) fn apply_theme(&mut self, theme: ThemeId, cx: &mut Context<Self>) {
        if self.appearance.theme == theme {
            return;
        }
        self.appearance.theme = theme;
        crate::gui::theme::set_theme(cx, theme);
        self.save_preferences(cx);
    }

    fn render_theme_preferences(
        &self,
        layout: crate::gui::shell::Viewport,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let c = palette();
        let active_theme = self.appearance.theme;
        let active_def = theme_definition(active_theme);
        let filter = self.theme_filter;
        let filtered: Vec<&'static ThemeDefinition> = all_themes()
            .iter()
            .filter(|theme| filter.matches(theme.palette.mode))
            .collect();

        let filter_bar = segmented_bar(
            "settings-theme-filter",
            filter as usize,
            c.background,
            ThemeFilter::ALL
                .into_iter()
                .map(|item| {
                    segmented_tab(
                        ("settings-theme-filter-tab", item as usize),
                        item.label(),
                        filter == item,
                        true,
                        24.,
                        cx.listener(move |this, _, _, cx| {
                            this.theme_filter = item;
                            cx.notify();
                        }),
                    )
                    .into_any_element()
                })
                .collect(),
        );

        let mut grid = div().flex().flex_col().gap_2p5();
        let cols = layout.theme_columns();
        for pair in filtered.chunks(cols) {
            let mut row = div().flex().gap_2p5();
            for theme in pair {
                let selected = theme.id == active_theme;
                row = row.child(self.render_theme_option_card(theme, selected, cx));
            }
            for _ in 0..crate::gui::shell::empty_slots(cols, pair.len()) {
                row = row.child(div().flex_1().min_w_0());
            }
            grid = grid.child(row);
        }

        settings_card("界面主题")
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .text_color(rgb(c.muted))
                            .child("保留 10 套工作台主题，默认采用曜石蓝宝 / 凝脂钴蓝（Obsidian Sapphire）深浅色配方，切换后立即生效。"),
                    )
                    .child(filter_bar),
            )
            .child(grid)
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
                            .text_xs()
                            .text_color(rgb(c.muted))
                            .child(format!("当前主题：{}（{}）", active_def.name, active_def.subtitle)),
                    )
                    .child(secondary_button(
                        "reset-theme-preference",
                        None,
                        "恢复默认主题".into(),
                        active_theme != ThemeId::QuakerDark,
                        cx.listener(|this, _, _, cx| {
                            this.apply_theme(ThemeId::QuakerDark, cx);
                        }),
                    )),
            )
    }

    fn render_theme_option_card(
        &self,
        theme: &'static ThemeDefinition,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let c = palette();
        let theme_id = theme.id;
        let is_default = theme_id == ThemeId::QuakerDark;
        let preview = render_theme_preview(&theme.palette);
        let on_click = Rc::new(cx.listener(move |this, _, _, cx| {
            this.apply_theme(theme_id, cx);
        }));
        let on_key = Rc::new(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                this.apply_theme(theme_id, cx);
                cx.stop_propagation();
            }
        }));

        div()
            .flex_1()
            .min_w_0()
            .child(with_focus_visible(move |show_focus| {
                let on_click = Rc::clone(&on_click);
                let on_key = Rc::clone(&on_key);
                div()
                    .id(("theme-option", theme_id as usize))
                    .tab_index(0)
                    .when(show_focus, |el| {
                        el.focus(move |style| style.border_1().border_color(rgb(c.accent)))
                    })
                    .w_full()
                    .p_2p5()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(if selected { c.accent } else { c.border_subtle }))
                    .bg(if selected {
                        with_opacity(c.accent, 0.10)
                    } else {
                        rgb(c.background).into()
                    })
                    .cursor_pointer()
                    .hover(move |style| {
                        if selected {
                            style.border_color(rgb(c.accent_hover))
                        } else {
                            style.bg(rgb(c.hover)).border_color(rgb(c.border))
                        }
                    })
                    .active(|style| style.opacity(0.88))
                    .on_click(move |event, window, cx| on_click(event, window, cx))
                    .on_key_down(move |event, window, cx| on_key(event, window, cx))
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(preview)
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
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(rgb(c.text))
                                            .truncate()
                                            .child(theme.name),
                                    )
                                    .when(is_default, |row| {
                                        row.child(
                                            div()
                                                .flex_none()
                                                .px_1p5()
                                                .py_0p5()
                                                .rounded_sm()
                                                .bg(with_opacity(c.accent, 0.14))
                                                .text_size(ui_length(10.))
                                                .font_weight(gpui::FontWeight::MEDIUM)
                                                .text_color(rgb(c.accent))
                                                .child("默认"),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(c.muted))
                                    .truncate()
                                    .child(theme.subtitle),
                            ),
                    )
                    .when(selected, |card| {
                        card.child(svg_icon("icons/check.svg", 14., c.accent))
                    })
                    .into_any_element()
            }))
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
                    let theme = this.appearance.theme;
                    this.appearance = AppearancePreferences {
                        theme,
                        ..AppearancePreferences::default()
                    };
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
            let mut cmd = Command::new(executable);
            cmd.arg("check");
            crate::platform::configure_background_command(&mut cmd);
            let output = cmd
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
        if self.update_ui.updater.is_some() {
            self.sync_update_snapshot();
            if self.settings_open && self.settings_tab == SettingsTab::Updates {
                self.ensure_update_polling(cx);
            }
            self.schedule_auto_update_check(cx);
            cx.notify();
            return;
        }
        let task = cx.background_executor().spawn(async { Updater::default() });
        cx.spawn(async move |this, cx| {
            let updater = task.await;
            let _ = this.update(cx, |this, cx| {
                this.update_ui.updater = Some(updater);
                this.sync_update_snapshot();
                if this.settings_open && this.settings_tab == SettingsTab::Updates {
                    this.ensure_update_polling(cx);
                }
                this.schedule_auto_update_check(cx);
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

    pub(super) fn stop_auto_update_check(&mut self) {
        self.update_ui.auto_check_task = None;
    }

    pub(super) fn schedule_auto_update_check(&mut self, cx: &mut Context<Self>) {
        if !self.auto_check_updates || self.update_ui.updater.is_none() {
            self.update_ui.auto_check_task = None;
            return;
        }
        if self.update_ui.auto_check_task.is_some() {
            return;
        }
        self.update_ui.auto_check_task = Some(cx.spawn(async move |this, cx| {
            loop {
                let delay = this
                    .update(cx, |this, _| {
                        if !this.auto_check_updates {
                            return None;
                        }
                        Some(if this.update_ui.auto_checked_once {
                            AUTO_UPDATE_CHECK_INTERVAL
                        } else {
                            AUTO_UPDATE_INITIAL_DELAY
                        })
                    })
                    .ok()
                    .flatten();
                let Some(delay) = delay else {
                    break;
                };
                cx.background_executor().timer(delay).await;
                let keep_going = this
                    .update(cx, |this, cx| {
                        if !this.auto_check_updates {
                            this.update_ui.auto_check_task = None;
                            return false;
                        }
                        this.run_auto_update_check(cx);
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        }));
    }

    fn trigger_auto_update_check_now(&mut self, cx: &mut Context<Self>) {
        if !self.auto_check_updates {
            return;
        }
        let should_run = !self.update_ui.auto_checked_once
            || self.update_ui.snapshot.as_ref().is_some_and(|snap| {
                snap.phase == UpdatePhase::Idle && snap.target_version.is_none()
            });
        if should_run {
            self.run_auto_update_check(cx);
        }
    }

    fn start_update_check(&mut self, auto: bool, cx: &mut Context<Self>) {
        self.update_ui.auto_checked_once = true;
        let Some(updater) = self.update_ui.updater.clone() else {
            return;
        };
        if self.update_ui.in_flight.is_some() || self.update_ui.restarting {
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
        if !auto {
            self.update_ui.prompt_open = false;
        }
        self.update_ui.in_flight = Some(UpdateInFlight::Check);
        self.ensure_update_polling(cx);
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            if auto {
                updater.check_auto()
            } else {
                updater.check()
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.update_ui.in_flight = None;
                this.update_ui.poll_task = None;
                this.sync_update_snapshot();
                if auto {
                    if result.is_ok() {
                        this.handle_auto_update_result(cx);
                    }
                } else if let Some(target) = this
                    .update_ui
                    .snapshot
                    .as_ref()
                    .and_then(|snap| snap.target_version.as_deref())
                    && this.skipped_update_version.as_deref() == Some(target)
                {
                    this.skipped_update_version = None;
                    let _ = this.write_ui_state();
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn run_auto_update_check(&mut self, cx: &mut Context<Self>) {
        self.start_update_check(true, cx);
    }

    fn handle_auto_update_result(&mut self, cx: &mut Context<Self>) {
        let Some(snap) = self.update_ui.snapshot.clone() else {
            return;
        };
        let Some(prompt) =
            update_prompt_content(Some(&snap), self.skipped_update_version.as_deref())
        else {
            return;
        };
        let version = prompt.version.clone();
        if prompt.ready_to_restart {
            if self.update_ui.notified_ready_version.as_deref() != Some(version.as_str()) {
                self.update_ui.notified_ready_version = Some(version.clone());
                self.set_notice(
                    format!("Quaker {version} 已安装就绪，重启桌面即可生效。"),
                    cx,
                );
            }
        } else if self.update_ui.notified_version.as_deref() != Some(version.as_str()) {
            self.update_ui.notified_version = Some(version.clone());
            let notice = if prompt.can_install_in_app {
                format!("发现新版本 Quaker {version}，可在「设置 → 软件更新」中下载并安装。")
            } else {
                format!("发现新版本 Quaker {version}，请前往 GitHub Releases 下载更新。")
            };
            self.set_notice(notice, cx);
        }
        let viewing_updates = self.settings_open && self.settings_tab == SettingsTab::Updates;
        if self.update_ui.prompted_version.as_deref() != Some(version.as_str()) {
            self.update_ui.prompted_version = Some(version);
            if !viewing_updates {
                self.update_ui.prompt_open = true;
            }
        }
    }

    fn handle_post_install_update(&mut self, cx: &mut Context<Self>) {
        let Some(snap) = self.update_ui.snapshot.clone() else {
            return;
        };
        let viewing_updates = self.settings_open && self.settings_tab == SettingsTab::Updates;
        match snap.phase {
            UpdatePhase::ReadyToRestart => {
                if let Some(version) = snap.target_version.as_deref()
                    && self.update_ui.notified_ready_version.as_deref() != Some(version)
                {
                    self.update_ui.notified_ready_version = Some(version.to_owned());
                    self.set_notice(
                        format!("Quaker {version} 已安装就绪，重启桌面即可生效。"),
                        cx,
                    );
                }
                if !viewing_updates {
                    self.update_ui.prompt_open = true;
                }
            }
            UpdatePhase::Failed if !viewing_updates => {
                let detail = snap
                    .message
                    .as_deref()
                    .unwrap_or("请前往「设置 → 软件更新」查看详情");
                self.set_warning(format!("更新安装失败：{detail}"), cx);
            }
            _ => {}
        }
    }

    pub(super) fn on_open_updates_view(&mut self, cx: &mut Context<Self>) {
        self.sync_update_snapshot();
        self.ensure_update_polling(cx);
    }

    pub(super) fn on_leave_updates_view(&mut self) {
        if self.update_ui.in_flight != Some(UpdateInFlight::Install) {
            self.update_ui.poll_task = None;
        }
    }

    fn ensure_update_polling(&mut self, cx: &mut Context<Self>) {
        let viewing_updates = self.settings_open && self.settings_tab == SettingsTab::Updates;
        let should_poll = (viewing_updates && self.update_ui.should_poll())
            || self.update_ui.in_flight == Some(UpdateInFlight::Install);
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
                        let viewing =
                            this.settings_open && this.settings_tab == SettingsTab::Updates;
                        let active = (viewing && this.update_ui.should_poll())
                            || this.update_ui.in_flight == Some(UpdateInFlight::Install);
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

    pub(super) fn check_for_update(&mut self, cx: &mut Context<Self>) {
        self.start_update_check(false, cx);
    }

    pub(super) fn install_update(&mut self, cx: &mut Context<Self>) {
        let Some(updater) = self.update_ui.updater.clone() else {
            return;
        };
        if self.update_ui.in_flight.is_some() || self.update_ui.restarting {
            return;
        }
        let snapshot = updater.snapshot();
        self.update_ui.snapshot = Some(snapshot.clone());
        if !snapshot.supported || snapshot.phase != UpdatePhase::Available {
            return;
        }
        if let Some(target) = snapshot.target_version.as_deref()
            && self.skipped_update_version.as_deref() == Some(target)
        {
            self.skipped_update_version = None;
            let _ = self.write_ui_state();
        }
        self.update_ui.prompt_open = false;
        self.update_ui.in_flight = Some(UpdateInFlight::Install);
        self.ensure_update_polling(cx);
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { updater.install() });
        cx.spawn(async move |this, cx| {
            let _result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.update_ui.in_flight = None;
                this.update_ui.poll_task = None;
                this.sync_update_snapshot();
                this.handle_post_install_update(cx);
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

    pub(super) fn restart_for_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(updater) = self.update_ui.updater.clone() else {
            return;
        };
        if self.update_ui.in_flight.is_some() || self.update_ui.restarting {
            return;
        }
        let snapshot = updater.snapshot();
        self.update_ui.snapshot = Some(snapshot.clone());
        if snapshot.phase != UpdatePhase::ReadyToRestart {
            return;
        }
        self.update_ui.prompt_open = false;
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

    pub(super) fn header_update_badge(&self) -> Option<UpdateBadgeState> {
        update_badge_state(
            self.update_ui.snapshot.as_ref(),
            self.update_ui.in_flight,
            self.skipped_update_version.as_deref(),
        )
    }

    pub(super) fn active_update_prompt(&self) -> Option<UpdatePromptContent> {
        update_prompt_content(
            self.update_ui.snapshot.as_ref(),
            self.skipped_update_version.as_deref(),
        )
    }

    pub(super) fn dismiss_update_prompt(&mut self, cx: &mut Context<Self>) {
        if self.update_ui.prompt_open {
            self.update_ui.prompt_open = false;
            cx.notify();
        }
    }

    pub(super) fn skip_current_update_version(&mut self, cx: &mut Context<Self>) {
        if let Some(version) = self
            .update_ui
            .snapshot
            .as_ref()
            .and_then(|snap| snap.target_version.clone())
        {
            self.skipped_update_version = Some(version);
            self.update_ui.prompt_open = false;
            self.save_preferences(cx);
        }
    }

    pub(super) fn render_settings_updates(&self, cx: &mut Context<Self>) -> gpui::Div {
        let snapshot = self.update_ui.snapshot.as_ref();
        let in_flight = self.update_ui.in_flight.is_some();
        let restarting = self.update_ui.restarting;
        let phase = snapshot.map(|snap| effective_update_phase_for(snap, self.update_ui.in_flight));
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

        let c = palette();
        let mut card = settings_card("版本信息")
            .child(kv_row("当前运行版本", format!("Quaker {current_version}")));
        if let Some(target_version) = snapshot.and_then(|snap| snap.target_version.as_deref()) {
            card = card.child(kv_row("目标版本", format!("Quaker {target_version}")));
        }

        let card = match (snapshot, phase) {
            (None, _) => card.child(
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
                                c.muted
                            } else {
                                c.text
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
                            .text_color(rgb(c.muted))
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
                            (msg, c.text)
                        } else {
                            let msg = snap.message.clone().unwrap_or_else(|| {
                                "当前安装需通过 GitHub Releases 手动升级。".into()
                            });
                            (msg, c.muted)
                        };
                        card.child(div().text_xs().text_color(rgb(color)).child(message))
                    }
                    UpdatePhase::Downloading => {
                        let progress =
                            describe_download_progress(snap.downloaded_bytes, snap.total_bytes);
                        let stage = if cancelling {
                            "正在取消下载…"
                        } else {
                            "正在下载更新包…"
                        };
                        card.child(render_update_progress(stage, progress, false))
                    }
                    UpdatePhase::Verifying => {
                        let progress =
                            describe_download_progress(snap.downloaded_bytes, snap.total_bytes);
                        card.child(render_update_progress(
                            "正在校验文件大小与 SHA-256 摘要…",
                            progress,
                            false,
                        ))
                    }
                    UpdatePhase::Installing => {
                        let progress =
                            describe_download_progress(snap.downloaded_bytes, snap.total_bytes);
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

        let mut auto_card = settings_card("自动检查").child(settings_toggle_row(
            "toggle-auto-check-updates",
            "自动检查更新",
            "启动桌面端及长时间运行时，后台静默检查 GitHub Releases 并在发现新版本时提示。",
            self.auto_check_updates,
            true,
            cx.listener(|this, _, _, cx| {
                this.auto_check_updates = !this.auto_check_updates;
                this.save_preferences(cx);
                if this.auto_check_updates {
                    this.trigger_auto_update_check_now(cx);
                    this.schedule_auto_update_check(cx);
                } else {
                    this.stop_auto_update_check();
                }
            }),
        ));
        if let Some(skipped) = &self.skipped_update_version {
            let skipped = skipped.clone();
            auto_card = auto_card
                .child(div().h(px(1.)).bg(rgb(c.border_subtle)))
                .child(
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
                                        .text_color(rgb(c.text))
                                        .child(format!("已忽略版本 {skipped}")),
                                )
                                .child(div().text_xs().text_color(rgb(c.muted)).child(
                                    "后台自动检查将跳过此版本的弹窗与头部提示，直到发布更新版本。",
                                )),
                        )
                        .child(secondary_button(
                            "settings-clear-skipped-update",
                            None,
                            "恢复提醒".into(),
                            true,
                            cx.listener(|this, _, _, cx| {
                                this.skipped_update_version = None;
                                this.save_preferences(cx);
                            }),
                        )),
                );
        }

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
            .child(auto_card)
    }

    pub(super) fn render_settings_appearance(
        &self,
        layout: crate::gui::shell::Viewport,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let c = palette();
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
                "管理界面主题、缩放、字体、窗口行为与界面动效。",
                None,
            ))
            .child(self.render_theme_preferences(layout, cx))
            .child(self.render_display_preferences(cx))
            .child(
                settings_card("窗口行为")
                    .child(settings_toggle_row(
                        "toggle-confirm-on-close",
                        "关闭窗口时弹出确认提醒",
                        "点击窗口关闭按钮时询问操作；在关闭弹窗中勾选「记住我的选择」后可在此重新开启。",
                        !self.skip_close_prompt,
                        true,
                        cx.listener(|this, _, _, cx| {
                            this.skip_close_prompt = !this.skip_close_prompt;
                            this.save_preferences(cx);
                        }),
                    ))
                    .child(div().h(px(1.)).bg(rgb(c.border_subtle)))
                    .child(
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
                                            .text_color(rgb(c.text))
                                            .child("关闭窗口默认动作"),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(rgb(c.muted))
                                            .child(if self.skip_close_prompt {
                                                "已记住选择：点击关闭按钮时将直接执行此动作。"
                                            } else {
                                                "关闭确认弹窗中默认高亮的操作按钮。"
                                            }),
                                    ),
                            )
                            .child(segmented_bar(
                                "settings-close-action-bar",
                                if self.prefer_tray { 0 } else { 1 },
                                c.background,
                                vec![
                                    segmented_tab(
                                        "settings-close-action-tray",
                                        "收起到托盘",
                                        self.prefer_tray,
                                        true,
                                        26.,
                                        cx.listener(|this, _, _, cx| {
                                            if !this.prefer_tray {
                                                this.prefer_tray = true;
                                                this.save_preferences(cx);
                                            }
                                        }),
                                    )
                                    .into_any_element(),
                                    segmented_tab(
                                        "settings-close-action-quit",
                                        "退出 Quaker",
                                        !self.prefer_tray,
                                        true,
                                        26.,
                                        cx.listener(|this, _, _, cx| {
                                            if this.prefer_tray {
                                                this.prefer_tray = false;
                                                this.save_preferences(cx);
                                            }
                                        }),
                                    )
                                    .into_any_element(),
                                ],
                            )),
                    ),
            )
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
                    .child(div().h(px(1.)).bg(rgb(c.border_subtle)))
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
                    ))
                    .child(div().h(px(1.)).bg(rgb(c.border_subtle)))
                    .child({
                        let blur_supported = crate::gui::shell::compositor_supports_window_blur();
                        let blur_desc = if blur_supported {
                            "启用合成器窗口背景毛玻璃（DirectComposition / CoreAnimation / KWin / GNOME Blur my Shell）。"
                        } else {
                            "当前桌面合成器未提供原生背景模糊（如未启用 Blur my Shell 的 GNOME），已自动回退为不透明纯色表面。"
                        };
                        settings_toggle_row(
                            "toggle-window-blur",
                            "窗口背景高斯模糊",
                            blur_desc,
                            self.window_blur,
                            true,
                            cx.listener(|this, _, _, cx| {
                                this.window_blur = !this.window_blur;
                                crate::gui::shell::refresh_compositor_window_blur_support();
                                this.save_preferences(cx);
                            }),
                        )
                    }),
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
                                        .text_color(rgb(c.text))
                                        .child("侧栏折叠状态"),
                                )
                                .child(div().text_xs().text_color(rgb(c.muted)).child(tree_summary)),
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
        let c = palette();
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
            && self
                .settings_feedback
                .as_ref()
                .is_some_and(|(kind, _)| matches!(kind, NotificationKind::Error));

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
                            rgb(c.border_subtle),
                            with_opacity(c.warning, 0.35),
                            t,
                        ))
                        .bg(lerp_color(rgb(c.surface), with_opacity(c.warning, 0.16), t))
                        .text_xs()
                        .text_color(lerp_color(rgb(c.muted), rgb(c.warning), t))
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
                    .border_color(rgb(c.border_subtle))
                    .bg(rgb(c.surface))
                    .overflow_hidden()
                    .child(
                        div()
                            .px_4()
                            .py_3()
                            .bg(rgb(c.panel))
                            .border_b_1()
                            .border_color(rgb(c.border_subtle))
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child({
                                let kinds = crate::adapter::BUILTIN_KINDS;
                                let selected_idx = kinds
                                    .iter()
                                    .position(|item| *item == self.settings_kind)
                                    .unwrap_or(0);
                                segmented_bar(
                                    "settings-kind-bar",
                                    selected_idx,
                                    c.background,
                                    kinds
                                        .iter()
                                        .copied()
                                        .map(|item| {
                                            segmented_tab(
                                                SharedString::from(format!("settings-kind-{item}")),
                                                kind_label(item),
                                                self.settings_kind == item,
                                                true,
                                                26.,
                                                cx.listener(move |this, _, _, cx| {
                                                    this.settings_kind = item.into();
                                                    if !crate::adapter::supports_jvm_args(item) {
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
                            .child(argument_kind_bar(
                                "settings-argument-kind-bar",
                                crate::adapter::supports_jvm_args(&kind),
                                self.settings_argument_kind,
                                |this, kind, cx| {
                                    this.settings_argument_kind = kind;
                                    this.settings_feedback = None;
                                    this.ensure_settings_type_editor(cx);
                                    cx.notify();
                                },
                                cx,
                            ))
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
                                            c.accent,
                                        ))
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(rgb(c.muted))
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
                                                    .bg(rgb(c.background))
                                                    .border_1()
                                                    .border_color(rgb(c.border_subtle))
                                                    .text_xs()
                                                    .text_color(rgb(c.muted))
                                                    .child(if restoring {
                                                        "保存后将移除该类型的参数覆盖，恢复为系统默认行为。"
                                                    } else if dirty || configured {
                                                        "当前配置为显式空参数列表。"
                                                    } else if legacy {
                                                        "当前类型没有应用参数。"
                                                    } else if is_jvm {
                                                        "暂无额外的 JVM 参数。"
                                                    } else if self.settings_argument_kind
                                                        == ArgumentKind::Env
                                                    {
                                                        "暂无类型默认环境变量。"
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
                                                    .bg(rgb(c.background))
                                                    .border_1()
                                                    .border_color(rgb(c.border_subtle))
                                                    .flex()
                                                    .items_center()
                                                    .justify_between()
                                                    .gap_3()
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .text_color(rgb(c.muted))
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
                                                                .text_color(rgb(c.subtle_text))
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
                                                            "移除参数",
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
        let c = palette();
        let is_jvm = self.settings_argument_kind == ArgumentKind::Jvm;
        let label = match self.settings_argument_kind {
            ArgumentKind::Jvm => "当前选中入口的额外 JVM 参数",
            ArgumentKind::Env => "当前选中入口的环境变量",
            ArgumentKind::App => "当前选中入口的应用参数",
        };
        let Some(config) = self.selected_config() else {
            return settings_card(label).child(settings_detail(
                "在主工作区选中启动入口后，这里会展示该入口最终生效的参数来源与参数列表。",
            ));
        };
        if is_jvm && !crate::adapter::supports_jvm_args(&config.kind) {
            return settings_card(label)
                .child(settings_detail("请选择一个 Maven 或 Gradle 启动入口。"));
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
                                .text_color(rgb(c.text))
                                .truncate()
                                .child(config.name.clone()),
                        ),
                )
                .child(
                    div()
                        .px_2()
                        .py_0p5()
                        .rounded_sm()
                        .bg(rgb(c.background))
                        .border_1()
                        .border_color(rgb(c.border_subtle))
                        .text_xs()
                        .text_color(rgb(c.muted))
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
                .bg(rgb(c.background))
                .border_1()
                .border_color(rgb(c.border_subtle))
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
                                .text_color(rgb(c.subtle_text))
                                .child(format!("{}", index + 1)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .font_family("monospace")
                                .text_xs()
                                .text_color(rgb(c.text))
                                .child(arg.clone()),
                        )
                })),
        )
    }

    pub(super) fn load_log_retention_stats(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        if self.log_retention_busy {
            return;
        }
        self.log_retention_busy = true;
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { client.log_retention_status() });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.log_retention_busy = false;
                match result {
                    Ok(stats) => {
                        this.connected = true;
                        this.log_retention_stats = Some(stats);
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

    pub(super) fn update_log_retention_policy(
        &mut self,
        policy: crate::LogRetentionPolicy,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = self.client.clone() else {
            return;
        };
        if self.log_retention_busy {
            return;
        }
        self.log_retention_busy = true;
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { client.set_log_retention(&policy) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.log_retention_busy = false;
                match result {
                    Ok(stats) => {
                        this.connected = true;
                        this.log_retention_stats = Some(stats);
                        this.settings_feedback =
                            Some((NotificationKind::Info, "日志保留策略已保存".into()));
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

    pub(super) fn trigger_log_cleanup(&mut self, force_all: bool, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        if self.log_retention_busy {
            return;
        }
        self.log_retention_busy = true;
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { client.cleanup_logs(force_all) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.log_retention_busy = false;
                match result {
                    Ok(report) => {
                        this.connected = true;
                        this.log_retention_stats = Some(report.stats);
                        let msg = if report.deleted_runs == 0 {
                            "没有需要清理的历史运行日志".to_owned()
                        } else {
                            format!(
                                "已清理 {} 条历史记录，释放 {}",
                                report.deleted_runs,
                                format_bytes(report.freed_bytes as f64),
                            )
                        };
                        this.settings_feedback = Some((NotificationKind::Info, msg));
                        this.refresh_quiet(cx);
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

    pub(super) fn render_settings_runtime_logs(&self, cx: &mut Context<Self>) -> gpui::Div {
        let c = palette();
        let stats = self.log_retention_stats.as_ref();
        let policy = stats.map(|s| s.policy.clone()).unwrap_or_default();
        let busy = self.log_retention_busy;
        let age_options: &[(u32, &'static str)] = &[
            (3, "3 天"),
            (7, "7 天"),
            (14, "14 天"),
            (30, "30 天"),
            (0, "不限"),
        ];
        let size_options: &[(u64, &'static str)] = &[
            (256, "256 MB"),
            (512, "512 MB"),
            (1024, "1 GB"),
            (2048, "2 GB"),
            (0, "不限"),
        ];
        let policy_auto = policy.clone();
        let policy_for_age = policy.clone();
        let policy_for_size = policy.clone();

        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(settings_page_header(
                "运行与日志",
                "配置服务构建运行期间的状态同步频率、输出切换以及历史日志保留与自动清理策略。",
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
                    .child(div().h(px(1.)).bg(rgb(c.border_subtle)))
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
            .child(
                settings_card("日志保留与自动清理")
                    .child(
                        div()
                            .p_3()
                            .rounded_md()
                            .bg(rgb(c.surface))
                            .border_1()
                            .border_color(rgb(c.border_subtle))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(rgb(c.text))
                                            .child(match stats {
                                                Some(s) => format!(
                                                    "日志总占用 {} · 已结束 {} 条（运行中 {} 条）",
                                                    format_bytes(s.total_bytes as f64),
                                                    s.finished_runs,
                                                    s.active_runs,
                                                ),
                                                None if busy => "正在统计运行日志磁盘占用…".to_owned(),
                                                None => "尚未获取日志磁盘统计".to_owned(),
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_size(ui_length(11.))
                                            .text_color(rgb(c.muted))
                                            .child(match stats {
                                                Some(s) if s.expired_runs > 0 => format!(
                                                    "按当前策略可立即清理 {} 条过期记录，预计释放 {}",
                                                    s.expired_runs,
                                                    format_bytes(s.expired_bytes as f64),
                                                ),
                                                Some(_) => {
                                                    "当前所有已结束运行日志均在保留范围内（仅清理已退出/失败记录，不影响运行中实例）。"
                                                        .to_owned()
                                                }
                                                None => {
                                                    "仅清理已退出或失败的历史运行记录，运行中实例的日志不会被删除。"
                                                        .to_owned()
                                                }
                                            }),
                                    ),
                            )
                            .child(secondary_button(
                                "refresh-log-retention",
                                Some("icons/refresh.svg"),
                                "刷新用量".into(),
                                !busy,
                                cx.listener(|this, _, _, cx| this.load_log_retention_stats(cx)),
                            )),
                    )
                    .child(settings_toggle_row(
                        "toggle-log-auto-cleanup",
                        "后台自动清理过期日志",
                        "后台启动时及每 6 小时自动按保留天数与容量上限清理已结束的历史日志。",
                        policy.auto_cleanup,
                        !busy,
                        cx.listener(move |this, _, _, cx| {
                            let mut next = policy_auto.clone();
                            next.auto_cleanup = !next.auto_cleanup;
                            this.update_log_retention_policy(next, cx);
                        }),
                    ))
                    .child(div().h(px(1.)).bg(rgb(c.border_subtle)))
                    .child(
                        div()
                            .flex()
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
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .text_color(rgb(c.text))
                                            .child("日志保留天数"),
                                    )
                                    .child(
                                        div()
                                            .text_size(ui_length(11.))
                                            .text_color(rgb(c.muted))
                                            .child("超过该天数的已结束运行记录及日志将被自动清理"),
                                    ),
                            )
                            .child(div().flex().items_center().gap_1().children(
                                age_options.iter().map(|&(days, label)| {
                                    let active = policy.max_age_days == days;
                                    let next_base = policy_for_age.clone();
                                    div()
                                        .id(("retention-age", u64::from(days)))
                                        .px_2p5()
                                        .py_1()
                                        .rounded_md()
                                        .border_1()
                                        .border_color(rgb(if active {
                                            c.accent
                                        } else {
                                            c.border
                                        }))
                                        .bg(if active {
                                            with_opacity(c.accent, 0.16)
                                        } else {
                                            rgb(c.surface).into()
                                        })
                                        .text_xs()
                                        .text_color(rgb(if active { c.accent } else { c.text }))
                                        .when(!busy, |el| {
                                            el.cursor_pointer()
                                                .hover(move |s| s.bg(rgb(c.hover)))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    let mut next = next_base.clone();
                                                    next.max_age_days = days;
                                                    this.update_log_retention_policy(next, cx);
                                                }))
                                        })
                                        .child(label)
                                }),
                            )),
                    )
                    .child(div().h(px(1.)).bg(rgb(c.border_subtle)))
                    .child(
                        div()
                            .flex()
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
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .text_color(rgb(c.text))
                                            .child("历史日志总容量上限"),
                                    )
                                    .child(
                                        div()
                                            .text_size(ui_length(11.))
                                            .text_color(rgb(c.muted))
                                            .child("超出上限时按时间从最旧的已结束运行开始淘汰"),
                                    ),
                            )
                            .child(div().flex().items_center().gap_1().children(
                                size_options.iter().map(|&(mb, label)| {
                                    let active = policy.max_total_mb == mb;
                                    let next_base = policy_for_size.clone();
                                    div()
                                        .id(("retention-size", mb))
                                        .px_2p5()
                                        .py_1()
                                        .rounded_md()
                                        .border_1()
                                        .border_color(rgb(if active {
                                            c.accent
                                        } else {
                                            c.border
                                        }))
                                        .bg(if active {
                                            with_opacity(c.accent, 0.16)
                                        } else {
                                            rgb(c.surface).into()
                                        })
                                        .text_xs()
                                        .text_color(rgb(if active { c.accent } else { c.text }))
                                        .when(!busy, |el| {
                                            el.cursor_pointer()
                                                .hover(move |s| s.bg(rgb(c.hover)))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    let mut next = next_base.clone();
                                                    next.max_total_mb = mb;
                                                    this.update_log_retention_policy(next, cx);
                                                }))
                                        })
                                        .child(label)
                                }),
                            )),
                    )
                    .child(div().h(px(1.)).bg(rgb(c.border_subtle)))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .child(secondary_button(
                                "cleanup-expired-logs",
                                Some("icons/trash.svg"),
                                "立即清理过期日志".into(),
                                !busy && stats.is_some_and(|s| s.expired_runs > 0),
                                cx.listener(|this, _, _, cx| this.trigger_log_cleanup(false, cx)),
                            ))
                            .child(danger_button(
                                "cleanup-all-finished-logs",
                                "清空全部历史日志".into(),
                                !busy && stats.is_some_and(|s| s.finished_runs > 0),
                                cx.listener(|this, _, _, cx| this.trigger_log_cleanup(true, cx)),
                            )),
                    ),
            )
    }

    pub(super) fn render_settings_ai(&self, cx: &mut Context<Self>) -> gpui::Div {
        let c = palette();
        let executable = crate::platform::executable_path();
        let copy_path = executable
            .as_ref()
            .ok()
            .and_then(|path| path.to_str())
            .map(str::to_owned);
        const _: () = assert!(crate::mcp::TOOL_COUNT == 22);
        let executable_display = match &executable {
            Ok(path) => path.display().to_string(),
            Err(error) => format!("无法定位：{error}"),
        };
        let mcp_command = copy_path.as_deref().unwrap_or("quaker");
        let mcp_config_json = serde_json::to_string_pretty(&serde_json::json!({
            "mcpServers": {
                "quaker": {
                    "command": mcp_command,
                    "args": ["stdio"]
                }
            }
        }))
        .unwrap_or_default();
        let mcp_config_copy = mcp_config_json.clone();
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
            ("正在检查…", c.warning, None)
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
                            c.muted,
                            Some((
                                false,
                                format!(
                                    "尚未安装 quaker Skill，点击「安装 Skill」即可部署。{legacy_hint}"
                                ),
                            )),
                        ),
                        SkillInstallState::Installed => (
                            "已安装",
                            c.success_bright,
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
                            c.warning,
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
                    c.danger,
                    Some((true, format!("检查 Skill 状态失败：{error}"))),
                ),
                None => ("待检查", c.muted, None),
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
                "配置 quaker Skill、原生 MCP 服务或本地 CLI，使 AI 助手能够查询项目组、监控运行状态、编排 DAG 服务并排查日志。",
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
                        "默认安装到 ~/.agents/skills/quaker/SKILL.md。完整覆盖项目组与实时状态查询、单服务与 DAG 编排组启停、蓝图导入导出、构建/运行日志读取与保留清理及参数管理。",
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
                            .bg(rgb(c.background))
                            .border_1()
                            .border_color(rgb(c.border_subtle))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .font_family("monospace")
                                    .text_xs()
                                    .text_color(rgb(c.text))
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
                            .bg(rgb(c.console_bg))
                            .border_1()
                            .border_color(rgb(c.border_subtle))
                            .font_family("monospace")
                            .text_xs()
                            .text_color(rgb(c.muted))
                            .child(SKILL),
                    ),
            )
            .child(
                settings_card("原生 MCP 服务（quaker stdio）")
                    .child(settings_detail(
                        "内置标准 Stdio MCP 服务端（亦兼容 quaker mcp --stdio），暴露 22 个结构化工具（11 个只读查询 + 11 个受控变更，覆盖源码监听热重载、JVM 字节码 HotSwap 与 DAG 服务编排，分离标注 readOnlyHint），可直接接入 Claude Code、Cursor、Gemini CLI、Zed 等 MCP 客户端。",
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(secondary_button(
                                "settings-copy-mcp-json",
                                Some("icons/copy.svg"),
                                "复制 MCP 配置 JSON".into(),
                                true,
                                cx.listener(move |this, _, _, cx| {
                                    this.copy_setting(
                                        mcp_config_copy.clone(),
                                        "已复制 MCP 配置 JSON",
                                        cx,
                                    );
                                }),
                            )),
                    )
                    .child(
                        div()
                            .id("settings-mcp-preview")
                            .p_3()
                            .rounded_md()
                            .bg(rgb(c.console_bg))
                            .border_1()
                            .border_color(rgb(c.border_subtle))
                            .font_family("monospace")
                            .text_xs()
                            .text_color(rgb(c.muted))
                            .child(mcp_config_json),
                    ),
            )
    }

    fn restart_backend(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        if self.restarting_backend {
            return;
        }
        self.restarting_backend = true;
        self.list_generation += 1;
        self.list_loading = false;
        self.settings_feedback = None;
        let task = cx
            .background_executor()
            .spawn(async move { client.restart_backend() });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.restarting_backend = false;
                match result {
                    Ok(()) => {
                        this.connected = true;
                        this.clear_error();
                        this.env_ui.snapshot = None;
                        this.runtime_dashboard.clear_samples();
                        let message = "后台已重启并重新连接";
                        this.settings_feedback = Some((NotificationKind::Info, message.into()));
                        this.set_notice(message, cx);
                        this.refresh(cx);
                    }
                    Err(error) => {
                        this.settings_feedback =
                            Some((NotificationKind::Error, error.message.clone()));
                        this.set_error(error, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn render_settings_diagnostics(&self, cx: &mut Context<Self>) -> gpui::Div {
        let c = palette();
        let status = if self.restarting_backend {
            "后台正在重启…"
        } else if self.list_loading {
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
        let daemon_log = daemon_log_copy.clone().unwrap_or_else(|| "不可用".into());
        let log_badge = daemon_log_path
            .as_ref()
            .map(|_| if log_exists { "已生成" } else { "未找到" });

        let state_path = state::state_file_path();
        let state_exists = state_path.as_ref().is_some_and(|path| path.is_file());
        let state_copy = state_path.as_ref().map(|path| path.display().to_string());
        let desktop_state = state_copy.clone().unwrap_or_else(|| "不可用".into());
        let state_badge = state_path.as_ref().map(|_| {
            if state_exists {
                "已保存"
            } else {
                "未生成"
            }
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
            report.push_str(&format!(
                "\n错误代码：{}\n错误信息：{}",
                error.code, error.message
            ));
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
                        (self.connected && !self.list_loading && !self.restarting_backend)
                            .then_some("running"),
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
                            .child(settings_stat_tile(
                                "已登记项目",
                                self.projects.len(),
                                c.text,
                            ))
                            .child(settings_stat_tile("项目组", self.groups.len(), c.text))
                            .child(settings_stat_tile("启动入口", self.configs.len(), c.text))
                            .child(settings_stat_tile(
                                "运行中实例",
                                self.running_count(),
                                if self.running_count() > 0 {
                                    c.success_bright
                                } else {
                                    c.muted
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
                                self.client.is_some()
                                    && !self.list_loading
                                    && !self.restarting_backend,
                                self.list_loading,
                                cx.listener(|this, _, _, cx| {
                                    this.settings_feedback = None;
                                    this.refresh(cx);
                                }),
                            ))
                            .child(spinning_secondary_button(
                                "settings-restart-backend",
                                "icons/refresh.svg",
                                if self.restarting_backend {
                                    "正在重启…"
                                } else {
                                    "重启后台"
                                }
                                .into(),
                                self.client.is_some() && !self.restarting_backend,
                                self.restarting_backend,
                                cx.listener(|this, _, _, cx| this.restart_backend(cx)),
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
                    .child(div().h(px(1.)).bg(rgb(c.border_subtle)))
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

pub(super) fn settings_page_header(
    title: &'static str,
    description: &'static str,
    right: Option<gpui::AnyElement>,
) -> gpui::Div {
    let c = palette();
    div()
        .pb_3()
        .border_b_1()
        .border_color(rgb(c.border_subtle))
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
                        .text_color(rgb(c.text))
                        .child(title),
                )
                .child(div().text_xs().text_color(rgb(c.muted)).child(description)),
        )
        .when_some(right, |header, element| {
            header.child(div().flex_none().child(element))
        })
}

fn render_theme_preview(p: &ThemePalette) -> gpui::Div {
    let (hero_bg, hero_border) = p.hero_colors();
    let (nav_bg, _, nav_bar, _) = p.nav_capsule_colors();
    div()
        .w(ui_length(66.))
        .h(ui_length(44.))
        .flex_none()
        .rounded(ui_length(8.))
        .overflow_hidden()
        .border_1()
        .border_color(rgb(p.border))
        .bg(rgb(p.background))
        .flex()
        .child(
            // Full-height Waldo-suite left sidebar (7px inner left corner guard inside 8px outer card)
            div()
                .w(ui_length(20.))
                .h_full()
                .p_1()
                .rounded_l(ui_length(7.))
                .bg(rgb(p.panel))
                .border_r_1()
                .border_color(rgb(p.border_subtle))
                .flex()
                .flex_col()
                .gap_1()
                .child(div().h(px(4.)).w(px(11.)).rounded_sm().bg(rgb(p.text)))
                .child(
                    div()
                        .h(px(7.))
                        .rounded(px(2.5))
                        .bg(rgb(nav_bg))
                        .flex()
                        .items_center()
                        .pl(px(1.5))
                        .child(div().w(px(1.5)).h(px(4.5)).rounded_full().bg(rgb(nav_bar))),
                )
                .child(
                    div()
                        .h(px(4.))
                        .w(px(10.))
                        .rounded_sm()
                        .bg(rgb(p.subtle_text)),
                )
                .child(div().flex_1())
                .child(
                    div()
                        .h(px(5.))
                        .rounded(px(2.))
                        .bg(rgb(p.surface))
                        .border_1()
                        .border_color(rgb(p.border_subtle)),
                ),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .flex_col()
                .child(
                    div()
                        .h(px(8.))
                        .px_1()
                        .border_b_1()
                        .border_color(rgb(p.border_subtle))
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .w(px(4.))
                                .h(px(4.))
                                .rounded_full()
                                .bg(rgb(p.success_bright)),
                        )
                        .child(div().w(px(8.)).h(px(3.)).rounded_sm().bg(rgb(p.elevated))),
                )
                .child(
                    div()
                        .flex_1()
                        .p_1()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .h(px(11.))
                                .px_1()
                                .rounded(px(3.))
                                .bg(rgb(hero_bg))
                                .border_1()
                                .border_color(rgb(hero_border))
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(div().h(px(3.5)).w(px(13.)).rounded_sm().bg(rgb(p.text)))
                                .child(div().h(px(5.)).w(px(9.)).rounded(px(2.)).bg(rgb(p.accent))),
                        )
                        .child(
                            div()
                                .flex_1()
                                .p_0p5()
                                .rounded(px(3.))
                                .bg(rgb(p.console_bg))
                                .border_1()
                                .border_color(rgb(p.border_subtle))
                                .flex()
                                .flex_col()
                                .justify_center()
                                .gap_0p5()
                                .child(
                                    div()
                                        .h(px(2.5))
                                        .w(px(15.))
                                        .rounded_sm()
                                        .bg(rgb(p.success_bright)),
                                )
                                .child(div().h(px(2.5)).w(px(22.)).rounded_sm().bg(rgb(p.muted))),
                        ),
                ),
        )
}

pub(super) fn settings_card(title: &'static str) -> gpui::Div {
    let c = palette();
    div()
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
                .text_sm()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(rgb(c.text))
                .child(title),
        )
}

fn settings_detail(message: &'static str) -> gpui::Div {
    div()
        .text_xs()
        .text_color(rgb(palette().muted))
        .child(message)
}

pub(super) fn settings_toggle_row(
    id: impl Into<gpui::ElementId>,
    title: &'static str,
    detail: &'static str,
    enabled: bool,
    interactive: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> impl IntoElement {
    let p = perch_ui::theme::palette();
    let el_id: gpui::ElementId = id.into();
    let switch_id = (el_id.clone(), "switch");
    let c = palette();
    let idle_bg = crate::gui::theme::mix_hex(c.panel, c.surface, 0.55);
    let active_bg = crate::gui::theme::mix_hex(c.surface, c.accent, 0.08);
    let idle_border = c.border_subtle;
    let active_border = crate::gui::theme::mix_hex(c.border, c.accent, 0.42);
    let card_bg = if enabled { active_bg } else { idle_bg };
    let card_border = if enabled { active_border } else { idle_border };
    let hover_bg = c.hover;
    let hover_border = c.border;
    let accent = c.accent;
    let on_click = Rc::new(on_click);
    let on_card_click = Rc::clone(&on_click);

    with_focus_visible(move |show_focus| {
        let on_card_click = Rc::clone(&on_card_click);
        let switch_el = perch_ui::components::toggle_switch(
            switch_id.clone(),
            &p,
            enabled,
            !interactive,
            |_, _, _| {},
        );
        div()
            .id(el_id.clone())
            .tab_index(0)
            .w_full()
            .min_h(ui_length(52.))
            .px(ui_length(14.))
            .py(ui_length(10.))
            .rounded(ui_length(11.))
            .border_1()
            .border_color(rgb(card_border))
            .bg(rgb(card_bg))
            .when(show_focus && interactive, |el| {
                el.focus(move |style| style.border_color(rgb(accent)))
            })
            .when(!interactive, |el| el.opacity(0.52))
            .when(interactive, |el| {
                el.cursor_pointer()
                    .hover(move |style| {
                        if enabled {
                            style.border_color(with_opacity(accent, 0.65))
                        } else {
                            style.bg(rgb(hover_bg)).border_color(rgb(hover_border))
                        }
                    })
                    .on_click(move |event, window, cx| on_card_click(event, window, cx))
            })
            .flex()
            .items_center()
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
                            .text_size(ui_length(13.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(c.text))
                            .child(title),
                    )
                    .child(
                        div()
                            .text_xs()
                            .line_height(ui_length(17.5))
                            .text_color(rgb(c.muted))
                            .child(detail),
                    ),
            )
            .child(div().flex_none().child(switch_el))
            .into_any_element()
    })
}

pub(super) fn kv_row(
    label: impl Into<SharedString>,
    value: impl Into<SharedString>,
) -> impl IntoElement {
    let c = palette();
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
                .text_color(rgb(c.muted))
                .child(label.into()),
        )
        .child(
            div()
                .min_w_0()
                .text_xs()
                .text_color(rgb(c.text))
                .text_right()
                .truncate()
                .child(value.into()),
        )
}

pub(super) fn copyable_path_row(
    copy_id: impl Into<gpui::ElementId>,
    label: &'static str,
    status_tag: Option<&'static str>,
    display_value: String,
    copy_value: Option<String>,
    on_copy: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> impl IntoElement {
    let c = palette();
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
                .child(div().text_xs().text_color(rgb(c.muted)).child(label))
                .when_some(status_tag, |row, tag| {
                    row.child(
                        div()
                            .px_1p5()
                            .py_0p5()
                            .rounded_sm()
                            .bg(rgb(c.background))
                            .border_1()
                            .border_color(rgb(c.border_subtle))
                            .text_xs()
                            .text_color(rgb(c.subtle_text))
                            .child(tag),
                    )
                }),
        )
        .child(
            div()
                .px_3()
                .py_1p5()
                .rounded_md()
                .bg(rgb(c.background))
                .border_1()
                .border_color(rgb(c.border_subtle))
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
                        .text_color(rgb(c.text))
                        .truncate()
                        .child(display_value),
                )
                .child(icon_button(
                    copy_id,
                    "icons/copy.svg",
                    "复制路径",
                    copy_value.is_some(),
                    on_copy,
                )),
        )
}

fn settings_stat_tile(label: &'static str, value: usize, value_color: u32) -> impl IntoElement {
    let c = palette();
    div()
        .flex_1()
        .min_w_0()
        .px_3()
        .py_2p5()
        .rounded_md()
        .bg(rgb(c.background))
        .border_1()
        .border_color(rgb(c.border_subtle))
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_xs()
                .text_color(rgb(c.muted))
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

pub(super) fn settings_notice_banner(
    is_error: bool,
    message: impl Into<SharedString>,
) -> impl IntoElement {
    let c = palette();
    let (accent, icon_path) = if is_error {
        (c.danger, "icons/alert.svg")
    } else {
        (c.success, "icons/check.svg")
    };
    let text_color = if is_error { c.danger } else { c.success_bright };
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
pub(super) struct DownloadProgress {
    pub(super) label: String,
    pub(super) ratio: Option<f32>,
}

fn effective_update_phase_for(
    snapshot: &UpdateSnapshot,
    in_flight: Option<UpdateInFlight>,
) -> UpdatePhase {
    match in_flight {
        Some(UpdateInFlight::Check) => match snapshot.phase {
            UpdatePhase::Idle | UpdatePhase::Failed | UpdatePhase::Available => {
                UpdatePhase::Checking
            }
            phase => phase,
        },
        Some(UpdateInFlight::Install) => match snapshot.phase {
            UpdatePhase::Available => UpdatePhase::Downloading,
            phase => phase,
        },
        None => snapshot.phase,
    }
}

#[cfg(test)]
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

pub(super) fn update_badge_state(
    snapshot: Option<&UpdateSnapshot>,
    in_flight: Option<UpdateInFlight>,
    skipped_version: Option<&str>,
) -> Option<UpdateBadgeState> {
    let snapshot = snapshot?;
    let phase = effective_update_phase_for(snapshot, in_flight);
    match phase {
        UpdatePhase::ReadyToRestart => Some(UpdateBadgeState::ReadyToRestart {
            version: snapshot
                .target_version
                .clone()
                .unwrap_or_else(|| "新版".into()),
        }),
        UpdatePhase::Downloading | UpdatePhase::Verifying | UpdatePhase::Installing => {
            let label = match phase {
                UpdatePhase::Downloading => match (snapshot.downloaded_bytes, snapshot.total_bytes)
                {
                    (Some(downloaded), Some(total)) if total > 0 => format!(
                        "更新 {:.0}%",
                        (downloaded as f64 / total as f64 * 100.0).clamp(0.0, 100.0)
                    ),
                    _ => "正在下载…".into(),
                },
                UpdatePhase::Verifying => "正在校验…".into(),
                UpdatePhase::Installing => "正在安装…".into(),
                _ => unreachable!(),
            };
            Some(UpdateBadgeState::InProgress { label })
        }
        UpdatePhase::Available | UpdatePhase::Idle => {
            let version = snapshot.target_version.as_deref()?;
            if skipped_version == Some(version) {
                return None;
            }
            Some(UpdateBadgeState::Available {
                version: version.to_owned(),
            })
        }
        UpdatePhase::Checking | UpdatePhase::Failed => None,
    }
}

pub(super) fn update_prompt_content(
    snapshot: Option<&UpdateSnapshot>,
    skipped_version: Option<&str>,
) -> Option<UpdatePromptContent> {
    let snapshot = snapshot?;
    match snapshot.phase {
        UpdatePhase::ReadyToRestart => Some(UpdatePromptContent {
            version: snapshot.target_version.clone()?,
            current_version: snapshot.current_version.clone(),
            ready_to_restart: true,
            can_install_in_app: false,
        }),
        UpdatePhase::Available | UpdatePhase::Idle => {
            let version = snapshot.target_version.clone()?;
            if skipped_version == Some(version.as_str()) {
                return None;
            }
            Some(UpdatePromptContent {
                version,
                current_version: snapshot.current_version.clone(),
                ready_to_restart: false,
                can_install_in_app: snapshot.phase == UpdatePhase::Available && snapshot.supported,
            })
        }
        _ => None,
    }
}

pub(super) fn describe_download_progress(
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

pub(super) fn render_update_progress(
    stage: impl Into<SharedString>,
    progress: DownloadProgress,
    installing: bool,
) -> impl IntoElement {
    let c = palette();
    let accent = if installing {
        c.success_bright
    } else {
        c.accent
    };
    let bar = match progress.ratio {
        Some(ratio) => div()
            .h(ui_length(6.))
            .w_full()
            .rounded_full()
            .overflow_hidden()
            .bg(rgb(c.background))
            .border_1()
            .border_color(rgb(c.border_subtle))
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
            .text_color(rgb(c.subtle_text))
            .child("未提供总字节数，无法预估剩余百分比。")
            .into_any_element(),
    };

    div()
        .flex()
        .flex_col()
        .gap_2()
        .p_3()
        .rounded_md()
        .bg(rgb(c.background))
        .border_1()
        .border_color(rgb(c.border_subtle))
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
                                .text_color(rgb(c.text))
                                .truncate()
                                .child(stage.into()),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(rgb(c.muted))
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
        assert_eq!(
            effective_update_phase(&snap, true),
            UpdatePhase::Downloading
        );

        snap.phase = UpdatePhase::Verifying;
        assert_eq!(effective_update_phase(&snap, true), UpdatePhase::Verifying);

        snap.phase = UpdatePhase::Failed;
        assert_eq!(effective_update_phase(&snap, true), UpdatePhase::Checking);
    }

    #[test]
    fn effective_update_phase_for_distinguishes_check_and_install_dispatch() {
        let mut snap = UpdateSnapshot {
            current_version: "0.1.3".into(),
            target_version: Some("0.1.4".into()),
            supported: true,
            phase: UpdatePhase::Available,
            downloaded_bytes: None,
            total_bytes: None,
            message: None,
            retryable: false,
        };
        assert_eq!(
            effective_update_phase_for(&snap, Some(UpdateInFlight::Check)),
            UpdatePhase::Checking
        );
        assert_eq!(
            effective_update_phase_for(&snap, Some(UpdateInFlight::Install)),
            UpdatePhase::Downloading
        );
        snap.phase = UpdatePhase::ReadyToRestart;
        assert_eq!(
            effective_update_phase_for(&snap, None),
            UpdatePhase::ReadyToRestart
        );
    }

    #[test]
    fn badge_and_prompt_respect_skipped_versions_except_ready_to_restart() {
        let mut snap = UpdateSnapshot {
            current_version: "0.1.3".into(),
            target_version: Some("0.1.4".into()),
            supported: true,
            phase: UpdatePhase::Available,
            downloaded_bytes: None,
            total_bytes: None,
            message: None,
            retryable: false,
        };

        assert_eq!(
            update_badge_state(Some(&snap), None, None),
            Some(UpdateBadgeState::Available {
                version: "0.1.4".into()
            })
        );
        assert_eq!(
            update_prompt_content(Some(&snap), None),
            Some(UpdatePromptContent {
                version: "0.1.4".into(),
                current_version: "0.1.3".into(),
                ready_to_restart: false,
                can_install_in_app: true,
            })
        );

        assert_eq!(update_badge_state(Some(&snap), None, Some("0.1.4")), None);
        assert_eq!(update_prompt_content(Some(&snap), Some("0.1.4")), None);

        // Newer version bypasses skip of older version.
        assert_eq!(
            update_badge_state(Some(&snap), None, Some("0.1.3-old")),
            Some(UpdateBadgeState::Available {
                version: "0.1.4".into()
            })
        );

        // Unsupported / manual upgrade also surfaces prompt and badge.
        snap.supported = false;
        snap.phase = UpdatePhase::Idle;
        assert_eq!(
            update_prompt_content(Some(&snap), None),
            Some(UpdatePromptContent {
                version: "0.1.4".into(),
                current_version: "0.1.3".into(),
                ready_to_restart: false,
                can_install_in_app: false,
            })
        );

        // ReadyToRestart is always surfaced.
        snap.supported = true;
        snap.phase = UpdatePhase::ReadyToRestart;
        assert_eq!(
            update_badge_state(Some(&snap), None, Some("0.1.4")),
            Some(UpdateBadgeState::ReadyToRestart {
                version: "0.1.4".into()
            })
        );
        assert_eq!(
            update_prompt_content(Some(&snap), Some("0.1.4")),
            Some(UpdatePromptContent {
                version: "0.1.4".into(),
                current_version: "0.1.3".into(),
                ready_to_restart: true,
                can_install_in_app: false,
            })
        );
    }

    #[test]
    fn theme_filter_matches_dark_and_light_modes() {
        assert!(ThemeFilter::All.matches(ThemeMode::Dark));
        assert!(ThemeFilter::All.matches(ThemeMode::Light));
        assert!(ThemeFilter::Dark.matches(ThemeMode::Dark));
        assert!(!ThemeFilter::Dark.matches(ThemeMode::Light));
        assert!(!ThemeFilter::Light.matches(ThemeMode::Dark));
        assert!(ThemeFilter::Light.matches(ThemeMode::Light));
    }
}
