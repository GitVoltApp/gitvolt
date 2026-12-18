//! What's going on (`ui/src/statusbar`, `ui/src/queue`, `ui/src/banner`, `ui/src/app/ActivityModal.tsx`,
//! `ui/src/tabs/NotificationsBell.tsx`, `ui/src/auth`): the status bar's items, the action queue's chip, the
//! worktree's banners, the bell and the activity log, the credential prompt, and the background fetch.

use crate::app::GitVolt;
use crate::ops::{ActivityEntry, rebase_status};
use gitvolt_core::events::{OpKind, OpOutcome, StashStep};
use gitvolt_core::journal::{self, BannerKind};
use gpui::prelude::*;
use serde_json::Value;
use std::time::Duration;

mod activity;
pub(crate) mod auth;
mod banner;
pub(crate) mod perf;
mod schedule;

pub(crate) use banner::{bell, blocks_git, git_too_old_screen, status_items};

/// How long a user's fetch or write runs on its button alone before the bar shows it, with Cancel.
const SLOW_MS: Duration = Duration::from_millis(2000);
/// How long an autostash step runs before the status names it.
const SLOW_STASH: Duration = Duration::from_secs(60);
/// `fetchIntervalSecs` as it runs: its default when unread; 0 turns it off.
/// `clampFetchInterval`: 0 (or less, or not a number) is off; else between a minute and a day.
pub(crate) fn clamp_fetch_interval(secs: f64) -> u32 {
    if secs <= 0. || secs.is_nan() {
        return 0;
    }
    secs.round().clamp(60., 86_400.) as u32
}

