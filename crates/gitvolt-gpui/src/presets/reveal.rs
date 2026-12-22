//! What a preset hides, shown on demand: the reveal panel under a folded row, and the hidden list of a commit's branches and tags.

use super::{REVEAL_HOVER_MS, Reveal, hidden_text, panel_box, reveal_below};
use crate::app::{GitVolt, Tab, icon};
use crate::model::{Ghost, graph_rows};
use crate::theme;
use crate::ui::modal;
use crate::ui::scrollbar::OneAxis;
use crate::ui::tooltip::tip;
use gitvolt_core::api::Request;
use gpui::prelude::*;
use gpui::*;
use std::rc::Rc;
use std::time::Duration;

/// The open panel's place, for a press outside it.
pub(crate) const REVEAL_ANCHOR: &str = "reveal-panel";

impl GitVolt {
    /// `fetchReveal` and open: the panel's rows from the core. A hover's doesn't replace a pinned panel (`aim`).
    pub(crate) fn open_reveal(&mut self, ix: usize, pinned: bool, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let Some(g) = tab.graph.clone() else { return };
        let Some((key, count, fold)) = g.rows.get(ix).and_then(super::reveal_key) else { return };
        let key = key.to_string();
        if let Some(r) = tab.reveal.as_ref().filter(|r| r.key == key) {
            if pinned && !r.pinned {
                if let Some(r) = self.tabs.get_mut(self.active).and_then(|t| t.reveal.as_mut()) {
                    r.pinned = true;
                }
                cx.notify();
            }
            return;
        }
        if !pinned && tab.reveal.as_ref().is_some_and(|r| r.pinned) {
            return;
        }
        let handle = tab.list.0.borrow().base_handle.clone();
        let row_top = ix as f32 * crate::metrics::row_h();
        let below = reveal_below(row_top, -handle.offset().y.as_f32(), crate::metrics::row_h(), count as f32, fold);
        let (repo, asked_hover) = (tab.id, tab.reveal_hover);
        let Some(read) = self.read_reveal(repo, key.clone(), below) else { return };
        cx.spawn(async move |this, cx| {
            let Some(payload) = read.await else { return };
            this.update(cx, |this, cx| {
                let Some(tab) = this.tabs.iter_mut().find(|t| t.id == repo) else { return };
                // A hover's panel that comes after the pointer moved on (or a press, or Esc) doesn't open: nothing
                // would close it, as no leave comes for a panel the pointer was never over.
                if !pinned && (tab.reveal_hover != asked_hover || tab.reveal.as_ref().is_some_and(|r| r.pinned)) {
                    return;
                }
                tab.reveal_over = false;
                tab.reveal = Some(Reveal {
                    key,
                    row: ix,
                    below,
                    pinned,
                    branch: payload.branch.clone(),
                    count: payload.count,
                    rows: Rc::new(graph_rows(&payload.rows)),
                    tags: payload.tags.iter().map(|t| (t.row, t.text.clone())).collect(),
                    list: UniformListScrollHandle::new(),
                    fit: Default::default(),
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The panel's rows for `key` on side `below`, asked as the tab's graph is (`fetchReveal`). `None` under All, and
    /// in tests; the answer's `None` is a key the core no longer knows.
    fn read_reveal(
        &self,
        repo: u32,
        key: String,
        below: bool,
    ) -> Option<impl Future<Output = Option<gitvolt_graph::RevealPayload>> + use<>> {
        let limit = self.graph_limit(repo);
        let (view, pin) = self.graph_options(repo);
        let view = view?;
        if cfg!(test) {
            return None;
        }
        let api = self.api.clone();
        let read = self.rt.spawn(async move {
            api.dispatch(Request::GraphReveal {
                repo: crate::app::core_repo(repo),
                limit: Some(limit),
                pin,
                active: None,
                view,
                key,
                below,
            })
            .await
        });
        Some(async move {
            let Ok(Ok(v)) = read.await else { return None };
            serde_json::from_value::<Option<gitvolt_graph::RevealPayload>>(v).ok().flatten()
        })
    }

    /// A new graph kept the open panel (its row followed): its rows come again, laid out on the new graph's lanes; the
    /// ones shown so far stay until they do. Gone from the core, it closes.
    pub(crate) fn refresh_reveal(&mut self, repo: u32, cx: &mut Context<Self>) {
        let Some(r) = self.tabs.iter().find(|t| t.id == repo).and_then(|t| t.reveal.as_ref()) else { return };
        let key = r.key.clone();
        let Some(read) = self.read_reveal(repo, key.clone(), r.below) else { return };
        cx.spawn(async move |this, cx| {
            let payload = read.await;
            this.update(cx, |this, cx| {
                let Some(tab) = this.tabs.iter_mut().find(|t| t.id == repo) else { return };
                if tab.reveal.as_ref().is_none_or(|r| r.key != key) {
                    return;
                }
                match payload {
                    Some(p) => {
                        let Some(r) = tab.reveal.as_mut() else { return };
                        r.branch = p.branch.clone();
                        r.count = p.count;
                        r.rows = Rc::new(graph_rows(&p.rows));
                        r.tags = p.tags.iter().map(|t| (t.row, t.text.clone())).collect();
                    }
                    None => tab.reveal = None,
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn close_reveal(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(tab) = self.tabs.get_mut(self.active) else { return false };
        tab.reveal_hover = tab.reveal_hover.wrapping_add(1);
        // The pointer may be on it: no leave comes for a panel that's gone.
        tab.reveal_over = false;
        if tab.reveal.take().is_some() {
            cx.notify();
            return true;
        }
        false
    }

    /// The pointer on a ⋮ or folded row: after a rest its panel opens, if Settings' hover-open is on (the default). Leaving
    /// closes one that isn't pinned.
    pub(crate) fn hover_reveal(&mut self, ix: usize, entered: bool, cx: &mut Context<Self>) {
        if self.settings["collapseHoverOpen"] == false {
            return;
        }
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        tab.reveal_hover = tab.reveal_hover.wrapping_add(1);
        let (generation, repo) = (tab.reveal_hover, tab.id);
        if !entered {
            return;
        }
        let timer = cx.background_executor().timer(Duration::from_millis(REVEAL_HOVER_MS));
        cx.spawn(async move |this, cx| {
            timer.await;
            this.update(cx, |this, cx| {
                if this.tabs.get(this.active).is_some_and(|t| t.id == repo && t.reveal_hover == generation) {
                    this.open_reveal(ix, false, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// The pointer left a ⋮ row or its panel: an unpinned panel closes, unless it went from one to the other. That's
    /// known once the rest of this move's hovers have run.
    pub(crate) fn leave_reveal(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let (repo, generation) = (tab.id, tab.reveal_hover);
        let weak = cx.weak_entity();
        cx.defer(move |cx| {
            weak.update(cx, |this, cx| {
                let Some(tab) = this.tabs.iter_mut().find(|t| t.id == repo) else { return };
                if tab.reveal_hover == generation && !tab.reveal_over && tab.reveal.as_ref().is_some_and(|r| !r.pinned)
                {
                    tab.reveal = None;
                    cx.notify();
                }
            })
            .ok();
        });
    }

    /// A press anywhere but the open panel and its row closes it, pinned or not (`RevealPanel.tsx`'s `away`): on a menu
    /// over it too, so picking from a panel row's menu with the pointer closes it, as there.
    fn reveal_press_away(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let Some(r) = tab.reveal.as_ref() else { return };
        if !crate::ui::menu::contains(at, cx)
            && crate::ui::Ui::get(cx).anchor(REVEAL_ANCHOR).is_some_and(|b| b.contains(&at))
        {
            return;
        }
        let handle = tab.list.0.borrow().base_handle.clone();
        let list = handle.bounds();
        let row_h = crate::metrics::row_h();
        let on_row =
            list.contains(&at) && ((at.y - list.origin.y - handle.offset().y).as_f32() / row_h).floor() == r.row as f32;
        if !on_row {
            self.close_reveal(cx);
        }
    }

    /// A panel row's menu, the graph's (`RevealPanel.tsx`'s `onMenu`): in a selection of two or more commits the
    /// selection's, else its commit's; and its row's key. The panel pins: it stays while the pointer's on the menu.
    fn reveal_menu(&mut self, ix: usize, cx: &mut Context<Self>) -> Option<(String, Vec<crate::ui::menu::MenuRow>)> {
        let weak = cx.weak_entity();
        let tab = self.tabs.get_mut(self.active)?;
        let r = tab.reveal.as_mut()?;
        let rows = r.rows.clone();
        let row = rows.get(ix).filter(|row| row.kind != gitvolt_graph::NodeKind::Collapsed)?;
        r.pinned = true;
        let spot = tab.spot_of(&row.id);
        let menu = self.spot_menu(&spot, row, &weak);
        (!menu.is_empty()).then(|| (crate::menus::row_target(&row.id), menu))
    }

    /// The menu key or Shift+F10 with a panel's row selected: its menu, under the row.
    pub(crate) fn reveal_menu_key(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(tab) = self.tabs.get(self.active) else { return false };
        let id = tab.revealed.as_deref().or(tab.picks.hidden_cursor());
        let (Some(id), Some(r)) = (id, tab.reveal.as_ref()) else { return false };
        let Some(ix) = r.rows.iter().position(|row| row.id.as_ref() == id) else { return false };
        let handle = r.list.0.borrow().base_handle.clone();
        let (list, row_h) = (handle.bounds(), px(crate::metrics::row_h()));
        let at = Bounds::new(
            point(list.origin.x, list.origin.y + handle.offset().y + row_h * ix as f32),
            size(list.size.width, row_h),
        );
        let Some((key, rows)) = self.reveal_menu(ix, cx) else { return false };
        crate::menus::open_for_row(key, rows, at, px(0.), window, cx)
    }

    /// A left press on the open panel's row `ix`, as on a graph row (`row_press`): its modifiers select, Ctrl and Shift
    /// across hidden commits and graph rows alike, and the panel stays.
    fn reveal_press(&mut self, ix: usize, e: &MouseDownEvent, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let (Some(r), Some(g)) = (tab.reveal.as_ref(), tab.graph.clone()) else { return };
        let Some(id) = r.rows.get(ix).map(|row| row.id.to_string()) else { return };
        let known = crate::selection::hidden_of(&g, &r.rows, r.row);
        tab.hidden_picks.extend(known);
        let spot = tab.spot_of(&id);
        self.row_press(spot, e, cx);
    }

    /// A hidden commit selected alone: in the graph if it shows there, else in the details panel alone.
    pub(crate) fn show_hidden(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        if let Some(i) = tab.graph.as_ref().and_then(|g| g.by_sha.get(&id).copied()) {
            tab.revealed = None;
            return self.select(i, cx);
        }
        let repo = tab.id;
        tab.selected = None;
        tab.picks = Default::default();
        tab.compare = None;
        tab.revealed = Some(id.clone());
        tab.commit = None;
        tab.parent = 0;
        tab.files = None;
        cx.notify();
        self.read_commit(repo, id, cx);
    }

    /// The hidden list: which branches or tags fork here, each its chip, tip and Show; which preset hides them, Show all.
    /// A press outside closes it and still lands, as the web's; one on `opener` (the anchor of the stub it opened from)
    /// is the stub's to toggle. Opened from the keyboard (`focus`), its first Show has it.
    pub(crate) fn open_ghosts(
        &mut self,
        ghosts: Vec<Ghost>,
        at: Bounds<Pixels>,
        opener: SharedString,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        const ID: &str = "ghost-pop";
        let name = self.preset_state().map_or(String::new(), |(_, c)| c.name().to_string());
        let now = crate::format::now();
        let weak = cx.weak_entity();
        // Each Show, then Show all.
        let stops: Rc<Vec<FocusHandle>> =
            Rc::new((0..=ghosts.len()).map(|_| cx.focus_handle().tab_stop(true)).collect());
        let first = stops[0].clone();
        let m = modal::Modal::new(ID, move |_, _| {
            let title = hidden_text(&ghosts).1;
            let (w, all) = (weak.clone(), ghosts.clone());
            let button = |id: SharedString, label: &'static str, stop: &FocusHandle, run: crate::ui::Action| {
                let click = run.clone();
                crate::ui::controls::tabbable(div().id(id), stop, move |window, cx| run(window, cx))
                    .on_click(move |_, window, cx| click(window, cx))
                    .flex_none()
                    .px(px(8.))
                    .py(px(2.))
                    .border_1()
                    .border_color(theme::section_border())
                    .rounded(px(4.))
                    .text_size(px(12.))
                    .text_color(theme::text_normal())
                    .cursor_pointer()
                    .hover(|d| d.bg(theme::hover_row()).text_color(theme::text_selected()))
                    .child(label)
            };
            let rows = ghosts.iter().enumerate().map(|(i, g)| {
                let lane = g.color as usize;
                let (w, branch, tag) = (weak.clone(), g.branch.clone(), g.tag);
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(10.))
                    .py(px(4.))
                    .hover(|d| d.bg(theme::hover_row()))
                    .child(tip(
                        g.branch.clone(),
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(px(3.))
                            .max_w(px(110.))
                            .px(px(6.))
                            .py(px(1.))
                            .border_1()
                            .border_color(theme::lane(lane))
                            .rounded(px(3.))
                            .text_color(theme::text_selected())
                            .when(tag, |d| d.child(icon("tag", 11., theme::text_selected())))
                            .child(div().truncate().child(g.branch.clone())),
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .child(tip(g.summary.clone(), div().truncate().child(g.summary.clone())))
                            .child(div().truncate().text_size(px(11.)).text_color(theme::text_secondary()).child(
                                format!("{} · {}", g.author_name, crate::format::relative_time(g.author_time, now)),
                            )),
                    )
                    .child(button(
                        format!("ghost-show:{}", g.branch).into(),
                        "Show",
                        &stops[i],
                        Rc::new(move |window, cx| {
                            modal::close(ID, window, cx);
                            let b = branch.clone();
                            w.update(
                                cx,
                                |v, cx| if tag { v.pick_tag(b, true, cx) } else { v.pick_branch(b, true, cx) },
                            )
                            .ok();
                        }),
                    ))
            });
            div()
                .flex()
                .flex_col()
                .w(px(340.))
                .py(px(4.))
                .bg(theme::panel_bg1())
                .border_1()
                .border_color(theme::section_border())
                .rounded(px(6.))
                .shadow(crate::ui::shadow(theme::shadow_popup(), 6., 20.))
                .text_color(theme::text_normal())
                .child(
                    div()
                        .px(px(10.))
                        .pt(px(4.))
                        .pb(px(6.))
                        .text_size(px(12.))
                        .text_color(theme::text_secondary())
                        .child(title),
                )
                .children(rows)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .mt(px(4.))
                        .px(px(10.))
                        .pt(px(6.))
                        .pb(px(2.))
                        .border_t_1()
                        .border_color(theme::section_border())
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(theme::text_secondary())
                                .child(format!("Hidden by “{name}”")),
                        )
                        .child(button(
                            "ghost-show-all".into(),
                            "Show all",
                            &stops[ghosts.len()],
                            Rc::new(move |window, cx| {
                                modal::close(ID, window, cx);
                                let list = all.clone();
                                w.update(cx, |v, cx| v.show_ghosts(list, cx)).ok();
                            }),
                        )),
                )
                .into_any_element()
        })
        .unframed()
        .width(340.)
        .anchored(Some(at))
        .pass_through(opener);
        modal::open(m, window, cx);
        if focus {
            window.focus(&first, cx);
        }
    }
}

/// A reveal panel over the graph: its rows drawn as the graph's, its title on the side away from the row.
pub(crate) fn reveal_panel(
    tab: &Tab,
    r: &Reveal,
    cols: crate::model::Columns,
    view_h: f32,
    selected: std::collections::HashSet<String>,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    use crate::graph::{RowGeometry, paint_row};
    use crate::model::Col;
    use crate::table;
    let handle = tab.list.0.borrow().base_handle.clone();
    let offset = handle.offset().y.as_f32();
    let (view_top, row_top) = (-offset, r.row as f32 * crate::metrics::row_h());
    let at = (r.row, r.rows.len(), view_h);
    let (top, height) = match r.fit.get() {
        Some((was, b)) if was == at => b,
        _ => {
            let b =
                panel_box(r.below, row_top, view_top, view_top + view_h, crate::metrics::row_h(), r.rows.len() as f32);
            r.fit.set(Some((at, b)));
            b
        }
    };
    let list_h = height - crate::metrics::row_h();
    let fold = r.key.starts_with("fold:");
    let word = if r.count == 1 { "commit" } else { "commits" };
    let what = if fold { format!("{} {word} merged", r.count) } else { format!("{} hidden {word}", r.count) };
    let key = r.key.clone();
    let below = r.below;
    let title = div()
        .flex()
        .flex_none()
        .h(px(crate::metrics::row_h()))
        .items_center()
        .gap(px(6.))
        .px(px(crate::metrics::cell_pad()))
        .bg(theme::panel_bg1())
        .whitespace_nowrap()
        .child(
            div()
                .truncate()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text_selected())
                .child(r.branch.clone()),
        )
        .child(div().text_color(theme::text_secondary()).child(format!("· {what}")))
        .child(crate::ui::anchor(
            "reveal-expand",
            div()
                .id("reveal-expand")
                .ml_auto()
                .px(px(4.))
                .rounded(px(3.))
                .text_color(theme::blue())
                .cursor_pointer()
                .hover(|d| d.underline())
                .on_click(cx.listener(move |this, _, window, cx| {
                    let k = key.clone();
                    this.expand_view(&k, cx);
                    window.focus(&this.focus, cx);
                    this.strip_keys_off();
                    if let Some(tab) = this.tabs.get_mut(this.active) {
                        tab.side.keys = None;
                        tab.keys = crate::app::KeyArea::Graph;
                    }
                }))
                .child("Expand in graph"),
        ));
    let rows = r.rows.clone();
    let tags = r.tags.clone();
    let selected = Rc::new(selected);
    let hidden = tab.hidden_columns.clone();
    let list = uniform_list(
        "reveal-list",
        rows.len(),
        cx.processor(move |view, range: std::ops::Range<usize>, _, cx| {
            let rows = rows.clone();
            let (messages, weak) = (view.messages.clone(), cx.weak_entity());
            range
                .map(|ix| {
                    let row = &rows[ix];
                    let on = selected.contains(row.id.as_ref());
                    let geometry = RowGeometry {
                        chips_end: 0.,
                        graph_x: cols.x(Col::Graph),
                        graph_w: cols.graph,
                        clipped: cols.clipped,
                        selected: on,
                        head: false,
                    };
                    let painter = rows.clone();
                    // The graph's own rows draw the author's picture over a commit's node; these are the same rows.
                    let picture = if row.kind == gitvolt_graph::NodeKind::Commit {
                        crate::avatars::image_for_row(&row.email, &row.author, crate::graph::avatar_px())
                    } else {
                        None
                    };
                    let cell = |w: f32, color: Hsla, text: SharedString| {
                        div()
                            .flex()
                            .flex_none()
                            .w(px(w))
                            .h(px(crate::metrics::row_h()))
                            .items_center()
                            .px(px(crate::metrics::cell_pad()))
                            .min_w_0()
                            .overflow_hidden()
                            .text_color(if on { theme::text_selected() } else { color })
                            .when(on, |d| d.bg(theme::selected_row()))
                            .child(div().truncate().child(text))
                    };
                    let id = row.id.to_string();
                    let outlined = crate::ui::menu::is_target(&crate::menus::row_target(&id), cx);
                    let mut badges = Some(tags.iter().filter(|t| t.0 as usize == ix).map(|t| {
                        div()
                            .flex_none()
                            .ml(px(6.))
                            .px(px(5.))
                            .border_1()
                            .border_color(theme::section_border())
                            .rounded(px(3.))
                            .text_size(px(10.))
                            .line_height(px(14.))
                            .child(t.1.clone())
                    }));
                    div()
                        .id(("reveal-row", ix))
                        .relative()
                        .flex()
                        .w_full()
                        .h(px(crate::metrics::row_h()))
                        .hover(|d| d.bg(theme::hover_row()))
                        // A press selects, as on the graph's own rows.
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                this.reveal_press(ix, e, cx);
                            }),
                        )
                        // Its commit's menu, as the graph's rows; it doesn't select.
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                if let Some((key, rows)) = this.reveal_menu(ix, cx) {
                                    crate::ui::menu::open_context_for(key, rows, e.position, window, cx);
                                }
                            }),
                        )
                        .child(
                            canvas(
                                |_, _, _| {},
                                move |bounds, _, window, cx| {
                                    paint_row(bounds, &painter[ix], ix, geometry, picture.clone(), window, cx)
                                },
                            )
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full(),
                        )
                        .children(cols.order.columns().into_iter().filter(|c| !hidden.contains(c)).map(|c| {
                            match c {
                                Col::Labels | Col::Graph => div().flex_none().w(px(cols.width(c))).into_any_element(),
                                // Its commits are hidden ones: the column keeps its room, blank.
                                Col::Pipeline => div()
                                    .flex_none()
                                    .w(px(cols.pipeline))
                                    .h(px(crate::metrics::row_h()))
                                    .when(on, |d| d.bg(theme::selected_row()))
                                    .into_any_element(),
                                Col::Message => table::with_message_card(
                                    cell(cols.message, theme::text_normal(), row.summary.clone())
                                        .children(badges.take().into_iter().flatten()),
                                    &row.id,
                                    &messages,
                                    &weak,
                                ),
                                Col::Author => table::author_cell(row, cols.author, cell),
                                Col::Date => table::time_cell(row, cols.date, cell),
                                Col::Sha => {
                                    let color = if on { theme::text_selected() } else { theme::text_disabled() };
                                    cell(cols.sha, color, SharedString::default())
                                        .font_family("JetBrains Mono")
                                        .px(px(6.))
                                        .children(table::sha_button(row, color))
                                        .into_any_element()
                                }
                            }
                        }))
                        .child(div().flex_1().h(px(crate::metrics::row_h())).when(on, |d| d.bg(theme::selected_row())))
                        .children(table::node_tip(row, ix, cols))
                        .when(outlined, |d| {
                            d.child(
                                div().absolute().top_0().left_0().size_full().border_1().border_color(theme::blue()),
                            )
                        })
                        .into_any_element()
                })
                .collect()
        }),
    )
    .track_scroll(&r.list)
    .one_axis()
    .h(px(list_h));
    // A press anywhere, overlays and menus included, as the web's window listener; only while a panel is open.
    let weak = cx.weak_entity();
    let away = canvas(
        |_, _, _| {},
        move |_, _, window, _| {
            let weak = weak.clone();
            window.on_mouse_event(move |e: &MouseDownEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture {
                    weak.update(cx, |v, cx| v.reveal_press_away(e.position, cx)).ok();
                }
            });
        },
    )
    .absolute()
    .size_0();
    deferred(crate::ui::anchor(
        REVEAL_ANCHOR,
        div()
            .id("reveal-panel")
            .child(away)
            .absolute()
            .left_0()
            .right_0()
            .top(px(top + offset))
            .h(px(height))
            .flex()
            .flex_col()
            .occlude()
            .bg(theme::panel_bg())
            .shadow(vec![
                BoxShadow {
                    color: theme::section_border(),
                    offset: point(px(0.), px(0.)),
                    blur_radius: px(0.),
                    spread_radius: px(1.),
                    inset: false,
                },
                BoxShadow {
                    color: theme::shadow_popup(),
                    offset: point(px(0.), px(8.)),
                    blur_radius: px(24.),
                    spread_radius: px(0.),
                    inset: false,
                },
            ])
            .on_hover(cx.listener(|this, entered: &bool, _, cx| {
                if let Some(tab) = this.tabs.get_mut(this.active) {
                    tab.reveal_over = *entered;
                }
                if !*entered {
                    this.leave_reveal(cx);
                }
            }))
            .when(below, |d| d.flex_col_reverse())
            .child(title)
            .child(list),
    ))
    .with_priority(2)
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::selection::{Compare, CompareTo};
    use std::prelude::v1::test;

    fn opened(v: &mut GitVolt, row: usize, cx: &mut Context<GitVolt>) {
        v.tabs[0].reveal = Some(Reveal {
            key: "k".into(),
            row,
            below: true,
            pinned: true,
            branch: "feature".into(),
            count: 1,
            rows: Rc::new(Vec::new()),
            tags: Vec::new(),
            list: UniformListScrollHandle::new(),
            fit: Default::default(),
        });
        cx.notify();
    }

    #[gpui::test]
    fn a_new_graph_keeps_the_panel_on_its_runs_row_or_closes_it(cx: &mut TestAppContext) {
        use crate::model::Collapsed;
        let (window, mut cx, _runtime) = crate::app::tests::with_rows(cx, 30);
        window
            .update(&mut cx, |v, _, cx| {
                opened(v, 3, cx);
                v.tabs[0].reveal_over = true;
                let run = |i: usize| {
                    let mut r = crate::app::tests::row(i);
                    r.collapsed = Some(Collapsed { key: "k".into(), branch: "feature".into(), count: 1, authors: 1 });
                    r
                };
                let r = v.tabs[0].reveal.as_mut().unwrap();
                let mut rows: Vec<_> = (0..10).map(crate::app::tests::row).collect();
                rows[3] = run(3);
                assert!(r.follow(&rows) && r.row == 3, "its row kept its key");
                rows[3] = crate::app::tests::row(3);
                rows[7] = run(7);
                assert!(r.follow(&rows) && r.row == 7, "it follows the key to its new row");
                rows[7] = crate::app::tests::row(7);
                assert!(!r.follow(&rows), "the key is gone: so is the panel");
                assert!(v.close_reveal(cx));
                assert!(!v.tabs[0].reveal_over, "no leave comes for a panel that's gone");
            })
            .unwrap();
    }

    #[gpui::test]
    fn enter_on_a_commit_hidden_branches_fork_from_puts_the_keyboard_on_its_first_show(cx: &mut TestAppContext) {
        let (window, mut cx, _runtime) = crate::app::tests::with_rows(cx, 5);
        window
            .update(&mut cx, |v, _, cx| {
                let path = v.tabs[0].repo_path.clone();
                v.profile = serde_json::json!({ "repos": { path: {} } });
                let ghost = |b: &str| Ghost {
                    branch: b.into(),
                    tag: false,
                    color: 0,
                    summary: "Tidy".into(),
                    author_name: "Ada".into(),
                    author_time: 0,
                };
                let g = Rc::get_mut(v.tabs[0].graph.as_mut().unwrap()).unwrap();
                g.rows[2].ghosts = vec![ghost("feature"), ghost("spike")];
                v.tabs[0].selected = Some(2);
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(cx.update(|_, cx| modal::is_open("ghost-pop", cx)));
        cx.simulate_keystrokes("tab enter");
        cx.run_until_parked();
        assert!(!cx.update(|_, cx| modal::is_open("ghost-pop", cx)), "Show closed it");
        let picks = window.read_with(&cx, |v, _| v.profile.to_string()).unwrap();
        assert!(picks.contains("spike") && !picks.contains("feature"), "Tab went on to the second Show: {picks}");
    }

    #[gpui::test]
    fn a_press_outside_the_panel_and_its_row_closes_it_even_pinned(cx: &mut TestAppContext) {
        let (window, mut cx, _runtime) = crate::app::tests::with_rows(cx, 30);
        window.update(&mut cx, |v, _, cx| opened(v, 3, cx)).unwrap();
        cx.run_until_parked();
        let (list, open) = window
            .read_with(&cx, |v, _| (v.tabs[0].list.0.borrow().base_handle.bounds(), v.tabs[0].reveal.is_some()))
            .unwrap();
        assert!(open);
        let row_h = crate::metrics::row_h();
        let on_row = point(list.origin.x + px(400.), list.origin.y + px(row_h * 3.5));
        cx.simulate_mouse_down(on_row, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(on_row, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert!(window.read_with(&cx, |v, _| v.tabs[0].reveal.is_some()).unwrap(), "its own row keeps it");
        let elsewhere = point(list.origin.x + px(400.), list.origin.y + px(row_h * 20.5));
        cx.simulate_mouse_down(elsewhere, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(elsewhere, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert!(window.read_with(&cx, |v, _| v.tabs[0].reveal.is_none()).unwrap(), "a press elsewhere closes it");
    }

    #[gpui::test]
    fn a_panel_rows_author_date_and_sha_hover_and_copy_as_the_graphs(cx: &mut TestAppContext) {
        let (window, mut cx, _runtime) = crate::app::tests::with_rows(cx, 30);
        // The Date column shows the author time, as a date: its hover says how long ago.
        crate::metrics::set_date_options("ymd24h", false, true);
        let authored = 1_700_000_000;
        window
            .update(&mut cx, |v, _, cx| {
                opened(v, 3, cx);
                let mut row = commit(40);
                row.email = "ada@example.test".into();
                row.time = 100;
                row.author_time = authored;
                v.tabs[0].reveal.as_mut().unwrap().rows = Rc::new(vec![row]);
            })
            .unwrap();
        cx.run_until_parked();
        let list = window.read_with(&cx, |v, _| v.tabs[0].list.0.borrow().base_handle.bounds()).unwrap();
        // Opened below row 3: its first row is the graph's fifth.
        let y = list.origin.y + px(crate::metrics::row_h() * 4.5);
        let tip_text = |cx: &mut VisualTestContext| cx.update(|_, cx| crate::ui::Ui::get(cx).tips.text());
        let mut seen = Vec::new();
        let mut sha_at = None;
        let mut author_at = Vec::new();
        for x in (0..list.size.width.as_f32() as i32).step_by(8) {
            let at = point(list.origin.x + px(x as f32), y);
            cx.simulate_mouse_move(at, None, Modifiers::none());
            if let Some(t) = tip_text(&mut cx).map(|t| t.to_string()) {
                if t == "Copy full SHA" && sha_at.is_none() {
                    sha_at = Some(at);
                }
                if t == "Ada <ada@example.test>" {
                    author_at.push(x);
                }
                if !seen.contains(&t) {
                    seen.push(t);
                }
            }
        }
        let ago = crate::format::relative_time(authored, crate::format::now());
        assert!(seen.contains(&"Ada <ada@example.test>".to_string()), "the author in full: {seen:?}");
        // On the Author cell, and on the commit's node in the Graph column, left of the message.
        assert!(
            author_at.first().is_some_and(|x| *x < 500) && author_at.last().is_some_and(|x| *x > 800),
            "{author_at:?}"
        );
        assert!(seen.contains(&ago), "the author time, how long ago: {seen:?}");
        let at = sha_at.expect("the SHA has its tooltip");
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        let copied = cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()));
        assert_eq!(copied.as_deref(), Some(format!("{:040}", 40).as_str()), "the full hash");
        assert_eq!(cx.update(|_, cx| crate::ui::toast::message(cx)).as_deref(), Some("Copied"));
        let (open, selected) =
            window.read_with(&cx, |v, _| (v.tabs[0].reveal.is_some(), v.tabs[0].revealed.clone())).unwrap();
        assert!(open && selected.is_none(), "a press on the SHA neither closes the panel nor selects its row");
    }

    fn commit(i: usize) -> crate::model::RowView {
        let mut r = crate::app::tests::row(i);
        r.kind = gitvolt_graph::NodeKind::Commit;
        r
    }

    /// A panel under row 3, not pinned, its rows `rows`.
    fn opened_with(window: &WindowHandle<GitVolt>, rows: Vec<crate::model::RowView>, cx: &mut VisualTestContext) {
        window
            .update(cx, |v, _, cx| {
                opened(v, 3, cx);
                let r = v.tabs[0].reveal.as_mut().unwrap();
                r.pinned = false;
                r.rows = Rc::new(rows);
            })
            .unwrap();
        cx.run_until_parked();
    }

    #[gpui::test]
    fn a_right_click_on_a_panel_row_opens_its_commits_menu_and_a_pick_acts_on_it(cx: &mut TestAppContext) {
        use crate::ui::menu;
        let (window, mut cx, _runtime) = crate::app::tests::with_rows(cx, 30);
        opened_with(&window, vec![commit(40)], &mut cx);
        let list = window.read_with(&cx, |v, _| v.tabs[0].list.0.borrow().base_handle.bounds()).unwrap();
        // Opened below row 3: its first row is the graph's fifth.
        let at = point(list.origin.x + px(1000.), list.origin.y + px(crate::metrics::row_h() * 4.5));
        cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
        let id = format!("{:040}", 40);
        let shown: Vec<String> = cx.update(|_, cx| {
            assert!(menu::is_open(cx) && menu::is_target(&crate::menus::row_target(&id), cx), "its row outlined");
            menu::shown(cx)[0].iter().map(|l| l.trim_start_matches('*').to_string()).collect()
        });
        let expected = window
            .update(&mut cx, |v, _, cx| menu::labels(&v.commit_rows_of(&commit(40), None, &cx.weak_entity())))
            .unwrap();
        // `labels` adds a disabled row's reason.
        let expected: Vec<&str> = expected.iter().map(|l| l.split(" [").next().unwrap_or(l)).collect();
        assert!(
            expected.contains(&"Create branch here") && expected.iter().all(|l| shown.iter().any(|s| s == l)),
            "the graph's menu {expected:?}: {shown:?}"
        );
        let (pinned, revealed, selected) = window
            .read_with(&cx, |v, _| {
                (v.tabs[0].reveal.as_ref().unwrap().pinned, v.tabs[0].revealed.clone(), v.tabs[0].selected)
            })
            .unwrap();
        assert!(pinned, "the panel stays while the pointer's on the menu");
        assert!(revealed.is_none() && selected.is_none(), "a right-click doesn't select");

        // The panel's rows again, one more on top: the outline stays on the commit.
        window
            .update(&mut cx, |v, _, cx| {
                v.tabs[0].reveal.as_mut().unwrap().rows = Rc::new(vec![commit(39), commit(40)]);
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert!(menu::is_target(&crate::menus::row_target(&id), cx));
            assert!(!menu::is_target(&crate::menus::row_target(&format!("{:040}", 39)), cx));
        });

        // A pick with the pointer: on that commit, and the panel closes, as a press anywhere but on it does.
        let copy = cx.update(|_, cx| menu::row_point("Copy SHA", cx)).expect("Copy SHA");
        cx.simulate_click(copy, Modifiers::none());
        cx.run_until_parked();
        let copied = cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()));
        assert_eq!(copied.as_deref(), Some(id.as_str()));
        assert!(!cx.update(|_, cx| menu::is_open(cx)));
        assert!(window.read_with(&cx, |v, _| v.tabs[0].reveal.is_none()).unwrap());
    }

    #[gpui::test]
    fn a_rows_menu_is_drawn_over_the_panel(cx: &mut TestAppContext) {
        let (window, mut cx, _runtime) = crate::app::tests::with_rows(cx, 30);
        opened_with(&window, vec![commit(40)], &mut cx);
        let list = window.read_with(&cx, |v, _| v.tabs[0].list.0.borrow().base_handle.bounds()).unwrap();
        let at = point(list.origin.x + px(1000.), list.origin.y + px(crate::metrics::row_h() * 4.5));
        cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
        cx.run_until_parked();
        let menu = cx.debug_bounds("menu-level-0").expect("the menu drawn");
        let panel = cx.update(|_, cx| crate::ui::Ui::get(cx).anchor(REVEAL_ANCHOR)).expect("the panel drawn");
        let (quads, scale) = cx.update(|window, _| (window.painted_quads(), window.scale_factor()));
        use crate::visual::{Rect, assert_drawn_over};
        assert_drawn_over(&quads, Rect::device(menu, scale), Rect::device(panel, scale), "the commit's menu");
    }

    /// A hidden commit's menu over the panel it was opened from (a42cf05c).
    #[cfg(target_os = "linux")]
    #[gpui::test]
    #[ignore = "pixels: just visual"]
    fn golden_a_rows_menu_over_the_panel(cx: &mut TestAppContext) {
        use crate::visual::pixels::{assert_golden, at_scale, region, shot, with_renderer};
        with_renderer(cx, |cx| {
            let (window, mut cx, _runtime) = crate::app::tests::with_rows(cx, 30);
            opened_with(&window, vec![commit(40), commit(41)], &mut cx);
            at_scale(&mut cx);
            let list = window.read_with(&cx, |v, _| v.tabs[0].list.0.borrow().base_handle.bounds()).unwrap();
            let row_h = crate::metrics::row_h();
            let at = point(list.origin.x + px(700.), list.origin.y + px(row_h * 4.5));
            cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
            cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
            cx.run_until_parked();
            let menu = cx.debug_bounds("menu-level-0").expect("the menu drawn");
            let (x, y) = (list.origin.x.as_f32() + 400., list.origin.y.as_f32() + row_h * 2.);
            let (r, b) =
                ((menu.origin.x + menu.size.width).as_f32() + 40., (menu.origin.y + menu.size.height).as_f32());
            assert_golden("reveal-menu", &region(&shot(&mut cx), (x, y, r - x, b.min(y + 400.) - y)));
        });
    }

    #[gpui::test]
    fn the_menu_key_on_a_selected_panel_row_opens_its_menu_under_it(cx: &mut TestAppContext) {
        use crate::ui::menu;
        let (window, mut cx, _runtime) = crate::app::tests::with_rows(cx, 30);
        opened_with(&window, vec![commit(40), commit(41)], &mut cx);
        let id = format!("{:040}", 41);
        window
            .update(&mut cx, |v, _, cx| {
                v.tabs[0].revealed = Some(id.clone());
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        let list = window.read_with(&cx, |v, _| v.tabs[0].list.0.borrow().base_handle.bounds()).unwrap();
        let row_h = px(crate::metrics::row_h());
        // The panel's second row is the graph's sixth: its bottom, the seventh's top.
        let bottom = list.origin.y + row_h * 6.;
        for key in ["shift-f10", "menu"] {
            cx.simulate_keystrokes(key);
            assert!(cx.update(|_, cx| menu::is_target(&crate::menus::row_target(&id), cx)), "{key}: the row's menu");
            let at = cx.update(|_, cx| menu::last_origin(cx));
            assert!(at.y >= bottom - px(1.) && at.y < bottom + row_h, "{key}: under the row, {at:?}");
            cx.simulate_keystrokes("escape");
            assert!(!cx.update(|_, cx| menu::is_open(cx)));
        }
    }

    /// Graph rows that are commits, the ⋮ row 3 between them; row 1 selected, and the ⋮ row's panel open below it, its
    /// rows the hidden 40, 41 and 42, then the graph's own row 4.
    fn with_hidden(cx: &mut TestAppContext) -> (WindowHandle<GitVolt>, VisualTestContext, tokio::runtime::Runtime) {
        let (window, mut cx, runtime) = crate::app::tests::with_rows(cx, 30);
        window
            .update(&mut cx, |v, _, _| {
                let g = Rc::get_mut(v.tabs[0].graph.as_mut().unwrap()).unwrap();
                for (i, r) in g.rows.iter_mut().enumerate() {
                    if i != 3 {
                        r.kind = gitvolt_graph::NodeKind::Commit;
                    }
                }
                // Selected as a press would, without reading the commit: no read runs here (they'd land off the test's
                // thread), as a compare and a multi-selection read nothing in tests.
                v.tabs[0].selected = Some(1);
            })
            .unwrap();
        opened_with(&window, hidden_rows(), &mut cx);
        (window, cx, runtime)
    }

    fn hidden_rows() -> Vec<crate::model::RowView> {
        vec![commit(40), commit(41), commit(42), commit(4)]
    }

    fn sha(i: usize) -> String {
        format!("{i:040}")
    }

    /// A press on the panel's row `j` (`Some`, `clicks` times) or the graph's row `i`, in the Message column: the details
    /// panel takes the window's right once a row is selected.
    fn press(cx: &mut VisualTestContext, window: &WindowHandle<GitVolt>, at: (Option<usize>, usize), m: Modifiers) {
        let list = window.read_with(cx, |v, _| v.tabs[0].list.0.borrow().base_handle.bounds()).unwrap();
        // Opened below row 3: its first row is the graph's fifth.
        let row = match at.0 {
            Some(j) => 4. + j as f32,
            None => at.1 as f32,
        };
        let position = point(list.origin.x + px(400.), list.origin.y + px(crate::metrics::row_h() * (row + 0.5)));
        let clicks = if at.0.is_some() { at.1 } else { 1 };
        for click_count in 1..=clicks {
            cx.simulate_event(MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers: m,
                click_count,
                first_mouse: false,
            });
            cx.simulate_event(MouseUpEvent { button: MouseButton::Left, position, modifiers: m, click_count });
        }
        cx.run_until_parked();
    }

    fn picks_of(window: &WindowHandle<GitVolt>, cx: &mut VisualTestContext) -> Vec<Spot> {
        window.read_with(cx, |v, _| v.tabs[0].picks.rows.clone()).unwrap()
    }

    use crate::selection::Spot;
    fn hidden(i: usize) -> Spot {
        Spot::Hidden(sha(i).into())
    }

    #[gpui::test]
    fn ctrl_click_on_panel_rows_toggles_them_in_the_selection_and_the_panel_stays(cx: &mut TestAppContext) {
        let (window, mut cx, _runtime) = with_hidden(cx);
        press(&mut cx, &window, (Some(0), 1), Modifiers::control());
        let compare = window.read_with(&cx, |v, _| v.tabs[0].compare.clone()).unwrap();
        assert_eq!(compare, Some(Compare { from: sha(1), to: CompareTo::Commit(sha(40)) }), "the first picked is FROM");
        press(&mut cx, &window, (Some(2), 1), Modifiers::control());
        // The graph's row 4 in the panel is the graph's.
        press(&mut cx, &window, (Some(3), 1), Modifiers::control());
        let (multi, ids, open) = window
            .read_with(&cx, |v, _| (v.tabs[0].multi_ids(), v.tabs[0].selected_ids(), v.tabs[0].reveal.is_some()))
            .unwrap();
        assert_eq!(multi, Some(vec![Spot::Row(1), hidden(40), hidden(42), Spot::Row(4)]), "newest first");
        assert!(open, "the panel stays across the clicks");
        for i in [1, 40, 42, 4] {
            assert!(ids.contains(&sha(i)), "{i} shows as selected");
        }
        press(&mut cx, &window, (Some(0), 1), Modifiers::control());
        assert_eq!(picks_of(&window, &mut cx), vec![Spot::Row(1), hidden(42), Spot::Row(4)], "out again");
        // A Ctrl double click: each press toggles, as on a graph row.
        press(&mut cx, &window, (Some(1), 2), Modifiers::control());
        assert_eq!(picks_of(&window, &mut cx), vec![Spot::Row(1), hidden(42), Spot::Row(4)]);
    }

    #[gpui::test]
    fn shift_click_takes_the_range_in_graph_order_across_hidden_and_shown_commits(cx: &mut TestAppContext) {
        let (window, mut cx, _runtime) = with_hidden(cx);
        press(&mut cx, &window, (Some(1), 1), Modifiers::shift());
        // The ⋮ row is no commit: the range goes around it.
        assert_eq!(picks_of(&window, &mut cx), vec![Spot::Row(1), Spot::Row(2), hidden(40), hidden(41)]);
        // From a hidden anchor (the row Ctrl+clicked last) down to a graph row: the panel's commits in between too.
        press(&mut cx, &window, (Some(2), 1), Modifiers::control());
        press(&mut cx, &window, (None, 12), Modifiers::shift());
        let mut want = vec![hidden(42)];
        want.extend((4..=12).map(Spot::Row));
        assert_eq!(picks_of(&window, &mut cx), want);
    }

    #[gpui::test]
    fn a_right_click_on_a_panel_row_in_a_selection_opens_the_selections_menu(cx: &mut TestAppContext) {
        use crate::ui::menu;
        let (window, mut cx, _runtime) = with_hidden(cx);
        press(&mut cx, &window, (Some(0), 1), Modifiers::control());
        press(&mut cx, &window, (Some(2), 1), Modifiers::control());
        let list = window.read_with(&cx, |v, _| v.tabs[0].list.0.borrow().base_handle.bounds()).unwrap();
        let at = point(list.origin.x + px(400.), list.origin.y + px(crate::metrics::row_h() * 6.5));
        cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
        let shown: Vec<String> = cx.update(|_, cx| {
            assert!(menu::is_open(cx));
            menu::shown(cx)[0].iter().map(|l| l.trim_start_matches('*').to_string()).collect()
        });
        // The same as a right-click on the selection's graph row.
        let graphs = window.update(&mut cx, |v, _, cx| menu::labels(&v.row_menu(1, &cx.weak_entity()))).unwrap();
        let graphs: Vec<&str> = graphs.iter().map(|l| l.split(" [").next().unwrap_or(l)).collect();
        assert!(graphs.iter().any(|l| l.starts_with("Cherry-pick 3 commits")), "the selection's menu: {graphs:?}");
        assert!(graphs.iter().all(|l| shown.iter().any(|s| s == l)), "{graphs:?}: {shown:?}");
        assert!(!shown.iter().any(|s| s == "Create branch here"), "not the commit's own: {shown:?}");
        let picks = picks_of(&window, &mut cx);
        assert_eq!(picks.len(), 3, "a right-click doesn't change the selection");
    }
}
