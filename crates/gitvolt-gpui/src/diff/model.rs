//! What a diff shows, with no window: both sides' lines, how they align, the words that changed in
//! them, and the rows each mode draws.

use super::textmate::Span;
use gpui::{Hsla, Rgba, SharedString};
use similar::{Algorithm, DiffOp, capture_diff_slices_deadline};
use std::collections::HashSet;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Monaco's `stopRenderingLineAfter`: what's past this in a line isn't drawn.
const MAX_LINE_CHARS: usize = 10_000;
/// Hunk mode's unchanged regions (`HUNK_REGIONS`, ui/src/diff/options.ts).
const CONTEXT_LINES: usize = 3;
const MIN_HIDDEN: usize = 3;
/// A change bigger than this gets no word-level marks: comparing it would take too long to help.
const MAX_WORD_DIFF_BYTES: usize = 64 * 1024;
const LINE_DIFF_LIMIT: Duration = Duration::from_secs(3);
const WORD_DIFF_LIMIT: Duration = Duration::from_millis(200);

/// One line as drawn: tabs expanded. Spans and marks are byte offsets into `text`.
#[derive(Clone)]
pub(crate) struct Line {
    pub(crate) text: SharedString,
    /// What a tab-free line can skip: (raw byte, display byte) where the mapping changes.
    tabs: Vec<(u32, u32)>,
    /// Where each tab's spaces start, for showing whitespace.
    pub(super) tab_starts: Vec<u32>,
    /// The words changed in this line.
    pub(super) marks: Vec<(u32, u32)>,
    /// A change that goes on past this line's end, from this column: Monaco tints on to the row's end. A line added or removed
    /// whole is one from its start.
    pub(super) to_end: Option<u32>,
    /// Indent guides, in tab stops; a blank line takes its neighbours'.
    pub(crate) guides: u16,
    /// The colours a swatch shows before (`swatch`): where each starts, and its value.
    pub(crate) swatches: Vec<(u32, Rgba)>,
}

impl Line {
    fn new(raw: &str) -> Self {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        let raw = match raw.char_indices().nth(MAX_LINE_CHARS) {
            Some((at, _)) => &raw[..at],
            None => raw,
        };
        let mut tabs = Vec::new();
        let mut tab_starts = Vec::new();
        let text = if raw.contains('\t') {
            let mut out = String::with_capacity(raw.len() + 16);
            let mut column = 0usize;
            for (i, c) in raw.char_indices() {
                if c == '\t' {
                    let width = crate::metrics::tab_size() - column % crate::metrics::tab_size();
                    tab_starts.push(out.len() as u32);
                    out.extend(std::iter::repeat_n(' ', width));
                    column += width;
                    tabs.push(((i + 1) as u32, out.len() as u32));
                } else {
                    out.push(c);
                    column += 1;
                }
            }
            out
        } else {
            raw.to_string()
        };
        let indent = text.bytes().take_while(|b| *b == b' ').count();
        let blank = indent == text.len();
        let swatches = crate::diff::swatch::swatches(&text);
        Self {
            text: text.into(),
            tabs,
            tab_starts,
            marks: Vec::new(),
            to_end: None,
            guides: if blank { u16::MAX } else { (indent / crate::metrics::tab_size()) as u16 },
            swatches,
        }
    }

    /// A byte of `text` → the raw line's: inside a tab's spaces, the tab.
    pub(crate) fn raw(&self, display: u32) -> u32 {
        let (mut r0, mut d0) = (0, 0);
        for &(r, d) in &self.tabs {
            if d > display {
                // Before this tab's spaces, one to one; inside them, the tab itself.
                return (r0 + (display - d0)).min(r - 1);
            }
            (r0, d0) = (r, d);
        }
        r0 + (display - d0)
    }

    /// A byte of the raw line → a byte of `text`.
    pub(crate) fn display(&self, raw: u32) -> u32 {
        let (mut from, mut to) = (0, 0);
        for &(r, d) in &self.tabs {
            if r > raw {
                break;
            }
            (from, to) = (r, d);
        }
        (to + (raw - from)).min(self.text.len() as u32)
    }
}

#[derive(Clone)]
pub(crate) struct Side {
    pub(crate) lines: Vec<Line>,
}

impl Side {
    pub(crate) fn new(text: Option<&str>) -> Self {
        let mut lines: Vec<Line> = text.map_or_else(Vec::new, |t| {
            let mut parts: Vec<&str> = t.split('\n').collect();
            if t.is_empty() {
                parts.clear();
            }
            parts.into_iter().map(Line::new).collect()
        });
        blank_guides(&mut lines, 0, 0);
        // Monaco stops at its limit, from the top.
        let mut left = crate::diff::swatch::LIMIT;
        for l in &mut lines {
            l.swatches.truncate(left);
            left -= l.swatches.len();
        }
        Self { lines }
    }

