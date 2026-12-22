//! What the graph's Pipeline status column costs each forge (`forgeCommitPipelines`), counted in the fake's request log:
//! opening, scrolling, the poller's ticks, a limit; and which of a commit's pipelines it shows.

use crate::forge_poll_cost::{Setup, big_repo, call, grouped, ok, setup};
use gitvolt_harness::Harness;
use gitvolt_harness::fake_forge::forgejo::{FORGEJO_HOST, FORGEJO_TOKEN};
use gitvolt_harness::fake_forge::github_pulls::{FakeCheck, FakeCommit};
use gitvolt_harness::fake_forge::gitlab_mrs::FakePipeline;
use gitvolt_harness::fake_forge::*;
use serde_json::{Value, json};

const FORGES: [&str; 3] = ["gitlab", "github", "forgejo"];
/// The graph's commits: more than a screen has rows.
const VISIBLE: usize = 200;

/// Commit `i`, the newest first; no MR/PR's head.
fn sha(i: usize) -> String {
    format!("c{i:039}")
}

fn shas(range: std::ops::Range<usize>) -> Vec<String> {
    range.map(sha).collect()
}

/// `status` as each forge says it: `success`, `failed`, `running`.
fn set_status(s: &Setup, kind: &str, i: usize, status: &str) {
    let mut seed = s.h.forge.current_seed();
    match kind {
        "gitlab" => {
            seed.gitlab.pipelines.retain(|p| p.sha != sha(i));
            seed.gitlab.pipelines.push(FakePipeline {
                id: 9000 - i as u64,
                project: "group/project".into(),
                sha: sha(i),
                ref_name: "main".into(),
                status: status.into(),
                source: "push".into(),
                name: None,
                // Newer than every MR's for the first ones, then older and older.
                updated_at: format!("2026-{:02}-{:02}T10:00:00Z", 11 - i / 28, 28 - i % 28),
            });
        }
        "github" => {
            seed.github.commits.retain(|c| c.sha != sha(i));
            let running = status == "running";
            seed.github.commits.push(FakeCommit {
                repo: "octo-org/widget".into(),
                sha: sha(i),
                checks: vec![
                    FakeCheck { name: "lint".into(), status: "completed".into(), conclusion: Some("success".into()) },
                    FakeCheck {
                        name: "build".into(),
                        status: if running { "in_progress" } else { "completed" }.into(),
                        conclusion: (!running)
                            .then(|| if status == "failed" { "failure" } else { "success" }.to_string()),
                    },
                ],
            });
        }
        _ => {
            let status = match status {
                "running" => "pending",
                "failed" => "failure",
                s => s,
            };
            seed.forgejo.statuses.insert(sha(i), status.into());
        }
    }
    s.h.forge.seed(seed);
}

/// A repository on `kind`'s forge whose first `VISIBLE` commits all have a finished pipeline.
async fn opened(kind: &'static str) -> Setup {
    let s = if kind == "forgejo" {
        let h = Harness::for_tests().await;
        ok(
            &h.api,
            json!({"method": "addForgeAccount", "params": {"host": FORGEJO_HOST, "kind": kind, "token": FORGEJO_TOKEN}}),
        )
        .await;
        let (repo, _) = big_repo(&format!("https://{FORGEJO_HOST}/team/gadget.git"));
        let id =
            ok(&h.api, json!({"method": "openRepo", "params": {"path": repo.path()}})).await["id"].as_u64().unwrap();
        Setup { h, id, _repo: repo }
    } else {
        setup(kind, false).await
    };
    for i in 0..VISIBLE {
        set_status(&s, kind, i, "success");
    }
    // The poll that comes first: which project it is.
    ok(&s.h.api, json!({"method": "forgeRepoProjects", "params": {"repo": s.id, "refresh": true}})).await;
    s.h.forge.clear_requests();
    s
}

/// One ask of the column's, some time after the last.
async fn ask(s: &Setup, shas: &[String], how: &str) -> Value {
    s.h.forge.advance();
    ask_now(s, shas, how).await
}

async fn ask_now(s: &Setup, shas: &[String], how: &str) -> Value {
    ok(&s.h.api, json!({"method": "forgeCommitPipelines", "params": {"repo": s.id, "shas": shas, "ask": how}})).await
}

