//! The graph table (`ui/src/graph/GraphView.tsx`, `columns.ts`, `RefLabels.tsx`, `rowDim.ts`): the
//! header with its resizers and its right-click menu, the rows with their chips, the WIP row and the
//! Load older commits row.

use crate::app::{GitVolt, Tab, icon};
use crate::graph::{RowGeometry, paint_row};
use crate::model::*;
use crate::theme;
use crate::ui::menu::{self, MenuRow};
use crate::ui::scrollbar::OneAxis;
use crate::ui::tooltip::{Anchor, Placement, tip};
use gitvolt_core::api::Request;
use gitvolt_graph::NodeKind;
use gpui::prelude::*;
use gpui::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

pub const HEADER_H: f32 = 25.;
pub const SCROLLBAR_W: f32 = 10.;
const SHA_PAD: f32 = 6.;
/// `--motion-row-color` and `--motion-row-dim`.
const ROW_COLOR: Duration = Duration::from_millis(200);
const ROW_DIM: Duration = Duration::from_millis(500);
const PIN_FULL_MIN: f32 = 130.;
/// How long the pointer rests on a chip before its branch is focused.
const BRANCH_FOCUS_DELAY: Duration = Duration::from_millis(500);
const MESSAGE_TIP_DELAY: u64 = 500;
const CHIP_PAD: f32 = 10.;
const CHIP_GAP: f32 = 3.;
const CHIP_SPACING: f32 = 4.;
const CONNECTOR_MIN: f32 = 8.;
const ICON: f32 = 14.;
const HEAD_CHECK: f32 = 16.;
const WIP_DRAFT_H: f32 = 22.;

/// A column's edge being dragged.
#[derive(Debug, Clone, PartialEq)]
pub struct ColumnDrag {
    pub col: Col,
    pub x: f32,
    pub start: Columns,
    pub prefs: ColumnPrefs,
    pub available: f32,
    pub graph_max: f32,
}

/// Commit messages for the row's tooltip, by id; `None`: on its way.
pub type MessageCache = Rc<RefCell<HashMap<String, Option<SharedString>>>>;

fn chip_width(c: &Chip, cx: &App) -> f32 {
    let sources = usize::from(c.local) + c.remotes.len();
    let badge = usize::from(crate::forge::card::chip_badge(c).is_some());
    let icons = usize::from(c.head) + usize::from(c.tag) + sources + badge;
    let icon_w = if c.head { HEAD_CHECK } else { 0. } + if c.tag { 12. } else { 0. } + (sources + badge) as f32 * ICON;
    CHIP_PAD + crate::ui::text_width(&c.name, 13., FontWeight::NORMAL, cx) + icon_w + icons as f32 * CHIP_GAP
}

