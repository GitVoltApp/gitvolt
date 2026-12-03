//! The working copy, edited in place (`ui/src/diff/workingCopy.ts`): the new side of a WIP diff and File View
//! of a working file take the keyboard. A plain editor on the text field's `Buffer`: caret, selection, typing,
//! undo, save behind the hash it loaded, the dirty mark, and the question on leaving unsaved.

use super::view::{DiffData, DiffState, ViewKind};
use crate::app::GitVolt;
use crate::details::Origin;
use crate::ui::input::{self, Buffer, EditKind};
use crate::ui::popover::{self, Choice, ChoiceRequest};
use crate::write::{Write, WriteCtx, call};
use gitvolt_core::error::GbErrorKind;
use gpui::*;
use ropey::Rope;
use serde_json::{Value, json};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

pub(crate) struct EditState {
    pub(crate) buffer: Buffer,
    /// The loaded bytes' hash: a save goes through only if the file still has it.
    base: String,
    /// The text as loaded: what it's dirty against.
    loaded: Rope,
    /// The file ends its lines with CRLF: a save writes them so. As Monaco, one kind per file.
    crlf: bool,
    old_text: Option<String>,
    pub(crate) focus: FocusHandle,
    worktree: String,
    /// The column Up and Down keep.
    pub(crate) want_col: Option<usize>,
    /// Colours follow typing after a breath.
    recolour: u64,
    /// The diff `after_edit` last built and the text it built it of: the next keystroke's starts from them. Weak, so its
    /// address can't go to another diff while this is kept.
    built: Option<(std::sync::Weak<DiffData>, Rope)>,
}

impl EditState {
    pub(crate) fn new(text: &str, old_text: Option<String>, base: String, worktree: String, cx: &mut App) -> Self {
        let crlf = text.contains("\r\n") && text.matches("\r\n").count() * 2 >= text.matches('\n').count();
        let mut buffer = Buffer::new(true);
        buffer.set(text);
        let loaded = buffer.text.clone();
        buffer.move_to(0);
        Self {
            buffer,
            base,
            loaded,
            crlf,
            old_text,
            focus: cx.focus_handle(),
            worktree,
            want_col: None,
            recolour: 0,
            built: None,
        }
    }

    pub(crate) fn dirty(&self) -> bool {
        self.buffer.text != self.loaded
    }

    /// What a save writes.
    pub(crate) fn text_to_save(&self) -> String {
        let text = self.buffer.text.to_string();
        if self.crlf { text.replace('\n', "\r\n") } else { text }
    }

    /// A buffer offset as its line and column.
    pub(crate) fn line_col(&self, at: usize) -> (usize, usize) {
        let n = self.buffer.text.byte_to_line(at.min(self.buffer.len()));
        (n, at - self.buffer.text.line_to_byte(n))
    }

    pub(crate) fn line_range(&self, n: usize) -> Range<usize> {
        let t = &self.buffer.text;
        let end = if n + 1 < t.len_lines() { t.line_to_byte(n + 1) - 1 } else { t.len_bytes() };
        t.line_to_byte(n)..end
    }

    /// How many lines the text has: one more than its line breaks.
    pub(crate) fn lines(&self) -> usize {
        self.buffer.text.len_lines()
    }

    /// The offset on line `n` nearest column `col`, on a character's boundary.
    pub(crate) fn at_line(&self, n: usize, col: usize) -> usize {
        let r = self.line_range(n);
        self.char_start((r.start + col).min(r.end))
    }

    /// `at`, or the start of the character it's within.
    fn char_start(&self, at: usize) -> usize {
        self.buffer.text.char_to_byte(self.buffer.text.byte_to_char(at))
    }

    /// Reloaded: the text is what's on disk now, the caret stays near.
    pub(crate) fn reload(&mut self, text: &str, base: String, old_text: Option<String>) {
        let at = self.buffer.caret();
        let same = {
            let mut b = Buffer::new(true);
            b.set(text);
            b.text == self.buffer.text
        };
        self.base = base;
        self.old_text = old_text;
        self.crlf = text.contains("\r\n") && text.matches("\r\n").count() * 2 >= text.matches('\n').count();
        if same {
            self.loaded = self.buffer.text.clone();
            return;
        }
        self.buffer.set(text);
        self.loaded = self.buffer.text.clone();
        let at = self.char_start(at.min(self.buffer.len()));
        self.buffer.move_to(at);
    }
}

/// `Worktree file` targets: File View of a WIP file, unstaged or staged, shows its working-tree file. A
/// staged one loads it as its new side, its staged version as the old one.
pub(crate) fn sides_for(file: &crate::details::FileChange, view: ViewKind) -> (Value, Value) {
    if view == ViewKind::File
        && let Origin::Wip { worktree, .. } = &file.origin
        && file.new["kind"] != "worktree"
        && file.new["kind"] != "absent"
        && file.status != 'U'
        && file.status != 'X'
    {
        return (file.new.clone(), json!({ "kind": "worktree", "worktree": worktree }));
    }
    (file.old.clone(), file.new.clone())
}

/// A WIP diff whose new side is the working-tree file, as loaded text: binaries, large files, images,
/// deletions and conflicted files stay read-only, and so does a file shown in its clean form.
pub(crate) fn is_editable(file: &crate::details::FileChange, new_side: &Value, contents: &Value) -> bool {
    matches!(file.origin, Origin::Wip { .. })
        && new_side["kind"] == "worktree"
        && file.status != 'U'
        && file.status != 'X'
        && contents["tooLarge"].as_bool() != Some(true)
        && contents["image"].as_bool() != Some(true)
        && contents["new"].is_object()
        && contents["new"]["binary"].as_bool() != Some(true)
        && contents["new"]["text"].is_string()
        && contents["new"]["filtered"].as_bool() != Some(true)
}

