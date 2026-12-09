//! Find in the merge tool: Ctrl+F searches the editor with the keyboard (Current, Incoming or the output), as the web UI's
//! Monaco has a find widget in each; one box follows the caret, as Split's does in the diff (`crate::find`).

use super::{MergeTool, out_gutter, pane_gutter};
use crate::find::{FindFlags, Matcher, TextMatch};
use gpui::*;

/// (line, byte) of an editor's shown lines.
type At = (usize, usize);

impl MergeTool {
    /// Editor `i`'s focus: a pane's, or the output's.
    pub(crate) fn editor_focus(&self, i: usize) -> Option<&FocusHandle> {
        match self.panes.get(i) {
            Some(p) => Some(&p.view.focus),
            None => self.output.as_ref().filter(|_| i == self.panes.len()).map(|o| &o.edit.focus),
        }
    }

    /// The editor with the keyboard.
    pub(crate) fn keyboard_editor(&self, window: &Window) -> Option<usize> {
        (0..self.editor_count()).find(|&i| self.editor_focus(i).is_some_and(|f| f.is_focused(window)))
    }

    /// The editor last pressed in.
    pub(crate) fn last_editor(&self) -> usize {
        self.last_pressed.min(self.editor_count().saturating_sub(1))
    }

    /// Editor `i`'s caret, and its selection's ends in order.
    fn ends(&self, i: usize) -> (At, Option<(At, At)>) {
        if let Some(p) = self.panes.get(i) {
            let sel = p.anchor.filter(|a| *a != p.caret).map(|a| if a < p.caret { (a, p.caret) } else { (p.caret, a) });
            return (p.caret, sel);
        }
        let Some(o) = self.output.as_ref() else { return ((0, 0), None) };
        let sel = &o.edit.buffer.sel;
        (o.shown(o.edit.buffer.caret()), (!sel.is_empty()).then(|| (o.shown(sel.start), o.shown(sel.end))))
    }

    /// What Ctrl+F in editor `i` puts in the box, as the diff's (Monaco's `seedSearchStringFromSelection`): a selection on
    /// one line, else the word at the caret.
    pub(crate) fn find_seed(&self, i: usize) -> Option<String> {
        let (caret, sel) = self.ends(i);
        if sel.is_some() {
            let text = match self.panes.get(i) {
                Some(p) => p.selected_text()?,
                None => self.output.as_ref()?.edit.buffer.selected().to_string(),
            };
            return (!text.contains('\n')).then_some(text);
        }
        let line = self.view(i).lines.lines.get(caret.0)?;
        let (from, to) = crate::diff::view::word_touching(&line.text, caret.1)?;
        Some(line.text[from..to].to_string())
    }

    /// Find's matches in editor `i`, in line order: its own text only.
    pub(crate) fn find_text(&self, i: usize, query: &str, flags: FindFlags) -> Vec<TextMatch> {
        if query.is_empty() || i >= self.editor_count() {
            return Vec::new();
        }
        let matcher = Matcher::new(query, flags);
        let within = self.ends(i).1.filter(|_| flags.selection).map(|(a, b)| (a.0, b.0));
        let mut out = Vec::new();
        for (row, line) in self.view(i).lines.lines.iter().enumerate() {
            if within.is_some_and(|(a, b)| row < a || row > b) {
                continue;
            }
            out.extend(matcher.in_line(&line.text).into_iter().map(|(from, to)| TextMatch {
                row,
                old_side: false,
                from,
                to,
            }));
        }
        out
    }

    /// Editor `i`'s caret line: where a search that doesn't scroll counts from.
    pub(crate) fn caret_row(&self, i: usize) -> usize {
        self.ends(i).0.0
    }

    /// Editor `i`'s first line on screen.
    pub(crate) fn top_row(&self, i: usize) -> usize {
        if i >= self.editor_count() {
            return 0;
        }
        (self.view(i).scroll / crate::metrics::line_h()) as usize
    }

    /// Find's match `m` in editor `i` centred and in view sideways, with the caret at its start, as the diff's find shows
    /// one; the other editors follow, as they follow a scroll.
    pub(crate) fn reveal_found(&mut self, i: usize, m: TextMatch) {
        if i >= self.editor_count() || m.row >= self.view(i).line_count() {
            return;
        }
        let gutter = if i < self.panes.len() { pane_gutter() } else { out_gutter() };
        let advance = crate::metrics::advance();
        let v = self.view_mut(i);
        v.scroll = v.centre_on(m.row);
        if let Some(x) = v.hpane(gutter).reveal(v.hscroll, m.from as f32 * advance, m.to as f32 * advance) {
            v.hscroll = x;
        }
        if let Some(p) = self.panes.get_mut(i) {
            (p.caret, p.anchor, p.want_col) = ((m.row, m.from), None, None);
        } else if let Some(o) = self.output.as_mut() {
            let raw = o.view.lines.lines.get(m.row).map_or(m.from as u32, |l| l.raw(m.from as u32)) as usize;
            let at = o.edit.at_line(m.row, raw);
            o.caret_to(at);
        }
        self.sync_scroll(i);
    }
}
