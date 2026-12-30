//! Changed-file lists from `git diff-tree` / `git diff` with
//! `-z --raw --numstat`. Each `FileChange` carries the exact blob source of both sides, so the
//! diff viewer never re-derives them.

use crate::api::{FileStamp, file_stamp};
use crate::blob::{read_bounded, safe_join};
use crate::commit::parse_commit;
use crate::details::read_commit;
use crate::error::{GbError, GbErrorKind};
use crate::git::{GitCli, GitInvocation};
use crate::oid::parse_oid;
use crate::payload::{BlobSource, FileChange, FileListPayload, SubmoduleState};
use crate::status::{EntryKind, StatusEntry, SubmoduleFlags, status, status_of};
use crate::write::queue::RefreshPermit;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;
use ts_rs::TS;

mod counts;

use counts::{Rest, Side};

/// Above this size (either side), the diff viewer asks before loading.
pub const LARGE_FILE_BYTES: u64 = 2 * 1024 * 1024;
/// The same for a side read raw (an image, a PDF, audio, video, a font): its bytes go to the UI
/// as they are, never as text for the editor, so a larger one loads at once.
pub const LARGE_PREVIEW_BYTES: u64 = 16 * 1024 * 1024;
/// The hard ceiling per side, even when the user chose "load anyway" (matches the UI's 64 MiB
/// content cache).
pub const MAX_FORCED_BYTES: u64 = 64 * 1024 * 1024;
/// Git's binary heuristic (xdiff's `buffer_is_binary`): a NUL in the first 8000 bytes.
pub const BINARY_SNIFF_BYTES: usize = 8000;
pub const SUBMODULE_MODE: u32 = 0o160000;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[ts(export)]
pub enum DiffSpec {
    /// A commit against one of its parents (0-based; ignored for a root commit).
    Commit { id: String, parent: u32 },
    /// `from` → `to`.
    Compare { from: String, to: String },
    /// A commit against a worktree's files ("Compare with working tree").
    Worktree { from: String, worktree: String },
    /// A worktree's changes: index vs HEAD, or worktree vs index plus untracked files.
    Wip { worktree: String, staged: bool },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawChange {
    /// `A`, `C`, `D`, `M`, `R`, `T`, `U` or `X` (the similarity score after R/C is dropped).
    pub status: char,
    pub old_mode: u32,
    pub new_mode: u32,
    /// Full hex ids (callers pass `--no-abbrev`). All zeros means absent, or the worktree side.
    pub old_oid: String,
    pub new_oid: String,
    pub path: String,
    pub old_path: Option<String>,
    /// `None` for binary files (numstat prints `-`).
    pub additions: Option<u32>,
    pub deletions: Option<u32>,
    /// Whether a numstat record actually matched this path. `false` (with `additions`/`deletions`
    /// both `None`) means git never computed a content diff for this path at all — the raw
    /// record is a stat-dirty phantom, not a real change (see `drop_phantom_stat_dirty`). `true`
    /// with `None`/`None` means a real binary diff (numstat prints `-\t-`).
    pub has_numstat: bool,
}

pub fn is_null_oid(oid: &str) -> bool {
    oid.bytes().all(|b| b == b'0')
}

/// Parses `-z --raw --numstat` output: every raw record first, then every numstat record
/// (git-diff(1), "Raw output format"). Numstat values are matched to raw records by path, not
/// position, so an odd record (e.g. an unmerged path) can't shift the numbers.
pub fn parse_raw_numstat(out: &[u8]) -> Result<Vec<RawChange>, GbError> {
    let bad = |m: String| GbError::other(format!("unexpected git diff output: {m}"));
    let text = |t: &[u8]| String::from_utf8_lossy(t).into_owned();
    let mut tokens = out.split(|b| *b == 0).peekable();
    let mut changes = Vec::new();
    while let Some(tok) = tokens.next_if(|t| t.first() == Some(&b':')) {
        let header = text(tok);
        let f: Vec<&str> = header[1..].split(' ').collect();
        let [old_mode, new_mode, old_oid, new_oid, status] = f[..] else {
            return Err(bad(format!("raw record {header:?}")));
        };
        let status = status.chars().next().ok_or_else(|| bad(format!("empty status in {header:?}")))?;
        let mode = |s: &str| u32::from_str_radix(s, 8).map_err(|e| bad(format!("mode {s:?}: {e}")));
        let first = tokens.next().map(text).ok_or_else(|| bad(format!("missing path after {header:?}")))?;
        let (path, old_path) = if matches!(status, 'R' | 'C') {
            (
                tokens.next().map(text).ok_or_else(|| bad(format!("missing rename target after {header:?}")))?,
                Some(first),
            )
        } else {
            (first, None)
        };
        changes.push(RawChange {
            status,
            old_mode: mode(old_mode)?,
            new_mode: mode(new_mode)?,
            old_oid: old_oid.into(),
            new_oid: new_oid.into(),
            path,
            old_path,
            additions: None,
            deletions: None,
            has_numstat: false,
        });
    }
    let mut stats: HashMap<String, (Option<u32>, Option<u32>)> = HashMap::new();
    while let Some(tok) = tokens.next() {
        if tok.is_empty() {
            continue;
        }
        let line = text(tok);
        let mut parts = line.splitn(3, '\t');
        let (Some(a), Some(d), Some(p)) = (parts.next(), parts.next(), parts.next()) else {
            return Err(bad(format!("numstat record {line:?}")));
        };
        let path = if p.is_empty() {
            let _old = tokens.next();
            tokens.next().map(text).ok_or_else(|| bad(format!("missing rename target in numstat {line:?}")))?
        } else {
            p.to_string()
        };
        stats.insert(path, (a.parse().ok(), d.parse().ok()));
    }
    for c in &mut changes {
        if let Some(&(a, d)) = stats.get(&c.path) {
            c.additions = a;
            c.deletions = d;
            c.has_numstat = true;
        }
    }
    Ok(changes)
}

/// Whether `oid` is both non-null and actually stored in the object database. `git diff`/`git
/// diff-tree` sometimes print a real-looking (but never-written) transient hash for a new-side
/// file that differs from the index — e.g. `diffcore-rename`'s hashing of a rename destination
/// fills in `p->two->oid` even for a worktree-only file — so a non-null oid alone doesn't mean
/// the blob is fetchable. This is the one check that does, in a single in-process lookup (no
/// second git process, so no time-of-check/time-of-use gap against a changing worktree).
fn object_exists(repo: &gix::Repository, oid: &str) -> bool {
    gix::ObjectId::from_hex(oid.as_bytes()).is_ok_and(|id| repo.has_object(id))
}

fn side(repo: &gix::Repository, oid: &str, mode: u32, new_side: bool, worktree: Option<&str>) -> BlobSource {
    if mode == 0 {
        return BlobSource::Absent;
    }
    if mode == SUBMODULE_MODE {
        // A dirty submodule's new-side oid can be null too; resolved later, once a worktree read
        // is available (`resolve_dirty_submodules`).
        return BlobSource::Submodule { oid: oid.to_string() };
    }
    match (new_side, worktree) {
        (true, Some(w)) if !object_exists(repo, oid) => BlobSource::Worktree { worktree: w.to_string() },
        _ if is_null_oid(oid) => BlobSource::Absent,
        _ => BlobSource::Object { oid: oid.to_string() },
    }
}

fn to_changes(repo: &gix::Repository, raw: Vec<RawChange>, worktree: Option<&str>) -> Vec<FileChange> {
    raw.into_iter()
        .map(|c| FileChange {
            submodule: c.old_mode == SUBMODULE_MODE || c.new_mode == SUBMODULE_MODE,
            conflict: None,
            submodule_state: None,
            old: side(repo, &c.old_oid, c.old_mode, false, worktree),
            new: side(repo, &c.new_oid, c.new_mode, true, worktree),
            status: c.status.to_string(),
            path: c.path,
            old_path: c.old_path,
            additions: c.additions,
            deletions: c.deletions,
        })
        .collect()
}

/// A conflicted path shows as two raw records under a plain (unstaged) `git diff`: a placeholder
/// `U` record (mode/oids all zero, nothing useful) and an `M` record carrying the real "ours"
/// (index stage 2) oid as old and the null oid (the conflict-marked worktree file) as new — with
/// the numstat counts attached to the `M` record. Left alone, both become separate `FileChange`s
/// for the same path and the counts get totalled twice. Keep one `U` entry per such path, with
/// the `M` record's oids/mode/counts.
fn collapse_unmerged(changes: Vec<RawChange>) -> Vec<RawChange> {
    let mut groups: HashMap<String, Vec<RawChange>> = HashMap::new();
    for c in changes {
        groups.entry(c.path.clone()).or_default().push(c);
    }
    let mut out: Vec<RawChange> = groups
        .into_values()
        .flat_map(|mut group| {
            if group.len() > 1 && group.iter().any(|c| c.status == 'U') {
                group.retain(|c| c.status != 'U');
                if let Some(m) = group.first_mut() {
                    m.status = 'U';
                }
            }
            group
        })
        .collect();
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

/// A dirty submodule's new-side oid comes back null from `git diff`/`git diff-tree`: neither
/// command tries to hash the submodule's checked-out commit. Resolve it to what's actually
/// checked out there. `Absent` if the submodule isn't initialized, isn't a git repository, has no
/// commits yet, or the path (its last component isn't re-canonicalized by `safe_join`) is itself
/// a symlink — e.g. a committed `sub -> .git` alias must not resolve to the *superproject's* HEAD.
///
/// This opens `dir` with `gix::open`, never `git`'s own repository discovery (which walks
/// upward through parent directories looking for a `.git`): an empty or not-yet-initialized
/// submodule directory would otherwise silently resolve to the enclosing superproject's HEAD.
/// `gix::open` only ever considers `dir` itself and `dir/.git`, so there's no such fallback.
fn resolve_submodule_head(wt: &Path, path: &str) -> BlobSource {
    let Ok(dir) = safe_join(wt, path) else { return BlobSource::Absent };
    let Ok(meta) = std::fs::symlink_metadata(&dir) else { return BlobSource::Absent };
    if !meta.is_dir() {
        return BlobSource::Absent;
    }
    match gix::open(&dir).ok().and_then(|repo| repo.head_id().ok().map(gix::ObjectId::from)) {
        Some(id) => BlobSource::Submodule { oid: id.to_string() },
        None => BlobSource::Absent,
    }
}

fn resolve_dirty_submodules(wt: &Path, files: &mut [FileChange]) {
    for f in files.iter_mut() {
        if f.submodule
            && let BlobSource::Submodule { oid } = &f.new
            && is_null_oid(oid)
        {
            f.new = resolve_submodule_head(wt, &f.path);
        }
    }
}

/// A WIP submodule row's state: `flags` from `git status`, and whether anything is checked out
/// at its path. `None` for any other row, a removed submodule, or when there's nothing to say.
fn submodule_state(wt: &Path, f: &FileChange, flags: Option<SubmoduleFlags>) -> Option<SubmoduleState> {
    if !f.submodule || f.status == "D" {
        return None;
    }
    let flags = flags.unwrap_or_default();
    let uninitialized = resolve_submodule_head(wt, &f.path) == BlobSource::Absent;
    let s = SubmoduleState {
        new_commits: flags.commit,
        modified_content: flags.modified,
        untracked_content: flags.untracked,
        uninitialized,
    };
    (s != SubmoduleState::default()).then_some(s)
}

/// Each submodule row's `submodule_state`, off the runtime (each submodule is opened).
async fn with_submodule_states(
    wt: &Path,
    mut files: Vec<FileChange>,
    flags: HashMap<String, SubmoduleFlags>,
) -> Result<Vec<FileChange>, GbError> {
    if !files.iter().any(|f| f.submodule) {
        return Ok(files);
    }
    let wt = wt.to_path_buf();
    off_runtime(move || {
        for f in files.iter_mut() {
            f.submodule_state = submodule_state(&wt, f, flags.get(&f.path).copied());
        }
        files
    })
    .await
}

fn diff_tree(tail: &[String]) -> Vec<String> {
    ["diff-tree", "-r", "-M", "--no-ext-diff", "--no-textconv", "--no-abbrev", "-z", "--raw", "--numstat"]
        .iter()
        .map(|s| s.to_string())
        .chain(tail.iter().cloned())
        .collect()
}

/// Porcelain `git diff` (index/worktree comparisons) for a read without a refresh permit.
/// `-c diff.autoRefreshIndex=false` (passed as argv, not repo config, so the user's own config
/// can't override it) stops git from rewriting `.git/index` to clear stat-dirty entries it finds
/// identical, which `git diff` does even with `GIT_OPTIONAL_LOCKS=0` — but it also makes git list
/// every merely-stat-dirty path as a phantom `M` with no real content diff. Callers must run
/// those results through `drop_phantom_stat_dirty`.
fn diff_porcelain(extra: &[&str]) -> Vec<String> {
    ["-c", "diff.autoRefreshIndex=false"].iter().map(|s| s.to_string()).chain(diff_refreshing(extra)).collect()
}

/// Porcelain `git diff` as in a terminal: a stat-dirty but identical path is re-hashed and
/// skipped, and the index refreshed for it. Only under a refresh permit (`GitInvocation::refresh_index`).
fn diff_refreshing(extra: &[&str]) -> Vec<String> {
    ["diff", "--no-ext-diff", "--no-textconv", "--no-abbrev", "-z", "--raw", "--numstat"]
        .iter()
        .chain(extra)
        .map(|s| s.to_string())
        .collect()
}

/// Past this many bytes of paths, the unstaged diff covers the whole worktree rather than the
/// paths status found changed: one command's argv holds at most `PATHSPEC_CHUNK` of them
/// (Windows caps a command line at 32K; elsewhere it holds them all, so one command runs), and
/// a few commands are still cheaper than one that re-reads every stat-dirty file. `git diff`
/// takes no `--pathspec-from-file`.
const PATHSPEC_LIMIT: usize = 64 * 1024;
const PATHSPEC_CHUNK: usize = if cfg!(windows) { 8 * 1024 } else { PATHSPEC_LIMIT };

/// `paths` in groups of at most `PATHSPEC_CHUNK` bytes, or `None` past `PATHSPEC_LIMIT` (the
/// caller diffs everything).
fn pathspec_chunks(paths: &[String]) -> Option<Vec<&[String]>> {
    if paths.iter().map(|p| p.len() + 1).sum::<usize>() > PATHSPEC_LIMIT {
        return None;
    }
    let mut chunks = Vec::new();
    let (mut start, mut bytes) = (0, 0);
    for (i, p) in paths.iter().enumerate() {
        if bytes > 0 && bytes + p.len() + 1 > PATHSPEC_CHUNK {
            chunks.push(&paths[start..i]);
            (start, bytes) = (i, 0);
        }
        bytes += p.len() + 1;
    }
    if start < paths.len() {
        chunks.push(&paths[start..]);
    }
    Some(chunks)
}

/// The worktree-vs-index diff of `paths` (literal pathspecs), chunked, or of the whole worktree
/// when there are too many. Refreshing as a terminal's `git diff` does under `permit`.
async fn unstaged_raw(
    cli: &GitCli,
    wt: &Path,
    paths: &[String],
    permit: Option<&RefreshPermit<'_>>,
) -> Result<Vec<RawChange>, GbError> {
    let permit = permit.filter(|_| !crate::status::sequence_running(wt));
    let args = |tail: &[String]| {
        let head = if permit.is_some() { diff_refreshing(&[]) } else { diff_porcelain(&[]) };
        head.into_iter().chain(tail.iter().cloned()).collect::<Vec<_>>()
    };
    let invocation = |tail: &[String]| {
        let inv = GitInvocation::new(wt, args(tail)).env("GIT_LITERAL_PATHSPECS", "1");
        match permit {
            Some(p) => inv.refresh_index(p),
            None => inv,
        }
    };
    let Some(chunks) = pathspec_chunks(paths) else {
        return parse_raw_numstat(&cli.run(invocation(&[])).await?.stdout);
    };
    let mut raw = Vec::new();
    for chunk in chunks {
        let tail: Vec<String> = std::iter::once("--".to_string()).chain(chunk.iter().cloned()).collect();
        raw.extend(parse_raw_numstat(&cli.run(invocation(&tail)).await?.stdout)?);
    }
    Ok(raw)
}

/// Drops the phantom `M` records `diff_porcelain` produces for a stat-dirty-but-content-identical
/// path: git flags the path as changed purely
/// because its stat info doesn't match the index, without ever reading it to check, so there's no
/// numstat record for it. A real change — including one that also happens to be stat-dirty —
/// always gets a numstat record (git has to read the file to diff it) and/or shows up in `git
/// status`, which does the real content comparison. Keep a record unless both signals agree it's
/// clean: `git status` doesn't consider the path dirty, and the numstat side is uninformative —
/// either no numstat record at all, or one that can't tell content changed from unchanged.
/// Binary paths are the latter: `--numstat` always prints `-\t-\tpath` (additions/deletions both
/// `None`) whether or not the bytes actually differ, so `has_numstat` alone can't rule out a
/// phantom binary entry; `dirty` has to decide those too.
fn drop_phantom_stat_dirty(raw: Vec<RawChange>, dirty: &HashSet<String>) -> Vec<RawChange> {
    raw.into_iter().filter(|c| !(may_be_phantom(c) && !dirty.contains(&c.path))).collect()
}

/// A record `drop_phantom_stat_dirty` drops unless `dirty` holds its path: an `M` whose numstat
/// can't tell it changed.
fn may_be_phantom(c: &RawChange) -> bool {
    c.status == 'M' && (!c.has_numstat || (c.additions.is_none() && c.deletions.is_none()))
}

/// Every path `git status` considers not-clean: staged, unstaged, untracked or conflicted. Used
/// as the ground truth for `drop_phantom_stat_dirty` (status does a real content comparison).
fn dirty_paths(entries: &[StatusEntry]) -> HashSet<String> {
    entries.iter().filter(|e| e.kind != EntryKind::Ignored).map(|e| e.path.clone()).collect()
}

/// The paths whose worktree side `git status` considers not-clean (`Y` isn't `.`): the ground
/// truth for the unstaged list's (worktree vs index) phantom filter. A path that's only staged
/// (`M.`) is clean there, however stat-dirty: `git apply --cached` (staging a hunk or line)
/// writes its index entry without stat info, so the read-only diff lists it as a phantom.
fn worktree_dirty_paths(entries: &[StatusEntry]) -> HashSet<String> {
    entries.iter().filter(|e| e.kind != EntryKind::Ignored && e.worktree != '.').map(|e| e.path.clone()).collect()
}

/// The blob id of each stage-0 index entry among `paths` (`ls-files -s`; every entry when they
/// don't fit one command line), by path.
async fn index_oids(cli: &GitCli, wt: &Path, paths: &[String]) -> Result<HashMap<String, String>, GbError> {
    let mut args: Vec<String> = ["ls-files", "-s", "-z"].iter().map(|s| s.to_string()).collect();
    if paths.iter().map(|p| p.len() + 1).sum::<usize>() <= PATHSPEC_CHUNK {
        args.push("--".into());
        args.extend(paths.iter().cloned());
    }
    let out = cli.run(GitInvocation::new(wt, args).env("GIT_LITERAL_PATHSPECS", "1")).await?;
    Ok(out
        .stdout
        .split(|b| *b == 0)
        .filter_map(|rec| {
            let rec = String::from_utf8_lossy(rec);
            let (meta, path) = rec.split_once('\t')?;
            let mut f = meta.split(' ');
            let oid = f.nth(1)?;
            (f.next()? == "0").then(|| (path.to_string(), oid.to_string()))
        })
        .collect())
}

async fn run(cli: &GitCli, cwd: &Path, args: Vec<String>) -> Result<Vec<RawChange>, GbError> {
    let out = cli.run(GitInvocation::new(cwd, args)).await?;
    parse_raw_numstat(&out.stdout)
}

/// Line count of an untracked text file up to `LARGE_FILE_BYTES`. `None` for anything else
/// (binary, too big, a symlink or not a file).
fn count_lines(path: &Path) -> Option<u32> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() > LARGE_FILE_BYTES {
        return None;
    }
    let bytes = read_bounded(path, LARGE_FILE_BYTES).ok()??;
    if bytes[..bytes.len().min(BINARY_SNIFF_BYTES)].contains(&0) {
        return None;
    }
    let lines =
        bytes.iter().filter(|&&b| b == b'\n').count() + usize::from(!bytes.is_empty() && !bytes.ends_with(b"\n"));
    Some(lines as u32)
}

/// The gix lookups (`to_changes`, dirty submodules) and untracked-file reads of a file list, on
/// the blocking pool: with `--untracked-files=all` and a large un-ignored folder they're a lot
/// of disk I/O.
async fn off_runtime<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, GbError> {
    tokio::task::spawn_blocking(f).await.map_err(|e| GbError::other(format!("file list task failed: {e}")))
}

/// `raw` as `FileChange`s, off the runtime; for a worktree side, with dirty submodules resolved.
async fn changes(
    repo: &gix::ThreadSafeRepository,
    raw: Vec<RawChange>,
    worktree: Option<(PathBuf, String)>,
) -> Result<Vec<FileChange>, GbError> {
    let repo = repo.clone();
    off_runtime(move || {
        let mut files = to_changes(&repo.to_thread_local(), raw, worktree.as_ref().map(|(_, name)| name.as_str()));
        if let Some((wt, _)) = &worktree {
            resolve_dirty_submodules(wt, &mut files);
        }
        files
    })
    .await
}

fn resolved(worktree: Option<&Path>) -> Result<&Path, GbError> {
    worktree.ok_or_else(|| GbError::other("worktree diff requested without a validated worktree"))
}

/// The image types the image diff shows (`ui/src/image/sources.ts`'s `IMAGE_MIME`).
const IMAGE_DIFF_EXTENSIONS: [&str; 9] = ["png", "jpg", "jpeg", "gif", "webp", "avif", "bmp", "ico", "svg"];

/// An image path without its extension (folder and stem). `None` for any other file, and for a
/// name that's only an extension (`.png`).
fn image_stem(path: &str) -> Option<&str> {
    let (stem, ext) = path.rsplit_once('.')?;
    let name = stem.rsplit_once('/').map_or(stem, |(_, n)| n);
    (!name.is_empty() && IMAGE_DIFF_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str())).then_some(stem)
}

