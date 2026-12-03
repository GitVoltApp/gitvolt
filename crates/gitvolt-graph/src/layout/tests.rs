use super::*;

#[test]
fn a_dotted_segment_round_trips_through_pack() {
    let s = Segment { from_lane: 3, to_lane: 3, half: Half::Full, color: 3, dashed: false, dotted: true };
    assert_eq!(Segment::unpack(s.pack()), s);
    assert_eq!(s.pack() >> 27 & 1, 1);
    let plain = Segment { dotted: false, ..s };
    assert_eq!(plain.pack() >> 27 & 1, 0, "a plain segment packs as before");
}

#[test]
fn only_a_collapsed_rows_first_parent_lane_is_dotted() {
    let node = |parents: &[u32], kind| LayoutNode {
        parents: parents.iter().map(|&p| Parent::Row(p)).collect(),
        kind,
        pinned: None,
        time: 0,
        stub: false,
    };
    // tip → ⋮ → oldest, and another branch onto the oldest beside the dotted lane.
    let nodes = [
        node(&[1], NodeKind::Commit),
        node(&[3], NodeKind::Collapsed),
        node(&[3], NodeKind::Commit),
        node(&[], NodeKind::Commit),
    ];
    let lay = layout(&nodes, &[]);
    let dotted = |r: usize| -> Vec<(u16, Half)> {
        lay.rows[r].segments.iter().filter(|s| s.dotted).map(|s| (s.from_lane, s.half)).collect()
    };
    assert_eq!(dotted(0), []);
    assert_eq!(dotted(1), [(0, Half::Bottom)]);
    assert_eq!(dotted(2), [(0, Half::Full)], "lane 1's own line is solid");
    assert_eq!(dotted(3), [(0, Half::Top)]);
}

fn node(parents: &[u32], kind: NodeKind) -> LayoutNode {
    LayoutNode { parents: parents.iter().map(|&p| Parent::Row(p)).collect(), kind, pinned: None, time: 0, stub: false }
}

/// The rows' dotted segments: (row, lane, half).
fn dotted_segments(lay: &Layout) -> Vec<(usize, u16, Half)> {
    lay.rows
        .iter()
        .enumerate()
        .flat_map(|(r, row)| row.segments.iter().filter(|s| s.dotted).map(move |s| (r, s.from_lane, s.half)))
        .collect()
}

#[test]
fn a_collapsed_row_draws_a_dotted_lane_down_to_its_oldest_commit() {
    // main2 (pinned) on lane 0; tip → ⋮ → (a main commit between) → oldest → main2.
    let mut nodes = vec![
        node(&[1], NodeKind::Commit),
        node(&[3], NodeKind::Collapsed),
        node(&[4], NodeKind::Commit),
        node(&[4], NodeKind::Commit),
        node(&[], NodeKind::Commit),
    ];
    for n in [2, 4] {
        nodes[n].pinned = Some(0);
    }
    let lay = layout(&nodes, &[u32::MAX]);
    crate::check_continuity(&lay, &nodes).unwrap();
    let l = lay.rows[1].lane;
    assert_eq!((lay.rows[0].lane, l, lay.rows[3].lane), (1, 1, 1));
    assert_eq!(
        dotted_segments(&lay),
        [(1, l, Half::Bottom), (2, l, Half::Full), (3, l, Half::Top)],
        "the ⋮ lane only, from the ⋮ row to the oldest"
    );
}

#[test]
fn a_collapsed_row_with_extra_parents_draws_solid_merge_lines() {
    // ⋮'s parents: its oldest (row 2), then a trunk commit (row 3) a middle commit merged.
    let mut nodes = vec![
        node(&[1], NodeKind::Commit),
        node(&[2, 3], NodeKind::Collapsed),
        node(&[3], NodeKind::Commit),
        node(&[], NodeKind::Commit),
    ];
    nodes[3].pinned = Some(0);
    let lay = layout(&nodes, &[u32::MAX]);
    crate::check_continuity(&lay, &nodes).unwrap();
    let bottoms: Vec<(u16, bool)> =
        lay.rows[1].segments.iter().filter(|s| s.half == Half::Bottom).map(|s| (s.to_lane, s.dotted)).collect();
    assert_eq!(bottoms, [(1, true), (2, false)], "only the first parent's line is dotted");
}

// Branch presets' marks: a folded merge's tail and a hidden-branch stub, in the edge cases of
// the design's spike. The trunk is pinned to lane 0 throughout, as the graph pins it.

fn on_trunk(parents: &[u32]) -> LayoutNode {
    LayoutNode { pinned: Some(0), ..node(parents, if parents.len() > 1 { NodeKind::Merge } else { NodeKind::Commit }) }
}

fn side(parents: &[u32]) -> LayoutNode {
    node(parents, NodeKind::Commit)
}

/// A trunk merge at row `r` holding a folded branch: its first parent `p`, its tail into row
/// `r + 1`.
fn fold(r: u32, p: u32) -> LayoutNode {
    LayoutNode { parents: vec![Parent::Row(p), Parent::Tail(r + 1)], ..on_trunk(&[p, p]) }
}

