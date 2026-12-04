//! Times and sizes as text (`ui/src/format/relative.ts`, `ui/src/diff/format.ts`, `ui/src/diff/hex.tsx`).

const UNITS: [(&str, &str, f64); 6] = [
    ("year", "y", 31_536_000.),
    ("month", "mo", 2_592_000.),
    ("week", "w", 604_800.),
    ("day", "d", 86_400.),
    ("hour", "h", 3600.),
    ("minute", "m", 60.),
];

pub(crate) fn now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs_f64()
}

/// JavaScript's `Math.round`: halves go up, also below zero.
fn js_round(x: f64) -> f64 {
    (x + 0.5).floor()
}

/// `Intl.RelativeTimeFormat('en', { numeric: 'auto' })` for a whole number of a unit.
fn relative(n: i64, unit: &str) -> String {
    match (n, unit) {
        (0, "second") => return "now".into(),
        (0, u) => return format!("this {u}"),
        (-1, "day") => return "yesterday".into(),
        (1, "day") => return "tomorrow".into(),
        (-1, "week" | "month" | "year") => return format!("last {unit}"),
        (1, "week" | "month" | "year") => return format!("next {unit}"),
        _ => {}
    }
    let abs = n.abs();
    let plural = if abs == 1 { "" } else { "s" };
    if n < 0 { format!("{abs} {unit}{plural} ago") } else { format!("in {abs} {unit}{plural}") }
}

/// "3 days ago" from unix seconds.
pub(crate) fn relative_time(unix_seconds: i64, now: f64) -> String {
    let diff = unix_seconds as f64 - now;
    for (unit, _, secs) in UNITS {
        if diff.abs() >= secs {
            return relative(js_round(diff / secs) as i64, unit);
        }
    }
    "just now".into()
}

/// Unix seconds when `relative_time(at, now)`'s text next changes: when its rounded count does, or its unit, whichever
/// is sooner; 1 s to 6 h after `now`, so a clock jump or a date in the future can't spin the clock (web: `nextChange`).
pub(crate) fn next_change(at: i64, now: f64) -> f64 {
    let at = at as f64;
    let age = (now - at).abs();
    let next = match UNITS.iter().position(|u| age >= u.2) {
        // "just now" until a minute after `at` (a future date within a minute reads the same).
        None => at + 60.,
        Some(i) => {
            let secs = UNITS[i].2;
            let count = js_round(age / secs);
            if now >= at {
                let n = at + secs * (count + 0.5);
                if i > 0 { n.min(at + UNITS[i - 1].2) } else { n }
            } else {
                // Moving toward `at`: the count drops, then the unit, as `at` nears.
                (at - secs * (count - 0.5)).min(at - secs)
            }
        }
    };
    next.clamp(now + 1., now + CLOCK_MAX)
}

const CLOCK_MAX: f64 = 21_600.;

/// Show relative dates' clock (web: `relativeClock.ts`): what's drawn says when its text next changes, and the clock
/// sleeps until the soonest of those; a date drawn that changes sooner than it planned for wakes it.
struct Clock {
    soonest: f64,
    planned: f64,
    wake: Option<futures::channel::mpsc::UnboundedSender<()>>,
}

thread_local! {
    static CLOCK: std::cell::RefCell<Clock> =
        const { std::cell::RefCell::new(Clock { soonest: f64::INFINITY, planned: f64::INFINITY, wake: None }) };
}

/// A relative date of `at` drawn at `now`.
pub(crate) fn relative_drawn(at: i64, now: f64) {
    let next = next_change(at, now);
    CLOCK.with_borrow_mut(|c| {
        c.soonest = c.soonest.min(next);
        if next < c.planned {
            c.planned = next;
            if let Some(w) = &c.wake {
                w.unbounded_send(()).ok();
            }
        }
    });
}

/// What wakes the clock, while it runs.
pub(crate) fn clock_wake(wake: Option<futures::channel::mpsc::UnboundedSender<()>>) {
    CLOCK.with_borrow_mut(|c| *c = Clock { soonest: f64::INFINITY, planned: f64::INFINITY, wake });
}

/// When the clock is next due: the soonest change drawn, plus a second, as `relative_time` rounds a past half-way
/// point toward zero; at most 6 h ahead, and never while nothing relative is drawn.
pub(crate) fn clock_plan(now: f64) -> (f64, f64) {
    let soonest = CLOCK.with_borrow_mut(|c| {
        c.planned = c.soonest;
        c.soonest
    });
    (soonest, (soonest - now + 1.).clamp(1., CLOCK_MAX))
}

/// The clock ticked: what the next frame draws says when it's due again.
pub(crate) fn clock_ticked() {
    CLOCK.with_borrow_mut(|c| (c.soonest, c.planned) = (f64::INFINITY, f64::INFINITY));
}

/// The compact form, for narrow columns: "now", "5m", "3h", "2d", "3w", "9mo", "2y" (a time ahead of
/// `now`, clock skew, reads as its distance).
pub(crate) fn compact_relative_time(unix_seconds: i64, now: f64) -> String {
    let diff = (now - unix_seconds as f64).abs();
    for (_, short, secs) in UNITS {
        if diff >= secs {
            return format!("{}{short}", js_round(diff / secs) as i64);
        }
    }
    "now".into()
}

/// A relative date's tooltip: the precise date and time in the user's format, with the time zone.
pub(crate) fn date_with_zone(unix_seconds: i64, _format: &str) -> String {
    use chrono::TimeZone;
    let date = crate::model::format_date(unix_seconds);
    match chrono::Local.timestamp_opt(unix_seconds, 0).single() {
        Some(t) => format!("{date} {}", t.format("%Z")),
        None => date,
    }
}

