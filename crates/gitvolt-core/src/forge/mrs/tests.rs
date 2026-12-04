use super::*;
use crate::forge::TokenStorage;
use crate::forge::fake::*;
use crate::redact::Secret;
use crate::remotes::HostKind;

const TOKEN: &str = "glpat-FAKE-test-token";
const HOST: &str = "gitlab.example.com";
const NOW_MS: i64 = 1_791_115_200_000;

fn remote(name: &str, path: &str) -> RemotePayload {
    RemotePayload {
        name: name.into(),
        host: Some(HOST.into()),
        path: Some(path.into()),
        host_kind: HostKind::GitLab,
        main: false,
        account: None,
    }
}

/// An account on HOST; origin is `group/project` (the target), `alice` is alice's fork.
async fn setup() -> (Arc<FakeProvider>, ForgeHub, Arc<SettingsStore>, Vec<RemotePayload>) {
    let p = FakeProvider::new(ForgeKind::GitLab, HOST);
    p.projects.lock().unwrap().insert("group/project".into(), project(HOST, "group/project", None, 200));
    p.projects
        .lock()
        .unwrap()
        .insert("alice/project".into(), project(HOST, "alice/project", Some("group/project"), 100));
    let conn = Arc::new(FakeConnector::default());
    let p = conn.add(TOKEN, p);
    let hub = ForgeHub::new(conn, MemTokens::new(TokenStorage::Keyring), Arc::new(|| NOW_MS));
    let store = SettingsStore::in_memory();
    hub.add_account(&store, HOST, ForgeKind::GitLab, Secret::new(TOKEN), None).await.unwrap();
    let remotes = vec![
        remote("origin", "group/project"),
        remote("alice", "alice/project"),
        RemotePayload {
            name: "backup".into(),
            host: None,
            path: None,
            host_kind: HostKind::Generic,
            main: false,
            account: None,
        },
    ];
    (p, hub, store, remotes)
}

/// `setup`, with the clock at `now` and the cache in `dir`.
async fn setup_at(
    now: i64,
    dir: &std::path::Path,
    limits: PeopleLimits,
) -> (Arc<FakeProvider>, ForgeHub, Arc<SettingsStore>, Vec<RemotePayload>) {
    let p = FakeProvider::new(ForgeKind::GitLab, HOST);
    p.projects.lock().unwrap().insert("group/project".into(), project(HOST, "group/project", None, 200));
    *p.limits.lock().unwrap() = limits;
    let conn = Arc::new(FakeConnector::default());
    let p = conn.add(TOKEN, p);
    let hub = ForgeHub::new(conn, MemTokens::new(TokenStorage::Keyring), Arc::new(move || now));
    let store = SettingsStore::in_memory();
    hub.add_account(&store, HOST, ForgeKind::GitLab, Secret::new(TOKEN), None).await.unwrap();
    // After the account (adding one forgets its host's cache): as a relaunch, which adds none.
    hub.set_cache_dir(dir.to_path_buf());
    (p, hub, store, vec![remote("origin", "group/project")])
}

#[tokio::test]
async fn people_limits_are_kept_a_day_across_restarts_per_project() {
    let dir = tempfile::tempdir().unwrap();
    let one = PeopleLimits { max_reviewers: Some(1), max_assignees: Some(1) };
    let asked = |p: &FakeProvider| p.calls().iter().filter(|c| c.starts_with("people_limits")).count();
    let (p, hub, store, remotes) = setup_at(NOW_MS, dir.path(), one).await;
    assert_eq!(hub.people_limits(&store, &remotes, "origin").await.unwrap(), one);
    assert_eq!(hub.people_limits(&store, &remotes, "origin").await.unwrap(), one);
    assert_eq!(asked(&p), 1, "asked once");
    // A restart an hour later: from the file.
    let (p, hub, store, remotes) = setup_at(NOW_MS + 3_600_000, dir.path(), PeopleLimits::default()).await;
    assert_eq!(hub.people_limits(&store, &remotes, "origin").await.unwrap(), one);
    assert_eq!(asked(&p), 0);
    // A day later: asked again.
    let (p, hub, store, remotes) = setup_at(NOW_MS + 24 * 3_600_000, dir.path(), PeopleLimits::default()).await;
    assert_eq!(hub.people_limits(&store, &remotes, "origin").await.unwrap(), PeopleLimits::default());
    assert_eq!(asked(&p), 1);
}