/// `fitCount`: how many chips fit, a `+N` badge for the rest.
pub fn fit_count(widths: &[f32], avail: f32, more: impl Fn(usize) -> f32) -> usize {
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
fn chips_end(row: &RowView, width: f32, cx: &App) -> f32 {
    let widths: Vec<f32> = row.chips.iter().map(|c| chip_width(c, cx)).collect();
    let more_w = |n: usize| crate::ui::text_width(&format!("+{n}"), 11., FontWeight::NORMAL, cx) + 8. + CHIP_SPACING;
    let shown = fit_count(&widths, width - crate::metrics::cell_pad(), more_w);
    let hidden = widths.len().saturating_sub(shown);
    let sum: f32 = widths.iter().take(shown).sum::<f32>() + shown.saturating_sub(1) as f32 * CHIP_SPACING;
    (crate::metrics::cell_pad() + sum + if hidden > 0 { more_w(hidden) } else { 0. }).min(width)
}

/// A chip. `row`: its row's group, whose hover lights it as selecting the row does.
fn chip_inner(c: &Chip, lane: usize, full: bool, lit: bool, row: Option<SharedString>) -> Div {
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
        .when(c.head, |d| d.child(icon("check", HEAD_CHECK, text)))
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

/// The live preview's history (`LivePreview.tsx`), as the graph builder lays it out: `feature/trade-ui` forks from main
/// (row 4), gets two commits beside one on main, and is merged back (row 0).
pub fn preview_rows() -> Vec<RowView> {
    const TOP: u32 = 0;
    const BOTTOM: u32 = 1;
    const FULL: u32 = 2;
    let seg =
        |from: u32, to: u32, half: u32, color: u32| decode_segment(from | (to << 10) | (half << 20) | (color << 22));
    let local = |name: &str, head: bool, remote: bool| Chip {
        name: name.to_string().into(),
        head,
        local: true,
        remote,
        tag: false,
        remotes: if remote { vec![("origin".to_string(), format!("refs/remotes/origin/{name}"))] } else { Vec::new() },
        worktree: None,
    };
    let row =
        |n: usize, kind: NodeKind, lane: u16, segments: Vec<Seg>, summary: &str, author: &str, chips: Vec<Chip>| {
            let email = format!("{}@example.com", author.split(' ').next().unwrap_or_default().to_lowercase());
            RowView {
                id: n.to_string().repeat(40).into(),
                kind,
                lane,
                color: lane as u8,
                segments,
                summary: summary.to_string().into(),
                author: author.to_string().into(),
                date: SharedString::default(),
                time: 0,
                sha: SharedString::default(),
                initials: initials(author).into(),
                avatar: avatar_lane(author, &email, 10),
                chips,
                worktree: None,
                email,
                parents: Vec::new(),
                stash_branch: None,
                mr_refs: Vec::new(),
                body: SharedString::default(),
                wip: None,
                collapsed: None,
                fold: None,
                ghosts: Vec::new(),
            }
        };
    vec![
        row(
            1,
            NodeKind::Merge,
            0,
            vec![seg(0, 0, BOTTOM, 0), seg(0, 1, BOTTOM, 1)],
            "Merge branch 'feature/trade-ui'",
            "Mira Okonkwo",
            vec![local("main", true, true)],
        ),
        row(
            2,
            NodeKind::Commit,
            1,
            vec![seg(0, 0, FULL, 0), seg(1, 1, TOP, 1), seg(1, 1, BOTTOM, 1)],
            "Trade screen lists the cargo hold",
            "Tobin Vasquez",
            vec![local("feature/trade-ui", false, false)],
        ),
        row(
            3,
            NodeKind::Commit,
            0,
            vec![seg(0, 0, TOP, 0), seg(0, 0, BOTTOM, 0), seg(1, 1, FULL, 1)],
            "Fuel gauge reads the tank",
            "Mira Okonkwo",
            Vec::new(),
        ),
        row(
            4,
            NodeKind::Commit,
            1,
            vec![seg(0, 0, FULL, 0), seg(1, 1, TOP, 1), seg(1, 1, BOTTOM, 1)],
            "Trade screen: buy and sell prices",
            "Tobin Vasquez",
            Vec::new(),
        ),
        row(
            5,
            NodeKind::Commit,
            0,
            vec![seg(0, 0, TOP, 0), seg(1, 0, TOP, 1), seg(0, 0, BOTTOM, 0)],
            "Cargo hold has a weight limit",
            "Juno Halloran",
            Vec::new(),
        ),
    ]
}

/// The theme editor's live preview of the graph (`PreviewGraph`): a few rows drawn by the graph's own painter and chips, the
/// third selected with main's dimmed chip, in the applied theme. Inert.
pub fn preview_graph(width: f32, cx: &App) -> AnyElement {
    const LABELS: f32 = 120.;
    const SELECTED: usize = 2;
    let rows = Rc::new(preview_rows());
    let graph_w = auto_graph_width(2);
    let row_h = crate::metrics::row_h();
    let mut out = div().relative().w(px(width)).h(px(row_h * rows.len() as f32)).overflow_hidden().text_size(px(13.));
    for (ix, row) in rows.iter().enumerate() {
        let selected = ix == SELECTED;
        let dim = selected.then(|| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .h(px(crate::metrics::chip_h()))
                .px(px(5.))
                .rounded(px(3.))
                .bg(theme::lane_alpha(0, 0.45))
                .text_color(theme::text_selected())
                .opacity(0.5)
                .child("main")
        });
        let geometry = RowGeometry {
            chips_end: chips_end(row, LABELS, cx),
            graph_x: LABELS,
            graph_w,
            clipped: false,
            selected,
            head: ix == 0,
        };
        let painter = rows.clone();
        let labels = div()
            .flex()
            .flex_none()
            .w(px(LABELS))
            .h(px(row_h))
            .items_center()
            .gap(px(CHIP_SPACING))
            .pl(px(crate::metrics::cell_pad()))
            .overflow_hidden()
            .when(selected, |d| d.bg(theme::selected_row()))
            .children(row.chips.iter().map(|c| chip_inner(c, row.color as usize, false, false, None)))
            .children(dim);
        let message = div()
            .flex()
            .flex_1()
            .min_w_0()
            .h(px(row_h))
            .items_center()
            .px(px(crate::metrics::cell_pad()))
            .text_color(if selected { theme::text_selected() } else { theme::text_normal() })
            .when(selected, |d| d.bg(theme::selected_row()))
            .child(div().min_w_0().truncate().child(row.summary.clone()));
        out = out.child(
            div()
                .absolute()
                .top(px(ix as f32 * row_h))
                .left_0()
                .w(px(width))
                .h(px(row_h))
                .flex()
                .child(
                    canvas(
                        |_, _, _| {},
                        move |bounds, _, window, cx| paint_row(bounds, &painter[ix], ix, geometry, None, window, cx),
                    )
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
                )
                .child(labels)
                .child(div().flex_none().w(px(graph_w)))
                .child(message),
        );
    }
    out.into_any_element()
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
fn chips_cell(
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

fn dim_chip_width(m: &Membership, cx: &App) -> f32 {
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

fn status_count(glyph: &'static str, color: Hsla, n: u32) -> Option<Div> {
    (n > 0).then(|| {
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(2.))
            .text_size(px(11.))
            .text_color(theme::text_secondary())
            .child(icon(glyph, 12., color))
            .child(n.to_string())
    })
}

/// The WIP row's message: its draft box, the worktree's name, and the counts.
fn wip_cell(draft: Option<&Entity<crate::ui::input::TextInput>>, w: &WipCounts, width: f32, focused: bool) -> Div {
    div()
        .flex()
        .flex_none()
        .w(px(width))
        .h(px(crate::metrics::row_h()))
        .items_center()
        .gap(px(8.))
        .px(px(crate::metrics::cell_pad()))
        .overflow_hidden()
        .child(
            div()
                .flex()
                .flex_none()
                .w(px(116.))
                .h(px(WIP_DRAFT_H))
                .items_center()
                .px(px(8.))
                .bg(theme::wip_input_bg())
                .border_1()
                .border_color(if focused { theme::blue() } else { theme::wip_input_border() })
                .rounded(px(4.))
                .text_color(theme::text_normal())
                .children(draft.cloned()),
        )
        .when_some(w.name.clone(), |d, n| {
            d.child(div().min_w_0().truncate().text_color(theme::text_secondary()).child(n))
        })
        .children(status_count("status-modified", theme::status_modified(), w.modified))
        .children(status_count("status-added", theme::status_added(), w.added))
        .children(status_count("status-deleted", theme::status_deleted(), w.deleted))
        .children(status_count("status-renamed", theme::blue(), w.renamed))
        .children(status_count("status-conflicted", theme::status_conflicted(), w.conflicted))
}

/// A chip's full ref names.
fn c_refs(c: &Chip) -> Vec<String> {
    let mut out: Vec<String> = c.remotes.iter().map(|r| r.1.clone()).collect();
    if c.local {
        out.push(format!("refs/heads/{}", c.name));
    }
    out
}

/// A number with thousands separators.
pub fn with_commas(n: u32) -> String {
    let text = n.to_string();
    let mut out = String::new();
    for (i, c) in text.chars().enumerate() {
        if i > 0 && (text.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

impl GitVolt {
    /// A chip hovered: after a rest, every row outside its branch dims; leaving it undims at once.
    pub fn hover_branch(&mut self, refs: Option<Vec<String>>, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        tab.branch_hover = tab.branch_hover.wrapping_add(1);
        let (generation, repo) = (tab.branch_hover, tab.id);
        let Some(refs) = refs else {
            if tab.branch_keep.take().is_some() {
                cx.notify();
            }
            return;
        };
        let timer = cx.background_executor().timer(BRANCH_FOCUS_DELAY);
        cx.spawn(async move |this, cx| {
            timer.await;
            this.update(cx, |this, cx| {
                let Some(tab) = this.tabs.iter_mut().find(|t| t.id == repo).filter(|t| t.branch_hover == generation)
                else {
                    return;
                };
                let Some(graph) = tab.graph.clone() else { return };
                tab.branch_keep = Some(Rc::new(focus_rows(&graph, &refs)));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Asks for a row's whole message, for its tooltip.
    fn read_message(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(repo) = self.tabs.get(self.active).map(|t| t.id) else { return };
        if cfg!(test) {
            return;
        }
        let api = self.api.clone();
        let at = id.clone();
        let done = self.rt.spawn(async move {
            api.dispatch(Request::CommitMessage { repo: crate::app::core_repo(repo), id: at }).await
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(v)) = done.await else { return };
            let (summary, body) =
                (v["summary"].as_str().unwrap_or_default(), v["body"].as_str().unwrap_or_default().trim());
            let text: SharedString =
                if body.is_empty() { summary.to_string().into() } else { format!("{summary}\n\n{body}").into() };
            this.update(cx, |this, cx| {
                this.messages.borrow_mut().insert(id, Some(text));
                cx.refresh_windows();
            })
            .ok();
        })
        .detach();
    }

    pub fn on_column_drag(&mut self, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(drag) = self.column_drag.clone() else { return };
        if e.pressed_button != Some(MouseButton::Left) {
            return self.end_column_drag(cx);
        }
        let prefs = resize_column(
            drag.col,
            &drag.start,
            &drag.prefs,
            e.position.x.as_f32() - drag.x,
            drag.available,
            drag.graph_max,
        );
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.column_prefs = prefs;
            cx.notify();
        }
    }

    pub fn end_column_drag(&mut self, cx: &mut Context<Self>) {
        if self.column_drag.take().is_some() {
            self.save_layout();
            cx.notify();
        }
    }

    fn reset_column(&mut self, col: Col, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let d = ColumnPrefs::default();
        match col {
            Col::Labels => tab.column_prefs.labels = d.labels,
            Col::Graph => tab.column_prefs.graph = None,
            Col::Message => tab.column_prefs.message = None,
            Col::Author => tab.column_prefs.author = d.author,
            Col::Date => tab.column_prefs.date = d.date,
            Col::Sha => tab.column_prefs.sha = d.sha,
        }
        self.save_layout();
        cx.notify();
    }

    fn toggle_column(&mut self, col: Col, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        if !tab.hidden_columns.remove(&col) {
            tab.hidden_columns.insert(col);
        }
        self.save_layout();
        cx.notify();
    }

    /// `column` menu: every column but Graph and Message can be hidden, per repository.
    fn column_rows(&self, this: &WeakEntity<GitVolt>) -> Vec<MenuRow> {
        let hidden = self.tabs.get(self.active).map(|t| t.hidden_columns.clone()).unwrap_or_default();
        HIDEABLE
            .iter()
            .map(|(col, name)| {
                let off = hidden.contains(col);
                let (col, weak) = (*col, this.clone());
                MenuRow::action(
                    format!("column.{name}"),
                    format!("{} {name}", if off { "Show" } else { "Hide" }),
                    if off { "eye" } else { "eye-off" },
                    format!("{} the {name} column for this repository", if off { "Show" } else { "Hide" }),
                    move |_, cx| {
                        weak.update(cx, |v, cx| v.toggle_column(col, cx)).ok();
                    },
                )
            })
            .collect()
    }
}

/// What a header cell needs of the table.
#[derive(Clone)]
struct HeadContext {
    cols: Columns,
    available: f32,
    graph_max: f32,
}

fn head_cell(
    col: Col,
    width: f32,
    title: &'static str,
    name: &'static str,
    glyph: &'static str,
    head: &HeadContext,
    cx: &mut Context<GitVolt>,
) -> Stateful<Div> {
    let start = head.clone();
    let resizer = div()
        .id(("col-resizer", col as usize))
        .group("col-resizer")
        .absolute()
        .top_0()
        .bottom_0()
        .right(px(-4.))
        .w(px(8.))
        .cursor(CursorStyle::ResizeLeftRight)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                if e.click_count == 2 {
                    return this.reset_column(col, cx);
                }
                let Some(tab) = this.tabs.get(this.active) else { return };
                this.column_drag = Some(ColumnDrag {
                    col,
                    x: e.position.x.as_f32(),
                    start: start.cols,
                    prefs: tab.column_prefs.clone(),
                    available: start.available,
                    graph_max: start.graph_max,
                });
            }),
        )
        .child(div().absolute().top(px(4.)).bottom(px(4.)).left(px(3.)).w(px(2.)).hover(|d| d.bg(theme::blue())));
    let label: AnyElement = if is_collapsed(col, width) {
        tip(name, icon(glyph, 13., theme::text_secondary())).into_any_element()
    } else {
        div().min_w_0().truncate().child(title).into_any_element()
    };
    div()
        .id(("col-head", col as usize))
        .relative()
        .flex()
        .flex_none()
        .w(px(width))
        .h_full()
        .items_center()
        .px(px(if col == Col::Sha { SHA_PAD } else { crate::metrics::cell_pad() }))
        .child(label)
        .child(resizer)
}

pub fn graph_table(this: &GitVolt, width: f32, window: &Window, cx: &mut Context<GitVolt>) -> AnyElement {
    let Some(tab) = this.tabs.get(this.active) else {
        return div()
            .flex()
            .flex_1()
            .items_center()
            .justify_center()
            .text_color(theme::text_disabled())
            .child("Open a repository (Ctrl+O)")
            .into_any_element();
    };
    let Some(graph) = tab.graph.clone() else {
        let text: SharedString = tab.error.clone().unwrap_or_else(|| "Loading…".into());
        return div()
            .flex()
            .flex_1()
            .items_center()
            .justify_center()
            .text_color(theme::text_disabled())
            .child(text)
            .into_any_element();
    };
    // The scrollbar takes its room only when there's something to scroll.
    let list_h = window.viewport_size().height.as_f32() - 30. - 34. - 44. - 22. - HEADER_H;
    let scrolls = (graph.rows.len() + usize::from(graph.truncated)) as f32 * crate::metrics::row_h() > list_h;
    let gutter = if scrolls { SCROLLBAR_W } else { 0. };
    let available = width - gutter;
    let cols = allocate_columns(&tab.column_prefs, available, &tab.hidden_columns, graph.max_lanes);
    let hidden = tab.hidden_columns.clone();
    let head = HeadContext { cols, available, graph_max: crate::model::auto_graph_width(graph.max_lanes) };
    let shown = |c: Col| !hidden.contains(&c);
    let weak = cx.weak_entity();
    let compact = cols.graph < PIN_FULL_MIN;
    let pin_kind = tab.repo_settings(&this.profile)["pin"]["kind"].as_str().unwrap_or("auto").to_string();
    let pair: Vec<String> = graph.pinned_refs.iter().map(|r| crate::stacks::short_ref(r)).collect();
    let pin_label = if pin_kind == "off" || pair.is_empty() { "No trunk".to_string() } else { pair.join(" ↔ ") };
    let both = if pair.len() > 1 { format!(": both {} stay at the left", pair.join(" and ")) } else { String::new() };
    let pin_tip = if pin_kind == "off" {
        "No pinned trunk. Click to pin a branch to the left".to_string()
    } else {
        format!(
            "Pinned trunk: {pin_label}{}{both}. Click to change",
            if pin_kind == "auto" { " (default)" } else { "" }
        )
    };
    let pin_open = crate::ui::picker::is_open_on("graph-pin", cx);
    let pin = Some(tip(
        pin_tip,
        crate::ui::anchor(
            "graph-pin",
            div()
                .id("graph-pin")
                .flex()
                .min_w_0()
                .items_center()
                .gap(px(3.))
                .ml(px(6.))
                .px(px(4.))
                .py(px(1.))
                .font_features(crate::glyphs::spacing(0.))
                .rounded(px(3.))
                .cursor_pointer()
                .when(pin_open, |d| d.bg(theme::hover_row()))
                .hover(|d| d.bg(theme::hover_row()))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.open_pin_picker(window, cx);
                    }),
                )
                .child(icon("pin", 12., theme::text_secondary()))
                .when(!compact, |d| d.child(div().min_w_0().truncate().child(pin_label.clone()))),
        ),
    ));
    let mut header = div()
        .id("graph-header")
        .flex()
        .flex_1()
        .h(px(HEADER_H))
        .items_center()
        .border_b_1()
        .border_color(theme::section_border())
        .font_features(crate::glyphs::spacing(0.04))
        .text_size(px(10.))
        .text_color(theme::text_secondary())
        .on_mouse_down(MouseButton::Right, {
            let weak = weak.clone();
            cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                let rows = this.column_rows(&weak);
                menu::open_context(rows, e.position, window, cx);
            })
        });
    if shown(Col::Labels) {
        header = header.child(head_cell(Col::Labels, cols.labels, "BRANCH / TAG", "Branch / Tag", "tag", &head, cx));
    }
    header = header
        .child(head_cell(Col::Graph, cols.graph, "GRAPH", "Graph", "git-graph", &head, cx).children(pin))
        .child(head_cell(Col::Message, cols.message, "COMMIT MESSAGE", "Commit message", "message-square", &head, cx));
    if shown(Col::Author) {
        header = header.child(head_cell(Col::Author, cols.author, "AUTHOR", "Author", "user", &head, cx));
    }
    if shown(Col::Date) {
        header = header.child(head_cell(
            Col::Date,
            cols.date,
            "COMMIT DATE / TIME",
            "Commit date / time",
            "clock",
            &head,
            cx,
        ));
    }
    if shown(Col::Sha) {
        header = header.child(head_cell(Col::Sha, cols.sha, "SHA", "SHA", "hash", &head, cx));
    }
    let selected = tab.selected;
    let picked = tab.picked();
    let hover_chip = tab.hover_chip.clone();
    let rows = graph.clone();
    let keep = tab.find.keep.clone();
    let branch_keep = tab.branch_keep.clone();
    let row_cols = cols;
    let drafts = tab.row_drafts.clone();
    let pending = tab.pending.clone();
    let head_sha = tab.graph.as_ref().and_then(|g| g.head_sha.clone());
    let rebasing_branch = tab.graph.as_ref().and_then(|g| match g.in_progress.get(&tab.worktree) {
        Some(gitvolt_graph::InProgress::Rebase { head_name, .. }) => {
            Some(head_name.trim_start_matches("refs/heads/").to_string())
        }
        _ => None,
    });
    let (repo, loaded, loading) = (tab.id, graph.rows.len() as u32, tab.loading);
    let older = graph.truncated;
    let messages = this.messages.clone();
    let list = uniform_list(
        "graph",
        graph.rows.len() + usize::from(older),
        cx.processor(move |view, range: Range<usize>, window, cx| {
            let graph = rows.clone();
            let cols = &row_cols;
            let weak = cx.weak_entity();
            range
                .map(|ix| {
                    if ix == graph.rows.len() {
                        return load_older_row(repo, loaded, loading, cx);
                    }
                    let row = &graph.rows[ix];
                    let is_selected = selected == Some(ix) || picked.contains(&ix);
                    let member = graph
                        .membership
                        .get(ix)
                        .cloned()
                        .flatten()
                        .filter(|_| is_selected || hover_chip.as_ref() == Some(&row.id));
                    let filter = keep.as_ref().is_some_and(|k| !k.contains(&ix));
                    let branch = branch_keep.as_ref().is_some_and(|k| !k.contains(&ix));
                    let chips_stop = chips_end(row, cols.labels, cx);
                    let chips_stop = match &member {
                        Some(m)
                            if !row.chips.is_empty()
                                && chips_stop + CHIP_SPACING + dim_chip_width(m, cx) <= cols.labels =>
                        {
                            chips_stop + CHIP_SPACING + dim_chip_width(m, cx)
                        }
                        _ => chips_stop,
                    };
                    let geometry = RowGeometry {
                        chips_end: chips_stop,
                        graph_x: cols.labels,
                        graph_w: cols.graph,
                        clipped: cols.clipped,
                        selected: is_selected,
                        head: graph.head_row == Some(ix),
                    };
                    let painter = graph.clone();
                    let picture = if row.kind == NodeKind::Commit {
                        crate::avatars::image_for(&row.email, &row.author)
                    } else {
                        None
                    };
                    let group: SharedString = format!("row-{ix}").into();
                    // `graph.css`'s row motion: a selection's and a dim's colour ease.
                    let row_key = {
                        use std::hash::{Hash, Hasher};
                        let mut h = std::collections::hash_map::DefaultHasher::new();
                        row.id.hash(&mut h);
                        h.finish()
                    };
                    let running = std::cell::Cell::new(false);
                    let eased = |slot: u64, target: Hsla| {
                        let (length, curve) = if filter || branch {
                            (ROW_DIM, crate::ui::ease::Curve::EaseOut)
                        } else {
                            (ROW_COLOR, crate::ui::ease::Curve::EaseIn)
                        };
                        let mut on = false;
                        let c = crate::ui::ease::colour(row_key ^ slot, target, length, curve, &mut on);
                        if on {
                            running.set(true);
                        }
                        c
                    };
                    let cell = |w: f32, color: Hsla, text: SharedString| {
                        // A dim row keeps its dim; the stronger of Find's and a branch's wins.
                        let color = if filter {
                            theme::text_row_dimmed()
                        } else if branch {
                            theme::text_row_dimmed_branch()
                        } else if is_selected {
                            theme::text_selected()
                        } else {
                            color
                        };
                        let color = eased(w.to_bits() as u64 + 16, color);
                        div()
                            .h(px(crate::metrics::row_h()))
                            .flex()
                            .flex_none()
                            .w(px(w))
                            .items_center()
                            .px(px(crate::metrics::cell_pad()))
                            .min_w_0()
                            .overflow_hidden()
                            .text_color(color)
                            .when(is_selected, |d| d.bg(theme::selected_row()))
                            .when(!is_selected, |d| d.group_hover(group.clone(), |d| d.bg(theme::hover_row())))
                            .child(div().truncate().child(text))
                    };
                    let message: AnyElement = match row.wip.as_ref() {
                        Some(w) => {
                            let draft = row.worktree.as_ref().and_then(|p| drafts.get(p));
                            let focused = draft.is_some_and(|d| d.read(cx).is_focused(window));
                            wip_cell(draft, w, cols.message, focused)
                        }
                        .when(is_selected, |d| d.bg(theme::selected_row()))
                        .when(!is_selected, |d| d.group_hover(group.clone(), |d| d.bg(theme::hover_row())))
                        .into_any_element(),
                        None => {
                            let dim_color = if filter {
                                theme::text_row_dimmed()
                            } else if branch {
                                theme::text_row_dimmed_branch()
                            } else {
                                theme::text_disabled()
                            };
                            let body = if let Some(c) = &row.collapsed {
                                message_cell(
                                    cols.message,
                                    is_selected,
                                    filter,
                                    branch,
                                    format!("⋮ {} more commits on {}", c.count, c.branch).into(),
                                    Vec::new(),
                                    None,
                                    dim_color,
                                    true,
                                    group.clone(),
                                    &eased,
                                )
                            } else {
                                let mut marks: Vec<AnyElement> = row
                                    .stash_branch
                                    .clone()
                                    .into_iter()
                                    .map(|b| {
                                        div().flex_none().ml(px(10.)).text_color(dim_color).child(b).into_any_element()
                                    })
                                    .collect();
                                if let Some(f) = &row.fold {
                                    let word = if f.count == 1 { "folded commit" } else { "folded commits" };
                                    marks.push(
                                        div()
                                            .flex_none()
                                            .ml(px(10.))
                                            .text_color(dim_color)
                                            .child(format!("⋮ {} {word}", f.count))
                                            .into_any_element(),
                                    );
                                }
                                if !row.ghosts.is_empty() {
                                    let ghosts = row.ghosts.clone();
                                    marks.push(
                                        crate::ui::anchor(
                                            format!("ghosts:{ix}"),
                                            div()
                                                .id(("ghost-mark", ix))
                                                .flex_none()
                                                .ml(px(10.))
                                                .text_color(dim_color)
                                                .cursor_pointer()
                                                .hover(|d| d.text_color(theme::text_selected()))
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                                                        cx.stop_propagation();
                                                        let at = Bounds::new(e.position, size(px(8.), px(8.)));
                                                        this.open_ghosts(ghosts.clone(), at, window, cx);
                                                    }),
                                                )
                                                .child(crate::presets::hidden_text(&row.ghosts).0),
                                        )
                                        .into_any_element(),
                                    );
                                }
                                message_cell(
                                    cols.message,
                                    is_selected,
                                    filter,
                                    branch,
                                    row.summary.clone(),
                                    marks,
                                    (!row.body.is_empty()).then(|| row.body.clone()),
                                    dim_color,
                                    false,
                                    group.clone(),
                                    &eased,
                                )
                            };
                            if row.kind == NodeKind::Collapsed {
                                body.into_any_element()
                            } else {
                                let (id, cache, weak_msg, summary) =
                                    (row.id.to_string(), messages.clone(), weak.clone(), row.summary.clone());
                                Anchor::new(body)
                                    .card(format!("msg:{id}"), move |_, cx| {
                                        message_card(&id, &summary, &cache, &weak_msg, cx)
                                    })
                                    .delay(MESSAGE_TIP_DELAY)
                                    .placement(Placement::Pointer)
                                    .into_any_element()
                            }
                        }
                    };
                    let node_tip = (row.kind == NodeKind::Commit && !row.email.is_empty()).then(|| {
                        let x = cols.labels
                            + node_x(row.lane, cols.graph, cols.clipped).unwrap_or_else(|| packed_x(cols.graph))
                            - crate::metrics::node_r();
                        tip(
                            format!("{} <{}>", row.author, row.email),
                            div()
                                .id(("node", ix))
                                .absolute()
                                .left(px(x))
                                .top(px((crate::metrics::row_h() - 2. * crate::metrics::node_r()) / 2.))
                                .size(px(2. * crate::metrics::node_r())),
                        )
                    });
                    let outlined = menu::is_target(&format!("row:{ix}"), cx);
                    let off = |c: Col| hidden.contains(&c);
                    let menu_weak = weak.clone();
                    let pending_refs: Vec<&str> = pending.keys().map(String::as_str).collect();
                    let rebasing = rebasing_branch.as_deref().filter(|_| head_sha.as_deref() == Some(row.id.as_ref()));
                    let editor = view
                        .tabs
                        .get(view.active)
                        .and_then(|t| t.row_editor.as_ref())
                        .filter(|e| e.row_id == row.id.as_ref())
                        .map(|e| crate::inline::editor_element(e, cols.labels, window, cx));
                    let labels = (!off(Col::Labels)).then(|| {
                        chips_cell(
                            row,
                            ix,
                            cols.labels,
                            is_selected,
                            &group,
                            &pending_refs,
                            rebasing,
                            member,
                            editor,
                            &weak,
                            cx,
                        )
                    });
                    let element = div()
                        .id(ix)
                        .role(Role::Row)
                        .aria_label(row.summary.clone())
                        .group(group.clone())
                        .relative()
                        .flex()
                        .h(px(crate::metrics::row_h()))
                        // A press selects: `.graph-row`'s pointer.
                        .cursor_pointer()
                        .on_hover(cx.listener(move |this, entered: &bool, _, cx| this.hover_row(ix, *entered, cx)))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                                if e.click_count == 2 {
                                    this.double_click_row(ix, cx);
                                } else {
                                    this.select_row(ix, e.modifiers.into(), cx);
                                    this.open_reveal(ix, true, cx);
                                }
                            }),
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                                let rows = this.row_menu(ix, &menu_weak);
                                if !rows.is_empty() {
                                    menu::open_context_for(format!("row:{ix}"), rows, e.position, window, cx);
                                }
                            }),
                        )
                        .child(
                            canvas(
                                |_, _, _| {},
                                move |bounds, _, window, cx| {
                                    paint_row(bounds, &painter.rows[ix], ix, geometry, picture.clone(), window, cx)
                                },
                            )
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full(),
                        )
                        .children(labels)
                        .child(div().flex_none().w(px(cols.graph)))
                        .child(message)
                        .when(!off(Col::Author), |d| {
                            if is_collapsed(Col::Author, cols.author)
                                && matches!(row.kind, NodeKind::Commit | NodeKind::Merge)
                            {
                                d.child(
                                    cell(cols.author, theme::text_disabled(), SharedString::default())
                                        .justify_center()
                                        .child(tip(
                                            row.author.clone(),
                                            crate::details::avatar(&row.author, &row.email, 16.),
                                        )),
                                )
                            } else {
                                let text: SharedString = match &row.collapsed {
                                    Some(c) => {
                                        if c.authors == 1 {
                                            "1 author".into()
                                        } else {
                                            format!("{} authors", c.authors).into()
                                        }
                                    }
                                    None => row.author.clone(),
                                };
                                d.child(cell(cols.author, theme::text_disabled(), text))
                            }
                        })
                        .when(!off(Col::Date), |d| {
                            let text: SharedString = if crate::metrics::relative_dates() && row.time > 0 {
                                crate::model::date_cell(row.time).into()
                            } else if row.time > 0 {
                                crate::model::format_date(row.time).into()
                            } else {
                                row.date.clone()
                            };
                            let c = cell(cols.date, theme::text_disabled(), text);
                            if crate::metrics::relative_dates() && row.time > 0 {
                                d.child(crate::ui::tooltip::tip(crate::model::format_date(row.time), c))
                            } else {
                                d.child(c)
                            }
                        })
                        .when(!off(Col::Sha), |d| {
                            let color = if filter {
                                theme::text_row_dimmed()
                            } else if branch {
                                theme::text_row_dimmed_branch()
                            } else if is_selected {
                                theme::text_selected()
                            } else {
                                theme::text_disabled()
                            };
                            d.child(sha_cell(cols.sha, row, eased(3, color), is_selected, group.clone(), cx))
                        })
                        // The space past the last column takes the row's hover and selection too.
                        .child(
                            div()
                                .flex_1()
                                .h(px(crate::metrics::row_h()))
                                .when(is_selected, |d| d.bg(theme::selected_row()))
                                .when(!is_selected, |d| d.group_hover(group.clone(), |d| d.bg(theme::hover_row()))),
                        )
                        .children(node_tip)
                        .when(outlined, |d| {
                            d.child(
                                div().absolute().top_0().left_0().size_full().border_1().border_color(theme::blue()),
                            )
                        })
                        .into_any_element();
                    if running.get() {
                        window.request_animation_frame();
                    }
                    element
                })
                .collect()
        }),
    )
    .track_scroll(&tab.list)
    // A sideways wheel or swipe never scrolls the rows: GPUI turns it into a vertical one on a list that only scrolls down.
    .one_axis()
    .flex_1()
    .min_w_0();
    // Columns wider than the pane scroll sideways, the header with them and a scrollbar along the bottom, as `.graph-scroll`.
    let total = [Col::Labels, Col::Graph, Col::Message, Col::Author, Col::Date, Col::Sha]
        .into_iter()
        .filter(|c| *c == Col::Graph || *c == Col::Message || !tab.hidden_columns.contains(c))
        .map(|c| match c {
            Col::Labels => cols.labels,
            Col::Graph => cols.graph,
            Col::Message => cols.message,
            Col::Author => cols.author,
            Col::Date => cols.date,
            Col::Sha => cols.sha,
        })
        .sum::<f32>();
    let wide = total > available + 0.5;
    let base_handle = tab.list.0.borrow().base_handle.clone();
    let list =
        if wide { list.with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained) } else { list };
    let across = if wide { base_handle.offset().x.as_f32().max(available - total) } else { 0. };
    let find = tab.find.open.then(|| crate::find::find_box(&tab.find, window, cx));
    let thumb = crate::ui::anchor("graph-scrollbar", scrollbar(tab, cx));
    let reveal =
        tab.reveal.as_ref().map(|r| crate::presets::reveal_panel(tab, r, cols, list_h, tab.revealed.as_deref(), cx));
    div()
        .relative()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .bg(theme::app_bg())
        .children(find)
        .child(
            div()
                .flex()
                .flex_none()
                .pr(px(gutter))
                .overflow_hidden()
                .child(header.ml(px(across)).when(wide, |d| d.flex_none().w(px(total)))),
        )
        .child(
            div().relative().flex().flex_1().min_h_0().child(list).when(scrolls, |d| d.child(thumb)).children(reveal),
        )
        .when(wide, |d| {
            d.child(
                div()
                    .flex_none()
                    .h(px(crate::ui::scrollbar::LANE))
                    .pr(px(gutter))
                    .child(crate::ui::scrollbar::horizontal("graph-across", &base_handle)),
            )
        })
        .into_any_element()
}

