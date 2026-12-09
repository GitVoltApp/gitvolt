use super::*;

// "Open in…".

#[tokio::test]
async fn list_openers_returns_the_detected_ones_and_none_without_detection() {
    assert_eq!(api().dispatch(req(serde_json::json!({"method": "listOpeners"}))).await.unwrap(), serde_json::json!([]));
    let (api, _) = with_openers(api());
    let list = api.dispatch(req(serde_json::json!({"method": "listOpeners"}))).await.unwrap();
    assert_eq!(
        list,
        serde_json::json!([
            {"id": "vscode", "name": "VS Code", "kind": "editor", "folders": true},
            {"id": "jetbrains-phpstorm", "name": "PhpStorm", "kind": "editor", "folders": true},
            {"id": "file-manager", "name": "Files", "kind": "fileManager", "folders": true},
        ])
    );
}

#[tokio::test]
async fn font_families_are_listed_once_until_a_refresh() {
    let calls = Arc::new(AtomicU32::new(0));
    let counted = calls.clone();
    let api = api().with_font_source(Arc::new(move || {
        let n = counted.fetch_add(1, Ordering::SeqCst);
        vec![crate::fonts::FontFamily { name: format!("Orbit Mono {n}"), monospace: true }]
    }));
    let first = api.dispatch(req(serde_json::json!({"method": "fontFamilies", "params": {}}))).await.unwrap();
    assert_eq!(first, serde_json::json!([{"name": "Orbit Mono 0", "monospace": true}]));
    assert_eq!(
        api.dispatch(req(serde_json::json!({"method": "fontFamilies", "params": {"refresh": false}}))).await.unwrap(),
        first
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let again =
        api.dispatch(req(serde_json::json!({"method": "fontFamilies", "params": {"refresh": true}}))).await.unwrap();
    assert_eq!(again, serde_json::json!([{"name": "Orbit Mono 1", "monospace": true}]));
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert!(!req(serde_json::json!({"method": "fontFamilies", "params": {}})).is_write());
}

/// The activation token the native app got for the click reaches the launch (an editor, the file
/// manager, a folder's editor, the default app), and never the request's log line; the web UI
/// sends none, and the launch gets none.
#[tokio::test]
async fn the_clicks_activation_token_reaches_the_launch() {
    let r = TestRepo::new();
    fixtures::details(&r);
    let tokens: Arc<Mutex<Vec<Option<String>>>> = Arc::default();
    let (sink, defaulted) = (tokens.clone(), tokens.clone());
    let api = api()
        .with_openers(
            Arc::new(|| {
                use crate::openers::ArgStyle;
                vec![
                    Opener::new("vscode", "VS Code", OpenerKind::Editor, "/fake/code", ArgStyle::VsCode),
                    Opener::new(
                        "file-manager",
                        "Files",
                        OpenerKind::FileManager,
                        "/fake/nautilus",
                        ArgStyle::Exec(vec![crate::openers::ExecArg::File]),
                    ),
                ]
            }),
            Arc::new(move |_: &crate::openers::LaunchCommand, token: Option<&crate::redact::Secret>| {
                sink.lock().unwrap().push(token.map(|t| t.expose().to_string()));
                Ok(())
            }),
        )
        .with_default_app(Arc::new(move |_: &Path, token: Option<&crate::redact::Secret>| {
            defaulted.lock().unwrap().push(token.map(|t| t.expose().to_string()));
            Ok(())
        }));
    let id = open(&api, &r).await;
    let wt = crate::platform::fs::canonicalize(r.path()).unwrap();
    let open_in = |opener: &str, activation: Option<&str>| {
        let mut params =
            serde_json::json!({"repo": id, "worktree": wt, "path": "src/app.php", "line": null, "opener": opener});
        if let Some(t) = activation {
            params["activation"] = t.into();
        }
        req(serde_json::json!({"method": "openIn", "params": params}))
    };
    let request = open_in("vscode", Some("click-token-1"));
    assert!(!format!("{request:?}").contains("click-token-1"), "the request's Debug (the dispatch log) never shows it");
    api.dispatch(request).await.unwrap();
    api.dispatch(open_in("file-manager", Some("click-token-2"))).await.unwrap();
    api.dispatch(open_in("default-app", Some("click-token-3"))).await.unwrap();
    api.dispatch(req(serde_json::json!({"method": "openFolder", "params": {"repo": id, "worktree": wt, "opener": "vscode", "activation": "click-token-4"}})))
        .await
        .unwrap();
    api.dispatch(open_in("vscode", None)).await.unwrap();
    let got = tokens.lock().unwrap().clone();
    let some = |t: &str| Some(t.to_string());
    assert_eq!(got, [some("click-token-1"), some("click-token-2"), some("click-token-3"), some("click-token-4"), None]);
}

#[tokio::test]
async fn open_in_launches_the_opener_on_the_worktree_file() {
    let r = TestRepo::new();
    fixtures::details(&r);
    let (api, launches) = with_openers(api());
    let id = open(&api, &r).await;
    let wt = crate::platform::fs::canonicalize(r.path()).unwrap();
    let file = wt.join("src").join("app.php"); // (native separators, as safe_join gives)
    let open_in = |path: &str, line: Option<u32>, opener: &str| {
        req(
            serde_json::json!({"method": "openIn", "params": {"repo": id, "worktree": wt, "path": path, "line": line, "opener": opener}}),
        )
    };
    assert!(api.dispatch(open_in("src/app.php", Some(12), "vscode")).await.unwrap().is_null());
    api.dispatch(open_in("src/app.php", Some(3), "jetbrains-phpstorm")).await.unwrap();
    api.dispatch(open_in("src/app.php", None, "jetbrains-phpstorm")).await.unwrap();
    api.dispatch(open_in("src/app.php", Some(3), "file-manager")).await.unwrap();
    let got: Vec<Vec<String>> = launches.lock().unwrap().iter().map(argv).collect();
    let f = file.to_string_lossy().into_owned();
    assert_eq!(
        got,
        [
            vec!["/fake/code".to_string(), "-g".into(), format!("{f}:12")],
            vec!["/fake/phpstorm".into(), "--line".into(), "3".into(), f.clone()],
            vec!["/fake/phpstorm".into(), f.clone()],
            vec!["/fake/nautilus".into(), wt.join("src").to_string_lossy().into_owned()],
        ]
    );
}

/// "Open in editor" for a folder: the folder is the editor's one argument, with no line.
#[tokio::test]
async fn open_folder_hands_the_directory_to_an_editor_or_the_file_manager() {
    use crate::openers::{ArgStyle, ExecArg};
    let r = TestRepo::new();
    fixtures::details(&r);
    let launches: Launches = Arc::default();
    let sink = launches.clone();
    let api = api().with_openers(
        Arc::new(|| {
            vec![
                Opener::new("vscode", "VS Code", OpenerKind::Editor, "/fake/code", ArgStyle::VsCode),
                Opener::new("jetbrains-idea", "IntelliJ IDEA", OpenerKind::Editor, "/fake/idea", ArgStyle::JetBrains),
                Opener::new("gedit", "gedit", OpenerKind::Editor, "/fake/gedit", ArgStyle::Exec(vec![ExecArg::File])),
                Opener::new(
                    "file-manager",
                    "Files",
                    OpenerKind::FileManager,
                    "/fake/nautilus",
                    ArgStyle::Exec(vec![ExecArg::File]),
                ),
            ]
        }),
        Arc::new(move |c: &crate::openers::LaunchCommand, _: Option<&crate::redact::Secret>| {
            sink.lock().unwrap().push(c.clone());
            Ok(())
        }),
    );
    let list = api.dispatch(req(serde_json::json!({"method": "listOpeners"}))).await.unwrap();
    let folders: Vec<_> = list.as_array().unwrap().iter().map(|o| o.get("folders").is_some()).collect();
    assert_eq!(folders, [true, true, false, true], "gedit only takes files");
    let id = open(&api, &r).await;
    let wt = crate::platform::fs::canonicalize(r.path()).unwrap();
    let open_folder = |path: Option<&str>, opener: &str| {
        req(
            serde_json::json!({"method": "openFolder", "params": {"repo": id, "worktree": wt, "path": path, "opener": opener}}),
        )
    };
    assert!(api.dispatch(open_folder(None, "vscode")).await.unwrap().is_null());
    api.dispatch(open_folder(Some("src"), "jetbrains-idea")).await.unwrap();
    api.dispatch(open_folder(None, "file-manager")).await.unwrap();
    // The file manager shows a folder that's gone as its nearest existing parent.
    api.dispatch(open_folder(Some("src/gone/deeper"), "file-manager")).await.unwrap();
    let (root, src) = (wt.to_string_lossy().into_owned(), wt.join("src").to_string_lossy().into_owned());
    let got: Vec<Vec<String>> = launches.lock().unwrap().iter().map(argv).collect();
    assert_eq!(
        got,
        [
            vec!["/fake/code".to_string(), root.clone()],
            vec!["/fake/idea".into(), src.clone()],
            vec!["/fake/nautilus".into(), root],
            vec!["/fake/nautilus".into(), src],
        ]
    );
    for (path, opener) in [
        (Some("src/app.php"), "vscode"),
        (Some("../outside"), "vscode"),
        (Some("../outside"), "file-manager"),
        (Some(".git"), "vscode"),
        (None, "gedit"),
        (None, "default-app"),
        (None, "other"),
        (None, "nope"),
    ] {
        let err = api.dispatch(open_folder(path, opener)).await.unwrap_err();
        assert_eq!(err.kind, GbErrorKind::InvalidInput, "{path:?} in {opener}");
    }
    let gone = api.dispatch(open_folder(Some("src/gone"), "vscode")).await.unwrap_err();
    assert_eq!(gone.kind, GbErrorKind::NotFound, "an editor gets a folder that exists");
    assert_eq!(launches.lock().unwrap().len(), 4, "a refusal launches nothing");
}

/// File Explorer (Windows) shows the file itself, selected; once it's gone, its folder.
#[tokio::test]
async fn a_file_manager_that_selects_files_gets_the_file_while_it_exists() {
    use crate::openers::ArgStyle;
    let r = TestRepo::new();
    fixtures::details(&r);
    let launches: Launches = Arc::default();
    let sink = launches.clone();
    let api = api().with_openers(
        Arc::new(|| {
            vec![Opener::new(
                "file-manager",
                "File Explorer",
                OpenerKind::FileManager,
                "/fake/explorer.exe",
                ArgStyle::ExplorerSelect,
            )]
        }),
        Arc::new(move |c: &crate::openers::LaunchCommand, _: Option<&crate::redact::Secret>| {
            sink.lock().unwrap().push(c.clone());
            Ok(())
        }),
    );
    let id = open(&api, &r).await;
    let wt = crate::platform::fs::canonicalize(r.path()).unwrap();
    let open_in = |path: &str| {
        req(
            serde_json::json!({"method": "openIn", "params": {"repo": id, "worktree": wt, "path": path, "line": null, "opener": "file-manager"}}),
        )
    };
    api.dispatch(open_in("src/app.php")).await.unwrap();
    api.dispatch(open_in("src/gone.php")).await.unwrap();
    api.dispatch(open_in("src")).await.unwrap();
    let got: Vec<Vec<String>> = launches.lock().unwrap().iter().map(argv).collect();
    let src = wt.join("src").to_string_lossy().into_owned();
    assert_eq!(
        got,
        [
            vec![
                "/fake/explorer.exe".to_string(),
                "/select,".into(),
                wt.join("src").join("app.php").to_string_lossy().into_owned()
            ],
            vec!["/fake/explorer.exe".to_string(), src.clone()],
            vec!["/fake/explorer.exe".to_string(), wt.to_string_lossy().into_owned()],
        ]
    );
}

#[cfg(unix)] // symlinks (Windows: privileges, and core.symlinks=false there)
#[tokio::test]
async fn open_in_rejects_unknown_openers_escaping_paths_foreign_worktrees_and_missing_files() {
    let r = TestRepo::new();
    fixtures::details(&r);
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("secret.txt"), "x").unwrap();
    std::os::unix::fs::symlink(outside.path().join("secret.txt"), r.path().join("link.txt")).unwrap();
    // Rust triage #1: a committed symlink whose target is inside .git resolves, through
    // canonicalize, to a real path that still starts with the worktree root (.git lives
    // under it) — so the leaf must be checked for a .git component too, not just the dirs
    // safe_join already covers (a symlinked *directory*, `x -> .git`, tested elsewhere).
    std::os::unix::fs::symlink(".git/config", r.path().join("gitlink.txt")).unwrap();
    let (api, launches) = with_openers(api());
    let id = open(&api, &r).await;
    let wt = r.path().to_string_lossy().into_owned();
    let open_in = |worktree: &str, path: &str, line: Option<u32>, opener: &str| {
        req(
            serde_json::json!({"method": "openIn", "params": {"repo": id, "worktree": worktree, "path": path, "line": line, "opener": opener}}),
        )
    };
    let cases = [
        (
            open_in(&wt, "src/app.php", None, "/usr/bin/xterm"),
            GbErrorKind::InvalidInput,
            "an opener is an id, never a program",
        ),
        (open_in(&wt, "src/app.php", None, "sublime"), GbErrorKind::InvalidInput, "not detected"),
        (open_in(&wt, "../outside.txt", None, "vscode"), GbErrorKind::InvalidInput, "escapes the worktree"),
        (open_in(&wt, "/etc/passwd", None, "vscode"), GbErrorKind::InvalidInput, "absolute"),
        (open_in(&wt, ".git/config", None, "vscode"), GbErrorKind::InvalidInput, "inside .git"),
        (open_in(&wt, "link.txt", None, "vscode"), GbErrorKind::InvalidInput, "a symlink out of the worktree"),
        (open_in(&wt, "gitlink.txt", None, "vscode"), GbErrorKind::InvalidInput, "a symlink into .git"),
        (
            open_in(&outside.path().to_string_lossy(), "secret.txt", None, "vscode"),
            GbErrorKind::InvalidInput,
            "not a worktree of this repo",
        ),
        (open_in(&wt, "gone.txt", None, "vscode"), GbErrorKind::NotFound, "not in the working tree"),
        (open_in(&wt, "src/app.php", Some(0), "vscode"), GbErrorKind::InvalidInput, "lines start at 1"),
    ];
    for (request, kind, why) in cases {
        let err = api.dispatch(request).await.unwrap_err();
        assert_eq!(err.kind, kind, "{why}: {}", err.message);
    }
    assert!(launches.lock().unwrap().is_empty(), "nothing was launched");
    let plain = super::api();
    let pid = open(&plain, &r).await;
    let none = plain.dispatch(req(serde_json::json!({"method": "openIn", "params": {"repo": pid, "worktree": wt, "path": "src/app.php", "line": null, "opener": "vscode"}}))).await.unwrap_err();
    assert_eq!(none.kind, GbErrorKind::InvalidInput);
}

