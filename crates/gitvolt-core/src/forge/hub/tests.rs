use super::*;
use crate::forge::TokenStorage;
use crate::forge::fake::*;

pub(crate) const TOKEN: &str = "glpat-FAKE-test-token";
pub(crate) const TOKEN2: &str = "glpat-FAKE-test-token-2";
pub(crate) const HOST: &str = "gitlab.example.com";
/// 2026-10-04T12:00:00Z, in ms (the hub's clock is `journal::Clock`).
pub(crate) const NOW_MS: i64 = 1_791_115_200_000;

pub(crate) fn hub(conn: Arc<FakeConnector>, tokens: Arc<MemTokens>) -> ForgeHub {
    ForgeHub::new(conn, tokens, Arc::new(|| NOW_MS))
}

fn setup(storage: TokenStorage) -> (Arc<FakeConnector>, Arc<MemTokens>, ForgeHub, Arc<SettingsStore>) {
    let conn = FakeConnector::with(TOKEN, FakeProvider::new(ForgeKind::GitLab, HOST));
    let tokens = MemTokens::new(storage);
    let h = hub(conn.clone(), tokens.clone());
    (conn, tokens, h, SettingsStore::in_memory())
}

#[tokio::test]
async fn adding_an_account_checks_the_token_and_keeps_it_out_of_the_profile() {
    let (_, tokens, hub, store) = setup(TokenStorage::Keyring);
    let view = hub.add_account(&store, HOST, ForgeKind::GitLab, Secret::new(TOKEN), None).await.unwrap();
    assert_eq!(view.account.user.name, "Ada");
    assert_eq!((view.account.storage, view.account.version.as_deref()), (TokenStorage::Keyring, Some("18.9.1-ee")));
    assert_eq!((view.account.added_at, view.account.version_checked_at), (NOW_MS / 1000, NOW_MS / 1000));
    assert_eq!(view.status, AccountStatus::Ok);
    assert_eq!(tokens.token_for("default", HOST, &view.account.id).as_deref(), Some(TOKEN));
    let profile_json = serde_json::to_string(&store.active_profile()).unwrap();
    assert!(profile_json.contains(HOST) && !profile_json.contains(TOKEN), "{profile_json}");
    assert_eq!(hub.accounts(&store), vec![view]);
}

#[tokio::test]
async fn a_pasted_token_is_trimmed_and_an_empty_one_refused() {
    let (conn, tokens, hub, store) = setup(TokenStorage::Keyring);
    let view =
        hub.add_account(&store, HOST, ForgeKind::GitLab, Secret::new(format!("  {TOKEN}\n")), None).await.unwrap();
    assert_eq!(tokens.token_for("default", HOST, &view.account.id).as_deref(), Some(TOKEN));
    let before = conn.connects.load(std::sync::atomic::Ordering::SeqCst);
    let e = hub.add_account(&store, HOST, ForgeKind::GitLab, Secret::new(" \n"), None).await.unwrap_err();
    assert_eq!((e.kind, e.message.as_str()), (GbErrorKind::InvalidInput, "Paste a token first"));
    assert_eq!(conn.connects.load(std::sync::atomic::Ordering::SeqCst), before, "nothing was sent anywhere");
}

#[tokio::test]
async fn a_rejected_token_adds_nothing_and_says_so_without_the_token() {
    let (_, tokens, hub, store) = setup(TokenStorage::Keyring);
    let e = hub
        .add_account(&store, HOST, ForgeKind::GitLab, Secret::new("glpat-FAKE-wrong-token"), None)
        .await
        .unwrap_err();
    assert_eq!(
        (e.kind, e.message.as_str()),
        (GbErrorKind::AuthFailed, "gitlab.example.com rejected this token: check that you copied all of it")
    );
    assert!(hub.accounts(&store).is_empty());
    assert!(tokens.map.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_token_that_cant_write_is_refused_with_the_scope_to_add() {
    let conn = FakeConnector::with(
        TOKEN,
        FakeProvider { write: WriteAccess::No { missing: "api".into() }, ..FakeProvider::new(ForgeKind::GitLab, HOST) },
    );
    let tokens = MemTokens::new(TokenStorage::Keyring);
    let (hub, store) = (hub(conn, tokens.clone()), SettingsStore::in_memory());
    let e = hub.add_account(&store, HOST, ForgeKind::GitLab, Secret::new(TOKEN), None).await.unwrap_err();
    assert_eq!(
        (e.kind, e.message.as_str()),
        (GbErrorKind::InvalidInput, "This token can't make changes: create one with the api scope")
    );
    assert!(tokens.map.lock().unwrap().is_empty());
}

#[tokio::test]
async fn re_adding_the_same_user_replaces_its_token_and_provider() {
    let (conn, tokens, hub, store) = setup(TokenStorage::Keyring);
    // The same user (id 1, ada) since renamed: the new token's provider says so.
    conn.add(
        TOKEN2,
        FakeProvider {
            user: crate::forge::ForgeUser { name: "Ada Byron".into(), ..user("Ada") },
            ..FakeProvider::new(ForgeKind::GitLab, HOST)
        },
    );
    let first = hub.add_account(&store, HOST, ForgeKind::GitLab, Secret::new(TOKEN), None).await.unwrap();
    let (_, provider) = hub.provider_for_host(&store, HOST).await.unwrap().unwrap();
    assert_eq!(provider.current_user().await.unwrap().name, "Ada");
    let again = hub.add_account(&store, HOST, ForgeKind::GitLab, Secret::new(TOKEN2), None).await.unwrap();
    assert_eq!(again.account.id, first.account.id, "the same account");
    let accounts = hub.accounts(&store);
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0].account.user.name, "Ada Byron", "the record is the new token's");
    assert_eq!(tokens.token_for("default", HOST, &accounts[0].account.id).as_deref(), Some(TOKEN2));
    assert_eq!(tokens.map.lock().unwrap().len(), 1, "the old token is overwritten, not kept beside");
    let (_, now) = hub.provider_for_host(&store, HOST).await.unwrap().unwrap();
    assert_eq!(now.current_user().await.unwrap().name, "Ada Byron", "the old token's provider is gone");
}

#[tokio::test]
async fn replacing_a_token_refuses_another_users_and_keeps_the_old_one() {
    let (conn, tokens, hub, store) = setup(TokenStorage::Keyring);
    conn.add(
        TOKEN2,
        FakeProvider {
            user: crate::forge::ForgeUser { id: 2, ..user("Grace") },
            ..FakeProvider::new(ForgeKind::GitLab, HOST)
        },
    );
    let ada = hub.add_account(&store, HOST, ForgeKind::GitLab, Secret::new(TOKEN), None).await.unwrap();
    let e = hub
        .add_account(&store, HOST, ForgeKind::GitLab, Secret::new(TOKEN2), Some(ada.account.id.clone()))
        .await
        .unwrap_err();
    assert_eq!(
        (e.kind, e.message.as_str()),
        (GbErrorKind::InvalidInput, "This token is @grace's; use Add account to add it")
    );
    assert_eq!(hub.accounts(&store).iter().map(|a| a.account.user.name.as_str()).collect::<Vec<_>>(), ["Ada"]);
    assert_eq!(tokens.token_for("default", HOST, &ada.account.id).as_deref(), Some(TOKEN));
    // The same user's token replaces it.
    hub.add_account(&store, HOST, ForgeKind::GitLab, Secret::new(TOKEN), Some(ada.account.id.clone())).await.unwrap();
    let e = hub
        .add_account(&store, HOST, ForgeKind::GitLab, Secret::new(TOKEN), Some("gitlab.example.com#9".into()))
        .await
        .unwrap_err();
    assert_eq!(e.message, "That account on gitlab.example.com was removed: Settings › Accounts shows the ones left");
}

