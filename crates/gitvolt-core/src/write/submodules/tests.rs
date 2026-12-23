use crate::error::GbErrorKind;
use crate::events::{AppEvent, OpKind, OpOutcome};
use crate::testing::{TestRepo, fixtures, isolated_git_env};
use crate::write::test_support::{call, open, wt};
use serde_json::json;
use std::ffi::OsString;

/// The test API, which may clone the fixture's local submodule sources: git refuses a local
/// submodule URL unless `protocol.file.allow` says so (a user's own config would).
fn api(data: &std::path::Path) -> crate::api::Api {
    api_with(data, &[])
}

/// `api`, with more config for every git it runs (the submodules' own included).
fn api_with(data: &std::path::Path, config: &[(&str, &str)]) -> crate::api::Api {
    let mut env = isolated_git_env();
    let all: Vec<(&str, &str)> =
        [("protocol.file.allow", "always")].into_iter().chain(config.iter().copied()).collect();
    env.push(("GIT_CONFIG_COUNT".into(), all.len().to_string().into()));
    for (i, (k, v)) in all.iter().enumerate() {
        env.push((OsString::from(format!("GIT_CONFIG_KEY_{i}")), OsString::from(*k)));
        env.push((OsString::from(format!("GIT_CONFIG_VALUE_{i}")), OsString::from(*v)));
    }
    let cli = crate::git::GitCli::new(std::sync::Arc::new(crate::log::CommandLog::new(500))).with_env(env);
    crate::api::Api::new(cli, None).with_data_dir(data.to_path_buf())
}

fn head_in(r: &TestRepo, sub: &str) -> Option<String> {
    r.try_git_in(&r.path().join(sub), &["rev-parse", "HEAD"]).ok()
}

#[tokio::test]
async fn update_initialises_and_checks_out_the_recorded_commits() {
    let r = TestRepo::new();
    fixtures::submodules(&r);
    let recorded = r.git(&["rev-parse", "HEAD:vendor/theme"]);
    // The parser moved ahead of what's recorded.
    let parser = r.path().join("vendor/parser");
    let parser_recorded = r.git(&["rev-parse", "HEAD:vendor/parser"]);
    r.git_in(&parser, &["checkout", "-q", "HEAD~1"]);
    let data = tempfile::tempdir().unwrap();
    let api = api(data.path());
    let id = open(&api, &r).await;
    let done = call(&api, "submoduleUpdate", json!({"repo": id, "worktree": wt(r.path())})).await.unwrap();
    assert_eq!(done["outcome"]["command"], "git submodule update --init --recursive");
    assert_eq!(done["journal"]["undo"], serde_json::Value::Null, "not journaled");
    assert_eq!(head_in(&r, "vendor/theme").as_deref(), Some(recorded.as_str()));
    assert_eq!(head_in(&r, "vendor/parser").as_deref(), Some(parser_recorded.as_str()));
    assert_eq!(r.git(&["status", "--porcelain"]), "", "nothing left to show");
}

#[tokio::test]
async fn update_of_one_submodule_leaves_the_others() {
    let r = TestRepo::new();
    fixtures::submodules(&r);
    let parser = r.path().join("vendor/parser");
    r.git_in(&parser, &["checkout", "-q", "HEAD~1"]);
    let moved = head_in(&r, "vendor/parser");
    let data = tempfile::tempdir().unwrap();
    let api = api(data.path());
    let id = open(&api, &r).await;
    let done = call(&api, "submoduleUpdate", json!({"repo": id, "worktree": wt(r.path()), "path": "vendor/theme"}))
        .await
        .unwrap();
    assert_eq!(done["outcome"]["command"], "git submodule update --init --recursive -- vendor/theme");
    assert!(head_in(&r, "vendor/theme").is_some(), "initialised");
    assert_eq!(head_in(&r, "vendor/parser"), moved, "the parser stays where it was");
    // A path that isn't a submodule is refused before git runs.
    for bad in ["README.md", "../x", "-x"] {
        let err = call(&api, "submoduleUpdate", json!({"repo": id, "worktree": wt(r.path()), "path": bad}))
            .await
            .unwrap_err();
        assert_eq!(err.kind, GbErrorKind::InvalidInput, "{bad}: {err:?}");
    }
}

