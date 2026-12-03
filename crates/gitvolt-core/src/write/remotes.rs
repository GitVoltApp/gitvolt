//! Add a remote (the Remote panel's +, a fork in a click). `git remote add`
//! writes only the repository's config, and isn't journaled:
//! Undo would be a Remove remote. The fetch that follows is its own request (`fetch` with
//! `remote`), so a failed fetch leaves the remote added and says why.
//!
//! Remove a remote (the Remote panel's right-click): `git remote remove`, journaled. What git
//! removed is read back, not predicted: the `refs/remotes/` refs that went (verify records their
//! moves), every local config value that went (`remote.<name>.*`, the upstreams of the branches
//! tracking it, `remote.pushDefault`: the entry's `config`, in the file's order) and its
//! symbolic refs (`RemovedRemote`). Undo puts them back; redo removes them again.
//!
//! Use SSH instead (a credential prompt's offer) and Switch back to HTTPS:
//! `git remote set-url`. Config only, as Add remote: not journaled; Switch back is the way back.

use crate::error::{GbError, GbErrorKind, gix_err};
use crate::events::{ChangeKind, OpKind};
use crate::git::{GitCli, GitInvocation};
use crate::journal::{ConfigChange, RemovedRemote, UndoKind};
use crate::write::names::remote_name_error;
use crate::write::{Plan, Pre, Staging, WriteCx, WriteIntent};
use gix::bstr::ByteSlice;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub(crate) struct AddRemote {
    pub name: String,
    pub url: String,
}

/// Why `url` can't be a remote's URL: empty; a leading `-`, which git would read as an option;
/// whitespace or control characters (a pasted line break).
pub fn remote_url_error(url: &str) -> Option<&'static str> {
    if url.is_empty() {
        return Some("Enter the remote's URL");
    }
    if url.starts_with('-') {
        return Some("A remote URL can't start with -");
    }
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Some("A remote URL can't contain spaces or control characters");
    }
    None
}

impl WriteIntent for AddRemote {
    type Outcome = ();
    fn touches_worktree(&self) -> bool {
        false
    }
    fn kind(&self) -> OpKind {
        OpKind::Branch
    }
    /// Never the URL: it may carry credentials.
    fn label(&self) -> String {
        format!("add remote {}", self.name)
    }
    fn undo(&self) -> Option<UndoKind> {
        None
    }
    fn staging(&self) -> Staging {
        Staging::Keep
    }
    async fn plan(&self, pre: &Pre<'_>) -> Result<Plan, GbError> {
        if let Some(why) = remote_name_error(&self.name) {
            return Err(GbError::new(GbErrorKind::InvalidInput, why));
        }
        if let Some(why) = remote_url_error(&self.url) {
            return Err(GbError::new(GbErrorKind::InvalidInput, why));
        }
        let repo = gix::open(pre.root).map_err(crate::error::gix_err)?;
        if repo.remote_names().into_iter().any(|n| n.to_str_lossy() == self.name.as_str()) {
            return Err(GbError::new(
                GbErrorKind::InvalidInput,
                format!("A remote named {} already exists", self.name),
            ));
        }
        Ok(Plan::default())
    }
    async fn run(&self, cx: &mut WriteCx<'_>) -> Result<(), GbError> {
        let inv = cx.git(["remote", "add", "--", self.name.as_str(), self.url.as_str()]);
        cx.run_git(inv).await?;
        cx.touch(ChangeKind::Config);
        Ok(())
    }
}

/// A remote this session switched to SSH (`SwitchRemoteUrl`), by (common dir, remote): the
/// URL it replaced, which never goes to the UI (it may carry a user name or a token), and the
/// SSH URL set, which must still be there to switch back.
pub(crate) type SshSwitched = std::collections::HashMap<(PathBuf, String), (String, String)>;

/// `remote.<name>.url` as the config says it now (`None`: no such remote, or no URL).
fn configured_url(root: &Path, name: &str) -> Result<Option<String>, GbError> {
    let repo = gix::open(root).map_err(gix_err)?;
    Ok(repo.config_snapshot().string(format!("remote.{name}.url").as_str()).map(|v| v.to_str_lossy().into_owned()))
}

