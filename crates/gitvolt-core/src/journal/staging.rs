//! The staging undo log: stage and unstage get their own undo stack, separate from
//! the journal, so a misstaged hunk can be undone without pushing real operations out of the
//! journal's 50-entry window. Per worktree, the last 100 steps, in memory only: a restart clears it.
//! A conflict resolution is a step too: its path's stages and file, byte for byte
//! (a folder's Mark resolved: each of its paths', in one step).

use crate::api::Api;
use crate::error::{GbError, gix_err};
use crate::events::{ChangeKind, OpKind};
use crate::journal::resolve_step::{self, PathState};
use crate::journal::{HeadState, UndoKind};
use crate::write::objects::{Made, index_tree};
use crate::write::stage::nul_list;
use crate::write::types::{Expect, StagingUndoState, WriteResult};
use crate::write::{Staging, WriteClass, WriteCx, WriteIntent, run_write};
use gix::bstr::ByteSlice;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const STAGING_CAP: usize = 100;
/// While files are conflicted with nothing to undo: stage and unstage aren't recorded then.
pub const CONFLICTED_OFF: &str = "Stage and unstage can't be undone while files are conflicted.";
pub const OUTSIDE: &str = "The index changed outside staging; staging history was cleared.";
/// A resolution's undo after its merge or rebase stop ended (or HEAD moved).
pub const RESOLVE_ENDED: &str = "The merge or rebase moved on since then; staging history was cleared.";

/// One stage or unstage, or one resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StagingStep {
    pub label: String,
    /// HEAD when it ran.
    pub head: Option<String>,
    pub change: Change,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Change {
    /// A stage or unstage: the index as a tree before and after it, and its intent-to-add
    /// paths, which trees don't carry.
    Tree { before: String, after: String, ita_before: Vec<String>, ita_after: Vec<String> },
    /// A conflict resolution: each path's stages 1/2/3 and file before, its stage 0 (or nothing)
    /// and file after, under the operation stop it was made in (`resolve_step::operation`). One
    /// path, or a folder's files marked resolved at once (one step for them all).
    Resolve { paths: Vec<ResolvedPath>, op: Option<String> },
}

/// One path of a `Change::Resolve`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResolvedPath {
    pub path: String,
    pub before: PathState,
    pub after: PathState,
}

impl ResolvedPath {
    /// A step worth keeping: the path was conflicted, changed, and can be put back.
    pub(crate) fn recordable(&self) -> bool {
        self.before.conflicted()
            && !self.before.same(&self.after)
            && resolve_step::restorable(&self.before, &self.after)
    }
}

impl StagingStep {
    fn is_resolve(&self) -> bool {
        matches!(self.change, Change::Resolve { .. })
    }
}

#[derive(Debug, Default)]
pub(crate) struct StagingLog {
    pub(crate) undo: Vec<StagingStep>,
    pub(crate) redo: Vec<StagingStep>,
}

impl StagingLog {
    pub(crate) fn record(&mut self, step: StagingStep) {
        self.redo.clear();
        self.undo.push(step);
        if self.undo.len() > STAGING_CAP {
            self.undo.remove(0);
        }
    }

    pub(crate) fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }

    /// Only the resolutions stay: a tree step can't be checked while files are conflicted
    /// (`write-tree` refuses), while a resolution checks its own path.
    pub(crate) fn keep_resolves(&mut self) {
        self.undo.retain(StagingStep::is_resolve);
        self.redo.retain(StagingStep::is_resolve);
    }

    /// Moves the top step to the other stack: undo → redo (`to_redo`), or back.
    pub(crate) fn shift(&mut self, to_redo: bool) {
        let (from, to) = if to_redo { (&mut self.undo, &mut self.redo) } else { (&mut self.redo, &mut self.undo) };
        if let Some(s) = from.pop() {
            to.push(s);
        }
    }

    pub(crate) fn state(&self, off: Option<&str>) -> StagingUndoState {
        match off {
            Some(why) => StagingUndoState { undo: None, redo: None, off: Some(why.to_string()) },
            None => StagingUndoState {
                undo: self.undo.last().map(|s| s.label.clone()),
                redo: self.redo.last().map(|s| s.label.clone()),
                off: None,
            },
        }
    }
}

