//! The worktree's banners, the bell and the status bar's items (`ui/src/banner`, `NotificationsBell.tsx`, `ui/src/statusbar`).

use super::{SLOW_MS, banner_text, write_text};
use crate::app::{GitVolt, Tab, icon};
use crate::commit_box::spinner;
use crate::ops::{chip_text, chip_title, queue_idle, rebase_status};
use crate::theme;
use crate::ui::arm::{self, ArmRequest, Origin};
use crate::ui::banner::{Banner, BannerAction};
use crate::ui::controls;
use crate::ui::menu::{self, MenuRow, OpenOptions};
use crate::ui::tooltip::tip;
use crate::write::WriteCtx;
use gitvolt_core::journal::{self, BannerKind};
use gpui::prelude::*;
use gpui::*;
use std::rc::Rc;

/// `gitCheck.ts`: the spawn failed because there's no git binary, or it's too old.
pub(crate) fn blocks_git(e: &gitvolt_core::error::GbError) -> bool {
    let kind = format!("{:?}", e.kind);
    let lower = e.message.to_lowercase();
    kind == "GitTooOld"
        || (kind == "Io"
            && lower.contains("failed to run git")
            && (lower.contains("no such file") || lower.contains("not found") || lower.contains("os error 2")))
}

/// The app is blocked until git's there (web: `GitTooOldScreen`).
pub(crate) fn git_too_old_screen(
    too_old: bool,
    message: SharedString,
    busy: bool,
    cx: &mut Context<GitVolt>,
) -> impl IntoElement + use<> {
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(10.))
        .bg(theme::app_bg())
        .text_color(theme::text_normal())
        .text_size(px(13.))
        .child(
            div()
                .text_size(px(20.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text_selected())
                .child(if too_old { "GitVolt needs git 2.40 or newer" } else { "GitVolt could not run git" }),
        )
        .child(message)
        .child("Install or upgrade git, then retry:")
        .child(
            div()
                .font_family(crate::diff::view::FONT)
                .px(px(8.))
                .py(px(4.))
                .rounded(px(4.))
                .bg(theme::panel_bg())
                .child("sudo apt install git"),
        )
        .child(div().text_color(theme::text_secondary()).child("Other systems: https://git-scm.com/downloads"))
        .child(
            controls::button("git-retry", "Retry", controls::ButtonKind::Primary, !busy)
                .when(!busy, |d| d.on_click(cx.listener(|this, _, _, cx| this.retry_git(cx)))),
        )
}

impl GitVolt {
    /// The tab's banners, from its worktree's journal.
    pub(crate) fn banner_list(&self, tab: &Tab, cx: &mut Context<Self>) -> Vec<Banner> {
        let mut out: Vec<Banner> = self.connection_banner(tab, cx).into_iter().collect();
        let Some(state) = self.ops.journal(tab.id, &tab.worktree) else { return out };
        let ctx = WriteCtx { repo: tab.id, worktree: tab.worktree.clone() };
        out.extend(state.banners.iter().map(|b| self.banner_of(b, &ctx, cx)));
        out
    }

    /// A remote tab whose connection dropped: reconnecting, or lost with why (the agent's own words on a crash), with
    /// Reconnect and Close connection.
    pub(crate) fn connection_banner(&self, tab: &Tab, cx: &mut Context<Self>) -> Option<Banner> {
        let label = tab.remote.as_ref()?.to_string();
        let key = tab.conn.as_ref()?.to_string();
        let state = self.api.state(&key)?;
        let weak = cx.weak_entity();
        let close = {
            let (w, l) = (weak.clone(), key.clone());
            BannerAction {
                label: "Close connection".into(),
                tip: Some("Close every tab on that machine".into()),
                run: Rc::new(move |_, cx| {
                    let l = l.clone();
                    w.update(cx, |v, cx| v.close_connection(l, cx)).ok();
                }),
            }
        };
        let (text, actions) = match state {
            crate::backend::ConnState::Connected => return None,
            crate::backend::ConnState::Reconnecting { attempt, why } => {
                (format!("The connection to {label} dropped ({why}). Reconnecting… (try {attempt})"), vec![close])
            }
            crate::backend::ConnState::Lost { why } => {
                let (w, l) = (weak, key.clone());
                let again = BannerAction {
                    label: "Reconnect".into(),
                    tip: None,
                    run: Rc::new(move |_, cx| {
                        let l = l.clone();
                        w.update(cx, |v, cx| v.reconnect_remote(&l, cx)).ok();
                    }),
                };
                (format!("Lost the connection to {label}: {why}"), vec![again, close])
            }
        };
        Some(Banner {
            id: format!("banner-conn-{key}").into(),
            text: text.into(),
            accent: Some(theme::orange()),
            actions,
        })
    }

