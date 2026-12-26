use super::*;

#[test]
fn a_tab_keeps_its_active_worktree_and_old_tabs_have_none() {
    let t: TabState =
        serde_json::from_value(serde_json::json!({"id": "t", "kind": "repo", "path": "/r", "alias": null})).unwrap();
    assert_eq!(t.worktree, None);
    let t = TabState { worktree: Some("/r-x".into()), ..t };
    assert_eq!(serde_json::to_value(&t).unwrap()["worktree"], "/r-x");
}

#[test]
fn a_profile_saved_before_tab_groups_loads_with_none() {
    let mut v = serde_json::to_value(Profile::default()).unwrap();
    v.as_object_mut().unwrap().remove("tabGroups");
    v.as_object_mut().unwrap().remove("savedGroups");
    let p: Profile = serde_json::from_value(v).unwrap();
    assert!(p.tab_groups.is_empty());
    assert!(p.saved_groups.is_empty());
}

#[test]
fn file_colours_round_trip_through_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let store = SettingsStore::open(dir.path());
    let mut p = store.active_profile();
    let scope = FileScope {
        id: "s1".into(),
        name: "Tests".into(),
        tint: "green".into(),
        patterns: vec!["**/tests/**".into(), "!**/tests/fixtures/**".into()],
        start_collapsed: true,
    };
    p.file_colours.insert("/r/.git".into(), vec![scope.clone()]);
    store.save_profile(p).unwrap();
    store.flush_now().unwrap();
    let again = SettingsStore::open(dir.path()).state();
    assert_eq!(again.profile.file_colours["/r/.git"], vec![scope]);
}

#[test]
fn a_profile_saved_before_file_colours_loads_with_none() {
    let mut v = serde_json::to_value(Profile::default()).unwrap();
    v.as_object_mut().unwrap().remove("fileColours");
    let p: Profile = serde_json::from_value(v).unwrap();
    assert!(p.file_colours.is_empty());
}

#[test]
fn tab_groups_and_saved_groups_round_trip_through_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let store = SettingsStore::open(dir.path());
    let mut p = store.active_profile();
    p.tabs = ["t1", "t2"]
        .iter()
        .map(|id| TabState { id: (*id).into(), path: Some(format!("/r/{id}")), ..Default::default() })
        .collect();
    p.tab_groups = vec![TabGroup {
        id: "g1".into(),
        name: "Backend".into(),
        color: "blue".into(),
        collapsed: true,
        collapsed_by: Some("g0".into()),
        tabs: vec!["t1".into(), "t2".into()],
    }];
    p.saved_groups = vec![SavedTabGroup {
        id: "g2".into(),
        name: String::new(),
        color: "red".into(),
        tabs: vec![SavedTab { path: "/r/a".into(), alias: Some("A".into()), worktree: None }],
    }];
    store.save_profile(p.clone()).unwrap();
    store.flush_now().unwrap();
    let file = read(&dir.path().join("profiles/default/profile.json"));
    assert_eq!(file["tabGroups"][0]["collapsed"], true);
    assert_eq!(file["savedGroups"][0]["tabs"][0]["path"], "/r/a");
    let again = SettingsStore::open(dir.path()).active_profile();
    assert_eq!(again.tab_groups, p.tab_groups);
    assert_eq!(again.saved_groups, p.saved_groups);
}

#[test]
fn debug_logging_defaults_off_for_older_files() {
    let mut v = serde_json::to_value(AppSettings::default()).unwrap();
    v.as_object_mut().unwrap().remove("debugLogging");
    assert!(!serde_json::from_value::<AppSettings>(v).unwrap().debug_logging);
}

fn read(p: &Path) -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap()
}

#[test]
fn concurrent_saves_from_two_stores_always_leave_valid_json() {
    let dir = tempfile::tempdir().unwrap();
    let a = SettingsStore::open(dir.path());
    let b = SettingsStore::open(dir.path());
    let path = dir.path().join("settings.json");
    let writers: Vec<_> = [a, b]
        .into_iter()
        .map(|store| {
            std::thread::spawn(move || {
                for i in 0..40 {
                    let mut s = store.state().settings;
                    s.commit_limit = 100 + i;
                    store.save_settings(s);
                    store.flush_now().unwrap();
                }
            })
        })
        .collect();
    let reader = {
        let path = path.clone();
        std::thread::spawn(move || {
            for _ in 0..400 {
                if let Ok(bytes) = std::fs::read(&path) {
                    serde_json::from_slice::<serde_json::Value>(&bytes).expect("settings.json is always valid JSON");
                }
            }
        })
    };
    for w in writers {
        w.join().unwrap();
    }
    reader.join().unwrap();
    read(&path);
    let leftovers: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "no temp file is left behind: {leftovers:?}");
}

#[test]
fn empty_dir_gets_a_default_profile() {
    let dir = tempfile::tempdir().unwrap();
    let st = SettingsStore::open(dir.path()).state();
    assert_eq!(st.profiles.len(), 1);
    assert_eq!(st.profile.id, DEFAULT_PROFILE_ID);
    assert_eq!(st.profile.name, "Default");
    assert_eq!(st.settings.active_profile, DEFAULT_PROFILE_ID);
    assert_eq!(st.settings.fetch_interval_secs, 60);
    assert_eq!(st.settings.commit_limit, 2000);
    assert_eq!(st.settings.commit_limit as usize, crate::snapshot::DEFAULT_COMMIT_LIMIT);
    assert!(st.settings.prune);
}

fn geometry() -> WindowGeometry {
    WindowGeometry {
        x: Some(1940.0),
        y: Some(32.0),
        width: 1400.0,
        height: 860.0,
        maximized: true,
        monitor: Some(MonitorIdentity { name: Some("DP-1".into()), x: 1920.0, y: 0.0, width: 2560.0, height: 1440.0 }),
    }
}

