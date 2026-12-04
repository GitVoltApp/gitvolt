//! The editor's keys, Monaco's as GitVolt's editors had them (the working copy, the merge tool's output): its caret
//! moves (`diff::motion`), its clipboard with nothing selected, its line commands, Tab and Enter by the file's indent.
//! No language rules: GitVolt's Monaco knew languages by name only, so it closed no brackets and Enter kept the line's
//! indent. Esc and the app's own chords (F7, Ctrl+W, Ctrl+S) go on to the app.

use super::EditState;
use crate::app::GitVolt;
use crate::diff::motion::{self, At, Text};
use crate::ui::input::EditKind;
use gpui::*;
use ropey::Rope;
use std::borrow::Cow;

actions!(
    code_editor,
    [
        Left,
        Right,
        Up,
        Down,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        WordLeft,
        WordRight,
        SelectWordLeft,
        SelectWordRight,
        Home,
        End,
        SelectHome,
        SelectEnd,
        LineStart,
        SelectLineStart,
        DocStart,
        DocEnd,
        SelectDocStart,
        SelectDocEnd,
        PageUp,
        PageDown,
        SelectPageUp,
        SelectPageDown,
        ScrollUp,
        ScrollDown,
        ScrollPageUp,
        ScrollPageDown,
        SelectAll,
        Copy,
        Cut,
        Paste,
        Undo,
        Redo,
        Backspace,
        Delete,
        DeleteWordLeft,
        DeleteWordRight,
        Tab,
        Outdent,
        Enter,
        InsertLineBelow,
        InsertLineAbove,
        MoveLinesUp,
        MoveLinesDown,
        CopyLinesUp,
        CopyLinesDown,
        DeleteLines,
        ExpandLineSelection,
    ]
);

/// The editor's key context: its keys, not a field's.
pub(crate) const CONTEXT: &str = "CodeEditor";

/// Monaco's keys (VS Code's): Ctrl on Linux and Windows; on macOS Cmd for the clipboard, undo and the line ends, Alt for
/// words, and Ctrl for the Emacs-style moves and deletes.
pub(crate) fn bind_keys(cx: &mut App) {
    bind_keys_on(cx, cfg!(target_os = "macos"));
}

pub(crate) fn bind_keys_on(cx: &mut App, mac: bool) {
    let c = Some(CONTEXT);
    macro_rules! m {
        ($key:literal) => {
            if mac { concat!("cmd-", $key) } else { concat!("ctrl-", $key) }
        };
    }
    macro_rules! w {
        ($key:literal) => {
            if mac { concat!("alt-", $key) } else { concat!("ctrl-", $key) }
        };
    }
    cx.bind_keys([
        KeyBinding::new("left", Left, c),
        KeyBinding::new("right", Right, c),
        KeyBinding::new("up", Up, c),
        KeyBinding::new("down", Down, c),
        KeyBinding::new("shift-left", SelectLeft, c),
        KeyBinding::new("shift-right", SelectRight, c),
        KeyBinding::new("shift-up", SelectUp, c),
        KeyBinding::new("shift-down", SelectDown, c),
        KeyBinding::new(w!("left"), WordLeft, c),
        KeyBinding::new(w!("right"), WordRight, c),
        KeyBinding::new(w!("shift-left"), SelectWordLeft, c),
        KeyBinding::new(w!("shift-right"), SelectWordRight, c),
        KeyBinding::new("home", Home, c),
        KeyBinding::new("end", End, c),
        KeyBinding::new("shift-home", SelectHome, c),
        KeyBinding::new("shift-end", SelectEnd, c),
        KeyBinding::new("pageup", PageUp, c),
        KeyBinding::new("pagedown", PageDown, c),
        KeyBinding::new("shift-pageup", SelectPageUp, c),
        KeyBinding::new("shift-pagedown", SelectPageDown, c),
        KeyBinding::new(m!("a"), SelectAll, c),
        KeyBinding::new(m!("c"), Copy, c),
        KeyBinding::new(m!("x"), Cut, c),
        KeyBinding::new(m!("v"), Paste, c),
        KeyBinding::new(m!("z"), Undo, c),
        KeyBinding::new(m!("shift-z"), Redo, c),
        KeyBinding::new("backspace", Backspace, c),
        KeyBinding::new("shift-backspace", Backspace, c),
        KeyBinding::new("delete", Delete, c),
        KeyBinding::new(w!("backspace"), DeleteWordLeft, c),
        KeyBinding::new(w!("delete"), DeleteWordRight, c),
        KeyBinding::new("tab", Tab, c),
        KeyBinding::new("shift-tab", Outdent, c),
        KeyBinding::new("enter", Enter, c),
        KeyBinding::new("shift-enter", Enter, c),
        KeyBinding::new(m!("enter"), InsertLineBelow, c),
        KeyBinding::new(m!("shift-enter"), InsertLineAbove, c),
        KeyBinding::new("alt-up", MoveLinesUp, c),
        KeyBinding::new("alt-down", MoveLinesDown, c),
        KeyBinding::new("shift-alt-up", CopyLinesUp, c),
        KeyBinding::new("shift-alt-down", CopyLinesDown, c),
        KeyBinding::new(m!("shift-k"), DeleteLines, c),
        KeyBinding::new(m!("l"), ExpandLineSelection, c),
    ]);
    if mac {
        cx.bind_keys([
            KeyBinding::new("cmd-left", Home, c),
            KeyBinding::new("cmd-right", End, c),
            KeyBinding::new("cmd-shift-left", SelectHome, c),
            KeyBinding::new("cmd-shift-right", SelectEnd, c),
            KeyBinding::new("cmd-up", DocStart, c),
            KeyBinding::new("cmd-down", DocEnd, c),
            KeyBinding::new("cmd-shift-up", SelectDocStart, c),
            KeyBinding::new("cmd-shift-down", SelectDocEnd, c),
            KeyBinding::new("ctrl-pageup", ScrollUp, c),
            KeyBinding::new("ctrl-pagedown", ScrollDown, c),
            KeyBinding::new("cmd-pageup", ScrollPageUp, c),
            KeyBinding::new("cmd-pagedown", ScrollPageDown, c),
            // Monaco's on macOS, Ctrl+A among them: the line's start, not the whole diff.
            KeyBinding::new("ctrl-a", LineStart, c),
            KeyBinding::new("ctrl-shift-a", SelectLineStart, c),
            KeyBinding::new("ctrl-e", End, c),
            KeyBinding::new("ctrl-shift-e", SelectEnd, c),
            KeyBinding::new("ctrl-b", Left, c),
            KeyBinding::new("ctrl-f", Right, c),
            KeyBinding::new("ctrl-p", Up, c),
            KeyBinding::new("ctrl-n", Down, c),
            KeyBinding::new("ctrl-h", Backspace, c),
            KeyBinding::new("ctrl-backspace", Backspace, c),
            KeyBinding::new("ctrl-d", Delete, c),
            KeyBinding::new("ctrl-delete", Delete, c),
        ]);
    } else {
        cx.bind_keys([
            KeyBinding::new("ctrl-home", DocStart, c),
            KeyBinding::new("ctrl-end", DocEnd, c),
            KeyBinding::new("ctrl-shift-home", SelectDocStart, c),
            KeyBinding::new("ctrl-shift-end", SelectDocEnd, c),
            KeyBinding::new("ctrl-up", ScrollUp, c),
            KeyBinding::new("ctrl-down", ScrollDown, c),
            KeyBinding::new("alt-pageup", ScrollPageUp, c),
            KeyBinding::new("alt-pagedown", ScrollPageDown, c),
            KeyBinding::new("ctrl-y", Redo, c),
            KeyBinding::new("ctrl-insert", Copy, c),
            KeyBinding::new("shift-insert", Paste, c),
            KeyBinding::new("shift-delete", Cut, c),
        ]);
    }
}

