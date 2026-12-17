//! One graph row's bands, lines and node: `ui/src/graph/draw.ts`, by row. Straight lines are quads
//! and only curves are tessellated, since a row can cross dozens of lanes.

use crate::model::*;
use crate::theme;
use gitvolt_graph::NodeKind;
use gpui::*;
use std::sync::Arc;

const DASH: f32 = 3.;
/// Left of the collapse zone, how wide its shade fades.
const SHADE_W: f32 = 12.;
const DOT_EVERY: f32 = 2. * LINE_W;
/// The share of a stash node's square its icon fills (web: `STASH_ICON_FILL`).
const STASH_ICON_FILL: f32 = 0.8;

#[derive(Clone, Copy)]
pub(crate) struct RowGeometry {
    /// Where the row's chips end, from the row's left.
    pub(crate) chips_end: f32,
    /// Where the graph column starts, from the row's left.
    pub(crate) graph_x: f32,
    pub(crate) graph_w: f32,
    pub(crate) clipped: bool,
    pub(crate) selected: bool,
    pub(crate) head: bool,
}

fn vline(window: &mut Window, x: Pixels, top: Pixels, bottom: Pixels, color: Hsla) {
    window.paint_quad(fill(
        Bounds::from_corners(point(x - px(LINE_W / 2.), top), point(x + px(LINE_W / 2.), bottom)),
        color,
    ));
}

/// A line's pattern is phased by the row's content y, so it runs on unbroken from row to row.
fn patterned(window: &mut Window, x: Pixels, top: f32, bottom: f32, origin_y: Pixels, seg: Seg, color: Hsla) {
    if seg.dashed {
        let mut y = (top / (2. * DASH)).floor() * 2. * DASH;
        while y < bottom {
            let (a, b) = (y.max(top), (y + DASH).min(bottom));
            if b > a {
                vline(window, x, origin_y + px(a - top), origin_y + px(b - top), color);
            }
            y += 2. * DASH;
        }
    } else {
        // A dot on the border between two spans (two rows, or a row's halves) is drawn by both, each clipped to its own
        // span, so it's whole once: drawn by one only, the next row's background covered the half that hung over.
        let r = LINE_W / 2.;
        let span = Bounds::from_corners(point(x - px(r), origin_y), point(x + px(r), origin_y + px(bottom - top)));
        window.with_content_mask(Some(ContentMask { bounds: span }), |window| {
            // Each dot on whole device pixels, all the same size: at a fractional place antialiasing drew some bigger,
            // some fainter, and the line seemed to pulse.
            let scale = window.scale_factor();
            let snap = |v: f32| (v * scale).round() / scale;
            let d = (LINE_W * scale).round().max(1.) / scale;
            let mut y = ((top - r) / DOT_EVERY).ceil() * DOT_EVERY;
            while y < bottom + r {
                let c = origin_y.as_f32() + (y - top);
                window.paint_quad(quad(
                    Bounds::new(point(px(snap(x.as_f32() - d / 2.)), px(snap(c - d / 2.))), size(px(d), px(d))),
                    px(d / 2.),
                    color,
                    px(0.),
                    transparent_black(),
                    BorderStyle::default(),
                ));
                y += DOT_EVERY;
            }
        });
    }
}

/// A ⋮ row's line in from its tip above is dotted too, as its line on down; the layout draws that one solid (web: `strokeOf`).
pub(crate) fn stroke_of(seg: Seg, row: &RowView) -> Seg {
    let into_fold = row.kind == NodeKind::Collapsed && seg.half == HALF_TOP && seg.to == row.lane && !seg.dashed;
    Seg { dotted: seg.dotted || into_fold, ..seg }
}

