//! The window's bars (`ui/src/{tabs,toolbar,statusbar}/*`): tab bar, toolbar with its split buttons, status bar, resize edges.

use super::tab::Tab;
use super::{GitVolt, RESIZE, STATUS_H, TAB_H, TOOLBAR_H, core_repo};
use crate::model::WipCounts;
use crate::sidebar::SectionKind;
use crate::theme;
use crate::ui::menu::{self, MenuRow, OpenOptions, Variant};
use crate::ui::tooltip::tip;
use gpui::prelude::*;
use gpui::*;
use std::rc::Rc;

pub(crate) fn icon(name: &'static str, size_px: f32, color: Hsla) -> Svg {
    svg().path(SharedString::from(format!("icons/{name}.svg"))).flex_none().size(px(size_px)).text_color(color)
}

/// ☰, on the title bar or, with the desktop's or under Combined, in the tab bar.
pub(crate) fn hamburger(width: f32, cx: &mut Context<GitVolt>) -> impl IntoElement + use<> {
    tip(
        "Menu",
        crate::ui::anchor(
            "hamburger",
            div()
                .id("hamburger")
                .group("hamburger")
                .cursor_pointer()
                .flex()
                .flex_none()
                .w(px(width))
                .h_full()
                .items_center()
                .justify_center()
                .hover(|d| d.bg(theme::hover_row()))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        let weak = cx.weak_entity();
                        let rows = crate::commands::hamburger_rows(&weak, this, cx);
                        menu::open_below(
                            "hamburger",
                            rows,
                            OpenOptions { label: Some("Menu".into()), ..Default::default() },
                            window,
                            cx,
                        );
                    }),
                )
                .child(
                    icon("menu", 16., theme::text_secondary())
                        .group_hover("hamburger", |d| d.text_color(theme::text_selected())),
                ),
        ),
    )
}

/// What an element's own mouse-move can't see: a press that's moved out of it, or out of the window.
pub(super) fn text_drag_listener(cx: &mut Context<GitVolt>) -> impl IntoElement {
    let this = cx.weak_entity();
    canvas(
        |_, _, _| {},
        move |_, _, window, _| {
            let this = this.clone();
            window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble {
                    return;
                }
                this.update(cx, |this, cx| {
                    this.window_press_moved(e, window);
                    if e.pressed_button == Some(MouseButton::Left) {
                        this.text_drag_moved(e, window, cx);
                    }
                })
                .ok();
            });
        },
    )
    .absolute()
    .size_0()
}

/// `TabBar`. Under Combined it's the title bar: the empty space before ☰, ☰, the tabs, an empty space that always moves the window (the strip
/// scrolls before it would cover it), the bell, Settings, the profile, the window buttons.
pub(super) fn tab_bar(this: &mut GitVolt, window: &mut Window, cx: &mut Context<GitVolt>) -> impl IntoElement {
    let tabs = crate::tabs::strip::strip(this, window, cx);
    let chrome = this.chrome;
    let width = chrome.bar_button_w();
    let bar_button = |id: &'static str, label: &'static str, name: &'static str| {
        div()
            .id(id)
            .group(id)
            .role(Role::Button)
            .cursor_pointer()
            .aria_label(label)
            .flex()
            .flex_none()
            .w(px(width))
            .h_full()
            .items_center()
            .justify_center()
            .hover(|d| d.bg(theme::hover_row()))
            .child(icon(name, 16., theme::text_secondary()).group_hover(id, |d| d.text_color(theme::text_selected())))
    };
    let lead = chrome.lead_space(window.is_maximized(), window.is_fullscreen()).then(|| {
        crate::ui::anchor(
            "tab-bar-drag-lead",
            crate::chrome::drag_space(div().id("tab-bar-drag-lead"), cx).flex_none().w(px(15.)).h_full(),
        )
    });
    let open = crate::chrome::drag_or_click(
        bar_button("open", "Open repository", "folder-plus"),
        |this, _, cx| {
            this.open_blank_tab_at(this.tabs.len(), cx);
        },
        cx,
    );
    let settings = crate::chrome::drag_or_click(
        bar_button("settings", "Settings", "settings"),
        |this, window, cx| this.show_settings(None, window, cx),
        cx,
    );
    let buttons = chrome.compact.then(|| crate::chrome::window_buttons(window, cx)).flatten();
    let lights = if chrome.compact { crate::chrome::lights_slot("tab-bar-lights", chrome, window, cx) } else { None };
    div()
        .flex()
        .flex_none()
        .h(px(TAB_H))
        .bg(theme::tab_bar_bg())
        .border_b_1()
        .border_color(theme::section_border())
        .children(lights)
        .children(lead)
        .when(!chrome.custom || chrome.compact, |d| d.child(hamburger(width, cx)))
        .child(tip(
            format!("Open repository ({})", crate::commands::display_chord("Mod+O")),
            crate::ui::anchor("tb-open", open),
        ))
        .child(tabs)
        .when(chrome.compact, |d| {
            d.child(crate::ui::anchor(
                "tab-bar-drag",
                crate::chrome::drag_space(div().id("tab-bar-drag"), cx).flex_none().w(px(48.)).h_full(),
            ))
        })
        .child(crate::feedback::bell(this, width, cx))
        .child(tip(
            format!("Settings ({})", crate::commands::display_chord("Mod+,")),
            crate::ui::anchor("tb-settings", settings),
        ))
        .child(tip(
            "Switch profile",
            crate::ui::anchor(
                "profile-switcher",
                div()
                    .id("profile-switcher")
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(6.))
                    .px(px(12.))
                    .h_full()
                    .cursor_pointer()
                    .text_color(theme::text_secondary())
                    .when(menu::is_open_on("profile-switcher", cx), |d| {
                        d.bg(theme::hover_row()).text_color(theme::text_selected())
                    })
                    .hover(|d| d.bg(theme::hover_row()).text_color(theme::text_selected()))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            let weak = cx.weak_entity();
                            let rows = this.profile_rows(&weak);
                            let initial =
                                this.profile["id"].as_str().map(|id| SharedString::from(format!("profile.{id}")));
                            menu::open_below(
                                "profile-switcher",
                                rows,
                                OpenOptions { label: Some("Switch profile".into()), initial, ..Default::default() },
                                window,
                                cx,
                            );
                        }),
                    )
                    .child(div().flex_none().size(px(8.)).rounded_full().bg(crate::profiles::profile_color(this)))
                    .child(this.profile["name"].as_str().unwrap_or_default().trim().to_string()),
            ),
        ))
        .children(buttons)
}

