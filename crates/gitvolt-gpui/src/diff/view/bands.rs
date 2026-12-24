//! File View's minimap text, drawn a band of rows at a time into images that are kept: a scroll frame places the two or
//! three bands on screen, where it painted a quad for each word of every line shown, thousands on a long file. A band is
//! drawn as those quads were, each edge on the device pixel GPUI rounds that quad's to, so the map looks the same.

use super::MINIMAP_LINE;
use super::data::{DiffData, Highlight};
use super::paint::spans_of;
use crate::diff::model::Row;
use crate::theme;
use gpui::*;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

/// The rows in a band.
const BAND: usize = 128;
/// Bands kept besides the frame's, for scrolling back.
const SPARE: usize = 8;

thread_local! {
    /// The bands of minimaps gone, for the next minimap's frame to take out of the window's atlas.
    static RETIRED: RefCell<Vec<Arc<RenderImage>>> = const { RefCell::new(Vec::new()) };
}

/// What the bands are drawn from: when any of it changes, they're drawn anew.
#[derive(Clone)]
pub(super) struct Source {
    pub(super) data: Arc<DiffData>,
    pub(super) highlight: Arc<Highlight>,
    pub(super) rows: Rc<Vec<Row>>,
    /// The map's width in characters, a pixel each.
    pub(super) width: usize,
}

impl Source {
    fn same(&self, o: &Self) -> bool {
        Arc::ptr_eq(&self.data, &o.data)
            && Arc::ptr_eq(&self.highlight, &o.highlight)
            && Rc::ptr_eq(&self.rows, &o.rows)
            && self.width == o.width
    }
}

struct Band {
    index: usize,
    /// Its rows' top and bottom device pixels, from the first one's top: at a fractional scale they round one way or the
    /// other by where the band falls, and a band is drawn for each way.
    edges: Vec<(i32, i32)>,
    image: Arc<RenderImage>,
    /// The frame it was last placed in.
    used: u64,
}

/// What a frame's bands are drawn with besides `Source`: the map's left, the scale and the text's colour.
type Drawing = (Source, u32, f32, Hsla);

#[derive(Default)]
pub(super) struct Bands {
    drawing: Option<Drawing>,
    bands: Vec<Band>,
    frame: u64,
    /// Bands drawn.
    #[cfg(test)]
    pub(super) drawn: usize,
}

impl Drop for Bands {
    fn drop(&mut self) {
        RETIRED.with_borrow_mut(|r| r.extend(self.bands.drain(..).map(|b| b.image)));
    }
}

/// GPUI's rounding of a quad's edge to a device pixel (`round_to_device_pixel`): half toward zero.
fn device(logical: f32, scale: f32) -> i32 {
    let v = logical * scale;
    (v.abs() - 0.5).ceil().copysign(v) as i32
}

impl Bands {
    /// Rows `first..first + shown` of `source`'s map, two pixels each, from `origin` down.
    pub(super) fn paint(
        &mut self,
        source: Source,
        first: usize,
        shown: usize,
        origin: Point<Pixels>,
        window: &mut Window,
    ) {
        for image in RETIRED.take() {
            window.drop_image(image).ok();
        }
        let scale = window.scale_factor();
        let foreground = theme::editor().foreground;
        let left = origin.x.as_f32();
        let same =
            |(s, l, sc, fg): &Drawing| s.same(&source) && *l == left.to_bits() && *sc == scale && *fg == foreground;
        if !self.drawing.as_ref().is_some_and(same) {
            for b in self.bands.drain(..) {
                window.drop_image(b.image).ok();
            }
            self.drawing = Some((source.clone(), left.to_bits(), scale, foreground));
        }
        self.frame += 1;
        let end = shown_end(shown, origin, scale);
        for (index, top, edges) in placed(first, shown, source.rows.len(), origin, scale) {
            let at = match self.bands.iter().position(|b| b.index == index && b.edges == edges) {
                Some(at) => at,
                None => {
                    let image = Arc::new(raster(&source, index, &edges, left, scale, foreground));
                    #[cfg(test)]
                    {
                        self.drawn += 1;
                    }
                    self.bands.push(Band { index, edges, image, used: 0 });
                    self.bands.len() - 1
                }
            };
            let band = &mut self.bands[at];
            band.used = self.frame;
            let size = band.image.size(0);
            let (x0, y0) = (x_origin(left, scale) as f32, top as f32);
            let (w, h) = (size.width.0 as f32, size.height.0 as f32);
            let d = |v: f32| px(v / scale);
            let image_bounds = Bounds::new(point(d(x0), d(y0)), gpui::size(d(w), d(h)));
            let shows = Bounds::from_corners(point(d(x0), d(y0)), point(d(x0 + w), d((end as f32).min(y0 + h))));
            window.paint_image(shows, image_bounds, Corners::default(), band.image.clone(), 0, false).ok();
        }
        // The least recently placed go, past the spares.
        if self.bands.len() > SPARE {
            self.bands.sort_by_key(|b| std::cmp::Reverse(b.used));
            for b in self.bands.drain(SPARE.max(self.bands.iter().filter(|b| b.used == self.frame).count())..) {
                window.drop_image(b.image).ok();
            }
        }
    }
}

