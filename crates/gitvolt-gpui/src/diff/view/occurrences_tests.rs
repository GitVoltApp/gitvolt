//! The word under the caret's occurrences and the selection's, in a window, as Monaco marks them.

use super::keys_tests::{Fx, open};
use super::occurrences::Mark;
use super::paint::{PAINTED, Painted};
use super::*;
use std::prelude::v1::test;
use std::time::Duration;

const TEXT: &str = "let alpha = alpha + alphabet;\nAlpha(alpha);\nx = beta.alpha;\n";

impl Fx {
    fn words(&mut self) -> Vec<Mark> {
        self.diff(|d| d.occurrences.marks().words.clone())
    }

    fn selected(&mut self) -> Vec<Mark> {
        self.diff(|d| d.occurrences.marks().selected.clone())
    }

    /// The caret to `byte` of `row` by the keys, from a press at the line's start: a press far into a line can land a
    /// character off where the test's font is narrower than the metrics'.
    fn caret(&mut self, row: usize, byte: usize, old_side: bool) {
        self.click(row, 0, old_side);
        if byte > 0 {
            self.keys(&vec!["right"; byte].join(" "));
        }
    }

    /// The word highlighter's delay, gone by.
    fn wait(&mut self) {
        self.cx.executor().advance_clock(Duration::from_millis(60));
        self.cx.run_until_parked();
    }

    /// What the next frame paints.
    fn painted(&mut self) -> Vec<Painted> {
        PAINTED.take();
        self.window.update(&mut self.cx, |_, _, cx| cx.notify()).unwrap();
        self.cx.run_until_parked();
        PAINTED.take()
    }
}

#[gpui::test]
fn the_caret_in_a_word_marks_its_whole_word_occurrences_once_it_stops(cx: &mut TestAppContext) {
    let mut f = open(cx, TEXT, TEXT, Mode::Inline, false);
    let r0 = f.row(false, 0);
    f.caret(r0, 6, false);
    assert_eq!(f.words(), [], "not before the delay");
    f.wait();
    // Not `alphabet` nor `Alpha`: whole words, case-sensitive. `beta.alpha`'s, after a separator.
    let want = [(0, 4, 9), (0, 12, 17), (1, 6, 11), (2, 9, 14)];
    assert_eq!(f.words(), want);
    assert_eq!(f.selected(), [], "nothing's selected");
    let painted = f.painted();
    let rows: Vec<(usize, usize, usize)> = painted
        .iter()
        .filter_map(|p| match *p {
            Painted::Occurrence(row, a, b, true) => Some((row, a, b)),
            _ => None,
        })
        .collect();
    let (r1, r2) = (f.row(false, 1), f.row(false, 2));
    assert_eq!(rows, [(r0, 4, 9), (r0, 12, 17), (r1, 6, 11), (r2, 9, 14)], "each drawn on its row");
    // Within the same word, they stay; off any word, they go once the caret stops.
    f.caret(r0, 14, false);
    f.wait();
    assert_eq!(f.words(), want);
    f.caret(r0, 10, false);
    assert_eq!(f.words(), want, "until the delay");
    f.wait();
    assert_eq!(f.words(), [], "the caret on `=` is in no word");
    // A one-letter word is a word; `beta` at its end too.
    f.click(r2, 0, false);
    f.wait();
    assert_eq!(f.words(), [(2, 0, 1)]);
    f.caret(r2, 8, false);
    f.wait();
    assert_eq!(f.words(), [(2, 4, 8)], "the caret touching a word's end is in it");
}

#[gpui::test]
fn a_selection_marks_its_texts_other_occurrences_at_once(cx: &mut TestAppContext) {
    let mut f = open(cx, TEXT, TEXT, Mode::Inline, false);
    let r0 = f.row(false, 0);
    f.caret(r0, 12, false);
    f.keys("shift-right shift-right");
    // Find's Match case is off: `Al` too; not the selection itself. Within a word, the word's are marked as well.
    assert_eq!(f.selected(), [(0, 4, 6), (0, 20, 22), (1, 0, 2), (1, 6, 8), (2, 9, 11)]);
    assert_eq!(f.words(), [(0, 4, 9), (0, 12, 17), (1, 6, 11), (2, 9, 14)]);
    // Spaces alone, and a selection across lines, mark nothing.
    f.caret(r0, 9, false);
    f.keys("shift-right");
    assert_eq!((f.selected(), f.words()), (vec![], vec![]), "a space");
    f.keys("shift-down");
    f.wait();
    assert_eq!((f.selected(), f.words()), (vec![], vec![]), "two lines");
    // A caret alone: the selection's go at once.
    f.caret(r0, 20, false);
    f.keys("shift-ctrl-right");
    assert_eq!(f.selected(), [], "`alphabet` is nowhere else");
    f.caret(r0, 13, false);
    f.keys("shift-right");
    assert!(!f.selected().is_empty());
    f.keys("left");
    assert_eq!(f.selected(), [], "collapsed");
}

