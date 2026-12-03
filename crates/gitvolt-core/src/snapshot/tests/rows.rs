use super::*;

#[tokio::test]
async fn basic_fixture_rows_kinds_and_pinning() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let g = build(&r, BuildOptions::default()).await;

    let kinds: Vec<NodeKind> = g.rows.iter().map(|x| x.kind).collect();
    use NodeKind::*;
    assert_eq!(kinds, vec![Wip, Stash, Wip, Commit, Merge, Commit, Commit, Commit, Commit, Commit]);
    let summaries: Vec<&str> = g.rows.iter().map(|x| x.summary.as_str()).collect();
    assert_eq!(summaries[1], "On main: Experiment");
    assert_eq!(summaries[3], "Hotfix: null check");
    assert_eq!(summaries[4], "Merge branch 'feature/login'");
    assert_eq!(g.pinned_refs, ["refs/heads/main", "refs/remotes/origin/main"]);

    let lane = |s: &str| g.rows.iter().find(|x| x.summary == s).unwrap().lane;
    for s in ["Merge branch 'feature/login'", "Fix typo", "Add readme", "Initial commit"] {
        assert_eq!(lane(s), 0, "{s} is on the pinned trunk");
    }
    for s in ["Login form", "Login validation", "Hotfix: null check", "On main: Experiment"] {
        assert_ne!(lane(s), 0, "{s} is off-trunk");
    }
    assert_eq!(
        g.rows[0].lane, 0,
        "main's WIP row is row 0, on the pinned trunk lane down to its HEAD (the pinned tip)"
    );
    assert!(!g.truncated);
    assert!(g.head.branch.as_deref() == Some("refs/heads/main") && !g.head.unborn);
}

#[tokio::test]
async fn presets_fixture_shape() {
    let r = TestRepo::new();
    fixtures::presets(&r);
    let g = build(&r, BuildOptions::default()).await;
    let count = |k: NodeKind| g.rows.iter().filter(|x| x.kind == k).count();
    assert_eq!(count(NodeKind::Commit) + count(NodeKind::Merge), 25, "{}", g.ascii());
    assert_eq!((count(NodeKind::Stash), count(NodeKind::Wip), count(NodeKind::Merge)), (1, 0, 2), "{}", g.ascii());
    let mut refs: Vec<&str> = g
        .labels
        .iter()
        .flat_map(|l| l.local.iter().map(String::as_str).chain(l.remotes.iter().map(|x| x.full_name.as_str())))
        .collect();
    refs.sort();
    assert_eq!(
        refs,
        [
            "refs/heads/feature/docs",
            "refs/heads/feature/payments",
            "refs/heads/main",
            "refs/heads/mine/dock-panel",
            "refs/heads/mine/fuel-gauge",
            "refs/heads/release/1.2",
            "refs/heads/spike/warp-gates",
            "refs/remotes/origin/dependabot/npm/lodash-4.17.21",
            "refs/remotes/origin/feature/docs",
            "refs/remotes/origin/feature/payments",
            "refs/remotes/origin/main",
            "refs/remotes/origin/release/1.2",
        ]
    );
    assert_eq!(g.pinned_refs, ["refs/heads/main", "refs/remotes/origin/main"]);
    let dock = g.labels.iter().find(|l| l.name == "mine/dock-panel").unwrap();
    assert!(dock.checked_out.as_deref().is_some_and(|p| p.ends_with("wt-dock")), "{:?}", dock.checked_out);
    assert_eq!(r.git(&["config", "user.email"]), "you@example.com");
    let summaries: Vec<&str> = g.rows.iter().map(|x| x.summary.as_str()).collect();
    assert!(summaries.contains(&"Merge branch 'feature/trade-ui'") && summaries.contains(&"Changelog for 1.2"));
}

