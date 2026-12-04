//! The background fetch: each interval of the settings', on focus and on idle, of the shown tab.

use super::clamp_fetch_interval;
use crate::app::GitVolt;
use gpui::prelude::*;
use std::time::Duration;

/// After a tab's first graph, how long its first background fetch waits (web: `FIRST_FETCH_SETTLE_MS`).
pub(crate) const FIRST_FETCH_SETTLE: Duration = Duration::from_secs(3);

/// A tab just shown fetches, if due, only once it has stayed shown this long: stepping through tabs fetches none of
/// those passed over (web: `SWITCH_SETTLE_MS`).
pub(crate) const SWITCH_SETTLE: Duration = Duration::from_secs(2);
/// Background fetches running at once, all tabs together: one of a tab left behind runs on, and the shown tab's waits
/// for one to end.
const MAX_BACKGROUND_FETCHES: usize = 2;
/// The longest wait between the background fetches of a repository whose fetches keep failing (web: `MAX_FETCH_BACKOFF_MS`).
const MAX_FETCH_BACKOFF: Duration = Duration::from_secs(15 * 60);

/// Whether a tab that never fetched may: its first graph landed `FIRST_FETCH_SETTLE` ago.
fn first_fetch_due(first_graph_at: Option<std::time::Instant>) -> bool {
    first_graph_at.is_some_and(|at| at.elapsed() >= FIRST_FETCH_SETTLE)
}

/// The least time between two background fetches of a repository after `failures` failed ones in a row: the interval,
/// doubled for each further failure, at most `MAX_FETCH_BACKOFF` (web: `fetchBackoffMs`).
pub(crate) fn fetch_backoff(interval: Duration, failures: u32) -> Duration {
    if failures == 0 {
        return Duration::ZERO;
    }
    MAX_FETCH_BACKOFF.min(interval.saturating_mul(1 << (failures - 1).min(16))).max(interval)
}

