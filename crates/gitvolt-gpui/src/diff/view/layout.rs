//! Where `DiffState`'s rows lie at a width (`Layout`), and what keeps the view in place when that changes.

use super::data::{DiffData, ViewKind, row_line};
use super::paint::num_w;
use super::state::{DiffState, ScrollAnchor, Selection, TextPos};
use super::{HIDDEN_H, MINIMAP_LINE, RULER_W, SIGN_W};
use crate::diff::hex::{HexData, HexView, choose_per};
use crate::diff::model::{
    Mode, Row, RowKind, Scopes, Side, change_starts, file_rows, fold_ends, line_spans, minimap_slider, rows,
    ruler_marks, unaligned_rows, wrap_points,
};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

/// Where each row lies at a width: rows can be taller than a line when they wrap or are hidden.
#[derive(Default)]
pub(crate) struct Layout {
    width: f32,
    pub(crate) height: f32,
    wrap: bool,
    /// Each row's top, and the end of the last one.
    pub(crate) offsets: Vec<f32>,
    /// The lines that wrap, by side: where their continuations start.
    breaks_old: HashMap<u32, Vec<u32>>,
    breaks_new: HashMap<u32, Vec<u32>>,
}

impl Layout {
    /// The row at `y` px from the content's top.
    pub(crate) fn row_at(&self, y: f32) -> usize {
        self.offsets.partition_point(|o| *o <= y).saturating_sub(1).min(self.offsets.len().saturating_sub(2))
    }

    pub(crate) fn content(&self) -> f32 {
        self.offsets.last().copied().unwrap_or(0.)
    }

    /// As `scrollBeyondLastLine`: the last line can scroll to the top.
    pub(crate) fn total(&self) -> f32 {
        self.content() + (self.height - crate::metrics::line_h()).max(0.)
    }

    pub(crate) fn max_scroll(&self) -> f32 {
        (self.total() - self.height).max(0.)
    }

    pub(super) fn breaks(&self, old_side: bool, n: u32) -> &[u32] {
        if old_side { &self.breaks_old } else { &self.breaks_new }.get(&n).map_or(&[], Vec::as_slice)
    }
}

impl DiffState {
    /// Lays out anew at the next frame: what's under the toolbar changed.
    pub(crate) fn layout_again(&mut self) {
        self.layout = Rc::new(Layout { width: -1., offsets: self.layout.offsets.clone(), ..Layout::default() });
    }

    pub(crate) fn relayout(&mut self) {
        if let Some(image) = self.image.as_mut() {
            image.view_changed();
        }
        if self.hex.is_some() {
            // `ensure_layout` lays it out anew, for this view's sides.
            self.layout = Rc::new(Layout { width: -1., ..Layout::default() });
            return;
        }
        let Some(data) = &self.data else { return };
        // The scopes: File View's folding, and sticky scroll in both views.
        if self.fold_ends.is_empty() {
            self.fold_ends =
                Rc::new(fold_ends(if data.new.len() > 0 { &data.new } else { &data.old }, crate::metrics::tab_size()));
            self.scopes = Rc::new(Scopes::of(&self.fold_ends));
        }
        let rows = match self.view {
            ViewKind::File => file_rows(&data.new, &data.old, &self.folded, &self.fold_ends),
            ViewKind::Diff if data.unaligned => unaligned_rows(&data.old, &data.new, self.split()),
            ViewKind::Diff => {
                let list = rows(&data.ops, self.mode, &self.expanded);
                let list = match self.hunks.as_ref().filter(|_| self.mode == Mode::Hunk) {
                    Some(h) => crate::diff::staging::with_headers(list, &h.hunks),
                    None => list,
                };
                crate::forge::review::zones::with_zones(list, &self.zones, self.mode == Mode::Split)
            }
        };
        self.changes = change_starts(&rows);
        self.ruler = Rc::new(ruler_marks(&rows));
        // The caret's on a line, wherever the new rows show it.
        if let Some(was) = self.rows.get(self.cursor).copied() {
            let shows = |r: &Row| {
                !matches!(r.kind, RowKind::Hidden { .. } | RowKind::Zone { .. })
                    && if was.new.is_some() { r.new == was.new } else { r.old == was.old }
            };
            if let Some(at) = rows.iter().position(shows) {
                self.cursor = at;
            }
        }
        self.above = Rc::new(Above::of(&rows));
        self.rows = Rc::new(rows);
        self.selection = None;
        self.layout = Rc::new(Layout { width: -1., ..Layout::default() });
    }

