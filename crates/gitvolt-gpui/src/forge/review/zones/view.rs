//! The review as drawn in the diff: comment boxes, draft and thread cards, overlays, line marks, the toolbar chip and the Submit popover.

use super::{
    CARD_MARGIN, CARD_RIGHT, GLYPH_TIP, NO_SUGGESTION, NOT_COMMENTABLE, OpenBox, compare_stale, rows_of_lines,
    suggestion_block,
};
use crate::app::{GitVolt, icon};
use crate::diff::model::RowKind;
use crate::diff::view::DiffState;
use crate::forge::card::forge_avatar;
use crate::forge::mrview::header::{mr_button, mr_primary};
use crate::forge::review::{is_pending, pending_label, pending_text, place_review};
use crate::forge::text::{forge_name, mr_ref};
use crate::theme;
use crate::ui::arm::Origin;
use crate::ui::menu::{self, MenuRow};
use crate::ui::tooltip::{Placement, tip};
use gitvolt_core::forge::ForgeKind;
use gitvolt_core::forge::types::{DiffSide, ForgeDiscussion, ReviewDraft};
use gpui::prelude::*;
use gpui::*;
use std::collections::HashMap;

/// The small icon button of a card's head.
fn review_icon(id: String, glyph: &'static str) -> Stateful<Div> {
    div()
        .id(ElementId::Name(id.into()))
        .flex()
        .flex_none()
        .size(px(22.))
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .cursor_pointer()
        .hover(|d| d.bg(theme::control_hover_bg()))
        .child(icon(glyph, 14., theme::text_secondary()))
}

fn chip(text: &'static str, bg: Hsla, fg: Hsla) -> Div {
    div()
        .flex_none()
        .px(px(6.))
        .rounded(px(11.))
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
        .bg(bg)
        .text_color(fg)
        .child(text)
}

fn pending_chip() -> Div {
    chip("Pending", theme::mix(theme::yellow(), 0.22, transparent_black()), theme::text_selected())
}

fn outdated_chip() -> Div {
    chip("Outdated", theme::control_bg(), theme::text_secondary())
}

fn card_shell() -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .px(px(10.))
        .py(px(8.))
        .rounded(px(8.))
        .border_1()
        .border_color(theme::section_border())
        .bg(theme::panel_bg1())
        .text_color(theme::text_normal())
        .text_size(px(12.))
        .cursor_default()
}

/// A new comment under lines, then Cancel, Suggest change, Comment now and Add to review (the default, Mod+Enter) (web: `CommentBox`).
pub(super) fn comment_box(
    this: &mut GitVolt,
    tab: u32,
    kind: ForgeKind,
    b: &OpenBox,
    blocked: Option<String>,
    window: &mut Window,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    let key = b.key.clone();
    let k2 = key.clone();
    let Some(field) = this.review_field(
        tab,
        &format!("b:{key}"),
        "Comment",
        "Leave a comment",
        true,
        move |v, cx| v.review_send_box(tab, k2.clone(), false, cx),
        cx,
    ) else {
        return div().into_any_element();
    };
    // A new box takes the keyboard when it mounts.
    if this
        .tabs
        .iter()
        .find(|t| t.id == tab)
        .is_some_and(|t| t.forge.review_ui.stop.as_deref() == Some(&format!("b:{key}")))
    {
        field.update(cx, |f, cx| f.focus(window, cx));
        if let Some(t) = this.tabs.iter_mut().find(|t| t.id == tab) {
            t.forge.review_ui.stop = None;
        }
    }
    let t = this.tabs.iter().find(|t| t.id == tab);
    let busy = t.is_some_and(|t| t.forge.review_ui.busy.as_deref() == Some(key.as_str()));
    let error = t.and_then(|t| t.forge.review_ui.errors.get(&key).cloned());
    let can_draft = t.and_then(|t| t.forge.review.as_ref()).is_none_or(|s| s.can_draft);
    let empty = field.read(cx).text(cx).trim().is_empty();
    let reason = error.or(blocked.clone());
    let (k_cancel, k_now, k_add) = (key.clone(), key.clone(), key.clone());
    let cancel = crate::ui::anchor(
        format!("rv-cancel:{key}"),
        mr_button(ElementId::Name(format!("rv-cancel:{key}").into()), true)
            .child("Cancel")
            .on_click(cx.listener(move |v, _, window, cx| v.review_cancel_box(tab, k_cancel.clone(), window, cx))),
    );
    let suggest_on = b.suggestion.is_some();
    let suggestion = b.suggestion.clone();
    let f2 = field.clone();
    let suggest = mr_button(ElementId::Name(format!("rv-suggest:{key}").into()), suggest_on && !busy)
        .child("Suggest change")
        .when(suggest_on && !busy, |d| {
            d.on_click(cx.listener(move |_, _, _, cx| {
                let Some(s) = &suggestion else { return };
                let block = suggestion_block(kind, &s.split('\n').map(str::to_string).collect::<Vec<_>>());
                let now = f2.read(cx).text(cx);
                let text = if now.trim().is_empty() { block } else { format!("{}\n\n{block}", now.trim_end()) };
                f2.update(cx, |f, cx| f.set_text(&text, cx));
                cx.notify();
            }))
        });
    let suggest: AnyElement = if suggest_on {
        crate::ui::anchor(format!("rv-suggest:{key}"), suggest).into_any_element()
    } else {
        tip(NO_SUGGESTION, suggest).into_any_element()
    };
    let enabled = !empty && !busy && blocked.is_none();
    let now = crate::ui::anchor(
        format!("rv-now:{key}"),
        mr_button(ElementId::Name(format!("rv-now:{key}").into()), enabled).child("Comment now").when(enabled, |d| {
            d.on_click(cx.listener(move |v, _, _, cx| v.review_send_box(tab, k_now.clone(), true, cx)))
        }),
    );
    let add = crate::ui::anchor(
        format!("rv-add:{key}"),
        mr_primary(ElementId::Name(format!("rv-add:{key}").into()), enabled)
            .child("Add to review")
            .when(enabled, |d| {
                d.on_click(cx.listener(move |v, _, _, cx| v.review_send_box(tab, k_add.clone(), false, cx)))
            }),
    );
    let k_esc = key.clone();
    let _ = can_draft;
    card_shell()
        .id(ElementId::Name(format!("rv-box:{key}").into()))
        .on_key_down(cx.listener(move |v, e: &KeyDownEvent, window, cx| {
            if e.keystroke.key == "escape" && !e.keystroke.modifiers.modified() {
                cx.stop_propagation();
                v.review_cancel_box(tab, k_esc.clone(), window, cx);
            }
        }))
        .child(crate::ui::anchor(format!("rv-field:{key}"), div().child(field)))
        .when_some(reason, |d, r| d.child(div().text_color(theme::red()).child(r)))
        .child(div().flex().justify_end().gap(px(6.)).child(cancel).child(suggest).child(now).child(add))
        .into_any_element()
}