#[tokio::test]
async fn another_user_on_the_host_is_another_account_with_its_own_token() {
    let (conn, tokens, hub, store) = setup(TokenStorage::Keyring);
    conn.add(
        TOKEN2,
        FakeProvider {
            user: crate::forge::ForgeUser { id: 2, ..user("Grace") },
            ..FakeProvider::new(ForgeKind::GitLab, HOST)
        },
    );
    let ada = hub.add_account(&store, HOST, ForgeKind::GitLab, Secret::new(TOKEN), None).await.unwrap();
    let grace = hub.add_account(&store, HOST, ForgeKind::GitLab, Secret::new(TOKEN2), None).await.unwrap();
    assert_eq!((ada.account.id.as_str(), grace.account.id.as_str()), (HOST, "gitlab.example.com#2"));
    let accounts = hub.accounts(&store);
    assert_eq!(accounts.iter().map(|a| a.account.user.name.as_str()).collect::<Vec<_>>(), ["Ada", "Grace"]);
    // The host's first account keeps 1.5.0's keyring name: a downgrade still finds its token.
    let mut names: Vec<String> = tokens.map.lock().unwrap().keys().cloned().collect();
    names.sort();
    assert_eq!(names, ["default/gitlab.example.com", "default/gitlab.example.com#2"]);
    assert_eq!(tokens.token_for("default", HOST, &ada.account.id).as_deref(), Some(TOKEN));
    assert_eq!(tokens.token_for("default", HOST, &grace.account.id).as_deref(), Some(TOKEN2));
    assert_eq!(
        hub.provider_for_host(&store, HOST).await.unwrap().unwrap().0.user.name,
        "Ada",
        "the first is the default"
    );
    assert_eq!(
        hub.provider_for_selected(&store, HOST, Some(&grace.account.id)).await.unwrap().unwrap().0.user.name,
        "Grace"
    );
    hub.remove_account(&store, HOST, Some(grace.account.id.clone())).await.unwrap();
    assert_eq!(hub.accounts(&store).len(), 1);
    assert!(tokens.token_for("default", HOST, &grace.account.id).is_none(), "only Grace's token went");
    assert_eq!(tokens.token_for("default", HOST, &ada.account.id).as_deref(), Some(TOKEN));
    let e = hub.remove_account(&store, HOST, Some(grace.account.id.clone())).await.unwrap_err();
    assert_eq!(
        (e.kind, e.message.as_str()),
        (
            GbErrorKind::NotFound,
            "That account on gitlab.example.com was removed: Settings › Accounts shows the ones left"
        )
    );
}

#[tokio::test]
async fn removing_a_hosts_first_account_leaves_the_others_their_names_and_caches() {
    let tmp = tempfile::tempdir().unwrap();
    let (conn, tokens, hub, store) = setup(TokenStorage::Keyring);
    hub.set_cache_dir(tmp.path().to_path_buf());
    conn.add(
        TOKEN2,
        FakeProvider {
            user: crate::forge::ForgeUser { id: 2, ..user("Grace") },
            ..FakeProvider::new(ForgeKind::GitLab, HOST)
        },
    );
    const TOKEN3: &str = "glpat-FAKE-test-token-3";
    conn.add(
        TOKEN3,
        FakeProvider {
            user: crate::forge::ForgeUser { id: 3, ..user("Linus") },
            ..FakeProvider::new(ForgeKind::GitLab, HOST)
        },
    );
    let ada = hub.add_account(&store, HOST, ForgeKind::GitLab, Secret::new(TOKEN), None).await.unwrap();
    let grace = hub.add_account(&store, HOST, ForgeKind::GitLab, Secret::new(TOKEN2), None).await.unwrap();
    let grace_key = ForgeHub::key_for("default", &grace.account);
    let grace_project = crate::forge::cache::cache_key(&grace_key, "group/project");
    hub.cache.with(&grace_project, |c| c.open_refs.insert("refs/remotes/origin/dev".into()));
    hub.cache.save(&grace_project);
    hub.remove_account(&store, HOST, Some(ada.account.id.clone())).await.unwrap();
    assert!(tokens.token_for("default", HOST, HOST).is_none(), "Ada's token went");
    assert_eq!(
        tokens.token_for("default", HOST, &grace.account.id).as_deref(),
        Some(TOKEN2),
        "Grace's stays, under its own name"
    );
    assert!(
        tmp.path().join("default").join("gitlab.example.com%232").join("group%2Fproject.json").is_file(),
        "and so does her cache"
    );
    assert_eq!(hub.provider_for_host(&store, HOST).await.unwrap().unwrap().0.id, grace.account.id, "the default now");
    // The host still has an account: a new one is named by its user, not the host.
    let linus = hub.add_account(&store, HOST, ForgeKind::GitLab, Secret::new(TOKEN3), None).await.unwrap();
    assert_eq!(linus.account.id, "gitlab.example.com#3");
    assert_eq!(
        hub.provider_for_host(&store, HOST).await.unwrap().unwrap().0.id,
        grace.account.id,
        "adding one doesn't change the default"
    );
}

#[tokio::test]
async fn ui_profile_saves_never_drop_the_accounts() {
    let (_, _, hub, store) = setup(TokenStorage::Keyring);
    hub.add_account(&store, HOST, ForgeKind::GitLab, Secret::new(TOKEN), None).await.unwrap();
    // What the UI sends: its own copy of the profile, which has no `forgeAccounts` (#[ts(skip)]).
    let mut sent: serde_json::Value = serde_json::to_value(store.active_profile()).unwrap();
    sent.as_object_mut().unwrap().remove("forgeAccounts");
    sent["name"] = "Work".into();
    store.save_profile(serde_json::from_value(sent).unwrap()).unwrap();
    assert_eq!(store.active_profile().name, "Work");
    assert_eq!(store.active_profile().forge_accounts.len(), 1);
}

#[tokio::test]
async fn removing_an_account_deletes_its_token_and_provider() {
    let (_, tokens, hub, store) = setup(TokenStorage::Keyring);
    hub.add_account(&store, HOST, ForgeKind::GitLab, Secret::new(TOKEN), None).await.unwrap();
    hub.remove_account(&store, "https://gitlab.example.com/", None).await.unwrap();
    assert!(hub.accounts(&store).is_empty());
    assert!(tokens.map.lock().unwrap().is_empty());
    assert!(hub.provider_for_host(&store, HOST).await.unwrap().is_none());
    let e = hub.remove_account(&store, HOST, None).await.unwrap_err();
    assert_eq!(
        (e.kind, e.message.as_str()),
        (GbErrorKind::NotFound, "No account for gitlab.example.com: add one in Settings › Accounts")
    );
}

