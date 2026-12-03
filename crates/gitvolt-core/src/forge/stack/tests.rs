use super::*;

fn rows() -> Vec<TableRow<'static>> {
    vec![
        TableRow { number: 12, title: "Add the parser", state: MrState::Merged },
        TableRow { number: 13, title: "Use the parser", state: MrState::Open },
        TableRow { number: 14, title: "Wire the UI", state: MrState::Draft },
    ]
}

const GITLAB_BLOCK: &str = "<!-- gitvolt-stack:start -->\n**Stack** (kept up to date by GitVolt)\n\n| # | MR | Title | State |\n|---|---|---|---|\n| 1 | !12 | Add the parser | Merged |\n| **2** | **!13** | **Use the parser** | **Open** |\n| 3 | !14 | Wire the UI | Draft |\n<!-- gitvolt-stack:end -->";

#[test]
fn a_gitlab_table_lists_the_stack_bottom_first_with_this_mr_in_bold() {
    assert_eq!(render_block(ForgeKind::GitLab, &rows(), 13, "\n"), GITLAB_BLOCK);
}

#[test]
fn a_github_table_says_pr_and_hash_numbers() {
    let b = render_block(ForgeKind::GitHub, &rows(), 12, "\n");
    assert!(b.contains("| # | PR | Title | State |"), "{b}");
    assert!(b.contains("| **1** | **#12** | **Add the parser** | **Merged** |"), "{b}");
    assert!(b.contains("| 3 | #14 | Wire the UI | Draft |"), "{b}");
}

#[test]
fn a_title_can_never_break_the_table_or_the_markers() {
    let t = "Fix a | b *now* `x` [y]_z\r\nsecond <!-- gitvolt-stack:end --> \\";
    let b = render_block(ForgeKind::GitLab, &[TableRow { number: 1, title: t, state: MrState::Open }], 9, "\n");
    assert!(
        b.contains(
            "| 1 | !1 | Fix a \\| b \\*now\\* \\`x\\` \\[y\\]\\_z second &lt;!-- gitvolt-stack:end --&gt; \\\\ | Open |"
        ),
        "{b}"
    );
    assert_eq!(b.matches(MARK_START).count(), 1);
    assert_eq!(b.matches(MARK_END).count(), 1);
    assert_eq!(b.lines().count(), 7, "one row: {b}");
}

#[test]
fn splicing_into_a_description_without_a_block_appends_it_after_a_blank_line() {
    assert_eq!(splice_block("", "B"), "B");
    assert_eq!(splice_block("Body", "B"), "Body\n\nB");
    assert_eq!(splice_block("Body\n", "B"), "Body\n\nB");
    assert_eq!(splice_block("Body  \r\nMore", "B"), "Body  \r\nMore\r\n\r\nB", "the user's text keeps every byte");
}

#[test]
fn splicing_replaces_the_block_in_place_and_leaves_every_other_byte() {
    let d = "Intro  \r\n\r\n<!-- gitvolt-stack:start -->\r\nold table\r\n<!-- gitvolt-stack:end -->\r\nOutro *kept*";
    let b = render_block(ForgeKind::GitLab, &rows(), 13, eol_of(d));
    let out = splice_block(d, &b);
    assert!(out.starts_with("Intro  \r\n\r\n<!-- gitvolt-stack:start -->\r\n**Stack**"), "{out:?}");
    assert!(out.ends_with("<!-- gitvolt-stack:end -->\r\nOutro *kept*"), "{out:?}");
    assert!(!out.contains("old table"));
    assert!(!out.replace("\r\n", "").contains('\n'), "CRLF throughout: {out:?}");
    assert_eq!(splice_block(&out, &b), out, "idempotent");
}

