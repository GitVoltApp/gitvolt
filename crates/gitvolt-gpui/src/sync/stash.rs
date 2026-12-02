//! Stash and Pop (`ui/src/stash/*`), and a kept stash's banner.

use crate::app::GitVolt;
use crate::ui::arm::{self, ArmRequest, Origin};
use crate::ui::toast::{self, Options};
use crate::write::{Write, WriteCtx, call};
use gitvolt_core::error::GbError;
use gpui::prelude::*;
use gpui::*;
use serde_json::json;

impl GitVolt {
    /// A full stash: the WIP draft is its message, cleared after a stash that happened.
    pub(crate) fn stash_push(&mut self, ctx: WriteCtx, cx: &mut Context<Self>) {
        let message = self.drafts.get(&ctx.worktree).map_or(String::new(), |d| d.message().trim().to_string());
        let (repo, worktree) = (ctx.repo, ctx.worktree.clone());
        let done_worktree = worktree.clone();
        let w = Write::new(&ctx, move |_| {
            call("stashPush", json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "message": message }))
        })
        .on_success(move |this, out, cx| match out["status"].as_str() {
            Some("nothingToStash") => toast::show("No changes to stash", cx),
            Some("stashed") => this.clear_draft(repo, &done_worktree, cx),
            _ => {}
        });
        self.write(w, cx);
    }

    /// Apply or Pop, by the stash's oid; then the WIP row.
    pub(crate) fn apply_stash(&mut self, ctx: WriteCtx, oid: String, pop: bool, cx: &mut Context<Self>) {
        let (repo, worktree) = (ctx.repo, ctx.worktree.clone());
        let w = Write::new(&ctx, move |asked| call("stashApply", json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "oid": oid, "pop": pop, "withoutIndex": asked.without_index }))).on_success(move |this, out, cx| {
            if out["status"] == "conflicts" {
                let n = out["files"].as_u64().unwrap_or(0);
                toast::show_with(format!("The stash conflicts in {n} {}; resolve them in Conflicted. The stash is kept.", if n == 1 { "file" } else { "files" }), Options { error: true, ..Default::default() }, cx);
            }
            this.reveal_wip(repo, cx);
        });
        self.write(w, cx);
    }

    /// Delete: it arms in place first.
    pub(crate) fn drop_stash(
        &mut self,
        ctx: WriteCtx,
        oid: String,
        name: Option<String>,
        origin: Origin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let arm_label = name.map_or("Click again to delete the stash".to_string(), |n| {
            format!("Click again to delete the stash \"{n}\"")
        });
        let mut req = ArmRequest::danger(arm_label, "Delete the stash?", "Delete");
        req.body = "You can undo this.".into();
        let this = cx.weak_entity();
        arm::request(
            req,
            origin,
            move |a, _, cx| {
                if a.ok {
                    let (repo, worktree, oid, ctx) = (ctx.repo, ctx.worktree.clone(), oid.clone(), ctx.clone());
                    this.update(cx, |v, cx| {
                        v.write(
                            Write::new(&ctx, move |_| {
                                call(
                                    "stashDrop",
                                    json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "oid": oid }),
                                )
                            }),
                            cx,
                        )
                    })
                    .ok();
                }
            },
            window,
            cx,
        );
    }

    /// What came back: the WIP row, once the graph that has it arrives.
    pub(crate) fn reveal_wip(&mut self, repo: u32, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo) {
            tab.reveal_wip = true;
        }
        self.reload(repo, cx);
    }

    /// The draft's gone: both its boxes empty.
    fn clear_draft(&mut self, repo: u32, worktree: &str, cx: &mut Context<Self>) {
        self.drafts.remove(worktree);
        self.drafts_dirty += 1;
        self.flush_drafts();
        if let Some(row) = self.tabs.iter().find(|t| t.id == repo).and_then(|t| t.row_drafts.get(worktree).cloned()) {
            row.update(cx, |i, cx| i.set_text("", cx));
        }
        self.show_draft(repo, cx);
    }

    /// A kept stash's Apply or Restore, from a banner.
    pub(crate) fn apply_kept_stash(&mut self, ctx: WriteCtx, entry: u64, cx: &mut Context<Self>) {
        let (repo, worktree) = (ctx.repo, ctx.worktree.clone());
        let w = Write::new(&ctx, move |asked| call("applyKeptStash", json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "entry": entry, "withoutIndex": asked.without_index, "confirmAutostash": asked.autostash }))).on_success(move |this, _, cx| this.reveal_wip(repo, cx));
        self.write(w, cx);
    }

    /// Dismisses a banner, the stash kept or dropped.
    pub(crate) fn dismiss_banner(&mut self, ctx: WriteCtx, entry: u64, drop_stash: bool, cx: &mut Context<Self>) {
        let body = call(
            "dismissBanner",
            json!({ "repo": crate::app::core_repo(ctx.repo), "worktree": ctx.worktree, "entry": entry, "dropStash": drop_stash }),
        );
        if cfg!(test) {
            self.sent.borrow_mut().push(body);
            return;
        }
        let api = self.api.clone();
        let done = self.rt.spawn(async move { api.dispatch(crate::write::request_of(body)?).await });
        cx.spawn(async move |this, cx| {
            let answer = done.await.unwrap_or_else(|e| Err(GbError::other(e.to_string())));
            this.update(cx, |this, cx| {
                match answer {
                    Ok(state) => {
                        if let Ok(state) = serde_json::from_value(state) {
                            this.ops.journals.insert((crate::app::core_repo(ctx.repo), ctx.worktree.clone()), state);
                        }
                    }
                    Err(e) => this.toast_error(&e, Some(ctx.repo), None, None, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}
