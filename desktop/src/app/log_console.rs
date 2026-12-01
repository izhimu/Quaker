use std::{
    borrow::Cow,
    cell::{Cell, RefCell},
    ops::Range,
    rc::Rc,
    sync::LazyLock,
    time::Instant,
};

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, Element, ElementId, EventEmitter,
    FocusHandle, GlobalElementId, HighlightStyle, InspectorElementId, IntoElement, IsZero,
    KeyDownEvent, LayoutId, MouseButton, MouseDownEvent, Pixels, Point, ScrollHandle,
    ScrollWheelEvent, SharedString, Size, StyledText, TextLayout, UnderlineStyle, WeakEntity,
    Window, combine_highlights, div, prelude::*, px, rgb,
};
use regex::Regex;
use reqwest::Url;

use crate::{
    components::svg_icon,
    input::{Copy, SelectAll},
    ipc::LogOutput,
    motion::{
        DURATION_FAST, DURATION_MICRO, animated_presence, is_keyboard_focus_visible, is_reduced,
        lerp_px, with_focus_visible,
    },
    theme::{
        ACCENT, ACCENT_HOVER, BORDER, CONSOLE_BG, DANGER, HOVER, MUTED, PANEL, SELECTION,
        SUCCESS_BRIGHT, TEXT, WARNING, ui_length, with_opacity,
    },
};

const BOTTOM_SENTINEL_THRESHOLD: f32 = 4.0;
const SCROLLABLE_EPSILON: f32 = 1.0;
const SMOOTH_SCROLL_TAU_SECS: f32 = 0.065;
const SCROLL_SNAP_EPSILON: f32 = 0.5;
const JUMP_PILL_CLEARANCE_PX: f32 = 48.0;

static SGR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\x1b\[[0-9;:]*m").unwrap());
static PREFIX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?x)^[\t\x20]*
          (?:(?<time>\[?\d{4}-\d{2}-\d{2}[T\x20]\d{2}:\d{2}:\d{2}
                      (?:[.,]\d+)?(?:Z|[+-]\d{2}:?\d{2})?\]?)[\t\x20]+)?
          (?:\[?(?<level>(?i:fatal|error|warn(?:ing)?|info|debug|trace))\b\]?)?",
    )
    .unwrap()
});
static WEB_URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i-u:\bhttps?://)[^\s\p{Cc}<>"'`，。；！？、“”‘’（）【】]+"#).unwrap()
});

type Highlight = (Range<usize>, HighlightStyle);

pub(super) struct LogFollowChanged;

struct Link {
    range: Range<usize>,
    url: Url,
}

struct SelectionDrag {
    anchor: usize,
    start: Point<Pixels>,
    moved: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct ScrollFollowMachine {
    follow_enabled: bool,
    smooth_scroll: bool,
    follow_paused: bool,
    need_initial_snap: bool,
    scroll_to_bottom_active: bool,
    last_scroll_was_up: bool,
    at_bottom: bool,
    scrollable: bool,
    show_jump_to_latest: bool,
}

impl ScrollFollowMachine {
    fn new(follow_enabled: bool, smooth_scroll: bool) -> Self {
        Self {
            follow_enabled,
            smooth_scroll,
            follow_paused: false,
            need_initial_snap: follow_enabled,
            scroll_to_bottom_active: false,
            last_scroll_was_up: false,
            at_bottom: follow_enabled,
            scrollable: false,
            show_jump_to_latest: false,
        }
    }

    fn set_smooth_scroll(&mut self, enabled: bool) {
        self.smooth_scroll = enabled;
    }

    fn is_following(&self) -> bool {
        self.follow_enabled && !self.follow_paused
    }

    fn set_follow_enabled(&mut self, enabled: bool) {
        self.follow_enabled = enabled;
        self.follow_paused = false;
        self.last_scroll_was_up = false;
        if enabled {
            self.scroll_to_bottom_active = true;
            self.show_jump_to_latest = false;
        } else {
            self.need_initial_snap = false;
            self.scroll_to_bottom_active = false;
            self.refresh_jump_visibility();
        }
    }

    fn resume_follow(&mut self) {
        self.follow_enabled = true;
        self.follow_paused = false;
        self.last_scroll_was_up = false;
        self.scroll_to_bottom_active = true;
        self.show_jump_to_latest = false;
    }

    fn on_manual_scroll_up(&mut self, max_offset_y: f32) -> bool {
        if max_offset_y <= SCROLLABLE_EPSILON {
            return false;
        }
        let prev = (self.follow_paused, self.show_jump_to_latest);
        self.scrollable = true;
        self.last_scroll_was_up = true;
        self.need_initial_snap = false;
        self.scroll_to_bottom_active = false;
        if self.follow_enabled {
            self.follow_paused = true;
        }
        self.at_bottom = false;
        self.refresh_jump_visibility();
        prev != (self.follow_paused, self.show_jump_to_latest)
    }

