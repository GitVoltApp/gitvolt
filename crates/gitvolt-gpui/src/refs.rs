//! A branch's, tag's and commit's writes (`ui/src/branches/*`, `ui/src/tags/*`, `ui/src/integrate/*`,
//! `ui/src/pick/*`): checkout, create, rename, delete, set upstream, reset, merge, rebase, fast-forward,
//! cherry-pick, revert, and tags. The menus' rows call these; `BranchDrag` drops a chip on a chip.

use crate::app::{GitVolt, Tab};
use crate::model::GraphView;

mod branches;
pub(crate) mod bulk_delete;
mod checkout;
mod drag;
mod integrate;
mod tags;

pub(crate) use branches::{DeletePlan, delete_row};
pub(crate) use drag::BranchDrag;
pub(crate) use integrate::{IntegrateEnv, integrate_rows};

/// git's branch-name rules, word for word the core's.
pub(crate) fn branch_name_error(name: &str) -> Option<String> {
    let err = |s: &str| Some(s.to_string());
    if name.is_empty() {
        return err("Enter a branch name");
    }
    if name == "HEAD" {
        return err("HEAD isn't a branch name");
    }
    if name.starts_with('-') {
        return err("A branch name can't start with -");
    }
    if name.chars().any(|c| (c as u32) <= 0x20 || c as u32 == 0x7f || "~^:?*[\\".contains(c)) {
        return err("A branch name can't contain spaces or ~ ^ : ? * [ \\");
    }
    if name.contains("..") {
        return err("A branch name can't contain ..");
    }
    if name == "@" || name.contains("@{") {
        return err("A branch name can't be @ or contain @{");
    }
    if name.starts_with('/') || name.ends_with('/') || name.contains("//") {
        return err("A branch name can't have an empty part between slashes");
    }
    if name.ends_with('.') {
        return err("A branch name can't end with .");
    }
    if name.split('/').any(|c| c.starts_with('.') || c.ends_with(".lock")) {
        return err("No part of a branch name can start with . or end with .lock");
    }
    None
}

pub(crate) fn tag_name_error(name: &str) -> Option<String> {
    branch_name_error(name).map(|e| e.replace("branch", "tag"))
}

fn files_word(n: usize) -> String {
    format!("{n} file{}", if n == 1 { "" } else { "s" })
}

fn commits_word(n: u64) -> String {
    format!("{n} {}", if n == 1 { "commit" } else { "commits" })
}

/// Whether commit `a` is in `b`'s history, from the loaded rows; `None`: one of them isn't loaded (`isAncestorIn`).
/// The rows are in topological order, children before parents, so a path from `b` to `a` lies between them: with both
/// loaded the answer is exact, however much of the history is, and the walk never goes below `a`.
pub(crate) fn is_ancestor(g: &GraphView, a: &str, b: &str) -> Option<bool> {
    if a == b {
        return Some(true);
    }
    let (ia, ib) = (*g.by_sha.get(a)?, *g.by_sha.get(b)?);
    if ib > ia {
        return Some(false);
    }
    let mut seen = std::collections::HashSet::from([ib]);
    let mut stack = vec![ib];
    while let Some(i) = stack.pop() {
        for p in &g.rows[i].parents {
            let Some(&j) = g.by_sha.get(p) else { continue };
            if j > ia || !seen.insert(j) {
                continue;
            }
            if j == ia {
                return Some(true);
            }
            stack.push(j);
        }
    }
    Some(false)
}

impl Tab {
    /// "merge" or "rebase" in the tab's worktree, for "Finish or abort the ..".
    pub(crate) fn in_progress_name(&self) -> Option<&'static str> {
        let g = self.graph.as_ref()?;
        Some(match g.in_progress.get(&self.worktree)? {
            gitvolt_graph::InProgress::Merge { .. } => "merge",
            gitvolt_graph::InProgress::Rebase { .. } => "rebase",
            gitvolt_graph::InProgress::CherryPick { .. } => "cherry-pick",
            gitvolt_graph::InProgress::Revert { .. } => "revert",
            gitvolt_graph::InProgress::Other { .. } => "operation",
        })
    }

    pub(crate) fn busy_reason(&self) -> Option<String> {
        self.in_progress_name().map(|n| format!("Finish or abort the {n} first"))
    }
}

impl GitVolt {
    /// A write that moves the HEAD of `ctx`'s worktree, predicted until it ends (`withHeadMove`).
    fn head_move(&mut self, ctx: &crate::write::WriteCtx, branch: Option<Option<String>>, sha: Option<String>) -> u64 {
        self.next_move += 1;
        let id = self.next_move;
        if let Some(t) = self.tabs.iter_mut().find(|t| t.id == ctx.repo) {
            t.head_moves.push((id, ctx.worktree.clone(), branch, sha));
        }
        id
    }

    fn end_move(&mut self, repo: u32, id: u64) {
        if let Some(t) = self.tabs.iter_mut().find(|t| t.id == repo) {
            t.head_moves.retain(|m| m.0 != id);
        }
    }
}

#[cfg(test)]
mod tests;