/// The Message cell: the summary, and after it what's dimmed (a stash's branch, a fold's and a hidden branch's marks, a body's
/// first line), cut off first. `all_dim`: a ⋮ row's text.
#[allow(clippy::too_many_arguments)]
fn message_cell(
    width: f32,
    selected: bool,
    filter: bool,
    branch: bool,
    summary: SharedString,
    marks: Vec<AnyElement>,
    body: Option<SharedString>,
    dim: Hsla,
    all_dim: bool,
    group: SharedString,
    eased: &dyn Fn(u64, Hsla) -> Hsla,
) -> Div {
    let color = if all_dim {
        dim
    } else if filter {
        theme::text_row_dimmed()
    } else if branch {
        theme::text_row_dimmed_branch()
    } else if selected {
        theme::text_selected()
    } else {
        theme::text_normal()
    };
    let (color, dim) = (eased(1, color), eased(2, dim));
    div()
        .h(px(crate::metrics::row_h()))
        .flex()
        .flex_none()
        .w(px(width))
        .items_center()
        .px(px(crate::metrics::cell_pad()))
        .min_w_0()
        .overflow_hidden()
        .text_color(color)
        .when(selected, |d| d.bg(theme::selected_row()))
        .when(!selected, |d| d.group_hover(group, |d| d.bg(theme::hover_row())))
        .child(div().flex_none().max_w_full().truncate().child(summary))
        .children(marks)
        .children(body.map(|t| div().flex_1().min_w_0().ml(px(10.)).truncate().text_color(dim).child(t)))
}