    /// Lays the rows out for a body `width` by `height` px, when any of that changed.
    /// The sizes changed: the next frame lays it out again.
    pub(crate) fn invalidate_layout(&mut self) {
        self.layout = Rc::new(Layout::default());
    }

    pub(crate) fn ensure_layout(&mut self, width: f32, height: f32) {
        if let Some(line) = self.pending_line.filter(|_| self.data.is_some() && !self.rows.is_empty()) {
            self.pending_line = None;
            let to = self.pending_select_to.take();
            if let Some(row) = self.rows.iter().position(|r| r.new == Some(line)) {
                self.center_on(row);
                self.cursor = row;
                // From the first line's start to the last one's end, the cursor at the start (Monaco's `setSelection`).
                if let Some(to) = to.filter(|t| *t >= line)
                    && let Some(edit) = self.edit.as_mut()
                {
                    let last = edit.lines().saturating_sub(1);
                    let (a, b) = (edit.line_range((line as usize).min(last)), edit.line_range((to as usize).min(last)));
                    edit.buffer.sel = a.start..b.end;
                    edit.buffer.reversed = true;
                    self.sync_selection();
                } else if let Some(to) = to.filter(|t| *t >= line) {
                    let data = self.data.clone().expect("checked above");
                    let last = self.rows.iter().rposition(|r| r.new.is_some_and(|n| n <= to)).unwrap_or(row);
                    let end = row_line(&data, &self.rows[last], self.split(), false).map_or(0, |l| l.text.len());
                    self.selection = Some(Selection {
                        anchor: TextPos { row: last, byte: end },
                        head: TextPos { row, byte: 0 },
                        old_side: false,
                    });
                }
            }
        }
        let same = self.layout.width == width && self.layout.height == height && self.layout.wrap == self.wrap;
        if let Some(image) = self.image.as_mut() {
            image.sync((width, height), self.view == ViewKind::File);
            if !image.source_on {
                return;
            }
        }
        if self.pdf.as_ref().is_some_and(|p| !p.source_on) || self.media.as_ref().is_some_and(|m| !m.source_on) {
            return;
        }
        if same {
            return;
        }
        if self.hex.is_some() {
            self.layout_hex(width, height);
            return;
        }
        if self.data.is_none() {
            return;
        }
        let Some(data) = self.data.clone() else { return };
        let split = self.split();
        let columns = |text: f32| (text / crate::metrics::advance()).floor().max(8.) as usize;
        let (old_cols, new_cols) = if split {
            (columns(width / 2. - self.gutter()), columns(width / 2. - num_w() - SIGN_W))
        } else {
            (columns(width - self.gutter()), columns(width - self.gutter()))
        };
        let mut layout = Layout {
            width,
            height,
            wrap: self.wrap,
            offsets: Vec::with_capacity(self.rows.len() + 1),
            ..Layout::default()
        };
        let mut y = 0.;
        for r in self.rows.iter() {
            layout.offsets.push(y);
            if matches!(r.kind, RowKind::Hidden { .. }) {
                y += HIDDEN_H;
                continue;
            }
            if matches!(r.kind, RowKind::HunkHeader { .. }) {
                y += crate::diff::staging::HUNK_ROW_H;
                continue;
            }
            if let RowKind::Zone { zone } = r.kind {
                y += self.zones.get(zone as usize).map_or(0., |z| z.height);
                continue;
            }
            let mut lines = 1;
            if self.wrap {
                let mut wrapped = |n: Option<u32>, side: &Side, cols: usize, map: &mut HashMap<u32, Vec<u32>>| {
                    let Some(n) = n else { return };
                    let text = side.lines[n as usize].text.as_ref();
                    if text.len() <= cols {
                        return;
                    }
                    let points = wrap_points(text, cols, text.bytes().take_while(|b| *b == b' ').count());
                    if !points.is_empty() {
                        lines = lines.max(points.len() + 1);
                        map.insert(n, points);
                    }
                };
                wrapped(r.old, &data.old, old_cols, &mut layout.breaks_old);
                wrapped(r.new, &data.new, new_cols, &mut layout.breaks_new);
            }
            y += lines as f32 * crate::metrics::line_h();
        }
        layout.offsets.push(y);
        self.layout = Rc::new(layout);
        if std::mem::take(&mut self.reveal_first)
            && let Some(first) = self.changes.first().copied()
        {
            self.center_on(first);
            self.first_change_at = Some(self.scroll);
            // Monaco's caret goes with it: the first line of the change on the new side.
            if let Some(at) = self.rows[first..].iter().position(|r| r.new.is_some()) {
                self.cursor = first + at;
            }
        }
        if let Some(anchor) = self.pending_anchor.take() {
            self.restore_anchor(anchor);
        }
        self.scroll = self.scroll.clamp(0., self.layout.max_scroll());
        let editor = if std::mem::take(&mut self.reveal_caret) { self.caret } else { None };
        if let Some(at) = self.reveal_pos.take().or(editor) {
            let (top, end) = (
                self.layout.offsets.get(at.row).copied().unwrap_or(0.),
                self.layout.offsets.get(at.row + 1).copied().unwrap_or(0.),
            );
            if top < self.scroll {
                self.scroll = top;
            } else if end > self.scroll + height {
                self.scroll = (end - height).clamp(0., self.layout.max_scroll());
            }
            // Sideways too: the caret's column stays in the text's room.
            if !self.wrap {
                let room = (if self.split() { width / 2. - num_w() - SIGN_W } else { width - self.gutter() })
                    .max(crate::metrics::advance());
                let x = at.byte as f32 * crate::metrics::advance();
                if x < self.hscroll {
                    self.hscroll = x;
                } else if x > self.hscroll + room - crate::metrics::advance() {
                    self.hscroll = x - room + crate::metrics::advance();
                }
            }
        }
    }

