//! Push (`ui/src/sync/*`): to the branch's target, its rejection, force with lease, and picking an upstream.

use super::branches::LocalBranch;
use super::commits_word;
use super::labels::{force_arm, force_text};
use super::view::push_panel;
use crate::app::{GitVolt, Tab};
use crate::ui::arm::{self, ArmRequest, Origin};
use crate::ui::popover::{self, Choice, ChoiceRequest};
use crate::ui::toast::{self, Options};
use crate::write::{Write, WriteCtx, call};
use gitvolt_core::error::{ErrorDetail, GbErrorKind};
use gpui::prelude::*;
use gpui::*;
use serde_json::json;

impl GitVolt {
    /// Push: to the branch's target; with none, asks where.
    pub(crate) fn push_branch(&mut self, ctx: WriteCtx, b: LocalBranch, origin: Origin, cx: &mut Context<Self>) {
        if b.push_target.is_none() {
            return self.open_push_upstream(ctx, b, origin, cx);
        }
        self.send_push(ctx, b, PushOpts::default(), origin, cx);
    }

    fn lease_of(&self, repo: u32, target: Option<&str>) -> Option<String> {
        let tab = self.tabs.iter().find(|t| t.id == repo)?;
        let target = target?;
        tab.remote_groups()
            .into_iter()
            .find_map(|(g, branches)| branches.into_iter().find(|b| format!("{g}/{}", b.0) == target).map(|b| b.2))
    }

