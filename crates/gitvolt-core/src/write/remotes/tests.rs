use crate::error::GbErrorKind;
use crate::testing::TestRepo;
use crate::write::test_support::{api, call, open, repo, wt};
use serde_json::json;

/// A prompt's "Use SSH instead", then Switch back to HTTPS: the URL it replaced (a user name
/// in it) comes back, and never reaches the outcome.
#[tokio::test]
async fn switches_a_remote_to_ssh_and_back_without_a_journal_entry() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    let https = "https://ada@gitlab.example.com/group/project.git";
    r.git(&["remote", "add", "origin", https]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let w = wt(r.path());
    let back = |remote: &str| json!({"repo": id, "worktree": w, "remote": remote});
    let e = call(&api, "switchRemoteBack", back("origin")).await.unwrap_err();
    assert_eq!(e.kind, GbErrorKind::InvalidInput, "never switched");
    let to = |url: &str| json!({"repo": id, "worktree": w, "remote": "origin", "url": url});
    for bad in ["https://gitlab.example.com/group/project.git", "-oProxyCommand=x", "/srv/git/project.git"] {
        assert_eq!(
            call(&api, "switchRemoteToSsh", to(bad)).await.unwrap_err().kind,
            GbErrorKind::InvalidInput,
            "{bad}"
        );
    }
    let res = call(&api, "switchRemoteToSsh", to("git@gitlab.example.com:group/project.git")).await.unwrap();
    assert!(res["outcome"].is_null() && res["journal"]["undo"].is_null(), "not journaled: {res}");
    assert!(!res.to_string().contains("ada@"), "{res}");
    assert_eq!(r.git(&["remote", "get-url", "origin"]), "git@gitlab.example.com:group/project.git");
    let e = call(&api, "switchRemoteToSsh", to("git@gitlab.example.com:group/project.git")).await.unwrap_err();
    assert_eq!(e.kind, GbErrorKind::Stale, "it isn't on HTTPS any more");
    call(&api, "switchRemoteBack", back("origin")).await.unwrap();
    assert_eq!(r.git(&["remote", "get-url", "origin"]), https);
    // Changed outside GitVolt after the switch: Switch back leaves it alone.
    call(&api, "switchRemoteToSsh", to("git@gitlab.example.com:group/project.git")).await.unwrap();
    r.git(&["remote", "set-url", "origin", "git@gitlab.example.com:group/moved.git"]);
    assert_eq!(call(&api, "switchRemoteBack", back("origin")).await.unwrap_err().kind, GbErrorKind::Stale);
    assert_eq!(r.git(&["remote", "get-url", "origin"]), "git@gitlab.example.com:group/moved.git");
    assert_eq!(call(&api, "switchRemoteBack", back("nope")).await.unwrap_err().kind, GbErrorKind::NotFound);
}

