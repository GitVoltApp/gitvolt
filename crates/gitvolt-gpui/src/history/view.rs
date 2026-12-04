//! The File History panel: the commit list, its end, the File / Changes switch and the header.

use super::blame::{BlameState, blame_strip};
use super::{FileHistory, HISTORY_H, HistoryRow, HistoryView, LIST_MAX, LIST_MIN, LIST_W, ROW_H};
use crate::app::{GitVolt, KeyArea, Tab, icon};
use crate::details::{avatar, segment, segmented};
use crate::diff::view::{ToolbarKind, diff_body, toolbar};
use crate::format::relative_time;
use crate::model::SHORT_SHA;
use crate::theme;
use gpui::prelude::*;
use gpui::*;

fn sha_button(sha: SharedString, cx: &mut Context<GitVolt>) -> impl IntoElement + use<> {
    let short: String = sha.chars().take(SHORT_SHA).collect();
    let id: SharedString = format!("copy-{sha}").into();
    let copy = format!("Copy {sha}");
    let button = div()
        .id(id)
        .flex_none()
        .font_family(crate::app::MONO_FONT)
        .text_size(px(11.))
        .text_color(theme::text_secondary())
        .cursor_pointer()
        .child(short)
        .on_click(cx.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            cx.write_to_clipboard(ClipboardItem::new_string(sha.to_string()));
            this.show_toast("Copied", cx);
        }));
    crate::ui::tooltip::tip(copy, button)
}

fn history_row(r: &HistoryRow, on: bool, cx: &mut Context<GitVolt>) -> AnyElement {
    let sha = r.sha.clone();
    let id: SharedString = format!("fh-{sha}").into();
    let meta = format!("{} · {}", relative_time(r.time, crate::format::now()), r.author);
    div()
        .id(id)
        .flex()
        .w_full()
        .h(px(ROW_H))
        .items_center()
        .gap(px(8.))
        .px(px(8.))
        .py(px(4.))
        .text_color(if on { theme::text_selected() } else { theme::text_normal() })
        .when(on, |d| d.bg(theme::selected_row()))
        .when(!on, |d| d.hover(|d| d.bg(theme::hover_row())))
        .on_click(cx.listener(move |this, _, _, cx| {
            if let Some(tab) = this.tabs.get_mut(this.active) {
                tab.keys = KeyArea::History;
            }
            this.select_history_row(sha.clone(), cx);
            cx.notify();
        }))
        .child(avatar(&r.author, &r.email, 20.))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .items_baseline()
                        .child(div().flex_1().min_w_0().truncate().child(r.summary.clone()))
                        .child(sha_button(r.sha.clone(), cx)),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(11.))
                        .line_height(px(15.4))
                        .text_color(theme::text_secondary())
                        .child(meta),
                ),
        )
        .into_any_element()
}

/// What follows the rows: a failure, "Load more", or where the history ends.
fn list_end(h: &FileHistory, cx: &mut Context<GitVolt>) -> AnyElement {
    let mut out = div().flex().flex_col().w_full().text_color(theme::text_secondary());
    if let Some(e) = &h.error {
        out = out.child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(4.))
                .px(px(8.))
                .py(px(6.))
                .child(format!("Couldn't load the history: {e}"))
                .child(
                    div()
                        .id("fh-retry")
                        .cursor_pointer()
                        .text_color(theme::blue())
                        .child("Retry")
                        .on_click(cx.listener(|this, _, _, cx| this.load_history(cx))),
                ),
        );
    }
    if h.more && h.error.is_none() {
        let loading = h.loading;
        out = out.child(
            div().flex().justify_center().m(px(8.)).child(
                div()
                    .id("fh-more")
                    .px(px(8.))
                    .py(px(2.))
                    .rounded(px(4.))
                    .bg(theme::control_bg())
                    .when(!loading, |d| {
                        d.hover(|d| d.bg(theme::control_hover_bg()))
                            .on_click(cx.listener(|this, _, _, cx| this.load_history(cx)))
                    })
                    .child(if loading { "Loading…" } else { "Load more" }),
            ),
        );
    }
    if let Some(added) = h.end() {
        out = out.child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(2.))
                .p(px(8.))
                .text_size(px(12.))
                .line_height(px(16.8))
                .when(h.rows.is_empty(), |d| d.child(format!("No commit changed {}", h.path)))
                .when_some(added, |d, sha| {
                    d.child(div().flex().items_center().gap(px(3.)).child("Added in").child(sha_button(sha, cx)))
                })
                .child("End of history"),
        );
    }
    out.into_any_element()
}