    /// Lines `from..to` swapped for `raw`'s, made anew, and the blank lines around them given their guides again: what
    /// `new` makes of the text with that change, without making the rest.
    pub(super) fn splice(&mut self, from: usize, to: usize, raw: &[&str]) {
        self.lines.splice(from..to, raw.iter().map(|l| Line::new(l)));
        let (mut start, mut stop) = (from, from + raw.len());
        while start > 0 && is_blank(&self.lines[start - 1]) {
            start -= 1;
        }
        while stop < self.lines.len() && is_blank(&self.lines[stop]) {
            stop += 1;
        }
        let lines = &mut self.lines;
        lines[start..stop].iter_mut().filter(|l| is_blank(l)).for_each(|l| l.guides = u16::MAX);
        let before = start.checked_sub(1).map_or(0, |i| lines[i].guides);
        let after = lines.get(stop).map_or(0, |l| l.guides);
        blank_guides(&mut lines[start..stop], before, after);
    }

    /// Colours of the raw text's lines from line `first` on, in display offsets.
    pub(crate) fn mapped_spans(&self, first: usize, highlighted: Vec<Vec<Span>>) -> Vec<Vec<Span>> {
        self.lines[first..]
            .iter()
            .zip(highlighted)
            .map(|(line, spans)| {
                spans
                    .into_iter()
                    .map(|s| Span { start: line.display(s.start), end: line.display(s.end), ..s })
                    .filter(|s| s.end > s.start)
                    .collect()
            })
            .collect()
    }

    pub(crate) fn len(&self) -> u32 {
        self.lines.len() as u32
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Hunk,
    Inline,
    Split,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RowKind {
    Same,
    Removed,
    Added,
    /// A split row of a change: its left is removed, its right added; either may be a filler.
    Change,
    /// An unchanged region folded away (hunk mode): `count` lines, region `region`.
    Hidden {
        count: u32,
        region: u32,
    },
    /// Hunk mode's header above hunk `hunk` of a WIP diff.
    HunkHeader {
        hunk: u32,
    },
    /// A review card's space among the lines: the card itself is laid over it (`forge::review::zones`).
    Zone {
        zone: u32,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Row {
    pub(crate) old: Option<u32>,
    pub(crate) new: Option<u32>,
    pub(crate) kind: RowKind,
}

fn is_blank(line: &Line) -> bool {
    line.text.bytes().all(|b| b == b' ')
}

/// A blank line's guides are the lesser of the lines around it, as Monaco's: a blank line's are `u16::MAX` until then.
/// `before` and `after`: the guides of the lines either side of `lines`, 0 at the text's ends.
fn blank_guides(lines: &mut [Line], before: u16, after: u16) {
    let mut last = before;
    for line in lines.iter_mut() {
        if line.guides == u16::MAX {
            line.guides = last;
        } else {
            last = line.guides;
        }
    }
    let mut next = after;
    for line in lines.iter_mut().rev() {
        if is_blank(line) {
            line.guides = line.guides.min(next);
        } else {
            next = line.guides;
        }
    }
}

/// What `mark_words` set for `ops`, cleared: the marks and tints of every changed line.
pub(super) fn clear_marks(ops: &[DiffOp], old: &mut Side, new: &mut Side) {
    for op in ops.iter().filter(|op| !matches!(op, DiffOp::Equal { .. })) {
        for line in old.lines[op.old_range()].iter_mut().chain(&mut new.lines[op.new_range()]) {
            line.marks.clear();
            line.to_end = None;
        }
    }
}

/// Compares lines by what's left without their ends' whitespace (`ignoreTrimWhitespace`). Borrowed: a big file's keystroke
/// copied every line of both sides here.
fn keys<'a>(side: &[&'a str], ignore_whitespace: bool) -> Vec<&'a str> {
    side.iter().map(|l| key_of(l, ignore_whitespace)).collect()
}

pub(super) fn split_lines(text: Option<&str>) -> Vec<&str> {
    match text {
        Some("") | None => Vec::new(),
        Some(t) => t.split('\n').collect(),
    }
}

/// How the lines line up: Monaco's way for a small file (`super::lines`, so the rows are the web's), past it Myers
/// between the lines found once on each side (`super::anchors`), with what a keystroke's line up starts from.
pub(super) fn line_ops_kept(
    old: &[&str],
    new: &[&str],
    ignore_whitespace: bool,
) -> (Vec<DiffOp>, Option<super::anchors::Anchors>) {
    let (a, b) = (keys(old, ignore_whitespace), keys(new, ignore_whitespace));
    if a.len() + b.len() < super::lines::DP_MAX_LINES {
        let raw_a: Vec<&str> = old.iter().map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
        let raw_b: Vec<&str> = new.iter().map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
        let ops =
            super::lines::monaco_ops(&super::lines::Sides { keys_a: &a, keys_b: &b, raw_a: &raw_a, raw_b: &raw_b });
        return (ops, None);
    }
    let (ops, anchors) = super::anchors::Anchors::build(&a, &b, Instant::now() + LINE_DIFF_LIMIT);
    (ops, Some(anchors))
}

#[cfg(test)]
pub(super) fn line_ops(old: &[&str], new: &[&str], ignore_whitespace: bool) -> Vec<DiffOp> {
    line_ops_kept(old, new, ignore_whitespace).0
}

/// A line's key, as `keys` makes it.
pub(super) fn key_of(line: &str, ignore_whitespace: bool) -> &str {
    if ignore_whitespace { line.trim() } else { line.strip_suffix('\r').unwrap_or(line) }
}

/// How long a keystroke's line up may take, as a whole build's.
pub(super) fn line_diff_deadline() -> Instant {
    Instant::now() + LINE_DIFF_LIMIT
}

/// The rows of two texts not aligned yet, as Monaco shows a file before its diff: line by line side by side in Split, the
/// new side's lines alone otherwise (the old side's, for a file that's gone).
pub(super) fn unaligned_rows(old: &Side, new: &Side, split: bool) -> Vec<Row> {
    let at = |side: &Side, i: u32| (i < side.len()).then_some(i);
    if split {
        return (0..old.len().max(new.len()))
            .map(|i| Row { old: at(old, i), new: at(new, i), kind: RowKind::Same })
            .collect();
    }
    if new.len() > 0 {
        (0..new.len()).map(|i| Row { old: None, new: Some(i), kind: RowKind::Same }).collect()
    } else {
        (0..old.len()).map(|i| Row { old: Some(i), new: None, kind: RowKind::Same }).collect()
    }
}

/// A word, or one character of anything else: what a change is marked in.
fn tokens(text: &str) -> Vec<(usize, &str)> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, c) in text.char_indices() {
        if c.is_alphanumeric() || c == '_' {
            start.get_or_insert(i);
        } else {
            if let Some(s) = start.take() {
                out.push((s, &text[s..i]));
            }
            out.push((i, &text[i..i + c.len_utf8()]));
        }
    }
    if let Some(s) = start {
        out.push((s, &text[s..]));
    }
    out
}

