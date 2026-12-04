//! The panel's file list state: the key cursor, folders, "View all files", and the handlers that move
//! through it and open a file.

use super::rows::{
    FileChange, ListMode, ListRow, UNCHANGED, all_folders, folder_path, list_rows, list_rows_in, listed_files,
};
use crate::app::{GitVolt, KeyArea};
use gitvolt_core::api::Request;
use gpui::prelude::*;
use gpui::*;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

/// How long the tree is on its way before the line says so (`BUSY_DELAY_MS`).
const BUSY_DELAY_MS: u64 = 150;

/// How long a pasted folder waits for its list to have all its files (web: `REVEAL_WAIT_MS`).
const REVEAL_WAIT: Duration = Duration::from_secs(10);

/// A file or folder to show in the file list from outside it (a pasted path, web: `files/reveal.ts`): `list` is the
/// commit whose files show it, or `worktree` for the WIP row's. A folder takes the cursor; a file is only shown.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Reveal {
    pub(crate) path: String,
    pub(crate) list: String,
    pub(crate) at: std::time::Instant,
    pub(crate) folder: bool,
}

/// The key cursor in the list.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Cursor {
    File(usize),
    Folder(SharedString),
}

/// The commit's or worktree's files, and how they're listed.
pub(crate) struct Files {
    /// What's listed, and the rows it makes.
    pub(crate) changes: Rc<Vec<FileChange>>,
    /// The commit's or worktree's own changes.
    pub(crate) changed: Rc<Vec<FileChange>>,
    pub(super) added: u32,
    pub(super) deleted: u32,
    pub(crate) mode: ListMode,
    pub(crate) by_status: bool,
    pub(crate) collapsed: HashSet<String>,
    pub(crate) rows: Rc<Vec<ListRow>>,
    pub(super) list: UniformListScrollHandle,
    pub(crate) cursor: Option<Cursor>,
    /// The commit whose tree "View all files" can list, and every path of it, or why not.
    pub(crate) commit: Option<String>,
    /// The parent a merge's list is against (web: the shown panel's `parent`).
    pub(crate) parent: usize,
    pub(super) tree: Option<Vec<String>>,
    pub(super) tree_error: Option<SharedString>,
    /// The tree's been on its way long enough to say so (`BUSY_DELAY_MS`).
    pub(super) tree_slow: bool,
    /// "View all files"' filter (`Tab::file_filter` holds what's typed): never kept when it's off.
    pub(crate) filter: String,
    /// The WIP row's sections; `changes` is then theirs, one after another.
    pub(crate) wip: Option<crate::wip::WipList>,
    /// "View all files"' ruler.
    pub(super) ruler: super::FilesRuler,
    /// `folders_of`, for the list and sections it was read from: the panel asks each frame, for Collapse all's label.
    folders: std::cell::RefCell<Option<FolderMemo>>,
}

struct FolderMemo {
    changes: Rc<Vec<FileChange>>,
    sections: Vec<(crate::wip::Which, usize, usize)>,
    of: HashMap<Option<crate::wip::Which>, Rc<HashSet<String>>>,
}

impl GitVolt {
    /// A file row's View: its changes in the centre.
    pub(crate) fn open_change(&mut self, file: FileChange, cx: &mut Context<Self>) {
        let at = self
            .tabs
            .get(self.active)
            .and_then(|t| t.files.as_ref())
            .and_then(|f| f.changes.iter().position(|c| c.path == file.path && c.origin == file.origin));
        if let Some(at) = at {
            self.open_file(at, cx);
        }
    }

    /// View's File variant: the whole file.
    pub(crate) fn open_change_as_file(&mut self, file: FileChange, cx: &mut Context<Self>) {
        self.open_change(file, cx);
        self.with_diff(cx, |d| d.view = crate::diff::view::ViewKind::File);
    }

    pub(crate) fn open_change_history(&mut self, file: FileChange, blame: bool, cx: &mut Context<Self>) {
        self.open_change(file, cx);
        self.open_history(blame, cx);
    }

