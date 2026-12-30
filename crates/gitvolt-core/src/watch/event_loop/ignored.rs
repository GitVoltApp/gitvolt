//! Ignored files' writes: a log a container or a dev server keeps appending to, in a tracked
//! folder (`log/` with its `.gitignore`), can't change what status says, yet each write read the
//! worktree's status again, every `STREAM_INTERVAL` for ever. A file whose writes keep coming is
//! asked about once (`git check-ignore`); an ignored one's writes are dropped from then on, as
//! they arrive (`Shared::all_ignored`), so an idle app neither runs git nor wakes for them.

use super::{Batch, Loop};
use crate::events::ChangeKind;
use crate::git::GitInvocation;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::time::Instant;

/// How long an answer holds: a global excludes file changes unseen until the next snapshot
/// (`GitState::ignores`), so an ignored file is asked about again this often while its writes
/// keep coming.
const IGNORE_TTL: Duration = Duration::from_secs(60);
/// Answers kept per worktree, at most; past it they're all asked again.
const IGNORE_MAX: usize = 4096;

/// Per worktree root: the files asked about, and when the first answer came.
#[derive(Default)]
pub(super) struct Answers {
    since: Option<Instant>,
    ignored: HashMap<String, bool>,
}

impl Loop {
    /// Drops the writes to files found ignored, asking `git check-ignore` about a file the first
    /// time it changes again after a status read for it (one save never asks). What's ignored may
    /// change with a `.gitignore`, the config, or the index (`git add -f`): then every answer goes.
    pub(super) async fn drop_ignored(&mut self, batch: &mut Batch) {
        if batch.overflow {
            return;
        }
        let now = Instant::now();
        let stale =
            batch.excludes || batch.topology || batch.kinds.contains(&ChangeKind::Config) || !batch.urgent.is_empty();
        let before = self.ignore.len();
        self.ignore.retain(|_, a| {
            !stale && a.ignored.len() <= IGNORE_MAX && a.since.is_none_or(|t| now.duration_since(t) < IGNORE_TTL)
        });
        let mut changed = self.ignore.len() != before;
        for (root, touched) in batch.touched.clone() {
            if batch.urgent.contains(&root) {
                continue;
            }
            let ran = self.runs.get(&root).map(|r| &r.touched);
            let answers = self.ignore.entry(root.clone()).or_default();
            let ask: Vec<&String> = touched
                .iter()
                .filter(|p| !p.is_empty() && !answers.ignored.contains_key(*p) && ran.is_some_and(|r| r.contains(*p)))
                .collect();
            if !ask.is_empty() {
                let found = check_ignore(&self.cli, &root, &ask).await;
                let answers = self.ignore.entry(root.clone()).or_default();
                answers.since.get_or_insert(now);
                for p in ask {
                    answers.ignored.insert(p.clone(), found.contains(p.as_str()));
                }
                changed = true;
            }
            let answers = &self.ignore[&root];
            let kept: BTreeSet<String> =
                touched.into_iter().filter(|p| answers.ignored.get(p) != Some(&true)).collect();
            if kept.is_empty() {
                batch.touched.remove(&root);
                batch.status.remove(&root);
                batch.arrived.remove(&root);
            } else {
                batch.touched.insert(root, kept);
            }
        }
        if batch.touched.is_empty() {
            batch.kinds.remove(&ChangeKind::Worktree);
        }
        if changed {
            let files: HashSet<PathBuf> = self
                .ignore
                .iter()
                .flat_map(|(root, a)| a.ignored.iter().filter(|(_, i)| **i).map(move |(p, _)| native(root, p)))
                .collect();
            *self.shared.ignored.write().expect("ignored poisoned") = files;
        }
    }

    /// The rules changed: every answer goes.
    pub(super) fn forget_ignored(&mut self) {
        self.ignore.clear();
        self.shared.ignored.write().expect("ignored poisoned").clear();
    }
}

/// Which of `paths` (relative to `root`, as status prints them) git ignores. A tracked file is
/// never ignored, whatever the patterns say. None when git can't tell.
async fn check_ignore(cli: &crate::git::GitCli, root: &Path, paths: &[&String]) -> HashSet<String> {
    let mut input = Vec::new();
    for p in paths {
        input.extend_from_slice(p.as_bytes());
        input.push(0);
    }
    // Exit 1: none of them is ignored.
    let inv = GitInvocation::new(root, ["check-ignore", "-z", "--stdin"]).stdin(input).ok_exit(1);
    match cli.run(inv).await {
        Ok(out) => out
            .stdout
            .split(|b| *b == 0)
            .filter(|p| !p.is_empty())
            .map(|p| String::from_utf8_lossy(p).into_owned())
            .collect(),
        Err(e) => {
            tracing::debug!("check-ignore in {} failed: {}", root.display(), e.message);
            HashSet::new()
        }
    }
}

/// `root`'s file `rel` as the watcher spells it.
fn native(root: &Path, rel: &str) -> PathBuf {
    rel.split('/').fold(root.to_path_buf(), |p, c| p.join(c))
}
