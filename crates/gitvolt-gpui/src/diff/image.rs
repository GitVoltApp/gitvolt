//! The image diff (`ui/src/image`): Side-by-side, Swipe, Onion skin and Difference, zoom and pan shared
//! by every mode, Match sizes, the four backgrounds, and the Hex or Source toggle. Each side decodes off
//! the UI thread into a `RenderImage`.

use super::view::ViewKind;
use crate::app::{GitVolt, icon};
use crate::details::{segment, segmented};
use crate::theme;
use crate::ui::input::TextInput;
use crate::ui::tooltip::tip;
use gpui::prelude::*;
use gpui::*;
use std::sync::Arc;

mod actions;
mod geometry;
mod pixels;
mod state;

use geometry::Rect;
pub(crate) use geometry::{View, centered, clamp_view, fit_scale, nearest_step_index, next_step_index, zoom_around};
pub(crate) use pixels::{Decoded, Side, decode_raster_base64, decode_side, render_image};
use state::ImageDrag;
pub(crate) use state::{Background, ImageView, Mode, wheel_step};

pub(super) const IMAGE_TOOLBAR_H: f32 = 33.;
/// Stepped zoom: the slider and Ctrl+wheel move one step.
pub(crate) const ZOOM_STEPS: [f32; 20] =
    [0.1, 0.25, 0.33, 0.5, 0.67, 0.75, 0.9, 1., 1.1, 1.25, 1.5, 1.75, 2., 2.5, 3., 4., 5., 6., 8., 10.];
pub(crate) const DEFAULT_STEP: usize = 7;
/// Wheel travel per zoom step: a mouse notch is one step, a trackpad pinch accumulates.
const WHEEL_STEP_PX: f32 = 50.;
const SWIPE_EDGE: f32 = 4.;
const MODE_START: f32 = 50.;
/// The swipe handle's keyboard step, in % of the box.
const SWIPE_KEY_STEP: f32 = 5.;
const AMPLIFY_DEFAULT: u32 = 4;
const AMPLIFY_MAX: u32 = 16;
const ASPECT_TOLERANCE: f32 = 0.01;
/// A side larger than this holds a smaller copy: the atlas takes textures only so big.
const MAX_TEXTURE: u32 = 4096;
pub(crate) const SLIDER_W: f32 = 129.;
pub(crate) const SLIDER_H: f32 = 16.;
const MATCH_TIP: &str = "Match sizes: show the old image scaled to the new one's size";

/// A key on a range input, as Chromium's: ←/↓ a step down, →/↑ one up, Page Down/Up a tenth of the range, Home and
/// End its ends. The value it goes to, within `lo..=hi`.
pub(crate) fn range_key(now: i64, (lo, hi): (i64, i64), key: &str) -> Option<i64> {
    let big = ((hi - lo) as f32 / 10.).max(1.);
    let to = match key {
        "left" | "down" => now as f32 - 1.,
        "right" | "up" => now as f32 + 1.,
        "pagedown" => now as f32 - big,
        "pageup" => now as f32 + big,
        "home" => lo as f32,
        "end" => hi as f32,
        _ => return None,
    };
    Some((to.round() as i64).clamp(lo, hi))
}

/// The range input, as Chromium draws it in dark: an 8 px track, filled to a 16 px thumb; `ring` while the keyboard
/// has it.
pub(crate) fn paint_slider(b: Bounds<Pixels>, frac: f32, ring: bool, window: &mut Window) {
    if ring {
        let r = Bounds::new(b.origin - point(px(2.), px(2.)), size(b.size.width + px(4.), b.size.height + px(4.)));
        window.paint_quad(quad(r, px(4.), transparent_black(), px(2.), theme::focus_outline(), BorderStyle::default()));
    }
    let y = b.origin.y + (b.size.height - px(8.)) / 2.;
    let track = Bounds::new(point(b.origin.x, y), size(b.size.width, px(8.)));
    window.paint_quad(quad(track, px(4.), theme::range_track(), px(1.), theme::range_border(), BorderStyle::default()));
    let x = b.origin.x + px(8.) + (b.size.width - px(16.)) * frac.clamp(0., 1.);
    window.paint_quad(quad(
        Bounds::from_corners(track.origin, point(x, track.origin.y + px(8.))),
        px(4.),
        theme::range_fill(),
        px(0.),
        transparent_black(),
        BorderStyle::default(),
    ));
    window.paint_quad(quad(
        Bounds::new(point(x - px(8.), b.origin.y + (b.size.height - px(16.)) / 2.), size(px(16.), px(16.))),
        px(8.),
        theme::range_fill(),
        px(0.),
        transparent_black(),
        BorderStyle::default(),
    ));
}