type Ranges = Vec<(usize, usize)>;

/// `getBoundaryScore`'s worth of the place between two characters: higher, a better place for a change to start or end.
fn boundary_score(text: &[u8], at: usize) -> u32 {
    let category = |b: Option<&u8>| match b {
        None => (0, 10),
        Some(b) if b.is_ascii_lowercase() => (1, 0),
        Some(b) if b.is_ascii_uppercase() => (2, 0),
        Some(b) if b.is_ascii_digit() => (3, 0),
        Some(b',' | b';') => (4, 30),
        Some(b' ' | b'\t') => (5, 3),
        Some(b'\n' | b'\r') => (6, 10),
        Some(_) => (7, 2),
    };
    let (before, after) = (category(at.checked_sub(1).and_then(|i| text.get(i))), category(text.get(at)));
    u32::from(before.0 != after.0) * 10 + before.1 + after.1
}

/// Monaco's `shiftSequenceDiffs`: a change on one side only can often lie a few characters earlier and mean the same (`rank or ` and
/// ` rank or`): it takes the best place, and the earliest of those.
fn shift_left(text: &str, (mut start, mut end): (usize, usize)) -> (usize, usize) {
    let bytes = text.as_bytes();
    let (mut best, mut best_score) = ((start, end), boundary_score(bytes, start) + boundary_score(bytes, end));
    while start > 0 && end > start && bytes[start - 1] == bytes[end - 1] && bytes[start - 1].is_ascii() {
        start -= 1;
        end -= 1;
        let score = boundary_score(bytes, start) + boundary_score(bytes, end);
        if score >= best_score {
            (best, best_score) = ((start, end), score);
        }
    }
    best
}

/// The byte ranges that differ between `old` and `new`, on each side.
fn word_changes(old: &str, new: &str) -> (Ranges, Ranges) {
    if old.len() + new.len() > MAX_WORD_DIFF_BYTES {
        return (Vec::new(), Vec::new());
    }
    let (a, b) = (tokens(old), tokens(new));
    let (ta, tb): (Vec<&str>, Vec<&str>) = (a.iter().map(|t| t.1).collect(), b.iter().map(|t| t.1).collect());
    let range = |list: &[(usize, &str)], total: usize, from: usize, to: usize| {
        let start = list.get(from).map_or(total, |t| t.0);
        let end = list.get(to).map_or(total, |t| t.0);
        (start, end)
    };
    let (mut left, mut right): (Ranges, Ranges) = (Vec::new(), Vec::new());
    let push = |list: &mut Vec<(usize, usize)>, r: (usize, usize)| {
        if r.1 > r.0 {
            match list.last_mut() {
                Some(l) if l.1 == r.0 => l.1 = r.1,
                _ => list.push(r),
            }
        }
    };
    for op in capture_diff_slices_deadline(Algorithm::Myers, &ta, &tb, Some(Instant::now() + WORD_DIFF_LIMIT)) {
        match op {
            DiffOp::Equal { .. } => {}
            DiffOp::Delete { old_index, old_len, .. } => {
                push(&mut left, shift_left(old, range(&a, old.len(), old_index, old_index + old_len)))
            }
            DiffOp::Insert { new_index, new_len, .. } => {
                push(&mut right, shift_left(new, range(&b, new.len(), new_index, new_index + new_len)))
            }
            DiffOp::Replace { old_index, old_len, new_index, new_len } => {
                push(&mut left, range(&a, old.len(), old_index, old_index + old_len));
                push(&mut right, range(&b, new.len(), new_index, new_index + new_len));
            }
        }
    }
    (left, right)
}

