//! The sidebar's views: the narrow strip, the panels with their rows, and a row's hover card.

use super::model::{
    FlatRow, ItemKind, SectionKind, SideItem, divider_targets, layout_panels, section_key, stash_label,
};
use super::state::{LastPush, PushCache, SideDrag};
use super::{DEFAULT_SIDEBAR_W, FILTER_H, HEADER_H, NARROW_W, ROW_GAP, ROW_H, row_indent};
use crate::app::{GitVolt, Tab, icon};
use crate::model::SHORT_SHA;
use crate::theme;
use crate::ui::controls::clearable;
use crate::ui::menu;
use crate::ui::modal::PanelAt;
use crate::ui::scrollbar::OneAxis;
use crate::ui::tooltip::{Anchor, Placement, tip};
use gpui::prelude::*;
use gpui::*;
use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::rc::Rc;

/// The folded strip: each panel's icon and count; a click opens the sidebar on that panel.
pub(crate) fn narrow_strip(tab: &Tab, cx: &mut Context<GitVolt>) -> AnyElement {
    let toggle = tip(
        format!("Expand sidebar ({})", crate::commands::display_chord("Mod+B")),
        div()
            .id("sidebar-open")
            .flex()
            .flex_none()
            .size(px(22.))
            .items_center()
            .justify_center()
            .rounded_full()
            .bg(theme::panel_bg1())
            .hover(|d| d.bg(theme::hover_row()))
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| this.expand_sidebar(None, cx)))
            .child(icon("chevron-right", 14., theme::text_secondary())),
    );
    let mut strip = div()
        .flex()
        .flex_col()
        .flex_none()
        .items_center()
        .gap(px(4.))
        .w(px(NARROW_W))
        .h_full()
        .pt(px(6.))
        .bg(theme::panel_bg())
        .border_r_1()
        .border_color(theme::section_border())
        .child(toggle);
    for panel in tab.side.panels.iter() {
        let kind = panel.kind;
        strip = strip.child(tip(
            format!("{}: {}", panel_label(tab, kind), panel.matched),
            div()
                .id(("side-strip", kind as usize))
                .flex()
                .flex_col()
                .flex_none()
                .items_center()
                .gap(px(1.))
                .w(px(36.))
                .py(px(4.))
                .rounded(px(4.))
                .cursor_pointer()
                .text_color(theme::text_secondary())
                .hover(|d| d.bg(theme::hover_row()))
                .on_click(cx.listener(move |this, _, _, cx| this.expand_sidebar(Some(kind), cx)))
                .child(icon(kind.icon(), 15., theme::sidebar_icon()))
                .child(
                    div()
                        .text_size(px(10.))
                        .line_height(px(14.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme::count_blue())
                        .child(panel.matched.to_string()),
                ),
        ));
    }
    strip.into_any_element()
}

