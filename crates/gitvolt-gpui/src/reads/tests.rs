use super::*;
use crate::write::testing::{Fixture, git};
use gitvolt_core::git::GitCli;
use gitvolt_core::log::CommandLog;
use serde_json::json;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tokio::sync::Barrier;

/// A core that answers each request with what was asked. Every request but `alone`'s waits until `together` of them
/// have been asked, so reads asked one after another never get there (`settle` gives up); then the first asked
/// answers last.
#[derive(Default)]
struct Fake {
    together: Option<(usize, Arc<Barrier>)>,
    /// How many of `together`'s have answered.
    done: tokio::sync::watch::Sender<usize>,
    alone: Vec<&'static str>,
    hang: Vec<&'static str>,
    fail: Vec<&'static str>,
    asked: Mutex<Vec<String>>,
    answered: Mutex<Vec<String>>,
    graphs: Mutex<Vec<GraphAnswer>>,
    sinces: Mutex<Vec<u32>>,
}

impl Fake {
    fn together(n: usize) -> Self {
        Fake { together: Some((n, Arc::new(Barrier::new(n)))), ..Default::default() }
    }

    async fn turn(&self, debug: String) -> Result<Value, GbError> {
        let name = debug.split([' ', '{']).next().unwrap_or_default().to_string();
        let turn = {
            let mut asked = self.asked.lock().unwrap();
            asked.push(debug.clone());
            asked.len()
        };
        if self.hang.contains(&name.as_str()) {
            futures::future::pending::<()>().await;
        }
        let together = self.together.as_ref().filter(|_| !self.alone.contains(&name.as_str()));
        if let Some((n, b)) = together {
            b.wait().await;
            let _ = self.done.subscribe().wait_for(|done| *done == n - turn).await;
        }
        self.answered.lock().unwrap().push(name.clone());
        if together.is_some() {
            self.done.send_modify(|done| *done += 1);
        }
        if self.fail.contains(&name.as_str()) {
            return Err(GbError::other(format!("{name} failed")));
        }
        Ok(json!({ "asked": debug, "signed": name == "CommitDetails" }))
    }
}

impl Core for Fake {
    fn dispatch(&self, req: Request) -> BoxFuture<'_, Result<Value, GbError>> {
        Box::pin(self.turn(format!("{req:?}")))
    }

    fn graph(&self, ask: GraphAsk) -> BoxFuture<'_, Result<GraphAnswer, GbError>> {
        Box::pin(async move {
            self.sinces.lock().unwrap().push(ask.since);
            self.turn("Graph".into()).await?;
            Ok(self.graphs.lock().unwrap().remove(0))
        })
    }
}

/// `f`, or a panic if it doesn't end soon: reads asked in turn wait forever on `Fake`'s barrier.
async fn settle<T>(f: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(10), f).await.expect("the reads were asked together")
}

fn asked(v: &Value) -> &str {
    v["asked"].as_str().unwrap_or_default()
}

#[tokio::test]
async fn the_wip_panels_four_reads_go_together_and_each_lands_in_its_place() {
    let core = Fake::together(4);
    let (unstaged, staged, staging, identity) = settle(wip(&core, 3, "/w")).await.unwrap();
    assert!(asked(&unstaged).contains("staged: false"), "{unstaged}");
    assert!(asked(&staged).contains("staged: true"), "{staged}");
    assert!(asked(&staging.unwrap()).starts_with("StagingState"));
    assert!(asked(&identity.unwrap()).starts_with("CommitIdentity"));
    assert_eq!(core.answered.lock().unwrap()[0], "CommitIdentity", "answered in another order than asked");
    // A list's failure is the read's; the staging state's leaves it out.
    let core = Fake { fail: vec!["StagingState"], ..Fake::together(4) };
    assert!(settle(wip(&core, 3, "/w")).await.unwrap().2.is_none());
    let core = Fake { fail: vec!["FileList"], ..Fake::together(4) };
    assert!(settle(wip(&core, 3, "/w")).await.is_err());
}

