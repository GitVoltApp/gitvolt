//! Rebase.
//!
//! A long rebase must not crawl (no hooks wrapper through `core.hooksPath`, no store dispatch
//! per commit, no stage-all autostash, no full reload under a spinner), so GitVolt runs one
//! native `git rebase`:
//! - no `--exec`, no `--force-rebase`, no sequence editor (`GIT_EDITOR=true` from the write env);
//! - no replay in gix, and `core.hooksPath` is never touched: git runs the user's hooks itself;
//! - its stderr is drained continuously (`git.rs`), and the progress tap coalesces
//!   `Rebasing (n/m)` to one event per ~100 ms. Nothing of GitVolt's sits between two commits.
//!
//! The UI follows each pick through the tap, not the watcher: the watcher's git-dir watch isn't
//! recursive, so `rebase-merge/msgnum` rewrites never fire, and the write's watcher hold mutes
//! the rest. Every tick carries the latest step (`opProgress.step`), and the tap polls HEAD's
//! file every 40 ms while git runs, sending `refsUpdated` when it moved, so the graph shows each
//! pick's commit as it lands.

use crate::api::{Api, blocking};
use crate::error::{GbError, GbErrorKind, gix_err, short_ref};
use crate::events::{AppEvent, ChangeKind, OpKind};
use crate::git::{GitInvocation, GitOutput};
use crate::in_progress::InProgress;
use crate::journal::autostash::{AutostashRule, AutostashSpec};
use crate::journal::{PausedKind, RefMove, UndoKind};
use crate::write::integrate::{BranchLabel, IntegrateOutcome, branch_sets, lossy_among, lossy_message, merges_in};
use crate::write::progress;
use crate::write::types::{Confirm, WriteResult};
use crate::write::{Pause, Plan, Pre, WriteCx, WriteIntent, is_ancestor, run_write};
use gix::ObjectId;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use ts_rs::TS;

/// The HEAD poll (`progress::HEAD_POLL`, while git runs): when HEAD moved since the last poll,
/// every tab of the repository reloads its graph (`refsUpdated`), so each pick's commit appears
/// and the rebasing chip moves. A read of HEAD's file (and a loose branch ref): no repository
/// open, lock or git process per poll.
fn head_ticker(
    bus: crate::events::EventBus,
    ids: Vec<u32>,
    root: &Path,
    head: Option<String>,
) -> impl FnMut() + Send + 'static {
    let dirs = gix::open(root).ok().map(|r| (r.git_dir().to_path_buf(), r.common_dir().to_path_buf()));
    let root = root.to_path_buf();
    let mut last = head;
    move || {
        let now = match &dirs {
            Some((git_dir, common)) => read_head(git_dir, common).or_else(|| head_oid(&root)),
            None => head_oid(&root),
        };
        if now != last {
            last = now;
            for id in &ids {
                bus.emit(AppEvent::RefsUpdated { repo: *id });
            }
        }
    }
}

/// HEAD's commit from its file: detached (as through a rebase) it's the oid itself, on a
/// branch the branch's loose ref. `None` for anything else (a packed ref): ask gix.
fn read_head(git_dir: &Path, common: &Path) -> Option<String> {
    let hex =
        |s: &str| Some(s.trim().to_string()).filter(|s| s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit()));
    let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
    match head.trim().strip_prefix("ref: ") {
        Some(name) => hex(&std::fs::read_to_string(common.join(name)).ok()?),
        None => hex(&head),
    }
}

fn head_oid(root: &Path) -> Option<String> {
    gix::open(root).ok()?.head_id().ok().map(|id| id.to_string())
}

fn oid(hex: &str) -> Option<ObjectId> {
    ObjectId::from_hex(hex.as_bytes()).ok()
}

