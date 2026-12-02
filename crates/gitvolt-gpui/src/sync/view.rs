//! The Fetch/Pull and Push menus' rows, and the Push panel.

use super::branches::LocalBranch;
use super::labels::{SyncMode, nothing_to_push, push_label};
use super::push::PushOpts;
use crate::app::GitVolt;
use crate::ui::arm::Origin;
use crate::ui::controls::{self, ButtonKind, check_row};
use crate::ui::input::{InputEvent, TextInput};
use crate::ui::menu::{MenuRow, Variant};
use crate::ui::modal;
use crate::write::WriteCtx;
use gpui::prelude::*;
use gpui::*;
use std::rc::Rc;

/// The Fetch/Pull ▾: the default action's choices; picking sets it and runs nothing.
pub(crate) fn sync_menu_rows(mode: SyncMode, this: &WeakEntity<GitVolt>) -> Vec<MenuRow> {
    let mut rows = vec![MenuRow::note("Select a default pull/fetch operation to execute when clicking this button", 2)];
    for (m, label) in [
        (SyncMode::FetchAll, "Fetch All"),
        (SyncMode::FfOrMerge, "Pull (fast-forward if possible)"),
        (SyncMode::FfOnly, "Pull (fast-forward only)"),
        (SyncMode::Rebase, "Pull (rebase)"),
    ] {
        let weak = this.clone();
        rows.push(
            MenuRow::action(format!("fetch.{}", m.key()), label, "", label, move |_, cx| {
                weak.update(cx, |v, cx| v.set_sync_mode(m, cx)).ok();
            })
            .radio(m == mode),
        );
    }
    rows
}

/// The Push ▾: the same-named remote branches to track, Other branch…, Force push (with lease)….
pub(crate) fn push_menu_rows(v: &GitVolt, this: &WeakEntity<GitVolt>) -> Vec<MenuRow> {
    let Some(tab) = v.tabs.get(v.active) else { return Vec::new() };
    let Some(b) = tab.head_branch().and_then(|n| tab.local_branch(&n)) else { return Vec::new() };
    let ctx = tab.write_target();
    let mut rows = Vec::new();
    for (group, branches) in tab.remote_groups() {
        for (name, full, _) in branches.into_iter().filter(|x| x.0 == b.name) {
            let current = b.upstream.as_deref() == Some(full.as_str());
            let (weak, c, branch, g, n) = (this.clone(), ctx.clone(), b.name.clone(), group.clone(), name.clone());
            rows.push(MenuRow::action(
                format!("push.upstream.{group}"),
                format!("{group}/{name}"),
                if current { "circle-dot" } else { "circle" },
                if current {
                    format!("{} tracks {group}/{name}", b.name)
                } else {
                    format!("Track {group}/{name} (pushes nothing)")
                },
                move |_, cx| {
                    let (c, branch, g, n) = (c.clone(), branch.clone(), g.clone(), n.clone());
                    weak.update(cx, |v, cx| v.set_upstream(c, branch, Some((g, n)), cx)).ok();
                },
            ));
        }
    }
    let (w1, c1, name) = (this.clone(), ctx.clone(), b.name.clone());
    rows.push(MenuRow::action(
        "push.otherBranch",
        "Other branch…",
        "arrow-up-right",
        format!("Choose the remote branch {} tracks", b.name),
        move |_, cx| {
            let (c, name) = (c1.clone(), name.clone());
            w1.update(cx, |v, cx| v.pick_upstream(c, name, cx)).ok();
        },
    ));
    rows.push(MenuRow::Separator);
    let (w2, target) = (this.clone(), b.push_target.clone());
    let force = MenuRow::action(
        "push.force",
        "Force push (with lease)…",
        "shield-alert",
        format!(
            "Replace {} with {}, only if nobody else pushed since your last fetch",
            target.as_deref().unwrap_or("the remote branch"),
            b.name
        ),
        {
            let b = b.clone();
            move |window, cx| {
                let (ctx, b) = (ctx.clone(), b.clone());
                let origin = Origin::current(cx);
                w2.update(cx, |v, cx| v.force_push(ctx, b, origin, window, cx)).ok();
            }
        },
    );
    rows.push(force.disabled_if(target.is_none().then(|| format!("{} has no push target", b.name))));
    rows
}