/// Where a press or a drag falls along a slider: the thumb's centre travels inside its half-width.
pub(crate) fn slider_frac(x: f32, left: f32, width: f32) -> f32 {
    ((x - left - 8.) / (width - 16.).max(1.)).clamp(0., 1.)
}

/// A slider, from its value's fraction. `which`: what a press, a drag and its keys set. A Tab stop, as the web's
/// `<input type="range">`.
fn slider(
    id: &'static str,
    width: Option<f32>,
    frac: f32,
    which: ImageDrag,
    img: &ImageView,
    cx: &mut Context<GitVolt>,
) -> Stateful<Div> {
    let track = match which {
        ImageDrag::Opacity => img.opacity_track.clone(),
        ImageDrag::Amplify => img.amplify_track.clone(),
        _ => img.zoom_track.clone(),
    };
    let (paint, press) = (track.clone(), track);
    let focus = img.stop(id, cx);
    let (ring, press_focus) = (focus.clone(), focus.clone());
    let el = div()
        .id(id)
        .h(px(SLIDER_H))
        .when_some(width, |d, w| d.flex_none().w(px(w)))
        .when(width.is_none(), |d| d.flex_1().min_w_0())
        .track_focus(&focus)
        .on_key_down(cx.listener(move |this, e: &KeyDownEvent, _, cx| {
            if this.slider_key(which, &e.keystroke, cx) {
                cx.stop_propagation();
            }
        }))
        // ↑, ↓ and the Page keys are the app's actions before they're keys.
        .on_action(cx.listener(move |this, _: &crate::app::SelectPrevious, _, cx| {
            this.slider_key(which, &Keystroke::parse("up").expect("a key"), cx);
        }))
        .on_action(cx.listener(move |this, _: &crate::app::SelectNext, _, cx| {
            this.slider_key(which, &Keystroke::parse("down").expect("a key"), cx);
        }))
        .on_action(cx.listener(move |this, _: &crate::app::PageUp, _, cx| {
            this.slider_key(which, &Keystroke::parse("pageup").expect("a key"), cx);
        }))
        .on_action(cx.listener(move |this, _: &crate::app::PageDown, _, cx| {
            this.slider_key(which, &Keystroke::parse("pagedown").expect("a key"), cx);
        }));
    el.on_mouse_down(
        MouseButton::Left,
        cx.listener(move |this, e: &MouseDownEvent, window, cx| {
            cx.stop_propagation();
            window.focus(&press_focus, cx);
            if let Some((left, width)) = press.get() {
                this.set_slider(which, slider_frac(e.position.x.as_f32(), left, width), cx);
            }
            this.with_image(cx, |img, _| img.drag = which);
        }),
    )
    .child(
        canvas(
            |_, _, _| {},
            move |b, _, window, _| {
                paint.set(Some((b.origin.x.as_f32(), b.size.width.as_f32())));
                paint_slider(b, frac, ring.is_focused(window) && window.last_input_was_keyboard(), window);
            },
        )
        .size_full(),
    )
}