/// A poll answered all by 304s (no new body kept) with the same list copies no response and
/// serializes nothing; a new body or a changed list saves once.
#[tokio::test]
async fn a_poll_that_changed_nothing_exports_and_serializes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (p, hub, store, remotes) = setup_at(NOW_MS, dir.path(), PeopleLimits::default()).await;
    p.mrs.lock().unwrap().push(mr(12, "group/project", "dev", MrState::Open));
    let response = StoredResponse {
        key: "https://gitlab.example.com/api/v4/projects/1/merge_requests?state=opened".into(),
        etag: "W/\"1\"".into(),
        body: std::sync::Arc::new(b"[]".to_vec()),
        next_page: None,
        last_page: None,
        poll_interval_secs: None,
    };
    *p.stored.lock().unwrap() = (1, vec![response]);
    let exports = |p: &FakeProvider| p.calls().iter().filter(|c| *c == "export_responses").count();
    hub.mr_list(&store, &remotes, MrFilter::All).await.unwrap();
    let saved = hub.cache.serializations();
    assert!(exports(&p) == 1 && saved >= 1);
    hub.mr_list(&store, &remotes, MrFilter::All).await.unwrap();
    assert_eq!((exports(&p), hub.cache.serializations()), (1, saved), "all 304s: nothing copied or serialized");
    p.stored.lock().unwrap().0 = 2;
    hub.mr_list(&store, &remotes, MrFilter::All).await.unwrap();
    assert_eq!((exports(&p), hub.cache.serializations()), (2, saved + 1), "a new body: exported and saved");
    p.mrs.lock().unwrap().push(mr(13, "group/project", "fix", MrState::Open));
    hub.mr_list(&store, &remotes, MrFilter::All).await.unwrap();
    assert_eq!((exports(&p), hub.cache.serializations()), (2, saved + 2), "a changed list: saved, nothing exported");
}

#[tokio::test]
async fn a_write_the_forge_trimmed_to_one_sets_the_limit() {
    let dir = tempfile::tempdir().unwrap();
    let (p, hub, store, remotes) = setup_at(NOW_MS, dir.path(), PeopleLimits::default()).await;
    assert_eq!(hub.people_limits(&store, &remotes, "origin").await.unwrap(), PeopleLimits::default());
    p.mrs.lock().unwrap().push(mr(12, "group/project", "dev", MrState::Open));
    let trimmed = GbError::new(GbErrorKind::InvalidInput, "GitLab kept only Ada: this project allows one reviewer")
        .with_detail(ErrorDetail::PeopleLimit { role: "reviewers".into() });
    *p.edit_error.lock().unwrap() = Some(trimmed);
    let edit = MrEdit { reviewers: Some(PeopleEdit { add: vec![2], remove: vec![] }), ..Default::default() };
    assert!(hub.edit_mr(&store, &remotes, 12, edit).await.is_err());
    assert_eq!(
        hub.people_limits(&store, &remotes, "origin").await.unwrap(),
        PeopleLimits { max_reviewers: Some(1), max_assignees: None }
    );
}

#[tokio::test]
async fn the_composer_needs_a_message_to_comment_but_not_to_approve_or_retry_gitlab_request_changes() {
    let (p, hub, store, remotes) = setup().await;
    p.mrs.lock().unwrap().push(mr(12, "group/project", "dev", MrState::Open));
    let review = |event, body: &str| ReviewSubmit { event, body: body.into() };
    assert_eq!(
        hub.review(&store, &remotes, 12, review(ReviewEvent::Comment, " ")).await.unwrap_err().message,
        "Write a comment first"
    );
    // Refused before the target is looked for: no remote at all says the same.
    assert_eq!(
        hub.review(&store, &[], 12, review(ReviewEvent::Comment, " ")).await.unwrap_err().message,
        "Write a comment first"
    );
    assert_ne!(
        hub.review(&store, &[], 12, review(ReviewEvent::RequestChanges, "")).await.unwrap_err().message,
        "Say what to change first",
        "that one needs the forge's kind"
    );
    // GitLab's request changes with no message is a retry whose summary already went in
    // (`SubmitOutcome::body_posted`): just the approval withdrawn. The composer itself
    // never sends one empty.
    hub.review(&store, &remotes, 12, review(ReviewEvent::RequestChanges, "")).await.unwrap();
    hub.review(&store, &remotes, 12, review(ReviewEvent::Approve, "")).await.unwrap();
    hub.review(&store, &remotes, 12, review(ReviewEvent::Approve, "Nice")).await.unwrap();
    let calls = p.calls();
    assert_eq!(calls.iter().filter(|c| *c == "approve 12").count(), 2);
    assert!(calls.iter().any(|c| c == "reply 12 None Nice"), "{calls:?}");
}