#[tokio::test]
async fn a_missing_token_says_to_add_the_account_again() {
    let (_, tokens, hub, store) = setup(TokenStorage::File);
    hub.add_account(&store, HOST, ForgeKind::GitLab, Secret::new(TOKEN), None).await.unwrap();
    tokens.map.lock().unwrap().clear();
    hub.reset();
    let e = hub.provider_for_host(&store, HOST).await.err().unwrap();
    assert_eq!(
        (e.kind, e.message.as_str()),
        (GbErrorKind::AuthFailed, "The token for gitlab.example.com is missing: replace it in Settings › Accounts.")
    );
    assert_eq!(hub.accounts(&store)[0].status, AccountStatus::TokenMissing);
    assert_eq!(hub.accounts(&store)[0].account.storage, TokenStorage::File);
}

#[tokio::test]
async fn a_rate_limited_account_says_until_when() {
    let (conn, _, hub, store) = setup(TokenStorage::Keyring);
    hub.add_account(&store, HOST, ForgeKind::GitLab, Secret::new(TOKEN), None).await.unwrap();
    let p = conn.by_token.lock().unwrap()[TOKEN].clone();
    *p.limited_until.lock().unwrap() = Some(NOW_MS / 1000 + 300);
    assert_eq!(hub.accounts(&store)[0].status, AccountStatus::RateLimited { until: NOW_MS / 1000 + 300 });
    *p.limited_until.lock().unwrap() = Some(NOW_MS / 1000 - 1);
    assert_eq!(hub.accounts(&store)[0].status, AccountStatus::Ok, "a limit in the past is over");
    let key = ForgeHub::key_for("default", &store.forge_accounts("default")[0]);
    hub.record::<()>(&key, &Err(GbError::new(GbErrorKind::Network, "Couldn't reach gitlab.example.com: timed out")));
    assert_eq!(
        hub.accounts(&store)[0].status,
        AccountStatus::Unreachable { message: "Couldn't reach gitlab.example.com: timed out".into() }
    );
    hub.record::<()>(&key, &Err(GbError::new(GbErrorKind::NotFound, "Not found on gitlab.example.com")));
    assert_eq!(
        hub.accounts(&store)[0].status,
        AccountStatus::Unreachable { message: "Couldn't reach gitlab.example.com: timed out".into() },
        "a missing project says nothing about the account"
    );
    hub.record(&key, &Ok(()));
    assert_eq!(hub.accounts(&store)[0].status, AccountStatus::Ok);
}

#[tokio::test]
async fn gitlabs_version_is_read_again_once_a_day() {
    let (conn, _, hub, store) = setup(TokenStorage::Keyring);
    hub.add_account(&store, HOST, ForgeKind::GitLab, Secret::new(TOKEN), None).await.unwrap();
    let mut accounts = store.forge_accounts("default");
    accounts[0].version = Some("18.0.0".into());
    accounts[0].version_checked_at = NOW_MS / 1000 - VERSION_MAX_AGE_SECS - 1;
    store.set_forge_accounts("default", accounts).unwrap();
    hub.reset();
    hub.provider_for_host(&store, HOST).await.unwrap().unwrap();
    let a = &store.forge_accounts("default")[0];
    assert_eq!((a.version.as_deref(), a.version_checked_at), (Some("18.9.1-ee"), NOW_MS / 1000));
    let versions = conn.by_token.lock().unwrap()[TOKEN].calls().iter().filter(|c| *c == "version").count();
    hub.reset();
    hub.provider_for_host(&store, HOST).await.unwrap().unwrap();
    assert_eq!(
        conn.by_token.lock().unwrap()[TOKEN].calls().iter().filter(|c| *c == "version").count(),
        versions,
        "fresh: not asked again"
    );
}

use crate::forge::{ForgeProject, ForgeProjectSettings, MergeMethod, SquashOption};
use crate::payload::RemotePayload;
use crate::remotes::HostKind;

fn remote(name: &str, host: Option<&str>, path: Option<&str>) -> RemotePayload {
    RemotePayload {
        name: name.into(),
        host: host.map(str::to_string),
        path: path.map(str::to_string),
        host_kind: HostKind::GitLab,
        main: false,
        account: None,
    }
}

async fn mapped() -> (Arc<FakeConnector>, ForgeHub, Arc<SettingsStore>) {
    let p = FakeProvider {
        forks: vec![project(HOST, "bob/project", None, 100), project(HOST, "alice/project", None, 300)],
        settings: Some(ForgeProjectSettings {
            merge_methods: vec![MergeMethod::Merge],
            squash: SquashOption::DefaultOn,
            delete_source_branch: true,
        }),
        ..FakeProvider::new(ForgeKind::GitLab, HOST)
    };
    p.projects.lock().unwrap().insert("group/project".into(), project(HOST, "group/project", None, 200));
    p.projects.lock().unwrap().insert("ada/project".into(), project(HOST, "ada/project", Some("group/project"), 250));
    let conn = FakeConnector::with(TOKEN, p);
    let h = hub(conn.clone(), MemTokens::new(TokenStorage::Keyring));
    let store = SettingsStore::in_memory();
    h.add_account(&store, HOST, ForgeKind::GitLab, Secret::new(TOKEN), None).await.unwrap();
    (conn, h, store)
}

#[tokio::test]
async fn remotes_map_to_projects_and_a_forks_parent_is_the_target() {
    let (_, hub, store) = mapped().await;
    let remotes = [
        remote("origin", Some(HOST), Some("ada/project")),
        remote("upstream", Some(HOST), Some("group/project")),
        remote("backup", None, None),
        remote("gh", Some("github.com"), Some("o/r")),
    ];
    let rp = hub.repo_projects(&store, &remotes, false).await;
    assert_eq!(rp.remotes[0].project.as_ref().unwrap().fork_of.as_deref(), Some("group/project"));
    assert_eq!(rp.remotes[0].account, Some(ForgeKind::GitLab));
    assert_eq!(rp.remotes[1].project.as_ref().unwrap().path, "group/project");
    assert_eq!((rp.remotes[2].account, rp.remotes[2].project.is_none()), (None, true));
    assert_eq!(
        (rp.remotes[3].account, rp.remotes[3].error.is_none(), rp.remotes[3].project.is_none()),
        (None, true, true),
        "no account for github.com: nothing asked"
    );
    assert_eq!(rp.target.as_deref(), Some("upstream"));
}

#[tokio::test]
async fn forks_come_from_cached_projects_only_and_survive_a_restart() {
    let (conn, first, store) = mapped().await;
    let dir = tempfile::tempdir().unwrap();
    first.set_cache_dir(dir.path().to_path_buf());
    let remotes = [
        remote("origin", Some(HOST), Some("ada/project")),
        remote("upstream", Some(HOST), Some("group/project")),
        remote("other", Some(HOST), Some("ada/elsewhere")),
        remote("gh", Some("github.com"), Some("o/r")),
    ];
    let calls = || conn.by_token.lock().unwrap()[TOKEN].calls().len();
    let before = calls();
    let names = |n: &[&str]| n.iter().map(|s| s.to_string()).collect::<std::collections::HashSet<_>>();
    // The remotes an account covers are known before any project is: gh's host has none.
    let covered = names(&["origin", "upstream", "other"]);
    assert_eq!(
        first.cached_forks(&store, &remotes),
        ForkFacts { covered: covered.clone(), ..Default::default() },
        "nothing seen yet"
    );
    assert_eq!(calls(), before, "never a request");
    first.repo_projects(&store, &remotes, false).await;
    // upstream's project is known and no fork; ada/elsewhere isn't found: neither.
    let expected = ForkFacts {
        parents: HashMap::from([("origin".to_string(), "upstream".to_string())]),
        roots: names(&["upstream"]),
        covered,
    };
    assert_eq!(first.cached_forks(&store, &remotes), expected);
    // The next session reads them from the cache, still without a request.
    let next = hub(conn.clone(), MemTokens::new(TokenStorage::Keyring));
    next.set_cache_dir(dir.path().to_path_buf());
    let before = calls();
    assert_eq!(next.cached_forks(&store, &remotes), expected);
    assert_eq!(calls(), before);
    // Without an account, nothing.
    assert_eq!(next.cached_forks(&SettingsStore::in_memory(), &remotes), ForkFacts::default());
}

