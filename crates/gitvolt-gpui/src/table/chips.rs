//! A row's ref chips (`RefLabels.tsx`): their widths, how many fit, the chip itself and the dimmed
//! membership chip.

use super::{CHIP_GAP, CHIP_PAD, CHIP_SPACING, CONNECTOR_MIN, ICON, head_check};
use crate::app::{GitVolt, icon};
use crate::model::*;
use crate::theme;
use crate::ui::menu::{self, MenuRow};
use crate::ui::tooltip::{Anchor, tip};
use gpui::prelude::*;
use gpui::*;

fn chip_width(c: &Chip, cx: &App) -> f32 {
    let sources = usize::from(c.local) + c.remotes.len();
    let badge = usize::from(crate::forge::card::chip_badge(c).is_some());
    let warn = usize::from(c.mismatch.is_some());
    let icons = warn + usize::from(c.head) + usize::from(c.tag) + sources + badge;
    let icon_w = warn as f32 * 12.
        + if c.head { head_check() } else { 0. }
        + if c.tag { 12. } else { 0. }
        + (sources + badge) as f32 * ICON;
    CHIP_PAD + crate::ui::text_width(&c.name, 13., FontWeight::NORMAL, cx) + icon_w + icons as f32 * CHIP_GAP
}

/// How many chips fit, a `+N` badge for the rest (web: `fitCount`).
pub(super) fn fit_count(widths: &[f32], avail: f32, more: impl Fn(usize) -> f32) -> usize {
    let n = widths.len();
    if n <= 1 {
        return n.min(1);
    }
    let room = avail - CONNECTOR_MIN;
    let mut sum = 0.;
    let mut cum = Vec::with_capacity(n);
    for (i, w) in widths.iter().enumerate() {
        sum += w + if i > 0 { CHIP_SPACING } else { 0. };
        cum.push(sum);
    }
    if sum <= room {
        return n;
    }
    for k in (2..n).rev() {
        if cum[k - 1] + more(n - k) <= room {
            return k;
        }
    }
    1
}

/// Where a row's chips end, for the connector to start: what fits, and the `+N` for the rest.
pub(super) fn chips_end(row: &RowView, width: f32, cx: &App) -> f32 {
    let widths: Vec<f32> = row.chips.iter().map(|c| chip_width(c, cx)).collect();
    let more_w = |n: usize| crate::ui::text_width(&format!("+{n}"), 11., FontWeight::NORMAL, cx) + 8. + CHIP_SPACING;
    let shown = fit_count(&widths, width - crate::metrics::cell_pad(), more_w);
    let hidden = widths.len().saturating_sub(shown);
    let sum: f32 = widths.iter().take(shown).sum::<f32>() + shown.saturating_sub(1) as f32 * CHIP_SPACING;
    (crate::metrics::cell_pad() + sum + if hidden > 0 { more_w(hidden) } else { 0. }).min(width)
}

/// A chip. `row`: its row's group, whose hover lights it as selecting the row does.
pub(super) fn chip_inner(c: &Chip, lane: usize, full: bool, lit: bool, row: Option<SharedString>) -> Div {
    let tint = theme::lane_alpha(lane, if c.head || lit { 0.45 } else { 0.25 });
    let text = if c.head || lit { theme::text_selected() } else { theme::text_normal() };
    let local_name = c.name.clone();
    let mut chip = div()
        .flex()
        .when(!full, |d| d.min_w_0())
        .items_center()
        .gap(px(CHIP_GAP))
        .h(px(crate::metrics::chip_h()))
        .px(px(5.))
        .rounded(px(3.))
        .bg(tint)
        .text_color(text)
        .when_some(row, |d, group| {
            d.group_hover(group, move |d| d.bg(theme::lane_alpha(lane, 0.45)).text_color(theme::text_selected()))
        })
        .when_some(c.mismatch.as_ref(), |d, up| d.child(crate::sidebar::upstream_warning(&c.name, up, 12.)))
        .when(c.head, |d| d.child(icon("check", head_check(), text)))
        .when(c.tag, |d| d.child(icon("tag", 12., text)))
        .child(div().when(!full, |d| d.min_w_0().truncate()).child(c.name.clone()));
    if c.local {
        chip = chip.child(tip(format!("{local_name} (Local)"), icon("laptop", ICON, text)));
    }
    for (remote, full_ref) in &c.remotes {
        let branch = full_ref.trim_start_matches("refs/remotes/").trim_start_matches(&format!("{remote}/")).to_string();
        let glyph = match crate::forge::card::chip_remote_kind(remote) {
            Some(k) => icon(crate::forge::text::mark_icon(k), 12., text).mx(px((ICON - 12.) / 2.)),
            None => icon("cloud", ICON, text),
        };
        chip = chip.child(tip(format!("{remote} → {branch} (Remote)"), glyph));
    }
    if let Some(path) = &c.worktree {
        chip = chip.child(tip(format!("Checked out in {path}"), icon("tree-pine", ICON, text)));
    }
    chip
}

