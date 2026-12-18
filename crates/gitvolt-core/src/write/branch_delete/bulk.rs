//! Delete several branches at once (the sidebar's selection, or a folder): the plan the dialog lists, then one write.
//! - Plan: each local branch deletable, unmerged (commits not in its upstream, else HEAD) or skipped with why
//!   (checked out here or in another worktree, a default branch, gone); each remote branch deletable or skipped.
//! - Write: the remote branches first, one `git push <remote> --force-with-lease=… --delete a b c` per remote,
//!   outside the write lock (a Barrier: not undoable); then each local branch's CAS and `branch.<name>` section,
//!   one journal entry undoing them all. One branch's failure doesn't stop the rest: each says how it ended.

use super::{RemoteBranchRef, delete_local_branch};
use crate::api::{Api, blocking};
use crate::error::{GbError, GbErrorKind, gix_err, short_ref};
use crate::events::{ChangeKind, OpKind};
use crate::git::{GitCli, GitInvocation};
use crate::journal::UndoKind;
use crate::write::precheck::{commits_not_in, display_worktree};
use crate::write::refs::read_ref;
use crate::write::{Plan, Pre, WriteCx, WriteIntent};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::OnceLock;
use ts_rs::TS;

/// A remote branch to look at: `origin` and `feature/x`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RemoteBranchName {
    pub remote: String,
    pub branch: String,
}

/// A local branch to delete, at the tip the dialog showed.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct LocalBranchRef {
    pub branch: String,
    pub oid: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(tag = "status", rename_all = "camelCase", rename_all_fields = "camelCase")]
