use super::*;

#[tokio::test]
async fn the_write_guard_decides_and_none_allows_everything() {
    let r = TestRepo::new();
    let common = r.path().join(".git");
    assert!(api().check_write(&common).is_ok(), "no guard: the app");
    let guarded =
        api().with_write_guard(Arc::new(|_: &Path| Err(GbError::new(GbErrorKind::InvalidInput, FIXTURE_ONLY))));
    let err = guarded.check_write(&common).unwrap_err();
    assert_eq!(
        (err.kind, err.message.as_str()),
        (GbErrorKind::InvalidInput, "writes are limited to fixture repositories")
    );
}

/// An unverified signature (a good one from a key that isn't trusted yet) is looked at again
/// after a while, as an unknown key is, so trusting the key shows without a restart.
#[test]
fn only_settled_signature_statuses_are_cached() {
    use crate::payload::SignatureKind;
    for kind in [SignatureKind::Verified, SignatureKind::Bad, SignatureKind::Expired, SignatureKind::Unsigned] {
        assert!(crate::signature::settled(kind), "{kind:?}");
    }
    for kind in [SignatureKind::Unverified, SignatureKind::UnknownKey] {
        assert!(!crate::signature::settled(kind), "{kind:?}");
    }
}

#[tokio::test]
async fn open_then_graph() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let api = api();
    let opened =
        api.dispatch(req(serde_json::json!({"method": "openRepo", "params": {"path": r.path()}}))).await.unwrap();
    assert_eq!(opened["name"], "repo");
    let id = opened["id"].as_u64().unwrap();
    let sub = r.path().join("sub");
    std::fs::create_dir(&sub).unwrap();
    let again = api.dispatch(req(serde_json::json!({"method": "openRepo", "params": {"path": sub}}))).await.unwrap();
    assert_eq!(again["id"].as_u64().unwrap(), id, "same repo reuses its id");
    let graph =
        api.dispatch(req(serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null}}))).await.unwrap();
    assert_eq!(graph["rows"].as_array().unwrap().len(), 10);
    assert_eq!(graph["rows"][0]["kind"], "wip", "the open worktree's WIP is row 0");
}

#[tokio::test]
async fn not_a_repo_is_not_found() {
    let dir = tempfile::tempdir().unwrap();
    let err = api()
        .dispatch(req(serde_json::json!({"method": "openRepo", "params": {"path": dir.path()}})))
        .await
        .unwrap_err();
    assert_eq!(err.kind, GbErrorKind::NotFound);
    assert!(err.message.starts_with("Not a git repository"));
}

/// git's ownership check (`safe.directory`) applies as it does in a terminal: a repository
/// owned by another user doesn't open, unless the user's own git config lists it as safe.
/// GitVolt never overrides it. (`GIT_TEST_ASSUME_DIFFERENT_OWNER` is git's own way to test
/// this without a second user.)
#[cfg(unix)] // file ownership by uid (safe.directory)
#[tokio::test]
async fn a_repo_owned_by_another_user_is_refused_as_git_refuses_it() {
    let r = TestRepo::new();
    r.commit("a");
    let other_owner = |global: &str| {
        let mut env = isolated_git_env();
        env.retain(|(k, _)| k != "GIT_CONFIG_GLOBAL");
        env.push(("GIT_CONFIG_GLOBAL".into(), global.into()));
        env.push(("GIT_TEST_ASSUME_DIFFERENT_OWNER".into(), "1".into()));
        Api::new(GitCli::new(Arc::new(CommandLog::new(100))).with_env(env), None)
    };
    let open = |api: Api| {
        let path = r.path().to_path_buf();
        async move { api.dispatch(req(serde_json::json!({"method": "openRepo", "params": {"path": path}}))).await }
    };
    let err = open(other_owner("/dev/null")).await.unwrap_err();
    assert!(err.message.contains("dubious ownership"), "{}", err.message);
    let dir = tempfile::tempdir().unwrap();
    let global = dir.path().join("gitconfig");
    std::fs::write(
        &global,
        format!("[safe]\n\tdirectory = {}\n", crate::platform::fs::canonicalize(r.path()).unwrap().display()),
    )
    .unwrap();
    assert!(open(other_owner(global.to_str().unwrap())).await.is_ok(), "listed in the user's safe.directory");
}

#[tokio::test]
async fn bare_repo_is_invalid_input() {
    let dir = tempfile::tempdir().unwrap();
    let out = std::process::Command::new("git")
        .args(["init", "-q", "--bare", "-b", "main"])
        .arg(dir.path())
        .envs(isolated_git_env())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let err = api()
        .dispatch(req(serde_json::json!({"method": "openRepo", "params": {"path": dir.path()}})))
        .await
        .unwrap_err();
    assert_eq!(err.kind, GbErrorKind::InvalidInput);
}