// Old versions.
fn launched_file(launches: &Launches) -> PathBuf {
    PathBuf::from(launches.lock().unwrap().last().unwrap().args.last().unwrap())
}

#[tokio::test]
async fn a_file_at_an_old_commit_opens_as_a_read_only_copy_at_the_line() {
    let r = TestRepo::new();
    fixtures::details(&r);
    let cache = tempfile::tempdir().unwrap();
    let (api, launches) = with_openers(api().with_open_cache(cache.path().to_path_buf()));
    let id = open(&api, &r).await;
    let wt = crate::platform::fs::canonicalize(r.path()).unwrap();
    let open_in = |path: &str, line: Option<u32>, opener: &str, source: serde_json::Value| {
        req(
            serde_json::json!({"method": "openIn", "params": {"repo": id, "worktree": wt, "path": path, "line": line, "opener": opener, "source": source}}),
        )
    };
    // A blob (the file list's side): its bytes, under <cache>/<short oid>/<path>, 0444.
    let old = r.git(&["rev-parse", "HEAD^1^1:src/app.php"]);
    api.dispatch(open_in(
        "src/app.php",
        Some(7),
        "jetbrains-phpstorm",
        serde_json::json!({"kind": "object", "oid": old}),
    ))
    .await
    .unwrap();
    let copy = launched_file(&launches);
    assert_eq!(copy, crate::platform::fs::canonicalize(cache.path()).unwrap().join(&old[..12]).join("src/app.php"));
    assert_eq!(std::fs::read_to_string(&copy).unwrap().trim_end(), r.git(&["show", "HEAD^1^1:src/app.php"]).trim_end());
    assert_eq!(crate::platform::fs::mode(&std::fs::metadata(&copy).unwrap()) & 0o777, 0o444);
    assert_eq!(
        launches.lock().unwrap().last().unwrap().args[..2],
        [std::ffi::OsString::from("--line"), std::ffi::OsString::from("7")],
        "the line is the shown version's"
    );
    // The file at a commit (View all files).
    let head = r.git(&["rev-parse", "HEAD"]);
    api.dispatch(open_in("latin1.txt", None, "vscode", serde_json::json!({"kind": "atCommit", "commit": head})))
        .await
        .unwrap();
    assert_eq!(std::fs::read(launched_file(&launches)).unwrap(), b"caf\xe9 cr\xe8me br\xfbl\xe9e\n");
    // A deleted file opens its old blob (the UI sends the old side).
    let deleted = r.git(&["rev-parse", "HEAD^1^1:old.txt"]);
    api.dispatch(open_in("old.txt", None, "vscode", serde_json::json!({"kind": "object", "oid": deleted})))
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(launched_file(&launches)).unwrap(), "to be deleted\n");
    // The worktree side (and no side) opens the working-tree file itself.
    api.dispatch(open_in("src/app.php", None, "vscode", serde_json::json!({"kind": "worktree", "worktree": wt})))
        .await
        .unwrap();
    assert_eq!(launched_file(&launches), wt.join("src/app.php"));
    // Refused: an escaping path (nothing is written), an absent or submodule side.
    let before = launches.lock().unwrap().len();
    for (path, source) in [
        ("../x.txt", serde_json::json!({"kind": "object", "oid": old})),
        ("src/app.php", serde_json::json!({"kind": "absent"})),
        ("src/app.php", serde_json::json!({"kind": "submodule", "oid": old})),
    ] {
        assert_eq!(
            api.dispatch(open_in(path, None, "vscode", source)).await.unwrap_err().kind,
            GbErrorKind::InvalidInput,
            "{path}"
        );
    }
    assert_eq!(launches.lock().unwrap().len(), before);
    assert!(!cache.path().join("x.txt").exists());
    // Without a cache directory, an old version can't be opened.
    let (plain, _) = with_openers(super::api());
    let pid = open(&plain, &r).await;
    let err = plain.dispatch(req(serde_json::json!({"method": "openIn", "params": {"repo": pid, "worktree": wt, "path": "src/app.php", "line": null, "opener": "vscode", "source": {"kind": "object", "oid": old}}}))).await.unwrap_err();
    assert_eq!(err.kind, GbErrorKind::InvalidInput);
}

