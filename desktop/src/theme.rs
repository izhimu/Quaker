use std::sync::atomic::{AtomicUsize, Ordering};

use gpui::{App, Global, Hsla, Rems, rems, rgb};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

pub const BASE_REM_SIZE: f32 = 16.;

pub fn ui_length(pixels_at_default_size: f32) -> Rems {
    rems(pixels_at_default_size / BASE_REM_SIZE)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ThemeMode {
    Dark,
    Light,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum ThemeId {
    #[default]
    DefaultDark,
    DefaultLight,
    IdeaDarcula,
    IdeaLight,
    VscodeDark,
    VscodeLight,
    GithubDark,
    GithubLight,
    OneDark,
    Nord,
}

impl ThemeId {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DefaultDark => "default-dark",
            Self::DefaultLight => "default-light",
            Self::IdeaDarcula => "idea-darcula",
            Self::IdeaLight => "idea-light",
            Self::VscodeDark => "vscode-dark",
            Self::VscodeLight => "vscode-light",
            Self::GithubDark => "github-dark",
            Self::GithubLight => "github-light",
            Self::OneDark => "one-dark",
            Self::Nord => "nord",
        }
    }

    pub fn from_id(value: &str) -> Option<Self> {
        let normalized = value.trim().to_ascii_lowercase();
        BUILTIN_THEMES
            .iter()
            .find(|theme| theme.id.as_str() == normalized)
            .map(|theme| theme.id)
    }

    const fn index(self) -> usize {
        match self {
            Self::DefaultDark => 0,
            Self::DefaultLight => 1,
            Self::IdeaDarcula => 2,
            Self::IdeaLight => 3,
            Self::VscodeDark => 4,
            Self::VscodeLight => 5,
            Self::GithubDark => 6,
            Self::GithubLight => 7,
            Self::OneDark => 8,
            Self::Nord => 9,
        }
    }

    pub fn definition(self) -> &'static ThemeDefinition {
        &BUILTIN_THEMES[self.index()]
    }

    #[cfg(test)]
    pub fn palette(self) -> &'static ThemePalette {
        &self.definition().palette
    }
}

