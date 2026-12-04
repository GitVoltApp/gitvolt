//! Submodules, for repositories that use them: which worktrees use them (the UI offers its
//! submodule actions only there), `git submodule status`, for the "Open in a tab" picker, and the
//! sidebar's Submodules section (`sidebar_items`). The writes (update, sync, add, remove) are
//! `write::submodules`.

use crate::api::Api;
use crate::error::{GbError, gix_err};
use crate::git::GitInvocation;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use ts_rs::TS;

/// One line of `git submodule status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum SubmoduleStatus {
    /// Checked out at the recorded commit (` `).
    Current,
    /// Checked out at another commit (`+`).
    NewCommits,
    /// Not initialised (`-`).
    Uninitialized,
    /// Conflicted in the index (`U`).
    Conflicted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SubmoduleInfo {
    /// Relative to the worktree.
    pub path: String,
    /// The commit checked out, or the one recorded when it isn't initialised.
    pub commit: String,
    pub status: SubmoduleStatus,
}

/// A submodule in the sidebar's Submodules section: a gitlink of the worktree's index, what
/// `.gitmodules` says of it, and what's checked out there.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SubmoduleItem {
    /// Relative to the worktree.
    pub path: String,
    /// Its name in `.gitmodules` (`submodule.<name>`); the path when it has no entry there.
    pub name: String,
    /// `.gitmodules`' URL, credentials removed; `None` without an entry.
    pub url: Option<String>,
    /// The commit the index records (our side while it's conflicted).
    pub recorded: String,
    /// The commit checked out in it; `None` when it isn't initialised.
    pub head: Option<String>,
    /// The branch checked out in it, when it's on one.
    pub branch: Option<String>,
    pub status: SubmoduleStatus,
}