#[tokio::test]
async fn wip_rows_carry_worktree_and_counts() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let g = build(&r, BuildOptions::default()).await;
    let hotfix = g.rows[2].wip.as_ref().unwrap();
    assert_eq!(hotfix.worktree_name.as_deref(), Some("wt-hotfix"));
    assert_eq!(hotfix.modified, 1);
    assert!(g.rows[2].id.starts_with("wip:"));
    assert_eq!(g.rows[2].parents, vec![g.rows[3].id.clone()]);
    let main = g.rows[0].wip.as_ref().unwrap();
    assert_eq!(main.worktree_name, None);
    assert_eq!(main.modified, 1);
    let out: Vec<_> = g.rows[2]
        .segments
        .iter()
        .map(|&s| crate::graph::Segment::unpack(s))
        .filter(|s| s.half == crate::graph::Half::Bottom)
        .collect();
    assert!(!out.is_empty() && out.iter().all(|s| s.dashed), "WIP outgoing segments are dashed");
}

/// On one commit: a published local branch (with its remote) leads a local-only one, and a
/// branch checked out in another worktree comes last, whatever their names.
#[tokio::test]
async fn a_rows_published_branch_leads_its_local_and_worktree_ones() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    r.git(&["branch", "a-local", "feature/login"]);
    r.git(&["branch", "a-wt", "feature/login"]);
    let p = r.root().join("wt-a");
    r.git(&["worktree", "add", "-q", p.to_str().unwrap(), "a-wt"]);
    let g = build(&r, BuildOptions::default()).await;
    let row = g.labels.iter().find(|l| l.name == "feature/login").unwrap().row;
    let names: Vec<_> = g.labels.iter().filter(|l| l.row == row).map(|l| l.name.as_str()).collect();
    assert_eq!(names, vec!["feature/login", "a-local", "a-wt"]);
}

#[tokio::test]
async fn labels_merge_local_and_remote() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let g = build(&r, BuildOptions::default()).await;
    let label = |name: &str| g.labels.iter().find(|l| l.name == name).unwrap_or_else(|| panic!("no label {name}"));

    let main = label("main");
    assert_eq!(main.row, 4);
    assert!(main.is_head);
    assert_eq!(main.remotes.iter().map(|x| x.full_name.as_str()).collect::<Vec<_>>(), vec!["refs/remotes/origin/main"]);

    let login = label("feature/login");
    assert_eq!(g.rows[login.row as usize].summary, "Login validation");
    assert_eq!(login.remotes.len(), 1);

    let hotfix = label("hotfix");
    assert!(hotfix.remotes.is_empty());
    assert!(hotfix.worktree.as_deref().unwrap().ends_with("wt-hotfix"));

    let tag = label("v1.0");
    assert!(tag.tag);
    assert_eq!(g.rows[tag.row as usize].summary, "Add readme");

    assert!(!g.labels.iter().any(|l| l.name.starts_with("origin/")), "all remotes merged into local labels");
}

#[tokio::test]
async fn unborn_repo_has_empty_graph() {
    let r = TestRepo::new();
    fixtures::unborn(&r);
    let g = build(&r, BuildOptions::default()).await;
    assert!(g.rows.is_empty());
    assert!(g.head.unborn);
    assert!(g.pinned_refs.is_empty());
}

#[tokio::test]
async fn unborn_repo_with_changes_has_a_lone_parentless_wip_row() {
    let r = TestRepo::new();
    fixtures::unborn(&r);
    std::fs::write(r.path().join("first.txt"), "hi\n").unwrap();
    let g = build(&r, BuildOptions::default()).await;
    assert!(g.head.unborn);
    assert_eq!(g.rows.len(), 1, "only the WIP row");
    assert_eq!(g.rows[0].kind, NodeKind::Wip);
    assert!(g.rows[0].parents.is_empty());
    assert_eq!(g.rows[0].wip.as_ref().unwrap().added + g.rows[0].wip.as_ref().unwrap().modified, 1);
}

