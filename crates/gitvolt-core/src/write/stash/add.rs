//! Add to the latest stash: the part is pushed, then folded into stash@{0} (`fold`).

use super::apply::apply;
use super::merge::{Change, Clash, Entry, TempIndex, files_now, merged};
use super::objects::{self, commit_like, write_commits, write_trees};
use super::push::push;
use super::seen::Seen;
use super::undo::{edit, store};
use super::{
    Bytes, StashPart, StashPushOutcome, at, bytes_of, drop_oid, forget_kept, no_paths, refuse_stash_push_in_the_way,
    subject_of, user_message, within,
};
use crate::error::{GbError, GbErrorKind, gix_err};
use crate::events::{ChangeKind, OpKind};
use crate::journal::{StashMove, UndoKind};
use crate::write::{Plan, Pre, WriteCx, WriteIntent};

/// One side of a stash on its base: each changed file's `(base, new)` entries (`None`: absent).
type Side = std::collections::BTreeMap<Bytes, (Option<Entry>, Option<Entry>)>;

/// A stash's changes on its base: its index part, its worktree part, and its untracked files.
#[derive(Default)]
struct Parts {
    i: Side,
    w: Side,
    u: std::collections::BTreeMap<Bytes, Entry>,
}

impl Parts {
    fn paths(&self) -> std::collections::BTreeSet<Bytes> {
        self.i.keys().chain(self.w.keys()).chain(self.u.keys()).cloned().collect()
    }
}

/// A stash as git makes one: W on the base, its index part I (a commit on the base), and maybe
/// its untracked files' commit U.
struct Shape {
    base: String,
    index: String,
    untracked: Option<String>,
    parts: Parts,
}

fn shape_of(repo: &gix::Repository, oid: &str) -> Result<Shape, GbError> {
    let odd = || GbError::new(GbErrorKind::InvalidInput, "That stash isn't shaped as git makes one; nothing was added");
    let (base, index, untracked) = match objects::parents(repo, oid)?.as_slice() {
        [b, i] => (b.clone(), i.clone(), None),
        [b, i, u] => (b.clone(), i.clone(), Some(u.clone())),
        _ => return Err(odd()),
    };
    if objects::parents(repo, &index)? != [base.as_str()] {
        return Err(odd());
    }
    let side = |to: &str| -> Result<Side, GbError> {
        Ok(objects::pairs(repo, &base, to)?.into_iter().map(|(p, b, n)| (p, (b, n))).collect())
    };
    let (i, w) = (side(&index)?, side(oid)?);
    let u = match &untracked {
        Some(u) => objects::files(repo, u)?,
        None => Default::default(),
    };
    Ok(Shape { base, index, untracked, parts: Parts { i, w, u } })
}

/// Why `path` can't go into the stash `into` (its name).
fn add_refusal(into: &str, path: &[u8], why: &str) -> GbError {
    GbError::new(
        GbErrorKind::Conflict,
        format!("Can't add to \"{into}\": {} {why}. Nothing changed", String::from_utf8_lossy(path)),
    )
}

/// Two stashes' changes combined on their common base (`combine`): each part's entries, and the
/// untracked files of the new one that the old one lacks.
struct Combined {
    i: Side,
    w: Side,
    u: Vec<Change>,
}

/// Each part's files 3-way merged (`merged`), the old stash's changes as ours and the new ones
/// as theirs; the untracked files' union. A file whose changes don't combine, or an untracked
/// file in one that the other has as a change, is the refusal (`Ok(Err)`).
async fn combine(cx: &WriteCx<'_>, old: &Parts, new: &Parts, into: &str) -> Result<Result<Combined, GbError>, GbError> {
    let mut sides = [old.i.clone(), old.w.clone()];
    for (out, (ours, theirs)) in sides.iter_mut().zip([(&old.i, &new.i), (&old.w, &new.w)]) {
        for (p, (b, t)) in theirs {
            let o = ours.get(p).map_or(b, |(_, o)| o);
            let why = match merged(cx, o.as_ref(), b.as_ref(), t.as_ref()).await? {
                Ok(e) => {
                    out.insert(p.clone(), (b.clone(), e));
                    continue;
                }
                Err(Clash::Lines) => "has changes in both on or next to the same lines",
                Err(Clash::Binary) => "is a binary file changed in both",
                Err(Clash::Link) => "is a symbolic link changed in both",
                Err(Clash::Kind) => "is a file in one and a symbolic link in the other",
                Err(Clash::Submodule) => "is a submodule changed in both",
                Err(Clash::Whole) => "is added or deleted in one and changed in the other",
            };
            return Ok(Err(add_refusal(into, p, why)));
        }
    }
    let tracked = |s: &Parts, p: &Bytes| s.i.contains_key(p) || s.w.contains_key(p);
    if let Some(p) = old.u.keys().find(|p| tracked(new, p)).or_else(|| new.u.keys().find(|p| tracked(old, p))) {
        return Ok(Err(add_refusal(into, p, "is untracked in one and tracked in the other")));
    }
    let mut u = Vec::new();
    for (p, e) in &new.u {
        match old.u.get(p) {
            Some(o) if o != e => return Ok(Err(add_refusal(into, p, "is untracked in both, with different contents"))),
            Some(_) => {}
            None => u.push((p.clone(), Some(e.clone()))),
        }
    }
    let [i, w] = sides;
    Ok(Ok(Combined { i, w, u }))
}

