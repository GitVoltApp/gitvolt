//! Monaco 0.57's caret on lines of text, as GitVolt's editors had it (`ui/src/diff/options.ts`: the default
//! `wordSeparators`, no word segmenter): its words (`cursorWordOperations.ts`), Home (`cursorMoveOperations.ts`), the
//! columns Up and Down keep, a double and a triple click and the drags after them. Pure: the diff's read-only sides,
//! the merge tool's panes and the editor move by it, each over its own lines.

use std::borrow::Cow;
use unicode_segmentation::UnicodeSegmentation;

/// Monaco's default `wordSeparators`.
pub(crate) const SEPARATORS: &str = "`~!@#$%^&*()-=+[{]}\\|;:'\",.<>/?";

/// Lines of text; there's always one, if empty.
pub(crate) trait Text {
    fn count(&self) -> usize;
    fn line(&self, n: usize) -> Cow<'_, str>;
    fn len(&self, n: usize) -> usize {
        self.line(n).len()
    }
}

impl<S: AsRef<str>> Text for [S] {
    fn count(&self) -> usize {
        self.len().max(1)
    }
    fn line(&self, n: usize) -> Cow<'_, str> {
        Cow::Borrowed(self.get(n).map_or("", AsRef::as_ref))
    }
}

/// A place in the text: a line, and a byte of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub(crate) struct At {
    pub(crate) line: usize,
    pub(crate) byte: usize,
}

impl At {
    pub(crate) fn new(line: usize, byte: usize) -> Self {
        Self { line, byte }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    Regular,
    Whitespace,
    Separator,
}

/// Monaco's classes: only a space and a tab are whitespace; anything not a separator is a word's.
fn class(c: char) -> Class {
    if c == ' ' || c == '\t' {
        Class::Whitespace
    } else if SEPARATORS.contains(c) {
        Class::Separator
    } else {
        Class::Regular
    }
}

/// A run of word characters or of separators, and the class of the character past it (before it, for one found
/// backwards: Monaco's `nextCharClass`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Word {
    start: usize,
    end: usize,
    separators: bool,
    next: Class,
}

fn kind_of(c: Class) -> Option<bool> {
    match c {
        Class::Regular => Some(false),
        Class::Separator => Some(true),
        Class::Whitespace => None,
    }
}

fn end_of_word(line: &str, separators: bool, from: usize) -> usize {
    line[from..]
        .char_indices()
        .find(|(_, c)| kind_of(class(*c)) != Some(separators))
        .map_or(line.len(), |(i, _)| from + i)
}

fn start_of_word(line: &str, separators: bool, before: usize) -> usize {
    line[..before]
        .char_indices()
        .rev()
        .find(|(_, c)| kind_of(class(*c)) != Some(separators))
        .map_or(0, |(i, c)| i + c.len_utf8())
}

/// The word that ends at or before `at`, whole (it may go on past `at`).
fn prev_word(line: &str, at: usize) -> Option<Word> {
    let mut kind: Option<bool> = None;
    for (i, c) in line[..at].char_indices().rev() {
        let cl = class(c);
        let here = kind_of(cl);
        match (kind, here) {
            (Some(k), h) if h != Some(k) => {
                let start = i + c.len_utf8();
                return Some(Word { start, end: end_of_word(line, k, start), separators: k, next: cl });
            }
            (None, h) => kind = h,
            _ => {}
        }
    }
    kind.map(|k| Word { start: 0, end: end_of_word(line, k, 0), separators: k, next: Class::Whitespace })
}

/// The word that starts at or after `at`, whole (it may start before `at`).
fn next_word(line: &str, at: usize) -> Option<Word> {
    let mut kind: Option<bool> = None;
    for (i, c) in line[at..].char_indices() {
        let cl = class(c);
        let here = kind_of(cl);
        match (kind, here) {
            (Some(k), h) if h != Some(k) => {
                let end = at + i;
                return Some(Word { start: start_of_word(line, k, end), end, separators: k, next: cl });
            }
            (None, h) => kind = h,
            _ => {}
        }
    }
    kind.map(|k| Word {
        start: start_of_word(line, k, line.len()),
        end: line.len(),
        separators: k,
        next: Class::Whitespace,
    })
}

/// A lone separator between word characters (the `.` of `a.b`): Ctrl+← and Ctrl+→ go past it.
fn lone_separator(w: &Word) -> bool {
    w.separators && w.end - w.start == 1 && w.next == Class::Regular
}

