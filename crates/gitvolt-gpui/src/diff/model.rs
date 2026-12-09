//! What a diff shows, with no window: both sides' lines, how they align, the words that changed in
//! them, and the rows each mode draws.

use super::kept::Kept;
use super::lines::{LineChange, Lines, SeqDiff, Span as Run, TextRange};
use super::textmate::Span;
use crate::metrics::Whitespace;
use gpui::{Hsla, Rgba, SharedString};
use similar::DiffOp;
use std::collections::HashSet;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Monaco's `stopRenderingLineAfter`: what's past this in a line, in UTF-16 units as JS counts, isn't drawn.
const MAX_LINE_UNITS: usize = 10_000;
/// Hunk mode's unchanged regions (`HUNK_REGIONS`, ui/src/diff/options.ts).
const CONTEXT_LINES: usize = 3;
const MIN_HIDDEN: usize = 3;
/// How long a line diff may take before the whole text is one change. A test build's is long enough that a loaded machine
/// never reaches it, so a test comparing two builds of one diff never sees one give up and the other not.
const LINE_DIFF_LIMIT: Duration = Duration::from_secs(if cfg!(test) { 60 } else { 3 });

/// `i` within `s` and on a character boundary: the boundary at or before it.
pub(crate) fn floor_boundary(s: &str, i: usize) -> usize {
    let mut i = i.min(s.len());
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// One line as drawn: tabs expanded. Spans and marks are byte offsets into `text`.
#[derive(Clone)]
pub(crate) struct Line {
    pub(crate) text: SharedString,
    /// What a tab-free line can skip: (raw byte, display byte) where the mapping changes.
    tabs: Vec<(u32, u32)>,
    /// Each tab's spaces, from..to: a tab is one character, so the caret is never inside them (`snap`), and its arrow
    /// spans them.
    pub(super) tab_spans: Vec<(u32, u32)>,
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

/// Its shown text, as the caret's moves read it (`diff::motion::Text`).
impl AsRef<str> for Line {
    fn as_ref(&self) -> &str {
        &self.text
    }
}

impl Line {
    fn new(raw: &str) -> Self {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        let mut units = 0;
        let raw = match raw.char_indices().find(|(_, c)| {
            units += c.len_utf16();
            units > MAX_LINE_UNITS
        }) {
            Some((at, _)) => &raw[..at],
            None => raw,
        };
        let mut tabs = Vec::new();
        let mut tab_spans = Vec::new();
        let text = if raw.contains('\t') {
            let mut out = String::with_capacity(raw.len() + 16);
            let mut column = 0usize;
            for (i, c) in raw.char_indices() {
                if c == '\t' {
                    let width = crate::metrics::tab_size() - column % crate::metrics::tab_size();
                    let start = out.len() as u32;
                    out.extend(std::iter::repeat_n(' ', width));
                    column += width;
                    tab_spans.push((start, out.len() as u32));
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
            tab_spans,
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

    /// The file's own text of display bytes `from..to`: each tab's spaces a tab again, as copying gives it; a tab
    /// whose spaces it starts or ends inside too, as Monaco's caret is never inside one.
    pub(crate) fn raw_text(&self, from: usize, to: usize) -> String {
        let len = self.text.len();
        // On character boundaries whatever it's asked: a selection kept across a rebuild can land inside one.
        let (from, to) = (floor_boundary(&self.text, from), floor_boundary(&self.text, to));
        let (from, to) = (from.min(len), to.min(len).max(from.min(len)));
        if from == to {
            return String::new();
        }
        let mut out = String::with_capacity(to - from);
        let mut at = from;
        for &(start, end) in &self.tab_spans {
            let (start, end) = (start as usize, end as usize);
            if end <= at {
                continue;
            }
            if start >= to {
                break;
            }
            out.push_str(&self.text[at..start.max(at)]);
            out.push('\t');
            at = end.min(to).max(at);
        }
        out.push_str(&self.text[at.min(to)..to]);
        out
    }

    /// `byte`, out of a tab's spaces onto one of its edges, as Monaco's caret: `Some(true)` its end, `Some(false)` its
    /// start, `None` the nearer (a tie its start, as `columnFromVisibleColumn`).
    pub(crate) fn snap(&self, byte: usize, toward: Option<bool>) -> usize {
        let k = self.tab_spans.partition_point(|&(_, end)| end as usize <= byte);
        match self.tab_spans.get(k).map(|&(s, e)| (s as usize, e as usize)) {
            Some((start, end)) if start < byte => match toward {
                Some(true) => end,
                Some(false) => start,
                None if byte - start <= end - byte => start,
                None => end,
            },
            _ => byte,
        }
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

/// What `mark_changes` set for `changes`, cleared.
pub(super) fn clear_changes(changes: &[LineChange], old: &mut Side, new: &mut Side) {
    for c in changes {
        for line in old.lines[c.old.clone()].iter_mut().chain(&mut new.lines[c.new.clone()]) {
            line.marks.clear();
            line.to_end = None;
        }
    }
}

pub(super) fn split_lines(text: Option<&str>) -> Vec<&str> {
    match text {
        Some("") | None => Vec::new(),
        Some(t) => t.split('\n').collect(),
    }
}

/// What changed, Monaco's way (`super::lines`), so the rows and marks are the web's; a long file's kept piece by piece for
/// the next keystroke's (`super::kept`).
pub(super) fn line_diff(old: &[&str], new: &[&str], ignore_whitespace: bool) -> (Vec<LineChange>, Option<Kept>) {
    let (a, b): (Vec<&str>, Vec<&str>) =
        (old.iter().map(|l| strip(l)).collect(), new.iter().map(|l| strip(l)).collect());
    let deadline = Instant::now() + LINE_DIFF_LIMIT;
    if a.len() + b.len() < super::lines::DP_MAX_LINES {
        return (super::lines::diff(&a, &b, ignore_whitespace, deadline), None);
    }
    Kept::build(&a, &b, ignore_whitespace, deadline)
}

/// The changes as ops, with the equal runs between them.
pub(super) fn change_ops(changes: &[LineChange], n: usize, m: usize) -> Vec<DiffOp> {
    let diffs: Vec<SeqDiff> = changes
        .iter()
        .map(|c| SeqDiff::new(Run::new(c.old.start, c.old.end), Run::new(c.new.start, c.new.end)))
        .collect();
    super::anchors::ops_of(&diffs, n, m)
}

#[cfg(test)]
pub(super) fn line_ops(old: &[&str], new: &[&str], ignore_whitespace: bool) -> Vec<DiffOp> {
    change_ops(&line_diff(old, new, ignore_whitespace).0, old.len(), new.len())
}

/// How long a keystroke's diff may take, as a whole build's.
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

pub(super) fn strip(line: &str) -> &str {
    line.strip_suffix('\r').unwrap_or(line)
}

/// The byte of `text` at UTF-16 column `col`.
fn byte_at(text: &str, col: usize) -> usize {
    if text.is_ascii() {
        return col.min(text.len());
    }
    let mut units = 0;
    for (i, c) in text.char_indices() {
        if units >= col {
            return i;
        }
        units += c.len_utf16();
    }
    text.len()
}

/// The marks of `changes`, as Monaco decorates them: a change with lines on one side only tints them whole; any other
/// marks its runs of changed characters that start in its lines, on to the row's end where one goes on past a line's.
pub(super) fn mark_changes(
    changes: &[LineChange],
    old_raw: &dyn Lines,
    new_raw: &dyn Lines,
    old: &mut Side,
    new: &mut Side,
) {
    for c in changes {
        if c.old.is_empty() || c.new.is_empty() {
            for line in old.lines[c.old.clone()].iter_mut().chain(&mut new.lines[c.new.clone()]) {
                line.to_end = Some(0);
            }
            continue;
        }
        for i in &c.inner {
            if c.old.contains(&(i.old.start.line - 1)) {
                mark_range(old, old_raw, i.old);
            }
            if c.new.contains(&(i.new.start.line - 1)) {
                mark_range(new, new_raw, i.new);
            }
        }
    }
}

fn mark_range(side: &mut Side, raw: &dyn Lines, r: TextRange) {
    for n in r.start.line..=r.end.line.min(side.lines.len()) {
        let text = raw.line(n - 1);
        let text = strip(&text);
        let from = if n == r.start.line { byte_at(text, r.start.col - 1) } else { 0 };
        let line = &mut side.lines[n - 1];
        let from = line.display(from as u32);
        if n < r.end.line {
            line.to_end = Some(line.to_end.map_or(from, |t| t.min(from)));
            continue;
        }
        let to = line.display(byte_at(text, r.end.col - 1) as u32);
        if to > from {
            match line.marks.last_mut() {
                Some(m) if m.1 >= from => m.1 = m.1.max(to),
                _ => line.marks.push((from, to)),
            }
        }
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
/// one when the next text is indented deeper, and it runs to the last line deeper than it; a tab
/// goes on to the next multiple of `tab` columns. A block whose `{` stands on a line of its own (PSR-12's
/// classes and functions, Allman's C and C#) is folded from the line above that declares it instead:
/// that's the line sticky scroll pins, and where the fold's arrow sits (the web's `foldEnds`).
pub(super) fn fold_ends(side: &Side, tab: usize) -> Vec<Option<u32>> {
    let indents: Vec<Option<usize>> = side.lines.iter().map(|l| indent_of(&l.text, tab)).collect();
    let mut ends = vec![None; indents.len()];
    let mut below: Vec<(usize, u32)> = Vec::new();
    for (i, indent) in indents.iter().enumerate().rev() {
        let Some(indent) = *indent else { continue };
        let mut end = None;
        while below.last().is_some_and(|b| b.0 > indent) {
            let (_, last) = below.pop().expect("checked");
            end = Some(end.map_or(last, |e: u32| e.max(last)));
        }
        ends[i] = end;
        below.push((indent, end.unwrap_or(i as u32)));
    }
    for b in 0..ends.len() {
        if ends[b].is_some()
            && opens_alone(&side.lines[b].text)
            && let Some(p) = declaration_above(b, &indents, side)
        {
            ends[p] = ends[b].take();
        }
    }
    ends
}

/// The folds open at each line, for sticky scroll, read once from `fold_ends` instead of from the top each frame.
#[derive(Debug, Default)]
pub(crate) struct Scopes {
    /// The latest fold begun above each line that its own line didn't end, else `NONE`.
    at: Vec<u32>,
    /// The fold that was open, the same way, when each fold began.
    up: Vec<u32>,
}

const NONE: u32 = u32::MAX;

impl Scopes {
    pub(super) fn of(ends: &[Option<u32>]) -> Self {
        let (mut at, mut up) = (vec![NONE; ends.len()], vec![NONE; ends.len()]);
        let mut open: Vec<u32> = Vec::new();
        for (i, end) in ends.iter().enumerate() {
            // A fold below another one's end is still open under it when they don't nest: `around` checks each.
            while open.last().is_some_and(|o| ends[*o as usize].is_none_or(|e| e as usize <= i)) {
                open.pop();
            }
            at[i] = open.last().copied().unwrap_or(NONE);
            if end.is_some() {
                up[i] = at[i];
                open.push(i as u32);
            }
        }
        Self { at, up }
    }

    pub(super) fn len(&self) -> usize {
        self.at.len()
    }

    /// The lines above `n` whose folds run past it, top first: `(0..n).filter(|i| ends[i] > n)`.
    pub(super) fn around(&self, ends: &[Option<u32>], n: u32) -> Vec<u32> {
        let mut out = Vec::new();
        let mut s = self.at.get(n as usize).copied().unwrap_or(NONE);
        while s != NONE {
            if ends.get(s as usize).copied().flatten().is_some_and(|end| end > n) {
                out.push(s);
            }
            s = self.up[s as usize];
        }
        out.reverse();
        out
    }
}

/// Monaco's `computeIndentLevel`: `None` for a line of whitespace alone.
fn indent_of(text: &str, tab: usize) -> Option<usize> {
    let tab = tab.max(1);
    let mut indent = 0;
    for b in text.bytes() {
        match b {
            b' ' => indent += 1,
            b'\t' => indent = indent - indent % tab + tab,
            _ => return Some(indent),
        }
    }
    None
}

/// A line that only opens a bracket, a line comment after it at most.
fn opens_alone(text: &str) -> bool {
    let t = text.trim();
    let rest = t.get(1..).unwrap_or("").trim_start();
    t.starts_with(['{', '(', '[']) && (rest.is_empty() || rest.starts_with("//") || rest.starts_with('#'))
}

/// The line that starts the statement line `b`'s lone bracket opens the block of: the nearest one
/// above as indented as it, over lines indented deeper (a declaration's continuation lines), when
/// it reads as one: not a comment, not closing brackets alone (`}`, `},`), not a finished statement.
fn declaration_above(b: usize, indents: &[Option<usize>], side: &Side) -> Option<usize> {
    let at = indents[b]?;
    let p = (0..b).rev().find(|p| indents[*p].is_some_and(|i| i <= at))?;
    let t = side.lines[p].text.trim();
    let declares = indents[p] == Some(at)
        && !t.chars().all(|c| "{}()[],;".contains(c))
        && !t.ends_with([';', ','])
        && !["//", "/*", "*", "#"].iter().any(|c| t.starts_with(c));
    declares.then_some(p)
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
    map_slider(scroll, height, furthest, strip, (content - visible).max(0.))
}

/// A minimap's slider `height` tall, going from the map's top to `furthest` (at most the strip's end) as the view scrolls
/// through `max`: the slider and the view move together, so a held slider stays under the pointer.
pub(crate) fn map_slider(scroll: f32, height: f32, furthest: f32, strip: f32, max: f32) -> Slider {
    let room = furthest.min(strip - height).max(0.);
    let ratio = if max > 0. { room / max } else { 0. };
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
pub(crate) fn scroll_held(s: &Slider, y: f32, at: f32, max: f32) -> f32 {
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

/// Where in `text`, within `from..to`, a space's dot goes, and a tab's arrow (across its spaces), as Monaco's `renderWhitespace` picks them
/// (web: the same setting): `Boundary` leaves single spaces between words plain, `Trailing` marks only what's past the
/// line's last other character, and `Selection` only `selected`, the selection's bytes on this line.
pub(super) fn whitespace_marks(
    text: &str,
    tabs: &[(u32, u32)],
    from: usize,
    to: usize,
    mode: Whitespace,
    selected: Option<(usize, usize)>,
) -> (Vec<usize>, Vec<(usize, usize)>) {
    let b = text.as_bytes();
    // A blank line's whitespace is all trailing.
    let last = b.iter().rposition(|c| *c != b' ');
    let shown = |i: usize| match mode {
        Whitespace::None => false,
        Whitespace::Selection => selected.is_some_and(|(l, r)| l <= i && i < r),
        Whitespace::Trailing => last.is_none_or(|last| i > last),
        Whitespace::Boundary | Whitespace::All => true,
    };
    let in_tab = |i: usize| tabs.iter().any(|&(s, e)| (s as usize) <= i && i < e as usize);
    let mut dots = Vec::new();
    for i in from..to.min(b.len()) {
        if b[i] != b' ' || in_tab(i) || !shown(i) {
            continue;
        }
        let single = i > 0 && i + 1 < b.len() && b[i - 1] != b' ' && b[i + 1] != b' ';
        if mode != Whitespace::Boundary || !single {
            dots.push(i);
        }
    }
    let arrows = tabs.iter().map(|&(s, e)| (s as usize, e as usize)).filter(|&(s, _)| s >= from && s < to && shown(s));
    (dots, arrows.collect())
}

#[cfg(test)]
mod tests;
