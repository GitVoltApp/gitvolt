//! A video's zoom (`ui/src/media/videoZoom.ts`): Fit, the video's own size made smaller (never larger) to fit its pane,
//! or a rung of the image zoom's ladder, Ctrl+wheel's or a typed %; both sides of a diff at one zoom, showing the same
//! part of their picture. Zoomed past its pane, a video is clipped there and a drag pans it.

use crate::diff::image::{ZOOM_STEPS, nearest_step_index};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// The point of the picture at its box's centre, as a fraction of its width and height.
pub(crate) type Focus = (f32, f32);
/// Where a zoom is about: a side's size, its box, and the point's offset from the box's centre.
pub(crate) type Anchor = ((f32, f32), (f32, f32), (f32, f32));
const CENTRE: Focus = (0.5, 0.5);

/// A video's Fit in `room`: its own size, made smaller (never larger) to fit, as `max-width` and `max-height` do.
pub(crate) fn video_fit(d: (f32, f32), room: (f32, f32)) -> f32 {
    if d.0 <= 0. || d.1 <= 0. || room.0 <= 0. || room.1 <= 0. {
        return 1.;
    }
    (room.0 / d.0).min(room.1 / d.1).min(1.)
}

/// The box a video shows in at `scale`: its scaled size, no larger than `room`.
pub(crate) fn video_box(d: (f32, f32), scale: f32, room: (f32, f32)) -> (f32, f32) {
    ((d.0 * scale).min(room.0), (d.1 * scale).min(room.1))
}

fn clamp_axis(c: f32, size: f32, b: f32) -> f32 {
    if size <= b { 0.5 } else { c.clamp(b / size / 2., 1. - b / size / 2.) }
}

/// `f` kept so the picture covers its box: centred on an axis where it fits.
fn focus_in(f: Focus, d: (f32, f32), scale: f32, b: (f32, f32)) -> Focus {
    (clamp_axis(f.0, d.0 * scale, b.0), clamp_axis(f.1, d.1 * scale, b.1))
}

/// Where the picture sits in its box: its top left, past the box's where it's clipped.
pub(crate) fn picture_at(f: Focus, d: (f32, f32), scale: f32, b: (f32, f32)) -> (f32, f32) {
    let c = focus_in(f, d, scale, b);
    (b.0 / 2. - c.0 * d.0 * scale, b.1 / 2. - c.1 * d.1 * scale)
}

/// The zoom both sides share.
pub(crate) struct VideoZoom {
    /// Fit, kept across a resize; else `scale`.
    pub(crate) fit: bool,
    scale: f32,
    pub(crate) focus: Focus,
    wheel: f32,
    /// A number's being typed for it (`GitVolt::zoom_input`).
    pub(crate) edit: bool,
    /// The slider's track as last painted, and whether a press on it is dragging.
    pub(crate) track: Rc<Cell<Option<(f32, f32)>>>,
    pub(crate) sliding: bool,
    /// A drag panning: the side, and the pointer's last place.
    pub(crate) pan: Option<(usize, f32, f32)>,
    /// The slider's Tab stop.
    pub(crate) stop: RefCell<Option<gpui::FocusHandle>>,
}

impl Default for VideoZoom {
    fn default() -> Self {
        Self {
            fit: true,
            scale: 1.,
            focus: CENTRE,
            wheel: 0.,
            edit: false,
            track: Rc::default(),
            sliding: false,
            pan: None,
            stop: RefCell::default(),
        }
    }
}

impl VideoZoom {
    /// The scale shown, for the videos' largest size (`content`) in `room`.
    pub(crate) fn scale(&self, content: (f32, f32), room: (f32, f32)) -> f32 {
        if self.fit { video_fit(content, room) } else { self.scale }
    }

    /// The slider's rung: Fit or a typed % rarely lands on one.
    pub(crate) fn step(&self, content: (f32, f32), room: (f32, f32)) -> usize {
        nearest_step_index(self.scale(content, room))
    }

    pub(crate) fn pct(&self, content: (f32, f32), room: (f32, f32)) -> u32 {
        (self.scale(content, room) * 100.).round() as u32
    }

    /// Fit: the picture centred again.
    pub(crate) fn apply_fit(&mut self) {
        self.fit = true;
        self.focus = CENTRE;
    }