#[test]
fn a_dangling_marker_is_text_and_extra_blocks_go() {
    let dangling = "Notes <!-- gitvolt-stack:start --> by hand";
    let once = splice_block(dangling, "<!-- gitvolt-stack:start -->\nT\n<!-- gitvolt-stack:end -->");
    assert_eq!(
        once,
        "Notes <!-- gitvolt-stack:start --> by hand\n\n<!-- gitvolt-stack:start -->\nT\n<!-- gitvolt-stack:end -->"
    );
    let next = "<!-- gitvolt-stack:start -->\nU\n<!-- gitvolt-stack:end -->";
    assert_eq!(
        splice_block(&once, next),
        "Notes <!-- gitvolt-stack:start --> by hand\n\n<!-- gitvolt-stack:start -->\nU\n<!-- gitvolt-stack:end -->"
    );
    let two = "A\n<!-- gitvolt-stack:start -->1<!-- gitvolt-stack:end -->\nB\n<!-- gitvolt-stack:start -->2<!-- gitvolt-stack:end -->\nC";
    assert_eq!(splice_block(two, "X"), "A\nX\nB\n\nC");
    let end_only = "A <!-- gitvolt-stack:end --> B";
    assert_eq!(splice_block(end_only, "X"), "A <!-- gitvolt-stack:end --> B\n\nX");
}

#[test]
fn stack_types_serialize_as_the_ui_reads_them() {
    assert_eq!(serde_json::to_value(StackMode::Native).unwrap(), "native");
    assert_eq!(serde_json::to_value(StackMode::Managed).unwrap(), "managed");
    let sync = StackSync {
        edited: vec![2],
        unchanged: vec![3],
        failed: vec![StackEditFailure { number: 4, message: "m".into() }],
    };
    assert_eq!(
        serde_json::to_value(&sync).unwrap(),
        serde_json::json!({"edited": [2], "unchanged": [3], "failed": [{"number": 4, "message": "m"}]})
    );
    let m = StackMember {
        branch: "feature/a".into(),
        target_branch: "main".into(),
        mr: None,
        prefill: Some(MrPrefill { title: "T".into(), description: String::new() }),
    };
    assert_eq!(
        serde_json::to_value(&m).unwrap(),
        serde_json::json!({"branch": "feature/a", "targetBranch": "main", "mr": null, "prefill": {"title": "T", "description": ""}})
    );
    assert_eq!(mr_ref(ForgeKind::GitLab, 12), "!12");
    assert_eq!(mr_ref(ForgeKind::GitHub, 12), "#12");
}

use crate::forge::TokenStorage;
use crate::forge::fake::{MemTokens, Solo, StackFake, stack_mr};
use crate::forge::hub::ForgeHub;
use crate::payload::RemotePayload;
use crate::redact::Secret;
use crate::remotes::HostKind;
use crate::settings::SettingsStore;
use std::sync::Arc;

const HOST: &str = "gitlab.example.com";

pub(super) async fn setup(fake: StackFake) -> (Arc<StackFake>, ForgeHub, Arc<SettingsStore>, Vec<RemotePayload>) {
    let fake = Arc::new(fake);
    let hub = ForgeHub::new(
        Arc::new(Solo(fake.clone())),
        MemTokens::new(TokenStorage::Keyring),
        Arc::new(|| 1_791_115_200_000),
    );
    let store = SettingsStore::in_memory();
    hub.add_account(&store, HOST, ForgeKind::GitLab, Secret::new("glpat-FAKE-test-token"), None).await.unwrap();
    let remotes = vec![RemotePayload {
        name: "origin".into(),
        host: Some(HOST.into()),
        path: Some("group/project".into()),
        host_kind: HostKind::GitLab,
        main: false,
        account: None,
    }];
    (fake, hub, store, remotes)
}