    /// 16 or 8 bytes a row by the room there is, the same byte staying at the top. A new file opens at
    /// its top, or with its first change in view when that's further down.
    fn layout_hex(&mut self, width: f32, height: f32) {
        let file = self.view == ViewKind::File;
        let Some(hex) = self.hex.as_mut() else { return };
        let top_byte = (self.scroll / crate::metrics::line_h()) * hex.per as f32;
        let fresh = self.layout.offsets.is_empty() && self.reveal_first;
        hex.per = choose_per(hex.data.sides(file).len(), width + RULER_W);
        hex.blocks = Rc::new(if file { Vec::new() } else { crate::diff::hex::changed_rows(&hex.data.runs, hex.per) });
        self.changes = hex.blocks.iter().map(|b| b.0).collect();
        let rows = hex.rows(file);
        let offsets = (0..=rows).map(|r| r as f32 * crate::metrics::line_h()).collect();
        self.scroll = top_byte / hex.per as f32 * crate::metrics::line_h();
        self.layout = Rc::new(Layout { width, height, wrap: self.wrap, offsets, ..Layout::default() });
        if fresh {
            self.reveal_first = false;
            self.scroll = self
                .changes
                .first()
                .filter(|first| (**first + 1) as f32 * crate::metrics::line_h() > height)
                .map_or(0., |first| crate::diff::hex::top_of(*first));
        }
        self.scroll = self.scroll.clamp(0., self.layout.max_scroll());
    }

    /// As Monaco's `revealLineInCenter`.
    pub(crate) fn center_on(&mut self, row: usize) {
        let y = self.layout.offsets.get(row).copied().unwrap_or(0.);
        self.scroll = (y - self.layout.height / 2. + crate::metrics::line_h() / 2.).clamp(0., self.layout.max_scroll());
    }

    pub(crate) fn scroll_by(&mut self, px: f32) {
        let to = (self.scroll + px).clamp(0., self.layout.max_scroll());
        if to != self.scroll {
            // The text's moved from under a still pointer: what it hovered (the gutter's +/−) goes until it moves
            // (`lineGutter.ts`).
            self.hover = None;
        }
        self.scroll = to;
    }

    pub(super) fn set_hex(&mut self, data: Arc<HexData>) {
        self.hex = Some(HexView::new(data));
        self.notice = None;
        self.reveal_first = !std::mem::take(&mut self.restored);
        self.scroll = if self.reveal_first { 0. } else { self.scroll };
        self.layout = Rc::new(Layout { width: -1., ..Layout::default() });
    }

    /// A rendered view's or a table's texts, their source diff not built yet: nothing to reveal until it is.
    pub(super) fn set_waiting(&mut self, data: Arc<DiffData>) {
        self.data = Some(data);
        self.notice = None;
        self.source_building = false;
        self.relayout();
        self.snap_selection();
    }

    /// A long file's text while its lines are still being compared: shown from its top, its first change revealed once its
    /// diff comes (`set_data`).
    pub(super) fn set_unaligned(&mut self, data: Arc<DiffData>) {
        self.data = Some(data);
        self.notice = None;
        self.relayout();
        self.snap_selection();
    }

    pub(crate) fn set_data(&mut self, data: Arc<DiffData>) {
        self.data = Some(data);
        self.notice = None;
        self.relayout();
        self.snap_selection();
        // As Monaco: a diff opens with its first change in the middle.
        self.reveal_first = !std::mem::take(&mut self.restored);
    }