#[test]
fn a_remote_ref_splits_on_the_longest_remote_name() {
    assert_eq!(split_remote_ref("refs/remotes/origin/feature/x", &["origin", "or"]), Some(("origin", "feature/x")));
    assert_eq!(split_remote_ref("refs/remotes/team/a/dev", &["team", "team/a"]), Some(("team/a", "dev")));
    assert_eq!(split_remote_ref("refs/remotes/origin", &["origin"]), None);
    assert_eq!(split_remote_ref("refs/heads/main", &["origin"]), None);
}

#[tokio::test]
async fn the_target_is_the_repos_target_remote_and_without_an_account_it_says_how_to_get_one() {
    let (_, hub, store, remotes) = setup().await;
    let t = hub.mr_target(&store, &remotes).await.unwrap();
    assert_eq!((t.remote.as_str(), t.project.path.as_str()), ("origin", "group/project"));
    let elsewhere = [RemotePayload {
        name: "origin".into(),
        host: Some("github.com".into()),
        path: Some("o/r".into()),
        host_kind: HostKind::GitHub,
        main: false,
        account: None,
    }];
    let e = hub.mr_target(&store, &elsewhere).await.err().unwrap();
    assert_eq!((e.kind, e.message.as_str()), (GbErrorKind::InvalidInput, NO_TARGET));
    let gone = [remote("origin", "nobody/nothing")];
    let e = hub.mr_target(&store, &gone).await.err().unwrap();
    assert_eq!(
        (e.kind, e.message.as_str()),
        (GbErrorKind::NotFound, "Not found on gitlab.example.com"),
        "the account's remote says why"
    );
}

#[tokio::test]
async fn a_chosen_remote_whose_lookup_failed_is_the_target_and_its_error_surfaces() {
    let (_, hub, store, mut remotes) = setup().await;
    remotes.push(remote("lost", "nobody/nothing"));
    remotes.last_mut().unwrap().main = true;
    let rp = hub.repo_projects(&store, &remotes, false).await;
    assert_eq!(rp.target.as_deref(), Some("lost"));
    assert!(rp.target_chosen);
    let e = hub.mr_target(&store, &remotes).await.err().unwrap();
    assert_eq!(
        (e.kind, e.message.as_str()),
        (GbErrorKind::NotFound, "Not found on gitlab.example.com"),
        "not another remote's project"
    );
}

#[tokio::test]
async fn branch_mrs_map_open_mrs_to_remote_refs_and_look_up_only_the_rest() {
    let (p, hub, store, remotes) = setup().await;
    p.mrs.lock().unwrap().extend([
        mr(12, "group/project", "dev", MrState::Open),
        mr(14, "alice/project", "fix", MrState::Open),
        mr(9, "group/project", "old", MrState::Merged),
    ]);
    let refs =
        ["refs/remotes/origin/dev", "refs/remotes/origin/old", "refs/remotes/origin/none", "refs/remotes/backup/dev"]
            .map(String::from);
    let b = hub.branch_mrs(&store, &remotes, &refs, &tips(&[("refs/remotes/origin/old", 9)])).await.unwrap();
    let got: Vec<(&str, u64)> = b.mrs.iter().map(|r| (r.remote_ref.as_str(), r.mr.number)).collect();
    assert_eq!(got, [("refs/remotes/origin/dev", 12), ("refs/remotes/alice/fix", 14), ("refs/remotes/origin/old", 9)]);
    assert_eq!((b.kind, b.remote.as_str(), b.poll_interval_secs), (ForgeKind::GitLab, "origin", Some(30)));
    let lookups: Vec<String> = p.calls().into_iter().filter(|c| c.starts_with("mr_for_branch")).collect();
    assert_eq!(
        lookups,
        ["mr_for_branch group/project old", "mr_for_branch group/project none"],
        "dev came with the open list; backup isn't on the forge"
    );
}