impl GitVolt {
    /// The app's one background fetch, each interval of the settings', of the shown tab: a hidden one
    /// does no work, nor does a minimized window, and between fetches nothing wakes. A change of the interval
    /// starts it anew; a just-opened tab's first fetch waits for its graph and `FIRST_FETCH_SETTLE`, as the web UI's does.
    pub(crate) fn sync_fetch_schedule(&mut self, cx: &mut Context<Self>) {
        if cfg!(test) || crate::hook("GITVOLT_NO_BACKGROUND_FETCH").is_some() || self.settings.is_null() {
            return;
        }
        let secs = clamp_fetch_interval(self.settings["fetchIntervalSecs"].as_f64().unwrap_or(60.));
        if self.fetch_schedule.as_ref().is_some_and(|f| f.0 == secs) {
            return;
        }
        // Dropping the old task ends its loop.
        if secs == 0 {
            self.fetch_schedule = None;
            self.fetch_owed = None;
            return;
        }
        let interval = Duration::from_secs(secs as u64);
        let task = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(interval).await;
                let live = this.update(cx, |v, cx| v.scheduled_fetch(interval, false, cx));
                if live.is_err() {
                    return;
                }
            }
        });
        self.fetch_schedule = Some((secs, task));
        self.fetch_if_due(cx);
        // A tab whose first graph landed before the schedule started still gets its settled first fetch.
        if let Some(t) = self.tabs.get(self.active).filter(|t| t.last_fetch.is_none() && t.first_graph_at.is_some()) {
            let id = t.id;
            self.fetch_after_settle(id, cx);
        }
    }

    /// Started, or the tab became active: one fetch if the last one is older than the interval, once the tab has stayed
    /// shown `SWITCH_SETTLE`. Showing another tab meanwhile cancels it.
    pub(crate) fn fetch_if_due(&mut self, cx: &mut Context<Self>) {
        self.fetch_when_settled(SWITCH_SETTLE, cx);
    }

    /// The shown tab's fetch, if due, `after` this long while it stays shown; one already waiting for it keeps its time.
    fn fetch_when_settled(&mut self, after: Duration, cx: &mut Context<Self>) {
        if self.fetch_schedule.is_none() {
            self.fetch_settle = None;
            return;
        }
        let Some(tab) = self.tabs.get(self.active).map(|t| t.id) else { return };
        if self.fetch_settle.as_ref().is_some_and(|(t, _)| *t == tab) {
            return;
        }
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(after).await;
            this.update(cx, |v, cx| {
                v.fetch_settle = None;
                if v.tabs.get(v.active).is_some_and(|t| t.id == tab)
                    && let Some(secs) = v.fetch_schedule.as_ref().map(|f| f.0)
                {
                    v.scheduled_fetch(Duration::from_secs(secs as u64), true, cx);
                }
            })
            .ok();
        });
        self.fetch_settle = Some((tab, task));
    }

    /// A background fetch of `repo` ended: one the shown tab skipped for it (`MAX_BACKGROUND_FETCHES`) may run now.
    pub(crate) fn background_fetch_ended(&mut self, repo: u32, background: bool, cx: &mut Context<Self>) {
        if background && self.tabs.get(self.active).is_some_and(|t| t.id != repo) {
            self.fetch_if_due(cx);
        }
    }

    /// A tick missed while minimized is replayed once when the window's back.
    pub(crate) fn fetch_on_focus(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.fetch_missed)
            && let Some(secs) = self.fetch_schedule.as_ref().map(|f| f.0)
        {
            self.scheduled_fetch(Duration::from_secs(secs as u64), false, cx);
        }
    }

    /// `repo`'s queue went idle: the background fetch it skipped runs now, on the tab still shown; a minimized window
    /// asks when it's back.
    pub(crate) fn fetch_on_idle(&mut self, repo: u32, cx: &mut Context<Self>) {
        let Some(tab) = self.fetch_owed.filter(|t| crate::app::core_repo(*t) == repo) else { return };
        self.fetch_owed = None;
        if self.window_hidden {
            self.fetch_missed = true;
        } else if self.tabs.get(self.active).is_some_and(|t| t.id == tab) {
            self.run_fetch(tab, true, None, cx);
        }
    }

    /// A just-opened tab's first graph landed: its first background fetch comes `FIRST_FETCH_SETTLE` later, so the
    /// open's own reads run first, not beside a fetch's network round trips (web: `tabSettled`).
    pub(crate) fn fetch_after_settle(&mut self, repo: u32, cx: &mut Context<Self>) {
        // A tab in the background asks when it's shown; with no schedule yet, the schedule's start asks.
        if self.tabs.get(self.active).is_some_and(|t| t.id == repo) {
            self.fetch_settle = None;
            self.fetch_when_settled(FIRST_FETCH_SETTLE, cx);
        }
    }

    /// `if_due`: on a start or a tab switch, only when the last fetch is older than the interval; a tick, or the one
    /// replayed after a minimize, fetches whatever fetched by hand meanwhile (web: `tick` doesn't ask `due`).
    fn scheduled_fetch(&mut self, interval: Duration, if_due: bool, cx: &mut Context<Self>) {
        // A minimized window fetches nothing; coming back asks at once if it's due.
        if self.window_hidden {
            self.fetch_missed = true;
            return;
        }
        let Some(tab) = self.tabs.get(self.active).filter(|t| !t.is_open_tab()) else { return };
        // One that never fetched waits for its first graph and `FIRST_FETCH_SETTLE` (`fetch_after_settle` asks then).
        if tab.last_fetch.is_none() && !first_fetch_due(tab.first_graph_at) {
            return;
        }
        // A remote that keeps failing is asked less and less often, a tick's fetch too (its slack: a failed fetch's own
        // time, up to a timeout, doesn't cost it the tick).
        let backoff = fetch_backoff(interval, self.failing_fetch.get(&tab.id).copied().unwrap_or(0));
        let (wait, slack) =
            if if_due { (interval.max(backoff), Duration::from_secs(1)) } else { (backoff, interval / 2) };
        if tab.last_fetch.is_some_and(|at| at.elapsed() + slack < wait) {
            return;
        }
        let id = tab.id;
        let others =
            self.tabs.iter().filter(|t| t.id != id && t.in_flight.iter().any(|k| k.starts_with("fetch|bg:"))).count();
        // Tabs passed over still fetching: this one asks again when one of theirs ends (`background_fetch_ended`).
        if others >= MAX_BACKGROUND_FETCHES {
            return;
        }
        self.run_fetch(id, true, None, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::Task;
    use std::prelude::v1::test;
    use std::time::Instant;

    #[test]
    fn a_tab_that_never_fetched_waits_for_its_first_graph_and_three_seconds() {
        assert!(!first_fetch_due(None), "no graph yet");
        assert!(!first_fetch_due(Some(Instant::now())), "its graph just landed");
        assert!(first_fetch_due(Instant::now().checked_sub(FIRST_FETCH_SETTLE)), "settled");
    }

    /// Twenty stale tabs stepped through, one every 200 ms: none fetches but the one the user stays on.
    #[gpui::test]
    fn stepping_through_tabs_fetches_only_the_one_that_stays_shown(cx: &mut gpui::TestAppContext) {
        let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 0);
        let fetches = |v: &GitVolt| v.sent.borrow().iter().filter(|b| b.to_string().contains("\"fetch\"")).count();
        window
            .update(&mut cx, |v, _, cx| {
                for id in 2..=20 {
                    v.tabs.push(crate::app::Tab::new(id, format!("/work/repo-{id}").into(), cx));
                }
                for t in &mut v.tabs {
                    t.last_fetch = Instant::now().checked_sub(Duration::from_secs(120));
                }
                v.fetch_schedule = Some((60, Task::ready(())));
            })
            .unwrap();
        for i in 0..20 {
            window
                .update(&mut cx, |v, _, cx| {
                    v.active = i;
                    v.fetch_if_due(cx);
                })
                .unwrap();
            cx.executor().advance_clock(Duration::from_millis(200));
            cx.run_until_parked();
        }
        assert_eq!(window.update(&mut cx, |v, _, _| fetches(v)).unwrap(), 0, "none while stepping");
        cx.executor().advance_clock(SWITCH_SETTLE);
        cx.run_until_parked();
        assert_eq!(window.update(&mut cx, |v, _, _| fetches(v)).unwrap(), 1, "the one it stayed on");

        // Two tabs left behind still fetching: the shown one waits for one of them.
        window
            .update(&mut cx, |v, _, cx| {
                v.tabs[19].last_fetch = Instant::now().checked_sub(Duration::from_secs(120));
                v.tabs[19].in_flight.clear();
                v.tabs[0].in_flight.insert("fetch|bg:".into());
                v.tabs[1].in_flight.insert("fetch|bg:".into());
                v.fetch_if_due(cx);
            })
            .unwrap();
        cx.executor().advance_clock(SWITCH_SETTLE);
        cx.run_until_parked();
        assert_eq!(window.update(&mut cx, |v, _, _| fetches(v)).unwrap(), 1, "two running elsewhere: it waits");
        window
            .update(&mut cx, |v, _, cx| {
                v.end_once(v.tabs[0].id, "fetch|bg:");
                let id = v.tabs[0].id;
                v.background_fetch_ended(id, true, cx);
            })
            .unwrap();
        cx.executor().advance_clock(SWITCH_SETTLE);
        cx.run_until_parked();
        assert_eq!(window.update(&mut cx, |v, _, _| fetches(v)).unwrap(), 2, "one ended: its turn");
    }

    #[test]
    fn a_failing_remote_is_fetched_less_and_less_often() {
        let minute = Duration::from_secs(60);
        let waits: Vec<u64> = (0..7).map(|n| fetch_backoff(minute, n).as_secs()).collect();
        assert_eq!(waits, [0, 60, 120, 240, 480, 900, 900]);
        assert_eq!(fetch_backoff(Duration::from_secs(3600), 1).as_secs(), 3600, "never under the interval");
    }
}