/// The word marks of every replaced block: line by line when its sides have as many lines,
/// else over the whole block's text. A block with lines on one side only is changed whole.
pub(super) fn mark_words(ops: &[DiffOp], old_raw: &[&str], new_raw: &[&str], old: &mut Side, new: &mut Side) {
    mark_words_from(ops, old_raw, new_raw, 0, old, new);
}

/// `mark_words`, `new_raw` being the new side's lines from line `new_at` on.
pub(super) fn mark_words_from(
    ops: &[DiffOp],
    old_raw: &[&str],
    new_raw: &[&str],
    new_at: usize,
    old: &mut Side,
    new: &mut Side,
) {
    let new_raw = |i: usize| new_raw[i - new_at];
    for op in ops {
        match *op {
            DiffOp::Delete { old_index, old_len, .. } => {
                old.lines[old_index..old_index + old_len].iter_mut().for_each(|l| l.to_end = Some(0))
            }
            DiffOp::Insert { new_index, new_len, .. } => {
                new.lines[new_index..new_index + new_len].iter_mut().for_each(|l| l.to_end = Some(0))
            }
            _ => {}
        }
        let DiffOp::Replace { old_index, old_len, new_index, new_len } = *op else { continue };
        if old_len == new_len {
            for i in 0..old_len {
                let (l, r) = word_changes(strip(old_raw[old_index + i]), strip(new_raw(new_index + i)));
                old.lines[old_index + i].marks = display_marks(&old.lines[old_index + i], &l);
                new.lines[new_index + i].marks = display_marks(&new.lines[new_index + i], &r);
            }
        } else if let Some(pairs) = align_lines(
            &old_raw[old_index..old_index + old_len],
            &(new_index..new_index + new_len).map(new_raw).collect::<Vec<_>>(),
        ) {
            old.lines[old_index..old_index + old_len].iter_mut().for_each(|l| l.to_end = Some(0));
            new.lines[new_index..new_index + new_len].iter_mut().for_each(|l| l.to_end = Some(0));
            for (o, n) in pairs {
                let (o, n) = (old_index + o, new_index + n);
                let (l, r) = word_changes(strip(old_raw[o]), strip(new_raw(n)));
                old.lines[o].to_end = None;
                new.lines[n].to_end = None;
                old.lines[o].marks = display_marks(&old.lines[o], &l);
                new.lines[n].marks = display_marks(&new.lines[n], &r);
            }
        } else {
            let (a, b) = (
                old_raw[old_index..old_index + old_len].iter().map(|l| strip(l)).collect::<Vec<_>>().join("\n"),
                (new_index..new_index + new_len).map(|i| strip(new_raw(i))).collect::<Vec<_>>().join("\n"),
            );
            let (l, r) = word_changes(&a, &b);
            spread_marks(&a, &l, old, old_index);
            spread_marks(&b, &r, new, new_index);
        }
    }
}

