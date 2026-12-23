//! The everyday operations in a SHA-1 repository and in a SHA-256 one: each test runs in both
//! (`TestRepo::both`). The whole suite runs in SHA-256 repositories too, by hand:
//! `GIT_DEFAULT_HASH=sha256 GITVOLT_FIXTURE_CACHE=0`.

use crate::api::Api;
use crate::error::GbErrorKind;
use crate::testing::{TestRepo, fixtures};
use crate::write::test_support::{api, call, journal_step, open, wt};
use serde_json::{Value, json};

/// Both repositories, each with an identity, an app on it and its handle.
struct Case {
    r: TestRepo,
    api: Api,
    id: u32,
    _data: tempfile::TempDir,
}

async fn cases(build: impl Fn(&TestRepo)) -> Vec<Case> {
    let mut out = Vec::new();
    for r in TestRepo::both() {
        build(&r);
        r.git(&["config", "user.name", "Ada Lovelace"]);
        r.git(&["config", "user.email", "ada@example.com"]);
        let data = tempfile::tempdir().unwrap();
        let api = api(data.path());
        let id = open(&api, &r).await;
        out.push(Case { r, api, id, _data: data });
    }
    assert_eq!(out.iter().map(|c| c.r.hash().len_in_hex()).collect::<Vec<_>>(), [40, 64]);
    out
}

impl Case {
    async fn ask(&self, method: &str, params: Value) -> Result<Value, crate::error::GbError> {
        let mut p = json!({ "repo": self.id });
        p.as_object_mut().unwrap().extend(params.as_object().unwrap().clone());
        call(&self.api, method, p).await
    }

    /// A request on the worktree.
    async fn wt(&self, method: &str, mut params: Value) -> Result<Value, crate::error::GbError> {
        params["worktree"] = wt(self.r.path()).into();
        self.ask(method, params).await
    }

    fn oid(&self, rev: &str) -> String {
        self.r.git(&["rev-parse", rev])
    }

    fn read(&self, path: &str) -> String {
        std::fs::read_to_string(self.r.path().join(path)).unwrap()
    }

    async fn step(&self, method: &str) {
        journal_step(&self.api, self.id, self.r.path(), method).await.unwrap();
    }
}