pub(super) fn names(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[tokio::test]
async fn the_view_gives_each_member_its_mr_its_target_and_a_prefill_when_it_has_none() {
    let (_, hub, store, remotes) = setup(StackFake::new(
        "18.9.1-ee",
        vec![
            (stack_mr(1, "feature/a", "main", MrState::Open, "A"), ""),
            (stack_mr(2, "feature/b", "main", MrState::Closed, "Old B"), ""),
        ],
    ))
    .await;
    let pre = |t: &str| Some(MrPrefill { title: t.into(), description: String::new() });
    let v = hub
        .stack_view(
            &store,
            &remotes,
            &names(&["feature/a", "feature/b", "feature/c"]),
            "main",
            vec![pre("Work on a"), pre("Work on b"), pre("Work on c")],
        )
        .await
        .unwrap();
    assert_eq!(
        (v.remote.as_str(), v.project.as_str(), v.kind, v.mode),
        ("origin", "group/project", ForgeKind::GitLab, StackMode::Managed)
    );
    let m = &v.members;
    assert_eq!(m.iter().map(|x| x.target_branch.as_str()).collect::<Vec<_>>(), ["main", "feature/a", "feature/b"]);
    assert_eq!((m[0].mr.as_ref().map(|x| x.number), m[0].prefill.is_none()), (Some(1), true));
    assert_eq!(m[1].mr.as_ref().map(|x| x.state), Some(MrState::Closed));
    assert_eq!(m[1].prefill.as_ref().map(|p| p.title.as_str()), Some("Work on b"), "a closed MR counts as none");
    assert_eq!((m[2].mr.is_none(), m[2].prefill.as_ref().map(|p| p.title.as_str())), (true, Some("Work on c")));
}

#[tokio::test]
async fn gitlab_19_1_is_native_and_its_descriptions_are_never_written() {
    let (fake, hub, store, remotes) = setup(StackFake::new(
        "19.1.0-ee",
        vec![
            (stack_mr(1, "feature/a", "main", MrState::Open, "A"), "Body"),
            (stack_mr(2, "feature/b", "feature/a", MrState::Open, "B"), ""),
        ],
    ))
    .await;
    let b = names(&["feature/a", "feature/b"]);
    assert_eq!(hub.stack_view(&store, &remotes, &b, "main", vec![None, None]).await.unwrap().mode, StackMode::Native);
    let sync = hub.sync_stack(&store, &remotes, &b, "main").await.unwrap();
    assert_eq!((sync.edited, sync.unchanged), (vec![], vec![1, 2]));
    assert!(!fake.log().iter().any(|c| c.starts_with("edit") || c.starts_with("mr_detail")), "{:?}", fake.log());
}

#[tokio::test]
async fn the_table_goes_into_open_mrs_only_and_an_unchanged_one_is_never_sent() {
    let (fake, hub, store, remotes) = setup(StackFake::new(
        "18.9.1-ee",
        vec![
            (stack_mr(1, "feature/a", "main", MrState::Merged, "Add the parser"), "A body"),
            (stack_mr(2, "feature/b", "feature/a", MrState::Open, "Use the parser"), "B body"),
            (stack_mr(3, "feature/c", "feature/b", MrState::Draft, "Wire the UI"), ""),
        ],
    ))
    .await;
    let b = names(&["feature/a", "feature/b", "feature/c"]);
    let first = hub.sync_stack(&store, &remotes, &b, "main").await.unwrap();
    assert_eq!((first.edited.clone(), first.unchanged.clone(), first.failed.len()), (vec![2, 3], vec![], 0));
    assert_eq!(fake.description(1), "A body", "a merged MR keeps its last table");
    let d2 = fake.description(2);
    assert!(d2.starts_with("B body\n\n<!-- gitvolt-stack:start -->\n"), "{d2}");
    assert!(d2.contains("| 1 | !1 | Add the parser | Merged |\n| **2** | **!2** | **Use the parser** | **Open** |\n| 3 | !3 | Wire the UI | Draft |"), "{d2}");
    assert!(fake.description(3).starts_with(MARK_START));
    let edits = fake.log().iter().filter(|c| c.starts_with("edit")).count();
    let again = hub.sync_stack(&store, &remotes, &b, "main").await.unwrap();
    assert_eq!((again.edited, again.unchanged), (vec![], vec![2, 3]));
    assert_eq!(fake.log().iter().filter(|c| c.starts_with("edit")).count(), edits, "nothing resent");
}

#[tokio::test]
async fn one_failed_edit_is_reported_and_the_others_still_get_their_table() {
    let mut f = StackFake::new(
        "18.9.1-ee",
        vec![
            (stack_mr(1, "feature/a", "main", MrState::Open, "A"), ""),
            (stack_mr(2, "feature/b", "feature/a", MrState::Open, "B"), ""),
        ],
    );
    f.fail_edit = Some(1);
    let (fake, hub, store, remotes) = setup(f).await;
    let sync = hub.sync_stack(&store, &remotes, &names(&["feature/a", "feature/b"]), "main").await.unwrap();
    assert_eq!(sync.edited, vec![2]);
    assert_eq!(
        sync.failed,
        vec![StackEditFailure { number: 1, message: "gitlab.example.com refused the change (403)".into() }]
    );
    assert!(fake.description(2).contains(MARK_START));
}

#[tokio::test]
async fn retargeting_goes_to_the_target_projects_provider() {
    let (fake, hub, store, remotes) =
        setup(StackFake::new("18.9.1-ee", vec![(stack_mr(2, "feature/b", "feature/a", MrState::Open, "B"), "")])).await;
    let m = hub.retarget_mr(&store, &remotes, 2, "main").await.unwrap();
    assert_eq!(m.target_branch, "main");
    assert!(fake.log().contains(&"retarget 2 main".to_string()));
}

#[tokio::test]
async fn without_an_account_the_stack_requests_say_what_to_do() {
    let (_, hub, _, remotes) = setup(StackFake::new("18.9.1-ee", vec![])).await;
    let bare = SettingsStore::in_memory();
    let e = hub.retarget_mr(&bare, &remotes, 2, "main").await.unwrap_err();
    assert_eq!(e.message, "This repository has no forge project: add an account in Settings › Accounts");
}

#[test]
fn a_members_prefill_is_its_first_commits_subject_and_body() {
    let r = crate::testing::TestRepo::new();
    crate::testing::fixtures::stack(&r);
    r.switch_new("feature/d");
    r.git(&["commit", "--allow-empty", "-q", "-m", "Start d", "-m", "Why d\n\nMore"]);
    r.git(&["commit", "--allow-empty", "-q", "-m", "Finish d"]);
    let repo = gix::open(r.path()).unwrap();
    let p = prefills(&repo, &names(&["feature/a", "feature/b", "feature/c", "feature/d", "gone"]), "refs/heads/main");
    assert_eq!(p[0], Some(MrPrefill { title: "Work on feature/a".into(), description: String::new() }));
    assert_eq!(p[2].as_ref().map(|x| x.title.as_str()), Some("Work on feature/c"));
    assert_eq!(
        p[3],
        Some(MrPrefill { title: "Start d".into(), description: "Why d\n\nMore".into() }),
        "the first commit, not the newest"
    );
    assert_eq!(p[4], None);
}
fn guarded_mrs() -> Vec<(ForgeMr, &'static str)> {
    vec![
        (stack_mr(1, "feature/a", "main", MrState::Open, "A"), ""),
        (stack_mr(2, "feature/b", "feature/a", MrState::Open, "B"), ""),
        (stack_mr(3, "feature/x", "feature/a", MrState::Draft, "X"), ""),
        (stack_mr(4, "feature/c", "feature/b", MrState::Open, "C"), ""),
    ]
}

#[tokio::test]
async fn merging_a_bottom_that_deletes_its_branch_retargets_its_dependents_first() {
    let (fake, hub, store, remotes) = setup(StackFake::new("18.9.1-ee", guarded_mrs())).await;
    let g = hub.before_merge(&store, &remotes, 1, Some(true)).await.unwrap();
    assert_eq!(g, MergeGuard { from: "feature/a".into(), to: "main".into(), moved: vec![2, 3] });
    assert_eq!(
        (fake.target(2), fake.target(3), fake.target(4)),
        ("main".to_string(), "main".to_string(), "feature/b".to_string())
    );
}

#[tokio::test]
async fn the_projects_default_decides_when_the_merge_doesnt_say() {
    let mut f = StackFake::new("18.9.1-ee", guarded_mrs());
    f.settings_delete = true;
    let (_, hub, store, remotes) = setup(f).await;
    assert_eq!(hub.before_merge(&store, &remotes, 1, None).await.unwrap().moved, vec![2, 3]);
}

#[tokio::test]
async fn a_merge_that_keeps_the_branch_or_a_native_stack_moves_nothing() {
    let (fake, hub, store, remotes) = setup(StackFake::new("18.9.1-ee", guarded_mrs())).await;
    assert_eq!(hub.before_merge(&store, &remotes, 1, Some(false)).await.unwrap(), MergeGuard::default());
    assert_eq!(
        hub.before_merge(&store, &remotes, 1, None).await.unwrap(),
        MergeGuard::default(),
        "the fake project keeps branches"
    );
    assert!(!fake.log().iter().any(|c| c.starts_with("retarget")));
    let (native, hub, store, remotes) = setup(StackFake::new("19.1.0-ee", guarded_mrs())).await;
    assert_eq!(hub.before_merge(&store, &remotes, 1, Some(true)).await.unwrap(), MergeGuard::default());
    assert!(!native.log().iter().any(|c| c.starts_with("retarget")), "GitLab 19.1 retargets its own stacks");
}

#[tokio::test]
async fn a_failed_retarget_merges_nothing_and_puts_the_moved_ones_back() {
    let mut f = StackFake::new("18.9.1-ee", guarded_mrs());
    f.fail_retarget = Some(3);
    let (fake, hub, store, remotes) = setup(f).await;
    let e = hub.before_merge(&store, &remotes, 1, Some(true)).await.unwrap_err();
    assert_eq!(e.message, "Not merged: couldn't retarget !3 first (gitlab.example.com refused the change (403))");
    assert_eq!(fake.target(2), "feature/a", "put back");
    let log = fake.log();
    assert_eq!(
        log.iter().filter(|c| c.starts_with("retarget")).cloned().collect::<Vec<_>>(),
        ["retarget 2 main", "retarget 3 main", "retarget 2 feature/a"]
    );
}

#[tokio::test]
async fn a_failed_merge_points_the_moved_ones_back() {
    let (fake, hub, store, remotes) = setup(StackFake::new("18.9.1-ee", guarded_mrs())).await;
    let g = hub.before_merge(&store, &remotes, 1, Some(true)).await.unwrap();
    hub.after_failed_merge(&store, &remotes, &g).await;
    assert_eq!((fake.target(2), fake.target(3)), ("feature/a".to_string(), "feature/a".to_string()));
}

fn forked(f: StackFake) -> StackFake {
    f.mrs.lock().unwrap()[0].0.source_project = "fork/project".into();
    f
}

#[tokio::test]
async fn dependents_come_from_the_targeting_request_not_the_general_list() {
    let (fake, hub, store, remotes) = setup(StackFake::new("18.9.1-ee", guarded_mrs())).await;
    hub.before_merge(&store, &remotes, 1, Some(true)).await.unwrap();
    let log = fake.log();
    assert!(log.iter().any(|c| c == "open_mrs_targeting feature/a"), "{log:?}");
    assert!(!log.iter().any(|c| c == "open_mrs"), "{log:?}");
}

#[tokio::test]
async fn a_merge_from_a_fork_deletes_the_forks_branch_and_moves_nothing() {
    let (fake, hub, store, remotes) = setup(forked(StackFake::new("18.9.1-ee", guarded_mrs()))).await;
    assert_eq!(hub.before_merge(&store, &remotes, 1, Some(true)).await.unwrap(), MergeGuard::default());
    assert!(!fake.log().iter().any(|c| c.starts_with("retarget")));
}

#[tokio::test]
async fn github_ignores_the_merge_option_and_follows_the_repositorys_setting() {
    let mut f = StackFake::new("18.9.1-ee", guarded_mrs());
    f.base.projects.lock().unwrap().get_mut("group/project").unwrap().kind = ForgeKind::GitHub;
    f.settings_delete = true;
    let (fake, hub, store, remotes) = setup(f).await;
    let g = hub.before_merge(&store, &remotes, 1, Some(false)).await.unwrap();
    assert_eq!(g.moved, vec![2, 3], "the repository deletes the branch whatever the merge says");
    assert!(fake.log().iter().any(|c| c == "project_settings"));
}

#[tokio::test]
async fn settings_that_cant_be_read_block_the_merge() {
    let mut f = StackFake::new("18.9.1-ee", guarded_mrs());
    f.fail_settings = true;
    let (fake, hub, store, remotes) = setup(f).await;
    let e = hub.before_merge(&store, &remotes, 1, None).await.unwrap_err();
    assert_eq!(e.message, "Not merged: couldn't read group/project's merge settings: Can't reach gitlab.example.com");
    assert!(!fake.log().iter().any(|c| c.starts_with("retarget")));
}

#[tokio::test]
async fn github_settings_that_cant_be_read_retarget_the_dependents_anyway() {
    let mut f = StackFake::new("18.9.1-ee", guarded_mrs());
    f.base.projects.lock().unwrap().get_mut("group/project").unwrap().kind = ForgeKind::GitHub;
    f.fail_settings = true;
    let (fake, hub, store, remotes) = setup(f).await;
    let g = hub.before_merge(&store, &remotes, 1, None).await.unwrap();
    assert_eq!(g.moved, vec![2, 3], "an unknown setting counts as deleting the branch");
    assert!(fake.log().iter().any(|c| c == "project_settings"));
}

#[tokio::test]
async fn a_merge_that_fails_puts_back_what_it_can_and_names_what_it_cant() {
    let mut f = StackFake::new("18.9.1-ee", guarded_mrs());
    f.fail_back = Some(3);
    let (fake, hub, store, remotes) = setup(f).await;
    let g = hub.before_merge(&store, &remotes, 1, Some(true)).await.unwrap();
    let e = hub.merge_failed(&store, &remotes, &g, GbError::new(GbErrorKind::InvalidInput, "Not mergeable")).await;
    assert_eq!(e.message, "Not mergeable (!3 still targets main)");
    assert_eq!((fake.target(2), fake.target(3)), ("feature/a".to_string(), "main".to_string()));
}

#[tokio::test]
async fn a_network_failure_may_have_merged_so_nothing_is_put_back() {
    let (fake, hub, store, remotes) = setup(StackFake::new("18.9.1-ee", guarded_mrs())).await;
    let g = hub.before_merge(&store, &remotes, 1, Some(true)).await.unwrap();
    let e = hub
        .merge_failed(&store, &remotes, &g, GbError::new(GbErrorKind::Network, "Can't reach gitlab.example.com"))
        .await;
    assert_eq!(e.message, "Can't reach gitlab.example.com (dependents were retargeted to main first)");
    assert_eq!((fake.target(2), fake.target(3)), ("main".to_string(), "main".to_string()));
}

#[test]
fn a_stack_table_needs_both_markers() {
    assert!(carries_stack_table(&format!("x\n{MARK_START}\n| t |\n{MARK_END}\n")));
    assert!(!carries_stack_table(&format!("quoting `{MARK_START}` here")));
    assert!(!carries_stack_table(&format!("{MARK_END} before {MARK_START}")));
    assert!(!carries_stack_table("plain"));
}