/// A format change (`shot.png` deleted, `shot.webp` added) as one renamed row, so the image diff
/// compares the two: git's rename detection is by content, and a re-encoded image shares none.
/// Display only (nothing staged or committed changes), within one list: a WIP pair whose halves
/// are in different stages stays two rows. Only an unambiguous pair: exactly one deleted and one
/// added image with that folder and stem. The row keeps the deleted side's line count and the
/// added side's (an SVG's), so the totals don't change.
fn pair_image_conversions(mut files: Vec<FileChange>) -> Vec<FileChange> {
    fn candidate<'a>(f: &'a FileChange, status: &str) -> Option<&'a str> {
        if f.status == status && !f.submodule { image_stem(&f.path) } else { None }
    }
    let mut by_stem: HashMap<&str, (Vec<usize>, Vec<usize>)> = HashMap::new();
    for (i, f) in files.iter().enumerate() {
        if let Some(stem) = candidate(f, "D") {
            by_stem.entry(stem).or_default().0.push(i);
        } else if let Some(stem) = candidate(f, "A") {
            by_stem.entry(stem).or_default().1.push(i);
        }
    }
    let pairs: Vec<(usize, usize)> = by_stem
        .into_values()
        .filter_map(|(d, a)| match (&d[..], &a[..]) {
            ([d], [a]) => Some((*d, *a)),
            _ => None,
        })
        .collect();
    if pairs.is_empty() {
        return files;
    }
    let mut gone = HashSet::new();
    for (d, a) in pairs {
        let deleted = files[d].clone();
        let added = &mut files[a];
        added.status = "R".into();
        added.old_path = Some(deleted.path);
        added.old = deleted.old;
        added.deletions = deleted.deletions;
        gone.insert(d);
    }
    files.into_iter().enumerate().filter(|(i, _)| !gone.contains(i)).map(|(_, f)| f).collect()
}

