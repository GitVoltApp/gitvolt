//! The create flyout: its form, the people and label rows, and the strip under it.

use super::create_state;
use super::draft::{MrDraft, squash_toggle};
use crate::app::{GitVolt, core_repo, icon};
use crate::forge::mrview::people::{Role, label_pill, limit_tip, max_of, person_chip, rm_button};
use crate::forge::search::{self, SearchOption, Source};
use crate::forge::text::{forge_name, mr_long_noun};
use crate::theme;
use crate::ui::controls;
use crate::ui::tooltip::tip;
use gitvolt_core::forge::ForgeKind;
use gitvolt_core::forge::create::CreateContext;
use gitvolt_core::forge::types::ForgeUser;
use gpui::prelude::*;
use gpui::*;
use std::collections::HashMap;
use std::rc::Rc;

type OnPicked = Rc<dyn Fn(String, &mut Window, &mut App)>;

/// A quiet dropdown: its text and a caret, the options in the app's menu.
fn quiet_select(
    key: &'static str,
    value: &str,
    shown: AnyElement,
    options: Vec<(String, String)>,
    on_change: OnPicked,
) -> AnyElement {
    let current = value.to_string();
    crate::ui::anchor(
        key,
        div()
            .id(key)
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .px(px(4.))
            .ml(px(-4.))
            .rounded(px(4.))
            .text_size(px(12.))
            .text_color(theme::text_secondary())
            .cursor_pointer()
            .hover(|s| s.bg(theme::control_hover_bg()).text_color(theme::text_normal()))
            .child(shown)
            .child(icon("chevron-down", 12., theme::text_secondary()))
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                cx.stop_propagation();
                let rows: Vec<crate::ui::menu::MenuRow> = options
                    .iter()
                    .map(|(v, label)| {
                        let (on, v2) = (on_change.clone(), v.clone());
                        crate::ui::menu::MenuRow::action(
                            format!("opt.{v}"),
                            label.clone(),
                            if *v == current { "check" } else { "" },
                            "",
                            move |window, cx| on(v2.clone(), window, cx),
                        )
                    })
                    .collect();
                let o = crate::ui::menu::OpenOptions {
                    initial: Some(format!("opt.{current}").into()),
                    narrow: true,
                    ..Default::default()
                };
                crate::ui::menu::open_below(key, rows, o, window, cx);
            }),
    )
    .into_any_element()
}

/// `+ Add`: a dashed pill.
fn add_pill(key: String, label: &'static str, off: bool) -> Stateful<Div> {
    div()
        .id(ElementId::Name(key.into()))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(4.))
        .h(px(24.))
        .px(px(8.))
        .rounded(px(12.))
        .border_1()
        .border_dashed()
        .border_color(theme::mix(theme::text_selected(), 0.18, theme::panel_bg1()))
        .text_size(px(12.))
        .text_color(theme::text_secondary())
        .when(off, |d| d.opacity(0.6))
        .when(!off, |d| d.cursor_pointer().hover(|s| s.border_color(theme::blue()).text_color(theme::text_normal())))
        .child(icon("plus", 12., theme::text_secondary()))
        .child(label)
}

fn ghost(id: impl Into<ElementId>, enabled: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .h(px(30.))
        .px(px(12.))
        .rounded(px(6.))
        .border_1()
        .border_color(theme::section_border())
        .text_color(if enabled { theme::text_normal() } else { theme::text_disabled() })
        .when(enabled, |d| d.cursor_pointer().hover(|s| s.bg(theme::control_hover_bg())))
}

fn head_btn(id: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .size(px(24.))
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .cursor_pointer()
        .hover(|d| d.bg(theme::control_hover_bg()))
}

fn field_label(text: &'static str, hint: Option<String>) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .text_size(px(11.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::text_secondary())
        .child(text)
        .when_some(hint, |d, h| {
            d.child(div().ml_auto().font_weight(FontWeight::NORMAL).text_color(theme::text_disabled()).child(h))
        })
}