/// Commits made in a submodule on no branch: Update asks first (arming in place), and only
/// the confirmed one leaves them behind.
#[tokio::test]
async fn update_asks_before_leaving_commits_on_no_branch_behind() {
    let r = TestRepo::new();
    fixtures::submodules(&r);
    let parser = r.path().join("vendor/parser");
    r.git_in(&parser, &["checkout", "-q", "--detach"]);
    for n in ["one", "two"] {
        std::fs::write(parser.join(format!("{n}.txt")), "x\n").unwrap();
        r.git_in(&parser, &["add", "-A"]);
        r.git_in(&parser, &["commit", "-q", "-m", n]);
    }
    let detached = head_in(&r, "vendor/parser");
    let data = tempfile::tempdir().unwrap();
    let api = api(data.path());
    let id = open(&api, &r).await;
    for path in [None, Some("vendor/parser")] {
        let mut params = json!({"repo": id, "worktree": wt(r.path())});
        if let Some(p) = path {
            params["path"] = json!(p);
        }
        let err = call(&api, "submoduleUpdate", params).await.unwrap_err();
        assert_eq!(
            err.message,
            "Update vendor/parser? Its 2 commits not on any branch will be left behind (still in its reflog)"
        );
        assert_eq!(
            serde_json::to_value(&err.detail).unwrap(),
            json!({"kind": "submoduleOrphans", "paths": ["vendor/parser"], "commits": 2})
        );
        assert_eq!(head_in(&r, "vendor/parser"), detached, "nothing ran");
    }
    // The other submodule alone doesn't ask.
    call(&api, "submoduleUpdate", json!({"repo": id, "worktree": wt(r.path()), "path": "vendor/theme"})).await.unwrap();
    call(&api, "submoduleUpdate", json!({"repo": id, "worktree": wt(r.path()), "confirm": true})).await.unwrap();
    assert_eq!(head_in(&r, "vendor/parser").as_deref(), Some(r.git(&["rev-parse", "HEAD:vendor/parser"]).as_str()));
    assert_eq!(r.git_in(&parser, &["rev-parse", "HEAD@{1}"]), detached.unwrap(), "still in its reflog");
}

#[test]
fn the_question_names_every_submodule() {
    let q = super::orphans_question(&[("vendor/a".into(), 1), ("vendor/b".into(), 2), ("vendor/c".into(), 1)]);
    assert_eq!(
        q,
        "Update the submodules? 4 commits not on any branch in vendor/a, vendor/b and vendor/c will be left behind (still in their reflogs)"
    );
    assert_eq!(
        super::orphans_question(&[("vendor/a".into(), 1)]),
        "Update vendor/a? Its 1 commit not on any branch will be left behind (still in its reflog)"
    );
}

#[tokio::test]
async fn a_failed_update_says_why() {
    let r = TestRepo::new();
    fixtures::submodules(&r);
    std::fs::remove_dir_all(r.root().join("theme-src")).unwrap();
    let data = tempfile::tempdir().unwrap();
    let api = api(data.path());
    let id = open(&api, &r).await;
    let err = call(&api, "submoduleUpdate", json!({"repo": id, "worktree": wt(r.path())})).await.unwrap_err();
    assert_ne!(err.kind, GbErrorKind::Cancelled);
    assert!(
        err.stderr.as_deref().is_some_and(|s| s.contains("Failed to clone 'vendor/theme'")),
        "git's own words: {err:?}"
    );
    assert!(
        head_in(&r, "vendor/theme").is_none() || head_in(&r, "vendor/theme") == Some(r.git(&["rev-parse", "HEAD"])),
        "nothing checked out there"
    );
    assert!(!r.path().join(".git/modules/vendor/theme").join("HEAD").exists(), "no half clone left");
}

/// Git's progress lines are `opProgress`, as a fetch's (a `file://` URL takes the transport,
/// which reports them).
#[tokio::test]
async fn update_reports_progress_as_a_fetch_does() {
    let r = TestRepo::new();
    fixtures::submodules(&r);
    let url = format!("file://{}", crate::platform::fs::to_git_path(r.root().join("theme-src")));
    r.git(&["config", "-f", ".gitmodules", "submodule.vendor/theme.url", &url]);
    let data = tempfile::tempdir().unwrap();
    let api = api(data.path());
    let id = open(&api, &r).await;
    let mut rx = api.subscribe();
    call(&api, "submoduleUpdate", json!({"repo": id, "worktree": wt(r.path()), "path": "vendor/theme"})).await.unwrap();
    let mut events = Vec::new();
    while let Ok(e) = rx.try_recv() {
        events.push(e);
    }
    let op = events.iter().find_map(|e| match e {
        AppEvent::OpStarted { op, kind: OpKind::Submodule, label, .. } if label == "update submodule vendor/theme" => {
            Some(*op)
        }
        _ => None,
    });
    let op = op.unwrap_or_else(|| panic!("no Submodule op: {events:?}"));
    assert!(
        events.iter().any(|e| matches!(e, AppEvent::OpProgress { op: o, percent: Some(_), .. } if *o == op)),
        "progress: {events:?}"
    );
    assert!(events.iter().any(|e| matches!(e, AppEvent::OpFinished { op: o, outcome: OpOutcome::Ok, .. } if *o == op)));
}