pub(crate) fn toolbar_button(id: &'static str, label: impl Into<SharedString>, on: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .px(px(8.))
        .py(px(2.))
        .rounded(px(4.))
        .cursor_pointer()
        .text_color(if on { theme::text_selected() } else { theme::text_secondary() })
        .when(on, |d| d.bg(theme::selected_row()))
        .when(!on, |d| d.hover(|d| d.bg(theme::hover_row()).text_color(theme::text_selected())))
        .child(label.into())
}

pub(crate) fn arrowed(parts: Vec<String>) -> Div {
    let mut d = div().flex().flex_none().items_center().gap(px(4.));
    for (i, p) in parts.into_iter().enumerate() {
        if i > 0 {
            d = d.child(icon("arrow-right", 12., theme::text_disabled()));
        }
        d = d.child(p);
    }
    d
}

/// The checkerboard toggle's icon: a 3×3 board of big squares.
fn checker_icon() -> Div {
    let cell = |x: f32, y: f32| div().absolute().left(px(x * 4.)).top(px(y * 4.)).size(px(4.)).bg(theme::c(0xcfcfcf));
    div()
        .relative()
        .size(px(12.))
        .rounded(px(2.))
        .overflow_hidden()
        .bg(theme::c(0x4a4a4a))
        .border_1()
        .border_color(theme::a(0xffffff59))
        .child(cell(0., 0.))
        .child(cell(2., 0.))
        .child(cell(1., 1.))
        .child(cell(0., 2.))
        .child(cell(2., 2.))
}

fn background_button(
    id: &'static str,
    which: Background,
    on: bool,
    swatch: Div,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    let label = match which {
        Background::Checker => "Checkerboard background",
        Background::Black => "Black background",
        Background::White => "White background",
        Background::Grey => "Grey background",
    };
    let button = div()
        .id(id)
        .flex()
        .flex_none()
        .size(px(22.))
        .items_center()
        .justify_center()
        .rounded(px(3.))
        .cursor_pointer()
        .when(on, |d| d.bg(theme::selected_row()))
        .when(!on, |d| d.hover(|d| d.bg(theme::hover_row())))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.with_diff(cx, |d| {
                d.background = which;
                if let Some(img) = d.image.as_mut() {
                    img.background = which;
                }
            });
        }))
        .child(swatch);
    tip(label, button).into_any_element()
}

