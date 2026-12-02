//! The merge panel's input: press and drag in an editor, hover, keys, the text menu, paste, copy, and Save or Discard first.

use super::SCROLLBAR_H;
use crate::app::{GitVolt, Tab};
use crate::diff::view::mono;
use crate::merge::model::empty_picks;
use crate::merge::{HUNK_W, MergeTool, PaneDrag, RULER_W, SidePane, minimap_width, out_gutter, pane_gutter};
use crate::theme;
use gpui::*;

impl GitVolt {
    /// A press in an editor: the hunk column, a line's button, the strips, or the text.
    pub(super) fn merge_press(
        &mut self,
        index: usize,
        e: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        tab.keys = crate::app::KeyArea::Diff;
        let Some(m) = tab.merge_shown_mut() else { return };
        if index >= m.editor_count() {
            return;
        }
        let v = m.view(index);
        let b = v.body.get();
        let (x, y) = ((e.position.x - b.origin.x).as_f32(), (e.position.y - b.origin.y).as_f32());
        let (width, height) = (b.size.width.as_f32(), b.size.height.as_f32());
        let gutter = if index < 2 { pane_gutter() } else { out_gutter() };
        let mini = minimap_width(v.width, gutter);
        // The minimap and the ruler: the view goes where the press is.
        if x >= width - RULER_W - mini {
            let v = m.view_mut(index);
            v.scroll = (y / height).clamp(0., 1.) * v.max_scroll();
            v.drag = PaneDrag::Strip;
            m.sync_scroll(index);
            cx.notify();
            return;
        }
        // The sideways scrollbar, along the bottom.
        let content = v.widest as f32 * crate::metrics::advance();
        let track = width - RULER_W - mini - gutter;
        if content > track && y >= height - SCROLLBAR_H && x >= gutter {
            let v = m.view_mut(index);
            v.hscroll = ((x - gutter) / track).clamp(0., 1.) * (content - track);
            v.drag = PaneDrag::Horizontal;
            m.sync_scroll(index);
            cx.notify();
            return;
        }
        let line = v.line_at(y);
        if index < 2 {
            let (side, region) = (m.panes[index].side, m.panes[index].data.region_at(line + 1));
            if x < HUNK_W {
                if let Some((id, _)) = region {
                    let takes = m.file().and_then(|f| f.conflict(id)).is_some_and(|s| !s.of(side).is_empty());
                    if takes {
                        self.merge_toggle(id, side, None, cx);
                    }
                }
                return;
            }
            if (HUNK_W + crate::diff::view::num_w()..pane_gutter()).contains(&x) {
                if let Some((id, at)) = region {
                    self.merge_toggle(id, side, Some(at), cx);
                }
                return;
            }
        }
        let shape = |text: &SharedString, window: &Window| {
            window.text_system().shape_line(
                text.clone(),
                px(crate::metrics::editor_font_size()),
                &[TextRun {
                    len: text.len(),
                    font: mono(),
                    color: theme::text_normal(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                }],
                None,
            )
        };
        let text = m.view(index).lines.lines.get(line).map_or(SharedString::default(), |l| l.text.clone());
        let hscroll = m.view(index).hscroll;
        let byte = shape(&text, window).closest_index_for_x(px((x - gutter + hscroll).max(0.)));
        window.focus(&m.view(index).focus.clone(), cx);
        m.last_pressed = index;
        if index < 2 {
            let p = &mut m.panes[index];
            p.want_col = None;
            match e.click_count {
                2 => {
                    let (a, z) = crate::diff::view::word_at(&text, byte);
                    p.anchor = Some((line, a));
                    p.caret = (line, z);
                }
                n if n >= 3 => {
                    p.anchor = Some((line, 0));
                    p.caret = (line, text.len());
                }
                _ if e.modifiers.shift => {
                    p.anchor = p.anchor.or(Some(p.caret));
                    p.caret = (line, byte);
                }
                _ => {
                    p.anchor = None;
                    p.caret = (line, byte);
                }
            }
        } else if let Some(o) = m.output.as_mut() {
            let raw = o.view.lines.lines.get(line).map_or(byte as u32, |l| l.raw(byte as u32)) as usize;
            let at = o.edit.at_line(line, raw);
            match e.click_count {
                2 => {
                    o.edit.buffer.sel = o.edit.buffer.word_at(at);
                    o.edit.buffer.reversed = false;
                }
                n if n >= 3 => {
                    o.edit.buffer.sel = o.edit.line_range(line);
                    o.edit.buffer.reversed = false;
                }
                _ if e.modifiers.shift => o.edit.buffer.select_to(at),
                _ => o.edit.buffer.move_to(at),
            }
            o.edit.want_col = None;
        }
        m.view_mut(index).drag = PaneDrag::Text;
        cx.notify();
    }

    /// The press drags, wherever the pointer's gone: the root sends it here.
    pub(crate) fn on_merge_drag(&mut self, e: &MouseMoveEvent, window: &Window, cx: &mut Context<Self>) {
        // Past a pane's edge, the text's own drag goes by `text_drag_moved`.
        if self.tabs.get(self.active).and_then(Tab::merge_shown).is_some_and(|m| {
            (0..m.editor_count())
                .any(|i| m.view(i).drag == PaneDrag::Text && !m.view(i).body.get().contains(&e.position))
        }) {
            return;
        }
        self.merge_drag(e, window, cx);
    }

    pub(crate) fn merge_drag(&mut self, e: &MouseMoveEvent, window: &Window, cx: &mut Context<Self>) {
        let Some(m) = self.tabs.get_mut(self.active).and_then(Tab::merge_shown_mut) else { return };
        let Some(index) = (0..m.editor_count()).find(|i| m.view(*i).drag != PaneDrag::None) else { return };
        if e.pressed_button != Some(MouseButton::Left) {
            m.view_mut(index).drag = PaneDrag::None;
            return;
        }
        let v = m.view(index);
        let b = v.body.get();
        let (x, y) = ((e.position.x - b.origin.x).as_f32(), (e.position.y - b.origin.y).as_f32());
        let gutter = if index < 2 { pane_gutter() } else { out_gutter() };
        let (width, height) = (b.size.width.as_f32(), b.size.height.as_f32());
        match v.drag {
            PaneDrag::Strip => {
                let v = m.view_mut(index);
                v.scroll = (y / height).clamp(0., 1.) * v.max_scroll();
                m.sync_scroll(index);
            }
            PaneDrag::Horizontal => {
                let track = width - RULER_W - minimap_width(v.width, gutter) - gutter;
                let content = v.widest as f32 * crate::metrics::advance();
                let v = m.view_mut(index);
                v.hscroll = ((x - gutter) / track).clamp(0., 1.) * (content - track).max(0.);
                m.sync_scroll(index);
            }
            PaneDrag::Text => {
                // Past the top or the bottom, the text comes to the pointer.
                let v = m.view_mut(index);
                if y < 0. {
                    v.scroll = (v.scroll + y.max(-crate::metrics::line_h() * 3.)).max(0.);
                } else if y > height {
                    v.scroll = (v.scroll + (y - height).min(crate::metrics::line_h() * 3.)).min(v.max_scroll());
                }
                let line = v.line_at(y.clamp(0., height));
                let text = v.lines.lines.get(line).map_or(SharedString::default(), |l| l.text.clone());
                let hscroll = v.hscroll;
                let shaped = window.text_system().shape_line(
                    text.clone(),
                    px(crate::metrics::editor_font_size()),
                    &[TextRun {
                        len: text.len(),
                        font: mono(),
                        color: theme::text_normal(),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    }],
                    None,
                );
                let byte = shaped.closest_index_for_x(px((x - gutter + hscroll).max(0.)));
                if index < 2 {
                    let p = &mut m.panes[index];
                    p.anchor = p.anchor.or(Some(p.caret));
                    p.caret = (line, byte);
                } else if let Some(o) = m.output.as_mut() {
                    let raw = o.view.lines.lines.get(line).map_or(byte as u32, |l| l.raw(byte as u32)) as usize;
                    let at = o.edit.at_line(line, raw);
                    o.edit.buffer.select_to(at);
                }
                m.sync_scroll(index);
            }
            PaneDrag::None => {}
        }
        cx.notify();
    }

    pub(crate) fn end_merge_drag(&mut self) {
        if let Some(m) = self.tabs.get_mut(self.active).and_then(Tab::merge_shown_mut) {
            for i in 0..m.editor_count() {
                m.view_mut(i).drag = PaneDrag::None;
            }
        }
    }

    pub(super) fn merge_hover(&mut self, index: usize, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(m) = self.tabs.get_mut(self.active).and_then(Tab::merge_shown_mut) else { return };
        if index >= m.editor_count() {
            return;
        }
        let v = m.view_mut(index);
        let b = v.body.get();
        let (x, y) = ((e.position.x - b.origin.x).as_f32(), (e.position.y - b.origin.y).as_f32());
        let over = x < b.size.width.as_f32()
            - RULER_W
            - minimap_width(v.width, if index < 2 { pane_gutter() } else { out_gutter() });
        let hover =
            (over && y >= 0. && y < b.size.height.as_f32() && (y + v.scroll) < v.content()).then(|| v.line_at(y));
        let strip = !over && x < b.size.width.as_f32() - RULER_W && y >= 0. && y < b.size.height.as_f32();
        let changed = hover != v.hover || !v.pointer_in || strip != v.minimap_hover;
        v.minimap_hover = strip;
        v.hover = hover;
        v.pointer_in = true;
        if changed {
            cx.notify();
        }
    }

    /// A pane's keys: the caret, its selection, and Space's tick. Shift+Space takes the whole hunk.
    pub(super) fn merge_pane_key(&mut self, index: usize, key: &str, shift: bool, cx: &mut Context<Self>) {
        let Some(m) = self.tabs.get_mut(self.active).and_then(Tab::merge_shown_mut) else { return };
        let Some(p) = m.panes.get_mut(index) else { return };
        let (line, byte) = p.caret;
        let count = p.view.line_count();
        let page = (p.view.height / crate::metrics::line_h()).max(1.) as usize;
        let want = |p: &mut SidePane, n: usize| {
            let col = *p.want_col.get_or_insert(byte);
            (n, col.min(p.line_len(n)))
        };
        let at = match key {
            "space" => {
                let Some((id, i)) = p.data.region_at(line + 1) else { return };
                let side = p.side;
                self.merge_toggle(id, side, (!shift).then_some(i), cx);
                return;
            }
            "up" => want(p, line.saturating_sub(1)),
            "down" => want(p, (line + 1).min(count - 1)),
            "pageup" => want(p, line.saturating_sub(page)),
            "pagedown" => want(p, (line + page).min(count - 1)),
            "left" => {
                p.want_col = None;
                let text = p.view.lines.lines.get(line).map_or("", |l| l.text.as_ref());
                match text[..byte.min(text.len())].char_indices().next_back() {
                    Some((i, _)) => (line, i),
                    None if line > 0 => (line - 1, p.line_len(line - 1)),
                    None => (line, 0),
                }
            }
            "right" => {
                p.want_col = None;
                let text = p.view.lines.lines.get(line).map_or("", |l| l.text.as_ref());
                match text[byte.min(text.len())..].chars().next() {
                    Some(c) => (line, byte + c.len_utf8()),
                    None if line + 1 < count => (line + 1, 0),
                    None => (line, byte),
                }
            }
            "home" => {
                p.want_col = None;
                (line, 0)
            }
            "end" => {
                p.want_col = None;
                (line, p.line_len(line))
            }
            _ => return,
        };
        p.caret_to(at, shift);
        m.sync_scroll(index);
        cx.notify();
    }

    /// Right-click on the text: Copy; in the output, Cut and Paste too.
    pub(super) fn merge_text_menu(
        &mut self,
        index: usize,
        e: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::ui::menu::{self, MenuRow};
        let selected = self.merge_selected_text();
        let has = selected.is_some();
        let weak = cx.weak_entity();
        let (w1, text) = (weak.clone(), selected.clone().unwrap_or_default());
        let mut rows = vec![
            MenuRow::action("monaco.copySelection", "Copy", "copy", "Copy the selected text", move |_, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                let _ = &w1;
            })
            .disabled_if((!has).then_some("No text selected")),
        ];
        if index == 2 {
            let w2 = weak.clone();
            rows.push(MenuRow::action(
                "monaco.paste",
                "Paste",
                "clipboard-paste",
                "Paste at the caret",
                move |_, cx| {
                    if let Some(text) = cx.read_from_clipboard().and_then(|i| i.text()) {
                        w2.update(cx, |v, cx| v.merge_paste(&text, cx)).ok();
                    }
                },
            ));
        }
        menu::open_context(rows, e.position, window, cx);
    }

