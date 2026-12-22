use std::{cell::Cell, rc::Rc};

use gpui::{
    Bounds, Context, Entity, FocusHandle, Focusable, KeyDownEvent, Pixels, ScrollStrategy,
    SharedString, Subscription, UniformListScrollHandle, Window, anchored, deferred, div,
    prelude::*, rgb, uniform_list,
};

use super::{NotificationKind, QuakerApp, font_is_available};
use perch_ui::{InputChanged, TextInput, motion::is_keyboard_focus_visible};
use crate::gui::{
    components::svg_icon,
    theme::{palette, ui_length},
};

// GPUI 0.2.2 also returns these fallback names when they are unavailable.
const GPUI_FALLBACK_FAMILIES: &[&str] = &[
    "Helvetica",
    "Segoe UI",
    "Ubuntu",
    "Adwaita Sans",
    "Cantarell",
    "Noto Sans",
    "DejaVu Sans",
    "Arial",
];

pub(in crate::gui::views) struct TerminalFontPicker {
    search: Entity<TextInput>,
    trigger_focus: FocusHandle,
    fonts: Option<Vec<SharedString>>,
    open: bool,
    active_index: usize,
    scroll: UniformListScrollHandle,
    _subscriptions: [Subscription; 2],
}

impl TerminalFontPicker {
    pub(in crate::gui::views) fn new(window: &mut Window, cx: &mut Context<QuakerApp>) -> Self {
        let search = cx.new(|cx| TextInput::new(cx, "", "搜索系统字体…"));
        let search_subscription = cx.subscribe(&search, |app, _, _: &InputChanged, cx| {
            let picker = &mut app.terminal_font_picker;
            picker.active_index = 0;
            picker.scroll.scroll_to_item_strict(0, ScrollStrategy::Top);
            cx.notify();
        });
        let blur_subscription = cx.on_blur(&search.focus_handle(cx), window, |_, window, cx| {
            cx.defer_in(window, |app, window, cx| {
                let picker = &mut app.terminal_font_picker;
                if picker.open && !picker.search.focus_handle(cx).is_focused(window) {
                    picker.close();
                    cx.notify();
                }
            });
        });
        Self {
            search,
            trigger_focus: cx.focus_handle().tab_index(0).tab_stop(true),
            fonts: None,
            open: false,
            active_index: 0,
            scroll: UniformListScrollHandle::new(),
            _subscriptions: [search_subscription, blur_subscription],
        }
    }

    pub(in crate::gui::views) fn close(&mut self) {
        self.open = false;
    }

    fn options(&self, cx: &Context<QuakerApp>) -> Vec<Option<SharedString>> {
        let query = self.search.read(cx).text().trim().to_lowercase();
        let mut options = Vec::new();
        if query.is_empty() || "默认等宽字体".contains(&query) {
            options.push(None);
        }
        if let Some(fonts) = &self.fonts {
            options.extend(
                fonts
                    .iter()
                    .filter(|name| query.is_empty() || name.to_lowercase().contains(&query))
                    .cloned()
                    .map(Some),
            );
        }
        options
    }
}

impl QuakerApp {
    fn toggle_terminal_font_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picker = &mut self.terminal_font_picker;
        if picker.open {
            self.close_terminal_font_picker(window, cx);
            return;
        }

