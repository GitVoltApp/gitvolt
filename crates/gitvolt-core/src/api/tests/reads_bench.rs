//! The git processes and time each read action costs on a big repository: ~20,000 folders over
//! 8 worktrees, 2,000 commits, 150 branches, 60 tags, with uncommitted work in the main
//! worktree, read without a watch (as a repository past the watcher's folder cap is). Ignored
//! by default; in release mode:
//! `cargo nextest run --release -p gitvolt-core --run-ignored only --no-capture reads_bench`.

use super::*;
use std::io::Write as _;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const DIRS: usize = 2_500;
const FILES_PER_DIR: usize = 2;
const COMMITS: usize = 2_000;
const WORKTREES: usize = 8;
const RUNS: usize = 5;

fn path_of(i: usize) -> String {
    let d = i / FILES_PER_DIR;
    format!("src/m{:02}/d{:03}/f{}.rs", d / 250, d % 250, i % FILES_PER_DIR)
}

/// One import of every file, then commits touching two files each on main, with branches and
/// tags along the way.
fn generate(r: &TestRepo) {
    let files = DIRS * FILES_PER_DIR;
    let mut s: Vec<u8> = Vec::with_capacity(16 << 20);
    let mut seed = 0x5eed_cafe_u64;
    let mut rand = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    for c in 1..=COMMITS {
        let time = 1_700_000_000 + c as i64 * 60;
        let msg = format!("Tune the reader, step {c}\n\nWhy: path {} needed it.\n", rand(500));
        write!(
            s,
            "commit refs/heads/main\nmark :{c}\nauthor Mara Quill <mara@example.com> {time} +0000\ncommitter Mara Quill <mara@example.com> {time} +0000\ndata {}\n{msg}\n",
            msg.len()
        )
        .unwrap();
        if c > 1 {
            writeln!(s, "from :{}", c - 1).unwrap();
        }
        let touched: Vec<usize> = if c == 1 { (0..files).collect() } else { vec![rand(files), rand(files)] };
        for f in touched {
            let content = format!("// file {f} at {c}\nfn main() {{}}\n");
            write!(s, "M 100644 inline {}\ndata {}\n{content}\n", path_of(f), content.len()).unwrap();
        }
        if c % 13 == 0 && c / 13 <= 150 {
            writeln!(s, "reset refs/heads/topic/{}\nfrom :{c}", c / 13).unwrap();
        }
        if c % 33 == 0 && c / 33 <= 60 {
            let msg = format!("Release {}\n", c / 33);
            write!(
                s,
                "tag v0.{}\nfrom :{c}\ntagger Mara Quill <mara@example.com> {time} +0000\ndata {}\n{msg}\n",
                c / 33,
                msg.len()
            )
            .unwrap();
        }
    }
    let mut child = Command::new("git")
        .current_dir(r.path())
        .args(["fast-import", "--quiet"])
        .envs(isolated_git_env())
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(&s).unwrap();
    assert!(child.wait().unwrap().success());
    r.git(&["reset", "-q", "--hard", "main"]);
    for n in 1..WORKTREES {
        r.git(&["branch", &format!("wt{n}"), "main"]);
        r.add_worktree(&n.to_string(), &format!("wt{n}"));
    }
    // Uncommitted work: 20 modified files, 40 untracked ones, nothing staged.
    for i in 0..20 {
        r.write(&path_of(i * 97), &format!("// changed {i}\n"));
    }
    for i in 0..40 {
        r.write(&format!("notes/n{:02}/draft{i}.md", i / 10), &"a line\n".repeat(50 + i));
    }
}

struct Bench<'a> {
    api: &'a Api,
    rows: Vec<(String, usize, Duration, String)>,
}

impl Bench<'_> {
    /// `action` `RUNS` times: its git processes (the last run's) and its median time.
    async fn time(&mut self, name: &str, action: impl AsyncFn()) {
        let mut times = Vec::new();
        let mut spawned = Vec::new();
        for _ in 0..RUNS {
            let before = self.api.cli.log().next_id();
            let t = Instant::now();
            action().await;
            times.push(t.elapsed());
            spawned = self
                .api
                .cli
                .log()
                .entries()
                .into_iter()
                .filter(|e| e.id > before)
                .map(|e| e.args.iter().find(|a| !a.starts_with('-') && !a.contains('=')).cloned().unwrap_or_default())
                .collect();
        }
        times.sort();
        self.rows.push((name.to_string(), spawned.len(), times[RUNS / 2], spawned.join(" ")));
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "a timing: run in release with --run-ignored only"]
async fn reads_bench() {
    let r = TestRepo::new();
    let t = Instant::now();
    generate(&r);
    eprintln!("generated in {:?}", t.elapsed());
    let api = Api::new(GitCli::new(Arc::new(CommandLog::new(10_000))).with_env(isolated_git_env()), None);
    let id = open(&api, &r).await;
    let wt = r.path().to_string_lossy().into_owned();
    let head = r.git(&["rev-parse", "HEAD~3"]);
    let old = r.git(&["rev-parse", "HEAD~400"]);
    let dispatch = |v: serde_json::Value| {
        let api = &api;
        async move { api.dispatch(req(v)).await.unwrap() }
    };
    let mut b = Bench { api: &api, rows: Vec::new() };
    b.time("graph (2000)", async || {
        dispatch(serde_json::json!({"method": "graph", "params": {"repo": id, "limit": 2000}})).await;
    })
    .await;
    b.time("wip lists (unstaged, staged, staging, identity)", async || {
        for staged in [false, true] {
            dispatch(serde_json::json!({"method": "fileList", "params": {"repo": id, "spec": {"kind": "wip", "worktree": wt, "staged": staged}}})).await;
        }
        dispatch(serde_json::json!({"method": "stagingState", "params": {"repo": id, "worktree": wt}})).await;
        dispatch(serde_json::json!({"method": "commitIdentity", "params": {"repo": id, "worktree": wt}})).await;
    })
    .await;
    b.time("open a commit (details, message, files, signature)", async || {
        dispatch(serde_json::json!({"method": "commitDetails", "params": {"repo": id, "id": head}})).await;
        dispatch(serde_json::json!({"method": "commitMessage", "params": {"repo": id, "id": head}})).await;
        dispatch(serde_json::json!({"method": "fileList", "params": {"repo": id, "spec": {"kind": "commit", "id": head, "parent": 0}}})).await;
        dispatch(serde_json::json!({"method": "signature", "params": {"repo": id, "id": head}})).await;
    })
    .await;
    b.time("sidebar + repo info", async || {
        dispatch(serde_json::json!({"method": "sidebar", "params": {"repo": id}})).await;
        dispatch(serde_json::json!({"method": "repoInfo", "params": {"repo": id}})).await;
    })
    .await;
    b.time("worktree compare (HEAD~400)", async || {
        dispatch(serde_json::json!({"method": "fileList", "params": {"repo": id, "spec": {"kind": "worktree", "worktree": wt, "from": old}}})).await;
    })
    .await;
    b.time("find paths (d1, d12, d123)", async || {
        for q in ["d1", "d12", "d123"] {
            dispatch(serde_json::json!({"method": "findPaths", "params": {"repo": id, "query": q}})).await;
        }
    })
    .await;
    let repo = gix::open(r.path()).unwrap();
    b.time("read_refs (in a graph build)", async || {
        crate::refs::read_refs(&repo).unwrap();
    })
    .await;
    for (name, spawns, median, what) in &b.rows {
        eprintln!("{name:<55} {spawns:>3} git  {:>9.1} ms  [{what}]", median.as_secs_f64() * 1000.0);
    }
}
