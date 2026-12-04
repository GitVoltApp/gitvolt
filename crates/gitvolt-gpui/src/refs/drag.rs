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
        let main = g.worktrees.iter().find(|w| w.is_main).map_or(String::new(), |w| w.path.clone());
        let where_ = away
            .filter(|_| busy.is_none())
            .map(|w| format!("{b} is checked out in {}", crate::manage::worktree_shown(&main, &w)));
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
                        let (repo, worktree) = (ctx.repo, ctx.worktree.clone());
                        let before = v.autostash_conflicts(repo, &worktree);
                        let then: crate::write::After = Rc::new(move |this, cx| {
                            // Restored changes that conflict leave an unmerged index the action would fail on: the
                            // user stays on B with the conflict banner, as after a checkout by hand (web: `checkedOut`).
                            if this.autostash_conflicts(repo, &worktree).iter().any(|e| !before.contains(e)) {
                                return;
                            }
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

    /// The worktree's autostash-conflicts banners, by journal entry.
    fn autostash_conflicts(&self, repo: u32, worktree: &str) -> Vec<u64> {
        self.ops.journal(repo, worktree).map_or(Vec::new(), |j| {
            j.banners
                .iter()
                .filter(|b| b.kind == gitvolt_core::journal::BannerKind::AutostashConflicts)
                .map(|b| b.entry)
                .collect()
        })
    }
}

/// A chip being dragged onto another. It goes by the branch's name: a reload meanwhile can move its row.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct BranchDrag {
    pub(crate) chip: Chip,
    from: Point<Pixels>,
    pub(crate) at: Point<Pixels>,
    pub(crate) active: bool,
    /// The other local branch under the pointer: its chip is outlined.
    pub(crate) over: Option<SharedString>,
    /// Held near the rows' top or bottom edge: they scroll, a step a frame.
    scrolling: bool,
}

const DRAG_THRESHOLD: f32 = 4.;
/// `useTabDrag.ts`'s `EDGE_ZONE_PX` and `EDGE_MAX_PX`.
const EDGE_ZONE: f32 = 40.;
const EDGE_MAX: f32 = 14.;
const FRAME: std::time::Duration = std::time::Duration::from_millis(16);

/// How far a drag held at `y` scrolls the rows between `top` and `bottom` this frame: faster the deeper into the edge
/// zone, none outside it (`edgeScrollStep`).
pub(crate) fn edge_step(y: f32, top: f32, bottom: f32) -> f32 {
    let depth = if y < top + EDGE_ZONE {
        y - (top + EDGE_ZONE)
    } else if y > bottom - EDGE_ZONE {
        y - (bottom - EDGE_ZONE)
    } else {
        0.
    };
    if depth == 0. {
        return 0.;
    }
    depth.signum() * (EDGE_MAX * (depth.abs() / EDGE_ZONE).min(1.)).round().max(1.)
}

impl GitVolt {
    pub(crate) fn start_branch_drag(&mut self, chip: Chip, at: Point<Pixels>) {
        if !chip.local {
            return;
        }
        self.branch_drag = Some(BranchDrag { chip, from: at, at, active: false, over: None, scrolling: false });
    }

    /// The window lost the focus: a branch drag ends with no drop, its release wherever it comes (`branchDrag.ts`).
    pub(crate) fn blur_branch_drag(&mut self, cx: &mut Context<Self>) {
        if self.branch_drag.take().is_some() {
            cx.notify();
        }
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
        self.drag_over(cx);
        self.edge_scroll(cx);
        cx.notify();
    }

    /// The local branch now under the pointer, other than the dragged one.
    fn drag_over(&mut self, cx: &App) {
        let Some(at) = self.branch_drag.as_ref().map(|d| d.at) else { return };
        let over = self.chip_at(at, cx).map(|(_, c)| c).filter(|c| c.local).map(|c| c.name);
        if let Some(d) = self.branch_drag.as_mut() {
            d.over = over.filter(|o| *o != d.chip.name);
        }
    }

