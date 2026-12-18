//! Checkout (`ui/src/branches/checkout.ts`): a branch, a chip, a remote branch as a local one, and a
//! file at a commit; the worktree and diverged offers.

use crate::app::GitVolt;
use crate::model::Chip;
use crate::ui::arm::{self, ArmRequest, Origin};
use crate::ui::toast::{self, Options};
use crate::write::{Write, WriteCtx, call};
use gitvolt_core::error::{ErrorDetail, GbError};
use gpui::*;
use serde_json::{Value, json};
use std::rc::{Rc, Weak};

/// Where checking out a remote branch leaves HEAD: a local branch of its name already there is where it lands,
/// fast-forwarded to `remote` (the remote branch's tip) only when it tracks it and is just behind (`headMoveOf`).
pub(super) fn remote_checkout_sha(
    local: Option<&crate::sync::LocalBranch>,
    remote_ref: &str,
    remote: Option<String>,
) -> Option<String> {
    match local {
        Some(l) if !(l.upstream.as_deref() == Some(remote_ref) && l.ahead == 0 && l.behind > 0) => {
            Some(l.target.clone())
        }
        _ => remote,
    }
}

/// What a tab showed when a checkout started: its graph, if any, and its sidebar.
type Shown = (Option<Weak<crate::model::GraphView>>, Weak<Value>);