/// Cancel stops git (and the submodule's own hook it waits on), and says Cancelled.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_update_stops() {
    let r = TestRepo::new();
    fixtures::submodules(&r);
    r.git_in(&r.path().join("vendor/parser"), &["checkout", "-q", "HEAD~1"]);
    let hooks = r.root().join("hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    let started = r.root().join("checkout-started");
    let hook = hooks.join("post-checkout");
    std::fs::write(&hook, format!("#!/bin/sh\ntouch '{}'\nsleep 30\n", crate::platform::fs::to_git_path(&started)))
        .unwrap();
    crate::platform::fs::set_mode(&hook, 0o755).unwrap();
    let data = tempfile::tempdir().unwrap();
    let api = std::sync::Arc::new(api_with(data.path(), &[("core.hooksPath", hooks.to_str().unwrap())]));
    let id = open(&api, &r).await;
    let mut rx = api.subscribe();
    let (a2, w) = (api.clone(), wt(r.path()));
    let update = tokio::spawn(async move {
        call(&a2, "submoduleUpdate", json!({"repo": id, "worktree": w, "path": "vendor/parser"})).await
    });
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        while !started.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the update reached the submodule's checkout");
    let op = std::iter::from_fn(|| rx.try_recv().ok()).find_map(|e| match e {
        AppEvent::OpStarted { op, kind: OpKind::Submodule, .. } => Some(op),
        _ => None,
    });
    api.ops().cancel(op.expect("the op started"));
    let err = tokio::time::timeout(std::time::Duration::from_secs(10), update)
        .await
        .expect("stopped promptly")
        .unwrap()
        .unwrap_err();
    assert_eq!(err.kind, GbErrorKind::Cancelled, "{err:?}");
}

#[tokio::test]
async fn sync_copies_the_gitmodules_urls_into_the_config() {
    let r = TestRepo::new();
    fixtures::submodules(&r);
    let moved = r.root().join("parser-moved");
    std::fs::rename(r.root().join("parser-src"), &moved).unwrap();
    r.git(&["config", "-f", ".gitmodules", "submodule.vendor/parser.url", &moved.display().to_string()]);
    let data = tempfile::tempdir().unwrap();
    let api = api(data.path());
    let id = open(&api, &r).await;
    let done = call(&api, "submoduleSync", json!({"repo": id, "worktree": wt(r.path())})).await.unwrap();
    assert_eq!(done["outcome"]["command"], "git submodule sync --recursive");
    assert_eq!(r.git(&["config", "submodule.vendor/parser.url"]), moved.display().to_string());
    assert_eq!(
        r.git_in(&r.path().join("vendor/parser"), &["config", "remote.origin.url"]),
        moved.display().to_string()
    );
}

/// A local source as the submodule's URL; `protocol.file.allow` lets the test API clone it.
#[tokio::test]
async fn add_clones_the_submodule_and_stages_it() {
    let r = TestRepo::new();
    fixtures::submodules(&r);
    let source = lib_source(&r);
    let data = tempfile::tempdir().unwrap();
    let api = api(data.path());
    let id = open(&api, &r).await;
    let url = source.display().to_string();
    let done = call(
        &api,
        "submoduleAdd",
        json!({"repo": id, "worktree": wt(r.path()), "url": url, "path": "vendor/lib", "branch": "main"}),
    )
    .await
    .unwrap();
    assert_eq!(done["outcome"]["command"], format!("git submodule add -b main -- {url} vendor/lib"));
    assert_eq!(done["journal"]["undo"], serde_json::Value::Null, "not journaled");
    assert_eq!(head_in(&r, "vendor/lib"), Some(r.git_in(&source, &["rev-parse", "HEAD"])));
    assert_eq!(
        r.git(&["status", "--porcelain", "--", ".gitmodules", "vendor/lib"]),
        "M  .gitmodules\nA  vendor/lib",
        "both staged"
    );
    assert_eq!(r.git(&["config", "-f", ".gitmodules", "submodule.vendor/lib.branch"]), "main");

    for (params, why) in [
        (json!({"url": " "}), "no URL"),
        (json!({"url": url, "path": "../outside"}), "a path out of the worktree"),
        (json!({"url": url, "branch": "-x"}), "an option for a branch"),
    ] {
        let mut p = params.clone();
        p["repo"] = json!(id);
        p["worktree"] = json!(wt(r.path()));
        let err = call(&api, "submoduleAdd", p).await.unwrap_err();
        assert_eq!(err.kind, GbErrorKind::InvalidInput, "{why}: {err:?}");
    }
}

