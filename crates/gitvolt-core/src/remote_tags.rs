//! What each remote's tags are. git keeps no remote-tracking refs for tags, so after a fetch the
//! core asks every remote it fetched for its tag list (`git ls-remote --tags <remote>`, through
//! the same askpass, environment and redaction as the fetch), and a tag push or delete through
//! GitVolt updates the list it changed, without another request. The graph's tag chips show it
//! (`gitvolt_graph::RefLabel::tag_remotes`).
//!
//! Kept per repository, by canonical common dir, so every tab of it shares one: in memory, and in
//! `<data>/remote-tags/<first 16 hex of sha256(common dir)>.json` (0600, in a 0700 directory),
//! beside the rewrite marks, so a restart shows the last known state at once, as git keeps
//! remote-tracking branches across one. It's a cache: a lost or corrupt file only means "unknown"
//! until the next fetch.
//!
//! A background fetch that changed no ref lists a remote again only when its list is older than
//! `STALE_AFTER` (or wasn't listed this session): a tag created on the remote arrives with the
//! fetch (git follows tags to the commits it fetches), which changes a ref, so what can go
//! unseen that long is a tag deleted or moved on the remote. The chips' source icons and the tag
//! menu's push/delete entries show it a little late; a push or delete still asks the remote
//! itself, so nothing acts on a stale list. A user's fetch or pull always lists.

use crate::api::{Api, RepoHandle};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

/// One remote's tags: name → the commit it peels to (full hex).
pub(crate) type TagList = BTreeMap<String, String>;
/// Each remote whose tags are known → its tags.
pub(crate) type Known = BTreeMap<String, TagList>;

/// `git ls-remote --tags` output as tag → commit: an annotated tag's peeled line (`<tag>^{}`)
/// wins over its own (the tag object's), whichever order they come in.
pub(crate) fn parse_ls_remote(out: &str) -> TagList {
    let mut tags = TagList::new();
    let mut peeled: Vec<(String, String)> = Vec::new();
    for line in out.lines() {
        let Some((oid, name)) = line.split_once('\t') else { continue };
        let Some(name) = name.trim_end().strip_prefix("refs/tags/") else { continue };
        if oid.len() < 40 || !oid.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        match name.strip_suffix("^{}") {
            Some(tag) => peeled.push((tag.to_string(), oid.to_ascii_lowercase())),
            None => {
                tags.entry(name.to_string()).or_insert_with(|| oid.to_ascii_lowercase());
            }
        }
    }
    for (tag, oid) in peeled {
        tags.insert(tag, oid);
    }
    tags
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct File {
    version: u32,
    remotes: Known,
}

const VERSION: u32 = 1;

/// How old a remote's list may get before a background fetch that changed nothing lists it again.
pub(crate) const STALE_AFTER: Duration = Duration::from_secs(15 * 60);

/// The known remote tags of every open repository (`Api::remote_tags`): a repository let go
/// drops its own (`forget`), read back from its file when it opens again. Shared, not copied, by
/// each graph build that reads them.
#[derive(Default)]
pub(crate) struct RemoteTags {
    repos: Mutex<HashMap<PathBuf, Arc<Known>>>,
    /// When each (common dir, remote) was last listed this session.
    listed: Mutex<HashMap<(PathBuf, String), Instant>>,
}

fn file_of(data_dir: &Path, common_dir: &Path) -> PathBuf {
    let common = crate::platform::fs::canonicalize(common_dir).unwrap_or_else(|_| common_dir.to_path_buf());
    let name = &crate::journal::JournalStore::hex(&Sha256::digest(common.as_os_str().as_encoded_bytes()))[..16];
    data_dir.join("remote-tags").join(format!("{name}.json"))
}

fn load(path: &Path) -> Known {
    std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice::<File>(&b).ok())
        .filter(|f| f.version == VERSION)
        .map(|f| f.remotes)
        .unwrap_or_default()
}

fn save(data_dir: &Path, path: &Path, known: &Known) -> Result<(), crate::error::GbError> {
    crate::paths::private_dir(data_dir)?;
    if let Some(dir) = path.parent() {
        crate::paths::private_dir(dir)?;
    }
    let bytes = serde_json::to_vec(&File { version: VERSION, remotes: known.clone() })
        .map_err(|e| crate::error::GbError::other(format!("remote tags: {e}")))?;
    crate::journal::write_private(path, &bytes)
}

impl RemoteTags {
    /// The repository's known remote tags (read from its file the first time).
    pub(crate) fn get(&self, data_dir: &Path, common_dir: &Path) -> Arc<Known> {
        let mut repos = self.repos.lock().unwrap_or_else(|e| e.into_inner());
        repos.entry(common_dir.to_path_buf()).or_insert_with(|| Arc::new(load(&file_of(data_dir, common_dir)))).clone()
    }

    /// Runs `f` on them, saving them if it changed them: whether it did.
    pub(crate) fn update(&self, data_dir: &Path, common_dir: &Path, f: impl FnOnce(&mut Known)) -> bool {
        let mut repos = self.repos.lock().unwrap_or_else(|e| e.into_inner());
        let path = file_of(data_dir, common_dir);
        let known = repos.entry(common_dir.to_path_buf()).or_insert_with(|| Arc::new(load(&path)));
        let mut next = Known::clone(known);
        f(&mut next);
        let changed = next != **known;
        if changed {
            if let Err(e) = save(data_dir, &path, &next) {
                tracing::warn!("couldn't save the remotes' tags to {}: {}", path.display(), e.message);
            }
            *known = Arc::new(next);
        }
        changed
    }