/// A block of unequal sides, line to line by the words they share: what Monaco's inner changes come to, a line with a partner marked
/// in its words and the rest changed whole. Equally good, the later lines pair. `None`: too big a block to compare.
fn align_lines(old: &[&str], new: &[&str]) -> Option<Vec<(usize, usize)>> {
    const MAX_CELLS: usize = 2500;
    let bytes: usize = old.iter().chain(new).map(|l| l.len()).sum();
    if old.len() * new.len() > MAX_CELLS || bytes > MAX_WORD_DIFF_BYTES {
        return None;
    }
    let words = |line: &&str| -> Vec<String> {
        let mut list: Vec<String> =
            tokens(strip(line)).into_iter().map(|t| t.1.to_string()).filter(|t| !t.trim().is_empty()).collect();
        list.sort_unstable();
        list
    };
    let (a, b): (Vec<_>, Vec<_>) = (old.iter().map(words).collect(), new.iter().map(words).collect());
    let shared = |x: &[String], y: &[String]| {
        let (mut i, mut j, mut n) = (0, 0, 0u32);
        while i < x.len() && j < y.len() {
            match x[i].cmp(&y[j]) {
                std::cmp::Ordering::Less => i += 1,
                std::cmp::Ordering::Greater => j += 1,
                std::cmp::Ordering::Equal => {
                    (i, j, n) = (i + 1, j + 1, n + 1);
                }
            }
        }
        n
    };
    let mut best = vec![vec![0u32; b.len() + 1]; a.len() + 1];
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let score = shared(&a[i - 1], &b[j - 1]);
            let pair = if score > 0 { best[i - 1][j - 1] + score } else { 0 };
            best[i][j] = pair.max(best[i - 1][j]).max(best[i][j - 1]);
        }
    }
    let (mut i, mut j, mut pairs) = (a.len(), b.len(), Vec::new());
    while i > 0 && j > 0 {
        let score = shared(&a[i - 1], &b[j - 1]);
        if score > 0 && best[i][j] == best[i - 1][j - 1] + score {
            pairs.push((i - 1, j - 1));
            (i, j) = (i - 1, j - 1);
        } else if best[i][j] == best[i][j - 1] {
            j -= 1;
        } else {
            i -= 1;
        }
    }
    Some(pairs)
}

fn strip(line: &str) -> &str {
    line.strip_suffix('\r').unwrap_or(line)
}

fn display_marks(line: &Line, marks: &[(usize, usize)]) -> Vec<(u32, u32)> {
    marks.iter().map(|m| (line.display(m.0 as u32), line.display(m.1 as u32))).filter(|m| m.1 > m.0).collect()
}

/// Marks in a block's joined text → the marks of the lines they fall in.
fn spread_marks(joined: &str, marks: &[(usize, usize)], side: &mut Side, first: usize) {
    let mut start = 0;
    for (n, text) in joined.split('\n').enumerate() {
        let end = start + text.len();
        let line = &mut side.lines[first + n];
        // What goes on past the line's end is `to_end`'s, not a mark over it too.
        let on = |m: &&(usize, usize)| m.0 <= end && m.1 > end;
        let here: Vec<(usize, usize)> = marks
            .iter()
            .filter(|m| m.0 < end && m.1 > start && !on(m))
            .map(|m| (m.0.max(start) - start, m.1.min(end) - start))
            .collect();
        line.marks = display_marks(line, &here);
        line.to_end = marks.iter().find(|m| on(m)).map(|m| line.display((m.0.max(start) - start) as u32));
        start = end + 1;
    }
}

/// The rows of `mode`. `expanded`: the hunk mode regions the user opened.
pub(super) fn rows(ops: &[DiffOp], mode: Mode, expanded: &HashSet<u32>) -> Vec<Row> {
    let mut out = Vec::new();
    let same = |out: &mut Vec<Row>, o: usize, n: usize, len: usize| {
        for i in 0..len {
            out.push(Row { old: Some((o + i) as u32), new: Some((n + i) as u32), kind: RowKind::Same });
        }
    };
    let last = ops.len().saturating_sub(1);
    for (i, op) in ops.iter().enumerate() {
        match *op {
            DiffOp::Equal { old_index, new_index, len } => {
                let head = if i == 0 { 0 } else { CONTEXT_LINES };
                let tail = if i == last { 0 } else { CONTEXT_LINES };
                if mode == Mode::Hunk && !expanded.contains(&(i as u32)) && len >= head + tail + MIN_HIDDEN {
                    same(&mut out, old_index, new_index, head);
                    out.push(Row {
                        old: Some((old_index + head) as u32),
                        new: Some((new_index + head) as u32),
                        kind: RowKind::Hidden { count: (len - head - tail) as u32, region: i as u32 },
                    });
                    same(&mut out, old_index + len - tail, new_index + len - tail, tail);
                } else {
                    same(&mut out, old_index, new_index, len);
                }
            }
            DiffOp::Delete { old_index, old_len, .. } => {
                for k in 0..old_len {
                    out.push(Row {
                        old: Some((old_index + k) as u32),
                        new: None,
                        kind: if mode == Mode::Split { RowKind::Change } else { RowKind::Removed },
                    });
                }
            }
            DiffOp::Insert { new_index, new_len, .. } => {
                for k in 0..new_len {
                    out.push(Row {
                        old: None,
                        new: Some((new_index + k) as u32),
                        kind: if mode == Mode::Split { RowKind::Change } else { RowKind::Added },
                    });
                }
            }
            DiffOp::Replace { old_index, old_len, new_index, new_len } => {
                if mode == Mode::Split {
                    for k in 0..old_len.max(new_len) {
                        out.push(Row {
                            old: (k < old_len).then_some((old_index + k) as u32),
                            new: (k < new_len).then_some((new_index + k) as u32),
                            kind: RowKind::Change,
                        });
                    }
                } else {
                    for k in 0..old_len {
                        out.push(Row { old: Some((old_index + k) as u32), new: None, kind: RowKind::Removed });
                    }
                    for k in 0..new_len {
                        out.push(Row { old: None, new: Some((new_index + k) as u32), kind: RowKind::Added });
                    }
                }
            }
        }
    }
    out
}