/// Where the row after the last one shown starts, in device pixels: it isn't drawn.
fn shown_end(shown: usize, origin: Point<Pixels>, scale: f32) -> i32 {
    device((origin.y + px(shown as f32 * MINIMAP_LINE)).as_f32(), scale)
}

/// A band's left in device pixels: left of any word's.
fn x_origin(left: f32, scale: f32) -> i32 {
    (left * scale).floor() as i32 - 1
}

/// The bands rows `first..first + shown` (of `rows`) are in, the map's top left at `origin`: each one's index, its first
/// row's top in device pixels, and its rows' edges from there, each rounded as its quad's was (`y` and `y + 1.5` from the
/// map's top, `i` rows down).
fn placed(
    first: usize,
    shown: usize,
    rows: usize,
    origin: Point<Pixels>,
    scale: f32,
) -> impl Iterator<Item = (usize, i32, Vec<(i32, i32)>)> {
    (first / BAND..(first + shown).min(rows).div_ceil(BAND)).map(move |index| {
        let edges: Vec<(i32, i32)> = (0..BAND)
            .map(|j| {
                let i = (index * BAND + j) as f32 - first as f32;
                let y = origin.y + px(i * MINIMAP_LINE);
                let top = device(y.as_f32(), scale);
                (top, device((y + px(MINIMAP_LINE - 0.5)).as_f32(), scale).max(top))
            })
            .collect();
        let top = edges[0].0;
        (index, top, edges.into_iter().map(|(a, b)| (a - top, b - top)).collect())
    })
}

