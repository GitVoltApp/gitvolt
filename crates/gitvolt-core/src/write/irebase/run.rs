//! The interactive rebase: one native `git rebase -i <base>` whose
//! todo is the plan, written verbatim by the sequence editor (`cp <todo>`). Messages go through
//! guarded exec scripts, and chips through `update-ref` lines. Deleted chips go once it
//! completes, in the same journal entry, so one Undo restores every ref it touched and the
//! autostash.

use super::plan::{MAX_ROWS, Range, read_range};
use super::todo::{PlannedRow, Todo, TodoPlan, build, sh_quote};
use super::types::{ChipAt, ChipPlan, RebaseRow};
use crate::api::Api;
use crate::error::{GbError, GbErrorKind, short_ref};
use crate::events::OpKind;
use crate::journal::autostash::{AutostashRule, AutostashSpec};
use crate::journal::{ConfigChange, IrebaseState, RefMove, UndoKind};
use crate::write::integrate::IntegrateOutcome;
use crate::write::rebase::run_rebase_stop;
use crate::write::types::{Confirm, Expect, WriteResult};
use crate::write::{Plan, Pre, WriteCx, WriteIntent, run_write};
use gix::ObjectId;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The user's rebase settings can't change the plan. The todo is verbatim, its
/// comments are `#`, and nothing is added, moved or abbreviated.
#[rustfmt::skip]
pub(crate) const GIT_PINS: [&str; 12] = [
    "-c", "core.commentChar=#",
    "-c", "rebase.missingCommitsCheck=ignore",
    "-c", "rebase.abbreviateCommands=false",
    "-c", "rebase.autoSquash=false",
    "-c", "rebase.updateRefs=false",
    "-c", "rebase.rebaseMerges=false",
];

pub(crate) enum Source {
    /// The editor's Start: its rows and chips. `update_refs`: the stacked-branches checkbox
    /// (`Some(false)`: every existing branch a chip would move stays where it is).
    Plan { rows: Vec<RebaseRow>, chips: Vec<ChipPlan>, update_refs: Option<bool> },
    /// "Edit message" on an older commit. `update_refs`: as `Plan`'s.
    Reword { oid: String, message: String, update_refs: Option<bool> },
}

/// What `plan` found, for `run`.
pub(crate) struct Planned {
    pub base: ObjectId,
    pub todo: Todo,
    pub dir: PathBuf,
    /// Full ref → its value now, for each branch an `update-ref` line moves (`None`: created).
    pub watch: Vec<(String, Option<String>)>,
    /// Full ref → tip: deleted once the rebase completes.
    pub deletes: Vec<(String, String)>,
    /// A reword of an older commit: how many commits are above it, so the reworded one is
    /// HEAD's first-parent ancestor that many back once it completes.
    pub reword_depth: Option<usize>,
}

pub(crate) struct IrebaseIntent {
    pub branch: String,
    pub base: String,
    pub source: Source,
    pub confirm: Confirm,
    pub label: String,
    pub planned: OnceLock<Planned>,
}

fn invalid(m: impl Into<String>) -> GbError {
    GbError::new(GbErrorKind::InvalidInput, m)
}

/// A fresh session directory's path (`<data>/irebase/<random>`); `run` creates it.
pub(crate) fn session_dir(api: &Api) -> PathBuf {
    api.data_dir.join("irebase").join(crate::random::random_hex(8))
}

/// The session directory, its message files and scripts, and the todo. A failure part-way
/// removes what it wrote: nothing is left behind for a rebase that never ran.
fn write_session(dir: &Path, todo: &Todo) -> Result<PathBuf, GbError> {
    let io = |p: &Path, e: std::io::Error| GbError::new(GbErrorKind::Io, format!("{}: {e}", p.display()));
    if let Some(parent) = dir.parent() {
        std::fs::create_dir_all(parent).map_err(|e| io(parent, e))?;
        crate::paths::private_dir(parent).map_err(|e| io(parent, e))?;
    }
    let write = || -> Result<PathBuf, GbError> {
        crate::paths::private_dir(dir).map_err(|e| io(dir, e))?;
        for (path, text) in &todo.files {
            std::fs::write(path, text).map_err(|e| io(path, e))?;
        }
        let path = dir.join("todo");
        std::fs::write(&path, &todo.text).map_err(|e| io(&path, e))?;
        Ok(path)
    };
    write().inspect_err(|_| remove_session(dir))
}