/// A rope's lines, without their breaks.
pub(crate) struct RopeLines<'a>(pub(crate) &'a Rope);

impl Text for RopeLines<'_> {
    fn count(&self) -> usize {
        self.0.len_lines()
    }
    fn line(&self, n: usize) -> Cow<'_, str> {
        match Cow::<str>::from(self.0.line(n)) {
            Cow::Borrowed(s) => Cow::Borrowed(s.strip_suffix('\n').unwrap_or(s)),
            Cow::Owned(mut s) => {
                if s.ends_with('\n') {
                    s.pop();
                }
                Cow::Owned(s)
            }
        }
    }
    fn len(&self, n: usize) -> usize {
        let end = if n + 1 < self.0.len_lines() { self.0.line_to_byte(n + 1) - 1 } else { self.0.len_bytes() };
        end - self.0.line_to_byte(n)
    }
}

/// A file's indentation, as Monaco guessed it (`detectIndentation`) and GitVolt kept it (`modelTabOptions`): spaces
/// `size` at a time, or tabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Indent {
    pub(crate) spaces: bool,
    pub(crate) size: usize,
}

impl Indent {
    /// Monaco's `guessIndentation`, simplified: tabs if more lines start with one than with spaces; else the step most
    /// lines indent by from the line before (2, 4, 6, 8, 3, 5 or 7), 4 when none does.
    pub(crate) fn guess(text: &Rope) -> Self {
        let (mut tabs, mut spaces) = (0usize, 0usize);
        let mut steps = [0usize; 9];
        let mut prev = 0usize;
        for line in text.lines().take(10_000) {
            let lead: String = line.chars().take_while(|c| *c == ' ' || *c == '\t').collect();
            if line.chars().all(char::is_whitespace) {
                continue;
            }
            if lead.starts_with('\t') {
                tabs += 1;
            } else if lead.len() > 1 {
                spaces += 1;
            }
            let width = if lead.contains('\t') { prev } else { lead.len() };
            let step = width.abs_diff(prev);
            if (1..=8).contains(&step) {
                steps[step] += 1;
            }
            prev = width;
        }
        if tabs > spaces {
            return Self { spaces: false, size: crate::metrics::tab_size() };
        }
        let mut size = 4;
        let mut best = 0;
        for s in [2, 4, 6, 8, 3, 5, 7] {
            if steps[s] > best {
                (best, size) = (steps[s], s);
            }
        }
        if size == 4 && steps[4] > 0 && steps[2] > 0 && steps[2] >= steps[4] / 2 {
            size = 2;
        }
        Self { spaces: true, size }
    }

    /// One step's width.
    fn unit(&self) -> usize {
        if self.spaces { self.size } else { crate::metrics::tab_size() }
    }

    /// Whitespace `width` columns wide, in tabs or spaces (`normalizeIndentation`).
    fn of_width(&self, width: usize) -> String {
        if self.spaces {
            " ".repeat(width)
        } else {
            let tab = crate::metrics::tab_size();
            "\t".repeat(width / tab) + &" ".repeat(width % tab)
        }
    }
}

fn leading(line: &str) -> &str {
    &line[..line.len() - line.trim_start_matches([' ', '\t']).len()]
}

