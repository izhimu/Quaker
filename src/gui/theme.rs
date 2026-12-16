//! Quaker upper-layer theme system (`ThemeId: perch_ui::ThemeDescriptor`), Obsidian-Sapphire
//! brand palettes, neutral IDE presets, `u32` hex token projection, and polyglot color helpers.
//!
//! Keeps Quaker's brand colors strictly in Quaker's application layer while consuming `perch-ui`'s
//! pure theme abstraction, RGBA crossfade engine, frosted backdrop derivation, and WCAG validation.

use std::sync::LazyLock;

use gpui::App;
use perch_ui::{HexPaletteSpec, ThemeDescriptor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

pub use perch_ui::{
    ActiveTheme, ThemeMode,
    color::{mix_hex, with_opacity},
    theme::BASE_REM_SIZE,
    ui_length,
};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum ThemeId {
    #[default]
    QuakerDark,
    QuakerLight,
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
    pub const ALL: [Self; 10] = [
        Self::QuakerDark,
        Self::QuakerLight,
        Self::IdeaDarcula,
        Self::IdeaLight,
        Self::VscodeDark,
        Self::VscodeLight,
        Self::GithubDark,
        Self::GithubLight,
        Self::OneDark,
        Self::Nord,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::QuakerDark => "quaker-dark",
            Self::QuakerLight => "quaker-light",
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

    /// Parses a persisted theme identifier, including Quaker's legacy `"default-dark"` / `"default-light"` IDs.
    pub fn from_id(value: &str) -> Option<Self> {
        let normalized = value.trim().to_ascii_lowercase();
        match normalized.as_str() {
            "default-dark" => Some(Self::QuakerDark),
            "default-light" => Some(Self::QuakerLight),
            _ => Self::ALL.into_iter().find(|t| t.as_str() == normalized),
        }
    }

    /// Parses a persisted theme identifier, falling back to `fallback` when missing or unrecognized.
    pub fn from_id_or(value: Option<&str>, fallback: Self) -> Self {
        value.and_then(Self::from_id).unwrap_or(fallback)
    }

    /// Returns the paired Light/Dark counterpart, falling back to `QuakerLight` for dark-only IDE presets.
    pub const fn toggled_mode_pair_for(self, _app_default: Self) -> Self {
        match self {
            Self::QuakerDark => Self::QuakerLight,
            Self::QuakerLight => Self::QuakerDark,
            Self::IdeaDarcula => Self::IdeaLight,
            Self::IdeaLight => Self::IdeaDarcula,
            Self::VscodeDark => Self::VscodeLight,
            Self::VscodeLight => Self::VscodeDark,
            Self::GithubDark => Self::GithubLight,
            Self::GithubLight => Self::GithubDark,
            Self::OneDark | Self::Nord => Self::QuakerLight,
        }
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
        Ok(Self::from_id_or(raw.as_deref(), Self::QuakerDark))
    }
}

const QUAKER_DARK_PALETTE: perch_ui::ThemePalette =
    perch_ui::ThemePalette::from_hex_spec(HexPaletteSpec {
        mode: ThemeMode::Dark,
        console_bg: 0x0b0e14,
        panel: 0x0f131b,
        background: 0x131822,
        surface: 0x19202d,
        elevated: 0x212a3b,
        input_bg: 0x0d1118,
        input_focus_bg: 0x121824,
        hero_bg: Some(0x172133),
        hero_border: Some(0x293c5c),
        border_subtle: 0x1d2534,
        border: 0x263145,
        border_strong: 0x364660,
        selection: 0x1a3158,
        hover: 0x1f2838,
        text: 0xf0f4fa,
        muted: 0x94a3b8,
        subtle_text: 0x64748b,
        on_accent: 0x06152d,
        on_danger: 0x240808,
        accent: 0x5ea2ff,
        accent_hover: 0x78b4ff,
        accent_active: 0x438bf0,
        secondary: 0x1c2536,
        secondary_foreground: 0xd6e1f0,
        success: 0x34c78a,
        success_bright: 0x4ade9e,
        warning: 0xf0ab48,
        danger: 0xf06868,
        danger_hover: 0xe05252,
        danger_active: 0xc43c3c,
    });

const QUAKER_LIGHT_PALETTE: perch_ui::ThemePalette =
    perch_ui::ThemePalette::from_hex_spec(HexPaletteSpec {
        mode: ThemeMode::Light,
        console_bg: 0xf2f5f9,
        panel: 0xeef2f7,
        background: 0xf7f9fc,
        surface: 0xffffff,
        elevated: 0xffffff,
        input_bg: 0xffffff,
        input_focus_bg: 0xffffff,
        hero_bg: Some(0xedf3fd),
        hero_border: Some(0xc8daf7),
        border_subtle: 0xe2e8f0,
        border: 0xcfd8e3,
        border_strong: 0xb8c5d6,
        selection: 0xdceafe,
        hover: 0xe7eef6,
        text: 0x141d2b,
        muted: 0x55657a,
        subtle_text: 0x738399,
        on_accent: 0xf8fbff,
        on_danger: 0xffffff,
        accent: 0x2563eb,
        accent_hover: 0x1d4ed8,
        accent_active: 0x1e40af,
        secondary: 0xe8eef6,
        secondary_foreground: 0x1e4799,
        success: 0x188659,
        success_bright: 0x169461,
        warning: 0xb87324,
        danger: 0xd14343,
        danger_hover: 0xb93232,
        danger_active: 0x992626,
    });

const IDEA_DARCULA_PALETTE: perch_ui::ThemePalette =
    perch_ui::ThemePalette::from_hex_spec(HexPaletteSpec {
        mode: ThemeMode::Dark,
        console_bg: 0x16181c,
        panel: 0x1b1d21,
        background: 0x1e1f22,
        surface: 0x26282d,
        elevated: 0x30333a,
        input_bg: 0x191b1f,
        input_focus_bg: 0x212328,
        hero_bg: None,
        hero_border: None,
        border_subtle: 0x2b2e34,
        border: 0x383b42,
        border_strong: 0x464a54,
        selection: 0x233554,
        hover: 0x30333a,
        text: 0xdfe1e5,
        muted: 0x9da1ab,
        subtle_text: 0x727782,
        on_accent: 0x091326,
        on_danger: 0x240a0d,
        accent: 0x548af7,
        accent_hover: 0x6b9bfa,
        accent_active: 0x3f78eb,
        secondary: 0x282b31,
        secondary_foreground: 0xcfd2d9,
        success: 0x4ca965,
        success_bright: 0x66c27d,
        warning: 0xe5a94c,
        danger: 0xf06870,
        danger_hover: 0xf57f86,
        danger_active: 0xd94e57,
    });

const IDEA_LIGHT_PALETTE: perch_ui::ThemePalette =
    perch_ui::ThemePalette::from_hex_spec(HexPaletteSpec {
        mode: ThemeMode::Light,
        console_bg: 0xf2f4f8,
        panel: 0xebedf2,
        background: 0xf7f8fa,
        surface: 0xffffff,
        elevated: 0xffffff,
        input_bg: 0xffffff,
        input_focus_bg: 0xffffff,
        hero_bg: None,
        hero_border: None,
        border_subtle: 0xe1e4ec,
        border: 0xcbd0dc,
        border_strong: 0xb7becd,
        selection: 0xd8e4ff,
        hover: 0xe6e9f0,
        text: 0x1e1f22,
        muted: 0x5a5f6e,
        subtle_text: 0x7a808f,
        on_accent: 0xffffff,
        on_danger: 0xffffff,
        accent: 0x3574f0,
        accent_hover: 0x2662dc,
        accent_active: 0x1d52bf,
        secondary: 0xe6e9f0,
        secondary_foreground: 0x2756b8,
        success: 0x268544,
        success_bright: 0x268544,
        warning: 0xb86e11,
        danger: 0xd63646,
        danger_hover: 0xbd2837,
        danger_active: 0xa11e2b,
    });

const VSCODE_DARK_PALETTE: perch_ui::ThemePalette =
    perch_ui::ThemePalette::from_hex_spec(HexPaletteSpec {
        mode: ThemeMode::Dark,
        console_bg: 0x141416,
        panel: 0x18181a,
        background: 0x1e1e20,
        surface: 0x252528,
        elevated: 0x2e2f33,
        input_bg: 0x171719,
        input_focus_bg: 0x1f1f22,
        hero_bg: None,
        hero_border: None,
        border_subtle: 0x2a2a2e,
        border: 0x3a3a3f,
        border_strong: 0x4a4a50,
        selection: 0x163a5f,
        hover: 0x2e2f33,
        text: 0xdcdce0,
        muted: 0x9d9da6,
        subtle_text: 0x72747d,
        on_accent: 0x07192e,
        on_danger: 0x240909,
        accent: 0x3794ff,
        accent_hover: 0x52a3ff,
        accent_active: 0x2280eb,
        secondary: 0x27272b,
        secondary_foreground: 0xceced4,
        success: 0x4fa85a,
        success_bright: 0x63c06f,
        warning: 0xd9a838,
        danger: 0xf15b5b,
        danger_hover: 0xf57373,
        danger_active: 0xd94343,
    });

const VSCODE_LIGHT_PALETTE: perch_ui::ThemePalette =
    perch_ui::ThemePalette::from_hex_spec(HexPaletteSpec {
        mode: ThemeMode::Light,
        console_bg: 0xf3f3f6,
        panel: 0xededf0,
        background: 0xf7f7f9,
        surface: 0xffffff,
        elevated: 0xffffff,
        input_bg: 0xffffff,
        input_focus_bg: 0xffffff,
        hero_bg: None,
        hero_border: None,
        border_subtle: 0xe2e2e6,
        border: 0xceced4,
        border_strong: 0xbabac2,
        selection: 0xd6ebff,
        hover: 0xe8e8ed,
        text: 0x242429,
        muted: 0x5f5f69,
        subtle_text: 0x82828c,
        on_accent: 0xffffff,
        on_danger: 0xffffff,
        accent: 0x005fb8,
        accent_hover: 0x004c94,
        accent_active: 0x003c75,
        secondary: 0xe8e8ed,
        secondary_foreground: 0x004c94,
        success: 0x2e7d32,
        success_bright: 0x2e7d32,
        warning: 0xb57d05,
        danger: 0xc93232,
        danger_hover: 0xb02525,
        danger_active: 0x941c1c,
    });

const GITHUB_DARK_PALETTE: perch_ui::ThemePalette =
    perch_ui::ThemePalette::from_hex_spec(HexPaletteSpec {
        mode: ThemeMode::Dark,
        console_bg: 0x090d12,
        panel: 0x0d1117,
        background: 0x11161d,
        surface: 0x161c24,
        elevated: 0x1e2530,
        input_bg: 0x0d1117,
        input_focus_bg: 0x141a22,
        hero_bg: None,
        hero_border: None,
        border_subtle: 0x212832,
        border: 0x303843,
        border_strong: 0x414b59,
        selection: 0x1b3659,
        hover: 0x1e2530,
        text: 0xe6edf3,
        muted: 0x8b949e,
        subtle_text: 0x6e7681,
        on_accent: 0x08192e,
        on_danger: 0x260807,
        accent: 0x58a6ff,
        accent_hover: 0x79b8ff,
        accent_active: 0x3d91f2,
        secondary: 0x19202a,
        secondary_foreground: 0xc9d1d9,
        success: 0x2ea043,
        success_bright: 0x3fb950,
        warning: 0xd29922,
        danger: 0xf85149,
        danger_hover: 0xff6a63,
        danger_active: 0xda3633,
    });

const GITHUB_LIGHT_PALETTE: perch_ui::ThemePalette =
    perch_ui::ThemePalette::from_hex_spec(HexPaletteSpec {
        mode: ThemeMode::Light,
        console_bg: 0xf3f5f8,
        panel: 0xeef1f4,
        background: 0xf6f8fa,
        surface: 0xffffff,
        elevated: 0xffffff,
        input_bg: 0xffffff,
        input_focus_bg: 0xffffff,
        hero_bg: None,
        hero_border: None,
        border_subtle: 0xe1e6eb,
        border: 0xd0d7de,
        border_strong: 0xbac3cc,
        selection: 0xddf4ff,
        hover: 0xe8edf2,
        text: 0x1f2328,
        muted: 0x59636e,
        subtle_text: 0x79828e,
        on_accent: 0xffffff,
        on_danger: 0xffffff,
        accent: 0x0969da,
        accent_hover: 0x0550ae,
        accent_active: 0x033d8b,
        secondary: 0xe8edf2,
        secondary_foreground: 0x0550ae,
        success: 0x1a7f37,
        success_bright: 0x1a7f37,
        warning: 0x9a6700,
        danger: 0xcf222e,
        danger_hover: 0xa40e26,
        danger_active: 0x82071e,
    });

const ONE_DARK_PALETTE: perch_ui::ThemePalette =
    perch_ui::ThemePalette::from_hex_spec(HexPaletteSpec {
        mode: ThemeMode::Dark,
        console_bg: 0x181b20,
        panel: 0x1d2026,
        background: 0x21252b,
        surface: 0x282c34,
        elevated: 0x313640,
        input_bg: 0x1b1e24,
        input_focus_bg: 0x23272f,
        hero_bg: None,
        hero_border: None,
        border_subtle: 0x2d323c,
        border: 0x3b414d,
        border_strong: 0x4b5261,
        selection: 0x273a59,
        hover: 0x313640,
        text: 0xd7dae0,
        muted: 0x9198a6,
        subtle_text: 0x6b727f,
        on_accent: 0x091c2b,
        on_danger: 0x240c0e,
        accent: 0x61afef,
        accent_hover: 0x78bcf2,
        accent_active: 0x4a9ee3,
        secondary: 0x2a2f38,
        secondary_foreground: 0xc8ccd4,
        success: 0x689d6a,
        success_bright: 0x8ec07c,
        warning: 0xe0a96d,
        danger: 0xe06c75,
        danger_hover: 0xe8838b,
        danger_active: 0xc9555e,
    });

const NORD_PALETTE: perch_ui::ThemePalette =
    perch_ui::ThemePalette::from_hex_spec(HexPaletteSpec {
        mode: ThemeMode::Dark,
        console_bg: 0x1f242d,
        panel: 0x242933,
        background: 0x292f3a,
        surface: 0x303744,
        elevated: 0x3b4353,
        input_bg: 0x222730,
        input_focus_bg: 0x2b313d,
        hero_bg: None,
        hero_border: None,
        border_subtle: 0x363e4d,
        border: 0x454f62,
        border_strong: 0x546078,
        selection: 0x354a66,
        hover: 0x3b4353,
        text: 0xeceff4,
        muted: 0xa5b1c2,
        subtle_text: 0x7e8ba3,
        on_accent: 0x0e2026,
        on_danger: 0x240c0f,
        accent: 0x88c0d0,
        accent_hover: 0x9accd9,
        accent_active: 0x71b0c2,
        secondary: 0x323947,
        secondary_foreground: 0xd8dee9,
        success: 0x78a16b,
        success_bright: 0xa3be8c,
        warning: 0xebcb8b,
        danger: 0xd06f79,
        danger_hover: 0xdc858e,
        danger_active: 0xba5963,
    });

impl ThemeDescriptor for ThemeId {
    fn id(self) -> &'static str {
        self.as_str()
    }

    fn name(self) -> &'static str {
        match self {
            Self::QuakerDark => "默认深色",
            Self::QuakerLight => "默认浅色",
            Self::IdeaDarcula => "IDEA Darcula",
            Self::IdeaLight => "IDEA Light",
            Self::VscodeDark => "VS Code Dark+",
            Self::VscodeLight => "VS Code Light+",
            Self::GithubDark => "GitHub Dark",
            Self::GithubLight => "GitHub Light",
            Self::OneDark => "One Dark Pro",
            Self::Nord => "Nord",
        }
    }

    fn subtitle(self) -> &'static str {
        match self {
            Self::QuakerDark => "Obsidian · 曜石蓝宝深色",
            Self::QuakerLight => "Porcelain · 凝脂钴蓝浅色",
            Self::IdeaDarcula => "JetBrains New UI · 深色",
            Self::IdeaLight => "JetBrains New UI · 浅色",
            Self::VscodeDark => "VS Code · 深色",
            Self::VscodeLight => "VS Code · 浅色",
            Self::GithubDark => "GitHub · 深色",
            Self::GithubLight => "GitHub · 浅色",
            Self::OneDark => "Atom / VS Code · 深色",
            Self::Nord => "Arctic · 深色",
        }
    }

    fn palette(self) -> perch_ui::ThemePalette {
        match self {
            Self::QuakerDark => QUAKER_DARK_PALETTE,
            Self::QuakerLight => QUAKER_LIGHT_PALETTE,
            Self::IdeaDarcula => IDEA_DARCULA_PALETTE,
            Self::IdeaLight => IDEA_LIGHT_PALETTE,
            Self::VscodeDark => VSCODE_DARK_PALETTE,
            Self::VscodeLight => VSCODE_LIGHT_PALETTE,
            Self::GithubDark => GITHUB_DARK_PALETTE,
            Self::GithubLight => GITHUB_LIGHT_PALETTE,
            Self::OneDark => ONE_DARK_PALETTE,
            Self::Nord => NORD_PALETTE,
        }
    }

    fn toggled_mode_pair(self) -> Self {
        self.toggled_mode_pair_for(Self::QuakerDark)
    }
}