/// The Sync group's Pull and Push on a commit's or chip's menu.
pub(crate) fn sync_rows(v: &GitVolt, b: &LocalBranch, this: &WeakEntity<GitVolt>) -> Vec<MenuRow> {
    let Some(tab) = v.tabs.get(v.active) else { return Vec::new() };
    let ctx = tab.write_target();
    let mut rows = Vec::new();
    if b.upstream.is_some() && !b.gone {
        let up = b.upstream_short().unwrap_or_default();
        let not_here = (!b.is_head).then(|| format!("{} isn't checked out: it can only be fast-forwarded", b.name));
        let run = |mode: &'static str| -> crate::ui::Action {
            let (weak, ctx, head, name) = (this.clone(), ctx.clone(), b.is_head, b.name.clone());
            Rc::new(move |_: &mut Window, cx: &mut App| {
                let (ctx, branch) = (ctx.clone(), (!head).then(|| name.clone()));
                weak.update(cx, |v, cx| v.pull(ctx, mode, branch, Origin::None, cx)).ok();
            })
        };
        let plain = run("ffOnly");
        let variant = |id: &str, label: &str, tip: String, run: crate::ui::Action, off: Option<String>| Variant {
            id: id.to_string().into(),
            label: Some(label.to_string().into()),
            icon: None,
            tooltip: tip.into(),
            run,
            disabled: off.map(Into::into),
        };
        rows.push(
            MenuRow::action(
                "sync.pull",
                "Pull",
                "git-pull-request",
                format!("Pull {up} into {} (fast-forward only)", b.name),
                move |w, cx| plain(w, cx),
            )
            .variants(
                vec![
                    variant("ffOnly", "ff-only", "Fast-forward only".into(), run("ffOnly"), None),
                    variant(
                        "rebase",
                        "rebase",
                        format!("Rebase {} onto {up}", b.name),
                        run("rebase"),
                        not_here.clone(),
                    ),
                    variant("merge", "merge", format!("Merge {up} into {}", b.name), run("ffOrMerge"), not_here),
                ],
                Some("ffOnly"),
            ),
        );
    }
    if !nothing_to_push(b) {
        let (w1, c1, b1) = (this.clone(), ctx.clone(), b.clone());
        let row = MenuRow::action("sync.push", "Push", "arrow-up-from-line", push_label(b), move |_, cx| {
            let (c, bb) = (c1.clone(), b1.clone());
            w1.update(cx, |v, cx| v.push_branch(c, bb, Origin::None, cx)).ok();
        });
        rows.push(match &b.push_target {
            Some(target) => {
                let (w2, c2, b2) = (this.clone(), ctx.clone(), b.clone());
                let force = Variant {
                    id: "sync.push.force".into(),
                    label: Some("force-with-lease".into()),
                    icon: None,
                    tooltip: format!(
                        "Replace {target} with {}, only if nobody else pushed since your last fetch",
                        b.name
                    )
                    .into(),
                    run: Rc::new(move |window, cx| {
                        let (c, bb) = (c2.clone(), b2.clone());
                        let origin = Origin::current(cx);
                        w2.update(cx, |v, cx| v.force_push(c, bb, origin, window, cx)).ok();
                    }),
                    disabled: None,
                };
                row.variants(vec![force], None)
            }
            None => row,
        });
    }
    rows
}