/// The labels cell: what fits, `+N` for the rest with their list on hover; each chip its own menu and
/// its branch's focus.
#[allow(clippy::too_many_arguments)]
/// The branch a rebase is replaying, at HEAD's row while its worktree rebases: a ring and the name, dashed.
fn rebasing_chip(name: &str, lane: usize) -> impl IntoElement + use<> {
    let color = theme::lane(lane);
    tip(
        format!("{name} is being rebased"),
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(CHIP_GAP))
            .h(px(crate::metrics::chip_h()))
            .px(px(5.))
            .rounded(px(3.))
            .bg(theme::lane_alpha(lane, 0.45))
            .border_1()
            .border_dashed()
            .border_color(color)
            .text_color(theme::text_selected())
            .child(crate::ui::spin::spinner("loader-circle", 12., theme::text_selected()))
            .child(name.to_string()),
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn chips_cell(
    row: &RowView,
    ix: usize,
    width: f32,
    selected: bool,
    group: &SharedString,
    row_pending: &[&str],
    rebasing: Option<&str>,
    member: Option<std::sync::Arc<Membership>>,
    editor: Option<AnyElement>,
    this: &WeakEntity<GitVolt>,
    cx: &mut Context<GitVolt>,
) -> Stateful<Div> {
    let lane = row.color as usize;
    // A detached HEAD sharing the cell with the rebasing chip is just its check.
    let chips: Vec<Chip> = row
        .chips
        .iter()
        .map(|c| {
            if rebasing.is_some() && c.head && c.name.as_ref() == "HEAD" {
                Chip { name: SharedString::default(), ..c.clone() }
            } else {
                c.clone()
            }
        })
        .collect();
    let widths: Vec<f32> = chips.iter().map(|c| chip_width(c, cx)).collect();
    let more_w = |n: usize| crate::ui::text_width(&format!("+{n}"), 11., FontWeight::NORMAL, cx) + 8. + CHIP_SPACING;
    let room = rebasing.map_or(0., |n| {
        crate::ui::text_width(n, 13., FontWeight::NORMAL, cx) + CHIP_PAD + 12. + CHIP_GAP + CHIP_SPACING + 2.
    });
    let shown = fit_count(&widths, width - crate::metrics::cell_pad() - room, more_w);
    let hidden = chips.len().saturating_sub(shown);
    let sha = row.id.to_string();
    // Only the chips select the row: a press on the space around them stops here.
    // `graph.css`: the row's pointer, but for the Branch/Tag cell's empty space; its chips have their own.
    let mut cell = div()
        .id(("labels", ix))
        .cursor_default()
        .relative()
        .flex()
        .flex_none()
        .w(px(width))
        .h(px(crate::metrics::row_h()))
        .items_center()
        .gap(px(CHIP_SPACING))
        .pl(px(crate::metrics::cell_pad()))
        .overflow_hidden()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .children(rebasing.map(|n| rebasing_chip(n, lane)));
    for (i, c) in chips.iter().take(shown).enumerate() {
        let (chip, menu_sha, weak, hover) = (c.clone(), sha.clone(), this.clone(), this.clone());
        let (press_chip, press_sha) = (c.clone(), sha.clone());
        let refs = chip_refs(c);
        let tag_tip = c.tag.then(|| format!("Tag at {}", &sha[..sha.len().min(SHORT_SHA)]));
        let pending = row_pending.iter().any(|p| c_refs(c).iter().any(|r| r == *p));
        let badge = crate::forge::card::chip_badge(c)
            .map(|(tab, kind, mr)| crate::forge::card::mr_badge(tab, kind, &mr, ICON, true, cx));
        let body = chip_inner(c, lane, false, selected, Some(group.clone()))
            .children(badge)
            .when(pending, |d| {
                d.child(crate::commit_box::spinner(("chip-spin", ix * 64 + i), 11., theme::text_secondary()))
            })
            .id(("chip", ix * 64 + i))
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    // The press selects the row; a double click checks it out; a drag takes a local branch onto another;
                    // Alt+click hides or shows it.
                    cx.stop_propagation();
                    if e.modifiers.alt {
                        this.alt_click_chip(&press_chip, cx);
                    } else if e.click_count == 2 {
                        this.checkout_chip(&press_sha, &press_chip, cx);
                    } else {
                        this.start_branch_drag(ix, press_chip.clone(), e.position);
                        this.select_row(ix, e.modifiers.into(), cx);
                    }
                }),
            )
            .on_hover(move |entered, _, cx| {
                hover
                    .update(cx, |v, cx| {
                        if !refs.is_empty() {
                            v.hover_branch(entered.then(|| refs.clone()), cx);
                        }
                    })
                    .ok();
            })
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    let rows = if chip.tag {
                        this.tag_rows(&chip.name, Some(&menu_sha), false, &weak)
                    } else {
                        this.commit_rows(ix, Some(&chip), &weak)
                    };
                    menu::open_context_for(format!("row:{ix}"), rows, e.position, window, cx);
                }),
            );
        let key = format!("chip:{ix}:{}", c.name);
        cell = cell.child(match tag_tip {
            Some(t) => crate::ui::anchor(key, body).tip(t).into_any_element(),
            None => crate::ui::anchor(key, body).into_any_element(),
        });
    }
    if hidden > 0 {
        let list: Vec<Chip> = chips.clone();
        let tint = theme::lane_alpha(lane, 0.25);
        let (weak, menu_list, menu_sha) = (this.clone(), list.clone(), sha);
        let badge = div()
            .id(("chip-more", ix))
            .flex_none()
            .px(px(4.))
            .rounded(px(3.))
            .bg(tint)
            .cursor_pointer()
            .text_size(px(11.))
            .text_color(theme::text_normal())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.select_row(ix, e.modifiers.into(), cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    let rows = menu_list
                        .iter()
                        .enumerate()
                        .map(|(k, c)| {
                            let sub = if c.tag {
                                this.tag_rows(&c.name, Some(&menu_sha), false, &weak)
                            } else {
                                this.commit_rows(ix, Some(c), &weak)
                            };
                            MenuRow::submenu(
                                format!("chip:{k}"),
                                c.name.clone(),
                                if c.tag { "tag" } else { "git-branch" },
                                "",
                                sub,
                            )
                        })
                        .collect();
                    menu::open_context_for(format!("row:{ix}"), rows, e.position, window, cx);
                }),
            )
            .child(format!("+{hidden}"));
        cell = cell.child(Anchor::new(badge).card(format!("chips:{ix}"), move |_, _| {
            let mut stack = div()
                .flex()
                .flex_col()
                .gap(px(3.))
                .p(px(3.))
                .bg(theme::panel_bg1())
                .border_1()
                .border_color(theme::section_border())
                .rounded(px(4.))
                .shadow(crate::ui::shadow(theme::shadow_popup(), 6., 20.))
                .text_size(px(13.));
            for c in &list {
                stack = stack.child(chip_inner(c, lane, true, false, None));
            }
            stack.into_any_element()
        }));
    }
    if let Some(e) = editor {
        cell = cell.child(e);
    }
    if let Some(m) = member {
        let used = chips_end(row, width, cx);
        let w = dim_chip_width(&m, cx);
        if row.chips.is_empty() || used + CHIP_SPACING + w <= width {
            cell = cell.child(dim_chip(&m, ix, row.chips.is_empty(), this, cx));
        }
    }
    cell
}