/// How long holding a split button's main part takes to open its menu.
const LONG_PRESS: std::time::Duration = std::time::Duration::from_millis(400);

/// What a toolbar's action button says and does.
struct TbAction {
    id: &'static str,
    glyph: &'static str,
    label: SharedString,
    tooltip: SharedString,
    off: bool,
    busy: bool,
    queued: bool,
    /// Its ▾, when it's a split button: holding the button opens that menu.
    caret: Option<(&'static str, &'static str)>,
    run: fn(&mut GitVolt, &mut Window, &mut Context<GitVolt>),
}

fn tb_action(a: TbAction, cx: &mut Context<GitVolt>) -> impl IntoElement + use<> {
    let TbAction { id, glyph, label, tooltip, off, busy, queued, caret, run } = a;
    let color = theme::text_normal();
    let (icon_el, spin): (Option<Svg>, Option<AnyElement>) = if busy {
        (
            None,
            Some(
                crate::commit_box::spinner(ElementId::Name(format!("{id}-spin").into()), 16., color).into_any_element(),
            ),
        )
    } else {
        let lit = !off;
        (Some(icon(glyph, 16., color).when(lit, |d| d.group_hover(id, |d| d.text_color(theme::text_selected())))), None)
    };
    let button = div()
        .id(id)
        .group(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .relative()
        .flex()
        .flex_col()
        .flex_none()
        .items_center()
        .justify_center()
        .gap(px(2.))
        .min_w(px(44.))
        .h(px(38.))
        .px(px(6.))
        .when(caret.is_some(), |d| d.pr(px(4.)).rounded_l(px(4.)))
        .when(caret.is_none(), |d| d.rounded(px(4.)))
        .text_size(px(11.))
        .whitespace_nowrap()
        .text_color(color)
        // `.tb-btn:disabled`: the whole button faded, not the text's own disabled colour.
        .when(off, |d| d.opacity(0.6))
        .when(!off && !busy, |d| {
            d.cursor_pointer().hover(|d| d.bg(theme::hover_row()).text_color(theme::text_selected()))
        })
        .when_some(caret.filter(|_| !off && !busy), |d, (caret_id, _)| {
            d.group_hover(split_group(caret_id), |d| d.bg(theme::hover_row().opacity(0.5)))
        })
        .children(icon_el)
        .children(spin)
        .child(label)
        .when(queued, |d| {
            d.child(div().absolute().top(px(4.)).right(px(4.)).size(px(6.)).rounded_full().bg(theme::blue()))
        })
        .when_some(caret, |d, (caret_id, caption)| {
            d.on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    this.hold = Some((id, false));
                    let timer = cx.background_executor().timer(LONG_PRESS);
                    cx.spawn(async move |this, cx| {
                        timer.await;
                        let Some(this) = this.upgrade() else { return };
                        let window =
                            this.read_with(cx, |v, _| if v.hold == Some((id, false)) { v.window } else { None });
                        let Some(window) = window else { return };
                        window
                            .update(cx, |_, window, cx| {
                                this.update(cx, |v, cx| {
                                    v.hold = Some((id, true));
                                    open_caret_menu(caret_id, caption, window, cx, v);
                                });
                            })
                            .ok();
                    })
                    .detach();
                }),
            )
        })
        .on_click(cx.listener(move |this, _, window, cx| {
            let held = this.hold.take().is_some_and(|h| h.1);
            if !held && !off && !busy {
                run(this, window, cx);
            }
        }));
    tip(tooltip, crate::ui::anchor(id, button))
}

