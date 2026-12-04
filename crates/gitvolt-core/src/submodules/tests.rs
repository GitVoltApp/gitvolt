use super::*;
use crate::testing::{TestRepo, fixtures};
use serde_json::json;

#[test]
fn parses_each_state_and_matches_the_gitlinks_paths() {
    let (a, b) = ("a".repeat(40), "b".repeat(40));
    // `vendor/x (old)` is a path of its own: the longest gitlink that fits wins, and a line no
    // gitlink matches is left out.
    let out = format!(
        " {a} vendor/parser (heads/main)\n+{b} vendor/two words\n-{a} vendor/theme\nU{b} vendor/x (old) (v1.0-2-gabc)\n+{b} elsewhere/unknown\n"
    );
    let paths: Vec<String> =
        ["vendor/parser", "vendor/two words", "vendor/theme", "vendor/x", "vendor/x (old)"].map(String::from).to_vec();
    let list = parse_status(&out, &paths);
    let got: Vec<(&str, &str, SubmoduleStatus)> =
        list.iter().map(|s| (s.path.as_str(), s.commit.as_str(), s.status)).collect();
    assert_eq!(
        got,
        vec![
            ("vendor/parser", a.as_str(), SubmoduleStatus::Current),
            ("vendor/two words", b.as_str(), SubmoduleStatus::NewCommits),
            ("vendor/theme", a.as_str(), SubmoduleStatus::Uninitialized),
            ("vendor/x (old)", b.as_str(), SubmoduleStatus::Conflicted),
        ]
    );
}

#[tokio::test]
async fn lists_each_submodule_with_its_state_and_writes_nothing() {
    use crate::write::test_support::{api, open, wt};
    let r = TestRepo::new();
    fixtures::submodules(&r);
    let parser = r.path().join("vendor/parser");
    r.git_in(&parser, &["checkout", "-q", "HEAD~1"]);
    let older = r.git_in(&parser, &["rev-parse", "HEAD"]);
    let theme = r.git(&["rev-parse", "HEAD:vendor/theme"]);
    let index = std::fs::read(r.path().join(".git/index")).unwrap();
    let data = tempfile::tempdir().unwrap();
    let api = api(data.path());
    let id = open(&api, &r).await;
    let list = api.submodules(id, &wt(r.path())).await.unwrap();
    assert_eq!(
        list,
        vec![
            SubmoduleInfo { path: "vendor/parser".into(), commit: older, status: SubmoduleStatus::NewCommits },
            SubmoduleInfo { path: "vendor/theme".into(), commit: theme, status: SubmoduleStatus::Uninitialized },
        ]
    );
    assert_eq!(std::fs::read(r.path().join(".git/index")).unwrap(), index, "a read");
    let info = api.dispatch(crate::api::Request::RepoInfo { repo: id }).await.unwrap();
    assert_eq!(info["submodules"], json!({ wt(r.path()): {"unmapped": []} }));
}

#[test]
fn the_sidebar_lists_each_submodule_with_its_url_checkout_and_state() {
    let plain = TestRepo::new();
    plain.commit("one");
    assert_eq!(sidebar_items(&gix::open(plain.path()).unwrap(), plain.path()), vec![]);

    let r = TestRepo::new();
    fixtures::submodules(&r);
    let parser = r.path().join("vendor/parser");
    let recorded = r.git(&["rev-parse", "HEAD:vendor/parser"]);
    r.git_in(&parser, &["checkout", "-q", "HEAD~1"]);
    let older = r.git_in(&parser, &["rev-parse", "HEAD"]);
    let theme = r.git(&["rev-parse", "HEAD:vendor/theme"]);
    let url = |name: &str| Some(r.root().join(name).display().to_string());
    let list = sidebar_items(&gix::open(r.path()).unwrap(), r.path());
    assert_eq!(
        list,
        vec![
            SubmoduleItem {
                path: "vendor/parser".into(),
                name: "vendor/parser".into(),
                url: url("parser-src"),
                recorded: recorded.clone(),
                head: Some(older),
                branch: None,
                status: SubmoduleStatus::NewCommits
            },
            SubmoduleItem {
                path: "vendor/theme".into(),
                name: "vendor/theme".into(),
                url: url("theme-src"),
                recorded: theme,
                head: None,
                branch: None,
                status: SubmoduleStatus::Uninitialized
            },
        ]
    );

    // Back on its branch at the recorded commit: current, and the branch is named.
    r.git_in(&parser, &["checkout", "-q", "main"]);
    let parser_item = sidebar_items(&gix::open(r.path()).unwrap(), r.path()).remove(0);
    assert_eq!(
        (parser_item.head.as_deref(), parser_item.branch.as_deref(), parser_item.status),
        (Some(recorded.as_str()), Some("main"), SubmoduleStatus::Current)
    );
}

