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

const FAR: [u32; 4] = [10, 80, 150, 220];

/// 240 lines with `target` on lines 10, 80, 150 and 220, the 10th and 150th changed, so Hunk shows them.
fn far_apart() -> (String, String) {
    let line = |i: usize, new: bool| match i {
        80 | 220 => format!("    send(target, {i});\n"),
        10 | 150 => format!("    let speed = target + {};\n", if new { 2 } else { 1 }),
        _ => format!("line {i}\n"),
    };
    ((0..240).map(|i| line(i, false)).collect(), (0..240).map(|i| line(i, true)).collect())
}

impl Fx {
    /// `view` and `mode`, scrolled to the top.
    fn show(&mut self, view: ViewKind, mode: Mode) {
        for top in [false, true] {
            self.window
                .update(&mut self.cx, |v, _, cx| {
                    let d = v.tabs[0].diff.as_mut().unwrap();
                    if top {
                        d.scroll = 0.;
                    } else {
                        d.view = view;
                        d.set_mode(mode);
                    }
                    cx.notify();
                })
                .unwrap();
            self.cx.run_until_parked();
        }
    }

    /// The caret into line 10's `target`, on a side, and the word highlighter's delay gone by.
    fn on_target(&mut self, old_side: bool) {
        let r = self.row(old_side, 10);
        self.caret(r, 18, old_side);
        self.wait();
        assert_eq!(self.words().iter().map(|m| m.0).collect::<Vec<_>>(), FAR, "`target`'s four occurrences");
    }
}

/// `colour`'s quads in a frame within the device columns `from..to`, top to bottom.
fn marks_in(f: &crate::visual::Frame, colour: Hsla, from: f32, to: f32) -> Vec<crate::visual::Rect> {
    let mut out: Vec<_> = f.filled(colour).into_iter().filter(|r| r.l >= from - 1. && r.r <= to + 1.).collect();
    out.sort_by(|a, b| a.t.total_cmp(&b.t));
    out
}

/// That `pips` are the overview ruler's marks of the rows whose middles are at `places` of the content: one each, on whole
/// device pixels, Monaco's centre lane wide and about 6 px tall at least, each where its row is along the strip.
#[track_caller]
fn assert_pips(pips: &[crate::visual::Rect], places: &[f32], strip: (f32, f32), scale: f32, what: &str) {
    assert_eq!(pips.len(), places.len(), "{what} at {scale}x: {pips:?}");
    // The centre third of the strip after its first device pixel: the strip is 10 px, give or take its layout's rounding.
    let lane = |w: f32| {
        let rest = (w * scale).floor() - 1.;
        rest - 2. * (rest / 3.).floor()
    };
    for (p, at) in pips.iter().zip(places) {
        let whole = [p.l, p.t, p.r, p.b].iter().all(|v| (v - v.round()).abs() < 0.01);
        assert!(whole, "{what} at {scale}x: {p:?} on whole device pixels");
        // `DecorationsOverviewRuler`'s least height: 6 px, as whole device pixels either side of the middle.
        let least = 2. * ((6. * scale).floor() / 2.).floor();
        let lanes = [lane(9.5), lane(10.)];
        assert!(lanes.iter().any(|l| (p.w() - l).abs() < 0.01) && p.h() >= least - 0.01, "{what} at {scale}x: {p:?}");
        let want = strip.0 + at * (strip.1 - strip.0);
        assert!(((p.t + p.b) / 2. - want).abs() <= 2., "{what} at {scale}x: {p:?} centred on {want}");
    }
}

impl Fx {
    /// The text's body, and where the rows the word's occurrences are on are along the content, as fractions.
    fn places(&mut self) -> (Bounds<Pixels>, Vec<f32>) {
        self.diff(|d| {
            let (h, total) = (crate::metrics::line_h(), d.layout.total());
            let rows = d.occurrences.word_rows(&d.rows);
            (d.body.get(), rows.iter().map(|&r| (d.layout.offsets[r] + h / 2.) / total).collect())
        })
    }
}