/// A toolbar's button (`.tb-btn`): its icon over its caption.
fn tb_button(id: &'static str, name: &'static str, label: &'static str, enabled: bool) -> Stateful<Div> {
    let color = theme::text_normal();
    div()
        .id(id)
        .group(id)
        .flex()
        .flex_col()
        .flex_none()
        .items_center()
        .justify_center()
        .gap(px(2.))
        .min_w(px(44.))
        .h(px(38.))
        .px(px(6.))
        .rounded(px(4.))
        .text_size(px(11.))
        .whitespace_nowrap()
        .text_color(color)
        .when(!enabled, |d| d.opacity(0.6))
        .when(enabled, |d| d.cursor_pointer().hover(|d| d.bg(theme::hover_row()).text_color(theme::text_selected())))
        .child(icon(name, 16., color).when(enabled, |d| d.group_hover(id, |d| d.text_color(theme::text_selected()))))
        .child(label)
}

/// Opens a split button's menu under its ▾.
fn open_caret_menu(id: &'static str, label: &str, window: &mut Window, cx: &mut Context<GitVolt>, this: &mut GitVolt) {
    let weak = cx.weak_entity();
    let rows = match id {
        "tb-undo-caret" => return this.open_undo_menu(window, cx),
        "tb-sync-caret" => crate::sync::sync_menu_rows(this.sync_mode, &weak),
        _ => crate::sync::push_menu_rows(this, &weak),
    };
    menu::open_below(
        id,
        rows,
        OpenOptions { label: Some(format!("{label} options").into()), ..Default::default() },
        window,
        cx,
    );
}

/// A split button's pair (`.tb-split`): hovering either half lights the other faintly.
fn split_group(caret_id: &str) -> SharedString {
    format!("{caret_id}-split").into()
}

fn tb_split(main: impl IntoElement, caret_id: &'static str, label: &'static str, cx: &mut Context<GitVolt>) -> Div {
    div()
        .group(split_group(caret_id))
        .flex()
        .flex_none()
        .items_center()
        .child(main)
        .child(tb_caret(caret_id, label, cx))
}

/// A split button's ▾, its own hover and tooltip; a press opens its menu.
fn tb_caret(id: &'static str, label: &'static str, cx: &mut Context<GitVolt>) -> impl IntoElement + use<> {
    let open = menu::is_open_on(id, cx);
    tip(
        format!("{label} options"),
        crate::ui::anchor(
            id,
            div()
                .id(id)
                .group(id)
                .flex()
                .flex_none()
                .w(px(14.))
                .h(px(38.))
                .items_center()
                .justify_center()
                .rounded(px(3.))
                .cursor_pointer()
                .group_hover(split_group(id), |d| d.bg(theme::hover_row().opacity(0.5)))
                .when(open, |d| d.bg(theme::hover_row()))
                .hover(|d| d.bg(theme::hover_row()))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        open_caret_menu(id, label, window, cx, this);
                    }),
                )
                .child(
                    icon("chevron-down", 12., theme::text_normal())
                        .group_hover(id, |d| d.text_color(theme::text_selected())),
                ),
        ),
    )
}

/// The worktrees, then where the repository opens: the file manager, an editor, each remote's page in the browser.
pub(crate) fn repo_menu(this: &GitVolt, weak: &WeakEntity<GitVolt>) -> Vec<MenuRow> {
    let Some(tab) = this.tabs.get(this.active) else { return Vec::new() };
    let mut rows = Vec::new();
    let worktrees =
        tab.side.sections.iter().find(|s| s.kind == SectionKind::Worktrees).map_or(&[][..], |s| &s.items[..]);
    let main = main_worktree(tab).unwrap_or_default();
    for w in worktrees {
        if let crate::sidebar::ItemKind::Worktree { path, branch, is_current, .. } = &w.kind {
            let display = worktree_display(&main, path);
            let label = match branch {
                Some(b) => format!("{display} · {}", b.trim_start_matches("refs/heads/")),
                None => display.clone(),
            };
            let (w, p) = (weak.clone(), path.clone());
            let (tw, tp, from) = (weak.clone(), path.clone(), tab.id);
            rows.push(
                MenuRow::action(
                    format!("repo.worktree:{path}"),
                    label,
                    if *is_current { "check" } else { "folder-git-2" },
                    if *is_current {
                        "This tab's worktree".to_string()
                    } else {
                        format!("Switch this tab to {display}")
                    },
                    move |_, cx| {
                        let p = p.clone();
                        w.update(cx, |v, cx| v.switch_worktree(p, cx)).ok();
                    },
                )
                .variants(
                    vec![Variant {
                        id: "tab".into(),
                        label: None,
                        icon: Some("square-plus"),
                        tooltip: "Open in a new tab".into(),
                        run: Rc::new(move |_, cx| {
                            let p = tp.clone();
                            tw.update(cx, |v, cx| v.open_worktree_tab(from, p, cx)).ok();
                        }),
                        disabled: None,
                    }],
                    None,
                ),
            );
        }
    }
    // Then, after a separator, where the repository opens (`RepoButton`'s `openRows`).
    let open = this.repo_open_rows(weak);
    if !rows.is_empty() && !open.is_empty() {
        rows.push(MenuRow::Separator);
    }
    rows.extend(open);
    rows
}