    fn on_manual_scroll_down(&mut self, predicted_y: f32, max_offset_y: f32) -> bool {
        let prev = (self.follow_paused, self.show_jump_to_latest);
        self.last_scroll_was_up = false;
        self.scrollable = max_offset_y > SCROLLABLE_EPSILON;
        let at_bottom = !self.scrollable || (predicted_y + max_offset_y) <= BOTTOM_SENTINEL_THRESHOLD;
        self.at_bottom = at_bottom;
        if at_bottom && self.follow_enabled && self.follow_paused {
            self.follow_paused = false;
        }
        self.refresh_jump_visibility();
        prev != (self.follow_paused, self.show_jump_to_latest)
    }

    fn on_end_key(&mut self) -> bool {
        let prev = (self.follow_paused, self.show_jump_to_latest);
        self.last_scroll_was_up = false;
        self.scroll_to_bottom_active = true;
        if self.follow_enabled {
            self.follow_paused = false;
        }
        self.at_bottom = true;
        self.show_jump_to_latest = false;
        prev != (self.follow_paused, self.show_jump_to_latest)
    }

    /// Reconciles scroll offset for the current frame and returns
    /// `(next_offset_y, needs_animation_frame, follow_or_visibility_changed)`.
    fn reconcile_frame(
        &mut self,
        current_y: f32,
        max_offset_y: f32,
        dt_secs: f32,
        reduced_motion: bool,
    ) -> (f32, bool, bool) {
        let prev = (self.follow_paused, self.show_jump_to_latest);
        let max_y = max_offset_y.max(0.0);
        let target_y = -max_y;
        let mut y = current_y.clamp(target_y, 0.0);
        self.scrollable = max_y > SCROLLABLE_EPSILON;

        if !self.scrollable {
            self.need_initial_snap = false;
            self.scroll_to_bottom_active = false;
            self.last_scroll_was_up = false;
            self.at_bottom = true;
            if self.follow_enabled {
                self.follow_paused = false;
            }
            self.show_jump_to_latest = false;
            let changed = prev != (self.follow_paused, self.show_jump_to_latest);
            return (0.0, false, changed);
        }

        if self.need_initial_snap {
            self.need_initial_snap = false;
            self.scroll_to_bottom_active = false;
            self.at_bottom = true;
            self.show_jump_to_latest = false;
            let changed = prev != (self.follow_paused, self.show_jump_to_latest);
            return (target_y, false, changed);
        }

        let mut animating = false;
        if self.is_following() || self.scroll_to_bottom_active {
            let disable_animation = reduced_motion || !self.smooth_scroll;
            let (next_y, still_moving) =
                advance_smooth_scroll(y, target_y, dt_secs, disable_animation);
            y = next_y;
            animating = still_moving;
            if !still_moving {
                self.scroll_to_bottom_active = false;
            }
            self.at_bottom = true;
            self.show_jump_to_latest = false;
        } else {
            let distance_from_bottom = (y - target_y).max(0.0);
            let near_bottom = distance_from_bottom <= BOTTOM_SENTINEL_THRESHOLD;
            if near_bottom && !self.last_scroll_was_up {
                self.at_bottom = true;
                if self.follow_enabled && self.follow_paused {
                    self.follow_paused = false;
                    y = target_y;
                }
            } else {
                self.at_bottom = false;
            }
            self.refresh_jump_visibility();
        }

        let changed = prev != (self.follow_paused, self.show_jump_to_latest);
        (y, animating, changed)
    }

