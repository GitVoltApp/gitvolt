//! The text under the pointer, and the mouse on the text: press, drag-select, the context menu and the drag's auto-scroll.

use super::data::{DiffData, ViewKind, row_line};
use super::paint::{Inlays, mono, num_w, shape_part};
use super::state::{DiffState, Drag, Selection, TextPos};
use super::{FOLD_W, SCROLLBAR_W, SIGN_W};
use crate::app::{GitVolt, KeyArea};
use crate::diff::model::RowKind;
use crate::diff::motion::{self, At};
use gpui::prelude::*;
use gpui::*;

/// The text position under the pointer: its row, the byte of its visual line, and the side.
fn pos_at(diff: &DiffState, position: Point<Pixels>, window: &Window) -> Option<(TextPos, bool)> {
    pos_on(diff, position, None, window)
}

/// `pos_at`, on split's `side` (old: `true`) wherever the pointer is: a drag stays in the pane it started in, as each of
/// Monaco's two editors keeps its own selection.
fn pos_on(diff: &DiffState, position: Point<Pixels>, side: Option<bool>, window: &Window) -> Option<(TextPos, bool)> {
    let (data, b) = (diff.data.as_ref()?, diff.body.get());
    let y = (position.y - b.origin.y).as_f32() + diff.scroll;
    let row = diff.layout.row_at(y.max(0.));
    let r = diff.rows.get(row)?;
    let split = diff.split();
    let (old_side, gutter) = if split {
        let half = b.size.width / 2.;
        let left = side.unwrap_or(position.x < b.origin.x + half);
        (left, if left { px(diff.gutter()) } else { half + px(num_w() + SIGN_W) })
    } else {
        (r.new.is_none(), px(diff.gutter()))
    };
    let x = (position.x - b.origin.x - gutter + px(diff.hscroll)).max(px(0.));
    let Some(line) = row_line(data, r, split, old_side) else { return Some((TextPos { row, byte: 0 }, old_side)) };
    let n = if old_side { r.old } else { r.new }.or(r.old).unwrap_or(0);
    let breaks = diff.layout.breaks(old_side, n);
    let text = line.text.as_ref();
    // A relayout empties the layout until the next frame: a press or move in between has no place yet.
    let top = diff.layout.offsets.get(row).copied()?;
    let part = (((y - top) / crate::metrics::line_h()).max(0.) as usize).min(breaks.len());
    let from = if part == 0 { 0 } else { breaks[part - 1] as usize };
    let to = breaks.get(part).map_or(text.len(), |b| *b as usize);
    let indent =
        if part == 0 { 0. } else { text.bytes().take_while(|b| *b == b' ').count() as f32 * crate::metrics::advance() };
    let shaped = shape_part(text, from, to, &[], &mono(), window);
    let x = Inlays::of(line, from, to, old_side && !split && diff.view != ViewKind::File).text_x(
        &shaped,
        from,
        (x - px(indent)).max(px(0.)),
    );
    // A tab is one character: inside its spaces, its nearer edge.
    Some((TextPos { row, byte: line.snap(from + shaped.closest_index_for_x(x), None) }, old_side))
}

/// A double click's word, Monaco's (`motion::word_at`).
pub(crate) fn word_at(text: &str, byte: usize) -> (usize, usize) {
    crate::diff::motion::word_at(text, byte)
}

/// The web or mail link at `byte` of a line, as Monaco's link detection finds it: from its scheme to a space or a quote,
/// less the punctuation that ends a sentence and a bracket it doesn't open (`setup.ts` opens only these schemes).
pub(crate) fn link_at(text: &str, byte: usize) -> Option<String> {
    let mut from = 0;
    while let Some(i) = ["https://", "http://", "mailto:"].iter().filter_map(|s| text[from..].find(s)).min() {
        let start = from + i;
        let rest = &text[start..];
        let mut end = start + rest.find(|c: char| c.is_whitespace() || "<>\"'`".contains(c)).unwrap_or(rest.len());
        loop {
            let link = &text[start..end];
            let Some(last) = link.chars().last() else { break };
            let unopened =
                |open: char, close: char| last == close && link.matches(close).count() > link.matches(open).count();
            if ".,;:!?".contains(last) || unopened('(', ')') || unopened('[', ']') || unopened('{', '}') {
                end -= last.len_utf8();
            } else {
                break;
            }
        }
        let scheme_only = text[start..end].ends_with("//") || text[start..end].ends_with(':');
        if !scheme_only && (start..end).contains(&byte) {
            return Some(text[start..end].to_string());
        }
        from = end.max(start + 1);
    }
    None
}