impl DiffState {
    /// The file's text changed under the caret: it's aligned and laid out anew, the caret in view.
    fn after_edit(&mut self) {
        let Some(mut edit) = self.edit.take() else { return };
        let (encoding, eol_only) =
            self.data.as_ref().map_or((SharedString::default(), None), |d| (d.encoding.clone(), d.eol_only));
        // From the last keystroke's diff when it's still the one shown and nothing else holds it (a colouring may): else whole.
        let previous = match (self.data.take(), edit.built.take()) {
            (Some(d), Some((was, text))) if std::ptr::eq(was.as_ptr(), Arc::as_ptr(&d)) => {
                Arc::try_unwrap(d).ok().map(|d| (d, text))
            }
            _ => None,
        };
        let (old, after) = (edit.old_text.as_deref(), &edit.buffer.text);
        let data = match previous {
            Some((d, before)) => d.rebuild(old, &before, after, self.ignore_whitespace),
            None => DiffData::build(old, Some(&after.to_string()), self.ignore_whitespace, encoding, eol_only),
        };
        let data = Arc::new(data);
        edit.built = Some((Arc::downgrade(&data), edit.buffer.text.clone()));
        self.data = Some(data);
        self.fold_ends = Rc::new(Vec::new());
        self.edit = Some(edit);
        self.relayout();
        self.show_caret();
    }

    /// The buffer's selection, as the painter draws it; the caret's row in view.
    fn show_caret(&mut self) {
        self.sync_selection();
        self.reveal_caret = true;
        self.layout_again();
    }

    /// The row a line of the new side is on, opening what folds it.
    fn row_of_line(&mut self, n: usize) -> Option<usize> {
        let mut found = self.rows.iter().position(|r| r.new == Some(n as u32));
        if found.is_none() {
            // Hunk mode folded it, or File View did.
            let region = self.rows.iter().find_map(|r| match r.kind {
                super::model::RowKind::Hidden { count, region }
                    if r.new.is_some_and(|s| (s as usize) <= n && n < s as usize + count as usize) =>
                {
                    Some(region)
                }
                _ => None,
            });
            if let Some(region) = region {
                self.expanded.insert(region);
            } else if !self.folded.is_empty() {
                self.folded.clear();
            } else {
                return None;
            }
            self.relayout();
            found = self.rows.iter().position(|r| r.new == Some(n as u32));
        }
        found
    }

    fn pos_of(&mut self, at: usize) -> Option<super::view::TextPos> {
        let (n, col) = self.edit.as_ref()?.line_col(at);
        let row = self.row_of_line(n)?;
        let line = self.data.as_ref()?.new.lines.get(n)?;
        Some(super::view::TextPos { row, byte: line.display(col as u32) as usize })
    }

    pub(crate) fn sync_selection(&mut self) {
        let Some(edit) = self.edit.as_ref() else { return };
        let (caret, other) = if edit.buffer.reversed {
            (edit.buffer.sel.start, edit.buffer.sel.end)
        } else {
            (edit.buffer.sel.end, edit.buffer.sel.start)
        };
        let (Some(head), Some(anchor)) = (self.pos_of(caret), self.pos_of(other)) else { return };
        self.caret = Some(head);
        self.cursor = head.row;
        self.selection = (head != anchor).then_some(super::view::Selection { anchor, head, old_side: false });
    }

    /// The buffer offset of a place in the shown text; `None` on what isn't the new side.
    pub(crate) fn offset_of(&self, pos: super::view::TextPos) -> Option<usize> {
        let edit = self.edit.as_ref()?;
        let n = self.rows.get(pos.row)?.new? as usize;
        let line = self.data.as_ref()?.new.lines.get(n)?;
        let col = line.raw(pos.byte as u32) as usize;
        Some(edit.at_line(n, col))
    }
}

