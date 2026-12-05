//! Smooth scrolling (Settings › Appearance › Scrolling): a wheel's notch, which the platform gives as one jump, goes out as
//! smaller scrolls over the next frames, easing out, as Chromium's does. One listener at the window's root takes the notch,
//! so every scrolled view glides with nothing of its own: each gets ordinary scroll events. A touchpad's scrolling is
//! continuous already and goes through as it comes, and so does Ctrl+wheel, which zooms, and a high-resolution wheel's
//! (`whole_notch`). Frames are asked for only while a glide is on its way.

use gpui::*;
use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

/// A notch's glide: Chromium's takes about as long.
pub(crate) const GLIDE: Duration = Duration::from_millis(120);

/// How long a wheel that gave a fraction of a notch stays a high-resolution one after its last scroll.
const HI_RES_REST: Duration = Duration::from_secs(1);

/// On its way from where it started to `total` over `duration`: a cubic that sets off at `slope` (the way it would go in a
/// whole `duration` at that speed) and comes to rest there. From rest, a slope of three times the way is the ease-out.
struct Glide {
    position: Point<Pixels>,
    modifiers: Modifiers,
    total: Point<f32>,
    slope: Point<f32>,
    sent: Point<f32>,
    start: Instant,
    duration: Duration,
    /// The last frame's time, where it had come to `sent`.
    last: Instant,
}

impl Glide {
    fn new(position: Point<Pixels>, modifiers: Modifiers, d: Point<f32>, at: Instant) -> Self {
        let zero = Point::default();
        Glide { position, modifiers, total: d, slope: d * 3., sent: zero, start: at, duration: GLIDE, last: at }
    }

    fn progress(&self, at: Instant) -> f32 {
        at.saturating_duration_since(self.start).as_secs_f32() / self.duration.as_secs_f32()
    }

    /// Where it is at `at` from where it started; the end exactly, once there.
    fn at(&self, at: Instant) -> Point<f32> {
        let u = self.progress(at);
        if u >= 1. {
            return self.total;
        }
        let on = |d: f32, s: f32| d * (3. - 2. * u) * u * u + s * (1. - u) * (1. - u) * u;
        point(on(self.total.x, self.slope.x), on(self.total.y, self.slope.y))
    }

    /// Its speed at `at`, a second's worth.
    fn speed(&self, at: Instant) -> Point<f32> {
        let u = self.progress(at).min(1.);
        let on = |d: f32, s: f32| (d * 6. * u * (1. - u) + s * (3. * u - 1.) * (u - 1.)) / self.duration.as_secs_f32();
        point(on(self.total.x, self.slope.x), on(self.total.y, self.slope.y))
    }

    /// With a notch more (the wheel spun on): the rest of the way and the notch's, from where the last frame left it and at
    /// the speed it had there, so it neither jumps nor stutters; sooner than a notch's glide if that speed would overshoot.
    /// A notch the other way starts over from here.
    fn and(self, d: Point<f32>, at: Instant) -> Glide {
        let v = self.speed(self.last);
        if d.x * v.x < 0. || d.y * v.y < 0. {
            return Glide::new(self.position, self.modifiers, d, at);
        }
        let total = self.total - self.sent + d;
        // A cubic from rest at the end is monotonic for a slope up to three times its way.
        let mut secs = GLIDE.as_secs_f32();
        for (d, v) in [(total.x, v.x), (total.y, v.y)] {
            if d * v > 0. && v.abs() * secs > 3. * d.abs() {
                secs = 3. * d.abs() / v.abs();
            }
        }
        let slope = |d: f32, v: f32| if d * v > 0. { v * secs } else { 3. * d };
        Glide {
            total,
            slope: point(slope(total.x, v.x), slope(total.y, v.y)),
            sent: Point::default(),
            start: self.last,
            duration: Duration::from_secs_f32(secs),
            ..self
        }
    }
}

