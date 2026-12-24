use super::*;
use crate::api::{Api, Request};
use crate::events::AppEvent;
use crate::git::GitCli;
use crate::log::CommandLog;
use crate::testing::{TestRepo, fixtures, isolated_git_env};
use std::sync::Arc;
use std::time::Duration;

fn api() -> Api {
    crate::testing::write::api(100)
}

async fn open(api: &Api, r: &TestRepo) -> u32 {
    let v = api
        .dispatch(
            serde_json::from_value::<Request>(serde_json::json!({"method": "openRepo", "params": {"path": r.path()}}))
                .unwrap(),
        )
        .await
        .unwrap();
    v["id"].as_u64().unwrap() as u32
}

/// Pushes a new branch to the fixture's origin from a second clone.
fn push_from_elsewhere(r: &TestRepo, branch: &str) {
    let other = r.root().join(format!("other-{branch}"));
    let origin = r.root().join("origin.git");
    r.git_in(r.root(), &["clone", "-q", origin.to_str().unwrap(), other.to_str().unwrap()]);
    r.git_in(&other, &["switch", "-q", "-c", branch]);
    std::fs::write(other.join("new.txt"), "new\n").unwrap();
    r.git_in(&other, &["add", "new.txt"]);
    r.git_in(&other, &["commit", "-q", "-m", "elsewhere"]);
    r.git_in(&other, &["push", "-q", "origin", branch]);
}

fn drain(rx: &mut tokio::sync::broadcast::Receiver<AppEvent>) -> Vec<AppEvent> {
    let mut out = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        out.push(ev);
    }
    out
}

/// A dismissed prompt makes only the auth failure a Cancel; a later
/// rejection (another key authenticated) shows as itself.
#[test]
fn only_an_auth_failure_after_a_dismissed_prompt_is_cancelled() {
    let api = api();
    let op = api.ops.begin(OpKind::Push, None, true);
    let auth = || GbError::new(GbErrorKind::AuthFailed, "Authentication failed");
    assert_eq!(user_cancelled(auth(), &op).kind, GbErrorKind::AuthFailed, "no prompt was dismissed");
    op.note_prompt_cancelled();
    assert_eq!(user_cancelled(auth(), &op).kind, GbErrorKind::Cancelled);
    assert_eq!(
        user_cancelled(GbError::new(GbErrorKind::NonFastForward, "rejected"), &op).kind,
        GbErrorKind::NonFastForward
    );
    assert_eq!(user_cancelled(GbError::new(GbErrorKind::HookFailed, "pre-receive"), &op).kind, GbErrorKind::HookFailed);
    assert_eq!(user_cancelled(auth(), &op).detail, None, "a plain Cancel");
    // "Use SSH instead": the Cancel says which remotes to switch, each once.
    let offer =
        crate::askpass::SshOffer { remote: "origin".into(), url: "git@gitlab.example.com:group/project.git".into() };
    op.note_ssh_switch(offer.clone());
    op.note_ssh_switch(offer.clone());
    let e = user_cancelled(auth(), &op);
    assert_eq!(
        (e.kind, e.detail),
        (GbErrorKind::Cancelled, Some(crate::error::ErrorDetail::UseSsh { remotes: vec![offer] }))
    );
}

/// A user's fetch notes the remotes it reaches, for a prompt's "Use SSH instead"; a
/// background one, which never prompts, doesn't.
#[test]
fn a_users_op_notes_its_remotes() {
    let r = TestRepo::new();
    r.commit("a");
    r.git(&["remote", "add", "origin", "https://gitlab.example.com/group/project.git"]);
    r.git(&["remote", "add", "fork", "https://gitlab.example.com/ada/project.git"]);
    let api = api();
    let op = api.ops.begin(OpKind::Fetch, None, true);
    note_op_remotes(&op, r.path(), None, gix::remote::Direction::Fetch);
    assert_eq!(op.remotes().iter().map(|o| o.name.as_str()).collect::<Vec<_>>(), ["origin", "fork"]);
    note_op_remotes(&op, r.path(), Some(&["fork".to_string()]), gix::remote::Direction::Fetch);
    assert_eq!(op.remotes().iter().map(|o| o.name.as_str()).collect::<Vec<_>>(), ["fork"]);
    let bg = api.ops.begin(OpKind::Fetch, None, false);
    note_op_remotes(&bg, r.path(), None, gix::remote::Direction::Fetch);
    assert!(bg.remotes().is_empty());
}

#[test]
fn parses_git_progress_lines() {
    let p = parse_progress("Receiving objects:  45% (450/1000), 1.20 MiB | 1.00 MiB/s").unwrap();
    assert_eq!((p.phase.as_str(), p.percent), ("Receiving objects", Some(45)));
    let p = parse_progress("remote: Counting objects: 100% (5/5), done.").unwrap();
    assert_eq!((p.phase.as_str(), p.percent), ("Counting objects", Some(100)));
    let p = parse_progress("Fetching origin").unwrap();
    assert_eq!((p.phase.as_str(), p.percent), ("Fetching origin", None));
    assert!(parse_progress("From /tmp/origin").is_none());
    assert!(parse_progress(" * [new branch]      x -> origin/x").is_none());
    assert!(parse_progress("fatal: unable to access 'x': 50% nonsense").is_none(), "not a progress phase");
}

#[test]
fn collapsed_phase_matches_activitys() {
    assert_eq!(collapsed_phase("Receiving objects:  45% (450/1000), 1.20 MiB"), Some("Receiving objects"));
    assert_eq!(collapsed_phase("remote: Counting objects: 100% (5/5), done."), Some("remote: Counting objects"));
    assert_eq!(collapsed_phase("remote: Enumerating objects: 5, done."), None);
    assert_eq!(collapsed_phase("Receiving objects:45% (4/9)"), None, "no space after the colon");
    assert_eq!(collapsed_phase("Fetching origin"), None);
}

fn progress_lines(phase: &str) -> Vec<String> {
    (0..=100).map(|p| format!("{phase}: {p:>3}% ({p}/100)")).collect()
}

/// Activity's collapse (`appendCapped`): a line of the same phase as the last replaces it.
fn collapse(lines: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for l in lines {
        match (out.last(), collapsed_phase(l)) {
            (Some(last), Some(p)) if collapsed_phase(last) == Some(p) => *out.last_mut().unwrap() = l.clone(),
            _ => out.push(l.clone()),
        }
    }
    out
}

