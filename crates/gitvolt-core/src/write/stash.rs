//! Stashes. Identity is the stash commit's oid, never a list position:
//! `stash@{n}` is found by oid in `git stash list` (a read) under the lock, just before each
//! command, and checked again (`rev-parse`) so a stack that shifted is never acted on blindly.
//! - Push: `git stash push --include-untracked -m <message> [-- <paths>]`; journaled (undo
//!   applies it with `--index` and drops it; redo pushes again and records the new oid). A push
//!   of some paths takes a staged rename's both sides, and keeps only their changes (`narrow`).
//!   Paths are git's bytes throughout (a name needn't be UTF-8).
//! - A WIP list's Stash takes that list's part (`StashPart`): Unstaged's is git's push of the
//!   files with unstaged changes, their staged part then checked out again (`keep_staged`);
//!   Staged's is built here (`push_staged`), git's `--staged` taking the whole index.
//! - An apply with `--index` while other files are staged runs on a temp index (`index_aside`):
//!   git's own resets the whole index first, and refuses then, losing what was staged. An index
//!   part that's staged already is a no-op, and a staged part only goes into edited files by a
//!   3-way merge (`Route`, `merged`).
//! - Add (to the latest stash, a WIP list's part): the part is pushed, then folded into
//!   stash@{0} (`fold`), each part 3-way merged with the stash's own; the combined stash is
//!   stored and checked before the two go. Journaled: undo applies the part's own stash
//!   (`StashMove.added`) and stores the old one back on top; redo adds again.
//! - Apply: `git stash apply --index <oid>` (or without `--index` once confirmed); not journaled.
//! - Pop: snapshot `before`, apply, and drop on a clean apply; journaled (undo restores
//!   `before` and stores the stash back; redo pops again). A conflicting pop keeps the stash,
//!   as git's own does.
//! - Drop: journaled (undo `git stash store -m <subject> <oid>`; redo drops again).

use crate::api::{blocking, Api};
use crate::error::{gix_err, ErrorDetail, GbError, GbErrorKind};
use crate::events::{ChangeKind, OpKind};
use crate::git::{GitCli, GitInvocation};
use crate::journal::{snapshot, JournalEntry, StashMove, UndoKind};
use crate::write::types::WriteResult;
use crate::write::{precheck, run_write, Plan, Pre, WriteCx, WriteIntent};
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::path::Path;
use ts_rs::TS;

/// `On main: Fix x` → `Fix x`; `WIP on main: 1a2b3c4 x` → `1a2b3c4 x`.
pub(crate) fn user_message(subject: &str) -> &str {
    for prefix in ["On ", "WIP on "] {
        if let Some(rest) = subject.strip_prefix(prefix)
            && let Some((_, msg)) = rest.split_once(": ")
        {
            return msg;
        }
    }
    subject
}

fn gone() -> GbError {
    GbError::new(GbErrorKind::NotFound, "That stash is gone")
}

/// `(oid, reflog subject)` of every stash, newest first (a read).
pub(crate) async fn stash_list(cli: &GitCli, root: &Path) -> Result<Vec<(String, String)>, GbError> {
    let out = cli.run(GitInvocation::new(root, ["stash", "list", "--format=%H%x00%gs"])).await?;
    Ok(String::from_utf8_lossy(&out.stdout).lines().filter_map(|l| l.split_once('\0').map(|(o, s)| (o.to_string(), s.to_string()))).collect())
}

/// The subject of the stash `oid` (its newest listing), or "That stash is gone".
async fn subject_of(cli: &GitCli, root: &Path, oid: &str) -> Result<String, GbError> {
    stash_list(cli, root).await?.into_iter().find(|(o, _)| o == oid).map(|(_, s)| s).ok_or_else(gone)
}

/// What `stash@{n}` is now (a read).
async fn at(cli: &GitCli, root: &Path, n: usize) -> Option<String> {
    let at = format!("stash@{{{n}}}");
    let out = cli.run(GitInvocation::new(root, ["rev-parse", "--verify", "-q", at.as_str()])).await.ok()?;
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// `git stash drop stash@{n}`, once `stash@{n}` is checked to be `oid` just before. git's
/// `Dropped stash@{n} (<oid>)` is checked after: another process's stash dropped
/// in between is stored back at once, and the drop refused. `cancellable: false`: the op's
/// Cancel can't stop it midway (the multi-line push's drop/store pair).
pub(crate) async fn drop_at(cx: &mut WriteCx<'_>, n: usize, oid: &str, cancellable: bool) -> Result<(), GbError> {
    if at(&cx.api.cli, cx.root, n).await.as_deref() != Some(oid) {
        return Err(GbError::stale("The stash list changed; nothing was dropped"));
    }
    let at = format!("stash@{{{n}}}");
    let args = ["stash", "drop", at.as_str()];
    let inv = if cancellable { cx.git(args) } else { cx.git_stash(args) };
    let out = cx.run_git(inv).await?;
    cx.touch(ChangeKind::Stash);
    match dropped_oid(&String::from_utf8_lossy(&out.stdout)) {
        Some(other) if other != oid => {
            // Its reflog line is gone with it: the commit's subject is the same line (`On x: …`).
            let subject = cx.api.cli.run(GitInvocation::new(cx.root, ["show", "-s", "--format=%s", other.as_str()])).await.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
            let inv = cx.git_stash(["stash", "store", "-m", subject.as_str(), other.as_str()]);
            if let Err(e) = cx.run_git(inv).await {
                tracing::warn!(target: "gitvolt_core::write", "storing back the stash {other} dropped by mistake: {e}");
            }
            Err(GbError::stale("The stash list changed; nothing was dropped"))
        }
        _ => Ok(()),
    }
}

/// `Dropped refs/stash@{0} (1a2b…)` → `1a2b…`.
fn dropped_oid(printed: &str) -> Option<String> {
    printed.lines().find(|l| l.starts_with("Dropped "))?.rsplit_once('(')?.1.split_once(')').map(|(o, _)| o.trim().to_string())
}

/// `git stash drop stash@{n}`, `n` found by oid and checked again just before.
pub(crate) async fn drop_oid(cx: &mut WriteCx<'_>, oid: &str) -> Result<(), GbError> {
    let n = stash_list(&cx.api.cli, cx.root).await?.iter().position(|(o, _)| o == oid).ok_or_else(gone)?;
    drop_at(cx, n, oid, true).await
}

/// A stash the user popped or dropped: a kept record for it (an autostash's banner) would
/// now offer Apply of a stash that's gone, so it goes too. Best effort: the
/// banner is also hidden at read time while its stash isn't listed (`Api::journal_state`).
fn forget_kept(cx: &mut WriteCx<'_>, oid: &str) {
    match cx.api.journal(cx.root).and_then(|s| s.update(|j| j.forget_kept_stash(oid))) {
        Ok(gone) => cx.journal_changed |= gone,
        Err(e) => tracing::warn!(target: "gitvolt_core::write", "clearing the kept record of stash {oid}: {e}"),
    }
}

/// After a failed drop: the move recorded ahead goes when the stash is still listed (nothing
/// was dropped). `true`: it went.
async fn unrecord_if_listed(cx: &mut WriteCx<'_>, oid: &str) -> bool {
    if subject_of(&cx.api.cli, cx.root, oid).await.is_err() {
        return false;
    }
    if let Err(e) = cx.edit_entry(|e| e.stashes.retain(|m| m.oid != oid)) {
        tracing::warn!(target: "gitvolt_core::write", "unrecording the stash {oid}: {e}");
    }
    true
}

/// NUL-separated names from a read.
async fn names(cli: &GitCli, root: &Path, args: &[&str]) -> Result<Vec<String>, GbError> {
    let out = cli.run(GitInvocation::new(root, args.iter().copied())).await?;
    Ok(out.stdout.split(|b| *b == 0).filter(|s| !s.is_empty()).map(|s| String::from_utf8_lossy(s).into_owned()).collect())
}

/// A `stash push -u` (the Stash button, a file's Stash, the redo of one) is refused where
/// HEAD's file would be written over a repository (`precheck::stash_push_in_the_way`).
pub(crate) async fn refuse_stash_push_in_the_way(pre: &Pre<'_>, what: &str, paths: Option<&[String]>) -> Result<(), GbError> {
    let tracked = precheck::dirty(&pre.api.cli, pre.root).await?.tracked;
    // The check reads paths as text: a rename's other side whose name isn't UTF-8 isn't checked.
    let scope = match paths {
        Some(p) => Some(with_renames(&pre.api.cli, pre.root, p).await?.into_iter().filter_map(|p| String::from_utf8(p).ok()).collect::<Vec<_>>()),
        None => None,
    };
    match Box::pin(precheck::stash_push_in_the_way(&pre.api.cli, pre.root, &tracked, scope.as_deref())).await?.first() {
        Some(p) => Err(precheck::repository_in_the_way(p, what)),
        None => Ok(()),
    }
}

/// An apply of `oid` (apply, pop, the undo of a push, the redo of a pop, a
/// kept stash's Apply) is refused where a file of the stash would be written over a repository
/// (`precheck::stash_apply_in_the_way`).
pub(crate) async fn refuse_stash_apply_in_the_way(pre: &Pre<'_>, oid: &str, what: &str) -> Result<(), GbError> {
    match Box::pin(precheck::stash_apply_in_the_way(&pre.api.cli, pre.root, oid)).await?.first() {
        Some(p) => Err(precheck::repository_in_the_way(p, what)),
        None => Ok(()),
    }
}

/// The paths a stash's apply writes: its worktree and index changes, and its untracked files.
async fn stash_paths(cli: &GitCli, root: &Path, oid: &str) -> Result<Vec<String>, GbError> {
    let (base, index, third) = (format!("{oid}^1"), format!("{oid}^2"), format!("{oid}^3"));
    let mut paths = names(cli, root, &["diff", "--no-renames", "--name-only", "-z", &base, oid]).await?;
    paths.extend(names(cli, root, &["diff", "--no-renames", "--name-only", "-z", &base, &index]).await?);
    // `-q`: a stash without untracked files has no third parent.
    if cli.run(GitInvocation::new(root, ["rev-parse", "--verify", "-q", third.as_str()])).await.is_ok() {
        paths.extend(names(cli, root, &["ls-tree", "-r", "-z", "--name-only", &third]).await?);
    }
    paths.sort();
    paths.dedup();
    Ok(paths)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(tag = "status", rename_all = "camelCase", rename_all_fields = "camelCase")]
#[ts(export)]
pub enum StashPushOutcome {
    Stashed { oid: String },
    /// git found nothing to stash: no entry, no stash; the toast says so.
    NothingToStash,
}

/// Which part of some paths' changes a WIP list's Stash takes: the list it was started from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum StashPart {
    /// Their staged changes; the unstaged edits stay in the files, unstaged.
    Staged,
    /// Their unstaged changes and untracked files; the staged changes stay staged.
    Unstaged,
}

