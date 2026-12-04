//! The stack's handlers on `GitVolt`: after a merge (retarget, fetch, rebase, sync), and Create stack's dialog and run.

use super::{
    AfterMerge, CreateReport, MemberPlan, StackEnv, after_merge, after_merge_blocked, after_merge_label, base_branch,
    create_summary, first_after_merge, is_open, member_plans, refresh_stack_lines, stack_env_of, submit_label,
};
use crate::app::{GitVolt, core_repo};
use crate::forge::text::{mr_noun, mr_ref};
use crate::stacks::{Drop, Stack, join_names};
use crate::theme;
use crate::ui::arm::Origin;
use crate::ui::input::{InputEvent, TextInput};
use crate::ui::menu::MenuRow;
use crate::ui::modal;
use crate::ui::toast::{self, Options};
use crate::ui::tooltip::tip;
use gitvolt_core::api::Request;
use gitvolt_core::forge::ForgeKind;
use gitvolt_core::forge::stack::{StackMode, StackSync, StackView};
use gitvolt_core::forge::types::{CreateMr, CreateOutcome, ForgeMr, SourceRef};
use gpui::prelude::*;
use gpui::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

thread_local! {
    /// Merged MRs/PRs prompted for this session, by repository: every tab on it, and one closed and opened again.
    static PROMPTED: RefCell<std::collections::HashSet<(u32, u64)>> = RefCell::default();
}

impl GitVolt {
    /// A stack's prompt after its bottom merged, once per merged MR/PR a session.
    pub(crate) fn stack_after_merge(&mut self, tab: u32, _number: u64, cx: &mut Context<Self>) {
        self.stack_prompt(tab, cx);
    }

    /// From the store's changes. Its action recomputes first: the toast may be old (web: `promptFor`).
    pub(crate) fn stack_prompt(&mut self, tab: u32, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.iter().find(|t| t.id == tab) else { return };
        let Some((env, kind)) = stack_env_of(t).zip(t.forge.kind) else { return };
        self.stack_prompt_in(tab, &env, kind, cx);
    }

    /// A poll ended: the cards' stack lines and the prompt, from one env.
    pub(crate) fn stack_after_poll(&mut self, tab: u32, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.iter().find(|t| t.id == tab) else { return };
        let env = stack_env_of(t);
        refresh_stack_lines(t, env.as_ref());
        if let Some((env, kind)) = env.zip(t.forge.kind) {
            self.stack_prompt_in(tab, &env, kind, cx);
        }
    }

    fn stack_prompt_in(&mut self, tab: u32, env: &StackEnv, kind: ForgeKind, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.iter().find(|t| t.id == tab) else { return };
        let repo = core_repo(tab);
        let asked = |n: u64| PROMPTED.with_borrow(|p| p.contains(&(repo, n)));
        let Some(a) = first_after_merge(env, &|x| !asked(x.merged.number)) else { return };
        let number = a.merged.number;
        PROMPTED.with_borrow_mut(|p| p.insert((repo, number)));
        let merged = mr_ref(kind, number);
        let Some(top) = a.branches.last().cloned() else { return };
        if t.head_branch().as_deref() != Some(top.as_str()) {
            let what = if a.retarget {
                format!("retarget {} and rebase the stack", mr_ref(kind, a.next.number))
            } else {
                "rebase the stack".to_string()
            };
            toast::show_with(
                format!("{merged} was merged: check out {top} to {what}"),
                Options { sticky: true, ..Default::default() },
                cx,
            );
        } else {
            let label = if a.retarget {
                format!("Retarget the next {} and rebase the stack", mr_noun(kind))
            } else {
                format!("Rebase the stack without {merged}")
            };
            let w = cx.weak_entity();
            let action = toast::ToastAction {
                label: label.into(),
                run: Rc::new(move |window: &mut Window, cx: &mut App| {
                    w.update(cx, |v, cx| v.stack_rerun(tab, number, window, cx)).ok();
                }),
            };
            toast::show_with(
                format!("{merged} was merged."),
                Options { sticky: true, actions: vec![action], ..Default::default() },
                cx,
            );
        }
    }

