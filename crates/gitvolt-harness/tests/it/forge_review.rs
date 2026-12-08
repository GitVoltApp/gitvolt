//! Inline review comments through the harness's `Api`: real providers, the fake forges. Drafts go
//! in on lines of the MR's diff, publish with the review, and Comment now posts at once.

use gitvolt_core::api::{Api, Request};
use gitvolt_core::error::GbError;
use gitvolt_core::testing::TestRepo;
use gitvolt_harness::Harness;
use gitvolt_harness::fake_forge::*;
use serde_json::{Value, json};

const BASE: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

async fn call(api: &Api, v: Value) -> Result<Value, GbError> {
    let req: Request = serde_json::from_value(v).unwrap();
    Box::pin(api.dispatch(req)).await
}

async fn open_on(h: &Harness, host: &str, kind: &str, token: &str, url: &str) -> (u64, TestRepo) {
    call(&h.api, json!({"method": "addForgeAccount", "params": {"host": host, "kind": kind, "token": token}}))
        .await
        .unwrap();
    let r = TestRepo::new();
    r.commit("a");
    r.git(&["remote", "add", "origin", url]);
    let id = call(&h.api, json!({"method": "openRepo", "params": {"path": r.path()}})).await.unwrap()["id"]
        .as_u64()
        .unwrap();
    (id, r)
}

/// A method on MR/PR `number` of repo `id`, with more params.
async fn on(h: &Harness, method: &str, id: u64, number: u64, more: Value) -> Result<Value, GbError> {
    let mut params = json!({"repo": id, "number": number});
    params.as_object_mut().unwrap().extend(more.as_object().cloned().unwrap_or_default());
    call(&h.api, json!({"method": method, "params": params})).await
}

/// A comment on README.md's line `end`, from `start` for a range, against `refs`.
fn comment(refs: &Value, start: Value, end: Value, body: &str) -> Value {
    json!({"comment": {"anchor": {"path": "README.md", "oldPath": "README.md", "start": start, "end": end}, "body": body, "refs": refs}})
}

fn bodies(threads: &Value) -> Vec<String> {
    threads["value"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|d| d["notes"].as_array().unwrap())
        .filter_map(|n| n["body"].as_str().map(str::to_string))
        .collect()
}

/// GitLab says `version` (and drops draft positions when `drop`); MR 12 has its diff refs.
fn gitlab_seed(h: &Harness, version: &str, drop: bool) {
    let mut seed = h.forge.current_seed();
    seed.gitlab.version = version.into();
    seed.gitlab.drafts_drop_position = drop;
    seed.gitlab.merge_requests.iter_mut().find(|m| m.iid == 12).unwrap().base_sha = BASE.into();
    h.forge.seed(seed);
}