/// A fast fetch's few hundred progress lines arrive at once: the UI gets the first, each
/// phase's last, and Activity's output collapses to what every line would have given.
#[tokio::test(start_paused = true)]
async fn a_burst_of_progress_sends_each_phases_last_state() {
    let bus = EventBus::new();
    let mut rx = bus.subscribe();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel();
    let (tx, task) = forward_progress_to(bus, 7, Some(out_tx));
    let mut lines = progress_lines("remote: Counting objects");
    lines.extend(progress_lines("Receiving objects"));
    lines.extend(["From /tmp/origin".to_string(), " * [new branch]      x -> origin/x".to_string()]);
    for l in &lines {
        tx.send(l.clone()).unwrap();
    }
    drop(tx);
    task.await.unwrap();
    let events: Vec<_> = drain(&mut rx)
        .into_iter()
        .map(|e| match e {
            AppEvent::OpProgress { op: 7, phase, percent, .. } => (phase, percent),
            e => panic!("{e:?}"),
        })
        .collect();
    assert_eq!(
        events,
        [
            ("Counting objects".to_string(), Some(0)),
            ("Counting objects".to_string(), Some(100)),
            ("Receiving objects".to_string(), Some(100))
        ]
    );
    let mut sent = Vec::new();
    while let Ok(l) = out_rx.try_recv() {
        sent.push(l);
    }
    assert_eq!(sent.len(), 5, "{sent:?}");
    assert_eq!(collapse(&sent), collapse(&lines));
}

/// Updates spread over time: one per tick, and one still held goes out at the tick without
/// waiting for the next line.
#[tokio::test(start_paused = true)]
async fn progress_goes_out_at_most_once_a_tick() {
    let bus = EventBus::new();
    let mut rx = bus.subscribe();
    let (tx, task) = forward_progress(bus, 7);
    let percents = |rx: &mut tokio::sync::broadcast::Receiver<AppEvent>| {
        drain(rx)
            .into_iter()
            .map(|e| match e {
                AppEvent::OpProgress { percent, .. } => percent.unwrap(),
                e => panic!("{e:?}"),
            })
            .collect::<Vec<_>>()
    };
    let lines = progress_lines("Receiving objects");
    tx.send(lines[0].clone()).unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    assert_eq!(percents(&mut rx), [0]);
    for l in &lines[1..=5] {
        tx.send(l.clone()).unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(percents(&mut rx), Vec::<u8>::new(), "within the tick");
    tokio::time::sleep(crate::write::progress::TICK).await;
    assert_eq!(percents(&mut rx), [5], "the held one, at the tick");
    tokio::time::sleep(crate::write::progress::TICK).await;
    tx.send(lines[6].clone()).unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(1)).await;
    assert_eq!(percents(&mut rx), [6], "a tick since the last: at once");
    // The same percent again (git repeats one as its count moves) is nothing new.
    tx.send(lines[6].clone()).unwrap();
    drop(tx);
    task.await.unwrap();
    assert_eq!(percents(&mut rx), Vec::<u8>::new());
}

#[tokio::test]
async fn an_mr_head_is_fetched_into_a_ref_of_its_own_that_a_pruning_fetch_keeps() {
    use crate::forge::{ForgeKind, MrHead};
    let r = TestRepo::new();
    fixtures::basic(&r);
    let api = api();
    let id = open(&api, &r).await;
    push_from_elsewhere(&r, "mr-work");
    let other = r.root().join("other-mr-work");
    r.git_in(&other, &["push", "-q", "origin", "HEAD:refs/merge-requests/7/head", "HEAD:refs/pull/8/head"]);
    r.git_in(&other, &["push", "-q", "origin", "--delete", "mr-work"]);
    let head = r.git_in(&other, &["rev-parse", "HEAD"]);
    let gitlab = MrHead { kind: ForgeKind::GitLab, number: 7 };
    api.fetch_remote(id, false, Some("origin".into()), Some(gitlab)).await.unwrap();
    assert_eq!(r.git(&["rev-parse", "refs/gitvolt/compare/origin/mr/7"]), head);
    assert!(r.git(&["for-each-ref", "refs/remotes/origin/mr"]).is_empty(), "no remote-tracking ref of it");
    // The next fetch, pruning (the default): the head stays, and the graph still walks it.
    assert!(api.store.state().settings.prune);
    api.fetch(id, true).await.unwrap();
    assert_eq!(r.git(&["rev-parse", "refs/gitvolt/compare/origin/mr/7"]), head);
    let repo = gix::open(r.path()).unwrap();
    assert_eq!(
        crate::refs::read_refs(&repo).unwrap().compare_heads.iter().map(|h| h.to_string()).collect::<Vec<_>>(),
        std::slice::from_ref(&head)
    );
    // Another MR's Compare: its head replaces the one before.
    api.fetch_remote(id, false, Some("origin".into()), Some(MrHead { kind: ForgeKind::GitHub, number: 8 }))
        .await
        .unwrap();
    assert_eq!(r.git(&["rev-parse", "refs/gitvolt/compare/origin/pr/8"]), head);
    assert_eq!(r.git(&["for-each-ref", "--format=%(refname)", "refs/gitvolt"]), "refs/gitvolt/compare/origin/pr/8");
    let e = api.fetch_remote(id, false, None, Some(gitlab)).await.unwrap_err();
    assert_eq!(e.kind, GbErrorKind::InvalidInput);
    // Its Compare ends (`dropCompareRefs`): the head goes, quietly (no op), and the graph
    // refreshes without it; with none left, no event.
    let mut rx = api.subscribe();
    api.dispatch(Request::DropCompareRefs { repo: id }).await.unwrap();
    assert!(r.git(&["for-each-ref", "refs/gitvolt"]).is_empty());
    let events = drain(&mut rx);
    assert_eq!(events, [AppEvent::RefsUpdated { repo: id }]);
    assert!(crate::refs::read_refs(&gix::open(r.path()).unwrap()).unwrap().compare_heads.is_empty());
    api.dispatch(Request::DropCompareRefs { repo: id }).await.unwrap();
    assert!(drain(&mut rx).is_empty());
}

#[tokio::test]
async fn opening_a_repository_drops_the_compare_refs_an_earlier_session_left() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let head = r.git(&["rev-parse", "HEAD"]);
    r.git(&["update-ref", "refs/gitvolt/compare/origin/mr/3", &head]);
    r.git(&["update-ref", "refs/gitvolt/compare/origin/pr/4", &head]);
    r.git(&["update-ref", "refs/gitvolt/other", &head]);
    let api = api();
    open(&api, &r).await;
    assert_eq!(
        r.git(&["for-each-ref", "--format=%(refname)", "refs/gitvolt"]),
        "refs/gitvolt/other",
        "only Compare's own refs go"
    );
    // No other ref of GitVolt's own is a graph tip.
    let refs = crate::refs::read_refs(&gix::open(r.path()).unwrap()).unwrap();
    assert!(refs.compare_heads.is_empty());
    assert!(refs.refs.iter().all(|x| !x.full_name.starts_with("refs/gitvolt/")));
}

#[tokio::test]
async fn fetch_reports_changes_and_emits_refs_updated_only_when_something_moved() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let api = api();
    let id = open(&api, &r).await;
    let mut rx = api.subscribe();
    push_from_elsewhere(&r, "from-elsewhere");
    let out = api.fetch(id, false).await.unwrap();
    assert!(matches!(out, FetchOutcome::Done { changed: true, .. }), "{out:?}");
    let kinds = drain(&mut rx);
    assert!(kinds.iter().any(|e| matches!(e, AppEvent::OpStarted { kind: crate::events::OpKind::Fetch, repo: Some(rid), label, .. } if *rid == id && label == "repo")));
    assert!(kinds.contains(&AppEvent::RefsUpdated { repo: id }));
    assert!(kinds.iter().any(|e| matches!(e, AppEvent::OpFinished { outcome: crate::events::OpOutcome::Ok, .. })));
    assert!(r.git(&["rev-parse", "--verify", "refs/remotes/origin/from-elsewhere"]).len() == r.hash().len_in_hex());
    assert!(api.ops().get(1).is_none(), "the op is unregistered once it's done");

    let out = api.fetch(id, true).await.unwrap();
    assert!(matches!(out, FetchOutcome::Done { changed: false, .. }), "{out:?}");
    for ev in drain(&mut rx) {
        assert_ne!(ev, AppEvent::RefsUpdated { repo: id }, "nothing moved, so no refsUpdated");
    }
}