#[test]
fn the_target_is_origin_unless_it_forks_another_remotes_project() {
    let rp = |remote: &str, p: Option<ForgeProject>| RemoteProject {
        remote: remote.into(),
        host: Some(HOST.into()),
        path: p.as_ref().map(|p| p.path.clone()),
        account: Some(ForgeKind::GitLab),
        account_id: None,
        project: p,
        error: None,
        confirm: false,
    };
    assert_eq!(
        target_remote(
            &[
                rp("origin", Some(project(HOST, "group/project", None, 1))),
                rp("fork", Some(project(HOST, "me/project", Some("group/project"), 1)))
            ],
            None
        )
        .as_deref(),
        Some("origin")
    );
    assert_eq!(
        target_remote(&[rp("origin", Some(project(HOST, "me/project", Some("group/project"), 1)))], None).as_deref(),
        Some("origin"),
        "the parent isn't a remote here"
    );
    assert_eq!(
        target_remote(&[rp("origin", None), rp("work", Some(project(HOST, "group/project", None, 1)))], None)
            .as_deref(),
        Some("work")
    );
    assert_eq!(target_remote(&[rp("origin", None)], None), None);
}

fn rpath(remote: &str, path: &str, p: Option<ForgeProject>) -> RemoteProject {
    RemoteProject {
        remote: remote.into(),
        host: Some(HOST.into()),
        path: Some(path.into()),
        account: Some(ForgeKind::GitLab),
        account_id: None,
        project: p,
        error: None,
        confirm: false,
    }
}

#[test]
fn the_target_follows_the_choice_then_a_forks_parent_then_a_failed_origin() {
    // The fork layout: origin's lookup failed; a contributor's fork (mapped) names origin's path as its parent.
    let forks = [
        rpath("alice", "alice/widget", Some(project(HOST, "alice/widget", Some("upstream/widget"), 1))),
        rpath("me", "me/widget", None),
        rpath("origin", "upstream/widget", None),
        rpath("bob", "bob/widget", None),
    ];
    assert_eq!(
        target_remote(&forks, None).as_deref(),
        Some("origin"),
        "a mapped fork's parent is the remote with that path"
    );
    assert_eq!(target_remote(&forks, Some("bob")).as_deref(), Some("bob"), "the choice wins, mapped or not");
    assert_eq!(
        target_remote(&forks, Some("gone")).as_deref(),
        Some("origin"),
        "a choice that no longer exists is ignored"
    );
    // Rule 3: nothing hints at origin, but it's on a forge host with an account.
    let failed = [rpath("alice", "alice/p", Some(project(HOST, "alice/p", None, 1))), rpath("origin", "g/p", None)];
    assert_eq!(target_remote(&failed, None).as_deref(), Some("origin"));
    // Rule 4: no origin: the first mapped.
    let none = [
        rpath("bob", "bob/p", Some(project(HOST, "bob/p", None, 1))),
        rpath("alice", "alice/p", Some(project(HOST, "alice/p", None, 1))),
    ];
    assert_eq!(target_remote(&none, None).as_deref(), Some("bob"));
    // Origin mapped still wins over the fork rule.
    let mapped_origin = [
        rpath("origin", "g/p", Some(project(HOST, "g/p", None, 1))),
        rpath("f", "f/p", Some(project(HOST, "f/p", Some("g/p"), 1))),
    ];
    assert_eq!(target_remote(&mapped_origin, None).as_deref(), Some("origin"));
    // A fork's parent path on another host isn't the same project.
    let other_host =
        RemoteProject { host: Some("elsewhere.example".into()), ..rpath("origin", "upstream/widget", None) };
    let fork = rpath("alice", "alice/widget", Some(project(HOST, "alice/widget", Some("upstream/widget"), 1)));
    assert_eq!(
        target_remote(&[fork.clone(), RemoteProject { account: None, ..other_host }], None).as_deref(),
        Some("alice"),
        "no match: the first mapped"
    );
    // A remote with no host or path is skipped (rule 3 needs both).
    let bare = RemoteProject {
        remote: "origin".into(),
        host: None,
        path: None,
        account: Some(ForgeKind::GitLab),
        account_id: None,
        project: None,
        error: None,
        confirm: false,
    };
    assert_eq!(target_remote(&[bare, fork], None).as_deref(), Some("alice"));
}

#[tokio::test]
async fn the_main_remote_flag_drives_the_target_and_a_failed_lookup_is_kept_with_its_reason() {
    let (_, hub, store) = mapped().await;
    let mut remotes = [
        remote("origin", Some(HOST), Some("ada/project")),
        remote("upstream", Some(HOST), Some("group/project")),
        remote("lost", Some(HOST), Some("nobody/nothing")),
    ];
    remotes[2].main = true;
    let rp = hub.repo_projects(&store, &remotes, false).await;
    assert_eq!(rp.target.as_deref(), Some("lost"), "chosen though its lookup failed");
    assert!(rp.remotes[2].project.is_none() && rp.remotes[2].error.is_some());
    assert!(rp.target_chosen);
    remotes[2].main = false;
    remotes[1].main = true;
    assert_eq!(hub.repo_projects(&store, &remotes, false).await.target.as_deref(), Some("upstream"));
    remotes[1].main = false;
    assert!(!hub.repo_projects(&store, &remotes, false).await.target_chosen);
}

#[tokio::test]
async fn projects_are_cached_until_a_refresh_and_a_missing_one_says_why() {
    let (conn, hub, store) = mapped().await;
    let remotes =
        [remote("origin", Some(HOST), Some("group/project")), remote("gone", Some(HOST), Some("nobody/nothing"))];
    hub.repo_projects(&store, &remotes, false).await;
    let rp = hub.repo_projects(&store, &remotes, false).await;
    assert_eq!(rp.remotes[1].error.as_deref(), Some("Not found on gitlab.example.com"));
    assert_eq!(rp.remotes[1].account, Some(ForgeKind::GitLab));
    let p = conn.by_token.lock().unwrap()[TOKEN].clone();
    let asked = |path: &str| p.calls().iter().filter(|c| **c == format!("project {path}")).count();
    assert_eq!(asked("group/project"), 1, "cached");
    hub.repo_projects(&store, &remotes, true).await;
    assert_eq!(asked("group/project"), 2, "a refresh asks again");
    assert_eq!(hub.accounts(&store)[0].status, AccountStatus::Ok, "a missing project says nothing about the account");
}