#[cfg(test)]
thread_local! {
    /// The repositories `open` opened on this thread.
    static OPENED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// `gix::open` of `dir` (counted in tests: the sidebar's read opens nothing in a repository
/// without submodules).
fn open(dir: &Path) -> Option<gix::Repository> {
    #[cfg(test)]
    OPENED.with(|n| n.set(n.get() + 1));
    gix::open(dir).ok()
}

/// The repository checked out at `path` in `root`: `gix::open` of that folder alone (never a
/// discovery up to the superproject), and never through a symlink.
pub(crate) fn open_checkout(root: &Path, path: &str) -> Option<gix::Repository> {
    let dir = crate::blob::safe_join(root, path).ok()?;
    if !std::fs::symlink_metadata(&dir).ok()?.is_dir() {
        return None;
    }
    open(&dir)
}

/// The `sidebar` read's submodules of each checked-out worktree in `roots` (canonical paths),
/// keyed by path; a worktree without any isn't listed. `repo` is the handle already open on
/// `here`, one of `roots`. Cheap without submodules: `here`'s gitlinks come from `repo`'s index
/// (gix keeps it, read again only once it changes), and a linked worktree is opened only when it
/// has a `.gitmodules` (so its gitlinks without one, an embedded repository staged by hand,
/// aren't listed). Each submodule's checkout is opened for its HEAD. `seen` records what was
/// listed. Call it off the runtime.
pub fn sidebar_by_worktree(
    repo: &gix::Repository,
    here: &Path,
    roots: Vec<PathBuf>,
    seen: &Seen,
) -> BTreeMap<String, Vec<SubmoduleItem>> {
    let mut out = BTreeMap::new();
    for root in roots {
        let items = worktree_items(repo, here, &root);
        seen.note(&root, &items);
        if !items.is_empty() {
            out.insert(root.display().to_string(), items);
        }
    }
    out
}

/// One worktree's submodules, as `sidebar_by_worktree` reads them.
fn worktree_items(repo: &gix::Repository, here: &Path, root: &Path) -> Vec<SubmoduleItem> {
    if root == here {
        sidebar_items(repo, root)
    } else if has_gitmodules(root) {
        open(root).map(|r| sidebar_items(&r, root)).unwrap_or_default()
    } else {
        Vec::new()
    }
}

fn has_gitmodules(root: &Path) -> bool {
    std::fs::symlink_metadata(root.join(".gitmodules")).is_ok()
}

/// What the sidebar last listed of each worktree's submodules (a digest per canonical root, none
/// when it listed none), so `repoChanged` says `submodules` only when that changed: a gitlink in
/// the index, `.gitmodules`, or a submodule's checked-out commit.
#[derive(Debug, Default)]
pub struct Seen(Mutex<HashMap<PathBuf, u64>>);

impl Seen {
    /// Records `items` as `root`'s listing; `true` when it differs from the one before.
    fn note(&self, root: &Path, items: &[SubmoduleItem]) -> bool {
        let digest = (!items.is_empty()).then(|| {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            items.hash(&mut h);
            h.finish()
        });
        let mut seen = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let before = match digest {
            Some(d) => seen.insert(root.to_path_buf(), d),
            None => seen.remove(root),
        };
        before != digest
    }

    /// Whether the submodules of any of `roots` (`repo` open on `here`, as for
    /// `sidebar_by_worktree`) changed since they were last listed or checked; records them as
    /// they are now. A worktree without a `.gitmodules` that had none isn't read at all, so an
    /// ordinary repository's index and file changes cost a stat each. Call it off the runtime.
    pub fn check(&self, repo: &gix::Repository, here: &Path, roots: &[PathBuf]) -> bool {
        let mut changed = false;
        for root in roots {
            let listed = self.0.lock().unwrap_or_else(|e| e.into_inner()).contains_key(root);
            if listed || has_gitmodules(root) {
                changed |= self.note(root, &worktree_items(repo, here, root));
            }
        }
        changed
    }
}

/// The sidebar's submodules of the worktree `repo` is opened on (`root`), by path. In process,
/// no git spawned: the index's gitlinks, `.gitmodules`, and each checkout's HEAD. Empty when it
/// uses none. Reads the index: call it off the runtime.
pub fn sidebar_items(repo: &gix::Repository, root: &Path) -> Vec<SubmoduleItem> {
    let Ok(index) = repo.index_or_empty() else { return Vec::new() };
    // Path → recorded commit and whether it's conflicted; a conflict's side 2 ("ours") is recorded.
    let mut links: std::collections::BTreeMap<String, (String, bool)> = std::collections::BTreeMap::new();
    for e in index.entries().iter().filter(|e| e.mode == gix::index::entry::Mode::COMMIT) {
        let stage = e.stage_raw();
        let slot = links.entry(e.path(&index).to_string()).or_insert_with(|| (e.id.to_string(), false));
        if stage != 0 {
            slot.1 = true;
            if stage == 2 {
                slot.0 = e.id.to_string();
            }
        }
    }
    if links.is_empty() {
        return Vec::new();
    }
    let declared: Vec<(String, String, Option<String>)> = repo
        .submodules()
        .ok()
        .flatten()
        .map(|subs| {
            subs.filter_map(|s| {
                Some((
                    s.path().ok()?.to_string(),
                    s.name().to_string(),
                    s.url().ok().map(|u| crate::redact::redact(&u.to_bstring().to_string())),
                ))
            })
            .collect()
        })
        .unwrap_or_default();
    links
        .into_iter()
        .map(|(path, (recorded, conflicted))| {
            let entry = declared.iter().find(|(p, _, _)| *p == path);
            let checkout = open_checkout(root, &path);
            let head = checkout.as_ref().and_then(|r| r.head_id().ok()).map(|id| id.to_string());
            let branch = checkout.as_ref().and_then(|r| r.head_name().ok().flatten()).map(|n| n.shorten().to_string());
            let status = if conflicted {
                SubmoduleStatus::Conflicted
            } else {
                match &head {
                    None => SubmoduleStatus::Uninitialized,
                    Some(h) if *h == recorded => SubmoduleStatus::Current,
                    Some(_) => SubmoduleStatus::NewCommits,
                }
            };
            SubmoduleItem {
                name: entry.map_or_else(|| path.clone(), |(_, n, _)| n.clone()),
                url: entry.and_then(|(_, _, u)| u.clone()),
                path,
                recorded,
                head,
                branch,
                status,
            }
        })
        .collect()
}

/// The gitlinks in `root`'s index: each path, with the commit it records.
pub(crate) fn gitlinks(root: &Path) -> Result<Vec<(String, String)>, GbError> {
    let repo = gix::open(root).map_err(gix_err)?;
    let index = repo.index_or_empty().map_err(gix_err)?;
    Ok(index
        .entries()
        .iter()
        .filter(|e| e.mode == gix::index::entry::Mode::COMMIT)
        .map(|e| (e.path(&index).to_string(), e.id.to_string()))
        .collect())
}

/// A worktree that uses submodules (a `.gitmodules` file or a gitlink in its index).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SubmoduleSupport {
    /// Gitlinks `.gitmodules` doesn't map (an embedded repository added without one): git's
    /// submodule commands refuse the whole worktree while there's one.
    pub unmapped: Vec<String>,
}