pub(crate) fn sidebar(this: &GitVolt, body_h: f32, window: &Window, cx: &mut Context<GitVolt>) -> AnyElement {
    let width = this.sidebar_w;
    let weak = cx.weak_entity();
    let tab = this.tabs.get(this.active);
    let mut bar = div()
        .relative()
        .flex()
        .flex_col()
        .flex_none()
        .w(px(width + 1.))
        .h_full()
        .min_h_0()
        .bg(theme::panel_bg())
        .border_r_1()
        .border_color(theme::section_border());
    let collapse = tip(
        format!("Collapse sidebar ({})", crate::commands::display_chord("Mod+B")),
        div()
            .id("sidebar-fold")
            .flex()
            .flex_none()
            .size(px(22.))
            .items_center()
            .justify_center()
            .rounded_full()
            .bg(theme::panel_bg1())
            .hover(|d| d.bg(theme::hover_row()))
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| this.toggle_sidebar(cx)))
            .child(icon("chevron-left", 14., theme::text_secondary())),
    );
    let filter = tab.map(|t| {
        let input = t.side.filter.clone();
        let repo = t.id;
        let clear = cx.weak_entity();
        let clear_input = input.clone();
        clearable(
            "sidebar-filter",
            &input,
            move |_, cx| {
                clear_input.update(cx, |i, cx| i.set_text("", cx));
                clear.update(cx, |v, cx| v.relist_sidebar(repo, cx)).ok();
            },
            window,
            cx,
        )
    });
    bar = bar.child(
        div()
            .flex()
            .flex_none()
            .h(px(FILTER_H))
            .items_center()
            .gap(px(6.))
            .p(px(6.))
            .child(collapse)
            .children(filter)
            .child(crate::presets::preset_button(this, cx)),
    );
    let Some(tab) = tab else { return bar.into_any_element() };
    let panels = tab.side.panels.clone();
    let specs = this.side_specs(&panels);
    let heights = layout_panels((body_h - FILTER_H - 5.).max(0.), &specs);
    let targets = divider_targets(&specs);
    // What's on screen of every open panel: a divider's press makes it their weights, so only its two panels move.
    let shown: Rc<Vec<(SectionKind, f32)>> =
        Rc::new(panels.iter().zip(&heights).filter(|(p, _)| !p.collapsed).map(|(p, h)| (p.kind, *h)).collect());
    let sidebar_right = width + 6.;
    let mut stack = div().relative().flex().flex_col().flex_1().min_h_0().overflow_hidden();
    // The dividers go over every panel (`.sb-divider`'s z-index): where one meets a header or a row, a press there drags.
    let mut dividers = Vec::new();
    let mut bottom = 0.;
    for (p, panel) in panels.iter().enumerate() {
        let kind = panel.kind;
        let height = heights[p];
        let header = div()
            .flex()
            .flex_none()
            .h(px(HEADER_H - 1.))
            .items_center()
            .pr(px(6.))
            .child(
                div()
                    .id(("side-head", p))
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .items_center()
                    .gap(px(6.))
                    .px(px(8.))
                    .cursor_pointer()
                    .hover(|d| d.bg(theme::hover_row()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(tab) = this.tabs.get_mut(this.active) {
                            tab.side.toggle(section_key(kind), cx);
                            this.save_side_prefs(&[], cx);
                        }
                    }))
                    .child(icon(
                        if panel.collapsed { "chevron-right" } else { "chevron-down" },
                        12.,
                        theme::sidebar_icon(),
                    ))
                    .child(icon(kind.icon(), 13., theme::text_secondary()))
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .font_features(crate::glyphs::spacing(0.04))
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text_secondary())
                            .child(panel_label(tab, kind).to_uppercase()),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(theme::count_blue())
                            .child(panel.matched.to_string()),
                    ),
            )
            .when(
                matches!(
                    kind,
                    SectionKind::Remote | SectionKind::Worktrees | SectionKind::Gitflow | SectionKind::Submodules
                ),
                |d| {
                    let (glyph, label) = match kind {
                        SectionKind::Remote => ("plus", "Add remote"),
                        SectionKind::Gitflow => ("plus", "Start a feature, release or hotfix"),
                        SectionKind::Submodules => ("plus", "Add submodule"),
                        _ => ("folder-plus", "Create worktree"),
                    };
                    let button = tip(
                        label,
                        div()
                            .id(("side-add", kind as usize))
                            .flex()
                            .flex_none()
                            .size(px(18.))
                            .items_center()
                            .justify_center()
                            .rounded(px(3.))
                            .cursor_pointer()
                            .hover(|d| d.bg(theme::hover_row()))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                if kind == SectionKind::Remote {
                                    this.open_add_remote(window, cx);
                                } else if kind == SectionKind::Gitflow {
                                    this.open_gitflow_start("feature", window, cx);
                                } else if kind == SectionKind::Submodules {
                                    this.open_add_submodule(window, cx);
                                } else {
                                    let Some(at) = this.tabs.get(this.active).and_then(Tab::head_sha) else {
                                        crate::ui::toast::show(
                                            "Nothing to create a worktree from: this repository has no commits yet",
                                            cx,
                                        );
                                        return;
                                    };
                                    this.open_create_worktree(
                                        serde_json::json!({ "kind": "new", "name": "", "at": at }),
                                        add_button(kind),
                                        window,
                                        cx,
                                    );
                                }
                            }))
                            .child(icon(glyph, 13., theme::text_secondary())),
                    );
                    d.child(crate::ui::anchor(add_key(kind), button))
                },
            )
            .when(kind == SectionKind::Mrs, |d| d.children(crate::forge::section::head_actions(tab, window, cx)))
            .when(kind.nests() && !panel.collapsed, |d| {
                let recent = panel.recent;
                d.child(tip(
                    if recent {
                        "Newest first. Click: directory tree"
                    } else {
                        "Sorted as a directory tree. Click: newest first"
                    },
                    div()
                        .id(("side-sort", p))
                        .flex()
                        .flex_none()
                        .size(px(18.))
                        .items_center()
                        .justify_center()
                        .rounded(px(3.))
                        .cursor_pointer()
                        .hover(|d| d.bg(theme::hover_row()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(tab) = this.tabs.get_mut(this.active) {
                                if !tab.side.recent.remove(&kind) {
                                    tab.side.recent.insert(kind);
                                }
                                tab.side.relist(cx);
                                this.save_side_prefs(&[kind], cx);
                            }
                        }))
                        .child(icon(if recent { "clock" } else { "list-tree" }, 12., theme::text_secondary())),
                ))
            });
        let mut section = div()
            .relative()
            .flex()
            .flex_col()
            .flex_none()
            .h(px(height))
            .min_h_0()
            .border_t_1()
            .border_color(theme::section_border())
            .child(header);
        if !panel.collapsed {
            let ask = (panel.rows.is_empty() && kind == SectionKind::Mrs && !panel.filtering)
                .then(|| crate::forge::section::confirm_view(tab, cx))
                .flatten();
            if let Some(ask) = ask {
                section = section.child(ask);
            } else if panel.rows.is_empty() {
                section =
                    section.child(div().px(px(12.)).py(px(6.)).italic().text_color(theme::text_disabled()).child(
                        if panel.filtering {
                            "No matches".to_string()
                        } else if kind == SectionKind::Mrs {
                            tab.forge.kind.map_or(String::new(), |k| crate::forge::store::empty_text(k, &tab.forge))
                        } else {
                            kind.empty().to_string()
                        },
                    ));
            } else {
                let rows = panels.clone();
                let keys_here = tab.side.keys == Some(kind);
                let cursor = tab.side.cursor.get(&kind).copied().unwrap_or(0);
                let weak = weak.clone();
                let push = this.last_pushes.clone();
                let hidden_folders = this.hidden_folders(
                    kind,
                    panel.rows.iter().filter_map(|r| match r {
                        FlatRow::Folder { key, remote: None, .. } => Some((key.as_str(), folder_prefix(kind, key))),
                        _ => None,
                    }),
                );
                let tab_id = tab.id;
                let list = uniform_list(
                    ("side-list", p),
                    panel.rows.len(),
                    // The rows in view read the tab's forge state where it is, each frame.
                    cx.processor(move |this, range: Range<usize>, window, cx| {
                        let list = &rows[p].rows;
                        let this: &GitVolt = this;
                        let Some(tab) = this.tabs.iter().find(|t| t.id == tab_id) else { return Vec::new() };
                        let marks = RowMarks {
                            main_remote: (tab.forge.target.clone(), tab.forge.target_chosen, tab.forge.kind),
                            lookups: &tab.forge.remote_errors,
                            fetch_errors: &tab.remote_fetch_errors,
                            open_mr: tab.forge.open_mr,
                            host_kinds: crate::forge::section::remote_kinds(tab, &this.profile["hostOverrides"]),
                            owners: &tab.forge.owner_avatars,
                            by_ref: &tab.forge.by_ref,
                            tab: tab.id,
                            hidden_folders: &hidden_folders,
                        };
                        let picked = tab.side.picks.get(&kind).map(|p| super::picks::shown(list, p)).unwrap_or_default();
                        range
                            .map(|i| {
                                // The eye only where hiding does something: not on the trunk or the checked-out branch.
                                let eye = matches!(&list[i], FlatRow::Item { item, .. } if this.side_item_toggle(item).is_some());
                                let naming = tab.name_box.as_ref().filter(|b| {
                                    matches!(&b.place, crate::inline::Place::Side(k, key) if *k == kind && key == list[i].key())
                                });
                                let naming = naming.map(|b| crate::inline::side_element(b, window, cx));
                                side_row(
                                    &list[i],
                                    i,
                                    kind,
                                    keys_here && cursor == i,
                                    picked.contains(&i),
                                    eye,
                                    naming,
                                    sidebar_right,
                                    &weak,
                                    &push,
                                    &tab.pending,
                                    &marks,
                                    cx,
                                )
                            })
                            .collect()
                    }),
                )
                .with_sizing_behavior(ListSizingBehavior::Auto)
                .when_some(tab.side.scroll.get(&kind), |list, handle| list.track_scroll(handle))
                .one_axis()
                .flex_1()
                .min_w_0()
                .min_h_0();
                // Chromium's lane takes its width from the rows.
                let lane = tab
                    .side
                    .scroll
                    .get(&kind)
                    .map(|h| crate::ui::scrollbar::vertical(("side-bar", p), &h.0.borrow().base_handle));
                section = section.child(div().flex().flex_1().min_h_0().child(list).children(lane));
            }
        }
        bottom += height;
        if let Some(j) = targets[p] {
            let (up_h, low_h) = (heights[p], heights[j]);
            let shown = shown.clone();
            let dragged = matches!(this.side_drag, SideDrag::Divider { upper, .. } if upper == p);
            dividers.push(crate::ui::tooltip::resize_tip(
                div()
                    .id(("side-divider", p))
                    .debug_selector(move || format!("side-divider-{p}"))
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(bottom - 3.))
                    .h(px(6.))
                    .block_mouse_except_scroll()
                    .cursor(CursorStyle::ResizeUpDown)
                    .hover(|d| d.bg(theme::resize_edge()))
                    .when(dragged, |d| d.bg(theme::resize_edge()))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.side_weights.extend(shown.iter().copied());
                            if e.click_count == 2 {
                                // A double click evens these two out again.
                                let upper = ((up_h + low_h) / 2.).round();
                                if let Some(tab) = this.tabs.get(this.active) {
                                    let (a, b) = (tab.side.panels[p].kind, tab.side.panels[j].kind);
                                    this.side_weights.insert(a, upper);
                                    this.side_weights.insert(b, up_h + low_h - upper);
                                    this.save_layout();
                                    cx.notify();
                                }
                                return;
                            }
                            this.side_drag =
                                SideDrag::Divider { y: e.position.y.as_f32(), upper: p, lower: j, up_h, low_h };
                            cx.notify();
                        }),
                    ),
            ));
        }
        stack = stack.child(section);
    }
    bar = bar.child(stack.children(dividers));
    bar.child(crate::ui::tooltip::resize_tip(
        div()
            .id("side-resize")
            .absolute()
            .top_0()
            .bottom_0()
            .right(px(-3.))
            .w(px(6.))
            .cursor(CursorStyle::ResizeLeftRight)
            .hover(|d| d.bg(theme::resize_edge()))
            .when(matches!(this.side_drag, SideDrag::Width { .. }), |d| d.bg(theme::resize_edge()))
            .track_focus(&this.edge_focus[0])
            .focus_visible(|d| d.bg(theme::resize_edge()))
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                if this.edge_key(crate::sidebar::Edge::Sidebar, &e.keystroke, cx) {
                    cx.stop_propagation();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    window.focus(&this.edge_focus[0], cx);
                    if e.click_count == 2 {
                        this.sidebar_w = DEFAULT_SIDEBAR_W;
                        this.save_layout();
                        cx.notify();
                        return;
                    }
                    this.side_drag = SideDrag::Width { x: e.position.x.as_f32(), w: width };
                }),
            ),
    ))
    .into_any_element()
}

