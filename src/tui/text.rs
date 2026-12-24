//! Pure text helpers: sanitising, wrapping, searching and highlighting.
//!
//! Every byte offset handed around here refers to *sanitised* text. [`fold`] keeps byte
//! lengths intact, so a match found in folded text can be sliced out of the original.

use crate::tui::theme::{BG_CANVAS, BG_MATCH, MATCH_CURRENT, MATCH_FG};
use ratatui::style::{Modifier, Style};
use ratatui::text::Span;
use std::borrow::Cow;
use std::ops::Range;
use unicode_width::UnicodeWidthStr;

const TAB: &str = "    ";

fn is_unprintable(c: char) -> bool {
    (c.is_control() && c != '\n')
        // Byte-order mark and bidi overrides would reorder or corrupt surrounding cells.
        || matches!(c, '\u{feff}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// Expand tabs, normalise line endings, and drop ANSI escapes and other control characters.
pub fn sanitize(s: &str) -> Cow<'_, str> {
    let Some(first) = s.find(is_unprintable) else {
        return Cow::Borrowed(s);
    };
    let mut out = String::with_capacity(s.len() + 64);
    out.push_str(&s[..first]);
    let mut rest = &s[first..];
    while let Some(c) = rest.chars().next() {
        let after = &rest[c.len_utf8()..];
        rest = match c {
            '\t' => {
                out.push_str(TAB);
                after
            }
            '\r' => {
                out.push('\n');
                after.strip_prefix('\n').unwrap_or(after)
            }
            '\u{1b}' => skip_escape(after),
            '\u{9b}' => skip_csi(after),
            c if is_unprintable(c) => after,
            _ => {
                // Copy the whole printable run in one go.
                let end = rest.find(is_unprintable).unwrap_or(rest.len());
                out.push_str(&rest[..end]);
                &rest[end..]
            }
        };
    }
    Cow::Owned(out)
}

/// Skip the remainder of an escape sequence whose `ESC` was already consumed.
fn skip_escape(s: &str) -> &str {
    match s.chars().next() {
        Some('[') => skip_csi(&s[1..]),
        // OSC, DCS, SOS, PM and APC strings end in BEL or `ESC \`. An unterminated one only
        // loses its introducer, so a stray byte can't swallow the rest of the line.
        Some(']' | 'P' | 'X' | '^' | '_') => {
            let body = &s[1..];
            let line = &body[..body.find('\n').unwrap_or(body.len())];
            match line.find(['\u{7}', '\u{1b}', '\u{9c}']) {
                Some(end) if line[end..].starts_with("\u{1b}\\") => &body[end + 2..],
                Some(end) if line[end..].starts_with('\u{1b}') => &body[end..],
                Some(end) => {
                    let width = line[end..].chars().next().map_or(0, char::len_utf8);
                    &body[end + width..]
                }
                None => body,
            }
        }
        _ => {
            // `ESC ( B` style: optional intermediates followed by one final byte.
            let body = s.trim_start_matches(|c| matches!(c, ' '..='/'));
            match body.chars().next() {
                Some('0'..='~') => &body[1..],
                _ => body,
            }
        }
    }
}

fn skip_csi(s: &str) -> &str {
    let body = s.trim_start_matches(|c| matches!(c, ' '..='?'));
    match body.chars().next() {
        Some('@'..='~') => &body[1..],
        _ => body,
    }
}

/// `path` on one line of `width` cells, losing its middle first: its beginning says where it is
/// and its end what it is.
pub fn clip_path(path: &str, width: usize) -> String {
    let path = clip(path, usize::from(u16::MAX));
    if path.width() <= width {
        return path;
    }
    let tail_w = width.saturating_sub(1) * 2 / 3;
    let head = clip(&path, width - tail_w);
    let mut start = path.len();
    let mut used = 0;
    for (at, symbol) in graphemes(&path).into_iter().rev() {
        used += symbol.width();
        if used > tail_w {
            break;
        }
        start = at;
    }
    head + &path[start..]
}

/// One-line, sanitised version of `s`, cut to `width` terminal cells with an ellipsis.
pub fn clip(s: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    // Labels can quote megabyte-long lines; a cell never needs more than a few bytes.
    let mut end = s.len().min(width * 8 + 256);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    let mut line = sanitize(&s[..end]).replace('\n', " ");
    if end == s.len() && line.width() <= width {
        return line;
    }
    let mut used = 0;
    let mut cut = 0;
    for (at, symbol) in graphemes(&line) {
        let w = symbol.width();
        if used + w > width - 1 {
            break;
        }
        used += w;
        cut = at + symbol.len();
    }
    line.truncate(cut);
    line.push('…');
    line
}

fn graphemes(s: &str) -> Vec<(usize, String)> {
    let mut at = 0;
    Span::raw(s)
        .styled_graphemes(Style::default())
        .map(|g| {
            let start = at;
            at += g.symbol.len();
            (start, g.symbol.to_string())
        })
        .collect()
}

/// One visual row of wrapped text. `start..end` indexes the text passed to [`wrap`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WrapRow {
    pub start: usize,
    pub end: usize,
    /// 1-based line number in the unwrapped text.
    pub line: usize,
}