/// What a push of `paths`' `part` would stash, for the files in `keys` only (the old stash's),
/// picked as `push` picks them from the status: Staged's staged changes as both parts; Unstaged's files
/// (`Seen::unstaged_in`), their staged changes as the index part, the files as they are now as the
/// worktree part, and the untracked ones.
async fn predicted(
    cx: &WriteCx<'_>,
    paths: &[String],
    part: StashPart,
    keys: &std::collections::BTreeSet<Bytes>,
    seen: &Seen,
) -> Result<Parts, GbError> {
    let scope = seen.with_renames(bytes_of(paths));
    let scope = match part {
        StashPart::Staged => scope,
        StashPart::Unstaged => seen.with_renames(seen.unstaged_in(&scope)),
    };
    let ours = |p: &Bytes| keys.contains(p) && within(p, &scope);
    let staged: Side =
        seen.staged.iter().filter(|(p, _, _)| ours(p)).map(|(p, b, s)| (p.clone(), (b.clone(), s.clone()))).collect();
    if part == StashPart::Staged {
        return Ok(Parts { i: staged.clone(), w: staged, u: Default::default() });
    }
    // The files against HEAD, and the untracked ones.
    let head: Vec<_> = seen.changed.iter().filter(|(p, _)| ours(p)).cloned().collect();
    let untracked: Vec<Bytes> = seen
        .unstaged
        .iter()
        .filter(|p| ours(p) && !staged.contains_key(*p) && !head.iter().any(|(h, _)| h == *p))
        .cloned()
        .collect();
    let all: Vec<Bytes> = head.iter().map(|(p, _)| p.clone()).chain(untracked.iter().cloned()).collect();
    let temp = TempIndex::new(cx)?;
    let files = files_now(cx, &temp, &all).await?;
    let w = head
        .into_iter()
        .filter(|(p, b)| files.get(p) != b.as_ref())
        .map(|(p, b)| (p.clone(), (b, files.get(&p).cloned())))
        .collect();
    let u = untracked.into_iter().filter_map(|p| files.get(&p).cloned().map(|e| (p, e))).collect();
    Ok(Parts { i: staged, w, u })
}