/// A Pending mark (and Outdated, at an older head), its text, Edit and Delete, which arms in place first (web: `DraftCard`).
pub(crate) fn draft_card(
    this: &mut GitVolt,
    tab: u32,
    kind: ForgeKind,
    draft: &ReviewDraft,
    outdated: bool,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    let id = draft.id.clone();
    let key = format!("e:{id}");
    let t = this.tabs.iter().find(|t| t.id == tab);
    let editing = t.and_then(|t| t.forge.review_ui.fields.get(&key).cloned());
    let error = t.and_then(|t| t.forge.review_ui.errors.get(&key).cloned());
    let busy = t.is_some_and(|t| t.forge.review_ui.busy.as_deref() == Some(key.as_str()));
    let number = t.and_then(|t| t.forge.review.as_ref()).map_or(0, |s| s.number);
    let mut head = div()
        .flex()
        .items_center()
        .gap(px(6.))
        .min_w_0()
        .child(pending_chip())
        .when(outdated, |d| d.child(outdated_chip()))
        .child(div().flex_1());
    if editing.is_none() {
        let (i1, body) = (id.clone(), draft.body.clone());
        let i2 = id.clone();
        head = head
            .child(tip(
                "Edit",
                crate::ui::anchor(
                    format!("rv-edit:{id}"),
                    review_icon(format!("rv-edit:{id}"), "pencil").on_click(cx.listener(move |v, _, window, cx| {
                        v.review_start_edit(tab, i1.clone(), body.clone(), window, cx)
                    })),
                ),
            ))
            .child(tip(
                "Delete",
                crate::ui::anchor(
                    format!("rv-delete:{id}"),
                    review_icon(format!("rv-delete:{id}"), "trash-2").on_click(
                        cx.listener(move |v, _, window, cx| v.review_remove_draft(tab, i2.clone(), window, cx)),
                    ),
                ),
            ));
    }
    let body: AnyElement = match editing {
        Some(f) => {
            let text = f.read(cx).text(cx);
            let changed = !text.trim().is_empty() && text != draft.body && !busy;
            let (i1, k1, k2, k3) = (id.clone(), key.clone(), key.clone(), key.clone());
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                // Esc ends the edit (web: `DraftCard`'s field).
                .on_key_down(cx.listener(move |v, e: &KeyDownEvent, _, cx| {
                    if e.keystroke.key == "escape" && !e.keystroke.modifiers.modified() {
                        cx.stop_propagation();
                        if let Some(t) = v.tabs.iter_mut().find(|t| t.id == tab) {
                            t.forge.review_ui.fields.remove(&k3);
                        }
                        cx.notify();
                    }
                }))
                .child(f)
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(6.))
                        .child(crate::ui::anchor(
                            format!("rv-edit-cancel:{id}"),
                            mr_button(ElementId::Name(format!("rv-edit-cancel:{id}").into()), true)
                                .child("Cancel")
                                .on_click(cx.listener(move |v, _, _, cx| {
                                    if let Some(t) = v.tabs.iter_mut().find(|t| t.id == tab) {
                                        t.forge.review_ui.fields.remove(&k2);
                                    }
                                    cx.notify();
                                })),
                        ))
                        .child(crate::ui::anchor(
                            format!("rv-edit-save:{id}"),
                            mr_primary(ElementId::Name(format!("rv-edit-save:{id}").into()), changed)
                                .child("Save")
                                .when(changed, |d| {
                                    d.on_click(cx.listener(move |v, _, _, cx| {
                                        v.review_save_edit(tab, i1.clone(), k1.clone(), cx)
                                    }))
                                }),
                        )),
                )
                .into_any_element()
        }
        None => match this.mr_body(tab, number, &format!("draft:{id}"), &draft.body, cx) {
            Some(v) => v.into_any_element(),
            None => div().child(draft.body.clone()).into_any_element(),
        },
    };
    let _ = kind;
    card_shell()
        .id(ElementId::Name(format!("rv-draft:{id}").into()))
        .child(head)
        .child(body)
        .when_some(error, |d, e| d.child(div().text_color(theme::red()).child(e)))
        .into_any_element()
}

