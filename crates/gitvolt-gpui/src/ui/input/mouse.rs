//! A field's pointer: press, double and triple click, drag to select, the scroll past an edge, middle-click paste.

use super::TextInput;
use super::buffer::EditKind;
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
        self.selecting = true;
        self.drag_unit = e.click_count.clamp(1, 3) as u8;
        if e.modifiers.shift {
            self.buffer.select_to(at);
            self.drag_origin = self.buffer.sel.clone();
        } else {
            match self.drag_unit {
                1 => self.buffer.move_to(at),
                2 => {
                    let w = self.buffer.word_at(at);
                    self.buffer.sel = w;
                    self.buffer.reversed = false;
                }
                _ => {
                    let l = if self.multiline { self.buffer.line_at(at) } else { 0..self.buffer.text.len() };
                    self.buffer.sel = l;
                    self.buffer.reversed = false;
                }
            }
            self.drag_origin = self.buffer.sel.clone();
        }
        self.moved(cx);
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
                let around = if unit == 2 {
                    self.buffer.word_at(at)
                } else if self.multiline {
                    self.buffer.line_at(at)
                } else {
                    0..self.buffer.text.len()
                };
                let o = self.drag_origin.clone();
                self.buffer.sel = o.start.min(around.start)..o.end.max(around.end);
                self.buffer.reversed = at < o.start;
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
        if let Some(text) = cx.read_from_primary().and_then(|i| i.text()) {
            self.edit(None, &text, EditKind::Other, cx);
            self.pasted = Some(self.buffer.version());
        }
    }
}
