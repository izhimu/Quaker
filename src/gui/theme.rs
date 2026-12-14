//! Quaker theme bridge projecting `perch-ui`'s unified RGBA `ThemePalette` into `u32` hex tokens
//! and exposing Quaker's tuned Obsidian-Sapphire default themes, IDE presets, and polyglot color helpers.

use std::sync::LazyLock;

use gpui::App;
use perch_ui::Color;
pub use perch_ui::{
    ActiveTheme, ThemeId, ThemeMode,
    color::{mix_hex, with_opacity},
    theme::BASE_REM_SIZE,
    ui_length,
};

const fn quaker_dark_perch_palette() -> perch_ui::ThemePalette {
    perch_ui::ThemePalette {
        mode: ThemeMode::Dark,
        console_bg: Color::hex(0x0b0e14),
        panel: Color::hex(0x0f131b),
        background: Color::hex(0x131822),
        surface: Color::hex(0x19202d),
        elevated: Color::hex(0x212a3b),
        input_bg: Color::hex(0x0d1118),
        input_focus_bg: Color::hex(0x121824),
        hero_bg: Color::hex(0x172133),
        hero_border: Color::hex(0x293c5c),
        border_subtle: Color::hex(0x1d2534),
        border: Color::hex(0x263145),
        border_strong: Color::hex(0x364660),
        selection: Color::hex(0x1a3158),
        hover: Color::hex(0x1f2838),
        ring: Color::hex_alpha(0x5ea2ff, 0.38),
        shadow: Color::hex_alpha(0x000000, 0.28),
        scrim: Color::hex_alpha(0x05080f, 0.68),
        tooltip: Color::hex(0x212a3b),
        tooltip_foreground: Color::hex(0xf0f4fa),
        text: Color::hex(0xf0f4fa),
        muted: Color::hex(0x94a3b8),
        subtle_text: Color::hex(0x64748b),
        white: Color::WHITE,
        on_accent: Color::hex(0x06152d),
        on_danger: Color::hex(0x240808),
        accent: Color::hex(0x5ea2ff),
        accent_hover: Color::hex(0x78b4ff),
        accent_active: Color::hex(0x438bf0),
        secondary: Color::hex(0x1c2536),
        secondary_foreground: Color::hex(0xd6e1f0),
        success: Color::hex(0x34c78a),
        success_bright: Color::hex(0x4ade9e),
        warning: Color::hex(0xf0ab48),
        danger: Color::hex(0xf06868),
        danger_hover: Color::hex(0xe05252),
        danger_active: Color::hex(0xc43c3c),
        radius_sm: 7.0,
        radius: 9.0,
        radius_lg: 15.0,
        window_radius: 14.0,
    }
}

const fn quaker_light_perch_palette() -> perch_ui::ThemePalette {
    perch_ui::ThemePalette {
        mode: ThemeMode::Light,
        console_bg: Color::hex(0xf2f5f9),
        panel: Color::hex(0xeef2f7),
        background: Color::hex(0xf7f9fc),
        surface: Color::hex(0xffffff),
        elevated: Color::hex(0xffffff),
        input_bg: Color::hex(0xffffff),
        input_focus_bg: Color::hex(0xffffff),
        hero_bg: Color::hex(0xedf3fd),
        hero_border: Color::hex(0xc8daf7),
        border_subtle: Color::hex(0xe2e8f0),
        border: Color::hex(0xcfd8e3),
        border_strong: Color::hex(0xb8c5d6),
        selection: Color::hex(0xdceafe),
        hover: Color::hex(0xe7eef6),
        ring: Color::hex_alpha(0x2563eb, 0.24),
        shadow: Color::hex_alpha(0x0f172a, 0.06),
        scrim: Color::hex_alpha(0x0f172a, 0.42),
        tooltip: Color::hex(0xffffff),
        tooltip_foreground: Color::hex(0x141d2b),
        text: Color::hex(0x141d2b),
        muted: Color::hex(0x55657a),
        subtle_text: Color::hex(0x738399),
        white: Color::WHITE,
        on_accent: Color::hex(0xf8fbff),
        on_danger: Color::WHITE,
        accent: Color::hex(0x2563eb),
        accent_hover: Color::hex(0x1d4ed8),
        accent_active: Color::hex(0x1e40af),
        secondary: Color::hex(0xe8eef6),
        secondary_foreground: Color::hex(0x1e4799),
        success: Color::hex(0x188659),
        success_bright: Color::hex(0x169461),
        warning: Color::hex(0xb87324),
        danger: Color::hex(0xd14343),
        danger_hover: Color::hex(0xb93232),
        danger_active: Color::hex(0x992626),
        radius_sm: 7.0,
        radius: 9.0,
        radius_lg: 15.0,
        window_radius: 14.0,
    }
}