#[tokio::test]
async fn missing_worktree_directory_is_skipped() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    std::fs::remove_dir_all(r.root().join("wt-hotfix")).unwrap();
    let g = build(&r, BuildOptions::default()).await;
    assert_eq!(g.rows.iter().filter(|x| x.kind == NodeKind::Wip).count(), 1);
}

#[tokio::test]
async fn detached_head_gets_a_head_label() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    r.git(&["switch", "-q", "--detach", "HEAD~1"]);
    let g = build(&r, BuildOptions::default()).await;
    // Beside wt-hotfix, HEAD's chip is the main worktree's, named by its folder.
    let head = g.labels.iter().find(|l| l.is_head).unwrap();
    let main = g.worktrees.iter().find(|w| w.is_main).unwrap();
    assert_eq!(
        (head.local.as_deref(), head.name.as_str()),
        (None, std::path::Path::new(&main.path).file_name().unwrap().to_str().unwrap())
    );
    assert_eq!(head.checked_out.as_deref(), Some(main.path.as_str()));
    assert_eq!(g.rows[head.row as usize].summary, "Fix typo");
    assert!(!g.labels.iter().any(|l| l.name == "HEAD"), "no plain HEAD chip as well");
    // Alone, it's plain HEAD.
    r.git(&["worktree", "remove", "--force", "wt-hotfix"]);
    let g = build(&r, BuildOptions::default()).await;
    let head = g.labels.iter().find(|l| l.is_head).unwrap();
    assert_eq!((head.name.as_str(), head.checked_out.as_deref()), ("HEAD", None));
}

#[tokio::test]
async fn a_detached_linked_worktree_gets_a_chip_at_its_head() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let wt = r.root().join("wt-hotfix");
    r.git(&["-C", wt.to_str().unwrap(), "switch", "-q", "--detach", "HEAD~1"]);
    let g = build(&r, BuildOptions::default()).await;
    let chip = g.labels.iter().find(|l| l.name == "wt-hotfix").unwrap();
    assert_eq!((chip.local.as_deref(), chip.is_head, chip.tag), (None, false, false));
    let path = g.worktrees.iter().find(|w| !w.is_main).unwrap().path.clone();
    assert_eq!((chip.worktree.as_deref(), chip.checked_out.as_deref()), (Some(path.as_str()), Some(path.as_str())));
    assert_eq!(g.rows[chip.row as usize].summary, "Merge branch 'feature/login'");
}

#[tokio::test]
async fn wide_fixture_holds_one_lane_per_branch() {
    let r = TestRepo::new();
    fixtures::wide(&r);
    let g = build(&r, BuildOptions::default()).await;
    assert_eq!(g.rows.len(), fixtures::WIDE_BRANCHES + 1);
    assert_eq!(g.pinned_refs, ["refs/heads/main"], "no remote: the local main");
    assert_eq!(usize::from(g.max_lanes), fixtures::WIDE_BRANCHES + 1, "the trunk keeps lane 0");
}

/// The dev merge is newer than the branches forked under it, so it locks its parents in
/// its own lanes and the later forks curve in from the left (the column rule).
#[tokio::test]
async fn merge_lock_fixture_keeps_the_trunk_lane() {
    let r = TestRepo::new();
    fixtures::merge_lock(&r);
    let g = build(&r, BuildOptions::default()).await;
    let summaries: Vec<&str> = g.rows.iter().map(|x| x.summary.as_str()).collect();
    assert_eq!(
        summaries,
        [
            "// WIP",
            "Spike: streaming",
            "Merge branch 'feature/parser' into dev",
            "Spike: tokens",
            "Parser",
            "Retry policy",
            "Config loader",
            "Initial commit"
        ]
    );
    let lanes: Vec<u16> = g.rows.iter().map(|x| x.lane).collect();
    assert_eq!(lanes, [0, 1, 2, 1, 3, 1, 2, 0]);
    let from_left = |row: usize| {
        unpacked(&g.rows[row]).iter().any(|s| s.half == crate::graph::Half::Top && s.from_lane < s.to_lane)
    };
    assert!(from_left(4), "Spike: tokens' lane curves right into Parser");
    assert!(from_left(6), "Retry policy's lane curves right into Config loader");
    assert_eq!(g.max_lanes, 4);
}

