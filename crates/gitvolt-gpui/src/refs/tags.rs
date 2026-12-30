//! Tags (`ui/src/tags/*`): create, delete and push.

use crate::app::GitVolt;
use crate::ui::arm::{self, ArmRequest, Origin};
use crate::ui::toast;
use crate::write::{Write, WriteCtx, call};
use gpui::*;
use serde_json::json;

impl GitVolt {
    /// `message`: an annotated tag's. `of`: the name box's field.
    pub(crate) fn create_tag(
        &mut self,
        ctx: WriteCtx,
        sha: String,
        name: String,
        message: Option<String>,
        of: Option<EntityId>,
        cx: &mut Context<Self>,
    ) {
        let (repo, worktree, n) = (ctx.repo, ctx.worktree.clone(), name.clone());
        let plain = message.is_none();
        let w = Write::new(&ctx, move |_| call("createTag", json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "name": n, "target": sha, "message": message }))).in_name_box(of).on_success(move |_, _, cx| toast::show(if plain { format!("Created tag {name}") } else { format!("Created annotated tag {name}") }, cx));
        self.write(w, cx);
    }

    /// Local goes at once; a remote delete is a push that can't be undone, so it arms first.
    pub(crate) fn delete_tag(
        &mut self,
        tag: String,
        local: bool,
        remote: Option<String>,
        origin: Origin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let ctx = tab.write_target();
        let Some(r) = remote.clone() else { return self.send_delete_tag(ctx, tag, local, None, cx) };
        let arm_label = if local {
            format!("Click again to delete {tag} here and from {r} (the remote delete can't be undone)")
        } else {
            format!("Click again to delete {tag} from {r} (can't be undone)")
        };
        let mut req = ArmRequest::danger(
            arm_label,
            if local { format!("Delete {tag} here and from {r}?") } else { format!("Delete {tag} from {r}?") },
            "Delete",
        );
        req.body = if local {
            format!("Deleting it from {r} can't be undone. You can undo deleting the local tag.")
        } else {
            format!("It goes from {r}: this can't be undone.")
        }
        .into();
        let this = cx.weak_entity();
        arm::request(
            req,
            origin,
            move |a, _, cx| {
                if a.ok {
                    let (ctx, tag, remote) = (ctx.clone(), tag.clone(), remote.clone());
                    this.update(cx, |v, cx| v.send_delete_tag(ctx, tag, local, remote, cx)).ok();
                }
            },
            window,
            cx,
        );
    }

    fn send_delete_tag(
        &mut self,
        ctx: WriteCtx,
        tag: String,
        local: bool,
        remote: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let (repo, worktree) = (ctx.repo, ctx.worktree.clone());
        let done = match (&remote, local) {
            (Some(r), true) => format!("Deleted {tag} here and from {r}"),
            (Some(r), false) => format!("Deleted {tag} from {r}"),
            (None, _) => format!("Deleted tag {tag}"),
        };
        let w = Write::new(&ctx, move |_| call("deleteTag", json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "name": tag, "local": local, "remote": remote }))).on_success(move |_, _, cx| toast::show(done.clone(), cx));
        self.write(w, cx);
    }

    /// Push one tag, or every tag.
    pub(crate) fn push_tags(&mut self, remote: String, tag: Option<String>, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let ctx = tab.write_target();
        let (repo, worktree, r, t) = (ctx.repo, ctx.worktree.clone(), remote.clone(), tag.clone());
        let w = Write::new(&ctx, move |_| {
            call(
                "pushTags",
                json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "remote": r, "tag": t }),
            )
        })
        .on_success(move |this, o, cx| {
            let done = match (o["upToDate"].as_bool() == Some(true), &tag) {
                (true, Some(t)) => format!("{remote} already has {t}"),
                (true, None) => format!("{remote} already has every tag"),
                (false, Some(t)) => format!("Pushed {t} to {remote}"),
                (false, None) => format!("Pushed all tags to {remote}"),
            };
            let problem = format!("{done}; the server reported a problem");
            this.show_server_result(&done, &problem, &o["server"], o["op"].as_u64().unwrap_or(0), Vec::new(), cx);
        });
        self.write(w, cx);
    }
}