thread_local! {
    static ON: Cell<bool> = const { Cell::new(false) };
    static GLIDES: RefCell<Vec<Glide>> = const { RefCell::new(Vec::new()) };
    /// Where a notch is a step, not a scroll (a focused number field, a colour slider, the lightbox's zoom): this frame's,
    /// as hitboxes, so one under a dialog doesn't count.
    static STEPPERS: RefCell<Vec<Hitbox>> = const { RefCell::new(Vec::new()) };
    /// While a glide's own scrolls go out, so they aren't taken for notches.
    static PASSING: Cell<bool> = const { Cell::new(false) };
    /// A high-resolution wheel's last scroll.
    static HI_RES_AT: Cell<Option<Instant>> = const { Cell::new(None) };
    #[cfg(test)]
    static NOW: Cell<Option<Instant>> = const { Cell::new(None) };
}

pub(crate) fn set_smooth(on: bool) {
    ON.set(on);
}

fn now() -> Instant {
    #[cfg(test)]
    if let Some(t) = NOW.get() {
        return t;
    }
    Instant::now()
}

#[cfg(test)]
pub(crate) fn set_now(t: Instant) {
    NOW.set(Some(t));
}

#[cfg(test)]
pub(crate) fn gliding() -> bool {
    GLIDES.with_borrow(|g| !g.is_empty())
}

/// The window's root listener, painted before anything else so its capture comes first.
pub(crate) fn listener() -> impl IntoElement {
    canvas(
        |_, _, _| {},
        |_, _, window, _| {
            STEPPERS.with_borrow_mut(Vec::clear);
            window.on_mouse_event(|e: &ScrollEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture && takes(e, window) {
                    cx.stop_propagation();
                    start(e, window);
                }
            });
        },
    )
    .absolute()
    .size_0()
}

/// Over an element whose wheel steps something (one step a notch) rather than scrolling: its notches go through whole.
pub(crate) fn steps_here() -> impl IntoElement {
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        |_, hitbox, _, _| STEPPERS.with_borrow_mut(|s| s.push(hitbox)),
    )
    .absolute()
    .size_full()
}

fn takes(e: &ScrollEvent, window: &Window) -> bool {
    ON.get()
        && !PASSING.get()
        && whole_notch()
        && matches!(e.delta, ScrollDelta::Pixels(_))
        && !e.modifiers.control
        && !e.modifiers.platform
        && !STEPPERS.with_borrow(|s| s.iter().any(|h| h.should_handle_scroll(window)))
}

/// Whether the scroll is a stepped wheel's notch (or a few), whole. A high-resolution wheel (a free-spinning one, Logitech's
/// MX) gives a notch as eighths or less, many a frame, on Wayland and X11 (libinput's `value120`) and Windows (a
/// `WHEEL_DELTA` of less than 120); gliding each of those stutters, so they go through as they come, as a touchpad's, and
/// as Chromium and Firefox take them. A fast spin can add up to a whole notch in one scroll, so the wheel stays a
/// high-resolution one until it has rested. Through X11 a touchpad's scrolling comes as fractions of lines too, and goes
/// through. macOS gives a mouse's wheel as lines the system has accelerated: those that come as fractions go through.
fn whole_notch() -> bool {
    let Some(l) = crate::zoom::wheel_lines() else { return false };
    let at = now();
    let whole = |v: f32| (v - v.round()).abs() < 1e-3;
    let hi_res = !(whole(l.x) && whole(l.y))
        || HI_RES_AT.get().is_some_and(|last| at.saturating_duration_since(last) < HI_RES_REST);
    if hi_res {
        HI_RES_AT.set(Some(at));
    }
    !hi_res
}

/// A notch where a glide is still going (the wheel spun on) adds to what's left of it.
fn start(e: &ScrollEvent, window: &mut Window) {
    let ScrollDelta::Pixels(d) = e.delta else { return };
    let d = point(d.x.as_f32(), d.y.as_f32());
    let at = now();
    let idle = GLIDES.with_borrow_mut(|glides| {
        let idle = glides.is_empty();
        let glide = match glides.iter().position(|g| g.position == e.position && g.modifiers == e.modifiers) {
            Some(i) => glides.remove(i).and(d, at),
            None => Glide::new(e.position, e.modifiers, d, at),
        };
        glides.push(glide);
        idle
    });
    if idle {
        window.on_next_frame(step);
    }
}