impl EditState {
    pub(crate) fn text(&self) -> RopeLines<'_> {
        RopeLines(&self.buffer.text)
    }

    pub(crate) fn at(&self, offset: usize) -> At {
        let (line, byte) = self.line_col(offset);
        At::new(line, byte)
    }

    pub(crate) fn offset(&self, at: At) -> usize {
        if at.line >= self.lines() {
            return self.buffer.len();
        }
        let r = self.line_range(at.line);
        (r.start + at.byte).min(r.end)
    }

    /// The caret, and the selection's other end.
    pub(crate) fn head(&self) -> usize {
        self.buffer.caret()
    }

    pub(crate) fn anchor(&self) -> usize {
        if self.buffer.reversed { self.buffer.sel.end } else { self.buffer.sel.start }
    }

    pub(crate) fn select(&mut self, anchor: usize, head: usize) {
        self.buffer.move_to(anchor);
        self.buffer.select_to(head);
    }

    /// Where the caret goes for a move: from the selection's start or end where Monaco collapses it.
    fn moved(&mut self, select: bool, vertical: bool, page: usize, to: Move) {
        let (from, upto) = (self.buffer.sel.start, self.buffer.sel.end);
        let has = from != upto;
        let tab = crate::metrics::tab_size();
        let t = RopeLines(&self.buffer.text);
        let head = self.at(self.head());
        if !vertical {
            self.want_col = None;
        }
        let mut want = self.want_col;
        let at = match to {
            Move::Left if has && !select => self.at(from),
            Move::Right if has && !select => self.at(upto),
            Move::Left => motion::left(&t, head),
            Move::Right => motion::right(&t, head),
            Move::Up if has && !select => motion::vertical(&t, self.at(from), -1, &mut want, tab),
            Move::Down if has && !select => motion::vertical(&t, self.at(upto), 1, &mut want, tab),
            Move::Up => motion::vertical(&t, head, -1, &mut want, tab),
            Move::Down => motion::vertical(&t, head, 1, &mut want, tab),
            Move::PageUp => motion::vertical(&t, head, -(page as isize), &mut want, tab),
            Move::PageDown => motion::vertical(&t, head, page as isize, &mut want, tab),
            Move::WordLeft => motion::word_left(&t, head),
            Move::WordRight => motion::word_right(&t, head),
            Move::Home => At::new(head.line, motion::home(&t.line(head.line), head.byte)),
            Move::End => At::new(head.line, t.len(head.line)),
            Move::LineStart => At::new(head.line, 0),
            Move::DocStart => At::default(),
            Move::DocEnd => {
                let last = t.count() - 1;
                At::new(last, t.len(last))
            }
        };
        let at = self.offset(at);
        if select {
            self.buffer.select_to(at);
        } else {
            self.buffer.move_to(at);
        }
        self.want_col = if vertical { want } else { None };
    }

    /// A double click's word at `offset` (`motion::word_at`).
    pub(crate) fn word_range(&mut self, offset: usize) -> std::ops::Range<usize> {
        let at = self.at(offset);
        let (s, e) = motion::word_at(&self.text().line(at.line), at.byte);
        self.buffer.reversed = false;
        self.offset(At::new(at.line, s))..self.offset(At::new(at.line, e))
    }

    /// A triple click's line at `offset`, its break with it.
    pub(crate) fn line_with_break(&mut self, offset: usize) -> std::ops::Range<usize> {
        let (s, e) = motion::line_select(&self.text(), self.at(offset).line);
        self.buffer.reversed = false;
        self.offset(s)..self.offset(e)
    }

    /// The lines the selection touches.
    fn sel_lines(&self) -> (usize, usize) {
        motion::lines_of(self.at(self.buffer.sel.start), self.at(self.buffer.sel.end))
    }

    /// Replaces `range` as one undo step, then puts the selection at `anchor`..`head` of the new text.
    fn edit_then(&mut self, range: std::ops::Range<usize>, text: &str, anchor: At, head: At) {
        self.buffer.apply_ops(&[(range, text.to_string())]);
        let (a, h) = (self.offset(anchor), self.offset(head));
        self.select(a, h);
        self.want_col = None;
    }

    /// The selection's ends as places, anchor first.
    fn ends(&self) -> (At, At) {
        (self.at(self.anchor()), self.at(self.head()))
    }

    /// Backspace: the selection, or back to the previous indent stop inside the indent, else to `motion::backspace`
    /// (the line break at a line's start).
    fn backspace(&mut self) -> bool {
        let range = if self.buffer.sel.is_empty() {
            let caret = self.head();
            let at = self.at(caret);
            let back = if at.byte == 0 {
                caret.saturating_sub(1)
            } else {
                let line = self.text().line(at.line).into_owned();
                let to = motion::unindent(&line, at.byte, self.indent.size, crate::metrics::tab_size())
                    .unwrap_or_else(|| motion::backspace(&line, at.byte));
                self.offset(At::new(at.line, to))
            };
            back..caret
        } else {
            self.buffer.sel.clone()
        };
        if range.is_empty() {
            return false;
        }
        self.buffer.replace(Some(range), "", EditKind::Deleting);
        self.want_col = None;
        true
    }

    /// Ctrl+Backspace and Ctrl+Delete: the selection, or to where Monaco's word deletion goes.
    fn delete_word(&mut self, right: bool) -> bool {
        let range = if self.buffer.sel.is_empty() {
            let at = self.at(self.head());
            let to = if right {
                motion::delete_word_right(&self.text(), at)
            } else {
                motion::delete_word_left(&self.text(), at)
            };
            let Some(to) = to else { return false };
            let (a, b) = (self.offset(at), self.offset(to));
            a.min(b)..a.max(b)
        } else {
            self.buffer.sel.clone()
        };
        if range.is_empty() {
            return false;
        }
        self.buffer.replace(Some(range), "", EditKind::Deleting);
        self.want_col = None;
        true
    }

    /// Tab: with nothing selected, spaces to the next stop (or a tab); a blank line takes an indent first; a selection
    /// within a line is replaced by them; one over lines indents each line.
    fn tab(&mut self) -> bool {
        let (anchor, head) = self.ends();
        let (from, to) = (anchor.min(head), anchor.max(head));
        let tab = crate::metrics::tab_size();
        let line = self.text().line(from.line).into_owned();
        let whole = from.byte == 0 && to.byte == line.len();
        if from == to && line.trim_start_matches([' ', '\t']).is_empty() {
            let unit = self.indent.of_width(self.indent.unit());
            if !line.starts_with(&unit) {
                let r = self.line_range(from.line);
                let end = At::new(from.line, unit.len());
                self.edit_then(r, &unit, end, end);
                return true;
            }
        }
        if from.line == to.line && (from == to || !whole) {
            let col = motion::visible(&line, from.byte, tab);
            let text = if self.indent.spaces {
                let unit = self.indent.unit();
                " ".repeat(unit - col % unit)
            } else {
                "\t".to_string()
            };
            self.buffer.replace(None, &text, EditKind::Other);
            self.want_col = None;
            return true;
        }
        self.shift(false)
    }

    /// Tab over lines, or Shift+Tab: each line's indent to the next stop, or the one before (`ShiftCommand`). One line's
    /// indent is given even when it's blank; across lines, empty ones stay.
    fn shift(&mut self, back: bool) -> bool {
        let (anchor, head) = self.ends();
        let (first, last) = motion::lines_of(anchor.min(head), anchor.max(head));
        let tab = crate::metrics::tab_size();
        let unit = self.indent.unit();
        let mut ops = Vec::new();
        let mut moved = vec![(0usize, 0isize); last - first + 1];
        for n in first..=last {
            let line = self.text().line(n).into_owned();
            let lead = leading(&line);
            if back && lead.is_empty() || !back && line.is_empty() && first != last {
                continue;
            }
            let width = motion::visible(&line, lead.len(), tab);
            let to = if back { width.saturating_sub(1) / unit * unit } else { (width / unit + 1) * unit };
            let to = if back && width == 0 { 0 } else { to };
            let new = self.indent.of_width(to);
            if new == lead {
                continue;
            }
            let start = self.line_range(n).start;
            moved[n - first] = (lead.len(), new.len() as isize - lead.len() as isize);
            ops.push((start..start + lead.len(), new));
        }
        if ops.is_empty() {
            return false;
        }
        // A place after the indent moves with the text; inside it, to the indent's new end. A selection's start at a
        // line's start stays there, so whole lines stay selected.
        let place = |at: At, start_stays: bool| {
            let Some(&(lead, delta)) = at.line.checked_sub(first).and_then(|i| moved.get(i)) else { return at };
            if start_stays && at.byte == 0 {
                at
            } else if at.byte >= lead {
                At::new(at.line, (at.byte as isize + delta) as usize)
            } else {
                At::new(at.line, (lead as isize + delta) as usize)
            }
        };
        let selecting = anchor != head;
        let (a, h) = (place(anchor, selecting && anchor <= head), place(head, selecting && head < anchor));
        self.buffer.apply_ops(&ops);
        let (a, h) = (self.offset(a), self.offset(h));
        self.select(a, h);
        self.want_col = None;
        true
    }

    /// Enter: a line break and the line's indent up to the caret, in the file's tabs or spaces.
    fn enter(&mut self) -> bool {
        let from = self.at(self.buffer.sel.start);
        let line = self.text().line(from.line).into_owned();
        let lead = &leading(&line)[..from.byte.min(leading(&line).len())];
        let width = motion::visible(lead, lead.len(), crate::metrics::tab_size());
        let text = format!("\n{}", self.indent.of_width(width));
        self.buffer.replace(None, &text, EditKind::Other);
        self.want_col = None;
        true
    }

    /// Ctrl+Enter, Ctrl+Shift+Enter: a line below or above the caret's, with its indent; the caret on it.
    fn insert_line(&mut self, below: bool) -> bool {
        let n = self.at(self.head()).line;
        if !below && n == 0 {
            self.edit_then(0..0, "\n", At::default(), At::default());
            return true;
        }
        let of = if below { n } else { n - 1 };
        let line = self.text().line(of).into_owned();
        let width = motion::visible(leading(&line), leading(&line).len(), crate::metrics::tab_size());
        let indent = self.indent.of_width(width);
        let end = self.line_range(of).end;
        let at = At::new(of + 1, indent.len());
        self.edit_then(end..end, &format!("\n{indent}"), at, at);
        true
    }

    /// Alt+↑/↓: the selection's lines trade places with the line above or below; the selection goes with them.
    fn move_lines(&mut self, down: bool) -> bool {
        let (first, last) = self.sel_lines();
        if !down && first == 0 || down && last + 1 >= self.lines() {
            return false;
        }
        let t = self.text();
        let block: Vec<String> = (first..=last).map(|n| t.line(n).into_owned()).collect();
        let (range, text) = if down {
            let below = t.line(last + 1).into_owned();
            (self.line_range(first).start..self.line_range(last + 1).end, format!("{below}\n{}", block.join("\n")))
        } else {
            let above = t.line(first - 1).into_owned();
            (self.line_range(first - 1).start..self.line_range(last).end, format!("{}\n{above}", block.join("\n")))
        };
        let (anchor, head) = self.ends();
        let shift = |a: At| if down { At::new(a.line + 1, a.byte) } else { At::new(a.line - 1, a.byte) };
        self.edit_then(range, &text, shift(anchor), shift(head));
        true
    }

    /// Shift+Alt+↑/↓: the selection's lines again, above or below; the selection on the lower copy going down.
    fn copy_lines(&mut self, down: bool) -> bool {
        let (first, last) = self.sel_lines();
        let t = self.text();
        let block: Vec<String> = (first..=last).map(|n| t.line(n).into_owned()).collect();
        let end = self.line_range(last).end;
        let (anchor, head) = self.ends();
        let by = if down { last - first + 1 } else { 0 };
        let shift = |a: At| At::new(a.line + by, a.byte);
        self.edit_then(end..end, &format!("\n{}", block.join("\n")), shift(anchor), shift(head));
        true
    }

    /// Ctrl+Shift+K: the selection's lines go; the caret to the line after them, at the column it had.
    fn delete_lines(&mut self) -> bool {
        let (first, last) = self.sel_lines();
        let tab = crate::metrics::tab_size();
        let head = self.at(self.head());
        let col = motion::visible(&self.text().line(head.line), head.byte, tab);
        let count = self.lines();
        let range = if last + 1 < count {
            self.line_range(first).start..self.line_range(last + 1).start
        } else if first > 0 {
            self.line_range(first - 1).end..self.buffer.len()
        } else {
            0..self.buffer.len()
        };
        if range.is_empty() {
            return false;
        }
        let n = if last + 1 < count { first } else { first.saturating_sub(1) };
        self.buffer.apply_ops(&[(range, String::new())]);
        let line = self.text().line(n).into_owned();
        let at = self.offset(At::new(n, motion::at_visible(&line, col, tab)));
        self.buffer.move_to(at);
        self.want_col = None;
        true
    }

    /// What Copy takes: the selection, or with none the caret's line and its break (`emptySelectionClipboard`).
    pub(crate) fn copied(&self) -> (String, bool) {
        if self.buffer.sel.is_empty() {
            let n = self.at(self.head()).line;
            (format!("{}\n", self.text().line(n)), true)
        } else {
            (self.buffer.selected().into_owned(), false)
        }
    }

    /// Cut with nothing selected: the caret's line, its break with it (the one before, on the last line).
    fn cut_line(&mut self) -> bool {
        let n = self.at(self.head()).line;
        let range = if n + 1 < self.lines() {
            self.line_range(n).start..self.line_range(n + 1).start
        } else if n > 0 {
            self.line_range(n - 1).end..self.buffer.len()
        } else {
            0..self.buffer.len()
        };
        if range.is_empty() {
            return false;
        }
        self.buffer.replace(Some(range), "", EditKind::Other);
        self.want_col = None;
        true
    }

    /// Paste: what a copy with nothing selected took goes in above the caret's line, as Monaco's `pasteOnNewLine`.
    fn paste(&mut self, text: &str, whole_line: bool) -> bool {
        if whole_line && self.buffer.sel.is_empty() && text.find('\n') == Some(text.len() - 1) {
            let start = self.line_range(self.at(self.head()).line).start;
            self.buffer.apply_ops(&[(start..start, text.to_string())]);
        } else {
            self.buffer.replace(None, text, EditKind::Other);
        }
        self.want_col = None;
        true
    }
}

