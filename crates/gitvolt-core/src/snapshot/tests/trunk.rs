use super::*;

#[tokio::test]
async fn pinned_override_moves_trunk() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let g = build(&r, BuildOptions { pinned_ref: Some("refs/heads/hotfix".into()), ..Default::default() }).await;
    let lane = |s: &str| g.rows.iter().find(|x| x.summary == s).unwrap().lane;
    assert_eq!(lane("Hotfix: null check"), 0);
    assert_eq!(lane("Merge branch 'feature/login'"), 0, "the hotfix chain includes the merge");
    assert_ne!(lane("On main: Experiment"), 0);
}

#[tokio::test]
async fn pin_off_disables_the_default_trunk() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    assert!(!build(&r, BuildOptions::default()).await.pinned_refs.is_empty());
    let g = build(&r, BuildOptions { no_pin: true, ..Default::default() }).await;
    assert!(g.pinned_refs.is_empty());
}

/// The default: local main tracking origin/main pins with it.
#[tokio::test]
async fn the_default_trunk_is_the_local_branch_tracking_origin_head_with_its_upstream() {
    let r = TestRepo::new();
    published_main(&r);
    assert_eq!(pins(&r, BuildOptions::default()).await, ["refs/heads/main", "refs/remotes/origin/main"]);
}

#[tokio::test]
async fn the_default_trunk_is_a_differently_named_local_branch_tracking_origin_head() {
    let r = TestRepo::new();
    published_main(&r);
    r.git(&["branch", "-q", "-m", "main", "trunk"]);
    assert_eq!(pins(&r, BuildOptions::default()).await, ["refs/heads/trunk", "refs/remotes/origin/main"]);
    // Two local branches tracking it: the one named like it wins.
    r.git(&["branch", "-q", "--track", "main", "origin/main"]);
    assert_eq!(pins(&r, BuildOptions::default()).await, ["refs/heads/main", "refs/remotes/origin/main"]);
}

/// A local branch with no upstream pins alone.
#[tokio::test]
async fn a_local_branch_without_upstream_pins_alone() {
    let r = TestRepo::new();
    published_main(&r);
    r.git(&["branch", "-q", "--unset-upstream", "main"]);
    assert_eq!(pins(&r, BuildOptions::default()).await, ["refs/heads/main"], "the default: the same-named local main");
    r.switch_new("scratch");
    assert_eq!(pins(&r, pin("refs/heads/scratch")).await, ["refs/heads/scratch"], "an explicit pin");
}

/// No local counterpart: the default is the remote trunk itself, alone.
#[tokio::test]
async fn the_default_trunk_is_the_remote_ref_without_a_local_counterpart() {
    let r = TestRepo::new();
    published_main(&r);
    r.switch_new("feature");
    r.git(&["branch", "-q", "-D", "main"]);
    assert_eq!(pins(&r, BuildOptions::default()).await, ["refs/remotes/origin/main"]);
}

/// No local branch tracks T: the local branch named like it is the pin, whatever it tracks,
/// and pairs with its own upstream; one that does track T wins over it.
#[tokio::test]
async fn a_same_named_local_branch_is_the_pin_whatever_its_upstream() {
    let r = TestRepo::new();
    published_main(&r);
    r.git(&["update-ref", "refs/remotes/origin/other", "HEAD"]);
    r.git(&["branch", "-q", "--set-upstream-to", "origin/other", "main"]);
    assert_eq!(pins(&r, BuildOptions::default()).await, ["refs/heads/main", "refs/remotes/origin/other"]);
    r.git(&["branch", "-q", "--track", "trunk", "origin/main"]);
    assert_eq!(
        pins(&r, BuildOptions::default()).await,
        ["refs/heads/trunk", "refs/remotes/origin/main"],
        "tracking T comes first"
    );
}

/// An explicit pin pairs like the default: a local branch with its upstream, a remote
/// branch with the local branch tracking it.
#[tokio::test]
async fn an_explicit_pin_pairs_with_its_counterpart() {
    let r = TestRepo::new();
    published_main(&r);
    r.switch_new("hotfix");
    r.commit("H");
    r.push("hotfix");
    let pair = ["refs/heads/hotfix", "refs/remotes/origin/hotfix"];
    assert_eq!(pins(&r, pin("refs/heads/hotfix")).await, pair, "a local pin: its upstream");
    assert_eq!(
        pins(&r, pin("refs/remotes/origin/hotfix")).await,
        pair,
        "a remote pin: the local branch tracking it, still first"
    );
    assert!(
        pins(&r, BuildOptions { pinned_ref: Some("refs/heads/hotfix".into()), no_pin: true, ..Default::default() })
            .await
            .is_empty()
    );
}

/// A remote branch several local branches track: the one named like it, else the first by
/// name. With none, the remote branch pins alone.
#[tokio::test]
async fn a_remote_pin_pairs_with_the_best_tracking_local_branch() {
    let r = TestRepo::new();
    published_main(&r);
    r.git(&["branch", "-q", "--track", "b-copy", "origin/main"]);
    r.git(&["branch", "-q", "--track", "a-copy", "origin/main"]);
    let remote = "refs/remotes/origin/main";
    assert_eq!(pins(&r, pin(remote)).await, ["refs/heads/main", remote], "named like it");
    r.switch("a-copy");
    r.git(&["branch", "-q", "-D", "main"]);
    assert_eq!(pins(&r, pin(remote)).await, ["refs/heads/a-copy", remote], "else the first by name");
    r.git(&["branch", "-q", "--unset-upstream", "a-copy"]);
    r.git(&["branch", "-q", "--unset-upstream", "b-copy"]);
    assert_eq!(pins(&r, pin(remote)).await, [remote], "no local branch tracks it: alone");
}

#[tokio::test]
async fn a_local_only_repo_pins_its_local_main() {
    let r = TestRepo::new();
    r.commit("base");
    r.switch_new("hotfix");
    r.commit("H");
    assert_eq!(pins(&r, BuildOptions::default()).await, ["refs/heads/main"]);
    r.git(&["branch", "-q", "-m", "main", "work"]);
    assert!(pins(&r, BuildOptions::default()).await.is_empty(), "no main, master, dev or develop: no trunk");
}

#[tokio::test]
async fn nonexistent_pinned_ref_override_reports_no_trunk() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let g =
        build(&r, BuildOptions { pinned_ref: Some("refs/heads/does-not-exist".into()), ..Default::default() }).await;
    assert!(g.pinned_refs.is_empty());
    assert!(!g.rows.is_empty());
}
