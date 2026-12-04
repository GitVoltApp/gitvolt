//! The WIP panel's menus: a section's, a file's and a folder's stage rows, conflicts, and the open file's
//! stage and recolour.

use super::lists::paths_of;
use super::{COMMIT_QUEUED, DISCARDING, Which};
use crate::app::{GitVolt, Tab};
use crate::details::{FileChange, Files, Origin, UNCHANGED};
use crate::sync::{StashOn, StashPart};
use crate::ui::arm::Origin as ArmOrigin;
use crate::ui::menu::{MenuRow, grouped};
use crate::write::{Write, WriteCtx, call};
use gpui::prelude::*;
use gpui::*;
use serde_json::{Value, json};

impl GitVolt {
    /// A section's own rows, as its header's buttons; then Discard all.
    pub(super) fn section_menu(&self, which: Which, this: &WeakEntity<GitVolt>) -> Vec<MenuRow> {
        let Some(tab) = self.tabs.get(self.active) else { return Vec::new() };
        let (Some(ctx), Some(files)) = (tab.wip_ctx(), tab.files.as_ref()) else { return Vec::new() };
        let queued = tab.wip.committing.then_some(COMMIT_QUEUED);
        let shown = files.section_files(which);
        let mut own = Vec::new();
        let (w1, c1) = (this.clone(), ctx.clone());
        if !shown.is_empty() && which == Which::Unstaged {
            own.push(
                MenuRow::action(
                    "wip.stageAll",
                    "Stage all changes",
                    "list-plus",
                    "Stage every unstaged change",
                    move |_, cx| {
                        let c = c1.clone();
                        w1.update(cx, |v, cx| v.stage_all_guarded(&c, cx)).ok();
                    },
                )
                .disabled_if(queued),
            );
        } else if !shown.is_empty() {
            own.push(
                MenuRow::action(
                    "wip.unstageAll",
                    "Unstage all changes",
                    "list-minus",
                    "Move every staged change back to Unstaged",
                    move |_, cx| {
                        let c = c1.clone();
                        w1.update(cx, |v, cx| v.unstage_all(&c, cx)).ok();
                    },
                )
                .disabled_if(queued),
            );
        }
        let mut discard = Vec::new();
        let discarding_all = self.tabs.get(self.active).is_some_and(|t| t.wip.discarding);
        if which == Which::Unstaged && !shown.is_empty() && !shown.iter().all(FileChange::is_submodule) {
            let (w2, c2) = (this.clone(), ctx.clone());
            discard.push(MenuRow::action("wip.discardUnstaged", "Discard unstaged changes", "trash-2", "Discard every unstaged change and delete the untracked files; the staged ones stay (you can undo this)", move |_, cx| {
                let c = c2.clone();
                w2.update(cx, |v, cx| v.discard_unstaged(&c, cx)).ok();
            }).disabled_if(queued.or(discarding_all.then_some(DISCARDING))));
        }
        discard.push(self.discard_all_row(this));
        grouped(vec![own, discard])
    }

    /// `Discard all changes…`: on the WIP header, a section's menu and the graph's WIP row.
    pub(crate) fn discard_all_row(&self, this: &WeakEntity<GitVolt>) -> MenuRow {
        let tab = self.tabs.get(self.active);
        let ctx = tab.and_then(Tab::wip_ctx).or_else(|| self.write_ctx());
        let count = tab.and_then(|t| t.files.as_ref()).filter(|f| f.wip.is_some()).map(|f| f.changed_paths().len());
        let count = count
            .or_else(|| tab.and_then(|t| t.graph.as_ref()?.rows.first()?.wip.as_ref()).map(|w| w.files() as usize))
            .unwrap_or(0);
        let reason = match tab {
            Some(t) if t.wip.committing => Some(COMMIT_QUEUED),
            Some(t) if t.wip.discarding => Some(DISCARDING),
            Some(t) if t.operation().is_some() => Some("Abort instead"),
            _ if count == 0 => Some("Nothing to discard"),
            _ => None,
        };
        let weak = this.clone();
        MenuRow::action(
            "wip.discardAll",
            "Discard all changes…",
            "trash-2",
            "Discard every staged, unstaged and untracked change, back to HEAD (you can undo this)",
            move |window, cx| {
                let Some(ctx) = ctx.clone() else { return };
                let origin = ArmOrigin::current(cx);
                weak.update(cx, |v, cx| v.discard_all(ctx, origin, window, cx)).ok();
            },
        )
        .disabled_if(reason)
    }
}