#[tokio::test]
async fn a_linked_avatar_comes_only_from_an_account_that_serves_its_address() {
    let png = Avatar { mime: "image/png".into(), base64: "Rk9SR0U=".into() };
    let upload = format!("https://{HOST}/uploads/-/system/user/avatar/7/a.png");
    let gravatar = "https://secure.gravatar.com/avatar/abc?s=80&d=identicon";
    let mut p = FakeProvider::new(ForgeKind::GitLab, HOST);
    p.avatars.insert(upload.clone(), png.clone());
    // Fetched as `avatar_fetch_url` cleans it: its fallback address dropped.
    p.avatars.insert("https://secure.gravatar.com/avatar/abc?s=80&d=404".into(), png.clone());
    let conn = FakeConnector::with(TOKEN, p);
    let h = hub(conn.clone(), MemTokens::new(TokenStorage::Keyring));
    let store = SettingsStore::in_memory();
    h.add_account(&store, HOST, ForgeKind::GitLab, Secret::new(TOKEN), None).await.unwrap();
    assert_eq!(h.avatar_at(&store, &upload, true).await, Some(png.clone()));
    assert_eq!(h.avatar_at(&store, gravatar, true).await, Some(png));
    assert_eq!(h.avatar_at(&store, gravatar, false).await, None, "the Gravatar setting is off");
    let p = conn.by_token.lock().unwrap()[TOKEN].clone();
    let asked = || p.calls().iter().filter(|c| c.starts_with("avatar_at")).count();
    assert_eq!(asked(), 2);
    for refused in [
        "https://evil.example.com/a.png".to_string(),
        format!("http://{HOST}/uploads/a.png"),
        format!("https://{HOST}/api/v4/user"),
        format!("https://{HOST}/uploads/../api/v4/user"),
        format!("https://{HOST}/uploads/%2e%2e/api/v4/user"),
        format!("https://{HOST}/uploads/..?x"),
        format!("https://{HOST}/uploads/..#x"),
        format!("https://{HOST}/uploads/..%2f..%2fapi/v4/user"),
        format!("https://{HOST}/uploads/..%5capi"),
        format!("https://x@{HOST}/uploads/a.png"),
        "file:///etc/passwd".to_string(),
    ] {
        assert_eq!(h.avatar_at(&store, &refused, true).await, None, "{refused}");
    }
    assert_eq!(asked(), 2, "no account was asked for a refused address");
}

#[test]
fn gravatar_addresses_are_https_on_gravatars_own_hosts() {
    assert!(crate::forge::is_gravatar_url("https://secure.gravatar.com/avatar/abc"));
    assert!(crate::forge::is_gravatar_url("https://www.gravatar.com/avatar/abc?s=80"));
    for not in [
        "http://secure.gravatar.com/avatar/abc",
        "https://secure.gravatar.com.evil.example/avatar/abc",
        "https://secure.gravatar.com/avatar/",
        "https://evil.example/https://secure.gravatar.com/avatar/x",
    ] {
        assert!(!crate::forge::is_gravatar_url(not), "{not}");
    }
}

#[tokio::test]
async fn forks_come_newest_first_and_settings_come_from_the_project() {
    let (_, hub, store) = mapped().await;
    let remotes = [remote("origin", Some(HOST), Some("group/project")), remote("local", None, None)];
    let forks = hub.forks(&store, &remotes, "origin").await.unwrap();
    assert_eq!(forks.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["alice/project", "bob/project"]);
    assert!(forks.iter().all(|f| f.fork_of.as_deref() == Some("group/project")));
    assert_eq!(hub.project_settings(&store, &remotes, "origin").await.unwrap().squash, SquashOption::DefaultOn);
    assert_eq!(hub.forks(&store, &remotes, "local").await.unwrap_err().message, "local isn't on a forge");
    assert_eq!(hub.forks(&store, &remotes, "nope").await.unwrap_err().message, "No remote nope");
    let gh = [remote("origin", Some("github.com"), Some("o/r"))];
    assert_eq!(
        hub.forks(&store, &gh, "origin").await.unwrap_err().message,
        "No account for github.com: add one in Settings › Accounts"
    );
}

use crate::avatar::AvatarPayload as Avatar;
use crate::forge::{ForgeFuture, ForgeUser, Fresh, RateLimitState, TokenCheck};
use std::sync::atomic::AtomicUsize;

/// MemTokens that counts reads, can fail them (a dismissed keyring prompt), and has a
/// "keyring" that takes file tokens once `keyring_up`.
struct Counting {
    mem: Arc<MemTokens>,
    reads: AtomicUsize,
    fail: AtomicBool,
    keyring_up: AtomicBool,
    migrations: AtomicUsize,
    /// Every `migrate_to_keyring` call, failed or not.
    attempts: AtomicUsize,
}

impl Counting {
    fn new(storage: TokenStorage) -> Arc<Self> {
        Arc::new(Self {
            mem: MemTokens::new(storage),
            reads: AtomicUsize::new(0),
            fail: AtomicBool::new(false),
            keyring_up: AtomicBool::new(false),
            migrations: AtomicUsize::new(0),
            attempts: AtomicUsize::new(0),
        })
    }
    fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }
}

impl TokenStore for Counting {
    fn put(&self, key: &AccountKey, token: &Secret) -> Result<TokenStorage, GbError> {
        self.mem.put(key, token)
    }
    fn get(&self, key: &AccountKey, storage: TokenStorage) -> Result<Option<Secret>, GbError> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        // Long enough for every concurrent caller to be waiting.
        std::thread::sleep(std::time::Duration::from_millis(30));
        if self.fail.load(Ordering::SeqCst) {
            return Err(GbError::other(format!(
                "Couldn't read the token for {} from the system keyring: the unlock prompt was dismissed",
                key.host
            )));
        }
        self.mem.get(key, storage)
    }
    fn delete(&self, key: &AccountKey) -> Result<(), GbError> {
        self.mem.delete(key)
    }
    fn migrate_to_keyring(&self, key: &AccountKey) -> Result<Option<TokenStorage>, GbError> {
        self.attempts.fetch_add(1, Ordering::SeqCst);
        if !self.keyring_up.load(Ordering::SeqCst) {
            return Err(GbError::other("no Secret Service on the session bus"));
        }
        self.migrations.fetch_add(1, Ordering::SeqCst);
        Ok(self.mem.token_for(&key.profile, &key.host, &key.id).map(|_| TokenStorage::Keyring))
    }
}

#[tokio::test]
async fn concurrent_first_uses_read_the_token_once_and_build_one_provider() {
    let conn = FakeConnector::with(TOKEN, FakeProvider::new(ForgeKind::GitLab, HOST));
    let tokens = Counting::new(TokenStorage::Keyring);
    let hub = ForgeHub::new(conn.clone(), tokens.clone(), Arc::new(|| NOW_MS));
    let store = SettingsStore::in_memory();
    hub.add_account(&store, HOST, ForgeKind::GitLab, Secret::new(TOKEN), None).await.unwrap();
    hub.reset();
    let connects = conn.connects.load(Ordering::SeqCst);
    let all = futures_util::future::join_all((0..8).map(|_| hub.provider_for_host(&store, HOST))).await;
    assert!(all.iter().all(|r| matches!(r, Ok(Some(_)))));
    assert_eq!(tokens.reads(), 1);
    assert_eq!(conn.connects.load(Ordering::SeqCst), connects + 1);
}