#[tokio::test]
async fn unknown_repo_id_is_invalid_input() {
    let err = api()
        .dispatch(req(serde_json::json!({"method": "graph", "params": {"repo": 99, "limit": null}})))
        .await
        .unwrap_err();
    assert_eq!(err.kind, GbErrorKind::InvalidInput);
}

/// A path forwarded before anyone listens is still there for the UI's boot-time take,
/// and each one is taken once.
#[tokio::test]
async fn forwarded_paths_wait_for_take_open_requests_and_are_taken_once() {
    let api = api();
    api.request_open("/a".into());
    let mut events = api.subscribe();
    api.request_open("/b".into());
    assert_eq!(events.recv().await.unwrap(), AppEvent::OpenRequested { path: "/b".into() });
    let take = || api.dispatch(req(serde_json::json!({"method": "takeOpenRequests"})));
    assert_eq!(take().await.unwrap(), serde_json::json!(["/a", "/b"]));
    assert_eq!(take().await.unwrap(), serde_json::json!([]));
    for i in 0..MAX_OPEN_REQUESTS + 2 {
        api.request_open(format!("/r{i}"));
    }
    let kept = take().await.unwrap();
    assert_eq!(kept.as_array().unwrap().len(), MAX_OPEN_REQUESTS);
    assert_eq!(kept[0], "/r2", "the oldest go first");
}

#[tokio::test]
async fn state_round_trips_through_dispatch() {
    let api = api();
    let st = api.dispatch(req(serde_json::json!({"method": "loadState"}))).await.unwrap();
    assert_eq!(st["profile"]["id"], "default");
    let mut profile = st["profile"].clone();
    profile["tabs"] = serde_json::json!([{"id": "t1", "kind": "repo", "path": "/r", "alias": null}]);
    api.dispatch(req(serde_json::json!({"method": "saveProfile", "params": {"profile": profile}}))).await.unwrap();
    let st = api.dispatch(req(serde_json::json!({"method": "loadState"}))).await.unwrap();
    assert_eq!(st["profile"]["tabs"][0]["path"], "/r");
    let mut settings = st["settings"].clone();
    settings["fetchIntervalSecs"] = serde_json::json!(0);
    api.dispatch(req(serde_json::json!({"method": "saveSettings", "params": {"settings": settings}}))).await.unwrap();
    assert_eq!(api.store().state().settings.fetch_interval_secs, 0);
    let made = api
        .dispatch(req(serde_json::json!({"method": "createProfile", "params": {"name": "Work", "color": "#f00"}})))
        .await
        .unwrap();
    let switched =
        api.dispatch(req(serde_json::json!({"method": "switchProfile", "params": {"id": made["id"]}}))).await.unwrap();
    assert_eq!(switched["profile"]["name"], "Work");
    assert_eq!(switched["profiles"].as_array().unwrap().len(), 2);
    api.dispatch(req(serde_json::json!({"method": "switchProfile", "params": {"id": "default"}}))).await.unwrap();
    let left =
        api.dispatch(req(serde_json::json!({"method": "deleteProfile", "params": {"id": made["id"]}}))).await.unwrap();
    assert_eq!(left, serde_json::json!([{"id": "default", "name": "Default", "color": "#4d88ff"}]));
}

#[tokio::test]
async fn profile_extra_gitconfig_reaches_git_commands() {
    let r = TestRepo::new();
    r.commit("a");
    let inc = r.root().join("work.gitconfig");
    std::fs::write(&inc, "[gitvolt]\n\tprobe = work\n").unwrap();
    let api = api();
    let mut p = api.store().active_profile();
    p.extra_gitconfig = Some(inc.display().to_string());
    api.dispatch(req(serde_json::json!({"method": "saveProfile", "params": {"profile": p}}))).await.unwrap();
    let out = api.cli.run(crate::git::GitInvocation::new(r.path(), ["config", "gitvolt.probe"])).await.unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "work");
    // A blank path is no include at all; switching to a profile without one drops it.
    p.extra_gitconfig = Some("  ".into());
    api.dispatch(req(serde_json::json!({"method": "saveProfile", "params": {"profile": p}}))).await.unwrap();
    assert_eq!(api.cli.include_path(), None);
    p.extra_gitconfig = Some(inc.display().to_string());
    api.dispatch(req(serde_json::json!({"method": "saveProfile", "params": {"profile": p}}))).await.unwrap();
    let made = api
        .dispatch(req(serde_json::json!({"method": "createProfile", "params": {"name": "Plain", "color": "#0f0"}})))
        .await
        .unwrap();
    api.dispatch(req(serde_json::json!({"method": "switchProfile", "params": {"id": made["id"]}}))).await.unwrap();
    assert!(api.cli.run(crate::git::GitInvocation::new(r.path(), ["config", "gitvolt.probe"])).await.is_err());
    api.dispatch(req(serde_json::json!({"method": "switchProfile", "params": {"id": "default"}}))).await.unwrap();
    assert_eq!(api.cli.include_path(), Some(inc.clone()));
    // A store opened with an active profile that has one applies it at once.
    let other =
        super::super::Api::new(GitCli::new(Arc::new(CommandLog::new(10))), None).with_store(api.store().clone());
    assert_eq!(other.cli.include_path(), Some(inc));
}

