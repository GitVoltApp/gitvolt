use crate::api::{Api, Request};
use crate::log::CommandLog;
use crate::testing::{TestRepo, fixtures, isolated_git_env};
use std::collections::HashSet;
use std::sync::Arc;

fn api() -> Api {
    Api::new(crate::git::GitCli::new(Arc::new(CommandLog::new(100))).with_env(isolated_git_env()), None)
}

async fn call(api: &Api, v: serde_json::Value) -> Result<serde_json::Value, crate::error::GbError> {
    api.dispatch(serde_json::from_value::<Request>(v).unwrap()).await
}

async fn graph(api: &Api, id: u32, limit: Option<u32>) {
    call(api, serde_json::json!({"method": "graph", "params": {"repo": id, "limit": limit}})).await.unwrap();
}

async fn opened(api: &Api, r: &TestRepo, limit: Option<u32>) -> u32 {
    let id = call(api, serde_json::json!({"method": "openRepo", "params": {"path": r.path()}})).await.unwrap()["id"]
        .as_u64()
        .unwrap() as u32;
    graph(api, id, limit).await;
    id
}

/// The commit whose subject is exactly `subject` (a grep would also match the basic
/// fixture's stash commit "index on main: … Merge branch 'feature/login'").
fn sha_of(r: &TestRepo, subject: &str) -> String {
    let log = r.git(&["log", "--all", "--format=%H %s"]);
    log.lines().find_map(|l| l.split_once(' ').filter(|(_, s)| *s == subject).map(|(h, _)| h.to_string())).unwrap()
}

#[tokio::test]
async fn finds_by_message_and_sha_prefix() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let api = api();
    let id = opened(&api, &r, None).await;
    let hits = api.find_text(id, "LOGIN").unwrap();
    assert_eq!(hits.len(), 3, "Login form, Login validation, Merge branch 'feature/login'");
    let fix = sha_of(&r, "Fix typo");
    assert_eq!(api.find_text(id, &fix[..6]).unwrap(), vec![fix.clone()]);
    assert_eq!(api.find_text(id, &fix[..6].to_uppercase()).unwrap(), vec![fix.clone()], "hex is case-insensitive");
    assert!(api.find_text(id, &fix[..3]).unwrap().is_empty(), "under 4 hex characters: no SHA match");
    assert!(api.find_text(id, "   ").unwrap().is_empty());
}

#[tokio::test]
async fn find_before_any_graph_is_invalid_input() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let api = api();
    let id = call(&api, serde_json::json!({"method": "openRepo", "params": {"path": r.path()}})).await.unwrap()["id"]
        .as_u64()
        .unwrap() as u32;
    assert_eq!(api.find_text(id, "login").unwrap_err().kind, crate::error::GbErrorKind::InvalidInput);
}

#[tokio::test]
async fn the_requests_dispatch() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let api = api();
    let id = opened(&api, &r, None).await;
    let v =
        call(&api, serde_json::json!({"method": "findText", "params": {"repo": id, "query": "typo"}})).await.unwrap();
    assert_eq!(v, serde_json::json!([sha_of(&r, "Fix typo")]));
    let v = call(&api, serde_json::json!({"method": "findPaths", "params": {"repo": id, "query": "f"}})).await.unwrap();
    assert_eq!(v, serde_json::json!([]));
    let v = call(
        &api,
        serde_json::json!({"method": "locateCommit", "params": {"repo": id, "sha": sha_of(&r, "Fix typo")}}),
    )
    .await
    .unwrap();
    assert_eq!(v, serde_json::json!({"found": true, "limit": null, "id": sha_of(&r, "Fix typo"), "ambiguous": false}));
    let v = call(&api, serde_json::json!({"method": "searchHistory", "params": {"repo": id, "query": "typo"}}))
        .await
        .unwrap();
    assert_eq!(v, serde_json::json!([]), "everything is loaded");
}

