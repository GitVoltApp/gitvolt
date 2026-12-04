//! The activity log and the debug lists (`ui/src/app/ActivityModal.tsx`): what ran, the queue, requests and actions, Copy diagnostics.

use super::{ActionEntry, ActivityOps, ActivityShown, ActivityUi, activity_rows, entry_text};
use crate::app::{GitVolt, icon};
use crate::theme;
use crate::ui::controls::{self, ButtonKind, check_row};
use crate::ui::input::{InputEvent, TextInput};
use crate::ui::menu::MenuRow;
use crate::ui::modal::{self, Modal};
use crate::ui::toast;
use crate::ui::tooltip::tip;
use crate::write::call;
use gitvolt_core::events::OpOutcome;
use gitvolt_core::write::remote_output::RemoteKind;
use gpui::prelude::*;
use gpui::*;
use serde_json::{Value, json};

/// A pill of a Debug row: mono for a folder or an id, red for an exit code or an error.
fn pill(t: String, mono_face: bool, bad: bool) -> Div {
    div()
        .flex_none()
        .px(px(6.))
        .rounded(px(8.))
        .text_size(px(11.))
        .line_height(px(16.))
        .bg(theme::control_bg())
        .text_color(if bad { theme::red() } else { theme::text_secondary() })
        .when(mono_face, |d| d.font_family(crate::diff::view::FONT))
        .child(t)
}

/// A row's expanded part, in the monospace face.
fn detail_box() -> Div {
    div()
        .mt(px(4.))
        .px(px(8.))
        .py(px(6.))
        .rounded(px(4.))
        .border_1()
        .border_color(theme::section_border())
        .bg(theme::app_bg())
        .flex()
        .flex_col()
        .font_family(crate::diff::view::FONT)
        .text_size(px(12.))
}

fn copy_button(id: (&'static str, u64), group: SharedString, text: String) -> impl IntoElement {
    tip(
        "Copy entry",
        div()
            .id(id)
            .flex()
            .flex_none()
            .size(px(22.))
            .items_center()
            .justify_center()
            .rounded(px(3.))
            .cursor_pointer()
            .invisible()
            .group_hover(group, |d| d.visible())
            .hover(|d| d.bg(theme::control_hover_bg()))
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                toast::show("Copied", cx);
            })
            .child(icon("copy", 13., theme::text_secondary())),
    )
}

/// One Requests or Actions entry (`DebugRow.tsx`): status, time, label, pills, duration and Copy on hover; a click
/// opens its detail, which a failure shows at once.
struct DebugRow {
    key: (&'static str, u64),
    failed: bool,
    at_ms: i64,
    label: AnyElement,
    pills: Vec<Div>,
    ms: String,
    copy: String,
    detail: Option<Box<dyn FnOnce() -> Div>>,
}

impl DebugRow {
    fn render(self, a: &ActivityUi, now: i64, weak: &WeakEntity<GitVolt>) -> AnyElement {
        let (kind, id) = self.key;
        let open = self.detail.is_some() && self.failed != a.flipped.contains(&self.key);
        let group: SharedString = format!("{kind}-row-{id}").into();
        let w = weak.clone();
        let key = self.key;
        let main = div()
            .id((kind, id))
            .group(group.clone())
            .flex()
            .items_center()
            .gap(px(8.))
            .h(px(26.))
            .pl(px(4.))
            .pr(px(6.))
            .when(self.detail.is_some(), |d| {
                d.cursor_pointer().hover(|d| d.bg(theme::hover_row())).on_click(move |_, _, cx| {
                    w.update(cx, |v, cx| {
                        if !v.activity.flipped.remove(&key) {
                            v.activity.flipped.insert(key);
                        }
                        v.sync_activity_shown();
                        cx.refresh_windows();
                    })
                    .ok();
                })
            })
            .child(
                div().flex().flex_none().size(px(16.)).items_center().justify_center().when(
                    self.detail.is_some(),
                    |d| {
                        d.child(icon(if open { "chevron-down" } else { "chevron-right" }, 13., theme::text_secondary()))
                    },
                ),
            )
            .child(div().flex_none().child(if self.failed {
                icon("x", 14., theme::red())
            } else {
                icon("check", 14., theme::green())
            }))
            .child(tip(
                format!("{} · {}", local_time(self.at_ms, "%Y-%m-%d %H:%M:%S"), ago(self.at_ms, now)),
                div()
                    .flex_none()
                    .w(px(64.))
                    .text_color(theme::text_secondary())
                    .child(local_time(self.at_ms, "%H:%M:%S")),
            ))
            .child(div().flex_1().min_w_0().truncate().child(self.label))
            .child(div().flex().flex_none().gap(px(4.)).children(self.pills))
            .child(div().flex_none().w(px(64.)).flex().justify_end().text_color(theme::text_secondary()).child(self.ms))
            .child(copy_button((if kind == "request" { "request-copy" } else { "action-copy" }, id), group, self.copy));
        let detail = self.detail.filter(|_| open).map(|f| div().pl(px(48.)).pr(px(8.)).pb(px(8.)).child(f()));
        div()
            .flex()
            .flex_col()
            .flex_none()
            .border_b_1()
            .border_color(theme::section_border())
            .when(self.failed, |d| d.border_l_2().border_color(theme::red()))
            .child(main)
            .children(detail)
            .into_any_element()
    }
}

/// A Debug tab's list, or what it says while empty.
fn debug_list(id: &'static str, rows: Vec<AnyElement>, empty: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .restrict_scroll_to_axis()
        .border_t_1()
        .border_color(theme::section_border())
        .when(rows.is_empty(), |d| d.child(div().p(px(8.)).text_color(theme::text_secondary()).child(empty)))
        .children(rows)
}

fn copy_all(id: &'static str, text: String, enabled: bool) -> impl IntoElement {
    controls::button(id, "Copy all", ButtonKind::Plain, enabled).when(enabled, |d| {
        d.on_click(move |_, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
            toast::show("Copied", cx);
        })
    })
}

/// How often the open Commands or Requests tab reads its ring again (`REQUEST_POLL_MS`).
const POLL_MS: u64 = 1000;
/// Slow only keeps the requests that took longer than this (`SLOW_REQUEST_MS`).
const SLOW_REQUEST_MS: f64 = 100.;
/// The Actions tab keeps the newest (`ACTION_LOG_CAPACITY`).
const ACTION_LOG_CAPACITY: usize = 1000;

