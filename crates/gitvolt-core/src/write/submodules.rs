//! Submodule commands (the palette's "Submodules: …" and a submodule row's menu), each the git
//! command a terminal would run:
//! - Update: `git submodule update --init --recursive [-- <path>]`. It clones and fetches inside
//!   the submodules, so it runs as a network command (askpass, cancellable, no timeout, progress
//!   as a fetch's), outside the write lock like a push.
//! - Sync URLs: `git submodule sync --recursive`, which copies `.gitmodules`' URLs into the config.
//! - Add (the sidebar's Submodules +): `git submodule add [-b <branch>] -- <url> [<path>]`, a
//!   clone, so a network command as Update is, but under the write lock: after the clone, git
//!   stages the gitlink and `.gitmodules`. A failed add leaves nothing of itself behind.
//! - Remove (a submodule's sidebar menu): `git rm -- <path>`, which removes its checkout, its
//!   gitlink and its `.gitmodules` entry, and stages both. Git refuses a checkout with changes of
//!   its own; its repository stays in `.git/modules`, commits included.
//!
//! None is journaled: they move no ref of the superproject, and
//! what they change inside a submodule is that submodule's own. Add and Remove only stage
//! (`.gitmodules` and the gitlink), which the changes list shows and Unstage takes back.

use crate::error::{ErrorDetail, GbError, GbErrorKind};
use crate::events::{ChangeKind, OpKind};
use crate::git::GitInvocation;
use crate::journal::UndoKind;
use crate::write::{Plan, Pre, Staging, WriteCx, WriteIntent};
use serde::Serialize;
use std::path::{Path, PathBuf};
use ts_rs::TS;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SubmoduleOutcome {
    /// The git command that ran, as a terminal would show it.
    pub command: String,
}

pub(crate) struct UpdateSubmodules {
    /// One submodule (its path in the worktree), or all of them.
    pub path: Option<String>,
    /// The user confirmed leaving commits on no branch behind (`SubmoduleOrphans`).
    pub confirm: bool,
}

/// The commit checked out in the submodule at `path` in `root` (`submodules::open_checkout`).
fn checkout_head(root: &Path, path: &str) -> Option<String> {
    crate::submodules::open_checkout(root, path)?.head_id().ok().map(|id| id.to_string())
}

/// The submodules `only` names (or all) that an update would move, checked out at another commit
/// than the one recorded, whose HEAD has commits on no branch, tag or remote branch: each path
/// with how many. A checkout of the recorded commit leaves those behind (in the reflog only).
/// Top-level submodules only: a nested one's are its parent's business.
async fn orphaned(api: &crate::api::Api, root: &Path, only: Option<&str>) -> Result<Vec<(String, u32)>, GbError> {
    let r = root.to_path_buf();
    let links = crate::api::blocking(move || crate::submodules::gitlinks(&r)).await?;
    let mut out = Vec::new();
    for (path, recorded) in links.into_iter().filter(|(p, _)| only.is_none_or(|o| o == p)) {
        let (r, p) = (root.to_path_buf(), path.clone());
        let head = crate::api::blocking(move || Ok(checkout_head(&r, &p))).await?;
        if head.is_none_or(|h| h == recorded) {
            continue;
        }
        let args = ["rev-list", "--count", "HEAD", "--not", "--branches", "--tags", "--remotes"];
        let n = api.cli.run(GitInvocation::new(root.join(&path), args)).await?;
        let n: u32 = String::from_utf8_lossy(&n.stdout).trim().parse().unwrap_or(0);
        if n > 0 {
            out.push((path, n));
        }
    }
    Ok(out)
}