fn image_toolbar(
    img: &ImageView,
    file: bool,
    zoom_input: &Entity<TextInput>,
    cx: &mut Context<GitVolt>,
) -> impl IntoElement + use<> {
    let both = img.both(file);
    let active = img.active_mode(file);
    let mode_button = |id: &'static str, label: &'static str, mode: Mode, cx: &mut Context<GitVolt>| {
        segment(id, label, active == mode && !img.source_on, true)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.with_diff(cx, |d| {
                    let file = d.view == ViewKind::File;
                    if let Some(img) = d.image.as_mut() {
                        img.set_mode(mode);
                        img.sync(img.stage, file);
                    }
                    d.layout_again();
                });
                this.after_image_change(cx);
            }))
            .into_any_element()
    };
    let (dims, sizes, single) = img.meta(file);
    // Cut off first when the toolbar runs short: the whole of it is its tooltip.
    let meta =
        format!("{} · {}{}", dims.join(" → "), sizes.join(" → "), single.map_or(String::new(), |s| format!(" ({s})")));
    let matched = img.matched(file);
    let swatch = |bg: Hsla| div().size(px(12.)).rounded(px(2.)).bg(bg).border_1().border_color(theme::a(0xffffff59));
    div()
        .flex()
        .flex_none()
        .h(px(IMAGE_TOOLBAR_H))
        .items_center()
        .gap(px(10.))
        .px(px(8.))
        .border_b_1()
        .border_color(theme::section_border())
        .when(both, |d| {
            d.child(segmented(vec![
                mode_button("img-side", "Side-by-side", Mode::Side, cx),
                mode_button("img-swipe", "Swipe", Mode::Swipe, cx),
                mode_button("img-onion", "Onion skin", Mode::Onion, cx),
                mode_button("img-diff", "Difference", Mode::Difference, cx),
            ]))
        })
        .when(img.can_match(file), |d| {
            d.child(tip(
                MATCH_TIP,
                div()
                    .id("img-match")
                    .flex()
                    .flex_none()
                    .size(px(22.))
                    .items_center()
                    .justify_center()
                    .rounded(px(3.))
                    .cursor_pointer()
                    .when(matched, |d| d.bg(theme::selected_row()))
                    .when(!matched, |d| d.hover(|d| d.bg(theme::hover_row())))
                    .on_click(cx.listener(move |this, _, _, cx| this.set_match(!matched, cx)))
                    .child(icon(
                        "scaling",
                        14.,
                        if matched { theme::text_selected() } else { theme::text_secondary() },
                    )),
            ))
        })
        .child(
            div()
                .id("img-source")
                .flex_none()
                .px(px(8.))
                .py(px(2.))
                .border_1()
                .border_color(theme::section_border())
                .rounded(px(4.))
                .cursor_pointer()
                .text_color(if img.source_on { theme::text_selected() } else { theme::text_secondary() })
                .when(img.source_on, |d| d.bg(theme::selected_row()))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_source(cx)))
                .child(if img.svg { "Source" } else { "Hex" }),
        )
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.))
                .child(
                    toolbar_button("img-fit", "Fit", img.fit)
                        .on_click(cx.listener(|this, _, _, cx| this.with_image(cx, |img, file| img.apply_fit(file)))),
                )
                .child(
                    slider(
                        "img-zoom",
                        Some(SLIDER_W),
                        img.step as f32 / (ZOOM_STEPS.len() - 1) as f32,
                        ImageDrag::Zoom,
                        img,
                        cx,
                    )
                    .on_click(cx.listener(|this, e: &ClickEvent, _, cx| {
                        // A double click resets to 100%.
                        if e.click_count() == 2 {
                            this.with_image(cx, |img, file| img.apply_step(DEFAULT_STEP, None, false, file));
                        }
                    })),
                )
                .child(match img.zoom_edit {
                    true => div()
                        .id("zoom-input")
                        .flex()
                        .flex_none()
                        .w(px(51.))
                        .items_center()
                        .px(px(4.))
                        .py(px(1.))
                        .bg(theme::app_bg())
                        .border_1()
                        .border_color(theme::section_border())
                        .rounded(px(4.))
                        .text_color(theme::text_selected())
                        .child(zoom_input.clone())
                        .into_any_element(),
                    false => toolbar_button("img-zoom-pct", format!("{}%", img.zoom_pct), false)
                        .min_w(px(51.))
                        .flex()
                        .justify_center()
                        .on_click(cx.listener(|this, _, window, cx| this.start_zoom_edit(window, cx)))
                        .into_any_element(),
                }),
        )
        .child(tip(
            meta,
            div()
                .flex()
                .flex_shrink(1.)
                .min_w_0()
                .overflow_hidden()
                .ml(px(6.))
                .items_center()
                .gap(px(6.))
                .text_color(theme::text_disabled())
                .child(arrowed(dims))
                .child("·")
                .child(arrowed(sizes))
                .when_some(single, |d, s| d.child(format!("({s})"))),
        ))
        .child(
            div()
                .flex()
                .flex_none()
                .gap(px(2.))
                .ml_auto()
                .child(background_button(
                    "bg-checker",
                    Background::Checker,
                    img.background == Background::Checker,
                    checker_icon(),
                    cx,
                ))
                .child(background_button(
                    "bg-black",
                    Background::Black,
                    img.background == Background::Black,
                    swatch(theme::c(0x000000)),
                    cx,
                ))
                .child(background_button(
                    "bg-white",
                    Background::White,
                    img.background == Background::White,
                    swatch(theme::c(0xffffff)),
                    cx,
                ))
                .child(background_button(
                    "bg-grey",
                    Background::Grey,
                    img.background == Background::Grey,
                    swatch(theme::c(0x808080)),
                    cx,
                )),
        )
}

