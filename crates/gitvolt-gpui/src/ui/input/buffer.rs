//! A field's text, selection, IME composition and undo, in UTF-8 bytes: pure data, tested without a window.

use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

/// What an edit is, for undo: typing runs together; anything else stands alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EditKind {
    Typing,
    Deleting,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Snapshot {
    text: String,
    sel: Range<usize>,
    reversed: bool,
    version: u64,
}

/// A word character, as the browser's word movement sees one.
fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The text, the selection, what the IME is composing, and undo. All offsets are UTF-8 bytes.
#[derive(Debug, Clone, Default)]
pub(crate) struct Buffer {
    pub(crate) text: String,
    pub(crate) sel: Range<usize>,
    /// The caret is at `sel.start`.
    pub(crate) reversed: bool,
    pub(crate) marked: Option<Range<usize>>,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    run: Option<EditKind>,
    multiline: bool,
    /// Which text this is: each edit makes a new one, an undo or redo goes back to an old one.
    version: u64,
    last_version: u64,
    /// The last edit: where, how many bytes went, how many came. `None` after an undo or redo.
    change: Option<(usize, usize, usize)>,
}

impl Buffer {
    pub(crate) fn new(multiline: bool) -> Self {
        Self { multiline, ..Self::default() }
    }

    pub(crate) fn caret(&self) -> usize {
        if self.reversed { self.sel.start } else { self.sel.end }
    }

    pub(crate) fn selected(&self) -> &str {
        &self.text[self.sel.clone()]
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot { text: self.text.clone(), sel: self.sel.clone(), reversed: self.reversed, version: self.version }
    }

    fn restore(&mut self, s: Snapshot) {
        self.text = s.text;
        self.sel = s.sel;
        self.reversed = s.reversed;
        self.marked = None;
        self.version = s.version;
        self.change = None;
    }

    pub(crate) fn version(&self) -> u64 {
        self.version
    }

    /// The edit since this was last asked; `None` when the text came from an undo or a redo.
    pub(crate) fn take_change(&mut self) -> Option<(usize, usize, usize)> {
        self.change.take()
    }

    fn edited(&mut self, start: usize, removed: usize, inserted: usize) {
        self.last_version += 1;
        self.version = self.last_version;
        self.change = Some((start, removed, inserted));
    }

    /// One undoable edit of several ranges, not overlapping, in order; the selection follows its text.
    pub(crate) fn apply_ops(&mut self, ops: &[(Range<usize>, String)]) {
        self.undo.push(self.snapshot());
        self.redo.clear();
        self.run = None;
        let map = |at: usize| {
            let mut delta = 0isize;
            for (r, t) in ops {
                // A caret where text goes in goes after it, as Monaco's does.
                if at == r.start && r.is_empty() {
                    return (at as isize + delta) as usize + t.len();
                }
                if at <= r.start {
                    break;
                }
                if at < r.end {
                    return (r.start as isize + delta) as usize + t.len().min(at - r.start);
                }
                delta += t.len() as isize - r.len() as isize;
            }
            (at as isize + delta) as usize
        };
        let sel = map(self.sel.start)..map(self.sel.end);
        for (r, t) in ops.iter().rev() {
            self.text.replace_range(r.clone(), t);
        }
        self.sel = sel;
        self.marked = None;
        self.last_version += 1;
        self.version = self.last_version;
        self.change = None;
    }

    /// Before an edit: a new undo step, unless it goes on the run before it.
    fn checkpoint(&mut self, kind: EditKind) {
        if kind == EditKind::Other || self.run != Some(kind) {
            self.undo.push(self.snapshot());
            self.redo.clear();
        }
        self.run = Some(kind);
    }

    /// Replaces the whole text: a program setting it, not an edit (undo starts over).
    pub(crate) fn set(&mut self, text: &str) {
        self.text = self.clean(text);
        self.sel = self.text.len()..self.text.len();
        self.reversed = false;
        self.marked = None;
        self.undo.clear();
        self.redo.clear();
        self.run = None;
    }

    /// A field holds one line: a pasted line break becomes a space, as in a browser's `<input>`.
    fn clean(&self, text: &str) -> String {
        if self.multiline {
            return text.replace("\r\n", "\n").replace('\r', "\n");
        }
        let mut out = String::with_capacity(text.len());
        let mut breaking = false;
        for c in text.chars() {
            if c == '\n' || c == '\r' {
                if !breaking {
                    out.push(' ');
                }
                breaking = true;
            } else {
                out.push(c);
                breaking = false;
            }
        }
        out
    }

    /// Replaces `range` (default what's composed, else the selection) with `new`; the caret after it.
    pub(crate) fn replace(&mut self, range: Option<Range<usize>>, new: &str, kind: EditKind) {
        let range = range.or_else(|| self.marked.clone()).unwrap_or_else(|| self.sel.clone());
        let new = self.clean(new);
        if range.is_empty() && new.is_empty() {
            return;
        }
        self.checkpoint(kind);
        self.edited(range.start, range.len(), new.len());
        self.text.replace_range(range.clone(), &new);
        let at = range.start + new.len();
        self.sel = at..at;
        self.reversed = false;
        self.marked = None;
    }

