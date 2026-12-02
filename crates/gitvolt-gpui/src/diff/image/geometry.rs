//! Zoom and pan as numbers: the fit, the zoom ladder, clamping a view, the swipe handle and Match sizes' rectangle.

use super::{ASPECT_TOLERANCE, SWIPE_EDGE, ZOOM_STEPS};

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct View {
    pub(crate) scale: f32,
    pub(crate) x: f32,
    pub(crate) y: f32,
}

pub(crate) fn fit_scale(w: f32, h: f32, box_w: f32, box_h: f32) -> f32 {
    if w <= 0. || h <= 0. || box_w <= 0. || box_h <= 0. {
        return 1.;
    }
    (box_w / w).min(box_h / h).min(10.)
}

pub(crate) fn centered(scale: f32, w: f32, h: f32, box_w: f32, box_h: f32) -> View {
    View { scale, x: (box_w - w * scale) / 2., y: (box_h - h * scale) / 2. }
}

/// One axis of `clamp_view`: centred when the image fits, else kept covering the box.
fn clamp_axis(pos: f32, size: f32, bx: f32) -> f32 {
    if size <= bx { (bx - size) / 2. } else { pos.max(bx - size).min(0.) }
}

/// Panned only where the image is larger than the box: where it fits it's centred, and where it's
/// larger its edges never come inside the box.
pub(crate) fn clamp_view(v: View, w: f32, h: f32, box_w: f32, box_h: f32) -> View {
    if w <= 0. || h <= 0. {
        return v;
    }
    View { scale: v.scale, x: clamp_axis(v.x, w * v.scale, box_w), y: clamp_axis(v.y, h * v.scale, box_h) }
}

/// Where an image opens: its top left where it overflows, centred where it fits.
pub(super) fn start_view(scale: f32, w: f32, h: f32, box_w: f32, box_h: f32) -> View {
    clamp_view(View { scale, x: 0., y: 0. }, w, h, box_w, box_h)
}

/// A new scale, keeping the image point under `(px, py)` where it is.
pub(crate) fn zoom_around(v: View, scale: f32, px: f32, py: f32) -> View {
    let (ix, iy) = ((px - v.x) / v.scale, (py - v.y) / v.scale);
    View { scale, x: px - ix * scale, y: py - iy * scale }
}

/// The step above or below `scale`.
pub(crate) fn next_step_index(scale: f32, up: bool) -> usize {
    if up {
        return ZOOM_STEPS.iter().position(|s| *s > scale + 1e-6).unwrap_or(ZOOM_STEPS.len() - 1);
    }
    ZOOM_STEPS.iter().rposition(|s| *s < scale - 1e-6).unwrap_or(0)
}

/// The step closest to any scale: for the slider's thumb only; the exact scale is kept.
pub(crate) fn nearest_step_index(scale: f32) -> usize {
    let mut best = 0;
    for (i, s) in ZOOM_STEPS.iter().enumerate() {
        if (s - scale).abs() < (ZOOM_STEPS[best] - scale).abs() {
            best = i;
        }
    }
    best
}

/// The swipe handle's place: anywhere over the image, but on screen.
pub(super) fn clamp_swipe(px: f32, v: View, w: f32, box_w: f32) -> f32 {
    let left = SWIPE_EDGE.max(v.x);
    let right = left.max((box_w - SWIPE_EDGE).min(v.x + w * v.scale));
    px.max(left).min(right)
}

pub(super) fn sizes_differ(a: Option<(f32, f32)>, b: Option<(f32, f32)>) -> bool {
    matches!((a, b), (Some(a), Some(b)) if a != b)
}

fn aspects_match(a: (f32, f32), b: (f32, f32)) -> bool {
    if a.0 <= 0. || a.1 <= 0. || b.0 <= 0. || b.1 <= 0. {
        return false;
    }
    ((a.0 / a.1) / (b.0 / b.1) - 1.).abs() <= ASPECT_TOLERANCE
}

/// Match sizes' default: on for a pure resize, off for a crop or another image.
pub(super) fn default_match(a: Option<(f32, f32)>, b: Option<(f32, f32)>) -> bool {
    sizes_differ(a, b) && matches!((a, b), (Some(a), Some(b)) if aspects_match(a, b))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Rect {
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) w: f32,
    pub(super) h: f32,
}

/// The old image's place in the new one's box: the whole box for a pure resize, otherwise fitted
/// inside it and centred.
pub(super) fn matched_rect(old: (f32, f32), new: (f32, f32)) -> Rect {
    if aspects_match(old, new) {
        return Rect { x: 0., y: 0., w: new.0, h: new.1 };
    }
    let s = (new.0 / old.0).min(new.1 / old.1);
    let (w, h) = (old.0 * s, old.1 * s);
    Rect { x: (new.0 - w) / 2., y: (new.1 - h) / 2., w, h }
}
