//! The table's cells: the header's, the WIP row's, a commit's message and sha, and Load older commits.

use super::{ColumnDrag, HeadContext, MESSAGE_TIP_DELAY, MessageCache, SHA_PAD, WIP_DRAFT_H, with_commas};
use crate::app::{GitVolt, icon};
use crate::model::*;
use crate::theme;
use crate::ui::tooltip::{Anchor, Placement, tip};
use gitvolt_core::forge::ForgeKind;
use gitvolt_core::forge::types::CommitPipeline;
use gitvolt_graph::NodeKind;
use gpui::prelude::*;
use gpui::*;
use std::collections::HashMap;
use std::rc::Rc;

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

/// The WIP row's message: its draft box, the worktree's name, and the counts. The box is 116px at rest and grows with
/// what's typed, up to the cell (`field-sizing: content`); the name gives way first. Past 60 characters a counter
/// follows it, orange past 72, as the commit box's.
pub(super) fn wip_cell(
    draft: Option<&Entity<crate::ui::input::TextInput>>,
    w: &WipCounts,
    width: f32,
    focused: bool,
    cx: &App,
) -> Div {
    let text = draft.map(|d| d.read(cx).text().to_string()).unwrap_or_default();
    let n = text.chars().count();
    // Its text, its 8px sides and 1px edges, and the caret.
    let grown = crate::ui::text_width(&text, 13., FontWeight::NORMAL, cx) + 20.;
    let box_w = grown.min(width - 2. * crate::metrics::cell_pad()).max(116.);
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
                .flex_shrink(1.)
                .min_w(px(116.))
                .w(px(box_w))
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
        .when(n > crate::wip::WIP_DRAFT_COUNTER_FROM, |d| {
            d.child(
                div()
                    .flex_none()
                    .ml(px(-2.))
                    .text_size(px(11.))
                    .text_color(if n > crate::wip::WIP_DRAFT_WARN_FROM {
                        theme::orange()
                    } else {
                        theme::text_secondary()
                    })
                    .child(n.to_string()),
            )
        })
        .when_some(w.name.clone(), |d, n| {
            d.child(div().flex_shrink(100.).min_w_0().truncate().text_color(theme::text_secondary()).child(n))
        })
        .children(status_count("status-modified", theme::status_modified(), w.modified))
        .children(status_count("status-added", theme::status_added(), w.added))
        .children(status_count("status-deleted", theme::status_deleted(), w.deleted))
        .children(status_count("status-renamed", theme::blue(), w.renamed))
        .children(status_count("status-conflicted", theme::status_conflicted(), w.conflicted))
}

/// A header being moved, as a dragged branch's own chips.
const MOVING: f32 = 0.5;

pub(super) fn head_cell(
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
        .child(
            div()
                .absolute()
                .top(px(4.))
                .bottom(px(4.))
                .left(px(3.))
                .w(px(2.))
                .group_hover("col-resizer", |d| d.bg(theme::resize_edge()))
                .when(head.dragging == Some(col), |d| d.bg(theme::resize_edge())),
        );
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
        .when(head.moving == Some(col.item()), |d| d.opacity(MOVING))
        .child(label)
        .child(crate::ui::tooltip::resize_tip(resizer))
}

