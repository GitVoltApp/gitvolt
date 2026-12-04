//! Commits loaded past the base window (Load older commits, a jump that deepened the graph) are let go again, back to
//! the commit limit (`ui/src/graph/olderWindow.ts`, `runtime.ts`'s `armOlder`): `UNLOAD_AFTER` after the view last
//! reached past the base window, once it's back in that window's first half and neither the selection nor an open
//! reveal panel is in the older part. One timer, armed only while that can come due; a scroll or a selection asks again.

use super::GitVolt;
use gpui::*;
use std::time::{Duration, Instant};

pub(crate) const UNLOAD_AFTER: Duration = Duration::from_secs(180);

/// What the policy goes by: the graph's view, its selection and reveal panel, as the active tab last showed them.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct OlderView {
    pub(crate) first: usize,
    pub(crate) last: usize,
    pub(crate) selected: Option<usize>,
    pub(crate) reveal: Option<usize>,
}

/// A window raised past its base: the base's rows, when the view last reached past them, and its timer.
pub(crate) struct Older {
    base_rows: usize,
    last_in_older: Instant,
    view: OlderView,
    timer: Option<Task<()>>,
}

/// How long until it's due (`ZERO`: now), or `None`: it can't come due without a scroll or a selection (`unloadDue`).
pub(crate) fn unload_due(base_rows: usize, last_in_older: Instant, v: OlderView, now: Instant) -> Option<Duration> {
    if v.last * 2 >= base_rows || v.selected.is_some_and(|s| s >= base_rows) || v.reveal.is_some_and(|r| r >= base_rows)
    {
        return None;
    }
    Some((last_in_older + UNLOAD_AFTER).saturating_duration_since(now))
}

impl GitVolt {
    /// The window's being raised past its base: watched from now (once: the first raise's rows are the base). The
    /// view is unknown until the next frame reports it: counted as in the older part.
    pub(crate) fn begin_older(&mut self, repo: u32) {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo) else { return };
        if tab.older.is_some() {
            return;
        }
        let rows = tab.graph.as_ref().map_or(0, |g| g.rows.len());
        let view = OlderView { first: rows, last: rows, selected: None, reveal: None };
        tab.older = Some(Older { base_rows: rows, last_in_older: Instant::now(), view, timer: None });
    }

    /// Each frame: the active tab's graph view, selection and reveal panel, when they changed (`olderViewport`).
    pub(crate) fn older_viewport(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        if tab.older.is_none() {
            return;
        }
        let handle = tab.list.0.borrow().base_handle.clone();
        let (top, height, row) =
            (-handle.offset().y.as_f32(), handle.bounds().size.height.as_f32(), crate::metrics::row_h());
        let first = (top / row).floor().max(0.) as usize;
        let view = OlderView {
            first,
            last: (((top + height) / row).ceil() as usize).saturating_sub(1).max(first),
            selected: tab.selected,
            reveal: tab.reveal.as_ref().map(|r| r.row()),
        };
        let Some(o) = tab.older.as_mut() else { return };
        if o.view == view {
            return;
        }
        o.view = view;
        if view.last >= o.base_rows {
            o.last_in_older = Instant::now();
        }
        let repo = tab.id;
        self.arm_older(repo, cx);
    }

    /// One timer for when it could come due; none while it can't.
    fn arm_older(&mut self, repo: u32, cx: &mut Context<Self>) {
        let Some(o) = self.tabs.iter_mut().find(|t| t.id == repo).and_then(|t| t.older.as_mut()) else { return };
        o.timer = None;
        match unload_due(o.base_rows, o.last_in_older, o.view, Instant::now()) {
            None => {}
            Some(Duration::ZERO) => self.unload_older(repo, cx),
            Some(wait) => {
                o.timer = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(wait).await;
                    this.update(cx, |this, cx| this.arm_older(repo, cx)).ok();
                }));
            }
        }
    }

    /// Back to the commit limit setting (`unloadOlder`).
    pub(crate) fn unload_older(&mut self, repo: u32, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo) else { return };
        tab.older = None;
        if tab.limit.take().is_some() {
            self.reload(repo, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn older_commits_go_once_the_view_has_stayed_near_the_top() {
        let t0 = Instant::now();
        let at = |first: usize, last: usize, selected: Option<usize>| OlderView { first, last, selected, reveal: None };
        assert_eq!(unload_due(200, t0, at(0, 40, None), t0), Some(UNLOAD_AFTER));
        assert_eq!(unload_due(200, t0, at(0, 40, None), t0 + UNLOAD_AFTER * 2), Some(Duration::ZERO));
        assert_eq!(unload_due(200, t0, at(80, 120, None), t0), None, "past the base window's first half");
        assert_eq!(unload_due(200, t0, at(0, 40, Some(250)), t0), None, "the selection's in the older part");
        let reveal = OlderView { reveal: Some(210), ..at(0, 40, None) };
        assert_eq!(unload_due(200, t0, reveal, t0), None, "so is the reveal panel");
    }
}
