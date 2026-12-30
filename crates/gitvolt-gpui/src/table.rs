//! The graph table (`ui/src/graph/GraphView.tsx`, `columns.ts`, `RefLabels.tsx`, `rowDim.ts`): the
//! header with its resizers and its right-click menu, the rows with their chips, the WIP row and the
//! Load older commits row.

use crate::app::{GitVolt, Tab, icon};
use crate::graph::{RowGeometry, paint_row};
use crate::model::*;
use crate::theme;
use crate::ui::menu;
use crate::ui::scrollbar::OneAxis;
use crate::ui::tooltip::tip;
use gitvolt_graph::NodeKind;
use gpui::prelude::*;
use gpui::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

mod actions;
mod cells;
mod chips;
mod float;
mod preview;
mod reorder;

use chips::{DragState, chip_float, chips_cell, chips_end, dim_chip_width};
pub(crate) use chips::{detached_worktree, tag_tip};
pub(crate) use float::ChipHover;
pub(crate) use preview::preview_graph;
pub(crate) use reorder::{HeadDrag, OrderDrag, order_control};
// The graph's tests lay out the preview's history.
pub(crate) use cells::{PipelineCells, author_cell, pipeline_cell, sha_button, time_cell, with_message_card};
use cells::{head_cell, load_older_row, message_cell, sha_cell, wip_cell};
#[cfg(test)]
pub(crate) use preview::preview_rows;

pub(crate) const HEADER_H: f32 = 25.;
const SCROLLBAR_W: f32 = 10.;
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
/// The checked-out branch's check: `.ref-head-check`, 0.76 of the chip's height, in whole pixels.
fn head_check() -> f32 {
    (crate::metrics::chip_h() * 0.76).round()
}
const WIP_DRAFT_H: f32 = 22.;

/// A column's edge being dragged.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ColumnDrag {
    pub(crate) col: Col,
    x: f32,
    pub(crate) start: Columns,
    pub(crate) prefs: ColumnPrefs,
    available: f32,
    graph_max: f32,
}

/// Commit messages for the row's tooltip, by id: read, or on its way since then.
pub(crate) type MessageCache = Rc<RefCell<HashMap<String, Result<SharedString, std::time::Instant>>>>;

