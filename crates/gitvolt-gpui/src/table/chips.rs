//! A row's ref chips (`RefLabels.tsx`): their widths, how many fit, the chip itself, what floats over it on hover and the
//! dimmed membership chip.

use super::float::{DIM, Float, Part, Placed, REBASING};
use super::{CHIP_GAP, CHIP_PAD, CHIP_SPACING, CONNECTOR_MIN, ICON, head_check};
use crate::app::{GitVolt, Tab, icon};
use crate::model::*;
use crate::theme;
use crate::ui::menu;
use crate::ui::tooltip::{Placement, tip};
use gitvolt_graph::{TagRemoteLabel, TagRemoteState};
use gpui::prelude::*;
use gpui::*;
use std::collections::HashMap;

/// After the open worktree's detached chip's name: it's HEAD, but no branch's (`worktreeLabel.ts`).
const DETACHED: &str = "(detached)";

/// The worktree a detached-HEAD chip stands for (no branch, remote or tag: its `checked_out`), else none. With the main
/// worktree alone it's the plain `HEAD` chip, which names none (`worktreeLabel.ts`).
pub(crate) fn detached_worktree(c: &Chip) -> Option<&SharedString> {
    if !c.local && !c.tag && c.remotes.is_empty() { c.checked_out.as_ref() } else { None }
}

/// The detached HEAD's chip: the plain `HEAD` one, or the active worktree's.
fn is_detached_head(c: &Chip) -> bool {
    c.head && !c.local && !c.tag && c.remotes.is_empty()
}

/// A detached HEAD sharing the cell with other chips (or the rebasing one) is just its icons: "HEAD" truncated to "H…"
/// beside them read as noise (`RefLabels.tsx`'s `crowded`).
fn icon_only(row: &RowView, c: &Chip, rebasing: bool) -> bool {
    row.chips.len() + usize::from(rebasing) > 1 && is_detached_head(c)
}

/// A tag's source icons (`tags/sources.ts`): none while no remote's tags are known; else whether no known remote has it
/// at this commit (the laptop), and each remote that has a tag of its name.
fn tag_sources(c: &Chip) -> Option<(bool, Vec<&TagRemoteLabel>)> {
    let remotes = c.tag_remotes.as_deref().filter(|_| c.tag)?;
    Some((
        !remotes.iter().any(|r| r.state == TagRemoteState::Same),
        remotes.iter().filter(|r| r.state != TagRemoteState::Missing).collect(),
    ))
}

