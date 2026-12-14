//! Quaker launcher UI components delegating shared foundation primitives (`text_tooltip`,
//! `svg_icon_path`, `hero_card_with_glow`, `segmented_pill_group`, `sidebar_nav_track`,
//! `toggle_switch`, `key_hint`) to `perch-ui` while preserving Quaker's polyglot action controls.

use std::rc::Rc;

use gpui::{
    App, ClickEvent, ElementId, Hsla, SharedString, Window, WindowControlArea, div, hsla,
    prelude::*, px, rgb, svg,
};
pub use perch_ui::components::text_tooltip;
use perch_ui::{
    color::lerp_color,
    motion::{
        DURATION_FAST, DURATION_MICRO, animated_bool, animated_colors, animated_transition,
        ease_out_cubic, lerp, pulse_dot, spinning_icon, with_focus_visible,
    },
};

use crate::gui::theme::{
    ThemeMode, is_active_status, kind_color, kind_label, mix_hex, palette, ui_length, with_opacity,
};

#[inline]
pub fn svg_icon(path: &'static str, size_px: f32, color: u32) -> impl IntoElement {
    perch_ui::icons::svg_icon_path(path, size_px, color)
}

/// Waldo-suite Hero Surface Card with dynamic top-right diagonal ambient glow and expanding
/// `1.25px` fading pulse wave arcs (`glow_time_secs` animates while active & window-focused).
pub fn waldo_hero_card_with_glow(
    glow_time_secs: Option<f32>,
    active: bool,
    content: impl IntoElement,
) -> gpui::Div {
    let p = perch_ui::theme::palette();
    perch_ui::components::hero_card_with_glow(&p, glow_time_secs, active, 15.0, content)
}

#[derive(Clone, Copy)]
pub enum WindowControlKind {
    Minimize,
    Maximize,
    Close,
}

/// Waldo-suite 34x28 unified window control button (solid `#e04f54` crimson + white icon on Close hover).
pub fn window_control_button(
    id: impl Into<ElementId>,
    area: WindowControlArea,
    kind: WindowControlKind,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let c = palette();
    let neutral_hover: Hsla = match c.mode {
        ThemeMode::Dark => with_opacity(0xffffff, 0.08),
        ThemeMode::Light => with_opacity(0x0f1a14, 0.075),
    };
    let (icon_path, hover_bg, hover_text, tooltip, group_name): (
        &str,
        Hsla,
        u32,
        &'static str,
        &'static str,
    ) = match kind {
        WindowControlKind::Minimize => (
            "icons/win-min.svg",
            neutral_hover,
            c.text,
            "最小化",
            "win-ctrl-min",
        ),
        WindowControlKind::Maximize => (
            "icons/win-max.svg",
            neutral_hover,
            c.text,
            "最大化",
            "win-ctrl-max",
        ),
        WindowControlKind::Close => (
            "icons/win-close.svg",
            rgb(0xe04f54).into(),
            0xffffff,
            "关闭",
            "win-ctrl-close",
        ),
    };

    div()
        .id(id)
        .group(group_name)
        .flex()
        .items_center()
        .justify_center()
        .w(ui_length(34.))
        .h(ui_length(28.))
        .rounded(ui_length(7.))
        .cursor_pointer()
        .window_control_area(area)
        .tooltip(text_tooltip(tooltip))
        .text_color(rgb(c.muted))
        .on_click(on_click)
        .hover(move |style| style.bg(hover_bg).text_color(rgb(hover_text)))
        .active(|style| style.opacity(0.82))
        .child(
            svg()
                .path(icon_path)
                .w(ui_length(12.5))
                .h(ui_length(12.5))
                .flex_none()
                .text_color(rgb(c.muted))
                .group_hover(group_name, move |style| style.text_color(rgb(hover_text))),
        )
}