fn totals(files: Vec<FileChange>) -> FileListPayload {
    let files = pair_image_conversions(files);
    let added: u64 = files.iter().filter_map(|f| f.additions).map(u64::from).sum();
    let deleted: u64 = files.iter().filter_map(|f| f.deletions).map(u64::from).sum();
    let added = u32::try_from(added).unwrap_or(u32::MAX);
    let deleted = u32::try_from(deleted).unwrap_or(u32::MAX);
    FileListPayload { files, added, deleted, version: None }
}

/// `wip_staged` of a worktree whose status is known: git diffs only the files whose records can't be made here.
async fn wip_staged_after(
    repo: &gix::ThreadSafeRepository,
    cli: &GitCli,
    wt: &Path,
    (mut raw, rest): (Vec<RawChange>, Rest),
) -> Result<Vec<FileChange>, GbError> {
    let paths = match rest {
        Rest::None => Vec::new(),
        Rest::Paths(paths) => paths,
        Rest::All => return wip_staged(repo, cli, wt).await,
    };
    let Some(chunks) = pathspec_chunks(&paths) else { return wip_staged(repo, cli, wt).await };
    for chunk in chunks {
        let args = diff_porcelain(&["-M", "--cached", "--"]).into_iter().chain(chunk.iter().cloned());
        let out = cli.run(GitInvocation::new(wt, args).env("GIT_LITERAL_PATHSPECS", "1")).await?;
        raw.extend(parse_raw_numstat(&out.stdout)?);
    }
    raw.sort_by(|a, b| a.path.cmp(&b.path));
    with_submodule_states(wt, changes(repo, raw, None).await?, HashMap::new()).await
}

