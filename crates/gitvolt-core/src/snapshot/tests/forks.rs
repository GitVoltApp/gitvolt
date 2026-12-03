use super::*;

/// `origin` and `upstream`, both with a main; local `main` tracks `track`'s.
fn fork_layout(r: &TestRepo, track: &str) {
    published_main(r);
    r.git(&["remote", "add", "upstream", r.root().join("upstream.git").to_str().unwrap()]);
    r.git(&["update-ref", "refs/remotes/upstream/main", "HEAD"]);
    r.git(&["branch", "-q", "--set-upstream-to", &format!("{track}/main"), "main"]);
}

#[tokio::test]
async fn without_forge_data_upstream_is_the_root_remote() {
    let r = TestRepo::new();
    fork_layout(&r, "upstream");
    assert_eq!(pins(&r, BuildOptions::default()).await, ["refs/remotes/upstream/main", "refs/heads/main"]);
    // main tracks the fork (origin): still the pin, as upstream/main's local counterpart, and
    // it pairs with upstream/main, not with the fork's main it tracks.
    r.git(&["branch", "-q", "--set-upstream-to", "origin/main", "main"]);
    assert_eq!(pins(&r, BuildOptions::default()).await, ["refs/remotes/upstream/main", "refs/heads/main"]);
}

/// The fork a build reports.
async fn fork(r: &TestRepo, opts: BuildOptions) -> Option<ForkPayload> {
    build(r, opts).await.fork
}

fn fork_payload_of(
    fork: &str,
    original: &str,
    detected_by: ForkDetection,
    trunk: Option<&str>,
    fork_trunk: &str,
    trunk_branches: &[&str],
) -> Option<ForkPayload> {
    Some(ForkPayload {
        fork: fork.into(),
        original: original.into(),
        host: None,
        host_kind: HostKind::Generic,
        detected_by,
        trunk: trunk.map(Into::into),
        fork_trunk: Some(fork_trunk.into()),
        trunk_branches: trunk_branches.iter().map(|b| b.to_string()).collect(),
    })
}

/// A fork by convention (`upstream` next to `origin`): the default pin is upstream's trunk
/// with the local main, whatever main tracks; origin/main is never pinned by default. The
/// payload names the trunk branches: the pinned local and those tracking origin/main.
#[tokio::test]
async fn in_a_fork_the_original_projects_trunk_is_pinned_not_the_forks() {
    let r = TestRepo::new();
    published_main(&r);
    assert_eq!(fork(&r, BuildOptions::default()).await, None, "one remote: not a fork");
    r.git(&["remote", "add", "upstream", r.root().join("upstream.git").to_str().unwrap()]);
    // upstream not fetched yet: no trunk of its own to pin, so origin's as before.
    assert_eq!(pins(&r, BuildOptions::default()).await, ["refs/heads/main", "refs/remotes/origin/main"]);
    let unfetched = fork_payload_of(
        "origin",
        "upstream",
        ForkDetection::UpstreamRemote,
        None,
        "refs/remotes/origin/main",
        &["refs/heads/main"],
    );
    assert_eq!(fork(&r, BuildOptions::default()).await, unfetched);

    r.git(&["update-ref", "refs/remotes/upstream/main", "HEAD"]);
    let upstream_pair = ["refs/remotes/upstream/main", "refs/heads/main"];
    assert_eq!(
        pins(&r, BuildOptions::default()).await,
        upstream_pair,
        "main tracking origin/main pairs with upstream/main"
    );
    r.git(&["branch", "-q", "--track", "feature", "origin/main"]);
    let expected = fork_payload_of(
        "origin",
        "upstream",
        ForkDetection::UpstreamRemote,
        Some("refs/remotes/upstream/main"),
        "refs/remotes/origin/main",
        &["refs/heads/feature", "refs/heads/main"],
    );
    assert_eq!(fork(&r, BuildOptions::default()).await, expected);
    // Explicit pins are unchanged: origin/main pairs with main, which tracks it.
    assert_eq!(pins(&r, pin("refs/remotes/origin/main")).await, ["refs/heads/main", "refs/remotes/origin/main"]);
    assert_eq!(fork(&r, pin("refs/remotes/origin/main")).await, expected, "reported whatever the pin");

    // main tracking upstream/main: the same pair; it's still a trunk branch, as upstream/main's counterpart.
    r.git(&["branch", "-q", "--set-upstream-to", "upstream/main", "main"]);
    assert_eq!(pins(&r, BuildOptions::default()).await, upstream_pair);
    assert_eq!(fork(&r, BuildOptions::default()).await, expected);

    // No local main: upstream/main alone (feature tracks the fork's main, not upstream's).
    r.switch("feature");
    r.git(&["branch", "-q", "-D", "main"]);
    assert_eq!(pins(&r, BuildOptions::default()).await, ["refs/remotes/upstream/main"]);
    let no_main = fork_payload_of(
        "origin",
        "upstream",
        ForkDetection::UpstreamRemote,
        Some("refs/remotes/upstream/main"),
        "refs/remotes/origin/main",
        &["refs/heads/feature"],
    );
    assert_eq!(fork(&r, BuildOptions::default()).await, no_main);
}