/// A branch or tag folder's prefix (`deployed-commit/`), what hiding it picks; a remote's name left out.
pub(super) fn folder_prefix(kind: SectionKind, key: &str) -> String {
    let path = key.split_once(':').map_or(key, |x| x.1);
    let path = if kind == SectionKind::Remote { path.split_once('/').map_or("", |x| x.1) } else { path };
    format!("{path}/")
}

/// What a row needs from the tab's forge state.
struct RowMarks<'a> {
    main_remote: (Option<String>, bool, Option<gitvolt_core::forge::ForgeKind>),
    lookups: &'a HashMap<String, String>,
    open_mr: Option<u64>,
    host_kinds: HashMap<String, gitvolt_core::forge::ForgeKind>,
    owners: &'a HashMap<String, String>,
    /// The remotes whose last fetch failed: why, and when.
    fetch_errors: &'a HashMap<String, (String, i64)>,
    by_ref: &'a BTreeMap<String, gitvolt_core::forge::types::ForgeMr>,
    tab: u32,
    /// The folder rows the open preset hides (`.sb-row.is-hidden`), by their keys.
    hidden_folders: &'a std::collections::HashSet<String>,
}

fn add_key(kind: SectionKind) -> SharedString {
    format!("side-add:{}", kind.key()).into()
}

