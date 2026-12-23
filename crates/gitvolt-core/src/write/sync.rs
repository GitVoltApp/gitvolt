//! Push and pull. The push transfer holds only the queue's running slot:
//! `WriteCx::network` drops the write lock around `git push`. Pull's fetch runs before
//! the lock (`transfer_first`), so it never runs with an autostash out.

use crate::api::Api;
use crate::error::{GbError, GbErrorKind, gix_err};
use crate::events::{ChangeKind, OpKind};
use crate::journal::UndoKind;
use crate::write::remote_output::{self, RemoteSummary};
use crate::write::types::{Expect, WriteResult};
use crate::write::{WriteCx, WriteIntent, run_write};
use gix::bstr::ByteSlice;
use serde::{Deserialize, Serialize};
use ts_rs::TS;
// --- pull ---
use crate::journal::autostash::{AutostashRule, AutostashSpec};
use crate::journal::{PausedKind, RefMove};
use crate::write::integrate::{self, BranchLabel, IntegrateOutcome};
use crate::write::rebase::RebaseIntent;
use crate::write::refs::read_ref;
use crate::write::types::Confirm;
use crate::write::{NetCx, Plan, Pre};
use std::sync::{Mutex, OnceLock};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PushTarget {
    pub remote: String,
    pub branch: String,
}

/// A force push's lease: the remote-tracking oid the user saw (`None`: it must not exist). Never
/// carried forward by the queue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Lease {
    pub oid: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PushOutcome {
    /// The op, so the toast's "Server output" link opens its Activity entry.
    #[ts(type = "number")]
    pub op: u64,
    pub branch: String,
    pub remote: String,
    pub dst: String,
    pub up_to_date: bool,
    pub server: RemoteSummary,
    /// It force-pushed with a rewrite mark's lease, without asking: what rewrote it.
    pub forced: Option<crate::write::rewrites::RewriteKind>,
}

fn config(repo: &gix::Repository, key: &str) -> Option<String> {
    repo.config_snapshot().string(key).map(|v| v.to_string()).filter(|v| !v.is_empty())
}

/// With `branch.<b>.pushRemote` or `remote.pushDefault`, that remote and the same branch
/// name (git's triangular setup); else the upstream; else the branch a remote has by the same
/// name (`implied_target`); else none.
pub(crate) fn push_target(repo: &gix::Repository, branch: &str) -> Option<PushTarget> {
    resolve_push_target(repo, branch).map(|(t, _)| t)
}

/// `push_target`, and whether it's implied: no upstream is configured, so Push sets it (`-u`).
pub(crate) fn resolve_push_target(repo: &gix::Repository, branch: &str) -> Option<(PushTarget, bool)> {
    if let Some(remote) =
        config(repo, &format!("branch.{branch}.pushRemote")).or_else(|| config(repo, "remote.pushDefault"))
    {
        return Some((PushTarget { remote, branch: branch.to_string() }, false));
    }
    let Some(remote) = config(repo, &format!("branch.{branch}.remote")) else {
        return implied_target(repo, branch).map(|t| (t, true));
    };
    let merge = config(repo, &format!("branch.{branch}.merge")).filter(|_| remote != ".")?;
    Some((PushTarget { remote, branch: merge.strip_prefix("refs/heads/").unwrap_or(&merge).to_string() }, false))
}

/// A branch with no upstream that a remote has by the same name (pushed from a terminal without
/// `-u`, which the graph shows as one chip): `origin`'s, else the only remote's. Two other
/// remotes having it is a real choice, left to the "Push to" panel.
fn implied_target(repo: &gix::Repository, branch: &str) -> Option<PushTarget> {
    let has = |remote: &str| {
        repo.try_find_reference(format!("refs/remotes/{remote}/{branch}").as_str()).ok().flatten().is_some()
    };
    let remotes: Vec<String> =
        repo.remote_names().into_iter().map(|n| n.to_str_lossy().into_owned()).filter(|r| has(r)).collect();
    let remote = match remotes.as_slice() {
        [one] => one.clone(),
        many => many.iter().find(|r| *r == "origin")?.clone(),
    };
    Some(PushTarget { remote, branch: branch.to_string() })
}