pub(crate) fn remove_session(dir: &Path) {
    if let Err(e) = std::fs::remove_dir_all(dir)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(target: "gitvolt_core::write", "removing {}: {e}", dir.display());
    }
}

/// Where a chip delete's config changes are journaled.
#[derive(Clone, Copy)]
pub(crate) enum RecordIn {
    /// The write's own entry (the Start that completed).
    Entry,
    /// The paused entry (a Continue or Skip: `RebaseControl` isn't journaled), which the
    /// step-7b settle then closes with the deletes in it.
    Paused,
}

/// Chips marked delete: each through the normal branch delete, after the rebase
/// completed. Each delete is journaled as soon as it's done (its config changes; on the paused
/// entry its ref move too), so one that fails later keeps the earlier ones undoable.
/// - A chip the user deleted meanwhile is skipped, and nothing is recorded for it.
/// - One that can't be deleted (it moved meanwhile) is kept, and the rebase still succeeds:
///   the returned warning names it.
pub(crate) async fn delete_chips(cx: &mut WriteCx<'_>, deletes: &[(String, String)], into: RecordIn) -> Option<String> {
    let mut kept = Vec::new();
    let mut unrecorded = Vec::new();
    for (full, tip) in deletes {
        let short = short_ref(full).to_string();
        match ref_now(cx.root, full).await {
            Ok(None) => continue,
            Ok(Some(_)) => {}
            Err(e) => {
                tracing::warn!(target: "gitvolt_core::write", "the rebase completed, but {short} couldn't be read: {e}");
                kept.push(short);
                continue;
            }
        }
        let gone = RefMove { name: full.clone(), old: Some(tip.clone()), new: None };
        let recorded = match crate::write::branch_delete::delete_local_branch(cx, &short, Some(tip.clone())).await {
            Ok(changes) => match into {
                RecordIn::Entry => cx.record_config(changes),
                RecordIn::Paused => record_on_paused(cx, vec![gone], changes),
            },
            Err(e) => {
                tracing::warn!(target: "gitvolt_core::write", "the rebase completed, but {short} wasn't deleted: {e}");
                // The ref went before its config could: the move is ours all the same.
                if !matches!(ref_now(cx.root, full).await, Ok(None)) {
                    kept.push(short);
                    continue;
                }
                match into {
                    RecordIn::Paused => record_on_paused(cx, vec![gone], Vec::new()),
                    RecordIn::Entry => Ok(()),
                }
            }
        };
        if let Err(e) = recorded {
            tracing::warn!(target: "gitvolt_core::write", "{short} was deleted, but the journal couldn't record it: {e}");
            unrecorded.push(short);
        }
    }
    let mut warnings = Vec::new();
    match kept.as_slice() {
        [] => {}
        [one] => warnings.push(format!("{one} wasn't deleted: it changed during the rebase")),
        many => warnings.push(format!("{} weren't deleted: they changed during the rebase", many.join(", "))),
    }
    if !unrecorded.is_empty() {
        warnings
            .push(format!("Undo won't bring back {}: the journal couldn't record the delete", unrecorded.join(", ")));
    }
    (!warnings.is_empty()).then(|| warnings.join(". "))
}

async fn ref_now(root: &Path, full: &str) -> Result<Option<String>, GbError> {
    let (root, full) = (root.to_path_buf(), full.to_string());
    crate::api::blocking(move || crate::write::refs::read_ref(&gix::open(&root).map_err(crate::error::gix_err)?, &full))
        .await
}

