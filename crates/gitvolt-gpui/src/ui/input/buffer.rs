//! A field's text, selection, IME composition and undo, in UTF-8 bytes: pure data, tested without a window.
//!
//! The text is a rope: an edit in a big file copies a branch of it, not the whole, and an undo step shares
//! all but that branch with the text after it.

use ropey::Rope;
use std::borrow::Cow;
use std::cell::OnceCell;
use std::ops::Range;
use std::sync::Arc;
use unicode_segmentation::{GraphemeCursor, GraphemeIncomplete};

/// What an edit is, for undo: typing runs together, and so does deleting (Monaco's editors); anything else stands alone.
/// A field's deletions are Chromium's (Blink's `TypingCommand`): a run of Backspace or of Delete goes together, typing goes on
/// whatever deletion run is open, and a word deleted starts a step of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EditKind {
    Typing,
    Deleting,
    Other,
    Backspace,
    ForwardDelete,
    WordBack,
    WordForward,
}

#[derive(Debug, Clone)]
struct Snapshot {
    text: Rope,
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
    /// Its lines end at `\n` alone (ropey without `cr_lines`), as `str::split('\n')` ends them.
    pub(crate) text: Rope,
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
    /// The text in one piece, made the first time it's asked for after a change (`flat`).
    flat: OnceCell<Arc<str>>,
}

impl Buffer {
    pub(crate) fn new(multiline: bool) -> Self {
        Self { multiline, ..Self::default() }
    }

    pub(crate) fn caret(&self) -> usize {
        if self.reversed { self.sel.start } else { self.sel.end }
    }

    /// The text's length in bytes.
    pub(crate) fn len(&self) -> usize {
        self.text.len_bytes()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.text.len_bytes() == 0
    }

    /// The whole text in one piece, for what takes a `&str`: a field's owner, a save, a comparison. Made once after a
    /// change, the first time it's asked for; a big file's keystroke doesn't ask.
    pub(crate) fn flat(&self) -> &str {
        self.flat_arc()
    }

    /// `flat`, shared: a field's layout takes it each frame without a copy.
    pub(crate) fn flat_arc(&self) -> &Arc<str> {
        self.flat.get_or_init(|| self.text.to_string().into())
    }