#[tokio::test(flavor = "multi_thread")]
async fn gitlab_drafts_go_in_on_their_lines_and_publish_with_the_approval() {
    let h = Harness::for_tests().await;
    gitlab_seed(&h, "18.9.1-ee", false);
    let (id, _repo) =
        open_on(&h, GITLAB_HOST, "gitlab", GITLAB_TOKEN, "https://gitlab.example.com/group/project.git").await;
    let diff = on(&h, "forgeReviewDiff", id, 12, json!({})).await.unwrap();
    assert_eq!(diff["refs"], json!({"baseSha": BASE, "startSha": BASE, "headSha": format!("{:0>40}", 12)}));
    let lines = diff["files"][0]["lines"].clone();
    assert_eq!(
        lines,
        json!([{"kind": "context", "oldLine": 1, "newLine": 1}, {"kind": "added", "oldLine": 2, "newLine": 2}])
    );
    let refs = diff["refs"].clone();
    let state = on(&h, "forgeReviewDrafts", id, 12, json!({})).await.unwrap();
    assert_eq!(
        (state["drafts"].clone(), state["canDraft"].clone(), state["pendingReview"].clone()),
        (json!([]), json!(true), json!(null))
    );

    let draft = on(&h, "forgeAddDraft", id, 12, comment(&refs, lines[0].clone(), lines[1].clone(), "Both lines?"))
        .await
        .unwrap();
    assert_eq!((draft["position"]["line"].clone(), draft["position"]["startLine"].clone()), (json!(2), json!(1)));
    let edited =
        on(&h, "forgeEditDraft", id, 12, json!({"id": draft["id"], "body": "Both lines, really?"})).await.unwrap();
    assert_eq!(
        (edited["body"].clone(), edited["position"].clone()),
        (json!("Both lines, really?"), Value::Null),
        "no position: the caller keeps its own"
    );
    // A line outside the diff: GitLab's refusal, said as one.
    let far = json!({"kind": "added", "oldLine": 2, "newLine": 9});
    let e = on(&h, "forgeAddDraft", id, 12, comment(&refs, Value::Null, far, "Here?")).await.unwrap_err();
    assert!(e.message.starts_with("GitLab won't take a comment on that line"), "{}", e.message);
    // Not on the timeline until it's published.
    assert!(
        !bodies(&on(&h, "forgeMrDiscussions", id, 12, json!({})).await.unwrap())
            .iter()
            .any(|b| b.starts_with("Both lines"))
    );

    let out = on(&h, "forgeSubmitReview", id, 12, json!({"review": {"event": "approve", "body": ""}})).await.unwrap();
    assert_eq!(
        out,
        json!({"published": 1, "eventError": null, "bodyPosted": false, "eventSent": true, "fallback": false})
    );
    let threads = on(&h, "forgeMrDiscussions", id, 12, json!({})).await.unwrap();
    let t =
        threads["value"].as_array().unwrap().iter().find(|d| d["notes"][0]["body"] == "Both lines, really?").unwrap();
    assert_eq!(
        (
            t["notes"][0]["position"]["line"].clone(),
            t["notes"][0]["position"]["startLine"].clone(),
            t["resolvable"].clone()
        ),
        (json!(2), json!(1), json!(true))
    );
    assert_eq!(on(&h, "forgeReviewDrafts", id, 12, json!({})).await.unwrap()["drafts"], json!([]));
    assert!(
        h.forge
            .current_seed()
            .gitlab
            .merge_requests
            .iter()
            .find(|m| m.iid == 12)
            .unwrap()
            .approved_by
            .contains(&"ada".to_string())
    );

    // Comment now: a thread at once.
    let now = on(&h, "forgeCommentNow", id, 12, comment(&refs, Value::Null, lines[1].clone(), "Typo?")).await.unwrap();
    assert_eq!(
        (now["notes"][0]["position"]["line"].clone(), now["notes"][0]["position"]["headSha"].clone()),
        (json!(2), refs["headSha"].clone())
    );
    // Discard: every draft goes.
    on(&h, "forgeAddDraft", id, 12, comment(&refs, Value::Null, lines[0].clone(), "Scrap me")).await.unwrap();
    assert_eq!(on(&h, "forgeDiscardReview", id, 12, json!({})).await.unwrap(), json!(1));
    assert_eq!(on(&h, "forgeReviewDrafts", id, 12, json!({})).await.unwrap()["drafts"], json!([]));
    assert!(!serde_json::to_string(&h.forge.requests()).unwrap().contains(GITLAB_TOKEN));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_older_gitlab_keeps_no_drafts_and_says_to_comment_now() {
    let old = gitvolt_core::forge::review::OLD_GITLAB_DRAFTS;
    let h = Harness::for_tests().await;
    gitlab_seed(&h, "16.2.4", false);
    let (id, _repo) =
        open_on(&h, GITLAB_HOST, "gitlab", GITLAB_TOKEN, "https://gitlab.example.com/group/project.git").await;
    let refs = on(&h, "forgeReviewDiff", id, 12, json!({})).await.unwrap()["refs"].clone();
    assert_eq!(on(&h, "forgeReviewDrafts", id, 12, json!({})).await.unwrap()["canDraft"], json!(false));
    let line = json!({"kind": "added", "oldLine": 2, "newLine": 2});
    assert_eq!(
        on(&h, "forgeAddDraft", id, 12, comment(&refs, Value::Null, line.clone(), "Why?")).await.unwrap_err().message,
        old
    );
    on(&h, "forgeCommentNow", id, 12, comment(&refs, Value::Null, line.clone(), "Why?")).await.unwrap();

    // One that says it's newer but drops the position: the general draft it kept is taken back.
    let h = Harness::for_tests().await;
    gitlab_seed(&h, "18.9.1-ee", true);
    let (id, _repo) =
        open_on(&h, GITLAB_HOST, "gitlab", GITLAB_TOKEN, "https://gitlab.example.com/group/project.git").await;
    assert_eq!(
        on(&h, "forgeAddDraft", id, 12, comment(&refs, Value::Null, line, "Why?")).await.unwrap_err().message,
        old
    );
    assert_eq!(on(&h, "forgeReviewDrafts", id, 12, json!({})).await.unwrap()["drafts"], json!([]));
}

#[tokio::test(flavor = "multi_thread")]
async fn github_drafts_make_one_pending_review_that_submits_with_its_event() {
    let h = Harness::for_tests().await;
    let mut seed = h.forge.current_seed();
    let pr = seed.github.pulls.iter_mut().find(|p| p.number == 3).unwrap();
    pr.base_sha = BASE.into();
    // Someone else's pending review: private to them.
    pr.reviews.push(github_pulls::FakeReview {
        id: 900,
        user: "hubot".into(),
        state: "PENDING".into(),
        ..Default::default()
    });
    pr.review_comments.push(github_pulls::FakeReviewComment {
        id: 901,
        user: "hubot".into(),
        body: "Hubot's draft".into(),
        path: "README.md".into(),
        line: Some(2),
        side: "RIGHT".into(),
        review: Some(900),
        ..Default::default()
    });
    h.forge.seed(seed);
    let (id, _repo) = open_on(&h, GITHUB_HOST, "github", GITHUB_TOKEN, "https://github.com/octo-org/widget.git").await;
    let diff = on(&h, "forgeReviewDiff", id, 3, json!({})).await.unwrap();
    assert_eq!(diff["refs"]["headSha"], json!(format!("{:0>40}", 3)));
    let lines = diff["files"][0]["lines"].clone();
    assert_eq!(
        lines,
        json!([{"kind": "context", "oldLine": 1, "newLine": 1}, {"kind": "added", "oldLine": 2, "newLine": 2}])
    );
    let refs = diff["refs"].clone();

    // A first draft off the diff: the pending review started for it is taken back, so Comment
    // now still works.
    let far = json!({"kind": "added", "oldLine": 2, "newLine": 9});
    assert!(
        on(&h, "forgeAddDraft", id, 3, comment(&refs, Value::Null, far.clone(), "Here?"))
            .await
            .unwrap_err()
            .message
            .contains("must be part of the diff")
    );
    assert_eq!(on(&h, "forgeReviewDrafts", id, 3, json!({})).await.unwrap()["pendingReview"], json!(null));
    on(&h, "forgeCommentNow", id, 3, comment(&refs, Value::Null, lines[1].clone(), "Right away")).await.unwrap();

    let first = on(&h, "forgeAddDraft", id, 3, comment(&refs, lines[0].clone(), lines[1].clone(), "Both lines?"))
        .await
        .unwrap();
    on(&h, "forgeAddDraft", id, 3, comment(&refs, Value::Null, lines[0].clone(), "Scrap me")).await.unwrap();
    let state = on(&h, "forgeReviewDrafts", id, 3, json!({})).await.unwrap();
    assert!(state["pendingReview"].as_str().is_some_and(|r| r.starts_with("PRR_")), "{state}");
    assert_eq!(state["drafts"].as_array().unwrap().len(), 2, "one pending review holds both");
    assert_eq!(
        (state["drafts"][0]["position"]["line"].clone(), state["drafts"][0]["position"]["startLine"].clone()),
        (json!(2), json!(1))
    );
    // Pending comments aren't threads yet, the user's own or anyone else's.
    let threads = bodies(&on(&h, "forgeMrDiscussions", id, 3, json!({})).await.unwrap());
    assert!(!threads.iter().any(|b| b == "Both lines?" || b == "Hubot's draft"), "{threads:?}");
    // GitHub won't take a single comment while the review is pending: said plainly.
    let e = on(&h, "forgeCommentNow", id, 3, comment(&refs, Value::Null, lines[1].clone(), "Now?")).await.unwrap_err();
    assert_eq!(e.message, gitvolt_forge::github::SINGLE_WHILE_PENDING);
    // A line outside the diff: GitHub's refusal, and the review that was pending stays.
    assert!(
        on(&h, "forgeAddDraft", id, 3, comment(&refs, Value::Null, far, "Here?"))
            .await
            .unwrap_err()
            .message
            .contains("must be part of the diff")
    );
    assert_eq!(on(&h, "forgeReviewDrafts", id, 3, json!({})).await.unwrap()["drafts"].as_array().unwrap().len(), 2);

    on(&h, "forgeEditDraft", id, 3, json!({"id": first["id"], "body": "Both lines, really?"})).await.unwrap();
    let second = state["drafts"][1]["id"].clone();
    on(&h, "forgeDeleteDraft", id, 3, json!({"id": second})).await.unwrap();
    let out =
        on(&h, "forgeSubmitReview", id, 3, json!({"review": {"event": "requestChanges", "body": "Please split it."}}))
            .await
            .unwrap();
    assert_eq!(
        out,
        json!({"published": 1, "eventError": null, "bodyPosted": true, "eventSent": true, "fallback": false})
    );
    let threads = on(&h, "forgeMrDiscussions", id, 3, json!({})).await.unwrap();
    assert!(bodies(&threads).iter().any(|b| b == "Both lines, really?"), "{threads}");
    let pr = h.forge.current_seed().github.pulls.into_iter().find(|p| p.number == 3).unwrap();
    assert!(
        pr.reviews
            .iter()
            .any(|r| r.user == "octocat" && r.state == "CHANGES_REQUESTED" && r.body == "Please split it.")
    );
    assert_eq!(on(&h, "forgeReviewDrafts", id, 3, json!({})).await.unwrap()["pendingReview"], json!(null));

    // With no review pending, Comment now posts at once.
    let now = on(&h, "forgeCommentNow", id, 3, comment(&refs, Value::Null, lines[1].clone(), "Typo?")).await.unwrap();
    assert_eq!(now["notes"][0]["position"]["line"], json!(2));
    // Discard: the pending review and its comments go.
    on(&h, "forgeAddDraft", id, 3, comment(&refs, Value::Null, lines[1].clone(), "Scrap me too")).await.unwrap();
    assert_eq!(on(&h, "forgeDiscardReview", id, 3, json!({})).await.unwrap(), json!(1));
    let pr = h.forge.current_seed().github.pulls.into_iter().find(|p| p.number == 3).unwrap();
    assert!(
        !pr.reviews.iter().any(|r| r.state == "PENDING" && r.user == "octocat")
            && !pr.review_comments.iter().any(|c| c.body == "Scrap me too")
    );
    assert!(pr.review_comments.iter().any(|c| c.body == "Hubot's draft"), "someone else's pending review stays");
    assert!(!serde_json::to_string(&h.forge.requests()).unwrap().contains(GITHUB_TOKEN));
}

// --- files the forge sent no diff for ---
/// Base and head commits on `r`: the head changes `big.json` in two places, renames `notes.txt`
/// to `notes.md` with a change, and changes the binary `logo.bin`.
fn large_files(r: &TestRepo) -> (String, String) {
    let big = |changed: bool| -> String {
        (1..=40)
            .map(
                |n| if changed && (n == 2 || n == 30) { format!("line {n}, changed\n") } else { format!("line {n}\n") },
            )
            .collect()
    };
    let commit = |msg: &str, paths: &[&str]| {
        r.git(&[&["add", "--"], paths].concat());
        r.git(&["commit", "-q", "-m", msg]);
        r.git(&["rev-parse", "HEAD"])
    };
    r.write("big.json", &big(false));
    r.write("notes.txt", "one\ntwo\nthree\nfour\nfive\nsix\n");
    r.write_bytes("logo.bin", &[0, 1, 2, 0, 3]);
    let base = commit("Base", &["big.json", "notes.txt", "logo.bin"]);
    r.write("big.json", &big(true));
    r.git(&["mv", "notes.txt", "notes.md"]);
    r.write("notes.md", "one\ntwo\nthree\nfour\nfive\nsix\nseven\n");
    r.write_bytes("logo.bin", &[0, 1, 2, 0, 4]);
    (base, commit("Head", &["big.json", "notes.md", "logo.bin"]))
}

/// What the forge works out for `paths` between `base` and `head`: the diff from its first `@@`.
fn forge_diff(r: &TestRepo, base: &str, head: &str, paths: &[&str]) -> String {
    let mut args = vec!["diff", "-M", base, head, "--"];
    args.extend(paths);
    let d = r.git(&args);
    d.find("\n@@").map(|i| format!("{}\n", &d[i + 1..])).unwrap_or_default()
}

fn lines_of(diff: &str) -> Value {
    serde_json::to_value(gitvolt_core::forge::review::commentable_lines(diff)).unwrap()
}

fn file<'a>(diff: &'a Value, path: &str) -> &'a Value {
    diff["files"].as_array().unwrap().iter().find(|f| f["path"] == path).unwrap()
}