/// `BadgeRefs` whose refs are at the fake MRs' heads (`mr(n)`'s head is `n` as 40 digits).
fn tips(at: &[(&str, u64)]) -> BadgeRefs {
    BadgeRefs { tips: at.iter().map(|(r, n)| (r.to_string(), vec![format!("{n:040}")])).collect(), stack_base: None }
}

fn got(rs: &[RefMr]) -> Vec<(&str, u64)> {
    rs.iter().map(|r| (r.remote_ref.as_str(), r.mr.number)).collect()
}

fn lookups(p: &FakeProvider) -> Vec<String> {
    p.calls().into_iter().filter(|c| c.starts_with("mr_for_branch")).collect()
}

#[tokio::test]
async fn the_default_branch_is_never_looked_up_and_only_an_open_mr_from_it_badges() {
    let (p, hub, store, remotes) = setup().await;
    // An ancient closed one from the default branch to another.
    let mut old = mr(812, "group/project", "main", MrState::Closed);
    old.target_branch = "legacy".into();
    p.mrs.lock().unwrap().push(old);
    let refs = ["refs/remotes/origin/main", "refs/remotes/origin/dev"].map(String::from);
    let b = hub.branch_mrs(&store, &remotes, &refs, &tips(&[("refs/remotes/origin/main", 812)])).await.unwrap();
    assert!(b.mrs.is_empty() && b.history.is_empty(), "{:?} {:?}", b.mrs, b.history);
    assert_eq!(lookups(&p), ["mr_for_branch group/project dev"], "one request fewer: main isn't asked about");
    // An open one from it is open: the open list badges it.
    let mut open = mr(813, "group/project", "main", MrState::Open);
    open.target_branch = "release".into();
    p.mrs.lock().unwrap().push(open);
    let b = hub.branch_mrs(&store, &remotes, &refs, &BadgeRefs::default()).await.unwrap();
    assert_eq!(got(&b.mrs), [("refs/remotes/origin/main", 813)]);
}

#[tokio::test]
async fn the_stack_base_is_never_looked_up() {
    let (p, hub, store, remotes) = setup().await;
    let mut closed = mr(40, "group/project", "develop", MrState::Closed);
    closed.head_sha = Some(format!("{:040}", 40));
    p.mrs.lock().unwrap().push(closed);
    let base = BadgeRefs {
        stack_base: Some("refs/remotes/origin/develop".into()),
        ..tips(&[("refs/remotes/origin/develop", 40)])
    };
    let refs = ["refs/remotes/origin/develop", "refs/remotes/origin/dev"].map(String::from);
    let b = hub.branch_mrs(&store, &remotes, &refs, &base).await.unwrap();
    assert!(b.mrs.is_empty() && b.history.is_empty(), "{:?}", b.mrs);
    assert_eq!(lookups(&p), ["mr_for_branch group/project dev"]);
}

#[tokio::test]
async fn an_open_pr_from_a_contributors_fork_main_badges_it_though_it_is_their_stack_base() {
    let (p, hub, store, remotes) = setup().await;
    // `alice` is the user's fork (their stack base `alice/main`), `origin` the target.
    p.mrs.lock().unwrap().push(mr(31, "alice/project", "main", MrState::Open));
    let base = BadgeRefs { stack_base: Some("refs/remotes/alice/main".into()), ..tips(&[]) };
    let b = hub.branch_mrs(&store, &remotes, &["refs/remotes/alice/main".to_string()], &base).await.unwrap();
    assert_eq!(got(&b.mrs), [("refs/remotes/alice/main", 31)]);
    assert!(lookups(&p).is_empty(), "the open list covered it");
}

