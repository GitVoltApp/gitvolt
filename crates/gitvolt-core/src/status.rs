//! `git status --porcelain=v2 -z` parsing (see git-status(1), "Porcelain Format Version 2").

use crate::error::GbError;
use crate::git::{GitCli, GitInvocation};
use crate::snapshot::{ParsedStatus, WipCache};
use crate::write::queue::RefreshPermit;
use futures_util::future::{BoxFuture, FutureExt, Shared};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use tokio::sync::Semaphore;

pub use gitvolt_graph::WipCounts;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    Ordinary,
    Renamed,
    Unmerged,
    Untracked,
    Ignored,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusEntry {
    pub path: String,
    pub orig_path: Option<String>,
    pub index: char,
    pub worktree: char,
    pub kind: EntryKind,
    /// A submodule's own state (porcelain v2's `S<c><m><u>` field); `None` for any other path.
    pub submodule: Option<SubmoduleFlags>,
    /// What HEAD, the index and the worktree have at the path; `None` for an unmerged or untracked one.
    pub sides: Option<Box<Sides>>,
}

/// `<mH> <mI> <mW> <hH> <hI>` of a changed path: modes (0: absent) and full ids, as git prints them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sides {
    pub head_mode: u32,
    pub index_mode: u32,
    pub worktree_mode: u32,
    pub head: String,
    pub index: String,
}

impl Sides {
    /// From a line's fields, the modes at `f[3..6]` and the ids at `f[6..8]`.
    fn of(f: &[&str]) -> Option<Box<Self>> {
        let mode = |n: usize| u32::from_str_radix(f[n], 8).ok();
        Some(Box::new(Self {
            head_mode: mode(3)?,
            index_mode: mode(4)?,
            worktree_mode: mode(5)?,
            head: f[6].to_string(),
            index: f[7].to_string(),
        }))
    }
}

/// What `git status` says about a submodule: `S<c><m><u>`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SubmoduleFlags {
    /// `C`: checked out at another commit than the index records ("new commits").
    pub commit: bool,
    /// `M`: tracked changes inside it ("modified content").
    pub modified: bool,
    /// `U`: untracked files inside it ("untracked content").
    pub untracked: bool,
}

/// `S<c><m><u>` as flags; `N...` (not a submodule) is `None`.
fn submodule_flags(field: &str) -> Option<SubmoduleFlags> {
    let b = field.as_bytes();
    (b.len() == 4 && b[0] == b'S').then(|| SubmoduleFlags {
        commit: b[1] == b'C',
        modified: b[2] == b'M',
        untracked: b[3] == b'U',
    })
}

fn xy(field: &str) -> (char, char) {
    let mut c = field.chars();
    (c.next().unwrap_or('.'), c.next().unwrap_or('.'))
}

pub fn parse_porcelain_v2(out: &[u8]) -> Vec<StatusEntry> {
    let mut entries = Vec::new();
    let mut tokens = out.split(|b| *b == 0);
    while let Some(tok) = tokens.next() {
        if tok.is_empty() {
            continue;
        }
        let line = String::from_utf8_lossy(tok);
        let entry = match tok[0] {
            b'1' => {
                let f: Vec<&str> = line.splitn(9, ' ').collect();
                (f.len() == 9).then(|| {
                    let (x, y) = xy(f[1]);
                    StatusEntry {
                        path: f[8].to_string(),
                        orig_path: None,
                        index: x,
                        worktree: y,
                        kind: EntryKind::Ordinary,
                        submodule: submodule_flags(f[2]),
                        sides: Sides::of(&f),
                    }
                })
            }
            b'2' => {
                let f: Vec<&str> = line.splitn(10, ' ').collect();
                let orig = tokens.next().map(|o| String::from_utf8_lossy(o).into_owned());
                (f.len() == 10).then(|| {
                    let (x, y) = xy(f[1]);
                    StatusEntry {
                        path: f[9].to_string(),
                        orig_path: orig,
                        index: x,
                        worktree: y,
                        kind: EntryKind::Renamed,
                        submodule: submodule_flags(f[2]),
                        sides: Sides::of(&f),
                    }
                })
            }
            b'u' => {
                let f: Vec<&str> = line.splitn(11, ' ').collect();
                (f.len() == 11).then(|| {
                    let (x, y) = xy(f[1]);
                    StatusEntry {
                        path: f[10].to_string(),
                        orig_path: None,
                        index: x,
                        worktree: y,
                        kind: EntryKind::Unmerged,
                        submodule: submodule_flags(f[2]),
                        sides: None,
                    }
                })
            }
            b'?' => Some(StatusEntry {
                path: line[2..].to_string(),
                orig_path: None,
                index: '?',
                worktree: '?',
                kind: EntryKind::Untracked,
                submodule: None,
                sides: None,
            }),
            b'!' => Some(StatusEntry {
                path: line[2..].to_string(),
                orig_path: None,
                index: '!',
                worktree: '!',
                kind: EntryKind::Ignored,
                submodule: None,
                sides: None,
            }),
            _ => None, // `# ...` headers
        };
        entries.extend(entry);
    }
    entries
}