/// Fetch writes remote-tracking refs and objects, never the working tree, the
/// index, local branches or config.
#[tokio::test]
async fn fetch_never_touches_the_worktree_index_local_branches_or_config() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    r.write("dirty.txt", "uncommitted\n");
    let api = api();
    let id = open(&api, &r).await;
    push_from_elsewhere(&r, "moved");
    let git_dir = r.path().join(".git");
    let snapshot = || {
        (
            r.git(&["for-each-ref", "refs/heads", "--format=%(refname) %(objectname)"]),
            std::fs::read(git_dir.join("HEAD")).unwrap(),
            std::fs::read(git_dir.join("index")).unwrap(),
            std::fs::read(git_dir.join("config")).unwrap(),
            r.git(&["status", "--porcelain=v1", "-uall"]),
        )
    };
    let before = snapshot();
    let out = api.fetch(id, true).await.unwrap();
    assert!(matches!(out, FetchOutcome::Done { changed: true, .. }), "{out:?}");
    assert_eq!(snapshot(), before);
}

/// GitVolt's fetch runs git's own upkeep, as a plain fetch does (`git maintenance run --auto`,
/// which may gc), so packs don't pile up. Seen through git's own trace.
#[tokio::test]
async fn fetch_runs_gits_own_maintenance() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    r.git(&["config", "gc.auto", "1"]);
    let trace = r.root().join("trace2.json");
    let mut env = isolated_git_env();
    env.push(("GIT_CONFIG_COUNT".into(), "0".into())); // the tests' own turns the upkeep off
    env.push(("GIT_TRACE2_EVENT".into(), trace.clone().into_os_string()));
    let api = Api::new(GitCli::new(Arc::new(CommandLog::new(100))).with_env(env), None);
    let id = open(&api, &r).await;
    push_from_elsewhere(&r, "lands");
    let spawned_maintenance = || {
        std::fs::read_to_string(&trace)
            .unwrap_or_default()
            .lines()
            .any(|l| l.contains("\"child_start\"") && l.contains("\"maintenance\""))
    };
    let _ = std::fs::remove_file(&trace);
    let out = api.fetch(id, true).await.unwrap();
    assert!(matches!(out, FetchOutcome::Done { changed: true, .. }), "{out:?}");
    assert!(spawned_maintenance(), "GitVolt's fetch runs git's auto maintenance");
    let args = api.cli.log().entries().into_iter().find(|e| e.args.iter().any(|a| a == "fetch")).unwrap().args;
    assert!(
        !args.contains(&"--no-auto-maintenance".to_string()) && !args.contains(&"--no-write-commit-graph".to_string()),
        "{args:?}"
    );
    assert!(
        args.contains(&"--no-write-fetch-head".to_string()),
        "a background fetch leaves FETCH_HEAD alone: {args:?}"
    );
    assert!(!r.path().join(".git/FETCH_HEAD").exists(), "no FETCH_HEAD written by a background fetch");
}

#[test]
fn failed_remotes_name_each_failing_remote_with_a_short_reason() {
    let err = "Fetching a\nfatal: unable to access 'https://tok:sekrit@git.example.com/x.git/': Could not resolve host: git.example.com\nerror: Could not fetch a\nFetching ok\nFetching b\nfatal: Authentication failed for 'https://h/x.git/'\nerror: Could not fetch b\n";
    let got = failed_remotes(err);
    assert_eq!(
        got.iter().map(|f| (f.name.as_str(), f.reason.as_str())).collect::<Vec<_>>(),
        [("a", "couldn't reach git.example.com"), ("b", "authentication failed")]
    );
    assert!(!format!("{got:?}").contains("sekrit"));
}

/// A remote that can't be reached fails the fetch with its name; the others still fetch.
#[tokio::test]
async fn a_failing_remote_is_named_in_the_error() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    r.git(&["remote", "add", "gone", r.root().join("nope.git").to_str().unwrap()]);
    let api = api();
    let id = open(&api, &r).await;
    let e = api.fetch(id, false).await.unwrap_err();
    assert!(
        matches!(&e.detail, Some(crate::error::ErrorDetail::FetchFailed { remotes }) if remotes.len() == 1 && remotes[0].name == "gone"),
        "{e:?}"
    );
}

/// `opStarted` says whether the op is the user's, so the UI can keep background ops out
/// of sight (activity log only).
#[tokio::test]
async fn op_started_says_whether_the_op_is_interactive() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let api = api();
    let id = open(&api, &r).await;
    let mut rx = api.subscribe();
    api.fetch(id, true).await.unwrap();
    api.fetch(id, false).await.unwrap();
    let flags: Vec<bool> = drain(&mut rx)
        .into_iter()
        .filter_map(|e| match e {
            AppEvent::OpStarted { interactive, .. } => Some(interactive),
            _ => None,
        })
        .collect();
    assert_eq!(flags, vec![false, true]);
}

#[tokio::test]
async fn a_background_fetch_is_skipped_while_the_queue_is_busy() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let api = api();
    let id = open(&api, &r).await;
    let mut rx = api.subscribe();
    let w = api.repo_writes(&api.handle(id).unwrap());
    let slot = w.queue.turn(w.queue.enqueue("commit", OpKind::Commit, 99)).await.unwrap();
    drain(&mut rx);
    assert_eq!(api.fetch(id, true).await.unwrap(), FetchOutcome::Skipped { reason: SkipReason::Busy });
    assert!(drain(&mut rx).is_empty(), "a skipped fetch never starts an op");
    slot.finish(None, &[]);
    assert!(matches!(api.fetch(id, true).await.unwrap(), FetchOutcome::Done { .. }));
}

