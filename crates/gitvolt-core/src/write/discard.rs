//! Discards. Every discard snapshots first (the pipeline's step 4,
//! from the plan's paths) and records an `after` snapshot, so Undo restores `before` and Redo
//! restores `after`. Only Discard all confirms, in the UI; nothing here asks.
//!
//! What the snapshot holds is every file the discard removes or overwrites, all files:
//! the tracked paths git writes back, the untracked files it deletes, and the files
//! outside the index that writing a tracked path back removes. The last are collisions: a folder
//! standing where a deleted file comes back (git removes it, ignored files and all), or a file or
//! symlink standing where a folder must be. They're counted in the label and held in the
//! snapshot's untracked part, so Undo brings back every byte, mode included. What a snapshot
//! can't carry is refused before anything runs: a separate repository (never deleted, including
//! one standing where a tracked file comes back), an intent-to-add entry (the mark would be
//! lost), and a folder now a symbolic link. A submodule's own changes are never discarded (git
//! can't from here): only its index entry comes back.

use crate::api::{Api, blocking};
use crate::blob::{check_relative, safe_join};
use crate::error::{GbError, GbErrorKind, gix_err};
use crate::events::{ChangeKind, OpKind};
use crate::git::{GitCli, GitInvocation};
use crate::hunks::{WipBase, wip_diff};
use crate::journal::{UndoKind, snapshot};
use crate::status::{EntryKind, StatusEntry, status, status_of};
use crate::write::patch::{Dir, StageSelection, parse, partial_patch, selection_label};
use crate::write::precheck;
use crate::write::stage::{files_label, nul_list, stale_paths, unborn};
use crate::write::stage_patch::{base_now, stale};
use crate::write::types::{Expect, WriteResult};
use crate::write::{Plan, Pre, Staging, WriteClass, WriteCx, WriteIntent, run_write};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Mutex;
use ts_rs::TS;

#[derive(Debug, Clone, Deserialize, Serialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
#[ts(export)]
pub enum DiscardScope {
    /// Unstaged rows (a folder row: its directory, expanded here): their worktree changes; an
    /// untracked file is deleted. The staged half stays.
    Paths { paths: Vec<String> },
    /// Hunks or lines of one file's unstaged diff.
    Patch { path: String, selection: StageSelection, base: WipBase },
    /// Every unstaged and untracked change; the staged half stays.
    Unstaged,
    /// Staged, unstaged and untracked: back to HEAD.
    All {
        /// The changed files the user confirmed (the panel's, a rename's both paths).
        /// A changed file outside them refuses it as Stale, so a Discard all never takes more
        /// than was confirmed (one sent again while the first still ran, say). Absent: every
        /// changed file.
        #[serde(default)]
        #[ts(optional)]
        confirmed: Option<Vec<String>>,
    },
}

/// `git clean`'s paths go on argv, so in chunks.
const CLEAN_CHUNK: usize = 1000;

/// What a discard acts on, every one a file path (a directory is expanded to
/// its files before the snapshot and the precheck see it).
#[derive(Debug, Default, Clone)]
struct Targets {
    /// Tracked paths git writes back: from the index, or from HEAD for Discard all.
    restore: Vec<String>,
    /// Untracked files the discard deletes.
    delete: Vec<String>,
    /// Files outside the index that writing `restore` back removes (collisions).
    in_way: Vec<String>,
}

impl Targets {
    /// The snapshot's `(paths, untracked)`: every file the discard removes or overwrites.
    fn snapshot(&self) -> (Vec<String>, Vec<String>) {
        let untracked: BTreeSet<String> = self.delete.iter().chain(&self.in_way).cloned().collect();
        let paths: BTreeSet<String> = self.restore.iter().cloned().chain(untracked.iter().cloned()).collect();
        (paths.into_iter().collect(), untracked.into_iter().collect())
    }
}

/// A row with an unstaged change: an untracked file, or a worktree change of a tracked one.
fn unstaged(e: &StatusEntry) -> bool {
    e.kind == EntryKind::Untracked || (e.kind != EntryKind::Ignored && e.worktree != '.')
}