/// A settings file from before the window field loads with none, and writes none back.
#[test]
fn an_old_settings_file_without_the_window_loads() {
    let old = r#"{"version":2,"activeProfile":"default","theme":"default-dark","editorFontSize":13,"fetchIntervalSecs":60,"prune":true,"commitLimit":2000,"dateFormat":"ymd12h","gravatar":true}"#;
    let s: AppSettings = serde_json::from_str(old).unwrap();
    assert_eq!(s.window, None);
    assert_eq!(s, AppSettings::default());
    assert!(serde_json::to_value(&s).unwrap().get("window").is_none());
}

#[test]
fn the_window_geometry_round_trips_through_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let store = SettingsStore::open(dir.path());
    store.save_window(geometry());
    store.flush_now().unwrap();
    let json = read(&dir.path().join("settings.json"));
    assert_eq!(json["window"]["width"], 1400.0);
    assert_eq!(json["window"]["monitor"]["name"], "DP-1");
    assert_eq!(SettingsStore::open(dir.path()).state().settings.window, Some(geometry()));

    // Wayland: no position, no monitor name; partial objects fill in from defaults.
    let partial: WindowGeometry = serde_json::from_str(r#"{"width":900,"height":600}"#).unwrap();
    assert_eq!(partial, WindowGeometry { width: 900.0, height: 600.0, ..Default::default() });
}

/// The UI's settings carry the geometry it loaded at startup; saving them must not undo a
/// geometry the app saved since.
#[test]
fn saving_the_uis_settings_keeps_the_stores_window() {
    let store = SettingsStore::in_memory();
    let from_ui = store.state().settings;
    store.save_window(geometry());
    let mut changed = from_ui.clone();
    changed.theme = "light".into();
    store.save_settings(changed);
    let s = store.state().settings;
    assert_eq!(s.theme, "light");
    assert_eq!(s.window, Some(geometry()));
}

#[test]
fn flush_writes_versioned_files_that_reload() {
    let dir = tempfile::tempdir().unwrap();
    let store = SettingsStore::open(dir.path());
    let mut s = store.state().settings;
    s.commit_limit = 500;
    store.save_settings(s);
    let mut p = store.active_profile();
    p.repos_folder = Some("/home/u/repos".into());
    p.right_panel_width = Some(420);
    p.repos.insert(
        "/r".into(),
        RepoSettings {
            columns: Some(ColumnPrefsDto {
                labels: 200,
                graph: None,
                author: 160,
                date: 170,
                sha: 90,
                message: Some(333),
            }),
            branch_update: Some(crate::forge::BranchUpdate::Merge),
            forge_account: Some("gitlab.example.com#42".into()),
            ..Default::default()
        },
    );
    p.repos.insert("/s".into(), RepoSettings::default());
    store.save_profile(p).unwrap();
    store.flush_now().unwrap();
    let settings = read(&dir.path().join("settings.json"));
    assert_eq!(settings["version"], SETTINGS_VERSION);
    assert_eq!(settings["commitLimit"], 500);
    let profile = read(&dir.path().join("profiles/default/profile.json"));
    assert_eq!(profile["version"], PROFILE_VERSION);
    assert_eq!(profile["reposFolder"], "/home/u/repos");
    assert_eq!(profile["repos"]["/r"]["columns"]["sha"], 90);
    assert_eq!(profile["repos"]["/r"]["columns"]["message"], 333);
    assert_eq!(profile["repos"]["/r"]["branchUpdate"], "merge");
    assert_eq!(profile["repos"]["/r"]["forgeAccount"], "gitlab.example.com#42");
    assert_eq!(profile["repos"]["/s"].get("branchUpdate"), None, "none chosen: not written");
    assert_eq!(profile["repos"]["/s"].get("forgeAccount"), None, "automatic: not written");
    let again = SettingsStore::open(dir.path()).state();
    assert_eq!(again.settings.commit_limit, 500);
    assert_eq!(again.profile.repos_folder.as_deref(), Some("/home/u/repos"));
    assert_eq!(again.profile.right_panel_width, Some(420));
    assert_eq!(again.profile.repos["/r"].columns.as_ref().unwrap().sha, 90, "a saved SHA width survives a reload");
    assert_eq!(
        again.profile.repos["/r"].branch_update,
        Some(crate::forge::BranchUpdate::Merge),
        "the merge panel's last update way survives a reload"
    );
    assert_eq!(
        again.profile.repos["/r"].forge_account.as_deref(),
        Some("gitlab.example.com#42"),
        "the repository's forge account survives a reload"
    );
}

#[test]
fn repos_folders_round_trip_and_migrate_once() {
    let dir = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir(home.path().join("repos")).unwrap();
    let store = SettingsStore::open(dir.path());
    let mut p = store.active_profile();
    assert_eq!(p.repos_folders, None, "an existing profile has no folders yet");
    p.migrate_repos_folders(Some(home.path()));
    assert_eq!(p.repos_folders, Some(vec![home.path().join("repos").display().to_string()]));
    p.repos_folders = Some(vec!["/a".into(), "/b".into()]);
    p.migrate_repos_folders(Some(home.path()));
    assert_eq!(p.repos_folders.as_deref(), Some(&["/a".to_string(), "/b".to_string()][..]), "set lists are kept");
    p.repos_folders = Some(vec![]);
    p.migrate_repos_folders(Some(home.path()));
    assert_eq!(p.repos_folders, Some(vec![]), "a deliberately emptied list stays empty");
    p.repos_folders = Some(vec!["/a".into(), "/b".into()]);
    store.save_profile(p).unwrap();
    store.flush_now().unwrap();
    assert_eq!(SettingsStore::open(dir.path()).state().profile.repos_folders, Some(vec!["/a".into(), "/b".into()]));
    let mut q = Profile { repos_folder: Some("/clone".into()), ..Default::default() };
    q.migrate_repos_folders(Some(home.path()));
    assert_eq!(q.repos_folders, Some(vec!["/clone".into()]), "the default clone folder wins");
    let mut none = Profile::default();
    none.migrate_repos_folders(None);
    assert_eq!(none.repos_folders, Some(vec![]));
}