pub(crate) struct PushIntent {
    pub branch: String,
    /// The no-upstream dialog's choice; `None`: resolve when it runs.
    pub target: Option<PushTarget>,
    pub set_upstream: bool,
    pub lease: Option<Lease>,
    /// For the label: the target as resolved at the click.
    pub shown: Option<PushTarget>,
    /// The worktree, so `refs()` resolves the target at run time, under the lock.
    pub root: std::path::PathBuf,
}

impl WriteIntent for PushIntent {
    type Outcome = PushOutcome;
    fn touches_worktree(&self) -> bool {
        false
    }
    fn kind(&self) -> OpKind {
        OpKind::Push
    }
    fn label(&self) -> String {
        match &self.shown {
            Some(t) => format!("push {} to {}/{}", self.branch, t.remote, t.branch),
            None => format!("push {}", self.branch),
        }
    }
    fn undo(&self) -> Option<UndoKind> {
        Some(UndoKind::Barrier)
    }
    fn runs_hooks(&self) -> bool {
        true
    }
    fn refs(&self) -> Vec<String> {
        let mut refs = vec![format!("refs/heads/{}", self.branch)];
        let now =
            self.target.clone().or_else(|| gix::open(&self.root).ok().and_then(|r| push_target(&r, &self.branch)));
        if let Some(t) = &now {
            refs.push(format!("refs/remotes/{}/{}", t.remote, t.branch));
        }
        refs
    }
    async fn run(&self, cx: &mut WriteCx<'_>) -> Result<PushOutcome, GbError> {
        let (root, branch, given) = (cx.root.to_path_buf(), self.branch.clone(), self.target.clone());
        let (data, common, explicit) = (cx.api.data_dir.clone(), cx.h.common_dir.clone(), self.lease.is_some());
        let (target, mark, at_lease) = crate::api::blocking(move || {
            let repo = gix::open(&root).map_err(gix_err)?;
            let Some(target) = given.map(|t| (t, false)).or_else(|| resolve_push_target(&repo, &branch)) else {
                return Ok((None, None, false));
            };
            // A branch GitVolt rewrote since its last push forces with the lease recorded
            // then, when a plain push would be rejected. An explicit force keeps its own lease.
            let mark = if explicit {
                None
            } else {
                crate::write::rewrites::lease_for(&data, &common, &repo, &branch, &target.0)?
            };
            // No fetch since the rewrite: a refused mark lease means commits nobody fetched.
            let at_lease = mark.as_ref().is_some_and(|(m, _)| {
                read_ref(&repo, &m.remote_ref).ok().flatten().as_deref() == Some(m.lease_oid.as_str())
            });
            Ok::<_, GbError>((Some(target), mark, at_lease))
        })
        .await?;
        let (target, implied) = target.ok_or_else(|| {
            GbError::new(GbErrorKind::InvalidInput, format!("{} has no upstream; set one from Push ▾", self.branch))
        })?;
        // The remote's branch of the same name, with no upstream configured: it becomes the upstream.
        let set_upstream = self.set_upstream || implied;
        let mut args = vec!["push".to_string(), "--progress".into()];
        if set_upstream {
            args.push("-u".into());
        }
        // --- "Push tags with branches" ---
        if cx.api.store.with_settings(|s| s.push_follow_tags) {
            args.push("--follow-tags".into());
        }
        if let Some(lease) = &self.lease {
            args.push(format!(
                "--force-with-lease=refs/heads/{}:{}",
                target.branch,
                lease.oid.clone().unwrap_or_default()
            ));
        }
        // Never a force without a lease: the mark's is the remote-tracking oid at rewrite time,
        // never the one a later fetch left (that would overwrite commits the user never saw).
        // (`--force-if-includes` does nothing beside an explicit lease oid, so it isn't passed.)
        if let Some((m, _)) = &mark {
            args.push(format!("--force-with-lease=refs/heads/{}:{}", target.branch, m.lease_oid));
        }
        args.push(target.remote.clone());
        // The forced push sends the tip `lease_for` checked, not whatever the branch is by then.
        let src = match &mark {
            Some((_, tip)) if !set_upstream => tip.to_string(),
            _ => format!("refs/heads/{}", self.branch),
        };
        args.push(format!("{src}:refs/heads/{}", target.branch));
        cx.note_remote(&target.remote, gix::remote::Direction::Push);
        let inv = cx.net_git(args);
        // The transfer runs outside the write lock; `network` also captures server output.
        let res = cx.network(inv).await;
        cx.touch(ChangeKind::Refs);
        if set_upstream {
            cx.touch(ChangeKind::Config);
        }
        let out = res.map_err(|mut e| {
            let says = |what: &str| {
                [e.stderr.as_deref(), Some(e.message.as_str())].into_iter().flatten().any(|t| t.contains(what))
            };
            // Only git's lease rejection: a ref-lock failure keeps its own error.
            let stale = e.kind == GbErrorKind::RefMoved && says("(stale info)");
            let forced = explicit || mark.is_some();
            // The remote-tracking ref is behind the remote: a plain push git refused until a fetch,
            // or a lease on what the user last fetched that the remote has moved past. Asking
            // "Force push?" again would be refused the same way, so it says so and offers Fetch.
            let unfetched = if forced {
                stale && (explicit || at_lease)
            } else {
                e.kind == GbErrorKind::NonFastForward && says("(fetch first)")
            };
            let theirs = format!("{}/{}", target.remote, target.branch);
            if unfetched {
                e.kind = GbErrorKind::NonFastForward;
                e.message = format!("{theirs} has commits you haven't fetched");
                e.detail = Some(crate::error::ErrorDetail::Unfetched);
            } else if stale && mark.is_some() {
                // The mark's lease failed, but a fetch since shows what's there: today's rejected
                // push, so the user picks Pull or Force push (leased on what they fetched).
                e.kind = GbErrorKind::NonFastForward;
                e.message = format!("{theirs} has commits {} doesn't have", self.branch);
            } else if forced && e.kind == GbErrorKind::NonFastForward {
                // The server turned the force itself down (`receive.denyNonFastForwards`, a
                // protected branch): the rejection's "Force push?" would only ask again.
                e.kind = GbErrorKind::Other;
                e.message = format!("{} refused the force push to {}", target.remote, target.branch);
            } else if e.kind == GbErrorKind::NonFastForward {
                e.message = format!("{theirs} has commits {} doesn't have", self.branch);
            }
            e
        })?;
        crate::write::rewrites::pushed(&cx.api.data_dir, &cx.h.common_dir, &self.branch);
        // `network` already emitted `opRemote`; the toast's count comes from the same lines.
        let server = remote_output::summarize(&remote_output::parse(&out.stderr));
        let forced = mark.map(|(m, _)| m.kind);
        Ok(PushOutcome {
            op: cx.op.id,
            branch: self.branch.clone(),
            remote: target.remote,
            dst: target.branch,
            up_to_date: out.stderr.contains("Everything up-to-date"),
            server,
            forced,
        })
    }
}

