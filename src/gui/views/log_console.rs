mod rows;
mod viewport;
use rows::{Projection, SourceLines};
use std::{
    borrow::Cow,
    cell::{Cell, RefCell},
    ops::Range,
    rc::Rc,
    sync::LazyLock,
    time::Instant,
};
use viewport::{LogScrollDriver, PaintedRows, bottom_padding, render_rows, scroll_end};

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, Element, ElementId, EventEmitter,
    FocusHandle, GlobalElementId, HighlightStyle, InspectorElementId, IntoElement, IsZero,
    KeyDownEvent, LayoutId, ListAlignment, ListOffset, ListState, MouseButton, MouseDownEvent,
    Pixels, Point, ScrollEvent, SharedString, StyledText, TextLayout, UnderlineStyle,
    WeakEntity, Window, actions, combine_highlights, div, prelude::*, px, rgb,
};
use perch_ui::motion::{
    DURATION_FAST, DURATION_MICRO, animated_presence, is_keyboard_focus_visible, is_reduced,
    lerp_px, with_focus_visible,
};
use regex::{Regex, RegexBuilder};
use reqwest::Url;

use crate::gui::{
    components::svg_icon,
    ipc::LogOutput,
    theme::{ActiveTheme, ThemePalette, palette, ui_length, with_opacity},
};

actions!(log_console, [Copy, SelectAll]);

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
static EXCEPTION_HEADER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"^(?:Exception in thread "[^"]+" )?(?:[\w$]+\.)*[\w$]*(?:Exception|Error|Throwable)(?:[:\r\n]|$)"#).unwrap()
});
static WEB_URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i-u:\bhttps?://)[^\s\p{Cc}<>"'`，。；！？、“”‘’（）【】]+"#).unwrap()
});

// Declaration order defines the minimum-severity comparison.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum LogLevelFilter {
    All,
    Trace,
    Debug,
    Info,
    Warn,
    Error,
    Fatal,
}