/// A link opened from the text, in the default browser (the core checks the URL); a refusal toasts why.
fn open_link(this: &GitVolt, url: String, cx: &mut Context<GitVolt>) {
    let api = this.api.clone();
    let job = this.rt.spawn(async move { api.dispatch(gitvolt_core::api::Request::OpenUrl { url }).await });
    cx.spawn(async move |_, cx| {
        if let Ok(Err(e)) = job.await {
            cx.update(|cx| {
                crate::ui::toast::show_with(
                    e.message,
                    crate::ui::toast::Options { error: true, ..Default::default() },
                    cx,
                )
            });
        }
    })
    .detach();
}

impl DiffState {
    /// A triple click's line on a side: from its start to the next line's, so its break is copied with it.
    fn line_select(&self, row: usize, old_side: bool) -> Option<(TextPos, TextPos)> {
        let t = self.side_text(old_side)?;
        let (k, on) = t.at(TextPos { row, byte: 0 });
        if !on {
            return None;
        }
        let (a, b) = motion::line_select(&t, k.line);
        Some((t.pos(a), t.pos(b)))
    }

    /// Where a drag after a double or a triple click (`drag_unit`) has the selection, the pointer at `at`.
    fn unit_drag(&self, at: TextPos) -> Option<(TextPos, TextPos)> {
        let ((s, e, whole), sel, data) = (self.drag_unit?, self.selection?, self.data.as_ref()?);
        if whole {
            let t = self.side_text(sel.old_side)?;
            let ((os, _), (oe, _), (k, _)) = (t.at(s), t.at(e), t.at(TextPos { row: at.row, byte: 0 }));
            let (a, h) = motion::line_drag(&t, k.line, (os, oe));
            return Some((t.pos(a), t.pos(h)));
        }
        let line = row_line(data, self.rows.get(at.row)?, self.split(), sel.old_side)?;
        let pos = |p: TextPos| At::new(p.row, p.byte);
        let h = motion::word_drag(&line.text, pos(at), (pos(s), pos(e)));
        let head = TextPos { row: h.line, byte: h.byte };
        Some((if head <= s { e } else { s }, head))
    }
}

/// The widest line in px, as far as a pane scrolls sideways.
pub(super) fn content_width(data: &DiffData) -> f32 {
    data.widest as f32 * crate::metrics::advance()
}

