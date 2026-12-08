//! The caret of a read-only side, as a focused read-only Monaco has one: a press in the text puts it there, and the
//! arrows, Home, End, the page keys and the word keys move it (`diff::motion`), Shift selecting. It goes through the rows
//! that hold a line of its side: in Split its own side's, in Inline and Hunk the new side's (Monaco's removed lines are
//! zones, its hidden ones aren't lines), in File View the file's.

use super::data::{DiffData, row_line};
use super::state::{DiffState, Selection, TextPos};
use crate::app::{GitVolt, KeyArea};
use crate::diff::model::RowKind;
use crate::diff::motion::{self, At, Text};
use crate::ui::tooltip;
use gpui::*;
use std::borrow::Cow;

/// Monaco's words for an edit in a read-only editor.
pub(crate) const READ_ONLY_EDIT: &str = "Cannot edit in read-only editor";

/// The read-only hint goes once the caret, the text or the keys move on.
pub(crate) fn hide_read_only_hint(cx: &mut App) {
    if tooltip::shown_from_code(cx).is_some_and(|t| t.as_ref() == READ_ONLY_EDIT) {
        tooltip::hide(cx);
    }
}

/// A side's lines, by the rows that hold them.
pub(crate) struct SideText<'a> {
    data: &'a DiffData,
    all: &'a [crate::diff::model::Row],
    pub(crate) rows: Vec<usize>,
    split: bool,
    old_side: bool,
}

impl Text for SideText<'_> {
    fn count(&self) -> usize {
        self.rows.len().max(1)
    }
    fn line(&self, n: usize) -> Cow<'_, str> {
        let line = self.rows.get(n).and_then(|&r| row_line(self.data, &self.all[r], self.split, self.old_side));
        Cow::Borrowed(line.map_or("", |l| l.text.as_ref()))
    }
}

impl SideText<'_> {
    /// A row's place among the side's lines; a row without one (a removed line in Inline) is at the next line's start.
    pub(crate) fn at(&self, pos: TextPos) -> (At, bool) {
        let k = self.rows.partition_point(|&r| r < pos.row);
        match self.rows.get(k) {
            Some(&r) if r == pos.row => (At::new(k, pos.byte.min(self.len(k))), true),
            _ => (At::new(k.min(self.count() - 1), 0), false),
        }
    }

    pub(crate) fn pos(&self, at: At) -> TextPos {
        TextPos { row: self.rows.get(at.line).copied().unwrap_or(0), byte: at.byte }
    }

    /// `at` out of a tab's spaces, the way `to` went (`Line::snap`).
    fn snap(&self, at: At, to: CaretMove) -> At {
        let line = self.rows.get(at.line).and_then(|&r| row_line(self.data, &self.all[r], self.split, self.old_side));
        At::new(at.line, line.map_or(at.byte, |l| l.snap(at.byte, to.tab_edge())))
    }
}

/// What a key does to the caret.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CaretMove {
    Left,
    Right,
    Up,
    Down,
    PageUp,
    PageDown,
    WordLeft,
    WordRight,
    Home,
    /// The line's very start, not its first word: macOS' Ctrl+A.
    LineStart,
    End,
    DocStart,
    DocEnd,
}

impl CaretMove {
    /// The edge of a tab a move that lands in its spaces goes to (`Line::snap`): ← its start, → its end, else the nearer.
    pub(crate) fn tab_edge(self) -> Option<bool> {
        match self {
            Self::Left => Some(false),
            Self::Right => Some(true),
            _ => None,
        }
    }
}

/// What a key does in a read-only Monaco's text (the diff's sides, the merge tool's panes) that isn't one of the app's
/// actions.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum TextKey {
    /// The caret moves; with Shift, the selection's head.
    Move(CaretMove),
    /// The view scrolls by lines, the caret where it is.
    Lines(f32),
    /// The view scrolls by pages (Alt+PageUp/PageDown, Cmd on macOS), the caret where it is.
    Pages(f32),
}