impl Serialize for ThemeId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for ThemeId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Option::<String>::deserialize(deserializer)?;
        Ok(raw
            .as_deref()
            .and_then(Self::from_id)
            .unwrap_or_default())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ThemePalette {
    pub mode: ThemeMode,
    pub background: u32,
    pub panel: u32,
    pub surface: u32,
    pub console_bg: u32,
    pub input_bg: u32,
    pub input_focus_bg: u32,
    pub border: u32,
    pub border_subtle: u32,
    pub selection: u32,
    pub hover: u32,

    pub text: u32,
    pub muted: u32,
    pub subtle_text: u32,
    pub white: u32,

    pub accent: u32,
    pub accent_hover: u32,
    pub success: u32,
    pub success_bright: u32,
    pub warning: u32,
    pub danger: u32,
    pub danger_hover: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ThemeDefinition {
    pub id: ThemeId,
    pub name: &'static str,
    pub subtitle: &'static str,
    pub palette: ThemePalette,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ActiveTheme(pub ThemeId);

impl Global for ActiveTheme {}

pub const BUILTIN_THEMES: [ThemeDefinition; 10] = [
    ThemeDefinition {
        id: ThemeId::DefaultDark,
        name: "默认深色",
        subtitle: "Quaker 默认 · 深色",
        palette: ThemePalette {
            mode: ThemeMode::Dark,
            background: 0x1e1f22,
            panel: 0x2b2d30,
            surface: 0x25272b,
            console_bg: 0x191a1d,
            input_bg: 0x1e1f22,
            input_focus_bg: 0x212327,
            border: 0x393b40,
            border_subtle: 0x303237,
            selection: 0x2e436e,
            hover: 0x33353a,
            text: 0xdfe1e5,
            muted: 0x9da0a8,
            subtle_text: 0x6f737a,
            white: 0xffffff,
            accent: 0x3574f0,
            accent_hover: 0x4682f5,
            success: 0x57965c,
            success_bright: 0x5fad65,
            warning: 0xd08935,
            danger: 0xdb5c5c,
            danger_hover: 0xe36c6c,
        },
    },
    ThemeDefinition {
        id: ThemeId::DefaultLight,
        name: "默认浅色",
        subtitle: "Quaker · 浅色",
        palette: ThemePalette {
            mode: ThemeMode::Light,
            background: 0xf7f8fa,
            panel: 0xebedf2,
            surface: 0xffffff,
            console_bg: 0xf2f4f8,
            input_bg: 0xffffff,
            input_focus_bg: 0xffffff,
            border: 0xd0d5dd,
            border_subtle: 0xe3e6ec,
            selection: 0xd6e4ff,
            hover: 0xe2e6ee,
            text: 0x1f2328,
            muted: 0x59606d,
            subtle_text: 0x7c8491,
            white: 0xffffff,
            accent: 0x2f6feb,
            accent_hover: 0x1f5bd8,
            success: 0x2e8540,
            success_bright: 0x1f7a34,
            warning: 0xb86b11,
            danger: 0xd13b3b,
            danger_hover: 0xba2c2c,
        },
    },
    ThemeDefinition {
        id: ThemeId::IdeaDarcula,
        name: "IDEA Darcula",
        subtitle: "JetBrains · 深色",
        palette: ThemePalette {
            mode: ThemeMode::Dark,
            background: 0x2b2b2b,
            panel: 0x3c3f41,
            surface: 0x313335,
            console_bg: 0x232525,
            input_bg: 0x2b2b2b,
            input_focus_bg: 0x303234,
            border: 0x515658,
            border_subtle: 0x434648,
            selection: 0x214283,
            hover: 0x4b5053,
            text: 0xbbbbbb,
            muted: 0x8c8c8c,
            subtle_text: 0x6c7074,
            white: 0xffffff,
            accent: 0x4a88c7,
            accent_hover: 0x5b99d8,
            success: 0x499c54,
            success_bright: 0x62b56c,
            warning: 0xd99b3c,
            danger: 0xc75450,
            danger_hover: 0xd96460,
        },
    },
    ThemeDefinition {
        id: ThemeId::IdeaLight,
        name: "IDEA Light",
        subtitle: "JetBrains · 浅色",
        palette: ThemePalette {
            mode: ThemeMode::Light,
            background: 0xf7f8fa,
            panel: 0xebecf0,
            surface: 0xffffff,
            console_bg: 0xf5f6f8,
            input_bg: 0xffffff,
            input_focus_bg: 0xffffff,
            border: 0xc9ccd6,
            border_subtle: 0xdfe1e5,
            selection: 0xd4e2ff,
            hover: 0xdfe1e5,
            text: 0x1e1f22,
            muted: 0x6c707e,
            subtle_text: 0x818594,
            white: 0xffffff,
            accent: 0x3574f0,
            accent_hover: 0x2662dc,
            success: 0x369650,
            success_bright: 0x288240,
            warning: 0xc27613,
            danger: 0xdb3b4b,
            danger_hover: 0xc42c3b,
        },
    },
    ThemeDefinition {
        id: ThemeId::VscodeDark,
        name: "VS Code Dark+",
        subtitle: "VS Code · 深色",
        palette: ThemePalette {
            mode: ThemeMode::Dark,
            background: 0x1e1e1e,
            panel: 0x252526,
            surface: 0x202021,
            console_bg: 0x181818,
            input_bg: 0x1e1e1e,
            input_focus_bg: 0x242426,
            border: 0x3c3c3c,
            border_subtle: 0x2d2d30,
            selection: 0x04395e,
            hover: 0x2a2d2e,
            text: 0xd4d4d4,
            muted: 0x9d9d9d,
            subtle_text: 0x6e7681,
            white: 0xffffff,
            accent: 0x0078d4,
            accent_hover: 0x1c8ae6,
            success: 0x4fa85a,
            success_bright: 0x63c06f,
            warning: 0xcca700,
            danger: 0xf14c4c,
            danger_hover: 0xf56767,
        },
    },
    ThemeDefinition {
        id: ThemeId::VscodeLight,
        name: "VS Code Light+",
        subtitle: "VS Code · 浅色",
        palette: ThemePalette {
            mode: ThemeMode::Light,
            background: 0xffffff,
            panel: 0xf3f3f3,
            surface: 0xf8f8f8,
            console_bg: 0xf5f5f5,
            input_bg: 0xffffff,
            input_focus_bg: 0xffffff,
            border: 0xcecece,
            border_subtle: 0xe5e5e5,
            selection: 0xd6ebff,
            hover: 0xe8e8e8,
            text: 0x3b3b3b,
            muted: 0x616161,
            subtle_text: 0x8a8a8a,
            white: 0xffffff,
            accent: 0x005fb8,
            accent_hover: 0x004c94,
            success: 0x388a34,
            success_bright: 0x2b7428,
            warning: 0xbf8803,
            danger: 0xd32f2f,
            danger_hover: 0xb71c1c,
        },
    },
    ThemeDefinition {
        id: ThemeId::GithubDark,
        name: "GitHub Dark",
        subtitle: "GitHub · 深色",
        palette: ThemePalette {
            mode: ThemeMode::Dark,
            background: 0x0d1117,
            panel: 0x161b22,
            surface: 0x12171e,
            console_bg: 0x090c10,
            input_bg: 0x0d1117,
            input_focus_bg: 0x12171e,
            border: 0x30363d,
            border_subtle: 0x21262d,
            selection: 0x1f3a5f,
            hover: 0x21262d,
            text: 0xe6edf3,
            muted: 0x8b949e,
            subtle_text: 0x6e7681,
            white: 0xffffff,
            accent: 0x1f6feb,
            accent_hover: 0x388bfd,
            success: 0x2ea043,
            success_bright: 0x3fb950,
            warning: 0xd29922,
            danger: 0xda3633,
            danger_hover: 0xf85149,
        },
    },
    ThemeDefinition {
        id: ThemeId::GithubLight,
        name: "GitHub Light",
        subtitle: "GitHub · 浅色",
        palette: ThemePalette {
            mode: ThemeMode::Light,
            background: 0xffffff,
            panel: 0xf6f8fa,
            surface: 0xf9fafb,
            console_bg: 0xf6f8fa,
            input_bg: 0xffffff,
            input_focus_bg: 0xffffff,
            border: 0xd0d7de,
            border_subtle: 0xe1e6eb,
            selection: 0xddf4ff,
            hover: 0xeaeef2,
            text: 0x1f2328,
            muted: 0x636c76,
            subtle_text: 0x818b98,
            white: 0xffffff,
            accent: 0x0969da,
            accent_hover: 0x0550ae,
            success: 0x1a7f37,
            success_bright: 0x116329,
            warning: 0x9a6700,
            danger: 0xcf222e,
            danger_hover: 0xa40e26,
        },
    },
    ThemeDefinition {
        id: ThemeId::OneDark,
        name: "One Dark Pro",
        subtitle: "Atom / VS Code · 深色",
        palette: ThemePalette {
            mode: ThemeMode::Dark,
            background: 0x282c34,
            panel: 0x21252b,
            surface: 0x2c313c,
            console_bg: 0x1e222a,
            input_bg: 0x21252b,
            input_focus_bg: 0x262b33,
            border: 0x3e4451,
            border_subtle: 0x333842,
            selection: 0x2c3d59,
            hover: 0x353b45,
            text: 0xabb2bf,
            muted: 0x7f848e,
            subtle_text: 0x5c6370,
            white: 0xffffff,
            accent: 0x4d78cc,
            accent_hover: 0x618ce0,
            success: 0x689d6a,
            success_bright: 0x98c379,
            warning: 0xd19a66,
            danger: 0xd14b57,
            danger_hover: 0xde5c68,
        },
    },
    ThemeDefinition {
        id: ThemeId::Nord,
        name: "Nord",
        subtitle: "Arctic · 深色",
        palette: ThemePalette {
            mode: ThemeMode::Dark,
            background: 0x2e3440,
            panel: 0x3b4252,
            surface: 0x343b48,
            console_bg: 0x242933,
            input_bg: 0x2e3440,
            input_focus_bg: 0x353c4a,
            border: 0x4c566a,
            border_subtle: 0x434c5e,
            selection: 0x3f5370,
            hover: 0x434c5e,
            text: 0xeceff4,
            muted: 0xa5b1c2,
            subtle_text: 0x7b88a1,
            white: 0xffffff,
            accent: 0x5e81ac,
            accent_hover: 0x7397c4,
            success: 0x78a16b,
            success_bright: 0xa3be8c,
            warning: 0xebcb8b,
            danger: 0xbf616a,
            danger_hover: 0xd0747d,
        },
    },
];

static ACTIVE_THEME_INDEX: AtomicUsize = AtomicUsize::new(0);

pub fn all_themes() -> &'static [ThemeDefinition] {
    &BUILTIN_THEMES
}

pub fn current_theme() -> &'static ThemeDefinition {
    let idx = ACTIVE_THEME_INDEX.load(Ordering::Relaxed);
    BUILTIN_THEMES.get(idx).unwrap_or(&BUILTIN_THEMES[0])
}