/// Raw `git status --porcelain=v2 -z --untracked-files=all` output (the watcher digests it).
pub async fn status_raw(cli: &GitCli, worktree: &Path) -> Result<Vec<u8>, GbError> {
    let out =
        cli.run(GitInvocation::new(worktree, ["status", "--porcelain=v2", "-z", "--untracked-files=all"])).await?;
    Ok(out.stdout)
}

/// The git dir of a linked worktree (its `.git` is a file); `None` for the main one.
fn linked_git_dir(worktree: &Path) -> Option<std::path::PathBuf> {
    let dot = worktree.join(".git");
    if dot.is_dir() {
        return None;
    }
    let text = std::fs::read_to_string(&dot).ok()?;
    let dir = text.lines().find_map(|l| l.strip_prefix("gitdir:")).map(str::trim)?;
    Some(worktree.join(dir))
}

/// A linked worktree whose checkout is still being written (`git worktree add`): its index
/// isn't there yet, so a status now would call every HEAD file deleted and every file already on
/// disk untracked. Such a worktree has no counts yet; its index appearing (watched in its git
/// dir) triggers the read.
pub fn checkout_pending(worktree: &Path) -> bool {
    linked_git_dir(worktree)
        .is_some_and(|g| !g.join("index").exists() && gix::open(worktree).is_ok_and(|r| r.head_id().is_ok()))
}

/// A linked worktree's index is locked (a git command is writing it, often briefly): its counts
/// are left as they were, and the index's rename when the lock goes triggers the read.
pub fn index_locked(worktree: &Path) -> bool {
    linked_git_dir(worktree).is_some_and(|g| g.join("index.lock").exists())
}

/// `worktree`'s index file.
pub(crate) fn index_file(worktree: &Path) -> PathBuf {
    linked_git_dir(worktree).unwrap_or_else(|| worktree.join(".git")).join("index")
}

/// A file's size, modification time and (on Unix) inode: while none of them moved, neither did
/// its contents (git writes a file by renaming a new one into place).
pub(crate) type FileStat = (u64, std::time::SystemTime, u64);

pub(crate) fn file_stat(file: &Path) -> Option<FileStat> {
    let m = std::fs::metadata(file).ok()?;
    #[cfg(unix)]
    let ino = std::os::unix::fs::MetadataExt::ino(&m);
    #[cfg(not(unix))]
    let ino = 0;
    Some((m.len(), m.modified().ok()?, ino))
}

/// `index_digest` per worktree, kept with the stat of the index file it was read from: the index
/// is parsed again only once that moved.
#[derive(Default, Clone)]
pub(crate) struct IndexDigests(Arc<Mutex<HashMap<PathBuf, (FileStat, u64)>>>);

impl std::fmt::Debug for IndexDigests {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("IndexDigests")
    }
}

impl IndexDigests {
    /// Blocking: it may parse the whole index.
    pub(crate) fn get(&self, worktree: &Path) -> Option<u64> {
        // Taken before the read: an index written meanwhile has another stat, so the next call
        // reads it again.
        let stat = file_stat(&index_file(worktree))?;
        if let Some((held, digest)) = self.0.lock().expect("index digests poisoned").get(worktree)
            && *held == stat
        {
            return Some(*digest);
        }
        let digest = index_digest(worktree)?;
        self.0.lock().expect("index digests poisoned").insert(worktree.to_path_buf(), (stat, digest));
        Some(digest)
    }

