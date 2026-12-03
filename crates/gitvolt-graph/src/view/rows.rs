//! The rows a preset's plan leaves, as `assemble` lays them out: which commits are rows, where
//! each run's ⋮ row goes, the layout parents that skip what isn't a row, and the payload's extras
//! (the ⋮ rows' counts, the folded merges' marks, the hidden branches forking from each row and
//! every branch's state).

use crate::Oid;
use crate::layout::{LANE_COLORS, LayoutNode, NodeKind, Parent};
use crate::payload::{BranchView, CollapsedRow, DecidedBy, FoldMark, GhostBranch, ViewPayload};
use crate::presets::PresetAction;
use crate::view::{CommitState, Decided, ViewPlan, ViewSpec, newest_tip, run_key};
use crate::walk::CommitMeta;
use std::collections::{HashMap, HashSet};

/// A preset's plan over the window, ready for `assemble`.
pub(crate) struct ViewRows {
    pub d: Decided,
    pub plan: ViewPlan,
    /// A run's newest commit → the run.
    run_at: HashMap<usize, usize>,
    /// The runs' oldest commits moved up under their ⋮ row (`PullTogether`).
    pulled: HashSet<usize>,
    /// A merge → its fold.
    fold_at: HashMap<usize, usize>,
    /// The hidden units and tags that fork from a row (its stub's), newest tip first.
    ghosts: HashMap<usize, Vec<Ghost>>,
}

/// What forks from a row: a hidden unit, or a hidden tag (`Decided::hidden_tags`) keeping commits
/// no branch does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Ghost {
    Unit(usize),
    Tag(usize),
}

impl ViewRows {
    pub(crate) fn new(
        spec: &ViewSpec,
        d: Decided,
        plan: ViewPlan,
        commits: &[CommitMeta],
        index: &HashMap<Oid, usize>,
    ) -> ViewRows {
        let run_at = plan.runs.iter().enumerate().map(|(i, r)| (r.newest, i)).collect();
        let pulled = plan.runs.iter().filter(|r| r.pulled).map(|r| r.oldest).collect();
        let fold_at = plan.folds.iter().enumerate().map(|(i, f)| (f.merge, i)).collect();
        let ghosts =
            if spec.ghost_lines { ghost_units(&d, &plan, spec.ghost_picks, commits, index) } else { HashMap::new() };
        ViewRows { d, plan, run_at, pulled, fold_at, ghosts }
    }

    /// Whether the commit is a row at its own place in the walk (a pulled-together run's oldest
    /// is a row too, placed by `run_at_newest`'s caller).
    pub(crate) fn in_place(&self, ci: usize) -> bool {
        self.plan.state[ci] == CommitState::Visible && !self.pulled.contains(&ci)
    }

    /// The run whose newest commit `ci` is: its ⋮ row follows, then its oldest commit when pulled
    /// together.
    pub(crate) fn run_at_newest(&self, ci: usize) -> Option<(usize, Option<usize>)> {
        let &r = self.run_at.get(&ci)?;
        let oldest = self.plan.runs[r].oldest;
        Some((r, self.pulled.contains(&oldest).then_some(oldest)))
    }

    /// The row standing for a loaded commit: its own, or its run's ⋮ row; `None` when it's folded
    /// or hidden.
    fn row_of(&self, ci: usize, row_of_commit: &[u32], collapsed_row: &[u32]) -> Option<u32> {
        match self.plan.state[ci] {
            CommitState::Visible => Some(row_of_commit[ci]),
            CommitState::Run { run } => Some(collapsed_row[run]),
            CommitState::Folded { .. } | CommitState::Hidden => None,
        }
    }

    /// A row's layout parents: each parent's row (a run's middle: its ⋮ row), once; a folded or
    /// hidden one dropped; one outside the window running off the bottom. A folded merge's tail
    /// last, ending in the row under it, unless the merge is the last of the window's `rows` (a
    /// tail there would read as more of the branch loaded below).
    pub(crate) fn parents(
        &self,
        ci: usize,
        commits: &[CommitMeta],
        index: &HashMap<Oid, usize>,
        row_of_commit: &[u32],
        collapsed_row: &[u32],
        rows: u32,
    ) -> Vec<Parent> {
        let mut out = Vec::with_capacity(commits[ci].parents.len());
        for p in &commits[ci].parents {
            let parent = match index.get(p) {
                Some(&pi) => match self.row_of(pi, row_of_commit, collapsed_row) {
                    Some(r) => Parent::Row(r),
                    None => continue,
                },
                None => Parent::Outside(*p),
            };
            if !out.contains(&parent) {
                out.push(parent);
            }
        }
        let below = row_of_commit[ci] + 1;
        if self.fold_at.contains_key(&ci) && below < rows && !out.is_empty() {
            out.push(Parent::Tail(below));
        }
        out
    }