/// "512 B", "106.7 KB", "4.2 MB"; "—" with no size.
pub(crate) fn format_bytes(n: Option<u64>) -> String {
    match n {
        None => "—".into(),
        Some(n) if n < 1024 => format!("{n} B"),
        Some(n) if n < 1024 * 1024 => format!("{} KB", fixed1(n as f64 / 1024.)),
        Some(n) => format!("{} MB", fixed1(n as f64 / (1024. * 1024.))),
    }
}

/// Whether `text` is over `max` UTF-16 units, the web's `length`; its byte length is the cheap upper bound.
pub(crate) fn longer_than_utf16(text: &str, max: usize) -> bool {
    text.len() > max && text.encode_utf16().count() > max
}

/// One decimal, a tie rounded up as JS's `toFixed(1)` does (`{:.1}` takes it to the even digit: 1.25 is "1.2").
pub(crate) fn fixed1(x: f64) -> String {
    format!("{:.1}", (x * 10.).round() / 10.)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn lengths_count_utf16_units_as_the_web() {
        assert!(!longer_than_utf16("éé", 2));
        assert!(longer_than_utf16("😀a", 2), "an emoji is two units");
        assert!(!longer_than_utf16("ab", 2));
    }

    #[test]
    fn sizes_round_a_tie_up_as_the_web_does() {
        assert_eq!(format_bytes(Some(1280)), "1.3 KB");
        assert_eq!(format_bytes(Some(1024 + 51)), "1.0 KB");
        assert_eq!(format_bytes(Some(1792)), "1.8 KB");
        assert_eq!(format_bytes(Some(3 * 1024 * 1024 + 256 * 1024)), "3.3 MB");
    }

    #[test]
    fn relative_time_reads_as_the_web_uis() {
        let t = 1_000_000.;
        let ago = |s: i64| relative_time(t as i64 - s, t);
        assert_eq!(ago(3 * 86_400), "3 days ago");
        assert_eq!(ago(30), "just now");
        assert_eq!(ago(7200), "2 hours ago");
        assert_eq!(ago(45 * 60), "45 minutes ago");
        assert_eq!(ago(60), "1 minute ago");
        assert_eq!(ago(3600), "1 hour ago");
        assert_eq!(ago(86_400), "yesterday");
        assert_eq!(ago(604_800), "last week");
        assert_eq!(ago(2_592_000), "last month");
        assert_eq!(ago(31_536_000), "last year");
        assert_eq!(relative_time(t as i64 + 7200, t), "in 2 hours");
        assert_eq!(relative_time(t as i64 + 86_400, t), "tomorrow");
    }

    #[test]
    fn the_next_change_is_when_the_text_changes_within_1_s_to_6_h() {
        const NOW: f64 = 1_800_000_000.;
        let now = NOW as i64;
        assert_eq!(next_change(now - 30, NOW), NOW - 30. + 60.);
        assert_eq!(next_change(now - 90, NOW), NOW - 90. + 150.);
        assert_eq!(next_change(now - 10_800, NOW), NOW - 10_800. + 12_600.);
        for at in [now + 120, now + 86_400 * 400, now - 5, now - 86_400 * 800, now, now - 59, now + 59, now - 7200] {
            let n = next_change(at, NOW);
            assert!((NOW + 1. ..=NOW + 21_600.).contains(&n), "{at}: {n}");
        }
    }

    #[test]
    fn the_clock_plans_for_the_soonest_date_drawn_and_a_sooner_one_wakes_it() {
        const NOW: f64 = 1_800_000_000.;
        let (wake, mut woken) = futures::channel::mpsc::unbounded();
        clock_wake(Some(wake));
        assert_eq!(clock_plan(NOW), (f64::INFINITY, 21_600.), "nothing drawn: asleep");
        relative_drawn(NOW as i64 - 10_800, NOW);
        assert!(woken.try_recv().is_ok());
        assert_eq!(clock_plan(NOW).1, 1801.);
        relative_drawn(NOW as i64 - 10_000_000, NOW);
        assert!(woken.try_recv().is_err(), "a later change wakes nothing");
        relative_drawn(NOW as i64 - 30, NOW);
        assert!(woken.try_recv().is_ok());
        assert_eq!(clock_plan(NOW).1, 31.);
        clock_ticked();
        assert_eq!(clock_plan(NOW).0, f64::INFINITY);
        clock_wake(None);
    }

    #[test]
    fn rounding_is_javascripts() {
        // -1.5 rounds up, to -1: "yesterday", not "2 days ago".
        assert_eq!(relative_time(1_000_000 - 129_600, 1_000_000.), "yesterday");
    }

    #[test]
    fn compact_is_now_under_a_minute_then_each_unit_from_its_first_whole_one() {
        let now = 100_000_000.;
        let ago = |s: i64| compact_relative_time(now as i64 - s, now);
        for (secs, text) in [
            (0, "now"),
            (59, "now"),
            (60, "1m"),
            (5 * 60, "5m"),
            (3599, "60m"),
            (3600, "1h"),
            (86_399, "24h"),
            (86_400, "1d"),
            (604_799, "7d"),
            (604_800, "1w"),
            (2_591_999, "4w"),
            (2_592_000, "1mo"),
            (31_535_999, "12mo"),
            (31_536_000, "1y"),
        ] {
            assert_eq!(ago(secs), text, "{secs}");
        }
        assert_eq!(compact_relative_time(now as i64 + 300, now), "5m", "ahead: its distance");
    }
}
