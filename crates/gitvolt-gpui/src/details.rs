//! The right panel: a commit's ids, people and message, and its changed files by path or as a tree
//! (`ui/src/details`, `ui/src/files`).

mod commit;
mod files;
mod rows;
mod ruler;
mod view;

pub(crate) use commit::{Commit, MessageEdit, Near, avatar, initials_avatar, person_label};
pub(crate) use files::{Cursor, Files, Reveal};
pub(crate) use rows::{
    FileChange, ListMode, ListRow, Origin, StatusCounts, UNCHANGED, all_folders, count_by_status, file_at_commit,
    file_changes, file_in_worktree, list_rows_in, rename_parts, status_icon,
};
pub(crate) use ruler::{FilesRuler, FilesRulerView, files_ruler};
pub(crate) use view::{
    ListView, NARROW_TOOLBAR, PATH_TIP, SPLIT_DEFAULT, SplitDrag, TREE_TIP, details_panel, details_resizer, file_list,
    path_tip, read_error, segment, segment_with_icon, segmented, split_key,
};

pub(crate) const DETAILS_W: f32 = 400.;
pub(crate) const DETAILS_MIN: f32 = 280.;
pub(crate) const DETAILS_MAX: f32 = 720.;
/// What a wider details panel leaves the centre, at the least (`CENTER_MIN`).
const CENTER_MIN: f32 = 320.;

/// The details panel's widest in `room` px right of the sidebar (`useRightPanelMax`).
pub(crate) fn details_max(room: f32) -> f32 {
    (room - CENTER_MIN).clamp(DETAILS_MIN, DETAILS_MAX)
}
/// A tree row: `[chevron | status icon][gap][name]`, indented by level (`TREE`, fileTree.ts).
const TREE_BASE: f32 = 8.;
const TREE_LEVEL: f32 = 20.;

#[cfg(test)]
mod tests;