/// File View's rows: the new side alone (or the old one, for a deleted file), without the lines
/// inside a folded range. `ends`: `fold_ends` of that side.
pub(super) fn file_rows(new: &Side, old: &Side, folded: &HashSet<u32>, ends: &[Option<u32>]) -> Vec<Row> {
    let side_new = new.len() > 0;
    let count = if side_new { new.len() } else { old.len() };
    let mut out = Vec::with_capacity(count as usize);
    let mut i = 0;
    while i < count {
        out.push(if side_new {
            Row { old: None, new: Some(i), kind: RowKind::Same }
        } else {
            Row { old: Some(i), new: None, kind: RowKind::Same }
        });
        i = match ends.get(i as usize).copied().flatten().filter(|_| folded.contains(&i)) {
            Some(end) => end + 1,
            None => i + 1,
        };
    }
    out
}

/// Where each line's fold ends, by indentation (Monaco's without a language service): a line opens
/// one when the next text is indented deeper, and it runs to the last line deeper than it.
pub(super) fn fold_ends(side: &Side) -> Vec<Option<u32>> {
    let mut ends = vec![None; side.lines.len()];
    let mut below: Vec<(usize, u32)> = Vec::new();
    for (i, line) in side.lines.iter().enumerate().rev() {
        let text = line.text.as_ref();
        let indent = text.bytes().take_while(|b| *b == b' ').count();
        if indent == text.len() {
            continue;
        }
        let mut end = None;
        while below.last().is_some_and(|b| b.0 > indent) {
            let (_, last) = below.pop().expect("checked");
            end = Some(end.map_or(last, |e: u32| e.max(last)));
        }
        ends[i] = end;
        below.push((indent, end.unwrap_or(i as u32)));
    }
    ends
}

/// Where `text` breaks to fit `columns`, as Monaco's simple wrapping: after a space or closing
/// punctuation or before an opening one where it can, anywhere else when it must. The bytes each
/// continuation starts at; `indent` columns of them are taken by its indentation.
pub(super) fn wrap_points(text: &str, columns: usize, indent: usize) -> Vec<u32> {
    let mut out = Vec::new();
    if columns == 0 {
        return out;
    }
    let (mut width, mut line_start, mut opportunity) = (0usize, 0usize, None);
    let mut room = columns;
    for (i, c) in text.char_indices() {
        let w = if u32::from(c) >= 0x1100 { 2 } else { 1 };
        if "([{".contains(c) && i > line_start {
            opportunity = Some(i);
        }
        if width + w > room && i > line_start {
            let at = opportunity.filter(|o| *o > line_start).unwrap_or(i);
            out.push(at as u32);
            line_start = at;
            width = text[at..i].chars().map(|c| if u32::from(c) >= 0x1100 { 2 } else { 1 }).sum();
            opportunity = None;
            room = columns.saturating_sub(indent).max(1);
        }
        width += w;
        if i >= indent && " \t})]?|/&.,;".contains(c) {
            opportunity = Some(i + c.len_utf8());
        }
    }
    out
}

fn is_change(kind: RowKind) -> bool {
    matches!(kind, RowKind::Removed | RowKind::Added | RowKind::Change)
}

/// Where each block of changed rows starts: what F7 steps through.
pub(super) fn change_starts(rows: &[Row]) -> Vec<usize> {
    let mut out = Vec::new();
    let mut in_change = false;
    for (i, r) in rows.iter().enumerate() {
        let c = is_change(r.kind);
        if c && !in_change {
            out.push(i);
        }
        in_change = c;
    }
    out
}

/// A viewport's slider on a strip (`mdRuler.ts`'s `Slider`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Slider {
    pub(crate) top: f32,
    pub(crate) height: f32,
    ratio: f32,
}

/// `sliderOf`, Monaco's `ScrollbarState`: proportional, at least 20 px; `None` when nothing scrolls.
pub(crate) fn slider_of(visible: f32, content: f32, scroll: f32, strip: f32) -> Option<Slider> {
    if content <= visible || content <= 0. {
        return None;
    }
    let height = (visible * strip / content).floor().max(20.).round();
    let ratio = (strip - height) / (content - visible);
    Some(Slider { top: (scroll * ratio).round(), height, ratio })
}

/// The scroll that puts the slider's point `at` (a share of its height) on `y` (web: `scrollTopAt`).
pub(crate) fn scroll_top_at(y: f32, visible: f32, content: f32, strip: f32, at: f32) -> f32 {
    match slider_of(visible, content, 0., strip) {
        Some(s) if s.ratio > 0. => ((y - s.height * at) / s.ratio).clamp(0., content - visible),
        _ => 0.,
    }
}