/// The stash `new` folded into `old` (the stash `oid`, both on `old.base`): a stash commit
/// shaped as git's, with `oid`'s message, identity and dates, checked to hold both before
/// it's stored on top under `subject`. Returns it.
async fn fold(
    cx: &mut WriteCx<'_>,
    old: &Shape,
    oid: &str,
    new: &str,
    subject: &str,
    into: &str,
) -> Result<String, GbError> {
    #[cfg(test)]
    if super::tests::FOLD_FAILS.lock().unwrap().iter().any(|r| r.as_path() == cx.root) {
        return Err(GbError::other("folding fails (test)"));
    }
    let n = shape_of(&cx.objects()?, new)?;
    if n.base != old.base {
        return Err(GbError::stale("HEAD moved during the stash"));
    }
    let c = combine(cx, &old.parts, &n.parts, into).await??;
    let base = old.base.as_str();
    let changes = |s: &Side| s.iter().map(|(p, (_, e))| (p.clone(), e.clone())).collect::<Vec<Change>>();
    let (i, w) = (changes(&c.i), changes(&c.w));
    // Both have untracked files, and the new one some the old one lacks: they need a commit of their own.
    let joined = match (&old.untracked, &n.untracked) {
        (Some(o), Some(_)) if !c.u.is_empty() => Some(o),
        _ => None,
    };
    let mut trees = vec![(base, i.iter().collect()), (base, w.iter().collect())];
    trees.extend(joined.map(|o| (o.as_str(), c.u.iter().collect())));
    let trees = write_trees(cx, &trees).await?;
    let (new_commits, parents) = {
        let repo = cx.objects()?;
        let mut made = vec![commit_like(&repo, &old.index, &trees[0], &[base])?];
        let mut parents = vec![base.to_string(), made[0].id.clone()];
        match joined {
            Some(o) => {
                let u = commit_like(&repo, o, &trees[2], &[])?;
                parents.push(u.id.clone());
                made.push(u);
            }
            None => parents.extend(old.untracked.clone().or_else(|| n.untracked.clone())),
        }
        let on: Vec<&str> = parents.iter().map(String::as_str).collect();
        made.push(commit_like(&repo, oid, &trees[1], &on)?);
        (made, parents)
    };
    write_commits(cx, &new_commits.iter().collect::<Vec<_>>()).await?;
    let stash = new_commits.last().map(|c| c.id.clone()).unwrap_or_default();
    // Read back from what git stored before anything goes: git's shape, each part both stashes'
    // changes and nothing else, and both's untracked files.
    let (now, parents_now) = {
        let repo = cx.objects()?;
        (shape_of(&repo, &stash)?, objects::parents(&repo, &stash)?)
    };
    let differs =
        |s: &Side| s.iter().filter(|(_, (b, e))| b != e).map(|(p, (_, e))| (p.clone(), e.clone())).collect::<Vec<_>>();
    let mut u = old.parts.u.clone();
    u.extend(n.parts.u.clone());
    if parents_now != parents
        || differs(&now.parts.i) != differs(&c.i)
        || differs(&now.parts.w) != differs(&c.w)
        || now.parts.u != u
    {
        return Err(GbError::other(format!("the combined stash {stash} doesn't hold both")));
    }
    let inv = cx.git_stash(["stash", "store", "-m", subject, stash.as_str()]);
    cx.run_git(inv).await?;
    cx.touch(ChangeKind::Stash);
    Ok(stash)
}

/// An add's moves, written ahead of its drops: on the run's own entry, or (`entry`) on the
/// entry a redo acts on, in place of the old ones.
fn write_moves(cx: &mut WriteCx<'_>, entry: Option<u64>, moves: Vec<StashMove>) -> Result<(), GbError> {
    match entry {
        None => moves.into_iter().try_for_each(|m| cx.record_stash(m)),
        Some(id) => edit(cx, id, |e| e.stashes = moves),
    }
}

/// Adds `paths`' `part` to the stash `into` (stash@{0}, listed as `subject`): they're stashed
/// (`push`, and its checks), then that stash is folded into `into` (`fold`); only once the
/// combined one is stored and checked do the two go. A file whose changes don't combine is
/// refused first, nothing changed. Returns the combined stash; `None`: nothing to stash. `seen`: the
/// status, when it was read just now.
#[allow(clippy::too_many_arguments)]
pub(super) async fn add(
    cx: &mut WriteCx<'_>,
    into: &str,
    subject: &str,
    message: &str,
    paths: &[String],
    part: StashPart,
    entry: Option<u64>,
    seen: Option<Seen>,
) -> Result<Option<String>, GbError> {
    let name = user_message(subject).to_string();
    let (cli, root) = (&cx.api.cli, cx.root);
    if at(cli, root, 0).await.as_deref() != Some(into) {
        return Err(GbError::stale("The latest stash changed; nothing was added"));
    }
    let old = shape_of(&cx.objects()?, into)?;
    let head = gix::open(root).map_err(gix_err)?.head_commit().ok().map(|c| c.id.to_string());
    if head.as_ref() != Some(&old.base) {
        return Err(GbError::new(
            GbErrorKind::InvalidInput,
            format!(
                "\"{name}\" was stashed on another commit (HEAD moved since): stash the changes on their own instead. Nothing changed"
            ),
        ));
    }
    let keys = old.parts.paths();
    if !keys.is_empty() {
        let seen = match seen {
            Some(s) => s,
            None => Seen::read(cli, root).await?,
        };
        combine(cx, &old.parts, &predicted(cx, paths, part, &keys, &seen).await?, &name).await??;
    }
    // The push reads the status again: the merges above took a while, and a file may have changed meanwhile.
    let Some((new, new_subject)) = push(cx, message, Some(paths), Some(part), None).await? else { return Ok(None) };
    let stash = match fold(cx, &old, into, &new, subject, &name).await {
        Ok(s) => s,
        Err(e) => {
            // The changes are in a stash of their own, kept: Undo applies it, as a push's.
            write_moves(
                cx,
                entry,
                vec![StashMove {
                    oid: new,
                    message: new_subject.clone(),
                    created: true,
                    without_index: false,
                    paths: Some(paths.to_vec()),
                    part: Some(part),
                    added: None,
                }],
            )?;
            return Err(GbError {
                message: format!(
                    "The changes are stashed on their own as \"{}\": they couldn't be added to \"{name}\" ({})",
                    user_message(&new_subject),
                    e.message
                ),
                ..e
            });
        }
    };
    let moves = vec![
        StashMove {
            oid: stash.clone(),
            message: subject.to_string(),
            created: true,
            without_index: false,
            paths: Some(paths.to_vec()),
            part: Some(part),
            added: Some(new.clone()),
        },
        StashMove {
            oid: into.to_string(),
            message: subject.to_string(),
            created: false,
            without_index: false,
            paths: None,
            part: None,
            added: None,
        },
    ];
    write_moves(cx, entry, moves)?;
    // Both are in the combined stash: one that stays listed is only logged.
    for gone in [new.as_str(), into] {
        if let Err(e) = drop_oid(cx, gone).await {
            tracing::warn!(target: "gitvolt_core::write", "the stash {gone}, added to {stash}, stays listed: {e}");
        }
    }
    forget_kept(cx, into);
    Ok(Some(stash))
}

