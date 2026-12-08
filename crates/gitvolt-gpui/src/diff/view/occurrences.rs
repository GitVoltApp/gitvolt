//! Monaco's occurrence highlights, as a plain-text editor has them: the caret in a word marks the word's whole-word,
//! case-sensitive occurrences in its side (the word highlighter's textual provider), and a selection on one line marks
//! its text's other occurrences, as Find's Match case and Whole word would find them (`SelectionHighlighter`). The word's
//! show in the minimap and the overview ruler too; the selection's don't, as Monaco leaves them out where a word
//! highlighter is.
//!
//! They're worked out off the frame: what's drawn notices the caret, the selection, the text or the focus changed, and a
//! task finds them on a worker, the word's 50 ms after the caret stops (`WordHighlighter`'s delayer). Typing, or the text
//! read again, clears them until the caret moves; so does the keyboard leaving the text, for the word's.

use super::data::{DiffData, row_line};
use super::state::{DiffState, TextPos};
use crate::app::GitVolt;
use crate::diff::model::{Line, Row, RowKind};
use crate::find::FindFlags;
use gpui::*;
use regex::Regex;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// A side's line and the bytes of an occurrence in it.
pub(crate) type Mark = (u32, usize, usize);

/// Monaco's `USUAL_WORD_SEPARATORS`: with whitespace, what a whole word starts and ends at.
const SEPARATORS: &str = "`~!@#$%^&*()-=+[{]}\\|;:'\",.<>/?";
/// `findMatches`' limit.
const MAX_MATCHES: usize = 999;
/// `selectionHighlightMaxLength`, in UTF-16 units.
const MAX_SELECTION: usize = 200;
/// `isTooLargeForTokenization`: past either, Monaco highlights nothing.
const MAX_BYTES: usize = 20 * 1024 * 1024;
const MAX_LINES: usize = 300_000;
/// The word highlighter's delayer.
const WORD_DELAY: Duration = Duration::from_millis(50);

