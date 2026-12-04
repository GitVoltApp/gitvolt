//! The operations the core announces on its event bus (`ui/src/app/ops.ts`, `queue/store.ts`,
//! `undo/store.ts`): what's running, the credential prompts, the action queue, each worktree's journal
//! and staging log, the background errors and the activity log. Fed once per event, whichever tab shows.

use gitvolt_core::askpass::SshOffer;
use gitvolt_core::events::{AppEvent, OpKind, OpOutcome, ProgressStep, StashStep};
use gitvolt_core::journal::JournalState;
use gitvolt_core::write::remote_output::RemoteLine;
use gitvolt_core::write::types::{QueueStatePayload, StagingUndoState};
use std::collections::HashMap;
use std::time::Instant;

const OUTPUT_CAP: usize = 64 * 1024;
const TRUNCATED: &str = "… output truncated at 64 KB";

/// A git progress update's phase (`Counting objects:  12% (3/24)`, also after `remote: `): what's before the
/// first `:` that whitespace, up to three digits and `% (` follow (web: `progressPhase`).
fn progress_phase(line: &str) -> Option<&str> {
    line.match_indices(':')
        .map(|(i, _)| i)
        .find(|&i| {
            let rest = &line[i + 1..];
            let digits = rest.trim_start();
            let n = digits.bytes().take_while(u8::is_ascii_digit).count();
            digits.len() < rest.len() && (1..=3).contains(&n) && digits[n..].starts_with("% (")
        })
        .map(|i| &line[..i])
}
const MAX_ERRORS: usize = 100;
const MAX_ACTIVITY: usize = 200;

/// A running operation, from `opStarted` until `opFinished`. `interactive`: the user started it.
/// `shown`: a user's Fetch found this background fetch running and waits on it instead.
#[derive(Debug, Clone)]
pub(crate) struct OpInfo {
    pub(crate) op: u64,
    pub(crate) kind: OpKind,
    pub(crate) repo: Option<u32>,
    pub(crate) label: String,
    pub(crate) percent: Option<u8>,
    /// What git says it's doing: a clone's progress names it.
    pub(crate) phase: Option<String>,
    pub(crate) interactive: bool,
    pub(crate) shown: bool,
    pub(crate) started: Instant,
    pub(crate) stash: Option<(StashStep, String, Instant)>,
    pub(crate) step: Option<ProgressStep>,
}

/// A credential prompt waiting for the user, from `authWaiting` until `authResolved`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct AuthPrompt {
    pub(crate) prompt: u64,
    pub(crate) op: u64,
    repo: Option<u32>,
    pub(crate) text: String,
    pub(crate) secret: bool,
    pub(crate) ssh: Option<SshOffer>,
}

/// One finished operation, for the activity log.
#[derive(Debug, Clone)]
pub(crate) struct ActivityEntry {
    pub(crate) op: u64,
    /// When it finished, in unix ms.
    pub(crate) at_ms: i64,
    pub(crate) kind: OpKind,
    pub(crate) label: String,
    pub(crate) background: bool,
    pub(crate) duration_ms: u64,
    pub(crate) outcome: OpOutcome,
    pub(crate) message: Option<String>,
    pub(crate) command: Option<String>,
    pub(crate) output: Vec<String>,
    pub(crate) remote: Vec<RemoteLine>,
}

#[derive(Debug, Clone)]
pub(crate) struct BgError {
    pub(crate) message: String,
    /// Unix seconds.
    pub(crate) at: i64,
}

#[derive(Default)]
pub(crate) struct Ops {
    pub(crate) ops: HashMap<u64, OpInfo>,
    pub(crate) prompts: Vec<AuthPrompt>,
    /// Newest first.
    pub(crate) errors: Vec<BgError>,
    pub(crate) unread: usize,
    /// Newest first. Shared with the open log, which draws a copy (`sync_activity_shown`) each frame.
    pub(crate) activity: std::rc::Rc<Vec<ActivityEntry>>,
    outputs: HashMap<u64, (Vec<String>, usize)>,
    remotes: HashMap<u64, Vec<RemoteLine>>,
    pub(crate) queues: HashMap<u32, QueueStatePayload>,
    pub(crate) journals: HashMap<(u32, String), JournalState>,
    pub(crate) staging: HashMap<(u32, String), StagingUndoState>,
    /// When the window last drew for an op's progress or output, and whether a draw is due: `draw_op_stream`.
    drawn: Option<Instant>,
    draw_due: bool,
}

/// How often an op's progress and output lines redraw the window, at most: the core's progress tick.
const STREAM_FRAME: std::time::Duration = std::time::Duration::from_millis(100);

