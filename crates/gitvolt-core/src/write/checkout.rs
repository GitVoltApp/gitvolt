//! Checkout. The case is resolved when the op runs, in `plan`:
//!
//! | target | local `<name>` | action |
//! |---|---|---|
//! | branch | here already | nothing |
//! | branch | elsewhere | refused: CheckedOutElsewhere |
//! | branch | — | `git switch --no-guess <name>` |
//! | remote | none | `git switch --no-guess --track -c <name> <remote>/<name>` |
//! | remote | elsewhere | refused: CheckedOutElsewhere (whatever the ancestry) |
//! | remote | here, equal or ahead | nothing |
//! | remote | equal or ahead | `git switch --no-guess <name>` |
//! | remote | behind, not checked out | CAS fast-forward, then switch |
//! | remote | behind, checked out here | `git merge --ff-only --no-autostash <remote>/<name>` (Rewind) |
//! | remote | diverged | `Diverged` (nothing runs, the oids shown come back); with `on_diverged: reset` (pinned to them by `expect`), a CAS move then a switch, or here a `read-tree -m -u` then the CAS (Rewind) |
//! | detached | — | `git switch --detach <oid>` (hex only, resolved to a commit) |
//!
//! Each autostashes (overlap with the commit the worktree moves to); the pipeline
//! restores it with `--index` whatever the run did (step 8), so a failed checkout never strands
//! the user's changes. A step that fails or is cancelled with HEAD where it was puts the paths it
//! touches back first (`put_back`), so the restore lands on the tree the user left.
//! A remote-tracking start is spelled as its full ref (`refs/remotes/<remote>/<name>`), so a tag
//! or local branch named `<remote>/<name>` can't win.
//!
//! Reset-here's `read-tree -m -u` runs no `post-checkout` hook and doesn't recurse into
//! submodules, as undo's Rewind; `git reset --keep` without recursion is the same.

use crate::api::blocking;
use crate::error::{GbError, GbErrorKind, gix_err};
use crate::events::{ChangeKind, OpKind};
use crate::git::GitInvocation;
use crate::journal::autostash::{AutostashRule, AutostashSpec};
use crate::journal::{RefMove, UndoKind};
use crate::write::precheck::{ahead_behind, display_worktree};
use crate::write::types::Confirm;
use crate::write::{Plan, Pre, WriteCx, WriteIntent, config};
use gix::ObjectId;
use gix::objs::tree::EntryKind;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::OnceLock;
use ts_rs::TS;

#[derive(Debug, Clone, Deserialize, Serialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
#[ts(export)]
pub enum CheckoutTarget {
    Branch {
        name: String,
    },
    /// `remote` and `branch` are separate: a remote's name may hold `/`.
    Remote {
        remote: String,
        branch: String,
        /// The local branch to create or track; the remote branch's own name when absent.
        #[serde(default)]
        #[ts(optional)]
        local: Option<String>,
    },
    /// A commit id (hex, 4 to 64 digits).
    Detached {
        oid: String,
    },
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum OnDiverged {
    Reset,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(tag = "status", rename_all = "camelCase", rename_all_fields = "camelCase")]
#[ts(export)]
pub enum CheckoutOutcome {
    Done {
        branch: Option<String>,
    },
    /// Nothing changed. The UI asks "<local> and <remote> have diverged (2 ahead, 3 behind)."
    /// [Reset <local> to <remote>] [Cancel], and Reset sends again with `on_diverged: reset` and
    /// `expect.refs` = { `refs/heads/<local>`: `localOid`, `refs/remotes/<remote>`: `remoteOid` }
    /// A commit or fetch since the dialog is RefMoved, never a bigger reset.
    Diverged {
        local: String,
        remote: String,
        ahead: u32,
        behind: u32,
        local_oid: String,
        remote_oid: String,
    },
}

#[derive(Debug, Clone)]
enum Case {
    Noop { name: String },
    Switch { name: String, to: String },
    Track { name: String, remote_ref: String, to: String },
    FastForward { name: String, remote: String, from: String, to: String },
    MergeFfOnly { remote: String, remote_ref: String, to: String },
    Diverged { name: String, remote: String, ahead: u32, behind: u32, local_oid: String, remote_oid: String },
    Reset { name: String, from: String, to: String, here: bool },
    Detach { oid: String },
}

pub(crate) struct Checkout {
    pub target: CheckoutTarget,
    pub on_diverged: Option<OnDiverged>,
    pub confirm: Confirm,
    case: OnceLock<Case>,
}

impl Checkout {
    pub(crate) fn new(target: CheckoutTarget, on_diverged: Option<OnDiverged>, confirm: Confirm) -> Self {
        Self { target, on_diverged, confirm, case: OnceLock::new() }
    }