    fn refresh_jump_visibility(&mut self) {
        self.show_jump_to_latest = self.scrollable && !self.is_following() && !self.at_bottom;
    }
}

fn advance_smooth_scroll(
    current_y: f32,
    target_y: f32,
    dt_secs: f32,
    reduced_motion: bool,
) -> (f32, bool) {
    let diff = target_y - current_y;
    if reduced_motion || diff.abs() <= SCROLL_SNAP_EPSILON {
        return (target_y, false);
    }
    let dt = dt_secs.clamp(1.0 / 240.0, 1.0 / 20.0);
    let alpha = 1.0 - (-dt / SMOOTH_SCROLL_TAU_SECS).exp();
    let next_y = current_y + diff * alpha;
    if (target_y - next_y).abs() <= SCROLL_SNAP_EPSILON {
        (target_y, false)
    } else {
        (next_y, true)
    }
}

struct ScrollDriverRuntime {
    machine: ScrollFollowMachine,
    last_tick: Option<Instant>,
    last_line_height: Pixels,
    was_showing_jump: bool,
}

pub(super) struct LogConsole {
    focus: FocusHandle,
    jump_to_latest_focus: FocusHandle,
    scroll_handle: ScrollHandle,
    scroll_runtime: Rc<RefCell<ScrollDriverRuntime>>,
    text: SharedString,
    highlights: Vec<Highlight>,
    links: Vec<Link>,
    selection: Range<usize>,
    drag: Option<SelectionDrag>,
    hovering_link: bool,
    last_layout: Option<(TextLayout, Rc<Cell<bool>>)>,
    resume_preference_requested: Rc<Cell<bool>>,
}

impl EventEmitter<LogFollowChanged> for LogConsole {}

impl LogConsole {
    pub(super) fn new(
        output: LogOutput,
        follow_enabled: bool,
        smooth_scroll: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut console = Self {
            focus: cx.focus_handle().tab_index(0).tab_stop(true),
            jump_to_latest_focus: cx.focus_handle().tab_index(0).tab_stop(true),
            scroll_handle: ScrollHandle::new(),
            scroll_runtime: Rc::new(RefCell::new(ScrollDriverRuntime {
                machine: ScrollFollowMachine::new(follow_enabled, smooth_scroll),
                last_tick: None,
                last_line_height: px(18.),
                was_showing_jump: false,
            })),
            text: SharedString::default(),
            highlights: Vec::new(),
            links: Vec::new(),
            selection: 0..0,
            drag: None,
            hovering_link: false,
            last_layout: None,
            resume_preference_requested: Rc::new(Cell::new(false)),
        };
        console.set_output(output, follow_enabled, cx);
        console
    }

    pub(super) fn set_output(
        &mut self,
        output: LogOutput,
        follow_enabled: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        // The backend reports whether the 64 KiB tail window is truncated; the banner was removed.
        let _ = output.truncated;
        let follow_changed = {
            let mut runtime = self.scroll_runtime.borrow_mut();
            if runtime.machine.follow_enabled != follow_enabled {
                runtime.machine.set_follow_enabled(follow_enabled);
                true
            } else {
                false
            }
        };

        let text = strip_ansi_sgr(&output.text);
        if text.as_ref() == self.text.as_ref() {
            if follow_changed {
                cx.notify();
            }
            return follow_changed;
        }

        let old_text = self.text.as_ref();
        if old_text.is_empty() {
            self.selection = 0..0;
            self.drag = None;
            (self.highlights, self.links) = parse(text.as_ref());
            let mut runtime = self.scroll_runtime.borrow_mut();
            if runtime.machine.is_following() {
                runtime.machine.need_initial_snap = true;
            }
        } else if text.as_ref().starts_with(old_text) {
            let reparse_from = old_text.rfind('\n').map_or(0, |idx| idx + 1);
            truncate_parsed(&mut self.highlights, &mut self.links, reparse_from);
            parse_range(
                &text.as_ref()[reparse_from..],
                reparse_from,
                &mut self.highlights,
                &mut self.links,
            );
        } else if let Some((old_start, new_start)) = find_tail_overlap(old_text, text.as_ref()) {
            self.preserve_scroll_anchor_for_slide(old_start, new_start);
            self.selection =
                shift_range(self.selection.clone(), old_start, new_start, text.len());
            if let Some(drag) = &mut self.drag {
                if drag.anchor >= old_start {
                    drag.anchor = (drag.anchor - old_start + new_start).min(text.len());
                } else {
                    self.drag = None;
                }
            }
            (self.highlights, self.links) = parse(text.as_ref());
        } else {
            self.selection = 0..0;
            self.drag = None;
            (self.highlights, self.links) = parse(text.as_ref());
            let mut runtime = self.scroll_runtime.borrow_mut();
            if runtime.machine.is_following() {
                runtime.machine.need_initial_snap = true;
            }
        }

        self.last_layout = None;
        self.hovering_link = false;
        self.text = match text {
            Cow::Borrowed(_) => output.text.into(),
            Cow::Owned(owned) => owned.into(),
        };
        cx.notify();
        true
    }

    fn preserve_scroll_anchor_for_slide(&self, old_start: usize, new_start: usize) {
        if old_start == 0 {
            return;
        }
        let Some((layout, prepainted)) = &self.last_layout else {
            return;
        };
        if !prepainted.get() {
            return;
        }
        let (Some(top), Some(shared)) = (
            layout.position_for_index(0),
            layout.position_for_index(old_start),
        ) else {
            return;
        };
        let mut delta = shared.y - top.y;
        if new_start > 0 {
            delta = (delta - layout.line_height()).max(px(0.));
        }
        if delta > px(0.) {
            let mut offset = self.scroll_handle.offset();
            offset.y = (offset.y + delta).min(px(0.));
            self.scroll_handle.set_offset(offset);
        }
    }

