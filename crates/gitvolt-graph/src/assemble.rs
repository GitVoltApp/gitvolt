//! `GraphPayload` from plain data: the walk's tips, the rows' order (WIP placement), the pins, the
//! lane layout and the labels. Moved from the core's snapshot.rs, which now reads the repository
//! and calls `assemble`.

use crate::Oid;
use crate::input::{GraphInput, GraphRequest, RefsIn, WorktreeIn};
use crate::labels::{build_labels, worktree_name};
use crate::layout::{LayoutNode, NodeKind, Parent, layout};
use crate::payload::{
    GraphPayload, GraphWorktree, HeadPayload, InProgress, PresetPreview, RevealPayload, RowPayload, WipPayload,
};
use crate::pins::{fork_of, fork_payload, pinned_chains, trunk_names};
use crate::view::{Decided, ViewRows, ViewSpec, plan_window};
use crate::walk::{CommitMeta, WalkOptions, WalkResult, walk, walk_by_date};
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// The commits the graph walks from, deduplicated, in order: HEAD, every ref, every worktree's
/// HEAD, then the stashes and the MR heads Compare fetched. Find's `locateCommit` walks from the
/// same tips, so the window it computes is the one the graph then loads.
///
/// The tips come from the handle's own HEAD (`refs.head`), whichever worktree is active: the
/// active one's HEAD is among the worktrees' anyway, and the same tips keep the core's walk cache
/// valid across a switch.
pub fn graph_tips(refs: &RefsIn, worktrees: &[WorktreeIn]) -> Vec<Oid> {
    let mut tips = Vec::new();
    let mut seen = HashSet::new();
    let candidates = refs
        .head
        .target
        .into_iter()
        .chain(refs.refs.iter().map(|r| r.target))
        .chain(worktrees.iter().filter_map(|w| w.head))
        .chain(refs.stashes.iter().map(|s| s.id))
        .chain(refs.compare_heads.iter().copied());
    for id in candidates {
        if seen.insert(id) {
            tips.push(id);
        }
    }
    tips
}

enum Entry {
    Commit(usize),
    Wip(usize),
    /// A collapsed run's ⋮ row (`ViewPlan::runs`).
    Collapsed(usize),
}

/// `row_of_commit` for a loaded commit that isn't a row (a preset hides, folds or collapses it).
pub(crate) const NO_ROW: u32 = u32::MAX;

/// The graph of `input`'s repository over `walked` (the walk from `graph_tips`). `Err` only when
/// the `testing` feature's continuity check finds a broken line.
pub fn assemble(input: &GraphInput, walked: &WalkResult) -> Result<GraphPayload, String> {
    Ok(assemble_view(input, walked)?.0)
}

/// `assemble`, and the rows `input.view` left, which a reveal panel lines up with.
pub(crate) fn assemble_view(
    input: &GraphInput,
    walked: &WalkResult,
) -> Result<(GraphPayload, Option<ViewRows>), String> {
    assemble_with(input, walked, |spec, index| crate::view::decide_window(input, spec, &walked.commits, index))
}