/// The SHA cell: the hash, which copies itself; a press on it doesn't select the row.
fn sha_cell(
    width: f32,
    row: &RowView,
    color: Hsla,
    selected: bool,
    group: SharedString,
    cx: &mut Context<GitVolt>,
) -> Div {
    let id = row.id.to_string();
    let base = div()
        .font_family("JetBrains Mono")
        .h(px(crate::metrics::row_h()))
        .flex()
        .flex_none()
        .w(px(width))
        .items_center()
        .px(px(SHA_PAD))
        .min_w_0()
        .overflow_hidden()
        .when(selected, |d| d.bg(theme::selected_row()))
        .when(!selected, |d| d.group_hover(group, |d| d.bg(theme::hover_row())));
    if row.sha.is_empty() {
        return base;
    }
    let button = div()
        .id(SharedString::from(format!("sha-{id}")))
        .cursor_pointer()
        .text_color(color)
        .hover(|d| d.text_color(theme::text_selected()).underline())
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |this, _, _, cx| this.copy_text(id.clone(), cx)))
        .child(row.sha.clone());
    base.child(tip("Copy full SHA", button))
}

/// The row after the last of a truncated graph: loads the next step.
fn load_older_row(repo: u32, loaded: u32, loading: bool, cx: &mut Context<GitVolt>) -> AnyElement {
    let hint =
        if loading { "Loading…".to_string() } else { format!("{} more", with_commas(crate::app::GRAPH_LIMIT)) };
    div()
        .id("load-older")
        .flex()
        .h(px(crate::metrics::row_h()))
        .items_center()
        .gap(px(12.))
        .px(px(12.))
        .whitespace_nowrap()
        .text_color(theme::text_secondary())
        .child(
            div()
                .id("load-older-btn")
                .flex()
                .gap(px(8.))
                .px(px(8.))
                .py(px(1.))
                .rounded(px(4.))
                .text_color(if loading { theme::text_disabled() } else { theme::text_selected() })
                .when(!loading, |d| {
                    d.cursor_pointer().hover(|d| d.bg(theme::hover_row())).on_click(cx.listener(
                        move |this, _, _, cx| {
                            let limit =
                                this.tabs.iter().find(|t| t.id == repo).map_or(crate::app::GRAPH_LIMIT, |t| t.limit)
                                    + crate::app::GRAPH_LIMIT;
                            this.load_deep(repo, limit, None, cx);
                        },
                    ))
                })
                .child("Load older commits")
                .child(div().text_color(theme::text_secondary()).child(hint)),
        )
        .child(format!("{} commits loaded", with_commas(loaded)))
        .into_any_element()
}