pub fn menu_item(
    id: impl Into<ElementId>,
    icon_path: &'static str,
    label: &'static str,
    danger: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let c = palette();
    let el_id: ElementId = id.into();
    let text_color = if danger { c.danger } else { c.muted };
    let hover_text = if danger { c.danger } else { c.text };
    let icon_color = if danger { c.danger } else { c.muted };
    with_focus_visible(move |show_focus| {
        div()
            .id(el_id)
            .w_full()
            .h(ui_length(32.))
            .px_2p5()
            .flex()
            .items_center()
            .gap_2()
            .rounded(ui_length(8.))
            .cursor_pointer()
            .text_xs()
            .text_color(rgb(text_color))
            .tab_index(0)
            .when(show_focus, |el| {
                el.focus(move |style| style.border_1().border_color(rgb(c.accent)))
            })
            .hover(move |style| {
                style
                    .text_color(rgb(hover_text))
                    .bg(if danger {
                        with_opacity(c.danger, 0.12)
                    } else {
                        rgb(c.elevated).into()
                    })
            })
            .active(move |style| {
                style.bg(if danger {
                    with_opacity(c.danger, 0.20)
                } else {
                    rgb(c.surface).into()
                })
            })
            .on_click(on_click)
            .child(svg_icon(icon_path, 14., icon_color))
            .child(div().whitespace_nowrap().child(label))
            .into_any_element()
    })
}

/// Inline horizontal sliding segmented pill track (`200ms` glide) delegated to `perch-ui`.
pub fn segmented_bar(
    id: impl Into<ElementId>,
    selected_index: usize,
    _track_bg_hint: u32,
    items: Vec<gpui::AnyElement>,
) -> impl IntoElement {
    let p = perch_ui::theme::palette();
    perch_ui::components::segmented_pill_group(&p, id, selected_index, false, items)
}

/// Full-width horizontal sliding segmented pill track (`w: 100%`, `200ms` glide) delegated to `perch-ui`.
pub fn segmented_bar_full(
    id: impl Into<ElementId>,
    selected_index: usize,
    items: Vec<gpui::AnyElement>,
) -> impl IntoElement {
    let p = perch_ui::theme::palette();
    perch_ui::components::segmented_pill_group(&p, id, selected_index, true, items)
}

/// Vertical sliding sidebar navigation capsule track delegated to `perch-ui`.
pub fn vertical_nav_bar(
    id: impl Into<ElementId>,
    selected_index: usize,
    items: Vec<gpui::AnyElement>,
) -> impl IntoElement {
    let p = perch_ui::theme::palette();
    perch_ui::components::sidebar_nav_track(&p, id, selected_index, items)
}

/// Clickable pill item with optional `(count_str, highlight_green)` badge for `segmented_bar_full` / `segmented_bar`.
pub fn segmented_pill_item(
    id: impl Into<ElementId>,
    label: &'static str,
    selected: bool,
    badge: Option<(String, bool)>,
    height_px: f32,
    stretch: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let c = palette();
    let el_id: ElementId = id.into();
    let anim_id = (el_id.clone(), "seg-pill-item-anim");
    let on_click = Rc::new(on_click);
    div()
        .when(stretch, |d| d.flex_1().min_w_0())
        .child(animated_bool(
            anim_id,
            selected,
            DURATION_FAST,
            ease_out_cubic,
            move |t| {
                let text_color = lerp_color(rgb(c.muted), rgb(c.text), t);
                let on_click = Rc::clone(&on_click);
                let el_id = el_id.clone();
                let badge = badge.clone();
                with_focus_visible(move |show_focus| {
                    div()
                        .id(el_id)
                        .w_full()
                        .h(ui_length(height_px))
                        .px_2p5()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap_1p5()
                        .rounded(ui_length(7.))
                        .text_xs()
                        .font_weight(if selected {
                            gpui::FontWeight::SEMIBOLD
                        } else {
                            gpui::FontWeight::MEDIUM
                        })
                        .text_color(text_color)
                        .cursor_pointer()
                        .tab_index(0)
                        .when(show_focus, |el| {
                            el.focus(move |style| style.border_1().border_color(rgb(c.accent)))
                        })
                        .on_click(move |event, window, cx| on_click(event, window, cx))
                        .hover(move |style| style.text_color(rgb(c.text)))
                        .active(|style| style.opacity(0.84))
                        .child(div().whitespace_nowrap().child(label))
                        .when_some(badge, |row, (count_str, highlight_green)| {
                            row.child(
                                div()
                                    .px_1p5()
                                    .py(px(1.))
                                    .rounded(ui_length(4.))
                                    .bg(if highlight_green {
                                        with_opacity(c.success, 0.16)
                                    } else {
                                        with_opacity(c.text, 0.06)
                                    })
                                    .font_family("monospace")
                                    .text_size(ui_length(10.))
                                    .font_weight(if highlight_green {
                                        gpui::FontWeight::BOLD
                                    } else {
                                        gpui::FontWeight::MEDIUM
                                    })
                                    .text_color(rgb(if highlight_green {
                                        c.success_bright
                                    } else if selected {
                                        c.text
                                    } else {
                                        c.muted
                                    }))
                                    .child(count_str),
                            )
                        })
                        .into_any_element()
                })
                .into_any_element()
            },
        ))
}