fn capitalized(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

/// A running write's words, for the bar.
pub(crate) fn write_text(o: &crate::ops::OpInfo) -> String {
    if let Some((step, _, at)) = &o.stash
        && at.elapsed() >= SLOW_STASH
    {
        return match step {
            StashStep::Saving => "Saving your changes…",
            StashStep::Restoring => "Restoring your changes…",
            StashStep::RestoringFiles => "Restoring files…",
        }
        .to_string();
    }
    if let Some(r) = rebase_status(o) {
        return r;
    }
    if o.kind == OpKind::Commit { "Committing…".to_string() } else { format!("{}…", capitalized(&o.label)) }
}

/// A journal banner's words (an interrupted op, a refused autostash, a recovery), as the web's.
fn banner_text(b: &journal::Banner) -> String {
    let stash = b.stash_message.as_deref().unwrap_or_default();
    match b.kind {
        BannerKind::AutostashRefused => format!(
            "Your changes from before {} are in stash \"{stash}\": they conflict with {}.",
            b.label,
            b.target.as_deref().unwrap_or("it")
        ),
        BannerKind::AutostashConflicts => format!(
            "Your restored changes conflict in {} {}; resolve them in Conflicted. The stash is kept until you drop it.",
            b.files,
            if b.files == 1 { "file" } else { "files" }
        ),
        BannerKind::AutostashPartial => {
            format!("Your changes from before {} were partly restored; the stash still has everything.", b.label)
        }
        BannerKind::AutostashStopped => format!(
            "{} didn't run: saving your changes was stopped. They're in stash \"{stash}\".",
            capitalized(&b.label)
        ),
        BannerKind::AbortedWork => format!(
            "Your edits from the stop are in stash \"{stash}\": the rebase was aborted.{}",
            b.target.as_ref().map_or(String::new(), |t| format!(" Your commits from the stop are on {t}."))
        ),
        BannerKind::AbortInterrupted => format!(
            "GitVolt stopped before it could {}: the abort may not have run; your work is in the working tree or the stash \"{stash}\"{}.",
            b.label,
            b.target.as_ref().map_or(String::new(), |t| format!(", and your commits from the stop are on {t}"))
        ),
        BannerKind::Recovery => format!(
            "GitVolt stopped during {}. Your changes are safe in {}.",
            b.label,
            if b.snapshot { "a snapshot" } else { "the autostash" }
        ),
    }
}

/// The Activity tab's rows, newest first: a run of identical quiet background ones shares a row.
fn activity_rows(
    activity: &[ActivityEntry],
    errors_only: bool,
    hide_background: bool,
    focus: Option<u64>,
) -> Vec<Vec<usize>> {
    let quiet = |e: &ActivityEntry| e.background && e.outcome != OpOutcome::Failed;
    let same = |a: &ActivityEntry, b: &ActivityEntry| {
        quiet(a)
            && quiet(b)
            && a.kind == b.kind
            && a.label == b.label
            && a.outcome == b.outcome
            && a.command == b.command
            && a.message.is_none()
            && b.message.is_none()
            && a.output.is_empty()
            && b.output.is_empty()
            && a.remote.is_empty()
            && b.remote.is_empty()
    };
    let mut rows: Vec<Vec<usize>> = Vec::new();
    for (i, e) in activity.iter().enumerate() {
        let focused = Some(e.op) == focus;
        if !focused && errors_only && e.outcome != OpOutcome::Failed {
            continue;
        }
        if !focused && hide_background && quiet(e) {
            continue;
        }
        match rows.last_mut() {
            Some(prev) if !focused && Some(activity[prev[0]].op) != focus && same(&activity[prev[0]], e) => {
                prev.push(i)
            }
            _ => rows.push(vec![i]),
        }
    }
    rows
}

/// One entry as plain text.
fn entry_text(e: &ActivityEntry, now_ms: i64) -> String {
    let outcome = format!("{:?}", e.outcome).to_lowercase();
    let kind = format!("{:?}", e.kind).to_lowercase();
    let head = format!(
        "{} ({}) · {} · {kind} · {} · {} · {outcome}",
        activity::local_time(e.at_ms, "%Y-%m-%d %H:%M:%S"),
        activity::ago(e.at_ms, now_ms),
        if e.label.is_empty() { "(no repo)" } else { &e.label },
        if e.background { "background" } else { "user" },
        activity::seconds(e.duration_ms)
    );
    let mut parts = vec![head];
    parts.extend(e.command.clone());
    parts.extend(e.message.clone());
    if !e.remote.is_empty() {
        parts.push(e.remote.iter().map(|l| format!("server: {}", l.text)).collect::<Vec<_>>().join("\n"));
    }
    if !e.output.is_empty() {
        parts.push(e.output.join("\n"));
    }
    parts.join("\n")
}

#[derive(Default)]
pub(crate) struct ActivityShown {
    pub(crate) activity: ActivityUi,
    pub(crate) ops: ActivityOps,
    /// The perf overlay's on.
    pub(crate) perf: bool,
}

#[derive(Default)]
pub(crate) struct ActivityOps {
    pub(crate) activity: std::rc::Rc<Vec<ActivityEntry>>,
}

/// The modal's own state.
#[derive(Default, Clone)]
pub(crate) struct ActivityUi {
    pub(crate) commands_view: bool,
    /// Requests or Actions in the place of the others.
    pub(crate) extra_view: Option<&'static str>,
    requests: Vec<Value>,
    /// What the user ran, newest last (`actionLog.ts`).
    pub(crate) actions: Vec<ActionEntry>,
    action_seq: u64,
    /// The action running now: a write it sends settles its entry.
    running_action: Option<u64>,
    /// The Actions tab's Failed only.
    failed_actions: bool,
    /// The Requests tab's filter box, made when the tab first shows.
    request_filter: Option<gpui::Entity<crate::ui::input::TextInput>>,
    /// Requests and actions whose details are the other way from their default (open when failed).
    flipped: std::collections::HashSet<(&'static str, u64)>,
    failed_only: bool,
    /// The Requests tab's Slow only: over `SLOW_REQUEST_MS`.
    slow_only: bool,
    /// The open Commands or Requests tab reads its ring again every second (`REQUEST_POLL_MS`).
    polling: bool,
    errors_only: bool,
    show_background: bool,
    focus_op: Option<u64>,
    focus_command: Option<u64>,
    pub(crate) commands: Vec<Value>,
    /// The ring's been read once: before that the Commands tab says it's loading.
    commands_read: bool,
    /// The Commands tab's filter box, made when the tab first shows.
    command_filter: Option<gpui::Entity<crate::ui::input::TextInput>>,
    failed_commands: bool,
    /// Hide reads, on by default: the frequent background reads drown the actions.
    show_reads: bool,
    /// Commands whose details are the other way from their default (open when failed or focused).
    flipped_commands: std::collections::HashSet<u64>,
    open_rows: std::collections::HashSet<u64>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct ActionEntry {
    seq: u64,
    pub(crate) id: String,
    label: String,
    at_ms: i64,
    pub(crate) ok: bool,
    ms: u64,
    pub(crate) error: Option<String>,
    /// A context-menu row that isn't a registered action.
    menu: bool,
}

impl GitVolt {
    /// Runs a bar's timer: when an op's been going long enough for the bar to say so.
    pub(crate) fn after_op_started(&mut self, cx: &mut Context<Self>) {
        let timer = cx.background_executor().timer(SLOW_MS + Duration::from_millis(50));
        cx.spawn(async move |this, cx| {
            timer.await;
            this.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
    }

    pub(crate) fn listen_for_launches(
        &mut self,
        rx: std::sync::mpsc::Receiver<Option<String>>,
        cx: &mut Context<Self>,
    ) {
        let rx = std::sync::Arc::new(std::sync::Mutex::new(rx));
        cx.spawn(async move |this, cx| {
            loop {
                let r = rx.clone();
                let next =
                    cx.background_executor().spawn(async move { r.lock().map_or(None, |r| r.recv().ok()) }).await;
                let Some(path) = next else { return };
                let live = this.update(cx, |v, cx| {
                    if let Some(path) = path {
                        v.open_as(
                            crate::app::OpenAs {
                                path,
                                in_tab: None,
                                new_tab: false,
                                alias: None,
                                at: None,
                                activate: true,
                                from: None,
                            },
                            cx,
                        );
                    }
                    if let Some(window) = v.window {
                        window.update(cx, |_, window, _| window.activate_window()).ok();
                    }
                    cx.notify();
                });
                if live.is_err() {
                    return;
                }
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gitvolt_core::journal::Banner as JBanner;
    use serde_json::json;
    use std::prelude::v1::test;
    use std::time::Instant;

    #[gpui::test]
    fn a_background_fetch_the_busy_queue_skipped_runs_once_it_is_idle(cx: &mut gpui::TestAppContext) {
        use gitvolt_core::events::AppEvent;
        use gitvolt_core::write::types::QueueItem;
        let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 0);
        let fetches = |v: &GitVolt| v.sent.borrow().iter().filter(|b| b.to_string().contains("\"fetch\"")).count();
        let queue = |running: bool| AppEvent::QueueChanged {
            repo: crate::app::core_repo(1),
            running: running.then(|| QueueItem { id: 1, label: "rebase".into(), kind: OpKind::Rebase, op: 9 }),
            queued: Vec::new(),
            stopped: None,
        };
        window
            .update(&mut cx, |v, _, cx| {
                v.on_event(queue(true), cx);
                v.fetched(
                    1,
                    true,
                    None,
                    "fetch|bg:".into(),
                    Vec::new(),
                    Ok(json!({ "status": "skipped", "reason": "busy" })),
                    cx,
                );
                assert_eq!(v.fetch_owed, Some(1));
                assert_eq!(fetches(v), 0, "nothing while the rebase runs");
                v.on_event(queue(false), cx);
                assert_eq!(fetches(v), 1, "the queue's idle: it runs now");
                assert_eq!(v.fetch_owed, None);
                // A queue going idle again owes nothing more.
                v.end_once(1, "fetch|bg:");
                v.on_event(queue(true), cx);
                v.on_event(queue(false), cx);
                assert_eq!(fetches(v), 1);
            })
            .unwrap();
    }

    #[gpui::test]
    fn a_failed_fetch_marks_its_remotes_until_one_works(cx: &mut gpui::TestAppContext) {
        use gitvolt_core::error::{ErrorDetail, FailedRemote, GbError};
        let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 0);
        let failed = |names: &[&str]| {
            Err(GbError::other("fetch failed").with_detail(ErrorDetail::FetchFailed {
                remotes: names
                    .iter()
                    .map(|n| FailedRemote { name: n.to_string(), reason: "no route".into() })
                    .collect(),
            }))
        };
        window
            .update(&mut cx, |v, _, cx| {
                let marked = |v: &GitVolt| {
                    let mut r: Vec<String> = v.tabs[0].remote_fetch_errors.keys().cloned().collect();
                    r.sort();
                    r
                };
                v.fetched(1, true, None, "fetch|bg:".into(), Vec::new(), failed(&["origin", "upstream"]), cx);
                assert_eq!(marked(v), ["origin", "upstream"]);
                assert_eq!(v.tabs[0].remote_fetch_errors["origin"].0, "no route");
                // One remote's fetch speaks for that remote only.
                v.fetched(
                    1,
                    false,
                    Some("origin".into()),
                    "fetch|origin".into(),
                    Vec::new(),
                    Ok(json!({ "status": "done", "server": {} })),
                    cx,
                );
                assert_eq!(marked(v), ["upstream"]);
                // A whole fetch that works clears them all.
                v.fetched(
                    1,
                    true,
                    None,
                    "fetch|bg:".into(),
                    Vec::new(),
                    Ok(json!({ "status": "done", "server": {} })),
                    cx,
                );
                assert!(marked(v).is_empty());
            })
            .unwrap();
    }

    fn entry(op: u64, background: bool, outcome: OpOutcome) -> ActivityEntry {
        ActivityEntry {
            op,
            at_ms: 0,
            kind: OpKind::Fetch,
            label: "fixture".into(),
            background,
            duration_ms: 5,
            outcome,
            message: None,
            command: Some("git fetch".into()),
            output: Vec::new(),
            remote: Vec::new(),
        }
    }

    #[test]
    fn quiet_background_runs_share_a_row_and_hide_by_default() {
        let list = vec![
            entry(5, true, OpOutcome::Ok),
            entry(4, true, OpOutcome::Ok),
            entry(3, false, OpOutcome::Ok),
            entry(2, true, OpOutcome::Failed),
        ];
        assert_eq!(activity_rows(&list, false, false, None), vec![vec![0, 1], vec![2], vec![3]]);
        assert_eq!(activity_rows(&list, false, true, None), vec![vec![2], vec![3]]);
        assert_eq!(activity_rows(&list, true, false, None), vec![vec![3]]);
        // The focused op always shows, on a row of its own.
        assert_eq!(activity_rows(&list, true, true, Some(5)), vec![vec![0], vec![3]]);
    }

    #[test]
    fn a_banner_says_what_happened_to_the_changes() {
        let b = JBanner {
            entry: 1,
            kind: BannerKind::AutostashRefused,
            label: "checkout x".into(),
            stash: Some("abc".into()),
            stash_message: Some("gitvolt".into()),
            target: Some("x".into()),
            snapshot: false,
            files: 0,
            can_drop: false,
            binary: false,
        };
        assert_eq!(
            banner_text(&b),
            "Your changes from before checkout x are in stash \"gitvolt\": they conflict with x."
        );
        let c = JBanner { kind: BannerKind::AutostashConflicts, files: 1, ..b.clone() };
        assert!(banner_text(&c).contains("conflict in 1 file;"));
        let r = JBanner { kind: BannerKind::Recovery, snapshot: true, ..b };
        assert_eq!(banner_text(&r), "GitVolt stopped during checkout x. Your changes are safe in a snapshot.");
    }

    #[test]
    fn a_write_says_itself_and_a_long_autostash_says_so() {
        let op = |kind, label: &str| crate::ops::OpInfo {
            op: 1,
            kind,
            repo: None,
            label: label.into(),
            phase: None,
            percent: None,
            interactive: true,
            shown: false,
            started: Instant::now(),
            stash: None,
            step: None,
        };
        assert_eq!(write_text(&op(OpKind::Commit, "x")), "Committing…");
        assert_eq!(write_text(&op(OpKind::Push, "push main")), "Push main…");
        let mut slow = op(OpKind::Checkout, "checkout x");
        slow.stash = Some((StashStep::Saving, "m".into(), Instant::now() - SLOW_STASH));
        assert_eq!(write_text(&slow), "Saving your changes…");
    }

    #[test]
    fn an_entry_copies_as_text() {
        let e = ActivityEntry {
            message: Some("boom".into()),
            output: vec!["line".into()],
            ..entry(1, false, OpOutcome::Failed)
        };
        let t = entry_text(&e, 4000);
        assert!(t.contains(" (just now) · fixture · fetch · user · 5 ms · failed"), "{t}");
        assert!(t.contains("git fetch\nboom\nline"));
    }
}