    fn case(&self) -> Result<&Case, GbError> {
        self.case.get().ok_or_else(|| GbError::other("checkout ran without a plan"))
    }

    /// What the target is called: a detached one by its resolved commit once `plan` ran.
    fn target_name(&self) -> String {
        match (&self.target, self.case.get()) {
            (CheckoutTarget::Detached { .. }, Some(Case::Detach { oid })) => short(oid).to_string(),
            (CheckoutTarget::Detached { oid }, _) => short(oid).to_string(),
            (CheckoutTarget::Branch { name }, _) => name.clone(),
            (CheckoutTarget::Remote { remote, branch, .. }, _) => format!("{remote}/{branch}"),
        }
    }
}

fn heads(name: &str) -> String {
    format!("refs/heads/{name}")
}

/// The first seven characters (never a byte slice, whatever the request holds).
fn short(oid: &str) -> &str {
    oid.char_indices().nth(7).map_or(oid, |(i, _)| &oid[..i])
}

fn oid_of(s: &str) -> Option<ObjectId> {
    ObjectId::from_hex(s.as_bytes()).ok()
}

fn touch_all(cx: &mut WriteCx<'_>) {
    for k in [ChangeKind::Head, ChangeKind::Index, ChangeKind::Worktree] {
        cx.touch(k);
    }
}

/// The worktree other than this one whose HEAD is `full`, as the UI names it.
async fn elsewhere(pre: &Pre<'_>, full: &str) -> Result<Option<String>, GbError> {
    let worktrees = crate::worktree::list_worktrees(pre.root).await?;
    let main = worktrees.iter().find(|w| w.is_main).map(|w| w.path.clone()).unwrap_or_else(|| pre.h.workdir.clone());
    Ok(worktrees
        .iter()
        .find(|w| {
            w.branch.as_deref() == Some(full)
                && crate::platform::fs::canonicalize(&w.path).unwrap_or_else(|_| w.path.clone()) != pre.root
        })
        .map(|w| display_worktree(&main, &w.path)))
}

/// A detached target as a full commit oid. Only hex is accepted (not a ref name,
/// which would resolve gix's way and label the entry with it), and anything that isn't a commit
/// is NotFound before anything runs.
async fn commit_oid(pre: &Pre<'_>, given: &str) -> Result<String, GbError> {
    if !(4..=64).contains(&given.len()) || !given.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(GbError::new(GbErrorKind::InvalidInput, format!("Not a commit id: {}", short(given))));
    }
    let (root, spec) = (pre.root.to_path_buf(), given.to_ascii_lowercase());
    blocking(move || {
        let repo = gix::open(&root).map_err(gix_err)?;
        let found = repo
            .rev_parse_single(spec.as_str())
            .ok()
            .and_then(|id| id.object().ok()?.peel_to_commit().ok().map(|c| c.id.to_string()));
        found.ok_or_else(|| GbError::new(GbErrorKind::NotFound, format!("No commit {}", short(&spec))))
    })
    .await
}