#[tokio::test]
async fn the_sidebar_payload_carries_the_submodules() {
    let r = TestRepo::new();
    fixtures::submodules(&r);
    r.git(&["branch", "plain"]);
    let linked = r.add_worktree("plain", "plain");
    let repo = gix::ThreadSafeRepository::open(r.path()).unwrap();
    let s = crate::shelldata::sidebar(&repo, r.path(), &Default::default()).await.unwrap();
    // Keyed by canonical worktree path; the linked worktree, its submodules not checked out,
    // lists them too, uninitialised.
    let key = |p: &std::path::Path| crate::platform::fs::canonicalize(p).unwrap().display().to_string();
    assert_eq!(s.submodules.keys().cloned().collect::<Vec<_>>(), {
        let mut k = vec![key(r.path()), key(&linked)];
        k.sort();
        k
    });
    assert_eq!(
        s.submodules[&key(r.path())].iter().map(|s| s.path.as_str()).collect::<Vec<_>>(),
        ["vendor/parser", "vendor/theme"]
    );
    assert!(s.submodules[&key(&linked)].iter().all(|s| s.status == SubmoduleStatus::Uninitialized));
}

/// Without submodules, the sidebar's read opens no repository: the open handle's index says
/// so for its worktree, and a linked one without a `.gitmodules` isn't opened.
#[test]
fn the_sidebar_opens_nothing_without_submodules() {
    let opened = || OPENED.with(|n| n.get());
    let key = |p: &std::path::Path| crate::platform::fs::canonicalize(p).unwrap();
    let plain = TestRepo::new();
    plain.commit("one");
    plain.git(&["branch", "other"]);
    let linked = plain.add_worktree("other", "other");
    let repo = gix::open(plain.path()).unwrap();
    let before = opened();
    assert!(
        sidebar_by_worktree(&repo, &key(plain.path()), vec![key(plain.path()), key(&linked)], &Seen::default())
            .is_empty()
    );
    assert_eq!(opened(), before, "nothing opened");

    // With submodules: the open handle for its own worktree, then the linked one and each
    // checkout of both (the linked one's, not initialised, are empty folders).
    let r = TestRepo::new();
    fixtures::submodules(&r);
    r.git(&["branch", "plain"]);
    let linked = r.add_worktree("plain", "plain");
    let repo = gix::open(r.path()).unwrap();
    let before = opened();
    let s = sidebar_by_worktree(&repo, &key(r.path()), vec![key(r.path()), key(&linked)], &Seen::default());
    assert_eq!(s.len(), 2);
    assert_eq!(opened() - before, 1 + 2 + 2);
}

