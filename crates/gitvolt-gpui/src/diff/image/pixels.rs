//! Each side decoded off the UI thread, and the pixels made from them: Difference's image and a crisp copy for zooming in.

use super::MAX_TEXTURE;
use super::geometry::Rect;
use crate::bordered;
use base64::Engine;
use gpui::*;
use serde_json::Value;
use std::sync::Arc;

/// A decoded side.
pub(crate) struct Decoded {
    /// Inside its border (`crate::bordered`).
    pub(crate) image: Arc<RenderImage>,
    /// Its own size, the frame's and the zoom's, whatever the size of the copy held.
    pub(crate) w: f32,
    pub(crate) h: f32,
}

/// A side of the file.
pub(crate) enum Side {
    None,
    Failed { size: u64 },
    Image { decoded: Arc<Decoded>, size: u64 },
}

impl Side {
    pub(super) fn dim(&self) -> Option<(f32, f32)> {
        match self {
            Side::Image { decoded, .. } => Some((decoded.w, decoded.h)),
            _ => None,
        }
    }

    pub(super) fn decoded(&self) -> Option<&Arc<Decoded>> {
        match self {
            Side::Image { decoded, .. } => Some(decoded),
            _ => None,
        }
    }

    pub(super) fn size(&self) -> Option<u64> {
        match self {
            Side::None => None,
            Side::Failed { size } | Side::Image { size, .. } => Some(*size),
        }
    }

    pub(super) fn exists(&self) -> bool {
        !matches!(self, Side::None)
    }

    pub(super) fn dims(&self) -> String {
        self.dim().map_or("?".into(), |(w, h)| format!("{}×{}", w.round() as u32, h.round() as u32))
    }

    pub(super) fn failed(&self) -> bool {
        matches!(self, Side::Failed { .. })
    }
}

pub(crate) fn render_image(mut rgba: image::RgbaImage) -> RenderImage {
    // RenderImage is BGRA.
    for px in rgba.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    RenderImage::new(vec![image::Frame::new(rgba)])
}

/// A raster image in base64 (a `data:` URL's, a forge's), decoded.
pub(crate) fn decode_raster_base64(base64_text: &str) -> Option<Decoded> {
    decode_raster(&base64::engine::general_purpose::STANDARD.decode(base64_text).ok()?)
}

/// A raster image's bytes, decoded.
pub(crate) fn decode_raster(bytes: &[u8]) -> Option<Decoded> {
    let decoded = image::load_from_memory(bytes).ok()?;
    let (w, h) = (decoded.width(), decoded.height());
    let rgba = if w.max(h) > MAX_TEXTURE {
        decoded.thumbnail(MAX_TEXTURE, MAX_TEXTURE).into_rgba8()
    } else {
        decoded.into_rgba8()
    };
    Some(Decoded { image: Arc::new(bordered::from_rgba(&rgba)), w: w as f32, h: h as f32 })
}

/// One side of a read: its raw bytes for a raster image, its text for an SVG.
pub(crate) fn decode_side(v: &Value, bytes: Option<&[u8]>, svg: &crate::svg::Svg) -> Side {
    if !v.is_object() {
        return Side::None;
    }
    let size = v["size"].as_u64().unwrap_or(0);
    let decoded = if let Some(b) = bytes {
        decode_raster(b)
    } else if let Some(text) = v["text"].as_str() {
        svg.render(text.as_bytes(), 1.).ok().map(|image| {
            let (w, h) = bordered::picture_size(&image);
            // It's rendered larger, to stay smooth: its own size is the file's.
            Decoded { w: w as f32 / SMOOTH_SVG_SCALE_FACTOR, h: h as f32 / SMOOTH_SVG_SCALE_FACTOR, image }
        })
    } else {
        None
    };
    match decoded {
        Some(d) => Side::Image { decoded: Arc::new(d), size },
        None => Side::Failed { size },
    }
}