/// One `git rebase …` (start, `--continue` or `--skip`) through the progress tap.
/// - Stopped on conflicts (or by a failing hook or signer, or at an `edit` stop, which git exits
///   0 from), it pauses: `cx.paused` names
///   `target` for the banner, and records the `onto` git stopped with, which settle judges
///   completion against.
/// - A Cancel of a rebase it started aborts it: `rebase --abort` puts the branch
///   back, and step 8 restores the autostash, so a Cancel leaves the repository as it was. A
///   Cancel of a Continue or Skip leaves the rebase paused where git stopped, as the banner then
///   shows (the user's resolutions aren't thrown away).
/// - Done counts the commits from the history, not git's counter (which counts `update-ref`
///   steps too): those the branch has beyond `onto`, or for a branch that was behind
///   it, the ones it fast-forwarded by: one `rev-list --count` (the counter also
///   counts dropped picks).
///
/// `onto`: the target's oid, when the caller has it (the start resolved it in `plan`). `envs`:
/// extra environment for git (the interactive rebase's sequence editor). A stop that came
/// with git failing (a conflict, a failed `exec`) leaves git's error in `failed`
/// (a reword script's hook output).
pub(crate) async fn run_rebase_stop(
    cx: &mut WriteCx<'_>,
    args: Vec<String>,
    target: &str,
    onto: Option<ObjectId>,
    envs: Vec<(std::ffi::OsString, std::ffi::OsString)>,
    failed: &mut Option<GbError>,
) -> Result<IntegrateOutcome, GbError> {
    // Preflight read both, under this lock: no git process, no repository open.
    let head_before = cx.before.head.oid.clone();
    let resumed = cx.before.in_progress == Some("rebase");
    let onto = match onto {
        Some(o) => Some(o),
        None if resumed => match crate::in_progress::read(cx.root).ok().flatten() {
            Some(InProgress::Rebase { onto, .. }) => oid(&onto),
            _ => None,
        },
        None => gix::open(cx.root).ok().and_then(|r| r.rev_parse_single(target).ok().map(|t| t.detach())),
    };
    let ticker = head_ticker(cx.api.bus.clone(), cx.api.repo_writes(cx.h).ids(), cx.root, head_before.clone());
    // The branch the status bar names: HEAD's, or (a Continue, HEAD detached) the one being rebased.
    let branch = cx.before.head.branch.clone().or_else(|| match crate::in_progress::read(cx.root).ok().flatten() {
        Some(InProgress::Rebase { head_name, .. }) => {
            Some(head_name.strip_prefix("refs/heads/").unwrap_or(&head_name).to_string())
        }
        _ => None,
    });
    let tap = progress::tap(cx.api.bus.clone(), cx.op.id, "Rebasing", branch, cx.output(), progress::HEAD_POLL, ticker);
    let inv = cx.git_to(args, tap.tx.clone()).envs(envs);
    let res = cx.run_git(inv).await;
    let last = tap.finish().await;
    for k in [ChangeKind::Worktree, ChangeKind::Index, ChangeKind::Head, ChangeKind::Refs, ChangeKind::State] {
        cx.touch(k);
    }
    // A Cancel that landed once git was past its last pick (its state gone, HEAD back on the
    // moved branch: in `git maintenance`, say) stopped nothing: the rebase is done.
    let res = match res {
        Err(e)
            if !resumed
                && (e.kind == GbErrorKind::Cancelled || cx.op.cancel.is_cancelled())
                && finished(cx.root, head_before.as_deref()).await =>
        {
            Ok(GitOutput { stdout: Vec::new(), stderr: String::new(), command_id: e.command_id.unwrap_or_default() })
        }
        res => res,
    };
    // An `edit` stop (or a `break`) exits 0 with the rebase still in progress: it's a
    // pause, never a completion.
    // A state that can't be read after exit 0 isn't taken for a completion either.
    let stopped = match &res {
        Ok(_) => match crate::in_progress::read(cx.root) {
            Ok(Some(InProgress::Rebase { conflicted, onto, .. })) => Some((conflicted, onto)),
            Ok(_) => None,
            Err(e) => {
                tracing::warn!(target: "gitvolt_core::write", "reading the rebase's state after it ran: {e}");
                Some((0, onto.map(|o| o.to_string()).unwrap_or_default()))
            }
        },
        Err(_) => None,
    };
    if let Some((conflicted, onto)) = stopped {
        cx.paused = Some(Pause {
            kind: PausedKind::Rebase,
            target: target.to_string(),
            target_oid: Some(onto).filter(|o| !o.is_empty()),
            put_back: Vec::new(),
            picked: Vec::new(),
            irebase: None,
        });
        return Ok(IntegrateOutcome::Stopped { kind: PausedKind::Rebase, files: conflicted, warning: None });
    }
    match res {
        Ok(_) => {
            let root = cx.root.to_path_buf();
            let old = head_before.as_deref().and_then(oid);
            // git printed picks: not a fast-forward, so no ancestry check is needed.
            let picked = last.is_some();
            let (new, ff) = blocking(move || {
                let repo = gix::open(&root).map_err(gix_err)?;
                let new = repo.head_id().ok().map(|id| id.detach());
                let ff = match (old, onto) {
                    (Some(o), Some(t)) if !resumed && !picked && new != old => is_ancestor(&repo, o, t).then_some(o),
                    _ => None,
                };
                Ok((new, ff))
            })
            .await?;
            if !resumed && new == old {
                return Ok(IntegrateOutcome::UP_TO_DATE);
            }
            let (Some(new), Some(from)) = (new, ff.or(onto)) else { return Ok(IntegrateOutcome::done(0, false)) };
            // From the history, not git's counter, which also counts the picks it
            // dropped ("patch contents already upstream") and `update-ref` steps. One short
            // read, where a walk here would cost a debug build ~10 ms.
            let commits =
                crate::write::precheck::commits_not_in(&cx.api.cli, cx.root, &new.to_string(), &from.to_string())
                    .await?;
            Ok(IntegrateOutcome::done(commits, ff.is_some()))
        }
        Err(e) => {
            let cancelled = e.kind == GbErrorKind::Cancelled || cx.op.cancel.is_cancelled();
            let mut e = e;
            if cancelled
                && !resumed
                && matches!(crate::in_progress::read(cx.root).ok().flatten(), Some(InProgress::Rebase { .. }))
            {
                // Its own invocation: the op's cancel token has fired.
                let abort = GitInvocation::write(&cx.token, cx.root, ["rebase", "--abort"])
                    .detach_terminal()
                    .stream_stderr(cx.output());
                match cx.api.cli.run(abort).await {
                    Ok(_) => return Err(e),
                    // Stopped as it was writing its state, before it moved anything: `--abort`
                    // can't read that state, and `--quit` drops it.
                    Err(_) if unstarted(cx.root).await && quit(cx).await => return Err(e),
                    // Still in progress, so it pauses below: the autostash stays
                    // (never restored into a rebase), and the banner offers Continue and Abort.
                    Err(a) => {
                        e = GbError::new(
                            a.kind,
                            format!(
                                "Cancelled, but the rebase couldn't be aborted ({}): it's paused, so Continue or Abort it",
                                a.message
                            ),
                        )
                    }
                }
            }
            match crate::in_progress::read(cx.root).ok().flatten() {
                Some(InProgress::Rebase { .. }) if cancelled && resumed => Err(e),
                Some(InProgress::Rebase { conflicted, onto, .. }) => {
                    cx.paused = Some(Pause {
                        kind: PausedKind::Rebase,
                        target: target.to_string(),
                        target_oid: Some(onto).filter(|o| !o.is_empty()),
                        put_back: Vec::new(),
                        picked: Vec::new(),
                        irebase: None,
                    });
                    if cancelled {
                        Err(e)
                    } else {
                        // A stop with no conflict is git failing at something else (the
                        // signer, a hook, an `exec`): its message goes with the stop.
                        let warning = if conflicted == 0 { Some(stop_reason(cx, &e).await) } else { None };
                        *failed = Some(e);
                        Ok(IntegrateOutcome::Stopped { kind: PausedKind::Rebase, files: conflicted, warning })
                    }
                }
                _ => Err(pre_rebase_refused(e)),
            }
        }
    }
}

/// Nothing in progress, and HEAD on a branch, moved from `before`: a rebase that completed.
async fn finished(root: &Path, before: Option<&str>) -> bool {
    let (root, before) = (root.to_path_buf(), before.map(str::to_string));
    blocking(move || {
        if crate::in_progress::read(&root)?.is_some() {
            return Ok(false);
        }
        let repo = gix::open(&root).map_err(gix_err)?;
        let attached = repo.head_name().ok().flatten().is_some();
        Ok(attached && repo.head_id().ok().map(|id| id.to_string()) != before)
    })
    .await
    .unwrap_or(false)
}

/// A rebase whose state git hadn't finished writing: its first three files (`head-name`,
/// `onto`, `orig-head`, which `--abort` reads), written before its todo and its first checkout.
async fn unstarted(root: &Path) -> bool {
    let root = root.to_path_buf();
    blocking(move || {
        let git_dir = gix::open(&root).map_err(gix_err)?.git_dir().to_path_buf();
        let written = |f: PathBuf| std::fs::read_to_string(f).is_ok_and(|s| !s.trim().is_empty());
        Ok(["rebase-merge", "rebase-apply"]
            .iter()
            .map(|d| git_dir.join(d))
            .any(|d| d.is_dir() && ["head-name", "onto", "orig-head"].iter().any(|f| !written(d.join(f)))))
    })
    .await
    .unwrap_or(false)
}

/// `git rebase --quit`, under no cancel token (the op's has fired); `true` once it's done.
async fn quit(cx: &WriteCx<'_>) -> bool {
    let inv =
        GitInvocation::write(&cx.token, cx.root, ["rebase", "--quit"]).detach_terminal().stream_stderr(cx.output());
    cx.api.cli.run(inv).await.is_ok()
}

/// Why a rebase stopped without a conflict, for the toast ("The rebase stopped: gpg
/// failed to sign the data: …").
/// git's refusal of unstaged changes goes to stdout: an exit status alone is named here.
async fn stop_reason(cx: &WriteCx<'_>, e: &GbError) -> String {
    let said = e.message.trim().trim_end_matches('.');
    if said.starts_with("git exited with status") {
        let unstaged = cx
            .api
            .cli
            .run(GitInvocation::new(cx.root, ["diff", "--name-only", "-z"]))
            .await
            .is_ok_and(|o| !o.stdout.is_empty());
        if unstaged {
            return "The rebase stopped: it can't go on with unstaged changes. Stage or discard them, then Continue"
                .to_string();
        }
    }
    format!("The rebase stopped: {said}")
}