    pub(super) fn set_follow_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        {
            let mut runtime = self.scroll_runtime.borrow_mut();
            runtime.machine.set_follow_enabled(enabled);
            if !enabled {
                runtime.last_tick = None;
            }
        }
        cx.notify();
    }

    pub(super) fn set_smooth_scroll(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let changed = {
            let mut runtime = self.scroll_runtime.borrow_mut();
            if runtime.machine.smooth_scroll == enabled {
                false
            } else {
                runtime.machine.set_smooth_scroll(enabled);
                runtime.last_tick = None;
                true
            }
        };
        if changed {
            cx.notify();
        }
    }

    pub(super) fn resume_follow(&mut self, cx: &mut Context<Self>) {
        {
            let mut runtime = self.scroll_runtime.borrow_mut();
            runtime.machine.resume_follow();
            runtime.last_tick = None;
        }
        cx.emit(LogFollowChanged);
        cx.notify();
    }

    fn jump_to_latest(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let should_request_pref = {
            let mut runtime = self.scroll_runtime.borrow_mut();
            let request_pref = !runtime.machine.follow_enabled;
            runtime.machine.resume_follow();
            runtime.last_tick = None;
            request_pref
        };
        if should_request_pref {
            self.resume_preference_requested.set(true);
        }
        if self.jump_to_latest_focus.is_focused(window) || !self.focus.is_focused(window) {
            window.focus(&self.focus);
        }
        cx.emit(LogFollowChanged);
        cx.notify();
    }

    pub(super) fn take_resume_preference_request(&self) -> bool {
        self.resume_preference_requested.replace(false)
    }

    pub(super) fn is_paused(&self) -> bool {
        self.scroll_runtime.borrow().machine.follow_paused
    }

    pub(super) fn text(&self) -> &str {
        self.text.as_ref()
    }

    pub(super) fn focus_selection(&self, window: &mut Window) {
        if !self.selection.is_empty() {
            window.focus(&self.focus);
        }
    }

    fn emit_follow_changed(&mut self, cx: &mut Context<Self>) {
        cx.emit(LogFollowChanged);
        cx.notify();
    }

    fn handle_scroll_wheel(&mut self, event: &ScrollWheelEvent, window: &mut Window, cx: &mut Context<Self>) {
        let delta = event.delta.pixel_delta(window.line_height());
        let mut delta_x = delta.x;
        let mut delta_y = delta.y;
        if !delta_x.is_zero() && !delta_y.is_zero() {
            if delta_x.abs() > delta_y.abs() {
                delta_y = Pixels::ZERO;
            } else {
                delta_x = Pixels::ZERO;
            }
        }
        let _ = delta_x;
        if delta_y.is_zero() {
            return;
        }

        let max_y = f32::from(self.scroll_handle.max_offset().height);
        let current_y = f32::from(self.scroll_handle.offset().y);
        let changed = {
            let mut runtime = self.scroll_runtime.borrow_mut();
            if delta_y > px(0.) {
                let changed = runtime.machine.on_manual_scroll_up(max_y);
                if max_y > SCROLLABLE_EPSILON {
                    runtime.last_tick = None;
                }
                changed
            } else {
                let predicted_y = (current_y + f32::from(delta_y)).clamp(-max_y, 0.0);
                runtime.machine.on_manual_scroll_down(predicted_y, max_y)
            }
        };
        if changed {
            if !self.scroll_runtime.borrow().machine.show_jump_to_latest
                && self.jump_to_latest_focus.is_focused(window)
            {
                window.focus(&self.focus);
            }
            cx.emit(LogFollowChanged);
            cx.notify();
        }
    }

    fn handle_scroll_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.modifiers.platform
            || event.keystroke.modifiers.control
            || event.keystroke.modifiers.alt
        {
            return;
        }
        let max_y = f32::from(self.scroll_handle.max_offset().height);
        let viewport_h = f32::from(self.scroll_handle.bounds().size.height);
        let line_h = f32::from(self.scroll_runtime.borrow().last_line_height).max(16.0);
        let line_step = line_h * 2.0;
        let page_step = (viewport_h - line_h * 2.0).max(line_step);
        let mut offset = self.scroll_handle.offset();
        let current_y = f32::from(offset.y);

        enum KeyAction {
            Up(f32),
            Down(f32),
            Home,
            End,
        }