pub fn palette() -> &'static ThemePalette {
    &current_theme().palette
}

pub fn set_theme(cx: &mut App, id: ThemeId) {
    ACTIVE_THEME_INDEX.store(id.index(), Ordering::Relaxed);
    cx.set_global(ActiveTheme(id));
}

pub fn with_opacity(color: u32, opacity: f32) -> Hsla {
    let hsla: Hsla = rgb(color).into();
    hsla.opacity(opacity)
}

pub fn project_initials(name: &str) -> String {
    let initials = name
        .chars()
        .filter(|character| character.is_alphanumeric())
        .take(2)
        .collect::<String>()
        .to_uppercase();
    if initials.is_empty() {
        "P".into()
    } else {
        initials
    }
}

pub fn project_color(id: &str) -> u32 {
    const COLORS: [u32; 6] = [0x3574f0, 0x7e5eb0, 0x2f8886, 0xb86d3b, 0xa25582, 0x5e8240];
    let hash = id.bytes().fold(0usize, |value, byte| {
        value.wrapping_mul(31).wrapping_add(byte as usize)
    });
    COLORS[hash % COLORS.len()]
}

pub fn kind_label(kind: &str) -> &'static str {
    match kind {
        "cargo" => "Cargo",
        "maven" => "Maven",
        "node" => "Node",
        _ => "Project",
    }
}

