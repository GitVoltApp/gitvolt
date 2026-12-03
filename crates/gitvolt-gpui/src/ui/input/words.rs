//! A field's words and characters as Chromium's `<input>` and `<textarea>` have them on Linux (Blink's
//! `position_units_word.cc`, measured against Chromium 153): ICU's word breaks with Chromium's patch to them
//! (`wordbrk.patch`: a full stop or a colon doesn't join letters, so a host name breaks at its dots). Without ICU's
//! dictionaries (3.8 MB for little use in a Git client), a run of Chinese, Japanese or Southeast Asian letters is one word,
//! as Monaco and the diff's editor have it, where Chromium would split it into dictionary words. Ctrl+→ goes to a word's end, and a run of punctuation, symbols or
//! emoji is a word of its own. The page's text the web let Chromium select (rendered Markdown, a table's cells, a commit
//! message) takes its words and paragraphs from here too (`word_in`, `paragraph_in`, `extend`). The diff's and the merge
//! tool's editors are Monaco's and keep `Buffer`'s words.

use super::Buffer;
use icu_properties::CodePointMapData;
use icu_properties::props::{GeneralCategory, GeneralCategoryGroup};
use icu_segmenter::WordSegmenter;
use icu_segmenter::options::WordBreakInvariantOptions;
use std::ops::Range;

/// How far from the caret a line is read: a minified line's megabyte isn't segmented for a keystroke.
const REACH: usize = 4096;

fn category(c: char) -> GeneralCategory {
    CodePointMapData::<GeneralCategory>::new().get(c)
}

/// Outside the BMP: Blink reads UTF-16, and a surrogate is a word of its own there (an emoji, mostly).
fn astral(c: char) -> bool {
    c as u32 > 0xFFFF
}

/// Blink's `IsWhitespace`.
fn space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{a0}')
}

/// Blink's `IsWordBreak`: a character that ends a word when it's before a break.
fn ends_word(c: char) -> bool {
    astral(c) || c == '_' || !(c.is_control() || space(c))
}

/// Blink's `IsWordBoundary`: punctuation, symbols and emoji, whose runs go together.
fn runs(c: char) -> bool {
    let g = category(c);
    astral(c) || GeneralCategoryGroup::Punctuation.contains(g) || GeneralCategoryGroup::Symbol.contains(g)
}

/// `u_isalnum` on a UTF-16 unit.
fn alnum(c: char) -> bool {
    let g = category(c);
    !astral(c) && (GeneralCategoryGroup::Letter.contains(g) || g == GeneralCategory::DecimalNumber)
}

/// The text around the caret on its line, and ICU's breaks in it (`0` and its length among them).
struct Line {
    start: usize,
    text: String,
    breaks: Vec<usize>,
    /// Whether it's the whole line, not a window on a long one.
    whole: (bool, bool),
}

impl Line {
    fn around(b: &Buffer, at: usize) -> Self {
        let line = b.line_at(at);
        let from = char_floor(b, line.start.max(at.saturating_sub(REACH)));
        let to = char_floor(b, line.end.min(at + REACH));
        let text = b.slice(from..to).into_owned();
        let breaks = breaks(&text);
        Self { start: from, text, breaks, whole: (from == line.start, to == line.end) }
    }

    /// `around`, in a plain text.
    fn around_in(text: &str, at: usize) -> Self {
        let at = floor(text, at.min(text.len()));
        let line = text[..at].rfind('\n').map_or(0, |i| i + 1)..text[at..].find('\n').map_or(text.len(), |i| at + i);
        let from = floor(text, line.start.max(at.saturating_sub(REACH)));
        let to = floor(text, line.end.min(at + REACH));
        let part = text[from..to].to_string();
        let breaks = breaks(&part);
        Self { start: from, text: part, breaks, whole: (from == line.start, to == line.end) }
    }