    /// Next or Previous change, centred, the caret on it: from the change the view was put on while it's still there,
    /// else from the centre line (web: `stepTarget`).
    pub(super) fn step(&mut self, forward: bool) {
        let n = self.changes.len();
        let row = match self.current_change() {
            Some(i) if forward => self.changes.get((i + 1) % n).copied(),
            Some(i) => self.changes.get((i + n - 1) % n).copied(),
            None => self.step_change(forward, self.layout.row_at(self.scroll + self.layout.height / 2.)),
        };
        if let Some(row) = row {
            self.center_on(row);
            self.cursor = row;
            self.last_step = Some((row, self.scroll));
        }
    }

    /// The change the open's reveal or the last step put the view on, while it's still there: the steps go on from it
    /// where the view couldn't centre it, on the first screen or at the end.
    fn current_change(&self) -> Option<usize> {
        let here = |at: f32| (self.scroll - at).abs() <= 1.;
        match self.last_step.filter(|s| here(s.1)) {
            Some((row, _)) => self.changes.iter().position(|c| *c == row),
            None => self.first_change_at.filter(|at| here(*at) && !self.changes.is_empty()).map(|_| 0),
        }
    }

    /// The first change at or past the top (F7), or the last one before it (Shift+F7).
    pub(super) fn step_change(&mut self, forward: bool, top: usize) -> Option<usize> {
        let found = if forward {
            self.changes.iter().find(|c| **c > top).or(self.changes.first())
        } else {
            self.changes.iter().rev().find(|c| **c < top).or(self.changes.last())
        };
        found.copied()
    }

    /// The selected text, lines joined by `\n`.
    pub(crate) fn set_mode(&mut self, mode: Mode) {
        self.keep_place();
        self.mode = mode;
        self.hscroll = 0.;
        self.relayout();
    }

    /// What the next layout puts back (web: `captureAnchor`).
    pub(super) fn keep_place(&mut self) {
        if self.pending_anchor.is_some() || self.layout.offsets.is_empty() {
            return;
        }
        let (top, height) = (self.scroll, self.layout.height);
        self.pending_anchor = Some(if self.first_change_at == Some(top) {
            ScrollAnchor::First
        } else if top <= 0. {
            ScrollAnchor::Top
        } else if top + height >= self.layout.content() - 1. {
            ScrollAnchor::Bottom
        } else {
            let y = top + height / 2.;
            let row = self.layout.row_at(y);
            let from = self.layout.offsets.get(row).copied().unwrap_or(0.);
            let to = self.layout.offsets.get(row + 1).copied().unwrap_or(y);
            let r = self.rows.get(row);
            ScrollAnchor::Line {
                new: r.and_then(|r| r.new),
                old: r.and_then(|r| r.old),
                fraction: if to > from { (y - from) / (to - from) } else { 0. },
            }
        });
    }

    /// `restoreAnchor`, on the new rows: a line a mode hides goes to the first one shown after it.
    fn restore_anchor(&mut self, anchor: ScrollAnchor) {
        let height = self.layout.height;
        match anchor {
            ScrollAnchor::First => {
                if let Some(first) = self.changes.first() {
                    self.center_on(*first);
                    self.first_change_at = Some(self.scroll);
                }
            }
            ScrollAnchor::Top => self.scroll = 0.,
            ScrollAnchor::Bottom => self.scroll = (self.layout.content() - height).clamp(0., self.layout.max_scroll()),
            ScrollAnchor::Line { new, old, fraction } => {
                let exact = self
                    .rows
                    .iter()
                    .position(|r| (new.is_some() && r.new == new) || (new.is_none() && old.is_some() && r.old == old));
                // Past the line: the first row that shows a later one. Inside the region a mode folds
                // away at the end of the file there is none, so the fold that holds it, else the last row.
                let line = |r: &Row| if new.is_some() { r.new } else { r.old };
                let want = new.or(old);
                let after = || self.rows.iter().position(|r| line(r).zip(want).is_some_and(|(b, a)| b >= a));
                let before = || self.rows.iter().rposition(|r| line(r).zip(want).is_some_and(|(b, a)| b <= a));
                let row = exact.or_else(after).or_else(before).or(self.rows.len().checked_sub(1));
                if let Some(row) = row {
                    let from = self.layout.offsets.get(row).copied().unwrap_or(0.);
                    let to = self.layout.offsets.get(row + 1).copied().unwrap_or(0.);
                    let y = from + if exact.is_some() { fraction * (to - from) } else { 0. };
                    self.scroll = (y - height / 2.).clamp(0., self.layout.max_scroll());
                }
            }
        }
    }

