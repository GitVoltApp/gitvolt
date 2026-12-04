//! Committing (`ui/src/commit/*`): the submit, Ctrl+Enter, and amending the last commit.

use super::commit::{Draft, StopBox, commit_view_of};
use crate::app::GitVolt;
use crate::ui::arm::Origin as ArmOrigin;
use crate::write::{Write, call};
use gitvolt_core::api::Request;
use gpui::prelude::*;
use serde_json::json;

impl GitVolt {
    /// Commit, from its button, Ctrl+Enter or the box's fields.
    pub(crate) fn submit_commit(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let Some(ctx) = tab.wip_ctx() else { return };
        let view = commit_view_of(tab, cx);
        if view.reason.is_some() || tab.wip.committing || self.integrating(ctx.repo) {
            return;
        }
        let state = tab.box_state();
        if let Some(op) = &state.box_op {
            let message = tab.wip.stop.as_ref().and_then(StopBox::edited_message);
            return self.operation_control(op.kind, "continue", message, ArmOrigin::None, cx);
        }
        let (edit_staged, at_stop) = (state.edit_staged, state.edit_moved || state.edit_staged);
        let d = Draft {
            summary: tab.wip.summary.read(cx).text().to_string(),
            description: tab.wip.description.read(cx).text().to_string(),
        };
        let amend = tab.wip.amend.is_some();
        let head = tab.wip_head(&ctx.worktree);
        let stage_all = view.stage_all;
        let (repo, worktree) = (ctx.repo, ctx.worktree.clone());
        let Some(tab) = self.wip_tab_mut(repo) else { return };
        tab.wip.committing = true;
        tab.wip.committing_since = Some(std::time::Instant::now());
        self.remind_still_working(cx);
        let Some(tab) = self.wip_tab_mut(repo) else { return };
        tab.wip.summary.update(cx, |i, cx| i.set_disabled(true, cx));
        tab.wip.description.update(cx, |i, cx| i.set_disabled(true, cx));
        let done_worktree = worktree.clone();
        let w = Write::new(&ctx, move |_| call("commit", json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "summary": d.summary, "description": d.description, "amend": amend, "stageAll": stage_all, "expect": { "head": head, "refs": {} } })))
            .on_success(move |this, out, cx| {
                let oid = out["oid"].as_str().unwrap_or_default().to_string();
                if amend {
                    if let Some(tab) = this.wip_tab_mut(repo) {
                        tab.wip.amend = None;
                    }
                } else if edit_staged {
                    // A piece committed at the stop: the box empties for the next one.
                    if let Some(stop) = this.wip_tab_mut(repo).and_then(|t| t.wip.stop.as_mut()) {
                        stop.text = Draft::default();
                    }
                } else {
                    this.drafts.remove(&done_worktree);
                    this.touch_drafts(cx);
                    this.flush_drafts();
                    if let Some(row) = this.wip_tab_mut(repo).and_then(|t| t.row_drafts.get(&done_worktree).cloned()) {
                        row.update(cx, |i, cx| i.set_text("", cx));
                    }
                }
                this.show_draft(repo, cx);
                // The new commit, selected once the graph that holds it arrives; at an Edit stop the WIP stays
                // selected: the next piece and Continue are here.
                if !at_stop && let Some(tab) = this.wip_tab_mut(repo) {
                    tab.select_after_load = Some(oid);
                }
                this.reload(repo, cx);
            })
            .on_end(move |this, _, cx| {
                if let Some(tab) = this.wip_tab_mut(repo) {
                    tab.wip.committing = false;
                    tab.wip.committing_since = None;
                    let (summary, description) = (tab.wip.summary.clone(), tab.wip.description.clone());
                    let focus = summary.read(cx).focus.clone();
                    summary.update(cx, |i, cx| i.set_disabled(false, cx));
                    description.update(cx, |i, cx| i.set_disabled(false, cx));
                    this.focus_next_frame = Some(focus);
                }
                cx.notify();
            });
        self.write(w, cx);
    }

    /// Ctrl+Enter outside the message: commits, or with nothing it can do yet, puts the keyboard in the
    /// message and says why.
    pub(crate) fn commit_key(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        if tab.wip.committing {
            return;
        }
        let view = commit_view_of(tab, cx);
        match view.reason {
            None => self.submit_commit(cx),
            Some(why) => {
                self.focus_commit_box(cx);
                self.show_toast(why, cx);
            }
        }
    }

    /// Amend: HEAD's message in the box, the draft put aside.
    pub(crate) fn toggle_amend(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let repo = tab.id;
        if tab.wip.amend.take().is_some() {
            return self.show_draft(repo, cx);
        }
        let Some(worktree) = tab.wip_worktree().map(str::to_string) else { return };
        let Some(head) = tab.wip_head(&worktree) else { return };
        if cfg!(test) {
            return;
        }
        let api = self.api.clone();
        let id = head.clone();
        let read = self
            .rt
            .spawn(async move { api.dispatch(Request::CommitMessage { repo: crate::app::core_repo(repo), id }).await });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(m)) = read.await else { return };
            this.update(cx, |this, cx| {
                let text = format!(
                    "{}\n{}",
                    m["summary"].as_str().unwrap_or_default(),
                    m["body"].as_str().unwrap_or_default()
                );
                this.start_amend(repo, Draft::of_message(&text), head, cx);
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn start_amend(&mut self, repo: u32, text: Draft, head: String, cx: &mut Context<Self>) {
        let Some(tab) = self.wip_tab_mut(repo) else { return };
        if tab.wip.amend.is_none() {
            tab.wip.amend = Some((text, head));
        }
        self.show_draft(repo, cx);
        cx.notify();
    }

    /// A HEAD move ends the amend; the draft shows again.
    pub(crate) fn check_amend(&mut self, repo: u32, cx: &mut Context<Self>) {
        self.sync_merge_drafts(repo, cx);
        let Some(tab) = self.tabs.iter().find(|t| t.id == repo) else { return };
        // The WIP row went with the operation: its message goes too, and the draft shows when the row's next there.
        // The WIP row's worktree: the stop may be in a linked one, not the one the tab shows.
        if tab.wip.stop.is_some()
            && let Some(w) = tab.wip_worktree()
            && tab.graph.as_ref().is_some_and(|g| !g.in_progress.contains_key(w))
        {
            if let Some(tab) = self.wip_tab_mut(repo) {
                tab.wip.stop = None;
            }
            self.show_draft(repo, cx);
        }
        let Some(tab) = self.tabs.iter().find(|t| t.id == repo) else { return };
        let Some(worktree) = tab.wip_worktree() else { return };
        let owns = tab.box_state().owns;
        let moved =
            tab.wip.amend.as_ref().is_some_and(|(_, head)| owns || tab.wip_head(worktree).as_deref() != Some(head));
        if moved {
            if let Some(tab) = self.wip_tab_mut(repo) {
                tab.wip.amend = None;
            }
            self.show_draft(repo, cx);
        }
        let Some(tab) = self.tabs.iter().find(|t| t.id == repo) else { return };
        // Each stop fills the box with git's message once; edits stay until the next stop. The operation over,
        // the draft shows again.
        let operation = tab.operation();
        let stop = operation.clone().filter(|o| !o.is_merge() && o.primary.is_some());
        let key = stop.as_ref().map(|o| o.stop.clone());
        let changes = match &key {
            Some(k) => tab.wip.stop.as_ref().map(|s| &s.key) != Some(k),
            None => operation.is_none() && tab.wip.stop.is_some(),
        };
        if changes {
            let needs_read = stop.as_ref().and_then(|o| o.stopped_at.clone().filter(|_| o.message.trim().is_empty()));
            let filled = stop.map(|o| {
                let text = Draft::of_message(&o.message);
                StopBox { key: o.stop, original: text.clone(), text }
            });
            if let Some(tab) = self.wip_tab_mut(repo) {
                tab.wip.stop = filled;
            }
            self.show_draft(repo, cx);
            // No message of git's: the stopped commit's own.
            if let Some(id) = needs_read
                && !cfg!(test)
            {
                let api = self.api.clone();
                let read = self.rt.spawn(async move {
                    api.dispatch(Request::CommitMessage { repo: crate::app::core_repo(repo), id }).await
                });
                cx.spawn(async move |this, cx| {
                    let Ok(Ok(m)) = read.await else { return };
                    this.update(cx, |this, cx| {
                        let text = Draft::of_message(&format!(
                            "{}\n{}",
                            m["summary"].as_str().unwrap_or_default(),
                            m["body"].as_str().unwrap_or_default()
                        ));
                        if let Some(stop) = this.wip_tab_mut(repo).and_then(|t| t.wip.stop.as_mut()) {
                            stop.original = text.clone();
                            stop.text = text;
                        }
                        this.show_draft(repo, cx);
                    })
                    .ok();
                })
                .detach();
            }
        }
    }

    /// The box says "Still working…" past 30 s: a frame then shows it, and nothing wakes before.
    pub(crate) fn remind_still_working(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(crate::commit_box::STILL_WORKING + std::time::Duration::from_millis(50))
                .await;
            this.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
    }

    /// A merge, rebase or pull of this repo is running: the commit panel's controls wait.
    pub(crate) fn integrating(&self, repo: u32) -> bool {
        use gitvolt_core::events::OpKind;
        self.ops.ops.values().any(|o| {
            o.repo == Some(crate::app::core_repo(repo))
                && matches!(o.kind, OpKind::Merge | OpKind::Rebase | OpKind::Pull)
        })
    }
}