#[tokio::test]
async fn shell_data_requests_dispatch() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let api = api();
    let id = open(&api, &r).await;
    let s = api.dispatch(req(serde_json::json!({"method": "sidebar", "params": {"repo": id}}))).await.unwrap();
    assert!(s["locals"].as_array().unwrap().iter().any(|b| b["name"] == "main" && b["isHead"] == true));
    assert_eq!(s["remotes"][0]["name"], "origin");
    let lp = api
        .dispatch(req(
            serde_json::json!({"method": "lastPush", "params": {"repo": id, "remoteRef": "refs/remotes/origin/main"}}),
        ))
        .await
        .unwrap();
    assert_eq!(lp["kind"], "push");
    let bad = api
        .dispatch(req(
            serde_json::json!({"method": "lastPush", "params": {"repo": id, "remoteRef": "../../etc/passwd"}}),
        ))
        .await
        .unwrap_err();
    assert_eq!(bad.kind, GbErrorKind::InvalidInput);
    let info = api.dispatch(req(serde_json::json!({"method": "repoInfo", "params": {"repo": id}}))).await.unwrap();
    assert_eq!(info["remotes"][0]["name"], "origin");
    assert!(info["mainWorktree"].is_null());
    let before = api.command_log().entries().len();
    let app = api.dispatch(req(serde_json::json!({"method": "appInfo"}))).await.unwrap();
    assert_eq!(app["appVersion"], env!("CARGO_PKG_VERSION"));
    assert!(app["gitVersion"].as_str().unwrap().starts_with('2'));
    assert_eq!(api.command_log().entries().len(), before, "the git version is the one openRepo cached");
}

#[tokio::test]
async fn graph_accepts_a_pin_choice() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let api = api();
    let id = open(&api, &r).await;
    let graph = |pin: serde_json::Value| {
        req(serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null, "pin": pin}}))
    };
    let auto = api.dispatch(graph(serde_json::json!({"kind": "auto"}))).await.unwrap();
    assert_eq!(auto["pinnedRefs"], serde_json::json!(["refs/heads/main", "refs/remotes/origin/main"]));
    assert_eq!(
        api.dispatch(graph(serde_json::json!({"kind": "off"}))).await.unwrap()["pinnedRefs"],
        serde_json::json!([])
    );
    let hotfix = api.dispatch(graph(serde_json::json!({"kind": "ref", "name": "refs/heads/hotfix"}))).await.unwrap();
    assert_eq!(hotfix["pinnedRefs"], serde_json::json!(["refs/heads/hotfix"]), "no upstream: alone");
    let absent =
        api.dispatch(req(serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null}}))).await.unwrap();
    assert_eq!(absent["pinnedRefs"], auto["pinnedRefs"], "no pin is the default trunk");
}

// --- branch presets ---
#[tokio::test]
async fn graph_with_a_view_still_answers() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let api = api();
    let id = open(&api, &r).await;
    let view = serde_json::json!({"rules": [], "otherwise": "show", "foldMerged": false, "ghostLines": false});
    let plain =
        api.dispatch(req(serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null}}))).await.unwrap();
    assert!(plain.get("view").is_none(), "All's payload has no view");
    let viewed = api
        .dispatch(req(serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null, "view": view}})))
        .await
        .unwrap();
    assert_eq!(viewed["rows"], plain["rows"]);
    let login = r.git(&["rev-parse", "feature/login"]);
    let owner = api.dispatch(req(serde_json::json!({"method": "graphHiddenOwner", "params": {"repo": id, "limit": null, "view": view, "sha": login}}))).await.unwrap();
    assert!(owner.is_null(), "a row has no hidden owner: {owner}");
    let stale = api.dispatch(req(serde_json::json!({"method": "graphReveal", "params": {"repo": id, "limit": null, "view": view, "key": "branch:no-such-branch", "below": true}}))).await.unwrap();
    assert!(stale.is_null(), "a stale key reveals nothing: {stale}");
    let preview = api
        .dispatch(req(
            serde_json::json!({"method": "branchPresetPreview", "params": {"repo": id, "limit": null, "view": view}}),
        ))
        .await
        .unwrap();
    assert!(preview["shown"].is_number(), "{preview}");
    let bad = api.dispatch(req(serde_json::json!({"method": "graphReveal", "params": {"repo": id, "limit": null, "active": "/nonexistent", "view": view, "key": "branch:x", "below": false}}))).await;
    assert!(bad.is_err(), "active is checked as for graph");
}
// --- end branch presets ---