#[gpui::test]
fn the_minimap_and_the_ruler_mark_the_words_rows(cx: &mut TestAppContext) {
    let text: String = (0..40)
        .map(|i| if i % 10 == 3 { format!("    call(target, {i});\n") } else { format!("line {i}\n") })
        .collect();
    let mut f = open(cx, &text, &text, Mode::Inline, false);
    f.window
        .update(&mut f.cx, |v, _, cx| {
            let d = v.tabs[0].diff.as_mut().unwrap();
            d.view = ViewKind::File;
            d.relayout();
            cx.notify();
        })
        .unwrap();
    f.cx.run_until_parked();
    let r3 = f.row(false, 3);
    f.caret(r3, 12, false);
    f.wait();
    assert_eq!(f.words(), [(3, 9, 15), (13, 9, 15), (23, 9, 15), (33, 9, 15)]);
    let rows: Vec<usize> = [3, 13, 23, 33].into_iter().map(|n| f.row(false, n)).collect();
    let marks: Vec<(usize, usize, usize)> = f
        .painted()
        .iter()
        .filter_map(|p| match *p {
            Painted::MinimapMark(row, a, b) => Some((row, a, b)),
            _ => None,
        })
        .collect();
    assert_eq!(marks, rows.iter().map(|&r| (r, 9, 15)).collect::<Vec<_>>(), "where the words are in the minimap");
    assert_eq!(*f.diff(|d| d.occurrences.word_rows(&d.rows)), rows, "the scrollbar's ruler marks the same rows");
}

#[gpui::test]
fn each_side_of_a_split_marks_its_own_text(cx: &mut TestAppContext) {
    let old = "fn go(beta) {\n    beta + 1\n}\n";
    let new = "fn go(beta, gamma) {\n    beta + gamma\n}\n";
    let mut f = open(cx, old, new, Mode::Split, false);
    let (o1, n1) = (f.row(true, 1), f.row(false, 1));
    f.caret(o1, 6, true);
    f.wait();
    let marks = f.diff(|d| d.occurrences.marks());
    assert!(marks.old_side, "the old side's text");
    assert_eq!(marks.words, [(0, 6, 10), (1, 4, 8)]);
    let sides: Vec<bool> = f
        .painted()
        .iter()
        .filter_map(|p| match *p {
            Painted::Occurrence(row, ..) => Some(f.diff(|d| d.rows[row].old.is_some())),
            _ => None,
        })
        .collect();
    assert_eq!(sides.len(), 2, "drawn on the old side only");
    // The new side's `gamma`: its own, and the old side's go.
    f.caret(n1, 14, false);
    f.wait();
    let marks = f.diff(|d| d.occurrences.marks());
    assert!(!marks.old_side);
    assert_eq!(marks.words, [(0, 12, 17), (1, 11, 16)]);
}

#[gpui::test]
fn typing_clears_them_until_the_caret_moves(cx: &mut TestAppContext) {
    let mut f = open(cx, TEXT, TEXT, Mode::Inline, true);
    let r1 = f.row(false, 1);
    f.caret(r1, 8, false);
    f.wait();
    assert_eq!(f.words().len(), 4);
    f.cx.simulate_input("z");
    f.cx.run_until_parked();
    assert_eq!(f.words(), [], "typed into");
    f.keys("left");
    f.wait();
    assert_eq!(f.words(), [(1, 6, 12)], "`alzpha`, moved into");
}

/// A split diff with whitespace shown, the caret's word marked on both sides and a selection's occurrences.
#[cfg(target_os = "linux")]
#[gpui::test]
#[ignore = "pixels: just visual"]
fn golden_a_split_diff_with_whitespace_and_occurrences(cx: &mut TestAppContext) {
    use crate::visual::pixels::{assert_golden, at_scale, region, shot, with_renderer};
    with_renderer(cx, |cx| {
        let old = "fn fuel(tank: u32) -> u32 {\n    let level = tank / 2;\n\tlevel  \n}\n";
        let new = "fn fuel(tank: u32) -> u32 {\n    let level = tank / 4;\n    level + level\n}\n";
        crate::metrics::set_editor_style(crate::metrics::EditorStyle {
            whitespace: "all".into(),
            ..crate::metrics::editor_style()
        });
        let mut f = open(cx, old, new, Mode::Split, false);
        at_scale(&mut f.cx);
        let r = f.row(false, 1);
        f.caret(r, 9, false);
        f.wait();
        let body = f.diff(|d| d.body.get());
        let (x, y) = (body.origin.x.as_f32(), body.origin.y.as_f32());
        let h = crate::metrics::line_h() * 6.;
        assert_golden("split-diff", &region(&shot(&mut f.cx), (x, y, body.size.width.as_f32().min(1100.), h)));
    });
}
