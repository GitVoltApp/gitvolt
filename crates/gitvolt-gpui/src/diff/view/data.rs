//! What a diff shows, read off the UI thread: both sides' text, how they align, their colours, and the saved prefs.

use super::SAVED_PREFS;
use super::state::{Binary, Notice};
use crate::diff::Contents;
use crate::diff::image::decode_side;
use crate::diff::kept::Kept;
use crate::diff::language::highlight_language;
use crate::diff::lines::{LineChange, Lines, Texts as LineTexts, js_trim};
use crate::diff::model::{
    Line, Mode, Row, RowKind, Side, change_ops, clear_changes, line_diff, line_diff_deadline, mark_changes,
    split_lines, strip,
};
use crate::diff::textmate::{Span, Tokenizer};
use gpui::*;
use ropey::Rope;
use serde_json::Value;
use similar::DiffOp;
use std::borrow::Cow;
use std::cell::Cell;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The web's `diffMode` key for a mode, and back.
pub(super) fn mode_key(m: Mode) -> &'static str {
    match m {
        Mode::Hunk => "hunk",
        Mode::Inline => "inline",
        Mode::Split => "split",
    }
}

pub(super) fn mode_of(key: &str) -> Option<Mode> {
    [Mode::Hunk, Mode::Inline, Mode::Split].into_iter().find(|m| mode_key(*m) == key)
}