/// The most worktrees with a staging log: past it, the one used least recently loses its log.
pub const STAGING_LOGS_CAP: usize = 32;

/// Every worktree's log, by canonical worktree path (`Api.staging`): only those with something
/// to undo or redo, at most `STAGING_LOGS_CAP` of them, so a session's worth of worktrees
/// doesn't keep one each.
#[derive(Debug, Default)]
pub(crate) struct StagingLogs(Mutex<Logs>);

#[derive(Debug, Default)]
struct Logs {
    /// Each log, with when it was last used (`clock`).
    logs: HashMap<PathBuf, (StagingLog, u64)>,
    clock: u64,
}

impl StagingLogs {
    pub(crate) fn with<T>(&self, root: &Path, f: impl FnOnce(&mut StagingLog) -> T) -> T {
        let mut all = self.0.lock().expect("staging logs poisoned");
        all.clock += 1;
        let now = all.clock;
        let (log, used) = all.logs.entry(root.to_path_buf()).or_default();
        *used = now;
        let out = f(log);
        if log.undo.is_empty() && log.redo.is_empty() {
            all.logs.remove(root);
        } else if all.logs.len() > STAGING_LOGS_CAP
            && let Some(oldest) = all.logs.iter().min_by_key(|(_, (_, used))| *used).map(|(p, _)| p.clone())
        {
            all.logs.remove(&oldest);
        }
        out
    }

    /// How many worktrees have a log.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.0.lock().unwrap().logs.len()
    }
}

/// The index as a tree, and its intent-to-add paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Captured {
    pub tree: String,
    pub ita: Vec<String>,
}

/// Whether the index has unmerged entries, and its intent-to-add paths (gix, no git process).
fn index_flags(root: &Path) -> Result<(bool, Vec<String>), GbError> {
    flags_of(&gix::open(root).map_err(gix_err)?)
}

fn flags_of(repo: &gix::Repository) -> Result<(bool, Vec<String>), GbError> {
    let index = repo.index_or_empty().map_err(gix_err)?;
    let mut conflicted = false;
    let mut ita = Vec::new();
    for e in index.entries() {
        conflicted |= e.stage_raw() != 0;
        if e.flags.contains(gix::index::entry::Flags::INTENT_TO_ADD) {
            ita.push(e.path(&index).to_str_lossy().into_owned());
        }
    }
    Ok((conflicted, ita))
}

/// The tree the index at hand would write, when it says so itself: git keeps it there (the cache-tree) until an entry
/// changes, and `git write-tree` answers from it too, once its trees are found to exist. `None`: git has to write it.
pub(crate) fn known_tree(repo: &gix::Repository) -> Result<Option<gix::ObjectId>, GbError> {
    let index = repo.index_or_empty().map_err(gix_err)?;
    let known = index.tree().filter(|t| {
        !index.is_sparse()
            && t.num_entries.is_some_and(|n| n as usize == index.entries().len())
            && crate::write::objects::whole(repo, t)
    });
    Ok(known.map(|t| t.id))
}

