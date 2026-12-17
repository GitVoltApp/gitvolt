use super::*;

/// A linked worktree `name`, detached at main's HEAD (the pinned tip), with an uncommitted change.
fn add_worktree_at_main_head(r: &TestRepo, name: &str) -> std::path::PathBuf {
    let p = r.root().join(name);
    r.git(&["worktree", "add", "-q", "--detach", p.to_str().unwrap(), "main"]);
    std::fs::write(p.join("file_2.txt"), "linked worktree change\n").expect("write worktree file");
    p
}

fn wip_name(row: &RowPayload) -> Option<&str> {
    row.wip.as_ref().expect("a WIP row").worktree_name.as_deref()
}

/// The WIP's dashed line runs unbroken from its row down into `head`'s row: a dashed Full
/// segment on one lane through every row between (the layout's continuity check covers the
/// rest).
fn assert_dashed_line(g: &GraphPayload, wip: usize, head: usize) {
    use crate::graph::Half;
    let out = unpacked(&g.rows[wip]);
    let start = out.iter().find(|s| s.half == Half::Bottom).expect("the WIP's outgoing segment");
    assert!(start.dashed);
    let lane = start.to_lane;
    for (r, row) in g.rows.iter().enumerate().take(head).skip(wip + 1) {
        assert!(
            unpacked(row).iter().any(|s| s.half == Half::Full && s.from_lane == lane && s.dashed),
            "row {r}: the WIP's dashed lane {lane} passes through"
        );
    }
    assert!(
        unpacked(&g.rows[head]).iter().any(|s| s.half == Half::Top && s.from_lane == lane && s.dashed),
        "the dashed lane ends in the HEAD commit"
    );
}

#[tokio::test]
async fn current_worktree_wip_is_row_0_when_head_is_not_the_newest_commit() {
    // HEAD (`feature`, F) is older than main's three commits and the stash: its WIP is still
    // row 0, "now", with a dashed line down to F.
    let r = TestRepo::new();
    r.commit("base");
    r.switch_new("feature");
    r.commit("F");
    r.switch("main");
    r.commit("M1");
    r.commit("M2");
    r.stash("newer stash");
    r.commit("M3");
    r.switch("feature");
    r.write("file_1.txt", "dirty\n");
    let g = build(&r, BuildOptions::default()).await;
    let summaries: Vec<&str> = g.rows.iter().map(|x| x.summary.as_str()).collect();
    assert_eq!(summaries, ["// WIP", "M3", "On main: newer stash", "M2", "M1", "F", "base"]);
    assert_eq!(wip_name(&g.rows[0]), None);
    assert_eq!(g.rows[0].parents, [g.rows[5].id.clone()]);
    assert_dashed_line(&g, 0, 5);
}

#[tokio::test]
async fn current_worktree_wip_is_row_0_above_a_newer_remote_tip() {
    // origin/main is ahead of the checked-out main: the WIP is row 0 anyway. The pinned pair
    // is one chain from origin/main's newer O down through main's M, all in lane 0, so the
    // WIP takes lane 1 and runs dashed down beside it into M.
    let r = TestRepo::new();
    r.commit("base");
    r.add_origin();
    r.commit("M");
    r.push("main");
    r.git(&["remote", "set-head", "origin", "main"]);
    r.commit("O");
    r.push("main");
    r.git(&["reset", "-q", "--hard", "HEAD~1"]);
    r.write("file_0.txt", "dirty\n");
    let g = build(&r, BuildOptions::default()).await;
    let summaries: Vec<&str> = g.rows.iter().map(|x| x.summary.as_str()).collect();
    assert_eq!(summaries, ["// WIP", "O", "M", "base"]);
    let lanes: Vec<u16> = g.rows.iter().map(|x| x.lane).collect();
    assert_eq!(lanes, [1, 0, 0, 0], "origin/main's O and main's M on the pinned lane");
    assert_dashed_line(&g, 0, 2);
}

/// The pinned pair's layouts (local main and origin/main), each with a newer `side` branch
/// off `base` that must stay right of both: behind and ahead share lane 0 (the newer tip's
/// first-parent line runs into the older one), diverged takes lanes 0 (local) and 1 (the
/// remote's own commits), equal tips are one lane with both names.
#[tokio::test]
async fn the_pinned_pair_lays_out_at_the_left() {
    async fn lanes_of(make: fn(&TestRepo)) -> (Vec<String>, Vec<(String, u16)>) {
        let r = TestRepo::new();
        let base = r.commit("base");
        r.add_origin();
        r.push("main");
        r.git(&["remote", "set-head", "origin", "main"]);
        make(&r);
        // A branch off base, newer than everything else: it must not take a pinned lane.
        r.git(&["switch", "-q", "-c", "side", &base]);
        r.commit("S");
        r.switch("main");
        let g = build(&r, BuildOptions::default()).await;
        (g.pinned_refs, g.rows.iter().map(|x| (x.summary.clone(), x.lane)).collect())
    }
    let pair = ["refs/heads/main", "refs/remotes/origin/main"];
    let lanes = |v: &[(&str, u16)]| v.iter().map(|&(s, l)| (s.to_string(), l)).collect::<Vec<_>>();

    // Behind: origin/main's O2, O1 above main's M, one line in lane 0.
    let (pins, got) = lanes_of(|r| {
        r.commit("M");
        r.commit("O1");
        r.commit("O2");
        r.push("main");
        r.git(&["reset", "-q", "--hard", "HEAD~2"]);
    })
    .await;
    assert_eq!(pins, pair);
    assert_eq!(got, lanes(&[("S", 1), ("O2", 0), ("O1", 0), ("M", 0), ("base", 0)]), "behind");

    // Ahead: main's unpushed M1, M2 above origin/main's O.
    let (pins, got) = lanes_of(|r| {
        r.commit("O");
        r.push("main");
        r.commit("M1");
        r.commit("M2");
    })
    .await;
    assert_eq!(pins, pair);
    assert_eq!(got, lanes(&[("S", 1), ("M2", 0), ("M1", 0), ("O", 0), ("base", 0)]), "ahead");

    // Diverged: main's M in lane 0, origin/main's O2, O1 in lane 1, base shared in lane 0;
    // the newer S opens lane 2.
    let (pins, got) = lanes_of(|r| {
        r.commit("O1");
        r.commit("O2");
        r.push("main");
        r.git(&["reset", "-q", "--hard", "HEAD~2"]);
        r.commit("M");
    })
    .await;
    assert_eq!(pins, pair);
    assert_eq!(got, lanes(&[("S", 2), ("M", 0), ("O2", 1), ("O1", 1), ("base", 0)]), "diverged");

    // Equal: one lane, one chip carrying both names.
    let (pins, got) = lanes_of(|r| {
        r.commit("M");
        r.push("main");
    })
    .await;
    assert_eq!(pins, pair);
    assert_eq!(got, lanes(&[("S", 1), ("M", 0), ("base", 0)]), "equal");
}

