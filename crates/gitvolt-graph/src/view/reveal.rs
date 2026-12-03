//! The reveal panel's rows: a collapsed run or a folded merge laid out on the graph's own lanes.
//!
//! The graph is laid out again (stateless, on the same walk), then the panel's rows go through the
//! same `LayoutState` with the lanes it shares with the graph pinned to the graph's: the run's
//! line to its ⋮ row's lane, its parent to that commit's lane; the trunk to the merge's lane and
//! the merged branch to its fold tail's lane. Every lane left of those is reserved, so
//! whatever else the panel draws (branches merged into it) opens further right.

use crate::Oid;
use crate::assemble::assemble_view;
use crate::input::GraphInput;
use crate::layout::{Half, LayoutNode, LayoutState, NodeKind, Parent, Segment};
use crate::payload::{RevealPayload, RevealTag, RowPayload};
use crate::presets::BranchUnit;
use crate::view::{CommitState, ViewRows, branch_key, run_key, window_index};
use crate::walk::{CommitMeta, WalkResult};
use std::collections::{HashMap, HashSet};

/// The panel for `key` (a run's `"branch:<unit>@<newest sha>"`, or `"fold:<merge sha>"`) under
/// `input.view`, opening `below` the row or above it (a fold's always opens below). A unit's own
/// `"branch:<unit>"` reveals its first run (the newest). `None` for an unknown or stale key.
pub fn reveal(input: &GraphInput, walked: &WalkResult, key: &str, below: bool) -> Option<RevealPayload> {
    input.view.as_ref()?;
    let (graph, view) = assemble_view(input, walked).ok()?;
    let view = view?;
    let cx = Cx {
        commits: &walked.commits,
        index: window_index(&walked.commits),
        stashes: input.refs.stashes.iter().map(|s| s.id).collect(),
        view: &view,
        rows: graph.rows.iter().map(|r| (r.id.as_str(), r)).collect(),
        dots: graph.rows.iter().filter_map(|r| Some((r.collapsed.as_ref()?.key.as_str(), r))).collect(),
    };
    if let Some((name, newest)) = branch_key(key) {
        cx.run_panel(name, newest, below)
    } else {
        cx.fold_panel(key, key.strip_prefix("fold:")?)
    }
}

/// What a panel lays out: its rows (walk indexes, in order), the rows pinned to a graph lane, the
/// lanes reserved (`0..width`), and the lines running in from above (lane, the row they reach).
struct Panel {
    rows: Vec<usize>,
    pinned: HashMap<usize, u16>,
    width: u16,
    enter: Vec<(u16, usize)>,
    /// Trunk rows: only their own line runs on; what else they merged isn't the panel's.
    trunk: HashSet<usize>,
}

struct Cx<'a> {
    commits: &'a [CommitMeta],
    index: HashMap<Oid, usize>,
    stashes: HashSet<Oid>,
    view: &'a ViewRows,
    /// The graph's rows by id.
    rows: HashMap<&'a str, &'a RowPayload>,
    /// The graph's ⋮ rows by key.
    dots: HashMap<&'a str, &'a RowPayload>,
}

