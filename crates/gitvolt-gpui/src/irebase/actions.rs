//! The rebase editor's GitVolt handlers: open, show, close and cancel, Start and its answers, messages, selection, keys, drags.

use super::model::{
    ChipChange, OpenRebase, RowAction, chip_change, chip_view, choose_action, delete_chip, dirty, edit_message,
    focus_of, from_plan, group_target, grouping, move_chip, move_rows, move_selected, prediction_key, problems, reload,
    revert_chip, select, target_message, to_request, update_refs,
};
use super::{DRAG_THRESHOLD, PredictionView, RebaseSession, prediction_view, short};
use crate::app::{GitVolt, Tab};
use crate::ui::arm::{self, ArmRequest, Origin};
use crate::ui::input::{InputEvent, TextInput};
use crate::ui::menu::MenuRow;
use crate::ui::toast;
use crate::write::{Write, WriteCtx, call};
use gitvolt_core::error::{GbError, GbErrorKind};
use gpui::prelude::*;
use gpui::*;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::time::Duration;

impl GitVolt {
    fn rebase_tab(&mut self, repo: u32) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.id == repo)
    }

    /// Runs `f` on the shown session, then what follows from a change.
    pub(crate) fn with_rebase(
        &mut self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut RebaseSession, &mut Context<Self>),
    ) {
        let Some(s) = self.tabs.get_mut(self.active).and_then(Tab::rebase_shown_mut) else { return };
        f(s, cx);
        self.rebase_changed(cx);
        cx.notify();
    }

    /// The plan may have changed: its prediction, once it pauses. A pending one keeps the previous marks.
    fn rebase_changed(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let repo = tab.id;
        let Some(s) = tab.rebase.as_mut() else { return };
        let key = prediction_key(&s.state);
        if key == s.predicted_key {
            return;
        }
        s.predicted_key = key;
        s.predict_seq += 1;
        s.prediction.pending = true;
        let seq = s.predict_seq;
        if cfg!(test) {
            return;
        }
        let timer = cx.background_executor().timer(Duration::from_millis(250));
        cx.spawn(async move |this, cx| {
            timer.await;
            let Ok(request) = this.update(cx, |this, _| {
                let s = this.rebase_tab(repo)?.rebase.as_ref().filter(|s| s.predict_seq == seq)?;
                let rows = to_request(&s.state).0;
                Some(call("predictRebase", json!({ "repo": crate::app::core_repo(s.ctx.repo), "worktree": s.ctx.worktree, "base": s.state.base.oid, "rows": rows })))
            }) else {
                return;
            };
            let Some(body) = request else { return };
            let Ok(api) = this.update(cx, |this, _| (this.api.clone(), this.rt.clone())) else { return };
            let read = api.1.spawn(async move { api.0.dispatch(crate::write::request_of(body)?).await });
            let answer = read.await.unwrap_or_else(|e| Err(GbError::other(e.to_string())));
            this.update(cx, |this, cx| {
                let Some(s) = this.rebase_tab(repo).and_then(|t| t.rebase.as_mut()).filter(|s| s.predict_seq == seq) else { return };
                s.prediction = match answer {
                    Ok(v) => prediction_view(&v),
                    Err(_) => PredictionView { pending: false, by_row: HashMap::new(), note: Some("Couldn't predict conflicts".to_string()) },
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Opens the editor: `branch`, checked out in the tab's worktree, onto `base`, rows preset as `preset` says. The open
    /// session is never silently replaced. While Start's write runs, the tab is only focused. An edited plan comes back
    /// as it is: for the same target quietly, for another with a toast to finish or cancel it first.
    pub(crate) fn open_rebase_editor(&mut self, opts: OpenRebase, cx: &mut Context<Self>) {
        // It takes the open file's place.
        let again = opts.clone();
        if self.ask_unsaved(move |v, cx| v.open_rebase_editor(again.clone(), cx), cx) {
            return;
        }
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let ctx = tab.write_target();
        let repo = tab.id;
        if let Some(open) = tab.rebase.as_mut() {
            let same = open.ctx.worktree == ctx.worktree && open.opened.same_target(&opts);
            let was = format!("{} onto {}", open.opened.branch, open.opened.base);
            if open.running {
                if !same {
                    self.show_toast(format!("Rebasing {was}: wait for it to finish"), cx);
                }
                return;
            }
            if dirty(&open.state) {
                open.view_open = true;
                if !same {
                    self.show_toast(format!("Finish or cancel the interactive rebase of {was} first"), cx);
                }
                cx.notify();
                return;
            }
        }
        if cfg!(test) {
            self.sent.borrow_mut().push(call("rebasePlan", json!({ "repo": crate::app::core_repo(repo), "worktree": ctx.worktree, "branch": opts.branch, "base": opts.base })));
            return;
        }
        let api = self.api.clone();
        let body = call(
            "rebasePlan",
            json!({ "repo": crate::app::core_repo(repo), "worktree": ctx.worktree, "branch": opts.branch, "base": opts.base }),
        );
        let read = self.rt.spawn(async move { api.dispatch(crate::write::request_of(body)?).await });
        cx.spawn(async move |this, cx| {
            let answer = read.await.unwrap_or_else(|e| Err(GbError::other(e.to_string())));
            this.update(cx, |this, cx| match answer {
                Err(e) => toast::show_with(
                    format!("Couldn't open the interactive rebase: {}", e.message),
                    toast::Options { error: true, ..Default::default() },
                    cx,
                ),
                Ok(plan) => this.show_rebase_plan(repo, ctx, opts, &plan, cx),
            })
            .ok();
        })
        .detach();
    }

    /// The plan's in: the session, and the view in the graph's place, with the sidebar away.
    pub(super) fn show_rebase_plan(
        &mut self,
        repo: u32,
        ctx: WriteCtx,
        opts: OpenRebase,
        plan: &Value,
        cx: &mut Context<Self>,
    ) {
        if plan["rows"].as_array().is_none_or(Vec::is_empty) {
            return self.show_toast(format!("{} has no commits to rebase onto {}", opts.branch, opts.base), cx);
        }
        let state = from_plan(plan, opts.preset.as_ref());
        let summary = cx.new(|cx| {
            TextInput::new(cx)
                .spell_check(true)
                .placeholder("Summary")
                .placeholder_color(crate::theme::wip_input_placeholder())
                .claim_escape()
                .claim_arrows()
                .emoji_completion(crate::ui::input::EmojiPick::Glyph)
        });
        let description = cx.new(|cx| {
            TextInput::multiline(cx)
                .spell_check(true)
                .placeholder("Description")
                .placeholder_color(crate::theme::wip_input_placeholder())
                .claim_escape()
                .claim_arrows()
                .emoji_completion(crate::ui::input::EmojiPick::Glyph)
        });
        cx.subscribe(&summary, move |this, _, e: &InputEvent, cx| this.rebase_message_event(repo, true, e, cx))
            .detach();
        cx.subscribe(&description, move |this, _, e: &InputEvent, cx| this.rebase_message_event(repo, false, e, cx))
            .detach();
        let focus = cx.focus_handle();
        let Some(tab) = self.rebase_tab(repo) else { return };
        let restore =
            tab.selected.and_then(|i| tab.graph.as_ref()?.rows.get(i)).map(|r| (r.id.to_string(), tab.parent));
        let colors = tab.lane_colors();
        // The editor takes the graph's place, and a row it selects shows in the details panel.
        tab.diff = None;
        tab.put_merge(None);
        tab.history = None;
        tab.rebase = Some(RebaseSession {
            ctx,
            opened: opts,
            state,
            prediction: PredictionView::default(),
            predicted_key: String::new(),
            predict_seq: 0,
            moved: None,
            editing: None,
            summary,
            description,
            running: false,
            view_open: true,
            colors,
            past: Vec::new(),
            future: Vec::new(),
            focus: focus.clone(),
            scroll: ScrollHandle::new(),
            row_drag: None,
            chip_drag: None,
            add_branch: None,
            expanded: None,
            more_open: None,
            stops: Default::default(),
            restore,
        });
        self.focus_next_frame = Some(focus);
        self.rebase_changed(cx);
        cx.notify();
    }

    /// The view goes; the graph's selection comes back.
    fn close_rebase_view(&mut self, repo: u32, cx: &mut Context<Self>) {
        let Some(tab) = self.rebase_tab(repo) else { return };
        let restore = tab.rebase.as_mut().and_then(|s| {
            s.view_open = false;
            s.add_branch = None;
            s.restore.take()
        });
        if let Some((sha, parent)) = restore {
            let at = tab.graph.as_ref().and_then(|g| g.by_sha.get(&sha).copied());
            let current = (tab.selected, tab.parent);
            if let Some(i) = at.filter(|i| (Some(*i), parent) != current) {
                self.select_against(i, parent, cx);
            }
        }
        let focus = self.focus.clone();
        self.focus_next_frame = Some(focus);
        cx.notify();
    }

    /// Cancel and Esc: an edited plan arms in place first.
    pub(super) fn cancel_rebase(&mut self, origin: Origin, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let repo = tab.id;
        let Some(s) = tab.rebase_shown() else { return };
        if dirty(&s.state) {
            let mut req =
                ArmRequest::danger("Click again to discard your rebase plan", "Discard your rebase plan?", "Discard");
            req.body = "The changes you made in the editor are lost.".into();
            let weak = cx.weak_entity();
            arm::request(
                req,
                origin,
                move |a, _, cx| {
                    if a.ok {
                        weak.update(cx, |v, cx| v.drop_rebase(repo, cx)).ok();
                    }
                },
                window,
                cx,
            );
            return;
        }
        self.drop_rebase(repo, cx);
    }

    fn drop_rebase(&mut self, repo: u32, cx: &mut Context<Self>) {
        self.close_rebase_view(repo, cx);
        if let Some(tab) = self.rebase_tab(repo) {
            tab.rebase = None;
        }
    }

    /// Start Rebase: back to the graph at once, where the commit panel shows the progress or the stop. RefMoved brings
    /// the editor back with Reload; a declined question or a failure, with the plan as it was.
    pub(crate) fn start_rebase(&mut self, origin: Origin, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let repo = tab.id;
        let Some(s) = tab.rebase_shown_mut() else { return };
        let g = grouping(&s.state.rows);
        if !problems(&s.state, &g).is_empty() {
            return;
        }
        let (rows, chips) = to_request(&s.state);
        let refs = update_refs(&s.state);
        let (ctx, branch, base, expect) =
            (s.ctx.clone(), s.state.branch.clone(), s.state.base.name.clone(), s.state.expect.clone());
        s.moved = None;
        s.editing = None;
        s.running = true;
        self.close_rebase_view(repo, cx);
        let (done_branch, done_base) = (branch.clone(), base.clone());
        let worktree = ctx.worktree.clone();
        let w = Write::new(&ctx, move |asked| {
            let mut params = json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "branch": branch, "base": base, "expect": expect, "rows": rows, "chips": chips, "confirm": { "autostash": asked.autostash } });
            if let Some(u) = refs {
                params["updateRefs"] = json!(u);
            }
            call("interactiveRebase", params)
        })
            .origin(origin)
            .on_success(move |this, out, cx| {
                if let Some(tab) = this.rebase_tab(repo) {
                    tab.rebase = None;
                }
                let warning = out["warning"].as_str().map(str::to_string);
                match out["status"].as_str() {
                    Some("done") | Some("upToDate") => {
                        let text = if out["status"] == "done" { format!("Rebased {done_branch} onto {done_base}") } else { format!("{done_branch} is unchanged") };
                        match warning {
                            Some(w) => toast::show_with(text, toast::Options { warning: true, detail: Some(w.into()), ..Default::default() }, cx),
                            None => toast::show(text, cx),
                        }
                    }
                    _ => this.toast_rebase_outcome(out, cx),
                }
                this.reload(repo, cx);
            })
            .handle(move |this, err, cx| {
                if err.kind != GbErrorKind::RefMoved {
                    return false;
                }
                if let Some(s) = this.rebase_tab(repo).and_then(|t| t.rebase.as_mut()) {
                    s.moved = Some(err.message.clone());
                }
                cx.notify();
                true
            })
            .on_end(move |this, ok, cx| {
                if ok {
                    return;
                }
                // Nothing was written: back to the editor, the plan as it was.
                if let Some(s) = this.rebase_tab(repo).and_then(|t| t.rebase.as_mut()) {
                    s.running = false;
                    s.view_open = true;
                    let focus = s.focus.clone();
                    this.focus_next_frame = Some(focus);
                }
                cx.notify();
            });
        self.write(w, cx);
    }

    /// Reload: the new plan, keeping what it can of the edited one. Undo can't go back past it.
    pub(super) fn reload_rebase(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let repo = tab.id;
        let Some(s) = tab.rebase_shown() else { return };
        let body = call(
            "rebasePlan",
            json!({ "repo": crate::app::core_repo(repo), "worktree": s.ctx.worktree, "branch": s.opened.branch, "base": s.opened.base }),
        );
        if cfg!(test) {
            self.sent.borrow_mut().push(body);
            return;
        }
        let api = self.api.clone();
        let read = self.rt.spawn(async move { api.dispatch(crate::write::request_of(body)?).await });
        cx.spawn(async move |this, cx| {
            let answer = read.await.unwrap_or_else(|e| Err(GbError::other(e.to_string())));
            this.update(cx, |this, cx| match answer {
                Err(e) => toast::show_with(
                    format!("Couldn't reload the plan: {}", e.message),
                    toast::Options { error: true, ..Default::default() },
                    cx,
                ),
                Ok(plan) => this.rebase_reloaded(repo, &plan, cx),
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn rebase_reloaded(&mut self, repo: u32, plan: &Value, cx: &mut Context<Self>) {
        if let Some(s) = self.rebase_tab(repo).and_then(|t| t.rebase.as_mut()) {
            let same_base = plan["baseOid"].as_str() == Some(s.state.base.oid.as_str());
            s.state = reload(&s.state, plan);
            s.past.clear();
            s.future.clear();
            s.moved = None;
            if !same_base {
                s.prediction = PredictionView::default();
            }
            // A message open on a commit the new plan doesn't have can't be finished: it goes.
            if s.editing.as_ref().is_some_and(|e| !s.state.rows.iter().any(|r| &r.oid == e)) {
                s.editing = None;
            }
        }
        self.rebase_changed(cx);
        cx.notify();
    }

    /// Sets `oids`' action, from the dropdown or the keys: Reword opens its message at once, as does a Squash of the
    /// bottom row that made it the Reword target; a refused one says why.
    /// True when it applied and opened no message editor.
    pub(super) fn rebase_action(
        &mut self,
        oids: Vec<String>,
        action: RowAction,
        opens: Option<String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(s) = self.tabs.get_mut(self.active).and_then(Tab::rebase_shown_mut) else { return false };
        let mut next = s.state.clone();
        let result = choose_action(&mut next, &oids, action);
        let moves_on = match result {
            Err(why) => {
                self.show_toast(why, cx);
                return false;
            }
            Ok(reword) => {
                s.edit(|st| *st = next);
                let open = reword.or(if action == RowAction::Reword { opens } else { None });
                let none = open.is_none();
                if let Some(oid) = open {
                    self.start_rebase_message(oid, cx);
                }
                none
            }
        };
        self.rebase_changed(cx);
        cx.notify();
        moves_on
    }

    /// A row's message opens in place, focused, the caret at the summary's end.
    pub(super) fn start_rebase_message(&mut self, oid: String, cx: &mut Context<Self>) {
        let Some(s) = self.tabs.get_mut(self.active).and_then(Tab::rebase_shown_mut) else { return };
        let g = grouping(&s.state.rows);
        let draft = crate::wip::Draft::of_message(&target_message(&s.state, &oid, &g));
        s.editing = Some(oid);
        let (summary, description) = (s.summary.clone(), s.description.clone());
        summary.update(cx, |i, cx| i.set_text(&draft.summary, cx));
        description.update(cx, |i, cx| i.set_text(&draft.description, cx));
        self.focus_next_frame = Some(summary.read(cx).focus.clone());
        cx.notify();
    }

    /// Only Save writes the plan: closing any other way leaves the previous message.
    pub(super) fn finish_rebase_message(&mut self, save: bool, cx: &mut Context<Self>) {
        let Some(s) = self.tabs.get_mut(self.active).and_then(Tab::rebase_shown_mut) else { return };
        let Some(oid) = s.editing.take() else { return };
        if save {
            let draft = crate::wip::Draft {
                summary: s.summary.read(cx).text().to_string(),
                description: s.description.read(cx).text().to_string(),
            };
            let text = draft.message();
            s.edit(|st| edit_message(st, &oid, &text));
        }
        let focus = s.focus.clone();
        self.focus_next_frame = Some(focus);
        self.rebase_changed(cx);
        cx.notify();
    }

    fn rebase_message_event(&mut self, repo: u32, is_summary: bool, e: &InputEvent, cx: &mut Context<Self>) {
        let Some(s) = self.rebase_tab(repo).and_then(|t| t.rebase.as_ref()) else { return };
        let (summary, description) = (s.summary.clone(), s.description.clone());
        match e {
            InputEvent::Submit { ctrl: true, .. } => self.finish_rebase_message(true, cx),
            InputEvent::Submit { ctrl: false, .. } | InputEvent::Arrow { down: true, .. } if is_summary => {
                let focus = description.read(cx).focus.clone();
                description.update(cx, |i, cx| {
                    i.buffer.move_to(0);
                    cx.notify();
                });
                self.focus_next_frame = Some(focus);
                cx.notify();
            }
            InputEvent::Arrow { down: false, shift } if is_summary => {
                summary.update(cx, |i, cx| i.arrow_home(*shift, cx))
            }
            InputEvent::Arrow { down: false, .. } if !is_summary => {
                let at = summary.read(cx).text().len();
                let focus = summary.read(cx).focus.clone();
                summary.update(cx, |i, cx| {
                    i.buffer.move_to(at);
                    cx.notify();
                });
                self.focus_next_frame = Some(focus);
                cx.notify();
            }
            InputEvent::Escape => self.finish_rebase_message(false, cx),
            _ => {}
        }
    }

    /// The selection moved: what it's about shows in the details panel.
    pub(super) fn rebase_select(&mut self, oid: &str, shift: bool, ctrl: bool, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let shown = tab.selected.and_then(|i| tab.graph.as_ref()?.rows.get(i)).map(|r| r.id.to_string());
        let Some(s) = tab.rebase_shown_mut() else { return };
        let before = s.state.selected.clone();
        select(&mut s.state, oid, shift, ctrl);
        let changed = s.state.selected != before;
        let focus = focus_of(&s.state, &before, shown.as_deref());
        if changed
            && !s.state.selected.is_empty()
            && let Some(oid) = focus
        {
            self.rebase_inspect(&oid, cx);
        }
        cx.notify();
    }

    fn rebase_inspect(&mut self, oid: &str, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let at = tab.graph.as_ref().and_then(|g| g.by_sha.get(oid).copied());
        if let Some(i) = at.filter(|i| tab.selected != Some(*i)) {
            self.select(i, cx);
        }
    }

    /// A click on the base row: no row selected, the base in the details panel.
    pub(super) fn rebase_inspect_base(&mut self, cx: &mut Context<Self>) {
        let Some(s) = self.tabs.get_mut(self.active).and_then(Tab::rebase_shown_mut) else { return };
        s.state.selected.clear();
        s.state.anchor = None;
        let oid = s.state.base.oid.clone();
        self.rebase_inspect(&oid, cx);
        cx.notify();
    }

    /// The editor's keys, before the app's own: none of them while typing in the message editor.
    pub(super) fn rebase_key(&mut self, k: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if crate::ui::input::is_typing(window) {
            return false;
        }
        let Some(s) = self.tabs.get(self.active).and_then(Tab::rebase_shown) else { return false };
        let state = &s.state;
        let m = &k.modifiers;
        let ctrl = m.control || m.platform;
        match k.key.as_str() {
            "up" | "down" => {
                let down = k.key == "down";
                if ctrl {
                    self.with_rebase(cx, |s, _| s.edit(|st| move_selected(st, down)));
                } else {
                    let at = state
                        .selected
                        .last()
                        .or(state.anchor.as_ref())
                        .and_then(|o| state.rows.iter().position(|r| r.oid == *o));
                    let n = state.rows.len() as i64;
                    // Nothing selected: either arrow starts at the top, as the web's.
                    let next = match at {
                        Some(i) => (i as i64 + if down { 1 } else { -1 }).clamp(0, n - 1),
                        None => 0,
                    };
                    if let Some(oid) = state.rows.get(next as usize).map(|r| r.oid.clone()) {
                        self.rebase_select(&oid, m.shift, false, cx);
                    }
                }
                true
            }
            "enter" if !ctrl && state.selected.len() == 1 => {
                let oid = state.selected[0].clone();
                self.start_rebase_message(oid, cx);
                true
            }
            key if !ctrl && !m.alt && !state.selected.is_empty() => {
                let Some(action) = RowAction::of_key(&key.to_lowercase()) else { return false };
                let oids = state.selected.clone();
                let opens = (oids.len() == 1).then(|| oids[0].clone());
                let after = oids
                    .last()
                    .and_then(|last| state.rows.iter().position(|r| r.oid == *last))
                    .and_then(|i| state.rows.get(i + 1))
                    .map(|r| r.oid.clone());
                // The key then moves on to the row after the last selected one (none: stays), so `d d` drops two.
                if self.rebase_action(oids, action, opens, cx)
                    && let Some(oid) = after
                {
                    self.rebase_select(&oid, false, false, cx);
                }
                true
            }
            _ => false,
        }
    }

    /// The press drags: the root sends it here, for a row or a chip.
    pub(crate) fn on_rebase_drag(&mut self, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let Some(s) = tab.rebase.as_mut().filter(|s| s.view_open) else { return };
        if s.row_drag.is_none() && s.chip_drag.is_none() {
            return;
        }
        if e.pressed_button != Some(MouseButton::Left) {
            s.row_drag = None;
            s.chip_drag = None;
            cx.notify();
            return;
        }
        if let Some(d) = s.row_drag.as_mut() {
            let dy = (e.position.y - d.start.y).as_f32();
            let dx = (e.position.x - d.start.x).as_f32();
            if !d.active && (dx * dx + dy * dy).sqrt() < DRAG_THRESHOLD {
                return;
            }
            d.active = true;
            d.dy = dy;
            d.to = group_target(&d.heights, &d.group, d.from, dy);
            cx.notify();
        }
        if let Some(d) = s.chip_drag.as_mut() {
            let (dx, dy) = ((e.position.x - d.start.x).as_f32(), (e.position.y - d.start.y).as_f32());
            if !d.active && (dx * dx + dy * dy).sqrt() < DRAG_THRESHOLD {
                return;
            }
            d.active = true;
            d.at = e.position;
            let oids: Vec<String> = s.state.rows.iter().map(|r| r.oid.clone()).collect();
            let ui = crate::ui::Ui::get(cx);
            let over =
                oids.into_iter().find(|o| ui.anchor(&format!("irow:{o}")).is_some_and(|b| b.contains(&e.position)));
            d.over = over;
            cx.notify();
        }
    }

    /// Esc during a row's or a chip's drag: the plan stays as it was.
    pub(crate) fn cancel_rebase_drag(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(s) = self.tabs.get_mut(self.active).and_then(|t| t.rebase.as_mut()).filter(|s| s.view_open) else {
            return false;
        };
        let row = s.row_drag.as_ref().is_some_and(|d| d.active);
        let chip = s.chip_drag.as_ref().is_some_and(|d| d.active);
        if !row && !chip {
            return false;
        }
        s.row_drag = None;
        s.chip_drag = None;
        cx.notify();
        true
    }

    /// The release: a drag lands, a press that didn't drag is a click.
    pub(crate) fn end_rebase_drag(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let Some(s) = tab.rebase.as_mut().filter(|s| s.view_open) else { return };
        if let Some(d) = s.row_drag.take() {
            cx.notify();
            if d.active {
                // A scattered group dropped where it was still closes up.
                if d.to != d.home || d.group.len() > 1 {
                    let (oids, to) = (d.oids, d.to);
                    self.with_rebase(cx, |s, _| s.edit(|st| move_rows(st, &oids, to)));
                }
            } else {
                self.rebase_select(&d.oid, d.shift, d.ctrl, cx);
            }
            return;
        }
        if let Some(d) = s.chip_drag.take() {
            cx.notify();
            if d.active
                && let Some(over) = d.over
            {
                let branch = d.branch;
                self.with_rebase(cx, |s, _| s.edit(|st| move_chip(st, &branch, &over)));
            }
        }
    }

    /// The menu of a chip: Delete branch, armed in place; Remove from this plan's changes or Restore; Copy branch name.
    pub(super) fn rebase_chip_rows(&self, branch: &str, this: &WeakEntity<GitVolt>) -> Vec<MenuRow> {
        let mut manage = Vec::new();
        let chip = self
            .tabs
            .get(self.active)
            .and_then(Tab::rebase_shown)
            .and_then(|s| chip_view(&s.state).into_iter().find(|c| c.branch == branch))
            .filter(|c| c.locked.is_none());
        if let Some(c) = &chip {
            let change = chip_change(c);
            if change != ChipChange::Deleted {
                let added = change == ChipChange::Added;
                let (weak, b) = (this.clone(), branch.to_string());
                let tooltip = if added {
                    format!("Don't create {branch}")
                } else {
                    format!("Delete {branch} once the rebase completes")
                };
                manage.push(MenuRow::action(
                    "irebase.chip.delete",
                    "Delete branch",
                    "trash-2",
                    tooltip,
                    move |window, cx| {
                        let label = if added {
                            format!("Click again to drop {b}")
                        } else {
                            format!("Click again to delete {b}")
                        };
                        let mut req = ArmRequest::danger(label, format!("Delete {b}?"), "Delete");
                        req.body =
                            if added { "It is not created." } else { "It is deleted once the rebase completes." }
                                .into();
                        let (weak, b) = (weak.clone(), b.clone());
                        arm::request(
                            req,
                            Origin::current(cx),
                            move |a, _, cx| {
                                if a.ok {
                                    weak.update(cx, |v, cx| v.with_rebase(cx, |s, _| s.edit(|st| delete_chip(st, &b))))
                                        .ok();
                                }
                            },
                            window,
                            cx,
                        );
                    },
                ));
            }
            let revert = |label: String, tooltip: String| {
                let (weak, b) = (this.clone(), branch.to_string());
                MenuRow::action("irebase.chip.revert", label, "rotate-ccw", tooltip, move |_, cx| {
                    let b = b.clone();
                    weak.update(cx, |v, cx| v.with_rebase(cx, |s, _| s.edit(|st| revert_chip(st, &b)))).ok();
                })
            };
            if change == ChipChange::Deleted {
                manage.push(revert("Restore".to_string(), format!("Keep {branch}: it isn't deleted")));
            } else if change == ChipChange::Moved {
                manage.push(revert(
                    "Remove from this plan's changes".to_string(),
                    format!("Put {branch} back on {}", c.origin.as_deref().map(short).unwrap_or_default()),
                ));
            }
        }
        let name = branch.to_string();
        let copy = vec![MenuRow::action(
            "irebase.chip.copy",
            "Copy branch name",
            "copy",
            format!("Copy \"{branch}\""),
            move |_, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(name.clone()));
                toast::show("Copied", cx);
            },
        )];
        crate::ui::menu::grouped(vec![manage, copy])
    }
}
