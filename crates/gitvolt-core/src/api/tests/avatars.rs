use super::*;

// Avatars and URL opening.

#[tokio::test]
async fn the_gravatar_setting_reaches_the_provider() {
    struct Flag(std::sync::atomic::AtomicBool);
    impl crate::avatar::AvatarProvider for Flag {
        fn avatar<'a>(&'a self, _: &'a str) -> crate::avatar::AvatarFuture<'a> {
            Box::pin(async { Ok(None) })
        }
        fn set_enabled(&self, on: bool) {
            self.0.store(on, std::sync::atomic::Ordering::SeqCst);
        }
    }
    let flag = Arc::new(Flag(std::sync::atomic::AtomicBool::new(true)));
    let api = api().with_avatars(flag.clone());
    let mut s = serde_json::to_value(crate::settings::AppSettings::default()).unwrap();
    s["gravatar"] = false.into();
    api.dispatch(req(serde_json::json!({"method": "saveSettings", "params": {"settings": s}}))).await.unwrap();
    assert!(!flag.0.load(std::sync::atomic::Ordering::SeqCst));
    s["gravatar"] = true.into();
    api.dispatch(req(serde_json::json!({"method": "saveSettings", "params": {"settings": s}}))).await.unwrap();
    assert!(flag.0.load(std::sync::atomic::Ordering::SeqCst));
}

