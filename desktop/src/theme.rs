use gpui::{Hsla, Rems, rems, rgb};

pub const BASE_REM_SIZE: f32 = 16.;

pub fn ui_length(pixels_at_default_size: f32) -> Rems {
    rems(pixels_at_default_size / BASE_REM_SIZE)
}

pub const BACKGROUND: u32 = 0x1e1f22;
pub const PANEL: u32 = 0x2b2d30;
pub const SURFACE: u32 = 0x25272b;
pub const CONSOLE_BG: u32 = 0x191a1d;
pub const BORDER: u32 = 0x393b40;
pub const BORDER_SUBTLE: u32 = 0x303237;
pub const SELECTION: u32 = 0x2e436e;
pub const HOVER: u32 = 0x33353a;

pub const TEXT: u32 = 0xdfe1e5;
pub const MUTED: u32 = 0x9da0a8;
pub const SUBTLE_TEXT: u32 = 0x6f737a;
pub const WHITE: u32 = 0xffffff;

pub const ACCENT: u32 = 0x3574f0;
pub const ACCENT_HOVER: u32 = 0x4682f5;
pub const SUCCESS: u32 = 0x57965c;
pub const SUCCESS_BRIGHT: u32 = 0x5fad65;
pub const WARNING: u32 = 0xd08935;
pub const DANGER: u32 = 0xdb5c5c;
pub const DANGER_HOVER: u32 = 0xe36c6c;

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
    match kind {
        "cargo" => 0xd97742,
        "maven" => 0x5d8ce0,
        "node" => 0x57965c,
        _ => MUTED,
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
    match status {
        "running" => SUCCESS_BRIGHT,
        "failed" => DANGER,
        "building" | "starting" | "stopping" => WARNING,
        _ => MUTED,
    }
}

pub fn is_active_status(status: &str) -> bool {
    matches!(status, "building" | "starting" | "running" | "stopping")
}