#[derive(Clone, Copy)]
enum Move {
    Left,
    Right,
    Up,
    Down,
    PageUp,
    PageDown,
    WordLeft,
    WordRight,
    Home,
    End,
    LineStart,
    DocStart,
    DocEnd,
}

impl GitVolt {
    /// Lines a page moves by: what the editor shows, less two (Monaco's `pageSize`).
    pub(crate) fn editor_page(&self) -> usize {
        let Some(tab) = self.tabs.get(self.active) else { return 1 };
        let height = match tab.merge_shown() {
            Some(m) => m.output.as_ref().map_or(0., |o| o.view.height()),
            None => tab.diff.as_ref().map_or(0., |d| d.layout.height),
        };
        ((height / crate::metrics::line_h()).floor() as usize).saturating_sub(2).max(1)
    }

    fn caret_move(&mut self, select: bool, to: Move, cx: &mut Context<Self>) {
        let vertical = matches!(to, Move::Up | Move::Down | Move::PageUp | Move::PageDown);
        let page = self.editor_page();
        self.with_edit(cx, |e| {
            e.moved(select, vertical, page, to);
            false
        });
    }

    /// Ctrl+↑/↓ (a line) and Alt+PageUp/PageDown (a page): the view moves `lines`, the caret stays where it is.
    fn editor_scroll(&mut self, lines: isize, cx: &mut Context<Self>) {
        let by = lines as f32 * crate::metrics::line_h();
        if let Some(m) = self.tabs.get_mut(self.active).and_then(crate::app::Tab::merge_shown_mut) {
            if let Some(o) = m.output.as_mut() {
                o.view.scroll_by(by);
            }
            m.sync_scroll(2);
            cx.notify();
            return;
        }
        self.scroll_diff(lines as f32, cx);
    }