/// `git switch --no-guess <name>` after the branch's ref was moved (a fast-forward or a reset of
/// a branch not checked out): if the switch fails and HEAD didn't land on it, the paths it touched
/// go back (`put_back`), then the ref (a CAS on the value just set), so a refusal or a Cancel
/// changes nothing (as undo's redo does).
async fn switch_after_move(cx: &mut WriteCx<'_>, name: &str, moved: &RefMove, message: &str) -> Result<(), GbError> {
    let inv = cx.git(["switch", "--no-guess", name]);
    let res = cx.run_git(inv).await;
    touch_all(cx);
    if let Err(mut e) = res {
        let landed = gix::open(cx.root)
            .ok()
            .and_then(|r| crate::write::head_state(&r).ok())
            .is_some_and(|now| now.branch.as_deref() == Some(name));
        if !landed {
            if let Some(to) = &moved.new {
                e = put_back(cx, to, e).await;
            }
            // Not after a stopped put-back: the worktree may still be partly the target's, and the
            // kept entry (with its ref move) is what the user looks at.
            if !cx.repair_stopped() {
                let back = [RefMove { name: moved.name.clone(), old: moved.new.clone(), new: moved.old.clone() }];
                if let Err(b) = cx.cas(&back, message).await {
                    tracing::warn!(target: "gitvolt_core::write", "putting {} back after a failed checkout: {b}", moved.name);
                }
            }
        }
        return Err(e);
    }
    Ok(())
}

/// A local step that moves the worktree to `to` failed (or was cancelled): its paths go back,
/// and the error says what couldn't.
pub(crate) async fn failed_move<T>(cx: &mut WriteCx<'_>, res: Result<T, GbError>, to: &str) -> Result<T, GbError> {
    match res {
        Ok(v) => Ok(v),
        Err(e) => Err(put_back(cx, to, e).await),
    }
}

/// `config::changes` sorts by key (`merge` before `remote`); git wrote `--track`'s keys as
/// `remote`, then `merge`. Redo replays them in the recorded order, so they're recorded in
/// git's, and the config file reads the same after a redo as after the checkout (a read).
async fn in_config_order(cx: &WriteCx<'_>, changes: &mut [crate::journal::ConfigChange]) {
    let inv = GitInvocation::new(cx.root, ["config", "--local", "--null", "--name-only", "--get-regexp", r"^branch\."]);
    let Ok(out) = cx.api.cli.run(inv).await else { return };
    let names: Vec<&[u8]> = out.stdout.split(|b| *b == 0).filter(|n| !n.is_empty()).collect();
    changes.sort_by_key(|c| names.iter().position(|n| *n == c.key.as_bytes()).unwrap_or(usize::MAX));
}

/// `update-index -q --refresh` before a `read-tree -m -u`: a file saved with the
/// same bytes would otherwise be "not uptodate" and block it. `repair`: a repair step
/// (`run_repair`: the op's Cancel doesn't stop it, a Stop does).
async fn refresh_index(cx: &mut WriteCx<'_>, repair: bool) {
    let args = ["update-index", "-q", "--refresh"];
    let _ = if repair {
        let inv = cx.git_repair(args);
        cx.run_repair(inv).await
    } else {
        let inv = cx.git(args);
        cx.run_git(inv).await
    };
    cx.touch(ChangeKind::Index);
}

// --- the put-back after an interrupted move ---
/// A tree or index entry: its blob and its kind (mode).
type Entry = (ObjectId, EntryKind);

/// One path a move touches: its entry in HEAD, in the target and in the index.
struct Touched {
    path: String,
    head: Option<Entry>,
    target: Option<Entry>,
    index: Option<Entry>,
}

/// What's in the worktree at a touched path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Found {
    /// Nothing there, or a parent that's now a file (ENOTDIR: a folder the target replaced by a
    /// file).
    Missing,
    Blob(Entry),
    /// A directory: put back only once it's gone (the removals below may empty it).
    Dir,
    /// Unreadable, or not hashed: left alone.
    Unknown,
}

