//! A branch's create, rename, upstream, reset and delete (`ui/src/branches/{create,rename,upstream,reset,delete}.ts`).

use super::{branch_name_error, commits_word};
use crate::app::{GitVolt, Tab};
use crate::model::Chip;
use crate::ui::arm::{self, ArmRequest, Origin};
use crate::ui::menu::{MenuRow, Variant};
use crate::ui::picker::{self, PickAction, PickItem};
use crate::write::{Write, WriteCtx, call};
use gpui::*;
use serde_json::json;
use std::rc::Rc;

impl GitVolt {
    pub(crate) fn create_branch(
        &mut self,
        ctx: WriteCtx,
        sha: String,
        start_ref: Option<String>,
        name: String,
        checkout: bool,
        cx: &mut Context<Self>,
    ) {
        self.send_create(ctx, sha, start_ref, name, checkout, None, cx);
    }

    /// `create_branch`, from the name box whose field is `of`, if any.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn send_create(
        &mut self,
        ctx: WriteCtx,
        sha: String,
        start_ref: Option<String>,
        name: String,
        checkout: bool,
        of: Option<EntityId>,
        cx: &mut Context<Self>,
    ) {
        let repo = ctx.repo;
        let mv = checkout.then(|| self.head_move(&ctx, Some(Some(name.clone())), Some(sha.clone())));
        let worktree = ctx.worktree.clone();
        let full = format!("refs/heads/{name}");
        let w = Write::new(&ctx, move |asked| call("createBranch", json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "name": name, "start": sha, "startRef": start_ref, "checkout": checkout, "expect": { "head": null, "refs": { full.clone(): null } }, "confirmAutostash": asked.autostash }))).in_name_box(of).on_end(move |this, _, cx| {
            if let Some(mv) = mv {
                this.end_move(repo, mv);
            }
            cx.notify();
        });
        self.write(w, cx);
    }

    /// Rename, always `git branch -m`, behind the check that `from` is still at `oid` and the new name is free; `of`: the
    /// name box's field.
    pub(crate) fn send_rename(
        &mut self,
        ctx: WriteCtx,
        from: String,
        to: String,
        oid: String,
        of: Option<EntityId>,
        cx: &mut Context<Self>,
    ) {
        let (repo, worktree) = (ctx.repo, ctx.worktree.clone());
        let (a, b) = (format!("refs/heads/{from}"), format!("refs/heads/{to}"));
        let w = Write::new(&ctx, move |_| {
            call(
                "renameBranch",
                json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "from": from, "to": to, "expect": { "head": null, "refs": { a.clone(): oid, b.clone(): null } } }),
            )
        });
        self.write(w.in_name_box(of), cx);
    }

    /// Set upstream, to a remote branch or none.
    pub(crate) fn set_upstream(
        &mut self,
        ctx: WriteCtx,
        branch: String,
        upstream: Option<(String, String)>,
        cx: &mut Context<Self>,
    ) {
        let (repo, worktree) = (ctx.repo, ctx.worktree.clone());
        let w = Write::new(&ctx, move |_| {
            let up = upstream.as_ref().map(|(r, b)| json!({ "remote": r, "branch": b }));
            call(
                "setUpstream",
                json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "branch": branch, "upstream": up }),
            )
        });
        self.write(w, cx);
    }

    /// Set upstream, and Push's Change upstream: a remote branch, None, or one the next push creates, named in the search
    /// box, in the searchable picker where the menu was.
    pub(crate) fn pick_upstream(&mut self, ctx: WriteCtx, branch: String, cx: &mut Context<Self>) {
        const NONE: &str = "\u{0}none";
        let Some(tab) = self.tabs.iter().find(|t| t.id == ctx.repo) else { return };
        let current = tab.local_branch(&branch).and_then(|b| b.upstream);
        let groups = tab.remote_groups();
        let names = UpstreamNames::of(tab);
        let mut listed: Vec<(PickItem, bool)> = groups
            .iter()
            .flat_map(|(g, b)| {
                let current = current.clone();
                let branch = branch.clone();
                b.iter().map(move |x| {
                    let label = format!("{g}/{}", x.0);
                    (
                        PickItem {
                            id: format!("{g}\u{0}{}", x.0).into(),
                            label: label.clone().into(),
                            icon: Some("git-branch"),
                            current: current.as_deref() == Some(format!("refs/remotes/{g}/{}", x.0).as_str()),
                            tooltip: Some(format!("Track {label}").into()),
                            ..Default::default()
                        },
                        x.0 == branch,
                    )
                })
            })
            .collect();
        listed.sort_by_key(|i| !i.1);
        let mut items = vec![PickItem {
            id: NONE.into(),
            label: "None".into(),
            detail: Some("Track nothing".into()),
            icon: Some("x"),
            checked: None,
            current: current.is_none(),
            tooltip: Some(format!("{branch} tracks no remote branch").into()),
        }];
        items.extend(listed.into_iter().map(|i| i.0));
        let this = cx.weak_entity();
        let placeholder = format!("Upstream of {branch}");
        self.with_window(cx, move |window, cx| {
            let anchor = crate::ui::picker::in_menus_place(cx);
            let typed = {
                let (this, ctx, branch) = (this.clone(), ctx.clone(), branch.clone());
                move |q: &str, _: &App| new_upstream_action(q, &names, &this, &ctx, &branch)
            };
            let on_pick = move |item: &PickItem, _: &mut Window, cx: &mut App| {
                let (ctx, branch) = (ctx.clone(), branch.clone());
                match item.id.as_ref() {
                    NONE => {
                        this.update(cx, |v, cx| v.set_upstream(ctx, branch, None, cx)).ok();
                    }
                    id => {
                        let Some((remote, name)) = id.split_once('\u{0}') else { return };
                        let up = Some((remote.to_string(), name.to_string()));
                        this.update(cx, |v, cx| v.set_upstream(ctx, branch, up, cx)).ok();
                    }
                }
            };
            crate::ui::picker::open(
                crate::ui::picker::PickRequest {
                    key: None,
                    anchor,
                    items,
                    build: None,
                    placeholder: placeholder.into(),
                    toggle: None,
                    on_pick: Rc::new(on_pick),
                    actions: Vec::new(),
                    typed: Some(Rc::new(typed)),
                },
                window,
                cx,
            );
        });
    }

    /// Soft and mixed never confirm; hard asks when there's something to discard (the core decides).
    pub(crate) fn reset_to(&mut self, sha: String, mode: &'static str, origin: Origin, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let (ctx, head) = (tab.write_target(), tab.head_sha());
        let repo = ctx.repo;
        let mv = self.head_move(&ctx, None, Some(sha.clone()));
        let worktree = ctx.worktree.clone();
        let w = Write::new(&ctx, move |asked| call("reset", json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "to": sha, "mode": mode, "expect": { "head": head, "refs": {} }, "discard": asked.discard })))
            .origin(origin)
            .on_end(move |this, _, cx| {
                this.end_move(repo, mv);
                cx.notify();
            });
        self.write(w, cx);
    }

    /// The confirmation and the write. Both asks once; a local-only delete that comes back unmerged asks,
    /// then forces.
    fn delete_branch(
        &mut self,
        ctx: WriteCtx,
        plan: DeletePlan,
        force: bool,
        origin: Origin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let both = plan.local.is_some() && plan.remote.is_some();
        if let (Some(remote), false) = (&plan.remote, force) {
            let name = format!("{}/{}", remote.0, remote.1);
            let body = if both {
                let note = plan.unpushed.map_or(String::new(), |n| {
                    format!(
                        ", and {} has {} that {} on it",
                        plan.branch,
                        commits_word(n),
                        if n == 1 { "isn't" } else { "aren't" }
                    )
                });
                format!("Deleting {name} can't be undone{note}. You can undo deleting the local branch.")
            } else {
                format!("It goes from {}: this can't be undone.", remote.0)
            };
            let arm_label = if both {
                let note = plan.unpushed.map_or(String::new(), |n| format!(" ({} not on {name})", commits_word(n)));
                format!("Click again to delete {} and {name}{note}", plan.branch)
            } else {
                format!("Click again to delete {name} (can't be undone)")
            };
            let mut req = ArmRequest::danger(
                arm_label,
                if both { format!("Delete {} and {name}?", plan.branch) } else { format!("Delete {name}?") },
                "Delete",
            );
            req.body = body.into();
            let this = cx.weak_entity();
            let again = origin.clone();
            arm::request(
                req,
                origin,
                move |a, _, cx| {
                    if a.ok {
                        let (ctx, plan, origin) = (ctx.clone(), plan.clone(), again.clone());
                        this.update(cx, |v, cx| v.send_delete(ctx, plan, both, origin, cx)).ok();
                    }
                },
                window,
                cx,
            );
            return;
        }
        self.send_delete(ctx, plan, force, origin, cx);
    }

    pub(crate) fn send_delete(
        &mut self,
        ctx: WriteCtx,
        plan: DeletePlan,
        force: bool,
        origin: Origin,
        cx: &mut Context<Self>,
    ) {
        let (repo, worktree) = (ctx.repo, ctx.worktree.clone());
        let mut refs = Vec::new();
        if plan.local.is_some() {
            refs.push(format!("refs/heads/{}", plan.branch));
        }
        if let Some(r) = &plan.remote {
            refs.push(format!("refs/remotes/{}/{}", r.0, r.1));
        }
        self.start_pending(repo, &refs, "delete");
        // A local delete may come back unmerged: the row's menu stays open, so that question arms the row.
        let hold = if force { None } else { arm::hold_row(cx) };
        let p = plan.clone();
        let (d_ctx, d_plan, d_origin) = (ctx.clone(), plan, origin.clone());
        let w = Write::new(&ctx, move |_| {
            let remote = p.remote.as_ref().map(|r| json!({ "remote": r.0, "branch": r.1, "lease": r.2 }));
            let expect = match &p.local {
                Some(oid) => json!({ "head": null, "refs": { format!("refs/heads/{}", p.branch): oid } }),
                None => json!({ "head": null, "refs": {} }),
            };
            call("deleteBranch", json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "branch": p.branch, "local": p.local.is_some(), "remote": remote, "force": force, "expect": expect }))
        })
        .origin(origin)
        .on_success(move |this, out, cx| {
            if out["status"] != "unmerged" {
                return;
            }
            let (branch, commits, into) = (out["branch"].as_str().unwrap_or_default(), out["commits"].as_u64().unwrap_or(0), out["into"].as_str().unwrap_or_default());
            let word = commits_word(commits);
            let mut req = ArmRequest::danger(format!("Click again to delete {branch}: {word} not in {into}"), format!("Delete {branch}?"), "Delete");
            req.body = format!("{branch} has {word} that {} in {into}. You can undo this.", if commits == 1 { "isn't" } else { "aren't" }).into();
            let (ctx, plan, origin) = (d_ctx.clone(), d_plan.clone(), d_origin.clone());
            let weak = cx.weak_entity();
            let again = origin.clone();
            this.with_window(cx, move |window, cx| {
                arm::request(
                    req,
                    origin,
                    move |a, _, cx| {
                        if a.ok {
                            let (ctx, plan, origin) = (ctx.clone(), plan.clone(), again.clone());
                            weak.update(cx, |v, cx| v.send_delete(ctx, plan, true, origin, cx)).ok();
                        }
                    },
                    window,
                    cx,
                );
            });
        })
        .on_end(move |this, _, cx| {
            this.end_pending(repo, &refs, "delete");
            this.with_window(cx, move |window, cx| arm::release_row(hold, window, cx));
            cx.notify();
        });
        self.write(w, cx);
    }
}