#[tokio::test(start_paused = true)]
async fn saves_are_debounced() {
    let dir = tempfile::tempdir().unwrap();
    let store = SettingsStore::open(dir.path());
    let mut s = store.state().settings;
    s.commit_limit = 120;
    store.save_settings(s.clone());
    s.commit_limit = 130;
    store.save_settings(s);
    assert!(!dir.path().join("settings.json").exists(), "nothing written before the debounce elapses");
    // A sleep, not `advance`: the paused clock jumps to each pending timer in turn, so the
    // store's debounce timer (armed when its task first runs) fires first.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!dir.path().join("settings.json").exists(), "nor 100 ms in");
    tokio::time::sleep(SAVE_DEBOUNCE).await;
    // The write itself runs on the blocking pool, in real time; the rename makes it appear whole.
    let path = dir.path().join("settings.json");
    for _ in 0..500 {
        tokio::task::yield_now().await;
        if path.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(read(&path)["commitLimit"], 130);
}

#[test]
fn corrupt_file_is_set_aside_and_defaults_load() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("settings.json"), b"{ not json").unwrap();
    let st = SettingsStore::open(dir.path()).state();
    assert_eq!(st.settings.commit_limit, 2000);
    let aside: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("settings.json.corrupt-"))
        .collect();
    assert_eq!(aside.len(), 1, "the unreadable file is kept, not overwritten");
}

#[test]
fn forge_accounts_from_1_5_get_ids_that_keep_their_tokens_names() {
    let dir = tempfile::tempdir().unwrap();
    let pdir = dir.path().join("profiles/default");
    std::fs::create_dir_all(&pdir).unwrap();
    // 1.5.0's shape (no ids); the second account on the host as 1.5.0 saves it after a downgrade.
    let old = serde_json::json!({
        "version": 1, "id": "default", "name": "Default",
        "forgeAccounts": [{
            "host": "gitlab.example.com", "kind": "gitlab", "storage": "keyring",
            "user": {"id": 7, "username": "ada", "name": "Ada"},
        }, {
            "host": "gitlab.example.com", "kind": "gitlab", "storage": "keyring",
            "user": {"id": 8, "username": "grace", "name": "Grace"},
        }],
    });
    std::fs::write(pdir.join("profile.json"), serde_json::to_vec(&old).unwrap()).unwrap();
    let store = SettingsStore::open(dir.path());
    let ids: Vec<String> = store.forge_accounts(DEFAULT_PROFILE_ID).into_iter().map(|a| a.id).collect();
    assert_eq!(ids, ["gitlab.example.com", "gitlab.example.com#8"]);
    store.flush_now().unwrap();
    assert_eq!(read(&pdir.join("profile.json"))["forgeAccounts"][1]["id"], "gitlab.example.com#8");
}

#[test]
fn corrupt_profile_is_set_aside() {
    let dir = tempfile::tempdir().unwrap();
    let pdir = dir.path().join("profiles/default");
    std::fs::create_dir_all(&pdir).unwrap();
    std::fs::write(pdir.join("profile.json"), br#"{"version": 1, "tabs": "not a list"}"#).unwrap();
    let st = SettingsStore::open(dir.path()).state();
    assert_eq!(st.profile.id, DEFAULT_PROFILE_ID);
    assert!(
        std::fs::read_dir(&pdir)
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().starts_with("profile.json.corrupt-"))
    );
}

/// A file that exists but can't be read (EACCES here; EIO alike) is never written over: the
/// store runs on defaults for it and leaves it alone for the session.
#[test]
fn unreadable_files_are_never_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let settings = dir.path().join("settings.json");
    let pdir = dir.path().join("profiles/default");
    std::fs::create_dir_all(&pdir).unwrap();
    let profile = pdir.join("profile.json");
    std::fs::write(&settings, br#"{"version": 1, "commitLimit": 500}"#).unwrap();
    std::fs::write(&profile, br#"{"version": 1, "name": "Mine"}"#).unwrap();
    let lock = |p: &Path, mode| crate::platform::fs::set_mode(p, mode).unwrap();
    lock(&settings, 0o000);
    lock(&profile, 0o000);
    if std::fs::read(&settings).is_ok() {
        eprintln!("skipped: running with permission to read a mode-000 file (root?)");
        lock(&settings, 0o644);
        lock(&profile, 0o644);
        return;
    }
    let store = SettingsStore::open(dir.path());
    let st = store.state();
    assert_eq!(st.settings.commit_limit, 2000, "defaults stand in for the unreadable file");
    let mut s = st.settings;
    s.commit_limit = 700;
    store.save_settings(s);
    let mut p = store.active_profile();
    p.repos_folder = Some("/x".into());
    store.save_profile(p).unwrap();
    store.flush_now().unwrap();
    lock(&settings, 0o644);
    lock(&profile, 0o644);
    assert_eq!(read(&settings)["commitLimit"], 500, "the user's settings file is untouched");
    assert_eq!(read(&profile)["name"], "Mine", "the user's profile file is untouched");
    let names: Vec<String> = std::fs::read_dir(dir.path())
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names.iter().filter(|n| n.starts_with("settings.json")).count(), 1, "{names:?}");
}

