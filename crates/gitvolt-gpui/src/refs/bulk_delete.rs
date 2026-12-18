//! Deleting several branches at once (`ui/src/branches/bulkDelete.ts`, `BulkDeleteDialog.tsx`): the sidebar's selection
//! or a folder. A modal dialog, the one exception to arming in place (AGENTS.md): it lists every branch it will delete,
//! local and per remote, the skipped ones with why, the unmerged ones behind their own box, each remote's behind its own;
//! its red button names the exact action, and the keyboard starts on Cancel.

use crate::app::GitVolt;
use crate::sidebar::Picked;
use crate::theme;
use crate::ui::controls::{self, ButtonKind, check_row};
use crate::ui::modal::{self, Modal};
use crate::ui::toast;
use crate::write::{Write, WriteCtx, call};
use gpui::prelude::*;
use gpui::*;
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;

pub(crate) const DIALOG: &str = "bulk-delete";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Check {
    Ok,
    Unmerged { into: String, commits: u64 },
    Skipped(String),
}

/// One branch of the plan: `remote` for a remote branch; `oid`, the local tip or the remote one's lease.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Planned {
    pub(crate) remote: Option<String>,
    pub(crate) branch: String,
    pub(crate) oid: String,
    pub(crate) check: Check,
}

impl Planned {
    fn shown(&self) -> String {
        match &self.remote {
            Some(r) => format!("{r}/{}", self.branch),
            None => self.branch.clone(),
        }
    }
}

/// The core's `BulkDeletePlan`, and whether only remote branches were picked (their boxes then start ticked).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BulkPlan {
    pub(crate) branches: Vec<Planned>,
    pub(crate) only_remote: bool,
}

impl BulkPlan {
    pub(crate) fn of(v: &Value) -> Self {
        let check = |c: &Value| match c["status"].as_str() {
            Some("ok") => Check::Ok,
            Some("unmerged") => Check::Unmerged {
                into: c["into"].as_str().unwrap_or_default().to_string(),
                commits: c["commits"].as_u64().unwrap_or(0),
            },
            _ => Check::Skipped(c["why"].as_str().unwrap_or_default().to_string()),
        };
        let list = |key: &str| v[key].as_array().cloned().unwrap_or_default();
        let mut branches: Vec<Planned> = list("locals")
            .iter()
            .map(|l| Planned {
                remote: None,
                branch: l["branch"].as_str().unwrap_or_default().to_string(),
                oid: l["oid"].as_str().unwrap_or_default().to_string(),
                check: check(&l["check"]),
            })
            .collect();
        branches.extend(list("remotes").iter().map(|r| Planned {
            remote: r["remote"].as_str().map(str::to_string),
            branch: r["branch"].as_str().unwrap_or_default().to_string(),
            oid: r["lease"].as_str().unwrap_or_default().to_string(),
            check: check(&r["check"]),
        }));
        Self { only_remote: list("locals").is_empty(), branches }
    }

    /// The remotes it would delete on, in order.
    pub(crate) fn remotes(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for b in &self.branches {
            if let Some(r) = b.remote.as_ref().filter(|_| b.check == Check::Ok)
                && !out.contains(r)
            {
                out.push(r.clone());
            }
        }
        out
    }

    pub(crate) fn unmerged(&self) -> usize {
        self.branches.iter().filter(|b| matches!(b.check, Check::Unmerged { .. })).count()
    }

    pub(crate) fn skipped(&self) -> usize {
        self.branches.iter().filter(|b| matches!(b.check, Check::Skipped(_))).count()
    }

    /// The local branches and the remote ones the boxes leave in.
    pub(crate) fn chosen(&self, unmerged: bool, remotes: &BTreeSet<String>) -> (Vec<&Planned>, Vec<&Planned>) {
        let locals = self
            .branches
            .iter()
            .filter(|b| b.remote.is_none())
            .filter(|b| b.check == Check::Ok || (unmerged && matches!(b.check, Check::Unmerged { .. })))
            .collect();
        let on = self
            .branches
            .iter()
            .filter(|b| b.check == Check::Ok && b.remote.as_ref().is_some_and(|r| remotes.contains(r)))
            .collect();
        (locals, on)
    }

    /// The red button's words for what the boxes leave in.
    pub(crate) fn button(&self, unmerged: bool, remotes: &BTreeSet<String>) -> String {
        let (locals, on) = self.chosen(unmerged, remotes);
        let per: Vec<(String, usize)> = self
            .remotes()
            .into_iter()
            .map(|r| {
                let n = on.iter().filter(|b| b.remote.as_deref() == Some(r.as_str())).count();
                (r, n)
            })
            .filter(|x| x.1 > 0)
            .collect();
        bulk_label(locals.len(), &per)
    }
}

