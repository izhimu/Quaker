use std::{
    fs, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::gui::theme::ThemeId;

pub const DEFAULT_WINDOW_WIDTH: u32 = 1280;
pub const DEFAULT_WINDOW_HEIGHT: u32 = 820;
pub const MIN_WINDOW_WIDTH: u32 = 960;
pub const MIN_WINDOW_HEIGHT: u32 = 640;
pub const MAX_WINDOW_WIDTH: u32 = 3840;
pub const MAX_WINDOW_HEIGHT: u32 = 2400;

fn default_true() -> bool {
    true
}

fn default_window_width() -> u32 {
    DEFAULT_WINDOW_WIDTH
}

fn default_window_height() -> u32 {
    DEFAULT_WINDOW_HEIGHT
}

fn default_sidebar_width() -> u32 {
    288
}

fn default_quaker_theme() -> ThemeId {
    ThemeId::QuakerDark
}

fn deserialize_quaker_theme<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<ThemeId, D::Error> {
    let raw = Option::<String>::deserialize(deserializer)?;
    Ok(ThemeId::from_id_or(raw.as_deref(), ThemeId::QuakerDark))
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct AppearancePreferences {
    #[serde(
        default = "default_quaker_theme",
        deserialize_with = "deserialize_quaker_theme"
    )]
    pub theme: ThemeId,
    pub zoom_percent: u16,
    pub ui_font_size: u16,
    pub terminal_font_size: u16,
    pub terminal_font_family: Option<String>,
}

impl AppearancePreferences {
    pub const DEFAULT_UI_FONT_SIZE: u16 = 14;
    pub const ZOOM_RANGE: std::ops::RangeInclusive<u16> = 75..=150;
    pub const UI_FONT_RANGE: std::ops::RangeInclusive<u16> = 12..=18;
    pub const TERMINAL_FONT_RANGE: std::ops::RangeInclusive<u16> = 8..=28;

    pub fn zoom_factor(&self) -> f32 {
        f32::from(self.zoom_percent) / 100.
    }

    fn normalize(&mut self) {
        self.zoom_percent = clamp(self.zoom_percent, Self::ZOOM_RANGE);
        self.ui_font_size = clamp(self.ui_font_size, Self::UI_FONT_RANGE);
        self.terminal_font_size = clamp(self.terminal_font_size, Self::TERMINAL_FONT_RANGE);
        self.terminal_font_family = self
            .terminal_font_family
            .take()
            .map(|family| family.trim().to_owned())
            .filter(|family| !family.is_empty());
    }
}

impl Default for AppearancePreferences {
    fn default() -> Self {
        Self {
            theme: ThemeId::QuakerDark,
            zoom_percent: 100,
            ui_font_size: Self::DEFAULT_UI_FONT_SIZE,
            terminal_font_size: 12,
            terminal_font_family: None,
        }
    }
}

