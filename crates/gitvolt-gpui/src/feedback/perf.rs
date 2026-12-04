//! The performance overlay (`ui/src/debug/PerfOverlay.tsx`), the Activity window's Perf overlay toggle: frames over the
//! last 500 ms, the process's CPU and memory, and the last 50 core requests with their times. Presses pass through it
//! but for its close. Read every 500 ms only while it's on, and drawn again only when a number changed.

use crate::app::{GitVolt, icon};
use crate::theme;
use gpui::prelude::*;
use gpui::*;
use std::time::{Duration, Instant};

const WINDOW: Duration = Duration::from_millis(500);
const CALLS: usize = 50;

#[derive(Default, Clone, PartialEq)]
pub(crate) struct PerfNumbers {
    pub(crate) fps: u32,
    pub(crate) dropped: u32,
    /// CPU % since the last read and resident MB; none where the system doesn't say (no `/proc`).
    pub(crate) usage: Option<(u32, u64)>,
    /// Newest first: the method, its ms, whether it worked.
    pub(crate) calls: Vec<(String, f64, bool)>,
}

pub(crate) struct Perf {
    pub(crate) shown: PerfNumbers,
    _poll: Task<()>,
}

/// The resident memory, in MB; 0 where there's no `/proc` (`bench.rs`'s, without its slower `smaps_rollup`).
fn rss_mb() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| s.lines().find(|l| l.starts_with("VmRSS:"))?.split_whitespace().nth(1)?.parse::<u64>().ok())
        .unwrap_or(0)
        / 1024
}

/// The request log's last `CALLS`, newest first.
/// The Debug tools' own traffic, not listed (web: `DEBUG_METHODS`).
const DEBUG_METHODS: [&str; 7] =
    ["commandLog", "requestLog", "logFrontend", "logsDir", "diagnostics", "openLogsFolder", "setDebugLogging"];

fn calls_of(log: &serde_json::Value) -> Vec<(String, f64, bool)> {
    let list = log.as_array().map_or(&[][..], Vec::as_slice);
    list.iter()
        .rev()
        .filter(|r| !r["method"].as_str().is_some_and(|m| DEBUG_METHODS.contains(&m)))
        .take(CALLS)
        .map(|r| {
            (
                r["method"].as_str().unwrap_or_default().to_string(),
                r["durationMs"].as_f64().unwrap_or(0.),
                r["error"].is_null(),
            )
        })
        .collect()
}

impl GitVolt {
    pub(crate) fn toggle_perf_overlay(&mut self, cx: &mut Context<Self>) {
        if self.perf.take().is_some() {
            crate::zoom::meter(false);
        } else {
            crate::zoom::meter(true);
            self.perf = Some(Perf { shown: PerfNumbers::default(), _poll: self.poll_perf(cx) });
        }
        self.sync_activity_shown();
        cx.notify();
        cx.refresh_windows();
    }

    fn poll_perf(&self, cx: &mut Context<Self>) -> Task<()> {
        let (api, rt) = (self.api.clone(), self.rt.clone());
        cx.spawn(async move |this, cx| {
            let (mut at, mut cpu) = (Instant::now(), crate::bench::cpu_ms());
            loop {
                cx.background_executor().timer(WINDOW).await;
                let log = if cfg!(test) {
                    Ok(serde_json::Value::Null)
                } else {
                    let api = api.clone();
                    match rt.spawn(async move { api.dispatch(gitvolt_core::api::Request::RequestLog).await }).await {
                        Ok(r) => r,
                        Err(e) => Err(gitvolt_core::error::GbError::other(e.to_string())),
                    }
                };
                let (frames, dropped) = crate::zoom::meter_take();
                let secs = at.elapsed().as_secs_f64().max(0.001);
                let now_cpu = crate::bench::cpu_ms();
                let rss = rss_mb();
                let usage = (rss > 0).then(|| ((now_cpu.saturating_sub(cpu) as f64 / 10. / secs).round() as u32, rss));
                (at, cpu) = (Instant::now(), now_cpu);
                let live = this.update(cx, |v, cx| {
                    let Some(p) = v.perf.as_mut() else { return };
                    let next = PerfNumbers {
                        fps: (f64::from(frames) / secs).round() as u32,
                        dropped,
                        usage,
                        calls: log.as_ref().map_or_else(|_| p.shown.calls.clone(), calls_of),
                    };
                    if next != p.shown {
                        p.shown = next;
                        cx.notify();
                    }
                });
                if live.is_err() {
                    return;
                }
            }
        })
    }
}

