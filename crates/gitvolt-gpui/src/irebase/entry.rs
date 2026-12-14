//! Where an interactive rebase starts: a branch's and a commit's menu rows, squash and drop, presets, the palette, Undo.

use super::model::{
    EditorState, OpenRebase, Preset, RowAction, from_plan, grouping, move_stacked_label, problems, stacked_branches,
    to_request, update_refs,
};
use super::short;
use crate::app::{GitVolt, Tab};
use crate::ui::arm::{self, ArmOption, ArmRequest, Origin, Tone};
use crate::ui::menu::MenuRow;
use crate::ui::toast;
use crate::write::{Write, WriteCtx, call};
use gitvolt_core::error::GbError;
use gpui::prelude::*;
use gpui::*;
use serde_json::json;
use std::collections::HashMap;

/// A one-shot edit's confirm (Drop commit, Squash N commits): `always`, or only when there are stacked branches to
/// choose for.
#[derive(Clone)]
pub(super) struct Ask {
    pub(super) always: bool,
    pub(super) req: ArmRequest,
}

/// What a one-shot edit of `state` asks, if anything: `ask`, with Rebase's checkbox ("Also move N stacked branches")
/// under the armed row when the edit would move any (web: `runPreset`).
pub(super) fn preset_confirm(state: &EditorState, ask: &Ask) -> Option<ArmRequest> {
    let stacked = stacked_branches(state);
    if !ask.always && stacked.is_empty() {
        return None;
    }
    let mut req = ask.req.clone();
    req.option = (!stacked.is_empty()).then(|| ArmOption {
        label: move_stacked_label(stacked.len()).into(),
        checked: state.move_stacked,
        detail: Some(stacked.join(", ").into()),
        note: None,
    });
    Some(req)
}

/// The Drop row's confirm: red, armed in place (the branch is rewritten; Undo brings the commit back).
fn drop_ask(branch: &str, oid: &str) -> Ask {
    let mut req =
        ArmRequest::danger(format!("Click again to drop {}", short(oid)), format!("Drop {}?", short(oid)), "Drop");
    req.body = format!("{branch} is rebased without it. You can undo this.").into();
    Ask { always: true, req }
}

/// Squash's: asked only when it would move stacked branches.
fn squash_ask(branch: &str, n: usize, oldest: &str) -> Ask {
    let mut req = ArmRequest::new(
        Tone::Positive,
        format!("Click again to squash {n} commits"),
        format!("Squash {n} commits?"),
        "Squash",
    );
    req.body = format!("{branch} is rebased with them squashed into {}. You can undo this.", short(oldest)).into();
    Ask { always: false, req }
}

impl GitVolt {
    fn rebase_busy(tab: &Tab) -> Option<String> {
        tab.rebase_op()
    }

    /// `Interactive rebase X onto Y`, in a branch's Integrate group: hidden on WIP and stash rows, when Y is HEAD's branch
    /// or at HEAD, and when HEAD is already in Y's history. `as_head`: worked out as if this branch and commit were HEAD (a
    /// chip dropped on another).
    pub(crate) fn rebase_onto_rows(
        &self,
        sha: &str,
        chip: &crate::model::Chip,
        as_head: Option<(String, String)>,
        this: &WeakEntity<GitVolt>,
    ) -> Vec<MenuRow> {
        let Some(tab) = self.tabs.get(self.active) else { return Vec::new() };
        let Some(g) = tab.graph.as_ref() else { return Vec::new() };
        let (head, head_sha) = match as_head {
            Some((b, s)) => (Some(b), Some(s)),
            None => (tab.head_branch(), tab.head_sha()),
        };
        let busy = Self::rebase_busy(tab);
        let x = head.clone().or_else(|| busy.as_ref().map(|_| "HEAD".to_string()));
        let Some(x) = x else { return Vec::new() };
        if chip.name.as_ref() == x || head_sha.as_deref() == Some(sha) {
            return Vec::new();
        }
        if head_sha.as_deref().and_then(|h| crate::refs::is_ancestor(g, h, sha)) == Some(true) {
            return Vec::new();
        }
        let target = if chip.local {
            chip.name.to_string()
        } else {
            chip.remotes.first().map_or(chip.name.to_string(), |r| r.1.trim_start_matches("refs/remotes/").to_string())
        };
        let (weak, branch, base) = (this.clone(), head.clone(), target.clone());
        vec![
            MenuRow::action(
                "irebase.onto",
                format!("Interactive rebase {x} onto {target}"),
                "list-ordered",
                format!("Reorder, reword, squash or drop {x}'s commits, then put them on {target}"),
                move |_, cx| {
                    if let Some(branch) = branch.clone() {
                        let opts = OpenRebase { branch, base: base.clone(), preset: None };
                        weak.update(cx, |v, cx| v.open_rebase_editor(opts, cx)).ok();
                    }
                },
            )
            .disabled_if(busy),
        ]
    }