pub fn kind_color(kind: &str) -> u32 {
    let p = palette();
    match (kind, p.mode) {
        ("cargo", ThemeMode::Dark) => 0xd97742,
        ("cargo", ThemeMode::Light) => 0xc25b24,
        ("maven", ThemeMode::Dark) => 0x5d8ce0,
        ("maven", ThemeMode::Light) => 0x3664c4,
        ("node", ThemeMode::Dark) => 0x57965c,
        ("node", ThemeMode::Light) => 0x2e8540,
        _ => p.muted,
    }
}

pub fn status_label(status: &str) -> String {
    match status {
        "building" => "构建中".into(),
        "starting" => "启动中".into(),
        "running" => "运行中".into(),
        "stopping" => "停止中".into(),
        "exited" => "已退出".into(),
        "failed" => "失败".into(),
        "unknown" => "未知".into(),
        other => format!("未知（{other}）"),
    }
}

pub fn status_indicator_color(status: &str) -> u32 {
    let p = palette();
    match status {
        "running" => p.success_bright,
        "failed" => p.danger,
        "building" | "starting" | "stopping" => p.warning,
        _ => p.muted,
    }
}

pub fn is_active_status(status: &str) -> bool {
    matches!(status, "building" | "starting" | "running" | "stopping")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_ids_are_unique_and_lookup_roundtrips() {
        let mut ids = std::collections::HashSet::new();
        for theme in all_themes() {
            assert!(ids.insert(theme.id.as_str()), "duplicate theme id {}", theme.id.as_str());
            assert_eq!(ThemeId::from_id(theme.id.as_str()), Some(theme.id));
            assert_eq!(
                ThemeId::from_id(&theme.id.as_str().to_ascii_uppercase()),
                Some(theme.id)
            );
            assert_eq!(theme.id.palette().white, 0xffffff);
        }
        assert_eq!(ThemeId::from_id("nonexistent-theme"), None);
    }

    #[test]
    fn default_theme_preserves_original_palette() {
        let p = ThemeId::DefaultDark.palette();
        assert_eq!(p.mode, ThemeMode::Dark);
        assert_eq!(p.background, 0x1e1f22);
        assert_eq!(p.panel, 0x2b2d30);
        assert_eq!(p.surface, 0x25272b);
        assert_eq!(p.console_bg, 0x191a1d);
        assert_eq!(p.accent, 0x3574f0);
        assert_eq!(p.text, 0xdfe1e5);
    }

    fn relative_luminance(hex: u32) -> f64 {
        fn channel(byte: u32) -> f64 {
            let v = f64::from(byte & 0xff) / 255.0;
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        }
        0.2126 * channel(hex >> 16) + 0.7152 * channel(hex >> 8) + 0.0722 * channel(hex)
    }

    fn contrast_ratio(a: u32, b: u32) -> f64 {
        let la = relative_luminance(a);
        let lb = relative_luminance(b);
        let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
        (hi + 0.05) / (lo + 0.05)
    }

    #[test]
    fn builtin_themes_cover_dark_light_idea_vscode_with_readable_contrast() {
        let themes = all_themes();
        assert!(themes.iter().any(|t| t.palette.mode == ThemeMode::Dark));
        assert!(themes.iter().any(|t| t.palette.mode == ThemeMode::Light));
        assert!(themes.iter().any(|t| t.id == ThemeId::IdeaDarcula));
        assert!(themes.iter().any(|t| t.id == ThemeId::IdeaLight));
        assert!(themes.iter().any(|t| t.id == ThemeId::VscodeDark));
        assert!(themes.iter().any(|t| t.id == ThemeId::VscodeLight));

        for theme in themes {
            let p = &theme.palette;
            for surface in [p.background, p.panel, p.surface, p.console_bg, p.selection] {
                assert!(
                    contrast_ratio(p.text, surface) >= 4.5,
                    "theme {} text contrast too low on {surface:#08x}",
                    theme.id.as_str()
                );
            }
            assert!(
                contrast_ratio(p.white, p.accent) >= 3.5,
                "theme {} white-on-accent contrast too low",
                theme.id.as_str()
            );
            assert!(
                contrast_ratio(p.white, p.danger) >= 3.5,
                "theme {} white-on-danger contrast too low",
                theme.id.as_str()
            );
        }
    }
}