/// The MR view's thread under a header that folds it to the gutter (web: `ThreadCard`).
pub(super) fn thread_card(
    this: &mut GitVolt,
    tab: u32,
    kind: ForgeKind,
    number: u64,
    thread: &ForgeDiscussion,
    outdated: bool,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    let t = this.tabs.iter().find(|t| t.id == tab);
    let mr = t
        .and_then(|t| t.forge.details.get(&number).map(|d| d.mr.clone()).or_else(|| t.forge.known_mr(number).cloned()));
    let Some(mr) = mr else { return div().into_any_element() };
    let Some(first) = thread.notes.iter().find(|n| !n.system) else { return div().into_any_element() };
    let name = first.author.name.clone();
    let id = thread.id.clone();
    let toggle = crate::ui::anchor(
        format!("rv-fold:{id}"),
        tip(
            "Minimize to the gutter",
            div()
                .id(ElementId::Name(format!("rv-fold:{id}").into()))
                .flex()
                .flex_none()
                .size(px(18.))
                .items_center()
                .justify_center()
                .rounded(px(3.))
                .ml(px(-2.))
                .cursor_pointer()
                .hover(|d| d.bg(theme::control_hover_bg()))
                .child(icon("minus", 14., theme::text_secondary()))
                .on_click(cx.listener(move |v, _, _, cx| {
                    if let Some(t) = v.tabs.iter_mut().find(|t| t.id == tab) {
                        t.forge.review_ui.folds.insert(id.clone(), false);
                    }
                    cx.notify();
                })),
        ),
    );
    let _ = name;
    let head = div()
        .flex()
        .items_center()
        .gap(px(6.))
        .min_w_0()
        .child(toggle)
        .child(div().flex_1())
        .when(thread.resolved, |d| {
            d.child(chip("Resolved", theme::mix(theme::green(), 0.16, transparent_black()), theme::green()))
        })
        .when(outdated, |d| d.child(outdated_chip()));
    let body = crate::forge::mrview::thread::thread_in_diff(this, tab, kind, &mr, thread, cx);
    card_shell()
        .id(ElementId::Name(format!("rv-thread:{}", thread.id).into()))
        .child(head)
        .children(body)
        .into_any_element()
}

impl DiffState {
    /// The row a folded thread's icon sits at: its line's.
    pub(crate) fn icon_row(&self, new_side: bool, line: u32) -> Option<usize> {
        self.rows.iter().position(|r| {
            !matches!(r.kind, RowKind::Hidden { .. } | RowKind::Zone { .. })
                && if new_side { r.new == Some(line - 1) } else { r.old == Some(line - 1) }
        })
    }

    /// Whether F9 has somewhere to go: a card, or a folded thread's icon.
    pub(crate) fn review_stops(&self) -> bool {
        !self.zones.is_empty() || self.review.as_ref().is_some_and(|r| !r.icons.is_empty())
    }
}