/// A section's + as the place its form's panel opens at.
pub(crate) fn add_button(kind: SectionKind) -> PanelAt {
    PanelAt::Control(add_key(kind))
}

fn panel_label(tab: &Tab, kind: SectionKind) -> &'static str {
    match (kind, tab.forge.kind) {
        (SectionKind::Mrs, Some(k)) => crate::forge::text::mr_section_label(k),
        _ => kind.label(),
    }
}

#[allow(clippy::too_many_arguments)]
fn side_row(
    row: &FlatRow,
    i: usize,
    kind: SectionKind,
    on_key: bool,
    picked: bool,
    eye: bool,
    naming: Option<AnyElement>,
    sidebar_right: f32,
    this: &WeakEntity<GitVolt>,
    push: &PushCache,
    pending: &HashMap<String, &'static str>,
    marks: &RowMarks,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    let base = div()
        .id(i)
        .role(Role::TreeItem)
        .relative()
        .flex()
        .w_full()
        .h(px(ROW_H))
        .items_center()
        .gap(px(ROW_GAP))
        .pr(px(8.))
        .whitespace_nowrap();
    let outlined = on_key || menu::is_target(row.key(), cx);
    let outline = |d: Stateful<Div>| d.when(outlined, |d| d.child(crate::ui::outline()));
    match row {
        FlatRow::Folder { key, name, depth, collapsed, remote } => {
            let (toggle_key, menu_key, remote) = (key.clone(), key.clone(), remote.clone());
            let marks_remote = remote.clone();
            let is_remote = remote.is_some();
            let folder_hidden = marks.hidden_folders.contains(key);
            let weak = this.clone();
            outline(base)
                .pl(px(row_indent(*depth)))
                .hover(|d| d.bg(theme::hover_row()))
                .when(picked, |d| d.bg(theme::selected_row()).text_color(theme::text_selected()))
                .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                    if this.pick_click(kind, i, e.modifiers().into(), cx) {
                        return;
                    }
                    // `altClickFolder`: Alt hides or shows what's under it, and doesn't fold it.
                    if e.modifiers().alt && !is_remote {
                        let prefix = folder_prefix(kind, &toggle_key);
                        let hidden = this.folder_looks_hidden(kind, &prefix);
                        this.pick_view_folder(prefix, kind == SectionKind::Tags, hidden, cx);
                        return;
                    }
                    this.plain_pick(kind, &toggle_key);
                    if let Some(tab) = this.tabs.get_mut(this.active) {
                        tab.side.cursor.insert(kind, i);
                        tab.side.keys = Some(kind);
                        tab.side.toggle(toggle_key.clone(), cx);
                        this.save_side_prefs(&[], cx);
                    }
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                        let row = FlatRow::Folder {
                            key: menu_key.clone(),
                            name: String::new(),
                            depth: 0,
                            collapsed: false,
                            remote: remote.clone(),
                        };
                        let rows = this.side_row_menu(kind, i, &row, &weak, cx);
                        menu::open_context_for(menu_key.clone(), rows, e.position, window, cx);
                    }),
                )
                .child(match &marks_remote {
                    Some(r) => crate::forge::section::remote_icon(
                        r,
                        marks.host_kinds.get(r).copied(),
                        marks.owners.get(r).map(String::as_str),
                        13.,
                    ),
                    None if folder_hidden => icon("eye-off", 13., theme::text_disabled()).into_any_element(),
                    None => icon(if *collapsed { "folder" } else { "folder-open" }, 13., theme::sidebar_icon())
                        .into_any_element(),
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .when(folder_hidden, |d| d.text_color(theme::text_disabled()))
                        .child(name.clone()),
                )
                .when_some(marks_remote.as_ref().and_then(|r| marks.fetch_errors.get(r)), |d, (reason, at)| {
                    d.child(fetch_warning(reason, *at))
                })
                .when_some(
                    marks_remote
                        .as_ref()
                        .filter(|r| Some(*r) == marks.main_remote.0.as_ref() && kind == SectionKind::Remote),
                    |d, r| d.child(crate::forge::section::main_chip(r, marks.main_remote.2, marks.main_remote.1)),
                )
                .when_some(marks_remote.as_ref().and_then(|r| marks.lookups.get(r)), |d, why| {
                    d.child(crate::forge::section::lookup_warning(why))
                })
                .into_any_element()
        }
        FlatRow::Item { key, item, label, depth } => {
            let head = matches!(
                item.kind,
                ItemKind::Local { is_head: true, .. } | ItemKind::Worktree { is_current: true, .. }
            );
            let target = item.target.clone();
            let (weak, menu_item, menu_key, click_key) = (this.clone(), item.clone(), key.clone(), key.clone());
            let hover_item = item.clone();
            let dbl_item = item.clone();
            let alt_item = item.clone();
            let hidden = item.state.as_deref() == Some("hidden");
            let eye_item = item.clone();
            let eye_group: SharedString = format!("side-eye-{i}").into();
            let running = match &item.kind {
                ItemKind::Local { full, .. } | ItemKind::Remote { full, .. } => pending.contains_key(full),
                _ => false,
            };
            let glyph: AnyElement = match &item.kind {
                _ if running => {
                    crate::commit_box::spinner(("side-spin", i), 13., theme::text_secondary()).into_any_element()
                }
                ItemKind::Local { is_head: true, .. } => div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(px(15.))
                    .mx(px(-1.))
                    .rounded(px(3.))
                    .bg(theme::checked_out())
                    .child(icon("check", 11., theme::text_on_accent()))
                    .into_any_element(),
                ItemKind::Local { .. } | ItemKind::Remote { .. } => {
                    icon("git-branch", 13., theme::sidebar_icon()).into_any_element()
                }
                ItemKind::Worktree { is_main: true, .. } => {
                    icon("house", 13., theme::sidebar_icon()).into_any_element()
                }
                ItemKind::Worktree { .. } => icon("tree-pine", 13., theme::sidebar_icon()).into_any_element(),
                ItemKind::Stash { .. } => icon("archive", 13., theme::sidebar_icon()).into_any_element(),
                ItemKind::Tag { .. } => icon("tag", 13., theme::sidebar_icon()).into_any_element(),
                ItemKind::Submodule { .. } => icon("boxes", 13., theme::sidebar_icon()).into_any_element(),
                ItemKind::Mr { mr, .. } => crate::forge::section::state_icon(mr.state, 13.),
            };
            // Being renamed: the box in the name's place, the row's own presses and card gone meanwhile.
            if let Some(name) = naming {
                let row = base
                    .pl(px(row_indent(*depth)))
                    .cursor_default()
                    .when(head, |d| d.bg(theme::checked_out_row()))
                    .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
                    .child(glyph)
                    .child(name);
                return crate::ui::anchor(format!("side:{key}"), row).into_any_element();
            }
            // A branch or tag row's leading icon: an eye-off while the preset hides it; on hover, a button that hides or shows it.
            let can_eye = !running && eye;
            let glyph: AnyElement = if can_eye {
                let rest: AnyElement =
                    if hidden { icon("eye-off", 13., theme::text_disabled()).into_any_element() } else { glyph };
                tip(
                    if hidden { "Show in the graph" } else { "Hide from the graph" },
                    div()
                        .id(("side-eye", i))
                        .cursor_pointer()
                        .relative()
                        .flex_none()
                        .size(px(13.))
                        .rounded(px(3.))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.toggle_side_item(&eye_item, cx);
                        }))
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .group_hover(eye_group.clone(), |d| d.invisible())
                                .child(rest),
                        )
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .invisible()
                                .group_hover(eye_group.clone(), |d| d.visible())
                                .child(icon(if hidden { "eye" } else { "eye-off" }, 13., theme::text_selected())),
                        ),
                )
                .into_any_element()
            } else {
                glyph
            };
            let label_el = match &item.kind {
                ItemKind::Stash { index, .. } => {
                    let (text, branch) = stash_label(label);
                    let el = div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .child(div().min_w_0().truncate().child(text))
                        .when_some(branch, |d, b| {
                            d.child(
                                div()
                                    .flex_none()
                                    .ml(px(4.))
                                    .text_size(px(11.))
                                    .text_color(theme::text_secondary())
                                    .child(b),
                            )
                        });
                    tip(format!("stash@{{{index}}}"), el).into_any_element()
                }
                _ => div().flex_1().min_w_0().truncate().child(label.clone()).into_any_element(),
            };
            // An upstream with another branch name, before the name (`UpstreamWarning`).
            let warn = match &item.kind {
                ItemKind::Local { mismatch: Some(upstream), .. } => Some(upstream_warning(&item.name, upstream, 13.)),
                _ => None,
            };
            let ab = match &item.kind {
                ItemKind::Local { ahead, behind, .. } if *ahead > 0 || *behind > 0 => Some(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(6.))
                        .text_size(px(11.))
                        .text_color(theme::text_secondary())
                        .child(div().flex().items_center().gap(px(1.)).child(ahead.to_string()).child(icon(
                            "arrow-up",
                            11.,
                            theme::text_secondary(),
                        )))
                        .child(div().flex().items_center().gap(px(1.)).child(behind.to_string()).child(icon(
                            "arrow-down",
                            11.,
                            theme::text_secondary(),
                        ))),
                ),
                _ => None,
            };
            let state = match &item.kind {
                ItemKind::Submodule { status, .. } if status != "current" => {
                    Some(crate::submodules::status_text(status))
                }
                _ => None,
            };
            let submodule = matches!(item.kind, ItemKind::Submodule { .. });
            let mr_number = match &item.kind {
                ItemKind::Mr { mr, .. } => Some(mr.number),
                _ => None,
            };
            let tab_id = marks.tab;
            let selected_mr = mr_number.is_some() && mr_number == marks.open_mr;
            let trailing =
                crate::forge::section::row_trailing(&item.kind, tab_id, marks.main_remote.2, marks.by_ref, cx);
            let body = outline(base)
                .pl(px(row_indent(*depth)))
                .when(selected_mr || picked, |d| d.bg(theme::selected_row()).text_color(theme::text_selected()))
                .when(head, |d| {
                    d.bg(theme::checked_out_row()).text_color(theme::text_selected()).font_weight(FontWeight::SEMIBOLD)
                })
                .when(!head, |d| d.hover(|d| d.bg(theme::hover_row())))
                .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                    // Alt+click hides or shows a branch or tag, and doesn't select (`altClickBranch`). Here, not on the
                    // press: a press's stop doesn't keep the click from coming.
                    if e.modifiers().alt
                        && matches!(
                            alt_item.kind,
                            ItemKind::Local { .. } | ItemKind::Remote { .. } | ItemKind::Tag { .. }
                        )
                    {
                        this.toggle_side_item(&alt_item, cx);
                        return;
                    }
                    if this.pick_click(kind, i, e.modifiers().into(), cx) {
                        return;
                    }
                    this.plain_pick(kind, &click_key);
                    if let Some(tab) = this.tabs.get_mut(this.active) {
                        tab.side.cursor.insert(kind, i);
                        tab.side.keys = Some(kind);
                    }
                    if let Some(n) = mr_number {
                        this.forge_open_mr(tab_id, n, cx);
                        return;
                    }
                    // A submodule has no commit here to go to: a click only selects it.
                    if submodule {
                        cx.notify();
                        return;
                    }
                    this.jump_to(target.clone(), cx);
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener({
                        let item = dbl_item.clone();
                        move |this, e: &MouseDownEvent, _, cx| {
                            if e.click_count == 2 {
                                this.side_double_click(&item, cx);
                            }
                        }
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                        crate::ui::tooltip::hide(cx);
                        let row = FlatRow::Item {
                            key: menu_key.clone(),
                            item: menu_item.clone(),
                            depth: 0,
                            label: String::new(),
                        };
                        let rows = this.side_row_menu(kind, i, &row, &weak, cx);
                        menu::open_context_for(menu_key.clone(), rows, e.position, window, cx);
                    }),
                )
                .when(hidden, |d| d.text_color(theme::text_disabled()))
                .child(glyph)
                .children(warn)
                .child(label_el)
                .children(ab)
                .children(trailing)
                .when_some(state, |d, s| {
                    d.child(
                        div()
                            .flex_none()
                            .ml_auto()
                            .pl(px(6.))
                            .text_size(px(11.))
                            .text_color(theme::text_secondary())
                            .child(s),
                    )
                })
                .when(item.state.as_deref() == Some("folded"), |d| {
                    d.child(
                        div()
                            .flex_none()
                            .ml_auto()
                            .pl(px(6.))
                            .text_size(px(11.))
                            .text_color(theme::text_secondary())
                            .child("folded"),
                    )
                });
            let (card_this, card_push) = (this.clone(), push.clone());
            Anchor::new(body)
                .key(format!("side:{key}"))
                .card(format!("side:{key}"), move |window, cx| {
                    hover_card(&hover_item, tab_id, &card_push, &card_this, window, cx)
                })
                .placement(Placement::BesideAt(sidebar_right))
                .into_any_element()
        }
    }
}

