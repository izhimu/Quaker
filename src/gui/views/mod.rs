mod environments;
mod log_console;
mod maven_build;
mod run_history;
mod runtime_dashboard;
mod settings;
mod stacks;
mod stacks_blueprint;
mod window_tray;

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};

use environments::{EnvUiState, ToolchainAlert, parse_toolchain_missing_env_id};

pub use log_console::{Copy as LogCopy, SelectAll as LogSelectAll};
use log_console::{LogConsole, LogFollowChanged, LogLevelFilter};
use run_history::{RunDeletion, RunDeletionSnapshot};
use runtime_dashboard::RuntimeDashboard;
use settings::{
    AppearanceInputs, SettingsTab, TerminalFontPicker, ThemeFilter, UpdateBadgeState, UpdateUiState,
};
use stacks::StacksUiState;
use std::sync::mpsc::Sender;
use window_tray::ClosePrompt;
pub use window_tray::WindowResume;

use crate::ArgumentKind;
use gpui::{
    App, ClickEvent, ClipboardItem, Context, Corners, CursorStyle, Decorations, Entity,
    FocusHandle, Focusable, Hsla, ImageSource, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, PathPromptOptions, Pixels, Point, Resource, SharedString, Subscription, Window,
    WindowControlArea, actions, anchored, div, hsla, img, point, prelude::*, px, rgb, rgba,
};

use crate::gui::{
    APP_ICON_PATH,
    components::{
        danger_button, empty_state, empty_state_loading, icon_button, key_hint, kind_badge,
        menu_item, primary_button, run_button, save_button, secondary_button, segmented_bar,
        segmented_bar_full, segmented_pill_item, segmented_tab, spinning_icon_button,
        spinning_secondary_button, stop_button, svg_icon, text_tooltip, toggle_switch,
        vertical_nav_bar, waldo_hero_card_with_glow,
    },
    ipc::{Config, Group, IpcClient, IpcError, LogStream, Project, Run, ScanWarning},
    state::{self, AppearancePreferences, SidebarTab, UiState},
    theme::{
        BASE_REM_SIZE, ThemeId, ThemeMode, is_active_status, kind_avatar_colors, kind_label,
        palette, project_initials, set_theme, status_indicator_color, status_label,
        theme_definition, ui_length, with_opacity,
    },
};
use perch_ui::{
    IconName, InputChanged, TextInput,
    color::lerp_color,
    components::{
        WindowChromeLabels, WindowChromeTone, apply_corners, apply_stateful_corners,
        inner_window_corner_radii, topbar_icon_button, topbar_search_trigger,
        topbar_window_controls_divider, window_controls, window_corner_radii,
        window_resize_handles,
    },
    motion::{
        DURATION_FAST, DURATION_GLIDE, DURATION_MICRO, DURATION_STANDARD, PageTransition,
        PaletteCrossfade, ambient_pulse_window, animated_bool, animated_collapse, animated_colors,
        animated_enter, animated_presence, attention_icon, ease_out_cubic,
        is_keyboard_focus_visible, is_reduced, lerp_px, pulse_dot, rotating_chevron,
        set_keyboard_focus_visible, set_reduced, spinning_icon, with_focus_visible,
    },
};

fn compact_project_path(path: &str) -> String {
    let path = std::path::Path::new(path);
    let shortened = crate::platform::home_dir()
        .ok()
        .and_then(|home| path.strip_prefix(home).ok())
        .map(|relative| std::path::Path::new("~").join(relative))
        .unwrap_or_else(|| path.to_owned());
    let shortened = shortened.display().to_string();
    if shortened.chars().count() <= 24 {
        return shortened;
    }
    let parts: Vec<&str> = shortened
        .split(std::path::is_separator)
        .filter(|part| !part.is_empty())
        .collect();
    if parts.len() >= 2 {
        format!("…/{}/{}", parts[parts.len() - 2], parts[parts.len() - 1])
    } else {
        shortened
    }
}

const MAX_NOTIFICATIONS: usize = 100;
const SLIM_SIDEBAR_WIDTH: f32 = 58.;
use crate::gui::shell::{SIDEBAR_MAX_WIDTH, SIDEBAR_MIN_WIDTH};
const SIDEBAR_DEFAULT_WIDTH: f32 = 258.;

actions!(
    quaker,
    [
        Tab,
        TabPrev,
        OpenSettings,
        ToggleSidebar,
        FocusSearch,
        FindLogs
    ]
);

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum SidebarStatusFilter {
    #[default]
    All,
    Running,
    Failed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
enum NotificationKind {
    Info,
    Warn,
    Error,
}

impl NotificationKind {
    fn label(self) -> &'static str {
        match self {
            Self::Info => "提示",
            Self::Warn => "警告",
            Self::Error => "错误",
        }
    }

    fn toast_duration(self) -> Option<Duration> {
        match self {
            Self::Info => Some(Duration::from_secs(3)),
            Self::Warn => Some(Duration::from_secs(8)),
            Self::Error => None,
        }
    }

    fn color(self) -> u32 {
        let c = palette();
        match self {
            Self::Info => c.accent,
            Self::Warn => c.warning,
            Self::Error => c.danger,
        }
    }

    fn icon_path(self) -> &'static str {
        match self {
            Self::Info => "icons/check.svg",
            Self::Warn | Self::Error => "icons/alert.svg",
        }
    }
}

#[derive(Clone)]
struct Notification {
    id: u64,
    kind: NotificationKind,
    message: String,
}

#[derive(Clone)]
struct ToastEntry {
    notification: Notification,
    open: bool,
    active: Rc<std::cell::Cell<bool>>,
}