/// A window cut above the pinned trunk's tip still reserves lane 0 for it, so every row it
/// shows sits where the whole history puts it (the window is the whole's prefix).
#[tokio::test]
async fn a_window_cut_above_the_trunk_tip_keeps_lane_zero_for_it() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let whole = build(&r, BuildOptions::default()).await;
    let cut = build(&r, BuildOptions { limit: 2, ..Default::default() }).await;
    assert!(cut.truncated && cut.pinned_refs.is_empty(), "the pinned tip is below the cut");
    let lane_in_whole = |id: &str| whole.rows.iter().find(|x| x.id == id).unwrap().lane;
    for row in cut.rows.iter().filter(|x| x.kind != NodeKind::Wip) {
        assert_ne!(row.lane, 0, "{} stays off the trunk's lane", row.summary);
        assert_eq!(row.lane, lane_in_whole(&row.id), "{} is where the whole history puts it", row.summary);
    }
}

#[tokio::test]
async fn limit_truncates() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let g = build(&r, BuildOptions { limit: 3, ..Default::default() }).await;
    assert!(g.truncated);
    assert_eq!(g.rows.iter().filter(|x| x.kind != NodeKind::Wip).count(), 3);
}

/// A rebase streamed commit by commit: each replayed commit lands on top and moves the detached
/// HEAD, the branch moves at the end. At every step, the graph and find texts built over the
/// walk cache's decoded commits are the ones a cold build makes, under every pin and view (the
/// `presets` fixture has a stash, a linked worktree and remotes), in a full and a cut window.
#[tokio::test]
async fn a_walk_over_the_commit_store_builds_what_a_cold_walk_does_at_every_rebase_step() {
    let r = TestRepo::new();
    fixtures::presets(&r);
    let repo = gix::ThreadSafeRepository::open(r.path()).unwrap();
    let wip = Arc::new(WipCache::default());
    // Each pin without a view, and each view under the default pin.
    let release = Some("refs/heads/release/1.2".to_string());
    let shapes = [
        (None, false, None),
        (None, true, None),
        (release, false, None),
        (None, false, Some(mine_view())),
        (None, false, Some(all_collapsed_view())),
        (None, false, Some(fold_view())),
    ];
    let limits = [DEFAULT_COMMIT_LIMIT, 10];
    let warm: Vec<Arc<Mutex<Option<WalkCache>>>> = limits.iter().map(|_| Arc::default()).collect();
    let check = async |step: &str| {
        for (limit, cache) in limits.iter().zip(&warm) {
            for (pinned_ref, no_pin, view) in &shapes {
                let opts = |walk_cache| BuildOptions {
                    limit: *limit,
                    pinned_ref: pinned_ref.clone(),
                    no_pin: *no_pin,
                    view: view.clone(),
                    wip_cache: Some(wip.clone()),
                    walk_cache,
                    ..Default::default()
                };
                let (g, texts) =
                    build_graph_with_text(repo.clone(), r.path().to_path_buf(), cli(), opts(Some(cache.clone())))
                        .await
                        .unwrap();
                let (cold, cold_texts) =
                    build_graph_with_text(repo.clone(), r.path().to_path_buf(), cli(), opts(None)).await.unwrap();
                let what = format!("{step}, limit {limit}, pin {pinned_ref:?}/{no_pin}, view {}", view.is_some());
                assert_eq!(serde_json::to_value(&g).unwrap(), serde_json::to_value(&cold).unwrap(), "{what}");
                assert_eq!(texts, cold_texts, "{what}");
            }
        }
    };
    check("before").await;
    let replayed: Vec<String> =
        r.git(&["rev-list", "--reverse", "main..feature/payments"]).lines().map(String::from).collect();
    r.git(&["switch", "-q", "--detach", "release/1.2"]);
    check("detached").await;
    for (i, c) in replayed.iter().enumerate() {
        r.git(&["cherry-pick", "--allow-empty", c]);
        check(&format!("step {i}")).await;
    }
    r.git(&["switch", "-q", "-C", "feature/payments"]);
    check("branch moved").await;
    assert!(walks(&warm[0]) > replayed.len(), "each step walked anew");
    assert!(
        stored_commits(&warm[1]) <= 2 * limits[1],
        "{} stored for a window of {}",
        stored_commits(&warm[1]),
        limits[1]
    );
}

