//! A WIP file's hunks, from git: the hunk and line buttons sit at what gets
//! applied, never at Monaco's own diff. Read-only (`GIT_OPTIONAL_LOCKS=0`).

use crate::blob::{check_relative, safe_join, worktree_id};
use crate::error::{GbError, GbErrorKind, gix_err};
use crate::git::{GitCli, GitInvocation};
use serde::{Deserialize, Serialize};
use std::path::Path;
use ts_rs::TS;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Hunk {
    pub old_start: u32,
    pub old_lines: u32,
    pub new_start: u32,
    pub new_lines: u32,
    /// The old-side numbers of its `-` lines.
    pub del: Vec<u32>,
    /// The new-side numbers of its `+` lines.
    pub add: Vec<u32>,
}

/// The blobs a diff was computed from: HEAD's and the index's ids, and the worktree file's bytes
/// as a blob id (no filters). A stage, unstage or discard whose base no longer matches is `Stale`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", default)]
#[ts(export)]
pub struct WipBase {
    pub head: Option<String>,
    pub index: Option<String>,
    pub worktree: Option<String>,
}

impl WipBase {
    /// The parts a diff of that side depends on: unstaged = index → worktree, staged = HEAD → index.
    pub fn matches(&self, now: &WipBase, staged: bool) -> bool {
        if staged {
            self.head == now.head && self.index == now.index
        } else {
            self.index == now.index && self.worktree == now.worktree
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HunksPayload {
    pub base: WipBase,
    pub hunks: Vec<Hunk>,
    /// git said "Binary files … differ": no hunk or line actions.
    pub binary: bool,
    /// Why this file can't be staged by hunk or line ("Binary file: stage the whole file",
    /// "Resolve the conflict first", …): `hunks` is then empty.
    pub refused: Option<String>,
}

/// Past this many bytes (the worktree file, or git's diff), no hunks: the hunk and line
/// buttons give way to "stage the whole file".
pub(crate) const HUNKS_LIMIT: u64 = 5 * 1024 * 1024;

pub(crate) const TOO_LARGE: &str = "Too large for line staging; stage the whole file";
/// Why an LFS file has no hunk or line staging.
pub(crate) const LFS_WHOLE: &str = "Stored with Git LFS: stage the whole file";

/// The path's current base (gix only). A file gone from the worktree (its folder too) has no
/// worktree id.
pub(crate) fn base_of(root: &Path, path: &str) -> Result<WipBase, GbError> {
    let repo = gix::open(root).map_err(gix_err)?;
    let head = match repo.head_commit() {
        Ok(c) => c
            .tree()
            .ok()
            .and_then(|t| t.lookup_entry_by_path(path).ok().flatten())
            .filter(|e| !e.mode().is_tree())
            .map(|e| e.object_id().to_string()),
        Err(_) => None,
    };
    let index = repo.index_or_empty().map_err(gix_err)?;
    let index =
        index.entry_by_path_and_stage(path.into(), gix::index::entry::Stage::Unconflicted).map(|e| e.id.to_string());
    let file = match safe_join(root, path) {
        Ok(f) => Some(f),
        Err(e) if e.kind == GbErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    let worktree = match file.as_ref().map(|f| (f, std::fs::symlink_metadata(f))) {
        Some((f, Ok(m))) if m.file_type().is_symlink() => {
            std::fs::read_link(f).ok().map(|t| worktree_id(repo.object_hash(), t.as_os_str().as_encoded_bytes()))
        }
        Some((f, Ok(m))) if m.is_file() => Some(worktree_id(repo.object_hash(), &std::fs::read(f)?)),
        _ => None,
    };
    Ok(WipBase { head, index, worktree })
}

/// What the index and HEAD say about a path, before any diff.
struct PathFacts {
    /// In the index at any stage (a conflicted one is tracked too).
    in_index: bool,
    /// In the index, but only at stages 1–3.
    conflicted: bool,
    /// A folder (in HEAD, the index or the worktree), not a submodule.
    folder: bool,
    /// Nothing at this path in HEAD, the index or the worktree.
    missing: bool,
    /// The worktree file's size, when it's a regular file.
    size: Option<u64>,
    /// The worktree's path is a symlink.
    symlink: bool,
}

fn path_facts(root: &Path, path: &str) -> Result<PathFacts, GbError> {
    let repo = gix::open(root).map_err(gix_err)?;
    let head = match repo.head_commit() {
        Ok(c) => c.tree().ok().and_then(|t| t.lookup_entry_by_path(path).ok().flatten()).map(|e| e.mode()),
        Err(_) => None,
    };
    let index = repo.index_or_empty().map_err(gix_err)?;
    let at_path: Vec<_> = index.entry_range(path.into()).map(|r| index.entries()[r].to_vec()).unwrap_or_default();
    let gitlink =
        at_path.iter().any(|e| e.mode == gix::index::entry::Mode::COMMIT) || head.is_some_and(|m| m.is_commit());
    let meta = match safe_join(root, path) {
        Ok(f) => std::fs::symlink_metadata(f).ok(),
        Err(e) if e.kind == GbErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    let folder = !gitlink
        && (head.is_some_and(|m| m.is_tree())
            || (at_path.is_empty() && index.path_is_directory(path.into()))
            || meta.as_ref().is_some_and(|m| m.is_dir()));
    Ok(PathFacts {
        in_index: !at_path.is_empty(),
        conflicted: !at_path.is_empty() && at_path.iter().all(|e| e.stage_raw() != 0),
        folder,
        missing: head.is_none() && at_path.is_empty() && meta.is_none(),
        size: meta.as_ref().filter(|m| m.is_file()).map(|m| m.len()),
        symlink: meta.is_some_and(|m| m.file_type().is_symlink()),
    })
}

/// `git diff` of one path, as the patch builder takes it. Unstaged and not in the index:
/// untracked, so it's diffed against /dev/null (`--no-index` exits 1 on a difference). The
/// prefixes are pinned so a user's `diff.noprefix` or `diff.mnemonicPrefix` can't change the
/// paths `git apply` reads, and `--submodule=short` so a user's `diff.submodule=diff` can't
/// inline a submodule's own files.
async fn diff_text(cli: &GitCli, root: &Path, path: &str, staged: bool, in_index: bool) -> Result<Vec<u8>, GbError> {
    let base = [
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "--no-color",
        "-U3",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "--submodule=short",
    ];
    if !staged && !in_index {
        let inv =
            GitInvocation::new(root, base.iter().copied().chain(["--no-index", "--", "/dev/null", path])).ok_exit(1);
        let out = cli.run(inv).await?;
        // Exit 1 is also how `--no-index` fails ("Could not access …"): no diff, only stderr.
        if let Some(line) =
            out.stdout.is_empty().then(|| out.stderr.lines().map(str::trim).find(|l| !l.is_empty())).flatten()
        {
            return Err(GbError {
                command_id: Some(out.command_id),
                stderr: Some(out.stderr.clone()),
                ..GbError::other(line.trim_start_matches("error: ").to_string())
            });
        }
        return Ok(out.stdout);
    }
    let side: &[&str] = if staged { &["--cached", "--", path] } else { &["--", path] };
    let inv = GitInvocation::new(root, base.iter().chain(side).copied()).env("GIT_LITERAL_PATHSPECS", "1");
    Ok(cli.run(inv).await?.stdout)
}

/// One path's diff, as the patch builder takes it, or why it can't be staged by hunk or line
/// (`Err` inside). A folder or a path that's nowhere is refused outright: a diff of a folder
/// would stage one file's hunk into another.
pub(crate) async fn wip_diff(
    cli: &GitCli,
    root: &Path,
    path: &str,
    staged: bool,
) -> Result<Result<Vec<u8>, String>, GbError> {
    check_relative(path)?;
    let facts = {
        let (root, path) = (root.to_path_buf(), path.to_string());
        crate::api::blocking(move || path_facts(&root, &path)).await?
    };
    if facts.folder {
        return Err(GbError::new(GbErrorKind::InvalidInput, format!("{path} is not a file")));
    }
    if facts.missing {
        return Err(GbError::new(GbErrorKind::NotFound, format!("{path} not found")));
    }
    if facts.conflicted {
        return Ok(Err("Resolve the conflict first".into()));
    }
    // git diffs an LFS file's pointers, not the file the diff view shows.
    if !crate::lfs::tracked(cli, root, &[path.to_string()]).await?.is_empty() {
        return Ok(Err(LFS_WHOLE.into()));
    }
    // `--no-index` follows an untracked symlink to a folder and fails on `<folder>/null`.
    if !staged && !facts.in_index && facts.symlink {
        return Ok(Err(crate::write::patch::SYMLINK.into()));
    }
    if !staged && facts.size.is_some_and(|n| n > HUNKS_LIMIT) {
        return Ok(Err(TOO_LARGE.into()));
    }
    let diff = diff_text(cli, root, path, staged, facts.in_index).await?;
    if diff.len() as u64 > HUNKS_LIMIT {
        return Ok(Err(TOO_LARGE.into()));
    }
    match crate::write::patch::parse(&diff).refusal() {
        Some(why) => Ok(Err(why.into())),
        None => Ok(Ok(diff)),
    }
}

/// The base is read before the diff: a file that changes while git diffs it then fails the
/// write's base check (`Stale`) rather than pass it with hunks the user never saw.
pub async fn wip_hunks(cli: &GitCli, root: &Path, path: &str, staged: bool) -> Result<HunksPayload, GbError> {
    check_relative(path)?;
    let base = base_of(root, path)?;
    let (diff, refused) = match wip_diff(cli, root, path, staged).await? {
        Ok(diff) => (diff, None),
        Err(why) => (Vec::new(), Some(why)),
    };
    let parsed = crate::write::patch::parse(&diff);
    let binary = parsed.binary || refused.as_deref() == Some(crate::write::patch::BINARY);
    Ok(HunksPayload { base, hunks: parsed.hunks.iter().map(|h| h.summary()).collect(), binary, refused })
}

#[cfg(test)]
mod tests;