/// `git status` reports an untracked folder that holds a repository of its own as `sub/`: a
/// discard never deletes it (the snapshot can't carry another repository).
fn nested_repo(e: &StatusEntry) -> bool {
    e.path.ends_with('/')
}

fn separate_repo(path: &str) -> GbError {
    GbError::new(
        GbErrorKind::InvalidInput,
        format!("{} is a separate Git repository: GitVolt won't delete it", path.trim_end_matches('/')),
    )
}

/// The discard's files, before the snapshot (step 4) and the label.
async fn plan_targets(api: &Api, root: &Path, scope: &DiscardScope) -> Result<Targets, GbError> {
    // A file, folder or hunk discard reads the status of its paths only: the whole worktree's
    // made one file's discard in a large repository cost a full scan, twice.
    let entries = match scope {
        DiscardScope::Paths { paths } => {
            status_of(&api.cli, root, &paths.iter().map(|p| p.trim_end_matches('/').to_string()).collect::<Vec<_>>())
                .await?
        }
        DiscardScope::Patch { path, .. } => status_of(&api.cli, root, std::slice::from_ref(path)).await?,
        DiscardScope::Unstaged | DiscardScope::All { .. } => status(&api.cli, root).await?,
    };
    let links = gitlinks(root, matches!(scope, DiscardScope::All { .. })).await?;
    let t = targets_of(&api.cli, root, scope, &entries, &links).await?;
    // A snapshot carries an intent-to-add entry as an untracked file: Undo couldn't bring the
    // mark back, and every later state would look changed against it.
    if let Some(p) = t.restore.iter().find(|p| entries.iter().any(|e| e.path == **p && intent_to_add(e))) {
        return Err(GbError::new(
            GbErrorKind::InvalidInput,
            format!("{p} is intent-to-add (git add -N): stage it or unstage it first"),
        ));
    }
    Ok(t)
}

/// `git add -N`: porcelain v2's `.A`.
fn intent_to_add(e: &StatusEntry) -> bool {
    e.kind == EntryKind::Ordinary && e.index == '.' && e.worktree == 'A'
}

/// The gitlinks (submodules, embedded repositories) of the index and of HEAD.
#[derive(Default)]
struct Gitlinks {
    index: BTreeSet<String>,
    /// Only Discard all's (it writes HEAD's entries back): read with `head`, else empty.
    head: BTreeSet<String>,
}

impl Gitlinks {
    /// A gitlink of the index at `p` or under it.
    fn index_at_or_under(&self, p: &str) -> bool {
        let prefix = format!("{p}/");
        self.index.iter().any(|g| g == p || g.starts_with(&prefix))
    }
}

/// `head`: HEAD's too, a walk of its whole tree.
async fn gitlinks(root: &Path, head: bool) -> Result<Gitlinks, GbError> {
    let root = root.to_path_buf();
    blocking(move || {
        use gix::bstr::ByteSlice;
        let repo = gix::open(&root).map_err(gix_err)?;
        let index = repo.index_or_empty().map_err(gix_err)?;
        let index_links = index
            .entries()
            .iter()
            .filter(|e| e.mode == gix::index::entry::Mode::COMMIT)
            .map(|e| e.path(&index).to_str_lossy().into_owned())
            .collect();
        if !head {
            return Ok(Gitlinks { index: index_links, head: BTreeSet::new() });
        }
        let mut head = BTreeSet::new();
        if let Some(tree) = repo.head_commit().ok().and_then(|c| c.tree().ok()) {
            let mut rec = gix::traverse::tree::Recorder::default();
            tree.traverse().breadthfirst(&mut rec).map_err(gix_err)?;
            head = rec
                .records
                .into_iter()
                .filter(|r| r.mode.is_commit())
                .map(|r| r.filepath.to_str_lossy().into_owned())
                .collect();
        }
        Ok(Gitlinks { index: index_links, head })
    })
    .await
}

/// A gitlink's row under Paths or Unstaged: `git restore --worktree` never changes a submodule
/// (its content is another repository's), so the row is left out.
fn submodule_row(e: &StatusEntry, links: &Gitlinks) -> bool {
    links.index.contains(&e.path)
}