        picker.open = true;
        picker.active_index = 0;
        picker.scroll.scroll_to_item_strict(0, ScrollStrategy::Top);
        picker.search.update(cx, |input, cx| input.clear(cx));
        window.focus(&picker.search.focus_handle(cx), cx);
        picker.fonts.get_or_insert_with(|| {
            let text_system = cx.text_system();
            let mut names = text_system.all_font_names();
            names.retain(|name| {
                !name.starts_with('.')
                    && (!GPUI_FALLBACK_FAMILIES.contains(&name.as_str())
                        || font_is_available(text_system, name))
            });
            names.sort_by_cached_key(|name| name.to_lowercase());
            names.into_iter().map(SharedString::from).collect()
        });
        cx.notify();
    }

    fn close_terminal_font_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.terminal_font_picker.close();
        window.focus(&self.terminal_font_picker.trigger_focus, cx);
        cx.notify();
    }

    fn set_terminal_font(
        &mut self,
        family: Option<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_terminal_font_picker(window, cx);
        if let Some(family) = &family
            && !font_is_available(cx.text_system(), family.as_ref())
        {
            if let Some(fonts) = &mut self.terminal_font_picker.fonts {
                fonts.retain(|font| font != family);
            }
            self.settings_feedback = Some((
                NotificationKind::Error,
                format!("无法使用「{family}」作为终端字体。"),
            ));
            return;
        }
        self.appearance.terminal_font_family = family.map(|family| family.to_string());
        self.save_preferences(cx);
    }

    fn handle_terminal_font_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let picker = &mut self.terminal_font_picker;
        match event.keystroke.key.as_str() {
            "escape" => self.close_terminal_font_picker(window, cx),
            "enter" => {
                if let Some(choice) = picker.options(cx).get(picker.active_index) {
                    self.set_terminal_font(choice.clone(), window, cx);
                }
            }
            "up" | "down" => {
                let count = picker.options(cx).len();
                picker.active_index = if event.keystroke.key == "up" {
                    picker.active_index.saturating_sub(1)
                } else {
                    (picker.active_index + 1).min(count.saturating_sub(1))
                };
                picker
                    .scroll
                    .scroll_to_item(picker.active_index, ScrollStrategy::Top);
                cx.notify();
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    pub(super) fn render_terminal_font_picker(&self, cx: &mut Context<Self>) -> gpui::Div {
        let c = palette();
        let picker = &self.terminal_font_picker;
        let trigger_bounds = Rc::new(Cell::new(Bounds::<Pixels>::default()));
        let menu = picker
            .open
            .then(|| self.render_terminal_font_menu(trigger_bounds.clone(), cx));
        let label = self
            .appearance
            .terminal_font_family
            .clone()
            .unwrap_or_else(|| format!("默认等宽字体（{}）", self.default_terminal_font));

        div()
            .flex()
            .flex_col()
            .gap_1p5()
            .child(
                div()
                    .text_sm()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child("终端字体"),
            )
            .child(
                div()
                    .relative()
                    .on_children_prepainted(move |bounds, _, _| trigger_bounds.set(bounds[0]))
                    .child(
                        div()
                            .id("terminal-font-picker")
                            .track_focus(&picker.trigger_focus)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .min_h(ui_length(30.))
                            .px_2p5()
                            .rounded_md()
                            .border_1()
                            .border_color(rgb(c.border))
                            .bg(rgb(c.panel))
                            .text_xs()
                            .cursor_pointer()
                            .hover(move |style| style.bg(rgb(c.hover)))
                            .when(is_keyboard_focus_visible(cx) || picker.open, |trigger| {
                                trigger.focus(move |style| style.border_color(rgb(c.accent)))
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_terminal_font_picker(window, cx);
                            }))
                            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                                if matches!(
                                    event.keystroke.key.as_str(),
                                    "enter" | "space" | "down"
                                ) {
                                    this.toggle_terminal_font_picker(window, cx);
                                    cx.stop_propagation();
                                }
                            }))
                            .child(div().min_w_0().truncate().child(label))
                            .child(svg_icon("icons/chevron-down.svg", 13., c.muted)),
                    )
                    .when_some(menu, |field, menu| {
                        field.child(
                            div()
                                .absolute()
                                .top(gpui::relative(1.))
                                .left_0()
                                .mt_1()
                                .child(deferred(anchored().child(menu))),
                        )
                    }),
            )
    }

    fn render_terminal_font_menu(
        &self,
        trigger_bounds: Rc<Cell<Bounds<Pixels>>>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let c = palette();
        let picker = &self.terminal_font_picker;
        let choices = picker.options(cx);
        let active_index = picker.active_index;
        let count = choices.len();
        let selected = self.appearance.terminal_font_family.clone();
        let default_title =
            SharedString::from(format!("默认等宽字体（{}）", self.default_terminal_font));
        let on_select = Rc::new(
            cx.listener(|this, choice: &Option<SharedString>, window, cx| {
                this.set_terminal_font(choice.clone(), window, cx);
            }),
        );
        let list = uniform_list("terminal-font-list", count, move |range, _, _| {
            range
                .map(|index| {
                    let choice = choices[index].clone();
                    let checked = choice.as_ref().map(SharedString::as_ref) == selected.as_deref();
                    let title = choice.clone().unwrap_or_else(|| default_title.clone());
                    let on_select = on_select.clone();
                    div()
                        .id(("terminal-font-option", index))
                        .flex()
                        .items_center()
                        .justify_between()
                        .h(ui_length(28.))
                        .px_2()
                        .gap_2()
                        .rounded_md()
                        .text_xs()
                        .text_color(rgb(c.text))
                        .cursor_pointer()
                        .when(index == active_index, |row| row.bg(rgb(c.selection)))
                        .hover(move |style| style.bg(rgb(c.hover)))
                        .on_click(move |_, window, cx| on_select(&choice, window, cx))
                        .child(div().min_w_0().truncate().child(title))
                        .when(checked, |row| {
                            row.child(svg_icon("icons/check.svg", 12., c.accent))
                        })
                })
                .collect()
        })
        .track_scroll(&picker.scroll)
        .h(ui_length(28. * count.min(6) as f32));
        div()
            .id("terminal-font-menu")
            .occlude()
            .w(ui_length(244.))
            .p_1p5()
            .gap_1()
            .flex()
            .flex_col()
            .rounded_md()
            .border_1()
            .border_color(rgb(c.border))
            .bg(rgb(c.surface))
            .shadow_lg()
            .on_mouse_down_out(cx.listener(
                move |this, event: &gpui::MouseDownEvent, window, cx| {
                    if !trigger_bounds.get().contains(&event.position) {
                        this.close_terminal_font_picker(window, cx);
                    }
                },
            ))
            .on_key_down(cx.listener(Self::handle_terminal_font_key))
            .child(picker.search.clone())
            .when(count > 0, |menu| menu.child(list))
            .when(count == 0, |menu| {
                menu.child(
                    div()
                        .px_2()
                        .py_1()
                        .text_xs()
                        .text_color(rgb(c.muted))
                        .child("没有匹配的字体"),
                )
            })
    }
}