/// A pick whose commit never happened, and that git's own `--continue` can't go on from
/// ("you have staged changes": no stop, so no message to commit them with). Only in a rebase
/// GitVolt started (its callers check): a terminal's rebase is git's alone. Two ways in, each
/// recognised only by git's own evidence naming the commit:
/// - the commit failed (the signer, a hook): git put the line back on top of the todo
///   ("rescheduled"), its result staged; `REBASE_HEAD` names that commit, and `done` already
///   ends with the same line;
/// - the write was cancelled while git committed (a signer that never returned): `done` ends with
///   the line, the todo doesn't start with it, and HEAD isn't its commit (`head_is_pick_of`).
///
/// Never at a stop git made itself (`stopped-sha`: a conflict; `amend`: an Edit stop), nor at a
/// `break` or a failed `exec` (their `done` line replays nothing).
///
/// git 2.56 and later never reschedule a failed commit: they stop as at a conflict
/// (`stopped-sha`, the commit's message in `rebase-merge/message`), and their own `--continue`
/// commits what's staged. Only the cancelled case is left to recognise there.
struct FailedPick {
    merge: std::path::PathBuf,
    oid: String,
    /// The todo line (`pick <oid> # …`).
    line: String,
    /// Already in `done` (the cancelled case); else on top of the todo.
    interrupted: bool,
    staged: bool,
    /// The index holds exactly the pick's result, or nothing: resetting it loses nothing.
    exact: bool,
}

fn first_command(text: &str) -> Option<&str> {
    text.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#'))
}

fn last_command(text: &str) -> Option<&str> {
    text.lines().map(str::trim).rfind(|l| !l.is_empty() && !l.starts_with('#'))
}

/// Two spellings of one commit (a todo may abbreviate it).
fn same_commit(a: &str, b: &str) -> bool {
    a.len().min(b.len()) >= 7 && (a.starts_with(b) || b.starts_with(a))
}

async fn failed_pick(cx: &WriteCx<'_>) -> Result<Option<FailedPick>, GbError> {
    let root = cx.root.to_path_buf();
    let git_dir = blocking(move || Ok(gix::open(&root).map_err(gix_err)?.git_dir().to_path_buf())).await?;
    let merge = git_dir.join("rebase-merge");
    if !merge.is_dir() || merge.join("stopped-sha").exists() || merge.join("amend").exists() {
        return Ok(None);
    }
    let todo = std::fs::read_to_string(merge.join("git-rebase-todo")).unwrap_or_default();
    let done = std::fs::read_to_string(merge.join("done")).unwrap_or_default();
    let rebase_head = std::fs::read_to_string(git_dir.join("REBASE_HEAD")).unwrap_or_default().trim().to_string();
    let (first, last) = (first_command(&todo), last_command(&done));
    let staged = !cx
        .api
        .cli
        .run(GitInvocation::new(cx.root, ["diff", "--cached", "--name-only", "-z"]))
        .await?
        .stdout
        .is_empty();
    // Rescheduled: git's own evidence names the commit.
    if let Some(line) = first
        && let Some(oid) = replayed(line, true)
        && (same_commit(&rebase_head, &oid) || last == Some(line))
    {
        let exact = !staged || pick_result_staged(cx, &oid).await;
        return Ok(Some(FailedPick { line: line.to_string(), oid, interrupted: false, staged, exact, merge }));
    }
    // Interrupted: HEAD isn't its commit, and the index holds nothing else.
    if let Some(line) = last
        && first != Some(line)
        && let Some(oid) = replayed(line, false)
        && !head_is_pick_of(cx, &oid).await
        && (!staged || pick_result_staged(cx, &oid).await)
    {
        return Ok(Some(FailedPick { line: line.to_string(), oid, interrupted: true, staged, exact: true, merge }));
    }
    Ok(None)
}

/// Writes a sequencer file whole or not at all: a temporary file next to it, then a rename.
fn write_state(path: &Path, text: &str) -> Result<(), GbError> {
    let io = |e: std::io::Error| GbError::new(GbErrorKind::Io, format!("{}: {e}", path.display()));
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = path.with_file_name(format!(".{name}.gitvolt-tmp"));
    std::fs::write(&tmp, text).map_err(io)?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        io(e)
    })
}

/// `text` without its last line equal to `line` (and anything after it).
fn without_last(text: &str, line: &str) -> String {
    let mut kept: Vec<&str> = text.lines().collect();
    while kept.last().is_some_and(|l| l.trim() != line) {
        kept.pop();
    }
    kept.pop();
    kept.iter().map(|l| format!("{l}\n")).collect()
}

/// `text` with its first (`first`) or last line equal to `from` replaced by `to`.
fn replace_line(text: &str, from: &str, to: &str, first: bool) -> Option<String> {
    let lines: Vec<&str> = text.lines().collect();
    let at =
        if first { lines.iter().position(|l| l.trim() == from) } else { lines.iter().rposition(|l| l.trim() == from) }?;
    Some(lines.iter().enumerate().map(|(i, l)| format!("{}\n", if i == at { to } else { l })).collect())
}

/// The line as an `edit` (git stops right after its commit), for a typed message: `pick`,
/// `edit` and `reword` lines; `None` for any other command.
fn as_edit(line: &str) -> Option<String> {
    let (cmd, rest) = line.split_once(char::is_whitespace)?;
    ["pick", "p", "edit", "e", "reword", "r"].contains(&cmd).then(|| format!("edit {rest}"))
}

/// Unstages the failed pick's result first (`reset --merge`: unstaged changes kept), only when
/// `exact`. A refusal (a file changed both staged and unstaged) changes nothing.
async fn unstage_pick(cx: &mut WriteCx<'_>, f: &FailedPick) -> Result<(), GbError> {
    if f.staged && f.exact {
        let inv = cx.git(["reset", "-q", "--merge", "HEAD"]);
        cx.run_git(inv).await.map_err(|e| GbError::new(GbErrorKind::InvalidInput, format!("The failed commit's changes couldn't be unstaged ({}). Stage or discard your own changes to those files first", e.message.trim_end_matches('.'))))?;
        cx.touch(ChangeKind::Index);
        cx.touch(ChangeKind::Worktree);
    }
    Ok(())
}

/// Continue: the failed pick's result is unstaged, then its line goes back on top of the todo,
/// so git picks it again. Only when `exact`: anything else staged (the user's own) is left for
/// git's refusal. `stop`: the user typed a message for it, so the line goes back as `edit` (git
/// stops right after the commit, for the message to be amended in: `typed_message_at_stop`).
async fn retry_failed_commit(cx: &mut WriteCx<'_>, stop: bool) -> Result<Option<Repicked>, GbError> {
    let Some(f) = failed_pick(cx).await?.filter(|f| f.exact) else { return Ok(None) };
    tracing::info!(target: "gitvolt_core::write", "the rebase's commit of {} never happened: picking it again", f.oid);
    let edit = as_edit(&f.line).filter(|_| stop);
    let line = edit.clone().unwrap_or_else(|| f.line.clone());
    unstage_pick(cx, &f).await?;
    let todo_path = f.merge.join("git-rebase-todo");
    let todo = std::fs::read_to_string(&todo_path).unwrap_or_default();
    if f.interrupted {
        let done_path = f.merge.join("done");
        let done = std::fs::read_to_string(&done_path).unwrap_or_default();
        write_state(&todo_path, &format!("{line}\n{todo}"))?;
        write_state(&done_path, &without_last(&done, &f.line))?;
        cx.touch(ChangeKind::State);
    } else if let Some(text) = edit.as_ref().and_then(|e| replace_line(&todo, &f.line, e, true)) {
        write_state(&todo_path, &text)?;
        cx.touch(ChangeKind::State);
    }
    Ok(edit.map(|as_edit| Repicked { line: f.line.clone(), as_edit }))
}

