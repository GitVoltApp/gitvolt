//! Reading the WIP lists, and staging, unstaging and discarding (`ui/src/stage/*`), with the open file following
//! its change from list to list.

use super::lists::paths_of;
use super::{Which, files_word};
use crate::app::{GitVolt, KeyArea, Tab};
use crate::details::{Cursor, FileChange, Files, Origin, UNCHANGED};
use crate::diff::view::DiffState;
use crate::ui::arm::{self, ArmRequest, Origin as ArmOrigin};
use crate::write::{Write, WriteCtx, call};
use gitvolt_core::api::Request;
use gpui::prelude::*;
use gpui::*;
use serde_json::{Value, json};

/// `{ armed label, whether it's disabled and why }` for Discard on `files` of a row named `name`.
fn discard_arm(n: usize, name: &str) -> String {
    if n == 1 {
        format!("Click again to discard {name}")
    } else {
        format!("Click again to discard {n} files in {name}")
    }
}

/// The open diff's place in its WIP section before a whole-file write.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct AdvanceFrom {
    pub(super) staged: bool,
    pub(super) path: String,
    pub(super) order: Vec<String>,
}

/// Where the view goes after a whole-file write took the open file out of its section: the file now at
/// its place, else the one above; with the section empty, a stage or unstage follows the file (`None`),
/// a discard takes the other section's first file, or nothing (`Some(None)`).
pub(super) fn advance_target(from: &AdvanceFrom, files: &Files) -> Option<Option<FileChange>> {
    let which = if from.staged { Which::Staged } else { Which::Unstaged };
    let mine = files.section_files(which);
    if mine.iter().any(|f| f.path.as_ref() == from.path) {
        return None;
    }
    let listed = |p: &String| mine.iter().find(|f| f.path.as_ref() == p);
    let at = from.order.iter().position(|p| *p == from.path)?;
    let next = from.order[at + 1..].iter().find_map(listed).or_else(|| from.order[..at].iter().rev().find_map(listed));
    if let Some(f) = next {
        return Some(Some(f.clone()));
    }
    let other = files.section_files(if from.staged { Which::Unstaged } else { Which::Staged });
    if other.iter().any(|f| f.path.as_ref() == from.path) {
        return None;
    }
    Some(other.first().cloned())
}

/// Where the open file went: its section's copy with fresh sides, else the other section's, else
/// nowhere (discarded).
pub(super) fn follow_target(open: &FileChange, files: &Files) -> Option<FileChange> {
    let Origin::Wip { staged, .. } = &open.origin else { return Some(open.clone()) };
    let find = |w: Which| files.section_files(w).into_iter().find(|f| f.path == open.path);
    let (mine, other) = if *staged { (Which::Staged, Which::Unstaged) } else { (Which::Unstaged, Which::Staged) };
    find(mine).or_else(|| find(other))
}