pub(super) fn on_mouse_down(this: &mut GitVolt, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<GitVolt>) {
    super::caret::hide_read_only_hint(cx);
    let Some(tab) = this.tabs.get_mut(this.active) else { return };
    tab.keys = KeyArea::Diff;
    let Some(diff) = tab.diff.as_mut() else { return };
    diff.removed_press = None;
    let Some(data) = diff.data.clone() else { return };
    let b = diff.body.get();
    let y = (e.position.y - b.origin.y).as_f32() + diff.scroll;
    let x = (e.position.x - b.origin.x).as_f32();
    let row = diff.layout.row_at(y.max(0.));
    // The horizontal scrollbar, along the bottom.
    let (pane, gutter) = (if diff.split() { b.size.width.as_f32() / 2. } else { b.size.width.as_f32() }, diff.gutter());
    let max_h = (content_width(&data) - (pane - gutter)).max(0.);
    if max_h > 0.
        && !diff.wrap
        && (e.position.y - b.origin.y).as_f32() >= b.size.height.as_f32() - SCROLLBAR_W
        && x >= gutter
    {
        diff.hscroll = ((x - gutter) / (pane - gutter)).clamp(0., 1.) * max_h;
        diff.drag = Drag::Horizontal;
        cx.notify();
        return;
    }
    // A press on a pinned line goes to it.
    let pinned = ((e.position.y - b.origin.y).as_f32() / crate::metrics::line_h()) as usize;
    if let Some(ix) = diff.sticky_rows().get(pinned).copied() {
        diff.scroll = diff.layout.offsets.get(ix).copied().unwrap_or(0.).clamp(0., diff.layout.max_scroll());
        cx.notify();
        return;
    }
    let Some(r) = diff.rows.get(row).copied() else { return };
    if y >= diff.layout.content() {
        return;
    }
    if let RowKind::Hidden { region, .. } = r.kind {
        diff.expanded.insert(region);
        diff.relayout();
        cx.notify();
        return;
    }
    if matches!(r.kind, RowKind::HunkHeader { .. } | RowKind::Zone { .. }) {
        return;
    }
    if diff.view == ViewKind::File && (num_w()..num_w() + FOLD_W).contains(&x) {
        let n = r.new.or(r.old).unwrap_or(0);
        if diff.fold_ends.get(n as usize).copied().flatten().is_some() {
            if !diff.folded.remove(&n) {
                diff.folded.insert(n);
            }
            diff.relayout();
            cx.notify();
        }
        return;
    }
    // The "−" of a removed line in Inline or Hunk: Monaco's menu there, the block's lines or this one.
    if !diff.split()
        && r.kind == RowKind::Removed
        && e.click_count == 1
        && (2. * num_w()..2. * num_w() + SIGN_W).contains(&x)
    {
        let (Some(block), Some(one)) = (diff.removed_lines_at(row, true), diff.removed_lines_at(row, false)) else {
            return;
        };
        let copy = |lines: Vec<String>| {
            move |_: &mut Window, cx: &mut App| cx.write_to_clipboard(ClipboardItem::new_string(lines.join("\n")))
        };
        let n = r.old.map_or(0, |i| i + 1);
        // Monaco's words: a change with no new lines is a deletion, and a one-line block has the one row.
        let mut end = row;
        while diff.rows.get(end + 1).is_some_and(|r| r.kind == RowKind::Removed) {
            end += 1;
        }
        let word = if diff.rows.get(end + 1).is_some_and(|r| r.kind == RowKind::Added) { "changed" } else { "deleted" };
        let many = block.len() > 1;
        let mut rows = vec![crate::ui::menu::MenuRow::action(
            "diff.copyChangedLines",
            if many { format!("Copy {word} lines") } else { format!("Copy {word} line") },
            "copy",
            "",
            copy(block),
        )];
        if many {
            rows.push(crate::ui::menu::MenuRow::action(
                "diff.copyChangedLine",
                format!("Copy {word} line ({n})"),
                "copy",
                "",
                copy(one),
            ));
        }
        crate::ui::menu::open_context(rows, e.position, window, cx);
        return;
    }
    let Some((at, old_side)) = pos_at(diff, e.position, window) else { return };
    let line = row_line(&data, &r, diff.split(), old_side);
    // Ctrl+click (⌘ on macOS) on a link opens it, as Monaco's.
    if e.click_count == 1
        && e.modifiers.secondary(cx)
        && let Some(url) = line.as_ref().and_then(|l| link_at(&l.text, at.byte))
    {
        return open_link(this, url, cx);
    }
    let removed_press = !diff.split();
    let selection = match (e.click_count, line) {
        (2, Some(line)) => {
            let (a, b) = word_at(&line.text, at.byte);
            Selection { anchor: TextPos { row: at.row, byte: a }, head: TextPos { row: at.row, byte: b }, old_side }
        }
        (n, Some(line)) if n >= 3 => {
            let (anchor, head) = diff
                .line_select(at.row, old_side)
                .unwrap_or((TextPos { row: at.row, byte: 0 }, TextPos { row: at.row, byte: line.text.len() }));
            Selection { anchor, head, old_side }
        }
        // Shift on a removed line copies its block (on release) rather than extending the selection.
        _ if e.modifiers.shift && !(removed_press && r.kind == RowKind::Removed) => {
            diff.selection.map_or(Selection { anchor: at, head: at, old_side }, |s| Selection { head: at, ..s })
        }
        _ => Selection { anchor: at, head: at, old_side },
    };
    diff.removed_press =
        (removed_press && e.click_count == 1 && r.kind == RowKind::Removed).then_some((at.row, e.modifiers.shift));
    diff.drag_unit = match (e.click_count, line) {
        (2, Some(_)) => Some((selection.anchor, selection.head, false)),
        (n, Some(_)) if n >= 3 => Some((selection.anchor, selection.head, true)),
        _ => None,
    };
    diff.selection = Some(selection);
    diff.cursor = at.row;
    diff.want_col = None;
    diff.drag = Drag::Text;
    let editing = diff.edit.is_some() && !old_side;
    // Split's old side is read-only, as Monaco's original editor: a press there keeps the keyboard off the editor (the
    // body tracks its focus, and would give it the press), so its caret isn't drawn and nothing types into the new side;
    // a press on the new side gives it back.
    let leave = diff.edit.is_some() && old_side && diff.split();
    if editing {
        this.edit_press(at, e.modifiers.shift, e.click_count, window, cx);
    } else if leave {
        window.prevent_default();
        window.focus(&this.focus.clone(), cx);
    }
    this.find_follow_side(cx);
    cx.notify();
}

