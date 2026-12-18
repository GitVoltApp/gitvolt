//! Delete a branch: the clicked control decides local, remote or both.
//! - Local: merged into its upstream (else HEAD), or confirmed and forced; a gix CAS delete,
//!   then `git config --remove-section branch.<name>`; journaled with the config.
//! - Remote: `git push --force-with-lease=refs/heads/<b>:<oid shown> <remote> --delete
//!   refs/heads/<b>`, a network op outside the write lock and a journal Barrier.
//! - Both: one confirmation (the UI's), the remote first, then the local branch.

use crate::error::{GbError, GbErrorKind, gix_err};
use crate::events::{ChangeKind, OpKind};
use crate::git::GitInvocation;
use crate::journal::{RefMove, UndoKind};
use crate::write::precheck::{commits_not_in, display_worktree};
use crate::write::refs::read_ref;
use crate::write::{Plan, Pre, WriteCx, WriteIntent, config};
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;
use ts_rs::TS;

pub(crate) mod bulk;

#[derive(Debug, Clone, Deserialize, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RemoteBranchRef {
    pub remote: String,
    pub branch: String,
    /// The remote-tracking oid the UI showed: the lease, never widened by a fetch since.
    pub lease: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(tag = "status", rename_all = "camelCase", rename_all_fields = "camelCase")]
#[ts(export)]
pub enum DeleteOutcome {
    Deleted,
    /// Nothing changed: the UI asks "<branch> has <commits> commits that aren't in <into>.
    /// Delete it anyway? You can undo this." and sends again with `force`.
    Unmerged {
        branch: String,
        into: String,
        commits: u32,
    },
}

pub(crate) struct DeleteBranch {
    pub branch: String,
    pub local: bool,
    pub remote: Option<RemoteBranchRef>,
    pub force: bool,
    /// Set by `plan`: the local branch isn't merged (and `force` isn't set).
    unmerged: OnceLock<(String, u32)>,
}

impl DeleteBranch {
    pub(crate) fn new(branch: String, local: bool, remote: Option<RemoteBranchRef>, force: bool) -> Self {
        Self { branch, local, remote, force, unmerged: OnceLock::new() }
    }

    fn full(&self) -> String {
        format!("refs/heads/{}", self.branch)
    }

    fn remote_label(&self) -> Option<String> {
        self.remote.as_ref().map(|r| format!("{}/{}", r.remote, r.branch))
    }
}

