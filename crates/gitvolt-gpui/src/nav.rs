//! Back and Forward (`ui/src/nav/`): one history per repository tab, a list of places (at most `MAX_PLACES`) and a
//! cursor. A place is an MR/PR's view, a file in File View, a commit jumped to, or File History. Alt+←/→, the mouse's
//! side buttons and the palette's Go back / Go forward step through it; the place being left keeps its scroll (its
//! `capture`), and one that can't be shown any more says why, is dropped, and the step goes on past it.

use crate::app::GitVolt;
use crate::details::Origin;
use crate::diff::view::ViewKind;
use gpui::*;

pub(crate) const MAX_PLACES: usize = 50;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Place {
    Mr {
        number: u64,
        scroll: f32,
    },
    /// `commit`: a full id, or `worktree` for the working-tree file; `rendered`: a Markdown file's view.
    File {
        path: String,
        commit: String,
        rendered: bool,
        scroll: f32,
    },
    Commit {
        sha: String,
    },
    /// File History (Blame on or off) of `path` from `rev` (`None`: `worktree`'s HEAD).
    History {
        path: String,
        rev: Option<String>,
        worktree: String,
        blame: bool,
    },
}

impl Place {
    /// Its identity: two arrivals with the same key are the same place (`placeKey`).
    pub(crate) fn key(&self) -> String {
        match self {
            Place::Mr { number, .. } => format!("mr:{number}"),
            Place::File { path, commit, .. } => format!("file:{commit}:{path}"),
            Place::Commit { sha } => format!("commit:{sha}"),
            Place::History { path, rev, worktree, .. } => {
                format!("history:{worktree}:{}:{path}", rev.as_deref().unwrap_or("HEAD"))
            }
        }
    }

    fn same_kind(&self, other: &Place) -> bool {
        std::mem::discriminant(self) == std::mem::discriminant(other)
    }
}

/// What the open file was when last looked at: whether a new arrival in File View is one (`watch` in `repoPlaces.ts`).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Seen {
    key: String,
    file_view: bool,
    list: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct NavHistory {
    pub(crate) places: Vec<Place>,
    /// The current place; `None` with none.
    pub(crate) cursor: Option<usize>,
    pub(crate) seen: Option<Seen>,
}

impl NavHistory {
    fn current(&self) -> Option<&Place> {
        self.cursor.and_then(|c| self.places.get(c))
    }
}

/// `h` after arriving at `place` (`arrive`). The place already current: as it is. Otherwise the forward entries go;
/// `replace` swaps the current place when it's of the same kind (stepping through a list), else it adds one. The oldest
/// go past `MAX_PLACES`.
pub(crate) fn arrive(h: &NavHistory, place: Place, replace: bool) -> NavHistory {
    let cur = h.current();
    if cur.is_some_and(|c| c.key() == place.key()) {
        return h.clone();
    }
    let mut kept: Vec<Place> = h.cursor.map_or(Vec::new(), |c| h.places[..=c].to_vec());
    match (replace, cur) {
        (true, Some(c)) if c.same_kind(&place) => *kept.last_mut().expect("the current place") = place,
        _ => kept.push(place),
    }
    let places = kept.split_off(kept.len().saturating_sub(MAX_PLACES));
    NavHistory { cursor: Some(places.len() - 1), places, seen: h.seen.clone() }
}

/// The cursor a place back (`-1`) or forward (`1`); `None` at that end.
pub(crate) fn step(h: &NavHistory, dir: i8) -> Option<NavHistory> {
    let to = h.cursor? as i64 + i64::from(dir);
    (to >= 0 && (to as usize) < h.places.len()).then(|| NavHistory { cursor: Some(to as usize), ..h.clone() })
}

/// Without place `i`, which a step in `dir` reached and found gone: the cursor goes back on the place the step came
/// from, so the next step in `dir` goes past `i` (`dropAt`).
pub(crate) fn drop_at(h: &NavHistory, i: usize, dir: i8) -> NavHistory {
    let mut places = h.places.clone();
    if i < places.len() {
        places.remove(i);
    }
    let cursor = if dir < 0 { i as i64 } else { i as i64 - 1 };
    let cursor = (!places.is_empty()).then(|| cursor.clamp(0, places.len() as i64 - 1) as usize);
    NavHistory { places, cursor, seen: h.seen.clone() }
}