/// A source repository for Add, at `lib-src` beside the fixture's.
fn lib_source(r: &TestRepo) -> std::path::PathBuf {
    let source = r.root().join("lib-src");
    r.git_in(r.root(), &["init", "-q", "-b", "main", "lib-src"]);
    std::fs::write(source.join("lib.txt"), "lib\n").unwrap();
    r.git_in(&source, &["add", "-A"]);
    r.git_in(&source, &["commit", "-q", "-m", "Start the lib"]);
    source
}

/// git takes no submodule of the other object format: its own words say why.
#[tokio::test(flavor = "multi_thread")]
async fn a_submodule_of_another_hash_is_refused_with_gits_reason() {
    let [sha1, sha256] = TestRepo::both();
    sha1.commit("one");
    sha256.commit("one");
    for (r, other) in [(&sha1, &sha256), (&sha256, &sha1)] {
        let data = tempfile::tempdir().unwrap();
        let api = api_with(data.path(), &[]);
        let id = open(&api, r).await;
        let url = other.path().display().to_string();
        let add = json!({"repo": id, "worktree": wt(r.path()), "url": url, "path": "lib"});
        let e = call(&api, "submoduleAdd", add).await.unwrap_err();
        assert!(e.message == "cannot add a submodule of a different hash algorithm", "{e:?}");
    }
}

/// A `post-checkout` hook (run in the new clone) with `body`, through `core.hooksPath`.
#[cfg(unix)]
fn checkout_hook(r: &TestRepo, data: &std::path::Path, body: &str) -> crate::api::Api {
    let hooks = r.root().join("hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    let hook = hooks.join("post-checkout");
    std::fs::write(&hook, format!("#!/bin/sh\n{body}\n")).unwrap();
    crate::platform::fs::set_mode(&hook, 0o755).unwrap();
    api_with(data, &[("core.hooksPath", hooks.to_str().unwrap())])
}

/// Unlike Update, Add holds the write lock through its clone: git stages the submodule after
/// it, which a stage or discard meanwhile would meet on `index.lock`.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn add_holds_the_write_lock_through_its_clone() {
    let r = TestRepo::new();
    fixtures::submodules(&r);
    let url = lib_source(&r).display().to_string();
    let (started, go) = (r.root().join("clone-done"), r.root().join("go"));
    let (s, g) = (crate::platform::fs::to_git_path(&started), crate::platform::fs::to_git_path(&go));
    let data = tempfile::tempdir().unwrap();
    let api = std::sync::Arc::new(checkout_hook(
        &r,
        data.path(),
        &format!("touch '{s}'\nwhile [ ! -e '{g}' ]; do sleep 0.05; done"),
    ));
    let id = open(&api, &r).await;
    let w = api.repo_writes(&api.handle(id).unwrap());
    let (a2, wtp) = (api.clone(), wt(r.path()));
    let add = tokio::spawn(async move {
        call(&a2, "submoduleAdd", json!({"repo": id, "worktree": wtp, "url": url, "path": "vendor/lib"})).await
    });
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        while !started.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the add reached its clone's checkout");
    assert!(w.lock.try_lock().is_err(), "the add holds the write lock while it clones");
    std::fs::write(&go, "").unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(20), add).await.expect("finished").unwrap().unwrap();
    assert!(w.lock.try_lock().is_ok(), "released at the end");
    assert_eq!(r.git(&["status", "--porcelain", "--", ".gitmodules", "vendor/lib"]), "M  .gitmodules\nA  vendor/lib");
}

