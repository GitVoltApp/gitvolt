//! What the hub remembers per project (profile, account, project path), between polls and across
//! restarts, so a poll asks the forge only what may have changed and a relaunch shows the last
//! list and badges at once:
//! - per remote-tracking ref, what its lookup in any state found (`RefLookup`), and which refs
//!   the open list covered last time (a ref that leaves it was just merged or closed: it's asked
//!   again at once);
//! - the project, the last MR/PR list per filter, and the badges' open list;
//! - the forge's validators for those lists (`StoredResponse`: ETag and body), so the first poll
//!   after a relaunch revalidates with `If-None-Match` instead of reading everything again.
//!
//! On disk: `<data dir>/forge-cache/<profile>/<account>/<project path>.json` (names
//! percent-encoded), versioned, at most `MAX_FILE_BYTES`, ignored (and deleted) after `TTL_SECS`.
//! A poll that changed nothing (every request a 304, the same lists) neither exports the
//! provider's responses nor serializes the file (`renew`), until the file is `REWRITE_SECS` old.
//! `<account>` is the host for the account a host had first (1.5.0's folder) and
//! `<host>#<user id>` for the others (`ForgeAccount::id`), so each account's folder is its own.
//! Never a token: the forge's own data, in the user's own data dir. Removing an account deletes
//! its folder.

use crate::forge::{AccountKey, ForgeMr, ForgeProject, MrState, PeopleLimits, StoredResponse};
use crate::journal::Clock;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// A lookup that found no MR/PR is asked again after this long (a branch whose MR/PR was opened
/// and merged between two polls, or while GitVolt was closed), doubled for each answer in a row
/// that found none for the same tips, up to `LOOKUP_NONE_MAX_SECS`.
pub const LOOKUP_NONE_SECS: i64 = 3600;
pub const LOOKUP_NONE_MAX_SECS: i64 = 24 * 3600;
/// A merged or closed MR/PR doesn't change: kept this long (a week).
pub const LOOKUP_DONE_SECS: i64 = 7 * 24 * 3600;
/// The file format; another version is ignored.
pub const CACHE_VERSION: u32 = 1;
/// A file saved longer ago than this is ignored and deleted.
pub const TTL_SECS: i64 = 7 * 24 * 3600;
/// An unchanged file is written again (its time renewed) once it's this old.
pub const REWRITE_SECS: i64 = 24 * 3600;
/// One project's file at most: the stored responses go first (the open lists' last), then the
/// lists but All's. Room for a list of several megabytes (long descriptions) and its badges'.
pub const MAX_FILE_BYTES: usize = 16 * 1024 * 1024;

/// One ref's lookup in any state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefLookup {
    /// The ref's tips when it was asked (`BadgeRefs.tips`): a ref that moved is asked again.
    pub tips: Vec<String>,
    pub mr: Option<ForgeMr>,
    /// Unix seconds.
    pub at: i64,
    /// The lookups before this one that found none for these tips, in a row.
    #[serde(default)]
    pub nones: u32,
}

impl RefLookup {
    /// Still good for a ref at `tips`, at `now`. An open one never is (the open list badges
    /// open ones; one it missed may change any time).
    pub fn fresh(&self, tips: &[String], now: i64) -> bool {
        let ttl = match self.mr.as_ref().map(|m| m.state) {
            None => LOOKUP_NONE_MAX_SECS.min(LOOKUP_NONE_SECS << self.nones.min(8)),
            Some(MrState::Merged | MrState::Closed) => LOOKUP_DONE_SECS,
            Some(MrState::Open | MrState::Draft | MrState::Merging) => return false,
        };
        self.tips == tips && now.saturating_sub(self.at) < ttl
    }
}

/// A list as it was read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredList {
    pub mrs: Vec<ForgeMr>,
    /// Unix seconds.
    pub fetched_at: i64,
}

/// One project's remembered state.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ProjectCache {
    pub version: u32,
    pub project: Option<ForgeProject>,
    /// The sidebar list by filter (`all`, `mine`, `reviewRequested`).
    pub lists: BTreeMap<String, StoredList>,
    /// The badges' open list (every page, no pipelines).
    pub open: Option<StoredList>,
    pub lookups: BTreeMap<String, RefLookup>,
    /// The refs the last open list badged.
    pub open_refs: BTreeSet<String>,
    /// The lists' validators and bodies (`ForgeProvider::export_responses`).
    pub responses: Vec<StoredResponse>,
    /// The provider's `responses_version` when `responses` were exported: not on disk (a run's
    /// count), so a relaunch's first poll exports again.
    #[serde(skip)]
    pub exported: Option<u64>,
    /// How many reviewers and assignees its MRs may have, and when that was read (unix
    /// seconds): asked again after `PEOPLE_LIMITS_SECS`.
    pub people_limits: Option<(PeopleLimits, i64)>,
    /// Unix seconds. Last on disk: what's before it is the state, hashed without reading it again (`timeless_hash`).
    pub saved_at: i64,
}