/// A chip's width (`chipFit.ts`'s `chipWidth`). `icon_only`: no name.
fn chip_width(c: &Chip, icon_only: bool, cx: &App) -> f32 {
    let wt = detached_worktree(c).is_some();
    let tree = usize::from(c.worktree.is_some() || wt);
    let tagged = tag_sources(c);
    let sources = usize::from(c.local || tagged.as_ref().is_some_and(|t| t.0))
        + c.remotes.len()
        + tagged.as_ref().map_or(0, |t| t.1.len());
    let badge = usize::from(crate::forge::card::chip_has_badge(c));
    let warn = usize::from(c.mismatch.is_some());
    let icons = warn + usize::from(c.head) + usize::from(c.tag) + sources + tree + badge;
    let icon_w = warn as f32 * 12.
        + if c.head { head_check() } else { 0. }
        + if c.tag { 12. } else { 0. }
        + (sources + tree + badge) as f32 * ICON;
    if icon_only {
        return CHIP_PAD + icon_w + icons.saturating_sub(1) as f32 * CHIP_GAP;
    }
    let detached =
        if wt && c.head { CHIP_GAP + crate::ui::text_width(DETACHED, 13., FontWeight::NORMAL, cx) } else { 0. };
    CHIP_PAD + crate::ui::text_width(&c.name, 13., FontWeight::NORMAL, cx) + detached + icon_w + icons as f32 * CHIP_GAP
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

/// The rebasing chip's width (`chipFit.ts`'s `rebasingWidth`): the spinner, the name and the dashed border.
fn rebasing_width(name: &str, cx: &App) -> f32 {
    CHIP_PAD + 12. + CHIP_GAP + crate::ui::text_width(name, 13., FontWeight::NORMAL, cx) + 2.
}

/// How a row's chips sit in its cell. Only the first (the rebasing chip, else the first label's) gives up room; the
/// chips after it and the `+N` keep theirs, so a narrow column ellipsizes its name rather than cutting off the chips
/// beside it at the column's edge.
struct Fit {
    /// The labels shown as chips, the rest in `+N`.
    shown: usize,
    /// The first chip's floor: its name ellipsizes away, never its icons, which would run under the next chip. Less
    /// only when the chips after it and the `+N` leave less (the column at its narrowest).
    lead_min: f32,
    /// Where the last chip, or the `+N`, ends: the connector starts there.
    end: f32,
}

fn fit(row: &RowView, width: f32, rebasing: Option<&str>, cx: &App) -> Fit {
    let bare = |c: &Chip| icon_only(row, c, rebasing.is_some());
    let widths: Vec<f32> = row.chips.iter().map(|c| chip_width(c, bare(c), cx)).collect();
    let more_w = |n: usize| crate::ui::text_width(&format!("+{n}"), 11., FontWeight::NORMAL, cx) + 8. + CHIP_SPACING;
    let avail = width - crate::metrics::cell_pad();
    // The rebasing chip comes first and takes its room before the labels are fitted.
    let shown = fit_count(&widths, avail - rebasing.map_or(0., |n| rebasing_width(n, cx) + CHIP_SPACING), more_w);
    let hidden = widths.len() - shown;
    let name_w = |n: &str| crate::ui::text_width(n, 13., FontWeight::NORMAL, cx);
    let (lead, lead_name, after) = if let Some(n) = rebasing {
        (rebasing_width(n, cx), name_w(n), &widths[..shown])
    } else if let Some(c) = row.chips.first() {
        (widths[0], if bare(c) { 0. } else { name_w(&c.name) }, &widths[1..shown])
    } else {
        return Fit { shown: 0, lead_min: 0., end: 0. };
    };
    let trailing = after.iter().map(|w| w + CHIP_SPACING).sum::<f32>() + if hidden > 0 { more_w(hidden) } else { 0. };
    let lead_min = (lead - lead_name).min(avail - trailing).max(0.);
    let end = crate::metrics::cell_pad() + lead.min(avail - trailing).max(lead_min) + trailing;
    Fit { shown, lead_min, end: end.min(width) }
}

/// Where a row's chips end, for the connector to start: what fits, and the `+N` for the rest.
pub(super) fn chips_end(row: &RowView, width: f32, rebasing: Option<&str>, cx: &App) -> f32 {
    fit(row, width, rebasing, cx).end
}

/// A chip's part in a branch drag (`branchDrag.ts`'s classes).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum DragRole {
    /// The dragged branch's: faded.
    Source,
    /// The local branch under the pointer: lit and outlined.
    Target,
}

/// The branch drag under way: the dragged branch and the one under the pointer.
#[derive(Clone, Default)]
pub(super) struct DragState {
    pub(super) from: SharedString,
    pub(super) over: Option<SharedString>,
}

impl DragState {
    fn role(&self, c: &Chip) -> Option<DragRole> {
        if !c.local {
            None
        } else if c.name == self.from {
            Some(DragRole::Source)
        } else if self.over.as_ref() == Some(&c.name) {
            Some(DragRole::Target)
        } else {
            None
        }
    }
}

/// How a chip shows, beside its label.
#[derive(Clone, Copy, Default)]
pub(super) struct Look {
    /// The float's: never truncated, never just its icons.
    pub(super) full: bool,
    /// Its row is selected or hovered.
    pub(super) lit: bool,
    pub(super) icon_only: bool,
    /// What its branch is being put through (`src/pending`).
    pub(super) pending: Option<&'static str>,
    pub(super) drag: Option<DragRole>,
}

