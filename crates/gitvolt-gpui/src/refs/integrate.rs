//! Merge, rebase, fast-forward, cherry-pick and revert (`ui/src/integrate/*`, `ui/src/pick/*`): the menu's
//! rows, the preview, and the write.

use super::{commits_word, files_word, is_ancestor};
use crate::app::GitVolt;
use crate::model::{Chip, GraphView};
use crate::ui::arm::{self, ArmOption, ArmRequest, Origin, Tone};
use crate::ui::menu::MenuRow;
use crate::ui::popover::{self, Choice, ChoiceRequest};
use crate::ui::toast::{self, Options};
use crate::write::{Write, WriteCtx, call};
use gitvolt_core::error::GbError;
use gpui::*;
use serde_json::{Value, json};

#[derive(Clone)]
pub(crate) struct IntegrateEnv {
    pub(crate) head_branch: Option<String>,
    pub(crate) head_sha: Option<String>,
    pub(crate) busy: Option<String>,
}

/// The Integrate group for a branch chip `Y` with HEAD on `X`: Fast-forward Y to X (Y local), Fast-forward X to
/// Y when it can, Merge Y into X, Rebase X onto Y; only what can apply. A `Y` already in `X`'s history gets only
/// the fast-forward; a `Y` checked out in a worktree can't be fast-forwarded. When the rows can't tell, the
/// core checks after the click.
pub(crate) fn integrate_rows(
    sha: &str,
    y: &Chip,
    checked_out: bool,
    g: &GraphView,
    env: &IntegrateEnv,
    this: &WeakEntity<GitVolt>,
    ctx: &WriteCtx,
) -> Vec<MenuRow> {
    let x = env.head_branch.clone().unwrap_or_else(|| "HEAD".into());
    if y.local && y.name.as_ref() == x {
        return Vec::new();
    }
    let local = y.local.then(|| y.name.to_string());
    let target = local
        .clone()
        .or_else(|| y.remotes.first().map(|r| r.1.trim_start_matches("refs/remotes/").to_string()))
        .unwrap_or_else(|| y.name.to_string());
    let head = env.head_sha.as_deref();
    let in_x = head.and_then(|h| is_ancestor(g, sha, h));
    let mut rows = Vec::new();
    let go = |kind: &'static str, ff: bool| {
        let (weak, c, t, xx) = (this.clone(), ctx.clone(), target.clone(), x.clone());
        move |_: &mut Window, cx: &mut App| {
            let (c, t, xx) = (c.clone(), t.clone(), xx.clone());
            let origin = Origin::current(cx);
            weak.update(cx, |v, cx| v.start_integrate(c, kind, t, xx, ff, origin, cx)).ok();
        }
    };
    if let Some(l) = &local
        && in_x != Some(false)
        && head != Some(sha)
        && !checked_out
    {
        let (weak, c, name, to) = (this.clone(), ctx.clone(), l.clone(), x.clone());
        rows.push(
            MenuRow::action(
                "integrate.ff",
                format!("Fast-forward {l} to {x}"),
                "fast-forward",
                format!("Move {l} up to {x}"),
                move |_, cx| {
                    let (c, name, to) = (c.clone(), name.clone(), to.clone());
                    weak.update(cx, |v, cx| v.fast_forward(c, name, to, cx)).ok();
                },
            )
            .disabled_if(env.busy.clone()),
        );
    }
    if in_x == Some(true) {
        return rows;
    }
    // X in Y's history: the fast-forward runs `--ff-only`, so its label and result agree whatever `merge.ff` says;
    // Merge beside it makes a merge commit all the same (`mergeCommit`). Diverged or not loaded, it's a plain
    // `git merge`, so the repository's merge settings apply as in a terminal.
    let in_y = head.is_some_and(|h| h != sha && is_ancestor(g, h, sha) == Some(true));
    if in_y {
        rows.push(
            MenuRow::action(
                "integrate.ffOnly",
                format!("Fast-forward {x} to {target}"),
                "fast-forward",
                format!("Moves {x} up to {target}; no merge commit is made"),
                go("merge", true),
            )
            .disabled_if(env.busy.clone()),
        );
        rows.push(
            MenuRow::action(
                "integrate.merge",
                format!("Merge {target} into {x}"),
                "git-merge",
                format!("Makes a merge commit, though {x} could fast-forward to {target}"),
                go("mergeCommit", false),
            )
            .disabled_if(env.busy.clone()),
        );
    } else {
        rows.push(
            MenuRow::action(
                "integrate.merge",
                format!("Merge {target} into {x}"),
                "git-merge",
                format!("git merge {target} on {x}"),
                go("merge", false),
            )
            .disabled_if(env.busy.clone()),
        );
    }
    rows.push(
        MenuRow::action(
            "integrate.rebase",
            format!("Rebase {x} onto {target}"),
            "git-pull-request-arrow",
            format!("git rebase {target} on {x}"),
            go("rebase", false),
        )
        .disabled_if(env.busy.clone()),
    );
    rows
}