    /// The lines on screen, by side (old, new), first to last: the text's rows, File View's pinned ones and its minimap's.
    /// Colours for other lines change nothing drawn. `None` before the rows are laid out, when that isn't known.
    pub(super) fn drawn_lines(&self) -> Option<[Option<(u32, u32)>; 2]> {
        if self.rows.is_empty() || self.layout.offsets.len() != self.rows.len() + 1 {
            return None;
        }
        let height = self.layout.height;
        let first = self.layout.row_at(self.scroll);
        let mut shown = Vec::with_capacity(2);
        shown.push(first..self.layout.row_at(self.scroll + height) + 1);
        if self.view == ViewKind::File && crate::metrics::editor_style().minimap {
            let slider = minimap_slider(
                self.scroll,
                crate::metrics::line_h(),
                MINIMAP_LINE,
                height,
                height,
                self.layout.total().max(1.),
            );
            let from = first.saturating_sub((slider.top / MINIMAP_LINE) as usize);
            shown.push(from..from + (height / MINIMAP_LINE) as usize + 1);
        }
        let rows = shown.into_iter().flatten().chain(self.sticky_rows()).filter_map(|ix| self.rows.get(ix));
        Some(line_spans(rows))
    }

    /// The text's left edge, for what's placed against it.
    /// Monaco's sticky scroll, with the setting on: the rows of the scopes around what's at the view's top, at most five.
    /// Diff View's are the new side's (a deleted file's, the old's), the scopes of the nearest line above with one.
    pub(super) fn sticky_rows(&self) -> Vec<usize> {
        if !crate::metrics::editor_style().sticky || self.rows.is_empty() {
            return Vec::new();
        }
        let new_side = self.data.as_ref().is_some_and(|d| d.new.len() > 0);
        let line = |r: &Row| match self.view {
            ViewKind::File => r.new.or(r.old),
            ViewKind::Diff if new_side => r.new,
            ViewKind::Diff => r.old,
        };
        let above = match self.view {
            ViewKind::File => &self.above.either,
            ViewKind::Diff if new_side => &self.above.new,
            ViewKind::Diff => &self.above.old,
        };
        // Not yet built for this text: none until it is, rather than a walk of every line above.
        if above.len() != self.rows.len() || self.scopes.len() != self.fold_ends.len() || self.fold_ends.is_empty() {
            return Vec::new();
        }
        let scopes_at = |y: f32| {
            let ix = self.layout.row_at(y).min(self.rows.len() - 1);
            match above[ix] {
                Some(n) => (ix, self.scopes.around(&self.fold_ends, n)),
                None => (ix, Vec::new()),
            }
        };
        let (_, lines) = scopes_at(self.scroll);
        // What's under the pinned lines is what they have to be the scopes of.
        let (ix, lines) = scopes_at(self.scroll + lines.len().min(5) as f32 * crate::metrics::line_h());
        let keep = lines.len().saturating_sub(5);
        let lines = &lines[keep..];
        // Their rows, at or above the top row.
        lines.iter().filter_map(|&n| row_of(&self.rows[..=ix], n, line)).collect()
    }
}

/// Each row's nearest line at or above it, by side: `either` is File View's, the new side's or else the old's.
#[derive(Default)]
pub(crate) struct Above {
    pub(crate) new: Vec<Option<u32>>,
    pub(crate) old: Vec<Option<u32>>,
    pub(crate) either: Vec<Option<u32>>,
}

impl Above {
    pub(crate) fn of(rows: &[Row]) -> Self {
        let carry = |line: fn(&Row) -> Option<u32>| {
            let mut last = None;
            rows.iter()
                .map(|r| {
                    last = line(r).or(last);
                    last
                })
                .collect()
        };
        Above { new: carry(|r| r.new), old: carry(|r| r.old), either: carry(|r| r.new.or(r.old)) }
    }
}

/// The first of `rows` that shows line `n` by `line`, found by halves: the rows run in line order, some showing none. A
/// scope's line can be thousands of rows above the top, and sticky scroll looks every frame.
pub(super) fn row_of(rows: &[Row], n: u32, line: impl Fn(&Row) -> Option<u32>) -> Option<usize> {
    let next = |from: usize, to: usize| (from..to).find_map(|i| line(&rows[i]).map(|l| (i, l)));
    let (mut lo, mut hi) = (0, rows.len());
    while lo < hi {
        let mid = (lo + hi) / 2;
        match next(mid, hi) {
            Some((i, l)) if l < n => lo = i + 1,
            _ => hi = mid,
        }
    }
    next(lo, rows.len()).filter(|(_, l)| *l == n).map(|(i, _)| i)
}