/// A failed flush retries by itself, backing off, and gives up after `MAX_SAVE_RETRIES`
/// (the next change schedules again), so it can't spin.
#[tokio::test(start_paused = true)]
async fn a_failed_save_retries_with_backoff_then_stops() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("cfg");
    let store = SettingsStore::open(&root);
    // A plain file where the directory should be: every write fails.
    std::fs::write(&root, b"").unwrap();
    let mut s = store.state().settings;
    s.commit_limit = 321;
    store.save_settings(s);
    let failures = |n: u32| {
        let store = store.clone();
        async move {
            // Up to 200 s on the paused clock (all retries take ~31 s); the writes themselves
            // run on the blocking pool in real time.
            for _ in 0..2000 {
                if store.save_failures() >= n {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
                std::thread::sleep(Duration::from_millis(1));
            }
            panic!("expected {n} failed saves, saw {}", store.save_failures());
        }
    };
    failures(1).await;
    failures(2).await;
    // Fixed before the next retry: it lands without any further change.
    std::fs::remove_file(&root).unwrap();
    for _ in 0..500 {
        if root.join("settings.json").exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(read(&root.join("settings.json"))["commitLimit"], 321);
    assert_eq!(store.save_failures(), 0);

    // Broken for good: a bounded number of attempts, then quiet.
    std::fs::remove_dir_all(&root).unwrap();
    std::fs::write(&root, b"").unwrap();
    let mut s = store.state().settings;
    s.commit_limit = 322;
    store.save_settings(s);
    failures(MAX_SAVE_RETRIES + 1).await;
    tokio::time::sleep(Duration::from_secs(3600)).await;
    assert_eq!(store.save_failures(), MAX_SAVE_RETRIES + 1);
}

#[test]
fn old_settings_get_push_tags_turned_on_once_and_saved() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    std::fs::write(&path, br#"{"version": 1, "commitLimit": 500, "pushFollowTags": false}"#).unwrap();
    let store = SettingsStore::open(dir.path());
    let st = store.state();
    assert!(st.settings.push_follow_tags);
    assert_eq!(st.settings.commit_limit, 500);
    store.flush_now().unwrap();
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(saved["version"], 2);
    assert_eq!(saved["pushFollowTags"], true);
}

#[test]
fn current_version_keeps_push_tags_off() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("settings.json"), br#"{"version": 2, "pushFollowTags": false}"#).unwrap();
    assert!(!SettingsStore::open(dir.path()).state().settings.push_follow_tags);
}

#[test]
fn newer_version_is_set_aside() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("settings.json"), br#"{"version": 99, "commitLimit": 500}"#).unwrap();
    let st = SettingsStore::open(dir.path()).state();
    assert_eq!(st.settings.commit_limit, 2000);
    assert!(
        std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().starts_with("settings.json.v99-"))
    );
}

#[test]
fn missing_fields_take_defaults_and_unknown_fields_are_ignored() {
    let dir = tempfile::tempdir().unwrap();
    // `zoom` and `diffMode` are unknown here: those view preferences stay in the UI's
    // localStorage.
    std::fs::write(
        dir.path().join("settings.json"),
        br#"{"version": 1, "commitLimit": 500, "zoom": 150, "someFutureField": true}"#,
    )
    .unwrap();
    let st = SettingsStore::open(dir.path()).state();
    assert_eq!(st.settings.commit_limit, 500);
    assert_eq!(st.settings.theme, "default-dark");
}

#[test]
fn graph_color_overrides_default_empty_and_round_trip() {
    let mut v = serde_json::to_value(AppSettings::default()).unwrap();
    v.as_object_mut().unwrap().remove("graphColorOverrides");
    let s: AppSettings = serde_json::from_value(v).unwrap();
    assert!(s.graph_color_overrides.is_empty());
    assert_eq!(s.theme, "default-dark");

    let mut s = AppSettings::default();
    s.graph_color_overrides.insert("nord".into(), vec![Some("#123456".into()), None]);
    let back: AppSettings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
    assert_eq!(back.graph_color_overrides["nord"], vec![Some("#123456".to_string()), None]);
}

/// A settings file from before the editor display settings loads with their defaults; set,
/// they round-trip under their camelCase names.
#[test]
fn editor_settings_default_for_older_files_and_round_trip() {
    let old = r#"{"version":2,"activeProfile":"default","theme":"default-dark","editorFontSize":15}"#;
    let s: AppSettings = serde_json::from_str(old).unwrap();
    assert_eq!(s.editor_font_size, 15);
    assert_eq!(s.editor_font_family, "");
    assert!(!s.editor_font_ligatures);
    assert_eq!(s.editor_line_height, 0);
    assert_eq!(s.editor_tab_size, 4);
    assert_eq!(s.editor_whitespace, EditorWhitespace::None);
    assert!(s.editor_minimap);
    assert!(s.editor_sticky_scroll);
    assert_eq!(AppSettings { editor_font_size: 13, ..s }, AppSettings::default());

    let s = AppSettings {
        editor_font_family: "'Fira Code', monospace".into(),
        editor_font_ligatures: true,
        editor_line_height: 20,
        editor_tab_size: 8,
        editor_whitespace: EditorWhitespace::Boundary,
        editor_minimap: false,
        editor_sticky_scroll: false,
        ..AppSettings::default()
    };
    let v = serde_json::to_value(&s).unwrap();
    assert_eq!(v["editorWhitespace"], "boundary");
    assert_eq!(v["editorTabSize"], 8);
    assert_eq!(serde_json::from_value::<AppSettings>(v).unwrap(), s);
    for (w, name) in [(EditorWhitespace::Selection, "selection"), (EditorWhitespace::Trailing, "trailing")] {
        assert_eq!(serde_json::to_value(w).unwrap(), name);
    }
}