/// Word-wrap sanitised text to `width` cells, breaking mid-word only when a word can't fit.
pub fn wrap(text: &str, width: usize) -> Vec<WrapRow> {
    let width = width.max(1);
    let mut rows = Vec::new();
    let mut start = 0;
    let body = text.strip_suffix('\n').unwrap_or(text);
    for (i, line) in body.split('\n').enumerate() {
        wrap_line(line, start, i + 1, width, &mut rows);
        start += line.len() + 1;
    }
    rows
}

fn wrap_line(line: &str, base: usize, number: usize, width: usize, rows: &mut Vec<WrapRow>) {
    let mut push = |start: usize, end: usize| {
        rows.push(WrapRow {
            start: base + start,
            end: base + end,
            line: number,
        });
    };
    if line.is_ascii() && line.len() <= width {
        push(0, line.len());
        return;
    }

    let mut row_start = 0;
    let mut used = 0;
    // Offset just after the latest blank in this row, and the cells used up to there.
    let mut last_break: Option<(usize, usize)> = None;
    let mut seen_word = false;
    let mut place = |at: usize, len: usize, w: usize, blank: bool| {
        // Overflowing blanks hang off the row's edge instead of starting the next one.
        if used + w > width && used > 0 && !blank {
            let (cut, cells) = last_break.take().unwrap_or((at, used));
            push(row_start, cut);
            row_start = cut;
            used -= cells;
            seen_word = used > 0;
        }
        used += w;
        if !blank {
            seen_word = true;
        } else if seen_word {
            last_break = Some((at + len, used));
        }
    };
    if line.is_ascii() {
        for (at, b) in line.bytes().enumerate() {
            place(at, 1, 1, b == b' ');
        }
    } else {
        let mut at = 0;
        for g in Span::raw(line).styled_graphemes(Style::default()) {
            place(at, g.symbol.len(), g.symbol.width(), g.symbol == " ");
            at += g.symbol.len();
        }
    }
    push(row_start, line.len());
}

/// Lowercase `s` without changing any character's byte length.
pub fn fold(s: &str) -> String {
    if s.is_ascii() {
        return s.to_ascii_lowercase();
    }
    s.chars()
        .map(|c| {
            let mut lower = c.to_lowercase();
            match (lower.next(), lower.next()) {
                (Some(l), None) if l.len_utf8() == c.len_utf8() => l,
                _ => c,
            }
        })
        .collect()
}

/// Case-insensitive search terms; all of them must match.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Query {
    terms: Vec<String>,
}

