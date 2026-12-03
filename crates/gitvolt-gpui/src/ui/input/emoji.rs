//! `:` emoji completion in a field (`useCompletion.tsx`): the popup's keys, the pick, and its frame.

use super::buffer::EditKind;
use super::{EmojiPick, TextInput};
use crate::md::complete::{emoji_hits, find_trigger};
use crate::theme;
use gpui::prelude::*;
use gpui::*;

impl TextInput {
    /// A `:` opens the emoji completion (`emojiProvider`): the gitmojis matching what follows it first, with their meaning,
    /// then the other emojis.
    pub(crate) fn emoji_completion(mut self, pick: EmojiPick) -> Self {
        self.emoji = Some(pick);
        self
    }

    pub(super) fn emoji_move(&mut self, down: bool, cx: &mut Context<Self>) {
        let n = self.emoji_ui.hits.len().max(1);
        let a = &mut self.emoji_ui.active;
        *a = if down { (*a + 1) % n } else { (*a + n - 1) % n };
        self.emoji_ui.scroll.scroll_to_item(*a);
        cx.notify();
    }

    /// The pick replaces the `:` and what follows it to the caret, as one edit: Ctrl+Z takes it back.
    pub(super) fn emoji_insert(&mut self, i: usize, cx: &mut Context<Self>) {
        let (Some(pick), Some(t), Some(hit)) =
            (self.emoji, self.emoji_ui.trigger.clone(), self.emoji_ui.hits.get(i).cloned())
        else {
            return;
        };
        let token = match pick {
            EmojiPick::Shortcode => format!(":{}: ", hit.name),
            EmojiPick::Glyph => format!("{} ", hit.emoji),
        };
        let caret = self.buffer.caret();
        self.emoji_ui.open = false;
        self.edit(Some(t.start..caret.max(t.start)), &token, EditKind::Other, cx);
    }

    /// This frame's emoji completion, and its popup when it's open: under the trigger's colon (under the caret when the colon
    /// has scrolled out of a field's view), kept on screen, a shorter list in a short window.
    pub(super) fn emoji_frame(&mut self, focused: bool, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.emoji?;
        let caret = self.buffer.caret();
        let trigger = (!self.disabled && self.buffer.sel.is_empty() && self.buffer.marked.is_none())
            .then(|| find_trigger(self.buffer.flat(), caret))
            .flatten();
        let version = self.buffer.version();
        let p = &mut self.emoji_ui;
        let tag = trigger.as_ref().map_or(String::new(), |t| format!("{}:{}", t.start, t.query));
        if tag != p.tag {
            p.active = 0;
            p.tag = tag;
            p.scroll.set_offset(Point::default());
        }
        if trigger.is_none() {
            p.closed_at = None;
        }
        if let Some(at) = self.pasted {
            if at != version {
                self.pasted = None;
            } else if let Some(t) = &trigger {
                p.closed_at = Some(t.start);
                self.pasted = None;
            }
        }
        p.hits = trigger.as_ref().map(|t| emoji_hits(&t.query)).unwrap_or_default();
        p.open = focused && trigger.as_ref().is_some_and(|t| !p.hits.is_empty() && p.closed_at != Some(t.start));
        p.trigger = trigger.clone();
        if !p.open {
            return None;
        }
        let t = trigger?;
        // On screen, as the text is drawn: scrolled sideways in a field, up and down in a textarea.
        let shown = |at: usize| {
            self.point_of(at).map(|(p, line)| {
                (if self.multiline { point(p.x, p.y - self.scroll) } else { point(p.x - self.scroll, p.y) }, line)
            })
        };
        let (left_edge, right_edge) = (self.origin.x, self.origin.x + self.viewport.width);
        let (at, line) = shown(t.start)
            .filter(|(p, _)| self.multiline || (p.x >= left_edge && p.x <= right_edge))
            .or_else(|| shown(caret))?;
        let vp = window.viewport_size();
        let (vw, vh) = (vp.width.as_f32(), vp.height.as_f32());
        // The line, and the padding a field's box has around it (a commit summary's 8px): the popup keeps clear of the box's edge.
        const CLEAR: f32 = 4.;
        let anchor = crate::ui::place::Rect {
            left: at.x.as_f32(),
            right: at.x.as_f32(),
            top: at.y.as_f32() - CLEAR,
            bottom: (at.y + line).as_f32() + CLEAR,
        };
        const ROW_LINE: f32 = 20.;
        const ROW: f32 = 3. * 2. + ROW_LINE;
        const MIN_HEIGHT: f32 = 96.;
        let natural = self.emoji_ui.hits.len() as f32 * ROW + 10.;
        let h = natural.min(crate::ui::place::popover_room(anchor, vh)).max(natural.min(MIN_HEIGHT)).min(260.);
        let w = 420f32.min(vw * 0.9);
        let (left, top) = crate::ui::place::place_popover(Some(anchor), w, h, vw, vh);
        let current = self.emoji_ui.active.min(self.emoji_ui.hits.len().saturating_sub(1));
        let rows: Vec<AnyElement> = self
            .emoji_ui
            .hits
            .iter()
            .enumerate()
            .map(|(i, hit)| {
                let on = i == current;
                let row = div()
                    .id(SharedString::from(format!("emoji-opt-{}", hit.name)))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(8.))
                    .py(px(3.))
                    .h(px(ROW))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_color(if on { theme::text_selected() } else { theme::text_normal() })
                    .when(on, |d| d.bg(theme::selected_row()))
                    .on_mouse_move(cx.listener(move |this, e: &MouseMoveEvent, _, cx| {
                        let was = this.emoji_ui.pointer.replace(e.position);
                        if was.is_some_and(|p| p != e.position) && this.emoji_ui.active != i {
                            this.emoji_ui.active = i;
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |this, _, _, cx| this.emoji_insert(i, cx)))
                    // The glyph a line of its own size: on the text's 12px line it sat low, its foot cut off.
                    .child(
                        div()
                            .flex_none()
                            .w(px(19.6))
                            .h(px(ROW_LINE))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(14.))
                            .line_height(px(ROW_LINE))
                            .child(hit.emoji.clone()),
                    )
                    .child(div().flex_none().child(format!(":{}:", hit.name)))
                    .when_some(hit.description.clone(), |d, text| {
                        d.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .when(!on, |d| d.text_color(theme::text_secondary()))
                                .when(on, |d| d.opacity(0.8))
                                .child(text),
                        )
                    });
                crate::ui::anchor(format!("emoji-opt:{}", hit.name), row).into_any_element()
            })
            .collect();
        let list = div()
            .id("md-emoji-pop")
            .occlude()
            .w(px(w))
            .max_h(px(h))
            .overflow_y_scroll()
            .restrict_scroll_to_axis()
            .track_scroll(&self.emoji_ui.scroll)
            .p(px(4.))
            .rounded(px(6.))
            .border_1()
            .border_color(theme::wip_input_border())
            .bg(theme::panel_bg1())
            .shadow(crate::ui::shadow(theme::shadow_popup(), 6., 18.))
            .text_size(px(12.))
            .line_height(relative(1.4))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .children(rows);
        Some(
            deferred(anchored().position(point(px(left), px(top))).child(crate::ui::anchor("emoji-pop", list)))
                .with_priority(1)
                .into_any_element(),
        )
    }
}