    /// Whether hidden branches fork from the commit (it gets a stub, unless it's row 0).
    pub(crate) fn has_ghosts(&self, ci: usize) -> bool {
        self.ghosts.contains_key(&ci)
    }

    /// Run `r`'s ⋮ node: its dotted line down to the oldest commit, then the lines of whatever
    /// else its middle commits have as parents.
    pub(crate) fn collapsed_node(
        &self,
        r: usize,
        commits: &[CommitMeta],
        index: &HashMap<Oid, usize>,
        row_of_commit: &[u32],
        collapsed_row: &[u32],
    ) -> LayoutNode {
        let run = &self.plan.runs[r];
        let mut parents = vec![Parent::Row(row_of_commit[run.oldest])];
        for &m in &run.middle {
            for p in &commits[m].parents {
                let parent = match index.get(p) {
                    Some(&pi) if pi == run.oldest || self.plan.state[pi] == (CommitState::Run { run: r }) => continue,
                    Some(&pi) => match self.row_of(pi, row_of_commit, collapsed_row) {
                        Some(row) => Parent::Row(row),
                        None => continue,
                    },
                    None => Parent::Outside(*p),
                };
                if !parents.contains(&parent) {
                    parents.push(parent);
                }
            }
        }
        LayoutNode {
            parents,
            kind: NodeKind::Collapsed,
            pinned: None,
            time: commits[run.middle[0]].committer_time,
            stub: false,
        }
    }

    /// Run `r`'s ⋮ row: its key (`run_key`), how many commits it holds and by how many authors (by
    /// email).
    pub(crate) fn collapsed_row(&self, r: usize, commits: &[CommitMeta]) -> CollapsedRow {
        let run = &self.plan.runs[r];
        let branch = self.d.units[run.unit].name.clone();
        let authors: HashSet<String> = run.middle.iter().map(|&m| commits[m].author_email.to_lowercase()).collect();
        CollapsedRow {
            key: run_key(&branch, &commits[run.newest].id),
            branch,
            count: run.middle.len() as u32,
            authors: authors.len() as u32,
        }
    }

    /// The mark of a merge holding a folded branch, whose tail the layout put in lane `tail`.
    pub(crate) fn fold_mark(&self, ci: usize, commits: &[CommitMeta], tail: Option<u16>) -> Option<FoldMark> {
        let f = &self.plan.folds[*self.fold_at.get(&ci)?];
        Some(FoldMark {
            key: format!("fold:{}", commits[ci].id),
            branch: f.branch.clone(),
            count: f.commits.len() as u32,
            tail_lane: tail,
        })
    }

    /// The hidden branches and tags forking from a row, all in the colour of its stub's lane
    /// (`stub`), or of the lane right of the row's without one (row 0).
    pub(crate) fn ghosts(
        &self,
        ci: usize,
        lane: u16,
        stub: Option<u16>,
        commits: &[CommitMeta],
        index: &HashMap<Oid, usize>,
    ) -> Vec<GhostBranch> {
        let Some(ghosts) = self.ghosts.get(&ci) else { return vec![] };
        let color = (usize::from(stub.unwrap_or(lane + 1)) % usize::from(LANE_COLORS)) as u8;
        ghosts
            .iter()
            .map(|&g| {
                let (name, tip) = match g {
                    Ghost::Unit(u) => (&self.d.units[u].name, newest_tip(&self.d.units[u], commits, index)),
                    Ghost::Tag(t) => (&self.d.hidden_tags[t].name, index.get(&self.d.hidden_tags[t].target).copied()),
                };
                let tip = tip.map(|t| &commits[t]);
                GhostBranch {
                    branch: name.clone(),
                    tag: matches!(g, Ghost::Tag(_)),
                    color,
                    tip: tip.map(|t| t.id.to_string()).unwrap_or_default(),
                    summary: tip.map(|t| t.summary.clone()).unwrap_or_default(),
                    author_name: tip.map(|t| t.author_name.clone()).unwrap_or_default(),
                    author_time: tip.map_or(0, |t| t.author_time),
                }
            })
            .collect()
    }