    fn stack_rerun(&mut self, tab: u32, number: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.iter().find(|t| t.id == tab) else { return };
        let Some((env, kind)) = stack_env_of(t).zip(t.forge.kind) else {
            return toast::show_error("Couldn't retarget: the repository isn't ready", cx);
        };
        let Some(a) = first_after_merge(&env, &|x| x.merged.number == number) else {
            return toast::show(format!("{} no longer has a stack to retarget and rebase", mr_ref(kind, number)), cx);
        };
        if let Some(why) = after_merge_blocked(t, &a) {
            return toast::show_error(why, cx);
        }
        self.stack_retarget_and_rebase(tab, a, Origin::None, window, cx);
    }

    /// Retarget first; fetch; rebase without the merged commits; push; the Stack tables. Each failure stops what's after it (web: `retargetAndRebase`).
    pub(super) fn stack_retarget_and_rebase(
        &mut self,
        tab: u32,
        a: AfterMerge,
        origin: Origin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab) else { return };
        let Some(kind) = t.forge.kind else { return };
        // One at a time per merged MR/PR: the button stays enabled for its armed second click.
        if !t.forge.stack_running.insert(a.merged.number) {
            return;
        }
        let _ = window;
        if a.retarget {
            let next = mr_ref(kind, a.next.number);
            let (number, target) = (a.next.number, a.target.clone());
            self.forge_ask::<ForgeMr>(
                Request::ForgeRetarget { repo: core_repo(tab), number, target: target.clone() },
                cx,
                move |v, answer, cx| match answer {
                    Ok(_) => {
                        v.forge_written(tab, cx);
                        v.stack_fetch_step(tab, a.clone(), kind, origin.clone(), cx);
                    }
                    Err(e) => {
                        toast::show_error(format!("Couldn't retarget {next} to {target}: {e}"), cx);
                        v.stack_done(tab, a.merged.number);
                    }
                },
            );
        } else {
            self.stack_fetch_step(tab, a, kind, origin, cx);
        }
    }

    fn stack_done(&mut self, tab: u32, number: u64) {
        if let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab) {
            t.forge.stack_running.remove(&number);
        }
    }

    fn stack_fetch_step(&mut self, tab: u32, a: AfterMerge, kind: ForgeKind, origin: Origin, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.iter().find(|t| t.id == tab) else { return };
        let Some(remote) = t.forge.remote.clone() else { return self.stack_done(tab, a.merged.number) };
        let on_remote = t.remote_groups().into_iter().any(|(g, b)| g == remote && b.iter().any(|x| x.0 == a.target));
        let base =
            if on_remote { format!("refs/remotes/{remote}/{}", a.target) } else { format!("refs/heads/{}", a.target) };
        if !on_remote {
            return self.stack_rebase_step(tab, a, kind, base, origin, cx);
        }
        let ctx = t.write_target();
        let repo = core_repo(tab);
        let did = a.retarget.then(|| format!("Retargeted {} to {}", mr_ref(kind, a.next.number), a.target));
        let not_rebased =
            did.as_ref().map_or("The stack wasn't rebased".to_string(), |d| format!("{d}; the stack wasn't rebased"));
        let (r2, r3, r4, b2) = (remote.clone(), remote.clone(), remote, base);
        let (a2, a3, o2, nr, nr2) = (a.clone(), a, origin, not_rebased.clone(), not_rebased);
        let w = crate::write::Write::new(&ctx, move |_| {
            crate::write::call("fetch", serde_json::json!({ "repo": repo, "background": false, "remote": r2 }))
        })
        .on_success(move |v, out, cx| {
            if out["status"].as_str() == Some("done") {
                let (a, b, o) = (a2.clone(), b2.clone(), o2.clone());
                v.reload_then(tab, cx, move |v, cx| v.stack_rebase_step(tab, a, kind, b, o, cx));
            } else {
                let reason = if out["reason"].as_str() == Some("busy") {
                    "another fetch was running"
                } else {
                    "it needs your credentials"
                };
                toast::show_error(format!("{nr}: fetching {r3} was skipped ({reason})"), cx);
                v.stack_done(tab, a2.merged.number);
            }
        })
        .handle(move |_, e, cx| {
            if e.kind == gitvolt_core::error::GbErrorKind::Cancelled {
                return false;
            }
            toast::show_error(format!("{nr2}: fetching {r4} failed ({})", e.message), cx);
            true
        })
        .on_end(move |v, ok, _| {
            if !ok {
                v.stack_done(tab, a3.merged.number);
            }
        });
        self.write(w, cx);
    }

    fn stack_rebase_step(
        &mut self,
        tab: u32,
        a: AfterMerge,
        kind: ForgeKind,
        base: String,
        origin: Origin,
        cx: &mut Context<Self>,
    ) {
        let (api, repo) = (self.api.clone(), core_repo(tab));
        let (head, b2) = (a.merged.head_sha.clone(), base.clone());
        let job = self.rt.spawn(async move {
            let head = head?;
            let m = api.dispatch(Request::MergeBase { repo, a: head.clone(), b: b2 }).await.ok()?;
            Some(m.as_str() == Some(head.as_str()))
        });
        cx.spawn(async move |this, cx| {
            // A merge-commit or fast-forward merge leaves the merged head in the base: nothing to drop. A squash doesn't.
            let head_in_base = job.await.ok().flatten().unwrap_or(false);
            let Some(handle) = this.update(cx, |v, _| v.window).ok().flatten() else { return };
            handle
                .update(cx, |_, window, cx| {
                    this.update(cx, |v, cx| {
                        let stack = Stack {
                            branches: a.branches.clone(),
                            base: base.clone(),
                            left_behind: Vec::new(),
                            partial: false,
                        };
                        let drop = (!head_in_base && !a.drop_from.is_empty())
                            .then(|| Drop { from: a.drop_from.clone(), branch: a.merged.source_branch.clone() });
                        let (a2, s2) = (a.clone(), stack.clone());
                        let then: crate::stacks::AfterRebase = Rc::new(move |v, status, cx| {
                            v.stack_after_rebase(tab, a2.clone(), kind, s2.clone(), status, head_in_base, cx)
                        });
                        v.rebase_stack_then(stack, origin, None, drop, Some(then), window, cx);
                    })
                    .ok();
                })
                .ok();
        })
        .detach();
    }

    #[allow(clippy::too_many_arguments)]
    fn stack_after_rebase(
        &mut self,
        tab: u32,
        a: AfterMerge,
        kind: ForgeKind,
        stack: Stack,
        status: &str,
        head_in_base: bool,
        cx: &mut Context<Self>,
    ) {
        let did = a.retarget.then(|| format!("Retargeted {} to {}", mr_ref(kind, a.next.number), a.target));
        let top = a.branches.last().cloned().unwrap_or_default();
        match status {
            "done" | "upToDate" => {
                let up_to_date = status == "upToDate";
                let a2 = a.clone();
                self.reload_then(tab, cx, move |v, cx| {
                    let a3 = a2.clone();
                    let d2 = did.clone();
                    let after: crate::stacks::AfterPush = Rc::new(move |v, failed, cx| {
                        if failed {
                            return v.stack_done(tab, a3.merged.number);
                        }
                        v.stack_sync_step(tab, a3.clone(), kind, d2.clone(), up_to_date, cx);
                    });
                    v.push_stack_then(stack.clone(), after, cx);
                });
            }
            "cancelled" | "editor" => {
                self.stack_done(tab, a.merged.number);
                if let Some(d) = did {
                    let way = if head_in_base {
                        "Rebase stack".to_string()
                    } else {
                        after_merge_label(&AfterMerge { retarget: false, ..a }, kind)
                    };
                    toast::show(format!("{d}; the stack wasn't rebased. Use “{way}” on {top}"), cx);
                }
            }
            "failed" => {
                self.stack_done(tab, a.merged.number);
                // The rebase toasts why (a failed write's toast comes just after this): that stays, with the retarget
                // said under it.
                if let Some(d) = did {
                    cx.defer(move |cx| match toast::current(cx) {
                        Some((message, o)) => {
                            let detail = match &o.detail {
                                Some(was) => format!("{was} {d}."),
                                None => format!("{d}."),
                            };
                            toast::show_with(message, Options { error: true, detail: Some(detail.into()), ..o }, cx);
                        }
                        None => toast::show_error(format!("{d}; the stack wasn't rebased"), cx),
                    });
                }
            }
            // It stopped on a conflict: the commit panel takes over.
            _ => self.stack_done(tab, a.merged.number),
        }
    }

    fn stack_sync_step(
        &mut self,
        tab: u32,
        a: AfterMerge,
        kind: ForgeKind,
        did: Option<String>,
        up_to_date: bool,
        cx: &mut Context<Self>,
    ) {
        let mut branches = vec![a.merged.source_branch.clone()];
        branches.extend(a.branches.iter().cloned());
        let target = a.target.clone();
        let number = a.merged.number;
        self.forge_ask::<StackSync>(
            Request::ForgeSyncStack { repo: core_repo(tab), branches, base: target.clone() },
            cx,
            move |v, answer, cx| {
                v.stack_done(tab, number);
                let line = match answer {
                    Ok(s) if s.failed.is_empty() => None,
                    Ok(s) => Some(
                        s.failed
                            .iter()
                            .map(|f| {
                                format!("Couldn't update the stack table in {}: {}", mr_ref(kind, f.number), f.message)
                            })
                            .collect::<Vec<_>>()
                            .join(" "),
                    ),
                    Err(e) => Some(format!("Couldn't update the stack tables: {e}")),
                };
                let opts =
                    Options { warning: line.is_some(), detail: line.clone().map(Into::into), ..Default::default() };
                if up_to_date && did.is_none() && line.is_none() {
                    return;
                }
                let message = match (&did, up_to_date) {
                    (Some(d), true) => format!("{d}; the stack was already on {target}"),
                    (None, true) => format!("The stack is already on {target}"),
                    (Some(d), false) => format!("{d}, then rebased and pushed the stack"),
                    (None, false) => format!("Rebased the stack onto {target} and pushed it"),
                };
                toast::show_with(message, opts, cx);
                v.forge_written(tab, cx);
            },
        );
    }

    /// The Integrate row while there's something to do, greyed as it's blocked.
    pub(crate) fn stack_after_merge_rows(&self, name: &str, this: &WeakEntity<GitVolt>) -> Vec<MenuRow> {
        let Some(t) = self.tabs.get(self.active) else { return Vec::new() };
        let Some((env, kind)) = stack_env_of(t).zip(t.forge.kind) else { return Vec::new() };
        let Some(a) = after_merge(name, &env) else { return Vec::new() };
        let merged = mr_ref(kind, a.merged.number);
        let point =
            if a.retarget { format!("point {} at {}, ", mr_ref(kind, a.next.number), a.target) } else { String::new() };
        let tooltip = format!(
            "{merged} was merged: {point}rebase {} onto {} without its commits, and push",
            join_names(&a.branches),
            a.target
        );
        let (w, tab, blocked, label) = (this.clone(), t.id, after_merge_blocked(t, &a), after_merge_label(&a, kind));
        vec![
            MenuRow::action("stack.forge.afterMerge", label, "layers", tooltip, move |window, cx| {
                let (a, origin) = (a.clone(), Origin::MenuRow);
                w.update(cx, |v, cx| v.stack_retarget_and_rebase(tab, a, origin, window, cx)).ok();
            })
            .disabled_if(blocked),
        ]
    }

    /// `Create stack MRs…`: hidden without a project, or once every member has an open one on the right target.
    pub(crate) fn stack_create_rows(&self, name: &str, this: &WeakEntity<GitVolt>) -> Vec<MenuRow> {
        let Some(t) = self.tabs.get(self.active) else { return Vec::new() };
        let Some(stack) = t.stack_of(name) else { return Vec::new() };
        let (Some(env), Some(kind), Some(remote)) = (stack_env_of(t), t.forge.kind, t.forge.remote.clone()) else {
            return Vec::new();
        };
        let base = base_branch(&stack.base, &remote);
        let want = |i: usize| if i == 0 { base.clone() } else { stack.branches[i - 1].clone() };
        if stack
            .branches
            .iter()
            .enumerate()
            .all(|(i, b)| (env.mr_of)(b).is_some_and(|m| is_open(&m) && m.target_branch == want(i)))
        {
            return Vec::new();
        }
        let noun = mr_noun(kind);
        let unpushed = stack.branches.iter().any(|n| {
            t.local_branch(n).is_none_or(|b| {
                !b.push_target.as_deref().is_some_and(|p| p.starts_with(&format!("{remote}/")))
                    || !crate::sync::nothing_to_push(&b)
            })
        });
        let why = t
            .in_progress_name()
            .map(|op| format!("Finish or abort the {op} first"))
            .or_else(|| stack.partial.then(|| "Load more history first".to_string()))
            .or_else(|| unpushed.then(|| "Push the stack first".to_string()));
        let w = this.clone();
        vec![
            MenuRow::action(
                "stack.forge.create",
                format!("Create stack {noun}s…"),
                "git-pull-request-create",
                format!("One {noun} per branch, each targeting the branch below it"),
                move |window, cx| {
                    let stack = stack.clone();
                    w.update(cx, |v, cx| v.open_create_stack(stack, window, cx)).ok();
                },
            )
            .disabled_if(why),
        ]
    }

    /// A modal, as the web's; Enter in a title never creates, only the button or Ctrl+Enter (web: `CreateStackDialog`).
    /// With no forge project it opens all the same, saying so.
    fn open_create_stack(&mut self, stack: Stack, window: &mut Window, cx: &mut Context<Self>) {
        const ID: &str = "create-stack";
        let Some(t) = self.tabs.get(self.active) else { return };
        let tab = t.id;
        let kind = t.forge.kind.unwrap_or(ForgeKind::GitLab);
        let remote = t.forge.kind.and(t.forge.remote.clone());
        let noun = mr_noun(kind);
        let state: Rc<RefCell<CreateStackUi>> = Rc::new(RefCell::new(CreateStackUi::default()));
        match remote {
            Some(remote) => self.create_stack_load(tab, &stack, remote, &state, window, cx),
            None => {
                state.borrow_mut().error =
                    Some("This repository has no forge project: add an account in Settings › Accounts".into())
            }
        }
        let (s3, w3, stop_a, stop_b, stop_c) = (
            state.clone(),
            cx.weak_entity(),
            cx.focus_handle().tab_stop(true),
            cx.focus_handle().tab_stop(true),
            cx.focus_handle().tab_stop(true),
        );
        state.borrow_mut().tab = tab;
        state.borrow_mut().kind = Some(kind);
        let submit: crate::ui::Action = {
            let (s, w) = (state.clone(), cx.weak_entity());
            Rc::new(move |window, cx| {
                if create_stack_submit(&s, &w, cx) {
                    modal::close(ID, window, cx);
                }
            })
        };
        let m = modal::Modal::new(ID, move |_window, cx| {
            let s = s3.borrow();
            let plans = &s.plans;
            let title_of = |b: &str, cx: &App| s.titles.get(b).map(|i| i.read(cx).text().to_string()).unwrap_or_default();
            let merged = plans.iter().any(|p| matches!(p, MemberPlan::Merged { .. }));
            let empty = plans.iter().any(|p| matches!(p, MemberPlan::Create { branch, .. } if title_of(branch, cx).trim().is_empty()));
            let label = submit_label(plans, kind);
            let can = label.is_some() && !merged && !empty;
            let intro: String = match &s.view {
                Some(v) if v.mode == StackMode::Native => format!("Each {noun} targets the branch below it. GitLab shows them as a stack."),
                Some(_) => format!("Each {noun} targets the branch below it. GitVolt keeps a Stack table in every description up to date."),
                None if s.error.is_none() => format!("Loading the stack's {noun}s…"),
                None => String::new(),
            };
            let mut list = div().flex().flex_col().gap(px(6.)).my(px(8.));
            for (i, p) in plans.iter().enumerate() {
                let trailing: AnyElement = match p {
                    MemberPlan::Create { branch, .. } => s.titles.get(branch).map_or(div().into_any_element(), |input| crate::ui::anchor(format!("stack-title:{branch}"), div().id(("stack-title", i)).px(px(8.)).py(px(4.)).rounded(px(4.)).border_1().border_color(theme::wip_input_border()).bg(theme::wip_input_bg()).child(input.clone())).into_any_element()),
                    MemberPlan::Ok { mr, .. } => div().text_color(theme::text_secondary()).child(format!("{} is open", mr_ref(kind, mr.number))).into_any_element(),
                    MemberPlan::Retarget { mr, .. } => div().text_color(theme::text_secondary()).child(format!("{}: retarget from {}", mr_ref(kind, mr.number), mr.target_branch)).into_any_element(),
                    MemberPlan::Merged { mr, .. } => div().text_color(theme::red()).child(format!("{} is merged: rebase the stack first", mr_ref(kind, mr.number))).into_any_element(),
                };
                list = list.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(div().flex_none().w(px(20.)).text_right().text_color(theme::text_disabled()).child((i + 1).to_string()))
                        .child(tip(format!("{} → {}", p.branch(), p.target()), div().flex_1().min_w_0().truncate().font_family(crate::app::MONO_FONT).child(format!("{} → {}", p.branch(), p.target()))))
                        .child(div().flex().flex_col().flex_1().min_w_0().child(trailing)),
                );
            }
            let has_create = plans.iter().any(|p| matches!(p, MemberPlan::Create { .. }));
            let (d3, draft) = (s3.clone(), s.draft);
            let (s4, w4) = (s3.clone(), w3.clone());
            div()
                .flex()
                .flex_col()
                .min_h(px(200.))
                .child(modal::title(format!("Create stack {noun}s")))
                .child(div().mt(px(8.)).text_color(theme::text_secondary()).child(intro))
                .child(div().min_h(px(18.)).text_color(theme::red()).children(s.error.clone()))
                .child(list)
                .when(has_create, |d| {
                    d.child(crate::ui::controls::switch("stack-drafts", draft, "Create as drafts", None, false, Some(&stop_c), move |v, _, cx| {
                        d3.borrow_mut().draft = v;
                        cx.refresh_windows();
                    }))
                })
                .child(
                    modal::actions_row()
                        .child(crate::ui::controls::tabbable(crate::ui::controls::button("form-cancel", "Cancel", crate::ui::controls::ButtonKind::Plain, true).on_click(move |_, window, cx| modal::close(ID, window, cx)), &stop_a, move |window, cx| modal::close(ID, window, cx)))
                        .child({
                            let (s5, w5) = (s4.clone(), w4.clone());
                            let run = move |window: &mut Window, cx: &mut App| {
                                if create_stack_submit(&s5, &w5, cx) {
                                    modal::close(ID, window, cx);
                                }
                            };
                            let r2 = run.clone();
                            crate::ui::anchor("stack-submit", crate::ui::controls::tabbable(crate::ui::controls::button("form-ok", label.unwrap_or_else(|| format!("Create stack {noun}s")), crate::ui::controls::ButtonKind::Primary, can).when(can, |d| d.on_click(move |_, window, cx| r2(window, cx))), &stop_b, run))
                        }),
                )
                .into_any_element()
        })
        .width(560.)
        .submit(submit);
        modal::open(m, window, cx);
    }

    /// The dialog's stack, as the forge has it: its plans and a title field per MR/PR to create.
    fn create_stack_load(
        &mut self,
        tab: u32,
        stack: &Stack,
        remote: String,
        state: &Rc<RefCell<CreateStackUi>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (api, rt) = (self.api.clone(), self.rt.clone());
        let req = Request::ForgeStack {
            repo: core_repo(tab),
            branches: stack.branches.clone(),
            base: base_branch(&stack.base, &remote),
            base_ref: stack.base.clone(),
        };
        state.borrow_mut().remote = remote;
        let s2 = state.clone();
        let handle = window.window_handle();
        cx.spawn(async move |_, cx| {
            let answer = crate::forge::ask::<StackView>(api, rt, req).await;
            handle
                .update(cx, |_, window, cx| {
                    match answer {
                        Err(e) => s2.borrow_mut().error = Some(e),
                        Ok(view) => {
                            let plans = member_plans(&view);
                            let mut titles = HashMap::new();
                            for p in &plans {
                                if let MemberPlan::Create { branch, title, .. } = p {
                                    let input = cx.new(TextInput::new);
                                    input.update(cx, |i, cx| i.set_text(title, cx));
                                    titles.insert(branch.clone(), input);
                                }
                            }
                            let first = plans.iter().find_map(|p| {
                                titles.get(p.branch()).map(|i: &Entity<TextInput>| i.read(cx).focus.clone())
                            });
                            let mut keep = Vec::new();
                            for input in titles.values() {
                                keep.push(cx.subscribe(input, |_, e: &InputEvent, cx| {
                                    if let InputEvent::Changed = e {
                                        cx.refresh_windows();
                                    }
                                }));
                            }
                            let mut s = s2.borrow_mut();
                            s.keep = keep;
                            s.titles = titles;
                            s.plans = plans;
                            s.view = Some(view);
                            drop(s);
                            if let Some(f) = first {
                                f.focus(window, cx);
                            }
                        }
                    }
                    cx.refresh_windows();
                })
                .ok();
        })
        .detach();
    }

    #[allow(clippy::too_many_arguments)]
    fn run_create_stack(
        &mut self,
        tab: u32,
        kind: ForgeKind,
        remote: String,
        view: StackView,
        plans: Vec<MemberPlan>,
        titles: HashMap<String, String>,
        draft: bool,
        cx: &mut Context<Self>,
    ) {
        toast::show_with(
            format!("Creating the stack's {}s…", mr_noun(kind)),
            Options { sticky: true, ..Default::default() },
            cx,
        );
        let (api, rt) = (self.api.clone(), self.rt.clone());
        let repo = core_repo(tab);
        cx.spawn(async move |this, cx| {
            let mut r = CreateReport::default();
            for (i, p) in plans.iter().enumerate() {
                let step = match p {
                    MemberPlan::Retarget { mr, target, .. } => crate::forge::ask::<ForgeMr>(
                        api.clone(),
                        rt.clone(),
                        Request::ForgeRetarget { repo, number: mr.number, target: target.clone() },
                    )
                    .await
                    .map(|m| r.retargeted.push(m.number))
                    .map_err(|e| (false, e)),
                    MemberPlan::Create { branch, target, title, description } => {
                        let req = CreateMr {
                            source: SourceRef { project: view.project.clone(), branch: branch.clone() },
                            target_branch: target.clone(),
                            title: titles.get(branch).unwrap_or(title).trim().to_string(),
                            description: description.clone(),
                            draft,
                            reviewers: Vec::new(),
                            assignees: Vec::new(),
                            labels: Vec::new(),
                            squash: None,
                            delete_source_branch: None,
                        };
                        crate::forge::ask::<CreateOutcome>(
                            api.clone(),
                            rt.clone(),
                            Request::ForgeCreateMr { repo, remote: remote.clone(), req },
                        )
                        .await
                        .map(|o| r.created.push(o.mr.number))
                        .map_err(|e| (true, e))
                    }
                    _ => Ok(()),
                };
                if let Err((create, why)) = step {
                    r.failed = Some((p.branch().to_string(), create, why));
                    r.rest = plans[i + 1..]
                        .iter()
                        .filter(|q| matches!(q, MemberPlan::Create { .. } | MemberPlan::Retarget { .. }))
                        .map(|q| q.branch().to_string())
                        .collect();
                    break;
                }
            }
            if view.mode == StackMode::Managed && (!r.created.is_empty() || !r.retargeted.is_empty()) {
                let branches = view.members.iter().map(|m| m.branch.clone()).collect();
                let base = view.members.first().map_or(String::new(), |m| m.target_branch.clone());
                match crate::forge::ask::<StackSync>(api, rt, Request::ForgeSyncStack { repo, branches, base }).await {
                    Ok(s) => r.table = s.failed.iter().map(|f| (f.number, f.message.clone())).collect(),
                    Err(e) => r.table = vec![(0, e)],
                }
            }
            this.update(cx, |v, cx| {
                let (message, detail, error, warning) = create_summary(&r, kind);
                toast::show_with(
                    message,
                    Options { error, warning: warning && !error, detail: detail.map(Into::into), ..Default::default() },
                    cx,
                );
                v.forge_written(tab, cx);
            })
            .ok();
        })
        .detach();
    }
}

