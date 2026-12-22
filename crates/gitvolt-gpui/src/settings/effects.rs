//! What each setting does once it's set: the rows only store a value, this makes it take effect.

use crate::app::GitVolt;
use crate::settings::object_at;
use gitvolt_core::api::Request;
use gpui::*;
use serde_json::{Value, json};

impl GitVolt {
    /// The shown tab's graph again.
    pub(crate) fn reload_active(&mut self, cx: &mut Context<Self>) {
        if let Some(repo) = self.tabs.get(self.active).filter(|t| !t.is_open_tab()).map(|t| t.id) {
            self.reload(repo, cx);
        }
    }

    pub(super) fn send_debug_logging(&mut self, _: &mut Context<Self>) {
        let debug = self.settings["debugLogging"] == true;
        let api = self.api.clone();
        self.rt.spawn(async move { api.dispatch(Request::SetDebugLogging { debug }).await });
    }

    pub(crate) fn open_logs_folder(&mut self, cx: &mut Context<Self>) {
        let api = self.api.clone();
        let done = self.rt.spawn(async move { api.dispatch(Request::OpenLogsFolder).await });
        cx.spawn(async move |this, cx| {
            if let Ok(Err(e)) = done.await {
                this.update(cx, |_, cx| crate::ui::toast::show(e.message, cx)).ok();
            }
        })
        .detach();
    }