fn clamp(value: u16, range: std::ops::RangeInclusive<u16>) -> u16 {
    value.clamp(*range.start(), *range.end())
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SidebarTab {
    #[default]
    Projects,
    Stacks,
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
pub struct UiState {
    #[serde(default)]
    pub sidebar_tab: SidebarTab,
    #[serde(default)]
    pub collapsed_groups: Vec<String>,
    #[serde(default)]
    pub collapsed_projects: Vec<String>,
    #[serde(default)]
    pub collapsed_stacks: Vec<String>,
    #[serde(default = "default_true")]
    pub auto_poll_logs: bool,
    #[serde(default = "default_true")]
    pub follow_log_output: bool,
    #[serde(default = "default_true")]
    pub auto_switch_stdout: bool,
    #[serde(default = "default_true")]
    pub smooth_scroll: bool,
    #[serde(default)]
    pub reduce_motion: bool,
    #[serde(default = "default_true", rename = "close_to_tray")]
    pub prefer_tray: bool,
    #[serde(default)]
    pub skip_close_prompt: bool,
    #[serde(default = "default_true")]
    pub window_blur: bool,
    #[serde(default = "default_true")]
    pub auto_check_updates: bool,
    #[serde(default)]
    pub skipped_update_version: Option<String>,
    #[serde(default = "default_sidebar_width")]
    pub sidebar_width: u32,
    #[serde(default)]
    pub sidebar_collapsed: bool,
    #[serde(default = "default_window_width")]
    pub window_width: u32,
    #[serde(default = "default_window_height")]
    pub window_height: u32,
    #[serde(default)]
    pub appearance: AppearancePreferences,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            sidebar_tab: SidebarTab::default(),
            collapsed_groups: Vec::new(),
            collapsed_projects: Vec::new(),
            collapsed_stacks: Vec::new(),
            auto_poll_logs: true,
            follow_log_output: true,
            auto_switch_stdout: true,
            smooth_scroll: true,
            reduce_motion: false,
            prefer_tray: true,
            skip_close_prompt: false,
            window_blur: true,
            auto_check_updates: true,
            skipped_update_version: None,
            sidebar_width: default_sidebar_width(),
            sidebar_collapsed: false,
            window_width: DEFAULT_WINDOW_WIDTH,
            window_height: DEFAULT_WINDOW_HEIGHT,
            appearance: AppearancePreferences::default(),
        }
    }
}

pub fn state_file_path() -> Option<PathBuf> {
    Some(
        crate::platform::state_dir()
            .ok()?
            .join("desktop-state.json"),
    )
}

pub fn load() -> UiState {
    let Some(path) = state_file_path() else {
        return UiState::default();
    };
    load_from(&path)
}

pub fn load_from(path: &Path) -> UiState {
    let Ok(bytes) = fs::read(path) else {
        return UiState::default();
    };
    let mut state: UiState = serde_json::from_slice(&bytes).unwrap_or_default();
    state.skipped_update_version = state
        .skipped_update_version
        .take()
        .map(|version| version.trim().to_owned())
        .filter(|version| !version.is_empty());
    state.window_width = state.window_width.clamp(MIN_WINDOW_WIDTH, MAX_WINDOW_WIDTH);
    state.window_height = state
        .window_height
        .clamp(MIN_WINDOW_HEIGHT, MAX_WINDOW_HEIGHT);
    state.appearance.normalize();
    state
}

pub fn save(state: UiState) -> io::Result<()> {
    let path = state_file_path()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "未定位到桌面状态目录"))?;
    save_to(&path, state)
}