pub fn segmented_tab(
    id: impl Into<ElementId>,
    label: &'static str,
    selected: bool,
    enabled: bool,
    height_px: f32,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let c = palette();
    let el_id: ElementId = id.into();
    let anim_id = (el_id.clone(), "seg-tab-anim");
    let on_click = Rc::new(on_click);
    animated_bool(anim_id, selected, DURATION_FAST, ease_out_cubic, move |t| {
        let text_color = lerp_color(rgb(c.muted), rgb(c.text), t);
        let on_click = Rc::clone(&on_click);
        let el_id = el_id.clone();
        with_focus_visible(move |show_focus| {
            div()
                .id(el_id)
                .h(ui_length(height_px))
                .px_2p5()
                .flex()
                .items_center()
                .justify_center()
                .rounded(ui_length(7.))
                .text_xs()
                .font_weight(if selected {
                    gpui::FontWeight::SEMIBOLD
                } else {
                    gpui::FontWeight::MEDIUM
                })
                .text_color(text_color)
                .tab_index(0)
                .when(show_focus, |el| {
                    el.focus(move |style| style.border_1().border_color(rgb(c.accent)))
                })
                .when(enabled, |container| {
                    container
                        .cursor_pointer()
                        .on_click(move |event, window, cx| on_click(event, window, cx))
                        .hover(move |style| style.text_color(rgb(c.text)))
                        .active(|style| style.opacity(0.8))
                })
                .when(!enabled, |container| container.opacity(0.45))
                .child(div().whitespace_nowrap().child(label))
                .into_any_element()
        })
        .into_any_element()
    })
}

pub fn primary_button(
    id: impl Into<ElementId>,
    icon_path: Option<&'static str>,
    label: SharedString,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let c = palette();
    let el_id: ElementId = id.into();
    let anim_id = (el_id.clone(), "enabled-anim");
    let on_click = Rc::new(on_click);
    animated_bool(
        anim_id,
        enabled,
        DURATION_MICRO,
        ease_out_cubic,
        move |t| {
            let on_click = Rc::clone(&on_click);
            let label = label.clone();
            let el_id = el_id.clone();
            with_focus_visible(move |show_focus| {
                div()
                    .id(el_id)
                    .tab_index(0)
                    .when(show_focus, |el| {
                        el.focus(move |style| style.border_1().border_color(rgb(c.white)))
                    })
                    .flex_none()
                    .h(ui_length(32.))
                    .px_3p5()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap_1p5()
                    .rounded(ui_length(9.))
                    .bg(rgb(c.accent))
                    .text_color(rgb(c.on_accent))
                    .text_xs()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .opacity(lerp(0.45, 1.0, t))
                    .when(enabled, |container| {
                        container
                            .cursor_pointer()
                            .on_click(move |event, window, cx| on_click(event, window, cx))
                            .hover(move |style| style.bg(rgb(c.accent_hover)))
                            .active(move |style| style.bg(rgb(c.accent)).opacity(0.86))
                    })
                    .when_some(icon_path, |container, path| {
                        container.child(svg_icon(path, 13.5, c.on_accent))
                    })
                    .child(div().whitespace_nowrap().child(label))
                    .into_any_element()
            })
            .into_any_element()
        },
    )
}

