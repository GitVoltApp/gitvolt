//! `--raw --numstat`'s records of the WIP lists, made in this process from the status just read, for the files whose
//! line counts are sure to be git's; the rest are git's to diff.
//!
//! git's Myers diff isn't always the shortest one: it leaves lines out that are common in the other file and stand
//! among lines it doesn't have, and it stops looking for the shortest past some 256 edits. Where neither applies the
//! diff is a shortest one, and every shortest one has the same counts.

use super::{BINARY_SNIFF_BYTES, LARGE_FILE_BYTES, RawChange};
use crate::rules::{Rules, blob, read, unset};
use crate::status::{EntryKind, StatusEntry};
use gix::ObjectId;
use std::collections::HashMap;
use std::path::Path;

/// Well under what git's own search gives up at.
const MOST_EDITS: usize = 200;

/// Which of the changed paths git is still to diff.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Rest {
    None,
    Paths(Vec<String>),
    /// All of them together: git may pair some as renames.
    All,
}

/// One side of the WIP lists: staged (the index against HEAD), or not (the worktree against the index).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Side {
    Staged,
    Unstaged,
}

/// The records of `side` made here, and what's left to git. Blocking; `alike`: `GitCli::reads_alike`.
pub(super) fn records(wt: &Path, entries: &[StatusEntry], side: Side, alike: bool) -> (Vec<RawChange>, Rest) {
    let letter = |e: &StatusEntry| if side == Side::Staged { e.index } else { e.worktree };
    let changed: Vec<&StatusEntry> = entries
        .iter()
        .filter(|e| !matches!(e.kind, EntryKind::Untracked | EntryKind::Ignored) && letter(e) != '.')
        .collect();
    if changed.is_empty() {
        return (Vec::new(), Rest::None);
    }
    let any = |l: char| changed.iter().any(|e| letter(e) == l);
    // An added and a deleted file may be one renamed, or (unstaged, as `diff.renames` may have it) an added one a copy;
    // a name that isn't UTF-8 can't be asked about by its text.
    let whole = any('R')
        || any('C')
        || (any('A') && (any('D') || side == Side::Unstaged))
        || changed.iter().any(|e| e.path.contains(char::REPLACEMENT_CHARACTER));
    // What changes the counts, the order or the paths.
    let config = ["diff.algorithm", "diff.context", "diff.orderFile", "diff.relative", "core.bigFileThreshold"];
    let repo = if whole || !alike { None } else { gix::open(wt).ok() };
    let rules = repo.as_ref().filter(|r| unset(r, &config)).and_then(|r| Rules::of(r, &*r.index_or_empty().ok()?));
    let (Some(repo), Some(mut rules)) = (repo, rules) else { return (Vec::new(), Rest::All) };
    let (mut made, mut rest) = (Vec::new(), Vec::new());
    for e in changed {
        match record(&repo, &mut rules, wt, e, side) {
            Some(r) => made.push(r),
            None => rest.push(e.path.clone()),
        }
    }
    (made, if rest.is_empty() { Rest::None } else { Rest::Paths(rest) })
}

fn regular(mode: u32) -> bool {
    matches!(mode, 0o100644 | 0o100755)
}

fn record(repo: &gix::Repository, rules: &mut Rules, wt: &Path, e: &StatusEntry, side: Side) -> Option<RawChange> {
    let s = e.sides.as_deref().filter(|_| e.submodule.is_none())?;
    let (status, old_mode, new_mode, old_oid, new_oid) = match side {
        Side::Staged => (e.index, s.head_mode, s.index_mode, &s.head, s.index.clone()),
        Side::Unstaged => (e.worktree, s.index_mode, s.worktree_mode, &s.index, "0".repeat(s.index.len())),
    };
    let there = match status {
        'M' => (true, true),
        'D' => (true, false),
        'A' if side == Side::Staged => (false, true),
        _ => return None,
    };
    let fits = |there: bool, mode: u32| if there { regular(mode) } else { mode == 0 };
    if !fits(there.0, old_mode) || !fits(there.1, new_mode) || !rules.plain_diff(repo, &e.path) {
        return None;
    }
    let object = |id: &str| blob(repo, ObjectId::from_hex(id.as_bytes()).ok()?, LARGE_FILE_BYTES);
    let old = if there.0 { object(old_oid)? } else { Vec::new() };
    let new = match (there.1, side) {
        (false, _) => Vec::new(),
        (true, Side::Staged) => object(&new_oid)?,
        (true, Side::Unstaged) => {
            let bytes = read(&crate::blob::safe_join(wt, &e.path).ok()?, LARGE_FILE_BYTES)?;
            rules.stored(repo, &e.path, bytes, ObjectId::from_hex(old_oid.as_bytes()).ok())?
        }
    };
    // Changed by its stat alone (or changed back since): git says whether it's listed.
    if there == (true, true) && old_mode == new_mode && old == new {
        return None;
    }
    let binary = |b: &[u8]| b[..b.len().min(BINARY_SNIFF_BYTES)].contains(&0);
    let counts = if binary(&old) || binary(&new) { None } else { Some(lines(&old, &new)?) };
    Some(RawChange {
        status,
        old_mode,
        new_mode,
        old_oid: old_oid.clone(),
        new_oid,
        path: e.path.clone(),
        old_path: None,
        additions: counts.map(|c| c.0),
        deletions: counts.map(|c| c.1),
        has_numstat: true,
    })
}