/// On the paused entry, as they happen: ref moves (`IrebaseState::moved`, which settle keeps in
/// either verdict) and config changes.
fn record_on_paused(cx: &mut WriteCx<'_>, moves: Vec<RefMove>, changes: Vec<ConfigChange>) -> Result<(), GbError> {
    if moves.is_empty() && changes.is_empty() {
        return Ok(());
    }
    if !changes.is_empty() {
        cx.touch(crate::events::ChangeKind::Config);
    }
    cx.api.journal(cx.root)?.update(|j| {
        if let Some(id) = j.paused().map(|e| e.id)
            && let Some(e) = j.entry_mut(id)
        {
            e.config.extend(changes);
            if let Some(s) = e.paused.as_mut().and_then(|p| p.irebase.as_mut()) {
                s.moved.extend(moves);
            }
        }
    })?;
    cx.journal_changed = true;
    Ok(())
}

/// After a Continue that completed: the chips the todo's `update-ref` lines moved or created,
/// each one that's now in the rebased history (one moved elsewhere during the pause is someone
/// else's), as moves for the paused entry.
async fn update_ref_moves(cx: &WriteCx<'_>, refs: &[(String, Option<String>)]) -> Result<Vec<RefMove>, GbError> {
    let (root, refs) = (cx.root.to_path_buf(), refs.to_vec());
    crate::api::blocking(move || {
        let repo = gix::open(&root).map_err(crate::error::gix_err)?;
        let tip = repo.head_id().map_err(crate::error::gix_err)?.detach();
        let mut out = Vec::new();
        for (name, before) in refs {
            let now = crate::write::refs::read_ref(&repo, &name)?;
            let ours = now
                .as_deref()
                .and_then(|n| ObjectId::from_hex(n.as_bytes()).ok())
                .is_some_and(|n| crate::write::is_ancestor(&repo, n, tip));
            if now != before && ours {
                out.push(RefMove { name, old: before, new: now });
            }
        }
        Ok(out)
    })
    .await
}

impl Planned {
    fn state(&self) -> IrebaseState {
        IrebaseState {
            dir: self.dir.display().to_string(),
            delete_after: self.deletes.clone(),
            edit_messages: self.todo.edit_messages.iter().map(|(o, p)| (o.clone(), p.display().to_string())).collect(),
            made: Vec::new(),
            update_refs: self.watch.clone(),
            moved: Vec::new(),
        }
    }
}

/// What a hook said, on one line: git's stderr without its own lines (progress, `Executing:`,
/// the failed `exec`'s advice). `None`: it said nothing.
pub(crate) fn hook_text(stderr: &str) -> Option<String> {
    // A signer that failed (the amend signs) says so, not as a hook.
    if let Some(s) = crate::git::signing_failure(stderr) {
        return Some(s);
    }
    let lines: Vec<&str> = stderr.split(['\r', '\n']).map(str::trim).filter(|l| !l.is_empty()).collect();
    let end = lines
        .iter()
        .position(|l| l.starts_with("warning: execution failed:") || l.starts_with("error: execution failed:"))
        .unwrap_or(lines.len());
    let start = lines[..end].iter().rposition(|l| l.starts_with("Executing: ")).map_or(0, |i| i + 1);
    let said: Vec<&str> = lines[start..end]
        .iter()
        .copied()
        .filter(|l| !l.starts_with("Rebasing (") && !l.starts_with("hint:"))
        .map(|l| l.trim_start_matches("error: ").trim_start_matches("fatal: "))
        .collect();
    (!said.is_empty()).then(|| said.join(" "))
}

/// "The new message wasn't applied: <why>. Type it again to retry, or Continue to keep the old one."
fn not_applied(why: &str) -> String {
    format!(
        "The new message wasn't applied: {}. Type it again to retry, or Continue to keep the old one.",
        why.trim_end_matches('.')
    )
}