#[tokio::test]
async fn a_merged_or_closed_mr_badges_only_while_its_head_is_the_tip() {
    let (p, hub, store, remotes) = setup().await;
    let mut closed = mr(7, "group/project", "develop", MrState::Closed);
    closed.target_branch = "legacy".into();
    p.mrs.lock().unwrap().extend([
        mr(9, "group/project", "done", MrState::Merged),
        closed,
        mr(11, "group/project", "gone", MrState::Merged),
    ]);
    let refs =
        ["refs/remotes/origin/done", "refs/remotes/origin/develop", "refs/remotes/origin/gone"].map(String::from);
    // `done` is at the merged head; `develop` moved on long ago; `gone`'s tip isn't known.
    let mut at = tips(&[("refs/remotes/origin/done", 9), ("refs/remotes/origin/develop", 99)]);
    let b = hub.branch_mrs(&store, &remotes, &refs, &at).await.unwrap();
    assert_eq!(got(&b.mrs), [("refs/remotes/origin/done", 9)]);
    assert_eq!(
        got(&b.history),
        [("refs/remotes/origin/develop", 7), ("refs/remotes/origin/gone", 11)],
        "kept for the stacks, without a badge"
    );
    // The branch moved on after the merge (new work pushed to it): no badge any more.
    at.tips.insert("refs/remotes/origin/done".into(), vec![format!("{:040}", 10)]);
    let b = hub.branch_mrs(&store, &remotes, &refs, &at).await.unwrap();
    assert!(b.mrs.is_empty(), "{:?}", b.mrs);
    // Without a head, a merged one never badges.
    let mut headless = mr(9, "group/project", "done", MrState::Merged);
    headless.head_sha = None;
    *p.mrs.lock().unwrap() = vec![headless];
    let b = hub.branch_mrs(&store, &remotes, &refs[..1], &tips(&[("refs/remotes/origin/done", 9)])).await.unwrap();
    assert!(b.mrs.is_empty() && b.history.len() == 1);
}

#[test]
fn badge_refs_reads_tips_the_tracking_branches_of_gone_refs_and_the_stack_base() {
    let r = crate::testing::TestRepo::new();
    r.commit("one");
    r.add_origin();
    r.push("main");
    r.switch_new("done");
    let done = r.commit("two");
    r.push("done");
    r.switch_new("moved");
    let moved_local = r.commit("three");
    r.push("moved");
    let moved_remote = r.commit("four");
    r.git(&["push", "-q", "origin", "moved"]);
    r.git(&["reset", "-q", "--hard", &moved_local]);
    // `done` was deleted on the remote after its merge and pruned here.
    r.git(&["update-ref", "-d", "refs/remotes/origin/done"]);
    let repo = gix::open(r.path()).unwrap();
    let asked =
        ["refs/remotes/origin/done", "refs/remotes/origin/moved", "refs/remotes/origin/nothing"].map(String::from);
    let b = badge_refs(&repo, &asked).unwrap();
    assert_eq!(b.tips["refs/remotes/origin/done"], std::slice::from_ref(&done), "the local branch tracking it");
    assert_eq!(b.tips["refs/remotes/origin/moved"], [moved_remote], "the ref's own tip, not the local branch's");
    assert!(b.tips["refs/remotes/origin/nothing"].is_empty());
    assert_eq!(b.stack_base.as_deref(), Some("refs/remotes/origin/main"), "origin's main, without a HEAD");
    r.git(&["update-ref", "refs/remotes/origin/develop", &done]);
    r.git(&["symbolic-ref", "refs/remotes/origin/HEAD", "refs/remotes/origin/develop"]);
    assert_eq!(
        badge_refs(&gix::open(r.path()).unwrap(), &[]).unwrap().stack_base.as_deref(),
        Some("refs/remotes/origin/develop"),
        "origin's HEAD first"
    );
}

#[tokio::test]
async fn an_open_mr_from_an_unmapped_fork_gets_no_ref() {
    let (p, hub, store, remotes) = setup().await;
    p.mrs.lock().unwrap().push(mr(15, "bob/project", "fix", MrState::Open));
    let b = hub.branch_mrs(&store, &remotes, &[], &BadgeRefs::default()).await.unwrap();
    assert!(b.mrs.is_empty(), "{:?}", b.mrs);
    assert_eq!(hub.mr_list(&store, &remotes, MrFilter::All).await.unwrap().mrs[0].number, 15, "the list still has it");
}