/// Monaco's `isEmojiImprecise`.
fn is_emoji(c: char) -> bool {
    matches!(c as u32, 0x1F1E6..=0x1F1FF | 8986 | 8987 | 9200 | 9203 | 9728..=10175 | 11088 | 11093 | 127744..=128591
        | 128640..=128764 | 128992..=129008 | 129280..=129535 | 129648..=129782)
}

/// Where Backspace deletes back to (`getLeftDeleteOffset`): an emoji with its modifiers and the joiner before it, else one
/// code point, so an accent typed after its letter goes alone.
pub(crate) fn backspace(line: &str, at: usize) -> usize {
    let one = line[..at].char_indices().next_back().map_or(0, |(i, _)| i);
    let mut back = line[..at].char_indices().rev().peekable();
    while back.next_if(|(i, c)| *i > 0 && matches!(*c as u32, 0x1F3FB..=0x1F3FF | 0xFE0F | 0x20E3)).is_some() {}
    match back.next() {
        Some((i, c)) if is_emoji(c) => match back.next() {
            Some((j, '\u{200D}')) => j,
            _ => i,
        },
        _ => one,
    }
}

/// Where Backspace deletes back to with the caret in a line's indent (`getDeleteLeftRange` with `useTabStops`): the
/// previous stop of `indent` columns. `None` past the indent, or at the line's start.
pub(crate) fn unindent(line: &str, at: usize, indent: usize, tab: usize) -> Option<usize> {
    let first = line.len() - line.trim_start_matches(is_blank).len();
    if at == 0 || at > first {
        return None;
    }
    let col = visible(line, at, tab);
    Some(at_visible(line, (col - 1) - (col - 1) % indent.max(1), tab))
}

pub(crate) fn prev_grapheme(line: &str, at: usize) -> usize {
    line[..at].grapheme_indices(true).next_back().map_or(0, |(i, _)| i)
}

pub(crate) fn next_grapheme(line: &str, at: usize) -> usize {
    line[at..].graphemes(true).next().map_or(at, |g| at + g.len())
}

/// ←: a grapheme back (an emoji and its modifiers are one), or the end of the line above.
pub(crate) fn left(t: &(impl Text + ?Sized), at: At) -> At {
    if at.byte > 0 {
        At::new(at.line, prev_grapheme(&t.line(at.line), at.byte))
    } else if at.line > 0 {
        At::new(at.line - 1, t.len(at.line - 1))
    } else {
        at
    }
}

/// →: a grapheme on, or the start of the line below.
pub(crate) fn right(t: &(impl Text + ?Sized), at: At) -> At {
    let line = t.line(at.line);
    if at.byte < line.len() {
        At::new(at.line, next_grapheme(&line, at.byte))
    } else if at.line + 1 < t.count() {
        At::new(at.line + 1, 0)
    } else {
        at
    }
}

/// Ctrl+← (Alt+← on macOS): `cursorWordLeft`, the start of the word before, a lone separator skipped.
pub(crate) fn word_left(t: &(impl Text + ?Sized), at: At) -> At {
    let (line, byte) = if at.byte == 0 && at.line > 0 { (at.line - 1, t.len(at.line - 1)) } else { (at.line, at.byte) };
    let text = t.line(line);
    let mut w = prev_word(&text, byte);
    if let Some(x) = w.filter(lone_separator) {
        w = prev_word(&text, x.start);
    }
    At::new(line, w.map_or(0, |w| w.start))
}

/// Ctrl+→ (Alt+→ on macOS): `cursorWordEndRight`, the end of the word after, a lone separator skipped.
pub(crate) fn word_right(t: &(impl Text + ?Sized), at: At) -> At {
    let (line, byte) =
        if at.byte >= t.len(at.line) && at.line + 1 < t.count() { (at.line + 1, 0) } else { (at.line, at.byte) };
    let text = t.line(line);
    let mut w = next_word(&text, byte);
    if let Some(x) = w.filter(lone_separator) {
        w = next_word(&text, x.end);
    }
    At::new(line, w.map_or(text.len(), |w| w.end))
}

fn is_blank(c: char) -> bool {
    c == ' ' || c == '\t'
}

/// Ctrl+Backspace: where `deleteWordLeft` deletes back to. Two or more spaces before the caret go alone; else back
/// to the word's start, the line's, or the line break. `None` at the text's start.
pub(crate) fn delete_word_left(t: &(impl Text + ?Sized), at: At) -> Option<At> {
    if at == At::default() {
        return None;
    }
    let text = t.line(at.line);
    let before = &text[..at.byte];
    let blanks = before.chars().rev().take_while(|c| is_blank(*c)).count();
    if blanks >= 2 {
        return Some(At::new(at.line, before.trim_end_matches(is_blank).len()));
    }
    Some(match prev_word(&text, at.byte) {
        Some(w) => At::new(at.line, w.start),
        None if at.byte > 0 => At::new(at.line, 0),
        None => At::new(at.line - 1, t.len(at.line - 1)),
    })
}