#[allow(clippy::too_many_arguments)]
fn people_row(
    this: &GitVolt,
    tab: u32,
    kind: ForgeKind,
    role: Role,
    list: &[ForgeUser],
    limits: Option<&gitvolt_core::forge::types::PeopleLimits>,
    repo_remote: &str,
    me: Option<&ForgeUser>,
    disabled: bool,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    let max = max_of(limits, role);
    let count = list.len() as u32;
    let swap = max == Some(1) && count >= 1;
    let full = !swap && max.is_some_and(|m| count >= m);
    let name = format!("{} {}", if swap { "Replace" } else { "Add" }, role.noun());
    let text = if swap || full { max.map_or(name.clone(), |m| limit_tip(kind, role, m)) } else { name };
    let key = format!("create-add-{}", role.name());
    let (api, rt, weak, open_key, remote) =
        (this.api.clone(), this.rt.clone(), cx.weak_entity(), key.clone(), repo_remote.to_string());
    let current = list.to_vec();
    let add = tip(
        text.clone(),
        crate::ui::anchor(
            key.clone(),
            add_pill(key, if swap { "Replace" } else { "Add" }, full || disabled).when(!full && !disabled, |d| {
                d.on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    cx.stop_propagation();
                    let Some(at) = crate::ui::Ui::get(cx).anchor(&open_key) else { return };
                    let w = weak.clone();
                    let taken = current.iter().map(|u| u.id.to_string()).collect();
                    let source = Source::People { repo: core_repo(tab), remote: remote.clone() };
                    let on_pick = Rc::new(move |o: &SearchOption, cx: &mut App| {
                        let Some(user) = o.user.clone() else { return };
                        w.update(cx, |v, cx| {
                            v.create_update(tab, cx, move |d| {
                                let l = if role == Role::Reviewers { &mut d.reviewers } else { &mut d.assignees };
                                if max == Some(1) {
                                    l.clear();
                                }
                                l.push(user);
                            })
                        })
                        .ok();
                    });
                    search::open(
                        format!("create-search-{}", role.name()).into(),
                        role.name_plural().into(),
                        at,
                        true,
                        source,
                        taken,
                        api.clone(),
                        rt.clone(),
                        on_pick,
                        window,
                        cx,
                    );
                })
            }),
        ),
    );
    let mut chips = div().flex().flex_1().flex_wrap().items_center().gap(px(6.)).min_w_0();
    for u in list {
        let id = u.id;
        let rm = (!disabled).then(|| {
            rm_button(
                format!("create-rm-{}-{}", role.name(), u.username),
                &format!("Remove {}", u.name),
                move |v, cx| {
                    v.create_update(tab, cx, move |d| {
                        let l = if role == Role::Reviewers { &mut d.reviewers } else { &mut d.assignees };
                        l.retain(|x| x.id != id);
                    })
                },
                cx,
            )
        });
        chips = chips.child(person_chip(u, &u.name, rm));
    }
    // Kept in the row once assigned (hidden), so the row never reflows.
    let me_btn = (role == Role::Assignees).then_some(me).flatten().map(|m| {
        let assigned = list.iter().any(|u| u.id == m.id);
        let who = m.clone();
        div()
            .id("create-assign-me")
            .flex_none()
            .ml(px(4.))
            .text_size(px(11.5))
            .text_color(theme::link())
            .when(assigned, |d| d.invisible())
            .when(!assigned && !disabled, |d| {
                d.cursor_pointer().on_click(cx.listener(move |v, _, _, cx| {
                    let who = who.clone();
                    v.create_update(tab, cx, move |d| d.assignees.push(who));
                }))
            })
            .child("Assign to me")
    });
    let chips = chips.child(add).children(me_btn);
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .min_h(px(40.))
        .px(px(10.))
        .py(px(6.))
        .child(
            div()
                .flex_none()
                .w(px(92.))
                .text_size(px(12.))
                .text_color(theme::text_secondary())
                .child(role.name_plural()),
        )
        .child(chips)
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn labels_row(
    this: &GitVolt,
    tab: u32,
    kind: ForgeKind,
    labels: &[String],
    colors: &HashMap<String, Option<String>>,
    remote: &str,
    disabled: bool,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    let (api, rt, weak, remote) = (this.api.clone(), this.rt.clone(), cx.weak_entity(), remote.to_string());
    let list: Vec<String> = labels.to_vec();
    let add = tip(
        "Add label",
        crate::ui::anchor(
            "create-add-label",
            add_pill("create-add-label".to_string(), "Add", disabled).when(!disabled, |d| {
                d.on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    cx.stop_propagation();
                    let Some(at) = crate::ui::Ui::get(cx).anchor("create-add-label") else { return };
                    let w = weak.clone();
                    let source = Source::Labels {
                        repo: core_repo(tab),
                        remote: remote.clone(),
                        limit: if kind == ForgeKind::GitHub { 300 } else { 50 },
                    };
                    let on_pick = Rc::new(move |o: &SearchOption, cx: &mut App| {
                        let (name, color) = (o.key.clone(), o.color.clone());
                        w.update(cx, |v, cx| {
                            if let Some(ui) = v.tabs.iter_mut().find(|t| t.id == tab).and_then(|t| t.create.as_mut()) {
                                ui.colors.insert(name.clone(), color);
                            }
                            v.create_update(tab, cx, move |d| {
                                if !d.labels.contains(&name) {
                                    d.labels.push(name);
                                }
                            });
                        })
                        .ok();
                    });
                    search::open(
                        "create-search-labels".into(),
                        "Labels".into(),
                        at,
                        true,
                        source,
                        list.clone(),
                        api.clone(),
                        rt.clone(),
                        on_pick,
                        window,
                        cx,
                    );
                })
            }),
        ),
    );
    let mut chips = div().flex().flex_1().flex_wrap().items_center().gap(px(6.)).min_w_0();
    for l in labels {
        let name = l.clone();
        let rm = (!disabled).then(|| {
            rm_button(
                format!("create-rm-label-{l}"),
                &format!("Remove {l}"),
                move |v, cx| {
                    let name = name.clone();
                    v.create_update(tab, cx, move |d| d.labels.retain(|x| *x != name))
                },
                cx,
            )
        });
        chips = chips.child(label_pill(l, colors.get(l).and_then(|c| c.as_deref()), rm));
    }
    let chips = chips.child(add);
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .min_h(px(40.))
        .px(px(10.))
        .py(px(6.))
        .child(div().flex_none().w(px(92.)).text_size(px(12.)).text_color(theme::text_secondary()).child("Labels"))
        .child(chips)
        .into_any_element()
}