/// The prefs a layout file's `prefs` hold (`diffMode`, `ignoreWhitespace`, `wordWrap`), as the next diff takes them.
pub(crate) fn load_saved_prefs(prefs: &Value) {
    let (mode, ws, wrap) = SAVED_PREFS.with(Cell::get);
    let mode = prefs["diffMode"].as_str().and_then(mode_of).unwrap_or(mode);
    SAVED_PREFS.with(|s| {
        s.set((mode, prefs["ignoreWhitespace"].as_bool().unwrap_or(ws), prefs["wordWrap"].as_bool().unwrap_or(wrap)))
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ViewKind {
    File,
    Diff,
}

/// Only the line endings changed: each side's (`LF`, `CRLF`), for the banner.
pub(crate) type EolOnly = Option<(&'static str, &'static str)>;

/// A side's line endings as the banner names them (`eolLabel`).
fn eol_label(side: &Value) -> &'static str {
    match side["eol"].as_str() {
        Some("crlf") => "CRLF",
        Some("lf") => "LF",
        Some("mixed") => "mixed",
        _ => "none",
    }
}

/// Both sides, how they align, and what only the text decides. Built off the UI thread.
pub(crate) struct DiffData {
    pub(super) old: Side,
    pub(crate) new: Side,
    pub(super) ops: Vec<DiffOp>,
    pub(crate) encoding: SharedString,
    pub(crate) eol_only: EolOnly,
    /// Each side's widest line, in characters: how far its text can scroll sideways.
    pub(super) widest: (usize, usize),
    /// A Markdown file's two texts, for its rendered views.
    pub(crate) raw: Option<(Arc<str>, Arc<str>)>,
    /// The rendered view or the table shows, so nothing's aligned yet: `raw` waits for Source (`source`). Whether each side
    /// is there (an absent one is `""` in `raw`).
    pub(crate) waiting: Option<(bool, bool)>,
    /// The texts as they are, their lines not compared yet (`build_showing`): no ops, no marks.
    pub(crate) unaligned: bool,
    /// What changed, Monaco's way: `ops` are its lines.
    pub(super) changes: Vec<LineChange>,
    /// What a long file's diff was made of, for the next keystroke's (`Kept`).
    pub(super) kept: Option<Kept>,
}

/// How long a file's lines may take to compare before its text shows without them (`DiffData::build_showing`).
pub(super) const ALIGN_WAIT: Duration = Duration::from_millis(100);

/// How many bytes `a` and `b` start with alike, compared a block at a time.
fn common_prefix(a: &[u8], b: &[u8]) -> usize {
    const BLOCK: usize = 128;
    let blocks =
        a.as_chunks::<BLOCK>().0.iter().zip(b.as_chunks::<BLOCK>().0).take_while(|(x, y)| x == y).count() * BLOCK;
    blocks + a[blocks..].iter().zip(&b[blocks..]).take_while(|(x, y)| x == y).count()
}

/// How many bytes `a` and `b` end with alike.
fn common_prefix_rev(a: &[u8], b: &[u8]) -> usize {
    const BLOCK: usize = 128;
    let blocks = a
        .as_rchunks::<BLOCK>()
        .1
        .iter()
        .rev()
        .zip(b.as_rchunks::<BLOCK>().1.iter().rev())
        .take_while(|(x, y)| x == y)
        .count()
        * BLOCK;
    blocks
        + a[..a.len() - blocks].iter().rev().zip(b[..b.len() - blocks].iter().rev()).take_while(|(x, y)| x == y).count()
}

/// The line Open in… opens a diffed file at (`firstChange.ts`): the first of `new` that differs from `old` (1-based), or
/// `None` when they're the same. A change past `new`'s end (lines removed at the end) gives its last line. A plain line
/// compare, enough to land the editor on the first change.
pub(crate) fn first_changed_line(old: &[&str], new: &[&str]) -> Option<u32> {
    if old == new {
        return None;
    }
    let same = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    // A final newline leaves an empty last element, which isn't a line.
    let lines = if new.len() > 1 && new.last() == Some(&"") { new.len() - 1 } else { new.len() };
    Some((same + 1).min(lines).max(1) as u32)
}

impl DiffData {
    /// Its sides' `first_changed_line`.
    pub(crate) fn first_changed_line(&self) -> Option<u32> {
        fn texts(s: &Side) -> Vec<&str> {
            s.lines.iter().map(|l| l.text.as_ref()).collect()
        }
        first_changed_line(&texts(&self.old), &texts(&self.new))
    }

    pub(crate) fn build(
        old: Option<&str>,
        new: Option<&str>,
        ignore_whitespace: bool,
        encoding: SharedString,
        eol_only: EolOnly,
    ) -> Self {
        let (old_raw, new_raw) = (split_lines(old), split_lines(new));
        let (changes, kept) = line_diff(&old_raw, &new_raw, ignore_whitespace);
        let ops = change_ops(&changes, old_raw.len(), new_raw.len());
        let (mut a, mut b) = (Side::new(old), Side::new(new));
        mark_changes(&changes, &old_raw, &new_raw, &mut a, &mut b);
        let widest = (widest_of(&a), widest_of(&b));
        Self {
            old: a,
            new: b,
            ops,
            encoding,
            eol_only,
            widest,
            raw: None,
            waiting: None,
            unaligned: false,
            changes,
            kept,
        }
    }

    /// `build`, the lines compared on a thread of their own while the sides are made: when that takes longer than `wait`
    /// (a long file with many changes), `unaligned` gets the texts as they are, to show meanwhile, as Monaco shows a file's
    /// text before its diff.
    pub(crate) fn build_showing(
        old: Option<&str>,
        new: Option<&str>,
        ignore_whitespace: bool,
        encoding: SharedString,
        eol_only: EolOnly,
        wait: Duration,
        unaligned: impl FnOnce(Self),
    ) -> Self {
        let start = Instant::now();
        let (old_raw, new_raw) = (split_lines(old), split_lines(new));
        let (mut a, mut b, (changes, kept)) = std::thread::scope(|s| {
            let (tx, rx) = std::sync::mpsc::channel();
            let (old_lines, new_lines) = (&old_raw, &new_raw);
            s.spawn(move || tx.send(line_diff(old_lines, new_lines, ignore_whitespace)).ok());
            let (a, b) = (Side::new(old), Side::new(new));
            // A zero wait always shows the text first: the diff may otherwise beat the sides built above on a busy machine.
            let done = if wait.is_zero() { None } else { rx.recv_timeout(wait.saturating_sub(start.elapsed())).ok() };
            let ops = match done {
                Some(ops) => ops,
                None => {
                    let widest = (widest_of(&a), widest_of(&b));
                    unaligned(Self {
                        old: a.clone(),
                        new: b.clone(),
                        ops: Vec::new(),
                        encoding: encoding.clone(),
                        eol_only,
                        widest,
                        raw: None,
                        waiting: None,
                        unaligned: true,
                        changes: Vec::new(),
                        kept: None,
                    });
                    rx.recv().unwrap_or_default()
                }
            };
            (a, b, ops)
        });
        let ops = change_ops(&changes, old_raw.len(), new_raw.len());
        mark_changes(&changes, &old_raw, &new_raw, &mut a, &mut b);
        let widest = (widest_of(&a), widest_of(&b));
        Self {
            old: a,
            new: b,
            ops,
            encoding,
            eol_only,
            widest,
            raw: None,
            waiting: None,
            unaligned: false,
            changes,
            kept,
        }
    }

    /// The texts of a Markdown file shown Rendered or a CSV shown as a table, with no lines, alignment or colours: the source
    /// diff under it is built the first time Source shows (web: `TextDiff`'s `defer`).
    fn waiting(old: Option<&str>, new: Option<&str>, encoding: SharedString, eol_only: EolOnly) -> Self {
        Self {
            old: Side::new(None),
            new: Side::new(None),
            ops: Vec::new(),
            encoding,
            eol_only,
            widest: (0, 0),
            raw: Some((old.unwrap_or("").into(), new.unwrap_or("").into())),
            waiting: Some((old.is_some(), new.is_some())),
            unaligned: false,
            changes: Vec::new(),
            kept: None,
        }
    }

    /// The source diff `waiting` data held back, built (off the UI thread), with its texts to colour; `None` when it's built.
    pub(crate) fn source(&self, path: &str, ignore_whitespace: bool) -> Option<(Self, Texts)> {
        let ((has_old, has_new), (old, new)) = (self.waiting?, self.raw.clone()?);
        let (old, new) = (has_old.then(|| old.to_string()), has_new.then(|| new.to_string()));
        let mut built =
            Self::build(old.as_deref(), new.as_deref(), ignore_whitespace, self.encoding.clone(), self.eol_only);
        built.raw = self.raw.clone();
        Some((built, Texts { path: path.to_string(), old, new }))
    }

    /// After typing: what `build` makes of `after`, from `self`, built of `before` against the same `old`. The two texts
    /// differ in one stretch, found by their common start and end; only its lines are made anew. A long file's lines are
    /// compared again only around it (`Kept::rebuild`) and only the changes that changed are marked
    /// again; a short one's are all compared again, Monaco's way. The texts are the editor's ropes, read in place: neither
    /// is copied whole.
    pub(crate) fn rebuild(mut self, old: Option<&str>, before: &Rope, after: &Rope, ignore_whitespace: bool) -> Self {
        if before.len_bytes() == 0 || after.len_bytes() == 0 {
            return Self::build(old, Some(&after.to_string()), ignore_whitespace, self.encoding, self.eol_only);
        }
        let old_raw = split_lines(old);
        let (b, a) = (before.len_bytes(), after.len_bytes());
        let prefix = rope_prefix(before, after);
        let suffix = rope_suffix(before, after, b.min(a) - prefix);
        // A line's index is the line breaks before it: the changed bytes run from the first line to the last, inclusive.
        let first = after.byte_to_line(prefix);
        let (last_before, last_after) = (before.byte_to_line(b - suffix), after.byte_to_line(a - suffix));
        let added: Vec<Cow<'_, str>> = (first..=last_after).map(|j| rope_line(after, j)).collect();
        let added: Vec<&str> = added.iter().map(|l| l.as_ref()).collect();
        let long = old_raw.len() + after.len_lines() >= crate::diff::lines::DP_MAX_LINES;
        let Some(mut kept) = self.kept.take().filter(|_| long) else {
            let lines = rope_lines(after);
            let new_raw: Vec<&str> = lines.iter().map(|l| l.as_ref()).collect();
            clear_changes(&self.changes, &mut self.old, &mut self.new);
            self.splice_widest(first, last_before + 1, &added);
            let (changes, kept) = line_diff(&old_raw, &new_raw, ignore_whitespace);
            self.ops = change_ops(&changes, old_raw.len(), new_raw.len());
            mark_changes(&changes, &old_raw, &new_raw, &mut self.old, &mut self.new);
            (self.changes, self.kept) = (changes, kept);
            self.raw = None;
            return self;
        };
        let old_lines: Vec<&str> = old_raw.iter().map(|l| strip(l)).collect();
        let old_keys: Vec<&str> = old_raw.iter().map(|l| js_trim(l)).collect();
        let added_keys: Vec<&str> = added.iter().map(|l| js_trim(l)).collect();
        let key = |j: usize| match rope_line(after, j) {
            Cow::Borrowed(l) => Cow::Borrowed(js_trim(l)),
            Cow::Owned(l) => Cow::Owned(js_trim(&l).to_string()),
        };
        let new_lines = RopeLines(after);
        let t = LineTexts { old: &old_lines, new: &new_lines, ignore_whitespace };
        let gone = last_before + 1 - first;
        let Some(changes) = kept.rebuild(&t, &old_keys, first, gone, &added_keys, key, line_diff_deadline()) else {
            return Self::build(old, Some(&after.to_string()), ignore_whitespace, self.encoding, self.eol_only);
        };
        // The changes before the edit that stayed as they were keep their marks, and those after it; the others' go while
        // the new side's lines are still as they were, and the new ones' come from their lines.
        let (by, edit_end) = (added.len() as isize - gone as isize, first + added.len());
        let prev = &self.changes;
        let mut k = 0;
        while k < prev.len() && k < changes.len() && prev[k] == changes[k] && changes[k].new.end <= first {
            k += 1;
        }
        let mut s = 0;
        while s < prev.len() - k
            && s < changes.len() - k
            && changes[changes.len() - 1 - s].new.start >= edit_end
            && same_moved(&prev[prev.len() - 1 - s], &changes[changes.len() - 1 - s], by)
        {
            s += 1;
        }
        let gone_changes = self.changes[k..self.changes.len() - s].to_vec();
        clear_changes(&gone_changes, &mut self.old, &mut self.new);
        self.splice_widest(first, last_before + 1, &added);
        mark_changes(&changes[k..changes.len() - s], &old_raw, &new_lines, &mut self.old, &mut self.new);
        self.ops = change_ops(&changes, old_raw.len(), after.len_lines());
        (self.changes, self.kept) = (changes, Some(kept));
        self.raw = None;
        self
    }

    /// The new side's lines `from..to` made anew from `raw`, and its widest line again: looked for over every line only
    /// when one that went was the widest.
    fn splice_widest(&mut self, from: usize, to: usize, raw: &[&str]) {
        let widest = self.new.lines[from..to].iter().any(|l| l.text.len() >= self.widest.1);
        self.new.splice(from, to, raw);
        self.widest.1 = if widest {
            widest_of(&self.new)
        } else {
            self.new.lines[from..from + raw.len()].iter().map(|l| l.text.len()).fold(self.widest.1, usize::max)
        };
    }
}

/// A side's widest line, in characters.
fn widest_of(side: &Side) -> usize {
    side.lines.iter().map(|l| l.text.len()).max().unwrap_or(0)
}

/// A rope's lines, as `Lines` reads them: without their `\r`.
struct RopeLines<'a>(&'a Rope);

impl Lines for RopeLines<'_> {
    fn count(&self) -> usize {
        self.0.len_lines()
    }
    fn line(&self, i: usize) -> Cow<'_, str> {
        match rope_line(self.0, i) {
            Cow::Borrowed(l) => Cow::Borrowed(strip(l)),
            Cow::Owned(l) => Cow::Owned(strip(&l).to_string()),
        }
    }
}