/// A right-click on the text: a press inside a selection keeps it; elsewhere, the caret goes there.
pub(super) fn on_text_menu(this: &mut GitVolt, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<GitVolt>) {
    let Some(diff) = this.tabs.get_mut(this.active).and_then(|t| t.diff.as_mut()) else { return };
    let Some((at, old_side)) = pos_at(diff, e.position, window) else { return };
    let split = diff.split();
    let inside = diff.selection.is_some_and(|s| {
        let (a, b) = s.range();
        a != b && (!split || s.old_side == old_side) && a <= at && at <= b
    });
    if !inside {
        if diff.edit.is_some() && !old_side {
            this.edit_press(at, false, 1, window, cx);
        } else {
            diff.selection = Some(Selection { anchor: at, head: at, old_side });
            diff.cursor = at.row;
            diff.want_col = None;
        }
    }
    this.find_follow_side(cx);
    open_text_menu(this, at, old_side, e.position, window, cx);
}

/// Where the caret is drawn: its text position, its side, and the point under it (the line's bottom at its x).
pub(super) fn caret_point(diff: &DiffState, window: &Window) -> Option<(TextPos, bool, Point<Pixels>)> {
    let sel = diff.selection?;
    let at = sel.head;
    let (data, b) = (diff.data.as_ref()?, diff.body.get());
    let r = diff.rows.get(at.row)?;
    let split = diff.split();
    let old_side = if split { sel.old_side } else { r.new.is_none() };
    let gutter = if split && !old_side { b.size.width / 2. + px(num_w() + SIGN_W) } else { px(diff.gutter()) };
    let top = *diff.layout.offsets.get(at.row)? - diff.scroll;
    let (mut x, mut part) = (px(0.), 0);
    if let Some(line) = row_line(data, r, split, old_side) {
        let n = if old_side { r.old } else { r.new }.or(r.old).unwrap_or(0);
        let breaks = diff.layout.breaks(old_side, n);
        let text = line.text.as_ref();
        part = breaks.iter().take_while(|b| **b as usize <= at.byte).count();
        let from = if part == 0 { 0 } else { breaks[part - 1] as usize };
        let to = breaks.get(part).map_or(text.len(), |b| *b as usize);
        let shaped = shape_part(text, from, to, &[], &mono(), window);
        x = shaped.x_for_index(at.byte.clamp(from, to) - from);
    }
    let y = top + (part as f32 + 1.) * crate::metrics::line_h();
    Some((at, old_side, point(b.origin.x + gutter + x - px(diff.hscroll), b.origin.y + px(y))))
}

/// Shift+F10 or the menu key in the text: its menu, at the caret (`hostBase.ts`'s `addCommand`).
pub(crate) fn text_menu_key(this: &mut GitVolt, window: &mut Window, cx: &mut Context<GitVolt>) -> bool {
    if !this.diff_text_keys() {
        return false;
    }
    let Some(diff) = this.tabs.get(this.active).and_then(|t| t.diff.as_ref()) else { return false };
    let Some((at, old_side, p)) = caret_point(diff, window) else { return false };
    open_text_menu(this, at, old_side, p, window, cx);
    true
}