/// `MinimapLayout.create` for a proportional map at a pixel ratio of 1: a slider of the view's lines at the map's line height,
/// moving from the top to the map's last place as the view goes from the file's start to its end.
pub(super) fn minimap_slider(
    scroll: f32,
    line_h: f32,
    map_line: f32,
    strip: f32,
    visible: f32,
    content: f32,
) -> Slider {
    let lines = visible / line_h;
    let height = (lines * map_line).floor();
    // Scrolling past the last line: the map shows the file's lines and the view's, less the one that stays.
    let file_lines = (content - (visible - line_h).max(0.)) / line_h;
    let extra = (lines - 1.).max(0.);
    let furthest = if extra > 0. {
        (file_lines + extra - lines - 1.) * map_line
    } else {
        (file_lines * map_line - height).max(0.)
    };
    let room = furthest.min(strip - height).max(0.);
    let ratio = if content > visible { room / (content - visible) } else { 0. };
    Slider { top: scroll * ratio, height, ratio }
}

/// What a press at `y` holds: the slider's point it's on, which then stays under the pointer (the view doesn't move), or off
/// the slider its middle, which centres the view there (`sliderPointAt`, and Monaco's scrollbar).
pub(crate) fn slider_grab(y: f32, visible: f32, content: f32, scroll: f32, strip: f32) -> f32 {
    let Some(s) = slider_of(visible, content, scroll, strip) else { return 0.5 };
    let exact = scroll * s.ratio;
    if y >= exact && y < exact + s.height && s.height > 0. { (y - exact) / s.height } else { 0.5 }
}

/// The scroll that keeps the slider's point `at` on `y`.
pub(super) fn scroll_held(s: &Slider, y: f32, at: f32, max: f32) -> f32 {
    if s.ratio > 0. { ((y - s.height * at) / s.ratio).clamp(0., max) } else { 0. }
}

/// `markRects`' rows on the strip: at least 2 px, centred on the change and kept on the strip: (top, height).
pub(crate) fn mark_span(top: f32, height: f32, ratio: f32, strip: f32) -> (f32, f32) {
    let (y1, y2) = ((top * ratio).floor(), ((top + height) * ratio).floor());
    let centre = (y1 + y2) / 2.;
    let half = (y2 - centre).max(1.);
    (centre.min(strip - half).max(half) - half, 2. * half)
}

/// The first and last line of each side (old, new) that `rows` show.
pub(super) fn line_spans<'a>(rows: impl Iterator<Item = &'a Row>) -> [Option<(u32, u32)>; 2] {
    let mut out = [None; 2];
    for r in rows {
        for (span, n) in out.iter_mut().zip([r.old, r.new]) {
            if let Some(n) = n {
                *span = Some(span.map_or((n, n), |(a, b): (u32, u32)| (a.min(n), b.max(n))));
            }
        }
    }
    out
}

/// A stretch of one of a ruler's lanes, in the colour of the marks over it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct RulerPiece {
    pub(crate) lane: usize,
    pub(crate) top: f32,
    pub(crate) height: f32,
    pub(crate) colour: Hsla,
}

/// A ruler as drawn, a piece at a time: `marks` are (lane, top, height, colour), in the order a quad each would be drawn. Each
/// lane is cut where any of its marks starts or ends, each piece the colours over it laid in that order, pieces of one
/// colour that meet joined. A quad a piece draws what a quad a mark did: a big file's thousands of marks fall into the strip's
/// few hundred pixels.
pub(crate) fn ruler_pieces(marks: &[(usize, f32, f32, Hsla)]) -> Vec<RulerPiece> {
    let mut lanes: Vec<usize> = marks.iter().map(|m| m.0).collect();
    lanes.sort_unstable();
    lanes.dedup();
    let mut out = Vec::new();
    for lane in lanes {
        // (y, starts?, which mark); the marks over a piece, in their order.
        let mut edges: Vec<(f32, bool, usize)> = Vec::new();
        for (i, &(_, top, h, _)) in marks.iter().enumerate().filter(|m| m.1.0 == lane) {
            edges.extend([(top, true, i), (top + h, false, i)]);
        }
        edges.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut over: Vec<usize> = Vec::new();
        // (top, end, colour), the ends exact so pieces that meet are seen to.
        let mut pieces: Vec<(f32, f32, Hsla)> = Vec::new();
        let mut i = 0;
        while i < edges.len() {
            let at = edges[i].0;
            while i < edges.len() && edges[i].0 == at {
                let (_, starts, m) = edges[i];
                match over.binary_search(&m) {
                    Err(k) if starts => over.insert(k, m),
                    Ok(k) if !starts => {
                        over.remove(k);
                    }
                    _ => {}
                }
                i += 1;
            }
            let Some(&(next, ..)) = edges.get(i) else { break };
            if over.is_empty() {
                continue;
            }
            let colour = laid_over(over.iter().map(|&m| marks[m].3));
            match pieces.last_mut() {
                Some((_, end, c)) if *c == colour && *end == at => *end = next,
                _ => pieces.push((at, next, colour)),
            }
        }
        out.extend(pieces.into_iter().map(|(top, end, colour)| RulerPiece { lane, top, height: end - top, colour }));
    }
    out
}