#[derive(Default)]
struct CreateStackUi {
    tab: u32,
    kind: Option<ForgeKind>,
    remote: String,
    view: Option<StackView>,
    plans: Vec<MemberPlan>,
    titles: HashMap<String, Entity<TextInput>>,
    draft: bool,
    error: Option<String>,
    busy: bool,
    keep: Vec<Subscription>,
}

/// Starts the create, when it can; a second press does nothing.
fn create_stack_submit(s: &Rc<RefCell<CreateStackUi>>, w: &WeakEntity<GitVolt>, cx: &mut App) -> bool {
    let (tab, kind, remote, view, plans, titles, draft) = {
        let st = s.borrow();
        let Some(view) = st.view.clone() else { return false };
        let Some(kind) = st.kind else { return false };
        let titles: HashMap<String, String> =
            st.titles.iter().map(|(k, i)| (k.clone(), i.read(cx).text().to_string())).collect();
        let merged = st.plans.iter().any(|p| matches!(p, MemberPlan::Merged { .. }));
        let empty = st.plans.iter().any(|p| matches!(p, MemberPlan::Create { branch, .. } if titles.get(branch).is_none_or(|t| t.trim().is_empty())));
        if st.busy || merged || empty || submit_label(&st.plans, kind).is_none() {
            return false;
        }
        (st.tab, kind, st.remote.clone(), view, st.plans.clone(), titles, st.draft)
    };
    s.borrow_mut().busy = true;
    w.update(cx, |v, cx| v.run_create_stack(tab, kind, remote, view, plans, titles, draft, cx)).ok();
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[gpui::test]
    fn with_no_forge_project_the_dialog_opens_and_says_so(cx: &mut TestAppContext) {
        let (window, mut vcx, _rt) = crate::app::tests::with_rows(cx, 0);
        let stack = Stack {
            branches: vec!["a".into(), "b".into()],
            base: "refs/remotes/origin/main".into(),
            left_behind: Vec::new(),
            partial: false,
        };
        window.update(&mut vcx, |v, window, cx| v.open_create_stack(stack, window, cx)).unwrap();
        vcx.run_until_parked();
        assert!(vcx.update(|_, cx| modal::is_open("create-stack", cx)), "its alert says why, not a toast");
        assert_eq!(vcx.update(|_, cx| toast::message(cx)), None);
    }
}