impl WriteIntent for DeleteBranch {
    type Outcome = DeleteOutcome;
    fn touches_worktree(&self) -> bool {
        false
    }
    fn kind(&self) -> OpKind {
        if self.local { OpKind::Branch } else { OpKind::Push }
    }
    fn label(&self) -> String {
        match (self.local, self.remote_label()) {
            (true, Some(r)) => format!("delete branch {} and {r}", self.branch),
            (true, None) => format!("delete branch {}", self.branch),
            (false, Some(r)) => format!("delete {r}"),
            (false, None) => format!("delete branch {}", self.branch),
        }
    }
    /// A remote-only delete is a push: a Barrier. Otherwise the local part's MoveRefs (Both puts
    /// its Barrier below).
    fn undo(&self) -> Option<UndoKind> {
        Some(if self.local { UndoKind::MoveRefs } else { UndoKind::Barrier })
    }
    /// The push runs `pre-push` and reaches the network.
    fn runs_hooks(&self) -> bool {
        self.remote.is_some()
    }
    fn refs(&self) -> Vec<String> {
        if self.local { vec![self.full()] } else { Vec::new() }
    }
    async fn plan(&self, pre: &Pre<'_>) -> Result<Plan, GbError> {
        if !self.local && self.remote.is_none() {
            return Err(GbError::new(GbErrorKind::InvalidInput, "Nothing to delete"));
        }
        if let Some(r) = &self.remote {
            let tracking = format!("refs/remotes/{}/{}", r.remote, r.branch);
            let now = read_ref(&gix::open(pre.root).map_err(gix_err)?, &tracking)?;
            if now.as_deref() != Some(r.lease.as_str()) {
                return Err(GbError::ref_moved(&tracking));
            }
        }
        if !self.local {
            return Ok(Plan::default());
        }
        if pre.before.refs.get(&self.full()).cloned().flatten().is_none() {
            return Err(GbError::new(GbErrorKind::NotFound, "No local branch"));
        }
        // Never a branch some worktree has checked out.
        let worktrees = crate::worktree::list_worktrees(pre.root).await?;
        if let Some(w) = worktrees.iter().find(|w| w.branch.as_deref() == Some(self.full().as_str())) {
            let here = crate::platform::fs::canonicalize(&w.path).unwrap_or(w.path.clone()) == pre.root;
            if here {
                return Err(GbError::new(GbErrorKind::InvalidInput, format!("{} is checked out", self.branch)));
            }
            let main =
                worktrees.iter().find(|m| m.is_main).map(|m| m.path.clone()).unwrap_or_else(|| pre.h.workdir.clone());
            return Err(GbError::checked_out_elsewhere(&self.branch, &display_worktree(&main, &w.path)));
        }
        if !self.force {
            // Its upstream, unless that's being deleted too; else HEAD.
            let upstream = format!("{}@{{upstream}}", self.branch);
            let up = match self.remote {
                Some(_) => None,
                None => pre
                    .api
                    .cli
                    .run(GitInvocation::new(
                        pre.root,
                        ["rev-parse", "--verify", "-q", "--symbolic-full-name", upstream.as_str()],
                    ))
                    .await
                    .ok()
                    .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                    .filter(|s| !s.is_empty()),
            };
            let into = up.unwrap_or_else(|| "HEAD".to_string());
            let commits = commits_not_in(&pre.api.cli, pre.root, &self.full(), &into).await?;
            if commits > 0 {
                let detached =
                    || pre.before.head.oid.as_deref().map_or("HEAD".to_string(), |o| o.chars().take(7).collect());
                let shown = if into == "HEAD" {
                    pre.before.head.branch.clone().unwrap_or_else(detached)
                } else {
                    crate::error::short_ref(&into).to_string()
                };
                let _ = self.unmerged.set((shown, commits));
            }
        }
        Ok(Plan::default())
    }
    async fn run(&self, cx: &mut WriteCx<'_>) -> Result<DeleteOutcome, GbError> {
        if let Some((into, commits)) = self.unmerged.get() {
            return Ok(DeleteOutcome::Unmerged { branch: self.branch.clone(), into: into.clone(), commits: *commits });
        }
        if let Some(r) = &self.remote {
            let lease = format!("--force-with-lease=refs/heads/{}:{}", r.branch, r.lease);
            let target = format!("refs/heads/{}", r.branch);
            cx.note_remote(&r.remote, gix::remote::Direction::Push);
            let inv =
                cx.net_git(["push", "--progress", lease.as_str(), r.remote.as_str(), "--delete", target.as_str()]);
            if let Err(mut e) = cx.network(inv).await {
                // The lease failed: the remote moved since the tracking ref was fetched.
                if e.kind == GbErrorKind::RefMoved {
                    e.message = format!("{}/{} changed on the server. Fetch, then try again.", r.remote, r.branch);
                }
                return Err(e);
            }
            cx.touch(ChangeKind::Refs);
            if self.local {
                let shown = self.remote_label().unwrap_or_default();
                cx.barrier_below(&format!("delete {shown}"), OpKind::Push)?;
                cx.set_note(format!("{shown} stays deleted"))?;
            }
        }
        if self.local {
            let done = self.delete_local(cx).await;
            if let (Err(e), Some(shown)) = (&done, self.remote_label()) {
                return Err(GbError {
                    message: format!("Deleted {shown}; deleting the local branch failed: {}", e.message),
                    ..e.clone()
                });
            }
            done?;
        }
        Ok(DeleteOutcome::Deleted)
    }
}

impl DeleteBranch {
    async fn delete_local(&self, cx: &mut WriteCx<'_>) -> Result<(), GbError> {
        let old = cx.before.refs.get(&self.full()).cloned().flatten();
        let changes = delete_local_branch(cx, &self.branch, old).await?;
        cx.record_config(changes)
    }
}

/// A local branch's delete: the CAS, then its `branch.<name>` section. Returns
/// the config changes for the caller's journal entry (a paused rebase records them on its own).
pub(crate) async fn delete_local_branch(
    cx: &mut WriteCx<'_>,
    branch: &str,
    old: Option<String>,
) -> Result<Vec<crate::journal::ConfigChange>, GbError> {
    let full = format!("refs/heads/{branch}");
    let before = config::branch_config(&cx.api.cli, cx.root, branch).await?;
    cx.cas(&[RefMove { name: full, old, new: None }], &format!("branch: deleted {branch}")).await?;
    cx.touch(ChangeKind::Refs);
    if before.is_empty() {
        return Ok(Vec::new());
    }
    let section = format!("branch.{branch}");
    let inv = cx.git(["config", "--local", "--remove-section", section.as_str()]);
    cx.run_git(inv).await?;
    Ok(config::changes(&before, &config::BranchConfig::new()))
}

#[cfg(test)]
mod tests;