/// Resolves the click's target (refusing when there is none), then pushes.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn push(
    api: &Api,
    repo: u32,
    worktree: &str,
    branch: String,
    target: Option<PushTarget>,
    set_upstream: bool,
    lease: Option<Lease>,
    expect: Expect,
) -> Result<WriteResult<PushOutcome>, GbError> {
    let h = api.handle(repo)?;
    if let Some(oid) = lease.as_ref().and_then(|l| l.oid.as_deref()) {
        crate::oid::target_oid(h.object_hash(), oid)?;
    }
    let root = api.worktree_dir(&h, worktree).await?;
    let (b, t, wroot) = (branch.clone(), target.clone(), root.clone());
    let shown = crate::api::blocking(move || {
        Ok::<_, GbError>(t.or_else(|| gix::open(&root).ok().and_then(|r| push_target(&r, &b))))
    })
    .await?;
    if shown.is_none() {
        return Err(GbError::new(GbErrorKind::InvalidInput, format!("{branch} has no upstream; set one from Push ▾")));
    }
    run_write(api, repo, worktree, expect, PushIntent { branch, target, set_upstream, lease, shown, root: wroot }).await
}

// --- pull ---
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum PullMode {
    FfOnly,
    FfOrMerge,
    Rebase,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(tag = "status", rename_all = "camelCase", rename_all_fields = "camelCase")]
