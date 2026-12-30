//! The Open page's Groups tab (`ui/src/open/RepoGroups.tsx`).

use super::actions::{open_all_text, row_anchor};
use super::naming::{Named, Place, name_box, naming_row, opened_for};
use super::{GroupRow, group_rows, groups_of, new_color, repo_count, set_all_open, set_repo_in_group};
use crate::app::{GitVolt, icon};
use crate::open::view::{dim, filter_box, icon_btn, open_btn, section_box, stop, stop_of};
use crate::theme;
use crate::ui::input::TextInput;
use crate::ui::menu;
use crate::ui::tooltip::tip;
use gitvolt_core::settings::RepoGroup;
use gpui::prelude::*;
use gpui::*;

const ROW_H: f32 = 26.;
/// A tree row's indent for each level.
const INDENT: f32 = 16.;

/// The page's Groups tab: a row of its filter and buttons, over the tree.
pub(in crate::open) fn groups_view(
    this: &mut GitVolt,
    id: u32,
    window: &Window,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    let groups = groups_of(&this.profile);
    let opened = opened_for(&this.profile, this.open_tab(id).and_then(|s| s.naming.as_ref()));
    let weak = cx.weak_entity();
    let Some(screen) = this.open_tab_mut(id) else { return div().into_any_element() };
    let filter = screen.groups_filter.clone();
    let rows = group_rows(&groups, &opened, filter.read(cx).text());
    let at = rows.iter().position(|r| Some(r.key()) == screen.groups_row.as_deref()).unwrap_or(0);
    let place = screen.naming.as_ref().and_then(|n| n.place(&rows));
    if place.is_none() {
        screen.naming = None;
    }
    let naming = place.zip(screen.naming.as_ref().map(|n| n.input.clone()));
    let tree = stop(&mut screen.focus, "groups".into(), cx);
    let new_stop = stop(&mut screen.focus, "groups-new".into(), cx);
    let fold_stops = ["groups-collapse", "groups-expand"].map(|s| stop(&mut screen.focus, s.into(), cx));
    let scroll = screen.groups_scroll.clone();
    let on_tree = tree.is_focused(window);

    let w = weak.clone();
    let first = if groups.is_empty() {
        div()
            .text_color(theme::text_secondary())
            .child("Group repositories your way: one can be in several groups, and groups can hold groups.")
            .into_any_element()
    } else {
        filter_box("open-groups-filter", &filter, window, cx)
    };
    let new_button = open_btn("open-new-group", false, true)
        .child(icon("folder-plus", 14., theme::text_selected()))
        .child("New group")
        .role(Role::Button)
        .aria_label("New group")
        .on_click(cx.listener(move |v, _, window, cx| v.start_naming(id, Named::New { parent: None }, window, cx)));
    let new_button = stop_of(new_button, &new_stop, move |window, cx| {
        w.update(cx, |v, cx| v.start_naming(id, Named::New { parent: None }, window, cx)).ok();
    });
    let mut head =
        div().flex().flex_none().items_center().gap(px(8.)).mt(px(6.)).child(div().flex_1().min_w_0().child(first));
    if !groups.is_empty() {
        let folds = [
            ("open-collapse-groups", "Collapse all", "Collapse every group", "chevrons-down-up", false),
            ("open-expand-groups", "Expand all", "Expand every group", "chevrons-up-down", true),
        ];
        for ((key, label, text, glyph, to), fold_stop) in folds.into_iter().zip(&fold_stops) {
            let fold = move |v: &mut GitVolt, cx: &mut Context<GitVolt>| {
                v.update_profile(move |p| set_all_open(p, to), cx);
            };
            let w = weak.clone();
            // Its icon alone, in a square.
            let button = open_btn(key, false, true)
                .px(px(7.))
                .child(icon(glyph, 14., theme::text_selected()))
                .role(Role::Button)
                .aria_label(label)
                .on_click(cx.listener(move |v, _, _, cx| fold(v, cx)));
            let button = stop_of(button, fold_stop, move |_, cx| {
                w.update(cx, fold).ok();
            });
            head = head.child(tip(text, crate::ui::anchor(key, button)));
        }
    }
    let head = head.child(tip("Make a group of repositories", crate::ui::anchor("open-new-group", new_button)));

    let boxed = section_box("open-box-groups").child(head);
    let (new_at, new_row) = match &naming {
        Some((Place::New { at, depth }, input)) => {
            (*at, Some(new_group_row(id, *depth, new_color(&groups), input, cx)))
        }
        _ => (0, None),
    };
    if groups.is_empty() {
        return boxed.flex_none().children(new_row.map(|r| div().mt(px(8.)).child(r))).into_any_element();
    }
    let row = |(i, r): (usize, &GroupRow)| {
        let changes = this.group_changes.of(r);
        let name = naming.as_ref().filter(|(p, _)| matches!(p, Place::Name { at } if *at == i)).map(|(_, input)| input);
        tree_row(id, i, r, changes, name, on_tree && i == at, cx)
    };
    let mut rows: Vec<AnyElement> = rows.iter().enumerate().map(row).collect();
    if let Some(row) = new_row {
        rows.insert(new_at, row);
    }
    let empty = rows.is_empty();
    let mut list = div()
        .id("open-groups-list")
        .flex_1()
        .min_h_0()
        .mt(px(8.))
        .overflow_y_scroll()
        .restrict_scroll_to_axis()
        .track_scroll(&scroll);
    if empty {
        list = list.child(div().text_color(dim()).child("No group or repository matches."));
    } else {
        // ↑ and ↓ are bindings (the graph's), which come before any key listener.
        let arrow = |key: &'static str| Keystroke::parse(key).expect("a key");
        list = list
            .role(Role::Tree)
            .aria_label("Groups")
            .track_focus(&tree)
            .on_action(cx.listener(move |this, _: &crate::app::SelectNext, window, cx| {
                this.groups_key(id, &arrow("down"), window, cx);
            }))
            .on_action(cx.listener(move |this, _: &crate::app::SelectPrevious, window, cx| {
                this.groups_key(id, &arrow("up"), window, cx);
            }))
            .on_key_down(cx.listener(move |this, e: &KeyDownEvent, window, cx| {
                if this.groups_key(id, &e.keystroke, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .children(rows);
    }
    boxed.flex_1().min_h_0().child(list).into_any_element()
}

/// A group's +: the repositories in it, to choose from; with its words while there are none.
fn add_button(
    tab: u32,
    i: usize,
    group: &RepoGroup,
    empty: bool,
    cx: &mut Context<GitVolt>,
) -> impl IntoElement + use<> {
    let key: SharedString = format!("open-add-repos:{}", group.id).into();
    let (id, name, opener) = (group.id.clone(), &group.name, key.clone());
    let button = icon_btn(("open-add-repos", i), "plus", 13.)
        .items_center()
        .gap(px(4.))
        .when(empty, |d| d.text_size(px(12.)).text_color(theme::text_secondary()).child("Add repositories"))
        .role(Role::Button)
        .aria_label(format!("Add repositories to {name}"))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, window, cx| {
                // Not the row's click, which folds the group.
                cx.stop_propagation();
                let at = crate::ui::Ui::get(cx).anchor(&opener).unwrap_or_default();
                this.choose_repos(tab, &id, (Some(opener.clone()), at), window, cx);
            }),
        );
    tip(format!("Choose the repositories in {name}"), crate::ui::anchor(key, button))
}

/// A row's box, `depth` deep.
fn row_box(id: impl Into<ElementId>, depth: usize) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::TreeItem)
        .group("open-group-row")
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .h(px(ROW_H))
        .pl(px(6. + (depth - 1) as f32 * INDENT))
        .pr(px(2.))
        .rounded(px(4.))
        .whitespace_nowrap()
}