/// The index's tree (only tree objects are written, dangling like snapshots: `index_tree`, else `git write-tree`) and
/// the i-t-a paths.
/// `None` while files are conflicted: `write-tree` refuses unmerged entries, so no step is
/// recorded then.
pub(crate) async fn capture(cx: &WriteCx<'_>) -> Result<Option<Captured>, GbError> {
    let mut made = Made::open(&cx.api.cli, &cx.token, cx.root).await?;
    let (conflicted, ita) = flags_of(&made.repo)?;
    if conflicted {
        return Ok(None);
    }
    let tree = if made.here() {
        let index = made.repo.index_or_empty().map_err(gix_err)?;
        index_tree(&made, &index)?
    } else if ita.is_empty() {
        known_tree(&made.repo)?
    } else {
        None
    };
    if let Some(tree) = tree {
        made.store()?;
        return Ok(Some(Captured { tree: tree.to_string(), ita }));
    }
    drop(made);
    let out = cx.api.cli.run(cx.git(["write-tree"])).await?;
    Ok(Some(Captured { tree: String::from_utf8_lossy(&out.stdout).trim().to_string(), ita }))
}

/// After a write ran: a `Step` is recorded, a `Clear` empties the log.
pub(crate) async fn after_run(
    cx: &WriteCx<'_>,
    effect: Staging,
    label: &str,
    before: Option<Captured>,
    ok: bool,
    head: &HeadState,
) {
    let root = cx.root.to_path_buf();
    match effect {
        Staging::Step if ok => {
            let after = capture(cx).await.ok().flatten();
            cx.api.staging.with(&root, |log| match (before, after) {
                (Some(b), Some(a)) if b != a => log.record(StagingStep {
                    label: label.to_string(),
                    head: head.oid.clone(),
                    change: Change::Tree { before: b.tree, after: a.tree, ita_before: b.ita, ita_after: a.ita },
                }),
                (Some(_), Some(_)) => {} // it changed nothing
                // Conflicted, or the tree couldn't be read: not recorded, and only the
                // resolutions, which check their own path, stay undoable.
                _ => {
                    log.keep_resolves();
                    log.redo.clear();
                }
            });
        }
        Staging::Clear => cx.api.staging.with(&root, StagingLog::clear),
        Staging::Step | Staging::Keep | Staging::Own => {}
    }
}

/// `WriteResult.staging`. In a conflicted worktree only resolutions stay in the log (its
/// stage steps are from before the conflict); with none, the buttons say why they're off.
pub(crate) fn state(api: &Api, root: &Path, conflicted: bool) -> StagingUndoState {
    api.staging.with(root, |log| {
        if !conflicted {
            return log.state(None);
        }
        log.keep_resolves();
        if log.undo.is_empty() && log.redo.is_empty() { log.state(Some(CONFLICTED_OFF)) } else { log.state(None) }
    })
}

/// A resolution ran (`ResolveIntent`, which owns its staging part): `before` and `after` are its
/// path as `resolve_step::capture` kept them. Not restorable (a folder came or went): not
/// recorded, and redo goes as for any new action. The stage steps go too: they're from before
/// the conflict.
pub(crate) fn record_resolve(cx: &WriteCx<'_>, label: String, path: &str, before: PathState, after: PathState) {
    record_resolves(cx, label, vec![ResolvedPath { path: path.to_string(), before, after }]);
}

/// Several paths resolved by one action (a folder's Mark resolved): one step for them all, of the
/// paths that are recordable. None is: not recorded, as above.
pub(crate) fn record_resolves(cx: &WriteCx<'_>, label: String, paths: Vec<ResolvedPath>) {
    let op = resolve_step::operation(cx.root);
    let paths: Vec<ResolvedPath> = paths.into_iter().filter(ResolvedPath::recordable).collect();
    cx.api.staging.with(cx.root, |log| {
        log.keep_resolves();
        if paths.is_empty() {
            log.redo.clear();
        } else {
            log.record(StagingStep { label, head: cx.before.head.oid.clone(), change: Change::Resolve { paths, op } });
        }
    });
}