impl GitVolt {
    /// One checkout; the core resolves the case when it runs. Diverged asks Reset or Cancel. `then`: HEAD
    /// landed.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn checkout(
        &mut self,
        ctx: WriteCtx,
        target: Value,
        expect: Value,
        on_diverged: Option<&'static str>,
        origin: Origin,
        then: Option<crate::write::After>,
        cx: &mut Context<Self>,
    ) {
        let (ctx, expect) = self.in_its_worktree(ctx, &target, expect, cx);
        let repo = ctx.repo;
        let ref_of = match target["kind"].as_str() {
            Some("branch") => Some(format!("refs/heads/{}", target["name"].as_str().unwrap_or_default())),
            Some("remote") => Some(format!(
                "refs/remotes/{}/{}",
                target["remote"].as_str().unwrap_or_default(),
                target["branch"].as_str().unwrap_or_default()
            )),
            _ => None,
        };
        let refs: Vec<String> = ref_of.clone().into_iter().collect();
        self.start_pending(repo, &refs, "checkout");
        let branch = match target["kind"].as_str() {
            Some("detached") => Some(None),
            Some("branch") => Some(target["name"].as_str().map(str::to_string)),
            _ => Some(target["local"].as_str().or(target["branch"].as_str()).map(str::to_string)),
        };
        let sha = ref_of
            .as_ref()
            .and_then(|r| expect["refs"][r].as_str().map(str::to_string))
            .or_else(|| target["oid"].as_str().map(str::to_string));
        let sha = match (target["kind"].as_str(), branch.clone().flatten()) {
            (Some("remote"), Some(name)) => {
                let local = self.tabs.iter().find(|t| t.id == repo).and_then(|t| t.local_branch(&name));
                remote_checkout_sha(local.as_ref(), ref_of.as_deref().unwrap_or_default(), sha)
            }
            _ => sha,
        };
        let mv = self.head_move(&ctx, branch, sha);
        // The spinner hands straight over to the new HEAD: on success it stays until the graph and the sidebar that
        // show it have arrived (or 3 s), so there's no moment with neither.
        let before = self
            .tabs
            .iter()
            .find(|t| t.id == repo)
            .map(|t| (t.graph.as_ref().map(Rc::downgrade), Rc::downgrade(&t.sidebar)));
        let diverged = Rc::new(std::cell::Cell::new(false));
        let (worktree, t, e) = (ctx.worktree.clone(), target.clone(), expect.clone());
        let (d_ctx, d_target, d_expect, d_origin, d_then) = (ctx.clone(), target, expect, origin.clone(), then.clone());
        let w = Write::new(&ctx, move |asked| call("checkout", json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "target": t, "onDiverged": on_diverged, "expect": e, "confirmAutostash": asked.autostash })))
            .origin(origin)
            .handle(move |this, err, cx| this.offer_worktree(repo, err, cx))
            .on_success({
                let diverged = diverged.clone();
                move |this, out, cx| {
                    diverged.set(out["status"] == "diverged");
                    if out["status"] == "diverged" {
                        let (ctx, target, expect, origin, then) = (d_ctx.clone(), d_target.clone(), d_expect.clone(), d_origin.clone(), d_then.clone());
                        this.ask_diverged(ctx, target, expect, out, origin, then, cx);
                    } else if let Some(then) = &d_then {
                        then(this, cx);
                    }
                }
            })
            .on_end(move |this, ok, cx| {
                let refs = refs.clone();
                let end: crate::write::After = Rc::new(move |this, cx| {
                    this.end_move(repo, mv);
                    this.end_pending(repo, &refs, "checkout");
                    cx.notify();
                });
                match before.clone().filter(|_| ok && !diverged.get()) {
                    Some(before) => this.after_refresh(repo, before, end, cx),
                    None => end(this, cx),
                }
            });
        self.write(w, cx);
    }

    /// `then`, once, when tab `repo`'s graph and sidebar are both newer than `before` (the read a write brings), or
    /// after 3 s (`refreshedSince`). With no graph shown yet, at once: there's nothing to hand over to.
    fn after_refresh(&mut self, repo: u32, before: Shown, then: crate::write::After, cx: &mut Context<Self>) {
        let done = Rc::new(std::cell::Cell::new(false));
        let once: crate::write::After = Rc::new(move |this, cx| {
            if !done.replace(true) {
                then(this, cx);
            }
        });
        let timer = cx.background_executor().timer(std::time::Duration::from_millis(3000));
        let late = once.clone();
        cx.spawn(async move |this, cx| {
            timer.await;
            this.update(cx, |this, cx| late(this, cx)).ok();
        })
        .detach();
        self.when_refreshed(repo, before, once, cx);
    }

    fn when_refreshed(&mut self, repo: u32, before: Shown, then: crate::write::After, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.iter_mut().find(|t| t.id == repo) else { return then(self, cx) };
        let newer = |t: &crate::app::Tab| {
            !Weak::ptr_eq(&Rc::downgrade(&t.sidebar), &before.1)
                && t.graph
                    .as_ref()
                    .is_none_or(|g| before.0.as_ref().is_none_or(|b| !Weak::ptr_eq(&Rc::downgrade(g), b)))
        };
        if before.0.is_none() || newer(t) {
            return then(self, cx);
        }
        t.after_reload.push(Box::new(move |this, cx| this.when_refreshed(repo, before, then, cx)));
    }

    /// A remote branch whose local branch another worktree has checked out: that worktree becomes the tab's, and the
    /// checkout runs there (a fast-forward when the branch is behind, Diverged's question when it has diverged) instead
    /// of being refused. The HEAD it expects is that worktree's (`intoItsWorktree`).
    fn in_its_worktree(
        &mut self,
        mut ctx: WriteCtx,
        target: &Value,
        mut expect: Value,
        cx: &mut Context<Self>,
    ) -> (WriteCtx, Value) {
        if target["kind"] != "remote" {
            return (ctx, expect);
        }
        let name = format!("refs/heads/{}", target["local"].as_str().or(target["branch"].as_str()).unwrap_or_default());
        let found = self.tabs.iter().find(|t| t.id == ctx.repo).and_then(|t| t.graph.as_ref()).and_then(|g| {
            g.worktrees
                .iter()
                .find(|w| w.branch.as_deref() == Some(name.as_str()))
                .map(|w| (w.path.clone(), w.head.clone()))
        });
        let Some((path, head)) = found.filter(|(p, _)| *p != ctx.worktree) else { return (ctx, expect) };
        self.switch_worktree(path.clone(), cx);
        ctx.worktree = path;
        expect["head"] = json!(head);
        (ctx, expect)
    }

    /// "feature/x is checked out in ../shop-feature-x": [Switch to it] [Open in a new tab] (`offerWorktree`). For the
    /// write's tab `repo`, wherever the user is by then.
    fn offer_worktree(&mut self, repo: u32, err: &GbError, cx: &mut Context<Self>) -> bool {
        let Some(ErrorDetail::CheckedOutElsewhere { branch, .. }) = &err.detail else { return false };
        let path = self.tabs.iter().find(|t| t.id == repo).and_then(|t| t.graph.as_ref()).and_then(|g| {
            g.worktrees
                .iter()
                .find(|w| w.branch.as_deref() == Some(format!("refs/heads/{branch}").as_str()))
                .map(|w| w.path.clone())
        });
        let Some(path) = path else { return false };
        let link = |label: &'static str, this: WeakEntity<GitVolt>, path: String| toast::ToastAction {
            label: label.into(),
            run: Rc::new(move |_, cx| {
                let path = path.clone();
                this.update(cx, |v, cx| {
                    if label == "Switch to it" {
                        let Some(i) = v.tabs.iter().position(|t| t.id == repo) else { return };
                        v.set_active_tab(i, cx);
                        v.switch_worktree(path, cx)
                    } else {
                        v.open_worktree_tab(repo, path, cx)
                    }
                })
                .ok();
            }),
        };
        let this = cx.weak_entity();
        toast::show_with(
            err.message.clone(),
            Options {
                error: true,
                actions: vec![link("Switch to it", this.clone(), path.clone()), link("Open in a new tab", this, path)],
                ..Default::default()
            },
            cx,
        );
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn ask_diverged(
        &mut self,
        ctx: WriteCtx,
        target: Value,
        expect: Value,
        out: &Value,
        origin: Origin,
        then: Option<crate::write::After>,
        cx: &mut Context<Self>,
    ) {
        let (local, remote, ahead, behind) = (
            out["local"].as_str().unwrap_or_default().to_string(),
            out["remote"].as_str().unwrap_or_default().to_string(),
            out["ahead"].as_u64().unwrap_or(0),
            out["behind"].as_u64().unwrap_or(0),
        );
        let body = format!("{local} and {remote} have diverged ({ahead} ahead, {behind} behind).");
        let arm_label = if ahead > 0 {
            format!("Click again to reset (drops {ahead} local {})", if ahead == 1 { "commit" } else { "commits" })
        } else {
            "Click again to reset".to_string()
        };
        let mut req = ArmRequest::danger(arm_label, "Branches have diverged", "Reset to remote");
        req.body = body.clone().into();
        req.caption = Some(body.into());
        let refs = json!({ format!("refs/heads/{local}"): out["localOid"], format!("refs/remotes/{remote}"): out["remoteOid"] });
        let head = expect["head"].clone();
        let this = cx.weak_entity();
        let again = origin.clone();
        self.with_window(cx, move |window, cx| {
            arm::request(
                req,
                origin,
                move |a, _, cx| {
                    if a.ok {
                        let (ctx, target, refs, head, origin, then) =
                            (ctx.clone(), target.clone(), refs.clone(), head.clone(), again.clone(), then.clone());
                        this.update(cx, |v, cx| {
                            v.checkout(
                                ctx,
                                target,
                                json!({ "head": head, "refs": refs }),
                                Some("reset"),
                                origin,
                                then,
                                cx,
                            )
                        })
                        .ok();
                    }
                },
                window,
                cx,
            );
        });
    }

    /// A chip's double-click: its local branch, else its remote one. Tags aren't branches. Another worktree's detached
    /// HEAD, or a branch checked out in another worktree, makes that worktree the tab's (`worktrees/feature.ts`,
    /// `checkoutLabel`).
    pub(crate) fn checkout_chip(&mut self, sha: &str, chip: &Chip, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let elsewhere = crate::table::detached_worktree(chip).or(chip.worktree.as_ref().filter(|_| chip.local));
        if let Some(path) = elsewhere {
            if *path != tab.worktree {
                self.switch_worktree(path.to_string(), cx);
            }
            return;
        }
        if chip.tag || (!chip.local && chip.remotes.is_empty()) {
            return;
        }
        let ctx = tab.write_target();
        let head = tab.head_sha();
        if chip.local {
            if tab.head_branch().as_deref() == Some(chip.name.as_ref()) {
                return;
            }
            let full = format!("refs/heads/{}", chip.name);
            self.checkout(
                ctx,
                json!({ "kind": "branch", "name": chip.name.as_ref() }),
                json!({ "head": head, "refs": { full: sha } }),
                None,
                Origin::None,
                None,
                cx,
            );
        } else {
            let r = chip.remotes.iter().find(|x| x.0 == "origin").or(chip.remotes.first());
            let Some((remote, full)) = r else { return };
            let branch = full.trim_start_matches(&format!("refs/remotes/{remote}/")).to_string();
            self.checkout(
                ctx,
                json!({ "kind": "remote", "remote": remote, "branch": branch }),
                json!({ "head": head, "refs": { full.clone(): sha } }),
                None,
                Origin::None,
                None,
                cx,
            );
        }
    }

    /// The branch picker and the sidebar: a local branch by name.
    pub(crate) fn checkout_local(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let Some(b) = tab.local_branch(name) else { return };
        if tab.head_branch().as_deref() == Some(name) {
            return;
        }
        let (ctx, head) = (tab.write_target(), tab.head_sha());
        self.checkout(
            ctx,
            json!({ "kind": "branch", "name": name }),
            json!({ "head": head, "refs": { b.full_name.clone(): b.target } }),
            None,
            Origin::None,
            None,
            cx,
        );
    }

    /// A remote branch: tracking it locally.
    pub(crate) fn checkout_remote(&mut self, remote: &str, branch: &str, target: &str, cx: &mut Context<Self>) {
        self.checkout_remote_as(remote, branch, target, None, cx);
    }

    /// The same, under another local name (a branch of its name tracks something else).
    pub(crate) fn checkout_remote_as(
        &mut self,
        remote: &str,
        branch: &str,
        target: &str,
        local: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let (ctx, head) = (tab.write_target(), tab.head_sha());
        let full = format!("refs/remotes/{remote}/{branch}");
        let mut target_json = json!({ "kind": "remote", "remote": remote, "branch": branch });
        if let Some(local) = local {
            target_json["local"] = json!(local);
        }
        self.checkout(
            ctx,
            target_json,
            json!({ "head": head, "refs": { full: target } }),
            None,
            Origin::None,
            None,
            cx,
        );
    }

    /// Restore a file from a commit: it asks over the file's own changes (the core decides).
    /// `absent`: the commit hasn't the file, so it's deleted (web: `restoreFile`).
    pub(crate) fn restore_file(
        &mut self,
        sha: String,
        path: String,
        absent: bool,
        origin: Origin,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let ctx = tab.write_target();
        let (repo, worktree) = (ctx.repo, ctx.worktree.clone());
        let done = if absent {
            format!("Deleted {path}")
        } else {
            format!("Restored {path} from {}", sha.chars().take(crate::model::SHORT_SHA).collect::<String>())
        };
        let w = Write::new(&ctx, move |asked| call("restoreFile", json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "sha": sha, "path": path, "confirm": asked.discard })))
            .origin(origin)
            .on_success(move |_, _, cx| crate::ui::toast::show(done.clone(), cx));
        self.write(w, cx);
    }
}