#[cfg(unix)] // /bin/echo and /bin/sh as editors
#[tokio::test]
async fn editor_templates_are_validated_with_the_guards_message() {
    let api = api();
    let check = |t: &str| req(serde_json::json!({"method": "validateEditorTemplate", "params": {"template": t}}));
    assert!(api.dispatch(check("/bin/echo {file}")).await.unwrap().is_null());
    let refused = api.dispatch(check(r#"sh -c "geany {file}""#)).await.unwrap_err();
    assert_eq!(refused.kind, GbErrorKind::InvalidInput);
    assert!(refused.message.contains("can't contain"), "{}", refused.message);
    assert_eq!(api.dispatch(check("no-such-editor-xyz {file}")).await.unwrap_err().kind, GbErrorKind::NotFound);
}

#[tokio::test]
async fn the_custom_editor_is_listed_only_for_a_repo_whose_effective_editor_is_custom() {
    let r = TestRepo::new();
    fixtures::details(&r);
    let (api, _launches) = with_openers(api());
    let id = open(&api, &r).await;
    let workdir = api.handle(id as u32).unwrap().workdir.display().to_string();
    let ids = |v: serde_json::Value| {
        v.as_array().unwrap().iter().map(|o| o["id"].as_str().unwrap().to_string()).collect::<Vec<_>>()
    };
    let global = || req(serde_json::json!({"method": "listOpeners"}));
    let for_repo = || req(serde_json::json!({"method": "listOpenersFor", "params": {"repo": id}}));
    let custom = "custom".to_string();
    assert!(!ids(api.dispatch(global()).await.unwrap()).contains(&custom));
    assert!(!ids(api.dispatch(for_repo()).await.unwrap()).contains(&custom));

    let mut p = api.store().active_profile();
    p.editor = Some(EditorChoice::Custom { template: "/bin/echo {file}".into() });
    api.store().save_profile(p.clone()).unwrap();
    assert!(ids(api.dispatch(global()).await.unwrap()).contains(&custom));
    assert!(ids(api.dispatch(for_repo()).await.unwrap()).contains(&custom), "the profile's Custom applies to the repo");

    // The repo's own detected-editor choice overrides the profile's Custom: no entry.
    p.repos.insert(
        workdir.clone(),
        crate::settings::RepoSettings {
            editor: Some(EditorChoice::Opener { id: "vscode".into() }),
            ..Default::default()
        },
    );
    api.store().save_profile(p.clone()).unwrap();
    assert!(!ids(api.dispatch(for_repo()).await.unwrap()).contains(&custom));

    // Custom on one repo only: not listed for a repo (or the profile) without it.
    p.editor = None;
    p.repos.insert(
        workdir,
        crate::settings::RepoSettings {
            editor: Some(EditorChoice::Custom { template: "/bin/echo {file}".into() }),
            ..Default::default()
        },
    );
    api.store().save_profile(p).unwrap();
    assert!(ids(api.dispatch(for_repo()).await.unwrap()).contains(&custom));
    assert!(!ids(api.dispatch(global()).await.unwrap()).contains(&custom), "other repos don't see it");
}

#[tokio::test]
async fn avatars_come_from_the_injected_provider() {
    let plain = super::api();
    assert!(
        plain
            .dispatch(req(serde_json::json!({"method": "avatar", "params": {"email": "ada@example.com"}})))
            .await
            .unwrap()
            .is_null()
    );
    let with = api().with_avatars(Arc::new(FakeAvatars));
    let a = with
        .dispatch(req(serde_json::json!({"method": "avatar", "params": {"email": "ada@example.com"}})))
        .await
        .unwrap();
    assert_eq!(a["mime"], "image/png");
    assert!(
        with.dispatch(req(serde_json::json!({"method": "avatar", "params": {"email": "x@y"}})))
            .await
            .unwrap()
            .is_null()
    );
}

/// GitHub's web-flow committer and the users.noreply forms never reach Gravatar (no request
/// can find them there), but the steps after it still run (issue #12): the repo's forge
/// project, then, for an `<id>+<login>` address, GitHub's picture by the id alone.
#[tokio::test]
async fn github_noreply_emails_never_ask_gravatar() {
    use crate::forge::fake::{FakeConnector, FakeProvider, MemTokens, project};
    use crate::forge::{ForgeKind, TokenStorage};
    use std::sync::atomic::Ordering::SeqCst;
    const TOKEN: &str = "ghp_FAKE_test_token";
    const HOST: &str = "github.com";
    const ID_FORM: &str = "583231+octocat@users.noreply.github.com";
    const LOGIN_FORM: &str = "oldstyle@users.noreply.github.com";
    let png = |b: &str| crate::avatar::AvatarPayload { mime: "image/png".into(), base64: b.into() };
    #[derive(Default)]
    struct Counting {
        gravatar: std::sync::atomic::AtomicUsize,
        github: Mutex<Vec<String>>,
    }
    impl crate::avatar::AvatarProvider for Counting {
        fn avatar<'a>(&'a self, _: &'a str) -> crate::avatar::AvatarFuture<'a> {
            self.gravatar.fetch_add(1, SeqCst);
            Box::pin(async { Ok(None) })
        }
        fn github_noreply_avatar<'a>(&'a self, email: &'a str) -> crate::avatar::AvatarFuture<'a> {
            self.github.lock().unwrap().push(email.to_string());
            Box::pin(async {
                Ok(Some(crate::avatar::AvatarPayload { mime: "image/png".into(), base64: "R0lU".into() }))
            })
        }
    }
    async fn ask(api: &Api, params: serde_json::Value) -> Result<serde_json::Value, GbError> {
        api.dispatch(req(serde_json::json!({"method": "avatar", "params": params}))).await
    }

    // No forge account: Gravatar is skipped, and only the id form gets GitHub's picture.
    let counting = Arc::new(Counting::default());
    let alone = api().with_avatars(counting.clone());
    for email in ["noreply@github.com", " NoReply@GitHub.com", LOGIN_FORM] {
        assert!(ask(&alone, serde_json::json!({"email": email})).await.unwrap().is_null(), "{email}");
    }
    assert_eq!(ask(&alone, serde_json::json!({"email": ID_FORM})).await.unwrap()["base64"], "R0lU");
    assert_eq!(counting.gravatar.load(SeqCst), 0, "no Gravatar lookup");
    assert_eq!(*counting.github.lock().unwrap(), [ID_FORM], "never by login");
    ask(&alone, serde_json::json!({"email": "noreply@example.com"})).await.unwrap();
    assert_eq!(counting.gravatar.load(SeqCst), 1, "only GitHub's addresses");
    alone
        .dispatch(req(serde_json::json!({"method": "saveSettings", "params": {"settings": {"forgeAvatars": false}}})))
        .await
        .unwrap();
    assert!(ask(&alone, serde_json::json!({"email": ID_FORM})).await.unwrap().is_null());
    assert_eq!(counting.github.lock().unwrap().len(), 1, "forge avatars off: GitHub isn't asked");

    // The repo's forge project: noreply addresses reach the commit-author steps, before the
    // account-less fallback.
    let mut p = FakeProvider::new(ForgeKind::GitHub, HOST);
    p.projects.lock().unwrap().insert("octo-org/widget".into(), project(HOST, "octo-org/widget", None, 1));
    p.avatars.insert(format!("in:{LOGIN_FORM}"), png("QVVUSA=="));
    let conn = Arc::new(FakeConnector::default());
    let fake = conn.add(TOKEN, p);
    let counting = Arc::new(Counting::default());
    let api = api().with_avatars(counting.clone()).with_forge(conn, MemTokens::new(TokenStorage::Keyring));
    api.dispatch(req(
        serde_json::json!({"method": "addForgeAccount", "params": {"host": HOST, "kind": "github", "token": TOKEN}}),
    ))
    .await
    .unwrap();
    let r = TestRepo::new();
    r.commit("a");
    r.git(&["remote", "add", "origin", &format!("https://{HOST}/octo-org/widget.git")]);
    let id = open(&api, &r).await as u32;
    let authors =
        || fake.calls().into_iter().filter(|c| c.starts_with("author") || c.starts_with("avatar ")).collect::<Vec<_>>();
    assert_eq!(ask(&api, serde_json::json!({"email": LOGIN_FORM, "repo": id})).await.unwrap()["base64"], "QVVUSA==");
    assert_eq!(authors(), [format!("avatar {LOGIN_FORM}"), format!("author_in octo-org/widget {LOGIN_FORM}")]);
    assert_eq!(
        ask(&api, serde_json::json!({"email": ID_FORM, "repo": id, "name": "Octo Cat"})).await.unwrap()["base64"],
        "R0lU"
    );
    assert_eq!(
        authors()[2..],
        [
            format!("avatar {ID_FORM}"),
            format!("author_in octo-org/widget {ID_FORM}"),
            format!("author_name {ID_FORM} Octo Cat")
        ]
    );
    assert_eq!(*counting.github.lock().unwrap(), [ID_FORM], "last");
    assert!(
        ask(&api, serde_json::json!({"email": "noreply@github.com", "repo": id, "name": "GitHub"}))
            .await
            .unwrap()
            .is_null()
    );
    assert_eq!(authors().len(), 6, "the web-flow committer: only the first step");
    assert_eq!(counting.gravatar.load(SeqCst), 0);
}

#[tokio::test]
async fn open_url_accepts_web_links_only() {
    let opened = Arc::new(Mutex::new(Vec::<String>::new()));
    let sink = opened.clone();
    let api = api().with_url_opener(Arc::new(move |u: &str| {
        sink.lock().unwrap().push(u.to_string());
        Ok(())
    }));
    api.dispatch(req(serde_json::json!({"method": "openUrl", "params": {"url": "https://gitlab.example.com/group/project/-/merge_requests/42"}}))).await.unwrap();
    for bad in ["file:///etc/passwd", "javascript:alert(1)", "https://x y"] {
        let err =
            api.dispatch(req(serde_json::json!({"method": "openUrl", "params": {"url": bad}}))).await.unwrap_err();
        assert_eq!(err.kind, GbErrorKind::InvalidInput, "{bad}");
    }
    assert_eq!(*opened.lock().unwrap(), vec!["https://gitlab.example.com/group/project/-/merge_requests/42"]);
    let none = super::super::Api::new(GitCli::new(Arc::new(CommandLog::new(10))), None);
    assert!(
        none.dispatch(req(serde_json::json!({"method": "openUrl", "params": {"url": "https://x"}}))).await.is_err(),
        "no opener configured"
    );
}
