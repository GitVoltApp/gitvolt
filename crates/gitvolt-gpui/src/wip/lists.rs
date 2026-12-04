//! The WIP row's file lists: the Conflicted, Unstaged and Staged sections over one `Files`, and their paths.

use super::{SECTIONS, Which};
use crate::details::{
    Cursor, FileChange, Files, ListMode, ListRow, Origin, UNCHANGED, file_changes, file_in_worktree, list_rows_in,
};
use gpui::*;
use serde_json::Value;
use std::collections::HashSet;
use std::rc::Rc;

pub(crate) struct WipSection {
    pub(crate) which: Which,
    /// Where its files are in `Files::changes`.
    pub(crate) start: usize,
    pub(crate) count: usize,
    /// Before the filter.
    pub(super) total: usize,
    pub(crate) rows: Rc<Vec<ListRow>>,
    pub(crate) list: UniformListScrollHandle,
    pub(super) added: u32,
    pub(super) deleted: u32,
    /// "View all files"' ruler (Unstaged).
    pub(super) ruler: crate::details::FilesRuler,
}

pub(crate) struct WipList {
    worktree: String,
    pub(crate) sections: Vec<WipSection>,
    /// The sections a collapse hides, from the app's prefs: the arrow keys pass them by.
    pub(super) closed: [bool; 3],
    /// What "View all files" lists around the changes: the worktree's tracked files.
    pub(crate) all_paths: Option<Vec<String>>,
}

impl WipList {
    fn at(&self, index: usize) -> Option<&WipSection> {
        self.sections.iter().find(|s| index >= s.start && index < s.start + s.count)
    }

    pub(crate) fn scope_of(&self, index: usize) -> &'static str {
        self.at(index).map_or("", |s| s.which.scope())
    }

    pub(super) fn section(&self, which: Which) -> &WipSection {
        &self.sections[which.index()]
    }

    /// The rows of the section `cursor`'s in, and its list's height: what a page key moves in.
    pub(crate) fn page_list(&self, cursor: Option<&Cursor>) -> Option<(Rc<Vec<ListRow>>, f32)> {
        let s = match cursor? {
            Cursor::File(i) => self.at(*i)?,
            Cursor::Folder(k) => self.sections.iter().find(|s| k.starts_with(&format!("{}\0", s.which.scope())))?,
        };
        Some((s.rows.clone(), s.list.0.borrow().base_handle.bounds().size.height.as_f32()))
    }

    /// Puts its section's list at file `index`.
    pub(crate) fn reveal(&self, index: usize) {
        let Some(s) = self.at(index) else { return };
        if let Some(row) = s.rows.iter().position(|r| matches!(r, ListRow::File { index: i, .. } if *i == index)) {
            s.list.scroll_to_item(row, ScrollStrategy::Nearest);
        }
    }
}

fn empty_sections() -> Vec<WipSection> {
    SECTIONS
        .iter()
        .map(|w| WipSection {
            which: *w,
            start: 0,
            count: 0,
            total: 0,
            rows: Rc::new(Vec::new()),
            list: UniformListScrollHandle::new(),
            added: 0,
            deleted: 0,
            ruler: Default::default(),
        })
        .collect()
}

impl Files {
    /// A WIP row's lists.
    pub(super) fn wip(worktree: String, unstaged: &Value, staged: &Value) -> Self {
        let mut f = Files::new(Vec::new(), 0, 0);
        f.wip = Some(WipList { worktree, sections: empty_sections(), closed: [false; 3], all_paths: None });
        f.set_wip_lists(unstaged, staged);
        f
    }

    /// Fresh lists: the mode, the filter and what's collapsed stay; the cursor stays on its file.
    pub(super) fn set_wip_lists(&mut self, unstaged: &Value, staged: &Value) {
        let Some(wip) = self.wip.as_ref() else { return };
        let worktree = wip.worktree.clone();
        let mut all = file_changes(unstaged, &Origin::Wip { worktree: worktree.clone(), staged: false });
        all.extend(file_changes(staged, &Origin::Wip { worktree, staged: true }));
        self.changed = Rc::new(all);
        self.rebuild();
    }

    /// What's listed: the changes by section, each filtered by `query` and sorted. Its ranges are noted.
    pub(crate) fn wip_listed(&mut self, query: &str, by_status: bool) -> Vec<FileChange> {
        let Some(wip) = self.wip.as_mut() else { return Vec::new() };
        let mut out = Vec::new();
        let rank = |f: &FileChange| if by_status { "AMTRCDUX".find(f.status).unwrap_or(8) } else { 0 };
        for s in &mut wip.sections {
            let mine: Vec<&FileChange> = self.changed.iter().filter(|f| Which::of(f) == Some(s.which)).collect();
            s.total = mine.len();
            let matches = |p: &str| query.is_empty() || p.to_lowercase().contains(query);
            let mut shown: Vec<FileChange> = mine.iter().filter(|f| matches(&f.path)).map(|f| (*f).clone()).collect();
            s.added = shown.iter().map(|f| f.additions.unwrap_or(0)).sum();
            s.deleted = shown.iter().map(|f| f.deletions.unwrap_or(0)).sum();
            if s.which == Which::Unstaged
                && let Some(paths) = &wip.all_paths
            {
                let listed: HashSet<&str> = mine.iter().map(|f| f.path.as_ref()).collect();
                shown.extend(
                    paths
                        .iter()
                        .filter(|p| !listed.contains(p.as_str()) && matches(p))
                        .map(|p| file_in_worktree(p, &wip.worktree)),
                );
                shown.sort_by(|a, b| a.path.cmp(&b.path));
            }
            shown.sort_by_key(rank);
            s.start = out.len();
            s.count = shown.len();
            out.extend(shown);
        }
        out
    }