    /// The last run's crash, said once (`logging::take_crash`): what and where, the log to share and the folder it's in.
    pub(crate) fn show_last_crash(&mut self, cx: &mut Context<Self>) {
        let Some(dir) = gitvolt_core::paths::cache_base().map(|c| c.join(crate::APP_DIR).join("logs")) else { return };
        let Some(crash) = gitvolt_core::logging::take_crash(&dir) else { return };
        let details =
            format!("GitVolt {} quit unexpectedly at {}: {}", crate::APP_VERSION, crash.location, crash.message);
        let weak = cx.weak_entity();
        let actions = vec![
            crate::ui::toast::ToastAction {
                label: "Open logs folder".into(),
                run: std::rc::Rc::new(move |_, cx| {
                    weak.update(cx, |v, cx| v.open_logs_folder(cx)).ok();
                }),
            },
            crate::ui::toast::ToastAction {
                label: "Copy details".into(),
                run: std::rc::Rc::new(move |_, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(details.clone()));
                    crate::ui::toast::show("Copied", cx);
                }),
            },
        ];
        crate::ui::toast::show_with(
            "GitVolt quit unexpectedly last time. Its log says what happened: sharing it helps fix it.",
            crate::ui::toast::Options {
                actions,
                sticky: true,
                error: true,
                detail: Some(crash.message.into()),
                ..Default::default()
            },
            cx,
        );
    }

    /// The window came to the front: the identity may have changed in a terminal meanwhile.
    pub(crate) fn settings_on_focus(&mut self, cx: &mut Context<Self>) {
        self.settings_ui.identity_for = None;
        self.network_on_focus();
        if self.settings_ui.open {
            cx.notify();
        }
    }

    /// On showing the page, on each open, when the window comes to the front, when the tab or the extra config changes
    /// (web: `gitIdentity`).
    pub(super) fn read_git_identity(&mut self, cx: &mut Context<Self>) {
        if cfg!(test) {
            return;
        }
        let tab = self.tabs.get(self.active).filter(|t| !t.is_open_tab());
        let (repo, worktree) = (tab.map(|t| t.id), tab.map(|t| t.worktree.clone()));
        let key = (
            repo.unwrap_or(0),
            format!(
                "{}|{}",
                worktree.as_deref().unwrap_or_default(),
                self.profile["extraGitconfig"].as_str().unwrap_or_default()
            ),
        );
        if self.settings_ui.identity_for.as_ref() == Some(&key) {
            return;
        }
        self.settings_ui.identity_for = Some(key);
        let api = self.api.clone();
        let read = self.rt.spawn(async move {
            api.dispatch(Request::GitIdentity { repo: repo.map(crate::app::core_repo), worktree }).await
        });
        cx.spawn(async move |this, cx| {
            let answer = read.await;
            this.update(cx, |v, cx| {
                v.settings_ui.identity = answer.ok().and_then(Result::ok);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The openers when no tab has them (Settings over the Open screen).
    pub(super) fn read_settings_openers(&mut self, cx: &mut Context<Self>) {
        if cfg!(test) || self.settings_openers.is_some() {
            return;
        }
        let api = self.api.clone();
        self.settings_openers = Some(Default::default());
        let read = self.rt.spawn(async move { api.dispatch(Request::ListOpeners).await });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(v)) = read.await {
                this.update(cx, |t, cx| {
                    t.settings_openers = Some(std::rc::Rc::new(crate::open_in::openers_of(&v)));
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    /// The list again: a Custom entry joins or leaves it.
    pub(super) fn refresh_openers(&mut self, cx: &mut Context<Self>) {
        let repos: Vec<u32> = self.tabs.iter().filter(|t| !t.is_open_tab()).map(|t| t.id).collect();
        for repo in repos {
            self.list_openers(repo, cx);
        }
    }

    /// `EditorPicker`'s check: only a template that passes is saved; the draft stays in the field meanwhile.
    pub(super) fn validate_editor_template(
        &mut self,
        def: &'static crate::settings::pages::Def,
        text: &str,
        cx: &mut Context<Self>,
    ) {
        self.settings_ui.editor_seq += 1;
        let seq = self.settings_ui.editor_seq;
        let template = text.to_string();
        if template.trim().is_empty() {
            self.settings_ui.editor_custom.insert(def.id.to_string(), (true, None));
            cx.notify();
            return;
        }
        let api = self.api.clone();
        let timer = cx.background_executor().timer(std::time::Duration::from_millis(300));
        cx.spawn(async move |this, cx| {
            timer.await;
            let go = this.update(cx, |v, _| v.settings_ui.editor_seq == seq).unwrap_or(false);
            if !go {
                return;
            }
            let t = template.clone();
            let read = this.update(cx, |v, _| {
                v.rt.spawn(async move { api.dispatch(Request::ValidateEditorTemplate { template: t }).await })
            });
            let Ok(read) = read else { return };
            let answer = read.await;
            this.update(cx, |v, cx| {
                if v.settings_ui.editor_seq != seq {
                    return;
                }
                match answer {
                    Ok(Ok(_)) => {
                        v.settings_ui.editor_custom.insert(def.id.to_string(), (true, None));
                        crate::settings::frame::set_bound(
                            v,
                            &def.binding,
                            json!({ "kind": "custom", "template": template }),
                            cx,
                        );
                        v.refresh_openers(cx);
                    }
                    Ok(Err(e)) => {
                        v.settings_ui.editor_custom.insert(def.id.to_string(), (true, Some(e.message)));
                    }
                    Err(e) => {
                        v.settings_ui.editor_custom.insert(def.id.to_string(), (true, Some(e.to_string())));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn set_host_kind(&mut self, host: &str, kind: &str, cx: &mut Context<Self>) {
        let (host, kind) = (host.to_string(), kind.to_string());
        self.update_profile(
            move |p| {
                let o = object_at(&mut p["hostOverrides"]);
                if kind.is_empty() {
                    o.remove(&host);
                } else {
                    o.insert(host, Value::String(kind));
                }
            },
            cx,
        );
    }

    /// How wide the page's content is: for what lays itself out by columns.
    pub(super) fn settings_body_width(&self) -> f32 {
        let vw = self.window_width;
        let dialog = crate::settings::frame::SETTINGS_W.min(vw - 48.);
        let lane = if crate::ui::scrollbar::shows(&self.settings_ui.scroll, Axis::Vertical) {
            crate::ui::scrollbar::LANE
        } else {
            0.
        };
        dialog - if vw <= 760. { 180. } else { 220. } - 56. - lane
    }

    /// What depends on the settings, compared with what's applied: nothing runs for an unrelated setting.
    pub(super) fn sync_effects(&mut self, cx: &mut Context<Self>) {
        self.apply_reading_settings(cx);
        self.column_order = crate::model::ColumnOrder::read(&self.settings["columnOrder"]);
        let s = &self.settings;
        let ui = crate::settings::fonts::ui_family(s["uiFontFamily"].as_str().unwrap_or_default(), &self.base_font);
        if ui != self.font {
            self.font = ui.clone();
            crate::ui::set_font(ui, cx);
            cx.refresh_windows();
        }
        let density = self.prefs["density"].as_str().unwrap_or("standard").to_string();
        if crate::metrics::set_density(&density) {
            self.layout_changed(cx);
            cx.refresh_windows();
        }
        let s = &self.settings;
        if crate::metrics::set_date_options(
            s["dateFormat"].as_str().unwrap_or("ymd12h"),
            s["relativeDates"] == true,
            s["dateColumnTime"] == "author",
        ) {
            self.dates_changed(cx);
        }
        self.sync_relative_clock(cx);
        let s = &self.settings;
        crate::ui::wheel::set_smooth(s["smoothScrolling"] == true);
        let size = s["editorFontSize"].as_f64().unwrap_or(13.).round().clamp(8., 32.) as f32;
        let set = s["editorLineHeight"].as_f64().unwrap_or(0.);
        let set = if set <= 0. { 0. } else { set.round().clamp(8., 64.) as f32 };
        let line = if set > 0. { set.max(size) } else { super::auto_line_height(size) };
        let tabs = s["editorTabSize"].as_f64().unwrap_or(4.).round().clamp(1., 16.) as f32;
        let style = crate::metrics::EditorStyle {
            family: s["editorFontFamily"].as_str().unwrap_or_default().to_string(),
            ligatures: s["editorFontLigatures"] == true,
            whitespace: s["editorWhitespace"].as_str().unwrap_or("none").to_string(),
            minimap: s["editorMinimap"] != false,
            sticky: s["editorStickyScroll"] != false,
        };
        let tab_changed = crate::metrics::tab_size_f() != tabs;
        let changed = crate::metrics::editor_font_size() != size
            || crate::metrics::line_h() != line
            || tab_changed
            || crate::metrics::editor_style() != style;
        if changed {
            crate::metrics::set_editor_font_size(size);
            crate::metrics::set_line_h(line);
            crate::metrics::set_tab_size_f(tabs);
            crate::metrics::set_editor_style(style);
            self.editor_font_dirty = true;
            if tab_changed {
                self.recolour_open_files(cx);
            }
            self.layout_changed(cx);
            cx.refresh_windows();
        }
        self.sync_fetch_schedule(cx);
    }

    /// Ctrl+=, Ctrl+- and Ctrl+0: over an open file its text size, else the app's zoom.
    pub(crate) fn zoom_key(&mut self, dir: i32, cx: &mut Context<Self>) {
        let over_file =
            self.tabs.get(self.active).is_some_and(|t| t.diff.is_some() && t.keys == crate::app::KeyArea::Diff);
        if over_file && self.shown_md().is_some() {
            return self.reading_zoom(dir, cx);
        }
        if over_file && self.pdf_zoom(dir, cx) {
            return;
        }
        // Only text sizes: an image, a hex dump, a video or a font keep the app's zoom (`[data-font-zoom]`).
        if over_file && self.tabs.get(self.active).and_then(|t| t.diff.as_ref()).is_some_and(|d| d.shows_code_text()) {
            return self.code_zoom(dir, cx);
        }
        self.set_zoom(crate::zoom::next_zoom(crate::zoom::percent(), dir), cx);
    }

    /// Ctrl+wheel and Ctrl+= / - / 0 over a file's or a diff's text, or a table: the code size, 1 px a step in 8-32, 0 back
    /// to 13 (`nextEditorFont`), said in a toast.
    pub(crate) fn code_zoom(&mut self, dir: i32, cx: &mut Context<Self>) {
        let now = self.settings["editorFontSize"].as_f64().unwrap_or(13.);
        let next = if dir == 0 { 13. } else { (now.clamp(8., 32.) + dir as f64).clamp(8., 32.) };
        if next != now {
            self.set_settings(move |s| s["editorFontSize"] = json!(next as u32), cx);
        }
        crate::ui::toast::show(format!("Code text {} px", next as u32), cx);
    }

    /// Ctrl+wheel over the open file's code: a step of its size once the wheel's gone far enough.
    pub(crate) fn code_wheel(&mut self, dy: f32, lines: bool, cx: &mut Context<Self>) {
        let Some(d) = self.tabs.get_mut(self.active).and_then(|t| t.diff.as_mut()) else { return };
        let step = code_wheel_step(&mut d.zoom_travel, dy, lines);
        if step != 0 {
            self.code_zoom(step, cx);
        }
    }
}

/// A Ctrl+wheel's travel to a step of the code size: 1 (bigger), -1 or 0 (not yet). A notch is one; a touchpad's pixels add
/// up to 50 (`WHEEL_STEP_PX`).
pub(crate) fn code_wheel_step(travel: &mut f32, dy: f32, lines: bool) -> i32 {
    *travel += if lines { dy.signum() * 50. } else { dy };
    if travel.abs() < 50. {
        return 0;
    }
    let step = if *travel > 0. { 1 } else { -1 };
    *travel = 0.;
    step
}

impl GitVolt {
    pub(crate) fn set_zoom(&mut self, percent: u32, cx: &mut Context<Self>) {
        self.prefs["zoom"] = json!(percent);
        self.save_layout();
        // Not from inside the window's own update, which `zoom::apply` updates.
        cx.spawn(async move |this, cx| {
            cx.update(|cx| crate::zoom::apply(percent, cx));
            this.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
    }

    /// The advance a line wraps by, of the font that's set: measured with a window to hand.
    pub(crate) fn measure_editor_font(&mut self, window: &Window) {
        if !self.editor_font_dirty {
            return;
        }
        self.editor_font_dirty = false;
        let ts = window.text_system();
        let id = ts.resolve_font(&crate::diff::view::mono());
        crate::metrics::set_advance(ts.layout_width(id, px(crate::metrics::editor_font_size()), 'm').as_f32());
    }

    /// What's laid out by these sizes is laid out again.
    fn layout_changed(&mut self, cx: &mut Context<Self>) {
        for tab in &mut self.tabs {
            if let Some(d) = tab.diff.as_mut() {
                d.invalidate_layout();
            }
        }
        cx.notify();
    }

    /// The shown commit's own dates are read with it.
    fn dates_changed(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        if tab.diff.is_none()
            && tab.commit.is_some()
            && let Some(ix) = tab.selected
        {
            self.select(ix, cx);
        }
        cx.notify();
    }

    /// Relative dates are drawn again when the text of one on screen changes, and nothing runs while they're off. A
    /// hidden window draws nothing, so the clock sleeps until it's shown and draws again.
    fn sync_relative_clock(&mut self, cx: &mut Context<Self>) {
        use futures::StreamExt;
        use futures::future::{Either, select};
        let on = crate::metrics::relative_dates();
        if on == self.relative_clock.is_some() {
            return;
        }
        let (wake, mut woken) = futures::channel::mpsc::unbounded();
        crate::format::clock_wake(on.then_some(wake));
        self.relative_clock = on.then(|| {
            cx.spawn(async move |this, cx| {
                loop {
                    let (due, wait) = crate::format::clock_plan(crate::format::now());
                    let timer = cx.background_executor().timer(std::time::Duration::from_secs_f64(wait));
                    match select(timer, woken.next()).await {
                        Either::Left(_) if crate::format::now() >= due => {
                            let tick = |_: &mut Self, cx: &mut Context<Self>| {
                                crate::format::clock_ticked();
                                cx.notify();
                            };
                            if this.update(cx, tick).is_err() {
                                return;
                            }
                        }
                        Either::Right((None, _)) => return,
                        _ => {}
                    }
                }
            })
        });
    }
}

#[cfg(test)]
mod tests {
    use super::code_wheel_step;
    use std::prelude::v1::test;

    #[test]
    fn a_notch_is_a_step_and_a_touchpads_travel_adds_up_to_one() {
        let mut travel = 0.;
        assert_eq!(code_wheel_step(&mut travel, 1., true), 1);
        assert_eq!(code_wheel_step(&mut travel, -3., true), -1);
        assert_eq!(code_wheel_step(&mut travel, 30., false), 0);
        assert_eq!(code_wheel_step(&mut travel, 30., false), 1);
        assert_eq!(code_wheel_step(&mut travel, -49., false), 0, "it starts over after a step");
    }
}
