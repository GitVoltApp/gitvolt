//! Restore a file from a commit: the file as it is in `sha`, written into the
//! working tree unstaged (the index untouched); a path `sha` doesn't have is deleted instead
//! ("Delete <path>"). Like a discard it snapshots the path first and records an `after`
//! snapshot, so Undo and Redo restore either side, an untracked file's bytes included.

use crate::api::Api;
use crate::blob::check_relative;
use crate::error::{ErrorDetail, GbError, GbErrorKind, gix_err};
use crate::events::{ChangeKind, OpKind};
use crate::journal::{UndoKind, snapshot};
use crate::status::{EntryKind, status};
use crate::write::stage::nul_list;
use crate::write::types::{Expect, WriteResult};
use crate::write::{Plan, Pre, Staging, WriteClass, WriteCx, WriteIntent, run_write};
use std::path::Path;
use std::sync::Mutex;

/// What `sha` holds at the path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AtCommit {
    File,
    Absent,
}

struct Restore {
    sha: String,
    path: String,
    /// "Click again to replace your changes" was answered.
    confirm: bool,
    label: Mutex<String>,
    at: Mutex<Option<AtCommit>>,
}

fn short(sha: &str) -> &str {
    &sha[..sha.len().min(7)]
}

fn label_of(path: &str, sha: &str, at: AtCommit) -> String {
    match at {
        AtCommit::File => format!("restore {path} from {}", short(sha)),
        AtCommit::Absent => format!("delete {path} (as in {})", short(sha)),
    }
}

fn poisoned() -> GbError {
    GbError::other("the restore's plan is poisoned")
}

async fn at_commit(root: &Path, sha: &str, path: &str) -> Result<AtCommit, GbError> {
    let (root, sha, path) = (root.to_path_buf(), sha.to_string(), path.to_string());
    crate::api::blocking(move || {
        let repo = gix::open(&root).map_err(gix_err)?;
        let id = gix::ObjectId::from_hex(sha.as_bytes())
            .map_err(|_| GbError::new(GbErrorKind::InvalidInput, format!("not an object id: {sha}")))?;
        let commit =
            repo.find_commit(id).map_err(|e| GbError::new(GbErrorKind::NotFound, format!("{}: {e}", short(&sha))))?;
        let tree = commit.tree().map_err(gix_err)?;
        match tree.lookup_entry_by_path(path.as_str()).map_err(gix_err)? {
            None => Ok(AtCommit::Absent),
            Some(e) if e.mode().is_tree() => {
                Err(GbError::new(GbErrorKind::InvalidInput, format!("{path} is a directory in {}", short(&sha))))
            }
            Some(e) if e.mode().is_commit() => {
                Err(GbError::new(GbErrorKind::InvalidInput, format!("{path} is a submodule: restore it inside it")))
            }
            Some(_) => Ok(AtCommit::File),
        }
    })
    .await
}

/// `[path]` when a file stands at `path` that the index doesn't have (untracked or ignored): the
/// snapshot's untracked part, so Undo brings its bytes back.
pub(crate) fn untracked_of(root: &Path, path: &str) -> Result<Vec<String>, GbError> {
    use gix::bstr::ByteSlice;
    if root.join(path).symlink_metadata().is_err() {
        return Ok(Vec::new());
    }
    let repo = gix::open(root).map_err(gix_err)?;
    let index = repo.index_or_empty().map_err(gix_err)?;
    let tracked = index.entries().iter().any(|e| e.path(&index).to_str_lossy() == path);
    Ok(if tracked { Vec::new() } else { vec![path.to_string()] })
}

/// The file's own changes a restore would replace (unstaged edits, a deletion, an
/// untracked file). A staged-only change isn't one: the index keeps it.
async fn has_changes(api: &Api, root: &Path, path: &str, untracked: bool) -> Result<bool, GbError> {
    if untracked {
        return Ok(true);
    }
    let entries = status(&api.cli, root).await?;
    Ok(entries.iter().any(|e| e.path == path && e.kind != EntryKind::Ignored && e.worktree != '.'))
}