/// The flyout, when one's open in the shown tab.
pub(crate) fn create_flyout(
    this: &mut GitVolt,
    room: f32,
    window: &mut Window,
    cx: &mut Context<GitVolt>,
) -> Option<AnyElement> {
    let t = this.tabs.get(this.active)?;
    let tab = t.id;
    let ui = t.create.as_ref()?;
    if t.diff.is_some() || t.history.is_some() {
        return None;
    }
    let width = crate::forge::mrview::flyout_width(this.profile["flyoutWidth"].as_f64().map(|w| w as f32), room);

    let close = tip(
        "Close (Esc)",
        crate::ui::anchor(
            "create-close",
            head_btn("create-close")
                .on_click(cx.listener(move |v, _, _, cx| v.forge_close_create(tab, cx)))
                .child(icon("x", 14., theme::text_secondary())),
        ),
    );

    let c = ui.ctx.clone();
    let d = ui.draft.clone();
    let heading = match &c {
        Some(c) => {
            let noun = mr_long_noun(c.project.kind);
            let color = match c.project.kind {
                ForgeKind::GitLab => theme::forge_gitlab(),
                ForgeKind::GitHub => theme::text_selected(),
                ForgeKind::Forgejo => theme::forge_forgejo(),
            };
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap(px(6.))
                .child(icon(crate::forge::text::mark_icon(c.project.kind), 16., color))
                .child(div().flex_none().child(format!("New {noun}")))
                .child(
                    div()
                        .min_w_0()
                        .ml(px(2.))
                        .truncate()
                        .text_size(px(12.))
                        .font_weight(FontWeight::NORMAL)
                        .text_color(theme::text_secondary())
                        .child(c.project.path.clone()),
                )
        }
        None => div().flex_1().min_w_0().child(ui.heading.clone()),
    };
    let head = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .pt(px(8.))
        .pb(px(8.))
        .pl(px(12.))
        .pr(px(8.))
        .border_b_1()
        .border_color(theme::section_border())
        .text_size(px(14.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::text_selected())
        .child(heading)
        .child(close);

    let mut body = div()
        .id("create-body")
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .restrict_scroll_to_axis()
        .gap(px(14.))
        .pt(px(14.))
        .pb(px(14.))
        .px(px(14.))
        .track_scroll(&ui.scroll);
    let mut foot: Option<AnyElement> = None;
    match (&ui.problem, &c, &d) {
        (Some(p), _, _) => {
            body = body.child(div().text_color(theme::red()).child(p.clone()));
            if ui.saved {
                foot = Some(
                    div()
                        .flex()
                        .flex_1()
                        .justify_end()
                        .child(crate::ui::anchor(
                            "create-discard",
                            ghost("create-discard", true)
                                .child("Discard draft")
                                .on_click(cx.listener(move |v, _, _, cx| v.create_discard(tab, cx))),
                        ))
                        .into_any_element(),
                );
            }
        }
        (None, Some(c), Some(d)) => {
            let (b, f) = create_form(this, tab, c, d, window, cx);
            body = body.children(b);
            foot = Some(f);
        }
        _ => body = body.child(div().text_color(theme::text_secondary()).child("Loading…")),
    }
    let frame = crate::ui::anchor(
        "flyout-frame",
        div()
            .id("create-flyout")
            .key_context("MrView")
            .occlude()
            .child(crate::ui::spin::cover())
            .relative()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(width))
            .h_full()
            .min_h_0()
            .bg(theme::panel_bg1())
            .text_color(theme::text_normal())
            .border_r_1()
            .border_color(theme::section_border())
            .child(crate::ui::flyout_shadow(width))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_key_down(cx.listener(move |v, e: &KeyDownEvent, _, cx| {
                if e.keystroke.key == "escape" && !e.keystroke.modifiers.modified() {
                    v.create_escape(tab, cx);
                    cx.stop_propagation();
                }
            }))
            .child(crate::ui::anchor(format!("{}create", crate::ui::toast::FLYOUT_HEAD), head))
            .child(body)
            .when_some(foot, |d, f| {
                d.child(
                    div()
                        .flex()
                        .flex_none()
                        .px(px(14.))
                        .py(px(12.))
                        .border_t_1()
                        .border_color(theme::section_border())
                        .child(f),
                )
            })
            .child(
                div()
                    .id("create-resize")
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right(px(-3.))
                    .w(px(6.))
                    .cursor(CursorStyle::ResizeLeftRight)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |v, e: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            if e.click_count == 2 {
                                v.mr_set_width(None, false, cx);
                                return;
                            }
                            v.mr_drag = Some((e.position.x.as_f32(), width, false));
                        }),
                    ),
            ),
    )
    .into_any_element();
    Some(frame)
}