/// Ctrl+Delete: where `deleteWordRight` deletes to. Spaces after the caret go alone; else to the word's end, the line's,
/// or past the line break to the next line's first word. `None` at the text's end.
pub(crate) fn delete_word_right(t: &(impl Text + ?Sized), at: At) -> Option<At> {
    let text = t.line(at.line);
    let last = at.line + 1 >= t.count();
    if last && at.byte >= text.len() {
        return None;
    }
    let after = &text[at.byte..];
    if after.starts_with(is_blank) {
        return Some(At::new(at.line, text.len() - after.trim_start_matches(is_blank).len()));
    }
    if let Some(w) = next_word(&text, at.byte) {
        return Some(At::new(at.line, w.end));
    }
    if at.byte < text.len() || last {
        return Some(At::new(at.line, text.len()));
    }
    let below = t.line(at.line + 1);
    Some(At::new(at.line + 1, next_word(&below, 0).map_or(below.len(), |w| w.start)))
}

/// Home: the line's first non-blank character, or its start when the caret's there (Monaco's on a logical line).
pub(crate) fn home(line: &str, at: usize) -> usize {
    let first = line.len() - line.trim_start_matches(is_blank).len();
    let first = if first == line.len() { 0 } else { first };
    if at == first { 0 } else { first }
}

/// The column a byte of a line is drawn at: a tab to its next stop, a grapheme one.
pub(crate) fn visible(line: &str, byte: usize, tab: usize) -> usize {
    line[..byte.min(line.len())]
        .graphemes(true)
        .fold(0, |col, g| if g == "\t" { col + tab - col % tab } else { col + 1 })
}

/// The byte nearest column `col` of a line (`columnFromVisibleColumn`), on a grapheme's boundary; a tie goes left.
pub(crate) fn at_visible(line: &str, col: usize, tab: usize) -> usize {
    let (mut before_col, mut before) = (0, 0);
    for (i, g) in line.grapheme_indices(true) {
        let after_col = if g == "\t" { before_col + tab - before_col % tab } else { before_col + 1 };
        let after = i + g.len();
        if after_col >= col {
            return if after_col - col < col - before_col { after } else { before };
        }
        (before_col, before) = (after_col, after);
    }
    line.len()
}

/// ↑ (`lines` < 0) or ↓ by `lines` (a page's), keeping the column in `want`. Past the first line, its start; past the
/// last, its end.
pub(crate) fn vertical(t: &(impl Text + ?Sized), at: At, lines: isize, want: &mut Option<usize>, tab: usize) -> At {
    let col = *want.get_or_insert_with(|| visible(&t.line(at.line), at.byte, tab));
    let to = at.line as isize + lines;
    if to < 0 {
        *want = None;
        return At::default();
    }
    if to as usize >= t.count() {
        *want = None;
        let last = t.count() - 1;
        return At::new(last, t.len(last));
    }
    let n = to as usize;
    At::new(n, at_visible(&t.line(n), col, tab))
}

/// A double click's word (`WordOperations.word`): the word touching `at`, a run of separators it's inside, or the
/// space between the words around it.
pub(crate) fn word_at(line: &str, at: usize) -> (usize, usize) {
    let at = at.min(line.len());
    let (prev, next) = (prev_word(line, at), next_word(line, at));
    let touches = |w: &Word| if w.separators { w.start <= at && at < w.end } else { w.start <= at && at <= w.end };
    let regular = |w: &Option<Word>| w.filter(|w| !w.separators && touches(w));
    let separators = |w: &Option<Word>| w.filter(|w| w.separators && touches(w));
    match regular(&prev).or(separators(&prev)).or(regular(&next)).or(separators(&next)) {
        Some(w) => (w.start, w.end),
        None => (prev.map_or(0, |w| w.end), next.map_or(line.len(), |w| w.start)),
    }
}

/// Where a drag after a double click puts the head (`WordOperations.word` in selection mode): `origin` is the clicked
/// word. Over it, its far end; before it, the start of the word the pointer's inside; after it, that word's end.
pub(crate) fn word_drag(line: &str, at: At, origin: (At, At)) -> At {
    let (s, e) = origin;
    if s <= at && at <= e {
        return e;
    }
    let b = at.byte.min(line.len());
    let inside = [prev_word(line, b), next_word(line, b)]
        .into_iter()
        .flatten()
        .find(|w| !w.separators && w.start < b && b < w.end);
    match inside {
        Some(w) if at < s => At::new(at.line, w.start),
        Some(w) => At::new(at.line, w.end),
        None => at,
    }
}