/// Most requests take well under a millisecond: those read to a tenth (`durationText`).
fn duration_text(ms: f64) -> String {
    if ms < 10. { format!("{ms:.1} ms") } else { seconds(ms.round() as u64) }
}

/// "ok", or the error's kind and message (`outcomeText`).
fn outcome_text(r: &Value) -> String {
    match (r["error"].as_str(), r["errorMessage"].as_str()) {
        (None, _) => "ok".into(),
        (Some(e), Some(m)) if !m.is_empty() => format!("{e}: {m}"),
        (Some(e), _) => e.to_string(),
    }
}

fn request_line(r: &Value) -> String {
    let (method, params) = (r["method"].as_str().unwrap_or_default(), r["params"].as_str().unwrap_or_default());
    if params.is_empty() { method.to_string() } else { format!("{method} {params}") }
}

fn request_commands(r: &Value) -> Vec<u64> {
    r["commands"].as_array().map_or(Vec::new(), |a| a.iter().filter_map(Value::as_u64).collect())
}

/// `filterRequests`: the text is looked for in the method, params and error.
fn filter_requests<'a>(entries: &'a [Value], text: &str, failed_only: bool, slow_only: bool) -> Vec<&'a Value> {
    let needle = text.trim().to_lowercase();
    entries
        .iter()
        .filter(|r| !failed_only || !r["error"].is_null())
        .filter(|r| !slow_only || r["durationMs"].as_f64().unwrap_or(0.) > SLOW_REQUEST_MS)
        .filter(|r| {
            needle.is_empty()
                || ["method", "params", "error", "errorMessage"]
                    .map(|k| r[k].as_str().unwrap_or_default())
                    .join("\n")
                    .to_lowercase()
                    .contains(&needle)
        })
        .collect()
}

/// One request as plain text, for Copy and Copy all (`requestText`).
fn request_text(r: &Value, now_ms: i64) -> String {
    let at = r["startedMs"].as_i64().unwrap_or(0);
    let head = format!(
        "#{} · {} ({}) · {} · {}",
        r["id"].as_u64().unwrap_or(0),
        local_time(at, "%Y-%m-%d %H:%M:%S"),
        ago(at, now_ms),
        duration_text(r["durationMs"].as_f64().unwrap_or(0.)),
        outcome_text(r)
    );
    let git = request_commands(r);
    let git = (!git.is_empty())
        .then(|| format!("git commands: {}", git.iter().map(|c| format!("#{c}")).collect::<Vec<_>>().join(", ")));
    [Some(head), Some(request_line(r)), git].into_iter().flatten().collect::<Vec<_>>().join("\n")
}

fn requests_body(v: &ActivityShown, weak: WeakEntity<GitVolt>, window: &Window, cx: &App) -> AnyElement {
    let a = &v.activity;
    let text = a.request_filter.as_ref().map_or(String::new(), |f| f.read(cx).text().to_string());
    let shown: Vec<&Value> =
        filter_requests(&a.requests, &text, a.failed_only, a.slow_only).into_iter().rev().collect();
    let now = (crate::format::now() * 1000.) as i64;
    let all_text = shown.iter().map(|r| request_text(r, now)).collect::<Vec<_>>().join("\n\n");
    let rows = shown
        .iter()
        .map(|r| {
            let id = r["id"].as_u64().unwrap_or(0);
            let failed = !r["error"].is_null();
            let (method, params) = (r["method"].as_str().unwrap_or_default(), r["params"].as_str().unwrap_or_default());
            let git = request_commands(r);
            let mut pills = vec![pill(format!("#{id}"), false, false)];
            if !git.is_empty() {
                let n = git.len();
                pills.push(pill(format!("{n} git"), false, false));
            }
            if let Some(e) = r["error"].as_str() {
                pills.push(pill(e.to_string(), false, true));
            }
            let line = request_line(r);
            let label = tip(
                line.clone(),
                div()
                    .flex()
                    .min_w_0()
                    .overflow_hidden()
                    .font_family(crate::diff::view::FONT)
                    .text_size(px(12.))
                    .child(div().flex_none().text_color(theme::text_normal()).child(method.to_string()))
                    .when(!params.is_empty(), |d| {
                        d.child(
                            div().min_w_0().truncate().text_color(theme::text_secondary()).child(format!(" {params}")),
                        )
                    }),
            )
            .into_any_element();
            let ms = duration_text(r["durationMs"].as_f64().unwrap_or(0.));
            let at = r["startedMs"].as_i64().unwrap_or(0);
            let (outcome, w) = (outcome_text(r), weak.clone());
            let head = format!("#{id} · {} · {ms} · ", local_time(at, "%Y-%m-%d %H:%M:%S"));
            let detail = move || {
                let links = git.iter().enumerate().map(|(i, c)| {
                    let (c, w) = (*c, w.clone());
                    div().flex().when(i > 0, |d| d.child(", ")).child(tip(
                        format!("Show git command #{c}"),
                        div()
                            .id(("request-git", c))
                            .cursor_pointer()
                            .text_color(theme::link())
                            .on_click(move |_, window, cx| {
                                w.update(cx, |v, cx| v.open_debug(Some(c), window, cx)).ok();
                            })
                            .child(format!("#{c}")),
                    ))
                });
                let has_git = !git.is_empty();
                detail_box()
                    .child(div().text_color(theme::text_selected()).child(line))
                    .child(div().flex().flex_wrap().text_color(theme::text_normal()).child(head).child(
                        div().text_color(if failed { theme::red() } else { theme::text_normal() }).child(outcome),
                    ))
                    .when(has_git, |d| {
                        d.child(
                            div()
                                .flex()
                                .flex_wrap()
                                .text_color(theme::text_normal())
                                .child("git commands: ")
                                .children(links),
                        )
                    })
            };
            DebugRow {
                key: ("request", id),
                failed,
                at_ms: at,
                label,
                pills,
                ms,
                copy: request_text(r, now),
                detail: Some(Box::new(detail)),
            }
            .render(a, now, &weak)
        })
        .collect::<Vec<_>>();
    let check = |id: &'static str, label: &'static str, on: bool, f: fn(&mut ActivityUi, bool)| {
        let weak = weak.clone();
        check_row(id, on, label, move |next, _, cx| {
            weak.update(cx, |v, cx| {
                f(&mut v.activity, next);
                v.sync_activity_shown();
                cx.refresh_windows();
            })
            .ok();
        })
    };
    let empty = if a.requests.is_empty() { "No requests yet" } else { "No request matches" };
    let count = format!("{} of {}", rows.len(), a.requests.len());
    let filter = a.request_filter.clone().map(|input| {
        let clear = input.clone();
        controls::clearable(
            "requests-filter",
            &input,
            move |_, cx| clear.update(cx, |i, cx| i.set_text("", cx)),
            window,
            cx,
        )
        .flex_none()
        .flex_shrink(1.)
        .w(px(320.))
        .min_w(px(120.))
    });
    let n = rows.len();
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .gap(px(8.))
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(16.))
                .min_h(px(28.))
                .children(filter)
                .child(check("requests-slow", "Slow only", a.slow_only, |a, on| a.slow_only = on))
                .child(check("requests-failed", "Failed only", a.failed_only, |a, on| a.failed_only = on))
                .child(div().flex_1().text_color(theme::text_secondary()).child(count))
                .child(copy_all("requests-copy-all", all_text, n > 0)),
        )
        .child(debug_list("requests-list", rows, empty))
        .into_any_element()
}

