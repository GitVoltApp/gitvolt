//! Pictures that keep their edges when drawn larger than they are. GPUI packs images in its atlas with no gap and samples
//! them linearly: a picture drawn larger than its pixels blends its outermost ones with whatever's next to it there,
//! another image or nothing, a thin line along its edge. So a picture is held with a pixel's border of its own edge
//! pixels round it, `w + 2` by `h + 2`, and painted with that border just outside its box, clipped off (`paint`): its
//! edge blends with itself. Its size is the picture's (`picture_size`); its pixels without the border, `picture`.

use gpui::*;
use std::sync::Arc;

/// Sets the border of `px`, `w + 2` by `h + 2` pixels of 4 bytes with the picture inside, from the picture's edges.
pub(crate) fn fill_border(px: &mut [u8], w: usize, h: usize) {
    let row = (w + 2) * 4;
    for r in px.chunks_exact_mut(row).skip(1).take(h) {
        r.copy_within(4..8, 0);
        r.copy_within(w * 4..(w + 1) * 4, (w + 1) * 4);
    }
    px.copy_within(row..2 * row, 0);
    px.copy_within(h * row..(h + 1) * row, (h + 1) * row);
}

/// `pixels`, `w`×`h` of 4 bytes in rows, inside their border.
fn with_border(pixels: &[u8], w: u32, h: u32) -> Vec<u8> {
    let (w, h) = (w as usize, h as usize);
    let row = (w + 2) * 4;
    let mut out = vec![0u8; row * (h + 2)];
    for (from, to) in pixels.chunks_exact(w * 4).zip(out.chunks_exact_mut(row).skip(1)) {
        to[4..4 + w * 4].copy_from_slice(from);
    }
    fill_border(&mut out, w, h);
    out
}

/// A picture already in the texture's BGRA, inside its border.
pub(crate) fn from_bgra(bgra: &image::RgbaImage) -> RenderImage {
    let (w, h) = bgra.dimensions();
    let buffer = image::RgbaImage::from_raw(w + 2, h + 2, with_border(bgra.as_raw(), w, h)).expect("sized for it");
    RenderImage::new(vec![image::Frame::new(buffer)])
}

/// A picture in RGBA, inside its border, in the texture's BGRA.
pub(crate) fn from_rgba(rgba: &image::RgbaImage) -> RenderImage {
    let (w, h) = rgba.dimensions();
    let mut bytes = with_border(rgba.as_raw(), w, h);
    for px in bytes.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    let buffer = image::RgbaImage::from_raw(w + 2, h + 2, bytes).expect("sized for it");
    RenderImage::new(vec![image::Frame::new(buffer)])
}

/// The picture's size: its image's, less the border.
pub(crate) fn picture_size(image: &RenderImage) -> (u32, u32) {
    let s = image.size(0);
    ((s.width.0 as u32).saturating_sub(2), (s.height.0 as u32).saturating_sub(2))
}

/// The picture's pixels, in the image's order, without the border: what's copied, resized or compared.
pub(crate) fn picture(image: &RenderImage) -> Option<image::RgbaImage> {
    let (w, h) = picture_size(image);
    let bytes = image.as_bytes(0)?;
    let row = (w as usize + 2) * 4;
    let mut out = Vec::with_capacity(w as usize * h as usize * 4);
    for r in bytes.chunks_exact(row).skip(1).take(h as usize) {
        out.extend_from_slice(&r[4..4 + w as usize * 4]);
    }
    image::RgbaImage::from_raw(w, h, out)
}

/// Where an image goes for its picture, `w`×`h`, to fill `to`: its border just outside, a picture's pixel wide.
pub(crate) fn outer(to: Bounds<Pixels>, (w, h): (u32, u32)) -> Bounds<Pixels> {
    let (x, y) = (to.size.width.as_f32() / w.max(1) as f32, to.size.height.as_f32() / h.max(1) as f32);
    Bounds::new(to.origin - point(px(x), px(y)), size(to.size.width + px(2. * x), to.size.height + px(2. * y)))
}