    pub(crate) fn relist_wip(&mut self) {
        let (changes, mode) = (self.changes.clone(), self.mode);
        let Some(wip) = self.wip.as_mut() else { return };
        let mut rows = Vec::new();
        for s in &mut wip.sections {
            let list =
                list_rows_in(&changes[s.start..s.start + s.count], mode, &self.collapsed, s.which.scope(), s.start);
            rows.extend(list.iter().cloned());
            s.rows = Rc::new(list);
        }
        self.rows = Rc::new(rows);
    }

    /// Every file of the sections that aren't collapsed, in display order.
    pub(crate) fn wip_order(&self) -> Vec<usize> {
        let Some(wip) = self.wip.as_ref() else { return Vec::new() };
        let mut out = Vec::new();
        for s in &wip.sections {
            if wip.closed[s.which.index()] {
                continue;
            }
            let rows = list_rows_in(
                &self.changes[s.start..s.start + s.count],
                self.mode,
                &HashSet::new(),
                s.which.scope(),
                s.start,
            );
            out.extend(
                rows.iter().filter_map(|r| if let ListRow::File { index, .. } = r { Some(*index) } else { None }),
            );
        }
        out
    }

    /// Collapse all: of each section's folders.
    pub(crate) fn toggle_all_wip(&mut self) {
        if self.collapsed.is_empty() {
            let Some(wip) = self.wip.as_ref() else { return };
            let mut keys = HashSet::new();
            for s in &wip.sections {
                let rows = list_rows_in(
                    &self.changes[s.start..s.start + s.count],
                    ListMode::Tree,
                    &HashSet::new(),
                    s.which.scope(),
                    s.start,
                );
                keys.extend(
                    rows.iter()
                        .filter_map(|r| if let ListRow::Folder { key, .. } = r { Some(key.to_string()) } else { None }),
                );
            }
            self.collapsed = keys;
        } else {
            self.collapsed.clear();
        }
        if let Some(Cursor::Folder(_)) = self.cursor {
            self.cursor = None;
        }
        self.relist();
    }

    /// The files of a section, shown ones.
    pub(crate) fn section_files(&self, which: Which) -> Vec<FileChange> {
        let Some(s) = self.wip.as_ref().map(|w| w.section(which)) else { return Vec::new() };
        self.changes[s.start..s.start + s.count].iter().filter(|f| f.status != UNCHANGED).cloned().collect()
    }

    /// Each changed path once, in all sections, whatever the filter.
    pub(super) fn changed_paths(&self) -> HashSet<&str> {
        self.changed.iter().map(|f| f.path.as_ref()).collect()
    }

    /// What Discard all confirms: the count shown, and every path, a rename's both.
    pub(super) fn discard_scope(&self) -> (usize, Vec<String>) {
        let shown = self.changed_paths().len();
        let mut paths: Vec<String> = Vec::new();
        for f in self.changed.iter() {
            for p in [Some(f.path.to_string()), f.old_path.clone()].into_iter().flatten() {
                if !paths.contains(&p) {
                    paths.push(p);
                }
            }
        }
        (shown, paths)
    }

    /// `(staged, unstaged, conflicted)`, whatever's filtered.
    pub(crate) fn counts(&self) -> (usize, usize, usize) {
        let n = |w: Which| self.changed.iter().filter(|f| Which::of(f) == Some(w)).count();
        (n(Which::Staged), n(Which::Unstaged), n(Which::Conflicted))
    }
}

/// The paths a row stands for: a rename's both.
pub(super) fn paths_of(files: &[FileChange]) -> Vec<String> {
    files.iter().flat_map(|f| [Some(f.path.to_string()), f.old_path.clone()].into_iter().flatten()).collect()
}

/// A row's files: the file itself, or every file under a tree-mode folder.
pub(super) fn files_under(
    row: &ListRow,
    changes: &[FileChange],
    which: Which,
    section: Option<&WipSection>,
) -> Vec<FileChange> {
    match row {
        ListRow::File { index, .. } => {
            changes.get(*index).filter(|f| f.status != UNCHANGED).cloned().into_iter().collect()
        }
        ListRow::Folder { path, .. } => {
            let prefix = format!("{path}/");
            let range = section.map_or(0..changes.len(), |s| s.start..s.start + s.count);
            changes[range]
                .iter()
                .filter(|f| Which::of(f) == Some(which) && f.path.starts_with(&prefix) && f.status != UNCHANGED)
                .cloned()
                .collect()
        }
    }
}