    /// Copies a commit's whole message.
    pub(crate) fn copy_message(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(repo) = self.tabs.get(self.active).map(|t| t.id) else { return };
        let api = self.api.clone();
        let done = self
            .rt
            .spawn(async move { api.dispatch(Request::CommitMessage { repo: crate::app::core_repo(repo), id }).await });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(v)) = done.await else {
                this.update(cx, |this, cx| this.show_toast("Copy failed", cx)).ok();
                return;
            };
            let (summary, body) =
                (v["summary"].as_str().unwrap_or_default(), v["body"].as_str().unwrap_or_default().trim());
            let text = if body.is_empty() { summary.to_string() } else { format!("{summary}\n\n{body}") };
            this.update(cx, |this, cx| this.copy_text(text, cx)).ok();
        })
        .detach();
    }
}

impl Files {
    pub(crate) fn new(changes: Vec<FileChange>, added: u32, deleted: u32) -> Self {
        let (mode, collapsed) = (ListMode::Tree, HashSet::new());
        let rows = Rc::new(list_rows(&changes, mode, &collapsed));
        let changes = Rc::new(changes);
        Self {
            changed: changes.clone(),
            changes,
            added,
            deleted,
            mode,
            by_status: false,
            collapsed,
            rows,
            list: UniformListScrollHandle::new(),
            cursor: None,
            commit: None,
            parent: 0,
            tree: None,
            tree_error: None,
            tree_slow: false,
            filter: String::new(),
            wip: None,
            ruler: Default::default(),
            folders: Default::default(),
        }
    }

    pub(crate) fn relist(&mut self) {
        if self.wip.is_some() {
            return self.relist_wip();
        }
        self.rows = Rc::new(list_rows(&self.changes, self.mode, &self.collapsed));
    }

    /// What's listed anew: the tree, the filter or the sort changed. The cursor stays on its file.
    pub(crate) fn rebuild(&mut self) {
        let on = match &self.cursor {
            Some(Cursor::File(i)) => self.changes.get(*i).cloned(),
            _ => None,
        };
        let query = self.filter.trim().to_lowercase();
        let tree = self.tree.as_deref().zip(self.commit.as_deref());
        let by_status = self.by_status && self.mode == ListMode::Path;
        if self.wip.is_some() {
            self.changes = Rc::new(self.wip_listed(&query, by_status));
        } else {
            self.changes = Rc::new(listed_files(&self.changed, tree, &query, by_status));
        }
        if let Some(file) = on {
            self.cursor =
                self.changes.iter().position(|f| f.path == file.path && f.origin == file.origin).map(Cursor::File);
        }
        self.relist();
    }

    /// Every file in display order, whatever's collapsed: in a WIP list, of the sections that aren't.
    fn all_files(&self) -> Vec<usize> {
        if self.wip.is_some() {
            return self.wip_order();
        }
        list_rows(&self.changes, self.mode, &HashSet::new())
            .iter()
            .filter_map(|r| if let ListRow::File { index, .. } = r { Some(*index) } else { None })
            .collect()
    }

    /// Whether file `i` is under the folder with this key.
    fn in_folder(&self, i: usize, key: &str) -> bool {
        let path = folder_path(key);
        self.changes[i].path.starts_with(&format!("{path}/"))
            && self.wip.as_ref().is_none_or(|w| w.scope_of(i) == key.split('\0').next().unwrap_or_default())
    }

    /// ↑ / ↓ from the cursor, past a folder and wrapping around: the file there.
    pub(super) fn step_file(&self, down: bool) -> Option<usize> {
        let order = self.all_files();
        if order.is_empty() {
            return None;
        }
        let at = match &self.cursor {
            Some(Cursor::File(i)) => order.iter().position(|o| o == i),
            Some(Cursor::Folder(path)) => {
                // The folder's first file going down, the file before it going up.
                let first = order.iter().position(|i| self.in_folder(*i, path));
                return first.map(|f| {
                    if down {
                        let past = order[f..].iter().position(|i| !self.in_folder(*i, path));
                        if self.collapsed.contains(path.as_ref()) {
                            order[(f + past.unwrap_or(order.len() - f)) % order.len()]
                        } else {
                            order[f]
                        }
                    } else {
                        order[(f + order.len() - 1) % order.len()]
                    }
                });
            }
            None => None,
        };
        Some(match at {
            None => *if down { order.first() } else { order.last() }?,
            Some(a) if down => order[(a + 1) % order.len()],
            Some(a) => order[(a + order.len() - 1) % order.len()],
        })
    }