/// A worktree's staged changes: index vs HEAD.
async fn wip_staged(repo: &gix::ThreadSafeRepository, cli: &GitCli, wt: &Path) -> Result<Vec<FileChange>, GbError> {
    let raw = run(cli, wt, diff_porcelain(&["-M", "--cached"])).await?;
    with_submodule_states(wt, changes(repo, raw, None).await?, HashMap::new()).await
}

/// A worktree's unstaged changes (worktree vs index, minus stat-dirty phantoms) plus its
/// untracked files, given that worktree's `git status` (`entries`). An untracked file in `reuse`
/// takes that line count instead of being read. The diff covers only the tracked paths status
/// found changed in the worktree: a worktree full of stat-dirty files (a fresh clone, a tool
/// that touched them) costs what its real changes do. `made`: the records made without git (`counts::records`).
async fn wip_unstaged(
    repo: &gix::ThreadSafeRepository,
    cli: &GitCli,
    wt: &Path,
    entries: Vec<StatusEntry>,
    (made, rest): (Vec<RawChange>, Rest),
    reuse: &HashMap<String, Option<u32>>,
    permit: Option<&RefreshPermit<'_>>,
) -> Result<Vec<FileChange>, GbError> {
    let name = wt.to_string_lossy().into_owned();
    let dirty = worktree_dirty_paths(&entries);
    let mut changed: Vec<String> = match rest {
        Rest::None => Vec::new(),
        Rest::Paths(paths) => paths,
        Rest::All => entries
            .iter()
            .filter(|e| !matches!(e.kind, EntryKind::Untracked | EntryKind::Ignored) && e.worktree != '.')
            .map(|e| e.path.clone())
            .collect(),
    };
    changed.sort();
    changed.dedup();
    // Nothing (else) tracked changed in the worktree: the diff could only list phantoms, so it's skipped.
    let mut raw = if changed.is_empty() {
        Vec::new()
    } else {
        drop_phantom_stat_dirty(collapse_unmerged(unstaged_raw(cli, wt, &changed, permit).await?), &dirty)
    };
    raw.extend(made);
    let conflicts: HashMap<String, crate::payload::ConflictKind> = entries
        .iter()
        .filter(|e| e.kind == EntryKind::Unmerged)
        .filter_map(|e| Some((e.path.clone(), crate::payload::ConflictKind::from_xy(e.index, e.worktree)?)))
        .collect();
    let flags: HashMap<String, SubmoduleFlags> =
        entries.iter().filter_map(|e| Some((e.path.clone(), e.submodule?))).collect();
    let staged_subs: std::collections::HashSet<String> =
        entries.iter().filter(|e| e.submodule.is_some() && e.index != '.').map(|e| e.path.clone()).collect();
    let changed = changes(repo, raw, Some((wt.to_path_buf(), name.clone()))).await?;
    let mut files = with_submodule_states(wt, changed, flags).await?;
    // A staged submodule whose only unstaged change is inside it (edits the superproject can't
    // stage: they're committed in the submodule) stays on the staged side alone, not split in two.
    files.retain(|f| {
        !(staged_subs.contains(&f.path) && f.submodule_state.is_some_and(|s| !s.new_commits && !s.uninitialized))
    });
    for f in files.iter_mut().filter(|f| f.status == "U") {
        f.conflict = conflicts.get(&f.path).copied();
    }
    let untracked: Vec<(StatusEntry, Option<Option<u32>>)> = entries
        .into_iter()
        .filter(|e| e.kind == EntryKind::Untracked)
        .map(|e| {
            let known = reuse.get(&e.path).copied();
            (e, known)
        })
        .collect();
    let wt = wt.to_path_buf();
    files.extend(
        off_runtime(move || {
            untracked
                .into_iter()
                .map(|(e, known)| {
                    let additions = known.unwrap_or_else(|| count_lines(&wt.join(&e.path)));
                    FileChange {
                        path: e.path,
                        old_path: None,
                        status: "A".into(),
                        additions,
                        deletions: additions.map(|_| 0),
                        old: BlobSource::Absent,
                        new: BlobSource::Worktree { worktree: name.clone() },
                        submodule: false,
                        conflict: None,
                        submodule_state: None,
                    }
                })
                .collect::<Vec<_>>()
        })
        .await?,
    );
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

/// Both of a worktree's WIP lists, `(staged, unstaged)`, exactly as `file_list` gives them, from
/// a status read already made (`entries`, the phantom filter's ground truth): what the watcher
/// keeps for the active tab. `reuse`: line counts already known for untracked files not
/// written to since (by path). With `permit`, the unstaged diff refreshes the index as in a
/// terminal; without, it changes nothing, like `file_list`.
/// Each diff runs only when `entries` lists a change on its side: a write that leaves the
/// worktree clean (most do) costs no diff, and a dirty one only the side it touched. And only over the files whose
/// records aren't made here from that status (`counts`).
pub(crate) async fn wip_lists(
    repo: &gix::ThreadSafeRepository,
    cli: &GitCli,
    wt: &Path,
    entries: Vec<StatusEntry>,
    reuse: &HashMap<String, Option<u32>>,
    permit: Option<&RefreshPermit<'_>>,
) -> Result<(FileListPayload, FileListPayload), GbError> {
    let tracked: Vec<StatusEntry> =
        entries.iter().filter(|e| !matches!(e.kind, EntryKind::Untracked | EntryKind::Ignored)).cloned().collect();
    let alike = !tracked.is_empty() && cli.reads_alike().await;
    let tracked = std::sync::Arc::new(tracked);
    let records = |side: Side| {
        let (wt, tracked) = (wt.to_path_buf(), tracked.clone());
        off_runtime(move || counts::records(&wt, &tracked, side, alike))
    };
    let staged = async { wip_staged_after(repo, cli, wt, records(Side::Staged).await?).await };
    let unstaged = async { wip_unstaged(repo, cli, wt, entries, records(Side::Unstaged).await?, reuse, permit).await };
    let (staged, unstaged) = futures_util::future::join(staged, unstaged).await;
    Ok((totals(staged?), totals(unstaged?)))
}

/// How long after its last write a file's stamp is trusted to change with its next one: a
/// filesystem's clock ticks coarsely (FAT's 2 s).
const SETTLED: Duration = Duration::from_secs(2);

/// What a repository's WIP lists read without a watch (`file_list_kept`) keep for the next
/// read of the same worktree, by worktree.
#[derive(Debug, Default)]
pub(crate) struct WipMemo(Mutex<HashMap<PathBuf, Memo>>);

#[derive(Debug, Default)]
struct Memo {
    /// Untracked files' line counts, by path, with the stamp each had before it was counted:
    /// reused while the file keeps it. Only files settled then (`SETTLED`).
    counts: HashMap<String, (FileStamp, Option<u32>)>,
    /// The index and HEAD under which nothing was staged: the staged list is empty while
    /// they stay.
    nothing_staged: Option<IndexHead>,
}

/// A worktree's index file stamp (git replaces the file on every write) and the commit its
/// HEAD names (`None`: unborn).
type IndexHead = (FileStamp, Option<gix::ObjectId>);

/// `wt`'s `IndexHead`, read without opening it: `None` when it can't be read, or HEAD names
/// something other than a branch.
fn index_head(repo: &gix::ThreadSafeRepository, wt: &Path) -> Option<IndexHead> {
    let git_dir = crate::worktree::git_dir_of(wt)?;
    let index = file_stamp(&git_dir.join("index"))?;
    let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let head = head.trim();
    let id = match head.strip_prefix("ref:").map(str::trim) {
        // Branches are shared by every worktree, so the repository's own refs hold it.
        Some(branch) if branch.starts_with("refs/heads/") => match repo.to_thread_local().try_find_reference(branch) {
            Ok(Some(mut r)) => Some(r.peel_to_id().ok()?.detach()),
            Ok(None) => None,
            Err(_) => return None,
        },
        Some(_) => return None,
        None => Some(gix::ObjectId::from_hex(head.as_bytes()).ok()?),
    };
    Some((index, id))
}

impl WipMemo {
    fn nothing_staged(&self, wt: &Path) -> Option<IndexHead> {
        self.0.lock().expect("wip memo poisoned").get(wt).and_then(|m| m.nothing_staged)
    }

    fn set_nothing_staged(&self, wt: &Path, under: IndexHead) {
        self.0.lock().expect("wip memo poisoned").entry(wt.to_path_buf()).or_default().nothing_staged = Some(under);
    }

    /// `wt`'s kept counts, taken out (`keep_counts` puts the next ones back).
    fn take_counts(&self, wt: &Path) -> HashMap<String, (FileStamp, Option<u32>)> {
        self.0.lock().expect("wip memo poisoned").get_mut(wt).map(|m| std::mem::take(&mut m.counts)).unwrap_or_default()
    }

    fn keep_counts(&self, wt: &Path, counts: HashMap<String, (FileStamp, Option<u32>)>) {
        self.0.lock().expect("wip memo poisoned").entry(wt.to_path_buf()).or_default().counts = counts;
    }
}

/// The unstaged list without a watch, keeping what the next read of `wt` reuses in `memo`:
/// the line counts of untracked files not written to since, and whether anything is staged.
async fn unstaged_kept(
    repo: &gix::ThreadSafeRepository,
    cli: &GitCli,
    wt: &Path,
    memo: &WipMemo,
) -> Result<Vec<FileChange>, GbError> {
    let before = index_head(repo, wt);
    let entries = status(cli, wt).await?;
    let staged = entries.iter().any(|e| !matches!(e.kind, EntryKind::Untracked | EntryKind::Ignored) && e.index != '.');
    if let Some(under) = before.filter(|b| !staged && index_head(repo, wt).as_ref() == Some(b)) {
        memo.set_nothing_staged(wt, under);
    }
    let untracked: Vec<String> =
        entries.iter().filter(|e| e.kind == EntryKind::Untracked).map(|e| e.path.clone()).collect();
    let (kept, root) = (memo.take_counts(wt), wt.to_path_buf());
    // Each untracked file's stamp before it's read: a write after it shows as a new one.
    let (stamps, reuse) = off_runtime(move || {
        let now = std::time::SystemTime::now();
        let mut stamps = HashMap::new();
        let mut reuse = HashMap::new();
        for path in untracked {
            let Some(stamp) = std::fs::symlink_metadata(root.join(&path)).ok().and_then(|m| FileStamp::of(&m)) else {
                continue;
            };
            if let Some((was, count)) = kept.get(&path)
                && *was == stamp
            {
                reuse.insert(path.clone(), *count);
            }
            if stamp.modified() + SETTLED <= now {
                stamps.insert(path, stamp);
            }
        }
        (stamps, reuse)
    })
    .await?;
    let files = wip_unstaged(repo, cli, wt, entries, (Vec::new(), Rest::All), &reuse, None).await?;
    let counts = files
        .iter()
        .filter(|f| f.old == BlobSource::Absent)
        .filter_map(|f| Some((f.path.clone(), (*stamps.get(&f.path)?, f.additions))))
        .collect();
    memo.keep_counts(wt, counts);
    Ok(files)
}

/// The staged list without a watch: none while the index and HEAD are as they were when
/// nothing was staged (`memo`).
async fn staged_kept(
    repo: &gix::ThreadSafeRepository,
    cli: &GitCli,
    wt: &Path,
    memo: &WipMemo,
) -> Result<Vec<FileChange>, GbError> {
    let now = index_head(repo, wt);
    if now.is_some() && memo.nothing_staged(wt) == now {
        return Ok(Vec::new());
    }
    let files = wip_staged(repo, cli, wt).await?;
    if let Some(under) = now.filter(|_| files.is_empty()) {
        memo.set_nothing_staged(wt, under);
    }
    Ok(files)
}

pub async fn file_list(
    repo: &gix::ThreadSafeRepository,
    cli: &GitCli,
    workdir: &Path,
    spec: &DiffSpec,
    worktree: Option<&Path>,
) -> Result<FileListPayload, GbError> {
    file_list_kept(repo, cli, workdir, spec, worktree, None).await
}

/// `file_list`, with a WIP list's read keeping what the next one reuses in `memo` (a
/// repository's own).
pub(crate) async fn file_list_kept(
    repo: &gix::ThreadSafeRepository,
    cli: &GitCli,
    workdir: &Path,
    spec: &DiffSpec,
    worktree: Option<&Path>,
    memo: Option<&WipMemo>,
) -> Result<FileListPayload, GbError> {
    let oid = |s: &str| parse_oid(repo.objects.object_hash(), s);
    let files = match spec {
        DiffSpec::Commit { id, parent } => {
            let id = oid(id)?;
            // The thread-local repo is dropped at the end of this statement, before any await.
            let parents = parse_commit(&read_commit(&repo.to_thread_local(), id)?)?.parents;
            let tail = match parents.get(*parent as usize) {
                Some(p) => vec![p.to_string(), id.to_string()],
                None if parents.is_empty() => vec!["--root".to_string(), "--no-commit-id".to_string(), id.to_string()],
                None => {
                    return Err(GbError::new(
                        GbErrorKind::InvalidInput,
                        format!(
                            "commit {id} has {} parent(s); there is no parent {}",
                            parents.len(),
                            u64::from(*parent) + 1
                        ),
                    ));
                }
            };
            let raw = run(cli, workdir, diff_tree(&tail)).await?;
            changes(repo, raw, None).await?
        }
        DiffSpec::Compare { from, to } => {
            let tail = vec![oid(from)?.to_string(), oid(to)?.to_string()];
            let raw = run(cli, workdir, diff_tree(&tail)).await?;
            changes(repo, raw, None).await?
        }
        DiffSpec::Worktree { from, .. } => {
            let wt = resolved(worktree)?;
            let from = oid(from)?.to_string();
            let name = wt.to_string_lossy().into_owned();
            let raw = run(cli, wt, diff_porcelain(&["-M", from.as_str(), "--"])).await?;
            // Only the records that may be phantoms are checked, against their paths' status and
            // index entries alone. `status` compares worktree/index/HEAD, not an arbitrary `from`:
            // a path clean there can still differ from a non-HEAD `from`. It's a phantom only if
            // its `from` side is the index's blob too, so any other path counts as dirty.
            let suspects: Vec<String> = raw.iter().filter(|c| may_be_phantom(c)).map(|c| c.path.clone()).collect();
            let raw = if suspects.is_empty() {
                raw
            } else {
                let (entries, index) =
                    futures_util::future::join(status_of(cli, wt, &suspects), index_oids(cli, wt, &suspects)).await;
                let mut dirty = dirty_paths(&entries?);
                let index = index?;
                dirty.extend(raw.iter().filter(|c| index.get(&c.path) != Some(&c.old_oid)).map(|c| c.path.clone()));
                drop_phantom_stat_dirty(raw, &dirty)
            };
            changes(repo, raw, Some((wt.to_path_buf(), name))).await?
        }
        DiffSpec::Wip { staged: true, .. } => match memo {
            Some(memo) => staged_kept(repo, cli, resolved(worktree)?, memo).await?,
            None => wip_staged(repo, cli, resolved(worktree)?).await?,
        },
        DiffSpec::Wip { staged: false, .. } => {
            let wt = resolved(worktree)?;
            match memo {
                Some(memo) => unstaged_kept(repo, cli, wt, memo).await?,
                None => {
                    let all = (Vec::new(), Rest::All);
                    wip_unstaged(repo, cli, wt, status(cli, wt).await?, all, &HashMap::new(), None).await?
                }
            }
        }
    };
    Ok(totals(files))
}

#[cfg(test)]
mod tests;