fn anchor(path: &str, old_path: &str, end: &Value) -> Value {
    json!({"path": path, "oldPath": old_path, "start": null, "end": end})
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pr_file_without_a_patch_takes_comments_on_the_lines_worked_out_here() {
    let h = Harness::for_tests().await;
    let (id, r) = open_on(&h, GITHUB_HOST, "github", GITHUB_TOKEN, "https://github.com/octo-org/widget.git").await;
    let (base, head) = large_files(&r);
    let (big, notes) =
        (forge_diff(&r, &base, &head, &["big.json"]), forge_diff(&r, &base, &head, &["notes.txt", "notes.md"]));
    let mut seed = h.forge.current_seed();
    let pr = seed.github.pulls.iter_mut().find(|p| p.number == 3).unwrap();
    (pr.base_sha, pr.head_sha) = (base.clone(), head.clone());
    let withheld = |name: &str, previous: Option<&str>, patch: &str| github_pulls::FakePrFile {
        filename: name.into(),
        previous_filename: previous.map(str::to_string),
        patch: Some(patch.into()),
        withheld: true,
    };
    pr.files = vec![
        withheld("big.json", None, &big),
        withheld("notes.md", Some("notes.txt"), &notes),
        withheld("logo.bin", None, ""),
    ];
    h.forge.seed(seed);

    let diff = on(&h, "forgeReviewDiff", id, 3, json!({})).await.unwrap();
    // The lines GitHub's own diff has, both hunks of it, and a rename's as GitHub paired it.
    let lines = file(&diff, "big.json")["lines"].clone();
    assert_eq!(lines, lines_of(&big));
    assert_eq!(lines.as_array().unwrap().iter().filter(|l| l["kind"] == "removed").count(), 2, "{lines}");
    assert_eq!(file(&diff, "notes.md")["lines"], lines_of(&notes));
    assert_eq!(
        (file(&diff, "big.json")["unsent"].clone(), file(&diff, "big.json")["tooLarge"].clone()),
        (json!(false), json!(false))
    );
    // A binary one has no line to comment: the note stays.
    assert_eq!(
        (file(&diff, "logo.bin")["tooLarge"].clone(), file(&diff, "logo.bin")["lines"].clone()),
        (json!(true), json!([]))
    );

    // A removed line of the second hunk goes in on its old side.
    let removed = lines.as_array().unwrap().iter().rfind(|l| l["kind"] == "removed").unwrap().clone();
    let refs = diff["refs"].clone();
    let c =
        json!({"comment": {"anchor": anchor("big.json", "big.json", &removed), "body": "Why this one?", "refs": refs}});
    on(&h, "forgeCommentNow", id, 3, c).await.unwrap();
    let added =
        file(&diff, "notes.md")["lines"].as_array().unwrap().iter().find(|l| l["kind"] == "added").unwrap().clone();
    let c = json!({"comment": {"anchor": anchor("notes.md", "notes.txt", &added), "body": "Seven?", "refs": refs}});
    on(&h, "forgeCommentNow", id, 3, c).await.unwrap();
    let pr = h.forge.current_seed().github.pulls.into_iter().find(|p| p.number == 3).unwrap();
    let sent = |body: &str| {
        pr.review_comments.iter().find(|c| c.body == body).map(|c| (c.path.clone(), c.line, c.side.clone()))
    };
    assert_eq!(sent("Why this one?"), Some(("big.json".into(), Some(30), "LEFT".into())));
    assert_eq!(sent("Seven?"), Some(("notes.md".into(), Some(7), "RIGHT".into())));

    // Its base isn't in the repository: nothing to work the lines out from, and it says so.
    let mut seed = h.forge.current_seed();
    seed.github.pulls.iter_mut().find(|p| p.number == 3).unwrap().base_sha = BASE.into();
    h.forge.seed(seed);
    call(&h.api, json!({"method": "forgeRefresh", "params": {"repo": id}})).await.unwrap();
    let diff = on(&h, "forgeReviewDiff", id, 3, json!({})).await.unwrap();
    assert_eq!(
        (file(&diff, "big.json")["unsent"].clone(), file(&diff, "big.json")["lines"].clone()),
        (json!(true), json!([]))
    );
    assert!(!serde_json::to_string(&h.forge.requests()).unwrap().contains(GITHUB_TOKEN));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_collapsed_gitlab_file_takes_comments_and_a_too_large_one_keeps_its_note() {
    let h = Harness::for_tests().await;
    gitlab_seed(&h, "18.9.1-ee", false);
    let (id, r) =
        open_on(&h, GITLAB_HOST, "gitlab", GITLAB_TOKEN, "https://gitlab.example.com/group/project.git").await;
    let (base, head) = large_files(&r);
    let big = forge_diff(&r, &base, &head, &["big.json"]);
    let mut seed = h.forge.current_seed();
    let mr = seed.gitlab.merge_requests.iter_mut().find(|m| m.iid == 12).unwrap();
    (mr.base_sha, mr.head_sha) = (base.clone(), head.clone());
    let diff = |path: &str, text: &str, collapsed: bool, too_large: bool| gitlab_mrs::FakeDiff {
        old_path: path.into(),
        new_path: path.into(),
        diff: text.into(),
        collapsed,
        too_large,
    };
    mr.diffs = vec![
        diff("big.json", &big, true, false),
        diff("logo.bin", "", true, false),
        diff("notes.md", &forge_diff(&r, &base, &head, &["notes.md"]), false, true),
    ];
    h.forge.seed(seed);

    let got = on(&h, "forgeReviewDiff", id, 12, json!({})).await.unwrap();
    let lines = file(&got, "big.json")["lines"].clone();
    assert_eq!(lines, lines_of(&big));
    assert_eq!(file(&got, "logo.bin")["tooLarge"], json!(true), "binary: no line to comment");
    assert_eq!(
        (file(&got, "notes.md")["tooLarge"].clone(), file(&got, "notes.md")["lines"].clone()),
        (json!(true), json!([]))
    );

    // An unchanged line of the second hunk: both its numbers, as GitLab wants them.
    let context = lines.as_array().unwrap().iter().rfind(|l| l["kind"] == "context").unwrap().clone();
    let refs = got["refs"].clone();
    let c = json!({"comment": {"anchor": anchor("big.json", "big.json", &context), "body": "And here?", "refs": refs}});
    let t = on(&h, "forgeCommentNow", id, 12, c).await.unwrap();
    let at = &t["notes"][0]["position"];
    assert_eq!((at["line"].clone(), at["oldLine"].clone()), (context["newLine"].clone(), context["oldLine"].clone()));
    // GitLab takes none on a file too large to retrieve.
    let any = json!({"kind": "added", "oldLine": 7, "newLine": 7});
    let c = json!({"comment": {"anchor": anchor("notes.md", "notes.md", &any), "body": "Here?", "refs": refs}});
    assert!(
        on(&h, "forgeCommentNow", id, 12, c)
            .await
            .unwrap_err()
            .message
            .starts_with("GitLab won't take a comment on that line")
    );
    assert!(!serde_json::to_string(&h.forge.requests()).unwrap().contains(GITLAB_TOKEN));
}
// --- end files the forge sent no diff for ---

// --- commentable lines worked out here ---
/// The diff a forge works out, git's defaults (renames found): `git diff -M`, from its first `@@`,
/// as GitLab's `/diffs` and GitHub's `patch` send it. Untrimmed: a blank context line ends some.
fn forge_patch(r: &TestRepo, base: &str, head: &str, paths: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .current_dir(r.path())
        .args(["diff", "-M", base, head, "--"])
        .args(paths)
        .envs(gitvolt_core::testing::isolated_git_env())
        .output()
        .unwrap();
    let d = String::from_utf8(out.stdout).unwrap();
    d.find("\n@@").map(|i| d[i + 1..].to_string()).unwrap_or_default()
}

/// An MR's files as the parity test has them: (path, old path, the forge's diff, collapsed).
type MrFiles = Vec<(&'static str, &'static str, String, bool)>;

/// A branch off a base with every kind of change a review meets, and the target moved on since (the
/// MR's diff is from the merge base): `(target tip, merge base, head, files)`. `big.json` is one the
/// forges send without its diff; `logo.bin` is binary.
fn every_kind_of_change(r: &TestRepo) -> (String, String, String, MrFiles) {
    let numbered = |n: usize, edits: &[usize]| -> String {
        (1..=n)
            .map(
                |i| if edits.contains(&i) { format!("  \"key{i}\": {i}0,\n") } else { format!("  \"key{i}\": {i},\n") },
            )
            .collect()
    };
    let lines = |n: usize, edit: usize| -> String {
        (1..=n)
            .map(|i| if i == edit { format!("fn edited_{i}() {{}}\n") } else { format!("fn f{i}() {{}}\n") })
            .collect()
    };
    r.write("plain.txt", &lines(30, 0));
    r.write("gone.txt", "bye\nfor\nnow\n");
    r.write("old-name.rs", &lines(20, 0));
    r.write("spaces.txt", "a\n  b\n\nc\nd\n");
    r.write("crlf.txt", "one\r\ntwo\r\nthree\r\n");
    r.write("no-eol.txt", "first\nlast");
    r.write("big.json", &numbered(3000, &[]));
    r.write_bytes("logo.bin", &[0, 1, 2, 0, 3]);
    r.git(&["add", "-A"]);
    r.git(&["commit", "-q", "-m", "Base"]);
    let base = r.git(&["rev-parse", "HEAD"]);
    r.git(&["switch", "-q", "-c", "feature"]);
    r.write("plain.txt", &lines(30, 3).replace("fn f25() {}", "fn twenty_five() {}"));
    r.write("added.txt", "hello\nworld\n");
    r.git(&["rm", "-q", "gone.txt"]);
    r.git(&["mv", "old-name.rs", "new-name.rs"]);
    r.write("new-name.rs", &lines(20, 10));
    r.write("spaces.txt", "a\n    b\n\nc \nd\n");
    r.write("crlf.txt", "one\r\n2\r\nthree\r\n");
    r.write("no-eol.txt", "first\nlast, edited");
    r.write("big.json", &numbered(3000, &[10, 1500, 2990]));
    r.write_bytes("logo.bin", &[0, 1, 2, 0, 4]);
    r.git(&["add", "-A"]);
    r.git(&["commit", "-q", "-m", "Head"]);
    let head = r.git(&["rev-parse", "HEAD"]);
    r.git(&["switch", "-q", "-"]);
    r.write("target-only.txt", "the target moved on\n");
    r.git(&["add", "-A"]);
    r.git(&["commit", "-q", "-m", "Target"]);
    let target = r.git(&["rev-parse", "HEAD"]);
    let d = |paths: &[&str]| forge_patch(r, &base, &head, paths);
    let files = vec![
        ("added.txt", "added.txt", d(&["added.txt"]), false),
        ("big.json", "big.json", d(&["big.json"]), true),
        ("crlf.txt", "crlf.txt", d(&["crlf.txt"]), false),
        ("gone.txt", "gone.txt", d(&["gone.txt"]), false),
        ("logo.bin", "logo.bin", String::new(), false),
        ("new-name.rs", "old-name.rs", d(&["old-name.rs", "new-name.rs"]), false),
        ("no-eol.txt", "no-eol.txt", d(&["no-eol.txt"]), false),
        ("plain.txt", "plain.txt", d(&["plain.txt"]), false),
        ("spaces.txt", "spaces.txt", d(&["spaces.txt"]), false),
    ];
    (target, base, head, files)
}

/// Puts `files` on GitHub's PR 3 (`/files`: a collapsed one without its patch, a binary one with none).
fn seed_github(h: &Harness, target: &str, head: &str, files: &MrFiles) {
    let mut seed = h.forge.current_seed();
    let pr = seed.github.pulls.iter_mut().find(|p| p.number == 3).unwrap();
    (pr.base_sha, pr.head_sha) = (target.into(), head.into());
    pr.files = files
        .iter()
        .map(|(path, old, diff, collapsed)| github_pulls::FakePrFile {
            filename: path.to_string(),
            previous_filename: (path != old).then(|| old.to_string()),
            patch: (!diff.is_empty()).then(|| diff.clone()),
            withheld: *collapsed,
        })
        .collect();
    h.forge.seed(seed);
}

/// Puts `files` on GitLab's MR 12, its diff refs the merge base and the head.
fn seed_gitlab(h: &Harness, base: &str, head: &str, files: &MrFiles) {
    let mut seed = h.forge.current_seed();
    seed.gitlab.version = "18.9.1-ee".into();
    let mr = seed.gitlab.merge_requests.iter_mut().find(|m| m.iid == 12).unwrap();
    (mr.base_sha, mr.head_sha) = (base.into(), head.into());
    mr.diffs = files
        .iter()
        .map(|(path, old, diff, collapsed)| gitlab_mrs::FakeDiff {
            old_path: old.to_string(),
            new_path: path.to_string(),
            diff: diff.clone(),
            collapsed: *collapsed,
            too_large: false,
        })
        .collect();
    h.forge.seed(seed);
}

/// The review layer's requests to the forge's diff, since `clear_requests`.
fn diff_requests(h: &Harness) -> Vec<String> {
    h.forge
        .requests()
        .into_iter()
        .filter(|q| q.path.ends_with("/diffs") || q.path.ends_with("/files"))
        .map(|q| q.path)
        .collect()
}

/// `(path, old path, lines)` of each file a review diff has, by path.
fn by_path(diff: &Value) -> Vec<(String, String, Value)> {
    let mut out: Vec<_> = diff["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            (f["path"].as_str().unwrap().to_string(), f["oldPath"].as_str().unwrap().to_string(), f["lines"].clone())
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

#[tokio::test(flavor = "multi_thread")]
async fn the_lines_worked_out_here_are_the_forges_and_take_its_comments() {
    for (host, kind, token, url, number) in [
        (GITHUB_HOST, "github", GITHUB_TOKEN, "https://github.com/octo-org/widget.git", 3),
        (GITLAB_HOST, "gitlab", GITLAB_TOKEN, "https://gitlab.example.com/group/project.git", 12),
    ] {
        let h = Harness::for_tests().await;
        let (id, r) = open_on(&h, host, kind, token, url).await;
        let (target, base, head, files) = every_kind_of_change(&r);
        if kind == "github" {
            seed_github(&h, &target, &head, &files);
        } else {
            seed_gitlab(&h, &base, &head, &files);
        }
        let refs = on(&h, "forgeReviewDrafts", id, number, json!({})).await.unwrap()["refs"].clone();
        assert_eq!(refs["headSha"], json!(head), "{kind}");
        h.forge.clear_requests();
        let here = on(&h, "forgeReviewDiff", id, number, json!({"refs": refs})).await.unwrap();
        assert_eq!(diff_requests(&h), Vec::<String>::new(), "{kind}: the forge's diff isn't asked for");
        assert_eq!(here["refs"], refs, "{kind}");

        // Every file's lines, exactly as the forge's diff numbers them.
        let expected: Vec<(String, String, Value)> =
            files.iter().map(|(p, o, d, _)| (p.to_string(), o.to_string(), lines_of(d))).collect();
        assert_eq!(by_path(&here), expected, "{kind}");
        for f in here["files"].as_array().unwrap() {
            let binary = f["path"] == "logo.bin";
            assert_eq!((f["tooLarge"].clone(), f["unsent"].clone()), (json!(binary), json!(false)), "{kind}: {f}");
        }
        // The forge's own diff, asked for without the refs, says the same of each file it sent.
        let forge = on(&h, "forgeReviewDiff", id, number, json!({})).await.unwrap();
        assert_eq!(by_path(&forge), expected, "{kind}");

        // A comment on a line of each file, the last removed one if any (its old side), goes in where it was put.
        for (path, old, diff, _) in files.iter().filter(|f| !f.2.is_empty()) {
            let list = lines_of(diff);
            let list = list.as_array().unwrap();
            let line = list.iter().rfind(|l| l["kind"] == "removed").unwrap_or(list.last().unwrap()).clone();
            let body = format!("On {path}");
            let c = json!({"comment": {"anchor": anchor(path, old, &line), "body": body, "refs": refs}});
            let t = on(&h, "forgeCommentNow", id, number, c)
                .await
                .unwrap_or_else(|e| panic!("{kind} {path}: {}", e.message));
            let removed = line["kind"] == "removed";
            if kind == "github" {
                let pr = h.forge.current_seed().github.pulls.into_iter().find(|p| p.number == 3).unwrap();
                let c = pr.review_comments.iter().find(|c| c.body == body).unwrap();
                let n = if removed { &line["oldLine"] } else { &line["newLine"] };
                assert_eq!(
                    (json!(c.line), c.side.as_str()),
                    (n.clone(), if removed { "LEFT" } else { "RIGHT" }),
                    "{path}"
                );
            } else {
                let at = &t["notes"][0]["position"];
                let want = match line["kind"].as_str() {
                    Some("removed") => (Value::Null, line["oldLine"].clone()),
                    Some("added") => (line["newLine"].clone(), Value::Null),
                    _ => (line["newLine"].clone(), line["oldLine"].clone()),
                };
                assert_eq!((at["line"].clone(), at["oldLine"].clone()), want, "{path}: {t}");
            }
        }
        assert!(!serde_json::to_string(&h.forge.requests()).unwrap().contains(token));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn only_gitlab_knows_whether_it_keeps_a_large_files_diff() {
    for (host, kind, token, url, number) in [
        (GITHUB_HOST, "github", GITHUB_TOKEN, "https://github.com/octo-org/widget.git", 3),
        (GITLAB_HOST, "gitlab", GITLAB_TOKEN, "https://gitlab.example.com/group/project.git", 12),
    ] {
        let h = Harness::for_tests().await;
        let (id, r) = open_on(&h, host, kind, token, url).await;
        r.write("small.txt", "one\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-q", "-m", "Base"]);
        let base = r.git(&["rev-parse", "HEAD"]);
        // Some 240 KB of diff: past GitLab's default 200 KB, within what GitHub loads.
        let rows: String = (1..=6000).map(|n| format!("{{\"row\": {n}, \"value\": \"{n:0>20}\"}},\n")).collect();
        r.write("data.json", &rows);
        r.write("small.txt", "one\ntwo\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-q", "-m", "Head"]);
        let head = r.git(&["rev-parse", "HEAD"]);
        let files: MrFiles = vec![
            ("data.json", "data.json", String::new(), false),
            ("small.txt", "small.txt", forge_patch(&r, &base, &head, &["small.txt"]), false),
        ];
        if kind == "github" {
            seed_github(&h, &base, &head, &files);
        } else {
            seed_gitlab(&h, &base, &head, &files);
            let mut seed = h.forge.current_seed();
            let mr = seed.gitlab.merge_requests.iter_mut().find(|m| m.iid == 12).unwrap();
            mr.diffs[0].too_large = true;
            h.forge.seed(seed);
        }
        let refs = on(&h, "forgeReviewDrafts", id, number, json!({})).await.unwrap()["refs"].clone();
        h.forge.clear_requests();
        let diff = on(&h, "forgeReviewDiff", id, number, json!({"refs": refs})).await.unwrap();
        let data = file(&diff, "data.json");
        assert_eq!(file(&diff, "small.txt")["lines"].as_array().unwrap().len(), 2, "{kind}");
        if kind == "github" {
            assert_eq!(data["lines"].as_array().unwrap().len(), 6000);
            assert_eq!(diff_requests(&h), Vec::<String>::new());
        } else {
            // GitLab has no diff for it: no comment goes in, and the note says so.
            assert_eq!((data["tooLarge"].clone(), data["lines"].clone()), (json!(true), json!([])));
            let asked = diff_requests(&h);
            assert!(asked.len() == 1 && asked[0].ends_with("/merge_requests/12/diffs"), "{asked:?}");
        }
    }
}

/// The review layer with the forge's diff 2 s away: the file's own diff never waits for it, and
/// the commentable lines, worked out here, don't either.
#[tokio::test(flavor = "multi_thread")]
async fn a_slow_forge_diff_holds_up_neither_the_diff_nor_its_review_lines() {
    for (host, kind, token, url, number, endpoint) in [
        (GITHUB_HOST, "github", GITHUB_TOKEN, "https://github.com/octo-org/widget.git", 3, "/files"),
        (GITLAB_HOST, "gitlab", GITLAB_TOKEN, "https://gitlab.example.com/group/project.git", 12, "/diffs"),
    ] {
        let h = Harness::for_tests().await;
        let (id, r) = open_on(&h, host, kind, token, url).await;
        let (target, base, head, files) = every_kind_of_change(&r);
        if kind == "github" {
            seed_github(&h, &target, &head, &files);
        } else {
            seed_gitlab(&h, &base, &head, &files);
        }
        let refs = on(&h, "forgeReviewDrafts", id, number, json!({})).await.unwrap()["refs"].clone();
        h.forge.set_path_delay_ms(endpoint, 2000);
        let start = std::time::Instant::now();
        let review = async {
            let d = on(&h, "forgeReviewDiff", id, number, json!({"refs": refs})).await.unwrap();
            (d, start.elapsed())
        };
        let text = async {
            let spec = json!({"kind": "compare", "from": base, "to": head});
            let list = call(&h.api, json!({"method": "fileList", "params": {"repo": id, "spec": spec}})).await.unwrap();
            let f = list["files"].as_array().unwrap().iter().find(|f| f["path"] == "big.json").unwrap().clone();
            let p = json!({"repo": id, "path": "big.json", "old": f["old"], "new": f["new"], "force": false});
            let c = call(&h.api, json!({"method": "diffContents", "params": p})).await.unwrap();
            assert!(c["new"]["text"].as_str().unwrap().contains("\"key1500\": 15000"));
            start.elapsed()
        };
        let ((diff, review_at), text_at) = tokio::join!(review, text);
        // As before: the forge's diff, read without the refs.
        let start = std::time::Instant::now();
        let forge = on(&h, "forgeReviewDiff", id, number, json!({})).await.unwrap();
        let forge_at = start.elapsed();
        eprintln!(
            "{kind}: the diff's text in {text_at:?}, its review lines in {review_at:?} (from the forge's diff: {forge_at:?})"
        );
        assert_eq!(file(&diff, "big.json")["lines"], file(&forge, "big.json")["lines"], "{kind}");
        assert!(file(&diff, "big.json")["lines"].as_array().is_some_and(|l| !l.is_empty()), "{kind}");
        assert!(text_at < std::time::Duration::from_millis(1500), "{kind}: the text waited: {text_at:?}");
        assert!(review_at < std::time::Duration::from_millis(1500), "{kind}: the lines waited: {review_at:?}");
        assert!(
            forge_at >= std::time::Duration::from_millis(2000),
            "{kind}: the forge's diff wasn't slow: {forge_at:?}"
        );
    }
}
// --- end commentable lines worked out here ---