impl GitVolt {
    /// What a write from the WIP panel targets.
    pub(crate) fn panel_ctx(&self) -> Option<WriteCtx> {
        self.tabs.get(self.active)?.wip_ctx()
    }

    pub(crate) fn wip_counts(&self) -> Option<(usize, usize, usize)> {
        self.tabs.get(self.active)?.files.as_ref().filter(|f| f.wip.is_some()).map(Files::counts)
    }

    /// The open diff, when it's a staged or unstaged WIP file: which, and whether it's staged.
    pub(crate) fn open_wip_file(&self) -> Option<(FileChange, Option<bool>)> {
        let d = self.tabs.get(self.active)?.diff.as_ref()?;
        let Origin::Wip { staged, .. } = &d.file.origin else { return None };
        (d.file.status != 'U' && d.file.status != UNCHANGED).then(|| (d.file.clone(), Some(*staged)))
    }

    /// Ctrl+Shift+S: the open file to the other list.
    pub(crate) fn stage_open_file(&mut self, cx: &mut Context<Self>) {
        let Some((file, staged)) = self.open_wip_file() else { return };
        let Origin::Wip { worktree, .. } = &file.origin else { return };
        let Some(repo) = self.tabs.get(self.active).map(|t| t.id) else { return };
        let ctx = WriteCtx { repo, worktree: worktree.clone() };
        if staged == Some(true) {
            self.unstage_files(&ctx, vec![file], cx);
        } else {
            self.stage_paths(&ctx, paths_of(std::slice::from_ref(&file)), cx);
        }
    }

    /// A WIP file's Stage or Unstage, and Discard.
    pub(crate) fn file_stage_rows(&self, file: &FileChange, this: &WeakEntity<GitVolt>) -> Vec<MenuRow> {
        let Origin::Wip { worktree, staged } = &file.origin else { return Vec::new() };
        if file.status == UNCHANGED {
            return Vec::new();
        }
        let Some(tab) = self.tabs.get(self.active) else { return Vec::new() };
        let ctx = WriteCtx { repo: tab.id, worktree: worktree.clone() };
        let queued = tab.wip.committing.then_some(COMMIT_QUEUED);
        if file.status == 'U' {
            return self.conflict_rows(ctx, file.path.as_ref(), this);
        }
        let name = file.path.rsplit('/').next().unwrap_or_default().to_string();
        // Stash just this file's part of its changes, beside Stage and Discard (web: `file.stash`).
        let stash = if file.is_submodule() {
            Vec::new()
        } else {
            self.stash_part_rows(tab, &ctx, StashOn::File(file.path.as_ref()), StashPart::of(*staged), this)
        };
        if *staged {
            let (weak, c, f) = (this.clone(), ctx, file.clone());
            let mut rows = vec![
                MenuRow::action(
                    "file.unstage",
                    "Unstage",
                    "minus",
                    "Move this file’s staged changes back to Unstaged",
                    move |_, cx| {
                        let (c, f) = (c.clone(), f.clone());
                        weak.update(cx, |v, cx| v.unstage_files(&c, vec![f], cx)).ok();
                    },
                )
                .disabled_if(queued),
            ];
            rows.extend(stash);
            return rows;
        }
        // Being discarded already (its row's button, or this menu again): the answer is on its way.
        let busy = queued.or(tab.wip.discarding_any(&paths_of(std::slice::from_ref(file))).then_some(DISCARDING));
        let (w1, c1, f1) = (this.clone(), ctx.clone(), file.clone());
        let mut rows = vec![
            MenuRow::action("file.stageFile", "Stage", "plus", "Stage this file’s changes", move |_, cx| {
                let (c, p) = (c1.clone(), paths_of(std::slice::from_ref(&f1)));
                w1.update(cx, |v, cx| v.stage_paths(&c, p, cx)).ok();
            })
            .disabled_if(busy),
        ];
        if !file.is_submodule() {
            let (w2, f2) = (this.clone(), file.clone());
            rows.push(
                MenuRow::action(
                    "file.discard",
                    "Discard changes…",
                    "trash-2",
                    "Discard this file’s unstaged changes (you can undo this)",
                    move |window, cx| {
                        let (c, f, n) = (ctx.clone(), f2.clone(), name.clone());
                        let origin = ArmOrigin::current(cx);
                        w2.update(cx, |v, cx| v.discard_files(c, vec![f], n, origin, window, cx)).ok();
                    },
                )
                .disabled_if(busy),
            );
        }
        rows.extend(stash);
        rows
    }

