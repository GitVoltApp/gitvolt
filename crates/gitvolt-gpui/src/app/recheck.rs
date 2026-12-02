//! Window focus rechecks (`ui/src/app/focusRecheck.ts`): when the window gets the focus back, the shown
//! repository's watcher checks for changes it may have missed (a commit made in a terminal while its file events
//! lagged). The core compares file stats with what it last saw, runs git only for what moved, and reports that as a
//! `repoChanged`, which reloads the tab as usual. It runs once the window has kept the focus `FOCUS_RECHECK` (a blur
//! first cancels: alt-tabbing past it checks nothing), and one at a time: a focus during one asks for one more after.

use super::GitVolt;
use gitvolt_core::api::Request;
use gpui::*;
use std::time::Duration;

pub(crate) const FOCUS_RECHECK: Duration = Duration::from_millis(300);

#[derive(Default)]
pub(crate) struct FocusRecheck {
    timer: Option<Task<()>>,
    running: bool,
    again: bool,
}

impl GitVolt {
    /// The window's focus came or went.
    pub(crate) fn recheck_on_focus(&mut self, focused: bool, cx: &mut Context<Self>) {
        self.recheck.timer = None;
        if !focused {
            return;
        }
        self.recheck.timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(FOCUS_RECHECK).await;
            this.update(cx, |v, cx| {
                v.recheck.timer = None;
                v.run_recheck(cx);
            })
            .ok();
        }));
    }

    fn run_recheck(&mut self, cx: &mut Context<Self>) {
        if self.recheck.running {
            self.recheck.again = true;
            return;
        }
        let Some(repo) = self.tabs.get(self.active).filter(|t| !t.is_open_tab()).map(|t| crate::app::core_repo(t.id))
        else {
            return;
        };
        self.recheck.running = true;
        if cfg!(test) {
            self.sent.borrow_mut().push(crate::write::call("recheckRepo", serde_json::json!({ "repo": repo })));
            return;
        }
        let api = self.api.clone();
        // A failed check misses only what the next file event or fetch brings anyway.
        let done = self.rt.spawn(async move { api.dispatch(Request::RecheckRepo { repo }).await.ok() });
        cx.spawn(async move |this, cx| {
            done.await.ok();
            this.update(cx, |v, cx| v.recheck_done(cx)).ok();
        })
        .detach();
    }

    /// A check came back: the one a focus asked for meanwhile runs now.
    pub(crate) fn recheck_done(&mut self, cx: &mut Context<Self>) {
        self.recheck.running = false;
        if std::mem::take(&mut self.recheck.again) {
            self.run_recheck(cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[gpui::test]
    fn a_focus_kept_300_ms_rechecks_once_a_blur_cancels_and_one_runs_at_a_time(cx: &mut TestAppContext) {
        let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 0);
        let sent = |cx: &mut VisualTestContext| {
            window
                .read_with(cx, |v, _| v.sent.borrow().iter().filter(|s| s["method"] == "recheckRepo").count())
                .unwrap()
        };
        let focus =
            |on: bool, cx: &mut VisualTestContext| window.update(cx, |v, _, cx| v.recheck_on_focus(on, cx)).unwrap();
        let wait = |ms: u64, cx: &mut VisualTestContext| {
            cx.executor().advance_clock(Duration::from_millis(ms));
            cx.run_until_parked();
        };
        focus(true, &mut cx);
        wait(299, &mut cx);
        assert_eq!(sent(&mut cx), 0, "not yet");
        wait(1, &mut cx);
        assert_eq!(sent(&mut cx), 1);
        // Alt-tabbing past it: a blur before the time's up checks nothing.
        focus(false, &mut cx);
        focus(true, &mut cx);
        wait(100, &mut cx);
        focus(false, &mut cx);
        wait(400, &mut cx);
        assert_eq!(sent(&mut cx), 1);
        // A focus while one runs: one more after it, not two at once.
        focus(true, &mut cx);
        wait(300, &mut cx);
        assert_eq!(sent(&mut cx), 1, "the first is still running");
        window.update(&mut cx, |v, _, cx| v.recheck_done(cx)).unwrap();
        assert_eq!(sent(&mut cx), 2);
        assert_eq!(
            window.read_with(&cx, |v, _| v.sent.borrow().last().unwrap().clone()).unwrap(),
            serde_json::json!({ "method": "recheckRepo", "params": { "repo": 1 } })
        );
    }
}
