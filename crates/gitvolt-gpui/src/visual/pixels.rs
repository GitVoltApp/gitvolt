//! The pixel tier (`just visual`, CONTRIBUTING.md): what scene checks can't see, in pixels. Key screens drawn by the
//! wgpu renderer GPUI's Linux app ships, headless, on lavapipe in a pinned container, at 125 % with the bundled fonts only,
//! each compared with a region golden under `tests/goldens`; and pixel probes, tiny scenes checked exactly. Linux only,
//! and ignored by `just test`: the renderer's output is only reproducible in that container.

use super::Icons;
use gpui::{PlatformHeadlessRenderer, TestAppContext, VisualTestContext};
use image::{Rgba, RgbaImage};
use std::path::PathBuf;
use std::sync::Arc;

/// The scale the goldens are drawn at: a fractional one, where rounding bugs show.
pub(crate) const SCALE: f32 = 1.25;
/// How far a channel may stray from the golden, and how many pixels may stray further: lavapipe is deterministic with
/// one thread, but a Mesa or font rasterizer bump can move an antialiased edge by a step.
const TOLERANCE: u8 = 2;
const STRAYS: usize = 8;

/// Runs `test` in a test app that draws as the app does: the bundled fonts only (no system font is read, so a machine's
/// fonts change nothing), the UI's text in the bundled UI font and code in the editor font, the app's icons, and frames
/// rendered by wgpu, `cx`'s scheduler.
pub(crate) fn with_renderer(cx: &TestAppContext, test: impl FnOnce(&mut TestAppContext)) {
    let cosmic = Arc::new(gpui_renderer_wgpu::CosmicTextSystem::new_without_system_fonts(crate::glyphs::UI_FONT));
    let text = Arc::new(crate::glyphs::Whole::new(cosmic));
    gpui::PlatformTextSystem::add_fonts(&*text, crate::glyphs::bundled_fonts()).expect("the bundled fonts");
    // The test app's UI font (`app::tests`), as a desktop's that isn't installed here: the bundled one draws, as in the app.
    crate::glyphs::set_ui_family("Noto Sans".into());
    let renderer = || {
        let r = gpui_renderer_wgpu::WgpuHeadlessRenderer::new()?;
        Ok(Some(Box::new(r) as Box<dyn PlatformHeadlessRenderer>))
    };
    let mut app = TestAppContext::build_with_assets(
        cx.dispatcher.clone(),
        None,
        text,
        Arc::new(Icons::default()),
        Some(Box::new(renderer)),
    );
    test(&mut app);
    app.run_until_parked();
    app.quit();
    app.run_until_parked();
}

/// The window at [`SCALE`], drawn again.
pub(crate) fn at_scale(cx: &mut VisualTestContext) {
    cx.simulate_scale_factor_change(SCALE);
    cx.run_until_parked();
}

/// The last frame, rendered.
pub(crate) fn shot(cx: &mut VisualTestContext) -> RgbaImage {
    let image = cx.update(|window, _| window.render_to_image()).expect("a frame rendered");
    let size = image.size();
    RgbaImage::from_raw_bgra(size.width.into(), size.height.into(), image.into_bytes()).expect("four bytes a pixel")
}

/// A region of `shot` in logical pixels (`x, y, w, h`), in device pixels at [`SCALE`].
pub(crate) fn region(shot: &RgbaImage, (x, y, w, h): (f32, f32, f32, f32)) -> RgbaImage {
    let d = |v: f32| (v * SCALE).round() as u32;
    let (x, y) = (d(x), d(y));
    let (w, h) = (d(w).min(shot.width() - x), d(h).min(shot.height() - y));
    image::imageops::crop_imm(shot, x, y, w, h).to_image()
}

fn manifest(path: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(path)
}