impl StashPart {
    fn word(self) -> &'static str {
        match self {
            Self::Staged => "staged",
            Self::Unstaged => "unstaged",
        }
    }
}

pub(crate) struct StashPush {
    /// The whole WIP draft, or `WIP on <branch>` (`(no branch)`) when it was empty; for some
    /// paths, `WIP on <branch>: <path>` (`<path> and N more`), and the part (`(staged)`).
    pub message: String,
    /// Only these files and folders (a WIP file's or folder's Stash); `None`: every change.
    pub paths: Option<Vec<String>>,
    /// Only that part of the paths' changes; `None`: all of them.
    pub part: Option<StashPart>,
}

impl StashPush {
    /// Fills the empty message from HEAD, read before the run, the paths and the part.
    pub(crate) fn new(message: String, branch: Option<&str>, paths: Option<Vec<String>>, part: Option<StashPart>) -> Self {
        let on = format!("WIP on {}", branch.unwrap_or("(no branch)"));
        let message = match (&paths, message.trim().is_empty()) {
            (_, false) => message,
            (Some(p), true) if !p.is_empty() => {
                let named = match p.len() - 1 {
                    0 => format!("{on}: {}", p[0]),
                    n => format!("{on}: {} and {n} more", p[0]),
                };
                match part {
                    Some(part) => format!("{named} ({})", part.word()),
                    None => named,
                }
            }
            _ => on,
        };
        Self { message, paths, part }
    }
}

/// A path as git's bytes: a name needn't be UTF-8.
type Bytes = Vec<u8>;

/// `p` is `scope`'s path or under one of its folders.
fn within(p: &[u8], scope: &[Bytes]) -> bool {
    scope.iter().any(|s| p == s.as_slice() || p.strip_prefix(s.as_slice()).is_some_and(|rest| rest.first() == Some(&b'/')))
}

/// NUL-separated names from a read, as git's bytes.
async fn raw_names(cli: &GitCli, root: &Path, args: &[&str]) -> Result<Vec<Bytes>, GbError> {
    let out = cli.run(GitInvocation::new(root, args.iter().copied())).await?;
    Ok(out.stdout.split(|b| *b == 0).filter(|s| !s.is_empty()).map(<[u8]>::to_vec).collect())
}

/// Paths for `--pathspec-from-file=- --pathspec-file-nul`.
fn nul_bytes(paths: &[Bytes]) -> Vec<u8> {
    paths.iter().flat_map(|p| p.iter().copied().chain([0])).collect()
}

/// A read's output, its last newline dropped.
async fn read_text(cli: &GitCli, root: &Path, args: &[&str]) -> Result<String, GbError> {
    Ok(String::from_utf8_lossy(&cli.run(GitInvocation::new(root, args.iter().copied())).await?.stdout).trim().to_string())
}

/// `paths` and the other side of each staged rename with a side in them: a stash of one side
/// alone would leave half the rename staged (a deletion, or a copy).
async fn with_renames(cli: &GitCli, root: &Path, paths: &[String]) -> Result<Vec<Bytes>, GbError> {
    renames_of(cli, root, paths.iter().map(|p| p.as_bytes().to_vec()).collect()).await
}

/// `with_renames` of git's bytes.
async fn renames_of(cli: &GitCli, root: &Path, asked: Vec<Bytes>) -> Result<Vec<Bytes>, GbError> {
    let mut out = asked.clone();
    // No HEAD: git refuses the stash, and there's no rename.
    if cli.run(GitInvocation::new(root, ["rev-parse", "--verify", "-q", "HEAD"])).await.is_err() {
        return Ok(out);
    }
    let mut it = raw_names(cli, root, &["diff-index", "--cached", "-M", "--name-status", "-z", "HEAD"]).await?.into_iter();
    while let Some(status) = it.next() {
        let Some(a) = it.next() else { break };
        if !status.starts_with(b"R") {
            continue;
        }
        let Some(b) = it.next() else { break };
        if within(&a, &asked) || within(&b, &asked) {
            for p in [a, b] {
                if !within(&p, &out) {
                    out.push(p);
                }
            }
        }
    }
    Ok(out)
}

/// A push: the new stash's `(oid, subject)`, or `None` when there was nothing to stash. The
/// caller records it before `relist`. `part` is only for some paths (the plan refuses it alone).
async fn push(cx: &mut WriteCx<'_>, message: &str, paths: Option<&[String]>, part: Option<StashPart>) -> Result<Option<(String, String)>, GbError> {
    let scope = match paths {
        Some([]) => return Err(no_paths()),
        Some(p) => Some(with_renames(&cx.api.cli, cx.root, p).await?),
        None => None,
    };
    let asked = (paths, part);
    match (scope, part) {
        (Some(scope), Some(StashPart::Staged)) => push_staged(cx, message, &scope).await,
        (Some(scope), Some(StashPart::Unstaged)) => {
            // The files with unstaged changes only: a staged-only one isn't touched.
            let picked = unstaged_in(&cx.api.cli, cx.root, &scope).await?;
            if picked.is_empty() {
                return Ok(None);
            }
            let scope = renames_of(&cx.api.cli, cx.root, picked).await?;
            push_git(cx, message, Some(scope), asked).await
        }
        (scope, _) => push_git(cx, message, scope, asked).await,
    }
}

/// The files under `scope` with unstaged changes, and its untracked files (`stash -u`'s).
async fn unstaged_in(cli: &GitCli, root: &Path, scope: &[Bytes]) -> Result<Vec<Bytes>, GbError> {
    let read = async |args: &[&str]| {
        let args: Vec<OsString> = args.iter().map(OsString::from).chain(scope.iter().map(|p| crate::platform::osstr::from_vec(p.clone()))).collect();
        let out = cli.run(GitInvocation::new(root, args).env("GIT_LITERAL_PATHSPECS", "1")).await?;
        Ok::<_, GbError>(out.stdout.split(|b| *b == 0).filter(|s| !s.is_empty()).map(<[u8]>::to_vec).collect::<Vec<_>>())
    };
    // `diff`, not `diff-files`: a file whose stat alone changed isn't listed.
    let mut out = read(&["diff", "--name-only", "-z", "--no-renames", "--no-ext-diff", "--no-color", "--"]).await?;
    out.extend(read(&["ls-files", "-o", "--exclude-standard", "-z", "--"]).await?);
    out.retain(|p| within(p, scope));
    out.sort();
    out.dedup();
    Ok(out)
}

/// `git stash push --include-untracked -m <message> [-- <scope>]`, narrowed to the scope; an
/// Unstaged part then checks the staged one out again. A stash git stored before it failed (its
/// cleanup) is recorded here, and the error says so.
async fn push_git(cx: &mut WriteCx<'_>, message: &str, scope: Option<Vec<Bytes>>, asked: (Option<&[String]>, Option<StashPart>)) -> Result<Option<(String, String)>, GbError> {
    let (paths, part) = asked;
    let moved = |oid: String, message: String| StashMove { oid, message, created: true, without_index: false, paths: paths.map(<[String]>::to_vec), part, added: None };
    // What's staged in scope, read just before git's push (its index commit has the whole index).
    let staged: Vec<Change> = match &scope {
        Some(scope) => changes(&cx.api.cli, cx.root, &["diff-index", "--cached", "-r", "-z", "--no-renames", "HEAD"]).await?.into_iter().filter(|(p, _)| within(p, scope)).collect(),
        None => Vec::new(),
    };
    // git's `add -- <paths>` refuses a path neither the index nor the worktree has: a staged
    // deletion goes back in the index first (an unstaged one then), and `narrow` stashes it staged.
    let gone: Vec<Bytes> = staged.iter().filter(|(p, s)| s.is_none() && std::fs::symlink_metadata(cx.root.join(crate::platform::osstr::from_bytes(p))).is_err()).map(|(p, _)| p.clone()).collect();
    if !gone.is_empty() {
        let inv = cx.git(["reset", "-q", "--pathspec-from-file=-", "--pathspec-file-nul"]).env("GIT_LITERAL_PATHSPECS", "1").stdin(nul_bytes(&gone));
        cx.run_git(inv).await?;
    }
    // An Unstaged part's staged files, which git rewrites twice: their permission bits.
    let bits = if part == Some(StashPart::Unstaged) { bits_of(cx.root, &staged.iter().map(|(p, _)| p.clone()).collect::<Vec<_>>()) } else { Vec::new() };
    let before = crate::journal::autostash::stash_oid(cx.api, cx.root).await?;
    let mut args = vec!["stash", "push", "--include-untracked", "-m", message];
    if scope.is_some() {
        args.extend(["--pathspec-from-file=-", "--pathspec-file-nul"]);
    }
    let mut inv = cx.git(args);
    if let Some(scope) = &scope {
        inv = inv.env("GIT_LITERAL_PATHSPECS", "1").stdin(nul_bytes(scope));
    }
    let ran = cx.run_git(inv).await;
    let after = crate::journal::autostash::stash_oid(cx.api, cx.root).await;
    let stored = match &after {
        Ok(a) if *a != before => a.clone(),
        _ => None,
    };
    let Some(oid) = stored else {
        // Nothing stored: the deletions are staged again, as they were.
        if !gone.is_empty() {
            stage_deletions(cx, &gone).await?;
        }
        ran?;
        after?;
        return Ok(None);
    };
    cx.partial = true;
    for k in [ChangeKind::Stash, ChangeKind::Worktree, ChangeKind::Index] {
        cx.touch(k);
    }
    let subject = subject_of(&cx.api.cli, cx.root, &oid).await?;
    if let Err(e) = ran {
        // git stored the stash, then failed (cleaning the files up): it's recorded, so Undo can
        // apply it, and the error says where the changes are.
        cx.record_stash(moved(oid, subject.clone()))?;
        let message = format!("git stored the stash \"{}\", then failed: {}. The changes are in the stash; some may still be in the files too", user_message(&subject), e.message);
        return Err(GbError { message, ..e });
    }
    let Some(scope) = &scope else { return Ok(Some((oid, subject))) };
    let stored = match narrow(cx, &oid, &subject, scope, &staged, &gone).await {
        Ok(narrowed) => narrowed,
        Err(e) => {
            tracing::warn!(target: "gitvolt_core::write", "the stash {oid} is kept as git made it, with the other staged changes: {e}");
            oid
        }
    };
    if part == Some(StashPart::Unstaged)
        && let Err(e) = keep_staged(cx, &stored, &staged, &gone, &bits).await
    {
        cx.record_stash(moved(stored, subject.clone()))?;
        let message = format!("The unstaged changes are stashed in \"{}\", but the staged ones couldn't be put back ({}). They're in the stash too: Undo puts everything back", user_message(&subject), e.message);
        return Err(GbError { message, ..e });
    }
    Ok(Some((stored, subject)))
}