/// A local step that moves the worktree to `to` (`git switch`, `merge --ff-only`,
/// `read-tree -m -u`) failed or was cancelled with HEAD where preflight saw it: git may have
/// rewritten some of the paths the move touches, and even the index, before it stopped. None of
/// those paths held the user's changes (dirty ∩ touched was autostashed), so each one whose
/// index entry and file are still as HEAD or `to` has them goes back to HEAD's (content and
/// mode); a path holding anything else is left alone. It runs before step 8 restores the
/// autostash, as repair steps (`run_repair`: a Stop ends them).
///
/// Returns the error the write reports: `failure` itself when everything went back. Otherwise
/// the entry is kept (`partial`), and the error (no longer a quiet Cancelled) names the paths
/// left as the step wrote them in its message and Details; after a Stop, the
/// entry is also blocked with the reason, since undoing it would act on a half-switched tree.
pub(crate) async fn put_back(cx: &mut WriteCx<'_>, to: &str, failure: GbError) -> GbError {
    let what = if failure.kind == GbErrorKind::Cancelled { "cancelled" } else { "failed" };
    let res =
        if cx.repair_stopped() { Err(GbError::other("Stopped restoring files")) } else { put_back_inner(cx, to).await };
    let (left, problem) = match res {
        Ok(left) => (left, None),
        Err(e) => (Vec::new(), Some(e)),
    };
    if problem.is_none() && left.is_empty() {
        return failure;
    }
    cx.partial = true;
    let mut details: Vec<String> = Vec::new();
    let message = if cx.repair_stopped() {
        let why = format!(
            "Restoring files after the {what} checkout was stopped: some files may still be as it left them. Check the working copy"
        );
        if let Err(e) = cx.edit_entry(|entry| entry.blocked = Some(why.clone())) {
            tracing::warn!(target: "gitvolt_core::write", "blocking the entry of a stopped put-back: {e}");
        }
        why
    } else if let Some(p) = &problem {
        tracing::warn!(target: "gitvolt_core::write", "putting the worktree back after a {what} move to {}: {p}", short(to));
        details.push(format!("Putting the files back failed: {}", p.message));
        details.extend(p.stderr.clone());
        format!("The {what} checkout couldn't put every file back; check the working copy")
    } else {
        let shown: Vec<&str> = left.iter().take(3).map(String::as_str).collect();
        let more = if left.len() > 3 { format!(" and {} more", left.len() - 3) } else { String::new() };
        format!(
            "The checkout was {what}; {} left as it wrote {}: {}{more}",
            plural(left.len(), "file was", "files were"),
            if left.len() == 1 { "it" } else { "them" },
            shown.join(", ")
        )
    };
    if !left.is_empty() {
        details.push("Left as the interrupted checkout wrote them:".into());
        details.extend(left.iter().map(|p| format!("  {p}")));
    }
    details.push(format!("The checkout: {}", failure.message));
    details.extend(failure.stderr.clone());
    GbError { stderr: Some(details.join("\n")), ..GbError::other(message) }
}

fn plural(n: usize, one: &str, many: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {many}") }
}

fn tree_entry(tree: &gix::Tree<'_>, path: &str) -> Option<Entry> {
    tree.lookup_entry_by_path(path)
        .ok()
        .flatten()
        .filter(|e| !e.mode().is_tree())
        .map(|e| (e.object_id(), e.mode().kind()))
}

