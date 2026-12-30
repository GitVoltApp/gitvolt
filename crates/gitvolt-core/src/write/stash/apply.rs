//! Apply and Pop: git's `stash apply`, or a temp index (`index_aside`) or 3-way merges
//! (`Route`) where git's own would lose what's staged.

use super::merge::{Change, Entry, Pair, TempIndex, files_now, index_records, merged, write_files};
use super::objects::{self, commit_like, write_commits};
use super::{
    Bytes, drop_oid, forget_kept, raw_names, refuse_stash_apply_in_the_way, stash_paths, subject_of,
    unrecord_if_listed, user_message,
};
use crate::error::{ErrorDetail, GbError, GbErrorKind, gix_err};
use crate::events::{ChangeKind, OpKind};
use crate::git::{GitCli, GitInvocation};
use crate::journal::{StashMove, UndoKind, snapshot};
use crate::write::objects::{Made, index_tree};
use crate::write::{Plan, Pre, WriteCx, WriteIntent, WriteToken, precheck};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use ts_rs::TS;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(tag = "status", rename_all = "camelCase", rename_all_fields = "camelCase")]
#[ts(export)]
pub enum StashApplyOutcome {
    Applied,
    /// The files land in Conflicted; the stash is kept.
    Conflicts {
        files: u32,
    },
}

fn without_index() -> GbError {
    GbError::new(GbErrorKind::Conflict, "git couldn't restore what was staged")
        .with_detail(ErrorDetail::ApplyWithoutIndex)
}

/// git's `apply --index` resets the whole index to HEAD before its merge, which then refuses
/// over any staged change ("Index was not unstashed"), the staged changes lost. When the stash
/// has an index part and something is staged, the apply runs on a temp index instead, a copy of
/// the real one reset to HEAD (its stat data kept), and only the stash's paths are taken back
/// (`take_back`): the other files' staged state is never touched. A path of the stash that's
/// staged now is git's refusal: the question to apply without the index, nothing changed.
struct Aside {
    _dir: tempfile::TempDir,
    index: std::path::PathBuf,
    /// The stash's tracked paths: its index and worktree changes.
    paths: Vec<Bytes>,
}

async fn index_aside(cx: &WriteCx<'_>, oid: &str) -> Result<Option<Aside>, GbError> {
    let (cli, root) = (&cx.api.cli, cx.root);
    let (index_part, paths) = {
        let repo = cx.objects()?;
        let parents = objects::parents(&repo, oid)?;
        let [base, index, ..] = parents.as_slice() else { return Ok(None) };
        let index_part = objects::changes(&repo, base, index)?;
        let mut paths: Vec<Bytes> =
            objects::changes(&repo, base, oid)?.iter().chain(&index_part).map(|(p, _)| p.clone()).collect();
        paths.sort();
        paths.dedup();
        (index_part, paths)
    };
    if index_part.is_empty() {
        return Ok(None);
    }
    let staged = staged_names(cli, &cx.token, root).await?;
    if staged.is_empty() {
        return Ok(None);
    }
    if paths.iter().any(|p| staged.contains(p)) {
        return Err(without_index());
    }
    let dir = tempfile::Builder::new().prefix("stash-apply-").tempdir_in(&cx.tmp)?;
    let index = dir.path().join("index");
    let real = gix::open(root).map_err(gix_err)?.index_path();
    if real.is_file() {
        std::fs::copy(&real, &index)?;
    }
    cli.run(cx.git_stash(["reset", "-q"]).env("GIT_INDEX_FILE", &index)).await?;
    Ok(Some(Aside { _dir: dir, index, paths }))
}