    /// Every unit's state, sorted by name, the trunk's names and the hidden tags'.
    pub(crate) fn payload(&self) -> ViewPayload {
        let mut branches: Vec<BranchView> = self
            .d
            .units
            .iter()
            .enumerate()
            .map(|(u, unit)| BranchView {
                name: unit.name.clone(),
                refs: unit.refs.clone(),
                state: self.plan.unit_state[u],
                by: self.d.decisions[u].by,
            })
            .collect();
        branches.sort_by(|a, b| a.name.cmp(&b.name));
        let mut trunk: Vec<String> =
            self.d.units.iter().zip(&self.d.trunk).filter(|(_, t)| **t).map(|(u, _)| u.name.clone()).collect();
        trunk.sort();
        let mut hidden_tags: Vec<String> = self.d.hidden_tags.iter().map(|t| t.name.clone()).collect();
        hidden_tags.sort();
        ViewPayload { branches, trunk, hidden_tags }
    }
}

/// Per row, the units a preset's rules hide (a pick too with `picks`) that fork from it: those
/// reaching a hidden child of it. With `picks`, also the hidden tags (all hand picks) reaching a
/// hidden child that no branch reaches: what only hidden tags keep. Newest tip first.
fn ghost_units(
    d: &Decided,
    plan: &ViewPlan,
    picks: bool,
    commits: &[CommitMeta],
    index: &HashMap<Oid, usize>,
) -> HashMap<usize, Vec<Ghost>> {
    let ghostly: Vec<bool> = d
        .decisions
        .iter()
        .map(|x| {
            x.action == PresetAction::Hide
                && (matches!(x.by, DecidedBy::Rule { .. } | DecidedBy::Otherwise)
                    || (picks && x.by == DecidedBy::Picked))
        })
        .collect();
    let mut out: HashMap<usize, Vec<Ghost>> = HashMap::new();
    let mut add = |p: usize, g: Ghost| {
        let ghosts = out.entry(p).or_default();
        if !ghosts.contains(&g) {
            ghosts.push(g);
        }
    };
    for (h, _) in plan.state.iter().enumerate().filter(|(_, s)| **s == CommitState::Hidden) {
        for p in &commits[h].parents {
            let Some(&p) = index.get(p).filter(|&&p| plan.state[p] == CommitState::Visible) else { continue };
            for u in d.facts.reach.units_reaching(h).filter(|&u| ghostly[u]) {
                add(p, Ghost::Unit(u));
            }
        }
    }
    if picks {
        // Down from each hidden tag through what no branch reaches, to the rows it forks from.
        let tag_only =
            |c: usize| plan.state[c] == CommitState::Hidden && d.facts.reach.units_reaching(c).next().is_none();
        for (t, tag) in d.hidden_tags.iter().enumerate() {
            let Some(&start) = index.get(&tag.target).filter(|&&c| tag_only(c)) else { continue };
            let mut seen = HashSet::from([start]);
            let mut todo = vec![start];
            while let Some(h) = todo.pop() {
                for p in commits[h].parents.iter().filter_map(|p| index.get(p).copied()) {
                    if plan.state[p] == CommitState::Visible {
                        add(p, Ghost::Tag(t));
                    } else if tag_only(p) && seen.insert(p) {
                        todo.push(p);
                    }
                }
            }
        }
    }
    let unit_time: Vec<Option<i64>> =
        d.units.iter().map(|u| newest_tip(u, commits, index).map(|t| commits[t].committer_time)).collect();
    let tip_time = |g: Ghost| match g {
        Ghost::Unit(u) => unit_time[u],
        Ghost::Tag(t) => index.get(&d.hidden_tags[t].target).map(|&c| commits[c].committer_time),
    };
    for ghosts in out.values_mut() {
        ghosts.sort_by_key(|&g| (std::cmp::Reverse(tip_time(g)), g));
    }
    out
}

#[cfg(test)]
mod tests;