/// One action as plain text, for Copy and Copy all (`actionEntryText`).
fn action_text(e: &ActionEntry, now_ms: i64) -> String {
    let head = format!(
        "{} ({}) · {} · {} · {} · {} · {}",
        local_time(e.at_ms, "%Y-%m-%d %H:%M:%S"),
        ago(e.at_ms, now_ms),
        e.label,
        e.id,
        if e.menu { "menu" } else { "action" },
        seconds(e.ms),
        if e.ok { "ok" } else { "failed" }
    );
    e.error.as_ref().map_or_else(|| head.clone(), |err| format!("{head}\n{err}"))
}

fn actions_body(v: &ActivityShown, weak: WeakEntity<GitVolt>) -> AnyElement {
    let a = &v.activity;
    let shown: Vec<&ActionEntry> = a.actions.iter().rev().filter(|e| !a.failed_actions || !e.ok).collect();
    let now = (crate::format::now() * 1000.) as i64;
    let all_text = shown.iter().map(|e| action_text(e, now)).collect::<Vec<_>>().join("\n\n");
    let n = shown.len();
    let rows = shown
        .into_iter()
        .map(|e| {
            let error = e.error.clone();
            DebugRow {
                key: ("action", e.seq),
                failed: !e.ok,
                at_ms: e.at_ms,
                label: tip(e.label.clone(), div().truncate().text_color(theme::text_normal()).child(e.label.clone()))
                    .into_any_element(),
                pills: vec![
                    pill(e.id.clone(), true, false),
                    pill(if e.menu { "menu" } else { "action" }.into(), false, false),
                ],
                ms: seconds(e.ms),
                copy: action_text(e, now),
                detail: error.map(|err| {
                    Box::new(move || detail_box().child(div().text_color(theme::red()).child(err)))
                        as Box<dyn FnOnce() -> Div>
                }),
            }
            .render(a, now, &weak)
        })
        .collect::<Vec<_>>();
    let w = weak.clone();
    let failed = check_row("actions-failed", a.failed_actions, "Failed only", move |next, _, cx| {
        w.update(cx, |v, cx| {
            v.activity.failed_actions = next;
            v.sync_activity_shown();
            cx.refresh_windows();
        })
        .ok();
    });
    let empty = if a.failed_actions {
        "No failures"
    } else {
        "No actions yet: every menu, palette, shortcut and toolbar action appears here"
    };
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .gap(px(8.))
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(16.))
                .min_h(px(28.))
                .child(failed)
                .child(div().flex_1().text_color(theme::text_secondary()).child(format!("{n} of {}", a.actions.len())))
                .child(copy_all("actions-copy-all", all_text, n > 0)),
        )
        .child(debug_list("actions-list", rows, empty))
        .into_any_element()
}

impl GitVolt {
    /// `actionLog.ts`'s `track` and `runMenuRow`: an action or a context-menu row starts running. It's recorded
    /// done when `end_action` takes the returned outer one back, unless a write it sent settles it later. A row
    /// that runs a registered action is recorded as that action.
    pub(crate) fn begin_action(&mut self, id: &str, label: &str, menu: bool) -> Option<u64> {
        let a = &mut self.activity;
        if !menu && a.running_action.is_some_and(|s| a.actions.last().is_some_and(|e| e.seq == s && e.menu)) {
            a.actions.pop();
        }
        a.action_seq += 1;
        let at_ms = (crate::format::now() * 1000.) as i64;
        a.actions.push(ActionEntry {
            seq: a.action_seq,
            id: id.to_string(),
            label: label.to_string(),
            at_ms,
            ok: true,
            ms: 0,
            error: None,
            menu,
        });
        if a.actions.len() > ACTION_LOG_CAPACITY {
            a.actions.remove(0);
        }
        a.running_action.replace(a.action_seq)
    }

    pub(crate) fn end_action(&mut self, outer: Option<u64>) {
        if let Some(seq) = std::mem::replace(&mut self.activity.running_action, outer) {
            self.settle_action(seq, None);
        }
    }

    /// An action's (or the write it sent's) end: its time so far, and its error if it failed.
    pub(crate) fn settle_action(&mut self, seq: u64, error: Option<String>) {
        let now = (crate::format::now() * 1000.) as i64;
        if let Some(e) = self.activity.actions.iter_mut().rev().find(|e| e.seq == seq) {
            e.ms = (now - e.at_ms).max(0) as u64;
            if let Some(err) = error {
                e.ok = false;
                e.error = Some(err);
            }
        }
    }

