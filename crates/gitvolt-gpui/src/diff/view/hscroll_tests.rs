//! Scrolling sideways: Split's two panes each have their own horizontal scrollbar and scroll together, as Monaco's two
//! editors (`diffEditorViewZones.ts` syncs their scrollLeft, each clamping it to its own scroll width).

use super::keys_tests::{Fx, open};
use super::paint::{PAINTED, Painted};
use super::*;
use std::prelude::v1::test;

/// Five lines, the third `old` and `new` characters long on each side, the rest short.
fn texts(old: usize, new: usize) -> (String, String) {
    let line = |n: usize, w: usize| if n == 2 { format!("{:x<w$}", "wide ") } else { format!("line {n}") };
    let text = |w: usize| (0..5).map(|n| line(n, w) + "\n").collect::<String>();
    (text(old), text(new).replace("line 4", "line four"))
}

impl Fx {
    /// The thumbs the next frame paints: each with its pane's side.
    fn thumbs(&mut self) -> Vec<(bool, Bounds<Pixels>)> {
        PAINTED.take();
        self.window.update(&mut self.cx, |_, _, cx| cx.notify()).unwrap();
        self.cx.run_until_parked();
        PAINTED
            .take()
            .into_iter()
            .filter_map(|p| match p {
                Painted::HThumb(old_side, at) => Some((old_side, at)),
                _ => None,
            })
            .collect()
    }

    /// How far each pane shows scrolled, old and new.
    fn shown(&mut self) -> (f32, f32) {
        self.diff(|d| (d.hscroll_of(true), d.hscroll_of(false)))
    }

    /// The middle of a pane, or a point at its bottom row's height.
    fn in_pane(&mut self, old_side: bool, bottom: bool) -> Point<Pixels> {
        self.diff(|d| {
            let b = d.body.get();
            let x = b.origin.x + b.size.width * if old_side { 0.25 } else { 0.75 };
            let y = if bottom { b.bottom() - px(SCROLLBAR_W / 2.) } else { b.origin.y + b.size.height / 2. };
            point(x, y)
        })
    }

    fn wheel_x(&mut self, at: Point<Pixels>, dx: f32) {
        self.cx.simulate_mouse_move(at, None, Modifiers::none());
        self.cx.simulate_event(ScrollEvent {
            position: at,
            delta: ScrollDelta::Pixels(point(px(dx), px(0.))),
            ..Default::default()
        });
        self.cx.run_until_parked();
    }
}

#[gpui::test]
fn in_split_each_pane_has_its_own_bar_and_a_wheel_over_either_scrolls_both(cx: &mut TestAppContext) {
    let (old, new) = texts(400, 500);
    let mut f = open(cx, &old, &new, Mode::Split, false);
    let left = f.in_pane(true, false);
    f.cx.simulate_mouse_move(left, None, Modifiers::none());
    let sides: Vec<bool> = f.thumbs().iter().map(|t| t.0).collect();
    assert_eq!(sides, [true], "unscrolled, only the hovered pane's shows, as Monaco's");
    f.wheel_x(left, -120.);
    let (a, b) = f.shown();
    assert!(a > 0. && a == b, "a wheel over the left pane scrolls both: {a} {b}");
    let thumbs = f.thumbs();
    let body = f.diff(|d| d.body.get());
    let half = body.origin.x + body.size.width / 2.;
    let (l, r) = (thumbs.iter().find(|t| t.0).unwrap().1, thumbs.iter().find(|t| !t.0).unwrap().1);
    assert!(l.right() <= half && r.left() >= half, "each at its own pane: {l:?} {r:?}");
    assert_eq!((l.bottom(), r.bottom()), (body.bottom(), body.bottom()), "both along the bottom");
    assert!(l.size.width > r.size.width, "each sized by its own widest line: {l:?} {r:?}");
    let right = f.in_pane(false, false);
    f.wheel_x(right, 40.);
    let (c, d) = f.shown();
    assert!(c == d && c < a, "and over the right one, both go back: {c} {d}");
}