    /// "Interactive rebase after this commit" and "Drop commit" of a graph row.
    pub(crate) fn rebase_commit_rows(&self, sha: &str, parents: &[String], this: &WeakEntity<GitVolt>) -> Vec<MenuRow> {
        let Some(tab) = self.tabs.get(self.active) else { return Vec::new() };
        let Some(g) = tab.graph.as_ref() else { return Vec::new() };
        let head = tab.head_branch();
        let busy = Self::rebase_busy(tab);
        let Some(x) = head.clone().or_else(|| busy.as_ref().map(|_| "HEAD".to_string())) else { return Vec::new() };
        let Some(head_sha) = tab.head_sha() else { return Vec::new() };
        let in_head = crate::refs::is_ancestor(g, sha, &head_sha);
        let mut rows = Vec::new();
        if sha != head_sha && in_head != Some(false) {
            let (weak, branch, base) = (this.clone(), head.clone(), sha.to_string());
            rows.push(
                MenuRow::action(
                    "irebase.fromHere",
                    "Interactive rebase after this commit",
                    "list-ordered",
                    format!("Edit {x}'s commits after {}", short(sha)),
                    move |_, cx| {
                        if let Some(branch) = branch.clone() {
                            let opts = OpenRebase { branch, base: base.clone(), preset: None };
                            weak.update(cx, |v, cx| v.open_rebase_editor(opts, cx)).ok();
                        }
                    },
                )
                .disabled_if(busy.clone()),
            );
        }
        if in_head != Some(false) && parents.len() == 1 {
            let (weak, branch, oid, base) = (this.clone(), head, sha.to_string(), parents[0].to_string());
            rows.push(
                MenuRow::action(
                    "irebase.drop",
                    "Drop commit",
                    "trash-2",
                    format!("Rebase {x} without this commit"),
                    // It arms once the plan loaded, the menu held open meanwhile (`run_preset`).
                    move |_, cx| {
                        let origin = Origin::current(cx);
                        if let Some(branch) = branch.clone() {
                            let (oid, base) = (oid.clone(), base.clone());
                            weak.update(cx, |v, cx| v.drop_commit(branch, oid, base, origin, cx)).ok();
                        }
                    },
                )
                .disabled_if(busy),
            );
        }
        rows
    }

    /// A selection a squash or rebase can start from: on HEAD's branch, no merge, the oldest not a root (web: `fromOldest`).
    fn oldest_selection(&self, commits: &[crate::selection::CommitRef]) -> Option<(String, String, Vec<String>)> {
        let tab = self.tabs.get(self.active)?;
        let g = tab.graph.as_ref()?;
        let head = tab.head_sha()?;
        let branch = tab.head_branch().or_else(|| Self::rebase_busy(tab).map(|_| "HEAD".to_string()))?;
        if commits.len() < 2
            || commits.iter().any(|c| c.merge || crate::refs::is_ancestor(g, &c.oid, &head) == Some(false))
        {
            return None;
        }
        let oldest = commits.last()?;
        let row = g.by_sha.get(&oldest.oid).and_then(|i| g.rows.get(*i))?;
        let [parent] = row.parents.as_slice() else { return None };
        Some((branch, parent.clone(), commits.iter().map(|c| c.oid.clone()).collect()))
    }