    pub(crate) fn running_action(&self) -> Option<u64> {
        self.activity.running_action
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
                    let next = v.as_array().cloned().unwrap_or_default();
                    // A poll that finds the same ring draws nothing.
                    if next != t.activity.requests {
                        t.activity.requests = next;
                        t.sync_activity_shown();
                        cx.refresh_windows();
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    /// "Copy diagnostics": what the core says of itself, secrets scrubbed.
    fn copy_diagnostics(&mut self, cx: &mut Context<Self>) {
        let api = self.api.clone();
        // The settings whole, as the web's: the core scrubs the secrets.
        let ui = serde_json::from_value(serde_json::json!({ "userAgent": "GPUI", "settings": self.settings }));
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
                    crate::ui::toast::show("Diagnostics copied", cx);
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
/// The server's lines drawn for an entry; it keeps them all (web: `MAX_RENDERED`).
const MAX_RENDERED: usize = 2000;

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
        self.activity.extra_view = None;
        self.activity.focus_command = command;
        self.activity.focus_op = None;
        self.read_commands(cx);
        self.show_activity(window, cx);
    }

    /// The Debug window's Actions tab: an error's Details when no git command is linked to it.
    pub(crate) fn open_debug_actions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.activity.commands_view = false;
        self.activity.extra_view = Some("actions");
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
        self.ensure_command_filter(cx);
        if cfg!(test) {
            return;
        }
        let api = self.api.clone();
        let read = self.rt.spawn(async move { api.dispatch(gitvolt_core::api::Request::CommandLog).await });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(v)) = read.await {
                this.update(cx, |this, cx| {
                    let mut next = v.as_array().cloned().unwrap_or_default();
                    next.reverse();
                    if this.activity.commands_read && next == this.activity.commands {
                        return;
                    }
                    this.activity.commands = next;
                    this.activity.commands_read = true;
                    this.sync_activity_shown();
                    cx.notify();
                    cx.refresh_windows();
                })
                .ok();
            }
        })
        .detach();
    }

    /// While the window is open on Commands or Requests, its ring is read again every second, as the web's tabs
    /// poll; it stops once neither shows.
    fn poll_debug(&mut self, cx: &mut Context<Self>) {
        if self.activity.polling || cfg!(test) {
            return;
        }
        self.activity.polling = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(POLL_MS)).await;
                let more = this
                    .update(cx, |v, cx| {
                        let open = v.activity_open(cx);
                        match (open, v.activity.commands_view, v.activity.extra_view) {
                            (true, true, None) => v.read_commands(cx),
                            (true, _, Some("requests")) => v.read_requests(cx),
                            _ => {
                                v.activity.polling = false;
                                return false;
                            }
                        }
                        true
                    })
                    .unwrap_or(false);
                if !more {
                    break;
                }
            }
        })
        .detach();
    }

    fn show_activity(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.poll_debug(cx);
        self.sync_activity_shown();
        if modal::is_open(ACTIVITY_ID, cx) {
            cx.refresh_windows();
            return;
        }
        let this = cx.weak_entity();
        let size = window.viewport_size();
        let shown = self.activity_shown.clone();
        let m = Modal::new(ACTIVITY_ID, move |window, cx| activity_view(&shown.borrow(), this.clone(), window, cx))
            .width(size.width.as_f32() * 0.8);
        modal::open(m, window, cx);
    }

    /// What the open log draws: overlays build while the app is being updated, so it can't be read then.
    pub(crate) fn sync_activity_shown(&mut self) {
        *self.activity_shown.borrow_mut() = ActivityShown {
            activity: self.activity.clone(),
            ops: ActivityOps { activity: self.ops.activity.clone() },
            perf: self.perf.is_some(),
        };
    }

    pub(crate) fn activity_open(&self, cx: &App) -> bool {
        modal::is_open(ACTIVITY_ID, cx)
    }
}

