use super::*;

#[tokio::test]
async fn forge_account_requests_round_trip_and_the_token_never_shows() {
    use crate::forge::fake::{FakeConnector, FakeProvider, MemTokens};
    use crate::forge::{ForgeKind, TokenStorage};
    const TOKEN: &str = "glpat-FAKE-test-token";
    let tokens = MemTokens::new(TokenStorage::File);
    let api = api().with_forge(
        FakeConnector::with(TOKEN, FakeProvider::new(ForgeKind::GitLab, "gitlab.example.com")),
        tokens.clone(),
    );
    let req: Request = serde_json::from_value(serde_json::json!({"method": "addForgeAccount", "params": {"host": "gitlab.example.com", "kind": "gitlab", "token": TOKEN}})).unwrap();
    assert!(!format!("{req:?}").contains(TOKEN), "Request's Debug (the dispatch log) never shows a token");
    let added = api.dispatch(req).await.unwrap();
    assert_eq!(added["account"]["storage"], "file");
    assert!(!added.to_string().contains(TOKEN));
    let list =
        api.dispatch(serde_json::from_value(serde_json::json!({"method": "forgeAccounts"})).unwrap()).await.unwrap();
    assert_eq!(list[0]["account"]["user"]["username"], "ada");
    assert_eq!(list[0]["status"]["kind"], "ok");
    let page = api.dispatch(serde_json::from_value(serde_json::json!({"method": "forgeTokenPage", "params": {"host": "https://gitlab.example.com/", "kind": "gitlab"}})).unwrap()).await.unwrap();
    assert!(page.as_str().unwrap().starts_with("https://gitlab.example.com/-/user_settings/personal_access_tokens?"));
    // A host's forge: by its name, else as the connector asked it (the fake asks no host).
    let kind = |host: &str| {
        serde_json::from_value::<Request>(serde_json::json!({"method": "detectForge", "params": {"host": host}}))
            .unwrap()
    };
    assert_eq!(api.dispatch(kind("https://Codeberg.org/")).await.unwrap(), "forgejo");
    assert_eq!(api.dispatch(kind("git.example.dev")).await.unwrap(), "generic");
    assert_eq!(api.dispatch(kind("not a host")).await.unwrap_err().kind, GbErrorKind::InvalidInput);
    api.dispatch(
        serde_json::from_value(
            serde_json::json!({"method": "removeForgeAccount", "params": {"host": "gitlab.example.com"}}),
        )
        .unwrap(),
    )
    .await
    .unwrap();
    assert!(tokens.map.lock().unwrap().is_empty());
    let none =
        api.dispatch(serde_json::from_value(serde_json::json!({"method": "forgeAccounts"})).unwrap()).await.unwrap();
    assert_eq!(none, serde_json::json!([]));
}

#[tokio::test]
async fn deleting_a_profile_deletes_its_tokens() {
    use crate::forge::fake::{FakeConnector, FakeProvider, MemTokens};
    use crate::forge::{ForgeKind, TokenStorage};
    const TOKEN: &str = "glpat-FAKE-test-token";
    let tokens = MemTokens::new(TokenStorage::Keyring);
    let api = api().with_forge(
        FakeConnector::with(TOKEN, FakeProvider::new(ForgeKind::GitLab, "gitlab.example.com")),
        tokens.clone(),
    );
    let work = api
        .dispatch(req(serde_json::json!({"method": "createProfile", "params": {"name": "Work", "color": "#336699"}})))
        .await
        .unwrap();
    let id = work["id"].as_str().unwrap().to_string();
    api.dispatch(req(serde_json::json!({"method": "switchProfile", "params": {"id": id}}))).await.unwrap();
    let added = api.dispatch(req(serde_json::json!({"method": "addForgeAccount", "params": {"host": "gitlab.example.com", "kind": "gitlab", "token": TOKEN}}))).await.unwrap();
    let account = added["account"]["id"].as_str().unwrap();
    assert_eq!(tokens.token_for(&id, "gitlab.example.com", account).as_deref(), Some(TOKEN));
    api.dispatch(req(serde_json::json!({"method": "switchProfile", "params": {"id": "default"}}))).await.unwrap();
    api.dispatch(req(serde_json::json!({"method": "deleteProfile", "params": {"id": id}}))).await.unwrap();
    assert!(tokens.map.lock().unwrap().is_empty(), "no orphaned token");
}
#[tokio::test]
async fn forge_avatars_come_before_gravatar_and_follow_their_setting() {
    use crate::forge::fake::{FakeConnector, FakeProvider, MemTokens};
    use crate::forge::{ForgeKind, TokenStorage};
    const TOKEN: &str = "glpat-FAKE-test-token";
    let mut p = FakeProvider::new(ForgeKind::GitLab, "gitlab.example.com");
    p.avatars.insert(
        "grace@example.com".into(),
        crate::avatar::AvatarPayload { mime: "image/png".into(), base64: "Rk9SR0U=".into() },
    );
    let conn = Arc::new(FakeConnector::default());
    let fake = conn.add(TOKEN, p);
    let api = api().with_avatars(Arc::new(FakeAvatars)).with_forge(conn, MemTokens::new(TokenStorage::Keyring));
    api.dispatch(req(serde_json::json!({"method": "addForgeAccount", "params": {"host": "gitlab.example.com", "kind": "gitlab", "token": TOKEN}}))).await.unwrap();
    let r = TestRepo::new();
    r.commit("a");
    r.git(&["remote", "add", "origin", "https://gitlab.example.com/group/project.git"]);
    let id = open(&api, &r).await as u32;
    let elsewhere = TestRepo::new();
    elsewhere.commit("a");
    elsewhere.git(&["remote", "add", "origin", "https://gitlab.other.example/group/project.git"]);
    let other = open(&api, &elsewhere).await as u32;
    let asked = || fake.calls().iter().filter(|c| c.starts_with("avatar ")).count();
    // Not the tab's own forge (or no tab): the email isn't sent to the account.
    for params in [
        serde_json::json!({"email": "grace@example.com", "repo": other}),
        serde_json::json!({"email": "grace@example.com"}),
    ] {
        assert!(
            api.dispatch(req(serde_json::json!({"method": "avatar", "params": params}))).await.unwrap().is_null(),
            "Gravatar has none"
        );
    }
    assert_eq!(asked(), 0);
    let ask = |email: &'static str| {
        api.dispatch(req(serde_json::json!({"method": "avatar", "params": {"email": email, "repo": id}})))
    };
    assert_eq!(ask("grace@example.com").await.unwrap()["base64"], "Rk9SR0U=", "the forge's first");
    assert_eq!(asked(), 1);
    assert_eq!(ask("ada@example.com").await.unwrap()["base64"], "iVBO", "then Gravatar");
    api.dispatch(req(serde_json::json!({"method": "saveSettings", "params": {"settings": {"forgeAvatars": false}}})))
        .await
        .unwrap();
    assert!(ask("grace@example.com").await.unwrap().is_null(), "off: the forge isn't asked");
    assert_eq!(ask("ada@example.com").await.unwrap()["base64"], "iVBO");
}