fn highest_unread_notification_kind(
    notifications: &[Notification],
    unread_count: usize,
) -> Option<NotificationKind> {
    let unread = unread_count.min(notifications.len());
    if unread == 0 {
        return None;
    }
    let start = notifications.len() - unread;
    notifications[start..]
        .iter()
        .map(|notification| notification.kind)
        .max()
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum EditorScope {
    Target,
    Project,
    Type,
}

struct ArgumentDraft {
    inputs: Vec<Entity<TextInput>>,
    inherit: bool,
    dirty: bool,
}

#[derive(Clone, Eq, PartialEq)]
enum TreeItem {
    Group(String),
    Project(String),
    Config(String),
}

struct ProjectDeletion {
    project_id: String,
    focus: FocusHandle,
    previous_focus: Option<FocusHandle>,
    pending: bool,
    error: Option<String>,
}

#[derive(Clone)]
struct ProjectDeletionSnapshot {
    project_name: String,
    project_kind: String,
    project_path: String,
    target_count: usize,
    has_active_run: bool,
    error: Option<String>,
}

pub struct QuakerApp {
    hidden_window: Sender<WindowResume>,
    tray_controller: crate::gui::tray::TrayController,
    instance_requests: crate::platform::instance::Requests,
    activate_task: Option<gpui::Task<()>>,
    window_width: u32,
    window_height: u32,
    client: Option<IpcClient>,
    configs: Vec<Config>,
    reload_states: std::collections::BTreeMap<String, crate::reload::ReloadStateView>,
    open_config_after_refresh: Option<String>,
    expand_project_after_refresh: Option<String>,
    projects: Vec<Project>,
    groups: Vec<Group>,
    sidebar_tab: SidebarTab,
    sidebar_status_filter: SidebarStatusFilter,
    stacks_ui: StacksUiState,
    collapsed_groups: HashSet<String>,
    collapsed_projects: HashSet<String>,
    selected_project_id: Option<String>,
    selected_config_id: Option<String>,
    runs: Vec<Run>,
    selected_run_id: Option<String>,
    run_history_open: bool,
    run_history_selected: HashSet<String>,
    run_deletion: Option<RunDeletion>,
    log_stream: LogStream,
    log_level_filter: LogLevelFilter,
    log_level_menu_index: Option<usize>,
    log_search_open: bool,
    log_search_case_sensitive: bool,
    log_search_input: Entity<TextInput>,
    _log_search_subscription: Subscription,
    logs: Option<Entity<LogConsole>>,
    logs_subscription: Option<Subscription>,
    connected: bool,
    error: Option<IpcError>,
    notifications: Vec<Notification>,
    visible_toasts: Vec<ToastEntry>,
    notifications_open: bool,
    unread_notifications: usize,
    next_notification_id: u64,
    pending: HashSet<String>,
    list_loading: bool,
    list_generation: u64,
    runs_loading: bool,
    logs_loading: bool,
    logs_quiet_loading: bool,
    runs_generation: u64,
    logs_generation: u64,
    last_log_file_len: Option<(String, LogStream, u64)>,
    polling_active: bool,
    polling_task: Option<gpui::Task<()>>,
    toast_tasks: Vec<gpui::Task<()>>,
    toast_prune_task: Option<gpui::Task<()>>,
    runtime_dashboard: RuntimeDashboard,
    dashboard_focus: FocusHandle,
    dashboard_trigger_focus: FocusHandle,
    editor_scope: EditorScope,
    editor_kind: String,
    editor_argument_kind: ArgumentKind,
    scope_settings: HashMap<String, Option<Vec<String>>>,
    legacy_type_settings: HashSet<String>,
    drafts: HashMap<String, ArgumentDraft>,
    params_modal_open: bool,
    params_modal_active: Rc<std::cell::Cell<bool>>,
    params_focus: FocusHandle,
    detail_info_open: bool,
    detail_info_modal_active: Rc<std::cell::Cell<bool>>,
    detail_info_focus: FocusHandle,
    restarting_backend: bool,
    settings_open: bool,
    settings_modal_active: Rc<std::cell::Cell<bool>>,
    settings_tab: SettingsTab,
    settings_kind: String,
    settings_argument_kind: ArgumentKind,
    settings_feedback: Option<(NotificationKind, String)>,
    log_retention_stats: Option<crate::LogStorageStats>,
    log_retention_busy: bool,
    last_settings_feedback: std::cell::RefCell<Option<(NotificationKind, String)>>,
    settings_focus: FocusHandle,
    cli_check: Option<Result<crate::cli::Check, String>>,
    last_cli_check_banner: std::cell::RefCell<Option<(bool, String)>>,
    skill_status: Option<Result<crate::cli::SkillStatusReport, String>>,
    update_ui: UpdateUiState,
    env_ui: EnvUiState,
    maven_build: maven_build::BuildSettingsUi,
    toolchain_alert: Option<ToolchainAlert>,
    last_header_env_badge: std::cell::RefCell<Option<String>>,
    auto_poll_logs: bool,
    follow_log_output: bool,
    auto_switch_stdout: bool,
    smooth_scroll: bool,
    reduce_motion: bool,
    prefer_tray: bool,
    skip_close_prompt: bool,
    auto_check_updates: bool,
    skipped_update_version: Option<String>,
    last_header_update_badge: std::cell::RefCell<Option<UpdateBadgeState>>,
    appearance: AppearancePreferences,
    appearance_inputs: AppearanceInputs,
    terminal_font_picker: TerminalFontPicker,
    default_terminal_font: SharedString,
    theme_filter: ThemeFilter,
    close_prompt: Option<ClosePrompt>,
    last_close_prompt_unavailable: std::cell::Cell<bool>,
    last_run_deletion: std::cell::RefCell<Option<RunDeletionSnapshot>>,
    last_running_count: std::cell::Cell<usize>,
    subscriptions: Vec<Subscription>,
    add_menu_anchor: Option<Point<Pixels>>,
    last_add_menu_anchor: Option<Point<Pixels>>,
    project_menu: Option<(String, Option<String>, Point<Pixels>)>,
    last_project_menu: Option<(String, Option<String>, Point<Pixels>)>,
    scan_warnings: Vec<ScanWarning>,
    scan_in_progress: bool,
    warnings_open: bool,
    member_mode: bool,
    member_selected: HashSet<String>,
    member_target_group_id: Option<String>,
    filter_input: Entity<TextInput>,
    new_group_input: Entity<TextInput>,
    remove_confirmation: Option<(String, String)>,
    last_remove_confirmation: Option<(String, String)>,
    project_deletion: Option<ProjectDeletion>,
    last_project_deletion: std::cell::RefCell<Option<ProjectDeletionSnapshot>>,
    tree_focus: FocusHandle,
    tree_cursor: usize,
    tree_keyboard_active: bool,
    sidebar_width: f32,
    sidebar_collapsed: bool,
    sidebar_drag: Option<(f32, f32)>,
    auto_follow_run: Option<(String, Option<String>)>,
    locate_run_after_load: Option<(String, String, LogStream)>,
    pulse_origin: Instant,
    theme_fade: PaletteCrossfade,
    tab_motion: PageTransition,
    pub(super) last_glow_time: std::cell::Cell<Option<f32>>,
    pub(super) window_inner_corners: Corners<Pixels>,
    window_blur: bool,
    native_chrome_sync: Option<crate::gui::shell::NativeChromeSyncState>,
}

impl QuakerApp {
    pub fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        hidden_window: Sender<WindowResume>,
        resume: Option<WindowResume>,
        instance_requests: crate::platform::instance::Requests,
        tray_controller: crate::gui::tray::TrayController,
    ) -> Self {
        let (client, initial_error) = match IpcClient::from_runtime_dir() {
            Ok(client) => (Some(client), None),
            Err(error) => (None, Some(error)),
        };
        let mut ui_state = state::load();
        set_theme(cx, ui_state.appearance.theme);
        set_reduced(cx, ui_state.reduce_motion);
        let tree_focus = cx.focus_handle();
        window.focus(&tree_focus, cx);
        let filter_input = cx.new(|cx| TextInput::borderless(cx, "", "搜索项目或入口…"));
        let log_search_input = cx.new(|cx| TextInput::borderless(cx, "", "搜索日志关键词…"));
        let new_group_input = cx.new(|cx| TextInput::new(cx, "", "输入新项目组名称"));
        let filter_sub = cx.subscribe(&filter_input, |_, _, _: &InputChanged, cx| {
            cx.notify();
        });
        let log_search_sub = cx.subscribe(&log_search_input, |this, _, _: &InputChanged, cx| {
            this.sync_log_search(true, cx);
        });
        let bounds_sub = cx.observe_window_bounds(window, |this, window, _cx| {
            this.sync_window_dimensions(window);
        });
        let appearance_inputs = AppearanceInputs::new(&ui_state.appearance, window, cx);
        let fonts = cx.text_system().all_font_names();
        let default_terminal_font = settings::default_terminal_font(&fonts);
        ui_state.appearance.terminal_font_family = ui_state
            .appearance
            .terminal_font_family
            .as_deref()
            .and_then(|name| settings::matching_font(cx.text_system(), name));
        let terminal_font_picker = TerminalFontPicker::new(window, cx);
        let env_ui = EnvUiState::new(cx);
        let stacks_ui = StacksUiState {
            collapsed_stacks: ui_state.collapsed_stacks.into_iter().collect(),
            ..Default::default()
        };
        let initial_palette = crate::gui::theme::perch_palette(ui_state.appearance.theme);
        let mut app = Self {
            hidden_window,
            tray_controller,
            instance_requests: instance_requests.clone(),
            activate_task: None,
            window_width: ui_state.window_width,
            window_height: ui_state.window_height,
            client,
            configs: Vec::new(),
            reload_states: std::collections::BTreeMap::new(),
            open_config_after_refresh: None,
            expand_project_after_refresh: None,
            projects: Vec::new(),
            groups: Vec::new(),
            sidebar_tab: ui_state.sidebar_tab,
            sidebar_status_filter: SidebarStatusFilter::All,
            stacks_ui,
            collapsed_groups: ui_state.collapsed_groups.into_iter().collect(),
            collapsed_projects: ui_state.collapsed_projects.into_iter().collect(),
            selected_project_id: None,
            selected_config_id: None,
            runs: Vec::new(),
            selected_run_id: None,
            run_history_open: false,
            run_history_selected: HashSet::new(),
            run_deletion: None,
            log_stream: LogStream::Build,
            log_level_filter: LogLevelFilter::All,
            log_level_menu_index: None,
            log_search_open: false,
            log_search_case_sensitive: false,
            log_search_input,
            _log_search_subscription: log_search_sub,
            logs: None,
            logs_subscription: None,
            connected: false,
            error: None,
            notifications: Vec::new(),
            visible_toasts: Vec::new(),
            notifications_open: false,
            unread_notifications: 0,
            next_notification_id: 0,
            pending: HashSet::new(),
            list_loading: false,
            list_generation: 0,
            runs_loading: false,
            logs_loading: false,
            logs_quiet_loading: false,
            runs_generation: 0,
            logs_generation: 0,
            last_log_file_len: None,
            polling_active: false,
            polling_task: None,
            toast_tasks: Vec::new(),
            toast_prune_task: None,
            runtime_dashboard: RuntimeDashboard::default(),
            dashboard_focus: cx.focus_handle(),
            dashboard_trigger_focus: cx.focus_handle(),
            editor_scope: EditorScope::Target,
            editor_kind: "cargo".into(),
            editor_argument_kind: ArgumentKind::App,
            scope_settings: HashMap::new(),
            legacy_type_settings: HashSet::new(),
            drafts: HashMap::new(),
            params_modal_open: false,
            params_modal_active: Rc::new(std::cell::Cell::new(false)),
            params_focus: cx.focus_handle(),
            detail_info_open: false,
            detail_info_modal_active: Rc::new(std::cell::Cell::new(false)),
            detail_info_focus: cx.focus_handle(),
            restarting_backend: false,
            settings_open: false,
            settings_modal_active: Rc::new(std::cell::Cell::new(false)),
            settings_tab: SettingsTab::TypeDefaults,
            settings_kind: "maven".into(),
            settings_argument_kind: ArgumentKind::App,
            settings_feedback: None,
            log_retention_stats: None,
            log_retention_busy: false,
            last_settings_feedback: std::cell::RefCell::new(None),
            settings_focus: cx.focus_handle(),
            cli_check: None,
            last_cli_check_banner: std::cell::RefCell::new(None),
            skill_status: None,
            update_ui: UpdateUiState::default(),
            env_ui,
            maven_build: Default::default(),
            toolchain_alert: None,
            last_header_env_badge: std::cell::RefCell::new(None),
            auto_poll_logs: ui_state.auto_poll_logs,
            follow_log_output: ui_state.follow_log_output,
            auto_switch_stdout: ui_state.auto_switch_stdout,
            smooth_scroll: ui_state.smooth_scroll,
            reduce_motion: ui_state.reduce_motion,
            prefer_tray: ui_state.prefer_tray,
            skip_close_prompt: ui_state.skip_close_prompt,
            auto_check_updates: ui_state.auto_check_updates,
            skipped_update_version: ui_state.skipped_update_version,
            last_header_update_badge: std::cell::RefCell::new(None),
            appearance: ui_state.appearance,
            appearance_inputs,
            terminal_font_picker,
            default_terminal_font,
            theme_filter: ThemeFilter::All,
            close_prompt: None,
            last_close_prompt_unavailable: std::cell::Cell::new(false),
            last_run_deletion: std::cell::RefCell::new(None),
            last_running_count: std::cell::Cell::new(0),
            subscriptions: vec![filter_sub, bounds_sub],
            add_menu_anchor: None,
            last_add_menu_anchor: None,
            project_menu: None,
            last_project_menu: None,
            scan_warnings: Vec::new(),
            scan_in_progress: false,
            warnings_open: false,
            member_mode: false,
            member_selected: HashSet::new(),
            member_target_group_id: None,
            filter_input,
            new_group_input,
            remove_confirmation: None,
            last_remove_confirmation: None,
            project_deletion: None,
            last_project_deletion: std::cell::RefCell::new(None),
            tree_focus,
            tree_cursor: 0,
            tree_keyboard_active: false,
            sidebar_width: (ui_state.sidebar_width as f32)
                .clamp(SIDEBAR_MIN_WIDTH, SIDEBAR_MAX_WIDTH),
            sidebar_collapsed: ui_state.sidebar_collapsed,
            sidebar_drag: None,
            auto_follow_run: None,
            locate_run_after_load: None,
            pulse_origin: Instant::now(),
            theme_fade: PaletteCrossfade::new(initial_palette),
            tab_motion: PageTransition::new(
                usize::from(ui_state.sidebar_tab == SidebarTab::Stacks),
                DURATION_STANDARD,
                7.0,
            ),
            last_glow_time: std::cell::Cell::new(None),
            window_inner_corners: inner_window_corner_radii(window, 14.0),
            window_blur: ui_state.window_blur,
            native_chrome_sync: None,
        };
        if let Some(error) = initial_error {
            app.set_error(error, cx);
        }
        app.sync_window_dimensions(window);
        if let Some(resume) = resume {
            app.restore_window(resume, cx);
        }
        app.spawn_instance_activation_listener(window, cx);
        Self::register_close_handler(window, cx);
        app.init_updater(cx);
        app.refresh(cx);
        app
    }

    pub(super) fn sync_window_dimensions(&mut self, window: &Window) {
        let vp = window.viewport_size();
        let raw_w = f32::from(vp.width).round() as u32;
        let raw_h = f32::from(vp.height).round() as u32;
        if raw_w >= state::MIN_WINDOW_WIDTH && raw_h >= state::MIN_WINDOW_HEIGHT {
            self.window_width = raw_w.clamp(state::MIN_WINDOW_WIDTH, state::MAX_WINDOW_WIDTH);
            self.window_height = raw_h.clamp(state::MIN_WINDOW_HEIGHT, state::MAX_WINDOW_HEIGHT);
        }
    }

    fn spawn_instance_activation_listener(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let requests = self.instance_requests.clone();
        self.activate_task = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                let req = requests.clone();
                let signal = cx
                    .background_executor()
                    .spawn(async move { req.wait_while_window_open() })
                    .await;
                match signal {
                    Some(crate::platform::instance::Signal::OpenWindow) => {
                        if cx
                            .update(|window, _| {
                                #[cfg(target_os = "windows")]
                                crate::gui::shell::ensure_windows_window_visible(window);
                                window.activate_window();
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                    Some(crate::platform::instance::Signal::Action(action)) => {
                        let stop = cx
                            .update(|window, cx| {
                                this.update(cx, |this, cx| {
                                    this.handle_tray_action(action, window, cx)
                                })
                                .unwrap_or(true)
                            })
                            .unwrap_or(true);
                        if stop {
                            break;
                        }
                    }
                    Some(crate::platform::instance::Signal::Quit) => {
                        let _ = cx.update(|window, cx| {
                            let _ = this.update(cx, |this, cx| this.quit_desktop(window, cx));
                        });
                        break;
                    }
                    None => break,
                }
            }
        }));
    }

    pub(crate) fn sync_tray_menu_snapshot(&self) {
        let project_names: std::collections::HashMap<&str, &str> = self
            .projects
            .iter()
            .map(|p| (p.id.as_str(), p.name.as_str()))
            .collect();
        let services: Vec<crate::gui::tray::TrayServiceEntry> = self
            .configs
            .iter()
            .map(|cfg| {
                let active = cfg
                    .current_run
                    .as_ref()
                    .is_some_and(|r| is_active_status(&r.status));
                crate::gui::tray::TrayServiceEntry {
                    config_id: cfg.id.clone(),
                    project_name: project_names
                        .get(cfg.project_id.as_str())
                        .copied()
                        .unwrap_or("")
                        .to_string(),
                    target_name: cfg.name.clone(),
                    kind: cfg.kind.clone(),
                    active,
                    status: cfg.current_run.as_ref().map(|r| r.status.clone()),
                }
            })
            .collect();
        let active_cfg_ids: std::collections::HashSet<&str> = services
            .iter()
            .filter(|s| s.active)
            .map(|s| s.config_id.as_str())
            .collect();
        let stacks = self
            .stacks_ui
            .stacks
            .iter()
            .map(|st| {
                let enabled: Vec<_> = st.items.iter().filter(|i| i.enabled).collect();
                let active_items = enabled
                    .iter()
                    .filter(|i| active_cfg_ids.contains(i.config_id.as_str()))
                    .count();
                crate::gui::tray::TrayStackEntry {
                    stack_id: st.id.clone(),
                    name: st.name.clone(),
                    active_items,
                    total_items: enabled.len(),
                }
            })
            .collect();
        let update_available_version = match self.header_update_badge() {
            Some(
                UpdateBadgeState::Available { version }
                | UpdateBadgeState::ReadyToRestart { version },
            ) => Some(version),
            _ => None,
        };
        self.tray_controller
            .update_snapshot(crate::gui::tray::TrayMenuSnapshot {
                connected: self.connected,
                project_count: self.projects.len(),
                services,
                stacks,
                update_available_version,
            });
    }

    pub(crate) fn handle_tray_action(
        &mut self,
        action: crate::platform::instance::TrayAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        use crate::platform::instance::TrayAction;
        match action {
            TrayAction::OpenDashboard => {
                #[cfg(target_os = "windows")]
                crate::gui::shell::ensure_windows_window_visible(window);
                window.activate_window();
                self.open_runtime_dashboard(window, cx);
                false
            }
            TrayAction::OpenProjectsTab => {
                #[cfg(target_os = "windows")]
                crate::gui::shell::ensure_windows_window_visible(window);
                window.activate_window();
                self.close_overlays();
                self.sidebar_tab = SidebarTab::Projects;
                self.save_tree_state();
                cx.notify();
                false
            }
            TrayAction::OpenStacksTab => {
                #[cfg(target_os = "windows")]
                crate::gui::shell::ensure_windows_window_visible(window);
                window.activate_window();
                self.close_overlays();
                self.sidebar_tab = SidebarTab::Stacks;
                self.save_tree_state();
                cx.notify();
                false
            }
            TrayAction::OpenSettings => {
                #[cfg(target_os = "windows")]
                crate::gui::shell::ensure_windows_window_visible(window);
                window.activate_window();
                self.open_settings(window, cx);
                false
            }
            TrayAction::CheckUpdates => {
                #[cfg(target_os = "windows")]
                crate::gui::shell::ensure_windows_window_visible(window);
                window.activate_window();
                self.open_updates_settings(window, cx);
                self.check_for_update(cx);
                false
            }
            TrayAction::RefreshWorkspace => {
                self.refresh(cx);
                false
            }
            TrayAction::StartConfig(config_id) => {
                self.start_config(config_id, cx);
                false
            }
            TrayAction::StopConfig(config_id) => {
                self.stop_config_by_id(config_id, cx);
                false
            }
            TrayAction::RestartConfig(config_id) => {
                self.select_config(config_id, cx);
                self.restart_selected(cx);
                false
            }
            TrayAction::StopAllRunning => {
                let active_ids: Vec<String> = self
                    .configs
                    .iter()
                    .filter(|c| {
                        c.current_run
                            .as_ref()
                            .is_some_and(|r| is_active_status(&r.status))
                    })
                    .map(|c| c.id.clone())
                    .collect();
                for cid in active_ids {
                    self.stop_config_by_id(cid, cx);
                }
                false
            }
            TrayAction::StartStack(stack_id) => {
                self.run_stack_action(stack_id, "start", cx);
                false
            }
            TrayAction::StopStack(stack_id) => {
                self.run_stack_action(stack_id, "stop", cx);
                false
            }
            TrayAction::RestartStack(stack_id) => {
                self.run_stack_action(stack_id, "restart", cx);
                false
            }
            TrayAction::StopAllAndQuit => {
                self.set_notice("正在后台停止全部运行中服务并退出…", cx);
                let stop_task = cx
                    .background_executor()
                    .spawn(async move { crate::gui::tray::stop_all_active_services_sync() });
                cx.spawn_in(window, async move |view, cx| {
                    stop_task.await;
                    let _ = cx.update(|window, cx| {
                        let _ = view.update(cx, |this, cx| {
                            this.quit_desktop(window, cx);
                        });
                    });
                })
                .detach();
                false
            }
        }
    }

    fn stop_config_by_id(&mut self, config_id: String, cx: &mut Context<Self>) {
        if !self.connected || self.is_pending("stop", &config_id) {
            return;
        }
        let Some(config) = self.configs.iter().find(|c| c.id == config_id).cloned() else {
            return;
        };
        let Some(run) = config.current_run.clone() else {
            return;
        };
        let Some(client) = self.client.clone() else {
            return;
        };
        let operation_key = Self::operation_key("stop", &config.id);
        self.pending.insert(operation_key.clone());
        self.set_notice(format!("正在停止 {}（{}）", config.name, run.id), cx);
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { client.stop(config.id.clone(), run.id.clone()) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.pending.remove(&operation_key);
                match result {
                    Ok(run) => {
                        if let Some(cfg) = this.configs.iter_mut().find(|c| c.id == run.config_id) {
                            cfg.current_run = None;
                        }
                        this.sync_tray_menu_snapshot();
                        this.set_notice(format!("停止完成：{} · {}", run.id, run.status), cx);
                        this.refresh_quiet(cx);
                        this.load_runs(cx);
                        this.runtime_dashboard
                            .evict_instance(&run.config_id, &run.id);
                        this.refresh_runtime_dashboard_now(cx);
                    }
                    Err(error) => {
                        this.set_error(error, cx);
                        this.refresh_quiet(cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Cancels all owned window/timer tasks before closing or minimizing to tray so no
    /// post-close timer wakeup leaks GPUI's dispatcher thread pool.
    pub(super) fn cancel_window_tasks(&mut self, window: &Window, cx: &App) {
        self.instance_requests.notify_window_closing();
        self.activate_task = None;
        self.polling_active = false;
        self.polling_task = None;
        self.toast_tasks.clear();
        self.toast_prune_task = None;
        self.stacks_ui.orch_poll_tasks.clear();
        self.runtime_dashboard._poll = None;
        self.env_ui.poll_task = None;
        self.update_ui.auto_check_task = None;
        self.update_ui.poll_task = None;
        perch_ui::motion::cancel_throttled_refreshes_for_window(window, cx);
    }

    fn selected_config(&self) -> Option<&Config> {
        let id = self.selected_config_id.as_ref()?;
        self.configs.iter().find(|config| &config.id == id)
    }

    fn selected_run(&self) -> Option<&Run> {
        let id = self.selected_run_id.as_ref()?;
        self.runs.iter().find(|run| &run.id == id)
    }

    fn operation_key(kind: &str, id: &str) -> String {
        format!("{kind}:{id}")
    }

    fn is_pending(&self, kind: &str, id: &str) -> bool {
        self.pending.contains(&Self::operation_key(kind, id))
    }

    fn follow_config_run(&mut self, config_id: &str) {
        let run_id = self
            .configs
            .iter()
            .find(|config| config.id == config_id)
            .and_then(|config| config.current_run.as_ref())
            .map(|run| run.id.clone());
        self.auto_follow_run = run_id
            .map(|run_id| (config_id.to_string(), Some(run_id)))
            .or_else(|| {
                self.is_pending("start", config_id)
                    .then_some((config_id.to_string(), None))
            });
    }

    fn has_active_work(&self) -> bool {
        self.configs
            .iter()
            .any(|config| config.current_run.is_some())
            || self.pending.iter().any(|key| {
                key.starts_with("start:")
                    || key.starts_with("stop:")
                    || key.starts_with("hotswap:")
                    || key.starts_with("watch:")
            })
    }

    fn running_count(&self) -> usize {
        self.configs
            .iter()
            .filter(|config| {
                config
                    .current_run
                    .as_ref()
                    .is_some_and(|run| is_active_status(&run.status))
            })
            .count()
    }

    fn close_overlays(&mut self) {
        self.log_level_menu_index = None;
        self.add_menu_anchor = None;
        self.project_menu = None;
        self.notifications_open = false;
    }

    fn has_any_overlay(&self) -> bool {
        self.add_menu_anchor.is_some()
            || self.project_menu.is_some()
            || self.notifications_open
            || self.remove_confirmation.is_some()
            || self.settings_open
            || self.runtime_dashboard.is_open()
            || self.params_modal_open
            || self.detail_info_open
    }

    fn open_updates_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.update_ui.prompt_open = false;
        self.open_settings_at(SettingsTab::Updates, window, cx);
    }

    fn open_settings_at(&mut self, tab: SettingsTab, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_tab = tab;
        self.open_settings(window, cx);
    }

    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_overlays();
        self.params_modal_open = false;
        self.detail_info_open = false;
        if let Some(config) = self.selected_config() {
            self.settings_kind = config.kind.clone();
            if !crate::adapter::supports_jvm_args(&self.settings_kind) {
                self.settings_argument_kind = ArgumentKind::App;
            }
        }
        self.settings_open = true;
        window.focus(&self.settings_focus, cx);
        self.sync_update_snapshot();
        self.select_settings_tab(self.settings_tab, cx);
    }

    fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_open = false;
        self.env_ui.highlighted_env = None;
        self.env_ui.uninstall_confirm = None;
        self.on_leave_updates_view();
        self.terminal_font_picker.close();
        window.focus(&self.tree_focus, cx);
        cx.notify();
    }

    fn open_params_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_overlays();
        self.detail_info_open = false;
        self.params_modal_open = true;
        window.focus(&self.params_focus, cx);
        self.ensure_active_editor(cx);
        cx.notify();
    }

    fn close_params_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.params_modal_open = false;
        window.focus(&self.tree_focus, cx);
        cx.notify();
    }

    fn open_detail_info(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_overlays();
        self.params_modal_open = false;
        self.detail_info_open = true;
        window.focus(&self.detail_info_focus, cx);
        cx.notify();
    }

    fn close_detail_info(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.detail_info_open = false;
        window.focus(&self.tree_focus, cx);
        cx.notify();
    }

    fn settings_editor_key(&self) -> String {
        argument_key("type", &self.settings_kind, self.settings_argument_kind)
    }

    fn ensure_settings_type_editor(&mut self, cx: &mut Context<Self>) {
        let kind = self.settings_kind.clone();
        let key = self.settings_editor_key();
        self.ensure_editor_for(key, EditorScope::Type, None, kind, cx);
    }

    fn push_notification(
        &mut self,
        kind: NotificationKind,
        message: String,
        cx: &mut Context<Self>,
    ) {
        self.next_notification_id += 1;
        let id = self.next_notification_id;
        let notification = Notification { id, kind, message };
        self.notifications.push(notification.clone());
        if self.notifications.len() > MAX_NOTIFICATIONS {
            self.notifications.remove(0);
        }
        if !self.notifications_open {
            self.unread_notifications =
                (self.unread_notifications + 1).min(self.notifications.len());
            self.visible_toasts
                .retain(|entry| entry.open && entry.notification.kind != kind);
            for entry in &mut self.visible_toasts {
                if entry.notification.kind == kind {
                    entry.open = false;
                }
            }
            self.visible_toasts.push(ToastEntry {
                notification,
                open: true,
                active: Rc::new(std::cell::Cell::new(true)),
            });
            self.visible_toasts
                .sort_by_key(|entry| (std::cmp::Reverse(entry.notification.kind), !entry.open));
            if let Some(duration) = kind.toast_duration() {
                if self.toast_tasks.len() >= 16 {
                    self.toast_tasks.drain(0..8);
                }
                self.toast_tasks.push(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(duration).await;
                    let _ = this.update(cx, |this, cx| this.dismiss_toast(id, cx));
                }));
            }
        }
        cx.notify();
    }

    fn dismiss_toast(&mut self, id: u64, cx: &mut Context<Self>) {
        let mut changed = false;
        for entry in &mut self.visible_toasts {
            if entry.notification.id == id && entry.open {
                entry.open = false;
                changed = true;
            }
        }
        if changed {
            self.schedule_toast_prune(cx);
            cx.notify();
        }
    }

    fn dismiss_all_toasts(&mut self, cx: &mut Context<Self>) {
        let mut changed = false;
        for entry in &mut self.visible_toasts {
            if entry.open {
                entry.open = false;
                changed = true;
            }
        }
        if changed {
            self.schedule_toast_prune(cx);
        }
    }

    fn schedule_toast_prune(&mut self, cx: &mut Context<Self>) {
        self.toast_prune_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(DURATION_FAST + Duration::from_millis(40))
                .await;
            let _ = this.update(cx, |this, cx| {
                let before = this.visible_toasts.len();
                this.visible_toasts
                    .retain(|entry| entry.open || entry.active.get());
                if this.visible_toasts.is_empty() {
                    this.toast_tasks.clear();
                }
                if this.visible_toasts.len() != before {
                    cx.notify();
                }
            });
        }));
    }

    fn set_error(&mut self, error: IpcError, cx: &mut Context<Self>) {
        if error.transport {
            self.connected = false;
            self.env_ui.check = Default::default();
            if self.runtime_dashboard.is_open() {
                self.runtime_dashboard
                    .reset_with_error(error.message.clone());
            } else {
                self.runtime_dashboard.clear_samples();
            }
        }
        self.push_notification(
            NotificationKind::Error,
            format!("{} · {}", error.code, error.message),
            cx,
        );
        self.error = Some(error);
    }

    fn set_notice(&mut self, notice: impl Into<String>, cx: &mut Context<Self>) {
        self.push_notification(NotificationKind::Info, notice.into(), cx);
    }

    fn set_warning(&mut self, warning: impl Into<String>, cx: &mut Context<Self>) {
        self.push_notification(NotificationKind::Warn, warning.into(), cx);
    }

    fn highest_unread_notification_kind(&self) -> Option<NotificationKind> {
        highest_unread_notification_kind(&self.notifications, self.unread_notifications)
    }

    fn clear_error(&mut self) {
        self.error = None;
    }

    fn ensure_live_polling(&mut self, cx: &mut Context<Self>) {
        if !self.auto_poll_logs || self.polling_active || !self.connected || !self.has_active_work()
        {
            return;
        }
        self.polling_active = true;
        self.polling_task = Some(cx.spawn(async move |this, cx| {
            let mut tick: u8 = 0;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                tick = tick.wrapping_add(1);
                let refresh_status = tick.is_multiple_of(6);
                let keep_going = this
                    .update(cx, |this, cx| {
                        if !this.auto_poll_logs || !this.connected || !this.has_active_work() {
                            this.polling_active = false;
                            this.polling_task = None;
                            return false;
                        }
                        if refresh_status && !this.list_loading {
                            this.refresh_quiet(cx);
                        }
                        if this
                            .selected_run()
                            .is_some_and(|run| is_active_status(&run.status))
                            && !this.logs_loading
                            && !this.logs_quiet_loading
                        {
                            this.load_logs_quiet(cx);
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        }));
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.refresh_internal(false, cx);
    }

    fn refresh_quiet(&mut self, cx: &mut Context<Self>) {
        self.refresh_internal(true, cx);
    }

    fn refresh_internal(&mut self, quiet: bool, cx: &mut Context<Self>) {
        if self.restarting_backend {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        self.list_generation += 1;
        let generation = self.list_generation;
        if !quiet {
            self.list_loading = true;
            cx.notify();
        }
        let task = cx
            .background_executor()
            .spawn(async move { client.workspace_snapshot() });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if generation != this.list_generation {
                    return;
                }
                this.list_loading = false;
                match result {
                    Ok(snap) => {
                        let (configs, projects, groups, stacks, reload_states) = (
                            snap.configs,
                            snap.projects,
                            snap.groups,
                            snap.stacks,
                            snap.reload_states,
                        );
                        let was_connected = this.connected;
                        this.connected = true;
                        if this.error.as_ref().is_some_and(|error| error.transport) {
                            this.clear_error();
                        }
                        this.projects = projects;
                        this.groups = groups;
                        this.reload_states = reload_states;
                        this.prune_tree_state();
                        this.replace_configs(configs, cx);
                        this.sync_stacks_after_refresh(stacks, cx);
                        this.sync_tray_menu_snapshot();
                        this.ensure_live_polling(cx);
                        if !was_connected {
                            this.runtime_dashboard.clear_samples();
                        }
                        if !quiet
                            || (!this.env_ui.preflight_skipped && this.env_ui.snapshot.is_none())
                        {
                            this.check_environments(false, cx);
                        }
                        this.sync_runtime_dashboard_polling(cx);
                    }
                    Err(error) => {
                        if !quiet || error.transport {
                            this.set_error(error, cx);
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn replace_configs(&mut self, configs: Vec<Config>, cx: &mut Context<Self>) {
        let selected_config_id = self.selected_config_id.clone();
        let previous_run = self
            .selected_config()
            .and_then(|config| config.current_run.as_ref());
        let updated_run = selected_config_id
            .as_ref()
            .and_then(|id| configs.iter().find(|config| &config.id == id))
            .and_then(|config| config.current_run.as_ref());
        let follows_selected = selected_config_id.as_ref().is_some_and(|id| {
            self.auto_follow_run
                .as_ref()
                .is_some_and(|(config_id, _)| config_id == id)
        });
        let followed_run_id = self
            .auto_follow_run
            .as_ref()
            .and_then(|(_, run_id)| run_id.as_deref());
        let transition = if follows_selected {
            match (previous_run, updated_run) {
                (_, Some(run)) if followed_run_id != Some(run.id.as_str()) => {
                    let stream = if run.status == "running" && self.auto_switch_stdout {
                        LogStream::Stdout
                    } else {
                        LogStream::Build
                    };
                    Some((run.id.clone(), stream))
                }
                (_, Some(run))
                    if self.auto_switch_stdout
                        && run.status == "running"
                        && self.log_stream != LogStream::Stdout =>
                {
                    Some((run.id.clone(), LogStream::Stdout))
                }
                (Some(previous), None)
                    if previous.status != "stopping"
                        && followed_run_id == Some(previous.id.as_str()) =>
                {
                    let stream = if previous.status == "building" {
                        LogStream::Build
                    } else {
                        LogStream::Stderr
                    };
                    Some((previous.id.clone(), stream))
                }
                _ => None,
            }
        } else {
            None
        };
        let follow_finished = transition.is_some() && updated_run.is_none();
        self.configs = configs;
        if let Some(id) = self.expand_project_after_refresh.take()
            && self.collapsed_projects.remove(&id)
        {
            self.save_tree_state();
        }
        if let Some(id) = self.open_config_after_refresh.take()
            && self.configs.iter().any(|config| config.id == id)
        {
            self.select_config(id, cx);
            return;
        }
        let selection_is_valid = self
            .selected_config_id
            .as_ref()
            .is_some_and(|id| self.configs.iter().any(|config| &config.id == id));
        if selection_is_valid {
            self.selected_project_id = self
                .selected_config()
                .map(|config| config.project_id.clone());
        } else {
            self.selected_project_id = None;
            self.selected_config_id = None;
            self.runs.clear();
            self.selected_run_id = None;
            self.clear_run_history_selection();
            self.clear_logs();
            self.auto_follow_run = None;
            self.locate_run_after_load = None;
            self.runs_generation += 1;
            self.logs_generation += 1;
        }
        if let Some((run_id, stream)) = transition
            && let Some(config_id) = selected_config_id
            && self.selected_config_id.as_deref() == Some(config_id.as_str())
        {
            self.auto_follow_run = if follow_finished {
                None
            } else {
                Some((config_id.clone(), Some(run_id.clone())))
            };
            self.selected_run_id = Some(run_id.clone());
            self.log_stream = stream;
            self.clear_logs();
            self.locate_run_after_load = Some((config_id, run_id, stream));
            self.load_runs(cx);
        }
    }

    fn save_tree_state(&self) {
        let _ = self.write_ui_state();
    }

    fn write_ui_state(&self) -> std::io::Result<()> {
        state::save(UiState {
            sidebar_tab: self.sidebar_tab,
            collapsed_groups: self.collapsed_groups.iter().cloned().collect(),
            collapsed_projects: self.collapsed_projects.iter().cloned().collect(),
            collapsed_stacks: self.stacks_ui.collapsed_stacks.iter().cloned().collect(),
            auto_poll_logs: self.auto_poll_logs,
            follow_log_output: self.follow_log_output,
            auto_switch_stdout: self.auto_switch_stdout,
            smooth_scroll: self.smooth_scroll,
            reduce_motion: self.reduce_motion,
            prefer_tray: self.prefer_tray,
            skip_close_prompt: self.skip_close_prompt,
            window_blur: self.window_blur,
            auto_check_updates: self.auto_check_updates,
            skipped_update_version: self.skipped_update_version.clone(),
            sidebar_width: self
                .sidebar_width
                .round()
                .clamp(SIDEBAR_MIN_WIDTH, SIDEBAR_MAX_WIDTH) as u32,
            sidebar_collapsed: self.sidebar_collapsed,
            window_width: self.window_width,
            window_height: self.window_height,
            appearance: self.appearance.clone(),
        })
    }

    fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.sidebar_collapsed = !self.sidebar_collapsed;
        self.sidebar_drag = None;
        self.save_tree_state();
        cx.notify();
    }

    fn prune_tree_state(&mut self) {
        let group_ids: HashSet<&str> = self.groups.iter().map(|group| group.id.as_str()).collect();
        let project_ids: HashSet<&str> = self
            .projects
            .iter()
            .map(|project| project.id.as_str())
            .collect();
        let prev_groups = self.collapsed_groups.len();
        let prev_projects = self.collapsed_projects.len();
        self.collapsed_groups
            .retain(|id| group_ids.contains(id.as_str()));
        self.collapsed_projects
            .retain(|id| project_ids.contains(id.as_str()));
        if self.collapsed_groups.len() != prev_groups
            || self.collapsed_projects.len() != prev_projects
        {
            self.save_tree_state();
        }
    }

    fn toggle_project_collapse(&mut self, id: String, cx: &mut Context<Self>) {
        if !self.collapsed_projects.remove(&id) {
            self.collapsed_projects.insert(id);
        }
        self.save_tree_state();
        cx.notify();
    }

    fn expand_all_tree(&mut self, cx: &mut Context<Self>) {
        self.collapsed_groups.clear();
        self.collapsed_projects.clear();
        self.save_tree_state();
        cx.notify();
    }

    fn collapse_all_tree(&mut self, cx: &mut Context<Self>) {
        self.collapsed_groups
            .extend(self.groups.iter().map(|group| group.id.clone()));
        self.collapsed_projects
            .extend(self.projects.iter().map(|project| project.id.clone()));
        self.save_tree_state();
        cx.notify();
    }

    fn select_project(&mut self, id: String, cx: &mut Context<Self>) {
        if self.member_mode {
            self.toggle_member_project(id, cx);
            return;
        }
        self.stacks_ui.active_stack_context_id = None;
        let config_ids = self
            .configs
            .iter()
            .filter(|config| config.project_id == id)
            .map(|config| config.id.clone())
            .collect::<Vec<_>>();
        self.selected_project_id = Some(id.clone());
        if config_ids.len() == 1 {
            self.select_config(config_ids[0].clone(), cx);
            return;
        }
        if !self.collapsed_projects.remove(&id) {
            self.collapsed_projects.insert(id);
        }
        self.save_tree_state();
        self.selected_config_id = None;
        self.auto_follow_run = None;
        self.locate_run_after_load = None;
        self.runs.clear();
        self.selected_run_id = None;
        self.clear_run_history_selection();
        self.clear_logs();
        self.runs_generation += 1;
        self.logs_generation += 1;
        cx.notify();
    }

    fn select_config(&mut self, id: String, cx: &mut Context<Self>) {
        self.follow_config_run(&id);
        if self.selected_config_id.as_deref() == Some(id.as_str()) {
            return;
        }
        self.locate_run_after_load = None;
        self.selected_config_id = Some(id.clone());
        self.selected_project_id = self
            .selected_config()
            .map(|config| config.project_id.clone());
        self.runs.clear();
        self.selected_run_id = None;
        self.clear_run_history_selection();
        self.clear_logs();
        self.runs_generation += 1;
        self.logs_generation += 1;
        if let Some((kind, status)) = self.selected_config().map(|config| {
            (
                config.kind.clone(),
                config.current_run.as_ref().map(|run| run.status.clone()),
            )
        }) {
            self.editor_kind = kind;
            if !crate::adapter::supports_jvm_args(&self.editor_kind) {
                self.editor_argument_kind = ArgumentKind::App;
            }
            match status.as_deref() {
                Some("building" | "starting") => self.log_stream = LogStream::Build,
                Some("running") if self.auto_switch_stdout => self.log_stream = LogStream::Stdout,
                _ => {}
            }
        }
        self.detail_info_open = false;
        self.editor_scope = EditorScope::Target;
        self.ensure_active_editor(cx);
        self.load_runs(cx);
        cx.notify();
    }

    fn filter_query(&self, cx: &App) -> String {
        self.filter_input.read(cx).text().trim().to_lowercase()
    }

    pub(super) fn has_active_sidebar_filter(&self, query: &str) -> bool {
        !query.is_empty() || self.sidebar_status_filter != SidebarStatusFilter::All
    }

    pub(super) fn config_matches_status_filter(&self, config_id: &str) -> bool {
        match self.sidebar_status_filter {
            SidebarStatusFilter::All => true,
            SidebarStatusFilter::Running => self.configs.iter().any(|config| {
                config.id == config_id
                    && config
                        .current_run
                        .as_ref()
                        .is_some_and(|run| is_active_status(&run.status))
            }),
            SidebarStatusFilter::Failed => self.configs.iter().any(|config| {
                config.id == config_id
                    && config
                        .current_run
                        .as_ref()
                        .is_some_and(|run| matches!(run.status.as_str(), "failed" | "unknown"))
            }),
        }
    }

    fn project_matches_status_filter(&self, project: &Project) -> bool {
        if self.sidebar_status_filter == SidebarStatusFilter::All {
            return true;
        }
        project
            .targets
            .iter()
            .any(|target| self.config_matches_status_filter(&target.config_id))
    }

    fn project_has_failed_run(&self, project: &Project) -> bool {
        project.targets.iter().any(|target| {
            self.configs.iter().any(|config| {
                config.id == target.config_id
                    && config
                        .current_run
                        .as_ref()
                        .is_some_and(|run| matches!(run.status.as_str(), "failed" | "unknown"))
            })
        })
    }

    fn project_matches_filter(&self, project: &Project, query: &str) -> bool {
        if !self.project_matches_status_filter(project) {
            return false;
        }
        if query.is_empty() {
            return true;
        }
        project.name.to_lowercase().contains(query)
            || project.path.to_lowercase().contains(query)
            || project.kind.to_lowercase().contains(query)
            || project
                .targets
                .iter()
                .any(|target| target.name.to_lowercase().contains(query))
    }

    fn focus_sidebar_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings_open
            || self.params_modal_open
            || self.runtime_dashboard.is_open()
            || self.close_prompt.is_some()
        {
            return;
        }
        if self.sidebar_collapsed {
            self.sidebar_collapsed = false;
            self.save_tree_state();
        }
        window.focus(&self.filter_input.focus_handle(cx), cx);
        cx.notify();
    }

    fn reset_sidebar_filters(&mut self, cx: &mut Context<Self>) {
        self.sidebar_status_filter = SidebarStatusFilter::All;
        self.filter_input.update(cx, |input, cx| input.clear(cx));
        cx.notify();
    }

    fn project_has_active_run(&self, project: &Project) -> bool {
        project.targets.iter().any(|target| {
            self.configs.iter().any(|config| {
                config.id == target.config_id
                    && config
                        .current_run
                        .as_ref()
                        .is_some_and(|run| is_active_status(&run.status))
            })
        })
    }

    fn group_has_active_run(&self, group: &Group) -> bool {
        group
            .projects
            .iter()
            .any(|project| self.project_has_active_run(project))
    }

    fn ungrouped_projects(&self) -> Vec<&Project> {
        self.projects
            .iter()
            .filter(|project| {
                !self
                    .groups
                    .iter()
                    .any(|group| group.projects.iter().any(|member| member.id == project.id))
            })
            .collect()
    }

    fn tree_items(&self, query: &str) -> Vec<TreeItem> {
        let active_filter = self.has_active_sidebar_filter(query);
        let mut items = Vec::new();
        for group in &self.groups {
            let group_matches = !query.is_empty() && group.name.to_lowercase().contains(query);
            let visible_projects: Vec<&Project> = group
                .projects
                .iter()
                .filter(|project| {
                    self.project_matches_status_filter(project)
                        && (group_matches || self.project_matches_filter(project, query))
                })
                .collect();
            if active_filter && visible_projects.is_empty() {
                continue;
            }
            items.push(TreeItem::Group(group.id.clone()));
            if !self.collapsed_groups.contains(&group.id) || active_filter {
                for project in visible_projects {
                    items.push(TreeItem::Project(project.id.clone()));
                    if !self.member_mode
                        && project.targets.len() > 1
                        && (!self.collapsed_projects.contains(&project.id) || active_filter)
                    {
                        items.extend(
                            project
                                .targets
                                .iter()
                                .filter(|target| {
                                    self.config_matches_status_filter(&target.config_id)
                                })
                                .map(|target| TreeItem::Config(target.config_id.clone())),
                        );
                    }
                }
            }
        }
        for project in self
            .ungrouped_projects()
            .into_iter()
            .filter(|project| self.project_matches_filter(project, query))
        {
            items.push(TreeItem::Project(project.id.clone()));
            if !self.member_mode
                && project.targets.len() > 1
                && (!self.collapsed_projects.contains(&project.id) || active_filter)
            {
                items.extend(
                    project
                        .targets
                        .iter()
                        .filter(|target| self.config_matches_status_filter(&target.config_id))
                        .map(|target| TreeItem::Config(target.config_id.clone())),
                );
            }
        }
        items
    }

    fn is_tree_cursor(&self, item: &TreeItem, cx: &App) -> bool {
        let query = self.filter_query(cx);
        self.tree_keyboard_active && self.tree_items(&query).get(self.tree_cursor) == Some(item)
    }

    fn on_tree_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings_open
            || self.params_modal_open
            || self.runtime_dashboard.is_open()
            || self.detail_info_open
            || self.remove_confirmation.is_some()
            || self.project_deletion.is_some()
            || self.stacks_ui.editor_modal.is_some()
            || self.stacks_ui.delete_modal.is_some()
            || self.stacks_ui.node_config_modal.is_some()
            || self.stacks_ui.export_modal.is_some()
            || self.stacks_ui.import_modal.is_some()
            || self.close_prompt.is_some()
            || self.run_deletion.is_some()
        {
            return;
        }
        let query = self.filter_query(cx);
        let items = self.tree_items(&query);
        let key = event.keystroke.key.as_str();
        if key == "escape" {
            if self.member_mode {
                self.cancel_member_mode(cx);
            }
            self.close_overlays();
            cx.notify();
            return;
        }
        if items.is_empty() {
            return;
        }
        self.tree_cursor = self.tree_cursor.min(items.len() - 1);
        match key {
            "up" => self.tree_cursor = self.tree_cursor.saturating_sub(1),
            "down" => self.tree_cursor = (self.tree_cursor + 1).min(items.len() - 1),
            "left" => match &items[self.tree_cursor] {
                TreeItem::Group(id) => {
                    if self.collapsed_groups.insert(id.clone()) {
                        self.save_tree_state();
                    }
                }
                TreeItem::Project(id) => {
                    if self.collapsed_projects.insert(id.clone()) {
                        self.save_tree_state();
                    }
                }
                TreeItem::Config(_) => {}
            },
            "right" => match &items[self.tree_cursor] {
                TreeItem::Group(id) => {
                    if self.collapsed_groups.remove(id) {
                        self.save_tree_state();
                    }
                }
                TreeItem::Project(id) => {
                    if self.collapsed_projects.remove(id) {
                        self.save_tree_state();
                    }
                }
                TreeItem::Config(_) => {}
            },
            "space" if self.member_mode => {
                if let TreeItem::Project(id) = &items[self.tree_cursor] {
                    self.toggle_member_project(id.clone(), cx);
                }
            }
            "enter" => match items[self.tree_cursor].clone() {
                TreeItem::Group(id) => {
                    if !self.collapsed_groups.remove(&id) {
                        self.collapsed_groups.insert(id);
                    }
                    self.save_tree_state();
                }
                TreeItem::Project(id) => self.select_project(id, cx),
                TreeItem::Config(id) => self.select_config(id, cx),
            },
            "delete" if !self.member_mode => {
                if let TreeItem::Project(id) = items[self.tree_cursor].clone() {
                    self.request_project_deletion(id, window, cx);
                    cx.stop_propagation();
                    return;
                }
                return;
            }
            _ => return,
        }
        self.tree_keyboard_active = true;
        let updated_items = self.tree_items(&self.filter_query(cx));
        self.tree_cursor = self.tree_cursor.min(updated_items.len().saturating_sub(1));
        cx.stop_propagation();
        cx.notify();
    }

    fn open_project(&mut self, cx: &mut Context<Self>) {
        self.choose_directory(false, cx);
    }

    fn choose_directory(&mut self, recursive: bool, cx: &mut Context<Self>) {
        if self.pending.contains("directory-picker") || self.pending.contains("import") {
            return;
        }
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(
                if recursive {
                    "扫描项目组"
                } else {
                    "打开项目"
                }
                .into(),
            ),
        });
        self.pending.insert("directory-picker".into());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = receiver.await;
            this.update(cx, |this, cx| {
                this.pending.remove("directory-picker");
                match result {
                    Ok(Ok(Some(paths))) => {
                        if let Some(path) = paths.into_iter().next() {
                            if recursive {
                                this.scan_project_group(path, cx);
                            } else {
                                this.import_project(path, cx);
                            }
                        }
                    }
                    Ok(Ok(None)) => {}
                    Ok(Err(error)) => this.set_error(
                        IpcError {
                            code: "FILE_PICKER".into(),
                            message: format!("无法打开系统目录选择器：{error}"),
                            transport: false,
                        },
                        cx,
                    ),
                    Err(_) => this.set_error(
                        IpcError {
                            code: "FILE_PICKER".into(),
                            message: "系统目录选择器意外关闭".into(),
                            transport: false,
                        },
                        cx,
                    ),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn import_project(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let path = match path.into_os_string().into_string() {
            Ok(path) => path,
            Err(_) => {
                self.set_error(
                    IpcError {
                        code: "INVALID".into(),
                        message: "项目路径需要使用 UTF-8".into(),
                        transport: false,
                    },
                    cx,
                );
                return;
            }
        };
        let Some(client) = self.client.clone() else {
            return;
        };
        self.pending.insert("import".into());
        self.clear_error();
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { client.import(path) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.pending.remove("import");
                match result {
                    Ok(imported) => {
                        this.connected = true;
                        this.clear_error();
                        this.open_config_after_refresh = (imported.len() == 1)
                            .then(|| imported.first().map(|config| config.id.clone()))
                            .flatten();
                        this.expand_project_after_refresh =
                            imported.first().map(|config| config.project_id.clone());
                        if imported.is_empty() {
                            this.set_warning("未找到可启动入口，请改选目录", cx);
                        } else {
                            this.set_notice(
                                format!("本次导入或复用 {} 份配置", imported.len()),
                                cx,
                            );
                        }
                        this.refresh(cx);
                    }
                    Err(error) => {
                        if error.code == "TOOLCHAIN_MISSING" {
                            this.toolchain_alert = Some(ToolchainAlert {
                                config_id: None,
                                env_id: parse_toolchain_missing_env_id(&error.message),
                                message: error.message.clone(),
                            });
                        }
                        this.set_error(error, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn scan_project_group(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let path = match path.into_os_string().into_string() {
            Ok(path) => path,
            Err(_) => {
                self.set_error(
                    IpcError {
                        code: "INVALID".into(),
                        message: "项目组路径需要使用 UTF-8".into(),
                        transport: false,
                    },
                    cx,
                );
                return;
            }
        };
        let Some(client) = self.client.clone() else {
            return;
        };
        self.pending.insert("import".into());
        self.scan_in_progress = true;
        self.clear_error();
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { client.scan_group(path) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.pending.remove("import");
                this.scan_in_progress = false;
                match result {
                    Ok(group) => {
                        this.connected = true;
                        this.clear_error();
                        if this.collapsed_groups.remove(&group.id) {
                            this.save_tree_state();
                        }
                        this.scan_warnings = group.warnings.clone();
                        this.warnings_open = !this.scan_warnings.is_empty();
                        if this.scan_warnings.is_empty() {
                            this.set_notice(
                                format!(
                                    "项目组“{}”扫描完成，发现 {} 个项目",
                                    group.name,
                                    group.projects.len()
                                ),
                                cx,
                            );
                        } else {
                            this.set_warning(
                                format!(
                                    "项目组“{}”扫描完成，发现 {} 个项目（{} 条警告）",
                                    group.name,
                                    group.projects.len(),
                                    this.scan_warnings.len()
                                ),
                                cx,
                            );
                        }
                        this.refresh(cx);
                    }
                    Err(error) => {
                        if error.code == "TOOLCHAIN_MISSING" {
                            this.toolchain_alert = Some(ToolchainAlert {
                                config_id: None,
                                env_id: parse_toolchain_missing_env_id(&error.message),
                                message: error.message.clone(),
                            });
                        }
                        this.set_error(error, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn start_member_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.member_mode = true;
        self.tree_keyboard_active = true;
        self.tree_focus.focus(window, cx);
        self.member_selected.clear();
        self.member_target_group_id = self.groups.first().map(|group| group.id.clone());
        self.add_menu_anchor = None;
        cx.notify();
    }

    fn cancel_member_mode(&mut self, cx: &mut Context<Self>) {
        self.member_mode = false;
        self.member_selected.clear();
        self.member_target_group_id = None;
        cx.notify();
    }

    fn toggle_member_project(&mut self, project_id: String, cx: &mut Context<Self>) {
        if !self.member_selected.remove(&project_id) {
            self.member_selected.insert(project_id);
        }
        cx.notify();
    }

    fn submit_members(&mut self, create: bool, cx: &mut Context<Self>) {
        if self.pending.contains("members") || self.member_selected.is_empty() {
            return;
        }
        let project_ids = self.member_selected.iter().cloned().collect::<Vec<_>>();
        let name = self.new_group_input.read(cx).text().trim().to_string();
        let group_id = self.member_target_group_id.clone();
        if create && name.is_empty() {
            self.set_error(
                IpcError {
                    code: "INVALID".into(),
                    message: "请输入新项目组名称".into(),
                    transport: false,
                },
                cx,
            );
            return;
        }
        if !create && group_id.is_none() {
            self.set_error(
                IpcError {
                    code: "INVALID".into(),
                    message: "请选择要加入的项目组".into(),
                    transport: false,
                },
                cx,
            );
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        self.pending.insert("members".into());
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            if create {
                client.create_group(name, project_ids)
            } else {
                client.add_to_group(group_id.unwrap(), project_ids)
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.pending.remove("members");
                match result {
                    Ok(group) => {
                        this.connected = true;
                        this.member_mode = false;
                        this.member_selected.clear();
                        this.member_target_group_id = None;
                        this.new_group_input.update(cx, |input, cx| input.clear(cx));
                        if this.collapsed_groups.remove(&group.id) {
                            this.save_tree_state();
                        }
                        this.set_notice(format!("已加入项目组“{}”", group.name), cx);
                        this.refresh(cx);
                    }
                    Err(error) => {
                        if error.code == "TOOLCHAIN_MISSING" {
                            this.toolchain_alert = Some(ToolchainAlert {
                                config_id: None,
                                env_id: parse_toolchain_missing_env_id(&error.message),
                                message: error.message.clone(),
                            });
                        }
                        this.set_error(error, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn remove_member(&mut self, cx: &mut Context<Self>) {
        let Some((group_id, project_id)) = self.remove_confirmation.clone() else {
            return;
        };
        if self.pending.contains("members") {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        self.pending.insert("members".into());
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { client.remove_from_group(group_id, vec![project_id]) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.pending.remove("members");
                this.remove_confirmation = None;
                match result {
                    Ok(group) => {
                        this.connected = true;
                        this.set_notice(format!("已从“{}”移出项目", group.name), cx);
                        this.refresh(cx);
                    }
                    Err(error) => {
                        if error.code == "TOOLCHAIN_MISSING" {
                            this.toolchain_alert = Some(ToolchainAlert {
                                config_id: None,
                                env_id: parse_toolchain_missing_env_id(&error.message),
                                message: error.message.clone(),
                            });
                        }
                        this.set_error(error, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn request_project_deletion(
        &mut self,
        project_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.project_deletion.is_some()
            || !self.projects.iter().any(|project| project.id == project_id)
        {
            return;
        }
        self.close_overlays();
        let focus = cx.focus_handle();
        let previous_focus = window.focused(cx);
        window.focus(&focus, cx);
        self.project_deletion = Some(ProjectDeletion {
            project_id,
            focus,
            previous_focus,
            pending: false,
            error: None,
        });
        cx.notify();
    }

    fn cancel_project_deletion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .project_deletion
            .as_ref()
            .is_some_and(|dialog| !dialog.pending)
            && let Some(dialog) = self.project_deletion.take()
        {
            if self.close_prompt.is_none() {
                window.focus(
                    dialog.previous_focus.as_ref().unwrap_or(&self.tree_focus),
                    cx,
                );
            }
            cx.notify();
        }
    }

    fn cleanup_deleted_project_ui_state(&mut self, project_id: &str, config_ids: &[String]) {
        for kind in [ArgumentKind::App, ArgumentKind::Jvm, ArgumentKind::Env] {
            let key = argument_key("project", project_id, kind);
            self.scope_settings.remove(&key);
            self.drafts.remove(&key);
            for config_id in config_ids {
                let target_key = argument_key("target", config_id, kind);
                self.scope_settings.remove(&target_key);
                self.drafts.remove(&target_key);
            }
        }
        self.member_selected.remove(project_id);
        if self.collapsed_projects.remove(project_id) {
            self.save_tree_state();
        }
        self.maven_build.clear_deleted_project(project_id);
        if self
            .toolchain_alert
            .as_ref()
            .and_then(|alert| alert.config_id.as_ref())
            .is_some_and(|id| config_ids.contains(id))
        {
            self.toolchain_alert = None;
        }
        let deleting_selected_project = self.selected_project_id.as_deref() == Some(project_id)
            || self
                .selected_config_id
                .as_ref()
                .is_some_and(|id| config_ids.contains(id));
        if deleting_selected_project {
            self.selected_project_id = None;
            self.selected_config_id = None;
            self.params_modal_open = false;
            self.detail_info_open = false;
            self.runs.clear();
            self.selected_run_id = None;
            self.clear_run_history_selection();
            self.clear_logs();
            self.auto_follow_run = None;
            self.locate_run_after_load = None;
            self.runs_generation += 1;
            self.logs_generation += 1;
        }
    }

    fn confirm_project_deletion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            if let Some(dialog) = self.project_deletion.as_mut() {
                dialog.error = Some("请先连接 Quaker 后台".into());
                cx.notify();
            }
            return;
        };
        let Some(project_id) = self
            .project_deletion
            .as_ref()
            .filter(|dialog| !dialog.pending)
            .map(|dialog| dialog.project_id.clone())
        else {
            return;
        };
        let project_info = self
            .projects
            .iter()
            .find(|project| project.id == project_id);
        if project_info.is_some_and(|project| self.project_has_active_run(project)) {
            if let Some(dialog) = self.project_deletion.as_mut() {
                dialog.error = Some("该项目仍有正在运行或未结束的实例，请先停止后再删除".into());
                cx.notify();
            }
            return;
        }
        let project_name = project_info
            .map(|project| project.name.clone())
            .unwrap_or_else(|| project_id.clone());
        let config_ids: Vec<String> = project_info
            .map(|project| {
                project
                    .targets
                    .iter()
                    .map(|target| target.config_id.clone())
                    .collect()
            })
            .unwrap_or_default();

        if let Some(dialog) = self.project_deletion.as_mut() {
            dialog.pending = true;
            dialog.error = None;
        }
        cx.notify();

        let task = cx.background_executor().spawn({
            let project_id = project_id.clone();
            async move { client.delete_project(&project_id) }
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = task.await;
            let _ = cx.update(|window, cx| {
                let _ = view.update(cx, |this, cx| {
                    match result {
                        Ok(reply) => {
                            if let Some(dialog) = this.project_deletion.take()
                                && this.close_prompt.is_none()
                            {
                                window.focus(&this.tree_focus, cx);
                                let _ = dialog;
                            }
                            this.connected = true;
                            this.cleanup_deleted_project_ui_state(&project_id, &config_ids);
                            if reply.cleanup_pending {
                                this.set_warning(
                                    format!(
                                        "已删除项目“{project_name}”。部分运行日志将在后台下次启动时清理。"
                                    ),
                                    cx,
                                );
                            } else {
                                this.set_notice(format!("已删除项目“{project_name}”"), cx);
                            }
                            this.refresh(cx);
                        }
                        Err(error) if error.code == "NOT_FOUND" => {
                            if let Some(dialog) = this.project_deletion.take()
                                && this.close_prompt.is_none()
                            {
                                window.focus(&this.tree_focus, cx);
                                let _ = dialog;
                            }
                            this.cleanup_deleted_project_ui_state(&project_id, &config_ids);
                            this.set_warning(format!("项目“{project_name}”已不存在。"), cx);
                            this.refresh(cx);
                        }
                        Err(error) => {
                            if error.transport {
                                if let Some(dialog) = this.project_deletion.as_mut() {
                                    dialog.pending = false;
                                }
                                this.cancel_project_deletion(window, cx);
                                this.set_error(error, cx);
                            } else if let Some(dialog) = this.project_deletion.as_mut() {
                                dialog.pending = false;
                                dialog.error = Some(error.message);
                            }
                        }
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }

    fn active_editor_key(&self) -> Option<String> {
        self.editor_key(self.editor_argument_kind)
    }

    fn editor_key(&self, kind: ArgumentKind) -> Option<String> {
        let (scope, id) = match self.editor_scope {
            EditorScope::Target => ("target", self.selected_config_id.as_ref()?),
            EditorScope::Project => ("project", self.selected_project_id.as_ref()?),
            EditorScope::Type => ("type", &self.editor_kind),
        };
        Some(argument_key(scope, id, kind))
    }

    fn new_argument_input(
        &mut self,
        key: &str,
        value: &str,
        cx: &mut Context<Self>,
    ) -> Entity<TextInput> {
        let placeholder = match argument_kind_from_key(key) {
            ArgumentKind::Jvm => "例如 -Xmx2g",
            ArgumentKind::Env => "例如 SPRING_PROFILES_ACTIVE=dev",
            ArgumentKind::App => "参数（可为空）",
        };
        let input = cx.new(|cx| TextInput::monospace(cx, value, placeholder));
        let key = key.to_string();
        self.subscriptions
            .push(cx.subscribe(&input, move |this, _, _: &InputChanged, cx| {
                if let Some(draft) = this.drafts.get_mut(&key) {
                    draft.dirty = true;
                    cx.notify();
                }
            }));
        input
    }

    fn create_draft(&mut self, key: String, args: Option<Vec<String>>, cx: &mut Context<Self>) {
        if self.drafts.contains_key(&key) {
            return;
        }
        let inherit = args.is_none() && !key.starts_with("type:");
        let values = args.unwrap_or_default();
        let inputs = values
            .iter()
            .map(|value| self.new_argument_input(&key, value, cx))
            .collect();
        self.drafts.insert(
            key,
            ArgumentDraft {
                inputs,
                inherit,
                dirty: false,
            },
        );
    }

    fn ensure_active_editor(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.active_editor_key() else {
            return;
        };
        let scope = self.editor_scope;
        let project_id = self.selected_project_id.clone();
        let kind = self.editor_kind.clone();
        self.ensure_editor_for(key, scope, project_id, kind, cx);
    }

    fn ensure_editor_for(
        &mut self,
        key: String,
        scope: EditorScope,
        project_id: Option<String>,
        kind: String,
        cx: &mut Context<Self>,
    ) {
        let argument_kind = argument_kind_from_key(&key);
        if argument_kind == ArgumentKind::Jvm
            && !self.settings_open
            && self
                .selected_config()
                .is_some_and(|config| config.jvm_args_source.is_empty())
        {
            return;
        }
        if scope == EditorScope::Target {
            let Some(config) = self.selected_config() else {
                return;
            };
            let (values, source) = config.arguments(argument_kind);
            let args = (source == "target").then(|| values.to_vec());
            self.scope_settings.insert(key.clone(), args.clone());
            self.create_draft(key, args, cx);
            return;
        }
        if let Some(args) = self.scope_settings.get(&key).cloned() {
            self.create_draft(key, args, cx);
            return;
        }
        if self.pending.contains(&format!("settings:{key}")) {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        self.pending.insert(format!("settings:{key}"));
        let task = if scope == EditorScope::Project {
            let Some(project_id) = project_id else {
                self.pending.remove(&format!("settings:{key}"));
                return;
            };
            cx.background_executor().spawn(async move {
                client
                    .project_settings(project_id, argument_kind)
                    .map(|settings| (settings.args, false))
            })
        } else {
            cx.background_executor().spawn(async move {
                client.type_settings(kind, argument_kind).map(|settings| {
                    let legacy = settings.configured.is_none();
                    (settings.into_override(), legacy)
                })
            })
        };
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.pending.remove(&format!("settings:{key}"));
                match result {
                    Ok((args, legacy)) => {
                        this.connected = true;
                        if legacy {
                            this.legacy_type_settings.insert(key.clone());
                        } else {
                            this.legacy_type_settings.remove(&key);
                        }
                        this.scope_settings.insert(key.clone(), args.clone());
                        this.create_draft(key, args, cx);
                    }
                    Err(error)
                        if !error.transport
                            && this.settings_open
                            && this.settings_tab == SettingsTab::TypeDefaults
                            && key == this.settings_editor_key() =>
                    {
                        this.settings_feedback = Some((NotificationKind::Error, error.message));
                    }
                    Err(error) => {
                        if error.code == "TOOLCHAIN_MISSING" {
                            this.toolchain_alert = Some(ToolchainAlert {
                                config_id: None,
                                env_id: parse_toolchain_missing_env_id(&error.message),
                                message: error.message.clone(),
                            });
                        }
                        this.set_error(error, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn set_editor_scope(&mut self, scope: EditorScope, cx: &mut Context<Self>) {
        self.editor_scope = scope;
        if !self.editor_supports_jvm() {
            self.editor_argument_kind = ArgumentKind::App;
        }
        self.ensure_active_editor(cx);
        cx.notify();
    }

    fn set_editor_kind(&mut self, kind: String, cx: &mut Context<Self>) {
        self.editor_kind = kind;
        if !self.editor_supports_jvm() {
            self.editor_argument_kind = ArgumentKind::App;
        }
        self.ensure_active_editor(cx);
        cx.notify();
    }

    fn editor_supports_jvm(&self) -> bool {
        if self.editor_scope == EditorScope::Type {
            crate::adapter::supports_jvm_args(&self.editor_kind)
        } else {
            self.selected_config()
                .is_some_and(|config| crate::adapter::supports_jvm_args(&config.kind))
        }
    }

    fn active_draft_dirty(&self) -> bool {
        self.active_editor_key()
            .and_then(|key| self.drafts.get(&key))
            .is_some_and(|draft| draft.dirty)
    }

    fn add_argument(&mut self, cx: &mut Context<Self>) {
        if let Some(key) = self.active_editor_key() {
            self.add_argument_for(&key, cx);
        }
    }

    fn add_argument_for(&mut self, key: &str, cx: &mut Context<Self>) {
        let input = self.new_argument_input(key, "", cx);
        if let Some(draft) = self.drafts.get_mut(key) {
            draft.inherit = false;
            draft.inputs.push(input);
            draft.dirty = true;
        }
        cx.notify();
    }

    fn paste_jvm_arguments(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            self.set_warning("请先复制要粘贴的 JVM 参数", cx);
            cx.notify();
            return;
        };
        let Some(values) = shlex::split(&text).filter(|values| !values.is_empty()) else {
            self.set_warning("剪贴板中没有可读取的 JVM 参数，请检查引号是否成对", cx);
            cx.notify();
            return;
        };
        let inputs: Vec<_> = values
            .iter()
            .map(|value| self.new_argument_input(key, value, cx))
            .collect();
        if let Some(draft) = self.drafts.get_mut(key) {
            draft.inputs.extend(inputs);
            draft.inherit = false;
            draft.dirty = true;
        }
        cx.notify();
    }

    fn remove_argument(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(key) = self.active_editor_key() {
            self.remove_argument_for(&key, index, cx);
        }
    }

    fn remove_argument_for(&mut self, key: &str, index: usize, cx: &mut Context<Self>) {
        if let Some(draft) = self.drafts.get_mut(key)
            && index < draft.inputs.len()
        {
            draft.inputs.remove(index);
            draft.dirty = true;
            cx.notify();
        }
    }

    fn toggle_inheritance(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.active_editor_key() else {
            return;
        };
        let inherit = self.drafts.get(&key).is_some_and(|draft| draft.inherit);
        if inherit {
            let values = self
                .selected_config()
                .map(|config| config.arguments(self.editor_argument_kind).0.to_vec())
                .unwrap_or_default();
            let inputs = values
                .iter()
                .map(|value| self.new_argument_input(&key, value, cx))
                .collect();
            if let Some(draft) = self.drafts.get_mut(&key) {
                draft.inputs = inputs;
                draft.inherit = false;
                draft.dirty = true;
            }
        } else if let Some(draft) = self.drafts.get_mut(&key) {
            draft.inputs.clear();
            draft.inherit = true;
            draft.dirty = true;
        }
        cx.notify();
    }

    fn discard_active_draft(&mut self, cx: &mut Context<Self>) {
        if let Some(key) = self.active_editor_key() {
            let scope = self.editor_scope;
            let project_id = self.selected_project_id.clone();
            let kind = self.editor_kind.clone();
            self.discard_draft_for(&key, scope, project_id, kind, cx);
        }
    }

    fn discard_draft_for(
        &mut self,
        key: &str,
        scope: EditorScope,
        project_id: Option<String>,
        kind: String,
        cx: &mut Context<Self>,
    ) {
        self.drafts.remove(key);
        self.ensure_editor_for(key.to_string(), scope, project_id, kind, cx);
        cx.notify();
    }

    fn save_arguments(&mut self, start_after: bool, cx: &mut Context<Self>) {
        let Some(key) = self.active_editor_key() else {
            return;
        };
        let scope = self.editor_scope;
        let config_id = self.selected_config_id.clone();
        let project_id = self.selected_project_id.clone();
        let kind = self.editor_kind.clone();
        self.save_editor_for(key, scope, config_id, project_id, kind, start_after, cx);
    }

    #[allow(clippy::too_many_arguments)]
    fn save_editor_for(
        &mut self,
        key: String,
        scope: EditorScope,
        config_id: Option<String>,
        project_id: Option<String>,
        kind: String,
        start_after: bool,
        cx: &mut Context<Self>,
    ) {
        if self.pending.contains(&format!("configure:{key}")) {
            return;
        }
        let start_config_id = config_id.clone();
        let Some(draft) = self.drafts.get(&key) else {
            return;
        };
        let args = if draft.inherit {
            None
        } else {
            Some(
                draft
                    .inputs
                    .iter()
                    .map(|input| input.read(cx).text())
                    .collect::<Vec<_>>(),
            )
        };
        let Some(client) = self.client.clone() else {
            return;
        };
        let operation_key = format!("configure:{key}");
        let argument_kind = argument_kind_from_key(&key);
        self.pending.insert(operation_key.clone());
        self.clear_error();
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            match scope {
                EditorScope::Target => {
                    let config_id = config_id.ok_or_else(|| IpcError {
                        code: "INVALID".into(),
                        message: "未选中启动入口".into(),
                        transport: false,
                    })?;
                    client
                        .configure(config_id, argument_kind, args.clone())
                        .map(|config| (key, args, Some(config)))
                }
                EditorScope::Project => {
                    let project_id = project_id.ok_or_else(|| IpcError {
                        code: "INVALID".into(),
                        message: "未选中项目".into(),
                        transport: false,
                    })?;
                    client
                        .project_configure(project_id, argument_kind, args.clone())
                        .map(|_| (key, args, None))
                }
                EditorScope::Type => client
                    .type_configure(kind, argument_kind, args.clone())
                    .map(|_| (key, args, None)),
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.pending.remove(&operation_key);
                match result {
                    Ok((key, args, config)) => {
                        this.connected = true;
                        this.clear_error();
                        if let Some(config) = config {
                            this.update_config(config);
                        }
                        if let Some(draft) = this.drafts.get_mut(&key) {
                            let unchanged = match &args {
                                None => draft.inherit,
                                Some(args) => {
                                    !draft.inherit
                                        && draft.inputs.len() == args.len()
                                        && draft
                                            .inputs
                                            .iter()
                                            .zip(args)
                                            .all(|(input, arg)| input.read(cx).text() == *arg)
                                }
                            };
                            if unchanged {
                                draft.dirty = false;
                                if scope == EditorScope::Type {
                                    draft.inherit = false;
                                }
                            }
                        }
                        if scope == EditorScope::Type
                            && this.settings_open
                            && this.settings_tab == SettingsTab::TypeDefaults
                            && key == this.settings_editor_key()
                        {
                            this.settings_feedback = Some((
                                NotificationKind::Info,
                                "类型默认参数已保存，将在下次启动时生效".into(),
                            ));
                        }
                        this.scope_settings.insert(key, args);
                        this.set_notice(
                            match scope {
                                EditorScope::Target => "入口参数已保存，将在下次启动时生效",
                                EditorScope::Project => {
                                    "项目参数已保存，继承它的入口将在下次启动时使用"
                                }
                                EditorScope::Type => {
                                    "类型默认参数已保存，继承它的入口将在下次启动时使用"
                                }
                            },
                            cx,
                        );
                        if start_after && let Some(start_config_id) = start_config_id {
                            this.start_config(start_config_id, cx);
                        }
                        this.refresh_quiet(cx);
                    }
                    Err(error) => {
                        if scope == EditorScope::Type
                            && this.settings_open
                            && this.settings_tab == SettingsTab::TypeDefaults
                            && operation_key == format!("configure:{}", this.settings_editor_key())
                        {
                            this.settings_feedback = Some((
                                NotificationKind::Error,
                                format!("保存启动参数失败。{}", error.message),
                            ));
                        }
                        this.set_error(error, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn update_config(&mut self, updated: Config) {
        if let Some(config) = self
            .configs
            .iter_mut()
            .find(|config| config.id == updated.id)
        {
            *config = updated;
        }
    }

    fn start_selected(&mut self, cx: &mut Context<Self>) {
        if self.active_draft_dirty() {
            self.save_arguments(true, cx);
            return;
        }
        if let Some(config_id) = self.selected_config_id.clone() {
            self.start_config(config_id, cx);
        }
    }

    fn start_config(&mut self, config_id: String, cx: &mut Context<Self>) {
        if !self.connected {
            return;
        }
        let Some(config) = self
            .configs
            .iter()
            .find(|config| config.id == config_id)
            .cloned()
        else {
            return;
        };
        if config.current_run.is_some() || self.is_pending("start", &config.id) {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        let operation_key = Self::operation_key("start", &config.id);
        let operation_config_id = config.id.clone();
        self.pending.insert(operation_key.clone());
        self.auto_follow_run = Some((config.id.clone(), None));
        self.locate_run_after_load = None;
        self.clear_error();
        self.set_notice(
            format!("正在构建并启动 {}，可切换查看其他配置", config.name),
            cx,
        );
        self.ensure_live_polling(cx);
        cx.notify();
        let stack_id = self.stacks_ui.active_stack_context_id.clone();
        let task = cx
            .background_executor()
            .spawn(async move { client.start_with_stack(config.id.clone(), stack_id) });
        self.refresh_quiet(cx);
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.pending.remove(&operation_key);
                match result {
                    Ok(run) => {
                        this.connected = true;
                        this.clear_error();
                        this.toolchain_alert = None;
                        if let Some(config) = this
                            .configs
                            .iter_mut()
                            .find(|config| config.id == run.config_id)
                        {
                            config.current_run = Some(run.clone());
                        }
                        let should_follow = this.selected_config_id.as_deref()
                            == Some(run.config_id.as_str())
                            && this.auto_follow_run.as_ref().is_some_and(
                                |(config_id, followed_run_id)| {
                                    config_id == &run.config_id
                                        && followed_run_id.as_ref().is_none_or(|id| id == &run.id)
                                },
                            );
                        if should_follow {
                            let stream = if run.status == "running" {
                                LogStream::Stdout
                            } else if is_active_status(&run.status) {
                                LogStream::Build
                            } else {
                                LogStream::Stderr
                            };
                            this.auto_follow_run =
                                Some((run.config_id.clone(), Some(run.id.clone())));
                            this.selected_run_id = Some(run.id.clone());
                            this.log_stream = stream;
                            this.clear_logs();
                            this.locate_run_after_load =
                                Some((run.config_id.clone(), run.id.clone(), stream));
                        }
                        this.set_notice(format!("启动完成：{} · {}", run.id, run.status), cx);
                        this.refresh_quiet(cx);
                        this.load_runs(cx);
                        this.ensure_live_polling(cx);
                        this.refresh_runtime_dashboard_now(cx);
                    }
                    Err(error) => {
                        let build_failed = error.code == "BUILD_FAILED";
                        let config_is_selected = this.selected_config_id.as_deref()
                            == Some(operation_config_id.as_str());
                        let should_follow_failure = build_failed
                            && config_is_selected
                            && this
                                .auto_follow_run
                                .as_ref()
                                .is_some_and(|(config_id, _)| config_id == &operation_config_id);
                        if should_follow_failure {
                            let run_id = this
                                .auto_follow_run
                                .as_ref()
                                .and_then(|(_, run_id)| run_id.clone())
                                .unwrap_or_default();
                            this.locate_run_after_load =
                                Some((operation_config_id.clone(), run_id, LogStream::Build));
                        }
                        if this
                            .auto_follow_run
                            .as_ref()
                            .is_some_and(|(config_id, _)| config_id == &operation_config_id)
                        {
                            this.auto_follow_run = None;
                        }
                        if error.code == "TOOLCHAIN_MISSING" {
                            this.toolchain_alert = Some(ToolchainAlert {
                                config_id: Some(operation_config_id.clone()),
                                env_id: parse_toolchain_missing_env_id(&error.message),
                                message: error.message.clone(),
                            });
                        }
                        this.set_error(error, cx);
                        this.refresh_quiet(cx);
                        if build_failed && config_is_selected {
                            this.load_runs(cx);
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn stop_selected(&mut self, cx: &mut Context<Self>) {
        if !self.connected {
            return;
        }
        let Some(config) = self.selected_config().cloned() else {
            return;
        };
        let Some(run) = config.current_run.clone() else {
            return;
        };
        if self.is_pending("stop", &config.id) {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        let operation_key = Self::operation_key("stop", &config.id);
        self.pending.insert(operation_key.clone());
        self.auto_follow_run = None;
        self.locate_run_after_load = None;
        self.clear_error();
        self.set_notice(format!("正在停止 {}（{}）", config.name, run.id), cx);
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { client.stop(config.id.clone(), run.id.clone()) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.pending.remove(&operation_key);
                match result {
                    Ok(run) => {
                        this.connected = true;
                        this.clear_error();
                        this.toolchain_alert = None;
                        if let Some(config) = this
                            .configs
                            .iter_mut()
                            .find(|config| config.id == run.config_id)
                        {
                            config.current_run = None;
                        }
                        this.set_notice(format!("停止完成：{} · {}", run.id, run.status), cx);
                        this.refresh_quiet(cx);
                        this.load_runs(cx);
                        this.runtime_dashboard
                            .evict_instance(&run.config_id, &run.id);
                        this.refresh_runtime_dashboard_now(cx);
                    }
                    Err(error) => {
                        this.set_error(error, cx);
                        this.refresh_quiet(cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn restart_selected(&mut self, cx: &mut Context<Self>) {
        if !self.connected {
            return;
        }
        let Some(config) = self.selected_config().cloned() else {
            return;
        };
        let Some(run) = config.current_run.clone() else {
            self.start_selected(cx);
            return;
        };
        if self.is_pending("stop", &config.id)
            || self.is_pending("start", &config.id)
            || self.is_pending("restart", &config.id)
        {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        let config_id = config.id.clone();
        let operation_key = Self::operation_key("restart", &config.id);
        self.pending.insert(operation_key.clone());
        self.clear_error();
        self.set_notice(format!("正在重启 {}…", config.name), cx);
        cx.notify();
        let stop_id = config.id.clone();
        let run_id = run.id.clone();
        let task = cx
            .background_executor()
            .spawn(async move { client.stop(stop_id, run_id) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.pending.remove(&operation_key);
                match result {
                    Ok(stopped) => {
                        if let Some(cfg) = this
                            .configs
                            .iter_mut()
                            .find(|cfg| cfg.id == stopped.config_id)
                        {
                            cfg.current_run = None;
                        }
                        this.runtime_dashboard
                            .evict_instance(&stopped.config_id, &stopped.id);
                        if this.selected_config_id.as_deref() == Some(config_id.as_str())
                            && this.active_draft_dirty()
                        {
                            this.save_arguments(true, cx);
                        } else {
                            this.start_config(config_id, cx);
                        }
                    }
                    Err(error) => {
                        this.set_error(error, cx);
                        this.refresh_quiet(cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn toggle_watch_selected(&mut self, cx: &mut Context<Self>) {
        let Some(config) = self.selected_config().cloned() else {
            return;
        };
        if self.is_pending("watch", &config.id) {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        let currently_enabled = self
            .reload_states
            .get(&config.id)
            .is_some_and(|s| s.watch_enabled);
        let next_enabled = !currently_enabled;
        let config_id = config.id.clone();
        let config_name = config.name.clone();
        let operation_key = Self::operation_key("watch", &config_id);
        self.pending.insert(operation_key.clone());
        cx.notify();
        let task_cid = config_id.clone();
        let task = cx
            .background_executor()
            .spawn(async move { client.set_watch(&task_cid, next_enabled) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.pending.remove(&operation_key);
                match result {
                    Ok(state) => {
                        this.reload_states.insert(config_id.clone(), state);
                        let msg = if next_enabled {
                            format!("已开启「{config_name}」源码监听自动热重载（编译失败不断服）")
                        } else {
                            format!("已关闭「{config_name}」源码监听")
                        };
                        this.set_notice(msg, cx);
                    }
                    Err(error) => {
                        this.set_error(error, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn hotswap_selected(&mut self, cx: &mut Context<Self>) {
        let Some(config) = self.selected_config().cloned() else {
            return;
        };
        if self.is_pending("hotswap", &config.id)
            || self.is_pending("start", &config.id)
            || self.is_pending("stop", &config.id)
            || self.is_pending("restart", &config.id)
        {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        let config_id = config.id.clone();
        let operation_key = Self::operation_key("hotswap", &config_id);
        self.pending.insert(operation_key.clone());
        self.clear_error();
        cx.notify();
        let task_cid = config_id.clone();
        let task = cx
            .background_executor()
            .spawn(async move { client.hotswap(&task_cid) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.pending.remove(&operation_key);
                match result {
                    Ok(report) => {
                        this.push_notification(NotificationKind::Info, report.message.clone(), cx);
                        this.refresh_quiet(cx);
                        this.load_logs(cx);
                    }
                    Err(error) => {
                        this.set_error(error, cx);
                        this.load_logs(cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn load_runs(&mut self, cx: &mut Context<Self>) {
        let Some(config_id) = self.selected_config_id.clone() else {
            return;
        };
        let Some(client) = self.client.clone() else {
            return;
        };
        self.runs_generation += 1;
        let generation = self.runs_generation;
        self.runs_loading = true;
        let task = cx
            .background_executor()
            .spawn(async move { client.runs(config_id.clone()) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if generation != this.runs_generation {
                    return;
                }
                this.runs_loading = false;
                match result {
                    Ok(runs) => {
                        this.connected = true;
                        this.runs = runs;
                        this.prune_run_history_selection();
                        let mut should_load_logs = false;
                        if let Some((config_id, run_id, stream)) =
                            this.locate_run_after_load.clone()
                            && this.selected_config_id.as_deref() == Some(config_id.as_str())
                        {
                            let located = this
                                .runs
                                .iter()
                                .find(|run| run_id.is_empty() || run.id == run_id)
                                .map(|run| run.id.clone());
                            if let Some(located) = located {
                                this.locate_run_after_load = None;
                                this.selected_run_id = Some(located);
                                this.log_stream = stream;
                                this.clear_logs();
                                should_load_logs = true;
                            }
                        }
                        let selection_is_valid = this
                            .selected_run_id
                            .as_ref()
                            .is_some_and(|id| this.runs.iter().any(|run| &run.id == id));
                        if !selection_is_valid {
                            let current_id = this
                                .selected_config()
                                .and_then(|config| config.current_run.as_ref())
                                .map(|run| run.id.clone());
                            this.selected_run_id = current_id
                                .filter(|id| this.runs.iter().any(|run| &run.id == id))
                                .or_else(|| this.runs.first().map(|run| run.id.clone()));
                            this.clear_logs();
                            should_load_logs = true;
                        }
                        if should_load_logs {
                            this.load_logs(cx);
                        }
                    }
                    Err(error) => {
                        if error.code == "TOOLCHAIN_MISSING" {
                            this.toolchain_alert = Some(ToolchainAlert {
                                config_id: None,
                                env_id: parse_toolchain_missing_env_id(&error.message),
                                message: error.message.clone(),
                            });
                        }
                        this.set_error(error, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn select_run(&mut self, id: String, cx: &mut Context<Self>) {
        self.auto_follow_run = None;
        self.locate_run_after_load = None;
        if self.selected_run_id.as_deref() == Some(id.as_str()) {
            return;
        }
        self.selected_run_id = Some(id);
        self.clear_logs();
        self.load_logs(cx);
        cx.notify();
    }

    fn set_log_stream(&mut self, stream: LogStream, cx: &mut Context<Self>) {
        self.auto_follow_run = None;
        self.locate_run_after_load = None;
        if self.log_stream == stream {
            return;
        }
        self.log_stream = stream;
        self.clear_logs();
        self.load_logs(cx);
        cx.notify();
    }

    fn clear_logs(&mut self) {
        self.log_level_menu_index = None;
        self.logs = None;
        self.logs_subscription = None;
        self.last_log_file_len = None;
        self.logs_loading = false;
        self.logs_quiet_loading = false;
    }

    fn is_following_logs(&self, cx: &App) -> bool {
        self.follow_log_output
            && !self
                .logs
                .as_ref()
                .is_some_and(|console| console.read(cx).is_paused())
    }

    fn toggle_log_follow(&mut self, cx: &mut Context<Self>) {
        if self.is_following_logs(cx) {
            self.follow_log_output = false;
            if let Some(console) = &self.logs {
                console.update(cx, |console, cx| console.set_follow_enabled(false, cx));
            }
            self.save_preferences(cx);
        } else {
            let pref_changed = !self.follow_log_output;
            self.follow_log_output = true;
            if let Some(console) = &self.logs {
                console.update(cx, |console, cx| console.resume_follow(cx));
            }
            if pref_changed {
                self.save_preferences(cx);
            } else {
                cx.notify();
            }
        }
    }

    fn load_logs(&mut self, cx: &mut Context<Self>) {
        self.load_logs_internal(false, cx);
    }

    fn load_logs_quiet(&mut self, cx: &mut Context<Self>) {
        self.load_logs_internal(true, cx);
    }

    fn load_logs_internal(&mut self, quiet: bool, cx: &mut Context<Self>) {
        let Some(run_id) = self.selected_run_id.clone() else {
            self.clear_logs();
            return;
        };
        let Some(client) = self.client.clone() else {
            return;
        };
        self.logs_generation += 1;
        let generation = self.logs_generation;
        let stream = self.log_stream;
        if quiet {
            self.logs_quiet_loading = true;
        } else {
            self.logs_loading = true;
            self.logs_quiet_loading = false;
        }
        let known_len = if quiet && self.logs.is_some() {
            self.last_log_file_len
                .as_ref()
                .filter(|(rid, st, _)| rid == &run_id && *st == stream)
                .map(|(_, _, len)| *len)
        } else {
            None
        };
        let run_id_for_len = run_id.clone();
        let task = cx
            .background_executor()
            .spawn(async move { client.logs_since(run_id, stream, known_len) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if generation != this.logs_generation {
                    return;
                }
                this.logs_loading = false;
                this.logs_quiet_loading = false;
                let was_connected = this.connected;
                let mut changed = !quiet;
                match result {
                    Ok(logs) => {
                        this.connected = true;
                        if let Some(len) = logs.file_len {
                            this.last_log_file_len = Some((run_id_for_len, stream, len));
                        }
                        if logs.unchanged && this.logs.is_some() {
                            if changed || this.connected != was_connected {
                                cx.notify();
                            }
                            return;
                        }
                        let follow = this.follow_log_output;
                        let filter = this.log_level_filter;
                        let smooth_scroll = this.smooth_scroll;
                        if let Some(console) = &this.logs {
                            let console_changed = console.update(cx, |console, cx| {
                                console.set_smooth_scroll(smooth_scroll, cx);
                                console.set_output(logs, filter, follow, cx)
                            });
                            changed |= console_changed;
                        } else {
                            let console = cx
                                .new(|cx| LogConsole::new(logs, filter, follow, smooth_scroll, cx));
                            if this.log_search_open {
                                let query = this.log_search_input.read(cx).text();
                                let case_sensitive = this.log_search_case_sensitive;
                                if !query.is_empty() {
                                    console.update(cx, |c, cx| {
                                        c.set_search(query, case_sensitive, false, cx);
                                    });
                                }
                            }
                            this.logs_subscription = Some(cx.subscribe(
                                &console,
                                |this, console, _: &LogFollowChanged, cx| {
                                    if console.read(cx).take_resume_preference_request()
                                        && !this.follow_log_output
                                    {
                                        this.follow_log_output = true;
                                        this.save_preferences(cx);
                                    } else {
                                        cx.notify();
                                    }
                                },
                            ));
                            this.logs = Some(console);
                            changed = true;
                        }
                    }
                    Err(error) => {
                        if !quiet {
                            this.clear_logs();
                            this.set_error(error, cx);
                            changed = true;
                        }
                    }
                }
                if changed || this.connected != was_connected {
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn copy_text(&mut self, text: String, notice: &'static str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.set_notice(notice, cx);
    }

    fn display_target_name(&self, config: &Config, project_name: &str) -> String {
        let prefix = format!("{project_name} / ");
        if let Some(stripped) = config.name.strip_prefix(&prefix)
            && !stripped.is_empty()
        {
            stripped.to_string()
        } else if config.name == project_name && !config.bin.is_empty() {
            config.bin.clone()
        } else {
            config.name.clone()
        }
    }

    fn header_breadcrumb(&self) -> Option<(String, String)> {
        if self.sidebar_tab == SidebarTab::Stacks && self.selected_config_id.is_none() {
            let stack = self
                .stacks_ui
                .selected_stack_id
                .as_deref()
                .and_then(|id| self.stacks_ui.stacks.iter().find(|s| s.id == id))?;
            return Some(("服务编排".to_string(), stack.name.clone()));
        }
        let config = self.selected_config()?;
        let project = self
            .projects
            .iter()
            .find(|project| project.id == config.project_id)?;
        let group = self
            .groups
            .iter()
            .find(|group| group.projects.iter().any(|member| member.id == project.id))
            .map(|group| group.name.clone());
        let target_name = self.display_target_name(config, &project.name);
        if target_name == project.name {
            return Some(match group {
                Some(group_name) => (group_name, project.name.clone()),
                None => (String::new(), project.name.clone()),
            });
        }
        let left = match group {
            Some(group_name) => format!("{group_name} / {}", project.name),
            None => project.name.clone(),
        };
        Some((left, target_name))
    }

    fn render_header(&self, window: &Window, cx: &mut Context<Self>) -> gpui::Div {
        let c = palette();
        let running = self.runtime_trigger_count();
        let breadcrumb = self.header_breadcrumb();
        let syncing = self.list_loading || self.restarting_backend;
        let abnormal_daemon = if !self.connected {
            Some((c.danger, "守护未连接"))
        } else if syncing {
            Some((c.warning, "同步中…"))
        } else {
            None
        };
        let is_dark = c.mode == ThemeMode::Dark;
        let next_theme = self
            .appearance
            .theme
            .toggled_mode_pair_for(ThemeId::QuakerDark);
        let theme_tip = format!("切换明暗外观（→ {}）", theme_definition(next_theme).name);
        let sidebar_collapsed = self.sidebar_collapsed;
        let show_custom_controls = crate::gui::shell::uses_custom_window_controls(window);
        let p = perch_ui::theme::palette();

        div()
            .h(ui_length(44.))
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .pl_3p5()
            .pr(ui_length(if show_custom_controls { 10. } else { 18. }))
            .gap_3()
            .border_b_1()
            .border_color(rgb(c.border_subtle))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .items_center()
                    .gap_2p5()
                    .child(self.render_sidebar_toggle_button(cx))
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .items_center()
                            .gap_2p5()
                            .window_control_area(WindowControlArea::Drag)
                            .on_mouse_down(MouseButton::Left, |ev: &MouseDownEvent, window, _| {
                                crate::gui::shell::handle_custom_titlebar_mouse_down(ev, window);
                            })
                            .when_some(abnormal_daemon, |row, (dot_c, status_txt)| {
                                row.child(
                                    div()
                                        .px_2()
                                        .py(px(2.))
                                        .rounded(ui_length(6.))
                                        .bg(with_opacity(dot_c, 0.12))
                                        .border_1()
                                        .border_color(with_opacity(dot_c, 0.28))
                                        .flex()
                                        .items_center()
                                        .gap_1p5()
                                        .child(pulse_dot("top-chrome-daemon-dot", dot_c, syncing, 6.))
                                        .child(
                                            div()
                                                .text_size(ui_length(11.))
                                                .font_weight(gpui::FontWeight::MEDIUM)
                                                .text_color(rgb(dot_c))
                                                .whitespace_nowrap()
                                                .child(status_txt),
                                        ),
                                )
                            })
                            .child({
                                let crumb_key = SharedString::from(format!(
                                    "header-crumb-{}-{}-{:?}",
                                    self.selected_config_id.as_deref().unwrap_or("none"),
                                    self.stacks_ui
                                        .selected_stack_id
                                        .as_deref()
                                        .unwrap_or("none"),
                                    self.sidebar_tab
                                ));
                                animated_enter(crumb_key, DURATION_FAST, ease_out_cubic, move |delta| {
                                    div()
                                        .opacity(delta)
                                        .min_w_0()
                                        .flex()
                                        .items_center()
                                        .when_some(
                                            breadcrumb.clone(),
                                            |container, (context_path, target_name)| {
                                                container.child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .gap_1p5()
                                                        .min_w_0()
                                                        .when(!context_path.is_empty(), |row| {
                                                            row.child(
                                                                div()
                                                                    .text_size(ui_length(12.))
                                                                    .text_color(rgb(c.muted))
                                                                    .truncate()
                                                                    .child(context_path.clone()),
                                                            )
                                                        })
                                                        .when(
                                                            !context_path.is_empty()
                                                                && !target_name.is_empty(),
                                                            |row| {
                                                                row.child(svg_icon(
                                                                    "icons/chevron-right.svg",
                                                                    11.,
                                                                    c.subtle_text,
                                                                ))
                                                            },
                                                        )
                                                        .when(!target_name.is_empty(), |row| {
                                                            row.child(
                                                                div()
                                                                    .text_size(ui_length(12.))
                                                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                                                    .text_color(rgb(c.text))
                                                                    .truncate()
                                                                    .child(target_name),
                                                            )
                                                        }),
                                                )
                                            },
                                        )
                                        .when(breadcrumb.is_none(), |container| {
                                            container.child(
                                                div()
                                                    .text_size(ui_length(12.))
                                                    .font_weight(gpui::FontWeight::MEDIUM)
                                                    .text_color(rgb(c.muted))
                                                    .whitespace_nowrap()
                                                    .child("多语言服务工作台"),
                                            )
                                        })
                                        .into_any_element()
                                })
                            }),
                    ),
            )
            .child({
                if running > 0 {
                    self.last_running_count.set(running);
                }
                let update_badge = self.header_update_badge();
                let has_update_badge = update_badge.is_some();
                if let Some(active) = update_badge.clone() {
                    *self.last_header_update_badge.borrow_mut() = Some(active);
                }
                let shown_update_badge =
                    update_badge.or_else(|| self.last_header_update_badge.borrow().clone());
                let update_trigger = shown_update_badge.map(|badge| {
                    self.render_header_update_trigger(badge, cx)
                        .into_any_element()
                });
                let update_slot = Rc::new(std::cell::RefCell::new(update_trigger));
                let env_badge = (!self.settings_open)
                    .then(|| self.header_env_badge())
                    .flatten();
                let has_env_badge = env_badge.is_some();
                if let Some(active) = env_badge.clone() {
                    *self.last_header_env_badge.borrow_mut() = Some(active);
                }
                let shown_env_badge =
                    env_badge.or_else(|| self.last_header_env_badge.borrow().clone());
                let env_trigger = shown_env_badge
                    .map(|label| self.render_header_env_trigger(label, cx).into_any_element());
                let env_slot = Rc::new(std::cell::RefCell::new(env_trigger));
                let search_tip = if cfg!(target_os = "macos") {
                    "搜索项目与服务 (⌘K)"
                } else {
                    "搜索项目与服务 (Ctrl+K)"
                };
                div()
                    .flex()
                    .items_center()
                    .gap(ui_length(6.))
                    .flex_none()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .child(animated_bool(
                        "header-env-trigger-anim",
                        has_env_badge,
                        DURATION_FAST,
                        ease_out_cubic,
                        move |t| {
                            if t <= 0.001 && !has_env_badge {
                                return div().flex_none().into_any_element();
                            }
                            let inner = env_slot
                                .borrow_mut()
                                .take()
                                .unwrap_or_else(|| div().into_any_element());
                            div()
                                .flex_none()
                                .opacity(t)
                                .mr(lerp_px(-6., 0., t))
                                .child(inner)
                                .into_any_element()
                        },
                    ))
                    .child(self.render_runtime_trigger(running, cx))
                    .child(animated_bool(
                        "header-update-trigger-anim",
                        has_update_badge,
                        DURATION_FAST,
                        ease_out_cubic,
                        move |t| {
                            if t <= 0.001 && !has_update_badge {
                                return div().flex_none().into_any_element();
                            }
                            let inner = update_slot
                                .borrow_mut()
                                .take()
                                .unwrap_or_else(|| div().into_any_element());
                            div()
                                .flex_none()
                                .opacity(t)
                                .mr(lerp_px(-6., 0., t))
                                .child(inner)
                                .into_any_element()
                        },
                    ))
                    .when(sidebar_collapsed, |row| {
                        // Only show Search trigger in top chrome when sidebar is collapsed to 58px Slim Rail
                        row.child(topbar_search_trigger(
                            "top-chrome-search-pill",
                            &p,
                            "搜索…",
                            Some("K"),
                            true,
                            Some(search_tip.into()),
                            cx.listener(|this, _, window, cx| {
                                if this.sidebar_collapsed {
                                    this.toggle_sidebar(cx);
                                }
                                let focus = this.filter_input.read(cx).focus_handle(cx);
                                window.focus(&focus, cx);
                                cx.notify();
                            }),
                        ))
                    })
                    .child(topbar_icon_button(
                        "top-chrome-theme-toggle",
                        &p,
                        if is_dark {
                            IconName::Sun
                        } else {
                            IconName::Moon
                        },
                        Some(theme_tip.into()),
                        false,
                        cx.listener(move |this, _, _, cx| {
                            this.apply_theme(next_theme, cx);
                        }),
                    ))
                    .child(self.render_notification_button(cx))
                    .when(show_custom_controls, |row| {
                        row.child(topbar_window_controls_divider(&p))
                            .child(self.render_window_controls(window, cx))
                    })
            })
    }

    fn render_header_env_trigger(&self, label: String, cx: &mut Context<Self>) -> impl IntoElement {
        let c = palette();
        let on_click = Rc::new(cx.listener(|this, _, window, cx| {
            this.open_environments_settings(None, window, cx);
        }));
        let on_key = Rc::new(cx.listener(|this, event: &KeyDownEvent, window, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                this.open_environments_settings(None, window, cx);
                cx.stop_propagation();
            }
        }));
        with_focus_visible(move |show_focus| {
            let on_click = Rc::clone(&on_click);
            let on_key = Rc::clone(&on_key);
            div()
                .id("header-env-trigger")
                .tab_index(0)
                .h(ui_length(28.))
                .px_2p5()
                .flex()
                .items_center()
                .gap_1p5()
                .rounded(ui_length(8.))
                .bg(with_opacity(c.accent, 0.14))
                .border_1()
                .border_color(with_opacity(c.accent, 0.35))
                .when(show_focus, |el| {
                    el.focus(move |style| style.border_color(rgb(c.accent)))
                })
                .cursor_pointer()
                .hover(move |style| {
                    style
                        .bg(with_opacity(c.accent, 0.22))
                        .border_color(with_opacity(c.accent, 0.55))
                })
                .active(|style| style.opacity(0.84))
                .on_click(move |event, window, cx| on_click(event, window, cx))
                .on_key_down(move |event, window, cx| on_key(event, window, cx))
                .child(spinning_icon(
                    "header-env-spin",
                    true,
                    "icons/refresh.svg",
                    12.,
                    c.accent,
                ))
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(rgb(c.text))
                        .whitespace_nowrap()
                        .child(label.clone()),
                )
                .into_any_element()
        })
    }

    fn render_header_update_trigger(
        &self,
        badge: UpdateBadgeState,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let c = palette();
        let on_click = Rc::new(cx.listener(|this, _, window, cx| {
            this.open_updates_settings(window, cx);
        }));
        let on_key = Rc::new(cx.listener(|this, event: &KeyDownEvent, window, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                this.open_updates_settings(window, cx);
                cx.stop_propagation();
            }
        }));
        let (bg, border, hover_bg, hover_border, text_color, dot_or_icon) = match badge {
            UpdateBadgeState::ReadyToRestart { version } => (
                with_opacity(c.success, 0.14),
                with_opacity(c.success, 0.35),
                with_opacity(c.success, 0.22),
                with_opacity(c.success, 0.55),
                c.success_bright,
                (
                    pulse_dot("header-update-ready-dot", c.success_bright, true, 6.)
                        .into_any_element(),
                    format!("待重启 {version}"),
                ),
            ),
            UpdateBadgeState::InProgress { label } => (
                with_opacity(c.accent, 0.14),
                with_opacity(c.accent, 0.35),
                with_opacity(c.accent, 0.22),
                with_opacity(c.accent, 0.55),
                c.text,
                (
                    spinning_icon(
                        "header-update-spin",
                        true,
                        "icons/refresh.svg",
                        12.,
                        c.accent,
                    )
                    .into_any_element(),
                    label,
                ),
            ),
            UpdateBadgeState::Available { version } => (
                with_opacity(c.accent, 0.14),
                with_opacity(c.accent, 0.35),
                with_opacity(c.accent, 0.22),
                with_opacity(c.accent, 0.55),
                c.text,
                (
                    pulse_dot("header-update-dot", c.accent, false, 6.).into_any_element(),
                    format!("新版本 {version}"),
                ),
            ),
        };
        let (indicator, label) = dot_or_icon;
        let indicator_slot = Rc::new(std::cell::RefCell::new(Some(indicator)));

        with_focus_visible(move |show_focus| {
            let on_click = Rc::clone(&on_click);
            let on_key = Rc::clone(&on_key);
            let indicator = indicator_slot
                .borrow_mut()
                .take()
                .unwrap_or_else(|| div().into_any_element());
            div()
                .id("header-update-trigger")
                .tab_index(0)
                .h(ui_length(28.))
                .px_2p5()
                .flex()
                .items_center()
                .gap_1p5()
                .rounded(ui_length(8.))
                .bg(bg)
                .border_1()
                .border_color(border)
                .when(show_focus, |el| {
                    el.focus(move |style| style.border_color(rgb(c.accent)))
                })
                .cursor_pointer()
                .hover(move |style| style.bg(hover_bg).border_color(hover_border))
                .active(|style| style.opacity(0.84))
                .on_click(move |event, window, cx| on_click(event, window, cx))
                .on_key_down(move |event, window, cx| on_key(event, window, cx))
                .child(indicator)
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(rgb(text_color))
                        .whitespace_nowrap()
                        .child(label.clone()),
                )
                .into_any_element()
        })
    }

    fn render_update_prompt(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let current_prompt = self.active_update_prompt();
        let visible = self.update_ui.prompt_open
            && current_prompt.is_some()
            && !self.settings_open
            && !self.notifications_open
            && !self.runtime_dashboard.is_open()
            && !self.params_modal_open
            && !self.detail_info_open
            && self.close_prompt.is_none()
            && self.remove_confirmation.is_none()
            && self.project_deletion.is_none()
            && self.stacks_ui.editor_modal.is_none()
            && self.stacks_ui.delete_modal.is_none()
            && self.run_deletion.is_none();
        if let Some(prompt) = current_prompt.clone() {
            *self.update_ui.last_prompt_content.borrow_mut() = Some(prompt);
        }
        let prompt = current_prompt.or_else(|| self.update_ui.last_prompt_content.borrow().clone());
        let on_dismiss = Rc::new(cx.listener(|this, _, _, cx| {
            this.dismiss_update_prompt(cx);
        }));
        let on_skip = Rc::new(cx.listener(|this, _, _, cx| {
            this.skip_current_update_version(cx);
        }));
        let on_install = Rc::new(cx.listener(|this, _, window, cx| {
            this.open_updates_settings(window, cx);
            this.install_update(cx);
        }));
        let on_restart = Rc::new(cx.listener(|this, _, window, cx| {
            this.restart_for_update(window, cx);
        }));
        let on_open_releases = Rc::new(cx.listener(|this, _, _, cx| {
            this.dismiss_update_prompt(cx);
            cx.open_url(crate::update::RELEASES_PAGE);
        }));

        let c = palette();
        animated_presence(
            "update-prompt-presence",
            visible,
            DURATION_STANDARD,
            DURATION_FAST,
            move |progress, is_open| {
                let Some(prompt) = prompt.clone() else {
                    return div().into_any_element();
                };
                let on_dismiss = Rc::clone(&on_dismiss);
                let on_skip = Rc::clone(&on_skip);
                let on_install = Rc::clone(&on_install);
                let on_restart = Rc::clone(&on_restart);
                let on_open_releases = Rc::clone(&on_open_releases);
                let accent = if prompt.ready_to_restart {
                    c.success_bright
                } else {
                    c.accent
                };
                let title = if prompt.ready_to_restart {
                    format!("Quaker {} 已就绪", prompt.version)
                } else {
                    format!("发现新版本 Quaker {}", prompt.version)
                };
                let detail = if prompt.ready_to_restart {
                    format!(
                        "新版本已完成安装与校验。立即重启即可切换到 {}，托管中的服务会继续运行。",
                        prompt.version
                    )
                } else if prompt.can_install_in_app {
                    format!(
                        "当前运行 {}，可在应用内直接下载、校验并安装新版本。",
                        prompt.current_version
                    )
                } else {
                    format!(
                        "当前运行 {}，请前往 GitHub Releases 下载对应平台的安装包。",
                        prompt.current_version
                    )
                };
                let dismiss_btn_click = Rc::clone(&on_dismiss);
                let later_btn_click = Rc::clone(&on_dismiss);

                div()
                    .id("update-prompt-card")
                    .absolute()
                    .top(lerp_px(38., 48., progress))
                    .right(ui_length(12.))
                    .w(ui_length(360.))
                    .max_w(gpui::relative(0.9))
                    .opacity(progress)
                    .p_4()
                    .rounded_lg()
                    .border_1()
                    .border_color(rgb(c.border))
                    .bg(rgb(c.panel))
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .when(is_open, |card| {
                        card.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    })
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
                                            .bg(with_opacity(accent, 0.16))
                                            .border_1()
                                            .border_color(with_opacity(accent, 0.35))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(svg_icon("icons/refresh.svg", 13., accent)),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_sm()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(rgb(c.text))
                                            .truncate()
                                            .child(title),
                                    ),
                            )
                            .child(icon_button(
                                "dismiss-update-prompt",
                                "icons/x.svg",
                                "关闭提示",
                                is_open,
                                move |event, window, cx| dismiss_btn_click(event, window, cx),
                            )),
                    )
                    .child(div().text_xs().text_color(rgb(c.muted)).child(detail))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(if !prompt.ready_to_restart {
                                let skip_click = Rc::clone(&on_skip);
                                with_focus_visible(move |show_focus| {
                                    let skip_click = Rc::clone(&skip_click);
                                    div()
                                        .id("skip-update-version")
                                        .when(is_open, |el| {
                                            el.tab_index(0)
                                                .when(show_focus, |el| {
                                                    el.focus(move |style| {
                                                        style.border_1().border_color(rgb(c.accent))
                                                    })
                                                })
                                                .cursor_pointer()
                                                .hover(move |style| {
                                                    style.bg(rgb(c.hover)).text_color(rgb(c.text))
                                                })
                                                .active(|style| style.opacity(0.8))
                                                .on_click(move |event, window, cx| {
                                                    skip_click(event, window, cx)
                                                })
                                        })
                                        .px_2()
                                        .py_1()
                                        .rounded_sm()
                                        .text_xs()
                                        .text_color(rgb(c.muted))
                                        .child("忽略此版本")
                                        .into_any_element()
                                })
                                .into_any_element()
                            } else {
                                div().into_any_element()
                            })
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(secondary_button(
                                        "later-update-prompt",
                                        None,
                                        if prompt.ready_to_restart {
                                            "稍后重启"
                                        } else {
                                            "稍后提醒"
                                        }
                                        .into(),
                                        is_open,
                                        move |event, window, cx| later_btn_click(event, window, cx),
                                    ))
                                    .child(if prompt.ready_to_restart {
                                        primary_button(
                                            "restart-update-prompt",
                                            Some("icons/refresh.svg"),
                                            "立即重启".into(),
                                            is_open,
                                            move |event, window, cx| on_restart(event, window, cx),
                                        )
                                        .into_any_element()
                                    } else if prompt.can_install_in_app {
                                        primary_button(
                                            "install-update-prompt",
                                            None,
                                            "立即更新".into(),
                                            is_open,
                                            move |event, window, cx| on_install(event, window, cx),
                                        )
                                        .into_any_element()
                                    } else {
                                        primary_button(
                                            "open-releases-prompt",
                                            None,
                                            "前往下载".into(),
                                            is_open,
                                            move |event, window, cx| {
                                                on_open_releases(event, window, cx)
                                            },
                                        )
                                        .into_any_element()
                                    }),
                            ),
                    )
                    .into_any_element()
            },
        )
    }

    fn render_sidebar_toggle_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let c = palette();
        let expanded = !self.sidebar_collapsed;
        let icon_color = if expanded { c.text } else { c.muted };
        let tooltip = if expanded {
            "收起侧边栏"
        } else {
            "展开侧边栏"
        };
        let on_click = Rc::new(cx.listener(|this, _, _, cx| {
            this.toggle_sidebar(cx);
        }));
        animated_bool(
            "sidebar-toggle-btn-anim",
            expanded,
            DURATION_FAST,
            ease_out_cubic,
            move |t| {
                let on_click = Rc::clone(&on_click);
                let bg = lerp_color(hsla(0., 0., 0., 0.), with_opacity(c.hover, 0.55), t);
                with_focus_visible(move |show_focus| {
                    div()
                        .id("toggle-sidebar")
                        .tab_index(0)
                        .when(show_focus, |el| {
                            el.focus(move |style| style.border_1().border_color(rgb(c.accent)))
                        })
                        .h(ui_length(26.))
                        .w(ui_length(26.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_md()
                        .cursor_pointer()
                        .bg(bg)
                        .tooltip(text_tooltip(tooltip))
                        .hover(move |style| style.bg(rgb(c.hover)))
                        .active(|style| style.opacity(0.8))
                        .on_click(move |event, window, cx| on_click(event, window, cx))
                        .child(svg_icon("icons/panel-left.svg", 14., icon_color))
                        .into_any_element()
                })
                .into_any_element()
            },
        )
    }

    fn render_window_controls(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = perch_ui::theme::palette();
        window_controls(
            &p,
            WindowChromeTone::Standard,
            WindowChromeLabels::ZH,
            window.is_window_active(),
            window.is_maximized() || window.is_fullscreen(),
            cx.listener(|this, _, window, cx| this.request_window_close(window, cx)),
        )
    }

    fn render_notification_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let c = palette();
        let unread = self.unread_notifications;
        let next_notification_id = self.next_notification_id;
        let notifications_open = self.notifications_open;
        let unread_kind = self.highest_unread_notification_kind();
        let unread_color = unread_kind.map(NotificationKind::color);
        let badge_fg = match unread_kind {
            Some(NotificationKind::Error) => c.on_danger,
            _ => c.on_accent,
        };
        let icon_color = if notifications_open { c.text } else { c.muted };
        let unread_label = (unread > 0).then(|| {
            if unread <= 9 {
                unread.to_string()
            } else {
                "9+".to_string()
            }
        });
        let on_click = Rc::new(cx.listener(|this, _, _, cx| {
            let next = !this.notifications_open;
            this.close_overlays();
            this.notifications_open = next;
            if this.notifications_open {
                this.unread_notifications = 0;
                this.dismiss_all_toasts(cx);
            }
            cx.notify();
        }));
        animated_bool(
            "notifications-toggle-anim",
            notifications_open,
            DURATION_FAST,
            ease_out_cubic,
            move |t| {
                let on_click = Rc::clone(&on_click);
                let unread_label = unread_label.clone();
                let bg = lerp_color(rgb(c.surface), rgb(c.elevated), t);
                let border = lerp_color(rgb(c.border_subtle), rgb(c.accent), t);
                with_focus_visible(move |show_focus| {
                    div()
                        .id("notifications-toggle")
                        .tab_index(0)
                        .when(show_focus, |el| {
                            el.focus(move |style| style.border_1().border_color(rgb(c.accent)))
                        })
                        .relative()
                        .w(ui_length(28.))
                        .h(ui_length(28.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(ui_length(8.))
                        .border_1()
                        .border_color(border)
                        .cursor_pointer()
                        .bg(bg)
                        .tooltip(text_tooltip("通知历史"))
                        .hover(move |style| style.bg(rgb(c.elevated)).border_color(rgb(c.border)))
                        .active(|style| style.opacity(0.8))
                        .on_click(move |event, window, cx| on_click(event, window, cx))
                        .child(attention_icon(
                            "notifications-bell-icon",
                            next_notification_id,
                            unread > 0 && !notifications_open,
                            "icons/bell.svg",
                            13.5,
                            icon_color,
                        ))
                        .when_some(unread_label, |container, label| {
                            container.child(
                                div()
                                    .absolute()
                                    .top(px(1.))
                                    .right(px(1.))
                                    .min_w(ui_length(14.))
                                    .h(ui_length(14.))
                                    .px_1()
                                    .rounded(ui_length(6.))
                                    .bg(rgb(unread_color.unwrap_or(c.danger)))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(ui_length(8.5))
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(rgb(badge_fg))
                                    .child(label),
                            )
                        })
                        .into_any_element()
                })
                .into_any_element()
            },
        )
    }

    fn render_notification_toasts(&self, cx: &mut Context<Self>) -> gpui::Div {
        let c = palette();
        div()
            .absolute()
            .bottom_9()
            .right_4()
            .flex()
            .flex_col()
            .items_end()
            .gap_2()
            .children(self.visible_toasts.iter().map(|entry| {
                let id = entry.notification.id;
                let kind = entry.notification.kind;
                let color = kind.color();
                let message = entry.notification.message.clone();
                let open = entry.open;
                let active = Rc::clone(&entry.active);
                let on_dismiss = Rc::new(cx.listener(move |this, _, _, cx| {
                    this.dismiss_toast(id, cx);
                }));

                animated_presence(
                    ("notification-toast-presence", id),
                    open,
                    DURATION_STANDARD,
                    DURATION_FAST,
                    move |progress, is_open| {
                        let on_dismiss = Rc::clone(&on_dismiss);
                        let message = message.clone();
                        div()
                            .id(("notification-toast", id))
                            .w(ui_length(340.))
                            .max_w(gpui::relative(0.9))
                            .opacity(progress)
                            .mt(lerp_px(10., 0., progress))
                            .flex()
                            .items_start()
                            .gap_2p5()
                            .p_3()
                            .rounded_lg()
                            .border_1()
                            .border_color(rgb(c.border))
                            .bg(rgb(c.panel))
                            .shadow_lg()
                            .when(is_open, |card| {
                                card.occlude().on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation()
                                })
                            })
                            .child(
                                div()
                                    .w(ui_length(24.))
                                    .h(ui_length(24.))
                                    .flex_none()
                                    .rounded_md()
                                    .bg(with_opacity(color, 0.14))
                                    .border_1()
                                    .border_color(with_opacity(color, 0.30))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(svg_icon(kind.icon_path(), 13., color)),
                            )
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
                                            .child(
                                                div()
                                                    .w(ui_length(6.))
                                                    .h(ui_length(6.))
                                                    .rounded_full()
                                                    .bg(rgb(color)),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                                    .text_color(rgb(c.text))
                                                    .child(kind.label()),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .id(("toast-message", id))
                                            .max_h(ui_length(84.))
                                            .overflow_y_scroll()
                                            .text_xs()
                                            .text_color(rgb(c.muted))
                                            .child(message),
                                    ),
                            )
                            .child(icon_button(
                                ("dismiss-toast", id),
                                "icons/x.svg",
                                "关闭提示",
                                is_open,
                                move |event, window, cx| on_dismiss(event, window, cx),
                            ))
                            .into_any_element()
                    },
                )
                .track_active(active)
            }))
    }

    fn render_notifications(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let c = palette();
        let notifications = self.notifications.clone();
        let has_transport_error = self.error.as_ref().is_some_and(|error| error.transport);
        let list_loading = self.list_loading;
        let on_clear = Rc::new(cx.listener(|this, _, _, cx| {
            this.notifications.clear();
            this.unread_notifications = 0;
            cx.notify();
        }));
        let on_close = Rc::new(cx.listener(|this, _, _, cx| {
            this.notifications_open = false;
            cx.notify();
        }));
        let on_reconnect = Rc::new(cx.listener(|this, _, _, cx| this.refresh(cx)));

        animated_presence(
            "notifications-presence",
            self.notifications_open,
            DURATION_STANDARD,
            DURATION_FAST,
            move |progress, is_open| {
                let on_clear = Rc::clone(&on_clear);
                let on_close = Rc::clone(&on_close);
                let on_reconnect = Rc::clone(&on_reconnect);
                let notifications = notifications.clone();

                div()
                    .id("notification-card")
                    .absolute()
                    .top(lerp_px(36., 48., progress))
                    .right(ui_length(12.))
                    .w(ui_length(400.))
                    .max_w(gpui::relative(0.9))
                    .opacity(progress)
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .rounded_lg()
                    .border_1()
                    .border_color(rgb(c.border))
                    .bg(rgb(c.panel))
                    .shadow_lg()
                    .when(is_open, |card| {
                        card.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    })
                    .child(
                        div()
                            .h(ui_length(44.))
                            .px_3p5()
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
                                    .gap_2()
                                    .child(
                                        div()
                                            .w(ui_length(24.))
                                            .h(ui_length(24.))
                                            .flex_none()
                                            .rounded_md()
                                            .bg(with_opacity(c.accent, 0.14))
                                            .border_1()
                                            .border_color(with_opacity(c.accent, 0.28))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(svg_icon("icons/bell.svg", 13., c.accent)),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(rgb(c.text))
                                            .child("通知历史"),
                                    )
                                    .child(
                                        div()
                                            .px_1p5()
                                            .py_0p5()
                                            .rounded_full()
                                            .bg(rgb(c.surface))
                                            .border_1()
                                            .border_color(rgb(c.border_subtle))
                                            .text_xs()
                                            .text_color(rgb(c.muted))
                                            .child(format!("{}", notifications.len())),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .child(secondary_button(
                                        "clear-notifications",
                                        None,
                                        "清空".into(),
                                        is_open && !notifications.is_empty(),
                                        move |event, window, cx| on_clear(event, window, cx),
                                    ))
                                    .child(icon_button(
                                        "close-notifications",
                                        "icons/x.svg",
                                        "关闭通知",
                                        is_open,
                                        move |event, window, cx| on_close(event, window, cx),
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .id("notification-list")
                            .max_h(ui_length(340.))
                            .overflow_y_scroll()
                            .p_2p5()
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .when(notifications.is_empty(), |container| {
                                container.child(animated_enter(
                                    "notification-empty-enter",
                                    DURATION_FAST,
                                    ease_out_cubic,
                                    move |delta| {
                                        div()
                                            .opacity(delta)
                                            .py_6()
                                            .px_4()
                                            .flex()
                                            .flex_col()
                                            .items_center()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .w(ui_length(28.))
                                                    .h(ui_length(28.))
                                                    .rounded_md()
                                                    .bg(rgb(c.surface))
                                                    .border_1()
                                                    .border_color(rgb(c.border_subtle))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .child(svg_icon(
                                                        "icons/bell.svg",
                                                        14.,
                                                        c.subtle_text,
                                                    )),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_weight(gpui::FontWeight::MEDIUM)
                                                    .text_color(rgb(c.muted))
                                                    .child("暂无通知记录"),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(rgb(c.subtle_text))
                                                    .child("操作反馈与状态提醒会显示在这里"),
                                            )
                                            .into_any_element()
                                    },
                                ))
                            })
                            .children(notifications.into_iter().rev().map(|notification| {
                                let kind = notification.kind;
                                let color = kind.color();
                                let icon_path = kind.icon_path();
                                let message = notification.message.clone();
                                animated_enter(
                                    ("notification-enter", notification.id),
                                    DURATION_FAST,
                                    ease_out_cubic,
                                    move |delta| {
                                        div()
                                            .id(("notification", notification.id))
                                            .opacity(delta)
                                            .mt(lerp_px(-4., 0., delta))
                                            .flex()
                                            .items_start()
                                            .gap_2p5()
                                            .p_2p5()
                                            .rounded_md()
                                            .bg(rgb(c.surface))
                                            .border_1()
                                            .border_color(rgb(c.border_subtle))
                                            .child(
                                                div()
                                                    .w(ui_length(22.))
                                                    .h(ui_length(22.))
                                                    .flex_none()
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .rounded_md()
                                                    .bg(with_opacity(color, 0.14))
                                                    .border_1()
                                                    .border_color(with_opacity(color, 0.28))
                                                    .child(svg_icon(icon_path, 12., color)),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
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
                                                                    .w(ui_length(5.))
                                                                    .h(ui_length(5.))
                                                                    .rounded_full()
                                                                    .bg(rgb(color)),
                                                            )
                                                            .child(
                                                                div()
                                                                    .text_xs()
                                                                    .font_weight(
                                                                        gpui::FontWeight::MEDIUM,
                                                                    )
                                                                    .text_color(rgb(c.muted))
                                                                    .child(kind.label()),
                                                            ),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .text_color(rgb(c.text))
                                                            .child(message.clone()),
                                                    ),
                                            )
                                            .into_any_element()
                                    },
                                )
                            })),
                    )
                    .when(has_transport_error, |container| {
                        container.child(
                            div()
                                .px_3()
                                .py_2p5()
                                .border_t_1()
                                .border_color(rgb(c.border_subtle))
                                .flex()
                                .justify_end()
                                .child(primary_button(
                                    "notification-reconnect",
                                    Some("icons/refresh.svg"),
                                    "重连后台".into(),
                                    is_open && !list_loading,
                                    move |event, window, cx| on_reconnect(event, window, cx),
                                )),
                        )
                    })
                    .into_any_element()
            },
        )
    }

    fn render_slim_sidebar(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
        width: Pixels,
    ) -> gpui::Div {
        let c = palette();
        let (cap_bg, _, cap_bar, _) = c.nav_capsule_colors();
        let is_stacks_tab = self.sidebar_tab == SidebarTab::Stacks;
        let active_stacks = self
            .stacks_ui
            .stacks
            .iter()
            .filter(|s| self.stack_active_count(s) > 0)
            .count();
        let has_alert = self.env_nav_dot().is_some() || self.header_update_badge().is_some();

        // Build ordered project list matching the expanded tree (grouped projects -> ungrouped)
        let mut ordered_projects: Vec<&Project> = Vec::with_capacity(self.projects.len());
        let mut seen_ids: HashSet<&str> = HashSet::with_capacity(self.projects.len());
        for grp in &self.groups {
            for member in &grp.projects {
                if let Some(proj) = self.projects.iter().find(|p| p.id == member.id)
                    && seen_ids.insert(proj.id.as_str())
                {
                    ordered_projects.push(proj);
                }
            }
        }
        for proj in self.ungrouped_projects() {
            if seen_ids.insert(proj.id.as_str()) {
                ordered_projects.push(proj);
            }
        }

        let projects_tip = format!("项目树（{} 个项目）", self.projects.len());
        let stacks_tip = format!("服务编排（{} 个编排组）", self.stacks_ui.stacks.len());
        let macos_traffic_inset = crate::gui::shell::macos_traffic_light_inset_active(
            cfg!(target_os = "macos"),
            window.is_fullscreen(),
        );

        div()
            .w(width)
            .h_full()
            .flex_none()
            .when(!macos_traffic_inset, |d| d.pt_3())
            .pb_3()
            .px_1p5()
            .rounded_tl(self.window_inner_corners.top_left)
            .rounded_bl(self.window_inner_corners.bottom_left)
            .border_r_1()
            .border_color(rgb(c.border_subtle))
            .flex()
            .flex_col()
            .items_center()
            .justify_between()
            .child(
                // Top: macOS Traffic-Light Header Clearance (if active) + 3-Plate Brand Logo + Mode Switch Icons
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_2()
                    .when(macos_traffic_inset, |col| {
                        col.child(
                            div()
                                .id("slim-macos-traffic-drag")
                                .w_full()
                                .h(ui_length(44.))
                                .min_h(px(crate::gui::MACOS_HEADER_MIN_HEIGHT))
                                .flex_none()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    |ev: &MouseDownEvent, window, _| {
                                        crate::gui::shell::handle_custom_titlebar_mouse_down(
                                            ev, window,
                                        );
                                    },
                                ),
                        )
                    })
                    .child(
                        div()
                            .id("slim-rail-brand-expand")
                            .w(ui_length(38.))
                            .h(ui_length(38.))
                            .rounded(ui_length(11.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .tooltip(text_tooltip("展开完整项目树侧栏 (Ctrl+B)"))
                            .hover(move |style| style.bg(rgb(c.surface)))
                            .active(|style| style.opacity(0.85))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_sidebar(cx);
                            }))
                            .child(
                                img(ImageSource::Resource(Resource::Embedded(
                                    APP_ICON_PATH.into(),
                                )))
                                .w(ui_length(30.))
                                .h(ui_length(30.))
                                .flex_none(),
                            ),
                    )
                    .child(div().w(ui_length(26.)).h(px(1.)).bg(rgb(c.border_subtle)))
                    .child(vertical_nav_bar(
                        "slim-mode-nav",
                        usize::from(is_stacks_tab),
                        vec![
                            div()
                                .id("slim-mode-projects")
                                .w(ui_length(40.))
                                .h(ui_length(36.))
                                .rounded(ui_length(10.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .tooltip(text_tooltip(projects_tip))
                                .hover(move |style| {
                                    if !is_stacks_tab {
                                        style
                                    } else {
                                        style.bg(rgb(c.surface))
                                    }
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.set_sidebar_tab(SidebarTab::Projects, cx);
                                }))
                                .child(svg_icon(
                                    "icons/box.svg",
                                    15.5,
                                    if !is_stacks_tab { c.accent } else { c.muted },
                                ))
                                .into_any_element(),
                            div()
                                .id("slim-mode-stacks")
                                .relative()
                                .w(ui_length(40.))
                                .h(ui_length(36.))
                                .rounded(ui_length(10.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .tooltip(text_tooltip(stacks_tip))
                                .hover(move |style| {
                                    if is_stacks_tab {
                                        style
                                    } else {
                                        style.bg(rgb(c.surface))
                                    }
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.set_sidebar_tab(SidebarTab::Stacks, cx);
                                }))
                                .child(svg_icon(
                                    "icons/flow.svg",
                                    15.5,
                                    if is_stacks_tab { c.accent } else { c.muted },
                                ))
                                .when(active_stacks > 0, |el| {
                                    el.child(
                                        div()
                                            .absolute()
                                            .top(px(5.))
                                            .right(px(5.))
                                            .w(px(6.))
                                            .h(px(6.))
                                            .rounded_full()
                                            .bg(rgb(c.success_bright)),
                                    )
                                })
                                .into_any_element(),
                        ],
                    ))
                    .child(div().w(ui_length(26.)).h(px(1.)).bg(rgb(c.border_subtle))),
            )
            .child(
                // Middle: Scrollable Quick-Jump Service / Stack Avatars
                div()
                    .id("slim-sidebar-scroll")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .py_1p5()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_1p5()
                    .when(is_stacks_tab, |col| {
                        let mut col = col;
                        for stack in &self.stacks_ui.stacks {
                            let sid = stack.id.clone();
                            let stack_active = self.stacks_ui.selected_stack_id.as_deref()
                                == Some(stack.id.as_str())
                                && self.selected_config_id.is_none();
                            let run_cnt = self.stack_active_count(stack);
                            let tip = format!("编排组：{}（点击查看蓝图）", stack.name);
                            col = col.child(
                                div()
                                    .id(SharedString::from(format!("slim-stack-{}", stack.id)))
                                    .relative()
                                    .w(ui_length(40.))
                                    .h(ui_length(38.))
                                    .rounded(ui_length(10.))
                                    .border_1()
                                    .border_color(rgb(if stack_active {
                                        c.accent
                                    } else {
                                        c.border
                                    }))
                                    .bg(rgb(if stack_active { cap_bg } else { c.surface }))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .tooltip(text_tooltip(tip))
                                    .hover(move |style| style.bg(rgb(c.elevated)))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.select_stack(sid.clone(), cx);
                                    }))
                                    .when(stack_active, |el| {
                                        el.child(
                                            div()
                                                .absolute()
                                                .left(px(2.5))
                                                .w(px(3.))
                                                .h(ui_length(15.))
                                                .rounded_full()
                                                .bg(rgb(cap_bar)),
                                        )
                                    })
                                    .child(svg_icon("icons/layers.svg", 15., c.accent))
                                    .child(
                                        div()
                                            .absolute()
                                            .bottom(px(3.5))
                                            .right(px(3.5))
                                            .w(px(6.5))
                                            .h(px(6.5))
                                            .rounded_full()
                                            .bg(rgb(if run_cnt > 0 {
                                                c.success_bright
                                            } else {
                                                c.subtle_text
                                            })),
                                    ),
                            );

                            if self.stacks_ui.selected_stack_id.as_deref()
                                == Some(stack.id.as_str())
                            {
                                for item in stack.items.iter().filter(|i| i.enabled) {
                                    let sid_m = stack.id.clone();
                                    let cid_m = item.config_id.clone();
                                    let member_sel =
                                        self.stacks_ui.active_stack_context_id.as_deref()
                                            == Some(stack.id.as_str())
                                            && self.selected_config_id.as_deref()
                                                == Some(item.config_id.as_str());
                                    let (av_bg, av_fg) = kind_avatar_colors(&item.kind);
                                    let dot_hex = self
                                        .configs
                                        .iter()
                                        .find(|cfg| cfg.id == item.config_id)
                                        .and_then(|cfg| cfg.current_run.as_ref())
                                        .map(|r| status_indicator_color(&r.status))
                                        .unwrap_or(c.subtle_text);
                                    let initials = project_initials(&item.project_name);
                                    let tip = if item.target_name.is_empty() {
                                        item.project_name.clone()
                                    } else {
                                        format!("{} · {}", item.project_name, item.target_name)
                                    };
                                    col = col.child(
                                        div()
                                            .id(SharedString::from(format!(
                                                "slim-stack-member-{}-{}",
                                                stack.id, item.config_id
                                            )))
                                            .relative()
                                            .w(ui_length(40.))
                                            .h(ui_length(36.))
                                            .rounded(ui_length(10.))
                                            .border_1()
                                            .border_color(rgb(if member_sel {
                                                c.accent
                                            } else {
                                                c.border_subtle
                                            }))
                                            .bg(rgb(if member_sel { cap_bg } else { av_bg }))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .cursor_pointer()
                                            .tooltip(text_tooltip(tip))
                                            .hover(move |style| style.border_color(rgb(c.accent)))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.select_stack_member(
                                                    sid_m.clone(),
                                                    cid_m.clone(),
                                                    cx,
                                                );
                                            }))
                                            .when(member_sel, |el| {
                                                el.child(
                                                    div()
                                                        .absolute()
                                                        .left(px(2.5))
                                                        .w(px(3.))
                                                        .h(ui_length(14.))
                                                        .rounded_full()
                                                        .bg(rgb(cap_bar)),
                                                )
                                            })
                                            .child(
                                                div()
                                                    .font_family("monospace")
                                                    .text_size(ui_length(11.))
                                                    .font_weight(gpui::FontWeight::BOLD)
                                                    .text_color(rgb(if member_sel {
                                                        c.text
                                                    } else {
                                                        av_fg
                                                    }))
                                                    .child(initials),
                                            )
                                            .child(
                                                div()
                                                    .absolute()
                                                    .bottom(px(3.5))
                                                    .right(px(3.5))
                                                    .w(px(6.5))
                                                    .h(px(6.5))
                                                    .rounded_full()
                                                    .bg(rgb(dot_hex)),
                                            ),
                                    );
                                }
                            }
                        }
                        col
                    })
                    .when(!is_stacks_tab, |col| {
                        col.children(ordered_projects.into_iter().map(|project| {
                            let pid = project.id.clone();
                            let preferred_cfg_id = project
                                .targets
                                .iter()
                                .find(|t| {
                                    self.configs.iter().any(|cfg| {
                                        cfg.id == t.config_id
                                            && cfg
                                                .current_run
                                                .as_ref()
                                                .is_some_and(|r| is_active_status(&r.status))
                                    })
                                })
                                .or_else(|| project.targets.first())
                                .map(|t| t.config_id.clone());
                            let active_proj =
                                self.selected_project_id.as_deref() == Some(project.id.as_str());
                            let (av_bg, av_fg) = kind_avatar_colors(&project.kind);
                            let initials = project_initials(&project.name);
                            let has_run = self.project_has_active_run(project);
                            let has_fail = !has_run
                                && project.targets.iter().any(|t| {
                                    self.configs.iter().any(|cfg| {
                                        cfg.id == t.config_id
                                            && cfg
                                                .current_run
                                                .as_ref()
                                                .is_some_and(|r| r.status == "failed")
                                    })
                                });
                            let dot_hex = if has_run {
                                c.success_bright
                            } else if has_fail {
                                c.danger
                            } else {
                                c.subtle_text
                            };
                            let tip = format!("{}（点击查看日志）", project.name);
                            div()
                                .id(SharedString::from(format!("slim-proj-{}", project.id)))
                                .relative()
                                .w(ui_length(40.))
                                .h(ui_length(38.))
                                .rounded(ui_length(10.))
                                .border_1()
                                .border_color(rgb(if active_proj {
                                    c.accent
                                } else {
                                    c.border_subtle
                                }))
                                .bg(rgb(if active_proj { cap_bg } else { av_bg }))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .tooltip(text_tooltip(tip))
                                .hover(move |style| style.border_color(rgb(c.accent)))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.tree_keyboard_active = false;
                                    this.stacks_ui.active_stack_context_id = None;
                                    if let Some(cid) = preferred_cfg_id.clone() {
                                        this.select_config(cid, cx);
                                    } else {
                                        this.select_project(pid.clone(), cx);
                                    }
                                }))
                                .when(active_proj, |el| {
                                    el.child(
                                        div()
                                            .absolute()
                                            .left(px(2.5))
                                            .w(px(3.))
                                            .h(ui_length(15.))
                                            .rounded_full()
                                            .bg(rgb(cap_bar)),
                                    )
                                })
                                .child(
                                    div()
                                        .font_family("monospace")
                                        .text_size(ui_length(11.))
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .text_color(rgb(if active_proj { c.text } else { av_fg }))
                                        .child(initials),
                                )
                                .when(has_run || has_fail, |el| {
                                    el.child(
                                        div()
                                            .absolute()
                                            .bottom(px(3.5))
                                            .right(px(3.5))
                                            .w(px(6.5))
                                            .h(px(6.5))
                                            .rounded_full()
                                            .bg(rgb(dot_hex)),
                                    )
                                })
                        }))
                    }),
            )
            .child(
                // Bottom: Settings (top logo & topbar [◧] already expand; runtime status lives in top bar)
                div()
                    .w_full()
                    .pt_2()
                    .border_t_1()
                    .border_color(rgb(c.border_subtle))
                    .flex()
                    .flex_col()
                    .items_center()
                    .child(
                        div()
                            .id("slim-rail-settings")
                            .relative()
                            .w(ui_length(34.))
                            .h(ui_length(34.))
                            .rounded(ui_length(9.))
                            .bg(rgb(c.surface))
                            .border_1()
                            .border_color(rgb(c.border_subtle))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .tooltip(text_tooltip(if cfg!(target_os = "macos") {
                                "偏好设置 (⌘,)"
                            } else {
                                "偏好设置 (Ctrl+,)"
                            }))
                            .hover(move |style| {
                                style.bg(rgb(c.elevated)).border_color(rgb(c.border))
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_settings(window, cx);
                            }))
                            .child(svg_icon("icons/settings.svg", 15.5, c.muted))
                            .when(has_alert, |el| {
                                el.child(
                                    div()
                                        .absolute()
                                        .top(ui_length(3.5))
                                        .right(ui_length(3.5))
                                        .w(ui_length(6.))
                                        .h(ui_length(6.))
                                        .rounded_full()
                                        .bg(rgb(c.warning)),
                                )
                            }),
                    ),
            )
    }

    fn render_sidebar(&self, window: &Window, cx: &mut Context<Self>, width: Pixels) -> gpui::Div {
        let c = palette();
        let importing =
            self.pending.contains("import") || self.pending.contains("directory-picker");
        let query = self.filter_query(cx);
        let active_filter = self.has_active_sidebar_filter(&query);
        let has_groups = !self.groups.is_empty();
        let ungrouped = self.ungrouped_projects();
        let filtered_groups: Vec<&Group> = self
            .groups
            .iter()
            .filter(|group| {
                if !active_filter {
                    return true;
                }
                let group_name_matches =
                    !query.is_empty() && group.name.to_lowercase().contains(&query);
                group.projects.iter().any(|project| {
                    self.project_matches_status_filter(project)
                        && (group_name_matches || self.project_matches_filter(project, &query))
                })
            })
            .collect();
        let filtered_ungrouped: Vec<&Project> = ungrouped
            .into_iter()
            .filter(|project| self.project_matches_filter(project, &query))
            .collect();

        let is_stacks_tab = self.sidebar_tab == SidebarTab::Stacks;
        let running_projects_count = self
            .projects
            .iter()
            .filter(|p| self.project_has_active_run(p))
            .count();
        let failed_projects_count = self
            .projects
            .iter()
            .filter(|p| self.project_has_failed_run(p))
            .count();
        let active_stacks = self
            .stacks_ui
            .stacks
            .iter()
            .filter(|s| self.stack_active_count(s) > 0)
            .count();
        let failed_stacks = self
            .stacks_ui
            .stacks
            .iter()
            .filter(|s| self.stack_has_failed_run(s))
            .count();
        let has_settings_alert =
            self.env_nav_dot().is_some() || self.header_update_badge().is_some();
        let connected = self.connected;
        let projects_count = self.projects.len();
        let stacks_count = self.stacks_ui.stacks.len();
        let macos_traffic_inset = crate::gui::shell::macos_traffic_light_inset_active(
            cfg!(target_os = "macos"),
            window.is_fullscreen(),
        );

        div()
            .w(width)
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .rounded_tl(self.window_inner_corners.top_left)
            .rounded_bl(self.window_inner_corners.bottom_left)
            .border_r_1()
            .border_color(rgb(c.border_subtle))
            .when(macos_traffic_inset, |col| {
                col.child(
                    div()
                        .id("sidebar-macos-traffic-drag")
                        .w_full()
                        .h(ui_length(44.))
                        .min_h(px(crate::gui::MACOS_HEADER_MIN_HEIGHT))
                        .flex_none()
                        .on_mouse_down(MouseButton::Left, |ev: &MouseDownEvent, window, _| {
                            crate::gui::shell::handle_custom_titlebar_mouse_down(ev, window);
                        }),
                )
            })
            .child(
                // Scheme A Header: Waldo Brand Lockup + [+ | Collapse] + 2-Way Sliding Pill + Search
                div()
                    .px_3()
                    .when(macos_traffic_inset, |d| d.pt_1())
                    .when(!macos_traffic_inset, |d| d.pt_3p5())
                    .pb_2p5()
                    .flex()
                    .flex_col()
                    .gap_2p5()
                    .border_b_1()
                    .border_color(rgb(c.border_subtle))
                    .child(
                        div()
                            .pl_0p5()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap_2p5()
                                    .window_control_area(WindowControlArea::Drag)
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        |ev: &MouseDownEvent, window, _| {
                                            crate::gui::shell::handle_custom_titlebar_mouse_down(
                                                ev, window,
                                            );
                                        },
                                    )
                                    .child(
                                        img(ImageSource::Resource(Resource::Embedded(
                                            APP_ICON_PATH.into(),
                                        )))
                                        .w(ui_length(34.))
                                        .h(ui_length(34.))
                                        .flex_none(),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap_0p5()
                                            .min_w_0()
                                            .child(
                                                div()
                                                    .text_size(ui_length(16.))
                                                    .font_weight(gpui::FontWeight::BOLD)
                                                    .text_color(rgb(c.text))
                                                    .whitespace_nowrap()
                                                    .child("Quaker"),
                                            )
                                            .child(
                                                div()
                                                    .font_family("monospace")
                                                    .text_size(ui_length(9.5))
                                                    .text_color(rgb(c.muted))
                                                    .whitespace_nowrap()
                                                    .child("POLYGLOT LAUNCHPAD"),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .id("project-actions")
                                    .flex_none()
                                    .w(ui_length(28.))
                                    .h(ui_length(28.))
                                    .rounded(ui_length(8.))
                                    .bg(rgb(c.surface))
                                    .border_1()
                                    .border_color(rgb(c.border))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .tooltip(text_tooltip(if is_stacks_tab {
                                        "新建编排组"
                                    } else {
                                        "添加项目或项目组"
                                    }))
                                    .when(is_stacks_tab || !importing, |btn| {
                                        btn.cursor_pointer()
                                            .hover(move |s| s.bg(rgb(c.elevated)))
                                            .on_click(cx.listener(
                                                move |this, event: &ClickEvent, window, cx| {
                                                    if is_stacks_tab {
                                                        this.open_stack_editor(None, window, cx);
                                                        return;
                                                    }
                                                    let was_open = this.add_menu_anchor.is_some();
                                                    this.close_overlays();
                                                    if !was_open {
                                                        this.add_menu_anchor = Some(point(
                                                            (event.position().x - px(40.))
                                                                .max(px(14.)),
                                                            event.position().y + px(14.),
                                                        ));
                                                    }
                                                    cx.stop_propagation();
                                                    cx.notify();
                                                },
                                            ))
                                    })
                                    .child(svg_icon("icons/plus.svg", 14., c.accent)),
                            ),
                    )
                    .child(
                        // Full-Width 2-Way Waldo Gliding Pill Switch: [项目树 N | 服务编排 M]
                        segmented_bar_full(
                            "scheme-a-tree-mode",
                            usize::from(is_stacks_tab),
                            vec![
                                segmented_pill_item(
                                    "scheme-a-tab-projects",
                                    "项目树",
                                    !is_stacks_tab,
                                    (projects_count > 0)
                                        .then(|| (projects_count.to_string(), false)),
                                    28.,
                                    true,
                                    cx.listener(|this, _, _, cx| {
                                        this.set_sidebar_tab(SidebarTab::Projects, cx);
                                    }),
                                )
                                .into_any_element(),
                                segmented_pill_item(
                                    "scheme-a-tab-stacks",
                                    "服务编排",
                                    is_stacks_tab,
                                    (stacks_count > 0)
                                        .then(|| (stacks_count.to_string(), active_stacks > 0)),
                                    28.,
                                    true,
                                    cx.listener(|this, _, _, cx| {
                                        this.set_sidebar_tab(SidebarTab::Stacks, cx);
                                    }),
                                )
                                .into_any_element(),
                            ],
                        ),
                    )
                    .child(animated_collapse(
                        "sidebar-search-collapse",
                        if is_stacks_tab {
                            !self.stacks_ui.stacks.is_empty()
                        } else {
                            !self.projects.is_empty() || !self.groups.is_empty()
                        },
                        DURATION_FAST,
                        div()
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .on_key_down(cx.listener(
                                        |this, event: &KeyDownEvent, _, cx| {
                                            if event.keystroke.key.as_str() == "escape"
                                                && this.has_active_sidebar_filter(
                                                    &this.filter_query(cx),
                                                )
                                            {
                                                this.reset_sidebar_filters(cx);
                                                cx.stop_propagation();
                                            }
                                        },
                                    ))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .h(ui_length(31.))
                                            .px_2p5()
                                            .flex()
                                            .items_center()
                                            .gap_1p5()
                                            .rounded(ui_length(8.))
                                            .bg(rgb(c.input_bg))
                                            .border_1()
                                            .border_color(rgb(c.border))
                                            .child(svg_icon("icons/search.svg", 13., c.subtle_text))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .child(self.filter_input.clone()),
                                            )
                                            .when(!query.is_empty(), |row| {
                                                let on_clear_filter =
                                                    Rc::new(cx.listener(|this, _, _, cx| {
                                                        this.filter_input
                                                            .update(cx, |input, cx| {
                                                                input.clear(cx)
                                                            });
                                                    }));
                                                row.child(animated_enter(
                                                    "clear-filter-enter",
                                                    DURATION_MICRO,
                                                    ease_out_cubic,
                                                    move |delta| {
                                                        let on_clear_filter =
                                                            Rc::clone(&on_clear_filter);
                                                        div()
                                                            .opacity(delta)
                                                            .child(icon_button(
                                                                "clear-filter",
                                                                "icons/x.svg",
                                                                "清空搜索",
                                                                true,
                                                                move |event, window, cx| {
                                                                    on_clear_filter(
                                                                        event, window, cx,
                                                                    )
                                                                },
                                                            ))
                                                            .into_any_element()
                                                    },
                                                ))
                                            }),
                                    )
                                    .when(
                                        !is_stacks_tab
                                            && (!self.projects.is_empty()
                                                || !self.groups.is_empty()),
                                        |row| {
                                            let has_multitarget_or_groups = !self.groups.is_empty()
                                                || self
                                                    .projects
                                                    .iter()
                                                    .any(|p| p.targets.len() > 1);
                                            let has_expanded =
                                                self.groups.iter().any(|g| {
                                                    !self.collapsed_groups.contains(&g.id)
                                                }) || (!self.member_mode
                                                    && self.projects.iter().any(|p| {
                                                        p.targets.len() > 1
                                                            && !self
                                                                .collapsed_projects
                                                                .contains(&p.id)
                                                    }));
                                            row.when(has_multitarget_or_groups, |r| {
                                                r.child(icon_button(
                                                    "toggle-expand-collapse-tree",
                                                    if has_expanded {
                                                        "icons/collapse-all.svg"
                                                    } else {
                                                        "icons/expand-all.svg"
                                                    },
                                                    if has_expanded {
                                                        "全部折叠"
                                                    } else {
                                                        "全部展开"
                                                    },
                                                    !active_filter,
                                                    cx.listener(move |this, _, _, cx| {
                                                        if has_expanded {
                                                            this.collapse_all_tree(cx);
                                                        } else {
                                                            this.expand_all_tree(cx);
                                                        }
                                                    }),
                                                ))
                                            })
                                        },
                                    )
                                    .when(
                                        is_stacks_tab && !self.stacks_ui.stacks.is_empty(),
                                        |row| {
                                            let has_expanded =
                                                self.stacks_ui.stacks.iter().any(|s| {
                                                    !self.stacks_ui.collapsed_stacks.contains(&s.id)
                                                });
                                            row.child(icon_button(
                                                "toggle-expand-collapse-stacks",
                                                if has_expanded {
                                                    "icons/collapse-all.svg"
                                                } else {
                                                    "icons/expand-all.svg"
                                                },
                                                if has_expanded {
                                                    "全部折叠"
                                                } else {
                                                    "全部展开"
                                                },
                                                !active_filter,
                                                cx.listener(move |this, _, _, cx| {
                                                    if has_expanded {
                                                        this.collapse_all_stacks(cx);
                                                    } else {
                                                        this.expand_all_stacks(cx);
                                                    }
                                                }),
                                            ))
                                        },
                                    ),
                            )
                            .child({
                                let running_cnt = if is_stacks_tab {
                                    active_stacks
                                } else {
                                    running_projects_count
                                };
                                let failed_cnt = if is_stacks_tab {
                                    failed_stacks
                                } else {
                                    failed_projects_count
                                };
                                let current_filter = self.sidebar_status_filter;
                                let filter_chip =
                                    |id: &'static str,
                                     filter: SidebarStatusFilter,
                                     label: String,
                                     accent: u32| {
                                        let active = current_filter == filter;
                                        div()
                                            .id(id)
                                            .flex_1()
                                            .h(ui_length(24.))
                                            .px_2()
                                            .rounded(ui_length(6.))
                                            .border_1()
                                            .border_color(if active {
                                                with_opacity(accent, 0.55)
                                            } else {
                                                rgb(c.border_subtle).into()
                                            })
                                            .bg(if active {
                                                with_opacity(accent, 0.14)
                                            } else {
                                                rgb(c.surface).into()
                                            })
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_size(ui_length(11.))
                                            .font_weight(if active {
                                                gpui::FontWeight::SEMIBOLD
                                            } else {
                                                gpui::FontWeight::NORMAL
                                            })
                                            .text_color(rgb(if active { accent } else { c.muted }))
                                            .cursor_pointer()
                                            .hover(move |s| s.bg(rgb(c.hover)))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.sidebar_status_filter = filter;
                                                cx.notify();
                                            }))
                                            .child(label)
                                    };
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .child(filter_chip(
                                        "sidebar-filter-all",
                                        SidebarStatusFilter::All,
                                        "全部".to_owned(),
                                        c.accent,
                                    ))
                                    .child(filter_chip(
                                        "sidebar-filter-running",
                                        SidebarStatusFilter::Running,
                                        if running_cnt > 0 {
                                            format!("运行中 {running_cnt}")
                                        } else {
                                            "运行中".to_owned()
                                        },
                                        c.success_bright,
                                    ))
                                    .child(filter_chip(
                                        "sidebar-filter-failed",
                                        SidebarStatusFilter::Failed,
                                        if failed_cnt > 0 {
                                            format!("异常 {failed_cnt}")
                                        } else {
                                            "异常".to_owned()
                                        },
                                        c.danger,
                                    ))
                            }),
                    )),
            )
            .child(animated_collapse(
                "scan-progress-collapse",
                self.scan_in_progress,
                DURATION_FAST,
                div()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(rgb(c.border_subtle))
                    .bg(with_opacity(c.accent, 0.08))
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(spinning_icon(
                        "scan-progress-spin",
                        self.scan_in_progress,
                        "icons/refresh.svg",
                        13.,
                        c.accent,
                    ))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(c.accent))
                            .child("正在扫描目录建组…"),
                    ),
            ))
            .child(animated_collapse(
                "scan-warnings-outer-collapse",
                !self.scan_warnings.is_empty(),
                DURATION_FAST,
                self.render_scan_warnings(cx),
            ))
            .when(is_stacks_tab, |col| {
                col.child(self.render_stacks_sidebar_list(&query, cx))
            })
            .when(!is_stacks_tab, |col| {
                col.child(
                    div()
                        .id("project-list")
                        .track_focus(&self.tree_focus)
                        .on_key_down(cx.listener(Self::on_tree_key))
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .px_1p5()
                        .py_2()
                        .when(
                            self.projects.is_empty()
                                && self.groups.is_empty()
                                && !self.list_loading,
                            |container| {
                                container.child(animated_enter(
                                    "sidebar-empty-projects",
                                    DURATION_STANDARD,
                                    ease_out_cubic,
                                    |delta| {
                                        div()
                                            .opacity(delta)
                                            .mt(lerp_px(6., 0., delta))
                                            .child(empty_state(
                                                "icons/folder.svg",
                                                "暂无项目",
                                                "点击右侧「打开项目」或上方「＋」导入本地目录。",
                                            ))
                                            .into_any_element()
                                    },
                                ))
                            },
                        )
                        .when(
                            self.projects.is_empty() && self.groups.is_empty() && self.list_loading,
                            |container| {
                                container.child(empty_state_loading(
                                    "sidebar-loading-projects",
                                    "正在读取项目",
                                    "正在连接 Quaker 后台读取本地工作区。",
                                ))
                            },
                        )
                        .when(
                            active_filter
                                && filtered_groups.is_empty()
                                && filtered_ungrouped.is_empty(),
                            |container| {
                                let on_reset = Rc::new(cx.listener(|this, _, _, cx| {
                                    this.reset_sidebar_filters(cx);
                                }));
                                container.child(animated_enter(
                                    "sidebar-empty-filter",
                                    DURATION_FAST,
                                    ease_out_cubic,
                                    move |delta| {
                                        let on_reset = Rc::clone(&on_reset);
                                        div()
                                            .opacity(delta)
                                            .mt(lerp_px(4., 0., delta))
                                            .flex()
                                            .flex_col()
                                            .items_center()
                                            .gap_2()
                                            .child(empty_state(
                                                "icons/search.svg",
                                                "无匹配结果",
                                                "尝试更改搜索词或状态筛选条件。",
                                            ))
                                            .child(secondary_button(
                                                "sidebar-reset-filters",
                                                None,
                                                "重置筛选".into(),
                                                true,
                                                move |ev, window, cx| on_reset(ev, window, cx),
                                            ))
                                            .into_any_element()
                                    },
                                ))
                            },
                        )
                        .children(
                            filtered_groups
                                .iter()
                                .map(|group| self.render_group(group, &query, cx)),
                        )
                        .when(has_groups && !filtered_ungrouped.is_empty(), |container| {
                            container.child(
                                div()
                                    .px_2()
                                    .pt_2p5()
                                    .pb_1()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(rgb(c.subtle_text))
                                    .child("独立项目"),
                            )
                        })
                        .children(
                            filtered_ungrouped.into_iter().map(|project| {
                                self.render_project(project, None, false, &query, cx)
                            }),
                        ),
                )
                .child(animated_collapse(
                    "member-panel-collapse",
                    self.member_mode,
                    DURATION_STANDARD,
                    self.render_member_panel(cx),
                ))
            })
            .child(
                // Ergonomic Perch-suite Sidebar Utility Footer (`34x34px` standalone Settings trigger + quiet daemon status)
                div()
                    .flex_none()
                    .px_3()
                    .py_2p5()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(ui_length(6.))
                    .border_t_1()
                    .border_color(rgb(c.border_subtle))
                    .child(if !connected {
                        div()
                            .id("sidebar-daemon-card")
                            .flex_1()
                            .min_w_0()
                            .h(ui_length(34.))
                            .px(ui_length(10.))
                            .rounded(ui_length(9.))
                            .bg(with_opacity(c.danger, 0.10))
                            .border_1()
                            .border_color(with_opacity(c.danger, 0.28))
                            .flex()
                            .items_center()
                            .gap(ui_length(7.5))
                            .cursor_pointer()
                            .tooltip(text_tooltip("点击查看后台守护进程与连接诊断"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_settings_at(SettingsTab::Diagnostics, window, cx);
                            }))
                            .child(pulse_dot("sidebar-daemon-dot", c.danger, false, 7.))
                            .child(
                                div()
                                    .text_size(ui_length(12.))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(rgb(c.danger))
                                    .truncate()
                                    .child("守护未连接"),
                            )
                            .into_any_element()
                    } else {
                        div()
                            .id("sidebar-daemon-ready")
                            .flex_1()
                            .min_w_0()
                            .h(ui_length(34.))
                            .px(ui_length(10.))
                            .rounded(ui_length(9.))
                            .flex()
                            .items_center()
                            .gap(ui_length(8.))
                            .tooltip(text_tooltip(format!(
                                "Quaker v{} · 后台守护就绪",
                                env!("CARGO_PKG_VERSION")
                            )))
                            .child(
                                div()
                                    .w(ui_length(7.))
                                    .h(ui_length(7.))
                                    .flex_none()
                                    .rounded_full()
                                    .bg(rgb(c.success)),
                            )
                            .child(
                                div()
                                    .text_size(ui_length(12.))
                                    .text_color(rgb(c.muted))
                                    .truncate()
                                    .child("后台就绪"),
                            )
                            .into_any_element()
                    })
                    .child(
                        div()
                            .id("sidebar-footer-settings")
                            .flex_none()
                            .relative()
                            .w(ui_length(34.))
                            .h(ui_length(34.))
                            .rounded(ui_length(9.))
                            .bg(rgb(c.surface))
                            .border_1()
                            .border_color(rgb(c.border_subtle))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .tooltip(text_tooltip(if cfg!(target_os = "macos") {
                                "偏好设置 (⌘,)"
                            } else {
                                "偏好设置 (Ctrl+,)"
                            }))
                            .hover(move |style| {
                                style.bg(rgb(c.elevated)).border_color(rgb(c.border))
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_settings(window, cx);
                            }))
                            .child(svg_icon("icons/settings.svg", 15.5, c.muted))
                            .when(has_settings_alert, |el| {
                                el.child(
                                    div()
                                        .absolute()
                                        .top(ui_length(3.5))
                                        .right(ui_length(3.5))
                                        .w(ui_length(6.))
                                        .h(ui_length(6.))
                                        .rounded_full()
                                        .bg(rgb(c.warning)),
                                )
                            }),
                    ),
            )
    }

    fn render_scan_warnings(&self, cx: &mut Context<Self>) -> gpui::Div {
        let c = palette();
        div()
            .flex()
            .flex_col()
            .px_2()
            .py_1p5()
            .border_b_1()
            .border_color(rgb(c.border_subtle))
            .bg(with_opacity(c.warning, 0.06))
            .child(
                div()
                    .id("toggle-scan-warnings")
                    .h(ui_length(26.))
                    .px_1p5()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .rounded_sm()
                    .cursor_pointer()
                    .text_xs()
                    .text_color(rgb(c.warning))
                    .hover(move |style| style.bg(with_opacity(c.warning, 0.12)))
                    .active(|style| style.opacity(0.85))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.warnings_open = !this.warnings_open;
                        cx.notify();
                    }))
                    .child(rotating_chevron(
                        "scan-warnings-chevron",
                        self.warnings_open,
                        12.,
                        c.warning,
                    ))
                    .child(svg_icon("icons/alert.svg", 12., c.warning))
                    .child(format!("扫描警告（{}）", self.scan_warnings.len())),
            )
            .child(animated_collapse(
                "scan-warnings-collapse",
                self.warnings_open,
                DURATION_FAST,
                div()
                    .flex()
                    .flex_col()
                    .children(self.scan_warnings.iter().map(|warning| {
                        div()
                            .px_2()
                            .py_1()
                            .text_xs()
                            .text_color(rgb(c.muted))
                            .child(format!("{} · {}", warning.path, warning.message))
                    })),
            ))
    }

    fn render_member_panel(&self, cx: &mut Context<Self>) -> gpui::Div {
        let c = palette();
        let pending = self.pending.contains("members");
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .border_t_1()
            .border_color(rgb(c.border))
            .bg(rgb(c.surface))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(svg_icon("icons/users.svg", 13., c.accent))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(rgb(c.text))
                                    .child(format!("已选 {} 个项目", self.member_selected.len())),
                            ),
                    )
                    .child(secondary_button(
                        "cancel-members",
                        None,
                        "取消".into(),
                        !pending,
                        cx.listener(|this, _, _, cx| this.cancel_member_mode(cx)),
                    )),
            )
            .when(!self.groups.is_empty(), |container| {
                container
                    .child(
                        div()
                            .id("member-group-list")
                            .max_h(ui_length(104.))
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .children(self.groups.iter().map(|group| {
                                let selected =
                                    self.member_target_group_id.as_deref() == Some(&group.id);
                                let id = group.id.clone();
                                let group_id = group.id.clone();
                                let group_name = group.name.clone();
                                let on_select = Rc::new(cx.listener(move |this, _, _, cx| {
                                    this.member_target_group_id = Some(id.clone());
                                    cx.notify();
                                }));
                                animated_bool(
                                    SharedString::from(format!("member-group-anim-{group_id}")),
                                    selected,
                                    DURATION_FAST,
                                    ease_out_cubic,
                                    move |t| {
                                        let on_select = Rc::clone(&on_select);
                                        let group_id = group_id.clone();
                                        let group_name = group_name.clone();
                                        div()
                                            .id(SharedString::from(format!(
                                                "member-group-{group_id}"
                                            )))
                                            .h(ui_length(26.))
                                            .px_2()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .rounded_md()
                                            .cursor_pointer()
                                            .text_xs()
                                            .text_color(lerp_color(rgb(c.muted), rgb(c.text), t))
                                            .bg(lerp_color(rgb(c.background), rgb(c.selection), t))
                                            .hover(move |style| {
                                                style.bg(if selected {
                                                    rgb(c.selection)
                                                } else {
                                                    rgb(c.hover)
                                                })
                                            })
                                            .active(|style| style.opacity(0.88))
                                            .on_click(move |event, window, cx| {
                                                on_select(event, window, cx)
                                            })
                                            .child(svg_icon(
                                                "icons/layers.svg",
                                                12.,
                                                if selected { c.text } else { c.muted },
                                            ))
                                            .child(div().flex_1().truncate().child(group_name))
                                            .into_any_element()
                                    },
                                )
                            })),
                    )
                    .child(secondary_button(
                        "add-selected-to-group",
                        None,
                        "加入所选项目组".into(),
                        !pending
                            && !self.member_selected.is_empty()
                            && self.member_target_group_id.is_some(),
                        cx.listener(|this, _, _, cx| this.submit_members(false, cx)),
                    ))
            })
            .child(self.new_group_input.clone())
            .child(primary_button(
                "create-group-with-members",
                Some("icons/plus.svg"),
                "新建组并加入".into(),
                !pending && !self.member_selected.is_empty(),
                cx.listener(|this, _, _, cx| this.submit_members(true, cx)),
            ))
    }

    fn render_group(&self, group: &Group, query: &str, cx: &mut Context<Self>) -> gpui::Div {
        let c = palette();
        let active_filter = self.has_active_sidebar_filter(query);
        let collapsed = self.collapsed_groups.contains(&group.id) && !active_filter;
        let cursor = self.is_tree_cursor(&TreeItem::Group(group.id.clone()), cx);
        let active = self.group_has_active_run(group);
        let id = group.id.clone();
        let group_matches = !query.is_empty() && group.name.to_lowercase().contains(query);
        let projects: Vec<&Project> = group
            .projects
            .iter()
            .filter(|project| {
                self.project_matches_status_filter(project)
                    && (query.is_empty()
                        || group_matches
                        || self.project_matches_filter(project, query))
            })
            .collect();

        let group_id_for_row = group.id.clone();
        let group_name = group.name.clone();
        let group_len = group.projects.len();
        let on_toggle_group = Rc::new(cx.listener(move |this, _, _, cx| {
            this.tree_keyboard_active = false;
            if !this.collapsed_groups.remove(&id) {
                this.collapsed_groups.insert(id.clone());
            }
            this.save_tree_state();
            cx.notify();
        }));

        div()
            .flex()
            .flex_col()
            .mb_0p5()
            .child(animated_bool(
                SharedString::from(format!("group-cursor-anim-{}", group.id)),
                cursor,
                DURATION_MICRO,
                ease_out_cubic,
                move |cursor_t| {
                    let on_toggle_group = Rc::clone(&on_toggle_group);
                    let group_id_for_row = group_id_for_row.clone();
                    let group_name = group_name.clone();
                    div()
                        .id(SharedString::from(format!("group-{group_id_for_row}")))
                        .h(ui_length(28.))
                        .px_2()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .rounded_md()
                        .cursor_pointer()
                        .text_xs()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(rgb(c.text))
                        .border_1()
                        .border_color(lerp_color(hsla(0., 0., 0., 0.), rgb(c.accent), cursor_t))
                        .hover(move |style| style.bg(rgb(c.hover)))
                        .active(|style| style.opacity(0.88))
                        .on_click(move |event, window, cx| on_toggle_group(event, window, cx))
                        .child(rotating_chevron(
                            SharedString::from(format!("group-chevron-{group_id_for_row}")),
                            !collapsed,
                            12.,
                            c.muted,
                        ))
                        .child(svg_icon("icons/layers.svg", 13., c.muted))
                        .child(
                            div()
                                .flex_1()
                                .text_color(rgb(c.muted))
                                .truncate()
                                .child(group_name),
                        )
                        .when(active, |row| {
                            row.child(pulse_dot(
                                SharedString::from(format!("group-active-dot-{group_id_for_row}")),
                                c.success_bright,
                                true,
                                6.,
                            ))
                        })
                        .child(
                            div()
                                .font_family("monospace")
                                .text_xs()
                                .font_weight(gpui::FontWeight::NORMAL)
                                .text_color(rgb(c.subtle_text))
                                .child(format!("{group_len}")),
                        )
                        .into_any_element()
                },
            ))
            .child(animated_collapse(
                SharedString::from(format!("group-collapse-{}", group.id)),
                !collapsed,
                DURATION_FAST,
                div().flex().flex_col().children(
                    projects.into_iter().map(|project| {
                        self.render_project(project, Some(&group.id), true, query, cx)
                    }),
                ),
            ))
    }

    fn render_project(
        &self,
        project: &Project,
        group_id: Option<&String>,
        in_group: bool,
        query: &str,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let c = palette();
        let selected = self.selected_project_id.as_deref() == Some(project.id.as_str())
            && self.selected_config_id.is_none();
        let has_selected_child = self.selected_project_id.as_deref() == Some(project.id.as_str())
            && self.selected_config_id.is_some();
        let project_id = project.id.clone();
        let (avatar_bg, avatar_fg) = kind_avatar_colors(&project.kind);
        let collapsed =
            self.collapsed_projects.contains(&project.id) && !self.has_active_sidebar_filter(query);
        let cursor = self.is_tree_cursor(&TreeItem::Project(project.id.clone()), cx);
        let checked = self.member_selected.contains(&project.id);
        let active = self.project_has_active_run(project);
        let already_joined = self
            .member_target_group_id
            .as_ref()
            .is_some_and(|group_id| {
                self.groups.iter().any(|group| {
                    &group.id == group_id
                        && group.projects.iter().any(|member| member.id == project.id)
                })
            });
        let menu_group_id = group_id.cloned();
        let menu_project_id = project.id.clone();
        let toggle_project_id = project.id.clone();
        let display_path = compact_project_path(&project.path);

        let (cap_bg, cap_border, cap_bar, _) = c.nav_capsule_colors();
        let is_project_highlighted = selected || has_selected_child;
        let target_card_bg = if is_project_highlighted {
            rgb(cap_bg).into()
        } else {
            hsla(0., 0., 0., 0.)
        };
        let target_card_border = if cursor {
            rgb(c.accent).into()
        } else if is_project_highlighted {
            rgb(cap_border).into()
        } else {
            hsla(0., 0., 0., 0.)
        };
        let on_select_project = Rc::new(cx.listener(move |this, _, _, cx| {
            this.tree_keyboard_active = false;
            this.select_project(project_id.clone(), cx);
        }));
        let on_toggle_project = Rc::new(cx.listener(move |this, _, _, cx| {
            this.tree_keyboard_active = false;
            this.toggle_project_collapse(toggle_project_id.clone(), cx);
            cx.stop_propagation();
        }));
        let on_open_project_menu = Rc::new(cx.listener(move |this, event: &ClickEvent, _, cx| {
            this.close_overlays();
            this.project_menu = Some((
                menu_project_id.clone(),
                menu_group_id.clone(),
                point(event.position().x + px(8.), event.position().y + px(8.)),
            ));
            cx.stop_propagation();
            cx.notify();
        }));
        let context_project_id = project.id.clone();
        let context_group_id = group_id.cloned();
        let on_context_project_menu =
            Rc::new(cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                this.close_overlays();
                this.project_menu = Some((
                    context_project_id.clone(),
                    context_group_id.clone(),
                    point(event.position.x + px(4.), event.position.y + px(4.)),
                ));
                cx.stop_propagation();
                cx.notify();
            }));
        let project_name = project.name.clone();
        let project_kind = project.kind.clone();
        let entry_icon = if project.kind == "node" {
            "icons/terminal.svg"
        } else {
            "icons/box.svg"
        };
        let project_id_for_row = project.id.clone();
        let member_mode = self.member_mode;

        let targets_list = div()
            .ml_6()
            .mr_1p5()
            .pb_1p5()
            .flex()
            .flex_col()
            .gap_1()
            .children(project.targets.iter().filter_map(|target| {
                if !self.config_matches_status_filter(&target.config_id) {
                    return None;
                }
                let config = self
                    .configs
                    .iter()
                    .find(|config| config.id == target.config_id)?;
                let selected = self.selected_config_id.as_deref() == Some(config.id.as_str());
                let cursor = self.is_tree_cursor(&TreeItem::Config(config.id.clone()), cx);
                let id = config.id.clone();
                let config_id_for_row = config.id.clone();
                let target_name = target.name.clone();
                let status_color = config
                    .current_run
                    .as_ref()
                    .map(|run| status_indicator_color(&run.status))
                    .unwrap_or(c.subtle_text);
                let status_active = config
                    .current_run
                    .as_ref()
                    .is_some_and(|run| is_active_status(&run.status));
                let disconnected_hint =
                    (!self.connected && config.current_run.is_some()).then_some("待确认");
                let on_select_config = Rc::new(cx.listener(move |this, _, _, cx| {
                    this.tree_keyboard_active = false;
                    this.stacks_ui.active_stack_context_id = None;
                    this.select_config(id.clone(), cx);
                }));
                let target_bg = if selected {
                    rgb(c.elevated).into()
                } else {
                    hsla(0., 0., 0., 0.)
                };
                let target_text = if selected {
                    rgb(c.text).into()
                } else {
                    rgb(c.muted).into()
                };
                let target_border = if cursor {
                    rgb(c.accent).into()
                } else {
                    hsla(0., 0., 0., 0.)
                };
                Some(animated_colors(
                    SharedString::from(format!("config-anim-{}", config.id)),
                    [target_bg, target_text, target_border],
                    DURATION_FAST,
                    ease_out_cubic,
                    move |[bg, text_color, cursor_border]| {
                        let on_select_config = Rc::clone(&on_select_config);
                        div()
                            .id(SharedString::from(format!("config-{config_id_for_row}")))
                            .h(ui_length(28.))
                            .px_2p5()
                            .flex()
                            .items_center()
                            .gap_2()
                            .rounded(ui_length(7.))
                            .cursor_pointer()
                            .border_1()
                            .border_color(cursor_border)
                            .bg(bg)
                            .hover(move |style| {
                                style.bg(if selected {
                                    rgb(c.elevated)
                                } else {
                                    rgb(c.surface)
                                })
                            })
                            .active(|style| style.opacity(0.88))
                            .on_click(move |event, window, cx| {
                                cx.stop_propagation();
                                on_select_config(event, window, cx);
                            })
                            .child(svg_icon(
                                entry_icon,
                                12.,
                                if selected { c.text } else { c.muted },
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_xs()
                                    .text_color(text_color)
                                    .truncate()
                                    .child(target_name.clone()),
                            )
                            .when_some(disconnected_hint, |row, label| {
                                row.child(
                                    div()
                                        .text_size(ui_length(10.5))
                                        .text_color(rgb(c.warning))
                                        .whitespace_nowrap()
                                        .child(label),
                                )
                            })
                            .child(pulse_dot(
                                SharedString::from(format!("config-dot-{config_id_for_row}")),
                                status_color,
                                status_active,
                                6.,
                            ))
                            .into_any_element()
                    },
                ))
            }));
        let targets_slot = Rc::new(std::cell::RefCell::new(Some(targets_list)));
        let multi_target = project.targets.len() > 1;
        let show_targets = multi_target && !collapsed && !self.member_mode;
        let single_target_status: Option<(u32, bool)> = (!multi_target)
            .then(|| {
                let first_target = project.targets.first()?;
                let cfg = self
                    .configs
                    .iter()
                    .find(|cfg| cfg.id == first_target.config_id)?;
                let run = cfg.current_run.as_ref()?;
                let live = is_active_status(&run.status);
                if live || run.status == "failed" {
                    Some((status_indicator_color(&run.status), live))
                } else {
                    None
                }
            })
            .flatten();
        let row_tooltip = format!("{} · {}", kind_label(&project_kind), display_path);

        div()
            .flex()
            .flex_col()
            .mb_0p5()
            .when(in_group, |col| col.pl_1())
            .child(animated_colors(
                SharedString::from(format!("project-row-anim-{}", project.id)),
                [target_card_bg, target_card_border],
                DURATION_FAST,
                ease_out_cubic,
                move |[card_bg, card_border]| {
                    let on_select_project = Rc::clone(&on_select_project);
                    let on_toggle_project = Rc::clone(&on_toggle_project);
                    let on_open_project_menu = Rc::clone(&on_open_project_menu);
                    let on_context_project_menu = Rc::clone(&on_context_project_menu);
                    let targets_slot = Rc::clone(&targets_slot);
                    let row_tooltip = row_tooltip.clone();
                    let project_name = project_name.clone();
                    let project_kind = project_kind.clone();
                    let project_id_for_row = project_id_for_row.clone();

                    div()
                        .flex()
                        .flex_col()
                        .rounded(ui_length(10.))
                        .border_1()
                        .border_color(card_border)
                        .bg(card_bg)
                        .child(
                            div()
                                .id(SharedString::from(format!("project-{project_id_for_row}")))
                                .relative()
                                .min_h(ui_length(35.))
                                .px_2()
                                .py_1p5()
                                .flex()
                                .items_center()
                                .gap_2()
                                .rounded(ui_length(9.))
                                .cursor_pointer()
                                .tooltip(text_tooltip(row_tooltip))
                                .hover(move |style| {
                                    if !is_project_highlighted {
                                        style.bg(rgb(c.surface))
                                    } else {
                                        style
                                    }
                                })
                                .active(|style| style.opacity(0.9))
                                .on_click(move |event, window, cx| {
                                    on_select_project(event, window, cx)
                                })
                                .when(is_project_highlighted, |row| {
                                    row.child(
                                        div()
                                            .w(px(3.))
                                            .h(ui_length(16.))
                                            .rounded_full()
                                            .flex_none()
                                            .bg(rgb(cap_bar)),
                                    )
                                })
                                .when(!member_mode, |row| {
                                    row.on_mouse_down(
                                        MouseButton::Right,
                                        move |event, window, cx| {
                                            on_context_project_menu(event, window, cx);
                                        },
                                    )
                                })
                                .when(!member_mode && multi_target, |row| {
                                    row.child(
                                        div()
                                            .id(SharedString::from(format!(
                                                "toggle-project-{project_id_for_row}"
                                            )))
                                            .w(ui_length(16.))
                                            .h(ui_length(16.))
                                            .flex_none()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .rounded_sm()
                                            .cursor_pointer()
                                            .hover(move |style| {
                                                style.bg(with_opacity(c.text, 0.08))
                                            })
                                            .on_click(move |event, window, cx| {
                                                on_toggle_project(event, window, cx)
                                            })
                                            .child(rotating_chevron(
                                                SharedString::from(format!(
                                                    "project-chevron-{project_id_for_row}"
                                                )),
                                                !collapsed,
                                                11.,
                                                c.subtle_text,
                                            )),
                                    )
                                })
                                .when(member_mode, |container| {
                                    container.child(animated_bool(
                                        SharedString::from(format!(
                                            "member-check-{project_id_for_row}"
                                        )),
                                        checked,
                                        DURATION_MICRO,
                                        ease_out_cubic,
                                        move |check_t| {
                                            div()
                                                .w(ui_length(14.))
                                                .h(ui_length(14.))
                                                .flex_none()
                                                .rounded_sm()
                                                .border_1()
                                                .border_color(lerp_color(
                                                    rgb(c.muted),
                                                    rgb(c.accent),
                                                    check_t,
                                                ))
                                                .bg(lerp_color(
                                                    hsla(0., 0., 0., 0.),
                                                    rgb(c.accent),
                                                    check_t,
                                                ))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .when(check_t > 0.15, |box_el| {
                                                    box_el.child(div().opacity(check_t).child(
                                                        svg_icon(
                                                            "icons/check.svg",
                                                            10.,
                                                            c.on_accent,
                                                        ),
                                                    ))
                                                })
                                                .into_any_element()
                                        },
                                    ))
                                })
                                .child(
                                    div()
                                        .w(ui_length(23.))
                                        .h(ui_length(23.))
                                        .flex_none()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(ui_length(6.5))
                                        .bg(rgb(avatar_bg))
                                        .text_size(ui_length(9.5))
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .text_color(rgb(avatar_fg))
                                        .child(project_initials(&project_name)),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_xs()
                                        .font_weight(if is_project_highlighted {
                                            gpui::FontWeight::SEMIBOLD
                                        } else {
                                            gpui::FontWeight::MEDIUM
                                        })
                                        .text_color(rgb(if is_project_highlighted {
                                            c.text
                                        } else {
                                            c.muted
                                        }))
                                        .truncate()
                                        .child(project_name),
                                )
                                .when_some(single_target_status, |row, (dot_c, dot_live)| {
                                    row.child(pulse_dot(
                                        SharedString::from(format!(
                                            "project-single-dot-{project_id_for_row}"
                                        )),
                                        dot_c,
                                        dot_live,
                                        6.,
                                    ))
                                })
                                .when(multi_target && active && collapsed, |row| {
                                    row.child(pulse_dot(
                                        SharedString::from(format!(
                                            "project-active-dot-{project_id_for_row}"
                                        )),
                                        c.success_bright,
                                        true,
                                        6.,
                                    ))
                                })
                                .when(already_joined && member_mode, |row| {
                                    row.child(
                                        div()
                                            .text_size(ui_length(10.5))
                                            .text_color(rgb(c.subtle_text))
                                            .whitespace_nowrap()
                                            .child("已加入"),
                                    )
                                })
                                .when(!(already_joined && member_mode), |row| {
                                    row.child(kind_badge(&project_kind))
                                })
                                .when(!member_mode, |row| {
                                    row.child(icon_button(
                                        SharedString::from(format!(
                                            "project-menu-{project_id_for_row}"
                                        )),
                                        "icons/more.svg",
                                        "项目操作",
                                        true,
                                        move |event, window, cx| {
                                            on_open_project_menu(event, window, cx)
                                        },
                                    ))
                                }),
                        )
                        .child(animated_collapse(
                            SharedString::from(format!("project-collapse-{project_id_for_row}")),
                            show_targets,
                            DURATION_FAST,
                            targets_slot.borrow_mut().take().unwrap_or_else(div),
                        ))
                        .into_any_element()
                },
            ))
    }

    fn render_add_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let c = palette();
        let open = self.add_menu_anchor.is_some();
        let Some(anchor) = self.add_menu_anchor.or(self.last_add_menu_anchor) else {
            return div().into_any_element();
        };
        let on_open_project = Rc::new(cx.listener(|this, _, _, cx| {
            this.add_menu_anchor = None;
            this.open_project(cx);
        }));
        let on_scan_group = Rc::new(cx.listener(|this, _, _, cx| {
            this.add_menu_anchor = None;
            this.choose_directory(true, cx);
        }));
        let on_manage_members = Rc::new(cx.listener(|this, _, window, cx| {
            this.start_member_mode(window, cx);
        }));

        anchored()
            .position(anchor)
            .snap_to_window_with_margin(px(8.))
            .child(animated_presence(
                "add-menu-presence",
                open,
                DURATION_FAST,
                DURATION_MICRO,
                move |progress, is_open| {
                    let on_open_project = Rc::clone(&on_open_project);
                    let on_scan_group = Rc::clone(&on_scan_group);
                    let on_manage_members = Rc::clone(&on_manage_members);
                    div()
                        .id("add-menu")
                        .opacity(progress)
                        .mt(lerp_px(-6., 0., progress))
                        .w(ui_length(210.))
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .p_1p5()
                        .rounded_lg()
                        .border_1()
                        .border_color(rgb(c.border))
                        .bg(rgb(c.panel))
                        .shadow_lg()
                        .when(is_open, |menu| {
                            menu.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        })
                        .child(menu_item(
                            "menu-open-project",
                            "icons/folder.svg",
                            "打开项目…",
                            false,
                            move |event, window, cx| {
                                if is_open {
                                    on_open_project(event, window, cx);
                                }
                            },
                        ))
                        .child(menu_item(
                            "menu-scan-group",
                            "icons/layers.svg",
                            "扫描项目组…",
                            false,
                            move |event, window, cx| {
                                if is_open {
                                    on_scan_group(event, window, cx);
                                }
                            },
                        ))
                        .child(div().h(px(1.)).my_1().bg(rgb(c.border_subtle)))
                        .child(menu_item(
                            "menu-manage-members",
                            "icons/users.svg",
                            "管理项目组成员",
                            false,
                            move |event, window, cx| {
                                if is_open {
                                    on_manage_members(event, window, cx);
                                }
                            },
                        ))
                        .into_any_element()
                },
            ))
            .into_any_element()
    }

    fn render_project_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let c = palette();
        let open = self.project_menu.is_some();
        let Some((project_id, group_id, anchor)) = self
            .project_menu
            .clone()
            .or_else(|| self.last_project_menu.clone())
        else {
            return div().into_any_element();
        };
        let Some(project) = self
            .projects
            .iter()
            .find(|project| project.id == project_id)
            .cloned()
        else {
            return div().into_any_element();
        };
        let path = project.path.clone();
        let on_copy_path = Rc::new(cx.listener(move |this, _, _, cx| {
            this.project_menu = None;
            this.copy_text(path.clone(), "源码路径已复制到剪贴板", cx);
        }));
        let on_remove_group = group_id.clone().map(|group_id| {
            let project_id = project_id.clone();
            Rc::new(cx.listener(move |this, _, _, cx| {
                this.remove_confirmation = Some((group_id.clone(), project_id.clone()));
                this.project_menu = None;
                cx.notify();
            }))
        });
        let delete_project_id = project_id.clone();
        let on_delete_project = Rc::new(cx.listener(move |this, _, window, cx| {
            this.project_menu = None;
            this.request_project_deletion(delete_project_id.clone(), window, cx);
        }));

        anchored()
            .position(anchor)
            .snap_to_window_with_margin(px(8.))
            .child(animated_presence(
                "project-menu-presence",
                open,
                DURATION_FAST,
                DURATION_MICRO,
                move |progress, is_open| {
                    let on_copy_path = Rc::clone(&on_copy_path);
                    let on_remove_group = on_remove_group.clone();
                    let on_delete_project = Rc::clone(&on_delete_project);
                    let project = project.clone();
                    div()
                        .id("project-menu")
                        .opacity(progress)
                        .mt(lerp_px(-6., 0., progress))
                        .w(ui_length(300.))
                        .flex()
                        .flex_col()
                        .gap_1p5()
                        .p_2p5()
                        .rounded_lg()
                        .border_1()
                        .border_color(rgb(c.border))
                        .bg(rgb(c.panel))
                        .shadow_lg()
                        .when(is_open, |menu| {
                            menu.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        })
                        .child(
                            div()
                                .px_1()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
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
                                .px_2()
                                .py_1p5()
                                .rounded_sm()
                                .bg(rgb(c.background))
                                .text_xs()
                                .font_family("monospace")
                                .text_color(rgb(c.muted))
                                .child(project.path.clone()),
                        )
                        .child(menu_item(
                            "copy-project-path",
                            "icons/copy.svg",
                            "复制源码路径",
                            false,
                            move |event, window, cx| {
                                if is_open {
                                    on_copy_path(event, window, cx);
                                }
                            },
                        ))
                        .when_some(on_remove_group, |container, on_remove_group| {
                            container.child(menu_item(
                                "remove-project-from-group",
                                "icons/x.svg",
                                "移出此项目组",
                                false,
                                move |event, window, cx| {
                                    if is_open {
                                        on_remove_group(event, window, cx);
                                    }
                                },
                            ))
                        })
                        .child(div().h(px(1.)).my_0p5().bg(rgb(c.border_subtle)))
                        .child(menu_item(
                            "delete-project",
                            "icons/trash.svg",
                            "删除项目…",
                            true,
                            move |event, window, cx| {
                                if is_open {
                                    on_delete_project(event, window, cx);
                                }
                            },
                        ))
                        .into_any_element()
                },
            ))
            .into_any_element()
    }

    fn render_remove_confirmation(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let c = palette();
        let open = self.remove_confirmation.is_some();
        let Some((group_id, project_id)) = self
            .remove_confirmation
            .clone()
            .or_else(|| self.last_remove_confirmation.clone())
        else {
            return div().into_any_element();
        };
        let group_name = self
            .groups
            .iter()
            .find(|group| group.id == group_id)
            .map(|group| group.name.clone())
            .unwrap_or_default();
        let project_name = self
            .projects
            .iter()
            .find(|project| project.id == project_id)
            .map(|project| project.name.clone())
            .unwrap_or_default();
        let on_dismiss = Rc::new(cx.listener(|this, _, _, cx| {
            this.remove_confirmation = None;
            cx.notify();
        }));
        let on_dismiss_btn = Rc::new(cx.listener(|this, _, _, cx| {
            this.remove_confirmation = None;
            cx.notify();
        }));
        let on_confirm = Rc::new(cx.listener(|this, _, _, cx| {
            this.remove_member(cx);
        }));

        let inner_corners = self.window_inner_corners;
        animated_presence(
            "remove-member-modal-presence",
            open,
            DURATION_STANDARD,
            DURATION_FAST,
            move |progress, is_open| {
                let on_dismiss_backdrop = Rc::clone(&on_dismiss);
                let on_dismiss_btn = Rc::clone(&on_dismiss_btn);
                let on_confirm = Rc::clone(&on_confirm);
                apply_stateful_corners(
                    div()
                        .id("remove-member-modal-backdrop")
                        .absolute()
                        .inset_0(),
                    inner_corners,
                )
                    .bg(Hsla::from(rgba(0x00000077)).opacity(progress))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(is_open, |backdrop| {
                        backdrop.occlude().on_mouse_down(MouseButton::Left, move |event, window, cx| {
                            on_dismiss_backdrop(event, window, cx)
                        })
                    })
                    .child(
                        div()
                            .id("remove-member-confirmation")
                            .opacity(progress)
                            .mt(lerp_px(12., 0., progress))
                            .w(ui_length(380.))
                            .flex()
                            .flex_col()
                            .gap_4()
                            .p_5()
                            .rounded_lg()
                            .border_1()
                            .border_color(rgb(c.border))
                            .bg(rgb(c.panel))
                            .shadow_lg()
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
                                    .child(svg_icon("icons/alert.svg", 16., c.danger))
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(rgb(c.text))
                                            .child("移出项目组"),
                                    ),
                            )
                            .child(div().text_xs().text_color(rgb(c.muted)).child(format!(
                                "确认将“{project_name}”从“{group_name}”移出吗？项目源码、启动参数与运行历史均会保留。"
                            )))
                            .child(
                                div()
                                    .flex()
                                    .justify_end()
                                    .gap_2()
                                    .child(secondary_button(
                                        "cancel-remove-member",
                                        None,
                                        "取消".into(),
                                        is_open,
                                        move |event, window, cx| on_dismiss_btn(event, window, cx),
                                    ))
                                    .child(danger_button(
                                        "confirm-remove-member",
                                        "移出此组".into(),
                                        is_open,
                                        move |event, window, cx| on_confirm(event, window, cx),
                                    )),
                            ),
                    )
                    .into_any_element()
            },
        )
        .into_any_element()
    }

    fn render_project_deletion(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let open = self.project_deletion.is_some();
        let current_snapshot = self.project_deletion.as_ref().and_then(|dialog| {
            let project = self
                .projects
                .iter()
                .find(|project| project.id == dialog.project_id)?;
            Some(ProjectDeletionSnapshot {
                project_name: project.name.clone(),
                project_kind: project.kind.clone(),
                project_path: project.path.clone(),
                target_count: project.targets.len(),
                has_active_run: self.project_has_active_run(project),
                error: dialog.error.clone(),
            })
        });
        if let Some(snapshot) = current_snapshot.clone() {
            *self.last_project_deletion.borrow_mut() = Some(snapshot);
        }
        let Some(snapshot) =
            current_snapshot.or_else(|| self.last_project_deletion.borrow().clone())
        else {
            return div().into_any_element();
        };
        let pending = self
            .project_deletion
            .as_ref()
            .is_some_and(|dialog| dialog.pending);
        let focus = self
            .project_deletion
            .as_ref()
            .map(|dialog| dialog.focus.clone());
        let on_cancel_backdrop = Rc::new(cx.listener(|this, _, window, cx| {
            this.cancel_project_deletion(window, cx);
        }));
        let on_cancel_btn = Rc::new(cx.listener(|this, _, window, cx| {
            this.cancel_project_deletion(window, cx);
        }));
        let on_confirm = Rc::new(cx.listener(|this, _, window, cx| {
            this.confirm_project_deletion(window, cx);
        }));
        let on_tab = Rc::new(cx.listener(|this, _: &Tab, window, cx| {
            if let Some(dialog) = &this.project_deletion {
                navigate_modal(&dialog.focus, window, cx, false);
            }
        }));
        let on_tab_prev = Rc::new(cx.listener(|this, _: &TabPrev, window, cx| {
            if let Some(dialog) = &this.project_deletion {
                navigate_modal(&dialog.focus, window, cx, true);
            }
        }));

        let c = palette();
        let inner_corners = self.window_inner_corners;
        animated_presence(
            "delete-project-modal-presence",
            open,
            DURATION_STANDARD,
            DURATION_FAST,
            move |progress, is_open| {
                let on_cancel_backdrop = Rc::clone(&on_cancel_backdrop);
                let on_cancel_btn = Rc::clone(&on_cancel_btn);
                let on_confirm = Rc::clone(&on_confirm);
                let on_tab = Rc::clone(&on_tab);
                let on_tab_prev = Rc::clone(&on_tab_prev);
                let focus = focus.clone();
                let snapshot = snapshot.clone();
                let err_text = snapshot.error.clone().unwrap_or_default();
                let can_confirm = is_open && !pending && !snapshot.has_active_run;

                apply_stateful_corners(
                    div()
                        .id("delete-project-backdrop")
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
                            .id("delete-project-dialog")
                            .when_some(focus, |el, focus| el.track_focus(&focus))
                            .tab_group()
                            .tab_stop(false)
                            .opacity(progress)
                            .mt(lerp_px(12., 0., progress))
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
                            .w(ui_length(420.))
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
                                            .child("删除已导入项目"),
                                    ),
                            )
                            .child(
                                div()
                                    .p_2p5()
                                    .rounded_md()
                                    .border_1()
                                    .border_color(rgb(c.border_subtle))
                                    .bg(rgb(c.surface))
                                    .flex()
                                    .flex_col()
                                    .gap_1p5()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                                    .text_color(rgb(c.text))
                                                    .truncate()
                                                    .child(snapshot.project_name.clone()),
                                            )
                                            .child(kind_badge(&snapshot.project_kind)),
                                    )
                                    .child(
                                        div()
                                            .font_family("monospace")
                                            .text_xs()
                                            .text_color(rgb(c.muted))
                                            .truncate()
                                            .child(snapshot.project_path),
                                    ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(c.muted))
                                    .child(format!(
                                        "确认从 Quaker 删除“{}”吗？该项目下的 {} 个启动入口、项目参数配置、所属分组关联以及全部历史运行记录与日志将被一并移除。磁盘上的源码文件不会被删除。",
                                        snapshot.project_name, snapshot.target_count
                                    )),
                            )
                            .when(snapshot.has_active_run, |card| {
                                card.child(
                                    div()
                                        .px_2p5()
                                        .py_2()
                                        .rounded_md()
                                        .border_1()
                                        .border_color(with_opacity(c.warning, 0.45))
                                        .bg(with_opacity(c.warning, 0.12))
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .child(svg_icon("icons/alert.svg", 13., c.warning))
                                        .child(
                                            div()
                                                .flex_1()
                                                .text_xs()
                                                .text_color(rgb(c.warning))
                                                .child("该项目当前仍有正在运行或未结束的实例，请先停止后再删除。"),
                                        ),
                                )
                            })
                            .child(animated_collapse(
                                "delete-project-error-collapse",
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
                                        "cancel-project-delete",
                                        None,
                                        "取消".into(),
                                        is_open && !pending,
                                        move |event, window, cx| on_cancel_btn(event, window, cx),
                                    ))
                                    .child(danger_button(
                                        "confirm-project-delete",
                                        if pending {
                                            "正在删除…"
                                        } else {
                                            "删除项目"
                                        }
                                        .into(),
                                        can_confirm,
                                        move |event, window, cx| on_confirm(event, window, cx),
                                    )),
                            ),
                    )
                    .into_any_element()
            },
        )
        .into_any_element()
    }

    fn render_settings_modal(
        &self,
        layout: crate::gui::shell::Viewport,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (modal_width, modal_height) = layout.settings_size();
        let c = palette();
        let settings_tab = self.settings_tab;
        let show_body = self.settings_open || self.settings_modal_active.get();
        let tab_content = if show_body {
            match settings_tab {
                SettingsTab::Appearance => self.render_settings_appearance(layout, cx),
                SettingsTab::TypeDefaults => self.render_settings_type_defaults(cx),
                SettingsTab::RuntimeLogs => self.render_settings_runtime_logs(cx),
                SettingsTab::Environments => self.render_settings_environments(cx),
                SettingsTab::Ai => self.render_settings_ai(cx),
                SettingsTab::Diagnostics => self.render_settings_diagnostics(cx),
                SettingsTab::Updates => self.render_settings_updates(cx),
            }
        } else {
            div()
        };
        let tab_content = Rc::new(std::cell::RefCell::new(Some(tab_content)));
        let feedback = self.settings_feedback.clone();
        let settings_focus = self.settings_focus.clone();
        let project_count = self.projects.len();
        let daemon_status = if self.list_loading {
            ("正在同步…", c.warning, true)
        } else if self.connected {
            ("后台已连接", c.success_bright, false)
        } else {
            ("后台未连接", c.danger, false)
        };
        let update_nav_dot = match self.header_update_badge() {
            Some(UpdateBadgeState::ReadyToRestart { .. }) => Some(c.success_bright),
            Some(UpdateBadgeState::Available { .. } | UpdateBadgeState::InProgress { .. }) => {
                Some(c.accent)
            }
            None => None,
        };
        let env_nav_dot = self.env_nav_dot();
        let tab_listeners = SettingsTab::NAVIGATION.map(|(tab, icon, label)| {
            let listener = Rc::new(cx.listener(move |this, _, _, cx| {
                this.select_settings_tab(tab, cx);
            }));
            let dot = match tab {
                SettingsTab::Updates => update_nav_dot,
                SettingsTab::Environments => env_nav_dot,
                _ => None,
            };
            (tab, icon, label, dot, listener)
        });
        let on_close_backdrop = Rc::new(cx.listener(|this, _, window, cx| {
            this.close_settings(window, cx);
        }));
        let on_close_btn = Rc::new(cx.listener(|this, _, window, cx| {
            this.close_settings(window, cx);
        }));
        let on_dismiss_feedback = Rc::new(cx.listener(|this, _, _, cx| {
            this.settings_feedback = None;
            cx.notify();
        }));
        let feedback_open = feedback.is_some();
        if let Some(active) = feedback.clone() {
            *self.last_settings_feedback.borrow_mut() = Some(active);
        }
        let shown_feedback = feedback.or_else(|| self.last_settings_feedback.borrow().clone());
        let (fb_icon, fb_color, fb_text_color, fb_msg) = match shown_feedback {
            Some((NotificationKind::Info, msg)) => {
                ("icons/check.svg", c.success_bright, c.text, msg)
            }
            Some((NotificationKind::Warn, msg)) => ("icons/alert.svg", c.warning, c.warning, msg),
            Some((NotificationKind::Error, msg)) => ("icons/alert.svg", c.danger, c.danger, msg),
            None => ("icons/check.svg", c.success_bright, c.text, String::new()),
        };

        let inner_corners = self.window_inner_corners;
        animated_presence(
            "settings-modal-presence",
            self.settings_open,
            DURATION_STANDARD,
            DURATION_FAST,
            move |progress, is_open| {
                let on_close_backdrop = Rc::clone(&on_close_backdrop);
                let on_close_btn = Rc::clone(&on_close_btn);
                let on_dismiss_feedback = Rc::clone(&on_dismiss_feedback);
                let content_slot = Rc::clone(&tab_content);
                let settings_focus = settings_focus.clone();
                let fb_msg = fb_msg.clone();
                let nav_items = tab_listeners
                    .iter()
                    .map(|(tab, icon, label, dot, listener)| {
                        let listener = Rc::clone(listener);
                        settings_nav_item(
                            ("settings-tab", *tab as usize),
                            icon,
                            label,
                            *tab == settings_tab,
                            *dot,
                            move |event, window, cx| {
                                if is_open {
                                    listener(event, window, cx);
                                }
                            },
                        )
                        .into_any_element()
                    })
                    .collect();

                apply_stateful_corners(
                    div()
                        .id("settings-modal-backdrop")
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
                        backdrop.occlude().on_mouse_down(MouseButton::Left, move |event, window, cx| {
                            on_close_backdrop(event, window, cx)
                        })
                    })
                    .child(
                        div()
                            .id("settings-modal")
                            .track_focus(&settings_focus)
                            .opacity(progress)
                            .mt(lerp_px(18., 0., progress))
                            .mb(lerp_px(-18., 0., progress))
                            .w(ui_length(modal_width))
                            .h(ui_length(modal_height))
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
                            .when(is_open, |modal| {
                                modal.on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation()
                                })
                            })
                            .child(
                                div()
                                    .h(ui_length(60.))
                                    .px_5()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .border_b_1()
                                    .border_color(rgb(c.border_subtle))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_3()
                                            .child(
                                                div()
                                                    .w(ui_length(34.))
                                                    .h(ui_length(34.))
                                                    .rounded(ui_length(10.))
                                                    .bg(with_opacity(c.accent, 0.13))
                                                    .border_1()
                                                    .border_color(with_opacity(c.accent, 0.22))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .child(svg_icon(
                                                        "icons/settings.svg",
                                                        16.,
                                                        c.accent,
                                                    )),
                                            )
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
                                                            .child("软件设置"),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .text_color(rgb(c.subtle_text))
                                                            .child("工作区偏好、全局参数、工具链与后台诊断"),
                                                    ),
                                            ),
                                    )
                                    .child(icon_button(
                                        "close-settings",
                                        "icons/x.svg",
                                        "关闭设置",
                                        is_open,
                                        move |event, window, cx| on_close_btn(event, window, cx),
                                    )),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_h_0()
                                    .flex()
                                    .child(
                                        div()
                                            .w(ui_length(206.))
                                            .max_w(gpui::relative(0.35))
                                            .flex_none()
                                            .bg(rgb(c.panel))
                                            .when(!feedback_open, |rail| {
                                                rail.rounded_bl(ui_length(11.))
                                            })
                                            .border_r_1()
                                            .border_color(rgb(c.border_subtle))
                                            .p_3()
                                            .flex()
                                            .flex_col()
                                            .justify_between()
                                            .child(
                                                div()
                                                    .id("settings-nav-scroll")
                                                    .min_h_0()
                                                    .overflow_y_scroll()
                                                    .flex()
                                                    .flex_col()
                                                    .gap_1p5()
                                                    .child(
                                                        div()
                                                            .px_3()
                                                            .pb_1()
                                                            .text_size(ui_length(10.))
                                                            .font_weight(gpui::FontWeight::BOLD)
                                                            .text_color(rgb(c.subtle_text))
                                                            .child("PREFERENCES"),
                                                    )
                                                    .child(vertical_nav_bar(
                                                        "settings-nav-bar",
                                                        settings_tab as usize,
                                                        nav_items,
                                                    )),
                                            )
                                            .child(
                                                div()
                                                    .flex_none()
                                                    .pt_3()
                                                    .border_t_1()
                                                    .border_color(rgb(c.border_subtle))
                                                    .px_2()
                                                    .flex()
                                                    .flex_col()
                                                    .gap_1p5()
                                                    .child(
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
                                                                    .gap_1p5()
                                                                    .child(pulse_dot(
                                                                        "settings-sidebar-dot",
                                                                        daemon_status.1,
                                                                        daemon_status.2,
                                                                        6.,
                                                                    ))
                                                                    .child(
                                                                        div()
                                                                            .text_xs()
                                                                            .text_color(rgb(c.muted))
                                                                            .child(daemon_status.0),
                                                                    ),
                                                            )
                                                            .child(
                                                                div()
                                                                    .text_xs()
                                                                    .text_color(rgb(c.subtle_text))
                                                                    .child(format!(
                                                                        "{project_count} 个项目"
                                                                    )),
                                                            ),
                                                    )
                                                    .child(
                                                        div()
                                                            .font_family("monospace")
                                                            .text_xs()
                                                            .text_color(rgb(c.subtle_text))
                                                            .child(format!(
                                                                "Quaker v{}",
                                                                env!("CARGO_PKG_VERSION")
                                                            )),
                                                    ),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .id("settings-content")
                                            .flex_1()
                                            .min_w_0()
                                            .min_h_0()
                                            .overflow_y_scroll()
                                            .bg(rgb(c.background))
                                            .when(!feedback_open, |pane| {
                                                pane.rounded_br(ui_length(11.))
                                            })
                                            .p_6()
                                            .child(animated_enter(
                                                ("settings-pane", settings_tab as usize),
                                                DURATION_FAST,
                                                ease_out_cubic,
                                                move |delta| {
                                                    let inner = content_slot
                                                        .borrow_mut()
                                                        .take()
                                                        .unwrap_or_else(div);
                                                    div()
                                                        .opacity(delta)
                                                        .mt(lerp_px(4., 0., delta))
                                                        .child(inner)
                                                        .into_any_element()
                                                },
                                            )),
                                    ),
                            )
                            .child(animated_collapse(
                                "settings-feedback-collapse",
                                feedback_open,
                                DURATION_FAST,
                                div()
                                    .px_5()
                                    .py_2()
                                    .rounded_b(ui_length(11.))
                                    .border_t_1()
                                    .border_color(rgb(c.border))
                                    .bg(rgb(c.surface))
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
                                            .child(svg_icon(fb_icon, 13., fb_color))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .text_xs()
                                                    .text_color(rgb(fb_text_color))
                                                    .truncate()
                                                    .child(fb_msg),
                                            ),
                                    )
                                    .child(icon_button(
                                        "dismiss-settings-feedback",
                                        "icons/x.svg",
                                        "关闭提示",
                                        is_open && feedback_open,
                                        move |event, window, cx| {
                                            on_dismiss_feedback(event, window, cx)
                                        },
                                    )),
                            )),
                    )
                    .into_any_element()
            },
        )
        .track_active(Rc::clone(&self.settings_modal_active))
    }

    fn render_empty_workspace(&self, cx: &mut Context<Self>) -> gpui::Div {
        let c = palette();
        let opening = self.pending.contains("directory-picker") || self.pending.contains("import");
        let on_open = Rc::new(cx.listener(|this, _, _, cx| this.open_project(cx)));
        let on_scan = Rc::new(cx.listener(|this, _, _, cx| this.choose_directory(true, cx)));
        let projects_empty = self.projects.is_empty();

        let content = animated_enter(
            "empty-workspace-enter",
            DURATION_STANDARD,
            ease_out_cubic,
            move |delta| {
                let on_open = Rc::clone(&on_open);
                let on_scan = Rc::clone(&on_scan);
                div()
                    .opacity(delta)
                    .mt(lerp_px(10., 0., delta))
                    .max_w(ui_length(440.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_5()
                    .text_center()
                    .child(
                        div()
                            .w(ui_length(56.))
                            .h(ui_length(56.))
                            .rounded_xl()
                            .bg(rgb(c.surface))
                            .border_1()
                            .border_color(rgb(c.border))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(svg_icon("icons/terminal.svg", 24., c.accent)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .items_center()
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(rgb(c.text))
                                    .child(if projects_empty {
                                        "打开本地项目开始使用"
                                    } else {
                                        "选择一个启动入口"
                                    }),
                            )
                            .child(div().text_xs().text_color(rgb(c.muted)).child(
                                "支持 Java、Rust、Node.js 项目，关闭窗口后服务仍在后台继续运行。",
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2p5()
                            .child(primary_button(
                                "open-project",
                                Some("icons/folder.svg"),
                                if opening {
                                    "正在打开…"
                                } else {
                                    "打开项目…"
                                }
                                .into(),
                                !opening,
                                move |event, window, cx| on_open(event, window, cx),
                            ))
                            .child(secondary_button(
                                "scan-project-group",
                                Some("icons/layers.svg"),
                                "扫描项目组…".into(),
                                !opening,
                                move |event, window, cx| on_scan(event, window, cx),
                            )),
                    )
                    .child(
                        div()
                            .pt_3()
                            .border_t_1()
                            .border_color(rgb(c.border_subtle))
                            .flex()
                            .flex_wrap()
                            .justify_center()
                            .gap_4()
                            .child(key_hint("↑ ↓", "选择项目"))
                            .child(key_hint("← →", "折叠展开"))
                            .child(key_hint("Enter", "打开入口"))
                            .child(key_hint("Tab", "切换焦点")),
                    )
                    .into_any_element()
            },
        );

        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .when_some(
                self.render_toolchain_alert_banner(None, true, cx),
                |d, banner| d.child(banner),
            )
            .child(
                div()
                    .id("empty-workspace-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .items_center()
                    .p_8()
                    .child(div().my_auto().flex_none().child(content)),
            )
    }

    fn render_detail(
        &self,
        layout: crate::gui::shell::Viewport,
        detail_width: f32,
        cx: &mut Context<Self>,
        compact: bool,
        wide_inspector: bool,
    ) -> gpui::Div {
        let c = palette();
        if self.sidebar_tab == SidebarTab::Stacks && self.selected_config_id.is_none() {
            return self.render_stack_overview(detail_width, cx);
        }
        let Some(config) = self.selected_config().cloned() else {
            return self.render_empty_workspace(cx);
        };
        let stack_context = self
            .stacks_ui
            .active_stack_context_id
            .as_deref()
            .and_then(|sid| self.stacks_ui.stacks.iter().find(|s| s.id == sid))
            .map(|s| (s.id.clone(), s.name.clone()));
        let starting = self.is_pending("start", &config.id);
        let stopping = self.is_pending("stop", &config.id);
        let restarting = self.is_pending("restart", &config.id);
        let editor_key = self.active_editor_key();
        let saving = editor_key
            .as_ref()
            .is_some_and(|key| self.pending.contains(&format!("configure:{key}")));
        let draft = editor_key.as_ref().and_then(|key| self.drafts.get(key));
        let draft_dirty = draft.is_some_and(|draft| draft.dirty);
        let active_run = config.current_run.as_ref();
        let project = self
            .projects
            .iter()
            .find(|project| project.id == config.project_id);
        let project_name = project
            .map(|project| project.name.clone())
            .unwrap_or_else(|| config.name.clone());
        let project_path = project
            .map(|project| project.path.clone())
            .unwrap_or_else(|| config.root.clone());
        let display_full_path = crate::platform::home_dir()
            .ok()
            .and_then(|home| {
                std::path::Path::new(&project_path)
                    .strip_prefix(home)
                    .ok()
                    .map(|rel| format!("~/{}", rel.display()))
            })
            .unwrap_or_else(|| project_path.clone());
        let target_title = self.display_target_name(&config, &project_name);
        let can_start = self.connected
            && active_run.is_none()
            && !starting
            && !stopping
            && !restarting
            && !saving;
        let can_stop = self.connected
            && active_run.is_some_and(|run| run.status != "unknown")
            && !stopping
            && !starting
            && !restarting;

        let live_metrics = self.live_metrics_for_config(&config.id);
        let has_live_telemetry = active_run.is_some() || live_metrics.is_some();
        let pid_opt = live_metrics
            .as_ref()
            .and_then(|m| m.pid)
            .map(|pid| pid.to_string());
        let tcp_opt = live_metrics.as_ref().and_then(|m| {
            let first = &m.listeners.first()?.1;
            if m.listeners.len() > 1 {
                Some(format!("{first} +{}", m.listeners.len() - 1))
            } else {
                Some(first.clone())
            }
        });
        let cpu_val = live_metrics
            .as_ref()
            .map(|m| m.cpu_display.clone())
            .unwrap_or_else(|| "0.0%".into());
        let mem_val = live_metrics
            .as_ref()
            .map(|m| m.memory_display.clone())
            .unwrap_or_else(|| "—".into());

        let status_code = if starting {
            Some("building")
        } else if stopping || restarting {
            Some("stopping")
        } else {
            active_run.map(|r| r.status.as_str())
        };
        let status_pill_label = if restarting {
            "重启中".to_string()
        } else if starting {
            "构建中".to_string()
        } else if stopping {
            "停止中".to_string()
        } else if !self.connected && active_run.is_some() {
            "待确认".to_string()
        } else {
            active_run
                .map(|r| status_label(&r.status))
                .unwrap_or_else(|| "未启动".to_string())
        };

        let launch_preview = if !config.args.is_empty() {
            config.args.join("  ")
        } else if !config.jvm_args.is_empty() {
            config.jvm_args.join("  ")
        } else if !config.env.is_empty() {
            format!("ENV ({} 项): {}", config.env.len(), config.env.join("  "))
        } else {
            "默认启动配置（无额外命令行参数）".to_string()
        };
        let custom_launch_badge: Option<(String, u32)> = if draft_dirty {
            Some(("草稿".to_string(), c.warning))
        } else if config.args_source != "default" && !config.args_source.is_empty() {
            Some((
                argument_source_label(&config.args_source).to_string(),
                c.accent,
            ))
        } else {
            None
        };

        let (cap_bg, cap_border, _, _) = c.nav_capsule_colors();
        let inspector_open = self.run_history_open;
        let run_count = self
            .runs
            .iter()
            .filter(|r| r.config_id == config.id)
            .count();

        let (status_color, status_live) = match status_code {
            Some("running") => (c.success_bright, true),
            Some("building" | "starting" | "stopping") => (c.warning, true),
            Some("failed") => (c.danger, false),
            _ => (c.muted, false),
        };
        let glow_time = status_live.then(|| self.last_glow_time.get()).flatten();
        let p = perch_ui::theme::palette();

        let reload_state = self.reload_states.get(&config.id);
        let hotswapping = self.is_pending("hotswap", &config.id);
        let toggling_watch = self.is_pending("watch", &config.id);
        let watch_enabled = reload_state.is_some_and(|s| s.watch_enabled);
        let supports_watch = reload_state
            .map(|s| s.capability.supports_watch)
            .unwrap_or_else(|| matches!(config.kind.as_str(), "cargo" | "maven" | "gradle"));
        let supports_hotswap = reload_state
            .map(|s| s.capability.supports_hotswap)
            .unwrap_or_else(|| {
                matches!(config.kind.as_str(), "maven" | "gradle")
                    && config.bin != crate::gradle::QUARKUS_FAST_JAR_BIN
            });
        let can_hotswap = self.connected
            && supports_hotswap
            && active_run.is_some_and(|r| r.status == "running")
            && !hotswapping
            && !starting
            && !stopping
            && !restarting;

        let reload_eyebrow_pill: Option<(String, u32, String)> = reload_state.and_then(|st| {
            if st.capability.native_hmr {
                let text = if st.hmr_update_count > 0 {
                    format!("{} · {} 次热更新", st.capability.label, st.hmr_update_count)
                } else {
                    st.capability.label.clone()
                };
                let tip = st
                    .hmr_last_event
                    .clone()
                    .unwrap_or_else(|| "原生前端模块级 HMR 热更新已就绪".into());
                Some((text, c.success_bright, tip))
            } else if st.watch_enabled {
                match st.watch_phase.as_str() {
                    "rebuilding" => Some((
                        "源码变更编译中…".into(),
                        c.warning,
                        st.last_changed_file
                            .as_deref()
                            .map(|f| format!("正在后台暂存编译 {f}，现有运行实例保持不中断"))
                            .unwrap_or_else(|| "正在后台暂存编译，现有运行实例保持不中断".into()),
                    )),
                    "build_failed" => Some((
                        "编译失败 · 旧实例运行中".into(),
                        c.danger,
                        st.last_error
                            .clone()
                            .unwrap_or_else(|| "最新源码编译失败，已自动保留原运行实例不断服".into()),
                    )),
                    "reloaded" => Some((
                        format!("已热重载 {} 次", st.reload_count.max(1)),
                        c.success_bright,
                        st.last_changed_file
                            .as_deref()
                            .map(|f| format!("最近触发文件：{f}"))
                            .unwrap_or_else(|| "源码变更已零停机编译切换".into()),
                    )),
                    _ => Some((
                        "源码监听中".into(),
                        c.accent,
                        "检测到源码保存后先在后台完成构建，构建成功后才平滑切换进程（编译失败不断服）".into(),
                    )),
                }
            } else if st.capability.mode == "framework_reload" {
                Some((
                    st.capability.label.clone(),
                    c.accent,
                    "已检测到 Spring Boot DevTools；点击「热更新」或开启「源码监听」即可触发增量编译热重载".into(),
                ))
            } else {
                st.last_hotswap_summary.as_ref().map(|summary| {
                    (
                        st.capability.label.clone(),
                        c.success_bright,
                        summary.clone(),
                    )
                })
            }
        });

        let watch_build_error_banner: Option<(String, String)> = reload_state.and_then(|st| {
            if st.watch_enabled
                && st.watch_phase == "build_failed"
                && active_run.is_some_and(|r| r.status == "running")
            {
                let file = st
                    .last_changed_file
                    .clone()
                    .unwrap_or_else(|| "源码变更".into());
                let err = st
                    .last_error
                    .clone()
                    .unwrap_or_else(|| "增量构建未通过".into());
                Some((file, err))
            } else {
                None
            }
        });

        let eyebrow_text = format!("{} · {status_pill_label}", kind_label(&config.kind));
        let cpu_kpi = if has_live_telemetry {
            cpu_val
        } else {
            "—".to_string()
        };
        let mem_kpi = if has_live_telemetry {
            mem_val
        } else {
            "—".to_string()
        };
        let hero_metrics: [(SharedString, SharedString); 4] = [
            (
                pid_opt.unwrap_or_else(|| "—".to_string()).into(),
                "进程 PID".into(),
            ),
            (
                tcp_opt.unwrap_or_else(|| "—".to_string()).into(),
                "监听端口".into(),
            ),
            (cpu_kpi.into(), "实例 CPU".into()),
            (mem_kpi.into(), "常驻内存".into()),
        ];
        let info_tip = format!("查看实例与目录详情 · {display_full_path}");

        let hero = div().flex_none().child(waldo_hero_card_with_glow(
            glow_time,
            status_live,
            div()
                .w_full()
                .p(ui_length(22.))
                .flex()
                .flex_col()
                .gap(ui_length(18.))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_wrap()
                        .items_start()
                        .justify_between()
                        .gap(ui_length(16.))
                        .child(
                            // Left: Eyebrow Status Line + 20px Bold Service Title (no small-print subtitle)
                            div()
                                .flex_1()
                                .min_w(ui_length(260.))
                                .flex()
                                .flex_col()
                                .gap(ui_length(6.))
                                .child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .items_center()
                                        .gap(ui_length(7.))
                                        .child(pulse_dot(
                                            SharedString::from(format!(
                                                "service-hero-dot-{}",
                                                config.id
                                            )),
                                            status_color,
                                            status_live,
                                            7.,
                                        ))
                                        .child(
                                            div()
                                                .text_size(ui_length(11.5))
                                                .font_weight(gpui::FontWeight::MEDIUM)
                                                .text_color(rgb(c.muted))
                                                .child(eyebrow_text),
                                        )
                                        .when_some(
                                            reload_eyebrow_pill,
                                            |row, (pill_txt, pill_hex, pill_tip)| {
                                                row.child(
                                                    div()
                                                        .id("service-reload-eyebrow-pill")
                                                        .flex_none()
                                                        .h(ui_length(20.))
                                                        .px_2()
                                                        .rounded(ui_length(6.))
                                                        .bg(with_opacity(pill_hex, 0.12))
                                                        .border_1()
                                                        .border_color(with_opacity(pill_hex, 0.28))
                                                        .flex()
                                                        .items_center()
                                                        .gap_1()
                                                        .tooltip(text_tooltip(pill_tip))
                                                        .text_size(ui_length(10.5))
                                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                                        .text_color(rgb(pill_hex))
                                                        .whitespace_nowrap()
                                                        .child(svg_icon(
                                                            "icons/pulse.svg",
                                                            10.5,
                                                            pill_hex,
                                                        ))
                                                        .child(pill_txt),
                                                )
                                            },
                                        )
                                        .when_some(stack_context, |row, (sid, sname)| {
                                            row.child(
                                                div()
                                                    .id("back-to-stack-overview")
                                                    .flex_none()
                                                    .h(ui_length(20.))
                                                    .px_2()
                                                    .rounded(ui_length(6.))
                                                    .bg(rgb(cap_bg))
                                                    .border_1()
                                                    .border_color(rgb(cap_border))
                                                    .flex()
                                                    .items_center()
                                                    .gap_1()
                                                    .cursor_pointer()
                                                    .text_size(ui_length(11.))
                                                    .font_weight(gpui::FontWeight::MEDIUM)
                                                    .text_color(rgb(c.accent))
                                                    .whitespace_nowrap()
                                                    .hover(|s| s.opacity(0.9))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.select_stack(sid.clone(), cx);
                                                    }))
                                                    .child(svg_icon("icons/chevron-left.svg", 11., c.accent))
                                                    .child(format!("返回 {sname} 蓝图")),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .w_full()
                                        .flex()
                                        .items_center()
                                        .gap(ui_length(8.))
                                        .min_w_0()
                                        .child(
                                            div()
                                                .min_w_0()
                                                .text_size(ui_length(20.))
                                                .font_weight(gpui::FontWeight::BOLD)
                                                .text_color(rgb(c.text))
                                                .truncate()
                                                .child(target_title),
                                        )
                                        .child(div().flex_none().child(kind_badge(&config.kind))),
                                ),
                        )
                        .child(
                            // Right: Clean Action Controls
                            div()
                                .flex_none()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap(ui_length(8.))
                                .child(
                                    div()
                                        .id("open-config-info")
                                        .w(ui_length(32.))
                                        .h(ui_length(32.))
                                        .flex_none()
                                        .rounded(ui_length(9.))
                                        .bg(rgb(c.surface))
                                        .border_1()
                                        .border_color(rgb(c.border))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .tooltip(text_tooltip(info_tip))
                                        .hover(move |s| s.bg(rgb(c.elevated)))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.open_detail_info(window, cx);
                                        }))
                                        .child(svg_icon("icons/info.svg", 13.5, c.muted)),
                                )
                                .child(
                                    div()
                                        .id("open-params-modal")
                                        .h(ui_length(32.))
                                        .px_2p5()
                                        .rounded(ui_length(9.))
                                        .bg(rgb(c.surface))
                                        .border_1()
                                        .border_color(rgb(c.border))
                                        .flex()
                                        .items_center()
                                        .gap_1p5()
                                        .cursor_pointer()
                                        .tooltip(text_tooltip(launch_preview))
                                        .hover(move |s| s.bg(rgb(c.elevated)))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.open_params_modal(window, cx);
                                        }))
                                        .child(svg_icon("icons/sliders.svg", 13., c.muted))
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_weight(gpui::FontWeight::MEDIUM)
                                                .text_color(rgb(c.text))
                                                .whitespace_nowrap()
                                                .child("启动参数"),
                                        )
                                        .when_some(
                                            custom_launch_badge,
                                            |btn, (badge_txt, badge_hex)| {
                                                btn.child(
                                                    div()
                                                        .px_1p5()
                                                        .py(px(1.))
                                                        .rounded(ui_length(5.))
                                                        .bg(with_opacity(badge_hex, 0.14))
                                                        .text_size(ui_length(10.))
                                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                                        .text_color(rgb(badge_hex))
                                                        .whitespace_nowrap()
                                                        .child(badge_txt),
                                                )
                                            },
                                        ),
                                )
                                .child(
                                    div()
                                        .id("toggle-service-inspector")
                                        .h(ui_length(32.))
                                        .px_2p5()
                                        .rounded(ui_length(9.))
                                        .bg(rgb(if inspector_open { cap_bg } else { c.surface }))
                                        .border_1()
                                        .border_color(rgb(if inspector_open {
                                            cap_border
                                        } else {
                                            c.border
                                        }))
                                        .flex()
                                        .items_center()
                                        .gap_1p5()
                                        .cursor_pointer()
                                        .tooltip(text_tooltip("展开/收起右侧运行记录抽屉"))
                                        .hover(move |s| {
                                            if inspector_open {
                                                s
                                            } else {
                                                s.bg(rgb(c.elevated))
                                            }
                                        })
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.run_history_open = !this.run_history_open;
                                            this.save_tree_state();
                                            cx.notify();
                                        }))
                                        .child(svg_icon(
                                            "icons/history.svg",
                                            13.,
                                            if inspector_open { c.accent } else { c.muted },
                                        ))
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_weight(gpui::FontWeight::MEDIUM)
                                                .text_color(rgb(if inspector_open {
                                                    c.accent
                                                } else {
                                                    c.muted
                                                }))
                                                .whitespace_nowrap()
                                                .child("运行记录"),
                                        )
                                        .when(run_count > 0, |btn| {
                                            btn.child(
                                                div()
                                                    .px_1p5()
                                                    .py(px(1.))
                                                    .rounded(ui_length(4.5))
                                                    .bg(with_opacity(c.text, 0.06))
                                                    .font_family("monospace")
                                                    .text_size(ui_length(10.))
                                                    .text_color(rgb(if inspector_open {
                                                        c.accent
                                                    } else {
                                                        c.muted
                                                    }))
                                                    .child(run_count.to_string()),
                                            )
                                        }),
                                )
                                .when(supports_watch, |actions| {
                                    let watch_tip = if watch_enabled {
                                        "源码监听已开启：保存代码后后台静默构建，编译成功自动平滑切换，编译失败保留原服务不断服（点击关闭）"
                                    } else {
                                        "开启源码监听自动热重载（编译失败不断服）"
                                    };
                                    actions.child(
                                        div()
                                            .id("toggle-source-watch")
                                            .h(ui_length(32.))
                                            .px_2p5()
                                            .rounded(ui_length(9.))
                                            .bg(rgb(if watch_enabled {
                                                cap_bg
                                            } else {
                                                c.surface
                                            }))
                                            .border_1()
                                            .border_color(rgb(if watch_enabled {
                                                cap_border
                                            } else {
                                                c.border
                                            }))
                                            .flex()
                                            .items_center()
                                            .gap_1p5()
                                            .when(!toggling_watch && self.connected, |el| {
                                                el.cursor_pointer()
                                                    .hover(move |s| {
                                                        if watch_enabled {
                                                            s
                                                        } else {
                                                            s.bg(rgb(c.elevated))
                                                        }
                                                    })
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.toggle_watch_selected(cx);
                                                    }))
                                            })
                                            .when(toggling_watch || !self.connected, |el| {
                                                el.opacity(0.6)
                                            })
                                            .tooltip(text_tooltip(watch_tip))
                                            .child(svg_icon(
                                                if watch_enabled {
                                                    "icons/eye.svg"
                                                } else {
                                                    "icons/eye-off.svg"
                                                },
                                                13.,
                                                if watch_enabled { c.accent } else { c.muted },
                                            ))
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_weight(gpui::FontWeight::MEDIUM)
                                                    .text_color(rgb(if watch_enabled {
                                                        c.accent
                                                    } else {
                                                        c.muted
                                                    }))
                                                    .whitespace_nowrap()
                                                    .child("源码监听"),
                                            ),
                                    )
                                })
                                .when(active_run.is_some(), |actions| {
                                    actions
                                        .when(supports_hotswap, |act| {
                                            act.child(spinning_secondary_button(
                                                "hotswap-config",
                                                "icons/pulse.svg",
                                                if hotswapping {
                                                    "热更新中…"
                                                } else {
                                                    "热更新"
                                                }
                                                .into(),
                                                can_hotswap,
                                                hotswapping,
                                                cx.listener(|this, _, _, cx| {
                                                    this.hotswap_selected(cx)
                                                }),
                                            ))
                                        })
                                        .child(spinning_secondary_button(
                                            "restart-config",
                                            "icons/refresh.svg",
                                            if restarting { "重启中…" } else { "重启" }.into(),
                                            can_stop,
                                            restarting,
                                            cx.listener(|this, _, _, cx| this.restart_selected(cx)),
                                        ))
                                        .child(stop_button(
                                            "stop-config",
                                            if stopping { "停止中…" } else { "停止" }.into(),
                                            can_stop,
                                            cx.listener(|this, _, _, cx| this.stop_selected(cx)),
                                        ))
                                })
                                .when(active_run.is_none(), |actions| {
                                    actions.child(run_button(
                                        "start-config",
                                        if starting {
                                            "构建中…"
                                        } else if draft_dirty {
                                            "保存并启动"
                                        } else {
                                            "启动"
                                        }
                                        .into(),
                                        can_start,
                                        starting,
                                        cx.listener(|this, _, _, cx| this.start_selected(cx)),
                                    ))
                                }),
                        ),
                )
                .child(perch_ui::components::inline_kpi_strip(&p, &hero_metrics)),
        ));

        let show_inspector = self.run_history_open;
        let inspector_slot = Rc::new(std::cell::RefCell::new(show_inspector.then(|| {
            self.render_service_inspector(layout, &config, draft_dirty, cx)
                .into_any_element()
        })));

        let detail_id = SharedString::from(format!("detail-enter-{}", config.id));
        let detail_inner = Rc::new(std::cell::RefCell::new(Some(
            div()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .px_4()
                .py_3p5()
                .gap_3()
                .flex()
                .flex_col()
                .child(hero)
                .when_some(watch_build_error_banner, |d, (changed_file, err_msg)| {
                    d.child(
                        div()
                            .px_3()
                            .py_2()
                            .rounded_md()
                            .bg(with_opacity(c.warning, 0.11))
                            .border_1()
                            .border_color(with_opacity(c.warning, 0.34))
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap_2p5()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(svg_icon("icons/alert.svg", 13.5, c.warning))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_xs()
                                            .text_color(rgb(c.text))
                                            .truncate()
                                            .child(format!(
                                                "源码监听增量编译未通过（{changed_file}），原服务实例保持不中断运行：{err_msg}"
                                            )),
                                    ),
                            )
                            .child(secondary_button(
                                "view-watch-build-log",
                                Some("icons/terminal.svg"),
                                "查看构建输出".into(),
                                true,
                                cx.listener(|this, _, _, cx| {
                                    this.set_log_stream(LogStream::Build, cx);
                                }),
                            )),
                    )
                })
                .when_some(
                    self.render_toolchain_alert_banner(Some(&config.id), false, cx),
                    |d, banner| d.child(banner),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .flex()
                        .child(self.render_console_panel(cx, compact, wide_inspector))
                        .child(animated_bool(
                            "service-inspector-anim",
                            show_inspector,
                            DURATION_FAST,
                            ease_out_cubic,
                            move |t| {
                                if t <= 0.001 && !show_inspector {
                                    return div().flex_none().into_any_element();
                                }
                                let inner = inspector_slot
                                    .borrow_mut()
                                    .take()
                                    .unwrap_or_else(|| div().into_any_element());
                                div()
                                    .ml(if t >= 0.999 && show_inspector {
                                        ui_length(12.)
                                    } else {
                                        ui_length(12. * t)
                                    })
                                    .w(if t >= 0.999 && show_inspector {
                                        ui_length(layout.inspector_width(1.))
                                    } else {
                                        ui_length(layout.inspector_width(t))
                                    })
                                    .h_full()
                                    .flex_none()
                                    .overflow_hidden()
                                    .opacity(0.45 + 0.55 * t)
                                    .child(inner)
                                    .into_any_element()
                            },
                        )),
                )
                .into_any_element(),
        )));

        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .child(animated_enter(
                detail_id,
                DURATION_FAST,
                ease_out_cubic,
                move |delta| {
                    let inner = detail_inner
                        .borrow_mut()
                        .take()
                        .unwrap_or_else(|| div().into_any_element());
                    div()
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .opacity(0.45 + 0.55 * delta)
                        .pt(lerp_px(3., 0., delta))
                        .child(inner)
                        .into_any_element()
                },
            ))
    }

    fn render_service_inspector(
        &self,
        layout: crate::gui::shell::Viewport,
        config: &Config,
        _draft_dirty: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let c = palette();
        let multi_listeners: Vec<(String, String)> = self
            .live_metrics_for_config(&config.id)
            .filter(|m| m.listeners.len() > 1)
            .map(|m| m.listeners)
            .unwrap_or_default();

        div()
            .id("service-inspector")
            .w(ui_length(layout.inspector_width(1.)))
            .h_full()
            .flex_none()
            .rounded(ui_length(14.))
            .border_1()
            .border_color(rgb(c.border))
            .bg(rgb(c.surface))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .when(!multi_listeners.is_empty(), |col| {
                col.child(
                    div()
                        .px_3p5()
                        .py_2p5()
                        .border_b_1()
                        .border_color(rgb(c.border_subtle))
                        .flex()
                        .flex_col()
                        .gap_1p5()
                        .child(
                            div()
                                .text_size(ui_length(11.))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(rgb(c.muted))
                                .child("活跃监听端口"),
                        )
                        .child(div().flex().flex_wrap().gap_1().children(
                            multi_listeners.into_iter().map(|(proto, addr)| {
                                div()
                                    .px_2()
                                    .py(px(2.))
                                    .rounded(ui_length(5.))
                                    .bg(with_opacity(c.success, 0.12))
                                    .border_1()
                                    .border_color(with_opacity(c.success, 0.25))
                                    .font_family("monospace")
                                    .text_size(ui_length(10.5))
                                    .text_color(rgb(c.success_bright))
                                    .child(format!("{proto} {addr}"))
                            }),
                        )),
                )
            })
            .child(self.render_inspector_run_history_section(cx))
    }

    fn render_toolchain_alert_banner(
        &self,
        config_id: Option<&str>,
        inset: bool,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Div> {
        let c = palette();
        let alert = self.toolchain_alert.as_ref().filter(|alert| {
            alert.config_id.is_none()
                || config_id.is_some_and(|id| alert.config_id.as_deref() == Some(id))
        })?;
        let target_env = alert.env_id.clone();
        let message = alert.message.clone();
        Some(
            div()
                .when(inset, |d| d.mx_4().mt_3p5())
                .px_3()
                .py_2p5()
                .rounded_md()
                .bg(with_opacity(c.danger, 0.12))
                .border_1()
                .border_color(with_opacity(c.danger, 0.38))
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
                        .items_center()
                        .gap_2()
                        .child(svg_icon("icons/alert.svg", 14., c.danger))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_xs()
                                .text_color(rgb(c.text))
                                .child(message),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(primary_button(
                            "workspace-goto-env",
                            None,
                            "前往安装环境".into(),
                            true,
                            cx.listener(move |this, _, window, cx| {
                                this.open_environments_settings(target_env.clone(), window, cx);
                            }),
                        ))
                        .child(secondary_button(
                            "workspace-dismiss-env-alert",
                            None,
                            "忽略".into(),
                            true,
                            cx.listener(|this, _, _, cx| {
                                this.toolchain_alert = None;
                                cx.notify();
                            }),
                        )),
                ),
        )
    }

    fn render_argument_editor(&self, cx: &mut Context<Self>) -> gpui::Div {
        let c = palette();
        let editor_key = self.active_editor_key();
        let config = self.selected_config().unwrap();
        let is_jvm = self.editor_argument_kind == ArgumentKind::Jvm;
        let needs_jvm_backend = is_jvm && config.jvm_args_source.is_empty();
        let saving = editor_key
            .as_ref()
            .is_some_and(|key| self.pending.contains(&format!("configure:{key}")));
        let loading = editor_key
            .as_ref()
            .is_some_and(|key| self.pending.contains(&format!("settings:{key}")));
        let draft = editor_key
            .as_ref()
            .filter(|_| !needs_jvm_backend)
            .and_then(|key| self.drafts.get(key));
        let inputs = draft.map(|draft| draft.inputs.clone()).unwrap_or_default();
        let inherit = draft.is_some_and(|draft| draft.inherit);
        let dirty = draft.is_some_and(|draft| draft.dirty);
        let (effective_args, source) = config.arguments(self.editor_argument_kind);
        let source = argument_source_label(source);
        let scope_hint = match self.editor_scope {
            EditorScope::Target => format!("入口「{}」· 每行对应一个 argv 元素", config.name),
            EditorScope::Project => "项目级参数 · 覆盖所属类型默认值".to_string(),
            EditorScope::Type => {
                format!(
                    "类型默认（{}）· 影响所有继承该类型的入口",
                    kind_label(&self.editor_kind)
                )
            }
        };

        let project_name_for_flow = self
            .projects
            .iter()
            .find(|p| p.id == config.project_id)
            .map(|p| p.name.clone())
            .unwrap_or_else(|| config.name.clone());
        let target_name_for_flow = self.display_target_name(config, &project_name_for_flow);
        type ScopeClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
        let flow_step = |id: &'static str,
                         scope: EditorScope,
                         title: String,
                         sub: &'static str,
                         active: bool,
                         on_click: ScopeClickHandler| {
            div()
                .id(id)
                .flex_1()
                .min_w_0()
                .px_2p5()
                .py_2()
                .rounded(ui_length(8.))
                .border_1()
                .border_color(if active {
                    with_opacity(c.accent, 0.34)
                } else {
                    rgb(c.border).into()
                })
                .bg(if active {
                    with_opacity(c.accent, 0.12)
                } else {
                    rgb(c.panel).into()
                })
                .cursor_pointer()
                .hover(move |style| {
                    if active {
                        style
                    } else {
                        style.bg(rgb(c.surface))
                    }
                })
                .on_click(move |e, w, cx| on_click(e, w, cx))
                .flex()
                .flex_col()
                .items_center()
                .gap_0p5()
                .text_center()
                .child(
                    div()
                        .w_full()
                        .text_size(ui_length(10.5))
                        .text_color(rgb(if active { c.accent } else { c.subtle_text }))
                        .truncate()
                        .child(title),
                )
                .child(
                    div()
                        .text_size(ui_length(11.))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(rgb(if active { c.accent } else { c.muted }))
                        .child(match scope {
                            EditorScope::Type => "内置 + 全局",
                            EditorScope::Project => sub,
                            EditorScope::Target => sub,
                        }),
                )
        };
        let on_flow_type: ScopeClickHandler =
            Rc::new(cx.listener(|this, _, _, cx| this.set_editor_scope(EditorScope::Type, cx)));
        let on_flow_proj: ScopeClickHandler =
            Rc::new(cx.listener(|this, _, _, cx| this.set_editor_scope(EditorScope::Project, cx)));
        let on_flow_target: ScopeClickHandler =
            Rc::new(cx.listener(|this, _, _, cx| this.set_editor_scope(EditorScope::Target, cx)));

        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .p_2p5()
                    .rounded(ui_length(10.))
                    .bg(rgb(c.panel))
                    .border_1()
                    .border_color(rgb(c.border_subtle))
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(flow_step(
                        "flow-step-type",
                        EditorScope::Type,
                        format!("{} 类型默认", kind_label(&self.editor_kind)),
                        "内置 + 全局",
                        self.editor_scope == EditorScope::Type,
                        on_flow_type,
                    ))
                    .child(div().text_xs().text_color(rgb(c.subtle_text)).child("→"))
                    .child(flow_step(
                        "flow-step-project",
                        EditorScope::Project,
                        format!("{project_name_for_flow} 项目"),
                        "项目级覆盖",
                        self.editor_scope == EditorScope::Project,
                        on_flow_proj,
                    ))
                    .child(div().text_xs().text_color(rgb(c.subtle_text)).child("→"))
                    .child(flow_step(
                        "flow-step-target",
                        EditorScope::Target,
                        target_name_for_flow,
                        "入口级覆盖",
                        self.editor_scope == EditorScope::Target,
                        on_flow_target,
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(segmented_bar(
                        "editor-scope-bar",
                        match self.editor_scope {
                            EditorScope::Type => 0,
                            EditorScope::Project => 1,
                            EditorScope::Target => 2,
                        },
                        c.surface,
                        vec![
                            segmented_tab(
                                "scope-type",
                                "类型默认",
                                self.editor_scope == EditorScope::Type,
                                true,
                                24.,
                                cx.listener(|this, _, _, cx| {
                                    this.set_editor_scope(EditorScope::Type, cx)
                                }),
                            )
                            .into_any_element(),
                            segmented_tab(
                                "scope-project",
                                "项目",
                                self.editor_scope == EditorScope::Project,
                                true,
                                24.,
                                cx.listener(|this, _, _, cx| {
                                    this.set_editor_scope(EditorScope::Project, cx)
                                }),
                            )
                            .into_any_element(),
                            segmented_tab(
                                "scope-target",
                                "启动入口",
                                self.editor_scope == EditorScope::Target,
                                true,
                                24.,
                                cx.listener(|this, _, _, cx| {
                                    this.set_editor_scope(EditorScope::Target, cx)
                                }),
                            )
                            .into_any_element(),
                        ],
                    ))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(animated_bool(
                                "params-dirty-badge-anim",
                                dirty,
                                DURATION_FAST,
                                ease_out_cubic,
                                move |t| {
                                    div()
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded_sm()
                                        .bg(lerp_color(
                                            rgb(c.surface),
                                            with_opacity(c.warning, 0.16),
                                            t,
                                        ))
                                        .text_xs()
                                        .text_color(lerp_color(rgb(c.muted), rgb(c.warning), t))
                                        .child(if needs_jvm_backend {
                                            "后台版本过旧"
                                        } else if dirty {
                                            "未保存"
                                        } else {
                                            "已保存"
                                        })
                                        .into_any_element()
                                },
                            ))
                            .when(!needs_jvm_backend, |row| {
                                row.child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(c.subtle_text))
                                        .whitespace_nowrap()
                                        .child(format!("生效来源：{source}")),
                                )
                            }),
                    ),
            )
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
                            .px_3p5()
                            .py_2p5()
                            .bg(rgb(c.panel))
                            .border_b_1()
                            .border_color(rgb(c.border_subtle))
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
                                    .child(argument_kind_bar(
                                        "editor-argument-kind-bar",
                                        self.editor_supports_jvm(),
                                        self.editor_argument_kind,
                                        |this, kind, cx| {
                                            this.editor_argument_kind = kind;
                                            this.ensure_active_editor(cx);
                                            cx.notify();
                                        },
                                        cx,
                                    ))
                                    .when(self.editor_scope == EditorScope::Type, |row| {
                                        let kinds = crate::adapter::BUILTIN_KINDS;
                                        let selected_idx = kinds
                                            .iter()
                                            .position(|item| *item == self.editor_kind)
                                            .unwrap_or(0);
                                        row.child(segmented_bar(
                                            "argument-kind-bar",
                                            selected_idx,
                                            c.background,
                                            kinds
                                                .iter()
                                                .copied()
                                                .map(|kind| {
                                                    segmented_tab(
                                                        SharedString::from(format!(
                                                            "argument-kind-{kind}"
                                                        )),
                                                        kind_label(kind),
                                                        self.editor_kind == kind,
                                                        true,
                                                        24.,
                                                        cx.listener(move |this, _, _, cx| {
                                                            this.set_editor_kind(kind.into(), cx)
                                                        }),
                                                    )
                                                    .into_any_element()
                                                })
                                                .collect(),
                                        ))
                                    }),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_1p5()
                                    .when(dirty, |container| {
                                        let on_discard = cx.listener(|this, _, _, cx| {
                                            this.discard_active_draft(cx)
                                        });
                                        let on_discard = Rc::new(on_discard);
                                        container.child(animated_enter(
                                            "discard-arguments-enter",
                                            DURATION_FAST,
                                            ease_out_cubic,
                                            move |delta| {
                                                let on_discard = Rc::clone(&on_discard);
                                                div()
                                                    .opacity(delta)
                                                    .child(secondary_button(
                                                        "discard-arguments",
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
                                    .when(
                                        self.editor_scope != EditorScope::Type && draft.is_some(),
                                        |container| {
                                            container.child(secondary_button(
                                                "toggle-inheritance",
                                                None,
                                                if inherit { "自定义" } else { "恢复继承" }.into(),
                                                !saving,
                                                cx.listener(|this, _, _, cx| {
                                                    this.toggle_inheritance(cx)
                                                }),
                                            ))
                                        },
                                    )
                                    .when(is_jvm, |container| {
                                        let paste_key = editor_key.clone();
                                        container.child(secondary_button(
                                            "paste-jvm-arguments",
                                            Some("icons/copy.svg"),
                                            "批量粘贴".into(),
                                            !saving && draft.is_some(),
                                            cx.listener(move |this, _, _, cx| {
                                                if let Some(key) = &paste_key {
                                                    this.paste_jvm_arguments(key, cx);
                                                }
                                            }),
                                        ))
                                    })
                                    .when(
                                        is_jvm
                                            && self.editor_scope == EditorScope::Type
                                            && editor_key
                                                .as_ref()
                                                .and_then(|key| self.scope_settings.get(key))
                                                .is_some_and(Option::is_some),
                                        |container| {
                                            let reset_key = editor_key.clone();
                                            container.child(secondary_button(
                                                "reset-jvm-type-arguments",
                                                None,
                                                "恢复默认".into(),
                                                !saving && !dirty,
                                                cx.listener(move |this, _, _, cx| {
                                                    if let Some(draft) = reset_key
                                                        .as_ref()
                                                        .and_then(|key| this.drafts.get_mut(key))
                                                    {
                                                        draft.inputs.clear();
                                                        draft.inherit = true;
                                                        draft.dirty = true;
                                                    }
                                                    cx.notify();
                                                }),
                                            ))
                                        },
                                    )
                                    .child(secondary_button(
                                        "add-argument",
                                        Some("icons/plus.svg"),
                                        "添加".into(),
                                        !saving && draft.is_some() && !inherit,
                                        cx.listener(|this, _, _, cx| this.add_argument(cx)),
                                    ))
                                    .child(save_button(
                                        "save-arguments",
                                        dirty,
                                        saving,
                                        !saving && draft.is_some(),
                                        cx.listener(|this, _, _, cx| {
                                            this.save_arguments(false, cx)
                                        }),
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .p_3p5()
                            .flex()
                            .flex_col()
                            .gap_2p5()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(c.muted))
                                    .child(scope_hint),
                            )
                            .when(is_jvm, |container| {
                                container.child(
                                    div()
                                        .px_2p5()
                                        .py_1p5()
                                        .rounded_sm()
                                        .bg(rgb(c.background))
                                        .text_xs()
                                        .text_color(rgb(c.muted))
                                        .child(if needs_jvm_backend {
                                            IpcError::JVM_UPDATE_MESSAGE
                                        } else {
                                            JVM_ARGUMENTS_HINT
                                        }),
                                )
                            })
                            .when(loading, |container| {
                                container.child(
                                    div()
                                        .py_4()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .gap_2()
                                        .child(spinning_icon(
                                            "arg-loading-spin",
                                            true,
                                            "icons/refresh.svg",
                                            13.,
                                            c.accent,
                                        ))
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(rgb(c.muted))
                                                .child("正在读取参数…"),
                                        ),
                                )
                            })
                            .when(!loading && !needs_jvm_backend, |container| {
                                let mode_id = SharedString::from(format!(
                                    "arg-mode-{}-{}",
                                    editor_key.as_deref().unwrap_or("none"),
                                    if inherit { "inherit" } else { "custom" }
                                ));
                                let mode_content = if inherit {
                                    div()
                                        .id("inherited-arguments")
                                        .max_h(ui_length(240.))
                                        .overflow_y_scroll()
                                        .p_3()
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
                                                .text_color(rgb(c.subtle_text))
                                                .child(match self.editor_argument_kind {
                                                    ArgumentKind::Jvm => "当前入口生效的额外 JVM 参数",
                                                    ArgumentKind::Env => "当前入口生效的环境变量",
                                                    ArgumentKind::App => "当前入口生效的应用参数",
                                                }),
                                        )
                                        .when(effective_args.is_empty(), |container| {
                                            container.child(
                                                div()
                                                    .text_xs()
                                                    .font_family("monospace")
                                                    .text_color(rgb(c.muted))
                                                    .child(if is_jvm {
                                                        "（无额外参数）"
                                                    } else {
                                                        "（无参数）"
                                                    }),
                                            )
                                        })
                                        .children(effective_args.iter().enumerate().map(
                                            |(index, arg)| {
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
                                                            .text_xs()
                                                            .font_family("monospace")
                                                            .text_color(rgb(c.text))
                                                            .child(arg.clone()),
                                                    )
                                            },
                                        ))
                                        .into_any_element()
                                } else {
                                    div()
                                        .id("argument-list")
                                        .max_h(ui_length(260.))
                                        .overflow_y_scroll()
                                        .flex()
                                        .flex_col()
                                        .gap_1p5()
                                        .when(inputs.is_empty() && draft.is_some(), |container| {
                                            container.child(
                                                div()
                                                    .p_3()
                                                    .rounded_md()
                                                    .bg(rgb(c.background))
                                                    .border_1()
                                                    .border_color(rgb(c.border_subtle))
                                                    .text_xs()
                                                    .text_color(rgb(c.muted))
                                                    .child("当前自定义为空列表（0 个参数），点击「添加」新增 argv 项。"),
                                            )
                                        })
                                        .children(inputs.iter().enumerate().map(|(index, input)| {
                                            let row_id = ("editor-arg-row", input.entity_id());
                                            let input_clone = input.clone();
                                            let on_remove = Rc::new(cx.listener(move |this, _, _, cx| {
                                                this.remove_argument(index, cx);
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
                                                                .child(input_clone.clone()),
                                                        )
                                                        .child(icon_button(
                                                            SharedString::from(format!(
                                                                "remove-argument-{index}"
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
                                        .into_any_element()
                                };
                                let slot = Rc::new(std::cell::RefCell::new(Some(mode_content)));
                                container.child(animated_enter(
                                    mode_id,
                                    DURATION_FAST,
                                    ease_out_cubic,
                                    move |delta| {
                                        let inner = slot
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
    }

    fn render_params_modal(
        &self,
        layout: crate::gui::shell::Viewport,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (modal_width, modal_height) = layout.params_size();
        let c = palette();
        let open = self.params_modal_open && self.selected_config().is_some();
        let subtitle = self
            .selected_config()
            .map(|config| {
                let project_name = self
                    .projects
                    .iter()
                    .find(|project| project.id == config.project_id)
                    .map(|project| project.name.clone())
                    .unwrap_or_else(|| config.name.clone());
                let target_title = self.display_target_name(config, &project_name);
                format!("{project_name} · {target_title}")
            })
            .unwrap_or_default();
        let show_body =
            (open || self.params_modal_active.get()) && self.selected_config().is_some();
        let body = if show_body {
            Some(self.render_argument_editor(cx))
        } else {
            None
        };
        let body_slot = Rc::new(std::cell::RefCell::new(body));
        let params_focus = self.params_focus.clone();
        let on_close_backdrop = Rc::new(cx.listener(|this, _, window, cx| {
            this.close_params_modal(window, cx);
        }));
        let on_close_btn = Rc::new(cx.listener(|this, _, window, cx| {
            this.close_params_modal(window, cx);
        }));

        let inner_corners = self.window_inner_corners;
        animated_presence(
            "params-modal-presence",
            open,
            DURATION_STANDARD,
            DURATION_FAST,
            move |progress, is_open| {
                let on_close_backdrop = Rc::clone(&on_close_backdrop);
                let on_close_btn = Rc::clone(&on_close_btn);
                let body_slot = Rc::clone(&body_slot);
                let params_focus = params_focus.clone();
                let inner = body_slot.borrow_mut().take().unwrap_or_else(div);

                apply_stateful_corners(
                    div().id("params-modal-backdrop").absolute().inset_0(),
                    inner_corners,
                )
                .p_5()
                .bg(Hsla::from(rgba(0x00000088)).opacity(progress))
                .flex()
                .items_center()
                .justify_center()
                .when(is_open, |backdrop| {
                    backdrop
                        .occlude()
                        .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                            on_close_backdrop(event, window, cx)
                        })
                })
                .child(
                    div()
                        .id("params-modal")
                        .track_focus(&params_focus)
                        .opacity(progress)
                        .mt(lerp_px(18., 0., progress))
                        .mb(lerp_px(-18., 0., progress))
                        .w(ui_length(modal_width))
                        .h(ui_length(modal_height))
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
                        .when(is_open, |modal| {
                            modal.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        })
                        .child(
                            div()
                                .h(ui_length(52.))
                                .px_5()
                                .flex()
                                .items_center()
                                .justify_between()
                                .border_b_1()
                                .border_color(rgb(c.border))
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
                                                .bg(with_opacity(c.accent, 0.14))
                                                .border_1()
                                                .border_color(with_opacity(c.accent, 0.28))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .child(svg_icon(
                                                    "icons/sliders.svg",
                                                    15.,
                                                    c.accent,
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
                                                        .text_color(rgb(c.text))
                                                        .child("启动参数配置"),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(rgb(c.subtle_text))
                                                        .truncate()
                                                        .child(subtitle.clone()),
                                                ),
                                        ),
                                )
                                .child(icon_button(
                                    "close-params-modal",
                                    "icons/x.svg",
                                    "关闭",
                                    is_open,
                                    move |event, window, cx| on_close_btn(event, window, cx),
                                )),
                        )
                        .child(
                            div()
                                .id("params-modal-content")
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .bg(rgb(c.background))
                                .p_5()
                                .child(inner),
                        ),
                )
                .into_any_element()
            },
        )
        .track_active(Rc::clone(&self.params_modal_active))
    }

    fn render_detail_info_modal(
        &self,
        layout: crate::gui::shell::Viewport,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let c = palette();
        let config = self.selected_config().cloned();
        let open = self.detail_info_open && config.is_some();
        let show_body = open || self.detail_info_modal_active.get();
        let body = show_body.then_some(config).flatten().map(|config| {
            let project = self
                .projects
                .iter()
                .find(|project| project.id == config.project_id);
            let project_name = project
                .map(|project| project.name.clone())
                .unwrap_or_else(|| config.name.clone());
            let project_path = project
                .map(|project| project.path.clone())
                .unwrap_or_else(|| config.root.clone());
            let group_name = self
                .groups
                .iter()
                .find(|group| {
                    group
                        .projects
                        .iter()
                        .any(|member| member.id == config.project_id)
                })
                .map(|group| group.name.clone());
            let location = match group_name {
                Some(group) => format!("{group} / {project_name}"),
                None => project_name.clone(),
            };
            let target_title = self.display_target_name(&config, &project_name);
            let copy_path = project_path.clone();
            let copy_root = config.root.clone();
            let has_distinct_root = !config.root.is_empty() && config.root != project_path;
            let active_run = config.current_run.clone();

            let mut content = div()
                .flex()
                .flex_col()
                .gap_4()
                .child(
                    settings::settings_card("入口信息")
                        .child(settings::kv_row("所属项目", location))
                        .child(div().h(px(1.)).bg(rgb(c.border_subtle)))
                        .child(settings::kv_row("入口名称", config.name.clone()))
                        .when(!config.bin.is_empty(), |card| {
                            card.child(div().h(px(1.)).bg(rgb(c.border_subtle)))
                                .child(settings::kv_row("入口标识", config.bin.clone()))
                        })
                        .child(div().h(px(1.)).bg(rgb(c.border_subtle)))
                        .child(settings::kv_row("项目类型", kind_label(&config.kind))),
                )
                .child(
                    settings::settings_card("目录路径")
                        .child(settings::copyable_path_row(
                            "copy-header-path",
                            "项目源码目录",
                            None,
                            project_path,
                            Some(copy_path.clone()),
                            cx.listener(move |this, _, _, cx| {
                                this.copy_text(copy_path.clone(), "项目目录路径已复制", cx);
                            }),
                        ))
                        .when(has_distinct_root, |card| {
                            card.child(settings::copyable_path_row(
                                "copy-header-root",
                                "构建根目录",
                                None,
                                config.root.clone(),
                                Some(copy_root.clone()),
                                cx.listener(move |this, _, _, cx| {
                                    this.copy_text(copy_root.clone(), "构建根目录已复制", cx);
                                }),
                            ))
                        }),
                );

            if let Some(run) = active_run {
                content = content.child(
                    settings::settings_card("当前运行实例")
                        .child(settings::kv_row("运行 ID", run.id))
                        .child(div().h(px(1.)).bg(rgb(c.border_subtle)))
                        .child(settings::kv_row("当前状态", status_label(&run.status)))
                        .when(!run.detail.is_empty(), |card| {
                            card.child(div().h(px(1.)).bg(rgb(c.border_subtle)))
                                .child(settings::kv_row("状态详情", run.detail))
                        }),
                );
            }

            (target_title, content)
        });
        let subtitle = body
            .as_ref()
            .map(|(title, _)| title.clone())
            .unwrap_or_default();
        let content_slot = Rc::new(std::cell::RefCell::new(body.map(|(_, card)| card)));
        let detail_info_focus = self.detail_info_focus.clone();
        let on_close_backdrop = Rc::new(cx.listener(|this, _, window, cx| {
            this.close_detail_info(window, cx);
        }));
        let on_close_btn = Rc::new(cx.listener(|this, _, window, cx| {
            this.close_detail_info(window, cx);
        }));

        let inner_corners = self.window_inner_corners;
        animated_presence(
            "detail-info-modal-presence",
            open,
            DURATION_STANDARD,
            DURATION_FAST,
            move |progress, is_open| {
                let on_close_backdrop = Rc::clone(&on_close_backdrop);
                let on_close_btn = Rc::clone(&on_close_btn);
                let content_slot = Rc::clone(&content_slot);
                let detail_info_focus = detail_info_focus.clone();
                let inner = content_slot.borrow_mut().take().unwrap_or_else(div);

                apply_stateful_corners(
                    div().id("detail-info-modal-backdrop").absolute().inset_0(),
                    inner_corners,
                )
                .p_5()
                .bg(Hsla::from(rgba(0x00000088)).opacity(progress))
                .flex()
                .items_center()
                .justify_center()
                .when(is_open, |backdrop| {
                    backdrop
                        .occlude()
                        .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                            on_close_backdrop(event, window, cx)
                        })
                })
                .child(
                    div()
                        .id("detail-info-modal")
                        .track_focus(&detail_info_focus)
                        .opacity(progress)
                        .mt(lerp_px(18., 0., progress))
                        .mb(lerp_px(-18., 0., progress))
                        .w(ui_length(layout.info_width()))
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
                        .when(is_open, |modal| {
                            modal.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        })
                        .child(
                            div()
                                .h(ui_length(52.))
                                .px_5()
                                .flex()
                                .items_center()
                                .justify_between()
                                .border_b_1()
                                .border_color(rgb(c.border))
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
                                                .bg(with_opacity(c.accent, 0.14))
                                                .border_1()
                                                .border_color(with_opacity(c.accent, 0.28))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .child(svg_icon("icons/box.svg", 15., c.accent)),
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
                                                        .text_color(rgb(c.text))
                                                        .child("入口详情"),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(rgb(c.subtle_text))
                                                        .truncate()
                                                        .child(subtitle.clone()),
                                                ),
                                        ),
                                )
                                .child(icon_button(
                                    "close-detail-info-modal",
                                    "icons/x.svg",
                                    "关闭",
                                    is_open,
                                    move |event, window, cx| on_close_btn(event, window, cx),
                                )),
                        )
                        .child(
                            div()
                                .id("detail-info-modal-content")
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .rounded_b(ui_length(11.))
                                .bg(rgb(c.background))
                                .p_5()
                                .child(inner),
                        ),
                )
                .into_any_element()
            },
        )
        .track_active(Rc::clone(&self.detail_info_modal_active))
    }

    fn open_log_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_config_id.is_none()
            || self.settings_open
            || self.params_modal_open
            || self.runtime_dashboard.is_open()
            || self.close_prompt.is_some()
        {
            return;
        }
        self.log_search_open = true;
        window.focus(&self.log_search_input.focus_handle(cx), cx);
        self.sync_log_search(false, cx);
        cx.notify();
    }

    fn close_log_search(&mut self, cx: &mut Context<Self>) {
        if !self.log_search_open {
            return;
        }
        self.log_search_open = false;
        if let Some(console) = &self.logs {
            console.update(cx, |console, cx| {
                console.set_search(String::new(), self.log_search_case_sensitive, false, cx);
            });
        }
        cx.notify();
    }

    fn sync_log_search(&mut self, jump: bool, cx: &mut Context<Self>) {
        let query = if self.log_search_open {
            self.log_search_input.read(cx).text()
        } else {
            String::new()
        };
        let case_sensitive = self.log_search_case_sensitive;
        if let Some(console) = &self.logs {
            console.update(cx, |console, cx| {
                console.set_search(query, case_sensitive, jump, cx);
            });
        }
        cx.notify();
    }

    fn toggle_log_search_case(&mut self, cx: &mut Context<Self>) {
        self.log_search_case_sensitive = !self.log_search_case_sensitive;
        self.sync_log_search(true, cx);
    }

    fn log_search_next(&mut self, cx: &mut Context<Self>) {
        if let Some(console) = &self.logs {
            console.update(cx, |console, cx| console.next_search_match(cx));
            cx.notify();
        }
    }

    fn log_search_prev(&mut self, cx: &mut Context<Self>) {
        if let Some(console) = &self.logs {
            console.update(cx, |console, cx| console.prev_search_match(cx));
            cx.notify();
        }
    }

    fn render_log_search_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let c = palette();
        let query = self.log_search_input.read(cx).text();
        let (active_idx, total) = self
            .logs
            .as_ref()
            .map(|console| console.read(cx).search_match_summary())
            .unwrap_or((0, 0));
        let case_sensitive = self.log_search_case_sensitive;
        let has_matches = total > 0;
        let status_label = if query.is_empty() {
            String::new()
        } else if total == 0 {
            "无匹配".to_owned()
        } else {
            format!("{active_idx} / {total}")
        };
        type LogSearchNavClick = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
        let nav_btn = |id: &'static str,
                       up: bool,
                       tip: &'static str,
                       enabled: bool,
                       on_click: LogSearchNavClick| {
            let icon_color = if enabled { c.text } else { c.muted };
            let arrow = gpui::svg()
                .path("icons/chevron-down.svg")
                .size(ui_length(13.))
                .text_color(rgb(icon_color))
                .when(up, |s| {
                    s.with_transformation(gpui::Transformation::rotate(gpui::radians(
                        std::f32::consts::PI,
                    )))
                });
            div()
                .id(id)
                .w(ui_length(24.))
                .h(ui_length(24.))
                .rounded_sm()
                .flex()
                .items_center()
                .justify_center()
                .tooltip(text_tooltip(tip))
                .when(enabled, |el| {
                    el.cursor_pointer()
                        .hover(move |s| s.bg(rgb(c.hover)))
                        .on_click(move |ev, window, cx| on_click(ev, window, cx))
                })
                .child(arrow)
        };

        animated_collapse(
            "log-search-bar-collapse",
            self.log_search_open && self.selected_run_id.is_some(),
            DURATION_FAST,
            div()
                .id("log-search-bar")
                .px_3p5()
                .py_1p5()
                .flex()
                .items_center()
                .gap_2()
                .bg(rgb(c.surface))
                .border_b_1()
                .border_color(rgb(c.border_subtle))
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                    match event.keystroke.key.as_str() {
                        "enter" => {
                            if event.keystroke.modifiers.shift {
                                this.log_search_prev(cx);
                            } else {
                                this.log_search_next(cx);
                            }
                            cx.stop_propagation();
                        }
                        "escape" => {
                            this.close_log_search(cx);
                            cx.stop_propagation();
                        }
                        _ => {}
                    }
                }))
                .child(
                    div()
                        .flex_1()
                        .max_w(ui_length(320.))
                        .h(ui_length(28.))
                        .px_2()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .rounded_md()
                        .bg(rgb(c.input_bg))
                        .border_1()
                        .border_color(rgb(c.border))
                        .child(svg_icon("icons/search.svg", 13., c.subtle_text))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(self.log_search_input.clone()),
                        )
                        .when(!query.is_empty(), |row| {
                            row.child(icon_button(
                                "log-search-clear",
                                "icons/x.svg",
                                "清空搜索词",
                                true,
                                cx.listener(|this, _, _, cx| {
                                    this.log_search_input
                                        .update(cx, |input, cx| input.clear(cx));
                                    this.sync_log_search(false, cx);
                                }),
                            ))
                        }),
                )
                .child(
                    div()
                        .id("log-search-case-toggle")
                        .h(ui_length(24.))
                        .px_1p5()
                        .rounded_sm()
                        .border_1()
                        .border_color(rgb(if case_sensitive { c.accent } else { c.border }))
                        .bg(if case_sensitive {
                            with_opacity(c.accent, 0.16)
                        } else {
                            rgb(c.surface).into()
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .font_family("monospace")
                        .text_xs()
                        .text_color(rgb(if case_sensitive { c.accent } else { c.muted }))
                        .cursor_pointer()
                        .tooltip(text_tooltip("区分大小写"))
                        .hover(move |s| s.bg(rgb(c.hover)))
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_log_search_case(cx)))
                        .child("Aa"),
                )
                .when(!status_label.is_empty(), |bar| {
                    bar.child(
                        div()
                            .min_w(ui_length(52.))
                            .font_family("monospace")
                            .text_xs()
                            .text_color(rgb(if has_matches { c.muted } else { c.warning }))
                            .whitespace_nowrap()
                            .child(status_label),
                    )
                })
                .child(nav_btn(
                    "log-search-prev",
                    true,
                    "上一个匹配 (Shift+Enter)",
                    has_matches,
                    Box::new(cx.listener(|this, _, _, cx| this.log_search_prev(cx))),
                ))
                .child(nav_btn(
                    "log-search-next",
                    false,
                    "下一个匹配 (Enter)",
                    has_matches,
                    Box::new(cx.listener(|this, _, _, cx| this.log_search_next(cx))),
                ))
                .child(div().flex_1())
                .child(icon_button(
                    "log-search-close",
                    "icons/x.svg",
                    "关闭搜索 (Esc)",
                    true,
                    cx.listener(|this, _, _, cx| this.close_log_search(cx)),
                )),
        )
    }

    fn toggle_log_level_menu(&mut self, cx: &mut Context<Self>) {
        self.log_level_menu_index = if self.log_level_menu_index.is_some() {
            None
        } else {
            LogLevelFilter::OPTIONS
                .iter()
                .position(|level| *level == self.log_level_filter)
        };
        cx.notify();
    }

    fn select_log_level(&mut self, level: LogLevelFilter, cx: &mut Context<Self>) {
        self.log_level_menu_index = None;
        self.log_level_filter = level;
        if let Some(console) = &self.logs {
            console.update(cx, |console, cx| console.set_filter(level, cx));
        }
        cx.notify();
    }

    fn render_log_level_filter(&self, cx: &mut Context<Self>) -> gpui::Div {
        let c = palette();
        let bounds = Rc::new(std::cell::Cell::new(gpui::Bounds::<Pixels>::default()));
        let trigger_bounds = bounds.clone();
        let mut field = div().flex().flex_col();
        field.style().align_self = Some(gpui::AlignSelf::Stretch);
        field
            .relative()
            .flex_none()
            .on_children_prepainted(move |children, _, _| trigger_bounds.set(children[0]))
            .child(
                div()
                    .id("log-level-picker")
                    .tab_index(0)
                    .flex_1()
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(c.border))
                    .bg(rgb(c.surface))
                    .text_xs()
                    .whitespace_nowrap()
                    .cursor_pointer()
                    .hover(move |style| style.bg(rgb(c.hover)))
                    .when(is_keyboard_focus_visible(cx), |el| {
                        el.focus(move |style| style.border_color(rgb(c.accent)))
                    })
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_log_level_menu(cx)))
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                        let options = LogLevelFilter::OPTIONS;
                        match (this.log_level_menu_index, event.keystroke.key.as_str()) {
                            (None, "enter" | "space" | "down" | "up") => {
                                this.toggle_log_level_menu(cx)
                            }
                            (Some(i), "enter" | "space") => this.select_log_level(options[i], cx),
                            (Some(i), "down") => {
                                this.log_level_menu_index = Some((i + 1).min(options.len() - 1))
                            }
                            (Some(i), "up") => {
                                this.log_level_menu_index = Some(i.saturating_sub(1))
                            }
                            (Some(_), "escape") => this.log_level_menu_index = None,
                            (Some(_), "tab") => {
                                this.log_level_menu_index = None;
                                cx.notify();
                                return;
                            }
                            _ => return,
                        }
                        cx.notify();
                        cx.stop_propagation();
                    }))
                    .child(if self.log_level_filter == LogLevelFilter::All {
                        "全部级别".to_string()
                    } else {
                        format!("级别: {}", self.log_level_filter.label())
                    })
                    .child(svg_icon("icons/chevron-down.svg", 12., c.muted)),
            )
            .when_some(self.log_level_menu_index, |field, active| {
                let menu = div()
                    .id("log-level-menu")
                    .occlude()
                    .w(ui_length(128.))
                    .p_1()
                    .flex()
                    .flex_col()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(c.border))
                    .bg(rgb(c.surface))
                    .shadow_lg()
                    .on_mouse_down_out(cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                        if !bounds.get().contains(&event.position) {
                            this.log_level_menu_index = None;
                            cx.notify();
                        }
                    }))
                    .children(
                        LogLevelFilter::OPTIONS
                            .into_iter()
                            .enumerate()
                            .map(|(i, level)| {
                                div()
                                    .id(("log-level-option", i))
                                    .h(ui_length(26.))
                                    .px_2()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .rounded_sm()
                                    .text_xs()
                                    .cursor_pointer()
                                    .when(i == active, |el| el.bg(rgb(c.selection)))
                                    .hover(move |style| style.bg(rgb(c.hover)))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.select_log_level(level, cx)
                                    }))
                                    .child(level.label())
                                    .when(self.log_level_filter == level, |el| {
                                        el.child(svg_icon("icons/check.svg", 12., c.accent))
                                    })
                            }),
                    );
                field.child(
                    div()
                        .absolute()
                        .top(gpui::relative(1.))
                        .left_0()
                        .mt_1()
                        .child(gpui::deferred(anchored().child(menu))),
                )
            })
    }

    fn render_console_panel(
        &self,
        cx: &mut Context<Self>,
        compact: bool,
        wide_inspector: bool,
    ) -> impl IntoElement {
        let c = palette();
        let zoom = self.appearance.zoom_factor();
        let terminal_size = px(f32::from(self.appearance.terminal_font_size) * zoom);
        let terminal_family = self
            .appearance
            .terminal_font_family
            .clone()
            .map(SharedString::from)
            .unwrap_or_else(|| self.default_terminal_font.clone());
        let selected_run = self.selected_run().cloned();
        let selected_run_active = selected_run
            .as_ref()
            .is_some_and(|run| is_active_status(&run.status));
        let current_live_run_id = self
            .selected_config()
            .and_then(|cfg| cfg.current_run.as_ref())
            .map(|r| r.id.clone());
        let viewing_historical_run = selected_run.as_ref().is_some_and(|run| {
            current_live_run_id.as_deref() != Some(run.id.as_str()) && !selected_run_active
        });
        let show_run_notice_bar = selected_run.as_ref().is_some_and(|run| {
            viewing_historical_run || (run.status == "failed" && !run.detail.is_empty())
        });
        let stream_idx = LogStream::ALL
            .iter()
            .position(|s| *s == self.log_stream)
            .unwrap_or(0);
        let logs = self.logs.as_ref().map(|console| console.read(cx));
        let has_output = logs.is_some_and(|logs| logs.has_output());
        let filtered_empty = !has_output && logs.is_some_and(|console| console.has_source());
        let _ = wide_inspector;

        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .rounded(ui_length(14.))
            .border_1()
            .border_color(rgb(c.border))
            .flex()
            .flex_col()
            .bg(rgb(c.console_bg))
            .overflow_hidden()
            .child(
                div()
                    .id("logs-toolbar")
                    .min_h(ui_length(44.))
                    .px_3p5()
                    .py_1p5()
                    .flex_none()
                    .overflow_x_scroll()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2p5()
                    .border_b_1()
                    .border_color(rgb(c.border_subtle))
                    .bg(rgb(c.surface))
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap_2p5()
                            .child(segmented_bar(
                                "console-stream-bar",
                                stream_idx,
                                c.surface,
                                LogStream::ALL
                                    .into_iter()
                                    .map(|stream| {
                                        let label = if compact {
                                            match stream {
                                                LogStream::Build => "构建",
                                                LogStream::Stdout => "输出",
                                                LogStream::Stderr => "错误",
                                            }
                                        } else {
                                            stream.label()
                                        };
                                        segmented_tab(
                                            SharedString::from(format!(
                                                "stream-{}",
                                                stream.as_str()
                                            )),
                                            label,
                                            self.log_stream == stream,
                                            true,
                                            25.,
                                            cx.listener(move |this, _, _, cx| {
                                                this.set_log_stream(stream, cx);
                                            }),
                                        )
                                        .into_any_element()
                                    })
                                    .collect(),
                            ))
                            .when(self.selected_run_id.is_some(), |row| {
                                row.child(
                                    div()
                                        .h(ui_length(27.))
                                        .flex()
                                        .items_center()
                                        .child(self.render_log_level_filter(cx)),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(
                                div()
                                    .id("logs-follow-wrap")
                                    .mr_1()
                                    .px(ui_length(7.))
                                    .py(ui_length(3.))
                                    .rounded(ui_length(8.))
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(rgb(c.hover)))
                                    .tooltip(text_tooltip("自动滚动跟随最新日志输出"))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.toggle_log_follow(cx);
                                    }))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(rgb(c.muted))
                                            .whitespace_nowrap()
                                            .child("跟随"),
                                    )
                                    .child(toggle_switch(
                                        "logs-follow-output",
                                        self.is_following_logs(cx),
                                        |_, _, _| {},
                                    )),
                            )
                            .child(icon_button(
                                "search-logs",
                                "icons/search.svg",
                                "搜索日志 (Ctrl/Cmd+F)",
                                self.selected_run_id.is_some(),
                                cx.listener(|this, _, window, cx| {
                                    if this.log_search_open {
                                        this.close_log_search(cx);
                                    } else {
                                        this.open_log_search(window, cx);
                                    }
                                }),
                            ))
                            .child(icon_button(
                                "copy-logs",
                                "icons/copy.svg",
                                "复制日志",
                                has_output,
                                cx.listener(move |this, _, _, cx| {
                                    if let Some(logs) = &this.logs {
                                        let text = logs.read(cx).text().to_owned();
                                        this.copy_text(text, "当前日志已复制到剪贴板", cx);
                                    }
                                }),
                            ))
                            .child(spinning_icon_button(
                                "refresh-logs",
                                "icons/refresh.svg",
                                "刷新日志",
                                self.selected_run_id.is_some() && !self.logs_loading,
                                self.logs_loading,
                                cx.listener(|this, event: &ClickEvent, window, cx| {
                                    if event.mouse_position().is_some()
                                        && let Some(console) = this.logs.clone()
                                    {
                                        console.update(cx, |c, cx| c.focus_selection(window, cx));
                                    }
                                    this.load_logs(cx);
                                }),
                            )),
                    ),
            )
            .child(self.render_log_search_bar(cx))
            .when_some(selected_run.filter(|_| show_run_notice_bar), |panel, run| {
                let status_color = status_indicator_color(&run.status);
                let run_id = run.id.clone();
                let run_id_copy = run.id.clone();
                let summary = if !run.detail.is_empty() {
                    format!("· {}", run.detail)
                } else {
                    format!("· 历史记录（{}）", status_label(&run.status))
                };
                panel.child(
                    div()
                        .min_h(ui_length(28.))
                        .px_3p5()
                        .py_1()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap_2()
                        .bg(rgb(c.background))
                        .border_b_1()
                        .border_color(rgb(c.border_subtle))
                        .child(pulse_dot(
                            "logs-header-run-dot",
                            status_color,
                            selected_run_active,
                            5.5,
                        ))
                        .child(
                            div()
                                .font_family("monospace")
                                .text_size(ui_length(11.))
                                .text_color(rgb(c.muted))
                                .whitespace_nowrap()
                                .child(run_id),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(ui_length(11.))
                                .text_color(rgb(c.subtle_text))
                                .truncate()
                                .child(summary),
                        )
                        .when_some(current_live_run_id, |bar, live_id| {
                            bar.child(
                                div()
                                    .id("return-to-live-run")
                                    .px_2()
                                    .py_0p5()
                                    .rounded_sm()
                                    .cursor_pointer()
                                    .text_size(ui_length(11.))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(rgb(c.success_bright))
                                    .whitespace_nowrap()
                                    .hover(move |s| s.bg(with_opacity(c.success, 0.12)))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.select_run(live_id.clone(), cx);
                                    }))
                                    .child("返回当前运行"),
                            )
                        })
                        .child(
                            div()
                                .id("copy-log-run-id")
                                .tab_index(0)
                                .px_1p5()
                                .py_0p5()
                                .rounded_sm()
                                .cursor_pointer()
                                .text_size(ui_length(11.))
                                .text_color(rgb(c.accent))
                                .whitespace_nowrap()
                                .hover(move |style| style.bg(with_opacity(c.accent, 0.12)))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.copy_text(
                                        run_id_copy.clone(),
                                        "运行 ID 已复制到剪贴板",
                                        cx,
                                    );
                                }))
                                .child("复制 ID"),
                        ),
                )
            })
            .child({
                let pane_id = SharedString::from(format!(
                    "log-pane-{}-{}",
                    self.selected_run_id.as_deref().unwrap_or("none"),
                    self.log_stream.as_str()
                ));
                let logs_loading = self.logs_loading;
                let has_run = self.selected_run_id.is_some();
                let logs_data = self.logs.clone();
                animated_enter(pane_id, DURATION_FAST, ease_out_cubic, move |delta| {
                    if let Some(logs) = logs_data.clone().filter(|_| has_output) {
                        return div()
                            .opacity(0.45 + 0.55 * delta)
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .bg(rgb(c.console_bg))
                            .text_color(rgb(c.text))
                            .text_size(terminal_size)
                            .font_family(terminal_family.clone())
                            .child(logs)
                            .into_any_element();
                    }
                    div()
                        .id("log-content")
                        .opacity(0.45 + 0.55 * delta)
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .p_3p5()
                        .bg(rgb(c.console_bg))
                        .text_color(rgb(c.text))
                        .when(logs_loading && logs_data.is_none(), |container| {
                            container.child(animated_enter(
                                "logs-empty-loading-enter",
                                DURATION_FAST,
                                ease_out_cubic,
                                |d| {
                                    div()
                                        .opacity(d)
                                        .child(empty_state_loading(
                                            "logs-loading-spin",
                                            "正在读取日志",
                                            "正在从后台拉取运行输出…",
                                        ))
                                        .into_any_element()
                                },
                            ))
                        })
                        .when(!logs_loading && !has_run, |container| {
                            container.child(animated_enter(
                                "logs-empty-none-enter",
                                DURATION_FAST,
                                ease_out_cubic,
                                |d| {
                                    div()
                                        .opacity(d)
                                        .mt(lerp_px(4., 0., d))
                                        .child(empty_state(
                                            "icons/terminal.svg",
                                            "暂无选中的运行记录",
                                            "点击上方「启动」运行当前入口，或从右侧运行记录中选择历史实例。",
                                        ))
                                        .into_any_element()
                                },
                            ))
                        })
                        .when(!logs_loading && has_run && logs_data.is_none(), |container| {
                            container.child(animated_enter(
                                "logs-empty-unloaded-enter",
                                DURATION_FAST,
                                ease_out_cubic,
                                |d| {
                                    div()
                                        .opacity(d)
                                        .mt(lerp_px(4., 0., d))
                                        .child(empty_state(
                                            "icons/refresh.svg",
                                            "日志尚未加载",
                                            "点击右上角刷新图标加载该运行记录的输出。",
                                        ))
                                        .into_any_element()
                                },
                            ))
                        })
                        .when(logs_data.is_some() && !has_output, |container| {
                            container.child(animated_enter(
                                "logs-empty-output-enter",
                                DURATION_FAST,
                                ease_out_cubic,
                                move |d| {
                                    div()
                                        .opacity(d)
                                        .mt(lerp_px(4., 0., d))
                                        .child(empty_state(
                                            "icons/terminal.svg",
                                            if filtered_empty {
                                                "没有匹配级别的日志"
                                            } else {
                                                "此流暂无输出"
                                            },
                                            if filtered_empty {
                                                "选择「全部」可查看当前日志流。"
                                            } else {
                                                "当前日志流还没有产生内容。"
                                            },
                                        ))
                                        .into_any_element()
                                },
                            ))
                        })
                        .into_any_element()
                })
            })
    }
}