/// Band `index` of the map, its rows at `edges`, the map's left at `left`: each word of a line a quad, a span's colour at
/// 0.75 or the text's at 0.6, as the quads were. In the texture's BGRA.
fn raster(source: &Source, index: usize, edges: &[(i32, i32)], left: f32, scale: f32, foreground: Hsla) -> RenderImage {
    let width = source.width;
    let x0 = x_origin(left, scale);
    let w = (device(left + width as f32, scale) - x0 + 1).max(1) as u32;
    let h = (edges.iter().map(|e| e.1).max().unwrap_or(0) + 1).max(1) as u32;
    let mut px = vec![0u8; (w * h * 4) as usize];
    let mut fill = |x0: i32, x1: i32, y0: i32, y1: i32, colour: Rgba| {
        let (x0, x1) = (x0.clamp(0, w as i32) as u32, x1.clamp(0, w as i32) as u32);
        let (y0, y1) = (y0.clamp(0, h as i32) as u32, y1.clamp(0, h as i32) as u32);
        for y in y0..y1 {
            for x in x0..x1 {
                let at = ((y * w + x) * 4) as usize;
                let under = px[at + 3] as f32 / 255.;
                // Over what's there, as the GPU blends the quads.
                let a = colour.a + under * (1. - colour.a);
                let mix =
                    |c: f32, below: u8| (c * colour.a + below as f32 / 255. * under * (1. - colour.a)) / a.max(1e-6);
                let (r, g, b) = (mix(colour.r, px[at + 2]), mix(colour.g, px[at + 1]), mix(colour.b, px[at]));
                let byte = |v: f32| (v * 255.).round().clamp(0., 255.) as u8;
                px[at..at + 4].copy_from_slice(&[byte(b), byte(g), byte(r), byte(a)]);
            }
        }
    };
    let (data, hl) = (&source.data, &source.highlight);
    let rows = source.rows.iter().skip(index * BAND).take(BAND).zip(edges);
    for (r, &(y0, y1)) in rows {
        let (side, pieces, n) = match (r.new, r.old) {
            (Some(n), _) => (&data.new, &hl.new, n),
            (None, Some(n)) => (&data.old, &hl.old, n),
            _ => continue,
        };
        let text = side.lines[n as usize].text.as_bytes();
        let mut paint = |from: usize, to: usize, colour: Hsla| {
            let to = to.min(width);
            let colour = colour.to_rgb();
            let mut at = from;
            while at < to {
                if text.get(at) == Some(&b' ') {
                    at += 1;
                    continue;
                }
                let end = (at..to).find(|k| text.get(*k) == Some(&b' ')).unwrap_or(to);
                // As the quad's bounds: its left, and its left plus its width.
                let l = left + at as f32;
                let (a, b) = (device(l, scale), device(l + (end - at) as f32, scale));
                fill(a - x0, b.max(a) - x0, y0, y1, colour);
                at = end;
            }
        };
        let spans = spans_of(pieces, n);
        if spans.is_empty() {
            paint(0, text.len(), Hsla { a: 0.6, ..foreground });
        } else {
            for s in spans {
                paint(s.start as usize, (s.end as usize).min(text.len()), Hsla { a: 0.75, ..theme::c(s.color) });
            }
        }
    }
    let buffer = image::RgbaImage::from_raw(w, h, px).expect("sized for it");
    RenderImage::new(vec![image::Frame::new(buffer)])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::model::RowKind;
    use std::prelude::v1::test;

    /// Device pixels, BGRA: the `w` columns from `left` on, where the map is.
    struct Canvas {
        left: usize,
        w: usize,
        px: Vec<[u8; 4]>,
    }

    impl Canvas {
        fn new(left: usize, right: usize, h: usize) -> Self {
            Canvas { left, w: right - left, px: vec![[0; 4]; (right - left) * h] }
        }

        fn at(&mut self, x: usize, y: usize) -> &mut [u8; 4] {
            assert!((self.left..self.left + self.w).contains(&x), "{x} is off the canvas");
            &mut self.px[y * self.w + x - self.left]
        }
    }

    /// The map as it was painted, a quad a word, each edge where GPUI rounds a quad's.
    fn quads(source: &Source, first: usize, shown: usize, origin: Point<Pixels>, scale: f32, c: &mut Canvas) {
        let foreground = theme::editor().foreground;
        let (data, hl) = (&source.data, &source.highlight);
        for (i, r) in source.rows.iter().skip(first).take(shown).enumerate() {
            let (side, pieces, n) = match (r.new, r.old) {
                (Some(n), _) => (&data.new, &hl.new, n),
                (None, Some(n)) => (&data.old, &hl.old, n),
                _ => continue,
            };
            let text = side.lines[n as usize].text.as_bytes();
            let y = origin.y + px(i as f32 * MINIMAP_LINE);
            let mut paint = |from: usize, to: usize, colour: Hsla| {
                let to = to.min(source.width);
                let rgba = colour.to_rgb();
                let mut at = from;
                while at < to {
                    if text.get(at) == Some(&b' ') {
                        at += 1;
                        continue;
                    }
                    let end = (at..to).find(|k| text.get(*k) == Some(&b' ')).unwrap_or(to);
                    let b = Bounds::new(
                        point(origin.x + px(at as f32), y),
                        size(px((end - at) as f32), px(MINIMAP_LINE - 0.5)),
                    );
                    let (x0, y0) = (device(b.left().as_f32(), scale), device(b.top().as_f32(), scale));
                    let (x1, y1) =
                        (device(b.right().as_f32(), scale).max(x0), device(b.bottom().as_f32(), scale).max(y0));
                    let byte = |v: f32| (v * 255.).round() as u8;
                    for yy in y0..y1 {
                        for xx in x0..x1 {
                            *c.at(xx as usize, yy as usize) = [byte(rgba.b), byte(rgba.g), byte(rgba.r), byte(rgba.a)];
                        }
                    }
                    at = end;
                }
            };
            let spans = spans_of(pieces, n);
            if spans.is_empty() {
                paint(0, text.len(), Hsla { a: 0.6, ..foreground });
            } else {
                for s in spans {
                    paint(s.start as usize, (s.end as usize).min(text.len()), Hsla { a: 0.75, ..theme::c(s.color) });
                }
            }
        }
    }

    /// The bands `paint` places, clipped as the minimap's content mask and `paint` clip them.
    fn bands(source: &Source, first: usize, shown: usize, origin: Point<Pixels>, scale: f32, c: &mut Canvas) {
        let foreground = theme::editor().foreground;
        let (top, end) = ((origin.y.as_f32() * scale).floor() as i64, shown_end(shown, origin, scale) as i64);
        let x0 = x_origin(origin.x.as_f32(), scale) as usize;
        for (index, y0, edges) in placed(first, shown, source.rows.len(), origin, scale) {
            let image = raster(source, index, &edges, origin.x.as_f32(), scale, foreground);
            let (w, bytes) = (image.size(0).width.0 as usize, image.as_bytes(0).unwrap());
            for (k, p) in bytes.as_chunks::<4>().0.iter().enumerate() {
                let (x, y) = (x0 + k % w, y0 as i64 + (k / w) as i64);
                if y >= top && y < end && p[3] > 0 {
                    *c.at(x, y as usize) = *p;
                }
            }
        }
    }

    #[test]
    fn a_band_is_the_quads_it_stands_for_at_any_scale_and_place() {
        let text: String = (0..700)
            .map(|i| match i % 5 {
                0 => format!("    fn tide_{i}(level: u32) -> u32 {{\n"),
                1 => format!("        level * {i} + 1 // ebb\n"),
                2 => "\n".into(),
                _ => format!("  x{i}  =  y;\n"),
            })
            .collect();
        let data = Arc::new(DiffData::build(Some(&text), Some(&text), false, SharedString::default(), None));
        // Every other line coloured: a keyword, a name, the rest the text's.
        let spans = |n: u32| {
            if n % 2 == 1 {
                return Vec::new();
            }
            let mk = |start, end, color| crate::diff::textmate::Span { start, end, color, font: 0 };
            vec![mk(4, 6, 0x569cd6), mk(7, 12, 0xdcdcaa)]
        };
        let lines: Vec<Vec<crate::diff::textmate::Span>> = (0..data.new.len()).map(spans).collect();
        let pieces: Vec<_> = lines.chunks(super::super::COLOUR_CHUNK).map(|c| Arc::new(c.to_vec())).collect();
        let highlight = Arc::new(Highlight { old: pieces.clone(), new: pieces });
        let rows: Vec<Row> =
            (0..data.new.len()).map(|n| Row { old: Some(n), new: Some(n), kind: RowKind::Same }).collect();
        let source = Source { data, highlight, rows: Rc::new(rows), width: 24 };
        for scale in [1., 1.25, 1.5, 1.75, 2., 2.25] {
            for (x, y) in [(1203., 87.), (1203.2, 87.6), (980.6, 121.3)] {
                for first in [0, 1, 2, 3, 127, 128, 129, 300, 555] {
                    let origin = point(px(x), px(y));
                    let shown = 211;
                    let canvas = || {
                        Canvas::new(
                            ((x - 8.) * scale) as usize,
                            ((x + 40.) * scale) as usize,
                            ((y + 600.) * scale) as usize,
                        )
                    };
                    let (mut want, mut got) = (canvas(), canvas());
                    quads(&source, first, shown, origin, scale, &mut want);
                    bands(&source, first, shown, origin, scale, &mut got);
                    let off = want.px.iter().zip(&got.px).position(|(a, b)| a != b);
                    assert_eq!(
                        off.map(|k| (want.left + k % want.w, k / want.w, want.px[k], got.px[k])),
                        None,
                        "at {scale}x, ({x}, {y}), from row {first}"
                    );
                }
            }
        }
    }
}
