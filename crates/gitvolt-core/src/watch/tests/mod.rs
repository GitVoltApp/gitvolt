use super::classify::relevant;
use super::event_loop::gather;
use super::git_state::{changed_kinds, moved_tips};
use super::plan::plan_capped;
use super::*;
use crate::api::{Api, Request};
use crate::events::{AppEvent, ChangeKind};
use crate::testing::{TestRepo, fixtures};
use notify::event::{AccessKind, AccessMode, CreateKind, EventKind, ModifyKind, RemoveKind, RenameMode};
use std::collections::BTreeSet;
use std::path::Path;
use tokio::sync::broadcast;

#[cfg(target_os = "linux")]
mod big_repo_bench;
mod classify;
mod events;
mod focus_check;
mod holds;
mod ignore_rules;
mod status_runs;
mod wip_lists;
mod worktrees;

fn api() -> Api {
    crate::testing::write::api(2000)
}

async fn call(api: &Api, v: serde_json::Value) -> serde_json::Value {
    api.dispatch(serde_json::from_value::<Request>(v).unwrap()).await.unwrap()
}

/// Waits until the system has told every change made under `dir` so far. FSEvents tells a new
/// stream of changes from just before it, so a watch started right after a fixture is written
/// has them to read again. It tells in order: once a file written now is told, so is the rest.
#[cfg(target_os = "macos")]
fn past_changes_told(dir: &Path) {
    use notify::Watcher;
    let (tx, rx) = std::sync::mpsc::channel();
    let mut w = notify::recommended_watcher(move |ev| drop(tx.send(ev))).unwrap();
    w.watch(dir, notify::RecursiveMode::Recursive).unwrap();
    // Its own name each time: an earlier call's file is one of the past changes.
    static CALLS: AtomicU64 = AtomicU64::new(0);
    let name = format!("past-changes-told-{}", CALLS.fetch_add(1, Ordering::Relaxed));
    std::fs::write(dir.join(&name), "").unwrap();
    let told = |ev: notify::Result<notify::Event>| {
        ev.is_ok_and(|ev| ev.paths.iter().any(|p| p.file_name().is_some_and(|n| *n == *name)))
    };
    while !told(rx.recv_timeout(Duration::from_secs(30)).expect("FSEvents tells of the file")) {}
}

#[cfg(not(target_os = "macos"))]
fn past_changes_told(_: &Path) {}

async fn watched(r: &TestRepo) -> (Api, u32, broadcast::Receiver<AppEvent>) {
    past_changes_told(r.root());
    let api = api();
    let id = call(&api, serde_json::json!({"method": "openRepo", "params": {"path": r.path()}})).await["id"]
        .as_u64()
        .unwrap() as u32;
    call(&api, serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null}})).await;
    call(&api, serde_json::json!({"method": "watchRepo", "params": {"repo": id}})).await;
    api.watch_all_settled(id).await;
    let rx = api.subscribe();
    (api, id, rx)
}

async fn next_change(
    rx: &mut broadcast::Receiver<AppEvent>,
    within: Duration,
) -> Option<(Vec<ChangeKind>, Vec<String>)> {
    tokio::time::timeout(within, async {
        loop {
            if let Ok(AppEvent::RepoChanged { kinds, worktrees, .. }) = rx.recv().await {
                return (kinds, worktrees);
            }
        }
    })
    .await
    .ok()
}

fn wakeups(api: &Api, id: u32) -> u64 {
    api.watchers.lock().unwrap().get(&id).expect("watched").wakeups()
}

fn canonical(p: &Path) -> String {
    crate::platform::fs::canonicalize(p).unwrap().display().to_string()
}

fn main_added(g: &serde_json::Value) -> u64 {
    let rows = g["rows"].as_array().unwrap();
    rows.iter()
        .find_map(|r| {
            r["wip"].as_object().filter(|w| w["worktreeName"].is_null()).map(|w| w["added"].as_u64().unwrap())
        })
        .unwrap()
}

/// What the UI shows of the main worktree's WIP: the graph's WIP row and both file lists,
/// without the lists' cache version.
async fn wip_view(api: &Api, id: u32, wt: &str) -> serde_json::Value {
    let graph = call(api, serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null}})).await;
    let row = graph["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|r| r["wip"].as_object().filter(|w| w["worktreeName"].is_null()).cloned());
    let list = |staged: bool| {
        call(
            api,
            serde_json::json!({"method": "fileList", "params": {"repo": id, "spec": {"kind": "wip", "worktree": wt, "staged": staged}}}),
        )
    };
    let (mut staged, mut unstaged) = (list(true).await, list(false).await);
    for l in [&mut staged, &mut unstaged] {
        l.as_object_mut().unwrap().remove("version");
    }
    serde_json::json!({"row": row, "staged": staged, "unstaged": unstaged})
}

