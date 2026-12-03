//! Whole-pixel advances, as Chromium's on Linux at a device scale of 1: no subpixel positioning there, so Skia hands HarfBuzz
//! each glyph's advance rounded, and a line's width is whole pixels. GPUI's text system lays out unhinted, so a line came out
//! up to 3% off and wrapped elsewhere (459 px against 472 for one line, an editor's advance 8 against 7.8). `Whole` wraps the
//! platform's text system and rounds what it lays out, so everything drawn or measured, the wrapper's widths too, agrees.
//! A display's own scale or a page zoom turns it off: CEF 1.8.1 places glyphs to a quarter of a device pixel at either, so
//! snapping each to a whole one at 120% put gaps a pixel apart ("B RANCH", "REPOSITORY" 1.7 px short).
//!
//! GPUI has no `letter-spacing`, so a font asked for with the feature `ltsp`, its value in thousandths of an em, gets it here:
//! `spacing(0.04)` on any element. No shaper knows that tag, and it gives the font an id of its own. Text then ends on fractions
//! of a pixel as Chromium's does, and each glyph is drawn on a whole one, as Skia draws it with no subpixel positioning.
//!
//! And a system with none of GPUI's fallback fonts gets the bundled editor font for the last of them, where GPUI would panic.

use anyhow::Result;
use gpui::*;
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, RwLock};

/// Device pixels a logical pixel is on the grid: 0 for no grid. `f32` bits.
static GRID: AtomicU32 = AtomicU32::new(1f32.to_bits());

const LETTER_SPACING: &str = "ltsp";

/// GPUI's fallbacks for a family it can't find (`TextSystem::new`), in its order. With none of them it panics at the first
/// text, as on a system with no fonts at all (a bare container, a minimal install).
const GPUI_FALLBACKS: [&str; 10] = [
    ".ZedMono",
    ".ZedSans",
    "Helvetica",
    "Segoe UI",
    "Ubuntu",
    "Adwaita Sans",
    "Cantarell",
    "Noto Sans",
    "DejaVu Sans",
    "Arial",
];

/// The family to give for `family` when the platform can't find it: the bundled editor font for GPUI's last fallback, when
/// none of the others is there either. Asked once for each face: GPUI keeps a family it was refused as missing.
fn last_resort(family: &str, found: impl Fn(&str) -> bool) -> Option<&'static str> {
    let (last, others) = GPUI_FALLBACKS.split_last()?;
    (family == *last && !others.iter().any(|f| found(f))).then_some(crate::diff::view::FONT)
}

/// CSS's `letter-spacing` in ems, for `.font_features(..)`; `spacing(0.)` turns an inherited one off.
pub(crate) fn spacing(em: f32) -> FontFeatures {
    FontFeatures(Arc::new(vec![(LETTER_SPACING.to_string(), (em * 1000.).round() as u32)]))
}

/// A line's glyphs on the grid, as Blink's: Skia gives HarfBuzz each glyph's own advance rounded, GPOS adds its kerning to
/// that, and `RoundHarfBuzzBufferPositions` rounds the sum. `own` is a glyph's own advance at this size.
fn round_advances(
    layout: &mut LineLayout,
    grid: f32,
    own: impl Fn(FontId, GlyphId) -> f32,
    spacing: impl Fn(FontId) -> f32,
) {
    let snap = |gap: f32| if grid > 0. { (gap * grid).round() / grid } else { gap };
    let mut at = 0f32;
    // A glyph's place in the shaper's terms, its own advance and its letter spacing.
    let mut last: Option<(f32, f32, f32)> = None;
    let width = layout.width.as_f32();
    let step = |last: Option<(f32, f32, f32)>, next: f32| {
        last.map_or(next, |(x, own, extra): (f32, f32, f32)| {
            if grid <= 0. {
                return next - x + extra;
            }
            let kerning = next - x - own;
            // FreeType scales an advance to 26.6 first: 6.498 is 6.5 there, and rounds up.
            snap(snap((own * 64.).round() / 64.) + kerning) + extra
        })
    };
    for run in &mut layout.runs {
        let extra = spacing(run.font_id);
        for glyph in &mut run.glyphs {
            let x = glyph.position.x.as_f32();
            at += step(last, x);
            last = Some((x, own(run.font_id, glyph.id), extra));
            glyph.position.x = px(snap(at));
        }
    }
    if last.is_some() {
        layout.width = px(at + step(last, width));
    }
}