fn lines(edits: &[(usize, &str)]) -> String {
    (1..=20)
        .map(|i| edits.iter().find(|(n, _)| *n == i).map_or(format!("line {i}\n"), |(_, t)| format!("{t}\n")))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_graph_the_details_and_find() {
    for c in cases(fixtures::basic).await {
        let head = c.oid("HEAD");
        let graph = c.ask("graph", json!({ "limit": null })).await.unwrap();
        assert_eq!(graph["head"]["target"], head);
        let ids: Vec<&str> = graph["rows"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["wip"].is_null())
            .filter_map(|r| r["id"].as_str())
            .collect();
        assert!(ids.len() > 5 && ids.iter().all(|id| id.len() == head.len()), "{ids:?}");
        let details = c.ask("commitDetails", json!({ "id": head })).await.unwrap();
        assert_eq!(details["parents"][0], c.oid("HEAD^"));
        assert_eq!(c.ask("findText", json!({ "query": &head[..9] })).await.unwrap(), json!([head]));
        let root = c.r.git(&["rev-list", "--max-parents=0", "HEAD"]);
        for id in [&root[..], &root[..8]] {
            let at = c.ask("locateCommit", json!({ "sha": id })).await.unwrap();
            assert_eq!((&at["found"], &at["id"]), (&json!(true), &json!(root)), "{id}");
        }
    }
}

/// After git's own maintenance: packs, a multi-pack index and a commit-graph, all in the repository's format.
#[tokio::test(flavor = "multi_thread")]
async fn a_repository_git_has_packed() {
    let build = |r: &TestRepo| {
        fixtures::basic(r);
        r.git(&["gc", "-q"]);
        r.git(&["commit-graph", "write", "--reachable"]);
        r.commit("after");
        r.git(&["repack", "-dq"]);
        r.git(&["multi-pack-index", "write"]);
        assert!(r.path().join(".git/objects/pack/multi-pack-index").exists());
    };
    for c in cases(build).await {
        let graph = c.ask("graph", json!({ "limit": null })).await.unwrap();
        let ids: Vec<&str> = graph["rows"].as_array().unwrap().iter().filter_map(|r| r["id"].as_str()).collect();
        assert!(c.r.git(&["rev-list", "HEAD"]).lines().all(|id| ids.contains(&id)), "{ids:?}");
        let (a, b) = (c.oid("HEAD"), c.oid("HEAD~2"));
        assert_eq!(c.ask("mergeBase", json!({ "a": a, "b": b })).await.unwrap(), json!(b));
        assert_eq!(c.ask("locateCommit", json!({ "sha": &b[..8] })).await.unwrap()["id"], b);
    }
}

/// An id of the other hash, cut or made longer, is refused or not found, by reads and writes alike.
#[tokio::test(flavor = "multi_thread")]
async fn an_id_of_the_other_length_is_refused() {
    for c in cases(fixtures::basic).await {
        c.ask("graph", json!({ "limit": null })).await.unwrap();
        let head = c.oid("HEAD");
        let other = if head.len() == 40 { format!("{head}{}", "0".repeat(24)) } else { head[..40].to_string() };
        for (method, params) in [
            ("commitMessage", json!({ "id": other })),
            ("commitDetails", json!({ "id": other })),
            ("treeFiles", json!({ "id": other })),
            ("signature", json!({ "id": other })),
            ("fileList", json!({ "spec": { "kind": "commit", "id": other, "parent": 0 } })),
            ("fileList", json!({ "spec": { "kind": "compare", "from": head, "to": other } })),
            ("mergeBase", json!({ "a": head, "b": other })),
            ("createBranch", json!({ "worktree": wt(c.r.path()), "name": "x", "start": other, "checkout": false })),
            ("createTag", json!({ "worktree": wt(c.r.path()), "name": "x", "target": other })),
            ("reset", json!({ "worktree": wt(c.r.path()), "to": other, "mode": "soft" })),
            ("restoreFile", json!({ "worktree": wt(c.r.path()), "sha": other, "path": "file_1.txt" })),
            ("cherryPick", json!({ "worktree": wt(c.r.path()), "oids": [other] })),
            ("push", json!({ "worktree": wt(c.r.path()), "branch": "main", "lease": { "oid": other } })),
        ] {
            let e = c.ask(method, params).await.unwrap_err();
            assert_eq!(e.kind, GbErrorKind::InvalidInput, "{method}: {e:?}");
        }
        let at = c.ask("locateCommit", json!({ "sha": other })).await;
        if head.len() == 40 {
            assert_eq!(at.unwrap_err().kind, GbErrorKind::NotFound, "longer than an id");
        } else {
            assert_eq!(at.unwrap()["id"], head, "a prefix, as git reads it");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn status_diffs_hunks_and_a_commit_with_undo_and_redo() {
    let build = |r: &TestRepo| {
        r.write("a.txt", &lines(&[]));
        r.commit_all_as("one", "Ada Lovelace", "ada@example.com");
        r.write("a.txt", &lines(&[(2, "two"), (18, "eighteen")]));
        r.write("new.txt", "new\n");
    };
    for c in cases(build).await {
        let spec = json!({ "kind": "wip", "worktree": wt(c.r.path()), "staged": false });
        let list = c.ask("fileList", json!({ "spec": spec })).await.unwrap();
        let a = list["files"].as_array().unwrap().iter().find(|f| f["path"] == "a.txt").unwrap().clone();
        let diff = c
            .ask("diffContents", json!({ "path": "a.txt", "old": a["old"], "new": a["new"], "force": false }))
            .await
            .unwrap();
        assert_eq!(
            (diff["old"]["text"].as_str(), diff["new"]["text"].as_str()),
            (Some(&*lines(&[])), Some(&*c.read("a.txt")))
        );
        assert_eq!(diff["new"]["hash"], c.r.git(&["hash-object", "--no-filters", "a.txt"]));
        // The first hunk alone.
        let hunks = c.wt("wipHunks", json!({ "path": "a.txt", "staged": false })).await.unwrap();
        assert_eq!(hunks["hunks"].as_array().unwrap().len(), 2);
        let first = json!({ "kind": "hunks", "hunks": [0] });
        let stage = json!({ "path": "a.txt", "staged": false, "selection": first, "base": hunks["base"] });
        c.wt("stagePatch", stage).await.unwrap();
        assert_eq!(c.r.git(&["show", ":a.txt"]) + "\n", lines(&[(2, "two")]));
        let before = c.oid("HEAD");
        let made = c.wt("commit", json!({ "summary": "Half" })).await.unwrap();
        assert_eq!(made["outcome"]["oid"], c.oid("HEAD"));
        c.step("undo").await;
        assert_eq!(c.oid("HEAD"), before);
        c.step("redo").await;
        assert_eq!(c.r.git(&["log", "-1", "--format=%s"]), "Half");
        assert_eq!(c.read("a.txt"), lines(&[(2, "two"), (18, "eighteen")]), "the other hunk stays in the file");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_save_a_discard_and_a_stash_undo_and_redo() {
    let build = |r: &TestRepo| {
        r.write("a.txt", "a\n");
        r.commit_all_as("one", "Ada Lovelace", "ada@example.com");
    };
    for c in cases(build).await {
        let base = crate::blob::worktree_id(c.r.hash(), b"a\n");
        let saved = c.wt("writeWorktreeFile", json!({ "path": "a.txt", "text": "b\n", "base": base })).await.unwrap();
        assert_eq!(saved["outcome"]["hash"], crate::blob::worktree_id(c.r.hash(), b"b\n"));
        c.r.write("junk.txt", "junk\n");
        c.wt("discard", json!({ "scope": { "kind": "all" } })).await.unwrap();
        assert_eq!((c.read("a.txt").as_str(), c.r.path().join("junk.txt").exists()), ("a\n", false));
        c.step("undo").await;
        assert_eq!((c.read("a.txt"), c.read("junk.txt")), ("b\n".into(), "junk\n".into()));
        c.wt("stashPush", json!({ "message": "wip" })).await.unwrap();
        assert_eq!(c.read("a.txt"), "a\n");
        let stash = c.oid("stash@{0}");
        c.wt("stashApply", json!({ "oid": stash, "pop": true })).await.unwrap();
        assert_eq!((c.read("a.txt"), c.r.git(&["stash", "list"])), ("b\n".into(), String::new()));
        c.step("undo").await;
        assert_eq!((c.read("a.txt"), c.oid("stash@{0}")), ("a\n".into(), stash));
    }
}

/// Snapshots stand on an empty-tree commit there.
#[tokio::test(flavor = "multi_thread")]
async fn a_discard_before_the_first_commit_undoes() {
    for c in cases(|r| r.write("a.txt", "a\n")).await {
        c.wt("discard", json!({ "scope": { "kind": "all" } })).await.unwrap();
        assert!(!c.r.path().join("a.txt").exists());
        c.step("undo").await;
        assert_eq!(c.read("a.txt"), "a\n");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rebase_stops_on_a_conflict_continues_and_undoes() {
    let build = |r: &TestRepo| {
        let commit = |text: &str, msg: &str| {
            r.write("a.txt", text);
            r.commit_all_as(msg, "Ada Lovelace", "ada@example.com");
        };
        commit("a\n", "one");
        r.switch_new("side");
        commit("side\n", "Side");
        r.switch("main");
        commit("main\n", "Main");
        r.switch("side");
    };
    for c in cases(build).await {
        let before = c.oid("HEAD");
        let out = c.wt("integrate", json!({ "kind": "rebase", "target": "main" })).await.unwrap();
        assert_eq!(out["outcome"]["status"], "stopped", "{out}");
        let file = c.wt("conflictFile", json!({ "path": "a.txt" })).await.unwrap();
        assert_eq!(file["base"], c.r.git(&["hash-object", "--no-filters", "a.txt"]));
        assert!(file["labels"]["incoming"].as_str().unwrap().ends_with("Side"), "{}", file["labels"]);
        let text = json!({ "kind": "text", "text": "both\n" });
        c.wt("resolveFile", json!({ "path": "a.txt", "resolution": text, "base": file["base"] })).await.unwrap();
        let out = c.wt("rebaseControl", json!({ "action": "continue" })).await.unwrap();
        assert_eq!(out["outcome"]["status"], "done", "{out}");
        assert_eq!((c.oid("HEAD^"), c.read("a.txt")), (c.oid("main"), "both\n".into()));
        c.step("undo").await;
        assert_eq!((c.oid("HEAD"), c.read("a.txt")), (before, "side\n".into()));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cherry_pick_and_a_checkout_by_a_short_id() {
    let build = |r: &TestRepo| {
        r.commit("one");
        r.switch_new("side");
        r.commit("Pick me");
        r.switch("main");
        r.commit("two");
    };
    for c in cases(build).await {
        let side = c.oid("side");
        c.wt("cherryPick", json!({ "oids": [side] })).await.unwrap();
        assert_eq!(c.r.git(&["log", "-1", "--format=%s"]), "Pick me");
        c.step("undo").await;
        assert_eq!(c.r.git(&["log", "-1", "--format=%s"]), "two");
        // Loose, then packed.
        for (n, packed) in [(7, false), (12, true)] {
            if packed {
                c.r.git(&["switch", "-q", "main"]);
                c.r.git(&["repack", "-adq"]);
            }
            let target = json!({ "kind": "detached", "oid": &side[..n] });
            c.wt("checkout", json!({ "target": target })).await.unwrap();
            assert_eq!(c.oid("HEAD"), side);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_push_replaces_the_remote_branch_under_its_lease() {
    let build = |r: &TestRepo| {
        r.commit("one");
        r.add_origin();
        r.push("main");
        r.git(&["commit", "-q", "--amend", "-m", "Reworded"]);
    };
    for c in cases(build).await {
        let e = c.wt("push", json!({ "branch": "main" })).await.unwrap_err();
        assert_eq!(e.kind, GbErrorKind::NonFastForward, "{e:?}");
        let stale = json!({ "branch": "main", "lease": { "oid": c.r.made_up_oid('1') } });
        assert!(c.wt("push", stale).await.is_err());
        let lease = json!({ "oid": c.oid("refs/remotes/origin/main") });
        c.wt("push", json!({ "branch": "main", "lease": lease })).await.unwrap();
        assert_eq!(c.r.git_in(&c.r.root().join("origin.git"), &["rev-parse", "main"]), c.oid("HEAD"));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_worktree_and_a_files_history_and_blame() {
    for c in cases(fixtures::file_history).await {
        let at = c.r.root().join("wt-new");
        let branch = json!({ "kind": "new", "name": "topic", "at": c.oid("HEAD~1") });
        c.wt("worktreeAdd", json!({ "path": at.display().to_string(), "branch": branch })).await.unwrap();
        assert_eq!(c.r.git_in(&at, &["rev-parse", "HEAD"]), c.oid("HEAD~1"));
        let graph = c.ask("graph", json!({ "limit": null })).await.unwrap();
        assert_eq!(graph["worktrees"].as_array().unwrap().len(), 2);
        let history = c.wt("fileHistory", json!({ "path": "src/story.txt", "limit": 10 })).await.unwrap();
        let ids: Vec<String> =
            c.r.git(&["log", "--follow", "--format=%H", "--", "src/story.txt"]).lines().map(String::from).collect();
        let found = history.to_string();
        assert!(ids.len() > 3 && ids.iter().all(|id| found.contains(id)), "{found}");
        let blame = c.wt("blame", json!({ "path": "src/story.txt", "rev": c.oid("HEAD") })).await.unwrap();
        assert!(blame["commits"].as_array().unwrap().iter().any(|b| b.to_string().contains(&c.oid("HEAD"))));
    }
}