#[tokio::test]
async fn a_commits_three_reads_go_together_and_each_lands_in_its_place() {
    let core = Fake::together(3);
    let (header, files) = settle(commit(&core, 3, "c1", 1)).await;
    let (details, message) = header.unwrap();
    assert!(asked(&details).starts_with("CommitDetails"));
    assert!(asked(&message).starts_with("CommitMessage"));
    assert!(asked(&files.unwrap()).contains("parent: 1"));
    let core = Fake { fail: vec!["CommitMessage"], ..Fake::together(3) };
    let (header, files) = settle(commit(&core, 3, "c1", 0)).await;
    assert!(header.is_err() && files.is_ok(), "the message's failure is the header's, not the files'");
}

#[tokio::test]
async fn a_neighbours_reads_go_together_and_its_signature_after_its_details() {
    let core = Fake { alone: vec!["Signature"], ..Fake::together(3) };
    let (details, rest) = settle(near(&core, 3, "c2", true)).await.unwrap();
    let (message, files) = rest.unwrap();
    assert!(asked(&details).starts_with("CommitDetails"));
    assert!(asked(&message).starts_with("CommitMessage") && asked(&files).starts_with("FileList"));
    let order =
        core.asked.lock().unwrap().iter().map(|a| a.split([' ', '{']).next().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!(order.last().map(String::as_str), Some("Signature"), "asked once the details say it's signed");
    // Two away: the details (and signature) only.
    let core = Fake::default();
    assert!(settle(near(&core, 3, "c3", false)).await.unwrap().1.is_none());
    assert_eq!(core.asked.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn opening_answers_without_waiting_for_the_watch() {
    let core = Arc::new(Fake { hang: vec!["WatchRepo"], ..Default::default() });
    let seen = Mutex::new(None);
    let v = settle(open(&core, "/repo".into(), |repo, wt| *seen.lock().unwrap() = Some((repo, wt.to_string()))))
        .await
        .unwrap();
    assert!(asked(&v).starts_with("OpenRepo"));
    assert!(seen.lock().unwrap().is_some(), "shown before the watch goes");
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    let asked = core.asked.lock().unwrap().clone();
    assert!(asked.iter().any(|a| a.starts_with("WatchRepo")), "the watch is asked all the same: {asked:?}");
}

fn row(i: usize) -> gitvolt_graph::RowPayload {
    serde_json::from_value(json!({
        "id": format!("{i:040x}"), "kind": "commit", "lane": 0, "color": 0, "segments": [], "summary": format!("c{i}"),
        "bodyFirstLine": "", "authorName": "Mara Quill", "authorEmail": "mara@example.com", "authorTime": 0,
        "committerTime": 0, "parents": [], "mrRefs": [], "wip": null
    }))
    .unwrap()
}

fn payload(rows: std::ops::Range<usize>) -> GraphPayload {
    GraphPayload {
        rows: rows.rev().map(row).collect(),
        labels: vec![],
        max_lanes: 1,
        pinned_refs: vec![],
        head: Default::default(),
        truncated: false,
        open_worktree: None,
        worktrees: vec![],
        in_progress: Default::default(),
        fork: None,
        view: None,
    }
}

fn ask() -> GraphAsk {
    GraphAsk { repo: 3, limit: 100, pin: None, active: None, view: None, shown: true, since: 0 }
}

fn json_of(g: &GraphPayload) -> Value {
    serde_json::to_value(g).unwrap()
}

#[tokio::test]
async fn the_graph_and_the_sidebar_go_together_and_a_cached_sidebar_isnt_asked() {
    let core = Fake::together(2);
    core.graphs.lock().unwrap().push(GraphAnswer::Full { version: 1, graph: Arc::new(payload(0..3)) });
    let ((version, _), sidebar, fresh) = settle(tab(&core, ask(), None, None)).await.unwrap();
    assert_eq!(version, 1);
    assert!(asked(&sidebar).starts_with("Sidebar") && fresh.is_some());
    let core = Fake::default();
    core.graphs.lock().unwrap().push(GraphAnswer::Full { version: 2, graph: Arc::new(payload(0..3)) });
    let (_, sidebar, fresh) = settle(tab(&core, ask(), None, Some(json!({ "kept": true })))).await.unwrap();
    assert_eq!((sidebar, fresh), (json!({ "kept": true }), None));
    assert_eq!(core.asked.lock().unwrap().len(), 1, "the graph only");
}

#[tokio::test]
async fn a_reload_asks_since_what_it_holds_and_applies_the_delta() {
    let (old, new) = (payload(0..3), payload(0..4));
    let core = Fake::default();
    let delta = gitvolt_graph::diff_payloads(&old, &new, 1, 2);
    core.graphs.lock().unwrap().push(GraphAnswer::Delta(Box::new(delta)));
    let (version, got) = graph(&core, ask(), Some((1, Arc::new(old)))).await.unwrap();
    assert_eq!((version, json_of(&got)), (2, json_of(&new)));
    assert_eq!(*core.sinces.lock().unwrap(), [1]);
}

/// The core no longer keeps the version held: it sends the whole graph. A delta that doesn't fit what's held (from
/// another version): the whole graph is asked for again.
#[tokio::test]
async fn a_version_too_old_or_a_delta_that_doesnt_fit_reads_the_whole_graph() {
    let held = (1, Arc::new(payload(0..3)));
    let core = Fake::default();
    core.graphs.lock().unwrap().push(GraphAnswer::Full { version: 9, graph: Arc::new(payload(0..5)) });
    assert_eq!(graph(&core, ask(), Some(held.clone())).await.unwrap().0, 9);
    assert_eq!(*core.sinces.lock().unwrap(), [1]);
    let core = Fake::default();
    let other = gitvolt_graph::diff_payloads(&payload(0..2), &payload(0..4), 7, 8);
    core.graphs.lock().unwrap().push(GraphAnswer::Delta(Box::new(other)));
    core.graphs.lock().unwrap().push(GraphAnswer::Full { version: 9, graph: Arc::new(payload(0..4)) });
    let (version, got) = graph(&core, ask(), Some(held)).await.unwrap();
    assert_eq!((version, got.rows.len()), (9, 4));
    assert_eq!(*core.sinces.lock().unwrap(), [1, 0], "asked again, holding nothing");
}

/// What a delta makes of the held graph is what a whole read gives, after each kind of change a reload follows.
#[tokio::test]
async fn a_delta_applied_is_the_whole_graph_after_a_commit_a_branch_change_and_a_fetch() {
    let f = Fixture::new().await;
    let origin = f.root.join("origin.git");
    let (work, origin_s) = (f.path.to_string_lossy().into_owned(), origin.to_string_lossy().into_owned());
    git(&f.root, &["clone", "-q", "--bare", &work, &origin_s]);
    f.git(&["remote", "add", "origin", &origin_s]);
    f.git(&["fetch", "-q", "origin"]);
    let other = f.root.join("other");
    git(&f.root, &["clone", "-q", &origin_s, &other.to_string_lossy()]);
    git(&other, &["config", "user.name", "Ines Okafor"]);
    git(&other, &["config", "user.email", "ines@example.com"]);
    let ask = GraphAsk { repo: f.repo, active: Some(f.worktree.clone()), ..ask() };
    let mut held = graph(&*f.api, ask.clone(), None).await.unwrap();
    let steps: [(&str, &dyn Fn()); 3] = [
        ("a commit", &|| {
            f.write("c.txt", "c\n");
            f.git(&["add", "."]);
            f.git(&["commit", "-qm", "Third"]);
        }),
        ("a branch change", &|| {
            f.git(&["checkout", "-qb", "topic", "HEAD~1"]);
        }),
        ("a fetch", &|| {
            std::fs::write(other.join("d.txt"), "d\n").unwrap();
            git(&other, &["add", "."]);
            git(&other, &["commit", "-qm", "Fourth"]);
            git(&other, &["push", "-q", "origin", "main"]);
            f.git(&["fetch", "-q", "origin"]);
        }),
    ];
    for (what, step) in steps {
        step();
        let answer = f.api.graph_since(f.repo, Some(100), None, ask.active.clone(), None, true, held.0).await.unwrap();
        assert!(matches!(answer, GraphAnswer::Delta(_)), "{what}: a delta");
        held = of_answer(answer, Some(&held)).expect("it fits what's held");
        let whole = f.api.graph_payload(f.repo, Some(100), None, None, ask.active.clone(), None, true).await.unwrap();
        assert_eq!(json_of(&held.1), json_of(&whole), "{what}");
    }
}

/// The time to a tab's graph and to a commit's files, the reads asked as before and as now, with each request delayed
/// as a link's round trip would; and a reload's bytes after a commit, whole and as a delta. A measure, not a test:
/// `cargo nextest run -p gitvolt-gpui --run-ignored only -E 'test(round_trips)' --no-capture`
/// (`GITVOLT_READS_COMMITS`, default 20000).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a measure, minutes long"]
async fn round_trips_measured() {
    let commits = std::env::var("GITVOLT_READS_COMMITS").ok().and_then(|n| n.parse().ok()).unwrap_or(20_000);
    let f = Fixture::new().await;
    let big = f.root.join("big");
    generate(&big, commits);
    let path = big.to_string_lossy().into_owned();
    let new_api = || {
        let env: Vec<(std::ffi::OsString, std::ffi::OsString)> =
            vec![("GIT_CONFIG_GLOBAL".into(), "/dev/null".into()), ("GIT_CONFIG_NOSYSTEM".into(), "1".into())];
        Arc::new(
            Api::new(GitCli::new(Arc::new(CommandLog::new(100))).with_env(env), None)
                .with_data_dir(f.root.join("data")),
        )
    };
    let ms = |d: Duration| d.as_secs_f64() * 1000.;
    let median = |mut v: Vec<f64>| {
        v.sort_by(f64::total_cmp);
        v[v.len() / 2]
    };
    println!("{commits} commits; median of 3 runs each");
    println!("delay_ms  graph_before  graph_now  files_before  files_now");
    for delay in [0, 50] {
        let delay = Duration::from_millis(delay);
        let (mut graph_runs, mut files_runs) = ((vec![], vec![]), (vec![], vec![]));
        // One run to warm the file cache first, not counted.
        for run in 0..4 {
            for now in [false, true] {
                let core = Arc::new(Delayed { api: new_api(), delay });
                let started = Instant::now();
                let repo = if now {
                    let v = open(&core, path.clone(), |repo, wt| core.api.show_worktree(repo, wt)).await.unwrap();
                    let (repo, wt) = (v["id"].as_u64().unwrap() as u32, v["worktree"].as_str().unwrap().to_string());
                    let ask = GraphAsk {
                        repo,
                        limit: 2000,
                        pin: None,
                        active: Some(wt.clone()),
                        view: None,
                        shown: true,
                        since: 0,
                    };
                    tab(&*core, ask, None, None).await.unwrap();
                    repo
                } else {
                    let v = core.dispatch(Request::OpenRepo { path: path.clone() }).await.unwrap();
                    let (repo, wt) = (v["id"].as_u64().unwrap() as u32, v["worktree"].as_str().unwrap().to_string());
                    core.api.show_worktree(repo, &wt);
                    core.dispatch(Request::WatchRepo { repo }).await.unwrap();
                    let ask = GraphAsk {
                        repo,
                        limit: 2000,
                        pin: None,
                        active: Some(wt.clone()),
                        view: None,
                        shown: true,
                        since: 0,
                    };
                    core.graph(ask).await.unwrap();
                    core.dispatch(Request::Sidebar { repo }).await.unwrap();
                    repo
                };
                let to_graph = ms(started.elapsed());
                // A commit's own, not one an earlier run read (the core keeps some).
                let id = git(&big, &["rev-parse", &format!("HEAD~{}", 10 + run * 2 + now as usize)]);
                let started = Instant::now();
                if now {
                    let (header, files) = commit(&*core, repo, &id, 0).await;
                    header.unwrap();
                    files.unwrap();
                } else {
                    core.dispatch(Request::CommitDetails { repo, id: id.clone() }).await.unwrap();
                    core.dispatch(Request::CommitMessage { repo, id: id.clone() }).await.unwrap();
                    core.dispatch(Request::FileList { repo, spec: DiffSpec::Commit { id, parent: 0 } }).await.unwrap();
                }
                let to_files = ms(started.elapsed());
                core.api.dispatch(Request::UnwatchAll).await.unwrap();
                if run > 0 {
                    let (g, c) = if now {
                        (&mut graph_runs.1, &mut files_runs.1)
                    } else {
                        (&mut graph_runs.0, &mut files_runs.0)
                    };
                    g.push(to_graph);
                    c.push(to_files);
                }
            }
        }
        println!(
            "{:>8}  {:>12.0}  {:>9.0}  {:>12.0}  {:>9.0}",
            ms(delay),
            median(graph_runs.0),
            median(graph_runs.1),
            median(files_runs.0),
            median(files_runs.1)
        );
    }
    // A reload after a commit: the whole graph's bytes on a wire, and the delta's; and their time here.
    let api = new_api();
    let v = Api::dispatch(&api, Request::OpenRepo { path: path.clone() }).await.unwrap();
    let (repo, wt) = (v["id"].as_u64().unwrap() as u32, v["worktree"].as_str().unwrap().to_string());
    let ask = GraphAsk { repo, limit: 2000, pin: None, active: Some(wt), view: None, shown: true, since: 0 };
    let held = graph(&*api, ask.clone(), None).await.unwrap();
    std::fs::write(big.join("NOTES.md"), "A note.\n").unwrap();
    git(&big, &["add", "NOTES.md"]);
    git(&big, &["commit", "-qm", "Note the reader's place"]);
    let started = Instant::now();
    let whole = api.graph_payload(repo, Some(2000), None, None, ask.active.clone(), None, true).await.unwrap();
    let whole_ms = ms(started.elapsed());
    let started = Instant::now();
    let answer = api.graph_since(repo, Some(2000), None, ask.active.clone(), None, true, held.0).await.unwrap();
    let GraphAnswer::Delta(d) = answer.clone() else { panic!("a delta") };
    let applied = of_answer(answer, Some(&held)).unwrap();
    let delta_ms = ms(started.elapsed());
    assert_eq!(applied.1.rows.len(), whole.rows.len());
    let full_bytes =
        serde_json::to_vec(&gitvolt_graph::GraphReply::Full(gitvolt_graph::GraphFull { version: 1, graph: whole }))
            .unwrap()
            .len();
    let delta_bytes = serde_json::to_vec(&gitvolt_graph::GraphReply::Delta(*d)).unwrap().len();
    println!(
        "reload after a commit: whole {:.1} KB in {whole_ms:.0} ms, delta {:.1} KB in {delta_ms:.0} ms (applied here)",
        full_bytes as f64 / 1024.,
        delta_bytes as f64 / 1024.
    );
}

/// The in-process core with `delay` before each request, as a link's round trip.
struct Delayed {
    api: Arc<Api>,
    delay: Duration,
}

impl Core for Delayed {
    fn dispatch(&self, req: Request) -> BoxFuture<'_, Result<Value, GbError>> {
        Box::pin(async move {
            tokio::time::sleep(self.delay).await;
            Api::dispatch(&self.api, req).await
        })
    }

    fn graph(&self, ask: GraphAsk) -> BoxFuture<'_, Result<GraphAnswer, GbError>> {
        Box::pin(async move {
            tokio::time::sleep(self.delay).await;
            Core::graph(&*self.api, ask).await
        })
    }
}

/// `commits` commits on `main` (a two-commit topic merged every 40), 2,000 files of 40 lines, a branch every 200
/// commits, an annotated tag every 500, and uncommitted work: 20 files changed, 4 of them staged, 10 new (the spike's
/// repository, docs/decisions/remote-agent.md).
fn generate(root: &Path, commits: usize) {
    use std::io::Write as _;
    use std::process::{Command, Stdio};
    const FILES: usize = 2_000;
    const AUTHORS: [(&str, &str); 3] =
        [("Mara Quill", "mara@example.com"), ("Tobin Vale", "tobin@example.com"), ("Ines Okafor", "ines@example.com")];
    let path_of = |i: usize| format!("src/m{:02}/f{:03}.rs", i / 100, i % 100);
    let mut seed = 0x0b17_a5e5_u64;
    let mut rand = move |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    let mut s = String::with_capacity(64 << 20);
    let mut mark = 0usize;
    let mut commit = |s: &mut String, refname: &str, from: usize, merge: Option<usize>, c: usize, files: &[usize]| {
        mark += 1;
        let (name, email) = AUTHORS[c % AUTHORS.len()];
        let time = 1_600_000_000 + c as i64 * 600;
        let msg = format!("Tune the reader, step {c}\n\nThe cursor kept losing its place.\n");
        s.push_str(&format!(
            "commit {refname}\nmark :{mark}\nauthor {name} <{email}> {time} +0000\ncommitter {name} <{email}> {time} +0000\ndata {}\n{msg}\n",
            msg.len()
        ));
        if from > 0 {
            s.push_str(&format!("from :{from}\n"));
        }
        if let Some(m) = merge {
            s.push_str(&format!("merge :{m}\n"));
        }
        for &f in files {
            let body: String = (0..40)
                .map(|l| {
                    if l == c % 40 {
                        format!("    let step_{c} = reader.tune();\n")
                    } else {
                        format!("    // file {f}, line {l}: the reader keeps its place\n")
                    }
                })
                .collect();
            s.push_str(&format!("M 100644 inline {}\ndata {}\n{body}\n", path_of(f), body.len()));
        }
        mark
    };
    let (mut c, mut tip) = (0, 0);
    while c < commits {
        c += 1;
        let touched: Vec<usize> = if c == 1 { (0..FILES).collect() } else { vec![rand(FILES), rand(FILES)] };
        if c % 40 == 0 && c + 2 < commits {
            let a = commit(&mut s, "refs/heads/topic-tmp", tip, None, c, &[rand(FILES)]);
            let b = commit(&mut s, "refs/heads/topic-tmp", a, None, c + 1, &[rand(FILES)]);
            c += 2;
            tip = commit(&mut s, "refs/heads/main", tip, Some(b), c, &touched);
        } else {
            tip = commit(&mut s, "refs/heads/main", tip, None, c, &touched);
        }
        if c % 200 == 0 {
            s.push_str(&format!("reset refs/heads/feature/reader-{}\nfrom :{tip}\n", c / 200));
        }
        if c % 500 == 0 {
            let msg = format!("Release 0.{}\n", c / 500);
            let at = 1_600_000_000 + c as i64 * 600;
            s.push_str(&format!(
                "tag v0.{}\nfrom :{tip}\ntagger Mara Quill <mara@example.com> {at} +0000\ndata {}\n{msg}\n",
                c / 500,
                msg.len()
            ));
        }
    }
    std::fs::create_dir_all(root).unwrap();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.name", "Mara Quill"]);
    git(root, &["config", "user.email", "mara@example.com"]);
    let mut child =
        Command::new("git").current_dir(root).args(["fast-import", "--quiet"]).stdin(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(s.as_bytes()).unwrap();
    assert!(child.wait().unwrap().success());
    git(root, &["update-ref", "-d", "refs/heads/topic-tmp"]);
    git(root, &["reset", "-q", "--hard", "main"]);
    for i in 0..20 {
        let p = root.join(path_of(i * 97));
        let mut text = std::fs::read_to_string(&p).unwrap();
        text.push_str("    // uncommitted: the reader rewinds\n");
        std::fs::write(&p, text).unwrap();
        if i < 4 {
            git(root, &["add", &path_of(i * 97)]);
        }
    }
    std::fs::create_dir_all(root.join("notes")).unwrap();
    for i in 0..10 {
        std::fs::write(root.join(format!("notes/draft-{i}.md")), "A draft.\n").unwrap();
    }
}