#[tokio::test]
async fn lookups_are_capped() {
    let (p, hub, store, remotes) = setup().await;
    let refs: Vec<String> = (0..40).map(|i| format!("refs/remotes/origin/b{i}")).collect();
    hub.branch_mrs(&store, &remotes, &refs, &BadgeRefs::default()).await.unwrap();
    assert_eq!(p.calls().iter().filter(|c| c.starts_with("mr_for_branch")).count(), BRANCH_LOOKUPS);
}

#[tokio::test]
async fn a_steady_poll_asks_no_branch_and_a_ref_that_leaves_the_open_list_is_asked_at_once() {
    let (p, hub, store, remotes) = setup().await;
    p.mrs
        .lock()
        .unwrap()
        .extend([mr(12, "group/project", "dev", MrState::Open), mr(9, "group/project", "old", MrState::Merged)]);
    let refs = ["refs/remotes/origin/dev", "refs/remotes/origin/old", "refs/remotes/origin/none"].map(String::from);
    let at = tips(&[("refs/remotes/origin/old", 9), ("refs/remotes/origin/dev", 12)]);
    hub.branch_mrs(&store, &remotes, &refs, &at).await.unwrap();
    assert_eq!(lookups(&p), ["mr_for_branch group/project old", "mr_for_branch group/project none"]);
    p.calls.lock().unwrap().clear();
    let b = hub.branch_mrs(&store, &remotes, &refs, &at).await.unwrap();
    assert!(lookups(&p).is_empty(), "nothing changed: the answers are kept");
    assert_eq!(got(&b.mrs), [("refs/remotes/origin/dev", 12), ("refs/remotes/origin/old", 9)], "and still badge");
    // dev's MR is merged: it leaves the open list, and dev is asked about at once.
    p.mrs.lock().unwrap()[0].state = MrState::Merged;
    let b = hub.branch_mrs(&store, &remotes, &refs, &at).await.unwrap();
    assert_eq!(lookups(&p), ["mr_for_branch group/project dev"]);
    assert_eq!(got(&b.mrs), [("refs/remotes/origin/dev", 12), ("refs/remotes/origin/old", 9)]);
    assert_eq!(b.mrs[0].mr.state, MrState::Merged);
    // A ref that moved is asked again.
    p.calls.lock().unwrap().clear();
    hub.branch_mrs(&store, &remotes, &refs, &tips(&[("refs/remotes/origin/old", 10), ("refs/remotes/origin/dev", 12)]))
        .await
        .unwrap();
    assert_eq!(lookups(&p), ["mr_for_branch group/project old"]);
}

#[tokio::test]
async fn a_lookup_that_times_out_skips_only_its_branch() {
    let (p, hub, store, remotes) = setup().await;
    p.mrs
        .lock()
        .unwrap()
        .extend([mr(9, "group/project", "old", MrState::Merged), mr(8, "group/project", "slow", MrState::Merged)]);
    p.lookup_errors.lock().unwrap().insert("slow".into(), GbErrorKind::Network);
    let refs = ["refs/remotes/origin/slow", "refs/remotes/origin/old"].map(String::from);
    let at = tips(&[("refs/remotes/origin/old", 9), ("refs/remotes/origin/slow", 8)]);
    let b = hub.branch_mrs(&store, &remotes, &refs, &at).await.unwrap();
    assert_eq!(got(&b.mrs), [("refs/remotes/origin/old", 9)]);
    // Next poll asks only the one that failed.
    p.lookup_errors.lock().unwrap().clear();
    p.calls.lock().unwrap().clear();
    let b = hub.branch_mrs(&store, &remotes, &refs, &at).await.unwrap();
    assert_eq!(lookups(&p), ["mr_for_branch group/project slow"]);
    assert_eq!(got(&b.mrs), [("refs/remotes/origin/slow", 8), ("refs/remotes/origin/old", 9)]);
}

#[tokio::test]
async fn a_failing_list_fails_the_badges_and_marks_the_account() {
    let (p, hub, store, remotes) = setup().await;
    *p.mr_error.lock().unwrap() = Some(GbErrorKind::Network);
    let e = hub.branch_mrs(&store, &remotes, &[], &BadgeRefs::default()).await.unwrap_err();
    assert_eq!(e.kind, GbErrorKind::Network);
    assert!(matches!(hub.accounts(&store)[0].status, crate::forge::accounts::AccountStatus::Unreachable { .. }));
}