/// What's behind the pixels, in the image's bounds on screen: the pick, and a 1 px border outside it.
fn paint_frame(r: Bounds<Pixels>, background: Background, window: &mut Window) {
    window.paint_quad(quad(
        Bounds::new(r.origin - point(px(1.), px(1.)), size(r.size.width + px(2.), r.size.height + px(2.))),
        px(0.),
        transparent_black(),
        px(1.),
        theme::image_frame_border(),
        BorderStyle::default(),
    ));
    match background {
        Background::Black => window.paint_quad(fill(r, theme::c(0x000000))),
        Background::White => window.paint_quad(fill(r, theme::c(0xffffff))),
        Background::Grey => window.paint_quad(fill(r, theme::c(0x808080))),
        Background::Checker => {
            window.paint_quad(fill(r, theme::c(0x2a2a2a)));
            // Only what's on screen: a zoomed-in image's frame is far larger than the window.
            let clip = window.content_mask().bounds.intersect(&r);
            let tile = px(8.);
            let (x0, y0) = (
                ((clip.origin.x - r.origin.x) / tile).floor() as i64,
                ((clip.origin.y - r.origin.y) / tile).floor() as i64,
            );
            let (x1, y1) = (
                ((clip.origin.x + clip.size.width - r.origin.x) / tile).ceil() as i64,
                ((clip.origin.y + clip.size.height - r.origin.y) / tile).ceil() as i64,
            );
            for y in y0..y1 {
                for x in x0..x1 {
                    if (x + y) % 2 == 0 {
                        continue;
                    }
                    let at = r.origin + point(tile * x as f32, tile * y as f32);
                    let cell = Bounds::new(at, size(tile, tile)).intersect(&r);
                    window.paint_quad(fill(cell, theme::c(0x3a3a3a)));
                }
            }
        }
    }
}

fn rect_of(b: Bounds<Pixels>, v: View, at: Rect) -> Bounds<Pixels> {
    Bounds::new(
        point(b.origin.x + px(v.x + at.x * v.scale), b.origin.y + px(v.y + at.y * v.scale)),
        size(px(at.w * v.scale), px(at.h * v.scale)),
    )
}

fn paint_layer(clip: Bounds<Pixels>, image: Arc<RenderImage>, at: Bounds<Pixels>, window: &mut Window) {
    window.paint_image(clip, at, Corners::default(), image, 0, false).ok();
}

fn broken() -> impl IntoElement {
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .text_color(theme::text_secondary())
        .child("Image couldn't be decoded")
}

/// A chip over the image, never in the way of a drag.
fn chip(text: Vec<AnyElement>, large: bool) -> Div {
    div()
        .flex()
        .items_center()
        .rounded(px(3.))
        .bg(theme::a(0x0000008c))
        .text_color(theme::a(0xffffffd9))
        .text_size(px(if large { 13. } else { 10. }))
        .line_height(px(if large { 19.5 } else { 15. }))
        .px(px(if large { 8. } else { 6. }))
        .py(px(if large { 2. } else { 1. }))
        .children(text)
}

fn old_label(matched: bool) -> Vec<AnyElement> {
    let mut out = vec![div().child("OLD").into_any_element()];
    if matched {
        out.push(div().ml(px(6.)).opacity(0.75).child("scaled to match").into_any_element());
    }
    out
}