#[tokio::test]
async fn the_file_manager_shows_the_working_tree_folder_or_its_nearest_existing_parent() {
    let r = TestRepo::new();
    fixtures::details(&r);
    let cache = tempfile::tempdir().unwrap();
    let (api, launches) = with_openers(api().with_open_cache(cache.path().to_path_buf()));
    let id = open(&api, &r).await;
    let wt = crate::platform::fs::canonicalize(r.path()).unwrap();
    let old = r.git(&["rev-parse", "HEAD^1^1:src/app.php"]);
    for (path, source, want) in [
        ("src/app.php", serde_json::json!({"kind": "object", "oid": old}), wt.join("src")),
        ("src/gone/deeper/x.php", serde_json::json!({"kind": "object", "oid": old}), wt.join("src")),
        ("gone/x.txt", serde_json::Value::Null, wt.clone()),
    ] {
        api.dispatch(req(serde_json::json!({"method": "openIn", "params": {"repo": id, "worktree": wt, "path": path, "line": null, "opener": "file-manager", "source": source}}))).await.unwrap();
        assert_eq!(launched_file(&launches), want, "{path}");
    }
    assert_eq!(std::fs::read_dir(cache.path()).unwrap().count(), 0, "the file manager never makes a copy");
}

// "Other…" and detection refresh.
#[tokio::test]
async fn other_is_listed_last_and_hands_the_checked_file_to_the_chooser() {
    let r = TestRepo::new();
    fixtures::details(&r);
    let chosen: Arc<Mutex<Vec<PathBuf>>> = Arc::default();
    let sink = chosen.clone();
    let (api, launches) = with_openers(api());
    let api = api.with_chooser(Arc::new(move |p: &Path, _: Option<&crate::redact::Secret>| {
        sink.lock().unwrap().push(p.to_path_buf());
        Ok(())
    }));
    let list = api.dispatch(req(serde_json::json!({"method": "listOpeners"}))).await.unwrap();
    assert_eq!(
        list.as_array().unwrap().last().unwrap(),
        &serde_json::json!({"id": "other", "name": "Other…", "kind": "chooser"})
    );
    let id = open(&api, &r).await;
    let wt = crate::platform::fs::canonicalize(r.path()).unwrap();
    let other = |path: &str| {
        req(
            serde_json::json!({"method": "openIn", "params": {"repo": id, "worktree": wt, "path": path, "line": 3, "opener": "other"}}),
        )
    };
    api.dispatch(other("src/app.php")).await.unwrap();
    assert_eq!(*chosen.lock().unwrap(), [wt.join("src/app.php")]);
    assert_eq!(api.dispatch(other("../x")).await.unwrap_err().kind, GbErrorKind::InvalidInput);
    assert_eq!(api.dispatch(other("gone.txt")).await.unwrap_err().kind, GbErrorKind::NotFound);
    assert_eq!(chosen.lock().unwrap().len(), 1);
    assert!(launches.lock().unwrap().is_empty(), "the chooser isn't a launch");
    // Without a chooser there's no "Other…".
    let (plain, _) = with_openers(super::api());
    let ids = plain.dispatch(req(serde_json::json!({"method": "listOpeners"}))).await.unwrap();
    assert!(ids.as_array().unwrap().iter().all(|o| o["id"] != "other"));
}