/// The paths it left alone.
async fn put_back_inner(cx: &mut WriteCx<'_>, to: &str) -> Result<Vec<String>, GbError> {
    let Some(to) = oid_of(to) else { return Ok(Vec::new()) };
    let (root, before) = (cx.root.to_path_buf(), cx.before.head.clone());
    let (rows, hash_kind, file_mode) = blocking(move || {
        let repo = gix::open(&root).map_err(gix_err)?;
        let (hash_kind, file_mode) =
            (repo.object_hash(), repo.config_snapshot().boolean("core.fileMode").unwrap_or(true));
        // HEAD moved: the step landed (a hook failed after it), and nothing goes back.
        if crate::write::head_state(&repo)? != before {
            return Ok((Vec::new(), hash_kind, file_mode));
        }
        let Some(head) = before.oid.as_deref().and_then(oid_of) else { return Ok((Vec::new(), hash_kind, file_mode)) };
        let paths = crate::write::precheck::tree_diff_paths(&repo, head, to)?;
        let head_tree = repo.find_commit(head).map_err(gix_err)?.tree().map_err(gix_err)?;
        let to_tree = repo.find_commit(to).map_err(gix_err)?.tree().map_err(gix_err)?;
        let index = repo.index_or_empty().map_err(gix_err)?;
        let rows: Vec<Touched> = paths
            .into_iter()
            .map(|p| Touched {
                head: tree_entry(&head_tree, &p),
                target: tree_entry(&to_tree, &p),
                index: index
                    .entry_by_path(p.as_str().into())
                    .and_then(|e| Some((e.id, e.mode.to_tree_entry_mode()?.kind()))),
                path: p,
            })
            .collect();
        Ok((rows, hash_kind, file_mode))
    })
    .await?;
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    // Without core.fileMode, the executable bit isn't tracked.
    let norm = |k: EntryKind| if !file_mode && k == EntryKind::BlobExecutable { EntryKind::Blob } else { k };
    let found = worktree_ids(cx, &rows, hash_kind).await?;
    let (mut left, mut unstage, mut checkout, mut remove, mut dirs) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for (row, found) in rows.iter().zip(found) {
        // Content as HEAD or the target has it (the mode is put back either way).
        let ours =
            |e: Option<Entry>| e.map(|e| e.0) == row.head.map(|e| e.0) || e.map(|e| e.0) == row.target.map(|e| e.0);
        let file_ok = match found {
            Found::Missing | Found::Dir => true,
            Found::Blob(e) => ours(Some(e)),
            Found::Unknown => false,
        };
        // A file removed below must not sit under a symlink the step left.
        let linked = leading_symlink(cx.root, &row.path);
        if !ours(row.index) || !file_ok || linked {
            tracing::warn!(target: "gitvolt_core::write", "{} changed during the failed move: left as it is", row.path);
            left.push(row.path.clone());
            continue;
        }
        if row.index != row.head {
            unstage.push(row.path.clone());
        }
        match (row.head, found) {
            (Some(h), Found::Blob(e)) if e.0 == h.0 && norm(e.1) == norm(h.1) => {}
            (Some(_), Found::Dir) => dirs.push(row.path.clone()),
            (Some(_), _) => checkout.push(row.path.clone()),
            (None, Found::Blob(_)) => remove.push(row.path.clone()),
            (None, _) => {}
        }
    }
    let nul = |paths: &[String]| paths.iter().flat_map(|p| p.bytes().chain([0])).collect::<Vec<u8>>();
    // 1. The index entries the step wrote go back to HEAD's.
    if !unstage.is_empty() {
        let inv = cx
            .git_repair(["reset", "-q", "HEAD", "--pathspec-from-file=-", "--pathspec-file-nul"])
            .env("GIT_LITERAL_PATHSPECS", "1")
            .stdin(nul(&unstage));
        cx.run_repair(inv).await?;
        cx.touch(ChangeKind::Index);
    }
    // 2. Files the step added (not in HEAD) go, and the folders that leaves empty.
    for p in &remove {
        let full = cx.root.join(p);
        std::fs::remove_file(&full)?;
        prune_empty(cx.root, full.parent());
        cx.touch(ChangeKind::Worktree);
    }
    // 3. HEAD's files come back from the index (now HEAD's for these paths), with their modes; a
    //    folder the step made in place of one only once the removals emptied it.
    for p in dirs {
        if cx.root.join(&p).exists() {
            left.push(p);
        } else {
            checkout.push(p);
        }
    }
    if !checkout.is_empty() {
        let inv = cx.git_repair(["checkout-index", "-f", "-q", "-z", "--stdin"]).stdin(nul(&checkout));
        cx.run_repair(inv).await?;
        cx.touch(ChangeKind::Worktree);
    }
    Ok(left)
}

/// Whether a folder on `rel`'s way down from `root` is a symlink.
fn leading_symlink(root: &Path, rel: &str) -> bool {
    let mut at = root.to_path_buf();
    let parts: Vec<&str> = rel.split('/').collect();
    parts[..parts.len().saturating_sub(1)].iter().any(|part| {
        at.push(part);
        at.symlink_metadata().is_ok_and(|m| m.file_type().is_symlink())
    })
}

/// Removes `dir` and its parents while they're empty, never `root` itself.
fn prune_empty(root: &Path, mut dir: Option<&Path>) {
    while let Some(d) = dir {
        if d == root || !d.starts_with(root) || std::fs::remove_dir(d).is_err() {
            return;
        }
        dir = d.parent();
    }
}