/// A settings file from before the font settings loads with today's look (prose in the UI
/// font at 13 px and 1.55, no line cap, the platform's UI font); set, they round-trip.
#[test]
fn font_settings_default_for_older_files_and_round_trip() {
    let old = r#"{"version":2,"activeProfile":"default","theme":"default-dark","editorFontSize":15}"#;
    let s: AppSettings = serde_json::from_str(old).unwrap();
    assert_eq!(s.reading_font_family, "");
    assert_eq!(s.reading_font_size, 13);
    assert_eq!(s.reading_line_height, 1.55);
    assert_eq!(s.reading_line_width, 0);
    assert_eq!(s.ui_font_family, "");
    assert_eq!(AppSettings { editor_font_size: 13, ..s }, AppSettings::default());

    let s = AppSettings {
        reading_font_family: "'Noto Serif', serif".into(),
        reading_font_size: 16,
        reading_line_height: 1.8,
        reading_line_width: 72,
        ui_font_family: "Inter".into(),
        ..AppSettings::default()
    };
    let v = serde_json::to_value(&s).unwrap();
    assert_eq!(v["readingFontSize"], 16);
    assert_eq!(v["readingLineHeight"], 1.8);
    assert_eq!(v["readingLineWidth"], 72);
    assert_eq!(v["uiFontFamily"], "Inter");
    assert_eq!(serde_json::from_value::<AppSettings>(v).unwrap(), s);
}

#[test]
fn relative_dates_default_off_and_round_trip() {
    let mut v = serde_json::to_value(AppSettings::default()).unwrap();
    v.as_object_mut().unwrap().remove("relativeDates");
    let s: AppSettings = serde_json::from_value(v).unwrap();
    assert!(!s.relative_dates);

    let s = AppSettings { relative_dates: true, ..AppSettings::default() };
    let back: AppSettings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
    assert!(back.relative_dates);
}

#[test]
fn smooth_scrolling_defaults_off_and_round_trips() {
    assert!(!AppSettings::default().smooth_scrolling);
    let mut v = serde_json::to_value(AppSettings::default()).unwrap();
    assert_eq!(v["smoothScrolling"], false);
    v.as_object_mut().unwrap().remove("smoothScrolling");
    let s: AppSettings = serde_json::from_value(v).unwrap();
    assert!(!s.smooth_scrolling, "settings from before it keep the wheel's jumps");

    let s = AppSettings { smooth_scrolling: true, ..AppSettings::default() };
    let back: AppSettings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
    assert!(back.smooth_scrolling);
}

#[test]
fn date_column_time_defaults_to_commit_and_round_trips() {
    let mut v = serde_json::to_value(AppSettings::default()).unwrap();
    v.as_object_mut().unwrap().remove("dateColumnTime");
    let s: AppSettings = serde_json::from_value(v).unwrap();
    assert_eq!(s.date_column_time, DateColumnTime::Commit);

    let s = AppSettings { date_column_time: DateColumnTime::Author, ..AppSettings::default() };
    let v = serde_json::to_value(&s).unwrap();
    assert_eq!(v["dateColumnTime"], "author");
    assert_eq!(serde_json::from_value::<AppSettings>(v).unwrap().date_column_time, DateColumnTime::Author);
}

#[test]
fn a_damaged_column_order_is_read_for_what_it_holds_and_costs_no_other_setting() {
    let read = |order: serde_json::Value| {
        let mut v = serde_json::to_value(AppSettings { commit_limit: 77, ..AppSettings::default() }).unwrap();
        v["columnOrder"] = order;
        let s: AppSettings = serde_json::from_value(v).unwrap();
        assert_eq!(s.commit_limit, 77);
        s.column_order.0
    };
    assert_eq!(read(serde_json::json!(["sha", "graph"])), ["sha", "graph"]);
    assert_eq!(read(serde_json::json!(["sha", 3, null, "later"])), ["sha", "later"]);
    assert!(read(serde_json::json!("sha")).is_empty() && read(serde_json::Value::Null).is_empty());
    let mut v = serde_json::to_value(AppSettings::default()).unwrap();
    v.as_object_mut().unwrap().remove("columnOrder");
    assert!(serde_json::from_value::<AppSettings>(v).unwrap().column_order.0.is_empty());
}

#[test]
fn the_pipeline_column_defaults_to_branch_tips_and_round_trips() {
    let mut v = serde_json::to_value(AppSettings::default()).unwrap();
    v.as_object_mut().unwrap().remove("pipelineColumn");
    let s: AppSettings = serde_json::from_value(v).unwrap();
    assert_eq!(s.pipeline_column, PipelineColumn::BranchTips);
    for (mode, name) in
        [(PipelineColumn::Off, "off"), (PipelineColumn::BranchTips, "branchTips"), (PipelineColumn::All, "all")]
    {
        let v = serde_json::to_value(AppSettings { pipeline_column: mode, ..AppSettings::default() }).unwrap();
        assert_eq!(v["pipelineColumn"], name);
        assert_eq!(serde_json::from_value::<AppSettings>(v).unwrap().pipeline_column, mode);
    }
}

#[test]
fn last_run_version_defaults_to_none_and_round_trips() {
    let mut v = serde_json::to_value(AppSettings::default()).unwrap();
    v.as_object_mut().unwrap().remove("lastRunVersion");
    let s: AppSettings = serde_json::from_value(v).unwrap();
    assert_eq!(s.last_run_version, None);

    let s = AppSettings { last_run_version: Some("1.6.1".into()), ..AppSettings::default() };
    let back: AppSettings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
    assert_eq!(back.last_run_version.as_deref(), Some("1.6.1"));
}

#[test]
fn custom_themes_default_empty_and_round_trip() {
    let mut v = serde_json::to_value(AppSettings::default()).unwrap();
    v.as_object_mut().unwrap().remove("customThemes");
    let s: AppSettings = serde_json::from_value(v).unwrap();
    assert!(s.custom_themes.is_empty());

    let theme =
        r##"{"id":"custom-0a1b2c3d","name":"Nord (Custom)","base":"nord","colors":{"app-bg0":"#2e3440"},"graph":[]}"##;
    let theme: serde_json::Value = serde_json::from_str(theme).unwrap();
    let mut v = serde_json::to_value(AppSettings::default()).unwrap();
    v["customThemes"] = serde_json::Value::Array(vec![theme.clone()]);
    let s: AppSettings = serde_json::from_value(v).unwrap();
    let t = &s.custom_themes[0];
    assert_eq!((t.id.as_str(), t.name.as_str(), t.base.as_str()), ("custom-0a1b2c3d", "Nord (Custom)", "nord"));
    assert_eq!(t.colors["app-bg0"], "#2e3440");
    assert_eq!(serde_json::to_value(&s).unwrap()["customThemes"][0], theme);
}