/// The Message cell: the summary, and after it what's dimmed (a stash's branch, a fold's and a hidden branch's marks, a body's
/// first line), cut off first. `all_dim`: a ⋮ row's text.
#[allow(clippy::too_many_arguments)]
pub(super) fn message_cell(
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

/// The Author cell: the name, or a ⋮ row's count of authors. Hovering a commit's names its author in full, with their
/// email, as the details panel does; a collapsed column shows the avatar alone. `cell`: the row's plain cell.
pub(crate) fn author_cell(row: &RowView, width: f32, cell: impl Fn(f32, Hsla, SharedString) -> Div) -> AnyElement {
    if is_collapsed(Col::Author, width) && row.kind != NodeKind::Collapsed {
        return cell(width, theme::text_disabled(), SharedString::default())
            .justify_center()
            .child(tip(
                crate::details::person_label(&row.author, &row.email),
                crate::details::avatar(&row.author, &row.email, 16.),
            ))
            .into_any_element();
    }
    match &row.collapsed {
        Some(c) => {
            let text = if c.authors == 1 { "1 author".to_string() } else { format!("{} authors", c.authors) };
            cell(width, theme::text_disabled(), text.into()).into_any_element()
        }
        None => tip(
            crate::details::person_label(&row.author, &row.email),
            cell(width, theme::text_disabled(), row.author.clone()),
        )
        .into_any_element(),
    }
}

/// The Date cell: the time the column shows, relative or not as set, and the other form on hover (`DateText.tsx`).
pub(crate) fn time_cell(row: &RowView, width: f32, cell: impl Fn(f32, Hsla, SharedString) -> Div) -> AnyElement {
    let time = row.column_time();
    if time <= 0 {
        return cell(width, theme::text_disabled(), row.date.clone()).into_any_element();
    }
    let c = cell(width, theme::text_disabled(), date_cell(time).into());
    if crate::metrics::relative_dates() {
        tip(format_date(time), c).into_any_element()
    } else {
        tip(crate::format::relative_time(time, crate::format::now()), c).into_any_element()
    }
}

/// A commit's Message cell with its whole message on a rest of the pointer.
pub(crate) fn with_message_card(body: Div, id: &str, cache: &MessageCache, this: &WeakEntity<GitVolt>) -> AnyElement {
    let (id, cache, this) = (id.to_string(), cache.clone(), this.clone());
    Anchor::new(body)
        .card(format!("msg:{id}"), move |_, cx| message_card(&id, &cache, &this, cx))
        .delay(MESSAGE_TIP_DELAY)
        .placement(Placement::Pointer)
        .into_any_element()
}

/// The Pipeline status column's header: its icon, named on hover. Nothing to resize.
pub(super) fn pipeline_head(head: &HeadContext) -> impl IntoElement + use<> {
    let name = div().id("col-pipeline-icon").child(icon("circle-check", 13., theme::text_secondary()));
    div()
        .id("col-pipeline")
        .flex()
        .flex_none()
        .w(px(PIPELINE_W))
        .h_full()
        .items_center()
        .justify_center()
        .when(head.moving == Some(Col::Pipeline), |d| d.opacity(MOVING))
        .child(tip("Pipeline status", name))
}

/// The statuses the graph's rows show, for a frame.
#[derive(Clone)]
pub(crate) struct PipelineCells {
    kind: Option<ForgeKind>,
    rows: Rc<Vec<bool>>,
    known: Rc<HashMap<String, CommitPipeline>>,
}

impl PipelineCells {
    pub(crate) fn of(tab: &crate::app::Tab) -> Self {
        let p = &tab.forge.pipelines;
        Self { kind: tab.forge.kind, rows: p.shows(), known: p.known.clone() }
    }

    /// Graph row `ix`'s, the commit `id`'s; `None`: not known, or it has none.
    pub(crate) fn at(&self, ix: usize, id: &str) -> Option<(ForgeKind, &CommitPipeline)> {
        self.rows.get(ix).filter(|on| **on)?;
        Some((self.kind?, self.known.get(id)?))
    }
}

/// The Pipeline status cell: the MR/PR list's icon, which opens the pipeline on its forge; a press on it doesn't select
/// the row. Blank until it's known. `faint`: a dimmed row's opacity.
pub(crate) fn pipeline_cell(
    id: &str,
    found: Option<(ForgeKind, &CommitPipeline)>,
    faint: f32,
    selected: bool,
    group: Option<SharedString>,
    this: &WeakEntity<GitVolt>,
) -> Div {
    let icon = found.map(|(kind, p)| {
        let text = crate::forge::text::commit_pipeline_text(kind, p, crate::format::now());
        let mark = div()
            .id(SharedString::from(format!("pipeline-{id}")))
            .role(Role::Link)
            .aria_label(text.clone())
            .flex()
            .items_center()
            .justify_center()
            .size(px(18.))
            .rounded(px(3.))
            .opacity(faint)
            .child(crate::forge::section::pipeline_icon(&p.brief(), 14.));
        let mark = match p.web_url.clone() {
            None => mark,
            Some(url) => {
                let w = this.clone();
                mark.cursor_pointer()
                    .hover(|d| d.bg(theme::control_hover_bg()))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        let url = url.clone();
                        w.update(cx, |v, _| v.forge_open_url(url)).ok();
                    })
            }
        };
        crate::ui::anchor(format!("pipeline:{id}"), mark).tip(text)
    });
    div()
        .h(px(crate::metrics::row_h()))
        .flex()
        .flex_none()
        .w(px(PIPELINE_W))
        .items_center()
        .justify_center()
        .when(selected, |d| d.bg(theme::selected_row()))
        .when_some(group.filter(|_| !selected), |d, g| d.group_hover(g, |d| d.bg(theme::hover_row())))
        .children(icon)
}