fn paint_segment(window: &mut Window, seg: Seg, origin: Point<Pixels>, content_y: f32, color: Hsla) {
    let (xa, xb) = (origin.x + px(lane_x(seg.from)), origin.x + px(lane_x(seg.to)));
    let (top, mid, bottom) =
        (origin.y, origin.y + px(crate::metrics::row_h() / 2.), origin.y + px(crate::metrics::row_h()));
    let straight = seg.from == seg.to || seg.half == HALF_FULL;
    if straight {
        let (a, b, from) = match seg.half {
            HALF_FULL => (top, bottom, 0.),
            HALF_TOP => (top, mid, 0.),
            _ => (mid, bottom, crate::metrics::row_h() / 2.),
        };
        if seg.dashed || seg.dotted {
            let span = (b - a).as_f32();
            patterned(window, xa, content_y + from, content_y + from + span, a, seg, color);
        } else {
            vline(window, xa, a, b, color);
        }
        return;
    }
    let r = px((crate::metrics::lane_w() / 2.).min(crate::metrics::row_h() / 2.));
    let dir = if xb > xa { 1. } else { -1. };
    let mut p = PathBuilder::stroke(px(LINE_W));
    if seg.half == HALF_TOP {
        p.move_to(point(xa, top));
        p.line_to(point(xa, mid - r));
        p.curve_to(point(xa + r * dir, mid), point(xa, mid));
        p.line_to(point(xb, mid));
    } else {
        p.move_to(point(xa, mid));
        p.line_to(point(xb - r * dir, mid));
        p.curve_to(point(xb, mid + r), point(xb, mid));
        p.line_to(point(xb, bottom));
    }
    if let Ok(path) = p.build() {
        window.paint_path(path, color);
    }
}

/// A commit node's ring at `scale`, in device pixels: its diameter and its border's width, rounded as GPUI rounds them
/// (half toward zero), so it keeps them when it snaps the quad again.
fn node_ring(scale: f32) -> (f32, f32) {
    let device = |v: f32| (v * scale - 0.5).ceil().max(1.);
    (device(2. * (crate::metrics::node_r() + LINE_W / 2.)), device(LINE_W))
}

/// The side, in device pixels, of a commit node's picture this frame: what it's resampled to.
pub(crate) fn avatar_px() -> u32 {
    let (d, border) = node_ring(crate::avatars::scale());
    (d - 2. * border).max(1.) as u32
}

