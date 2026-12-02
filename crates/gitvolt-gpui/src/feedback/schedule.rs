//! The background fetch: each interval of the settings', on focus and on idle, of the shown tab.

use super::clamp_fetch_interval;
use crate::app::GitVolt;
use gpui::prelude::*;
use std::time::Duration;

impl GitVolt {
    /// The app's one background fetch, each interval of the settings', of the shown tab: a hidden one
    /// does no work, nor does a minimized window, and between fetches nothing wakes. A change of the interval
    /// starts it anew; the first fetch comes at once on opening, as the web UI's does.
    pub(crate) fn sync_fetch_schedule(&mut self, cx: &mut Context<Self>) {
        if cfg!(test) || std::env::var_os("GITVOLT_NO_BACKGROUND_FETCH").is_some() || self.settings.is_null() {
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
                let live = this.update(cx, |v, cx| v.scheduled_fetch(interval, cx));
                if live.is_err() {
                    return;
                }
            }
        });
        self.fetch_schedule = Some((secs, task));
        self.fetch_if_due(cx);
    }

    /// Started, or the tab became active: one fetch at once if the last one is older than the interval.
    pub(crate) fn fetch_if_due(&mut self, cx: &mut Context<Self>) {
        if let Some(secs) = self.fetch_schedule.as_ref().map(|f| f.0) {
            self.scheduled_fetch(Duration::from_secs(secs as u64), cx);
        }
    }

    /// A tick missed while minimized is replayed once when the window's back.
    pub(crate) fn fetch_on_focus(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.fetch_missed) {
            self.fetch_if_due(cx);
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

    fn scheduled_fetch(&mut self, interval: Duration, cx: &mut Context<Self>) {
        // A minimized window fetches nothing; coming back asks at once if it's due.
        if self.window_hidden {
            self.fetch_missed = true;
            return;
        }
        let Some(tab) = self.tabs.get(self.active).filter(|t| !t.is_open_tab()) else { return };
        // A fetch by hand this interval counts.
        if tab.last_fetch.is_none_or(|at| at.elapsed() + Duration::from_secs(1) >= interval) {
            let id = tab.id;
            self.run_fetch(id, true, None, cx);
        }
    }
}