/// The files whose index entry isn't HEAD's (`git diff-index --cached --name-only --no-renames HEAD`), read now: from
/// the index's own tree, or by git where it lists what no tree has (an intent to add), or leaves a submodule out.
pub(super) async fn staged_names(cli: &GitCli, token: &WriteToken, root: &Path) -> Result<Vec<Bytes>, GbError> {
    {
        use gix::index::entry::{Flags, Mode};
        // Only read: what's made of the index isn't stored.
        let made = Made::open(cli, token, root).await?;
        let index = made.repo.index_or_empty().map_err(gix_err)?;
        let odd = |e: &gix::index::Entry| e.flags.contains(Flags::INTENT_TO_ADD) || e.mode == Mode::COMMIT;
        if made.here()
            && !index.entries().iter().any(odd)
            && let Ok(head) = made.repo.head_tree_id()
            && let Some(tree) = index_tree(&made, &index)?
        {
            let pairs = objects::pairs(&made.repo, &head.to_string(), &tree.to_string())?;
            if pairs.iter().all(|(_, old, _)| old.as_ref().is_none_or(|(mode, _)| mode != "160000")) {
                return Ok(pairs.into_iter().map(|(p, ..)| p).collect());
            }
        }
    }
    raw_names(cli, root, &["diff-index", "--cached", "--name-only", "--no-renames", "-z", "HEAD"]).await
}

/// The stash's paths as the apply left them in the temp index (conflict stages too), written
/// to the real one; nothing else in it changes.
async fn take_back(cx: &WriteCx<'_>, aside: &Aside, zero: &str) -> Result<(), GbError> {
    let listed = index_records(&cx.api.cli, cx.root, &aside.index).await?;
    let mut info = Vec::new();
    for p in &aside.paths {
        info.extend_from_slice(format!("0 {zero}\t").as_bytes());
        info.extend_from_slice(p);
        info.push(0);
    }
    // `<mode> <oid> <stage>\t<path>`, as `--index-info` takes it.
    for r in listed.iter().filter(|r| aside.paths.contains(&r.path)) {
        info.extend_from_slice(format!("{} {} {}\t", r.entry.0, r.entry.1, r.stage).as_bytes());
        info.extend_from_slice(&r.path);
        info.push(0);
    }
    cx.api.cli.run(cx.git_stash(["update-index", "-z", "--index-info"]).stdin(info)).await?;
    Ok(())
}

/// How `apply --index` restores a stash with an index part, besides git's own route.
enum Route {
    Git,
    /// Its index part is staged already (an Unstaged part's stash, or a Staged part's popped
    /// after it): git's route would refuse it ("Conflicts in index"). A copy of the stash
    /// based on its index part is applied instead, the index part no change then: the files
    /// get the worktree part's changes over the index part's, and the index stays.
    Rebased(String),
    /// A staged part only (W is I), its files edited since (a Staged part's unstaged edits): git's
    /// merge refuses a file with local changes. Or an index part staged already in some files
    /// and not in the others (a stash a staged part and an Unstaged part were added to), which
    /// neither route takes. Each file's index entry goes to the index part's, and the file gets
    /// the worktree part's changes on top of the entry it had by a 3-way merge (`merged`); the
    /// untracked files are written.
    Merge(Vec<Quad>, BTreeMap<Bytes, Entry>),
}

/// A stash's file: its path, and its entries on the base, in the index part and in the
/// worktree part (`None`: absent).
type Quad = (Bytes, Option<Entry>, Option<Entry>, Option<Entry>);

/// `Route::Merge` of the stash `oid`: its files (`b`, `i`: its base's and index part's trees),
/// and its untracked ones.
fn merge_route(
    repo: &gix::Repository,
    oid: &str,
    b: &str,
    i: &str,
    untracked: Option<&String>,
) -> Result<Route, GbError> {
    let mut files: BTreeMap<Bytes, Quad> = BTreeMap::new();
    for (p, base, new) in objects::pairs(repo, b, i)? {
        files.insert(p.clone(), (p, base.clone(), new, base));
    }
    for (p, base, new) in objects::pairs(repo, b, oid)? {
        files.entry(p.clone()).or_insert_with(|| (p, base.clone(), base, None)).3 = new;
    }
    let untracked = match untracked {
        Some(u) => objects::files(repo, u)?,
        None => Default::default(),
    };
    Ok(Route::Merge(files.into_values().collect(), untracked))
}

/// Which of `part`'s files the index has otherwise than their old side, and than their new one.
#[derive(Debug, PartialEq)]
pub(super) struct Differ {
    pub old: HashSet<Bytes>,
    pub new: HashSet<Bytes>,
}