/// The first action running on any of a chip's refs.
fn chip_pending(c: &Chip, pending: &HashMap<String, &'static str>) -> Option<&'static str> {
    c_refs(c).iter().find_map(|r| pending.get(r).copied())
}

/// The spinner that takes the check's or a source icon's box while an action runs on the branch, so nothing shifts.
fn pending_mark(box_w: f32) -> Div {
    div().flex().flex_none().w(px(box_w)).justify_center().child(crate::ui::spin::spinner(
        "loader-circle",
        11.,
        theme::text_secondary(),
    ))
}

/// A remote's icon: its project owner's picture once it's loaded (`owned`), else its forge's mark, else a cloud (web:
/// `RemoteIcon`).
fn remote_glyph(remote: &str, color: Hsla, owned: bool) -> AnyElement {
    let kind = crate::forge::card::chip_remote_kind(remote);
    if owned
        && kind.is_some()
        && let Some(picture) = crate::forge::card::chip_remote_owner(remote)
            .and_then(|u| crate::avatars::image_for_url(&u, crate::avatars::device_px(12.)))
    {
        return div()
            .flex_none()
            .size(px(12.))
            .mx(px((ICON - 12.) / 2.))
            .rounded_full()
            .overflow_hidden()
            .child(img(picture).size(px(12.)).rounded_full())
            .into_any_element();
    }
    match kind {
        Some(k) => icon(crate::forge::text::mark_icon(k), 12., color).mx(px((ICON - 12.) / 2.)).into_any_element(),
        None => icon("cloud", ICON, color).into_any_element(),
    }
}

/// A chip. `row`: its row's group, whose hover lights it as selecting the row does. `tips`: where its icons' tooltips go.
pub(super) fn chip_inner(c: &Chip, lane: usize, look: Look, row: Option<SharedString>, tips: Placement) -> Div {
    let target = look.drag == Some(DragRole::Target);
    let lit = c.head || look.lit || target;
    let tint = theme::lane_alpha(lane, if lit { 0.45 } else { 0.25 });
    let text = if lit { theme::text_selected() } else { theme::text_normal() };
    let named = look.full || !look.icon_only;
    // `RefLabels.tsx`'s `ChipContent`: HEAD's spinner is its check's; a checkout's sits where its check will be; any
    // other action's takes the first source icon's place.
    let checking_out = look.pending == Some("checkout") && !c.head;
    let spin_source = look.pending.is_some() && !c.head && !checking_out;
    let wt = detached_worktree(c);
    let local_name = c.name.clone();
    let mut chip = div()
        .relative()
        .flex()
        .when(!look.full, |d| d.min_w_0())
        .items_center()
        .gap(px(CHIP_GAP))
        .h(px(crate::metrics::chip_h()))
        .px(px(5.))
        .rounded(px(3.))
        .bg(tint)
        .text_color(text)
        .when_some(row.filter(|_| look.drag.is_none()), |d, group| {
            d.group_hover(group, move |d| d.bg(theme::lane_alpha(lane, 0.45)).text_color(theme::text_selected()))
        })
        .when(look.drag == Some(DragRole::Source), |d| d.opacity(0.5))
        .when_some(c.mismatch.as_ref(), |d, up| d.child(crate::sidebar::upstream_warning(&c.name, up, 12.)))
        .when(c.head && look.pending.is_none(), |d| d.child(icon("check", head_check(), text)))
        .when((c.head && look.pending.is_some()) || checking_out, |d| d.child(pending_mark(head_check())))
        // An annotated tag's icon is filled, a lightweight one's outlined.
        .when(c.tag, |d| d.child(icon(if c.annotation.is_some() { "tag-filled" } else { "tag" }, 12., text)))
        .when(named, |d| d.child(div().when(!look.full, |d| d.min_w_0().truncate()).child(c.name.clone())))
        .when(named && wt.is_some() && c.head, |d| d.child(div().flex_none().opacity(0.75).child(DETACHED)));
    if c.local {
        chip = chip.child(if spin_source {
            pending_mark(ICON).into_any_element()
        } else {
            tip(format!("{local_name} (Local)"), icon("laptop", ICON, text)).placement(tips).into_any_element()
        });
    }
    for (i, (remote, full_ref)) in c.remotes.iter().enumerate() {
        if i == 0 && spin_source && !c.local {
            chip = chip.child(pending_mark(ICON));
            continue;
        }
        let branch = full_ref.trim_start_matches("refs/remotes/").trim_start_matches(&format!("{remote}/")).to_string();
        chip =
            chip.child(tip(format!("{remote} → {branch} (Remote)"), remote_glyph(remote, text, true)).placement(tips));
    }
    if let Some((local_only, remotes)) = tag_sources(c) {
        if local_only {
            chip = chip.child(tip(format!("{} (Local only)", c.name), icon("laptop", ICON, text)).placement(tips));
        }
        for r in remotes {
            let said = if r.state == TagRemoteState::Same {
                format!("{} → {} (Remote)", r.remote, c.name)
            } else {
                let at = r.commit.as_deref().map_or(String::new(), |s| format!(" ({})", &s[..s.len().min(SHORT_SHA)]));
                format!("{}'s {} points at another commit{at}", r.remote, c.name)
            };
            // Another commit's: the forge's mark in orange, never the owner's picture.
            let same = r.state == TagRemoteState::Same;
            let color = if same { text } else { theme::orange() };
            chip = chip.child(tip(said, remote_glyph(&r.remote, color, same)).placement(tips));
        }
    }
    if wt.is_some() {
        // Its path is the chip's own tooltip.
        chip = chip.child(icon("tree-pine", ICON, text));
    } else if let Some(path) = &c.worktree {
        chip = chip.child(tip(format!("Checked out in {path}"), icon("tree-pine", ICON, text)).placement(tips));
    }
    chip
}

/// The drop target's outline (`graph.css`'s `is-drop-target`): the lane's colour inside the chip, a ring of the text's
/// around it. Last, over the chip's icons.
fn drop_outline(d: Div, role: Option<DragRole>, lane: usize) -> Div {
    d.when(role == Some(DragRole::Target), |d| {
        d.child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left_0()
                .right_0()
                .rounded(px(3.))
                .border_2()
                .border_color(theme::lane(lane)),
        )
        .child(
            div()
                .absolute()
                .top(px(-1.))
                .bottom(px(-1.))
                .left(px(-1.))
                .right(px(-1.))
                .rounded(px(4.))
                .border_1()
                .border_color(theme::text_selected()),
        )
    })
}

