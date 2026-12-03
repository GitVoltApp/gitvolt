use super::*;
use crate::testing::TestRepo;
use crate::testing::state::RepoState;
use crate::testing::write::{WriteEnv, identity, open, send, wt};
use serde_json::json;

fn config() -> GitflowConfig {
    GitflowConfig {
        master: "main".into(),
        develop: "develop".into(),
        feature: "feature/".into(),
        release: "release/".into(),
        hotfix: "hotfix/".into(),
        version_tag: "v".into(),
    }
}

/// A repository with git flow set up: `main`, and `develop` one commit ahead of it.
fn repo() -> TestRepo {
    let r = TestRepo::new();
    identity(&r);
    r.commit("one");
    r.switch_new("develop");
    r.commit("dev");
    for (k, v) in config().keys() {
        r.git(&["config", k, v]);
    }
    r
}

fn oid(r: &TestRepo, rev: &str) -> String {
    r.git(&["rev-parse", rev])
}

fn exists(r: &TestRepo, name: &str) -> bool {
    r.try_git(&["rev-parse", "--verify", "-q", name]).is_ok()
}

async fn undo_top(api: &crate::api::Api, id: u32, r: &TestRepo) -> serde_json::Value {
    let s = send(api, json!({"method": "journalState", "params": {"repo": id, "worktree": wt(r)}})).await.unwrap();
    send(api, json!({"method": "undo", "params": {"repo": id, "worktree": wt(r), "entry": s["undo"]["entry"]}}))
        .await
        .unwrap()
}

async fn redo_top(api: &crate::api::Api, id: u32, r: &TestRepo) -> serde_json::Value {
    let s = send(api, json!({"method": "journalState", "params": {"repo": id, "worktree": wt(r)}})).await.unwrap();
    send(api, json!({"method": "redo", "params": {"repo": id, "worktree": wt(r), "entry": s["redo"]["entry"]}}))
        .await
        .unwrap()
}

fn finish(id: u32, r: &TestRepo, branch: &str, message: Option<&str>) -> serde_json::Value {
    json!({"method": "gitflowFinish", "params": {"repo": id, "worktree": wt(r), "branch": branch, "tagMessage": message, "keep": false}})
}

#[test]
fn branches_are_classified_by_their_prefix() {
    let c = config();
    assert_eq!(c.classify("feature/login"), Some((GitflowKind::Feature, "login")));
    assert_eq!(c.classify("release/1.2.0"), Some((GitflowKind::Release, "1.2.0")));
    assert_eq!(c.classify("hotfix/1.2.1"), Some((GitflowKind::Hotfix, "1.2.1")));
    assert_eq!(c.classify("feature/"), None, "a bare prefix names no branch");
    assert_eq!(c.classify("develop"), None);
    assert_eq!(c.classify("features/x"), None);
}

#[test]
fn settings_that_cant_work_say_why() {
    assert_eq!(config().error(), None);
    let with = |f: fn(&mut GitflowConfig)| {
        let mut c = config();
        f(&mut c);
        c.error()
    };
    assert_eq!(
        with(|c| c.develop = "main".into()).as_deref(),
        Some("The production and development branches must differ")
    );
    assert_eq!(with(|c| c.feature = String::new()).as_deref(), Some("Enter a feature prefix"));
    assert_eq!(with(|c| c.hotfix = "feature/".into()).as_deref(), Some("The hotfix and feature prefixes overlap"));
    assert_eq!(
        with(|c| c.feature = "dev".into()).as_deref(),
        Some("The feature prefix would make develop a feature branch")
    );
    assert!(with(|c| c.release = "rel ease/".into()).unwrap().starts_with("The release prefix: "));
    assert!(with(|c| c.version_tag = "v..".into()).unwrap().starts_with("The version tag prefix: "));
}

#[test]
fn only_gitflow_keys_are_parsed() {
    let raw = b"gitflow.branch.master\nmain\0gitflow.prefix.versiontag\n\0other.key\nx\0";
    let e = parse_entries(raw);
    assert_eq!(e.len(), 2);
    assert_eq!(e["gitflow.prefix.versiontag"], [""], "an empty value is a value");
}