#[tokio::test]
async fn finds_by_path_with_a_lazily_built_index() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let api = api();
    let id = opened(&api, &r, None).await;
    let mut hits = api.find_paths(id, "FILE_3").await.unwrap();
    hits.sort();
    let mut want = vec![sha_of(&r, "Login validation"), sha_of(&r, "Merge branch 'feature/login'")];
    want.sort();
    assert_eq!(hits, want, "the merge touches file_3 against its first parent");
    assert!(api.find_paths(id, "f").await.unwrap().is_empty(), "one character: no path search");
}

#[tokio::test]
async fn nested_paths_are_indexed_whole_and_per_commit() {
    let r = TestRepo::new();
    r.commit("root");
    r.write("src/deep/a.txt", "a\n");
    let a = r.commit_all_as("add a", "A", "a@example.com");
    r.write("src/b.txt", "b\n");
    let b = r.commit_all_as("add b", "A", "a@example.com");
    r.write("c.txt", "c\n");
    let c = r.commit_all_as("add c", "A", "a@example.com");
    let api = api();
    let id = opened(&api, &r, None).await;
    let mut src = api.find_paths(id, "src/").await.unwrap();
    src.sort();
    let mut want = vec![a.clone(), b.clone()];
    want.sort();
    assert_eq!(src, want);
    assert_eq!(api.find_paths(id, "src/deep/a.txt").await.unwrap(), vec![a]);
    assert_eq!(
        api.find_paths(id, "c.txt").await.unwrap(),
        vec![c],
        "a path is never prefixed by the previous diff's directories"
    );
    assert!(
        api.find_paths(id, "deep/").await.unwrap().len() == 1,
        "directories themselves aren't entries, but their files' paths contain them"
    );
}

/// Typing on narrows the last query's hits; a query that doesn't hold the last one (deleting a
/// character, another word) looks at every path again.
#[tokio::test]
async fn a_longer_query_narrows_the_last_one_and_another_scans_again() {
    let r = TestRepo::new();
    r.commit("root");
    r.write("src/deep/a.txt", "a\n");
    let a = r.commit_all_as("add a", "A", "a@example.com");
    r.write("src/b.txt", "b\n");
    let b = r.commit_all_as("add b", "A", "a@example.com");
    r.write("c.txt", "c\n");
    let c = r.commit_all_as("add c", "A", "a@example.com");
    let api = api();
    let id = opened(&api, &r, None).await;
    let sorted = |mut v: Vec<String>| {
        v.sort();
        v
    };
    assert_eq!(sorted(api.find_paths(id, "src").await.unwrap()), sorted(vec![a.clone(), b.clone()]));
    assert_eq!(api.find_paths(id, "src/b").await.unwrap(), vec![b.clone()]);
    assert_eq!(sorted(api.find_paths(id, "sr").await.unwrap()), sorted(vec![a.clone(), b]), "shorter: all again");
    assert_eq!(api.find_paths(id, "c.t").await.unwrap(), vec![c]);
    assert_eq!(api.find_paths(id, "deep/a").await.unwrap(), vec![a]);
}

#[tokio::test]
async fn a_new_graph_extends_the_path_index_instead_of_rebuilding_it() {
    let r = TestRepo::new();
    for i in 1..=3 {
        r.commit(&format!("c{i}"));
    }
    let api = api();
    let id = opened(&api, &r, None).await;
    assert_eq!(api.find_paths(id, "file_").await.unwrap().len(), 3);
    assert_eq!(api.find_snapshot(id).unwrap().path_index().unwrap().diffed(), 3);
    r.commit("c4");
    graph(&api, id, None).await;
    assert_eq!(api.find_paths(id, "file_").await.unwrap().len(), 4);
    assert_eq!(api.find_snapshot(id).unwrap().path_index().unwrap().diffed(), 1, "only the new commit is diffed");
    assert_eq!(api.find_paths(id, "file_3").await.unwrap(), vec![sha_of(&r, "c4")]);
}