    /// ICU's segment at `o`: the one after it on a break, the one before it at the end.
    fn segment(&self, o: usize) -> Range<usize> {
        let (s, e) = if o >= self.text.len() {
            (self.breaks.iter().rev().copied().find(|&x| x < o).unwrap_or(0), self.text.len())
        } else {
            (
                self.breaks.iter().rev().copied().find(|&x| x <= o).unwrap_or(0),
                self.breaks.iter().copied().find(|&x| x > o).unwrap_or(self.text.len()),
            )
        };
        self.start + s..self.start + e
    }

    fn at(&self, i: usize) -> Option<char> {
        self.text[i..].chars().next()
    }

    fn before(&self, i: usize) -> Option<char> {
        self.text[..i].chars().next_back()
    }

    /// Blink's `NextWordPositionInternal` within the line.
    fn next(&self, offset: usize) -> usize {
        for &runner in self.breaks.iter().filter(|&&r| r > offset && r < self.text.len()) {
            let (before, at) = (self.before(runner).unwrap_or(' '), self.at(runner).unwrap_or(' '));
            if runs(at) {
                if alnum(before) {
                    return runner;
                }
                continue;
            }
            if ends_word(before) {
                return runner;
            }
        }
        self.text.len()
    }

    /// Blink's `PreviousWordPositionInternal` within the line.
    fn prev(&self, offset: usize) -> usize {
        let mut punct = None;
        for &runner in self.breaks.iter().rev().filter(|&&r| r < offset) {
            let at = self.at(runner).unwrap_or(' ');
            if runs(at) {
                if self.before(runner).is_some_and(alnum) {
                    return runner;
                }
                punct = Some(runner);
                continue;
            }
            if let Some(p) = punct {
                return p;
            }
            if ends_word(at) {
                return runner;
            }
        }
        0
    }
}

