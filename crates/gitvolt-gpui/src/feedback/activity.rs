//! The activity log and the debug lists (`ui/src/app/ActivityModal.tsx`): what ran, the queue, requests and actions, Copy diagnostics.

use super::{ActionEntry, ActivityOps, ActivityShown, ActivityUi, activity_rows, entry_text};
use crate::app::{GitVolt, icon};
use crate::theme;
use crate::ui::controls::{self, ButtonKind, check_row};
use crate::ui::menu::MenuRow;
use crate::ui::modal::{self, Modal};
use crate::ui::toast;
use crate::write::call;
use gitvolt_core::events::OpOutcome;
use gpui::prelude::*;
use gpui::*;
use serde_json::{Value, json};

/// A request's and an action's line.
fn debug_list(id: &'static str, lines: Vec<(bool, String, String)>, empty: &'static str) -> AnyElement {
    let mut list = div()
        .id(id)
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .restrict_scroll_to_axis()
        .border_t_1()
        .border_color(theme::section_border());
    if lines.is_empty() {
        list = list.child(div().p(px(12.)).text_color(theme::text_secondary()).child(empty));
    }
    for (ok, text, detail) in lines {
        list = list.child(
            div()
                .flex()
                .gap(px(8.))
                .items_center()
                .px(px(6.))
                .py(px(4.))
                .border_b_1()
                .border_color(theme::section_border())
                .child(div().flex_none().size(px(8.)).rounded_full().bg(if ok { theme::green() } else { theme::red() }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_family(crate::diff::view::FONT)
                        .text_size(px(12.))
                        .child(text),
                )
                .child(div().flex_none().text_size(px(11.)).text_color(theme::text_secondary()).child(detail)),
        );
    }
    list.into_any_element()
}

fn requests_body(v: &ActivityShown) -> AnyElement {
    let lines = v
        .activity
        .requests
        .iter()
        .rev()
        .filter(|r| !v.activity.failed_only || r["ok"] == false)
        .map(|r| {
            (
                r["ok"] != false,
                format!("{} {}", r["method"].as_str().unwrap_or_default(), r["params"].as_str().unwrap_or_default()),
                format!("{:.1} ms", r["durationMs"].as_f64().unwrap_or(0.)),
            )
        })
        .collect();
    debug_list("requests-list", lines, "No requests yet")
}

fn actions_body(v: &ActivityShown) -> AnyElement {
    let lines =
        v.activity.actions.iter().rev().map(|a| (true, format!("{} ({})", a.label, a.id), a.at.clone())).collect();
    debug_list("actions-list", lines, "No actions yet: every menu, palette, shortcut and toolbar action is listed here")
}

impl GitVolt {
    /// `actionLog.ts`'s record: a command ran.
    pub(crate) fn log_action(&mut self, id: &str, label: &str) {
        let at = crate::model::format_date(crate::format::now() as i64);
        self.activity.actions.push(ActionEntry { id: id.to_string(), label: label.to_string(), at });
        if self.activity.actions.len() > 500 {
            self.activity.actions.remove(0);
        }
    }

    fn read_requests(&mut self, cx: &mut Context<Self>) {
        if cfg!(test) {
            return;
        }
        let api = self.api.clone();
        let read = self.rt.spawn(async move { api.dispatch(gitvolt_core::api::Request::RequestLog).await });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(v)) = read.await {
                this.update(cx, |t, cx| {
                    t.activity.requests = v.as_array().cloned().unwrap_or_default();
                    t.sync_activity_shown();
                    cx.refresh_windows();
                })
                .ok();
            }
        })
        .detach();
    }

    /// "Copy diagnostics": what the core says of itself, secrets scrubbed.
    fn copy_diagnostics(&mut self, cx: &mut Context<Self>) {
        let api = self.api.clone();
        let tabs = self.tabs.len();
        let ui = serde_json::from_value(
            serde_json::json!({ "userAgent": "GPUI", "settings": { "zoom": crate::zoom::percent(), "theme": crate::theme::applied().id, "tabs": tabs } }),
        );
        let read = self.rt.spawn(async move {
            match ui {
                Ok(ui) => api.dispatch(gitvolt_core::api::Request::Diagnostics { ui }).await,
                Err(e) => Err(gitvolt_core::error::GbError::other(e.to_string())),
            }
        });
        cx.spawn(async move |this, cx| {
            let answer = read.await;
            this.update(cx, |_, cx| match answer {
                Ok(Ok(v)) => {
                    let text = v.as_str().map_or_else(|| v.to_string(), str::to_string);
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    crate::ui::toast::show("Copied diagnostics", cx);
                }
                Ok(Err(e)) => crate::ui::toast::show(e.message, cx),
                Err(e) => crate::ui::toast::show(e.to_string(), cx),
            })
            .ok();
        })
        .detach();
    }
}