    fn banner_of(&self, b: &journal::Banner, ctx: &WriteCtx, cx: &mut Context<Self>) -> Banner {
        let weak = cx.weak_entity();
        let entry = b.entry;
        let restore = b.kind == BannerKind::Recovery && b.snapshot;
        let applies = matches!(
            b.kind,
            BannerKind::AutostashRefused
                | BannerKind::AutostashPartial
                | BannerKind::AutostashStopped
                | BannerKind::AbortedWork
                | BannerKind::AbortInterrupted
        ) || (b.kind == BannerKind::Recovery && !b.snapshot && b.stash.is_some());
        let mut actions = Vec::new();
        if applies || restore {
            let (w, c, oid) = (weak.clone(), ctx.clone(), b.stash.clone());
            actions.push(BannerAction {
                label: if restore { "Restore" } else { "Apply" }.into(),
                tip: None,
                run: Rc::new(move |_, cx| {
                    let c = c.clone();
                    w.update(cx, |v, cx| v.apply_kept_stash(c, entry, oid.clone(), cx)).ok();
                }),
            });
        }
        if let Some(sha) = b.stash.clone() {
            let w = weak.clone();
            actions.push(BannerAction {
                label: "Show".into(),
                tip: None,
                run: Rc::new(move |_, cx| {
                    let sha = sha.clone();
                    w.update(cx, |v, cx| {
                        if v.in_graph(&sha) {
                            v.go_to_sha(&sha, cx);
                        } else {
                            v.show_toast("Not in the loaded history", cx);
                        }
                    })
                    .ok();
                }),
            });
        }
        if b.can_drop {
            let (w, c, binary) = (weak.clone(), ctx.clone(), b.binary);
            actions.push(BannerAction {
                label: "Drop stash".into(),
                tip: None,
                run: Rc::new(move |window, cx| {
                    let (w2, c2) = (w.clone(), c.clone());
                    if binary {
                        let mut req = ArmRequest::danger("Click again to drop the stash, your only copy of the binary files", "Drop the stash?", "Drop stash");
                        req.body = "Some conflicted files are binary: only the current version of those is kept, and the stash is the only copy of yours.".into();
                        arm::request(
                            req,
                            Origin::None,
                            move |a, _, cx| {
                                if a.ok {
                                    let c = c2.clone();
                                    w2.update(cx, |v, cx| v.dismiss_banner(c, entry, true, cx)).ok();
                                }
                            },
                            window,
                            cx,
                        );
                    } else {
                        w2.update(cx, |v, cx| v.dismiss_banner(c2, entry, true, cx)).ok();
                    }
                }),
            });
        }
        let (w, c, label, stash_kept) = (weak, ctx.clone(), b.label.clone(), b.stash.is_some());
        let dismiss_tip = if stash_kept {
            "Dismiss: the stash stays"
        } else if restore {
            "Dismiss: the snapshot is dropped"
        } else {
            "Dismiss"
        };
        actions.push(BannerAction {
            label: "×".into(),
            tip: Some(dismiss_tip.into()),
            run: Rc::new(move |window, cx| {
                let (w2, c2) = (w.clone(), c.clone());
                if restore {
                    let mut req = ArmRequest::danger("Click again to dismiss: the snapshot is lost", "Dismiss without restoring?", "Dismiss");
                    req.body = format!("The snapshot is the only copy of your changes from before {label}. Once dismissed, GitVolt can't restore them.").into();
                    arm::request(
                        req,
                        Origin::None,
                        move |a, _, cx| {
                            if a.ok {
                                let c = c2.clone();
                                w2.update(cx, |v, cx| v.dismiss_banner(c, entry, false, cx)).ok();
                            }
                        },
                        window,
                        cx,
                    );
                } else {
                    w2.update(cx, |v, cx| v.dismiss_banner(c2, entry, false, cx)).ok();
                }
            }),
        });
        // The web's `banner.css`: orange for the autostash notices, blue for recovery, none for an aborted operation's.
        let accent = match b.kind {
            BannerKind::Recovery => Some(theme::blue()),
            BannerKind::AbortedWork | BannerKind::AbortInterrupted => None,
            _ => Some(theme::orange()),
        };
        Banner { id: format!("banner-{entry}").into(), text: banner_text(b).into(), accent, actions }
    }
}

const BELL_ROWS: usize = 20;
const BELL_LABEL: usize = 80;