#[tokio::test]
async fn the_list_details_and_discussions_come_from_the_target_project() {
    let (p, hub, store, remotes) = setup().await;
    p.mrs
        .lock()
        .unwrap()
        .extend([mr(12, "group/project", "dev", MrState::Open), mr(5, "group/project", "x", MrState::Draft)]);
    let detail = ForgeMrDetail {
        mr: mr(12, "group/project", "dev", MrState::Open),
        description: "d".into(),
        reviewers: vec![],
        assignees: vec![],
        merge_status: MergeStatus::Mergeable,
        squash: None,
        delete_source_branch: None,
        body_html: None,
        base_sha: None,
        subscribed: None,
        update: None,
        merged_sha: None,
    };
    p.details.lock().unwrap().insert(12, detail.clone());
    let list = hub.mr_list(&store, &remotes, MrFilter::Mine).await.unwrap();
    assert_eq!((list.filter, list.remote.as_str(), list.mrs.len(), list.fetched_at), (MrFilter::Mine, "origin", 2, 9));
    assert_eq!(hub.mr_detail(&store, &remotes, 12).await.unwrap().value, detail);
    assert!(hub.mr_discussions(&store, &remotes, 12).await.unwrap().value.is_empty());
    assert_eq!(
        hub.project_by_path(&store, &remotes, "alice/project").await.unwrap().fork_of.as_deref(),
        Some("group/project")
    );
    assert_eq!(hub.mr_detail(&store, &remotes, 99).await.unwrap_err().kind, GbErrorKind::NotFound);
}

#[tokio::test]
async fn a_refresh_makes_the_provider_forget_what_it_kept() {
    let (p, hub, store, remotes) = setup().await;
    hub.expire_fresh(&store, &remotes).await.unwrap();
    hub.expire_fresh(&store, &remotes).await.unwrap();
    assert_eq!(p.calls().iter().filter(|c| *c == "expire_fresh").count(), 2);
}

#[tokio::test]
async fn writes_refuse_empty_text_before_reaching_the_forge() {
    let (p, hub, store, remotes) = setup().await;
    let e = hub.reply(&store, &remotes, 12, NewNote { discussion: None, body: " \n".into() }).await.unwrap_err();
    assert_eq!((e.kind, e.message.as_str()), (GbErrorKind::InvalidInput, "Write a reply first"));
    assert_eq!(
        hub.request_changes(&store, &remotes, 12, "  ".into()).await.unwrap_err().message,
        "Say what to change first"
    );
    let edit = MrEdit { title: Some(" ".into()), description: None, labels: None, ..Default::default() };
    assert_eq!(hub.edit_mr(&store, &remotes, 12, edit).await.unwrap_err().message, "The title can't be empty");
    assert!(
        p.calls()
            .iter()
            .all(|c| !c.starts_with("reply") && !c.starts_with("request_changes") && !c.starts_with("edit")),
        "{:?}",
        p.calls()
    );
}

#[tokio::test]
async fn writes_reach_the_targets_provider() {
    let (p, hub, store, remotes) = setup().await;
    p.mrs.lock().unwrap().push(mr(12, "group/project", "dev", MrState::Open));
    let note = hub
        .reply(&store, &remotes, 12, NewNote { discussion: Some("d1".into()), body: "Thanks".into() })
        .await
        .unwrap();
    assert_eq!(note.body, "Thanks");
    hub.approve(&store, &remotes, 12).await.unwrap();
    hub.request_changes(&store, &remotes, 12, "Rename it".into()).await.unwrap();
    assert_eq!(hub.set_draft(&store, &remotes, 12, true).await.unwrap().state, MrState::Draft);
    let opts = MergeOptions { squash: Some(true), ..Default::default() };
    assert_eq!(hub.merge(&store, &remotes, 12, opts).await.unwrap().state, MrState::Merged);
    let calls = p.calls();
    for c in [
        "reply 12 Some(\"d1\") Thanks",
        "approve 12",
        "request_changes 12 Rename it",
        "set_draft 12 true",
        "merge 12 Some(true)",
    ] {
        assert!(calls.iter().any(|x| x == c), "{c} in {calls:?}");
    }
}