/// What names a remote branch: the remotes, the one a name without any takes, and the branches there are.
pub(super) struct UpstreamNames {
    pub(super) remotes: Vec<String>,
    pub(super) default: String,
    pub(super) listed: Vec<String>,
}

impl UpstreamNames {
    fn of(tab: &Tab) -> Self {
        let groups = tab.remote_groups();
        Self {
            default: tab.default_remote(),
            listed: groups.iter().flat_map(|(g, b)| b.iter().map(move |x| format!("{g}/{}", x.0))).collect(),
            remotes: groups.into_iter().map(|g| g.0).collect(),
        }
    }

    /// The remote and branch `typed` names, split at the longest remote it starts with (a remote's name may hold `/`),
    /// or why it can't be one the next push creates (`newUpstream`).
    pub(super) fn new_upstream(&self, typed: &str) -> Result<(String, String), String> {
        let v = typed.trim();
        if v.is_empty() {
            return Err("Type its name above".into());
        }
        if self.remotes.is_empty() {
            return Err("This repository has no remote to push to".into());
        }
        let at = |r: &&String| v.strip_prefix(r.as_str()).is_some_and(|rest| rest.starts_with('/'));
        let named = self.remotes.iter().filter(at).max_by_key(|r| r.len());
        let (remote, branch) = match named {
            Some(r) => (r, &v[r.len() + 1..]),
            None => (&self.default, v),
        };
        if branch.is_empty() {
            return Err(format!("Type the branch's name after {remote}/"));
        }
        if let Some(e) = branch_name_error(branch) {
            return Err(e);
        }
        let full = format!("{remote}/{branch}");
        if self.listed.contains(&full) {
            return Err(format!("{full} is in the list"));
        }
        Ok((remote.clone(), branch.to_string()))
    }
}