#[tokio::test]
async fn a_refresh_during_an_index_build_still_seeds_from_the_previous_index() {
    let r = TestRepo::new();
    for i in 1..=3 {
        r.commit(&format!("c{i}"));
    }
    let api = api();
    let id = opened(&api, &r, None).await;
    api.find_paths(id, "file_").await.unwrap();
    r.commit("c4");
    graph(&api, id, None).await;
    // A build of this window starts: it copies its seed, leaving it in place …
    let building = api.find_snapshot(id).unwrap();
    assert!(building.build_seed().is_some());
    // … so a refresh before it finishes seeds the next window from it as well.
    r.commit("c5");
    graph(&api, id, None).await;
    assert!(api.find_snapshot(id).unwrap().build_seed().is_some(), "the in-flight build kept its seed");
    assert_eq!(api.find_paths(id, "file_").await.unwrap().len(), 5);
    assert_eq!(api.find_snapshot(id).unwrap().path_index().unwrap().diffed(), 2, "c4 and c5 only");
    assert!(api.find_snapshot(id).unwrap().build_seed().is_none(), "built: the old index is dropped");
}

#[tokio::test]
async fn locate_sizes_the_window_by_collection_order_under_clock_skew() {
    let r = TestRepo::new();
    r.set_clock(2_000_000_000);
    r.commit("M");
    r.switch_new("b1");
    r.set_clock(3_000_000_000);
    r.commit("C1");
    r.switch("main");
    r.switch_new("b2");
    r.set_clock(1_000_000_000);
    r.commit("C2");
    let api = api();
    let id = opened(&api, &r, Some(1)).await;
    let c2 = sha_of(&r, "C2");
    let limit = api.locate_commit(id, &c2).await.unwrap().limit.unwrap();
    assert_eq!(limit, 3, "C2 is second in topological order but third collected");
    graph(&api, id, Some(limit)).await;
    assert!(api.find_text(id, "c2").unwrap().contains(&c2));
}

#[tokio::test]
async fn older_history_follows_the_graphs_refs_not_stash_parts_or_notes() {
    let r = TestRepo::new();
    for i in 1..=4 {
        r.commit(&format!("c{i}"));
    }
    r.stash("Experiment");
    r.git(&["notes", "add", "-m", "a note on c1", "HEAD~3"]);
    let api = api();
    let id = opened(&api, &r, Some(1)).await;
    assert!(
        api.search_history(id, "index on main").await.unwrap().is_empty(),
        "a stash's index commit isn't a graph row"
    );
    assert!(api.search_history(id, "Notes added").await.unwrap().is_empty(), "refs/notes isn't searched");
    let hits = api.search_history(id, "c2").await.unwrap();
    assert_eq!(hits.iter().map(|h| h.summary.as_str()).collect::<Vec<_>>(), vec!["c2"]);
    // The stash's own commit is a graph row: found when it's outside the window.
    r.commit("c5");
    graph(&api, id, Some(1)).await;
    let stash = api.search_history(id, "Experiment").await.unwrap();
    assert_eq!(stash.len(), 1);
    assert!(stash[0].summary.contains("Experiment"));
}

#[cfg(unix)] // file names Windows forbids (*, ?, :, newlines)
#[tokio::test]
async fn older_history_path_search_takes_glob_characters_literally() {
    let r = TestRepo::new();
    r.write("lit/a[x].txt", "a\n");
    r.commit_all_as("bracketed file", "A", "a@example.com");
    r.write("lit/x.txt", "x\n");
    r.commit_all_as("plain x file", "A", "a@example.com");
    r.write("lit/star*.txt", "s\n");
    r.commit_all_as("star file", "A", "a@example.com");
    r.commit("newest");
    let api = api();
    let id = opened(&api, &r, Some(1)).await;
    let summaries = |q: &'static str| {
        let api = &api;
        async move { api.search_history(id, q).await.unwrap().into_iter().map(|h| h.summary).collect::<Vec<_>>() }
    };
    assert_eq!(summaries("[x]").await, vec!["bracketed file"], "[x] is not a character class");
    assert_eq!(summaries("r*.t").await, vec!["star file"], "* is literal");
    assert_eq!(summaries("a?x").await, Vec::<String>::new(), "? is literal");
}