/// A triple click's line (`CursorMoveCommands.line`): from its start to the next line's, or the end of the last.
pub(crate) fn line_select(t: &(impl Text + ?Sized), n: usize) -> (At, At) {
    (At::new(n, 0), line_after(t, n))
}

fn line_after(t: &(impl Text + ?Sized), n: usize) -> At {
    if n + 1 < t.count() { At::new(n + 1, 0) } else { At::new(n, t.len(n)) }
}

/// Where a drag after a triple click puts the selection: the clicked lines' far end over them, the start of a line
/// above, past the end of one below.
pub(crate) fn line_drag(t: &(impl Text + ?Sized), line: usize, origin: (At, At)) -> (At, At) {
    let (s, e) = origin;
    if line < s.line {
        (e, At::new(line, 0))
    } else if line > s.line {
        (s, line_after(t, line))
    } else {
        (s, e)
    }
}

/// Ctrl+L (`expandLineSelection`): the selection's lines whole, and the next one each time again.
pub(crate) fn expand_line(t: &(impl Text + ?Sized), from: At, to: At) -> (At, At) {
    let start = At::new(from.line, 0);
    (start, line_after(t, to.line))
}

/// The lines a selection touches, a last one it only reaches the start of left out (Monaco's line commands).
pub(crate) fn lines_of(from: At, to: At) -> (usize, usize) {
    if to.line > from.line && to.byte == 0 { (from.line, to.line - 1) } else { (from.line, to.line) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    /// Monaco's own answers (`assets/monaco-keys.mjs`): each line, a column, and where each word operation went.
    #[test]
    fn words_go_where_monacos_go() {
        let cases: serde_json::Value = serde_json::from_str(include_str!("testdata/monaco-keys.json")).unwrap();
        let mut checked = 0;
        for c in cases["words"].as_array().unwrap() {
            let lines: Vec<String> =
                c["lines"].as_array().unwrap().iter().map(|l| l.as_str().unwrap().to_string()).collect();
            let at = |v: &serde_json::Value| At::new(v[0].as_u64().unwrap() as usize, v[1].as_u64().unwrap() as usize);
            let from = at(&c["at"]);
            let what = format!("{lines:?} at {from:?}");
            assert_eq!(word_left(&lines[..], from), at(&c["wordLeft"]), "Ctrl+←, {what}");
            assert_eq!(word_right(&lines[..], from), at(&c["wordRight"]), "Ctrl+→, {what}");
            assert_eq!(
                delete_word_left(&lines[..], from).unwrap_or(from),
                at(&c["deleteLeft"]),
                "Ctrl+Backspace, {what}"
            );
            assert_eq!(
                delete_word_right(&lines[..], from).unwrap_or(from),
                at(&c["deleteRight"]),
                "Ctrl+Delete, {what}"
            );
            let (s, e) = word_at(&lines[from.line], from.byte);
            assert_eq!(
                (s, e),
                (c["word"][0].as_u64().unwrap() as usize, c["word"][1].as_u64().unwrap() as usize),
                "double click, {what}"
            );
            assert_eq!(home(&lines[from.line], from.byte), c["home"].as_u64().unwrap() as usize, "Home, {what}");
            checked += 1;
        }
        assert!(checked > 100, "{checked}");
    }

    #[test]
    fn a_grapheme_moves_as_one() {
        let lines = ["a👍🏽b", "e\u{301}x", "👨‍👩‍👧"];
        assert_eq!(right(&lines[..], At::new(0, 1)), At::new(0, 9), "the thumb and its skin tone");
        assert_eq!(left(&lines[..], At::new(0, 9)), At::new(0, 1));
        assert_eq!(right(&lines[..], At::new(1, 0)), At::new(1, 3), "a letter and its combining accent");
        assert_eq!(right(&lines[..], At::new(2, 0)), At::new(2, lines[2].len()), "a family joined by ZWJ");
        assert_eq!(right(&lines[..], At::new(0, lines[0].len())), At::new(1, 0), "past a line's end, the next line");
        assert_eq!(left(&lines[..], At::new(1, 0)), At::new(0, lines[0].len()));
        assert_eq!(left(&lines[..], At::default()), At::default());
        // An emoji is a word's character to Monaco (not a separator).
        assert_eq!(word_at("go 👍🏽go", 3), (3, 13));
        // Backspace takes an emoji with its skin tone, one person of a family, and only the accent after a letter.
        assert_eq!(backspace(lines[0], 9), 1);
        assert_eq!(backspace(lines[2], lines[2].len()), "👨‍👩".len());
        assert_eq!(backspace(lines[1], 3), 1);
        assert_eq!(backspace("ab", 2), 1);
        assert_eq!(backspace("", 0), 0);
    }

    #[test]
    fn up_and_down_keep_the_drawn_column_across_tabs_and_wide_text() {
        let lines = ["\tx = 1;", "    y", "héllo wörld", "ab"];
        let mut want = None;
        // After the tab (column 4), the next line's column 4.
        let at = vertical(&lines[..], At::new(0, 1), 1, &mut want, 4);
        assert_eq!(at, At::new(1, 4));
        let at = vertical(&lines[..], at, 1, &mut want, 4);
        assert_eq!(at, At::new(2, 5), "by characters, not bytes: `héll` is 5 bytes");
        let at = vertical(&lines[..], at, 1, &mut want, 4);
        assert_eq!(at, At::new(3, 2), "a short line: its end");
        assert_eq!(want, Some(4), "the column's kept for a longer line");
        assert_eq!(vertical(&lines[..], at, -1, &mut want, 4), At::new(2, 5));
        let mut want = None;
        assert_eq!(vertical(&lines[..], At::new(1, 2), -5, &mut want, 4), At::default(), "past the top, the start");
        assert_eq!(vertical(&lines[..], At::new(1, 2), 9, &mut want, 4), At::new(3, 2), "past the bottom, the end");
        assert_eq!(at_visible("\tx", 2, 4), 0, "inside a tab, a tie goes left");
        assert_eq!(at_visible("\tx", 3, 4), 1);
    }

    #[test]
    fn home_goes_to_the_first_character_then_the_start() {
        assert_eq!(home("    let x", 9), 4);
        assert_eq!(home("    let x", 4), 0);
        assert_eq!(home("    let x", 0), 4);
        assert_eq!(home("    let x", 2), 4);
        assert_eq!(home("\t\tx", 3), 2);
        assert_eq!(home("    ", 4), 0, "a blank line's start");
        assert_eq!(home("", 0), 0);
    }

    #[test]
    fn a_triple_click_takes_the_line_and_its_break_and_a_drag_goes_by_lines() {
        let lines = ["one", "two", "three", "four"];
        let origin = line_select(&lines[..], 1);
        assert_eq!(origin, (At::new(1, 0), At::new(2, 0)));
        assert_eq!(line_select(&lines[..], 3), (At::new(3, 0), At::new(3, 4)), "the last line has no break");
        assert_eq!(line_drag(&lines[..], 2, origin), (At::new(1, 0), At::new(3, 0)));
        assert_eq!(line_drag(&lines[..], 3, origin), (At::new(1, 0), At::new(3, 4)));
        assert_eq!(line_drag(&lines[..], 0, origin), (At::new(2, 0), At::new(0, 0)), "up: the clicked line stays");
        assert_eq!(line_drag(&lines[..], 1, origin), origin);
    }

    #[test]
    fn a_drag_after_a_double_click_goes_by_words_and_keeps_the_clicked_one() {
        let line = "let total_count = items.len();";
        let origin = (At::new(0, 4), At::new(0, 15));
        assert_eq!(word_drag(line, At::new(0, 8), origin), At::new(0, 15), "over the word, its end");
        assert_eq!(word_drag(line, At::new(0, 20), origin), At::new(0, 23), "inside `items`, its end");
        assert_eq!(word_drag(line, At::new(0, 1), origin), At::new(0, 0), "inside `let`, its start");
        assert_eq!(word_drag(line, At::new(0, 16), origin), At::new(0, 16), "between words, where the pointer is");
        assert_eq!(word_drag("abc def", At::new(1, 5), origin), At::new(1, 7), "another line's word");
    }

    #[test]
    fn ctrl_l_takes_whole_lines_and_one_more_each_time() {
        let lines = ["a", "bb", "ccc"];
        let (s, e) = expand_line(&lines[..], At::new(0, 1), At::new(0, 1));
        assert_eq!((s, e), (At::new(0, 0), At::new(1, 0)));
        let (s, e) = expand_line(&lines[..], s, e);
        assert_eq!((s, e), (At::new(0, 0), At::new(2, 0)));
        assert_eq!(expand_line(&lines[..], s, At::new(2, 1)), (At::new(0, 0), At::new(2, 3)), "the last line: its end");
        assert_eq!(lines_of(At::new(0, 2), At::new(2, 0)), (0, 1), "a line only reached isn't taken");
        assert_eq!(lines_of(At::new(1, 0), At::new(1, 0)), (1, 1));
    }
}