/// The upstream picker's last row: tracks what's typed. Greyed with why when it can't, said in the row once there's a name.
fn new_upstream_action(
    q: &str,
    names: &UpstreamNames,
    this: &WeakEntity<GitVolt>,
    ctx: &WriteCtx,
    branch: &str,
) -> PickAction {
    let up = names.new_upstream(q);
    let label = match &up {
        Ok((r, b)) => format!("New branch \"{r}/{b}\""),
        Err(_) if q.trim().is_empty() => "A branch the next push creates…".into(),
        Err(why) => why.clone(),
    };
    let tooltip = match &up {
        Ok((r, b)) => format!("{branch} tracks {r}/{b}, which the next push creates"),
        Err(_) => String::new(),
    };
    let disabled = up.as_ref().err().cloned().map(Into::into);
    let (this, ctx, branch) = (this.clone(), ctx.clone(), branch.to_string());
    PickAction {
        id: "new".into(),
        label: label.into(),
        icon: "git-branch",
        tooltip: tooltip.into(),
        run: Rc::new(move |window, cx| {
            picker::close(window, cx);
            let (ctx, branch, up) = (ctx.clone(), branch.clone(), up.clone().ok());
            this.update(cx, |v, cx| v.set_upstream(ctx, branch, up, cx)).ok();
        }),
        disabled,
    }
}