fn is_ssh_url(url: &str) -> bool {
    let scp = !url.contains("://") && crate::remotes::parse_remote_url(url).is_some();
    scp || (url.get(..6).is_some_and(|s| s.eq_ignore_ascii_case("ssh://"))
        && crate::remotes::parse_remote_url(url).is_some())
}

fn is_https_url(url: &str) -> bool {
    url.get(..8).is_some_and(|s| s.eq_ignore_ascii_case("https://"))
}

/// Points remote `name` at `ssh` (the SSH URL a prompt offered), or with `None`, back at the
/// HTTPS URL this session's switch replaced.
pub(crate) struct SwitchRemoteUrl {
    pub name: String,
    pub ssh: Option<String>,
}

impl SwitchRemoteUrl {
    fn switched(&self, api: &crate::api::Api, common: &Path) -> Option<(String, String)> {
        api.ssh_switched
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(common.to_path_buf(), self.name.clone()))
            .cloned()
    }
}

impl WriteIntent for SwitchRemoteUrl {
    type Outcome = ();
    fn touches_worktree(&self) -> bool {
        false
    }
    fn kind(&self) -> OpKind {
        OpKind::Branch
    }
    /// Never a URL: the HTTPS one may carry credentials.
    fn label(&self) -> String {
        match self.ssh {
            Some(_) => format!("use SSH for remote {}", self.name),
            None => format!("switch remote {} back to HTTPS", self.name),
        }
    }
    fn undo(&self) -> Option<UndoKind> {
        None
    }
    fn staging(&self) -> Staging {
        Staging::Keep
    }
    async fn plan(&self, pre: &Pre<'_>) -> Result<Plan, GbError> {
        let current = configured_url(pre.root, &self.name)?
            .ok_or_else(|| GbError::new(GbErrorKind::NotFound, format!("No remote {}", self.name)))?;
        match &self.ssh {
            Some(url) => {
                if let Some(why) = remote_url_error(url) {
                    return Err(GbError::new(GbErrorKind::InvalidInput, why));
                }
                if !is_ssh_url(url) {
                    return Err(GbError::new(GbErrorKind::InvalidInput, format!("{url} isn't an SSH URL")));
                }
                if !is_https_url(&current) {
                    return Err(GbError::stale(format!("{} doesn't use HTTPS any more", self.name)));
                }
            }
            None => {
                let (_, ssh) = self.switched(pre.api, &pre.h.common_dir).ok_or_else(|| {
                    GbError::new(
                        GbErrorKind::InvalidInput,
                        format!("{} wasn't switched to SSH in this session", self.name),
                    )
                })?;
                if current != ssh {
                    return Err(GbError::stale(format!("{}'s URL changed since it was switched to SSH", self.name)));
                }
            }
        }
        Ok(Plan::default())
    }
    async fn run(&self, cx: &mut WriteCx<'_>) -> Result<(), GbError> {
        let key = (cx.h.common_dir.clone(), self.name.clone());
        let previous = configured_url(cx.root, &self.name)?.unwrap_or_default();
        let to = match &self.ssh {
            Some(url) => url.clone(),
            None => self
                .switched(cx.api, &cx.h.common_dir)
                .map(|(https, _)| https)
                .ok_or_else(|| GbError::stale(format!("{} wasn't switched to SSH in this session", self.name)))?,
        };
        let inv = cx.git(["remote", "set-url", "--", self.name.as_str(), to.as_str()]);
        cx.run_git(inv).await?;
        cx.touch(ChangeKind::Config);
        let mut switched = cx.api.ssh_switched.lock().unwrap_or_else(|e| e.into_inner());
        match &self.ssh {
            Some(url) => switched.insert(key, (previous, url.clone())),
            None => switched.remove(&key),
        };
        Ok(())
    }
}

pub(crate) struct RemoveRemote {
    pub name: String,
}

/// The repository's own config (`git config --local --list`), key and value, in file order. A read.
async fn local_config(cli: &GitCli, root: &Path) -> Result<Vec<(String, String)>, GbError> {
    let out = cli.run(GitInvocation::new(root, ["config", "--local", "--null", "--list"])).await?;
    Ok(parse_config_list(&out.stdout))
}