#[gpui::test]
fn dragging_the_right_pane_s_bar_scrolls_both_and_the_narrower_pane_stops_at_its_end(cx: &mut TestAppContext) {
    let (old, new) = texts(300, 600);
    let mut f = open(cx, &old, &new, Mode::Split, false);
    let bar = f.in_pane(false, true);
    let start = point(bar.x - px(100.), bar.y);
    f.cx.simulate_mouse_move(start, None, Modifiers::none());
    f.press(start, 1);
    let (a, b) = f.shown();
    assert!(a > 0. && a == b, "a press on the right bar scrolls both: {a} {b}");
    assert!(f.diff(|d| d.selection.is_none()), "and selects nothing");
    // Most of the way along the right track.
    // The press on the track centred the thumb on the pointer, which then holds it by its middle.
    let (far, old_max, old_reach, new_max, to) = f.diff(|d| {
        let b = d.body.get();
        let (old, new) = (d.hpane(b.size.width.as_f32(), true), d.hpane(b.size.width.as_f32(), false));
        let to = new.scroll_for(new.room * 0.9 - new.thumb(0.).0 / 2.);
        (point(b.origin.x + px(new.left + new.room * 0.9), bar.y), old.max(), old.reach(), new.max(), to)
    });
    f.cx.simulate_mouse_move(far, Some(MouseButton::Left), Modifiers::none());
    f.release(far);
    assert!(old_max > 0. && old_reach < new_max * 0.8);
    let (a, b) = f.shown();
    assert!((b - to).abs() < 1. && b > new_max / 2., "the right pane follows the drag: {b}, {to} of {new_max}");
    assert_eq!(a, old_reach, "the left one as far as it goes");
    let thumbs = f.thumbs();
    let body = f.diff(|d| d.body.get());
    let half = body.origin.x + body.size.width / 2.;
    let l = thumbs.iter().find(|t| t.0).unwrap().1;
    assert!((l.right() - half).abs() < px(1.), "the left thumb at its track's end: {l:?}");
    // Monaco: the left editor scrolls from where it is, and the right one is set to the same.
    let left = f.in_pane(true, false);
    f.wheel_x(left, 30.);
    let (c, d) = f.shown();
    assert!(c == d && c < old_max, "a wheel back over the left pane brings the right to it: {c} {d}");
}

/// The thumb stays under the pointer: taken anywhere along it, it moves exactly as far as the pointer does.
#[gpui::test]
fn a_held_thumb_moves_with_the_pointer(cx: &mut TestAppContext) {
    let (old, new) = texts(300, 600);
    let mut f = open(cx, &old, &new, Mode::Split, false);
    let right = f.in_pane(false, false);
    f.wheel_x(right, -200.);
    let at = f.thumbs().into_iter().find(|t| !t.0).unwrap().1;
    let take = point(at.origin.x + px(5.), at.origin.y + at.size.height / 2.);
    f.cx.simulate_mouse_move(take, None, Modifiers::none());
    f.press(take, 1);
    assert_eq!(f.thumbs().into_iter().find(|t| !t.0).unwrap().1, at, "a press on the thumb doesn't move it");
    for dx in [40., 90., 25.] {
        let to = point(take.x + px(dx), take.y);
        f.cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::none());
        let now = f.thumbs().into_iter().find(|t| !t.0).unwrap().1;
        assert!((now.origin.x - at.origin.x - px(dx)).abs() < px(0.5), "{dx} px along: {at:?} → {now:?}");
    }
    f.release(point(take.x + px(25.), take.y));
}

#[gpui::test]
fn the_caret_and_find_scroll_both_panes_sideways(cx: &mut TestAppContext) {
    let (old, new) = texts(500, 500);
    let mut f = open(cx, &old, &new, Mode::Split, false);
    let row = f.row(false, 2);
    f.click(row, 0, false);
    f.keys("end");
    let (a, b) = f.shown();
    assert!(a > 0. && a == b, "End on the right pane's long line: {a} {b}");
    f.keys("home");
    assert_eq!(f.shown(), (0., 0.));
    f.window
        .update(&mut f.cx, |v, _, cx| {
            let d = v.tabs[0].diff.as_mut().unwrap();
            d.reveal_match(true, 450, 455);
            cx.notify();
        })
        .unwrap();
    let (a, b) = f.shown();
    assert!(a > 0. && a == b, "a match far along the left pane's line: {a} {b}");
}

#[gpui::test]
fn inline_has_one_bar(cx: &mut TestAppContext) {
    let (old, new) = texts(500, 500);
    let mut f = open(cx, &old, &new, Mode::Inline, false);
    let at = f.in_pane(true, false);
    f.wheel_x(at, -120.);
    assert!(f.shown().0 > 0.);
    let sides: Vec<bool> = f.thumbs().iter().map(|t| t.0).collect();
    assert_eq!(sides, [false], "Inline: the one bar");
}

#[gpui::test]
fn with_word_wrap_split_has_no_bars(cx: &mut TestAppContext) {
    let (old, new) = texts(500, 500);
    let mut f = open(cx, &old, &new, Mode::Split, false);
    f.window
        .update(&mut f.cx, |v, _, cx| {
            let d = v.tabs[0].diff.as_mut().unwrap();
            d.wrap = true;
            d.relayout();
            cx.notify();
        })
        .unwrap();
    f.cx.run_until_parked();
    let left = f.in_pane(true, false);
    f.wheel_x(left, -120.);
    assert_eq!(f.shown(), (0., 0.), "wrapped, nothing scrolls sideways");
    assert!(f.thumbs().is_empty(), "and no bar shows");
}
