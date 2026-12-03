//! Stage or unstage hunks and lines of one file: `git apply --cached --recount`
//! of the patch builder's output, after the base check under the lock.

use crate::api::{Api, blocking};
use crate::error::{GbError, GbErrorKind};
use crate::events::{ChangeKind, OpKind};
use crate::hunks::{WipBase, base_of, wip_diff};
use crate::journal::UndoKind;
use crate::write::patch::{Dir, StageSelection, parse, partial_patch, selected_lines, selection_label};
use crate::write::types::{Expect, WriteResult};
use crate::write::{Staging, WriteClass, WriteCx, WriteIntent, run_write};

/// The path's base now, off the runtime.
pub(crate) async fn base_now(root: &std::path::Path, path: &str) -> Result<WipBase, GbError> {
    let (root, path) = (root.to_path_buf(), path.to_string());
    blocking(move || base_of(&root, &path)).await
}

pub(crate) fn stale(path: &str) -> GbError {
    GbError::stale(format!("{path} changed since it was shown"))
}

fn refused(why: String) -> GbError {
    GbError::new(GbErrorKind::InvalidInput, why)
}

/// The diff the base check passed for, or why it can't be staged by hunk or line. A check on
/// both sides of the diff makes it the one the user's base was shown from.
async fn checked_diff(
    api: &Api,
    root: &std::path::Path,
    path: &str,
    staged: bool,
    base: &WipBase,
) -> Result<Vec<u8>, GbError> {
    if !base.matches(&base_now(root, path).await?, staged) {
        return Err(stale(path));
    }
    let diff = wip_diff(&api.cli, root, path, staged).await?;
    if !base.matches(&base_now(root, path).await?, staged) {
        return Err(stale(path));
    }
    diff.map_err(refused)
}

fn dir(staged: bool) -> Dir {
    if staged { Dir::Reverse } else { Dir::Forward }
}

struct StagePatch {
    path: String,
    staged: bool,
    selection: StageSelection,
    base: WipBase,
    /// "a hunk", "3 lines": counted when the request came in, from the diff the user saw.
    what: String,
}

impl WriteIntent for StagePatch {
    type Outcome = ();
    fn kind(&self) -> OpKind {
        OpKind::Stage
    }
    fn label(&self) -> String {
        format!("{} {} in {}", if self.staged { "unstage" } else { "stage" }, self.what, self.path)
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
        Staging::Step
    }
    async fn run(&self, cx: &mut WriteCx<'_>) -> Result<(), GbError> {
        // Under the lock, the diff again; a base that moved is Stale.
        let diff = checked_diff(cx.api, cx.root, &self.path, self.staged, &self.base).await?;
        let patch = partial_patch(&diff, &self.selection, dir(self.staged)).ok_or_else(|| {
            let parsed = parse(&diff);
            refused(if parsed.mode_only() {
                "Only the file's mode changed: stage the whole file".into()
            } else if parsed.hunks.is_empty() {
                format!("No changes to {} in {}", if self.staged { "unstage" } else { "stage" }, self.path)
            } else {
                "No changed lines are selected".into()
            })
        })?;
        let mut args = vec!["apply", "--cached", "--recount", "--whitespace=nowarn"];
        if self.staged {
            args.push("-R");
        }
        args.push("-");
        let inv = cx.git(args).stdin(patch);
        cx.run_git(inv).await?;
        cx.touch(ChangeKind::Index);
        Ok(())
    }
}

pub(crate) async fn stage_patch(
    api: &Api,
    repo: u32,
    worktree: &str,
    path: String,
    staged: bool,
    selection: StageSelection,
    base: WipBase,
) -> Result<WriteResult<()>, GbError> {
    let h = api.handle(repo)?;
    let root = api.worktree_dir(&h, worktree).await?;
    // Refused (Stale, binary, a folder, …) before the write is queued; `run` checks again.
    let what = selection_label(&checked_diff(api, &root, &path, staged, &base).await?, &selection, dir(staged));
    run_write(api, repo, worktree, Expect::default(), StagePatch { path, staged, selection, base, what }).await
}

/// The line bar's counts: the changed lines a selection stages (or unstages, when
/// `staged`) and the ones a discard takes, each after the no-newline tie in its own direction.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SelectionLines {
    pub apply: u32,
    pub discard: u32,
}

pub(crate) async fn selection_lines(
    cli: &crate::git::GitCli,
    root: &std::path::Path,
    path: &str,
    staged: bool,
    selection: &StageSelection,
) -> Result<SelectionLines, GbError> {
    let diff = wip_diff(cli, root, path, staged).await?.map_err(refused)?;
    Ok(SelectionLines {
        apply: selected_lines(&diff, selection, dir(staged)).1,
        discard: selected_lines(&diff, selection, Dir::Reverse).1,
    })
}

#[cfg(test)]
mod tests;