    /// A WIP folder's: on every file under it.
    pub(crate) fn folder_stage_rows(&self, path: &str, which: Which, this: &WeakEntity<GitVolt>) -> Vec<MenuRow> {
        let Some(tab) = self.tabs.get(self.active) else { return Vec::new() };
        let (Some(ctx), Some(files)) = (tab.wip_ctx(), tab.files.as_ref()) else { return Vec::new() };
        let prefix = format!("{path}/");
        let under: Vec<FileChange> =
            files.section_files(which).into_iter().filter(|f| f.path.starts_with(&prefix)).collect();
        if under.is_empty() {
            return Vec::new();
        }
        let queued = tab.wip.committing.then_some(COMMIT_QUEUED);
        if which == Which::Conflicted {
            // Each as it is, in one write; files that still have markers arm the row first.
            let paths: Vec<String> = under.iter().map(|f| f.path.to_string()).collect();
            let n = paths.len();
            let word = if n == 1 { "file" } else { "files" };
            let dirty = paths.iter().find(|p| tab.merge_dirty_on(p)).cloned();
            let reason =
                queued.map(str::to_string).or(dirty.as_ref().map(|_| crate::merge::MERGE_SAVE_FIRST.to_string()));
            let (weak, c, tooltip) =
                (this.clone(), ctx, format!("Mark the {n} {word} conflicted in {path}/ resolved as they are now"));
            return vec![
                MenuRow::action(
                    "folder.markResolved",
                    format!("Mark {n} {word} resolved"),
                    "check-check",
                    tooltip,
                    move |_, cx| {
                        let (c, paths) = (c.clone(), paths.clone());
                        let origin = ArmOrigin::current(cx);
                        weak.update(cx, |v, cx| {
                            if !v.merge_unsaved(c.repo, &paths, cx) {
                                v.mark_all_resolved(&c, paths, origin, cx);
                            }
                        })
                        .ok();
                    },
                )
                .disabled_if(reason),
            ];
        }
        // Its files' part of their changes, beside Stage and Discard (web: `folder.stash`); git refuses a stash
        // while a file is conflicted, so one under the folder says so.
        let stashable = under.iter().any(|f| f.status != 'U');
        let conflicted = files.section_files(Which::Conflicted).iter().any(|f| f.path.starts_with(&prefix))
            || under.iter().any(|f| f.status == 'U');
        let stash = if stashable {
            self.stash_part_rows(
                tab,
                &ctx,
                StashOn::Folder(path, conflicted),
                StashPart::of(which == Which::Staged),
                this,
            )
        } else {
            Vec::new()
        };
        if which == Which::Staged {
            let (weak, c) = (this.clone(), ctx);
            let mut rows = vec![
                MenuRow::action(
                    "folder.unstage",
                    format!("Unstage {path}/"),
                    "minus",
                    format!("Move the staged changes of the files in {path}/ back to Unstaged"),
                    move |_, cx| {
                        let (c, f) = (c.clone(), under.clone());
                        weak.update(cx, |v, cx| v.unstage_files(&c, f, cx)).ok();
                    },
                )
                .disabled_if(queued),
            ];
            rows.extend(stash);
            return rows;
        }
        let busy = queued.or(self
            .tabs
            .get(self.active)
            .is_some_and(|t| {
                t.wip
                    .discarding_any(&paths_of(&under.iter().filter(|f| !f.is_submodule()).cloned().collect::<Vec<_>>()))
            })
            .then_some(DISCARDING));
        let (w1, c1, p1) = (this.clone(), ctx.clone(), paths_of(&under));
        let mut rows = vec![
            MenuRow::action(
                "folder.stage",
                format!("Stage {path}/"),
                "plus",
                format!("Stage the changes of the files in {path}/"),
                move |_, cx| {
                    let (c, p) = (c1.clone(), p1.clone());
                    w1.update(cx, |v, cx| v.stage_paths(&c, p, cx)).ok();
                },
            )
            .disabled_if(busy),
        ];
        let discardable: Vec<FileChange> = under.into_iter().filter(|f| !f.is_submodule()).collect();
        if !discardable.is_empty() {
            let (w2, name) = (this.clone(), path.to_string());
            rows.push(
                MenuRow::action(
                    "folder.discard",
                    format!("Discard changes in {path}/…"),
                    "trash-2",
                    format!(
                        "Discard the unstaged changes in {path}/ and delete its untracked files (you can undo this)"
                    ),
                    move |window, cx| {
                        let (c, f, n) = (ctx.clone(), discardable.clone(), name.clone());
                        let origin = ArmOrigin::current(cx);
                        w2.update(cx, |v, cx| v.discard_files(c, f, n, origin, window, cx)).ok();
                    },
                )
                .disabled_if(busy),
            );
        }
        rows.extend(stash);
        rows
    }