    /// Zooms to `to` (clamped to the ladder), keeping the picture's point at `at` where it is: a side's size and box,
    /// and the point's offset from the box's centre. None: the box's centre.
    pub(crate) fn zoom_to(&mut self, now: f32, to: f32, at: Option<Anchor>) {
        let to = to.clamp(ZOOM_STEPS[0], ZOOM_STEPS[ZOOM_STEPS.len() - 1]);
        if let Some((d, b, (x, y))) = at.filter(|(d, ..)| d.0 > 0. && d.1 > 0.) {
            let c = focus_in(self.focus, d, now, b);
            let (u, v) = (c.0 + x / (d.0 * now), c.1 + y / (d.1 * now));
            self.focus = (u - x / (d.0 * to), v - y / (d.1 * to));
        }
        self.fit = false;
        self.scale = to;
    }

    /// A drag of (dx, dy) over a side of size `d` in box `b`.
    pub(crate) fn pan_by(&mut self, dx: f32, dy: f32, d: (f32, f32), scale: f32, b: (f32, f32)) {
        if d.0 <= 0. || d.1 <= 0. {
            return;
        }
        let c = focus_in(self.focus, d, scale, b);
        self.focus = focus_in((c.0 - dx / (d.0 * scale), c.1 - dy / (d.1 * scale)), d, scale, b);
    }

    /// A wheel's travel: 1 (zoom in), -1 (out) or 0 (not a step yet).
    pub(crate) fn wheel_step(&mut self, dy: f32, lines: bool) -> i32 {
        crate::diff::image::wheel_step(&mut self.wheel, dy, lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    const D: (f32, f32) = (1000., 500.);
    const ROOM: (f32, f32) = (500., 400.);

    #[test]
    fn fit_makes_a_video_smaller_never_larger() {
        assert_eq!(video_fit(D, ROOM), 0.5);
        assert_eq!(video_fit((200., 100.), ROOM), 1.);
        assert_eq!(video_box(D, 2., ROOM), (500., 400.));
        assert_eq!(video_box(D, 0.25, ROOM), (250., 125.));
    }

    #[test]
    fn it_opens_fitted_a_rung_leaves_fit_and_fit_centres_it_again() {
        let mut z = VideoZoom::default();
        assert!(z.fit);
        assert_eq!((z.pct(D, ROOM), z.step(D, ROOM)), (50, 3));
        z.zoom_to(0.5, ZOOM_STEPS[12], None);
        assert!(!z.fit);
        assert_eq!(z.pct(D, ROOM), 200);
        // Centred, 2000×1000 in 500×400: its middle shows.
        assert_eq!(picture_at(z.focus, D, 2., ROOM), (-750., -300.));
        z.pan_by(100., 0., D, 2., ROOM);
        assert_eq!(picture_at(z.focus, D, 2., ROOM), (-650., -300.));
        // Never past the picture's edge.
        z.pan_by(5000., 5000., D, 2., ROOM);
        assert_eq!(picture_at(z.focus, D, 2., ROOM), (0., 0.));
        // A typed % past the ladder is held to it.
        z.zoom_to(2., 99., None);
        assert_eq!(z.pct(D, ROOM), 1000);
        z.apply_fit();
        assert!(z.fit);
        assert_eq!((z.pct(D, ROOM), z.focus), (50, CENTRE));
        // Fit follows the pane.
        assert_eq!(z.pct(D, (250., 400.)), 25);
    }

    #[test]
    fn a_zoom_keeps_the_point_under_the_pointer() {
        let mut z = VideoZoom { fit: false, ..Default::default() };
        let at = (100., -50.);
        let b1 = video_box(D, 1., ROOM);
        let before = picture_at(z.focus, D, 1., b1);
        let under = |p: (f32, f32), s: f32, b: (f32, f32)| ((b.0 / 2. + at.0 - p.0) / s, (b.1 / 2. + at.1 - p.1) / s);
        let was = under(before, 1., b1);
        z.zoom_to(1., 2., Some((D, b1, at)));
        let b2 = video_box(D, 2., ROOM);
        let now = under(picture_at(z.focus, D, 2., b2), 2., b2);
        assert!((now.0 - was.0).abs() < 1e-3 && (now.1 - was.1).abs() < 1e-3, "{was:?} {now:?}");
    }
}
