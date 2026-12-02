//! What a diff shows, read off the UI thread: both sides' text, how they align, their colours, and the saved prefs.

use super::SAVED_PREFS;
use super::state::{Binary, Notice};
use crate::diff::image::decode_side;
use crate::diff::language::highlight_language;
use crate::diff::model::{Line, Mode, Row, RowKind, Side, clear_marks, line_ops, mark_words, split_lines};
use crate::diff::textmate::{Span, Tokenizer};
use gpui::*;
use serde_json::Value;
use similar::DiffOp;
use std::cell::Cell;
use std::sync::Arc;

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

/// Both sides, how they align, and what only the text decides. Built off the UI thread.
pub(crate) struct DiffData {
    pub(super) old: Side,
    pub(crate) new: Side,
    pub(super) ops: Vec<DiffOp>,
    pub(super) has_old: bool,
    pub(crate) encoding: SharedString,
    pub(crate) eol_only: bool,
    /// The widest line, in characters: how far text can scroll sideways.
    pub(super) widest: usize,
    /// A Markdown file's two texts, for its rendered views.
    pub(crate) raw: Option<(Arc<str>, Arc<str>)>,
}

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

impl DiffData {
    pub(crate) fn build(
        old: Option<&str>,
        new: Option<&str>,
        ignore_whitespace: bool,
        encoding: SharedString,
        eol_only: bool,
    ) -> Self {
        let (old_raw, new_raw) = (split_lines(old), split_lines(new));
        let ops = line_ops(&old_raw, &new_raw, ignore_whitespace);
        let (mut a, mut b) = (Side::new(old), Side::new(new));
        mark_words(&ops, &old_raw, &new_raw, &mut a, &mut b);
        let widest = a.lines.iter().chain(&b.lines).map(|l| l.text.len()).max().unwrap_or(0);
        Self { old: a, new: b, ops, has_old: old.is_some(), encoding, eol_only, widest, raw: None }
    }

    /// After typing: what `build` makes of `after`, from `self`, built of `before` against the same `old`. The two texts
    /// differ in one stretch, found by their common start and end; only its lines are made anew, then the lines are
    /// compared and marked again. On a big file, making every line of both sides was most of a keystroke's cost.
    pub(crate) fn rebuild(mut self, old: Option<&str>, before: &str, after: &str, ignore_whitespace: bool) -> Self {
        if before.is_empty() || after.is_empty() {
            return Self::build(old, Some(after), ignore_whitespace, self.encoding, self.eol_only);
        }
        let (old_raw, new_raw) = (split_lines(old), split_lines(Some(after)));
        let (b, a) = (before.as_bytes(), after.as_bytes());
        let prefix = common_prefix(b, a);
        let suffix = common_prefix_rev(&b[prefix..], &a[prefix..]);
        // A line's index is the line breaks before it: the changed bytes run from the first line to the last, inclusive.
        let breaks = |bytes: &[u8]| memchr::memchr_iter(b'\n', bytes).count();
        let first = breaks(&b[..prefix]);
        let (last_before, last_after) =
            (first + breaks(&b[prefix..b.len() - suffix]), first + breaks(&a[prefix..a.len() - suffix]));
        clear_marks(&self.ops, &mut self.old, &mut self.new);
        self.new.splice(first, last_before + 1, &new_raw[first..=last_after]);
        self.ops = line_ops(&old_raw, &new_raw, ignore_whitespace);
        mark_words(&self.ops, &old_raw, &new_raw, &mut self.old, &mut self.new);
        self.widest = self.old.lines.iter().chain(&self.new.lines).map(|l| l.text.len()).max().unwrap_or(0);
        self.raw = None;
        self
    }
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

/// A binary that isn't shown as an image: its hex dump. An image too, in File History's File. Media
/// and PDFs, which this build can't show yet, fall here as well.
pub(super) fn wants_hex(v: &Value, history_file: bool) -> bool {
    let binary = |s: &Value| s["binary"].as_bool() == Some(true);
    let any = binary(&v["old"]) || binary(&v["new"]);
    any && v["tooLarge"].as_bool() != Some(true)
        && (v["image"].as_bool() != Some(true) || history_file)
        && (history_file || !shows_pdf(v))
}

/// The core's `pdf` flag, and every side there with its bytes (web: `isPdf`).
fn shows_pdf(v: &Value) -> bool {
    let with_bytes = |s: &Value| !s.is_object() || s["base64"].as_str().is_some();
    v["pdf"].as_bool() == Some(true)
        && v["tooLarge"].as_bool() != Some(true)
        && (v["old"].is_object() || v["new"].is_object())
        && with_bytes(&v["old"])
        && with_bytes(&v["new"])
}

/// A media path, loaded, and each side there binary with its bytes (web: `showsMedia`).
pub(super) fn shows_media(v: &Value) -> bool {
    let with_bytes =
        |s: &Value| !s.is_object() || (s["binary"].as_bool() == Some(true) && s["base64"].as_str().is_some());
    v["media"].as_bool() == Some(true)
        && v["tooLarge"].as_bool() != Some(true)
        && (v["old"].is_object() || v["new"].is_object())
        && with_bytes(&v["old"])
        && with_bytes(&v["new"])
}

fn side_bytes(s: &Value) -> Option<(Arc<Vec<u8>>, u64)> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD.decode(s["base64"].as_str()?).ok()?;
    let size = s["size"].as_u64().unwrap_or(bytes.len() as u64);
    Some((Arc::new(bytes), size))
}