/// A stop of GitVolt's interactive rebase: what its plan asked of it (the stop's
/// note, never fatal to the stop: a failure is logged, and its warning is the outcome's).
/// - At an `edit` stop, while HEAD is still the commit git made (nothing done there yet),
///   the stop becomes "about to commit" (`edit::stage_edit_stop`): HEAD on its parent, its changes
///   staged, and the Edit row's new message, once per stop, the box's.
/// - At an Edit row's conflict (git won't stop for the Edit again), its new message is git's
///   message file, which Continue commits with and the panel prefills; once per stop, never over
///   a message typed there since.
/// - A reword script that failed (`failed`: git's error): why, for the panel.
/// - A stop this write's git step just made (`before.made`: its key isn't the one of the
///   stop the step started at; never when that's unknown) notes what git left there
///   (`split::note_stop`), for an Abort.
///
/// The returned warning: the new message wasn't applied.
pub(crate) async fn at_stop(
    cx: &mut WriteCx<'_>,
    s: &IrebaseState,
    failed: Option<&GbError>,
    before: &super::split::Before,
) -> Option<String> {
    use crate::in_progress::{
        InProgress, MESSAGE_APPLIED, MESSAGE_FAILED, REFUSED, last_done, stop_note, write_stop_note,
    };
    let root = cx.root.to_path_buf();
    let read = move || -> Result<(Option<InProgress>, PathBuf, String), GbError> {
        let repo = gix::open(&root).map_err(crate::error::gix_err)?;
        let head = repo.head_id().map_err(crate::error::gix_err)?.to_string();
        Ok((crate::in_progress::read(&root)?, repo.git_dir().to_path_buf(), head))
    };
    let (state, git_dir, head) = match read() {
        Ok(x) => x,
        Err(e) => {
            tracing::warn!(target: "gitvolt_core::write", "reading the interactive rebase's stop: {e}");
            return None;
        }
    };
    let Some(InProgress::Rebase { edit_stop, edit_conflict, stopped_at, .. }) = state else { return None };
    let at = last_done(&git_dir)?;
    if before.made(&at) {
        super::split::note_stop(cx, &git_dir, &at).await;
    }
    let note = |name: &str, text: &str| {
        if let Err(e) = write_stop_note(&git_dir, name, &at, text) {
            tracing::warn!(target: "gitvolt_core::write", "noting the interactive rebase's stop ({name}): {e}");
        }
    };
    // One of this session's reword scripts failed (a commit-msg hook refused the message).
    // Only the exec's own failure: a later Continue that fails at the same stop (unstaged
    // changes) isn't a refusal.
    let fresh =
        stop_note(&git_dir, MESSAGE_FAILED, &at).is_none() && stop_note(&git_dir, MESSAGE_APPLIED, &at).is_none();
    if let Some(e) = failed.filter(|_| fresh && at.starts_with("exec sh ") && at.contains(".sh")) {
        let why = e.stderr.as_deref().and_then(hook_text).unwrap_or_else(|| "a hook refused it".to_string());
        tracing::warn!(target: "gitvolt_core::write", "a reword of the interactive rebase failed: {why}");
        // The script `<dir>/<n>.sh` amends with `<dir>/<n>.msg`; HEAD is its target (its guard).
        let n = at.rsplit('/').next().and_then(|f| f.split(".sh").next()).unwrap_or_default();
        match std::fs::read_to_string(Path::new(&s.dir).join(format!("{n}.msg"))) {
            Ok(m) => note(REFUSED, &format!("{head}\n{m}")),
            Err(e) => tracing::warn!(target: "gitvolt_core::write", "reading the refused message: {e}"),
        }
        note(MESSAGE_FAILED, &why);
        return Some(not_applied(&why));
    }
    let row = at.split_whitespace().nth(1).map(str::to_string);
    let is = |oid: &str| {
        [row.as_deref(), stopped_at.as_deref()].into_iter().flatten().any(|x| x.len() >= 7 && oid.starts_with(x))
    };
    // The Edit row's new message, once per stop: never over a message typed there since.
    let file = if stop_note(&git_dir, MESSAGE_APPLIED, &at).is_some() {
        None
    } else {
        s.edit_messages.iter().find(|(oid, _)| is(oid)).map(|(_, f)| f.clone())
    };
    match edit_stop {
        // Git's own Edit stop, nothing done there yet: "about to commit", the row's new
        // message in the box.
        Some(made) if made == head && matches!(at.split_whitespace().next(), Some("edit" | "e")) => {
            if file.is_some() {
                note(MESSAGE_APPLIED, "");
            }
            super::edit::stage_edit_stop(cx, &git_dir, &at, &made, file.as_deref()).await;
            None
        }
        None if edit_conflict => {
            let file = file?;
            let path = git_dir.join("rebase-merge/message");
            let res = std::fs::copy(&file, &path);
            note(MESSAGE_APPLIED, "");
            let why = format!("{}: {}", path.display(), res.err()?);
            // The stop stands; the commit keeps git's message, and the panel says so.
            tracing::warn!(target: "gitvolt_core::write", "applying an Edit row's new message: {why}");
            if let Ok(m) = std::fs::read_to_string(&file) {
                note(REFUSED, &format!("{head}\n{m}"));
            }
            note(MESSAGE_FAILED, &why);
            Some(not_applied(&why))
        }
        _ => None,
    }
}