    fn editor_copy(&mut self, cut: bool, cx: &mut Context<Self>) {
        let Some(edit) = self.active_edit() else { return };
        let (text, line) = edit.copied();
        self.line_copy = line.then(|| text.clone());
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        if cut {
            self.with_edit(cx, |e| {
                if e.buffer.sel.is_empty() {
                    return e.cut_line();
                }
                e.buffer.replace(None, "", EditKind::Other);
                true
            });
        }
    }

    fn editor_paste(&mut self, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|i| i.text()) else { return };
        let whole_line = self.line_copy.as_deref() == Some(text.as_str());
        self.with_edit(cx, |e| e.paste(&text, whole_line));
    }

    /// The editor's key bindings, while its keyboard is on the diff's text or the merge tool's output.
    pub(crate) fn editor_keys(el: Stateful<Div>, cx: &mut Context<GitVolt>) -> Stateful<Div> {
        let mv = |select: bool, to: Move| {
            move |this: &mut GitVolt, cx: &mut Context<GitVolt>| this.caret_move(select, to, cx)
        };
        let edit =
            |f: fn(&mut EditState) -> bool| move |this: &mut GitVolt, cx: &mut Context<GitVolt>| this.with_edit(cx, f);
        macro_rules! on {
            ($el:expr, $action:ty, $f:expr) => {{
                let f = $f;
                $el.on_action(cx.listener(move |this, _: &$action, _, cx| f(this, cx)))
            }};
        }
        let el = el.key_context(CONTEXT);
        let el = on!(el, Left, mv(false, Move::Left));
        let el = on!(el, Right, mv(false, Move::Right));
        let el = on!(el, Up, mv(false, Move::Up));
        let el = on!(el, Down, mv(false, Move::Down));
        let el = on!(el, SelectLeft, mv(true, Move::Left));
        let el = on!(el, SelectRight, mv(true, Move::Right));
        let el = on!(el, SelectUp, mv(true, Move::Up));
        let el = on!(el, SelectDown, mv(true, Move::Down));
        let el = on!(el, WordLeft, mv(false, Move::WordLeft));
        let el = on!(el, WordRight, mv(false, Move::WordRight));
        let el = on!(el, SelectWordLeft, mv(true, Move::WordLeft));
        let el = on!(el, SelectWordRight, mv(true, Move::WordRight));
        let el = on!(el, Home, mv(false, Move::Home));
        let el = on!(el, End, mv(false, Move::End));
        let el = on!(el, SelectHome, mv(true, Move::Home));
        let el = on!(el, SelectEnd, mv(true, Move::End));
        let el = on!(el, DocStart, mv(false, Move::DocStart));
        let el = on!(el, DocEnd, mv(false, Move::DocEnd));
        let el = on!(el, SelectDocStart, mv(true, Move::DocStart));
        let el = on!(el, SelectDocEnd, mv(true, Move::DocEnd));
        let el = on!(el, PageUp, mv(false, Move::PageUp));
        let el = on!(el, PageDown, mv(false, Move::PageDown));
        let el = on!(el, SelectPageUp, mv(true, Move::PageUp));
        let el = on!(el, SelectPageDown, mv(true, Move::PageDown));
        let el = on!(el, LineStart, mv(false, Move::LineStart));
        let el = on!(el, SelectLineStart, mv(true, Move::LineStart));
        let el = on!(el, ScrollUp, |this: &mut GitVolt, cx: &mut Context<GitVolt>| this.editor_scroll(-1, cx));
        let el = on!(el, ScrollDown, |this: &mut GitVolt, cx: &mut Context<GitVolt>| this.editor_scroll(1, cx));
        let el = on!(el, ScrollPageUp, |this: &mut GitVolt, cx: &mut Context<GitVolt>| {
            let page = this.editor_page() as isize;
            this.editor_scroll(-page, cx)
        });
        let el = on!(el, ScrollPageDown, |this: &mut GitVolt, cx: &mut Context<GitVolt>| {
            let page = this.editor_page() as isize;
            this.editor_scroll(page, cx)
        });
        let el = on!(
            el,
            SelectAll,
            edit(|e| {
                e.buffer.select_all();
                false
            })
        );
        let el = on!(el, Copy, |this: &mut GitVolt, cx: &mut Context<GitVolt>| this.editor_copy(false, cx));
        let el = on!(el, Cut, |this: &mut GitVolt, cx: &mut Context<GitVolt>| this.editor_copy(true, cx));
        let el = on!(el, Paste, |this: &mut GitVolt, cx: &mut Context<GitVolt>| this.editor_paste(cx));
        let el = on!(el, Undo, edit(|e| e.buffer.undo()));
        let el = on!(el, Redo, edit(|e| e.buffer.redo()));
        let el = on!(el, Backspace, edit(EditState::backspace));
        let el = on!(
            el,
            Delete,
            edit(|e| {
                let range = if e.buffer.sel.is_empty() {
                    let caret = e.head();
                    caret..e.buffer.next_grapheme(caret)
                } else {
                    e.buffer.sel.clone()
                };
                if range.is_empty() {
                    return false;
                }
                e.buffer.replace(Some(range), "", EditKind::Deleting);
                e.want_col = None;
                true
            })
        );
        let el = on!(el, DeleteWordLeft, edit(|e| e.delete_word(false)));
        let el = on!(el, DeleteWordRight, edit(|e| e.delete_word(true)));
        let el = on!(el, Tab, edit(EditState::tab));
        let el = on!(el, Outdent, edit(|e| e.shift(true)));
        let el = on!(el, Enter, edit(EditState::enter));
        let el = on!(el, InsertLineBelow, edit(|e| e.insert_line(true)));
        let el = on!(el, InsertLineAbove, edit(|e| e.insert_line(false)));
        let el = on!(el, MoveLinesUp, edit(|e| e.move_lines(false)));
        let el = on!(el, MoveLinesDown, edit(|e| e.move_lines(true)));
        let el = on!(el, CopyLinesUp, edit(|e| e.copy_lines(false)));
        let el = on!(el, CopyLinesDown, edit(|e| e.copy_lines(true)));
        let el = on!(el, DeleteLines, edit(EditState::delete_lines));
        on!(
            el,
            ExpandLineSelection,
            edit(|e| {
                let (from, to) = (e.at(e.buffer.sel.start), e.at(e.buffer.sel.end));
                let (s, h) = motion::expand_line(&e.text(), from, to);
                let (s, h) = (e.offset(s), e.offset(h));
                e.select(s, h);
                false
            })
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    /// An editor over `text`, `|` the caret and `[`..`]` a selection (the caret at `]`; `]`..`[` puts it at the start).
    fn ed(cx: &mut App, text: &str) -> EditState {
        let plain: String = text.chars().filter(|c| !matches!(c, '|' | '[' | ']')).collect();
        let mut e = EditState::new(&plain, None, "h".into(), "/w".into(), cx);
        let mut at = Vec::new();
        let mut n = 0;
        for c in text.chars() {
            match c {
                '|' | '[' | ']' => at.push((c, n)),
                _ => n += c.len_utf8(),
            }
        }
        match at.as_slice() {
            [('|', a)] => e.buffer.move_to(*a),
            [('[', a), (']', b)] => e.select(*a, *b),
            [(']', a), ('[', b)] => e.select(*b, *a),
            _ => {}
        }
        e
    }

    /// The text with the caret and selection marked as `ed` reads them.
    fn shown(e: &EditState) -> String {
        let mut t = e.buffer.text.to_string();
        let (a, h) = (e.anchor(), e.head());
        if a == h {
            t.insert(h, '|');
        } else if a < h {
            t.insert(h, ']');
            t.insert(a, '[');
        } else {
            t.insert(a, '[');
            t.insert(h, ']');
        }
        t
    }

    fn run(cx: &mut App, text: &str, f: impl FnOnce(&mut EditState) -> bool) -> String {
        let mut e = ed(cx, text);
        e.indent = Indent::guess(&e.buffer.text);
        f(&mut e);
        shown(&e)
    }

    #[gpui::test]
    fn moves_go_as_monacos(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let mv = |cx: &mut App, text: &str, select: bool, to: Move| {
                run(cx, text, |e| {
                    e.moved(select, false, 1, to);
                    false
                })
            };
            assert_eq!(mv(cx, "    let x|", false, Move::Home), "    |let x");
            assert_eq!(mv(cx, "    |let x", false, Move::Home), "|    let x");
            assert_eq!(mv(cx, "    let x|", true, Move::Home), "    ]let x[");
            assert_eq!(mv(cx, "foo.bar|", false, Move::WordLeft), "foo.|bar");
            assert_eq!(mv(cx, "foo.|bar", false, Move::WordLeft), "|foo.bar", "a lone dot is skipped");
            assert_eq!(mv(cx, "|foo.bar", false, Move::WordRight), "foo|.bar");
            assert_eq!(mv(cx, "a|\nb", false, Move::WordRight), "a\nb|", "past the line's end, the next word's end");
            assert_eq!(mv(cx, "a[bc]d", false, Move::Left), "a|bcd", "← with a selection: its start");
            assert_eq!(mv(cx, "a[bc]d", false, Move::Right), "abc|d");
            assert_eq!(mv(cx, "x\nab|c\ny", false, Move::DocEnd), "x\nabc\ny|");
            assert_eq!(mv(cx, "x\nab|c\ny", true, Move::DocStart), "]x\nab[c\ny");
            let v = |cx: &mut App, text: &str, to: Move, page: usize| {
                run(cx, text, |e| {
                    e.moved(false, true, page, to);
                    false
                })
            };
            assert_eq!(
                v(cx, "one\n[two\nthr]ee\nfour", Move::Up, 1),
                "|one\ntwo\nthree\nfour",
                "↑ from the selection's start"
            );
            assert_eq!(v(cx, "one\n[two\nthr]ee\nfour", Move::Down, 1), "one\ntwo\nthree\nfou|r", "↓ from its end");
            assert_eq!(v(cx, "a|\nb\nc\nd\ne", Move::PageDown, 3), "a\nb\nc\nd|\ne");
            assert_eq!(v(cx, "a\nb\nc|\nd\ne", Move::PageUp, 9), "|a\nb\nc\nd\ne", "past the top: the start");
        });
    }

    #[gpui::test]
    fn tab_and_shift_tab_indent_by_the_files_step(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let tab = |cx: &mut App, t: &str| run(cx, t, EditState::tab);
            let back = |cx: &mut App, t: &str| run(cx, t, |e| e.shift(true));
            // A file indented by two: Tab goes to the next stop of two.
            assert_eq!(tab(cx, "a\n  b\n    c|"), "a\n  b\n    c |");
            assert_eq!(tab(cx, "a\n  b\n   |c"), "a\n  b\n    |c");
            assert_eq!(tab(cx, "if x {\n\tgo();\n\t|\n}"), "if x {\n\tgo();\n\t\t|\n}", "tabs indent with a tab");
            assert_eq!(tab(cx, "x\n|"), "x\n    |", "a blank line takes an indent");
            assert_eq!(tab(cx, "ab[c]d"), "ab  |d", "a selection inside a line is replaced");
            // Over lines: each indented, an empty one left alone, the whole lines still selected.
            assert_eq!(tab(cx, "[a\n\nb\n]c"), "[    a\n\n    b\n]c");
            assert_eq!(tab(cx, "x[yz\nw]"), "    x[yz\n    w]");
            assert_eq!(back(cx, "[    a\n        b]"), "[a\n    b]");
            assert_eq!(back(cx, "  |  a"), "|a", "the caret inside the indent goes to its new end");
            assert_eq!(back(cx, "\t\tx|"), "\tx|");
            assert_eq!(back(cx, "x|"), "x|");
        });
    }

    #[gpui::test]
    fn enter_keeps_the_indent_up_to_the_caret(cx: &mut TestAppContext) {
        cx.update(|cx| {
            assert_eq!(run(cx, "    let x = 1;|", EditState::enter), "    let x = 1;\n    |");
            assert_eq!(
                run(cx, "  |  x", EditState::enter),
                "  \n  |  x",
                "inside the indent, only what's before the caret"
            );
            assert_eq!(run(cx, "\tif x {[ y ]}", EditState::enter), "\tif x {\n\t|}");
            assert_eq!(run(cx, "    a|\n    b", |e| e.insert_line(true)), "    a\n    |\n    b");
            assert_eq!(run(cx, "x\n  a|", |e| e.insert_line(false)), "x\n|\n  a");
            assert_eq!(run(cx, "a|", |e| e.insert_line(false)), "|\na", "above the first line");
        });
    }

    #[gpui::test]
    fn line_commands_move_copy_and_delete_whole_lines(cx: &mut TestAppContext) {
        cx.update(|cx| {
            assert_eq!(run(cx, "one\ntw|o\nthree", |e| e.move_lines(false)), "tw|o\none\nthree");
            assert_eq!(run(cx, "one\ntw|o\nthree", |e| e.move_lines(true)), "one\nthree\ntw|o");
            assert_eq!(
                run(cx, "[one\ntwo\n]three\nfour", |e| e.move_lines(true)),
                "three\n[one\ntwo\n]four",
                "a line only reached stays"
            );
            assert_eq!(run(cx, "o|ne\ntwo", |e| e.move_lines(false)), "o|ne\ntwo", "the first line can't go up");
            assert_eq!(run(cx, "a\nb|", |e| e.copy_lines(true)), "a\nb\nb|");
            assert_eq!(run(cx, "a|\nb", |e| e.copy_lines(false)), "a|\na\nb");
            assert_eq!(run(cx, "[a\nb]", |e| e.copy_lines(true)), "a\nb\n[a\nb]");
            assert_eq!(run(cx, "one\ntwo|\nx", EditState::delete_lines), "one\nx|");
            assert_eq!(
                run(cx, "one\nt|wo", EditState::delete_lines),
                "o|ne",
                "the last line: the one above takes the caret"
            );
            assert_eq!(run(cx, "o|nly", EditState::delete_lines), "|");
        });
    }

    #[gpui::test]
    fn word_deletes_and_backspace_go_as_monacos(cx: &mut TestAppContext) {
        cx.update(|cx| {
            assert_eq!(run(cx, "foo.bar|", |e| e.delete_word(false)), "foo.|");
            assert_eq!(run(cx, "foo   |", |e| e.delete_word(false)), "foo|", "spaces go alone");
            assert_eq!(run(cx, "a\n|b", |e| e.delete_word(false)), "a|b", "at a line's start, its break");
            assert_eq!(run(cx, "|foo bar", |e| e.delete_word(true)), "| bar");
            assert_eq!(run(cx, "x|\n  y", |e| e.delete_word(true)), "x|y", "the break and the next line's indent");
            assert_eq!(run(cx, "e\u{301}|", EditState::backspace), "e|", "the accent alone");
            assert_eq!(run(cx, "a👍🏽|", EditState::backspace), "a|");
            assert_eq!(run(cx, "a\n|", EditState::backspace), "a|");
            // Inside the indent, back to the previous stop of the file's step (Monaco's `useTabStops`).
            assert_eq!(run(cx, "a\n    b\n        |c", EditState::backspace), "a\n    b\n    |c");
            assert_eq!(run(cx, "a\n    b\n      |  c", EditState::backspace), "a\n    b\n    |  c");
            assert_eq!(run(cx, "a\n    b\n     |", EditState::backspace), "a\n    b\n    |", "a blank line too");
            assert_eq!(run(cx, "a\n  b\n  x|", EditState::backspace), "a\n  b\n  |", "past the indent, one");
            assert_eq!(run(cx, "x\n\tb\n\t\t|c", EditState::backspace), "x\n\tb\n\t|c");
        });
    }

    #[gpui::test]
    fn copy_with_nothing_selected_takes_the_line_and_its_paste_goes_above(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let e = ed(cx, "one\nt|wo\nthree");
            assert_eq!(e.copied(), ("two\n".to_string(), true));
            assert_eq!(ed(cx, "o[ne]").copied(), ("ne".to_string(), false));
            assert_eq!(run(cx, "one\nthr|ee", |e| e.paste("two\n", true)), "one\ntwo\nthr|ee");
            assert_eq!(
                run(cx, "one\nthr|ee", |e| e.paste("two\n", false)),
                "one\nthrtwo\n|ee",
                "not from a whole line: at the caret"
            );
            assert_eq!(run(cx, "one\nt|wo\nthree", EditState::cut_line), "one\n|three");
            assert_eq!(run(cx, "one\nt|wo", EditState::cut_line), "one|");
        });
    }

    #[gpui::test]
    fn the_indent_guess_follows_the_file(cx: &mut TestAppContext) {
        let guess = |t: &str| Indent::guess(&Rope::from_str(t));
        let _ = cx;
        assert_eq!(guess("a\n  b\n    c\n  d\n"), Indent { spaces: true, size: 2 });
        assert_eq!(guess("a\n    b\n        c\n"), Indent { spaces: true, size: 4 });
        assert_eq!(guess("a\n\tb\n\t\tc\n  d\n"), Indent { spaces: false, size: crate::metrics::tab_size() });
        assert_eq!(guess("plain\n"), Indent { spaces: true, size: 4 });
    }
}