/// Monaco's keys for `k`: ←/→, Home, End, the word moves (Ctrl, Alt on macOS), the text's ends (Ctrl+Home/End, Cmd+↑/↓
/// on macOS), the page selects, a line's scroll (Ctrl+↑/↓) and a page's, and on macOS Cmd+←/→ and the Emacs-style
/// Ctrl+A/E/B/F/P/N.
pub(crate) fn text_key(k: &Keystroke, mac: bool) -> Option<TextKey> {
    let m = &k.modifiers;
    let word = if mac { m.alt && !m.control && !m.platform } else { m.control && !m.alt };
    let plain = !m.control && !m.alt && !m.platform;
    let emacs = mac && m.control && !m.alt && !m.platform;
    let to = match k.key.as_str() {
        "left" if word => CaretMove::WordLeft,
        "right" if word => CaretMove::WordRight,
        "left" if mac && m.platform => CaretMove::Home,
        "right" if mac && m.platform => CaretMove::End,
        "up" if mac && m.platform => CaretMove::DocStart,
        "down" if mac && m.platform => CaretMove::DocEnd,
        "home" if !mac && m.control => CaretMove::DocStart,
        "end" if !mac && m.control => CaretMove::DocEnd,
        "a" if emacs => CaretMove::LineStart,
        "e" if emacs => CaretMove::End,
        "b" | "f" | "p" | "n" if emacs && !m.shift => match k.key.as_str() {
            "b" => CaretMove::Left,
            "f" => CaretMove::Right,
            "p" => CaretMove::Up,
            _ => CaretMove::Down,
        },
        "left" if plain => CaretMove::Left,
        "right" if plain => CaretMove::Right,
        "home" if plain => CaretMove::Home,
        "end" if plain => CaretMove::End,
        "pageup" if plain && m.shift => CaretMove::PageUp,
        "pagedown" if plain && m.shift => CaretMove::PageDown,
        "up" | "down" if !mac && m.control && !m.shift && !m.alt => {
            return Some(TextKey::Lines(if k.key == "down" { 1. } else { -1. }));
        }
        "pageup" | "pagedown"
            if !m.shift && !m.control && if mac { m.platform && !m.alt } else { m.alt && !m.platform } =>
        {
            return Some(TextKey::Pages(if k.key == "pagedown" { 1. } else { -1. }));
        }
        _ => return None,
    };
    Some(TextKey::Move(to))
}

impl DiffState {
    /// The lines the caret goes through on a side.
    pub(crate) fn side_text(&self, old_side: bool) -> Option<SideText<'_>> {
        let data = self.data.as_deref()?;
        let split = self.split();
        let text = |r: &crate::diff::model::Row| {
            !matches!(r.kind, RowKind::Hidden { .. } | RowKind::HunkHeader { .. } | RowKind::Zone { .. })
        };
        let of = |old: bool| -> Vec<usize> {
            (0..self.rows.len())
                .filter(|&i| {
                    text(&self.rows[i]) && if old { self.rows[i].old.is_some() } else { self.rows[i].new.is_some() }
                })
                .collect()
        };
        let mut rows = of(split && old_side);
        // A deleted file's Inline or File View: its old lines are all there is.
        if rows.is_empty() && !split {
            rows = of(true);
        }
        Some(SideText { data, all: &self.rows, rows, split, old_side })
    }

    /// The caret moves; with `select`, the selection's head. `page`: the lines a page moves by.
    pub(crate) fn move_caret(&mut self, to: CaretMove, select: bool, page: usize) {
        let Some(sel) = self.selection else { return };
        let vertical = matches!(to, CaretMove::Up | CaretMove::Down | CaretMove::PageUp | CaretMove::PageDown);
        let mut want = if vertical { self.want_col } else { None };
        let Some(t) = self.side_text(sel.old_side) else { return };
        let (from, upto) = sel.range();
        let collapse = from != upto && !select;
        let ((head, on_line), (start, _), (end, _)) = (t.at(sel.head), t.at(from), t.at(upto));
        let tab = crate::metrics::tab_size();
        let by = |n: usize, down: bool| if down { n as isize } else { -(n as isize) };
        let at = match to {
            CaretMove::Left if collapse => start,
            CaretMove::Right if collapse => end,
            CaretMove::Up if collapse => motion::vertical(&t, start, -1, &mut want, tab),
            CaretMove::Down if collapse => motion::vertical(&t, end, 1, &mut want, tab),
            // From a row with no line of this side, the next line is the one below it.
            CaretMove::Down | CaretMove::Right if !on_line => head,
            CaretMove::Left => motion::left(&t, head),
            CaretMove::Right => motion::right(&t, head),
            CaretMove::Up => motion::vertical(&t, head, -1, &mut want, tab),
            CaretMove::Down => motion::vertical(&t, head, 1, &mut want, tab),
            CaretMove::PageUp | CaretMove::PageDown => {
                motion::vertical(&t, head, by(page, to == CaretMove::PageDown), &mut want, tab)
            }
            CaretMove::WordLeft => motion::word_left(&t, head),
            CaretMove::WordRight => motion::word_right(&t, head),
            CaretMove::Home => At::new(head.line, motion::home(&t.line(head.line), head.byte)),
            CaretMove::LineStart => At::new(head.line, 0),
            CaretMove::End => At::new(head.line, t.len(head.line)),
            CaretMove::DocStart => At::default(),
            CaretMove::DocEnd => At::new(t.count() - 1, t.len(t.count() - 1)),
        };
        let pos = t.pos(t.snap(at, to));
        self.selection = Some(if select {
            Selection { head: pos, ..sel }
        } else {
            Selection { anchor: pos, head: pos, old_side: sel.old_side }
        });
        self.cursor = pos.row;
        self.want_col = if vertical { want } else { None };
        self.reveal(pos);
    }

    /// The caret's row and column into view, at the next layout.
    pub(crate) fn reveal(&mut self, at: TextPos) {
        self.reveal_pos = Some(at);
        self.layout_again();
    }

    /// What Ctrl+F puts in the find box (Monaco's `seedSearchStringFromSelection: 'always'`): a selection on one line,
    /// else the word at the caret. A selection across lines seeds nothing.
    pub(crate) fn find_seed(&self) -> Option<String> {
        if let Some(text) = self.selected_text() {
            return (!text.contains('\n')).then_some(text);
        }
        let sel = self.selection?;
        let data = self.data.as_ref()?;
        let line = row_line(data, self.rows.get(sel.head.row)?, self.split(), sel.old_side)?;
        let (from, to) = super::occurrences::word_at(&line.text, sel.head.byte)?;
        Some(line.text[from..to].to_string())
    }

    /// Ctrl+L in a read-only side isn't Monaco's (the app's Fetch all takes it there); Copy with nothing selected is:
    /// the caret's line and its break.
    pub(crate) fn caret_line_text(&self) -> Option<String> {
        let sel = self.selection?;
        let data = self.data.as_ref()?;
        let line = row_line(data, self.rows.get(sel.head.row)?, self.split(), sel.old_side)?;
        Some(format!("{}\n", line.raw_text(0, line.text.len())))
    }
}