/// The whole message, once it's read; the summary meanwhile.
fn message_card(
    id: &str,
    summary: &SharedString,
    cache: &MessageCache,
    this: &WeakEntity<GitVolt>,
    cx: &mut App,
) -> AnyElement {
    let known = cache.borrow().get(id).cloned();
    let text = match known {
        Some(Some(t)) => t,
        Some(None) => summary.clone(),
        None => {
            cache.borrow_mut().insert(id.to_string(), None);
            let (this, id) = (this.clone(), id.to_string());
            cx.defer(move |cx| {
                this.update(cx, |v, cx| v.read_message(id, cx)).ok();
            });
            summary.clone()
        }
    };
    // `.hover-tooltip.msg-tooltip`: as wide as the message, up to 600 by 400; the summary semibold, the body under it.
    let (summary, body) = match text.split_once("\n\n") {
        Some((s, b)) => (SharedString::from(s.to_string()), Some(SharedString::from(b.to_string()))),
        None => (text, None),
    };
    div()
        .flex_none()
        .max_w(px(600.))
        .max_h(px(400.))
        .overflow_hidden()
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
        .child(div().font_weight(FontWeight::SEMIBOLD).child(summary))
        .children(body.map(|b| div().mt(px(8.)).text_color(theme::text_normal()).child(b)))
        .into_any_element()
}