    /// The bytes in `r`, borrowed when they lie in one of the rope's chunks.
    pub(crate) fn slice(&self, r: Range<usize>) -> Cow<'_, str> {
        self.text.byte_slice(r).into()
    }

    pub(crate) fn selected(&self) -> Cow<'_, str> {
        self.slice(self.sel.clone())
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot { text: self.text.clone(), sel: self.sel.clone(), reversed: self.reversed, version: self.version }
    }

    fn restore(&mut self, s: Snapshot) {
        self.text = s.text;
        self.flat.take();
        self.sel = s.sel;
        self.reversed = s.reversed;
        self.marked = None;
        self.version = s.version;
        self.change = None;
    }

    /// `String::replace_range`, on the rope.
    fn splice(&mut self, r: Range<usize>, new: &str) {
        let start = self.text.byte_to_char(r.start);
        if !r.is_empty() {
            self.text.remove(start..self.text.byte_to_char(r.end));
        }
        if !new.is_empty() {
            self.text.insert(start, new);
        }
        self.flat.take();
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
            self.splice(r.clone(), t);
        }
        self.sel = sel;
        self.marked = None;
        self.last_version += 1;
        self.version = self.last_version;
        self.change = None;
    }

    /// Before an edit: a new undo step, unless it goes on the run before it.
    fn checkpoint(&mut self, kind: EditKind) {
        use EditKind::*;
        let joins = matches!(
            (kind, self.run),
            (Typing, Some(Typing | Backspace | ForwardDelete | WordBack | WordForward))
                | (Backspace, Some(Backspace | WordBack))
                | (ForwardDelete, Some(ForwardDelete | WordForward))
                | (Deleting, Some(Deleting))
        );
        if !joins {
            self.undo.push(self.snapshot());
            self.redo.clear();
        }
        self.run = Some(kind);
    }

    /// Replaces the whole text: a program setting it, not an edit (undo starts over).
    pub(crate) fn set(&mut self, text: &str) {
        self.text = Rope::from_str(&self.clean(text));
        self.flat.take();
        self.sel = self.len()..self.len();
        self.reversed = false;
        self.marked = None;
        self.undo.clear();
        self.redo.clear();
        self.run = None;
    }

    /// A field holds one line: as Chromium's `<input>`, the line breaks that end a paste go, and each one in it becomes a space.
    fn clean<'a>(&self, text: &'a str) -> Cow<'a, str> {
        if !text.contains(['\n', '\r']) {
            return text.into();
        }
        if self.multiline {
            return text.replace("\r\n", "\n").replace('\r', "\n").into();
        }
        text.trim_end_matches(['\n', '\r']).replace("\r\n", " ").replace(['\r', '\n'], " ").into()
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
        self.splice(range.clone(), &new);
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
        self.splice(range.clone(), new);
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
        self.sel = 0..self.len();
        self.reversed = false;
        self.run = None;
    }

    /// The grapheme boundary before or after `at`, its cluster read across the rope's chunks. The text is cut at `at`, as
    /// `str::grapheme_indices` saw it on either side of the caret: within a cluster, the move is to its piece's end.
    fn grapheme_boundary(&self, at: usize, next: bool) -> usize {
        let (text, from) = if next { (self.text.byte_slice(at..), 0) } else { (self.text.byte_slice(..at), at) };
        let (mut chunk, mut chunk_at, _, _) = text.chunk_at_byte(from);
        let mut cursor = GraphemeCursor::new(from, text.len_bytes(), true);
        loop {
            let step = if next { cursor.next_boundary(chunk, chunk_at) } else { cursor.prev_boundary(chunk, chunk_at) };
            match step {
                Ok(found) if next => return at + found.unwrap_or(text.len_bytes()),
                Ok(found) => return found.unwrap_or(0),
                Err(GraphemeIncomplete::NextChunk) => {
                    chunk_at += chunk.len();
                    (chunk, ..) = text.chunk_at_byte(chunk_at);
                }
                Err(GraphemeIncomplete::PrevChunk) => (chunk, chunk_at, ..) = text.chunk_at_byte(chunk_at - 1),
                Err(GraphemeIncomplete::PreContext(n)) => {
                    let (c, start, ..) = text.chunk_at_byte(n - 1);
                    cursor.provide_context(c, start);
                }
                Err(GraphemeIncomplete::InvalidOffset) => return at,
            }
        }
    }

    pub(crate) fn prev_grapheme(&self, at: usize) -> usize {
        if at == 0 { 0 } else { self.grapheme_boundary(at, false) }
    }

    pub(crate) fn next_grapheme(&self, at: usize) -> usize {
        if at >= self.len() { self.len() } else { self.grapheme_boundary(at, true) }
    }

    /// The characters before `at`, nearest first, with their offsets.
    fn chars_before(&self, at: usize) -> impl Iterator<Item = (usize, char)> + '_ {
        let mut chars = self.text.chars_at(self.text.byte_to_char(at));
        let mut i = at;
        std::iter::from_fn(move || {
            let c = chars.prev()?;
            i -= c.len_utf8();
            Some((i, c))
        })
    }

    /// The characters from `at` on, with their offsets.
    fn chars_after(&self, at: usize) -> impl Iterator<Item = (usize, char)> + '_ {
        let mut i = at;
        self.text.chars_at(self.text.byte_to_char(at)).map(move |c| {
            i += c.len_utf8();
            (i - c.len_utf8(), c)
        })
    }

    /// Ctrl+←: the start of the word before the caret.
    pub(crate) fn word_left(&self, at: usize) -> usize {
        let mut chars = self.chars_before(at).peekable();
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
        let mut chars = self.chars_after(at).peekable();
        while chars.peek().is_some_and(|(_, c)| !is_word(*c)) {
            chars.next();
        }
        for (i, c) in chars {
            if !is_word(c) {
                return i;
            }
        }
        self.len()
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
        let Some((from, c)) = self.chars_after(at).next().or_else(|| self.chars_before(at).next()) else {
            return at..at;
        };
        let of = class(c);
        if of == 2 {
            return from..from + c.len_utf8();
        }
        let mut start = at;
        for (i, c) in self.chars_before(at) {
            if class(c) != of || c == '\n' {
                break;
            }
            start = i;
        }
        let mut end = at;
        for (i, c) in self.chars_after(at) {
            if class(c) != of || c == '\n' {
                break;
            }
            end = i + c.len_utf8();
        }
        start..end
    }

    /// The start and the end of the logical line around `at`.
    pub(crate) fn line_at(&self, at: usize) -> Range<usize> {
        let n = self.text.byte_to_line(at);
        let end = if n + 1 < self.text.len_lines() { self.text.line_to_byte(n + 1) - 1 } else { self.len() };
        self.text.line_to_byte(n)..end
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
        self.text.char_to_utf16_cu(self.text.byte_to_char(offset.min(self.len())))
    }

    /// A UTF-16 offset in bytes; within a surrogate pair, after its character.
    pub(super) fn utf8_of(&self, offset: usize) -> usize {
        let offset = offset.min(self.text.len_utf16_cu());
        let mut c = self.text.utf16_cu_to_char(offset);
        if self.text.char_to_utf16_cu(c) < offset {
            c += 1;
        }
        self.text.char_to_byte(c)
    }

    pub(crate) fn len_utf16(&self) -> usize {
        self.text.len_utf16_cu()
    }

    pub(crate) fn range_to_utf16(&self, r: &Range<usize>) -> Range<usize> {
        self.to_utf16(r.start)..self.to_utf16(r.end)
    }

    pub(crate) fn range_from_utf16(&self, r: &Range<usize>) -> Range<usize> {
        self.utf8_of(r.start)..self.utf8_of(r.end)
    }
}