const ACTIVITY_ID: &str = "activity-log";

impl GitVolt {
    /// Cancels the queue's running op, drops an item, resumes or clears.
    pub(super) fn queue_rows(&self, repo: u32, this: &WeakEntity<GitVolt>) -> Vec<MenuRow> {
        let Some(q) = self.ops.queues.get(&crate::app::core_repo(repo)) else { return Vec::new() };
        let mut rows = Vec::new();
        let action = |id: String, label: String, glyph: &'static str, tooltip: String, body: Value| {
            let weak = this.clone();
            MenuRow::action(id, label, glyph, tooltip, move |_, cx| {
                let body = body.clone();
                weak.update(cx, |v, cx| v.fire(body, cx)).ok();
            })
        };
        if let Some(r) = &q.running {
            rows.push(action(
                "queue.running".into(),
                format!("Cancel {}", r.label),
                "circle-stop",
                "Stop the running operation".into(),
                call("cancelOp", json!({ "op": r.op })),
            ));
        }
        for item in &q.queued {
            let tip =
                if q.stopped.is_some() { "Not run: drop it from the queue" } else { "Queued: drop it from the queue" };
            rows.push(action(
                format!("queue.{}", item.id),
                format!("Remove {}", item.label),
                "x",
                tip.into(),
                call("queueRemove", json!({ "repo": crate::app::core_repo(repo), "id": item.id })),
            ));
        }
        if q.stopped.is_some() {
            rows.push(MenuRow::Separator);
            rows.push(action(
                "queue.resume".into(),
                "Resume".into(),
                "play",
                "Run the items that didn't run, each against the repository as it is now".into(),
                call("queueResume", json!({ "repo": crate::app::core_repo(repo) })),
            ));
            rows.push(action(
                "queue.clear".into(),
                "Clear".into(),
                "list-x",
                "Drop the items that didn't run".into(),
                call("queueClear", json!({ "repo": crate::app::core_repo(repo) })),
            ));
        }
        rows
    }

    /// The Debug window, at this command.
    pub(crate) fn open_debug(&mut self, command: Option<u64>, window: &mut Window, cx: &mut Context<Self>) {
        self.activity.commands_view = true;
        self.activity.focus_command = command;
        self.activity.focus_op = None;
        self.read_commands(cx);
        self.show_activity(window, cx);
    }

    /// The activity log, at this op with its server output open.
    pub(crate) fn open_activity(&mut self, op: Option<u64>, window: &mut Window, cx: &mut Context<Self>) {
        self.activity.commands_view = false;
        self.activity.focus_op = op;
        if let Some(op) = op {
            self.activity.open_rows.insert(op);
        }
        self.show_activity(window, cx);
    }

    fn read_commands(&mut self, cx: &mut Context<Self>) {
        if cfg!(test) {
            return;
        }
        let api = self.api.clone();
        let read = self.rt.spawn(async move { api.dispatch(gitvolt_core::api::Request::CommandLog).await });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(v)) = read.await {
                this.update(cx, |this, cx| {
                    this.activity.commands = v.as_array().cloned().unwrap_or_default();
                    this.activity.commands.reverse();
                    cx.notify();
                    cx.refresh_windows();
                })
                .ok();
            }
        })
        .detach();
    }

    fn show_activity(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if modal::is_open(ACTIVITY_ID, cx) {
            cx.refresh_windows();
            return;
        }
        let this = cx.weak_entity();
        let size = window.viewport_size();
        self.sync_activity_shown();
        let shown = self.activity_shown.clone();
        let m = Modal::new(ACTIVITY_ID, move |window, cx| activity_view(&shown.borrow(), this.clone(), window, cx))
            .width(size.width.as_f32() * 0.8);
        modal::open(m, window, cx);
    }

    /// What the open log draws: overlays build while the app is being updated, so it can't be read then.
    pub(crate) fn sync_activity_shown(&mut self) {
        *self.activity_shown.borrow_mut() =
            ActivityShown { activity: self.activity.clone(), ops: ActivityOps { activity: self.ops.activity.clone() } };
    }

    pub(crate) fn activity_open(&self, cx: &App) -> bool {
        modal::is_open(ACTIVITY_ID, cx)
    }
}