/// A failed pick `retry_failed_commit` put back as `edit` for a typed message.
struct Repicked {
    /// Its own todo line (`pick <oid> …`, `edit …`, `reword …`).
    line: String,
    /// As put back (`edit <oid> …`).
    as_edit: String,
}

impl Repicked {
    fn was_edit(&self) -> bool {
        self.line == self.as_edit
    }

    /// The `edit` line gets its own command back wherever git left it (the todo's top when the
    /// pick failed again; `done`'s end when a cancel or a failed amend stopped the write), so no
    /// Edit stop is left that the user never asked for.
    fn restore(&self, root: &Path) {
        if self.was_edit() {
            return;
        }
        let Ok(repo) = gix::open(root) else { return };
        let merge = repo.git_dir().join("rebase-merge");
        for (name, first) in [("git-rebase-todo", true), ("done", false)] {
            let path = merge.join(name);
            let Ok(text) = std::fs::read_to_string(&path) else { continue };
            let at = if first { first_command(&text) } else { last_command(&text) };
            if at != Some(self.as_edit.as_str()) {
                continue;
            }
            if let Some(fixed) = replace_line(&text, &self.as_edit, &self.line, first)
                && let Err(e) = write_state(&path, &fixed)
            {
                tracing::warn!(target: "gitvolt_core::write", "putting the failed pick's own command back: {e}");
            }
        }
    }
}

/// Skip: the failed pick's result is unstaged first, then its line is dropped from the todo
/// (`done` keeps it, as git's own skip does); then `--continue` goes on with the next line
/// (git's `--skip` would pick it again). The user's own staged changes are never thrown away:
/// Skip refuses. `true`: it was one.
async fn skip_failed_commit(cx: &mut WriteCx<'_>) -> Result<bool, GbError> {
    let Some(f) = failed_pick(cx).await? else { return Ok(false) };
    if !f.exact {
        return Err(GbError::new(
            GbErrorKind::InvalidInput,
            "Skip would also throw away changes you staged yourself. Unstage them first",
        ));
    }
    if replayed(&f.line, false).is_none() {
        return Ok(false); // a fixup or squash: git's own skip
    }
    tracing::info!(target: "gitvolt_core::write", "skipping the rebase's failed commit of {}", f.oid);
    unstage_pick(cx, &f).await?;
    if !f.interrupted {
        let (todo_path, done_path) = (f.merge.join("git-rebase-todo"), f.merge.join("done"));
        let todo = std::fs::read_to_string(&todo_path).unwrap_or_default();
        let done = std::fs::read_to_string(&done_path).unwrap_or_default();
        if last_command(&done) != Some(f.line.as_str()) {
            write_state(
                &done_path,
                &format!("{done}{}{}\n", if done.is_empty() || done.ends_with('\n') { "" } else { "\n" }, f.line),
            )?;
        }
        let mut lines: Vec<&str> = todo.lines().collect();
        if let Some(i) = lines.iter().position(|l| l.trim() == f.line) {
            lines.remove(i);
        }
        write_state(&todo_path, &lines.iter().map(|l| format!("{l}\n")).collect::<String>())?;
    }
    let _ = std::fs::remove_file(f.merge.join("author-script"));
    cx.touch(ChangeKind::State);
    Ok(true)
}

/// After a Continue that re-picked a failed commit as `edit` (`retry_failed_commit`): at its stop,
/// the typed message is amended in (the guarded `--only` amend of `use_message`), and git's
/// `amend` names the new commit. `false`: not at that stop (the pick failed again, a conflict).
async fn typed_message_at_stop(cx: &mut WriteCx<'_>, message: &str) -> Result<bool, GbError> {
    let root = cx.root.to_path_buf();
    let git_dir = blocking(move || Ok(gix::open(&root).map_err(gix_err)?.git_dir().to_path_buf())).await?;
    if !git_dir.join("rebase-merge/amend").exists() {
        return Ok(false);
    }
    use_message(cx, message).await?;
    let root = cx.root.to_path_buf();
    let head = blocking(move || Ok(gix::open(&root).map_err(gix_err)?.head_id().map_err(gix_err)?.to_string())).await?;
    write_state(&git_dir.join("rebase-merge/amend"), &format!("{head}\n"))?;
    crate::write::irebase::run::refused_message_applied(&git_dir);
    Ok(true)
}

/// A todo line's commit, if it replays one: `pick`, `edit`, `reword`, and (only `fixups`) a
/// `fixup [-C|-c]` or `squash`, whose interrupted amend can't be told from a done one.
fn replayed(line: &str, fixups: bool) -> Option<String> {
    let mut words = line.split_whitespace();
    let cmd = words.next()?;
    let pick = ["pick", "p", "edit", "e", "reword", "r"].contains(&cmd);
    if !(pick || fixups && ["fixup", "f", "squash", "s"].contains(&cmd)) {
        return None;
    }
    let oid = words.find(|w| !w.starts_with('-'))?;
    (oid.len() >= 7 && oid.bytes().all(|b| b.is_ascii_hexdigit())).then(|| oid.to_string())
}

/// HEAD is `oid` picked: the same author (name, email and date, which a pick keeps) and the tree
/// picking `oid` onto HEAD's parent makes (two commits of one author in the same second aren't
/// taken for each other). Unreadable counts as picked (nothing is replayed again).
async fn head_is_pick_of(cx: &WriteCx<'_>, oid: &str) -> bool {
    let (root, id) = (cx.root.to_path_buf(), oid.to_string());
    let same_author = blocking(move || {
        let repo = gix::open(&root).map_err(gix_err)?;
        let author = |id: ObjectId| -> Result<String, GbError> {
            let c = repo.find_commit(id).map_err(gix_err)?;
            let a = c.author().map_err(gix_err)?;
            Ok(format!("{} <{}> {}", a.name, a.email, a.time))
        };
        let picked = repo.rev_parse_single(id.as_str()).map_err(gix_err)?.detach();
        let head = repo.head_id().map_err(gix_err)?.detach();
        Ok(author(head)? == author(picked)?)
    })
    .await
    .unwrap_or(true);
    if !same_author {
        return false;
    }
    let run = |args: Vec<String>| async move {
        cx.api
            .cli
            .run(GitInvocation::new(cx.root, args))
            .await
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).lines().next().unwrap_or_default().trim().to_string())
    };
    let picked = run(vec![
        "merge-tree".into(),
        "--write-tree".into(),
        "--merge-base".into(),
        format!("{oid}^"),
        "HEAD^".into(),
        oid.to_string(),
    ])
    .await;
    let head = run(vec!["rev-parse".into(), "HEAD^{tree}".into()]).await;
    match (picked, head) {
        (Some(p), Some(h)) if !p.is_empty() && !h.is_empty() => p == h,
        _ => true,
    }
}

