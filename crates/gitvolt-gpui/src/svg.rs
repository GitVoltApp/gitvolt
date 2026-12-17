//! A repository's SVGs (the diff, File View, Markdown images, a font's samples, Mermaid's output), drawn by resvg with
//! nothing outside the document: an `<image>` or `<feImage>` may only be a `data:` URI, as a browser draws an SVG in an
//! `<img>`, the web UI's. GPUI's `SvgRenderer` read a file path from disk (on Windows a `\\host\share` path reached
//! that host) until zed-industries/gpui#571; its `svg()` element still draws the app's own icons.

use gpui::{RenderImage, SMOOTH_SVG_SCALE_FACTOR};
use smallvec::SmallVec;
use std::sync::{Arc, LazyLock};

/// GPUI's cap on a picture's side, against a texture too large for the GPU.
const MAX_SIDE: f32 = 8192.;

static OPTIONS: LazyLock<usvg::Options<'static>> = LazyLock::new(|| {
    static SYSTEM_FONTS: LazyLock<Arc<usvg::fontdb::Database>> = LazyLock::new(|| {
        let mut db = usvg::fontdb::Database::new();
        db.load_system_fonts();
        Arc::new(db)
    });
    let default_font = usvg::FontResolver::default_font_selector();
    usvg::Options {
        image_href_resolver: usvg::ImageHrefResolver {
            // A nested SVG in a `data:` URI is held to the same: usvg drops its string hrefs.
            resolve_data: usvg::ImageHrefResolver::default_data_resolver(),
            resolve_string: Box::new(|_, _| None),
        },
        // As GPUI's: the system's fonts, loaded on the first text, and sans-serif for a family that isn't there.
        font_resolver: usvg::FontResolver {
            select_font: Box::new(move |font, db| {
                if db.is_empty() {
                    *db = SYSTEM_FONTS.clone();
                }
                default_font(font, db).or_else(|| {
                    let sans =
                        usvg::fontdb::Query { families: &[usvg::fontdb::Family::SansSerif], ..Default::default() };
                    db.query(&sans).or_else(|| db.faces().next().map(|f| f.id))
                })
            }),
            select_fallback: usvg::FontResolver::default_fallback_selector(),
        },
        ..Default::default()
    }
});

/// Draws untrusted SVGs. A value, so the views that took GPUI's renderer take this one the same way.
#[derive(Clone, Copy, Default)]
pub(crate) struct Svg;

impl Svg {
    /// As GPUI's `render_single_frame`: drawn at twice `scale`, for smoothness, inside a border (`crate::bordered`). The
    /// views paint it in bounds of their own, so GPUI's scale factor (private to it) stays 1.
    pub(crate) fn render(self, bytes: &[u8], scale: f32) -> Result<Arc<RenderImage>, usvg::Error> {
        let tree = usvg::Tree::from_data(bytes, &OPTIONS)?;
        let size = tree.size();
        let scale = scale * SMOOTH_SVG_SCALE_FACTOR;
        let (w, h) = (size.width() * scale, size.height() * scale);
        let fit = ((MAX_SIDE - 2.) / w).min((MAX_SIDE - 2.) / h).min(1.);
        let (w, h) = (w * fit, h * fit);
        let (pw, ph) = (w as u32, h as u32);
        if pw == 0 || ph == 0 {
            return Err(usvg::Error::InvalidSize);
        }
        // Drawn inside its border, which is then its edge's pixels whatever the drawing spilt there.
        let mut pixmap = resvg::tiny_skia::Pixmap::new(pw + 2, ph + 2).ok_or(usvg::Error::InvalidSize)?;
        let transform =
            resvg::tiny_skia::Transform::from_scale(w / size.width(), h / size.height()).post_translate(1., 1.);
        resvg::render(&tree, transform, &mut pixmap.as_mut());
        let mut buffer = image::RgbaImage::from_raw(pw + 2, ph + 2, pixmap.take()).ok_or(usvg::Error::InvalidSize)?;
        crate::bordered::fill_border(&mut buffer, pw as usize, ph as usize);
        for pixel in buffer.as_chunks_mut::<4>().0 {
            gpui::swap_rgba_pa_to_bgra(pixel);
        }
        Ok(Arc::new(RenderImage::new(SmallVec::from_const([image::Frame::new(buffer)]))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;

    /// A 1×1 opaque red PNG.
    fn red_png() -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(1, 1, image::Rgba([255, 0, 0, 255]))
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    fn with_image(href: &str) -> String {
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="8" height="8"><image width="8" height="8" xlink:href="{href}"/><image width="8" height="8" href="{href}"/></svg>"#
        )
    }

    /// The red channel of the centre pixel (BGRA).
    fn centre_red(image: &RenderImage) -> u8 {
        let bytes = image.as_bytes(0).unwrap();
        let w = image.size(0).width.0 as usize;
        let h = image.size(0).height.0 as usize;
        bytes[(h / 2 * w + w / 2) * 4 + 2]
    }

    /// A red pixel on disk, as a file an SVG could name.
    fn pixel_file(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("gitvolt-svg-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("pixel.png");
        std::fs::write(&file, red_png()).unwrap();
        file
    }

    #[test]
    fn an_image_outside_the_document_is_never_read() {
        let file = pixel_file("outside").to_str().unwrap().to_string();
        // GPUI's own renderer read the file, the case this module was made for, until it stopped resolving an `href`
        // that isn't a `data:` URI (zed-industries/gpui#571).
        let text = Arc::new(gpui::TextSystem::new(Arc::new(gpui::NoopTextSystem::new())));
        let gpui = gpui::SvgRenderer::new(Arc::new(()), text);
        assert_eq!(centre_red(&gpui.render_single_frame(with_image(&file).as_bytes(), 1.).unwrap()), 0);
        let relative = std::path::Path::new(&file).file_name().unwrap().to_str().unwrap().to_string();
        for href in [
            file.clone(),
            format!("file://{file}"),
            relative,
            "http://images.example.test/pixel.png".to_string(),
            r"\\fileserver.example.test\share\pixel.png".to_string(),
            "//fileserver.example.test/share/pixel.png".to_string(),
        ] {
            let image = Svg.render(with_image(&href).as_bytes(), 1.).unwrap();
            assert_eq!(centre_red(&image), 0, "{href} was drawn");
        }
    }

    #[test]
    fn a_data_uri_image_is_drawn() {
        let b64 = base64::engine::general_purpose::STANDARD.encode(red_png());
        let image = Svg.render(with_image(&format!("data:image/png;base64,{b64}")).as_bytes(), 1.).unwrap();
        assert_eq!(centre_red(&image), 255);
        assert_eq!(crate::bordered::picture_size(&image), (16, 16), "drawn at twice its size, inside its border");
    }

    #[test]
    fn a_nested_svg_reads_no_file_either() {
        let inner = with_image(pixel_file("nested").to_str().unwrap());
        let b64 = base64::engine::general_purpose::STANDARD.encode(inner);
        let image = Svg.render(with_image(&format!("data:image/svg+xml;base64,{b64}")).as_bytes(), 1.).unwrap();
        assert_eq!(centre_red(&image), 0);
    }
}
