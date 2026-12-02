//! Dragging a branch chip onto another: the drag itself and the drop's menu.

use super::integrate::{IntegrateEnv, integrate_rows};
use super::is_ancestor;
use crate::app::GitVolt;
use crate::model::Chip;
use crate::ui::arm::Origin;
use crate::ui::menu::{self, MenuRow};
use gpui::*;
use serde_json::json;
use std::rc::Rc;

impl GitVolt {
    /// The menu of a local branch chip dropped on another: Merge A into B, Rebase B onto A; when B isn't
    /// checked out, each checks it out first.
    fn branch_drop_rows(
        &self,
        from_row: usize,
        from: &Chip,
        onto_row: usize,
        onto: &Chip,
        this: &WeakEntity<GitVolt>,
    ) -> Vec<MenuRow> {
        let Some(tab) = self.tabs.get(self.active) else { return Vec::new() };
        let Some(g) = tab.graph.as_ref() else { return Vec::new() };
        if !from.local || !onto.local || from.name == onto.name {
            return Vec::new();
        }
        let (Some(a_row), Some(b_row)) = (g.rows.get(from_row), g.rows.get(onto_row)) else { return Vec::new() };
        let (a, b) = (from.name.to_string(), onto.name.to_string());
        let (a_sha, b_sha) = (a_row.id.to_string(), b_row.id.to_string());
        let here = tab.head_branch().as_deref() == Some(b.as_str());
        let busy = tab.busy_reason();
        let ctx = tab.write_target();
        let local = tab.local_branch(&b);
        let away = local.as_ref().and_then(|l| l.checked_out.clone()).filter(|w| *w != tab.worktree);
        let env = IntegrateEnv { head_branch: Some(b.clone()), head_sha: Some(b_sha.clone()), busy: busy.clone() };
        let mut rows = integrate_rows(&a_sha, from, false, g, &env, this, &ctx);
        rows.retain(|r| !matches!(r, MenuRow::Action(x) if x.id.as_ref() == "integrate.ff"));
        if rows.is_empty() && is_ancestor(g, &a_sha, &b_sha) == Some(true) {
            rows.push(
                MenuRow::action(
                    "integrate.merge",
                    format!("Merge {a} into {b}"),
                    "git-merge",
                    format!("git merge {a} on {b}"),
                    |_, _| {},
                )
                .disabled(busy.clone().unwrap_or_else(|| format!("{b} already contains {a}"))),
            );
        }
        rows.extend(self.rebase_onto_rows(&a_sha, from, Some((b.clone(), b_sha.clone())), this));
        if here {
            return rows;
        }
        let where_ = away.filter(|_| busy.is_none()).map(|w| format!("{b} is checked out in {w}"));
        rows.into_iter()
            .map(|r| {
                let MenuRow::Action(mut a) = r else { return r };
                if let Some(why) = &where_ {
                    a.disabled = Some(why.clone().into());
                    return MenuRow::Action(a);
                }
                if a.disabled.is_some() {
                    return MenuRow::Action(a);
                }
                a.tooltip = format!("{}. Checks out {b} first.", a.tooltip).into();
                let run = a.run.clone();
                let (weak, ctx, name, tip, head) =
                    (this.clone(), ctx.clone(), b.clone(), b_sha.clone(), tab.head_sha());
                a.run = Rc::new(move |_, cx| {
                    let (run, ctx, name, tip, head) =
                        (run.clone(), ctx.clone(), name.clone(), tip.clone(), head.clone());
                    weak.update(cx, |v, cx| {
                        let full = format!("refs/heads/{name}");
                        let then: crate::write::After = Rc::new(move |this, cx| {
                            let run = run.clone();
                            this.with_window(cx, move |window, cx| run(window, cx));
                        });
                        v.checkout(
                            ctx,
                            json!({ "kind": "branch", "name": name }),
                            json!({ "head": head, "refs": { full: tip } }),
                            None,
                            Origin::None,
                            Some(then),
                            cx,
                        );
                    })
                    .ok();
                });
                MenuRow::Action(a)
            })
            .collect()
    }
}

/// A chip being dragged onto another.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct BranchDrag {
    row: usize,
    pub(crate) chip: Chip,
    from: Point<Pixels>,
    pub(crate) at: Point<Pixels>,
    pub(crate) active: bool,
}

const DRAG_THRESHOLD: f32 = 4.;

impl GitVolt {
    pub(crate) fn start_branch_drag(&mut self, row: usize, chip: Chip, at: Point<Pixels>) {
        if !chip.local {
            return;
        }
        self.branch_drag = Some(BranchDrag { row, chip, from: at, at, active: false });
    }

    pub(crate) fn on_branch_drag(&mut self, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(d) = self.branch_drag.as_mut() else { return };
        if e.pressed_button != Some(MouseButton::Left) {
            self.branch_drag = None;
            cx.notify();
            return;
        }
        d.at = e.position;
        let dist = (e.position.x - d.from.x).as_f32().hypot((e.position.y - d.from.y).as_f32());
        if !d.active && dist < DRAG_THRESHOLD {
            return;
        }
        d.active = true;
        cx.notify();
    }

    /// The chip under `at`.
    fn chip_at(&self, at: Point<Pixels>, cx: &App) -> Option<(usize, Chip)> {
        let tab = self.tabs.get(self.active)?;
        let g = tab.graph.as_ref()?;
        let ui = crate::ui::Ui::get(cx);
        g.rows.iter().enumerate().find_map(|(i, r)| {
            r.chips
                .iter()
                .find(|c| ui.anchor(&format!("chip:{i}:{}", c.name)).is_some_and(|b| b.contains(&at)))
                .map(|c| (i, c.clone()))
        })
    }

    /// The release: over another local branch's chip, its menu.
    pub(crate) fn end_branch_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.branch_drag.take() else { return };
        cx.notify();
        if !d.active {
            return;
        }
        let Some((row, onto)) = self.chip_at(d.at, cx) else { return };
        let weak = cx.weak_entity();
        let rows = self.branch_drop_rows(d.row, &d.chip, row, &onto, &weak);
        if !rows.is_empty() {
            menu::open_context(rows, d.at, window, cx);
        }
    }
}