/// Starts a watcher with test `tuning` for an opened, graphed repo, as `watchRepo` would.
async fn watched_tuned(r: &TestRepo, tuning: Tuning) -> (Api, u32, broadcast::Receiver<AppEvent>) {
    watched_tuned_at(r.path(), tuning).await
}

/// `watched_tuned`, the repository opened from `path` (a linked worktree's, say).
async fn watched_tuned_at(path: &Path, tuning: Tuning) -> (Api, u32, broadcast::Receiver<AppEvent>) {
    past_changes_told(path.parent().expect("a test's own folder"));
    let api = api();
    let id = call(&api, serde_json::json!({"method": "openRepo", "params": {"path": path}})).await["id"]
        .as_u64()
        .unwrap() as u32;
    call(&api, serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null}})).await;
    let h = api.handle(id).unwrap();
    let spec = api.watch_spec(id, &h).await.unwrap();
    let (cli, wip, bus) = (api.cli.clone(), h.wip.clone(), api.bus.clone());
    let w = tokio::task::spawn_blocking(move || RepoWatcher::start_tuned(spec, cli, wip, bus, tuning))
        .await
        .unwrap()
        .unwrap();
    w.settled().await;
    api.watchers.lock().unwrap().insert(id, w);
    let rx = api.subscribe();
    (api, id, rx)
}

fn with_watcher<T>(api: &Api, id: u32, f: impl FnOnce(&RepoWatcher) -> T) -> T {
    f(api.watchers.lock().unwrap().get(&id).expect("watched"))
}

fn overflow() -> notify::Event {
    notify::Event::new(EventKind::Other).set_flag(notify::event::Flag::Rescan)
}

async fn file_list(api: &Api, id: u32, wt: &str, staged: bool) -> serde_json::Value {
    call(api, serde_json::json!({"method": "fileList", "params": {"repo": id, "spec": {"kind": "wip", "worktree": wt, "staged": staged}}})).await
}

fn paths(list: &serde_json::Value) -> Vec<String> {
    list["files"].as_array().unwrap().iter().map(|f| f["path"].as_str().unwrap().to_string()).collect()
}

/// The id of the last git process run (the command log's), to tell whether a call ran any.
fn last_git(api: &Api) -> Option<u64> {
    api.cli.log().entries().last().map(|e| e.id)
}

async fn change_naming(rx: &mut broadcast::Receiver<AppEvent>, wt: &str) -> std::collections::BTreeMap<String, String> {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(AppEvent::RepoChanged { worktrees, versions, .. }) = rx.recv().await
                && worktrees.iter().any(|w| w == wt)
            {
                return versions;
            }
        }
    })
    .await
    .expect("a repoChanged naming the worktree")
}

/// How many git processes ran since `mark` (a command log id) by subcommand (`status`,
/// `diff --numstat`, `diff --numstat --cached`, `worktree list`, …), in `cwd` when given.
fn ran_since(api: &Api, mark: u64, sub: &str, cwd: Option<&Path>) -> usize {
    runs_since(api, mark, sub, cwd).len()
}

/// `ran_since`'s processes, oldest first.
fn runs_since(api: &Api, mark: u64, sub: &str, cwd: Option<&Path>) -> Vec<crate::log::CommandLogEntry> {
    let name = |args: &[String]| {
        let mut i = 0;
        while i < args.len() && args[i].starts_with('-') {
            i += if args[i] == "-c" { 2 } else { 1 };
        }
        let Some(s) = args.get(i) else { return String::new() };
        let rest = &args[i + 1..];
        match s.as_str() {
            "diff" => format!(
                "diff{}{}",
                if rest.iter().any(|a| a == "--numstat") { " --numstat" } else { "" },
                if rest.iter().any(|a| a == "--cached") { " --cached" } else { "" }
            ),
            "worktree" => format!("worktree {}", rest.first().map(String::as_str).unwrap_or("")),
            s => s.to_string(),
        }
    };
    let cwd = cwd.map(|c| crate::platform::fs::canonicalize(c).unwrap());
    let mut runs: Vec<_> = api
        .cli
        .log()
        .entries()
        .into_iter()
        .filter(|e| e.id > mark)
        .filter(|e| name(&e.args) == sub)
        .filter(|e| {
            cwd.as_ref().is_none_or(|c| crate::platform::fs::canonicalize(Path::new(&e.cwd)).is_ok_and(|p| p == *c))
        })
        .collect();
    runs.sort_by_key(|e| e.id);
    runs
}

/// The newest git process's id: those that start later have a higher one. Not the last one
/// logged (`last_git`): a command is logged as it ends, so of two running at once (the first
/// pass's statuses), the later one may be logged first.
fn mark(api: &Api) -> u64 {
    api.cli.log().entries().iter().map(|e| e.id).max().unwrap_or(0)
}

fn ran_after(api: &Api, mark: u64) -> Vec<String> {
    api.cli.log().entries().iter().filter(|e| e.id > mark).map(|e| e.args.join(" ")).collect()
}