    /// A conflicted WIP file's menu: Take current, Take incoming, Mark resolved, by the sides' names.
    fn conflict_rows(&self, ctx: WriteCtx, path: &str, this: &WeakEntity<GitVolt>) -> Vec<MenuRow> {
        let Some(tab) = self.tabs.get(self.active) else { return Vec::new() };
        let dirty = tab.merge_dirty_on(path);
        let reason = if tab.wip.committing {
            Some(COMMIT_QUEUED)
        } else if dirty {
            Some(crate::merge::MERGE_SAVE_FIRST)
        } else {
            None
        };
        let target =
            self.ops.journal(ctx.repo, &ctx.worktree).and_then(|j| j.paused.as_ref()).map(|p| p.target.clone());
        let (cur, inc) = crate::merge::sides_of(tab, &ctx.worktree, target.as_deref());
        let side = |name: Option<String>, generic: &str| {
            name.map_or(format!("the {generic} side"), |n| format!("{n} ({generic})"))
        };
        let row = |id: &str, label: &str, glyph: &'static str, tooltip: String, kind: &'static str| {
            let (weak, c, p) = (this.clone(), ctx.clone(), path.to_string());
            MenuRow::action(id.to_string(), label.to_string(), glyph, tooltip, move |_, cx| {
                let (c, p) = (c.clone(), p.clone());
                let origin = ArmOrigin::current(cx);
                weak.update(cx, |v, cx| {
                    if !v.merge_unsaved(c.repo, std::slice::from_ref(&p), cx) {
                        v.resolve_file(&c, p, kind, None, origin, cx);
                    }
                })
                .ok();
            })
            .disabled_if(reason)
        };
        let (weak, c, p) = (this.clone(), ctx.clone(), path.to_string());
        vec![
            row(
                "file.takeCurrent",
                "Take current",
                "arrow-left-to-line",
                format!("Resolve {path} with the version in {}", side(cur, "current")),
                "current",
            ),
            row(
                "file.takeIncoming",
                "Take incoming",
                "arrow-right-to-line",
                format!("Resolve {path} with the version in {}", side(inc, "incoming")),
                "incoming",
            ),
            MenuRow::action(
                "file.markResolved",
                "Mark resolved",
                "check-check",
                format!("Mark {path} resolved as it is now"),
                move |_, cx| {
                    let (c, p) = (c.clone(), p.clone());
                    let origin = ArmOrigin::current(cx);
                    weak.update(cx, |v, cx| {
                        if !v.merge_unsaved(c.repo, std::slice::from_ref(&p), cx) {
                            v.mark_resolved(&c, p, origin, cx);
                        }
                    })
                    .ok();
                },
            )
            .disabled_if(reason),
        ]
    }