    /// The selection's "Squash N commits" and "Squash N commits interactively…".
    pub(crate) fn squash_rows(
        &self,
        commits: &[crate::selection::CommitRef],
        this: &WeakEntity<GitVolt>,
    ) -> Vec<MenuRow> {
        let Some(tab) = self.tabs.get(self.active) else { return Vec::new() };
        let Some((branch, base, oids)) = self.oldest_selection(commits) else { return Vec::new() };
        let busy = Self::rebase_busy(tab);
        let n = oids.len();
        let into = short(&oids[n - 1]);
        let row = |interactive: bool| {
            let (weak, branch, base, oids) = (this.clone(), branch.clone(), base.clone(), oids.clone());
            move |_: &mut Window, cx: &mut App| {
                let (branch, base, oids) = (branch.clone(), base.clone(), oids.clone());
                let origin = Origin::current(cx);
                weak.update(cx, |v, cx| v.squash_selection(branch, oids, base, interactive, origin, cx)).ok();
            }
        };
        vec![
            MenuRow::action(
                "irebase.squash",
                format!("Squash {n} commits"),
                "combine",
                format!("Squash the {n} commits into {into}, their messages merged"),
                row(false),
            )
            .disabled_if(busy.clone()),
            MenuRow::action(
                "irebase.squashInteractive",
                format!("Squash {n} commits interactively…"),
                "list-ordered",
                "Open the interactive rebase with them set to squash",
                row(true),
            )
            .disabled_if(busy),
        ]
    }

    /// The selection's "Interactive rebase from here": from its oldest commit up.
    pub(crate) fn selection_from_here_rows(
        &self,
        commits: &[crate::selection::CommitRef],
        this: &WeakEntity<GitVolt>,
    ) -> Vec<MenuRow> {
        let Some(tab) = self.tabs.get(self.active) else { return Vec::new() };
        let Some((branch, base, oids)) = self.oldest_selection(commits) else { return Vec::new() };
        let oldest = short(&oids[oids.len() - 1]);
        let weak = this.clone();
        let tooltip = format!("Edit {branch}'s commits from {oldest} up");
        vec![
            MenuRow::action(
                "irebase.selectionFromHere",
                "Interactive rebase from here",
                "list-ordered",
                tooltip,
                move |_, cx| {
                    let opts = OpenRebase { branch: branch.clone(), base: base.clone(), preset: None };
                    weak.update(cx, |v, cx| v.open_rebase_editor(opts, cx)).ok();
                },
            )
            .disabled_if(Self::rebase_busy(tab)),
        ]
    }

    /// The selected commits (newest first) fold into the oldest, their messages merged. Direct, one
    /// interactive rebase with no editor; `interactive` opens the editor with the same preset (web: `squashSelection`).
    fn squash_selection(
        &mut self,
        branch: String,
        oids: Vec<String>,
        base: String,
        interactive: bool,
        origin: Origin,
        cx: &mut Context<Self>,
    ) {
        let n = oids.len();
        let Some(oldest) = oids.last().cloned() else { return };
        let mut preset = Preset { rows: HashMap::new(), gather: Some(oldest.clone()) };
        for o in &oids[..n - 1] {
            preset.rows.insert(o.clone(), RowAction::Squash);
        }
        if interactive {
            return self.open_rebase_editor(OpenRebase { branch, base, preset: Some(preset) }, cx);
        }
        let ask = squash_ask(&branch, n, &oldest);
        let done = format!("Squashed {n} commits into {}", short(&oldest));
        self.run_preset(branch, base, preset, "squash", done, ask, origin, cx);
    }

    /// The Drop row: the plan from the commit's parent with only that commit dropped, run with no editor. It arms,
    /// with Rebase's stacked-branches checkbox when the drop would move any.
    fn drop_commit(&mut self, branch: String, oid: String, base: String, origin: Origin, cx: &mut Context<Self>) {
        let mut preset = Preset::default();
        preset.rows.insert(oid.clone(), RowAction::Drop);
        let ask = drop_ask(&branch, &oid);
        self.run_preset(branch, base, preset, "drop", format!("Dropped {}", short(&oid)), ask, origin, cx);
    }