async fn targets_of(
    cli: &GitCli,
    root: &Path,
    scope: &DiscardScope,
    entries: &[StatusEntry],
    links: &Gitlinks,
) -> Result<Targets, GbError> {
    let mut t = Targets::default();
    // The paths whose target (what git writes back) is a gitlink: only the index entry changes.
    let mut link_targets = BTreeSet::new();
    match scope {
        DiscardScope::Paths { paths } => {
            let (mut restore, mut delete) = (BTreeSet::new(), BTreeSet::new());
            for p in paths {
                let p = p.trim_end_matches('/');
                check_relative(p)?;
                let exact: Vec<&StatusEntry> = entries.iter().filter(|e| e.path == p).collect();
                let rows: Vec<&StatusEntry> = if exact.is_empty() {
                    // A folder row: the changed files under it (a conflicted one has its own row).
                    let prefix = format!("{p}/");
                    entries.iter().filter(|e| e.path.starts_with(&prefix) && e.kind != EntryKind::Unmerged).collect()
                } else {
                    exact
                };
                let picked: Vec<&StatusEntry> = rows
                    .iter()
                    .copied()
                    .filter(|e| unstaged(e) && !nested_repo(e) && !submodule_row(e, links))
                    .collect();
                if picked.is_empty() {
                    return Err(if let Some(e) = rows.iter().find(|e| nested_repo(e)) {
                        separate_repo(&e.path)
                    } else if let Some(e) = rows.iter().find(|e| submodule_row(e, links)) {
                        GbError::new(
                            GbErrorKind::InvalidInput,
                            format!("{} is a submodule: discard its changes inside it", e.path),
                        )
                    } else {
                        // Gone, or only staged now: the list was drawn before.
                        stale(p)
                    });
                }
                for e in picked {
                    if e.kind == EntryKind::Untracked {
                        delete.insert(e.path.clone());
                    } else {
                        restore.insert(e.path.clone());
                    }
                }
            }
            t.restore = restore.into_iter().collect();
            t.delete = delete.into_iter().collect();
        }
        DiscardScope::Patch { path, .. } => {
            check_relative(path)?;
            if entries.iter().any(|e| e.path == *path && e.kind == EntryKind::Untracked) {
                t.delete.push(path.clone());
            } else {
                t.restore.push(path.clone());
            }
            // The file is rewritten in place: nothing else is in the way.
            return Ok(t);
        }
        DiscardScope::Unstaged => {
            for e in entries
                .iter()
                .filter(|e| unstaged(e) && !nested_repo(e) && !submodule_row(e, links) && e.kind != EntryKind::Unmerged)
            {
                if e.kind == EntryKind::Untracked {
                    t.delete.push(e.path.clone());
                } else {
                    t.restore.push(e.path.clone());
                }
            }
        }
        DiscardScope::All { confirmed } => {
            // The snapshot can't carry a conflicted path, and Discard all can't leave one.
            if let Some(e) = entries.iter().find(|e| e.kind == EntryKind::Unmerged) {
                return Err(GbError::new(
                    GbErrorKind::InProgress,
                    format!("{} has merge conflicts: resolve conflicts first", e.path),
                ));
            }
            // Never more than the user confirmed (a separate repository is never
            // deleted, so it isn't one of them).
            if let Some(confirmed) = confirmed {
                let confirmed: BTreeSet<&str> = confirmed.iter().map(|p| p.trim_end_matches('/')).collect();
                let changed = entries
                    .iter()
                    .filter(|e| e.kind != EntryKind::Ignored && !nested_repo(e))
                    .flat_map(|e| std::iter::once(&e.path).chain(&e.orig_path));
                if let Some(p) = changed.into_iter().find(|p| !confirmed.contains(p.as_str())) {
                    return Err(GbError::stale(format!("{p} changed since you confirmed: look again, then discard")));
                }
            }
            let mut restore = BTreeSet::new();
            for e in entries.iter().filter(|e| !matches!(e.kind, EntryKind::Untracked | EntryKind::Ignored)) {
                restore.insert(e.path.clone());
                if let Some(o) = &e.orig_path {
                    restore.insert(o.clone()); // a rename's source comes back from HEAD
                }
            }
            let untracked: BTreeSet<&str> = entries
                .iter()
                .filter(|e| e.kind == EntryKind::Untracked && !nested_repo(e))
                .map(|e| e.path.as_str())
                .collect();
            // An untracked file at a rename's source (or over a staged deletion) is overwritten
            // with HEAD's: it's a tracked path of the snapshot (its index state comes back too).
            t.delete = untracked.iter().filter(|p| !restore.contains(**p)).map(|p| p.to_string()).collect();
            // HEAD's gitlink back at a path: git re-adds the index entry and never touches
            // the folder.
            link_targets = restore.iter().filter(|p| links.head.contains(*p)).cloned().collect();
            t.restore = restore.into_iter().collect();
        }
    }
    refuse_symlinked_folders(root, &t.restore)?;
    if matches!(scope, DiscardScope::All { .. }) && unborn(root)? {
        // `rm --cached` writes no file, and only files are deleted after it: nothing is in the way.
        return Ok(t);
    }
    // Writing a file (or a removal) where a repository stands would delete it, `.git` and
    // all, and no snapshot carries one.
    for p in t.restore.iter().filter(|p| !link_targets.contains(*p)) {
        if precheck::repo_at(root, p) || links.index_at_or_under(p) {
            return Err(GbError::new(
                GbErrorKind::InvalidInput,
                format!("{p} is a repository in the way: move it first"),
            ));
        }
    }
    let known: BTreeSet<String> = t.restore.iter().chain(&t.delete).cloned().collect();
    let writes: Vec<String> = t.restore.iter().filter(|p| !link_targets.contains(*p)).cloned().collect();
    t.in_way = in_the_way(cli, root, &writes, &known).await?;
    Ok(t)
}