#[tokio::test]
async fn save_export_writes_into_the_picked_folder_and_never_overwrites() {
    async fn call(api: &Api, name: &str, contents: &str) -> Result<serde_json::Value, GbError> {
        api.dispatch(req(
            serde_json::json!({"method": "saveExport", "params": {"suggestedName": name, "contents": contents}}),
        ))
        .await
    }
    let dir = tempfile::tempdir().unwrap();
    let pick = dir.path().to_path_buf();
    let api = api().with_folder_picker(Arc::new(move |_: Option<&Path>| Some(pick.clone())));
    let first = call(&api, "theme.json", "{\"a\":1}").await.unwrap();
    assert_eq!(first, dir.path().join("theme.json").display().to_string());
    assert_eq!(std::fs::read_to_string(dir.path().join("theme.json")).unwrap(), "{\"a\":1}");
    let second = call(&api, "theme.json", "{\"a\":2}").await.unwrap();
    assert_eq!(second, dir.path().join("theme (2).json").display().to_string());
    assert_eq!(
        std::fs::read_to_string(dir.path().join("theme.json")).unwrap(),
        "{\"a\":1}",
        "the first file is untouched"
    );
    for bad in ["../x.json", "a/b.json", "a\\b.json", ""] {
        assert!(call(&api, bad, "{}").await.is_err(), "{bad}");
    }
    assert!(call(&api, "big.json", &"x".repeat(1024 * 1024 + 1)).await.is_err());
    let nothing = api.with_folder_picker(Arc::new(|_: Option<&Path>| None));
    assert!(call(&nothing, "none.json", "{}").await.unwrap().is_null());
    assert!(!dir.path().join("none.json").exists());
}

#[tokio::test]
async fn pick_folder_scan_repos_and_suggest_repos_folder_dispatch() {
    let api = api();
    assert!(
        api.dispatch(req(serde_json::json!({"method": "pickFolder", "params": {"start": null}})))
            .await
            .unwrap()
            .is_null(),
        "no picker: nothing picked"
    );
    let asked: Arc<Mutex<Vec<Option<PathBuf>>>> = Arc::default();
    let sink = asked.clone();
    let api = api.with_folder_picker(Arc::new(move |start: Option<&Path>| {
        sink.lock().unwrap().push(start.map(Path::to_path_buf));
        Some(PathBuf::from("/picked/here"))
    }));
    // An absolute start, as this OS spells one (`/start` isn't one on Windows).
    let start = if cfg!(windows) { r"C:\start" } else { "/start" };
    let picked =
        api.dispatch(req(serde_json::json!({"method": "pickFolder", "params": {"start": start}}))).await.unwrap();
    assert_eq!(picked, "/picked/here");
    assert_eq!(*asked.lock().unwrap(), [Some(PathBuf::from(start))]);

    let home = tempfile::tempdir().unwrap();
    let api = api.with_home(Some(home.path().to_path_buf()));
    let suggest = || req(serde_json::json!({"method": "suggestReposFolder"}));
    assert!(api.dispatch(suggest()).await.unwrap().is_null(), "no ~/repos yet");
    let repos = home.path().join("repos");
    TestRepo::init_at(&repos.join("one")).commit("a");
    assert_eq!(api.dispatch(suggest()).await.unwrap(), repos.display().to_string());

    let scan =
        |refresh: bool| req(serde_json::json!({"method": "scanRepos", "params": {"root": repos, "refresh": refresh}}));
    assert_eq!(api.dispatch(scan(false)).await.unwrap().as_array().unwrap().len(), 1);
    TestRepo::init_at(&repos.join("two")).commit("b");
    assert_eq!(api.dispatch(scan(false)).await.unwrap().as_array().unwrap().len(), 1, "cached per root");
    assert_eq!(api.dispatch(scan(true)).await.unwrap().as_array().unwrap().len(), 2, "refresh rescans");
    let rel = api
        .dispatch(req(serde_json::json!({"method": "scanRepos", "params": {"root": "relative", "refresh": false}})))
        .await
        .unwrap_err();
    assert_eq!(rel.kind, GbErrorKind::InvalidInput);
}