impl Cx<'_> {
    fn first_parent(&self, c: usize) -> Option<usize> {
        self.commits[c].parents.first().and_then(|p| self.index.get(p)).copied()
    }

    /// The graph row standing for a loaded commit: its own, or its run's ⋮ row.
    fn graph_row(&self, c: usize) -> Option<&RowPayload> {
        match self.view.plan.state[c] {
            CommitState::Visible => self.rows.get(self.commits[c].id.to_string().as_str()).copied(),
            CommitState::Run { run } => self.dots.get(self.run_key(run).as_str()).copied(),
            CommitState::Folded { .. } | CommitState::Hidden => None,
        }
    }

    fn run_key(&self, run: usize) -> String {
        let r = &self.view.plan.runs[run];
        run_key(&self.view.d.units[r.unit].name, &self.commits[r.newest].id)
    }

    /// Pins `from`'s first-parent chain, while it stays among `members`, to `lane`.
    fn pin_chain(&self, from: Option<usize>, members: &HashSet<usize>, lane: u16, pinned: &mut HashMap<usize, u16>) {
        let mut cur = from;
        while let Some(c) = cur.filter(|c| members.contains(c) && !pinned.contains_key(c)) {
            pinned.insert(c, lane);
            cur = self.first_parent(c);
        }
    }

    /// A collapsed run's panel: its middle commits, newest first; below the ⋮ row, then its oldest
    /// commit and that one's parent (tagged "parent"). The run's line keeps the ⋮ row's lane: above,
    /// it runs off the bottom into the ⋮ row; below, it comes in from the top, and so does the
    /// parent's lane when the graph has it running past the ⋮ row.
    fn run_panel(&self, name: &str, newest: Option<Oid>, below: bool) -> Option<RevealPayload> {
        let i = self.view.plan.runs.iter().position(|r| {
            self.view.d.units[r.unit].name == name && newest.is_none_or(|n| self.commits[r.newest].id == n)
        })?;
        let run = &self.view.plan.runs[i];
        let key = self.run_key(i);
        let dots = *self.dots.get(key.as_str())?;
        let l = dots.lane;
        let parent = self.first_parent(run.oldest);
        let p_lane = parent.and_then(|p| self.graph_row(p)).map(|r| r.lane);

        let mut rows = run.middle.clone();
        let mut tags = vec![];
        if below {
            rows.push(run.oldest);
            if let Some(p) = parent {
                tags.push(RevealTag { row: rows.len() as u32, text: "parent".into() });
                rows.push(p);
            }
        }
        // The run's own line: the parent keeps the lane it has in the graph.
        let members: HashSet<usize> = rows.iter().copied().filter(|&c| Some(c) != parent).collect();
        let start = self
            .first_parent(run.newest)
            .filter(|c| members.contains(c))
            .or_else(|| run.middle.iter().copied().find(|&c| !self.stashes.contains(&self.commits[c].id)));
        let mut pinned = HashMap::new();
        self.pin_chain(start, &members, l, &mut pinned);

        let mut enter = vec![];
        if below {
            enter.extend(start.map(|s| (l, s)));
            if let (Some(p), Some(pl)) = (parent, p_lane)
                && (pl != l || pinned.contains_key(&run.oldest))
            {
                pinned.insert(p, pl);
                let runs_past = dots.segments.iter().map(|&s| Segment::unpack(s)).any(|s| match s.half {
                    Half::Full => s.from_lane == pl,
                    Half::Bottom => s.to_lane == pl,
                    Half::Top => false,
                });
                if pl != l && runs_past {
                    enter.push((pl, p));
                }
            }
        }
        let width = l.max(p_lane.unwrap_or(l)) + 1;
        let (rows, max_lanes) = self.lay_out(&Panel { rows, pinned, width, enter, trunk: HashSet::new() });
        Some(RevealPayload {
            key,
            branch: name.into(),
            count: run.middle.len() as u32,
            rows,
            tags,
            entry_lane: l,
            max_lanes,
        })
    }

    /// A folded merge's panel, always below it: that stretch in full, in walk order. The trunk's
    /// commits from the merge's first parent down to the one the branch forked from (the last row)
    /// keep the merge's lane, tagged with the trunk's name; the merged branch takes its tail's lane
    /// (without one, the first lane free beside the merge's row); branches merged into it go
    /// further right. Both lanes come in from the top.
    fn fold_panel(&self, key: &str, sha: &str) -> Option<RevealPayload> {
        let merge = *self.index.get(&Oid::from_hex(sha)?)?;
        let fold = self.view.plan.folds.iter().find(|f| f.merge == merge)?;
        let row = *self.rows.get(self.commits[merge].id.to_string().as_str())?;
        let t = row.lane;
        // The tail's lane, so the merge's curve stays where it is when the panel opens; without a
        // tail (the window's last row), the first lane free beside the merge.
        let busy: HashSet<u16> =
            row.segments.iter().map(|&s| Segment::unpack(s)).flat_map(|s| [s.from_lane, s.to_lane]).collect();
        let b = match row.fold.as_ref().and_then(|f| f.tail_lane) {
            Some(lane) => lane,
            None => (t + 1..u16::MAX).find(|l| !busy.contains(l))?,
        };

        let folded: HashSet<usize> = fold.commits.iter().copied().collect();
        let outer: HashSet<usize> = fold
            .commits
            .iter()
            .flat_map(|&c| self.commits[c].parents.iter().filter_map(|p| self.index.get(p).copied()))
            .filter(|p| !folded.contains(p))
            .collect();
        let last = fold.commits.iter().copied().max()?;
        let bottom = outer.iter().copied().max().unwrap_or(last).max(last);
        let mut chain = vec![];
        let mut cur = self.first_parent(merge);
        while let Some(c) = cur.filter(|&c| c <= bottom) {
            chain.push(c);
            cur = self.first_parent(c);
        }
        // Down to the fork point; without one in the window, to the branch's oldest loaded commit.
        let end = chain.iter().rev().copied().find(|c| outer.contains(c));
        chain.retain(|&c| end.map_or(c < last, |f| c <= f));

        let mut rows: Vec<usize> = chain.iter().chain(&fold.commits).copied().collect();
        rows.sort_unstable();
        let mut pinned: HashMap<usize, u16> = chain.iter().map(|&c| (c, t)).collect();
        let second = self.commits[merge].parents.get(1).and_then(|p| self.index.get(p)).copied();
        let start = second
            .filter(|c| folded.contains(c))
            .or_else(|| fold.commits.iter().copied().find(|&c| !self.stashes.contains(&self.commits[c].id)));
        self.pin_chain(start, &folded, b, &mut pinned);
        let enter = chain.first().map(|&c| (t, c)).into_iter().chain(start.map(|s| (b, s))).collect();

        let trunk: HashSet<usize> = chain.into_iter().collect();
        let name = self.trunk_name(merge);
        let tags = rows
            .iter()
            .enumerate()
            .filter(|(_, c)| trunk.contains(c))
            .map(|(r, _)| RevealTag { row: r as u32, text: name.clone() })
            .collect();
        let (rows, max_lanes) = self.lay_out(&Panel { rows, pinned, width: b.max(t) + 1, enter, trunk });
        Some(RevealPayload {
            key: key.into(),
            branch: fold.branch.clone(),
            count: fold.commits.len() as u32,
            rows,
            tags,
            entry_lane: b,
            max_lanes,
        })
    }

    /// The display name of the trunk branch whose first-parent line holds `merge` (`origin/main`
    /// when only the remote one exists).
    fn trunk_name(&self, merge: usize) -> String {
        let on_line = |u: &&BranchUnit| {
            u.tips.iter().any(|t| {
                let mut cur = self.index.get(t).copied();
                while let Some(c) = cur.filter(|&c| c <= merge) {
                    if c == merge {
                        return true;
                    }
                    cur = self.first_parent(c);
                }
                false
            })
        };
        let d = &self.view.d;
        let unit = d.units.iter().zip(&d.trunk).filter(|(_, t)| **t).map(|(u, _)| u).find(on_line);
        match unit {
            Some(u) if u.has_local => u.name.clone(),
            Some(u) => u.refs.first().and_then(|r| r.strip_prefix("refs/remotes/")).unwrap_or(&u.name).to_string(),
            None => "trunk".into(),
        }
    }

    /// The panel's rows, laid out with its pins, reservation and lines from above.
    fn lay_out(&self, p: &Panel) -> (Vec<RowPayload>, u16) {
        let row_of: HashMap<usize, u32> = p.rows.iter().enumerate().map(|(r, &c)| (c, r as u32)).collect();
        let mut state = LayoutState::new(&vec![u32::MAX; usize::from(p.width)]);
        for (lane, c) in &p.enter {
            state.enter(*lane, row_of[c]);
        }
        let rows = p
            .rows
            .iter()
            .enumerate()
            .map(|(r, &ci)| {
                let c = &self.commits[ci];
                let mut parents = Vec::with_capacity(c.parents.len());
                for (k, id) in c.parents.iter().enumerate() {
                    let parent = match self.index.get(id).and_then(|i| row_of.get(i)) {
                        Some(&row) => Parent::Row(row),
                        None if k > 0 && p.trunk.contains(&ci) => continue,
                        None => Parent::Outside(*id),
                    };
                    if !parents.contains(&parent) {
                        parents.push(parent);
                    }
                }
                let kind = if self.stashes.contains(&c.id) {
                    NodeKind::Stash
                } else if c.parents.len() > 1 {
                    NodeKind::Merge
                } else {
                    NodeKind::Commit
                };
                let g = state.push(
                    r as u32,
                    &LayoutNode {
                        parents,
                        kind,
                        pinned: p.pinned.get(&ci).copied(),
                        time: c.committer_time,
                        stub: false,
                    },
                    None,
                );
                let segments = g.segments.iter().map(|s| s.pack()).collect();
                RowPayload::commit(c, kind, &g, segments)
            })
            .collect();
        (rows, state.max_lanes())
    }
}

#[cfg(test)]
mod tests;