    /// `get`, off the async runtime's threads.
    pub(crate) async fn read(&self, worktree: &Path) -> Option<u64> {
        let (digests, worktree) = (self.clone(), worktree.to_path_buf());
        tokio::task::spawn_blocking(move || digests.get(&worktree)).await.ok().flatten()
    }
}

/// How many `git status` run at once, every repository's together: the worktrees the tabs show
/// (`active`), and apart from them the others, so a burst of background reads (every worktree
/// of every tab at startup, say) never holds up a shown one's.
fn status_slots(active: bool) -> &'static Semaphore {
    static SLOTS: OnceLock<(Semaphore, Semaphore)> = OnceLock::new();
    let (shown, others) = SLOTS.get_or_init(|| {
        let n = std::thread::available_parallelism().map_or(2, |n| n.get() / 2).clamp(2, 4);
        (Semaphore::new(n), Semaphore::new(n))
    });
    if active { shown } else { others }
}

/// A digest of the entries of `worktree`'s index (path, blob, mode, stage and flags), without
/// their stat info: what a refresh rewrites leaves it as it was, so an index change that keeps it
/// can't change what status says. `None` when the index can't be read.
pub(crate) fn index_digest(worktree: &Path) -> Option<u64> {
    use std::hash::{Hash, Hasher};
    let hash = crate::oid::hash_of(worktree).unwrap_or(gix::hash::Kind::Sha1);
    let index = gix::index::File::at(index_file(worktree), hash, false, Default::default()).ok()?;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for e in index.entries() {
        e.path(&index).hash(&mut h);
        e.id.as_bytes().hash(&mut h);
        (e.mode.bits(), e.flags.bits()).hash(&mut h);
    }
    Some(h.finish())
}

/// A terminal's multi-step command (a rebase, `git am`, a cherry-pick or revert of several
/// commits) may be between two of its steps in this worktree: a refresh holding `index.lock`
/// just then would make its next step fail, so reads leave the index alone meanwhile.
pub(crate) fn sequence_running(worktree: &Path) -> bool {
    let git_dir = linked_git_dir(worktree).unwrap_or_else(|| worktree.join(".git"));
    ["rebase-merge", "rebase-apply", "sequencer"].iter().any(|d| git_dir.join(d).is_dir())
}

/// [`status_raw`], refreshing the index's stat info as `git status` does in a terminal while
/// `permit` allows (and no multi-step command is under way there, `sequence_running`). A
/// refresh that can't take `index.lock` at once is skipped by git, without an error.
pub(crate) async fn status_raw_refreshing(
    cli: &GitCli,
    worktree: &Path,
    permit: Option<&RefreshPermit<'_>>,
) -> Result<Vec<u8>, GbError> {
    let inv = GitInvocation::new(worktree, ["status", "--porcelain=v2", "-z", "--untracked-files=all"]);
    let inv = match permit {
        Some(p) if !sequence_running(worktree) => inv.refresh_index(p),
        _ => inv,
    };
    Ok(cli.run(inv).await?.stdout)
}

/// A status read anyone may wait on (`WipCache::read_status`): the output, parsed, and the
/// index's entries just before it (`index_digest`).
pub(crate) type SharedRead = Shared<BoxFuture<'static, Result<(Arc<ParsedStatus>, Option<u64>), GbError>>>;

/// The status read running per worktree, by its stamp (`WipCache::read_status`).
#[derive(Default)]
pub(crate) struct StatusReads(Mutex<HashMap<PathBuf, (u64, SharedRead)>>);

impl std::fmt::Debug for StatusReads {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("StatusReads")
    }
}

/// One `WipCache::read_status`.
pub(crate) struct StatusRead {
    /// The stamp taken when it started.
    pub stamp: u64,
    pub parsed: Arc<ParsedStatus>,
    /// The index's entries just before it started (`index_digest`).
    pub index: Option<u64>,
    /// What the cache held before it (or, for a caller that shared it, what the first of them
    /// put).
    pub before: Option<crate::snapshot::WipEntry>,
}