    pub(crate) fn send_push(
        &mut self,
        ctx: WriteCtx,
        b: LocalBranch,
        opts: PushOpts,
        origin: Origin,
        cx: &mut Context<Self>,
    ) {
        let repo = ctx.repo;
        let key = format!("push|{}", b.full_name);
        if !self.run_once(repo, key.clone()) {
            return;
        }
        let refs = vec![b.full_name.clone()];
        self.start_pending(repo, &refs, "push");
        let (worktree, send_b, send_opts) = (ctx.worktree.clone(), b.clone(), opts.clone());
        let (created_b, created) = (b.clone(), b.push_target.is_none() || b.push_behind.is_none());
        let (rejected_b, rejected_ctx, rejected_opts, rejected_origin) =
            (b.clone(), ctx.clone(), opts.clone(), origin.clone());
        let w = Write::new(&ctx, move |_| {
            let mut params = json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "branch": send_b.name, "expect": { "head": null, "refs": { send_b.full_name.clone(): send_b.target } } });
            if let Some((remote, branch)) = &send_opts.target {
                params["target"] = json!({ "remote": remote, "branch": branch });
            }
            if let Some(track) = send_opts.set_upstream {
                params["setUpstream"] = json!(track);
            }
            if let Some(oid) = &send_opts.lease {
                params["lease"] = json!({ "oid": oid });
            }
            call("push", params)
        })
        .origin(origin)
        .on_success(move |this, o, cx| {
            let dst = format!("{}/{}", o["remote"].as_str().unwrap_or_default(), o["dst"].as_str().unwrap_or_default());
            let branch = o["branch"].as_str().unwrap_or_default();
            let done = match o["forced"].as_str() {
                Some(kind) => format!("Force pushed {branch} with lease ({} locally)", if kind == "rebase" { "rebased" } else { "amended" }),
                None => format!("Pushed {branch} to {dst}"),
            };
            let shown = if o["upToDate"].as_bool() == Some(true) { format!("{dst} is up to date") } else { done.clone() };
            let problem = format!("{done}; the server reported a problem");
            let extra = this.push_create_link(&created_b, created, o["remote"].as_str().unwrap_or_default(), o["upToDate"].as_bool() == Some(true), cx);
            this.show_server_result(&shown, &problem, &o["server"], o["op"].as_u64().unwrap_or(0), extra, cx);
            if o["upToDate"].as_bool() != Some(true) {
                this.forge_branch_pushed(repo, cx);
            }
        })
        .handle(move |this, err, cx| {
            if err.kind != GbErrorKind::NonFastForward {
                return false;
            }
            let unfetched = err.detail == Some(ErrorDetail::Unfetched);
            this.push_rejected(rejected_ctx.clone(), rejected_b.clone(), err.command_id, unfetched, rejected_opts.clone(), rejected_origin.clone(), cx);
            true
        })
        .on_end(move |this, _, cx| {
            this.end_once(repo, &key);
            this.end_pending(repo, &refs, "push");
            cx.notify();
        });
        self.write(w, cx);
    }

    /// A rejected push is a real choice: Pull them in first, or overwrite them. `unfetched`: the
    /// remote has commits the last fetch didn't bring, so Fetch instead of Force push.
    #[allow(clippy::too_many_arguments)]
    fn push_rejected(
        &mut self,
        ctx: WriteCtx,
        b: LocalBranch,
        command: Option<u64>,
        unfetched: bool,
        sent: PushOpts,
        origin: Origin,
        cx: &mut Context<Self>,
    ) {
        let now = self
            .tabs
            .iter()
            .find(|t| t.id == ctx.repo)
            .and_then(|t| t.local_branch(&b.name))
            .unwrap_or_else(|| b.clone());
        let theirs = sent.target.as_ref().map(|(r, n)| format!("{r}/{n}")).or_else(|| now.push_target.clone());
        let behind = if theirs == now.push_target { now.push_behind } else { None };
        let lease = self.lease_of(ctx.repo, theirs.as_deref());
        let remote = sent.target.as_ref().map(|t| t.0.clone()).or_else(|| self.remote_of(ctx.repo, theirs.as_deref()));
        let req = rejection_request(&b.name, theirs.as_deref(), behind, unfetched);
        // Force push sends the branch as read here, with the lease the question showed: not the tip from before it.
        let b = now;
        let this = cx.weak_entity();
        let at = self.origin_rect(&origin, cx);
        self.with_window(cx, move |window, cx| {
            popover::ask_choice(
                req,
                at,
                move |pick, window, cx| {
                    let (ctx, b, sent, origin, lease, remote) =
                        (ctx.clone(), b.clone(), sent.clone(), origin.clone(), lease.clone(), remote.clone());
                    this.update(cx, |v, cx| match pick.as_deref() {
                        Some("pull") => {
                            let head = v.tabs.iter().find(|t| t.id == ctx.repo).and_then(Tab::head_branch);
                            let branch = (head.as_deref() != Some(b.name.as_str())).then(|| b.name.clone());
                            v.pull(ctx, "ffOnly", branch, origin, cx);
                        }
                        Some("force") => v.send_push(ctx, b, PushOpts { lease: Some(lease), ..sent }, origin, cx),
                        Some("fetch") => v.run_fetch(ctx.repo, false, remote, cx),
                        Some("details") => v.open_debug(command, window, cx),
                        _ => {}
                    })
                    .ok();
                },
                window,
                cx,
            );
        });
    }

    /// The remote of `target` (`origin/main`), by the tab's remotes (a remote's name may hold a `/`).
    fn remote_of(&self, repo: u32, target: Option<&str>) -> Option<String> {
        let (tab, target) = (self.tabs.iter().find(|t| t.id == repo)?, target?);
        tab.remote_groups().into_iter().map(|g| g.0).find(|g| target.starts_with(&format!("{g}/")))
    }

    /// Push the checked-out branch.
    pub(crate) fn push_head(&mut self, origin: Origin, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let (ctx, b) = (tab.write_target(), tab.head_branch().and_then(|h| tab.local_branch(&h)));
        if let Some(b) = b {
            self.push_branch(ctx, b, origin, cx);
        }
    }

    /// Force push with a lease on the remote-tracking oid shown now, once armed.
    pub(super) fn force_push(
        &mut self,
        ctx: WriteCtx,
        b: LocalBranch,
        origin: Origin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = b.push_target.clone() else { return };
        let lease = self.lease_of(ctx.repo, Some(&target));
        let mut req = ArmRequest::danger(
            force_arm(&target, b.push_behind),
            format!("Force push {} to {target}?", b.name),
            "Force push",
        );
        req.body = force_text(&b).into();
        let this = cx.weak_entity();
        let sent_origin = origin.clone();
        arm::request(
            req,
            origin,
            move |a, _, cx| {
                if a.ok {
                    let (ctx, b, lease, origin) = (ctx.clone(), b.clone(), lease.clone(), sent_origin.clone());
                    this.update(cx, |v, cx| {
                        v.send_push(ctx, b, PushOpts { lease: Some(lease), ..Default::default() }, origin, cx)
                    })
                    .ok();
                }
            },
            window,
            cx,
        );
    }

    /// "Push main to [origin ▾] / [main]", ☑ Track it.
    pub(crate) fn open_push_upstream(&mut self, ctx: WriteCtx, b: LocalBranch, origin: Origin, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter().find(|t| t.id == ctx.repo) else { return };
        let mut remotes: Vec<String> = tab.remote_groups().into_iter().map(|g| g.0).collect();
        if remotes.is_empty() {
            toast::show_with(
                format!("{} has no upstream and this repository has no remote", b.name),
                Options { error: true, ..Default::default() },
                cx,
            );
            return;
        }
        remotes.sort_by_key(|r| r != "origin");
        let this = cx.weak_entity();
        // Dropped from where the push started: the button, or where the menu's row was.
        let anchor = match &origin {
            Origin::Control { key, .. } => crate::ui::Ui::get(cx).anchor(key),
            _ => {
                let at = crate::ui::menu::last_origin(cx);
                Some(Bounds::new(at, size(px(0.), px(0.))))
            }
        };
        self.with_window(cx, move |window, cx| push_panel(ctx, b, remotes, anchor, this, window, cx));
    }
}