fn main_worktree(tab: &Tab) -> Option<String> {
    tab.side.sections.iter().find(|s| s.kind == SectionKind::Worktrees)?.items.iter().find_map(|w| match &w.kind {
        crate::sidebar::ItemKind::Worktree { path, is_main: true, .. } => Some(path.clone()),
        _ => None,
    })
}

/// How a worktree is named in messages (`worktreeDisplay`): `../shop-feature-x` beside the main worktree, else its
/// absolute path.
fn worktree_display(main: &str, path: &str) -> String {
    let (m, p) = (std::path::Path::new(main), std::path::Path::new(path));
    match (m.parent(), p.parent(), p.file_name()) {
        (Some(a), Some(b), Some(name)) if a == b && main != path => format!("../{}", name.to_string_lossy()),
        _ => path.to_string(),
    }
}

/// The toolbar's branch picker: the local branches, by name or by the newest tip.
pub(super) fn branch_items(this: &GitVolt) -> Vec<crate::ui::picker::PickItem> {
    let Some(tab) = this.tabs.get(this.active) else { return Vec::new() };
    let current = tab.head_branch();
    let mut locals = tab.locals();
    let by_name = |a: &str, b: &str| a.to_lowercase().cmp(&b.to_lowercase()).then_with(|| a.cmp(b));
    if this.branch_order_recent {
        locals.sort_by(|a, b| b.tip_time.cmp(&a.tip_time).then_with(|| by_name(&a.name, &b.name)));
    } else {
        locals.sort_by(|a, b| by_name(&a.name, &b.name));
    }
    locals
        .into_iter()
        .map(|b| {
            let on = current.as_deref() == Some(b.name.as_str());
            let detail =
                (b.ahead > 0 || b.behind > 0).then(|| SharedString::from(format!("{}↑ {}↓", b.ahead, b.behind)));
            crate::ui::picker::PickItem {
                id: b.name.clone().into(),
                label: b.name.into(),
                detail,
                icon: Some(if on { "check" } else { "git-branch" }),
                current: on,
                tooltip: None,
            }
        })
        .collect()
}

fn branch_toggle(this: &GitVolt, weak: &WeakEntity<GitVolt>) -> crate::ui::picker::PickToggle {
    let w = weak.clone();
    let recent = this.branch_order_recent;
    crate::ui::picker::PickToggle {
        icon: if recent { "clock" } else { "arrow-down-az" },
        label: if recent {
            "Most recent first: switch to A–Z".into()
        } else {
            "Sorted A–Z: switch to most recent first".into()
        },
        run: Rc::new(move |_, cx| {
            let w2 = w.clone();
            w.update(cx, |v, cx| {
                v.branch_order_recent = !v.branch_order_recent;
                v.save_layout();
                crate::ui::picker::set_items(branch_items(v), Some(branch_toggle(v, &w2)), cx);
            })
            .ok();
        }),
    }
}

fn open_branch_picker(this: &GitVolt, window: &mut Window, cx: &mut Context<GitVolt>) {
    let weak = cx.weak_entity();
    let items = branch_items(this);
    let toggle = branch_toggle(this, &weak);
    let actions = this.branch_actions(&weak);
    crate::ui::picker::open_below_with(
        "toolbar.branch",
        items,
        "Check out a local branch",
        Some(toggle),
        actions,
        move |item, _, cx| {
            let name = item.id.clone();
            if item.current {
                return;
            }
            weak.update(cx, |v, cx| v.checkout_local(&name, cx)).ok();
        },
        window,
        cx,
    );
}