/// Enqueuing a user op cancels a running background fetch, silently.
#[tokio::test(flavor = "multi_thread")]
async fn a_user_op_cancels_a_running_background_fetch() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    r.git(&["remote", "set-url", "origin", "ssh://fake/never.git"]);
    // The stand-in ssh marks that the fetch's transfer is running, then hangs.
    let started = r.root().join("ssh-started");
    r.git(&[
        "config",
        "core.sshCommand",
        &format!("touch '{}'; sleep 10; false", crate::platform::fs::to_git_path(&started)),
    ]);
    let api = Arc::new(api());
    let id = open(&api, &r).await;
    let mut rx = api.subscribe();
    let a2 = api.clone();
    let fetch = tokio::spawn(async move { a2.fetch(id, true).await });
    tokio::time::timeout(Duration::from_secs(5), async {
        while !started.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the background fetch is running");
    let w = api.repo_writes(&api.handle(id).unwrap());
    let ticket = w.queue.enqueue("commit", OpKind::Commit, 99);
    let out = tokio::time::timeout(Duration::from_secs(3), fetch).await.expect("cancelled promptly").unwrap().unwrap();
    assert_eq!(out, FetchOutcome::Skipped { reason: SkipReason::Busy });
    let finished: Vec<OpOutcome> = drain(&mut rx)
        .into_iter()
        .filter_map(|e| match e {
            AppEvent::OpFinished { outcome, .. } => Some(outcome),
            _ => None,
        })
        .collect();
    assert_eq!(finished, [OpOutcome::Skipped]);
    w.queue.turn(ticket).await.unwrap().finish(None, &[]);
}

/// The cancel a user op sends a background fetch is a write's (SIGTERM,
/// then SIGKILL), so a fetch stopped inside its ref transaction leaves no `.lock` behind. Windows
/// kills git instead, and its locks are swept once it's gone (`git::locks`).
#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_fetch_leaves_no_ref_lock_behind() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    push_from_elsewhere(&r, "fresh");
    // The hook runs while git holds the ref locks ("prepared"): it marks that, then hangs.
    let hooks = r.root().join("hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    let started = r.root().join("tx-prepared");
    let hook = hooks.join("reference-transaction");
    std::fs::write(
        &hook,
        format!(
            "#!/bin/sh\nif [ \"$1\" = prepared ]; then touch '{}'; sleep 30; fi\nexit 0\n",
            crate::platform::fs::to_git_path(&started)
        ),
    )
    .unwrap();
    crate::platform::fs::set_mode(&hook, 0o755).unwrap();
    r.git(&["config", "core.hooksPath", hooks.to_str().unwrap()]);
    let api = Arc::new(api());
    let id = open(&api, &r).await;
    let a2 = api.clone();
    let fetch = tokio::spawn(async move { a2.fetch(id, true).await });
    tokio::time::timeout(Duration::from_secs(10), async {
        while !started.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the fetch reached its ref transaction");
    let locks = |dir: &std::path::Path| -> Vec<std::path::PathBuf> {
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
    };
    let git_dir = r.path().join(".git");
    assert!(!locks(&git_dir).is_empty(), "the hook runs with the ref locks held");
    let w = api.repo_writes(&api.handle(id).unwrap());
    let ticket = w.queue.enqueue("commit", OpKind::Commit, 99);
    let out =
        tokio::time::timeout(Duration::from_secs(5), fetch).await.expect("stopped within the grace").unwrap().unwrap();
    assert_eq!(out, FetchOutcome::Skipped { reason: SkipReason::Busy });
    assert_eq!(locks(&git_dir), Vec::<std::path::PathBuf>::new(), "no lock left");
    w.queue.turn(ticket).await.unwrap().finish(None, &[]);
}

/// A user's fetch cancelled while it waits leaves the queue at once, quietly: no op starts,
/// and the running item and the later ones carry on.
#[tokio::test(flavor = "multi_thread")]
async fn a_queued_fetch_cancelled_before_its_turn_leaves_the_queue_at_once() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let api = Arc::new(api());
    let id = open(&api, &r).await;
    let w = api.repo_writes(&api.handle(id).unwrap());
    let running = w.queue.turn(w.queue.enqueue("commit", OpKind::Commit, 99)).await.unwrap();
    let mut rx = api.subscribe();
    let a2 = api.clone();
    let fetch = tokio::spawn(async move { a2.fetch(id, false).await });
    let op = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Some(i) = w.queue.state().queued.first() {
                return i.op;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the fetch is queued");
    let later = w.queue.enqueue("later", OpKind::Commit, 100);
    let cancel =
        serde_json::from_value::<Request>(serde_json::json!({"method": "cancelOp", "params": {"op": op}})).unwrap();
    api.dispatch(cancel).await.unwrap();
    let err = tokio::time::timeout(Duration::from_secs(3), fetch)
        .await
        .expect("no waiting for the running op")
        .unwrap()
        .unwrap_err();
    assert_eq!(err.kind, GbErrorKind::Cancelled);
    let s = w.queue.state();
    assert_eq!(s.queued.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(), ["later"], "the fetch is gone");
    assert_eq!(s.running.map(|i| i.op), Some(99), "the running op carries on");
    assert!(s.stopped.is_none(), "the queue doesn't stop");
    assert!(
        !drain(&mut rx).iter().any(|e| matches!(e, AppEvent::OpStarted { .. } | AppEvent::OpFinished { .. })),
        "no op started"
    );
    running.finish(None, &[]);
    w.queue.turn(later).await.unwrap().finish(None, &[]);
}

#[tokio::test]
async fn a_users_fetch_is_a_queue_item() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let api = api();
    let id = open(&api, &r).await;
    let mut rx = api.subscribe();
    api.fetch(id, false).await.unwrap();
    let queued: Vec<String> = drain(&mut rx)
        .into_iter()
        .filter_map(|e| match e {
            AppEvent::QueueChanged { queued, .. } => queued.first().map(|i| i.label.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(queued.first().map(String::as_str), Some("fetch repo"));
}

#[tokio::test]
async fn prune_setting_controls_prune() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let api = api();
    let id = open(&api, &r).await;
    r.git_in(&r.root().join("origin.git"), &["branch", "-D", "feature/login"]);
    let mut s = api.store().state().settings;
    s.prune = false;
    api.store().save_settings(s.clone());
    api.fetch(id, false).await.unwrap();
    assert!(r.try_git(&["rev-parse", "--verify", "refs/remotes/origin/feature/login"]).is_ok(), "--no-prune keeps it");
    s.prune = true;
    api.store().save_settings(s);
    let out = api.fetch(id, false).await.unwrap();
    assert!(matches!(out, FetchOutcome::Done { changed: true, .. }), "{out:?}");
    assert!(r.try_git(&["rev-parse", "--verify", "refs/remotes/origin/feature/login"]).is_err(), "--prune removes it");
}

#[tokio::test]
async fn a_failing_fetch_is_an_error_and_finishes_its_op_as_failed() {
    let r = TestRepo::new();
    r.commit("a");
    r.git(&["remote", "add", "origin", r.root().join("missing.git").to_str().unwrap()]);
    let api = api();
    let id = open(&api, &r).await;
    let mut rx = api.subscribe();
    assert!(api.fetch(id, true).await.is_err());
    assert!(drain(&mut rx).iter().any(|e| matches!(
        e,
        AppEvent::OpFinished { outcome: crate::events::OpOutcome::Failed, message: Some(_), .. }
    )));
}

/// A user's fetch that fails with nothing queued behind it leaves the queue open: no
/// "Stopped" chip, and the retry runs at once.
#[tokio::test]
async fn a_failed_users_fetch_with_nothing_queued_doesnt_stop_the_queue() {
    let r = TestRepo::new();
    r.commit("a");
    r.git(&["remote", "add", "origin", r.root().join("missing.git").to_str().unwrap()]);
    let api = api();
    let id = open(&api, &r).await;
    assert!(api.fetch(id, false).await.is_err());
    let w = api.repo_writes(&api.handle(id).unwrap());
    assert_eq!(w.queue.state(), crate::write::types::QueueStatePayload::default());
    let retry =
        tokio::time::timeout(Duration::from_secs(10), api.fetch(id, false)).await.expect("the retry runs at once");
    assert!(retry.is_err(), "and fails the same way");
}

/// `scripts/fake-ssh`: an ssh stand-in that fails like a dead agent, asks a passphrase
/// through SSH_ASKPASS, or hangs.
fn fake_ssh() -> String {
    crate::platform::fs::to_git_path(concat!(env!("CARGO_MANIFEST_DIR"), "/../../scripts/fake-ssh"))
}

/// `ssh://fake/<path>`: `/abs/path` on Unix, `/C:/abs/path` on Windows.
fn ssh_url(path: &Path) -> String {
    let p = crate::platform::fs::to_git_path(path);
    if p.starts_with('/') { format!("ssh://fake{p}") } else { format!("ssh://fake/{p}") }
}

/// Points the fixture's `origin` at an ssh URL served by `ssh_command` (its bare origin).
fn ssh_origin(r: &TestRepo, ssh_command: &str) {
    let origin = r.root().join("origin.git");
    r.git(&["remote", "set-url", "origin", &ssh_url(&origin)]);
    r.git(&["config", "core.sshCommand", ssh_command]);
    r.git(&["config", "ssh.variant", "simple"]);
}

/// What ssh gets from a fetch: our askpass for every prompt (`SSH_ASKPASS_REQUIRE=force`,
/// whatever DISPLAY says), git's askpass, git's own terminal prompt off, and no controlling
/// terminal, so nothing can wait on a tty.
#[tokio::test]
async fn ssh_runs_with_our_askpass_forced_and_no_terminal() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let dump = r.root().join("ssh-env");
    let script = r.root().join("env-ssh");
    std::fs::write(
        &script,
        format!("#!/bin/sh\n{{ env; echo SID=$(cut -d' ' -f6 /proc/$$/stat 2>/dev/null); ( : </dev/tty ) 2>/dev/null && echo TTY=yes || echo TTY=no; }} > '{}'\necho \"$1: Permission denied (publickey).\" >&2\nexit 255\n", crate::platform::fs::to_git_path(&dump)),
    )
    .unwrap();
    crate::platform::fs::set_mode(&script, 0o755).unwrap();
    ssh_origin(&r, &crate::platform::fs::to_git_path(&script));
    // No display at all: DISPLAY and WAYLAND_DISPLAY unset (not just empty), after everything else.
    let no_display: crate::git::CommandHook = Arc::new(|c| {
        c.env_remove("DISPLAY").env_remove("WAYLAND_DISPLAY");
    });
    let api = Api::new(
        GitCli::new(Arc::new(CommandLog::new(100))).with_env(isolated_git_env()).with_command_hook(no_display),
        None,
    );
    let dir = tempfile::tempdir().unwrap();
    api.start_askpass(dir.path(), "/bin/false".into()).await.unwrap();
    let id = open(&api, &r).await;
    let err = api.fetch(id, false).await.unwrap_err();
    assert_eq!(err.kind, GbErrorKind::AuthFailed, "{err:?}");
    let seen = std::fs::read_to_string(&dump).unwrap();
    let get = |k: &str| seen.lines().find_map(|l| l.strip_prefix(&format!("{k}="))).map(str::to_string);
    assert_eq!((get("DISPLAY"), get("WAYLAND_DISPLAY")), (None, None), "ssh sees no display");
    assert_eq!(get("SSH_ASKPASS").as_deref(), Some("/bin/false"));
    assert_eq!(get("GIT_ASKPASS").as_deref(), Some("/bin/false"));
    assert_eq!(get("SSH_ASKPASS_REQUIRE").as_deref(), Some("force"));
    assert_eq!(get("GIT_TERMINAL_PROMPT").as_deref(), Some("0"));
    assert!(get(crate::askpass::ENV_OP).is_some_and(|op| op != "0"), "the prompt is tied to the fetch's op");
    assert_eq!(get("TTY").as_deref(), Some("no"), "ssh can't open a terminal");
    // The session id comes from /proc (Linux only); its own only when the app has a terminal.
    #[cfg(target_os = "linux")]
    if crate::platform::process::detaches_by_setsid() {
        assert_ne!(
            get("SID"),
            Some(nix::unistd::getsid(None).unwrap().as_raw().to_string()),
            "ssh runs in its own session"
        );
    }
}

/// A fetch whose ssh can't authenticate (the agent is gone) is an `AuthFailed` error
/// carrying ssh's own line, even with several remotes (git prints "Fetching <remote>" first),
/// and its op finishes as failed with that message, for the activity log.
#[tokio::test]
async fn a_dead_agent_fetch_fails_with_sshs_message() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    ssh_origin(&r, &format!("{} --dead-agent", fake_ssh()));
    let origin = r.root().join("origin.git");
    r.git(&["remote", "add", "second", &ssh_url(&origin)]);
    let api = api();
    let id = open(&api, &r).await;
    let mut rx = api.subscribe();
    let err = api.fetch(id, false).await.unwrap_err();
    assert_eq!(err.kind, GbErrorKind::AuthFailed, "{err:?}");
    assert_eq!(err.message, "fake: Permission denied (publickey).");
    let finished = drain(&mut rx).into_iter().find_map(|e| match e {
        AppEvent::OpFinished { outcome, message, .. } => Some((outcome, message)),
        _ => None,
    });
    assert_eq!(finished, Some((crate::events::OpOutcome::Failed, Some("fake: Permission denied (publickey).".into()))));
}

/// What a failed fetch carries to the toast (its error) and to the activity log
/// (`opFinished`'s message) never has a URL's password, ssh included.
#[tokio::test]
async fn a_failed_fetchs_error_and_activity_message_are_redacted() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let script = r.root().join("leaky-ssh");
    std::fs::write(
        &script,
        "#!/bin/sh\necho \"fatal: repository 'ssh://ada:hunter2@fake/x' not found\" >&2\nexit 128\n",
    )
    .unwrap();
    crate::platform::fs::set_mode(&script, 0o755).unwrap();
    ssh_origin(&r, &crate::platform::fs::to_git_path(&script));
    let api = api();
    let id = open(&api, &r).await;
    let mut rx = api.subscribe();
    let err = api.fetch(id, false).await.unwrap_err();
    assert_eq!(err.message, "repository 'ssh://***@fake/x' not found");
    assert!(!err.stderr.unwrap_or_default().contains("hunter2"));
    let messages: Vec<String> = drain(&mut rx)
        .into_iter()
        .filter_map(|e| match e {
            AppEvent::OpFinished { message, .. } => message,
            _ => None,
        })
        .collect();
    assert_eq!(messages, vec!["repository 'ssh://***@fake/x' not found".to_string()]);
}

/// A finished fetch carries the git command that ran, and a credentialed URL in a clone's is redacted.
#[tokio::test]
async fn an_op_records_its_command_redacted() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let api = api();
    let id = open(&api, &r).await;
    let mut rx = api.subscribe();
    api.fetch(id, false).await.unwrap();
    let cmds: Vec<Option<String>> = drain(&mut rx)
        .into_iter()
        .filter_map(|e| match e {
            AppEvent::OpFinished { command, .. } => Some(command),
            _ => None,
        })
        .collect();
    assert_eq!(cmds.len(), 1);
    assert!(cmds[0].as_deref().unwrap().starts_with("git fetch --prune"), "{cmds:?}");
    let dest = r.root().join("clone-dest");
    let _ = api.clone_repo("ssh://ada:hunter2@127.0.0.1:1/x".into(), dest.to_str().unwrap().into()).await;
    let cmds: Vec<Option<String>> = drain(&mut rx)
        .into_iter()
        .filter_map(|e| match e {
            AppEvent::OpFinished { command, .. } => Some(command),
            _ => None,
        })
        .collect();
    let c = cmds[0].clone().unwrap();
    assert!(c.starts_with("git clone") && !c.contains("hunter2"), "{c}");
}