/// `assemble_view`, with `decide` standing for the rule engine when `input.view` is set (tests
/// decide by hand).
pub(crate) fn assemble_with(
    input: &GraphInput,
    walked: &WalkResult,
    decide: impl FnOnce(&ViewSpec, &HashMap<Oid, usize>) -> Decided,
) -> Result<(GraphPayload, Option<ViewRows>), String> {
    let refs = &input.refs;
    let worktrees = &input.worktrees;
    let wip = &input.wip;
    let commits = &walked.commits;
    let stash_ids: HashSet<Oid> = refs.stashes.iter().map(|s| s.id).collect();

    // The active worktree's HEAD replaces the handle's.
    let head = input.open_head();
    let index: HashMap<Oid, usize> = commits.iter().enumerate().map(|(i, c)| (c.id, i)).collect();
    // A preset: which commits are rows, before the one layout pass (`crate::view`).
    let view: Option<ViewRows> = input.view.as_ref().map(|spec| {
        let d = decide(spec, &index);
        let plan = plan_window(input, spec, commits, &index, &d);
        ViewRows::new(spec, d, plan, commits, &index)
    });
    let hidden: HashSet<&str> = view.as_ref().map(|v| v.d.hidden_refs()).unwrap_or_default();

    let fork = fork_of(refs, &input.forks);
    let names = if input.no_pin { vec![] } else { trunk_names(input, fork.as_ref()) };
    let pair: Vec<(String, Oid)> = names
        .into_iter()
        .filter_map(|n| {
            let target = refs.refs.iter().find(|r| r.full_name == n)?.target;
            Some((n, target))
        })
        .collect();
    // Lane 0 is the trunk's whenever a pinned ref resolves, even if this window was cut above its
    // tip: the window then lays out exactly as the prefix of a longer one.
    let reserve_trunk = !pair.is_empty();
    // Don't report a pinned name whose target isn't actually in the walked window (an invalid
    // override, or a ref whose commit got truncated out): that would show a name with nothing
    // pinned to it.
    let pair: Vec<(String, usize)> = pair.into_iter().filter_map(|(n, id)| Some((n, *index.get(&id)?))).collect();
    let pinned_refs: Vec<String> = pair.iter().map(|(n, _)| n.clone()).collect();
    let (pinned, pinned_tips) = pinned_chains(commits, &index, &pair.iter().map(|&(_, i)| i).collect::<Vec<_>>());

    // WIP placement: the open worktree's WIP is "now", row 0, whatever the dates of
    // the commits below it; every other worktree's WIP docks directly above its HEAD commit,
    // several on one commit stacked by worktree name. A worktree on a branch the preset hides has
    // none: it goes with the branch (the sidebar still lists the worktree).
    let here = input.here();
    let mut current_wip = None;
    let mut wip_by_head: HashMap<usize, Vec<usize>> = HashMap::new();
    // An unborn worktree (no HEAD yet) has changes but no commit to dock above: its WIP row has
    // no parent and sits at the top, so the first commit is reachable.
    let mut unborn_wip: Vec<usize> = vec![];
    for (k, (wt, _)) in wip.iter().enumerate() {
        let w = &worktrees[*wt];
        if w.branch.as_deref().is_some_and(|b| hidden.contains(b)) {
            continue;
        }
        if w.head.is_none() {
            if current_wip.is_none() && w.canonical == here {
                current_wip = Some(k);
            } else {
                unborn_wip.push(k);
            }
            continue;
        }
        let Some(&ci) = w.head.and_then(|h| index.get(&h)) else { continue };
        if current_wip.is_none() && w.canonical == here {
            current_wip = Some(k);
        } else {
            wip_by_head.entry(ci).or_default().push(k);
        }
    }
    for stack in wip_by_head.values_mut() {
        stack.sort_by_cached_key(|&k| {
            let p = Path::new(&worktrees[wip[k].0].path);
            (p.file_name().map(|f| f.to_os_string()), p.to_path_buf())
        });
    }
    let mut entries = Vec::with_capacity(commits.len() + wip.len());
    entries.extend(current_wip.map(Entry::Wip));
    entries.extend(unborn_wip.into_iter().map(Entry::Wip));
    let mut row_of_commit = vec![NO_ROW; commits.len()];
    let mut collapsed_row = vec![NO_ROW; view.as_ref().map_or(0, |v| v.plan.runs.len())];
    let place = |ci: usize, entries: &mut Vec<Entry>, row_of_commit: &mut [u32]| {
        for &k in wip_by_head.get(&ci).map(Vec::as_slice).unwrap_or(&[]) {
            entries.push(Entry::Wip(k));
        }
        row_of_commit[ci] = entries.len() as u32;
        entries.push(Entry::Commit(ci));
    };
    for ci in 0..commits.len() {
        let Some(v) = &view else {
            place(ci, &mut entries, &mut row_of_commit);
            continue;
        };
        if !v.in_place(ci) {
            continue;
        }
        place(ci, &mut entries, &mut row_of_commit);
        // A run's ⋮ row right under its newest commit, and its oldest under that when pulled together.
        if let Some((r, pulled)) = v.run_at_newest(ci) {
            collapsed_row[r] = entries.len() as u32;
            entries.push(Entry::Collapsed(r));
            if let Some(oldest) = pulled {
                place(oldest, &mut entries, &mut row_of_commit);
            }
        }
    }

    // The topmost WIP on a pinned lane's tip rides that lane: nothing else is pinned above the
    // tip, so its dashed line runs down the lane into the tip (any other WIP on that commit
    // takes its own lane).
    let head_of = |k: usize| worktrees[wip[k].0].head.map(|h| index[&h]);
    let pinned_wip: HashMap<usize, u16> = pinned_tips
        .iter()
        .enumerate()
        .filter_map(|(lane, &tip)| {
            let k = entries.iter().find_map(|e| match *e {
                Entry::Wip(k) if head_of(k) == Some(tip) => Some(k),
                _ => None,
            })?;
            Some((k, lane as u16))
        })
        .collect();
    // Lane 0 for the whole window; a diverged pair's lane 1 through its chain's last row.
    let reserved: Vec<u32> = reserve_trunk
        .then_some(u32::MAX)
        .into_iter()
        .chain(
            pinned
                .iter()
                .filter(|&(_, &lane)| lane == 1)
                .map(|(&ci, _)| row_of_commit[ci])
                .filter(|&r| r != NO_ROW)
                .max(),
        )
        .collect();
    let nodes: Vec<LayoutNode> = entries
        .iter()
        .map(|e| match e {
            Entry::Commit(ci) => {
                let c = &commits[*ci];
                LayoutNode {
                    parents: match &view {
                        None => c
                            .parents
                            .iter()
                            .map(|p| {
                                index.get(p).map(|&pi| Parent::Row(row_of_commit[pi])).unwrap_or(Parent::Outside(*p))
                            })
                            .collect(),
                        Some(v) => {
                            v.parents(*ci, commits, &index, &row_of_commit, &collapsed_row, entries.len() as u32)
                        }
                    },
                    kind: if stash_ids.contains(&c.id) {
                        NodeKind::Stash
                    } else if c.parents.len() > 1 {
                        NodeKind::Merge
                    } else {
                        NodeKind::Commit
                    },
                    pinned: pinned.get(ci).copied(),
                    time: c.committer_time,
                    // Row 0 has no row above for a stub to start in.
                    stub: row_of_commit[*ci] > 0 && view.as_ref().is_some_and(|v| v.has_ghosts(*ci)),
                }
            }
            // A WIP docks on its HEAD's row (a preset never hides the HEAD of a worktree with a WIP row).
            Entry::Wip(k) => LayoutNode {
                parents: head_of(*k)
                    .map(|h| row_of_commit[h])
                    .filter(|&r| r != NO_ROW)
                    .map(Parent::Row)
                    .into_iter()
                    .collect(),
                kind: NodeKind::Wip,
                pinned: pinned_wip.get(k).copied(),
                time: i64::MAX,
                stub: false,
            },
            Entry::Collapsed(r) => view.as_ref().expect("a ⋮ row comes from a view").collapsed_node(
                *r,
                commits,
                &index,
                &row_of_commit,
                &collapsed_row,
            ),
        })
        .collect();
    let lay = layout(&nodes, &reserved);
    // Unit tests and the harness (and so the e2e suite, including the opt-in real-repo spec)
    // verify every graph they build; a violation surfaces as an ordinary error, not a panic.
    #[cfg(any(test, feature = "testing"))]
    crate::check::checked(&lay, &nodes)?;

    let main_path = worktrees.iter().find(|w| w.is_main).map(|w| w.path.clone());
    let rows = entries
        .iter()
        .zip(&lay.rows)
        .zip(&nodes)
        .map(|((e, g), n)| {
            let segments = g.segments.iter().map(|s| s.pack()).collect();
            match e {
                Entry::Commit(ci) => RowPayload {
                    fold: view.as_ref().and_then(|v| v.fold_mark(*ci, commits, g.tail)),
                    ghosts: view.as_ref().map(|v| v.ghosts(*ci, g.lane, g.stub, commits, &index)).unwrap_or_default(),
                    stub_lane: g.stub,
                    ..RowPayload::commit(&commits[*ci], n.kind, g, segments)
                },
                Entry::Collapsed(r) => RowPayload::collapsed(
                    view.as_ref().expect("a ⋮ row comes from a view").collapsed_row(*r, commits),
                    g.lane,
                    g.color,
                    segments,
                ),
                Entry::Wip(k) => {
                    let (wt_idx, counts) = wip[*k];
                    let wt = &worktrees[wt_idx];
                    let is_main = main_path.as_ref() == Some(&wt.path);
                    RowPayload {
                        id: format!("wip:{}", wt.path),
                        kind: NodeKind::Wip,
                        lane: g.lane,
                        color: g.color,
                        segments,
                        summary: "// WIP".into(),
                        body_first_line: String::new(),
                        author_name: String::new(),
                        author_email: String::new(),
                        author_time: 0,
                        committer_time: 0,
                        parents: wt.head.map(|h| h.to_string()).into_iter().collect(),
                        mr_refs: vec![],
                        wip: Some(WipPayload {
                            worktree_path: wt.path.clone(),
                            worktree_name: (!is_main).then(|| worktree_name(&wt.path)),
                            modified: counts.modified,
                            added: counts.added,
                            deleted: counts.deleted,
                            renamed: counts.renamed,
                            conflicted: counts.conflicted,
                        }),
                        collapsed: None,
                        fold: None,
                        ghosts: vec![],
                        stub_lane: None,
                    }
                }
            }
        })
        .collect();

    let in_progress = input.in_progress.clone();
    let worktrees_out: Vec<GraphWorktree> = worktrees
        .iter()
        .filter(|w| !w.bare && !w.prunable)
        .map(|w| {
            let in_progress = in_progress.get(&w.path).map(|s| match s {
                InProgress::Merge { .. } => "merge".to_string(),
                InProgress::Rebase { .. } => "rebase".to_string(),
                InProgress::CherryPick { .. } => "cherry-pick".to_string(),
                InProgress::Revert { .. } => "revert".to_string(),
                InProgress::Other { what } => what.clone(),
            });
            GraphWorktree {
                path: w.path.clone(),
                branch: w.branch.clone(),
                head: w.head.map(|h| h.to_string()),
                is_main: w.is_main,
                locked: w.locked,
                in_progress,
            }
        })
        .collect();
    let payload = GraphPayload {
        fork: fork.as_ref().map(|f| fork_payload(refs, f)),
        rows,
        labels: build_labels(refs, &head, worktrees, here, &index, &row_of_commit, &hidden),
        max_lanes: lay.max_lanes,
        pinned_refs,
        head: HeadPayload {
            branch: head.branch.clone(),
            target: head.target.map(|t| t.to_string()),
            detached: head.detached,
            unborn: head.unborn,
        },
        truncated: walked.truncated,
        open_worktree: worktrees.iter().find(|w| !w.bare && !w.prunable && w.canonical == here).map(|w| w.path.clone()),
        worktrees: worktrees_out,
        in_progress,
        view: view.as_ref().map(ViewRows::payload),
    };
    Ok((payload, view))
}

