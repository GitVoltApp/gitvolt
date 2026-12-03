//! File History and Blame: read-only `git log --follow` and `git blame`. Neither
//! writes to the repository (the API's read audit dispatches both). An open history's pages
//! come from one streaming walk (`HistoryWalks`).

use crate::api::Api;
use crate::blob::check_relative;
use crate::error::{GbError, GbErrorKind};
use crate::git::{GitInvocation, GitStream, LOCAL_TIMEOUT};
use serde::Serialize;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use ts_rs::TS;

/// The most rows one page may ask for (the UI asks for 200).
pub const HISTORY_PAGE_MAX: u32 = 1000;
/// One record per commit: a record separator, then NUL-separated fields.
const LOG_FORMAT: &str = "--format=%x1e%H%x00%P%x00%an%x00%ae%x00%at%x00%s";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct FileHistoryRow {
    pub sha: String,
    pub parents: Vec<String>,
    pub author: String,
    pub email: String,
    #[ts(type = "number")]
    pub time: i64,
    pub summary: String,
    /// The file's path at this commit (a rename's new path).
    pub path: String,
    /// `A`, `M`, `D`, `R`, `C` or `T`; empty for a commit that shows no change of its own (a merge).
    pub status: String,
    /// A rename's or copy's source: the file's path in the commits below this one.
    pub old_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct FileHistoryPage {
    pub rows: Vec<FileHistoryRow>,
    /// More rows follow these.
    pub more: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct BlameHunk {
    pub sha: String,
    /// The first line (1-based) in the file at the blamed commit.
    pub start: u32,
    pub lines: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct BlameCommit {
    pub sha: String,
    pub author: String,
    pub email: String,
    #[ts(type = "number")]
    pub time: i64,
    pub summary: String,
    /// `git blame` stopped here (the history's root, or a shallow clone's edge).
    pub boundary: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct BlamePayload {
    pub hunks: Vec<BlameHunk>,
    pub commits: Vec<BlameCommit>,
}

fn option_like(rev: &str) -> GbError {
    GbError::new(GbErrorKind::InvalidInput, format!("not a revision: {rev}"))
}

/// How long an open history's walk waits for its next page before it's stopped.
pub(crate) const WALK_IDLE: Duration = Duration::from_secs(60);
/// The most walks kept between pages at once (one per open File History); the least recently
/// used goes first.
const WALKS_MAX: usize = 8;
/// What `fill` reads from git at a time.
const READ_CHUNK: usize = 64 * 1024;

/// One open history: the arguments as the UI sends them, so `fileHistoryClose` finds it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct WalkKey {
    repo: u32,
    worktree: String,
    path: String,
    rev: Option<String>,
}

/// One `git log --follow`, read a page at a time. `--skip` loses `--follow`'s rename and a new
/// walk per page re-walked every row above it (16.6 ms at row 1,800, against 3.3 ms for the
/// first page), so a history's pages come from one walk, which git runs only as far ahead as
/// the pipe holds.
struct HistoryWalk {
    stream: GitStream,
    /// Bytes read but not parsed: the record still coming in.
    tail: Vec<u8>,
    /// The followed path where the walk is (`parse_follow_records`).
    cur: String,
    rows: VecDeque<FileHistoryRow>,
    /// Rows handed out: the `skip` of the page it serves next.
    served: usize,
    done: bool,
}

impl HistoryWalk {
    async fn start(api: &Api, root: &std::path::Path, path: &str, rev: &str) -> Result<Self, GbError> {
        let args = [
            "log",
            "--no-show-signature",
            "--follow",
            "-M",
            "--name-status",
            "-z",
            LOG_FORMAT,
            "--end-of-options",
            rev,
            "--",
            path,
        ];
        let stream = api.cli.stream(GitInvocation::new(root, args).env("GIT_LITERAL_PATHSPECS", "1")).await?;
        Ok(Self { stream, tail: Vec::new(), cur: path.to_string(), rows: VecDeque::new(), served: 0, done: false })
    }

    /// Reads until `n` rows are in or the walk has ended (then git's failure, if it failed).
    async fn fill(&mut self, n: usize) -> Result<(), GbError> {
        let mut buf = vec![0u8; READ_CHUNK];
        while self.rows.len() < n && !self.done {
            let k =
                self.stream.read(&mut buf).await.map_err(|e| GbError::new(GbErrorKind::Io, format!("git log: {e}")))?;
            if k == 0 {
                self.done = true;
                let last = std::mem::take(&mut self.tail);
                self.rows.extend(parse_follow_records(&last, &mut self.cur));
                self.stream.finish().await?;
                break;
            }
            self.tail.extend_from_slice(&buf[..k]);
            // Every record before the last separator is whole.
            if let Some(cut) = self.tail.iter().rposition(|&b| b == 0x1e).filter(|&c| c > 0) {
                let rest = self.tail.split_off(cut);
                let whole = std::mem::replace(&mut self.tail, rest);
                self.rows.extend(parse_follow_records(&whole, &mut self.cur));
            }
        }
        Ok(())
    }

    /// The page after the rows served: up to `limit` rows, and whether more follow.
    async fn page(&mut self, limit: usize) -> Result<FileHistoryPage, GbError> {
        self.fill(limit + 1).await?;
        let rows: Vec<_> = self.rows.drain(..limit.min(self.rows.len())).collect();
        self.served += rows.len();
        Ok(FileHistoryPage { rows, more: !self.rows.is_empty() })
    }
}

struct Parked {
    walk: HistoryWalk,
    /// Which park this is: an idle timer stops the walk only if it wasn't used since.
    ticket: u64,
    at: Instant,
}

/// The open histories' walks, parked between pages. A walk ends with its history
/// (`fileHistoryClose`), after `WALK_IDLE` unused, or when `WALKS_MAX` newer ones push it out.
#[derive(Clone)]
pub(crate) struct HistoryWalks {
    parked: Arc<Mutex<HashMap<WalkKey, Parked>>>,
    tickets: Arc<AtomicU64>,
    idle: Duration,
}

impl Default for HistoryWalks {
    fn default() -> Self {
        Self::with_idle(WALK_IDLE)
    }
}

impl HistoryWalks {
    fn with_idle(idle: Duration) -> Self {
        Self { parked: Arc::default(), tickets: Arc::default(), idle }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<WalkKey, Parked>> {
        self.parked.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `key`'s walk, if it's at row `at`; one elsewhere is stopped.
    fn take(&self, key: &WalkKey, at: usize) -> Option<HistoryWalk> {
        let parked = self.lock().remove(key)?;
        (parked.walk.served == at).then_some(parked.walk)
    }

    fn park(&self, key: WalkKey, walk: HistoryWalk) {
        let ticket = self.tickets.fetch_add(1, Ordering::Relaxed);
        let evicted = {
            let mut map = self.lock();
            map.insert(key.clone(), Parked { walk, ticket, at: Instant::now() });
            let oldest =
                (map.len() > WALKS_MAX).then(|| map.iter().min_by_key(|(_, p)| p.at).map(|(k, _)| k.clone())).flatten();
            oldest.and_then(|k| map.remove(&k))
        };
        drop(evicted);
        let parked = Arc::downgrade(&self.parked);
        let idle = self.idle;
        tokio::spawn(async move {
            tokio::time::sleep(idle).await;
            let Some(parked) = parked.upgrade() else { return };
            let stale = {
                let mut map = parked.lock().unwrap_or_else(|e| e.into_inner());
                if map.get(&key).is_some_and(|p| p.ticket == ticket) { map.remove(&key) } else { None }
            };
            drop(stale);
        });
    }

    /// Stops the walk of the history opened with these arguments.
    pub(crate) fn close(&self, repo: u32, worktree: String, path: String, rev: Option<String>) {
        let gone = self.lock().remove(&WalkKey { repo, worktree, path, rev });
        drop(gone);
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.lock().len()
    }
}

/// One page of `path`'s history from `rev` (the worktree's HEAD when `None`), newest first.
/// `-M` so a user's `diff.renames=false` can't hide the rename the paths follow;
/// literal pathspecs so `[`, `*` or `:` in a name are just characters. The first page starts a
/// walk (a reopened history sees the branch as it is now); the next ones go on with it, or with
/// a new one cut at `skip` when it's gone (closed, idle, another page asked for).
pub(crate) async fn file_history(
    api: &Api,
    repo: u32,
    worktree: &str,
    path: String,
    rev: Option<String>,
    skip: u32,
    limit: u32,
) -> Result<FileHistoryPage, GbError> {
    check_relative(&path)?;
    if let Some(r) = rev.as_deref().filter(|r| r.starts_with('-')) {
        return Err(option_like(r));
    }
    let limit = limit.clamp(1, HISTORY_PAGE_MAX) as usize;
    let skip = skip as usize;
    let key = WalkKey { repo, worktree: worktree.to_string(), path, rev };
    let parked = if skip > 0 { api.history_walks.take(&key, skip) } else { None };
    let mut walk = match parked {
        Some(w) => w,
        None => {
            let h = api.handle(repo)?;
            let root = api.worktree_dir(&h, worktree).await?;
            let mut w = HistoryWalk::start(api, &root, &key.path, key.rev.as_deref().unwrap_or("HEAD")).await?;
            tokio::time::timeout(LOCAL_TIMEOUT, w.fill(skip)).await.map_err(|_| walk_timeout())??;
            let n = skip.min(w.rows.len());
            w.rows.drain(..n);
            w.served = skip;
            w
        }
    };
    let page = tokio::time::timeout(LOCAL_TIMEOUT, walk.page(limit)).await.map_err(|_| walk_timeout())??;
    if page.more {
        api.history_walks.park(key, walk);
    }
    Ok(page)
}

fn walk_timeout() -> GbError {
    GbError::other(format!("git log timed out after {}s", LOCAL_TIMEOUT.as_secs()))
}

/// `LOG_FORMAT` records with `--name-status -z`: after the fields (and git's `\n`), the followed
/// file's `<status>\0<path>\0`, or `<R|C><score>\0<old>\0<new>\0`; a merge has none. `path` is
/// the file's path where the walk starts, carried down to records with no change of their own.
#[cfg(test)]
pub(crate) fn parse_follow_log(out: &[u8], path: &str) -> Vec<FileHistoryRow> {
    parse_follow_records(out, &mut path.to_string())
}

/// `parse_follow_log` for whole records read so far, `cur` carried from one call to the next.
fn parse_follow_records(out: &[u8], cur: &mut String) -> Vec<FileHistoryRow> {
    let text = String::from_utf8_lossy(out);
    let mut rows = Vec::new();
    for rec in text.split('\x1e').filter(|r| !r.trim().is_empty()) {
        let mut f = rec.split('\0');
        let (Some(sha), Some(parents), Some(author), Some(email), Some(time), Some(summary)) =
            (f.next(), f.next(), f.next(), f.next(), f.next(), f.next())
        else {
            continue;
        };
        let change: Vec<&str> = f.map(|s| s.trim_start_matches('\n')).filter(|s| !s.is_empty()).collect();
        let (status, here, old_path) = match change.as_slice() {
            [st, old, new, ..] if st.starts_with('R') || st.starts_with('C') => {
                (st[..1].to_string(), new.to_string(), Some(old.to_string()))
            }
            [st, p, ..] => (st[..1].to_string(), p.to_string(), None),
            _ => (String::new(), cur.clone(), None),
        };
        *cur = old_path.clone().unwrap_or_else(|| here.clone());
        rows.push(FileHistoryRow {
            sha: sha.to_string(),
            parents: parents.split(' ').filter(|p| !p.is_empty()).map(String::from).collect(),
            author: author.to_string(),
            email: email.to_string(),
            time: time.parse().unwrap_or(0),
            summary: summary.to_string(),
            path: here,
            status,
            old_path,
        });
    }
    rows
}

/// `path` at `rev`, line by line. The UI caches it per (rev, path). `--incremental` names each
/// line group once (`--porcelain` repeats a header per line and every line's text: 4.5 MB for a
/// 50,000-line file, against 11 KB).
pub(crate) async fn blame(
    api: &Api,
    repo: u32,
    worktree: &str,
    rev: String,
    path: String,
) -> Result<BlamePayload, GbError> {
    check_relative(&path)?;
    if rev.starts_with('-') {
        return Err(option_like(&rev));
    }
    let h = api.handle(repo)?;
    let root = api.worktree_dir(&h, worktree).await?;
    let out =
        api.cli.run(GitInvocation::new(&root, ["blame", "--incremental", rev.as_str(), "--", path.as_str()])).await?;
    Ok(parse_blame_incremental(&out.stdout))
}

/// One `--incremental` entry: `<sha> <orig> <final> <count>`, its commit's `key value` lines the
/// first time the commit comes up, and `filename <path>` last.
struct BlameEntry {
    sha: String,
    orig: u32,
    start: u32,
    lines: u32,
    file: String,
}

/// `git blame --incremental`: entries in the order blame settles them, which `--porcelain` would
/// print in line order after merging the neighbours from one commit's file that run on in both
/// files (git's `blame_coalesce`). Sorted and merged the same way, they're `parse_blame`'s
/// result for the same blame, commits in the order their first lines come.
pub(crate) fn parse_blame_incremental(out: &[u8]) -> BlamePayload {
    let text = String::from_utf8_lossy(out);
    let mut entries: Vec<BlameEntry> = Vec::new();
    let mut info: HashMap<String, BlameCommit> = HashMap::new();
    let mut open: Option<BlameEntry> = None;
    for line in text.split('\n') {
        let mut parts = line.split(' ');
        let first = parts.next().unwrap_or("");
        if open.is_none() {
            let nums: Vec<u32> = parts.filter_map(|p| p.parse().ok()).collect();
            if (first.len() == 40 || first.len() == 64)
                && first.bytes().all(|b| b.is_ascii_hexdigit())
                && nums.len() == 3
            {
                open = Some(BlameEntry {
                    sha: first.to_string(),
                    orig: nums[0],
                    start: nums[1],
                    lines: nums[2],
                    file: String::new(),
                });
            }
            continue;
        }
        let Some(e) = open.as_mut() else { continue };
        let c =
            info.entry(e.sha.clone()).or_insert_with(|| BlameCommit { sha: e.sha.clone(), ..BlameCommit::default() });
        if line == "boundary" {
            c.boundary = true;
            continue;
        }
        match line.split_once(' ') {
            Some(("author", v)) => c.author = v.to_string(),
            Some(("author-mail", v)) => c.email = v.trim_start_matches('<').trim_end_matches('>').to_string(),
            Some(("author-time", v)) => c.time = v.parse().unwrap_or(0),
            Some(("summary", v)) => c.summary = v.to_string(),
            Some(("filename", v)) => {
                e.file = v.to_string();
                entries.extend(open.take());
            }
            _ => {}
        }
    }
    entries.sort_by_key(|e| e.start);
    let mut merged: Vec<BlameEntry> = Vec::with_capacity(entries.len());
    for e in entries {
        match merged.last_mut() {
            Some(m)
                if m.sha == e.sha && m.file == e.file && m.orig + m.lines == e.orig && m.start + m.lines == e.start =>
            {
                m.lines += e.lines
            }
            _ => merged.push(e),
        }
    }
    let mut commits = Vec::new();
    let hunks = merged
        .into_iter()
        .map(|e| {
            if let Some(c) = info.remove(&e.sha) {
                commits.push(c);
            }
            BlameHunk { sha: e.sha, start: e.start, lines: e.lines }
        })
        .collect();
    BlamePayload { hunks, commits }
}

/// `git blame --porcelain`: a header `<sha> <orig> <final> <count>` opens each group (`<count>`
/// only on a group's first line), followed by `key value` lines the first time a commit is seen,
/// and a TAB-prefixed content line per line. The reference `parse_blame_incremental` is held to.
#[cfg(test)]
pub(crate) fn parse_blame(out: &[u8]) -> BlamePayload {
    let text = String::from_utf8_lossy(out);
    let (mut hunks, mut commits) = (Vec::new(), Vec::<BlameCommit>::new());
    let mut index: HashMap<String, usize> = HashMap::new();
    let mut current: Option<usize> = None;
    for line in text.split('\n') {
        if line.starts_with('\t') {
            continue;
        }
        let mut parts = line.split(' ');
        let first = parts.next().unwrap_or("");
        if (first.len() == 40 || first.len() == 64) && first.bytes().all(|b| b.is_ascii_hexdigit()) {
            let nums: Vec<u32> = parts.filter_map(|p| p.parse().ok()).collect();
            let ci = *index.entry(first.to_string()).or_insert_with(|| {
                commits.push(BlameCommit { sha: first.to_string(), ..BlameCommit::default() });
                commits.len() - 1
            });
            current = Some(ci);
            if let (Some(&start), Some(&lines)) = (nums.get(1), nums.get(2)) {
                hunks.push(BlameHunk { sha: first.to_string(), start, lines });
            }
            continue;
        }
        let Some(ci) = current else { continue };
        let c = &mut commits[ci];
        if line == "boundary" {
            c.boundary = true;
            continue;
        }
        match line.split_once(' ') {
            Some(("author", v)) => c.author = v.to_string(),
            Some(("author-mail", v)) => c.email = v.trim_start_matches('<').trim_end_matches('>').to_string(),
            Some(("author-time", v)) => c.time = v.parse().unwrap_or(0),
            Some(("summary", v)) => c.summary = v.to_string(),
            _ => {}
        }
    }
    BlamePayload { hunks, commits }
}
#[cfg(test)]
mod tests;
