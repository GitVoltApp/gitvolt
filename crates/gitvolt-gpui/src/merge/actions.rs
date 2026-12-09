//! The merge tool's GitVolt handlers: reading and colouring a conflict, ticks and steps, Save and resolve, a stale file.

use super::model::{
    CheckState, ConflictFile, Picks, Side, build_output, empty_picks, eol_text, side_state, take_all, unpicked_count,
};
use super::{COLOUR_CHUNK, Loaded, MergeTool, SWITCH_WAIT, is_conflict};
use crate::app::{GitVolt, KeyArea, Tab};
use crate::details::{FileChange, Origin};
use crate::diff::model::Side as Lines;
use crate::diff::textmate::{Span as TmSpan, Tokenizer};
use crate::ui::arm::{self, ArmRequest, Origin as ArmOrigin, Tone};
use crate::ui::popover::{self, Choice, ChoiceRequest};
use crate::ui::toast;
use crate::wip::Which;
use crate::write::{Write, WriteCtx, call};
use gitvolt_core::api::Request;
use gitvolt_core::error::{GbError, GbErrorKind};
use gpui::*;
use serde_json::{Value, json};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

fn colour_pieces(
    path: &str,
    text: String,
    lines: Arc<Lines>,
    tx: tokio::sync::mpsc::UnboundedSender<Vec<Vec<TmSpan>>>,
    stop: Arc<std::sync::atomic::AtomicU64>,
    generation: u64,
) {
    let Some(lang) = crate::diff::language::highlight_language(path, &text) else { return };
    let Some(mut tokenizer) = Tokenizer::new(lang) else { return };
    let raw: Vec<&str> = text.split('\n').collect();
    let mut at = 0;
    while at < raw.len() {
        if stop.load(std::sync::atomic::Ordering::Relaxed) != generation {
            return;
        }
        let end = (at + COLOUR_CHUNK).min(raw.len());
        let Some(spans) = tokenizer.lines(&raw[at..end]) else { return };
        if tx.send(lines.mapped_spans(at, spans)).is_err() {
            return;
        }
        at = end;
    }
}