/// A tracked folder replaced by a symbolic link. git refuses the path ("beyond a symbolic
/// link"), so it's refused here first, in words; nothing outside the repository is touched.
fn refuse_symlinked_folders(root: &Path, restore: &[String]) -> Result<(), GbError> {
    for r in restore {
        let mut at = 0;
        while let Some(i) = r[at..].find('/') {
            let lead = &r[..at + i];
            match root.join(lead).symlink_metadata() {
                Ok(m) if m.file_type().is_symlink() => {
                    return Err(GbError::new(
                        GbErrorKind::InvalidInput,
                        format!("{lead} is a symbolic link where a folder of {r} was: move it first"),
                    ));
                }
                Ok(m) if m.is_dir() => at += i + 1,
                _ => break,
            }
        }
    }
    Ok(())
}

/// The files outside the index that writing `restore`'s paths back removes (git does, with
/// force): everything in a folder standing where a file comes back (ignored files too), and a
/// file or symlink standing where one of its folders must be. A folder holding a repository of
/// its own is refused: the snapshot can't carry it.
async fn in_the_way(
    cli: &GitCli,
    root: &Path,
    restore: &[String],
    known: &BTreeSet<String>,
) -> Result<Vec<String>, GbError> {
    let mut out = BTreeSet::new();
    for r in restore {
        let full = root.join(r);
        if full.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            // `--others` without `--exclude-standard`: ignored files are listed too.
            let args = ["ls-files", "-z", "--others", "--", r.as_str()];
            let listed = cli.run(GitInvocation::new(root, args).env("GIT_LITERAL_PATHSPECS", "1")).await?;
            for f in listed.stdout.split(|b| *b == 0).filter(|s| !s.is_empty()) {
                let f = String::from_utf8_lossy(f).into_owned();
                if f.ends_with('/') {
                    return Err(GbError::new(
                        GbErrorKind::InvalidInput,
                        format!(
                            "{} is a separate Git repository in the way of {r}: move it first",
                            f.trim_end_matches('/')
                        ),
                    ));
                }
                if !known.contains(&f) {
                    out.insert(f);
                }
            }
        }
        // A leading folder that's a file (or a symlink) now: git unlinks it to make the folder.
        let mut at = 0;
        while let Some(i) = r[at..].find('/') {
            let lead = &r[..at + i];
            match root.join(lead).symlink_metadata() {
                Ok(m) if m.is_dir() => at += i + 1,
                Ok(_) => {
                    if !known.contains(lead) {
                        out.insert(lead.to_string());
                    }
                    break;
                }
                Err(_) => break,
            }
        }
    }
    Ok(out.into_iter().collect())
}