/// A fork the forge tells, whatever the remotes' names: origin's project forks `project`'s.
#[tokio::test]
async fn a_fork_by_the_forges_data_pins_the_parent_remotes_trunk() {
    let r = TestRepo::new();
    published_main(&r);
    let origin = r.root().join("origin.git");
    r.git(&["remote", "add", "project", origin.to_str().unwrap()]);
    r.git(&["update-ref", "refs/remotes/project/main", "HEAD"]);
    // No forge data, no `upstream`: not a fork, origin first by convention.
    assert_eq!(pins(&r, BuildOptions::default()).await, ["refs/heads/main", "refs/remotes/origin/main"]);
    assert_eq!(fork(&r, BuildOptions::default()).await, None);
    let opts = || parents(&[("origin", "project")]);
    assert_eq!(pins(&r, opts()).await, ["refs/remotes/project/main", "refs/heads/main"]);
    assert_eq!(
        fork(&r, opts()).await,
        fork_payload_of(
            "origin",
            "project",
            ForkDetection::Forge,
            Some("refs/remotes/project/main"),
            "refs/remotes/origin/main",
            &["refs/heads/main"]
        )
    );
}

/// A maintainer's clone: origin is the project, `alice` a contributor's fork of it. The forge
/// says alice forks origin, but alice isn't yours: not a fork. A remote other than origin is
/// yours when the local trunk branch pushes to it or tracks it.
#[tokio::test]
async fn a_forking_remote_makes_a_fork_only_when_its_yours() {
    let r = TestRepo::new();
    published_main(&r);
    r.git(&["remote", "add", "alice", r.root().join("alice.git").to_str().unwrap()]);
    r.git(&["update-ref", "refs/remotes/alice/main", "HEAD"]);
    let opts = || parents(&[("alice", "origin")]);
    assert_eq!(fork(&r, opts()).await, None, "a contributor's fork as a remote");
    assert_eq!(pins(&r, opts()).await, ["refs/heads/main", "refs/remotes/origin/main"]);
    let alice = || async { fork(&r, opts()).await.map(|f| (f.fork, f.original, f.detected_by)) };
    let yours = Some(("alice".to_string(), "origin".to_string(), ForkDetection::Forge));
    r.git(&["config", "branch.main.pushRemote", "alice"]);
    assert_eq!(alice().await, yours, "main pushes to alice");
    r.git(&["config", "--unset", "branch.main.pushRemote"]);
    r.git(&["config", "remote.pushDefault", "alice"]);
    assert_eq!(alice().await, yours, "everything pushes to alice");
    r.git(&["config", "--unset", "remote.pushDefault"]);
    assert_eq!(alice().await, None);
    r.git(&["branch", "-q", "--set-upstream-to", "alice/main", "main"]);
    assert_eq!(alice().await, yours, "main, origin/main's counterpart by name, tracks alice/main");
}