#[test]
fn read_is_none_before_init_and_fills_in_default_prefixes() {
    let r = TestRepo::new();
    r.commit("one");
    r.git(&["branch", "dev"]);
    assert_eq!(read(&gix::open(r.path()).unwrap()), None);
    r.git(&["config", "gitflow.branch.master", "main"]);
    r.git(&["config", "gitflow.branch.develop", "dev"]);
    r.git(&["config", "gitflow.prefix.feature", "feat/"]);
    let c = read(&gix::open(r.path()).unwrap()).unwrap();
    assert_eq!(
        (c.develop.as_str(), c.feature.as_str(), c.release.as_str(), c.version_tag.as_str()),
        ("dev", "feat/", "release/", "")
    );
}

/// `git flow` refuses a repository whose production or development branch is missing.
#[test]
fn it_isnt_set_up_until_both_branches_exist() {
    let r = TestRepo::new();
    r.commit("one");
    r.git(&["config", "gitflow.branch.master", "main"]);
    r.git(&["config", "gitflow.branch.develop", "develop"]);
    assert_eq!(read(&gix::open(r.path()).unwrap()), None);
    r.git(&["branch", "develop"]);
    assert_eq!(read(&gix::open(r.path()).unwrap()).map(|c| c.develop), Some("develop".into()));
}

/// `git flow init --global` would otherwise light the panel up in every repository.
#[test]
fn settings_from_the_global_config_dont_set_it_up() {
    let file = |text: &str, source: gix::config::Source| {
        gix::config::File::from_bytes_owned(
            &mut text.as_bytes().to_vec(),
            gix::config::file::Metadata::from(source),
            Default::default(),
        )
        .unwrap()
    };
    let global = "[gitflow \"branch\"]\n\tmaster = main\n\tdevelop = develop\n[gitflow \"prefix\"]\n\tfeature = f/\n";
    assert_eq!(from_config(&file(global, gix::config::Source::User)), None);
    let mut both = file(global, gix::config::Source::User);
    both.append(file("[gitflow \"branch\"]\n\tmaster = prod\n\tdevelop = dev\n", gix::config::Source::Local)).unwrap();
    let c = from_config(&both).unwrap();
    assert_eq!(
        (c.master.as_str(), c.develop.as_str(), c.feature.as_str()),
        ("prod", "dev", "feature/"),
        "only the repository's own keys count"
    );
}