    /// Runs `preset` on the plan from `base` without the editor, its menu row held open while the plan loads, so the
    /// confirm can arm it (web: `runPreset`).
    #[allow(clippy::too_many_arguments)]
    fn run_preset(
        &mut self,
        branch: String,
        base: String,
        preset: Preset,
        verb: &'static str,
        done: String,
        ask: Ask,
        origin: Origin,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let ctx = tab.write_target();
        let repo = ctx.repo;
        let body = call(
            "rebasePlan",
            json!({ "repo": crate::app::core_repo(repo), "worktree": ctx.worktree, "branch": branch, "base": base }),
        );
        if cfg!(test) {
            self.sent.borrow_mut().push(body);
            return;
        }
        let api = self.api.clone();
        let read = self.rt.spawn(async move { api.dispatch(crate::write::request_of(body)?).await });
        let hold = arm::hold_row(cx);
        cx.spawn(async move |this, cx| {
            let answer = read.await.unwrap_or_else(|e| Err(GbError::other(e.to_string())));
            this.update(cx, |this, cx| {
                match answer {
                    Ok(plan) => this.preset_planned(ctx, base, &plan, &preset, done, ask, origin, cx),
                    Err(e) => toast::show_with(
                        format!("Couldn't {verb}: {}", e.message),
                        toast::Options { error: true, ..Default::default() },
                        cx,
                    ),
                }
                // Armed first, then the hold goes: the row stays armed in its open menu.
                this.with_window(cx, move |window, cx| arm::release_row(hold, window, cx));
            })
            .ok();
        })
        .detach();
    }

    /// `run_preset` once the plan came: its problem, else its confirm (`preset_confirm`), else the write.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn preset_planned(
        &mut self,
        ctx: WriteCtx,
        base: String,
        plan: &serde_json::Value,
        preset: &Preset,
        done: String,
        ask: Ask,
        origin: Origin,
        cx: &mut Context<Self>,
    ) {
        let mut state = from_plan(plan, Some(preset));
        let g = grouping(&state.rows);
        if let Some(why) = problems(&state, &g).into_iter().next() {
            return toast::show_with(why, toast::Options { error: true, ..Default::default() }, cx);
        }
        let Some(req) = preset_confirm(&state, &ask) else { return self.send_preset(ctx, base, &state, done, cx) };
        let stacked = req.option.is_some();
        let weak = cx.weak_entity();
        self.with_window(cx, move |window, cx| {
            arm::request(
                req,
                origin,
                move |a, _, cx| {
                    if !a.ok {
                        return;
                    }
                    if stacked {
                        state.move_stacked = a.checked;
                    }
                    weak.update(cx, |v, cx| v.send_preset(ctx, base, &state, done, cx)).ok();
                },
                window,
                cx,
            );
        });
    }

    /// The plan's InteractiveRebase write: its rows, chips and stacked-branches choice.
    fn send_preset(&mut self, ctx: WriteCtx, base: String, state: &EditorState, done: String, cx: &mut Context<Self>) {
        let repo = ctx.repo;
        let (rows, chips) = to_request(state);
        let refs = update_refs(state);
        let worktree = ctx.worktree.clone();
        let (branch, expect) = (state.branch.clone(), state.expect.clone());
        let w = Write::new(&ctx, move |asked| {
            let mut params = json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "branch": branch, "base": base, "expect": expect, "rows": rows, "chips": chips, "confirm": { "autostash": asked.autostash } });
            if let Some(u) = refs {
                params["updateRefs"] = json!(u);
            }
            call("interactiveRebase", params)
        })
        .on_success(move |this, out, cx| {
            if out["status"] == "done" {
                toast::show(done.clone(), cx);
            }
            this.reload(repo, cx);
        });
        self.write(w, cx);
    }

    /// The palette's "Interactive rebase…": HEAD's branch onto its upstream; with none, a toast says where to start it.
    pub(crate) fn palette_rebase(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        if let Some(why) = Self::rebase_busy(tab) {
            return self.show_toast(why, cx);
        }
        let Some((branch, upstream)) = tab.rebase_head() else { return };
        let Some(base) = upstream else {
            return self.show_toast(
                format!("{branch} has no upstream: open \"Interactive rebase {branch} onto …\" from a branch's menu"),
                cx,
            );
        };
        self.open_rebase_editor(OpenRebase { branch, base, preset: None }, cx);
    }

    /// Ctrl+Z and Ctrl+Shift+Z in the editor: the plan's.
    pub(crate) fn rebase_undo(&mut self, back: bool, cx: &mut Context<Self>) {
        self.with_rebase(cx, |s, _| {
            s.step(back);
        });
    }
}