fn save_to(path: &Path, mut state: UiState) -> io::Result<()> {
    let Some(parent) = path.parent() else {
        return Ok(());
    };
    #[cfg(unix)]
    let created = !parent.exists();
    fs::create_dir_all(parent)?;
    #[cfg(unix)]
    if created {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
    }

    state.collapsed_groups.sort();
    state.collapsed_projects.sort();
    state.collapsed_stacks.sort();
    let payload = serde_json::to_vec_pretty(&state).map_err(io::Error::other)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    std::io::Write::write_all(&mut temporary, &payload)?;
    temporary.persist(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        process,
        time::{SystemTime, UNIX_EPOCH},
    };

    fn temp_path(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir()
            .join(format!("quaker-desktop-test-{}-{nanos}", process::id()))
            .join(name)
    }

    #[test]
    fn roundtrips_sorted_collapse_and_preferences() {
        let path = temp_path("desktop-state.json");
        let appearance = AppearancePreferences {
            theme: ThemeId::VscodeDark,
            zoom_percent: 125,
            ui_font_size: 16,
            terminal_font_size: 18,
            terminal_font_family: Some("JetBrains Mono".into()),
        };

        save_to(
            &path,
            UiState {
                sidebar_tab: SidebarTab::Stacks,
                collapsed_groups: vec!["g-2".into(), "g-1".into()],
                collapsed_projects: vec!["p-b".into(), "p-a".into()],
                collapsed_stacks: vec!["s-2".into(), "s-1".into()],
                auto_poll_logs: false,
                follow_log_output: false,
                auto_switch_stdout: true,
                smooth_scroll: false,
                reduce_motion: true,
                prefer_tray: false,
                skip_close_prompt: true,
                window_blur: false,
                auto_check_updates: false,
                skipped_update_version: Some("0.9.0".into()),
                sidebar_width: 340,
                sidebar_collapsed: true,
                window_width: 1440,
                window_height: 900,
                appearance: appearance.clone(),
            },
        )
        .unwrap();
        let loaded = load_from(&path);

        assert_eq!(loaded.sidebar_tab, SidebarTab::Stacks);
        assert_eq!(loaded.collapsed_groups, vec!["g-1", "g-2"]);
        assert_eq!(loaded.collapsed_projects, vec!["p-a", "p-b"]);
        assert_eq!(loaded.collapsed_stacks, vec!["s-1", "s-2"]);
        assert!(!loaded.auto_poll_logs);
        assert!(!loaded.follow_log_output);
        assert!(loaded.auto_switch_stdout);
        assert!(!loaded.smooth_scroll);
        assert!(loaded.reduce_motion);
        assert!(!loaded.prefer_tray);
        assert!(loaded.skip_close_prompt);
        assert!(!loaded.window_blur);
        assert!(!loaded.auto_check_updates);
        assert_eq!(loaded.skipped_update_version.as_deref(), Some("0.9.0"));
        assert_eq!(loaded.sidebar_width, 340);
        assert!(loaded.sidebar_collapsed);
        assert_eq!((loaded.window_width, loaded.window_height), (1440, 900));
        assert_eq!(loaded.appearance, appearance);
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn appearance_defaults_and_bounds_preserve_other_preferences() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("desktop-state.json");
        fs::write(&path, r#"{"auto_poll_logs":false,"sidebar_width":340}"#).unwrap();
        let loaded = load_from(&path);
        assert_eq!(loaded.sidebar_tab, SidebarTab::Projects);
        assert!(!loaded.auto_poll_logs);
        assert!(loaded.follow_log_output);
        assert!(loaded.smooth_scroll);
        assert!(!loaded.skip_close_prompt);
        assert!(loaded.auto_check_updates);
        assert_eq!(loaded.skipped_update_version, None);
        assert_eq!(loaded.sidebar_width, 340);
        assert_eq!(loaded.appearance, AppearancePreferences::default());

        fs::write(&path, r#"{"close_to_tray":false,"skip_close_prompt":true,"skipped_update_version":"  ","appearance":{"theme":"unknown-theme-id","zoom_percent":999,"ui_font_size":1,"terminal_font_family":"  "}}"#).unwrap();
        let loaded = load_from(&path);
        assert!(!loaded.prefer_tray);
        assert!(loaded.skip_close_prompt);
        assert_eq!(loaded.skipped_update_version, None);
        assert_eq!(loaded.appearance.theme, ThemeId::QuakerDark);
        assert_eq!(loaded.appearance.zoom_percent, 150);
        assert_eq!(loaded.appearance.ui_font_size, 12);
        assert_eq!(loaded.appearance.terminal_font_size, 12);
        assert_eq!(loaded.appearance.terminal_font_family, None);
    }

    #[test]
    fn missing_or_corrupt_state_falls_back_to_default() {
        let missing = temp_path("missing.json");
        assert_eq!(load_from(&missing), UiState::default());

        let corrupt = temp_path("corrupt.json");
        fs::create_dir_all(corrupt.parent().unwrap()).unwrap();
        fs::write(&corrupt, b"{not valid json").unwrap();
        assert_eq!(load_from(&corrupt), UiState::default());
        let _ = fs::remove_dir_all(corrupt.parent().unwrap());
    }
}
