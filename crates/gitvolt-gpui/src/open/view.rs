//! The Open Repository screen (`ui/src/open/`): its buttons, fields, the recent list, Clone and "Your repos".

use super::groups::{groups_view, repo_row_menu};
use super::{
    OpenView, RepoOrder, ScannedRepo, clone_dest_problem, clone_url_problem, folder_labels, folder_of, recent_shown,
    remove_recent, repos_folders, repos_shown, same_folder, toggle_pin_recent,
};
use crate::app::{GitVolt, icon};
use crate::theme;
use crate::ui::controls::clearable;
use crate::ui::input::TextInput;
use crate::ui::tooltip::tip;
use gitvolt_core::api::Request;
use gitvolt_core::events::OpKind;
use gitvolt_core::settings::GroupedRepo;
use gpui::prelude::*;
use gpui::*;
use std::collections::HashMap;

pub(super) fn dim() -> Hsla {
    theme::text_disabled()
}

pub(super) fn open_btn(id: impl Into<ElementId>, primary: bool, enabled: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .h(px(30.2))
        .px(px(12.))
        .rounded(px(4.))
        .border_1()
        .when(primary && enabled, |d| {
            d.bg(theme::blue()).border_color(theme::blue()).text_color(theme::text_on_accent())
        })
        // Chromium's opacity is the whole button's; GPUI's would lay the border and the text over a dimmed ground.
        .when(primary && !enabled, |d| {
            d.bg(theme::mix(theme::blue(), 0.5, theme::app_bg()))
                .border_color(theme::mix(theme::blue(), 0.5, theme::app_bg()))
                .text_color(theme::mix(theme::text_on_accent(), 0.5, theme::app_bg()))
        })
        // On a section's box (`panel_bg1`): the MR view's buttons' ground, a shade over what's under it.
        .when(!primary, |d| {
            d.bg(theme::control_bg()).border_color(theme::section_border()).text_color(theme::text_selected())
        })
        .when(!enabled && !primary, |d| d.opacity(0.5))
        .when(enabled, |d| {
            d.cursor_pointer()
                .when(!primary, |d| d.hover(|d| d.bg(theme::control_hover_bg())))
                .when(primary, |d| d.hover(|d| d.bg(theme::mix(theme::blue(), 0.9, white()))))
        })
}

pub(super) fn icon_btn(id: impl Into<ElementId>, glyph: &'static str, size: f32) -> Stateful<Div> {
    div()
        .id(id)
        .group("open-icon")
        .flex()
        .flex_none()
        .p(px(4.))
        .rounded(px(3.))
        .cursor_pointer()
        .hover(|d| d.bg(theme::hover_row()))
        .child(
            icon(glyph, size, theme::text_secondary())
                .group_hover("open-icon", |s| s.text_color(theme::text_selected())),
        )
}

/// A section's caption, as the MR view's cards' (`fact_k`): small, uppercase, secondary; its buttons follow it.
pub(super) fn heading(text: &'static str) -> Div {
    div().flex().flex_none().items_center().gap(px(6.)).min_h(px(22.)).mb(px(6.)).child(
        div()
            .flex_none()
            .line_height(px(22.))
            .font_features(crate::glyphs::spacing(0.04))
            .text_size(px(11.))
            .text_color(theme::text_secondary())
            .child(text.to_uppercase()),
    )
}

/// A section's box, as the MR view's cards (`.mr-fact`): its border, corners and ground, a little more room inside.
pub(super) fn section_box(id: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_col()
        .min_w_0()
        .pt(px(6.))
        .pb(px(12.))
        .px(px(12.))
        .rounded(px(6.))
        .border_1()
        .border_color(theme::section_border())
        .bg(theme::panel_bg1())
}

/// A hint under a field or a button, as Settings' (`.setting-hint`).
pub(super) fn hint(text: impl Into<SharedString>) -> Div {
    div().text_size(px(12.)).text_color(theme::text_secondary()).child(text.into())
}

/// A box's primary action, at its bottom right, as each of the middle column's boxes has it.
pub(super) fn actions_row(child: impl IntoElement) -> Div {
    div().flex().flex_none().justify_end().mt(px(2.)).child(child)
}

/// How many columns the screen's boxes take at a width: three (Recent, Open/Clone/Remote, Your repos), or two (Recent
/// over Your repos, beside the rest), the web's `useOpenColumns`. The window's narrowest (900) still takes two.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Columns {
    Three,
    Two,
}