#[ts(export)]
pub enum PullResult {
    /// "main is up to date" (or "… 2 ahead: push").
    UpToDate {
        ahead: u32,
    },
    FastForward {
        commits: u32,
    },
    Merged {
        commits: u32,
    },
    Rebased {
        commits: u32,
    },
    /// FfOnly only: the diverged dialog. `conflicts`: a merge's predicted count.
    Diverged {
        ahead: u32,
        behind: u32,
        conflicts: u32,
    },
    Stopped {
        kind: PausedKind,
        files: u32,
        /// A stop with no conflict: why git stopped (the signer, a hook).
        #[serde(skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        warning: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PullOutcome {
    #[ts(type = "number")]
    pub op: u64,
    pub branch: String,
    /// `origin/main`.
    pub upstream: String,
    pub server: RemoteSummary,
    pub result: PullResult,
}

/// What `plan` found under the lock, after the fetch, for `run`.
#[derive(Debug, Clone, Copy)]
struct PullPlan {
    /// The branch is HEAD's when the op runs (a queued checkout ahead may change that).
    checked_out: bool,
    local: gix::ObjectId,
    upstream: gix::ObjectId,
    ahead: u32,
    behind: u32,
}

pub(crate) struct PullIntent {
    pub branch: String,
    pub mode: PullMode,
    pub remote: String,
    /// `refs/remotes/origin/main`.
    pub upstream_ref: String,
    /// `origin/main`.
    pub upstream: String,
    pub confirm: Confirm,
    /// At the click: the branch was HEAD's (the undo kind until `plan` settles it).
    pub checked_out: bool,
    planned: OnceLock<PullPlan>,
    /// The diverged Rebase: the rebase intent's engine (`--fork-point`, the lossy-merge refusal, stacks).
    rebase: RebaseIntent,
    server: Mutex<RemoteSummary>,
}

impl PullIntent {
    fn new(branch: String, mode: PullMode, remote: String, short: &str, confirm: Confirm, checked_out: bool) -> Self {
        let upstream_ref = format!("refs/remotes/{remote}/{short}");
        let label = BranchLabel::fixed(format!("pull {branch}"));
        let rebase = RebaseIntent {
            target: upstream_ref.clone(),
            update_refs: None,
            fork_point: true,
            confirm,
            label,
            planned: Default::default(),
        };
        Self {
            upstream: format!("{remote}/{short}"),
            upstream_ref,
            remote,
            branch,
            mode,
            confirm,
            checked_out,
            planned: OnceLock::new(),
            rebase,
            server: Mutex::default(),
        }
    }

    fn local(&self) -> String {
        format!("refs/heads/{}", self.branch)
    }

