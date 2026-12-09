//! The text's I-beam ends where the pointer leaves the text, even where nothing paints again (the top bar, empty space):
//! it's the text's hitbox's, not the window's. A selection's drag keeps it wherever the pointer goes, until the release.

use super::*;
use crate::ui::cursor::{forget, shown_at};
use std::cell::Cell;
use std::prelude::v1::test;

/// The asks of a frame painted now, with the pointer where it is.
fn repaint(cx: &mut VisualTestContext) {
    forget();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
}

fn shown(cx: &mut VisualTestContext, at: Point<Pixels>) -> Option<CursorStyle> {
    cx.update(|window, _| shown_at(at, window))
}

#[gpui::test]
fn the_i_beam_ends_where_the_pointer_leaves_the_text(cx: &mut TestAppContext) {
    // As an MR's description (a comment's, as tall as it is) and as a file's (a pane).
    for pane in [false, true] {
        let text = "Harbour lights over the quay, and the boats coming in.\n";
        let (view, mut cx, _rt) = super::select_tests::rendered_in(cx, text, Rc::new(Cell::new(60.)), pane);
        let on_text = view.read_with(&cx, |v, _| {
            let st = v.state.borrow();
            let b = st.view_bounds();
            // A glyph's own: a line's padding finds its offset too, but isn't text.
            (0..b.size.height.as_f32() as i32)
                .map(|y| point(b.origin.x + px(40.), b.origin.y + px(y as f32)))
                .find(|p| st.hit(*p).text)
                .expect("text on screen")
        });
        let above = point(on_text.x, px(20.));
        cx.simulate_mouse_move(on_text, None, Modifiers::none());
        repaint(&mut cx);
        assert_eq!(shown(&mut cx, on_text), Some(CursorStyle::IBeam), "over the text (pane: {pane})");
        assert_eq!(shown(&mut cx, above), None, "above it, the arrow, with nothing painted (pane: {pane})");

        // A selection's drag: the I-beam goes with the pointer, and the release paints it back to the text's.
        cx.simulate_event(MouseDownEvent {
            position: on_text,
            button: MouseButton::Left,
            modifiers: Modifiers::none(),
            click_count: 1,
            first_mouse: false,
        });
        repaint(&mut cx);
        assert_eq!(shown(&mut cx, above), Some(CursorStyle::IBeam), "held, out of the text (pane: {pane})");
        forget();
        cx.simulate_event(MouseUpEvent {
            position: on_text,
            button: MouseButton::Left,
            modifiers: Modifiers::none(),
            click_count: 1,
        });
        assert_eq!(shown(&mut cx, on_text), Some(CursorStyle::IBeam), "the release painted a frame (pane: {pane})");
        assert_eq!(shown(&mut cx, above), None, "and after it, the arrow out of the text (pane: {pane})");
    }
}