/// `--null --list` records (`key\nvalue\0`). A key written with no value (`prune`, no `=`) comes
/// as `key\0`: git reads it as true, and that's what replay writes back.
fn parse_config_list(raw: &[u8]) -> Vec<(String, String)> {
    raw.split(|b| *b == 0)
        .filter(|r| !r.is_empty())
        .map(|r| {
            let r = String::from_utf8_lossy(r);
            let (k, v) = r.split_once('\n').unwrap_or((r.as_ref(), "true"));
            (k.to_string(), v.to_string())
        })
        .collect()
}

/// A `remote.<name>.<var>` key of exactly this remote (not of `<name>.x`).
fn is_remote_key(key: &str, name: &str) -> bool {
    key.strip_prefix("remote.")
        .and_then(|k| k.strip_prefix(name))
        .and_then(|k| k.strip_prefix('.'))
        .is_some_and(|var| !var.is_empty() && !var.contains('.'))
}

/// Whether the repository's own config has a `[remote "<name>"]` header (empty or not): the
/// name is matched exactly and case-sensitively, as git does.
fn has_section(root: &Path, name: &str) -> bool {
    let Ok(repo) = gix::open(root) else { return false };
    let Ok(text) = std::fs::read_to_string(repo.common_dir().join("config")) else { return false };
    text.lines().any(|l| {
        let Some(inner) = l.trim().strip_prefix('[').and_then(|l| l.split_once(']')).map(|(i, _)| i.trim()) else {
            return false;
        };
        let Some(rest) = inner.strip_prefix("remote").map(str::trim_start) else { return false };
        let Some(q) = rest.strip_prefix('"').and_then(|r| r.strip_suffix('"')) else { return false };
        q == name
    })
}

/// A key `git remote remove <name>` may change: the remote's own, a branch's upstream or push
/// remote, `remote.pushDefault`. Anything else that changed meanwhile isn't the removal's, and
/// Undo leaves it alone.
fn removal_key(key: &str, name: &str) -> bool {
    is_remote_key(key, name)
        || key == "remote.pushdefault"
        || (key.starts_with("branch.") && [".remote", ".merge", ".pushremote"].iter().any(|v| key.ends_with(v)))
}

/// Every key whose values differ, in `before`'s file order (a key only in `after` last): undo
/// re-adds them in that order, each key's values in theirs.
fn config_changes(before: &[(String, String)], after: &[(String, String)]) -> Vec<ConfigChange> {
    let group = |list: &[(String, String)]| {
        let (mut order, mut map) = (Vec::<String>::new(), BTreeMap::<String, Vec<String>>::new());
        for (k, v) in list {
            if !map.contains_key(k) {
                order.push(k.clone());
            }
            map.entry(k.clone()).or_default().push(v.clone());
        }
        (order, map)
    };
    let ((order, old), (later, new)) = (group(before), group(after));
    order
        .iter()
        .chain(later.iter().filter(|k| !old.contains_key(*k)))
        .filter_map(|k| {
            let (o, n) = (old.get(k).cloned().unwrap_or_default(), new.get(k).cloned().unwrap_or_default());
            (o != n).then(|| ConfigChange { key: k.clone(), old: o, new: n })
        })
        .collect()
}

/// The refs under `refs/remotes/`: the direct ones' oids, the symbolic ones' targets.
type TrackingRefs = (BTreeMap<String, String>, BTreeMap<String, String>);
fn tracking_refs(root: &Path) -> Result<TrackingRefs, GbError> {
    let repo = gix::open(root).map_err(gix_err)?;
    let (mut direct, mut symbolic) = (BTreeMap::new(), BTreeMap::new());
    for r in repo.references().map_err(gix_err)?.all().map_err(gix_err)? {
        let r = r.map_err(|e| GbError::other(format!("reading refs: {e}")))?;
        let name = r.name().as_bstr().to_str_lossy().into_owned();
        if !name.starts_with("refs/remotes/") {
            continue;
        }
        match r.target() {
            gix::refs::TargetRef::Object(id) => direct.insert(name, id.to_string()),
            gix::refs::TargetRef::Symbolic(t) => symbolic.insert(name, t.as_bstr().to_str_lossy().into_owned()),
        };
    }
    Ok((direct, symbolic))
}