/// The warning on a local branch whose upstream has another branch name (`branches/UpstreamWarning.tsx`), its tooltip at once.
pub(crate) fn upstream_warning(branch: &str, upstream: &str, size: f32) -> AnyElement {
    tip(
        format!("Tracks {upstream}, not a branch named {branch}. That's often a mistake."),
        div().flex().flex_none().child(icon("triangle-alert", size, theme::orange())),
    )
    .into_any_element()
}

/// The triangle after a remote whose last fetch failed (`RemoteFetchWarning.tsx`), until its next fetch works.
fn fetch_warning(reason: &str, at: i64) -> AnyElement {
    tip(
        fetch_failed_tip(reason, at, crate::format::now()),
        div().flex().flex_none().child(icon("triangle-alert", 13., theme::orange())),
    )
    .into_any_element()
}

pub(super) fn fetch_failed_tip(reason: &str, at: i64, now: f64) -> String {
    format!("Last fetch failed: {reason} ({})", crate::format::relative_time(at, now))
}

/// `sidebar/HoverCard.tsx`: shows at once; only "Last push" waits on the core.
fn hover_card(
    item: &SideItem,
    tab: u32,
    push: &PushCache,
    this: &WeakEntity<GitVolt>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let shell = div()
        .flex()
        .flex_col()
        .flex_none()
        .w(px(300.))
        .px(px(12.))
        .py(px(10.))
        .bg(theme::panel_bg1())
        .border_1()
        .border_color(theme::section_border())
        .rounded(px(6.))
        .shadow(crate::ui::shadow(theme::shadow_popup(), 6., 20.))
        .text_color(theme::text_normal());
    let name = |t: &str| {
        div()
            .mb(px(4.))
            .truncate()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme::text_selected())
            .child(t.to_string())
    };
    let summary = |t: String| div().mb(px(4.)).child(t);
    let meta = |t: String| div().text_size(px(11.)).text_color(theme::text_secondary()).child(t);
    let short = |s: &str| s.chars().take(SHORT_SHA).collect::<String>();
    let card = match &item.kind {
        ItemKind::Mr { mr, forge } => {
            shell.child(crate::forge::card::mr_card_live(tab, *forge, mr, Some("Click to open"), this, cx))
        }
        ItemKind::Worktree { path, branch, head, is_main, is_current } => {
            let state =
                [if *is_main { "Main checkout" } else { "Linked worktree" }, if *is_current { "current" } else { "" }]
                    .iter()
                    .filter(|s| !s.is_empty())
                    .copied()
                    .collect::<Vec<_>>()
                    .join(" · ");
            shell
                .child(name(&item.name))
                // A remote tab's path is under that machine's home, if any, not this one's.
                .child(summary(if crate::app::core_repo(tab) >= crate::backend::REMOTE_REPOS {
                    path.clone()
                } else {
                    tilde(path)
                }))
                .child(meta(match (branch, head) {
                    (Some(b), _) => format!("Branch: {b}"),
                    (None, Some(h)) => format!("Detached at {}", short(h)),
                    (None, None) => "Detached".to_string(),
                }))
                .when_some(head.as_ref().filter(|_| branch.is_some()), |d, h| {
                    d.child(meta(format!("HEAD {}", short(h))))
                })
                .child(meta(state))
        }
        ItemKind::Submodule { url, recorded, head, branch, status, real_name } => shell
            .child(name(&item.name))
            .when_some(url.clone(), |d, u| d.child(summary(u)))
            .when(real_name != &item.name, |d| d.child(meta(format!("Name: {real_name}"))))
            .child(meta(format!("Recorded: {}", short(recorded))))
            .when_some(head.clone(), |d, h| {
                d.child(meta(format!(
                    "Checked out: {}{}",
                    branch.as_ref().map_or(String::new(), |b| format!("{b} at ")),
                    short(&h)
                )))
            })
            .child(meta(crate::submodules::card_state(status).to_string())),
        // The graph chip's own tip (`TagTip`).
        ItemKind::Tag { annotation } => shell.child(name(&item.name)).child(
            div()
                .mb(px(4.))
                .child(crate::table::tag_tip(annotation.as_ref(), item.target.as_deref().unwrap_or_default())),
        ),
        ItemKind::Local { .. } | ItemKind::Remote { .. } | ItemKind::Stash { .. } => {
            let mr_block = match &item.kind {
                ItemKind::Local { upstream, .. } => {
                    crate::forge::card::branch_mr_block(tab, upstream.as_deref(), this, cx)
                }
                _ => None,
            };
            let (text, author) = match &item.kind {
                ItemKind::Local { summary, author, .. } | ItemKind::Remote { summary, author, .. } => {
                    (summary.clone(), author.clone())
                }
                ItemKind::Stash { message, .. } => (message.clone(), String::new()),
                _ => (String::new(), String::new()),
            };
            let when = if item.time != 0 {
                crate::format::relative_time(item.time, crate::format::now())
            } else {
                String::new()
            };
            let who = if author.is_empty() { when } else { format!("{author} · {when}") };
            let remote_ref = match &item.kind {
                ItemKind::Local { upstream, .. } => upstream.clone(),
                ItemKind::Remote { full, .. } => Some(full.clone()),
                _ => None,
            };
            let vs = match &item.kind {
                ItemKind::Local { upstream: Some(u), gone: true, .. } => Some({
                    let _ = u;
                    "Upstream is gone".to_string()
                }),
                ItemKind::Local { upstream: Some(u), ahead, behind, .. } => {
                    Some(format!("{ahead}↑ {behind}↓ vs {}", u.trim_start_matches("refs/remotes/")))
                }
                _ => None,
            };
            let last = remote_ref.map(|r| last_push_line(tab, &r, push, this, window, cx));
            shell
                .child(name(&item.name))
                .when(!text.is_empty(), |d| d.child(summary(text)))
                .child(meta(who))
                .when_some(vs, |d, v| d.child(meta(v)))
                .when_some(last, |d, l| d.child(meta(l)))
                .children(mr_block)
        }
    };
    card.into_any_element()
}