/// `Differ` of `part`, the files `from` and `to` (trees) differ at: the index read now, in this process; by git when
/// it's a sparse one, whose folders stand for their files.
pub(super) async fn index_differs(
    cli: &GitCli,
    root: &Path,
    part: &[Pair],
    from: &str,
    to: &str,
) -> Result<Differ, GbError> {
    {
        let repo = gix::open(root).map_err(gix_err)?;
        let index = repo.index_or_empty().map_err(gix_err)?;
        if !index.is_sparse() {
            let mut have: HashMap<&[u8], Entry> = HashMap::new();
            let wanted: HashSet<&[u8]> = part.iter().map(|(p, _, _)| p.as_slice()).collect();
            for e in index.entries() {
                let path: &[u8] = e.path(&index);
                if wanted.contains(path) {
                    have.insert(path, (format!("{:06o}", e.mode.bits()), e.id.to_string()));
                }
            }
            let differs = |side: fn(&Pair) -> &Option<Entry>| {
                part.iter().filter(|f| side(f).as_ref() != have.get(f.0.as_slice())).map(|f| f.0.clone()).collect()
            };
            return Ok(Differ { old: differs(|f| &f.1), new: differs(|f| &f.2) });
        }
    }
    let names = async |tree: &str| {
        let args = ["diff-index", "--cached", "--name-only", "--no-renames", "-z", tree];
        let listed = raw_names(cli, root, &args).await?;
        Ok::<_, GbError>(listed.into_iter().filter(|p| part.iter().any(|f| f.0 == *p)).collect())
    };
    Ok(Differ { old: names(from).await?, new: names(to).await? })
}

async fn route(cx: &WriteCx<'_>, oid: &str) -> Result<Route, GbError> {
    let (b, i, w, parents, part) = {
        let repo = cx.objects()?;
        let parents = objects::parents(&repo, oid)?;
        let [base, index, ..] = parents.as_slice() else { return Ok(Route::Git) };
        let (b, i) = (objects::tree_of(&repo, base)?, objects::tree_of(&repo, index)?);
        if b == i {
            return Ok(Route::Git);
        }
        let part = objects::pairs(&repo, &b, &i)?;
        (b, i, objects::tree_of(&repo, oid)?, parents, part)
    };
    let (index, untracked) = (&parents[1], &parents[2..]);
    let Differ { old: not_b, new: not_i } = index_differs(&cx.api.cli, cx.root, &part, &b, &i).await?;
    if not_i.is_empty() {
        let (again, copy) = {
            let repo = cx.objects()?;
            let again = commit_like(&repo, oid, &i, &[index])?;
            let on: Vec<&str> = [index, &again.id].into_iter().chain(untracked).map(String::as_str).collect();
            let copy = commit_like(&repo, oid, &w, &on)?;
            (again, copy)
        };
        write_commits(cx, &[&again, &copy]).await?;
        return Ok(Route::Rebased(copy.id));
    }
    // Staged already in some files (at I), not in the others (at B).
    if part.iter().all(|(p, ..)| !not_i.contains(p) || !not_b.contains(p)) && not_i.len() < part.len() {
        return merge_route(&cx.objects()?, oid, &b, &i, untracked.first());
    }
    if w != i || !untracked.is_empty() || !not_b.is_empty() {
        return Ok(Route::Git);
    }
    let edited = ["diff", "--name-only", "--no-renames", "--no-ext-diff", "--no-color", "-z"];
    let edited: BTreeSet<Bytes> = raw_names(&cx.api.cli, cx.root, &edited).await?.into_iter().collect();
    if !part.iter().any(|(p, ..)| edited.contains(p)) {
        return Ok(Route::Git);
    }
    merge_route(&cx.objects()?, oid, &b, &i, None)
}