    /// Composition: `new` stands in `range`, marked; `selected` (within `new`) or the caret after it.
    pub(crate) fn replace_marked(&mut self, range: Option<Range<usize>>, new: &str, selected: Option<Range<usize>>) {
        let range = range.or_else(|| self.marked.clone()).unwrap_or_else(|| self.sel.clone());
        self.checkpoint(EditKind::Typing);
        self.edited(range.start, range.len(), new.len());
        self.text.replace_range(range.clone(), new);
        self.marked = (!new.is_empty()).then(|| range.start..range.start + new.len());
        self.sel = match selected {
            Some(s) => range.start + s.start.min(new.len())..range.start + s.end.min(new.len()),
            None => range.start + new.len()..range.start + new.len(),
        };
        self.reversed = false;
    }

    pub(crate) fn move_to(&mut self, at: usize) {
        self.sel = at..at;
        self.reversed = false;
        self.run = None;
    }

    pub(crate) fn select_to(&mut self, at: usize) {
        if self.reversed {
            self.sel.start = at;
        } else {
            self.sel.end = at;
        }
        if self.sel.end < self.sel.start {
            self.reversed = !self.reversed;
            self.sel = self.sel.end..self.sel.start;
        }
        self.run = None;
    }

    pub(crate) fn select_all(&mut self) {
        self.sel = 0..self.text.len();
        self.reversed = false;
        self.run = None;
    }

    pub(crate) fn prev_grapheme(&self, at: usize) -> usize {
        self.text[..at].grapheme_indices(true).next_back().map_or(0, |(i, _)| i)
    }

    pub(crate) fn next_grapheme(&self, at: usize) -> usize {
        self.text[at..].grapheme_indices(true).nth(1).map_or(self.text.len(), |(i, _)| at + i)
    }

    /// Ctrl+←: the start of the word before the caret.
    pub(crate) fn word_left(&self, at: usize) -> usize {
        let mut chars = self.text[..at].char_indices().rev().peekable();
        while chars.peek().is_some_and(|(_, c)| !is_word(*c)) {
            chars.next();
        }
        let mut start = chars.peek().map_or(0, |(i, _)| *i);
        for (i, c) in chars {
            if !is_word(c) {
                break;
            }
            start = i;
        }
        start
    }

    /// Ctrl+→: the end of the word after the caret, as a browser does on Linux and macOS.
    pub(crate) fn word_right(&self, at: usize) -> usize {
        let mut chars = self.text[at..].char_indices().peekable();
        while chars.peek().is_some_and(|(_, c)| !is_word(*c)) {
            chars.next();
        }
        for (i, c) in chars {
            if !is_word(c) {
                return at + i;
            }
        }
        self.text.len()
    }

    /// What a double click takes: the word, the run of spaces or the punctuation mark at `at`.
    pub(crate) fn word_at(&self, at: usize) -> Range<usize> {
        let class = |c: char| {
            if is_word(c) {
                0
            } else if c.is_whitespace() {
                1
            } else {
                2
            }
        };
        let Some(c) = self.text[at..].chars().next().or_else(|| self.text[..at].chars().next_back()) else {
            return at..at;
        };
        let of = class(c);
        if of == 2 {
            let start = if self.text[at..].starts_with(c) { at } else { at - c.len_utf8() };
            return start..start + c.len_utf8();
        }
        let mut start = at;
        for (i, c) in self.text[..at].char_indices().rev() {
            if class(c) != of || c == '\n' {
                break;
            }
            start = i;
        }
        let mut end = at;
        for (i, c) in self.text[at..].char_indices() {
            if class(c) != of || c == '\n' {
                break;
            }
            end = at + i + c.len_utf8();
        }
        start..end
    }

    /// The start and the end of the logical line around `at`.
    pub(crate) fn line_at(&self, at: usize) -> Range<usize> {
        let start = self.text[..at].rfind('\n').map_or(0, |i| i + 1);
        let end = self.text[at..].find('\n').map_or(self.text.len(), |i| at + i);
        start..end
    }

    pub(crate) fn undo(&mut self) -> bool {
        let Some(s) = self.undo.pop() else { return false };
        self.redo.push(self.snapshot());
        self.restore(s);
        self.run = None;
        true
    }

    pub(crate) fn redo(&mut self) -> bool {
        let Some(s) = self.redo.pop() else { return false };
        self.undo.push(self.snapshot());
        self.restore(s);
        self.run = None;
        true
    }

    pub(super) fn to_utf16(&self, offset: usize) -> usize {
        self.text[..offset.min(self.text.len())].encode_utf16().count()
    }

    pub(super) fn utf8_of(&self, offset: usize) -> usize {
        let (mut u8s, mut u16s) = (0, 0);
        for c in self.text.chars() {
            if u16s >= offset {
                break;
            }
            u16s += c.len_utf16();
            u8s += c.len_utf8();
        }
        u8s
    }

    pub(crate) fn range_to_utf16(&self, r: &Range<usize>) -> Range<usize> {
        self.to_utf16(r.start)..self.to_utf16(r.end)
    }

    pub(crate) fn range_from_utf16(&self, r: &Range<usize>) -> Range<usize> {
        self.utf8_of(r.start)..self.utf8_of(r.end)
    }
}