/// The index holds exactly what picking `oid` onto HEAD makes (git's merge, no conflict).
async fn pick_result_staged(cx: &WriteCx<'_>, oid: &str) -> bool {
    let Ok(out) = cx
        .api
        .cli
        .run(GitInvocation::new(
            cx.root,
            ["merge-tree", "--write-tree", "--merge-base", &format!("{oid}^"), "HEAD", oid],
        ))
        .await
    else {
        return false;
    };
    let tree = String::from_utf8_lossy(&out.stdout).lines().next().unwrap_or_default().trim().to_string();
    if tree.is_empty() {
        return false;
    }
    cx.api
        .cli
        .run(GitInvocation::new(cx.root, ["diff", "--cached", "--name-only", "-z", &tree]))
        .await
        .is_ok_and(|o| o.stdout.is_empty())
}

/// Git keeps a rebase's signing from its start (`rebase-merge/gpg_sign_opt`, `-S` from
/// `commit.gpgsign`), so turning signing off at a stop changed nothing. For a rebase GitVolt
/// started (it never passes `-S` itself), a plain `-S` goes once `commit.gpgsign` is explicitly
/// `false`. On with no file, git's sequencer reads `commit.gpgsign` itself.
async fn sign_as_configured(cx: &WriteCx<'_>) -> Result<(), GbError> {
    let root = cx.root.to_path_buf();
    let git_dir = blocking(move || Ok(gix::open(&root).map_err(gix_err)?.git_dir().to_path_buf())).await?;
    let opt = git_dir.join("rebase-merge").join("gpg_sign_opt");
    if std::fs::read_to_string(&opt).map(|s| s.trim() != "-S").unwrap_or(true) {
        return Ok(());
    }
    // Only an explicit `false`: unset, or `true` from an include that doesn't match
    // on the rebase's detached HEAD (`includeIf "onbranch:…"`), keeps git's `-S`.
    let out =
        cx.api.cli.run(GitInvocation::new(cx.root, ["config", "--bool", "--get", "commit.gpgsign"]).ok_exit(1)).await?;
    if String::from_utf8_lossy(&out.stdout).trim() != "false" {
        return Ok(());
    }
    tracing::info!(target: "gitvolt_core::write", "commit.gpgsign is off now: the rebase stops signing");
    std::fs::remove_file(&opt).map_err(|e| GbError::new(GbErrorKind::Io, format!("{}: {e}", opt.display())))
}

/// `run_rebase_stop`, git's environment as the write sets it.
pub(crate) async fn run_rebase(
    cx: &mut WriteCx<'_>,
    args: Vec<String>,
    target: &str,
    onto: Option<ObjectId>,
) -> Result<IntegrateOutcome, GbError> {
    run_rebase_stop(cx, args, target, onto, Vec::new(), &mut None).await
}

/// A rebase isn't traced (`traces_hooks`): `pre-rebase`, the one hook that refuses a rebase
/// without stopping in it, is named from git's own message.
fn pre_rebase_refused(e: GbError) -> GbError {
    if e.kind == GbErrorKind::Cancelled || !e.stderr.as_deref().is_some_and(|s| s.contains("pre-rebase hook refused")) {
        return e;
    }
    let first = e.stderr.as_deref().and_then(|s| s.lines().map(str::trim).find(|l| !l.is_empty())).map(str::to_string);
    GbError {
        kind: GbErrorKind::HookFailed,
        message: first.unwrap_or_else(|| "pre-rebase hook failed".into()),
        detail: Some(crate::error::ErrorDetail::Hook { hook: "pre-rebase".into() }),
        ..e
    }
}

/// What `--update-refs` moves, read when the op runs (under the lock): the stacked
/// branches, and the ones it would move too but mustn't (merged in, or siblings at the
/// branch's own tip). Neither holds a branch checked out in any worktree: git never moves those.
async fn update_ref_sets(
    cx: &WriteCx<'_>,
    branch: &str,
    target: ObjectId,
) -> Result<(Vec<(String, ObjectId)>, Vec<(String, ObjectId)>), GbError> {
    let out: std::collections::HashSet<String> =
        crate::worktree::list_worktrees(cx.root).await?.into_iter().filter_map(|w| w.branch).collect();
    let (root, branch) = (cx.root.to_path_buf(), branch.to_string());
    blocking(move || {
        let repo = gix::open(&root).map_err(gix_err)?;
        let sets = branch_sets(&repo, &branch, target)?;
        let free = |v: Vec<(String, ObjectId)>| v.into_iter().filter(|(n, _)| !out.contains(n)).collect::<Vec<_>>();
        let keep = sets.merged_in.into_iter().chain(sets.siblings).collect();
        Ok((free(sets.stacked), free(keep)))
    })
    .await
}

/// A stopped rebase won't move the kept branches (merged in, siblings) at its end: they leave git's
/// `rebase-merge/update-refs` (one `ref`, `before`, `after` line triple per ref, which git reads
/// back when the rebase ends). Only a file of that exact shape (whole triples, a ref
/// name then two hex oids) is edited. Anything else is left alone, and the Continue or Skip that
/// ends the rebase moves the branches back instead (`PausedOp::put_back`, `put_back`).
/// `false`: the file was left alone.
fn drop_update_refs(root: &Path, keep: &[(String, ObjectId)]) -> Result<bool, GbError> {
    let repo = gix::open(root).map_err(gix_err)?;
    let path = repo.git_dir().join("rebase-merge/update-refs");
    let Ok(text) = std::fs::read_to_string(&path) else { return Ok(true) };
    let Some(kept) = pruned_update_refs(&text, keep) else {
        tracing::warn!(target: "gitvolt_core::write", "{}: not git's ref/before/after triples; left alone", path.display());
        return Ok(false);
    };
    let tmp = path.with_extension("gitvolt.tmp");
    std::fs::write(&tmp, kept)
        .and_then(|_| std::fs::rename(&tmp, &path))
        .map_err(|e| GbError::new(GbErrorKind::Io, format!("{}: {e}", path.display())))?;
    Ok(true)
}

/// `text` without `keep`'s triples, or `None` when it isn't the shape git writes.
fn pruned_update_refs(text: &str, keep: &[(String, ObjectId)]) -> Option<String> {
    let lines: Vec<&str> = text.lines().collect();
    let is_oid = |l: &str| matches!(l.len(), 40 | 64) && l.bytes().all(|b| b.is_ascii_hexdigit());
    let shaped = lines.len().is_multiple_of(3)
        && lines.chunks(3).all(|c| c[0].starts_with("refs/") && is_oid(c[1]) && is_oid(c[2]));
    shaped.then(|| {
        lines
            .chunks(3)
            .filter(|c| !keep.iter().any(|(n, _)| c[0] == n))
            .flat_map(|c| c.iter().map(|l| format!("{l}\n")))
            .collect()
    })
}