fn activity_view(v: &ActivityShown, weak: WeakEntity<GitVolt>, window: &Window, _: &mut App) -> AnyElement {
    let height = window.viewport_size().height.as_f32() * 0.8;
    let commands_view = v.activity.commands_view;
    let tab_button = |id: &'static str, label: &'static str, on: bool, go_commands: bool, weak: WeakEntity<GitVolt>| {
        div()
            .id(id)
            .px(px(12.))
            .py(px(4.))
            .rounded(px(4.))
            .cursor_pointer()
            .when(on, |d| d.bg(theme::selected_row()).text_color(theme::text_selected()))
            .when(!on, |d| {
                d.text_color(theme::text_secondary())
                    .hover(|d| d.bg(theme::hover_row()).text_color(theme::text_normal()))
            })
            .on_click(move |_, _, cx| {
                weak.update(cx, |v, cx| {
                    v.activity.commands_view = go_commands;
                    v.activity.extra_view = None;
                    if go_commands {
                        v.read_commands(cx);
                    }
                    cx.refresh_windows();
                })
                .ok();
            })
            .child(label)
    };
    let close = div()
        .id("activity-close")
        .flex()
        .size(px(22.))
        .items_center()
        .justify_center()
        .rounded(px(3.))
        .cursor_pointer()
        .hover(|d| d.bg(theme::hover_row()))
        .on_click(|_, window, cx| modal::close(ACTIVITY_ID, window, cx))
        .child(icon("x", 14., theme::text_secondary()));
    let extra = v.activity.extra_view;
    let extra_tab = |id: &'static str, label: &'static str, which: &'static str, weak: WeakEntity<GitVolt>| {
        let on = extra == Some(which);
        crate::ui::anchor(
            id,
            div()
                .id(id)
                .px(px(10.))
                .py(px(4.))
                .rounded(px(4.))
                .cursor_pointer()
                .when(on, |d| d.bg(theme::selected_row()).text_color(theme::text_selected()))
                .when(!on, |d| {
                    d.text_color(theme::text_secondary())
                        .hover(|d| d.bg(theme::hover_row()).text_color(theme::text_normal()))
                })
                .on_click(move |_, _, cx| {
                    weak.update(cx, |v, cx| {
                        v.activity.extra_view = Some(which);
                        v.activity.commands_view = false;
                        if which == "requests" {
                            v.read_requests(cx);
                        }
                        v.sync_activity_shown();
                        cx.refresh_windows();
                    })
                    .ok();
                })
                .child(label),
        )
    };
    let w_diag = weak.clone();
    let tools = crate::ui::anchor(
        "copy-diagnostics",
        div()
            .id("copy-diagnostics")
            .flex_none()
            .px(px(8.))
            .py(px(3.))
            .rounded(px(4.))
            .border_1()
            .border_color(theme::section_border())
            .cursor_pointer()
            .hover(|d| d.bg(theme::hover_row()))
            .on_click(move |_, _, cx| {
                w_diag.update(cx, |v, cx| v.copy_diagnostics(cx)).ok();
            })
            .child("Copy diagnostics"),
    );
    let head = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(8.))
        .child(
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(tab_button("activity-tab", "Activity", !commands_view && extra.is_none(), false, weak.clone()))
                .child(tab_button("commands-tab", "Commands", commands_view, true, weak.clone()))
                .child(extra_tab("requests-tab", "Requests", "requests", weak.clone()))
                .child(extra_tab("actions-tab", "Actions", "actions", weak.clone()))
                .child(div().ml_auto().child(tools)),
        )
        .child(close);
    let body = match extra {
        Some("requests") => requests_body(v),
        Some(_) => actions_body(v),
        None if commands_view => commands_body(v),
        None => activity_body(v, weak),
    };
    div().flex().flex_col().gap(px(10.)).h(px(height - 32.)).child(head).child(body).into_any_element()
}