impl crate::app::GitVolt {
    /// An op's progress or a line of its output came: the window draws it, at most every `STREAM_FRAME`, with what came
    /// since. A verbose hook or clone sends lines by the hundred a second, and each draw is the whole window's.
    pub(crate) fn draw_op_stream(&mut self, cx: &mut gpui::Context<Self>) {
        if self.ops.draw_due {
            return;
        }
        let wait = self.ops.drawn.map_or(std::time::Duration::ZERO, |t| STREAM_FRAME.saturating_sub(t.elapsed()));
        if wait.is_zero() {
            self.ops.drawn = Some(Instant::now());
            cx.notify();
            return;
        }
        self.ops.draw_due = true;
        let timer = cx.background_executor().timer(wait);
        cx.spawn(async move |this, cx| {
            timer.await;
            this.update(cx, |v, cx| {
                v.ops.draw_due = false;
                v.ops.drawn = Some(Instant::now());
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

impl Ops {
    pub(crate) fn apply(&mut self, e: &AppEvent) {
        match e {
            AppEvent::OpStarted { op, kind, repo, label, interactive } => {
                self.ops.insert(
                    *op,
                    OpInfo {
                        op: *op,
                        kind: *kind,
                        repo: *repo,
                        label: label.clone(),
                        phase: None,
                        percent: None,
                        interactive: *interactive,
                        shown: false,
                        started: Instant::now(),
                        stash: None,
                        step: None,
                    },
                );
            }
            AppEvent::OpProgress { op, percent, step, phase, .. } => {
                if let Some(o) = self.ops.get_mut(op) {
                    o.percent = *percent;
                    o.phase = Some(phase.clone());
                    if step.is_some() {
                        o.step.clone_from(step);
                    }
                }
            }
            AppEvent::OpStashStep { op, step, message } => {
                if let Some(o) = self.ops.get_mut(op) {
                    o.stash = step.map(|s| (s, message.clone(), Instant::now()));
                }
            }
            AppEvent::OpOutput { op, line } => {
                let (lines, size) = self.outputs.entry(*op).or_default();
                if lines.last().is_some_and(|l| l == TRUNCATED) {
                    return;
                }
                // An update of the last line's progress phase replaces it: Activity keeps each phase's last state.
                if let Some(last) =
                    lines.last_mut().filter(|l| progress_phase(l).is_some_and(|p| Some(p) == progress_phase(line)))
                {
                    *size = *size - last.len() + line.len();
                    last.clone_from(line);
                    return;
                }
                *size += line.len() + 1;
                lines.push(if *size > OUTPUT_CAP { TRUNCATED.to_string() } else { line.clone() });
            }
            AppEvent::OpRemote { op, lines } => self.remotes.entry(*op).or_default().extend(lines.iter().cloned()),
            AppEvent::OpFinished { op, kind, outcome, message, command, .. } => {
                let done = self.ops.remove(op);
                let output = self.outputs.remove(op).map_or(Vec::new(), |o| o.0);
                let remote = self.remotes.remove(op).unwrap_or_default();
                // A finished op's askpass child is gone, so a prompt of its would never close.
                self.prompts.retain(|p| p.op != *op);
                // A successful stage or unstage appears only among the commands.
                if *kind == OpKind::Stage && *outcome == OpOutcome::Ok {
                    return;
                }
                let entry = ActivityEntry {
                    op: *op,
                    at_ms: (crate::format::now() * 1000.) as i64,
                    kind: *kind,
                    label: done.as_ref().map_or(String::new(), |d| d.label.clone()),
                    background: done.as_ref().is_some_and(|d| !d.interactive),
                    duration_ms: done.as_ref().map_or(0, |d| d.started.elapsed().as_millis() as u64),
                    outcome: *outcome,
                    message: message.clone(),
                    command: command.clone(),
                    output,
                    remote,
                };
                let activity = std::rc::Rc::make_mut(&mut self.activity);
                activity.insert(0, entry);
                activity.truncate(MAX_ACTIVITY);
            }
            AppEvent::AuthWaiting { prompt, op, repo, text, secret, ssh } => {
                self.prompts.retain(|p| p.prompt != *prompt);
                self.prompts.push(AuthPrompt {
                    prompt: *prompt,
                    op: *op,
                    repo: *repo,
                    text: text.clone(),
                    secret: *secret,
                    ssh: ssh.clone(),
                });
            }
            AppEvent::AuthResolved { prompt } => self.prompts.retain(|p| p.prompt != *prompt),
            AppEvent::QueueChanged { repo, running, queued, stopped } => {
                self.queues.insert(
                    *repo,
                    QueueStatePayload { running: running.clone(), queued: queued.clone(), stopped: stopped.clone() },
                );
            }
            AppEvent::JournalChanged { repo, worktree, state } => {
                self.journals.insert((*repo, worktree.clone()), state.clone());
            }
            _ => {}
        }
    }

    pub(crate) fn push_error(&mut self, message: String) {
        self.errors.insert(0, BgError { message, at: crate::format::now() as i64 });
        self.errors.truncate(MAX_ERRORS);
        self.unread += 1;
    }

    pub(crate) fn journal(&self, repo: u32, worktree: &str) -> Option<&JournalState> {
        let repo = crate::app::core_repo(repo);
        self.journals.get(&(repo, worktree.to_string()))
    }

    pub(crate) fn staging(&self, repo: u32, worktree: &str) -> Option<&StagingUndoState> {
        let repo = crate::app::core_repo(repo);
        self.staging.get(&(repo, worktree.to_string()))
    }

    /// The user's running write (not a fetch or clone).
    pub(crate) fn user_write(&self) -> Option<&OpInfo> {
        self.ops
            .values()
            .filter(|o| o.interactive && o.kind != OpKind::Fetch && o.kind != OpKind::Clone)
            .min_by_key(|o| o.op)
    }

    /// The user's running fetch, or the background one a user's Fetch waits on.
    pub(crate) fn user_fetch(&self) -> Option<&OpInfo> {
        self.ops.values().filter(|o| o.kind == OpKind::Fetch && (o.interactive || o.shown)).min_by_key(|o| o.op)
    }

    pub(crate) fn clone_op(&self) -> Option<&OpInfo> {
        self.ops.values().filter(|o| o.kind == OpKind::Clone).min_by_key(|o| o.op)
    }

    pub(crate) fn show_op(&mut self, op: u64) {
        if let Some(o) = self.ops.get_mut(&op) {
            o.shown = true;
        }
    }

    /// An op of `kind` waits in `repo`'s queue.
    pub(crate) fn queued_kind(&self, repo: u32, kind: OpKind) -> bool {
        let repo = crate::app::core_repo(repo);
        self.queues.get(&repo).is_some_and(|q| q.queued.iter().any(|i| i.kind == kind))
    }
}

/// `Running: push dev`; with others waiting it names them (`Push dev · Rebase and 2 more waiting`);
/// after a failure `Stopped: push dev failed · 2 not run`.
pub(crate) fn chip_text(q: &QueueStatePayload) -> String {
    let n = q.queued.len();
    if let Some(s) = &q.stopped {
        return format!("Stopped: {} failed · {n} not run", s.label);
    }
    let waiting = q.queued.first().map(|f| {
        format!("{}{} waiting", cap(&f.label), if n > 1 { format!(" and {} more", n - 1) } else { String::new() })
    });
    match (&q.running, waiting) {
        (None, w) => w.unwrap_or_default(),
        (Some(r), Some(w)) => format!("{} · {w}", cap(&r.label)),
        (Some(r), None) => format!("Running: {}", r.label),
    }
}

/// The chip's tooltip: with several waiting, every one in order.
pub(crate) fn chip_title(q: &QueueStatePayload) -> String {
    let base = "The action queue: what runs now and what's next";
    if q.queued.len() > 1 {
        format!("{base}. Waiting: {}", q.queued.iter().map(|i| i.label.as_str()).collect::<Vec<_>>().join(", "))
    } else {
        base.into()
    }
}

fn cap(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

pub(crate) fn queue_idle(q: Option<&QueueStatePayload>) -> bool {
    q.is_none_or(|q| q.running.is_none() && q.queued.is_empty() && q.stopped.is_none())
}

/// A rebase's counter.
pub(crate) fn rebase_status(o: &OpInfo) -> Option<String> {
    if o.kind != OpKind::Rebase && o.kind != OpKind::Pull {
        return None;
    }
    let s = o.step.as_ref()?;
    Some(match &s.branch {
        Some(b) => format!("Rebasing {b} ({}/{})…", s.n, s.m),
        None => format!("Rebasing ({}/{})…", s.n, s.m),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gitvolt_core::write::types::{QueueItem, QueueStop};
    use std::prelude::v1::test;

    fn started(op: u64, kind: OpKind, interactive: bool) -> AppEvent {
        AppEvent::OpStarted { op, kind, repo: Some(1), label: "fixture".into(), interactive }
    }

    fn finished(op: u64, kind: OpKind, outcome: OpOutcome) -> AppEvent {
        AppEvent::OpFinished { op, kind, repo: Some(1), outcome, message: None, command: Some("git x".into()) }
    }

    #[test]
    fn a_finished_op_leaves_an_activity_entry_with_its_output() {
        let mut o = Ops::default();
        o.apply(&started(1, OpKind::Commit, true));
        assert!(o.user_write().is_some());
        o.apply(&AppEvent::OpOutput { op: 1, line: "lint: ok".into() });
        o.apply(&finished(1, OpKind::Commit, OpOutcome::Ok));
        assert!(o.user_write().is_none());
        assert_eq!(o.activity[0].output, ["lint: ok"]);
        assert!(!o.activity[0].background);
    }

    #[test]
    fn a_successful_stage_is_not_in_the_activity_log_and_a_failed_one_is() {
        let mut o = Ops::default();
        o.apply(&started(1, OpKind::Stage, true));
        o.apply(&finished(1, OpKind::Stage, OpOutcome::Ok));
        assert!(o.activity.is_empty());
        o.apply(&started(2, OpKind::Stage, true));
        o.apply(&finished(2, OpKind::Stage, OpOutcome::Failed));
        assert_eq!(o.activity.len(), 1);
    }

    #[test]
    fn a_finished_op_takes_its_prompt_with_it() {
        let mut o = Ops::default();
        o.apply(&started(1, OpKind::Push, true));
        o.apply(&AppEvent::AuthWaiting {
            prompt: 7,
            op: 1,
            repo: Some(1),
            text: "Password: ".into(),
            secret: true,
            ssh: None,
        });
        assert_eq!(o.prompts.len(), 1);
        o.apply(&finished(1, OpKind::Push, OpOutcome::Failed));
        assert!(o.prompts.is_empty());
    }

    #[test]
    fn a_progress_phase_keeps_its_last_update_only() {
        let mut o = Ops::default();
        o.apply(&started(1, OpKind::Push, true));
        for l in [
            "To x",
            "Counting objects:   2% (1/44)",
            "Counting objects:  50% (22/44)",
            "Counting objects: 100% (44/44), done.",
            "Writing objects:  10% (1/9)",
            "Writing objects: 100% (9/9), done.",
            "lint: ok",
        ] {
            o.apply(&AppEvent::OpOutput { op: 1, line: l.into() });
        }
        o.apply(&finished(1, OpKind::Push, OpOutcome::Ok));
        assert_eq!(
            o.activity[0].output,
            ["To x", "Counting objects: 100% (44/44), done.", "Writing objects: 100% (9/9), done.", "lint: ok"]
        );
        assert_eq!(progress_phase("remote: Compressing objects:  50% (1/2)"), Some("remote: Compressing objects"));
        assert_eq!(progress_phase("Note: 100% of it"), None);
    }

    #[test]
    fn the_output_stops_at_the_cap_once() {
        let mut o = Ops::default();
        o.apply(&started(1, OpKind::Commit, true));
        for _ in 0..3 {
            o.apply(&AppEvent::OpOutput { op: 1, line: "x".repeat(OUTPUT_CAP / 2) });
        }
        o.apply(&AppEvent::OpOutput { op: 1, line: "more".into() });
        o.apply(&finished(1, OpKind::Commit, OpOutcome::Ok));
        assert_eq!(o.activity[0].output.last().map(String::as_str), Some(TRUNCATED));
        assert_eq!(o.activity[0].output.iter().filter(|l| *l == TRUNCATED).count(), 1);
    }

    #[test]
    fn the_queue_chip_says_what_runs_what_waits_and_what_stopped() {
        let item = |label: &str| QueueItem { id: 1, label: label.into(), kind: OpKind::Push, op: 1 };
        let q =
            |running: Option<QueueItem>, queued: Vec<QueueItem>| QueueStatePayload { running, queued, stopped: None };
        assert_eq!(
            chip_text(&q(Some(item("push dev")), vec![item("b"), item("c")])),
            "Push dev · B and 1 more waiting"
        );
        assert_eq!(chip_text(&q(Some(item("push dev")), vec![item("rebase")])), "Push dev · Rebase waiting");
        assert_eq!(chip_text(&q(Some(item("push dev")), vec![])), "Running: push dev");
        assert_eq!(chip_text(&q(None, vec![item("b")])), "B waiting");
        assert_eq!(chip_title(&q(None, vec![item("b")])), "The action queue: what runs now and what's next");
        assert_eq!(
            chip_title(&q(Some(item("push dev")), vec![item("b"), item("c")])),
            "The action queue: what runs now and what's next. Waiting: b, c"
        );
        assert_eq!(
            chip_text(&QueueStatePayload {
                running: None,
                queued: vec![item("a")],
                stopped: Some(QueueStop { label: "push dev".into(), message: "m".into() })
            }),
            "Stopped: push dev failed · 1 not run"
        );
        assert!(queue_idle(Some(&QueueStatePayload::default())));
    }
}