/// A fetch stuck on a remote that never answers runs until cancelled, and a cancel
/// kills it (ssh included) at once.
#[tokio::test]
async fn a_stuck_fetch_is_cancelled() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    ssh_origin(&r, &format!("{} --hang", fake_ssh()));
    let api = Arc::new(api());
    let id = open(&api, &r).await;
    let mut rx = api.subscribe();
    let a2 = api.clone();
    let fetch = tokio::spawn(async move { a2.fetch(id, false).await });
    let op = loop {
        if let AppEvent::OpStarted { op, .. } = rx.recv().await.unwrap() {
            break op;
        }
    };
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(!fetch.is_finished(), "a stuck remote has no timeout of its own");
    api.ops().cancel(op);
    let err = tokio::time::timeout(std::time::Duration::from_secs(5), fetch).await.unwrap().unwrap().unwrap_err();
    assert_eq!(err.kind, GbErrorKind::Cancelled);
}

#[tokio::test]
async fn clone_opens_the_new_repo_and_reports_progress() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let api = api();
    let mut rx = api.subscribe();
    let dest = r.root().join("clones").join("fresh");
    let url = format!("file://{}", r.root().join("origin.git").display());
    let summary = api.clone_repo(url, dest.display().to_string()).await.unwrap();
    assert_eq!(summary.name, "fresh");
    assert!(dest.join(".git").is_dir());
    let events = drain(&mut rx);
    assert!(
        events.iter().any(|e| matches!(e, AppEvent::OpStarted { label, .. } if *label == dest.display().to_string()))
    );
    assert!(events.iter().any(|e| matches!(e, AppEvent::OpProgress { .. })), "{events:?}");
    assert!(events.iter().any(|e| matches!(e, AppEvent::OpFinished { outcome: crate::events::OpOutcome::Ok, .. })));
    // An empty existing directory is fine too.
    let empty = r.root().join("empty");
    std::fs::create_dir(&empty).unwrap();
    let url = format!("file://{}", r.root().join("origin.git").display());
    assert_eq!(api.clone_repo(url, empty.display().to_string()).await.unwrap().name, "empty");
}