/// The bell's menu: "Updated to GitVolt …" after an update (it opens What's new), then the background errors, newest
/// first (a row copies its message; its tooltip has the time and the whole message), the activity log, Clear.
fn bell_rows(v: &GitVolt, this: &WeakEntity<GitVolt>) -> Vec<MenuRow> {
    let updated: Vec<MenuRow> = v
        .whats_new
        .notice
        .clone()
        .map(|n| {
            let weak = this.clone();
            let since = n.since.clone().unwrap_or_default();
            MenuRow::action(
                "bell.whatsNew",
                format!("Updated to GitVolt {} — see what's new", n.version),
                "sparkles",
                format!("The changes since {since}, from the notes that come with GitVolt"),
                move |window, cx| {
                    weak.update(cx, |v, cx| v.open_whats_new(n.clone(), window, cx)).ok();
                },
            )
        })
        .into_iter()
        .collect();
    let clear = {
        let weak = this.clone();
        MenuRow::action("bell.clear", "Clear notifications", "bell-off", "Forget these notifications", move |_, cx| {
            weak.update(cx, |v, cx| {
                v.ops.errors.clear();
                v.ops.unread = 0;
                v.whats_new.notice = None;
                v.whats_new.unread = false;
                cx.notify();
            })
            .ok();
        })
    };
    let activity = {
        let weak = this.clone();
        MenuRow::action(
            "bell.activity",
            "Activity log…",
            "history",
            "Every finished fetch and clone, background ones included",
            move |window, cx| {
                weak.update(cx, |v, cx| v.open_activity(None, window, cx)).ok();
            },
        )
    };
    if v.ops.errors.is_empty() && !updated.is_empty() {
        return updated.into_iter().chain([MenuRow::Separator, activity, clear]).collect();
    }
    if v.ops.errors.is_empty() {
        return vec![
            MenuRow::action(
                "bell.none",
                "No notifications",
                "bell-off",
                "Background errors (a failed background fetch) appear here",
                |_, _| {},
            )
            .disabled("Nothing to show"),
            MenuRow::Separator,
            activity,
        ];
    }
    let mut rows: Vec<MenuRow> = v
        .ops
        .errors
        .iter()
        .take(BELL_ROWS)
        .enumerate()
        .map(|(i, e)| {
            let label = if e.message.chars().count() > BELL_LABEL {
                format!("{}…", e.message.chars().take(BELL_LABEL - 1).collect::<String>())
            } else {
                e.message.clone()
            };
            let tooltip = format!("{}\n{}\n\nClick to copy", crate::model::format_date(e.at), e.message);
            let (weak, message) = (this.clone(), e.message.clone());
            MenuRow::action(format!("bell.{i}"), label, "triangle-alert", tooltip, move |_, cx| {
                weak.update(cx, |v, cx| v.copy_text(message.clone(), cx)).ok();
            })
        })
        .collect();
    rows.push(MenuRow::Separator);
    rows.push(activity);
    rows.push(clear);
    updated.into_iter().chain(rows).collect()
}

/// The tab bar's bell, with its count. A click opens its menu and a second one closes it; a press that moves moves the window.
pub(crate) fn bell(v: &GitVolt, width: f32, cx: &mut Context<GitVolt>) -> impl IntoElement + use<> {
    let unread = v.ops.unread + usize::from(v.whats_new.unread);
    let open = menu::is_open_on("bell", cx);
    tip(
        "Notifications: background errors and updates",
        crate::ui::anchor(
            "bell",
            div()
                .id("bell")
                .group("bell")
                .cursor_pointer()
                .relative()
                .flex()
                .flex_none()
                .w(px(width))
                .h_full()
                .items_center()
                .justify_center()
                .when(open, |d| d.bg(theme::hover_row()))
                .hover(|d| d.bg(theme::hover_row()))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, e: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.bell_press_closed = menu::press_closed("bell", cx);
                        this.window_press(e);
                    }),
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    let closed = std::mem::take(&mut this.bell_press_closed);
                    if this.press_moved_window() || closed {
                        return;
                    }
                    this.ops.unread = 0;
                    this.whats_new.unread = false;
                    let weak = cx.weak_entity();
                    let rows = bell_rows(this, &weak);
                    menu::open_below(
                        "bell",
                        rows,
                        OpenOptions { label: Some("Notifications".into()), ..Default::default() },
                        window,
                        cx,
                    );
                }))
                .child(
                    icon("bell", 16., theme::text_secondary())
                        .group_hover("bell", |d| d.text_color(theme::text_selected())),
                )
                .when(unread > 0, |d| {
                    d.child(
                        div()
                            .absolute()
                            .top(px(4.))
                            .right(px(4.))
                            .min_w(px(14.))
                            .h(px(14.))
                            .px(px(3.))
                            .rounded(px(7.))
                            .bg(theme::red())
                            .text_color(theme::text_on_accent())
                            .text_size(px(10.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(unread.to_string()),
                    )
                }),
        ),
    )
}