/// `Route::Merge` of the stash `oid`: every file merged first (nothing changes on a refusal),
/// then the index part staged and the files written; a failure writing them puts the index back.
async fn apply_merge(
    cx: &mut WriteCx<'_>,
    oid: &str,
    part: Vec<Quad>,
    untracked: BTreeMap<Bytes, Entry>,
) -> Result<(), GbError> {
    let refuse = |p: &[u8], why: &str| {
        GbError::new(
            GbErrorKind::Conflict,
            format!(
                "The stash's changes don't go into {} as it is now: {why}; nothing changed",
                String::from_utf8_lossy(p)
            ),
        )
    };
    let paths: Vec<Bytes> = part.iter().map(|(p, ..)| p.clone()).chain(untracked.keys().cloned()).collect();
    // What the index has: read from the copy the files are then read and written through.
    let temp = TempIndex::new(cx)?;
    let staged: HashMap<Bytes, Entry> = temp.entries(cx).await?;
    let files = files_now(cx, &temp, &paths).await?;
    let (mut out, mut to, mut back): (Vec<Change>, Vec<Change>, Vec<Change>) = Default::default();
    for (p, b, i, w) in &part {
        let now = staged.get(p).cloned();
        // The file's changes are on top of its index entry: the index part's, or the base's.
        let from = if now == *i {
            i
        } else if now == *b {
            b
        } else {
            return Err(refuse(p, "it's staged otherwise"));
        };
        match merged(cx, files.get(p), from.as_ref(), w.as_ref()).await? {
            Ok(e) => out.push((p.clone(), e)),
            Err(_) => return Err(refuse(p, "it has edits on or next to the same lines")),
        }
        if now != *i {
            to.push((p.clone(), i.clone()));
            back.push((p.clone(), now));
        }
    }
    for (p, e) in &untracked {
        match files.get(p) {
            None => out.push((p.clone(), Some(e.clone()))),
            Some(f) if f == e => {}
            Some(_) => return Err(refuse(p, "an untracked file is there already")),
        }
    }
    let info = |changes: &[Change]| {
        let mut info = Vec::new();
        for (p, e) in changes {
            let (mode, id) = e.clone().unwrap_or_else(|| ("0".into(), "0".repeat(oid.len())));
            info.extend_from_slice(format!("{mode} {id}\t").as_bytes());
            info.extend_from_slice(p);
            info.push(0);
        }
        info
    };
    let inv = cx.git_stash(["update-index", "-z", "--index-info"]).stdin(info(&to));
    cx.run_git(inv).await?;
    cx.partial = true;
    cx.touch(ChangeKind::Index);
    if let Err(e) = write_files(cx, &temp, &out).await {
        let inv = cx.git_stash(["update-index", "-z", "--index-info"]).stdin(info(&back));
        if let Err(back) = cx.run_git(inv).await {
            tracing::warn!(target: "gitvolt_core::write", "putting the index back after a failed apply: {back}");
        }
        return Err(GbError {
            message: format!("The stash's changes couldn't be written to the files ({}); nothing changed", e.message),
            ..e
        });
    }
    cx.touch(ChangeKind::Worktree);
    Ok(())
}

/// `git stash apply [--index] <oid>`; `Ok(None)` on a clean apply, `Ok(Some(files))` with
/// content conflicts; git refusing the index is `ApplyWithoutIndex` (nothing changed).
pub(super) async fn apply(cx: &mut WriteCx<'_>, oid: &str, with_index: bool) -> Result<Option<u32>, GbError> {
    // git prints a merge's CONFLICT lines on stdout, which a failure doesn't keep: conflicts are
    // the unmerged paths the apply added, read from the index (as `git status` reads them).
    let unmerged_before = precheck::unmerged(cx.root)?.len() as u32;
    // With conflicts already, git refuses the apply: as it is.
    let route = if with_index && unmerged_before == 0 { route(cx, oid).await? } else { Route::Git };
    let target = match route {
        Route::Git => oid.to_string(),
        Route::Rebased(copy) => copy,
        Route::Merge(files, untracked) => return apply_merge(cx, oid, files, untracked).await.map(|()| None),
    };
    let aside = if with_index && unmerged_before == 0 && target == oid { index_aside(cx, oid).await? } else { None };
    let mut args = vec!["stash", "apply"];
    if with_index {
        args.push("--index");
    }
    args.push(target.as_str());
    let mut inv = cx.git(args);
    if let Some(a) = &aside {
        inv = inv.env("GIT_INDEX_FILE", &a.index);
    }
    let res = cx.run_git(inv).await;
    cx.touch(ChangeKind::Worktree);
    cx.touch(ChangeKind::Index);
    let refused = |e: &GbError| {
        let stderr = e.stderr.as_deref().unwrap_or_default();
        stderr.contains("Conflicts in index") || stderr.contains("without --index")
    };
    if let Some(a) = &aside {
        // Taken back after a merge git ran: clean, or with conflicts (unmerged in the temp index).
        let merged = match &res {
            Ok(_) => true,
            Err(e) if refused(e) => false,
            Err(_) => cx
                .api
                .cli
                .run(GitInvocation::new(cx.root, ["ls-files", "-u", "-z"]).env("GIT_INDEX_FILE", &a.index))
                .await
                .is_ok_and(|o| !o.stdout.is_empty()),
        };
        if merged {
            cx.partial = true;
            take_back(cx, a, &"0".repeat(oid.len())).await?;
        }
    }
    let e = match res {
        Ok(_) => {
            cx.partial = true;
            return Ok(None);
        }
        Err(e) => e,
    };
    if with_index && refused(&e) {
        return Err(without_index());
    }
    // From here the apply may have written some of it.
    cx.partial = true;
    let now = precheck::unmerged(cx.root)?.len() as u32;
    if now > unmerged_before { Ok(Some(now - unmerged_before)) } else { Err(e) }
}

