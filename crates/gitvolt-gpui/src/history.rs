//! File History and Blame (`ui/src/history`): the file's commits on the left, the file at the picked
//! commit or that commit's changes on the right, in the graph's place. The right side is an ordinary
//! `DiffState` in `Tab::diff`, so all of the diff's code applies; the file that was open waits in
//! `FileHistory::saved` for the panel to close.

use crate::app::{GitVolt, KeyArea};
use crate::details::{FileChange, Origin, file_changes};
use crate::diff::view::{DiffState, Notice, ViewKind};
use crate::model::SHORT_SHA;
use gitvolt_core::api::Request;
use gitvolt_core::diff::DiffSpec;
use gitvolt_core::error::GbError;
use gpui::prelude::*;
use gpui::*;
use serde_json::{Value, json};
use std::rc::Rc;

mod blame;
mod view;

use blame::{BlameData, BlameState};
pub(crate) use view::history_panel;

pub(crate) const HISTORY_H: f32 = 31.;
pub(crate) const LIST_W: f32 = 360.;
pub(crate) const LIST_MIN: f32 = 220.;
pub(crate) const LIST_MAX: f32 = 640.;
const ROW_H: f32 = 41.6;
const PAGE: u32 = 200;
/// How many more pages a blame click looks through for its commit.
const SEEK_PAGES: u32 = 10;
/// The blame strip: 200 px, at most this share of the editor's width, so a narrow one keeps its code.
const BLAME_W: f32 = 200.;
const BLAME_SHARE: f32 = 0.35;
const BLAME_CACHE: usize = 32;
const AVATAR_PX: f32 = 16.;

pub(crate) const NO_HISTORY: &str = "No history yet: the file is new";
pub(crate) const NO_BINARY_BLAME: &str = "Blame isn't available for binary files";
pub(crate) const NO_LFS_BLAME: &str = "Blame isn't available for files stored with Git LFS";
const NO_CHANGES_BLAME: &str = "Blame shows on File: pick File to see who last changed each line";

#[derive(Debug, Clone, PartialEq)]
struct HistoryRow {
    sha: SharedString,
    parents: Vec<String>,
    author: SharedString,
    email: String,
    time: i64,
    summary: SharedString,
    path: String,
    /// `A`, `M`, `D`, `R`, `C` or `T`; empty for a merge that shows no change of its own.
    status: String,
    old_path: Option<String>,
}

fn rows_of(v: &Value) -> (Vec<HistoryRow>, bool) {
    let rows = v["rows"]
        .as_array()
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .map(|r| HistoryRow {
            sha: r["sha"].as_str().unwrap_or_default().to_string().into(),
            parents: r["parents"]
                .as_array()
                .map_or(&[][..], Vec::as_slice)
                .iter()
                .filter_map(|p| p.as_str().map(str::to_string))
                .collect(),
            author: r["author"].as_str().unwrap_or_default().to_string().into(),
            email: r["email"].as_str().unwrap_or_default().to_string(),
            time: r["time"].as_i64().unwrap_or(0),
            summary: r["summary"].as_str().unwrap_or_default().to_string().into(),
            path: r["path"].as_str().unwrap_or_default().to_string(),
            status: r["status"].as_str().unwrap_or_default().to_string(),
            old_path: r["oldPath"].as_str().map(str::to_string),
        })
        .collect();
    (rows, v["more"].as_bool() == Some(true))
}

const ABSENT: fn() -> Value = || json!({ "kind": "absent" });

fn at_commit(commit: &str) -> Value {
    json!({ "kind": "atCommit", "commit": commit })
}

/// The file at `row`'s commit, as File View opens it.
fn file_target(row: &HistoryRow) -> FileChange {
    FileChange {
        path: row.path.clone().into(),
        old_path: None,
        status: ' ',
        additions: None,
        deletions: None,
        old: ABSENT(),
        new: at_commit(&row.sha),
        conflict: None,
        submodule: None,
        origin: Origin::Commit { id: row.sha.to_string() },
    }
}

fn renamed(row: &HistoryRow) -> bool {
    row.old_path.as_ref().is_some_and(|p| *p != row.path)
}