/// A message typed at a refused reword's stop was amended in: the stop's
/// refusal notes go, and `MESSAGE_APPLIED` keeps a later failure there from reading as one.
pub(crate) fn refused_message_applied(git_dir: &Path) {
    use crate::in_progress::{MESSAGE_APPLIED, MESSAGE_FAILED, REFUSED, last_done, write_stop_note};
    for name in [MESSAGE_FAILED, REFUSED] {
        if let Err(e) = std::fs::remove_file(git_dir.join(name))
            && e.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(target: "gitvolt_core::write", "removing {name}: {e}");
        }
    }
    if let Some(at) = last_done(git_dir)
        && let Err(e) = write_stop_note(git_dir, MESSAGE_APPLIED, &at, "")
    {
        tracing::warn!(target: "gitvolt_core::write", "noting the applied message: {e}");
    }
}

/// HEAD's first-parent ancestor `n` back (the reworded commit); `None`, logged, if it can't
/// be read: the reword itself completed.
async fn first_parent_back(root: &Path, n: usize) -> Option<String> {
    let root = root.to_path_buf();
    let res = crate::api::blocking(move || {
        let repo = gix::open(&root).map_err(crate::error::gix_err)?;
        let mut at = repo.head_id().map_err(crate::error::gix_err)?.detach();
        for _ in 0..n {
            let c = repo.find_commit(at).map_err(crate::error::gix_err)?;
            at = c
                .parent_ids()
                .next()
                .ok_or_else(|| GbError::other("the reworded commit's history is shorter than its range"))?
                .detach();
        }
        Ok(at.to_string())
    })
    .await;
    res.inspect_err(|e| tracing::warn!(target: "gitvolt_core::write", "finding the reworded commit: {e}")).ok()
}

/// `InProgress::Rebase.gitvolt`: the session's mark in git's `rebase-merge/`.
fn mark_gitvolt(root: &Path, dir: &Path) {
    let res = gix::open(root).map_err(|e| e.to_string()).and_then(|r| {
        std::fs::write(r.git_dir().join(crate::in_progress::GITVOLT_MARKER), format!("{}\n", dir.display()))
            .map_err(|e| e.to_string())
    });
    if let Err(e) = res {
        tracing::warn!(target: "gitvolt_core::write", "marking the interactive rebase as GitVolt's: {e}");
    }
}

/// The interactive rebase session of the worktree's paused entry, if any (read under the lock).
pub(crate) fn session_of_pause(cx: &WriteCx<'_>) -> Result<Option<IrebaseState>, GbError> {
    let journal = cx.api.journal(cx.root)?.load()?;
    Ok(journal.paused().and_then(|e| e.paused.as_ref()).and_then(|p| p.irebase.clone()))
}