/// The commit a File View shows its file at: `worktree` for the working-tree file, the commit for one at a commit; `None`
/// for a deleted file (`fileCommitOf`).
fn file_commit(tab: &crate::app::Tab, d: &crate::diff::view::DiffState) -> Option<String> {
    match d.file.new["kind"].as_str() {
        Some("worktree") => return Some("worktree".into()),
        Some("atCommit") => return d.file.new["commit"].as_str().map(str::to_string),
        Some("absent") => return None,
        _ => {}
    }
    match &d.file.origin {
        Origin::Wip { .. } => Some("worktree".into()),
        Origin::Commit { id } if !id.is_empty() => Some(id.clone()),
        Origin::Commit { .. } => match &tab.compare.as_ref()?.to {
            crate::selection::CompareTo::Commit(to) => Some(to.clone()),
            crate::selection::CompareTo::Worktree(_) => Some("worktree".into()),
        },
    }
}

impl GitVolt {
    /// Whether a Markdown file at `path` shows rendered: the pick, unless it's the file showing Source for now.
    fn md_rendered_for(&self, path: &str) -> bool {
        self.prefs["markdownView"] != "source" && !crate::md::files::source_for(path)
    }

    /// The open file's place, when it's in File View.
    fn open_file_place(&self, tab: &crate::app::Tab) -> Option<Place> {
        let d = tab.diff.as_ref().filter(|d| d.view == ViewKind::File)?;
        let commit = file_commit(tab, d)?;
        let rendered = crate::md::files::is_markdown(&d.file) && self.md_rendered_for(&d.file.path);
        Some(Place::File { path: d.file.path.to_string(), commit, rendered, scroll: 0. })
    }

    /// `place` as it is now, when it's what shows: its scroll, its view, its Blame (`capture`).
    fn captured(&self, place: &Place) -> Place {
        let Some(tab) = self.tabs.get(self.active) else { return place.clone() };
        match place {
            Place::Mr { number, .. } if tab.forge.open_mr == Some(*number) => {
                let scroll = tab.mr_views.get(number).map_or(0., |u| -u.scroll.offset().y.as_f32());
                Place::Mr { number: *number, scroll }
            }
            Place::File { .. } => match (self.open_file_place(tab), tab.diff.as_ref()) {
                (Some(Place::File { path, commit, rendered, .. }), Some(d))
                    if Place::File { path: path.clone(), commit: commit.clone(), rendered, scroll: 0. }.key()
                        == place.key() =>
                {
                    let shown_md = d.md.as_ref().filter(|_| rendered).map(|m| m.state.borrow().scroll);
                    Place::File { path, commit, rendered, scroll: shown_md.unwrap_or(d.scroll) }
                }
                _ => place.clone(),
            },
            Place::History { path, rev, worktree, .. } => {
                match tab.history.as_ref().filter(|h| h.shows(path, rev.as_deref(), worktree)) {
                    Some(h) => Place::History {
                        path: path.clone(),
                        rev: rev.clone(),
                        worktree: worktree.clone(),
                        blame: h.blame_on(),
                    },
                    None => place.clone(),
                }
            }
            _ => place.clone(),
        }
    }