/// Top right, over everything. Nothing in it takes the pointer but its close.
pub(crate) fn overlay(v: &GitVolt, cx: &mut Context<GitVolt>) -> Option<AnyElement> {
    let p = v.perf.as_ref()?;
    let n = &p.shown;
    let head = div()
        .flex()
        .items_center()
        .justify_between()
        .mb(px(4.))
        .child(div().text_color(theme::text_selected()).child(format!("{} fps · {} dropped", n.fps, n.dropped)))
        .child(crate::ui::anchor(
            "perf-close",
            div()
                .id("perf-close")
                .flex()
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_perf_overlay(cx);
                }))
                .child(icon("x", 12., theme::text_secondary())),
        ));
    let calls = n.calls.iter().map(|(method, ms, ok)| {
        div()
            .flex()
            .when(!ok, |d| d.text_color(theme::status_deleted()))
            .child(div().flex_1().min_w_0().truncate().child(method.clone()))
            .child(div().flex_none().pl(px(8.)).child(format!("{ms:.1} ms")))
    });
    Some(
        crate::ui::anchor(
            "perf-overlay",
            div()
                .absolute()
                .top(px(8.))
                .right(px(8.))
                .w(px(260.))
                .max_h(px(v.window_height / 2.))
                .overflow_hidden()
                .px(px(8.))
                .py(px(6.))
                .font_family(crate::app::MONO_FONT)
                .text_size(px(11.))
                .line_height(relative(1.4))
                .text_color(theme::text_normal())
                .bg(theme::panel_bg1())
                .border_1()
                .border_color(theme::section_border())
                .rounded(px(4.))
                .opacity(0.92)
                .child(head)
                .when_some(n.usage, |d, (cpu, mb)| {
                    d.child(div().mb(px(4.)).text_color(theme::text_secondary()).child(format!("CPU {cpu}% · {mb} MB")))
                })
                .children(calls),
        )
        .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::prelude::v1::test;

    #[test]
    fn the_debug_tools_own_calls_arent_listed() {
        let log = json!([{ "method": "graph", "durationMs": 2.0 }, { "method": "diagnostics", "durationMs": 9.0 }]);
        assert_eq!(calls_of(&log), [("graph".to_string(), 2.0, true)]);
    }

    #[test]
    fn the_calls_are_the_last_fifty_newest_first_failures_marked() {
        let log: Vec<_> = (0..60)
            .map(|i| json!({ "method": format!("m{i}"), "durationMs": 1.5, "error": if i == 59 { json!("Git") } else { json!(null) } }))
            .collect();
        let calls = calls_of(&json!(log));
        assert_eq!(calls.len(), 50);
        assert_eq!(calls[0], ("m59".to_string(), 1.5, false));
        assert_eq!(calls[49].0, "m10");
        assert!(calls[1].2);
    }

    #[gpui::test]
    fn the_toggle_shows_and_hides_it_and_a_press_on_it_passes_through(cx: &mut gpui::TestAppContext) {
        let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 3);
        let anchor = |cx: &mut VisualTestContext, key: &str| cx.update(|_, cx| crate::ui::Ui::get(cx).anchor(key));
        window.update(&mut cx, |v, _, cx| v.toggle_perf_overlay(cx)).unwrap();
        cx.run_until_parked();
        let over = anchor(&mut cx, "perf-overlay").expect("shown");
        // The bell sits under it, top right: a press there opens the bell's menu.
        let bell = anchor(&mut cx, "bell").expect("the bell");
        let at = point(bell.center().x, over.top().max(bell.top()) + px(4.));
        assert!(over.contains(&at) && bell.contains(&at), "{over:?} {bell:?}");
        cx.simulate_click(at, Modifiers::none());
        cx.run_until_parked();
        assert!(cx.update(|_, cx| crate::ui::menu::is_open_on("bell", cx)), "the press went through to the bell");
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        // Its close takes the press, and hides it.
        let close = anchor(&mut cx, "perf-close").expect("its close");
        cx.simulate_click(close.center(), Modifiers::none());
        cx.run_until_parked();
        assert!(window.update(&mut cx, |v, _, _| v.perf.is_none()).unwrap());
        assert!(!cx.update(|_, cx| crate::ui::menu::is_open_on("bell", cx)), "the close didn't reach the bell");
        // The Activity window's toggle shows it again.
        window.update(&mut cx, |v, window, cx| v.open_activity(None, window, cx)).unwrap();
        cx.run_until_parked();
        let toggle = anchor(&mut cx, "debug.perfOverlay").expect("the header's toggle");
        cx.simulate_click(toggle.center(), Modifiers::none());
        cx.run_until_parked();
        assert!(window.update(&mut cx, |v, _, _| v.perf.is_some()).unwrap());
    }
}