/// A number with thousands separators.
fn with_commas(n: u32) -> String {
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

/// What a header cell needs of the table.
#[derive(Clone)]
struct HeadContext {
    cols: Columns,
    available: f32,
    graph_max: f32,
    /// The column whose edge is being dragged.
    dragging: Option<Col>,
}

/// The pinned trunk's button, in the Graph column's header: its icon alone when it's `compact`.
fn pin_button(this: &GitVolt, compact: bool, cx: &mut Context<GitVolt>) -> Option<impl IntoElement + use<>> {
    let tab = this.tabs.get(this.active)?;
    let graph = tab.graph.as_ref()?;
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
    Some(tip(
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
    ))
}

/// A column's header.
fn column_head(this: &GitVolt, col: Col, head: &HeadContext, cx: &mut Context<GitVolt>) -> AnyElement {
    let w = head.cols.width(col);
    let mut cell = |title, name, glyph| head_cell(col, w, title, name, glyph, head, cx);
    match col {
        Col::Labels => cell("BRANCH / TAG", "Branch / Tag", "tag"),
        Col::Graph => cell("GRAPH", "Graph", "git-graph").children(pin_button(this, w < PIN_FULL_MIN, cx)),
        Col::Pipeline => return cells::pipeline_head().into_any_element(),
        Col::Message => cell("COMMIT MESSAGE", "Commit message", "message-square"),
        Col::Author => cell("AUTHOR", "Author", "user"),
        Col::Date => {
            let (name, title) = crate::model::date_column_name();
            cell(title, name, "clock")
        }
        Col::Sha => cell("SHA", "SHA", "hash"),
    }
    .into_any_element()
}

pub(crate) fn graph_table(this: &GitVolt, width: f32, window: &Window, cx: &mut Context<GitVolt>) -> AnyElement {
    let Some(tab) = this.tabs.get(this.active) else {
        return div()
            .flex()
            .flex_1()
            .items_center()
            .justify_center()
            .text_color(theme::text_disabled())
            .child(format!("Open a repository ({})", crate::commands::display_chord("Mod+O")))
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
    // An unborn HEAD with nothing in the working tree either: no row to draw.
    if graph.rows.is_empty() && graph.head_sha.is_none() {
        return div()
            .flex()
            .flex_1()
            .items_center()
            .justify_center()
            .text_color(theme::text_secondary())
            .child("No commits yet")
            .into_any_element();
    }
    // The scrollbar takes its room only when there's something to scroll.
    let list_h = window.viewport_size().height.as_f32() - 30. - 34. - 44. - 22. - HEADER_H;
    let scrolls = (graph.rows.len() + usize::from(graph.truncated)) as f32 * crate::metrics::row_h() > list_h;
    let gutter = if scrolls { SCROLLBAR_W } else { 0. };
    let available = width - gutter;
    let hidden = crate::forge::pipelines::hidden_columns(tab, &this.profile, &this.settings);
    let cols = allocate_columns(&tab.column_prefs, available, &hidden, graph.max_lanes, graph.sha256())
        .in_order(this.column_order);
    let head = HeadContext {
        cols,
        available,
        graph_max: crate::model::auto_graph_width(graph.max_lanes),
        dragging: this.column_drag.as_ref().map(|d| d.col),
    };
    let shown = |c: Col| !hidden.contains(&c);
    let weak = cx.weak_entity();
    let mut header = div()
        .id("graph-header")
        .flex()
        .flex_1()
        .h_full()
        .items_center()
        .font_features(crate::glyphs::spacing(0.04))
        .text_size(px(10.))
        .text_color(theme::text_secondary())
        .on_mouse_down(MouseButton::Left, {
            let head = head.clone();
            cx.listener(move |this, e: &MouseDownEvent, _, cx| this.start_head_drag(&head, e.position, cx))
        })
        .on_mouse_down(MouseButton::Right, {
            let weak = weak.clone();
            cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                let rows = this.column_rows(&weak, &cols, reorder::column_under(&cols, e.position, cx));
                menu::open_context(rows, e.position, window, cx);
            })
        });
    header = match this.head_drag.as_ref().and_then(|d| d.columns(this, window, cx)) {
        Some(moving) => header.children(moving),
        None => {
            let columns = cols.order.columns().into_iter().filter(|c| shown(*c));
            header.children(columns.map(|c| column_head(this, c, &head, cx)).collect::<Vec<_>>())
        }
    };
    let selected = tab.selected;
    let picked = tab.picked();
    let hover_chip = tab.hover_chip.clone();
    let held_row = tab.chip_hover.float.as_ref().map(|f| f.row);
    let rows = graph.clone();
    let keep = tab.find.keep.clone();
    let branch_keep = tab.branch_keep.clone();
    let row_cols = cols;
    // From the Branch / Tag column to the table's end: an inline editor wider than its column stays in it.
    let editor_room = cols.end().max(available) - cols.x(Col::Labels);
    let drafts = tab.row_drafts.clone();
    let pending = tab.pending.clone();
    let head_sha = tab.graph.as_ref().and_then(|g| g.head_sha.clone());
    let rebasing_branch = tab.graph.as_ref().and_then(|g| match g.in_progress.get(&tab.worktree) {
        Some(gitvolt_graph::InProgress::Rebase { head_name, .. }) => {
            Some(head_name.trim_start_matches("refs/heads/").to_string())
        }
        _ => None,
    });
    let drag = this
        .branch_drag
        .as_ref()
        .filter(|d| d.active)
        .map(|d| DragState { from: d.chip.name.clone(), over: d.over.clone() });
    let float = chip_float(tab, rebasing_branch.as_deref(), &pending, drag.as_ref(), &cx.weak_entity(), cx);
    let (repo, loaded, loading) = (tab.id, graph.rows.len() as u32, tab.loading);
    let older_focus = tab.older_focus && tab.keys == crate::app::KeyArea::Graph;
    let batch = crate::app::commit_limit(&this.settings);
    let older = graph.truncated;
    let messages = this.messages.clone();
    let pipelines = PipelineCells::of(tab);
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
                        return load_older_row(repo, loaded, batch, loading, older_focus, cx);
                    }
                    let row = &graph.rows[ix];
                    let is_selected = selected == Some(ix) || picked.contains(&ix);
                    let held = held_row == Some(ix);
                    let member = graph
                        .membership
                        .get(ix)
                        .cloned()
                        .flatten()
                        .filter(|_| is_selected || hover_chip.as_ref() == Some(&row.id));
                    let filter = keep.as_ref().is_some_and(|k| !k.contains(&ix));
                    let branch = branch_keep.as_ref().is_some_and(|k| !k.contains(&ix));
                    let rebasing = rebasing_branch.as_deref().filter(|_| head_sha.as_deref() == Some(row.id.as_ref()));
                    let chips_stop = chips_end(row, cols.labels, rebasing, cx);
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
                        chips_end: cols.x(Col::Labels) + chips_stop,
                        graph_x: cols.x(Col::Graph),
                        graph_w: cols.graph,
                        clipped: cols.clipped,
                        selected: is_selected,
                        head: graph.head_row == Some(ix),
                    };
                    let painter = graph.clone();
                    let picture = if row.kind == NodeKind::Commit {
                        crate::avatars::image_for_row(&row.email, &row.author, crate::graph::avatar_px())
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
                    let mut message = Some(match row.wip.as_ref() {
                        Some(w) => {
                            let draft = row.worktree.as_ref().and_then(|p| drafts.get(p));
                            let focused = draft.is_some_and(|d| d.read(cx).is_focused(window));
                            // Over the Author and Date cells right after it: a WIP row has neither (`GraphRow.tsx`).
                            wip_cell(draft, w, cols.wip_width(), focused, cx)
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
                                                        if crate::ui::modal::is_open("ghost-pop", cx) {
                                                            return crate::ui::modal::close("ghost-pop", window, cx);
                                                        }
                                                        let at = Bounds::new(e.position, size(px(8.), px(8.)));
                                                        let opener = format!("ghosts:{ix}").into();
                                                        this.open_ghosts(ghosts.clone(), at, opener, false, window, cx);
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
                                with_message_card(body, &row.id, &messages, &weak)
                            }
                        }
                    });
                    let node_tip = node_tip(row, ix, *cols);
                    let menu_key = crate::menus::row_target(&row.id);
                    let outlined = menu::is_target(&menu_key, cx);
                    let off = |c: Col| hidden.contains(&c);
                    let menu_weak = weak.clone();
                    let editor = view
                        .tabs
                        .get(view.active)
                        .and_then(|t| t.name_box.as_ref())
                        .filter(|b| matches!(&b.place, crate::inline::Place::Row(id) if id.as_str() == row.id.as_ref()))
                        .map(|b| crate::inline::row_element(b, cols.labels, editor_room, window, cx));
                    let mut labels = (!off(Col::Labels)).then(|| {
                        chips_cell(
                            row,
                            ix,
                            cols.labels,
                            is_selected,
                            held,
                            &group,
                            &pending,
                            rebasing,
                            member,
                            editor,
                            drag.as_ref(),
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
                        // Its chip's float covers it and takes the pointer: the row keeps its hover's ground under it, as
                        // the web's float is a child of the row (the Message cell on; the chips light from `held`).
                        .when(held && !is_selected, |d| {
                            let ground = || div().absolute().top_0().bottom_0().bg(theme::hover_row());
                            let before = cols.x(Col::Labels);
                            d.when(before > 0., |d| d.child(ground().left_0().w(px(before))))
                                .child(ground().left(px(cols.x(Col::Graph) + cols.graph)).right_0())
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                                if this.row_press(crate::selection::Spot::Row(ix), e, cx) {
                                    this.open_reveal(ix, true, cx);
                                }
                            }),
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                                let rows = this.row_menu(ix, &menu_weak);
                                if !rows.is_empty() {
                                    menu::open_context_for(menu_key.clone(), rows, e.position, window, cx);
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
                        .children(cols.order.columns().into_iter().filter(|c| !off(*c)).filter_map(|c| {
                            Some(match c {
                                Col::Labels => labels.take()?.into_any_element(),
                                Col::Graph => div().flex_none().w(px(cols.graph)).into_any_element(),
                                Col::Pipeline => {
                                    let found = pipelines.at(ix, &row.id);
                                    let faint = if filter {
                                        0.35
                                    } else if branch {
                                        0.6
                                    } else {
                                        1.
                                    };
                                    pipeline_cell(&row.id, found, faint, is_selected, Some(group.clone()), &weak)
                                        .into_any_element()
                                }
                                Col::Message => message.take()?,
                                Col::Author | Col::Date if row.wip.is_some() => {
                                    if cols.under_wip(c) {
                                        return None;
                                    }
                                    let ink = theme::text_disabled();
                                    cell(cols.width(c), ink, SharedString::default()).into_any_element()
                                }
                                Col::Author => author_cell(row, cols.author, cell),
                                Col::Date => time_cell(row, cols.date, cell),
                                Col::Sha => {
                                    let color = if filter {
                                        theme::text_row_dimmed()
                                    } else if branch {
                                        theme::text_row_dimmed_branch()
                                    } else if is_selected {
                                        theme::text_selected()
                                    } else {
                                        theme::text_disabled()
                                    };
                                    sha_cell(cols.sha, row, eased(3, color), is_selected, group.clone())
                                        .into_any_element()
                                }
                            })
                        }))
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
    // After the list's own handler has moved it: the row now under the pointer takes the hover in this frame, and a chip's
    // float, moved off its chip, goes.
    .on_scroll(cx.listener(|this, e: &ScrollEvent, _, cx| {
        this.scroll_chip_float(cx);
        this.wheel_hover(e.position, cx);
    }))
    // A sideways wheel or swipe never scrolls the rows: GPUI turns it into a vertical one on a list that only scrolls down.
    .one_axis()
    .flex_1()
    .min_w_0();
    // Columns wider than the pane scroll sideways, the header with them and a scrollbar along the bottom, as `.graph-scroll`.
    let total = cols.end();
    let wide = total > available + 0.5;
    let base_handle = tab.list.0.borrow().base_handle.clone();
    let list =
        if wide { list.with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained) } else { list };
    let across = if wide { base_handle.offset().x.as_f32().max(available - total) } else { 0. };
    let find = tab.find.open.then(|| crate::find::find_box(&tab.find, window, cx));
    let thumb = crate::ui::anchor("graph-scrollbar", scrollbar(tab, this.dragging_scrollbar, cx));
    // After the list: laid out, it has applied a scroll asked for in this frame.
    let weak = cx.weak_entity();
    let watch = canvas(
        |_, _, _| {},
        move |_, _, _, cx| {
            weak.update(cx, |v, cx| v.pipelines_watch(cx)).ok();
        },
    )
    .absolute()
    .size_0();
    let reveal =
        tab.reveal.as_ref().map(|r| crate::presets::reveal_panel(tab, r, cols, list_h, tab.selected_ids(), cx));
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
            // `.graph-header`: its background and line go on over the scrollbar's gutter, the columns stop before it.
            div()
                .flex()
                .flex_none()
                .h(px(HEADER_H))
                .pr(px(gutter))
                .overflow_hidden()
                .bg(theme::panel_bg())
                .border_b_1()
                .border_color(theme::section_border())
                .child(crate::ui::anchor(
                    reorder::HEADER,
                    header.relative().ml(px(across)).when(wide, |d| d.flex_none().w(px(total))),
                )),
        )
        .child(
            div()
                .relative()
                .flex()
                .flex_1()
                .min_h_0()
                .child(list)
                .child(watch)
                .children(float)
                .when(scrolls, |d| d.child(thumb))
                .children(reveal),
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

/// Row `ix`'s commit node, its author in a tooltip: a graph row's, or a reveal
/// panel's. A packed merge is drawn as a commit, so it has the commit's tooltip (`draw.ts`'s `nodeAt`).
pub(crate) fn node_tip(row: &RowView, ix: usize, cols: Columns) -> Option<AnyElement> {
    let lane_x = node_x(row.lane, cols.graph, cols.clipped);
    let drawn_as_commit = row.kind == NodeKind::Commit || (row.kind == NodeKind::Merge && lane_x.is_none());
    (drawn_as_commit && !row.email.is_empty()).then(|| {
        let x = cols.x(Col::Graph) + lane_x.unwrap_or_else(|| packed_x(cols.graph)) - crate::metrics::node_r();
        tip(
            format!("{} <{}>", row.author, row.email),
            div()
                .id(("node", ix))
                .absolute()
                .left(px(x))
                .top(px((crate::metrics::row_h() - 2. * crate::metrics::node_r()) / 2.))
                .size(px(2. * crate::metrics::node_r())),
        )
        .into_any_element()
    })
}

/// The graph's scrollbar: its thumb follows the list; a press or a drag jumps the list there.
fn scrollbar(tab: &Tab, held: bool, cx: &mut Context<GitVolt>) -> impl IntoElement + use<> {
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
                                cx.notify();
                            }
                            cx.stop_propagation();
                        });
                    });
                    window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
                        if phase == DispatchPhase::Capture && e.button == MouseButton::Left {
                            let _ = up.update(cx, |this, cx| {
                                if std::mem::take(&mut this.dragging_scrollbar) {
                                    cx.notify();
                                }
                            });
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
                    let colour = crate::ui::scrollbar::thumb_colour(crate::ui::scrollbar::pointer_on(b, window), held);
                    window.paint_quad(quad(b, px(3.), colour, px(0.), transparent_black(), BorderStyle::default()));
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
    use super::chips::fit_count;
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

    /// The rebased branch's chip, first at HEAD's row while its worktree rebases, then the detached HEAD's check and
    /// tree; a long local branch with its remote, a tag in its `+N`. In any column width, at any scale, the first chip
    /// gives up its name's room and nothing after it is cut off at the column's edge.
    #[gpui::test]
    fn the_first_chip_ellipsizes_and_the_ones_after_it_stay_whole_in_a_narrow_column(cx: &mut TestAppContext) {
        use crate::visual::{Rect, visible_box};
        const LONG: &str = "feature/an-extremely-long-branch-name-that-never-fits";
        let (window, mut cx, _runtime) = with_rows(cx, 4);
        window
            .update(&mut cx, |v, _, cx| {
                let wt = v.tabs[0].worktree.clone();
                let g = Rc::get_mut(v.tabs[0].graph.as_mut().unwrap()).unwrap();
                g.rows.iter_mut().for_each(|r| r.kind = NodeKind::Commit);
                g.head_sha = Some(g.rows[1].id.to_string());
                g.rows[1].chips = vec![Chip {
                    name: "ferry".into(),
                    head: true,
                    checked_out: Some("/work/ferry".into()),
                    ..Default::default()
                }];
                g.rows[2].chips = vec![
                    Chip {
                        name: LONG.into(),
                        local: true,
                        remotes: vec![("origin".into(), format!("refs/remotes/origin/{LONG}"))],
                        ..Default::default()
                    },
                    Chip { name: "v1.0.0".into(), tag: true, ..Default::default() },
                ];
                g.in_progress.insert(
                    wt,
                    gitvolt_graph::InProgress::Rebase {
                        onto: "abcdef1".into(),
                        head_name: format!("refs/heads/{LONG}"),
                        step: 1,
                        total: 3,
                        stopped_at: None,
                        edit_stop: None,
                        edit_base: None,
                        edit_added: Vec::new(),
                        edit_changed: false,
                        edit_conflict: false,
                        message_failed: None,
                        gitvolt: true,
                        conflicted: 0,
                        message: String::new(),
                    },
                );
                cx.notify();
            })
            .unwrap();
        let at = |cx: &mut VisualTestContext, key: &str| cx.update(|_, cx| crate::ui::Ui::get(cx).anchor(key));
        let set_width = |cx: &mut VisualTestContext, w: f32| {
            window
                .update(cx, |v, _, cx| {
                    v.tabs[0].column_prefs.labels = w;
                    cx.notify();
                })
                .unwrap();
            cx.run_until_parked();
        };
        let head = "chip:1:ferry";
        set_width(&mut cx, 800.);
        let whole = at(&mut cx, head).expect("HEAD's chip").size.width;
        let full = at(&mut cx, "chip-rebasing:1").unwrap().size.width;
        for scale in [1.0, 1.25, 1.5] {
            cx.simulate_scale_factor_change(scale);
            for width in [80., 120., 200., 320.] {
                set_width(&mut cx, width);
                let rebasing = at(&mut cx, "chip-rebasing:1").unwrap();
                // The cell's right edge: the rebasing chip starts after its left padding.
                let edge = rebasing.left() - px(crate::metrics::cell_pad()) + px(width);
                let chip = at(&mut cx, head).unwrap();
                assert!(rebasing.size.width < full, "{width} px at {scale}x: the rebased branch's name ellipsizes");
                assert!(
                    (chip.size.width - whole).abs() < px(1.),
                    "{width} px at {scale}x: HEAD's chip keeps its width"
                );
                assert!(chip.left() >= rebasing.right(), "{width} px at {scale}x: after the rebasing chip");
                let lead = at(&mut cx, &format!("chip:2:{LONG}")).unwrap();
                let more = at(&mut cx, "chip-more:2").expect("the tag in +1");
                assert!(more.left() >= lead.right(), "{width} px at {scale}x: the +1 after the branch");
                // Its laptop and remote icons, its padding and their gaps: its name gives up its room, not them.
                assert!(lead.size.width >= px(CHIP_PAD + 2. * ICON + 2. * CHIP_GAP - 0.5), "{width} px at {scale}x");
                let quads = cx.update(|window, _| window.rendered_scene().quads.clone());
                for (what, b) in [("HEAD's chip", chip), ("the +1", more)] {
                    assert!(
                        b.right() <= edge + px(0.5),
                        "{width} px at {scale}x: {what} ends at {:?}, past {edge:?}",
                        b.right()
                    );
                    let r = Rect::device(b, scale);
                    let shown = visible_box(&quads, &r);
                    assert!(
                        shown.is_some_and(|v| r.inside(&v)),
                        "{width} px at {scale}x: {what} is cut off at {shown:?}, or its box isn't drawn"
                    );
                }
            }
        }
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
            [
                "Hide Branch / Tag",
                "Hide Author",
                "Hide Commit date / time",
                "Hide SHA",
                "-",
                "Move left",
                "Move right",
                "-",
                "Date shows commit time",
                "Date shows author time"
            ]
        );
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        window.read_with(&cx, |v, _| assert!(v.tabs[0].hidden_columns.contains(&Col::Labels))).unwrap();
    }

    #[gpui::test]
    fn the_header_menu_switches_the_date_column_to_author_time(cx: &mut TestAppContext) {
        let (window, mut cx, _runtime) = with_rows(cx, 3);
        window.update(&mut cx, |v, _, _| v.settings = serde_json::json!({ "dateColumnTime": "commit" })).unwrap();
        cx.run_until_parked();
        let at = point(px(1100.), px(HEADER_Y));
        cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
        // Down past the four columns and the two moves (the separators are skipped) to "Date shows author time".
        cx.simulate_keystrokes("down down down down down down down enter");
        cx.run_until_parked();
        window.read_with(&cx, |v, _| assert_eq!(v.settings["dateColumnTime"], "author")).unwrap();
        assert!(crate::metrics::date_column_author());
        assert_eq!(crate::model::date_column_name().0, "Author date / time");
        let row = RowView { time: 100, author_time: 50, ..crate::app::tests::row(0) };
        assert_eq!(row.column_time(), 50);
        cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
        let rows = cx.update(|_, cx| menu::shown(cx));
        assert!(rows[0].iter().any(|r| r.trim_start_matches('*') == "Hide Author date / time"));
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
    fn a_graph_dragged_to_its_lanes_width_fits_them_again(cx: &mut TestAppContext) {
        let (window, mut cx, _runtime) = with_rows(cx, 3);
        let end = |width: f32, cx: &mut VisualTestContext| {
            window
                .update(cx, |v, _, cx| {
                    let prefs = v.tabs[0].column_prefs.clone();
                    let start = allocate_columns(&prefs, 1000., &no_pipelines(), 1, false);
                    v.column_drag =
                        Some(ColumnDrag { col: Col::Graph, x: 0., start, prefs, available: 1000., graph_max: 60. });
                    v.tabs[0].column_prefs.graph = Some(width);
                    v.end_column_drag(cx);
                    v.tabs[0].column_prefs.graph
                })
                .unwrap()
        };
        assert_eq!(end(50., &mut cx), Some(50.), "narrower than its lanes: kept");
        assert_eq!(end(60., &mut cx), None, "as wide as its lanes: auto");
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
        assert!(
            cx.update(
                |_, cx| menu::is_open(cx) && menu::is_target(&crate::menus::row_target(&format!("{:040}", 1)), cx)
            )
        );
        window.read_with(&cx, |v, _| assert_eq!(v.tabs[0].selected, None)).unwrap();
    }

    #[gpui::test]
    fn a_menus_outline_follows_its_commit_when_a_commit_comes_in_above(cx: &mut TestAppContext) {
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
        let clicked = format!("{:040}", 1);
        // A cherry-pick's new commit on top: the right-clicked one is now row 2.
        window
            .update(&mut cx, |v, _, cx| {
                let g = Rc::get_mut(v.tabs[0].graph.as_mut().unwrap()).unwrap();
                let mut new = crate::app::tests::row(99);
                new.kind = NodeKind::Commit;
                g.rows.insert(0, new);
                g.by_sha = g.rows.iter().enumerate().map(|(i, r)| (r.id.to_string(), i)).collect();
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        let (under, now) = window
            .read_with(&cx, |v, _| {
                let g = v.tabs[0].graph.as_ref().unwrap();
                (g.rows[1].id.to_string(), g.rows[2].id.to_string())
            })
            .unwrap();
        assert_eq!(now, clicked);
        cx.update(|_, cx| {
            assert!(menu::is_open(cx), "the menu stays");
            assert!(menu::is_target(&crate::menus::row_target(&now), cx), "the outline is on its commit, a row lower");
            assert!(!menu::is_target(&crate::menus::row_target(&under), cx), "not on the row it was drawn at");
        });
    }
}