impl WipCache {
    /// A refresh permit for this repository's reads, while no write runs (see `gated`).
    pub(crate) fn refresh_permit(&self) -> Option<RefreshPermit<'static>> {
        self.gate.as_ref().and_then(RefreshPermit::try_read)
    }

    /// The stamp of the last status read started: a read stamped above it starts later.
    pub(crate) fn now(&self) -> u64 {
        self.seq.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// `root`'s status for the cache's readers (graph builds, the watcher, a first `fileList`),
    /// kept in the cache (`put_parsed`); `refresh`: refreshing the index if it may. One read
    /// serves everyone who asks while it runs, if it started after their `since` (a `now()`
    /// taken when their question arose: what changed before then, it sees). Otherwise a new
    /// one starts, for later callers to share. It waits for a slot (`status_slots`) first.
    pub(crate) async fn read_status(
        &self,
        cli: &GitCli,
        root: &Path,
        since: u64,
        refresh: bool,
    ) -> Result<StatusRead, GbError> {
        let key = crate::platform::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        let (stamp, read) = {
            let mut reads = self.reads.0.lock().expect("wip cache poisoned");
            match reads.get(&key) {
                Some((stamp, read)) if *stamp > since => (*stamp, read.clone()),
                _ => {
                    let stamp = self.stamp();
                    let permit = if refresh { self.refresh_permit() } else { None };
                    let shown = self.active().is_none_or(|a| a == key);
                    let (cli, root, at, digests) =
                        (cli.clone(), root.to_path_buf(), key.clone(), self.index_digests.clone());
                    let read = async move {
                        let _slot = status_slots(shown).acquire().await;
                        let index = digests.read(&at).await;
                        let raw = status_raw_refreshing(&cli, &root, permit.as_ref()).await?;
                        Ok((Arc::new(ParsedStatus::new(&raw)), index))
                    }
                    .boxed()
                    .shared();
                    reads.insert(key.clone(), (stamp, read.clone()));
                    (stamp, read)
                }
            }
        };
        let res = read.await;
        {
            let mut reads = self.reads.0.lock().expect("wip cache poisoned");
            if reads.get(&key).is_some_and(|(s, _)| *s == stamp) {
                reads.remove(&key);
            }
        }
        let (parsed, index) = res?;
        let before = self.put_parsed(root, stamp, parsed.clone());
        Ok(StatusRead { stamp, parsed, index, before })
    }
}

pub async fn status(cli: &GitCli, worktree: &Path) -> Result<Vec<StatusEntry>, GbError> {
    Ok(parse_porcelain_v2(&status_raw(cli, worktree).await?))
}

/// [`status`] of a worktree no tab may show, in the background reads' share of the slots (`status_slots`).
pub(crate) async fn status_in_background(cli: &GitCli, worktree: &Path) -> Result<Vec<StatusEntry>, GbError> {
    let _slot = status_slots(false).acquire().await;
    status(cli, worktree).await
}

/// Past this many bytes of paths, [`status_of`] reads the whole status: `status` takes its
/// pathspecs on the command line only (no `--pathspec-from-file`), which Windows caps at 32K.
const STATUS_OF_ARGV: usize = 8 * 1024;

/// [`status`] of `paths` only (literal pathspecs: a folder's with every file under it), so a
/// write on a few files costs what they do, not a scan of the whole worktree. A rename shows as
/// one only when both its paths are among them. Many paths: the whole status.
pub async fn status_of(cli: &GitCli, worktree: &Path, paths: &[String]) -> Result<Vec<StatusEntry>, GbError> {
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    if paths.iter().map(|p| p.len() + 1).sum::<usize>() > STATUS_OF_ARGV {
        return status(cli, worktree).await;
    }
    let args = ["status", "--porcelain=v2", "-z", "--untracked-files=all", "--"]
        .into_iter()
        .map(String::from)
        .chain(paths.iter().cloned());
    let out = cli.run(GitInvocation::new(worktree, args).env("GIT_LITERAL_PATHSPECS", "1")).await?;
    Ok(parse_porcelain_v2(&out.stdout))
}

pub fn summarize(entries: &[StatusEntry]) -> WipCounts {
    let mut c = WipCounts::default();
    for e in entries {
        match e.kind {
            EntryKind::Ignored => {}
            EntryKind::Unmerged => c.conflicted += 1,
            EntryKind::Untracked => c.added += 1,
            _ if e.index == 'D' || e.worktree == 'D' => c.deleted += 1,
            _ if e.index == 'A' => c.added += 1,
            EntryKind::Renamed if e.index == 'R' => c.renamed += 1,
            _ => c.modified += 1,
        }
    }
    c
}

#[cfg(test)]
mod tests;