/// An Unstaged part: git's push took the files' staged changes too (its `-- <paths>` resets them
/// to HEAD); they're checked out again from the stash's index part (it holds them, verified),
/// staged and in the files, their permission bits kept (`bits`). A staged deletion put back in
/// the index before the push (`gone`) is deleted again instead: git's own index part, kept when
/// narrowing fails, has that file. The stash holds them as its index part, which a Pop finds
/// staged already (`Route::Rebased`): it brings back the unstaged changes only.
async fn keep_staged(cx: &mut WriteCx<'_>, stash: &str, staged: &[Change], gone: &[Bytes], bits: &[(Bytes, u32)]) -> Result<(), GbError> {
    let paths: Vec<Bytes> = staged.iter().map(|(p, _)| p.clone()).filter(|p| !gone.contains(p)).collect();
    if !paths.is_empty() {
        let index = format!("{stash}^2");
        let inv = cx.git_stash(["checkout", "--no-overlay", index.as_str(), "--pathspec-from-file=-", "--pathspec-file-nul"]).env("GIT_LITERAL_PATHSPECS", "1").stdin(nul_bytes(&paths));
        cx.run_git(inv).await?;
        keep_bits(cx.root, bits);
    }
    if !gone.is_empty() {
        // git's cleanup wrote HEAD's file back: `rm` (no `-f`) deletes it only while it's HEAD's.
        let inv = cx.git_stash(["rm", "-q", "--ignore-unmatch", "--pathspec-from-file=-", "--pathspec-file-nul"]).env("GIT_LITERAL_PATHSPECS", "1").stdin(nul_bytes(gone));
        cx.run_git(inv).await?;
    }
    Ok(())
}

/// Each file's permission bits, read before it's written again: git writes a file anew with the
/// default ones, and a 0600 file must stay 0600.
fn bits_of(root: &Path, paths: &[Bytes]) -> Vec<(Bytes, u32)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        paths
            .iter()
            .filter_map(|p| {
                let m = std::fs::symlink_metadata(root.join(crate::platform::osstr::from_bytes(p))).ok()?;
                m.is_file().then(|| (p.clone(), m.permissions().mode() & 0o7777))
            })
            .collect()
    }
    #[cfg(not(unix))]
    {
        let _ = (root, paths);
        Vec::new()
    }
}

/// `bits_of`'s bits back on the files still there, but for the exec bit git wrote (a staged
/// mode change taken out or put back): best effort, each failure logged.
fn keep_bits(root: &Path, bits: &[(Bytes, u32)]) {
    #[cfg(unix)]
    for (p, was) in bits {
        use std::os::unix::fs::PermissionsExt;
        let path = root.join(crate::platform::osstr::from_bytes(p));
        let Ok(m) = std::fs::symlink_metadata(&path) else { continue };
        if !m.is_file() {
            continue;
        }
        let now = m.permissions().mode() & 0o7777;
        let want = match (now & 0o111 != 0, was & 0o111 != 0) {
            (exec, had) if exec == had => *was,
            (true, _) => was | ((was & 0o444) >> 2),
            (false, _) => was & !0o111,
        };
        if want != now
            && let Err(e) = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(want))
        {
            tracing::warn!(target: "gitvolt_core::write", "keeping the permissions of {}: {e}", path.display());
        }
    }
    #[cfg(not(unix))]
    let _ = (root, bits);
}

/// A file's `(mode, oid)` as git has it.
type Entry = (String, String);

/// Why one file's part can't be taken out of it, or put into it, alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Clash {
    /// Edits on or next to the same lines (`merge-file` conflicts).
    Lines,
    Binary,
    Link,
    /// A file on one side, a symbolic link on another.
    Kind,
    Submodule,
    /// One side adds or deletes the file, the other changes it.
    Whole,
}

fn pick<'a, T: PartialEq>(ours: &'a T, base: &'a T, theirs: &'a T) -> Option<&'a T> {
    if ours == base {
        Some(theirs)
    } else if theirs == base || ours == theirs {
        Some(ours)
    } else {
        None
    }
}

/// The 3-way merge of one file's entries (git's blobs, clean filters applied): `ours` with what
/// changed from `base` to `theirs`, the exec bit too. Contents merge with `git merge-file`, so
/// a change lands at its own lines, never at the nearest ones its context also matches, as a
/// patch's hunk may.
async fn merged(cx: &WriteCx<'_>, ours: Option<&Entry>, base: Option<&Entry>, theirs: Option<&Entry>) -> Result<Result<Option<Entry>, Clash>, GbError> {
    if let Some(e) = pick(&ours, &base, &theirs) {
        return Ok(Ok((*e).cloned()));
    }
    let (Some(o), Some(b), Some(t)) = (ours, base, theirs) else { return Ok(Err(Clash::Whole)) };
    let kind = |m: &str| match m {
        "160000" => 2,
        "120000" => 1,
        _ => 0,
    };
    if [o, b, t].iter().any(|e| kind(&e.0) == 2) {
        return Ok(Err(Clash::Submodule));
    }
    if kind(&o.0) != kind(&b.0) || kind(&t.0) != kind(&b.0) {
        return Ok(Err(Clash::Kind));
    }
    let Some(mode) = pick(&o.0, &b.0, &t.0) else { return Ok(Err(Clash::Kind)) };
    let oid = match pick(&o.1, &b.1, &t.1) {
        Some(oid) => oid.clone(),
        None if kind(&b.0) == 1 => return Ok(Err(Clash::Link)),
        None => match merge_file(cx, &o.1, &b.1, &t.1).await? {
            Ok(oid) => oid,
            Err(clash) => return Ok(Err(clash)),
        },
    };
    Ok(Ok(Some((mode.clone(), oid))))
}

/// `git merge-file -p` of three blobs (written out as git stores them), the result stored as a
/// blob as it is (no filters: it's on git's side of them already).
async fn merge_file(cx: &WriteCx<'_>, ours: &str, base: &str, theirs: &str) -> Result<Result<String, Clash>, GbError> {
    let dir = tempfile::Builder::new().prefix("stash-merge-").tempdir_in(&cx.tmp)?;
    let mut args: Vec<OsString> = ["merge-file", "-p", "-q"].into_iter().map(OsString::from).collect();
    for (name, oid) in [("ours", ours), ("base", base), ("theirs", theirs)] {
        let blob = cx.api.cli.run(GitInvocation::new(cx.root, ["cat-file", "blob", oid])).await?.stdout;
        let path = dir.path().join(name);
        std::fs::write(&path, blob)?;
        args.push(path.into_os_string());
    }
    match cx.api.cli.run(GitInvocation::new(cx.root, args)).await {
        Ok(out) => Ok(Ok(String::from_utf8_lossy(&cx.api.cli.run(cx.git_stash(["hash-object", "-w", "--stdin"]).stdin(out.stdout)).await?.stdout).trim().to_string())),
        // `error: Cannot merge binary files: …`; otherwise its exit code counts the conflicts.
        Err(e) if e.stderr.as_deref().unwrap_or_default().contains("binary") => Ok(Err(Clash::Binary)),
        Err(_) => Ok(Err(Clash::Lines)),
    }
}

/// A copy of the real index, for the files as git reads them (`files_now`) and their writes
/// (`write_files`); the real one isn't touched.
struct TempIndex {
    _dir: tempfile::TempDir,
    path: std::path::PathBuf,
}

impl TempIndex {
    fn new(cx: &WriteCx<'_>) -> Result<Self, GbError> {
        let dir = tempfile::Builder::new().prefix("stash-files-").tempdir_in(&cx.tmp)?;
        let path = dir.path().join("index");
        let real = gix::open(cx.root).map_err(gix_err)?.index_path();
        if real.is_file() {
            std::fs::copy(&real, &path)?;
        }
        Ok(Self { _dir: dir, path })
    }
}

/// Each of `paths`' files as git reads it (its blob, clean filters applied, and mode), through
/// the temp index (its stat data fresh then); `None`: no file there.
async fn files_now(cx: &WriteCx<'_>, temp: &TempIndex, paths: &[Bytes]) -> Result<std::collections::HashMap<Bytes, Entry>, GbError> {
    // Removed, then added: hashed whatever their stat data says (the copy's own mtime would hide a
    // same-size edit made in the second the real index was written: git's racy check).
    cx.api.cli.run(cx.git_stash(["update-index", "--force-remove", "-z", "--stdin"]).env("GIT_INDEX_FILE", &temp.path).stdin(nul_bytes(paths))).await?;
    let there: Vec<Bytes> = paths.iter().filter(|p| std::fs::symlink_metadata(cx.root.join(crate::platform::osstr::from_bytes(p))).is_ok()).cloned().collect();
    cx.api.cli.run(cx.git_stash(["update-index", "--add", "-z", "--stdin"]).env("GIT_INDEX_FILE", &temp.path).stdin(nul_bytes(&there))).await?;
    let wanted: std::collections::HashSet<&[u8]> = paths.iter().map(Vec::as_slice).collect();
    let listed = cx.api.cli.run(GitInvocation::new(cx.root, ["ls-files", "-s", "-z"]).env("GIT_INDEX_FILE", &temp.path)).await?.stdout;
    // `<mode> <oid> <stage>\t<path>`.
    Ok(listed
        .split(|b| *b == 0)
        .filter_map(|r| {
            let tab = r.iter().position(|b| *b == b'\t')?;
            let path = &r[tab + 1..];
            if !wanted.contains(path) {
                return None;
            }
            let meta = String::from_utf8_lossy(&r[..tab]);
            let mut f = meta.split(' ');
            Some((path.to_vec(), (f.next()?.to_string(), f.next()?.to_string())))
        })
        .collect())
}