pub fn run_button(
    id: impl Into<ElementId>,
    label: SharedString,
    enabled: bool,
    active_building: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let c = palette();
    let el_id: ElementId = id.into();
    let anim_id = (el_id.clone(), "run-anim");
    let on_click = Rc::new(on_click);
    let target_state = if active_building {
        1.0
    } else if enabled {
        0.5
    } else {
        0.0
    };

    animated_transition(
        anim_id,
        target_state,
        DURATION_FAST,
        ease_out_cubic,
        move |state_t| {
            let (bg, border, text_color, icon_color): (Hsla, Hsla, Hsla, u32) = if state_t <= 0.5 {
                let t = (state_t / 0.5).clamp(0.0, 1.0);
                (
                    lerp_color(rgb(c.surface), rgb(c.accent), t),
                    lerp_color(rgb(c.border), rgb(c.accent), t),
                    lerp_color(rgb(c.muted), rgb(c.on_accent), t),
                    if enabled { c.on_accent } else { c.subtle_text },
                )
            } else {
                let t = ((state_t - 0.5) / 0.5).clamp(0.0, 1.0);
                (
                    lerp_color(rgb(c.accent), with_opacity(c.warning, 0.16), t),
                    lerp_color(rgb(c.accent), with_opacity(c.warning, 0.36), t),
                    lerp_color(rgb(c.on_accent), rgb(c.warning), t),
                    c.warning,
                )
            };
            let on_click = Rc::clone(&on_click);
            let label = label.clone();
            let el_id = el_id.clone();

            with_focus_visible(move |show_focus| {
                div()
                    .id(el_id.clone())
                    .tab_index(0)
                    .when(show_focus, |el| {
                        el.focus(move |style| style.border_1().border_color(rgb(c.white)))
                    })
                    .flex_none()
                    .h(ui_length(32.))
                    .px_3p5()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap_1p5()
                    .rounded(ui_length(9.))
                    .border_1()
                    .border_color(border)
                    .bg(bg)
                    .text_color(text_color)
                    .text_xs()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .when(enabled, |container| {
                        container
                            .cursor_pointer()
                            .on_click(move |event, window, cx| on_click(event, window, cx))
                            .hover(move |style| {
                                style.bg(rgb(c.accent_hover)).border_color(rgb(c.accent_hover))
                            })
                            .active(move |style| style.bg(rgb(c.accent)).opacity(0.86))
                    })
                    .when(!enabled && !active_building, |container| {
                        container.opacity(0.55)
                    })
                    .when(active_building, |container| {
                        container.child(spinning_icon(
                            (el_id.clone(), "spin"),
                            true,
                            "icons/refresh.svg",
                            12.5,
                            c.warning,
                        ))
                    })
                    .when(!active_building, |container| {
                        container.child(svg_icon("icons/play.svg", 13.5, icon_color))
                    })
                    .child(div().whitespace_nowrap().child(label))
                    .into_any_element()
            })
            .into_any_element()
        },
    )
}

pub fn stop_button(
    id: impl Into<ElementId>,
    label: SharedString,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let c = palette();
    let el_id: ElementId = id.into();
    let anim_id = (el_id.clone(), "stop-anim");
    let on_click = Rc::new(on_click);
    animated_bool(
        anim_id,
        enabled,
        DURATION_FAST,
        ease_out_cubic,
        move |t| {
            let on_click = Rc::clone(&on_click);
            let label = label.clone();
            let el_id = el_id.clone();
            let bg = lerp_color(rgb(c.surface), with_opacity(c.danger, 0.12), t);
            let border = lerp_color(rgb(c.border), with_opacity(c.danger, 0.28), t);
            let text_color = lerp_color(rgb(c.subtle_text), rgb(c.danger), t);
            with_focus_visible(move |show_focus| {
                div()
                    .id(el_id)
                    .tab_index(0)
                    .when(show_focus, |el| {
                        el.focus(move |style| style.border_1().border_color(rgb(c.danger)))
                    })
                    .flex_none()
                    .h(ui_length(32.))
                    .px_3p5()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap_1p5()
                    .rounded(ui_length(9.))
                    .border_1()
                    .border_color(border)
                    .bg(bg)
                    .text_color(text_color)
                    .text_xs()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .opacity(lerp(0.55, 1.0, t))
                    .when(enabled, |container| {
                        container
                            .cursor_pointer()
                            .on_click(move |event, window, cx| on_click(event, window, cx))
                            .hover(move |style| {
                                style
                                    .bg(with_opacity(c.danger, 0.19))
                                    .border_color(with_opacity(c.danger, 0.45))
                            })
                            .active(move |style| {
                                style.bg(with_opacity(c.danger, 0.25)).opacity(0.9)
                            })
                    })
                    .child(svg_icon(
                        "icons/stop.svg",
                        12.5,
                        if enabled { c.danger } else { c.subtle_text },
                    ))
                    .child(div().whitespace_nowrap().child(label))
                    .into_any_element()
            })
            .into_any_element()
        },
    )
}