/// The zones' elements, the "+" and the folded threads' icons, over the rows.
pub(crate) fn overlays(diff: &DiffState, cx: &mut Context<GitVolt>) -> Vec<AnyElement> {
    let mut out = Vec::new();
    let Some(review) = diff.review.as_ref() else { return out };
    if diff.review_drag.is_some() {
        out.push(drag_capture(cx));
    }
    let tab = review.tab;
    let scroll = diff.scroll;
    let height = diff.layout.height;
    let width = diff.body.get().size.width.as_f32();
    let split = diff.split_shown();
    let gutter = diff.gutter_w();
    let elements = std::mem::take(&mut *diff.zone_elements.borrow_mut());
    let heights = diff.zone_heights.clone();
    let mut by_key: HashMap<String, AnyElement> = elements.into_iter().collect();
    for (ix, r) in diff.rows.iter().enumerate() {
        // Each card placed: the rest of a long file has none to find.
        if by_key.is_empty() {
            break;
        }
        let RowKind::Zone { zone } = r.kind else { continue };
        let Some(top) = diff.layout.offsets.get(ix).map(|t| t - scroll) else { continue };
        let Some(z) = diff.zones.get(zone as usize) else { continue };
        let Some(el) = by_key.remove(&z.key) else { continue };
        let measured = heights.borrow().contains_key(&z.key);
        // What's far from the view keeps its last height, and draws nothing.
        if measured && (top > height + 600. || top + z.height < -600.) {
            continue;
        }
        let (left, w) = if split {
            let half = width / 2.;
            if z.new_side {
                (
                    half + gutter - crate::diff::view::SPLIT_LEFT_MARGIN,
                    half - gutter + crate::diff::view::SPLIT_LEFT_MARGIN - CARD_RIGHT,
                )
            } else {
                (gutter, half - gutter - CARD_RIGHT)
            }
        } else {
            (gutter, width - gutter - CARD_RIGHT)
        };
        let key = z.key.clone();
        let cell = heights.clone();
        out.push(
            div()
                .on_children_prepainted(move |bounds, window, _| {
                    let Some(b) = bounds.first() else { return };
                    let h = b.size.height.as_f32() + CARD_MARGIN;
                    let was = cell.borrow().get(&key).copied();
                    if was.is_none_or(|w| (w - h).abs() >= 0.5) {
                        cell.borrow_mut().insert(key.clone(), h);
                        window.refresh();
                    }
                })
                .id(ElementId::Name(format!("zone:{}", z.key).into()))
                .absolute()
                .left(px(left))
                .top(px(top + 4.))
                .w(px(w.max(120.)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                .child(el)
                .into_any_element(),
        );
    }
    let (x_old, x_new) = diff.glyph_columns();
    // Folded threads: their first author's avatar at the line, a check on a resolved one, a count when several fold there.
    for ((new_side, line), threads) in &review.icons {
        let Some(row) = diff.icon_row(*new_side, *line) else { continue };
        let Some(top) = diff.layout.offsets.get(row).map(|t| t - scroll) else { continue };
        if top < -30. || top > height {
            continue;
        }
        let d = &threads[0];
        let Some(first) = d.notes.iter().find(|n| !n.system) else { continue };
        let excerpt = first.body.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default();
        let more = threads.len() - 1;
        let text = format!(
            "{} by {}{}{}",
            if d.resolved { "Resolved thread" } else { "Thread" },
            first.author.name,
            if excerpt.is_empty() { String::new() } else { format!(": {excerpt}") },
            if more > 0 {
                format!(" (and {more} more {})", if more == 1 { "thread" } else { "threads" })
            } else {
                String::new()
            }
        );
        let ids: Vec<String> = threads.iter().map(|t| t.id.clone()).collect();
        let x = if *new_side { x_new } else { x_old };
        let size = (crate::metrics::line_h() - 2.).max(12.);
        // A keyboard stop (F9 reaches it): Enter or Space unfolds, Esc goes back to the lines (`newIcon`).
        let focus = diff.stop(&super::actions::icon_key(*new_side, *line), cx);
        let unfold = {
            let (ids, weak) = (ids.clone(), cx.weak_entity());
            move |window: &mut Window, cx: &mut App| {
                weak.update(cx, |v, cx| {
                    if let Some(t) = v.tabs.iter_mut().find(|t| t.id == tab) {
                        for id in &ids {
                            t.forge.review_ui.folds.insert(id.clone(), true);
                        }
                    }
                    // The icon goes: the lines have the keyboard.
                    window.focus(&v.focus, cx);
                    cx.notify();
                })
                .ok();
            }
        };
        out.push(
            tip(
                text,
                crate::ui::anchor(
                    format!("rv-icon:{new_side}:{line}"),
                    crate::ui::controls::tabbable(
                        div()
                            .id(ElementId::Name(format!("rv-icon:{new_side}:{line}").into()))
                            .role(Role::Button)
                            .on_action(cx.listener(|v, _: &crate::app::ClearSelection, window, cx| {
                                window.focus(&v.focus, cx);
                                if let Some(t) = v.tabs.get_mut(v.active) {
                                    t.keys = crate::app::KeyArea::Diff;
                                }
                                cx.notify();
                            }))
                            .absolute()
                            .left(px(x))
                            .top(px(top + 1.))
                            .cursor_pointer()
                            .on_hover({
                                let at = (*new_side, *line);
                                cx.listener(move |v, on: &bool, _, cx| {
                                    v.with_diff(cx, |d| d.review_icon_hover = on.then_some(at))
                                })
                            })
                            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                window.prevent_default();
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(move |v, _, _, cx| {
                                if let Some(t) = v.tabs.iter_mut().find(|t| t.id == tab) {
                                    for id in &ids {
                                        t.forge.review_ui.folds.insert(id.clone(), true);
                                    }
                                }
                                cx.notify();
                            }))
                            .child(forge_avatar(&first.author, size))
                            .when(d.resolved, |e| {
                                e.child(
                                    div()
                                        .absolute()
                                        .right(px(-2.))
                                        .bottom(px(-1.))
                                        .flex()
                                        .size(px(10.))
                                        .items_center()
                                        .justify_center()
                                        .rounded_full()
                                        .bg(theme::green())
                                        .child(icon("check", 7., theme::text_on_accent())),
                                )
                            })
                            .when(threads.len() > 1, |e| {
                                e.child(
                                    div()
                                        .absolute()
                                        .right(px(-3.))
                                        .top(px(-2.))
                                        .flex()
                                        .min_w(px(11.))
                                        .h(px(11.))
                                        .px(px(2.))
                                        .items_center()
                                        .justify_center()
                                        .rounded(px(6.))
                                        .bg(theme::blue())
                                        .text_size(px(8.))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(theme::text_on_accent())
                                        .child(threads.len().to_string()),
                                )
                            }),
                        &focus,
                        unfold,
                    ),
                ),
            )
            .placement(Placement::Right)
            .into_any_element(),
        );
    }
    // The "+": on the hovered line that takes a comment; a click picks its line, a drag from it the lines it goes over, on its side.
    if let Some((row, _)) = diff.hover
        && let Some(r) = diff.rows.get(row).filter(|r| !matches!(r.kind, RowKind::Zone { .. } | RowKind::Hidden { .. }))
    {
        let top = diff.layout.offsets.get(row).map_or(-1000., |t| t - scroll);
        let at = |new_side: bool, line: u32| review.icons.contains_key(&(new_side, line));
        let old_on =
            r.old.map(|n| n + 1).filter(|n| review.old.contains(n) && !at(false, *n) && (split || r.new.is_none()));
        let new_on = r.new.map(|n| n + 1).filter(|n| review.new.contains(n) && !at(true, *n));
        // A side's line that takes no comment (no "+", no thread's icon): the margin there is not-allowed, and says why
        // once the pointer rests (`reviewGutter.ts`'s `bar`).
        let old_barred =
            r.old.map(|n| n + 1).filter(|n| !review.old.contains(n) && !at(false, *n) && (split || r.new.is_none()));
        let new_barred = r.new.map(|n| n + 1).filter(|n| !review.new.contains(n) && !at(true, *n));
        if diff.review_drag.is_none() {
            for (barred, x, id) in [(old_barred, x_old, "rv-barred-old"), (new_barred, x_new, "rv-barred-new")] {
                if barred.is_none() {
                    continue;
                }
                out.push(
                    tip(
                        NOT_COMMENTABLE,
                        div()
                            .id(id)
                            .absolute()
                            .left(px(x - 1.))
                            .top(px(top))
                            .w(px(16.))
                            .h(px(crate::metrics::line_h()))
                            .cursor(CursorStyle::OperationNotAllowed),
                    )
                    .delay(500)
                    .placement(Placement::Right)
                    .into_any_element(),
                );
            }
        }
        let mut glyph = |new_side: bool, line: u32, x: f32, cx: &mut Context<GitVolt>| {
            out.push(
                tip(
                    GLYPH_TIP,
                    crate::ui::anchor(
                        if new_side { "rv-plus-new" } else { "rv-plus-old" },
                        div()
                            .id(if new_side { "rv-plus-new" } else { "rv-plus-old" })
                            .absolute()
                            .left(px(x))
                            .top(px(top + (crate::metrics::line_h() - 14.) / 2.))
                            .flex()
                            .size(px(14.))
                            .items_center()
                            .justify_center()
                            .rounded(px(3.))
                            .bg(theme::blue())
                            .text_color(theme::text_on_accent())
                            .text_size(px(13.))
                            .font_weight(FontWeight::BOLD)
                            .cursor_pointer()
                            .child("+")
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |v, _, window, cx| {
                                    window.prevent_default();
                                    cx.stop_propagation();
                                    v.review_press(new_side, line, cx);
                                }),
                            )
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(|v, _, _, cx| {
                                    cx.stop_propagation();
                                    v.review_release(cx);
                                }),
                            ),
                    ),
                )
                .placement(Placement::Right)
                .into_any_element(),
            );
        };
        if let Some(n) = old_on {
            glyph(false, n, x_old, cx);
        }
        if let Some(n) = new_on {
            glyph(true, n, x_new, cx);
        }
    }
    if let Some(banner) = &review.banner {
        out.push(
            div()
                .absolute()
                .top(px(6.))
                .left(px(12.))
                .max_w(px(width.max(200.) - 470.))
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(10.))
                .py(px(4.))
                .rounded(px(6.))
                .border_1()
                .border_color(theme::section_border())
                .bg(theme::panel_bg1())
                .text_size(px(12.))
                .text_color(theme::orange())
                .child(icon("triangle-alert", 12., theme::orange()))
                .child(banner.clone())
                .when(review.compare_again, |d| {
                    let tab = review.tab;
                    d.child(
                        crate::ui::controls::text_button("rv-compare-again", "Compare again")
                            .on_click(cx.listener(move |v, _, _, cx| v.review_compare_again(tab, cx))),
                    )
                })
                .into_any_element(),
        );
    }
    out
}

