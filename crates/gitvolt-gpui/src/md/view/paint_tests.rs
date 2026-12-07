//! What a rendered document paints, in device pixels: its lines at fractional scales and scroll positions.

use super::*;
use std::prelude::v1::test;

#[gpui::test]
fn a_tables_borders_are_one_device_pixel_at_every_scale_and_scroll(cx: &mut TestAppContext) {
    use crate::visual::{OFFSETS, SCALES, assert_hairlines, at_scales};
    let top = Rc::new(std::cell::Cell::new(0.));
    let text = "| Lane | Owner | State |\n|---|---|---|\n| one | Ada | open |\n| two | Grace | merged |\n";
    let (_view, mut cx, _rt) = super::select_tests::rendered_at(cx, text, top.clone());
    let set = move |o: f32, cx: &mut VisualTestContext| {
        top.set(o);
        cx.update(|window, _| window.refresh());
    };
    at_scales(&mut cx, &SCALES, &OFFSETS, set, |f| {
        let lines = f.filled(theme::section_border());
        // Three rows of three cells: the header's top, each row's bottom, the left edge and each cell's right.
        assert_eq!(lines.len(), 3 + 3 * 3 + 3 * 4, "every line drawn at {}x, {} down", f.scale, f.offset);
        assert_hairlines(&lines, f.scale, &format!("the borders at {}x, {} down", f.scale, f.offset));
    });
}