pub fn secondary_button(
    id: impl Into<ElementId>,
    icon_path: Option<&'static str>,
    label: SharedString,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let c = palette();
    let rest_fg = mix_hex(c.text, c.muted, 0.24);
    let el_id: ElementId = id.into();
    let anim_id = (el_id.clone(), "enabled-anim");
    let on_click = Rc::new(on_click);
    animated_bool(
        anim_id,
        enabled,
        DURATION_MICRO,
        ease_out_cubic,
        move |t| {
            let on_click = Rc::clone(&on_click);
            let label = label.clone();
            let el_id = el_id.clone();
            with_focus_visible(move |show_focus| {
                div()
                    .id(el_id)
                    .tab_index(0)
                    .when(show_focus, |el| {
                        el.focus(move |style| style.border_1().border_color(rgb(c.accent)))
                    })
                    .flex_none()
                    .h(ui_length(32.))
                    .px_3()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap_1p5()
                    .rounded(ui_length(9.))
                    .border_1()
                    .border_color(rgb(c.border))
                    .bg(rgb(c.surface))
                    .text_color(rgb(rest_fg))
                    .text_xs()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .opacity(lerp(0.45, 1.0, t))
                    .when(enabled, |container| {
                        container
                            .cursor_pointer()
                            .on_click(move |event, window, cx| on_click(event, window, cx))
                            .hover(move |style| {
                                style
                                    .bg(rgb(c.elevated))
                                    .border_color(rgb(mix_hex(c.border, c.muted, 0.32)))
                                    .text_color(rgb(c.text))
                            })
                            .active(move |style| style.bg(rgb(c.surface)).opacity(0.88))
                    })
                    .when_some(icon_path, |container, path| {
                        container.child(svg_icon(path, 13.5, c.muted))
                    })
                    .child(div().whitespace_nowrap().child(label))
                    .into_any_element()
            })
            .into_any_element()
        },
    )
}

pub fn spinning_secondary_button(
    id: impl Into<ElementId>,
    icon_path: &'static str,
    label: SharedString,
    enabled: bool,
    spinning: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let c = palette();
    let rest_fg = mix_hex(c.text, c.muted, 0.24);
    let el_id: ElementId = id.into();
    let anim_id = (el_id.clone(), "enabled-anim");
    let spin_id = (el_id.clone(), "spin");
    let on_click = Rc::new(on_click);
    animated_bool(
        anim_id,
        enabled || spinning,
        DURATION_MICRO,
        ease_out_cubic,
        move |t| {
            let on_click = Rc::clone(&on_click);
            let spin_id = spin_id.clone();
            let label = label.clone();
            let el_id = el_id.clone();
            with_focus_visible(move |show_focus| {
                div()
                    .id(el_id)
                    .tab_index(0)
                    .when(show_focus, |el| {
                        el.focus(move |style| style.border_1().border_color(rgb(c.accent)))
                    })
                    .flex_none()
                    .h(ui_length(32.))
                    .px_3()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap_1p5()
                    .rounded(ui_length(9.))
                    .border_1()
                    .border_color(rgb(c.border))
                    .bg(rgb(c.surface))
                    .text_color(rgb(rest_fg))
                    .text_xs()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .opacity(lerp(0.45, 1.0, t))
                    .when(enabled, |container| {
                        container
                            .cursor_pointer()
                            .on_click(move |event, window, cx| on_click(event, window, cx))
                            .hover(move |style| {
                                style
                                    .bg(rgb(c.elevated))
                                    .border_color(rgb(mix_hex(c.border, c.muted, 0.32)))
                                    .text_color(rgb(c.text))
                            })
                            .active(move |style| style.bg(rgb(c.surface)).opacity(0.88))
                    })
                    .child(spinning_icon(spin_id, spinning, icon_path, 13.5, c.muted))
                    .child(div().whitespace_nowrap().child(label))
                    .into_any_element()
            })
            .into_any_element()
        },
    )
}