#[test]
fn settings_from_before_following_the_system_keep_their_one_theme() {
    let old = r#"{"version":2,"activeProfile":"default","theme":"nord"}"#;
    let s: AppSettings = serde_json::from_str(old).unwrap();
    assert_eq!(s.theme, "nord");
    assert!(!s.theme_follows_system);
    assert_eq!((s.light_theme.as_str(), s.dark_theme.as_str()), ("light", "default-dark"));
    let v = serde_json::to_value(&s).unwrap();
    assert_eq!(
        (&v["themeFollowsSystem"], &v["lightTheme"], &v["darkTheme"]),
        (&serde_json::json!(false), &serde_json::json!("light"), &serde_json::json!("default-dark"))
    );
}

#[test]
fn closed_tabs_are_capped_keeping_the_newest() {
    let store = SettingsStore::in_memory();
    let mut p = store.active_profile();
    p.closed_tabs = (0..25).map(|i| ClosedTab { path: format!("/r/{i}"), alias: None, index: 0 }).collect();
    store.save_profile(p).unwrap();
    let p = store.active_profile();
    assert_eq!(p.closed_tabs.len(), MAX_CLOSED_TABS);
    assert_eq!(p.closed_tabs.last().unwrap().path, "/r/24");
    assert_eq!(p.closed_tabs.first().unwrap().path, "/r/5");
}

#[test]
fn recent_repos_keep_pinned_and_cap_the_rest() {
    let store = SettingsStore::in_memory();
    let mut p = store.active_profile();
    p.recent = (0..60)
        .map(|i| RecentRepo { path: format!("/r/{i}"), name: format!("r{i}"), pinned: i == 59, opened_at: 1000 - i })
        .collect();
    store.save_profile(p).unwrap();
    let p = store.active_profile();
    assert_eq!(p.recent.len(), MAX_RECENT);
    assert!(p.recent.iter().any(|r| r.path == "/r/59" && r.pinned), "pinned entries survive the cap");
}

#[test]
fn a_repo_is_in_several_groups_and_they_outlive_the_recent_list() {
    let dir = tempfile::tempdir().unwrap();
    let group = |id: &str, parent: Option<&str>| RepoGroup {
        id: id.into(),
        name: id.into(),
        color: "blue".into(),
        parent: parent.map(str::to_string),
        repos: vec![GroupedRepo { path: "/r/harbor".into(), name: "harbor".into() }],
    };
    let groups = vec![group("work", None), group("api", Some("work"))];
    let store = SettingsStore::open(dir.path());
    let mut p = store.active_profile();
    p.repo_groups = groups.clone();
    p.open_repo_groups = ["work", "api/api", "gone", "api/gone"].map(String::from).to_vec();
    store.save_profile(p).unwrap();
    store.flush_now().unwrap();
    let p = SettingsStore::open(dir.path()).active_profile();
    assert!(p.recent.is_empty());
    assert_eq!(p.repo_groups, groups, "the repository in both, after a restart");
    assert_eq!(p.open_repo_groups, ["work", "api/api"], "and the rows open, but a deleted group's");
}

#[test]
fn a_group_whose_parent_is_gone_or_inside_it_goes_to_the_top() {
    let store = SettingsStore::in_memory();
    let mut p = store.active_profile();
    let group = |id: &str, parent: &str| RepoGroup {
        id: id.into(),
        parent: Some(parent.into()).filter(|p: &String| !p.is_empty()),
        ..Default::default()
    };
    // `lost` hangs from nothing, `a` and `b` from each other with `c` under them, `own` from itself; `deep` is fine.
    p.repo_groups = vec![
        group("lost", "gone"),
        group("under", "lost"),
        group("a", "b"),
        group("b", "a"),
        group("c", "b"),
        group("own", "own"),
        group("top", ""),
        group("deep", "top"),
    ];
    store.save_profile(p).unwrap();
    let parents: Vec<Option<String>> = store.active_profile().repo_groups.into_iter().map(|g| g.parent).collect();
    let at = |s: &str| Some(s.to_string());
    assert_eq!(parents, [None, at("lost"), None, at("a"), at("b"), None, None, at("top")]);
}

#[test]
fn profiles_create_switch_delete() {
    let store = SettingsStore::in_memory();
    let work = store.create_profile("Work stuff", "#ff0000").unwrap();
    assert!(work.id.starts_with("work-stuff-"), "{}", work.id);
    let st = store.switch_profile(&work.id).unwrap();
    assert_eq!(st.profile.id, work.id);
    assert_eq!(st.settings.active_profile, work.id);
    assert_eq!(
        store.delete_profile(&work.id).unwrap_err().kind,
        GbErrorKind::InvalidInput,
        "can't delete the active profile"
    );
    store.switch_profile(DEFAULT_PROFILE_ID).unwrap();
    let left = store.delete_profile(&work.id).unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(store.delete_profile(DEFAULT_PROFILE_ID).unwrap_err().kind, GbErrorKind::InvalidInput);
    assert!(store.switch_profile("nope").is_err());
}

#[test]
fn a_profile_may_have_no_name() {
    let store = SettingsStore::in_memory();
    let blank = store.create_profile("   ", "#2ece9d").unwrap();
    assert_eq!(blank.name, "");
    assert!(blank.id.starts_with("profile-"), "{}", blank.id);
    let st = store.switch_profile(&blank.id).unwrap();
    assert_eq!(st.profile.name, "");
    let mut p = st.profile;
    p.name = String::new();
    store.save_profile(p).unwrap();
    assert_eq!(store.profile(&blank.id).unwrap().name, "");
}

