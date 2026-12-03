use crate::layout::{Half, Segment};
use crate::presets::{Matcher, PresetAction, Rule};
use crate::testkit::{commit, id, local, remote, request, worktree};
use crate::view::ViewSpec;
use crate::{
    CommitMeta, GraphPayload, GraphRequest, Oid, RefIn, RevealPayload, RevealTag, RowPayload, build, build_reveal,
};
use std::collections::HashMap;

fn c(n: u8, parents: &[u8], time: i64) -> CommitMeta {
    commit(n, parents, time, "ada@example.com", &format!("c{n}"))
}

fn collapse_x() -> ViewSpec {
    ViewSpec {
        rules: vec![Rule { action: PresetAction::Collapse, matcher: Matcher::NameMatches { patterns: "x".into() } }],
        otherwise: PresetAction::Show,
        ..ViewSpec::default()
    }
}

fn folding() -> ViewSpec {
    ViewSpec { otherwise: PresetAction::Show, fold_merged: true, ..ViewSpec::default() }
}

fn with(mut req: GraphRequest, spec: ViewSpec) -> GraphRequest {
    req.input.view = Some(spec);
    req
}

/// `base`, with `more` added or replacing the commit of the same id.
fn amended(mut base: Vec<CommitMeta>, more: Vec<CommitMeta>) -> Vec<CommitMeta> {
    for m in more {
        base.retain(|x| x.id != m.id);
        base.push(m);
    }
    base
}

/// main: 1 ← 2 ← 3 at `main_time`; x from 2: 10..=15 (1000..=1500); `more`; x collapsed.
fn run(main_time: i64, more: Vec<CommitMeta>) -> (GraphRequest, HashMap<Oid, CommitMeta>) {
    let mut cs = vec![c(1, &[], 100), c(2, &[1], 200), c(3, &[2], main_time)];
    cs.extend((10..=15).map(|n| c(n, &[if n == 10 { 2 } else { n - 1 }], i64::from(n) * 100)));
    let (req, commits) =
        request([local("main", 3), local("x", 15)], [worktree("/demo/x", 3, "main", true)], amended(cs, more), 100);
    (with(req, collapse_x()), commits)
}

fn ids(p: &RevealPayload) -> Vec<String> {
    p.rows.iter().map(|r| r.id.clone()).collect()
}

fn shas(ns: &[u8]) -> Vec<String> {
    ns.iter().map(|&n| id(n).to_string()).collect()
}

fn lanes(p: &RevealPayload) -> Vec<u16> {
    p.rows.iter().map(|r| r.lane).collect()
}

fn segments(p: &RevealPayload, row: usize) -> Vec<Segment> {
    p.rows[row].segments.iter().map(|&s| Segment::unpack(s)).collect()
}

fn graph_row<'a>(g: &'a GraphPayload, row_id: &str) -> &'a RowPayload {
    g.rows.iter().find(|r| r.id == row_id).unwrap()
}

#[test]
fn the_panel_above_lines_up_with_the_dotted_lane() {
    let (req, commits) = run(2000, vec![]);
    let g = build(&req, &commits).unwrap();
    let dots = graph_row(&g, &format!("collapsed:x@{}", id(15)));
    let l = dots.lane;
    assert_eq!(l, 1);
    let key = format!("branch:x@{}", id(15));
    let p = build_reveal(&req, &commits, &key, false).unwrap();
    assert_eq!(
        (p.key.clone(), p.branch.as_str(), p.count, p.entry_lane, p.tags.clone()),
        (key.clone(), "x", 4, l, vec![])
    );
    assert_eq!(build_reveal(&req, &commits, "branch:x", false), Some(p.clone()), "the branch's own key: its first run");
    assert_eq!(ids(&p), shas(&[14, 13, 12, 11]));
    assert_eq!(lanes(&p), [l; 4]);
    assert!(
        (0..4).flat_map(|r| segments(&p, r)).all(|s| s.from_lane >= l && s.to_lane >= l),
        "nothing left of the run's lane"
    );
    assert!(segments(&p, 0).iter().all(|s| s.half != Half::Top), "nothing enters from above");
    assert!(
        segments(&p, 3).iter().any(|s| s.half == Half::Bottom && s.to_lane == l && !s.dotted),
        "it runs off the bottom into the ⋮ row"
    );
    assert_eq!(p.rows[0].color, dots.color);
}