    /// A row's resolution doesn't write over typing in the merge tool since its menu opened: it says so instead.
    fn merge_unsaved(&self, repo: u32, paths: &[String], cx: &mut Context<Self>) -> bool {
        let Some(tab) = self.tabs.iter().find(|t| t.id == repo) else { return false };
        let Some(open) = paths.iter().find(|p| tab.merge_dirty_on(p)) else { return false };
        crate::ui::toast::show_with(
            format!("{}: {open} has unsaved merge-tool edits", crate::merge::MERGE_SAVE_FIRST),
            crate::ui::toast::Options { error: true, ..Default::default() },
            cx,
        );
        true
    }

    /// Several files at once, each as it is: one write, one question for those that still have markers.
    fn mark_all_resolved(&mut self, ctx: &WriteCtx, paths: Vec<String>, origin: ArmOrigin, cx: &mut Context<Self>) {
        let (repo, worktree) = (ctx.repo, ctx.worktree.clone());
        let w = Write::new(ctx, move |asked| call("markResolved", json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "paths": paths, "confirmMarkers": asked.markers }))).origin(origin);
        self.write(w, cx);
    }

    /// Mark resolved: the file as it is; asks first while conflict markers remain.
    pub(super) fn mark_resolved(&mut self, ctx: &WriteCtx, path: String, origin: ArmOrigin, cx: &mut Context<Self>) {
        let (repo, worktree) = (ctx.repo, ctx.worktree.clone());
        let w = Write::new(ctx, move |asked| call("markResolved", json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "paths": [path], "confirmMarkers": asked.markers }))).origin(origin);
        self.write(w, cx);
    }

    /// What a rebase's outcome says.
    pub(crate) fn toast_rebase_outcome(&mut self, out: &Value, cx: &mut Context<Self>) {
        let warn = |text: &str, cx: &mut Context<Self>| {
            crate::ui::toast::show_with(
                text.to_string(),
                crate::ui::toast::Options { warning: true, ..Default::default() },
                cx,
            )
        };
        match out["status"].as_str() {
            Some("done" | "upToDate" | "stopped") => {
                if let Some(w) = out["warning"].as_str() {
                    warn(w, cx);
                }
            }
            _ => {
                if let Some(b) = out["branch"].as_str() {
                    warn(&format!("Your commits from the stop are on {b}"), cx);
                }
            }
        }
    }

    /// A watched change under the open WIP file: its sides again, where it was.
    /// A new theme's token colours: the tab's open file coloured again, or the merge tool's panes.
    pub(crate) fn recolour_file(&mut self, repo: u32, cx: &mut Context<Self>) {
        let active = self.active;
        let Some(ix) = self.tabs.iter().position(|t| t.id == repo) else { return };
        if self.tabs[ix].merge.is_some() {
            return self.recolour_merge(repo, cx);
        }
        let Some(diff) = self.tabs[ix].diff.as_mut() else { return };
        // Unsaved typing keeps its text: only what it holds is coloured again; a read reads the rest.
        diff.keep_scroll();
        if diff.editing_dirty() {
            return self.recolour_after_edit(repo, cx);
        }
        diff.generation += 1;
        // `read_contents` reads the active tab's.
        self.active = ix;
        self.read_contents(false, cx);
        self.active = active;
    }

    pub(crate) fn reread_open_file(&mut self, repo: u32, cx: &mut Context<Self>) {
        let is_active = self.tabs.get(self.active).is_some_and(|t| t.id == repo);
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo).filter(|_| is_active) else { return };
        let Some(diff) =
            tab.diff.as_mut().filter(|d| matches!(d.file.origin, Origin::Wip { .. }) && tab.history.is_none())
        else {
            return;
        };
        // The merge tool's work is its own: a change on disk meets it at the save.
        if diff.editing_dirty() || crate::merge::is_conflict(&diff.file) {
            return;
        }
        diff.keep_scroll();
        diff.generation += 1;
        self.read_contents(false, cx);
    }
}