impl WriteIntent for Restore {
    type Outcome = ();
    fn kind(&self) -> OpKind {
        OpKind::Restore
    }
    fn label(&self) -> String {
        self.label.lock().map(|l| l.clone()).unwrap_or_else(|_| "restore".into())
    }
    fn class(&self) -> WriteClass {
        WriteClass::Immediate
    }
    fn undo(&self) -> Option<UndoKind> {
        Some(UndoKind::Restore)
    }
    /// The index is never written: the staging log stays valid.
    fn staging(&self) -> Staging {
        Staging::Keep
    }
    /// Under the lock: what `sha` has, what's in the way, and the question, from the worktree now.
    async fn plan(&self, pre: &Pre<'_>) -> Result<Plan, GbError> {
        let at = at_commit(pre.root, &self.sha, &self.path).await?;
        let meta = pre.root.join(&self.path).symlink_metadata().ok();
        if meta.as_ref().is_some_and(|m| m.is_dir()) {
            return Err(GbError::new(
                GbErrorKind::InvalidInput,
                format!("{} is a directory in the working tree", self.path),
            ));
        }
        if at == AtCommit::Absent && meta.is_none() {
            return Err(GbError::new(
                GbErrorKind::InvalidInput,
                format!("{} isn't in the working tree: nothing to delete", self.path),
            ));
        }
        let untracked = untracked_of(pre.root, &self.path)?;
        if !self.confirm && has_changes(pre.api, pre.root, &self.path, !untracked.is_empty()).await? {
            return Err(GbError::new(GbErrorKind::DirtyWorktree, format!("Replace your changes to {}?", self.path))
                .with_detail(ErrorDetail::RestoreOverChanges { path: self.path.as_str().into() }));
        }
        *self.label.lock().map_err(|_| poisoned())? = label_of(&self.path, &self.sha, at);
        *self.at.lock().map_err(|_| poisoned())? = Some(at);
        Ok(Plan { snapshot: Some((vec![self.path.clone()], untracked)), ..Plan::default() })
    }
    async fn run(&self, cx: &mut WriteCx<'_>) -> Result<(), GbError> {
        let snap = cx.snapshot.clone().ok_or_else(|| GbError::other("the restore has no snapshot"))?;
        let at = (*self.at.lock().map_err(|_| poisoned())?).ok_or_else(|| GbError::other("the restore has no plan"))?;
        cx.partial = true;
        match at {
            AtCommit::File => {
                let source = format!("--source={}", self.sha);
                let inv = cx
                    .git(["restore", source.as_str(), "--worktree", "--pathspec-from-file=-", "--pathspec-file-nul"])
                    .env("GIT_LITERAL_PATHSPECS", "1")
                    .stdin(nul_list([&self.path]));
                cx.run_git(inv).await?;
            }
            AtCommit::Absent => {
                // Only what the snapshot holds is deleted.
                let full = cx.root.join(&self.path);
                if snap.paths.contains(&self.path) && full.symlink_metadata().is_ok_and(|m| !m.is_dir()) {
                    std::fs::remove_file(&full)?;
                }
            }
        }
        // The same path; untracked now if it came back where the index has none.
        let untracked = untracked_of(cx.root, &self.path)?;
        cx.after = Some(snapshot::create(&cx.snapshots(), &self.label(), &snap.paths, &untracked).await?);
        cx.touch(ChangeKind::Worktree);
        Ok(())
    }
}

pub(crate) async fn restore_file(
    api: &Api,
    repo: u32,
    worktree: &str,
    sha: String,
    path: String,
    confirm: bool,
) -> Result<WriteResult<()>, GbError> {
    check_relative(&path)?;
    if sha.len() < 40 || gix::ObjectId::from_hex(sha.as_bytes()).is_err() {
        return Err(GbError::new(GbErrorKind::InvalidInput, format!("not an object id: {sha}")));
    }
    let label = format!("restore {path} from {}", short(&sha));
    run_write(
        api,
        repo,
        worktree,
        Expect::default(),
        Restore { sha, path, confirm, label: Mutex::new(label), at: Mutex::new(None) },
    )
    .await
}
#[cfg(test)]
mod tests;