/// `b` is `a` with its new lines moved down `by`.
fn same_moved(a: &LineChange, b: &LineChange, by: isize) -> bool {
    let m = |n: usize| n.wrapping_add_signed(by);
    a.old == b.old
        && (m(a.new.start)..m(a.new.end)) == b.new
        && a.inner.len() == b.inner.len()
        && a.inner.iter().zip(&b.inner).all(|(x, y)| x.moved(by) == *y)
}

/// A rope's line `j` without its `\n`, as `split_lines` cuts a string: borrowed, but for one that spans two chunks.
fn rope_line(rope: &Rope, j: usize) -> Cow<'_, str> {
    let l = rope.line(j);
    let n = l.len_bytes();
    let l = if n > 0 && l.byte(n - 1) == b'\n' { l.byte_slice(..n - 1) } else { l };
    l.into()
}

/// A rope's lines without their `\n`, as `split_lines` cuts a string: borrowed, but for one that spans two chunks.
fn rope_lines(rope: &Rope) -> Vec<Cow<'_, str>> {
    rope.lines()
        .map(|l| {
            let n = l.len_bytes();
            let l = if n > 0 && l.byte(n - 1) == b'\n' { l.byte_slice(..n - 1) } else { l };
            l.into()
        })
        .collect()
}

/// How many bytes two ropes start with alike, chunk against chunk.
fn rope_prefix(a: &Rope, b: &Rope) -> usize {
    let (mut ca, mut cb) = (a.chunks(), b.chunks());
    let (mut x, mut y, mut n): (&[u8], &[u8], usize) = (&[], &[], 0);
    loop {
        if x.is_empty() {
            let Some(c) = ca.next() else { return n };
            x = c.as_bytes();
        }
        if y.is_empty() {
            let Some(c) = cb.next() else { return n };
            y = c.as_bytes();
        }
        let k = common_prefix(x, y);
        n += k;
        if k < x.len().min(y.len()) {
            return n;
        }
        (x, y) = (&x[k..], &y[k..]);
    }
}