/// The store holds what the last walk loaded (its window and frontier), not every commit
/// ever walked: memory stays bounded however far HEAD moves.
#[tokio::test]
async fn the_commit_store_keeps_one_window_and_its_frontier() {
    let r = TestRepo::new();
    fixtures::long_history(&r);
    let cache: Arc<Mutex<Option<WalkCache>>> = Arc::default();
    let opts = || BuildOptions {
        limit: 10,
        walk_cache: Some(cache.clone()),
        wip_cache: Some(Arc::new(WipCache::default())),
        ..Default::default()
    };
    for i in 0..25 {
        r.commit(&format!("Step {i}"));
        let g = build(&r, opts()).await;
        assert_eq!(g.rows.iter().filter(|x| x.kind == NodeKind::Commit).count(), 10);
        // A straight line: the window, and the next commit below it.
        assert_eq!(stored_commits(&cache), 11, "step {i}");
    }
}

#[tokio::test]
async fn snapshot_basic_fixture() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    insta::assert_snapshot!(build(&r, BuildOptions::default()).await.ascii());
}

#[tokio::test]
async fn rows_carry_committer_time_distinct_from_author_time() {
    let r = TestRepo::new();
    r.commit("Initial commit");
    r.commit("Amended later");
    // TestRepo's clock advances 60 s per git call, and an amend keeps the original author
    // date while stamping a fresh committer date: the two must now differ, and the row must
    // carry both.
    r.git(&["commit", "-q", "--amend", "--no-edit"]);
    let author = r.git(&["log", "-1", "--format=%at"]).parse::<i64>().unwrap();
    let committer = r.git(&["log", "-1", "--format=%ct"]).parse::<i64>().unwrap();
    assert!(committer > author, "precondition: amend must leave committer date after author date");

    let g = build(&r, BuildOptions::default()).await;
    let row = g.rows.iter().find(|x| x.summary == "Amended later").unwrap();
    assert_eq!(row.author_time, author);
    assert_eq!(row.committer_time, committer);
    assert_ne!(row.committer_time, row.author_time);
}

#[tokio::test]
async fn wip_rows_have_zero_committer_time() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let g = build(&r, BuildOptions::default()).await;
    let wips: Vec<_> = g.rows.iter().filter(|x| x.kind == NodeKind::Wip).collect();
    assert!(!wips.is_empty());
    assert!(wips.iter().all(|w| w.committer_time == 0 && w.author_time == 0));
}