/// The merged-in branches GitVolt's paused rebase couldn't prune from git's update list,
/// read under the lock from its paused entry (`PausedOp::put_back`). A rebase started outside
/// GitVolt has no paused entry, so its `--update-refs` moves are the user's and stay.
fn put_back_of_pause(cx: &WriteCx<'_>) -> Result<Vec<(String, ObjectId)>, GbError> {
    let journal = cx.api.journal(cx.root)?.load()?;
    let Some(op) = journal.paused().and_then(|e| e.paused.as_ref()).filter(|p| p.kind == PausedKind::Rebase) else {
        return Ok(Vec::new());
    };
    Ok(op.put_back.iter().filter_map(|(n, o)| Some((n.clone(), oid(o)?))).collect())
}

/// After a run that ended the rebase: a kept branch (merged in, a sibling) `--update-refs` moved
/// into the rebased history goes back where it was. If that CAS fails (it moved again meanwhile), the
/// move git made is recorded in the entry instead, so Undo puts it back.
async fn put_back(cx: &mut WriteCx<'_>, keep: &[(String, ObjectId)]) -> Result<(), GbError> {
    if keep.is_empty() {
        return Ok(());
    }
    let now = where_now(cx, keep).await?;
    for ((name, old), (at, rebased)) in keep.iter().zip(now) {
        let (Some(at), true) = (at, rebased) else { continue };
        if at == *old {
            continue;
        }
        let m = RefMove { name: name.clone(), old: Some(at.to_string()), new: Some(old.to_string()) };
        if let Err(e) = crate::write::refs::cas(
            &cx.api.cli,
            &cx.token,
            &cx.h.repo,
            cx.root,
            &[m],
            &format!("rebase: keep {} where it was (not stacked)", short_ref(name)),
        )
        .await
        {
            tracing::warn!(target: "gitvolt_core::write", "putting {name} back after the rebase: {e}; the entry records the move instead");
            cx.watch_refs([(name.clone(), Some(old.to_string()))]);
        }
    }
    Ok(())
}

/// Each ref's value now, and whether it's in the rebased history (an ancestor of HEAD).
async fn where_now(cx: &WriteCx<'_>, refs: &[(String, ObjectId)]) -> Result<Vec<(Option<ObjectId>, bool)>, GbError> {
    let (root, names): (_, Vec<String>) = (cx.root.to_path_buf(), refs.iter().map(|(n, _)| n.clone()).collect());
    blocking(move || {
        let repo = gix::open(&root).map_err(gix_err)?;
        let tip = repo.head_id().map_err(gix_err)?.detach();
        Ok(names
            .iter()
            .map(|n| {
                let at = crate::write::refs::read_ref(&repo, n).ok().flatten().and_then(|v| oid(&v));
                (at, at.is_some_and(|a| is_ancestor(&repo, a, tip)))
            })
            .collect())
    })
    .await
}

/// What `plan` found, for `run` (one repository open and one `y..x` walk).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Planned {
    target: ObjectId,
    /// `y..x` holds a merge: `--rebase-merges`.
    merges: bool,
    /// The user's `rebase.updateRefs`.
    update_refs_config: Option<bool>,
}

pub(crate) struct RebaseIntent {
    pub target: String,
    pub update_refs: Option<bool>,
    /// `git pull --rebase` semantics.
    pub fork_point: bool,
    pub confirm: Confirm,
    pub label: BranchLabel,
    /// Set by `plan` (`Default::default()` when built).
    pub planned: std::sync::OnceLock<Planned>,
}

impl WriteIntent for RebaseIntent {
    type Outcome = IntegrateOutcome;
    fn kind(&self) -> OpKind {
        OpKind::Rebase
    }
    fn label(&self) -> String {
        self.label.get()
    }
    fn undo(&self) -> Option<UndoKind> {
        Some(UndoKind::Rewind)
    }
    fn rewrite(&self) -> Option<crate::write::rewrites::RewriteKind> {
        Some(crate::write::rewrites::RewriteKind::Rebase)
    }
    fn runs_hooks(&self) -> bool {
        true
    }
    fn traces_hooks(&self) -> bool {
        false
    }
    fn confirm(&self) -> Confirm {
        self.confirm
    }
    async fn plan(&self, pre: &Pre<'_>) -> Result<Plan, GbError> {
        let branch = pre
            .before
            .head
            .branch
            .as_deref()
            .ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, "Check out a branch to rebase it"))?;
        self.label.settle(branch);
        // One open and one `y..x` walk, shared with `run`; the merge check runs only
        // on merges that walk found.
        let repo = gix::open(pre.root).map_err(gix_err)?;
        let target = repo
            .rev_parse_single(self.target.as_str())
            .map_err(|e| GbError::new(GbErrorKind::NotFound, format!("{}: {e}", self.target)))?
            .detach();
        let merges = match pre.before.head.oid.as_deref().and_then(oid) {
            Some(tip) => merges_in(&pre.api.cli, pre.root, tip, target).await?,
            None => Vec::new(),
        };
        // `--rebase-merges` keeps merges, but remakes each from its parents.
        if let Some(merge) = lossy_among(&repo, &merges)? {
            return Err(GbError::new(GbErrorKind::InvalidInput, lossy_message(branch, &merge, &self.target)));
        }
        let _ = self.planned.set(Planned {
            target,
            merges: !merges.is_empty(),
            update_refs_config: repo.config_snapshot().boolean("rebase.updateRefs"),
        });
        // The rebase's first step checks the target out, a two-way move from HEAD: a file of
        // the target written where a populated submodule or an embedded clone sits deletes it
        // whole, refused first; the same check says what the move sweeps
        // away.
        let (mut rule, mut moved) = (AutostashRule::Rebased, None);
        if let Some(tip) = pre.before.head.oid.as_deref().and_then(oid) {
            (rule, moved) =
                crate::write::precheck::refuse_repos_in_the_way(&pre.api.cli, pre.root, tip, target, "rebase")
                    .await?
                    .into_rule(rule);
        }
        Ok(Plan {
            autostash: Some(AutostashSpec {
                rule,
                target: Some(target),
                op: format!("rebase onto {}", self.target),
                target_name: Some(self.target.clone()),
                moved,
            }),
            ..Plan::default()
        })
    }
    async fn run(&self, cx: &mut WriteCx<'_>) -> Result<IntegrateOutcome, GbError> {
        let branch = cx
            .before
            .head
            .branch
            .clone()
            .ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, "Check out a branch to rebase it"))?;
        let Planned { target, merges, update_refs_config } =
            *self.planned.get().ok_or_else(|| GbError::new(GbErrorKind::Other, "rebase ran without its plan"))?;
        let wanted = self.update_refs.or(update_refs_config).unwrap_or(false);
        let (stacked, keep) =
            if wanted { update_ref_sets(cx, &branch, target).await? } else { (Vec::new(), Vec::new()) };
        // Merges stay merges; the update-refs flag is always explicit, so git's own
        // `rebase.updateRefs` can't move a merged-in branch or a sibling either.
        let mut args = vec!["rebase".to_string()];
        if merges {
            args.push("--rebase-merges".into());
        }
        args.push(if wanted && !stacked.is_empty() { "--update-refs" } else { "--no-update-refs" }.into());
        if self.fork_point {
            args.push("--fork-point".into());
        }
        args.push(self.target.clone());
        // The journal records HEAD's branch and these, as they are now, and no other.
        let keep = if stacked.is_empty() { Vec::new() } else { keep };
        cx.watch_refs(stacked.iter().map(|(n, o)| (n.clone(), Some(o.to_string()))));
        let out = run_rebase(cx, args, &self.target, Some(target)).await?;
        match &out {
            IntegrateOutcome::Done { .. } if !stacked.is_empty() => {
                let now = where_now(cx, &stacked).await?;
                for ((name, old), (at, rebased)) in stacked.iter().zip(now) {
                    // Moved by someone else meanwhile: not this rebase's to record.
                    if !rebased && at != Some(*old) {
                        cx.unwatch_ref(name);
                    }
                }
                put_back(cx, &keep).await?;
            }
            IntegrateOutcome::Stopped { .. } if !keep.is_empty() => {
                if !drop_update_refs(cx.root, &keep)?
                    && let Some(p) = cx.paused.as_mut()
                {
                    p.put_back = keep.iter().map(|(n, o)| (n.clone(), o.to_string())).collect();
                }
            }
            _ => {}
        }
        Ok(out)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum RebaseAction {
    Continue,
    Skip,
    Abort,
}