/// Paints `image`'s picture to fill `to`, what of it is in `clip`; the border's clipped off.
pub(crate) fn paint(window: &mut Window, clip: Bounds<Pixels>, to: Bounds<Pixels>, image: Arc<RenderImage>) {
    let outer = outer(to, picture_size(&image));
    window.paint_image(clip.intersect(&to), outer, Corners::default(), image, 0, false).ok();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    /// A 3×2 picture whose pixels are each their own: (x, y, 9, 255).
    fn numbered() -> image::RgbaImage {
        image::RgbaImage::from_fn(3, 2, |x, y| image::Rgba([x as u8, y as u8, 9, 255]))
    }

    #[test]
    fn the_border_is_the_edge_s_pixels_again_corners_too() {
        let image = from_bgra(&numbered());
        let s = image.size(0);
        assert_eq!((s.width.0, s.height.0), (5, 4));
        let bytes = image.as_bytes(0).unwrap();
        let at = |x: usize, y: usize| [bytes[(y * 5 + x) * 4], bytes[(y * 5 + x) * 4 + 1]];
        // Inside, the picture as it was.
        for y in 0..2 {
            for x in 0..3 {
                assert_eq!(at(x + 1, y + 1), [x as u8, y as u8]);
            }
        }
        assert_eq!((at(0, 1), at(0, 2)), ([0, 0], [0, 1]), "left");
        assert_eq!((at(4, 1), at(4, 2)), ([2, 0], [2, 1]), "right");
        assert_eq!((at(2, 0), at(2, 3)), ([1, 0], [1, 1]), "top and bottom");
        assert_eq!((at(0, 0), at(4, 0), at(0, 3), at(4, 3)), ([0, 0], [2, 0], [0, 1], [2, 1]), "corners");
        assert_eq!(picture_size(&image), (3, 2));
        assert_eq!(picture(&image).unwrap(), numbered(), "the picture, without its border");
    }

    #[test]
    fn rgba_is_bordered_in_the_texture_s_order() {
        let image = from_rgba(&image::RgbaImage::from_pixel(1, 1, image::Rgba([10, 20, 30, 255])));
        assert_eq!(picture_size(&image), (1, 1));
        assert!(image.as_bytes(0).unwrap().as_chunks::<4>().0.iter().all(|p| *p == [30, 20, 10, 255]));
    }

    /// What GPUI draws of `image` filling `to` (`Window::paint_image`'s sub-tile, clipped to the picture), in texels.
    fn sub_tile(to: Bounds<Pixels>, (w, h): (u32, u32)) -> ((f32, f32), (f32, f32)) {
        let outer = outer(to, (w, h));
        let tile = |v: Pixels, of: Pixels, n: u32| (v.as_f32() / of.as_f32() * (n + 2) as f32).round();
        (
            (tile(to.origin.x - outer.origin.x, outer.size.width, w), tile(to.size.width, outer.size.width, w)),
            (tile(to.origin.y - outer.origin.y, outer.size.height, h), tile(to.size.height, outer.size.height, h)),
        )
    }

    #[test]
    fn the_border_lies_just_outside_the_picture_at_any_scale() {
        // 160×96 at its own size, at 120 % and at 5×: a picture's pixel is 1, 1.2 and 5 px.
        for (k, origin) in [(1., (40., 50.)), (1.2, (38.5, 55.25)), (5., (-300., -120.))] {
            let to = Bounds::new(point(px(origin.0), px(origin.1)), size(px(160. * k), px(96. * k)));
            let outer = outer(to, (160, 96));
            let near = |a: Pixels, b: f32| (a.as_f32() - b).abs() < 1e-3;
            assert!(near(outer.origin.x, origin.0 - k) && near(outer.origin.y, origin.1 - k), "at {k}: {outer:?}");
            assert!(near(outer.size.width, 162. * k) && near(outer.size.height, 98. * k), "at {k}: {outer:?}");
            // The picture alone is drawn: the border's a texel each side of 162×98.
            assert_eq!(sub_tile(to, (160, 96)), ((1., 160.), (1., 96.)), "at {k}");
        }
    }
}
