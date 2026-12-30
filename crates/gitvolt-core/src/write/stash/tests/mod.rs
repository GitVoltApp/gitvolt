use super::user_message;
use crate::error::GbErrorKind;
use crate::testing::TestRepo;
use crate::testing::state::RepoState;
use crate::testing::write::{WriteEnv, identity, open, send, wt};
use serde_json::json;

mod add_to_latest;
mod meanwhile;
mod parts;
mod paths;
mod processes;
mod push_pop;
mod reads;
mod safety;

/// Roots whose `narrow` fails (its fallback, git's own stash kept).
pub(super) static NARROW_FAILS: std::sync::Mutex<Vec<std::path::PathBuf>> = std::sync::Mutex::new(Vec::new());
/// Roots whose add fails to fold (its fallback: the added part kept as its own stash).
pub(super) static FOLD_FAILS: std::sync::Mutex<Vec<std::path::PathBuf>> = std::sync::Mutex::new(Vec::new());

/// When `meanwhile` acts: once the status is read, just before git stashes, or before a stash is dropped.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum When {
    Read,
    Stash,
    Drop,
}

type Change = Box<dyn FnOnce() + Send>;
/// What another program does in a root's repository while a stash runs.
static MEANWHILE: std::sync::Mutex<Vec<(std::path::PathBuf, When, Change)>> = std::sync::Mutex::new(Vec::new());

pub(super) fn meanwhile(root: &std::path::Path, when: When) {
    let mut all = MEANWHILE.lock().unwrap();
    let change = all.iter().position(|(r, w, _)| r == root && *w == when).map(|n| all.remove(n).2);
    drop(all);
    change.into_iter().for_each(|c| c());
}

fn repo() -> TestRepo {
    let r = TestRepo::new();
    identity(&r);
    r.write("a.txt", "a\n");
    r.write("b.txt", "b\n");
    r.git(&["add", "."]);
    r.git(&["commit", "-q", "-m", "one"]);
    r
}

/// a staged, b unstaged, c untracked.
fn dirty(r: &TestRepo) {
    r.write("a.txt", "a staged\n");
    r.git(&["add", "a.txt"]);
    r.write("b.txt", "b unstaged\n");
    r.write("c.txt", "c untracked\n");
}

fn top(r: &TestRepo) -> String {
    r.git(&["rev-parse", "refs/stash"])
}

async fn journal(api: &crate::api::Api, id: u32, r: &TestRepo) -> serde_json::Value {
    send(api, json!({"method": "journalState", "params": {"repo": id, "worktree": wt(r)}})).await.unwrap()
}

async fn undo_redo(api: &crate::api::Api, id: u32, r: &TestRepo, before: &RepoState, after_check: impl Fn(&RepoState)) {
    let s = journal(api, id, r).await;
    send(api, json!({"method": "undo", "params": {"repo": id, "worktree": wt(r), "entry": s["undo"]["entry"]}}))
        .await
        .unwrap();
    assert_eq!(&RepoState::capture(r), before, "undo");
    let s = journal(api, id, r).await;
    send(api, json!({"method": "redo", "params": {"repo": id, "worktree": wt(r), "entry": s["redo"]["entry"]}}))
        .await
        .unwrap();
    after_check(&RepoState::capture(r));
}

/// The files the newest stash holds: its worktree side's and its untracked files'.
fn stashed(r: &TestRepo) -> Vec<String> {
    let mut out: Vec<String> =
        r.git(&["diff", "--name-only", "--no-renames", "stash@{0}^1", "stash@{0}"]).lines().map(String::from).collect();
    if let Ok(u) = r.try_git(&["ls-tree", "-r", "--name-only", "stash@{0}^3"]) {
        out.extend(u.lines().map(String::from));
    }
    out.sort();
    out
}

const TEN: &str = "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n";

/// m.txt mixed (line 1 staged, line 8 edited further), s.txt staged, u.txt unstaged, n.txt
/// untracked; d/x.txt mixed and d/y.txt untracked; o.txt staged, another file.
fn mixed() -> TestRepo {
    let r = TestRepo::new();
    identity(&r);
    for f in ["m.txt", "s.txt", "u.txt", "o.txt", "d/x.txt"] {
        r.write(f, TEN);
    }
    r.git(&["add", "."]);
    r.git(&["commit", "-q", "-m", "one"]);
    for f in ["m.txt", "s.txt", "o.txt", "d/x.txt"] {
        r.write(f, &TEN.replacen("1\n", "one\n", 1));
    }
    r.git(&["add", "."]);
    for f in ["m.txt", "d/x.txt", "u.txt"] {
        r.write(f, &std::fs::read_to_string(r.path().join(f)).unwrap().replace("8\n", "eight\n"));
    }
    r.write("n.txt", "n\n");
    r.write("d/y.txt", "y\n");
    assert_eq!(
        r.git(&["status", "--porcelain", "-uall"]),
        "MM d/x.txt\nMM m.txt\nM  o.txt\nM  s.txt\n M u.txt\n?? d/y.txt\n?? n.txt"
    );
    r
}

async fn stash_part(
    api: &crate::api::Api,
    id: u32,
    r: &TestRepo,
    paths: &[&str],
    part: &str,
) -> Result<serde_json::Value, crate::error::GbError> {
    send(api, json!({"method": "stashPush", "params": {"repo": id, "worktree": wt(r), "message": "", "paths": paths, "part": part}})).await
}

async fn pop_top(api: &crate::api::Api, id: u32, r: &TestRepo) {
    let out = send(
        api,
        json!({"method": "stashApply", "params": {"repo": id, "worktree": wt(r), "oid": top(r), "pop": true}}),
    )
    .await
    .unwrap();
    assert_eq!(out["outcome"]["status"], "applied");
}

/// The newest stash's index part and worktree part, each as `git diff --name-status`.
fn parts(r: &TestRepo) -> (String, String) {
    (
        r.git(&["diff", "--name-status", "--no-renames", "stash@{0}^1", "stash@{0}^2"]),
        r.git(&["diff", "--name-status", "--no-renames", "stash@{0}^2", "stash@{0}"]),
    )
}