pub(crate) fn branches_word(n: usize) -> String {
    format!("{n} {}", if n == 1 { "branch" } else { "branches" })
}

/// "Delete 7 branches", "Delete 7 branches and 2 on origin", "Delete 2 branches on origin"; "Nothing to delete".
pub(crate) fn bulk_label(local: usize, remote: &[(String, usize)]) -> String {
    let on: Vec<String> = remote.iter().map(|(r, n)| format!("{n} on {r}")).collect();
    let and = |parts: &[String]| match parts {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    };
    match (local, on.is_empty()) {
        (0, true) => "Nothing to delete".to_string(),
        (n, true) => format!("Delete {}", branches_word(n)),
        (0, false) => {
            let (r, n) = &remote[0];
            let first = format!("{} on {r}", branches_word(*n));
            let mut parts = vec![first];
            parts.extend(on[1..].iter().cloned());
            format!("Delete {}", and(&parts))
        }
        (n, false) => {
            let mut parts = vec![branches_word(n)];
            parts.extend(on);
            format!("Delete {}", and(&parts))
        }
    }
}

/// The toast after a bulk delete where not everything went: what failed and why, what was left out. None when all went.
pub(crate) fn bulk_summary(results: &[Value]) -> Option<String> {
    let name = |x: &Value| match x["remote"].as_str() {
        Some(r) => format!("{r}/{}", x["branch"].as_str().unwrap_or_default()),
        None => x["branch"].as_str().unwrap_or_default().to_string(),
    };
    let with = |status: &str| -> Vec<String> {
        results
            .iter()
            .filter(|x| x["status"] == status)
            .map(|x| format!("{} ({})", name(x), x["message"].as_str().unwrap_or_default()))
            .collect()
    };
    let (failed, skipped) = (with("failed"), with("skipped"));
    if failed.is_empty() && skipped.is_empty() {
        return None;
    }
    let deleted = results.iter().filter(|x| x["status"] == "deleted").count();
    let mut text = format!("Deleted {deleted} of {}.", branches_word(results.len()));
    if !failed.is_empty() {
        text.push_str(&format!(" Failed: {}.", failed.join(", ")));
    }
    if !skipped.is_empty() {
        text.push_str(&format!(" Left: {}.", skipped.join(", ")));
    }
    Some(text)
}

/// What's listed above the list, always in view: "5 local branches, 2 on origin · 1 unmerged · 2 skipped".
pub(crate) fn bulk_counts(plan: &BulkPlan) -> String {
    let locals = plan.branches.iter().filter(|b| b.remote.is_none() && !matches!(b.check, Check::Skipped(_))).count();
    let mut parts = Vec::new();
    if locals > 0 {
        parts.push(format!("{locals} local {}", if locals == 1 { "branch" } else { "branches" }));
    }
    for r in plan.remotes() {
        let n =
            plan.branches.iter().filter(|b| b.check == Check::Ok && b.remote.as_deref() == Some(r.as_str())).count();
        parts.push(format!("{n} on {r}"));
    }
    let mut text = if parts.is_empty() { "Nothing to delete".to_string() } else { parts.join(", ") };
    if plan.unmerged() > 0 {
        text.push_str(&format!(" · {} unmerged", plan.unmerged()));
    }
    if plan.skipped() > 0 {
        text.push_str(&format!(" · {} skipped", plan.skipped()));
    }
    text
}

impl GitVolt {
    /// The selection's or a folder's "Delete N branches…": the plan, then its dialog.
    pub(crate) fn open_bulk_delete(&mut self, picked: Picked, cx: &mut Context<Self>) {
        if picked.is_empty() {
            return;
        }
        let Some(tab) = self.tabs.get(self.active) else { return };
        let ctx = tab.write_target();
        let remotes: Vec<Value> = picked.remotes.iter().map(|(r, b)| json!({ "remote": r, "branch": b })).collect();
        let body = call(
            "branchDeletePlan",
            json!({ "repo": crate::app::core_repo(ctx.repo), "worktree": ctx.worktree, "locals": picked.locals, "remotes": remotes }),
        );
        if cfg!(test) {
            self.sent.borrow_mut().push(body);
            return;
        }
        let api = self.api.clone();
        let read = self.rt.spawn(async move { api.dispatch(crate::write::request_of(body)?).await });
        cx.spawn(async move |this, cx| {
            let answer = read.await.unwrap_or_else(|e| Err(gitvolt_core::error::GbError::other(e.to_string())));
            this.update(cx, |this, cx| match answer {
                Ok(v) => {
                    let (plan, weak) = (BulkPlan::of(&v), cx.weak_entity());
                    this.with_window(cx, move |window, cx| show_bulk_delete(weak, ctx, plan, window, cx));
                }
                Err(e) => this.toast_error(&e, Some(ctx.repo), None, None, cx),
            })
            .ok();
        })
        .detach();
    }

