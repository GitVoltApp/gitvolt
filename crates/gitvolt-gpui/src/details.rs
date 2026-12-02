//! The right panel: a commit's ids, people and message, and its changed files by path or as a tree
//! (`ui/src/details`, `ui/src/files`).

mod rows;
mod files;
mod commit;
mod view;

pub(crate) use rows::{FileChange, ListMode, ListRow, Origin, all_folders, file_at_commit, file_changes, file_in_worktree, list_rows_in, status_icon, UNCHANGED};
pub(crate) use files::{Cursor, Files};
pub(crate) use commit::{Commit, MessageEdit, avatar, person_label};
pub(crate) use view::{ListView, SplitDrag, details_panel, details_resizer, file_list, segment, segment_with_icon, segmented, SPLIT_DEFAULT};

pub(crate) const DETAILS_W: f32 = 400.;
pub(crate) const DETAILS_MIN: f32 = 280.;
pub(crate) const DETAILS_MAX: f32 = 720.;
/// A tree row: `[chevron | status icon][gap][name]`, indented by level (`TREE`, fileTree.ts).
const TREE_BASE: f32 = 8.;
const TREE_LEVEL: f32 = 20.;

#[cfg(test)]
mod tests;