impl Query {
    pub fn parse(input: &str) -> Self {
        Self {
            terms: fold(input).split_whitespace().map(String::from).collect(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.terms.is_empty()
    }

    /// Whether every term occurs in at least one of the (already folded) fields.
    pub fn matches(&self, folded_fields: &[&str]) -> bool {
        self.terms
            .iter()
            .all(|t| folded_fields.iter().any(|f| f.contains(t.as_str())))
    }

    /// Ordered, non-overlapping ranges of every term's occurrences in folded text.
    pub fn find(&self, folded: &str) -> Vec<Range<usize>> {
        let mut hits: Vec<Range<usize>> = self
            .terms
            .iter()
            .flat_map(|t| folded.match_indices(t.as_str()))
            .map(|(at, m)| at..at + m.len())
            .collect();
        if self.terms.len() > 1 {
            hits.sort_by_key(|r| (r.start, r.end));
            hits.dedup_by(|next, kept| {
                let overlaps = next.start < kept.end;
                if overlaps {
                    kept.end = kept.end.max(next.end);
                }
                overlaps
            });
        }
        hits
    }
}

/// Split `text[window]` into spans, styling the parts covered by `hits`.
/// `current` is the index into `hits` of the match the user is on.
pub fn highlight<'a>(
    text: &'a str,
    window: Range<usize>,
    hits: &[Range<usize>],
    current: Option<usize>,
    normal: Style,
) -> Vec<Span<'a>> {
    let mut spans = Vec::new();
    let mut at = window.start;
    let first = hits.partition_point(|h| h.end <= window.start);
    for (i, hit) in hits.iter().enumerate().skip(first) {
        if hit.start >= window.end {
            break;
        }
        let (start, end) = (hit.start.max(at), hit.end.min(window.end));
        if start > at {
            spans.push(Span::styled(&text[at..start], normal));
        }
        let style = if current == Some(i) {
            Style::default()
                .fg(BG_CANVAS)
                .bg(MATCH_CURRENT)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(MATCH_FG).bg(BG_MATCH)
        };
        spans.push(Span::styled(&text[start..end], style));
        at = end;
    }
    if at < window.end {
        spans.push(Span::styled(&text[at..window.end], normal));
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wrapped(text: &str, width: usize) -> Vec<&str> {
        wrap(text, width)
            .iter()
            .map(|r| &text[r.start..r.end])
            .collect()
    }

    #[test]
    fn sanitize_expands_tabs_and_strips_escapes() {
        assert_eq!(sanitize("     1\tfn main()"), "     1    fn main()");
        assert_eq!(sanitize("\u{1b}[1;31merror\u{1b}[0m: x"), "error: x");
        assert_eq!(
            sanitize("\u{1b}]8;;http://a\u{7}link\u{1b}]8;;\u{1b}\\!"),
            "link!"
        );
        assert_eq!(sanitize("\u{1b}(Bok\u{9b}2Kay"), "okay");
        assert_eq!(sanitize("a\r\nb\rc\u{0}\u{8}d"), "a\nb\ncd");
        // Unterminated sequences never eat following content.
        assert_eq!(sanitize("\u{1b}]title\nbody"), "title\nbody");
        assert_eq!(sanitize("x\u{1b}"), "x");
        assert_eq!(sanitize("\u{1b}é"), "é");
        assert!(matches!(sanitize("plain é\n界"), Cow::Borrowed(_)));
    }

    #[test]
    fn wrap_prefers_word_breaks_and_keeps_every_byte() {
        assert_eq!(wrapped("hello big world", 9), ["hello big ", "world"]);
        assert_eq!(wrapped("abcdefgh", 3), ["abc", "def", "gh"]);
        // An indent alone is not a useful place to break.
        assert_eq!(wrapped("  abcdef", 4), ["  ab", "cdef"]);
        assert_eq!(wrapped("界界界", 4), ["界界", "界"]);
        assert_eq!(wrapped("界", 1), ["界"]);
        assert_eq!(wrapped("", 5), [""]);
        assert_eq!(wrapped("a\n\nb\n", 5), ["a", "", "b"]);
        let text = "The quick  brown é fox jumps\nover 界界界界 the lazy dog's back";
        for width in 1..30 {
            let joined: String = wrapped(text, width).concat();
            assert_eq!(joined, text.replace('\n', ""), "width {width}");
        }
        let lines: Vec<usize> = wrap("aaaa\nb", 2).iter().map(|r| r.line).collect();
        assert_eq!(lines, [1, 1, 2]);
    }

    #[test]
    fn clip_counts_cells_not_chars() {
        assert_eq!(clip("a\tb\nc", 20), "a    b c");
        assert_eq!(clip("界界界", 5), "界界…");
        assert_eq!(clip("abcdef", 4), "abc…");
        assert_eq!(clip("abc", 0), "");
        assert_eq!(clip(&"é".repeat(5000), 3), "éé…");
    }

    #[test]
    fn query_terms_are_anded_across_fields_and_case_insensitive() {
        let q = Query::parse("  CARGO  Read ");
        assert!(q.matches(&["read", "src/cargo.toml"]));
        assert!(!q.matches(&["read", "src/main.rs"]));
        assert!(Query::parse(" \n").is_empty());
        assert_eq!(
            Query::parse("ab bc").find("abc x ab"),
            [0..3, 6..8],
            "overlapping terms merge"
        );
    }

    #[test]
    fn highlighting_splits_on_utf8_boundaries() {
        // `İ` lowercases to three bytes and must not shift the offsets behind it.
        let text = "İ É界é tail";
        let hits = Query::parse("é").find(&fold(text));
        let spans = highlight(text, 0..text.len(), &hits, Some(1), Style::default());
        let parts: Vec<&str> = spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(parts, ["İ ", "É", "界", "é", " tail"]);
        assert_ne!(spans[1].style, spans[3].style, "current match stands out");

        // A match crossing the window edge is clipped to the window.
        let spans = highlight("abcdef", 2..4, &[0..3, 3..6], None, Style::default());
        let parts: Vec<&str> = spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(parts, ["c", "d"]);
    }
}
