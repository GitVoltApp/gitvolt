//! Conflict prediction: each planned row, in replay order, is merged onto the
//! previous simulated result with `git merge-tree --write-tree --merge-base=<parent>`. Nothing
//! touches the working tree, the index or the refs. The trees and step commits go to a throwaway
//! object directory with the repository's objects as its alternate, so the repository's own
//! store is never written either. It's only a hint: a real conflict always pauses.

use super::types::{RebaseRow, RebaseRowAction};
use crate::api::{Api, blocking};
use crate::error::{GbError, GbErrorKind, gix_err};
use crate::git::GitInvocation;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use ts_rs::TS;

/// Off above this many rows.
pub const LIMIT: usize = 300;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RowPrediction {
    pub oid: String,
    /// The paths that would conflict; empty: it applies cleanly.
    pub conflicts: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Prediction {
    /// Each row that isn't dropped, in replay order (oldest first).
    pub rows: Vec<RowPrediction>,
    /// Why there's no prediction ("Prediction is off for ranges over 300 commits", "Couldn't
    /// predict conflicts", "Superseded"); `None` when `rows` is one.
    pub off: Option<String>,
}

fn off(why: &str) -> Prediction {
    Prediction { rows: Vec::new(), off: Some(why.to_string()) }
}

/// The newest prediction asked for, per worktree: an older one still running stops at its next row.
static LATEST: LazyLock<Mutex<HashMap<String, u64>>> = LazyLock::new(Default::default);

fn begin(key: &str) -> u64 {
    let mut m = LATEST.lock().expect("prediction generations");
    let n = m.get(key).copied().unwrap_or(0) + 1;
    m.insert(key.to_string(), n);
    n
}

fn current(key: &str, n: u64) -> bool {
    LATEST.lock().expect("prediction generations").get(key) == Some(&n)
}

/// The scratch dirs' name prefix, under `<data>/tmp`.
const PREFIX: &str = "predict-";

/// A scratch dir older than this is a leftover (a crash, a killed process): no prediction runs
/// that long, so the next prediction removes it.
const STALE: std::time::Duration = std::time::Duration::from_secs(3600);

/// The scratch dir, removed on every exit path, a dropped future included.
pub(crate) struct Scratch(PathBuf);

impl Scratch {
    /// A new one under `<data>/tmp` (stale ones swept first), with its empty object directory:
    /// a quarantine for git's writes ([`Scratch::objects`], the repository's store its alternate).
    pub(crate) fn new(api: &Api) -> Result<Scratch, GbError> {
        let tmp = api.tmp_dir()?;
        sweep(&tmp);
        let scratch = Scratch(tmp.join(format!("{PREFIX}{}", crate::random::random_hex(8))));
        let objects = scratch.objects();
        std::fs::create_dir_all(&objects)
            .map_err(|e| GbError::new(GbErrorKind::Io, format!("{}: {e}", objects.display())))?;
        Ok(scratch)
    }

    pub(crate) fn objects(&self) -> PathBuf {
        self.0.join("objects")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        remove(&self.0);
    }
}

fn remove(dir: &Path) {
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            tracing::warn!(target: "gitvolt_core::write", "couldn't remove the prediction's scratch dir {}: {e}", dir.display());
        }
        _ => {}
    }
}

/// Removes the stale scratch dirs left in `tmp`. A recent one may belong to a prediction still
/// running (another worktree's, another instance's), so it stays.
fn sweep(tmp: &Path) {
    let Ok(entries) = std::fs::read_dir(tmp) else { return };
    for e in entries.flatten() {
        let old =
            e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age > STALE);
        if old && e.file_name().to_string_lossy().starts_with(PREFIX) {
            remove(&e.path());
        }
    }
}

pub(crate) async fn predict(
    api: &Api,
    repo: u32,
    worktree: &str,
    base: &str,
    rows: Vec<RebaseRow>,
) -> Result<Prediction, GbError> {
    let h = api.handle(repo)?;
    let root = api.worktree_dir(&h, worktree).await?;
    if rows.len() > LIMIT {
        return Ok(off("Prediction is off for ranges over 300 commits"));
    }
    let key = format!("{repo}:{}", root.display());
    let generation = begin(&key);
    let tmp = api.tmp_dir()?;
    sweep(&tmp);
    let scratch = Scratch(tmp.join(format!("{PREFIX}{}", crate::random::random_hex(8))));
    let res = simulate(api, &root, base, &rows, &scratch.0, || current(&key, generation)).await;
    drop(scratch);
    match res {
        Ok(Some(rows)) => Ok(Prediction { rows, off: None }),
        Ok(None) => Ok(off("Superseded")),
        Err(e) => {
            tracing::warn!(target: "gitvolt_core::write", "conflict prediction failed: {e}");
            Ok(off("Couldn't predict conflicts"))
        }
    }
}