    /// "Previous/Next changed file": the next one with changes in the rows as shown, wrapping around.
    pub(super) fn jump_changed(&self, down: bool) -> Option<usize> {
        let changed = |r: &ListRow| match r {
            ListRow::File { index, .. } if self.changes[*index].status != UNCHANGED => Some(*index),
            _ => None,
        };
        let pos = match &self.cursor {
            Some(Cursor::File(i)) => {
                self.rows.iter().position(|r| matches!(r, ListRow::File { index, .. } if index == i)).or_else(|| {
                    // Hidden in a collapsed folder: from the deepest folder shown that holds it, as the web's active row.
                    self.rows.iter().rposition(|r| matches!(r, ListRow::Folder { key, .. } if self.in_folder(*i, key)))
                })
            }
            _ => None,
        };
        let at = pos.and_then(|p| {
            if down {
                self.rows[p + 1..].iter().find_map(changed)
            } else {
                self.rows[..p].iter().rev().find_map(changed)
            }
        });
        at.or_else(|| if down { self.rows.iter().find_map(changed) } else { self.rows.iter().rev().find_map(changed) })
    }

    /// Opens the folders above file `index`, and puts the list there.
    pub(super) fn reveal(&mut self, index: usize) {
        if let Some(f) = self.changes.get(index) {
            let path = f.path.to_string();
            let scope = self.wip.as_ref().map_or("", |w| w.scope_of(index));
            self.collapsed.retain(|c| {
                !(path.starts_with(&format!("{}/", folder_path(c)))
                    && (scope.is_empty() || c.starts_with(&format!("{scope}\0"))))
            });
        }
        self.relist();
        if let Some(wip) = self.wip.as_ref() {
            wip.reveal(index);
            return;
        }
        if let Some(row) = self.rows.iter().position(|r| matches!(r, ListRow::File { index: i, .. } if *i == index)) {
            self.list.scroll_to_item(row, ScrollStrategy::Nearest);
        }
    }

    /// Path/Tree and Sort by status as the app has them (`GitVolt::list_prefs`).
    pub(crate) fn follow_prefs(&mut self, (mode, by_status): (ListMode, bool)) {
        if (mode, by_status) != (self.mode, self.by_status) {
            self.mode = mode;
            self.by_status = by_status;
            self.rebuild();
        }
    }

    /// The rows a page key moves in, and their list's height: a WIP list's, the cursor's section's.
    fn page_list(&self) -> (Rc<Vec<ListRow>>, f32) {
        match self.wip.as_ref() {
            Some(wip) => wip.page_list(self.cursor.as_ref()).unwrap_or((self.rows.clone(), 0.)),
            None => (self.rows.clone(), self.list.0.borrow().base_handle.bounds().size.height.as_f32()),
        }
    }

    /// Every folder row's key, whatever's collapsed: in a WIP list, each section's own.
    fn folder_keys(&self) -> Rc<HashSet<String>> {
        self.folders_of(None)
    }

    /// The folders listed, whatever's collapsed: a WIP list's section `which`, or all of it (web: `allFolderPaths`).
    fn folders_of(&self, which: Option<crate::wip::Which>) -> Rc<HashSet<String>> {
        let sections: Vec<_> = self.wip.iter().flat_map(|w| &w.sections).map(|s| (s.which, s.start, s.count)).collect();
        let mut memo = self.folders.borrow_mut();
        if !memo.as_ref().is_some_and(|m| Rc::ptr_eq(&m.changes, &self.changes) && m.sections == sections) {
            *memo = Some(FolderMemo { changes: self.changes.clone(), sections, of: HashMap::new() });
        }
        let of = &mut memo.as_mut().expect("just set").of;
        of.entry(which).or_insert_with(|| Rc::new(self.read_folders(which))).clone()
    }