#[test]
fn saving_an_unknown_profile_is_rejected() {
    let store = SettingsStore::in_memory();
    let p = Profile::new("ghost", "Ghost", "#000");
    assert_eq!(store.save_profile(p).unwrap_err().kind, GbErrorKind::InvalidInput);
}

#[test]
fn saving_settings_never_points_at_an_unknown_profile() {
    let store = SettingsStore::in_memory();
    let mut s = store.state().settings;
    s.active_profile = "../../etc".into();
    store.save_settings(s);
    assert_eq!(store.state().settings.active_profile, DEFAULT_PROFILE_ID);
}

#[test]
fn deleted_profile_directory_is_removed_on_flush() {
    let dir = tempfile::tempdir().unwrap();
    let store = SettingsStore::open(dir.path());
    let meta = store.create_profile("Temp", "#123456").unwrap();
    store.flush_now().unwrap();
    assert!(dir.path().join("profiles").join(&meta.id).join("profile.json").exists());
    store.delete_profile(&meta.id).unwrap();
    store.flush_now().unwrap();
    assert!(!dir.path().join("profiles").join(&meta.id).exists());
}

#[test]
fn reset_restores_a_fresh_default_state() {
    let dir = tempfile::tempdir().unwrap();
    let store = SettingsStore::open(dir.path());
    let other = store.create_profile("Other", "#111").unwrap();
    store.flush_now().unwrap();
    assert!(dir.path().join("profiles").join(&other.id).exists());
    store.reset();
    let st = store.state();
    assert_eq!(st.profiles.len(), 1);
    assert!(st.profile.tabs.is_empty());
    assert!(!dir.path().join("profiles").join(&other.id).exists());
}

#[test]
fn ts_shapes_are_camel_case() {
    assert!(
        serde_json::to_value(FileScope { start_collapsed: true, ..Default::default() })
            .unwrap()
            .get("startCollapsed")
            .is_some()
    );
    assert_eq!(serde_json::to_value(Profile::default()).unwrap()["fileColours"], serde_json::json!({}));
    let v = serde_json::to_value(PinSetting::Ref { name: "refs/remotes/origin/main".into() }).unwrap();
    assert_eq!(v, serde_json::json!({"kind": "ref", "name": "refs/remotes/origin/main"}));
    assert_eq!(serde_json::to_value(PinSetting::Off).unwrap(), serde_json::json!({"kind": "off"}));
    assert_eq!(serde_json::to_value(DateFormat::Ymd24h).unwrap(), "ymd24h");
    assert_eq!(serde_json::to_value(DateFormat::DmyDot24h).unwrap(), "dmydot24h");
    // The editor setting is an opener id (from `listOpeners`) or a custom template.
    assert_eq!(
        serde_json::to_value(EditorChoice::Opener { id: "jetbrains-phpstorm".into() }).unwrap(),
        serde_json::json!({"kind": "opener", "id": "jetbrains-phpstorm"})
    );
    assert_eq!(
        serde_json::to_value(EditorChoice::Custom { template: "subl {file}:{line}".into() }).unwrap(),
        serde_json::json!({"kind": "custom", "template": "subl {file}:{line}"})
    );
}

/// The Fetch/Pull button's default is Fetch All; files without it load so.
#[test]
fn the_sync_button_defaults_to_fetch_all() {
    assert_eq!(AppSettings::default().sync_button, SyncButtonMode::FetchAll);
    let s: AppSettings = serde_json::from_value(serde_json::json!({"version": SETTINGS_VERSION})).unwrap();
    assert_eq!(s.sync_button, SyncButtonMode::FetchAll);
    assert_eq!(serde_json::to_value(SyncButtonMode::PullFfOrMerge).unwrap(), "pullFfOrMerge");
}

// --- branch presets ---
#[test]
fn presets_settings_default_and_round_trip() {
    use gitvolt_graph::{
        Author, BranchPicks, BranchPreset, CollapsePlacement, Matcher, PresetAction, PresetScope, Rule,
    };
    let s = AppSettings::default();
    assert_eq!(s.builtin_presets.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["all", "all-collapsed", "mine"]);
    assert!(s.builtin_presets.iter().all(|p| p.in_cycle));
    assert!(s.collapse_hover_open);
    assert_eq!(s.collapse_placement, CollapsePlacement::KeepDateOrder);
    let old: AppSettings = serde_json::from_value(serde_json::json!({"version": SETTINGS_VERSION})).unwrap();
    assert_eq!(
        (old.builtin_presets, old.collapse_hover_open),
        (s.builtin_presets.clone(), true),
        "a file from before presets gets the defaults"
    );
    assert!(serde_json::to_value(&s).unwrap().get("branchPresets").is_none(), "no presets: not written");

    let preset = |id: &str| BranchPreset {
        id: id.into(),
        name: "Mine, others folded".into(),
        color: "green".into(),
        scope: PresetScope::Repo,
        rules: vec![
            Rule { action: PresetAction::Show, matcher: Matcher::CommitsBy { author: Author::Me } },
            Rule { action: PresetAction::Collapse, matcher: Matcher::NameMatches { patterns: "feature/*".into() } },
        ],
        otherwise: PresetAction::Hide,
        fold_merged: true,
        ghost_lines: false,
        ghost_picks: true,
        in_cycle: true,
    };
    let repo = RepoSettings {
        branch_preset: Some("custom".into()),
        branch_presets: vec![preset("p1")],
        custom_preset: Some(preset("custom")),
        branch_picks: [(
            "custom".to_string(),
            BranchPicks { shown: vec!["spike/x".into()], hidden: vec!["bot/y".into()], ..Default::default() },
        )]
        .into(),
        trunk_patterns: vec!["release/*".into()],
        ..Default::default()
    };
    let mut p = Profile::new("default", "Default", "#4d88ff");
    p.repos.insert("/r".into(), repo);
    let json = serde_json::to_value(&p).unwrap();
    assert_eq!(json["repos"]["/r"]["branchPicks"]["custom"]["hidden"], serde_json::json!(["bot/y"]));
    assert_eq!(
        json["repos"]["/r"]["customPreset"]["rules"][0]["matcher"],
        serde_json::json!({"kind": "commitsBy", "author": {"kind": "me"}})
    );
    assert_eq!(serde_json::from_value::<Profile>(json).unwrap(), p);
    let mut old = serde_json::to_value(preset("p2")).unwrap();
    old.as_object_mut().unwrap().remove("ghostPicks");
    assert!(!serde_json::from_value::<BranchPreset>(old).unwrap().ghost_picks, "a preset from before the option: off");

    let plain = serde_json::to_value(RepoSettings::default()).unwrap();
    for key in ["branchPreset", "branchPresets", "customPreset", "branchPicks", "trunkPatterns"] {
        assert!(plain.get(key).is_none(), "{key} written for a repository without presets");
    }
}
// --- end branch presets ---