/// A hair under: a width on the grid (55 px at 120%: 66 device pixels) went through GPUI's layout as `66 / 1.2`, 54.999996 in
/// `f32`, and a text given its own width back wrapped its last word or letter ("Close / tab", "UTF- / 8"). Nothing draws
/// differently for it.
fn below_the_grid(width: f32) -> f32 {
    if width > 0. { width - WIDTH_SLACK } else { width }
}

const WIDTH_SLACK: f32 = 0.01;

/// The grid at a window's scale (the zoom's in it) and zoom: whole pixels only at a scale of 1 with no zoom.
fn grid(scale: f32, percent: u32) -> f32 {
    if percent == 100 && (scale - 1.).abs() < 0.001 { 1. } else { 0. }
}

/// Keeps the grid with the window's scale and zoom; what's been laid out on another is laid out again.
pub(crate) fn follow(window: &Window, cx: &App) {
    let grid = grid(window.scale_factor(), crate::zoom::percent());
    if GRID.swap(grid.to_bits(), Relaxed) != grid.to_bits() {
        // Adding no font clears GPUI's line caches, which is all that's wanted of it.
        cx.text_system().add_fonts(Vec::new()).ok();
    }
}

/// GPUI's Linux rasterizer takes a glyph's subpixel offset, a quarter of a device pixel, and divides it by the scale again:
/// at 120% a glyph three quarters along was drawn five eighths along. Asked for at its size in device pixels and a scale of 1,
/// which draws the same glyph, it's drawn where it was placed. macOS', Windows' and the web's rasterizers scale it right.
fn in_device_pixels(params: &RenderGlyphParams) -> Cow<'_, RenderGlyphParams> {
    if cfg!(target_os = "linux") && params.scale_factor != 1. {
        Cow::Owned(RenderGlyphParams {
            font_size: params.font_size * params.scale_factor,
            scale_factor: 1.,
            ..params.clone()
        })
    } else {
        Cow::Borrowed(params)
    }
}

pub(crate) struct Whole(pub(crate) Arc<dyn PlatformTextSystem>, pub(crate) RwLock<HashMap<FontId, f32>>);

impl Whole {
    pub(crate) fn new(inner: Arc<dyn PlatformTextSystem>) -> Self {
        Self(inner, RwLock::default())
    }
}