/// Each touched path's file as git would store it (clean filters applied, nothing written:
/// `hash-object --stdin-paths` without `-w`, a repair step so a Stop ends a hung filter); a
/// symlink hashes its target.
async fn worktree_ids(
    cx: &mut WriteCx<'_>,
    rows: &[Touched],
    hash_kind: gix::hash::Kind,
) -> Result<Vec<Found>, GbError> {
    let mut found = vec![Found::Unknown; rows.len()];
    let mut regular: Vec<(usize, EntryKind)> = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        let full = cx.root.join(&row.path);
        found[i] = match full.symlink_metadata() {
            Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => {
                Found::Missing
            }
            Err(_) => Found::Unknown,
            Ok(m) if m.file_type().is_symlink() => match std::fs::read_link(&full) {
                Ok(t) => {
                    gix::objs::compute_hash(hash_kind, gix::objs::Kind::Blob, &t.into_os_string().into_encoded_bytes())
                        .map_or(Found::Unknown, |id| Found::Blob((id, EntryKind::Link)))
                }
                Err(_) => Found::Unknown,
            },
            Ok(m) if m.is_dir() => Found::Dir,
            Ok(m) if m.is_file() && !row.path.contains('\n') => {
                regular.push((
                    i,
                    if crate::platform::fs::mode(&m) & 0o111 != 0 {
                        EntryKind::BlobExecutable
                    } else {
                        EntryKind::Blob
                    },
                ));
                Found::Unknown
            }
            Ok(_) => Found::Unknown,
        };
    }
    if !regular.is_empty() {
        let list: String = regular.iter().map(|(i, _)| format!("{}\n", rows[*i].path)).collect();
        let out = cx
            .run_repair(GitInvocation::new(cx.root, ["hash-object", "--stdin-paths"]).stdin(list.into_bytes()))
            .await?;
        let ids: Vec<ObjectId> =
            String::from_utf8_lossy(&out.stdout).lines().filter_map(|l| oid_of(l.trim())).collect();
        if ids.len() == regular.len() {
            for ((i, kind), id) in regular.into_iter().zip(ids) {
                found[i] = Found::Blob((id, kind));
            }
        }
    }
    Ok(found)
}
// --- end the put-back ---