    fn with_nav(&mut self, f: impl FnOnce(&NavHistory) -> NavHistory) {
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.nav = f(&tab.nav);
        }
    }

    /// An arrival at `place` in the active tab: the place being left keeps its scroll first (`recordPlace`).
    pub(crate) fn record_place(&mut self, place: Place, replace: bool) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let Some(cur) = tab.nav.current().cloned() else { return self.with_nav(|h| arrive(h, place, replace)) };
        if cur.key() == place.key() {
            return;
        }
        let now = self.captured(&cur);
        self.with_nav(|h| {
            let mut h = h.clone();
            if let Some(c) = h.cursor {
                h.places[c] = now;
            }
            arrive(&h, place, replace)
        });
    }

    /// Each frame, as the web's store subscription: a file newly in File View is a place, from anywhere (the file list, a
    /// menu, the palette, a link); another file of the same list while one's in File View (stepping through "View all
    /// files") replaces it. Diff View adds none, nor does a file while File History is open: it's the place.
    pub(crate) fn nav_watch(&mut self) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let now = tab.diff.as_ref().map(|d| Seen {
            key: format!("{:?}|{}|{}", d.file.origin, d.file.path, d.file.new),
            file_view: d.view == ViewKind::File,
            list: format!("{:?}|{:?}", d.file.origin, tab.compare.as_ref().map(|c| (&c.from, format!("{:?}", c.to)))),
        });
        if now == tab.nav.seen {
            return;
        }
        // Another file shown ends a file's Source for now.
        if let Some(d) = tab.diff.as_ref() {
            crate::md::files::end_source_for(Some(&d.file.path));
        }
        let prev = tab.nav.seen.clone();
        let place = now
            .as_ref()
            .filter(|n| {
                n.file_view && tab.history.is_none() && !prev.as_ref().is_some_and(|p| p.key == n.key && p.file_view)
            })
            .and_then(|_| self.open_file_place(tab));
        let stepping = matches!((&prev, &now), (Some(p), Some(n)) if p.file_view && p.list == n.list);
        if let Some(place) = place {
            self.record_place(place, stepping);
        }
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.nav.seen = now;
        }
    }

    /// A file opened by name (a pasted path, a link, the palette): a place of its own, recorded before it opens, never
    /// in the place of the one open (web: `openFileAt`'s `record`).
    pub(crate) fn record_file_place(&mut self, path: &str, commit: &str) {
        let rendered = crate::md::files::is_markdown_path(path) && self.md_rendered_for(path);
        self.record_place(
            Place::File { path: path.to_string(), commit: commit.to_string(), rendered, scroll: 0. },
            false,
        );
    }

    /// A commit jumped to (a pasted id, a SHA link, an MR/PR's commit row): a place, recorded before the jump.
    pub(crate) fn go_to_sha_place(&mut self, sha: &str, cx: &mut Context<Self>) {
        if self.in_graph(sha) {
            self.record_place(Place::Commit { sha: sha.to_string() }, false);
        }
        self.go_to_sha(sha, cx);
    }

    /// A side button's Back or Forward, in a repository's tab, while no menu or dialog is open and no field or editor
    /// has the keyboard (web: `navSuppressed`).
    pub(crate) fn nav_button(&mut self, dir: i8, window: &Window, cx: &mut Context<Self>) {
        let open = crate::ui::menu::is_open(cx)
            || !crate::ui::modal::ids(cx).is_empty()
            || crate::ui::input::is_typing(window);
        if !open && self.tabs.get(self.active).is_some_and(|t| !t.is_open_tab()) {
            self.nav_go(dir, cx);
        }
    }

    /// Go back (`-1`) or forward (`1`) in the active tab: the next place that can still be shown.
    pub(crate) fn nav_go(&mut self, dir: i8, cx: &mut Context<Self>) {
        if self.ask_unsaved(move |v, cx| v.nav_go(dir, cx), cx) {
            return;
        }
        let Some(tab) = self.tabs.get(self.active) else { return };
        let Some(cur) = tab.nav.current().cloned() else { return };
        let now = self.captured(&cur);
        self.with_nav(|h| {
            let mut h = h.clone();
            if let Some(c) = h.cursor {
                h.places[c] = now;
            }
            h
        });
        self.nav_step(dir, cx);
    }

    /// The next place in `dir` that can still be shown. A file is looked for first: one gone from its commit or the
    /// working tree says so and is stepped past (web: `openFileAt`).
    fn nav_step(&mut self, dir: i8, cx: &mut Context<Self>) {
        loop {
            let Some(tab) = self.tabs.get(self.active) else { return };
            let Some(next) = step(&tab.nav, dir) else { return };
            let at = next.cursor.expect("a step lands on a place");
            let place = next.places[at].clone();
            if let Place::File { path, commit, .. } = &place
                && (commit == "worktree" || self.in_graph(commit))
                && let Some(probe) = self.probe_file(path, commit)
            {
                let (id, places, cursor) = (tab.id, tab.nav.places.clone(), tab.nav.cursor);
                cx.spawn(async move |this, cx| {
                    let there = probe.await.unwrap_or(false);
                    this.update(cx, |this, cx| {
                        // Something else moved meanwhile: this step is over.
                        let Some(tab) = this.tabs.get(this.active) else { return };
                        if tab.id != id || tab.nav.places != places || tab.nav.cursor != cursor {
                            return;
                        }
                        let Place::File { path, commit, .. } = &place else { return };
                        this.with_nav(|_| next);
                        if there && this.restore_place(&place, cx) {
                            this.nav_watch();
                            return cx.notify();
                        }
                        if !there {
                            this.show_toast(missing_file(path, commit), cx);
                        }
                        this.with_nav(|h| drop_at(h, at, dir));
                        this.nav_step(dir, cx);
                    })
                    .ok();
                })
                .detach();
                return;
            }
            self.with_nav(|_| next);
            if self.restore_place(&place, cx) {
                // What the restore opened is the current place: watching it adds nothing.
                self.nav_watch();
                if let Place::Mr { number, .. } = place {
                    self.check_mr_place(number, at, dir, cx);
                }
                return cx.notify();
            }
            self.with_nav(|h| drop_at(h, at, dir));
        }
    }

    /// An MR/PR stepped back or forward to that nothing is known about is loaded at once; still unknown then, it says
    /// so, closes and is passed (web: `mrPlaces.ts`).
    fn check_mr_place(&mut self, number: u64, at: usize, dir: i8, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        if tab.forge.details.contains_key(&number) || tab.forge.known_mr(number).is_some() {
            return;
        }
        let (id, places) = (tab.id, tab.nav.places.clone());
        cx.spawn(async move |this, cx| {
            // A test has no forge to ask: nothing gets known.
            if !cfg!(test) {
                crate::forge::poll::refresh_mr(&this, id, number, cx).await;
            }
            this.update(cx, |this, cx| {
                // Something else moved meanwhile: this step is over.
                let Some(tab) = this.tabs.get(this.active) else { return };
                if tab.id != id || tab.nav.places != places || tab.nav.cursor != Some(at) {
                    return;
                }
                if tab.forge.details.contains_key(&number) || tab.forge.known_mr(number).is_some() {
                    return;
                }
                let shown = tab.forge.open_mr == Some(number);
                let name = crate::forge::text::mr_ref(
                    tab.forge.kind.unwrap_or(gitvolt_core::forge::ForgeKind::GitLab),
                    number,
                );
                if shown {
                    this.forge_close_mr(id, cx);
                }
                this.show_toast(format!("Couldn't load {name}"), cx);
                this.with_nav(|h| drop_at(h, at, dir));
                this.nav_step(dir, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Whether `path` is there at `commit` (`worktree`: in the working tree), read before a file opens; `None` with
    /// nothing to ask (a test, no repository tab).
    pub(crate) fn probe_file(&self, path: &str, commit: &str) -> Option<tokio::task::JoinHandle<bool>> {
        if cfg!(test) {
            return None;
        }
        let tab = self.tabs.get(self.active).filter(|t| !t.is_open_tab())?;
        let (api, repo, worktree) = (self.api.clone(), crate::app::core_repo(tab.id), tab.worktree.clone());
        let (path, commit) = (path.to_string(), commit.to_string());
        Some(self.rt.spawn(async move {
            if commit == "worktree" {
                let kind = api.dispatch(gitvolt_core::api::Request::WorktreePathKind { repo, worktree, path }).await;
                return kind.is_ok_and(|v| v == "file");
            }
            let files = api.dispatch(gitvolt_core::api::Request::TreeFiles { repo, id: commit }).await;
            files.ok().and_then(|v| serde_json::from_value::<Vec<String>>(v).ok()).is_some_and(|l| l.contains(&path))
        }))
    }

    /// A file link's target (a Markdown file's link): looked for first, as Back/Forward's; a place once it opens, at
    /// `anchor`'s heading if given.
    pub(crate) fn open_file_checked(
        &mut self,
        path: &str,
        commit: &str,
        anchor: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if commit != "worktree" && !self.in_graph(commit) {
            let short: String = commit.chars().take(crate::model::SHORT_SHA).collect();
            return self.show_toast(format!("{short} isn't in the loaded history"), cx);
        }
        let open = move |this: &mut Self, path: &str, commit: &str, cx: &mut Context<Self>| {
            match commit {
                "worktree" => this.open_worktree_file(path, cx),
                sha => this.open_path_at(path, sha, false, cx),
            }
            if let Some(diff) = this.tabs.get_mut(this.active).and_then(|t| t.diff.as_mut()) {
                diff.md_anchor = anchor;
            }
        };
        let Some(probe) = self.probe_file(path, commit) else { return open(self, path, commit, cx) };
        let id = self.tabs.get(self.active).map(|t| t.id);
        let (path, commit) = (path.to_string(), commit.to_string());
        cx.spawn(async move |this, cx| {
            let there = probe.await.unwrap_or(false);
            this.update(cx, |this, cx| {
                if this.tabs.get(this.active).map(|t| t.id) != id {
                    return;
                }
                if there {
                    open(this, &path, &commit, cx);
                } else {
                    this.show_toast(missing_file(&path, &commit), cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Shows `place` again; `false` when it can't be, having said why.
    fn restore_place(&mut self, place: &Place, cx: &mut Context<Self>) -> bool {
        let Some(tab_id) = self.tabs.get(self.active).map(|t| t.id) else { return false };
        let short = |s: &str| s.chars().take(crate::model::SHORT_SHA).collect::<String>();
        match place {
            Place::Mr { number, scroll } => {
                if self.tabs.get(self.active).and_then(|t| t.forge.kind).is_none() {
                    self.show_toast(format!("Couldn't load !{number}"), cx);
                    return false;
                }
                self.forge_open_mr(tab_id, *number, cx);
                if let Some(ui) = self.tabs.get(self.active).and_then(|t| t.mr_views.get(number)) {
                    ui.scroll.set_offset(point(px(0.), px(-scroll)));
                }
                true
            }
            Place::Commit { sha } => {
                if !self.in_graph(sha) {
                    self.show_toast(format!("{} isn't in the loaded history", short(sha)), cx);
                    return false;
                }
                self.close_mr_view(tab_id, cx);
                self.go_to_sha(sha, cx);
                true
            }
            Place::File { path, commit, rendered, scroll } => {
                if commit != "worktree" && !self.in_graph(commit) {
                    self.show_toast(format!("{} isn't in the loaded history", short(commit)), cx);
                    return false;
                }
                if crate::md::files::is_markdown_path(path) && self.md_rendered_for(path) != *rendered {
                    self.prefs["markdownView"] = serde_json::json!(if *rendered { "rendered" } else { "source" });
                    self.save_layout();
                }
                self.close_mr_view(tab_id, cx);
                self.show_file_commit(commit, cx);
                let Some(tab) = self.tabs.get_mut(self.active) else { return false };
                tab.history = None;
                match commit.as_str() {
                    "worktree" => self.open_worktree_file(path, cx),
                    sha => self.open_path_at(path, sha, false, cx),
                }
                if let Some(d) = self.tabs.get_mut(self.active).and_then(|t| t.diff.as_mut()) {
                    d.restore_scroll(*scroll, *rendered);
                }
                true
            }
            Place::History { path, rev, worktree, blame } => {
                self.close_mr_view(tab_id, cx);
                self.open_history_at(path, rev.clone(), worktree, *blame, cx);
                true
            }
        }
    }

    /// A pasted path's file, as the web's `runGoto`: in the working tree when this worktree has changes (its WIP row), else
    /// at its HEAD commit, that commit's details beside it, with View all files on and its row shown in the list; its
    /// `lines` selected if given, in its source. `note`: said once it's open.
    pub(crate) fn open_pasted_file(
        &mut self,
        path: &str,
        lines: Option<(u32, u32)>,
        note: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let commit = pasted_file_commit(tab.graph.as_deref(), &tab.worktree);
        let wip = commit == "worktree";
        let was_all = if wip { tab.wip.all_files } else { tab.all_files };
        // Lines show in the source: a Markdown file's rather than its rendered view, a CSV or TSV file's rather than
        // its table.
        if lines.is_some()
            && (crate::md::files::is_markdown_path(path) || crate::delimited::delimiter_of(path).is_some())
        {
            crate::md::files::show_source_for(path);
        }
        let place = Place::File {
            path: path.to_string(),
            commit: commit.clone(),
            rendered: crate::md::files::is_markdown_path(path) && self.md_rendered_for(path),
            scroll: 0.,
        };
        if !self.restore_place(&place, cx) {
            return;
        }
        if let Some((start, end)) = lines {
            self.with_diff(cx, |d| {
                d.pending_line = Some(start.saturating_sub(1));
                d.pending_select_to = Some(end.saturating_sub(1));
            });
        }
        // View all files, which goes off again once this file closes, unless it's toggled meanwhile.
        if !was_all {
            if wip { self.toggle_wip_all_files(cx) } else { self.toggle_all_files(cx) }
        }
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        if !was_all {
            tab.all_files_restore = Some(wip);
        }
        let id = tab.id;
        tab.pending_reveal = Some(crate::details::Reveal {
            path: path.to_string(),
            list: commit,
            at: std::time::Instant::now(),
            folder: false,
        });
        self.take_reveal(id);
        if let Some(note) = note {
            self.show_toast(note, cx);
        }
    }

    /// The open file that turned View all files on closed: it goes off again (web: `restoreAllFilesOnClose`).
    pub(crate) fn restore_all_files(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active).filter(|t| t.diff.is_none()) else { return };
        let Some(wip) = tab.all_files_restore.take() else { return };
        match wip {
            true if tab.wip.all_files => self.toggle_wip_all_files(cx),
            false if tab.all_files => self.toggle_all_files(cx),
            _ => {}
        }
    }

    /// A pasted folder, as the web's `runGoto`: the files of this worktree (its WIP row's when it has changes, else its
    /// HEAD commit's), every one of them and as a tree, the folder opened in the list with the cursor on it.
    pub(crate) fn reveal_pasted_folder(&mut self, path: &str, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let (id, list) = (tab.id, pasted_file_commit(tab.graph.as_deref(), &tab.worktree));
        self.close_mr_view(id, cx);
        self.show_file_commit(&list, cx);
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        tab.pending_reveal = Some(crate::details::Reveal {
            path: path.to_string(),
            list: list.clone(),
            at: std::time::Instant::now(),
            folder: true,
        });
        match list.as_str() {
            "worktree" if !tab.wip.all_files => self.toggle_wip_all_files(cx),
            "worktree" => {}
            _ if !tab.all_files => self.toggle_all_files(cx),
            _ => {}
        }
        self.tree_for_session();
        self.take_reveal(id);
        cx.notify();
    }

    /// The MR/PR view, which would cover what a place shows, closed.
    fn close_mr_view(&mut self, tab: u32, cx: &mut Context<Self>) {
        if self.tabs.iter().any(|t| t.id == tab && t.forge.open_mr.is_some()) {
            self.forge_close_mr(tab, cx);
        }
    }

    /// Selects `commit`'s row (or the worktree's WIP row) unless the selection already shows its files.
    fn show_file_commit(&mut self, commit: &str, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let Some(g) = tab.graph.as_ref() else { return };
        let shows = match commit {
            "worktree" => tab.selected.and_then(|i| g.rows.get(i)).is_some_and(|r| r.worktree.is_some()),
            sha => {
                tab.selected.and_then(|i| g.rows.get(i)).is_some_and(|r| r.sha.as_ref() == sha)
                    || tab
                        .compare
                        .as_ref()
                        .is_some_and(|c| matches!(&c.to, crate::selection::CompareTo::Commit(to) if to == sha))
            }
        };
        if shows {
            return;
        }
        let worktree = tab.worktree.clone();
        let row = match commit {
            "worktree" => g.rows.iter().position(|r| r.worktree.as_deref() == Some(worktree.as_str())),
            sha => g.by_sha.get(sha).copied(),
        };
        if let Some(row) = row {
            self.select(row, cx);
        }
    }
}

/// A file that isn't where a place or a link said: `<path> isn't in <sha>`, or in the working tree.
fn missing_file(path: &str, commit: &str) -> String {
    match commit {
        "worktree" => format!("{path} isn't in the working tree"),
        sha => format!("{path} isn't in {}", &sha[..crate::model::SHORT_SHA.min(sha.len())]),
    }
}

/// What a pasted path opens its file at: `worktree` when `worktree` has a WIP row (its changes), else its HEAD commit
/// when the graph holds it (web: `filesOf`).
fn pasted_file_commit(g: Option<&crate::model::GraphView>, worktree: &str) -> String {
    let Some(g) = g else { return "worktree".into() };
    if g.rows.iter().any(|r| r.worktree.as_deref() == Some(worktree)) {
        return "worktree".into();
    }
    g.worktrees
        .iter()
        .find(|w| w.path == worktree)
        .and_then(|w| w.head.clone())
        .or_else(|| g.head_sha.clone())
        .filter(|h| g.by_sha.contains_key(h))
        .unwrap_or_else(|| "worktree".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    /// A pasted path opens at HEAD when the worktree is clean, in the working tree when it has changes or HEAD isn't loaded.
    #[test]
    fn a_pasted_file_opens_at_head_unless_the_worktree_has_changes() {
        use crate::model::{GraphView, RowView};
        use gitvolt_graph::NodeKind;
        let row = |id: &str, worktree: Option<&str>| RowView {
            id: id.to_string().into(),
            kind: NodeKind::Commit,
            lane: 0,
            color: 0,
            segments: Vec::new(),
            summary: SharedString::default(),
            author: SharedString::default(),
            date: SharedString::default(),
            time: 0,
            author_time: 0,
            sha: id.to_string().into(),
            initials: SharedString::default(),
            avatar: 0,
            chips: Vec::new(),
            worktree: worktree.map(str::to_string),
            email: String::new(),
            parents: Vec::new(),
            stash_branch: None,
            mr_refs: Vec::new(),
            body: SharedString::default(),
            wip: None,
            collapsed: None,
            fold: None,
            ghosts: Vec::new(),
        };
        let graph = |rows: Vec<RowView>, head: &str| {
            let by_sha = rows
                .iter()
                .enumerate()
                .filter(|(_, r)| r.worktree.is_none())
                .map(|(i, r)| (r.id.to_string(), i))
                .collect();
            let wt = gitvolt_graph::GraphWorktree {
                path: "/w".into(),
                branch: None,
                head: Some(head.into()),
                is_main: true,
                locked: false,
                in_progress: None,
            };
            GraphView {
                reword: Default::default(),
                rows,
                max_lanes: 1,
                head_row: None,
                head_branch: SharedString::default(),
                truncated: false,
                by_sha,
                head_sha: Some(head.into()),
                worktrees: vec![wt],
                in_progress: Default::default(),
                membership: Vec::new(),
                pinned_refs: Vec::new(),
                open_worktree: None,
                view: None,
                fork: None,
            }
        };
        assert_eq!(pasted_file_commit(Some(&graph(vec![row(A, None)], A)), "/w"), A);
        assert_eq!(pasted_file_commit(Some(&graph(vec![row("wip", Some("/w")), row(A, None)], A)), "/w"), "worktree");
        assert_eq!(
            pasted_file_commit(Some(&graph(vec![row(A, None)], "b")), "/w"),
            "worktree",
            "HEAD not in the loaded history"
        );
        assert_eq!(pasted_file_commit(None, "/w"), "worktree");
    }
    /// A pasted file with lines: in its source, every file listed and its row shown, until it closes; a View all files
    /// toggled meanwhile stays as it's left.
    #[gpui::test]
    fn a_pasted_file_shows_every_file_until_it_closes_and_its_lines_in_the_source(cx: &mut TestAppContext) {
        let (window, mut cx, _runtime) = crate::app::tests::with_rows(cx, 1);
        window
            .update(&mut cx, |v, _, cx| {
                v.open_pasted_file("docs/guide.md", Some((3, 5)), None, cx);
                let tab = &v.tabs[0];
                let d = tab.diff.as_ref().expect("open");
                assert_eq!((d.file.path.as_ref(), d.view), ("docs/guide.md", ViewKind::File));
                assert_eq!((d.pending_line, d.pending_select_to), (Some(2), Some(4)));
                assert!(crate::md::files::source_for("docs/guide.md"), "Source for this file only");
                assert!(tab.wip.all_files && tab.all_files_restore == Some(true));
                assert!(tab.pending_reveal.as_ref().is_some_and(|r| r.path == "docs/guide.md" && !r.folder));
                assert!(matches!(tab.nav.places.last(), Some(Place::File { rendered: false, .. })));
                v.tabs[0].diff = None;
                v.restore_all_files(cx);
                assert!(!v.tabs[0].wip.all_files, "off again once it closes");
                // Toggled off and on again while it's open: left on.
                v.open_pasted_file("src/a.rs", None, None, cx);
                v.toggle_wip_all_files(cx);
                v.toggle_wip_all_files(cx);
                v.tabs[0].diff = None;
                v.restore_all_files(cx);
                assert!(v.tabs[0].wip.all_files);
            })
            .unwrap();
    }

    #[test]
    fn a_files_source_for_now_ends_when_another_shows_or_a_view_is_picked() {
        crate::md::files::show_source_for("notes.md");
        crate::md::files::end_source_for(Some("notes.md"));
        assert!(crate::md::files::source_for("notes.md"), "itself shown again");
        crate::md::files::end_source_for(Some("other.md"));
        assert!(!crate::md::files::source_for("notes.md"));
        crate::md::files::show_source_for("t.csv");
        crate::md::files::end_source_for(None);
        assert!(!crate::md::files::source_for("t.csv"));
    }

    fn mr(number: u64) -> Place {
        Place::Mr { number, scroll: 0. }
    }

    /// Back to an MR nothing is known about, even once loaded: "Couldn't load !5", its view closed, and on past it.
    #[gpui::test]
    fn an_mr_place_that_cant_load_says_so_closes_and_is_passed(cx: &mut TestAppContext) {
        let (window, mut cx, _runtime) = crate::app::tests::with_rows(cx, 3);
        let commit = Place::Commit { sha: format!("{:040}", 1) };
        window
            .update(&mut cx, |v, _, cx| {
                let tab = &mut v.tabs[0];
                tab.forge.kind = Some(gitvolt_core::forge::ForgeKind::GitLab);
                tab.forge.open_mr = Some(7);
                tab.nav = NavHistory { places: vec![commit.clone(), mr(5), mr(7)], cursor: Some(2), seen: None };
                v.nav_go(-1, cx);
                assert_eq!(v.tabs[0].forge.open_mr, Some(5), "shown while it loads");
            })
            .unwrap();
        cx.run_until_parked();
        let toast = cx.update(|_, cx| crate::ui::toast::message(cx)).map(|m| m.to_string());
        assert_eq!(toast.as_deref(), Some("Couldn't load !5"));
        window
            .read_with(&cx, |v, _| {
                let tab = &v.tabs[0];
                assert_eq!(tab.forge.open_mr, None);
                assert_eq!((tab.nav.places.clone(), tab.nav.cursor), (vec![commit.clone(), mr(7)], Some(0)));
            })
            .unwrap();
    }

    /// A side button does nothing while a field has the keyboard (`navSuppressed`).
    #[gpui::test]
    fn a_side_button_leaves_a_field_alone(cx: &mut TestAppContext) {
        let (window, mut cx, _runtime) = crate::app::tests::with_rows(cx, 3);
        let at = |n: usize| Place::Commit { sha: format!("{n:040}") };
        window
            .update(&mut cx, |v, window, cx| {
                v.tabs[0].nav = NavHistory { places: vec![at(1), at(2)], cursor: Some(1), seen: None };
                v.start_tab_rename(0, window, cx);
            })
            .unwrap();
        cx.run_until_parked();
        window.update(&mut cx, |v, window, cx| v.nav_button(-1, window, cx)).unwrap();
        assert_eq!(window.read_with(&cx, |v, _| v.tabs[0].nav.cursor).unwrap(), Some(1));
        window.update(&mut cx, |v, window, cx| window.focus(&v.focus, cx)).unwrap();
        cx.run_until_parked();
        window.update(&mut cx, |v, window, cx| v.nav_button(-1, window, cx)).unwrap();
        assert_eq!(window.read_with(&cx, |v, _| v.tabs[0].nav.cursor).unwrap(), Some(0));
    }
    fn file(path: &str) -> Place {
        Place::File { path: path.into(), commit: A.into(), rendered: true, scroll: 0. }
    }
    fn commit(sha: &str) -> Place {
        Place::Commit { sha: sha.into() }
    }
    fn keys(h: &NavHistory) -> Vec<String> {
        h.places.iter().map(Place::key).collect()
    }
    fn chain(places: Vec<Place>) -> NavHistory {
        places.into_iter().fold(NavHistory::default(), |h, p| arrive(&h, p, false))
    }

    #[test]
    fn a_push_appends_the_place_and_moves_the_cursor_onto_it() {
        let h = chain(vec![mr(12), file("README.md")]);
        assert_eq!(keys(&h), ["mr:12", &format!("file:{A}:README.md")]);
        assert_eq!(h.cursor, Some(1));
    }

    #[test]
    fn arriving_at_the_place_already_current_changes_nothing() {
        let h = chain(vec![Place::Mr { number: 12, scroll: 300. }]);
        assert_eq!(arrive(&h, mr(12), false), h);
    }

    #[test]
    fn going_somewhere_new_after_back_drops_the_forward_entries() {
        let h = chain(vec![mr(1), mr(2), mr(3)]);
        let back = step(&step(&h, -1).unwrap(), -1).unwrap();
        assert_eq!(keys(&arrive(&back, commit("c1"), false)), ["mr:1", "commit:c1"]);
    }

    #[test]
    fn it_keeps_at_most_max_places_dropping_the_oldest() {
        let h = chain((1..=MAX_PLACES as u64 + 5).map(mr).collect());
        assert_eq!(h.places.len(), MAX_PLACES);
        assert_eq!(h.places[0].key(), "mr:6");
        assert_eq!(h.cursor, Some(MAX_PLACES - 1));
    }

    #[test]
    fn replace_swaps_the_current_place_for_one_of_the_same_kind_and_pushes_otherwise() {
        let h = chain(vec![file("a.md"), mr(12)]);
        assert_eq!(keys(&arrive(&h, mr(5), true)), [&format!("file:{A}:a.md"), "mr:5"]);
        assert_eq!(keys(&arrive(&h, commit("c1"), true)), [&format!("file:{A}:a.md"), "mr:12", "commit:c1"]);
        assert_eq!(keys(&arrive(&NavHistory::default(), mr(5), true)), ["mr:5"]);
    }

    #[test]
    fn step_stops_at_either_end() {
        let h = chain(vec![mr(1), mr(2)]);
        assert!(step(&h, 1).is_none());
        assert_eq!(step(&h, -1).unwrap().cursor, Some(0));
        assert!(step(&step(&h, -1).unwrap(), -1).is_none());
        assert!(step(&NavHistory::default(), -1).is_none());
    }

    #[test]
    fn drop_at_removes_a_place_and_leaves_the_cursor_on_the_one_the_step_came_from() {
        let h = NavHistory { places: vec![mr(1), mr(2), mr(3)], cursor: Some(1), seen: None };
        // Back from !3 to !2, and !2 is gone: the cursor is on !3, now at index 1.
        assert_eq!(drop_at(&h, 1, -1), NavHistory { places: vec![mr(1), mr(3)], cursor: Some(1), seen: None });
        // Forward from !1 to !2, and !2 is gone: the cursor is on !1.
        assert_eq!(drop_at(&h, 1, 1), NavHistory { places: vec![mr(1), mr(3)], cursor: Some(0), seen: None });
        assert_eq!(drop_at(&NavHistory { places: vec![mr(1)], cursor: Some(0), seen: None }, 0, -1).cursor, None);
    }

    #[test]
    fn a_places_identity_is_its_key() {
        assert_eq!(
            Place::History { path: "a.rs".into(), rev: None, worktree: "/w".into(), blame: true }.key(),
            "history:/w:HEAD:a.rs"
        );
        assert_eq!(
            Place::File { path: "a.md".into(), commit: "worktree".into(), rendered: false, scroll: 9. }.key(),
            "file:worktree:a.md"
        );
    }
}
