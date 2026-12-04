//! Fetch and Pull (`ui/src/sync/*`): the button's mode, a background or user fetch, and a pull's integration.

use super::commits_word;
use super::labels::SyncMode;
use crate::app::{GitVolt, Tab};
use crate::ui::arm::Origin;
use crate::ui::popover::{self, Choice, ChoiceRequest};
use crate::ui::toast::{self, Options, ToastAction};
use crate::write::{Write, WriteCtx, call};
use gitvolt_core::error::{ErrorDetail, GbError, GbErrorKind};
use gpui::prelude::*;
use gpui::*;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::rc::Rc;

fn now_secs() -> i64 {
    crate::format::now() as i64
}

fn unreachable_reason(e: &GbError) -> String {
    if e.kind == GbErrorKind::AuthFailed { "authentication failed" } else { "couldn't reach the remote" }.into()
}

/// The remotes a whole-repo fetch's error names (`failedRemotes`); a repo with one remote: that one.
fn failed_remotes(e: &GbError, tab: &Tab) -> HashMap<String, (String, i64)> {
    let at = now_secs();
    match &e.detail {
        Some(ErrorDetail::FetchFailed { remotes }) => {
            remotes.iter().map(|r| (r.name.clone(), (r.reason.clone(), at))).collect()
        }
        _ => match tab.info["remotes"].as_array().map(Vec::as_slice) {
            Some([only]) => {
                only["name"].as_str().map(|name| (name.to_string(), (unreachable_reason(e), at))).into_iter().collect()
            }
            _ => HashMap::new(),
        },
    }
}

impl GitVolt {
    /// One fetch of the tab's repo. `background`: the scheduler's, which never prompts and shows nothing
    /// while it runs or when it succeeds. A user's that finds a background one running waits on it.
    pub(crate) fn run_fetch(&mut self, repo: u32, background: bool, remote: Option<String>, cx: &mut Context<Self>) {
        let key = format!("fetch|{}{}", if background { "bg:" } else { "" }, remote.as_deref().unwrap_or(""));
        if !self.run_once(repo, key.clone()) {
            return;
        }
        self.fetch_now(repo, background, remote, key, Vec::new(), cx);
    }