impl WriteIntent for Checkout {
    type Outcome = CheckoutOutcome;
    fn kind(&self) -> OpKind {
        OpKind::Checkout
    }
    fn label(&self) -> String {
        format!("checkout {}", self.target_name())
    }
    /// `run` changes it to Rewind when the checked-out branch moved in place.
    fn undo(&self) -> Option<UndoKind> {
        Some(UndoKind::Switch)
    }
    /// `post-checkout`, and the merge hooks of `--ff-only`.
    fn runs_hooks(&self) -> bool {
        true
    }
    fn refs(&self) -> Vec<String> {
        match &self.target {
            CheckoutTarget::Branch { name } => vec![heads(name)],
            CheckoutTarget::Remote { remote, branch, local } => {
                vec![heads(local.as_ref().unwrap_or(branch)), format!("refs/remotes/{remote}/{branch}")]
            }
            CheckoutTarget::Detached { .. } => Vec::new(),
        }
    }
    fn confirm(&self) -> Confirm {
        self.confirm
    }
    async fn plan(&self, pre: &Pre<'_>) -> Result<Plan, GbError> {
        let here_branch = pre.before.head.branch.clone();
        let read = |name: &str| pre.before.refs.get(name).cloned().flatten();
        let case = match &self.target {
            CheckoutTarget::Branch { name } => {
                let Some(to) = read(&heads(name)) else {
                    return Err(GbError::new(GbErrorKind::NotFound, format!("No branch {name}")));
                };
                if here_branch.as_deref() == Some(name.as_str()) {
                    Case::Noop { name: name.clone() }
                } else if let Some(shown) = elsewhere(pre, &heads(name)).await? {
                    return Err(GbError::checked_out_elsewhere(name, &shown));
                } else {
                    Case::Switch { name: name.clone(), to }
                }
            }
            CheckoutTarget::Remote { remote, branch, local: pick } => {
                let lname = pick.as_ref().unwrap_or(branch);
                let remote_ref = format!("refs/remotes/{remote}/{branch}");
                let shown_remote = format!("{remote}/{branch}");
                let Some(to) = read(&remote_ref) else {
                    return Err(GbError::new(GbErrorKind::NotFound, format!("No branch {shown_remote}")));
                };
                let here = here_branch.as_deref() == Some(lname.as_str());
                match read(&heads(lname)) {
                    None => Case::Track { name: lname.clone(), remote_ref, to },
                    Some(local) => {
                        // Every case below lands this worktree on the branch: one checked out in
                        // another worktree is refused first, before any question is asked.
                        if !here && let Some(shown) = elsewhere(pre, &heads(lname)).await? {
                            return Err(GbError::checked_out_elsewhere(lname, &shown));
                        }
                        let (ahead, behind) = ahead_behind(&pre.api.cli, pre.root, &local, &to).await?;
                        match (ahead, behind) {
                            (_, 0) if here => Case::Noop { name: lname.clone() },
                            (_, 0) => Case::Switch { name: lname.clone(), to: local },
                            (0, _) if here => Case::MergeFfOnly { remote: shown_remote, remote_ref, to },
                            (0, _) => Case::FastForward { name: lname.clone(), remote: shown_remote, from: local, to },
                            (ahead, behind) => match self.on_diverged {
                                None => Case::Diverged {
                                    name: lname.clone(),
                                    remote: shown_remote,
                                    ahead,
                                    behind,
                                    local_oid: local,
                                    remote_oid: to,
                                },
                                Some(OnDiverged::Reset) => {
                                    // The Reset is the one the dialog showed. Preflight
                                    // compared `expect` with the refs (RefMoved when they moved).
                                    if !pre.expect.refs.contains_key(&heads(lname))
                                        || !pre.expect.refs.contains_key(&remote_ref)
                                    {
                                        return Err(GbError::new(
                                            GbErrorKind::InvalidInput,
                                            format!("Reset {lname} needs the commits the question showed"),
                                        ));
                                    }
                                    Case::Reset { name: lname.clone(), from: local, to, here }
                                }
                            },
                        }
                    }
                }
            }
            CheckoutTarget::Detached { oid } => Case::Detach { oid: commit_oid(pre, oid).await? },
        };
        // Autostash on overlap with the commit the worktree moves to.
        let moves_to = match &case {
            Case::Noop { .. } | Case::Diverged { .. } => None,
            Case::Switch { to, .. }
            | Case::Track { to, .. }
            | Case::MergeFfOnly { to, .. }
            | Case::FastForward { to, .. }
            | Case::Reset { to, .. } => Some(to.clone()),
            Case::Detach { oid } => Some(oid.clone()),
        };
        // Every case that moves the worktree (`git switch`, `--track`, `--detach`, `merge
        // --ff-only`, Reset-here's `read-tree -m -u`, and the switch after a CAS) is a two-way
        // move from HEAD's tree to `to`'s: one that writes a file where a populated submodule or
        // an embedded clone sits deletes it whole, and a clean one isn't dirty, so the autostash
        // never sees it. Refused before anything runs.
        // The same check says what the move sweeps away with a directory: the autostash rule carries it.
        let (mut rule, mut moved) = (AutostashRule::Overlap, None);
        if let (Some(from), Some(to)) =
            (pre.before.head.oid.as_deref().and_then(oid_of), moves_to.as_deref().and_then(oid_of))
        {
            (rule, moved) =
                crate::write::precheck::refuse_repos_in_the_way(&pre.api.cli, pre.root, from, to, "checkout")
                    .await?
                    .into_rule(rule);
        }
        let _ = self.case.set(case);
        let autostash = moves_to.and_then(|t| oid_of(&t)).map(|t| AutostashSpec {
            rule,
            target: Some(t),
            op: self.label(),
            target_name: Some(self.target_name()),
            moved,
        });
        Ok(Plan { autostash, ..Plan::default() })
    }
    async fn run(&self, cx: &mut WriteCx<'_>) -> Result<CheckoutOutcome, GbError> {
        let done = |name: Option<&str>| CheckoutOutcome::Done { branch: name.map(str::to_string) };
        match self.case()?.clone() {
            Case::Noop { name } => Ok(done(Some(&name))),
            Case::Diverged { name, remote, ahead, behind, local_oid, remote_oid } => {
                Ok(CheckoutOutcome::Diverged { local: name, remote, ahead, behind, local_oid, remote_oid })
            }
            Case::Switch { name, to } => {
                let inv = cx.git(["switch", "--no-guess", name.as_str()]);
                let res = cx.run_git(inv).await;
                touch_all(cx);
                failed_move(cx, res, &to).await?;
                Ok(done(Some(&name)))
            }
            Case::Track { name, remote_ref, to } => {
                let before = config::branch_config(&cx.api.cli, cx.root, &name).await?;
                let inv = cx.git(["switch", "--no-guess", "--track", "-c", name.as_str(), remote_ref.as_str()]);
                let res = cx.run_git(inv).await;
                touch_all(cx);
                let res = failed_move(cx, res, &to).await;
                // Whatever git did: a branch it created comes with its config, which undo replays.
                match config::branch_config(&cx.api.cli, cx.root, &name).await {
                    Ok(after) => {
                        let mut changes = config::changes(&before, &after);
                        in_config_order(cx, &mut changes).await;
                        cx.record_config(changes)?;
                    }
                    // Unknown, so the entry can't undo it faithfully: kept, and blocked
                    // with the reason (undo would delete the branch and leave its config).
                    Err(e) => {
                        tracing::warn!(target: "gitvolt_core::write", "reading branch.{name}.* after the checkout: {e}");
                        cx.partial = true;
                        let why = format!(
                            "Couldn't read {name}'s config after the checkout ({}), so it can't be undone",
                            e.message
                        );
                        cx.edit_entry(|entry| entry.blocked = Some(why))?;
                    }
                }
                res?;
                Ok(done(Some(&name)))
            }
            Case::FastForward { name, remote, from, to } => {
                let moved = RefMove { name: heads(&name), old: Some(from), new: Some(to) };
                let message = format!("merge {remote}: Fast-forward");
                cx.cas(std::slice::from_ref(&moved), &message).await?;
                switch_after_move(cx, &name, &moved, &message).await?;
                Ok(done(Some(&name)))
            }
            Case::MergeFfOnly { remote, remote_ref, to } => {
                cx.set_undo(UndoKind::Rewind)?;
                // Git never makes its own stash behind ours (`merge.autoStash`), and
                // the reflog reads `merge <remote>/<b>: Fast-forward`, as the FastForward case's.
                let inv = cx
                    .git(["merge", "--ff-only", "--no-autostash", "-q", remote_ref.as_str()])
                    .env("GIT_REFLOG_ACTION", format!("merge {remote}"));
                let res = cx.run_git(inv).await;
                touch_all(cx);
                failed_move(cx, res, &to).await?;
                Ok(done(cx.before.head.branch.as_deref()))
            }
            Case::Reset { name, from, to, here } => {
                let moved = RefMove { name: heads(&name), old: Some(from.clone()), new: Some(to.clone()) };
                let message = format!("gitvolt: reset {name} to {}", short(&to));
                if here {
                    // Rewind-style: the two-way read-tree carries local changes and refuses
                    // on overlap; then the CAS; a failed CAS reverses the read-tree.
                    cx.set_undo(UndoKind::Rewind)?;
                    refresh_index(cx, false).await;
                    let inv = cx.git(["read-tree", "-m", "-u", from.as_str(), to.as_str()]);
                    let res = cx.run_git(inv).await;
                    touch_all(cx);
                    failed_move(cx, res, &to).await?;
                    if let Err(e) = cx.cas(std::slice::from_ref(&moved), &message).await {
                        refresh_index(cx, true).await;
                        let back = cx.git_repair(["read-tree", "-m", "-u", to.as_str(), from.as_str()]);
                        if let Err(b) = cx.run_repair(back).await {
                            tracing::warn!(target: "gitvolt_core::write", "reading the tree back after a failed reset of {name}: {b}");
                            return Err(put_back(cx, &to, e).await);
                        }
                        return Err(e);
                    }
                } else {
                    cx.cas(std::slice::from_ref(&moved), &message).await?;
                    switch_after_move(cx, &name, &moved, &message).await?;
                }
                Ok(done(Some(&name)))
            }
            Case::Detach { oid } => {
                let inv = cx.git(["switch", "--detach", oid.as_str()]);
                let res = cx.run_git(inv).await;
                touch_all(cx);
                failed_move(cx, res, &oid).await?;
                Ok(done(None))
            }
        }
    }
}

#[cfg(test)]
mod tests;