/// Whether the row's sides come from its commit's file list: a rename or copy, whose old side is at
/// another path, and a merge, whose first parent may not have the file at all.
fn needs_file_list(row: &HistoryRow) -> bool {
    renamed(row) || row.status.is_empty() || row.parents.len() > 1
}

/// The commit's change to the file, against its first parent. `files`: the commit's list, for a row
/// that `needs_file_list`; without an entry the sides are the commit and its parent at the row's path.
fn changes_target(row: &HistoryRow, files: Option<&[FileChange]>) -> FileChange {
    if needs_file_list(row)
        && let Some(entry) = files.and_then(|f| f.iter().find(|f| f.path.as_ref() == row.path))
    {
        return FileChange { origin: Origin::Commit { id: row.sha.to_string() }, ..entry.clone() };
    }
    let parent = row.parents.first();
    let old = match parent {
        Some(p) if row.status != "A" && !renamed(row) => at_commit(p),
        _ => ABSENT(),
    };
    let new = if row.status == "D" { ABSENT() } else { at_commit(&row.sha) };
    FileChange {
        path: row.path.clone().into(),
        old_path: None,
        status: row.status.chars().next().unwrap_or('M'),
        additions: None,
        deletions: None,
        old,
        new,
        conflict: None,
        submodule: None,
        origin: Origin::Commit { id: row.sha.to_string() },
    }
}

/// The commit a commit file's old side is in, for `history_start`.
pub(crate) fn old_commit(tab: &crate::app::Tab, f: &FileChange) -> Option<String> {
    match &f.origin {
        Origin::Commit { id } => tab.old_commit_of(id),
        Origin::Wip { .. } => None,
    }
}

/// Where a file row's history starts (`history_start`); a compare's file (no commit of its own) at the compare's `to`,
/// a deleted one at its `from` (web: `commitsOf`).
pub(crate) fn start_of(tab: &crate::app::Tab, f: &FileChange) -> Option<HistoryStart> {
    let Some(c) = tab.compare.as_ref().filter(|_| matches!(&f.origin, Origin::Commit { id } if id.is_empty())) else {
        return history_start(f, old_commit(tab, f), &tab.worktree);
    };
    let deleted = f.new["kind"].as_str() == Some("absent");
    let (rev, worktree) = match &c.to {
        _ if deleted => (Some(c.from.clone()), tab.worktree.clone()),
        crate::selection::CompareTo::Commit(to) => (Some(to.clone()), tab.worktree.clone()),
        crate::selection::CompareTo::Worktree(w) => (None, w.clone()),
    };
    let path = if deleted { f.old_path.clone().unwrap_or_else(|| f.path.to_string()) } else { f.path.to_string() };
    Some(HistoryStart { path, rev, worktree })
}