/// The panel that asks where: remote, branch name and Track it.
pub(super) fn push_panel(
    ctx: WriteCtx,
    b: LocalBranch,
    remotes: Vec<String>,
    anchor: Option<Bounds<Pixels>>,
    this: WeakEntity<GitVolt>,
    window: &mut Window,
    cx: &mut App,
) {
    const ID: &str = "push-upstream";
    let input = cx.new(|cx| {
        let mut i = TextInput::new(cx);
        i.set_text(&b.name, cx);
        i
    });
    let remote = Rc::new(std::cell::RefCell::new(remotes[0].clone()));
    let track = Rc::new(std::cell::Cell::new(true));
    let submit: crate::ui::Action = {
        let (input, remote, track, this, ctx, b) = (input.clone(), remote.clone(), track.clone(), this, ctx, b.clone());
        Rc::new(move |window, cx| {
            let branch = input.read(cx).text().trim().to_string();
            if branch.is_empty() {
                return;
            }
            modal::close(ID, window, cx);
            let opts = PushOpts {
                target: Some((remote.borrow().clone(), branch)),
                set_upstream: Some(track.get()),
                lease: None,
            };
            let (ctx, b) = (ctx.clone(), b.clone());
            this.update(cx, |v, cx| v.send_push(ctx, b, opts, Origin::None, cx)).ok();
        })
    };
    let handle = window.window_handle();
    let enter = cx.subscribe(&input, {
        let submit = submit.clone();
        move |_, e: &InputEvent, cx| match e {
            InputEvent::Submit { .. } => {
                let submit = submit.clone();
                handle.update(cx, move |_, window, cx| window.defer(cx, move |window, cx| submit(window, cx))).ok();
            }
            InputEvent::Changed => cx.refresh_windows(),
            _ => {}
        }
    });
    let name = b.name;
    let stops = [cx.focus_handle().tab_stop(true), cx.focus_handle().tab_stop(true), cx.focus_handle().tab_stop(true)];
    // Push takes the keyboard: Enter goes, and Tab reaches the field.
    let focus = stops[2].clone();
    let mut m = modal::Modal::new(ID, move |window, cx| {
        let branch_w = crate::ui::text_width(input.read(cx).text(), 13., FontWeight::NORMAL, cx) + 34.;
        let options: controls::SelectOptions<String> =
            Rc::new(remotes.iter().map(|r| (r.clone(), SharedString::from(r.clone()), None)).collect());
        let chosen = remote.borrow().clone();
        let set = remote.clone();
        let select = controls::select(
            "push-remote",
            chosen,
            options,
            None,
            Rc::new(move |v: &String, _: &mut Window, cx: &mut App| {
                *set.borrow_mut() = v.clone();
                cx.refresh_windows();
            }),
            cx,
        );
        let ok = !input.read(cx).text().trim().is_empty();
        let (s, s2, t, t2) = (submit.clone(), submit.clone(), track.clone(), track.clone());
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.))
                    .child(format!("Push {name} to"))
                    .child(div().flex().flex_none().w(px(110.)).child(select))
                    .child("/")
                    .child(
                        div()
                            .flex_none()
                            .w(px(branch_w.max(220.)))
                            .h(px(28.))
                            .px(px(7.))
                            .flex()
                            .items_center()
                            .bg(crate::theme::app_bg())
                            .border_1()
                            .border_color(if input.read(cx).is_focused(window) {
                                crate::theme::blue()
                            } else {
                                crate::theme::section_border()
                            })
                            .rounded(px(4.))
                            .text_color(crate::theme::text_selected())
                            .child(input.clone()),
                    ),
            )
            .child(controls::tabbable(
                check_row("push-track", track.get(), "Track it", move |on, _, cx| {
                    t.set(on);
                    cx.refresh_windows();
                })
                .border_1()
                .border_color(transparent_black())
                .rounded(px(3.))
                .ml(px(-1.)),
                &stops[0],
                move |_, cx| {
                    t2.set(!t2.get());
                    cx.refresh_windows();
                },
            ))
            .child(
                modal::actions_row()
                    .child(controls::tabbable(
                        controls::button("push-cancel", "Cancel", ButtonKind::Quiet, true)
                            .on_click(|_, window, cx| modal::close(ID, window, cx)),
                        &stops[1],
                        |window, cx| modal::close(ID, window, cx),
                    ))
                    .child(controls::tabbable(
                        controls::button("push-ok", "Push", ButtonKind::Positive, ok)
                            .bg(crate::theme::green())
                            .text_color(crate::theme::text_on_accent())
                            .when(ok, |d| d.on_click(move |_, window, cx| s(window, cx))),
                        &stops[2],
                        move |window, cx| s2(window, cx),
                    )),
            )
            .into_any_element()
    })
    .width(520.)
    .anchored(anchor)
    .focus(focus);
    m.keep.push(enter);
    modal::open(m, window, cx);
}