    /// Held near the rows' top or bottom edge, they scroll a step a frame, only while it's there and they still move
    /// that way; the next move starts it again.
    fn edge_scroll(&mut self, cx: &mut Context<Self>) {
        let Some(d) = self.branch_drag.as_mut().filter(|d| d.active && !d.scrolling) else { return };
        let Some(tab) = self.tabs.get(self.active) else { return };
        let list = tab.list.0.borrow().base_handle.bounds();
        if edge_step(d.at.y.as_f32(), list.top().as_f32(), list.bottom().as_f32()) == 0. {
            return;
        }
        d.scrolling = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(FRAME).await;
                if !this.update(cx, |v, cx| v.edge_scroll_step(cx)).unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }

    fn edge_scroll_step(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(at) = self.branch_drag.as_ref().filter(|d| d.active).map(|d| d.at) else { return false };
        let moved = self.tabs.get(self.active).is_some_and(|tab| {
            let handle = tab.list.0.borrow().base_handle.clone();
            let list = handle.bounds();
            let dy = edge_step(at.y.as_f32(), list.top().as_f32(), list.bottom().as_f32());
            let o = handle.offset();
            let y = (o.y - px(dy)).clamp(-handle.max_offset().y, px(0.));
            if dy == 0. || y == o.y {
                return false;
            }
            handle.set_offset(point(o.x, y));
            true
        });
        if !moved {
            if let Some(d) = self.branch_drag.as_mut() {
                d.scrolling = false;
            }
            return false;
        }
        self.scroll_chip_float(cx);
        self.drag_over(cx);
        cx.notify();
        true
    }

    /// The chip under `at`: a floating stack's row first, as it lies over the chips.
    fn chip_at(&self, at: Point<Pixels>, cx: &App) -> Option<(usize, Chip)> {
        let tab = self.tabs.get(self.active)?;
        let g = tab.graph.as_ref()?;
        let ui = crate::ui::Ui::get(cx);
        ["chip-float", "chip"].into_iter().find_map(|kind| {
            g.rows.iter().enumerate().find_map(|(i, r)| {
                r.chips
                    .iter()
                    .find(|c| ui.anchor(&format!("{kind}:{i}:{}", c.name)).is_some_and(|b| b.contains(&at)))
                    .map(|c| (i, c.clone()))
            })
        })
    }

    /// Local branch `name`'s chip and its row in the graph as it is now.
    fn local_chip(&self, name: &str) -> Option<(usize, Chip)> {
        let g = self.tabs.get(self.active)?.graph.as_ref()?;
        g.rows
            .iter()
            .enumerate()
            .find_map(|(i, r)| r.chips.iter().find(|c| c.local && c.name == name).map(|c| (i, c.clone())))
    }

    /// The release: over another local branch's chip, its menu.
    pub(crate) fn end_branch_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.branch_drag.take() else { return };
        cx.notify();
        if !d.active {
            return;
        }
        let Some((row, onto)) = self.chip_at(d.at, cx) else { return };
        let Some((from_row, from)) = self.local_chip(&d.chip.name) else { return };
        let weak = cx.weak_entity();
        let rows = self.branch_drop_rows(from_row, &from, row, &onto, &weak);
        if !rows.is_empty() {
            menu::open_context(rows, d.at, window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::edge_step;
    use std::prelude::v1::test;

    #[test]
    fn a_drag_scrolls_faster_the_deeper_into_the_edge_zone() {
        assert_eq!(edge_step(300., 100., 500.), 0.);
        assert_eq!(edge_step(139., 100., 500.), -1.);
        assert_eq!(edge_step(120., 100., 500.), -7.);
        assert_eq!(edge_step(40., 100., 500.), -14.);
        assert_eq!(edge_step(480., 100., 500.), 7.);
    }
}
