//! The platform's text input (IME) for a field: ranges in UTF-16, as the OS asks for them.

use super::buffer::EditKind;
use super::{InputEvent, TextInput};
use gpui::prelude::*;
use gpui::*;
use std::ops::Range;

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let r = self.buffer.range_from_utf16(&range);
        actual.replace(self.buffer.range_to_utf16(&r));
        Some(self.buffer.slice(r).into_owned())
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        Some(UTF16Selection { range: self.buffer.range_to_utf16(&self.buffer.sel), reversed: self.buffer.reversed })
    }

    fn set_selected_text_range(&mut self, range: Range<usize>, window: &mut Window, cx: &mut Context<Self>) {
        self.buffer.sel = self.buffer.range_from_utf16(&range);
        self.buffer.reversed = false;
        window.notify_text_selection_changed(&self.focus);
        self.moved(cx);
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.buffer.len_utf16())
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.buffer.marked.as_ref().map(|r| self.buffer.range_to_utf16(r))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.buffer.marked = None;
        window.notify_text_input_changed(&self.focus);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.disabled {
            return;
        }
        let range = range.map(|r| self.buffer.range_from_utf16(&r));
        // A character with the control or platform key isn't text; the platform may still offer it.
        if text.chars().any(|c| c.is_control() && c != '\n' && c != '\t') {
            return;
        }
        self.edit(range, text, EditKind::Typing, cx);
        window.notify_text_input_changed(&self.focus);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.disabled || self.read_only {
            return;
        }
        let range = range.map(|r| self.buffer.range_from_utf16(&r));
        // `selected` counts UTF-16 units within `text`.
        let selected = selected.map(|s| {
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
            map(s.start)..map(s.end)
        });
        self.buffer.replace_marked(range, text, selected);
        self.spelling.typing = true;
        self.follow_caret = true;
        window.notify_text_input_changed(&self.focus);
        cx.emit(InputEvent::Changed);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let r = self.buffer.range_from_utf16(&range);
        let (a, b) = (self.position_of(r.start), self.position_of(r.end));
        let shift = if self.multiline { point(px(0.), -self.scroll) } else { point(-self.scroll, px(0.)) };
        Some(Bounds::from_corners(bounds.origin + a + shift, bounds.origin + b + shift + point(px(0.), self.line_h)))
    }

    fn selection_bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        self.bounds_for_range(range, bounds, window, cx).into_iter().collect()
    }

    fn character_index_for_point(&mut self, p: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        let at = self.index_at(p);
        Some(self.buffer.to_utf16(at))
    }
}