#[test]
fn the_panel_below_ends_with_the_oldest_and_its_parent() {
    let (req, commits) = run(2000, vec![]);
    let g = build(&req, &commits).unwrap();
    let p = build_reveal(&req, &commits, "branch:x", true).unwrap();
    assert_eq!(ids(&p), shas(&[14, 13, 12, 11, 10, 2]));
    assert_eq!(p.tags, [RevealTag { row: 5, text: "parent".into() }]);
    assert_eq!(p.count, 4, "the hidden commits only");
    let parent_lane = graph_row(&g, &id(2).to_string()).lane;
    assert_eq!(lanes(&p), [1, 1, 1, 1, 1, parent_lane]);
    assert!(
        segments(&p, 0).iter().any(|s| s.half == Half::Top && s.from_lane == 1),
        "the run's lane enters at the top"
    );
    // main runs past the ⋮ row in the graph, so its lane runs from the top to the parent.
    for r in 0..5 {
        assert!(segments(&p, r).iter().any(|s| s.half == Half::Full && s.from_lane == parent_lane), "row {r}");
    }
    let into_parent: Vec<u16> = segments(&p, 5).iter().filter(|s| s.half == Half::Top).map(|s| s.from_lane).collect();
    assert_eq!(into_parent, [0, 1]);
    // main's tip under the ⋮ row: no line in its lane above the parent.
    let (req, commits) = run(1250, vec![]);
    let p = build_reveal(&req, &commits, "branch:x", true).unwrap();
    assert_eq!(lanes(&p), [1, 1, 1, 1, 1, 0]);
    assert!((0..5).flat_map(|r| segments(&p, r)).all(|s| s.from_lane == 1 && s.to_lane == 1));
}

#[test]
fn a_branch_merged_into_the_run_gets_its_own_lane_right_of_it() {
    // y (20, 21) from x's 11, merged into x at 14; its ref deleted.
    let (req, commits) = run(2000, vec![c(20, &[11], 1150), c(21, &[20], 1160), c(14, &[13, 21], 1400)]);
    let p = build_reveal(&req, &commits, "branch:x", false).unwrap();
    assert_eq!(ids(&p), shas(&[14, 13, 12, 21, 20, 11]));
    assert_eq!(lanes(&p), [1, 1, 1, 2, 2, 1]);
    assert!(
        segments(&p, 0).iter().any(|s| s.half == Half::Bottom && s.to_lane == 2),
        "the merge line opens right of the run"
    );
    let p = build_reveal(&req, &commits, "branch:x", true).unwrap();
    assert_eq!(lanes(&p), [1, 1, 1, 2, 2, 1, 1, 0]);
}

#[test]
fn a_stale_key_reveals_nothing() {
    let (req, commits) = run(2000, vec![]);
    for key in [
        "branch:nope",
        "branch:main",
        "fold:nope",
        &format!("fold:{}", id(3)),
        &format!("branch:x@{}", id(14)),
        "x",
        "",
    ] {
        assert_eq!(build_reveal(&req, &commits, key, false), None, "{key}");
    }
    let mut plain = req.clone();
    plain.input.view = None;
    assert_eq!(build_reveal(&plain, &commits, "branch:x", false), None, "no view");
    let mut expanded = req;
    expanded.input.view = Some(ViewSpec { expanded: vec!["branch:x".into()], ..collapse_x() });
    assert_eq!(build_reveal(&expanded, &commits, "branch:x", false), None, "expanded: no run left");
}

#[test]
fn each_run_of_a_diverged_branch_reveals_its_own_commits() {
    // x's shared commits 10..=15 from main's 2, then local x 20..=25 and origin/x 30..=35.
    let mut cs = vec![c(1, &[], 100), c(2, &[1], 200), c(3, &[2], 300)];
    for (first, from) in [(10, 2), (20, 15), (30, 15)] {
        cs.extend((first..first + 6).map(|n| c(n, &[if n == first { from } else { n - 1 }], i64::from(n) * 100)));
    }
    let (req, commits) = request(
        [local("main", 3), local("x", 25), remote("origin", "x", 35)],
        [worktree("/demo/x", 3, "main", true)],
        cs,
        100,
    );
    let req = with(req, collapse_x());
    for (newest, middle) in [(35, [34, 33, 32, 31]), (25, [24, 23, 22, 21]), (15, [14, 13, 12, 11])] {
        let key = format!("branch:x@{}", id(newest));
        let p = build_reveal(&req, &commits, &key, false).unwrap();
        assert_eq!((p.key.as_str(), p.count), (key.as_str(), 4));
        assert_eq!(ids(&p), shas(&middle));
    }
}