/// In a fork, upstream/main leads the pair: diverged from the local main, its commits run
/// down lane 0 and main's own take lane 1; origin/main (main's upstream) isn't pinned.
#[tokio::test]
async fn in_a_fork_the_original_trunk_leads_lane_0_when_main_has_diverged() {
    let r = TestRepo::new();
    fork_layout(&r, "origin");
    r.switch_new("tmp");
    r.commit("U1");
    r.commit("U2");
    r.git(&["update-ref", "refs/remotes/upstream/main", "tmp"]);
    r.switch("main");
    r.git(&["branch", "-q", "-D", "tmp"]);
    r.commit("L");
    let g = build(&r, BuildOptions::default()).await;
    assert_eq!(g.pinned_refs, ["refs/remotes/upstream/main", "refs/heads/main"]);
    let lanes: Vec<(&str, u16)> = g.rows.iter().map(|x| (x.summary.as_str(), x.lane)).collect();
    assert_eq!(lanes, [("L", 1), ("U2", 0), ("U1", 0), ("base", 0)]);
}

/// The `upstream` convention holds only where the forge can't say otherwise: not for an
/// upstream that is origin's own project (another URL for it), not once the forge knows
/// origin's project isn't a fork, and not at all on a host an account covers.
#[tokio::test]
async fn the_upstream_convention_yields_to_the_forge_and_to_the_same_project() {
    let r = TestRepo::new();
    fork_layout(&r, "origin");
    let by_convention = || async { fork(&r, BuildOptions::default()).await.map(|f| f.detected_by) };
    assert_eq!(by_convention().await, Some(ForkDetection::UpstreamRemote));
    // The same project, spelled two ways.
    r.git(&["remote", "set-url", "origin", "https://git.example.com/group/project.git"]);
    r.git(&["remote", "set-url", "upstream", "git@git.example.com:Group/project"]);
    assert_eq!(by_convention().await, None, "upstream is origin's own project");
    r.git(&["remote", "set-url", "upstream", "https://gitlab.example.com/other/project.git"]);
    assert_eq!(by_convention().await, Some(ForkDetection::UpstreamRemote));
    // The original's host and forge (the notice's "merge request").
    let f = fork(&r, BuildOptions::default()).await.unwrap();
    assert_eq!((f.host.as_deref(), f.host_kind), (Some("gitlab.example.com"), HostKind::GitLab));
    // A local path, the same one: also the same project.
    let path = r.root().join("upstream.git");
    r.git(&["remote", "set-url", "origin", path.to_str().unwrap()]);
    r.git(&["remote", "set-url", "upstream", path.to_str().unwrap()]);
    assert_eq!(by_convention().await, None);
    r.git(&["remote", "set-url", "origin", r.root().join("origin.git").to_str().unwrap()]);
    assert_eq!(by_convention().await, Some(ForkDetection::UpstreamRemote));
    let facts = |f: ForkFacts| BuildOptions { forks: f, ..Default::default() };
    let one = |r: &str| std::iter::once(r.to_string()).collect::<HashSet<_>>();
    let known_root = facts(ForkFacts { roots: one("origin"), ..Default::default() });
    assert_eq!(fork(&r, known_root).await, None, "the forge knows origin's project isn't a fork");
    let covered = facts(ForkFacts { covered: one("origin"), ..Default::default() });
    assert_eq!(fork(&r, covered).await, None, "an account covers origin's host: the forge's data only");
    // A covered upstream alone doesn't stop the convention: origin's host is the one asked.
    let upstream_covered = facts(ForkFacts { covered: one("upstream"), ..Default::default() });
    assert_eq!(fork(&r, upstream_covered).await.map(|f| f.detected_by), Some(ForkDetection::UpstreamRemote));
}

#[tokio::test]
async fn cached_fork_data_makes_the_parent_remote_the_root() {
    let r = TestRepo::new();
    fork_layout(&r, "origin");
    // Reversed naming: upstream's project is a fork of origin's, and yours (main pushes
    // there), so origin/main is T and main, tracking it, its counterpart.
    r.git(&["branch", "-q", "--track", "up", "upstream/main"]);
    r.git(&["config", "branch.main.pushRemote", "upstream"]);
    assert_eq!(pins(&r, parents(&[("upstream", "origin")])).await, ["refs/remotes/origin/main", "refs/heads/main"]);
    // A parent that isn't one of the remotes changes nothing: upstream is the root, and `up`
    // tracks upstream/main.
    assert_eq!(
        pins(&r, parents(&[("upstream", "someone-else")])).await,
        ["refs/remotes/upstream/main", "refs/heads/up"]
    );
}