impl Render for QuakerApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let motion_on = !is_reduced(cx);
        let effective_blur =
            self.window_blur && crate::gui::shell::compositor_supports_window_blur();
        let (blended_palette, theme_animating) = self.theme_fade.step(
            crate::gui::theme::perch_palette(self.appearance.theme),
            motion_on,
        );
        let active_perch_palette = if effective_blur {
            blended_palette.frosted_backdrop()
        } else {
            blended_palette
        };
        perch_ui::theme::set_blended_palette(cx, Some(active_perch_palette));
        if theme_animating {
            window.request_animation_frame();
        }

        let any_live = self.runtime_trigger_count() > 0
            || !self.stacks_ui.busy_stacks.is_empty()
            || self
                .stacks_ui
                .stacks
                .iter()
                .any(|s| self.stack_active_count(s) > 0);
        let pulse = ambient_pulse_window(window, cx, self.pulse_origin, any_live);
        self.last_glow_time
            .set(pulse.map(|_| self.pulse_origin.elapsed().as_secs_f32()));

        let (tab_alpha, tab_dy, tab_animating) = self.tab_motion.step(
            usize::from(
                self.sidebar_tab == SidebarTab::Stacks && self.selected_config_id.is_none(),
            ),
            motion_on,
        );
        if tab_animating {
            window.request_animation_frame();
        }

        let zoom = self.appearance.zoom_factor();
        let font_scale = f32::from(self.appearance.ui_font_size)
            / f32::from(AppearancePreferences::DEFAULT_UI_FONT_SIZE);
        window.set_rem_size(px(BASE_REM_SIZE * zoom * font_scale));
        let layout = crate::gui::shell::Viewport::from_window(window);
        if self.add_menu_anchor.is_some() {
            self.last_add_menu_anchor = self.add_menu_anchor;
        }
        if self.project_menu.is_some() {
            self.last_project_menu = self.project_menu.clone();
        }
        if self.remove_confirmation.is_some() {
            self.last_remove_confirmation = self.remove_confirmation.clone();
        }
        let border_width = px(1.);
        let maximized = window.is_maximized() || window.is_fullscreen();
        let is_csd_framed =
            matches!(window.window_decorations(), Decorations::Client { .. }) && !maximized;
        let outer_corners = window_corner_radii(window, 14.0);
        let inner_corners = inner_window_corner_radii(window, 14.0);
        self.window_inner_corners = inner_corners;
        let rem_scale = zoom * font_scale;
        let macos_traffic_inset = crate::gui::shell::macos_traffic_light_inset_active(
            cfg!(target_os = "macos"),
            window.is_fullscreen(),
        );
        let slim_width = if macos_traffic_inset {
            (SLIM_SIDEBAR_WIDTH * zoom).max(crate::gui::MACOS_SLIM_RAIL_MIN_WIDTH)
        } else {
            SLIM_SIDEBAR_WIDTH * zoom
        };
        let sidebar_width = self.sidebar_width.min(sidebar_max_width(window, zoom)) * zoom;
        let sidebar_collapsed = self.sidebar_collapsed;
        let active_left_width = if sidebar_collapsed {
            slim_width
        } else {
            sidebar_width
        };
        let detail_width = window.viewport_size().width - px(active_left_width);
        let compact_detail = detail_width < px(640. * rem_scale);
        let wide_inspector = detail_width >= px(820. * rem_scale);
        let sidebar_dragging = self.sidebar_drag.is_some();
        let sidebar_slot = Rc::new(std::cell::RefCell::new(Some(
            self.render_sidebar(window, cx, px(sidebar_width))
                .into_any_element(),
        )));
        let slim_slot = Rc::new(std::cell::RefCell::new(Some(
            self.render_slim_sidebar(window, cx, px(slim_width))
                .into_any_element(),
        )));
        let on_splitter_down = Rc::new(cx.listener(move |this, event: &MouseDownEvent, _, cx| {
            if event.click_count >= 2 {
                this.sidebar_width = SIDEBAR_DEFAULT_WIDTH;
                this.sidebar_drag = None;
                this.save_tree_state();
            } else {
                this.sidebar_drag = Some((f32::from(event.position.x), sidebar_width / zoom));
            }
            cx.stop_propagation();
            cx.notify();
        }));

        let c = palette();
        crate::gui::shell::sync_native_window_chrome(
            window,
            &mut self.native_chrome_sync,
            c.mode == ThemeMode::Dark,
            effective_blur,
            c.panel,
            c.text,
            c.border,
        );
        let (panel_alpha, shell_alpha) = (
            active_perch_palette.panel.a,
            active_perch_palette.background.a,
        );
        let outer_shell_bg = if effective_blur {
            hsla(0., 0., 0., 0.)
        } else {
            rgb(c.background).into()
        };
        let content = apply_corners(div().size_full(), outer_corners)
            .capture_any_mouse_down(cx.listener(|_, _, _, cx| {
                if is_keyboard_focus_visible(cx) {
                    set_keyboard_focus_visible(cx, false);
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|_, _: &Tab, window, cx| {
                set_keyboard_focus_visible(cx, true);
                window.focus_next(cx);
                cx.notify();
            }))
            .on_action(cx.listener(|_, _: &TabPrev, window, cx| {
                set_keyboard_focus_visible(cx, true);
                window.focus_prev(cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &OpenSettings, window, cx| {
                if this.settings_open {
                    this.close_settings(window, cx);
                } else {
                    this.open_settings(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| this.toggle_sidebar(cx)))
            .on_action(cx.listener(|this, _: &FocusSearch, window, cx| {
                this.focus_sidebar_search(window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &FindLogs, window, cx| this.open_log_search(window, cx)),
            )
            .on_mouse_move(
                cx.listener(move |this, event: &MouseMoveEvent, window, cx| {
                    if let Some((start_x, start_width)) = this.sidebar_drag {
                        let next = (start_width + (f32::from(event.position.x) - start_x) / zoom)
                            .clamp(SIDEBAR_MIN_WIDTH, sidebar_max_width(window, zoom));
                        if (next - this.sidebar_width).abs() > 0.5 {
                            this.sidebar_width = next;
                            cx.notify();
                        }
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.sidebar_drag.take().is_some() {
                        this.save_tree_state();
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.sidebar_drag.take().is_some() {
                        this.save_tree_state();
                        cx.notify();
                    }
                }),
            )
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let is_mod_k = event.keystroke.key.eq_ignore_ascii_case("k")
                    && ((event.keystroke.modifiers.control && !cfg!(target_os = "macos"))
                        || (event.keystroke.modifiers.platform && cfg!(target_os = "macos")))
                    && !event.keystroke.modifiers.alt
                    && !event.keystroke.modifiers.shift;
                if is_mod_k
                    && !this.has_any_overlay()
                    && this.close_prompt.is_none()
                    && this.project_deletion.is_none()
                    && this.run_deletion.is_none()
                {
                    if this.sidebar_collapsed {
                        this.toggle_sidebar(cx);
                    }
                    this.focus_sidebar_search(window, cx);
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                if event.keystroke.key.as_str() == "/"
                    && !event.keystroke.modifiers.control
                    && !event.keystroke.modifiers.platform
                    && !event.keystroke.modifiers.alt
                    && this.tree_focus.is_focused(window)
                    && !this.has_any_overlay()
                    && this.close_prompt.is_none()
                    && this.project_deletion.is_none()
                    && this.run_deletion.is_none()
                {
                    this.focus_sidebar_search(window, cx);
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                if event.keystroke.key.as_str() == "escape" {
                    if this.close_prompt.is_some() {
                        this.cancel_close_prompt(window, cx);
                        cx.stop_propagation();
                    } else if this.run_deletion.is_some() {
                        this.cancel_run_deletion(window, cx);
                        cx.stop_propagation();
                    } else if this.project_deletion.is_some() {
                        this.cancel_project_deletion(window, cx);
                        cx.stop_propagation();
                    } else if this.stacks_ui.node_config_modal.is_some() {
                        this.cancel_stack_node_modal(window, cx);
                        cx.stop_propagation();
                    } else if this.stacks_ui.export_modal.is_some() {
                        this.cancel_stack_export_modal(window, cx);
                        cx.stop_propagation();
                    } else if this.stacks_ui.import_modal.is_some() {
                        this.cancel_stack_import_modal(window, cx);
                        cx.stop_propagation();
                    } else if this.stacks_ui.bp_wire_draft.take().is_some() {
                        cx.notify();
                        cx.stop_propagation();
                    } else if this.stacks_ui.delete_modal.is_some() {
                        this.cancel_stack_deletion(window, cx);
                        cx.stop_propagation();
                    } else if this.stacks_ui.editor_modal.is_some() {
                        this.cancel_stack_editor(window, cx);
                        cx.stop_propagation();
                    } else if this.runtime_dashboard.is_open() {
                        this.close_runtime_dashboard(window, cx);
                        cx.stop_propagation();
                    } else if this.env_ui.uninstall_confirm.is_some() {
                        this.env_ui.uninstall_confirm = None;
                        cx.notify();
                        cx.stop_propagation();
                    } else if this.settings_open {
                        this.close_settings(window, cx);
                    } else if this.params_modal_open {
                        this.close_params_modal(window, cx);
                    } else if this.detail_info_open {
                        this.close_detail_info(window, cx);
                    } else if this.remove_confirmation.is_some() {
                        this.remove_confirmation = None;
                        cx.notify();
                    } else if this.has_any_overlay() {
                        this.close_overlays();
                        cx.notify();
                    } else if this.member_mode {
                        this.cancel_member_mode(cx);
                    } else if this.update_ui.prompt_open {
                        this.dismiss_update_prompt(cx);
                    } else if !this.filter_input.read(cx).text().is_empty() {
                        this.filter_input.update(cx, |input, cx| input.clear(cx));
                        window.focus(&this.tree_focus, cx);
                        cx.stop_propagation();
                        cx.notify();
                    }
                }
            }))
            .overflow_hidden()
            .flex()
            .flex_col()
            .bg(outer_shell_bg)
            .text_color(rgb(c.text))
            .when(is_csd_framed, |d| {
                d.border(border_width).border_color(rgb(c.border))
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .flex()
                    .child(animated_bool(
                        "sidebar-collapse-anim",
                        !sidebar_collapsed,
                        DURATION_GLIDE,
                        ease_out_cubic,
                        move |t| {
                            let current_w = if t >= 0.999 && !sidebar_collapsed {
                                px(sidebar_width)
                            } else if t <= 0.001 && sidebar_collapsed {
                                px(slim_width)
                            } else {
                                lerp_px(slim_width, sidebar_width, t)
                            };
                            let (child, inner_alpha) = if t < 0.35 {
                                let alpha = 1.0 - (t / 0.35) * 0.62;
                                (
                                    slim_slot
                                        .borrow_mut()
                                        .take()
                                        .unwrap_or_else(|| div().into_any_element()),
                                    alpha,
                                )
                            } else {
                                let alpha = 0.38 + ((t - 0.35) / 0.65) * 0.62;
                                (
                                    sidebar_slot
                                        .borrow_mut()
                                        .take()
                                        .unwrap_or_else(|| div().into_any_element()),
                                    alpha,
                                )
                            };
                            div()
                                .w(current_w)
                                .h_full()
                                .flex_none()
                                .rounded_tl(inner_corners.top_left)
                                .rounded_bl(inner_corners.bottom_left)
                                .overflow_hidden()
                                .bg(with_opacity(c.panel, panel_alpha))
                                .child(div().size_full().opacity(inner_alpha).child(child))
                                .into_any_element()
                        },
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .h_full()
                            .rounded_tr(inner_corners.top_right)
                            .rounded_br(inner_corners.bottom_right)
                            .overflow_hidden()
                            .flex()
                            .flex_col()
                            .bg(with_opacity(c.background, shell_alpha))
                            .child(self.render_header(window, cx))
                            .child(
                                div()
                                    .relative()
                                    .top(px(tab_dy))
                                    .opacity(tab_alpha)
                                    .flex_1()
                                    .min_w_0()
                                    .min_h_0()
                                    .flex()
                                    .flex_col()
                                    .child(self.render_detail(
                                        layout,
                                        f32::from(detail_width) / rem_scale.max(0.5),
                                        cx,
                                        compact_detail,
                                        wide_inspector,
                                    )),
                            ),
                    )
                    .when(!sidebar_collapsed, |container| {
                        let on_splitter_down = Rc::clone(&on_splitter_down);
                        container.child(
                            div()
                                .id("sidebar-resize-handle")
                                .group("sidebar-splitter")
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .left(px((sidebar_width - 3.).max(0.)))
                                .w(ui_length(6.))
                                .cursor(CursorStyle::ResizeLeftRight)
                                .flex()
                                .justify_center()
                                .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                                    on_splitter_down(event, window, cx)
                                })
                                .child(animated_bool(
                                    "sidebar-splitter-anim",
                                    sidebar_dragging,
                                    DURATION_MICRO,
                                    ease_out_cubic,
                                    move |t| {
                                        let drag_bg =
                                            lerp_color(hsla(0., 0., 0., 0.), rgb(c.accent), t);
                                        div()
                                            .w(px(1.))
                                            .h_full()
                                            .bg(drag_bg)
                                            .when(!sidebar_dragging, |line| {
                                                line.group_hover("sidebar-splitter", move |style| {
                                                    style.bg(with_opacity(c.accent, 0.72))
                                                })
                                            })
                                            .into_any_element()
                                    },
                                )),
                        )
                    }),
            )
            .when(self.has_any_overlay(), |container| {
                container.child(
                    apply_stateful_corners(
                        div().id("overlay-backdrop").absolute().inset_0(),
                        inner_corners,
                    )
                    .occlude()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.close_overlays();
                            cx.notify();
                        }),
                    ),
                )
            })
            .child(self.render_add_menu(cx))
            .child(self.render_project_menu(cx))
            .child(self.render_remove_confirmation(cx))
            .child(self.render_update_prompt(cx))
            .child(self.render_notifications(cx))
            .child(self.render_params_modal(layout, cx))
            .child(self.render_detail_info_modal(layout, cx))
            .child(self.render_settings_modal(layout, cx))
            .child(self.render_env_uninstall_confirmation(cx))
            .child(self.render_runtime_dashboard(layout, cx))
            .child(self.render_stack_editor_modal(cx))
            .child(self.render_stack_delete_modal(cx))
            .child(self.render_stack_node_modal(cx))
            .child(self.render_stack_export_modal(cx))
            .child(self.render_stack_import_modal(cx))
            .child(self.render_project_deletion(cx))
            .child(self.render_run_deletion(cx))
            .child(self.render_close_prompt(cx))
            .when(!self.visible_toasts.is_empty(), |root| {
                root.child(self.render_notification_toasts(cx))
            });

        div()
            .size_full()
            .relative()
            .child(content)
            .children(window_resize_handles(window))
    }
}

fn sidebar_max_width(window: &Window, zoom: f32) -> f32 {
    crate::gui::shell::sidebar_limit(f32::from(window.viewport_size().width), zoom)
}

fn navigate_modal(focus: &FocusHandle, window: &mut Window, cx: &mut App, backwards: bool) {
    set_keyboard_focus_visible(cx, true);
    let previous = window.focused(cx);
    if backwards {
        window.focus_prev(cx);
    } else {
        window.focus_next(cx);
    }
    if !focus.contains_focused(window, cx) {
        if backwards {
            window.focus(previous.as_ref().unwrap_or(focus), cx);
        } else {
            window.focus(focus, cx);
            window.focus_next(cx);
        }
    }
    window.refresh();
    cx.stop_propagation();
}

const JVM_ARGUMENTS_HINT: &str = "填写所需的 JVM 参数，或通过「批量粘贴」导入整段命令行选项。";

fn argument_key(scope: &str, id: &str, kind: ArgumentKind) -> String {
    match kind {
        ArgumentKind::App => format!("{scope}:{id}"),
        ArgumentKind::Jvm => format!("{scope}:{id}:jvm"),
        ArgumentKind::Env => format!("{scope}:{id}:env"),
    }
}

fn argument_kind_from_key(key: &str) -> ArgumentKind {
    if key.ends_with(":jvm") {
        ArgumentKind::Jvm
    } else if key.ends_with(":env") {
        ArgumentKind::Env
    } else {
        ArgumentKind::App
    }
}

fn argument_kind_bar(
    id: &'static str,
    supports_jvm: bool,
    selected: ArgumentKind,
    select: impl Fn(&mut QuakerApp, ArgumentKind, &mut Context<QuakerApp>) + Copy + 'static,
    cx: &mut Context<QuakerApp>,
) -> impl IntoElement {
    let items: Vec<(&'static str, &'static str, ArgumentKind)> = if supports_jvm {
        vec![
            ("app", "应用参数", ArgumentKind::App),
            ("jvm", "JVM 参数", ArgumentKind::Jvm),
            ("env", "环境变量", ArgumentKind::Env),
        ]
    } else {
        vec![
            ("app", "应用参数", ArgumentKind::App),
            ("env", "环境变量", ArgumentKind::Env),
        ]
    };
    let selected_idx = items
        .iter()
        .position(|(_, _, kind)| *kind == selected)
        .unwrap_or(0);
    segmented_bar(
        id,
        selected_idx,
        palette().background,
        items
            .into_iter()
            .map(|(tab_id, label, kind)| {
                segmented_tab(
                    tab_id,
                    label,
                    selected == kind,
                    true,
                    24.,
                    cx.listener(move |this, _, _, cx| select(this, kind, cx)),
                )
                .into_any_element()
            })
            .collect(),
    )
}

fn argument_source_label(source: &str) -> &'static str {
    match source {
        "target" => "自定义入口",
        "project" => "继承项目",
        "type" => "继承类型默认",
        _ => "内置默认",
    }
}

fn settings_nav_item(
    id: impl Into<gpui::ElementId>,
    icon_path: &'static str,
    label: &'static str,
    selected: bool,
    badge_color: Option<u32>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let c = palette();
    let el_id: gpui::ElementId = id.into();
    let anim_id = (el_id.clone(), "nav-anim");
    let on_click = Rc::new(on_click);
    animated_bool(anim_id, selected, DURATION_FAST, ease_out_cubic, move |t| {
        let on_click = Rc::clone(&on_click);
        let el_id = el_id.clone();
        let text_color = lerp_color(rgb(c.muted), rgb(c.text), t);
        with_focus_visible(move |show_focus| {
            div()
                .id(el_id)
                .tab_index(0)
                .when(show_focus, |el| {
                    el.focus(move |style| style.border_1().border_color(rgb(c.accent)))
                })
                .h(ui_length(36.))
                .px_3()
                .flex()
                .items_center()
                .gap_2p5()
                .rounded_md()
                .cursor_pointer()
                .text_size(ui_length(13.))
                .font_weight(if selected {
                    gpui::FontWeight::MEDIUM
                } else {
                    gpui::FontWeight::NORMAL
                })
                .text_color(text_color)
                .hover(move |style| {
                    style.bg(if selected {
                        hsla(0., 0., 0., 0.)
                    } else {
                        with_opacity(c.hover, 0.55)
                    })
                })
                .active(|style| style.opacity(0.88))
                .on_click(move |event, window, cx| on_click(event, window, cx))
                .child(svg_icon(
                    icon_path,
                    15.,
                    if selected { c.accent } else { c.muted },
                ))
                .child(div().flex_1().min_w_0().whitespace_nowrap().child(label))
                .when_some(badge_color, |row, color| {
                    row.child(
                        div()
                            .w(ui_length(6.))
                            .h(ui_length(6.))
                            .rounded_full()
                            .flex_none()
                            .bg(rgb(color)),
                    )
                })
                .into_any_element()
        })
        .into_any_element()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_notification(id: u64, kind: NotificationKind) -> Notification {
        Notification {
            id,
            kind,
            message: format!("msg-{id}"),
        }
    }

    #[test]
    fn notification_kind_maps_colors_and_severity_order() {
        let c = palette();
        assert!(NotificationKind::Info < NotificationKind::Warn);
        assert!(NotificationKind::Warn < NotificationKind::Error);
        assert_eq!(NotificationKind::Info.color(), c.accent);
        assert_eq!(NotificationKind::Warn.color(), c.warning);
        assert_eq!(NotificationKind::Error.color(), c.danger);
    }

    #[test]
    fn notification_toasts_keep_errors_visible_and_give_warnings_more_time() {
        let info = NotificationKind::Info.toast_duration().unwrap();
        let warning = NotificationKind::Warn.toast_duration().unwrap();
        assert!(info > Duration::ZERO && warning > info);
        assert_eq!(NotificationKind::Error.toast_duration(), None);
    }

    #[test]
    fn highest_unread_notification_kind_picks_max_only_across_unread_tail() {
        let items = vec![
            sample_notification(1, NotificationKind::Error),
            sample_notification(2, NotificationKind::Info),
            sample_notification(3, NotificationKind::Warn),
        ];

        assert_eq!(highest_unread_notification_kind(&items, 0), None);
        assert_eq!(
            highest_unread_notification_kind(&items[..2], 1),
            Some(NotificationKind::Info)
        );
        assert_eq!(
            highest_unread_notification_kind(&items, 2),
            Some(NotificationKind::Warn)
        );
        assert_eq!(
            highest_unread_notification_kind(&items, 3),
            Some(NotificationKind::Error)
        );
        assert_eq!(
            highest_unread_notification_kind(&items, 99),
            Some(NotificationKind::Error)
        );
    }

    #[test]
    fn active_window_resize_edges_respects_decorations_and_window_state() {
        use gpui::{Decorations, ResizeEdge, Tiling};
        use perch_ui::components::active_window_resize_edges;

        assert!(active_window_resize_edges(Decorations::Server, false, false).is_empty());

        let client = Decorations::Client {
            tiling: Tiling::default(),
        };
        assert!(active_window_resize_edges(client, true, false).is_empty());
        assert!(active_window_resize_edges(client, false, true).is_empty());

        assert_eq!(
            active_window_resize_edges(client, false, false),
            vec![
                ResizeEdge::Top,
                ResizeEdge::Bottom,
                ResizeEdge::Left,
                ResizeEdge::Right,
                ResizeEdge::TopLeft,
                ResizeEdge::TopRight,
                ResizeEdge::BottomLeft,
                ResizeEdge::BottomRight,
            ]
        );

        let left_half_tiled = Decorations::Client {
            tiling: Tiling {
                top: true,
                bottom: true,
                left: true,
                right: false,
            },
        };
        assert_eq!(
            active_window_resize_edges(left_half_tiled, false, false),
            vec![ResizeEdge::Right]
        );

        assert!(
            active_window_resize_edges(
                Decorations::Client {
                    tiling: Tiling::tiled(),
                },
                false,
                false,
            )
            .is_empty()
        );
    }

    #[test]
    fn resize_edge_cursor_maps_all_eight_directions() {
        use gpui::ResizeEdge;
        use perch_ui::components::resize_edge_cursor;
        assert_eq!(
            resize_edge_cursor(ResizeEdge::Top),
            CursorStyle::ResizeUpDown
        );
        assert_eq!(
            resize_edge_cursor(ResizeEdge::Bottom),
            CursorStyle::ResizeUpDown
        );
        assert_eq!(
            resize_edge_cursor(ResizeEdge::Left),
            CursorStyle::ResizeLeftRight
        );
        assert_eq!(
            resize_edge_cursor(ResizeEdge::Right),
            CursorStyle::ResizeLeftRight
        );
        assert_eq!(
            resize_edge_cursor(ResizeEdge::TopLeft),
            CursorStyle::ResizeUpLeftDownRight
        );
        assert_eq!(
            resize_edge_cursor(ResizeEdge::BottomRight),
            CursorStyle::ResizeUpLeftDownRight
        );
        assert_eq!(
            resize_edge_cursor(ResizeEdge::TopRight),
            CursorStyle::ResizeUpRightDownLeft
        );
        assert_eq!(
            resize_edge_cursor(ResizeEdge::BottomLeft),
            CursorStyle::ResizeUpRightDownLeft
        );
    }
}