    fn read_folders(&self, which: Option<crate::wip::Which>) -> HashSet<String> {
        let Some(wip) = self.wip.as_ref() else { return all_folders(&self.changes) };
        wip.sections
            .iter()
            .filter(|s| which.is_none_or(|w| s.which == w))
            .flat_map(|s| {
                list_rows_in(
                    &self.changes[s.start..s.start + s.count],
                    ListMode::Tree,
                    &HashSet::new(),
                    s.which.scope(),
                    s.start,
                )
            })
            .filter_map(|r| if let ListRow::Folder { key, .. } = r { Some(key.to_string()) } else { None })
            .collect()
    }

    /// The folders opened or closed by hand in its repository (web: `folderMemory`): what's remembered wins over a
    /// folder's default, and a WIP list's sections follow each other.
    pub(crate) fn recall_folders(&mut self, memory: Option<&HashMap<String, bool>>) {
        let Some(memory) = memory.filter(|m| !m.is_empty()) else { return };
        let mut changed = false;
        for key in self.folder_keys().iter() {
            let Some(open) = memory.get(folder_path(key)) else { continue };
            changed |= if *open { self.collapsed.remove(key) } else { self.collapsed.insert(key.clone()) };
        }
        if changed {
            self.relist();
        }
    }

    /// Folder `path` shown from outside the list: the folders above it and itself opened, the cursor on it, and the list
    /// scrolled to it. A WIP list's Unstaged (where "View all files" lists) goes first. False: no folder row holds it.
    pub(crate) fn reveal_folder(&mut self, path: &str) -> bool {
        let lists: Vec<(Option<usize>, Vec<ListRow>)> = match self.wip.as_ref() {
            None => vec![(None, list_rows(&self.changes, self.mode, &HashSet::new()))],
            Some(wip) => {
                let mut order: Vec<usize> = (0..wip.sections.len()).collect();
                order.sort_by_key(|i| wip.sections[*i].which != crate::wip::Which::Unstaged);
                order
                    .into_iter()
                    .map(|i| {
                        let s = &wip.sections[i];
                        let changes = &self.changes[s.start..s.start + s.count];
                        (Some(i), list_rows_in(changes, self.mode, &HashSet::new(), s.which.scope(), s.start))
                    })
                    .collect()
            }
        };
        // A folder whose only child is a folder shares its row (`a/b`): a paste of `a` is that row.
        let holds = |row: &str, name: &str| {
            let parent = row.strip_suffix(name).unwrap_or_default();
            (row == path || row.starts_with(&format!("{path}/"))) && path.starts_with(parent)
        };
        let found = lists.iter().find_map(|(section, rows)| {
            rows.iter().find_map(|r| match r {
                ListRow::Folder { key, path: row, name, .. } if holds(row, name) => Some((*section, key.clone())),
                _ => None,
            })
        });
        let Some((section, key)) = found else { return false };
        let (scope, shown) = (key.split('\0').next().filter(|_| key.contains('\0')), folder_path(&key).to_string());
        self.collapsed.retain(|c| {
            let p = folder_path(c);
            let same_list = c.split('\0').next().filter(|_| c.contains('\0')) == scope;
            !(same_list && (p == shown || shown.starts_with(&format!("{p}/"))))
        });
        self.relist();
        self.cursor = Some(Cursor::Folder(key.clone()));
        let (rows, list) = match (section, self.wip.as_ref()) {
            (Some(i), Some(wip)) => (wip.sections[i].rows.clone(), wip.sections[i].list.clone()),
            _ => (self.rows.clone(), self.list.clone()),
        };
        if let Some(at) = rows.iter().position(|r| matches!(r, ListRow::Folder { key: k, .. } if *k == key)) {
            list.scroll_to_item(at, ScrollStrategy::Center);
        }
        true
    }