/// The commit panel's Continue, Skip and Abort. Not journaled: the paused rebase's own
/// entry settles in step 7b once the rebase is over.
struct RebaseControl {
    action: RebaseAction,
    target: String,
    /// Continue's message, as the commit panel shows it; `None`: git's own.
    message: Option<String>,
}

/// Continue commits the stopped pick with the commit panel's message (the UI sends one only when
/// the user edited it): git reads it from its own message file (`rebase-merge/message`, or
/// `rebase-apply/final-commit`), so it goes there. At an `edit` stop (`rebase-merge/amend` names
/// the commit git made), git's Continue amends HEAD keeping its message, so the message is
/// amended into HEAD here, but only while HEAD is still that commit (git's own check): a commit
/// the user made, split or reworded there is left alone. With nothing staged it's the message
/// alone (`--only`); with staged changes they go in too, as Continue's own
/// amend would have put them (then nothing's left staged, so git's Continue doesn't amend
/// again). At the stop of a Reword row whose message a hook refused, the same
/// amend applies a message typed there. An unchanged message touches nothing.
async fn use_message(cx: &mut WriteCx<'_>, message: &str) -> Result<(), GbError> {
    let root = cx.root.to_path_buf();
    let (git_dir, head, head_message) = blocking(move || {
        let repo = gix::open(&root).map_err(gix_err)?;
        let head = repo.head_id().ok().map(|id| id.to_string());
        let msg = repo.head_commit().ok().and_then(|c| c.message_raw().ok().map(|m| m.to_string()));
        Ok((repo.git_dir().to_path_buf(), head, msg))
    })
    .await?;
    let text = format!("{}\n", message.trim_end());
    let same = |old: &str| old.replace("\r\n", "\n").trim_end() == text.trim_end();
    let merge = git_dir.join("rebase-merge");
    // The commit to amend: an `edit` stop's (git's `amend`), or the commit a
    // Reword row's refused message was for, at that stop: git commits nothing there itself.
    // A refused reword's amend is the message alone: staged changes stay staged.
    let (amend, refused) = match std::fs::read_to_string(merge.join("amend")) {
        Ok(a) => (Some(a), false),
        Err(_) => (crate::in_progress::refused(&git_dir).map(|(oid, _)| oid), true),
    };
    if let Some(amend) = amend {
        let staged = cx.api.cli.run(GitInvocation::new(cx.root, ["diff", "--cached", "--name-only"])).await?;
        let nothing_staged = staged.stdout.iter().all(u8::is_ascii_whitespace);
        let at_stop = head.as_deref() == Some(amend.trim());
        if at_stop && !head_message.as_deref().is_some_and(same) {
            let args: &[&str] = if nothing_staged || refused {
                &["commit", "-q", "--amend", "--only", "--allow-empty", "-F", "-"]
            } else {
                &["commit", "-q", "--amend", "--allow-empty", "-F", "-"]
            };
            let inv = cx.git(args.iter().copied()).stdin(text.into_bytes());
            cx.run_git(inv).await?;
            cx.touch(ChangeKind::Head);
            cx.touch(ChangeKind::Index);
            if refused {
                crate::write::irebase::run::refused_message_applied(&git_dir);
            }
            // git's `amend` stays on the commit it made: an Abort keeps this one as the stop's work.
            return Ok(());
        }
        if nothing_staged {
            return Ok(());
        }
    }
    let file = if merge.is_dir() { merge.join("message") } else { git_dir.join("rebase-apply").join("final-commit") };
    if same(&std::fs::read_to_string(&file).unwrap_or_default()) {
        return Ok(());
    }
    std::fs::write(&file, &text).map_err(|e| GbError::new(GbErrorKind::Io, format!("{}: {e}", file.display())))
}