/// main: 1 ← 2 ← 3 ← M(30, merging x's 12) ← 31; x: 10 (from 2), 11, 12, between main's
/// commits; `more`, `refs`; merged branches folded.
fn folded(more: Vec<CommitMeta>, refs: Vec<RefIn>, limit: usize) -> (GraphRequest, HashMap<Oid, CommitMeta>) {
    let mut cs =
        vec![c(1, &[], 100), c(2, &[1], 200), c(10, &[2], 250), c(3, &[2], 300), c(11, &[10], 350), c(12, &[11], 400)];
    cs.push(commit(30, &[3, 12], 3000, "ada@example.com", "Merge branch 'x'"));
    cs.push(c(31, &[30], 3100));
    let (req, commits) = request(
        [local("main", 31)].into_iter().chain(refs),
        [worktree("/demo/x", 31, "main", true)],
        amended(cs, more),
        limit,
    );
    (with(req, folding()), commits)
}

fn fold_key() -> String {
    format!("fold:{}", id(30))
}

#[test]
fn a_fold_panel_draws_trunk_and_branch_side_by_side() {
    let (req, commits) = folded(vec![], vec![], 100);
    let g = build(&req, &commits).unwrap();
    assert_eq!(graph_row(&g, &id(30).to_string()).lane, 0);
    // `below` doesn't matter: a fold's panel is always below.
    for below in [true, false] {
        let p = build_reveal(&req, &commits, &fold_key(), below).unwrap();
        assert_eq!((p.key.clone(), p.branch.as_str(), p.count, p.entry_lane, p.max_lanes), (fold_key(), "x", 3, 1, 2));
        assert_eq!(ids(&p), shas(&[12, 11, 3, 10, 2]));
        assert_eq!(lanes(&p), [1, 1, 0, 1, 0]);
        let first: Vec<(u16, Half)> = segments(&p, 0).iter().map(|s| (s.from_lane, s.half)).collect();
        assert_eq!(first, [(0, Half::Full), (1, Half::Top), (1, Half::Bottom)], "both lanes come in from the top");
        let fork: Vec<(u16, Half)> = segments(&p, 4).iter().map(|s| (s.from_lane, s.half)).collect();
        assert_eq!(fork, [(0, Half::Top), (1, Half::Top), (0, Half::Bottom)], "the branch curves into its fork point");
    }
}

#[test]
fn trunk_rows_are_tagged_and_the_fork_point_is_last() {
    let (req, commits) = folded(vec![], vec![], 100);
    let p = build_reveal(&req, &commits, &fold_key(), true).unwrap();
    assert_eq!(p.tags, [RevealTag { row: 2, text: "main".into() }, RevealTag { row: 4, text: "main".into() }]);
    assert_eq!(p.rows.last().unwrap().id, id(2).to_string(), "c1, under the fork point, isn't part of it");
    // The fork point outside the window: down to the branch's oldest loaded commit.
    let (req, commits) = folded(vec![], vec![], 6);
    let p = build_reveal(&req, &commits, &fold_key(), true).unwrap();
    assert_eq!(ids(&p), shas(&[12, 11, 3, 10]));
    assert_eq!(p.tags, [RevealTag { row: 2, text: "main".into() }]);
}

#[test]
fn branches_merged_into_the_merged_branch_take_further_lanes() {
    // y (20, 21) from x's 10, merged into x at 12.
    let (req, commits) = folded(vec![c(20, &[10], 260), c(21, &[20], 270), c(12, &[11, 21], 400)], vec![], 100);
    let p = build_reveal(&req, &commits, &fold_key(), true).unwrap();
    assert_eq!(p.count, 5);
    assert_eq!(ids(&p), shas(&[12, 11, 3, 21, 20, 10, 2]));
    assert_eq!(lanes(&p), [1, 1, 0, 2, 2, 1, 0]);
    assert_eq!(p.max_lanes, 3);
}

#[test]
fn the_branch_lane_is_the_fold_tails() {
    // z, shown, forks from 2 and is newer than the merge: its line runs past it in lane 1, so
    // the tail is in lane 2, and the panel's branch lane with it.
    let (req, commits) = folded(vec![c(40, &[2], 3050)], vec![local("z", 40)], 100);
    let g = build(&req, &commits).unwrap();
    assert_eq!(graph_row(&g, &id(40).to_string()).lane, 1);
    assert_eq!(graph_row(&g, &id(30).to_string()).fold.as_ref().unwrap().tail_lane, Some(2));
    let p = build_reveal(&req, &commits, &fold_key(), true).unwrap();
    assert_eq!(p.entry_lane, 2);
    assert_eq!(lanes(&p), [2, 2, 0, 2, 0]);
    assert!(
        (0..p.rows.len()).flat_map(|r| segments(&p, r)).all(|s| s.from_lane != 1 && s.to_lane != 1),
        "the graph's lane 1 stays clear"
    );
}