        let action = match event.keystroke.key.as_str() {
            "up" => KeyAction::Up(line_step),
            "down" => KeyAction::Down(line_step),
            "pageup" => KeyAction::Up(page_step),
            "pagedown" => KeyAction::Down(page_step),
            "home" => KeyAction::Home,
            "end" => KeyAction::End,
            _ => return,
        };

        let changed = {
            let mut runtime = self.scroll_runtime.borrow_mut();
            match action {
                KeyAction::Up(step) => {
                    offset.y = px((current_y + step).min(0.0));
                    self.scroll_handle.set_offset(offset);
                    runtime.last_tick = None;
                    runtime.machine.on_manual_scroll_up(max_y)
                }
                KeyAction::Home => {
                    offset.y = px(0.0);
                    self.scroll_handle.set_offset(offset);
                    runtime.last_tick = None;
                    runtime.machine.on_manual_scroll_up(max_y)
                }
                KeyAction::Down(step) => {
                    let next_y = (current_y - step).max(-max_y);
                    offset.y = px(next_y);
                    self.scroll_handle.set_offset(offset);
                    runtime.last_tick = None;
                    runtime.machine.on_manual_scroll_down(next_y, max_y)
                }
                KeyAction::End => {
                    runtime.last_tick = None;
                    runtime.machine.on_end_key()
                }
            }
        };

        if !self.scroll_runtime.borrow().machine.show_jump_to_latest
            && self.jump_to_latest_focus.is_focused(window)
        {
            window.focus(&self.focus);
        }
        if changed {
            cx.emit(LogFollowChanged);
        }
        cx.notify();
        cx.stop_propagation();
    }

    fn link_at(&self, index: usize) -> Option<&Link> {
        let next = self.links.partition_point(|link| link.range.end <= index);
        self.links
            .get(next)
            .filter(|link| link.range.contains(&index))
    }

    fn drag_to(&mut self, position: Point<Pixels>, index: usize) -> bool {
        let Some(drag) = &mut self.drag else {
            return false;
        };
        let distance = position - drag.start;
        drag.moved |= distance.x.abs() >= px(3.) || distance.y.abs() >= px(3.);
        if !drag.moved {
            return false;
        }
        let selection = drag.anchor.min(index)..drag.anchor.max(index);
        if self.selection == selection {
            return false;
        }
        self.selection = selection;
        true
    }
}

impl Render for LogConsole {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let selection = HighlightStyle {
            background_color: Some(rgb(SELECTION).into()),
            ..Default::default()
        };
        let text = StyledText::new(self.text.clone());
        let text = if self.selection.is_empty() {
            text.with_highlights(self.highlights.iter().cloned())
        } else {
            text.with_highlights(combine_highlights(
                self.highlights.iter().cloned(),
                [(self.selection.clone(), selection)],
            ))
        };
        let down_layout = text.layout().clone();
        let move_layout = down_layout.clone();
        let up_layout = down_layout.clone();
        let prepainted = Rc::new(Cell::new(false));
        self.last_layout = Some((down_layout.clone(), Rc::clone(&prepainted)));
        let content_layout_id = Rc::new(Cell::new(None));

        let show_jump_to_latest = self.scroll_runtime.borrow().machine.show_jump_to_latest;
        let console_focus_visible =
            self.focus.is_focused(window) && is_keyboard_focus_visible(cx);
        let jump_focus = self.jump_to_latest_focus.clone();
        let on_jump = Rc::new(cx.listener(|this, _, window, cx| {
            this.jump_to_latest(window, cx);
        }));