/// The walk `build` lays out: `limit` commits from `graph_tips` over commits in memory.
fn walk_request(request: &GraphRequest, commits: &HashMap<Oid, CommitMeta>) -> WalkResult {
    let input = &request.input;
    let tips = graph_tips(&input.refs, &input.worktrees);
    let opts =
        WalkOptions { limit: request.limit, first_parent_only: input.refs.stashes.iter().map(|s| s.id).collect() };
    match walk(&tips, &opts, |id| Ok::<_, std::convert::Infallible>(commits.get(&id).cloned())) {
        Ok(w) => w,
        Err(never) => match never {},
    }
}

/// The whole pipeline over commits already in memory (the website demo's): walk `limit` commits
/// from `graph_tips`, then `assemble`.
pub fn build(request: &GraphRequest, commits: &HashMap<Oid, CommitMeta>) -> Result<GraphPayload, String> {
    assemble(&request.input, &walk_request(request, commits))
}

/// `crate::reveal` over commits in memory (the website demo's), on `build`'s walk.
pub fn build_reveal(
    request: &GraphRequest,
    commits: &HashMap<Oid, CommitMeta>,
    key: &str,
    below: bool,
) -> Option<RevealPayload> {
    crate::view::reveal(&request.input, &walk_request(request, commits), key, below)
}