#[tokio::test]
async fn scan_folders_merges_dedupes_and_skips_bad_folders() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    TestRepo::init_at(&a.path().join("one")).commit("a");
    TestRepo::init_at(&b.path().join("two")).commit("b");
    let api = api();
    let scan = |roots: serde_json::Value| {
        req(serde_json::json!({"method": "scanFolders", "params": {"roots": roots, "refresh": false}}))
    };
    let got = api
        .dispatch(scan(serde_json::json!([a.path(), b.path(), a.path(), "relative", "/no/such/dir"])))
        .await
        .unwrap();
    assert_eq!(got.as_array().unwrap().len(), 2, "{got}");
    assert!(api.dispatch(scan(serde_json::json!([]))).await.unwrap().as_array().unwrap().is_empty());
}

#[tokio::test]
async fn wip_counts_reads_a_repository_that_isnt_open_and_says_so_of_what_git_cant() {
    let (changed, clean, plain) = (TestRepo::new(), TestRepo::new(), tempfile::tempdir().unwrap());
    changed.write("a.txt", "a\n");
    changed.git(&["add", "a.txt"]);
    changed.commit("a");
    changed.write("a.txt", "b\n");
    changed.write("new/one.txt", "1\n");
    changed.write("new/two.txt", "2\n");
    clean.commit("c");
    let api = api();
    let read = |path: &std::path::Path| {
        api.dispatch(req(serde_json::json!({"method": "wipCounts", "params": {"path": path}})))
    };
    let counts = |modified: u32, added: u32| serde_json::json!({"modified": modified, "added": added, "deleted": 0, "renamed": 0, "conflicted": 0});
    assert_eq!(read(changed.path()).await.unwrap(), counts(1, 2));
    assert_eq!(read(clean.path()).await.unwrap(), counts(0, 0));
    let inside = changed.path().join("new"); // git itself would answer for the repository it's in
    for bad in [plain.path(), &inside, "/no/such/dir".as_ref(), "relative".as_ref()] {
        assert!(read(bad).await.is_err(), "{}", bad.display());
    }
}

#[tokio::test]
async fn worktree_at_names_the_worktree_a_folder_is_in_and_opens_nothing() {
    let (r, plain) = (TestRepo::new(), tempfile::tempdir().unwrap());
    r.write("src/a.txt", "a\n");
    r.commit("a");
    let linked = plain.path().join("linked");
    r.git(&["worktree", "add", "-q", "--detach", &linked.to_string_lossy()]);
    let api = api();
    let at = |path: &std::path::Path| {
        api.dispatch(req(serde_json::json!({"method": "worktreeAt", "params": {"path": path}})))
    };
    let root = |path: &std::path::Path| serde_json::json!(crate::platform::fs::canonicalize(path).unwrap());
    assert_eq!(at(&r.path().join("src")).await.unwrap(), root(r.path()));
    assert_eq!(at(&linked).await.unwrap(), root(&linked), "a linked one as itself");
    assert!(at(plain.path()).await.is_err());
    assert!(api.repos.lock().unwrap().is_empty());
}