/// An add's undo: the added changes go back into the files (their own stash applied, as a
/// push's undo), then the replaced stash is stored back on top and the combined one goes.
pub(super) async fn undo_add(
    cx: &mut WriteCx<'_>,
    combined: &StashMove,
    added: &str,
    replaced: &StashMove,
    without_index: bool,
) -> Result<(), GbError> {
    subject_of(&cx.api.cli, cx.root, &combined.oid).await?;
    if apply(cx, added, !without_index).await?.is_some() {
        return Err(GbError::new(GbErrorKind::Conflict, "The stash's changes conflict; it was kept"));
    }
    // Both listed between the two, never neither. Already listed (a retried undo): not twice.
    if subject_of(&cx.api.cli, cx.root, &replaced.oid).await.is_err() {
        store(cx, replaced).await?;
    }
    drop_oid(cx, &combined.oid).await
}

/// "Add staged/unstaged changes to <the latest stash>", a WIP list's file's or folder's.
pub(crate) struct StashAdd {
    /// The latest stash as shown: still stash@{0} when the add runs, or it's refused.
    pub into: String,
    /// Its subject, which the combined stash keeps.
    pub subject: String,
    /// The message of the stash of the added changes alone (never listed after).
    pub message: String,
    pub paths: Vec<String>,
    pub part: StashPart,
    /// The status `plan` read under the lock, for `run` right after it.
    pub(super) seen: std::sync::Mutex<Option<Seen>>,
}

impl WriteIntent for StashAdd {
    type Outcome = StashPushOutcome;
    fn kind(&self) -> OpKind {
        OpKind::Stash
    }
    fn label(&self) -> String {
        format!("add to stash \"{}\"", user_message(&self.subject))
    }
    fn undo(&self) -> Option<UndoKind> {
        Some(UndoKind::Stash)
    }
    async fn plan(&self, pre: &Pre<'_>) -> Result<Plan, GbError> {
        if self.paths.is_empty() {
            return Err(no_paths());
        }
        if at(&pre.api.cli, pre.root, 0).await.as_deref() != Some(self.into.as_str()) {
            return Err(GbError::stale("The latest stash changed; nothing was added"));
        }
        let seen = refuse_stash_push_in_the_way(pre, "stash", Some(&self.paths)).await?;
        *self.seen.lock().map_err(|_| GbError::other("the stash's plan is poisoned"))? = Some(seen);
        Ok(Plan::default())
    }
    async fn run(&self, cx: &mut WriteCx<'_>) -> Result<StashPushOutcome, GbError> {
        let seen = self.seen.lock().map_err(|_| GbError::other("the stash's plan is poisoned"))?.take();
        Ok(match add(cx, &self.into, &self.subject, &self.message, &self.paths, self.part, None, seen).await? {
            Some(oid) => StashPushOutcome::Stashed { oid },
            None => StashPushOutcome::NothingToStash,
        })
    }
}