pub(crate) struct StashApply {
    pub oid: String,
    pub pop: bool,
    pub without_index: bool,
    /// The stash's subject, read by the request (the label).
    pub subject: String,
}

impl WriteIntent for StashApply {
    type Outcome = StashApplyOutcome;
    fn kind(&self) -> OpKind {
        OpKind::Stash
    }
    fn label(&self) -> String {
        format!("{} stash \"{}\"", if self.pop { "pop" } else { "apply" }, user_message(&self.subject))
    }
    /// Apply isn't journaled (the stash is kept); pop is.
    fn undo(&self) -> Option<UndoKind> {
        self.pop.then_some(UndoKind::Stash)
    }
    async fn plan(&self, pre: &Pre<'_>) -> Result<Plan, GbError> {
        subject_of(&pre.api.cli, pre.root, &self.oid).await?;
        refuse_stash_apply_in_the_way(pre, &self.oid, if self.pop { "pop" } else { "apply" }).await?;
        if !self.pop {
            return Ok(Plan::default());
        }
        let paths = stash_paths(pre.root, &self.oid)?;
        let present_untracked = precheck::untracked_among(&pre.api.cli, pre.root, &paths).await?;
        Ok(Plan { snapshot: Some((paths, present_untracked)), ..Plan::default() })
    }
    async fn run(&self, cx: &mut WriteCx<'_>) -> Result<StashApplyOutcome, GbError> {
        match apply(cx, &self.oid, !self.without_index).await? {
            Some(files) => Ok(StashApplyOutcome::Conflicts { files }),
            None => {
                if self.pop {
                    // Written ahead of the drop.
                    cx.record_stash(StashMove {
                        oid: self.oid.clone(),
                        message: self.subject.clone(),
                        created: false,
                        without_index: self.without_index,
                        paths: None,
                        part: None,
                        added: None,
                    })?;
                    if let Err(e) = drop_oid(cx, &self.oid).await {
                        unrecord_if_listed(cx, &self.oid).await;
                        return Err(e);
                    }
                    forget_kept(cx, &self.oid);
                    // The pop is done: a failed `after` only costs its undo.
                    match after_snapshot(cx, &self.label()).await {
                        Ok(after) => cx.after = Some(after),
                        Err(e) => {
                            tracing::warn!(target: "gitvolt_core::write", "{}: the after snapshot failed: {e}", self.label());
                            cx.edit_entry(|e| e.blocked = Some(NO_AFTER.to_string()))?;
                        }
                    }
                }
                Ok(StashApplyOutcome::Applied)
            }
        }
    }
}

/// Why a pop whose `after` snapshot failed can't be undone.
pub(super) const NO_AFTER: &str = "Can't be undone: GitVolt couldn't record what the pop left";

/// What a clean pop left in its `before` snapshot's paths: an undo autostashes only what
/// changed since (`changed_since`), as a Restore's does.
async fn after_snapshot(cx: &WriteCx<'_>, label: &str) -> Result<crate::journal::Snapshot, GbError> {
    match &cx.snapshot {
        Some(before) => snapshot::create_after(&cx.snapshots(), label, before, &[]).await,
        None => snapshot::create(&cx.snapshots(), label, &[], &[]).await,
    }
}