/// The files of `results` written as they say (`None`: deleted), filters and exec bits as git
/// writes them, through a two-way `read-tree -m -u` on the temp index: it refuses a file that
/// changed since `files_now` read it. The other permission bits are kept.
async fn write_files(cx: &mut WriteCx<'_>, temp: &TempIndex, results: &[Change]) -> Result<(), GbError> {
    let old = String::from_utf8_lossy(&cx.api.cli.run(cx.git_stash(["write-tree"]).env("GIT_INDEX_FILE", &temp.path)).await?.stdout).trim().to_string();
    let new = tree_with(cx, &old, &results.iter().collect::<Vec<_>>()).await?;
    let paths: Vec<Bytes> = results.iter().map(|(p, _)| p.clone()).collect();
    let bits = bits_of(cx.root, &paths);
    let inv = cx.git_stash(["read-tree", "-m", "-u", old.as_str(), new.as_str()]).env("GIT_INDEX_FILE", &temp.path);
    cx.run_git(inv).await?;
    keep_bits(cx.root, &bits);
    Ok(())
}

/// A Staged part: git's `stash push --staged -- <paths>` records the whole index and takes all
/// of it out of the files (as a patch, whose hunks may land on other lines), so it's built here,
/// of the scope only: the stash's index and worktree parts are the scope's staged changes, on
/// HEAD; each file is merged from its staged version to HEAD's, keeping its unstaged edits, and
/// unstaged. Every file is merged before anything changes: a clash refuses, nothing stashed.
/// The commits' identity and message are those of git's `stash create`, run first.
async fn push_staged(cx: &mut WriteCx<'_>, message: &str, scope: &[Bytes]) -> Result<Option<(String, String)>, GbError> {
    let (cli, root) = (&cx.api.cli, cx.root);
    let Ok(head) = read_text(cli, root, &["rev-parse", "--verify", "-q", "HEAD^{commit}"]).await else {
        return Err(GbError::new(GbErrorKind::InvalidInput, "You do not have the initial commit yet"));
    };
    if !raw_names(cli, root, &["ls-files", "-u", "-z"]).await?.is_empty() {
        return Err(GbError::new(GbErrorKind::InvalidInput, "Resolve the conflicted files first"));
    }
    let both: Vec<Pair> = pairs(cli, root, &["diff-index", "--cached", "-r", "-z", "--no-renames", &head]).await?.into_iter().filter(|(p, _, _)| within(p, scope)).collect();
    if both.is_empty() {
        return Ok(None);
    }
    let staged: Vec<Change> = both.iter().map(|(p, _, s)| (p.clone(), s.clone())).collect();
    let paths: Vec<Bytes> = staged.iter().map(|(p, _)| p.clone()).collect();
    let tree = tree_with(cx, &head, &staged.iter().collect::<Vec<_>>()).await?;
    // Each file without its staged part: merged from the staged version to HEAD's.
    let temp = TempIndex::new(cx)?;
    let files = files_now(cx, &temp, &paths).await?;
    let mut left: Vec<Change> = Vec::new();
    for (p, h, s) in &both {
        match merged(cx, files.get(p), s.as_ref(), h.as_ref()).await? {
            Ok(e) => left.push((p.clone(), e)),
            Err(clash) => return Err(refusal(cx, p, s.is_some(), h.is_some(), clash).await),
        }
    }

    // git's own stash commit, never stored: the identity and dates git chooses (its fallback
    // one too), and its message. Its index part is checked to be what was read.
    let (cli, root) = (&cx.api.cli, cx.root);
    let created = cx.run_git(cx.git(["stash", "create", message])).await?;
    let created = String::from_utf8_lossy(&created.stdout).trim().to_string();
    let parents = read_text(cli, root, &["show", "-s", "--format=%P", &created]).await?;
    let index = match parents.split(' ').collect::<Vec<_>>().as_slice() {
        [h, i, ..] if *h == head => i.to_string(),
        _ => return Err(GbError::stale("HEAD moved during the stash; nothing was stashed")),
    };
    let diff = async |to: &str| changes(cli, root, &["diff-tree", "-r", "-z", "--no-renames", &head, to]).await;
    if diff(&index).await?.into_iter().filter(|(p, _)| within(p, scope)).collect::<Vec<_>>() != staged {
        return Err(GbError::stale("The staged files changed during the stash; nothing was stashed"));
    }
    let i_commit = commit_like(cx, &index, &tree, &[&head]).await?;
    let stash = commit_like(cx, &created, &tree, &[&head, &i_commit]).await?;
    let w_parents = read_text(cli, root, &["show", "-s", "--format=%P", &stash]).await?;
    let w_tree = read_text(cli, root, &["rev-parse", &format!("{stash}^{{tree}}")]).await?;
    if diff(&i_commit).await? != staged || w_tree != tree || w_parents != format!("{head} {i_commit}") {
        return Err(GbError::other(format!("the stash {stash} doesn't hold the staged changes; nothing was stashed")));
    }
    let full = read_text(cli, root, &["show", "-s", "--format=%B", &created]).await?;
    let subject = full.lines().next().unwrap_or_default().trim().to_string();

    let inv = cx.git_stash(["stash", "store", "-m", subject.as_str(), stash.as_str()]);
    cx.run_git(inv).await?;
    cx.touch(ChangeKind::Stash);
    // From here a failure puts back what changed and drops the stash: nothing is stashed.
    if let Err(e) = write_files(cx, &temp, &left).await {
        unstash(cx, &stash).await;
        return Err(GbError { message: format!("The staged changes couldn't be taken out of the files ({}); nothing was stashed", e.message), ..e });
    }
    cx.partial = true;
    cx.touch(ChangeKind::Worktree);
    if let Err(e) = unstage(cx, &paths).await {
        let back: Vec<Change> = paths.iter().map(|p| (p.clone(), files.get(p).cloned())).collect();
        match write_files(cx, &temp, &back).await {
            Ok(()) => unstash(cx, &stash).await,
            // Both are in the stash: the files' unstaged edits, the index its staged changes.
            Err(put) => {
                tracing::warn!(target: "gitvolt_core::write", "putting the staged changes back in the files: {put}");
                cx.record_stash(StashMove { oid: stash, message: subject, created: true, without_index: false, paths: None, part: Some(StashPart::Staged), added: None })?;
                return Err(GbError { message: format!("The staged changes are stashed and out of the files, but still staged ({}): unstage them, or Undo", e.message), ..e });
            }
        }
        return Err(GbError { message: format!("The staged changes couldn't be unstaged ({}); nothing was stashed", e.message), ..e });
    }
    cx.touch(ChangeKind::Index);
    Ok(Some((stash, subject)))
}

/// Why a Staged part's file refuses, as the user sees it. `staged`/`in_head`: the file is in the
/// index / in HEAD.
async fn refusal(cx: &WriteCx<'_>, path: &[u8], staged: bool, in_head: bool, clash: Clash) -> GbError {
    let name = String::from_utf8_lossy(path);
    let why = match clash {
        Clash::Lines => format!("{name} has unstaged edits on or next to the same lines"),
        Clash::Binary => format!("{name} is a binary file with unstaged edits"),
        Clash::Link => format!("{name} is a symbolic link with an unstaged change"),
        Clash::Kind => format!("{name} has an unstaged change between a file and a symbolic link"),
        Clash::Submodule => return GbError::new(GbErrorKind::Conflict, format!("Can't stash the staged changes alone: {name} is a submodule. Nothing was stashed")),
        Clash::Whole if !staged => format!("{name} is staged as deleted, but there's a file there again"),
        Clash::Whole if !in_head => {
            // A rename's new side, or a new file: the edits would have no file to stay in.
            let listed = raw_names(&cx.api.cli, cx.root, &["diff-index", "--cached", "-M", "--name-status", "-z", "HEAD"]).await.unwrap_or_default();
            // `<status>`, `<path>`, and a rename's (or copy's) new path.
            let (mut it, mut renamed) = (listed.iter(), false);
            while let (Some(status), Some(_)) = (it.next(), it.next()) {
                if status.starts_with(b"R") || status.starts_with(b"C") {
                    renamed |= it.next().is_some_and(|to| to == path) && status.starts_with(b"R");
                }
            }
            let what = if renamed { "renamed" } else { "a new file" };
            format!("{name} is {what} with unstaged edits, which would have no file to stay in")
        }
        Clash::Whole => format!("{name} is deleted, unstaged"),
    };
    GbError::new(GbErrorKind::Conflict, format!("Can't stash the staged changes alone: {why}. Stash its unstaged changes first, or stage them. Nothing was stashed"))
}