impl GitVolt {
    fn merge_tab(&mut self, repo: u32) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.id == repo)
    }

    /// Runs `f` on the shown tool of the active tab.
    pub(super) fn with_merge(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut MergeTool, &mut Context<Self>)) {
        if let Some(m) = self.tabs.get_mut(self.active).and_then(Tab::merge_shown_mut) {
            f(m, cx);
            cx.notify();
        }
    }

    /// The conflicted file just opened: its conflict read, the previous file's tool up meanwhile for a moment.
    pub(crate) fn read_conflict(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let Some(diff) = tab.diff.as_ref() else { return };
        let Origin::Wip { worktree, .. } = &diff.file.origin else { return };
        let (repo, worktree, path) = (tab.id, worktree.clone(), diff.file.path.to_string());
        if tab.merge.as_ref().is_some_and(|m| m.path == path && m.worktree == worktree) {
            return;
        }
        self.read_conflict_again(repo, worktree, path, true, cx);
    }

    /// Reads `path`'s conflict and shows it; `wait`: what's on screen stays for `SWITCH_WAIT` first.
    pub(super) fn read_conflict_again(
        &mut self,
        repo: u32,
        worktree: String,
        path: String,
        wait: bool,
        cx: &mut Context<Self>,
    ) {
        self.merge_generation += 1;
        let generation = self.merge_generation;
        let has_old = self.merge_tab(repo).is_some_and(|t| t.merge.is_some());
        if !wait || !has_old {
            if let Some(tab) = self.merge_tab(repo) {
                let kept = tab
                    .merge
                    .as_ref()
                    .filter(|m| m.path == path && m.worktree == worktree)
                    .and_then(|m| Some((m.file()?.clone(), m.picks.clone(), m.dirty())));
                let mut loading = MergeTool::loading(worktree.clone(), path.clone());
                loading.generation = generation;
                loading.kept = kept;
                tab.put_merge(Some(loading));
            }
        } else {
            let (w, p) = (worktree.clone(), path.clone());
            let timer = cx.background_executor().timer(SWITCH_WAIT);
            cx.spawn(async move |this, cx| {
                timer.await;
                this.update(cx, |this, cx| {
                    if this.merge_generation != generation {
                        return;
                    }
                    let Some(tab) = this.merge_tab(repo) else { return };
                    if tab.merge.as_ref().is_none_or(|m| m.path != p || m.worktree != w) {
                        let mut loading = MergeTool::loading(w.clone(), p.clone());
                        loading.generation = generation;
                        tab.put_merge(Some(loading));
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        }
        let api = self.api.clone();
        let (w, p) = (worktree.clone(), path.clone());
        let read = self.rt.spawn(async move {
            api.dispatch(Request::ConflictFile { repo: crate::app::core_repo(repo), worktree: w, path: p }).await
        });
        cx.spawn(async move |this, cx| {
            let answer = read.await.unwrap_or_else(|e| Err(GbError::other(e.to_string())));
            this.update(cx, |this, cx| {
                if this.merge_generation != generation {
                    return;
                }
                this.adopt_conflict(repo, worktree, path, answer, cx);
            })
            .ok();
        })
        .detach();
    }

    /// The conflict's in: the tool shows it. Ticks that were kept for the same conflict stay.
    fn adopt_conflict(
        &mut self,
        repo: u32,
        worktree: String,
        path: String,
        answer: Result<Value, GbError>,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.merge_tab(repo) else { return };
        let same_file = tab.merge.as_ref().filter(|m| m.path == path && m.worktree == worktree);
        let kept =
            same_file.and_then(|m| m.kept.clone().or_else(|| Some((m.file()?.clone(), m.picks.clone(), m.dirty()))));
        let generation = self.merge_generation;
        let Some(tab) = self.merge_tab(repo) else { return };
        match answer {
            Err(e) => {
                let mut failed = MergeTool::loading(worktree, path);
                failed.loaded = Loaded::Failed(e.message);
                failed.generation = generation;
                tab.put_merge(Some(failed));
            }
            Ok(v) => {
                let Some(file) = ConflictFile::of(&v) else {
                    let mut gone = MergeTool::loading(worktree, path.clone());
                    gone.loaded = Loaded::Ready(None);
                    gone.generation = generation;
                    tab.put_merge(Some(gone));
                    if kept.is_some_and(|k| k.2) {
                        self.show_toast(format!("{path} isn't conflicted any more: your merge of it was dropped"), cx);
                    }
                    cx.notify();
                    return;
                };
                let (mut picks, mut dropped) = (empty_picks(&file.segments), false);
                if let Some((old, old_picks, dirty)) = kept {
                    if old.segments == file.segments {
                        picks = old_picks;
                    } else if dirty {
                        dropped = true;
                    }
                }
                let base = file.base.clone();
                let file = Rc::new(file);
                let tool = MergeTool::build(file.clone(), picks, base, generation, worktree, cx);
                let Some(tab) = self.merge_tab(repo) else { return };
                tab.put_merge(Some(tool));
                tab.keys = KeyArea::Diff;
                if dropped {
                    self.show_toast(format!("The conflict in {path} changed: your merge of it was dropped"), cx);
                }
                self.colour_merge(repo, generation, cx);
            }
        }
        cx.notify();
    }

    /// A new theme's token colours for the tool on `repo`'s tab.
    pub(crate) fn recolour_merge(&mut self, repo: u32, cx: &mut Context<Self>) {
        let Some(generation) = self.merge_tab(repo).and_then(|t| t.merge.as_ref()).map(|m| m.generation) else {
            return;
        };
        self.merge_generation += 1;
        self.colour_merge(repo, generation, cx);
    }

    /// Colours the panes and the output, from their tops.
    pub(super) fn colour_merge(&mut self, repo: u32, generation: u64, cx: &mut Context<Self>) {
        for i in 0..3 {
            self.colour_merge_view(repo, generation, i, cx);
        }
    }

    fn colour_merge_view(&mut self, repo: u32, generation: u64, index: usize, cx: &mut Context<Self>) {
        let Some(tool) = self.merge_tab(repo).and_then(|t| t.merge.as_mut()) else { return };
        if index >= tool.editor_count() {
            return;
        }
        let path = tool.path.clone();
        let text = if index < 2 {
            tool.panes[index].data.text.clone()
        } else {
            tool.output.as_ref().map_or(String::new(), |o| o.edit.buffer.text.to_string())
        };
        let recolour = tool.output.as_ref().map_or(0, |o| o.recolour);
        let lines = tool.view(index).lines.clone();
        let stop = self.merge_colour_stop.clone();
        let token = self.merge_generation;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        self.rt.spawn_blocking(move || colour_pieces(&path, text, lines, tx, stop, token));
        self.merge_colour_stop.store(token, std::sync::atomic::Ordering::Relaxed);
        cx.spawn(async move |this, cx| {
            let mut at = 0;
            while let Some(piece) = rx.recv().await {
                let live = this.update(cx, |this, cx| {
                    let Some(tool) =
                        this.merge_tab(repo).and_then(|t| t.merge.as_mut()).filter(|m| m.generation == generation)
                    else {
                        return false;
                    };
                    if index >= tool.editor_count()
                        || (index == 2 && tool.output.as_ref().is_none_or(|o| o.recolour != recolour))
                    {
                        return false;
                    }
                    let list = &mut tool.view_mut(index).colours;
                    match list.get_mut(at) {
                        Some(slot) => *slot = Arc::new(piece),
                        None => list.push(Arc::new(piece)),
                    }
                    at += 1;
                    cx.notify();
                    true
                });
                if !matches!(live, Ok(true)) {
                    return;
                }
            }
        })
        .detach();
    }

    /// The output's text changed: find's count in it at once, its colours once typing pauses.
    pub(crate) fn merge_output_changed(&mut self, cx: &mut Context<Self>) {
        self.find_after_merge_edit(cx);
        self.merge_colour_after_edit(cx);
    }

    /// Typing done: the output's colours, once it pauses.
    fn merge_colour_after_edit(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let repo = tab.id;
        let Some(tool) = tab.merge_shown_mut() else { return };
        let generation = tool.generation;
        let Some(o) = tool.output.as_mut() else { return };
        o.recolour += 1;
        let at = o.recolour;
        let timer = cx.background_executor().timer(Duration::from_millis(120));
        cx.spawn(async move |this, cx| {
            timer.await;
            this.update(cx, |this, cx| {
                let current = this
                    .merge_tab(repo)
                    .and_then(|t| t.merge.as_ref())
                    .and_then(|m| m.output.as_ref())
                    .map(|o| o.recolour);
                if current == Some(at) {
                    this.colour_merge_view(repo, generation, 2, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// `next` as the picks, its colours following.
    fn merge_apply(&mut self, next: Picks, cx: &mut Context<Self>) {
        self.with_merge(cx, |m, _| {
            m.apply(next);
        });
        self.merge_output_changed(cx);
    }

    pub(super) fn merge_toggle(&mut self, id: u32, side: Side, line: Option<usize>, cx: &mut Context<Self>) {
        self.with_merge(cx, |m, _| {
            m.toggle(id, side, line);
        });
        self.merge_output_changed(cx);
    }

    pub(crate) fn merge_take_all(&mut self, side: Side, cx: &mut Context<Self>) {
        let Some(m) = self.tabs.get(self.active).and_then(Tab::merge_shown) else { return };
        let Some(file) = m.file().cloned() else { return };
        let on = side_state(&file.segments, &m.picks, side) != CheckState::All;
        let next = take_all(&m.picks, &file.segments, side, on);
        self.merge_apply(next, cx);
    }

    /// F7 or an arrow: the keyboard goes in the output too.
    pub(crate) fn merge_step(&mut self, forward: bool, cx: &mut Context<Self>) {
        let mut focus = None;
        self.with_merge(cx, |m, _| {
            if m.step(forward) {
                focus = m.output.as_ref().map(|o| o.edit.focus.clone());
            }
        });
        if focus.is_some() {
            self.focus_next_frame = focus;
        }
    }

    /// Ctrl+S or the button: saves and marks the file resolved. A region with nothing picked or typed arms it
    /// first, a stale save asks.
    pub(crate) fn merge_save(&mut self, confirmed: bool, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let repo = tab.id;
        let Some(tool) = tab.merge_shown_mut() else { return };
        if tool.saving || tool.base.is_none() {
            return;
        }
        let (Some(file), Some(o)) = (tool.file().cloned(), tool.output.as_ref()) else { return };
        let n = unpicked_count(&file.segments, &tool.picks, &o.edited);
        if n > 0 && !confirmed {
            let (word, have) = if n == 1 { ("conflict", "1 conflict is") } else { ("conflicts", "") };
            let body = if n == 1 {
                format!("{have} still unresolved (nothing picked or typed): it will be saved empty.")
            } else {
                format!("{n} conflicts are still unresolved (nothing picked or typed): they will be saved empty.")
            };
            let mut req = ArmRequest::new(
                Tone::Warn,
                format!("Click again to save with {n} unresolved {word}"),
                "Mark resolved with unresolved conflicts?",
                "Mark resolved anyway",
            );
            req.body = body.clone().into();
            req.caption = Some(body.into());
            let this = cx.weak_entity();
            self.with_window(cx, move |window, cx| {
                let origin = ArmOrigin::Control { key: "merge-save".into(), cover: None, grow_right: Some(false) };
                arm::request(
                    req,
                    origin,
                    move |a, _, cx| {
                        this.update(cx, |v, cx| {
                            if a.ok {
                                v.merge_save(true, cx);
                            } else {
                                v.merge_after_save = None;
                            }
                        })
                        .ok();
                    },
                    window,
                    cx,
                );
            });
            return;
        }
        let built = build_output(&file.segments, &tool.picks, eol_text(&file.eol)).0;
        let text = o.text_to_save(&built);
        let base = tool.base.clone();
        let (worktree, path) = (tool.worktree.clone(), tool.path.clone());
        tool.saving = true;
        cx.notify();
        self.send_merge_save(repo, worktree, path, text, base, cx);
    }

    fn send_merge_save(
        &mut self,
        repo: u32,
        worktree: String,
        path: String,
        text: String,
        base: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let ctx = WriteCtx { repo, worktree: worktree.clone() };
        let (send_path, send_worktree) = (path.clone(), worktree.clone());
        let (done_path, stale_path, stale_worktree, stale_text) = (path.clone(), path, worktree, text.clone());
        let w = Write::new(&ctx, move |asked| call("resolveFile", json!({ "repo": crate::app::core_repo(repo), "worktree": send_worktree, "path": send_path, "resolution": { "kind": "text", "text": text }, "base": base, "confirmMarkers": asked.markers, "confirmDiscard": asked.discard })))
            .on_success(move |this, out, cx| {
                this.toast_submodule_behind(out, cx);
                this.merge_left_resolved(repo, Some(done_path.clone()), cx);
                this.reload(repo, cx);
                if let Some((_, go)) = this.merge_after_save.take() {
                    go(this, cx);
                }
            })
            .handle(move |this, err, cx| {
                if err.kind != GbErrorKind::Stale {
                    return false;
                }
                this.merge_ask_stale(repo, stale_worktree.clone(), stale_path.clone(), stale_text.clone(), err.message.clone(), cx);
                true
            })
            .on_end(move |this, ok, cx| {
                if !ok {
                    this.merge_after_save = None;
                }
                if let Some(m) = this.merge_tab(repo).and_then(|t| t.merge.as_mut()) {
                    m.saving = false;
                }
                cx.notify();
            });
        self.write(w, cx);
    }

    /// The file changed on disk since the work began: Reload rebuilds from it (the ticks stay while the conflict
    /// is the same, hand edits go); Overwrite re-reads only the base and sends the same text.
    fn merge_ask_stale(
        &mut self,
        repo: u32,
        worktree: String,
        path: String,
        text: String,
        title: String,
        cx: &mut Context<Self>,
    ) {
        let this = cx.weak_entity();
        let arm_label = format!("Click again to overwrite {path} with your merge");
        let req = ChoiceRequest {
            title: title.into(),
            body: Some("Reload it from disk (your ticks stay while the conflict is the same; hand edits are lost), or overwrite it with your merge.".into()),
            note: None,
            choices: vec![Choice { id: "reload".into(), label: "Reload from disk".into(), primary: true, ..Default::default() }, Choice { id: "overwrite".into(), label: "Overwrite".into(), danger: true, arm: Some(arm_label.into()), ..Default::default() }],
        };
        self.with_window(cx, move |window, cx| {
            popover::ask_choice(
                req,
                None,
                move |pick, _, cx| {
                    let (w, p, t) = (worktree.clone(), path.clone(), text.clone());
                    this.update(cx, |v, cx| match pick.as_deref() {
                        Some("reload") => v.read_conflict_again(repo, w, p, false, cx),
                        Some("overwrite") => v.merge_overwrite(repo, w, p, t, cx),
                        _ => {}
                    })
                    .ok();
                },
                window,
                cx,
            );
        });
    }

    fn merge_overwrite(&mut self, repo: u32, worktree: String, path: String, text: String, cx: &mut Context<Self>) {
        if cfg!(test) {
            self.sent.borrow_mut().push(call("conflictFile", json!({ "path": path })));
            return;
        }
        let api = self.api.clone();
        let (w, p) = (worktree.clone(), path.clone());
        let read = self.rt.spawn(async move {
            api.dispatch(Request::ConflictFile { repo: crate::app::core_repo(repo), worktree: w, path: p }).await
        });
        cx.spawn(async move |this, cx| {
            let now = read.await.unwrap_or_else(|e| Err(GbError::other(e.to_string())));
            this.update(cx, |this, cx| {
                let now = match now {
                    Ok(v) => ConflictFile::of(&v),
                    Err(e) => return this.show_toast(format!("Couldn't re-read {path}: {}", e.message), cx),
                };
                let Some(now) = now else {
                    this.show_toast(format!("{path} isn't conflicted any more"), cx);
                    return this.read_conflict_again(repo, worktree, path, false, cx);
                };
                let Some(base) = now.base.clone() else {
                    this.show_toast(format!("{path} was deleted on disk"), cx);
                    if let Some(m) = this.merge_tab(repo).and_then(|t| t.merge.as_mut()) {
                        m.base = None;
                    }
                    return cx.notify();
                };
                if let Some(m) = this.merge_tab(repo).and_then(|t| t.merge.as_mut()) {
                    m.base = Some(base.clone());
                    m.saving = true;
                }
                this.send_merge_save(repo, worktree, path, text, Some(base), cx);
            })
            .ok();
        })
        .detach();
    }

    /// A non-text conflict's button, or a row's: one resolution, with `conflictFile`'s base when there's one.
    pub(crate) fn resolve_file(
        &mut self,
        ctx: &WriteCtx,
        path: String,
        kind: &'static str,
        base: Option<String>,
        origin: ArmOrigin,
        cx: &mut Context<Self>,
    ) {
        let (repo, worktree) = (ctx.repo, ctx.worktree.clone());
        let (done_path, stale_path) = (path.clone(), path.clone());
        let w = Write::new(ctx, move |asked| call("resolveFile", json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "path": path, "resolution": { "kind": kind }, "base": base, "confirmMarkers": asked.markers, "confirmDiscard": asked.discard })))
            .origin(origin)
            .on_success(move |this, out, cx| {
                this.toast_submodule_behind(out, cx);
                this.merge_left_resolved(repo, Some(done_path.clone()), cx);
                this.reload(repo, cx);
            })
            .handle(move |this, err, cx| {
                if err.kind != GbErrorKind::Stale {
                    return false;
                }
                this.show_toast(err.message.clone(), cx);
                let open = this.merge_tab(repo).and_then(|t| t.merge.as_ref()).filter(|m| m.path == stale_path).map(|m| m.worktree.clone());
                if let Some(worktree) = open {
                    this.read_conflict_again(repo, worktree, stale_path.clone(), false, cx);
                }
                true
            })
            .on_end(move |this, _, cx| {
                if let Some(m) = this.merge_tab(repo).and_then(|t| t.merge.as_mut()) {
                    m.busy = false;
                }
                cx.notify();
            });
        if let Some(m) = self.merge_tab(repo).and_then(|t| t.merge.as_mut()) {
            m.busy = true;
        }
        self.write(w, cx);
    }

    fn toast_submodule_behind(&mut self, out: &Value, cx: &mut Context<Self>) {
        if let (Some(path), Some(head), Some(taken)) =
            (out["path"].as_str(), out["head"].as_str(), out["taken"].as_str())
        {
            let short = |s: &str| s.chars().take(crate::model::SHORT_SHA).collect::<String>();
            toast::show_with(
                format!(
                    "Submodule {path} is still checked out at {}: update it to {} before committing",
                    short(head),
                    short(taken)
                ),
                toast::Options { error: true, ..Default::default() },
                cx,
            );
        }
    }

    /// The open file was resolved: here, from a row's menu, a non-text prompt's buttons or a save. The tool moves
    /// to the next conflicted file of the worktree, or closes when none is left. `gone`: the write's answer
    /// said so; without it, the lists held say whether the file's still conflicted.
    pub(crate) fn merge_left_resolved(&mut self, repo: u32, gone: Option<String>, cx: &mut Context<Self>) {
        let Some(tab) = self.merge_tab(repo) else { return };
        let Some(diff) = tab.diff.as_ref().filter(|d| is_conflict(&d.file)) else { return };
        let open_path = diff.file.path.to_string();
        let Some(files) = tab.files.as_ref().filter(|f| f.wip.is_some()) else { return };
        let conflicted = files.section_files(Which::Conflicted);
        if gone.as_deref() != Some(open_path.as_str()) && conflicted.iter().any(|f| f.path.as_ref() == open_path) {
            return;
        }
        let rest: Vec<&FileChange> = conflicted.iter().filter(|f| f.path.as_ref() != open_path).collect();
        let next = rest.iter().find(|f| f.path.as_ref() > open_path.as_str()).or(rest.first()).map(|f| (*f).clone());
        // Resolved: its place goes with it.
        if let Some(m) = tab.merge.take() {
            tab.merge_views.remove(&m.key());
        }
        match next {
            Some(file) => {
                tab.diff = Some(crate::diff::view::DiffState::carrying(file.clone(), tab.diff.as_ref()));
                let at = tab
                    .files
                    .as_ref()
                    .and_then(|f| f.changes.iter().position(|c| c.path == file.path && c.origin == file.origin));
                if let (Some(i), Some(files)) = (at, tab.files.as_mut()) {
                    files.cursor = Some(crate::details::Cursor::File(i));
                }
                self.read_contents(false, cx);
            }
            None => {
                tab.diff = None;
                if tab.keys == KeyArea::Diff {
                    tab.keys = KeyArea::Files;
                }
                if let Some(files) = tab.files.as_mut() {
                    files.cursor = None;
                }
            }
        }
        cx.notify();
    }

    /// The Copy of a pane, or of the output.
    pub(crate) fn merge_selected_text(&self) -> Option<String> {
        let m = self.tabs.get(self.active)?.merge_shown()?;
        // The editor last pressed in: each keeps its own selection, as Monaco's do.
        if let Some(p) = m.panes.get(m.last_pressed) {
            return p.selected_text();
        }
        let o = m.output.as_ref()?;
        (!o.edit.buffer.sel.is_empty()).then(|| o.edit.buffer.selected().to_string())
    }

    /// A pane's Copy with nothing selected (`emptySelectionClipboard`): the caret's line.
    pub(crate) fn merge_caret_line(&self) -> Option<String> {
        let tab = self.tabs.get(self.active)?;
        let m = tab.merge_shown().filter(|_| tab.keys == crate::app::KeyArea::Diff)?;
        m.panes.get(m.last_pressed)?.caret_line()
    }
}