/// The top bar's chip: "Reviewing !12 · 3 pending", while the session has drafts or a pending review. A click goes back to the MR's view and Compare; its caret submits or discards.
pub(crate) fn review_chip(this: &GitVolt, cx: &mut Context<GitVolt>) -> Option<AnyElement> {
    let t = this.tabs.get(this.active)?;
    let s = t.forge.review.as_ref().filter(|s| is_pending(Some(s)))?;
    let kind = t.forge.kind?;
    let tab = t.id;
    let number = s.number;
    let mr = t.forge.known_mr(number);
    let r = mr_ref(kind, number);
    let ended = if s.closed {
        mr.and_then(|m| match m.state {
            gitvolt_core::forge::types::MrState::Merged => Some("merged"),
            gitvolt_core::forge::types::MrState::Closed => Some("closed"),
            _ => None,
        })
    } else {
        None
    };
    let value = format!("{r}{} · {}", ended.map_or(String::new(), |e| format!(" {e}")), pending_label(s));
    let problem = ended
        .map(|e| format!("{r} was {e} with your review pending: submit it anyway, or discard it"))
        .or(s.error.as_ref().map(|e| format!("Couldn't read your pending review: {e}")));
    let tooltip = problem.clone().unwrap_or_else(|| format!("Back to {r}'s changes and your pending review"));
    let color = if problem.is_some() { theme::orange() } else { theme::review_pending() };
    let what = pending_text(s.drafts.len());
    let name = forge_name(kind);
    let key = "tb-review-caret";
    let weak = cx.weak_entity();
    Some(
        div()
            .flex()
            .flex_none()
            .items_stretch()
            .h(px(38.))
            .rounded(px(6.))
            .border_1()
            .border_color(if problem.is_some() {
                theme::mix(theme::orange(), 0.45, transparent_black())
            } else {
                theme::mix(theme::review_pending(), 0.4, transparent_black())
            })
            .when(problem.is_none(), |d| d.bg(theme::review_pending_bg()))
            .child(tip(
                tooltip,
                crate::ui::anchor(
                    "tb-review",
                    div()
                        .id("tb-review")
                        .flex()
                        .flex_col()
                        .justify_center()
                        .px(px(10.))
                        .rounded_l(px(4.))
                        .cursor_pointer()
                        .hover(|d| d.bg(theme::hover_row()))
                        .child(
                            div()
                                .text_size(px(10.))
                                .line_height(px(14.))
                                .text_color(if problem.is_some() { theme::text_secondary() } else { color })
                                .child("REVIEWING"),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(3.))
                                .line_height(px(18.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(color)
                                .child(icon("message-square", 12., color))
                                .child(value)
                                .when(problem.is_some(), |d| d.child(icon("triangle-alert", 12., color))),
                        )
                        .on_click(cx.listener(move |v, _, _, cx| v.review_reopen(tab, kind, number, cx))),
                ),
            ))
            .child(crate::ui::anchor(
                key,
                div()
                    .id(key)
                    .flex()
                    .flex_none()
                    .w(px(16.))
                    .items_center()
                    .justify_center()
                    .rounded_r(px(4.))
                    .cursor_pointer()
                    .hover(|d| d.bg(theme::hover_row()))
                    .child(icon("chevron-down", 12., color))
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        cx.stop_propagation();
                        let (w1, w2, what2) = (weak.clone(), weak.clone(), what.clone());
                        let r2 = r.clone();
                        let rows = vec![
                            MenuRow::action(
                                "review.submitMenu",
                                "Submit review…",
                                "send",
                                format!("Send {what} on {r2} as one review: Comment, Approve or Request changes"),
                                move |_, cx| {
                                    w1.update(cx, |v, cx| v.review_toggle_submit(cx)).ok();
                                },
                            ),
                            MenuRow::action(
                                "review.discard",
                                "Discard pending review",
                                "trash-2",
                                format!("Delete {what2} on {r2} from {name}"),
                                move |window, cx| {
                                    let origin = Origin::current(cx);
                                    w2.update(cx, |v, cx| v.review_discard(tab, kind, origin, window, cx)).ok();
                                },
                            ),
                        ];
                        menu::open_below(key, rows, Default::default(), window, cx);
                    }),
            ))
            .into_any_element(),
    )
}