#[cfg(unix)] // /bin/echo and /bin/sh as editors
#[tokio::test]
async fn the_custom_editor_template_opens_through_the_launcher() {
    let r = TestRepo::new();
    fixtures::details(&r);
    let (api, launches) = with_openers(api());
    let id = open(&api, &r).await;
    let wt = crate::platform::fs::canonicalize(r.path()).unwrap();
    let open_custom = |line: Option<u32>| {
        req(
            serde_json::json!({"method": "openIn", "params": {"repo": id, "worktree": wt, "path": "src/app.php", "line": line, "opener": "custom"}}),
        )
    };
    assert_eq!(
        api.dispatch(open_custom(None)).await.unwrap_err().kind,
        GbErrorKind::InvalidInput,
        "no custom command set"
    );
    let mut p = api.store().active_profile();
    p.editor = Some(crate::settings::EditorChoice::Custom {
        template: "/bin/echo --goto {file}:{line} --project {repo}".into(),
    });
    api.store().save_profile(p.clone()).unwrap();
    api.dispatch(open_custom(Some(7))).await.unwrap();
    let file = wt.join("src/app.php").display().to_string();
    assert_eq!(
        argv(launches.lock().unwrap().last().unwrap()),
        ["/bin/echo", "--goto", &format!("{file}:7"), "--project", &wt.display().to_string()]
    );
    // The repo's own editor wins over the profile's.
    p.repos.insert(
        wt.display().to_string(),
        crate::settings::RepoSettings {
            editor: Some(crate::settings::EditorChoice::Custom { template: "/bin/echo {file}".into() }),
            ..Default::default()
        },
    );
    api.store().save_profile(p.clone()).unwrap();
    api.dispatch(open_custom(None)).await.unwrap();
    assert_eq!(argv(launches.lock().unwrap().last().unwrap()), ["/bin/echo", &file]);
    // The same path checks as any editor, and the template guard.
    let escape = req(
        serde_json::json!({"method": "openIn", "params": {"repo": id, "worktree": wt, "path": "../x", "line": null, "opener": "custom"}}),
    );
    assert_eq!(api.dispatch(escape).await.unwrap_err().kind, GbErrorKind::InvalidInput);
    p.repos.clear();
    p.editor = Some(crate::settings::EditorChoice::Custom { template: "/bin/sh -c 'vim {file}'".into() });
    api.store().save_profile(p.clone()).unwrap();
    assert_eq!(api.dispatch(open_custom(None)).await.unwrap_err().kind, GbErrorKind::InvalidInput);
    p.editor = Some(crate::settings::EditorChoice::Opener { id: "vscode".into() });
    api.store().save_profile(p).unwrap();
    assert_eq!(
        api.dispatch(open_custom(None)).await.unwrap_err().kind,
        GbErrorKind::InvalidInput,
        "the editor is an opener, not a custom command"
    );
    assert_eq!(launches.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn auth_answer_and_cancel_op_dispatch() {
    let api = api();
    let answer =
        |prompt: u64| req(serde_json::json!({"method": "authAnswer", "params": {"prompt": prompt, "answer": "x"}}));
    assert_eq!(api.dispatch(answer(1)).await.unwrap_err().kind, GbErrorKind::InvalidInput, "no askpass yet");
    assert!(
        api.dispatch(req(serde_json::json!({"method": "cancelOp", "params": {"op": 42}}))).await.unwrap().is_null(),
        "unknown ids are ignored"
    );
    let op = api.ops().begin(crate::events::OpKind::Fetch, None, true);
    api.dispatch(req(serde_json::json!({"method": "cancelOp", "params": {"op": op.id}}))).await.unwrap();
    assert!(op.cancel.is_cancelled());
    assert!(api.net_env(op.id).is_empty(), "no askpass: no askpass environment");
    assert!(api.connect_prompts(true).is_none(), "nor for a remote agent's ssh");
    let dir = tempfile::tempdir().unwrap();
    api.start_askpass(dir.path(), "/bin/false".into()).await.unwrap();
    let first = api.askpass().unwrap().socket_path().to_path_buf();
    api.start_askpass(dir.path(), "/bin/true".into()).await.unwrap();
    assert_eq!(api.askpass().unwrap().socket_path(), first, "started once");
    assert_eq!(api.dispatch(answer(1)).await.unwrap_err().kind, GbErrorKind::InvalidInput, "no such prompt");
    let env = api.net_env(op.id);
    assert!(env.iter().any(|(k, v)| k == crate::askpass::ENV_OP && *v == *op.id.to_string()));
    // ssh starting a remote agent: its prompts come under an interactive op of their own, while the guard lives.
    let (guard, env) = api.connect_prompts(true).expect("askpass runs");
    assert!(api.ops().get(guard.id).is_some_and(|o| o.interactive && o.refuses_host_keys()));
    let (unasked, _) = api.connect_prompts(false).expect("askpass runs");
    assert!(!unasked.interactive, "a reconnect no one asked for never prompts");
    drop(unasked);
    assert!(env.iter().any(|(k, v)| k == "SSH_ASKPASS_REQUIRE" && v == "force"), "{env:?}");
    assert!(env.iter().any(|(k, v)| k == crate::askpass::ENV_OP && *v == *guard.id.to_string()));
    let connecting = guard.id;
    drop(guard);
    assert!(api.ops().get(connecting).is_none(), "a prompt after the start is denied");
    assert!(
        !env.iter().any(|(k, _)| k == "GCM_INTERACTIVE"),
        "a user-started op may prompt through a credential manager"
    );
    // A GitVolt-started op never prompts, not even through Git Credential Manager's own UI.
    let background = api.ops().begin(crate::events::OpKind::Fetch, Some(1), false);
    let env = api.net_env(background.id);
    assert!(env.iter().any(|(k, v)| k == "GCM_INTERACTIVE" && v == "never"), "{env:?}");
    assert!(
        super::super::Api::new(GitCli::new(Arc::new(CommandLog::new(10))), None).net_env(background.id).is_empty(),
        "an op this Api doesn't know"
    );
    let plain = super::api();
    let bg = plain.ops().begin(crate::events::OpKind::Fetch, Some(1), false);
    assert_eq!(plain.net_env(bg.id), vec![("GCM_INTERACTIVE".into(), "never".into())], "even without askpass");
}

#[tokio::test]
async fn commit_message_is_loaded_on_demand() {
    let r = TestRepo::new();
    fixtures::long_labels(&r);
    let api = api();
    let id = api.dispatch(req(serde_json::json!({"method": "openRepo", "params": {"path": r.path()}}))).await.unwrap()
        ["id"]
        .as_u64()
        .unwrap();
    let root = r.git(&["rev-list", "--max-parents=0", "HEAD"]);
    let m = api
        .dispatch(req(serde_json::json!({"method": "commitMessage", "params": {"repo": id, "id": root}})))
        .await
        .unwrap();
    assert_eq!(
        m,
        serde_json::json!({"id": root, "summary": "Initial commit", "body": "With a body line\n\nA second paragraph,\nwrapped over two lines."})
    );
    let graph =
        api.dispatch(req(serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null}}))).await.unwrap();
    assert!(graph["rows"][0].get("body").is_none(), "graph rows don't carry full bodies");
    let err = api
        .dispatch(req(serde_json::json!({"method": "commitMessage", "params": {"repo": id, "id": r.made_up_oid('1')}})))
        .await
        .unwrap_err();
    assert_eq!(err.kind, GbErrorKind::NotFound);
}