/// One viewport's canvas: the frame and what `layers` paint, in its bounds.
fn viewport_canvas(
    frame: Option<(f32, f32)>,
    background: Background,
    v: View,
    layers: Vec<(Arc<RenderImage>, Rect, Option<f32>)>,
) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |b, _, window, _| {
            window.with_content_mask(Some(ContentMask { bounds: b }), |window| {
                if let Some((w, h)) = frame {
                    paint_frame(rect_of(b, v, Rect { x: 0., y: 0., w, h }), background, window);
                }
                for (image, at, clip_from) in layers {
                    let mut clip = b;
                    if let Some(from) = clip_from {
                        clip = Bounds::from_corners(
                            point(b.origin.x + px(from), b.origin.y),
                            point(b.origin.x + b.size.width, b.origin.y + b.size.height),
                        );
                    }
                    paint_layer(clip, image, rect_of(b, v, at), window);
                }
            });
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

fn own_rect(d: &Decoded) -> Rect {
    Rect { x: 0., y: 0., w: d.w, h: d.h }
}

/// The viewports, in the stage below the toolbar.
fn stage(img: &ImageView, file: bool, cx: &mut Context<GitVolt>) -> AnyElement {
    let (o, n) = img.sides(file);
    let both = img.both(file);
    let mode = img.active_mode(file);
    let (v, bg) = (img.view, img.background);
    let matched = img.matched(file);
    let content = img.content(file);
    let overlay = (content.0 > 0.).then_some(content);
    let old_at = img.old_rect(file);
    let layer = |d: &Arc<Decoded>, at: Rect, clip: Option<f32>| (img.crisp_or(&d.image, v.scale).clone(), at, clip);
    let grab = if matches!(img.drag, ImageDrag::Pan(..) | ImageDrag::Swipe) {
        CursorStyle::ClosedHand
    } else {
        CursorStyle::OpenHand
    };
    let viewport = || div().relative().flex_1().min_w_0().h_full().overflow_hidden().bg(theme::app_bg()).cursor(grab);
    let mut stage = div()
        .id("image-stage")
        .relative()
        .flex()
        .flex_1()
        .min_h_0()
        .gap(px(2.))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(|this, e: &MouseDownEvent, window, cx| this.image_menu(e, window, cx)),
        )
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                let pos = (e.position.x.as_f32(), e.position.y.as_f32());
                this.with_image(cx, |img, file| {
                    if img.active_mode(file) == Mode::Swipe {
                        img.drag = ImageDrag::Swipe;
                        if let Some(left) = img.stage_left.get() {
                            img.swipe = ((pos.0 - left) / img.box_size(file).0.max(1.) * 100.).clamp(0., 100.);
                        }
                    } else {
                        img.drag = ImageDrag::Pan(pos.0, pos.1);
                    }
                });
            }),
        );
    match mode {
        Mode::Side => {
            if let Side::Image { .. } | Side::Failed { .. } = o {
                let frame = if matched { n.dim() } else { o.dim() };
                let layers: Vec<_> =
                    o.decoded().map(|d| layer(d, old_at.unwrap_or(own_rect(d)), None)).into_iter().collect();
                stage = stage.child(
                    viewport()
                        .child(viewport_canvas(frame, bg, v, layers))
                        .when(o.failed(), |d| d.child(broken()))
                        .when(both, |d| {
                            d.child(
                                div()
                                    .absolute()
                                    .top(px(8.))
                                    .left_0()
                                    .right_0()
                                    .flex()
                                    .justify_center()
                                    .child(chip(old_label(matched), true)),
                            )
                        }),
                );
            }
            if both {
                stage = stage.child(
                    div().absolute().top_0().bottom_0().left(relative(0.5)).w(px(1.)).bg(theme::section_border()),
                );
            }
            if n.exists() {
                let layers: Vec<_> = n.decoded().map(|d| layer(d, own_rect(d), None)).into_iter().collect();
                stage = stage.child(
                    viewport()
                        .child(viewport_canvas(n.dim(), bg, v, layers))
                        .when(n.failed(), |d| d.child(broken()))
                        .when(both, |d| {
                            d.child(
                                div()
                                    .absolute()
                                    .top(px(8.))
                                    .left_0()
                                    .right_0()
                                    .flex()
                                    .justify_center()
                                    .child(chip(vec![div().child("NEW").into_any_element()], true)),
                            )
                        }),
                );
            }
        }
        Mode::Swipe => {
            let pct = img.swipe_pct(file);
            let swipe_focus = img.stop("swipe-handle", cx);
            let press_swipe = swipe_focus.clone();
            let from = pct / 100. * img.box_size(file).0;
            let mut layers: Vec<_> =
                o.decoded().map(|d| layer(d, old_at.unwrap_or(own_rect(d)), None)).into_iter().collect();
            layers.extend(n.decoded().map(|d| layer(d, own_rect(d), Some(from))));
            stage = stage.child(
                viewport()
                    .child(viewport_canvas(overlay, bg, v, layers))
                    .when(o.failed() || n.failed(), |d| d.child(broken()))
                    .child(div().absolute().bottom(px(6.)).left(px(6.)).child(chip(old_label(matched), false)))
                    .child(
                        div()
                            .absolute()
                            .bottom(px(6.))
                            .right(px(6.))
                            .child(chip(vec![div().child("NEW").into_any_element()], false)),
                    )
                    .child(crate::ui::tooltip::resize_tip(
                        // The 3 px line, in a 15 px band the pointer takes (`.swipe-divider::before`); a Tab stop whose
                        // ring is 2 px, 1 px off the line.
                        div()
                            .id("swipe-handle")
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left(relative(pct / 100.))
                            .ml(px(-7.))
                            .w(px(15.))
                            .flex()
                            .justify_center()
                            .cursor(CursorStyle::ResizeLeftRight)
                            // Its own drag, not a jump to the pointer; a double click puts it back in the middle.
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                                    cx.stop_propagation();
                                    window.focus(&press_swipe, cx);
                                    let reset = e.click_count == 2;
                                    this.with_image(cx, |img, _| {
                                        if reset { img.reset_swipe() } else { img.drag = ImageDrag::Swipe }
                                    });
                                }),
                            )
                            .child(
                                div()
                                    .id("swipe-ring")
                                    .flex()
                                    .flex_none()
                                    .justify_center()
                                    .w(px(9.))
                                    .h_full()
                                    .border_l_2()
                                    .border_r_2()
                                    .border_color(transparent_black())
                                    .rounded(px(2.))
                                    .track_focus(&swipe_focus)
                                    .focus_visible(|d| d.border_color(theme::blue()))
                                    .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                                        if this.swipe_key(&e.keystroke, cx) {
                                            cx.stop_propagation();
                                        }
                                    }))
                                    .child(div().flex_none().w(px(3.)).h_full().bg(theme::blue())),
                            ),
                    )),
            );
        }
        Mode::Onion => {
            let old_layers: Vec<_> =
                o.decoded().map(|d| layer(d, old_at.unwrap_or(own_rect(d)), None)).into_iter().collect();
            let new_layers: Vec<_> = n.decoded().map(|d| layer(d, own_rect(d), None)).into_iter().collect();
            let label = |text: Vec<AnyElement>| {
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .text_size(px(10.))
                    .line_height(px(15.))
                    .text_color(theme::text_secondary())
                    .children(text)
            };
            stage = stage.child(
                viewport()
                    .child(viewport_canvas(overlay, bg, v, old_layers))
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full()
                            .opacity(img.opacity / 100.)
                            .child(viewport_canvas(None, bg, v, new_layers)),
                    )
                    .when(o.failed() || n.failed(), |d| d.child(broken()))
                    .child(
                        div().absolute().left_0().right_0().bottom(px(10.)).flex().justify_center().child(
                            div()
                                .id("onion-control")
                                .flex()
                                .w(relative(0.4))
                                .items_center()
                                .gap(px(6.))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .child(label(old_label(matched)))
                                .child(slider("onion-opacity", None, img.opacity / 100., ImageDrag::Opacity, img, cx))
                                .child(label(vec![div().child("NEW").into_any_element()])),
                        ),
                    ),
            );
        }
        Mode::Difference => {
            let layers: Vec<_> = img
                .diff_image
                .iter()
                .map(|i| (img.crisp_or(i, v.scale).clone(), Rect { x: 0., y: 0., w: content.0, h: content.1 }, None))
                .collect();
            stage = stage.child(
                viewport()
                    .child(viewport_canvas(overlay, Background::Black, v, layers))
                    .when(o.failed() || n.failed(), |d| d.child(broken()))
                    .child(
                        div().absolute().left_0().right_0().bottom(px(10.)).flex().justify_center().child(
                            div()
                                .id("difference-amplify")
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(px(10.))
                                        .line_height(px(15.))
                                        .text_color(theme::text_secondary())
                                        .child("AMPLIFY"),
                                )
                                .child(slider(
                                    "amplify",
                                    Some(SLIDER_W),
                                    (img.amplify - 1) as f32 / (AMPLIFY_MAX - 1) as f32,
                                    ImageDrag::Amplify,
                                    img,
                                    cx,
                                ))
                                .child(
                                    div()
                                        .flex_none()
                                        .min_w(px(21.))
                                        .text_color(theme::text_secondary())
                                        .child(format!("{}×", img.amplify)),
                                ),
                        ),
                    ),
            );
        }
    }
    let left = img.stage_left.clone();
    let tracking = img.drag != ImageDrag::None;
    let entity = cx.entity().downgrade();
    stage
        // The stage's place, for a press; and while something's dragged, the pointer wherever it goes.
        .child(
            canvas(
                |b, window, _| window.insert_hitbox(b, HitboxBehavior::Normal),
                move |b, hitbox, window, _| {
                    left.set(Some(b.origin.x.as_f32()));
                    let scroll_entity = entity.clone();
                    window.on_mouse_event(move |e: &ScrollEvent, phase, window, cx| {
                        if phase != DispatchPhase::Capture
                            || !hitbox.should_handle_scroll(window)
                            || !e.modifiers.control
                        {
                            return;
                        }
                        cx.stop_propagation();
                        let lines = matches!(e.delta, ScrollDelta::Lines(_));
                        let dy = e.delta.pixel_delta(window.line_height()).y.as_f32();
                        let at = ((e.position.x - b.origin.x).as_f32(), (e.position.y - b.origin.y).as_f32());
                        scroll_entity
                            .update(cx, |this, cx| {
                                this.with_image(cx, |img, file| {
                                    let step = img.wheel_step(dy, lines);
                                    if step != 0 {
                                        // In a side-by-side's second box, the point within it.
                                        let (bw, _) = img.box_size(file);
                                        let x = if img.active_mode(file) == Mode::Side && img.both(file) && at.0 > bw {
                                            at.0 - bw - 2.
                                        } else {
                                            at.0
                                        };
                                        img.apply_step(
                                            next_step_index(img.view.scale, step > 0),
                                            Some((x, at.1)),
                                            false,
                                            file,
                                        );
                                    }
                                })
                            })
                            .ok();
                    });
                    if !tracking {
                        return;
                    }
                    let move_entity = entity.clone();
                    window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                        if phase != DispatchPhase::Capture {
                            return;
                        }
                        let pos = (e.position.x.as_f32(), e.position.y.as_f32());
                        let pressed = e.pressed_button == Some(MouseButton::Left);
                        move_entity.update(cx, |this, cx| this.image_drag_to(pos, pressed, cx)).ok();
                    });
                    let up_entity = entity.clone();
                    window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                        if phase == DispatchPhase::Capture {
                            up_entity
                                .update(cx, |this, cx| this.with_image(cx, |img, _| img.drag = ImageDrag::None))
                                .ok();
                        }
                    });
                },
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        )
        .into_any_element()
}

pub(super) fn image_body(
    img: &ImageView,
    file: bool,
    source: Option<AnyElement>,
    zoom_input: &Entity<TextInput>,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    let body = match source {
        Some(source) if img.source_on => source,
        _ => stage(img, file, cx),
    };
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .child(image_toolbar(img, file, zoom_input, cx))
        .child(body)
        .into_any_element()
}

#[cfg(test)]
mod tests;