fn stubbed(n: LayoutNode) -> LayoutNode {
    LayoutNode { stub: true, ..n }
}

/// `nodes` laid out: continuous, and each tail's and stub's lane used by nothing else in either
/// row it's drawn in (the merge's and the one under it; the fork commit's and the one above).
fn lay_marks(nodes: &[LayoutNode]) -> Layout {
    let lay = layout(nodes, &[u32::MAX]);
    crate::check_continuity(&lay, nodes).unwrap_or_else(|e| panic!("{e}"));
    let alone = |r: usize, lane: u16| {
        let segments = &lay.rows[r].segments;
        assert_eq!(
            segments.iter().filter(|s| s.from_lane == lane || s.to_lane == lane).count(),
            1,
            "row {r}: lane {lane} is the mark's alone: {segments:?}"
        );
    };
    for (r, row) in lay.rows.iter().enumerate() {
        if let Some(t) = row.tail {
            alone(r, t);
            alone(r + 1, t);
        }
        if let Some(s) = row.stub {
            alone(r - 1, s);
            alone(r, s);
        }
    }
    lay
}

fn tails(lay: &Layout) -> Vec<(usize, u16)> {
    lay.rows.iter().enumerate().filter_map(|(r, row)| Some((r, row.tail?))).collect()
}

fn stubs(lay: &Layout) -> Vec<(usize, u16)> {
    lay.rows.iter().enumerate().filter_map(|(r, row)| Some((r, row.stub?))).collect()
}

#[test]
fn a_fold_tail_is_a_merge_curve_then_a_dotted_end_in_its_own_lane() {
    // (a) routes 2, 1 (forked from station), main's c13, the fold, station, the first commit:
    // the routes line holds lane 1 past the merge, so the tail opens in lane 2.
    let nodes = [side(&[1]), side(&[4]), on_trunk(&[3]), fold(3, 4), on_trunk(&[5]), on_trunk(&[])];
    let lay = lay_marks(&nodes);
    assert_eq!(lay.rows[1].lane, 1);
    assert_eq!(tails(&lay), [(3, 2)]);
    let merge: Vec<(u16, u16, Half, bool)> =
        lay.rows[3].segments.iter().map(|s| (s.from_lane, s.to_lane, s.half, s.dotted)).collect();
    assert_eq!(
        merge,
        [(0, 0, Half::Top, false), (1, 1, Half::Full, false), (0, 0, Half::Bottom, false), (0, 2, Half::Bottom, false)],
        "the ordinary merge curve, solid"
    );
    let end: Vec<(u16, u16, Half, bool)> = lay.rows[4]
        .segments
        .iter()
        .filter(|s| s.from_lane == 2)
        .map(|s| (s.from_lane, s.to_lane, s.half, s.dotted))
        .collect();
    assert_eq!(end, [(2, 2, Half::Top, true)], "a dotted top half, off the node");
    assert_eq!(
        lay.rows[3].segments[3].color,
        lay.rows[4].segments.iter().find(|s| s.from_lane == 2).unwrap().color,
        "in its lane's colour"
    );
    assert_eq!(lay.max_lanes, 3);
    assert!(lay.rows[5].segments.iter().all(|s| s.from_lane != 2 && s.to_lane != 2), "and nothing below");
}

#[test]
fn adjacent_fold_tails_alternate_lanes() {
    // (b) Three folds in a row, a commit, then two more: each tail's lane is held through the
    // row it ends in, so the next merge's opens beside it.
    let nodes =
        [on_trunk(&[1]), fold(1, 2), fold(2, 3), fold(3, 4), on_trunk(&[5]), fold(5, 6), fold(6, 7), on_trunk(&[])];
    let lay = lay_marks(&nodes);
    assert_eq!(tails(&lay), [(1, 1), (2, 2), (3, 1), (5, 1), (6, 2)]);
    assert_eq!(lay.max_lanes, 3);
}

#[test]
fn a_fold_tail_beside_a_collapsed_run_crosses_its_dotted_lane() {
    // (c) main's c13; payments' receipts, its ⋮ row and its ledger model (from station); the
    // fold between the ⋮ row and the ledger; station; the first commit.
    let nodes = [
        on_trunk(&[3]),
        side(&[2]),
        node(&[4], NodeKind::Collapsed),
        fold(3, 5),
        side(&[5]),
        on_trunk(&[6]),
        on_trunk(&[]),
    ];
    let lay = lay_marks(&nodes);
    assert_eq!((lay.rows[2].lane, lay.rows[4].lane), (1, 1));
    assert_eq!(tails(&lay), [(3, 2)]);
    assert!(
        lay.rows[3].segments.iter().any(|s| s.from_lane == 1 && s.half == Half::Full && s.dotted),
        "the ⋮ lane runs past the merge"
    );
}