pub(crate) const THREE_COLUMNS_FROM: f32 = 1200.;

pub(crate) fn columns_at(width: f32) -> Columns {
    if width >= THREE_COLUMNS_FROM { Columns::Three } else { Columns::Two }
}

pub(super) fn filter_box(
    id: &'static str,
    input: &Entity<TextInput>,
    window: &Window,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    let input2 = input.clone();
    let weak = cx.weak_entity();
    clearable(
        id,
        input,
        move |_, cx| {
            input2.update(cx, |i, cx| i.set_text("", cx));
            weak.update(cx, |_, cx| cx.notify()).ok();
        },
        window,
        cx,
    )
    .flex_none()
    .h(px(30.2))
    .into_any_element()
}

pub(super) fn field(label: &'static str, input: &Entity<TextInput>, window: &Window, cx: &App) -> Div {
    let focused = input.read(cx).is_focused(window);
    div().flex().flex_col().flex_none().gap(px(4.)).mb(px(10.)).text_color(theme::text_secondary()).child(label).child(
        div()
            .flex()
            .items_center()
            .h(px(30.2))
            .px(px(8.))
            .bg(theme::app_bg())
            .border_1()
            .border_color(if focused { theme::blue() } else { theme::section_border() })
            .rounded(px(4.))
            .text_color(theme::text_selected())
            .child(input.clone()),
    )
}

pub(super) fn error_text(text: impl Into<SharedString>) -> Div {
    div().my(px(6.)).text_color(theme::stats_deleted_bright()).child(text.into())
}

/// The right click on a repository's row in Recent or Your repos.
fn repo_menu(
    id: u32,
    path: &str,
    name: &str,
    cx: &mut Context<GitVolt>,
) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static {
    let repo = GroupedRepo { path: path.into(), name: name.into() };
    let (this, key) = (cx.weak_entity(), format!("open-repo:{path}"));
    move |e, window, cx| {
        crate::ui::menu::open_context_for(key.clone(), repo_row_menu(id, &repo, None, &this), e.position, window, cx);
    }
}

/// One keyboard stop: a handle the screen keeps, by what it's for.
pub(super) fn stop(screen: &mut HashMap<String, FocusHandle>, key: String, cx: &mut App) -> FocusHandle {
    screen.entry(key).or_insert_with(|| cx.focus_handle().tab_stop(true)).clone()
}

pub(super) fn stop_of(
    el: Stateful<Div>,
    focus: &FocusHandle,
    run: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    el.track_focus(focus).focus(|s| s.bg(theme::hover_row())).on_key_down(move |e: &KeyDownEvent, window, cx| {
        let m = &e.keystroke.modifiers;
        if matches!(e.keystroke.key.as_str(), "enter" | "space") && !m.control && !m.alt && !m.shift && !m.platform {
            cx.stop_propagation();
            run(window, cx);
        }
    })
}

/// The page's views, a tab each, as the MR view's (web: `VIEWS`).
fn view_tabs(this: &mut GitVolt, id: u32, window: &Window, cx: &mut Context<GitVolt>) -> Stateful<Div> {
    let mut tabs = div()
        .id("open-views")
        .flex()
        .flex_none()
        .gap(px(2.))
        .mb(px(16.))
        .border_b_1()
        .border_color(theme::section_border())
        .role(Role::TabList)
        .aria_label("Open views");
    for (key, label, view) in [
        ("open-view-repositories", "Repositories", OpenView::Repositories),
        ("open-view-groups", "Groups", OpenView::Groups),
    ] {
        let Some(screen) = this.open_tab_mut(id) else { break };
        let (on, focus) = (screen.view == view, stop(&mut screen.focus, key.into(), cx));
        let keyed = focus.is_focused(window) && window.last_input_was_keyboard();
        let weak = cx.weak_entity();
        let tab = div()
            .id(key)
            .role(Role::Tab)
            .aria_label(label)
            .aria_selected(on)
            .relative()
            .px(px(12.))
            .py(px(6.))
            .border_b_2()
            .border_color(if on { theme::blue() } else { transparent_black() })
            .text_color(if on { theme::text_selected() } else { theme::text_secondary() })
            .cursor_pointer()
            .when(!on, |d| d.hover(|d| d.text_color(theme::text_normal())))
            .child(label)
            .when(keyed, |d| d.child(crate::ui::outline()))
            .on_click(cx.listener(move |this, _, _, cx| this.choose_open_view(id, view, cx)));
        tabs = tabs.child(crate::ui::anchor(
            key,
            crate::ui::controls::tabbable_bare(tab, &focus, move |_, cx| {
                weak.update(cx, |v, cx| v.choose_open_view(id, view, cx)).ok();
            }),
        ));
    }
    tabs
}

