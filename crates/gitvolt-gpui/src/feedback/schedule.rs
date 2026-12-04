//! The background fetch: each interval of the settings', on focus and on idle, of the shown tab.

use super::clamp_fetch_interval;
use crate::app::GitVolt;
use gpui::prelude::*;
use std::time::Duration;

/// After a tab's first graph, how long its first background fetch waits (web: `FIRST_FETCH_SETTLE_MS`).
pub(crate) const FIRST_FETCH_SETTLE: Duration = Duration::from_secs(3);

/// Whether a tab that never fetched may: its first graph landed `FIRST_FETCH_SETTLE` ago.
fn first_fetch_due(first_graph_at: Option<std::time::Instant>) -> bool {
    first_graph_at.is_some_and(|at| at.elapsed() >= FIRST_FETCH_SETTLE)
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

    /// Started, or the tab became active: one fetch at once if the last one is older than the interval.
    pub(crate) fn fetch_if_due(&mut self, cx: &mut Context<Self>) {
        if let Some(secs) = self.fetch_schedule.as_ref().map(|f| f.0) {
            self.scheduled_fetch(Duration::from_secs(secs as u64), true, cx);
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
        // With no schedule yet it's a no-op then: the schedule's start asks again.
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(FIRST_FETCH_SETTLE).await;
            this.update(cx, |v, cx| {
                if v.tabs.get(v.active).is_some_and(|t| t.id == repo) {
                    v.fetch_if_due(cx);
                }
            })
            .ok();
        })
        .detach();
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
        if !if_due || tab.last_fetch.is_none_or(|at| at.elapsed() + Duration::from_secs(1) >= interval) {
            let id = tab.id;
            self.run_fetch(id, true, None, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;
    use std::time::Instant;

    #[test]
    fn a_tab_that_never_fetched_waits_for_its_first_graph_and_three_seconds() {
        assert!(!first_fetch_due(None), "no graph yet");
        assert!(!first_fetch_due(Some(Instant::now())), "its graph just landed");
        assert!(first_fetch_due(Instant::now().checked_sub(FIRST_FETCH_SETTLE)), "settled");
    }
}