/// `tildePath`: `path` with the home folder written `~`, as a shell shows it. Windows paths stay whole: `~` isn't how
/// Explorer or cmd write them.
pub(crate) fn tilde(path: &str) -> String {
    tilde_in(path, gitvolt_core::paths::home_dir().as_deref().and_then(std::path::Path::to_str))
}

pub(super) fn tilde_in(path: &str, home: Option<&str>) -> String {
    let windows =
        path.starts_with(r"\\") || (path.as_bytes().get(1) == Some(&b':') && path.as_bytes()[0].is_ascii_alphabetic());
    let Some(home) = home.map(|h| h.trim_end_matches('/')).filter(|h| !h.is_empty() && !windows) else {
        return path.to_string();
    };
    match path.strip_prefix(home) {
        Some("" | "/") => "~".to_string(),
        Some(rest) if rest.starts_with('/') => format!("~{rest}"),
        _ => path.to_string(),
    }
}

/// "Last push: 3 days ago", asked for once per repository and ref (`lastPushCache.ts`); "Loading…" meanwhile.
fn last_push_line(
    repo: u32,
    remote_ref: &str,
    push: &PushCache,
    this: &WeakEntity<GitVolt>,
    window: &mut Window,
    cx: &mut App,
) -> String {
    let key = crate::sidebar::push_key(repo, remote_ref);
    let shown = crate::ui::tooltip::generation(cx);
    let known = push.borrow().get(&key).cloned();
    match known {
        Some(LastPush::Loading) => "Loading…".to_string(),
        Some(LastPush::Failed(g)) if g == shown => "Never seen on the remote".to_string(),
        Some(LastPush::Known(v)) if v.is_null() => "Never seen on the remote".to_string(),
        None | Some(LastPush::Failed(_)) => {
            push.borrow_mut().insert(key.clone(), LastPush::Loading);
            let (this, push, r) = (this.clone(), push.clone(), remote_ref.to_string());
            // Asked a frame later, and only if the card's still up: a row the pointer swept past never asks (`HoverCard.tsx`).
            window.on_next_frame(move |_, cx| {
                if crate::ui::tooltip::generation(cx) == shown {
                    this.update(cx, |v, cx| v.read_last_push(repo, r, shown, cx)).ok();
                } else if push.borrow().get(&key) == Some(&LastPush::Loading) {
                    push.borrow_mut().remove(&key);
                }
            });
            "Loading…".to_string()
        }
        Some(LastPush::Known(v)) => {
            let time = crate::format::relative_time(v["time"].as_i64().unwrap_or(0), crate::format::now());
            if v["kind"].as_str() == Some("push") {
                format!("Last push: {time}")
            } else {
                format!("Last seen on remote: {time}")
            }
        }
    }
}