/// After a Continue or Skip of a paused interactive rebase (`RebaseControl`). Completed: the
/// moves the todo's `update-ref` lines made, then the chips marked delete, all recorded on the
/// paused entry as they happen; a chip that couldn't be deleted is the outcome's warning.
/// Stopped again: the next stop's Edit message.
pub(crate) async fn after_step(
    cx: &mut WriteCx<'_>,
    s: &IrebaseState,
    out: IntegrateOutcome,
    failed: Option<&GbError>,
    before: &super::split::Before,
) -> Result<IntegrateOutcome, GbError> {
    match out {
        IntegrateOutcome::Done { commits, fast_forward, rewritten, .. } => {
            let warning = completed_step(cx, s).await;
            Ok(IntegrateOutcome::Done { commits, fast_forward, warning, rewritten })
        }
        IntegrateOutcome::UpToDate { .. } => {
            let warning = completed_step(cx, s).await;
            Ok(IntegrateOutcome::UpToDate { warning })
        }
        IntegrateOutcome::Stopped { kind, files, warning } => {
            let warning = at_stop(cx, s, failed, before).await.or(warning);
            Ok(IntegrateOutcome::Stopped { kind, files, warning })
        }
        o => Ok(o),
    }
}

/// The rebase completed, so nothing here fails it: a ref that can't be
/// read or a move the journal can't record is logged, and the outcome's warning says so.
async fn completed_step(cx: &mut WriteCx<'_>, s: &IrebaseState) -> Option<String> {
    let mut warnings = Vec::new();
    let recorded = match update_ref_moves(cx, &s.update_refs).await {
        Ok(moved) => record_on_paused(cx, moved, Vec::new()),
        Err(e) => Err(e),
    };
    if let Err(e) = recorded {
        tracing::warn!(target: "gitvolt_core::write", "recording the moved branches of the completed rebase: {e}");
        warnings.push("Undo may not put every moved branch back: the journal couldn't record them".to_string());
    }
    warnings.extend(delete_chips(cx, &s.delete_after, RecordIn::Paused).await);
    (!warnings.is_empty()).then(|| warnings.join(". "))
}

/// The refs the plan was made against, rebuilt from the range as it is now: the branch, every
/// chip's branch, and the base's ref with its own (unpeeled) value, never the commit it peels to.
/// Each must be in the request's `expect` with that value, so a branch or base that moved, or
/// one the request didn't vouch for, never reaches git.
fn check_expect(branch: &str, range: &Range, expect: &Expect) -> Result<(), GbError> {
    let mut need = vec![(format!("refs/heads/{branch}"), Some(range.head.to_string()))];
    need.extend(range.chips.iter().map(|c| (format!("refs/heads/{}", c.branch), range.tips.get(&c.branch).cloned())));
    if let (Some(r), Some(at)) = (&range.base_ref, range.base_ref_target) {
        need.push((r.clone(), Some(at.to_string())));
    }
    for (name, now) in need {
        match expect.refs.get(&name) {
            None => return Err(invalid(format!("The plan doesn't say where {} was: reload it", short_ref(&name)))),
            Some(want) if *want != now => return Err(GbError::ref_moved(&name)),
            Some(_) => {}
        }
    }
    Ok(())
}

/// The stacked-branches checkbox off (`Some(false)`): every branch of the range a chip would move
/// stays where it is (no `update-ref` line). Deleted and new chips are the user's own edits: kept.
fn stacked_choice(range: &Range, chips: &[ChipPlan], update_refs: Option<bool>) -> Vec<ChipPlan> {
    let ours: HashSet<&str> = range.chips.iter().map(|c| c.branch.as_str()).collect();
    chips
        .iter()
        .map(|c| match &c.at {
            ChipAt::Row(_) if update_refs == Some(false) && ours.contains(c.branch.as_str()) => {
                ChipPlan { branch: c.branch.clone(), at: ChipAt::Stay }
            }
            _ => c.clone(),
        })
        .collect()
}

/// The chips reach `build` as the request sent them. Every chip of the range must be there (one
/// left out would stay on the old commits), and only the range's chips move or go: any other
/// existing branch is refused rather than moved.
fn check_chips(branch: &str, range: &Range, chips: &[ChipPlan]) -> Result<(), GbError> {
    let ours: HashSet<&str> = range.chips.iter().map(|c| c.branch.as_str()).collect();
    for c in chips {
        // `build` keeps the rebased branch on top, and refuses a new chip whose name exists.
        if c.branch == branch || matches!(c.at, ChipAt::New(_)) {
            continue;
        }
        if !ours.contains(c.branch.as_str()) {
            return Err(invalid(format!("{} isn't one of {branch}'s branches: reload the plan", c.branch)));
        }
    }
    let sent: HashSet<&str> = chips.iter().map(|c| c.branch.as_str()).collect();
    if let Some(c) = range.chips.iter().find(|c| !sent.contains(c.branch.as_str())) {
        return Err(invalid(format!(
            "The plan doesn't match {branch}'s branches any more ({} is missing): reload it",
            c.branch
        )));
    }
    Ok(())
}