/// The unstaged diff the base check passed for (checked on both sides of the diff, so it's the
/// one the user's base was shown from), or why it can't be discarded by hunk or line.
async fn checked_diff(api: &Api, root: &Path, path: &str, base: &WipBase) -> Result<Vec<u8>, GbError> {
    if !base.matches(&base_now(root, path).await?, false) {
        return Err(stale(path));
    }
    let diff = wip_diff(&api.cli, root, path, false).await?;
    if !base.matches(&base_now(root, path).await?, false) {
        return Err(stale(path));
    }
    // The refusals name staging ("Binary file: stage the whole file"); here it's a discard.
    diff.map_err(|why| {
        GbError::new(GbErrorKind::InvalidInput, why.replace("stage the whole file", "discard the whole file"))
    })
}

fn nothing_selected() -> GbError {
    GbError::new(GbErrorKind::InvalidInput, "No changed lines are selected")
}

struct Discard {
    scope: DiscardScope,
    /// Counted again under the lock, by `plan`, so the journal's label says what was done.
    label: Mutex<String>,
    /// What `plan` found under the lock; `run` acts on it, within what the snapshot holds.
    targets: Mutex<Option<Targets>>,
}

impl Discard {
    async fn clean(&self, cx: &mut WriteCx<'_>, untracked: &[String]) -> Result<(), GbError> {
        for chunk in untracked.chunks(CLEAN_CHUNK) {
            let args = ["clean", "-f", "-q", "--"].into_iter().map(String::from).chain(chunk.iter().cloned());
            let inv = cx.git(args).env("GIT_LITERAL_PATHSPECS", "1");
            cx.run_git(inv).await?;
        }
        Ok(())
    }

    async fn restore_worktree(&self, cx: &mut WriteCx<'_>, tracked: &[String]) -> Result<(), GbError> {
        if tracked.is_empty() {
            return Ok(());
        }
        let inv = cx
            .git(["restore", "--worktree", "--pathspec-from-file=-", "--pathspec-file-nul"])
            .env("GIT_LITERAL_PATHSPECS", "1")
            .stdin(nul_list(tracked));
        cx.run_git(inv).await.map_err(stale_paths(tracked)).map(drop)
    }

    /// Discard all's tracked part: back to HEAD in the index and the worktree. Unborn: out of the
    /// index (`rm --cached -f`), then their files (held in the snapshot) are deleted; a folder
    /// standing at one is left alone.
    async fn reset_all(&self, cx: &mut WriteCx<'_>, tracked: &[String]) -> Result<(), GbError> {
        if tracked.is_empty() {
            return Ok(());
        }
        if unborn(cx.root)? {
            let inv = cx
                .git(["rm", "--cached", "-f", "-q", "-r", "--pathspec-from-file=-", "--pathspec-file-nul"])
                .env("GIT_LITERAL_PATHSPECS", "1")
                .stdin(nul_list(tracked));
            cx.run_git(inv).await?;
            // Not `git clean`: a staged file may be ignored, which `clean` (without -x) keeps.
            for p in tracked {
                let full = cx.root.join(p);
                if full.symlink_metadata().is_ok_and(|m| !m.is_dir()) {
                    std::fs::remove_file(&full)?;
                }
            }
            return Ok(());
        }
        let inv = cx
            .git([
                "restore",
                "--source=HEAD",
                "--staged",
                "--worktree",
                "--pathspec-from-file=-",
                "--pathspec-file-nul",
            ])
            .env("GIT_LITERAL_PATHSPECS", "1")
            .stdin(nul_list(tracked));
        cx.run_git(inv).await.map(drop)
    }