/// The people limits are the namespace's tier's: asked again after a day.
pub const PEOPLE_LIMITS_SECS: i64 = 24 * 3600;

/// (profile, account, project path); the account as `AccountKey::name` names it: the host for
/// the account a host had first, `<host>#<user id>` for the others.
pub type CacheKey = (String, String, String);

pub fn cache_key(account: &AccountKey, project_path: &str) -> CacheKey {
    (account.profile.clone(), account.name().to_string(), project_path.to_string())
}

/// Whether a cache key is one account's, whatever its project.
pub(crate) fn of_account(key: &CacheKey, account: &AccountKey) -> bool {
    key.0 == account.profile && key.1 == account.name()
}

/// A file or directory name for any text: RFC 3986's unreserved characters stay, the rest are
/// `%XX` (so `group/sub/project` is one name); a name of dots only is all `%2E` (never `..`).
fn file_name(s: &str) -> String {
    if s.bytes().all(|b| b == b'.') {
        return if s.is_empty() { "%".into() } else { "%2E".repeat(s.len()) };
    }
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'~' | b'.' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn hash_of(bytes: &[u8]) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut h);
    h.finish()
}

/// A saved file's hash without its time: the JSON before its last field, `"savedAt":<n>}`. A file that doesn't end so (an
/// older GitVolt's) hashes whole, so it's written again once.
fn timeless_hash(bytes: &[u8]) -> u64 {
    const FIELD: &[u8] = b",\"savedAt\":";
    let at = bytes.windows(FIELD.len()).rposition(|w| w == FIELD);
    let ends = at.is_some_and(|i| {
        let rest = &bytes[i + FIELD.len()..];
        rest.len() > 1
            && rest.ends_with(b"}")
            && rest[..rest.len() - 1].iter().all(|b| b.is_ascii_digit() || *b == b'-')
    });
    match at {
        Some(i) if ends => hash_of(&bytes[..i]),
        _ => hash_of(bytes),
    }
}

pub struct ForgeCache {
    clock: Clock,
    /// `<data dir>/forge-cache`; `None`: memory only.
    dir: Mutex<Option<PathBuf>>,
    projects: Mutex<HashMap<CacheKey, ProjectCache>>,
    /// What each file holds now (its JSON's hash, without the time) and when it was written: an
    /// unchanged state isn't written again, unless the file is a day old (it'd age out in use).
    written: Mutex<HashMap<CacheKey, (u64, i64)>>,
    /// Times a state was serialized to be saved (the tests' count).
    serialized: std::sync::atomic::AtomicU64,
    /// Held for a whole save: two never write the same file at once, and the later state lands last.
    writing: Mutex<()>,
}

impl ForgeCache {
    pub fn new(clock: Clock) -> Self {
        Self {
            clock,
            dir: Mutex::default(),
            projects: Mutex::default(),
            written: Mutex::default(),
            serialized: Default::default(),
            writing: Mutex::default(),
        }
    }

    fn now(&self) -> i64 {
        (self.clock)() / 1000
    }

    /// Keeps the cache in `dir` from now on (what's in memory stays); files past the TTL go.
    pub fn set_dir(&self, dir: PathBuf) {
        *self.dir.lock().expect("forge cache poisoned") = Some(dir.clone());
        let now = self.now();
        // Best effort, off the caller's thread: a week-old file is never read anyway.
        std::thread::spawn(move || prune(&dir, now));
    }

    pub fn dir(&self) -> Option<PathBuf> {
        self.dir.lock().expect("forge cache poisoned").clone()
    }

    fn file(&self, key: &CacheKey) -> Option<PathBuf> {
        Some(self.dir()?.join(file_name(&key.0)).join(file_name(&key.1)).join(format!("{}.json", file_name(&key.2))))
    }