impl LogLevelFilter {
    pub(super) const OPTIONS: [Self; 7] = [
        Self::All,
        Self::Fatal,
        Self::Error,
        Self::Warn,
        Self::Info,
        Self::Debug,
        Self::Trace,
    ];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Fatal => "FATAL",
            Self::Error => "ERROR",
            Self::Warn => "WARN",
            Self::Info => "INFO",
            Self::Debug => "DEBUG",
            Self::Trace => "TRACE",
        }
    }

    fn from_token(token: &str) -> Option<Self> {
        if token.eq_ignore_ascii_case("warning") {
            return Some(Self::Warn);
        }
        Self::OPTIONS
            .into_iter()
            .find(|level| token.eq_ignore_ascii_case(level.label()))
    }

    #[cfg(test)]
    fn visible_text(self, source: &SharedString) -> SharedString {
        let mut lines = SourceLines::default();
        lines.replace(source.clone());
        lines.project(self).text().to_owned().into()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum HighlightKind {
    Timestamp,
    LevelError,
    LevelWarn,
    LevelInfo,
    LevelMuted,
    Link,
}

impl HighlightKind {
    fn style(self, colors: &ThemePalette) -> HighlightStyle {
        match self {
            Self::Timestamp | Self::LevelMuted => rgb(colors.muted).into(),
            Self::LevelError => rgb(colors.danger).into(),
            Self::LevelWarn => rgb(colors.warning).into(),
            Self::LevelInfo => rgb(colors.success_bright).into(),
            Self::Link => {
                let link_color: gpui::Hsla = rgb(colors.accent_hover).into();
                HighlightStyle {
                    color: Some(link_color),
                    underline: Some(UnderlineStyle {
                        color: Some(link_color),
                        thickness: px(1.),
                        wavy: false,
                    }),
                    ..Default::default()
                }
            }
        }
    }
}

type Highlight = (Range<usize>, HighlightKind);

pub(super) struct LogFollowChanged;

#[derive(Debug, PartialEq)]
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
        let at_bottom =
            !self.scrollable || (predicted_y + max_offset_y) <= BOTTOM_SENTINEL_THRESHOLD;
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

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct SearchMatch {
    pub row_ix: usize,
    pub range: Range<usize>,
}

fn find_search_matches(view: &Projection, query: &str, case_sensitive: bool) -> Vec<SearchMatch> {
    if query.is_empty() {
        return Vec::new();
    }
    let Ok(re) = RegexBuilder::new(&regex::escape(query))
        .case_insensitive(!case_sensitive)
        .build()
    else {
        return Vec::new();
    };
    let mut matches = Vec::new();
    for (row_ix, row) in view.rows.iter().enumerate() {
        for m in re.find_iter(row.line.text.as_ref()) {
            if !m.is_empty() {
                matches.push(SearchMatch {
                    row_ix,
                    range: m.start()..m.end(),
                });
            }
        }
    }
    matches
}

pub(super) struct LogConsole {
    focus: FocusHandle,
    jump_to_latest_focus: FocusHandle,
    list: ListState,
    measured_font: Option<(gpui::Font, Pixels, Pixels, Pixels)>,
    scroll_runtime: Rc<RefCell<ScrollDriverRuntime>>,
    source: SourceLines,
    view: Rc<Projection>,
    frame: Rc<RefCell<PaintedRows>>,
    selection: Range<usize>,
    drag: Option<SelectionDrag>,
    hovering_link: bool,
    resume_preference_requested: Rc<Cell<bool>>,
    search_query: String,
    search_case_sensitive: bool,
    search_matches: Rc<Vec<SearchMatch>>,
    active_match_idx: Option<usize>,
}

impl EventEmitter<LogFollowChanged> for LogConsole {}

impl LogConsole {
    pub(super) fn new(
        output: LogOutput,
        filter: LogLevelFilter,
        follow_enabled: bool,
        smooth_scroll: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe_global::<ActiveTheme>(|_, cx| cx.notify())
            .detach();
        let mut console = Self {
            focus: cx.focus_handle().tab_index(0).tab_stop(true),
            jump_to_latest_focus: cx.focus_handle().tab_index(0).tab_stop(true),
            measured_font: None,
            list: ListState::new(0, ListAlignment::Top, px(180.)),
            scroll_runtime: Rc::new(RefCell::new(ScrollDriverRuntime {
                machine: ScrollFollowMachine::new(follow_enabled, smooth_scroll),
                last_tick: None,
                last_line_height: px(18.),
                was_showing_jump: false,
            })),
            source: SourceLines::default(),
            view: Rc::default(),
            frame: Rc::default(),
            selection: 0..0,
            drag: None,
            hovering_link: false,
            resume_preference_requested: Rc::new(Cell::new(false)),
            search_query: String::new(),
            search_case_sensitive: false,
            search_matches: Rc::new(Vec::new()),
            active_match_idx: None,
        };
        console.set_output(output, filter, follow_enabled, cx);
        console
    }

    pub(super) fn set_output(
        &mut self,
        output: LogOutput,
        filter: LogLevelFilter,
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

        let source = strip_ansi_sgr(&output.text);
        let mut changed = follow_changed;
        if source.as_ref() != self.source.text.as_ref() {
            changed |= self.source.text.is_empty() != source.is_empty();
            self.source.replace(match source {
                Cow::Borrowed(_) => output.text.into(),
                Cow::Owned(text) => text.into(),
            });
            changed |= self.update_visible_text(filter, false);
        }
        if changed {
            cx.notify();
        }
        changed
    }

    pub(super) fn set_filter(&mut self, filter: LogLevelFilter, cx: &mut Context<Self>) {
        if self.update_visible_text(filter, true) {
            cx.notify();
        }
    }

    pub(super) fn has_source(&self) -> bool {
        !self.source.text.is_empty()
    }

    fn update_visible_text(&mut self, filter: LogLevelFilter, filter_changed: bool) -> bool {
        let next = self.source.project(filter);
        let old = &self.view;
        let overlap = if filter_changed {
            None
        } else {
            self.source.overlap
        };
        let (from, to, retained) = old.retained_rows(&next, overlap);
        if retained == old.rows.len() && retained == next.rows.len() {
            // Visible bytes stayed identical, but the source offsets may have shifted.
            self.view = Rc::new(next);
            return false;
        }
        let top = self.list.logical_scroll_top();
        let anchor = if (from..from + retained).contains(&top.item_ix) {
            top.item_ix - from + to
        } else if top.item_ix < from && !filter_changed {
            0
        } else {
            top.item_ix.min(next.rows.len().saturating_sub(1))
        };

        if filter_changed || old.rows.is_empty() {
            self.selection = 0..0;
            self.drag = None;
        } else if !self.selection.is_empty() || self.drag.is_some() {
            // Materialize filtered text only when a live selection needs byte-offset remapping.
            let before = old.text();
            let after = next.text();
            if !after.starts_with(before) {
                if let Some((from, to)) = find_tail_overlap(before, after) {
                    self.selection = shift_range(self.selection.clone(), from, to, after.len());
                    if let Some(drag) = &mut self.drag {
                        if drag.anchor < from {
                            self.drag = None;
                        } else {
                            drag.anchor = (drag.anchor - from + to).min(after.len());
                        }
                    }
                } else {
                    self.selection = 0..0;
                    self.drag = None;
                }
            }
        }
        // First and last rows include vertical padding, so invalidate their
        // measurements when they move to or from a boundary.
        let leading = usize::from(retained > 0 && (from == 0) != (to == 0));
        let trailing = usize::from(
            retained > leading
                && (from + retained == old.rows.len()) != (to + retained == next.rows.len()),
        );
        let keep = retained - leading - trailing;
        if keep == 0 {
            self.list.reset(next.rows.len());
        } else {
            let old_end = from + leading + keep;
            let new_end = to + leading + keep;
            if old_end != old.rows.len() || new_end != next.rows.len() {
                self.list
                    .splice(old_end..old.rows.len(), next.rows.len() - new_end);
            }
            if from + leading != 0 || to + leading != 0 {
                self.list.splice(0..from + leading, to + leading);
            }
        }
        self.list.scroll_to(ListOffset {
            item_ix: anchor,
            offset_in_item: top.offset_in_item,
        });
        if (filter_changed || old.rows.is_empty() || self.source.overlap.is_none())
            && self.scroll_runtime.borrow().machine.is_following()
        {
            scroll_end(&self.list);
            self.scroll_runtime.borrow_mut().machine.need_initial_snap = true;
        }
        self.hovering_link = false;
        // Input can arrive before the next paint. Old hit-test offsets refer to
        // the previous projection and may not even be UTF-8 boundaries in this one.
        *self.frame.borrow_mut() = PaintedRows::default();
        self.view = Rc::new(next);
        self.recompute_search_matches(false);
        true
    }

    fn recompute_search_matches(&mut self, reset_active: bool) {
        let matches = find_search_matches(&self.view, &self.search_query, self.search_case_sensitive);
        self.active_match_idx = if matches.is_empty() {
            None
        } else if reset_active {
            Some(0)
        } else {
            Some(self.active_match_idx.unwrap_or(0).min(matches.len() - 1))
        };
        self.search_matches = Rc::new(matches);
    }

    pub(super) fn set_search(
        &mut self,
        query: String,
        case_sensitive: bool,
        jump: bool,
        cx: &mut Context<Self>,
    ) {
        let changed = self.search_query != query || self.search_case_sensitive != case_sensitive;
        if !changed && !jump {
            return;
        }
        self.search_query = query;
        self.search_case_sensitive = case_sensitive;
        self.recompute_search_matches(true);
        if jump && self.active_match_idx.is_some() {
            self.scroll_to_active_match(cx);
        }
        cx.notify();
    }

    pub(super) fn next_search_match(&mut self, cx: &mut Context<Self>) {
        let len = self.search_matches.len();
        if len == 0 {
            return;
        }
        self.active_match_idx = Some(match self.active_match_idx {
            Some(i) => (i + 1) % len,
            None => 0,
        });
        self.scroll_to_active_match(cx);
        cx.notify();
    }

    pub(super) fn prev_search_match(&mut self, cx: &mut Context<Self>) {
        let len = self.search_matches.len();
        if len == 0 {
            return;
        }
        self.active_match_idx = Some(match self.active_match_idx {
            Some(0) | None => len - 1,
            Some(i) => i - 1,
        });
        self.scroll_to_active_match(cx);
        cx.notify();
    }

    pub(super) fn search_match_summary(&self) -> (usize, usize) {
        let total = self.search_matches.len();
        let active = self.active_match_idx.map_or(0, |i| i + 1);
        (active, total)
    }

    fn scroll_to_active_match(&mut self, cx: &mut Context<Self>) {
        let Some(idx) = self.active_match_idx else {
            return;
        };
        let Some(m) = self.search_matches.get(idx) else {
            return;
        };
        let target_row = m.row_ix.saturating_sub(2);
        self.list.scroll_to(ListOffset {
            item_ix: target_row,
            offset_in_item: px(0.),
        });
        let changed = {
            let mut runtime = self.scroll_runtime.borrow_mut();
            let prev = (
                runtime.machine.follow_paused,
                runtime.machine.show_jump_to_latest,
            );
            runtime.last_tick = None;
            runtime.machine.need_initial_snap = false;
            runtime.machine.scroll_to_bottom_active = false;
            runtime.machine.last_scroll_was_up = true;
            if runtime.machine.follow_enabled {
                runtime.machine.follow_paused = true;
            }
            runtime.machine.at_bottom = false;
            runtime.machine.refresh_jump_visibility();
            prev != (
                runtime.machine.follow_paused,
                runtime.machine.show_jump_to_latest,
            )
        };
        if changed {
            cx.emit(LogFollowChanged);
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
            window.focus(&self.focus, cx);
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

    pub(super) fn has_output(&self) -> bool {
        self.view.len != 0
    }

    fn scroll_offsets(&self, window: &Window) -> (f32, f32) {
        let line_height = self.scroll_runtime.borrow().last_line_height;
        self.frame.borrow().offsets(
            &self.list,
            self.view.rows.len(),
            line_height,
            bottom_padding(self.view.terminal_newline(), line_height, window.rem_size()),
        )
    }

    pub(super) fn text(&self) -> &str {
        self.view.text()
    }

    pub(super) fn focus_selection(&self, window: &mut Window, cx: &mut App) {
        if !self.selection.is_empty() {
            window.focus(&self.focus, cx);
        }
    }

    fn emit_follow_changed(&mut self, cx: &mut Context<Self>) {
        cx.emit(LogFollowChanged);
        cx.notify();
    }

    fn handle_scroll_wheel(
        &mut self,
        event: &ScrollEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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

        let (current_y, max_y) = self.scroll_offsets(window);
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
                window.focus(&self.focus, cx);
            }
            cx.emit(LogFollowChanged);
            cx.notify();
        }
    }

    fn handle_scroll_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.modifiers.platform
            || event.keystroke.modifiers.control
            || event.keystroke.modifiers.alt
        {
            return;
        }
        let (current_y, max_y) = self.scroll_offsets(window);
        let viewport_h = f32::from(self.list.viewport_bounds().size.height);
        let line_h = f32::from(self.scroll_runtime.borrow().last_line_height).max(16.0);
        let line_step = line_h * 2.0;
        let page_step = (viewport_h - line_h * 2.0).max(line_step);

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
                    self.list.scroll_by(px(-step));
                    runtime.last_tick = None;
                    runtime.machine.on_manual_scroll_up(max_y)
                }
                KeyAction::Home => {
                    self.list.scroll_to(ListOffset {
                        item_ix: 0,
                        offset_in_item: px(0.),
                    });
                    runtime.last_tick = None;
                    runtime.machine.on_manual_scroll_up(max_y)
                }
                KeyAction::Down(step) => {
                    let next_y = (current_y - step).max(-max_y);
                    self.list.scroll_by(px(step));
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
            window.focus(&self.focus, cx);
        }
        if changed {
            cx.emit(LogFollowChanged);
        }
        cx.notify();
        cx.stop_propagation();
    }

    fn hit(&self, point: Point<Pixels>) -> Result<usize, usize> {
        self.frame.borrow().hit(point)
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
        let c = palette();
        let style = window.text_style();
        let rem = window.rem_size();
        let metrics = (
            style.font(),
            style.font_size.to_pixels(rem),
            window.line_height(),
            rem,
        );
        if self.measured_font.as_ref() != Some(&metrics) {
            if self.measured_font.is_some() {
                let top = self.list.logical_scroll_top();
                self.list.reset(self.view.rows.len());
                if self.scroll_runtime.borrow().machine.is_following() {
                    scroll_end(&self.list);
                } else {
                    self.list.scroll_to(top);
                }
            }
            self.measured_font = Some(metrics);
        }
        let frame = Rc::new(RefCell::new(PaintedRows::default()));
        self.frame = frame.clone();
        let rows = render_rows(
            self.list.clone(),
            self.view.clone(),
            self.selection.clone(),
            self.search_matches.clone(),
            self.active_match_idx,
            frame.clone(),
        );
        let show_jump_to_latest = self.scroll_runtime.borrow().machine.show_jump_to_latest;
        let console_focus_visible = self.focus.is_focused(window) && is_keyboard_focus_visible(cx);
        let jump_focus = self.jump_to_latest_focus.clone();
        let on_jump = Rc::new(cx.listener(|this, _, window, cx| {
            this.jump_to_latest(window, cx);
        }));

        let scroll_div = div()
            .id("log-content")
            .key_context("LogConsole")
            .track_focus(&self.focus)
            .flex_1()
            .min_h_0()
            .size_full()
            .overflow_hidden()
            .bg(rgb(c.console_bg))
            .text_color(rgb(c.text))
            .on_scroll(cx.listener(|this, event: &ScrollEvent, window, cx| {
                this.handle_scroll_wheel(event, window, cx)
            }))
            .cursor(if self.hovering_link && self.drag.is_none() {
                CursorStyle::PointingHand
            } else {
                CursorStyle::IBeam
            })
            .on_action(cx.listener(|this, _: &Copy, _, cx| {
                if !this.selection.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(
                        this.text()[this.selection.clone()].to_owned(),
                    ));
                }
            }))
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| {
                this.selection = 0..this.view.len;
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    let index = this.hit(event.position).unwrap_or_else(|edge| edge);
                    window.focus(&this.focus, cx);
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
                    let hovering_link = this
                        .hit(event.position)
                        .is_ok_and(|index| this.view.link_at(index).is_some());
                    let hover_changed = this.hovering_link != hovering_link;
                    this.hovering_link = hovering_link;
                    let selection_changed = event.dragging()
                        && this.drag_to(
                            event.position,
                            this.hit(event.position).unwrap_or_else(|edge| edge),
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
                        this.hit(event.position).unwrap_or_else(|edge| edge),
                    );
                    if let Some(drag) = this.drag.take() {
                        if !drag.moved
                            && let Ok(index) = this.hit(event.position)
                            && let Some((start, link)) = this.view.link_at(index)
                            && (start + link.range.start..start + link.range.end)
                                .contains(&drag.anchor)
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
            .child(rows)
            .into_any_element();

        let scroll_driver = LogScrollDriver {
            list: self.list.clone(),
            frame,
            terminal_newline: self.view.terminal_newline(),
            scroll_runtime: self.scroll_runtime.clone(),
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
                        .border_color(rgb(c.accent)),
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
                                                    .hover(move |style| {
                                                        style
                                                            .bg(rgb(c.hover))
                                                            .border_color(rgb(c.accent))
                                                    })
                                                    .active(|style| style.opacity(0.86))
                                                    .on_click(move |event, window, cx| {
                                                        on_jump(event, window, cx);
                                                    })
                                            })
                                            .when(open && show_focus, |btn| {
                                                btn.focus(move |style| {
                                                    style.border_1().border_color(rgb(c.accent))
                                                })
                                            })
                                            .h(ui_length(27.))
                                            .px_3()
                                            .flex()
                                            .items_center()
                                            .gap_1p5()
                                            .rounded_full()
                                            .border_1()
                                            .border_color(rgb(c.border))
                                            .bg(rgb(c.elevated))
                                            .shadow_md()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .text_color(rgb(c.accent))
                                            .whitespace_nowrap()
                                            .child(svg_icon(
                                                "icons/arrow-down.svg",
                                                12.,
                                                c.accent,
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
    let target_probe_len = (old.len() / 3).clamp(1, 256);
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
    if start >= end { 0..0 } else { start..end }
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
mod tests;
