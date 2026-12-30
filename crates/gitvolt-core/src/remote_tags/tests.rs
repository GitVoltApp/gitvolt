use super::*;
use crate::testing::TestRepo;
use crate::write::test_support::{api, call, open, repo, wt};
use serde_json::{Value, json};

const A: &str = "1111111111111111111111111111111111111111";
const B: &str = "2222222222222222222222222222222222222222";
const C: &str = "3333333333333333333333333333333333333333";

#[test]
fn ls_remote_lines_parse_with_an_annotated_tags_peeled_commit() {
    let out = format!(
        "{A}\trefs/tags/v1\n{B}\trefs/tags/v2\n{C}\trefs/tags/v2^{{}}\n{C}\trefs/heads/main\nnot a line\n{A}\trefs/tags/nested/v3\n"
    );
    let tags = parse_ls_remote(&out);
    assert_eq!(tags, TagList::from([("v1".into(), A.into()), ("v2".into(), C.into()), ("nested/v3".into(), A.into())]));
    // The peeled line first (no order is promised): the peeled commit still wins.
    assert_eq!(
        parse_ls_remote(&format!("{C}\trefs/tags/v2^{{}}\n{B}\trefs/tags/v2\n")),
        TagList::from([("v2".into(), C.into())])
    );
    assert!(parse_ls_remote("").is_empty());
}

#[test]
fn known_tags_persist_per_repository_and_a_corrupt_file_is_unknown() {
    let data = tempfile::tempdir().unwrap();
    let (one, two) = (data.path().join("one.git"), data.path().join("two.git"));
    let store = RemoteTags::default();
    assert!(store.get(data.path(), &one).is_empty());
    assert!(store.update(data.path(), &one, |k| {
        k.insert("origin".into(), TagList::from([("v1".into(), A.into())]));
    }));
    assert!(
        !store.update(data.path(), &one, |k| {
            k.insert("origin".into(), TagList::from([("v1".into(), A.into())]));
        }),
        "the same list: no change"
    );
    assert!(store.get(data.path(), &two).is_empty());
    // A new session reads it back.
    let again = RemoteTags::default();
    assert_eq!(again.get(data.path(), &one)["origin"]["v1"], A);
    std::fs::write(file_of(data.path(), &one), b"{not json").unwrap();
    assert!(RemoteTags::default().get(data.path(), &one).is_empty());
}

/// main: one ← two, pushed. origin has v1 (lightweight) and v2 (annotated) at two, and a v4 at
/// one; here v4 is at two, and v3 is only here. Returns (repo, one, two).
fn tagged() -> (TestRepo, String, String) {
    let r = repo();
    let one = r.git(&["rev-parse", "HEAD"]);
    r.write("b.txt", "b\n");
    r.git(&["add", "b.txt"]);
    r.git(&["commit", "-q", "-m", "two"]);
    let two = r.git(&["rev-parse", "HEAD"]);
    r.add_origin();
    r.push("main");
    r.git(&["tag", "v1"]);
    r.tag("v2", "HEAD");
    r.git(&["tag", "v3"]);
    r.git(&["push", "-q", "origin", "v1", "v2", &format!("{one}:refs/tags/v4")]);
    r.git(&["tag", "v4"]);
    (r, one, two)
}