/// An add that stops after its clone (here `index.lock`, held outside GitVolt, when git
/// stages it) leaves nothing behind: no checkout, no repository in `.git/modules`, no config.
#[cfg(unix)]
#[tokio::test]
async fn a_failed_add_leaves_nothing_behind() {
    let r = TestRepo::new();
    fixtures::submodules(&r);
    let url = lib_source(&r).display().to_string();
    let lock = r.path().join(".git/index.lock");
    let data = tempfile::tempdir().unwrap();
    let api = checkout_hook(&r, data.path(), &format!("touch '{}'", crate::platform::fs::to_git_path(&lock)));
    let id = open(&api, &r).await;
    let gitmodules = std::fs::read(r.path().join(".gitmodules")).unwrap();
    call(&api, "submoduleAdd", json!({"repo": id, "worktree": wt(r.path()), "url": url, "path": "vendor/lib"}))
        .await
        .unwrap_err();
    std::fs::remove_file(&lock).unwrap();
    assert!(!r.path().join("vendor/lib").exists(), "no checkout");
    assert!(!r.path().join(".git/modules/vendor/lib").exists(), "no repository");
    assert_eq!(r.try_git(&["config", "--local", "--get-regexp", "^submodule\\.vendor/lib\\."]).ok(), None, "no config");
    assert_eq!(std::fs::read(r.path().join(".gitmodules")).unwrap(), gitmodules);
    assert_eq!(r.git(&["status", "--porcelain"]), "", "nothing to show");
    assert!(r.path().join("vendor/parser/part_0.txt").exists(), "the other submodules stay");
}

/// `repoChanged`'s kinds for each write `f` makes.
async fn announced(api: &crate::api::Api, f: impl std::future::Future<Output = ()>) -> Vec<crate::events::ChangeKind> {
    let mut rx = api.subscribe();
    f.await;
    std::iter::from_fn(|| rx.try_recv().ok())
        .flat_map(|e| match e {
            AppEvent::RepoChanged { kinds, .. } => kinds,
            _ => Vec::new(),
        })
        .collect()
}

#[tokio::test]
async fn remove_takes_out_the_checkout_gitlink_and_gitmodules_entry() {
    use crate::events::ChangeKind;
    let r = TestRepo::new();
    fixtures::submodules(&r);
    let data = tempfile::tempdir().unwrap();
    let api = api(data.path());
    let id = open(&api, &r).await;
    call(&api, "sidebar", json!({"repo": id})).await.unwrap();
    // A write that leaves the submodules as the sidebar listed them doesn't say `submodules`.
    let kinds = announced(&api, async {
        call(&api, "submoduleSync", json!({"repo": id, "worktree": wt(r.path())})).await.map(drop).unwrap()
    })
    .await;
    assert!(kinds.contains(&ChangeKind::Config) && !kinds.contains(&ChangeKind::Submodules), "{kinds:?}");
    let mut done = serde_json::Value::Null;
    let kinds = announced(&api, async {
        done = call(&api, "submoduleRemove", json!({"repo": id, "worktree": wt(r.path()), "path": "vendor/parser"}))
            .await
            .unwrap()
    })
    .await;
    assert!(kinds.contains(&ChangeKind::Submodules), "the sidebar's Submodules panel reloads: {kinds:?}");
    assert_eq!(done["outcome"]["command"], "git rm -- vendor/parser");
    assert!(!r.path().join("vendor/parser").exists(), "the checkout is gone");
    assert_eq!(r.git(&["status", "--porcelain"]), "M  .gitmodules\nD  vendor/parser");
    assert!(r.path().join(".git/modules/vendor/parser").is_dir(), "its repository stays, commits and all");
    let err = call(&api, "submoduleRemove", json!({"repo": id, "worktree": wt(r.path()), "path": "README.md"}))
        .await
        .unwrap_err();
    assert_eq!(err.kind, GbErrorKind::InvalidInput, "{err:?}");
}

/// A checkout with changes of its own: git refuses, and nothing is removed.
#[tokio::test]
async fn remove_refuses_a_submodule_with_changes_inside() {
    let r = TestRepo::new();
    fixtures::submodules(&r);
    std::fs::write(r.path().join("vendor/parser/part_0.txt"), "edited\n").unwrap();
    let data = tempfile::tempdir().unwrap();
    let api = api(data.path());
    let id = open(&api, &r).await;
    call(&api, "submoduleRemove", json!({"repo": id, "worktree": wt(r.path()), "path": "vendor/parser"}))
        .await
        .unwrap_err();
    assert_eq!(std::fs::read_to_string(r.path().join("vendor/parser/part_0.txt")).unwrap(), "edited\n");
    assert_eq!(r.git(&["status", "--porcelain", "--", ".gitmodules"]), "");
}