fn activity_view(v: &ActivityShown, weak: WeakEntity<GitVolt>, window: &Window, cx: &mut App) -> AnyElement {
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
                        v.poll_debug(cx);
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
                            v.ensure_request_filter(cx);
                            v.read_requests(cx);
                            v.poll_debug(cx);
                        }
                        v.sync_activity_shown();
                        cx.refresh_windows();
                    })
                    .ok();
                })
                .child(label),
        )
    };
    let tool = |id: &'static str,
                glyph: &'static str,
                label: &'static str,
                on: bool,
                f: fn(&mut GitVolt, &mut Context<GitVolt>)| {
        let w = weak.clone();
        crate::ui::anchor(
            id,
            div()
                .id(id)
                .flex()
                .flex_none()
                .items_center()
                .gap(px(4.))
                .px(px(8.))
                .py(px(3.))
                .rounded(px(4.))
                .border_1()
                .border_color(theme::section_border())
                .cursor_pointer()
                .when(on, |d| d.bg(theme::selected_row()).text_color(theme::text_selected()))
                .hover(|d| d.bg(theme::hover_row()))
                .on_click(move |_, _, cx| {
                    w.update(cx, |v, cx| {
                        let outer = v.begin_action(id, label, false);
                        f(v, cx);
                        v.end_action(outer);
                    })
                    .ok();
                })
                .child(icon(glyph, 13., theme::text_secondary()))
                .child(label),
        )
    };
    let tools = div()
        .flex()
        .gap(px(6.))
        .child(tool("debug.copyDiagnostics", "clipboard-copy", "Copy diagnostics", false, |v, cx| {
            v.copy_diagnostics(cx)
        }))
        .child(tool("debug.openLogsFolder", "folder-open", "Open logs directory", false, |v, cx| {
            v.open_logs_folder(cx)
        }))
        .child(tool("debug.perfOverlay", "gauge", "Perf overlay", v.perf, |v, cx| v.toggle_perf_overlay(cx)));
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
        Some("requests") => requests_body(v, weak.clone(), window, cx),
        Some(_) => actions_body(v, weak.clone()),
        None if commands_view => commands_body(v, weak, window, cx),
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
    let now = (crate::format::now() * 1000.) as i64;
    let all_text = rows.iter().flatten().map(|i| entry_text(&v.ops.activity[*i], now)).collect::<Vec<_>>().join("\n\n");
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
        let copy = run.iter().map(|i| entry_text(&v.ops.activity[*i], now)).collect::<Vec<_>>().join("\n\n");
        let group: SharedString = format!("activity-row-{op}").into();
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
            .group(group.clone())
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
            .child(tip(
                format!("{} · {}", local_time(e.at_ms, "%Y-%m-%d %H:%M:%S"), ago(e.at_ms, now)),
                div().flex_none().w(px(64.)).text_color(theme::text_secondary()).child(local_time(e.at_ms, "%H:%M:%S")),
            ))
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
            let since = local_time(v.ops.activity[run[run.len() - 1]].at_ms, "%H:%M:%S");
            row =
                row.child(tip(format!("{} identical runs since {since}", run.len()), pill(format!("×{}", run.len()))));
        }
        row = row
            .child(
                div().flex_none().text_size(px(11.)).text_color(theme::text_secondary()).child(seconds(e.duration_ms)),
            )
            .child(tip(
                "Copy entry",
                div()
                    .id(("activity-copy", op))
                    .flex()
                    .flex_none()
                    .size(px(22.))
                    .items_center()
                    .justify_center()
                    .rounded(px(3.))
                    .cursor_pointer()
                    .invisible()
                    .group_hover(group, |d| d.visible())
                    .hover(|d| d.bg(theme::control_hover_bg()))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                        toast::show("Copied", cx);
                    })
                    .child(icon("copy", 13., theme::text_secondary())),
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
            let lines = e.remote.iter().filter(|l| l.kind != RemoteKind::Boilerplate).count();
            if lines > 0 {
                detail = detail.child(
                    div()
                        .px(px(22.))
                        .pt(px(4.))
                        .text_size(px(11.))
                        .text_color(theme::text_secondary())
                        .child(format!("Server output ({lines} {})", if lines == 1 { "line" } else { "lines" })),
                );
                for (i, l) in e.remote.iter().take(MAX_RENDERED).enumerate() {
                    let color = match l.kind {
                        RemoteKind::Boilerplate => theme::text_secondary(),
                        RemoteKind::Warning => theme::status_modified(),
                        RemoteKind::Info => theme::text_normal(),
                    };
                    detail = detail.child(mono().text_color(color).child(server_line(
                        ElementId::Name(format!("act-remote-{op}-{i}").into()),
                        &l.text,
                        &weak,
                    )));
                }
                if e.remote.len() > MAX_RENDERED {
                    let more = format!("… {} more lines", e.remote.len() - MAX_RENDERED);
                    detail = detail.child(mono().text_color(theme::text_secondary()).child(more));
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

/// git's global options before the subcommand that take a separate value.
const GLOBAL_WITH_VALUE: [&str; 7] =
    ["-c", "-C", "--git-dir", "--work-tree", "--namespace", "--exec-path", "--config-env"];

/// Subcommands that only read: the frequent background ones (status, diff, log, …).
const READS: [&str; 32] = [
    "status",
    "diff",
    "diff-files",
    "diff-index",
    "diff-tree",
    "log",
    "show",
    "rev-parse",
    "rev-list",
    "cat-file",
    "ls-files",
    "ls-tree",
    "ls-remote",
    "for-each-ref",
    "show-ref",
    "check-attr",
    "check-ignore",
    "merge-base",
    "merge-tree",
    "blame",
    "describe",
    "name-rev",
    "grep",
    "shortlog",
    "count-objects",
    "var",
    "version",
    "help",
    "whatchanged",
    "range-diff",
    "cherry",
    "patch-id",
];

fn command_args(c: &Value) -> Vec<&str> {
    c["args"].as_array().map_or(Vec::new(), |a| a.iter().filter_map(Value::as_str).collect())
}

/// No exit code means git was killed (cancel, timeout) or never started: a failure too.
fn command_failed(c: &Value) -> bool {
    c["ok"] != true
}

/// Where the subcommand (`status`, `fetch`, …) is in `args`, past git's global options.
fn subcommand_of(args: &[&str]) -> Option<usize> {
    let mut i = 0;
    while i < args.len() {
        let a = args[i];
        if GLOBAL_WITH_VALUE.contains(&a) {
            i += 2;
            continue;
        }
        if !a.starts_with('-') {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Whether a command only read the repository (`CommandLogView.tsx`'s `isReadCommand`): the ambiguous
/// ones count only in their listing or reading forms.
fn is_read_command(args: &[&str]) -> bool {
    let Some(at) = subcommand_of(args) else { return true };
    let sub = args[at];
    if READS.contains(&sub) {
        return true;
    }
    let rest = &args[at + 1..];
    let has = |flags: &[&str]| {
        rest.iter().any(|a| flags.iter().any(|f| a == f || a.strip_prefix(f).is_some_and(|r| r.starts_with('='))))
    };
    let first = rest.first().copied();
    match sub {
        "config" => {
            has(&[
                "--get",
                "--get-all",
                "--get-regexp",
                "--get-urlmatch",
                "--list",
                "-l",
                "--show-origin",
                "--show-scope",
            ]) || matches!(first, Some("get" | "list"))
        }
        "stash" => matches!(first, Some("list" | "show")),
        "worktree" => first == Some("list"),
        "remote" => matches!(first, None | Some("-v" | "get-url" | "show")),
        "branch" => {
            const WRITES: [&str; 14] = [
                "-d",
                "-D",
                "-m",
                "-M",
                "-c",
                "-C",
                "-f",
                "-u",
                "--delete",
                "--move",
                "--copy",
                "--force",
                "--set-upstream-to",
                "--unset-upstream",
            ];
            rest.is_empty()
                || has(&["--list", "-l", "--contains", "--merged", "--no-merged", "--show-current"])
                || rest.iter().all(|a| a.starts_with('-') && !WRITES.contains(a))
        }
        "hash-object" => !has(&["-w"]),
        "symbolic-ref" => rest.iter().filter(|a| !a.starts_with('-')).count() <= 1,
        _ => false,
    }
}

/// The Commands tab's list: `keep` (the command an error points at) stays past Hide reads, and so does a failed read.
fn filter_commands<'a>(
    entries: &'a [Value],
    text: &str,
    failed_only: bool,
    hide_reads: bool,
    keep: Option<u64>,
) -> Vec<&'a Value> {
    let needle = text.trim().to_lowercase();
    entries
        .iter()
        .filter(|c| {
            let failed = command_failed(c);
            if failed_only && !failed {
                return false;
            }
            let args = command_args(c);
            if hide_reads && c["id"].as_u64() != keep && !failed && is_read_command(&args) {
                return false;
            }
            needle.is_empty()
                || format!(
                    "{}\n{}\n{}",
                    args.join(" "),
                    c["cwd"].as_str().unwrap_or_default(),
                    c["stderr"].as_str().unwrap_or_default()
                )
                .to_lowercase()
                .contains(&needle)
        })
        .collect()
}

/// An argument as it would be typed: quoted unless it's only safe characters.
fn quote(a: &str) -> String {
    let safe = |c: char| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c);
    if !a.is_empty() && a.chars().all(safe) { a.to_string() } else { format!("'{}'", a.replace('\'', r"'\''")) }
}

/// The command as it would be typed (the args are already redacted by the core).
fn command_line(c: &Value) -> String {
    format!("$ git {}", command_args(c).into_iter().map(quote).collect::<Vec<_>>().join(" "))
}

fn exit_text(c: &Value) -> String {
    c["exitCode"].as_i64().map_or_else(|| "no exit code".to_string(), |n| format!("exit {n}"))
}

pub(super) fn seconds(ms: u64) -> String {
    if ms < 1000 { format!("{ms} ms") } else { format!("{:.1} s", ms as f64 / 1000.) }
}

/// `activityLog.ts`'s `relativeTime`.
pub(super) fn ago(at_ms: i64, now_ms: i64) -> String {
    let s = ((now_ms - at_ms) as f64 / 1000.).round().max(0.) as i64;
    match s {
        0..5 => "just now".into(),
        5..60 => format!("{s} s ago"),
        60..3600 => format!("{} min ago", s / 60),
        3600..86400 => format!("{} h ago", s / 3600),
        _ => format!("{} d ago", s / 86400),
    }
}

pub(super) fn local_time(ms: i64, format: &str) -> String {
    use chrono::TimeZone;
    chrono::Local.timestamp_millis_opt(ms).single().map_or_else(String::new, |d| d.format(format).to_string())
}

/// One command as plain text, for Copy and Copy all.
fn command_text(c: &Value, now_ms: i64) -> String {
    let at = c["startedMs"].as_i64().unwrap_or(0);
    let head = format!(
        "#{} · {} ({}) · {} · {} · {}",
        c["id"].as_u64().unwrap_or(0),
        local_time(at, "%Y-%m-%d %H:%M:%S"),
        ago(at, now_ms),
        exit_text(c),
        seconds(c["durationMs"].as_u64().unwrap_or(0)),
        c["cwd"].as_str().unwrap_or_default()
    );
    let stderr = c["stderr"].as_str().unwrap_or_default().trim_end();
    [head, command_line(c), stderr.to_string()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n")
}

/// The last part of a folder path (the pill; the whole path is its tooltip).
fn folder_name(cwd: &str) -> &str {
    let trimmed = cwd.trim_end_matches(['/', '\\']);
    trimmed.rsplit(['/', '\\']).next().filter(|s| !s.is_empty()).unwrap_or(cwd)
}

impl GitVolt {
    /// The Commands tab's filter box, made once.
    fn ensure_command_filter(&mut self, cx: &mut Context<Self>) {
        if self.activity.command_filter.is_some() {
            return;
        }
        let input = cx.new(|cx| {
            // Esc closes the dialog, text or not (`useModalKeys`).
            TextInput::new(cx).placeholder("Filter: args, dir, stderr").spell_check(true)
        });
        cx.subscribe(&input, |_, _, e: &InputEvent, cx| {
            if *e == InputEvent::Changed {
                cx.refresh_windows();
            }
        })
        .detach();
        self.activity.command_filter = Some(input);
    }

    /// The Requests tab's filter box, made once.
    fn ensure_request_filter(&mut self, cx: &mut Context<Self>) {
        if self.activity.request_filter.is_some() {
            return;
        }
        let input = cx.new(|cx| TextInput::new(cx).placeholder("Filter: method, params, error").spell_check(true));
        cx.subscribe(&input, |_, _, e: &InputEvent, cx| {
            if *e == InputEvent::Changed {
                cx.refresh_windows();
            }
        })
        .detach();
        self.activity.request_filter = Some(input);
        self.sync_activity_shown();
    }
}

fn commands_body(v: &ActivityShown, weak: WeakEntity<GitVolt>, window: &Window, cx: &App) -> AnyElement {
    let a = &v.activity;
    let text = a.command_filter.as_ref().map_or(String::new(), |f| f.read(cx).text().to_string());
    let shown = filter_commands(&a.commands, &text, a.failed_commands, !a.show_reads, a.focus_command);
    let now = (crate::format::now() * 1000.) as i64;
    let loading = !a.commands_read && a.commands.is_empty();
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
    let all_text = shown.iter().map(|c| command_text(c, now)).collect::<Vec<_>>().join("\n\n");
    let n = shown.len();
    let filter = a.command_filter.clone().map(|input| {
        let clear = input.clone();
        controls::clearable(
            "commands-filter",
            &input,
            move |_, cx| clear.update(cx, |i, cx| i.set_text("", cx)),
            window,
            cx,
        )
        .flex_none()
        .flex_shrink(1.)
        .w(px(320.))
        .min_w(px(120.))
    });
    let toolbar = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(16.))
        .min_h(px(28.))
        .children(filter)
        .child(check("cmd-hide-reads", "Hide reads", !a.show_reads, |a, on| a.show_reads = !on, weak.clone()))
        .child(check("cmd-failed", "Failed only", a.failed_commands, |a, on| a.failed_commands = on, weak.clone()))
        .child(
            div()
                .flex_1()
                .text_color(theme::text_secondary())
                .when(!loading, |d| d.child(format!("{n} of {}", a.commands.len()))),
        )
        .child(controls::button("cmd-copy-all", "Copy all", ButtonKind::Plain, n > 0).when(n > 0, |d| {
            d.on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(all_text.clone()));
                toast::show("Copied", cx);
            })
        }));
    let missing =
        a.focus_command.filter(|id| !loading && !a.commands.iter().any(|c| c["id"].as_u64() == Some(*id))).map(|id| {
            div()
                .p(px(8.))
                .text_color(theme::text_secondary())
                .child(format!("Command #{id} is no longer in the log: it keeps the last 1000."))
        });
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
    let empty = if loading {
        Some("Loading…")
    } else if shown.is_empty() {
        Some(if a.commands.is_empty() { "No git commands yet" } else { "No command matches" })
    } else {
        None
    };
    if let Some(t) = empty {
        list = list.child(div().p(px(8.)).text_color(theme::text_secondary()).child(t));
    }
    let mono = || div().font_family(crate::diff::view::FONT).text_size(px(12.));
    for c in shown {
        let id = c["id"].as_u64().unwrap_or(0);
        let focused = a.focus_command == Some(id);
        let failed = command_failed(c);
        let open = (failed || focused) != a.flipped_commands.contains(&id);
        let line = command_line(c);
        let cwd = c["cwd"].as_str().unwrap_or_default().to_string();
        let at = c["startedMs"].as_i64().unwrap_or(0);
        let copy = command_text(c, now);
        let group: SharedString = format!("cmd-row-{id}").into();
        let mut pills = div()
            .flex()
            .flex_none()
            .gap(px(4.))
            .child(tip(cwd.clone(), pill(folder_name(&cwd).to_string(), true, false)))
            .child(pill(format!("#{id}"), false, false));
        if failed {
            pills = pills.child(pill(exit_text(c), false, true));
        }
        let w = weak.clone();
        let main = div()
            .id(("command-row", id))
            .group(group.clone())
            .flex()
            .items_center()
            .gap(px(8.))
            .h(px(26.))
            .pl(px(4.))
            .pr(px(6.))
            .cursor_pointer()
            .hover(|d| d.bg(theme::hover_row()))
            .when(focused, |d| d.bg(theme::selected_row()))
            .on_click(move |_, _, cx| {
                w.update(cx, |v, cx| {
                    if !v.activity.flipped_commands.remove(&id) {
                        v.activity.flipped_commands.insert(id);
                    }
                    cx.refresh_windows();
                })
                .ok();
            })
            .child(div().flex().flex_none().size(px(16.)).items_center().justify_center().child(icon(
                if open { "chevron-down" } else { "chevron-right" },
                13.,
                theme::text_secondary(),
            )))
            .child(div().flex_none().child(if failed {
                icon("x", 14., theme::red())
            } else {
                icon("check", 14., theme::green())
            }))
            .child(tip(
                format!("{} · {}", local_time(at, "%Y-%m-%d %H:%M:%S"), ago(at, now)),
                div().flex_none().w(px(64.)).text_color(theme::text_secondary()).child(local_time(at, "%H:%M:%S")),
            ))
            .child(tip(
                line.clone(),
                mono().flex_1().min_w_0().truncate().text_color(theme::text_normal()).child(line.clone()),
            ))
            .child(pills)
            .child(
                div()
                    .flex_none()
                    .w(px(64.))
                    .flex()
                    .justify_end()
                    .text_color(theme::text_secondary())
                    .child(seconds(c["durationMs"].as_u64().unwrap_or(0))),
            )
            .child(
                div()
                    .id(("command-copy", id))
                    .flex()
                    .flex_none()
                    .size(px(22.))
                    .items_center()
                    .justify_center()
                    .rounded(px(3.))
                    .invisible()
                    .group_hover(group, |d| d.visible())
                    .hover(|d| d.bg(theme::control_hover_bg()))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                        toast::show("Copied", cx);
                    })
                    .child(icon("copy", 13., theme::text_secondary())),
            );
        let stderr = c["stderr"].as_str().unwrap_or_default().trim_end().to_string();
        let detail = open.then(|| {
            div().pl(px(48.)).pr(px(8.)).pb(px(8.)).child(
                div()
                    .mt(px(4.))
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(theme::section_border())
                    .bg(theme::app_bg())
                    .flex()
                    .flex_col()
                    .child(mono().text_color(theme::text_selected()).child(line))
                    .child(mono().text_color(theme::text_normal()).child(format!("{cwd} · {}", exit_text(c))))
                    .when(!stderr.trim().is_empty(), |d| {
                        d.child(
                            mono().text_color(if failed { theme::red() } else { theme::text_normal() }).child(stderr),
                        )
                    }),
            )
        });
        list = list.child(
            div()
                .flex()
                .flex_col()
                .flex_none()
                .border_b_1()
                .border_color(theme::section_border())
                .when(failed, |d| d.border_l_2().border_color(theme::red()))
                .child(main)
                .children(detail),
        );
    }
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .gap(px(8.))
        .child(toolbar)
        .children(missing)
        .child(list)
        .into_any_element()
}