#[gpui::test]
fn file_views_minimap_and_scrollbar_mark_the_words_lines_as_monacos(cx: &mut TestAppContext) {
    use crate::visual::{SCALES, at_scales};
    let (old, new) = far_apart();
    let mut f = open(cx, &old, &new, Mode::Inline, false);
    f.show(ViewKind::File, Mode::Inline);
    f.on_target(false);
    let (body, places) = f.places();
    let caret = f.row(false, 10);
    let rows: Vec<usize> = FAR.iter().map(|&n| f.row(false, n)).collect();
    let e = crate::theme::editor();
    let half = |c: Hsla| Hsla { a: c.a * 0.5, ..c };
    at_scales(
        &mut f.cx,
        &SCALES,
        &[0.],
        |_, _| {},
        |fr| {
            let s = fr.scale;
            let (top, right) = (body.origin.y.as_f32() * s, body.right().as_f32() * s);
            let line = |row: usize| top + row as f32 * 2. * s;
            // The map starts at the file's top: each occurrence's line is at its row's place, two pixels a line.
            let marks = marks_in(fr, e.minimap_occurrence, right, f32::MAX);
            assert_eq!(marks.len(), 4, "a mark on each occurrence at {s}x: {marks:?}");
            for (m, &row) in marks.iter().zip(&rows) {
                assert!((m.t - line(row)).abs() <= 1. && m.h() >= 2. && m.w() >= 6., "{row} at {s}x: {m:?}");
                assert!(
                    [m.l, m.t, m.r, m.b].iter().all(|v| (v - v.round()).abs() < 0.01),
                    "whole pixels at {s}x: {m:?}"
                );
            }
            // A band across the map on each line, at half strength: the selection's on the caret's, the word's on the others.
            let bands = marks_in(fr, half(e.minimap_occurrence), right, f32::MAX);
            let tops: Vec<f32> = bands.iter().map(|b| b.t).collect();
            let others: Vec<f32> = rows.iter().filter(|&&r| r != caret).map(|&r| line(r)).collect();
            assert!(tops.iter().zip(&others).all(|(a, b)| (a - b).abs() <= 1.) && tops.len() == 3, "{s}x: {bands:?}");
            assert!(bands.iter().all(|b| b.l <= marks[0].l && b.w() >= 30. * s), "across the map at {s}x: {bands:?}");
            let sel = marks_in(fr, half(e.minimap_selection), right, f32::MAX);
            assert!(sel.len() == 1 && (sel[0].t - line(caret)).abs() <= 1., "the caret's line at {s}x: {sel:?}");
            // The scrollbar, right of the map, is the editor's overview ruler.
            let pips = marks_in(fr, e.ruler_word_highlight, bands[0].r, f32::MAX);
            let strip = (top, (body.origin.y + body.size.height).as_f32() * s);
            assert_pips(&pips, &places, strip, s, "File View's scrollbar");
        },
    );
}

#[gpui::test]
fn each_diff_mode_marks_the_words_lines_in_its_sides_overview_ruler(cx: &mut TestAppContext) {
    use crate::visual::{SCALES, at_scales};
    let (old, new) = far_apart();
    let mut f = open(cx, &old, &new, Mode::Inline, false);
    let colour = crate::theme::editor().ruler_word_highlight;
    for (mode, old_side, shown) in
        [(Mode::Inline, false, 4), (Mode::Hunk, false, 2), (Mode::Split, true, 4), (Mode::Split, false, 4)]
    {
        f.show(ViewKind::Diff, mode);
        f.on_target(old_side);
        let (body, places) = f.places();
        assert_eq!(places.len(), shown, "{mode:?}: Hunk's hidden lines have none");
        let what = format!("{mode:?}, old side {old_side}");
        at_scales(
            &mut f.cx,
            &SCALES,
            &[0.],
            |_, _| {},
            |fr| {
                let s = fr.scale;
                let mid = (body.origin.x + body.size.width / 2.).as_f32();
                // The editor's own ruler at its right edge: the new side's beside the diff's ruler, the old one's mid-body.
                let edges =
                    if mode == Mode::Split { vec![mid, body.right().as_f32()] } else { vec![body.right().as_f32()] };
                let strip = (body.origin.y.as_f32() * s, (body.origin.y + body.size.height).as_f32() * s);
                for edge in edges {
                    let pips = marks_in(fr, colour, (edge - 10.) * s, edge * s);
                    if old_side == (edge == mid) {
                        assert_pips(&pips, &places, strip, s, &what);
                    } else {
                        assert_eq!(pips, [], "{what}: the other side's ruler has none");
                    }
                }
            },
        );
    }
}

/// The strips beside each view's text after a click on a word whose occurrences are far apart: File View's minimap and
/// scrollbar, Inline's and Hunk's strip beside the ruler, and each Split pane's edge.
#[cfg(target_os = "linux")]
#[gpui::test]
#[ignore = "pixels: just visual"]
fn golden_occurrence_marks_beside_each_view(cx: &mut TestAppContext) {
    use crate::visual::pixels::{assert_golden, at_scale, region, shot, with_renderer};
    use image::{Rgba, RgbaImage};
    with_renderer(cx, |cx| {
        let (old, new) = far_apart();
        let mut f = open(cx, &old, &new, Mode::Inline, false);
        at_scale(&mut f.cx);
        let mut parts: Vec<RgbaImage> = Vec::new();
        for (view, mode, old_side) in [
            (ViewKind::File, Mode::Inline, false),
            (ViewKind::Diff, Mode::Inline, false),
            (ViewKind::Diff, Mode::Hunk, false),
            (ViewKind::Diff, Mode::Split, true),
            (ViewKind::Diff, Mode::Split, false),
        ] {
            f.show(view, mode);
            f.on_target(old_side);
            let body = f.diff(|d| d.body.get());
            let (y, h) = (body.origin.y.as_f32(), body.size.height.as_f32());
            let right = body.right().as_f32();
            let edge = if old_side { body.origin.x.as_f32() + body.size.width.as_f32() / 2. } else { right };
            // What's right of the text: File View's minimap and scrollbar, the diff's ruler.
            let beside = match (view, old_side) {
                (ViewKind::File, _) => 130.,
                (_, false) => 31.,
                _ => 0.,
            };
            let shot = shot(&mut f.cx);
            parts.push(region(&shot, (edge - 120., y, 120. + beside, h)));
        }
        let (w, h) = (parts.iter().map(|p| p.width() + 4).sum(), parts.iter().map(|p| p.height()).max().unwrap());
        let mut all = RgbaImage::from_pixel(w, h, Rgba([255, 0, 255, 255]));
        let mut x = 0;
        for p in &parts {
            image::imageops::replace(&mut all, p, x, 0);
            x += i64::from(p.width() + 4);
        }
        assert_golden("occurrence-marks", &all);
    });
}