/// "Update vendor/parser? Its 2 commits not on any branch will be left behind (still in its
/// reflog)", or the same of several submodules.
fn orphans_question(orphans: &[(String, u32)]) -> String {
    let commits = |n: u32| if n == 1 { "1 commit".to_string() } else { format!("{n} commits") };
    match orphans {
        [(path, n)] => {
            format!("Update {path}? Its {} not on any branch will be left behind (still in its reflog)", commits(*n))
        }
        _ => {
            let total = orphans.iter().map(|(_, n)| n).sum();
            let paths: Vec<&str> = orphans.iter().map(|(p, _)| p.as_str()).collect();
            let (last, rest) = paths.split_last().expect("several");
            format!(
                "Update the submodules? {} not on any branch in {} and {last} will be left behind (still in their reflogs)",
                commits(total),
                rest.join(", ")
            )
        }
    }
}

impl UpdateSubmodules {
    /// `progress`: git's progress lines too (what runs; the command shown leaves it out).
    fn args(&self, progress: bool) -> Vec<&str> {
        let mut args = vec!["submodule", "update", "--init", "--recursive"];
        if progress {
            args.push("--progress");
        }
        if let Some(p) = &self.path {
            args.extend(["--", p.as_str()]);
        }
        args
    }
}

impl WriteIntent for UpdateSubmodules {
    type Outcome = SubmoduleOutcome;
    fn kind(&self) -> OpKind {
        OpKind::Submodule
    }
    fn label(&self) -> String {
        match &self.path {
            Some(p) => format!("update submodule {p}"),
            None => "update submodules".into(),
        }
    }
    fn undo(&self) -> Option<UndoKind> {
        None
    }
    fn staging(&self) -> Staging {
        Staging::Keep
    }
    async fn plan(&self, pre: &Pre<'_>) -> Result<Plan, GbError> {
        if let Some(path) = &self.path {
            crate::blob::check_relative(path)?;
            let root = pre.root.to_path_buf();
            let links = crate::api::blocking(move || crate::submodules::gitlinks(&root)).await?;
            if !links.iter().any(|(p, _)| p == path) {
                return Err(GbError::new(GbErrorKind::InvalidInput, format!("{path} isn't a submodule")));
            }
        }
        // Commits made in a submodule on no branch: asked first, as a hard reset's losses.
        if !self.confirm {
            let orphans = orphaned(pre.api, pre.root, self.path.as_deref()).await?;
            if !orphans.is_empty() {
                let commits = orphans.iter().map(|(_, n)| n).sum();
                let paths = orphans.iter().map(|(p, _)| p.clone()).collect();
                return Err(GbError::new(GbErrorKind::DirtyWorktree, orphans_question(&orphans))
                    .with_detail(ErrorDetail::SubmoduleOrphans { paths, commits }));
            }
        }
        Ok(Plan::default())
    }
    async fn run(&self, cx: &mut WriteCx<'_>) -> Result<SubmoduleOutcome, GbError> {
        let command = crate::netops::display_command(&self.args(false));
        // Git's progress lines are `opProgress`, as a fetch's, and Activity's output too.
        let (tx, progress) = crate::netops::forward_progress_to(cx.api.bus.clone(), cx.op.id, Some(cx.output()));
        let inv = cx.net_git(self.args(true)).stream_stderr(tx);
        let res = cx.network(inv).await;
        let _ = progress.await;
        // `--init` writes the submodules' URLs to the config; a checkout changes the worktree.
        cx.touch(ChangeKind::Worktree);
        cx.touch(ChangeKind::Config);
        res?;
        Ok(SubmoduleOutcome { command })
    }
}

pub(crate) struct SyncSubmodules;

impl WriteIntent for SyncSubmodules {
    type Outcome = SubmoduleOutcome;
    fn kind(&self) -> OpKind {
        OpKind::Submodule
    }
    fn label(&self) -> String {
        "sync submodule URLs".into()
    }
    fn undo(&self) -> Option<UndoKind> {
        None
    }
    fn staging(&self) -> Staging {
        Staging::Keep
    }
    async fn run(&self, cx: &mut WriteCx<'_>) -> Result<SubmoduleOutcome, GbError> {
        let args = ["submodule", "sync", "--recursive"];
        let inv = cx.git(args);
        cx.run_git(inv).await?;
        cx.touch(ChangeKind::Config);
        Ok(SubmoduleOutcome { command: crate::netops::display_command(&args) })
    }
}

