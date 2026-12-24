//! A repository's whole observable state, for the undo round trips: after an
//! undo it must equal its value before the operation, and after a redo its value after.

use super::TestRepo;
use gix::index::entry::Flags;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoState {
    /// `refs/heads/main <oid>`, or `HEAD <oid>` when detached.
    pub head: String,
    /// Every ref and its oid, or the ref it points to.
    pub refs: String,
    /// Every index entry: its mode, oid, stage, flags (intent to add, skip-worktree, assume-unchanged) and path.
    pub index: String,
    /// Every worktree file's bytes (`.git` excluded).
    pub files: BTreeMap<String, Vec<u8>>,
    /// Every worktree file's mode bits (an exec-bit change must round-trip too).
    pub modes: BTreeMap<String, u32>,
    /// The files the index doesn't have, ignored ones too.
    pub untracked: String,
    /// `info/exclude`: with the `.gitignore`s among the files, what's ignored.
    pub excludes: String,
    pub stashes: String,
    pub branch_config: String,
}

fn files(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>, modes: &mut BTreeMap<String, u32>) {
    let mut entries: Vec<_> = std::fs::read_dir(dir).expect("read dir").flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        if p.file_name().is_some_and(|n| n == ".git") {
            continue;
        }
        if p.is_dir() {
            files(root, &p, out, modes);
        } else {
            let rel = crate::platform::fs::to_git_path(p.strip_prefix(root).expect("inside"));
            modes.insert(rel.clone(), crate::platform::fs::mode(&std::fs::symlink_metadata(&p).expect("stat file")));
            out.insert(rel, std::fs::read(&p).expect("read file"));
        }
    }
}

impl RepoState {
    pub fn capture(r: &TestRepo) -> Self {
        Self::capture_at(r, r.path())
    }

    /// Read in this process: a round trip captures several, and eight git processes each made them most of its time.
    pub fn capture_at(_r: &TestRepo, wt: &Path) -> Self {
        let repo = gix::open_opts(wt, gix::open::Options::isolated().with_trust(gix::sec::Trust::Full)).expect("open");
        let spell = |t: gix::refs::TargetRef<'_>| match t {
            gix::refs::TargetRef::Object(id) => id.to_string(),
            gix::refs::TargetRef::Symbolic(name) => format!("ref: {}", name.as_bstr()),
        };
        let head = repo.head().expect("HEAD");
        let name = head.referent_name().map_or("HEAD".into(), |n| n.as_bstr().to_string());
        let head = format!("{name} {}", head.id().map(|id| id.to_string()).unwrap_or_default());
        let refs = repo.references().expect("refs");
        let refs = refs.all().expect("all refs").map(|r| r.expect("a ref"));
        let refs: Vec<String> = refs.map(|r| format!("{} {}", r.name().as_bstr(), spell(r.target()))).collect();
        let (mut all, mut modes) = (BTreeMap::new(), BTreeMap::new());
        files(wt, wt, &mut all, &mut modes);
        let (mut index, mut untracked) = (String::new(), all.keys().cloned().collect::<BTreeSet<_>>());
        if repo.index_path().exists() {
            let i = repo.open_index().expect("index");
            for e in i.entries() {
                let flags = e.flags & (Flags::INTENT_TO_ADD | Flags::SKIP_WORKTREE | Flags::ASSUME_VALID);
                let path = e.path(&i).to_string();
                index += &format!("{:o} {} {} {:x}\t{path}\n", e.mode, e.id, e.stage_raw(), flags);
                untracked.remove(&path);
            }
        }
        // The oid and the message of each: who dropped or stored it again, and when, isn't its state.
        let stashes = std::fs::read_to_string(repo.common_dir().join("logs/refs/stash")).unwrap_or_default();
        let stash = |l: &str| {
            let (who, message) = l.split_once('\t').unwrap_or((l, ""));
            format!("{} {message}", who.split(' ').nth(1).unwrap_or_default())
        };
        let config = repo.config_snapshot();
        let mut branch_config = String::new();
        for s in config.sections_by_name("branch").into_iter().flatten() {
            let branch = s.header().subsection_name().map(|n| n.to_string()).unwrap_or_default();
            for key in s.value_names() {
                branch_config += &format!("branch.{branch}.{key} {:?}\n", s.values(&key.to_string()));
            }
        }
        RepoState {
            head,
            refs: refs.join("\n"),
            index,
            files: all,
            modes,
            untracked: untracked.into_iter().collect::<Vec<_>>().join("\n"),
            excludes: std::fs::read_to_string(repo.common_dir().join("info/exclude")).unwrap_or_default(),
            stashes: stashes.lines().rev().map(stash).collect::<Vec<_>>().join("\n"),
            branch_config,
        }
    }
}