    fn fetch_now(
        &mut self,
        repo: u32,
        background: bool,
        remote: Option<String>,
        key: String,
        switched: Vec<gitvolt_core::askpass::SshOffer>,
        cx: &mut Context<Self>,
    ) {
        let body = match &remote {
            Some(r) => {
                call("fetch", json!({ "repo": crate::app::core_repo(repo), "background": background, "remote": r }))
            }
            None => call("fetch", json!({ "repo": crate::app::core_repo(repo), "background": background })),
        };
        if cfg!(test) {
            self.sent.borrow_mut().push(body);
            return;
        }
        let api = self.api.clone();
        let done = self.rt.spawn(async move { api.dispatch(crate::write::request_of(body)?).await });
        cx.spawn(async move |this, cx| {
            let answer = done.await.unwrap_or_else(|e| Err(GbError::other(e.to_string())));
            this.update(cx, |this, cx| {
                this.fetched(repo, background, remote, key, switched, answer, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn fetched(
        &mut self,
        repo: u32,
        background: bool,
        remote: Option<String>,
        key: String,
        mut switched: Vec<gitvolt_core::askpass::SshOffer>,
        answer: Result<Value, GbError>,
        cx: &mut Context<Self>,
    ) {
        let name = self.tabs.iter().find(|t| t.id == repo).map_or(String::new(), |t| t.name.to_string());
        let full = remote.is_none();
        let stamp = |this: &mut Self| {
            if full && let Some(t) = this.tabs.iter_mut().find(|t| t.id == repo) {
                t.last_fetch = Some(std::time::Instant::now());
            }
        };
        match answer {
            Ok(out) => {
                let (done, reason) = (out["status"] == "done", out["reason"].as_str());
                if done || reason == Some("authRequired") {
                    self.failing_fetch.remove(&repo);
                }
                // Skipped while the queue was busy (a user's change cancelled it): owed once the queue is idle.
                if background && full {
                    if reason == Some("busy") {
                        self.fetch_owed = Some(repo);
                    } else if self.fetch_owed == Some(repo) {
                        self.fetch_owed = None;
                    }
                }
                if done {
                    stamp(self);
                    if let Some(t) = self.tabs.iter_mut().find(|t| t.id == repo) {
                        match &remote {
                            None => {
                                t.fetch_skipped = None;
                                t.remote_fetch_errors.clear();
                            }
                            Some(r) => {
                                t.remote_fetch_errors.remove(r);
                            }
                        }
                    }
                    let op = out["op"].as_u64().unwrap_or(0);
                    if !background && out["server"]["lines"].as_u64().unwrap_or(0) > 0 {
                        self.show_server_result(
                            &format!("Fetched {name}"),
                            &format!("Fetched {name}; the server reported a problem"),
                            &out["server"],
                            op,
                            Vec::new(),
                            cx,
                        );
                    } else if background && out["server"]["warning"].is_string() {
                        self.show_server_result(
                            "",
                            &format!("Background fetch of {name}: the server reported a problem"),
                            &out["server"],
                            op,
                            Vec::new(),
                            cx,
                        );
                    }
                } else if reason == Some("authRequired") {
                    stamp(self);
                    if let Some(t) = self.tabs.iter_mut().find(|t| t.id == repo) {
                        t.fetch_skipped = Some("Fetch skipped: authentication required".into());
                    }
                } else if !background {
                    let running = self
                        .ops
                        .ops
                        .values()
                        .find(|o| {
                            o.kind == gitvolt_core::events::OpKind::Fetch && o.repo == Some(crate::app::core_repo(repo))
                        })
                        .map(|o| o.op);
                    match running {
                        Some(op) => self.ops.show_op(op),
                        None => toast::show("A fetch is already running", cx),
                    }
                }
                self.end_once(repo, &key);
                self.background_fetch_ended(repo, background, cx);
            }
            Err(e) => {
                let ctx = self.tabs.iter().find(|t| t.id == repo).map(Tab::write_target);
                if let (Some(ssh), Some(ctx)) = (crate::write::ssh_switches(&e), ctx.clone()) {
                    switched.extend(ssh.iter().cloned());
                    let (r, k, k2) = (remote.clone(), key.clone(), key.clone());
                    self.switch_to_ssh(
                        &ctx,
                        ssh,
                        move |this, cx| this.fetch_now(repo, background, r.clone(), k.clone(), switched.clone(), cx),
                        move |this, _| this.end_once(repo, &k2),
                        cx,
                    );
                    return;
                }
                self.end_once(repo, &key);
                self.background_fetch_ended(repo, background, cx);
                stamp(self);
                if e.kind == GbErrorKind::Cancelled {
                    if let (false, Some(ctx)) = (switched.is_empty(), ctx) {
                        self.toast_after_switch(&ctx, switched, &e, Some("Fetch failed"), cx);
                    }
                    return;
                }
                if let Some(t) = self.tabs.iter_mut().find(|t| t.id == repo) {
                    let failed = failed_remotes(&e, t);
                    match &remote {
                        None => t.remote_fetch_errors = failed,
                        Some(r) => {
                            let entry = failed.get(r).cloned().unwrap_or_else(|| (unreachable_reason(&e), now_secs()));
                            t.remote_fetch_errors.insert(r.clone(), entry);
                        }
                    }
                }
                let text = if e.kind == GbErrorKind::AuthFailed {
                    format!("Authentication failed ({})", e.message)
                } else {
                    e.message.clone()
                };
                let failures = self.failing_fetch.entry(repo).or_insert(0);
                *failures += 1;
                let started = *failures == 1;
                if !background && !switched.is_empty() {
                    if let Some(ctx) = ctx {
                        self.toast_after_switch(&ctx, switched, &e, Some("Fetch failed"), cx);
                    }
                } else if !background {
                    let this = cx.weak_entity();
                    toast::show_with(
                        format!("Fetch failed: {text}"),
                        Options {
                            error: true,
                            actions: vec![ToastAction {
                                label: "Activity log".into(),
                                run: Rc::new(move |window, cx| {
                                    this.update(cx, |v, cx| v.open_activity(None, window, cx)).ok();
                                }),
                            }],
                            ..Default::default()
                        },
                        cx,
                    );
                } else if started {
                    self.ops.push_error(format!("Fetch failed ({name}): {text}"));
                }
            }
        }
    }

    /// The Fetch/Pull button: in its mode.
    pub(crate) fn sync_default(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let (repo, ctx) = (tab.id, tab.write_target());
        match self.sync_mode {
            SyncMode::FetchAll => self.run_fetch(repo, false, None, cx),
            mode => self.pull(ctx, mode.pull_mode(), None, Origin::control("tb-sync"), cx),
        }
    }

    pub(super) fn set_sync_mode(&mut self, mode: SyncMode, cx: &mut Context<Self>) {
        self.sync_mode = mode;
        self.save_layout();
        let key = mode.key();
        self.set_settings(move |s| s["syncButton"] = json!(key), cx);
        cx.notify();
    }

    // ---- Pull ----

    /// Pull `branch` (the checked-out one by default) in `mode`.
    pub(crate) fn pull(
        &mut self,
        ctx: WriteCtx,
        mode: &'static str,
        branch: Option<String>,
        origin: Origin,
        cx: &mut Context<Self>,
    ) {
        let repo = ctx.repo;
        let Some(tab) = self.tabs.iter().find(|t| t.id == repo) else { return };
        let name = branch.clone().or_else(|| tab.head_branch());
        let key = format!("pull|{}", name.as_deref().unwrap_or(""));
        if !self.run_once(repo, key.clone()) {
            return;
        }
        let refs: Vec<String> = name.as_ref().map(|n| format!("refs/heads/{n}")).into_iter().collect();
        self.start_pending(repo, &refs, "pull");
        let (worktree, send_branch) = (ctx.worktree.clone(), branch.clone());
        let done_ctx = ctx.clone();
        let done_origin = origin.clone();
        let w = Write::new(&ctx, move |asked| {
            let mut params = json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "mode": mode, "confirm": { "autostash": asked.autostash } });
            if let Some(b) = &send_branch {
                params["branch"] = json!(b);
            }
            call("pull", params)
        })
        .origin(origin)
        .on_success(move |this, out, cx| this.pulled(&done_ctx, out, done_origin.clone(), cx))
        .on_end(move |this, _, cx| {
            this.end_once(repo, &key);
            this.end_pending(repo, &refs, "pull");
            cx.notify();
        });
        self.write(w, cx);
    }

    fn pulled(&mut self, ctx: &WriteCtx, o: &Value, origin: Origin, cx: &mut Context<Self>) {
        let (branch, upstream, op) = (
            o["branch"].as_str().unwrap_or_default().to_string(),
            o["upstream"].as_str().unwrap_or_default().to_string(),
            o["op"].as_u64().unwrap_or(0),
        );
        let r = &o["result"];
        let server = o["server"].clone();
        let commits = |k: &str| commits_word(r[k].as_u64().unwrap_or(0));
        let text = match r["status"].as_str() {
            Some("upToDate") => match r["ahead"].as_u64().unwrap_or(0) {
                0 => format!("{branch} is up to date"),
                n => format!("{branch} is up to date ({n} ahead: push)"),
            },
            Some("fastForward") => format!("Pulled {} into {branch} (fast-forward)", commits("commits")),
            Some("merged") => format!("Pulled {} into {branch} (merge)", commits("commits")),
            Some("rebased") => format!("Pulled {} into {branch} (rebase)", commits("commits")),
            Some("stopped") => {
                if let Some(w) = r["warning"].as_str() {
                    toast::show_with(w.to_string(), Options { warning: true, ..Default::default() }, cx);
                }
                return;
            }
            Some("diverged") => {
                let head = self.tabs.iter().find(|t| t.id == ctx.repo).and_then(Tab::head_branch);
                if head.as_deref() != Some(branch.as_str()) {
                    toast::show_with(
                        format!("{branch} and {upstream} have diverged; check out {branch} first"),
                        Options { error: true, ..Default::default() },
                        cx,
                    );
                    return;
                }
                let (ahead, behind, conflicts) = (
                    r["ahead"].as_u64().unwrap_or(0),
                    r["behind"].as_u64().unwrap_or(0),
                    r["conflicts"].as_u64().unwrap_or(0),
                );
                let req = ChoiceRequest {
                    title: format!("Pull {branch}?").into(),
                    body: Some(
                        format!("{branch} and {upstream} have diverged ({ahead} ahead, {behind} behind).").into(),
                    ),
                    note: (conflicts > 0).then(|| {
                        format!(
                            "Merging would conflict in {conflicts} {}.",
                            if conflicts == 1 { "file" } else { "files" }
                        )
                        .into()
                    }),
                    choices: vec![
                        Choice { id: "rebase".into(), label: "Rebase".into(), primary: true, ..Default::default() },
                        Choice { id: "merge".into(), label: "Merge".into(), ..Default::default() },
                    ],
                };
                let this = cx.weak_entity();
                let ctx = ctx.clone();
                let at = self.origin_rect(&origin, cx);
                self.with_window(cx, move |window, cx| {
                    popover::ask_choice(
                        req,
                        at,
                        move |pick, _, cx| {
                            let Some(kind) = pick.filter(|p| p == "rebase" || p == "merge").map(|p| p.to_string())
                            else {
                                return;
                            };
                            let (ctx, upstream, branch, server) =
                                (ctx.clone(), upstream.clone(), branch.clone(), server.clone());
                            this.update(cx, |v, cx| {
                                v.integrate_upstream(ctx, kind, upstream, branch, behind, server, op, cx)
                            })
                            .ok();
                        },
                        window,
                        cx,
                    );
                });
                return;
            }
            _ => return,
        };
        let problem = format!("{text}; the server reported a problem");
        self.show_server_result(&text, &problem, &server, op, Vec::new(), cx);
    }

    #[allow(clippy::too_many_arguments)]
    fn integrate_upstream(
        &mut self,
        ctx: WriteCtx,
        kind: String,
        upstream: String,
        branch: String,
        behind: u64,
        server: Value,
        op: u64,
        cx: &mut Context<Self>,
    ) {
        let (repo, worktree, k) = (ctx.repo, ctx.worktree.clone(), kind.clone());
        let w = Write::new(&ctx, move |asked| call("integrate", json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "kind": k, "target": upstream, "confirm": { "autostash": asked.autostash } }))).on_success(move |this, out, cx| {
            if out["status"] == "done" {
                let text = format!("Pulled {} into {branch} ({kind})", commits_word(behind));
                let problem = format!("{text}; the server reported a problem");
                this.show_server_result(&text, &problem, &server, op, Vec::new(), cx);
            }
        });
        self.write(w, cx);
    }
}