/// The default trunk follows the root of the remotes' forks, from cached forge data only; a
/// lookup that learns a fork relationship refreshes the graph once.
#[tokio::test]
async fn the_default_trunk_follows_the_fork_root_once_the_forge_says_so() {
    use crate::forge::fake::{FakeConnector, FakeProvider, MemTokens, project};
    use crate::forge::{ForgeKind, TokenStorage};
    const TOKEN: &str = "glpat-FAKE-test-token";
    const HOST: &str = "gitlab.example.com";
    let p = FakeProvider::new(ForgeKind::GitLab, HOST);
    // Reversed naming: origin is the original, upstream the fork.
    p.projects.lock().unwrap().insert("group/project".into(), project(HOST, "group/project", None, 1));
    p.projects.lock().unwrap().insert("ada/project".into(), project(HOST, "ada/project", Some("group/project"), 1));
    let api = api().with_forge(FakeConnector::with(TOKEN, p), MemTokens::new(TokenStorage::Keyring));
    api.dispatch(req(
        serde_json::json!({"method": "addForgeAccount", "params": {"host": HOST, "kind": "gitlab", "token": TOKEN}}),
    ))
    .await
    .unwrap();
    let r = TestRepo::new();
    r.commit("base");
    r.git(&["remote", "add", "origin", &format!("https://{HOST}/group/project.git")]);
    r.git(&["remote", "add", "upstream", &format!("https://{HOST}/ada/project.git")]);
    r.git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
    r.git(&["update-ref", "refs/remotes/upstream/main", "HEAD"]);
    r.git(&["branch", "-q", "--set-upstream-to", "origin/main", "main"]);
    r.git(&["branch", "-q", "--track", "up", "upstream/main"]);
    // main pushes to upstream: that fork is yours (`snapshot::fork_of`).
    r.git(&["config", "branch.main.pushRemote", "upstream"]);
    let id = open(&api, &r).await as u32;
    let pinned = || async {
        api.dispatch(req(serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null}}))).await.unwrap()
    };
    let trunk = |g: serde_json::Value| g["pinnedRefs"].clone();
    let first = pinned().await;
    assert_eq!(
        trunk(first.clone()),
        serde_json::json!(["refs/heads/up", "refs/remotes/upstream/main"]),
        "no forge data yet: upstream is the root by convention"
    );
    assert!(first["fork"].is_null(), "an account covers origin's host: no fork until the forge says so");
    let mut events = api.subscribe();
    let projects = || {
        api.dispatch(req(serde_json::json!({"method": "forgeRepoProjects", "params": {"repo": id, "refresh": false}})))
    };
    projects().await.unwrap();
    let refreshes = |rx: &mut broadcast::Receiver<AppEvent>| {
        std::iter::from_fn(|| rx.try_recv().ok())
            .filter(|e| matches!(e, AppEvent::RefsUpdated { repo } if *repo == id))
            .count()
    };
    assert_eq!(refreshes(&mut events), 1, "the fork data moved the trunk: one refresh");
    let known = pinned().await;
    assert_eq!(
        trunk(known.clone()),
        serde_json::json!(["refs/remotes/origin/main", "refs/heads/main"]),
        "origin is the root, its main first: main, tracking it, with it"
    );
    let fork = serde_json::json!({"fork": "upstream", "original": "origin", "host": HOST, "hostKind": "gitlab", "detectedBy": "forge", "trunk": "refs/remotes/origin/main", "forkTrunk": "refs/remotes/upstream/main", "trunkBranches": ["refs/heads/main", "refs/heads/up"]});
    assert_eq!(known["fork"], fork);
    // Whatever the pin: the commit panel's notice needs it.
    let off = api
        .dispatch(req(
            serde_json::json!({"method": "graph", "params": {"repo": id, "limit": null, "pin": {"kind": "off"}}}),
        ))
        .await
        .unwrap();
    assert_eq!(off["fork"], fork);
    projects().await.unwrap();
    assert_eq!(refreshes(&mut events), 0, "nothing new: no refresh");
}