#[tokio::test]
async fn locates_commits_beyond_the_window() {
    let r = TestRepo::new();
    for i in 1..=5 {
        r.commit(&format!("c{i}"));
    }
    let api = api();
    let id = opened(&api, &r, Some(2)).await;
    let c1 = sha_of(&r, "c1");
    let res = api.locate_commit(id, &c1).await.unwrap();
    assert!(res.found);
    assert_eq!(res.limit, Some(5));
    let c3 = sha_of(&r, "c3");
    assert_eq!(api.locate_commit(id, &c3).await.unwrap().limit, Some(3));
    let c5 = sha_of(&r, "c5");
    assert_eq!(api.locate_commit(id, &c5).await.unwrap().limit, None, "already loaded");
    assert_eq!(api.locate_commit(id, &r.made_up_oid('d')).await.unwrap_err().kind, crate::error::GbErrorKind::NotFound);
    let short = api.locate_commit(id, &c1[..7]).await.unwrap();
    assert_eq!((short.found, short.id.as_deref()), (true, Some(c1.as_str())), "a short hash resolves to the full id");
    assert_eq!(api.locate_commit(id, &c5[..7].to_uppercase()).await.unwrap().id.as_deref(), Some(c5.as_str()));
}

#[tokio::test]
async fn an_ambiguous_short_hash_is_reported_not_picked() {
    let r = TestRepo::new();
    r.commit("c1");
    // Loose commits enough for two to share a 4-hex-digit prefix, written in one process. Their
    // files go by short relative names: 2000 temp-dir paths overrun Windows' 32K command line.
    let dir = r.root().join("o");
    std::fs::create_dir(&dir).unwrap();
    let tree = r.hash().empty_tree();
    let files: Vec<String> = (0..2000)
        .map(|i| {
            std::fs::write(
                dir.join(format!("{i}")),
                format!("tree {tree}\nauthor A <a@example.com> 0 +0000\ncommitter A <a@example.com> 0 +0000\n\nc{i}\n"),
            )
            .unwrap();
            format!("../o/{i}")
        })
        .collect();
    let mut args = vec!["hash-object", "-t", "commit", "-w"];
    args.extend(files.iter().map(String::as_str));
    let mut seen = HashSet::new();
    let shared =
        r.git(&args).lines().map(|id| id[..4].to_string()).find(|p| !seen.insert(p.clone())).expect("a shared prefix");
    let api = api();
    let id = opened(&api, &r, None).await;
    let res = api.locate_commit(id, &shared).await.unwrap();
    assert_eq!((res.found, res.ambiguous, res.id), (false, true, None));
}

#[tokio::test]
async fn searches_older_history_by_message_and_path() {
    let r = TestRepo::new();
    for i in 1..=5 {
        r.commit(&format!("c{i} [x]"));
    }
    let api = api();
    let id = opened(&api, &r, Some(2)).await;
    let hits = api.search_history(id, "c1 [x]").await.unwrap();
    assert_eq!(
        hits.iter().map(|h| h.summary.as_str()).collect::<Vec<_>>(),
        vec!["c1 [x]"],
        "fixed-string grep; regex chars are literal"
    );
    let by_path = api.search_history(id, "FILE_1").await.unwrap();
    assert_eq!(
        by_path.iter().map(|h| h.summary.as_str()).collect::<Vec<_>>(),
        vec!["c2 [x]"],
        "file_1.txt came with the second commit (case-insensitive)"
    );
    assert!(api.search_history(id, "c5 [x]").await.unwrap().is_empty(), "commits in the window are excluded");
    let all = api.search_history(id, "[x]").await.unwrap();
    assert_eq!(
        all.iter().map(|h| h.summary.as_str()).collect::<Vec<_>>(),
        vec!["c3 [x]", "c2 [x]", "c1 [x]"],
        "newest first"
    );
    assert_eq!(all[0].id, sha_of(&r, "c3 [x]"));
}
