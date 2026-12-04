//! Smooth scrolling (Settings › Appearance › Scrolling): a wheel's notch, which the platform gives as one jump, goes out as
//! smaller scrolls over the next frames, easing out, as Chromium's does. One listener at the window's root takes the notch,
//! so every scrolled view glides with nothing of its own: each gets ordinary scroll events. A touchpad's scrolling is
//! continuous already and goes through as it comes, and so does Ctrl+wheel, which zooms. Frames are asked for only while a
//! glide is on its way.

use gpui::*;
use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

/// A notch's glide: Chromium's takes about as long.
pub(crate) const GLIDE: Duration = Duration::from_millis(120);

struct Glide {
    position: Point<Pixels>,
    modifiers: Modifiers,
    total: Point<f32>,
    sent: Point<f32>,
    start: Instant,
}

thread_local! {
    static ON: Cell<bool> = const { Cell::new(false) };
    static GLIDES: RefCell<Vec<Glide>> = const { RefCell::new(Vec::new()) };
    /// Where a notch is a step, not a scroll (a focused number field, a colour slider, the lightbox's zoom): this frame's.
    static STEPPERS: RefCell<Vec<Bounds<Pixels>>> = const { RefCell::new(Vec::new()) };
    /// While a glide's own scrolls go out, so they aren't taken for notches.
    static PASSING: Cell<bool> = const { Cell::new(false) };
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

/// Ease-out: quick at first, settling into place.
fn eased(t: f32) -> f32 {
    1. - (1. - t.clamp(0., 1.)).powi(3)
}

/// The window's root listener, painted before anything else so its capture comes first.
pub(crate) fn listener() -> impl IntoElement {
    canvas(
        |_, _, _| {},
        |_, _, window, _| {
            STEPPERS.with_borrow_mut(Vec::clear);
            window.on_mouse_event(|e: &ScrollEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture && takes(e) {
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
    canvas(|_, _, _| {}, |bounds, _, _, _| STEPPERS.with_borrow_mut(|s| s.push(bounds))).absolute().size_full()
}

fn takes(e: &ScrollEvent) -> bool {
    ON.get()
        && !PASSING.get()
        && crate::zoom::wheel_notch()
        && matches!(e.delta, ScrollDelta::Pixels(_))
        && !e.modifiers.control
        && !e.modifiers.platform
        && !STEPPERS.with_borrow(|s| s.iter().any(|b| b.contains(&e.position)))
}

/// A notch where a glide is still going (the wheel spun on) adds to what's left of it, from here.
fn start(e: &ScrollEvent, window: &mut Window) {
    let ScrollDelta::Pixels(d) = e.delta else { return };
    let idle = GLIDES.with_borrow_mut(|glides| {
        let idle = glides.is_empty();
        let left = glides
            .iter()
            .position(|g| g.position == e.position && g.modifiers == e.modifiers)
            .map(|i| {
                let g = glides.remove(i);
                g.total - g.sent
            })
            .unwrap_or_default();
        glides.push(Glide {
            position: e.position,
            modifiers: e.modifiers,
            total: left + point(d.x.as_f32(), d.y.as_f32()),
            sent: Point::default(),
            start: now(),
        });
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
            let t = at.saturating_duration_since(g.start).as_secs_f32() / GLIDE.as_secs_f32();
            let done = t >= 1.;
            let to = if done { g.total } else { g.total * eased(t) };
            due.push((g.position, g.modifiers, to - g.sent));
            g.sent = to;
            !done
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

    #[test]
    fn the_ease_starts_quick_and_ends_in_place() {
        assert_eq!(eased(0.), 0.);
        assert_eq!(eased(1.), 1.);
        assert_eq!(eased(2.), 1.);
        assert!(eased(0.25) > 0.5, "most of the way in the first quarter");
        assert!(eased(0.5) < eased(0.75) && eased(0.75) < 1.);
    }
}