#[tokio::test]
async fn queue_requests_dispatch() {
    let r = TestRepo::new();
    r.commit("c");
    let api = api();
    let id = open(&api, &r).await;
    let w = api.repo_writes(&api.handle(id as u32).unwrap());
    let a = w.queue.enqueue("a", crate::events::OpKind::Commit, 1);
    let b = w.queue.enqueue("b", crate::events::OpKind::Commit, 2);
    let c = w.queue.enqueue("c", crate::events::OpKind::Commit, 3);
    let state = api.dispatch(req(serde_json::json!({"method": "queueState", "params": {"repo": id}}))).await.unwrap();
    assert_eq!(state["queued"].as_array().unwrap().len(), 3);
    let b_id = state["queued"][1]["id"].as_u64().unwrap();
    assert_eq!(
        api.dispatch(req(serde_json::json!({"method": "queueRemove", "params": {"repo": id, "id": b_id}})))
            .await
            .unwrap(),
        true
    );
    w.queue.turn(a).await.unwrap().finish(Some(&GbError::other("boom")), &[]);
    assert!(w.queue.state().stopped.is_some());
    api.dispatch(req(serde_json::json!({"method": "queueResume", "params": {"repo": id}}))).await.unwrap();
    assert!(w.queue.state().stopped.is_none());
    api.dispatch(req(serde_json::json!({"method": "queueClear", "params": {"repo": id}}))).await.unwrap();
    assert_eq!(w.queue.state(), crate::write::types::QueueStatePayload::default());
    drop((b, c));
}