#[tokio::test]
async fn clone_refuses_a_non_empty_destination_and_cleans_up_after_failure() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let api = api();
    let busy = r.root().join("busy");
    std::fs::create_dir_all(&busy).unwrap();
    std::fs::write(busy.join("keep.txt"), "mine").unwrap();
    let err = api.clone_repo("file:///nonexistent.git".into(), busy.display().to_string()).await.unwrap_err();
    assert_eq!(err.kind, GbErrorKind::InvalidInput);
    assert!(busy.join("keep.txt").exists(), "never touches an existing directory");

    let fresh = r.root().join("will-fail");
    let err = api.clone_repo("file:///nonexistent/repo.git".into(), fresh.display().to_string()).await.unwrap_err();
    assert_ne!(err.kind, GbErrorKind::InvalidInput);
    assert!(!fresh.exists(), "a failed clone leaves nothing behind");
    // The folders it made on the way are removed too; an empty directory that was there stays.
    let deep = r.root().join("made").join("on").join("the-way");
    api.clone_repo("file:///nonexistent/repo.git".into(), deep.display().to_string()).await.unwrap_err();
    assert!(!r.root().join("made").exists(), "every folder the clone created is gone");
    let empty = r.root().join("was-empty");
    std::fs::create_dir(&empty).unwrap();
    api.clone_repo("file:///nonexistent/repo.git".into(), empty.display().to_string()).await.unwrap_err();
    assert!(
        empty.is_dir() && std::fs::read_dir(&empty).unwrap().next().is_none(),
        "an existing empty folder is kept, empty"
    );

    // Only folders the clone made, and only while empty: another clone next to it survives.
    let shared = r.root().join("shared");
    let origin = format!("file://{}", r.root().join("origin.git").display());
    let (failed, ok) = tokio::join!(
        api.clone_repo("file:///nonexistent/repo.git".into(), shared.join("fails").display().to_string()),
        api.clone_repo(origin, shared.join("works").display().to_string()),
    );
    assert!(failed.is_err());
    let ok = ok.unwrap_or_else(|e| panic!("the concurrent clone failed: {e:?}"));
    assert!(shared.join("works/.git").is_dir(), "the concurrent clone's folder survives the other's cleanup: {ok:?}");
    assert!(!shared.join("fails").exists());

    assert_eq!(api.clone_repo("u".into(), "relative/path".into()).await.unwrap_err().kind, GbErrorKind::InvalidInput);
    let file = r.root().join("a-file");
    std::fs::write(&file, "x").unwrap();
    assert_eq!(
        api.clone_repo("u".into(), file.display().to_string()).await.unwrap_err().kind,
        GbErrorKind::InvalidInput
    );
}

/// The cleanup removes the clone's own folder, then only the (now empty) folders it created
/// on the way: a file or another clone that appeared under one of them meanwhile survives.
#[test]
fn a_failed_clones_cleanup_spares_what_others_put_in_its_folders() {
    let root = tempfile::tempdir().unwrap();
    let top = root.path().join("made");
    let dest = top.join("on").join("the-way");
    std::fs::create_dir_all(dest.join("partial/.git")).unwrap();
    std::fs::write(top.join("user.txt"), "mine").unwrap();
    std::fs::create_dir_all(top.join("on").join("sibling-clone")).unwrap();
    remove_failed_clone(&dest, Some(&top));
    assert!(!dest.exists());
    assert!(top.join("user.txt").exists(), "a user's file is kept");
    assert!(top.join("on/sibling-clone").is_dir(), "a sibling clone is kept");
    // With nothing else there, every folder it made goes.
    std::fs::remove_dir_all(top.join("on/sibling-clone")).unwrap();
    std::fs::remove_file(top.join("user.txt")).unwrap();
    std::fs::create_dir_all(dest.join("x")).unwrap();
    remove_failed_clone(&dest, Some(&top));
    assert!(!top.exists());
    assert!(root.path().is_dir(), "never above what it made");
    // An empty folder that was already there is emptied, not removed.
    let existing = root.path().join("existing");
    std::fs::create_dir_all(existing.join("partial")).unwrap();
    std::fs::write(existing.join("f"), "x").unwrap();
    remove_failed_clone(&existing, None);
    assert!(existing.is_dir() && std::fs::read_dir(&existing).unwrap().next().is_none());
}