/// How many bytes two ropes end with alike, `max` at most.
fn rope_suffix(a: &Rope, b: &Rope, max: usize) -> usize {
    let (mut ca, mut cb) = (a.chunks_at_byte(a.len_bytes()).0.reversed(), b.chunks_at_byte(b.len_bytes()).0.reversed());
    let (mut x, mut y, mut n): (&[u8], &[u8], usize) = (&[], &[], 0);
    while n < max {
        if x.is_empty() {
            let Some(c) = ca.next() else { break };
            x = c.as_bytes();
        }
        if y.is_empty() {
            let Some(c) = cb.next() else { break };
            y = c.as_bytes();
        }
        let k = common_prefix_rev(x, y);
        n += k;
        if k < x.len().min(y.len()) {
            break;
        }
        (x, y) = (&x[..x.len() - k], &y[..y.len() - k]);
    }
    n.min(max)
}

/// Each side's colours so far, from its top, in display offsets: pieces, so a frame can hold them
/// while more arrive.
#[derive(Clone, Default)]
pub(super) struct Highlight {
    pub(super) old: Vec<Arc<Vec<Vec<Span>>>>,
    pub(super) new: Vec<Arc<Vec<Vec<Span>>>>,
}

pub(super) struct Colours {
    pub(super) old_side: bool,
    pub(super) spans: Vec<Vec<Span>>,
}