/// The sidebar reads the settings on every refresh: in process, not a `git config` that
/// would fill the Activity log.
#[tokio::test(flavor = "multi_thread")]
async fn the_sidebar_reads_the_settings_without_a_git_process() {
    let env = WriteEnv::new();
    let r = repo();
    let id = open(&env.api, &r).await;
    let before = env.api.cli.log().entries().len();
    let s = send(&env.api, json!({"method": "sidebar", "params": {"repo": id}})).await.unwrap();
    assert_eq!(s["gitflow"]["develop"], "develop");
    let ran: Vec<_> = env.api.cli.log().entries()[before..].iter().map(|e| e.args.join(" ")).collect();
    assert!(ran.is_empty(), "{ran:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn init_creates_develop_and_writes_the_settings_and_undoes_both() {
    let env = WriteEnv::new();
    let r = TestRepo::new();
    identity(&r);
    r.commit("one");
    let id = open(&env.api, &r).await;
    let before = RepoState::capture(&r);
    send(&env.api, json!({"method": "gitflowInit", "params": {"repo": id, "worktree": wt(&r), "config": config()}}))
        .await
        .unwrap();
    assert_eq!(oid(&r, "develop"), oid(&r, "main"));
    assert_eq!(r.git(&["config", "gitflow.prefix.versiontag"]), "v");
    assert_eq!(r.git(&["branch", "--show-current"]), "main", "Init doesn't check develop out");
    undo_top(&env.api, id, &r).await;
    assert!(!exists(&r, "refs/heads/develop"));
    assert!(r.try_git(&["config", "gitflow.branch.master"]).is_err());
    assert_eq!(RepoState::capture(&r).refs, before.refs);
}

#[tokio::test(flavor = "multi_thread")]
async fn init_refuses_a_production_branch_that_doesnt_exist() {
    let env = WriteEnv::new();
    let r = TestRepo::new();
    identity(&r);
    r.commit("one");
    let id = open(&env.api, &r).await;
    let c = GitflowConfig { master: "master".into(), ..config() };
    let e = send(&env.api, json!({"method": "gitflowInit", "params": {"repo": id, "worktree": wt(&r), "config": c}}))
        .await
        .unwrap_err();
    assert_eq!(e.message, "There's no branch master: create it first");
    assert!(!exists(&r, "refs/heads/develop"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_feature_merges_into_develop_and_goes_and_round_trips() {
    let env = WriteEnv::new();
    let r = repo();
    r.switch_new("feature/login");
    r.commit("f1");
    let id = open(&env.api, &r).await;
    let before = RepoState::capture(&r);
    let (dev, feat) = (oid(&r, "develop"), oid(&r, "feature/login"));
    let out = send(&env.api, finish(id, &r, "feature/login", None)).await.unwrap();
    assert_eq!(out["outcome"], json!({"status": "done", "merged": ["develop"], "tag": null, "deleted": true}));
    assert_eq!(r.git(&["branch", "--show-current"]), "develop");
    assert_eq!(
        r.git(&["rev-parse", "develop^1", "develop^2"]),
        format!("{dev}\n{feat}"),
        "a merge commit, even where a fast-forward would do"
    );
    assert_eq!(r.git(&["log", "-1", "--format=%s", "develop"]), "Merge branch 'feature/login' into develop");
    assert!(!exists(&r, "refs/heads/feature/login"));
    undo_top(&env.api, id, &r).await;
    let undone = RepoState::capture(&r);
    assert_eq!(
        (undone.refs.clone(), r.git(&["branch", "--show-current"])),
        (before.refs.clone(), "feature/login".to_string())
    );
    redo_top(&env.api, id, &r).await;
    assert!(!exists(&r, "refs/heads/feature/login"));
    assert_eq!((oid(&r, "develop^2"), r.git(&["branch", "--show-current"])), (feat, "develop".to_string()));
    assert_eq!(r.git(&["status", "--porcelain"]), "", "the worktree follows every move");
}

/// Started on the development branch itself, Undo rewinds it rather than switching.
#[tokio::test(flavor = "multi_thread")]
async fn a_feature_finished_from_develop_undoes_onto_develop() {
    let env = WriteEnv::new();
    let r = repo();
    r.switch_new("feature/login");
    r.commit("f1");
    r.switch("develop");
    let id = open(&env.api, &r).await;
    let before = RepoState::capture(&r);
    send(&env.api, finish(id, &r, "feature/login", None)).await.unwrap();
    undo_top(&env.api, id, &r).await;
    assert_eq!(RepoState::capture(&r).refs, before.refs);
    assert_eq!(r.git(&["branch", "--show-current"]), "develop");
    assert_eq!(r.git(&["status", "--porcelain"]), "");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_release_merges_into_main_tags_it_then_develop_and_round_trips() {
    let env = WriteEnv::new();
    let r = repo();
    r.switch_new("release/1.2.0");
    r.commit("bump");
    r.switch("main");
    let id = open(&env.api, &r).await;
    let before = RepoState::capture(&r);
    let rel = oid(&r, "release/1.2.0");
    let out = send(&env.api, finish(id, &r, "release/1.2.0", Some("Release 1.2.0"))).await.unwrap();
    assert_eq!(
        out["outcome"],
        json!({"status": "done", "merged": ["main", "develop"], "tag": "v1.2.0", "deleted": true})
    );
    assert_eq!(r.git(&["rev-parse", "v1.2.0^{commit}"]), oid(&r, "main"));
    assert_eq!(r.git(&["for-each-ref", "--format=%(contents:subject)", "refs/tags/v1.2.0"]), "Release 1.2.0");
    assert_eq!((oid(&r, "main^2"), oid(&r, "develop^2")), (rel.clone(), rel));
    assert_eq!(r.git(&["branch", "--show-current"]), "develop");
    // It started on main, which it moved: Undo puts main back before switching onto it.
    undo_top(&env.api, id, &r).await;
    assert_eq!(RepoState::capture(&r).refs, before.refs);
    assert_eq!(r.git(&["branch", "--show-current"]), "main");
    assert_eq!(r.git(&["status", "--porcelain"]), "");
    redo_top(&env.api, id, &r).await;
    assert!(exists(&r, "refs/tags/v1.2.0"));
    assert_eq!(r.git(&["branch", "--show-current"]), "develop");
    assert_eq!(r.git(&["status", "--porcelain"]), "");
}

/// No merge takes it to develop (develop has the release already): it switches there anyway,
/// as `git flow` does, and Undo goes back to main.
#[tokio::test(flavor = "multi_thread")]
async fn a_release_develop_already_has_finished_from_main_ends_on_develop_and_round_trips() {
    let env = WriteEnv::new();
    let r = repo();
    r.switch_new("release/1.2.0");
    r.commit("bump");
    r.switch("develop");
    r.git(&["merge", "-q", "--no-ff", "--no-edit", "release/1.2.0"]);
    r.switch("main");
    let id = open(&env.api, &r).await;
    let before = RepoState::capture(&r);
    let (dev, rel) = (oid(&r, "develop"), oid(&r, "release/1.2.0"));
    let out = send(&env.api, finish(id, &r, "release/1.2.0", Some("Release 1.2.0"))).await.unwrap();
    assert_eq!(out["outcome"], json!({"status": "done", "merged": ["main"], "tag": "v1.2.0", "deleted": true}));
    assert_eq!(r.git(&["branch", "--show-current"]), "develop");
    assert_eq!((oid(&r, "develop"), oid(&r, "main^2")), (dev, rel));
    assert_eq!(r.git(&["status", "--porcelain"]), "");
    let after = RepoState::capture(&r);
    undo_top(&env.api, id, &r).await;
    assert_eq!(RepoState::capture(&r).refs, before.refs);
    assert_eq!(r.git(&["branch", "--show-current"]), "main");
    assert_eq!(r.git(&["status", "--porcelain"]), "");
    redo_top(&env.api, id, &r).await;
    assert_eq!(RepoState::capture(&r).refs, after.refs);
    assert_eq!(r.git(&["branch", "--show-current"]), "develop");
    assert_eq!(r.git(&["status", "--porcelain"]), "");
}

/// Nothing to merge, only a delete: it still ends on develop, and Undo goes back to the
/// branch it started on.
#[tokio::test(flavor = "multi_thread")]
async fn a_merged_feature_finished_from_another_branch_ends_on_develop_and_round_trips() {
    let env = WriteEnv::new();
    let r = repo();
    r.switch_new("feature/x");
    r.commit("f");
    r.switch("develop");
    r.git(&["merge", "-q", "--no-ff", "--no-edit", "feature/x"]);
    r.git(&["switch", "-q", "-c", "other", "main"]);
    r.commit("o");
    let id = open(&env.api, &r).await;
    let before = RepoState::capture(&r);
    let out = send(&env.api, finish(id, &r, "feature/x", None)).await.unwrap();
    assert_eq!(out["outcome"], json!({"status": "done", "merged": [], "tag": null, "deleted": true}));
    assert_eq!(r.git(&["branch", "--show-current"]), "develop");
    assert!(!exists(&r, "refs/heads/feature/x"));
    assert_eq!(r.git(&["status", "--porcelain"]), "");
    let after = RepoState::capture(&r);
    undo_top(&env.api, id, &r).await;
    assert_eq!(RepoState::capture(&r).refs, before.refs);
    assert_eq!(r.git(&["branch", "--show-current"]), "other");
    assert_eq!(r.git(&["status", "--porcelain"]), "");
    redo_top(&env.api, id, &r).await;
    assert_eq!(RepoState::capture(&r).refs, after.refs);
    assert_eq!(r.git(&["branch", "--show-current"]), "develop");
    assert_eq!(r.git(&["status", "--porcelain"]), "");
}

/// An untracked file develop, or a merge, would overwrite: git would refuse it part-way, so
/// the finish refuses it before anything runs.
#[tokio::test(flavor = "multi_thread")]
async fn an_untracked_file_a_checkout_would_overwrite_refuses_the_finish() {
    let env = WriteEnv::new();
    let r = repo();
    r.switch_new("feature/x");
    r.commit("f");
    r.switch("develop");
    r.git(&["merge", "-q", "--no-ff", "--no-edit", "feature/x"]);
    r.git(&["switch", "-q", "-c", "other", "main"]);
    // develop's "dev" commit added file_1.txt.
    r.write("file_1.txt", "mine\n");
    let id = open(&env.api, &r).await;
    let before = RepoState::capture(&r);
    let e = send(&env.api, finish(id, &r, "feature/x", None)).await.unwrap_err();
    assert_eq!(
        (e.kind, e.message.as_str()),
        (GbErrorKind::DirtyWorktree, "Move or delete file_1.txt before finishing feature/x: it would overwrite it")
    );
    assert_eq!(RepoState::capture(&r).refs, before.refs);
    assert_eq!(r.git(&["branch", "--show-current"]), "other");
    assert_eq!(std::fs::read_to_string(r.path().join("file_1.txt")).unwrap(), "mine\n");
    let s =
        send(&env.api, json!({"method": "journalState", "params": {"repo": id, "worktree": wt(&r)}})).await.unwrap();
    assert!(s["undo"].is_null(), "nothing to undo");
    // The branch's own file, which its merge into develop writes.
    std::fs::remove_file(r.path().join("file_1.txt")).unwrap();
    r.git(&["switch", "-q", "-c", "feature/y", "develop"]);
    r.write("y/new.txt", "feature\n");
    r.git(&["add", "y/new.txt"]);
    r.git(&["commit", "-q", "-m", "y"]);
    r.switch("other");
    r.write("y/new.txt", "mine\n");
    let e = send(&env.api, finish(id, &r, "feature/y", None)).await.unwrap_err();
    assert_eq!(e.message, "Move or delete y/new.txt before finishing feature/y: it would overwrite it");
    assert_eq!(r.git(&["branch", "--show-current"]), "other");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_conflicting_merge_stops_the_finish_before_it_and_finish_again_picks_up() {
    let env = WriteEnv::new();
    let r = repo();
    r.switch_new("hotfix/1.0.1");
    r.write("version.txt", "1.0.1\n");
    r.git(&["add", "version.txt"]);
    r.git(&["commit", "-q", "-m", "fix"]);
    r.switch("develop");
    r.write("version.txt", "2.0.0-dev\n");
    r.git(&["add", "version.txt"]);
    r.git(&["commit", "-q", "-m", "next"]);
    let id = open(&env.api, &r).await;
    let out = send(&env.api, finish(id, &r, "hotfix/1.0.1", None)).await.unwrap();
    assert_eq!(
        out["outcome"],
        json!({"status": "conflicts", "into": "develop", "files": ["version.txt"], "merged": ["main"], "tag": "v1.0.1"})
    );
    assert_eq!(r.git(&["branch", "--show-current"]), "main", "it stops where the last merge left it");
    assert!(exists(&r, "refs/heads/hotfix/1.0.1"), "the branch stays");
    assert_eq!(r.git(&["status", "--porcelain"]), "");
    // The user's own merge, conflict resolved, then Finish again: main and the tag are done.
    r.switch("develop");
    let _ = r.try_git(&["merge", "--no-ff", "hotfix/1.0.1"]);
    r.write("version.txt", "2.0.0-dev\n");
    r.git(&["add", "version.txt"]);
    r.git(&["commit", "-q", "--no-edit"]);
    let main = oid(&r, "main");
    let out = send(&env.api, finish(id, &r, "hotfix/1.0.1", None)).await.unwrap();
    assert_eq!(out["outcome"], json!({"status": "done", "merged": [], "tag": null, "deleted": true}));
    assert_eq!(oid(&r, "main"), main);
    assert!(!exists(&r, "refs/heads/hotfix/1.0.1"));
}

/// The first finish named the tag itself (`3.0.0`, not `vspring`) and stopped before develop:
/// the dialog offers that tag again, and the second finish makes no other.
#[tokio::test(flavor = "multi_thread")]
async fn finishing_again_keeps_the_tag_the_first_finish_made() {
    let env = WriteEnv::new();
    let r = repo();
    r.switch_new("release/spring");
    r.write("version.txt", "3.0.0\n");
    r.git(&["add", "version.txt"]);
    r.git(&["commit", "-q", "-m", "bump"]);
    r.switch("develop");
    r.write("version.txt", "3.1.0-dev\n");
    r.git(&["add", "version.txt"]);
    r.git(&["commit", "-q", "-m", "next"]);
    let id = open(&env.api, &r).await;
    let tag_of = |branch: &str| json!({"method": "gitflowFinishedTag", "params": {"repo": id, "branch": branch}});
    assert_eq!(send(&env.api, tag_of("release/spring")).await.unwrap(), json!(null), "not finished yet");
    let req = json!({"method": "gitflowFinish", "params": {"repo": id, "worktree": wt(&r), "branch": "release/spring", "tag": "3.0.0", "tagMessage": "Release 3.0.0"}});
    let out = send(&env.api, req).await.unwrap();
    assert_eq!((out["outcome"]["status"].as_str(), out["outcome"]["tag"].as_str()), (Some("conflicts"), Some("3.0.0")));
    // A later tag on main holds the release too; the nearer one is the finish's.
    r.switch("main");
    r.commit("later");
    r.git(&["tag", "3.0.1"]);
    assert_eq!(send(&env.api, tag_of("release/spring")).await.unwrap(), "3.0.0");
    assert_eq!(send(&env.api, tag_of("feature/x")).await.unwrap(), json!(null));
    r.switch("develop");
    let _ = r.try_git(&["merge", "--no-ff", "release/spring"]);
    r.write("version.txt", "3.1.0-dev\n");
    r.git(&["add", "version.txt"]);
    r.git(&["commit", "-q", "--no-edit"]);
    // Asked for the prefixes' tag (`vspring`) this time: the one main has stays the only one.
    let out = send(&env.api, finish(id, &r, "release/spring", Some("Release spring"))).await.unwrap();
    assert_eq!(out["outcome"], json!({"status": "done", "merged": [], "tag": null, "deleted": true}));
    assert_eq!(r.git(&["tag", "--list"]), "3.0.0\n3.0.1");
}

/// A pre-merge-commit hook that refuses isn't a conflict: the merge is undone and its error
/// (the hook's output) is the finish's.
#[tokio::test(flavor = "multi_thread")]
async fn a_hook_that_refuses_the_merge_is_an_error_not_a_conflict() {
    let env = WriteEnv::new();
    let r = repo();
    r.switch_new("feature/x");
    r.commit("f");
    r.hook("pre-merge-commit", "#!/bin/sh\necho 'merges are frozen' >&2\nexit 1\n");
    let id = open(&env.api, &r).await;
    let before = RepoState::capture(&r);
    let e = send(&env.api, finish(id, &r, "feature/x", None)).await.unwrap_err();
    assert!(e.stderr.as_deref().unwrap_or_default().contains("merges are frozen"), "{e:?}");
    assert!(!r.path().join(".git/MERGE_HEAD").exists(), "the merge is aborted");
    assert_eq!(r.git(&["status", "--porcelain"]), "");
    assert_eq!(RepoState::capture(&r).refs, before.refs);
    assert!(exists(&r, "refs/heads/feature/x"));
}

/// Checked out in another worktree, the branch can still be merged; only its delete can't.
#[tokio::test(flavor = "multi_thread")]
async fn a_branch_checked_out_elsewhere_is_finished_when_it_is_kept() {
    let env = WriteEnv::new();
    let r = repo();
    r.switch_new("feature/x");
    r.commit("f");
    r.switch("develop");
    r.add_worktree("x", "feature/x");
    let id = open(&env.api, &r).await;
    let e = send(&env.api, finish(id, &r, "feature/x", None)).await.unwrap_err();
    assert!(e.message.contains("feature/x"), "{}", e.message);
    let req = json!({"method": "gitflowFinish", "params": {"repo": id, "worktree": wt(&r), "branch": "feature/x", "keep": true}});
    let out = send(&env.api, req).await.unwrap();
    assert_eq!(out["outcome"], json!({"status": "done", "merged": ["develop"], "tag": null, "deleted": false}));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_first_merge_that_would_conflict_changes_nothing() {
    let env = WriteEnv::new();
    let r = repo();
    r.switch_new("feature/x");
    r.write("a.txt", "feature\n");
    r.git(&["add", "a.txt"]);
    r.git(&["commit", "-q", "-m", "f"]);
    r.switch("develop");
    r.write("a.txt", "develop\n");
    r.git(&["add", "a.txt"]);
    r.git(&["commit", "-q", "-m", "d"]);
    r.switch("feature/x");
    let id = open(&env.api, &r).await;
    let before = RepoState::capture(&r);
    let out = send(&env.api, finish(id, &r, "feature/x", None)).await.unwrap();
    assert_eq!(out["outcome"]["status"], "conflicts");
    assert_eq!(RepoState::capture(&r), before);
    let s =
        send(&env.api, json!({"method": "journalState", "params": {"repo": id, "worktree": wt(&r)}})).await.unwrap();
    assert!(s["undo"].is_null(), "nothing to undo");
}

#[tokio::test(flavor = "multi_thread")]
async fn finish_refuses_changes_and_branches_it_doesnt_know() {
    let env = WriteEnv::new();
    let r = repo();
    r.switch_new("feature/x");
    r.commit("f");
    r.write("file_0.txt", "edited\n");
    let id = open(&env.api, &r).await;
    let e = send(&env.api, finish(id, &r, "feature/x", None)).await.unwrap_err();
    assert_eq!(e.message, "Commit or stash your changes before finishing feature/x");
    let e = send(&env.api, finish(id, &r, "develop", None)).await.unwrap_err();
    assert_eq!(e.message, "develop isn't a git flow feature, release or hotfix branch");
}

#[tokio::test(flavor = "multi_thread")]
async fn finish_before_init_says_so() {
    let env = WriteEnv::new();
    let r = TestRepo::new();
    identity(&r);
    r.commit("one");
    let id = open(&env.api, &r).await;
    let e = send(&env.api, finish(id, &r, "feature/x", None)).await.unwrap_err();
    assert_eq!(e.message, "Git flow isn't set up in this repository");
}

/// The dialog's tag name wins over the one the prefixes make.
#[tokio::test(flavor = "multi_thread")]
async fn a_release_tagged_with_the_name_the_user_chose() {
    let env = WriteEnv::new();
    let r = repo();
    r.switch_new("release/spring");
    r.commit("bump");
    let id = open(&env.api, &r).await;
    let req = json!({"method": "gitflowFinish", "params": {"repo": id, "worktree": wt(&r), "branch": "release/spring", "tag": "3.0.0", "tagMessage": "Release 3.0.0"}});
    let out = send(&env.api, req).await.unwrap();
    assert_eq!(out["outcome"]["tag"], "3.0.0");
    assert_eq!(r.git(&["rev-parse", "3.0.0^{commit}"]), oid(&r, "main"));
    assert!(!exists(&r, "refs/tags/vspring"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_kept_branch_stays_and_an_existing_tag_that_isnt_the_release_refuses() {
    let env = WriteEnv::new();
    let r = repo();
    r.switch_new("release/2.0");
    r.commit("bump");
    r.switch("develop");
    r.git(&["tag", "v2.0", "main"]);
    let id = open(&env.api, &r).await;
    let e = send(&env.api, finish(id, &r, "release/2.0", Some("Release 2.0"))).await.unwrap_err();
    assert_eq!(e.message, "A tag named v2.0 already exists");
    r.git(&["tag", "-d", "v2.0"]);
    let req = json!({"method": "gitflowFinish", "params": {"repo": id, "worktree": wt(&r), "branch": "release/2.0", "keep": true}});
    let out = send(&env.api, req).await.unwrap();
    assert_eq!(
        out["outcome"],
        json!({"status": "done", "merged": ["main", "develop"], "tag": "v2.0", "deleted": false})
    );
    assert!(exists(&r, "refs/heads/release/2.0"));
    assert_eq!(r.git(&["cat-file", "-t", "v2.0"]), "commit", "no message: a lightweight tag");
}