#[tokio::test]
async fn a_failed_token_read_is_kept_until_the_account_changes_and_settings_shows_it() {
    let mut p = FakeProvider::new(ForgeKind::GitLab, HOST);
    p.avatars.insert("grace@example.com".into(), Avatar { mime: "image/png".into(), base64: "Rk9SR0U=".into() });
    let conn = FakeConnector::with(TOKEN, p);
    let tokens = Counting::new(TokenStorage::Keyring);
    let hub = ForgeHub::new(conn, tokens.clone(), Arc::new(|| NOW_MS));
    let store = SettingsStore::in_memory();
    hub.add_account(&store, HOST, ForgeKind::GitLab, Secret::new(TOKEN), None).await.unwrap();
    hub.reset();
    tokens.fail.store(true, Ordering::SeqCst);
    let remotes = [RemotePayload {
        name: "origin".into(),
        host: Some(HOST.into()),
        path: Some("group/project".into()),
        host_kind: crate::remotes::HostKind::GitLab,
        main: false,
        account: None,
    }];
    for _ in 0..5 {
        assert!(hub.avatar(&store, &remotes, "grace@example.com").await.is_none());
    }
    assert_eq!(tokens.reads(), 1, "one prompt, not one per avatar");
    let message =
        "Couldn't read the token for gitlab.example.com from the system keyring: the unlock prompt was dismissed";
    assert_eq!(hub.accounts(&store)[0].status, AccountStatus::AuthFailed { message: message.into() });
    // Adding the account again clears it.
    tokens.fail.store(false, Ordering::SeqCst);
    hub.add_account(&store, HOST, ForgeKind::GitLab, Secret::new(TOKEN), None).await.unwrap();
    hub.providers.lock().unwrap().clear();
    assert!(hub.avatar(&store, &remotes, "grace@example.com").await.is_some());
    assert_eq!(tokens.reads(), 2);
    // So does removing it.
    hub.providers.lock().unwrap().clear();
    tokens.fail.store(true, Ordering::SeqCst);
    assert!(hub.provider_for_host(&store, HOST).await.is_err());
    assert_eq!(hub.failed.lock().unwrap().len(), 1);
    hub.remove_account(&store, HOST, None).await.unwrap();
    assert!(hub.failed.lock().unwrap().is_empty());
}

/// Delegates to a FakeProvider; `on_version` runs inside `version()`, `check` replaces
/// `check_token`'s answer.
struct Hooked {
    inner: FakeProvider,
    on_version: Box<dyn Fn() + Send + Sync>,
    check: Option<GbError>,
}

impl ForgeProvider for Hooked {
    fn kind(&self) -> ForgeKind {
        self.inner.kind()
    }
    fn host(&self) -> &str {
        self.inner.host()
    }
    fn rate_limit(&self) -> RateLimitState {
        self.inner.rate_limit()
    }
    fn check_token(&self) -> ForgeFuture<'_, TokenCheck> {
        match &self.check {
            Some(e) => {
                let e = e.clone();
                Box::pin(async move { Err(e) })
            }
            None => self.inner.check_token(),
        }
    }
    fn current_user(&self) -> ForgeFuture<'_, ForgeUser> {
        self.inner.current_user()
    }
    fn version(&self) -> ForgeFuture<'_, Option<String>> {
        (self.on_version)();
        self.inner.version()
    }
    fn project<'a>(&'a self, path: &'a str) -> ForgeFuture<'a, Fresh<ForgeProject>> {
        self.inner.project(path)
    }
    fn project_settings<'a>(&'a self, p: &'a ForgeProject) -> ForgeFuture<'a, ForgeProjectSettings> {
        self.inner.project_settings(p)
    }
    fn forks<'a>(&'a self, p: &'a ForgeProject) -> ForgeFuture<'a, Vec<ForgeProject>> {
        self.inner.forks(p)
    }
    fn avatar_for_email<'a>(&'a self, e: &'a str) -> ForgeFuture<'a, Option<Avatar>> {
        self.inner.avatar_for_email(e)
    }
}

struct One(Arc<Hooked>);
impl ForgeConnector for One {
    fn connect(&self, _: ForgeKind, _: &str, _: Secret) -> Result<Arc<dyn ForgeProvider>, GbError> {
        Ok(self.0.clone())
    }
}

fn account(name: &str, added_at: i64, version: &str, checked: i64) -> ForgeAccount {
    ForgeAccount {
        id: HOST.into(),
        host: HOST.into(),
        kind: ForgeKind::GitLab,
        user: user(name),
        storage: TokenStorage::Keyring,
        version: Some(version.into()),
        version_checked_at: checked,
        added_at,
    }
}

#[tokio::test]
async fn a_re_add_during_a_version_refresh_is_never_overwritten() {
    let store = SettingsStore::in_memory();
    store.set_forge_accounts("default", vec![account("Ada", 1, "18.0.0", 0)]).unwrap();
    let s2 = store.clone();
    // While GitLab is asked its version, the user adds the account again.
    let readd = move || s2.set_forge_accounts("default", vec![account("Grace", 2, "19.1.0", NOW_MS / 1000)]).unwrap();
    let p = Arc::new(Hooked {
        inner: FakeProvider::new(ForgeKind::GitLab, HOST),
        on_version: Box::new(readd),
        check: None,
    });
    let tokens = MemTokens::new(TokenStorage::Keyring);
    tokens.put(&ForgeHub::key("default", HOST), &Secret::new(TOKEN)).unwrap();
    let hub = ForgeHub::new(Arc::new(One(p)), tokens, Arc::new(|| NOW_MS));
    hub.provider_for_host(&store, HOST).await.unwrap().unwrap();
    assert_eq!(store.forge_accounts("default"), vec![account("Grace", 2, "19.1.0", NOW_MS / 1000)]);
}

#[test]
fn an_add_and_a_version_refresh_at_once_both_land() {
    let hub = ForgeHub::new(
        FakeConnector::with(TOKEN, FakeProvider::new(ForgeKind::GitLab, HOST)),
        MemTokens::new(TokenStorage::Keyring),
        Arc::new(|| NOW_MS),
    );
    let a = account("Ada", 1, "18.0.0", 0);
    let b = ForgeAccount { host: "code.example.com".into(), ..account("Grace", 2, "19.1.0", 0) };
    for _ in 0..200 {
        let store = SettingsStore::in_memory();
        store.set_forge_accounts("default", vec![a.clone()]).unwrap();
        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|s| {
            s.spawn(|| {
                barrier.wait();
                store.update_forge_accounts("default", |accounts| accounts.push(b.clone())).unwrap();
            });
            s.spawn(|| {
                barrier.wait();
                hub.update_account(&store, "default", &a, |a| a.version = Some("18.9.1-ee".into())).unwrap();
            });
        });
        let accounts = store.forge_accounts("default");
        assert_eq!(accounts.len(), 2, "the add landed");
        assert_eq!(accounts[0].version.as_deref(), Some("18.9.1-ee"), "the refresh landed");
    }
}

