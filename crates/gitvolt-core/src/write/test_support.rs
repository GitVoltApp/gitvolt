//! Shared helpers for the write tests.

use crate::api::{Api, Request};
use crate::error::GbError;
use crate::git::GitCli;
use crate::log::CommandLog;
use crate::testing::{TestRepo, isolated_git_env};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;

pub(crate) fn api(data: &Path) -> Api {
    Api::new(GitCli::new(Arc::new(CommandLog::new(500))).with_env(isolated_git_env()), None)
        .with_data_dir(data.to_path_buf())
}

/// A repository with an identity and one commit of `a.txt` ("a\n").
pub(crate) fn repo() -> TestRepo {
    let r = TestRepo::new();
    r.git(&["config", "user.name", "Ada Lovelace"]);
    r.git(&["config", "user.email", "ada@example.com"]);
    r.write("a.txt", "a\n");
    r.git(&["add", "a.txt"]);
    r.git(&["commit", "-q", "-m", "one"]);
    r
}

pub(crate) async fn open(api: &Api, r: &TestRepo) -> u32 {
    open_at(api, r.path()).await
}

pub(crate) async fn open_at(api: &Api, dir: &Path) -> u32 {
    api.dispatch(Request::OpenRepo { path: dir.display().to_string() }).await.unwrap()["id"].as_u64().unwrap() as u32
}

/// Once `path` exists (a script's "got here" marker), within 30 s: a test acts when git's
/// child has reached a point, where a fixed wait falls short on a loaded machine. (Here, not in
/// `testing`: a change there rebuilds every cached fixture.)
pub(crate) async fn appears(path: &Path) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
    while !path.exists() {
        assert!(tokio::time::Instant::now() < deadline, "{} never appeared", path.display());
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

/// The worktree as requests name it (canonical).
/// Every `*.lock` under `dir`.
pub(crate) fn locks_in(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == "lock") {
                out.push(p);
            }
        }
    }
    out
}

pub(crate) fn wt(dir: &Path) -> String {
    crate::platform::fs::canonicalize(dir).unwrap().display().to_string()
}

/// One request, written as the UI sends it, so the serde names are pinned too.
pub(crate) async fn call(api: &Api, method: &str, params: Value) -> Result<Value, GbError> {
    let req: Request = serde_json::from_value(json!({ "method": method, "params": params }))
        .unwrap_or_else(|e| panic!("{method}: {e}"));
    // Boxed, as `testing::write::send`: the dispatch future is the whole write pipeline.
    Box::pin(api.dispatch(req)).await
}

/// Undoes (`"undo"`) or redoes (`"redo"`) the worktree's newest journal entry.
pub(crate) async fn journal_step(api: &Api, id: u32, dir: &Path, method: &str) -> Result<Value, GbError> {
    let state = call(api, "journalState", json!({ "repo": id, "worktree": wt(dir) })).await?;
    let top = if method == "undo" { &state["undo"] } else { &state["redo"] };
    let entry = top["entry"].as_u64().unwrap_or_else(|| panic!("nothing to {method}: {state}"));
    call(api, method, json!({ "repo": id, "worktree": wt(dir), "entry": entry })).await
}

/// `git diff --cached` and `git diff`: the staged and unstaged halves of the worktree.
pub(crate) fn halves(r: &TestRepo) -> (String, String) {
    (r.git(&["diff", "--cached"]), r.git(&["diff"]))
}