/// The graph's scrollbar: its thumb follows the list; a press or a drag jumps the list there.
fn scrollbar(tab: &Tab, cx: &mut Context<GitVolt>) -> impl IntoElement + use<> {
    let handle = tab.list.0.borrow().base_handle.clone();
    let press_handle = handle.clone();
    let track_bounds = Rc::new(std::cell::Cell::new(Bounds::<Pixels>::default()));
    let (for_paint, on_down) = (track_bounds.clone(), track_bounds);
    let view = cx.weak_entity();
    div()
        .id("graph-scrollbar")
        .relative()
        .flex_none()
        .w(px(SCROLLBAR_W))
        .h_full()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                let b = on_down.get();
                let y = (e.position.y - b.origin.y).as_f32();
                // On the thumb the press holds the point it's on; elsewhere the thumb's middle comes to the pointer.
                let thumb = crate::ui::scrollbar::thumb(
                    b.size.height.as_f32(),
                    b.size.height.as_f32(),
                    press_handle.max_offset().y.as_f32(),
                    (-press_handle.offset().y).as_f32(),
                );
                let grab = thumb
                    .and_then(|(len, at)| (y >= at && y < at + len).then_some(y - at))
                    .unwrap_or_else(|| thumb.map_or(0., |t| t.0 / 2.));
                this.dragging_scrollbar = true;
                this.scrollbar_grab = grab;
                this.scroll_to_pointer(e.position.y, b.origin.y, b.size.height, cx);
            }),
        )
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    for_paint.set(bounds);
                    let up = view.clone();
                    let moved = view.clone();
                    // Held, the pointer counts wherever it goes, until it's let go.
                    window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                        if phase != DispatchPhase::Capture {
                            return;
                        }
                        let _ = moved.update(cx, |this, cx| {
                            if !this.dragging_scrollbar {
                                return;
                            }
                            if e.pressed_button == Some(MouseButton::Left) {
                                this.scroll_to_pointer(e.position.y, bounds.origin.y, bounds.size.height, cx);
                            } else {
                                this.dragging_scrollbar = false;
                            }
                            cx.stop_propagation();
                        });
                    });
                    window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
                        if phase == DispatchPhase::Capture && e.button == MouseButton::Left {
                            let _ = up.update(cx, |this, _| this.dragging_scrollbar = false);
                        }
                    });
                    let max = handle.max_offset().y;
                    if max <= px(0.) {
                        return;
                    }
                    let Some((thumb, top)) = crate::ui::scrollbar::thumb(
                        bounds.size.height.as_f32(),
                        bounds.size.height.as_f32(),
                        max.as_f32(),
                        (-handle.offset().y).as_f32(),
                    ) else {
                        return;
                    };
                    let b = Bounds::new(
                        point(bounds.origin.x + px(2.), bounds.origin.y + px(top)),
                        size(px(6.), px(thumb)),
                    );
                    window.paint_quad(quad(
                        b,
                        px(3.),
                        theme::control_hover_bg(),
                        px(0.),
                        transparent_black(),
                        BorderStyle::default(),
                    ));
                },
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::with_rows;
    use std::prelude::v1::test;

    const HEADER_Y: f32 = 30. + 34. + 44. + 8.;

    #[test]
    fn as_many_chips_fit_as_there_is_room_for_with_the_badge() {
        let more = |_: usize| 30.;
        assert_eq!(fit_count(&[50.], 10., more), 1);
        assert_eq!(fit_count(&[50., 50., 50.], 200., more), 3);
        assert_eq!(fit_count(&[50., 50., 50.], 145., more), 2);
        assert_eq!(fit_count(&[50., 50., 50.], 100., more), 1);
    }

    #[test]
    fn thousands_get_their_commas() {
        assert_eq!(with_commas(2000), "2,000");
        assert_eq!(with_commas(999), "999");
        assert_eq!(with_commas(1234567), "1,234,567");
    }

    #[gpui::test]
    fn a_right_click_on_the_header_hides_a_column(cx: &mut TestAppContext) {
        let (window, mut cx, _runtime) = with_rows(cx, 3);
        cx.run_until_parked();
        let at = point(px(1100.), px(HEADER_Y));
        cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
        let rows = cx.update(|_, cx| menu::shown(cx));
        assert_eq!(
            rows[0].iter().map(|r| r.trim_start_matches('*')).collect::<Vec<_>>(),
            ["Hide Branch / Tag", "Hide Author", "Hide Commit date / time", "Hide SHA"]
        );
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        window.read_with(&cx, |v, _| assert!(v.tabs[0].hidden_columns.contains(&Col::Labels))).unwrap();
    }

    #[gpui::test]
    fn dragging_a_columns_edge_resizes_it(cx: &mut TestAppContext) {
        let (window, mut cx, _runtime) = with_rows(cx, 3);
        cx.run_until_parked();
        // The labels column's right edge: the sidebar and 200 px in.
        let x0 = crate::sidebar::DEFAULT_SIDEBAR_W + 200.;
        cx.simulate_mouse_move(point(px(x0), px(HEADER_Y)), None, Modifiers::none());
        cx.simulate_mouse_down(point(px(x0), px(HEADER_Y)), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(point(px(x0 + 40.), px(HEADER_Y)), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(point(px(x0 + 40.), px(HEADER_Y)), MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        window.read_with(&cx, |v, _| assert_eq!(v.tabs[0].column_prefs.labels, 240.)).unwrap();
    }

    #[gpui::test]
    fn a_right_click_on_a_row_opens_its_menu_without_selecting_it(cx: &mut TestAppContext) {
        let (window, mut cx, _runtime) = with_rows(cx, 5);
        window
            .update(&mut cx, |v, _, _| {
                let g = Rc::get_mut(v.tabs[0].graph.as_mut().unwrap()).unwrap();
                g.rows.iter_mut().for_each(|r| r.kind = NodeKind::Commit);
            })
            .unwrap();
        cx.run_until_parked();
        let at = point(px(1100.), px(30. + 34. + 44. + 25. + crate::metrics::row_h() * 1.5));
        cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
        assert!(cx.update(|_, cx| menu::is_open(cx) && menu::is_target("row:1", cx)));
        window.read_with(&cx, |v, _| assert_eq!(v.tabs[0].selected, None)).unwrap();
    }
}