/// The room between the screen's boxes, and between its columns.
const GAP: f32 = 16.;

/// The screen, the whole of its tab's page.
pub(crate) fn open_screen(this: &mut GitVolt, id: u32, window: &Window, cx: &mut Context<GitVolt>) -> AnyElement {
    let profile = this.profile.clone();
    let tilde_of = |p: &str| crate::sidebar::tilde(p);
    let weak = cx.weak_entity();
    let order = this.repo_order;
    let grouped_pref = this.repo_grouped;
    if this.tabs.iter().any(|t| t.id == id && t.opening) {
        // As a repository's tab says until its graph is there.
        let page = div().size_full().flex().items_center().justify_center();
        return page.text_color(theme::text_disabled()).child("Loading…").into_any_element();
    }
    if this.tabs.iter().any(|t| t.id == id && t.reconnect.is_some()) {
        return super::remote::waiting::page(this, id, window, cx);
    }
    let Some(screen) = this.open_tab_mut(id) else { return div().into_any_element() };
    let folders = repos_folders(&profile);
    let default_folder = profile["reposFolder"].as_str().map(str::to_string);

    let banner = (default_folder.is_none() && !profile.is_null()).then(|| {
        let use_btn = screen.suggestion.clone().map(|s| {
            let shown = format!("Use {}", tilde_of(&s));
            crate::ui::anchor(
                "open-use",
                open_btn("open-use", true, true)
                    .child(shown)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_default_folder(s.clone(), cx))),
            )
        });
        let start = Option::<String>::None;
        div()
            .flex()
            .flex_none()
            .flex_wrap()
            .items_center()
            .gap(px(10.))
            .mb(px(16.))
            .px(px(14.))
            .py(px(10.))
            .rounded(px(6.))
            .bg(theme::panel_bg1())
            .border_1()
            .border_color(theme::section_border())
            .child("Set a default repos directory: it's where clones go (and “Your repos” scans it).")
            .children(use_btn)
            .child(crate::ui::anchor(
                "open-choose",
                open_btn("open-choose", false, true).child("Choose…").on_click(cx.listener(move |this, _, _, cx| {
                    this.pick_folder(
                        start.clone(),
                        |this, picked, cx| {
                            if let Some(p) = picked {
                                this.set_default_folder(p, cx);
                            }
                        },
                        cx,
                    );
                })),
            ))
            .children(screen.banner_error.clone().map(error_text))
    });

    let error = screen.error.clone().map(|e| {
        let failed = screen.failed_recent.clone();
        error_text(e).flex().items_center().gap(px(10.)).children(failed.map(|path| {
            open_btn("open-forget", false, true)
                .text_color(theme::text_selected())
                .child("Remove from recent")
                .on_click(cx.listener(move |this, _, _, cx| {
                    let p = path.clone();
                    this.update_profile(move |prof| remove_recent(prof, &p), cx);
                    if let Some(s) = this.open_tab_mut(id) {
                        s.error = None;
                        s.failed_recent = None;
                    }
                }))
        }))
    });

    if screen.view == OpenView::Groups {
        let groups = crate::ui::anchor("open-box-groups", groups_view(this, id, window, cx));
        return page(view_tabs(this, id, window, cx), error, groups);
    }

    // Recent.
    let filter_text = screen.filter.read(cx).text().to_string();
    let recent_all = profile["recent"].as_array().map_or(0, Vec::len);
    let shown = recent_shown(&profile, &filter_text);
    let filter_el = screen.filter.clone();
    let mut recent_rows = Vec::new();
    for (i, (path, name, pinned)) in shown.iter().enumerate() {
        let (open_path, pin_path, drop_path) = (path.clone(), path.clone(), path.clone());
        let focus = stop(&mut screen.focus, format!("recent:{path}"), cx);
        let w = weak.clone();
        let p2 = path.clone();
        let row = stop_of(
            div()
                .id(("open-recent", i))
                .flex()
                .flex_1()
                .min_w_0()
                .items_baseline()
                .gap(px(10.))
                .px(px(8.))
                .py(px(5.))
                .rounded(px(4.))
                .cursor_pointer()
                .hover(|d| d.bg(theme::hover_row()))
                .on_click(cx.listener(move |this, _, _, cx| this.open_from(id, open_path.clone(), cx)))
                .child(div().flex_none().text_color(theme::text_selected()).child(name.clone()))
                .child(div().min_w_0().truncate().text_size(px(11.)).text_color(dim()).child(tilde_of(path))),
            &focus,
            move |_, cx| {
                let p = p2.clone();
                w.update(cx, |v, cx| v.open_from(id, p, cx)).ok();
            },
        );
        let pin_tip = if *pinned { "Unpin" } else { "Pin to the top" };
        let menu = repo_menu(id, path, name, cx);
        recent_rows.push(
            crate::ui::anchor(
                format!("open-recent:{name}"),
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .on_mouse_down(MouseButton::Right, menu)
                    .child(tip(path.clone(), row).into_any_element())
                    .child(tip(
                        pin_tip,
                        icon_btn(("open-pin", i), if *pinned { "pin-off" } else { "pin" }, 13.).on_click(cx.listener(
                            move |this, _, _, cx| {
                                let p = pin_path.clone();
                                this.update_profile(move |prof| toggle_pin_recent(prof, &p), cx);
                            },
                        )),
                    ))
                    .child(tip(
                        "Remove from recent (the repository is untouched)",
                        icon_btn(("open-drop", i), "x", 13.).on_click(cx.listener(move |this, _, _, cx| {
                            let p = drop_path.clone();
                            this.update_profile(move |prof| remove_recent(prof, &p), cx);
                        })),
                    )),
            )
            .into_any_element(),
        );
    }
    let Some(screen) = this.open_tab_mut(id) else { return div().into_any_element() };
    let recent_empty = shown.is_empty().then(|| {
        div().mt(px(8.)).text_color(dim()).child(if recent_all == 0 {
            "Repositories you open appear here."
        } else {
            "No recent repository matches."
        })
    });
    // Its column's height (half of it in two columns, over Your repos), and only its list scrolls.
    let recent = section_box("open-box-recent")
        .flex_1()
        .min_h_0()
        .child(heading("Recent"))
        .child(filter_box("open-recent-filter", &filter_el, window, cx))
        .child(
            div()
                .id("open-recent-list")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .restrict_scroll_to_axis()
                .children(recent_empty)
                .when(!shown.is_empty(), |d| d.child(div().flex().flex_col().mt(px(8.)).children(recent_rows))),
        );

    // Open and Clone.
    let dir_focus = stop(&mut screen.focus, "open-directory".into(), cx);
    let w = weak.clone();
    let start = default_folder.clone();
    let open_dir = crate::ui::anchor(
        "open-directory",
        stop_of(
            open_btn("open-directory", true, true)
                .child(icon("folder-open", 14., theme::text_on_accent()))
                .child("Open directory…")
                .on_click(cx.listener({
                    let start = start.clone();
                    move |this, _, _, cx| {
                        this.pick_folder(
                            start.clone(),
                            move |this, picked, cx| {
                                if let Some(p) = picked {
                                    this.open_from(id, p, cx);
                                }
                            },
                            cx,
                        );
                    }
                })),
            &dir_focus,
            move |_, cx| {
                let start = start.clone();
                w.update(cx, |v, cx| {
                    v.pick_folder(
                        start,
                        move |this, picked, cx| {
                            if let Some(p) = picked {
                                this.open_from(id, p, cx);
                            }
                        },
                        cx,
                    );
                })
                .ok();
            },
        ),
    );
    let (url_text, dest_text) = (screen.url.read(cx).text().to_string(), screen.dest.read(cx).text().to_string());
    let busy = screen.busy;
    let problem = clone_url_problem(&url_text).or(clone_dest_problem(&dest_text));
    let can_clone = !busy && !url_text.trim().is_empty() && !dest_text.trim().is_empty() && problem.is_none();
    let (url_field, dest_field) = (screen.url.clone(), screen.dest.clone());
    let cloning_to = screen.cloning_to.clone();
    let clone_error = screen.clone_error.clone();
    let clone_focus = stop(&mut screen.focus, "open-clone".into(), cx);
    let op = cloning_to
        .as_ref()
        .and_then(|d| this.ops.ops.values().find(|o| o.kind == OpKind::Clone && &o.label == d).cloned());
    let progress = busy.then(|| {
        let phase = op.as_ref().and_then(|o| o.phase.clone()).unwrap_or_else(|| "Starting…".to_string());
        let percent = op.as_ref().and_then(|o| o.percent);
        let text = match percent {
            Some(p) => format!("{phase} {p}%"),
            None => phase,
        };
        let op_id = op.as_ref().map(|o| o.op);
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .my(px(6.))
            .child(crate::commit_box::spinner("clone-spin", 14., theme::text_secondary()))
            .child(div().flex_none().child(text))
            .child(
                div().relative().flex_1().h(px(8.)).rounded(px(4.)).bg(theme::app_bg()).overflow_hidden().child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .bottom_0()
                        .w(relative(f32::from(percent.unwrap_or(0)) / 100.))
                        .bg(theme::blue()),
                ),
            )
            .children(op_id.map(|op| {
                crate::ui::anchor(
                    "clone-cancel",
                    open_btn("clone-cancel", false, true).child("Cancel").on_click(cx.listener(
                        move |this, _, _, cx| {
                            let api = this.api.clone();
                            this.rt.spawn(async move { api.dispatch(Request::CancelOp { op }).await });
                            cx.notify();
                        },
                    )),
                )
            }))
    });
    let w = weak.clone();
    let clone_btn = crate::ui::anchor(
        "open-clone",
        stop_of(
            open_btn("open-clone", true, can_clone)
                .child("Clone")
                .when(can_clone, |d| d.on_click(cx.listener(move |this, _, _, cx| this.start_clone(id, cx)))),
            &clone_focus,
            move |_, cx| {
                w.update(cx, |v, cx| v.start_clone(id, cx)).ok();
            },
        ),
    );
    let remote = super::remote::view::remote_section(this, id, window, cx);
    let middle = div()
        .id("open-middle")
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .overflow_y_scroll()
        .restrict_scroll_to_axis()
        .gap(px(GAP))
        .child(crate::ui::anchor(
            "open-box-open",
            section_box("open-box-open")
                .flex_none()
                .child(heading("Open"))
                .child(
                    hint("Any directory inside a repository opens that repository; a linked worktree opens as its own tab.")
                        .mb(px(10.)),
                )
                .child(actions_row(open_dir)),
        ))
        .child(crate::ui::anchor(
            "open-box-clone",
            section_box("open-box-clone")
                .flex_none()
                .child(heading("Clone"))
                .child(crate::ui::anchor("open-url", field("Repository URL", &url_field, window, cx)))
                .child(crate::ui::anchor("open-dest", field("Destination", &dest_field, window, cx)))
                .children(progress)
                .children(problem.filter(|_| !busy).map(error_text))
                .children(clone_error.map(error_text))
                .child(actions_row(clone_btn)),
        ))
        .child(crate::ui::anchor("open-box-remote", remote));

    // Your repos.
    let Some(screen) = this.open_tab_mut(id) else { return div().into_any_element() };
    let repos_filter = screen.repos_filter.clone();
    let filter_q = repos_filter.read(cx).text().to_string();
    let scanning = screen.repos.is_none();
    let list = screen.repos.as_ref().map(|r| repos_shown(r, &filter_q, order));
    let total = screen.repos.as_ref().map_or(0, Vec::len);
    let scan_error = screen.scan_error.clone();
    let several = folders.len() > 1;
    let grouped = grouped_pref && several;
    let labels = several.then(|| folder_labels(&folders));
    let now = chrono::Utc::now().timestamp() as f64;
    let row = |r: &ScannedRepo, tagged: bool, key: String, cx: &mut Context<GitVolt>| -> AnyElement {
        let path = r.path.clone();
        let mut card = r.path.clone();
        if let Some(of) = &r.worktree_of {
            card.push_str(&format!("\nWorktree of {of}"));
        }
        card.push_str(&match &r.branch {
            Some(b) => format!("\nOn {b}"),
            None => "\nDetached HEAD".to_string(),
        });
        let from = tagged
            .then(|| labels.as_ref().and_then(|l| folder_of(&r.path, &folders).and_then(|f| l.get(f)).cloned()))
            .flatten();
        let name = r.name.clone();
        let body = div()
            .id(SharedString::from(key))
            .flex()
            .flex_none()
            .items_baseline()
            .gap(px(10.))
            .min_w_0()
            .px(px(8.))
            .py(px(5.))
            .rounded(px(4.))
            .cursor_pointer()
            .hover(|d| d.bg(theme::hover_row()))
            .on_click(cx.listener(move |this, _, _, cx| this.open_from(id, path.clone(), cx)))
            .on_mouse_down(MouseButton::Right, repo_menu(id, &r.path, &r.name, cx))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .text_color(theme::text_selected())
                    .when(r.worktree_of.is_some(), |d| {
                        d.child(div().mr(px(5.)).child(icon("tree-pine", 12., theme::text_secondary())))
                    })
                    .child(name),
            )
            .children(from.map(|f| {
                div()
                    .flex_initial()
                    .min_w(px(20.))
                    .truncate()
                    .px(px(5.))
                    .rounded(px(3.))
                    .bg(theme::control_bg())
                    .text_size(px(11.))
                    .text_color(dim())
                    .child(f)
            }))
            .child(
                div()
                    .flex()
                    .flex_initial()
                    .min_w_0()
                    .items_center()
                    .gap(px(3.))
                    .text_size(px(11.))
                    .text_color(dim())
                    .child(icon("git-branch", 11., dim()))
                    .child(div().truncate().child(r.branch.clone().unwrap_or_else(|| "detached".to_string()))),
            )
            .child(
                div()
                    .flex_none()
                    .ml_auto()
                    .text_size(px(11.))
                    .text_color(dim())
                    .child(crate::format::relative_time(r.modified, now)),
            );
        tip(card, body).into_any_element()
    };
    let chip = |f: &String, cx: &mut Context<GitVolt>| -> AnyElement {
        let (next, full) = (folders.iter().filter(|x| *x != f).cloned().collect::<Vec<_>>(), f.clone());
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .min_w_0()
            .pl(px(8.))
            .pr(px(2.))
            .rounded(px(4.))
            .bg(theme::control_bg())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(11.))
                    .text_color(dim())
                    .child(tip(full, div().child(tilde_of(f)))),
            )
            .child(tip(
                "Stop scanning this directory",
                icon_btn(SharedString::from(format!("open-unscan:{f}")), "x", 12.)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_repos_folders(id, next.clone(), cx))),
            ))
            .into_any_element()
    };
    let mut head = heading("Your repos");
    head = head
        .child(tip(
            "Scan the directories again",
            icon_btn("open-refresh", "refresh-cw", 13.)
                .on_click(cx.listener(move |this, _, _, cx| this.scan_repos(id, true, cx))),
        ))
        .child(tip(
            "Add a directory to scan",
            crate::ui::anchor(
                "open-add-folder",
                icon_btn("open-add-folder", "plus", 14.).on_click(cx.listener({
                    let folders = folders.clone();
                    move |this, _, _, cx| {
                        let f = folders.clone();
                        this.pick_folder(
                            folders.last().cloned(),
                            move |this, picked, cx| {
                                if let Some(p) = picked
                                    && !f.iter().any(|x| same_folder(x, &p))
                                {
                                    let mut next = f.clone();
                                    next.push(p);
                                    this.set_repos_folders(id, next, cx);
                                }
                            },
                            cx,
                        );
                    }
                })),
            ),
        ));
    if several {
        let (t, g) = if grouped {
            ("Grouped by directory: switch to one list", "folder-tree")
        } else {
            ("One list: switch to grouped by directory", "list")
        };
        head = head.child(div().ml_auto().child(tip(
            t,
            icon_btn("open-layout", g, 14.).on_click(cx.listener(|this, _, _, cx| {
                this.repo_grouped = !this.repo_grouped;
                this.save_layout();
                cx.notify();
            })),
        )));
    }
    let (t, g, s) = if order == RepoOrder::Alpha {
        ("Sorted A–Z: switch to most recently changed first", "arrow-down-az", 14.)
    } else {
        ("Most recently changed first: switch to A–Z", "clock", 13.)
    };
    head = head.child(div().when(!several, |d| d.ml_auto()).child(tip(
        t,
        icon_btn("open-order", g, s).on_click(cx.listener(|this, _, _, cx| {
            this.repo_order = if this.repo_order == RepoOrder::Alpha { RepoOrder::Recent } else { RepoOrder::Alpha };
            this.save_layout();
            cx.notify();
        })),
    )));
    let body: AnyElement = if folders.is_empty() {
        div()
            .mt(px(8.))
            .text_color(dim())
            .child("Add a directory with + and its repositories are listed here.")
            .into_any_element()
    } else if grouped {
        let mut groups = div().flex().flex_col().gap(px(10.));
        for (g, f) in folders.iter().enumerate() {
            let inner: Vec<ScannedRepo> = list.as_ref().map_or(Vec::new(), |l| {
                l.iter().filter(|r| folder_of(&r.path, &folders) == Some(f)).cloned().collect()
            });
            let rows: Vec<AnyElement> =
                inner.iter().enumerate().map(|(i, r)| row(r, false, format!("open-repo:{g}:{i}"), cx)).collect();
            let empty = inner.is_empty() && !scanning;
            groups = groups.child(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .child(chip(f, cx))
                    .when(empty, |d| {
                        d.child(div().px(px(8.)).py(px(5.)).text_color(dim()).child(if filter_q.trim().is_empty() {
                            "No repositories found two levels deep."
                        } else {
                            "No repository matches."
                        }))
                    })
                    .when(!rows.is_empty(), |d| d.child(div().flex().flex_col().mt(px(2.)).children(rows))),
            );
        }
        groups.into_any_element()
    } else if scanning {
        div().mt(px(8.)).text_color(dim()).child("Scanning…").into_any_element()
    } else if total == 0 {
        if scan_error.is_some() {
            div().into_any_element()
        } else {
            div().mt(px(8.)).text_color(dim()).child("No repositories found two levels deep.").into_any_element()
        }
    } else if list.as_ref().is_some_and(Vec::is_empty) {
        div().mt(px(8.)).text_color(dim()).child("No repository matches.").into_any_element()
    } else {
        let rows: Vec<AnyElement> = list.as_ref().map_or(Vec::new(), |l| {
            l.iter().enumerate().map(|(i, r)| row(r, true, format!("open-repo:{i}"), cx)).collect()
        });
        div().flex().flex_col().mt(px(8.)).children(rows).into_any_element()
    };
    let chips: Vec<AnyElement> = if grouped { Vec::new() } else { folders.iter().map(|f| chip(f, cx)).collect() };
    let yours = section_box("open-box-yours")
        .flex_1()
        .min_h_0()
        .child(head)
        .when(!folders.is_empty(), |d| {
            d.child(div().mb(px(6.)).child(filter_box("open-repos-filter", &repos_filter, window, cx)))
        })
        .when(!chips.is_empty(), |d| {
            d.child(div().flex().flex_col().flex_none().gap(px(2.)).mb(px(4.)).children(chips))
        })
        .children(scan_error.map(|e| error_text(format!("Couldn't scan: {e}"))))
        .child(
            div().id("open-yours-list").flex_1().min_h_0().overflow_y_scroll().restrict_scroll_to_axis().child(body),
        );
    let (recent, yours) = (crate::ui::anchor("open-box-recent", recent), crate::ui::anchor("open-box-yours", yours));
    let column = || div().flex().flex_col().flex_1().min_w_0().min_h_0().gap(px(GAP));
    // Tab goes box by box as they read: down a column, then the next one.
    let columns = match columns_at(window.viewport_size().width.as_f32()) {
        Columns::Three => div()
            .flex()
            .flex_1()
            .min_h_0()
            .gap(px(GAP))
            .child(column().child(recent))
            .child(middle)
            .child(column().child(yours)),
        Columns::Two => {
            div().flex().flex_1().min_h_0().gap(px(GAP)).child(column().child(recent).child(yours)).child(middle)
        }
    };
    page(
        view_tabs(this, id, window, cx),
        error,
        div().flex().flex_col().flex_1().min_h_0().children(banner).child(columns),
    )
}

/// The page around either view: its tabs, what went wrong opening something, then the view.
fn page(tabs: Stateful<Div>, error: Option<Div>, view: impl IntoElement) -> AnyElement {
    div()
        .id("open-screen")
        .key_context("OpenScreen")
        .on_action(|_: &crate::ui::modal::FocusNext, window, cx| window.focus_next(cx))
        .on_action(|_: &crate::ui::modal::FocusPrev, window, cx| window.focus_prev(cx))
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .overflow_hidden()
        .px(px(28.))
        .py(px(20.))
        .bg(theme::app_bg())
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .w_full()
                .max_w(px(1440.))
                .mx_auto()
                .child(tabs)
                .children(error)
                .child(view),
        )
        .into_any_element()
}
