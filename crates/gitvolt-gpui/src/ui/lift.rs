//! What a drag along a strip shares (the tab strip, the graph's header): where a unit dragged among others lands, how the
//! others slide aside to leave its gap, and how it looks lifted (web: `useTabDrag.ts`, `tabs.css`).

use crate::theme;
use gpui::prelude::*;
use gpui::*;
use std::collections::HashMap;
use std::hash::Hash;
use std::time::{Duration, Instant};

/// Pointer travel before a press becomes a drag.
pub(crate) const THRESHOLD: f32 = 4.;
/// A place is left only this far past its edge, so a pointer resting on the edge doesn't flicker between two.
pub(crate) const HYSTERESIS: f32 = 10.;
pub(crate) const SLIDE: Duration = Duration::from_millis(150);

pub(crate) struct Slide {
    from: f32,
    to: f32,
    start: Instant,
}

impl Slide {
    /// A slide from now, or one already over with the system's reduce motion (`--motion-slide: 0s`).
    pub(crate) fn new(from: f32, to: f32, cx: &App) -> Self {
        let now = Instant::now();
        let start = if cx.reduce_motion() { now.checked_sub(SLIDE).unwrap_or(now) } else { now };
        Self { from, to, start }
    }

    pub(crate) fn now(&self, at: Instant) -> f32 {
        let t = (at - self.start).as_secs_f32() / SLIDE.as_secs_f32();
        if t >= 1. {
            return self.to;
        }
        // CSS's ease-out, near enough.
        let e = 1. - (1. - t) * (1. - t);
        self.from + (self.to - self.from) * e
    }

    pub(crate) fn running(&self, at: Instant) -> bool {
        at - self.start < SLIDE
    }
}

/// Each of these to its offset, from wherever `slides` has it now.
pub(crate) fn slide_to<K: Eq + Hash>(
    slides: &HashMap<K, Slide>,
    to: impl IntoIterator<Item = (K, f32)>,
    cx: &App,
) -> HashMap<K, Slide> {
    let now = Instant::now();
    let slide = |(k, to): (K, f32)| {
        let from = slides.get(&k).map_or(0., |s| s.now(now));
        (k, Slide::new(from, to, cx))
    };
    to.into_iter().map(slide).collect()
}

/// How far the unit at `from` can go, either way: over the units themselves and inside the strip (its left and right).
pub(crate) fn unit_range(lefts: &[f32], widths: &[f32], from: usize, strip: (f32, f32)) -> (f32, f32) {
    let n = lefts.len();
    let lo = strip.0.max(lefts[0]) - lefts[from];
    let hi = strip.1.min(lefts[n - 1] + widths[n - 1]) - (lefts[from] + widths[from]);
    (lo.min(0.), hi.max(0.))
}

/// A unit moving as a block among others passes each at its midpoint, by its leading edge: however wide it is, it passes
/// a narrow one after a short way. `held`, where it was previewed last, stays until `HYSTERESIS` past its edge.
pub(crate) fn target_index(lefts: &[f32], widths: &[f32], from: usize, dx: f32, held: Option<usize>) -> usize {
    let middle = |j: usize| lefts[j] + widths[j] * 0.5;
    let at = |dx: f32| {
        if dx > 0. {
            let edge = lefts[from] + widths[from] + dx;
            from + (from + 1..lefts.len()).take_while(|j| edge > middle(*j)).count()
        } else {
            let edge = lefts[from] + dx;
            from - (0..from).rev().take_while(|j| edge < middle(*j)).count()
        }
    };
    let to = at(dx);
    held.filter(|h| at(dx - HYSTERESIS) == *h || at(dx + HYSTERESIS) == *h).unwrap_or(to)
}

/// What's lifted off its strip, over the others: opaque, in the strip's `ground` under a hover's, with a shadow.
pub(crate) fn lifted(ground: Hsla, child: impl IntoElement) -> Div {
    div()
        .absolute()
        .top_0()
        .h_full()
        .bg(ground)
        .shadow(vec![BoxShadow {
            color: theme::shadow_modal(),
            offset: point(px(0.), px(2.)),
            blur_radius: px(10.),
            spread_radius: px(0.),
            inset: false,
        }])
        .child(div().h_full().bg(theme::hover_row()).child(child))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    /// A wide unit, a narrow one, a middling one.
    const LEFTS: [f32; 3] = [0., 700., 726.];
    const WIDTHS: [f32; 3] = [700., 26., 60.];

    #[test]
    fn a_wide_unit_passes_a_narrow_one_after_a_short_way_and_reaches_the_last_place() {
        assert_eq!(unit_range(&LEFTS, &WIDTHS, 0, (0., 1000.)), (0., 86.), "over the units, not the strip's empty end");
        assert_eq!(unit_range(&LEFTS, &WIDTHS, 1, (100., 1000.)), (-600., 60.), "nor past the strip's start");
        let to = |dx| target_index(&LEFTS, &WIDTHS, 0, dx, Some(0));
        assert_eq!([12., 24., 86.].map(to), [0, 1, 2]);
        assert_eq!(target_index(&LEFTS, &WIDTHS, 2, -24., Some(2)), 1);
        assert_eq!(
            target_index(&LEFTS, &WIDTHS, 1, -340., Some(1)),
            1,
            "the narrow one, only past the wide one's middle"
        );
        assert_eq!(target_index(&LEFTS, &WIDTHS, 1, -361., Some(1)), 0);
    }

    #[test]
    fn a_place_is_held_a_little_past_its_edge_either_way() {
        // The narrow one's middle is 13 px on: a hand shaking there changes nothing, whichever place it came from.
        for held in [0, 1] {
            for dx in [8., 13., 14., 18.] {
                assert_eq!(target_index(&LEFTS, &WIDTHS, 0, dx, Some(held)), held, "{dx} from {held}");
            }
        }
        assert_eq!(target_index(&LEFTS, &WIDTHS, 0, 14., None), 1);
        assert_eq!(target_index(&LEFTS, &WIDTHS, 0, 2., Some(1)), 0, "back where it was");
    }
}