    /// Discard lines or hunk, through a temp index so clean/smudge filters and CRLF
    /// round-trip; the real index is never touched (the temp index starts empty).
    /// The file keeps its permissions exactly (`checkout-index` would take them from the temp
    /// entry, which `core.fileMode=false` makes 0644).
    async fn discard_patch(
        &self,
        cx: &mut WriteCx<'_>,
        path: &str,
        sel: &StageSelection,
        base: &WipBase,
        untracked: bool,
    ) -> Result<(), GbError> {
        let diff = checked_diff(cx.api, cx.root, path, base).await?;
        let file = safe_join(cx.root, path)?;
        let meta = file.symlink_metadata().map_err(|_| stale(path))?;
        if !meta.is_file() {
            return Err(GbError::new(
                GbErrorKind::InvalidInput,
                format!("{path} is deleted: discard the whole file instead"),
            ));
        }
        if untracked {
            let kept = drop_new_lines(&std::fs::read(&file)?, &diff, sel)?;
            cx.partial = true;
            return crate::write::files::write_atomic(&file, &kept);
        }
        let patch = partial_patch(&diff, sel, Dir::Reverse).ok_or_else(|| {
            let parsed = parse(&diff);
            if parsed.mode_only() {
                GbError::new(GbErrorKind::InvalidInput, "Only the file's mode changed: discard the whole file")
            } else if parsed.hunks.is_empty() {
                GbError::new(GbErrorKind::InvalidInput, format!("No changes to discard in {path}"))
            } else {
                nothing_selected()
            }
        })?;
        let dir = tempfile::Builder::new().prefix("discard-").tempdir_in(&cx.tmp)?;
        let t = dir.path().join("index");
        let temp = |inv: GitInvocation| inv.env("GIT_INDEX_FILE", &t).env("GIT_LITERAL_PATHSPECS", "1");
        let inv = temp(cx.git(["add", "--", path]));
        cx.run_git(inv).await?;
        let inv = temp(cx.git(["apply", "--cached", "-R", "--recount", "--whitespace=nowarn", "-"])).stdin(patch);
        cx.run_git(inv).await?;
        // From here the file changes.
        cx.partial = true;
        let inv = temp(cx.git(["checkout-index", "-f", "--", path]));
        cx.run_git(inv).await?;
        std::fs::set_permissions(&file, meta.permissions())?;
        Ok(())
    }
}

/// An untracked file's picked lines are cut from its bytes (it has no index version
/// to reverse-apply against); the caller writes them atomically, its mode kept.
fn drop_new_lines(bytes: &[u8], diff: &[u8], sel: &StageSelection) -> Result<Vec<u8>, GbError> {
    let hunk = parse(diff).hunks.into_iter().next().ok_or_else(nothing_selected)?;
    let add = hunk.summary().add;
    let picked: BTreeSet<u32> = match sel {
        StageSelection::Hunks { hunks } if hunks.contains(&0) => add.into_iter().collect(),
        StageSelection::Hunks { .. } => BTreeSet::new(),
        StageSelection::Lines { new, .. } => {
            add.into_iter().filter(|n| new.iter().any(|r| (r.start..=r.end).contains(n))).collect()
        }
    };
    if picked.is_empty() {
        return Err(nothing_selected());
    }
    Ok(bytes
        .split_inclusive(|b| *b == b'\n')
        .enumerate()
        .filter(|(i, _)| !picked.contains(&(*i as u32 + 1)))
        .flat_map(|(_, l)| l.iter().copied())
        .collect())
}