/// One colour for `colours` drawn one over the next. The window's surface isn't an sRGB one, so the GPU blends the sRGB values
/// as they are: so does this. One colour `n` times over is itself at `1 - (1 - a)^n`.
fn laid_over(colours: impl Iterator<Item = Hsla>) -> Hsla {
    let (mut first, mut same) = (None::<Hsla>, true);
    let (mut r, mut g, mut b, mut a) = (0f32, 0f32, 0f32, 0f32);
    for c in colours {
        let first = *first.get_or_insert(c);
        same &= Hsla { a: first.a, ..c } == first;
        let rgb = Rgba::from(c);
        (r, g, b) = (rgb.r * c.a + r * (1. - c.a), rgb.g * c.a + g * (1. - c.a), rgb.b * c.a + b * (1. - c.a));
        a = c.a + a * (1. - c.a);
    }
    match first {
        None => Hsla::transparent_black(),
        Some(f) if same => Hsla { a, ..f },
        Some(_) => Hsla::from(Rgba { r: r / a, g: g / a, b: b / a, a }),
    }
}

/// An `Rc` that's the same only as itself, for a cache's key: it holds what it points at, so the address isn't reused.
#[derive(Clone)]
pub(crate) struct Same<T>(pub(crate) Rc<T>);

impl<T> PartialEq for Same<T> {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

/// A ruler's pieces and what they were worked out from (its marks, the strip's height, the colours): a big file's marks are
/// too many to go through every frame.
pub(crate) struct RulerCache<K> {
    key: Option<K>,
    pieces: Rc<Vec<RulerPiece>>,
}

impl<K> Default for RulerCache<K> {
    fn default() -> Self {
        Self { key: None, pieces: Rc::default() }
    }
}

impl<K: PartialEq> RulerCache<K> {
    /// The pieces for `key`, from `marks` (`ruler_pieces`') when it isn't the last one.
    pub(crate) fn pieces(
        &mut self,
        key: K,
        marks: impl FnOnce() -> Vec<(usize, f32, f32, Hsla)>,
    ) -> Rc<Vec<RulerPiece>> {
        if self.key.as_ref() != Some(&key) {
            self.pieces = Rc::new(ruler_pieces(&marks()));
            self.key = Some(key);
        }
        self.pieces.clone()
    }
}

/// The overview ruler's blocks: (first row, rows, removed?), runs of one colour.
pub(super) fn ruler_marks(rows: &[Row]) -> Vec<(usize, usize, bool)> {
    let mut out: Vec<(usize, usize, bool)> = Vec::new();
    let mut add = |i: usize, removed: bool| match out.iter_mut().rev().find(|m| m.2 == removed) {
        Some(m) if m.0 + m.1 == i => m.1 += 1,
        _ => out.push((i, 1, removed)),
    };
    for (i, r) in rows.iter().enumerate() {
        match r.kind {
            RowKind::Removed => add(i, true),
            RowKind::Added => add(i, false),
            RowKind::Change => {
                if r.old.is_some() {
                    add(i, true);
                }
                if r.new.is_some() {
                    add(i, false);
                }
            }
            RowKind::Same | RowKind::Hidden { .. } | RowKind::HunkHeader { .. } | RowKind::Zone { .. } => {}
        }
    }
    out
}

/// Where in `text`, within `from..to`, a space's dot goes, and a tab's arrow. `mode` 1 is Monaco's
/// `boundary`: single spaces between words stay plain (web: `renderWhitespace`).
pub(super) fn whitespace_marks(
    text: &str,
    tab_starts: &[u32],
    from: usize,
    to: usize,
    mode: u8,
    tab: usize,
) -> (Vec<usize>, Vec<usize>) {
    let b = text.as_bytes();
    let in_tab = |i: usize| tab_starts.iter().any(|s| (*s as usize) <= i && i < *s as usize + tab);
    let mut dots = Vec::new();
    for i in from..to.min(b.len()) {
        if b[i] != b' ' || in_tab(i) {
            continue;
        }
        let single = i > 0 && i + 1 < b.len() && b[i - 1] != b' ' && b[i + 1] != b' ';
        if mode == 2 || !single {
            dots.push(i);
        }
    }
    (dots, tab_starts.iter().map(|s| *s as usize).filter(|s| *s >= from && *s < to).collect())
}

#[cfg(test)]
mod tests;