    /// The repository was let go: its tags leave memory (its file keeps them). When it was
    /// listed stays, so opening it again doesn't list every remote at once.
    pub(crate) fn forget(&self, common_dir: &Path) {
        let gone = self.repos.lock().unwrap_or_else(|e| e.into_inner()).remove(common_dir);
        drop(gone);
    }

    /// How many repositories' tags are in memory.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.repos.lock().unwrap().len()
    }

    /// Notes `remote`'s list as listed at `at`.
    fn mark_listed(&self, common_dir: &Path, remote: &str, at: Instant) {
        self.listed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert((common_dir.to_path_buf(), remote.to_string()), at);
    }

    /// Moves every remote's last listing `by` into the past.
    #[cfg(test)]
    fn age(&self, by: Duration) {
        for at in self.listed.lock().unwrap().values_mut() {
            *at = at.checked_sub(by).expect("an instant that far back");
        }
    }

    /// Those of `remotes` not listed this session, or not since `STALE_AFTER` before `now`.
    pub(crate) fn stale(&self, common_dir: &Path, remotes: Vec<String>, now: Instant) -> Vec<String> {
        let listed = self.listed.lock().unwrap_or_else(|e| e.into_inner());
        remotes
            .into_iter()
            .filter(|r| {
                listed
                    .get(&(common_dir.to_path_buf(), r.clone()))
                    .is_none_or(|at| now.saturating_duration_since(*at) >= STALE_AFTER)
            })
            .collect()
    }
}

/// The remotes `git fetch --all` fetches, in its order: each one with a URL and without
/// `remote.<name>.skipFetchAll`.
pub(crate) fn fetch_all_remotes(workdir: &Path) -> Vec<String> {
    let Ok(repo) = gix::open(workdir) else { return Vec::new() };
    let config = repo.config_snapshot();
    crate::remotes::remote_names_in_order(&repo)
        .into_iter()
        .filter(|r| !config.boolean(format!("remote.{r}.skipFetchAll").as_str()).unwrap_or(false))
        .filter(|r| crate::remotes::remote_url(&repo, r, gix::remote::Direction::Fetch).is_some())
        .collect()
}

/// Each local tag (or only `only`) and the commit it peels to.
pub(crate) fn local_tags(root: &Path, only: Option<&str>) -> Vec<(String, String)> {
    let Ok(repo) = gix::open(root) else { return Vec::new() };
    let Ok(platform) = repo.references() else { return Vec::new() };
    let Ok(refs) = platform.prefixed(b"refs/tags/".as_slice()) else { return Vec::new() };
    refs.flatten()
        .filter_map(|mut r| {
            let name = r.name().as_bstr().to_string().strip_prefix("refs/tags/")?.to_string();
            if only.is_some_and(|o| o != name) {
                return None;
            }
            let commit = r.peel_to_id().ok()?.detach().to_string();
            Some((name, commit))
        })
        .collect()
}

impl Api {
    /// Repository `h`'s known remote tags, for the graph (`BuildOptions::remote_tags`).
    pub(crate) fn known_remote_tags(&self, h: &RepoHandle) -> Arc<Known> {
        self.remote_tags.get(&self.data_dir, &h.common_dir)
    }

    /// After a fetch of `remotes`: each one's tag list, from `git ls-remote --tags`, run as the
    /// fetch runs git (no `ext::`, detached, askpass) and cancelled with it (`cancel`). It never
    /// prompts: it runs under an op of its own that isn't interactive, so a remote whose
    /// credentials nothing supplies without asking (the fetch just asked) stays as it was. A
    /// failed listing keeps that remote's last known list, and is only logged: it never fails
    /// the fetch. Whether anything changed.
    pub(crate) async fn refresh_remote_tags(
        &self,
        h: &RepoHandle,
        repo: u32,
        remotes: &[String],
        cancel: &CancellationToken,
    ) -> bool {
        if remotes.is_empty() {
            return false;
        }
        let quiet = self.ops.begin(crate::events::OpKind::Fetch, Some(repo), false);
        let mut listed = Vec::new();
        for remote in remotes {
            if cancel.is_cancelled() {
                break;
            }
            let args =
                crate::netops::NO_EXT.into_iter().chain(["ls-remote", "--tags", "--end-of-options", remote.as_str()]);
            let inv = crate::git::GitInvocation::new(&h.workdir, args)
                .timeout(None)
                .cancel(cancel.clone())
                .detach_terminal()
                .envs(self.net_env(quiet.id));
            match self.cli.run(inv).await {
                Ok(out) => {
                    self.remote_tags.mark_listed(&h.common_dir, remote, Instant::now());
                    listed.push((remote.clone(), parse_ls_remote(&String::from_utf8_lossy(&out.stdout))));
                }
                Err(e) => {
                    tracing::warn!("couldn't list {remote}'s tags after a fetch: {}", crate::redact::redact(&e.message))
                }
            }
        }
        self.remote_tags.update(&self.data_dir, &h.common_dir, |known| known.extend(listed))
    }

    /// A tag push or delete through GitVolt succeeded: on `remote`, each tag now peels to its
    /// commit (`None`: it's gone). Only a remote whose list is known: an unknown one stays
    /// unknown, since one tag doesn't tell the rest. Whether anything changed.
    pub(crate) fn note_remote_tags(
        &self,
        common_dir: &Path,
        remote: &str,
        tags: Vec<(String, Option<String>)>,
    ) -> bool {
        self.remote_tags.update(&self.data_dir, common_dir, |known| {
            let Some(list) = known.get_mut(remote) else { return };
            for (tag, commit) in tags {
                match commit {
                    Some(c) => list.insert(tag, c),
                    None => list.remove(&tag),
                };
            }
        })
    }
}

#[cfg(test)]
mod tests;