/// Every method has its reply type in `RequestReplies`, under the name serde gives it: the
/// router's exhaustive match makes a row per variant, and this holds ts-rs's camelCase to serde's,
/// which the UI's `ReplyOf<method>` relies on.
#[test]
fn every_request_declares_its_reply() {
    let cfg = ts_rs::Config::default();
    let names = |decl: String, pattern: &str| -> std::collections::BTreeSet<String> {
        regex::Regex::new(pattern).unwrap().captures_iter(&decl).map(|c| c[1].to_string()).collect()
    };
    let methods = names(Request::decl(&cfg), r#""method": "(\w+)""#);
    let replies = names(crate::api::router::RequestReplies::decl(&cfg), r"[{,] (\w+): ");
    assert!(methods.len() > 100, "{methods:?}");
    assert_eq!(methods, replies);
}

/// The remote agent's core refuses what only the desktop app serves (the router's
/// `#[cfg(feature = "desktop")]` rows), by name, and serves the rest.
#[tokio::test]
async fn a_remote_agents_core_refuses_the_desktops_requests() {
    let desktop = |j: serde_json::Value| req(j).desktop_only();
    assert!(desktop(serde_json::json!({"method": "forgeMrList", "params": {"repo": 1, "filter": "all"}})));
    assert!(desktop(serde_json::json!({"method": "loadState"})));
    assert!(desktop(serde_json::json!({"method": "fontFamilies", "params": {"refresh": false}})));
    assert!(!desktop(serde_json::json!({"method": "openRepo", "params": {"path": "/r"}})));
    assert!(!desktop(serde_json::json!({"method": "commandLog"})));
    assert!(!desktop(serde_json::json!({"method": "mergeBase", "params": {"repo": 1, "a": "x", "b": "y"}})));

    let r = TestRepo::new();
    r.commit("Initial commit");
    let agent = api().as_remote_agent();
    let err = agent.dispatch(req(serde_json::json!({"method": "loadState"}))).await.unwrap_err();
    assert_eq!(
        (err.kind, err.message.as_str()),
        (GbErrorKind::InvalidInput, "loadState isn't served by the remote agent: it runs in the app")
    );
    assert!(open(&agent, &r).await > 0);
    assert!(api().dispatch(req(serde_json::json!({"method": "loadState"}))).await.is_ok(), "the app serves it");
}

/// A `Request` serializes as it's read, `{method, params}`, so the app can send one to a remote agent: what's read
/// back is the same request. A secret never goes out: its field is left out.
#[test]
fn requests_serialize_as_they_are_read_and_never_with_a_secret() {
    for json in [
        serde_json::json!({"method": "openRepo", "params": {"path": "/r"}}),
        serde_json::json!({"method": "graph", "params": {"repo": 2, "limit": 2000, "since": 7, "pin": {"kind": "off"}}}),
        serde_json::json!({"method": "fileList", "params": {"repo": 2, "spec": {"kind": "wip", "worktree": "/w", "staged": true}}}),
        serde_json::json!({"method": "commandLog"}),
        serde_json::json!({"method": "forgeFacts", "params": {"repo": 2, "ask": {"fact": "badgeRefs", "refs": ["refs/remotes/origin/a"]}}}),
        serde_json::json!({"method": "discard", "params": {"repo": 2, "worktree": "/w", "scope": {"kind": "all"}}}),
    ] {
        let first = req(json.clone());
        let again: Request = serde_json::from_value(serde_json::to_value(&first).unwrap()).unwrap();
        assert_eq!(format!("{again:?}"), format!("{first:?}"), "{json}");
        assert_eq!(serde_json::to_value(&again).unwrap()["method"], json["method"]);
    }
    const TOKEN: &str = "glpat-FAKE-test-token";
    let add = req(
        serde_json::json!({"method": "addForgeAccount", "params": {"host": "gitlab.example.com", "kind": "gitlab", "token": TOKEN}}),
    );
    assert!(!serde_json::to_string(&add).unwrap().contains(TOKEN));
}

/// The forge's requests on a repository that isn't open here read it through the facts plugged in for it, as the app
/// does for a remote agent's (`forgeFacts`), and answer as they would on the repository itself.
#[tokio::test]
async fn forge_requests_read_a_remote_repository_through_its_facts() {
    struct Agent(Arc<Api>, u32);
    impl RepoFacts for Agent {
        fn key(&self) -> String {
            "host:/srv/repo".into()
        }
        fn ask(&self, ask: FactsAsk) -> futures_util::future::BoxFuture<'_, Result<serde_json::Value, GbError>> {
            Box::pin(self.0.dispatch(Request::ForgeFacts { repo: self.1, ask }))
        }
    }
    let r = TestRepo::new();
    r.commit("Initial commit");
    r.git(&["remote", "add", "origin", "https://forge.example.test/group/project.git"]);
    r.git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
    let agent = Arc::new(api().as_remote_agent());
    let on_agent = open(&agent, &r).await as u32;
    let projects =
        |repo: u32| req(serde_json::json!({"method": "forgeRepoProjects", "params": {"repo": repo, "refresh": false}}));
    let here = api();
    assert!(here.dispatch(projects(77)).await.is_err(), "nothing plugged in yet");
    here.set_repo_facts(77, Some(Arc::new(Agent(agent.clone(), on_agent))));
    let remote = here.dispatch(projects(77)).await.unwrap();
    let local = api();
    let id = open(&local, &r).await as u32;
    assert_eq!(remote, local.dispatch(projects(id)).await.unwrap());
    assert_eq!(remote["remotes"][0]["path"], "group/project");
    let tips = agent
        .dispatch(Request::ForgeFacts {
            repo: on_agent,
            ask: FactsAsk::BadgeRefs { refs: vec!["refs/remotes/origin/main".into()] },
        })
        .await
        .unwrap();
    assert_eq!(tips["tips"]["refs/remotes/origin/main"][0], r.git(&["rev-parse", "HEAD"]));
    here.set_repo_facts(77, None);
    assert!(here.dispatch(projects(77)).await.is_err());
}