/// The branch a rebase is replaying, at HEAD's row while its worktree rebases: a ring and the name, dashed. `full`: its
/// float's copy, untruncated and opaque.
fn rebasing_chip(name: &str, lane: usize, full: bool) -> Div {
    let color = theme::lane(lane);
    div()
        .flex()
        .when(full, |d| d.flex_none().bg(theme::mix(color, 0.45, theme::panel_bg())))
        .when(!full, |d| d.min_w_0().bg(theme::lane_alpha(lane, 0.45)))
        .items_center()
        .gap(px(CHIP_GAP))
        .h(px(crate::metrics::chip_h()))
        .px(px(5.))
        .rounded(px(3.))
        .border_1()
        .border_dashed()
        .border_color(color)
        .text_color(theme::text_selected())
        .child(crate::ui::spin::spinner("loader-circle", 12., theme::text_selected()))
        .child(div().when(!full, |d| d.min_w_0().truncate()).child(name.to_string()))
}

/// A chip's presses, the resting chip's and a floating row's alike: the press selects the row, a double click checks it
/// out, a drag takes a local branch onto another, Alt+click hides or shows it; the right button opens its menu. A press
/// with Ctrl, Shift or Super is the row's selection gesture, never a drag (`branchDrag.ts`). `floating`: a float's row,
/// whose menu keeps the float until the pointer moves.
fn chip_presses(
    el: Stateful<Div>,
    ix: usize,
    c: &Chip,
    sha: &str,
    floating: bool,
    this: &WeakEntity<GitVolt>,
    cx: &mut Context<GitVolt>,
) -> Stateful<Div> {
    let (press_chip, press_sha, menu_chip, menu_sha, weak) =
        (c.clone(), sha.to_string(), c.clone(), sha.to_string(), this.clone());
    el.on_mouse_down(
        MouseButton::Left,
        cx.listener(move |this, e: &MouseDownEvent, _, cx| {
            cx.stop_propagation();
            let m = e.modifiers;
            if m.alt {
                this.alt_click_chip(&press_chip, cx);
            } else if e.click_count == 2 {
                // The row's own press selects each time, with its modifiers (`GraphRow`).
                if m.control || m.shift || m.platform {
                    this.select_row(ix, m.into(), cx);
                }
                this.checkout_chip(&press_sha, &press_chip, cx);
            } else {
                if !(m.control || m.shift || m.platform) {
                    this.start_branch_drag(press_chip.clone(), e.position);
                }
                this.select_row(ix, m.into(), cx);
            }
        }),
    )
    .on_mouse_down(
        MouseButton::Right,
        cx.listener(move |this, e: &MouseDownEvent, window, cx| {
            cx.stop_propagation();
            let rows = if menu_chip.tag {
                this.tag_rows(&menu_chip.name, Some(&menu_sha), false, &weak)
            } else {
                this.commit_rows(ix, Some(&menu_chip), &weak)
            };
            menu::open_context_for(crate::menus::row_target(&menu_sha), rows, e.position, window, cx);
            if floating {
                this.hold_chip_float(e.position);
            }
        }),
    )
}

/// The first seven of a commit's hash, as the chips' tooltips name it.
fn sha7(sha: &str) -> &str {
    &sha[..sha.len().min(7)]
}