fn create_form(
    this: &mut GitVolt,
    tab: u32,
    c: &CreateContext,
    d: &MrDraft,
    window: &mut Window,
    cx: &mut Context<GitVolt>,
) -> (Vec<AnyElement>, AnyElement) {
    let Some((t, ui)) = this.tabs.iter().find(|t| t.id == tab).and_then(|t| Some((t, t.create.as_ref()?))) else {
        return (Vec::new(), div().into_any_element());
    };
    let state = create_state(t, ui, d, c);
    let kind = c.project.kind;
    let noun = mr_long_noun(kind);
    let busy = ui.busy;
    let branch = ui.branch.clone();
    let names = ui.choices.clone();
    let remote_opts: Vec<(String, String)> = names.iter().map(|r| (r.clone(), r.clone())).collect();
    let weak = cx.weak_entity();
    let on_remote = |source: bool| -> OnPicked {
        let w = weak.clone();
        Rc::new(move |v: String, window: &mut Window, cx: &mut App| {
            w.update(cx, |this, cx| {
                this.create_move(
                    tab,
                    move |r| if source { r.source_remote = v } else { r.target_remote = v },
                    window,
                    cx,
                )
            })
            .ok();
        })
    };
    let end_head = |caption: &'static str| {
        div()
            .font_features(crate::glyphs::spacing(0.06))
            .text_size(px(10.5))
            .text_color(theme::text_disabled())
            .child(caption.to_uppercase())
    };
    let name_el = |name: String| {
        tip(
            name.clone(),
            div()
                .min_w_0()
                .truncate()
                .font_family(crate::app::MONO_FONT)
                .text_size(px(12.5))
                .text_color(theme::text_selected())
                .child(name),
        )
    };
    let targets: Vec<String> = t
        .side
        .sections
        .iter()
        .flat_map(|s| &s.items)
        .filter_map(|i| match &i.kind {
            crate::sidebar::ItemKind::Remote { remote, .. } if *remote == d.target_remote && i.name != "HEAD" => {
                Some(i.name.clone())
            }
            _ => None,
        })
        .collect();
    let current_target = d.target_branch.clone();
    let w = weak.clone();
    let pick_target = crate::ui::anchor(
        "create-target",
        div()
            .id("create-target")
            .flex()
            .items_center()
            .gap(px(4.))
            .min_w_0()
            .mt(px(-1.))
            .px(px(4.))
            .ml(px(-4.))
            .rounded(px(4.))
            .cursor_pointer()
            .hover(|s| s.bg(theme::control_hover_bg()))
            .child(name_el(d.target_branch.clone()))
            .child(icon("chevron-down", 12., theme::text_secondary()))
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                cx.stop_propagation();
                let items = targets
                    .iter()
                    .map(|n| crate::ui::picker::PickItem {
                        id: n.clone().into(),
                        label: n.clone().into(),
                        detail: None,
                        icon: None,
                        current: *n == current_target,
                        tooltip: None,
                    })
                    .collect();
                let w = w.clone();
                crate::ui::picker::open_below(
                    "create-target",
                    items,
                    "Target branch",
                    None,
                    move |item, window, cx| {
                        let name = item.id.to_string();
                        w.update(cx, |this, cx| this.create_move(tab, move |r| r.target_branch = name, window, cx))
                            .ok();
                    },
                    window,
                    cx,
                );
            }),
    );
    let from_end = div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .flex_1()
        .min_w_0()
        .px(px(12.))
        .py(px(10.))
        .child(end_head("From"))
        .child(name_el(state.source_branch.clone()))
        .child(div().flex().child(quiet_select(
            "create-source-remote",
            &d.source_remote,
            div().child(d.source_remote.clone()).into_any_element(),
            remote_opts.clone(),
            on_remote(true),
        )));
    let into_end = div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .flex_1()
        .min_w_0()
        .px(px(12.))
        .py(px(10.))
        .child(end_head("Into"))
        .child(pick_target)
        .child(div().flex().child(quiet_select(
            "create-target-remote",
            &d.target_remote,
            div().child(d.target_remote.clone()).into_any_element(),
            remote_opts,
            on_remote(false),
        )));
    let counts: AnyElement = match ui.stats {
        None => div()
            .text_color(theme::text_disabled())
            .child(format!("{}/{} isn't fetched: no counts yet", d.target_remote, d.target_branch))
            .into_any_element(),
        Some((files, added, deleted)) => {
            let bold = |n: String, word: &'static str| {
                div()
                    .flex()
                    .gap(px(3.))
                    .child(div().font_weight(FontWeight::SEMIBOLD).text_color(theme::text_normal()).child(n))
                    .child(word)
            };
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .when_some(c.first_commit.as_ref(), |e, f| {
                    e.child(bold(f.count.to_string(), if f.count == 1 { "commit" } else { "commits" }))
                })
                .child(bold(files.to_string(), if files == 1 { "file" } else { "files" }))
                .child(div().text_color(theme::green()).child(format!("+{added}")))
                .child(div().text_color(theme::red()).child(format!("−{deleted}")))
                .into_any_element()
        }
    };
    let commits_open = ui.commits_open;
    let toggle = (!ui.commits.is_empty()).then(|| {
        div()
            .id("create-commits-toggle")
            .flex()
            .ml_auto()
            .items_center()
            .gap(px(4.))
            .text_color(theme::text_secondary())
            .cursor_pointer()
            .child(if commits_open { "Hide commits" } else { "Show commits" })
            .child(icon(if commits_open { "chevron-up" } else { "chevron-down" }, 12., theme::text_secondary()))
            .on_click(cx.listener(move |v, _, _, cx| {
                if let Some(u) = v.tabs.iter_mut().find(|t| t.id == tab).and_then(|t| t.create.as_mut()) {
                    u.commits_open = !u.commits_open;
                }
                cx.notify();
            }))
    });
    let commit_list = commits_open.then(|| {
        let mut list = div()
            .id("create-commits")
            .flex()
            .flex_col()
            .py(px(4.))
            .max_h(px(200.))
            .overflow_y_scroll()
            .restrict_scroll_to_axis()
            .border_t_1()
            .border_color(theme::section_border());
        for (i, (sha, summary)) in ui.commits.iter().enumerate() {
            let s2 = sha.clone();
            list = list.child(
                div()
                    .id(("create-commit", i))
                    .flex()
                    .items_baseline()
                    .gap(px(8.))
                    .px(px(12.))
                    .py(px(3.))
                    .text_size(px(12.))
                    .text_color(theme::text_normal())
                    .cursor_pointer()
                    .hover(|d| d.bg(theme::hover_row()))
                    .child(
                        div()
                            .flex_none()
                            .font_family(crate::app::MONO_FONT)
                            .text_color(theme::text_secondary())
                            .child(sha.chars().take(7).collect::<String>()),
                    )
                    .child(div().min_w_0().truncate().child(summary.clone()))
                    .on_click(cx.listener(move |v, _, _, cx| v.go_to_sha(&s2, cx))),
            );
        }
        list
    });
    // Not there, or not all of it: what's in the MR/PR is what's on the remote.
    let strip: Option<AnyElement> = if !state.on_remote {
        let local = t.local_branch(&branch);
        let elsewhere = state.push_elsewhere;
        let label = format!("Push {branch}{}", if elsewhere { "…" } else { "" });
        let ctx = t.write_target();
        let btn = local.map(|b| {
            crate::ui::anchor(
                "create-push",
                crate::forge::mrview::header::mr_primary("create-push", true).child(label).on_click(cx.listener(
                    move |v, _, _, cx| {
                        if elsewhere {
                            v.open_push_upstream(ctx.clone(), b.clone(), crate::ui::arm::Origin::None, cx);
                        } else {
                            v.push_branch(ctx.clone(), b.clone(), crate::ui::arm::Origin::None, cx);
                        }
                    },
                )),
            )
        });
        Some(flow_strip(
            div()
                .flex()
                .gap(px(4.))
                .flex_wrap()
                .child(div().font_family(crate::app::MONO_FONT).child(state.source_branch.clone()))
                .child(format!("isn't on {} yet.", d.source_remote))
                .into_any_element(),
            btn.map(IntoElement::into_any_element),
        ))
    } else if state.unpushed != Some(0) {
        let text = match state.unpushed {
            None => format!("{branch} differs from {}/{}", d.source_remote, state.source_branch),
            Some(1) => "1 commit isn't pushed yet".to_string(),
            Some(n) => format!("{n} commits aren't pushed yet"),
        };
        Some(flow_strip(
            div().child(format!("{text}: the {noun} has what's on {}.", d.source_remote)).into_any_element(),
            None,
        ))
    } else {
        None
    };
    let flow = div()
        .id("create-flow")
        .flex_none()
        .rounded(px(8.))
        .border_1()
        .border_color(theme::section_border())
        .bg(theme::panel_bg1())
        .overflow_hidden()
        .child(
            div()
                .flex()
                .items_stretch()
                .child(from_end)
                .child(div().flex().flex_none().w(px(28.)).items_center().justify_center().child(icon(
                    "arrow-right",
                    16.,
                    theme::text_secondary(),
                )))
                .child(into_end),
        )
        .child(
            div()
                .min_h(px(31.))
                .flex()
                .items_center()
                .px(px(12.))
                .py(px(6.))
                .text_size(px(12.))
                .border_t_1()
                .border_color(theme::section_border())
                .bg(theme::panel_bg())
                .child(counts)
                .children(toggle),
        )
        .children(commit_list)
        .children(strip);

    let from_first = c.first_commit.as_ref().is_some_and(|f| !f.summary.is_empty() && f.summary == d.title);
    let title_el = ui.title.clone().map(|i| {
        crate::ui::anchor(
            "create-title",
            div()
                .id("create-title")
                .px(px(10.))
                .py(px(7.))
                .rounded(px(6.))
                .border_1()
                .border_color(if i.read(cx).is_focused(window) { theme::blue() } else { theme::wip_input_border() })
                .bg(theme::wip_input_bg())
                .text_size(px(14.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::text_selected())
                .child(i),
        )
    });
    let template_opts: Vec<(String, String)> = std::iter::once((String::new(), "No template".to_string()))
        .chain(c.templates.iter().map(|t| (t.path.clone(), t.name.clone())))
        .collect();
    let template_name = c
        .templates
        .iter()
        .find(|t| Some(&t.path) == d.template.as_ref())
        .map_or("none".to_string(), |t| t.name.clone());
    let w = weak.clone();
    let on_template: OnPicked = Rc::new(move |p: String, _: &mut Window, cx: &mut App| {
        w.update(cx, |this, cx| this.create_choose_template(tab, p, cx)).ok();
    });
    let chosen = d.template.clone().unwrap_or_default();
    if let Some(f) = ui.description.clone() {
        f.update(cx, |f, _| {
            f.set_toolbar(Rc::new(move |_| {
                let shown = div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(icon("file-text", 13., theme::text_secondary()))
                    .child(format!("Template: {template_name}"))
                    .into_any_element();
                quiet_select("create-template", &chosen, shown, template_opts.clone(), on_template.clone())
            }));
        });
    }
    let desc = ui.description.clone();
    let limits = ui.limits;
    let (me, colors, reviewers, assignees, labels, target_remote) = (
        ui.me.clone(),
        ui.colors.clone(),
        d.reviewers.clone(),
        d.assignees.clone(),
        d.labels.clone(),
        d.target_remote.clone(),
    );
    let mut out: Vec<AnyElement> = vec![flow.into_any_element()];
    out.push(
        div()
            .flex()
            .flex_col()
            .gap(px(5.))
            .min_w_0()
            .child(field_label("Title", from_first.then(|| "from the first commit".to_string())))
            .children(title_el)
            .into_any_element(),
    );
    let hint = c.templates_local.then(|| format!("Templates from the local copy of {}", d.target_branch));
    out.push(
        div()
            .flex()
            .flex_col()
            .gap(px(5.))
            .min_w_0()
            .child(field_label("Description", hint))
            .children(desc)
            .into_any_element(),
    );
    let t_people = (
        people_row(this, tab, kind, Role::Reviewers, &reviewers, limits.as_ref(), &target_remote, None, busy, cx),
        people_row(
            this,
            tab,
            kind,
            Role::Assignees,
            &assignees,
            limits.as_ref(),
            &target_remote,
            me.as_ref(),
            busy,
            cx,
        ),
        labels_row(this, tab, kind, &labels, &colors, &target_remote, busy, cx),
    );
    out.push(
        div()
            .flex()
            .flex_col()
            .rounded(px(8.))
            .border_1()
            .border_color(theme::section_border())
            .child(t_people.0)
            .child(div().h(px(1.)).bg(theme::section_border()))
            .child(t_people.1)
            .child(div().h(px(1.)).bg(theme::section_border()))
            .child(t_people.2)
            .into_any_element(),
    );
    if kind == ForgeKind::GitLab {
        let squash = squash_toggle(&c.settings);
        let on_squash = if squash.locked { squash.value } else { d.squash == Some(true) };
        let desc_squash = squash.caption.map_or(format!("One commit on {}", d.target_branch), str::to_string);
        let w1 = weak.clone();
        let w2 = weak.clone();
        out.push(
            div()
                .flex()
                .flex_col()
                .gap(px(5.))
                .child(field_label("When merged", None))
                .child(
                    div()
                        .flex()
                        .gap(px(16.))
                        .child(flyout_switch(
                            "create-squash",
                            squash.locked || busy,
                            controls::switch(
                                "create-squash",
                                on_squash,
                                "Squash commits",
                                Some(desc_squash.into()),
                                squash.locked || busy,
                                None,
                                move |v, _, cx| {
                                    w1.update(cx, |this, cx| this.create_update(tab, cx, move |d| d.squash = Some(v)))
                                        .ok();
                                },
                            ),
                        ))
                        .child(flyout_switch(
                            "create-delete",
                            busy,
                            controls::switch(
                                "create-delete",
                                d.delete_source_branch == Some(true),
                                "Delete the source branch",
                                Some(format!("On {}, after the merge", d.source_remote).into()),
                                busy,
                                None,
                                move |v, _, cx| {
                                    w2.update(cx, |this, cx| {
                                        this.create_update(tab, cx, move |d| d.delete_source_branch = Some(v))
                                    })
                                    .ok();
                                },
                            ),
                        )),
                )
                .into_any_element(),
        );
    }

    // The footer's above the buttons: always in view, and the buttons never move.
    let Some(ui) = this.tabs.iter().find(|t| t.id == tab).and_then(|t| t.create.as_ref()) else {
        return (Vec::new(), div().into_any_element());
    };
    let blocked_shown = state.blocked.clone().filter(|_| state.on_remote);
    let messages = div()
        .flex()
        .flex_col()
        .gap(px(2.))
        .text_size(px(12.))
        .children(ui.route_error.clone().map(|e| div().text_color(theme::red()).child(e)))
        .children(ui.error.clone().map(|e| div().text_color(theme::red()).child(e)))
        .children(blocked_shown.map(|b| div().text_color(theme::text_secondary()).child(b)));
    let can = state.blocked.is_none() && !busy;
    let label = if busy {
        "Creating…".to_string()
    } else if d.draft {
        format!("Create draft {noun}")
    } else {
        format!("Create {noun}")
    };
    let primary = crate::ui::anchor(
        "create-submit",
        div()
            .id("create-submit")
            .flex()
            .flex_none()
            .items_center()
            .h(px(30.))
            .px(px(12.))
            .when(can, |e| e.bg(theme::blue()).text_color(theme::text_on_accent()).cursor_pointer())
            .when(!can, |e| e.bg(theme::control_bg()).text_color(theme::text_disabled()))
            .font_weight(FontWeight::SEMIBOLD)
            .child(label)
            .when(can, |e| e.on_click(cx.listener(move |v, _, _, cx| v.create_submit(tab, None, cx)))),
    );
    let as_draft = d.draft;
    let wk = weak.clone();
    let caret = tip(
        "More create options",
        crate::ui::anchor(
            "create-caret",
            div()
                .id("create-caret")
                .flex()
                .flex_none()
                .items_center()
                .h(px(30.))
                .px(px(8.))
                .border_l_1()
                .border_color(theme::shadow_popup())
                .when(can, |e| e.bg(theme::blue()).cursor_pointer())
                .when(!can, |e| e.bg(theme::control_bg()))
                .child(icon("chevron-down", 13., if can { theme::text_on_accent() } else { theme::text_disabled() }))
                .when(can, |e| {
                    e.on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        cx.stop_propagation();
                        let (w1, w2) = (wk.clone(), wk.clone());
                        let rows = vec![
                            crate::ui::menu::MenuRow::action(
                                "create.ready",
                                format!("Create {noun}"),
                                "git-pull-request",
                                format!("Create the {noun}, ready for review"),
                                move |_, cx| {
                                    w1.update(cx, |v, cx| v.create_submit(tab, Some(false), cx)).ok();
                                },
                            ),
                            crate::ui::menu::MenuRow::action(
                                "create.draft",
                                "Create as draft",
                                "git-pull-request-draft",
                                format!("Create the {noun} as a draft"),
                                move |_, cx| {
                                    w2.update(cx, |v, cx| v.create_submit(tab, Some(true), cx)).ok();
                                },
                            ),
                        ];
                        let o = crate::ui::menu::OpenOptions {
                            initial: Some(if as_draft { "create.draft".into() } else { "create.ready".into() }),
                            ..Default::default()
                        };
                        crate::ui::menu::open_below("create-caret", rows, o, window, cx);
                    })
                }),
        ),
    );
    let actions = div()
        .flex()
        .flex_1()
        .flex_wrap()
        .items_center()
        .gap(px(8.))
        .child(crate::ui::anchor(
            "create-on-forge",
            ghost("create-on-forge", !busy)
                .child(format!("Continue on {}", forge_name(kind)))
                .child(icon("external-link", 12., theme::text_secondary()))
                .when(!busy, |e| e.on_click(cx.listener(move |v, _, _, cx| v.create_on_forge(tab, cx)))),
        ))
        .when(ui.saved, |e| {
            e.child(crate::ui::anchor(
                "create-discard",
                ghost("create-discard", !busy)
                    .child(if ui.discard_arm { "Click again to discard" } else { "Discard draft" })
                    .when(ui.discard_arm, |d| d.text_color(theme::red()))
                    .when(!busy, |d| {
                        d.on_click(cx.listener(move |v, _, _, cx| {
                            let armed = v
                                .tabs
                                .iter()
                                .find(|t| t.id == tab)
                                .and_then(|t| t.create.as_ref())
                                .is_some_and(|u| u.discard_arm);
                            if armed {
                                v.create_discard(tab, cx);
                            } else if let Some(u) =
                                v.tabs.iter_mut().find(|t| t.id == tab).and_then(|t| t.create.as_mut())
                            {
                                u.discard_arm = true;
                                cx.notify();
                            }
                        }))
                    }),
            ))
        })
        .child(div().flex_1())
        .child(div().flex().flex_none().rounded(px(6.)).overflow_hidden().child(primary).child(caret));
    (out, div().flex().flex_1().min_w_0().flex_col().gap(px(8.)).child(messages).child(actions).into_any_element())
}

fn flow_strip(msg: AnyElement, action: Option<AnyElement>) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(px(10.))
        .min_h(px(42.))
        .pl(px(12.))
        .pr(px(10.))
        .py(px(6.))
        .border_t_1()
        .border_color(theme::mix(theme::orange(), 0.35, theme::section_border()))
        .bg(theme::mix(theme::orange(), 0.1, theme::panel_bg1()))
        .text_size(px(12.))
        .text_color(theme::text_normal())
        .child(icon("triangle-alert", 14., theme::orange()))
        .child(div().flex_1().min_w_0().child(msg))
        .children(action)
        .into_any_element()
}

/// A switch in a flyout: an enabled one is a stop of the flyout's Tab ring, by its anchor, so Space and Enter press it.
pub(crate) fn flyout_switch(key: &'static str, disabled: bool, switch: Stateful<Div>) -> AnyElement {
    if disabled {
        return switch.into_any_element();
    }
    crate::ui::anchor(key, switch).into_any_element()
}