/// That `got` is the golden `name` (`tests/goldens/<name>.png`) within the tolerance. `GITVOLT_UPDATE_GOLDENS=1`
/// writes it instead. A mismatch writes a page with the golden, what was drawn and where they differ side by side, and
/// fails with its `file://` path.
#[track_caller]
pub(crate) fn assert_golden(name: &str, got: &RgbaImage) {
    let path = manifest(&format!("tests/goldens/{name}.png"));
    if std::env::var_os("GITVOLT_UPDATE_GOLDENS").is_some_and(|v| v == "1") {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        got.save(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        return;
    }
    let want = image::open(&path)
        .unwrap_or_else(|e| {
            panic!("{name}: no golden at {} ({e}): GITVOLT_UPDATE_GOLDENS=1 just visual", path.display())
        })
        .to_rgba8();
    let Some(diff) = differ(&want, got) else { return };
    let dir = manifest("../../target/visual-report");
    std::fs::create_dir_all(&dir).unwrap();
    let file = |what: &str| dir.join(format!("{name}-{what}.png"));
    want.save(file("golden")).unwrap();
    got.save(file("drawn")).unwrap();
    diff.image.save(file("diff")).unwrap();
    let page = dir.join(format!("{name}.html"));
    let img = |what: &str| format!("<figure><img src=\"{name}-{what}.png\"><figcaption>{what}</figcaption></figure>");
    std::fs::write(
        &page,
        format!(
            "<!DOCTYPE html><meta charset=utf-8><title>{name}</title><style>body{{background:#222;color:#ddd;font:14px \
             sans-serif}}div{{display:flex;gap:12px;align-items:flex-start}}img{{image-rendering:pixelated}}</style>\
             <h1>{name}</h1><p>{}</p><div>{}{}{}</div>",
            diff.summary,
            img("golden"),
            img("drawn"),
            img("diff")
        ),
    )
    .unwrap();
    let page = std::fs::canonicalize(&page).unwrap_or(page);
    panic!("{name}: {}; see file://{}", diff.summary, page.display());
}

struct Diff {
    summary: String,
    /// What was drawn, faded, with the pixels that differ in magenta.
    image: RgbaImage,
}

/// `None` when `got` is `want`, give or take [`TOLERANCE`] per channel on all but [`STRAYS`] pixels.
fn differ(want: &RgbaImage, got: &RgbaImage) -> Option<Diff> {
    if want.dimensions() != got.dimensions() {
        let summary = format!("drawn {:?}, the golden {:?}", got.dimensions(), want.dimensions());
        return Some(Diff { summary, image: got.clone() });
    }
    let mut image = RgbaImage::new(got.width(), got.height());
    let (mut strays, mut worst) = (0, 0);
    for ((a, b), out) in want.pixels().zip(got.pixels()).zip(image.pixels_mut()) {
        let d = a.0.iter().zip(b.0).map(|(x, y)| x.abs_diff(y)).max().unwrap_or(0);
        worst = worst.max(d);
        *out = if d > TOLERANCE {
            strays += 1;
            Rgba([255, 0, 255, 255])
        } else {
            Rgba([b.0[0] / 3, b.0[1] / 3, b.0[2] / 3, 255])
        };
    }
    (strays > STRAYS).then(|| Diff {
        summary: format!("{strays} pixels differ by more than {TOLERANCE} (at most {worst}), {STRAYS} may"),
        image,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Bounds, Corners, RenderImage, point, px, size};
    use std::prelude::v1::test;

    #[test]
    fn a_golden_matches_within_the_tolerance_and_a_few_strays() {
        let want = RgbaImage::from_pixel(10, 10, Rgba([100, 100, 100, 255]));
        let mut got = want.clone();
        got.put_pixel(0, 0, Rgba([102, 98, 100, 255]));
        assert!(differ(&want, &got).is_none(), "within the tolerance");
        for i in 0..STRAYS as u32 {
            got.put_pixel(i, 5, Rgba([200, 100, 100, 255]));
        }
        assert!(differ(&want, &got).is_none(), "a few strays");
        got.put_pixel(9, 9, Rgba([200, 100, 100, 255]));
        let d = differ(&want, &got).expect("one more");
        assert!(d.summary.starts_with(&format!("{} pixels", STRAYS + 1)), "{}", d.summary);
        assert_eq!(*d.image.get_pixel(9, 9), Rgba([255, 0, 255, 255]));
        assert!(differ(&want, &RgbaImage::new(10, 9)).is_some(), "another size");
    }

    /// A solid `w`×`h` picture of `colour`, in the texture's BGRA.
    fn solid(w: u32, h: u32, colour: [u8; 3], bordered: bool) -> Arc<RenderImage> {
        let rgba = RgbaImage::from_pixel(w, h, Rgba([colour[0], colour[1], colour[2], 255]));
        Arc::new(if bordered {
            crate::bordered::from_rgba(&rgba)
        } else {
            let mut bgra = rgba;
            bgra.pixels_mut().for_each(|p| p.0.swap(0, 2));
            RenderImage::new(vec![image::Frame::new(bgra)])
        })
    }

    /// How many pixels of `shot` in the device rectangle of logical `b` aren't `colour`, give or take `slack`.
    fn foreign(shot: &RgbaImage, b: Bounds<gpui::Pixels>, colour: [u8; 3], slack: u8) -> usize {
        let d = |v: f32| (v * SCALE).round() as u32;
        let (l, t) = (d(b.origin.x.as_f32()), d(b.origin.y.as_f32()));
        let (r, bt) = (d((b.origin.x + b.size.width).as_f32()), d((b.origin.y + b.size.height).as_f32()));
        let mut n = 0;
        for y in t..bt {
            for x in l..r {
                let p = shot.get_pixel(x, y).0;
                if (0..3).any(|c| p[c].abs_diff(colour[c]) > slack) {
                    n += 1;
                }
            }
        }
        n
    }

    /// d174b4f2, 05b7de9f: a picture drawn larger than its pixels, at 125 %, packed in the atlas next to another of
    /// another colour, keeps its colour to its edge when it's held in a border of its own edge pixels. Without the
    /// border its edge blended with the atlas's next picture or empty space, until gpui#370.
    #[gpui::test]
    #[ignore = "pixels: just visual"]
    fn probe_a_bordered_picture_drawn_larger_has_no_foreign_colour_at_its_edge(cx: &mut TestAppContext) {
        with_renderer(cx, |cx| {
            let (red, green) = ([220, 30, 30], [30, 200, 60]);
            let pictures =
                [solid(6, 6, red, true), solid(6, 6, green, true), solid(6, 6, red, false), solid(6, 6, green, false)];
            let at = |i: usize| Bounds::new(point(px(10. + 60. * i as f32), px(10.)), size(px(45.), px(45.)));
            let painted = pictures.clone();
            let (mut vcx, _) = super::super::painted(cx, move |_, window, _| {
                for (i, p) in painted.iter().enumerate() {
                    if i < 2 {
                        crate::bordered::paint(window, at(i), at(i), p.clone());
                    } else {
                        window.paint_image(at(i), at(i), Corners::default(), p.clone(), 0, false).ok();
                    }
                }
            });
            at_scale(&mut vcx);
            let shot = shot(&mut vcx);
            assert_eq!(foreign(&shot, at(0), red, 2), 0, "the bordered red picture, edge to edge");
            assert_eq!(foreign(&shot, at(1), green, 2), 0, "the bordered green one");
            // Since gpui#370 GPUI samples an image only inside its atlas tile: unbordered pictures keep theirs too, so
            // the border is no longer what holds the edge.
            assert_eq!(
                foreign(&shot, at(2), red, 2) + foreign(&shot, at(3), green, 2),
                0,
                "unbordered pictures, edge to edge"
            );
        });
    }
}