/// Submit review…: the MR/PR view's review composer, under the chip. Above it, the pending comments on no line of the diff.
pub(crate) fn submit_popover(this: &mut GitVolt, window: &mut Window, cx: &mut Context<GitVolt>) -> Option<AnyElement> {
    let t = this.tabs.get(this.active)?;
    let tab = t.id;
    let number = t.forge.review_ui.submit_open?;
    let kind = t.forge.kind?;
    let session = t.forge.review.clone();
    let threads = t.forge.discussions.get(&number).cloned().unwrap_or_default();
    let at = crate::ui::Ui::get(cx)
        .anchor("tb-review")
        .map_or(point(px(190.), px(80.)), |b| point(b.left(), b.bottom() + px(4.)));
    let loose =
        session.as_ref().filter(|s| s.number == number).map_or(Vec::new(), |s| place_review(s, &threads).unplaced);
    let cards: Vec<AnyElement> = loose.iter().map(|d| draft_card(this, tab, kind, d, false, cx)).collect();
    let composer = crate::forge::mrview::actions::review_composer(this, tab, kind, number, false, window, cx);
    let sending = this.tabs.get(this.active).and_then(|t| t.mr_views.get(&number)).is_some_and(|u| u.review.busy);
    Some(
        deferred(
            div()
                .id("review-submit")
                .occlude()
                .absolute()
                .left(at.x)
                .top(at.y)
                .w(px(440.))
                .p(px(10.))
                .bg(theme::panel_bg1())
                .border_1()
                .border_color(theme::section_border())
                .rounded(px(8.))
                .shadow(crate::ui::shadow(theme::shadow_modal(), 8., 24.))
                .text_color(theme::text_normal())
                .on_mouse_down_out(cx.listener(move |v, _, _, cx| {
                    if !sending && let Some(t) = v.tabs.get_mut(v.active) {
                        t.forge.review_ui.submit_open = None;
                        cx.notify();
                    }
                }))
                .on_key_down(cx.listener(move |v, e: &KeyDownEvent, _, cx| {
                    if e.keystroke.key == "escape" && !sending {
                        cx.stop_propagation();
                        if let Some(t) = v.tabs.get_mut(v.active) {
                            t.forge.review_ui.submit_open = None;
                        }
                        cx.notify();
                    }
                }))
                .when(!cards.is_empty(), |d| {
                    d.child(
                        div()
                            .id("review-loose")
                            .flex()
                            .flex_col()
                            .max_h(px(300.))
                            .overflow_y_scroll()
                            .restrict_scroll_to_axis()
                            .mb(px(8.))
                            .pb(px(4.))
                            .border_b_1()
                            .border_color(theme::section_border())
                            .children(cards),
                    )
                })
                .child(composer),
        )
        .with_priority(3)
        .into_any_element(),
    )
}

