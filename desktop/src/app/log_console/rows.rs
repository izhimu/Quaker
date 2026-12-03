//! Parsed source lines outlive the projections that display them. Byte offsets in a
//! projection always refer to the filtered output, including its original line endings.
use super::*;

pub(super) struct LogLine {
    pub text: SharedString,
    pub newline: bool,
    level: Option<LogLevelFilter>,
    inherits_level: bool,
    pub highlights: Vec<Highlight>,
    pub links: Vec<Link>,
}

impl LogLine {
    fn parse(raw: &str) -> Self {
        let text = raw.strip_suffix('\n').unwrap_or(raw);
        let mut highlights = Vec::new();
        let mut links = Vec::new();
        let mut level = None;
        let mut timestamped = false;
        if let Some(prefix) = PREFIX.captures(raw) {
            if let Some(time) = prefix.name("time") {
                timestamped = true;
                highlights.push((time.range(), HighlightKind::Timestamp));
            }
            if let Some(token) = prefix.name("level") {
                level = LogLevelFilter::from_token(token.as_str());
                let kind = match level {
                    Some(LogLevelFilter::Fatal | LogLevelFilter::Error) => {
                        HighlightKind::LevelError
                    }
                    Some(LogLevelFilter::Warn) => HighlightKind::LevelWarn,
                    Some(LogLevelFilter::Info) => HighlightKind::LevelInfo,
                    _ => HighlightKind::LevelMuted,
                };
                highlights.push((token.range(), kind));
            }
        }
        for candidate in WEB_URL.find_iter(text) {
            let visible = trim_url(candidate.as_str());
            if let Ok(url) = Url::parse(visible)
                && matches!(url.scheme(), "http" | "https")
                && url.has_host()
            {
                let start = candidate.start();
                let range = start..start + visible.len();
                highlights.push((range.clone(), HighlightKind::Link));
                links.push(Link { range, url });
            }
        }
        let inherits_level = level.is_none()
            && !timestamped
            && (raw.starts_with([' ', '\t'])
                || raw.trim().is_empty()
                || raw.starts_with("Caused by:")
                || raw.starts_with("Suppressed:")
                || EXCEPTION_HEADER.is_match(raw));
        Self {
            text: text.to_owned().into(),
            newline: raw.ends_with('\n'),
            level,
            inherits_level,
            highlights,
            links,
        }
    }

    fn len(&self) -> usize {
        self.text.len() + usize::from(self.newline)
    }
}

#[derive(Default)]
pub(super) struct SourceLines {
    pub text: SharedString,
    rows: Vec<Row>,
    pub overlap: Option<(usize, usize)>,
}

#[derive(Clone)]
pub(super) struct Row {
    pub start: usize,
    source_start: usize,
    pub line: Rc<LogLine>,
}

impl SourceLines {
    pub fn replace(&mut self, text: SharedString) {
        let overlap = if text.starts_with(self.text.as_ref()) {
            Some((0, 0))
        } else {
            find_tail_overlap(&self.text, &text)
        };
        let mut rows = Vec::with_capacity(self.rows.len());
        let mut start: usize = 0;
        let mut old_ix = overlap.map_or(0, |(old, _)| {
            self.rows.partition_point(|row| row.start < old)
        });
        for raw in text.split_inclusive('\n') {
            let old_pos = overlap.and_then(|(old, new)| start.checked_sub(new).map(|n| old + n));
            let cached = old_pos.and_then(|pos| {
                while old_ix < self.rows.len() && self.rows[old_ix].start < pos {
                    old_ix += 1;
                }
                self.rows
                    .get(old_ix)
                    .filter(|row| row.start == pos && row.line.len() == raw.len())
            });
            let line = cached.map_or_else(|| Rc::new(LogLine::parse(raw)), |row| row.line.clone());
            rows.push(Row {
                start,
                source_start: start,
                line,
            });
            start += raw.len();
        }
        self.overlap = overlap;
        self.text = text;
        self.rows = rows;
    }

    pub fn project(&self, filter: LogLevelFilter) -> Projection {
        let mut result = Projection::default();
        let mut level = None;
        for row in &self.rows {
            if !row.line.inherits_level {
                level = row.line.level;
            }
            if filter == LogLevelFilter::All || level.is_some_and(|severity| severity >= filter) {
                result.rows.push(Row {
                    start: result.len,
                    source_start: row.start,
                    line: row.line.clone(),
                });
                result.len += row.line.len();
            }
        }
        result
    }
}

#[derive(Default)]
pub(super) struct Projection {
    pub rows: Vec<Row>,
    pub len: usize,
    text: std::cell::OnceCell<String>,
}

impl Projection {
    /// Find a contiguous run of unchanged rows. Keeping this range in the list
    /// preserves measured heights when the beginning of the 64 KiB window moves.
    pub fn retained_rows(
        &self,
        next: &Self,
        overlap: Option<(usize, usize)>,
    ) -> (usize, usize, usize) {
        let (old_byte, new_byte) = overlap.unwrap_or((0, 0));
        let mut a = self.rows.partition_point(|r| r.source_start < old_byte);
        let mut b = next.rows.partition_point(|r| r.source_start < new_byte);
        while let (Some(old), Some(new)) = (self.rows.get(a), next.rows.get(b)) {
            let old_offset = old.source_start - old_byte;
            let new_offset = new.source_start - new_byte;
            if old_offset < new_offset {
                a += 1;
                continue;
            }
            if new_offset < old_offset {
                b += 1;
                continue;
            }
            if Rc::ptr_eq(&old.line, &new.line) {
                break;
            }
            a += 1;
            b += 1;
        }
        let count = self.rows[a..]
            .iter()
            .zip(&next.rows[b..])
            .take_while(|(old, new)| Rc::ptr_eq(&old.line, &new.line))
            .count();
        (a, b, count)
    }

    pub fn text(&self) -> &str {
        self.text.get_or_init(|| {
            let mut text = String::with_capacity(self.len);
            for row in &self.rows {
                text.push_str(&row.line.text);
                if row.line.newline {
                    text.push('\n');
                }
            }
            text
        })
    }

    pub fn terminal_newline(&self) -> bool {
        self.rows.last().is_some_and(|row| row.line.newline)
    }

    fn row_at(&self, offset: usize) -> usize {
        self.rows
            .partition_point(|row| row.start <= offset)
            .saturating_sub(1)
    }

    pub fn link_at(&self, offset: usize) -> Option<(usize, &Link)> {
        let row = self.rows.get(self.row_at(offset))?;
        let local = offset - row.start;
        row.line
            .links
            .iter()
            .find(|link| link.range.contains(&local))
            .map(|link| (row.start, link))
    }
}
