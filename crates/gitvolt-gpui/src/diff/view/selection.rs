//! Find, and what the selection covers: its changes, its lines and its text.

use super::SPLIT_LEFT_MARGIN;
use super::data::row_line;
use super::paint::num_w;
use super::state::DiffState;
use crate::diff::model::{Mode, RowKind};

impl DiffState {
    /// The side Split's find searches: the one the caret's in, the new one before a press, as Monaco's find widget is
    /// the focused editor's. Elsewhere there's one text.
    pub(crate) fn find_old_side(&self) -> bool {
        self.split() && self.selection.is_some_and(|s| s.old_side)
    }

    /// Find's matches in what's shown, in row order.
    pub(crate) fn find_text(&self, query: &str, flags: crate::find::FindFlags) -> Vec<crate::find::TextMatch> {
        let Some(data) = self.data.as_ref() else { return Vec::new() };
        if query.is_empty() {
            return Vec::new();
        }
        let matcher = crate::find::Matcher::new(query, flags);
        let within = self.selection.filter(|_| flags.selection).map(|s| s.range());
        let (split, old_side) = (self.split(), self.find_old_side());
        let mut out = Vec::new();
        for (row, r) in self.rows.iter().enumerate() {
            if let Some(line) = row_line(data, r, split, old_side) {
                for (from, to) in matcher.in_line(&line.text) {
                    if within.is_none_or(|(a, b)| row >= a.row && row <= b.row) {
                        out.push(crate::find::TextMatch { row, old_side, from, to });
                    }
                }
            }
        }
        out
    }

    /// The changed lines the selection covers, by side, 1-based. `None`: no selection, or it's empty.
    pub(crate) fn selected_changes(&self) -> Option<(Vec<u32>, Vec<u32>)> {
        let (sel, h) = (self.selection?, self.hunks.as_ref()?);
        let (from, to) = sel.range();
        if from == to {
            return None;
        }
        // A selection ending at a line's very start doesn't take that line.
        let last = if to.byte == 0 && to.row > from.row { to.row - 1 } else { to.row };
        Some(crate::diff::staging::changed_in_rows(
            &self.rows,
            from.row,
            last,
            &h.hunks,
            self.split().then_some(sel.old_side),
        ))
    }

    /// Whether the selection holds row `row`.
    pub(crate) fn selection_holds(&self, row: usize) -> bool {
        self.selection.is_some_and(|s| {
            let (a, b) = s.range();
            a != b && a.row <= row && row <= b.row
        })
    }

    /// Where the gutter's button goes on a removed line and on an added one.
    pub(crate) fn glyph_columns(&self) -> (f32, f32) {
        let width = self.body.get().size.width.as_f32();
        if self.split() {
            (SPLIT_LEFT_MARGIN + num_w() + 2., width / 2. + num_w() + 2.)
        } else {
            (num_w() + 1., num_w() + 1.)
        }
    }

    /// The lines a selection covers on a side, 1-based.
    pub(crate) fn selection_lines(&self, new_side: bool) -> Option<(u32, u32)> {
        let sel = self.selection?;
        let (from, to) = sel.range();
        let line = |row: usize| self.rows.get(row).and_then(|r| if new_side { r.new } else { r.old }).map(|n| n + 1);
        let a = (from.row..=to.row).find_map(line)?;
        let b = (from.row..=to.row).rev().find_map(line)?;
        Some((a, b))
    }

    /// The selection on the text as it is now: a rebuild (a stage, a save, the watcher) can shorten a line or put a
    /// character where an end was, and slicing there panicked. Each end goes to its row's last row, and to the character
    /// boundary at or before it.
    pub(crate) fn snap_selection(&mut self) {
        let (Some(data), Some(mut sel)) = (self.data.clone(), self.selection) else { return };
        if self.rows.is_empty() {
            self.selection = None;
            return;
        }
        let split = self.mode == Mode::Split;
        for p in [&mut sel.anchor, &mut sel.head] {
            p.row = p.row.min(self.rows.len() - 1);
            let text = row_line(&data, &self.rows[p.row], split, sel.old_side).map_or("", |l| l.text.as_ref());
            p.byte = crate::diff::model::floor_boundary(text, p.byte);
        }
        self.selection = Some(sel);
    }

    pub(crate) fn selected_text(&self) -> Option<String> {
        if self.shows_table() {
            return self.table_selected_text();
        }
        let (data, sel) = (self.data.as_ref()?, self.selection?);
        let (from, to) = sel.range();
        if from == to {
            return None;
        }
        let split = self.mode == Mode::Split;
        // Inline and Hunk, as Monaco: its own selection skips the removed lines (they're a view zone), so what's copied
        // is the new side's code. A selection within removed lines only copies them.
        let removed = |row: usize| self.rows.get(row).is_some_and(|r| r.kind == RowKind::Removed);
        let skip_removed = !split
            && (from.row..=to.row).any(|row| !removed(row) && self.rows.get(row).is_some_and(|r| r.new.is_some()));
        let mut out = String::new();
        let mut first = true;
        for row in from.row..=to.row {
            let Some(r) = self.rows.get(row) else { break };
            if skip_removed && r.kind == RowKind::Removed {
                continue;
            }
            let Some(line) = row_line(data, r, split, sel.old_side) else {
                continue;
            };
            let len = line.text.len();
            let start = if row == from.row { from.byte.min(len) } else { 0 };
            let end = if row == to.row { to.byte.min(len) } else { len };
            if !first || row > from.row && !(skip_removed && (from.row..row).all(removed)) {
                out.push('\n');
            }
            first = false;
            out.push_str(&line.raw_text(start, end));
        }
        Some(out)
    }

    /// A click on a removed line in Inline or Hunk (the web's `deletedCopy`): that line, or with Shift its whole block,
    /// as the text to copy. `None` off a removed line, or in Split (its old side selects as text).
    pub(super) fn removed_lines_at(&self, row: usize, whole_block: bool) -> Option<Vec<String>> {
        let data = self.data.as_ref()?;
        let removed = |i: usize| self.rows.get(i).filter(|r| r.kind == RowKind::Removed).and_then(|r| r.old);
        if self.mode == Mode::Split || removed(row).is_none() {
            return None;
        }
        let (mut first, mut last) = (row, row);
        if whole_block {
            while first > 0 && removed(first - 1).is_some() {
                first -= 1;
            }
            while removed(last + 1).is_some() {
                last += 1;
            }
        }
        Some((first..=last).filter_map(removed).map(|i| data.old.lines[i as usize].text.to_string()).collect())
    }
}