/// Where the review's threads and drafts go, for the file rows' badges: once for the rows in view, not once a row.
/// `None` when no review is on the compare shown.
pub(crate) fn badge_placements(this: &GitVolt) -> Option<crate::forge::review::ReviewPlacements> {
    let t = this.tabs.get(this.active)?;
    let s = t.forge.review.as_ref()?;
    let c = s.compare.as_ref()?;
    let shown = t.compare.as_ref().is_some_and(|x| x.from == c.0 && x.to.sha() == Some(c.1.as_str()));
    if !shown || compare_stale(s) {
        return None;
    }
    Some(place_review(s, t.forge.discussions.get(&s.number).map_or(&[][..], Vec::as_slice)))
}

/// A file row's review badge: a bubble and a count, highlighted while a thread on the file is unresolved. A press opens the file at its next thread.
pub(crate) fn row_badge(
    this: &GitVolt,
    placed: Option<&crate::forge::review::ReviewPlacements>,
    path: &str,
    cx: &mut Context<GitVolt>,
) -> Option<AnyElement> {
    let t = this.tabs.get(this.active)?;
    let badge = crate::forge::review::file_badge(placed?.by_path.get(path))?;
    let on = badge.unresolved > 0;
    let count = badge.count;
    let label = crate::forge::review::badge_label(&badge);
    let (tab, path2) = (t.id, path.to_string());
    Some(
        tip(
            label,
            crate::ui::anchor(
                format!("rv-badge:{path}"),
                div()
                    .id(ElementId::Name(format!("rv-badge:{path}").into()))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(2.))
                    .ml(px(6.))
                    .px(px(5.))
                    .h(px(16.))
                    .rounded(px(8.))
                    .text_size(px(10.))
                    .bg(if on { theme::blue() } else { theme::control_bg() })
                    .text_color(if on { theme::text_on_accent() } else { theme::text_secondary() })
                    .child(icon(
                        "message-square",
                        11.,
                        if on { theme::text_on_accent() } else { theme::text_secondary() },
                    ))
                    .child(count.to_string())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |v, _, _, cx| {
                        cx.stop_propagation();
                        let Some(t) = v.tabs.iter_mut().find(|t| t.id == tab) else { return };
                        let was = t.forge.review_ui.turns.get(&path2).cloned();
                        let at = match was {
                            Some((sig, at)) if sig == badge.sig => (at + 1) % badge.stops.len(),
                            _ => 0,
                        };
                        t.forge.review_ui.turns.insert(path2.clone(), (badge.sig.clone(), at));
                        let stop = badge.stops[at].clone();
                        let line = (
                            stop.side == DiffSide::New,
                            stop.start_line.unwrap_or(stop.line),
                            stop.start_line.map(|_| stop.line),
                        );
                        v.open_compare_file_at(tab, &path2, Some(line), cx);
                    })),
            ),
        )
        .into_any_element(),
    )
}