/// A chip's own tooltip: a tag's (`TagTip.tsx`), a worktree's detached HEAD's path, or the icon-only detached HEAD's
/// name.
fn chip_tip(a: crate::ui::tooltip::Anchor, c: &Chip, sha: &str, icon_only: bool) -> crate::ui::tooltip::Anchor {
    if c.tag {
        let (annotation, sha) = (c.annotation.clone(), sha.to_string());
        a.card(format!("tag-tip:{}:{sha}", c.name), move |_, _| tag_card(annotation.as_deref(), &sha))
    } else if let Some(path) = detached_worktree(c) {
        a.tip(format!("{path} (HEAD detached at {})", sha7(sha)))
    } else if icon_only {
        a.tip(format!("HEAD (detached at {})", sha7(sha)))
    } else {
        a
    }
}

/// A tag's tooltip, as its chip has it (`TagTip.tsx`): an annotated tag's message, then its tagger and date dimmed; a
/// lightweight tag's "Lightweight tag" and the commit it names.
fn tag_card(annotation: Option<&gitvolt_graph::TagAnnotation>, sha: &str) -> AnyElement {
    div()
        .flex_none()
        .max_w(px(320.))
        .px(px(8.))
        .py(px(5.))
        .rounded(px(4.))
        .border_1()
        .border_color(theme::section_border())
        .bg(theme::panel_bg1())
        .text_color(theme::text_selected())
        .text_size(px(12.))
        .line_height(px(16.8))
        .shadow(crate::ui::shadow(theme::shadow_tooltip(), 2., 8.))
        .child(tag_tip(annotation, sha))
        .into_any_element()
}

/// `TagTip`, on a tag's chip and in its sidebar card: an annotated tag's message (its first lines), then its tagger and
/// date; a lightweight tag's "Lightweight tag" and the commit it names.
pub(crate) fn tag_tip(annotation: Option<&gitvolt_graph::TagAnnotation>, sha: &str) -> Div {
    let meta = |t: String| div().text_color(theme::text_secondary()).child(t);
    let card = div().flex().flex_col().gap(px(4.));
    let Some(a) = annotation else {
        return card
            .child("Lightweight tag")
            .when(!sha.is_empty(), |d| d.child(meta(sha[..sha.len().min(SHORT_SHA)].to_string())));
    };
    let by: Vec<String> = a
        .tagger
        .clone()
        .into_iter()
        .chain((a.time > 0).then(|| crate::model::format_date(a.time)))
        .filter(|s| !s.is_empty())
        .collect();
    card.when(!a.message.is_empty(), |d| d.child(format!("{}{}", a.message, if a.truncated { "\n…" } else { "" })))
        .when(!by.is_empty(), |d| d.child(meta(by.join(" · "))))
}

