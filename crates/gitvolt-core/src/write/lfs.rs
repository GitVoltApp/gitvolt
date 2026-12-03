//! Git LFS writes (`lfs.rs` has the reads): Fetch and Pull for the repository, one file's
//! Download from the diff, and Track / Stop tracking a `*.<ext>` pattern. Each runs `git lfs`
//! through `run_write`, so it queues, shows in Activity and is refused where other writes are.
//! The transfers are network commands (askpass, progress, Cancel) and aren't journaled: they
//! only add objects to the LFS store, and a checkout only swaps pointer files for the files they
//! stand for. Track and Stop tracking edit `.gitattributes`, journaled with before and after
//! snapshots of it, as a restore is.

use crate::api::Api;
use crate::error::{GbError, GbErrorKind, gix_err};
use crate::events::{ChangeKind, OpKind};
use crate::journal::{UndoKind, snapshot};
use crate::write::restore::untracked_of;
use crate::write::types::{Expect, WriteResult};
use crate::write::{NetCx, Plan, Pre, Staging, WriteClass, WriteCx, WriteIntent, run_write};
use serde::Serialize;
use std::path::Path;
use ts_rs::TS;

/// git-lfs prints its progress only to a terminal unless this is set.
const FORCE_PROGRESS: (&str, &str) = ("GIT_LFS_FORCE_PROGRESS", "1");

#[derive(Debug, Clone, PartialEq, Eq)]
enum Transfer {
    /// `git lfs fetch`: the objects HEAD's files need, into the store.
    Fetch,
    /// `git lfs fetch`, then `git lfs checkout`: the working tree's pointer files become files.
    Pull,
    /// One file's objects at `refs` (commits; none: HEAD), then its checkout if the working tree
    /// has it as a pointer. `oids`: the objects the diff is missing, checked afterwards.
    Download { path: String, refs: Vec<String>, oids: Vec<String> },
}

/// A transfer's answer: of the objects a Download asked for, those still not in the store (the
/// remote didn't have them at those commits; empty for Fetch and Pull); and `not_set_up`: a
/// checkout was due, but git-lfs isn't set up in the repository (no `filter.lfs.*`: `git lfs
/// install` wasn't run), so it was skipped (git-lfs would only say so and exit 0).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct LfsTransferOutcome {
    pub missing: Vec<String>,
    pub not_set_up: bool,
}

struct LfsTransfer {
    what: Transfer,
}

impl LfsTransfer {
    /// `git lfs fetch`'s arguments: a Download's include and, with refs, the remote to fetch them
    /// from (git-lfs takes refs only after a remote).
    fn fetch_args(&self, root: &Path) -> Result<Vec<String>, GbError> {
        let mut args = vec!["lfs".to_string(), "fetch".into()];
        if let Transfer::Download { path, refs, .. } = &self.what {
            args.extend(["--include".into(), crate::lfs::include_pattern(path)?]);
            if !refs.is_empty() {
                let repo = gix::open(root).map_err(gix_err)?;
                let remote = crate::lfs::default_remote(&repo)
                    .ok_or_else(|| GbError::new(GbErrorKind::NotFound, "There's no remote to download it from"))?;
                args.push(remote);
                args.extend(refs.iter().cloned());
            }
        }
        Ok(args)
    }
}

impl WriteIntent for LfsTransfer {
    type Outcome = LfsTransferOutcome;
    fn kind(&self) -> OpKind {
        OpKind::Lfs
    }
    fn label(&self) -> String {
        match &self.what {
            Transfer::Fetch => "LFS fetch".into(),
            Transfer::Pull => "LFS pull".into(),
            Transfer::Download { path, .. } => format!("download {path} from LFS"),
        }
    }
    fn undo(&self) -> Option<UndoKind> {
        None
    }
    /// Network and checkout: no timeout, cancellable.
    fn runs_hooks(&self) -> bool {
        true
    }
    fn traces_hooks(&self) -> bool {
        false
    }
    /// A fetch only fills the store.
    fn allowed_in_progress(&self) -> bool {
        self.what == Transfer::Fetch
    }
    fn staging(&self) -> Staging {
        Staging::Keep
    }
    /// The download, holding only the queue slot, as pull's fetch.
    async fn transfer_first(&self, net: &mut NetCx<'_>) -> Result<(), GbError> {
        let args = self.fetch_args(net.root)?;
        let (tx, progress) = crate::netops::forward_progress_to(net.api.bus.clone(), net.op.id, Some(net.output()));
        let inv = net.git(args).env(FORCE_PROGRESS.0, FORCE_PROGRESS.1).stream_stderr(tx).stream_stdout_too();
        let res = net.api.cli.run(inv).await;
        let _ = progress.await;
        res.map(|_| ()).map_err(|e| crate::netops::user_cancelled(e, net.op))
    }
    async fn run(&self, cx: &mut WriteCx<'_>) -> Result<LfsTransferOutcome, GbError> {
        let checkout: Option<Vec<String>> = match &self.what {
            Transfer::Fetch => None,
            Transfer::Pull => Some(Vec::new()),
            // Only a working-tree file that's still a pointer is checked out, and only it.
            Transfer::Download { path, .. } => {
                let file = crate::blob::safe_join(cx.root, path).ok();
                let pointer = file
                    .and_then(|f| crate::blob::read_bounded(&f, crate::lfs::POINTER_MAX - 1).ok().flatten())
                    .is_some_and(|b| crate::lfs::parse_pointer(&b).is_some());
                if pointer { Some(vec!["--".to_string(), crate::lfs::include_pattern(path)?]) } else { None }
            }
        };
        let not_set_up = checkout.is_some() && !crate::lfs::filter_configured(&gix::open(cx.root).map_err(gix_err)?);
        if let Some(patterns) = checkout.filter(|_| !not_set_up) {
            cx.partial = true;
            let inv = cx
                .git(["lfs".to_string(), "checkout".into()].into_iter().chain(patterns))
                .env(FORCE_PROGRESS.0, FORCE_PROGRESS.1)
                .stream_stdout_too();
            cx.run_git(inv).await?;
            cx.touch(ChangeKind::Worktree);
        }
        let missing = match &self.what {
            Transfer::Download { oids, .. } => {
                let repo = gix::open(cx.root).map_err(gix_err)?;
                let storage = crate::lfs::storage_dir(&repo);
                oids.iter()
                    .filter(|o| crate::lfs::stored(&crate::lfs::object_path(&storage, o)).is_none())
                    .cloned()
                    .collect()
            }
            _ => Vec::new(),
        };
        Ok(LfsTransferOutcome { missing, not_set_up })
    }
}

