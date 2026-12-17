//! Branches: create (a gix CAS, the upstream per `branch.autoSetupMerge`, then an
//! optional switch), rename (always `git branch -m`, which keeps the reflog and moves
//! `branch.<name>`), and set upstream (not journaled).

use crate::error::{GbError, GbErrorKind, gix_err, short_ref};
use crate::events::{ChangeKind, OpKind};
use crate::git::GitInvocation;
use crate::journal::autostash::{AutostashRule, AutostashSpec};
use crate::journal::{RefMove, UndoKind};
use crate::write::names::branch_name_error;
use crate::write::types::Confirm;
use crate::write::{Plan, Pre, WriteCx, WriteIntent, config};
use gix::bstr::ByteSlice;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

fn heads(name: &str) -> String {
    format!("refs/heads/{name}")
}

fn parse_oid(oid: &str) -> Result<gix::ObjectId, GbError> {
    gix::ObjectId::from_hex(oid.as_bytes())
        .map_err(|_| GbError::new(GbErrorKind::InvalidInput, format!("not an object id: {oid}")))
}

/// `branch.autoSetupMerge` (a read): `true` or unset tracks remote-tracking starts, `always`
/// local ones too, `false` never.
async fn upstream_for(cx: &WriteCx<'_>, start_ref: Option<&str>) -> Result<Option<String>, GbError> {
    let Some(start) = start_ref else { return Ok(None) };
    let out = cx.api.cli.run(GitInvocation::new(cx.root, ["config", "--get", "branch.autoSetupMerge"])).await;
    let setting = out.ok().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_ascii_lowercase()).unwrap_or_default();
    let tracks = match setting.as_str() {
        "false" => false,
        "always" => start.starts_with("refs/remotes/") || start.starts_with("refs/heads/"),
        _ => start.starts_with("refs/remotes/"),
    };
    Ok(tracks.then(|| start.to_string()))
}

pub(crate) struct CreateBranch {
    pub name: String,
    /// The commit it starts at (full oid).
    pub start: String,
    /// The branch it starts from (a branch label's menu): decides the upstream and the reflog's
    /// "Created from".
    pub start_ref: Option<String>,
    pub checkout: bool,
    pub confirm: Confirm,
}