impl GitVolt {
    /// A press put the caret in the diff's text, which has the keyboard: its keys move it, as a focused read-only
    /// Monaco's do.
    pub(crate) fn diff_text_keys(&self) -> bool {
        let Some(tab) = self.tabs.get(self.active) else { return false };
        tab.keys == KeyArea::Diff
            && tab.merge_shown().is_none()
            && self.shown_md().is_none()
            && tab.diff.as_ref().is_some_and(|d| d.selection.is_some() && d.shows_code_text() && !d.shows_table())
    }

    /// The text of a read-only Monaco has the keyboard: the diff's, or a merge pane's.
    pub(crate) fn editor_has_keys(&self) -> bool {
        self.diff_text_keys()
            || self.tabs.get(self.active).is_some_and(|t| t.keys == KeyArea::Diff && t.merge_shown().is_some())
    }

    pub(crate) fn diff_caret(&mut self, to: CaretMove, select: bool, cx: &mut Context<Self>) {
        let page =
            self.tabs.get(self.active).and_then(|t| t.diff.as_ref()).map_or(1, |d| {
                ((d.layout.height / crate::metrics::line_h()).floor() as usize).saturating_sub(2).max(1)
            });
        self.with_diff(cx, |d| d.move_caret(to, select, page));
        if select {
            self.publish_selection(cx);
        }
    }

    /// ← in the diff panel outside its text, a control, or a table scrolled across: the file list has the keyboard
    /// (`DiffPanel.tsx`). Whether it took it.
    pub(crate) fn diff_left_to_files(&mut self, k: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if k.key != "left" || k.modifiers.modified() || self.editor_has_keys() {
            return false;
        }
        let Some(tab) = self.tabs.get_mut(self.active) else { return false };
        let Some(d) = tab.diff.as_ref().filter(|_| tab.keys == KeyArea::Diff && tab.files.is_some()) else {
            return false;
        };
        let table = d.table_focused(window);
        if !table && window.focused(cx).is_some_and(|f| f != self.focus) {
            return false;
        }
        tab.keys = KeyArea::Files;
        window.focus(&self.focus, cx);
        cx.notify();
        true
    }

    /// Typing or Backspace/Delete in a read-only side: what Monaco says, under the caret's line for 3 s, or until another
    /// key, a press in the text or the wheel. Whether it took the key.
    pub(crate) fn read_only_edit(&mut self, k: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        hide_read_only_hint(cx);
        if !self.diff_text_keys() {
            return false;
        }
        let m = &k.modifiers;
        let edit = !m.control && !m.alt && !m.platform && !m.function && {
            matches!(k.key.as_str(), "backspace" | "delete")
                || (k.key_char.is_some() && !matches!(k.key.as_str(), "enter" | "tab" | "escape"))
        };
        if !edit {
            return false;
        }
        let Some(diff) = self.tabs.get(self.active).and_then(|t| t.diff.as_ref()) else { return false };
        let Some((_, _, below)) = super::mouse::caret_point(diff, window) else { return false };
        let h = px(crate::metrics::line_h());
        let line = Bounds::new(point(below.x, below.y - h), size(px(2.), h));
        tooltip::show_at(READ_ONLY_EDIT, line, tooltip::Placement::Below, cx);
        let shown = tooltip::generation(cx);
        cx.spawn(async move |_, cx| {
            cx.background_executor().timer(std::time::Duration::from_secs(3)).await;
            cx.update(|cx| {
                if tooltip::generation(cx) == shown {
                    tooltip::hide(cx);
                }
            });
        })
        .detach();
        true
    }

    /// A key the caret takes that isn't one of the app's actions (`text_key`). False: not the caret's.
    pub(crate) fn diff_caret_key(&mut self, k: &Keystroke, cx: &mut Context<Self>) -> bool {
        if !self.diff_text_keys() {
            return false;
        }
        match text_key(k, cfg!(target_os = "macos")) {
            Some(TextKey::Move(to)) => self.diff_caret(to, k.modifiers.shift, cx),
            Some(TextKey::Lines(by)) => self.scroll_diff(by, cx),
            Some(TextKey::Pages(by)) => {
                let page = self.editor_page() as f32;
                self.scroll_diff(by * page, cx);
            }
            None => return false,
        }
        true
    }
}