    /// The dialog's Delete: one write; what didn't go, in a toast.
    pub(crate) fn run_bulk_delete(
        &mut self,
        ctx: WriteCtx,
        locals: Vec<Planned>,
        remotes: Vec<Planned>,
        unmerged: bool,
        cx: &mut Context<Self>,
    ) {
        let repo = ctx.repo;
        let mut refs: Vec<String> = locals.iter().map(|b| format!("refs/heads/{}", b.branch)).collect();
        refs.extend(
            remotes.iter().map(|b| format!("refs/remotes/{}/{}", b.remote.as_deref().unwrap_or_default(), b.branch)),
        );
        self.start_pending(repo, &refs, "delete");
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo) {
            tab.side.picks.clear();
        }
        let worktree = ctx.worktree.clone();
        let l: Vec<Value> = locals.iter().map(|b| json!({ "branch": b.branch, "oid": b.oid })).collect();
        let r: Vec<Value> =
            remotes.iter().map(|b| json!({ "remote": b.remote, "branch": b.branch, "lease": b.oid })).collect();
        let w = Write::new(&ctx, move |_| {
            call("deleteBranches", json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "locals": l, "remotes": r, "unmerged": unmerged }))
        })
        .on_success(|_, out, cx| {
            if let Some(text) = bulk_summary(out["results"].as_array().map_or(&[][..], Vec::as_slice)) {
                toast::show_error(text, cx);
            }
        })
        .on_end(move |this, _, cx| {
            this.end_pending(repo, &refs, "delete");
            cx.notify();
        });
        self.write(w, cx);
    }
}