/// `ext::` runs an arbitrary command; fetch and clone refuse it even where config allows it.
#[tokio::test]
async fn the_ext_transport_is_never_allowed() {
    let r = TestRepo::new();
    r.commit("a");
    let mut env = isolated_git_env();
    env.extend([
        ("GIT_CONFIG_COUNT".into(), "1".into()),
        ("GIT_CONFIG_KEY_0".into(), "protocol.ext.allow".into()),
        ("GIT_CONFIG_VALUE_0".into(), "always".into()),
    ]);
    let api = Api::new(GitCli::new(Arc::new(CommandLog::new(100))).with_env(env), None);
    let marker = r.root().join("ran");
    let url = format!("ext::sh -c touch% {}", crate::platform::fs::to_git_path(&marker));
    r.git(&["remote", "add", "evil", &url]);
    let id = open(&api, &r).await;
    assert!(api.fetch(id, false).await.is_err());
    assert!(api.clone_repo(url, r.root().join("clone").display().to_string()).await.is_err());
    assert!(!marker.exists(), "the ext:: command never ran");
}

/// A plain fetch's server lines are only git's pack meters: stored, not counted.
#[tokio::test]
async fn a_plain_fetch_counts_no_server_output() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let api = api();
    let id = open(&api, &r).await;
    push_from_elsewhere(&r, "more");
    match api.fetch(id, false).await.unwrap() {
        FetchOutcome::Done { changed: true, server, op } => {
            assert_eq!(server, crate::write::remote_output::RemoteSummary::default());
            assert!(op > 0);
        }
        other => panic!("{other:?}"),
    }
}

/// The graph's rows, as the UI's refresh asks for them.
async fn graph_rows(api: &Api, id: u32) -> Vec<serde_json::Value> {
    let g = api
        .dispatch(
            serde_json::from_value::<Request>(
                serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null}}),
            )
            .unwrap(),
        )
        .await
        .unwrap();
    g["rows"].as_array().unwrap().clone()
}

fn row_ids(rows: &[serde_json::Value]) -> std::collections::HashSet<&str> {
    rows.iter().filter_map(|row| row["id"].as_str()).collect()
}

/// A commit of a new file (`f<n>.txt`) in the clone `dir`; its id.
fn commit_new_file(r: &TestRepo, dir: &Path, n: usize, msg: &str) -> String {
    std::fs::write(dir.join(format!("f{n}.txt")), msg).unwrap();
    r.git_in(dir, &["add", "-A"]);
    r.git_in(dir, &["commit", "-q", "-m", msg]);
    r.git_in(dir, &["rev-parse", "HEAD"])
}

/// The live graph after several fetches (the missing `origin/integration` and the dangling
/// `origin/dev` lane): the repository opened once, then a busy repository's fetches each
/// add a pack (more packs than the handle has room for: the next test). Every fetched commit must reach the refreshed graph, connected to its
/// parents: a remote branch whose tip is new (with a local branch of the same name further
/// back), and one whose tip came loose while its parents came in packs. A leftover
/// `tmp_pack_*` from an interrupted fetch sits in the pack directory throughout.
#[tokio::test]
async fn every_fetched_commit_reaches_the_live_graph_in_a_pack_or_loose() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    // Every fetch writes a pack, as one bringing more than 100 objects does.
    r.git(&["config", "fetch.unpackLimit", "1"]);
    std::fs::write(r.path().join(".git/objects/pack/tmp_pack_q3aTdj"), b"interrupted").unwrap();
    r.git(&["branch", "integration", "main~1"]);
    let api = api();
    let id = open(&api, &r).await;
    let graph = || graph_rows(&api, id);
    graph().await;
    let other = r.clone_origin("elsewhere");
    let n = std::cell::Cell::new(0);
    let commit = |msg: &str| {
        n.set(n.get() + 1);
        commit_new_file(&r, &other, n.get(), msg)
    };
    r.git_in(&other, &["switch", "-q", "-c", "integration"]);
    for i in 0..3 {
        commit(&format!("integration {i}"));
        r.git_in(&other, &["push", "-q", "origin", "integration"]);
        api.fetch(id, true).await.unwrap();
        graph().await; // the refresh that follows each fetch's refsUpdated
    }
    let integration = r.git(&["rev-parse", "origin/integration"]);
    // dev: a grandparent and a parent in a pack, then the tip alone, loose.
    r.git_in(&other, &["switch", "-q", "-c", "dev", "origin/main"]);
    let grandparent = commit("dev grandparent");
    let parent = commit("dev parent");
    r.git_in(&other, &["push", "-q", "origin", "dev"]);
    api.fetch(id, true).await.unwrap();
    graph().await;
    r.git(&["config", "fetch.unpackLimit", "1000"]);
    let tip = commit("dev tip");
    r.git_in(&other, &["push", "-q", "origin", "dev"]);
    api.fetch(id, true).await.unwrap();
    assert_eq!(r.git(&["rev-parse", "origin/dev"]), tip);

    let rows = graph().await;
    let ids = row_ids(&rows);
    for (c, what) in [(&tip, "tip"), (&parent, "parent"), (&grandparent, "grandparent")] {
        assert!(ids.contains(c.as_str()), "origin/dev's {what} {c} is in the graph");
    }
    assert!(ids.contains(integration.as_str()), "origin/integration's tip {integration} is in the graph");
    // Down to the old history: every commit's parents are rows (no lane runs into the void).
    for row in rows.iter().filter(|row| row["kind"] != "wip") {
        for p in row["parents"].as_array().unwrap() {
            assert!(ids.contains(p.as_str().unwrap()), "{}'s parent {p} is in the graph", row["summary"]);
        }
    }
}

/// A handle whose object store runs short of index slots is replaced before it hides a
/// pack: here one opened with 8 slots, then 12 fetches that each add a pack, each followed
/// by the graph's refresh, which must show the fetched tip every time.
#[tokio::test]
async fn a_handle_short_of_object_store_slots_is_reopened() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    r.git(&["config", "fetch.unpackLimit", "1"]);
    let api = api();
    let id = open(&api, &r).await;
    {
        let mut repos = api.repos.lock().unwrap();
        let h = repos[&id].clone();
        let few = gix::open::Options::default().object_store_slots(gix::odb::store::init::Slots::Given(8));
        let repo = gix::ThreadSafeRepository::open_opts(&h.workdir, few).unwrap();
        let short = crate::api::RepoHandle {
            repo,
            workdir: h.workdir.clone(),
            name: h.name.clone(),
            common_dir: h.common_dir.clone(),
            wip: h.wip.clone(),
            snapshot: Default::default(),
            walk: Default::default(),
            graphs: Default::default(),
            me_email: Default::default(),
            identities: Default::default(),
            wip_memo: Default::default(),
            config: h.config,
        };
        repos.insert(id, Arc::new(short));
    }
    let other = r.clone_origin("elsewhere");
    r.git_in(&other, &["switch", "-q", "-c", "busy"]);
    for i in 0..12 {
        let tip = commit_new_file(&r, &other, i, &format!("busy {i}"));
        r.git_in(&other, &["push", "-q", "origin", "busy"]);
        api.fetch(id, true).await.unwrap();
        assert!(row_ids(&graph_rows(&api, id).await).contains(tip.as_str()), "fetch {i}'s tip is in the graph");
    }
    assert!(!crate::api::odb_nearly_full(&api.handle(id).unwrap().repo));
}