pub(super) fn dim_chip_width(m: &Membership, cx: &App) -> f32 {
    CHIP_PAD + crate::ui::text_width(&m.name, 13., FontWeight::NORMAL, cx)
}

/// The dimmed branch-membership chip: the lit chip look at half opacity, just the branch's name, no tooltip. Hovered, it's
/// at full strength; a press selects the row.
fn dim_chip(
    m: &Membership,
    ix: usize,
    alone: bool,
    this: &WeakEntity<GitVolt>,
    cx: &mut Context<GitVolt>,
) -> impl IntoElement + use<> {
    let lane = m.color as usize;
    let hover = this.clone();
    let refs = vec![m.full_ref.clone()];
    div()
        .id(("chip-dim", ix))
        .flex()
        .items_center()
        .when(alone, |d| d.min_w_0())
        .when(!alone, |d| d.flex_none())
        .h(px(crate::metrics::chip_h()))
        .px(px(5.))
        .rounded(px(3.))
        .bg(theme::lane_alpha(lane, 0.45))
        .text_color(theme::text_selected())
        .opacity(0.5)
        .hover(|d| d.opacity(1.))
        .cursor_pointer()
        .on_hover(move |entered, _, cx| {
            hover.update(cx, |v, cx| v.hover_branch(entered.then(|| refs.clone()), cx)).ok();
        })
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                this.select_row(ix, e.modifiers.into(), cx);
            }),
        )
        .child(div().min_w_0().truncate().child(m.name.clone()))
}

/// A chip's full ref names.
fn c_refs(c: &Chip) -> Vec<String> {
    let mut out: Vec<String> = c.remotes.iter().map(|r| r.1.clone()).collect();
    if c.local {
        out.push(format!("refs/heads/{}", c.name));
    }
    out
}