pub fn save_button(
    id: impl Into<ElementId>,
    dirty: bool,
    saving: bool,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let c = palette();
    let rest_fg = mix_hex(c.text, c.muted, 0.24);
    let el_id: ElementId = id.into();
    let anim_id = (el_id.clone(), "save-anim");
    let spin_id = (el_id.clone(), "save-spin");
    let on_click = Rc::new(on_click);
    animated_bool(
        anim_id,
        dirty,
        DURATION_FAST,
        ease_out_cubic,
        move |t| {
            let on_click = Rc::clone(&on_click);
            let spin_id = spin_id.clone();
            let el_id = el_id.clone();
            let bg = lerp_color(rgb(c.surface), rgb(c.accent), t);
            let border = lerp_color(rgb(c.border), rgb(c.accent), t);
            let text_color = lerp_color(rgb(rest_fg), rgb(c.on_accent), t);
            let icon_color = if dirty { c.on_accent } else { c.muted };
            let label = if saving { "保存中…" } else { "保存" };
            with_focus_visible(move |show_focus| {
                div()
                    .id(el_id)
                    .tab_index(0)
                    .when(show_focus, |el| {
                        el.focus(move |style| {
                            style
                                .border_1()
                                .border_color(if dirty { rgb(c.white) } else { rgb(c.accent) })
                        })
                    })
                    .flex_none()
                    .h(ui_length(32.))
                    .px_3()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap_1p5()
                    .rounded(ui_length(9.))
                    .border_1()
                    .border_color(border)
                    .bg(bg)
                    .text_color(text_color)
                    .text_xs()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .opacity(if enabled || saving { 1.0 } else { 0.45 })
                    .when(enabled, |container| {
                        container
                            .cursor_pointer()
                            .on_click(move |event, window, cx| on_click(event, window, cx))
                            .hover(move |style| {
                                if dirty {
                                    style.bg(rgb(c.accent_hover)).border_color(rgb(c.accent_hover))
                                } else {
                                    style
                                        .bg(rgb(c.elevated))
                                        .border_color(rgb(mix_hex(c.border, c.muted, 0.32)))
                                        .text_color(rgb(c.text))
                                }
                            })
                            .active(|style| style.opacity(0.86))
                    })
                    .when(saving, |container| {
                        container.child(spinning_icon(
                            spin_id,
                            true,
                            "icons/refresh.svg",
                            12.5,
                            icon_color,
                        ))
                    })
                    .when(!saving, |container| {
                        container.child(svg_icon("icons/check.svg", 13.5, icon_color))
                    })
                    .child(div().whitespace_nowrap().child(label))
                    .into_any_element()
            })
            .into_any_element()
        },
    )
}

pub fn danger_button(
    id: impl Into<ElementId>,
    label: SharedString,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let c = palette();
    let el_id: ElementId = id.into();
    let anim_id = (el_id.clone(), "enabled-anim");
    let on_click = Rc::new(on_click);
    animated_bool(
        anim_id,
        enabled,
        DURATION_MICRO,
        ease_out_cubic,
        move |t| {
            let on_click = Rc::clone(&on_click);
            let label = label.clone();
            let el_id = el_id.clone();
            with_focus_visible(move |show_focus| {
                div()
                    .id(el_id)
                    .tab_index(0)
                    .when(show_focus, |el| {
                        el.focus(move |style| style.border_1().border_color(rgb(c.danger)))
                    })
                    .flex_none()
                    .h(ui_length(32.))
                    .px_3p5()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap_1p5()
                    .rounded(ui_length(9.))
                    .border_1()
                    .border_color(with_opacity(c.danger, 0.28))
                    .bg(with_opacity(c.danger, 0.12))
                    .text_color(rgb(c.danger))
                    .text_xs()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .opacity(lerp(0.45, 1.0, t))
                    .when(enabled, |container| {
                        container
                            .cursor_pointer()
                            .on_click(move |event, window, cx| on_click(event, window, cx))
                            .hover(move |style| {
                                style
                                    .bg(with_opacity(c.danger, 0.19))
                                    .border_color(with_opacity(c.danger, 0.45))
                            })
                            .active(move |style| {
                                style.bg(with_opacity(c.danger, 0.25)).opacity(0.88)
                            })
                    })
                    .child(div().whitespace_nowrap().child(label))
                    .into_any_element()
            })
            .into_any_element()
        },
    )
}