/// Resolves the canonical `perch_ui::ThemePalette` for Quaker, applying Quaker's tuned
/// Obsidian-Sapphire dark and Porcelain-Cobalt light palettes for the default pair.
#[inline]
pub fn perch_palette(id: ThemeId) -> perch_ui::ThemePalette {
    match id {
        ThemeId::QuakerDark => quaker_dark_perch_palette(),
        ThemeId::QuakerLight => quaker_light_perch_palette(),
        _ => id.palette(),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ThemePalette {
    pub mode: ThemeMode,
    pub background: u32,
    pub panel: u32,
    pub surface: u32,
    pub elevated: u32,
    pub console_bg: u32,
    pub input_bg: u32,
    pub input_focus_bg: u32,
    pub hero_bg: u32,
    pub hero_border: u32,
    pub border: u32,
    pub border_subtle: u32,
    pub selection: u32,
    pub hover: u32,

    pub text: u32,
    pub muted: u32,
    pub subtle_text: u32,
    pub white: u32,
    pub on_accent: u32,
    pub on_danger: u32,

    pub accent: u32,
    pub accent_hover: u32,
    pub success: u32,
    pub success_bright: u32,
    pub warning: u32,
    pub danger: u32,
    pub danger_hover: u32,
}

impl ThemePalette {
    #[inline]
    pub fn from_perch(p: perch_ui::ThemePalette) -> Self {
        Self {
            mode: p.mode,
            background: p.background.to_hex(),
            panel: p.panel.to_hex(),
            surface: p.surface.to_hex(),
            elevated: p.elevated.to_hex(),
            console_bg: p.console_bg.to_hex(),
            input_bg: p.input_bg.to_hex(),
            input_focus_bg: p.input_focus_bg.to_hex(),
            hero_bg: p.hero_bg.to_hex(),
            hero_border: p.hero_border.to_hex(),
            border: p.border.to_hex(),
            border_subtle: p.border_subtle.to_hex(),
            selection: p.selection.to_hex(),
            hover: p.hover.to_hex(),
            text: p.text.to_hex(),
            muted: p.muted.to_hex(),
            subtle_text: p.subtle_text.to_hex(),
            white: p.white.to_hex(),
            on_accent: p.on_accent.to_hex(),
            on_danger: p.on_danger.to_hex(),
            accent: p.accent.to_hex(),
            accent_hover: p.accent_hover.to_hex(),
            success: p.success.to_hex(),
            success_bright: p.success_bright.to_hex(),
            warning: p.warning.to_hex(),
            danger: p.danger.to_hex(),
            danger_hover: p.danger_hover.to_hex(),
        }
    }

    /// Returns `(hero_bg, hero_border)` for Hero cards.
    pub fn hero_colors(&self) -> (u32, u32) {
        (self.hero_bg, self.hero_border)
    }

    /// Returns `(pill_bg, pill_border, pill_bar, active_icon)` for sidebar navigation capsules.
    pub fn nav_capsule_colors(&self) -> (u32, u32, u32, u32) {
        match self.mode {
            ThemeMode::Dark => (
                mix_hex(self.panel, self.accent, 0.16),
                mix_hex(self.border, self.accent, 0.40),
                self.accent,
                mix_hex(self.accent, 0xffffff, 0.24),
            ),
            ThemeMode::Light => (
                mix_hex(self.panel, self.accent, 0.11),
                mix_hex(self.border, self.accent, 0.34),
                self.accent,
                self.accent,
            ),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ThemeDefinition {
    pub id: ThemeId,
    pub name: &'static str,
    pub subtitle: &'static str,
    pub palette: ThemePalette,
}

const QUAKER_THEME_IDS: [ThemeId; 10] = [
    ThemeId::QuakerDark,
    ThemeId::QuakerLight,
    ThemeId::IdeaDarcula,
    ThemeId::IdeaLight,
    ThemeId::VscodeDark,
    ThemeId::VscodeLight,
    ThemeId::GithubDark,
    ThemeId::GithubLight,
    ThemeId::OneDark,
    ThemeId::Nord,
];

static QUAKER_THEMES: LazyLock<[ThemeDefinition; 10]> = LazyLock::new(|| {
    QUAKER_THEME_IDS.map(|id| {
        let def = id.definition();
        let (name, subtitle) = match id {
            ThemeId::QuakerDark => ("默认深色", "Obsidian · 曜石蓝宝深色"),
            ThemeId::QuakerLight => ("默认浅色", "Porcelain · 凝脂钴蓝浅色"),
            _ => (def.name, def.subtitle),
        };
        ThemeDefinition {
            id,
            name,
            subtitle,
            palette: ThemePalette::from_perch(perch_palette(id)),
        }
    })
});

pub fn all_themes() -> &'static [ThemeDefinition] {
    &*QUAKER_THEMES
}

pub fn theme_definition(id: ThemeId) -> ThemeDefinition {
    all_themes()
        .iter()
        .copied()
        .find(|t| t.id == id)
        .unwrap_or_else(|| {
            let def = id.definition();
            ThemeDefinition {
                id,
                name: def.name,
                subtitle: def.subtitle,
                palette: ThemePalette::from_perch(perch_palette(id)),
            }
        })
}

/// Returns the `u32` hex `ThemePalette` for a specific `ThemeId`.
#[cfg(test)]
#[inline]
pub fn hex_palette(id: ThemeId) -> ThemePalette {
    ThemePalette::from_perch(perch_palette(id))
}

/// Returns the active (or mid-crossfade interpolated) `ThemePalette`.
#[inline]
pub fn palette() -> ThemePalette {
    ThemePalette::from_perch(perch_ui::theme::palette())
}

pub fn set_theme(cx: &mut App, id: ThemeId) {
    perch_ui::theme::set_theme(cx, id);
    perch_ui::theme::set_blended_palette(cx, Some(perch_palette(id)));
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
    const COLORS: [u32; 6] = [0x5ea2ff, 0x9b7bf7, 0x38b89a, 0xe59256, 0xd46b9e, 0x4ca874];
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
        ("cargo", ThemeMode::Dark) => 0xf2a672,
        ("cargo", ThemeMode::Light) => 0xa8501c,
        ("maven", ThemeMode::Dark) => 0xa992ff,
        ("maven", ThemeMode::Light) => 0x6338c9,
        ("node", ThemeMode::Dark) => 0x5ee0b5,
        ("node", ThemeMode::Light) => 0x167858,
        _ => p.muted,
    }
}

/// Returns `(background_hex, foreground_hex)` for project kind squircle avatars in the sidebar.
pub fn kind_avatar_colors(kind: &str) -> (u32, u32) {
    let p = palette();
    match (kind, p.mode) {
        ("node", ThemeMode::Dark) => (mix_hex(p.surface, 0x4ade9e, 0.16), 0x6ee7b7),
        ("node", ThemeMode::Light) => (mix_hex(p.surface, 0x188659, 0.12), 0x167858),
        ("cargo", ThemeMode::Dark) => (mix_hex(p.surface, 0xf2a672, 0.16), 0xf5b589),
        ("cargo", ThemeMode::Light) => (mix_hex(p.surface, 0xc25e22, 0.12), 0xa8501c),
        ("maven", ThemeMode::Dark) => (mix_hex(p.surface, 0x9b7ff8, 0.17), 0xb7a4ff),
        ("maven", ThemeMode::Light) => (mix_hex(p.surface, 0x6338c9, 0.11), 0x6338c9),
        (_, ThemeMode::Dark) => (mix_hex(p.surface, p.accent, 0.15), p.accent),
        (_, ThemeMode::Light) => (mix_hex(p.surface, p.accent, 0.11), p.accent),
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

    fn relative_luminance(c: Color) -> f64 {
        fn channel(v: f32) -> f64 {
            let v = f64::from(v.clamp(0.0, 1.0));
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        }
        0.2126 * channel(c.r) + 0.7152 * channel(c.g) + 0.0722 * channel(c.b)
    }

    fn contrast_ratio(a: Color, b: Color) -> f64 {
        let la = relative_luminance(a);
        let lb = relative_luminance(b);
        let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
        (hi + 0.05) / (lo + 0.05)
    }

    #[test]
    fn quaker_theme_bridge_preserves_obsidian_sapphire_wcag_and_legacy_ids() {
        assert_eq!(all_themes().len(), 10);
        assert_eq!(ThemeId::from_id("default-dark"), Some(ThemeId::QuakerDark));
        assert_eq!(
            ThemeId::from_id("default-light"),
            Some(ThemeId::QuakerLight)
        );

        let dark = hex_palette(ThemeId::QuakerDark);
        assert_eq!(dark.mode, ThemeMode::Dark);
        assert_eq!(dark.panel, 0x0f131b);
        assert_eq!(dark.background, 0x131822);
        assert_eq!(dark.surface, 0x19202d);
        assert_eq!(dark.accent, 0x5ea2ff);

        let light = hex_palette(ThemeId::QuakerLight);
        assert_eq!(light.mode, ThemeMode::Light);
        assert_eq!(light.panel, 0xeef2f7);
        assert_eq!(light.accent, 0x2563eb);

        for id in QUAKER_THEME_IDS {
            let p = perch_palette(id);
            for surface in [
                p.background,
                p.panel,
                p.surface,
                p.elevated,
                p.console_bg,
                p.selection,
                p.hero_bg,
            ] {
                assert!(
                    contrast_ratio(p.text, surface) >= 4.5,
                    "theme {} text contrast too low",
                    id.as_str()
                );
            }
            assert!(contrast_ratio(p.on_accent, p.accent) >= 3.5);
            assert!(contrast_ratio(p.on_danger, p.danger) >= 3.5);
            if p.is_dark() {
                assert!(relative_luminance(p.console_bg) < relative_luminance(p.panel));
                assert!(relative_luminance(p.panel) < relative_luminance(p.background));
                assert!(relative_luminance(p.background) < relative_luminance(p.surface));
                assert!(relative_luminance(p.surface) < relative_luminance(p.elevated));
            } else {
                assert!(relative_luminance(p.panel) < relative_luminance(p.background));
                assert!(relative_luminance(p.background) < relative_luminance(p.surface));
                assert!(relative_luminance(p.surface) <= relative_luminance(p.elevated));
            }
        }

        assert_eq!(
            ThemeId::QuakerDark.toggled_mode_pair_for(ThemeId::QuakerDark),
            ThemeId::QuakerLight
        );
        assert_eq!(
            ThemeId::OneDark.toggled_mode_pair_for(ThemeId::QuakerDark),
            ThemeId::QuakerLight
        );
    }
}