impl WriteIntent for CreateBranch {
    type Outcome = ();
    fn touches_worktree(&self) -> bool {
        self.checkout
    }
    fn kind(&self) -> OpKind {
        OpKind::Branch
    }
    fn label(&self) -> String {
        format!("create branch {}", self.name)
    }
    /// Checked out: undo switches back, then deletes it.
    fn undo(&self) -> Option<UndoKind> {
        Some(if self.checkout { UndoKind::Switch } else { UndoKind::MoveRefs })
    }
    /// `post-checkout`.
    fn runs_hooks(&self) -> bool {
        self.checkout
    }
    fn refs(&self) -> Vec<String> {
        // An invalid name isn't readable as a ref: `plan` refuses it with the reason.
        if branch_name_error(&self.name).is_some() {
            return Vec::new();
        }
        vec![heads(&self.name)]
    }
    fn confirm(&self) -> Confirm {
        self.confirm
    }
    async fn plan(&self, pre: &Pre<'_>) -> Result<Plan, GbError> {
        if let Some(why) = branch_name_error(&self.name) {
            return Err(GbError::new(GbErrorKind::InvalidInput, why));
        }
        if pre.before.refs.get(&heads(&self.name)).cloned().flatten().is_some() {
            return Err(GbError::new(
                GbErrorKind::InvalidInput,
                format!("A branch named {} already exists", self.name),
            ));
        }
        let target = parse_oid(&self.start)?;
        let repo = gix::open(pre.root).map_err(gix_err)?;
        if !repo.find_object(target).is_ok_and(|o| o.kind == gix::object::Kind::Commit) {
            return Err(GbError::new(
                GbErrorKind::InvalidInput,
                format!("{} isn't a commit in this repository", self.start),
            ));
        }
        // A checkout that moves the worktree autostashes on overlap.
        let moves_tree = self.checkout && pre.before.head.oid.as_deref() != Some(self.start.as_str());
        // The `git switch` is a two-way move from HEAD to the start: one that writes a file where
        // a populated submodule or an embedded clone sits deletes it whole,
        // refused first; the same check says what the move sweeps away.
        let (mut rule, mut moved) = (AutostashRule::Overlap, None);
        if moves_tree
            && let Some(head) = pre.before.head.oid.as_deref().and_then(|h| gix::ObjectId::from_hex(h.as_bytes()).ok())
        {
            (rule, moved) =
                crate::write::precheck::refuse_repos_in_the_way(&pre.api.cli, pre.root, head, target, "checkout")
                    .await?
                    .into_rule(rule);
        }
        let autostash = moves_tree.then(|| AutostashSpec {
            rule,
            target: Some(target),
            op: format!("checkout {}", self.name),
            target_name: Some(self.name.clone()),
            moved,
        });
        Ok(Plan { autostash, ..Plan::default() })
    }
    async fn run(&self, cx: &mut WriteCx<'_>) -> Result<(), GbError> {
        let from = match &self.start_ref {
            Some(r) => short_ref(r).to_string(),
            None => self.start[..self.start.len().min(7)].to_string(),
        };
        cx.cas(
            &[RefMove { name: heads(&self.name), old: None, new: Some(self.start.clone()) }],
            &format!("branch: Created from {from}"),
        )
        .await?;
        if let Some(up) = upstream_for(cx, self.start_ref.as_deref()).await? {
            let before = config::branch_config(&cx.api.cli, cx.root, &self.name).await?;
            let inv = cx.git(["branch", &format!("--set-upstream-to={up}"), self.name.as_str()]);
            cx.run_git(inv).await?;
            let after = config::branch_config(&cx.api.cli, cx.root, &self.name).await?;
            cx.record_config(config::changes(&before, &after))?;
        }
        if self.checkout {
            let inv = cx.git(["switch", "--no-guess", self.name.as_str()]);
            let res = cx.run_git(inv).await;
            for k in [ChangeKind::Head, ChangeKind::Index, ChangeKind::Worktree] {
                cx.touch(k);
            }
            // A failed or cancelled switch puts back the files it rewrote, as a checkout's does,
            // so the autostash comes back onto the tree the user left.
            crate::write::checkout::failed_move(cx, res, &self.start).await?;
        }
        Ok(())
    }
}

pub(crate) struct RenameBranch {
    pub from: String,
    pub to: String,
}

impl WriteIntent for RenameBranch {
    type Outcome = ();
    fn touches_worktree(&self) -> bool {
        false
    }
    fn kind(&self) -> OpKind {
        OpKind::Branch
    }
    fn label(&self) -> String {
        format!("rename branch {} to {}", self.from, self.to)
    }
    fn undo(&self) -> Option<UndoKind> {
        Some(UndoKind::Rename)
    }
    /// Verify records both: the old name's delete and the new name's create (the undo's names).
    fn refs(&self) -> Vec<String> {
        if branch_name_error(&self.to).is_some() || branch_name_error(&self.from).is_some() {
            return Vec::new();
        }
        vec![heads(&self.from), heads(&self.to)]
    }
    async fn plan(&self, pre: &Pre<'_>) -> Result<Plan, GbError> {
        if let Some(why) = branch_name_error(&self.to) {
            return Err(GbError::new(GbErrorKind::InvalidInput, why));
        }
        if pre.before.refs.get(&heads(&self.from)).cloned().flatten().is_none() {
            return Err(GbError::new(GbErrorKind::NotFound, format!("No branch {}", self.from)));
        }
        if pre.before.refs.get(&heads(&self.to)).cloned().flatten().is_some() {
            return Err(GbError::new(GbErrorKind::InvalidInput, format!("A branch named {} already exists", self.to)));
        }
        Ok(Plan::default())
    }
    async fn run(&self, cx: &mut WriteCx<'_>) -> Result<(), GbError> {
        rename(cx, &self.from, &self.to).await
    }
}

/// `git branch -m <from> <to>`: the reflog, `branch.<from>` and every worktree HEAD naming it move.
pub(crate) async fn rename(cx: &mut WriteCx<'_>, from: &str, to: &str) -> Result<(), GbError> {
    let inv = cx.git(["branch", "-m", from, to]);
    cx.run_git(inv).await?;
    for k in [ChangeKind::Refs, ChangeKind::Config, ChangeKind::Head] {
        cx.touch(k);
    }
    Ok(())
}

