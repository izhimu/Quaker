use super::*;
use gpui::{AnyElement, ListOffset, ListState, list};

#[derive(Default)]
pub(super) struct PaintedRows {
    layouts: Vec<(usize, TextLayout)>,
    last_index: usize,
    end_offset: usize,
}

impl PaintedRows {
    pub fn hit(&self, point: Point<Pixels>) -> Result<usize, usize> {
        for (start, layout) in &self.layouts {
            let bounds = layout.bounds();
            if point.y < bounds.top() {
                return Err(*start);
            }
            if point.y < bounds.bottom() {
                return layout
                    .index_for_position(point)
                    .map(|i| start + i)
                    .map_err(|i| start + i);
            }
        }
        Err(self.end_offset)
    }

    // GPUI measures variable-height list items lazily. Use exact pixels near the
    // visible bottom and a line-height estimate only for still-unmeasured rows.
    pub fn offsets(
        &self,
        list: &ListState,
        row_count: usize,
        line_height: Pixels,
        bottom_padding: Pixels,
    ) -> (f32, f32) {
        let top = list.logical_scroll_top();
        let current = (line_height * top.item_ix as f32 + top.offset_in_item).max(px(0.));
        let remaining = self.layouts.last().map_or(px(0.), |(_, layout)| {
            let below = row_count.saturating_sub(self.last_index + 1);
            (layout.bounds().bottom() + line_height * below as f32 + bottom_padding
                - list.viewport_bounds().bottom())
            .max(px(0.))
        });
        (f32::from(-current), f32::from(current + remaining))
    }
}

pub(super) fn bottom_padding(terminal_newline: bool, line_height: Pixels, rem: Pixels) -> Pixels {
    let clearance = ui_length(JUMP_PILL_CLEARANCE_PX).to_pixels(rem);
    if terminal_newline {
        clearance + line_height
    } else {
        clearance
    }
}

pub(super) fn render_rows(
    state: ListState,
    view: Rc<Projection>,
    selection: Range<usize>,
    search_matches: Rc<Vec<SearchMatch>>,
    active_match_idx: Option<usize>,
    frame: Rc<RefCell<PaintedRows>>,
) -> impl IntoElement {
    let c = palette();
    list(state, move |ix, window, _| {
        let row = &view.rows[ix];
        let line = &row.line;
        let base_highlights: Vec<(Range<usize>, HighlightStyle)> = line
            .highlights
            .iter()
            .map(|(r, k)| (r.clone(), k.style(&c)))
            .collect();
        let match_start = search_matches.partition_point(|m| m.row_ix < ix);
        let mut match_highlights = Vec::new();
        for (offset, m) in search_matches[match_start..].iter().enumerate() {
            if m.row_ix != ix {
                break;
            }
            let global_idx = match_start + offset;
            let is_active = active_match_idx == Some(global_idx);
            let style = if is_active {
                HighlightStyle {
                    background_color: Some(with_opacity(c.warning, 0.72)),
                    color: Some(rgb(c.background).into()),
                    ..Default::default()
                }
            } else {
                HighlightStyle {
                    background_color: Some(with_opacity(c.warning, 0.28)),
                    ..Default::default()
                }
            };
            match_highlights.push((m.range.clone(), style));
        }
        let lo = selection
            .start
            .saturating_sub(row.start)
            .min(line.text.len());
        let hi = selection.end.saturating_sub(row.start).min(line.text.len());
        let text = StyledText::new(line.text.clone());
        let combined = if match_highlights.is_empty() {
            base_highlights
        } else {
            combine_highlights(base_highlights, match_highlights).collect()
        };
        let text = if lo < hi {
            let selected = HighlightStyle {
                background_color: Some(rgb(c.selection).into()),
                ..Default::default()
            };
            text.with_highlights(combine_highlights(combined, [(lo..hi, selected)]))
        } else {
            text.with_highlights(combined)
        };
        let layout = text.layout().clone();
        let frame = frame.clone();
        let start = row.start;
        let end = start + line.text.len() + usize::from(line.newline);
        div()
            .w_full()
            .px_3p5()
            .when(ix == 0, |el| el.pt_3p5())
            .when(ix + 1 == view.rows.len(), |el| {
                el.pb(bottom_padding(
                    line.newline,
                    window.line_height(),
                    window.rem_size(),
                ))
            })
            .on_children_prepainted(move |_, _, _| {
                let mut frame = frame.borrow_mut();
                frame.last_index = ix;
                frame.end_offset = end;
                frame.layouts.push((start, layout.clone()));
            })
            .child(text)
            .into_any_element()
    })
    .size_full()
}

pub(super) fn scroll_end(list: &ListState) {
    list.scroll_to(ListOffset {
        item_ix: list.item_count(),
        offset_in_item: px(0.),
    });
}

pub(super) struct LogScrollDriver {
    pub list: ListState,
    pub frame: Rc<RefCell<PaintedRows>>,
    pub terminal_newline: bool,
    pub scroll_runtime: Rc<RefCell<ScrollDriverRuntime>>,
    pub console_focus: FocusHandle,
    pub jump_to_latest_focus: FocusHandle,
    pub weak_console: WeakEntity<LogConsole>,
    pub child: AnyElement,
}

impl IntoElement for LogScrollDriver {
    type Element = Self;
    fn into_element(self) -> Self {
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
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }
    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.frame.borrow_mut().layouts.clear();
        self.child.prepaint(window, cx);
        let mut runtime = self.scroll_runtime.borrow_mut();
        let line_height = window.line_height();
        runtime.last_line_height = line_height;
        let padding = bottom_padding(self.terminal_newline, line_height, window.rem_size());
        let (current, max) =
            self.frame
                .borrow()
                .offsets(&self.list, self.list.item_count(), line_height, padding);
        let now = Instant::now();
        let dt = runtime
            .last_tick
            .map_or(1. / 60., |t| (now - t).as_secs_f32());
        let (next, animating, changed) =
            runtime
                .machine
                .reconcile_frame(current, max, dt, is_reduced(cx));
        runtime.last_tick = animating.then_some(now);
        if (next - current).abs() > 0.01 {
            if (next + max).abs() < 0.01 {
                scroll_end(&self.list)
            } else {
                self.list.scroll_by(px(current - next));
            }
            window.request_animation_frame();
        }
        if runtime.was_showing_jump
            && !runtime.machine.show_jump_to_latest
            && self.jump_to_latest_focus.is_focused(window)
        {
            window.focus(&self.console_focus);
        }
        runtime.was_showing_jump = runtime.machine.show_jump_to_latest;
        if changed {
            let weak = self.weak_console.clone();
            window.on_next_frame(move |_, cx| {
                let _ = weak.update(cx, |console, cx| console.emit_follow_changed(cx));
            });
        }
    }
    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}