fn paint_node(
    window: &mut Window,
    cx: &mut App,
    row: &RowView,
    c: Point<Pixels>,
    packed: bool,
    picture: Option<Arc<RenderImage>>,
) {
    let color = theme::lane(row.color as usize);
    let dim = |h: Hsla| if packed { Hsla { a: h.a * 0.5, ..h } } else { h };
    let kind = if packed && row.kind == NodeKind::Merge { NodeKind::Commit } else { row.kind };
    let circle = |r: f32| Bounds::new(c - point(px(r), px(r)), size(px(2. * r), px(2. * r)));
    match kind {
        NodeKind::Collapsed => {}
        NodeKind::Merge => window.paint_quad(quad(
            circle(crate::metrics::merge_r()),
            px(crate::metrics::merge_r()),
            dim(color),
            px(0.),
            transparent_black(),
            BorderStyle::default(),
        )),
        NodeKind::Stash => {
            let s = crate::metrics::node_r() * 0.95 + LINE_W / 2.;
            window.paint_quad(quad(circle(s), px(0.), theme::node_fill(), px(LINE_W), dim(color), BorderStyle::Dashed));
            // The stash (paper tray) icon in the lane colour, the toolbar's and the sidebar's (web: `traceStashIcon`,
            // 80 % of the square): unlike the WIP's dotted ring, it reads as a stash at a glance. On whole device
            // pixels, so it stays crisp at 120 %.
            let scale = window.scale_factor();
            let side = ((2. * crate::metrics::node_r() * 0.95 * STASH_ICON_FILL) * scale).round() / scale;
            let snap = |v: f32| (v * scale).round() / scale;
            let at = point(px(snap(c.x.as_f32() - side / 2.)), px(snap(c.y.as_f32() - side / 2.)));
            let icon = Bounds::new(at, size(px(side), px(side)));
            window.paint_svg(icon, "icons/archive.svg".into(), None, TransformationMatrix::unit(), dim(color), cx).ok();
        }
        NodeKind::Wip => window.paint_quad(quad(
            circle(crate::metrics::node_r() + LINE_W / 2.),
            px(crate::metrics::node_r() + LINE_W / 2.),
            theme::node_fill(),
            px(LINE_W),
            dim(color),
            BorderStyle::Dashed,
        )),
        NodeKind::Commit => {
            // On whole device pixels, and the picture inside at the size it was resampled to (`avatar_px`): drawn 1:1,
            // it's sharp and centred in the ring.
            let scale = window.scale_factor();
            let (d, border) = node_ring(scale);
            let corner = |v: Pixels| px((v.as_f32() * scale - d / 2.).round() / scale);
            let ring = Bounds::new(point(corner(c.x), corner(c.y)), size(px(d / scale), px(d / scale)));
            window.paint_quad(quad(
                ring,
                px(d / scale / 2.),
                dim(theme::lane(row.avatar)),
                px(border / scale),
                dim(color),
                BorderStyle::default(),
            ));
            if let Some(picture) = picture.filter(|_| !packed) {
                let inner = (d - 2. * border) / scale;
                let disc = Bounds::new(
                    ring.origin + point(px(border / scale), px(border / scale)),
                    size(px(inner), px(inner)),
                );
                // A transparent picture shows on the backdrop, not on the lane's colour.
                window.paint_quad(quad(
                    disc,
                    px(inner / 2.),
                    theme::avatar_backdrop(),
                    px(0.),
                    transparent_black(),
                    BorderStyle::default(),
                ));
                window.paint_image(disc, disc, Corners::all(px(inner / 2.)), picture, 0, false).ok();
                return;
            }
            let size_px = px((crate::metrics::row_h() * 0.32).round());
            let font = Font { weight: FontWeight::SEMIBOLD, ..window.text_style().font() };
            let run = TextRun {
                len: row.initials.len(),
                font,
                color: dim(theme::lane_text(row.avatar)),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let line = window.text_system().shape_line(row.initials.clone(), size_px, &[run], None);
            let origin = point(c.x - line.width / 2., c.y - px(crate::metrics::row_h() / 2.));
            line.paint(origin, px(crate::metrics::row_h() + 1.), TextAlign::Left, None, window, cx).ok();
        }
    }
}

/// Paints row `row` (index `ix`) in `bounds`, the whole row: the labels column's connector, the
/// graph column's band, lines, node and rail. The cells' text goes on top, as elements.
pub(crate) fn paint_row(
    bounds: Bounds<Pixels>,
    row: &RowView,
    ix: usize,
    g: RowGeometry,
    picture: Option<Arc<RenderImage>>,
    window: &mut Window,
    cx: &mut App,
) {
    let color = theme::lane(row.color as usize);
    let origin = point(bounds.origin.x + px(g.graph_x), bounds.origin.y);
    let column_end = origin.x + px(g.graph_w);
    let node = node_x(row.lane, g.graph_w, g.clipped);
    let area = if g.clipped { g.graph_w - zone_width() } else { g.graph_w };
    let node_left = origin.x + px(node.unwrap_or(area));
    let (band_top, band_bottom) = (
        origin.y + px(crate::metrics::band_inset()),
        origin.y + px(crate::metrics::row_h() - crate::metrics::band_inset()),
    );

    window.paint_quad(fill(
        Bounds::from_corners(point(node_left, band_top), point(column_end, band_bottom)),
        theme::lane_alpha(row.color as usize, if g.selected { SELECTED_BAND_ALPHA } else { BAND_ALPHA }),
    ));
    if !row.chips.is_empty() {
        let thick = if g.head { LINE_W } else { 1. };
        let y = origin.y + px(((crate::metrics::row_h() - thick) / 2.).floor());
        let to = origin.x + px(node.unwrap_or_else(|| packed_x(g.graph_w) - crate::metrics::node_r()));
        let tint = if g.head { color } else { theme::lane_alpha(row.color as usize, CONNECTOR_ALPHA) };
        // From where the chips end: it reaches the node, it doesn't run under them.
        window.paint_quad(fill(
            Bounds::from_corners(point(bounds.origin.x + px(g.chips_end), y), point(to, y + px(thick))),
            tint,
        ));
    }
    let content_y = ix as f32 * crate::metrics::row_h();
    let mask = ContentMask {
        bounds: Bounds::from_corners(
            point(origin.x, origin.y),
            point(origin.x + px(area), origin.y + px(crate::metrics::row_h())),
        ),
    };
    window.with_content_mask(Some(mask), |window| {
        for seg in &row.segments {
            paint_segment(window, stroke_of(*seg, row), origin, content_y, theme::lane(seg.color as usize));
        }
    });
    let centre_y = origin.y + px(crate::metrics::row_h() / 2.);
    match node {
        Some(x) => paint_node(window, cx, row, point(origin.x + px(x), centre_y), false, picture),
        None => paint_node(window, cx, row, point(origin.x + px(packed_x(g.graph_w)), centre_y), true, picture),
    }
    // The collapse zone's shade: black fading in over the last lanes, up to the zone.
    if g.clipped {
        let zone = column_end - px(zone_width());
        let shade = Bounds::from_corners(
            point(zone - px(SHADE_W), origin.y),
            point(zone, origin.y + px(crate::metrics::row_h())),
        );
        window.paint_quad(fill(
            shade,
            linear_gradient(
                90.,
                linear_color_stop(Hsla::transparent_black(), 0.),
                linear_color_stop(theme::collapse_strip(), 1.),
            ),
        ));
    }
    window.paint_quad(fill(
        Bounds::from_corners(point(column_end - px(RAIL_W), band_top), point(column_end, band_bottom)),
        color,
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    // Web: draw.test.ts, "a collapsed row draws no node and a dotted lane".
    #[test]
    fn a_fold_rows_line_in_from_its_tip_is_dotted_as_its_line_on() {
        let mut rows = crate::table::preview_rows();
        let row = &mut rows[2];
        row.kind = NodeKind::Collapsed;
        let seg = |from: u16, to: u16, half: u8| Seg { from, to, half, color: 0, dashed: false, dotted: false };
        assert!(stroke_of(seg(0, 0, HALF_TOP), row).dotted, "in from the tip");
        assert!(!stroke_of(seg(1, 1, HALF_TOP), row).dotted, "another lane through the row");
        assert!(!stroke_of(seg(0, 0, HALF_BOTTOM), row).dotted, "on down: the layout's own mark");
        row.kind = NodeKind::Commit;
        assert!(!stroke_of(seg(0, 0, HALF_TOP), row).dotted);
    }

    #[gpui::test]
    fn a_dotted_lines_dots_are_one_size_at_every_scale_and_scroll(cx: &mut TestAppContext) {
        use crate::visual::{OFFSETS, SCALES, assert_same_size, at_scales, painted};
        let colour = theme::lane(2);
        let seg = Seg { from: 1, to: 1, half: HALF_FULL, color: 2, dashed: false, dotted: true };
        let row_h = crate::metrics::row_h();
        let (mut cx, set) = painted(cx, move |y, window, _| {
            for i in 0..6 {
                let content_y = i as f32 * row_h;
                paint_segment(window, seg, point(px(10.3), px(y + content_y)), content_y, colour);
            }
        });
        at_scales(&mut cx, &SCALES, &OFFSETS, set, |f| {
            let dots = f.filled(colour);
            assert!(dots.len() >= 6 * (row_h / DOT_EVERY) as usize, "{} dots", dots.len());
            assert_same_size(&dots, &format!("the dots at {}x, {} down", f.scale, f.offset));
        });
    }

    #[gpui::test]
    fn a_commit_nodes_picture_is_drawn_one_to_one_on_whole_device_pixels_centred_in_its_ring(cx: &mut TestAppContext) {
        use crate::visual::{OFFSETS, Rect, at_scales, painted};
        crate::avatars::tests::put(
            "ada@example.com",
            image::RgbaImage::from_pixel(200, 200, image::Rgba([9, 99, 199, 255])),
        );
        let mut row = crate::table::preview_rows().swap_remove(0);
        row.kind = NodeKind::Commit;
        let ring_colour = theme::lane(row.color as usize);
        let (mut cx, set) = painted(cx, move |y, window, cx| {
            crate::avatars::frame_start(window);
            let picture = crate::avatars::image_for_row("ada@example.com", "Ada", avatar_px());
            assert!(picture.is_some(), "the picture's here");
            paint_node(window, cx, &row, point(px(20.3 + y), px(11.6 + y)), false, picture);
        });
        at_scales(&mut cx, &[1.0, 1.25, 1.5], &OFFSETS, set, |f| {
            let at = format!("at {}x, {} down", f.scale, f.offset);
            let [image] = &f.images[..] else { panic!("one picture {at}: {}", f.images.len()) };
            let b = Rect::of(image.bounds);
            for v in [b.l, b.t, b.r, b.b] {
                assert!((v - v.round()).abs() < 0.01, "on whole device pixels {at}: {b:?}");
            }
            let tile = image.tile.bounds.size;
            assert_eq!((b.w().round() as i32, b.h().round() as i32), (tile.width.0, tile.height.0), "1:1 {at}");
            // GPUI draws a bordered box as its inside and the strips around it, each on the box's bounds.
            let mut rings: Vec<Rect> =
                f.quads.iter().filter(|q| q.border_color == ring_colour).map(|q| Rect::of(q.bounds)).collect();
            rings.dedup_by(|a, b| a.same(b));
            let [ring] = rings[..] else { panic!("one ring {at}: {rings:?}") };
            assert!((b.l - ring.l - (ring.r - b.r)).abs() < 0.01, "centred across {at}: {b:?} in {ring:?}");
            assert!((b.t - ring.t - (ring.b - b.b)).abs() < 0.01, "centred down {at}: {b:?} in {ring:?}");
        });
    }

    #[gpui::test]
    fn a_stash_nodes_square_holds_the_archive_icon_in_its_lane_colour(cx: &mut TestAppContext) {
        use crate::visual::{Rect, SCALES, at_scales, with_icons};
        with_icons(cx, |cx, icons| {
            let (window, mut cx, _runtime) = crate::app::tests::with_rows(cx, 5);
            window
                .update(&mut cx, |v, _, cx| {
                    let g = std::rc::Rc::get_mut(v.tabs[0].graph.as_mut().unwrap()).unwrap();
                    g.rows[2].kind = NodeKind::Stash;
                    g.rows[2].color = 3;
                    cx.notify();
                })
                .unwrap();
            let colour = theme::lane(3);
            at_scales(
                &mut cx,
                &SCALES,
                &[0.],
                |_, _| {},
                |f| {
                    let mut squares: Vec<Rect> = f
                        .quads
                        .iter()
                        .filter(|q| q.border_color == colour && q.background.as_solid() != Some(colour))
                        .map(|q| Rect::of(q.bounds))
                        .collect();
                    squares.dedup_by(|a, b| a.same(b));
                    let [square] = squares[..] else { panic!("one stash square at {}x: {squares:?}", f.scale) };
                    let icons: Vec<Rect> = f
                        .sprites
                        .iter()
                        .filter(|s| s.color == colour)
                        .map(|s| Rect::of(s.bounds))
                        .filter(|s| s.inside(&square))
                        .collect();
                    assert_eq!(icons.len(), 1, "the icon inside the square {square:?} at {}x", f.scale);
                    assert!(icons[0].w() >= square.w() * 0.5, "it fills most of it: {:?} in {square:?}", icons[0]);
                },
            );
            assert!(icons.loaded("icons/archive.svg"));
        });
    }

    /// The graph's rows with a merge, two lanes, local, remote and tag chips, avatars (a picture, initials) and a stash.
    #[cfg(target_os = "linux")]
    #[gpui::test]
    #[ignore = "pixels: just visual"]
    fn golden_the_graph_with_chips_and_a_stash(cx: &mut TestAppContext) {
        use crate::visual::pixels::{assert_golden, at_scale, region, shot, with_renderer};
        // A forge's 460 px picture of rings, finer outwards: drawn from it unfiltered, a node's shimmered.
        crate::avatars::tests::put(
            "tobin@example.com",
            image::RgbaImage::from_fn(460, 460, |x, y| {
                let (dx, dy) = (x as f32 - 230., y as f32 - 230.);
                let ring = (((dx * dx + dy * dy) / 2500.) as u32).is_multiple_of(2);
                image::Rgba(if ring { [236, 180, 60, 255] } else { [40, 90, 160, 255] })
            }),
        );
        with_renderer(cx, |cx| {
            let (window, mut cx, _runtime) = crate::app::tests::with_rows(cx, 1);
            window
                .update(&mut cx, |v, _, cx| {
                    let mut rows = crate::table::preview_rows();
                    rows[2].kind = NodeKind::Stash;
                    rows[2].summary = "On main: fuel gauge experiment".into();
                    rows[3].chips = vec![Chip { name: "v0.3.0".into(), tag: true, ..Default::default() }];
                    let g = std::rc::Rc::get_mut(v.tabs[0].graph.as_mut().unwrap()).unwrap();
                    g.by_sha = rows.iter().enumerate().map(|(i, r)| (r.id.to_string(), i)).collect();
                    g.rows = rows;
                    g.max_lanes = 2;
                    cx.notify();
                })
                .unwrap();
            at_scale(&mut cx);
            let list = window.read_with(&cx, |v, _| v.tabs[0].list.0.borrow().base_handle.bounds()).unwrap();
            let (x, y) = (list.origin.x.as_f32(), list.origin.y.as_f32());
            let h = crate::metrics::row_h() * 5.;
            assert_golden("graph", &region(&shot(&mut cx), (x, y, list.size.width.as_f32().min(1000.), h)));
        });
    }
}