#[tokio::test]
async fn auto_merge_is_set_and_cancelled_on_the_targets_provider() {
    let (p, hub, store, remotes) = setup().await;
    p.mrs.lock().unwrap().push(mr(12, "group/project", "dev", MrState::Open));
    let opts = MergeOptions { method: Some(MergeMethod::Squash), ..Default::default() };
    let set = hub.set_auto_merge(&store, &remotes, 12, opts).await.unwrap();
    assert_eq!(
        (set.state, set.auto_merge.and_then(|a| a.enabled_by).map(|u| u.username)),
        (MrState::Open, Some(p.user.username.clone()))
    );
    assert_eq!(hub.cancel_auto_merge(&store, &remotes, 12).await.unwrap().auto_merge, None);
    let calls = p.calls();
    for c in ["set_auto_merge 12 Some(Squash)", "cancel_auto_merge 12"] {
        assert!(calls.iter().any(|x| x == c), "{c} in {calls:?}");
    }
    assert!(
        !calls.iter().any(|c| c.starts_with("open_mrs_targeting") || c.starts_with("retarget")),
        "no stack guard: nothing merges now"
    );
}

#[tokio::test]
async fn a_branch_update_reaches_the_targets_provider_with_its_kind_and_head() {
    let (p, hub, store, remotes) = setup().await;
    p.mrs.lock().unwrap().push(mr(12, "group/project", "dev", MrState::Open));
    let out = hub.update_branch(&store, &remotes, 12, BranchUpdate::RebaseSkipCi, Some("abc".into())).await.unwrap();
    assert_eq!(out.head_sha.as_deref(), Some("updated"));
    hub.update_branch(&store, &remotes, 12, BranchUpdate::Merge, None).await.unwrap();
    let calls = p.calls();
    for c in ["update_branch 12 RebaseSkipCi Some(\"abc\")", "update_branch 12 Merge None"] {
        assert!(calls.iter().any(|x| x == c), "{c} in {calls:?}");
    }
    // The forge's refusal comes back as it said it, and the account stays fine.
    assert_eq!(
        hub.update_branch(&store, &remotes, 99, BranchUpdate::Rebase, None).await.unwrap_err().kind,
        GbErrorKind::NotFound
    );
    assert!(matches!(hub.accounts(&store)[0].status, crate::forge::accounts::AccountStatus::Ok));
}

/// Twenty-five branches with no MR/PR, polled every minute for a day: each is asked again after an hour, then two,
/// four… (at most a day), not every hour. A branch that moves is asked at once.
#[tokio::test]
async fn branches_with_no_mr_are_asked_less_and_less_often() {
    let now = Arc::new(std::sync::atomic::AtomicI64::new(NOW_MS));
    let p = FakeProvider::new(ForgeKind::GitLab, HOST);
    p.projects.lock().unwrap().insert("group/project".into(), project(HOST, "group/project", None, 200));
    let conn = Arc::new(FakeConnector::default());
    let p = conn.add(TOKEN, p);
    let clock = now.clone();
    let hub = ForgeHub::new(
        conn,
        MemTokens::new(TokenStorage::Keyring),
        Arc::new(move || clock.load(std::sync::atomic::Ordering::SeqCst)),
    );
    let store = SettingsStore::in_memory();
    hub.add_account(&store, HOST, ForgeKind::GitLab, Secret::new(TOKEN), None).await.unwrap();
    let remotes = vec![remote("origin", "group/project")];
    let refs: Vec<String> = (0..25).map(|i| format!("refs/remotes/origin/wip-{i:02}")).collect();
    let mut at: Vec<(&str, u64)> = refs.iter().map(|r| (r.as_str(), 1)).collect();
    let lookups = |p: &FakeProvider| p.calls().iter().filter(|c| c.starts_with("mr_for_branch")).count();
    for _ in 0..24 * 60 {
        hub.branch_mrs(&store, &remotes, &refs, &tips(&at)).await.unwrap();
        now.fetch_add(60_000, std::sync::atomic::Ordering::SeqCst);
    }
    // At 0, 1 h, 3 h, 7 h, 15 h: five each, not 24.
    assert_eq!(lookups(&p), 25 * 5);
    at[0].1 = 2;
    hub.branch_mrs(&store, &remotes, &refs, &tips(&at)).await.unwrap();
    assert_eq!(lookups(&p), 25 * 5 + 1, "a branch that moved is asked at once");
}