/// The line a selection takes from row `r`.
pub(super) fn row_line<'a>(data: &'a DiffData, r: &Row, split: bool, old_side: bool) -> Option<&'a Line> {
    if matches!(r.kind, RowKind::Hidden { .. } | RowKind::HunkHeader { .. } | RowKind::Zone { .. }) {
        return None;
    }
    if split {
        if old_side { r.old.map(|i| &data.old.lines[i as usize]) } else { r.new.map(|i| &data.new.lines[i as usize]) }
    } else {
        r.new.map(|i| &data.new.lines[i as usize]).or_else(|| r.old.map(|i| &data.old.lines[i as usize]))
    }
}

fn blob_text(v: &Value) -> Option<String> {
    v["text"].as_str().map(str::to_string)
}

/// A side's tokenizer, raw lines and how far it's got; `None`: it stays plain.
pub(super) fn colourable<'a>(path: &str, text: Option<&'a str>) -> Option<(Tokenizer, Vec<&'a str>, usize)> {
    let text = text?;
    Some((Tokenizer::new(highlight_language(path, text)?)?, text.split('\n').collect(), 0))
}

pub(crate) struct Texts {
    pub(super) path: String,
    pub(super) old: Option<String>,
    pub(super) new: Option<String>,
}

impl Texts {
    /// Colours only the new side: what typing changed.
    pub(crate) fn new_side(path: String, new: String) -> Self {
        Self { path, old: None, new: Some(new) }
    }
}