#[tokio::test]
async fn remote_only_labels_drop_the_remote_name_and_merge_across_remotes() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let fix_typo = r.git(&["rev-parse", "main~1"]);
    // A remote-only branch on origin, and the same branch name on a second remote at the
    // same commit: they merge into ONE label (one icon per remote), showing only the branch
    // part.
    r.git(&["remote", "add", "upstream", r.root().join("origin.git").to_str().unwrap()]);
    r.git(&["update-ref", "refs/remotes/origin/p/janderson/foo", &fix_typo]);
    r.git(&["update-ref", "refs/remotes/upstream/p/janderson/foo", &fix_typo]);
    // The same name on a remote at a DIFFERENT commit stays its own label.
    let readme = r.git(&["rev-parse", "v1.0^{commit}"]);
    r.git(&["update-ref", "refs/remotes/upstream/elsewhere", &readme]);
    r.git(&["update-ref", "refs/remotes/origin/elsewhere", &fix_typo]);
    let g = build(&r, BuildOptions::default()).await;

    let foo: Vec<&RefLabel> = g.labels.iter().filter(|l| l.name == "p/janderson/foo").collect();
    assert_eq!(foo.len(), 1, "one label for the branch name on both remotes: {:?}", g.labels);
    let foo = foo[0];
    let full: Vec<&str> = foo.remotes.iter().map(|x| x.full_name.as_str()).collect();
    assert_eq!(full, vec!["refs/remotes/origin/p/janderson/foo", "refs/remotes/upstream/p/janderson/foo"]);
    assert_eq!(foo.remotes.iter().map(|x| x.remote.as_str()).collect::<Vec<_>>(), vec!["origin", "upstream"]);
    assert!(foo.local.is_none() && !foo.tag && !foo.is_head);
    assert_eq!(g.rows[foo.row as usize].summary, "Fix typo");

    let elsewhere: Vec<&RefLabel> = g.labels.iter().filter(|l| l.name == "elsewhere").collect();
    assert_eq!(elsewhere.len(), 2, "different commits keep separate labels");
    assert!(elsewhere.iter().all(|l| l.remotes.len() == 1));
    assert!(!g.labels.iter().any(|l| l.name.starts_with("origin/") || l.name.starts_with("upstream/")));
}

#[tokio::test]
async fn local_label_merges_every_same_named_remote_at_its_commit() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let main = r.git(&["rev-parse", "main"]);
    r.git(&["remote", "add", "upstream", r.root().join("origin.git").to_str().unwrap()]);
    r.git(&["update-ref", "refs/remotes/upstream/main", &main]);
    let g = build(&r, BuildOptions::default()).await;
    let mains: Vec<&RefLabel> = g.labels.iter().filter(|l| l.name == "main").collect();
    assert_eq!(mains.len(), 1, "{:?}", g.labels);
    let m = mains[0];
    assert_eq!(m.local.as_deref(), Some("refs/heads/main"));
    assert!(m.is_head, "HEAD stays on the local label");
    assert_eq!(
        m.remotes.iter().map(|x| x.full_name.as_str()).collect::<Vec<_>>(),
        vec!["refs/remotes/origin/main", "refs/remotes/upstream/main"]
    );
    assert!(g.labels.iter().any(|l| l.tag && l.name == "v1.0"), "tags stay separate labels");
}

#[tokio::test]
async fn local_label_takes_only_the_remotes_at_its_commit() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    // main == origin/main at the merge; upstream/main lags one commit behind, at "Fix typo".
    let fix_typo = r.git(&["rev-parse", "main~1"]);
    r.git(&["remote", "add", "upstream", r.root().join("origin.git").to_str().unwrap()]);
    r.git(&["update-ref", "refs/remotes/upstream/main", &fix_typo]);
    let g = build(&r, BuildOptions::default()).await;
    let mains: Vec<&RefLabel> = g.labels.iter().filter(|l| l.name == "main").collect();
    assert_eq!(mains.len(), 2, "{:?}", g.labels);
    let local = mains.iter().find(|l| l.local.is_some()).unwrap();
    assert_eq!(
        local.remotes.iter().map(|x| x.full_name.as_str()).collect::<Vec<_>>(),
        vec!["refs/remotes/origin/main"]
    );
    assert_eq!(g.rows[local.row as usize].summary, "Merge branch 'feature/login'");
    let lagging = mains.iter().find(|l| l.local.is_none()).unwrap();
    assert_eq!(
        lagging.remotes.iter().map(|x| x.full_name.as_str()).collect::<Vec<_>>(),
        vec!["refs/remotes/upstream/main"]
    );
    assert_eq!(g.rows[lagging.row as usize].summary, "Fix typo");
}