/// Each tag chip's `tagRemotes` on origin: (tag, state, commit), or (tag, "unknown", null).
async fn chips(api: &Api, id: u32) -> Vec<(String, String, Value)> {
    let g = call(api, "graph", json!({ "repo": id, "limit": null })).await.unwrap();
    let mut out: Vec<(String, String, Value)> = g["labels"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|l| l["tag"] == true)
        .map(|l| {
            let name = l["name"].as_str().unwrap().to_string();
            match l.get("tagRemotes") {
                None => (name, "unknown".into(), Value::Null),
                Some(rs) => {
                    let o = rs.as_array().unwrap().iter().find(|r| r["remote"] == "origin").unwrap();
                    (name, o["state"].as_str().unwrap().to_string(), o.get("commit").cloned().unwrap_or(Value::Null))
                }
            }
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn ls_remotes(api: &Api) -> usize {
    api.cli.log().entries().into_iter().filter(|e| e.args.iter().any(|a| a == "ls-remote")).count()
}

#[tokio::test]
async fn a_fetch_lists_each_remotes_tags_and_the_chips_say_same_other_or_missing() {
    let data = tempfile::tempdir().unwrap();
    let (r, one, _) = tagged();
    let api = api(data.path());
    let id = open(&api, &r).await;
    let unknown = |t: &str| (t.to_string(), "unknown".to_string(), Value::Null);
    assert_eq!(
        chips(&api, id).await,
        [unknown("v1"), unknown("v2"), unknown("v3"), unknown("v4")],
        "before a fetch: unknown"
    );
    call(&api, "fetch", json!({ "repo": id, "background": true })).await.unwrap();
    let same = |t: &str| (t.to_string(), "same".to_string(), Value::Null);
    // v2 is annotated: compared by the commit it peels to, on both sides.
    assert_eq!(
        chips(&api, id).await,
        [
            same("v1"),
            same("v2"),
            ("v3".into(), "missing".into(), Value::Null),
            ("v4".into(), "other".into(), json!(one))
        ]
    );
    assert_eq!(ls_remotes(&api), 1);
    // A new session (the same data dir) knows them before its first fetch.
    let again = crate::write::test_support::api(data.path());
    let id2 = open(&again, &r).await;
    assert_eq!(chips(&again, id2).await[0], same("v1"));
}

/// A background fetch lists the tags again only when it changed a ref or the list is old; a
/// user's fetch always does.
#[tokio::test]
async fn a_background_fetch_that_changed_nothing_lists_only_an_old_list() {
    let data = tempfile::tempdir().unwrap();
    let (r, one, _) = tagged();
    let api = api(data.path());
    let id = open(&api, &r).await;
    let fetch = |background: bool| call(&api, "fetch", json!({ "repo": id, "background": background }));
    fetch(true).await.unwrap();
    assert_eq!(ls_remotes(&api), 1, "not listed yet this session");
    fetch(true).await.unwrap();
    assert_eq!(ls_remotes(&api), 1, "nothing changed: the list is fresh");
    // Someone else pushes a branch: the fetch changes a ref. (Not pushed from here by origin's URL: since git
    // 2.56 that updates origin/side too, which leaves the fetch nothing to do.)
    r.git_in(&r.root().join("origin.git"), &["update-ref", "refs/heads/side", &one]);
    fetch(true).await.unwrap();
    assert_eq!(ls_remotes(&api), 2, "a ref changed");
    fetch(true).await.unwrap();
    assert_eq!(ls_remotes(&api), 2);
    api.remote_tags.age(STALE_AFTER);
    fetch(true).await.unwrap();
    assert_eq!(ls_remotes(&api), 3, "an old list");
    fetch(false).await.unwrap();
    assert_eq!(ls_remotes(&api), 4, "the user's fetch");
    let known = api.known_remote_tags(&api.handle(id).unwrap());
    assert_eq!(known["origin"]["v4"], one);
}

/// The tag listing runs after the fetch; when it fails, the fetch still succeeds and the tags
/// stay unknown.
#[tokio::test]
async fn a_failing_tag_listing_never_fails_the_fetch() {
    let data = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let (r, _, _) = tagged();
    // `ls-remote origin` outside any repository: "'origin' does not appear to be a git repository".
    let away = elsewhere.path().to_path_buf();
    let hook: crate::git::CommandHook = std::sync::Arc::new(move |cmd: &mut std::process::Command| {
        if cmd.get_args().any(|a| a == "ls-remote") {
            cmd.current_dir(&away);
        }
    });
    let cli = crate::git::GitCli::new(std::sync::Arc::new(crate::log::CommandLog::new(100)))
        .with_env(crate::testing::isolated_git_env())
        .with_command_hook(hook);
    let api = Api::new(cli, None).with_data_dir(data.path().to_path_buf());
    let id = open(&api, &r).await;
    let out = call(&api, "fetch", json!({ "repo": id, "background": false })).await.unwrap();
    assert_eq!(out["status"], "done");
    assert_eq!(ls_remotes(&api), 1, "it was asked");
    assert!(chips(&api, id).await.iter().all(|c| c.1 == "unknown"));
}

/// Pull's own fetch lists its remote's tags too.
#[tokio::test]
async fn a_pull_lists_its_remotes_tags() {
    let data = tempfile::tempdir().unwrap();
    let (r, _, _) = tagged();
    let api = api(data.path());
    let id = open(&api, &r).await;
    let expect = json!({ "head": null, "refs": {} });
    call(&api, "pull", json!({ "repo": id, "worktree": wt(r.path()), "branch": "main", "mode": "ffOnly", "expect": expect, "confirm": { "autostash": false } })).await.unwrap();
    assert_eq!(ls_remotes(&api), 1);
    assert!(chips(&api, id).await.contains(&("v1".into(), "same".into(), Value::Null)));
}

/// A tag push or delete updates a known remote's list at once, with no request of its own; an
/// unknown remote stays unknown.
#[tokio::test]
async fn pushing_and_deleting_a_tag_update_what_is_known_without_asking_again() {
    let data = tempfile::tempdir().unwrap();
    let (r, _, two) = tagged();
    let api = api(data.path());
    let id = open(&api, &r).await;
    call(&api, "pushTags", json!({ "repo": id, "worktree": wt(r.path()), "remote": "origin", "tag": "v3" }))
        .await
        .unwrap();
    assert!(chips(&api, id).await.iter().all(|c| c.1 == "unknown"), "one tag doesn't tell the rest");
    call(&api, "fetch", json!({ "repo": id, "background": true })).await.unwrap();
    let asked = ls_remotes(&api);
    r.git(&["tag", "v5"]);
    call(&api, "pushTags", json!({ "repo": id, "worktree": wt(r.path()), "remote": "origin", "tag": "v5" }))
        .await
        .unwrap();
    assert!(chips(&api, id).await.contains(&("v5".into(), "same".into(), Value::Null)));
    call(
        &api,
        "deleteTag",
        json!({ "repo": id, "worktree": wt(r.path()), "name": "v1", "local": false, "remote": "origin" }),
    )
    .await
    .unwrap();
    assert!(chips(&api, id).await.contains(&("v1".into(), "missing".into(), Value::Null)));
    // Every tag: the remote then has each one here at its commit (a different v4 is refused).
    r.git(&["tag", "-d", "v4"]);
    r.git(&["tag", "v6"]);
    call(&api, "pushTags", json!({ "repo": id, "worktree": wt(r.path()), "remote": "origin" })).await.unwrap();
    let known = api.known_remote_tags(&api.handle(id).unwrap());
    assert_eq!((known["origin"]["v1"].as_str(), known["origin"]["v6"].as_str()), (two.as_str(), two.as_str()));
    assert_eq!(ls_remotes(&api), asked, "no listing of its own");
}