#[tokio::test]
async fn adds_a_remote_without_a_journal_entry_and_fetches_only_it() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    // A remote whose fetch would fail: proves the fetch below doesn't run `--all`.
    r.git(&["remote", "add", "broken", "/nonexistent/broken.git"]);
    let fork = TestRepo::new();
    fork.commit("Fork work");
    let fork_branch = fork.git(&["branch", "--show-current"]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let url = fork.path().display().to_string();
    let res = call(&api, "addRemote", json!({"repo": id, "worktree": wt(r.path()), "name": "alice", "url": url}))
        .await
        .unwrap();
    assert!(res["outcome"].is_null());
    assert_eq!(r.git(&["remote", "get-url", "alice"]), url);
    assert!(res["journal"]["undo"].is_null(), "not journaled");
    let fetched = call(&api, "fetch", json!({"repo": id, "background": false, "remote": "alice"})).await.unwrap();
    assert_eq!(fetched["status"], "done");
    assert_eq!(r.git(&["rev-parse", &format!("refs/remotes/alice/{fork_branch}")]), fork.git(&["rev-parse", "HEAD"]));
    // The handle was reopened: the sidebar knows the new remote and lists its branch.
    let sidebar = call(&api, "sidebar", json!({"repo": id})).await.unwrap();
    let alice = sidebar["remotes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["name"] == "alice")
        .cloned()
        .unwrap_or_else(|| panic!("{sidebar}"));
    assert_eq!(alice["branches"][0]["name"], fork_branch.as_str());
    let remotes = call(&api, "remotes", json!({"repo": id})).await.unwrap();
    assert!(remotes.as_array().unwrap().iter().any(|r| r["name"] == "alice"), "{remotes}");
    let unknown = call(&api, "fetch", json!({"repo": id, "background": false, "remote": "nope"})).await.unwrap_err();
    assert_eq!((unknown.kind, unknown.message.as_str()), (GbErrorKind::NotFound, "No remote nope"));
}

#[tokio::test]
async fn refuses_a_taken_name_a_bad_name_and_an_option_like_or_broken_url() {
    let data = tempfile::tempdir().unwrap();
    let r = repo();
    r.git(&["remote", "add", "origin", "/nonexistent/origin.git"]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let before = r.git(&["config", "--local", "--list"]);
    for (name, url, why) in [
        ("origin", "/tmp/x.git", "A remote named origin already exists"),
        ("a b", "/tmp/x.git", "A remote name can't contain spaces or ~ ^ : ? * [ \\"),
        ("-x", "/tmp/x.git", "A remote name can't start with -"),
        ("ok", "", "Enter the remote's URL"),
        ("ok", "--upload-pack=touch /tmp/pwned", "A remote URL can't start with -"),
        ("ok", "https://gitlab.example.com/a b.git", "A remote URL can't contain spaces or control characters"),
        ("ok", "https://gitlab.example.com/a.git\n", "A remote URL can't contain spaces or control characters"),
    ] {
        let e = call(&api, "addRemote", json!({"repo": id, "worktree": wt(r.path()), "name": name, "url": url}))
            .await
            .unwrap_err();
        assert_eq!((e.kind, e.message.as_str()), (GbErrorKind::InvalidInput, why), "{name:?} {url:?}");
    }
    assert_eq!(r.git(&["config", "--local", "--list"]), before, "nothing written");
}

#[test]
fn remote_names_follow_git_said_of_a_remote() {
    use crate::write::names::remote_name_error;
    assert_eq!(remote_name_error("").as_deref(), Some("Enter a remote name"));
    assert_eq!(remote_name_error("a..b").as_deref(), Some("A remote name can't contain .."));
    assert_eq!(remote_name_error("alice"), None);
    assert_eq!(remote_name_error("team/alice"), None);
}

// --- Remove remote ---

/// main and feature pushed to origin and tracking it; origin with two fetch refspecs, a
/// pushurl, its HEAD symref and `remote.pushDefault`; a second remote `up` (and a branch
/// tracking it) that must stay as it is.
fn tracked() -> TestRepo {
    let r = repo();
    let origin = r.add_origin();
    r.git(&["config", "--add", "remote.origin.fetch", "+refs/tags/*:refs/tags/*"]);
    r.git(&["config", "remote.origin.pushurl", origin.to_str().unwrap()]);
    r.git(&["push", "-q", "-u", "origin", "HEAD"]);
    r.git(&["switch", "-q", "-c", "feature"]);
    r.git(&["push", "-q", "-u", "origin", "feature"]);
    r.git(&["config", "branch.feature.pushRemote", "origin"]);
    r.git(&["switch", "-q", "-"]);
    r.git(&["config", "remote.pushDefault", "origin"]);
    let main = r.git(&["branch", "--show-current"]);
    r.git(&["symbolic-ref", "refs/remotes/origin/HEAD", &format!("refs/remotes/origin/{main}")]);
    let up = r.root().join("up.git");
    r.git_in(r.root(), &["init", "-q", "--bare", up.to_str().unwrap()]);
    r.git(&["remote", "add", "up", up.to_str().unwrap()]);
    r.git(&["push", "-q", "up", "HEAD:refs/heads/side"]);
    r.git(&["fetch", "-q", "up"]);
    r.git(&["branch", "-q", "--track", "from-up", "up/side"]);
    r
}

fn sorted_config(r: &TestRepo) -> Vec<String> {
    let mut lines: Vec<String> = r.git(&["config", "--local", "--list"]).lines().map(String::from).collect();
    lines.sort();
    lines
}

fn refs(r: &TestRepo) -> String {
    r.git(&["for-each-ref", "--format=%(refname) %(objectname) %(symref)"])
}

#[tokio::test]
async fn removes_a_remote_with_its_refs_and_upstreams_and_undo_redo_round_trip() {
    round_trip(false).await;
}

/// The same with every ref packed: git removes them from `packed-refs`, undo writes them back.
#[tokio::test]
async fn packed_refs_round_trip_too() {
    round_trip(true).await;
}

async fn round_trip(packed: bool) {
    use crate::write::test_support::journal_step;
    let data = tempfile::tempdir().unwrap();
    let r = tracked();
    if packed {
        r.git(&["pack-refs", "--all"]);
        assert!(std::fs::read_to_string(r.path().join(".git/packed-refs")).unwrap().contains("refs/remotes/origin/"));
        assert!(!r.path().join(".git/refs/remotes/origin/feature").exists());
    }
    let api = api(data.path());
    let id = open(&api, &r).await;
    let (config, refs_before) = (sorted_config(&r), refs(&r));
    let fetch = r.git(&["config", "--get-all", "remote.origin.fetch"]);
    assert!(refs_before.contains("refs/remotes/origin/HEAD"), "{refs_before}");

    let res =
        call(&api, "removeRemote", json!({"repo": id, "worktree": wt(r.path()), "name": "origin"})).await.unwrap();
    assert_eq!(res["journal"]["undo"]["label"], "remove remote origin", "{res}");
    let left = r.git(&["config", "--local", "--list"]);
    assert!(!left.contains("origin"), "every origin key and upstream went: {left}");
    assert!(left.contains("remote.up.url") && left.contains("branch.from-up.remote=up"), "up stays: {left}");
    assert!(!refs(&r).contains("refs/remotes/origin/"), "{}", refs(&r));
    assert!(refs(&r).contains("refs/remotes/up/"));
    let sidebar = call(&api, "sidebar", json!({"repo": id})).await.unwrap();
    assert!(sidebar["remotes"].as_array().unwrap().iter().all(|g| g["name"] != "origin"), "{sidebar}");
    let removed = (sorted_config(&r), refs(&r));

    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert_eq!(sorted_config(&r), config);
    assert_eq!(r.git(&["config", "--get-all", "remote.origin.fetch"]), fetch, "the refspecs in their order");
    assert_eq!(refs(&r), refs_before, "every ref back, the HEAD symref as a symref");
    let sidebar = call(&api, "sidebar", json!({"repo": id})).await.unwrap();
    assert!(
        sidebar["remotes"].as_array().unwrap().iter().any(|g| g["name"] == "origin"),
        "the handle knows it again: {sidebar}"
    );

    journal_step(&api, id, r.path(), "redo").await.unwrap();
    assert_eq!((sorted_config(&r), refs(&r)), removed);
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert_eq!((sorted_config(&r), refs(&r)), (config, refs_before));
}

#[tokio::test]
async fn undo_refuses_when_a_remote_of_that_name_is_back() {
    use crate::write::test_support::journal_step;
    let data = tempfile::tempdir().unwrap();
    let r = tracked();
    let api = api(data.path());
    let id = open(&api, &r).await;
    call(&api, "removeRemote", json!({"repo": id, "worktree": wt(r.path()), "name": "origin"})).await.unwrap();
    r.git(&["remote", "add", "origin", "/nonexistent/other.git"]);
    let e = journal_step(&api, id, r.path(), "undo").await.unwrap_err();
    assert_eq!(
        (e.kind, e.message.as_str()),
        (GbErrorKind::InvalidInput, "A remote named origin exists again; remove it to undo")
    );
    assert_eq!(r.git(&["config", "--get-all", "remote.origin.url"]), "/nonexistent/other.git", "untouched");
}

#[tokio::test]
async fn undo_refuses_when_an_upstream_it_restores_was_set_since() {
    use crate::write::test_support::journal_step;
    let data = tempfile::tempdir().unwrap();
    let r = tracked();
    let api = api(data.path());
    let id = open(&api, &r).await;
    call(&api, "removeRemote", json!({"repo": id, "worktree": wt(r.path()), "name": "origin"})).await.unwrap();
    let main = r.git(&["branch", "--show-current"]);
    r.git(&["branch", "-q", "-u", "up/side", &main]);
    let before = (r.git(&["config", "--local", "--list"]), r.git(&["for-each-ref"]));
    let e = journal_step(&api, id, r.path(), "undo").await.unwrap_err();
    assert_eq!(
        (e.kind, e.message),
        (GbErrorKind::InvalidInput, format!("branch.{main}.remote changed since the remote was removed"))
    );
    assert_eq!((r.git(&["config", "--local", "--list"]), r.git(&["for-each-ref"])), before, "nothing replayed");
}

#[tokio::test]
async fn a_missing_remote_is_not_found_and_an_option_like_name_is_a_name() {
    let data = tempfile::tempdir().unwrap();
    let r = tracked();
    // git itself won't add a remote named `-x`; a hand-edited config can have one.
    r.git(&["config", "remote.-x.url", "/nonexistent/x.git"]);
    r.git(&["config", "remote.-x.fetch", "+refs/heads/*:refs/remotes/-x/*"]);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let before = r.git(&["config", "--local", "--list"]);
    for name in ["nope", "-v", "--help", "or", ""] {
        let e =
            call(&api, "removeRemote", json!({"repo": id, "worktree": wt(r.path()), "name": name})).await.unwrap_err();
        assert_eq!(
            (e.kind, e.message.as_str()),
            (GbErrorKind::NotFound, format!("No remote {name}").as_str()),
            "{name:?}"
        );
    }
    assert_eq!(r.git(&["config", "--local", "--list"]), before, "nothing written");
    let state = call(&api, "journalState", json!({"repo": id, "worktree": wt(r.path())})).await.unwrap();
    assert!(state["undo"].is_null(), "nothing journaled: {state}");
    call(&api, "removeRemote", json!({"repo": id, "worktree": wt(r.path()), "name": "-x"})).await.unwrap();
    let left = r.git(&["config", "--local", "--list"]);
    assert!(!left.contains("remote.-x."), "{left}");
    assert!(left.contains("remote.origin.url"), "origin stays: {left}");
}

#[tokio::test]
async fn a_remote_from_an_included_file_is_removed_there() {
    let data = tempfile::tempdir().unwrap();
    let r = tracked();
    std::fs::write(r.path().join(".git/shared.config"), "[remote \"shared\"]\n\turl = /nonexistent/shared.git\n")
        .unwrap();
    r.git(&["config", "include.path", "shared.config"]);
    assert_eq!(r.git(&["remote", "get-url", "shared"]), "/nonexistent/shared.git");
    let api = api(data.path());
    let id = open(&api, &r).await;
    let e =
        call(&api, "removeRemote", json!({"repo": id, "worktree": wt(r.path()), "name": "shared"})).await.unwrap_err();
    assert_eq!(
        (e.kind, e.message.as_str()),
        (GbErrorKind::InvalidInput, "shared is defined outside this repository's config; remove it there")
    );
    assert_eq!(r.git(&["remote", "get-url", "shared"]), "/nonexistent/shared.git", "untouched");
}

#[test]
fn a_key_with_no_value_reads_as_true() {
    let list = super::parse_config_list(b"remote.o.url\n/x.git\0remote.o.prune\0remote.o.mirror\0remote.o.tagopt\n\0");
    let pairs: Vec<(&str, &str)> = list.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    assert_eq!(
        pairs,
        [("remote.o.url", "/x.git"), ("remote.o.prune", "true"), ("remote.o.mirror", "true"), ("remote.o.tagopt", "")],
        "an empty value (`=`) stays empty"
    );
}

/// A key written with no `=` in the file: undo writes it back as true, which git reads alike.
#[tokio::test]
async fn a_valueless_key_comes_back_as_true() {
    use crate::write::test_support::journal_step;
    let data = tempfile::tempdir().unwrap();
    let r = tracked();
    let config = r.path().join(".git/config");
    let text =
        std::fs::read_to_string(&config).unwrap().replace("[remote \"origin\"]\n", "[remote \"origin\"]\n\tprune\n");
    std::fs::write(&config, text).unwrap();
    assert_eq!(r.git(&["config", "--bool", "remote.origin.prune"]), "true");
    let api = api(data.path());
    let id = open(&api, &r).await;
    call(&api, "removeRemote", json!({"repo": id, "worktree": wt(r.path()), "name": "origin"})).await.unwrap();
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert_eq!(r.git(&["config", "remote.origin.prune"]), "true");
}

#[test]
fn config_changes_keep_file_order_and_each_keys_values() {
    let kv = |pairs: &[(&str, &str)]| pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<Vec<_>>();
    let before = kv(&[
        ("core.bare", "false"),
        ("remote.o.url", "u"),
        ("remote.o.fetch", "a"),
        ("remote.o.pushurl", "p"),
        ("remote.o.fetch", "b"),
        ("branch.m.remote", "o"),
    ]);
    let after = kv(&[("core.bare", "false")]);
    let c = super::config_changes(&before, &after);
    let keys: Vec<&str> = c.iter().map(|c| c.key.as_str()).collect();
    assert_eq!(keys, ["remote.o.url", "remote.o.fetch", "remote.o.pushurl", "branch.m.remote"]);
    assert_eq!(c[1].old, ["a", "b"]);
    assert!(c.iter().all(|c| c.new.is_empty()));
    assert!(super::is_remote_key("remote.o.url", "o"));
    assert!(!super::is_remote_key("remote.o.x.url", "o"), "remote o.x's");
    assert!(super::is_remote_key("remote.o.x.url", "o.x"));
    assert!(!super::is_remote_key("remote.or.url", "o"));
    for (key, ok) in [
        ("remote.o.fetch", true),
        ("remote.pushdefault", true),
        ("branch.a.b.remote", true),
        ("branch.x.merge", true),
        ("branch.x.pushremote", true),
        ("branch.x.rebase", false),
        ("remote.up.url", false),
        ("core.bare", false),
    ] {
        assert_eq!(super::removal_key(key, "o"), ok, "{key}");
    }
}

/// A config change made while the removal runs (here by a reference-transaction hook) isn't
/// the removal's: Undo leaves it.
#[tokio::test]
async fn an_unrelated_change_during_the_removal_isnt_undone() {
    use crate::write::test_support::journal_step;
    let data = tempfile::tempdir().unwrap();
    let r = tracked();
    r.hook("reference-transaction", "#!/bin/sh\ngit config gitvolt.during yes\nexit 0\n");
    let api = api(data.path());
    let id = open(&api, &r).await;
    call(&api, "removeRemote", json!({"repo": id, "worktree": wt(r.path()), "name": "origin"})).await.unwrap();
    assert_eq!(r.git(&["config", "gitvolt.during"]), "yes");
    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert_eq!(r.git(&["config", "gitvolt.during"]), "yes", "not the removal's");
    assert!(r.git(&["config", "--local", "--list"]).contains("remote.origin.url="));
}

// --- A stale remote: refs and/or an empty section, no `remote.<name>.*` keys ---

fn stale(section: bool) -> TestRepo {
    let r = repo();
    for b in ["main", "dev"] {
        r.git(&["update-ref", &format!("refs/remotes/StaleRemote/{b}"), "HEAD"]);
    }
    r.git(&["config", "branch.x.remote", "StaleRemote"]);
    r.git(&["config", "branch.x.merge", "refs/heads/dev"]);
    if section {
        let cfg = r.path().join(".git/config");
        let mut text = std::fs::read_to_string(&cfg).unwrap();
        text.push_str("[remote \"StaleRemote\"]\n");
        std::fs::write(cfg, text).unwrap();
    }
    r
}

#[tokio::test]
async fn removes_a_stale_remote_and_undo_redo_round_trip() {
    use crate::write::test_support::journal_step;
    let data = tempfile::tempdir().unwrap();
    let r = stale(true);
    let api = api(data.path());
    let id = open(&api, &r).await;
    let (refs_before, config_before) = (refs(&r), sorted_config(&r));
    let args = json!({"repo": id, "worktree": wt(r.path()), "name": "StaleRemote"});
    call(&api, "removeRemote", args).await.unwrap();
    assert!(!refs(&r).contains("StaleRemote"), "{}", refs(&r));
    assert!(!std::fs::read_to_string(r.path().join(".git/config")).unwrap().contains("StaleRemote"));
    assert!(!r.git(&["config", "--local", "--list"]).contains("branch.x"));
    let removed = (refs(&r), sorted_config(&r));

    journal_step(&api, id, r.path(), "undo").await.unwrap();
    assert_eq!(refs(&r), refs_before);
    assert_eq!(sorted_config(&r), config_before);

    journal_step(&api, id, r.path(), "redo").await.unwrap();
    assert_eq!((refs(&r), sorted_config(&r)), removed);
}

#[tokio::test]
async fn removes_a_stale_remote_with_refs_only() {
    let data = tempfile::tempdir().unwrap();
    let r = stale(false);
    let api = api(data.path());
    let id = open(&api, &r).await;
    call(&api, "removeRemote", json!({"repo": id, "worktree": wt(r.path()), "name": "StaleRemote"})).await.unwrap();
    assert!(!refs(&r).contains("StaleRemote"));
}

#[tokio::test]
async fn a_truly_missing_remote_is_not_found() {
    let data = tempfile::tempdir().unwrap();
    let r = stale(true);
    let api = api(data.path());
    let id = open(&api, &r).await;
    // Names are exact and case-sensitive.
    let e = call(&api, "removeRemote", json!({"repo": id, "worktree": wt(r.path()), "name": "staleremote"}))
        .await
        .unwrap_err();
    assert_eq!((e.kind, e.message.as_str()), (GbErrorKind::NotFound, "No remote staleremote"));
}