fn view_switch(view: HistoryView, cx: &mut Context<GitVolt>) -> AnyElement {
    segmented(vec![
        segment("fh-file", "File", view == HistoryView::File, true)
            .on_click(cx.listener(|this, _, _, cx| this.set_history_view(HistoryView::File, cx)))
            .into_any_element(),
        segment("fh-changes", "Changes", view == HistoryView::Changes, true)
            .on_click(cx.listener(|this, _, _, cx| this.set_history_view(HistoryView::Changes, cx)))
            .into_any_element(),
    ])
    .into_any_element()
}

pub(crate) fn history_panel(
    tab: &Tab,
    width: f32,
    edge: &FocusHandle,
    window: &Window,
    cx: &mut Context<GitVolt>,
) -> Option<AnyElement> {
    let h = tab.history.as_ref()?;
    let diff = tab.diff.as_ref();
    let no_blame_why = h.no_blame_why(diff);
    let no_blame = no_blame_why.is_some();
    let pressed = !no_blame && h.blame_on;
    let list_w = h.list_w;
    let header = div()
        .flex()
        .flex_none()
        .h(px(HISTORY_H))
        .items_center()
        .bg(theme::file_bar_bg())
        .border_b_1()
        .border_color(theme::section_border())
        .child(
            div()
                .flex_none()
                .w(px(list_w))
                .truncate()
                .px(px(8.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text_selected())
                .flex()
                .gap(px(3.))
                .child("File History:")
                .child(div().min_w_0().truncate().font_weight(FontWeight::NORMAL).child(h.path.clone())),
        )
        .child(
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .justify_between()
                .pl(px(4.))
                .pr(px(8.))
                .child(crate::ui::tooltip::tip(
                    no_blame_why.unwrap_or(if pressed {
                        "Hide who last changed each line"
                    } else {
                        "Show who last changed each line"
                    }),
                    div()
                        .id("blame-toggle")
                        .px(px(8.))
                        .py(px(2.))
                        .rounded(px(4.))
                        .text_color(theme::text_secondary())
                        .when(pressed, |d| d.bg(theme::selected_row()).text_color(theme::text_selected()))
                        .when(no_blame, |d| d.opacity(0.5))
                        .when(!no_blame, |d| {
                            d.cursor_pointer().on_click(cx.listener(|this, _, _, cx| this.toggle_blame(cx)))
                        })
                        .child("Blame"),
                ))
                .child(crate::ui::tooltip::tip(
                    "Close (Esc)",
                    div()
                        .id("history-close")
                        .cursor_pointer()
                        .flex()
                        .flex_none()
                        .size(px(22.))
                        .items_center()
                        .justify_center()
                        .rounded(px(3.))
                        .hover(|d| d.bg(theme::control_hover_bg()))
                        .on_click(cx.listener(|this, _, _, cx| this.close_history(cx)))
                        .child(icon("x", 14., theme::text_secondary())),
                )),
        );
    let rows = h.rows.clone();
    let selected = h.selected.clone();
    let items = list(
        h.list.clone(),
        cx.processor(move |this, ix: usize, _, cx| match rows.get(ix) {
            Some(r) => history_row(r, Some(&r.sha) == selected.as_ref(), cx),
            None => this
                .tabs
                .get(this.active)
                .and_then(|t| t.history.as_ref())
                .map_or_else(|| div().into_any_element(), |h| list_end(h, cx)),
        }),
    )
    .flex_1()
    .min_h_0();
    let left = div()
        .flex()
        .flex_col()
        .flex_none()
        .w(px(list_w))
        .h_full()
        .min_h_0()
        .border_r_1()
        .border_color(theme::section_border())
        .bg(theme::panel_bg())
        .child(items);
    let editor = width - list_w;
    let margin = h.margin(diff, editor);
    let right = div().flex().flex_col().flex_1().min_w_0().min_h_0().when_some(diff, |d, diff| {
        d.child(toolbar(diff, ToolbarKind::History(view_switch(h.view, cx)), editor, cx)).child(
            div()
                .relative()
                .flex()
                .flex_1()
                .min_h_0()
                .when(margin > 0., |d| d.child(blame_strip(h, diff, margin, window, cx)))
                .child({
                    diff.has_keys.set(tab.keys == crate::app::KeyArea::Diff);
                    diff_body(diff, editor - margin, &tab.zoom_input, None, cx)
                })
                .when_some(blame_failure(h), |d, e| {
                    d.child(
                        div()
                            .absolute()
                            .left(px(8.))
                            .bottom(px(8.))
                            .px(px(8.))
                            .py(px(4.))
                            .rounded(px(4.))
                            .bg(theme::panel_bg1())
                            .text_color(theme::text_secondary())
                            .child(format!("Couldn't load the blame: {e}")),
                    )
                }),
        )
    });
    // ←/→ 16 px, Home, End and Enter while it has the keyboard, as the panels' edges (`PanelResizer`).
    let resizer = crate::ui::tooltip::resize_tip(
        div()
            .id("fh-resizer")
            .role(Role::Splitter)
            .aria_label("Resize commit list")
            .absolute()
            .top_0()
            .bottom_0()
            .left(px(list_w - 2.))
            .w(px(4.))
            .cursor(CursorStyle::ResizeColumn)
            .hover(|d| d.bg(theme::blue()))
            .track_focus(edge)
            .focus_visible(|d| d.bg(theme::blue()))
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                if this.edge_key(crate::sidebar::Edge::History, &e.keystroke, cx) {
                    cx.stop_propagation();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    window.focus(&this.edge_focus[5], cx);
                    this.with_history(|h| h.resizing = Some((e.position.x.as_f32(), h.list_w)));
                }),
            )
            .on_click(cx.listener(|this, e: &ClickEvent, _, cx| {
                // A double click resets it.
                if e.click_count() == 2 {
                    this.with_history(|h| h.list_w = LIST_W);
                    this.keep_list_w();
                    cx.notify();
                }
            })),
    );
    Some(
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .bg(theme::app_bg())
            .child(header)
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                        let resizing =
                            this.tabs.get(this.active).and_then(|t| t.history.as_ref()).and_then(|h| h.resizing);
                        if let (Some((from, w)), Some(MouseButton::Left)) = (resizing, e.pressed_button) {
                            this.with_history(|h| {
                                h.list_w = (w + e.position.x.as_f32() - from).clamp(LIST_MIN, LIST_MAX).round()
                            });
                            cx.notify();
                        }
                    }))
                    .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, _| this.end_list_resize()))
                    .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, _| this.end_list_resize()))
                    .child(left)
                    .child(right)
                    .child(resizer),
            )
            .into_any_element(),
    )
}

/// The blame's failure, shown with the blame: Blame on, in File view (web: inside `BlameLayer`).
fn blame_failure(h: &FileHistory) -> Option<SharedString> {
    match &h.blame {
        BlameState::Failed(e) if h.blame_on && h.view == HistoryView::File => Some(e.clone()),
        _ => None,
    }
}
