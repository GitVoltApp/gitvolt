//! Undo and Redo (`ui/src/undo/feature.ts`): an entry's undo with its confirmation, and the history menu.

use super::labels::{moved_text, touched_text};
use crate::app::{GitVolt, Tab};
use crate::ui::arm::{self, ArmRequest, Origin};
use crate::ui::menu::{self, MenuRow};
use crate::ui::toast::{self, Options, ToastAction};
use crate::write::{Write, WriteCtx, call};
use gitvolt_core::journal::JournalState;
use gpui::prelude::*;
use gpui::*;
use serde_json::{Value, json};
use std::rc::Rc;

fn compact_age(ms: i64) -> String {
    let s = ((chrono::Utc::now().timestamp_millis() - ms).max(0) / 1000) as u64;
    match s {
        0..=4 => "now".into(),
        5..=59 => format!("{s}s"),
        60..=3599 => format!("{}m", s / 60),
        3600..=86399 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86400),
    }
}

impl GitVolt {
    /// Undoes `entry`; `confirm`: "Undo anyway" with the refs as shown.
    fn undo_entry(
        &mut self,
        ctx: WriteCtx,
        entry: u64,
        confirm: Option<Value>,
        origin: Origin,
        cx: &mut Context<Self>,
    ) {
        let key = "undo".to_string();
        if !self.run_once(ctx.repo, key.clone()) {
            return;
        }
        let (repo, worktree, send_confirm) = (ctx.repo, ctx.worktree.clone(), confirm);
        let (done_ctx, done_origin) = (ctx.clone(), origin.clone());
        let w = Write::new(&ctx, move |asked| call("undo", json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "entry": entry, "confirm": send_confirm, "confirmAutostash": asked.autostash, "withoutIndex": asked.without_index, "confirmDiscard": asked.discard })))
            .origin(origin)
            .on_success(move |this, out, cx| this.undone(done_ctx.clone(), entry, out, done_origin.clone(), cx))
            .on_end(move |this, _, _| this.end_once(repo, &key));
        self.write(w, cx);
    }

    fn undone(&mut self, ctx: WriteCtx, entry: u64, out: &Value, origin: Origin, cx: &mut Context<Self>) {
        let label = out["label"].as_str().unwrap_or_default().to_string();
        if out["status"] == "moved" {
            let refs = out["refs"].as_array().cloned().unwrap_or_default();
            let body = moved_text(&label, &refs);
            let mut req = ArmRequest::danger(
                format!("Click again to undo {label} anyway"),
                format!("Undo {label}?"),
                "Undo anyway",
            );
            req.body = body.clone().into();
            req.caption = Some(body.into());
            let confirm: serde_json::Map<String, Value> = refs
                .iter()
                .map(|r| (r["name"].as_str().unwrap_or_default().to_string(), r["actual"].clone()))
                .collect();
            let this = cx.weak_entity();
            let then_origin = origin.clone();
            self.with_window(cx, move |window, cx| {
                arm::request(
                    req,
                    origin,
                    move |a, _, cx| {
                        if a.ok {
                            let (ctx, confirm, origin) =
                                (ctx.clone(), Value::Object(confirm.clone()), then_origin.clone());
                            this.update(cx, |v, cx| v.undo_entry(ctx, entry, Some(confirm), origin, cx)).ok();
                        }
                    },
                    window,
                    cx,
                );
            });
            return;
        }
        self.after_remotes_changed(&label, cx);
        let note = match out["note"].as_str() {
            Some(n) => format!(" ({n})"),
            None => String::new(),
        };
        let stays = if note.is_empty() && out["kind"] == "pull" { " (the fetched remote branches stay)" } else { "" };
        let this = cx.weak_entity();
        let redo_ctx = ctx;
        toast::show_with(
            format!("Undid {label}{note}{stays}"),
            Options {
                actions: vec![ToastAction {
                    label: "Redo".into(),
                    run: Rc::new(move |_, cx| {
                        let ctx = redo_ctx.clone();
                        this.update(cx, |v, cx| v.redo(ctx, Origin::None, cx)).ok();
                    }),
                }],
                ..Default::default()
            },
            cx,
        );
    }

    /// A remote's removal undone or redone: the forge mapping and the main remote are read again at once.
    fn after_remotes_changed(&mut self, label: &str, cx: &mut Context<Self>) {
        if label.starts_with("remove remote ") {
            self.forge_accounts_changed(cx);
        }
    }

    /// Toolbar Undo, Ctrl+Z and the palette's.
    pub(crate) fn undo(&mut self, ctx: WriteCtx, origin: Origin, cx: &mut Context<Self>) {
        let Some(top) = self
            .ops
            .journal(ctx.repo, &ctx.worktree)
            .filter(|s| s.undo_blocked.is_none())
            .and_then(|s| s.undo.as_ref())
            .map(|t| t.entry)
        else {
            return;
        };
        self.undo_entry(ctx, top, None, origin, cx);
    }

    /// One write's own Undo (a toast's): the toolbar's while it's still on top, else out of order, as the ▾ list's rows
    /// (web: `undoApply`).
    pub(crate) fn undo_this(&mut self, ctx: WriteCtx, entry: u64, origin: Origin, cx: &mut Context<Self>) {
        let top = self.ops.journal(ctx.repo, &ctx.worktree).and_then(|s| s.undo.as_ref()).map(|t| t.entry);
        if top == Some(entry) { self.undo(ctx, origin, cx) } else { self.undo_from_history(ctx, entry, origin, cx) }
    }

    pub(crate) fn redo(&mut self, ctx: WriteCtx, origin: Origin, cx: &mut Context<Self>) {
        let Some(top) = self
            .ops
            .journal(ctx.repo, &ctx.worktree)
            .filter(|s| s.redo_blocked.is_none())
            .and_then(|s| s.redo.as_ref())
            .map(|t| t.entry)
        else {
            return;
        };
        let key = "undo".to_string();
        if !self.run_once(ctx.repo, key.clone()) {
            return;
        }
        let (repo, worktree) = (ctx.repo, ctx.worktree.clone());
        let w = Write::new(&ctx, move |asked| call("redo", json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "entry": top, "confirmAutostash": asked.autostash, "withoutIndex": asked.without_index })))
            .origin(origin)
            .on_success(|this, out, cx| {
                if out["status"] == "done" {
                    let label = out["label"].as_str().unwrap_or_default();
                    this.after_remotes_changed(label, cx);
                    toast::show(format!("Redid {label}"), cx);
                }
            })
            .on_end(move |this, _, _| this.end_once(repo, &key));
        self.write(w, cx);
    }

    /// Ctrl+Z / Ctrl+Shift+Z before the app's Undo and Redo, which are the journal's: the rebase editor's are its plan's,
    /// and in the WIP's list or its diff they're the staging log's; with another file open, nothing (web: the rebase
    /// editor's keys, `stagingKeys`, `ownsUndo`).
    pub(crate) fn own_undo_key(&mut self, combo: &str, cx: &mut Context<Self>) -> bool {
        let redo = if combo == crate::commands::resolve_chord("Mod+Z") {
            false
        } else if combo == crate::commands::resolve_chord("Mod+Shift+Z") {
            true
        } else {
            return false;
        };
        let Some(tab) = self.tabs.get(self.active) else { return false };
        if tab.rebase_shown().is_some() {
            self.rebase_undo(!redo, cx);
            return true;
        }
        let has_diff = tab.diff.is_some();
        if let Some(ctx) = self.staging_ctx() {
            self.staging_undo(&ctx, redo, cx);
            return true;
        }
        has_diff
    }

    /// The keyboard's in the WIP's file list or the diff of its row.
    pub(crate) fn staging_ctx(&self) -> Option<WriteCtx> {
        let tab = self.tabs.get(self.active)?;
        matches!(tab.keys, crate::app::KeyArea::Files | crate::app::KeyArea::Diff).then(|| self.panel_ctx()).flatten()
    }

    /// The ▾ under Undo: the newest undoable entries, read when it opens.
    pub(crate) fn open_undo_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ctx) = self.tabs.get(self.active).map(Tab::write_target) else { return };
        let weak = cx.weak_entity();
        let options = || menu::OpenOptions { label: Some("Undo options".into()), ..Default::default() };
        if cfg!(test) {
            let rows = undo_history_rows(&[], self.ops.journal(ctx.repo, &ctx.worktree), &ctx, &weak);
            menu::open_below("tb-undo-caret", rows, options(), window, cx);
            return;
        }
        let api = self.api.clone();
        let body = call("journalHistory", json!({ "repo": crate::app::core_repo(ctx.repo), "worktree": ctx.worktree }));
        let read = self.rt.spawn(async move { api.dispatch(crate::write::request_of(body)?).await });
        // The press is still held when the read answers: its release can pick a row.
        cx.spawn_in(window, async move |this, cx| {
            let rows = read.await.ok().and_then(Result::ok).and_then(|v| v.as_array().cloned()).unwrap_or_default();
            this.update_in(cx, |v, window, cx| {
                let weak = cx.weak_entity();
                let rows = undo_history_rows(&rows, v.ops.journal(ctx.repo, &ctx.worktree), &ctx, &weak);
                menu::open_below("tb-undo-caret", rows, options(), window, cx);
            })
            .ok();
        })
        .detach();
    }

    /// An older dropdown row: undone out of order, with no Redo unless it was the newest by then.
    fn undo_from_history(&mut self, ctx: WriteCtx, entry: u64, origin: Origin, cx: &mut Context<Self>) {
        let key = "undo".to_string();
        if !self.run_once(ctx.repo, key.clone()) {
            return;
        }
        let (repo, worktree) = (ctx.repo, ctx.worktree.clone());
        let (done_ctx, done_origin) = (ctx.clone(), origin.clone());
        let w = Write::new(&ctx, move |asked| call("undoEntry", json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "entry": entry, "confirmAutostash": asked.autostash })))
            .origin(origin)
            .on_success(move |this, out, cx| {
                if out["status"] == "moved" {
                    return this.undone(done_ctx.clone(), entry, out, done_origin.clone(), cx);
                }
                let note = out["note"].as_str().map_or(String::new(), |n| format!(" ({n})"));
                let text = format!("Undid {}{note}", out["label"].as_str().unwrap_or_default());
                // The list was stale and the entry was the newest by then: the core undid it as Undo does, onto the
                // Redo stack, so the toast offers Redo as Undo's does.
                let ctx = done_ctx.clone();
                let redone = this.ops.journal(ctx.repo, &ctx.worktree).and_then(|s| s.redo.as_ref()).is_some_and(|r| r.entry == entry);
                let weak = cx.weak_entity();
                let actions = if redone {
                    vec![ToastAction {
                        label: "Redo".into(),
                        run: Rc::new(move |_, cx| {
                            let ctx = ctx.clone();
                            weak.update(cx, |v, cx| v.redo(ctx, Origin::None, cx)).ok();
                        }),
                    }]
                } else {
                    Vec::new()
                };
                toast::show_with(text, Options { actions, ..Default::default() }, cx);
            })
            .on_end(move |this, _, _| this.end_once(repo, &key));
        self.write(w, cx);
    }
}