/// The labels cell: what fits, `+N` for the rest; each chip its own menu, and hovered, its float (`chip_float`). `held`:
/// the row's float is open, which keeps the row hovered.
#[allow(clippy::too_many_arguments)]
pub(super) fn chips_cell(
    row: &RowView,
    ix: usize,
    width: f32,
    selected: bool,
    held: bool,
    group: &SharedString,
    pending: &HashMap<String, &'static str>,
    rebasing: Option<&str>,
    member: Option<std::sync::Arc<Membership>>,
    editor: Option<AnyElement>,
    drag: Option<&DragState>,
    this: &WeakEntity<GitVolt>,
    cx: &mut Context<GitVolt>,
) -> Stateful<Div> {
    let lane = row.color as usize;
    let chips = &row.chips;
    let bare = |c: &Chip| icon_only(row, c, rebasing.is_some());
    let Fit { shown, lead_min, end } = fit(row, width, rebasing, cx);
    let hidden = chips.len() - shown;
    let sha = row.id.to_string();
    let lit = selected || held;
    let hovers = |part: Part, stacks: bool| {
        let (hover, id) = (this.clone(), row.id.clone());
        move |entered: &bool, _: &mut Window, cx: &mut App| {
            hover.update(cx, |v, cx| v.ref_chip_hover(ix, id.clone(), part, *entered, stacks, cx)).ok();
        }
    };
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
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
    if let Some(n) = rebasing {
        // A chip like the others: hovered, it floats its untruncated copy.
        let body = rebasing_chip(n, lane, false)
            .min_w(px(lead_min))
            .id(("chip-rebasing", ix))
            .on_hover(hovers(Part::Chip(REBASING), false));
        cell = cell.child(crate::ui::anchor(format!("chip-rebasing:{ix}"), body).tip(format!("{n} is being rebased")));
    }
    for (i, c) in chips.iter().take(shown).enumerate() {
        let badge = crate::forge::card::chip_badge(c)
            .map(|(tab, kind, mr)| crate::forge::card::mr_badge(tab, kind, &mr, ICON, true, cx));
        let role = drag.and_then(|d| d.role(c));
        let look = Look { full: false, lit, icon_only: bare(c), pending: chip_pending(c, pending), drag: role };
        let body = chip_inner(c, lane, look, Some(group.clone()), Placement::Below).children(badge);
        let lead = i == 0 && rebasing.is_none();
        let body = if lead { body.min_w(px(lead_min)) } else { body.flex_none() };
        let body = drop_outline(body, role, lane)
            .id(("chip", ix * 64 + i))
            .cursor_pointer()
            .on_hover(hovers(Part::Chip(i), hidden > 0));
        let body = chip_presses(body, ix, c, &sha, false, this, cx);
        let key = format!("chip:{ix}:{}", c.name);
        cell = cell.child(chip_tip(crate::ui::anchor(key, body), c, &sha, bare(c)));
    }
    if hidden > 0 {
        // As lit as the checked-out chip when the row's first chip is the active branch, else as the others.
        let head = chips.first().is_some_and(|c| c.head);
        let on = head || lit;
        let badge = div()
            .id(("chip-more", ix))
            .flex_none()
            .px(px(4.))
            .rounded(px(3.))
            .bg(theme::lane_alpha(lane, if on { 0.45 } else { 0.25 }))
            .cursor_pointer()
            .text_size(px(11.))
            .text_color(if on { theme::text_selected() } else { theme::text_normal() })
            .when(!on, |d| {
                d.group_hover(group.clone(), move |d| {
                    d.bg(theme::lane_alpha(lane, 0.45)).text_color(theme::text_selected())
                })
            })
            .on_hover(hovers(Part::More, true))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.select_row(ix, e.modifiers.into(), cx);
                }),
            )
            .child(format!("+{hidden}"));
        cell = cell.child(crate::ui::anchor(format!("chip-more:{ix}"), badge));
    }
    if let Some(e) = editor {
        cell = cell.child(e);
    }
    if let Some(m) = member {
        let w = dim_chip_width(&m, cx);
        if row.chips.is_empty() || end + CHIP_SPACING + w <= width {
            let body = dim_chip(&m, ix, row.chips.is_empty(), cx).on_hover(hovers(Part::Chip(DIM), false));
            cell = cell.child(crate::ui::anchor(format!("chip-dim:{ix}"), body));
        }
    }
    cell
}

/// The float's `Ui::anchor` name: its rows' tooltips go beside it.
const FLOAT: &str = "chip-float";