#[ts(export)]
pub enum DeleteCheck {
    Ok,
    /// `commits` that aren't in `into`: deleted only when the dialog's box says so.
    Unmerged {
        into: String,
        commits: u32,
    },
    /// Never deleted from here: "checked out", "checked out in ../shop-x", "default branch", "not found".
    Skipped {
        why: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PlannedLocal {
    pub branch: String,
    /// Its tip now; none when it's gone.
    pub oid: Option<String>,
    pub check: DeleteCheck,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PlannedRemote {
    pub remote: String,
    pub branch: String,
    /// The remote-tracking oid now, the push's lease; none when it's gone.
    pub lease: Option<String>,
    pub check: DeleteCheck,
}

/// What a bulk delete would do, for its dialog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct BulkDeletePlan {
    pub locals: Vec<PlannedLocal>,
    pub remotes: Vec<PlannedRemote>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum BulkStatus {
    Deleted,
    Skipped,
    Failed,
}

/// How one branch's delete ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct BulkDeleteResult {
    pub branch: String,
    /// Its remote, for a remote branch.
    pub remote: Option<String>,
    pub status: BulkStatus,
    /// Why it was skipped or failed (git's message for a failure).
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct BulkDeleteOutcome {
    pub results: Vec<BulkDeleteResult>,
}

/// The trunk names, never deleted in bulk, with or without a remote that says so.
const TRUNKS: [&str; 3] = ["main", "master", "trunk"];

/// `branch` is a default branch: a trunk name, or what a remote's `HEAD` names (`remote`'s, for a remote branch;
/// any remote's, for a local one).
fn is_default(repo: &gix::Repository, remote: Option<&str>, branch: &str) -> bool {
    if TRUNKS.contains(&branch) {
        return true;
    }
    let names: Vec<String> = match remote {
        Some(r) => vec![r.to_string()],
        None => repo.remote_names().iter().map(|n| n.to_string()).collect(),
    };
    names.iter().any(|r| crate::write::rewrites::is_default_branch(repo, r, branch))
}

/// HEAD as the unmerged line names it: its branch, else its short oid.
fn head_shown(repo: &gix::Repository) -> String {
    let head = crate::write::head_state(repo).ok();
    head.as_ref()
        .and_then(|h| h.branch.clone().or_else(|| h.oid.as_ref().map(|o| o.chars().take(7).collect())))
        .unwrap_or_else(|| "HEAD".to_string())
}

/// Each local branch's upstream (`refs/remotes/origin/x`), from one `for-each-ref`.
async fn upstreams(cli: &GitCli, root: &Path) -> Result<HashMap<String, String>, GbError> {
    let out = cli
        .run(GitInvocation::new(root, ["for-each-ref", "--format=%(refname:lstrip=2)%00%(upstream)", "refs/heads/"]))
        .await?;
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.split_once('\0'))
        .filter(|(_, up)| !up.is_empty())
        .map(|(b, up)| (b.to_string(), up.to_string()))
        .collect())
}

/// Each local branch's check, its tip now with it. Merged means into its upstream, unless that upstream is
/// being deleted too, else into HEAD (as a single delete).
async fn check_locals(
    cli: &GitCli,
    root: &Path,
    fallback_main: &Path,
    names: &[String],
    remotes: &[(String, String)],
) -> Result<Vec<(String, Option<String>, DeleteCheck)>, GbError> {
    let worktrees = crate::worktree::list_worktrees(root).await?;
    let here = crate::platform::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let main = worktrees.iter().find(|m| m.is_main).map_or_else(|| fallback_main.to_path_buf(), |m| m.path.clone());
    let ups = upstreams(cli, root).await?;
    let (r, list) = (root.to_path_buf(), names.to_vec());
    let (tips, defaults, head) = blocking(move || {
        let repo = gix::open(&r).map_err(gix_err)?;
        let tips: Vec<Option<String>> =
            list.iter().map(|b| read_ref(&repo, &format!("refs/heads/{b}"))).collect::<Result<_, _>>()?;
        let defaults: Vec<bool> = list.iter().map(|b| is_default(&repo, None, b)).collect();
        Ok((tips, defaults, head_shown(&repo)))
    })
    .await?;
    let gone: HashSet<String> = remotes.iter().map(|(r, b)| format!("refs/remotes/{r}/{b}")).collect();
    let mut out = Vec::with_capacity(names.len());
    for ((name, tip), default) in names.iter().zip(tips).zip(defaults) {
        let full = format!("refs/heads/{name}");
        let skip = |why: &str| DeleteCheck::Skipped { why: why.to_string() };
        let check = if tip.is_none() {
            skip("not found")
        } else if let Some(w) = worktrees.iter().find(|w| w.branch.as_deref() == Some(full.as_str())) {
            if crate::platform::fs::canonicalize(&w.path).unwrap_or_else(|_| w.path.clone()) == here {
                skip("checked out")
            } else {
                skip(&format!("checked out in {}", display_worktree(&main, &w.path)))
            }
        } else if default {
            skip("default branch")
        } else {
            let up = ups.get(name).filter(|u| !gone.contains(*u));
            let into = up.cloned().unwrap_or_else(|| "HEAD".to_string());
            match commits_not_in(cli, root, &full, &into).await? {
                0 => DeleteCheck::Ok,
                commits => DeleteCheck::Unmerged {
                    into: up.map_or_else(|| head.clone(), |u| short_ref(u).to_string()),
                    commits,
                },
            }
        };
        out.push((name.clone(), tip, check));
    }
    Ok(out)
}

/// The dialog's plan: nothing is changed.
pub(crate) async fn plan(
    api: &Api,
    repo: u32,
    worktree: &str,
    locals: Vec<String>,
    remotes: Vec<RemoteBranchName>,
) -> Result<BulkDeletePlan, GbError> {
    let h = api.handle(repo)?;
    let root = api.worktree_dir(&h, worktree).await?;
    let pairs: Vec<(String, String)> = remotes.iter().map(|r| (r.remote.clone(), r.branch.clone())).collect();
    let locals = check_locals(&api.cli, &root, &h.workdir, &locals, &pairs)
        .await?
        .into_iter()
        .map(|(branch, oid, check)| PlannedLocal { branch, oid, check })
        .collect();
    let r = root.clone();
    let remotes = blocking(move || {
        let repo = gix::open(&r).map_err(gix_err)?;
        remotes
            .into_iter()
            .map(|x| {
                let lease = read_ref(&repo, &format!("refs/remotes/{}/{}", x.remote, x.branch))?;
                let check = if lease.is_none() {
                    DeleteCheck::Skipped { why: "not found".into() }
                } else if is_default(&repo, Some(&x.remote), &x.branch) {
                    DeleteCheck::Skipped { why: "default branch".into() }
                } else {
                    DeleteCheck::Ok
                };
                Ok(PlannedRemote { remote: x.remote, branch: x.branch, lease, check })
            })
            .collect::<Result<Vec<_>, GbError>>()
    })
    .await?;
    Ok(BulkDeletePlan { locals, remotes })
}

pub(crate) struct DeleteBranches {
    pub locals: Vec<LocalBranchRef>,
    pub remotes: Vec<RemoteBranchRef>,
    /// The dialog's "Also delete N unmerged branches": without it, one found unmerged now is skipped.
    pub unmerged: bool,
    /// Set by `plan`: the local branches left out, and why.
    skipped: OnceLock<HashMap<String, String>>,
}

impl DeleteBranches {
    pub(crate) fn new(locals: Vec<LocalBranchRef>, remotes: Vec<RemoteBranchRef>, unmerged: bool) -> Self {
        Self { locals, remotes, unmerged, skipped: OnceLock::new() }
    }
}

fn branches_word(n: usize) -> String {
    format!("{n} {}", if n == 1 { "branch" } else { "branches" })
}

fn remote_word(n: usize) -> String {
    format!("{n} remote {}", if n == 1 { "branch" } else { "branches" })
}

/// What a failed push said about `branch`: the reason in its ` ! [remote rejected] x (reason)` line.
fn push_reason(stderr: &str, branch: &str) -> Option<String> {
    stderr.lines().find_map(|l| {
        let rest = l.trim_start().strip_prefix('!')?.trim_start();
        let (_, after) = rest.split_once("] ")?;
        let after = after.trim_start();
        let tail = after.strip_prefix(branch)?;
        if !(tail.is_empty() || tail.starts_with(' ')) {
            return None;
        }
        let reason = tail.trim().trim_start_matches('(').trim_end_matches(')').trim();
        Some(if reason == "stale info" {
            "it changed on the server. Fetch, then try again.".to_string()
        } else if reason.is_empty() {
            "rejected".to_string()
        } else {
            reason.to_string()
        })
    })
}

impl WriteIntent for DeleteBranches {
    type Outcome = BulkDeleteOutcome;
    fn touches_worktree(&self) -> bool {
        false
    }
    fn kind(&self) -> OpKind {
        if self.locals.is_empty() { OpKind::Push } else { OpKind::Branch }
    }
    fn label(&self) -> String {
        match (self.locals.len(), self.remotes.len()) {
            (l, 0) => format!("delete {}", branches_word(l)),
            (0, r) => format!("delete {}", remote_word(r)),
            (l, r) => format!("delete {} and {}", branches_word(l), remote_word(r)),
        }
    }
    /// Remote-only: a push, a Barrier. Otherwise the local deletes' MoveRefs (the pushes put their Barrier below).
    fn undo(&self) -> Option<UndoKind> {
        Some(if self.locals.is_empty() { UndoKind::Barrier } else { UndoKind::MoveRefs })
    }
    fn runs_hooks(&self) -> bool {
        !self.remotes.is_empty()
    }
    fn refs(&self) -> Vec<String> {
        self.locals.iter().map(|l| format!("refs/heads/{}", l.branch)).collect()
    }
    async fn plan(&self, pre: &Pre<'_>) -> Result<Plan, GbError> {
        if self.locals.is_empty() && self.remotes.is_empty() {
            return Err(GbError::new(GbErrorKind::InvalidInput, "Nothing to delete"));
        }
        let names: Vec<String> = self.locals.iter().map(|l| l.branch.clone()).collect();
        let pairs: Vec<(String, String)> = self.remotes.iter().map(|r| (r.remote.clone(), r.branch.clone())).collect();
        let checks = check_locals(&pre.api.cli, pre.root, &pre.h.workdir, &names, &pairs).await?;
        let mut skipped = HashMap::new();
        for (name, _, check) in checks {
            match check {
                DeleteCheck::Skipped { why } => {
                    skipped.insert(name, why);
                }
                DeleteCheck::Unmerged { into, commits } if !self.unmerged => {
                    let word = if commits == 1 { "commit" } else { "commits" };
                    skipped.insert(name, format!("not merged: {commits} {word} not in {into}"));
                }
                _ => {}
            }
        }
        let _ = self.skipped.set(skipped);
        Ok(Plan::default())
    }
    async fn run(&self, cx: &mut WriteCx<'_>) -> Result<BulkDeleteOutcome, GbError> {
        let mut results = Vec::new();
        let mut pushed = 0usize;
        // One push per remote, in the order they came.
        let mut by_remote: BTreeMap<usize, (&str, Vec<&RemoteBranchRef>)> = BTreeMap::new();
        let mut seen: HashMap<&str, usize> = HashMap::new();
        for r in &self.remotes {
            let at = *seen.entry(r.remote.as_str()).or_insert(by_remote.len());
            by_remote.entry(at).or_insert((r.remote.as_str(), Vec::new())).1.push(r);
        }
        for (remote, branches) in by_remote.into_values() {
            let defaults: Vec<bool> = {
                let repo = gix::open(cx.root).map_err(gix_err)?;
                branches.iter().map(|b| is_default(&repo, Some(remote), &b.branch)).collect()
            };
            let mut go = Vec::new();
            for (b, default) in branches.into_iter().zip(defaults) {
                if default {
                    results.push(BulkDeleteResult {
                        branch: b.branch.clone(),
                        remote: Some(remote.to_string()),
                        status: BulkStatus::Skipped,
                        message: Some("default branch".into()),
                    });
                } else {
                    go.push(b);
                }
            }
            if go.is_empty() {
                continue;
            }
            let mut args: Vec<String> = vec!["push".into(), "--progress".into()];
            args.extend(go.iter().map(|b| format!("--force-with-lease=refs/heads/{}:{}", b.branch, b.lease)));
            args.push(remote.to_string());
            args.push("--delete".into());
            args.extend(go.iter().map(|b| format!("refs/heads/{}", b.branch)));
            cx.note_remote(remote, gix::remote::Direction::Push);
            let inv = cx.net_git(args);
            let res = cx.network(inv).await;
            cx.touch(ChangeKind::Refs);
            let repo = gix::open(cx.root).map_err(gix_err)?;
            for b in go {
                let gone = read_ref(&repo, &format!("refs/remotes/{remote}/{}", b.branch))?.is_none();
                let (status, message) = match &res {
                    Ok(_) => (BulkStatus::Deleted, None),
                    Err(_) if gone => (BulkStatus::Deleted, None),
                    Err(e) => (
                        BulkStatus::Failed,
                        Some(
                            push_reason(e.stderr.as_deref().unwrap_or_default(), &b.branch)
                                .unwrap_or_else(|| e.message.clone()),
                        ),
                    ),
                };
                if status == BulkStatus::Deleted {
                    pushed += 1;
                }
                results.push(BulkDeleteResult {
                    branch: b.branch.clone(),
                    remote: Some(remote.to_string()),
                    status,
                    message,
                });
            }
        }
        if pushed > 0 && !self.locals.is_empty() {
            let shown = remote_word(pushed);
            cx.barrier_below(&format!("delete {shown}"), OpKind::Push)?;
            cx.set_note(format!("{shown} {} deleted", if pushed == 1 { "stays" } else { "stay" }))?;
        }
        let skipped = self.skipped.get().cloned().unwrap_or_default();
        for l in &self.locals {
            let result = |status, message| BulkDeleteResult { branch: l.branch.clone(), remote: None, status, message };
            if let Some(why) = skipped.get(&l.branch) {
                results.push(result(BulkStatus::Skipped, Some(why.clone())));
                continue;
            }
            match delete_local_branch(cx, &l.branch, Some(l.oid.clone())).await {
                Ok(changes) => {
                    cx.record_config(changes)?;
                    results.push(result(BulkStatus::Deleted, None));
                }
                Err(e) => results.push(result(BulkStatus::Failed, Some(e.message))),
            }
        }
        Ok(BulkDeleteOutcome { results })
    }
}

#[cfg(test)]
mod tests;
