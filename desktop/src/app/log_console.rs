use std::{borrow::Cow, ops::Range, sync::LazyLock};

use gpui::{
    ClipboardItem, Context, CursorStyle, FocusHandle, HighlightStyle, MouseButton, MouseDownEvent,
    Pixels, Point, ScrollHandle, SharedString, StyledText, TextLayout, UnderlineStyle, Window,
    combine_highlights, div, prelude::*, px, rgb,
};
use regex::Regex;
use reqwest::Url;

use crate::{
    input::{Copy, SelectAll},
    ipc::LogOutput,
    theme::{ACCENT_HOVER, DANGER, MUTED, SELECTION, SUCCESS_BRIGHT, WARNING},
};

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

struct Link {
    range: Range<usize>,
    url: Url,
}

struct SelectionDrag {
    anchor: usize,
    start: Point<Pixels>,
    moved: bool,
}

pub(super) struct LogConsole {
    focus: FocusHandle,
    scroll_handle: ScrollHandle,
    text: SharedString,
    pub(super) truncated: bool,
    highlights: Vec<Highlight>,
    links: Vec<Link>,
    selection: Range<usize>,
    drag: Option<SelectionDrag>,
    hovering_link: bool,
}

impl LogConsole {
    pub(super) fn new(output: LogOutput, follow: bool, cx: &mut Context<Self>) -> Self {
        let mut console = Self {
            focus: cx.focus_handle().tab_index(0).tab_stop(true),
            scroll_handle: ScrollHandle::new(),
            text: SharedString::default(),
            truncated: false,
            highlights: Vec::new(),
            links: Vec::new(),
            selection: 0..0,
            drag: None,
            hovering_link: false,
        };
        console.set_output(output, follow, cx);
        console
    }

    pub(super) fn set_output(&mut self, output: LogOutput, follow: bool, cx: &mut Context<Self>) {
        self.truncated = output.truncated;
        let text = match SGR.replace_all(&output.text, "") {
            Cow::Borrowed(_) => output.text,
            Cow::Owned(text) => text,
        };
        if text == self.text.as_ref() {
            return;
        }
        if !text.starts_with(self.text.as_ref()) {
            // The backend sends the last 64 KiB. A shifted tail invalidates old offsets.
            self.selection = 0..0;
            self.drag = None;
        }
        self.hovering_link = false;
        (self.highlights, self.links) = parse(&text);
        self.text = text.into();
        if follow {
            self.scroll_handle.scroll_to_bottom();
        }
        cx.notify();
    }

    pub(super) fn scroll_handle(&self) -> &ScrollHandle {
        &self.scroll_handle
    }

    pub(super) fn text(&self) -> &str {
        self.text.as_ref()
    }

    pub(super) fn focus_selection(&self, window: &mut Window) {
        if !self.selection.is_empty() {
            window.focus(&self.focus);
        }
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
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
        div()
            .id("log-text")
            .key_context("LogConsole")
            .track_focus(&self.focus)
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
    }
}

fn text_offset(layout: &TextLayout, position: Point<Pixels>, text: &str) -> usize {
    let index = layout
        .index_for_position(position)
        .unwrap_or_else(|edge| edge);
    let mut index = index.min(text.len());
    while !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn parse(text: &str) -> (Vec<Highlight>, Vec<Link>) {
    let mut highlights = Vec::new();
    let mut links = Vec::new();
    let mut line_start = 0;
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
    (highlights, links)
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