/// What floats over the hovered chip (`RefLabels.tsx`): its untruncated copy, exactly over it; or, from the first chip or
/// the `+N`, the stack, one full chip per label with the first over the chip, every row as wide as the widest and never
/// narrower than chip and `+N`, opening downward and slid up just enough at the bottom of the rows. Opaque, over the
/// rows and the graph; it takes the pointer (all but the wheel, which scrolls the rows), and each row is its label's chip.
/// Placed once, as the web's is measured on mount: a wheel then moves it with its chip, and the rows' edges clip it.
pub(super) fn chip_float(
    tab: &Tab,
    rebasing: Option<&str>,
    pending: &HashMap<String, &'static str>,
    drag: Option<&DragState>,
    this: &WeakEntity<GitVolt>,
    cx: &mut Context<GitVolt>,
) -> Option<AnyElement> {
    let f = tab.chip_hover.float.as_ref()?;
    let g = tab.graph.as_ref()?;
    let row = g.rows.get(f.row).filter(|r| r.id == f.id)?;
    let rebasing = rebasing.filter(|_| g.head_sha.as_deref() == Some(&row.id));
    let handle = tab.list.0.borrow().base_handle.clone();
    let list = handle.bounds();
    let placed = match f.placed.get() {
        Some(p) => p,
        None => {
            let key = match f.chip {
                DIM => format!("chip-dim:{}", f.row),
                REBASING => format!("chip-rebasing:{}", f.row),
                i => format!("chip:{}:{}", f.row, row.chips.get(i)?.name),
            };
            let ui = crate::ui::Ui::get(cx);
            let chip = ui.anchor(&key)?;
            let more = ui.anchor(&format!("chip-more:{}", f.row)).filter(|_| f.stacked);
            let count = if f.stacked { row.chips.len() } else { 1 };
            let height = px(count as f32 * crate::metrics::chip_h());
            let top = chip.top();
            // Untruncated, it can be wider than what's right of a Branch / Tag column that isn't first: slid left then.
            let min_w = more.map_or(chip.size.width, |m| m.right() - chip.left());
            let widest = match f.chip {
                DIM => dim_chip_width(g.membership.get(f.row)?.as_ref()?, cx),
                REBASING => rebasing_width(rebasing?, cx),
                _ if f.stacked => row.chips.iter().map(|c| chip_width(c, false, cx)).fold(0., f32::max),
                i => chip_width(row.chips.get(i)?, false, cx),
            };
            let widest = px(widest).max(min_w);
            let left = chip.left().min((list.right() - widest).max(list.left()));
            let slide = (top + height - list.bottom()).min(top - list.top()).max(px(0.));
            let p = Placed { left, top: top - slide, chip_top: top, min_w, scroll: handle.offset().y };
            f.placed.set(Some(p));
            p
        }
    };
    let top = placed.top + (handle.offset().y - placed.scroll);
    let (ix, sha) = (f.row, row.id.to_string());
    let (hover, id, stacks) = (this.clone(), row.id.clone(), f.stacked);
    let float = div()
        .id(("chip-float", ix * 64 + f.chip.min(63)))
        .flex()
        .flex_col()
        .min_w(placed.min_w)
        .rounded(px(3.))
        .shadow(crate::ui::shadow(theme::shadow_popup(), 1., 4.))
        .whitespace_nowrap()
        .text_color(theme::text_selected())
        .cursor_pointer()
        .block_mouse_except_scroll()
        // It hides the window's own move listener: a branch dragged over it is still followed.
        .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| this.on_branch_drag(e, cx)))
        .on_hover(move |entered, _, cx| {
            hover.update(cx, |v, cx| v.ref_chip_hover(ix, id.clone(), Part::Float, *entered, stacks, cx)).ok();
        });
    let float = match f.chip {
        DIM => {
            let m = g.membership.get(ix).cloned().flatten()?;
            let body = dim_chip(&m, ix, false, cx).opacity(1.).bg(theme::mix(
                theme::lane(m.color as usize),
                0.45,
                theme::panel_bg(),
            ));
            float.child(body)
        }
        REBASING => {
            let n = rebasing?.to_string();
            float.child(crate::ui::tooltip::tip(
                format!("{n} is being rebased"),
                rebasing_chip(&n, row.color as usize, true),
            ))
        }
        _ => stack_rows(float, row, f, rebasing.is_some(), pending, drag, &sha, this, cx),
    };
    // The rows' edges clip it, as `.graph-scroll` clips the web's.
    let frame = div()
        .w(list.size.width)
        .h(list.size.height)
        .overflow_hidden()
        .child(
            div()
                .absolute()
                .left(placed.left - list.left())
                .top(top - list.top())
                .child(crate::ui::anchor(FLOAT, float)),
        )
        .when_some(tab.chip_hover.hold, |d, at| {
            // A menu opened from the float keeps it until the pointer moves, as the web's DOM hover stays.
            let this = this.clone();
            d.child(
                canvas(
                    |_, _, _| {},
                    move |_, _, window, _| {
                        let this = this.clone();
                        window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble && e.position != at {
                                this.update(cx, |v, cx| v.release_chip_hold(cx)).ok();
                            }
                        });
                    },
                )
                .size_0(),
            )
        });
    Some(anchored().position(list.origin).child(frame).into_any_element())
}