/// The lines added and deleted from `old` to `new` as `git diff --numstat` counts them; `None`: git may find a longer
/// diff than the shortest.
fn lines(old: &[u8], new: &[u8]) -> Option<(u32, u32)> {
    let split = |b| <[u8]>::split_inclusive(b, |c: &u8| *c == b'\n').collect::<Vec<&[u8]>>();
    let (a, b): (Vec<&[u8]>, Vec<&[u8]>) = (split(old), split(new));
    let head = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let tail = a[head..].iter().rev().zip(b[head..].iter().rev()).take_while(|(x, y)| x == y).count();
    let (from, to) = (&a[head..a.len() - tail], &b[head..b.len() - tail]);
    let counts = |added: usize, deleted: usize| Some((u32::try_from(added).ok()?, u32::try_from(deleted).ok()?));
    if from.is_empty() || to.is_empty() {
        return counts(to.len(), from.len());
    }
    // Each line's number, and how often each file has it.
    let mut known: HashMap<&[u8], (usize, usize, usize)> = HashMap::new();
    for l in &a {
        let n = known.len();
        known.entry(l).or_insert((n, 0, 0)).1 += 1;
    }
    for l in &b {
        let n = known.len();
        known.entry(l).or_insert((n, 0, 0)).2 += 1;
    }
    let ids = |lines: &[&[u8]]| lines.iter().map(|l| known[l].0).collect::<Vec<usize>>();
    let (x, y) = (ids(from), ids(to));
    let mut in_from = vec![false; known.len()];
    x.iter().for_each(|n| in_from[*n] = true);
    if !y.iter().any(|n| in_from[*n]) {
        return counts(y.len(), x.len());
    }
    let least = a.len().min(b.len());
    if left_out(from.iter().map(|l| known[l].2), least) || left_out(to.iter().map(|l| known[l].1), least) {
        return None;
    }
    let edits = shortest(&x, &y)?;
    let added = (edits + y.len()).checked_sub(x.len())? / 2;
    counts(added, edits - added)
}

/// Whether git may leave out one of these lines, given how often the other file has each: one it has often (past the
/// square root of a file's length at least), with lines it doesn't have before and after, and none in between that
/// it has now and then.
fn left_out(times: impl Iterator<Item = usize>, least: usize) -> bool {
    // In a run of such lines: one the other file doesn't have was seen, then one it has often.
    let (mut none, mut often) = (false, false);
    for n in times {
        if n == 0 {
            if often {
                return true;
            }
            none = true;
        } else if n * n > least || n >= 1024 {
            often = none;
        } else {
            (none, often) = (false, false);
        }
    }
    false
}

/// The length of a shortest edit script from `a` to `b` (Myers' greedy algorithm), up to `MOST_EDITS`.
fn shortest(a: &[usize], b: &[usize]) -> Option<usize> {
    let (n, m) = (a.len() as isize, b.len() as isize);
    let most = MOST_EDITS as isize;
    if (n - m).abs() > most {
        return None;
    }
    // The furthest `x` on each diagonal `x - y`, shifted by `most + 1`.
    let mut far = vec![0isize; 2 * MOST_EDITS + 3];
    let at = |k: isize| (k + most + 1) as usize;
    for d in 0..=most {
        for k in (-d..=d).step_by(2) {
            let down = k == -d || (k != d && far[at(k - 1)] < far[at(k + 1)]);
            let mut x = if down { far[at(k + 1)] } else { far[at(k - 1)] + 1 };
            while x < n && x - k < m && x - k >= 0 && a[x as usize] == b[(x - k) as usize] {
                x += 1;
            }
            far[at(k)] = x;
            if x >= n && x - k >= m {
                return Some(d as usize);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests;