/// `support` already read, by worktree, with the stamps of its index and `.gitmodules` taken
/// before: the RepoInfo every tab on a repository asks for at open and after each refs change
/// reads each worktree's index again only once it changed (git replaces it whole on a write).
type Known = HashMap<PathBuf, ([Option<crate::api::FileStamp>; 2], Option<SubmoduleSupport>)>;
static SUPPORT: std::sync::LazyLock<Mutex<Known>> = std::sync::LazyLock::new(Mutex::default);
/// `SUPPORT`'s bound: past it, it starts over.
const SUPPORT_MAX: usize = 512;

/// Whether the worktree at `root` uses submodules, and which of its gitlinks git's submodule
/// commands can't handle. `None`: it uses none. May read the index: call it off the runtime.
pub fn support(root: &Path) -> Option<SubmoduleSupport> {
    let Some(index) = crate::worktree::git_dir_of(root).map(|d| d.join("index")) else { return read_support(root) };
    let stamps = [crate::api::file_stamp(&index), crate::api::file_stamp(&root.join(".gitmodules"))];
    let known = SUPPORT.lock().unwrap_or_else(|e| e.into_inner()).get(root).cloned();
    if let Some((_, value)) = known.filter(|(before, _)| *before == stamps) {
        return value;
    }
    let value = read_support(root);
    let mut known = SUPPORT.lock().unwrap_or_else(|e| e.into_inner());
    if known.len() >= SUPPORT_MAX {
        known.clear();
    }
    known.insert(root.to_path_buf(), (stamps, value.clone()));
    value
}

fn read_support(root: &Path) -> Option<SubmoduleSupport> {
    let repo = gix::open(root).ok()?;
    let index = repo.index_or_empty().ok()?;
    let links: Vec<String> = index
        .entries()
        .iter()
        .filter(|e| e.mode == gix::index::entry::Mode::COMMIT)
        .map(|e| e.path(&index).to_string())
        .collect();
    if links.is_empty() && !root.join(".gitmodules").is_file() {
        return None;
    }
    let mapped: Vec<String> = repo
        .submodules()
        .ok()
        .flatten()
        .map(|subs| subs.filter_map(|s| s.path().ok().map(|p| p.to_string())).collect())
        .unwrap_or_default();
    Some(SubmoduleSupport { unmapped: links.into_iter().filter(|p| !mapped.contains(p)).collect() })
}

/// `git submodule status` lines, matched to the gitlinks' `paths` (the line's text after the
/// commit is the path, then git's ` (describe)` when there is one): a state character, the
/// commit, the path. A line no gitlink matches is left out.
pub fn parse_status(out: &str, paths: &[String]) -> Vec<SubmoduleInfo> {
    out.lines()
        .filter_map(|line| {
            let status = match line.chars().next()? {
                ' ' => SubmoduleStatus::Current,
                '+' => SubmoduleStatus::NewCommits,
                '-' => SubmoduleStatus::Uninitialized,
                'U' => SubmoduleStatus::Conflicted,
                _ => return None,
            };
            let (commit, rest) = line[1..].split_once(' ')?;
            let path = paths
                .iter()
                .filter(|p| rest == p.as_str() || rest.strip_prefix(p.as_str()).is_some_and(|d| d.starts_with(" (")))
                .max_by_key(|p| p.len())?;
            Some(SubmoduleInfo { path: path.clone(), commit: commit.to_string(), status })
        })
        .collect()
}

impl Api {
    /// `git submodule status` in `worktree`, one entry per gitlink of its index. A read: git
    /// takes no optional lock.
    pub(crate) async fn submodules(&self, repo: u32, worktree: &str) -> Result<Vec<SubmoduleInfo>, GbError> {
        let h = self.handle(repo)?;
        let root = self.worktree_dir(&h, worktree).await?;
        let r = root.clone();
        let paths: Vec<String> =
            crate::api::blocking(move || gitlinks(&r)).await?.into_iter().map(|(p, _)| p).collect();
        let out = self.cli.run(GitInvocation::new(&root, ["submodule", "status"])).await?;
        Ok(parse_status(&String::from_utf8_lossy(&out.stdout), &paths))
    }
}

#[cfg(test)]
mod tests;