/// A server's line, its URLs links that open in the browser (web: `ServerOutput`'s `Linkified`).
fn server_line(id: impl Into<ElementId>, text: &str, weak: &WeakEntity<GitVolt>) -> InteractiveText {
    let ranges = url_ranges(text);
    let link = HighlightStyle {
        color: Some(theme::blue()),
        underline: Some(UnderlineStyle { thickness: px(1.), color: Some(theme::blue()), wavy: false }),
        ..Default::default()
    };
    let styled = StyledText::new(text.to_string()).with_highlights(ranges.iter().map(|r| (r.clone(), link)));
    let (urls, weak) = (ranges.iter().map(|r| text[r.clone()].to_string()).collect::<Vec<_>>(), weak.clone());
    InteractiveText::new(id, styled).on_click(ranges, move |i, _, cx| {
        if let Some(url) = urls.get(i).cloned() {
            weak.update(cx, |v, _| v.forge_open_url(url)).ok();
        }
    })
}

/// The web's `/(https?:\/\/[^\s]+)/g`.
fn url_ranges(text: &str) -> Vec<std::ops::Range<usize>> {
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(k) = text[i..].find("http") {
        let at = i + k;
        let rest = &text[at..];
        let Some(scheme) = ["https://", "http://"].iter().find(|s| rest.starts_with(**s)).map(|s| s.len()) else {
            i = at + 4;
            continue;
        };
        let end = rest[scheme..].find(char::is_whitespace).map_or(text.len(), |e| at + scheme + e);
        if end > at + scheme {
            out.push(at..end);
        }
        i = end.max(at + scheme);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    fn e(id: u64, args: &[&str], exit: Option<i32>, stderr: &str) -> Value {
        json!({ "id": id, "args": args, "cwd": "/r", "startedMs": 1_767_225_600_000_i64 + id as i64, "durationMs": id, "exitCode": exit, "ok": exit == Some(0), "stderr": stderr })
    }

    #[test]
    fn a_servers_urls_are_found_as_the_webs() {
        let t = "visit: https://gitlab.example.com/g/p/-/merge_requests/new?x=1 or http:// then httpx http://a";
        let found: Vec<&str> = url_ranges(t).into_iter().map(|r| &t[r]).collect();
        assert_eq!(found, ["https://gitlab.example.com/g/p/-/merge_requests/new?x=1", "http://a"]);
    }

    fn ids(list: Vec<&Value>) -> Vec<u64> {
        list.into_iter().map(|c| c["id"].as_u64().unwrap()).collect()
    }

    #[test]
    fn commands_filter_by_text_across_args_dir_and_stderr_and_by_failure() {
        let entries = [
            e(1, &["status"], Some(0), ""),
            e(2, &["fetch", "--all"], Some(128), "fatal: Authentication failed"),
            e(3, &["log", "--format=%H %s"], Some(0), ""),
        ];
        assert_eq!(ids(filter_commands(&entries, "fetch", false, false, None)), [2]);
        assert_eq!(ids(filter_commands(&entries, "AUTHENTICATION", false, false, None)), [2]);
        assert_eq!(ids(filter_commands(&entries, "", true, false, None)), [2]);
        // No exit code: killed or never started.
        assert_eq!(filter_commands(&[e(4, &["x"], None, "")], "", true, false, None).len(), 1);
        assert_eq!(filter_commands(&entries, "", false, false, None).len(), 3);
    }

    #[test]
    fn hide_reads_keeps_the_actions_a_failed_read_and_the_command_an_error_points_at() {
        let log = [
            e(1, &["status"], Some(0), ""),
            e(2, &["-c", "core.quotepath=off", "diff", "--stat"], Some(0), ""),
            e(3, &["commit", "-m", "x"], Some(0), ""),
            e(4, &["log"], Some(128), "bad"),
            e(5, &["rev-parse", "HEAD"], Some(0), ""),
        ];
        assert_eq!(ids(filter_commands(&log, "", false, true, None)), [3, 4]);
        assert_eq!(ids(filter_commands(&log, "", false, true, Some(5))), [3, 4, 5]);
        assert_eq!(filter_commands(&log, "", false, false, None).len(), 5);
    }

    #[test]
    fn a_read_is_told_from_an_action_past_gits_global_options() {
        let args = ["-C", "/r", "-c", "a=b", "--no-optional-locks", "status"];
        assert_eq!(subcommand_of(&args).map(|i| args[i]), Some("status"));
        assert!(is_read_command(&["status", "--porcelain=v2"]));
        assert!(is_read_command(&["config", "--get", "user.name"]));
        assert!(!is_read_command(&["config", "user.name", "X"]));
        assert!(is_read_command(&["branch", "--list"]));
        assert!(!is_read_command(&["branch", "-D", "old"]));
        assert!(is_read_command(&["stash", "list"]));
        assert!(!is_read_command(&["stash", "push"]));
        assert!(is_read_command(&["--version"]));
        assert!(!is_read_command(&["fetch", "--all"]));
        assert!(!is_read_command(&["push", "origin", "main"]));
    }

    #[test]
    fn requests_filter_by_method_params_and_error_and_copy_with_their_git_commands() {
        let r = |id: u64, method: &str, params: &str, ms: f64, error: Option<&str>, commands: &[u64]| json!({ "id": id, "method": method, "params": params, "startedMs": 1_767_225_600_000_i64, "durationMs": ms, "error": error, "errorMessage": error.map(|_| "no such repository"), "commands": commands });
        let log = [
            r(1, "graph", "repo=1", 240., None, &[7, 8]),
            r(2, "openRepo", "", 3., Some("notFound"), &[]),
            r(3, "forgeMrDetail", "number=42", 120., None, &[]),
        ];
        let ids = |l: Vec<&Value>| l.into_iter().map(|r| r["id"].as_u64().unwrap()).collect::<Vec<_>>();
        assert_eq!(ids(filter_requests(&log, "GRAPH", false, false)), [1]);
        assert_eq!(ids(filter_requests(&log, "no such", false, false)), [2]);
        assert_eq!(ids(filter_requests(&log, "", true, false)), [2]);
        assert_eq!(ids(filter_requests(&log, "", false, true)), [1, 3]);
        let text = request_text(&log[0], 1_767_225_600_000 + 90_000);
        assert!(text.starts_with("#1 · "), "{text}");
        assert!(text.ends_with("(1 min ago) · 240 ms · ok\ngraph repo=1\ngit commands: #7, #8"), "{text}");
        assert!(request_text(&log[1], 0).contains("notFound: no such repository\nopenRepo"));
    }

    #[test]
    fn an_action_copies_with_its_source_time_and_error() {
        let e = ActionEntry {
            seq: 1,
            id: "repo.fetch".into(),
            label: "Fetch all".into(),
            at_ms: 1_767_225_600_000,
            ok: false,
            ms: 1500,
            error: Some("denied".into()),
            menu: false,
        };
        let text = action_text(&e, 1_767_225_600_000);
        assert!(text.ends_with("(just now) · Fetch all · repo.fetch · action · 1.5 s · failed\ndenied"), "{text}");
    }

    #[test]
    fn a_command_reads_as_it_would_be_typed() {
        assert_eq!(command_line(&e(3, &["log", "--format=%H %s"], Some(0), "")), "$ git log '--format=%H %s'");
        assert_eq!(command_line(&e(5, &["commit", "-m", "it's"], Some(0), "")), r"$ git commit -m 'it'\''s'");
        let text = command_text(&e(2, &["fetch"], Some(128), "fatal: no\n"), 1_767_225_600_000 + 2 + 90_000);
        assert!(text.starts_with("#2 · "), "{text}");
        assert!(text.contains("(1 min ago) · exit 128 · 2 ms · /r\n$ git fetch\nfatal: no"), "{text}");
        assert_eq!(exit_text(&e(1, &["x"], None, "")), "no exit code");
        assert_eq!(folder_name("/home/someone/repo/"), "repo");
    }
}