        let text_box = MeasureHookElement {
            layout_id_slot: Rc::clone(&content_layout_id),
            prepainted,
            scroll_runtime: Rc::clone(&self.scroll_runtime),
            child: div()
                .id("log-text")
                .key_context("LogConsole")
                .track_focus(&self.focus)
                .w_full()
                .p_3p5()
                .pb(ui_length(JUMP_PILL_CLEARANCE_PX))
                .cursor(if self.hovering_link && self.drag.is_none() {
                    CursorStyle::PointingHand
                } else {
                    CursorStyle::IBeam
                })
                .on_action(cx.listener(|this, _: &Copy, _, cx| {
                    if !this.selection.is_empty() {
                        cx.write_to_clipboard(ClipboardItem::new_string(
                            this.text[this.selection.clone()].to_owned(),
                        ));
                    }
                }))
                .on_action(cx.listener(|this, _: &SelectAll, _, cx| {
                    this.selection = 0..this.text.len();
                    cx.notify();
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        let index = text_offset(&down_layout, event.position, this.text());
                        window.focus(&this.focus);
                        this.selection = index..index;
                        this.drag = Some(SelectionDrag {
                            anchor: index,
                            start: event.position,
                            moved: false,
                        });
                        cx.notify();
                    }),
                )
                .on_mouse_move(
                    cx.listener(move |this, event: &gpui::MouseMoveEvent, _, cx| {
                        let hovering_link = move_layout
                            .index_for_position(event.position)
                            .is_ok_and(|index| this.link_at(index).is_some());
                        let hover_changed = this.hovering_link != hovering_link;
                        this.hovering_link = hovering_link;
                        let selection_changed = event.dragging()
                            && this.drag_to(
                                event.position,
                                text_offset(&move_layout, event.position, this.text()),
                            );
                        if hover_changed || selection_changed {
                            cx.notify();
                        }
                    }),
                )
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(move |this, event: &gpui::MouseUpEvent, _, cx| {
                        this.drag_to(
                            event.position,
                            text_offset(&up_layout, event.position, this.text()),
                        );
                        if let Some(drag) = this.drag.take() {
                            if !drag.moved
                                && let Ok(index) = up_layout.index_for_position(event.position)
                                && let Some(link) = this.link_at(index)
                                && link.range.contains(&drag.anchor)
                            {
                                cx.open_url(link.url.as_str());
                            }
                            cx.notify();
                        }
                    }),
                )
                .on_mouse_up_out(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        if this.drag.take().is_some() {
                            cx.notify();
                        }
                    }),
                )
                .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                    if !hovered && std::mem::take(&mut this.hovering_link) {
                        cx.notify();
                    }
                }))
                .child(text)
                .into_any_element(),
        };

        let scroll_div = div()
            .id("log-content")
            .flex_1()
            .min_h_0()
            .overflow_scroll()
            .track_scroll(&self.scroll_handle)
            .bg(rgb(CONSOLE_BG))
            .text_color(rgb(TEXT))
            .on_scroll_wheel(cx.listener(|this, event: &ScrollWheelEvent, window, cx| {
                this.handle_scroll_wheel(event, window, cx);
            }))
            .child(text_box)
            .into_any_element();

        let scroll_driver = LogScrollDriver {
            scroll_handle: self.scroll_handle.clone(),
            scroll_runtime: Rc::clone(&self.scroll_runtime),
            content_layout_id,
            console_focus: self.focus.clone(),
            jump_to_latest_focus: self.jump_to_latest_focus.clone(),
            weak_console: cx.entity().downgrade(),
            child: scroll_div,
        };

        div()
            .relative()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                this.handle_scroll_key(event, window, cx);
            }))
            .child(scroll_driver)
            .when(console_focus_visible, |container| {
                container.child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded_b_lg()
                        .border_1()
                        .border_color(rgb(ACCENT)),
                )
            })
            .child(
                div()
                    .absolute()
                    .bottom_2p5()
                    .right_3()
                    .child(animated_presence(
                        "logs-jump-to-latest-presence",
                        show_jump_to_latest,
                        DURATION_FAST,
                        DURATION_MICRO,
                        move |progress, open| {
                            let jump_focus = jump_focus.clone();
                            let on_jump = Rc::clone(&on_jump);
                            with_focus_visible(move |show_focus| {
                                let jump_focus = jump_focus.clone();
                                let on_jump = Rc::clone(&on_jump);
                                div()
                                    .opacity(progress)
                                    .mb(lerp_px(-6., 0., progress))
                                    .child(
                                        div()
                                            .id("logs-jump-to-latest")
                                            .when(open, |btn| {
                                                btn.track_focus(&jump_focus)
                                                    .cursor_pointer()
                                                    .hover(|style| {
                                                        style
                                                            .bg(rgb(HOVER))
                                                            .border_color(rgb(ACCENT))
                                                    })
                                                    .active(|style| style.opacity(0.86))
                                                    .on_click(move |event, window, cx| {
                                                        on_jump(event, window, cx);
                                                    })
                                            })
                                            .when(open && show_focus, |btn| {
                                                btn.focus(|style| {
                                                    style.border_1().border_color(rgb(ACCENT))
                                                })
                                            })
                                            .h(ui_length(26.))
                                            .px_2p5()
                                            .flex()
                                            .items_center()
                                            .gap_1p5()
                                            .rounded_full()
                                            .border_1()
                                            .border_color(rgb(BORDER))
                                            .bg(with_opacity(PANEL, 0.94))
                                            .shadow_md()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .text_color(rgb(TEXT))
                                            .whitespace_nowrap()
                                            .child(svg_icon(
                                                "icons/chevron-down.svg",
                                                12.,
                                                ACCENT_HOVER,
                                            ))
                                            .child("回到最新"),
                                    )
                                    .into_any_element()
                            })
                            .into_any_element()
                        },
                    )),
            )
    }
}