pub fn icon_button(
    id: impl Into<ElementId>,
    icon_path: &'static str,
    tooltip: impl Into<SharedString>,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let c = palette();
    let el_id: ElementId = id.into();
    let anim_id = (el_id.clone(), "enabled-anim");
    let tooltip: SharedString = tooltip.into();
    let on_click = Rc::new(on_click);
    animated_bool(
        anim_id,
        enabled,
        DURATION_MICRO,
        ease_out_cubic,
        move |t| {
            let on_click = Rc::clone(&on_click);
            let el_id = el_id.clone();
            let tooltip = tooltip.clone();
            with_focus_visible(move |show_focus| {
                div()
                    .id(el_id)
                    .tab_index(0)
                    .when(show_focus, |el| {
                        el.focus(move |style| style.border_1().border_color(rgb(c.accent)))
                    })
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(ui_length(28.))
                    .h(ui_length(28.))
                    .rounded(ui_length(8.))
                    .border_1()
                    .border_color(hsla(0., 0., 0., 0.))
                    .opacity(lerp(0.35, 1.0, t))
                    .tooltip(text_tooltip(tooltip))
                    .when(enabled, |container| {
                        container
                            .cursor_pointer()
                            .on_click(move |event, window, cx| on_click(event, window, cx))
                            .hover(move |style| {
                                style.bg(rgb(c.elevated)).border_color(rgb(c.border))
                            })
                            .active(|style| style.opacity(0.8))
                    })
                    .child(svg_icon(icon_path, 14., c.muted))
                    .into_any_element()
            })
            .into_any_element()
        },
    )
}

pub fn spinning_icon_button(
    id: impl Into<ElementId>,
    icon_path: &'static str,
    tooltip: impl Into<SharedString>,
    enabled: bool,
    spinning: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let c = palette();
    let el_id: ElementId = id.into();
    let anim_id = (el_id.clone(), "enabled-anim");
    let spin_id = (el_id.clone(), "spin");
    let tooltip: SharedString = tooltip.into();
    let on_click = Rc::new(on_click);
    let target_opacity = if spinning {
        0.85
    } else if enabled {
        1.0
    } else {
        0.35
    };
    animated_transition(
        anim_id,
        target_opacity,
        DURATION_MICRO,
        ease_out_cubic,
        move |opacity| {
            let on_click = Rc::clone(&on_click);
            let spin_id = spin_id.clone();
            let el_id = el_id.clone();
            let tooltip = tooltip.clone();
            with_focus_visible(move |show_focus| {
                div()
                    .id(el_id)
                    .tab_index(0)
                    .when(show_focus, |el| {
                        el.focus(move |style| style.border_1().border_color(rgb(c.accent)))
                    })
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(ui_length(28.))
                    .h(ui_length(28.))
                    .rounded(ui_length(8.))
                    .border_1()
                    .border_color(hsla(0., 0., 0., 0.))
                    .opacity(opacity)
                    .tooltip(text_tooltip(tooltip))
                    .when(enabled, |container| {
                        container
                            .cursor_pointer()
                            .on_click(move |event, window, cx| on_click(event, window, cx))
                            .hover(move |style| {
                                style.bg(rgb(c.elevated)).border_color(rgb(c.border))
                            })
                            .active(|style| style.opacity(0.8))
                    })
                    .child(spinning_icon(spin_id, spinning, icon_path, 14., c.muted))
                    .into_any_element()
            })
            .into_any_element()
        },
    )
}

/// Tactile `240ms` spring toggle switch delegated to `perch-ui`.
pub fn toggle_switch(
    id: impl Into<ElementId>,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let p = perch_ui::theme::palette();
    perch_ui::components::toggle_switch(id, &p, enabled, false, on_click)
}