impl PlatformTextSystem for Whole {
    fn add_fonts(&self, fonts: Vec<Cow<'static, [u8]>>) -> Result<()> {
        self.0.add_fonts(fonts)
    }
    fn set_missing_glyph_sink(&self, sink: Option<Arc<dyn MissingGlyphSink>>) {
        self.0.set_missing_glyph_sink(sink)
    }
    fn all_font_names(&self) -> Vec<String> {
        self.0.all_font_names()
    }
    fn font_id(&self, descriptor: &Font) -> Result<FontId> {
        let id = match self.0.font_id(descriptor) {
            Ok(id) => id,
            Err(e) => {
                let with = |family: &str| Font { family: family.to_string().into(), ..descriptor.clone() };
                let Some(bundled) = last_resort(&descriptor.family, |f| self.0.font_id(&with(f)).is_ok()) else {
                    return Err(e);
                };
                static SAID: std::sync::Once = std::sync::Once::new();
                SAID.call_once(|| {
                    eprintln!(
                        "None of the UI's fonts is installed ({}): the text is in {bundled}, which GitVolt bundles",
                        GPUI_FALLBACKS.join(", ")
                    )
                });
                self.0.font_id(&with(bundled))?
            }
        };
        if let Some((_, em)) = descriptor.features.tag_value_list().iter().find(|(tag, _)| tag == LETTER_SPACING)
            && let Ok(mut spaced) = self.1.write()
        {
            spaced.insert(id, *em as f32 / 1000.);
        }
        Ok(id)
    }
    fn prewarm_fonts(&self, font_ids: &[FontId]) {
        self.0.prewarm_fonts(font_ids)
    }
    fn font_metrics(&self, font_id: FontId) -> FontMetrics {
        self.0.font_metrics(font_id)
    }
    fn typographic_bounds(&self, font_id: FontId, glyph_id: GlyphId) -> Result<Bounds<f32>> {
        self.0.typographic_bounds(font_id, glyph_id)
    }
    fn advance(&self, font_id: FontId, glyph_id: GlyphId) -> Result<Size<f32>> {
        self.0.advance(font_id, glyph_id)
    }
    fn glyph_for_char(&self, font_id: FontId, ch: char) -> Option<GlyphId> {
        self.0.glyph_for_char(font_id, ch)
    }
    fn glyph_raster_bounds(&self, params: &RenderGlyphParams) -> Result<Bounds<DevicePixels>> {
        self.0.glyph_raster_bounds(&in_device_pixels(params))
    }
    fn rasterize_glyph(
        &self,
        params: &RenderGlyphParams,
        raster_bounds: Bounds<DevicePixels>,
    ) -> Result<(Size<DevicePixels>, Vec<u8>)> {
        self.0.rasterize_glyph(&in_device_pixels(params), raster_bounds)
    }
    fn layout_line(&self, text: &str, font_size: Pixels, runs: &[FontRun]) -> LineLayout {
        let mut layout = self.0.layout_line(text, font_size, runs);
        let spaced = self.1.read().ok();
        let spacing =
            |font: FontId| spaced.as_ref().and_then(|s| s.get(&font).copied()).unwrap_or(0.) * font_size.as_f32();
        let own = |font: FontId, glyph: GlyphId| {
            let per_em = self.0.font_metrics(font).units_per_em as f32;
            self.0.advance(font, glyph).map_or(0., |a| a.width / per_em * font_size.as_f32())
        };
        let grid = f32::from_bits(GRID.load(Relaxed));
        round_advances(&mut layout, grid, own, spacing);
        layout.width = px(below_the_grid(layout.width.as_f32()));
        // Chromium rounds a font's ascent and descent too: a line's baseline falls where theirs half-leading puts it.
        if grid > 0. {
            layout.ascent = px((layout.ascent.as_f32() * grid).round() / grid);
            layout.descent = px((layout.descent.as_f32() * grid).round() / grid);
        }
        layout
    }
    fn recommended_rendering_mode(&self, font_id: FontId, font_size: Pixels) -> TextRenderingMode {
        self.0.recommended_rendering_mode(font_id, font_size)
    }
    fn glyph_dilation_for_color(&self, color: Hsla) -> u8 {
        self.0.glyph_dilation_for_color(color)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    fn line(xs: &[f32], width: f32) -> LineLayout {
        let glyphs = xs
            .iter()
            .enumerate()
            .map(|(i, x)| ShapedGlyph {
                id: GlyphId(i as u32),
                position: point(px(*x), px(0.)),
                index: i,
                is_emoji: false,
            })
            .collect();
        LineLayout {
            font_size: px(13.),
            width: px(width),
            ascent: px(0.),
            descent: px(0.),
            runs: vec![ShapedRun { font_id: FontId(0), glyphs }],
            len: xs.len(),
        }
    }

    fn xs(l: &LineLayout) -> Vec<f32> {
        l.runs.iter().flat_map(|r| r.glyphs.iter().map(|g| g.position.x.as_f32())).collect()
    }

    #[test]
    fn each_advance_rounds_on_its_own() {
        let mut l = line(&[0., 7.29, 14.58, 21.87], 29.16);
        round_advances(&mut l, 1., |_, _| 7.29, |_| 0.);
        assert_eq!(xs(&l), [0., 7., 14., 21.]);
        assert_eq!(l.width.as_f32(), 28.);
    }

    #[test]
    fn kerning_adds_to_the_rounded_advance() {
        // Noto Sans's `r.` at 13 px: 5.37 with a kerning of -1.7, then 3.48: 3, then 3; rounding the sum would say 4.
        let mut l = line(&[0., 3.67], 7.15);
        round_advances(&mut l, 1., |_, g| if g.0 == 0 { 5.37 } else { 3.48 }, |_| 0.);
        assert_eq!(xs(&l), [0., 3.]);
        assert_eq!(l.width.as_f32(), 6.);
    }

    #[test]
    fn whole_pixels_only_at_a_scale_of_1_with_no_zoom() {
        assert_eq!(grid(1., 100), 1.);
        // A display at 120% or 125%, a zoom of 120% on a display at 100% (the window's scale is the zoom's), both.
        assert_eq!(grid(1.2, 100), 0.);
        assert_eq!(grid(1.25, 100), 0.);
        assert_eq!(grid(1.2, 120), 0.);
        assert_eq!(grid(1.44, 120), 0.);
        // A display at 125% zoomed to 80% is a scale of 1, but Chromium's display is still at 125%.
        assert_eq!(grid(1., 80), 0.);
    }

    #[test]
    fn a_glyph_is_rasterized_at_its_device_size_and_offset() {
        let params = RenderGlyphParams {
            font_id: FontId(0),
            glyph_id: GlyphId(1),
            font_size: px(10.),
            subpixel_variant: point(3, 0),
            scale_factor: 1.2,
            is_emoji: false,
            subpixel_rendering: true,
            dilation: 0,
        };
        let drawn = in_device_pixels(&params);
        if cfg!(target_os = "linux") {
            // 12 device pixels at a scale of 1: the variant's three quarters of a pixel isn't divided by 1.2 again.
            assert_eq!((drawn.font_size, drawn.scale_factor), (px(12.), 1.));
            assert_eq!(drawn.subpixel_variant, params.subpixel_variant);
        } else {
            assert_eq!(*drawn, params);
        }
        let at_1 = RenderGlyphParams { scale_factor: 1., ..params };
        assert!(matches!(in_device_pixels(&at_1), Cow::Borrowed(_)));
    }

    #[test]
    fn no_grid_leaves_the_line_alone() {
        let mut l = line(&[0., 7.29], 14.5);
        round_advances(&mut l, 0., |_, _| 7.29, |_| 0.);
        assert_eq!(xs(&l), [0., 7.29]);
        assert_eq!(l.width.as_f32(), 14.5);
    }

    #[test]
    fn letter_spacing_adds_to_each_and_a_glyph_stays_on_a_whole_pixel() {
        let mut l = line(&[0., 7.29, 14.58], 21.87);
        round_advances(&mut l, 1., |_, _| 7.29, |_| 0.4);
        assert_eq!(xs(&l), [0., 7., 15.]);
        assert!((l.width.as_f32() - 22.2).abs() < 0.001);
    }

    #[test]
    fn a_width_survives_the_round_trip_through_the_device_grid() {
        // What GPUI's layout does with a text's measured width: up to a whole logical pixel (`TextLayout`), up to a device
        // pixel (`ceil_to_device_pixel`), and back to logical pixels as the width the text gets.
        for zoom in [1., 1.1, 1.2, 1.25, 1.5, 1.75, 2.] {
            for device in 1..4000 {
                let width = below_the_grid(device as f32 / zoom);
                let given = (width.ceil() * zoom).ceil() / zoom;
                assert!(given >= width, "{device} device px at {zoom}: {given} < {width}");
            }
        }
    }

    #[test]
    fn the_bundled_font_stands_in_for_the_last_fallback_only_when_none_is_installed() {
        assert_eq!(last_resort("Arial", |_| false), Some("JetBrains Mono"));
        assert_eq!(last_resort("Arial", |f| f == "Ubuntu"), None);
        assert_eq!(last_resort("Ubuntu", |_| false), None);
        assert_eq!(last_resort("Some Font", |_| false), None);
    }

    /// A text system with no fonts but the bundled one: GPUI panicked resolving any family.
    #[cfg(target_os = "linux")]
    #[test]
    fn no_installed_fonts_resolve_to_the_bundled_one() {
        let cosmic = Arc::new(gpui_wgpu::CosmicTextSystem::new_without_system_fonts("IBM Plex Sans"));
        let text = TextSystem::new(Arc::new(Whole::new(cosmic)));
        text.add_fonts(vec![Cow::Borrowed(include_bytes!("../assets/fonts/JetBrainsMono-Latin-400.ttf"))]).unwrap();
        let bundled = text.resolve_font(&font(crate::diff::view::FONT));
        assert_eq!(text.resolve_font(&font("Ubuntu")), bundled);
        assert_eq!(text.resolve_font(&font(".SystemUIFont")), bundled);
        assert_eq!(text.resolve_font(&font("Arial").bold()), text.resolve_font(&font(crate::diff::view::FONT).bold()));
    }

    #[test]
    fn an_empty_line_stays_empty() {
        let mut l = line(&[], 0.);
        round_advances(&mut l, 1., |_, _| 0., |_| 0.);
        assert_eq!(l.width.as_f32(), 0.);
    }
}