/// Monaco's `DEFAULT_WORD_REGEXP`: a number with a decimal point, or a run of anything but separators and whitespace.
/// GitVolt's editors register no language configurations, so every file's words are these.
fn word_pattern() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(-?[0-9]*\.[0-9][0-9A-Za-z_]*)|([^`~!@#$%^&*()\-=+\[{\]}\\|;:'",.<>/?\s\x{FEFF}]+)"#)
            .expect("the word pattern parses")
    })
}

/// The word at byte `at` of `text` (`getWordAtPosition`): one touching it, before or after.
pub(crate) fn word_at(text: &str, at: usize) -> Option<(usize, usize)> {
    word_pattern().find_iter(text).take_while(|m| m.start() <= at).find(|m| at <= m.end()).map(|m| (m.start(), m.end()))
}

fn separates(c: Option<char>) -> bool {
    c.is_none_or(|c| matches!(c, ' ' | '\t' | '\r' | '\n') || SEPARATORS.contains(c))
}

/// `isValidMatch` with the usual separators: a separator or the line's edge on each side, or a match that starts or ends
/// with one.
fn whole_word(text: &str, from: usize, to: usize) -> bool {
    let (before, after) = (&text[..from], &text[to..]);
    let (first, last) = (text[from..to].chars().next(), text[from..to].chars().next_back());
    (from == 0 || separates(before.chars().next_back()) || first.is_some_and(|c| separates(Some(c))))
        && (to == text.len() || separates(after.chars().next()) || last.is_some_and(|c| separates(Some(c))))
}

/// What a search looks for: text as it is, or with case folded.
enum Needle {
    Exact(String),
    Folded(Regex),
}

impl Needle {
    fn new(text: &str, case: bool) -> Option<Self> {
        if case {
            return Some(Self::Exact(text.to_string()));
        }
        regex::RegexBuilder::new(&regex::escape(text)).case_insensitive(true).build().ok().map(Self::Folded)
    }

    /// The next match in `text` from byte `at`.
    fn next(&self, text: &str, at: usize) -> Option<(usize, usize)> {
        match self {
            Self::Exact(s) => text[at..].find(s.as_str()).map(|i| (at + i, at + i + s.len())),
            Self::Folded(re) => re.find_at(text, at).map(|m| (m.start(), m.end())),
        }
    }
}

/// `needle`'s matches in `lines`, in order, up to `findMatches`' limit: a match that isn't a whole word when one's asked
/// for is passed over, the search going on from its end.
fn find_in(lines: &[Line], needle: &Needle, whole: bool) -> Vec<Mark> {
    let mut out = Vec::new();
    for (n, line) in lines.iter().enumerate() {
        let text: &str = &line.text;
        let mut at = 0;
        while let Some((from, to)) = needle.next(text, at).filter(|m| m.1 > m.0) {
            if !whole || whole_word(text, from, to) {
                out.push((n as u32, from, to));
                if out.len() == MAX_MATCHES {
                    return out;
                }
            }
            at = to;
        }
    }
    out
}

/// What's marked, on one side's lines.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct Occurrences {
    pub(crate) old_side: bool,
    /// The word under the caret, and its occurrences (`wordHighlightText`), the caret's own among them.
    pub(crate) word: Option<String>,
    pub(crate) words: Vec<Mark>,
    /// The selection's text's other occurrences (`selectionHighlight`).
    pub(crate) selected: Vec<Mark>,
}

/// The marks of `list` on line `n`.
pub(crate) fn on_line(list: &[Mark], n: u32) -> &[Mark] {
    let from = list.partition_point(|m| m.0 < n);
    let to = from + list[from..].partition_point(|m| m.0 == n);
    &list[from..to]
}

/// What to look for, from the caret or the selection.
pub(crate) struct Query {
    old_side: bool,
    /// The selection's line and bytes (the caret's, empty).
    at: Mark,
    /// The word the caret's in, or the selection is within (`_run`): none without the keyboard.
    word: Option<String>,
    /// The selected text, and Find's Match case and Whole word (`MultiCursorSession.create`).
    selected: Option<(String, bool, bool)>,
}

impl Query {
    /// `ends`: the selection's anchor and head, and its side in Split. `find`: Find's query while it's open, its toggles
    /// whether or not.
    pub(crate) fn of(
        diff: &DiffState,
        ends: (TextPos, TextPos, bool),
        focused: bool,
        find: (Option<&str>, FindFlags),
    ) -> Option<Self> {
        let (anchor, head, old_side) = ends;
        if anchor.row != head.row {
            return None;
        }
        let (data, r) = (diff.data.as_ref()?, diff.rows.get(head.row)?);
        let split = diff.split();
        let text: &str = &row_line(data, r, split, old_side)?.text;
        let old_side = if split { old_side } else { r.new.is_none() };
        let n = if old_side { r.old } else { r.new }?;
        let floor = |b: usize| crate::diff::model::floor_boundary(text, b.min(text.len()));
        let (from, to) = (floor(anchor.byte.min(head.byte)), floor(anchor.byte.max(head.byte)));
        let word =
            word_at(text, from).filter(|&(a, b)| focused && a <= from && to <= b).map(|(a, b)| text[a..b].into());
        let (query, flags) = find;
        let selected = Some(&text[from..to])
            .filter(|s| {
                !s.bytes().all(|b| b == b' ' || b == b'\t') && s.encode_utf16().count() <= MAX_SELECTION
                // Find already marks the same matches.
                && !query.is_some_and(|q| {
                    !flags.regex && if flags.case { q == *s } else { q.to_lowercase() == s.to_lowercase() }
                })
            })
            .map(|s| (s.to_string(), flags.case, flags.word));
        Some(Self { old_side, at: (n, from, to), word, selected })
    }

    /// The marks in `data`; `was`: the last ones, whose word's occurrences stand if it's the same word.
    pub(crate) fn run(&self, data: &DiffData, was: Option<(bool, String, Vec<Mark>)>) -> Occurrences {
        let lines = if self.old_side { &data.old.lines } else { &data.new.lines };
        let mut out = Occurrences { old_side: self.old_side, word: self.word.clone(), ..Default::default() };
        if lines.len() > MAX_LINES || lines.iter().map(|l| l.text.len() + 1).sum::<usize>() > MAX_BYTES {
            return out;
        }
        if let Some(word) = &self.word {
            out.words = match was {
                Some((old_side, w, marks)) if old_side == self.old_side && w == *word => marks,
                _ => find_in(lines, &Needle::Exact(word.clone()), true),
            };
        }
        if let Some((text, case, whole)) = &self.selected
            && let Some(needle) = Needle::new(text, *case)
        {
            let (n, from, to) = self.at;
            // Not the selection itself, nor one that runs into it from before (`_setState`).
            out.selected = find_in(lines, &needle, *whole)
                .into_iter()
                .filter(|&(m, a, b)| m != n || (a, b) != (from, to) && !(a < from && b > from))
                .collect();
        }
        out
    }
}

/// What the marks were last worked out for.
#[derive(Clone)]
struct Seen {
    /// Weak, so another text can't take its address while it's kept.
    data: std::sync::Weak<DiffData>,
    ends: Option<(TextPos, TextPos, bool)>,
    focused: bool,
    split: bool,
    serial: u64,
}

/// Rows and the marks on them, held weakly so neither address goes to another while it's kept, and the rows of the marks.
type RowsOf = (Weak<Vec<Row>>, Weak<Occurrences>, Rc<Vec<usize>>);

/// A diff's occurrence highlights: what they're of, the marks, and the task finding them.
#[derive(Default)]
pub(crate) struct OccurrenceState {
    seen: RefCell<Option<Seen>>,
    pub(crate) found: RefCell<Rc<Occurrences>>,
    task: RefCell<Option<Task<()>>>,
    /// The rows of the word's occurrences, as last worked out for these rows and these marks.
    rows: RefCell<Option<RowsOf>>,
}

thread_local! {
    static SERIAL: Cell<u64> = const { Cell::new(0) };
}

impl OccurrenceState {
    fn serial(&self) -> Option<u64> {
        self.seen.borrow().as_ref().map(|s| s.serial)
    }

    pub(crate) fn marks(&self) -> Rc<Occurrences> {
        self.found.borrow().clone()
    }

    fn set(&self, found: Occurrences) {
        *self.found.borrow_mut() = Rc::new(found);
    }

    /// The rows the word's occurrences are on, each once, in order: a text row with that line of the marks' side.
    pub(crate) fn word_rows(&self, rows: &Rc<Vec<Row>>) -> Rc<Vec<usize>> {
        let found = self.marks();
        if let Some((r, f, out)) = &*self.rows.borrow()
            && std::ptr::eq(r.as_ptr(), Rc::as_ptr(rows))
            && std::ptr::eq(f.as_ptr(), Rc::as_ptr(&found))
        {
            return out.clone();
        }
        let mut out = Vec::new();
        if !found.words.is_empty() {
            for (ix, r) in rows.iter().enumerate() {
                if matches!(r.kind, RowKind::Hidden { .. } | RowKind::HunkHeader { .. } | RowKind::Zone { .. }) {
                    continue;
                }
                if let Some(n) = if found.old_side { r.old } else { r.new }
                    && !on_line(&found.words, n).is_empty()
                {
                    out.push(ix);
                }
            }
        }
        let out = Rc::new(out);
        *self.rows.borrow_mut() = Some((Rc::downgrade(rows), Rc::downgrade(&found), out.clone()));
        out
    }
}

impl DiffState {
    /// The selection's ends and side, or the editor's caret when nothing's selected.
    pub(super) fn occurrence_ends(&self) -> Option<(TextPos, TextPos, bool)> {
        match (self.selection, self.edit.as_ref().and(self.caret)) {
            (Some(s), _) => Some((s.anchor, s.head, s.old_side)),
            (None, Some(c)) => Some((c, c, false)),
            _ => None,
        }
    }
}

/// From the frame: what the marks are of changed, so the ones that no longer hold go, and a task finds the new ones.
pub(super) fn watch(diff: &DiffState, cx: &mut Context<GitVolt>) {
    let Some(data) = diff.data.as_ref() else { return };
    let o = &diff.occurrences;
    let (ends, focused, split) = (diff.occurrence_ends(), diff.has_keys.get(), diff.split());
    let was = o.seen.borrow().clone();
    let same_text = was.as_ref().is_some_and(|s| std::ptr::eq(s.data.as_ptr(), Arc::as_ptr(data)));
    if same_text && was.as_ref().is_some_and(|s| (s.ends, s.focused, s.split) == (ends, focused, split)) {
        return;
    }
    let serial = SERIAL.with(|s| s.replace(s.get() + 1)) + 1;
    *o.seen.borrow_mut() = Some(Seen { data: Arc::downgrade(data), ends, focused, split, serial });
    let found = o.marks();
    let one_line = ends.is_some_and(|(a, h, _)| a.row == h.row);
    // Typing or a new read (`onDidChangeModelContent`), or the selection across lines: none hold. Typing's stay cleared
    // until the caret moves.
    if !same_text || !one_line {
        o.task.borrow_mut().take();
        if *found != Occurrences::default() {
            o.set(Occurrences::default());
        }
        return;
    }
    let empty = ends.is_some_and(|(a, h, _)| a == h);
    // The keyboard gone, the word's go; a caret with nothing selected, the selection's.
    if (!focused && !found.words.is_empty()) || (empty && !found.selected.is_empty()) {
        let keep = |list: &Vec<Mark>, keep: bool| if keep { list.clone() } else { Vec::new() };
        o.set(Occurrences {
            words: keep(&found.words, focused),
            selected: keep(&found.selected, !empty),
            word: found.word.clone().filter(|_| focused),
            old_side: found.old_side,
        });
    }
    if !focused && empty {
        o.task.borrow_mut().take();
        return;
    }
    let task = cx.spawn(async move |this, cx| {
        // A selection's at once, as Monaco's; the word's once the caret stops.
        if empty {
            cx.background_executor().timer(WORD_DELAY).await;
        }
        let asked = this.update(cx, |this, _| {
            let tab =
                this.tabs.iter().find(|t| t.diff.as_ref().is_some_and(|d| d.occurrences.serial() == Some(serial)))?;
            let d = tab.diff.as_ref()?;
            let find = (tab.find.open.then(|| tab.find.query.trim()), tab.find.flags);
            let query = Query::of(d, d.occurrence_ends()?, focused, find)?;
            let was = d.occurrences.marks();
            let was = was.word.clone().map(|w| (was.old_side, w, was.words.clone()));
            Some((query, d.data.clone()?, was))
        });
        let found = match asked {
            Ok(Some((query, data, was))) => cx.background_executor().spawn(async move { query.run(&data, was) }).await,
            Ok(None) => Occurrences::default(),
            Err(_) => return,
        };
        this.update(cx, |this, cx| {
            let Some(d) =
                this.tabs.iter().filter_map(|t| t.diff.as_ref()).find(|d| d.occurrences.serial() == Some(serial))
            else {
                return;
            };
            if *d.occurrences.marks() != found {
                d.occurrences.set(found);
                cx.notify();
            }
        })
        .ok();
    });
    *o.task.borrow_mut() = Some(task);
}

/// The overview ruler's marks (`DecorationsOverviewRuler`): lines from `top` to `bottom` of `total` px of content, in a
/// strip `strip` px high at display scale `scale`, each at least 6 px, and those a device pixel apart or less run
/// together; as (top, bottom), on whole device pixels.
pub(crate) fn ruler_marks(
    lines: impl Iterator<Item = (f32, f32)>,
    total: f32,
    strip: f32,
    scale: f32,
) -> Vec<(f32, f32)> {
    let canvas = (strip * scale).floor();
    let ratio = canvas / total.max(1.);
    let min = (6. * scale).floor();
    let half = (min / 2.).floor();
    let mut out: Vec<(f32, f32)> = Vec::new();
    for (top, bottom) in lines {
        let (mut y1, mut y2) = ((top * ratio).floor(), (bottom * ratio).floor());
        if y2 - y1 < min {
            let centre = ((y1 + y2) / 2.).floor().max(half).min(canvas - half);
            (y1, y2) = (centre - half, centre + half);
        }
        match out.last_mut() {
            Some(last) if y1 <= last.1 + 1. => last.1 = last.1.max(y2),
            _ => out.push((y1, y2)),
        }
    }
    out.into_iter().map(|(a, b)| (a / scale, b / scale)).collect()
}

/// The overview ruler's centre lane across a strip `width` px wide (`_initLanes`, three lanes after a device pixel): its
/// left and width, on whole device pixels.
pub(crate) fn centre_lane(width: f32, scale: f32) -> (f32, f32) {
    let rest = (width * scale).floor() - 1.;
    let side = (rest / 3.).floor();
    ((1. + side) / scale, (rest - 2. * side) / scale)
}

/// The word's occurrences on `rows` as marks in the overview ruler `strip`, beside text laid out by `layout`.
pub(super) fn paint_ruler_marks(
    rows: Rc<Vec<usize>>,
    layout: &super::layout::Layout,
    strip: Bounds<Pixels>,
    window: &mut Window,
) {
    if rows.is_empty() {
        return;
    }
    let scale = window.scale_factor();
    let h = crate::metrics::line_h();
    let lines = rows.iter().filter_map(|&r| layout.offsets.get(r).map(|&top| (top, top + h)));
    let (x, w) = centre_lane(strip.size.width.as_f32(), scale);
    // The canvas' corner, on a device pixel, as the marks are from it.
    let snap = |v: Pixels| (v.as_f32() * scale).round() / scale;
    let (left, top) = (snap(strip.origin.x) + x, snap(strip.origin.y));
    let colour = crate::theme::editor().ruler_word_highlight;
    for (y1, y2) in ruler_marks(lines, layout.total(), strip.size.height.as_f32(), scale) {
        window.paint_quad(fill(Bounds::new(point(px(left), px(top + y1)), size(px(w), px(y2 - y1))), colour));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn a_word_is_monacos_default_word() {
        let line = "let alpha_1 = beta.gamma(-1.5) + $x;";
        let word = |at: usize| word_at(line, at).map(|(a, b)| &line[a..b]);
        assert_eq!(word(4), Some("alpha_1"), "at its start");
        assert_eq!(word(11), Some("alpha_1"), "touching its end");
        assert_eq!(word(12), None, "on the space between `alpha_1` and `=`");
        assert_eq!(word(18), Some("beta"), "before the dot, `beta`'s end");
        assert_eq!(word(19), Some("gamma"), "after it");
        assert_eq!(word(26), Some("-1.5"), "a number with its sign and point");
        assert_eq!(word(34), Some("x"), "`$` separates");
    }

    #[test]
    fn whole_words_stop_at_separators_and_whitespace() {
        let text = "alpha alphabet _alpha alpha.x (alpha) alpha";
        let found: Vec<(usize, usize)> =
            find_in(&crate::diff::model::Side::new(Some(text)).lines, &Needle::Exact("alpha".into()), true)
                .iter()
                .map(|m| (m.1, m.2))
                .collect();
        assert_eq!(found, [(0, 5), (22, 27), (31, 36), (38, 43)]);
        // A match that starts or ends with a separator is whole at that end.
        assert!(whole_word(".x", 0, 1) && whole_word("a.", 1, 2));
    }

    #[test]
    fn a_search_stops_at_findmatches_limit() {
        let lines = crate::diff::model::Side::new(Some(&"a a\n".repeat(600))).lines;
        assert_eq!(find_in(&lines, &Needle::Exact("a".into()), true).len(), MAX_MATCHES);
    }

    #[test]
    fn the_rulers_marks_are_six_pixels_at_least_and_run_together() {
        // 1,000 lines of 20 px in a 500 px strip: a line is 10 device pixels at 1, 12 at 1.2.
        let line = |n: f32| (n * 20., n * 20. + 20.);
        assert_eq!(ruler_marks([line(0.)].into_iter(), 20_000., 500., 1.), [(0., 6.)], "kept inside at the top");
        assert_eq!(ruler_marks([line(999.)].into_iter(), 20_000., 500., 1.), [(494., 500.)], "and at the bottom");
        assert_eq!(ruler_marks([line(100.)].into_iter(), 20_000., 500., 1.), [(47., 53.)], "centred on the line");
        assert_eq!(
            ruler_marks([line(100.), line(102.), line(300.)].into_iter(), 20_000., 500., 1.),
            [(47., 54.), (147., 153.)],
            "neighbours merge"
        );
        for (top, bottom) in ruler_marks([line(100.)].into_iter(), 20_000., 500., 1.2) {
            assert!(((top * 1.2).fract().abs() < 1e-4) && ((bottom - top) * 1.2 - 6.).abs() < 1e-4, "{top} {bottom}");
        }
    }

    #[test]
    fn the_centre_lane_is_monacos() {
        assert_eq!(centre_lane(10., 1.), (4., 3.));
        let (x, w) = centre_lane(10., 1.2);
        assert!((x * 1.2 - 4.).abs() < 1e-4 && (w * 1.2 - 5.).abs() < 1e-4, "{x} {w}");
    }
}