    pub(super) fn merge_paste(&mut self, text: &str, cx: &mut Context<Self>) {
        self.with_merge(cx, |m, _| {
            if let Some(o) = m.output.as_mut() {
                o.edit.buffer.replace(None, text, crate::ui::input::EditKind::Other);
            }
            m.after_output_edit();
            m.sync_scroll(2);
        });
        self.merge_colour_after_edit(cx);
    }

    pub(super) fn merge_copy_output(&mut self, cx: &mut Context<Self>) {
        let text = self
            .tabs
            .get(self.active)
            .and_then(Tab::merge_shown)
            .and_then(|m| m.output.as_ref())
            .map(|o| o.edit.text_to_save());
        if let Some(text) = text {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            crate::ui::toast::show("Copied", cx);
        }
    }

    /// The guard's Save, and then what was asked.
    pub(crate) fn merge_save_then(&mut self, go: crate::write::After, cx: &mut Context<Self>) {
        let Some(path) = self.tabs.get(self.active).and_then(Tab::merge_shown).map(|m| m.path.clone()) else { return };
        self.merge_after_save = Some((path, go));
        self.merge_save(false, cx);
    }

    /// The guard's Discard edits: the tool goes back to nothing ticked.
    pub(crate) fn merge_discard(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let repo = tab.id;
        let Some(m) = tab.merge_shown_mut() else { return };
        let Some(file) = m.file().cloned() else { return };
        let (base, generation, worktree) = (m.base.clone(), m.generation, m.worktree.clone());
        let picks = empty_picks(&file.segments);
        let tool = MergeTool::build(file, picks, base, generation, worktree, cx);
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo) {
            tab.merge = Some(tool);
        }
        self.colour_merge(repo, generation, cx);
        cx.notify();
    }
}
