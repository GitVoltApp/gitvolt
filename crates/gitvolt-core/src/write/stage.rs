//! Stage and unstage whole files: immediate writes that the staging undo
//! log records. Paths go to git on stdin, NUL-separated and literal, never on argv.

use crate::api::Api;
use crate::error::{GbError, GbErrorKind, gix_err};
use crate::events::{ChangeKind, OpKind};
use crate::journal::UndoKind;
use crate::write::types::{Expect, WriteResult};
use crate::write::{Staging, WriteClass, WriteCx, WriteIntent, run_write};
use std::path::Path;

/// `paths`, NUL-terminated: what `--pathspec-from-file=- --pathspec-file-nul` reads.
pub(crate) fn nul_list<'a>(paths: impl IntoIterator<Item = &'a String>) -> Vec<u8> {
    let mut bytes = Vec::new();
    for p in paths {
        bytes.extend_from_slice(p.as_bytes());
        bytes.push(0);
    }
    bytes
}

/// HEAD has no commit yet: `restore --staged` needs one, so unstaging uses `rm --cached`.
pub(crate) fn unborn(root: &Path) -> Result<bool, GbError> {
    let repo = gix::open(root).map_err(gix_err)?;
    Ok(repo.head().map_err(gix_err)?.is_unborn())
}

/// "a.php" or "3 files", for labels.
pub(crate) fn files_label(paths: &[String]) -> String {
    match paths {
        [one] => one.clone(),
        many => format!("{} files", many.len()),
    }
}

/// git's "pathspec 'x' did not match any files": the list was drawn before the file changed
/// That's `Stale`, which the toast answers with Refresh.
pub(crate) fn stale_paths(paths: &[String]) -> impl Fn(GbError) -> GbError + '_ {
    move |e| {
        let text = e.stderr.as_deref().unwrap_or(&e.message);
        if text.contains("did not match any file") {
            GbError::stale(format!(
                "{} changed since it was shown",
                paths.first().map(String::as_str).unwrap_or("A file")
            ))
        } else {
            e
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Which {
    Stage,
    Unstage,
}

impl Which {
    pub(crate) fn verb(self) -> &'static str {
        match self {
            Which::Stage => "stage",
            Which::Unstage => "unstage",
        }
    }
}

/// Stage or unstage these files (a folder row sends the files under it).
pub(crate) struct StagePaths {
    pub which: Which,
    pub paths: Vec<String>,
    /// A rename's sources: unstaged with it, not counted in the label.
    pub old_paths: Vec<String>,
}

impl WriteIntent for StagePaths {
    type Outcome = ();
    fn kind(&self) -> OpKind {
        OpKind::Stage
    }
    fn label(&self) -> String {
        format!("{} {}", self.which.verb(), files_label(&self.paths))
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
        if self.paths.is_empty() {
            return Err(GbError::new(GbErrorKind::InvalidInput, format!("Nothing to {}", self.which.verb())));
        }
        let all: Vec<String> = self.paths.iter().chain(&self.old_paths).cloned().collect();
        let args: &[&str] = match (self.which, unborn(cx.root)?) {
            (Which::Stage, _) => &["add", "-A", "--pathspec-from-file=-", "--pathspec-file-nul"],
            (Which::Unstage, false) => &["restore", "--staged", "--pathspec-from-file=-", "--pathspec-file-nul"],
            (Which::Unstage, true) => {
                &["rm", "--cached", "-f", "-q", "-r", "--pathspec-from-file=-", "--pathspec-file-nul"]
            }
        };
        let inv = cx.git(args.iter().copied()).env("GIT_LITERAL_PATHSPECS", "1").stdin(nul_list(&all));
        cx.run_git(inv).await.map_err(stale_paths(&self.paths))?;
        cx.touch(ChangeKind::Index);
        Ok(())
    }
}

/// Stage all (`git add -A`) or Unstage all.
pub(crate) struct StageAll {
    pub which: Which,
}

impl WriteIntent for StageAll {
    type Outcome = ();
    fn kind(&self) -> OpKind {
        OpKind::Stage
    }
    fn label(&self) -> String {
        format!("{} all", self.which.verb())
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
        // `:/` is pathspec magic (the whole worktree): no GIT_LITERAL_PATHSPECS here.
        let args: &[&str] = match (self.which, unborn(cx.root)?) {
            (Which::Stage, _) => &["add", "-A"],
            (Which::Unstage, false) => &["restore", "--staged", "--", ":/"],
            (Which::Unstage, true) => {
                let empty =
                    gix::open(cx.root).map_err(gix_err)?.index_or_empty().map_err(gix_err)?.entries().is_empty();
                if empty {
                    return Ok(());
                }
                &["rm", "--cached", "-f", "-q", "-r", "--", ":/"]
            }
        };
        let inv = cx.git(args.iter().copied());
        cx.run_git(inv).await?;
        cx.touch(ChangeKind::Index);
        Ok(())
    }
}

pub(crate) async fn stage_paths(
    api: &Api,
    repo: u32,
    worktree: &str,
    which: Which,
    paths: Vec<String>,
    old_paths: Vec<String>,
) -> Result<WriteResult<()>, GbError> {
    run_write(api, repo, worktree, Expect::default(), StagePaths { which, paths, old_paths }).await
}

pub(crate) async fn stage_all(api: &Api, repo: u32, worktree: &str, which: Which) -> Result<WriteResult<()>, GbError> {
    run_write(api, repo, worktree, Expect::default(), StageAll { which }).await
}

#[cfg(test)]
mod tests;