pub(super) fn contents(
    path: &str,
    old_path_markdown: bool,
    v: &Value,
    ignore_whitespace: bool,
    history_file: bool,
    svg: &SvgRenderer,
) -> Read {
    if v["tooLarge"].as_bool() == Some(true) {
        return Read::Notice(Notice::TooLarge);
    }
    let missing = crate::lfs::lfs_missing(v);
    if !missing.is_empty() {
        return Read::Notice(Notice::Lfs(missing));
    }
    let binary = |s: &Value| s["binary"].as_bool() == Some(true);
    if shows_pdf(v) && !history_file {
        let encoding =
            v["new"]["encoding"].as_str().or(v["old"]["encoding"].as_str()).unwrap_or_default().to_string().into();
        return Read::Binary(Binary::Pdf {
            old: side_bytes(&v["old"]),
            new: side_bytes(&v["new"]),
            binary: binary(&v["old"]) || binary(&v["new"]),
            encoding,
        });
    }
    if shows_media(v)
        && !history_file
        && let Some((kind, mime)) = crate::media::media_of(path)
    {
        let side = |s: &Value| side_bytes(s).map(|(b, size)| crate::media::MediaSide::of(&b, size, kind, mime));
        return Read::Binary(Binary::Media(Box::new((side(&v["old"]), side(&v["new"])))));
    }
    if v["image"].as_bool() == Some(true) && (binary(&v["old"]) || binary(&v["new"])) {
        return Read::Binary(Binary::Image {
            old: decode_side(&v["old"], svg),
            new: decode_side(&v["new"], svg),
            svg: None,
        });
    }
    let (old, new) = (blob_text(&v["old"]), blob_text(&v["new"]));
    let encoding = v["new"]["encoding"].as_str().or(v["old"]["encoding"].as_str()).unwrap_or_default().to_string();
    let mut built = DiffData::build(
        old.as_deref(),
        new.as_deref(),
        ignore_whitespace,
        encoding.into(),
        v["eolOnly"].as_bool() == Some(true),
    );
    // A Markdown file's rendered view and a CSV's or TSV's table read the texts as they are.
    if crate::md::files::is_markdown_path(path) || old_path_markdown || crate::delimited::delimiter_of(path).is_some() {
        built.raw = Some((old.as_deref().unwrap_or("").into(), new.as_deref().unwrap_or("").into()));
    }
    let data = Arc::new(built);
    let texts = Texts { path: path.to_string(), old, new };
    // An SVG is an image with its text behind the Source toggle; File History's File shows it as text.
    if path.to_lowercase().ends_with(".svg") && !history_file {
        return Read::Binary(Binary::Image {
            old: decode_side(&v["old"], svg),
            new: decode_side(&v["new"], svg),
            svg: Some((data, texts)),
        });
    }
    Read::Text(data, texts)
}