/// Each glide's share of this frame, as a scroll where its notch was; the last frame sends exactly what's left.
fn step(window: &mut Window, cx: &mut App) {
    let at = now();
    let due = GLIDES.with_borrow_mut(|glides| {
        let mut due = Vec::new();
        glides.retain_mut(|g| {
            let to = g.at(at);
            due.push((g.position, g.modifiers, to - g.sent));
            g.sent = to;
            g.last = at;
            g.progress(at) < 1.
        });
        due
    });
    PASSING.set(true);
    for (position, modifiers, d) in due {
        if d != Point::default() {
            let delta = ScrollDelta::Pixels(point(px(d.x), px(d.y)));
            window.dispatch_event(
                PlatformInput::Scroll(ScrollEvent { position, delta, modifiers, ..Default::default() }),
                cx,
            );
        }
    }
    PASSING.set(false);
    if GLIDES.with_borrow(|g| !g.is_empty()) {
        window.on_next_frame(step);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    fn notch(dy: f32, at: Instant) -> Glide {
        Glide::new(Point::default(), Modifiers::none(), point(0., dy), at)
    }

    #[test]
    fn a_notch_from_rest_eases_out_into_place() {
        let t0 = Instant::now();
        let g = notch(-53., t0);
        let at = |ms: u64| g.at(t0 + Duration::from_millis(ms)).y;
        assert_eq!(at(0), 0.);
        for ms in [15, 30, 60, 90] {
            let u = ms as f32 / 120.;
            assert!((at(ms) + 53. * (1. - (1. - u).powi(3))).abs() < 1e-3, "{ms} ms: {}", at(ms));
        }
        assert!(at(30) < -53. / 2., "most of the way in the first quarter");
        assert_eq!(at(120), -53.);
        assert_eq!(at(500), -53.);
    }

    /// A stepped wheel spun fast, a notch every 25 ms, drawn at 60 frames a second.
    fn spin(notches: usize, every: Duration, frame: Duration, dy: f32) -> Vec<f32> {
        let t0 = Instant::now();
        let mut glide: Option<Glide> = None;
        let (mut steps, mut next) = (Vec::new(), 0);
        let mut t = t0;
        while glide.is_some() || next < notches {
            while next < notches && t0 + every * next as u32 <= t {
                let at = t0 + every * next as u32;
                glide = Some(match glide.take() {
                    Some(g) => g.and(point(0., dy), at),
                    None => notch(dy, at),
                });
                next += 1;
            }
            if let Some(g) = glide.as_mut() {
                let to = g.at(t);
                steps.push(to.y - g.sent.y);
                g.sent = to;
                g.last = t;
                if g.progress(t) >= 1. {
                    glide = None;
                }
            }
            t += frame;
        }
        steps
    }

    #[test]
    fn a_spinning_wheel_glides_on_at_an_even_speed_and_ends_at_its_notches_sum() {
        let frame = Duration::from_micros(16_667);
        let steps = spin(12, Duration::from_millis(25), frame, -53.);
        assert!(steps.iter().all(|s| *s <= 0.), "never back: {steps:?}");
        assert!((steps.iter().sum::<f32>() + 12. * 53.).abs() < 1e-2, "{steps:?}");
        // While notches come, a frame's step is never far from the last one's: no restarted ease, no stutter.
        let spinning = &steps[1..=(275_000 / 16_667)];
        for w in spinning.windows(2) {
            assert!((w[1] - w[0]).abs() < 53. / 10., "{w:?} in {steps:?}");
        }
    }

    #[test]
    fn a_notch_the_other_way_turns_the_glide_around_from_where_it_is() {
        let t0 = Instant::now();
        let mut g = notch(-53., t0);
        let mid = t0 + Duration::from_millis(40);
        g.sent = g.at(mid);
        g.last = mid;
        let was = g.sent.y;
        let g = g.and(point(0., 53.), mid);
        let mut last = 0.;
        for ms in [10, 40, 80, 120] {
            let y = g.at(mid + Duration::from_millis(ms)).y;
            assert!(y >= last, "{ms} ms: {y}");
            last = y;
        }
        assert_eq!(last, 53., "back by its notch from {was}, what was left of the other dropped");
    }
}