fn link(
    id: &'static str,
    label: impl Into<SharedString>,
    cx: &mut Context<GitVolt>,
    f: impl Fn(&mut GitVolt, &mut Context<GitVolt>) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .ml(px(6.))
        .text_color(theme::blue())
        .cursor_pointer()
        .hover(|d| d.underline())
        .on_click(cx.listener(move |this, _, _, cx| f(this, cx)))
        .child(label.into())
}

/// The middle of the status bar: the queue's chip, the one thing it says, a fetch skipped, then LFS's notice.
pub(crate) fn status_items(v: &GitVolt, cx: &mut Context<GitVolt>) -> Vec<AnyElement> {
    let mut out: Vec<AnyElement> = Vec::new();
    let tab = v.tabs.get(v.active);
    let repo = tab.map(|t| t.id);
    if let Some(repo) = repo
        && !queue_idle(v.ops.queues.get(&crate::app::core_repo(repo)))
        && let Some(q) = v.ops.queues.get(&crate::app::core_repo(repo))
    {
        let stopped = q.stopped.is_some();
        out.push(
            tip(
                chip_title(q),
                crate::ui::anchor(
                    "queue-chip",
                    div()
                        .id("queue-chip")
                        .flex()
                        .h_full()
                        .items_center()
                        .px(px(1.))
                        .rounded(px(3.))
                        .whitespace_nowrap()
                        .when(stopped, |d| d.text_color(theme::orange()))
                        .cursor_pointer()
                        .hover(|d| d.bg(theme::hover_row()))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                let weak = cx.weak_entity();
                                let rows = this.queue_rows(repo, &weak);
                                menu::open_below(
                                    "queue-chip",
                                    rows,
                                    OpenOptions { label: Some("Action queue".into()), ..Default::default() },
                                    window,
                                    cx,
                                );
                            }),
                        )
                        .child(chip_text(q)),
                ),
            )
            .into_any_element(),
        );
    }
    let item = || div().flex().flex_none().h_full().items_center().gap(px(4.)).px(px(1.)).whitespace_nowrap();
    if let Some(p) = v.ops.prompts.first() {
        let op = p.op;
        out.push(
            item()
                .text_color(theme::text_selected())
                .child("Waiting for authentication…")
                .child(link("sb-auth-cancel", "Cancel", cx, move |this, cx| this.cancel_op(op, cx)))
                .into_any_element(),
        );
    } else if let Some(o) = v.ops.clone_op() {
        let op = o.op;
        let text = format!("Cloning…{}", o.percent.map_or(String::new(), |p| format!(" {p}%")));
        out.push(
            item()
                .child(spinner("sb-spin-clone", 12., theme::text_secondary()))
                .child(text)
                .child(link("sb-clone-cancel", "Cancel", cx, move |this, cx| this.cancel_op(op, cx)))
                .into_any_element(),
        );
    } else if let Some(o) = v.ops.user_fetch().filter(|o| o.started.elapsed() >= SLOW_MS) {
        let op = o.op;
        let text = format!("Fetching {}…{}", o.label, o.percent.map_or(String::new(), |p| format!(" {p}%")));
        out.push(
            item()
                .child(spinner("sb-spin-fetch", 12., theme::text_secondary()))
                .child(text)
                .child(link("sb-fetch-cancel", "Cancel", cx, move |this, cx| this.cancel_op(op, cx)))
                .into_any_element(),
        );
    } else if let Some(o) = v.ops.user_write().filter(|o| rebase_status(o).is_some() || o.started.elapsed() >= SLOW_MS)
    {
        let op = o.op;
        let cancel = match &o.stash {
            Some((_, message, _)) => format!("Stop — your changes stay in stash {message}"),
            None => "Cancel".to_string(),
        };
        out.push(
            item()
                .child(spinner("sb-spin-write", 12., theme::text_secondary()))
                .child(write_text(o))
                .child(link("sb-write-cancel", cancel, cx, move |this, cx| this.cancel_op(op, cx)))
                .into_any_element(),
        );
    }
    if let Some(why) = tab.and_then(|t| t.fetch_skipped.clone()) {
        out.push(
            item()
                .text_color(theme::status_modified())
                .child(icon("triangle-alert", 12., theme::status_modified()))
                .child(why)
                .into_any_element(),
        );
    }
    out.extend(crate::lfs::lfs_notice(v, cx));
    out
}
