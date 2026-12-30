//! The WIP row's panel (`ui/src/details/{WipHeader,WipSections}.tsx`, `ui/src/stage/*`,
//! `ui/src/commit/*`): `N file changes on [branch]`, the Conflicted, Unstaged and Staged lists with their
//! stage, unstage and discard, one filter over them, and the commit box below.

use crate::app::{GitVolt, Tab};
use crate::details::{FileChange, Origin};
use crate::write::WriteCtx;

mod amend;
mod commit;
pub(crate) mod drafts;
mod lists;
mod rows;
mod staging;
mod view;

pub(crate) use commit::{CommitView, Draft, MergeAside, StopBox, WipUi, commit_view_of, conflict_label, resolve_first};
pub(crate) use lists::WipList;
pub(crate) use view::{row_actions, split_bounds, staging_buttons, status_count_items, wip_panel};

pub(crate) const COMMIT_QUEUED: &str = "Commit queued";
const DISCARDING: &str = "Discarding…";
const TYPE_A_MESSAGE: &str = "Type a message to commit";
pub(crate) const STAGING_BUSY: &str = "Staging…";
const VIEW_BAR_H: f32 = 36.;
pub(crate) const WIP_DRAFT_COUNTER_FROM: usize = 60;
pub(crate) const WIP_DRAFT_WARN_FROM: usize = 72;
/// Each section keeps its header and tool line plus three rows (web: `wipPanelPrefs`).
const SPLIT_CHROME: f32 = 64.;
const SPLIT_MIN_ROWS: f32 = 3.;
pub(crate) const SPLIT_DEFAULT: f32 = 0.5;

/// A WIP list section.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Which {
    Conflicted,
    Unstaged,
    Staged,
}

const SECTIONS: [Which; 3] = [Which::Conflicted, Which::Unstaged, Which::Staged];

impl Which {
    /// A file's section: an unmerged path goes in Conflicted, and in neither of the others.
    fn of(f: &FileChange) -> Option<Self> {
        match (&f.origin, f.status) {
            (Origin::Wip { staged: false, .. }, 'U') => Some(Which::Conflicted),
            (Origin::Wip { staged: true, .. }, 'U') => None,
            (Origin::Wip { staged: false, .. }, _) => Some(Which::Unstaged),
            (Origin::Wip { staged: true, .. }, _) => Some(Which::Staged),
            _ => None,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Which::Conflicted => "Conflicted",
            Which::Unstaged => "Unstaged",
            Which::Staged => "Staged",
        }
    }

    pub(crate) fn scope(self) -> &'static str {
        match self {
            Which::Conflicted => "c",
            Which::Unstaged => "u",
            Which::Staged => "s",
        }
    }

    pub(crate) fn index(self) -> usize {
        match self {
            Which::Conflicted => 0,
            Which::Unstaged => 1,
            Which::Staged => 2,
        }
    }
}

fn files_word(n: usize) -> String {
    format!("{n} {}", if n == 1 { "file" } else { "files" })
}

impl Tab {
    /// The worktree of the selected WIP row.
    pub(crate) fn wip_worktree(&self) -> Option<&str> {
        if self.compare.is_some() || !self.picks.rows.is_empty() {
            return None;
        }
        let row = self.graph.as_ref()?.rows.get(self.selected?)?;
        (row.kind == gitvolt_graph::NodeKind::Wip).then_some(row.worktree.as_deref()).flatten()
    }

    pub(crate) fn is_wip_selected(&self) -> bool {
        self.wip_worktree().is_some()
    }

    /// The WIP row's HEAD commit: its parent.
    pub(crate) fn wip_head(&self, worktree: &str) -> Option<String> {
        let row = self.graph.as_ref()?.rows.iter().find(|r| r.worktree.as_deref() == Some(worktree))?;
        row.parents.first().map(|p| p.to_string())
    }

    pub(crate) fn wip_ctx(&self) -> Option<WriteCtx> {
        Some(WriteCtx { repo: self.id, worktree: self.wip_worktree()?.to_string() })
    }
}

impl GitVolt {
    fn wip_tab_mut(&mut self, repo: u32) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.id == repo)
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod ui_tests;