    fn load(&self, key: &CacheKey) -> ProjectCache {
        let Some(path) = self.file(key) else { return ProjectCache::default() };
        let Ok(bytes) = std::fs::read(&path) else { return ProjectCache::default() };
        match serde_json::from_slice::<ProjectCache>(&bytes) {
            Ok(c) if c.version == CACHE_VERSION && self.now().saturating_sub(c.saved_at) < TTL_SECS => {
                self.written
                    .lock()
                    .expect("forge cache poisoned")
                    .insert(key.clone(), (timeless_hash(&bytes), c.saved_at));
                c
            }
            _ => {
                let _ = std::fs::remove_file(&path);
                ProjectCache::default()
            }
        }
    }

    /// Reads (or changes) one project's state; the first touch this run reads its file.
    pub fn with<T>(&self, key: &CacheKey, f: impl FnOnce(&mut ProjectCache) -> T) -> T {
        let loaded = !self.projects.lock().expect("forge cache poisoned").contains_key(key);
        let fresh = if loaded { Some(self.load(key)) } else { None };
        let mut all = self.projects.lock().expect("forge cache poisoned");
        let c = all.entry(key.clone()).or_insert_with(|| fresh.unwrap_or_default());
        f(c)
    }

    /// Writes one project's state to its file, when it changed since the last write. Best
    /// effort: a cache that can't be written only costs the next launch its head start.
    pub fn save(&self, key: &CacheKey) {
        let Some(path) = self.file(key) else { return };
        let _writing = self.writing.lock().expect("forge cache poisoned");
        let now = self.now();
        // A cheap copy: the stored bodies are shared, not copied.
        let Some(mut c) = self.projects.lock().expect("forge cache poisoned").get(key).cloned() else { return };
        c.version = CACHE_VERSION;
        c.saved_at = now;
        self.serialized.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let Ok(mut bytes) = serde_json::to_vec(&c) else { return };
        // The time alone changing isn't a change.
        let hash = timeless_hash(&bytes);
        if self
            .written
            .lock()
            .expect("forge cache poisoned")
            .get(key)
            .is_some_and(|(h, at)| *h == hash && now.saturating_sub(*at) < REWRITE_SECS)
        {
            return;
        }
        if bytes.len() > MAX_FILE_BYTES {
            shrink(&mut c, bytes.len());
            bytes = match serde_json::to_vec(&c) {
                Ok(b) => b,
                Err(_) => return,
            };
        }
        let write = || -> std::io::Result<()> {
            let dir = path.parent().ok_or_else(|| std::io::Error::other("no parent"))?;
            std::fs::create_dir_all(dir)?;
            let tmp = dir.join(format!(".{}.tmp", std::process::id()));
            std::fs::write(&tmp, &bytes)?;
            std::fs::rename(&tmp, &path)
        };
        match write() {
            Ok(()) => {
                self.written.lock().expect("forge cache poisoned").insert(key.clone(), (hash, now));
            }
            Err(e) => tracing::debug!("forge cache: couldn't write {}: {e}", path.display()),
        }
    }

    /// A state the caller knows is unchanged: nothing is serialized, unless its file is
    /// `REWRITE_SECS` old (written again so it doesn't age out in use) or was never written.
    pub fn renew(&self, key: &CacheKey) {
        if self.renew_due(key) {
            self.save(key);
        }
    }

    /// Whether `renew` would write: the file is `REWRITE_SECS` old, or was never written.
    pub fn renew_due(&self, key: &CacheKey) -> bool {
        let now = self.now();
        self.written
            .lock()
            .expect("forge cache poisoned")
            .get(key)
            .is_none_or(|(_, at)| now.saturating_sub(*at) >= REWRITE_SECS)
    }