impl GitVolt {
    fn with_edit(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut EditState) -> bool) {
        if let Some(m) = self.tabs.get_mut(self.active).and_then(crate::app::Tab::merge_shown_mut)
            && let Some(o) = m.output.as_mut()
        {
            let before = o.view.scroll;
            let changed = f(&mut o.edit);
            if changed {
                m.after_output_edit();
            } else if let Some(o) = m.output.as_mut() {
                o.edit.buffer.take_change();
                o.show_caret();
            }
            // Only a scroll moves the others.
            if m.output.as_ref().is_some_and(|o| o.view.scroll != before) {
                m.sync_scroll(2);
            }
            if changed {
                self.merge_colour_after_edit(cx);
            }
            cx.notify();
            return;
        }
        let Some(diff) = self.tabs.get_mut(self.active).and_then(|t| t.diff.as_mut()) else { return };
        let Some(edit) = diff.edit.as_mut() else { return };
        if f(edit) {
            diff.after_edit();
            self.colour_after_edit(cx);
        } else {
            diff.show_caret();
        }
        cx.notify();
    }

    fn move_caret(&mut self, select: bool, cx: &mut Context<Self>, to: impl FnOnce(&EditState) -> usize) {
        self.with_edit(cx, |e| {
            let at = to(e);
            if select {
                e.buffer.select_to(at);
            } else {
                e.buffer.move_to(at);
            }
            e.want_col = None;
            false
        });
    }

    fn vertical(&mut self, down: bool, select: bool, cx: &mut Context<Self>) {
        self.with_edit(cx, |e| {
            let (n, col) = e.line_col(e.buffer.caret());
            let col = *e.want_col.get_or_insert(col);
            let want = e.want_col;
            let at = if down {
                if n + 1 < e.lines() { e.at_line(n + 1, col) } else { e.buffer.len() }
            } else if n > 0 {
                e.at_line(n - 1, col)
            } else {
                0
            };
            if select {
                e.buffer.select_to(at);
            } else {
                e.buffer.move_to(at);
            }
            e.want_col = want;
            false
        });
    }

    pub(crate) fn paste_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.insert(text, EditKind::Other, cx);
    }

    fn insert(&mut self, text: &str, kind: EditKind, cx: &mut Context<Self>) {
        self.with_edit(cx, |e| {
            e.buffer.replace(None, text, kind);
            e.want_col = None;
            true
        });
    }

    fn delete(&mut self, cx: &mut Context<Self>, to: impl FnOnce(&Buffer, usize) -> usize) {
        self.with_edit(cx, |e| {
            let range = if e.buffer.sel.is_empty() {
                let caret = e.buffer.caret();
                let other = to(&e.buffer, caret);
                caret.min(other)..caret.max(other)
            } else {
                e.buffer.sel.clone()
            };
            if range.is_empty() {
                return false;
            }
            e.buffer.replace(Some(range), "", EditKind::Deleting);
            e.want_col = None;
            true
        });
    }

    /// Typing done: its colours, once it pauses.
    fn colour_after_edit(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let repo = tab.id;
        let Some(diff) = tab.diff.as_mut() else { return };
        let Some(edit) = diff.edit.as_mut() else { return };
        edit.recolour += 1;
        let at = edit.recolour;
        let timer = cx.background_executor().timer(std::time::Duration::from_millis(120));
        cx.spawn(async move |this, cx| {
            timer.await;
            this.update(cx, |this, cx| {
                let Some(diff) = this.tabs.iter_mut().find(|t| t.id == repo).and_then(|t| t.diff.as_mut()) else {
                    return;
                };
                let (Some(edit), Some(data)) = (diff.edit.as_ref(), diff.data.clone()) else { return };
                if edit.recolour != at {
                    return;
                }
                let texts = super::view::Texts::new_side(diff.file.path.to_string(), edit.buffer.text.to_string());
                diff.stop_colours.store(true, std::sync::atomic::Ordering::Relaxed);
                diff.stop_colours = Arc::default();
                let (stop, generation) = (diff.stop_colours.clone(), diff.generation);
                this.color(repo, generation, data, texts, stop, cx);
            })
            .ok();
        })
        .detach();
    }

    /// A new theme's colours for what's being typed.
    pub(crate) fn recolour_after_edit(&mut self, repo: u32, cx: &mut Context<Self>) {
        let Some(diff) = self.tabs.iter_mut().find(|t| t.id == repo).and_then(|t| t.diff.as_mut()) else { return };
        let (Some(edit), Some(data)) = (diff.edit.as_ref(), diff.data.clone()) else { return };
        let texts = super::view::Texts::new_side(diff.file.path.to_string(), edit.buffer.text.to_string());
        diff.stop_colours.store(true, std::sync::atomic::Ordering::Relaxed);
        diff.stop_colours = Arc::default();
        let (stop, generation) = (diff.stop_colours.clone(), diff.generation);
        self.color(repo, generation, data, texts, stop, cx);
    }

    /// A press in the text: the caret goes there, and the keyboard's the editor's.
    pub(crate) fn edit_press(
        &mut self,
        at: super::view::TextPos,
        extend: bool,
        unit: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(diff) = self.tabs.get_mut(self.active).and_then(|t| t.diff.as_mut()) else { return };
        let Some(offset) = diff.offset_of(at) else { return };
        let Some(edit) = diff.edit.as_mut() else { return };
        window.focus(&edit.focus, cx);
        match unit {
            2 => {
                edit.buffer.sel = edit.buffer.word_at(offset);
                edit.buffer.reversed = false;
            }
            n if n >= 3 => {
                let (line, _) = edit.line_col(offset);
                edit.buffer.sel = edit.line_range(line);
                edit.buffer.reversed = false;
            }
            _ if extend => edit.buffer.select_to(offset),
            _ => edit.buffer.move_to(offset),
        }
        edit.want_col = None;
        diff.sync_selection();
        cx.notify();
    }

    /// The press drags: the selection's head follows.
    pub(crate) fn edit_drag(&mut self, at: super::view::TextPos, cx: &mut Context<Self>) {
        let Some(diff) = self.tabs.get_mut(self.active).and_then(|t| t.diff.as_mut()) else { return };
        let Some(offset) = diff.offset_of(at) else { return };
        let Some(edit) = diff.edit.as_mut() else { return };
        edit.buffer.select_to(offset);
        diff.sync_selection();
        cx.notify();
    }

    /// A drag by words or lines: the buffer's selection from `anchor` to `head`.
    pub(crate) fn edit_select(
        &mut self,
        anchor: super::view::TextPos,
        head: super::view::TextPos,
        cx: &mut Context<Self>,
    ) {
        let Some(diff) = self.tabs.get_mut(self.active).and_then(|t| t.diff.as_mut()) else { return };
        let (Some(a), Some(h)) = (diff.offset_of(anchor), diff.offset_of(head)) else { return };
        let Some(edit) = diff.edit.as_mut() else { return };
        edit.buffer.sel = a.min(h)..a.max(h);
        edit.buffer.reversed = h < a;
        edit.want_col = None;
        diff.sync_selection();
        cx.notify();
    }

    /// Ctrl+S: behind the loaded base. A `Stale` save keeps the text and asks.
    pub(crate) fn save_working_copy(&mut self, then: Option<crate::write::After>, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let repo = tab.id;
        let Some(diff) = tab.diff.as_ref() else { return };
        let Some(edit) = diff.edit.as_ref() else { return };
        // Nothing unsaved: no write, so no new mtime to wake a watcher.
        if !edit.dirty() {
            if let Some(then) = then {
                then(self, cx);
            }
            return;
        }
        let (path, worktree, text, base) =
            (diff.file.path.to_string(), edit.worktree.clone(), edit.text_to_save(), edit.base.clone());
        self.send_save(repo, worktree, path, text, base, then, cx);
    }

    #[allow(clippy::too_many_arguments)]
    fn send_save(
        &mut self,
        repo: u32,
        worktree: String,
        path: String,
        text: String,
        base: String,
        then: Option<crate::write::After>,
        cx: &mut Context<Self>,
    ) {
        let ctx = WriteCtx { repo, worktree: worktree.clone() };
        let (saved, handled_path, saved_path, send_path, send_text) =
            (text.clone(), path.clone(), path.clone(), path.clone(), text.clone());
        let handled_then = then.clone();
        let (retry_worktree, retry_text) = (worktree.clone(), text);
        let w = Write::new(&ctx, move |_| call("writeWorktreeFile", json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "path": send_path, "text": send_text, "base": base })))
            .on_success(move |this, out, cx| {
                let hash = out["hash"].as_str().unwrap_or_default().to_string();
                if let Some(diff) = this.tabs.iter_mut().find(|t| t.id == repo).and_then(|t| t.diff.as_mut()).filter(|d| d.file.path.as_ref() == saved_path)
                    && let Some(edit) = diff.edit.as_mut()
                {
                    edit.base = hash;
                    // Typed after the text was read: those edits stay, still dirty.
                    let mut written = Buffer::new(true);
                    written.set(&saved);
                    edit.loaded = written.text;
                    diff.keep_scroll();
                    diff.generation += 1;
                }
                this.read_contents(false, cx);
                this.reread_wip(repo, cx);
                if let Some(then) = &then {
                    then(this, cx);
                }
                cx.notify();
            })
            .handle(move |this, err, cx| {
                if err.kind != GbErrorKind::Stale {
                    return false;
                }
                this.ask_stale(repo, retry_worktree.clone(), handled_path.clone(), retry_text.clone(), err.message.clone(), handled_then.clone(), cx);
                true
            });
        self.write(w, cx);
    }

    /// The file changed on disk since it loaded: Reload (edits lost) or Overwrite with this text.
    #[allow(clippy::too_many_arguments)]
    fn ask_stale(
        &mut self,
        repo: u32,
        worktree: String,
        path: String,
        text: String,
        title: String,
        then: Option<crate::write::After>,
        cx: &mut Context<Self>,
    ) {
        let this = cx.weak_entity();
        let req = ChoiceRequest {
            title: title.into(),
            body: Some("Reload it (your edits are lost), or overwrite it with your text.".into()),
            note: None,
            choices: vec![
                Choice { id: "reload".into(), label: "Reload".into(), primary: true, ..Default::default() },
                Choice { id: "overwrite".into(), label: "Overwrite".into(), danger: true, ..Default::default() },
            ],
        };
        self.with_window(cx, move |window, cx| {
            popover::ask_choice(
                req,
                None,
                move |pick, _, cx| {
                    this.update(cx, |v, cx| match pick.as_deref() {
                        Some("reload") => {
                            v.discard_edits();
                            v.with_diff(cx, |d| d.generation += 1);
                            v.read_contents(false, cx);
                        }
                        Some("overwrite") => {
                            v.overwrite(repo, worktree.clone(), path.clone(), text.clone(), then.clone(), cx)
                        }
                        _ => {}
                    })
                    .ok();
                },
                window,
                cx,
            );
        });
    }

    /// Reads the disk's hash now, then saves over it.
    #[allow(clippy::too_many_arguments)]
    fn overwrite(
        &mut self,
        repo: u32,
        worktree: String,
        path: String,
        text: String,
        then: Option<crate::write::After>,
        cx: &mut Context<Self>,
    ) {
        if cfg!(test) {
            self.sent.borrow_mut().push(call("overwrite", json!({ "path": path })));
            return;
        }
        let api = self.api.clone();
        let (w, p) = (worktree.clone(), path.clone());
        let body = call(
            "diffContents",
            json!({ "repo": crate::app::core_repo(repo), "path": p, "old": { "kind": "absent" }, "new": { "kind": "worktree", "worktree": w }, "force": true }),
        );
        let read = self.rt.spawn(async move { api.dispatch(crate::write::request_of(body)?).await });
        cx.spawn(async move |this, cx| {
            let now = read.await;
            this.update(cx, |this, cx| {
                let hash = match now {
                    Ok(Ok(v)) => v["new"]["hash"].as_str().map(str::to_string),
                    _ => None,
                };
                match hash {
                    Some(h) => this.send_save(repo, worktree, path.clone(), text, h, then, cx),
                    None => this.show_toast(format!("{path} was deleted on disk; reload to start over"), cx),
                }
            })
            .ok();
        })
        .detach();
    }

    /// Unsaved typing goes.
    fn discard_edits(&mut self) {
        if let Some(diff) = self.tabs.get_mut(self.active).and_then(|t| t.diff.as_mut())
            && let Some(edit) = diff.edit.as_mut()
        {
            let text = edit.loaded.to_string();
            edit.buffer.set(&text);
            edit.buffer.move_to(0);
            diff.after_edit();
        }
    }

    /// Runs `f` with the window, once what's running now is done.
    pub(crate) fn with_window(&self, cx: &mut Context<Self>, f: impl FnOnce(&mut Window, &mut App) + 'static) {
        let Some(window) = self.window else { return };
        cx.defer(move |cx| {
            window.update(cx, |_, window, cx| f(window, cx)).ok();
        });
    }

    /// The window's closing (`installWindowCloseGuard`): unsaved edits in any tab ask first; `false` keeps it open.
    pub(crate) fn may_close(&mut self, cx: &mut Context<Self>) -> bool {
        if self.any_unsaved() {
            self.confirm_discard_unsaved(
                None,
                |this, cx| {
                    this.flush_drafts();
                    this.with_window(cx, |window, _| window.remove_window());
                },
                cx,
            );
            return false;
        }
        self.flush_drafts();
        true
    }

    /// Closes it, once nothing's left to ask.
    pub(crate) fn close_window(&mut self, cx: &mut Context<Self>) {
        if self.may_close(cx) {
            self.with_window(cx, |window, _| window.remove_window());
        }
    }

    /// Leaving the file with unsaved edits asks [Save] [Discard edits] [Cancel]; `go` runs once it's settled.
    /// Whether it asked: the caller stops there.
    pub(crate) fn ask_unsaved(
        &mut self,
        go: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.tabs.get(self.active).is_some_and(crate::app::Tab::merge_dirty) {
            self.ask_unsaved_merge(Rc::new(go), cx);
            return true;
        }
        let Some(diff) = self.tabs.get(self.active).and_then(|t| t.diff.as_ref()) else { return false };
        if !diff.editing_dirty() {
            return false;
        }
        let path = diff.file.path.to_string();
        let this = cx.weak_entity();
        let go: crate::write::After = Rc::new(go);
        let req = ChoiceRequest {
            title: format!("Save your changes to {path}?").into(),
            body: None,
            note: None,
            choices: vec![
                Choice { id: "save".into(), label: "Save".into(), primary: true, ..Default::default() },
                Choice { id: "discard".into(), label: "Discard edits".into(), danger: true, ..Default::default() },
            ],
        };
        self.with_window(cx, move |window, cx| {
            popover::ask_choice(
                req,
                None,
                move |pick, _, cx| {
                    let go = go.clone();
                    this.update(cx, |v, cx| match pick.as_deref() {
                        Some("save") => v.save_working_copy(Some(go), cx),
                        Some("discard") => {
                            v.discard_edits();
                            go(v, cx);
                        }
                        _ => {}
                    })
                    .ok();
                },
                window,
                cx,
            );
        });
        true
    }

    /// Leaving the merge tool's unsaved work: [Save] [Discard edits] [Cancel].
    fn ask_unsaved_merge(&mut self, go: crate::write::After, cx: &mut Context<Self>) {
        let Some(path) = self.tabs.get(self.active).and_then(crate::app::Tab::merge_shown).map(|m| m.path.clone())
        else {
            return;
        };
        let this = cx.weak_entity();
        let req = ChoiceRequest {
            title: format!("Save your changes to {path}?").into(),
            body: Some("Your merge of this file isn't saved yet.".into()),
            note: None,
            choices: vec![
                Choice { id: "save".into(), label: "Save".into(), primary: true, ..Default::default() },
                Choice { id: "discard".into(), label: "Discard edits".into(), danger: true, ..Default::default() },
            ],
        };
        self.with_window(cx, move |window, cx| {
            popover::ask_choice(
                req,
                None,
                move |pick, _, cx| {
                    let go = go.clone();
                    this.update(cx, |v, cx| match pick.as_deref() {
                        Some("save") => v.merge_save_then(go, cx),
                        Some("discard") => {
                            v.merge_discard(cx);
                            go(v, cx);
                        }
                        _ => {}
                    })
                    .ok();
                },
                window,
                cx,
            );
        });
    }

    /// Tab: as the line's indent is made, a tab or four spaces.
    pub(crate) fn edit_tab(&mut self, cx: &mut Context<Self>) {
        let tabs = self.active_buffer().is_some_and(|b| b.text.lines().any(|l| l.get_char(0) == Some('\t')));
        self.insert(if tabs { "\t" } else { "    " }, EditKind::Other, cx);
    }

    /// The editor's key bindings: the text field's, while its keyboard is on the diff's text.
    pub(crate) fn edit_keys_static(el: Stateful<Div>, cx: &mut Context<GitVolt>) -> Stateful<Div> {
        use input::*;
        el.key_context("TextInput")
            .on_action(cx.listener(|this, _: &Backspace, _, cx| this.delete(cx, Buffer::prev_grapheme)))
            .on_action(cx.listener(|this, _: &Delete, _, cx| this.delete(cx, Buffer::next_grapheme)))
            .on_action(cx.listener(|this, _: &DeleteWordLeft, _, cx| this.delete(cx, Buffer::word_left)))
            .on_action(cx.listener(|this, _: &DeleteWordRight, _, cx| this.delete(cx, Buffer::word_right)))
            .on_action(cx.listener(|this, _: &DeleteToStart, _, cx| this.delete(cx, |b, at| b.line_at(at).start)))
            .on_action(cx.listener(|this, _: &DeleteToEnd, _, cx| this.delete(cx, |b, at| b.line_at(at).end)))
            .on_action(cx.listener(|this, _: &Left, _, cx| {
                this.move_caret(false, cx, |e| {
                    if e.buffer.sel.is_empty() { e.buffer.prev_grapheme(e.buffer.caret()) } else { e.buffer.sel.start }
                });
            }))
            .on_action(cx.listener(|this, _: &Right, _, cx| {
                this.move_caret(false, cx, |e| {
                    if e.buffer.sel.is_empty() { e.buffer.next_grapheme(e.buffer.caret()) } else { e.buffer.sel.end }
                });
            }))
            .on_action(cx.listener(|this, _: &Up, _, cx| this.vertical(false, false, cx)))
            .on_action(cx.listener(|this, _: &Down, _, cx| this.vertical(true, false, cx)))
            .on_action(cx.listener(|this, _: &SelectUp, _, cx| this.vertical(false, true, cx)))
            .on_action(cx.listener(|this, _: &SelectDown, _, cx| this.vertical(true, true, cx)))
            .on_action(cx.listener(|this, _: &WordLeft, _, cx| {
                this.move_caret(false, cx, |e| e.buffer.word_left(e.buffer.caret()))
            }))
            .on_action(cx.listener(|this, _: &WordRight, _, cx| {
                this.move_caret(false, cx, |e| e.buffer.word_right(e.buffer.caret()))
            }))
            .on_action(cx.listener(|this, _: &SelectLeft, _, cx| {
                this.move_caret(true, cx, |e| e.buffer.prev_grapheme(e.buffer.caret()))
            }))
            .on_action(cx.listener(|this, _: &SelectRight, _, cx| {
                this.move_caret(true, cx, |e| e.buffer.next_grapheme(e.buffer.caret()))
            }))
            .on_action(cx.listener(|this, _: &SelectWordLeft, _, cx| {
                this.move_caret(true, cx, |e| e.buffer.word_left(e.buffer.caret()))
            }))
            .on_action(cx.listener(|this, _: &SelectWordRight, _, cx| {
                this.move_caret(true, cx, |e| e.buffer.word_right(e.buffer.caret()))
            }))
            .on_action(cx.listener(|this, _: &input::SelectAll, _, cx| {
                this.with_edit(cx, |e| {
                    e.buffer.select_all();
                    false
                });
            }))
            .on_action(cx.listener(|this, _: &Home, _, cx| {
                this.move_caret(false, cx, |e| e.buffer.line_at(e.buffer.caret()).start)
            }))
            .on_action(cx.listener(|this, _: &End, _, cx| {
                this.move_caret(false, cx, |e| e.buffer.line_at(e.buffer.caret()).end)
            }))
            .on_action(cx.listener(|this, _: &SelectHome, _, cx| {
                this.move_caret(true, cx, |e| e.buffer.line_at(e.buffer.caret()).start)
            }))
            .on_action(cx.listener(|this, _: &SelectEnd, _, cx| {
                this.move_caret(true, cx, |e| e.buffer.line_at(e.buffer.caret()).end)
            }))
            .on_action(cx.listener(|this, _: &DocStart, _, cx| this.move_caret(false, cx, |_| 0)))
            .on_action(cx.listener(|this, _: &DocEnd, _, cx| this.move_caret(false, cx, |e| e.buffer.len())))
            .on_action(cx.listener(|this, _: &SelectDocStart, _, cx| this.move_caret(true, cx, |_| 0)))
            .on_action(cx.listener(|this, _: &SelectDocEnd, _, cx| this.move_caret(true, cx, |e| e.buffer.len())))
            .on_action(cx.listener(|this, _: &Paste, _, cx| {
                if let Some(text) = cx.read_from_clipboard().and_then(|i| i.text()) {
                    this.insert(&text, EditKind::Other, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &input::Copy, _, cx| this.copy_selection(cx)))
            .on_action(cx.listener(|this, _: &Cut, _, cx| {
                this.copy_selection(cx);
                this.insert("", EditKind::Other, cx);
            }))
            .on_action(cx.listener(|this, _: &Undo, _, cx| this.with_edit(cx, |e| e.buffer.undo())))
            .on_action(cx.listener(|this, _: &Redo, _, cx| this.with_edit(cx, |e| e.buffer.redo())))
            .on_action(cx.listener(|this, _: &Enter, _, cx| this.insert("\n", EditKind::Other, cx)))
            .on_action(cx.listener(|this, _: &ShiftEnter, _, cx| this.insert("\n", EditKind::Other, cx)))
            // Monaco's "insert line below".
            .on_action(cx.listener(|this, _: &CtrlEnter, _, cx| {
                this.with_edit(cx, |e| {
                    let end = e.buffer.line_at(e.buffer.caret()).end;
                    e.buffer.move_to(end);
                    e.buffer.replace(None, "\n", EditKind::Other);
                    true
                });
            }))
            .on_action(cx.listener(|_, _: &input::Escape, _, cx| cx.propagate()))
    }
}

impl GitVolt {
    /// The buffer the keyboard's typing goes to: the merge tool's output, else the open file's.
    fn active_buffer(&self) -> Option<&Buffer> {
        let tab = self.tabs.get(self.active)?;
        if let Some(m) = tab.merge_shown() {
            return Some(&m.output.as_ref()?.edit.buffer);
        }
        Some(&tab.diff.as_ref()?.edit.as_ref()?.buffer)
    }
}

impl EntityInputHandler for GitVolt {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let b = self.active_buffer()?;
        let r = b.range_from_utf16(&range);
        actual.replace(b.range_to_utf16(&r));
        Some(b.slice(r).into_owned())
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        let b = self.active_buffer()?;
        Some(UTF16Selection { range: b.range_to_utf16(&b.sel), reversed: b.reversed })
    }

    fn set_selected_text_range(&mut self, range: Range<usize>, _: &mut Window, cx: &mut Context<Self>) {
        self.with_edit(cx, |e| {
            e.buffer.sel = e.buffer.range_from_utf16(&range);
            e.buffer.reversed = false;
            false
        });
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.active_buffer()?.len_utf16())
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        let b = self.active_buffer()?;
        b.marked.as_ref().map(|r| b.range_to_utf16(r))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.with_edit(cx, |e| {
            e.buffer.marked = None;
            false
        });
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A character with the control or platform key isn't text; the platform may still offer it.
        if text.chars().any(|c| c.is_control() && c != '\n' && c != '\t') {
            return;
        }
        self.with_edit(cx, |e| {
            let range = range.map(|r| e.buffer.range_from_utf16(&r));
            e.buffer.replace(range, text, EditKind::Typing);
            e.want_col = None;
            true
        });
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.with_edit(cx, |e| {
            let range = range.map(|r| e.buffer.range_from_utf16(&r));
            let map = |u: usize| {
                let (mut u8s, mut u16s) = (0, 0);
                for c in text.chars() {
                    if u16s >= u {
                        break;
                    }
                    u16s += c.len_utf16();
                    u8s += c.len_utf8();
                }
                u8s
            };
            e.buffer.replace_marked(range, text, selected.map(|s| map(s.start)..map(s.end)));
            true
        });
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        if let Some(m) = self.tabs.get(self.active)?.merge_shown() {
            return crate::merge::view::caret_bounds(m, bounds);
        }
        let diff = self.tabs.get(self.active)?.diff.as_ref()?;
        let at = diff.caret?;
        let y = diff.layout.offsets.get(at.row).copied().unwrap_or(0.) - diff.scroll;
        Some(Bounds::new(
            bounds.origin
                + point(px(diff.gutter_w() + at.byte as f32 * crate::metrics::advance() - diff.hscroll), px(y)),
            size(px(1.), px(crate::metrics::line_h())),
        ))
    }

    fn character_index_for_point(&mut self, _: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::write::testing::Fixture;
    use std::prelude::v1::test;

    #[test]
    fn a_staged_files_file_view_shows_the_working_tree_over_its_staged_version() {
        let staged = crate::details::FileChange {
            path: "a".into(),
            old_path: None,
            status: 'M',
            additions: None,
            deletions: None,
            old: json!({ "kind": "head" }),
            new: json!({ "kind": "index" }),
            conflict: None,
            origin: Origin::Wip { worktree: "/w".into(), staged: true },
        };
        let (old, new) = sides_for(&staged, ViewKind::File);
        assert_eq!((old["kind"].as_str(), new["kind"].as_str()), (Some("index"), Some("worktree")));
        assert_eq!(sides_for(&staged, ViewKind::Diff).1["kind"], "index");
        let conflicted = crate::details::FileChange { status: 'U', ..staged };
        assert_eq!(sides_for(&conflicted, ViewKind::File).1["kind"], "index");
    }

    #[test]
    fn only_a_plain_working_file_can_be_edited() {
        let file = crate::details::FileChange {
            path: "a".into(),
            old_path: None,
            status: 'M',
            additions: None,
            deletions: None,
            old: Value::Null,
            new: Value::Null,
            conflict: None,
            origin: Origin::Wip { worktree: "/w".into(), staged: false },
        };
        let wt = json!({ "kind": "worktree" });
        let text = json!({ "new": { "text": "x", "binary": false } });
        assert!(is_editable(&file, &wt, &text));
        assert!(!is_editable(&file, &json!({ "kind": "index" }), &text));
        assert!(!is_editable(&file, &wt, &json!({ "new": { "text": null, "binary": true } })));
        assert!(!is_editable(&file, &wt, &json!({ "new": { "text": "x", "filtered": true } })));
        assert!(!is_editable(&file, &wt, &json!({ "tooLarge": true, "new": { "text": "x" } })));
        assert!(!is_editable(&crate::details::FileChange { status: 'U', ..file.clone() }, &wt, &text));
        assert!(!is_editable(
            &crate::details::FileChange { origin: Origin::Commit { id: "c".into() }, ..file },
            &wt,
            &text
        ));
    }

    #[gpui::test]
    fn the_buffer_keeps_a_crlf_files_ends_and_knows_its_lines(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let e = EditState::new("one\r\ntwo\r\n", None, "h".into(), "/w".into(), cx);
            assert_eq!(e.buffer.text, "one\ntwo\n");
            assert!(e.crlf);
            assert_eq!(e.text_to_save(), "one\r\ntwo\r\n");
            assert!(!e.dirty());
            assert_eq!(e.line_col(5), (1, 1));
            assert_eq!(e.at_line(1, 99), 7, "past the line's end, its end");
        });
    }

    fn real_file(text: &str) -> crate::details::FileChange {
        let _ = text;
        crate::details::FileChange {
            path: "a".into(),
            old_path: None,
            status: 'M',
            additions: None,
            deletions: None,
            old: Value::Null,
            new: json!({ "kind": "worktree", "worktree": "/w" }),
            conflict: None,
            origin: Origin::Wip { worktree: "/w".into(), staged: false },
        }
    }

    #[gpui::test]
    fn typing_aligns_the_diff_again_and_marks_it_dirty(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let mut d = DiffState::new(real_file("x"));
            d.view = ViewKind::Diff;
            d.set_data(Arc::new(DiffData::build(Some("a\nb\n"), Some("a\nb\n"), false, SharedString::default(), None)));
            let mut e = EditState::new("a\nb\n", Some("a\nb\n".into()), "h".into(), "/w".into(), cx);
            e.buffer.move_to(2);
            e.buffer.replace(None, "new\n", EditKind::Other);
            d.edit = Some(e);
            d.after_edit();
            assert!(d.editing_dirty());
            assert_eq!(d.changes.len(), 1, "the new line is a change");
            assert_eq!(d.data.as_ref().unwrap().new.lines[1].text.as_ref(), "new");
            // The caret's on the line after it.
            assert_eq!(d.caret.map(|c| d.rows[c.row].new), Some(Some(2)));
            // A press on a line's text maps to its offset.
            let row = d.rows.iter().position(|r| r.new == Some(1)).unwrap();
            assert_eq!(d.offset_of(super::super::view::TextPos { row, byte: 1 }), Some(3));
        });
    }

    #[gpui::test]
    fn the_old_side_of_a_split_selects_and_edits_nothing(cx: &mut TestAppContext) {
        let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 1);
        let (old, new) = ("alpha one\nbeta two\n", "alpha one\nBETA two\n");
        window
            .update(&mut cx, |v, _, cx| {
                let mut d = DiffState::new(real_file("x"));
                d.view = ViewKind::Diff;
                d.mode = crate::diff::model::Mode::Split;
                d.set_data(Arc::new(DiffData::build(Some(old), Some(new), false, SharedString::default(), None)));
                d.edit = Some(EditState::new(new, Some(old.into()), "h".into(), "/w".into(), cx));
                v.tabs[0].diff = Some(d);
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        let state = |cx: &mut VisualTestContext| {
            window
                .update(cx, |v, window, _| {
                    let d = v.tabs[0].diff.as_ref().unwrap();
                    let e = d.edit.as_ref().unwrap();
                    (e.buffer.text.to_string(), d.selection.map(|s| s.old_side), e.focus.is_focused(window))
                })
                .unwrap()
        };
        let body = window.read_with(&cx, |v, _| v.tabs[0].diff.as_ref().unwrap().body.get()).unwrap();
        let y = body.origin.y + px(crate::metrics::line_h() / 2.);
        let (left, right) = (body.origin.x + body.size.width / 4., body.origin.x + body.size.width * 3. / 4.);
        // A click on the new side: the editor has the keyboard.
        cx.simulate_mouse_down(point(right, y), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(point(right, y), MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert!(state(&mut cx).2, "the new side edits");
        // A press on the old side with a small move, as a click jitters: the selection stays there.
        cx.simulate_mouse_down(point(left, y), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(point(left + px(2.), y + px(1.)), Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_up(point(left + px(2.), y + px(1.)), MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(state(&mut cx), (new.to_string(), Some(true), false), "on the old side, and the editor's let go");
        cx.simulate_input("z");
        cx.run_until_parked();
        assert_eq!(state(&mut cx).0, new, "typing there changes nothing");
        // A click on the new side edits again.
        cx.simulate_mouse_down(point(right, y), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(point(right, y), MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        cx.simulate_input("z");
        cx.run_until_parked();
        let (text, _, focused) = state(&mut cx);
        assert!(focused && text != new && text.contains('z'), "{text:?}");
    }

    /// A generated lock file of 30,000 lines; `bumped`, with 6,000 of them changed.
    fn lock_file(bumped: bool) -> String {
        (0..3750usize)
            .map(|i| {
                let v = if bumped && i % 5 < 4 { i % 11 + 1 } else { i % 11 };
                format!(
                    "[[package]]\nname = \"crate-{i}\"\nversion = \"1.{v}.0\"\nsource = \"registry+https://example.invalid/index\"\nchecksum = \"{:064x}\"\ndependencies = [\n \"crate-{}\",\n]\n",
                    i * 7919 + v,
                    (i + 1) % 3750
                )
            })
            .collect()
    }

    /// By hand, in release: `cargo nextest run --release -p gitvolt-gpui --run-ignored only --no-capture
    /// -E 'test(typing_into_a_lock_file)'`. The numbers in the decisions doc's benchmark table.
    #[gpui::test]
    #[ignore]
    fn typing_into_a_lock_file(cx: &mut TestAppContext) {
        use std::time::Instant;
        let (old, new) = (lock_file(false), lock_file(true));
        let ms = |t: Instant| t.elapsed().as_secs_f64() * 1e3;
        let median = |mut v: Vec<f64>| {
            v.sort_by(f64::total_cmp);
            v[v.len() / 2]
        };
        // What's allocated: glibc's count, mapped blocks included.
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        let heap = || {
            // SAFETY: reads the allocator's statistics; no pointer goes in or out.
            let m = unsafe { libc::mallinfo2() };
            (m.uordblks + m.hblkhd) as f64 / 1e6
        };
        #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
        let heap = || 0.;
        let rss = || {
            let statm = std::fs::read_to_string("/proc/self/statm").unwrap_or_default();
            statm.split(' ').nth(1).and_then(|p| p.parse::<f64>().ok()).unwrap_or(0.) * 4096. / 1e6
        };
        // First, while nothing freed is there to be used again.
        let mut b = Buffer::new(true);
        b.set(&new);
        let (len, before, heap_before, t) = (new.len(), rss(), heap(), Instant::now());
        for i in 0..1000 {
            b.move_to(i * 7919 % len);
            b.replace(None, "x", EditKind::Typing);
        }
        let took = ms(t);
        eprintln!(
            "1,000 edits, each an undo step: {took:.1} ms, resident memory {:.1} MB more, the heap {:.1} MB more",
            rss() - before,
            heap() - heap_before
        );
        drop(b);
        cx.update(|cx| {
            let mut d = DiffState::new(real_file("x"));
            d.view = ViewKind::Diff;
            d.set_data(Arc::new(DiffData::build(Some(&old), Some(&new), false, SharedString::default(), None)));
            let mut e = EditState::new(&new, Some(old.clone()), "h".into(), "/w".into(), cx);
            let at = e.at_line(15_000, 4);
            e.buffer.move_to(at);
            d.edit = Some(e);
            d.after_edit();
            let (mut edit, mut key) = (Vec::new(), Vec::new());
            for _ in 0..30 {
                let t = Instant::now();
                d.edit.as_mut().unwrap().buffer.replace(None, "x", EditKind::Typing);
                edit.push(ms(t));
                d.after_edit();
                key.push(ms(t));
            }
            // Each its own undo step: a caret move ends a run.
            for _ in 0..30 {
                let e = d.edit.as_mut().unwrap();
                e.buffer.move_to(e.buffer.caret());
                e.buffer.replace(None, "y", EditKind::Typing);
                d.after_edit();
            }
            let (mut undo, mut undo_key) = (Vec::new(), Vec::new());
            for _ in 0..30 {
                let t = Instant::now();
                assert!(d.edit.as_mut().unwrap().buffer.undo());
                undo.push(ms(t));
                d.after_edit();
                undo_key.push(ms(t));
            }
            eprintln!(
                "typing a character: buffer {:.3} ms, with the diff's rebuild {:.2} ms; an undo: buffer {:.3} ms, with the rebuild {:.2} ms (medians of 30)",
                median(edit),
                median(key),
                median(undo),
                median(undo_key)
            );
        });
    }

    #[tokio::test]
    async fn a_save_writes_behind_its_base_and_a_stale_one_refuses() {
        let f = Fixture::new().await;
        f.write("a.txt", "edited\n");
        let contents = f.ok(call("diffContents", json!({ "repo": crate::app::core_repo(f.repo), "path": "a.txt", "old": { "kind": "absent" }, "new": { "kind": "worktree", "worktree": f.worktree }, "force": false }))).await;
        let base = contents["new"]["hash"].as_str().unwrap().to_string();
        let save = |text: &str, base: &str| {
            call(
                "writeWorktreeFile",
                json!({ "repo": crate::app::core_repo(f.repo), "worktree": f.worktree, "path": "a.txt", "text": text, "base": base }),
            )
        };
        let r = f.ok(save("saved\n", &base)).await;
        assert_eq!(f.read("a.txt"), "saved\n");
        assert_ne!(r["outcome"]["hash"].as_str().unwrap(), base);
        // The file moved on since: refused, and the file stays.
        let e = f.send(save("late\n", &base)).await.unwrap_err();
        assert_eq!(e.kind, GbErrorKind::Stale);
        assert_eq!(f.read("a.txt"), "saved\n");
    }
}