struct MeasureHookElement {
    layout_id_slot: Rc<Cell<Option<LayoutId>>>,
    prepainted: Rc<Cell<bool>>,
    scroll_runtime: Rc<RefCell<ScrollDriverRuntime>>,
    child: gpui::AnyElement,
}

impl IntoElement for MeasureHookElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for MeasureHookElement {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let layout_id = self.child.request_layout(window, cx);
        self.layout_id_slot.set(Some(layout_id));
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.prepainted.set(true);
        self.scroll_runtime.borrow_mut().last_line_height = window.line_height();
        self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        _: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}

struct LogScrollDriver {
    scroll_handle: ScrollHandle,
    scroll_runtime: Rc<RefCell<ScrollDriverRuntime>>,
    content_layout_id: Rc<Cell<Option<LayoutId>>>,
    console_focus: FocusHandle,
    jump_to_latest_focus: FocusHandle,
    weak_console: WeakEntity<LogConsole>,
    child: gpui::AnyElement,
}

impl IntoElement for LogScrollDriver {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for LogScrollDriver {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(content_id) = self.content_layout_id.get() {
            let content_size = window.layout_bounds(content_id).size;
            let scroll_max = Size {
                width: round_to_two_decimals((content_size.width - bounds.size.width).max(px(0.))),
                height: round_to_two_decimals(
                    (content_size.height - bounds.size.height).max(px(0.)),
                ),
            };
            let reduced = is_reduced(cx);
            let mut offset = self.scroll_handle.offset();
            let now = Instant::now();

            let (next_y, animating, state_changed, hidden_jump_button) = {
                let mut runtime = self.scroll_runtime.borrow_mut();
                let dt = runtime
                    .last_tick
                    .map_or(1.0 / 60.0, |prev| (now - prev).as_secs_f32());
                let (next_y, animating, changed) = runtime.machine.reconcile_frame(
                    f32::from(offset.y),
                    f32::from(scroll_max.height),
                    dt,
                    reduced,
                );
                if animating {
                    runtime.last_tick = Some(now);
                } else {
                    runtime.last_tick = None;
                }
                let hidden_jump =
                    runtime.was_showing_jump && !runtime.machine.show_jump_to_latest;
                runtime.was_showing_jump = runtime.machine.show_jump_to_latest;
                (next_y, animating, changed, hidden_jump)
            };

            offset.y = px(next_y);
            self.scroll_handle.set_offset(offset);

            if animating {
                window.request_animation_frame();
            }
            if hidden_jump_button && self.jump_to_latest_focus.is_focused(window) {
                window.focus(&self.console_focus);
            }
            if state_changed {
                let weak = self.weak_console.clone();
                window.on_next_frame(move |_, cx| {
                    let _ = weak.update(cx, |console, cx| console.emit_follow_changed(cx));
                });
            }
        }
        self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        _: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}

fn round_to_two_decimals(pixels: Pixels) -> Pixels {
    const ROUNDING_FACTOR: f32 = 100.0;
    (pixels * ROUNDING_FACTOR).round() / ROUNDING_FACTOR
}

fn strip_ansi_sgr(raw: &str) -> Cow<'_, str> {
    if !raw.as_bytes().contains(&0x1b) {
        return Cow::Borrowed(raw);
    }
    SGR.replace_all(raw, "")
}

fn ceil_char_boundary(text: &str, mut idx: usize) -> usize {
    idx = idx.min(text.len());
    while idx < text.len() && !text.is_char_boundary(idx) {
        idx += 1;
    }
    idx
}