#[tokio::test]
async fn a_video_opens_with_the_default_app_from_a_private_copy_in_the_cache() {
    use crate::forge::fake::{FakeConnector, FakeProvider, MemTokens, project};
    use crate::forge::{ForgeImage, ForgeKind, TokenStorage};
    const TOKEN: &str = "glpat-FAKE-test-token";
    const HOST: &str = "gitlab.example.com";
    let clip = "https://gitlab.example.com/group/project/uploads/0123456789abcdef0123456789abcdef/screen.mp4";
    let p = FakeProvider::new(ForgeKind::GitLab, HOST);
    p.projects.lock().unwrap().insert("group/project".into(), project(HOST, "group/project", None, 1));
    p.videos
        .lock()
        .unwrap()
        .insert(clip.into(), ForgeImage::Found { mime: "video/mp4".into(), base64: "AAAAIGZ0eXBpc29t".into() });
    p.videos.lock().unwrap().insert(format!("{clip}2"), ForgeImage::Missing { reason: "larger than 100 MB".into() });
    let cache = tempfile::tempdir().unwrap();
    let opened = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen = opened.clone();
    let api = api()
        .with_forge(FakeConnector::with(TOKEN, p), MemTokens::new(TokenStorage::Keyring))
        .with_open_cache(cache.path().to_path_buf())
        .with_url_opener(Arc::new(move |u: &str| {
            seen.lock().unwrap().push(u.to_string());
            Ok(())
        }));
    api.dispatch(req(
        serde_json::json!({"method": "addForgeAccount", "params": {"host": HOST, "kind": "gitlab", "token": TOKEN}}),
    ))
    .await
    .unwrap();
    let r = TestRepo::new();
    r.commit("base");
    r.git(&["remote", "add", "origin", &format!("https://{HOST}/group/project.git")]);
    let id = open(&api, &r).await as u32;
    let open_video = |url: String| {
        api.dispatch(req(
            serde_json::json!({"method": "forgeOpenVideo", "params": {"repo": id, "url": url, "userAllowed": false}}),
        ))
    };
    open_video(clip.into()).await.unwrap();
    let path = std::path::PathBuf::from(opened.lock().unwrap()[0].clone());
    // Canonical: macOS's temp dir is behind a symlink (`/var` is `/private/var`).
    let cache_dir = crate::platform::fs::canonicalize(cache.path()).unwrap();
    assert!(path.starts_with(&cache_dir) && path.file_name().unwrap() == "screen.mp4", "{path:?}");
    assert_eq!(std::fs::read(&path).unwrap(), b"\0\0\0 ftypisom");
    let e = open_video(format!("{clip}2")).await.unwrap_err();
    assert_eq!(e.message, "Couldn't load the video: larger than 100 MB");
    assert_eq!(opened.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn repo_projects_without_a_forge_list_the_remotes_unmapped() {
    let r = TestRepo::new();
    r.commit("a");
    r.git(&["remote", "add", "origin", "https://gitlab.example.com/group/project.git"]);
    let api = api();
    let id = open(&api, &r).await as u32;
    let rp = api
        .dispatch(req(serde_json::json!({"method": "forgeRepoProjects", "params": {"repo": id, "refresh": false}})))
        .await
        .unwrap();
    assert_eq!(
        rp,
        serde_json::json!({"remotes": [{"remote": "origin", "host": "gitlab.example.com", "path": "group/project", "account": null, "accountId": null, "project": null, "error": null}], "target": null, "targetChosen": false})
    );
}
#[tokio::test]
async fn a_repository_uses_the_forge_account_it_chose() {
    use crate::forge::fake::{FakeConnector, FakeProvider, MemTokens, project};
    use crate::forge::{ForgeKind, ForgeUser, TokenStorage};
    const TOKEN1: &str = "glpat-FAKE-private-token";
    const TOKEN2: &str = "glpat-FAKE-work-token";
    const HOST: &str = "gitlab.example.com";
    let conn = Arc::new(FakeConnector::default());
    let private = FakeProvider::new(ForgeKind::GitLab, HOST);
    private.projects.lock().unwrap().insert("group/project".into(), project(HOST, "group/project", None, 1));
    // Work's GitLab takes native stacked MRs (19.1); the private account's (18.9) doesn't.
    let work = FakeProvider {
        user: ForgeUser { id: 2, ..crate::forge::fake::user("Grace") },
        version: Some("19.1.0-ee".into()),
        ..FakeProvider::new(ForgeKind::GitLab, HOST)
    };
    work.projects.lock().unwrap().insert("group/project".into(), project(HOST, "group/project", None, 2));
    conn.add(TOKEN1, private);
    conn.add(TOKEN2, work);
    let api = api().with_forge(conn, MemTokens::new(TokenStorage::Keyring));
    api.dispatch(req(
        serde_json::json!({"method": "addForgeAccount", "params": {"host": HOST, "kind": "gitlab", "token": TOKEN1}}),
    ))
    .await
    .unwrap();
    let work = api.dispatch(req(serde_json::json!({"method": "addForgeAccount", "params": {"host": HOST, "kind": "gitlab", "token": TOKEN2}}))).await.unwrap();
    let work_id = work["account"]["id"].as_str().unwrap().to_string();
    let r = TestRepo::new();
    r.commit("a");
    r.git(&["remote", "add", "origin", &format!("https://{HOST}/group/project.git")]);
    let id = open(&api, &r).await as u32;
    let path = crate::platform::fs::canonicalize(r.path()).unwrap().display().to_string();
    let mut profile = api.store().active_profile();
    profile
        .repos
        .insert(path, crate::settings::RepoSettings { forge_account: Some(work_id.clone()), ..Default::default() });
    api.store().save_profile(profile).unwrap();
    let rp = api
        .dispatch(req(serde_json::json!({"method": "forgeRepoProjects", "params": {"repo": id, "refresh": false}})))
        .await
        .unwrap();
    assert_eq!(
        (rp["remotes"][0]["accountId"].as_str(), rp["remotes"][0]["project"]["id"].as_u64()),
        (Some(work_id.as_str()), Some(2)),
        "{rp}"
    );
    let list = api
        .dispatch(req(serde_json::json!({"method": "forgeMrList", "params": {"repo": id, "filter": "all"}})))
        .await
        .unwrap();
    assert_eq!(list["project"]["id"].as_u64(), Some(2), "the chosen account's provider answered");
    let stack = api.dispatch(req(serde_json::json!({"method": "forgeStack", "params": {"repo": id, "branches": [], "base": "main", "baseRef": "refs/heads/main"}}))).await.unwrap();
    assert_eq!(stack["mode"], "native", "stacked MRs use the chosen account too: {stack}");
}

#[tokio::test]
async fn forge_mr_requests_reach_the_repos_target_project() {
    use crate::forge::fake::{FakeConnector, FakeProvider, MemTokens, mr, project};
    use crate::forge::{ForgeKind, MrState, TokenStorage};
    const TOKEN: &str = "glpat-FAKE-test-token";
    let mut p = FakeProvider::new(ForgeKind::GitLab, "gitlab.example.com");
    p.projects.lock().unwrap().insert("group/project".into(), project("gitlab.example.com", "group/project", None, 1));
    p.mrs.lock().unwrap().push(mr(12, "group/project", "dev", MrState::Open));
    // --- the merge guard reads the MR and the project's default ---
    p.settings = Some(crate::forge::ForgeProjectSettings {
        merge_methods: vec![],
        squash: crate::forge::SquashOption::DefaultOff,
        delete_source_branch: false,
    });
    p.details.lock().unwrap().insert(
        12,
        crate::forge::ForgeMrDetail {
            mr: mr(12, "group/project", "dev", MrState::Open),
            description: String::new(),
            reviewers: vec![],
            assignees: vec![],
            merge_status: crate::forge::MergeStatus::Mergeable,
            squash: None,
            delete_source_branch: None,
            body_html: None,
            base_sha: None,
            subscribed: None,
            update: None,
            merged_sha: None,
        },
    );
    let conn = Arc::new(FakeConnector::default());
    let fake = conn.add(TOKEN, p);
    let api = api().with_forge(conn, MemTokens::new(TokenStorage::Keyring));
    api.dispatch(req(serde_json::json!({"method": "addForgeAccount", "params": {"host": "gitlab.example.com", "kind": "gitlab", "token": TOKEN}}))).await.unwrap();
    let r = TestRepo::new();
    r.commit("a");
    r.git(&["remote", "add", "origin", "https://gitlab.example.com/group/project.git"]);
    let id = open(&api, &r).await as u32;
    let list = api
        .dispatch(req(serde_json::json!({"method": "forgeMrList", "params": {"repo": id, "filter": "all"}})))
        .await
        .unwrap();
    assert_eq!(
        (list["kind"].as_str(), list["remote"].as_str(), list["mrs"][0]["number"].as_u64()),
        (Some("gitlab"), Some("origin"), Some(12))
    );
    let badges = api.dispatch(req(serde_json::json!({"method": "forgeBranchMrs", "params": {"repo": id, "refs": ["refs/remotes/origin/dev"]}}))).await.unwrap();
    assert_eq!(badges["mrs"][0]["remoteRef"], "refs/remotes/origin/dev");
    let e = api.dispatch(req(serde_json::json!({"method": "forgeReply", "params": {"repo": id, "number": 12, "discussion": null, "body": " "}}))).await.unwrap_err();
    assert_eq!(e.message, "Write a reply first");
    // --- comment actions: names and bodies are checked before the forge is asked ---
    let note = serde_json::json!({"discussion": "d1", "note": "101"});
    let e = api.dispatch(req(serde_json::json!({"method": "forgeReact", "params": {"repo": id, "number": 12, "note": note, "name": "<b>", "on": true}}))).await.unwrap_err();
    assert_eq!(e.message, "That isn't an emoji name");
    let e = api.dispatch(req(serde_json::json!({"method": "forgeEditNote", "params": {"repo": id, "number": 12, "note": note, "body": "  "}}))).await.unwrap_err();
    assert_eq!(e.message, "A comment can't be empty: delete it instead");
    let reacted = api.dispatch(req(serde_json::json!({"method": "forgeReact", "params": {"repo": id, "number": 12, "note": note, "name": "thumbsup", "on": true}}))).await.unwrap();
    assert_eq!(
        (reacted[0]["name"].as_str(), reacted[0]["count"].as_u64(), reacted[0]["mine"].as_bool()),
        (Some("thumbsup"), Some(1), Some(true))
    );
    let edited = api.dispatch(req(serde_json::json!({"method": "forgeEditNote", "params": {"repo": id, "number": 12, "note": note, "body": "Better"}}))).await.unwrap();
    assert_eq!(edited["body"], "Better");
    api.dispatch(req(
        serde_json::json!({"method": "forgeDeleteNote", "params": {"repo": id, "number": 12, "note": note}}),
    ))
    .await
    .unwrap();
    assert!(
        ["react 12 101 thumbsup true", "edit_note 12 101 Better", "delete_note 12 101"]
            .iter()
            .all(|c| fake.calls().iter().any(|x| x == c)),
        "{:?}",
        fake.calls()
    );
    assert!(!fake.calls().iter().any(|c| c.contains("<b>")));
    let state = api.dispatch(req(serde_json::json!({"method": "forgeResolve", "params": {"repo": id, "number": 12, "discussion": "d2", "resolved": true}}))).await.unwrap();
    assert_eq!(state["resolved"], true);
    assert!(fake.calls().iter().any(|c| c == "resolve 12 d2 true"));
    // --- end comment actions ---
    let merged = api.dispatch(req(serde_json::json!({"method": "forgeMerge", "params": {"repo": id, "number": 12, "options": {"method": null, "squash": true, "deleteSourceBranch": null, "expectedSha": null}}}))).await.unwrap();
    assert_eq!(merged["state"], "merged");
    assert!(fake.calls().iter().any(|c| c == "merge 12 Some(true)"));
}

// --- review comments ---
#[tokio::test]
async fn forge_review_requests_reach_the_repos_target_project() {
    use crate::forge::fake::{FakeConnector, FakeProvider, MemTokens, fake_refs, project};
    use crate::forge::{ForgeKind, TokenStorage};
    use serde_json::json;
    const TOKEN: &str = "glpat-FAKE-test-token";
    let p = FakeProvider::new(ForgeKind::GitLab, "gitlab.example.com");
    p.projects.lock().unwrap().insert("group/project".into(), project("gitlab.example.com", "group/project", None, 1));
    let conn = Arc::new(FakeConnector::default());
    let fake = conn.add(TOKEN, p);
    let api = api().with_forge(conn, MemTokens::new(TokenStorage::Keyring));
    api.dispatch(req(json!({"method": "addForgeAccount", "params": {"host": "gitlab.example.com", "kind": "gitlab", "token": TOKEN}}))).await.unwrap();
    let r = TestRepo::new();
    r.commit("a");
    r.git(&["remote", "add", "origin", "https://gitlab.example.com/group/project.git"]);
    let id = open(&api, &r).await as u32;
    let comment = |body: &str| json!({"anchor": {"path": "README.md", "oldPath": "README.md", "start": null, "end": {"kind": "added", "oldLine": 2, "newLine": 2}}, "body": body, "refs": serde_json::to_value(fake_refs()).unwrap()});
    let draft = api
        .dispatch(req(
            json!({"method": "forgeAddDraft", "params": {"repo": id, "number": 12, "comment": comment("Why?")}}),
        ))
        .await
        .unwrap();
    assert_eq!(draft["position"]["line"], 2);
    let state =
        api.dispatch(req(json!({"method": "forgeReviewDrafts", "params": {"repo": id, "number": 12}}))).await.unwrap();
    assert_eq!((state["drafts"].as_array().unwrap().len(), state["canDraft"].as_bool()), (1, Some(true)));
    let out = api.dispatch(req(json!({"method": "forgeSubmitReview", "params": {"repo": id, "number": 12, "review": {"event": "comment", "body": ""}}}))).await.unwrap();
    assert_eq!(
        out,
        json!({"published": 1, "eventError": null, "bodyPosted": false, "eventSent": false, "fallback": false})
    );
    let e = api
        .dispatch(req(
            json!({"method": "forgeCommentNow", "params": {"repo": id, "number": 12, "comment": comment(" ")}}),
        ))
        .await
        .unwrap_err();
    assert_eq!(e.message, "Write a comment first");
    assert_eq!(
        api.dispatch(req(json!({"method": "forgeDiscardReview", "params": {"repo": id, "number": 12}}))).await.unwrap(),
        json!(0)
    );
    assert!(
        ["add_draft 12 README.md:2 Why?", "submit_review 12 Comment "]
            .iter()
            .all(|c| fake.calls().iter().any(|x| x == c)),
        "{:?}",
        fake.calls()
    );
}
// --- end review comments ---

mod create_mr {
    use super::*;
    use crate::forge::fake::{FakeConnector, FakeProvider, MemTokens, project};
    use crate::forge::*;
    use serde_json::{Value, json};

    const TOKEN: &str = "glpat-FAKE-test-token";
    const HOST: &str = "gitlab.example.com";

    async fn ask(api: &Api, method: &str, params: Value) -> Result<Value, GbError> {
        api.dispatch(serde_json::from_value(json!({ "method": method, "params": params })).unwrap()).await
    }

    /// main (its local copy of origin/main), then feature: "Add login" (with a body), "Fix typo".
    fn branched(with_templates: bool) -> TestRepo {
        let r = TestRepo::new();
        if with_templates {
            r.write(".gitlab/merge_request_templates/Default.md", "## Why\n");
            r.write(".gitlab/merge_request_templates/Bug.md", "## Bug\n");
            r.git(&["add", "-A"]);
            r.git(&["commit", "-q", "-m", "templates"]);
        } else {
            r.commit("one");
        }
        r.git(&["remote", "add", "origin", "https://gitlab.example.com/group/project.git"]);
        r.git(&["update-ref", "refs/remotes/origin/main", "main"]);
        r.switch_new("feature");
        r.commit("Add login\n\nWhy it matters.");
        r.commit("Fix typo");
        r
    }

    fn provider() -> FakeProvider {
        FakeProvider {
            settings: Some(ForgeProjectSettings {
                merge_methods: vec![MergeMethod::Merge],
                squash: SquashOption::DefaultOn,
                delete_source_branch: true,
            }),
            templates: Some(vec![MrTemplate {
                name: "Default".into(),
                path: ".gitlab/merge_request_templates/Default.md".into(),
                body: "## From the forge".into(),
            }]),
            ..FakeProvider::new(ForgeKind::GitLab, HOST)
        }
    }

    async fn setup(p: FakeProvider, r: &TestRepo) -> (Api, Arc<FakeProvider>, u32) {
        p.projects.lock().unwrap().insert("group/project".into(), project(HOST, "group/project", None, 200));
        let conn = FakeConnector::with(TOKEN, p);
        let fake = conn.by_token.lock().unwrap()[TOKEN].clone();
        let api = api().with_forge(conn, MemTokens::new(TokenStorage::Keyring));
        ask(&api, "addForgeAccount", json!({"host": HOST, "kind": "gitlab", "token": TOKEN})).await.unwrap();
        let id = open(&api, r).await as u32;
        (api, fake, id)
    }

    fn context(id: u32) -> Value {
        json!({"repo": id, "remote": "origin", "sourceRemote": "origin", "branch": "feature", "target": "main"})
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_context_prefills_from_the_first_commit_and_the_forges_templates() {
        let r = branched(false);
        let (api, fake, id) = setup(provider(), &r).await;
        let v = ask(&api, "forgeCreateContext", context(id)).await.unwrap();
        assert_eq!(v["project"]["path"], "group/project");
        assert_eq!(v["sourceProject"], "group/project");
        assert_eq!(v["settings"]["squash"], "defaultOn");
        assert_eq!(
            (v["templates"][0]["body"].as_str(), v["templatesLocal"].as_bool()),
            (Some("## From the forge"), Some(false))
        );
        assert_eq!(v["firstCommit"], json!({"summary": "Add login", "body": "Why it matters.", "count": 2}));
        assert!(fake.calls().contains(&"templates main".to_string()), "{:?}", fake.calls());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn templates_fall_back_to_the_local_copy_of_the_target_when_the_forge_cant_be_asked() {
        let r = branched(true);
        let (api, _, id) = setup(FakeProvider { templates: None, ..provider() }, &r).await;
        let v = ask(&api, "forgeCreateContext", context(id)).await.unwrap();
        assert_eq!(v["templatesLocal"], true);
        let names: Vec<&str> = v["templates"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["Default", "Bug"]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_unknown_source_remote_says_so() {
        let r = branched(false);
        let (api, _, id) = setup(provider(), &r).await;
        let e = ask(
            &api,
            "forgeCreateContext",
            json!({"repo": id, "remote": "origin", "sourceRemote": "fork", "branch": "feature", "target": "main"}),
        )
        .await
        .unwrap_err();
        assert_eq!(e.message, "No remote fork");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_source_remote_on_another_host_is_refused() {
        let r = branched(false);
        r.git(&["remote", "add", "elsewhere", "https://github.com/someone/project.git"]);
        let (api, _, id) = setup(provider(), &r).await;
        let e = ask(
            &api,
            "forgeCreateContext",
            json!({"repo": id, "remote": "origin", "sourceRemote": "elsewhere", "branch": "feature", "target": "main"}),
        )
        .await
        .unwrap_err();
        assert_eq!(e.message, "elsewhere isn't on gitlab.example.com: choose a remote on the same forge");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn people_and_labels_are_asked_of_the_target_project() {
        let r = branched(false);
        let p = FakeProvider {
            people: vec![crate::forge::fake::user("Grace")],
            label_list: vec![ForgeLabel { name: "bug".into(), color: None, description: None }],
            ..provider()
        };
        let (api, fake, id) = setup(p, &r).await;
        let people =
            ask(&api, "forgeSearchUsers", json!({"repo": id, "remote": "origin", "query": "gra"})).await.unwrap();
        assert_eq!(people[0]["username"], "grace");
        let labels = ask(&api, "forgeLabels", json!({"repo": id, "remote": "origin", "query": "b"})).await.unwrap();
        assert_eq!(labels[0]["name"], "bug");
        assert!(fake.calls().contains(&"users gra".to_string()));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_create_reports_failed_parts_and_a_retry_completes_them() {
        let r = branched(false);
        let p = provider();
        *p.fail_parts.lock().unwrap() =
            vec![PartFailure { part: CreatePart::Reviewers, message: "not a collaborator".into() }];
        let (api, fake, id) = setup(p, &r).await;
        let req = json!({"source": {"project": "group/project", "branch": "feature"}, "targetBranch": "main", "title": "Add login", "description": "Why it matters.", "draft": false, "reviewers": [8], "assignees": [], "labels": ["bug"], "squash": true, "deleteSourceBranch": true});
        let out = ask(&api, "forgeCreateMr", json!({"repo": id, "remote": "origin", "req": req})).await.unwrap();
        assert_eq!(
            (out["mr"]["number"].as_u64(), out["mr"]["targetProject"].as_str()),
            (Some(1), Some("group/project"))
        );
        assert_eq!(out["failed"], json!([{"part": "reviewers", "message": "not a collaborator"}]));
        assert_eq!(fake.created.lock().unwrap()[0].labels, ["bug"]);
        let still = ask(
            &api,
            "forgeCompleteCreate",
            json!({"repo": id, "remote": "origin", "number": 1, "req": req, "parts": ["reviewers"]}),
        )
        .await
        .unwrap();
        assert_eq!(still, json!([]));
        assert!(fake.calls().contains(&"complete 1 [Reviewers]".to_string()), "{:?}", fake.calls());
    }
}
#[tokio::test]
async fn the_stack_requests_round_trip_with_prefills_from_the_repository() {
    use crate::forge::fake::{MemTokens, Solo, StackFake, stack_mr};
    use crate::forge::{MrState, TokenStorage};
    let fake = Arc::new(StackFake::new(
        "18.9.1-ee",
        vec![
            (stack_mr(1, "feature/a", "main", MrState::Open, "A"), ""),
            (stack_mr(2, "feature/b", "main", MrState::Open, "B"), ""),
        ],
    ));
    let api = api().with_forge(Arc::new(Solo(fake.clone())), MemTokens::new(TokenStorage::Keyring));
    api.dispatch(req(serde_json::json!({"method": "addForgeAccount", "params": {"host": "gitlab.example.com", "kind": "gitlab", "token": "glpat-FAKE-test-token"}}))).await.unwrap();
    let r = TestRepo::new();
    fixtures::stack(&r);
    r.git(&["remote", "add", "origin", "https://gitlab.example.com/group/project.git"]);
    let id = open(&api, &r).await;
    let branches = serde_json::json!(["feature/a", "feature/b", "feature/c"]);
    let v = api.dispatch(req(serde_json::json!({"method": "forgeStack", "params": {"repo": id, "branches": branches, "base": "main", "baseRef": "refs/heads/main"}}))).await.unwrap();
    assert_eq!(
        (v["mode"].as_str(), v["kind"].as_str(), v["remote"].as_str()),
        (Some("managed"), Some("gitlab"), Some("origin"))
    );
    assert_eq!(v["members"][1]["targetBranch"], "feature/a");
    assert_eq!(v["members"][2]["prefill"]["title"], "Work on feature/c");
    let m = api
        .dispatch(req(
            serde_json::json!({"method": "forgeRetarget", "params": {"repo": id, "number": 2, "target": "feature/a"}}),
        ))
        .await
        .unwrap();
    assert_eq!(m["targetBranch"], "feature/a");
    let s = api.dispatch(req(serde_json::json!({"method": "forgeSyncStack", "params": {"repo": id, "branches": branches, "base": "main"}}))).await.unwrap();
    assert_eq!(s["edited"], serde_json::json!([1, 2]));
    assert!(fake.description(2).contains("| **2** | **!2** | **B** | **Open** |"));
}

// --- network ---
#[tokio::test]
async fn a_proxy_password_goes_to_the_token_store_reaches_the_clients_and_follows_its_profile() {
    use crate::forge::fake::{FakeConnector, FakeProvider, MemTokens};
    use crate::forge::{ForgeKind, TokenStorage};
    use serde_json::json;
    const PASSWORD: &str = "FAKE-proxy-password";
    let tokens = MemTokens::new(TokenStorage::Keyring);
    let api = api().with_forge(
        FakeConnector::with("glpat-FAKE-test-token", FakeProvider::new(ForgeKind::GitLab, "gitlab.example.com")),
        tokens.clone(),
    );
    let state = api.dispatch(req(json!({"method": "loadState"}))).await.unwrap();
    let mut profile = state["profile"].clone();
    profile["proxyMode"] = json!("manual");
    profile["proxyUrl"] = json!("http://ada@proxy.example.com:3128");
    api.dispatch(req(json!({"method": "saveProfile", "params": {"profile": profile}}))).await.unwrap();
    let set = req(json!({"method": "setProxyPassword", "params": {"password": PASSWORD}}));
    assert!(!format!("{set:?}").contains(PASSWORD), "the dispatch log never shows it");
    let r = api.dispatch(set).await.unwrap();
    assert_eq!(r, "keyring");
    assert_eq!(tokens.token_for("default", ":proxy", "").as_deref(), Some(PASSWORD));
    let active = crate::network::active().1;
    assert_eq!(active.proxy_password.as_ref().map(|p| p.expose()), Some(PASSWORD));
    assert!(matches!(active.settings.proxy, crate::network::ProxySetting::Manual { .. }));
    // A new password where the old one is kept: the clients get it at once.
    api.dispatch(req(json!({"method": "setProxyPassword", "params": {"password": "FAKE-proxy-password-2"}})))
        .await
        .unwrap();
    assert_eq!(crate::network::active().1.proxy_password.as_ref().map(|p| p.expose()), Some("FAKE-proxy-password-2"));
    api.dispatch(req(json!({"method": "setProxyPassword", "params": {"password": PASSWORD}}))).await.unwrap();
    assert_eq!(crate::network::active().1.proxy_password.as_ref().map(|p| p.expose()), Some(PASSWORD));
    let state = api.dispatch(req(json!({"method": "loadState"}))).await.unwrap();
    assert_eq!(state["profile"]["proxyPassword"], "keyring");
    assert!(!state.to_string().contains(PASSWORD));

    // Another profile has its own settings: the defaults, and no password.
    let work = api
        .dispatch(req(json!({"method": "createProfile", "params": {"name": "Work", "color": "#336699"}})))
        .await
        .unwrap();
    api.dispatch(req(json!({"method": "switchProfile", "params": {"id": work["id"]}}))).await.unwrap();
    assert_eq!(*crate::network::active().1, crate::network::ActiveNetwork::default());
    api.dispatch(req(json!({"method": "switchProfile", "params": {"id": "default"}}))).await.unwrap();
    assert_eq!(crate::network::active().1.proxy_password.as_ref().map(|p| p.expose()), Some(PASSWORD));

    let bad =
        api.dispatch(req(json!({"method": "setProxyPassword", "params": {"password": "a@b"}}))).await.unwrap_err();
    assert_eq!(bad.kind, GbErrorKind::InvalidInput);
    assert_eq!(
        api.dispatch(req(json!({"method": "setProxyPassword", "params": {"password": null}}))).await.unwrap(),
        json!(null)
    );
    assert_eq!(tokens.token_for("default", ":proxy", ""), None);
    assert_eq!(crate::network::active().1.proxy_password, None);
}

#[tokio::test]
async fn the_network_status_reads_gits_config_and_the_settings_problems() {
    use serde_json::json;
    let api = api();
    let state = api.dispatch(req(json!({"method": "loadState"}))).await.unwrap();
    let mut profile = state["profile"].clone();
    profile["extraCaFile"] = json!("/nonexistent/gitvolt-test/ca.pem");
    api.dispatch(req(json!({"method": "saveProfile", "params": {"profile": profile}}))).await.unwrap();
    let s = api
        .dispatch(req(json!({"method": "networkStatus", "params": {"repo": null, "worktree": null}})))
        .await
        .unwrap();
    assert!(s["extraCaError"].as_str().unwrap().starts_with("Couldn't read the extra CA certificates in "), "{s}");
    assert_eq!(s["git"][0]["key"], "http.proxy");
}

/// A remote repository's remotes are its agent's word. One naming a private project on a host the user has an account
/// on gets no forge request, and nothing the forge knows goes back to the agent, until the user agrees to that project
/// on that machine (`remoteForgeProjects`); the forge section is told to ask (`confirm`).
#[tokio::test]
async fn a_remote_repositorys_forge_project_waits_for_the_users_yes() {
    use crate::forge::fake::{FakeConnector, FakeProvider, MemTokens, mr, project};
    use crate::forge::{ForgeKind, MrState, TokenStorage};
    struct Agent(Arc<Api>, u32, Arc<std::sync::Mutex<Vec<String>>>);
    impl RepoFacts for Agent {
        fn key(&self) -> String {
            "ssh://build-01:/srv/repo".into()
        }
        fn ask(&self, ask: FactsAsk) -> futures_util::future::BoxFuture<'_, Result<serde_json::Value, GbError>> {
            self.2.lock().unwrap().push(serde_json::to_value(&ask).unwrap()["fact"].as_str().unwrap().to_string());
            Box::pin(self.0.dispatch(Request::ForgeFacts { repo: self.1, ask }))
        }
        fn machine(&self) -> Option<String> {
            Some("ssh://build-01".into())
        }
    }
    const TOKEN: &str = "glpat-FAKE-test-token";
    let p = FakeProvider::new(ForgeKind::GitLab, "gitlab.example.com");
    p.projects.lock().unwrap().insert("group/private".into(), project("gitlab.example.com", "group/private", None, 1));
    p.mrs.lock().unwrap().push(mr(12, "group/private", "dev", MrState::Open));
    let conn = Arc::new(FakeConnector::default());
    let fake = conn.add(TOKEN, p);
    let here = Arc::new(api().with_forge(conn, MemTokens::new(TokenStorage::Keyring)));
    here.dispatch(req(serde_json::json!({"method": "addForgeAccount", "params": {"host": "gitlab.example.com", "kind": "gitlab", "token": TOKEN}}))).await.unwrap();
    let before = fake.calls().len();
    let r = TestRepo::new();
    r.commit("a");
    r.git(&["remote", "add", "origin", "https://gitlab.example.com/group/private.git"]);
    r.git(&["update-ref", "refs/remotes/origin/dev", "HEAD"]);
    let agent = Arc::new(api().as_remote_agent());
    let on_agent = open(&agent, &r).await as u32;
    let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
    here.set_repo_facts(77, Some(Arc::new(Agent(agent, on_agent, asked.clone()))));

    let projects = here
        .dispatch(req(serde_json::json!({"method": "forgeRepoProjects", "params": {"repo": 77, "refresh": false}})))
        .await
        .unwrap();
    let origin = &projects["remotes"][0];
    assert_eq!(
        (origin["confirm"].as_bool(), origin["path"].as_str(), origin["account"].as_str(), origin["project"].is_null()),
        (Some(true), Some("group/private"), Some("gitlab"), true),
        "{projects}"
    );
    assert_eq!(projects["target"], "origin");
    let mr_list =
        || here.dispatch(req(serde_json::json!({"method": "forgeMrList", "params": {"repo": 77, "filter": "all"}})));
    let none =
        |l: Result<serde_json::Value, GbError>| l.map_or(true, |l| l["mrs"].as_array().is_none_or(Vec::is_empty));
    assert!(none(mr_list().await));
    let badges = here.dispatch(req(serde_json::json!({"method": "forgeBranchMrs", "params": {"repo": 77, "refs": ["refs/remotes/origin/dev"]}}))).await;
    assert!(badges.map_or(true, |b| b["mrs"].as_array().is_none_or(Vec::is_empty)), "no MR of the project");
    assert_eq!(fake.calls().len(), before, "the forge was asked nothing: {:?}", &fake.calls()[before..]);
    assert!(asked.lock().unwrap().iter().all(|a| a == "remotes" || a == "badgeRefs"), "{:?}", asked.lock().unwrap());

    // Agreed to on another machine: still nothing here.
    let agree = |machine: &str| {
        let mut p = here.store().with_profile(Clone::clone);
        p.remote_forge_projects.insert(machine.into(), vec![forge_project_key("GitLab.example.com", "group/private")]);
        here.store().save_profile(p).unwrap();
    };
    agree("docker://build-01");
    assert!(none(mr_list().await));
    agree("ssh://build-01");
    let projects = here
        .dispatch(req(serde_json::json!({"method": "forgeRepoProjects", "params": {"repo": 77, "refresh": false}})))
        .await
        .unwrap();
    assert_eq!(projects["remotes"][0]["project"]["path"], "group/private");
    assert!(projects["remotes"][0].get("confirm").is_none(), "said only when it asks");
    assert_eq!(mr_list().await.unwrap()["mrs"][0]["number"], 12);
}
