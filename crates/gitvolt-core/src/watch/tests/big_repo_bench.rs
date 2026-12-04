//! Timings of the watcher on a big multi-worktree repository: 8 worktrees of about 3,000 tracked
//! folders each (past 20,000 together). The watch's launch and first pass, a graph build (what a
//! reload runs), one save, and one terminal checkout, each with the `git status` runs it took.
//! Linux only (inotify). Ignored by default; in release mode:
//! `cargo nextest run --release -p gitvolt-core --run-ignored only --no-capture big_repo_bench`.

use super::*;
use std::time::Instant as Clock;

const WORKTREES: usize = 8;
const GROUPS: usize = 30;
const LEAVES: usize = 100;

/// `main` with `GROUPS * LEAVES` folders of two files each; `alt` changes 200 of the files and
/// adds 50 folders; 7 linked worktrees on branches of their own, at `main`.
fn fixture() -> TestRepo {
    let r = TestRepo::new();
    for g in 0..GROUPS {
        for l in 0..LEAVES {
            for f in 0..2 {
                r.write(&format!("m{g:02}/d{l:03}/f{f}.txt"), &format!("{g} {l} {f}\n"));
            }
        }
    }
    r.git(&["add", "-A"]);
    r.git(&["commit", "-q", "-m", "tree"]);
    r.git(&["switch", "-q", "-c", "alt"]);
    for i in 0..200 {
        r.write(&format!("m{:02}/d{:03}/f0.txt", i % GROUPS, i % LEAVES), "alt\n");
    }
    for i in 0..50 {
        r.write(&format!("n{i:02}/x.txt"), "new\n");
    }
    r.git(&["add", "-A"]);
    r.git(&["commit", "-q", "-m", "alt"]);
    r.git(&["switch", "-q", "main"]);
    for i in 1..WORKTREES {
        let p = r.root().join(format!("wt-{i}"));
        r.git(&["worktree", "add", "-q", "-b", &format!("b{i}"), p.to_str().unwrap(), "main"]);
    }
    r
}

async fn graph(api: &Api, id: u32, what: &str) {
    let m = mark(api);
    let t = Clock::now();
    call(api, serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null}})).await;
    eprintln!("{what}: {:?}, {} status", t.elapsed(), ran_since(api, m, "status", None));
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn big_repo_bench() {
    let t = Clock::now();
    let r = fixture();
    eprintln!("fixture: {:?}", t.elapsed());
    let api = api();
    let id = call(&api, serde_json::json!({"method": "openRepo", "params": {"path": r.path()}})).await["id"]
        .as_u64()
        .unwrap() as u32;
    graph(&api, id, "graph, unwatched").await;

    let m = mark(&api);
    let t = Clock::now();
    call(&api, serde_json::json!({"method": "watchRepo", "params": {"repo": id}})).await;
    eprintln!(
        "watch launch and first pass: {:?}, {} status; degraded {}, {} watches, status cache trusted {}",
        t.elapsed(),
        ran_since(&api, m, "status", None),
        with_watcher(&api, id, RepoWatcher::degraded),
        with_watcher(&api, id, |w| w.watches_len()),
        api.status_is_watched(id),
    );
    let mut rx = api.subscribe();
    for n in 0..3 {
        graph(&api, id, &format!("graph, watched ({n})")).await;
    }

    let main = canonical(r.path());
    let m = mark(&api);
    let t = Clock::now();
    r.write("m00/d000/f0.txt", "saved\n");
    change_naming(&mut rx, &main).await;
    eprintln!("save, to repoChanged: {:?}, {} status", t.elapsed(), ran_since(&api, m, "status", None));
    graph(&api, id, "graph after the save").await;

    let wt = r.root().join("wt-3");
    let m = mark(&api);
    let t = Clock::now();
    r.git_in(&wt, &["checkout", "-q", "alt"]);
    let took = t.elapsed();
    // Its status is clean before and after: the report is a HEAD change, naming no worktree.
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(AppEvent::RepoChanged { kinds, .. }) = rx.recv().await
                && kinds.contains(&ChangeKind::Head)
            {
                return;
            }
        }
    })
    .await
    .expect("the checkout reported");
    eprintln!(
        "terminal checkout in a linked worktree (git itself {took:?}), to repoChanged: {:?}, {} status",
        t.elapsed(),
        ran_since(&api, m, "status", None)
    );
    graph(&api, id, "graph after the checkout").await;

    // The last worktree, whose folders were past the old cap: an edit in a folder the checkout
    // added, and one in its own deepest folder, are both reported.
    let last = r.root().join(format!("wt-{}", WORKTREES - 1));
    let t = Clock::now();
    std::fs::write(last.join(format!("m{:02}/d{:03}/f1.txt", GROUPS - 1, LEAVES - 1)), "late\n").unwrap();
    let seen = reported(&mut rx, &canonical(&last)).await;
    eprintln!(
        "edit in the last worktree's deepest folder: {}",
        if seen { format!("reported in {:?}", t.elapsed()) } else { "MISSED".into() }
    );
    let t = Clock::now();
    std::fs::write(wt.join("n49/x.txt"), "edited\n").unwrap();
    let seen = reported(&mut rx, &canonical(&wt)).await;
    eprintln!(
        "edit in a folder the checkout added: {}",
        if seen { format!("reported in {:?}", t.elapsed()) } else { "MISSED".into() }
    );
}

/// Whether a `repoChanged` names `wt` within `INACTIVE_INTERVAL` and a few seconds.
async fn reported(rx: &mut broadcast::Receiver<AppEvent>, wt: &str) -> bool {
    tokio::time::timeout(INACTIVE_INTERVAL + Duration::from_secs(3), async {
        loop {
            if let Ok(AppEvent::RepoChanged { worktrees, .. }) = rx.recv().await
                && worktrees.iter().any(|w| w == wt)
            {
                return;
            }
        }
    })
    .await
    .is_ok()
}

/// A start on the fixture, as a restore does it: the tab's graph asked for while its watch is
/// set up. Times the graph, and the watch's setup and first pass of every worktree.
/// `cargo nextest run --release -p gitvolt-core --run-ignored only --no-capture start_bench`.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn start_bench() {
    let r = fixture();
    for n in 0..4 {
        let api = Arc::new(api());
        let id = call(&api, serde_json::json!({"method": "openRepo", "params": {"path": r.path()}})).await["id"]
            .as_u64()
            .unwrap() as u32;
        let t = Clock::now();
        let watch = {
            let api = api.clone();
            tokio::spawn(async move {
                call(&api, serde_json::json!({"method": "watchRepo", "params": {"repo": id}})).await;
                t.elapsed()
            })
        };
        tokio::task::yield_now().await;
        call(&api, serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null}})).await;
        let graphed = t.elapsed();
        let watched = watch.await.unwrap();
        api.watch_all_settled(id).await;
        eprintln!("start {n}: graph {graphed:?}, watchRepo {watched:?}, every worktree read {:?}", t.elapsed());
    }
}