pub(super) fn toolbar(this: &GitVolt, cx: &mut Context<GitVolt>) -> impl IntoElement {
    let tab = this.tabs.get(this.active);
    let field = |id: &'static str,
                 caption: &'static str,
                 value: SharedString,
                 sub: Option<SharedString>,
                 branch: bool,
                 rows: fn(&GitVolt, &WeakEntity<GitVolt>) -> Vec<MenuRow>,
                 cx: &mut Context<GitVolt>| {
        let label = if branch { format!("Branch: {value}") } else { "Worktrees".to_string() };
        let open = menu::is_open_on(id, cx) || crate::ui::picker::is_open_on(id, cx);
        crate::ui::anchor(
            id,
            div()
                .id(id)
                .flex()
                .flex_col()
                .justify_center()
                .px(px(10.))
                .min_w_0()
                .max_w(px(260.))
                // A narrow bar takes from the repository's name first: the tab shows it too.
                .when(!branch, |mut d| {
                    d.style().flex_shrink = Some(4.);
                    d.min_w(px(56.))
                })
                .rounded(px(4.))
                .cursor_pointer()
                .when(open, |d| d.bg(theme::hover_row()))
                .hover(|d| d.bg(theme::hover_row()))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        if branch {
                            return open_branch_picker(this, window, cx);
                        }
                        let weak = cx.weak_entity();
                        let list = rows(this, &weak);
                        // Rebuilt while open, as the repository's read changes it (`openMenuAt`'s rebuilder).
                        let build: menu::Builder = std::rc::Rc::new(move |cx| {
                            weak.upgrade().map_or_else(Vec::new, |v| rows(v.read(cx), &weak))
                        });
                        menu::open_below(
                            id,
                            list,
                            OpenOptions { label: Some(label.clone().into()), build: Some(build), ..Default::default() },
                            window,
                            cx,
                        );
                    }),
                )
                .child(
                    div()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .font_features(crate::glyphs::spacing(0.05))
                        .text_size(px(10.))
                        .text_color(theme::text_secondary())
                        .child(caption),
                )
                // One line, cut with an ellipsis when the bar is narrow, as the web's `.tb-value`: never wrapped.
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .min_w_0()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text_selected())
                        .when(branch, |d| {
                            d.child(div().flex_none().child(icon("git-branch", 12., theme::text_selected())))
                        })
                        .child(div().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().child(value))
                        .when_some(sub, |d, sub| {
                            d.child(
                                div()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .font_weight(FontWeight::NORMAL)
                                    .text_color(theme::text_secondary())
                                    .child(format!("· {sub}")),
                            )
                        })
                        .when(branch, |d| {
                            d.child(div().flex_none().child(icon("chevron-down", 13., theme::text_selected())))
                        }),
                ),
        )
    };
    let tip_of = |id: &str| crate::commands::get(id).map_or(SharedString::default(), |c| c.full_tooltip());
    let head = tab.and_then(Tab::head_branch);
    let branch: SharedString = match (&head, tab.and_then(Tab::head_sha)) {
        (Some(b), _) => b.clone().into(),
        (None, Some(sha)) => format!("HEAD ({})", sha.chars().take(7).collect::<String>()).into(),
        _ => "—".into(),
    };
    let repo_name = tab.map(|t| t.name.clone()).unwrap_or_default();
    // The active worktree's folder after the name, when it isn't the main one.
    let repo_sub: Option<SharedString> = tab.filter(|t| main_worktree(t).is_some_and(|m| m != t.worktree)).map(|t| {
        std::path::Path::new(&t.worktree)
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
            .into()
    });
    let changes = tab
        .and_then(|t| t.graph.as_ref())
        .and_then(|g| g.rows.first())
        .and_then(|r| r.wip.as_ref())
        .map_or(0, WipCounts::files);
    use gitvolt_core::events::OpKind;
    let local = tab.and_then(|t| head.as_ref().and_then(|h| t.local_branch(h)));
    let journal = tab.and_then(|t| this.ops.journal(t.id, &t.worktree));
    let (undo_tip, undo_off) = crate::sync::undo_view(journal, true, &crate::commands::display_chord("Mod+Z"));
    let (redo_tip, redo_off) = crate::sync::undo_view(journal, false, &crate::commands::display_chord("Mod+Shift+Z"));
    let repo = tab.map(|t| t.id).unwrap_or_default();
    let queued = |kind: OpKind| this.ops.queued_kind(repo, kind);
    let fetch_all = this.sync_mode == crate::sync::SyncMode::FetchAll;
    // Before the sidebar and graph are read, a Pull mode has no branch to speak of yet.
    let loaded = tab.is_some_and(|t| !t.sidebar.is_null() && t.graph.is_some());
    let sync = if fetch_all || loaded {
        crate::sync::sync_view(this.sync_mode, local.as_ref(), head.as_deref())
    } else {
        crate::sync::ButtonView { label: "Pull".into(), tooltip: "Loading…".into(), disabled: true }
    };
    let in_flight = |key: String| tab.is_some_and(|t| t.in_flight.contains(&key));
    let sync_running = this.ops.ops.values().any(|o| {
        o.repo == Some(core_repo(repo))
            && ((o.kind == OpKind::Fetch && (o.interactive || o.shown)) || o.kind == OpKind::Pull)
    });
    let sync_busy =
        in_flight("fetch|".into()) || in_flight(format!("pull|{}", head.as_deref().unwrap_or(""))) || sync_running;
    let sync_tip: SharedString = if !fetch_all && !loaded {
        sync.tooltip.clone().into()
    } else if in_flight("fetch|".into()) && fetch_all {
        "Fetching…".into()
    } else if !fetch_all && head.is_some() && in_flight(format!("pull|{}", head.as_deref().unwrap_or(""))) {
        format!("Pulling {}…", head.as_deref().unwrap_or_default()).into()
    } else {
        sync.tooltip.clone().into()
    };
    let (push_tip, push_off) =
        crate::sync::push_view(local.as_ref(), head.as_deref(), &tab.map_or("origin".to_string(), Tab::default_remote));
    let push_busy = local.as_ref().is_some_and(|b| in_flight(format!("push|{}", b.full_name)));
    let push_tip: SharedString = if push_busy {
        format!("Pushing {}…", local.as_ref().map_or("", |b| b.name.as_str())).into()
    } else {
        push_tip.into()
    };
    let dirty = tab.is_some_and(|t| {
        t.graph.as_ref().is_some_and(|g| g.rows.iter().any(|r| r.worktree.as_deref() == Some(t.worktree.as_str())))
    });
    let newest = tab.and_then(|t| t.sidebar["stashes"].as_array().and_then(|s| s.first().cloned()));
    let pop_tip: SharedString = newest
        .as_ref()
        .map_or("No stashes".to_string(), |s| format!("Pop \"{}\"", s["message"].as_str().unwrap_or_default()))
        .into();
    let has_head = tab.and_then(Tab::head_sha).is_some();
    let undo = tb_action(
        TbAction {
            id: "tb-undo",
            glyph: "undo-2",
            label: "Undo".into(),
            tooltip: undo_tip.into(),
            off: undo_off,
            busy: false,
            queued: queued(OpKind::Undo),
            caret: Some(("tb-undo-caret", "Undo")),
            run: |v, _, cx| {
                if let Some(ctx) = v.tabs.get(v.active).map(Tab::write_target) {
                    v.undo(ctx, crate::ui::arm::Origin::control("tb-undo"), cx);
                }
            },
        },
        cx,
    );
    let redo = tb_action(
        TbAction {
            id: "tb-redo",
            glyph: "redo-2",
            label: "Redo".into(),
            tooltip: redo_tip.into(),
            off: redo_off,
            busy: false,
            queued: queued(OpKind::Redo),
            caret: None,
            run: |v, _, cx| {
                if let Some(ctx) = v.tabs.get(v.active).map(Tab::write_target) {
                    v.redo(ctx, crate::ui::arm::Origin::control("tb-redo"), cx);
                }
            },
        },
        cx,
    );
    let sync_button = tb_action(
        TbAction {
            id: "tb-sync",
            glyph: "download",
            label: sync.label.clone().into(),
            tooltip: sync_tip,
            off: sync.disabled,
            busy: sync_busy,
            queued: queued(OpKind::Fetch) || queued(OpKind::Pull),
            caret: Some(("tb-sync-caret", "Fetch")),
            run: |v, _, cx| v.sync_default(cx),
        },
        cx,
    );
    let push = tb_action(
        TbAction {
            id: "tb-push",
            glyph: "arrow-up-from-line",
            label: "Push".into(),
            tooltip: push_tip,
            off: push_off,
            busy: push_busy,
            queued: queued(OpKind::Push),
            caret: Some(("tb-push-caret", "Push")),
            run: |v, _, cx| v.push_head(crate::ui::arm::Origin::control("tb-push"), cx),
        },
        cx,
    );
    let branch_button = tb_action(
        TbAction {
            id: "tb-branch",
            glyph: "git-branch-plus",
            label: "Branch".into(),
            tooltip: tip_of("branch.create"),
            off: !has_head,
            busy: false,
            queued: false,
            caret: None,
            run: |v, window, cx| {
                crate::commands::invoke("branch.create", v, window, cx);
            },
        },
        cx,
    );
    let stash = tb_action(
        TbAction {
            id: "tb-stash",
            glyph: "archive",
            label: "Stash".into(),
            tooltip: if dirty {
                "Stash every change, named from the WIP message".into()
            } else {
                "No changes to stash".into()
            },
            off: !dirty,
            busy: false,
            queued: queued(OpKind::Stash),
            caret: None,
            run: |v, window, cx| {
                crate::commands::invoke("stash.push", v, window, cx);
            },
        },
        cx,
    );
    let pop = tb_action(
        TbAction {
            id: "tb-pop",
            glyph: "archive-restore",
            label: "Pop".into(),
            tooltip: pop_tip,
            off: newest.is_none(),
            busy: false,
            queued: false,
            caret: None,
            run: |v, window, cx| {
                crate::commands::invoke("stash.pop", v, window, cx);
            },
        },
        cx,
    );
    div()
        .flex()
        .flex_none()
        .h(px(TOOLBAR_H))
        .items_stretch()
        .px(px(8.))
        .bg(theme::action_bar_bg())
        .border_b_1()
        .border_color(theme::section_border())
        // The outer groups share what the actions leave, the actions centred, as the web's grid. Too narrow for that,
        // the end group keeps its buttons whole and the start one gives way, clipped, rather than either running over
        // the actions.
        .child(
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .gap(px(4.))
                .child(tip(
                    "Worktrees of this repository",
                    field("toolbar.repo", "REPOSITORY", repo_name, repo_sub, false, repo_menu, cx),
                ))
                .child(tip(
                    "Check out a local branch",
                    field("toolbar.branch", "BRANCH", branch, None, true, repo_menu, cx),
                ))
                .children(crate::forge::review::zones::review_chip(this, cx)),
        )
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(12.))
                .child(tb_split(undo, "tb-undo-caret", "Undo", cx))
                .child(redo)
                .child(tb_split(sync_button, "tb-sync-caret", "Fetch", cx))
                .child(tb_split(push, "tb-push-caret", "Push", cx))
                .child(branch_button)
                .child(stash)
                .child(pop),
        )
        .child(
            div()
                .flex()
                .flex_1()
                .justify_end()
                .items_center()
                .gap(px(12.))
                .when(changes > 0, |d| {
                    let pressed = tab.is_some_and(Tab::is_wip_selected);
                    let color = if pressed { theme::text_selected() } else { theme::orange() };
                    d.child(tip(
                        tip_of("view.goToWip"),
                        div()
                            .id("tb-wip")
                            .flex()
                            .flex_col()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .gap(px(2.))
                            .min_w(px(44.))
                            .h(px(38.))
                            // 6 px, less the border: the web's is a shadow, and takes no room.
                            .px(px(5.))
                            .rounded(px(4.))
                            .text_size(px(11.))
                            .whitespace_nowrap()
                            .text_color(color)
                            .bg(theme::mix(theme::orange(), if pressed { 0.3 } else { 0.14 }, transparent_black()))
                            .border_1()
                            .border_color(theme::mix(
                                theme::orange(),
                                if pressed { 0.6 } else { 0.4 },
                                transparent_black(),
                            ))
                            .cursor_pointer()
                            .when(!pressed, |d| {
                                d.hover(|d| d.bg(theme::mix(theme::orange(), 0.24, transparent_black())))
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                crate::commands::invoke("view.goToWip", this, window, cx);
                            }))
                            .child(icon("file-pen", 16., color))
                            .child(format!("{changes} change{}", if changes == 1 { "" } else { "s" })),
                    ))
                })
                .child(tip(
                    tip_of("edit.palette"),
                    tb_button("tb-actions", "command", "Actions", true).on_click(cx.listener(|this, _, window, cx| {
                        crate::commands::invoke("edit.palette", this, window, cx);
                    })),
                ))
                .child(tip(
                    tip_of("edit.find"),
                    tb_button("tb-search", "search", "Search", true).on_click(cx.listener(|this, _, window, cx| {
                        crate::commands::invoke("edit.find", this, window, cx);
                    })),
                )),
        )
}