#[tokio::test]
async fn rows_carry_message_refs_and_wip_rows_have_none() {
    let r = TestRepo::new();
    fixtures::details(&r);
    let g = build(&r, BuildOptions::default()).await;
    let row = |s: &str| g.rows.iter().find(|x| x.summary == s).unwrap_or_else(|| panic!("no row {s}"));
    // The refs sit in the body (DETAILS_MESSAGE); the URL in it contributes nothing.
    assert_eq!(row("Rename guide and update assets").mr_refs, vec!["!42", "group/sub/project!7", "#12"]);
    assert!(row("Initial commit").mr_refs.is_empty());
    let wips: Vec<_> = g.rows.iter().filter(|x| x.kind == NodeKind::Wip).collect();
    assert!(!wips.is_empty(), "the details fixture has a dirty worktree");
    assert!(wips.iter().all(|w| w.mr_refs.is_empty()));
}

#[tokio::test]
async fn message_refs_come_from_the_summary_too() {
    let r = TestRepo::new();
    r.commit("Fix login (#7)\n\nSee !8 and #7");
    let g = build(&r, BuildOptions::default()).await;
    assert_eq!(g.rows[0].mr_refs, vec!["#7", "!8"]);
}

#[tokio::test]
async fn message_refs_include_lines_after_the_summary_without_a_blank_line() {
    // No blank line: the ref lines are neither `summary` nor `body`, but the details panel
    // (`read_commit_message`) shows them, so the menu's refs must include them too.
    let r = TestRepo::new();
    r.commit("Fix login\nCloses #12");
    r.commit("Fix\nSee merge request group/project!1187");
    let g = build(&r, BuildOptions::default()).await;
    let row = |s: &str| g.rows.iter().find(|x| x.summary == s).unwrap_or_else(|| panic!("no row {s}"));
    assert_eq!(row("Fix login").mr_refs, vec!["#12"]);
    assert_eq!(row("Fix").mr_refs, vec!["group/project!1187"]);
}

/// Every worktree's state, keyed as its WIP row spells it.
#[tokio::test]
async fn the_graph_carries_each_worktrees_in_progress_state() {
    let r = TestRepo::new();
    r.write("c.txt", "base\n");
    r.git(&["add", "c.txt"]);
    r.git(&["commit", "-q", "-m", "base"]);
    r.switch_new("feature");
    r.write("c.txt", "feature\n");
    r.git(&["commit", "-q", "-am", "feature"]);
    r.switch("main");
    r.write("c.txt", "main\n");
    r.git(&["commit", "-q", "-am", "main"]);
    assert!(r.try_git(&["merge", "--no-edit", "feature"]).is_err());
    let g = build(&r, BuildOptions::default()).await;
    assert_eq!(g.in_progress.len(), 1, "{:?}", g.in_progress);
    let (path, state) = g.in_progress.iter().next().unwrap();
    assert_eq!(Some(path.as_str()), g.open_worktree.as_deref());
    assert!(matches!(state, crate::in_progress::InProgress::Merge { conflicted: 1, .. }));
    // Resolved and staged as HEAD's content: the worktree is clean, but still mid-merge, so
    // its WIP row (and the commit panel's Commit and Abort) stays.
    r.git(&["checkout", "--ours", "c.txt"]);
    r.git(&["add", "c.txt"]);
    assert_eq!(r.git(&["status", "--porcelain"]), "");
    let g = build(&r, BuildOptions::default()).await;
    assert!(g.rows.iter().any(|row| row.wip.is_some()), "the clean, mid-merge worktree keeps its WIP row");
    r.git(&["merge", "--abort"]);
    let g = build(&r, BuildOptions::default()).await;
    assert!(!g.rows.iter().any(|row| row.wip.is_some()));
}