impl WriteIntent for RebaseControl {
    type Outcome = IntegrateOutcome;
    fn kind(&self) -> OpKind {
        OpKind::Rebase
    }
    fn label(&self) -> String {
        match self.action {
            RebaseAction::Continue => "continue the rebase".into(),
            RebaseAction::Skip => "skip a commit of the rebase".into(),
            RebaseAction::Abort => "abort the rebase".into(),
        }
    }
    fn undo(&self) -> Option<UndoKind> {
        None
    }
    fn runs_hooks(&self) -> bool {
        true
    }
    fn traces_hooks(&self) -> bool {
        false
    }
    fn allowed_in_progress(&self) -> bool {
        true
    }
    async fn run(&self, cx: &mut WriteCx<'_>) -> Result<IntegrateOutcome, GbError> {
        if cx.before.in_progress != Some("rebase") {
            return Err(GbError::new(GbErrorKind::InvalidInput, "No rebase is in progress"));
        }
        // --- GitVolt's interactive rebase ---
        // Its session (Edit messages, chip deletes), and its pins: git re-reads the saved todo
        // (`# dropped` lines included) with the comment char of this invocation.
        let session = crate::write::irebase::run::session_of_pause(cx)?;
        let pins: Vec<String> = if session.is_some() {
            crate::write::irebase::run::GIT_PINS.iter().map(|s| s.to_string()).collect()
        } else {
            Vec::new()
        };
        match self.action {
            RebaseAction::Continue | RebaseAction::Skip => {
                let mut step = if self.action == RebaseAction::Continue { "--continue" } else { "--skip" };
                // If the update list couldn't be pruned at GitVolt's pause, git moves
                // the merged-in branches at the end; they go back here (only then).
                let keep = put_back_of_pause(cx)?;
                // The stop this step starts at; a stop it makes has another key.
                let at = crate::write::irebase::split::stop_key(cx.root);
                // The message the user typed in the box (the UI sends one only when edited).
                let typed =
                    self.message.as_deref().filter(|m| self.action == RebaseAction::Continue && !m.trim().is_empty());
                // --- a stop where the commit failed (the signer) can go on ---
                let ours = !self.target.is_empty();
                // --- GitVolt's Edit stop is "about to commit" ---
                let staged_stop =
                    if session.is_some() { crate::write::irebase::edit::staged_stop(cx).await? } else { None };
                if staged_stop.is_some() && self.action == RebaseAction::Skip {
                    // git's `--skip` would reset the stop's changes away, the user's own with them.
                    return Err(GbError::new(
                        GbErrorKind::InvalidInput,
                        "Skip isn't offered at an Edit stop: discard its changes to leave the commit out, then Continue",
                    ));
                }
                if ours {
                    sign_as_configured(cx).await?;
                }
                // What's staged is committed first (the original's author kept), or HEAD goes
                // back to git's commit when nothing changed; then git goes on.
                let at_edit = match &staged_stop {
                    Some(st) => Some(crate::write::irebase::edit::commit_at_stop(cx, st, typed).await?),
                    None => None,
                };
                // A failed commit picked again (only in GitVolt's own rebases): `Some` when it
                // was put back as `edit`, so the typed message goes in at that stop.
                let mut repicked = None;
                match self.action {
                    RebaseAction::Continue if ours => repicked = retry_failed_commit(cx, typed.is_some()).await?,
                    // git's `--skip` would pick it again: it's dropped, then git continues.
                    RebaseAction::Skip if ours && skip_failed_commit(cx).await? => step = "--continue",
                    _ => {}
                }
                if let Some(m) = typed.filter(|_| repicked.is_none() && staged_stop.is_none()) {
                    use_message(cx, m).await?;
                }
                let mut args = pins;
                args.extend(["rebase".to_string(), step.into()]);
                let mut failed = None;
                use crate::write::irebase::edit::{AtStop, restage};
                let first = match at_edit {
                    // A cancel before git moves past the stop can't be timed from a test: its hook.
                    #[cfg(test)]
                    Some(AtStop::Restored) if crate::write::irebase::edit::test_hook::cancels(cx.root) => {
                        Err(GbError::new(GbErrorKind::Cancelled, "Cancelled"))
                    }
                    _ => run_rebase_stop(cx, args.clone(), &self.target, None, Vec::new(), &mut failed).await,
                };
                // Back on git's commit, and git didn't get past it (a cancel, a failure): the
                // stop is staged again.
                if let (Some(st), Some(AtStop::Restored), Err(_) | Ok(IntegrateOutcome::Stopped { .. })) =
                    (&staged_stop, at_edit, &first)
                {
                    restage(cx, st).await;
                }
                // --- the typed message reaches the re-picked commit ---
                let out = match (&repicked, typed) {
                    (Some(r), Some(m)) => match first {
                        Ok(IntegrateOutcome::Stopped { kind, files, warning }) => {
                            match typed_message_at_stop(cx, m).await {
                                Ok(true) if r.was_edit() => Ok(IntegrateOutcome::Stopped { kind, files, warning }),
                                // It was a pick (or a reword): no stop of the user's own here.
                                Ok(true) => {
                                    failed = None;
                                    run_rebase_stop(cx, args, &self.target, None, Vec::new(), &mut failed).await
                                }
                                Ok(false) => {
                                    r.restore(cx.root);
                                    Ok(IntegrateOutcome::Stopped { kind, files, warning })
                                }
                                // The amend failed (the signer again): paused at the commit, which a
                                // Continue with the message amends then.
                                Err(e) => {
                                    r.restore(cx.root);
                                    let why = format!(
                                        "The typed message wasn't applied: {}. Continue with it to retry, or without it to keep the old one",
                                        e.message.trim_end_matches('.')
                                    );
                                    Ok(IntegrateOutcome::Stopped { kind, files, warning: Some(why) })
                                }
                            }
                        }
                        other => {
                            // A cancel, a failure, or done without the stop: no stray `edit`.
                            r.restore(cx.root);
                            other
                        }
                    },
                    _ => first,
                }?;
                if matches!(out, IntegrateOutcome::Done { .. }) {
                    put_back(cx, &keep).await?;
                }
                // --- an interactive rebase's deletes, or its next Edit message ---
                match &session {
                    Some(s) => crate::write::irebase::run::after_step(cx, s, out, failed.as_ref(), &at).await,
                    None => Ok(out),
                }
            }
            RebaseAction::Abort => {
                use crate::write::irebase::split;
                // A Split's pieces, never committed again, would stop the abort.
                let gone = if session.is_some() { split::clear_leftovers(cx).await? } else { Vec::new() };
                // The work done at the stop goes into a kept stash first.
                // Commits on a branch, edits in a stash, both before the abort.
                let work = match &session {
                    Some(s) => match split::keep_work(cx, s).await {
                        Ok(w) => Some(w),
                        Err(e) => {
                            split::put_back(cx.root, &gone);
                            return Err(e);
                        }
                    },
                    None => None,
                };
                let mut args = pins;
                args.extend(["rebase".to_string(), "--abort".into()]);
                let inv = cx.git(args);
                let res = cx.run_git(inv).await;
                if let Err(e) = res {
                    // Roll back only an abort that reset nothing.
                    match &work {
                        Some(w) if !split::untouched(cx, w).await => {
                            split::finish_kept_work(cx, w, true).await;
                            for k in [ChangeKind::Worktree, ChangeKind::Index, ChangeKind::Head, ChangeKind::State] {
                                cx.touch(k);
                            }
                            return Err(split::kept_error(e, w));
                        }
                        Some(w) => split::finish_kept_work(cx, w, false).await,
                        None => {}
                    }
                    split::put_back(cx.root, &gone);
                    return Err(e);
                }
                if let Some(w) = &work {
                    split::finish_kept_work(cx, w, true).await;
                }
                for k in [ChangeKind::Worktree, ChangeKind::Index, ChangeKind::Head, ChangeKind::State] {
                    cx.touch(k);
                }
                Ok(match work {
                    // A conflict stop's work is kept too, in the stash: nothing is counted
                    // as discarded any more.
                    Some(w) => IntegrateOutcome::Aborted { stash: w.stash, branch: w.branch },
                    None => IntegrateOutcome::ABORTED,
                })
            }
        }
    }
}

pub(crate) async fn control(
    api: &Api,
    repo: u32,
    worktree: &str,
    action: RebaseAction,
    message: Option<String>,
) -> Result<WriteResult<IntegrateOutcome>, GbError> {
    let h = api.handle(repo)?;
    let root = api.worktree_dir(&h, worktree).await?;
    let target = api
        .journal(&root)?
        .load()?
        .paused()
        .and_then(|e| e.paused.as_ref().map(|p| p.target.clone()))
        .unwrap_or_default();
    run_write(api, repo, worktree, Default::default(), RebaseControl { action, target, message }).await
}

#[cfg(test)]
mod tests;

// --- commit signing at a rebase's commits ---
/// Signing the way the user's global config does it (`commit.gpgsign`, `gpg.program`), with a
/// stand-in signer (never the user's own gpg): one that signs, one that fails, one that never
/// returns (a TTY pinentry nobody sees).
#[cfg(test)]
mod signing_tests;