impl WriteIntent for IrebaseIntent {
    type Outcome = IntegrateOutcome;
    fn kind(&self) -> OpKind {
        OpKind::Rebase
    }
    fn label(&self) -> String {
        self.label.clone()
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
        if pre.before.head.branch.as_deref() != Some(self.branch.as_str()) {
            return Err(invalid(format!("Check out {} to rebase it", self.branch)));
        }
        let range = read_range(&pre.api.cli, pre.root, &self.branch, &self.base, MAX_ROWS).await?;
        let (rows, chips) = match &self.source {
            Source::Plan { rows, chips, update_refs } => {
                check_expect(&self.branch, &range, pre.expect)?;
                let want: HashSet<&str> = range.rows.iter().map(|r| r.oid.as_str()).collect();
                let got: HashSet<&str> = rows.iter().map(|r| r.oid.as_str()).collect();
                if rows.len() != range.rows.len() || want != got {
                    return Err(invalid(format!(
                        "The plan doesn't match {}'s commits any more: reload it",
                        self.branch
                    )));
                }
                check_chips(&self.branch, &range, chips)?;
                (rows.clone(), stacked_choice(&range, chips, *update_refs))
            }
            // The rows and chips are the range's own, read under the lock: preflight's HEAD check
            // (`expect.head`) is what the request vouches for.
            Source::Reword { oid, message, update_refs } => {
                super::reword::rows_for(&range, &self.branch, oid, message, *update_refs)?
            }
        };
        let by_oid: HashMap<&str, &super::plan::RangeRow> = range.rows.iter().map(|r| (r.oid.as_str(), r)).collect();
        let planned_rows = rows
            .iter()
            .map(|r| {
                let c = by_oid[r.oid.as_str()];
                PlannedRow {
                    oid: r.oid.clone(),
                    action: r.action,
                    message: r.message.clone(),
                    original: c.message.clone(),
                    guard: c.guard.clone(),
                }
            })
            .collect();
        let dir = session_dir(pre.api);
        let todo = build(&TodoPlan {
            branch: self.branch.clone(),
            base: range.base.to_string(),
            rows: planned_rows,
            chips,
            tips: range.tips.clone(),
            locked: range.locked.clone(),
            dir: dir.clone(),
        })?;
        let watch = todo.update_refs.iter().map(|b| (format!("refs/heads/{b}"), range.tips.get(b).cloned())).collect();
        let deletes = todo.deletes.iter().map(|b| (format!("refs/heads/{b}"), range.tips[b].clone())).collect();
        // As RebaseIntent's: the rebase checks the base out first.
        let (rule, moved) =
            crate::write::precheck::refuse_repos_in_the_way(&pre.api.cli, pre.root, range.head, range.base, "rebase")
                .await?
                .into_rule(AutostashRule::Rebased);
        // A reword's range has no merges (`rows_for` refuses them): every row is a first parent.
        let reword_depth = match &self.source {
            Source::Reword { oid, .. } => range.rows.iter().position(|r| &r.oid == oid),
            Source::Plan { .. } => None,
        };
        let _ = self.planned.set(Planned { base: range.base, todo, dir, watch, deletes, reword_depth });
        // A full ref (`refs/remotes/origin/main`) reads short in the autostash copy.
        let shown = short_ref(&self.base).to_string();
        Ok(Plan {
            autostash: Some(AutostashSpec {
                rule,
                target: Some(range.base),
                op: format!("rebase onto {shown}"),
                target_name: Some(shown),
                moved,
            }),
            ..Plan::default()
        })
    }
    async fn run(&self, cx: &mut WriteCx<'_>) -> Result<IntegrateOutcome, GbError> {
        let p = self.planned.get().ok_or_else(|| GbError::other("interactive rebase ran without its plan"))?;
        let todo = write_session(&p.dir, &p.todo)?;
        // Verify records exactly these besides HEAD's branch: the moved and created chips, the deleted ones.
        cx.watch_refs(p.watch.iter().cloned());
        cx.watch_refs(p.deletes.iter().map(|(n, o)| (n.clone(), Some(o.clone()))));
        let mut args: Vec<String> = GIT_PINS.iter().map(|s| s.to_string()).collect();
        // `--no-reschedule-failed-exec`: a message script that failed (a commit-msg hook) stops
        // the rebase once, and is never run again behind the user's back.
        args.extend([
            "rebase".to_string(),
            "-i".into(),
            "--empty=drop".into(),
            "--no-reschedule-failed-exec".into(),
            p.base.to_string(),
        ]);
        let editor = format!("cp {}", sh_quote(&crate::platform::fs::to_git_path(&todo)));
        // The pause banner names the base short, as the label does.
        let mut failed = None;
        let out = run_rebase_stop(
            cx,
            args,
            short_ref(&self.base),
            Some(p.base),
            vec![("GIT_SEQUENCE_EDITOR".into(), editor.into())],
            &mut failed,
        )
        .await;
        match out {
            Ok(IntegrateOutcome::Done { commits, fast_forward, .. }) => {
                remove_session(&p.dir);
                let warning = delete_chips(cx, &p.deletes, RecordIn::Entry).await;
                let rewritten = match p.reword_depth {
                    Some(n) => first_parent_back(cx.root, n).await,
                    None => None,
                };
                Ok(IntegrateOutcome::Done { commits, fast_forward, warning, rewritten })
            }
            Ok(IntegrateOutcome::UpToDate { .. }) => {
                remove_session(&p.dir);
                let warning = delete_chips(cx, &p.deletes, RecordIn::Entry).await;
                Ok(IntegrateOutcome::UpToDate { warning })
            }
            // The pause carries the session (its messages, its deletes) to Continue.
            Ok(IntegrateOutcome::Stopped { kind, files, warning: stopped }) => {
                let state = p.state();
                if let Some(pause) = cx.paused.as_mut() {
                    pause.irebase = Some(state.clone());
                }
                mark_gitvolt(cx.root, &p.dir);
                // The pause stands whatever happens to the stop's message.
                let warning = at_stop(cx, &state, failed.as_ref(), &super::split::Before::Start).await.or(stopped);
                Ok(IntegrateOutcome::Stopped { kind, files, warning })
            }
            Ok(o) => {
                remove_session(&p.dir);
                Ok(o)
            }
            Err(e) => {
                if cx.paused.is_none() {
                    remove_session(&p.dir);
                }
                Err(e)
            }
        }
    }
}

#[allow(clippy::too_many_arguments)] // the request's fields, as dispatch passes them
pub(crate) async fn interactive_rebase(
    api: &Api,
    repo: u32,
    worktree: &str,
    branch: String,
    base: String,
    expect: BTreeMap<String, String>,
    rows: Vec<RebaseRow>,
    chips: Vec<ChipPlan>,
    update_refs: Option<bool>,
    confirm: Confirm,
) -> Result<WriteResult<IntegrateOutcome>, GbError> {
    let expect = Expect { head: None, refs: expect.into_iter().map(|(k, v)| (k, Some(v))).collect() };
    let label = format!("interactive rebase {branch} onto {}", short_ref(&base));
    run_write(
        api,
        repo,
        worktree,
        expect,
        IrebaseIntent {
            branch,
            base,
            source: Source::Plan { rows, chips, update_refs },
            confirm,
            label,
            planned: OnceLock::new(),
        },
    )
    .await
}

#[cfg(test)]
mod sibling_tests;
#[cfg(test)]
mod stacked_tests;
/// Shared with `split.rs`, `reword.rs` and `predict.rs`'s tests (`super::run::tests::*`).
#[cfg(test)]
pub(crate) mod tests;