impl GitVolt {
    /// Reads the panel for a WIP row: the worktree's unstaged changes, then its staged ones.
    /// One at a time for a worktree: a change meanwhile reads once more after it, so lists never land out of order.
    pub(crate) fn read_wip(&mut self, repo: u32, worktree: String, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo) else { return };
        match tab.wip_read.as_mut() {
            Some((w, again)) if *w == worktree => {
                *again = true;
                return;
            }
            _ => tab.wip_read = Some((worktree.clone(), false)),
        }
        if cfg!(test) {
            return;
        }
        let api = self.api.clone();
        let tree = worktree.clone();
        let read = self.rt.spawn(async move {
            let unstaged = api
                .dispatch(Request::FileList {
                    repo: crate::app::core_repo(repo),
                    spec: gitvolt_core::diff::DiffSpec::Wip { worktree: worktree.clone(), staged: false },
                })
                .await?;
            let staged = api
                .dispatch(Request::FileList {
                    repo: crate::app::core_repo(repo),
                    spec: gitvolt_core::diff::DiffSpec::Wip { worktree: worktree.clone(), staged: true },
                })
                .await?;
            let staging = api
                .dispatch(Request::StagingState { repo: crate::app::core_repo(repo), worktree: worktree.clone() })
                .await
                .ok();
            let identity =
                api.dispatch(Request::CommitIdentity { repo: crate::app::core_repo(repo), worktree }).await.ok();
            Ok::<_, gitvolt_core::error::GbError>((unstaged, staged, staging, identity))
        });
        cx.spawn(async move |this, cx| {
            let answer = crate::app::answer(read.await);
            this.update(cx, |this, cx| {
                if this.wip_read_done(repo, &tree) {
                    this.reread_wip(repo, cx);
                }
            })
            .ok();
            let (unstaged, staged, staging, identity) = match answer {
                Ok(lists) => lists,
                Err(error) => {
                    // The lists say why in their place (`WipSections`' alert).
                    this.update(cx, |this, cx| {
                        if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == repo) {
                            tab.files_error = Some((format!("wip:{tree}"), error));
                            cx.notify();
                        }
                    })
                    .ok();
                    return;
                }
            };
            this.update(cx, |this, cx| {
                if let Some(state) = staging.and_then(|s| serde_json::from_value(s).ok()) {
                    this.ops.staging.insert((crate::app::core_repo(repo), tree.clone()), state);
                }
                if let Some(id) = identity {
                    let who =
                        id["name"].as_str().zip(id["email"].as_str()).map(|(n, e)| (n.to_string(), e.to_string()));
                    if let Some(tab) = this.wip_tab_mut(repo) {
                        tab.wip.identity = Some(who);
                    }
                }
                this.put_wip(repo, tree.clone(), &unstaged, &staged, cx);
            })
            .ok();
        })
        .detach();
    }

    /// `worktree`'s panel read is in: whether a change meanwhile asked for another.
    pub(crate) fn wip_read_done(&mut self, repo: u32, worktree: &str) -> bool {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo) else { return false };
        match tab.wip_read.take_if(|(w, _)| w == worktree) {
            Some((_, again)) => again,
            None => false,
        }
    }

    /// Fresh lists for `worktree`: the panel shows them if it's on that row, and the open file follows.
    pub(crate) fn put_wip(
        &mut self,
        repo: u32,
        worktree: String,
        unstaged: &Value,
        staged: &Value,
        cx: &mut Context<Self>,
    ) {
        self.put_wip_lists(repo, worktree.clone(), unstaged, staged, cx);
        self.open_restored(repo, cx);
        self.follow_to_wip(repo, cx);
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo) else { return };
        if tab.wip_worktree().is_some_and(|w| w != worktree) {
            return;
        }
        // This read's: with the WIP row left meanwhile, a later read doesn't open it out of the blue.
        let Some(path) = tab.open_after_wip.take() else { return };
        let Some(listed) = tab.files.as_ref().filter(|f| f.wip.is_some()) else { return };
        let file = listed.changes.iter().find(|c| c.path.as_ref() == path).cloned();
        // Made to be typed into: a Markdown file in Source, a CSV or TSV file as text, whatever the picks are.
        if crate::md::files::is_markdown_path(&path) || crate::delimited::delimiter_of(&path).is_some() {
            crate::md::files::show_source_for(&path);
        }
        match file {
            Some(file) => self.open_change_as_file(file, cx),
            // An ignored path isn't in the Unstaged list: its working-tree file, as View all files opens it.
            None => self.open_worktree_file_in(&path, &worktree, cx),
        }
    }

    /// Go to working directory changes' open file, once the lists are in: the same file (by either path of a rename) on
    /// the WIP's side, unstaged before staged, in the same view, and the file list has the keys; else the graph has them.
    /// One the user opened meanwhile wins.
    fn follow_to_wip(&mut self, repo: u32, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo && t.selected == Some(0)) else { return };
        if tab.files.as_ref().is_none_or(|f| f.wip.is_none()) {
            return;
        }
        let Some((open, view)) = tab.wip_follow.take() else { return };
        let Some(files) = tab.files.as_ref().filter(|_| tab.diff.is_none()) else { return };
        let on = |staged: bool| {
            files.changes.iter().find(|c| {
                matches!(c.origin, Origin::Wip { staged: s, .. } if s == staged) && crate::app::same_file(c, &open)
            })
        };
        let Some(file) = on(false).or_else(|| on(true)).cloned() else {
            tab.keys = KeyArea::Graph;
            return cx.notify();
        };
        self.open_change(file, cx);
        self.with_diff(cx, |d| d.view = view);
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo) {
            tab.keys = KeyArea::Files;
        }
    }

    fn put_wip_lists(&mut self, repo: u32, worktree: String, unstaged: &Value, staged: &Value, cx: &mut Context<Self>) {
        let (closed, prefs) = (self.wip_closed, self.list_prefs());
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo) else { return };
        if tab.wip_worktree() != Some(worktree.as_str()) {
            return;
        }
        if tab.files_error.as_ref().is_some_and(|(key, _)| *key == format!("wip:{worktree}")) {
            tab.files_error = None;
        }
        let open_conflict = tab.diff.as_ref().is_some_and(|d| crate::merge::is_conflict(&d.file));
        match tab.files.as_mut().filter(|f| f.wip.is_some()) {
            Some(files) => {
                let listed = |f: &Files| -> Vec<(SharedString, bool)> {
                    f.changes
                        .iter()
                        .filter(|c| c.status != UNCHANGED)
                        .map(|c| (c.path.clone(), matches!(c.origin, Origin::Wip { staged: true, .. })))
                        .collect()
                };
                let before = listed(files);
                files.set_wip_lists(unstaged, staged);
                files.recall_folders(self.folder_memory.get(&tab.repo_path));
                let armed = tab.wip.discard_armed.take_if(|l| arm::armed_label(cx).as_ref() == Some(l));
                if armed.is_some() && listed(files) != before {
                    self.with_window(cx, arm::disarm);
                } else {
                    tab.wip.discard_armed = armed;
                }
            }
            None => {
                let mut files = Files::wip(worktree, unstaged, staged);
                if let Some(w) = files.wip.as_mut() {
                    w.closed = closed;
                }
                files.follow_prefs(prefs);
                files.rebuild();
                let (all_files, path) = (tab.wip.all_files, tab.repo_path.clone());
                self.seed_start_collapsed(&mut files);
                files.recall_folders(self.folder_memory.get(&path));
                let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo) else { return };
                tab.files = Some(files);
                if all_files {
                    self.read_worktree_paths(repo, cx);
                }
            }
        }
        // Resolved elsewhere (a row's Take, `git add`, Abort): the tool mustn't keep offering its buttons.
        if open_conflict {
            self.merge_left_resolved(repo, None, cx);
        }
        cx.notify();
    }

    fn set_discard_armed(&mut self, repo: u32, label: SharedString) {
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo) {
            tab.wip.discard_armed = Some(label);
        }
    }

    /// The panel's worktree lists, read again: a watched change.
    pub(crate) fn reread_wip(&mut self, repo: u32, cx: &mut Context<Self>) {
        let Some(worktree) = self.tabs.iter().find(|t| t.id == repo).and_then(|t| t.wip_worktree()).map(str::to_string)
        else {
            return;
        };
        self.read_wip(repo, worktree, cx);
    }

    /// The open file's place, for a whole-file write.
    fn advance_from(&self, ctx: &WriteCtx) -> Option<AdvanceFrom> {
        let tab = self.tabs.iter().find(|t| t.id == ctx.repo)?;
        let diff = tab.diff.as_ref()?;
        let Origin::Wip { worktree, staged } = &diff.file.origin else { return None };
        if *worktree != ctx.worktree {
            return None;
        }
        let files = tab.files.as_ref()?;
        let order: Vec<String> = files
            .section_files(if *staged { Which::Staged } else { Which::Unstaged })
            .iter()
            .map(|f| f.path.to_string())
            .collect();
        order.contains(&diff.file.path.to_string()).then(|| AdvanceFrom {
            staged: *staged,
            path: diff.file.path.to_string(),
            order,
        })
    }

    /// Re-targets the open diff after a write's fresh lists.
    fn follow_open_file(&mut self, repo: u32, from: Option<AdvanceFrom>, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo) else { return };
        let (Some(diff), Some(files)) = (tab.diff.as_ref(), tab.files.as_ref()) else { return };
        // A conflicted file stays until it's resolved (`merge_left_resolved`).
        if !matches!(diff.file.origin, Origin::Wip { .. }) || diff.file.status == UNCHANGED || diff.file.status == 'U' {
            return;
        }
        let open = diff.file.clone();
        let target = match from.filter(|f| f.path == open.path.as_ref()).and_then(|f| advance_target(&f, files)) {
            Some(next) => next,
            None => follow_target(&open, files),
        };
        match target {
            Some(file) => self.reopen_file(repo, file, cx),
            None => {
                let tab = self.tabs.iter_mut().find(|t| t.id == repo);
                if let Some(tab) = tab {
                    tab.diff = None;
                    if tab.keys == KeyArea::Diff {
                        tab.keys = KeyArea::Files;
                    }
                }
                cx.notify();
            }
        }
    }

    /// The open diff shows `file`: the same file stays where it was, with its fresh sides.
    fn reopen_file(&mut self, repo: u32, file: FileChange, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo) else { return };
        // The same file stays on screen, with its fresh sides when they come.
        match tab.diff.as_mut().filter(|d| d.file.path == file.path && d.file.origin == file.origin) {
            Some(d) => {
                d.file = file;
                d.generation += 1;
                d.keep_scroll();
            }
            None => tab.diff = Some(DiffState::carrying(file, tab.diff.as_ref())),
        }
        let at = tab.files.as_ref().and_then(|f| {
            tab.diff
                .as_ref()
                .and_then(|d| f.changes.iter().position(|c| c.path == d.file.path && c.origin == d.file.origin))
        });
        if let (Some(i), Some(files)) = (at, tab.files.as_mut()) {
            files.cursor = Some(Cursor::File(i));
        }
        self.read_contents(false, cx);
        cx.notify();
    }

    fn staging_gate(&self, ctx: &WriteCtx) -> bool {
        self.tabs.iter().find(|t| t.id == ctx.repo).is_some_and(|t| t.wip.committing)
    }

    /// One staging or discard write: refused while a commit is queued; the commit button holds off until
    /// it's answered; then the open diff follows. `advance`: a whole-file one.
    pub(crate) fn staging_write(
        &mut self,
        ctx: &WriteCtx,
        origin: ArmOrigin,
        advance: bool,
        send: impl Fn() -> Value + 'static,
        cx: &mut Context<Self>,
    ) {
        self.staging_write_then(ctx, origin, advance, send, |_| {}, cx);
    }

    fn staging_write_then(
        &mut self,
        ctx: &WriteCtx,
        origin: ArmOrigin,
        advance: bool,
        send: impl Fn() -> Value + 'static,
        after: impl Fn(&mut Tab) + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.staging_gate(ctx) {
            return;
        }
        let from = if advance && self.prefs["advanceAfterStage"] != false { self.advance_from(ctx) } else { None };
        let repo = ctx.repo;
        if let Some(tab) = self.wip_tab_mut(repo) {
            tab.wip.staging += 1;
        }
        let w = Write::new(ctx, move |_| send())
            .origin(origin)
            .on_success(move |this, _, cx| this.follow_open_file(repo, from.clone(), cx))
            .on_end(move |this, _, cx| {
                if let Some(tab) = this.wip_tab_mut(repo) {
                    tab.wip.staging = tab.wip.staging.saturating_sub(1);
                    after(tab);
                }
                cx.notify();
            });
        self.write(w, cx);
    }

    pub(super) fn stage_paths(&mut self, ctx: &WriteCtx, paths: Vec<String>, cx: &mut Context<Self>) {
        let (repo, worktree) = (ctx.repo, ctx.worktree.clone());
        self.staging_write(
            ctx,
            ArmOrigin::None,
            true,
            move || call("stage", json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "paths": paths })),
            cx,
        );
    }

    /// Renames unstage with both paths.
    pub(super) fn unstage_files(&mut self, ctx: &WriteCtx, files: Vec<FileChange>, cx: &mut Context<Self>) {
        let (repo, worktree) = (ctx.repo, ctx.worktree.clone());
        let paths: Vec<String> = files.iter().map(|f| f.path.to_string()).collect();
        let old: Vec<String> = files.iter().filter_map(|f| f.old_path.clone()).collect();
        self.staging_write(ctx, ArmOrigin::None, true, move || call("unstage", json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "paths": paths, "oldPaths": old })), cx);
    }

    fn stage_all(&mut self, ctx: &WriteCtx, cx: &mut Context<Self>) {
        let (repo, worktree) = (ctx.repo, ctx.worktree.clone());
        self.staging_write(
            ctx,
            ArmOrigin::None,
            true,
            move || call("stageAll", json!({ "repo": crate::app::core_repo(repo), "worktree": worktree })),
            cx,
        );
    }

    /// While files are conflicted, only the other paths: `git add -A` would mark them resolved.
    pub(crate) fn stage_all_guarded(&mut self, ctx: &WriteCtx, cx: &mut Context<Self>) {
        let Some(files) = self.tabs.iter().find(|t| t.id == ctx.repo).and_then(|t| t.files.as_ref()) else { return };
        let unstaged = files.section_files(Which::Unstaged);
        if files.counts().2 > 0 {
            let paths = paths_of(&unstaged);
            self.stage_paths(ctx, paths, cx);
        } else {
            self.stage_all(ctx, cx);
        }
    }

    pub(crate) fn unstage_all(&mut self, ctx: &WriteCtx, cx: &mut Context<Self>) {
        let (repo, worktree) = (ctx.repo, ctx.worktree.clone());
        self.staging_write(
            ctx,
            ArmOrigin::None,
            true,
            move || call("unstageAll", json!({ "repo": crate::app::core_repo(repo), "worktree": worktree })),
            cx,
        );
    }

    /// While one of `paths` is being discarded, or everything is, another is a no-op: sent before the first was
    /// answered it would find nothing left and fail. They're marked until the answer, and the row shows it's running (web: `discardOnce`).
    pub(super) fn discard_paths(&mut self, ctx: &WriteCtx, paths: Vec<String>, cx: &mut Context<Self>) {
        let Some(tab) = self.wip_tab_mut(ctx.repo) else { return };
        if tab.wip.discarding_any(&paths) || tab.wip.committing {
            return;
        }
        tab.wip.discarding_paths.extend(paths.iter().cloned());
        let (repo, worktree, sent) = (ctx.repo, ctx.worktree.clone(), paths.clone());
        self.staging_write_then(
            ctx,
            ArmOrigin::None,
            true,
            move || call("discard", json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "scope": { "kind": "paths", "paths": paths } })),
            move |tab| tab.wip.discarding_paths.retain(|p| !sent.contains(p)),
            cx,
        );
    }

    /// One at a time per worktree, as Discard all: it has no confirm, so a double click sent two.
    pub(super) fn discard_unstaged(&mut self, ctx: &WriteCtx, cx: &mut Context<Self>) {
        let Some(tab) = self.wip_tab_mut(ctx.repo) else { return };
        if tab.wip.discarding || tab.wip.committing {
            return;
        }
        tab.wip.discarding = true;
        let (repo, worktree) = (ctx.repo, ctx.worktree.clone());
        self.staging_write_then(ctx, ArmOrigin::None, true, move || call("discard", json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "scope": { "kind": "unstaged" } })), |tab| tab.wip.discarding = false, cx);
    }

    /// A row's Discard: arms where it started, then discards those files' changes (undoable).
    pub(super) fn discard_files(
        &mut self,
        ctx: WriteCtx,
        files: Vec<FileChange>,
        name: String,
        origin: ArmOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Already being discarded: nothing to arm.
        if self.tabs.iter().find(|t| t.id == ctx.repo).is_some_and(|t| t.wip.discarding_any(&paths_of(&files))) {
            return;
        }
        let n = files.len();
        let mut req = ArmRequest::danger(discard_arm(n, &name), format!("Discard {name}?"), "Discard");
        req.body = "Its changes are removed. You can undo this.".into();
        let this = cx.weak_entity();
        let (repo, label) = (ctx.repo, req.arm.clone());
        arm::request(
            req,
            origin,
            move |a, _, cx| {
                if a.ok {
                    let (ctx, paths) = (ctx.clone(), paths_of(&files));
                    this.update(cx, |v, cx| v.discard_paths(&ctx, paths, cx)).ok();
                }
            },
            window,
            cx,
        );
        self.set_discard_armed(repo, label);
    }

    /// Discard all: staged, unstaged and untracked, of what the panel shows. One at a time per worktree.
    pub(super) fn discard_all(
        &mut self,
        ctx: WriteCtx,
        origin: ArmOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.iter().find(|t| t.id == ctx.repo) else { return };
        if tab.wip.discarding {
            return;
        }
        let (count, confirmed) = tab.files.as_ref().map_or((0, Vec::new()), Files::discard_scope);
        let arm_label = if count > 0 {
            format!("Click again to discard {}", files_word(count))
        } else {
            "Click again to discard every change".to_string()
        };
        let mut req = ArmRequest::danger(arm_label, "Discard all changes?", "Discard all").icon("trash-2");
        req.body = "Staged, unstaged and untracked changes are removed. You can undo this.".into();
        let this = cx.weak_entity();
        let (repo, label) = (ctx.repo, req.arm.clone());
        arm::request(
            req,
            origin,
            move |a, _, cx| {
                if !a.ok {
                    return;
                }
                let (ctx, confirmed) = (ctx.clone(), confirmed.clone());
                this.update(cx, |v, cx| v.discard_all_now(ctx, confirmed, cx)).ok();
            },
            window,
            cx,
        );
        self.set_discard_armed(repo, label);
    }

    fn discard_all_now(&mut self, ctx: WriteCtx, confirmed: Vec<String>, cx: &mut Context<Self>) {
        let repo = ctx.repo;
        let Some(tab) = self.wip_tab_mut(repo) else { return };
        if tab.wip.discarding || tab.wip.committing {
            return;
        }
        tab.wip.discarding = true;
        let worktree = ctx.worktree.clone();
        let w = Write::new(&ctx, move |_| {
            let scope = if confirmed.is_empty() {
                json!({ "kind": "all" })
            } else {
                json!({ "kind": "all", "confirmed": confirmed })
            };
            call("discard", json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "scope": scope }))
        })
        .on_success(move |this, _, cx| this.follow_open_file(repo, None, cx))
        .on_end(move |this, _, cx| {
            if let Some(tab) = this.wip_tab_mut(repo) {
                tab.wip.discarding = false;
            }
            cx.notify();
        });
        self.write(w, cx);
    }

    pub(crate) fn staging_undo(&mut self, ctx: &WriteCtx, redo: bool, cx: &mut Context<Self>) {
        let (repo, worktree) = (ctx.repo, ctx.worktree.clone());
        let method = if redo { "stagingRedo" } else { "stagingUndo" };
        self.staging_write(
            ctx,
            ArmOrigin::None,
            false,
            move || call(method, json!({ "repo": crate::app::core_repo(repo), "worktree": worktree })),
            cx,
        );
    }

    pub(super) fn toggle_wip_filter(&mut self, repo: u32, open: bool, cx: &mut Context<Self>) {
        let Some(tab) = self.wip_tab_mut(repo) else { return };
        tab.wip.filter_open = open;
        let focus = tab.wip.filter.read(cx).focus.clone();
        tab.wip.filter.update(cx, |i, cx| i.set_text("", cx));
        if let Some(files) = tab.files.as_mut() {
            files.filter.clear();
            files.rebuild();
        }
        if open {
            self.focus_next_frame = Some(focus);
        } else {
            self.focus_next_frame = Some(self.focus.clone());
        }
        cx.notify();
    }

    pub(super) fn wip_filter_changed(&mut self, repo: u32, cx: &mut Context<Self>) {
        let Some(tab) = self.wip_tab_mut(repo) else { return };
        let text = tab.wip.filter.read(cx).text().to_string();
        if let Some(files) = tab.files.as_mut() {
            files.filter = text;
            files.rebuild();
        }
        cx.notify();
    }

    pub(super) fn toggle_wip_section(&mut self, which: Which, cx: &mut Context<Self>) {
        self.wip_closed[which.index()] = !self.wip_closed[which.index()];
        let closed = self.wip_closed;
        if let Some(w) = self.tabs.get_mut(self.active).and_then(|t| t.files.as_mut()).and_then(|f| f.wip.as_mut()) {
            w.closed = closed;
        }
        self.save_layout();
        cx.notify();
    }

    /// "View all files" of the WIP: the worktree's tracked files around its changes.
    pub(crate) fn toggle_wip_all_files(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        tab.wip.all_files = !tab.wip.all_files;
        tab.wip.all_files_error = None;
        tab.all_files_restore = None;
        let (repo, on) = (tab.id, tab.wip.all_files);
        if on {
            self.read_worktree_paths(repo, cx);
        } else if let Some(files) = self.tabs[self.active].files.as_mut() {
            if let Some(w) = files.wip.as_mut() {
                w.all_paths = None;
            }
            files.rebuild();
        }
        cx.notify();
    }

    pub(crate) fn read_worktree_paths(&mut self, repo: u32, cx: &mut Context<Self>) {
        let Some(worktree) = self.tabs.iter().find(|t| t.id == repo).and_then(|t| t.wip_worktree()).map(str::to_string)
        else {
            return;
        };
        if cfg!(test) {
            return;
        }
        let api = self.api.clone();
        let read = self.rt.spawn(async move {
            api.dispatch(Request::WorktreeFiles { repo: crate::app::core_repo(repo), worktree }).await
        });
        cx.spawn(async move |this, cx| {
            let result = read.await;
            this.update(cx, |this, cx| {
                let path = this.wip_tab_mut(repo).map(|t| t.repo_path.clone()).unwrap_or_default();
                let memory = this.folder_memory.get(&path).cloned();
                let Some(tab) = this.wip_tab_mut(repo) else { return };
                tab.wip.all_files_error = match &result {
                    Ok(Err(e)) => Some(e.message.clone().into()),
                    Err(e) => Some(e.to_string().into()),
                    Ok(Ok(_)) => None,
                };
                let Some(files) = tab.files.as_mut() else { return };
                if let Ok(Ok(v)) = result {
                    if let Some(w) = files.wip.as_mut() {
                        w.all_paths = Some(
                            v.as_array()
                                .map_or(&[][..], Vec::as_slice)
                                .iter()
                                .filter_map(|p| p.as_str().map(str::to_string))
                                .collect(),
                        );
                    }
                    files.rebuild();
                    files.recall_folders(memory.as_ref());
                    this.take_reveal(repo);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}