fn floor_char_boundary(text: &str, mut idx: usize) -> usize {
    idx = idx.min(text.len());
    while idx > 0 && !text.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

fn common_suffix_len(a: &str, b: &str) -> usize {
    a.as_bytes()
        .iter()
        .rev()
        .zip(b.as_bytes().iter().rev())
        .take_while(|(left, right)| left == right)
        .count()
}

/// Finds `(old_start, new_start)` when `new` is a sliding tail window of `old`.
fn find_tail_overlap(old: &str, new: &str) -> Option<(usize, usize)> {
    if old.is_empty() || new.is_empty() {
        return None;
    }
    let target_probe_len = (old.len() / 3).min(256).max(1);
    let probe_start = ceil_char_boundary(old, old.len().saturating_sub(target_probe_len));
    let probe = &old[probe_start..];
    if probe.is_empty() {
        return None;
    }
    for (pos, _) in new.rmatch_indices(probe) {
        let back = common_suffix_len(&old[..probe_start], &new[..pos]);
        let mut old_start = probe_start - back;
        let mut new_start = pos - back;
        while old_start < old.len()
            && new_start < new.len()
            && (!old.is_char_boundary(old_start) || !new.is_char_boundary(new_start))
        {
            old_start += 1;
            new_start += 1;
        }
        // Only leading U+FFFD replacement chars from a mid-codepoint 64 KiB cut may precede the overlap.
        if new[..new_start].chars().all(|ch| ch == '\u{FFFD}')
            && old_start <= old.len()
            && new_start <= new.len()
        {
            return Some((old_start, new_start));
        }
    }
    None
}

fn shift_range(
    range: Range<usize>,
    old_start: usize,
    new_start: usize,
    new_len: usize,
) -> Range<usize> {
    if range.is_empty() || range.end <= old_start {
        return 0..0;
    }
    let start = range.start.max(old_start) - old_start + new_start;
    let end = range.end - old_start + new_start;
    let start = start.min(new_len);
    let end = end.min(new_len);
    if start >= end {
        0..0
    } else {
        start..end
    }
}

fn truncate_parsed(highlights: &mut Vec<Highlight>, links: &mut Vec<Link>, keep_before: usize) {
    let keep_highlights = highlights.partition_point(|(range, _)| range.end <= keep_before);
    highlights.truncate(keep_highlights);
    let keep_links = links.partition_point(|link| link.range.end <= keep_before);
    links.truncate(keep_links);
}

fn text_offset(layout: &TextLayout, position: Point<Pixels>, text: &str) -> usize {
    let index = layout
        .index_for_position(position)
        .unwrap_or_else(|edge| edge);
    floor_char_boundary(text, index)
}

fn parse(text: &str) -> (Vec<Highlight>, Vec<Link>) {
    let mut highlights = Vec::new();
    let mut links = Vec::new();
    parse_range(text, 0, &mut highlights, &mut links);
    (highlights, links)
}

fn parse_range(
    text: &str,
    base_offset: usize,
    highlights: &mut Vec<Highlight>,
    links: &mut Vec<Link>,
) {
    let mut line_start = base_offset;
    let link_color = rgb(ACCENT_HOVER).into();
    for line in text.split_inclusive('\n') {
        if let Some(prefix) = PREFIX.captures(line) {
            if let Some(time) = prefix.name("time") {
                highlights.push((
                    line_start + time.start()..line_start + time.end(),
                    rgb(MUTED).into(),
                ));
            }
            if let Some(level) = prefix.name("level") {
                let color = match level.as_str().to_ascii_lowercase().as_str() {
                    "fatal" | "error" => DANGER,
                    "warn" | "warning" => WARNING,
                    "info" => SUCCESS_BRIGHT,
                    _ => MUTED,
                };
                highlights.push((
                    line_start + level.start()..line_start + level.end(),
                    rgb(color).into(),
                ));
            }
        }
        for candidate in WEB_URL.find_iter(line) {
            let visible_url = trim_url(candidate.as_str());
            let Ok(url) = Url::parse(visible_url) else {
                continue;
            };
            if !matches!(url.scheme(), "http" | "https") || !url.has_host() {
                continue;
            }
            let start = line_start + candidate.start();
            let range = start..start + visible_url.len();
            highlights.push((
                range.clone(),
                HighlightStyle {
                    color: Some(link_color),
                    underline: Some(UnderlineStyle {
                        color: Some(link_color),
                        thickness: px(1.),
                        wavy: false,
                    }),
                    ..Default::default()
                },
            ));
            links.push(Link { range, url });
        }
        line_start += line.len();
    }
}

fn trim_url(url: &str) -> &str {
    let mut balance = [0; 3];
    for byte in url.bytes() {
        match byte {
            b'(' => balance[0] += 1,
            b')' => balance[0] -= 1,
            b'[' => balance[1] += 1,
            b']' => balance[1] -= 1,
            b'{' => balance[2] += 1,
            b'}' => balance[2] -= 1,
            _ => {}
        }
    }
    let mut end = url.len();
    while let Some(byte) = url.as_bytes()[..end].last() {
        match byte {
            b'.' | b',' | b';' | b':' | b'!' | b'?' => {}
            b')' if balance[0] < 0 => balance[0] += 1,
            b']' if balance[1] < 0 => balance[1] += 1,
            b'}' if balance[2] < 0 => balance[2] += 1,
            _ => break,
        }
        end -= 1;
    }
    &url[..end]
}

#[cfg(test)]
#[path = "../../tests/log_console/mod.rs"]
mod tests;