/// What a Delete takes: the local branch's oid, and `(remote, branch, lease)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DeletePlan {
    pub(crate) branch: String,
    pub(crate) local: Option<String>,
    pub(crate) remote: Option<(String, String, String)>,
    pub(crate) unpushed: Option<u64>,
}

/// What a clicked label stands for, from the loaded sidebar.
fn delete_plan(tab: &Tab, chip: &Chip) -> (DeletePlan, Option<String>, Option<String>) {
    let local = chip.local.then(|| tab.local_branch(&chip.name)).flatten();
    let groups = tab.remote_groups();
    let remote_of = |full: &str| {
        groups.iter().find_map(|(g, b)| b.iter().find(|x| x.1 == full).map(|x| (g.clone(), x.0.clone(), x.2.clone())))
    };
    let found = match &local {
        Some(l) => l
            .upstream
            .as_deref()
            .filter(|_| !l.gone)
            .and_then(remote_of)
            .or_else(|| remote_of(&format!("refs/remotes/origin/{}", l.name))),
        None => chip
            .remotes
            .first()
            .and_then(|r| remote_of(&r.1))
            .or_else(|| remote_of(&format!("refs/remotes/origin/{}", chip.name))),
    };
    let unpushed = local
        .as_ref()
        .filter(|l| {
            found
                .as_ref()
                .is_some_and(|f| l.upstream.as_deref() == Some(format!("refs/remotes/{}/{}", f.0, f.1).as_str()))
                && !l.gone
                && l.ahead > 0
        })
        .map(|l| u64::from(l.ahead));
    let n = local.as_ref().map_or(chip.name.to_string(), |l| l.name.clone());
    let local_why = match &local {
        None => Some("No local branch".to_string()),
        Some(l) => match &l.checked_out {
            Some(w) if *w == tab.worktree => Some(format!("Can't delete {n}: it's checked out")),
            Some(w) => {
                let main = tab
                    .graph
                    .as_ref()
                    .and_then(|g| g.worktrees.iter().find(|w| w.is_main))
                    .map_or(String::new(), |w| w.path.clone());
                Some(format!("Can't delete {n}: it's checked out in {}", crate::manage::worktree_shown(&main, w)))
            }
            None => None,
        },
    };
    let remote_why = found.is_none().then(|| "No remote branch".to_string());
    (DeletePlan { branch: n, local: local.map(|l| l.target), remote: found, unpushed }, local_why, remote_why)
}