/// Where a file's history starts: its commit's version (a deleted file: `parent`'s, `Tab::old_commit_of`), or a WIP
/// file's worktree HEAD. `None`: a file new in the WIP, or no commit to start from.
pub(crate) fn history_start(f: &FileChange, parent: Option<String>, tab_worktree: &str) -> Option<HistoryStart> {
    let deleted = f.new["kind"].as_str() == Some("absent");
    match &f.origin {
        Origin::Wip { worktree, .. } => (f.status != 'A').then(|| HistoryStart {
            path: f.old_path.clone().unwrap_or_else(|| f.path.to_string()),
            rev: None,
            worktree: worktree.clone(),
        }),
        Origin::Commit { id } => {
            let rev = if deleted { parent? } else { id.clone() };
            Some(HistoryStart {
                path: if deleted {
                    f.old_path.clone().unwrap_or_else(|| f.path.to_string())
                } else {
                    f.path.to_string()
                },
                rev: Some(rev),
                worktree: tab_worktree.to_string(),
            })
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct HistoryStart {
    pub(crate) path: String,
    pub(crate) rev: Option<String>,
    pub(crate) worktree: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HistoryView {
    File,
    Changes,
}

/// One open File History.
pub(crate) struct FileHistory {
    path: SharedString,
    rev: Option<String>,
    worktree: String,
    rows: Rc<Vec<HistoryRow>>,
    more: bool,
    loading: bool,
    error: Option<SharedString>,
    selected: Option<SharedString>,
    blame_on: bool,
    view: HistoryView,
    blame: BlameState,
    blame_cache: Vec<((String, String), Rc<BlameData>)>,
    list: ListState,
    pub(crate) list_w: f32,
    /// A resize under way: where the pointer pressed, and the width then.
    pub(crate) resizing: Option<(f32, f32)>,
    /// The file that was open, for when this closes.
    pub(crate) saved: Option<DiffState>,
    /// A blame click looking for its commit, and the pages it may still read.
    seek: Option<(String, u32)>,
    /// A newer open or row replaces what an older read was going to show.
    generation: u64,
    /// The same for a page: a row picked meanwhile doesn't drop it.
    page: u64,
}

impl FileHistory {
    /// Whether it's the history of `path` from `rev` in `worktree`: a Back/Forward place.
    pub(crate) fn shows(&self, path: &str, rev: Option<&str>, worktree: &str) -> bool {
        self.path.as_ref() == path && self.rev.as_deref() == rev && self.worktree == worktree
    }

    pub(crate) fn blame_on(&self) -> bool {
        self.blame_on
    }

    pub(crate) fn new(start: HistoryStart, blame_on: bool, view: HistoryView, saved: Option<DiffState>) -> Self {
        Self {
            path: start.path.into(),
            rev: start.rev,
            worktree: start.worktree,
            rows: Rc::new(Vec::new()),
            more: true,
            loading: false,
            error: None,
            selected: None,
            blame_on,
            view,
            blame: BlameState::Idle,
            blame_cache: Vec::new(),
            list: ListState::new(1, ListAlignment::Top, px(200.)),
            list_w: LIST_W,
            resizing: None,
            saved,
            seek: None,
            generation: 0,
            page: 0,
        }
    }

    /// A page in: appended, a row already there skipped, and the first selected if nothing is.
    fn with_page(&mut self, rows: Vec<HistoryRow>, more: bool) {
        let mut all = self.rows.as_ref().clone();
        for r in rows {
            if !all.iter().any(|x| x.sha == r.sha) {
                all.push(r);
            }
        }
        self.selected = self.selected.take().or_else(|| all.first().map(|r| r.sha.clone()));
        self.rows = Rc::new(all);
        self.more = more;
        self.loading = false;
        self.error = None;
        self.list.reset(self.rows.len() + 1);
    }

    /// ↑ / ↓ in the list. Whether the selection moved.
    fn step(&mut self, down: bool) -> bool {
        if self.rows.is_empty() {
            return false;
        }
        let i = self.rows.iter().position(|r| Some(&r.sha) == self.selected.as_ref());
        let next = match i {
            None => 0,
            Some(i) if down => (i + 1).min(self.rows.len() - 1),
            Some(i) => i.saturating_sub(1),
        };
        let sha = self.rows[next].sha.clone();
        let moved = self.selected.as_ref() != Some(&sha);
        self.selected = Some(sha);
        self.list.scroll_to_reveal_item(next);
        moved
    }

    fn selected_row(&self) -> Option<&HistoryRow> {
        self.rows.iter().find(|r| Some(&r.sha) == self.selected.as_ref())
    }

    /// The list's end, once the last page is in: `Some(added in)`.
    fn end(&self) -> Option<Option<SharedString>> {
        if self.more || self.loading || self.error.is_some() {
            return None;
        }
        Some(self.rows.last().filter(|r| r.status == "A").map(|r| r.sha.clone()))
    }

    /// Blame is the file's: off, in place, for a binary and in Changes.
    fn no_blame(&self, diff: Option<&DiffState>) -> bool {
        self.no_blame_why(diff).is_some()
    }

    /// Why Blame is off, as its tooltip says.
    fn no_blame_why(&self, diff: Option<&DiffState>) -> Option<&'static str> {
        match diff {
            Some(d) if d.lfs => Some(NO_LFS_BLAME),
            Some(d) if d.shows_binary() => Some(NO_BINARY_BLAME),
            _ if self.view == HistoryView::Changes => Some(NO_CHANGES_BLAME),
            _ => None,
        }
    }

    /// The strip's width in an editor `width` px wide, while it's reserved: it stays while it loads.
    pub(crate) fn margin(&self, diff: Option<&DiffState>, width: f32) -> f32 {
        let text = diff.is_some_and(|d| d.data.is_some() || d.notice == Some(Notice::Loading));
        if self.blame_on && !self.no_blame(diff) && text { BLAME_W.min(width * BLAME_SHARE) } else { 0. }
    }
}

impl GitVolt {
    /// The toolbar's Blame and History, Ctrl+Shift+B and Ctrl+Shift+H: from Diff View it opens on each
    /// version's Changes, from File View on the File.
    pub(crate) fn open_history(&mut self, blame: bool, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        if tab.history.is_some() {
            return;
        }
        let Some(diff) = tab.diff.as_ref() else { return };
        // A binary's blame (Ctrl+Shift+B, the file menu's) opens File History all the same, its Blame off and saying why;
        // the toolbar's Blame is disabled there.
        let Some(start) = start_of(tab, &diff.file) else { return };
        let view = if diff.view == ViewKind::Diff { HistoryView::Changes } else { HistoryView::File };
        let place = crate::nav::Place::History {
            path: start.path.clone(),
            rev: start.rev.clone(),
            worktree: start.worktree.clone(),
            blame,
        };
        // Recorded first: the place being left keeps what it was.
        self.record_place(place, false);
        let list_w = self.saved_list_w();
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let saved = tab.diff.take();
        let mut next = FileHistory::new(start, blame, view, saved);
        next.list_w = list_w;
        tab.history = Some(next);
        tab.keys = KeyArea::History;
        tab.sidebar_open = false;
        self.load_history(cx);
        cx.notify();
    }

    /// A File History's view closed (or another took its place): the core stops its walk, which would otherwise
    /// wait a minute for a next page (`fileHistoryClose`).
    pub(crate) fn close_history_walk(&self, repo: u32, h: &FileHistory) {
        let (repo, worktree, path, rev) =
            (crate::app::core_repo(repo), h.worktree.clone(), h.path.to_string(), h.rev.clone());
        if cfg!(test) {
            self.sent.borrow_mut().push(crate::write::call(
                "fileHistoryClose",
                json!({ "repo": repo, "worktree": worktree, "path": path, "rev": rev }),
            ));
            return;
        }
        let api = self.api.clone();
        self.rt.spawn(async move { api.dispatch(Request::FileHistoryClose { repo, worktree, path, rev }).await });
    }

    /// A file picked in the right panel while File History is open opens in it too.
    pub(crate) fn follow_file(&mut self, file: FileChange, cx: &mut Context<Self>) -> bool {
        let Some(tab) = self.tabs.get_mut(self.active) else { return false };
        let Some(open) = tab.history.as_ref() else { return false };
        let Some(start) = start_of(tab, &file) else { return false };
        let same = open.path.as_ref() == start.path && open.rev == start.rev && open.worktree == start.worktree;
        if !same {
            let place = crate::nav::Place::History {
                path: start.path.clone(),
                rev: start.rev.clone(),
                worktree: start.worktree.clone(),
                blame: open.blame_on,
            };
            self.record_place(place, false);
            let Some(tab) = self.tabs.get_mut(self.active) else { return false };
            let Some(open) = tab.history.as_ref() else { return false };
            let saved = DiffState::carrying(file, tab.diff.as_ref().or(open.saved.as_ref()));
            let mut next = FileHistory::new(start, open.blame_on, open.view, Some(saved));
            next.list_w = open.list_w;
            (next.generation, next.page) = (open.generation + 1, open.page + 1);
            let (repo, was) = (tab.id, tab.history.replace(next));
            if let Some(was) = was {
                self.close_history_walk(repo, &was);
            }
            self.load_history(cx);
        }
        cx.notify();
        true
    }

    /// File History of `path` from `rev` in `worktree`, Blame on or off: Back/Forward's place shown again. Open on it
    /// already, only its Blame follows.
    pub(crate) fn open_history_at(
        &mut self,
        path: &str,
        rev: Option<String>,
        worktree: &str,
        blame: bool,
        cx: &mut Context<Self>,
    ) {
        let list_w = self.saved_list_w();
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        if let Some(open) = tab.history.as_mut().filter(|h| h.shows(path, rev.as_deref(), worktree)) {
            open.blame_on = blame;
            return cx.notify();
        }
        let start = HistoryStart { path: path.to_string(), rev, worktree: worktree.to_string() };
        let view = if tab.diff.as_ref().is_some_and(|d| d.view == ViewKind::Diff) {
            HistoryView::Changes
        } else {
            HistoryView::File
        };
        let (repo, saved) = (tab.id, tab.history.as_mut().and_then(|h| h.saved.take()).or_else(|| tab.diff.take()));
        let mut next = FileHistory::new(start, blame, view, saved);
        next.list_w = list_w;
        if let Some(was) = tab.history.as_ref() {
            next.list_w = was.list_w;
            (next.generation, next.page) = (was.generation + 1, was.page + 1);
        }
        tab.keys = KeyArea::History;
        tab.sidebar_open = false;
        if let Some(was) = tab.history.replace(next) {
            self.close_history_walk(repo, &was);
        }
        self.load_history(cx);
        cx.notify();
    }

    /// A file opened while File History may be open, on top or under the open file (the file list's pick, the palette's,
    /// a link): it comes back on top, and a file with a history opens in it (`followFile`). Whether it did; else the
    /// caller opens the file, over File History if it's there (`Tab::over_history`).
    pub(crate) fn follow_in_history(&mut self, file: &FileChange, cx: &mut Context<Self>) -> bool {
        self.raise_history(cx);
        self.follow_file(file.clone(), cx)
    }

    /// File History waiting under the open file (`DiffState::history_under`) comes back on top, as it was left; the file
    /// goes. Whether there was one.
    pub(crate) fn raise_history(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(tab) = self.tabs.get_mut(self.active) else { return false };
        let Some(mut top) = tab.diff.take_if(|d| d.history_under.is_some()) else { return false };
        let Some(under) = top.history_under.take() else { return false };
        let (mut history, mut inner) = *under;
        if let Some(i) = inner.as_mut() {
            // As `close_history` brings its file back: the prefs carry, and a read put aside is done again.
            i.take_prefs(&top);
            i.generation = top.generation.max(i.generation) + 1;
            i.keep_scroll();
        }
        // A page read while it waited went nowhere.
        let reread = std::mem::take(&mut history.loading);
        tab.history = Some(history);
        tab.diff = inner;
        tab.keys = KeyArea::History;
        tab.sidebar_open = false;
        if tab.diff.is_some() {
            self.read_contents(false, cx);
        }
        if reread {
            self.load_history(cx);
        }
        cx.notify();
        true
    }

    pub(crate) fn close_history(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let Some(mut history) = tab.history.take() else { return };
        let repo = tab.id;
        let inner = tab.diff.take();
        let mut saved = history.saved.take();
        if let (Some(s), Some(i)) = (saved.as_mut(), inner.as_ref()) {
            // What the view's prefs are holds across it, as in the web UI, where they're global.
            s.take_prefs(i);
            // It may have been colouring, or still reading, when it was put aside.
            s.generation = i.generation.max(s.generation) + 1;
            s.keep_scroll();
        }
        tab.diff = saved;
        tab.keys = KeyArea::Files;
        // Over the rebase editor: it shows again, with the keyboard (as `close_file`).
        if let Some(focus) = tab.rebase_focus() {
            tab.keys = KeyArea::Graph;
            self.focus_next_frame = Some(focus);
        }
        let reread = tab.diff.is_some();
        self.close_history_walk(repo, &history);
        if reread {
            self.read_contents(false, cx);
        }
        cx.notify();
    }

    /// The next page; none while one is on its way.
    fn load_history(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let repo = tab.id;
        let Some(h) = tab.history.as_mut() else { return };
        if h.loading || !h.more || cfg!(test) {
            return;
        }
        h.loading = true;
        h.error = None;
        h.page += 1;
        let page = h.page;
        let (worktree, path, rev, skip) = (h.worktree.clone(), h.path.to_string(), h.rev.clone(), h.rows.len() as u32);
        let api = self.api.clone();
        let read = self.rt.spawn(async move {
            api.dispatch(Request::FileHistory {
                repo: crate::app::core_repo(repo),
                worktree,
                path,
                rev,
                skip,
                limit: PAGE,
            })
            .await
        });
        cx.spawn(async move |this, cx| {
            let result = read.await.unwrap_or_else(|e| Err(GbError::other(e.to_string())));
            this.update(cx, |this, cx| this.history_page_in(repo, page, result, cx)).ok();
        })
        .detach();
    }

    fn history_page_in(&mut self, repo: u32, page: u64, result: Result<Value, GbError>, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo) else { return };
        let Some(h) = tab.history.as_mut().filter(|h| h.page == page) else { return };
        let had = h.selected.clone();
        match result {
            Ok(v) => {
                let (rows, more) = rows_of(&v);
                h.with_page(rows, more);
            }
            Err(e) => {
                h.loading = false;
                h.error = Some(e.message.into());
            }
        }
        if h.selected != had {
            self.show_history_row(cx);
        }
        self.continue_seek(cx);
        cx.notify();
    }

    /// Selects a row of the list.
    fn select_history_row(&mut self, sha: SharedString, cx: &mut Context<Self>) {
        let Some(h) = self.tabs.get_mut(self.active).and_then(|t| t.history.as_mut()) else { return };
        if h.selected.as_ref() == Some(&sha) {
            return;
        }
        if let Some(i) = h.rows.iter().position(|r| r.sha == sha) {
            h.selected = Some(sha);
            h.list.scroll_to_reveal_item(i);
            self.show_history_row(cx);
        }
    }

    pub(crate) fn step_history(&mut self, down: bool, cx: &mut Context<Self>) {
        let Some(h) = self.tabs.get_mut(self.active).and_then(|t| t.history.as_mut()) else { return };
        if h.step(down) {
            self.show_history_row(cx);
        }
        cx.notify();
    }

    fn set_history_view(&mut self, view: HistoryView, cx: &mut Context<Self>) {
        let Some(h) = self.tabs.get_mut(self.active).and_then(|t| t.history.as_mut()) else { return };
        if h.view != view {
            h.view = view;
            self.show_history_row(cx);
            cx.notify();
        }
    }

    fn toggle_blame(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let diff = tab.diff.as_ref();
        let Some(h) = tab.history.as_mut() else { return };
        if h.no_blame(diff) {
            return;
        }
        h.blame_on = !h.blame_on;
        self.read_blame(cx);
        cx.notify();
    }

    /// Shows the selected row on the right: its file, or its commit's change to it.
    fn show_history_row(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let repo = tab.id;
        let Some(h) = tab.history.as_mut() else { return };
        let Some(row) = h.selected_row().cloned() else { return };
        h.generation += 1;
        let generation = h.generation;
        let view = h.view;
        if view == HistoryView::Changes && needs_file_list(&row) {
            let api = self.api.clone();
            let id = row.sha.to_string();
            let read = self.rt.spawn(async move {
                api.dispatch(Request::FileList {
                    repo: crate::app::core_repo(repo),
                    spec: DiffSpec::Commit { id, parent: 0 },
                })
                .await
            });
            cx.spawn(async move |this, cx| {
                let files = read
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .map(|v| file_changes(&v, &Origin::Commit { id: row.sha.to_string() }));
                this.update(cx, |this, cx| {
                    let live = this
                        .tabs
                        .iter()
                        .find(|t| t.id == repo)
                        .and_then(|t| t.history.as_ref())
                        .is_some_and(|h| h.generation == generation);
                    if live {
                        this.open_inner(changes_target(&row, files.as_deref()), ViewKind::Diff, false);
                        this.read_contents(false, cx);
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
            return;
        }
        match view {
            HistoryView::File if row.status == "D" => {
                self.open_inner(file_target(&row), ViewKind::File, true);
                self.with_diff(cx, |d| d.notice = Some(Notice::Deleted));
                if let Some(h) = self.tabs[self.active].history.as_mut() {
                    h.blame = BlameState::Idle;
                }
            }
            HistoryView::File => {
                self.open_inner(file_target(&row), ViewKind::File, true);
                self.read_contents(false, cx);
                self.read_blame(cx);
            }
            HistoryView::Changes => {
                self.open_inner(changes_target(&row, None), ViewKind::Diff, false);
                self.read_contents(false, cx);
            }
        }
    }

    fn open_inner(&mut self, file: FileChange, view: ViewKind, history_file: bool) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let prefs = tab.diff.as_ref().or(tab.history.as_ref().and_then(|h| h.saved.as_ref()));
        let mut state = DiffState::carrying(file, prefs);
        state.view = view;
        state.history_file = history_file;
        tab.diff = Some(state);
    }

    fn continue_seek(&mut self, cx: &mut Context<Self>) {
        let Some(h) = self.tabs.get_mut(self.active).and_then(|t| t.history.as_mut()) else { return };
        let Some((sha, pages)) = h.seek.clone() else { return };
        if h.rows.iter().any(|r| r.sha.as_ref() == sha) {
            h.seek = None;
            self.select_history_row(sha.into(), cx);
            return;
        }
        if !h.more || h.error.is_some() || pages == 0 {
            let short: String = sha.chars().take(SHORT_SHA).collect();
            h.seek = None;
            self.show_toast(format!("{short} isn't in this file's history"), cx);
            return;
        }
        if !h.loading {
            h.seek = Some((sha, pages - 1));
            self.load_history(cx);
        }
    }

    /// The list's width the last drag left (the web's `gitvolt.historyListWidth.v1`).
    fn saved_list_w(&self) -> f32 {
        self.prefs["historyListWidth"].as_f64().map_or(LIST_W, |w| (w as f32).clamp(LIST_MIN, LIST_MAX).round())
    }

    /// A drag's end or a reset: the list's width is kept for the next File History, this run's and the next's.
    pub(crate) fn keep_list_w(&mut self) {
        let Some(w) = self.tabs.get(self.active).and_then(|t| t.history.as_ref()).map(|h| h.list_w) else { return };
        if self.prefs["historyListWidth"].as_f64() != Some(f64::from(w)) {
            self.prefs["historyListWidth"] = json!(w);
            self.save_layout();
        }
    }

    pub(crate) fn on_list_resize(&mut self, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        let resizing = self.tabs.get(self.active).and_then(|t| t.history.as_ref()).and_then(|h| h.resizing);
        if let (Some((from, w)), Some(MouseButton::Left)) = (resizing, e.pressed_button) {
            self.with_history(|h| h.list_w = (w + e.position.x.as_f32() - from).clamp(LIST_MIN, LIST_MAX).round());
            cx.notify();
        }
    }

    pub(crate) fn end_list_resize(&mut self) {
        let mut was = false;
        self.with_history(|h| was = h.resizing.take().is_some());
        if was {
            self.keep_list_w();
        }
    }

    fn with_history(&mut self, f: impl FnOnce(&mut FileHistory)) {
        if let Some(h) = self.tabs.get_mut(self.active).and_then(|t| t.history.as_mut()) {
            f(h);
        }
    }
}

impl crate::app::Tab {
    /// The open file's state for `file`, a file with no history (new in the working tree) when File History is open: it
    /// goes over File History, which waits underneath (`centerView`'s `over`).
    pub(crate) fn over_history(&mut self, file: FileChange) -> DiffState {
        let under = self.history.take().map(|h| (h, self.diff.take()));
        let from = under.as_ref().map_or(self.diff.as_ref(), |(h, inner)| inner.as_ref().or(h.saved.as_ref()));
        let mut next = DiffState::carrying(file, from);
        next.history_under = under.map(Box::new);
        next
    }
}

#[cfg(test)]
mod tests;