impl GitVolt {
    /// Merge or rebase: the preview first; it asks only for predicted conflicts, a stack or a refused rebase.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn start_integrate(
        &mut self,
        ctx: WriteCtx,
        kind: &'static str,
        target: String,
        x: String,
        ff_only: bool,
        origin: Origin,
        cx: &mut Context<Self>,
    ) {
        if cfg!(test) {
            self.sent.borrow_mut().push(call("integratePreview", json!({ "kind": kind, "target": target })));
            return;
        }
        let api = self.api.clone();
        let body = call(
            "integratePreview",
            json!({ "repo": crate::app::core_repo(ctx.repo), "worktree": ctx.worktree, "kind": kind, "target": target }),
        );
        let read = self.rt.spawn(async move { api.dispatch(crate::write::request_of(body)?).await });
        let hold = arm::hold_row(cx);
        cx.spawn(async move |this, cx| {
            let preview = read.await.unwrap_or_else(|e| Err(GbError::other(e.to_string())));
            this.update(cx, |this, cx| {
                match preview {
                    Ok(p) => this.previewed(ctx, kind, target, x, ff_only, p, origin, cx),
                    Err(e) => this.toast_error(&e, Some(ctx.repo), None, None, cx),
                }
                // Armed first, then the hold goes: the row stays armed in its open menu.
                this.with_window(cx, move |window, cx| arm::release_row(hold, window, cx));
            })
            .ok();
        })
        .detach();
    }

    #[allow(clippy::too_many_arguments)]
    fn previewed(
        &mut self,
        ctx: WriteCtx,
        kind: &'static str,
        target: String,
        x: String,
        ff_only: bool,
        p: Value,
        origin: Origin,
        cx: &mut Context<Self>,
    ) {
        let rebase = kind == "rebase";
        if !rebase && p["merged"].as_bool() == Some(true) {
            toast::show(format!("{target} is already merged into {x}"), cx);
            return;
        }
        let stacked = if rebase { p["stacked"].as_array().cloned().unwrap_or_default() } else { Vec::new() };
        let update_refs = rebase.then(|| p["updateRefsDefault"].as_bool() == Some(true));
        if let Some(refused) = p["lossyMerge"].as_str().filter(|_| rebase) {
            let req = ChoiceRequest {
                title: format!("Rebase {x} onto {target}?").into(),
                body: Some(refused.to_string().into()),
                note: None,
                choices: vec![Choice {
                    id: "go".into(),
                    label: "Rebase".into(),
                    primary: true,
                    disabled: true,
                    ..Default::default()
                }],
            };
            self.with_window(cx, move |window, cx| popover::ask_choice(req, None, |_, _, _| {}, window, cx));
            return;
        }
        let conflicts = p["conflicts"].as_array().map_or(0, Vec::len);
        if conflicts > 0 || !stacked.is_empty() {
            let verb =
                if rebase { format!("Rebasing {x} onto {target}") } else { format!("Merging {target} into {x}") };
            let conflict_text = (conflicts > 0).then(|| format!("{verb} will conflict in {}.", files_word(conflicts)));
            let replayed = match p["ahead"].as_u64().filter(|_| rebase) {
                Some(n) if n > 0 => format!("{}, ", commits_word(n)),
                _ => String::new(),
            };
            let arm_label = match (&conflict_text, rebase) {
                (Some(_), true) => {
                    format!("Click again to rebase onto {target} ({replayed}conflicts in {})", files_word(conflicts))
                }
                (Some(_), false) => format!("Click again to merge {target} (conflicts in {})", files_word(conflicts)),
                (None, _) => format!("Click again to rebase {x} onto {target}"),
            };
            let mut req = ArmRequest::new(
                if conflict_text.is_some() { Tone::Warn } else { Tone::Positive },
                arm_label,
                if rebase { format!("Rebase {x} onto {target}?") } else { format!("Merge {target} into {x}?") },
                if rebase { "Rebase" } else { "Merge" },
            );
            req.body = conflict_text.clone().unwrap_or_default().into();
            req.caption = conflict_text.map(Into::into);
            if !stacked.is_empty() {
                let n = stacked.len();
                let away: Vec<String> = stacked
                    .iter()
                    .filter(|s| s["worktree"].is_string())
                    .map(|s| {
                        format!(
                            "{} is checked out in {}",
                            s["name"].as_str().unwrap_or_default(),
                            s["worktree"].as_str().unwrap_or_default()
                        )
                    })
                    .collect();
                req.option = Some(ArmOption {
                    label: format!("Also move {n} stacked {}", if n == 1 { "branch" } else { "branches" }).into(),
                    checked: p["updateRefsDefault"].as_bool() == Some(true),
                    detail: Some(
                        stacked.iter().filter_map(|s| s["name"].as_str()).collect::<Vec<_>>().join(", ").into(),
                    ),
                    note: (!away.is_empty()).then(|| format!("{}: git leaves it where it is.", away.join("; ")).into()),
                });
            }
            let this = cx.weak_entity();
            let again = origin.clone();
            let has_stack = !stacked.is_empty();
            self.with_window(cx, move |window, cx| {
                arm::request(
                    req,
                    origin,
                    move |a, _, cx| {
                        if !a.ok {
                            return;
                        }
                        let (ctx, target, x, origin) = (ctx.clone(), target.clone(), x.clone(), again.clone());
                        let refs = if has_stack { Some(a.checked) } else { update_refs };
                        this.update(cx, |v, cx| v.send_integrate(ctx, kind, target, x, ff_only, refs, origin, cx)).ok();
                    },
                    window,
                    cx,
                );
            });
            return;
        }
        self.send_integrate(ctx, kind, target, x, ff_only, update_refs, origin, cx);
    }

    #[allow(clippy::too_many_arguments)]
    fn send_integrate(
        &mut self,
        ctx: WriteCtx,
        kind: &'static str,
        target: String,
        x: String,
        ff_only: bool,
        update_refs: Option<bool>,
        origin: Origin,
        cx: &mut Context<Self>,
    ) {
        let (repo, worktree, t) = (ctx.repo, ctx.worktree.clone(), target.clone());
        let w = Write::new(&ctx, move |asked| {
            let mut params = json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "kind": kind, "target": t, "confirm": { "autostash": asked.autostash } });
            if let Some(u) = update_refs {
                params["updateRefs"] = json!(u);
            }
            if ff_only {
                params["ffOnly"] = json!(true);
            }
            call("integrate", params)
        })
        .origin(origin)
        .on_success(move |this, o, cx| match o["status"].as_str() {
            Some("upToDate") => toast::show(if kind == "rebase" { format!("{x} is up to date") } else { format!("{target} is already merged into {x}") }, cx),
            Some("stopped") => this.toast_rebase_outcome(o, cx),
            Some("done") => {
                let text = if o["fastForward"].as_bool() == Some(true) {
                    format!("Fast-forwarded {x} to {target}")
                } else if kind == "rebase" {
                    format!("Rebased {x} onto {target}")
                } else {
                    format!("Merged {target} into {x}")
                };
                toast::show(text, cx);
            }
            _ => {}
        });
        self.write(w, cx);
    }

    /// "Fast-forward Y to X".
    fn fast_forward(&mut self, ctx: WriteCtx, branch: String, to: String, cx: &mut Context<Self>) {
        let (repo, worktree, b, t) = (ctx.repo, ctx.worktree.clone(), branch.clone(), to.clone());
        let w = Write::new(&ctx, move |_| call("fastForward", json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "branch": b, "to": t, "expect": { "head": null, "refs": {} } }))).on_success(move |_, o, cx| toast::show(if o["status"] == "upToDate" { format!("{branch} is up to date") } else { format!("Fast-forwarded {branch} to {to}") }, cx));
        self.write(w, cx);
    }

    /// Cherry-pick or revert one commit.
    /// Cherry-pick or revert `commits` (newest first) on `branch`; the autostash's question is the write's.
    pub(crate) fn start_sequence(
        &mut self,
        pick: bool,
        commits: Vec<crate::selection::CommitRef>,
        no_commit: bool,
        branch: String,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let (ctx, head) = (tab.write_target(), tab.head_sha());
        let (repo, worktree) = (ctx.repo, ctx.worktree.clone());
        let method = if pick { "cherryPick" } else { "revert" };
        let oids: Vec<String> = commits.iter().map(|c| c.oid.clone()).collect();
        let count = commits.len();
        let what = if let [one] = commits.as_slice() {
            one.oid.chars().take(crate::model::SHORT_SHA).collect::<String>()
        } else {
            format!("{count} commits")
        };
        let w = Write::new(&ctx, move |asked| call(method, json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "oids": oids, "noCommit": no_commit, "expect": { "head": head, "refs": {} }, "confirm": { "autostash": asked.autostash } }))).on_success(move |this, o, cx| {
            let verb = if pick { "Cherry-picked" } else { "Reverted" };
            let committed = o["committed"].as_bool() == Some(true);
            let warn = |m: String, cx: &mut Context<GitVolt>| toast::show_with(m, Options { warning: true, ..Default::default() }, cx);
            if o["status"] == "done" {
                if committed {
                    toast::show(if pick { format!("{verb} {what} onto {branch}") } else { format!("{verb} {what}") }, cx);
                } else {
                    toast::show(format!("{verb} {what} without committing: the changes are staged"), cx);
                }
            } else {
                let at = o["at"].as_str().map_or(String::new(), |a| format!(" at {}", a.chars().take(crate::model::SHORT_SHA).collect::<String>()));
                if let (true, Some(e)) = (committed, o["error"].as_str()) {
                    let op = if pick { "cherry-pick" } else { "revert" };
                    let e = bare_error(e);
                    warn(format!("The {op} couldn't commit{at}: {e}. Its changes are staged."), cx);
                } else if !committed {
                    let rest = if count > 1 { format!(": {} of {count} applied, the rest weren't", o["applied"].as_u64().unwrap_or(0)) } else { String::new() };
                    warn(format!("Stopped on conflicts in {}{at}{rest}", files_word(o["files"].as_u64().unwrap_or(0) as usize)), cx);
                }
            }
            if !committed {
                this.reveal_wip(repo, cx);
            }
        });
        self.write(w, cx);
    }
}

/// git's own prefix off, once and in any case, and the full stops at its end (`pick.ts`).
pub(super) fn bare_error(e: &str) -> &str {
    let e = match e.get(..7) {
        Some(p) if p.eq_ignore_ascii_case("error: ") || p.eq_ignore_ascii_case("fatal: ") => &e[7..],
        _ => e,
    };
    e.trim_end_matches('.')
}