#[tokio::test]
async fn an_org_policy_403_keeps_the_forges_words() {
    let said = "The 'acme' organization forbids access via a fine-grained personal access tokens if the token's lifetime is greater than 90 days";
    let check = Some(GbError::new(GbErrorKind::AuthFailed, format!("{HOST}{}{said}", crate::forge::FORBIDDEN_MARK)));
    let p = Arc::new(Hooked { inner: FakeProvider::new(ForgeKind::GitLab, HOST), on_version: Box::new(|| {}), check });
    let hub = ForgeHub::new(Arc::new(One(p)), MemTokens::new(TokenStorage::Keyring), Arc::new(|| NOW_MS));
    let e = hub
        .add_account(&SettingsStore::in_memory(), HOST, ForgeKind::GitLab, Secret::new(TOKEN), None)
        .await
        .unwrap_err();
    assert!(e.message.contains("forbids access via a fine-grained personal access token"), "{}", e.message);
}

#[tokio::test]
async fn a_token_that_cant_read_the_user_asks_for_scope_not_a_recopy() {
    let check = Some(GbError::new(
        GbErrorKind::AuthFailed,
        format!("{HOST}{}insufficient_scope", crate::forge::FORBIDDEN_MARK),
    ));
    let p = Arc::new(Hooked { inner: FakeProvider::new(ForgeKind::GitLab, HOST), on_version: Box::new(|| {}), check });
    let hub = ForgeHub::new(Arc::new(One(p)), MemTokens::new(TokenStorage::Keyring), Arc::new(|| NOW_MS));
    let e = hub
        .add_account(&SettingsStore::in_memory(), HOST, ForgeKind::GitLab, Secret::new(TOKEN), None)
        .await
        .unwrap_err();
    assert_eq!(
        (e.kind, e.message.as_str()),
        (
            GbErrorKind::AuthFailed,
            "gitlab.example.com accepted the token but it can't read your user: give it the api scope (GitLab), read access (GitHub) or read:user (Forgejo)"
        )
    );
}

#[tokio::test]
async fn a_file_token_moves_to_the_keyring_on_first_use_once_it_is_up() {
    let conn = FakeConnector::with(TOKEN, FakeProvider::new(ForgeKind::GitLab, HOST));
    let tokens = Counting::new(TokenStorage::File);
    let hub = ForgeHub::new(conn, tokens.clone(), Arc::new(|| NOW_MS));
    let store = SettingsStore::in_memory();
    assert_eq!(
        hub.add_account(&store, HOST, ForgeKind::GitLab, Secret::new(TOKEN), None).await.unwrap().account.storage,
        TokenStorage::File
    );
    hub.reset();
    // The keyring is still away: the token stays in the file, and works.
    hub.provider_for_host(&store, HOST).await.unwrap().unwrap();
    assert_eq!(store.forge_accounts("default")[0].storage, TokenStorage::File);
    assert_eq!(tokens.mem.token_for("default", HOST, &store.forge_accounts("default")[0].id).as_deref(), Some(TOKEN));
    hub.reset();
    tokens.keyring_up.store(true, Ordering::SeqCst);
    let (account, _) = hub.provider_for_host(&store, HOST).await.unwrap().unwrap();
    assert_eq!(account.storage, TokenStorage::Keyring);
    assert_eq!(store.forge_accounts("default")[0].storage, TokenStorage::Keyring);
    assert_eq!(tokens.migrations.load(Ordering::SeqCst), 1);
    hub.reset();
    hub.provider_for_host(&store, HOST).await.unwrap().unwrap();
    assert_eq!(tokens.migrations.load(Ordering::SeqCst), 1, "moved once");
}

#[tokio::test]
async fn a_failed_move_to_the_keyring_is_tried_once_per_run_for_every_account() {
    const HOST2: &str = "code.example.com";
    let conn = FakeConnector::with(TOKEN, FakeProvider::new(ForgeKind::GitLab, HOST));
    conn.add(TOKEN2, FakeProvider::new(ForgeKind::GitLab, HOST2));
    let tokens = Counting::new(TokenStorage::File);
    let hub = ForgeHub::new(conn, tokens.clone(), Arc::new(|| NOW_MS));
    let store = SettingsStore::in_memory();
    hub.add_account(&store, HOST, ForgeKind::GitLab, Secret::new(TOKEN), None).await.unwrap();
    hub.add_account(&store, HOST2, ForgeKind::GitLab, Secret::new(TOKEN2), None).await.unwrap();
    hub.reset();
    // No Secret Service: both accounts still work from the file, after one attempt.
    hub.provider_for_host(&store, HOST).await.unwrap().unwrap();
    hub.provider_for_host(&store, HOST2).await.unwrap().unwrap();
    assert_eq!(tokens.attempts.load(Ordering::SeqCst), 1, "one prompt, not one per account");
    assert!(store.forge_accounts("default").iter().all(|a| a.storage == TokenStorage::File));
    // The next run tries again.
    hub.reset();
    tokens.keyring_up.store(true, Ordering::SeqCst);
    hub.provider_for_host(&store, HOST).await.unwrap().unwrap();
    assert_eq!(tokens.attempts.load(Ordering::SeqCst), 2);
    assert_eq!(store.forge_accounts("default")[0].storage, TokenStorage::Keyring);
}

#[tokio::test]
async fn an_account_with_a_port_maps_its_https_and_ssh_remotes() {
    const PORTED: &str = "gitlab.example.com:8443";
    let p = FakeProvider::new(ForgeKind::GitLab, PORTED);
    p.projects.lock().unwrap().insert("group/project".into(), project(PORTED, "group/project", None, 1));
    let conn = FakeConnector::with(TOKEN, p);
    let hub = hub(conn.clone(), MemTokens::new(TokenStorage::Keyring));
    let store = SettingsStore::in_memory();
    hub.add_account(&store, PORTED, ForgeKind::GitLab, Secret::new(TOKEN), None).await.unwrap();
    // `details::forge_remotes`: https keeps the port, SSH doesn't.
    let remotes =
        [remote("origin", Some(PORTED), Some("group/project")), remote("ssh", Some(HOST), Some("group/project"))];
    let rp = hub.repo_projects(&store, &remotes, false).await;
    for r in &rp.remotes {
        assert_eq!(
            (r.account, r.project.as_ref().map(|p| p.host.as_str())),
            (Some(ForgeKind::GitLab), Some(PORTED)),
            "{}",
            r.remote
        );
    }
    assert!(hub.forks(&store, &remotes, "ssh").await.is_ok());
    // A second account on the host, without a port: SSH remotes are its (an exact match).
    let q = FakeProvider::new(ForgeKind::GitLab, HOST);
    q.projects.lock().unwrap().insert("group/project".into(), project(HOST, "group/project", None, 2));
    conn.add(TOKEN2, q);
    hub.add_account(&store, HOST, ForgeKind::GitLab, Secret::new(TOKEN2), None).await.unwrap();
    let rp = hub.repo_projects(&store, &remotes, false).await;
    assert_eq!(rp.remotes[0].project.as_ref().unwrap().host, PORTED);
    assert_eq!(rp.remotes[1].project.as_ref().unwrap().host, HOST);
    // Two accounts with ports on one host: an SSH remote is ambiguous.
    let two = [
        ForgeAccount { host: PORTED.into(), ..account("Ada", 1, "x", 0) },
        ForgeAccount { host: "gitlab.example.com:9443".into(), ..account("Ada", 1, "x", 0) },
    ];
    assert!(account_for(&two, HOST).is_none());
    assert_eq!(account_for(&two, PORTED).map(|a| a.host.as_str()), Some(PORTED));
}