/// Rename's undo (`UndoKind::Rename`): `git branch -m` back (undo) or again (redo). The recorded
/// moves are the old name's delete (`new: None`) and the new name's create (`old: None`); the
/// moved-ref check before this already saw the source at its oid and the target absent.
pub(crate) async fn undo_rename(
    cx: &mut WriteCx<'_>,
    entry: &crate::journal::JournalEntry,
    undo: bool,
) -> Result<(), GbError> {
    let name = |want_deleted: bool| {
        entry
            .refs
            .iter()
            .find(|m| if want_deleted { m.new.is_none() } else { m.old.is_none() })
            .and_then(|m| m.name.strip_prefix("refs/heads/"))
            .map(str::to_string)
    };
    let (Some(old), Some(new)) = (name(true), name(false)) else {
        return Err(GbError::other("the rename's names aren't recorded"));
    };
    if undo { rename(cx, &new, &old).await } else { rename(cx, &old, &new).await }
}

#[derive(Debug, Clone, Deserialize, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct UpstreamTarget {
    pub remote: String,
    pub branch: String,
}

pub(crate) struct SetUpstream {
    pub branch: String,
    pub upstream: Option<UpstreamTarget>,
}

impl WriteIntent for SetUpstream {
    type Outcome = ();
    fn touches_worktree(&self) -> bool {
        false
    }
    fn kind(&self) -> OpKind {
        OpKind::Branch
    }
    fn label(&self) -> String {
        format!("set upstream of {}", self.branch)
    }
    /// Not journaled.
    fn undo(&self) -> Option<UndoKind> {
        None
    }
    /// Every name is checked before it reaches argv or the config: branch names by the branch
    /// rules, the remote by its existence (so a leading `-` or an unknown remote is refused).
    async fn plan(&self, pre: &Pre<'_>) -> Result<Plan, GbError> {
        if let Some(why) = branch_name_error(&self.branch) {
            return Err(GbError::new(GbErrorKind::InvalidInput, why));
        }
        let repo = gix::open(pre.root).map_err(gix_err)?;
        if crate::write::refs::read_ref(&repo, &heads(&self.branch))?.is_none() {
            return Err(GbError::new(GbErrorKind::NotFound, format!("No branch {}", self.branch)));
        }
        if let Some(up) = &self.upstream {
            if let Some(why) = branch_name_error(&up.branch) {
                return Err(GbError::new(GbErrorKind::InvalidInput, why));
            }
            if up.remote.starts_with('-') || !repo.remote_names().iter().any(|n| n.to_str_lossy() == up.remote.as_str())
            {
                return Err(GbError::new(GbErrorKind::NotFound, format!("No remote {}", up.remote)));
            }
        }
        Ok(Plan::default())
    }
    async fn run(&self, cx: &mut WriteCx<'_>) -> Result<(), GbError> {
        cx.touch(ChangeKind::Config);
        let Some(up) = &self.upstream else {
            let inv = cx.git(["branch", "--unset-upstream", "--", self.branch.as_str()]);
            return match cx.run_git(inv).await {
                Ok(_) => Ok(()),
                // "has no upstream information": already none.
                Err(e) if e.stderr.as_deref().is_some_and(|s| s.contains("no upstream")) => Ok(()),
                Err(e) => Err(e),
            };
        };
        let tracking = format!("refs/remotes/{}/{}", up.remote, up.branch);
        let exists = crate::write::refs::read_ref(&gix::open(cx.root).map_err(gix_err)?, &tracking)?.is_some();
        if exists {
            let inv = cx.git(["branch", &format!("--set-upstream-to={tracking}"), "--", self.branch.as_str()]);
            cx.run_git(inv).await?;
        } else {
            // A branch the next push creates.
            let (remote_key, merge_key) =
                (format!("branch.{}.remote", self.branch), format!("branch.{}.merge", self.branch));
            let merge = format!("refs/heads/{}", up.branch);
            let inv = cx.git(["config", "--local", remote_key.as_str(), up.remote.as_str()]);
            cx.run_git(inv).await?;
            let inv = cx.git(["config", "--local", merge_key.as_str(), merge.as_str()]);
            cx.run_git(inv).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