    pub(crate) fn toggle_folder(&mut self, path: &str) {
        if !self.collapsed.remove(path) {
            self.collapsed.insert(path.to_string());
        }
        self.relist();
    }

    /// The cursor's row in the middle of the list: the filter was cleared, and the rows around it are back.
    fn centre_cursor(&self) {
        let at = match &self.cursor {
            Some(Cursor::File(i)) => {
                self.rows.iter().position(|r| matches!(r, ListRow::File { index, .. } if index == i))
            }
            Some(Cursor::Folder(k)) => {
                self.rows.iter().position(|r| matches!(r, ListRow::Folder { key, .. } if key == k))
            }
            None => None,
        };
        if let Some(row) = at {
            self.list.scroll_to_item(row, ScrollStrategy::Center);
        }
    }

    /// Every folder listed is open (web: `allExpanded`), in section `which` of a WIP list: Collapse all's label.
    pub(crate) fn all_expanded(&self, which: Option<crate::wip::Which>) -> bool {
        let folders = self.folders_of(which);
        // Whichever set is smaller is the one walked: thousands of folders, a few closed, or the other way round.
        if self.collapsed.len() < folders.len() {
            !self.collapsed.iter().any(|k| folders.contains(k))
        } else {
            folders.iter().all(|k| !self.collapsed.contains(k))
        }
    }

    pub(crate) fn toggle_all(&mut self) {
        self.toggle_all_in(None);
    }

    /// Collapse all, or Expand all, of the folders listed: those the filter hides, or another section's, keep theirs.
    pub(crate) fn toggle_all_in(&mut self, which: Option<crate::wip::Which>) {
        let keys = self.folders_of(which);
        if keys.iter().all(|k| !self.collapsed.contains(k)) {
            self.collapsed.extend(keys.iter().cloned());
        } else {
            self.collapsed.retain(|k| !keys.contains(k));
        }
        if let Some(Cursor::Folder(_)) = self.cursor {
            self.cursor = None;
        }
        self.relist();
    }
}

/// Path/Tree and Sort by status: app-wide and kept across restarts (web: `fileListPrefs`).
pub(crate) fn list_prefs(prefs: &serde_json::Value) -> (ListMode, bool) {
    (if prefs["fileListMode"] == "path" { ListMode::Path } else { ListMode::Tree }, prefs["fileListSort"] == "status")
}

impl GitVolt {
    /// Path/Tree and Sort by status for a list: the prefs', Tree while a pasted folder holds it so.
    pub(crate) fn list_prefs(&self) -> (ListMode, bool) {
        let (mode, by_status) = list_prefs(&self.prefs);
        (if self.tree_for_session { ListMode::Tree } else { mode }, by_status)
    }

    /// Tree until Path or Tree is picked again, the pref as it is (a pasted folder, web: `treeForSession`).
    pub(crate) fn tree_for_session(&mut self) {
        self.tree_for_session = true;
        let prefs = self.list_prefs();
        for files in self.tabs.iter_mut().filter_map(|t| t.files.as_mut()) {
            files.follow_prefs(prefs);
        }
    }