    /// How many times a state was serialized to be saved.
    pub fn serializations(&self) -> u64 {
        self.serialized.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// After a write to the forge: the lists may be out of date (the next poll reads them again;
    /// a relaunch meanwhile doesn't show them as they were).
    pub fn forget_lists(&self, key: &CacheKey) {
        self.with(key, |c| {
            c.lists.clear();
            c.open = None;
        });
        self.save(key);
    }

    /// Forgets one account's projects (it was removed or replaced), on disk too.
    pub fn drop_account(&self, account: &AccountKey) {
        self.projects.lock().expect("forge cache poisoned").retain(|k, _| !of_account(k, account));
        self.written.lock().expect("forge cache poisoned").retain(|k, _| !of_account(k, account));
        if let Some(dir) = self.dir() {
            let _ = std::fs::remove_dir_all(dir.join(file_name(&account.profile)).join(file_name(account.name())));
        }
    }

    /// Everything, on disk too (the harness's reset).
    pub fn clear(&self) {
        self.projects.lock().expect("forge cache poisoned").clear();
        self.written.lock().expect("forge cache poisoned").clear();
        if let Some(dir) = self.dir() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// An open list's response (GitHub's `state=open`, GitLab's `state=opened`): what the next
/// poll revalidates first, so it's the last response a file too big gives up.
fn is_open_list(r: &StoredResponse) -> bool {
    r.key.split('\n').next().is_some_and(|u| u.contains("state=open"))
}

/// `c`, `size` bytes as JSON, under `MAX_FILE_BYTES`: the stored responses go first (the others before the open lists,
/// largest first), then the lists but All's. The responses dropped are counted off one by one, not the whole serialized
/// again for each.
fn shrink(c: &mut ProjectCache, mut size: usize) {
    let full = |c: &ProjectCache| serde_json::to_vec(c).map_or(0, |b| b.len());
    c.responses.sort_by_key(|r| (is_open_list(r), std::cmp::Reverse(r.body.len())));
    let mut dropped = 0;
    while size > MAX_FILE_BYTES && dropped < c.responses.len() {
        let one = serde_json::to_vec(&c.responses[dropped]).map_or(0, |b| b.len());
        // With its comma, unless it's the last one left.
        size = size.saturating_sub(one + usize::from(dropped + 1 < c.responses.len()));
        dropped += 1;
    }
    c.responses.drain(..dropped);
    if size > MAX_FILE_BYTES {
        c.lists.retain(|f, _| f == "all");
        size = full(c);
    }
    if size > MAX_FILE_BYTES {
        c.lists.clear();
        c.open = None;
    }
}

/// Deletes the files saved more than `TTL_SECS` before `now`.
fn prune(dir: &Path, now: i64) {
    let Ok(profiles) = std::fs::read_dir(dir) else { return };
    for p in profiles.flatten() {
        let Ok(accounts) = std::fs::read_dir(p.path()) else { continue };
        for a in accounts.flatten() {
            let Ok(files) = std::fs::read_dir(a.path()) else { continue };
            for f in files.flatten() {
                let stale = std::fs::read(f.path())
                    .ok()
                    .and_then(|b| serde_json::from_slice::<ProjectCache>(&b).ok())
                    .is_none_or(|c| c.version != CACHE_VERSION || now.saturating_sub(c.saved_at) >= TTL_SECS);
                if stale {
                    let _ = std::fs::remove_file(f.path());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicI64, Ordering};

    fn key() -> CacheKey {
        ("default".into(), "gitlab.example.com".into(), "group/sub/project".into())
    }

    fn account() -> AccountKey {
        AccountKey { profile: "default".into(), host: "gitlab.example.com".into(), id: "gitlab.example.com".into() }
    }

    fn cache(dir: &Path, now: &Arc<AtomicI64>) -> ForgeCache {
        let n = now.clone();
        let c = ForgeCache::new(Arc::new(move || n.load(Ordering::SeqCst) * 1000));
        *c.dir.lock().unwrap() = Some(dir.to_path_buf());
        c
    }

    #[test]
    fn a_saved_project_comes_back_after_a_restart_until_its_ttl() {
        let tmp = tempfile::tempdir().unwrap();
        let now = Arc::new(AtomicI64::new(1_000_000));
        let a = cache(tmp.path(), &now);
        a.with(&key(), |c| c.lists.insert("all".into(), StoredList { mrs: vec![], fetched_at: 5 }));
        a.save(&key());
        let file = tmp.path().join("default").join("gitlab.example.com").join("group%2Fsub%2Fproject.json");
        assert!(file.is_file(), "one file per project, its path one name");
        let b = cache(tmp.path(), &now);
        assert_eq!(b.with(&key(), |c| (c.lists["all"].fetched_at, c.saved_at)), (5, 1_000_000));
        now.store(1_000_000 + TTL_SECS, Ordering::SeqCst);
        let c = cache(tmp.path(), &now);
        assert!(c.with(&key(), |c| c.lists.is_empty()), "a week old: ignored");
        assert!(!file.exists(), "and deleted");
    }

    #[test]
    fn an_unchanged_state_isnt_written_again_and_removing_the_account_deletes_its_files() {
        let tmp = tempfile::tempdir().unwrap();
        let now = Arc::new(AtomicI64::new(1_000_000));
        let a = cache(tmp.path(), &now);
        a.with(&key(), |c| c.open_refs.insert("refs/remotes/origin/dev".into()));
        a.save(&key());
        let file = tmp.path().join("default").join("gitlab.example.com").join("group%2Fsub%2Fproject.json");
        let first = std::fs::metadata(&file).unwrap().modified().unwrap();
        now.store(1_000_100, Ordering::SeqCst);
        std::thread::sleep(std::time::Duration::from_millis(20));
        a.save(&key());
        assert_eq!(std::fs::metadata(&file).unwrap().modified().unwrap(), first);
        a.drop_account(&account());
        assert!(!tmp.path().join("default").join("gitlab.example.com").exists());
    }

    #[test]
    fn each_account_on_a_host_has_its_own_folder_and_removing_one_keeps_the_others() {
        let tmp = tempfile::tempdir().unwrap();
        let now = Arc::new(AtomicI64::new(1_000_000));
        let c = cache(tmp.path(), &now);
        let second_account = AccountKey { id: "gitlab.example.com#2".into(), ..account() };
        let (first, second) = (cache_key(&account(), "group/sub/project"), cache_key(&second_account, "group/project"));
        assert_eq!(first, key(), "the host's first account: 1.5.0's folder");
        c.with(&first, |p| p.open_refs.insert("first".into()));
        c.with(&second, |p| p.open_refs.insert("second".into()));
        c.save(&first);
        c.save(&second);
        let (first_dir, second_dir) = (
            tmp.path().join("default").join("gitlab.example.com"),
            tmp.path().join("default").join("gitlab.example.com%232"),
        );
        assert!(first_dir.join("group%2Fsub%2Fproject.json").is_file());
        assert!(second_dir.join("group%2Fproject.json").is_file());
        c.drop_account(&second_account);
        assert!(c.with(&first, |p| p.open_refs.contains("first")), "the first account's project stays");
        assert!(!c.with(&second, |p| p.open_refs.contains("second")), "only the removed account's is forgotten");
        assert!(!second_dir.exists());
        // The other way round: removing the host's first account leaves the second's folder.
        c.with(&second, |p| p.open_refs.insert("second".into()));
        c.save(&second);
        c.drop_account(&account());
        assert!(!first_dir.exists());
        assert!(second_dir.join("group%2Fproject.json").is_file());
        assert!(c.with(&second, |p| p.open_refs.contains("second")));
    }

    #[test]
    fn a_file_too_big_drops_its_stored_responses_first() {
        let mut c = ProjectCache {
            lists: BTreeMap::from([("all".to_string(), StoredList { mrs: vec![], fetched_at: 1 })]),
            ..Default::default()
        };
        c.responses = (0..3)
            .map(|i| StoredResponse {
                key: format!("k{i}"),
                etag: "e".into(),
                body: Arc::new("x".repeat(MAX_FILE_BYTES / 2).into_bytes()),
                next_page: None,
                last_page: None,
                poll_interval_secs: None,
            })
            .collect();
        let size = serde_json::to_vec(&c).unwrap().len();
        shrink(&mut c, size);
        assert!(serde_json::to_vec(&c).unwrap().len() <= MAX_FILE_BYTES);
        assert_eq!((c.responses.len(), c.lists.len()), (1, 1));
    }

    /// A big open list (long descriptions) is kept over smaller responses: the lookups go first.
    #[test]
    fn a_file_too_big_keeps_the_open_list_over_the_other_responses() {
        let response = |key: &str, n: usize| StoredResponse {
            key: key.into(),
            etag: "e".into(),
            body: Arc::new("x".repeat(n).into_bytes()),
            next_page: None,
            last_page: None,
            poll_interval_secs: None,
        };
        let responses = vec![
            response("https://h/api/v4/projects/1/merge_requests?state=opened&per_page=100", MAX_FILE_BYTES / 2),
            response("https://h/api/v4/projects/1/merge_requests?source_branch=a&state=all", MAX_FILE_BYTES / 3),
            response("https://h/api/v4/projects/1/merge_requests?source_branch=b&state=all", MAX_FILE_BYTES / 4),
        ];
        let mut c = ProjectCache { responses, ..Default::default() };
        let size = serde_json::to_vec(&c).unwrap().len();
        shrink(&mut c, size);
        let kept: Vec<&str> = c.responses.iter().map(|r| r.key.as_str()).collect();
        assert_eq!(
            kept,
            [
                "https://h/api/v4/projects/1/merge_requests?source_branch=b&state=all",
                "https://h/api/v4/projects/1/merge_requests?state=opened&per_page=100"
            ]
        );
    }

    #[test]
    fn an_unchanged_state_is_renewed_without_serializing_until_its_file_is_a_day_old() {
        let tmp = tempfile::tempdir().unwrap();
        let now = Arc::new(AtomicI64::new(1_000_000));
        let a = cache(tmp.path(), &now);
        a.with(&key(), |c| c.open_refs.insert("refs/remotes/origin/dev".into()));
        a.renew(&key());
        assert_eq!(a.serializations(), 1, "never written: written");
        now.store(1_000_000 + REWRITE_SECS - 1, Ordering::SeqCst);
        a.renew(&key());
        assert_eq!(a.serializations(), 1, "nothing serialized");
        now.store(1_000_000 + REWRITE_SECS, Ordering::SeqCst);
        a.renew(&key());
        assert_eq!(a.serializations(), 2, "a day old: written again");
    }

    #[test]
    fn a_branch_with_no_mr_is_asked_less_and_less_often_until_it_moves() {
        let tips = vec!["a".repeat(40)];
        let none = |nones| RefLookup { tips: tips.clone(), mr: None, at: 0, nones };
        let ttl = |l: &RefLookup| (1..=48).find(|h| !l.fresh(&tips, h * 3600)).unwrap();
        assert_eq!([0, 1, 2, 3, 4, 5, 9].map(|n| ttl(&none(n))), [1, 2, 4, 8, 16, 24, 24]);
        assert!(!none(5).fresh(&["b".repeat(40)], 60), "moved: asked at once");
    }

    /// One body of about `n` bytes, JSON text.
    fn bench_body(n: usize, seed: usize) -> Arc<Vec<u8>> {
        let item = format!("{{\"iid\":{seed},\"title\":\"Change {seed}\",\"description\":\"{}\"}}", "d".repeat(400));
        let mut s = String::from("[");
        while s.len() < n {
            if s.len() > 1 {
                s.push(',');
            }
            s.push_str(&item);
        }
        s.push(']');
        Arc::new(s.into_bytes())
    }

    /// Load and save times and file sizes for a project's cache: `cargo test -p gitvolt-core --lib
    /// forge::cache::tests::measure_load_and_save -- --ignored --nocapture`.
    #[test]
    #[ignore = "a measurement, not a check"]
    fn measure_load_and_save() {
        use std::time::Instant;
        for (label, count, each) in
            [("1 MB (30 responses)", 30, 34_000), ("24 MB (60 responses, over the cap)", 60, 400_000)]
        {
            let tmp = tempfile::tempdir().unwrap();
            let now = Arc::new(AtomicI64::new(1_000_000));
            let a = cache(tmp.path(), &now);
            a.with(&key(), |c| {
                c.responses = (0..count)
                    .map(|i| StoredResponse {
                        key: format!(
                            "https://gitlab.example.com/api/v4/projects/1/merge_requests?source_branch=b{i}&state=all"
                        ),
                        etag: format!("W/\"{i}\""),
                        body: bench_body(each, i),
                        next_page: None,
                        last_page: None,
                        poll_interval_secs: None,
                    })
                    .collect();
            });
            let ms = |t: Instant| t.elapsed().as_secs_f64() * 1000.;
            let t = Instant::now();
            a.save(&key());
            let first = ms(t);
            let file = tmp.path().join("default").join("gitlab.example.com").join("group%2Fsub%2Fproject.json");
            let size = std::fs::metadata(&file).unwrap().len();
            let t = Instant::now();
            for _ in 0..10 {
                a.save(&key());
            }
            let unchanged = ms(t) / 10.;
            let serialized = a.serializations();
            let t = Instant::now();
            let b = cache(tmp.path(), &now);
            b.with(&key(), |c| c.responses.len());
            let load = ms(t);
            let before = std::fs::metadata(&file).unwrap().modified().unwrap();
            std::thread::sleep(std::time::Duration::from_millis(20));
            let t = Instant::now();
            b.save(&key());
            let after_load = ms(t);
            let rewritten = std::fs::metadata(&file).unwrap().modified().unwrap() != before;
            println!(
                "{label}: file {:.1} MB; first save {first:.1} ms; unchanged save {unchanged:.1} ms; serializations {serialized}; load {load:.1} ms; save after a load {after_load:.1} ms (rewritten: {rewritten})",
                size as f64 / 1e6
            );
        }
    }

    #[test]
    fn names_never_escape_the_directory() {
        assert_eq!(file_name(".."), "%2E%2E");
        assert_eq!(file_name("a/b"), "a%2Fb");
        assert_eq!(file_name("h:8443"), "h%3A8443");
    }
}