pub fn status_badge(status: Option<&str>, label: String) -> impl IntoElement {
    let c = palette();
    let (bg, border, dot, text) = match status {
        Some("running") => (
            with_opacity(c.success, 0.14),
            with_opacity(c.success, 0.28),
            c.success_bright,
            c.success_bright,
        ),
        Some("failed") => (
            with_opacity(c.danger, 0.13),
            with_opacity(c.danger, 0.28),
            c.danger,
            c.danger,
        ),
        Some("building" | "starting" | "stopping") => (
            with_opacity(c.warning, 0.14),
            with_opacity(c.warning, 0.30),
            c.warning,
            c.warning,
        ),
        _ => (
            rgb(c.surface).into(),
            rgb(c.border).into(),
            c.subtle_text,
            c.muted,
        ),
    };
    let active = status.is_some_and(is_active_status);
    animated_colors(
        "status-badge-colors",
        [bg, border, rgb(text).into()],
        DURATION_FAST,
        ease_out_cubic,
        move |[bg, border, text_color]| {
            div()
                .flex_none()
                .h(ui_length(28.))
                .px_2p5()
                .flex()
                .items_center()
                .gap_1p5()
                .rounded(ui_length(8.))
                .border_1()
                .border_color(border)
                .bg(bg)
                .child(pulse_dot("status-badge-dot", dot, active, 6.5))
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(text_color)
                        .whitespace_nowrap()
                        .child(label.clone()),
                )
                .into_any_element()
        },
    )
}

pub fn kind_badge(kind: &str) -> impl IntoElement {
    let color = kind_color(kind);
    div()
        .flex_none()
        .h(ui_length(19.))
        .px_1p5()
        .flex()
        .items_center()
        .rounded(ui_length(6.))
        .bg(with_opacity(color, 0.11))
        .border_1()
        .border_color(with_opacity(color, 0.25))
        .text_size(ui_length(10.5))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(rgb(color))
        .whitespace_nowrap()
        .child(kind_label(kind))
}

pub fn key_hint(keys: &'static str, label: &'static str) -> impl IntoElement {
    let p = perch_ui::theme::palette();
    perch_ui::components::key_hint(&p, keys, label)
}

pub fn empty_state(
    icon_path: &'static str,
    title: &'static str,
    detail: impl Into<SharedString>,
) -> impl IntoElement {
    empty_state_inner(icon_path, title, detail.into())
}

pub fn empty_state_loading(
    id: impl Into<ElementId>,
    title: &'static str,
    detail: &'static str,
) -> impl IntoElement {
    let c = palette();
    let el_id: ElementId = id.into();
    div()
        .flex()
        .flex_col()
        .gap_2p5()
        .items_center()
        .justify_center()
        .p_6()
        .text_center()
        .child(
            div()
                .w(ui_length(42.))
                .h(ui_length(42.))
                .rounded(ui_length(11.))
                .bg(rgb(c.surface))
                .border_1()
                .border_color(rgb(c.border))
                .flex()
                .items_center()
                .justify_center()
                .child(spinning_icon(el_id, true, "icons/refresh.svg", 18., c.accent)),
        )
        .child(
            div()
                .text_sm()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(rgb(c.text))
                .child(title),
        )
        .child(
            div()
                .text_xs()
                .text_color(rgb(c.muted))
                .max_w(ui_length(240.))
                .child(detail),
        )
}

fn empty_state_inner(
    icon_path: &'static str,
    title: &'static str,
    detail: SharedString,
) -> impl IntoElement {
    let c = palette();
    div()
        .flex()
        .flex_col()
        .gap_2p5()
        .items_center()
        .justify_center()
        .p_6()
        .text_center()
        .child(
            div()
                .w(ui_length(42.))
                .h(ui_length(42.))
                .rounded(ui_length(11.))
                .bg(rgb(c.surface))
                .border_1()
                .border_color(rgb(c.border))
                .flex()
                .items_center()
                .justify_center()
                .child(svg_icon(icon_path, 18., c.muted)),
        )
        .child(
            div()
                .text_sm()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(rgb(c.text))
                .child(title),
        )
        .child(
            div()
                .text_xs()
                .text_color(rgb(c.muted))
                .max_w(ui_length(240.))
                .child(detail),
        )
}

pub fn section_card_header(icon_path: &'static str, title: &'static str) -> gpui::Div {
    let c = palette();
    div()
        .h(ui_length(38.))
        .px_3p5()
        .flex()
        .items_center()
        .justify_between()
        .border_b_1()
        .border_color(rgb(c.border_subtle))
        .bg(rgb(c.surface))
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(svg_icon(icon_path, 14., c.accent))
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_color(rgb(c.text))
                        .whitespace_nowrap()
                        .child(title),
                ),
        )
}
