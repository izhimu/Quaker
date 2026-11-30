use std::rc::Rc;

use gpui::{
    App, ClickEvent, ElementId, Hsla, SharedString, Window, WindowControlArea, div, hsla,
    prelude::*, px, rgb, svg,
};

use crate::{
    motion::{
        DURATION_FAST, DURATION_MICRO, SegmentedAxis, animated_bool, animated_colors,
        animated_transition, ease_in_out_cubic, ease_out_cubic, lerp, lerp_color, lerp_px,
        pulse_dot, sliding_segmented, spinning_icon, with_focus_visible,
    },
    theme::{
        ACCENT, ACCENT_HOVER, BACKGROUND, BORDER, BORDER_SUBTLE, DANGER, DANGER_HOVER, HOVER,
        MUTED, PANEL, SELECTION, SUBTLE_TEXT, SUCCESS, SUCCESS_BRIGHT, SURFACE, TEXT, WARNING,
        WHITE, is_active_status, kind_color, kind_label, ui_length, with_opacity,
    },
};

pub fn svg_icon(path: &'static str, size_px: f32, color: u32) -> impl IntoElement {
    svg()
        .path(path)
        .w(ui_length(size_px))
        .h(ui_length(size_px))
        .flex_none()
        .text_color(rgb(color))
}

#[derive(Clone, Copy)]
pub enum WindowControlKind {
    Minimize,
    Maximize,
    Close,
}

pub fn window_control_button(
    id: impl Into<ElementId>,
    area: WindowControlArea,
    kind: WindowControlKind,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let (icon_path, hover_bg, hover_text): (&str, gpui::Rgba, u32) = match kind {
        WindowControlKind::Minimize => ("icons/win-min.svg", rgb(HOVER), TEXT),
        WindowControlKind::Maximize => ("icons/win-max.svg", rgb(HOVER), TEXT),
        WindowControlKind::Close => ("icons/win-close.svg", rgb(DANGER), WHITE),
    };

    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .w(ui_length(34.))
        .h(ui_length(26.))
        .rounded_md()
        .cursor_pointer()
        .window_control_area(area)
        .on_click(on_click)
        .hover(move |style| style.bg(hover_bg))
        .active(|style| style.opacity(0.75))
        .child(
            svg()
                .path(icon_path)
                .w(ui_length(13.))
                .h(ui_length(13.))
                .flex_none()
                .text_color(rgb(MUTED))
                .hover(move |style| style.text_color(rgb(hover_text))),
        )
}

pub fn menu_item(
    id: impl Into<ElementId>,
    icon_path: &'static str,
    label: &'static str,
    danger: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let el_id: ElementId = id.into();
    let text_color = if danger { DANGER } else { TEXT };
    let icon_color = if danger { DANGER } else { MUTED };
    with_focus_visible(move |show_focus| {
        div()
            .id(el_id)
            .w_full()
            .h(ui_length(30.))
            .px_2p5()
            .flex()
            .items_center()
            .gap_2()
            .rounded_md()
            .cursor_pointer()
            .text_xs()
            .text_color(rgb(text_color))
            .tab_index(0)
            .when(show_focus, |el| {
                el.focus(|style| style.border_1().border_color(rgb(ACCENT)))
            })
            .hover(move |style| {
                style.bg(if danger {
                    with_opacity(DANGER, 0.14)
                } else {
                    rgb(HOVER).into()
                })
            })
            .active(move |style| {
                style.bg(if danger {
                    with_opacity(DANGER, 0.22)
                } else {
                    rgb(SELECTION).into()
                })
            })
            .on_click(on_click)
            .child(svg_icon(icon_path, 14., icon_color))
            .child(div().whitespace_nowrap().child(label))
            .into_any_element()
    })
}

pub fn segmented_bar(
    id: impl Into<ElementId>,
    selected_index: usize,
    track_bg: u32,
    items: Vec<gpui::AnyElement>,
) -> impl IntoElement {
    sliding_segmented(
        id,
        selected_index,
        SegmentedAxis::Horizontal,
        rgb(track_bg).into(),
        rgb(BORDER_SUBTLE).into(),
        rgb(PANEL).into(),
        rgb(BORDER).into(),
        px(3.),
        px(2.),
        items,
    )
}