    fn autostash(
        &self,
        (rule, moved): (AutostashRule, Option<crate::write::precheck::Moved>),
        upstream: gix::ObjectId,
    ) -> AutostashSpec {
        AutostashSpec {
            rule,
            target: Some(upstream),
            op: format!("pull {}", self.upstream),
            target_name: Some(self.upstream.clone()),
            moved,
        }
    }
}

/// `branch` checked out in a worktree other than `root`: its path.
async fn checked_out_elsewhere(root: &std::path::Path, branch: &str) -> Result<Option<std::path::PathBuf>, GbError> {
    let full = format!("refs/heads/{branch}");
    let here = crate::platform::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    Ok(crate::worktree::list_worktrees(root)
        .await?
        .into_iter()
        .find(|w| {
            w.branch.as_deref() == Some(full.as_str())
                && crate::platform::fs::canonicalize(&w.path).unwrap_or_else(|_| w.path.clone()) != here
        })
        .map(|w| w.path))
}

/// A branch that isn't checked out only fast-forwards.
fn check_out_first(branch: &str) -> GbError {
    GbError::new(GbErrorKind::InvalidInput, format!("Check out {branch} first"))
}

fn elsewhere_error(branch: &str, path: &std::path::Path) -> GbError {
    GbError::new(GbErrorKind::InvalidInput, format!("{branch} is checked out in {}", path.display()))
}

impl WriteIntent for PullIntent {
    type Outcome = PullOutcome;
    /// Up to date, or another branch fast-forwarded: only refs moved.
    fn touches_worktree(&self) -> bool {
        self.planned.get().is_none_or(|p| p.checked_out && p.behind > 0)
    }
    fn kind(&self) -> OpKind {
        OpKind::Pull
    }
    fn label(&self) -> String {
        format!("pull {}", self.branch)
    }
    fn undo(&self) -> Option<UndoKind> {
        let checked_out = self.planned.get().map_or(self.checked_out, |p| p.checked_out);
        Some(if checked_out { UndoKind::Rewind } else { UndoKind::MoveRefs })
    }
    fn runs_hooks(&self) -> bool {
        true
    }
    fn traces_hooks(&self) -> bool {
        // As in the rebase intent: a rebase writes no trace2 events.
        self.mode != PullMode::Rebase
    }
    /// A pull that rebases a branch onto an upstream other than its push target (a fork's
    /// `pushRemote`) rewrites what that target has; with the target as upstream, nothing is left
    /// behind and no mark is recorded.
    fn rewrite(&self) -> Option<crate::write::rewrites::RewriteKind> {
        (self.mode == PullMode::Rebase).then_some(crate::write::rewrites::RewriteKind::Rebase)
    }
    fn refs(&self) -> Vec<String> {
        // Only the local branch: the fetched remote-tracking refs aren't journaled, and a
        // rebase's stacked branches are watched by the rebase itself (`watch_refs`).
        vec![self.local()]
    }
    fn confirm(&self) -> Confirm {
        self.confirm
    }
    /// 1. Fetch the upstream's remote only, holding only the queue slot: it runs before
    ///    the lock, so never with an autostash out.
    ///    Its progress is `opProgress`, as a fetch's. When it moved refs, every tab of the repo
    ///    hears `refsUpdated` now: the write's own announce lists only the local refs it moved, and
    ///    its watcher absorb takes the fetched refs as the new baseline.
    async fn transfer_first(&self, net: &mut NetCx<'_>) -> Result<(), GbError> {
        let before = crate::netops::ref_state_async(net.h.repo.clone()).await?;
        let prune = if net.api.store.with_settings(|s| s.prune) { "--prune" } else { "--no-prune" };
        let args = ["fetch", self.remote.as_str(), prune, "--no-prune-tags"].into_iter().chain(["--progress"]);
        let (tx, progress) = crate::netops::forward_progress_to(net.api.bus.clone(), net.op.id, Some(net.output()));
        crate::netops::note_op_remotes(
            net.op,
            net.root,
            Some(std::slice::from_ref(&self.remote)),
            gix::remote::Direction::Fetch,
        );
        let inv = net.git(args).stream_stderr(tx);
        let mut res = net.api.cli.run(inv).await;
        let _ = progress.await;
        *self.server.lock().unwrap_or_else(|e| e.into_inner()) = remote_output::capture(net.api, net.op.id, &mut res);
        // The remote's tags, as every fetch lists them (remote_tags.rs).
        let tags_changed = res.is_ok()
            && net
                .api
                .refresh_remote_tags(
                    net.h,
                    net.op.repo.unwrap_or_default(),
                    std::slice::from_ref(&self.remote),
                    &net.op.cancel,
                )
                .await;
        // Even a failed fetch may have moved some.
        if tags_changed || crate::netops::ref_state_async(net.h.repo.clone()).await.is_ok_and(|after| after != before) {
            for id in net.api.repo_writes(net.h).ids() {
                net.api.bus.emit(crate::events::AppEvent::RefsUpdated { repo: id });
            }
        }
        // A cancelled credential prompt is a Cancel, as for a fetch.
        res.map(|_| ()).map_err(|e| crate::netops::user_cancelled(e, net.op))
    }
    /// 2. The relation (gix, under the lock), then the autostash: a fast-forward only on
    ///    overlap; a merge or rebase on any tracked change; up to date, or diverged and FfOnly,
    ///    none.
    async fn plan(&self, pre: &Pre<'_>) -> Result<Plan, GbError> {
        let checked_out = pre.before.head.branch.as_deref() == Some(self.branch.as_str());
        if !checked_out {
            if self.mode != PullMode::FfOnly {
                return Err(check_out_first(&self.branch));
            }
            if let Some(path) = checked_out_elsewhere(pre.root, &self.branch).await? {
                return Err(elsewhere_error(&self.branch, &path));
            }
        }
        let (local, upstream, ahead, behind) = {
            let repo = gix::open(pre.root).map_err(gix_err)?;
            let oid = |name: &str| -> Result<gix::ObjectId, GbError> {
                let hex = read_ref(&repo, name)?.ok_or_else(|| {
                    GbError::new(GbErrorKind::NotFound, format!("{} doesn't exist", crate::error::short_ref(name)))
                })?;
                gix::ObjectId::from_hex(hex.as_bytes()).map_err(gix_err)
            };
            let (local, upstream) = (oid(&self.local())?, oid(&self.upstream_ref)?);
            let (ahead, behind) = integrate::relation(&repo, local, upstream)?;
            (local, upstream, ahead, behind)
        };
        let _ = self.planned.set(PullPlan { checked_out, local, upstream, ahead, behind });
        if !checked_out || behind == 0 {
            return Ok(Plan::default());
        }
        // Each way the pull moves the worktree (the fast-forward, the merge's checkout, the
        // rebase's checkout of the upstream) is a two-way move that deletes a populated submodule
        // or an embedded clone whole where it writes a file: refused first;
        // the check also says what the move sweeps away, carried by the rule.
        use crate::write::precheck::{refuse_repos_in_the_way, refuse_repos_in_the_way_of_merge};
        match (ahead, self.mode) {
            (0, _) => {
                let rule = refuse_repos_in_the_way(&pre.api.cli, pre.root, local, upstream, "pull")
                    .await?
                    .into_rule(AutostashRule::Overlap);
                Ok(Plan { autostash: Some(self.autostash(rule, upstream)), ..Plan::default() })
            }
            (_, PullMode::FfOnly) => Ok(Plan::default()),
            // `Merged`: the prediction runs against the merge, so a dirty file only the local
            // side changed isn't a predicted conflict.
            (_, PullMode::FfOrMerge) => {
                let rule = refuse_repos_in_the_way_of_merge(&pre.api.cli, pre.root, local, upstream, "pull")
                    .await?
                    .into_rule(AutostashRule::Merged);
                Ok(Plan { autostash: Some(self.autostash(rule, upstream)), ..Plan::default() })
            }
            (_, PullMode::Rebase) => {
                // The rebase intent's checks (the lossy-merge refusal, `--rebase-merges`, the repository in the
                // way of the upstream's checkout), with pull's stash.
                let mut plan = self.rebase.plan(pre).await?;
                let rule = refuse_repos_in_the_way(&pre.api.cli, pre.root, local, upstream, "pull")
                    .await?
                    .into_rule(AutostashRule::Rebased);
                plan.autostash = Some(self.autostash(rule, upstream));
                Ok(plan)
            }
        }
    }
    /// 3. The integrate step, by the mode and the relation.
    async fn run(&self, cx: &mut WriteCx<'_>) -> Result<PullOutcome, GbError> {
        let PullPlan { checked_out, local, upstream, ahead, behind } =
            *self.planned.get().ok_or_else(|| GbError::new(GbErrorKind::Other, "pull ran without its plan"))?;
        let result = match (ahead, behind) {
            (_, 0) => PullResult::UpToDate { ahead },
            // The Sync row on a branch that isn't checked out: a CAS.
            (0, _) if !checked_out => {
                let msg = format!("pull {}: Fast-forward", self.upstream);
                cx.cas(
                    &[RefMove { name: self.local(), old: Some(local.to_string()), new: Some(upstream.to_string()) }],
                    &msg,
                )
                .await?;
                cx.touch(ChangeKind::Refs);
                PullResult::FastForward { commits: behind }
            }
            (0, _) => {
                let inv = cx.git(["merge", "--ff-only", self.upstream_ref.as_str()]);
                let res = cx.run_git(inv).await;
                for k in [ChangeKind::Worktree, ChangeKind::Index, ChangeKind::Refs] {
                    cx.touch(k);
                }
                res?;
                PullResult::FastForward { commits: behind }
            }
            _ if !checked_out || self.mode == PullMode::FfOnly => {
                let root = cx.root.to_path_buf();
                let conflicts = crate::api::blocking(move || {
                    Ok(integrate::predicted_conflicts(&gix::open(&root).map_err(gix_err)?, local, upstream)?.len()
                        as u32)
                })
                .await?;
                PullResult::Diverged { ahead, behind, conflicts }
            }
            _ => {
                let done = match self.mode {
                    PullMode::Rebase => {
                        let out = self.rebase.run(cx).await;
                        // The banner names the upstream as the user knows it.
                        if let Some(pause) = cx.paused.as_mut() {
                            pause.target = self.upstream.clone();
                        }
                        out?
                    }
                    _ => {
                        integrate::run_merge(cx, &self.upstream_ref, &self.upstream, integrate::MergeMode::Default)
                            .await?
                    }
                };
                match done {
                    IntegrateOutcome::Stopped { kind, files, warning } => PullResult::Stopped { kind, files, warning },
                    IntegrateOutcome::Done { commits, .. } if self.mode == PullMode::Rebase => {
                        PullResult::Rebased { commits }
                    }
                    IntegrateOutcome::Done { commits, .. } => PullResult::Merged { commits },
                    IntegrateOutcome::UpToDate { .. } | IntegrateOutcome::Aborted { .. } => {
                        PullResult::UpToDate { ahead }
                    }
                }
            }
        };
        let server = self.server.lock().unwrap_or_else(|e| e.into_inner()).clone();
        Ok(PullOutcome { op: cx.op.id, branch: self.branch.clone(), upstream: self.upstream.clone(), server, result })
    }
}

/// Pull: `branch` (default HEAD's) from its upstream. Refused before anything runs when
/// there is none, and when a branch that isn't checked out would need more than a
/// fast-forward, or is checked out in another worktree.
pub(crate) async fn pull(
    api: &Api,
    repo: u32,
    worktree: &str,
    branch: Option<String>,
    mode: PullMode,
    expect: Expect,
    confirm: Confirm,
) -> Result<WriteResult<PullOutcome>, GbError> {
    let h = api.handle(repo)?;
    let root = api.worktree_dir(&h, worktree).await?;
    let r = root.clone();
    let (head, branch, upstream) = crate::api::blocking(move || {
        let g = gix::open(&r).map_err(gix_err)?;
        // Preflight refuses this too, but only after the fetch (a network round trip,
        // perhaps a credential prompt).
        if let Some(what) = g.state().and_then(crate::write::in_progress_name) {
            return Err(GbError::in_progress(what));
        }
        let head = integrate::head_branch(&g);
        let name = branch.or_else(|| head.clone());
        let up = name.as_deref().and_then(|b| {
            Some((
                config(&g, &format!("branch.{b}.remote")).filter(|x| x != ".")?,
                config(&g, &format!("branch.{b}.merge"))?,
            ))
        });
        Ok::<_, GbError>((head, name, up))
    })
    .await?;
    let branch = branch
        .ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, "HEAD is detached; check out a branch to pull"))?;
    let (remote, merge) = upstream.ok_or_else(|| {
        GbError::new(GbErrorKind::InvalidInput, format!("{branch} has no upstream; set one from Push ▾"))
    })?;
    let checked_out = head.as_deref() == Some(branch.as_str());
    if !checked_out {
        if mode != PullMode::FfOnly {
            return Err(check_out_first(&branch));
        }
        if let Some(path) = checked_out_elsewhere(&root, &branch).await? {
            return Err(elsewhere_error(&branch, &path));
        }
    }
    let short = merge.strip_prefix("refs/heads/").unwrap_or(&merge).to_string();
    run_write(api, repo, worktree, expect, PullIntent::new(branch, mode, remote, &short, confirm, checked_out)).await
}

#[cfg(test)]
mod tests;