fn open_text_menu(
    this: &mut GitVolt,
    at: TextPos,
    old_side: bool,
    position: Point<Pixels>,
    window: &mut Window,
    cx: &mut Context<GitVolt>,
) {
    let Some(diff) = this.tabs.get_mut(this.active).and_then(|t| t.diff.as_mut()) else { return };
    let line_of = |row: usize, diff: &DiffState| diff.rows.get(row).and_then(|r| r.new.or(r.old)).map_or(1, |n| n + 1);
    let (from, to) = match diff.selection.map(|s| s.range()) {
        Some((a, b)) if a != b && a.row <= at.row && at.row <= b.row => (line_of(a.row, diff), line_of(b.row, diff)),
        _ => {
            let n = line_of(at.row, diff);
            (n, n)
        }
    };
    let (file, text) = (diff.file.clone(), diff.selected_text());
    let weak = cx.weak_entity();
    let staging = this.staging_menu_rows(at.row, old_side, &weak);
    let rows =
        crate::ui::menu::grouped(vec![staging, this.diff_text_rows(&file, text, (from.min(to), from.max(to)), &weak)]);
    crate::ui::menu::open_context(rows, position, window, cx);
}

pub(super) fn on_mouse_move(this: &mut GitVolt, e: &MouseMoveEvent, window: &mut Window, cx: &mut Context<GitVolt>) {
    if this.review_drag_move(e, cx) {
        return;
    }
    let Some(diff) = this.tabs.get_mut(this.active).and_then(|t| t.diff.as_mut()) else { return };
    let b = diff.body.get();
    let inside = b.contains(&e.position);
    let pressed = e.pressed_button == Some(MouseButton::Left);
    match diff.drag {
        Drag::Text if pressed => {
            // Past the top or the bottom, the text comes to the pointer.
            let above = (b.origin.y - e.position.y).as_f32();
            let below = (e.position.y - b.origin.y - b.size.height).as_f32();
            if above > 0. {
                diff.scroll_by(-above.min(crate::metrics::line_h() * 3.));
            } else if below > 0. {
                diff.scroll_by(below.min(crate::metrics::line_h() * 3.));
            }
            let side = diff.selection.filter(|_| diff.split()).map(|s| s.old_side);
            if let Some((at, _)) = pos_on(diff, e.position, side, window) {
                // After a double- or triple-click the selection grows by words or lines from the one clicked, which stays.
                let unit = diff.unit_drag(at);
                // A press in an editor leaves no selection until the head moves: only the caret.
                if let Some(sel) = diff.selection.as_mut() {
                    match unit {
                        Some((anchor, head)) => (sel.anchor, sel.head) = (anchor, head),
                        None => sel.head = at,
                    }
                }
                diff.cursor = at.row;
                if diff.edit.is_some() && side != Some(true) {
                    match unit {
                        Some((anchor, head)) => this.edit_select(anchor, head, cx),
                        None => this.edit_drag(at, cx),
                    }
                }
                cx.notify();
            }
        }
        Drag::Horizontal if pressed => {
            let Some(data) = diff.data.clone() else { return };
            let (pane, gutter) =
                (if diff.split() { b.size.width.as_f32() / 2. } else { b.size.width.as_f32() }, diff.gutter());
            let x = (e.position.x - b.origin.x).as_f32();
            diff.hscroll =
                ((x - gutter) / (pane - gutter)).clamp(0., 1.) * (content_width(&data) - (pane - gutter)).max(0.);
            cx.notify();
        }
        _ => {
            let x = (e.position.x - b.origin.x).as_f32();
            let row = diff.layout.row_at((e.position.y - b.origin.y).as_f32() + diff.scroll);
            let hover = inside.then_some((row, x < diff.gutter()));
            // Only what hovering changes: a hidden row, and whether the chevrons show.
            let shows = |h: Option<(usize, bool)>, d: &DiffState| {
                h.map(|(r, g)| {
                    (
                        if d.hunks.is_some() || matches!(d.rows.get(r).map(|x| x.kind), Some(RowKind::Hidden { .. })) {
                            Some(r)
                        } else {
                            None
                        },
                        g && d.view == ViewKind::File,
                    )
                })
            };
            let changed = shows(hover, diff) != shows(diff.hover, diff)
                || (diff.review.is_some() && hover.map(|h| h.0) != diff.hover.map(|h| h.0));
            diff.hover = hover;
            if changed {
                cx.notify();
            }
        }
    }
}