pub fn vertical_nav_bar(
    id: impl Into<ElementId>,
    selected_index: usize,
    items: Vec<gpui::AnyElement>,
) -> impl IntoElement {
    sliding_segmented(
        id,
        selected_index,
        SegmentedAxis::Vertical,
        hsla(0., 0., 0., 0.),
        hsla(0., 0., 0., 0.),
        rgb(SELECTION).into(),
        with_opacity(ACCENT, 0.35),
        px(0.),
        px(4.),
        items,
    )
}

pub fn segmented_tab(
    id: impl Into<ElementId>,
    label: &'static str,
    selected: bool,
    enabled: bool,
    height_px: f32,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let el_id: ElementId = id.into();
    let anim_id = (el_id.clone(), "seg-tab-anim");
    let on_click = Rc::new(on_click);
    animated_bool(anim_id, selected, DURATION_FAST, ease_out_cubic, move |t| {
        let text_color = lerp_color(rgb(MUTED), rgb(TEXT), t);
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
                .rounded_sm()
                .text_xs()
                .font_weight(if selected {
                    gpui::FontWeight::MEDIUM
                } else {
                    gpui::FontWeight::NORMAL
                })
                .text_color(text_color)
                .tab_index(0)
                .when(show_focus, |el| {
                    el.focus(|style| style.border_1().border_color(rgb(ACCENT)))
                })
                .when(enabled, |container| {
                    container
                        .cursor_pointer()
                        .on_click(move |event, window, cx| on_click(event, window, cx))
                        .hover(|style| style.text_color(rgb(TEXT)))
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
                        el.focus(|style| style.border_1().border_color(rgb(WHITE)))
                    })
                    .flex_none()
                    .h(ui_length(30.))
                    .px_3()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap_1p5()
                    .rounded_md()
                    .bg(rgb(ACCENT))
                    .text_color(rgb(WHITE))
                    .text_xs()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .opacity(lerp(0.45, 1.0, t))
                    .when(enabled, |container| {
                        container
                            .cursor_pointer()
                            .on_click(move |event, window, cx| on_click(event, window, cx))
                            .hover(|style| style.bg(rgb(ACCENT_HOVER)))
                            .active(|style| style.bg(rgb(ACCENT)).opacity(0.86))
                    })
                    .when_some(icon_path, |container, path| {
                        container.child(svg_icon(path, 13., WHITE))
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
                    lerp_color(rgb(PANEL), rgb(ACCENT), t),
                    lerp_color(rgb(BORDER), rgb(ACCENT), t),
                    lerp_color(rgb(MUTED), rgb(WHITE), t),
                    if enabled { WHITE } else { SUBTLE_TEXT },
                )
            } else {
                let t = ((state_t - 0.5) / 0.5).clamp(0.0, 1.0);
                (
                    lerp_color(rgb(ACCENT), rgb(WARNING), t),
                    lerp_color(rgb(ACCENT), rgb(WARNING), t),
                    rgb(WHITE).into(),
                    WHITE,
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
                        el.focus(|style| style.border_1().border_color(rgb(WHITE)))
                    })
                    .flex_none()
                    .h(ui_length(30.))
                    .px_3p5()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap_1p5()
                    .rounded_md()
                    .border_1()
                    .border_color(border)
                    .bg(bg)
                    .text_color(text_color)
                    .text_xs()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .when(enabled, |container| {
                        container
                            .cursor_pointer()
                            .on_click(move |event, window, cx| on_click(event, window, cx))
                            .hover(|style| {
                                style.bg(rgb(ACCENT_HOVER)).border_color(rgb(ACCENT_HOVER))
                            })
                            .active(|style| style.bg(rgb(ACCENT)).opacity(0.86))
                    })
                    .when(!enabled && !active_building, |container| {
                        container.opacity(0.55)
                    })
                    .when(active_building, |container| {
                        container.child(spinning_icon(
                            (el_id.clone(), "spin"),
                            true,
                            "icons/refresh.svg",
                            12.,
                            WHITE,
                        ))
                    })
                    .when(!active_building, |container| {
                        container.child(svg_icon("icons/play.svg", 13., icon_color))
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
            let bg = lerp_color(rgb(PANEL), rgb(DANGER), t);
            let border = lerp_color(rgb(BORDER), rgb(DANGER), t);
            let text_color = lerp_color(rgb(SUBTLE_TEXT), rgb(WHITE), t);
            with_focus_visible(move |show_focus| {
                div()
                    .id(el_id)
                    .tab_index(0)
                    .when(show_focus, |el| {
                        el.focus(|style| style.border_1().border_color(rgb(ACCENT)))
                    })
                    .flex_none()
                    .h(ui_length(30.))
                    .px_3()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap_1p5()
                    .rounded_md()
                    .border_1()
                    .border_color(border)
                    .bg(bg)
                    .text_color(text_color)
                    .text_xs()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .opacity(lerp(0.6, 1.0, t))
                    .when(enabled, |container| {
                        container
                            .cursor_pointer()
                            .on_click(move |event, window, cx| on_click(event, window, cx))
                            .hover(|style| {
                                style.bg(rgb(DANGER_HOVER)).border_color(rgb(DANGER_HOVER))
                            })
                            .active(|style| style.bg(rgb(DANGER)).opacity(0.86))
                    })
                    .child(svg_icon(
                        "icons/stop.svg",
                        12.,
                        if enabled { WHITE } else { SUBTLE_TEXT },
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
                        el.focus(|style| style.border_1().border_color(rgb(ACCENT)))
                    })
                    .flex_none()
                    .h(ui_length(30.))
                    .px_3()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap_1p5()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(BORDER))
                    .bg(rgb(PANEL))
                    .text_color(rgb(TEXT))
                    .text_xs()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .opacity(lerp(0.45, 1.0, t))
                    .when(enabled, |container| {
                        container
                            .cursor_pointer()
                            .on_click(move |event, window, cx| on_click(event, window, cx))
                            .hover(|style| style.bg(rgb(HOVER)).border_color(rgb(MUTED)))
                            .active(|style| style.bg(rgb(SURFACE)).opacity(0.88))
                    })
                    .when_some(icon_path, |container, path| {
                        container.child(svg_icon(path, 13., MUTED))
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
                        el.focus(|style| style.border_1().border_color(rgb(ACCENT)))
                    })
                    .flex_none()
                    .h(ui_length(30.))
                    .px_3()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap_1p5()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(BORDER))
                    .bg(rgb(PANEL))
                    .text_color(rgb(TEXT))
                    .text_xs()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .opacity(lerp(0.45, 1.0, t))
                    .when(enabled, |container| {
                        container
                            .cursor_pointer()
                            .on_click(move |event, window, cx| on_click(event, window, cx))
                            .hover(|style| style.bg(rgb(HOVER)).border_color(rgb(MUTED)))
                            .active(|style| style.bg(rgb(SURFACE)).opacity(0.88))
                    })
                    .child(spinning_icon(spin_id, spinning, icon_path, 13., MUTED))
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
            let bg = lerp_color(rgb(PANEL), rgb(ACCENT), t);
            let border = lerp_color(rgb(BORDER), rgb(ACCENT), t);
            let text_color = lerp_color(rgb(TEXT), rgb(WHITE), t);
            let icon_color = if dirty { WHITE } else { MUTED };
            let label = if saving { "保存中…" } else { "保存" };
            with_focus_visible(move |show_focus| {
                div()
                    .id(el_id)
                    .tab_index(0)
                    .when(show_focus, |el| {
                        el.focus(|style| {
                            style
                                .border_1()
                                .border_color(if dirty { rgb(WHITE) } else { rgb(ACCENT) })
                        })
                    })
                    .flex_none()
                    .h(ui_length(30.))
                    .px_3()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap_1p5()
                    .rounded_md()
                    .border_1()
                    .border_color(border)
                    .bg(bg)
                    .text_color(text_color)
                    .text_xs()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .opacity(if enabled || saving { 1.0 } else { 0.45 })
                    .when(enabled, |container| {
                        container
                            .cursor_pointer()
                            .on_click(move |event, window, cx| on_click(event, window, cx))
                            .hover(move |style| {
                                if dirty {
                                    style.bg(rgb(ACCENT_HOVER)).border_color(rgb(ACCENT_HOVER))
                                } else {
                                    style.bg(rgb(HOVER)).border_color(rgb(MUTED))
                                }
                            })
                            .active(|style| style.opacity(0.86))
                    })
                    .when(saving, |container| {
                        container.child(spinning_icon(
                            spin_id,
                            true,
                            "icons/refresh.svg",
                            12.,
                            icon_color,
                        ))
                    })
                    .when(!saving, |container| {
                        container.child(svg_icon("icons/check.svg", 13., icon_color))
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
                        el.focus(|style| style.border_1().border_color(rgb(WHITE)))
                    })
                    .flex_none()
                    .h(ui_length(30.))
                    .px_3()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap_1p5()
                    .rounded_md()
                    .bg(rgb(DANGER))
                    .text_color(rgb(WHITE))
                    .text_xs()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .opacity(lerp(0.45, 1.0, t))
                    .when(enabled, |container| {
                        container
                            .cursor_pointer()
                            .on_click(move |event, window, cx| on_click(event, window, cx))
                            .hover(|style| style.bg(rgb(DANGER_HOVER)))
                            .active(|style| style.bg(rgb(DANGER)).opacity(0.86))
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
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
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
            let el_id = el_id.clone();
            with_focus_visible(move |show_focus| {
                div()
                    .id(el_id)
                    .tab_index(0)
                    .when(show_focus, |el| {
                        el.focus(|style| style.border_1().border_color(rgb(ACCENT)))
                    })
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(ui_length(26.))
                    .h(ui_length(26.))
                    .rounded_md()
                    .opacity(lerp(0.35, 1.0, t))
                    .when(enabled, |container| {
                        container
                            .cursor_pointer()
                            .on_click(move |event, window, cx| on_click(event, window, cx))
                            .hover(|style| style.bg(rgb(HOVER)))
                            .active(|style| style.opacity(0.8))
                    })
                    .child(svg_icon(icon_path, 14., MUTED))
                    .into_any_element()
            })
            .into_any_element()
        },
    )
}

pub fn spinning_icon_button(
    id: impl Into<ElementId>,
    icon_path: &'static str,
    enabled: bool,
    spinning: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let el_id: ElementId = id.into();
    let anim_id = (el_id.clone(), "enabled-anim");
    let spin_id = (el_id.clone(), "spin");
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
            with_focus_visible(move |show_focus| {
                div()
                    .id(el_id)
                    .tab_index(0)
                    .when(show_focus, |el| {
                        el.focus(|style| style.border_1().border_color(rgb(ACCENT)))
                    })
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(ui_length(26.))
                    .h(ui_length(26.))
                    .rounded_md()
                    .opacity(opacity)
                    .when(enabled, |container| {
                        container
                            .cursor_pointer()
                            .on_click(move |event, window, cx| on_click(event, window, cx))
                            .hover(|style| style.bg(rgb(HOVER)))
                            .active(|style| style.opacity(0.8))
                    })
                    .child(spinning_icon(spin_id, spinning, icon_path, 14., MUTED))
                    .into_any_element()
            })
            .into_any_element()
        },
    )
}

pub fn toggle_switch(
    id: impl Into<ElementId>,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let el_id: ElementId = id.into();
    let anim_id = (el_id.clone(), "toggle-anim");
    let on_click = Rc::new(on_click);
    animated_bool(
        anim_id,
        enabled,
        DURATION_FAST,
        ease_in_out_cubic,
        move |t| {
            let track_bg = lerp_color(rgb(BACKGROUND), with_opacity(ACCENT, 0.9), t);
            let track_border = lerp_color(rgb(BORDER), rgb(ACCENT_HOVER), t);
            let thumb_left = lerp_px(2.0, 18.0, t);
            let thumb_color = lerp_color(rgb(MUTED), rgb(WHITE), t);
            let on_click = Rc::clone(&on_click);
            let el_id = el_id.clone();

            with_focus_visible(move |show_focus| {
                div()
                    .id(el_id)
                    .tab_index(0)
                    .when(show_focus, |el| {
                        el.focus(|style| style.border_1().border_color(rgb(WHITE)))
                    })
                    .flex_none()
                    .relative()
                    .w(ui_length(36.))
                    .h(ui_length(20.))
                    .rounded_full()
                    .cursor_pointer()
                    .border_1()
                    .border_color(track_border)
                    .bg(track_bg)
                    .hover(|style| style.border_color(rgb(ACCENT_HOVER)))
                    .active(|style| style.opacity(0.86))
                    .on_click(move |event, window, cx| on_click(event, window, cx))
                    .child(
                        div()
                            .absolute()
                            .top(px(2.))
                            .left(thumb_left)
                            .w(ui_length(14.))
                            .h(ui_length(14.))
                            .rounded_full()
                            .bg(thumb_color)
                            .shadow_sm(),
                    )
                    .into_any_element()
            })
            .into_any_element()
        },
    )
}

pub fn status_badge(status: Option<&str>, label: String) -> impl IntoElement {
    let (bg, border, dot, text) = match status {
        Some("running") => (
            with_opacity(SUCCESS, 0.14),
            with_opacity(SUCCESS, 0.35),
            SUCCESS_BRIGHT,
            SUCCESS_BRIGHT,
        ),
        Some("failed") => (
            with_opacity(DANGER, 0.14),
            with_opacity(DANGER, 0.35),
            DANGER,
            DANGER,
        ),
        Some("building" | "starting" | "stopping") => (
            with_opacity(WARNING, 0.14),
            with_opacity(WARNING, 0.35),
            WARNING,
            WARNING,
        ),
        _ => (
            with_opacity(MUTED, 0.08),
            rgb(BORDER).into(),
            SUBTLE_TEXT,
            MUTED,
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
                .h(ui_length(24.))
                .px_2p5()
                .flex()
                .items_center()
                .gap_1p5()
                .rounded_full()
                .border_1()
                .border_color(border)
                .bg(bg)
                .child(pulse_dot("status-badge-dot", dot, active, 6.))
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui::FontWeight::MEDIUM)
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
        .h(ui_length(18.))
        .px_1p5()
        .flex()
        .items_center()
        .rounded_sm()
        .bg(with_opacity(color, 0.14))
        .border_1()
        .border_color(with_opacity(color, 0.28))
        .text_xs()
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(rgb(color))
        .whitespace_nowrap()
        .child(kind_label(kind))
}

pub fn key_hint(keys: &'static str, label: &'static str) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap_1p5()
        .child(
            div()
                .px_1p5()
                .py_0p5()
                .rounded_sm()
                .bg(rgb(PANEL))
                .border_1()
                .border_color(rgb(BORDER))
                .font_family("monospace")
                .text_xs()
                .text_color(rgb(TEXT))
                .whitespace_nowrap()
                .child(keys),
        )
        .child(
            div()
                .text_xs()
                .text_color(rgb(SUBTLE_TEXT))
                .whitespace_nowrap()
                .child(label),
        )
}

pub fn empty_state(
    icon_path: &'static str,
    title: &'static str,
    detail: impl Into<SharedString>,
) -> impl IntoElement {
    empty_state_inner(icon_path, title, detail.into(), false)
}

pub fn empty_state_loading(
    id: impl Into<ElementId>,
    title: &'static str,
    detail: &'static str,
) -> impl IntoElement {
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
                .w(ui_length(40.))
                .h(ui_length(40.))
                .rounded_lg()
                .bg(rgb(SURFACE))
                .border_1()
                .border_color(rgb(BORDER_SUBTLE))
                .flex()
                .items_center()
                .justify_center()
                .child(spinning_icon(el_id, true, "icons/refresh.svg", 18., ACCENT)),
        )
        .child(
            div()
                .text_sm()
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(rgb(TEXT))
                .child(title),
        )
        .child(
            div()
                .text_xs()
                .text_color(rgb(MUTED))
                .max_w(ui_length(230.))
                .child(detail),
        )
}

fn empty_state_inner(
    icon_path: &'static str,
    title: &'static str,
    detail: SharedString,
    _reserved: bool,
) -> impl IntoElement {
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
                .w(ui_length(40.))
                .h(ui_length(40.))
                .rounded_lg()
                .bg(rgb(SURFACE))
                .border_1()
                .border_color(rgb(BORDER_SUBTLE))
                .flex()
                .items_center()
                .justify_center()
                .child(svg_icon(icon_path, 18., MUTED)),
        )
        .child(
            div()
                .text_sm()
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(rgb(TEXT))
                .child(title),
        )
        .child(
            div()
                .text_xs()
                .text_color(rgb(MUTED))
                .max_w(ui_length(230.))
                .child(detail),
        )
}

pub fn separator_v() -> impl IntoElement {
    div().w(px(1.)).h(ui_length(16.)).bg(rgb(BORDER)).flex_none()
}

pub fn section_card_header(icon_path: &'static str, title: &'static str) -> gpui::Div {
    div()
        .h(ui_length(36.))
        .px_3()
        .flex()
        .items_center()
        .justify_between()
        .border_b_1()
        .border_color(rgb(BORDER_SUBTLE))
        .bg(rgb(PANEL))
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(svg_icon(icon_path, 14., MUTED))
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(rgb(TEXT))
                        .whitespace_nowrap()
                        .child(title),
                ),
        )
}