    /// Tab `repo`'s pending folder (`Tab::pending_reveal`), shown if its list now has all its files; dropped once it's
    /// waited too long.
    pub(crate) fn take_reveal(&mut self, repo: u32) {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo) else { return };
        let Some(want) = tab.pending_reveal.clone() else { return };
        if want.at.elapsed() > REVEAL_WAIT {
            tab.pending_reveal = None;
            return;
        }
        let wip = tab.is_wip_selected();
        let Some(files) = tab.files.as_mut() else { return };
        let ready = match want.list.as_str() {
            "worktree" => wip && files.wip.as_ref().is_some_and(|w| w.all_paths.is_some()),
            sha => files.wip.is_none() && files.commit.as_deref() == Some(sha) && files.tree.is_some(),
        };
        if !ready {
            return;
        }
        if !want.folder {
            // The Unstaged row before the Staged one, as a folder's.
            let rows = files.changes.iter().enumerate().filter(|(_, c)| c.path.as_ref() == want.path);
            let staged =
                |i: usize| files.wip.as_ref().is_some_and(|w| w.scope_of(i) != crate::wip::Which::Unstaged.scope());
            if let Some(i) = rows.map(|(i, _)| i).min_by_key(|i| staged(*i)) {
                files.reveal(i);
            }
        } else if files.reveal_folder(&want.path) {
            tab.keys = KeyArea::Files;
            tab.side.keys = None;
        }
        tab.pending_reveal = None;
    }

    /// Path/Tree or Sort by status picked: every tab's list follows, and the next run starts with it.
    pub(crate) fn set_list_prefs(&mut self, mode: Option<ListMode>, by_status: Option<bool>, cx: &mut Context<Self>) {
        if !self.prefs.is_object() {
            self.prefs = serde_json::json!({});
        }
        if let Some(mode) = mode {
            self.tree_for_session = false;
            self.prefs["fileListMode"] = (if mode == ListMode::Path { "path" } else { "tree" }).into();
        }
        if let Some(on) = by_status {
            self.prefs["fileListSort"] = (if on { "status" } else { "path" }).into();
        }
        self.save_layout();
        let prefs = self.list_prefs();
        for files in self.tabs.iter_mut().filter_map(|t| t.files.as_mut()) {
            files.follow_prefs(prefs);
        }
        cx.notify();
    }

    /// "View all files": every path in the commit's tree.
    pub(super) fn read_tree(&mut self, repo: u32, cx: &mut Context<Self>) {
        let Some(files) = self.tabs.iter_mut().find(|t| t.id == repo).and_then(|t| t.files.as_mut()) else { return };
        let Some(id) = files.commit.clone() else { return };
        // A retry is loading again: the error row goes while it is.
        files.tree_error = None;
        files.tree_slow = false;
        let asked = id.clone();
        let late = cx.background_executor().timer(Duration::from_millis(BUSY_DELAY_MS));
        cx.spawn(async move |this, cx| {
            late.await;
            this.update(cx, |this, cx| {
                let tab = this.tabs.iter_mut().find(|t| t.id == repo).filter(|t| t.all_files);
                let still = |f: &&mut Files| {
                    f.commit.as_ref() == Some(&asked) && f.tree.is_none() && f.tree_error.is_none() && !f.tree_slow
                };
                if let Some(f) = tab.and_then(|t| t.files.as_mut()).filter(still) {
                    f.tree_slow = true;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        if cfg!(test) {
            return;
        }
        let api = self.api.clone();
        let asked = id.clone();
        let read = self.rt.spawn(async move {
            api.dispatch(Request::TreeFiles { repo: crate::app::core_repo(repo), id: asked }).await
        });
        cx.spawn(async move |this, cx| {
            let result = read.await;
            this.update(cx, |this, cx| {
                let Some(tab) = this.tabs.iter_mut().find(|t| t.id == repo) else { return };
                let memory = this.folder_memory.get(&tab.repo_path);
                let Some(files) = tab.files.as_mut().filter(|f| f.commit.as_ref() == Some(&id)) else { return };
                files.tree_slow = false;
                match result {
                    Ok(Ok(v)) => {
                        files.tree = Some(
                            v.as_array()
                                .map_or(&[][..], Vec::as_slice)
                                .iter()
                                .filter_map(|p| p.as_str().map(str::to_string))
                                .collect(),
                        );
                        files.tree_error = None;
                        files.rebuild();
                        files.recall_folders(memory);
                        this.take_reveal(repo);
                    }
                    Ok(Err(e)) => files.tree_error = Some(e.message.into()),
                    Err(e) => files.tree_error = Some(e.to_string().into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn toggle_all_files(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        tab.all_files = !tab.all_files;
        tab.all_files_restore = None;
        let (repo, on) = (tab.id, tab.all_files);
        let Some(files) = tab.files.as_mut() else { return };
        if !on {
            files.tree = None;
            files.tree_error = None;
            files.tree_slow = false;
            files.filter.clear();
            files.rebuild();
        }
        if !on {
            self.tabs[self.active].file_filter.update(cx, |input, cx| input.set_text("", cx));
        }
        if on {
            self.read_tree(repo, cx);
        }
        cx.notify();
    }

    /// `f` on the shown list; the folders it opened or closed are remembered for the repository.
    pub(crate) fn with_files(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Files)) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let Some(files) = tab.files.as_mut() else { return };
        let was = files.collapsed.clone();
        f(files);
        if files.collapsed != was {
            let memory = self.folder_memory.entry(tab.repo_path.clone()).or_default();
            for key in was.symmetric_difference(&files.collapsed) {
                memory.insert(folder_path(key).to_string(), !files.collapsed.contains(key));
            }
            files.recall_folders(Some(memory));
        }
        cx.notify();
    }

    /// Goes to a file of the list: the cursor's there and it opens.
    pub(super) fn move_to_file(&mut self, index: usize, cx: &mut Context<Self>) {
        self.with_files(cx, |f| {
            f.reveal(index);
            f.cursor = Some(Cursor::File(index));
        });
        self.open_file(index, cx);
    }

    /// ↑ / ↓ in the list.
    pub(crate) fn step_files(&mut self, down: bool, cx: &mut Context<Self>) {
        let next = self.tabs.get(self.active).and_then(|t| t.files.as_ref()).and_then(|f| f.step_file(down));
        if let Some(index) = next {
            self.move_to_file(index, cx);
        }
    }

    /// PageUp and PageDown: a page of rows from the cursor's, a folder's too, on to the file there or the nearest
    /// beyond (`FileList`'s); a WIP row's within the cursor's section.
    pub(crate) fn page_files(&mut self, down: bool, cx: &mut Context<Self>) {
        let Some(files) = self.tabs.get(self.active).and_then(|t| t.files.as_ref()) else { return };
        let (rows, height) = files.page_list();
        let height = if height > 0. { height } else { 240. };
        let page = ((height / crate::metrics::file_row_h()).floor() as usize).saturating_sub(1).max(1);
        let at = rows
            .iter()
            .position(|r| match (r, &files.cursor) {
                (ListRow::File { index, .. }, Some(Cursor::File(i))) => index == i,
                (ListRow::Folder { key, .. }, Some(Cursor::Folder(k))) => key == k,
                _ => false,
            })
            .unwrap_or(0);
        let last = rows.len().saturating_sub(1);
        let to = if down { (at + page).min(last) } else { at.saturating_sub(page) };
        let file = |i: usize| if let Some(ListRow::File { index, .. }) = rows.get(i) { Some(*index) } else { None };
        let ahead = if down { (to..=last).find_map(file) } else { (0..=to).rev().find_map(file) };
        let behind = || if down { (0..=to).rev().find_map(file) } else { (to..=last).find_map(file) };
        if let Some(index) = ahead.or_else(behind) {
            self.move_to_file(index, cx);
        }
    }

    /// The cursor row's menu, from the keyboard (the menu key, Shift+F10): at its indent, under it.
    fn file_row_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(files) = self.tabs.get(self.active).and_then(|t| t.files.as_ref()) else { return };
        let Some(at) = crate::ui::Ui::get(cx).anchor(super::view::MENU_AT) else { return };
        let weak = cx.weak_entity();
        let (key, rows) = match files.cursor.clone() {
            Some(Cursor::File(i)) => {
                let Some(file) = files.changes.get(i).cloned() else { return };
                (format!("file:{}", file.path), self.file_rows(&file, &weak))
            }
            Some(Cursor::Folder(key)) => {
                let section = files.wip.as_ref().and_then(|_| {
                    use crate::wip::Which;
                    [Which::Conflicted, Which::Unstaged, Which::Staged]
                        .into_iter()
                        .find(|w| key.starts_with(&format!("{}\0", w.scope())))
                });
                let path = folder_path(&key).to_string();
                (format!("folder:{path}"), self.file_folder_rows(&path, section, &weak))
            }
            None => return,
        };
        crate::ui::menu::open_context_for(key, rows, at.origin, window, cx);
    }

    /// A key while the list has the keyboard. Whether it took it.
    pub(crate) fn file_list_key(&mut self, k: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(tab) = self.tabs.get_mut(self.active) else { return false };
        if tab.keys != KeyArea::Files {
            return false;
        }
        let open_path = tab.diff.as_ref().map(|d| d.file.path.clone());
        let Some(files) = tab.files.as_mut() else { return false };
        if k.modifiers.control || k.modifiers.alt || k.modifiers.platform {
            return false;
        }
        let cursor = files.cursor.clone();
        let folder = match &cursor {
            Some(Cursor::Folder(key)) => Some((key.clone(), files.collapsed.contains(key.as_ref()))),
            _ => None,
        };
        let file = match &cursor {
            Some(Cursor::File(i)) => Some(*i),
            _ => None,
        };
        match k.key.as_str() {
            "left" => match folder {
                Some((path, false)) => self.with_files(cx, |f| f.toggle_folder(&path)),
                _ => self.close_file(cx),
            },
            "right" => match (folder, file) {
                (Some((path, true)), _) => self.with_files(cx, |f| f.toggle_folder(&path)),
                (Some((path, false)), _) => {
                    // On to its first child.
                    let at = files.rows.iter().position(|r| matches!(r, ListRow::Folder { key, .. } if *key == path));
                    match at.and_then(|a| files.rows.get(a + 1)).cloned() {
                        Some(ListRow::File { index, .. }) => self.move_to_file(index, cx),
                        Some(ListRow::Folder { key: child, path: inner, .. })
                            if inner.starts_with(folder_path(&path)) =>
                        {
                            self.with_files(cx, |f| f.cursor = Some(Cursor::Folder(child)))
                        }
                        _ => {}
                    }
                }
                (None, Some(i)) if files.changes.get(i).map(|f| &f.path) != open_path.as_ref() => self.open_file(i, cx),
                _ => {}
            },
            "enter" | "space" => match (folder, file) {
                (Some((path, _)), _) => self.with_files(cx, |f| f.toggle_folder(&path)),
                // Pressed on the open file, it closes.
                (None, Some(i)) if files.changes.get(i).map(|f| &f.path) == open_path.as_ref() => self.close_file(cx),
                (None, Some(i)) => self.open_file(i, cx),
                _ => {}
            },
            "menu" | "f10" if k.key == "menu" || k.modifiers.shift => self.file_row_menu(window, cx),
            "home" | "end" => {
                let order: Vec<usize> = files
                    .rows
                    .iter()
                    .filter_map(|r| if let ListRow::File { index, .. } = r { Some(*index) } else { None })
                    .collect();
                let to = if k.key == "home" { order.first() } else { order.last() }.copied();
                if let Some(index) = to {
                    self.move_to_file(index, cx);
                }
            }
            _ => return false,
        }
        true
    }

    /// The filter's clear button, or Esc in it: the cursor's row comes back to the middle of the list.
    pub(crate) fn clear_file_filter(&mut self, repo: u32, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter().find(|t| t.id == repo) else { return };
        tab.file_filter.clone().update(cx, |input, cx| input.set_text("", cx));
        self.file_filter_changed(repo, cx);
        if let Some(files) = self.tabs.iter().find(|t| t.id == repo).and_then(|t| t.files.as_ref()) {
            files.centre_cursor();
        }
    }

    /// The filter's text changed.
    pub(crate) fn file_filter_changed(&mut self, repo: u32, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo) else { return };
        let text = tab.file_filter.read(cx).text().to_string();
        if let Some(files) = tab.files.as_mut() {
            files.filter = text;
            files.rebuild();
            cx.notify();
        }
    }

    /// A parent's id: selects its commit (unfolding what of the branch preset hides it), or says it isn't loaded.
    pub(crate) fn go_to_commit(&mut self, sha: SharedString, cx: &mut Context<Self>) {
        self.go_to_sha(&sha, cx);
    }
}