impl WriteIntent for Discard {
    type Outcome = ();
    fn kind(&self) -> OpKind {
        OpKind::Discard
    }
    fn label(&self) -> String {
        self.label.lock().map(|l| l.clone()).unwrap_or_else(|_| "discard".into())
    }
    fn class(&self) -> WriteClass {
        WriteClass::Immediate
    }
    fn undo(&self) -> Option<UndoKind> {
        Some(UndoKind::Restore)
    }
    /// Per-file discards run in the conflict state; Unstaged and All don't ("Abort instead").
    fn allowed_in_progress(&self) -> bool {
        matches!(self.scope, DiscardScope::Paths { .. } | DiscardScope::Patch { .. })
    }
    /// Only Discard all rewrites the index; the others leave the staging log valid.
    fn staging(&self) -> Staging {
        if matches!(self.scope, DiscardScope::All { .. }) { Staging::Clear } else { Staging::Keep }
    }
    async fn plan(&self, pre: &Pre<'_>) -> Result<Plan, GbError> {
        // A patch whose base moved is Stale before anything is snapshotted or journaled.
        let diff = match &self.scope {
            DiscardScope::Patch { path, base, .. } => Some(checked_diff(pre.api, pre.root, path, base).await?),
            _ => None,
        };
        let targets = plan_targets(pre.api, pre.root, &self.scope).await?;
        if let Ok(mut l) = self.label.lock() {
            *l = label_of(&self.scope, &targets, diff.as_deref());
        }
        let (paths, untracked) = targets.snapshot();
        if paths.is_empty() {
            return Err(GbError::new(GbErrorKind::InvalidInput, "Nothing to discard"));
        }
        *self.targets.lock().map_err(|_| GbError::other("the discard's plan is poisoned"))? = Some(targets);
        Ok(Plan { snapshot: Some((paths, untracked)), ..Plan::default() })
    }
    async fn run(&self, cx: &mut WriteCx<'_>) -> Result<(), GbError> {
        let snap = cx.snapshot.clone().ok_or_else(|| GbError::other("the discard has no snapshot"))?;
        let t = self
            .targets
            .lock()
            .map_err(|_| GbError::other("the discard's plan is poisoned"))?
            .clone()
            .ok_or_else(|| GbError::other("the discard has no plan"))?;
        // Only what the snapshot holds is deleted or written over (never a path that appeared since).
        let held: BTreeSet<&String> = snap.paths.iter().collect();
        let delete: Vec<String> = t.delete.iter().filter(|p| snap.untracked.contains(p)).cloned().collect();
        let restore: Vec<String> =
            t.restore.iter().filter(|p| held.contains(p) && !snap.untracked.contains(p)).cloned().collect();
        match &self.scope {
            DiscardScope::Paths { .. } | DiscardScope::Unstaged => {
                // From here the working tree may change, even if a step fails.
                cx.partial = true;
                self.clean(cx, &delete).await?;
                self.restore_worktree(cx, &restore).await?;
            }
            DiscardScope::All { .. } => {
                cx.partial = true;
                self.clean(cx, &delete).await?;
                self.reset_all(cx, &restore).await?;
                cx.touch(ChangeKind::Index);
            }
            DiscardScope::Patch { path, selection, base } => {
                self.discard_patch(cx, path, selection, base, !delete.is_empty()).await?
            }
        }
        // The same files as `before`, the untracked part too: a file still there (a cut
        // untracked file, one git left in place) is carried in U again, a deleted one is absent.
        cx.after = Some(snapshot::create(&cx.snapshots(), &self.label(), &snap.paths, &snap.untracked).await?);
        cx.touch(ChangeKind::Worktree);
        Ok(())
    }
}

pub(crate) async fn discard(
    api: &Api,
    repo: u32,
    worktree: &str,
    scope: DiscardScope,
) -> Result<WriteResult<()>, GbError> {
    let h = api.handle(repo)?;
    let root = api.worktree_dir(&h, worktree).await?;
    // Refused (Stale, a separate repository, …) before the write runs; `plan` checks and counts
    // again under the lock (the journal's label is that one).
    let diff = match &scope {
        DiscardScope::Patch { path, base, .. } => Some(checked_diff(api, &root, path, base).await?),
        _ => None,
    };
    let label = label_of(&scope, &plan_targets(api, &root, &scope).await?, diff.as_deref());
    run_write(
        api,
        repo,
        worktree,
        Expect::default(),
        Discard { scope, label: Mutex::new(label), targets: Mutex::new(None) },
    )
    .await
}

/// `discard a.php`, `discard 3 files`, `discard a hunk in a.php`, `discard 3 lines in a.php`,
/// `discard unstaged changes`, `discard all changes`. `diff`: a patch's checked diff.
fn label_of(scope: &DiscardScope, targets: &Targets, diff: Option<&[u8]>) -> String {
    match scope {
        DiscardScope::Paths { .. } => format!("discard {}", files_label(&targets.snapshot().0)),
        DiscardScope::Patch { path, selection, .. } => {
            format!("discard {} in {path}", selection_label(diff.unwrap_or_default(), selection, Dir::Reverse))
        }
        DiscardScope::Unstaged => "discard unstaged changes".into(),
        DiscardScope::All { .. } => "discard all changes".into(),
    }
}

#[cfg(test)]
mod tests;