/// The rejected push's question. Its Force push arms in place: that second click is the one
/// confirmation. `unfetched`: the remote has commits the last fetch didn't bring; a force would be
/// refused (its lease is what was fetched) or replace commits nobody looked at, so it offers Fetch
/// (then Push asks with the real count) and Pull, never the force question again.
pub(super) fn rejection_request(
    branch: &str,
    theirs: Option<&str>,
    behind: Option<u32>,
    unfetched: bool,
) -> ChoiceRequest {
    let target = theirs.unwrap_or(branch);
    let pull = Choice { id: "pull".into(), label: "Pull".into(), primary: true, ..Default::default() };
    let details = Choice { id: "details".into(), label: "Details".into(), quiet: true, ..Default::default() };
    if unfetched {
        return ChoiceRequest {
            title: format!("{target} has commits you haven't fetched").into(),
            body: Some("Someone pushed since your last fetch. Fetch to see them, or pull them in.".into()),
            note: None,
            choices: vec![pull, Choice { id: "fetch".into(), label: "Fetch".into(), ..Default::default() }, details],
        };
    }
    let mut choices = vec![pull];
    if let Some(t) = theirs {
        choices.push(Choice {
            id: "force".into(),
            label: "Force push".into(),
            danger: true,
            arm: Some(force_arm(t, behind).into()),
            ..Default::default()
        });
    }
    choices.push(details);
    let n = behind.unwrap_or(0);
    ChoiceRequest {
        title: format!(
            "{target} has {} {branch} doesn't have",
            if n > 0 { commits_word(u64::from(n)) } else { "commits".into() }
        )
        .into(),
        body: Some("Pull them in first, or overwrite them.".into()),
        note: None,
        choices,
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PushOpts {
    pub(super) target: Option<(String, String)>,
    pub(super) set_upstream: Option<bool>,
    /// A force push's lease: the oid shown (`Some(None)`: it must not exist).
    pub(super) lease: Option<Option<String>>,
}