#[test]
fn several_accounts_on_a_ported_host_still_map_its_ssh_remotes_and_a_choice_needs_its_host() {
    const PORTED: &str = "gitlab.example.com:8443";
    let on = |host: &str, id: &str, name: &str| ForgeAccount {
        id: id.into(),
        host: host.into(),
        ..account(name, 1, "x", 0)
    };
    let accounts = [
        on(PORTED, PORTED, "Ada"),
        on(PORTED, "gitlab.example.com:8443#2", "Grace"),
        on("code.example.org", "code.example.org", "Linus"),
    ];
    // One host with a port, two accounts on it: an SSH remote (no port) maps to that host's default.
    assert_eq!(account_host(&accounts, HOST), Some(PORTED));
    assert_eq!(account_for(&accounts, HOST).map(|a| a.user.name.as_str()), Some("Ada"));
    // A repository's choice applies to its own host only, whether the remote has the port or not.
    let grace = Some("gitlab.example.com:8443#2");
    assert_eq!(account_for_selected(&accounts, HOST, grace).map(|a| a.user.name.as_str()), Some("Grace"));
    assert_eq!(account_for_selected(&accounts, PORTED, grace).map(|a| a.user.name.as_str()), Some("Grace"));
    assert_eq!(
        account_for_selected(&accounts, "code.example.org", grace).map(|a| a.user.name.as_str()),
        Some("Linus"),
        "another host's choice is ignored"
    );
    assert_eq!(
        account_for_selected(&accounts, HOST, Some("gitlab.example.com:8443#9")).map(|a| a.user.name.as_str()),
        Some("Ada"),
        "a removed account: the default"
    );
    assert_eq!(
        account_for_selected(&accounts, HOST, Some("code.example.org")).map(|a| a.user.name.as_str()),
        Some("Ada"),
        "ids name their host: never another host's account"
    );
    assert!(account_for_selected(&accounts, "github.com", grace).is_none());
}

/// A commit author's email goes only to the forge hosting the repo (an account on one of its
/// remotes' hosts), never to the profile's other accounts.
/// "Use SSH instead": the forge's own SSH URL (a self-hosted GitLab's SSH on another port),
/// for the account's host only.
#[tokio::test]
async fn the_forge_gives_an_https_remotes_ssh_url() {
    const PORTED: &str = "gitlab.example.com:8443";
    let p = FakeProvider::new(ForgeKind::GitLab, PORTED);
    let ported = ForgeProject {
        clone_ssh: "ssh://git@gitlab.example.com:2222/group/project.git".into(),
        ..project(PORTED, "group/project", None, 1)
    };
    p.projects.lock().unwrap().insert("group/project".into(), ported);
    let conn = FakeConnector::with(TOKEN, p);
    let hub = hub(conn, MemTokens::new(TokenStorage::Keyring));
    let store = SettingsStore::in_memory();
    assert_eq!(
        hub.ssh_clone_url(&store, "https://gitlab.example.com:8443/group/project.git").await,
        None,
        "no account yet"
    );
    hub.add_account(&store, PORTED, ForgeKind::GitLab, Secret::new(TOKEN), None).await.unwrap();
    assert_eq!(
        hub.ssh_clone_url(&store, "https://ada@gitlab.example.com:8443/group/project.git").await.as_deref(),
        Some("ssh://git@gitlab.example.com:2222/group/project.git")
    );
    assert_eq!(
        hub.ssh_clone_url(&store, "https://gitlab.example.com:8443/group/missing.git").await,
        None,
        "no such project"
    );
    assert_eq!(hub.ssh_clone_url(&store, "https://gitlab.other.example/group/project.git").await, None, "another host");
}

#[tokio::test]
async fn an_authors_email_goes_only_to_the_forge_hosting_the_repo() {
    const OTHER: &str = "gitlab.other.example";
    let png = crate::avatar::AvatarPayload { mime: "image/png".into(), base64: "Rk9SR0U=".into() };
    let mut a = FakeProvider::new(ForgeKind::GitLab, HOST);
    a.avatars.insert("grace@example.com".into(), png.clone());
    let mut b = FakeProvider::new(ForgeKind::GitLab, OTHER);
    b.avatars.insert("grace@example.com".into(), png.clone());
    let conn = Arc::new(FakeConnector::default());
    let (a, b) = (conn.add(TOKEN, a), conn.add(TOKEN2, b));
    let hub = hub(conn.clone(), MemTokens::new(TokenStorage::Keyring));
    let store = SettingsStore::in_memory();
    hub.add_account(&store, HOST, ForgeKind::GitLab, Secret::new(TOKEN), None).await.unwrap();
    hub.add_account(&store, OTHER, ForgeKind::GitLab, Secret::new(TOKEN2), None).await.unwrap();
    let asked = |p: &FakeProvider| p.calls().iter().filter(|c| c.starts_with("avatar ")).count();

    let on_a = [remote("origin", Some(HOST), Some("group/project")), remote("gh", Some("github.com"), Some("o/r"))];
    assert_eq!(hub.avatar(&store, &on_a, "grace@example.com").await, Some(png.clone()));
    assert_eq!((asked(&a), asked(&b)), (1, 0), "only the repo's own host");

    let on_b = [remote("origin", Some(OTHER), Some("group/project"))];
    assert_eq!(hub.avatar(&store, &on_b, "grace@example.com").await, Some(png));
    assert_eq!((asked(&a), asked(&b)), (1, 1));

    // No remote on a host with an account (or no forge host at all): no forge is asked.
    for remotes in [vec![remote("origin", Some("github.com"), Some("o/r"))], vec![remote("local", None, None)], vec![]]
    {
        assert_eq!(hub.avatar(&store, &remotes, "grace@example.com").await, None);
    }
    assert_eq!((asked(&a), asked(&b)), (1, 1), "nothing sent without the repo's own forge");
}

#[tokio::test]
async fn one_profiles_cached_project_never_answers_for_another() {
    let (_, hub, store) = mapped().await;
    let remotes = [remote("origin", Some(HOST), Some("group/project"))];
    assert!(hub.repo_projects(&store, &remotes, false).await.remotes[0].project.is_some());
    let work = store.create_profile("Work", "#00f").unwrap();
    store.switch_profile(&work.id).unwrap();
    // Work's own account on the host, whose token sees no such project.
    let conn = FakeConnector::with(TOKEN2, FakeProvider::new(ForgeKind::GitLab, HOST));
    let fresh = ForgeHub::new(conn, MemTokens::new(TokenStorage::Keyring), Arc::new(|| NOW_MS));
    fresh
        .projects
        .lock()
        .unwrap()
        .insert(("default".into(), HOST.into(), "group/project".into()), project(HOST, "group/project", None, 1));
    fresh.add_account(&store, HOST, ForgeKind::GitLab, Secret::new(TOKEN2), None).await.unwrap();
    let rp = fresh.repo_projects(&store, &remotes, false).await;
    assert_eq!(
        rp.remotes[0].error.as_deref(),
        Some("Not found on gitlab.example.com"),
        "Default's cached project isn't Work's"
    );
}