/// The ▾ under Undo's rows. The first is Undo itself; an older one is listed disabled with its reason unless
/// it's independent of every later one.
fn undo_history_rows(
    loaded: &[Value],
    s: Option<&JournalState>,
    ctx: &WriteCtx,
    this: &WeakEntity<GitVolt>,
) -> Vec<MenuRow> {
    type Row = (u64, String, i64, Vec<String>, Option<String>);
    let mut rows: Vec<Row> = loaded
        .iter()
        .map(|r| {
            (
                r["entry"].as_u64().unwrap_or(0),
                r["label"].as_str().unwrap_or_default().to_string(),
                r["atMs"].as_i64().unwrap_or(0),
                r["touched"]
                    .as_array()
                    .map_or(Vec::new(), |t| t.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()),
                r["blocked"].as_str().map(str::to_string),
            )
        })
        .collect();
    if rows.is_empty()
        && let Some(top) = s.and_then(|s| s.undo.as_ref())
    {
        rows.push((
            top.entry,
            top.label.clone(),
            chrono::Utc::now().timestamp_millis(),
            Vec::new(),
            s.and_then(|s| s.undo_blocked.clone()),
        ));
    }
    if rows.is_empty() {
        let why = s.and_then(|s| s.undo_blocked.clone()).unwrap_or_else(|| "Nothing to undo".into());
        return vec![
            MenuRow::action("undo.history.none", "Nothing to undo", "undo-2", why.clone(), |_, _| {}).disabled(why),
        ];
    }
    rows.into_iter()
        .enumerate()
        .map(|(i, (entry, label, at, touched, blocked))| {
            let when = compact_age(at);
            let touched =
                if touched.is_empty() { String::new() } else { format!("; touched {}", touched_text(&touched)) };
            let tooltip = format!(
                "Undo {label}{} ({}){touched}",
                if i == 0 { "" } else { " out of order" },
                if when == "now" { "just now".to_string() } else { format!("{when} ago") }
            );
            let (weak, ctx) = (this.clone(), ctx.clone());
            MenuRow::action(format!("undo.history.{entry}"), label, "undo-2", tooltip, move |_, cx| {
                let ctx = ctx.clone();
                weak.update(cx, |v, cx| {
                    if i == 0 {
                        v.undo(ctx, Origin::None, cx)
                    } else {
                        v.undo_from_history(ctx, entry, Origin::None, cx)
                    }
                })
                .ok();
            })
            .shortcut(when)
            .disabled_if(blocked)
        })
        .collect()
}