/// The SHA cell: the hash, which copies itself; a press on it doesn't select the row.
pub(super) fn sha_cell(width: f32, row: &RowView, color: Hsla, selected: bool, group: SharedString) -> Div {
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
    base.children(sha_button(row, color))
}

/// The hash in a SHA cell, which copies the full one on a click; a press on it doesn't select the row.
pub(crate) fn sha_button(row: &RowView, color: Hsla) -> Option<AnyElement> {
    if row.sha.is_empty() {
        return None;
    }
    let id = row.id.to_string();
    let button = div()
        .id(SharedString::from(format!("sha-{id}")))
        .cursor_pointer()
        .text_color(color)
        .hover(|d| d.text_color(theme::text_selected()).underline())
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        // `GraphView.tsx`'s `copySha`: "Copied", where the app's other copies say where to.
        .on_click(move |_, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(id.clone()));
            crate::ui::toast::show("Copied", cx);
        })
        .child(row.sha.clone());
    Some(tip("Copy full SHA", button).into_any_element())
}

/// The row after the last of a truncated graph: loads the next step. `focused`: the keyboard's on it (↓ from the last
/// row), ringed as the web's `:focus-visible`.
pub(super) fn load_older_row(
    repo: u32,
    loaded: u32,
    batch: u32,
    loading: bool,
    focused: bool,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    let hint = if loading { "Loading…".to_string() } else { format!("{} more", with_commas(batch)) };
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
                .relative()
                .flex()
                .gap(px(8.))
                .px(px(8.))
                .py(px(1.))
                .rounded(px(4.))
                .text_color(if loading { theme::text_disabled() } else { theme::text_selected() })
                .when(!loading, |d| {
                    d.cursor_pointer()
                        .hover(|d| d.bg(theme::hover_row()))
                        .on_click(cx.listener(move |this, _, _, cx| this.load_older(repo, cx)))
                })
                .child("Load older commits")
                .child(div().text_color(theme::text_secondary()).child(hint))
                .when(focused, |d| {
                    d.child(
                        div()
                            .absolute()
                            .top(px(-3.))
                            .bottom(px(-3.))
                            .left(px(-3.))
                            .right(px(-3.))
                            .rounded(px(7.))
                            .border_2()
                            .border_color(theme::blue()),
                    )
                }),
        )
        .child(format!("{} commits loaded", with_commas(loaded)))
        .into_any_element()
}

const LOADING_AFTER: std::time::Duration = std::time::Duration::from_millis(100);

/// The whole message, once it's read; "Loading…" if that takes over 100 ms, and nothing before (`useHoverTooltip`).
fn message_card(id: &str, cache: &MessageCache, this: &WeakEntity<GitVolt>, cx: &mut App) -> AnyElement {
    let known = cache.borrow().get(id).cloned();
    let (text, read) = match known {
        Some(Ok(t)) => (t, true),
        Some(Err(asked)) if asked.elapsed() >= LOADING_AFTER => ("Loading…".into(), false),
        Some(Err(_)) => return div().into_any_element(),
        None => {
            cache.borrow_mut().insert(id.to_string(), Err(std::time::Instant::now()));
            let (this, id) = (this.clone(), id.to_string());
            cx.defer(move |cx| {
                this.update(cx, |v, cx| v.read_message(id, cx)).ok();
            });
            let timer = cx.background_executor().timer(LOADING_AFTER);
            cx.spawn(async move |cx| {
                timer.await;
                cx.update(|cx| cx.refresh_windows());
            })
            .detach();
            return div().into_any_element();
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
        .child(div().when(read, |d| d.font_weight(FontWeight::SEMIBOLD)).child(summary))
        .children(body.map(|b| div().mt(px(8.)).text_color(theme::text_normal()).child(b)))
        .into_any_element()
}