fn activity_body(v: &ActivityShown, weak: WeakEntity<GitVolt>) -> AnyElement {
    let a = &v.activity;
    let rows = activity_rows(&v.ops.activity, a.errors_only, !a.show_background, a.focus_op);
    let shown: usize = rows.iter().map(Vec::len).sum();
    let total = v.ops.activity.len();
    let check =
        |id: &'static str, label: &'static str, on: bool, f: fn(&mut ActivityUi, bool), weak: WeakEntity<GitVolt>| {
            check_row(id, on, label, move |next, _, cx| {
                weak.update(cx, |v, cx| {
                    f(&mut v.activity, next);
                    cx.refresh_windows();
                })
                .ok();
            })
        };
    let all_text = rows.iter().flatten().map(|i| entry_text(&v.ops.activity[*i])).collect::<Vec<_>>().join("\n\n");
    let toolbar = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(16.))
        .min_h(px(28.))
        .child(check("act-errors", "Errors only", a.errors_only, |a, on| a.errors_only = on, weak.clone()))
        .child(check(
            "act-background",
            "Hide background",
            !a.show_background,
            |a, on| a.show_background = !on,
            weak.clone(),
        ))
        .child(div().flex_1().text_color(theme::text_secondary()).child(format!("{shown} of {total}")))
        .child(controls::button("act-copy-all", "Copy all", ButtonKind::Plain, shown > 0).when(shown > 0, |d| {
            d.on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(all_text.clone()));
                toast::show("Copied", cx);
            })
        }));
    let empty = if total == 0 {
        "No activity yet: every finished operation appears here"
    } else if a.errors_only {
        "No failures"
    } else {
        "Only background activity: untick Hide background to see it"
    };
    let mut list = div()
        .id("activity-list")
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .restrict_scroll_to_axis()
        .border_t_1()
        .border_color(theme::section_border());
    if rows.is_empty() {
        list = list.child(div().p(px(8.)).text_color(theme::text_secondary()).child(empty));
    }
    for run in rows {
        let e = &v.ops.activity[run[0]];
        let open = e.outcome == OpOutcome::Failed || a.open_rows.contains(&e.op) || a.focus_op == Some(e.op);
        let color = match e.outcome {
            OpOutcome::Failed => theme::red(),
            OpOutcome::Ok => theme::green(),
            _ => theme::text_secondary(),
        };
        let has_detail =
            run.len() > 1 || e.command.is_some() || e.message.is_some() || !e.remote.is_empty() || !e.output.is_empty();
        let (op, w) = (e.op, weak.clone());
        let pill = |t: String| {
            div()
                .px(px(5.))
                .rounded(px(3.))
                .bg(theme::control_bg())
                .text_size(px(11.))
                .text_color(theme::text_secondary())
                .child(t)
        };
        let mut row = div()
            .id(("activity-row", e.op))
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(6.))
            .h(px(26.))
            .flex_none()
            .when(has_detail, |d| {
                d.cursor_pointer().hover(|d| d.bg(theme::hover_row())).on_click(move |_, _, cx| {
                    w.update(cx, |v, cx| {
                        if !v.activity.open_rows.remove(&op) {
                            v.activity.open_rows.insert(op);
                        }
                        cx.refresh_windows();
                    })
                    .ok();
                })
            })
            .child(div().size(px(8.)).rounded_full().bg(color))
            .child(div().flex_1().min_w_0().truncate().text_color(theme::text_normal()).child(if e.label.is_empty() {
                "(no repo)".to_string()
            } else {
                e.label.clone()
            }))
            .child(pill(format!("{:?}", e.kind).to_lowercase()))
            .child(pill(if e.background { "background".into() } else { "user".into() }));
        if matches!(e.outcome, OpOutcome::Cancelled | OpOutcome::Skipped) {
            row = row.child(pill(format!("{:?}", e.outcome).to_lowercase()));
        }
        if run.len() > 1 {
            row = row.child(pill(format!("×{}", run.len())));
        }
        row = row.child(div().flex_none().text_size(px(11.)).text_color(theme::text_secondary()).child(
            if e.duration_ms < 1000 {
                format!("{} ms", e.duration_ms)
            } else {
                format!("{:.1} s", e.duration_ms as f64 / 1000.)
            },
        ));
        list = list.child(row);
        if open && has_detail {
            let mono = || div().font_family(crate::diff::view::FONT).text_size(px(12.)).px(px(22.)).py(px(2.));
            let mut detail = div().flex().flex_col().flex_none();
            if let Some(c) = &e.command {
                detail = detail.child(mono().text_color(theme::text_secondary()).child(format!("$ {c}")));
            }
            if let Some(m) = &e.message {
                detail = detail.child(
                    mono()
                        .text_color(if e.outcome == OpOutcome::Failed { theme::red() } else { theme::text_normal() })
                        .child(m.clone()),
                );
            }
            let lines =
                e.remote.iter().filter(|l| !format!("{:?}", l.kind).to_lowercase().contains("boilerplate")).count();
            if lines > 0 {
                detail = detail.child(
                    div()
                        .px(px(22.))
                        .pt(px(4.))
                        .text_size(px(11.))
                        .text_color(theme::text_secondary())
                        .child(format!("Server output ({lines} {})", if lines == 1 { "line" } else { "lines" })),
                );
                for l in &e.remote {
                    detail = detail.child(mono().text_color(theme::text_normal()).child(l.text.clone()));
                }
            }
            if !e.output.is_empty() {
                detail = detail.child(
                    div().px(px(22.)).pt(px(4.)).text_size(px(11.)).text_color(theme::text_secondary()).child(format!(
                        "Output ({} {})",
                        e.output.len(),
                        if e.output.len() == 1 { "line" } else { "lines" }
                    )),
                );
                detail = detail.child(mono().text_color(theme::text_normal()).child(e.output.join("\n")));
            }
            list = list.child(detail);
        }
    }
    div().flex().flex_col().flex_1().min_h_0().gap(px(8.)).child(toolbar).child(list).into_any_element()
}