/// `crate::preview` over commits in memory (the website demo's), on `build`'s walk.
pub fn build_preview(request: &GraphRequest, commits: &HashMap<Oid, CommitMeta>) -> PresetPreview {
    crate::view::preview(&request.input, &walk_request(request, commits))
}

/// `crate::hidden_owner` over commits in memory (the website demo's), on `build`'s walk.
pub fn build_hidden_owner(request: &GraphRequest, commits: &HashMap<Oid, CommitMeta>, sha: &str) -> Option<String> {
    crate::view::hidden_owner(&request.input, &walk_request(request, commits), sha)
}

/// The order `build`'s walk collects commits in (newest committer date first, before the
/// topological fix-up): a window of `i + 1` commits holds the `i`th, which is what find's
/// `locateCommit` sizes a window by (the core's `walk_by_date` over `graph_tips`).
pub fn walk_order(request: &GraphRequest, commits: &HashMap<Oid, CommitMeta>) -> Vec<Oid> {
    let input = &request.input;
    let tips = graph_tips(&input.refs, &input.worktrees);
    let opts =
        WalkOptions { limit: request.limit, first_parent_only: input.refs.stashes.iter().map(|s| s.id).collect() };
    match walk_by_date(&tips, &opts, |id| Ok::<_, std::convert::Infallible>(commits.get(&id).cloned())) {
        Ok((collected, _)) => collected.into_iter().map(|c| c.id).collect(),
        Err(never) => match never {},
    }
}

#[cfg(test)]
mod tests;