/// `Delete | Local | Remote | Both |`: the clicked control decides.
pub(crate) fn delete_row(tab: &Tab, chip: &Chip, this: &WeakEntity<GitVolt>) -> Option<MenuRow> {
    // Before the sidebar's read, nothing to say what it stands for; after, one with neither is disabled with why.
    if tab.sidebar.is_null() {
        return None;
    }
    let (plan, local_why, remote_why) = delete_plan(tab, chip);
    let ctx = tab.write_target();
    let go = |local: bool, remote: bool| -> crate::ui::Action {
        let (weak, ctx, plan) = (this.clone(), ctx.clone(), plan.clone());
        Rc::new(move |window: &mut Window, cx: &mut App| {
            let origin = Origin::current(cx);
            let p = DeletePlan {
                local: plan.local.clone().filter(|_| local),
                remote: plan.remote.clone().filter(|_| remote),
                ..plan.clone()
            };
            let ctx = ctx.clone();
            weak.update(cx, |v, cx| v.delete_branch(ctx, p, false, origin, window, cx)).ok();
        })
    };
    let remote_name = plan.remote.as_ref().map_or(String::new(), |r| format!("{}/{}", r.0, r.1));
    let (has_local, has_remote) = (plan.local.is_some(), plan.remote.is_some());
    let can_local = has_local && local_why.is_none();
    let variant = |id: &str, label: &str, tooltip: String, run: crate::ui::Action, off: Option<String>| Variant {
        id: id.to_string().into(),
        label: Some(label.to_string().into()),
        icon: None,
        tooltip: tooltip.into(),
        run,
        disabled: off.map(Into::into),
    };
    let mut variants = Vec::new();
    if has_local {
        variants.push(variant(
            "local",
            "Local",
            format!("Delete the local branch {} (you can undo this)", plan.branch),
            go(true, false),
            local_why.clone(),
        ));
    }
    if has_remote {
        variants.push(variant(
            "remote",
            "Remote",
            format!("Delete {remote_name} from its remote (a push: can't be undone)"),
            go(false, true),
            None,
        ));
    }
    if has_local && has_remote {
        variants.push(variant(
            "both",
            "Both",
            "Delete the remote branch, then the local one".to_string(),
            go(true, true),
            local_why.clone(),
        ));
    }
    let remote_only = !can_local && has_remote;
    let why = if remote_only || can_local { None } else { local_why.or(remote_why) };
    let run = if remote_only { go(false, true) } else { go(true, false) };
    let tooltip = if remote_only {
        format!("Delete {remote_name} from {}", plan.remote.as_ref().map_or("", |r| r.0.as_str()))
    } else {
        format!("Delete the local branch {}", plan.branch)
    };
    Some(
        MenuRow::action("branch.delete", "Delete", "trash-2", tooltip, move |w, cx| run(w, cx))
            .variants(variants, Some(if remote_only { "remote" } else { "local" }))
            .disabled_if(why),
    )
}