/// Resolves the canonical `perch_ui::ThemePalette` for a Quaker [`ThemeId`].
#[inline]
pub fn perch_palette(id: ThemeId) -> perch_ui::ThemePalette {
    id.palette()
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

static QUAKER_THEMES: LazyLock<[ThemeDefinition; 10]> = LazyLock::new(|| {
    ThemeId::ALL.map(|id| ThemeDefinition {
        id,
        name: id.name(),
        subtitle: id.subtitle(),
        palette: ThemePalette::from_perch(perch_palette(id)),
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
        .unwrap_or_else(|| ThemeDefinition {
            id,
            name: id.name(),
            subtitle: id.subtitle(),
            palette: ThemePalette::from_perch(perch_palette(id)),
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
        "gradle" => "Gradle",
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
        ("gradle", ThemeMode::Dark) => 0x4cc9f0,
        ("gradle", ThemeMode::Light) => 0x0e7490,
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
        ("gradle", ThemeMode::Dark) => (mix_hex(p.surface, 0x38bdf8, 0.16), 0x7dd3fc),
        ("gradle", ThemeMode::Light) => (mix_hex(p.surface, 0x0e7490, 0.12), 0x0e7490),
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

    #[test]
    fn quaker_theme_descriptor_catalog_passes_perch_palette_gates_and_legacy_ids() {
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

        for id in ThemeId::ALL {
            let p = perch_palette(id);
            perch_ui::validate_palette(&p)
                .unwrap_or_else(|err| panic!("theme {} failed palette gate: {err}", id.as_str()));
            let frosted = p.frosted_backdrop();
            assert!(frosted.panel.a < 1.0 && frosted.background.a < 1.0);
            assert_eq!(frosted.text.a, 1.0);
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