/// "Open in default app": listed after the editors (Custom too), before the file manager; it
/// gets the checked working-tree file, or for an old version its private read-only copy, and
/// never a folder.
#[tokio::test]
async fn the_default_app_opens_the_file_or_an_old_versions_copy() {
    let r = TestRepo::new();
    fixtures::details(&r);
    let cache = tempfile::tempdir().unwrap();
    let opened: Arc<Mutex<Vec<PathBuf>>> = Arc::default();
    let sink = opened.clone();
    let (api, launches) = with_openers(api().with_open_cache(cache.path().to_path_buf()));
    let api = api.with_default_app(Arc::new(move |p: &Path, _: Option<&crate::redact::Secret>| {
        sink.lock().unwrap().push(p.to_path_buf());
        Ok(())
    }));
    let list = api.dispatch(req(serde_json::json!({"method": "listOpeners"}))).await.unwrap();
    let ids: Vec<&str> = list.as_array().unwrap().iter().map(|o| o["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["vscode", "jetbrains-phpstorm", "default-app", "file-manager"]);
    assert_eq!(list[2], serde_json::json!({"id": "default-app", "name": "Default app", "kind": "defaultApp"}));
    let id = open(&api, &r).await;
    let wt = crate::platform::fs::canonicalize(r.path()).unwrap();
    let open_in = |path: &str, source: serde_json::Value| {
        req(
            serde_json::json!({"method": "openIn", "params": {"repo": id, "worktree": wt, "path": path, "line": 3, "opener": "default-app", "source": source}}),
        )
    };
    api.dispatch(open_in("src/app.php", serde_json::Value::Null)).await.unwrap();
    assert_eq!(*opened.lock().unwrap(), [wt.join("src/app.php")]);
    // A commit's version that's the working-tree file's bytes: the file itself, beside its
    // folder (a page's stylesheet loads); edited since, the commit's version is a copy.
    r.write("site/index.html", "<link rel=stylesheet href=style.css>\n");
    r.git(&["add", "site"]);
    r.git(&["commit", "-qm", "site"]);
    let page = r.git(&["rev-parse", "HEAD:site/index.html"]);
    api.dispatch(open_in("site/index.html", serde_json::json!({"kind": "object", "oid": page}))).await.unwrap();
    assert_eq!(opened.lock().unwrap().last().unwrap(), &wt.join("site/index.html"));
    r.write("site/index.html", "<p>edited</p>\n");
    api.dispatch(open_in("site/index.html", serde_json::json!({"kind": "object", "oid": page}))).await.unwrap();
    assert!(
        opened.lock().unwrap().last().unwrap().starts_with(crate::platform::fs::canonicalize(cache.path()).unwrap())
    );
    // An old version: a copy named like the file, private to the user, read-only.
    let old = r.git(&["rev-parse", "HEAD^1^1:src/app.php"]);
    api.dispatch(open_in("src/app.php", serde_json::json!({"kind": "object", "oid": old}))).await.unwrap();
    let copy = opened.lock().unwrap().last().unwrap().clone();
    let cache_dir = crate::platform::fs::canonicalize(cache.path()).unwrap();
    assert_eq!(copy, cache_dir.join(&old[..12]).join("src/app.php"));
    assert_eq!(std::fs::read_to_string(&copy).unwrap().trim_end(), r.git(&["show", "HEAD^1^1:src/app.php"]).trim_end());
    #[cfg(unix)]
    {
        assert_eq!(crate::platform::fs::mode(&std::fs::metadata(&copy).unwrap()) & 0o777, 0o444);
        assert_eq!(crate::platform::fs::mode(&std::fs::metadata(cache_dir.join(&old[..12])).unwrap()) & 0o777, 0o700);
    }
    // Refused: a folder, an escaping path, a missing file.
    for (path, kind) in
        [("src", GbErrorKind::InvalidInput), ("../x", GbErrorKind::InvalidInput), ("gone.txt", GbErrorKind::NotFound)]
    {
        assert_eq!(api.dispatch(open_in(path, serde_json::Value::Null)).await.unwrap_err().kind, kind, "{path}");
    }
    assert_eq!(opened.lock().unwrap().len(), 4);
    assert!(launches.lock().unwrap().is_empty(), "the default app isn't an opener launch");
    // Never a file the OS would run: a script or launcher by its name, an old version's copy
    // too (by the name it's shown under); on Unix an executable, or a symlink to one.
    r.write("tools/install.sh", "echo hi\n");
    r.write("tools/Setup.EXE", "MZ");
    r.git(&["add", "tools"]);
    r.git(&["commit", "-qm", "tools"]);
    let script = r.git(&["rev-parse", "HEAD:tools/install.sh"]);
    let refused = |path: &str, source: serde_json::Value| {
        let api = &api;
        let req = open_in(path, source);
        async move { api.dispatch(req).await.unwrap_err() }
    };
    for (path, source) in [
        ("tools/install.sh", serde_json::Value::Null),
        ("tools/Setup.EXE", serde_json::Value::Null),
        ("tools/install.sh", serde_json::json!({"kind": "object", "oid": script})),
    ] {
        let err = refused(path, source).await;
        assert_eq!(
            (err.kind, err.message.as_str()),
            (GbErrorKind::InvalidInput, crate::openers::default_app::RUNS_AS_PROGRAM),
            "{path}"
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        r.write("tools/build", "#!/bin/sh\n");
        std::fs::set_permissions(r.path().join("tools/build"), std::fs::Permissions::from_mode(0o755)).unwrap();
        std::os::unix::fs::symlink("build", r.path().join("tools/notes.txt")).unwrap();
        for path in ["tools/build", "tools/notes.txt"] {
            assert_eq!(
                refused(path, serde_json::Value::Null).await.message,
                crate::openers::default_app::RUNS_AS_PROGRAM,
                "{path}"
            );
        }
    }
    assert_eq!(opened.lock().unwrap().len(), 4, "nothing refused reached the OS");
    // Without one there's no entry, and opening with it is refused.
    let (plain, _) = with_openers(super::api());
    let ids = plain.dispatch(req(serde_json::json!({"method": "listOpeners"}))).await.unwrap();
    assert!(ids.as_array().unwrap().iter().all(|o| o["id"] != "default-app"));
    let pid = open(&plain, &r).await;
    let err = plain.dispatch(req(serde_json::json!({"method": "openIn", "params": {"repo": pid, "worktree": wt, "path": "src/app.php", "line": null, "opener": "default-app"}}))).await.unwrap_err();
    assert_eq!(err.kind, GbErrorKind::InvalidInput);
}

fn counting_detect(calls: Arc<std::sync::atomic::AtomicUsize>) -> Arc<dyn Fn() -> Vec<Opener> + Send + Sync> {
    use crate::openers::ArgStyle;
    Arc::new(move || {
        let n = calls.fetch_add(1, Ordering::SeqCst);
        let mut v = vec![Opener::new("vscode", "VS Code", OpenerKind::Editor, "/fake/code", ArgStyle::VsCode)];
        if n > 0 {
            v.push(Opener::new("zed", "Zed", OpenerKind::Editor, "/fake/zed", ArgStyle::PathColonLine));
        }
        v
    })
}

#[tokio::test]
async fn detection_is_cached_briefly_and_redone_for_an_opener_it_hasnt_seen() {
    let r = TestRepo::new();
    fixtures::details(&r);
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let api = api().with_openers(
        counting_detect(calls.clone()),
        Arc::new(|_: &crate::openers::LaunchCommand, _: Option<&crate::redact::Secret>| Ok(())),
    );
    let list = || req(serde_json::json!({"method": "listOpeners"}));
    assert_eq!(api.dispatch(list()).await.unwrap().as_array().unwrap().len(), 1);
    api.dispatch(list()).await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1, "cached within the refresh interval");
    // Zed was installed since: opening in it re-detects instead of refusing.
    let id = open(&api, &r).await;
    let wt = crate::platform::fs::canonicalize(r.path()).unwrap();
    api.dispatch(req(serde_json::json!({"method": "openIn", "params": {"repo": id, "worktree": wt, "path": "src/app.php", "line": null, "opener": "zed"}}))).await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    // Past the interval, a listing answers from the cache at once and re-detects behind it:
    // the next listing has the new result.
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let api = super::api()
        .with_openers(
            counting_detect(calls.clone()),
            Arc::new(|_: &crate::openers::LaunchCommand, _: Option<&crate::redact::Secret>| Ok(())),
        )
        .with_opener_refresh(std::time::Duration::ZERO);
    api.dispatch(list()).await.unwrap();
    assert_eq!(api.dispatch(list()).await.unwrap().as_array().unwrap().len(), 1, "the stale list, at once");
    wait_until(|| calls.load(Ordering::SeqCst) == 2).await;
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    assert_eq!(api.dispatch(list()).await.unwrap().as_array().unwrap().len(), 2);
}

async fn wait_until(done: impl Fn() -> bool) {
    let deadline = Instant::now() + std::time::Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < deadline, "timed out");
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
}

/// A slow re-detection never holds up a listing or an open.
#[tokio::test]
async fn a_slow_redetection_doesnt_hold_up_listing_or_opening() {
    let r = TestRepo::new();
    fixtures::details(&r);
    let (release, gate) = std::sync::mpsc::channel::<()>();
    let gate = Mutex::new(gate);
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = calls.clone();
    let api = super::api()
        .with_openers(
            Arc::new(move || {
                if count.fetch_add(1, Ordering::SeqCst) > 0 {
                    let _ = gate.lock().unwrap().recv();
                }
                vec![Opener::new(
                    "vscode",
                    "VS Code",
                    OpenerKind::Editor,
                    "/fake/code",
                    crate::openers::ArgStyle::VsCode,
                )]
            }),
            Arc::new(|_: &crate::openers::LaunchCommand, _: Option<&crate::redact::Secret>| Ok(())),
        )
        .with_opener_refresh(std::time::Duration::ZERO);
    let list = || req(serde_json::json!({"method": "listOpeners"}));
    api.dispatch(list()).await.unwrap();
    let quick = std::time::Duration::from_secs(2);
    tokio::time::timeout(quick, api.dispatch(list())).await.expect("listing waited on the re-detection").unwrap();
    wait_until(|| calls.load(Ordering::SeqCst) == 2).await;
    let id = open(&api, &r).await;
    let wt = crate::platform::fs::canonicalize(r.path()).unwrap();
    let open_in = req(
        serde_json::json!({"method": "openIn", "params": {"repo": id, "worktree": wt, "path": "src/app.php", "line": null, "opener": "vscode"}}),
    );
    tokio::time::timeout(quick, api.dispatch(open_in)).await.expect("opening waited on the re-detection").unwrap();
    tokio::time::timeout(quick, api.dispatch(list())).await.expect("a second listing waited").unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 2, "one re-detection at a time");
    release.send(()).unwrap();
}