/// `git reset -q -- <paths>`, retrying a moment on another process's `index.lock`.
async fn unstage(cx: &mut WriteCx<'_>, paths: &[Bytes]) -> Result<(), GbError> {
    for tries in 1.. {
        let inv = cx.git_stash(["reset", "-q", "--pathspec-from-file=-", "--pathspec-file-nul"]).env("GIT_LITERAL_PATHSPECS", "1").stdin(nul_bytes(paths));
        match cx.run_git(inv).await {
            Ok(_) => return Ok(()),
            Err(_) if tries < 5 => tokio::time::sleep(std::time::Duration::from_millis(100 * tries)).await,
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}

/// The stash `oid` just stored goes again (on top, checked); one that stays is only logged.
async fn unstash(cx: &mut WriteCx<'_>, oid: &str) {
    if let Err(e) = drop_at(cx, 0, oid, false).await {
        tracing::warn!(target: "gitvolt_core::write", "the stash {oid} stays listed: {e}");
    }
}

/// Stages `gone`'s deletions again, retrying a moment on another process's `index.lock`.
async fn stage_deletions(cx: &mut WriteCx<'_>, gone: &[Bytes]) -> Result<(), GbError> {
    for tries in 1.. {
        let inv = cx.git_stash(["rm", "--cached", "-q", "--ignore-unmatch", "--pathspec-from-file=-", "--pathspec-file-nul"]).env("GIT_LITERAL_PATHSPECS", "1").stdin(nul_bytes(gone));
        match cx.run_git(inv).await {
            Ok(_) => return Ok(()),
            Err(_) if tries < 5 => tokio::time::sleep(std::time::Duration::from_millis(100 * tries)).await,
            Err(e) => {
                let names: Vec<_> = gone.iter().map(|p| String::from_utf8_lossy(p)).collect();
                return Err(GbError { message: format!("The deletion of {} is no longer staged; stage it again ({})", names.join(", "), e.message), ..e });
            }
        }
    }
    unreachable!()
}

fn no_paths() -> GbError {
    GbError::new(GbErrorKind::InvalidInput, "No files to stash")
}

/// A change `changes` lists: the path, and its new `(mode, oid)` (`None`: deleted).
type Change = (Bytes, Option<(String, String)>);

/// A change with both sides: the path, its old and its new `(mode, oid)` (`None`: absent).
type Pair = (Bytes, Option<Entry>, Option<Entry>);

/// Each file a raw diff (`diff-tree -r -z`, `diff-index -z`) lists as changed.
async fn changes(cli: &GitCli, root: &Path, args: &[&str]) -> Result<Vec<Change>, GbError> {
    Ok(pairs(cli, root, args).await?.into_iter().map(|(p, _, new)| (p, new)).collect())
}

/// `changes` with the old side too.
async fn pairs(cli: &GitCli, root: &Path, args: &[&str]) -> Result<Vec<Pair>, GbError> {
    let listed = raw_names(cli, root, args).await?;
    // `:<old mode> <new mode> <old oid> <new oid> <status>`, then the path.
    Ok(listed
        .chunks(2)
        .filter_map(|c| {
            let [meta, path] = c else { return None };
            let meta = String::from_utf8_lossy(meta);
            let f: Vec<&str> = meta.trim_start_matches(':').split(' ').collect();
            let (old_mode, mode, old, oid, status) = (f.first()?, f.get(1)?, f.get(2)?, f.get(3)?, f.get(4)?);
            let old = (!status.starts_with('A')).then(|| (old_mode.to_string(), old.to_string()));
            Some((path.clone(), old, (!status.starts_with('D')).then(|| (mode.to_string(), oid.to_string()))))
        })
        .collect())
}

/// `base`'s tree with `changes` made, through a temp index.
async fn tree_with(cx: &WriteCx<'_>, base: &str, changes: &[&Change]) -> Result<String, GbError> {
    let dir = tempfile::Builder::new().prefix("stash-").tempdir_in(&cx.tmp)?;
    let temp = dir.path().join("index");
    let mut info = Vec::new();
    for (p, s) in changes {
        let meta = match s {
            Some((mode, oid)) => format!("{mode} {oid}\t"),
            None => format!("0 {}\t", "0".repeat(base.len())),
        };
        info.extend_from_slice(meta.as_bytes());
        info.extend_from_slice(p);
        info.push(0);
    }
    cx.api.cli.run(cx.git_stash(["read-tree", base]).env("GIT_INDEX_FILE", &temp)).await?;
    cx.api.cli.run(cx.git_stash(["update-index", "--replace", "-z", "--index-info"]).env("GIT_INDEX_FILE", &temp).stdin(info)).await?;
    let out = cx.api.cli.run(cx.git_stash(["write-tree"]).env("GIT_INDEX_FILE", &temp)).await?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// `git commit-tree` of `tree` with `of`'s message, author and committer: the identity and
/// dates git chose for the stash (its fallback one too, when none is configured), kept.
async fn commit_like(cx: &WriteCx<'_>, of: &str, tree: &str, parents: &[&str]) -> Result<String, GbError> {
    let message = cx.api.cli.run(GitInvocation::new(cx.root, ["show", "-s", "--format=%B", of])).await?.stdout;
    let mut who = cx.api.cli.run(GitInvocation::new(cx.root, ["show", "-s", "--date=raw", "--format=%an%x00%ae%x00%ad%x00%cn%x00%ce%x00%cd", of])).await?.stdout;
    if who.last() == Some(&b'\n') {
        who.pop();
    }
    let fields: Vec<&[u8]> = who.split(|b| *b == 0).collect();
    let [an, ae, ad, cn, ce, cd] = fields.as_slice() else { return Err(GbError::other(format!("unreadable identity on {of}"))) };
    let mut args = vec!["commit-tree", "--no-gpg-sign", tree, "-F", "-"];
    for p in parents {
        args.extend(["-p", p]);
    }
    let mut inv = cx.git_stash(args).stdin(message);
    for (k, v) in [("GIT_AUTHOR_NAME", an), ("GIT_AUTHOR_EMAIL", ae), ("GIT_AUTHOR_DATE", ad), ("GIT_COMMITTER_NAME", cn), ("GIT_COMMITTER_EMAIL", ce), ("GIT_COMMITTER_DATE", cd)] {
        inv = inv.env(k, crate::platform::osstr::from_vec(v.to_vec()));
    }
    let out = cx.api.cli.run(inv).await?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// git records the whole index in a stash of some paths, and W on top of it: the other staged
/// files would be in the stash too. Unless it already holds just the scope's changes, the stash
/// is made again from its base: I with `staged` (the scope's index just before the push, a
/// staged deletion git saw unstaged too), W with the scope's changes, its untracked files'
/// commit kept. It's checked against git's before it replaces it (stored on top, git's then
/// dropped: both are listed between the two, never neither); any difference keeps git's.
/// Returns the stash listed now.
async fn narrow(cx: &mut WriteCx<'_>, oid: &str, subject: &str, scope: &[Bytes], staged: &[Change], gone: &[Bytes]) -> Result<String, GbError> {
    #[cfg(test)]
    if tests::NARROW_FAILS.lock().unwrap().iter().any(|r| r.as_path() == cx.root) {
        return Err(GbError::other("narrowing fails (test)"));
    }
    let parents = read_text(&cx.api.cli, cx.root, &["show", "-s", "--format=%P", oid]).await?;
    let parents: Vec<&str> = parents.split(' ').collect();
    let [base, index, untracked @ ..] = parents.as_slice() else { return Ok(oid.to_string()) };
    let diff = async |cx: &WriteCx<'_>, to: &str| changes(&cx.api.cli, cx.root, &["diff-tree", "-r", "-z", "--no-renames", base, to]).await;
    let (w, i) = (diff(cx, oid).await?, diff(cx, index).await?);
    if gone.is_empty() && w.iter().chain(&i).all(|(p, _)| within(p, scope)) {
        return Ok(oid.to_string());
    }
    let w: Vec<&Change> = w.iter().filter(|(p, _)| within(p, scope)).collect();
    // git's index part for the scope is what was staged, but for the deletions put back first.
    let i: Vec<&Change> = i.iter().filter(|(p, _)| within(p, scope)).collect();
    let expected: Vec<&Change> = staged.iter().filter(|(p, _)| !gone.contains(p)).collect();
    if i != expected {
        return Err(GbError::other("the index changed during the stash"));
    }
    let i_commit = commit_like(cx, index, &tree_with(cx, base, &staged.iter().collect::<Vec<_>>()).await?, &[base]).await?;
    let w_parents: Vec<&str> = [*base, i_commit.as_str()].into_iter().chain(untracked.iter().copied()).collect();
    let narrowed = commit_like(cx, oid, &tree_with(cx, base, &w).await?, &w_parents).await?;
    // Checked before git's goes: W and I hold exactly the scope's changes (nothing else differs
    // from the base), and the untracked files are git's.
    let (w_now, i_now) = (diff(cx, &narrowed).await?, diff(cx, &i_commit).await?);
    let parents_now = read_text(&cx.api.cli, cx.root, &["show", "-s", "--format=%P", &narrowed]).await?;
    if w_now.iter().collect::<Vec<_>>() != w || i_now.as_slice() != staged || parents_now != w_parents.join(" ") {
        return Err(GbError::other(format!("the narrowed stash {narrowed} doesn't hold what git's does")));
    }
    let inv = cx.git_stash(["stash", "store", "-m", subject, narrowed.as_str()]);
    cx.run_git(inv).await?;
    cx.touch(ChangeKind::Stash);
    if let Err(e) = drop_at(cx, 1, oid, false).await {
        tracing::warn!(target: "gitvolt_core::write", "git's own stash {oid} stays listed: {e}");
    }
    Ok(narrowed)
}

/// git folds a multi-line `-m` into one reflog line (`On main: Fix x the details`); the list
/// shows the summary only, so the stash is stored again under `On main: Fix x` and the folded
/// line dropped. The stash commit keeps the whole message. Returns its subject now.
///
/// A store of the oid already on top logs nothing, so it's a drop, then a store, neither
/// cancellable. A pending kept-stash record covers the gap between them: a crash raises its
/// Recovery banner, and so does a store that fails. The push succeeded whatever happens here:
/// when the stash isn't on top any more (another process pushed) or the drop is refused, the
/// folded line stays.
async fn relist(cx: &mut WriteCx<'_>, oid: &str, subject: &str, message: &str, label: &str) -> String {
    let summary = message.lines().next().unwrap_or_default().trim();
    let want = format!("{}{summary}", &subject[..subject.len() - user_message(subject).len()]);
    if !message.trim_end().contains('\n') || want == subject {
        return subject.to_string();
    }
    match stash_list(&cx.api.cli, cx.root).await {
        Ok(list) if list.first().is_some_and(|(o, _)| o == oid) => {}
        _ => return subject.to_string(),
    }
    let guard = match guard(cx, oid, summary, label) {
        Ok(id) => id,
        Err(e) => {
            tracing::warn!(target: "gitvolt_core::write", "the stash {oid} keeps its folded line: {e}");
            return subject.to_string();
        }
    };
    if let Err(e) = drop_at(cx, 0, oid, false).await {
        let listed = subject_of(&cx.api.cli, cx.root, oid).await;
        settle_guard(cx, guard, listed.is_ok());
        tracing::warn!(target: "gitvolt_core::write", "the stash {oid} keeps its folded line: {e}");
        return listed.unwrap_or_else(|_| subject.to_string());
    }
    let inv = cx.git_stash(["stash", "store", "-m", want.as_str(), oid]);
    let stored = cx.run_git(inv).await;
    cx.touch(ChangeKind::Stash);
    if let Err(e) = &stored {
        tracing::warn!(target: "gitvolt_core::write", "the stash {oid} couldn't be listed again: {e}");
    }
    let listed = subject_of(&cx.api.cli, cx.root, oid).await;
    settle_guard(cx, guard, listed.is_ok());
    listed.unwrap_or_else(|_| subject.to_string())
}

/// A `Pending` kept-stash record for `oid`, owned by this instance (no banner while it runs).
fn guard(cx: &mut WriteCx<'_>, oid: &str, message: &str, label: &str) -> Result<u64, GbError> {
    let owner = cx.api.owner()?;
    let k = crate::journal::KeptStash {
        id: 0,
        oid: Some(oid.to_string()),
        stash_before: None,
        message: message.to_string(),
        label: label.to_string(),
        target: None,
        reason: crate::journal::KeptReason::Pending,
        created_ms: cx.api.now(),
        owner: Some(owner),
    };
    cx.api.journal(cx.root)?.update(|j| j.keep(k))
}

/// The guard goes when the stash is listed again; otherwise its Recovery banner shows now.
fn settle_guard(cx: &mut WriteCx<'_>, id: u64, listed: bool) {
    let res = cx.api.journal(cx.root).and_then(|s| {
        s.update(|j| {
            if listed {
                j.kept.retain(|k| k.id != id);
            } else if let Some(k) = j.kept_mut(id) {
                k.reason = crate::journal::KeptReason::Interrupted;
                k.owner = None;
            }
        })
    });
    if let Err(e) = res {
        tracing::warn!(target: "gitvolt_core::write", "the stash record {id}: {e}");
    }
    cx.journal_changed = true;
}

impl WriteIntent for StashPush {
    type Outcome = StashPushOutcome;
    fn kind(&self) -> OpKind {
        OpKind::Stash
    }
    fn label(&self) -> String {
        format!("stash \"{}\"", self.message.lines().next().unwrap_or_default().trim())
    }
    fn undo(&self) -> Option<UndoKind> {
        Some(UndoKind::Stash)
    }
    /// `stash push -u` ends in a `reset --hard` that writes HEAD's file over a directory in its
    /// place, deleting a repository in it whole: refused first.
    async fn plan(&self, pre: &Pre<'_>) -> Result<Plan, GbError> {
        if self.paths.as_ref().is_some_and(Vec::is_empty) {
            return Err(no_paths());
        }
        if self.part.is_some() && self.paths.is_none() {
            return Err(GbError::new(GbErrorKind::InvalidInput, "Only some files' staged or unstaged changes can be stashed"));
        }
        refuse_stash_push_in_the_way(pre, "stash", self.paths.as_deref()).await?;
        Ok(Plan::default())
    }
    async fn run(&self, cx: &mut WriteCx<'_>) -> Result<StashPushOutcome, GbError> {
        let Some((oid, subject)) = push(cx, &self.message, self.paths.as_deref(), self.part).await? else { return Ok(StashPushOutcome::NothingToStash) };
        // Written ahead of the relist's drop.
        cx.record_stash(StashMove { oid: oid.clone(), message: subject.clone(), created: true, without_index: false, paths: self.paths.clone(), part: self.part, added: None })?;
        let now = relist(cx, &oid, &subject, &self.message, &self.label()).await;
        if now != subject {
            cx.edit_entry(|e| {
                if let Some(m) = e.stashes.iter_mut().find(|m| m.oid == oid) {
                    m.message = now;
                }
            })?;
        }
        Ok(StashPushOutcome::Stashed { oid })
    }
}

// --- Add to the latest stash ---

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

/// Every file of `treeish`, as `(mode, oid)`.
async fn ls_tree(cli: &GitCli, root: &Path, treeish: &str) -> Result<std::collections::BTreeMap<Bytes, Entry>, GbError> {
    let out = cli.run(GitInvocation::new(root, ["ls-tree", "-r", "-z", treeish])).await?.stdout;
    // `<mode> <type> <oid>\t<path>`.
    Ok(out
        .split(|b| *b == 0)
        .filter_map(|r| {
            let tab = r.iter().position(|b| *b == b'\t')?;
            let meta = String::from_utf8_lossy(&r[..tab]);
            let f: Vec<&str> = meta.split(' ').collect();
            Some((r[tab + 1..].to_vec(), (f.first()?.to_string(), f.get(2)?.to_string())))
        })
        .collect())
}

async fn shape_of(cli: &GitCli, root: &Path, oid: &str) -> Result<Shape, GbError> {
    let odd = || GbError::new(GbErrorKind::InvalidInput, "That stash isn't shaped as git makes one; nothing was added");
    let parents = read_text(cli, root, &["show", "-s", "--format=%P", oid]).await?;
    let (base, index, untracked) = match parents.split(' ').collect::<Vec<_>>().as_slice() {
        [b, i] => (b.to_string(), i.to_string(), None),
        [b, i, u] => (b.to_string(), i.to_string(), Some(u.to_string())),
        _ => return Err(odd()),
    };
    if read_text(cli, root, &["show", "-s", "--format=%P", &index]).await? != base {
        return Err(odd());
    }
    let side = async |to: &str| -> Result<Side, GbError> { Ok(pairs(cli, root, &["diff-tree", "-r", "-z", "--no-renames", &base, to]).await?.into_iter().map(|(p, b, n)| (p, (b, n))).collect()) };
    let (i, w) = (side(&index).await?, side(oid).await?);
    let u = match &untracked {
        Some(u) => ls_tree(cli, root, u).await?,
        None => Default::default(),
    };
    Ok(Shape { base, index, untracked, parts: Parts { i, w, u } })
}

/// Why `path` can't go into the stash `into` (its name).
fn add_refusal(into: &str, path: &[u8], why: &str) -> GbError {
    GbError::new(GbErrorKind::Conflict, format!("Can't add to \"{into}\": {} {why}. Nothing changed", String::from_utf8_lossy(path)))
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
/// picked as `push` picks them: Staged's staged changes as both parts; Unstaged's files
/// (`unstaged_in`), their staged changes as the index part, the files as they are now as the
/// worktree part, and the untracked ones.
async fn predicted(cx: &WriteCx<'_>, paths: &[String], part: StashPart, keys: &std::collections::BTreeSet<Bytes>) -> Result<Parts, GbError> {
    let (cli, root) = (&cx.api.cli, cx.root);
    let scope = with_renames(cli, root, paths).await?;
    let scope = match part {
        StashPart::Staged => scope,
        StashPart::Unstaged => renames_of(cli, root, unstaged_in(cli, root, &scope).await?).await?,
    };
    let ours = |p: &Bytes| keys.contains(p) && within(p, &scope);
    let staged: Side = pairs(cli, root, &["diff-index", "--cached", "-r", "-z", "--no-renames", "HEAD"]).await?.into_iter().filter(|(p, _, _)| ours(p)).map(|(p, b, s)| (p, (b, s))).collect();
    if part == StashPart::Staged {
        return Ok(Parts { i: staged.clone(), w: staged, u: Default::default() });
    }
    // The files against HEAD (one whose stat alone changed is listed too), and the untracked ones.
    let head: Vec<Pair> = pairs(cli, root, &["diff-index", "-r", "-z", "--no-renames", "HEAD"]).await?.into_iter().filter(|(p, _, _)| ours(p)).collect();
    let listed = unstaged_in(cli, root, &keys.iter().filter(|p| ours(p)).cloned().collect::<Vec<_>>()).await?;
    let untracked: Vec<Bytes> = listed.into_iter().filter(|p| !staged.contains_key(p) && !head.iter().any(|(h, _, _)| h == p)).collect();
    let all: Vec<Bytes> = head.iter().map(|(p, _, _)| p.clone()).chain(untracked.iter().cloned()).collect();
    let temp = TempIndex::new(cx)?;
    let files = files_now(cx, &temp, &all).await?;
    let w = head.into_iter().filter(|(p, b, _)| files.get(p) != b.as_ref()).map(|(p, b, _)| (p.clone(), (b, files.get(&p).cloned()))).collect();
    let u = untracked.into_iter().filter_map(|p| files.get(&p).cloned().map(|e| (p, e))).collect();
    Ok(Parts { i: staged, w, u })
}

/// The stash `new` folded into `old` (the stash `oid`, both on `old.base`): a stash commit
/// shaped as git's, with `oid`'s message, identity and dates, checked to hold both before
/// it's stored on top under `subject`. Returns it.
async fn fold(cx: &mut WriteCx<'_>, old: &Shape, oid: &str, new: &str, subject: &str, into: &str) -> Result<String, GbError> {
    #[cfg(test)]
    if tests::FOLD_FAILS.lock().unwrap().iter().any(|r| r.as_path() == cx.root) {
        return Err(GbError::other("folding fails (test)"));
    }
    let (cli, root) = (&cx.api.cli, cx.root);
    let n = shape_of(cli, root, new).await?;
    if n.base != old.base {
        return Err(GbError::stale("HEAD moved during the stash"));
    }
    let c = combine(cx, &old.parts, &n.parts, into).await??;
    let base = old.base.as_str();
    let changes = |s: &Side| s.iter().map(|(p, (_, e))| (p.clone(), e.clone())).collect::<Vec<Change>>();
    let (i, w) = (changes(&c.i), changes(&c.w));
    let i_commit = commit_like(cx, &old.index, &tree_with(cx, base, &i.iter().collect::<Vec<_>>()).await?, &[base]).await?;
    let untracked = match (&old.untracked, &n.untracked) {
        (Some(o), Some(_)) if !c.u.is_empty() => Some(commit_like(cx, o, &tree_with(cx, o, &c.u.iter().collect::<Vec<_>>()).await?, &[]).await?),
        (o, n) => o.clone().or_else(|| n.clone()),
    };
    let parents: Vec<&str> = [base, i_commit.as_str()].into_iter().chain(untracked.as_deref()).collect();
    let stash = commit_like(cx, oid, &tree_with(cx, base, &w.iter().collect::<Vec<_>>()).await?, &parents).await?;
    // Checked before anything goes: git's shape, each part both stashes' changes and nothing
    // else, and both's untracked files.
    let (cli, root) = (&cx.api.cli, cx.root);
    let now = shape_of(cli, root, &stash).await?;
    let differs = |s: &Side| s.iter().filter(|(_, (b, e))| b != e).map(|(p, (_, e))| (p.clone(), e.clone())).collect::<Vec<_>>();
    let mut u = old.parts.u.clone();
    u.extend(n.parts.u.clone());
    if read_text(cli, root, &["show", "-s", "--format=%P", &stash]).await? != parents.join(" ") || differs(&now.parts.i) != differs(&c.i) || differs(&now.parts.w) != differs(&c.w) || now.parts.u != u {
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
/// refused first, nothing changed. Returns the combined stash; `None`: nothing to stash.
async fn add(cx: &mut WriteCx<'_>, into: &str, subject: &str, message: &str, paths: &[String], part: StashPart, entry: Option<u64>) -> Result<Option<String>, GbError> {
    let name = user_message(subject).to_string();
    let (cli, root) = (&cx.api.cli, cx.root);
    if at(cli, root, 0).await.as_deref() != Some(into) {
        return Err(GbError::stale("The latest stash changed; nothing was added"));
    }
    let old = shape_of(cli, root, into).await?;
    if read_text(cli, root, &["rev-parse", "--verify", "-q", "HEAD^{commit}"]).await.ok().as_deref() != Some(old.base.as_str()) {
        return Err(GbError::new(GbErrorKind::InvalidInput, format!("\"{name}\" was stashed on another commit (HEAD moved since): stash the changes on their own instead. Nothing changed")));
    }
    let keys = old.parts.paths();
    if !keys.is_empty() {
        combine(cx, &old.parts, &predicted(cx, paths, part, &keys).await?, &name).await??;
    }
    let Some((new, new_subject)) = push(cx, message, Some(paths), Some(part)).await? else { return Ok(None) };
    let stash = match fold(cx, &old, into, &new, subject, &name).await {
        Ok(s) => s,
        Err(e) => {
            // The changes are in a stash of their own, kept: Undo applies it, as a push's.
            write_moves(cx, entry, vec![StashMove { oid: new, message: new_subject.clone(), created: true, without_index: false, paths: Some(paths.to_vec()), part: Some(part), added: None }])?;
            return Err(GbError { message: format!("The changes are stashed on their own as \"{}\": they couldn't be added to \"{name}\" ({})", user_message(&new_subject), e.message), ..e });
        }
    };
    let moves = vec![
        StashMove { oid: stash.clone(), message: subject.to_string(), created: true, without_index: false, paths: Some(paths.to_vec()), part: Some(part), added: Some(new.clone()) },
        StashMove { oid: into.to_string(), message: subject.to_string(), created: false, without_index: false, paths: None, part: None, added: None },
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
async fn undo_add(cx: &mut WriteCx<'_>, combined: &StashMove, added: &str, replaced: &StashMove, without_index: bool) -> Result<(), GbError> {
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
        refuse_stash_push_in_the_way(pre, "stash", Some(&self.paths)).await?;
        Ok(Plan::default())
    }
    async fn run(&self, cx: &mut WriteCx<'_>) -> Result<StashPushOutcome, GbError> {
        Ok(match add(cx, &self.into, &self.subject, &self.message, &self.paths, self.part, None).await? {
            Some(oid) => StashPushOutcome::Stashed { oid },
            None => StashPushOutcome::NothingToStash,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(tag = "status", rename_all = "camelCase", rename_all_fields = "camelCase")]
#[ts(export)]
pub enum StashApplyOutcome {
    Applied,
    /// The files land in Conflicted; the stash is kept.
    Conflicts { files: u32 },
}

fn without_index() -> GbError {
    GbError::new(GbErrorKind::Conflict, "git couldn't restore what was staged").with_detail(ErrorDetail::ApplyWithoutIndex)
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
    let tree = |c: &str| format!("{oid}{c}^{{tree}}");
    if read_text(cli, root, &["rev-parse", &tree("^1")]).await? == read_text(cli, root, &["rev-parse", &tree("^2")]).await? {
        return Ok(None);
    }
    let staged = raw_names(cli, root, &["diff-index", "--cached", "--name-only", "--no-renames", "-z", "HEAD"]).await?;
    if staged.is_empty() {
        return Ok(None);
    }
    let (base, index) = (format!("{oid}^1"), format!("{oid}^2"));
    let mut paths = raw_names(cli, root, &["diff-tree", "-r", "--name-only", "--no-renames", "-z", &base, oid]).await?;
    paths.extend(raw_names(cli, root, &["diff-tree", "-r", "--name-only", "--no-renames", "-z", &base, &index]).await?);
    paths.sort();
    paths.dedup();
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

/// The stash's paths as the apply left them in the temp index (conflict stages too), written
/// to the real one; nothing else in it changes.
async fn take_back(cx: &WriteCx<'_>, aside: &Aside, zero: &str) -> Result<(), GbError> {
    let listed = cx.api.cli.run(GitInvocation::new(cx.root, ["ls-files", "-s", "-z"]).env("GIT_INDEX_FILE", &aside.index)).await?.stdout;
    let mut info = Vec::new();
    for p in &aside.paths {
        info.extend_from_slice(format!("0 {zero}\t").as_bytes());
        info.extend_from_slice(p);
        info.push(0);
    }
    // `<mode> <oid> <stage>\t<path>`, as `--index-info` takes it.
    for rec in listed.split(|b| *b == 0) {
        if let Some(tab) = rec.iter().position(|b| *b == b'\t')
            && aside.paths.iter().any(|p| p.as_slice() == &rec[tab + 1..])
        {
            info.extend_from_slice(rec);
            info.push(0);
        }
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
    Merge(Vec<Quad>, std::collections::BTreeMap<Bytes, Entry>),
}

/// A stash's file: its path, and its entries on the base, in the index part and in the
/// worktree part (`None`: absent).
type Quad = (Bytes, Option<Entry>, Option<Entry>, Option<Entry>);

/// `Route::Merge` of the stash `oid`: its files (`b`, `i`: its base's and index part's trees),
/// and its untracked ones.
async fn merge_route(cli: &GitCli, root: &Path, oid: &str, b: &str, i: &str, untracked: Option<&str>) -> Result<Route, GbError> {
    let mut files: std::collections::BTreeMap<Bytes, Quad> = std::collections::BTreeMap::new();
    for (p, base, new) in pairs(cli, root, &["diff-tree", "-r", "-z", "--no-renames", b, i]).await? {
        files.insert(p.clone(), (p, base.clone(), new, base));
    }
    for (p, base, new) in pairs(cli, root, &["diff-tree", "-r", "-z", "--no-renames", b, oid]).await? {
        files.entry(p.clone()).or_insert_with(|| (p, base.clone(), base, None)).3 = new;
    }
    let untracked = match untracked {
        Some(u) => ls_tree(cli, root, u).await?,
        None => Default::default(),
    };
    Ok(Route::Merge(files.into_values().collect(), untracked))
}

async fn route(cx: &WriteCx<'_>, oid: &str) -> Result<Route, GbError> {
    let (cli, root) = (&cx.api.cli, cx.root);
    let tree = async |c: &str| read_text(cli, root, &["rev-parse", &format!("{oid}{c}^{{tree}}")]).await;
    let (b, i, w) = (tree("^1").await?, tree("^2").await?, tree("").await?);
    if b == i {
        return Ok(Route::Git);
    }
    let parents = read_text(cli, root, &["show", "-s", "--format=%P", oid]).await?;
    let parents: Vec<&str> = parents.split(' ').collect();
    let [_, index, untracked @ ..] = parents.as_slice() else { return Ok(Route::Git) };
    let part = raw_names(cli, root, &["diff-tree", "-r", "--name-only", "--no-renames", "-z", &b, &i]).await?;
    let differs = async |from: &str| raw_names(cli, root, &["diff-index", "--cached", "--name-only", "--no-renames", "-z", from]).await;
    let not_i = differs(&i).await?;
    if !not_i.iter().any(|p| part.contains(p)) {
        let again = commit_like(cx, oid, &i, &[index]).await?;
        let parents: Vec<&str> = [*index, again.as_str()].into_iter().chain(untracked.iter().copied()).collect();
        return Ok(Route::Rebased(commit_like(cx, oid, &w, &parents).await?));
    }
    let not_b = differs(&b).await?;
    // Staged already in some files (at I), not in the others (at B).
    if part.iter().all(|p| !not_i.contains(p) || !not_b.contains(p)) && part.iter().any(|p| !not_i.contains(p)) {
        return merge_route(cli, root, oid, &b, &i, untracked.first().copied()).await;
    }
    if w != i || !untracked.is_empty() || not_b.iter().any(|p| part.contains(p)) {
        return Ok(Route::Git);
    }
    let edited = raw_names(cli, root, &["diff", "--name-only", "--no-renames", "--no-ext-diff", "--no-color", "-z"]).await?;
    if !edited.iter().any(|p| part.contains(p)) {
        return Ok(Route::Git);
    }
    merge_route(cli, root, oid, &b, &i, None).await
}

/// `Route::Merge` of the stash `oid`: every file merged first (nothing changes on a refusal),
/// then the index part staged and the files written; a failure writing them puts the index back.
async fn apply_merge(cx: &mut WriteCx<'_>, oid: &str, part: Vec<Quad>, untracked: std::collections::BTreeMap<Bytes, Entry>) -> Result<(), GbError> {
    let refuse = |p: &[u8], why: &str| GbError::new(GbErrorKind::Conflict, format!("The stash's changes don't go into {} as it is now: {why}; nothing changed", String::from_utf8_lossy(p)));
    let base = format!("{oid}^1");
    // The index entries that aren't the base's.
    let staged: std::collections::HashMap<Bytes, Option<Entry>> = pairs(&cx.api.cli, cx.root, &["diff-index", "--cached", "-r", "-z", "--no-renames", &base]).await?.into_iter().map(|(p, _, s)| (p, s)).collect();
    let paths: Vec<Bytes> = part.iter().map(|(p, ..)| p.clone()).chain(untracked.keys().cloned()).collect();
    let temp = TempIndex::new(cx)?;
    let files = files_now(cx, &temp, &paths).await?;
    let (mut out, mut to, mut back): (Vec<Change>, Vec<Change>, Vec<Change>) = Default::default();
    for (p, b, i, w) in &part {
        let now = staged.get(p).cloned().unwrap_or_else(|| b.clone());
        // The file's changes are on top of its index entry: the index part's, or the base's.
        let from = if now == *i { i } else if now == *b { b } else { return Err(refuse(p, "it's staged otherwise")) };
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
        return Err(GbError { message: format!("The stash's changes couldn't be written to the files ({}); nothing changed", e.message), ..e });
    }
    cx.touch(ChangeKind::Worktree);
    Ok(())
}

/// `git stash apply [--index] <oid>`; `Ok(None)` on a clean apply, `Ok(Some(files))` with
/// content conflicts; git refusing the index is `ApplyWithoutIndex` (nothing changed).
async fn apply(cx: &mut WriteCx<'_>, oid: &str, with_index: bool) -> Result<Option<u32>, GbError> {
    // git prints a merge's CONFLICT lines on stdout, which a failure doesn't keep: conflicts are
    // the unmerged paths the apply added.
    let unmerged_before = precheck::dirty(&cx.api.cli, cx.root).await?.conflicted;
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
            Err(_) => cx.api.cli.run(GitInvocation::new(cx.root, ["ls-files", "-u", "-z"]).env("GIT_INDEX_FILE", &a.index)).await.is_ok_and(|o| !o.stdout.is_empty()),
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
    let now = precheck::dirty(&cx.api.cli, cx.root).await?.conflicted;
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
        let paths = stash_paths(&pre.api.cli, pre.root, &self.oid).await?;
        let present_untracked = precheck::untracked_among(&pre.api.cli, pre.root, &paths).await?;
        Ok(Plan { snapshot: Some((paths, present_untracked)), ..Plan::default() })
    }
    async fn run(&self, cx: &mut WriteCx<'_>) -> Result<StashApplyOutcome, GbError> {
        match apply(cx, &self.oid, !self.without_index).await? {
            Some(files) => Ok(StashApplyOutcome::Conflicts { files }),
            None => {
                if self.pop {
                    // Written ahead of the drop.
                    cx.record_stash(StashMove { oid: self.oid.clone(), message: self.subject.clone(), created: false, without_index: self.without_index, paths: None, part: None, added: None })?;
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
const NO_AFTER: &str = "Can't be undone: GitVolt couldn't record what the pop left";

/// What a clean pop left in its `before` snapshot's paths: an undo autostashes only what
/// changed since (`changed_since`), as a Restore's does.
async fn after_snapshot(cx: &WriteCx<'_>, label: &str) -> Result<crate::journal::Snapshot, GbError> {
    let paths = cx.snapshot.as_ref().map(|s| s.paths.clone()).unwrap_or_default();
    snapshot::create(&cx.snapshots(), label, &paths, &[]).await
}

pub(crate) struct StashDrop {
    pub oid: String,
    pub subject: String,
}

impl WriteIntent for StashDrop {
    type Outcome = ();
    fn kind(&self) -> OpKind {
        OpKind::Stash
    }
    fn label(&self) -> String {
        format!("drop stash \"{}\"", user_message(&self.subject))
    }
    fn undo(&self) -> Option<UndoKind> {
        Some(UndoKind::Stash)
    }
    async fn run(&self, cx: &mut WriteCx<'_>) -> Result<(), GbError> {
        // Written ahead of the drop: a crash between them leaves a banner.
        cx.record_stash(StashMove { oid: self.oid.clone(), message: self.subject.clone(), created: false, without_index: false, paths: None, part: None, added: None })?;
        if let Err(e) = drop_oid(cx, &self.oid).await {
            if unrecord_if_listed(cx, &self.oid).await {
                // Nothing changed: no entry.
                cx.partial = false;
            }
            return Err(e);
        }
        forget_kept(cx, &self.oid);
        Ok(())
    }
}

/// `git stash store -m <subject> <oid>`: the stash returns at the top of the list.
async fn store(cx: &mut WriteCx<'_>, m: &StashMove) -> Result<(), GbError> {
    let inv = cx.git(["stash", "store", "-m", m.message.as_str(), m.oid.as_str()]);
    cx.run_git(inv).await?;
    cx.touch(ChangeKind::Stash);
    Ok(())
}

/// Edits the entry being undone or redone (an undo is a write of its own, without an entry).
fn edit(cx: &mut WriteCx<'_>, id: u64, f: impl FnOnce(&mut JournalEntry)) -> Result<(), GbError> {
    cx.journal_changed = true;
    cx.api.journal(cx.root)?.update(|j| match j.entry_mut(id) {
        Some(e) => f(e),
        None => tracing::warn!(target: "gitvolt_core::write", "journal entry {id} is gone: this edit is lost"),
    })
}

/// `UndoKind::Stash`, told apart by what the entry recorded:
/// - created: undo applies it (`--index`) and drops it; redo pushes again (the new oid);
/// - dropped, no `before`: undo stores it back; redo drops it;
/// - `before` (a pop): undo restores `before`, then stores the stash back if the pop dropped
///   it; redo pops again, snapshotting first.
///
/// `without_index`: "Apply without restoring what was staged?" was confirmed: the
/// push's undo and the pop's redo ask it as Apply does. A pop made without the index redoes
/// without it.
pub(crate) async fn undo_stash(cx: &mut WriteCx<'_>, entry: &JournalEntry, undo: bool, label: &str, without_index: bool) -> Result<(), GbError> {
    let moved = entry.stashes.first().cloned();
    match (moved, &entry.before) {
        // An add: its own stash applied and the replaced one stored back; redo adds again.
        (Some(m), _) if m.created && m.added.is_some() => {
            let replaced = entry.stashes.get(1).filter(|r| !r.created).ok_or_else(|| GbError::other("the replaced stash isn't recorded"))?;
            let added = m.added.as_deref().unwrap_or_default();
            if undo {
                return undo_add(cx, &m, added, replaced, without_index).await;
            }
            let (Some(paths), Some(part)) = (&m.paths, m.part) else { return Err(GbError::other("the added files aren't recorded")) };
            let full = read_text(&cx.api.cli, cx.root, &["show", "-s", "--format=%B", added]).await?;
            match add(cx, &replaced.oid, &replaced.message, user_message(&full), paths, part, Some(entry.id)).await? {
                Some(_) => Ok(()),
                None => Err(GbError::new(GbErrorKind::InvalidInput, "Nothing to stash")),
            }
        }
        // The stash itself is applied (a push of some paths too: what it holds, whatever
        // changed while it was made), with `--index` around any other staged files (`apply`).
        (Some(m), _) if m.created => {
            if undo {
                subject_of(&cx.api.cli, cx.root, &m.oid).await?;
                if apply(cx, &m.oid, !without_index).await?.is_some() {
                    return Err(GbError::new(GbErrorKind::Conflict, "The stash's changes conflict; it was kept"));
                }
                drop_oid(cx, &m.oid).await
            } else {
                // The whole message (summary and description) from the old stash commit, which
                // is still there (dangling); the reflog subject is only its first line.
                let full = cx.api.cli.run(GitInvocation::new(cx.root, ["show", "-s", "--format=%B", m.oid.as_str()])).await.map(|o| String::from_utf8_lossy(&o.stdout).trim_end().to_string()).unwrap_or_else(|_| m.message.clone());
                let message = user_message(&full).to_string();
                let Some((oid, subject)) = push(cx, &message, m.paths.as_deref(), m.part).await? else { return Err(GbError::new(GbErrorKind::InvalidInput, "Nothing to stash")) };
                // Written ahead of the relist's drop.
                let new = |subject: String| StashMove { oid: oid.clone(), message: subject, created: true, without_index: false, paths: m.paths.clone(), part: m.part, added: None };
                edit(cx, entry.id, |e| {
                    if let Some(s) = e.stashes.first_mut() {
                        *s = new(subject.clone());
                    }
                })?;
                let now = relist(cx, &oid, &subject, &message, label).await;
                if now == subject {
                    return Ok(());
                }
                edit(cx, entry.id, |e| {
                    if let Some(s) = e.stashes.first_mut() {
                        *s = new(now);
                    }
                })
            }
        }
        (moved, Some(before)) => {
            if undo {
                // The stash goes back first, beyond a Cancel: a restore that
                // then fails or is cancelled leaves the changes in the stash, never in neither.
                // Already listed (a retried undo): not stored twice.
                if let Some(m) = &moved
                    && subject_of(&cx.api.cli, cx.root, &m.oid).await.is_err()
                {
                    let inv = cx.git_stash(["stash", "store", "-m", m.message.as_str(), m.oid.as_str()]);
                    cx.run_git(inv).await?;
                    cx.touch(ChangeKind::Stash);
                }
                snapshot::restore(&cx.snapshots(), before).await?;
                cx.touch(ChangeKind::Worktree);
                cx.touch(ChangeKind::Index);
                Ok(())
            } else {
                let m = moved.ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, "That pop kept its stash; nothing to redo"))?;
                let oid = m.oid.clone();
                let without = without_index || m.without_index;
                subject_of(&cx.api.cli, cx.root, &oid).await?;
                let paths = stash_paths(&cx.api.cli, cx.root, &oid).await?;
                let untracked = precheck::untracked_among(&cx.api.cli, cx.root, &paths).await?;
                let snap = snapshot::create(&cx.snapshots(), label, &paths, &untracked).await?;
                if apply(cx, &oid, !without).await?.is_some() {
                    edit(cx, entry.id, |e| e.before = Some(snap))?;
                    return Err(GbError::new(GbErrorKind::Conflict, "The stash's changes conflict; it was kept"));
                }
                drop_oid(cx, &oid).await?;
                let after = snapshot::create(&cx.snapshots(), label, &snap.paths, &[]).await;
                if let Err(e) = &after {
                    tracing::warn!(target: "gitvolt_core::write", "redo {label}: the after snapshot failed: {e}");
                }
                edit(cx, entry.id, |e| {
                    e.before = Some(snap);
                    e.blocked = after.is_err().then(|| NO_AFTER.to_string());
                    e.after = after.ok();
                    if let Some(s) = e.stashes.first_mut() {
                        s.without_index = without;
                    }
                })
            }
        }
        (Some(m), None) => {
            if undo {
                store(cx, &m).await
            } else {
                drop_oid(cx, &m.oid).await
            }
        }
        (None, None) => Ok(()),
    }
}

// --- The requests ---

/// The subject of `oid` in `worktree`'s list, read before the write (its label).
async fn request_subject(api: &Api, repo: u32, worktree: &str, oid: &str) -> Result<String, GbError> {
    let h = api.handle(repo)?;
    let root = api.worktree_dir(&h, worktree).await?;
    subject_of(&api.cli, &root, oid).await
}

/// `stashPush`: an empty `message` names HEAD's branch, read first (and the paths and part, if
/// any). `into`: the part is added to that stash, the latest (`StashAdd`).
pub(crate) async fn stash_push(api: &Api, repo: u32, worktree: &str, message: String, paths: Option<Vec<String>>, part: Option<StashPart>, into: Option<String>) -> Result<WriteResult<StashPushOutcome>, GbError> {
    let h = api.handle(repo)?;
    let root = api.worktree_dir(&h, worktree).await?;
    let branch = blocking(move || crate::write::head_state(&gix::open(&root).map_err(gix_err)?)).await?.branch;
    let push = StashPush::new(message, branch.as_deref(), paths, part);
    let Some(into) = into else { return run_write(api, repo, worktree, Default::default(), push).await };
    let (Some(paths), Some(part)) = (push.paths, push.part) else { return Err(GbError::new(GbErrorKind::InvalidInput, "Only some files' staged or unstaged changes can be added to a stash")) };
    let subject = request_subject(api, repo, worktree, &into).await?;
    run_write(api, repo, worktree, Default::default(), StashAdd { into, subject, message: push.message, paths, part }).await
}

/// `stashApply` (Apply, or Pop).
pub(crate) async fn stash_apply(api: &Api, repo: u32, worktree: &str, oid: String, pop: bool, without_index: bool) -> Result<WriteResult<StashApplyOutcome>, GbError> {
    let subject = request_subject(api, repo, worktree, &oid).await?;
    run_write(api, repo, worktree, Default::default(), StashApply { oid, pop, without_index, subject }).await
}

/// `stashDrop` (Delete).
pub(crate) async fn stash_drop(api: &Api, repo: u32, worktree: &str, oid: String) -> Result<WriteResult<()>, GbError> {
    let subject = request_subject(api, repo, worktree, &oid).await?;
    run_write(api, repo, worktree, Default::default(), StashDrop { oid, subject }).await
}

#[cfg(test)]
mod tests;