fn dot(color: &str) -> Div {
    div().flex_none().size(px(8.)).rounded_full().bg(theme::tag_group(color))
}

/// The row of a group being made, its name in `input`.
fn new_group_row(
    id: u32,
    depth: usize,
    color: &str,
    input: &Entity<TextInput>,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    let row = row_box("open-group-new-row", depth)
        .aria_label("New group")
        .child(icon("chevron-down", 14., theme::sidebar_icon()))
        .child(dot(color))
        .child(name_box(input));
    naming_row(id, row, cx)
}

/// `name`: the box over its name, while it's being renamed.
fn tree_row(
    id: u32,
    i: usize,
    row: &GroupRow,
    changes: Option<AnyElement>,
    name: Option<&Entity<TextInput>>,
    on_key: bool,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    let key = row.key().to_string();
    let (click, target) = (key.clone(), key.clone());
    let base = row_box(("open-group-row", i), row.depth());
    let base = match name {
        Some(_) => base,
        None => base
            .cursor_pointer()
            .hover(|d| d.bg(theme::hover_row()))
            .when(on_key || menu::is_target(&key, cx), |d| d.child(crate::ui::outline().rounded(px(4.))))
            .on_click(cx.listener(move |this, _, _, cx| this.activate_group_row(id, &click, cx)))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    this.open_row_menu(id, &target, e.position, window, cx);
                }),
            ),
    };
    let glyph = |name: &'static str, size: f32| {
        icon(name, size, theme::sidebar_icon()).group_hover("open-group-row", |s| s.text_color(theme::text_normal()))
    };
    let row = match row {
        GroupRow::Group { group, open, opens, .. } => base
            .aria_label(group.name.clone())
            .aria_expanded(*open)
            .child(glyph(if *open { "chevron-down" } else { "chevron-right" }, 14.))
            .child(dot(&group.color))
            .child(match name {
                Some(input) => name_box(input).into_any_element(),
                None => {
                    let name = group.name.clone();
                    div().min_w_0().truncate().text_color(theme::text_selected()).child(name).into_any_element()
                }
            })
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .ml_auto()
                    // Apart from the number of repositories after them.
                    .children(changes.map(|c| div().pr(px(6.)).child(c)))
                    .when(!opens.is_empty(), |d| {
                        let (gid, key) = (group.id.clone(), format!("open-all:{}", group.id));
                        let open = icon_btn(("open-all", i), "folder-open", 13.)
                            .role(Role::Button)
                            .aria_label(format!("Open all in {}", group.name))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.open_group(id, &gid, cx);
                            }));
                        d.child(
                            div().pr(px(6.)).text_size(px(11.)).text_color(dim()).child(repo_count(opens).to_string()),
                        )
                        .child(tip(open_all_text(&group.name, opens), crate::ui::anchor(key, open)))
                        .child(div().flex_none().w(px(6.)))
                    })
                    .child(add_button(id, i, group, opens.is_empty(), cx)),
            ),
        GroupRow::Repo { group, repo, .. } => {
            let (gid, r) = (group.id.clone(), (*repo).clone());
            base.aria_label(repo.name.clone())
                .child(glyph("folder-git-2", 13.))
                .child(
                    div().flex_1().min_w_0().child(tip(
                        repo.path.clone(),
                        div()
                            .flex()
                            .min_w_0()
                            .items_baseline()
                            .gap(px(10.))
                            .child(div().flex_none().text_color(theme::text_selected()).child(repo.name.clone()))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(11.))
                                    .text_color(dim())
                                    .child(crate::sidebar::tilde(&repo.path)),
                            ),
                    )),
                )
                .children(changes)
                .child(tip(
                    format!("Remove from {} (the repository is untouched)", group.name),
                    crate::ui::anchor(
                        format!("open-ungroup:{key}"),
                        icon_btn(("open-ungroup", i), "x", 13.)
                            .role(Role::Button)
                            .aria_label(format!("Remove {} from {}", repo.name, group.name))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                let (gid, r) = (gid.clone(), r.clone());
                                this.update_profile(move |p| set_repo_in_group(p, &gid, &r, false), cx);
                            })),
                    ),
                ))
        }
    };
    let row = match name {
        Some(_) => naming_row(id, row, cx),
        None => row.into_any_element(),
    };
    crate::ui::anchor(row_anchor(&key), row).into_any_element()
}