fn commands_body(v: &ActivityShown) -> AnyElement {
    let mut list = div()
        .id("commands-list")
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .restrict_scroll_to_axis()
        .border_t_1()
        .border_color(theme::section_border());
    for c in &v.activity.commands {
        let id = c["id"].as_u64().unwrap_or(0);
        let focused = v.activity.focus_command == Some(id);
        let failed = c["ok"] == false;
        let text = c["args"].as_array().map_or_else(
            || c["command"].as_str().unwrap_or_default().to_string(),
            |a| a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(" "),
        );
        let stderr = c["stderr"].as_str().filter(|s| !s.is_empty() && (focused || failed)).map(str::to_string);
        list = list.child(
            div()
                .flex()
                .flex_col()
                .flex_none()
                .px(px(6.))
                .py(px(2.))
                .when(focused, |d| d.bg(theme::selected_row()))
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(div().size(px(8.)).mt(px(5.)).flex_none().rounded_full().bg(if failed {
                            theme::red()
                        } else {
                            theme::green()
                        }))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .font_family(crate::diff::view::FONT)
                                .text_size(px(12.))
                                .text_color(theme::text_normal())
                                .child(format!("$ git {text}")),
                        ),
                )
                .when_some(stderr, |d, s| {
                    d.child(
                        div()
                            .pl(px(16.))
                            .font_family(crate::diff::view::FONT)
                            .text_size(px(12.))
                            .text_color(theme::red())
                            .child(s),
                    )
                }),
        );
    }
    list.into_any_element()
}