pub(super) fn status_bar(this: &GitVolt, cx: &mut Context<GitVolt>) -> impl IntoElement + use<> {
    let items = crate::feedback::status_items(this, cx);
    div()
        .flex()
        .flex_none()
        .h(px(STATUS_H))
        .items_center()
        .px(px(12.))
        .gap(px(12.))
        .bg(theme::toolbar_bg())
        .border_t_1()
        .border_color(theme::section_border())
        .text_size(px(11.))
        .text_color(theme::text_secondary())
        .child(tip(
            format!("Zoom ({} / {})", crate::commands::display_chord("Mod+="), crate::commands::display_chord("Mod+-")),
            crate::ui::anchor(
                "status-zoom",
                div()
                    .id("status-zoom")
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|_, _, window, cx| {
                            cx.stop_propagation();
                            let weak = cx.weak_entity();
                            let now = crate::zoom::percent();
                            let rows: Vec<MenuRow> = crate::zoom::ZOOM_STEPS
                                .iter()
                                .map(|p| {
                                    let (w, p) = (weak.clone(), *p);
                                    let row = MenuRow::action(
                                        format!("zoom.{p}"),
                                        format!("{p}%"),
                                        if p == now { "check" } else { "zoom-in" },
                                        if p == now { "The current zoom".to_string() } else { format!("Zoom to {p}%") },
                                        move |_, cx| {
                                            w.update(cx, |v, cx| v.set_zoom(p, cx)).ok();
                                        },
                                    );
                                    if p == 100 { row.shortcut(crate::commands::display_chord("Mod+0")) } else { row }
                                })
                                .collect();
                            menu::open_below(
                                "status-zoom",
                                rows,
                                OpenOptions {
                                    label: Some("Zoom".into()),
                                    initial: Some(format!("zoom.{now}").into()),
                                    ..Default::default()
                                },
                                window,
                                cx,
                            );
                        }),
                    )
                    .child(format!("{}%", crate::zoom::percent())),
            ),
        ))
        .children(items)
        .child(div().flex_1())
        .children(crate::updates::update_pill(this, cx))
        .child(tip(
            format!("Keyboard shortcuts ({})", crate::commands::display_chord("Mod+/")),
            crate::ui::anchor(
                "status-shortcuts",
                div()
                    .id("status-shortcuts")
                    .flex()
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, window, cx| this.open_shortcuts(window, cx)))
                    .child(icon("keyboard", 13., theme::text_secondary())),
            ),
        ))
        .when(!this.git_version.is_empty(), |d| d.child(format!("git {}", this.git_version)))
        .child({
            let version = format!("GitVolt {}", crate::updates::app_version());
            match crate::updates::app_build() {
                Some(build) => {
                    tip(format!("Build {build}"), div().id("status-version").child(version)).into_any_element()
                }
                None => version.into_any_element(),
            }
        })
}

