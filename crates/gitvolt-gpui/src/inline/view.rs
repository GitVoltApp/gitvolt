//! The box as drawn: over a graph row's chips, in a sidebar row, or in a panel. Its hint or error is under it, floated
//! over what's there in the first two, so nothing moves.

use super::{NameBox, Named};
use crate::theme;
use crate::ui::input::TextInput;
use gpui::prelude::*;
use gpui::*;

/// The narrowest on a graph row: room for a name even in a narrow Branch/Tag column.
const ROW_MIN_W: f32 = 200.;
const NOTE_MAX_W: f32 = 420.;
const MESSAGE_MIN_W: f32 = 320.;

const TAG_INPUT_HINT: &str = "Enter: create the tag · Esc: cancel";
const TAG_NAME_NEXT_HINT: &str = "Enter: write its message · Esc: cancel";
const TAG_MESSAGE_HINT: &str = "Enter: create the tag · Shift+Enter: new line · Esc: cancel";
const RENAME_INPUT_HINT: &str = "Enter: rename · Esc: cancel";

/// `BRANCH_INPUT_HINT`.
fn branch_hint() -> String {
    format!("Enter: create and check out · {}: create only · Esc: cancel", crate::commands::display_chord("Mod+Enter"))
}

impl NameBox {
    fn hint(&self) -> String {
        match &self.what {
            Named::Branch { .. } => branch_hint(),
            Named::Tag { .. } if self.message.is_some() => TAG_MESSAGE_HINT.into(),
            Named::Tag { annotated: true, .. } => TAG_NAME_NEXT_HINT.into(),
            Named::Tag { .. } => TAG_INPUT_HINT.into(),
            Named::Rename { .. } => RENAME_INPUT_HINT.into(),
            Named::File => crate::manage::CREATE_FILE_HINT.into(),
        }
    }

    /// What's under the field, and whether it's an error.
    fn note(&self, cx: &App) -> (String, bool) {
        match self.error(cx).or_else(|| self.failed.clone()) {
            Some(e) => (e, true),
            None => (self.hint(), false),
        }
    }

    /// The field, `h` tall: red with an error, faded with a spinner while its write runs.
    fn field(&self, h: f32, error: bool, window: &Window, cx: &App) -> Stateful<Div> {
        let border = if error {
            theme::red()
        } else if self.name.read(cx).is_focused(window) {
            theme::blue()
        } else {
            theme::section_border()
        };
        div()
            .id("name-box-field")
            .role(Role::TextInput)
            .aria_label(self.label())
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(4.))
            .h(px(h))
            .px(px(6.))
            .bg(theme::app_bg())
            .border_1()
            .border_color(border)
            .rounded(px(3.))
            .text_color(theme::text_selected())
            .child(
                div().flex().flex_1().min_w_0().h_full().when(self.busy, |d| d.opacity(0.6)).child(self.name.clone()),
            )
            .when(self.busy, |d| d.child(crate::ui::spin::spinner("loader-circle", 12., theme::text_secondary())))
    }

    fn message_field(&self, message: &Entity<TextInput>) -> impl IntoElement {
        div()
            .id("name-box-message")
            .role(Role::TextInput)
            .aria_label("Tag message")
            .h(px(62.))
            .px(px(6.))
            .py(px(4.))
            .bg(theme::app_bg())
            .border_1()
            .border_color(theme::blue())
            .rounded(px(3.))
            .text_color(theme::text_selected())
            .when(self.busy, |d| d.opacity(0.6))
            .child(message.clone())
    }
}

/// The hint or the error, floated under the field.
fn floated_note((text, error): (String, bool)) -> Div {
    div()
        .max_w(px(NOTE_MAX_W))
        .px(px(6.))
        .py(px(2.))
        .rounded(px(3.))
        .text_size(px(11.))
        .font_weight(FontWeight::NORMAL)
        .whitespace_normal()
        .bg(theme::panel_bg1())
        .shadow(crate::ui::shadow(theme::shadow_popup(), 1., 4.))
        .text_color(if error { theme::red() } else { theme::text_normal() })
        .child(text)
}

fn note_width(text: &str, cx: &App) -> f32 {
    (crate::ui::text_width(text, 11., FontWeight::NORMAL, cx) + 12.).min(NOTE_MAX_W)
}

/// Over the row's chips: in its cell, floated above the rows. `room`: from the Branch / Tag column's left to the table's
/// right edge, which neither the field nor what's under it passes.
pub(crate) fn row_element(b: &NameBox, labels_w: f32, room: f32, window: &Window, cx: &App) -> AnyElement {
    let width = ROW_MIN_W.max(labels_w - 8.);
    let left = (room - width - 4.).min(4.);
    let note = b.note(cx);
    let focused = b.name.read(cx).is_focused(window);
    let field = b.field(crate::metrics::chip_h() + 4., note.1, window, cx);
    let shown = (note.1 || focused || b.message.is_some()).then_some(note);
    let message_w = width.max(MESSAGE_MIN_W);
    let below_w = match &shown {
        _ if b.message.is_some() => message_w,
        Some((t, _)) => note_width(t, cx),
        None => 0.,
    };
    let below_left = (room - left - below_w - 4.).min(0.);
    let shown = shown.map(floated_note);
    let below = match &b.message {
        Some(m) => Some(
            div()
                .flex()
                .flex_col()
                .gap(px(3.))
                .w(px(message_w))
                .child(
                    div()
                        .rounded(px(3.))
                        .shadow(crate::ui::shadow(theme::shadow_popup(), 1., 4.))
                        .child(b.message_field(m)),
                )
                .children(shown),
        ),
        None => shown.map(|n| div().flex().w(px(NOTE_MAX_W)).items_start().child(n.flex_none())),
    };
    deferred(
        div()
            .id("row-editor")
            .absolute()
            .left(px(left))
            .top_0()
            .bottom_0()
            .w(px(width))
            .flex()
            .items_center()
            .occlude()
            .cursor_default()
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .child(div().relative().flex().flex_1().min_w_0().child(field).children(
                below.map(|b| div().absolute().left(px(below_left)).top(px(crate::metrics::chip_h() + 7.)).child(b)),
            )),
    )
    .with_priority(1)
    .into_any_element()
}

/// In place of the name on a sidebar row: its text starts where the name's did.
pub(crate) fn side_element(b: &NameBox, window: &Window, cx: &App) -> AnyElement {
    let note = b.note(cx);
    let shown = note.1 || b.name.read(cx).is_focused(window);
    let field = b.field(22., note.1, window, cx).px(px(4.)).font_weight(FontWeight::NORMAL);
    div()
        .relative()
        .flex()
        .flex_1()
        .min_w_0()
        .ml(px(-5.))
        .child(field)
        .when(shown, |d| {
            d.child(
                deferred(
                    div()
                        .absolute()
                        .left_0()
                        .top(px(25.))
                        .flex()
                        .w(px(NOTE_MAX_W))
                        .items_start()
                        .child(floated_note(note).flex_none()),
                )
                .with_priority(1),
            )
        })
        .into_any_element()
}

/// What the panel holds under its title: the field, its hint or error.
pub(super) fn panel_element(b: Option<&NameBox>, window: &Window, cx: &App) -> AnyElement {
    let Some(b) = b else { return div().into_any_element() };
    let (note, error) = b.note(cx);
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(div().flex().child(b.field(26., error, window, cx)))
        .children(b.message.as_ref().map(|m| b.message_field(m)))
        .child(
            div().text_size(px(11.)).text_color(if error { theme::red() } else { theme::text_secondary() }).child(note),
        )
        .into_any_element()
}