/// |a − b| on black, brightened by `amplify`, opaque: the canvas `difference` blend's result. The old
/// side at `rect` (Match sizes) or its own size, smoothed so a scale doesn't alias into differences
/// that aren't there. Channels stay in the images' own order; it's inside its border too.
pub(super) fn difference(
    old: &Decoded,
    new: &Decoded,
    w: f32,
    h: f32,
    rect: Option<Rect>,
    amplify: u32,
) -> Option<RenderImage> {
    let (cw, ch) = ((w.max(1.) as u32).min(MAX_TEXTURE), (h.max(1.) as u32).min(MAX_TEXTURE));
    let scale = (cw as f32 / w.max(1.)).min(ch as f32 / h.max(1.));
    let place = |img: image::RgbaImage, tw: f32, th: f32| -> image::RgbaImage {
        let (tw, th) = (((tw * scale).round() as u32).max(1), ((th * scale).round() as u32).max(1));
        if img.dimensions() == (tw, th) {
            img
        } else {
            image::imageops::resize(&img, tw, th, image::imageops::FilterType::CatmullRom)
        }
    };
    let rect = rect.unwrap_or(Rect { x: 0., y: 0., w: old.w, h: old.h });
    let a = place(bordered::picture(&old.image)?, rect.w, rect.h);
    let b = place(bordered::picture(&new.image)?, new.w, new.h);
    let (ax, ay) = ((rect.x * scale).round() as u32, (rect.y * scale).round() as u32);
    let mut out = vec![0u8; ((cw + 2) * (ch + 2) * 4) as usize];
    for y in 0..ch {
        for x in 0..cw {
            let mut c = [0f32; 3];
            if let Some(p) = x.checked_sub(ax).zip(y.checked_sub(ay)).and_then(|(ix, iy)| a.get_pixel_checked(ix, iy)) {
                let alpha = f32::from(p[3]) / 255.;
                for (i, v) in c.iter_mut().enumerate() {
                    *v = f32::from(p[i]) * alpha;
                }
            }
            if let Some(p) = b.get_pixel_checked(x, y) {
                let alpha = f32::from(p[3]) / 255.;
                for (i, v) in c.iter_mut().enumerate() {
                    *v = (1. - alpha) * *v + alpha * (*v - f32::from(p[i])).abs();
                }
            }
            let at = (((y + 1) * (cw + 2) + x + 1) * 4) as usize;
            for i in 0..3 {
                out[at + i] = (c[i] * amplify as f32).min(255.) as u8;
            }
            out[at + 3] = 255;
        }
    }
    bordered::fill_border(&mut out, cw as usize, ch as usize);
    let buffer = image::RgbaImage::from_raw(cw + 2, ch + 2, out)?;
    Some(RenderImage::new(vec![image::Frame::new(buffer)]))
}

/// The side's pixels `factor` times as big, each one square, inside a border as the side's: the shader only samples
/// linearly, and a zoomed image's pixels stay crisp as in the web UI (`image-rendering: pixelated`).
pub(super) fn crisp(image: &RenderImage, factor: u32) -> Option<RenderImage> {
    let (w, h) = bordered::picture_size(image);
    let (w, h, f) = (w as usize, h as usize, factor as usize);
    let from = image.as_bytes(0)?;
    let (cw, ch) = (w * f, h * f);
    let stride = (cw + 2) * 4;
    let mut out = vec![0u8; stride * (ch + 2)];
    for (y, row) in from.chunks_exact((w + 2) * 4).skip(1).take(h).enumerate() {
        let first = (y * f + 1) * stride;
        for (x, p) in row[4..4 + w * 4].as_chunks::<4>().0.iter().enumerate() {
            for k in 0..f {
                out[first + (1 + x * f + k) * 4..][..4].copy_from_slice(p);
            }
        }
        for k in 1..f {
            out.copy_within(first..first + stride, first + k * stride);
        }
    }
    bordered::fill_border(&mut out, cw, ch);
    let buffer = image::RgbaImage::from_raw(cw as u32 + 2, ch as u32 + 2, out)?;
    Some(RenderImage::new(vec![image::Frame::new(buffer)]))
}

/// The copy `crisp` makes for a scale, if there's to be one: a big image's would be too large.
pub(super) fn crisp_factor(scale: f32, w: u32, h: u32) -> Option<u32> {
    let f = scale.ceil() as u32;
    (scale > 1. && w.max(h) * f <= MAX_TEXTURE).then_some(f)
}
