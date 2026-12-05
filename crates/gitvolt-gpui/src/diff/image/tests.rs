use super::geometry::{clamp_swipe, default_match, matched_rect, start_view};
use super::pixels::{crisp, crisp_factor, difference};
use super::*;
use base64::Engine;
use serde_json::Value;
use std::prelude::v1::test;
use std::rc::Rc;

fn png(w: u32, h: u32) -> String {
    let image = image::RgbaImage::from_pixel(w, h, image::Rgba([10, 20, 30, 255]));
    let mut out = std::io::Cursor::new(Vec::new());
    image.write_to(&mut out, image::ImageFormat::Png).unwrap();
    base64::engine::general_purpose::STANDARD.encode(out.into_inner())
}

fn side(w: u32, h: u32) -> Side {
    Side::Image { decoded: Arc::new(decode_raster_base64(&png(w, h)).unwrap()), size: 100 }
}

fn view(old: Side, new: Side) -> ImageView {
    ImageView::new(old, new, false, Background::Checker, None, Rc::default())
}

/// A tab with an image open; the stage is under the header, the toolbar and the image's toolbar.
fn opened(v: &mut GitVolt, cx: &mut Context<GitVolt>, img: ImageView) {
    let tab = &mut v.tabs[0];
    let mut d = crate::diff::view::DiffState::new(crate::details::FileChange {
        path: "a.png".into(),
        old_path: None,
        status: 'M',
        additions: None,
        deletions: None,
        old: Value::Null,
        new: Value::Null,
        conflict: None,
        submodule: None,
        origin: crate::details::Origin::Commit { id: "c".into() },
    });
    d.notice = None;
    d.image = Some(img);
    tab.diff = Some(d);
    cx.notify();
}

fn image_of<R>(window: &WindowHandle<GitVolt>, cx: &mut VisualTestContext, f: impl FnOnce(&ImageView) -> R) -> R {
    window.read_with(cx, |v, _| f(v.tabs[0].diff.as_ref().unwrap().image.as_ref().unwrap())).unwrap()
}

#[gpui::test]
fn a_drag_pans_where_the_image_is_larger_and_ends_on_release(cx: &mut TestAppContext) {
    let (window, mut cx, _runtime) = crate::app::tests::with_rows(cx, 1);
    window.update(&mut cx, |v, _, cx| opened(v, cx, view(side(4000, 3000), side(4000, 3000)))).unwrap();
    cx.run_until_parked();
    let before = image_of(&window, &mut cx, |i| i.view);
    assert_eq!((before.x, before.y), (0., 0.), "it opens at its top left");
    let (from, to) = (point(px(600.), px(500.)), point(px(570.), px(480.)));
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::none());
    cx.run_until_parked();
    let moved = image_of(&window, &mut cx, |i| i.view);
    assert_eq!((moved.x, moved.y), (-30., -20.));
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    cx.simulate_mouse_move(from, None, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(image_of(&window, &mut cx, |i| i.view), moved, "released");
}

