//! A field's pointer: press, double and triple click, drag to select, the scroll past an edge, a selection dragged to move
//! it, middle-click paste.

use super::buffer::EditKind;
use super::{DragText, TextInput, words};
use gpui::prelude::*;
use gpui::*;

impl TextInput {
    pub(super) fn on_mouse_down(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.disabled {
            return;
        }
        window.focus(&self.focus, cx);
        window.prevent_default();
        let at = self.index_at(e.position);
        let sel = self.buffer.sel.clone();
        // On the selection: a drag moves it, a release puts the caret there (`on_mouse_up`).
        if e.click_count == 1 && !e.modifiers.shift && !self.read_only && !self.secret && sel.start < at && at < sel.end
        {
            self.drag_text = Some(DragText { from: sel, press: e.position, drop: None });
            return cx.notify();
        }
        self.selecting = true;
        if e.modifiers.shift {
            // As Chromium's: after a double or triple click, by words or paragraphs.
            self.drag_unit = self.sel_unit;
            if self.drag_unit == 1 {
                self.buffer.select_to(at);
                self.drag_origin = self.buffer.sel.clone();
                self.moved(cx);
            } else {
                self.drag_origin = sel;
                self.drag_to(e.position, cx);
            }
            return;
        }
        self.drag_unit = e.click_count.clamp(1, 3) as u8;
        self.buffer.move_to(at);
        if self.drag_unit > 1 {
            self.buffer.sel = self.unit_at(self.drag_unit, at);
        }
        self.drag_origin = self.buffer.sel.clone();
        self.moved(cx);
        self.sel_unit = self.drag_unit;
    }

    /// A dragged selection's pointer, anywhere in the window: the drop point under it once it has gone a few pixels, none
    /// outside the field.
    pub(super) fn drag_text_to(&mut self, e: &MouseMoveEvent, inside: bool, cx: &mut Context<Self>) {
        let Some(drag) = self.drag_text.as_ref() else { return };
        if e.pressed_button != Some(MouseButton::Left) {
            self.drag_text = None;
            return cx.notify();
        }
        let d = e.position - drag.press;
        if drag.drop.is_none() && d.x.as_f32().powi(2) + d.y.as_f32().powi(2) < 9. {
            return;
        }
        let at = inside.then(|| self.index_at(e.position));
        if let Some(drag) = self.drag_text.as_mut() {
            drag.drop = at.or(Some(usize::MAX));
        }
        cx.notify();
    }

    /// A double click's word, a triple click's paragraph (and its line break, in a textarea), or a field's whole text.
    fn unit_at(&self, unit: u8, at: usize) -> std::ops::Range<usize> {
        if unit == 2 {
            words::word_at(&self.buffer, at)
        } else if self.multiline {
            words::paragraph_at(&self.buffer, at)
        } else {
            0..self.buffer.len()
        }
    }

    pub(super) fn on_mouse_up(&mut self, e: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.selecting = false;
        let Some(drag) = self.drag_text.take() else { return };
        match drag.drop {
            // Dropped on itself or outside the field: nothing moves.
            Some(at) if (at >= drag.from.start && at <= drag.from.end) || at > self.buffer.len() => {}
            Some(at) => {
                let text = self.buffer.slice(drag.from.clone()).into_owned();
                // Ctrl copies, as Chromium's on Linux; Alt on macOS.
                let copy = if cfg!(target_os = "macos") { e.modifiers.alt } else { e.modifiers.control };
                let mut ops = vec![(at..at, text.clone())];
                if !copy {
                    ops.push((drag.from.clone(), String::new()));
                }
                ops.sort_by_key(|(r, _)| r.start);
                self.buffer.apply_ops(&ops);
                let start = if copy || at < drag.from.start { at } else { at - drag.from.len() };
                self.buffer.sel = start..start + text.len();
                self.buffer.reversed = false;
                self.edited(cx);
            }
            None => {
                let at = self.index_at(drag.press);
                self.buffer.move_to(at);
                self.sel_unit = 1;
                self.moved(cx);
            }
        }
        cx.notify();
    }

    pub(super) fn on_mouse_move(&mut self, e: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selecting || e.pressed_button != Some(MouseButton::Left) {
            return;
        }
        self.drag_to(e.position, cx);
    }

    /// The press's selection to the text under `position`, which may be past the text's edge: the caret goes there, and the view
    /// follows it.
    pub(super) fn drag_to(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let at = self.index_at(position);
        match self.drag_unit {
            1 => self.buffer.select_to(at),
            unit => {
                let around = self.unit_at(unit, at);
                (self.buffer.sel, self.buffer.reversed) = words::extend(self.drag_origin.clone(), around, at);
            }
        }
        self.moved(cx);
    }

    /// Whether `position` is past the text's edge, the way the view scrolls: sideways in a field, up or down in a textarea.
    pub(super) fn past_edge(&self, position: Point<Pixels>) -> bool {
        let p = position - self.origin;
        if self.multiline {
            p.y < px(0.) || p.y > self.viewport.height
        } else {
            p.x < px(0.) || p.x > self.viewport.width
        }
    }

    /// A press held past the text's edge scrolls on, as a browser's field does: each step takes the selection to the text under
    /// the pointer, which the scroll has moved on, so it goes the faster the further out the pointer is. Only while the press
    /// selects; it ends with the press, and after a second of nothing to scroll (the text's end, or a release outside the
    /// window, which never arrives): the next move starts it again.
    pub(super) fn drag_scroll(&mut self, cx: &mut Context<Self>) {
        if self.drag_scrolling {
            return;
        }
        self.drag_scrolling = true;
        cx.spawn(async move |this, cx| {
            let mut still = 0;
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(50)).await;
                let go_on = this
                    .update(cx, |i, cx| {
                        let Some(at) = i.drag_pos.filter(|_| i.selecting && still < 20) else {
                            i.drag_scrolling = false;
                            return false;
                        };
                        let before = i.buffer.sel.clone();
                        if i.past_edge(at) {
                            i.drag_to(at, cx);
                        }
                        still = if i.buffer.sel == before { still + 1 } else { 0 };
                        true
                    })
                    .unwrap_or(false);
                if !go_on {
                    return;
                }
            }
        })
        .detach();
    }

    pub(super) fn on_middle_down(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.disabled {
            return;
        }
        window.focus(&self.focus, cx);
        let at = self.index_at(e.position);
        self.buffer.move_to(at);
        if let Some(text) = crate::ui::read_primary(cx) {
            self.edit(None, &text, EditKind::Other, cx);
            self.pasted = Some(self.buffer.version());
            self.last_paste = self.pasted;
        }
    }
}
