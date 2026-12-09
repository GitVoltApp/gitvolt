//! The diff's own cursors, a hidden region's hand and the horizontal bar's arrow, end where the pointer leaves them, even
//! where nothing paints again (the top bar): each is a hitbox's, not the window's.

use super::keys_tests::{Fx, open};
use super::*;
use crate::ui::cursor::{forget, shown_at};
use std::prelude::v1::test;

impl Fx {
    /// Moves the pointer to `at` and paints a frame there: its asks are the ones `cursor_at` reads.
    fn hover(&mut self, at: Point<Pixels>) {
        self.cx.simulate_mouse_move(at, None, Modifiers::none());
        forget();
        self.cx.update(|window, _| window.refresh());
        self.cx.run_until_parked();
    }

    fn cursor_at(&mut self, at: Point<Pixels>) -> Option<CursorStyle> {
        self.cx.update(|window, _| shown_at(at, window))
    }
}

/// In the top bar, over nothing of its own.
fn top_bar() -> Point<Pixels> {
    point(px(800.), px(6.))
}

#[gpui::test]
fn a_hidden_region_s_hand_ends_where_the_pointer_leaves_the_diff(cx: &mut TestAppContext) {
    let old: String = (0..20).map(|i| format!("line {i}\n")).collect();
    let new = old.replace("line 3\n", "line three\n").replace("line 16\n", "line sixteen\n");
    let mut f = open(cx, &old, &new, Mode::Hunk, false);
    let hidden = f.diff(|d| d.rows.iter().position(|r| matches!(r.kind, RowKind::Hidden { .. })).unwrap());
    let on_hidden = f.diff(|d| {
        let b = d.body.get();
        let y = d.layout.offsets[hidden] - d.scroll + crate::metrics::line_h() / 2.;
        point(b.origin.x + px(d.gutter() + 40.), b.origin.y + px(y))
    });
    f.hover(on_hidden);
    assert_eq!(f.cursor_at(on_hidden), Some(CursorStyle::PointingHand), "over the region");
    assert_eq!(f.cursor_at(top_bar()), None, "in the top bar, with nothing painted since, the arrow");
}

#[gpui::test]
fn the_horizontal_bar_s_arrow_ends_where_the_pointer_leaves_it(cx: &mut TestAppContext) {
    let old: String =
        (0..5).map(|n| if n == 2 { format!("{:x<400}\n", "wide ") } else { format!("line {n}\n") }).collect();
    let new = old.replace("line 4", "line four");
    let mut f = open(cx, &old, &new, Mode::Inline, false);
    let (on_bar, on_text) = f.diff(|d| {
        let b = d.body.get();
        let x = b.origin.x + b.size.width / 2.;
        (point(x, b.bottom() - px(SCROLLBAR_W / 2.)), point(x, b.origin.y + px(crate::metrics::line_h() / 2.)))
    });
    f.hover(on_bar);
    assert_eq!(f.cursor_at(on_bar), Some(CursorStyle::Arrow), "over the bar");
    assert_eq!(f.cursor_at(on_text), None, "over the text, its own I-beam, with nothing painted since");
    assert_eq!(f.cursor_at(top_bar()), None, "and in the top bar, the arrow");
}