/// The requests since the last call, by endpoint.
fn sent(s: &Setup, what: &str) -> usize {
    let reqs = s.h.forge.requests();
    s.h.forge.clear_requests();
    eprintln!("{what}: {} {:?}", reqs.len(), grouped(&reqs));
    reqs.len()
}

fn known(answer: &Value) -> usize {
    answer["pipelines"].as_object().unwrap().len()
}

#[tokio::test(flavor = "multi_thread")]
async fn opening_scrolling_and_idle_ticks() {
    // A screen's 40 rows; 200 rows, more than any screen has.
    for (kind, screen, many) in [("gitlab", 1, 5), ("github", 1, 4), ("forgejo", 40, 40)] {
        let s = opened(kind).await;
        let a = ask(&s, &shas(0..40), "due").await;
        assert_eq!((sent(&s, &format!("{kind}: 40 rows")), known(&a)), (screen, 40), "{kind}");
        let s = opened(kind).await;
        let all = shas(0..VISIBLE);
        let a = ask(&s, &all, "due").await;
        assert_eq!(sent(&s, &format!("{kind}: 200 rows")), many, "{kind}");
        assert!(known(&a) >= 40 && a["error"].is_null(), "{kind}: {a}");
        // Back and forth over what's been read.
        let read: Vec<String> = a["pipelines"].as_object().unwrap().keys().cloned().collect();
        for at in [0, 10, 25, 10, 0] {
            let end = (at + 40).min(read.len());
            ask(&s, &read[at.min(end)..end], "due").await;
        }
        assert_eq!(sent(&s, &format!("{kind}: scrolling back and forth")), 0, "{kind}");
        for _ in 0..5 {
            ask(&s, &read, "running").await;
        }
        assert_eq!(sent(&s, &format!("{kind}: 5 ticks, nothing running")), 0, "{kind}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_running_one_is_one_request_a_tick_until_it_ends() {
    for kind in FORGES {
        let s = opened(kind).await;
        let rows = shas(0..30);
        set_status(&s, kind, 3, "running");
        ask(&s, &rows, "due").await;
        sent(&s, &format!("{kind}: 30 rows"));
        for tick in 0..3 {
            let a = ask(&s, &rows, "running").await;
            let running = if kind == "forgejo" { "pending" } else { "running" };
            assert_eq!(a["pipelines"][sha(3)]["status"], running, "{kind}");
            assert_eq!(sent(&s, &format!("{kind}: tick {tick}, one running")), 1, "{kind}");
        }
        set_status(&s, kind, 3, "failed");
        let a = ask(&s, &rows, "running").await;
        assert_eq!(a["pipelines"][sha(3)]["status"], "failed", "{kind}");
        assert_eq!(sent(&s, &format!("{kind}: the tick it ended")), 1, "{kind}");
        ask(&s, &rows, "running").await;
        assert_eq!(sent(&s, &format!("{kind}: the tick after")), 0, "{kind}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_mr_list_and_the_column_share_what_they_read() {
    for kind in ["gitlab", "github"] {
        let s = opened(kind).await;
        // Open MRs'/PRs' heads (`gitlab_seed`), and commits of main.
        let mut rows: Vec<String> = (100..110).map(|n| format!("{n:0>40}")).collect();
        let list = json!({"method": "forgeMrList", "params": {"repo": s.id, "filter": "all"}});
        ok(&s.h.api, list.clone()).await;
        ask_now(&s, &rows, "due").await;
        sent(&s, &format!("{kind}: the list, then its heads in the column"));
        ask_now(&s, &rows, "due").await;
        assert_eq!(sent(&s, &format!("{kind}: again")), 0);
        // With other commits beside them, on GitLab the list's own request answers them too.
        let s = opened(kind).await;
        rows.extend(shas(0..20));
        let (l, c) = tokio::join!(
            call(&s.h.api, list),
            call(
                &s.h.api,
                json!({"method": "forgeCommitPipelines", "params": {"repo": s.id, "shas": rows, "ask": "due"}})
            ),
        );
        assert!(l.is_ok(), "{kind}");
        assert_eq!(known(&c.unwrap()), 30, "{kind}");
        let pipelines = s.h.forge.requests().iter().filter(|r| r.path.ends_with("/pipelines")).count();
        assert_eq!(pipelines, usize::from(kind == "gitlab"), "{kind}: one read of the project's pipelines");
        let total = sent(&s, &format!("{kind}: the list and the column at once"));
        // GitLab: the list, its fork's project, the pipelines; GitHub: the list, its checks, the other commits'.
        assert!(total <= 3, "{kind}: {total}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn two_tabs_at_once_ask_once() {
    for (kind, once) in [("gitlab", 1), ("github", 1), ("forgejo", 10)] {
        let s = opened(kind).await;
        let rows = shas(0..10);
        s.h.forge.set_delay_ms(20);
        let (a, b) = tokio::join!(ask_now(&s, &rows, "due"), ask_now(&s, &rows, "due"));
        assert_eq!((known(&a), known(&b)), (10, 10), "{kind}");
        assert!(s.h.forge.peak_in_flight() <= 2, "{kind}: the account's other requests have room");
        assert_eq!(sent(&s, &format!("{kind}: two tabs, 10 rows")), once, "{kind}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_spent_budget_or_a_refusal_stops_the_asks() {
    let reset = 4_102_444_000;
    for kind in FORGES {
        // The last of the budget: that answer is good, and says until when the next waits.
        let s = opened(kind).await;
        s.h.forge.set_rate(0, reset);
        let a = ask(&s, &shas(0..1), "due").await;
        sent(&s, &format!("{kind}: the budget's last"));
        if kind != "forgejo" {
            assert!(a["rateLimit"]["limitedUntil"].as_i64().is_some(), "{kind}: {a}");
            ask(&s, &shas(1..30), "due").await;
            ask(&s, &shas(1..30), "running").await;
            assert_eq!(sent(&s, &format!("{kind}: no budget left")), 0, "{kind}");
        }
        // The forge fails: what's known stays, and the next asks wait.
        let s = opened(kind).await;
        ask(&s, &shas(0..10), "due").await;
        s.h.forge.clear_requests();
        let (method, path) = match kind {
            "gitlab" => ("POST", "/api/graphql".to_string()),
            "github" => ("POST", "/graphql".to_string()),
            _ => ("GET", format!("/api/v1/repos/team/gadget/commits/{}/status", sha(150))),
        };
        s.h.forge.script(Scripted {
            forge: kind.into(),
            method: method.into(),
            path,
            status: 429,
            headers: vec![("Retry-After".into(), "600".into())],
            body: json!({"message": "slow down"}),
            times: 100,
        });
        let mut rows = shas(150..180);
        rows.extend(shas(0..10));
        let a = ask(&s, &rows, "due").await;
        assert!(a["error"].is_string(), "{kind}: {a}");
        assert!(known(&a) >= 10, "{kind}: what was read stays");
        assert!(sent(&s, &format!("{kind}: refused")) <= 2, "{kind}");
        for _ in 0..3 {
            ask(&s, &rows, "due").await;
        }
        assert_eq!(sent(&s, &format!("{kind}: three asks after a refusal")), 0, "{kind}");
    }
}

/// Without a pipeline yet: a push's follow-up polls ask again, the ticks don't.
#[tokio::test(flavor = "multi_thread")]
async fn a_pushed_commits_pipeline_shows_once_it_starts() {
    for kind in FORGES {
        let s = opened(kind).await;
        let tip = vec!["9".repeat(40)];
        let a = ask(&s, &tip, "due").await;
        assert_eq!(known(&a), 0, "{kind}");
        sent(&s, &format!("{kind}: a tip without a pipeline"));
        ask(&s, &tip, "due").await;
        ask(&s, &tip, "running").await;
        assert_eq!(sent(&s, &format!("{kind}: remembered")), 0, "{kind}");
        let mut seed = s.h.forge.current_seed();
        seed.gitlab.pipelines.push(FakePipeline {
            id: 9999,
            project: "group/project".into(),
            sha: tip[0].clone(),
            status: "created".into(),
            source: "push".into(),
            updated_at: "2026-12-01T10:00:00Z".into(),
            ..Default::default()
        });
        seed.github.commits.push(FakeCommit {
            repo: "octo-org/widget".into(),
            sha: tip[0].clone(),
            checks: vec![FakeCheck { name: "build".into(), status: "queued".into(), conclusion: None }],
        });
        seed.forgejo.statuses.insert(tip[0].clone(), "pending".into());
        s.h.forge.seed(seed);
        let a = ask(&s, &tip, "pushed").await;
        assert_eq!(a["pipelines"][&tip[0]]["status"], "pending", "{kind}");
        assert_eq!(sent(&s, &format!("{kind}: a push's follow-up")), 1, "{kind}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_commit_with_several_pipelines_shows_the_last_one_made() {
    let s = opened("gitlab").await;
    let mut seed = s.h.forge.current_seed();
    let one = |id: u64, source: &str, status: &str, at: &str| FakePipeline {
        id,
        project: "group/project".into(),
        sha: "f".repeat(40),
        ref_name: "main".into(),
        status: status.into(),
        source: source.into(),
        name: (source == "merge_request_event").then(|| "Checks".into()),
        updated_at: at.into(),
    };
    seed.gitlab.pipelines.extend([
        // The branch's, retried since; the MR's, made after it; a policy's scan; a fork's.
        one(20_001, "push", "failed", "2026-12-03T10:00:00Z"),
        one(20_002, "merge_request_event", "success", "2026-12-02T10:00:00Z"),
        one(20_003, "security_orchestration_policy", "running", "2026-12-04T10:00:00Z"),
        FakePipeline { project: "alice/project".into(), ..one(20_004, "push", "canceled", "2026-12-05T10:00:00Z") },
    ]);
    s.h.forge.seed(seed);
    let a = ask(&s, &["f".repeat(40)], "due").await;
    let p = &a["pipelines"]["f".repeat(40)];
    assert_eq!(
        (&p["status"], &p["name"], &p["source"]),
        (&json!("success"), &json!("Checks"), &json!("merge request"))
    );
    assert!(p["webUrl"].as_str().unwrap().ends_with("/-/pipelines/20002"), "{p}");
    assert_eq!(p["at"], 1_796_205_600);

    // GitHub: a commit's checks are one pipeline, the worst of them, whoever started each.
    let s = opened("github").await;
    set_status(&s, "github", 0, "failed");
    let a = ask(&s, &shas(0..1), "due").await;
    let p = &a["pipelines"][sha(0)];
    assert_eq!((&p["status"], &p["checks"]), (&json!("failed"), &json!({"passed": 1, "total": 2})));
    assert!(p["webUrl"].as_str().unwrap().ends_with(&format!("/octo-org/widget/commit/{}", sha(0))), "{p}");
}

/// The commits past GitLab's recent pipelines: 25 to a GraphQL query; without it, a few requests at a time.
#[tokio::test(flavor = "multi_thread")]
async fn an_older_gitlab_commit_is_asked_by_itself_a_few_at_a_time() {
    let s = opened("gitlab").await;
    let rows = shas(150..190);
    let a = ask(&s, &rows, "due").await;
    assert_eq!(known(&a), 40);
    assert!(a["pipelines"][sha(150)]["webUrl"].as_str().unwrap().ends_with("/-/pipelines/8850"), "{a}");
    assert_eq!(sent(&s, "gitlab: 40 older rows"), 3, "the recent ones, and two queries");
    let s = opened("gitlab").await;
    let mut seed = s.h.forge.current_seed();
    seed.gitlab.old_graphql = true;
    s.h.forge.seed(seed);
    let a = ask(&s, &rows, "due").await;
    assert_eq!(known(&a), 5);
    assert_eq!(sent(&s, "gitlab without GraphQL: 40 older rows"), 1 + 1 + 5);
    let a = ask(&s, &rows, "due").await;
    assert_eq!(known(&a), 10);
    assert_eq!(sent(&s, "gitlab without GraphQL: again"), 1 + 5);
}

/// A remote repository's commit ids are its agent's word: only whole hex ids go to the forge, each once.
#[tokio::test(flavor = "multi_thread")]
async fn what_isnt_a_commit_id_is_never_sent() {
    let s = opened("github").await;
    let bad = vec!["main".into(), "\") { x }".into(), "c1".into(), "g".repeat(40), format!("{}?x=", "a".repeat(37))];
    let a = ask(&s, &bad, "due").await;
    assert_eq!((known(&a), sent(&s, "github: no commit ids")), (0, 0));
    let twice = vec![sha(0), sha(0).to_uppercase()];
    assert_eq!(known(&ask(&s, &twice, "due").await), 1);
    assert_eq!(sent(&s, "github: one commit twice"), 1);
}