/// What reading the active profile costs, the user's shape (20 tabs, 100 recent, 200 repositories with
/// collapsed folders): `cargo test -p gitvolt-core --lib settings::tests::measure_profile_reads -- --ignored --nocapture`.
#[test]
#[ignore = "a measurement, not a check"]
fn measure_profile_reads() {
    let store = SettingsStore::in_memory();
    let mut p = store.active_profile();
    p.tabs = (0..20)
        .map(|i| TabState { id: format!("t{i}"), path: Some(format!("/work/repo-{i}")), ..Default::default() })
        .collect();
    p.recent = (0..100)
        .map(|i| RecentRepo { path: format!("/work/repo-{i}"), name: format!("repo-{i}"), pinned: false, opened_at: 0 })
        .collect();
    p.repos = (0..200)
        .map(|i| {
            (
                format!("/work/repo-{i}"),
                RepoSettings {
                    collapsed: (0..100).map(|f| format!("local:folder-{f}")).collect(),
                    ..Default::default()
                },
            )
        })
        .collect();
    store.save_profile(p).unwrap();
    let t = std::time::Instant::now();
    for _ in 0..1000 {
        std::hint::black_box(store.active_profile());
    }
    println!("active_profile(): {:.1} µs", t.elapsed().as_secs_f64() * 1000.);
    let t = std::time::Instant::now();
    for _ in 0..1000 {
        std::hint::black_box(store.profile_accounts());
    }
    println!("profile_accounts(): {:.1} µs", t.elapsed().as_secs_f64() * 1000.);
}

// --- network ---
#[test]
fn a_profile_saved_before_the_network_settings_loads_with_their_defaults() {
    let mut v = serde_json::to_value(Profile::default()).unwrap();
    for k in ["systemCertificates", "extraCaFile", "proxyMode", "proxyUrl", "proxyBypass", "proxyPassword"] {
        assert!(v.as_object_mut().unwrap().remove(k).is_some(), "{k}");
    }
    let p: Profile = serde_json::from_value(v).unwrap();
    assert!(p.system_certificates, "the system's trust store by default");
    assert_eq!(p.proxy_mode, crate::network::ProxyMode::Environment);
    assert_eq!((p.extra_ca_file, p.proxy_url, p.proxy_bypass, p.proxy_password), (None, None, None, None));
}

#[test]
fn a_saved_profile_keeps_the_stores_proxy_password_record_and_never_a_password_in_its_url() {
    let dir = tempfile::tempdir().unwrap();
    let store = SettingsStore::open(dir.path());
    store.set_proxy_password(DEFAULT_PROFILE_ID, Some(crate::forge::TokenStorage::Keyring)).unwrap();
    let mut p = store.active_profile();
    p.proxy_mode = crate::network::ProxyMode::Manual;
    p.proxy_url = Some("http://ada:hunter2-proxy@proxy.example.com:3128".into());
    p.proxy_password = None;
    store.save_profile(p).unwrap();
    store.flush_now().unwrap();
    let p = store.active_profile();
    assert_eq!(p.proxy_url.as_deref(), Some("http://ada@proxy.example.com:3128"));
    assert_eq!(p.proxy_password, Some(crate::forge::TokenStorage::Keyring), "the UI's copy doesn't replace it");
    let file =
        std::fs::read_to_string(dir.path().join("profiles").join(DEFAULT_PROFILE_ID).join("profile.json")).unwrap();
    assert!(!file.contains("hunter2-proxy"), "{file}");
    let mut p = store.active_profile();
    p.proxy_url = Some("http://ada:hunter2/proxy@proxy.example.com:3128".into());
    store.save_profile(p).unwrap();
    store.flush_now().unwrap();
    assert_eq!(store.active_profile().proxy_url.as_deref(), Some("http://ada@proxy.example.com:3128"));
    let file =
        std::fs::read_to_string(dir.path().join("profiles").join(DEFAULT_PROFILE_ID).join("profile.json")).unwrap();
    assert!(!file.contains("hunter2"), "a / in the password doesn't keep it: {file}");
}

#[test]
fn one_profiles_manual_proxy_stays_out_of_another() {
    let store = SettingsStore::in_memory();
    let work = store.create_profile("Work", "#ff8800").unwrap();
    let mut p = store.active_profile();
    p.proxy_mode = crate::network::ProxyMode::Manual;
    p.proxy_url = Some("http://proxy.example.com:3128".into());
    store.save_profile(p).unwrap();
    let state = store.switch_profile(&work.id).unwrap();
    assert_eq!(crate::network::NetworkSettings::of(&state.profile), crate::network::NetworkSettings::default());
    let back = store.switch_profile(DEFAULT_PROFILE_ID).unwrap();
    assert!(matches!(
        crate::network::NetworkSettings::of(&back.profile).proxy,
        crate::network::ProxySetting::Manual { ref url, .. } if url == "http://proxy.example.com:3128"
    ));
}