pub(crate) struct AddSubmodule {
    pub url: String,
    /// Where in the worktree; git's default (the URL's last part) when `None`.
    pub path: Option<String>,
    /// The branch to check out and track (`-b`); the remote's HEAD when `None`.
    pub branch: Option<String>,
}

impl AddSubmodule {
    /// `progress`: git's progress lines too (what runs; the command shown leaves it out).
    fn args(&self, progress: bool) -> Vec<&str> {
        let mut args = vec!["submodule", "add"];
        if progress {
            args.push("--progress");
        }
        if let Some(b) = &self.branch {
            args.extend(["-b", b.as_str()]);
        }
        args.extend(["--", self.url.as_str()]);
        if let Some(p) = &self.path {
            args.push(p.as_str());
        }
        args
    }
}

impl WriteIntent for AddSubmodule {
    type Outcome = SubmoduleOutcome;
    fn kind(&self) -> OpKind {
        OpKind::Submodule
    }
    fn label(&self) -> String {
        match &self.path {
            Some(p) => format!("add submodule {p}"),
            None => "add submodule".into(),
        }
    }
    fn undo(&self) -> Option<UndoKind> {
        None
    }
    async fn plan(&self, _pre: &Pre<'_>) -> Result<Plan, GbError> {
        if self.url.trim().is_empty() {
            return Err(GbError::new(GbErrorKind::InvalidInput, "Enter the submodule's URL"));
        }
        if let Some(p) = &self.path {
            crate::blob::check_relative(p)?;
        }
        if let Some(b) = &self.branch
            && (b.is_empty() || b.starts_with('-'))
        {
            return Err(GbError::new(GbErrorKind::InvalidInput, format!("{b:?} isn't a branch name")));
        }
        Ok(Plan::default())
    }
    async fn run(&self, cx: &mut WriteCx<'_>) -> Result<SubmoduleOutcome, GbError> {
        let command = crate::netops::display_command(&self.args(false));
        let before = match &self.path {
            Some(p) => Some(AddLeftovers::before(cx, p).await?),
            None => None,
        };
        let (tx, progress) = crate::netops::forward_progress_to(cx.api.bus.clone(), cx.op.id, Some(cx.output()));
        let inv = cx.net_git(self.args(true)).stream_stderr(tx);
        // Not `network`: a stage or discard during the clone would hold `index.lock` when git
        // stages the submodule, and the add would stop with its clone and config left behind.
        let res = cx.network_locked(inv).await;
        let _ = progress.await;
        if res.is_err()
            && let Some(before) = before
        {
            before.remove(cx).await;
        }
        // The clone, `.gitmodules` and the gitlink staged, and the submodule's URL in the config.
        cx.touch(ChangeKind::Worktree);
        cx.touch(ChangeKind::Index);
        cx.touch(ChangeKind::Config);
        res?;
        Ok(SubmoduleOutcome { command })
    }
}

/// What a `git submodule add` of `path` may leave behind when it stops after its clone (Cancel,
/// a hook, an `index.lock` held outside GitVolt): the checkout, its repository in
/// `.git/modules`, its `submodule.<path>` config and `.gitmodules`. Each as it was before the
/// add (git names a submodule after its path).
struct AddLeftovers {
    path: String,
    checkout: bool,
    module_dir: PathBuf,
    module: bool,
    config: bool,
    gitmodules: Option<Vec<u8>>,
}

/// `submodule.<path>.url` is in the repository's config.
async fn has_config(cx: &WriteCx<'_>, path: &str) -> Result<bool, GbError> {
    let key = format!("submodule.{path}.url");
    let out =
        cx.api.cli.run(GitInvocation::new(cx.root, ["config", "--local", "--get", key.as_str()]).ok_exit(1)).await?;
    Ok(!out.stdout.is_empty())
}