/// The edges that take a resize: none in a maximized or fullscreen window, and none where it's tiled, as a window manager's own frame.
pub(super) fn resizable_edges(tiling: Tiling, maximized: bool, fullscreen: bool) -> Tiling {
    if maximized || fullscreen {
        return Tiling { top: true, left: true, right: true, bottom: true };
    }
    tiling
}

/// While an edge's drag runs, a layer over the window takes the pointer, as the web's pointer capture: its cursor stays,
/// and nothing under it shows a hover, a tooltip or a card. The drag follows the pointer wherever it goes, over what blocks
/// the mouse (the MR/PR view, a divider itself) and past the window's edge, where no hitbox is hovered.
pub(super) fn resize_cover(this: &GitVolt, cx: &mut Context<GitVolt>) -> Option<impl IntoElement + use<>> {
    let cursor = this.resizing()?;
    let weak = cx.weak_entity();
    Some(
        div().id("resize-cover").absolute().top_0().left_0().size_full().occlude().cursor(cursor).child(
            canvas(
                |_, _, _| {},
                move |_, _, window, _| {
                    let moved = weak.clone();
                    window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                        if phase == DispatchPhase::Capture {
                            moved.update(cx, |this, cx| this.on_resize_drag(e, cx)).ok();
                        }
                    });
                    let released = weak.clone();
                    window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
                        if phase == DispatchPhase::Capture && e.button == MouseButton::Left {
                            released
                                .update(cx, |this, cx| {
                                    this.end_resize_drag(cx);
                                    cx.notify();
                                })
                                .ok();
                        }
                    });
                },
            )
            .absolute()
            .size_0(),
        ),
    )
}