/// The dialog, over `plan`.
pub(crate) fn show_bulk_delete(
    this: WeakEntity<GitVolt>,
    ctx: WriteCtx,
    plan: BulkPlan,
    window: &mut Window,
    cx: &mut App,
) {
    let plan = Rc::new(plan);
    let remotes = plan.remotes();
    let unmerged = Rc::new(Cell::new(false));
    // Only remote branches picked: deleting them is what was asked, so their boxes start ticked.
    let on: Rc<RefCell<BTreeSet<String>>> =
        Rc::new(RefCell::new(if plan.only_remote { remotes.iter().cloned().collect() } else { BTreeSet::new() }));
    let boxes: Vec<FocusHandle> = (0..=remotes.len()).map(|_| cx.focus_handle().tab_stop(true)).collect();
    let (cancel, go) = (cx.focus_handle().tab_stop(true), cx.focus_handle().tab_stop(true));
    let run: crate::ui::Action = {
        let (plan, unmerged, on) = (plan.clone(), unmerged.clone(), on.clone());
        Rc::new(move |window, cx| {
            let (locals, rs) = {
                let on = on.borrow();
                let (l, r) = plan.chosen(unmerged.get(), &on);
                (l.into_iter().cloned().collect::<Vec<_>>(), r.into_iter().cloned().collect::<Vec<_>>())
            };
            if locals.is_empty() && rs.is_empty() {
                return;
            }
            modal::close(DIALOG, window, cx);
            let (ctx, u) = (ctx.clone(), unmerged.get());
            this.update(cx, |v, cx| v.run_bulk_delete(ctx, locals, rs, u, cx)).ok();
        })
    };
    let first = cancel.clone();
    let m = Modal::new(DIALOG, move |_, _| {
        let u = unmerged.get();
        let on_now = on.borrow().clone();
        let can = {
            let (l, r) = plan.chosen(u, &on_now);
            !l.is_empty() || !r.is_empty()
        };
        let mut list = div()
            .id("bulk-delete-list")
            .flex()
            .flex_col()
            .max_h(px(260.))
            .overflow_y_scroll()
            .py(px(4.))
            .px(px(8.))
            .bg(theme::app_bg())
            .border_1()
            .border_color(theme::section_border())
            .rounded(px(4.));
        let locals: Vec<&Planned> =
            plan.branches.iter().filter(|b| b.remote.is_none() && !matches!(b.check, Check::Skipped(_))).collect();
        if !locals.is_empty() {
            list = list.child(group_head("Local"));
            for b in locals {
                let (note, kept) = match &b.check {
                    Check::Unmerged { into, commits } => {
                        (Some(format!("unmerged: {} not in {into}", super::commits_word(*commits))), !u)
                    }
                    _ => (None, false),
                };
                list = list.child(branch_line(b.shown(), note, kept));
            }
        }
        for r in &remotes {
            list = list.child(group_head(&format!("On {r}")));
            let kept = !on_now.contains(r);
            for b in plan.branches.iter().filter(|b| b.check == Check::Ok && b.remote.as_ref() == Some(r)) {
                list = list.child(branch_line(b.shown(), None, kept));
            }
        }
        let skipped: Vec<&Planned> = plan.branches.iter().filter(|b| matches!(b.check, Check::Skipped(_))).collect();
        if !skipped.is_empty() {
            list = list.child(group_head("Skipped"));
            for b in skipped {
                let Check::Skipped(why) = &b.check else { continue };
                list = list.child(skipped_line(b.shown(), why.clone()));
            }
        }
        let mut options = div().flex().flex_col().gap(px(6.));
        let n = plan.unmerged();
        if n > 0 {
            let flag = unmerged.clone();
            let flip = unmerged.clone();
            let row = check_row(
                "bulk-unmerged",
                u,
                format!("Also delete {n} unmerged {}", if n == 1 { "branch" } else { "branches" }),
                move |v, _, cx| {
                    flag.set(v);
                    cx.refresh_windows();
                },
            );
            options = options.child(controls::tabbable(
                row.border_1().border_color(transparent_black()).rounded(px(3.)).ml(px(-1.)),
                &boxes[0],
                move |_, cx| {
                    flip.set(!flip.get());
                    cx.refresh_windows();
                },
            ));
        }
        for (k, r) in remotes.iter().enumerate() {
            let count = plan.branches.iter().filter(|b| b.check == Check::Ok && b.remote.as_ref() == Some(r)).count();
            let (set, flip, name, name2) = (on.clone(), on.clone(), r.clone(), r.clone());
            let row = check_row(
                ("bulk-remote", k),
                on_now.contains(r),
                format!("Also delete {} on {r}", branches_word(count)),
                move |v, _, cx| {
                    if v {
                        set.borrow_mut().insert(name.clone());
                    } else {
                        set.borrow_mut().remove(&name);
                    }
                    cx.refresh_windows();
                },
            );
            options = options.child(controls::tabbable(
                row.border_1().border_color(transparent_black()).rounded(px(3.)).ml(px(-1.)),
                &boxes[k + 1],
                move |_, cx| {
                    let mut set = flip.borrow_mut();
                    if !set.remove(&name2) {
                        set.insert(name2.clone());
                    }
                    cx.refresh_windows();
                },
            ));
        }
        if !remotes.is_empty() {
            options = options.child(
                div()
                    .text_size(px(12.))
                    .text_color(theme::text_secondary())
                    .child("Deleting branches on a remote can't be undone from GitVolt."),
            );
        }
        let (run2, run3) = (run.clone(), run.clone());
        let label = plan.button(u, &on_now);
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(modal::title("Delete branches"))
            .child(div().mt(px(-8.)).text_color(theme::text_secondary()).child(bulk_counts(&plan)))
            .child(list)
            .child(options)
            .child(
                modal::actions_row()
                    .child(controls::tabbable(
                        controls::button("bulk-cancel", "Cancel", ButtonKind::Plain, true)
                            .on_click(|_, window, cx| modal::close(DIALOG, window, cx)),
                        &cancel,
                        |window, cx| modal::close(DIALOG, window, cx),
                    ))
                    .child(controls::tabbable(
                        controls::button("bulk-go", label, ButtonKind::Danger, can).when(can, |d| {
                            d.bg(theme::red())
                                .text_color(theme::text_on_accent())
                                .on_click(move |_, window, cx| run2(window, cx))
                        }),
                        &go,
                        move |window, cx| run3(window, cx),
                    )),
            )
            .into_any_element()
    })
    .width(480.)
    .focus(first);
    modal::open(m, window, cx);
}

fn group_head(text: &str) -> Div {
    div()
        .pt(px(6.))
        .pb(px(2.))
        .text_size(px(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::text_secondary())
        .child(text.to_string())
}

/// A branch the dialog would delete; `kept`, one its box leaves out (dimmed, "kept").
fn branch_line(name: String, note: Option<String>, kept: bool) -> Div {
    let ink = if kept { theme::text_disabled() } else { theme::text_selected() };
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .h(px(20.))
        .child(crate::app::icon("git-branch", 12., ink))
        .child(div().min_w_0().truncate().text_color(ink).child(name))
        .when_some(note, |d, n| d.child(div().flex_none().text_size(px(12.)).text_color(theme::orange()).child(n)))
        .when(kept, |d| d.child(div().flex_none().text_size(px(12.)).text_color(theme::text_disabled()).child("kept")))
}

fn skipped_line(name: String, why: String) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .h(px(20.))
        .child(crate::app::icon("circle-slash", 12., theme::text_disabled()))
        .child(div().min_w_0().truncate().text_color(theme::text_disabled()).child(name))
        .child(div().flex_none().text_size(px(12.)).text_color(theme::text_secondary()).child(why))
}

#[cfg(test)]
mod tests;