/// A remote added, renamed or removed in a terminal while the repository is open shows at
/// the next read, as one added in GitVolt does: the handle's config was read when it opened,
/// and a remote it doesn't know had its branches left out of the sidebar.
#[tokio::test]
async fn remotes_changed_outside_gitvolt_show_at_the_next_read() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let api = api();
    let id = open(&api, &r).await;
    let names = |v: &serde_json::Value| {
        v["remotes"].as_array().unwrap().iter().map(|g| g["name"].as_str().unwrap().to_string()).collect::<Vec<_>>()
    };
    let read = || async {
        let sidebar = api.dispatch(Request::Sidebar { repo: id }).await.unwrap();
        let info = api.dispatch(Request::RepoInfo { repo: id }).await.unwrap();
        (names(&sidebar), names(&info))
    };
    assert_eq!(read().await, (vec!["origin".to_string()], vec!["origin".to_string()]));

    let origin = r.root().join("origin.git");
    r.git(&["remote", "add", "upstream", origin.to_str().unwrap()]);
    r.git(&["fetch", "-q", "upstream"]);
    assert_eq!(
        read().await,
        (vec!["origin".to_string(), "upstream".to_string()], vec!["origin".to_string(), "upstream".to_string()])
    );

    r.git(&["remote", "rename", "upstream", "mirror"]);
    assert_eq!(
        read().await,
        (vec!["mirror".to_string(), "origin".to_string()], vec!["origin".to_string(), "mirror".to_string()])
    );

    r.git(&["remote", "remove", "mirror"]);
    assert_eq!(read().await, (vec!["origin".to_string()], vec!["origin".to_string()]));
}

/// An ssh stand-in that marks `started`, waits for `go` (never, without one), then serves the
/// bare repo its command names, as `scripts/fake-ssh` does.
#[cfg(unix)]
fn gated_ssh(r: &TestRepo, started: &Path, go: &Path) -> String {
    let script = r.root().join("gated-ssh");
    let (started, go) = (crate::platform::fs::to_git_path(started), crate::platform::fs::to_git_path(go));
    std::fs::write(
        &script,
        format!("#!/bin/sh\ntouch '{started}'\nwhile [ ! -e '{go}' ]; do sleep 0.05; done\nshift\neval \"exec $*\"\n"),
    )
    .unwrap();
    crate::platform::fs::set_mode(&script, 0o755).unwrap();
    crate::platform::fs::to_git_path(&script)
}

#[cfg(unix)]
async fn wait_for(path: &Path) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !path.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the fetch reached the remote");
}

/// A branch created from a menu while a fetch runs: a write the queue runs.
#[cfg(unix)]
async fn create_branch(api: &Api, r: &TestRepo, id: u32, name: &str) -> Result<serde_json::Value, GbError> {
    let head = r.git(&["rev-parse", "HEAD"]);
    let params = serde_json::json!({"repo": id, "worktree": crate::write::test_support::wt(r.path()), "name": name, "start": head, "checkout": false});
    crate::write::test_support::call(api, "createBranch", params).await
}

/// The user's report: a write started while a long background fetch ran waited for the fetch.
/// It doesn't: the write cancels the background fetch (SIGTERM; it comes back skipped, and the
/// scheduler runs it again once the queue is idle) and runs at once.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_user_write_cancels_a_background_fetch_and_runs_at_once() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let (started, never) = (r.root().join("ssh-started"), r.root().join("never"));
    ssh_origin(&r, &gated_ssh(&r, &started, &never));
    let data = tempfile::tempdir().unwrap();
    let api = Arc::new(crate::write::test_support::api(data.path()));
    let id = open(&api, &r).await;
    let a2 = api.clone();
    let fetch = tokio::spawn(async move { a2.fetch(id, true).await });
    wait_for(&started).await;
    tokio::time::timeout(Duration::from_secs(5), create_branch(&api, &r, id, "topic"))
        .await
        .expect("the write doesn't wait for the fetch")
        .unwrap();
    assert_eq!(r.git(&["branch", "--list", "topic"]).trim_start_matches(['*', ' ']), "topic");
    let out = tokio::time::timeout(Duration::from_secs(5), fetch).await.unwrap().unwrap().unwrap();
    assert_eq!(out, FetchOutcome::Skipped { reason: SkipReason::Busy }, "cancelled: the scheduler retries it");
}

/// A user's own fetch is a queue item: a write started meanwhile waits its turn behind it (the
/// queue chip says `Running: fetch … · 1 queued`), and runs once the fetch is done; the fetch
/// isn't cancelled.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_user_write_waits_in_line_behind_a_users_fetch() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    push_from_elsewhere(&r, "from-elsewhere");
    let (started, go) = (r.root().join("ssh-started"), r.root().join("go"));
    ssh_origin(&r, &gated_ssh(&r, &started, &go));
    let data = tempfile::tempdir().unwrap();
    let api = Arc::new(crate::write::test_support::api(data.path()));
    let id = open(&api, &r).await;
    let a2 = api.clone();
    let fetch = tokio::spawn(async move { a2.fetch(id, false).await });
    wait_for(&started).await;
    let (a3, r_path, head) = (api.clone(), r.path().to_path_buf(), r.git(&["rev-parse", "HEAD"]));
    let write = tokio::spawn(async move {
        let params = serde_json::json!({"repo": id, "worktree": crate::write::test_support::wt(&r_path), "name": "topic", "start": head, "checkout": false});
        crate::write::test_support::call(&a3, "createBranch", params).await
    });
    let w = api.repo_writes(&api.handle(id).unwrap());
    tokio::time::timeout(Duration::from_secs(5), async {
        while w.queue.state().queued.is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the write is queued");
    let s = w.queue.state();
    assert_eq!(s.running.map(|i| i.kind), Some(OpKind::Fetch));
    assert_eq!(s.queued.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(), ["create branch topic"]);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!write.is_finished(), "it waits for the fetch");
    std::fs::write(&go, "").unwrap();
    let out = tokio::time::timeout(Duration::from_secs(10), fetch).await.unwrap().unwrap().unwrap();
    assert!(matches!(out, FetchOutcome::Done { changed: true, .. }), "the fetch ran to the end: {out:?}");
    tokio::time::timeout(Duration::from_secs(10), write).await.expect("then the write runs").unwrap().unwrap();
    assert_eq!(r.git(&["branch", "--list", "topic"]).trim_start_matches(['*', ' ']), "topic");
}