/// Random histories (branches forked anywhere, merged into main and each other, stashes, window
/// cuts) under random presets: every ⋮ row and folded merge reveals a panel on its lanes.
#[test]
fn random_histories_reveal_every_run_and_fold() {
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut rnd = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    let names = ["main", "a", "b", "c", "d"];
    let (mut runs, mut folds) = (0, 0);
    for _ in 0..60 {
        let mut cs = vec![c(1, &[], 100)];
        let mut tips: Vec<Option<u8>> = vec![Some(1), None, None, None, None];
        let mut remotes: Vec<Option<u8>> = vec![None; names.len()];
        let mut stashes = vec![];
        let mut plain = vec![1u8];
        for n in 2..=80u8 {
            let b = rnd(names.len());
            // A branch's remote one: left behind, then maybe moving on by itself (diverged).
            if b > 0 && rnd(6) == 0 {
                remotes[b] = tips[b];
            }
            let on_remote = b > 0 && remotes[b].is_some() && rnd(2) == 0;
            let base = if on_remote { remotes[b].unwrap() } else { tips[b].unwrap_or_else(|| plain[rnd(plain.len())]) };
            let mut parents = vec![base];
            if rnd(5) == 0
                && let Some(other) = tips[rnd(names.len())].filter(|&t| t != base)
            {
                parents.push(other);
            }
            if rnd(15) == 0 {
                stashes.push(n);
                cs.push(c(n, &[base], i64::from(n) * 100));
                continue;
            }
            cs.push(c(n, &parents, i64::from(n) * 100));
            plain.push(n);
            if on_remote {
                remotes[b] = Some(n);
                continue;
            }
            tips[b] = Some(n);
            if b > 0 && rnd(6) == 0 {
                tips[b] = None;
            }
        }
        let mut refs: Vec<_> = names.iter().zip(&tips).filter_map(|(name, t)| Some(local(name, (*t)?))).collect();
        refs.extend(names.iter().zip(&remotes).filter_map(|(name, t)| Some(remote("origin", name, (*t)?))));
        let (mut req, store) =
            request(refs, [worktree("/demo/x", tips[0].unwrap(), "main", true)], cs, [20, 50, 100][rnd(3)]);
        req.input.refs.stashes = stashes
            .iter()
            .enumerate()
            .map(|(i, &n)| crate::StashIn {
                index: i,
                id: id(n),
                message: "On x: wip".into(),
                time: i64::from(n) * 100,
            })
            .collect();
        for _ in 0..3 {
            let actions = [PresetAction::Show, PresetAction::Collapse];
            let rules = names[1..]
                .iter()
                .map(|n| Rule { action: actions[rnd(2)], matcher: Matcher::NameMatches { patterns: (*n).into() } })
                .collect();
            let spec =
                ViewSpec { rules, otherwise: PresetAction::Collapse, fold_merged: rnd(2) == 0, ..ViewSpec::default() };
            let req = with(req.clone(), spec);
            let g = build(&req, &store).unwrap();
            for dots in g.rows.iter().filter_map(|r| Some((r, r.collapsed.as_ref()?))) {
                let (row, collapsed) = dots;
                for below in [false, true] {
                    let p = build_reveal(&req, &store, &collapsed.key, below)
                        .unwrap_or_else(|| panic!("{} below {below}", collapsed.key));
                    assert_eq!((p.entry_lane, p.count), (row.lane, collapsed.count));
                    if below {
                        assert!(p.rows.len() > p.count as usize);
                    } else {
                        assert_eq!(p.rows.len(), p.count as usize);
                        assert!(p.rows.iter().all(|r| r.lane >= row.lane), "nothing left of the run's lane");
                    }
                }
                runs += 1;
            }
            for (row, fold) in g.rows.iter().filter_map(|r| Some((r, r.fold.as_ref()?))) {
                let p = build_reveal(&req, &store, &fold.key, true).unwrap_or_else(|| panic!("{}", fold.key));
                assert!(p.entry_lane > row.lane);
                if let Some(tail) = fold.tail_lane {
                    assert_eq!(p.entry_lane, tail, "the merge's curve stays where it is when the panel opens");
                }
                assert_eq!(p.count, fold.count);
                assert!(
                    p.tags.iter().all(|t| p.rows[t.row as usize].lane == row.lane),
                    "the trunk keeps the merge's lane"
                );
                folds += 1;
            }
        }
    }
    assert!(runs > 20 && folds > 20, "the cases cover runs ({runs}) and folds ({folds})");
}
