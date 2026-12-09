//! The merge panel's input: press and drag in an editor, hover, keys, the text menu, paste, copy, and Save or Discard first.

use super::SCROLLBAR_H;
use crate::app::{GitVolt, Tab};
use crate::diff::motion::{self, At, Text};
use crate::diff::view::mono;
use crate::merge::model::empty_picks;
use crate::merge::{HUNK_W, MergeTool, PaneDrag, RULER_W, minimap_width, out_gutter, pane_gutter};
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
        // The minimap and the ruler.
        if x >= width - RULER_W - mini {
            let minimap = x < width - RULER_W;
            let v = m.view_mut(index);
            v.press_strip(minimap, y, height);
            v.drag = PaneDrag::Strip { minimap };
            m.sync_scroll(index);
            cx.notify();
            return;
        }
        // The sideways scrollbar, along the bottom: taken where it was pressed, as the diff's; a press on the track centres
        // the thumb there first.
        let pane = v.hpane(gutter);
        if pane.max() > 0. && y >= height - SCROLLBAR_H && x >= gutter {
            let v = m.view_mut(index);
            let along = x - gutter;
            let (len, start) = pane.thumb(v.hscroll);
            v.grab = if (start..start + len).contains(&along) { along - start } else { len / 2. };
            v.hscroll = pane.scroll_for(along - v.grab);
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
        let byte = m.view(index).lines.lines.get(line).map_or(byte, |l| l.snap(byte, None));
        window.focus(&m.view(index).focus.clone(), cx);
        m.last_pressed = index;
        m.drag_unit = None;
        if index < 2 {
            let p = &mut m.panes[index];
            p.want_col = None;
            match e.click_count {
                2 => {
                    let (a, z) = crate::diff::view::word_at(&text, byte);
                    p.anchor = Some((line, a));
                    p.caret = (line, z);
                    m.drag_unit = Some(((line, a), (line, z), false));
                }
                n if n >= 3 => {
                    let (a, z) = motion::line_select(&p.view.lines.lines[..], line);
                    p.anchor = Some((a.line, a.byte));
                    p.caret = (z.line, z.byte);
                    m.drag_unit = Some(((a.line, a.byte), (z.line, z.byte), true));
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
                2 => o.edit.buffer.sel = o.edit.word_range(at),
                n if n >= 3 => o.edit.buffer.sel = o.edit.line_with_break(at),
                _ if e.modifiers.shift => o.edit.buffer.select_to(at),
                _ => o.edit.buffer.move_to(at),
            }
            o.edit.want_col = None;
            if e.click_count >= 2 {
                // As shown, where the drag reads the pointer.
                let shown = |at: usize| {
                    let a = o.edit.at(at);
                    (a.line, o.view.lines.lines.get(a.line).map_or(a.byte, |l| l.display(a.byte as u32) as usize))
                };
                m.drag_unit = Some((shown(o.edit.buffer.sel.start), shown(o.edit.buffer.sel.end), e.click_count >= 3));
            }
        }
        m.view_mut(index).drag = PaneDrag::Text;
        cx.notify();
        self.find_follow_editor(index, cx);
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
            cx.notify();
            return;
        }
        let v = m.view(index);
        let b = v.body.get();
        let (x, y) = ((e.position.x - b.origin.x).as_f32(), (e.position.y - b.origin.y).as_f32());
        let gutter = if index < 2 { pane_gutter() } else { out_gutter() };
        let height = b.size.height.as_f32();
        match v.drag {
            PaneDrag::Strip { minimap } => {
                m.view_mut(index).drag_strip(minimap, y, height);
                m.sync_scroll(index);
            }
            PaneDrag::Horizontal => {
                let pane = v.hpane(gutter);
                let v = m.view_mut(index);
                v.hscroll = pane.scroll_for(x - gutter - v.grab);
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
                let byte = v.lines.lines.get(line).map_or(byte, |l| l.snap(byte, None));
                // After a double or triple click, by words or lines, the clicked one kept.
                let unit = m.drag_unit.map(|((sl, sb), (el, eb), whole)| {
                    let (s, e) = (At::new(sl, sb), At::new(el, eb));
                    let lines = &m.view(index).lines.lines[..];
                    if whole {
                        motion::line_drag(lines, line, (s, e))
                    } else {
                        let h = motion::word_drag(lines.line(line).as_ref(), At::new(line, byte), (s, e));
                        (if h <= s { e } else { s }, h)
                    }
                });
                if index < 2 {
                    let p = &mut m.panes[index];
                    match unit {
                        Some((a, h)) => {
                            p.anchor = Some((a.line, a.byte));
                            p.caret = (h.line, h.byte);
                        }
                        None => {
                            p.anchor = p.anchor.or(Some(p.caret));
                            p.caret = (line, byte);
                        }
                    }
                } else if let Some(o) = m.output.as_mut() {
                    let raw_of = |o: &crate::merge::Output, at: At| {
                        let raw = o.view.lines.lines.get(at.line).map_or(at.byte as u32, |l| l.raw(at.byte as u32));
                        o.edit.at_line(at.line, raw as usize)
                    };
                    match unit {
                        Some((a, h)) => {
                            let (a, h) = (raw_of(o, a), raw_of(o, h));
                            o.edit.select(a, h);
                        }
                        None => {
                            let at = raw_of(o, At::new(line, byte));
                            o.edit.buffer.select_to(at);
                        }
                    }
                }
                m.sync_scroll(index);
            }
            PaneDrag::None => {}
        }
        cx.notify();
    }

    pub(crate) fn end_merge_drag(&mut self, cx: &mut Context<Self>) {
        if let Some(m) = self.tabs.get_mut(self.active).and_then(Tab::merge_shown_mut) {
            for i in 0..m.editor_count() {
                // A held thumb's colour goes.
                if matches!(
                    std::mem::replace(&mut m.view_mut(i).drag, PaneDrag::None),
                    PaneDrag::Strip { .. } | PaneDrag::Horizontal
                ) {
                    cx.notify();
                }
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
        use crate::diff::view::CaretMove;
        let to = match key {
            "space" => {
                let Some(m) = self.tabs.get_mut(self.active).and_then(Tab::merge_shown_mut) else { return };
                let Some(p) = m.panes.get(index) else { return };
                let Some((id, i)) = p.data.region_at(p.caret.0 + 1) else { return };
                let side = p.side;
                self.merge_toggle(id, side, (!shift).then_some(i), cx);
                return;
            }
            "up" => CaretMove::Up,
            "down" => CaretMove::Down,
            "pageup" => CaretMove::PageUp,
            "pagedown" => CaretMove::PageDown,
            "left" => CaretMove::Left,
            "right" => CaretMove::Right,
            "home" => CaretMove::Home,
            "end" => CaretMove::End,
            _ => return,
        };
        self.merge_caret(index, to, shift, cx);
    }

    /// A pane's caret moves as a read-only Monaco's (`diff::motion`); `select` keeps or starts a selection.
    pub(super) fn merge_caret(
        &mut self,
        index: usize,
        to: crate::diff::view::CaretMove,
        select: bool,
        cx: &mut Context<Self>,
    ) {
        use crate::diff::view::CaretMove;
        let Some(m) = self.tabs.get_mut(self.active).and_then(Tab::merge_shown_mut) else { return };
        let Some(p) = m.panes.get_mut(index) else { return };
        let lines = &p.view.lines.lines[..];
        let tab = crate::metrics::tab_size();
        let page = ((p.view.height / crate::metrics::line_h()).floor() as usize).saturating_sub(2).max(1);
        let head = At::new(p.caret.0, p.caret.1);
        let (from, upto) = match p.anchor.map(|(l, b)| At::new(l, b)) {
            Some(a) if a < head => (a, head),
            Some(a) => (head, a),
            None => (head, head),
        };
        let collapse = from != upto && !select;
        let vertical = matches!(to, CaretMove::Up | CaretMove::Down | CaretMove::PageUp | CaretMove::PageDown);
        let mut want = if vertical { p.want_col } else { None };
        let at = match to {
            CaretMove::Left if collapse => from,
            CaretMove::Right if collapse => upto,
            CaretMove::Up if collapse => motion::vertical(lines, from, -1, &mut want, tab),
            CaretMove::Down if collapse => motion::vertical(lines, upto, 1, &mut want, tab),
            CaretMove::Left => motion::left(lines, head),
            CaretMove::Right => motion::right(lines, head),
            CaretMove::Up => motion::vertical(lines, head, -1, &mut want, tab),
            CaretMove::Down => motion::vertical(lines, head, 1, &mut want, tab),
            CaretMove::PageUp => motion::vertical(lines, head, -(page as isize), &mut want, tab),
            CaretMove::PageDown => motion::vertical(lines, head, page as isize, &mut want, tab),
            CaretMove::WordLeft => motion::word_left(lines, head),
            CaretMove::WordRight => motion::word_right(lines, head),
            CaretMove::Home => At::new(head.line, motion::home(&lines.line(head.line), head.byte)),
            CaretMove::LineStart => At::new(head.line, 0),
            CaretMove::End => At::new(head.line, Text::len(lines, head.line)),
            CaretMove::DocStart => At::default(),
            CaretMove::DocEnd => {
                let last = Text::count(lines) - 1;
                At::new(last, Text::len(lines, last))
            }
        };
        let at = At::new(at.line, lines.get(at.line).map_or(at.byte, |l| l.snap(at.byte, to.tab_edge())));
        p.caret_to((at.line, at.byte), select);
        p.want_col = if vertical { want } else { None };
        m.sync_scroll(index);
        cx.notify();
    }

    /// A pane's keys with a modifier (`diff::view::text_key`): the word moves, the text's ends, a line's or a page's
    /// scroll, and macOS' own. False: not one of them.
    pub(super) fn merge_pane_chord(&mut self, index: usize, k: &Keystroke, cx: &mut Context<Self>) -> bool {
        self.merge_pane_chord_on(index, k, cfg!(target_os = "macos"), cx)
    }

    pub(crate) fn merge_pane_chord_on(
        &mut self,
        index: usize,
        k: &Keystroke,
        mac: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        use crate::diff::view::TextKey;
        let line_h = crate::metrics::line_h();
        let by = match crate::diff::view::text_key(k, mac) {
            Some(TextKey::Move(to)) => {
                self.merge_caret(index, to, k.modifiers.shift, cx);
                return true;
            }
            Some(TextKey::Lines(n)) => n * line_h,
            Some(TextKey::Pages(n)) => {
                let Some(t) = self.tabs.get(self.active).and_then(Tab::merge_shown) else { return false };
                let page = ((t.view(index).height / line_h).floor() as usize).saturating_sub(2).max(1);
                n * page as f32 * line_h
            }
            None => return false,
        };
        let Some(t) = self.tabs.get_mut(self.active).and_then(Tab::merge_shown_mut) else { return false };
        t.view_mut(index).scroll_by(by);
        t.sync_scroll(index);
        cx.notify();
        true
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
            .disabled_if((!has).then_some("Nothing selected")),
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
        self.merge_output_changed(cx);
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
            tab.put_merge(Some(tool));
        }
        self.colour_merge(repo, generation, cx);
        self.find_after_merge_edit(cx);
        cx.notify();
    }
}