pub(super) enum Read {
    Text(Arc<DiffData>, Texts),
    Binary(Binary),
    Notice(Notice),
}

/// A binary that isn't shown as an image: its hex dump. An image too, in File History's File.
pub(super) fn wants_hex(c: &Contents, history_file: bool) -> bool {
    let v = &c.v;
    let binary = |s: &Value| s["binary"].as_bool() == Some(true);
    let any = binary(&v["old"]) || binary(&v["new"]);
    any && v["tooLarge"].as_bool() != Some(true)
        && (v["image"].as_bool() != Some(true) || history_file)
        && !shows_pdf(c)
}

/// Each side there with its bytes, as `diffContents` marked it raw and `blobBytes` read it.
fn with_bytes(c: &Contents, binary: bool) -> bool {
    ["old", "new"].iter().all(|k| {
        !c.v[*k].is_object() || ((!binary || c.v[*k]["binary"].as_bool() == Some(true)) && c.bytes(k).is_some())
    })
}

/// The core's `pdf` flag, and every side there with its bytes (web: `isPdf`).
fn shows_pdf(c: &Contents) -> bool {
    let v = &c.v;
    v["pdf"].as_bool() == Some(true)
        && v["tooLarge"].as_bool() != Some(true)
        && (v["old"].is_object() || v["new"].is_object())
        && with_bytes(c, false)
}

/// A media path, loaded, and each side there binary with its bytes (web: `showsMedia`).
pub(super) fn shows_media(c: &Contents) -> bool {
    let v = &c.v;
    v["media"].as_bool() == Some(true)
        && v["tooLarge"].as_bool() != Some(true)
        && (v["old"].is_object() || v["new"].is_object())
        && with_bytes(c, true)
}

fn side_bytes(c: &Contents, key: &str) -> Option<(Arc<Vec<u8>>, u64)> {
    let bytes = c.bytes(key)?.clone();
    let size = c.v[key]["size"].as_u64().unwrap_or(bytes.len() as u64);
    Some((bytes, size))
}