impl WriteIntent for RemoveRemote {
    type Outcome = ();
    fn touches_worktree(&self) -> bool {
        false
    }
    fn kind(&self) -> OpKind {
        OpKind::Branch
    }
    fn label(&self) -> String {
        format!("remove remote {}", self.name)
    }
    fn undo(&self) -> Option<UndoKind> {
        Some(UndoKind::MoveRefs)
    }
    fn staging(&self) -> Staging {
        Staging::Keep
    }
    async fn plan(&self, pre: &Pre<'_>) -> Result<Plan, GbError> {
        let config = local_config(&pre.api.cli, pre.root).await?;
        if config.iter().any(|(k, _)| is_remote_key(k, &self.name)) {
            return Ok(Plan::default());
        }
        // Every scope, includes followed: git can't remove a remote it didn't read from here.
        let all = pre.api.cli.run(GitInvocation::new(pre.root, ["config", "--null", "--list"])).await?;
        if parse_config_list(&all.stdout).iter().any(|(k, _)| is_remote_key(k, &self.name)) {
            return Err(GbError::new(
                GbErrorKind::InvalidInput,
                format!("{} is defined outside this repository's config; remove it there", self.name),
            ));
        }
        // A stale remote (an earlier tool's partial removal): tracking refs or an empty section left.
        let (direct, symbolic) = tracking_refs(pre.root)?;
        let prefix = format!("refs/remotes/{}/", self.name);
        if direct.keys().chain(symbolic.keys()).any(|n| n.starts_with(&prefix)) || has_section(pre.root, &self.name) {
            return Ok(Plan::default());
        }
        Err(GbError::new(GbErrorKind::NotFound, format!("No remote {}", self.name)))
    }
    async fn run(&self, cx: &mut WriteCx<'_>) -> Result<(), GbError> {
        let config_before = local_config(&cx.api.cli, cx.root).await?;
        let (direct_before, symbolic_before) = tracking_refs(cx.root)?;
        let stale = !config_before.iter().any(|(k, _)| is_remote_key(k, &self.name));
        let mut ran: Result<(), GbError> = Ok(());
        if stale {
            // No `git remote remove` (it says "No such remote"): do its three parts by hand.
            ran = self.remove_stale(cx, &config_before, &direct_before, &symbolic_before).await;
        }
        if !stale {
            // `--`: a name git would read as an option is a name.
            let inv = cx.git(["remote", "remove", "--", self.name.as_str()]);
            ran = cx.run_git(inv).await.map(|_| ());
        }
        // What git did, done or failed half-way: the entry records it (a partial change keeps it).
        let config_after = local_config(&cx.api.cli, cx.root).await?;
        let (direct_after, symbolic_after) = tracking_refs(cx.root)?;
        cx.watch_refs(
            direct_before.into_iter().filter(|(n, _)| !direct_after.contains_key(n)).map(|(n, oid)| (n, Some(oid))),
        );
        let symrefs: Vec<(String, String)> =
            symbolic_before.into_iter().filter(|(n, _)| !symbolic_after.contains_key(n)).collect();
        if !symrefs.is_empty() {
            cx.partial = true;
        }
        let name = self.name.clone();
        cx.edit_entry(|e| e.removed_remote = Some(RemovedRemote { name, symrefs }))?;
        let name = &self.name;
        cx.record_config(
            config_changes(&config_before, &config_after).into_iter().filter(|c| removal_key(&c.key, name)).collect(),
        )?;
        cx.touch(ChangeKind::Refs);
        cx.touch(ChangeKind::Config);
        ran
    }
}