/// Full lowercase hex of the given kind's length, or `InvalidInput`.
fn check_hex(s: &str, len: usize, what: &str) -> Result<(), GbError> {
    let ok = s.len() == len && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if ok { Ok(()) } else { Err(GbError::new(GbErrorKind::InvalidInput, format!("not {what}: {s:?}"))) }
}

pub(crate) async fn lfs_fetch(
    api: &Api,
    repo: u32,
    worktree: &str,
) -> Result<WriteResult<LfsTransferOutcome>, GbError> {
    run_write(api, repo, worktree, Expect::default(), LfsTransfer { what: Transfer::Fetch }).await
}

pub(crate) async fn lfs_pull(api: &Api, repo: u32, worktree: &str) -> Result<WriteResult<LfsTransferOutcome>, GbError> {
    run_write(api, repo, worktree, Expect::default(), LfsTransfer { what: Transfer::Pull }).await
}

pub(crate) async fn lfs_download(
    api: &Api,
    repo: u32,
    worktree: &str,
    path: String,
    refs: Vec<String>,
    oids: Vec<String>,
) -> Result<WriteResult<LfsTransferOutcome>, GbError> {
    crate::blob::check_relative(&path)?;
    crate::lfs::include_pattern(&path)?;
    for r in &refs {
        check_hex(r, 40, "a commit id").or_else(|_| check_hex(r, 64, "a commit id"))?;
    }
    for o in &oids {
        check_hex(o, 64, "an LFS object id")?;
    }
    run_write(api, repo, worktree, Expect::default(), LfsTransfer { what: Transfer::Download { path, refs, oids } })
        .await
}

/// Track (`git lfs track`) or stop tracking (`git lfs untrack`) `*.<ext>`: an edit of the
/// working tree's `.gitattributes`, which then shows as a change to commit.
struct LfsTrack {
    pattern: String,
    untrack: bool,
}

const ATTRIBUTES: &str = ".gitattributes";

impl WriteIntent for LfsTrack {
    type Outcome = ();
    fn kind(&self) -> OpKind {
        OpKind::Lfs
    }
    fn label(&self) -> String {
        if self.untrack {
            format!("stop tracking {} with LFS", self.pattern)
        } else {
            format!("track {} with LFS", self.pattern)
        }
    }
    fn class(&self) -> WriteClass {
        WriteClass::Immediate
    }
    fn undo(&self) -> Option<UndoKind> {
        Some(UndoKind::Restore)
    }
    /// The index is never written.
    fn staging(&self) -> Staging {
        Staging::Keep
    }
    async fn plan(&self, pre: &Pre<'_>) -> Result<Plan, GbError> {
        Ok(Plan {
            snapshot: Some((vec![ATTRIBUTES.to_string()], untracked_of(pre.root, ATTRIBUTES)?)),
            ..Plan::default()
        })
    }
    async fn run(&self, cx: &mut WriteCx<'_>) -> Result<(), GbError> {
        let snap = cx.snapshot.clone().ok_or_else(|| GbError::other("the LFS track has no snapshot"))?;
        let file = cx.root.join(ATTRIBUTES);
        let before = std::fs::read(&file).ok();
        cx.partial = true;
        let verb = if self.untrack { "untrack" } else { "track" };
        let inv = cx.git(["lfs", verb, self.pattern.as_str()]);
        cx.run_git(inv).await?;
        if std::fs::read(&file).ok() == before {
            cx.partial = false;
            let message = if self.untrack {
                format!("No .gitattributes line tracks {} with LFS", self.pattern)
            } else {
                format!("{} is already tracked with LFS", self.pattern)
            };
            return Err(GbError::new(GbErrorKind::InvalidInput, message));
        }
        cx.after = Some(
            snapshot::create(&cx.snapshots(), &self.label(), &snap.paths, &untracked_of(cx.root, ATTRIBUTES)?).await?,
        );
        cx.touch(ChangeKind::Worktree);
        Ok(())
    }
}

pub(crate) async fn lfs_track(
    api: &Api,
    repo: u32,
    worktree: &str,
    pattern: String,
    untrack: bool,
) -> Result<WriteResult<()>, GbError> {
    crate::lfs::check_pattern(&pattern)?;
    run_write(api, repo, worktree, Expect::default(), LfsTrack { pattern, untrack }).await
}

#[cfg(all(test, unix))]
mod tests;