/// `defer`: a rendered view or a table will show instead of the source, which waits (`DiffData::waiting`). `unaligned`: a long
/// file's text to show while its lines are compared (`DiffData::build_showing`), with its texts to colour meanwhile.
#[allow(clippy::too_many_arguments)]
pub(super) fn contents(
    path: &str,
    old_path_markdown: bool,
    c: &Contents,
    ignore_whitespace: bool,
    history_file: bool,
    defer: bool,
    svg: &crate::svg::Svg,
    unaligned: impl FnOnce(Arc<DiffData>, Texts),
) -> Read {
    let v = &c.v;
    if v["tooLarge"].as_bool() == Some(true) {
        let size = |k: &str| v[k]["size"].as_u64();
        return Read::Notice(Notice::TooLarge { old: size("old"), new: size("new"), forced: false });
    }
    let missing = crate::lfs::lfs_missing(v);
    if !missing.is_empty() {
        return Read::Notice(Notice::Lfs(missing));
    }
    if let Some(size) = c.held {
        return Read::Notice(Notice::Held(size));
    }
    let binary = |s: &Value| s["binary"].as_bool() == Some(true);
    // A PDF shows as pages in File History too (`FileHistory`'s `PdfBody`).
    if shows_pdf(c) {
        let encoding =
            v["new"]["encoding"].as_str().or(v["old"]["encoding"].as_str()).unwrap_or_default().to_string().into();
        return Read::Binary(Binary::Pdf {
            old: side_bytes(c, "old"),
            new: side_bytes(c, "new"),
            binary: binary(&v["old"]) || binary(&v["new"]),
            encoding,
        });
    }
    if shows_media(c)
        && !history_file
        && let Some((kind, mime)) = crate::media::media_of(path)
    {
        let side = |k: &str| side_bytes(c, k).map(|(b, size)| crate::media::MediaSide::of(&b, size, kind, mime));
        return Read::Binary(Binary::Media(Box::new((side("old"), side("new")))));
    }
    let image_side = |k: &str| decode_side(&v[k], c.bytes(k).map(|b| b.as_slice()), svg);
    if v["image"].as_bool() == Some(true) && (binary(&v["old"]) || binary(&v["new"])) {
        return Read::Binary(Binary::Image { old: image_side("old"), new: image_side("new"), svg: None });
    }
    let (old, new) = (blob_text(&v["old"]), blob_text(&v["new"]));
    let encoding = v["new"]["encoding"].as_str().or(v["old"]["encoding"].as_str()).unwrap_or_default().to_string();
    let eol_only = (v["eolOnly"].as_bool() == Some(true)).then(|| (eol_label(&v["old"]), eol_label(&v["new"])));
    // A Markdown file's rendered view and a CSV's or TSV's table read the texts as they are.
    let rendered =
        crate::md::files::is_markdown_path(path) || old_path_markdown || crate::delimited::delimiter_of(path).is_some();
    if rendered && defer {
        return Read::Text(
            Arc::new(DiffData::waiting(old.as_deref(), new.as_deref(), encoding.into(), eol_only)),
            Texts { path: path.to_string(), old: None, new: None },
        );
    }
    let svg_image = path.to_lowercase().ends_with(".svg") && !history_file;
    // A Markdown file's, a table's or an SVG's source waits for its diff: their other views read what it's built with.
    let mut built = if svg_image || rendered {
        DiffData::build(old.as_deref(), new.as_deref(), ignore_whitespace, encoding.into(), eol_only)
    } else {
        DiffData::build_showing(
            old.as_deref(),
            new.as_deref(),
            ignore_whitespace,
            encoding.into(),
            eol_only,
            ALIGN_WAIT,
            |d| unaligned(Arc::new(d), Texts { path: path.to_string(), old: old.clone(), new: new.clone() }),
        )
    };
    if rendered {
        built.raw = Some((old.as_deref().unwrap_or("").into(), new.as_deref().unwrap_or("").into()));
    }
    let data = Arc::new(built);
    let texts = Texts { path: path.to_string(), old, new };
    // An SVG is an image with its text behind the Source toggle; File History's File shows it as text.
    if svg_image {
        return Read::Binary(Binary::Image {
            old: image_side("old"),
            new: image_side("new"),
            svg: Some((data, texts)),
        });
    }
    Read::Text(data, texts)
}