impl AddLeftovers {
    async fn before(cx: &WriteCx<'_>, path: &str) -> Result<Self, GbError> {
        let root = cx.root;
        let git_path = format!("modules/{path}");
        let out = cx.api.cli.run(GitInvocation::new(root, ["rev-parse", "--git-path", git_path.as_str()])).await?;
        let module_dir = root.join(String::from_utf8_lossy(&out.stdout).trim());
        let config = has_config(cx, path).await?;
        Ok(Self {
            path: path.to_string(),
            checkout: std::fs::symlink_metadata(crate::blob::safe_join(root, path)?).is_ok(),
            module: std::fs::symlink_metadata(&module_dir).is_ok(),
            module_dir,
            config,
            gitmodules: std::fs::read(root.join(".gitmodules")).ok(),
        })
    }

    /// After a failed add: unless git got as far as staging the gitlink, what it made is removed
    /// (only what wasn't there before). Best effort: a failure here is logged, the add's stands.
    async fn remove(self, cx: &mut WriteCx<'_>) {
        let root = cx.root.to_path_buf();
        let links = crate::api::blocking(move || crate::submodules::gitlinks(&root)).await;
        if links.as_ref().is_ok_and(|l| l.iter().any(|(p, _)| *p == self.path)) {
            return;
        }
        let mut errors = Vec::new();
        if !self.checkout
            && let Ok(dir) = crate::blob::safe_join(cx.root, &self.path)
            && dir.exists()
        {
            errors.extend(std::fs::remove_dir_all(&dir).err().map(|e| e.to_string()));
        }
        if !self.module && self.module_dir.exists() {
            errors.extend(std::fs::remove_dir_all(&self.module_dir).err().map(|e| e.to_string()));
        }
        if !self.config && has_config(cx, &self.path).await.unwrap_or(false) {
            // Not `cx.git`: a cancelled add's token would stop this too.
            let section = format!("submodule.{}", self.path);
            let inv =
                GitInvocation::write(&cx.token, cx.root, ["config", "--local", "--remove-section", section.as_str()]);
            errors.extend(cx.run_git(inv).await.err().map(|e| e.message));
        }
        let gitmodules = cx.root.join(".gitmodules");
        if std::fs::read(&gitmodules).ok() != self.gitmodules {
            let res = match &self.gitmodules {
                Some(bytes) => std::fs::write(&gitmodules, bytes),
                None => std::fs::remove_file(&gitmodules),
            };
            errors.extend(res.err().map(|e| e.to_string()));
        }
        if !errors.is_empty() {
            tracing::warn!(target: "gitvolt_core::write", "a failed submodule add left some of itself behind: {errors:?}");
        }
    }
}

pub(crate) struct RemoveSubmodule {
    pub path: String,
}

impl WriteIntent for RemoveSubmodule {
    type Outcome = SubmoduleOutcome;
    fn kind(&self) -> OpKind {
        OpKind::Submodule
    }
    fn label(&self) -> String {
        format!("remove submodule {}", self.path)
    }
    fn undo(&self) -> Option<UndoKind> {
        None
    }
    async fn plan(&self, pre: &Pre<'_>) -> Result<Plan, GbError> {
        crate::blob::check_relative(&self.path)?;
        let root = pre.root.to_path_buf();
        let links = crate::api::blocking(move || crate::submodules::gitlinks(&root)).await?;
        if !links.iter().any(|(p, _)| *p == self.path) {
            return Err(GbError::new(GbErrorKind::InvalidInput, format!("{} isn't a submodule", self.path)));
        }
        Ok(Plan::default())
    }
    async fn run(&self, cx: &mut WriteCx<'_>) -> Result<SubmoduleOutcome, GbError> {
        let args = ["rm", "-q", "--", self.path.as_str()];
        let inv = cx.git(args);
        let res = cx.run_git(inv).await;
        cx.touch(ChangeKind::Worktree);
        cx.touch(ChangeKind::Index);
        res?;
        Ok(SubmoduleOutcome { command: crate::netops::display_command(&["rm", "--", self.path.as_str()]) })
    }
}

#[cfg(test)]
mod tests;