impl GitVolt {
    /// Where a selection's drag is going on, if one is: the text's box.
    fn text_drag_bounds(&self, cx: &App) -> Option<Bounds<Pixels>> {
        if let Some(view) = self.shown_md() {
            let view = view.read(cx);
            let st = view.state.borrow();
            return st.text_dragging().then(|| st.view_bounds());
        }
        let tab = self.tabs.get(self.active)?;
        if let Some(m) = tab.merge_shown() {
            let i = (0..m.editor_count()).find(|i| m.view(*i).drag == crate::merge::PaneDrag::Text)?;
            return Some(m.view(i).body.get());
        }
        tab.diff.as_ref().filter(|d| d.drag == Drag::Text).map(|d| d.body.get())
    }

    fn text_drag_step(&mut self, e: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(view) = self.shown_md() {
            view.update(cx, |m, cx| m.on_move(e, window, cx));
        } else if self.tabs.get(self.active).is_some_and(|t| t.merge_shown().is_some()) {
            self.merge_drag(e, window, cx);
        } else {
            on_mouse_move(self, e, window, cx);
        }
    }

    /// A press moved. A selection's drag that's left the text goes on, wherever the pointer is, even out of the window; past
    /// the top or the bottom the text keeps coming while the pointer rests there, as Monaco's and Chromium's do.
    pub(crate) fn text_drag_moved(&mut self, e: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bounds) = self.text_drag_bounds(cx) else {
            self.text_drag_at = None;
            return;
        };
        if bounds.contains(&e.position) {
            self.text_drag_at = None;
            return;
        }
        self.text_drag_step(e, window, cx);
        if self.text_drag_at.replace(e.position).is_some() {
            return;
        }
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(50)).await;
                let more = this.update_in(cx, |this, window, cx| {
                    let Some(position) = this.text_drag_at else { return false };
                    if this.text_drag_bounds(cx).is_none() {
                        this.text_drag_at = None;
                        return false;
                    }
                    this.text_drag_step(
                        &MouseMoveEvent {
                            position,
                            pressed_button: Some(MouseButton::Left),
                            modifiers: Modifiers::default(),
                        },
                        window,
                        cx,
                    );
                    true
                });
                if !matches!(more, Ok(true)) {
                    return;
                }
            }
        })
        .detach();
    }
}

/// The press ended: what a selection covers is known.
pub(super) fn selection_settled(this: &mut GitVolt, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<GitVolt>) {
    let drag = this.tabs.get(this.active).and_then(|t| t.diff.as_ref()).map(|d| d.drag);
    let dragging = drag == Some(Drag::Text);
    this.with_diff_quiet(|d| d.drag = Drag::None);
    // The sideways thumb let go: its held colour goes.
    if drag == Some(Drag::Horizontal) {
        cx.notify();
    }
    // A click on a removed line (no drag: the selection's empty) copies it; with Shift, its block.
    let press = this.tabs.get_mut(this.active).and_then(|t| t.diff.as_mut()).and_then(|d| {
        let press = d.removed_press.take()?;
        let empty = d.selection.is_none_or(|s| s.anchor == s.head);
        (empty || press.1).then(|| d.removed_lines_at(press.0, press.1)).flatten()
    });
    if let Some(lines) = press {
        let n = lines.len();
        cx.write_to_clipboard(ClipboardItem::new_string(lines.join("\n")));
        this.show_toast(format!("Copied {n} line{}", if n == 1 { "" } else { "s" }), cx);
    }
    if dragging {
        this.read_selection_counts(cx);
        cx.notify();
    }
}