impl RemoveRemote {
    /// A stale remote's removal: its tracking refs (symbolic, then direct), the empty section
    /// header, and the upstream and push settings that name it.
    async fn remove_stale(
        &self,
        cx: &mut WriteCx<'_>,
        config: &[(String, String)],
        direct: &BTreeMap<String, String>,
        symbolic: &BTreeMap<String, String>,
    ) -> Result<(), GbError> {
        let prefix = format!("refs/remotes/{}/", self.name);
        for n in symbolic.keys().filter(|n| n.starts_with(&prefix)) {
            let inv = cx.git(["symbolic-ref", "--delete", n.as_str()]);
            cx.run_git(inv).await?;
        }
        for n in direct.keys().filter(|n| n.starts_with(&prefix)) {
            let inv = cx.git(["update-ref", "-d", n.as_str()]);
            cx.run_git(inv).await?;
        }
        if has_section(cx.root, &self.name) {
            let section = format!("remote.{}", self.name);
            let inv = cx.git(["config", "--local", "--remove-section", section.as_str()]);
            cx.run_git(inv).await?;
        }
        let mut unset: Vec<String> = Vec::new();
        for (k, _) in config.iter().filter(|(_, v)| *v == self.name) {
            if k == "remote.pushdefault" {
                unset.push(k.clone());
            } else if let Some(b) = k.strip_suffix(".remote").filter(|b| b.starts_with("branch.")) {
                unset.push(k.clone());
                unset.push(format!("{b}.merge"));
            } else if k.starts_with("branch.") && k.ends_with(".pushremote") {
                unset.push(k.clone());
            }
        }
        unset.sort();
        unset.dedup();
        for k in unset {
            let inv = cx.git(["config", "--local", "--unset-all", k.as_str()]);
            cx.run_git(inv).await?;
        }
        Ok(())
    }
}

/// Undo's refusals, before anything is written: undo needs the name free (a remote added since
/// under it would get this one's settings mixed in), redo needs the remote still there. Every
/// recorded key must still hold what the removal (or its undo) left: the replay would overwrite
/// an upstream set since without a word.
pub(crate) async fn check_removed_remote(
    cli: &GitCli,
    root: &Path,
    removed: &RemovedRemote,
    config: &[ConfigChange],
    undo: bool,
) -> Result<(), GbError> {
    let now = local_config(cli, root).await?;
    let exists = now.iter().any(|(k, _)| is_remote_key(k, &removed.name));
    // A stale remote's removal recorded no `remote.<name>.*` key: redo has no config to look for.
    let stale = !config.iter().any(|c| is_remote_key(&c.key, &removed.name));
    match (undo, exists) {
        (false, false) if stale => {}
        (true, true) => {
            return Err(GbError::new(
                GbErrorKind::InvalidInput,
                format!("A remote named {} exists again; remove it to undo", removed.name),
            ));
        }
        (false, false) => {
            return Err(GbError::new(
                GbErrorKind::InvalidInput,
                format!("The remote {} is gone already", removed.name),
            ));
        }
        _ => {}
    }
    for c in config {
        let values: Vec<&String> = now.iter().filter(|(k, _)| *k == c.key).map(|(_, v)| v).collect();
        let left = if undo { &c.new } else { &c.old };
        if values != left.iter().collect::<Vec<_>>() {
            let since = if undo { "removed" } else { "restored" };
            return Err(GbError::new(
                GbErrorKind::InvalidInput,
                format!("{} changed since the remote was {since}", c.key),
            ));
        }
    }
    Ok(())
}

/// Undo or redo of a removed remote's symbolic refs (its refs and config are the entry's moves and
/// config changes). Undo creates each one only where nothing is now; redo deletes each one still
/// pointing where it did.
pub(crate) async fn replay_symrefs(cx: &mut WriteCx<'_>, removed: &RemovedRemote, undo: bool) -> Result<(), GbError> {
    let (direct, symbolic) = tracking_refs(cx.root)?;
    for (name, target) in &removed.symrefs {
        if undo {
            if direct.contains_key(name) || symbolic.contains_key(name) {
                continue;
            }
            let inv = cx.git(["symbolic-ref", "-m", "undo: remove remote", name.as_str(), target.as_str()]);
            cx.run_git(inv).await?;
        } else if symbolic.get(name) == Some(target) {
            let inv = cx.git(["symbolic-ref", "--delete", name.as_str()]);
            cx.run_git(inv).await?;
        }
        cx.touch(ChangeKind::Refs);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