#[test]
fn a_fold_tail_takes_the_lane_the_branch_would_and_no_more() {
    // (d) Three branches from the first commit, lanes 1-3 busy on the fold's row and the next.
    let folded = [side(&[6]), side(&[6]), side(&[6]), on_trunk(&[4]), fold(4, 5), on_trunk(&[6]), on_trunk(&[])];
    let lay = lay_marks(&folded);
    assert_eq!(tails(&lay), [(4, 4)]);
    // The folded branch shown: its one commit between the merge and station.
    let shown = [
        side(&[7]),
        side(&[7]),
        side(&[7]),
        on_trunk(&[4]),
        on_trunk(&[6, 5]),
        side(&[7]),
        on_trunk(&[7]),
        on_trunk(&[]),
    ];
    let real = layout(&shown, &[u32::MAX]);
    assert_eq!(real.rows[5].lane, 4, "the branch's own lane");
    assert_eq!(lay.max_lanes, real.max_lanes);
}

#[test]
fn a_stub_takes_the_first_lane_nothing_in_the_row_above_touches() {
    // cargo and routes fork from station, as do the hidden branches: the stub comes in
    // from lane 3, right of both lines.
    let lay = lay_marks(&[side(&[3]), side(&[3]), on_trunk(&[3]), stubbed(on_trunk(&[4])), on_trunk(&[])]);
    assert_eq!(stubs(&lay), [(3, 3)]);
    let start: Vec<(u16, Half, bool)> =
        lay.rows[2].segments.iter().filter(|s| s.from_lane == 3).map(|s| (s.to_lane, s.half, s.dotted)).collect();
    assert_eq!(start, [(3, Half::Bottom, true)], "a dotted bottom half in the row above, off its node");
    let into: Vec<(u16, u16, bool)> = lay.rows[3]
        .segments
        .iter()
        .filter(|s| s.half == Half::Top)
        .map(|s| (s.from_lane, s.to_lane, s.dotted))
        .collect();
    assert_eq!(
        into,
        [(0, 0, false), (1, 0, false), (2, 0, false), (3, 0, false)],
        "then the ordinary fork curve into the node, solid"
    );
    assert_eq!(lay.max_lanes, 4);
    // (h5) A shown branch passing in lane 1, another's tip right above in lane 2: lane 3.
    let lay = lay_marks(&[side(&[4]), on_trunk(&[3]), side(&[3]), stubbed(on_trunk(&[4])), on_trunk(&[])]);
    assert_eq!(lay.rows[2].lane, 2);
    assert_eq!(stubs(&lay), [(3, 3)]);
}

#[test]
fn stubs_on_adjacent_rows_alternate_lanes() {
    // Hidden branches fork from two commits in a row.
    let lay = lay_marks(&[on_trunk(&[1]), stubbed(on_trunk(&[2])), stubbed(on_trunk(&[3])), on_trunk(&[])]);
    assert_eq!(stubs(&lay), [(1, 1), (2, 2)]);
}

#[test]
fn a_stub_on_a_folded_merge_and_under_it_clear_its_tail() {
    // A stub into the merge, its tail, and a stub into the commit under it.
    let lay = lay_marks(&[on_trunk(&[1]), stubbed(fold(1, 2)), stubbed(on_trunk(&[3])), on_trunk(&[])]);
    assert_eq!((stubs(&lay), tails(&lay)), (vec![(1, 1), (2, 3)], vec![(1, 2)]));
}

#[test]
fn a_stub_never_takes_the_lane_its_commit_lands_in() {
    // A branch tip nothing awaits lands in the first free lane, 1: its stub comes from lane 2.
    let lay = lay_marks(&[on_trunk(&[2]), stubbed(side(&[2])), on_trunk(&[])]);
    assert_eq!((lay.rows[1].lane, stubs(&lay)), (1, vec![(1, 2)]));
    // A pinned commit lands in its own lane: the first free one is the stub's (as in h3).
    let lay = lay_marks(&[on_trunk(&[1]), stubbed(on_trunk(&[2])), on_trunk(&[])]);
    assert_eq!(stubs(&lay), [(1, 1)]);
}

#[test]
fn the_continuity_check_follows_tails_and_stubs() {
    let nodes = [on_trunk(&[1]), stubbed(fold(1, 2)), stubbed(on_trunk(&[3])), on_trunk(&[])];
    let lay = lay_marks(&nodes);
    let broken = |r: usize, f: &dyn Fn(&mut Vec<Segment>)| {
        let mut bad = lay.clone();
        f(&mut bad.rows[r].segments);
        crate::check_continuity(&bad, &nodes).expect_err("broken")
    };
    // The tail's dotted end gone, or running on into the next row's node.
    assert!(broken(2, &|s| s.retain(|s| !(s.from_lane == 2 && s.half == Half::Top))).contains("broke"));
    assert!(
        broken(2, &|s| s.iter_mut().filter(|s| s.from_lane == 2).for_each(|s| s.to_lane = 0))
            .contains("the fold tail on lane 2 enters the node")
    );
    // The second stub's start missing.
    assert!(broken(1, &|s| s.retain(|s| s.from_lane != 3)).contains("0 stubs start here"));
}