pub(super) fn resize_handles(window: &Window) -> Option<impl IntoElement + use<>> {
    let Decorations::Client { tiling } = window.window_decorations() else { return None };
    let tiled = resizable_edges(tiling, window.is_maximized(), window.is_fullscreen());
    let edge = |id: &'static str, edge: ResizeEdge, cursor: CursorStyle| {
        div()
            .id(id)
            .absolute()
            .occlude()
            .cursor(cursor)
            .on_mouse_down(MouseButton::Left, move |_, window, _| window.start_window_resize(edge))
    };
    let w = px(RESIZE);
    Some(
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .when(!tiled.top, |d| {
                d.child(edge("r-top", ResizeEdge::Top, CursorStyle::ResizeUpDown).top_0().left_0().right_0().h(w))
            })
            .when(!tiled.bottom, |d| {
                d.child(
                    edge("r-bottom", ResizeEdge::Bottom, CursorStyle::ResizeUpDown).bottom_0().left_0().right_0().h(w),
                )
            })
            .when(!tiled.left, |d| {
                d.child(edge("r-left", ResizeEdge::Left, CursorStyle::ResizeLeftRight).top_0().bottom_0().left_0().w(w))
            })
            .when(!tiled.right, |d| {
                d.child(
                    edge("r-right", ResizeEdge::Right, CursorStyle::ResizeLeftRight).top_0().bottom_0().right_0().w(w),
                )
            })
            .when(!tiled.top && !tiled.left, |d| {
                d.child(edge("r-tl", ResizeEdge::TopLeft, CursorStyle::ResizeUpLeftDownRight).top_0().left_0().size(w))
            })
            .when(!tiled.top && !tiled.right, |d| {
                d.child(
                    edge("r-tr", ResizeEdge::TopRight, CursorStyle::ResizeUpRightDownLeft).top_0().right_0().size(w),
                )
            })
            .when(!tiled.bottom && !tiled.left, |d| {
                d.child(
                    edge("r-bl", ResizeEdge::BottomLeft, CursorStyle::ResizeUpRightDownLeft)
                        .bottom_0()
                        .left_0()
                        .size(w),
                )
            })
            .when(!tiled.bottom && !tiled.right, |d| {
                d.child(
                    edge("r-br", ResizeEdge::BottomRight, CursorStyle::ResizeUpLeftDownRight)
                        .bottom_0()
                        .right_0()
                        .size(w),
                )
            }),
    )
}