async fn simulate(
    api: &Api,
    root: &Path,
    base: &str,
    rows: &[RebaseRow],
    scratch: &Path,
    live: impl Fn() -> bool,
) -> Result<Option<Vec<RowPrediction>>, GbError> {
    let objects = scratch.join("objects");
    std::fs::create_dir_all(&objects)
        .map_err(|e| GbError::new(GbErrorKind::Io, format!("{}: {e}", objects.display())))?;
    // Replay order, drops left out: what git would apply, one after the other.
    let replay: Vec<String> =
        rows.iter().rev().filter(|r| r.action != RebaseRowAction::Drop).map(|r| r.oid.clone()).collect();
    let (r, b) = (root.to_path_buf(), base.to_string());
    // gix: the base's commit, each row's first parent, the repository's object directory.
    let (start, steps, store): (String, Vec<(String, Option<String>)>, PathBuf) = blocking(move || {
        let repo = gix::open(&r).map_err(gix_err)?;
        let start = repo
            .rev_parse_single(format!("{b}^{{commit}}").as_str())
            .map_err(|e| GbError::new(GbErrorKind::NotFound, format!("{b}: {e}")))?
            .detach()
            .to_string();
        let steps = replay
            .into_iter()
            .map(|o| {
                let id = gix::ObjectId::from_hex(o.as_bytes()).map_err(gix_err)?;
                let parent = repo.find_commit(id).map_err(gix_err)?.parent_ids().next().map(|p| p.to_string());
                Ok((o, parent))
            })
            .collect::<Result<Vec<_>, GbError>>()?;
        Ok((start, steps, repo.common_dir().join("objects")))
    })
    .await?;
    let env = |inv: GitInvocation| {
        inv.env("GIT_OBJECT_DIRECTORY", &objects)
            .env("GIT_ALTERNATE_OBJECT_DIRECTORIES", &store)
            .env("GIT_AUTHOR_NAME", "GitVolt")
            .env("GIT_AUTHOR_EMAIL", "gitvolt@localhost")
            .env("GIT_AUTHOR_DATE", "@0 +0000")
            .env("GIT_COMMITTER_NAME", "GitVolt")
            .env("GIT_COMMITTER_EMAIL", "gitvolt@localhost")
            .env("GIT_COMMITTER_DATE", "@0 +0000")
    };
    let mut at = start;
    let mut out = Vec::with_capacity(steps.len());
    for (oid, parent) in steps {
        if !live() {
            return Ok(None);
        }
        let Some(parent) = parent else {
            // A root commit: never a row of a plan (the base is a commit's parent), and there's
            // no merge base to replay it with.
            return Err(GbError::other(format!("{oid} is a root commit")));
        };
        if parent == at {
            // git fast-forwards it: nothing to merge.
            at = oid.clone();
            out.push(RowPrediction { oid, conflicts: Vec::new() });
            continue;
        }
        let merge_base = format!("--merge-base={parent}");
        let inv = env(GitInvocation::new(
            root,
            [
                "merge-tree",
                "--write-tree",
                "-z",
                "--name-only",
                "--no-messages",
                merge_base.as_str(),
                at.as_str(),
                oid.as_str(),
            ],
        )
        .ok_exit(1));
        let res = api.cli.run(inv).await?;
        let mut fields =
            res.stdout.split(|b| *b == 0).filter(|f| !f.is_empty()).map(|f| String::from_utf8_lossy(f).into_owned());
        let tree = fields.next().ok_or_else(|| GbError::other("merge-tree printed no tree"))?;
        let mut conflicts: Vec<String> = fields.collect();
        conflicts.sort();
        conflicts.dedup();
        if conflicts.is_empty() {
            // `--no-gpg-sign`: a `commit.gpgSign` config would otherwise sign each step commit.
            let c = api
                .cli
                .run(env(GitInvocation::new(
                    root,
                    ["commit-tree", "--no-gpg-sign", tree.as_str(), "-p", at.as_str(), "-m", "gitvolt prediction"],
                )))
                .await?;
            at = String::from_utf8_lossy(&c.stdout).trim().to_string();
        }
        // A conflicting row: the rows after it continue from its "ours" side (`at` stays).
        out.push(RowPrediction { oid, conflicts });
    }
    Ok(Some(out))
}

#[cfg(test)]
mod tests;