/// A row's labels in its float: the stack of all of them, or the hovered chip's copy. The copy, and the stack's first row
/// over the chip, keep the chip's own tooltip.
#[allow(clippy::too_many_arguments)]
fn stack_rows(
    mut float: Stateful<Div>,
    row: &RowView,
    f: &Float,
    rebasing: bool,
    pending: &HashMap<String, &'static str>,
    drag: Option<&DragState>,
    sha: &str,
    this: &WeakEntity<GitVolt>,
    cx: &mut Context<GitVolt>,
) -> Stateful<Div> {
    let (ix, lane, stacks) = (f.row, row.color as usize, f.stacked);
    let labels: Vec<usize> = if f.stacked { (0..row.chips.len()).collect() } else { vec![f.chip] };
    let tint = |share: f32| theme::mix(theme::lane(lane), share, theme::panel_bg());
    let (first_bg, rest_bg, hover_bg) = (tint(0.45), tint(0.25), tint(0.35));
    let tips = if f.stacked { Placement::RightOf(FLOAT) } else { Placement::Below };
    let last = labels.len().saturating_sub(1);
    for (at, &k) in labels.iter().enumerate() {
        let Some(c) = row.chips.get(k) else { continue };
        let badge = crate::forge::card::chip_badge(c)
            .map(|(tab, kind, mr)| crate::forge::card::mr_badge(tab, kind, &mr, ICON, true, cx));
        let (hover, id) = (this.clone(), row.id.clone());
        let role = drag.and_then(|d| d.role(c));
        let look = Look { full: true, lit: true, icon_only: false, pending: chip_pending(c, pending), drag: role };
        let body = chip_inner(c, lane, look, None, tips)
            .children(badge)
            .bg(if role == Some(DragRole::Target) || at == 0 { first_bg } else { rest_bg })
            .rounded(px(0.))
            .when(at == 0, |d| d.rounded_t(px(3.)))
            .when(at == last, |d| d.rounded_b(px(3.)));
        let body = drop_outline(body, role, lane)
            .id(("chip-float-row", ix * 64 + k))
            .when(at > 0 && role.is_none(), |d| d.hover(move |d| d.bg(hover_bg)))
            .on_hover(move |entered, _, cx| {
                hover.update(cx, |v, cx| v.ref_chip_hover(ix, id.clone(), Part::Row(k), *entered, stacks, cx)).ok();
            });
        let body = chip_presses(body, ix, c, sha, true, this, cx);
        // Its own name, not the resting chip's: a branch dropped on it lands on its label, and the stack's place,
        // slid up, never moves the chip it's measured from.
        let key = format!("chip-float:{ix}:{}", c.name);
        let bare = at == 0 && icon_only(row, c, rebasing);
        float = float.child(chip_tip(crate::ui::anchor(key, body), c, sha, bare).placement(tips));
    }
    float
}

pub(super) fn dim_chip_width(m: &Membership, cx: &App) -> f32 {
    CHIP_PAD + crate::ui::text_width(&m.name, 13., FontWeight::NORMAL, cx)
}

/// The dimmed branch-membership chip: the lit chip look at half opacity, just the branch's name, no tooltip. Hovered, it
/// floats its copy at full strength (`DimChip`), which focuses its branch; a press selects the row.
fn dim_chip(m: &Membership, ix: usize, alone: bool, cx: &mut Context<GitVolt>) -> Stateful<Div> {
    let lane = m.color as usize;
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn a_detached_head_beside_other_chips_is_its_icons_and_a_worktrees_names_its_path() {
        let head = Chip { name: "HEAD".into(), head: true, ..Default::default() };
        let branch = Chip { name: "main".into(), local: true, ..Default::default() };
        let row = |chips: Vec<Chip>| RowView { chips, ..crate::app::tests::row(1) };
        assert!(!icon_only(&row(vec![head.clone()]), &head, false), "alone: named");
        assert!(icon_only(&row(vec![head.clone()]), &head, true), "beside the rebasing chip");
        assert!(icon_only(&row(vec![head.clone(), branch.clone()]), &head, false));
        assert!(!icon_only(&row(vec![head.clone(), branch.clone()]), &branch, false));
        let wt = Chip { checked_out: Some("/work/ferry".into()), ..head };
        assert_eq!(detached_worktree(&wt).map(|s| s.as_ref()), Some("/work/ferry"));
        assert_eq!(detached_worktree(&Chip { checked_out: Some("/work".into()), ..branch }), None);
    }

    #[test]
    fn a_tags_sources_are_its_remotes_that_know_it_and_the_laptop_when_none_has_it_here() {
        let on = |remote: &str, state| TagRemoteLabel {
            remote: remote.into(),
            host: None,
            host_kind: gitvolt_graph::HostKind::Generic,
            state,
            commit: None,
        };
        let tag = |remotes: Option<Vec<TagRemoteLabel>>| Chip {
            name: "v2.4.0".into(),
            tag: true,
            tag_remotes: remotes.map(Into::into),
            ..Default::default()
        };
        assert!(tag_sources(&tag(None)).is_none(), "no remote's tags known: no icon");
        let missing = tag(Some(vec![on("origin", TagRemoteState::Missing)]));
        let (local, remotes) = tag_sources(&missing).unwrap();
        assert!(local && remotes.is_empty());
        let t = tag(Some(vec![on("origin", TagRemoteState::Same), on("fork", TagRemoteState::Other)]));
        let (local, remotes) = tag_sources(&t).unwrap();
        assert!(!local);
        assert_eq!(remotes.iter().map(|r| r.remote.as_str()).collect::<Vec<_>>(), ["origin", "fork"]);
    }
}