/// A WIP file (staged too) opens the working-tree file; when it's gone from the
/// working tree, a read-only copy of the version the list has (`fallback`).
#[tokio::test]
async fn a_wip_file_opens_from_the_working_tree_or_its_stored_version_when_gone() {
    let r = TestRepo::new();
    fixtures::details(&r);
    let cache = tempfile::tempdir().unwrap();
    let (api, launches) = with_openers(api().with_open_cache(cache.path().to_path_buf()));
    let id = open(&api, &r).await;
    let wt = crate::platform::fs::canonicalize(r.path()).unwrap();
    let staged = r.git(&["rev-parse", ":src/app.php"]);
    let open_in = |fallback: serde_json::Value| {
        req(
            serde_json::json!({"method": "openIn", "params": {"repo": id, "worktree": wt, "path": "src/app.php", "line": 2, "opener": "vscode", "source": {"kind": "worktree", "worktree": wt}, "fallback": fallback}}),
        )
    };
    api.dispatch(open_in(serde_json::json!({"kind": "object", "oid": staged}))).await.unwrap();
    assert_eq!(launched_file(&launches), PathBuf::from(format!("{}:2", wt.join("src/app.php").display())));
    std::fs::remove_file(wt.join("src/app.php")).unwrap();
    api.dispatch(open_in(serde_json::json!({"kind": "object", "oid": staged}))).await.unwrap();
    let copy = launched_file(&launches).to_string_lossy().trim_end_matches(":2").to_string();
    assert!(
        copy.starts_with(&crate::platform::fs::canonicalize(cache.path()).unwrap().to_string_lossy().into_owned()),
        "{copy}"
    );
    assert!(std::fs::read_to_string(&copy).unwrap().ends_with("// staged tweak\n"));
    // No fallback: the missing file is an error, as before.
    assert_eq!(api.dispatch(open_in(serde_json::Value::Null)).await.unwrap_err().kind, GbErrorKind::NotFound);
}