#[gpui::test]
fn a_press_in_swipe_jumps_the_handle_there(cx: &mut TestAppContext) {
    let (window, mut cx, _runtime) = crate::app::tests::with_rows(cx, 1);
    let mut img = view(side(400, 400), side(400, 400));
    img.set_mode(Mode::Swipe);
    window.update(&mut cx, |v, _, cx| opened(v, cx, img)).unwrap();
    cx.run_until_parked();
    let (left, width) = image_of(&window, &mut cx, |i| (i.stage_left.get().unwrap(), i.box_size(false).0));
    cx.simulate_mouse_down(point(px(left + width * 0.5 + 100.), px(500.)), MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    let swipe = image_of(&window, &mut cx, |i| i.swipe);
    assert!((swipe - (50. + 100. / width * 100.)).abs() < 0.01, "{swipe}");
    cx.simulate_mouse_up(point(px(left + 100.), px(500.)), MouseButton::Left, Modifiers::none());
}

#[gpui::test]
fn ctrl_and_the_wheel_zoom_around_the_pointer_and_a_plain_wheel_doesnt(cx: &mut TestAppContext) {
    let (window, mut cx, _runtime) = crate::app::tests::with_rows(cx, 1);
    window.update(&mut cx, |v, _, cx| opened(v, cx, view(Side::None, side(4000, 4000)))).unwrap();
    cx.run_until_parked();
    let at = point(px(300.), px(400.));
    cx.simulate_event(ScrollEvent {
        position: at,
        delta: ScrollDelta::Pixels(point(px(0.), px(100.))),
        ..Default::default()
    });
    cx.run_until_parked();
    assert_eq!(image_of(&window, &mut cx, |i| i.zoom_pct), 100);
    cx.simulate_event(ScrollEvent {
        position: at,
        delta: ScrollDelta::Pixels(point(px(0.), px(100.))),
        modifiers: Modifiers::control(),
        ..Default::default()
    });
    cx.run_until_parked();
    assert_eq!(image_of(&window, &mut cx, |i| i.zoom_pct), 110);
}

#[test]
fn fit_is_the_smaller_ratio_up_to_ten_times() {
    assert_eq!(fit_scale(100., 100., 500., 200.), 2.);
    assert_eq!(fit_scale(10., 10., 1000., 1000.), 10.);
    assert_eq!(fit_scale(0., 10., 100., 100.), 1.);
}

#[test]
fn a_view_centres_where_the_image_fits_and_covers_where_its_larger() {
    let v = clamp_view(View { scale: 1., x: 50., y: 50. }, 100., 1000., 300., 300.);
    assert_eq!((v.x, v.y), (100., 0.));
    let v = clamp_view(View { scale: 1., x: -5000., y: -5000. }, 100., 1000., 300., 300.);
    assert_eq!((v.x, v.y), (100., -700.));
    assert_eq!(start_view(1., 1000., 1000., 300., 300.), View { scale: 1., x: 0., y: 0. });
}

#[test]
fn zooming_keeps_the_point_under_the_pointer() {
    let v = zoom_around(View { scale: 1., x: 10., y: 20. }, 2., 110., 120.);
    assert_eq!((v.x, v.y), (-90., -80.));
}

#[test]
fn the_ladder_steps_from_any_scale() {
    assert_eq!(ZOOM_STEPS[DEFAULT_STEP], 1.);
    assert_eq!(next_step_index(1., true), DEFAULT_STEP + 1);
    assert_eq!(next_step_index(1., false), DEFAULT_STEP - 1);
    assert_eq!(next_step_index(1.05, true), DEFAULT_STEP + 1);
    assert_eq!(next_step_index(1.05, false), DEFAULT_STEP);
    assert_eq!(next_step_index(10., true), ZOOM_STEPS.len() - 1);
    assert_eq!(next_step_index(0.1, false), 0);
    assert_eq!(nearest_step_index(1.04), DEFAULT_STEP);
}

#[test]
fn the_swipe_handle_stays_over_the_image_and_on_screen() {
    let v = View { scale: 1., x: 100., y: 0. };
    assert_eq!(clamp_swipe(0., v, 200., 400.), 100.);
    assert_eq!(clamp_swipe(390., v, 200., 400.), 300.);
    let zoomed = View { scale: 4., x: -100., y: 0. };
    assert_eq!(clamp_swipe(0., zoomed, 200., 400.), SWIPE_EDGE);
    assert_eq!(clamp_swipe(400., zoomed, 200., 400.), 400. - SWIPE_EDGE);
}

#[test]
fn match_sizes_is_on_for_a_pure_resize_and_fits_anything_else() {
    assert!(default_match(Some((100., 50.)), Some((200., 100.))));
    assert!(!default_match(Some((100., 50.)), Some((100., 50.))), "the same size");
    assert!(!default_match(Some((100., 50.)), Some((100., 100.))), "a crop");
    assert_eq!(matched_rect((100., 50.), (200., 100.)), Rect { x: 0., y: 0., w: 200., h: 100. });
    assert_eq!(matched_rect((100., 100.), (200., 100.)), Rect { x: 50., y: 0., w: 100., h: 100. });
}

#[test]
fn a_new_image_opens_at_a_hundred_percent_and_fit_follows_a_resize() {
    let mut img = view(side(320, 200), side(400, 240));
    img.sync((1158., 666.), false);
    assert_eq!(img.box_size(false), (578., 666.));
    assert_eq!((img.zoom_pct, img.fit), (100, false));
    assert_eq!(img.view, View { scale: 1., x: 89., y: 213. }, "centred on the common size");
    img.apply_fit(false);
    assert!(img.fit);
    assert_eq!(img.zoom_pct, 145);
    img.sync((800., 666.), false);
    assert_eq!(img.box_size(false), (399., 666.));
    assert!((img.view.scale - 399. / 400.).abs() < 1e-3, "{}", img.view.scale);
    img.apply_step(DEFAULT_STEP, None, false, false);
    assert!(!img.fit);
}

#[test]
fn modes_start_their_controls_over_and_one_side_has_no_modes() {
    let mut img = view(side(4, 4), side(4, 4));
    img.swipe = 10.;
    img.set_mode(Mode::Swipe);
    assert_eq!(img.swipe, MODE_START);
    img.opacity = 10.;
    img.set_mode(Mode::Onion);
    assert_eq!(img.opacity, MODE_START);
    assert_eq!(img.active_mode(false), Mode::Onion);
    assert_eq!(img.active_mode(true), Mode::Side, "File View shows one revision");
    assert!(img.sides(true).0.dim().is_none());
    let added = view(Side::None, side(4, 4));
    assert_eq!(added.meta(false).2, Some("added"));
    assert_eq!(added.meta(true).2, None);
}

#[test]
fn the_meta_reads_as_the_toolbars() {
    let img = view(side(320, 200), side(400, 240));
    assert_eq!(img.meta(false).0, ["320×200", "400×240"]);
    assert_eq!(img.meta(false).1, ["100 B", "100 B"]);
}

#[test]
fn a_wheel_adds_up_until_its_a_step() {
    let mut img = view(side(4, 4), side(4, 4));
    assert_eq!(img.wheel_step(20., false), 0);
    assert_eq!(img.wheel_step(40., false), 1);
    assert_eq!(img.wheel_step(-20., false), 0);
    assert_eq!(img.wheel_step(25., false), 0, "turning the other way starts over");
    assert_eq!(img.wheel_step(-1., true), -1, "a mouse notch is a step");
}

#[test]
fn an_undecodable_side_says_so_and_a_decoded_one_is_bgra() {
    assert!(decode_raster_base64("not base64!").is_none());
    let d = decode_raster_base64(&png(2, 3)).unwrap();
    assert_eq!((d.w, d.h), (2., 3.));
    assert_eq!(crate::bordered::picture_size(&d.image), (2, 3), "inside its border");
    assert_eq!(&crate::bordered::picture(&d.image).unwrap().as_raw()[..4], [30, 20, 10, 255]);
}

#[test]
fn the_difference_is_absolute_amplified_and_opaque() {
    let solid = |c: [u8; 4], w, h| {
        let rgba = image::RgbaImage::from_pixel(w, h, image::Rgba(c));
        Decoded { image: Arc::new(crate::bordered::from_bgra(&rgba)), w: w as f32, h: h as f32 }
    };
    let picture = |d: &RenderImage| crate::bordered::picture(d).unwrap().into_raw();
    let d = difference(&solid([10, 20, 30, 255], 2, 2), &solid([12, 10, 30, 255], 2, 2), 2., 2., None, 4).unwrap();
    assert_eq!(&picture(&d)[..4], [8, 40, 0, 255]);
    // Where the new side has no pixels the old one shows as it is, and is brightened too.
    let d = difference(&solid([10, 0, 0, 255], 2, 1), &solid([0, 0, 0, 255], 1, 1), 2., 1., None, 2).unwrap();
    assert_eq!(&picture(&d)[4..8], [20, 0, 0, 255]);
}

#[test]
fn a_crisp_copy_repeats_each_pixel() {
    let rgba = image::RgbaImage::from_raw(2, 1, vec![1, 2, 3, 4, 5, 6, 7, 8]).unwrap();
    let copy = crisp(&crate::bordered::from_bgra(&rgba), 2).unwrap();
    assert_eq!(crate::bordered::picture_size(&copy), (4, 2), "inside a border as its side");
    assert_eq!(
        crate::bordered::picture(&copy).unwrap().into_raw(),
        [1, 2, 3, 4, 1, 2, 3, 4, 5, 6, 7, 8, 5, 6, 7, 8, 1, 2, 3, 4, 1, 2, 3, 4, 5, 6, 7, 8, 5, 6, 7, 8]
    );
    assert_eq!(&copy.as_bytes(0).unwrap()[..4], [1, 2, 3, 4], "the border's its edge's pixels");
    assert_eq!(crisp_factor(1., 100, 100), None);
    assert_eq!(crisp_factor(2.5, 100, 100), Some(3));
    assert_eq!(crisp_factor(4., 2000, 100), None, "too large");
}

#[test]
fn a_double_click_on_the_swipe_handle_puts_it_back_in_the_middle() {
    let mut img = view(side(4, 4), side(4, 4));
    img.set_mode(Mode::Swipe);
    img.swipe = 20.;
    img.drag = ImageDrag::Swipe;
    img.reset_swipe();
    assert_eq!(img.swipe, MODE_START);
    assert!(matches!(img.drag, ImageDrag::None));
}

#[gpui::test]
fn a_right_click_offers_the_image_under_it_first_and_copies_it_as_a_png(cx: &mut TestAppContext) {
    let (window, mut cx, _runtime) = crate::app::tests::with_rows(cx, 1);
    window.update(&mut cx, |v, _, cx| opened(v, cx, view(side(400, 400), side(400, 400)))).unwrap();
    cx.run_until_parked();
    let (left, width) = image_of(&window, &mut cx, |i| (i.stage_left.get().unwrap(), i.box_size(false).0));
    let menu = |cx: &mut VisualTestContext| cx.update(|_, cx| crate::ui::menu::shown(cx));
    let right_click = |x: f32, cx: &mut VisualTestContext| {
        cx.simulate_mouse_down(point(px(x), px(500.)), MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(point(px(x), px(500.)), MouseButton::Right, Modifiers::none());
        cx.run_until_parked();
    };
    right_click(left + width + 100., &mut cx);
    assert_eq!(menu(&mut cx), [["*Copy New Image", "Copy Old Image"]], "the new side, pressed, first");
    cx.simulate_keystrokes("escape");
    right_click(left + 100., &mut cx);
    assert_eq!(menu(&mut cx), [["*Copy Old Image", "Copy New Image"]]);
    cx.simulate_keystrokes("escape");

    window.update(&mut cx, |v, _, cx| opened(v, cx, view(Side::None, side(30, 20)))).unwrap();
    cx.run_until_parked();
    right_click(left + 100., &mut cx);
    assert_eq!(menu(&mut cx), [["*Copy Image"]], "one image alone");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let png = cx.read_from_clipboard().and_then(|c| {
        c.entries().iter().find_map(|e| match e {
            ClipboardEntry::Image(i) if i.format == ImageFormat::Png => Some(i.bytes.clone()),
            _ => None,
        })
    });
    let copied = image::load_from_memory(&png.expect("a PNG on the clipboard")).unwrap().to_rgba8();
    assert_eq!((copied.width(), copied.height()), (30, 20));
    assert_eq!(copied.get_pixel(0, 0).0, [10, 20, 30, 255], "RGBA, not the texture's BGRA");
}

#[gpui::test]
fn an_image_inside_its_border_shows_and_zooms_at_its_own_size(cx: &mut TestAppContext) {
    let (window, mut cx, _runtime) = crate::app::tests::with_rows(cx, 1);
    window.update(&mut cx, |v, _, cx| opened(v, cx, view(Side::None, side(30, 20)))).unwrap();
    cx.run_until_parked();
    let (meta, content, v, (bw, bh)) =
        image_of(&window, &mut cx, |i| (i.meta(false).0, i.content(false), i.view, i.box_size(false)));
    assert_eq!(meta, ["30×20"]);
    assert_eq!(content, (30., 20.));
    assert_eq!(v, centered(1., 30., 20., bw, bh), "at 100 %, centred by its own size");
    window.update(&mut cx, |v, _, cx| v.with_image(cx, |img, file| img.apply_scale(4., file))).unwrap();
    cx.run_until_parked();
    let (v, wanted) = image_of(&window, &mut cx, |i| (i.view, i.wanted_crisp(false)));
    assert_eq!(v, centered(4., 30., 20., bw, bh), "zoomed by its own size");
    let [(image, 4)] = wanted.as_slice() else { panic!("one crisp copy at 4×: {:?}", wanted.len()) };
    assert_eq!(crate::bordered::picture_size(image), (30, 20));
    assert_eq!(crate::bordered::picture_size(&crisp(image, 4).unwrap()), (120, 80));
}

#[test]
fn a_range_key_steps_pages_a_tenth_and_stops_at_the_ends() {
    assert_eq!(range_key(7, (0, 19), "right"), Some(8));
    assert_eq!(range_key(7, (0, 19), "up"), Some(8));
    assert_eq!(range_key(7, (0, 19), "left"), Some(6));
    assert_eq!(range_key(7, (0, 19), "down"), Some(6));
    assert_eq!(range_key(7, (0, 19), "pageup"), Some(9), "a tenth of 19 rounds to the step");
    assert_eq!(range_key(50, (0, 100), "pagedown"), Some(40));
    assert_eq!(range_key(0, (0, 100), "left"), Some(0));
    assert_eq!(range_key(4, (1, 16), "home"), Some(1));
    assert_eq!(range_key(4, (1, 16), "end"), Some(16));
    assert_eq!(range_key(4, (1, 16), "enter"), None);
}

#[gpui::test]
fn the_sliders_and_the_swipe_handle_take_their_keys(cx: &mut TestAppContext) {
    let (window, mut cx, _runtime) = crate::app::tests::with_rows(cx, 1);
    window.update(&mut cx, |v, _, cx| opened(v, cx, view(side(400, 400), side(400, 400)))).unwrap();
    cx.run_until_parked();
    let focus = |id: &'static str, cx: &mut VisualTestContext| {
        window
            .update(cx, |v, window, cx| {
                let f = v.tabs[0].diff.as_ref().unwrap().image.as_ref().unwrap().stop(id, cx);
                window.focus(&f, cx);
            })
            .unwrap();
        cx.run_until_parked();
    };
    let mode = |m: Mode, cx: &mut VisualTestContext| {
        window.update(cx, |v, _, cx| v.with_image(cx, |img, _| img.set_mode(m))).unwrap();
        cx.run_until_parked();
    };
    focus("img-zoom", &mut cx);
    cx.simulate_keystrokes("right");
    assert_eq!(image_of(&window, &mut cx, |i| i.zoom_pct), 110);
    cx.simulate_keystrokes("home");
    assert_eq!(image_of(&window, &mut cx, |i| i.zoom_pct), 10, "the ladder's own minimum, not Fit");
    // ↑ is the app's action before it's a key: the slider takes it all the same.
    cx.simulate_keystrokes("up");
    assert_eq!(image_of(&window, &mut cx, |i| i.zoom_pct), 25);
    cx.simulate_keystrokes("end");
    assert_eq!(image_of(&window, &mut cx, |i| i.zoom_pct), 1000);
    cx.simulate_keystrokes("pagedown");
    assert_eq!(image_of(&window, &mut cx, |i| i.zoom_pct), 600, "19 less 1.9, rounded");
    window.update(&mut cx, |v, _, cx| v.with_image(cx, |img, file| img.apply_step(7, None, false, file))).unwrap();

    mode(Mode::Swipe, &mut cx);
    window.update(&mut cx, |v, _, _| v.tabs[0].keys = crate::app::KeyArea::Diff).unwrap();
    focus("swipe-handle", &mut cx);
    cx.simulate_keystrokes("left");
    assert_eq!(image_of(&window, &mut cx, |i| i.swipe), 45.);
    window
        .read_with(&cx, |v, _| {
            assert_eq!(v.tabs[0].keys, crate::app::KeyArea::Diff, "← moves the handle, not back to the file list")
        })
        .unwrap();
    cx.simulate_keystrokes("right right");
    assert_eq!(image_of(&window, &mut cx, |i| i.swipe), 55.);
    cx.simulate_keystrokes("enter");
    assert_eq!(image_of(&window, &mut cx, |i| i.swipe), MODE_START);

    mode(Mode::Onion, &mut cx);
    focus("onion-opacity", &mut cx);
    cx.simulate_keystrokes("end pagedown left");
    assert_eq!(image_of(&window, &mut cx, |i| i.opacity), 89.);

    mode(Mode::Difference, &mut cx);
    focus("amplify", &mut cx);
    cx.simulate_keystrokes("home pageup");
    assert_eq!(image_of(&window, &mut cx, |i| i.amplify), 3, "1 and a tenth of 15, rounded");
}