/// The lines a drag from the "+" has gone over: their tint, under the rows' text.
/// A drag from the "+" goes on wherever the pointer is, over a card or off the diff, and ends wherever it's let go.
fn drag_capture(cx: &mut Context<GitVolt>) -> AnyElement {
    let view = cx.weak_entity();
    canvas(
        |_, _, _| {},
        move |_, _, window, _| {
            let moved = view.clone();
            window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture {
                    let _ = moved.update(cx, |v, cx| {
                        if v.review_drag_move(e, cx) {
                            cx.stop_propagation();
                        }
                    });
                }
            });
            let up = view.clone();
            window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture && e.button == MouseButton::Left {
                    let _ = up.update(cx, |v, cx| v.review_release(cx));
                }
            });
        },
    )
    .absolute()
    .size_full()
    .into_any_element()
}

/// A side's lines tinted where its editor draws them: its half in Split; inline, an old line on the line numbers' strip.
fn line_marks(diff: &DiffState, new_side: bool, lo: u32, hi: u32, tint: Hsla) -> Vec<AnyElement> {
    let width = diff.body.get().size.width.as_f32();
    let (left, w) = match (diff.split_shown(), new_side) {
        (true, false) => (0., width / 2.),
        (true, true) => (width / 2., width / 2.),
        (false, true) => (0., width),
        (false, false) => (0., diff.gutter_w()),
    };
    rows_of_lines(&diff.rows, new_side, lo, hi)
        .into_iter()
        .filter_map(|ix| {
            let (top, end) =
                (diff.layout.offsets.get(ix)? - diff.scroll, diff.layout.offsets.get(ix + 1)? - diff.scroll);
            Some(div().absolute().left(px(left)).w(px(w)).top(px(top)).h(px(end - top)).bg(tint).into_any_element())
        })
        .collect()
}

/// `.review-drag`: the lines a drag from the "+" has gone over.
pub(crate) fn drag_marks(diff: &DiffState) -> Vec<AnyElement> {
    let Some((new_side, a, b)) = diff.review_drag else { return Vec::new() };
    line_marks(diff, new_side, a.min(b), a.max(b), Hsla { a: 0.18, ..theme::blue() })
}

/// `.review-range`: the lines of an open card's range, and of a hovered icon's.
pub(crate) fn range_marks(diff: &DiffState) -> Vec<AnyElement> {
    let Some(review) = diff.review.as_ref() else { return Vec::new() };
    let tint = Hsla { a: 0.12, ..theme::yellow() };
    let mut out = Vec::new();
    for z in &diff.zones {
        if let Some(start) = z.start_line.filter(|s| *s < z.line) {
            out.extend(line_marks(diff, z.new_side, start, z.line, tint));
        }
    }
    if let Some(at) = diff.review_icon_hover
        && let Some(start) = review.icon_starts.get(&at).filter(|s| **s < at.1)
    {
        out.extend(line_marks(diff, at.0, *start, at.1, tint));
    }
    out
}