/// `stagingState`: the same, reading the conflicts from the index.
pub(crate) fn read_state(api: &Api, root: &Path) -> Result<StagingUndoState, GbError> {
    Ok(state(api, root, index_flags(root)?.0))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Dir {
    Undo,
    Redo,
}

/// Staging Undo / Redo: `git write-tree` must still give the step's far side, then
/// `git read-tree --reset <tree>` (like a one-tree `-m`, it keeps the stat info of unchanged entries, so the
/// next status doesn't re-hash the repo; the working tree is never touched; plain `-m` refuses
/// with "not uptodate" when a staged file differs from the index entry), then the i-t-a
/// paths go back with `git add -N`.
struct StagingUndo {
    dir: Dir,
    label: String,
}

impl WriteIntent for StagingUndo {
    type Outcome = ();
    fn kind(&self) -> OpKind {
        OpKind::Stage // Kept out of Activity with stage/unstage
    }
    fn label(&self) -> String {
        match self.dir {
            Dir::Undo => format!("undo {}", self.label),
            Dir::Redo => format!("redo {}", self.label),
        }
    }
    fn class(&self) -> WriteClass {
        WriteClass::Immediate
    }
    fn undo(&self) -> Option<UndoKind> {
        None
    }
    fn allowed_in_progress(&self) -> bool {
        true
    }
    fn staging(&self) -> Staging {
        Staging::Own
    }
    async fn run(&self, cx: &mut WriteCx<'_>) -> Result<(), GbError> {
        let root = cx.root.to_path_buf();
        let top = cx.api.staging.with(&root, |l| match self.dir {
            Dir::Undo => l.undo.last().cloned(),
            Dir::Redo => l.redo.last().cloned(),
        });
        let Some(step) = top else { return Err(GbError::stale("Nothing to undo in staging")) };
        match &step.change {
            Change::Tree { before, after, ita_before, ita_after } => {
                let (want, to, ita) = match self.dir {
                    Dir::Undo => (after, before, ita_before),
                    Dir::Redo => (before, after, ita_after),
                };
                self.tree(cx, &step, want, to, ita).await?;
            }
            Change::Resolve { paths, op } => self.resolve(cx, &step, paths, op).await?,
        }
        cx.api.staging.with(&root, |l| l.shift(self.dir == Dir::Undo));
        Ok(())
    }
}

impl StagingUndo {
    async fn tree(
        &self,
        cx: &mut WriteCx<'_>,
        step: &StagingStep,
        want: &str,
        to: &str,
        ita: &[String],
    ) -> Result<(), GbError> {
        let root = cx.root.to_path_buf();
        let now = capture(cx).await?;
        let outside = now.as_ref().is_none_or(|c| c.tree != want) || cx.before.head.oid != step.head;
        if outside {
            cx.api.staging.with(&root, StagingLog::clear);
            return Err(GbError::stale(OUTSIDE));
        }
        let inv = cx.git(["read-tree", "--reset", to]);
        cx.run_git(inv).await?;
        let present: Vec<&String> = ita.iter().filter(|p| root.join(p).symlink_metadata().is_ok()).collect();
        if !present.is_empty() {
            let inv = cx
                .git(["add", "-N", "--pathspec-from-file=-", "--pathspec-file-nul"])
                .env("GIT_LITERAL_PATHSPECS", "1")
                .stdin(nul_list(present));
            cx.run_git(inv).await?;
        }
        cx.touch(ChangeKind::Index);
        Ok(())
    }

    /// A resolution's undo (or redo): each path must still be as the step left it, under the same
    /// HEAD and operation stop, or nothing is touched and the log is cleared (as an outside
    /// `git add` clears it). Then the files go back, byte for byte, with their permission bits,
    /// then their entries (one `update-index --index-info`, every stage of each out first).
    async fn resolve(
        &self,
        cx: &mut WriteCx<'_>,
        step: &StagingStep,
        paths: &[ResolvedPath],
        op: &Option<String>,
    ) -> Result<(), GbError> {
        let root = cx.root.to_path_buf();
        let refuse = |why: String| {
            cx.api.staging.with(&root, StagingLog::clear);
            Err(GbError::stale(why))
        };
        if cx.before.head.oid != step.head || resolve_step::operation(&root) != *op {
            return refuse(RESOLVE_ENDED.to_string());
        }
        let side = |p: &ResolvedPath| match self.dir {
            Dir::Undo => (p.after.clone(), p.before.clone()),
            Dir::Redo => (p.before.clone(), p.after.clone()),
        };
        // Nothing is touched until every path is checked and both sides' bytes are loaded: a
        // changed file, a pruned blob or a symlink in the way fails here, all as they were.
        let kind = resolve_step::hash_kind(&root)?;
        let mut plan = Vec::new();
        for p in paths {
            let (want, to) = side(p);
            let now = resolve_step::read(&root, &p.path).await?;
            if !now.same(&want) {
                let since = if self.dir == Dir::Undo { "it was resolved" } else { "its resolution was undone" };
                return refuse(format!("{} changed since {since}; staging history was cleared.", p.path));
            }
            let ready = if now.disk.same(&to.disk) {
                None
            } else {
                let (r, path, d, b) = (root.clone(), p.path.clone(), to.disk.clone(), now.disk.clone());
                Some(
                    crate::api::blocking(move || {
                        Ok((resolve_step::prepare(&r, &path, &d)?, resolve_step::prepare(&r, &path, &b)?))
                    })
                    .await?,
                )
            };
            plan.push((p.path.clone(), want, to, now, ready));
        }
        // The files first (each a temp file, then one rename, over the bytes just checked), then
        // the index; a failure puts back the files already written.
        let mut written: Vec<(String, resolve_step::Ready, resolve_step::Disk)> = Vec::new();
        let put_back = |written: Vec<(String, resolve_step::Ready, resolve_step::Disk)>,
                        root: std::path::PathBuf,
                        e: String| async move {
            for (path, back, over) in written {
                let (r, p) = (root.clone(), path.clone());
                if let Err(re) =
                    crate::api::blocking(move || resolve_step::write_disk(kind, &r, &p, &back, &over)).await
                {
                    tracing::error!(target: "gitvolt_core::write", "{path}: the undo failed ({e}) and the file couldn't be put back: {re}");
                }
            }
        };
        for (path, _, to, now, ready) in &plan {
            if let Some((forward, back)) = ready {
                let (r, p, f, over) = (root.clone(), path.clone(), forward.clone(), now.disk.clone());
                if let Err(e) = crate::api::blocking(move || resolve_step::write_disk(kind, &r, &p, &f, &over)).await {
                    put_back(written, root.clone(), e.to_string()).await;
                    return Err(e);
                }
                written.push((path.clone(), back.clone(), to.disk.clone()));
                cx.touch(ChangeKind::Worktree);
            }
        }
        let mut info = Vec::new();
        for (path, _, to, _, _) in &plan {
            info.extend(resolve_step::index_info(path, &to.entries, kind.len_in_hex()));
        }
        let inv = cx.git(["update-index", "-z", "--index-info"]).stdin(info);
        if let Err(e) = cx.run_git(inv).await {
            // The index is as it was: the files go back too.
            put_back(written, root.clone(), e.to_string()).await;
            return Err(e);
        }
        cx.touch(ChangeKind::Index);
        Ok(())
    }
}

pub(crate) async fn staging_undo(api: &Api, repo: u32, worktree: &str, dir: Dir) -> Result<WriteResult<()>, GbError> {
    let h = api.handle(repo)?;
    let root = api.worktree_dir(&h, worktree).await?;
    let label = api.staging.with(&root, |l| match dir {
        Dir::Undo => l.undo.last().map(|s| s.label.clone()),
        Dir::Redo => l.redo.last().map(|s| s.label.clone()),
    });
    let Some(label) = label else {
        return Err(GbError::stale(if dir == Dir::Undo {
            "Nothing to undo in staging"
        } else {
            "Nothing to redo in staging"
        }));
    };
    run_write(api, repo, worktree, Expect::default(), StagingUndo { dir, label }).await
}

#[cfg(test)]
mod tests;