fn floor(text: &str, mut at: usize) -> usize {
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

fn char_floor(b: &Buffer, at: usize) -> usize {
    b.text.char_to_byte(b.text.byte_to_char(at.min(b.len())))
}

/// A letter of the scripts ICU splits only with dictionaries (Han, kana, Thai, Lao, Khmer, Myanmar): a run of them is
/// one word here.
fn dictionary_script(c: char) -> bool {
    matches!(c,
        '\u{3040}'..='\u{30FF}' | '\u{31F0}'..='\u{31FF}' | '\u{FF66}'..='\u{FF9F}'
        | '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}' | '\u{20000}'..='\u{3134F}'
        | '\u{0E00}'..='\u{0EFF}' | '\u{1000}'..='\u{109F}' | '\u{1780}'..='\u{17FF}')
}

/// ICU's word breaks in `text`, with Chromium's: a full stop joins digits only, a colon nothing; and a run of the
/// dictionary scripts is one word.
fn breaks(text: &str) -> Vec<usize> {
    let mut out: Vec<usize> = WordSegmenter::new_for_non_complex_scripts(WordBreakInvariantOptions::default())
        .segment_str(text)
        .filter(|&i| {
            let before = text[..i].chars().next_back();
            let after = text[i..].chars().next();
            !(before.is_some_and(dictionary_script) && after.is_some_and(dictionary_script))
        })
        .collect();
    let mut prev = None;
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let next = chars.peek().map(|(_, c)| *c);
        let digit = |c: Option<char>| c.is_some_and(|c| category(c) == GeneralCategory::DecimalNumber);
        let split = match c {
            ':' | '\u{FE55}' | '\u{FF1A}' => true,
            '.' | '\u{FF0E}' => !(digit(prev) && digit(next)),
            _ => false,
        };
        if split {
            out.extend([i, i + c.len_utf8()]);
        }
        prev = Some(c);
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// Ctrl+→: the end of the word after `at`. At a line's end, the next line's start when a word or an empty line is
/// there, else the end of its first word.
pub(crate) fn word_right(b: &Buffer, at: usize) -> usize {
    let line = b.line_at(at);
    if at < line.end {
        let l = Line::around(b, at);
        return l.start + l.next(at - l.start);
    }
    if at >= b.len() {
        return at;
    }
    let next = at + 1;
    let l = Line::around(b, next);
    match l.at(0) {
        None => next,
        Some(c) if ends_word(c) => next,
        Some(_) => l.start + l.next(0),
    }
}

/// Ctrl+←: the start of the word before `at`. At a line's start, the end of the line before it, as Ctrl+Backspace
/// deletes there (Chromium 153's caret doesn't move at a line's start after a line with text).
pub(crate) fn word_left(b: &Buffer, at: usize) -> usize {
    let line = b.line_at(at);
    if at == line.start {
        return at.saturating_sub(1);
    }
    let l = Line::around(b, at);
    let found = l.prev(at - l.start);
    if found == 0 && !l.whole.0 { l.start } else { l.start + found }
}

/// Ctrl+Delete's end: a line's end joins the next line, as Chromium's.
pub(crate) fn delete_word_right(b: &Buffer, at: usize) -> usize {
    if at == b.line_at(at).end { (at + 1).min(b.len()) } else { word_right(b, at) }
}

/// What a double click (or a right click) takes: ICU's word, run of spaces or mark at `at`, the one after it on a break, the
/// one before it at a line's end.
pub(crate) fn word_at(b: &Buffer, at: usize) -> Range<usize> {
    if b.line_at(at).is_empty() {
        return at..at;
    }
    let l = Line::around(b, at);
    l.segment(at - l.start)
}

/// `word_at` in a plain text (rendered Markdown's, a table cell's, a commit message's), as Chromium's page selection takes a
/// word.
pub(crate) fn word_in(text: &str, at: usize) -> Range<usize> {
    let l = Line::around_in(text, at);
    if l.text.is_empty() {
        return l.start..l.start;
    }
    l.segment(at.min(text.len()) - l.start)
}

/// A triple click's paragraph in a plain text whose paragraphs end at a line break: with its line break, as Chromium's.
pub(crate) fn paragraph_in(text: &str, at: usize) -> Range<usize> {
    let at = floor(text, at.min(text.len()));
    text[..at].rfind('\n').map_or(0, |i| i + 1)..text[at..].find('\n').map_or(text.len(), |i| at + i + 1)
}

/// A drag or a Shift+click after a double or triple click (Chromium's granularity): the clicked unit `origin` kept, grown to
/// the unit `around` the pointer at `at`. The selection, and whether its head is at its start.
pub(crate) fn extend(origin: Range<usize>, around: Range<usize>, at: usize) -> (Range<usize>, bool) {
    (origin.start.min(around.start)..origin.end.max(around.end), at < origin.start)
}

/// What a triple click takes: the paragraph and its line break, as Chromium's textarea.
pub(crate) fn paragraph_at(b: &Buffer, at: usize) -> Range<usize> {
    let line = b.line_at(at);
    line.start..(line.end + 1).min(b.len())
}

/// Backspace's reach, Chromium's (`BackspaceStateMachine`): an emoji sequence goes whole (a flag, a keycap, a skin tone, a
/// family joined by ZWJ), anything else a code point, so an accent typed after its letter goes alone.
pub(crate) fn backspace_from(b: &Buffer, at: usize) -> usize {
    let g = b.prev_grapheme(at);
    let cluster = b.slice(g..at);
    let emoji = cluster.chars().any(|c| {
        matches!(c, '\u{200D}' | '\u{FE0E}' | '\u{FE0F}' | '\u{20E3}' | '\u{1F3FB}'..='\u{1F3FF}' | '\u{1F1E6}'..='\u{1F1FF}' | '\u{E0020}'..='\u{E007F}')
    });
    if emoji { g } else { at - cluster.chars().next_back().map_or(0, char::len_utf8) }
}
