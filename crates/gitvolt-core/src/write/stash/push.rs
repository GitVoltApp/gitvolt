//! Push: git's `stash push -u`, narrowed to some paths' changes (`narrow`) and listed again
//! under its summary (`relist`), each checked before the stash it replaces goes.

use super::merge::{Change, changes, commit_like, tree_with};
use super::parts::{bits_of, keep_staged, push_staged, stage_deletions, unstaged_in};
use super::{
    Bytes, StashPart, StashPushOutcome, drop_at, no_paths, nul_bytes, read_text, refuse_stash_push_in_the_way,
    renames_of, stash_list, subject_of, user_message, with_renames, within,
};
use crate::error::{GbError, GbErrorKind};
use crate::events::{ChangeKind, OpKind};
use crate::journal::{StashMove, UndoKind};
use crate::write::{Plan, Pre, WriteCx, WriteIntent};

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
    pub(crate) fn new(
        message: String,
        branch: Option<&str>,
        paths: Option<Vec<String>>,
        part: Option<StashPart>,
    ) -> Self {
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

/// A push: the new stash's `(oid, subject)`, or `None` when there was nothing to stash. The
/// caller records it before `relist`. `part` is only for some paths (the plan refuses it alone).
pub(super) async fn push(
    cx: &mut WriteCx<'_>,
    message: &str,
    paths: Option<&[String]>,
    part: Option<StashPart>,
) -> Result<Option<(String, String)>, GbError> {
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

/// `git stash push --include-untracked -m <message> [-- <scope>]`, narrowed to the scope; an
/// Unstaged part then checks the staged one out again. A stash git stored before it failed (its
/// cleanup) is recorded here, and the error says so.
async fn push_git(
    cx: &mut WriteCx<'_>,
    message: &str,
    scope: Option<Vec<Bytes>>,
    asked: (Option<&[String]>, Option<StashPart>),
) -> Result<Option<(String, String)>, GbError> {
    let (paths, part) = asked;
    let moved = |oid: String, message: String| StashMove {
        oid,
        message,
        created: true,
        without_index: false,
        paths: paths.map(<[String]>::to_vec),
        part,
        added: None,
    };
    // What's staged in scope, read just before git's push (its index commit has the whole index).
    let staged: Vec<Change> = match &scope {
        Some(scope) => changes(&cx.api.cli, cx.root, &["diff-index", "--cached", "-r", "-z", "--no-renames", "HEAD"])
            .await?
            .into_iter()
            .filter(|(p, _)| within(p, scope))
            .collect(),
        None => Vec::new(),
    };
    // git's `add -- <paths>` refuses a path neither the index nor the worktree has: a staged
    // deletion goes back in the index first (an unstaged one then), and `narrow` stashes it staged.
    let gone: Vec<Bytes> = staged
        .iter()
        .filter(|(p, s)| {
            s.is_none() && std::fs::symlink_metadata(cx.root.join(crate::platform::osstr::from_bytes(p))).is_err()
        })
        .map(|(p, _)| p.clone())
        .collect();
    if !gone.is_empty() {
        let inv = cx
            .git(["reset", "-q", "--pathspec-from-file=-", "--pathspec-file-nul"])
            .env("GIT_LITERAL_PATHSPECS", "1")
            .stdin(nul_bytes(&gone));
        cx.run_git(inv).await?;
    }
    // An Unstaged part's staged files, which git rewrites twice: their permission bits.
    let bits = if part == Some(StashPart::Unstaged) {
        bits_of(cx.root, &staged.iter().map(|(p, _)| p.clone()).collect::<Vec<_>>())
    } else {
        Vec::new()
    };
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
        let message = format!(
            "git stored the stash \"{}\", then failed: {}. The changes are in the stash; some may still be in the files too",
            user_message(&subject),
            e.message
        );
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
        let message = format!(
            "The unstaged changes are stashed in \"{}\", but the staged ones couldn't be put back ({}). They're in the stash too: Undo puts everything back",
            user_message(&subject),
            e.message
        );
        return Err(GbError { message, ..e });
    }
    Ok(Some((stored, subject)))
}

/// git records the whole index in a stash of some paths, and W on top of it: the other staged
/// files would be in the stash too. Unless it already holds just the scope's changes, the stash
/// is made again from its base: I with `staged` (the scope's index just before the push, a
/// staged deletion git saw unstaged too), W with the scope's changes, its untracked files'
/// commit kept. It's checked against git's before it replaces it (stored on top, git's then
/// dropped: both are listed between the two, never neither); any difference keeps git's.
/// Returns the stash listed now.
async fn narrow(
    cx: &mut WriteCx<'_>,
    oid: &str,
    subject: &str,
    scope: &[Bytes],
    staged: &[Change],
    gone: &[Bytes],
) -> Result<String, GbError> {
    #[cfg(test)]
    if super::tests::NARROW_FAILS.lock().unwrap().iter().any(|r| r.as_path() == cx.root) {
        return Err(GbError::other("narrowing fails (test)"));
    }
    let parents = read_text(&cx.api.cli, cx.root, &["show", "-s", "--format=%P", oid]).await?;
    let parents: Vec<&str> = parents.split(' ').collect();
    let [base, index, untracked @ ..] = parents.as_slice() else { return Ok(oid.to_string()) };
    let diff = async |cx: &WriteCx<'_>, to: &str| {
        changes(&cx.api.cli, cx.root, &["diff-tree", "-r", "-z", "--no-renames", base, to]).await
    };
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
    let i_commit =
        commit_like(cx, index, &tree_with(cx, base, &staged.iter().collect::<Vec<_>>()).await?, &[base]).await?;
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
pub(super) async fn relist(cx: &mut WriteCx<'_>, oid: &str, subject: &str, message: &str, label: &str) -> String {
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
            return Err(GbError::new(
                GbErrorKind::InvalidInput,
                "Only some files' staged or unstaged changes can be stashed",
            ));
        }
        refuse_stash_push_in_the_way(pre, "stash", self.paths.as_deref()).await?;
        Ok(Plan::default())
    }
    async fn run(&self, cx: &mut WriteCx<'_>) -> Result<StashPushOutcome, GbError> {
        let Some((oid, subject)) = push(cx, &self.message, self.paths.as_deref(), self.part).await? else {
            return Ok(StashPushOutcome::NothingToStash);
        };
        // Written ahead of the relist's drop.
        cx.record_stash(StashMove {
            oid: oid.clone(),
            message: subject.clone(),
            created: true,
            without_index: false,
            paths: self.paths.clone(),
            part: self.part,
            added: None,
        })?;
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