#[tokio::test]
async fn a_detection_that_panics_isnt_cached() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = calls.clone();
    let api = api().with_openers(
        Arc::new(move || {
            if count.fetch_add(1, Ordering::SeqCst) == 0 {
                panic!("a broken desktop entry");
            }
            vec![Opener::new("vscode", "VS Code", OpenerKind::Editor, "/fake/code", crate::openers::ArgStyle::VsCode)]
        }),
        Arc::new(|_: &crate::openers::LaunchCommand, _: Option<&crate::redact::Secret>| Ok(())),
    );
    let list = || req(serde_json::json!({"method": "listOpeners"}));
    assert!(api.dispatch(list()).await.is_err(), "a failed detection is an error, not an empty list");
    assert_eq!(api.dispatch(list()).await.unwrap().as_array().unwrap().len(), 1, "and the next call retries");
}

/// Tabs opening together all ask with nothing detected yet: one detection answers them all.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tabs_asking_at_once_share_one_detection() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = calls.clone();
    let slow: Arc<dyn Fn() -> Vec<Opener> + Send + Sync> = Arc::new(move || {
        std::thread::sleep(std::time::Duration::from_millis(200));
        counting_detect(counted.clone())()
    });
    let api =
        Arc::new(api().with_openers(
            slow,
            Arc::new(|_: &crate::openers::LaunchCommand, _: Option<&crate::redact::Secret>| Ok(())),
        ));
    let asks = (0..6).map(|_| {
        let api = api.clone();
        tokio::spawn(async move { api.dispatch(req(serde_json::json!({"method": "listOpeners"}))).await.unwrap() })
    });
    for list in futures_util::future::join_all(asks).await {
        assert_eq!(list.unwrap()[0]["id"], "vscode");
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1, "one detection for six tabs");
}