#[tokio::test]
async fn linked_worktree_wip_docks_above_its_head_and_the_opened_worktree_is_row_0() {
    // basic: wt-hotfix's WIP sits directly above `Hotfix: null check`, main's WIP is row 0.
    let r = TestRepo::new();
    fixtures::basic(&r);
    let g = build(&r, BuildOptions::default()).await;
    let hotfix = g.rows.iter().position(|x| x.summary == "Hotfix: null check").unwrap();
    assert_eq!(wip_name(&g.rows[hotfix - 1]), Some("wt-hotfix"));
    assert_eq!(wip_name(&g.rows[0]), None);
    assert_dashed_line(&g, hotfix - 1, hotfix);

    // Opened from the linked worktree, the roles swap: its WIP is row 0, main's docks above
    // main's HEAD (the merge, where it is the topmost WIP on the pinned tip: lane 0).
    let wt = r.root().join("wt-hotfix");
    let repo = gix::ThreadSafeRepository::open(&wt).unwrap();
    let g = build_graph(repo, wt.clone(), cli(), BuildOptions::default()).await.unwrap();
    let summaries: Vec<&str> = g.rows.iter().take(5).map(|x| x.summary.as_str()).collect();
    assert_eq!(
        summaries,
        ["// WIP", "On main: Experiment", "Hotfix: null check", "// WIP", "Merge branch 'feature/login'"]
    );
    assert_eq!(wip_name(&g.rows[0]), Some("wt-hotfix"));
    assert_eq!(wip_name(&g.rows[3]), None);
    assert_eq!(g.rows[3].lane, 0);
    assert_dashed_line(&g, 0, 2);
    assert_eq!(
        g.open_worktree.as_deref(),
        Some(g.rows[0].wip.as_ref().unwrap().worktree_path.as_str()),
        "the open worktree, spelled as its WIP row's"
    );
}

#[tokio::test]
async fn open_worktree_is_reported_clean_or_dirty() {
    let r = TestRepo::new();
    r.commit("base");
    let g = build(&r, BuildOptions::default()).await;
    assert!(g.rows.iter().all(|x| x.kind != NodeKind::Wip), "clean");
    assert_eq!(g.open_worktree.as_deref().map(|p| canonical(Path::new(p))), Some(canonical(r.path())));
    r.write("file_0.txt", "dirty\n");
    let g = build(&r, BuildOptions::default()).await;
    assert_eq!(g.open_worktree.as_deref(), Some(g.rows[0].wip.as_ref().unwrap().worktree_path.as_str()));
}

#[tokio::test]
async fn worktrees_on_one_commit_current_on_top_others_stacked_by_name() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    // Created out of name order: the stack is by name all the same.
    add_worktree_at_main_head(&r, "wt-zeta");
    add_worktree_at_main_head(&r, "wt-alpha");

    let g = build(&r, BuildOptions::default()).await;
    let merge = g.rows.iter().position(|x| x.summary == "Merge branch 'feature/login'").unwrap();
    assert_eq!(wip_name(&g.rows[0]), None, "the open worktree's WIP is row 0");
    assert_eq!([wip_name(&g.rows[merge - 2]), wip_name(&g.rows[merge - 1])], [Some("wt-alpha"), Some("wt-zeta")]);
    assert_eq!(g.rows.iter().filter(|x| x.kind == NodeKind::Wip).count(), 4, "plus wt-hotfix's");

    // The topmost WIP on the pinned tip (row 0) rides lane 0 down to it; the docked ones
    // take their own lanes, which converge on the merge.
    assert_eq!(g.rows[0].lane, 0);
    assert_dashed_line(&g, 0, merge);
    for w in [merge - 2, merge - 1] {
        assert_ne!(g.rows[w].lane, 0);
        assert_dashed_line(&g, w, merge);
    }
}

#[tokio::test]
async fn snapshot_stacked_wip_rows() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    add_worktree_at_main_head(&r, "wt-second");
    insta::assert_snapshot!(build(&r, BuildOptions::default()).await.ascii());
}