/// `Seen` reports a change of what the sidebar listed (a gitlink, `.gitmodules`, a
/// checkout's HEAD) once, and nothing else; without submodules, it reads nothing.
#[test]
fn seen_reports_a_change_of_what_the_sidebar_listed() {
    let r = TestRepo::new();
    fixtures::submodules(&r);
    let root = crate::platform::fs::canonicalize(r.path()).unwrap();
    let seen = Seen::default();
    // A fresh handle each time, so its index is read as it is now.
    let check = || seen.check(&gix::open(&root).unwrap(), &root, std::slice::from_ref(&root));
    sidebar_by_worktree(&gix::open(&root).unwrap(), &root, vec![root.clone()], &seen);
    assert!(!check(), "as listed");
    r.write("notes.txt", "n\n");
    r.git(&["add", "notes.txt"]);
    assert!(!check(), "an ordinary file staged");
    r.git(&["rm", "-q", "--cached", "vendor/parser"]);
    assert!(check(), "a gitlink unstaged");
    assert!(!check(), "reported once");
    r.git(&["reset", "-q", "--", "vendor/parser"]);
    assert!(check(), "and staged again");
    // (The parser's URL is its config's, which `--init` wrote; the theme isn't initialised.)
    r.git(&["config", "-f", ".gitmodules", "submodule.vendor/theme.url", "../elsewhere"]);
    assert!(check(), ".gitmodules' URL");
    r.git_in(&r.path().join("vendor/parser"), &["checkout", "-q", "HEAD~1"]);
    assert!(check(), "a checkout's HEAD");
    assert!(!check());

    let plain = TestRepo::new();
    plain.commit("one");
    let root = crate::platform::fs::canonicalize(plain.path()).unwrap();
    let repo = gix::open(&root).unwrap();
    sidebar_by_worktree(&repo, &root, vec![root.clone()], &seen);
    plain.write("notes.txt", "n\n");
    plain.git(&["add", "notes.txt"]);
    let before = OPENED.with(|n| n.get());
    assert!(!seen.check(&repo, &root, std::slice::from_ref(&root)));
    assert_eq!(OPENED.with(|n| n.get()), before);
}

#[test]
fn a_worktree_uses_submodules_with_a_gitmodules_file_or_a_gitlink() {
    let plain = TestRepo::new();
    plain.commit("one");
    assert_eq!(support(plain.path()), None);

    let r = TestRepo::new();
    fixtures::submodules(&r);
    assert_eq!(support(r.path()), Some(SubmoduleSupport::default()));

    // An embedded repository staged without a `.gitmodules`: a gitlink git's submodule
    // commands refuse.
    let e = TestRepo::new();
    e.commit("one");
    let inner = e.path().join("inner");
    std::fs::create_dir_all(&inner).unwrap();
    e.git_in(&inner, &["init", "-q", "-b", "main"]);
    std::fs::write(inner.join("x.txt"), "x\n").unwrap();
    e.git_in(&inner, &["add", "x.txt"]);
    e.git_in(&inner, &["commit", "-q", "-m", "inner"]);
    assert_eq!(support(e.path()), None, "not staged yet");
    e.git(&["add", "inner"]);
    assert!(!e.path().join(".gitmodules").exists());
    assert_eq!(support(e.path()), Some(SubmoduleSupport { unmapped: vec!["inner".into()] }));
}

/// Per worktree: a linked worktree whose branch has submodules, beside a main one without.
#[tokio::test]
async fn repo_info_names_each_worktree_that_uses_submodules() {
    let r = TestRepo::new();
    r.commit("one");
    r.switch_new("with-subs");
    r.write(".gitmodules", "[submodule \"vendor/x\"]\n\tpath = vendor/x\n\turl = ../x-src\n");
    r.git(&["add", ".gitmodules"]);
    r.git(&["commit", "-q", "-m", "gitmodules"]);
    r.switch("main");
    let linked = r.add_worktree("subs", "with-subs");
    let repo = gix::ThreadSafeRepository::open(r.path()).unwrap();
    let info = crate::shelldata::repo_info(&repo, r.path()).await.unwrap();
    let canonical = crate::platform::fs::canonicalize(&linked).unwrap().display().to_string();
    assert_eq!(info.submodules.into_iter().collect::<Vec<_>>(), vec![(canonical, SubmoduleSupport::default())]);
}
