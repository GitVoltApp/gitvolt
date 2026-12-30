//! The worktree against its index and HEAD, from one `git status`: what a stash of some files is picked from, where
//! each question was a git process of its own (`rev-parse`, `diff-index`, `diff`, `ls-files`).

use super::merge::{Change, Pair};
use super::{Bytes, raw_names, within};
use crate::error::GbError;
use crate::git::{GitCli, GitInvocation};
use std::collections::BTreeSet;
use std::path::Path;

/// What one `git status` said, in path order.
#[derive(Debug, Default)]
pub(crate) struct Seen {
    /// Each file staged, with HEAD's entry and the index's (`git diff-index --cached --no-renames HEAD`).
    pub(super) staged: Vec<Pair>,
    /// Each tracked file that isn't HEAD's, in the index or on disk, with HEAD's entry.
    pub(super) changed: Vec<(Bytes, Option<super::merge::Entry>)>,
    /// The files with only the intent to add them staged (`git add -N`): in the index, but in none of its trees.
    pub(super) intended: Vec<Bytes>,
    /// The files with unstaged changes, and the untracked ones (`stash -u`'s).
    pub(super) unstaged: BTreeSet<Bytes>,
    /// Every tracked path listed, the unmerged ones too, as text.
    pub(super) tracked: BTreeSet<String>,
    pub(super) unmerged: bool,
    /// Each staged rename's old and new path, as `diff-index -M` pairs them.
    pub(super) renames: Vec<(Bytes, Bytes)>,
}

impl Seen {
    pub(super) async fn read(cli: &GitCli, root: &Path) -> Result<Self, GbError> {
        let args = ["status", "--porcelain=v2", "-z", "--untracked-files=all", "--no-renames"];
        let mut seen = Self::parse(&cli.run(GitInvocation::new(root, args)).await?.stdout)?;
        // A rename is a deletion and an addition git found alike: with only one of the two staged, there's none.
        if seen.staged.iter().any(|(_, _, new)| new.is_none()) && seen.staged.iter().any(|(_, old, _)| old.is_none()) {
            let args = ["diff-index", "--cached", "-M", "--name-status", "-z", "HEAD"];
            let mut it = raw_names(cli, root, &args).await?.into_iter();
            while let (Some(status), Some(a)) = (it.next(), it.next()) {
                if status.starts_with(b"R") {
                    let Some(b) = it.next() else { break };
                    seen.renames.push((a, b));
                }
            }
        }
        Ok(seen)
    }

    /// Porcelain v2 with `-z` and no renames (git-status(1)), as bytes: a name needn't be UTF-8.
    fn parse(out: &[u8]) -> Result<Self, GbError> {
        let mut seen = Self::default();
        for line in out.split(|b| *b == 0).filter(|l| !l.is_empty()) {
            let unreadable = || GbError::other(format!("unreadable status line: {}", String::from_utf8_lossy(line)));
            match line[0] {
                // `1 <XY> <sub> <mH> <mI> <mW> <hH> <hI> <path>`
                b'1' => {
                    let f: Vec<&[u8]> = line.splitn(9, |b| *b == b' ').collect();
                    let [_, xy, sub, mode_head, mode_index, _, head, index, path] = f[..] else {
                        return Err(unreadable());
                    };
                    let [x, y] = *xy else { return Err(unreadable()) };
                    let entry = |mode: &[u8], id: &[u8]| {
                        let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
                        (mode != b"000000").then(|| (text(mode), text(id)))
                    };
                    let (path, head) = (path.to_vec(), entry(mode_head, head));
                    if x != b'.' {
                        seen.staged.push((path.clone(), head.clone(), entry(mode_index, index)));
                    }
                    if (x, y) == (b'.', b'A') {
                        seen.intended.push(path.clone());
                    }
                    // A submodule with nothing but untracked files in it has no change to stash.
                    if y != b'.' && sub != b"S..U" {
                        seen.unstaged.insert(path.clone());
                    }
                    seen.tracked.insert(String::from_utf8_lossy(&path).into_owned());
                    seen.changed.push((path, head));
                }
                // `u <XY> <sub> <m1> <m2> <m3> <mW> <h1> <h2> <h3> <path>`
                b'u' => {
                    let path = line.splitn(11, |b| *b == b' ').nth(10).ok_or_else(unreadable)?;
                    seen.unmerged = true;
                    seen.unstaged.insert(path.to_vec());
                    seen.tracked.insert(String::from_utf8_lossy(path).into_owned());
                }
                b'?' => drop(seen.unstaged.insert(line.get(2..).ok_or_else(unreadable)?.to_vec())),
                b'#' | b'!' => {}
                _ => return Err(unreadable()),
            }
        }
        seen.staged.sort();
        seen.changed.sort();
        Ok(seen)
    }

    /// `asked` and the other side of each staged rename with a side in them: a stash of one side alone would leave
    /// half the rename staged (a deletion, or a copy).
    pub(super) fn with_renames(&self, asked: Vec<Bytes>) -> Vec<Bytes> {
        let mut out = asked.clone();
        for (a, b) in &self.renames {
            if within(a, &asked) || within(b, &asked) {
                for p in [a, b] {
                    if !within(p, &out) {
                        out.push(p.clone());
                    }
                }
            }
        }
        out
    }

    /// The files under `scope` with unstaged changes, and its untracked files.
    pub(super) fn unstaged_in(&self, scope: &[Bytes]) -> Vec<Bytes> {
        self.unstaged.iter().filter(|p| within(p, scope)).cloned().collect()
    }

    /// What's staged under `scope`.
    pub(super) fn staged_in(&self, scope: &[Bytes]) -> Vec<Pair> {
        self.staged.iter().filter(|(p, _, _)| within(p, scope)).cloned().collect()
    }

    /// `staged_in`'s new sides.
    pub(super) fn index_in(&self, scope: &[Bytes]) -> Vec<Change> {
        self.staged_in(scope).into_iter().map(|(p, _, new)| (p, new)).collect()
    }
}
