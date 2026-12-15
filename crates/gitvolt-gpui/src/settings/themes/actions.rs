//! The theme editor's handlers on `GitVolt`: make a theme editable, set colours and lanes, rename, delete, paste, export, and the floating editor.

use super::share::{new_custom_id, theme_from_json, unique_name};
use super::{customs, in_window};
use crate::app::GitVolt;
use crate::settings::array_at;
use crate::theme::{self, ThemeDef};
use crate::ui::toast;
use gpui::prelude::*;
use gpui::*;
use serde_json::{Value, json};

impl GitVolt {
    /// The theme Settings › Theme edits (the one shown, or its mode tab's while following), and its custom theme when it is one.
    pub(super) fn edited_theme(&self) -> (ThemeDef, Option<Value>) {
        let id = theme::shown_theme_id(&self.settings, theme::page_dark());
        let def = theme::theme_def(id, &self.settings["customThemes"]);
        let custom = customs(self).into_iter().find(|c| c["id"] == def.id.as_str());
        (def, custom)
    }

    /// The shown theme's id when it's a custom theme; else a new custom copy of it, selected (web: `ensureEditable`).
    fn ensure_editable(&mut self, cx: &mut Context<Self>) -> String {
        let (def, custom) = self.edited_theme();
        if custom.is_some() {
            return def.id;
        }
        let list = customs(self);
        let taken: Vec<String> = list.iter().filter_map(|t| t["name"].as_str().map(str::to_string)).collect();
        let id = new_custom_id();
        let base = if theme::is_theme_id(&def.id) { def.id.as_str() } else { theme::DEFAULT_THEME_ID };
        let ct = json!({ "id": id, "name": unique_name(&format!("{} (Custom)", def.label), &taken), "base": base, "colors": {}, "graph": [] });
        let id2 = id.clone();
        self.set_settings(
            move |s| {
                array_at(&mut s["customThemes"]).push(ct);
                theme::pick_page_theme(s, json!(id2));
            },
            cx,
        );
        id
    }

    fn update_custom(&mut self, id: &str, change: impl FnOnce(&mut Value), cx: &mut Context<Self>) {
        let id = id.to_string();
        self.set_settings(
            move |s| {
                if let Some(t) =
                    s["customThemes"].as_array_mut().and_then(|l| l.iter_mut().find(|t| t["id"] == id.as_str()))
                {
                    change(t);
                }
            },
            cx,
        );
    }

    pub(super) fn set_theme_colour(&mut self, token: &str, value: &str, cx: &mut Context<Self>) {
        let id = self.ensure_editable(cx);
        let (token, value) = (token.to_string(), value.to_string());
        self.update_custom(
            &id,
            move |t| {
                if !t["colors"].is_object() {
                    t["colors"] = json!({});
                }
                t["colors"][token] = json!(value);
            },
            cx,
        );
    }

    fn lanes_now(&self, id: &str) -> Vec<String> {
        theme::theme_def(id, &self.settings["customThemes"]).graph.iter().map(|c| c.css()).collect()
    }

    pub(super) fn set_lane_colour(&mut self, index: usize, hex: &str, cx: &mut Context<Self>) {
        let id = self.ensure_editable(cx);
        let mut graph = self.lanes_now(&id);
        if index >= graph.len() {
            return;
        }
        graph[index] = hex.to_lowercase();
        self.update_custom(&id, move |t| t["graph"] = json!(graph), cx);
    }

    pub(super) fn move_lane(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        let id = self.ensure_editable(cx);
        let mut graph = self.lanes_now(&id);
        if from == to || from >= graph.len() || to >= graph.len() {
            return;
        }
        let lane = graph.remove(from);
        graph.insert(to, lane);
        self.update_custom(&id, move |t| t["graph"] = json!(graph), cx);
    }

    /// The field shows the stored name after: an empty one snaps back, a taken one has its " (2)" (`NameField`).
    pub(super) fn rename_theme(&mut self, id: &str, name: &str, cx: &mut Context<Self>) {
        let next = name.trim().to_string();
        let list = customs(self);
        let Some(t) = list.iter().find(|c| c["id"] == id) else { return };
        if !next.is_empty() && t["name"] != next.as_str() {
            let taken: Vec<String> =
                list.iter().filter(|c| c["id"] != id).filter_map(|c| c["name"].as_str().map(str::to_string)).collect();
            let named = unique_name(&next, &taken);
            self.update_custom(id, move |c| c["name"] = json!(named), cx);
        }
        let stored = customs(self).iter().find(|c| c["id"] == id).and_then(|c| c["name"].as_str().map(str::to_string));
        if let (Some(stored), Some(f)) = (stored, self.settings_ui.fields.get_mut("theme-name")) {
            f.shown = stored.clone();
            f.input.clone().update(cx, |i, cx| i.set_text(&stored, cx));
        }
        cx.notify();
    }

    pub(super) fn delete_theme(&mut self, id: &str, cx: &mut Context<Self>) {
        let id = id.to_string();
        let Some(t) = customs(self).into_iter().find(|c| c["id"] == id.as_str()) else { return };
        let base = t["base"].as_str().filter(|b| theme::is_theme_id(b)).unwrap_or(theme::DEFAULT_THEME_ID).to_string();
        self.set_settings(
            move |s| {
                if let Some(l) = s["customThemes"].as_array_mut() {
                    l.retain(|c| c["id"] != id.as_str());
                }
                // Wherever it's chosen: the theme, or the light or the dark one.
                for slot in ["theme", "lightTheme", "darkTheme"] {
                    if s[slot] == id.as_str() {
                        s[slot] = json!(base);
                    }
                }
            },
            cx,
        );
    }

    /// Added and selected, or a toast and no change (web: `pasteTheme`).
    pub(super) fn paste_theme(&mut self, text: &str, cx: &mut Context<Self>) {
        let Some(theme) = theme_from_json(text, &customs(self), new_custom_id()) else {
            toast::show("The clipboard doesn't hold a GitVolt theme", cx);
            return;
        };
        let name = theme["name"].as_str().unwrap_or_default().to_string();
        let id = theme["id"].clone();
        self.set_settings(
            move |s| {
                array_at(&mut s["customThemes"]).push(theme);
                theme::pick_page_theme(s, id);
            },
            cx,
        );
        toast::show(format!("Added {name}"), cx);
    }

    /// Ctrl+V on a Settings page that takes one (`useSettingsPaste`).
    pub(crate) fn settings_paste(&mut self, cx: &mut Context<Self>) {
        // No text on the clipboard reads as none, and the page says it doesn't hold what it takes.
        let text = cx.read_from_clipboard().and_then(|c| c.text()).unwrap_or_default();
        match self.settings_ui.page.as_str() {
            "theme" => self.paste_theme(&text, cx),
            "branch-presets" => self.paste_preset(&text, cx),
            "file-colours" => self.paste_file_colours(&text, cx),
            _ => {}
        }
    }

    pub(super) fn save_export(&mut self, name: String, contents: String, cx: &mut Context<Self>) {
        let api = self.api.clone();
        let done = self.rt.spawn(async move {
            api.dispatch(gitvolt_core::api::Request::SaveExport { suggested_name: name, contents }).await
        });
        cx.spawn(async move |this, cx| {
            let answer = done.await;
            this.update(cx, |_, cx| match answer {
                Ok(Ok(v)) => {
                    if let Some(path) = v.as_str() {
                        let file = path.rsplit(['/', '\\']).next().unwrap_or(path).to_string();
                        toast::show_with(
                            format!("Saved {file}"),
                            toast::Options { detail: Some(path.to_string().into()), ..Default::default() },
                            cx,
                        );
                    }
                }
                Ok(Err(e)) => toast::show_error(e.message, cx),
                Err(e) => toast::show_error(e.to_string(), cx),
            })
            .ok();
        })
        .detach();
    }

    /// A lane dragged over another takes its place on release.
    pub(crate) fn on_lane_drag(&mut self, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some((from, moved, start)) = self.settings_ui.lane_drag else { return };
        if e.pressed_button != Some(MouseButton::Left) {
            self.settings_ui.lane_drag = None;
            return;
        }
        let far = moved || (e.position.x - start.x).abs() > px(4.);
        if !far {
            return;
        }
        self.settings_ui.lane_drag = Some((from, true, start));
        let ui = crate::ui::Ui::get(cx);
        let x = e.position.x;
        if let Some(to) = (0..10)
            .find(|i| i != &from && ui.anchor(&format!("lane:{i}")).is_some_and(|b| x >= b.left() && x < b.right()))
        {
            self.move_lane(from, to, cx);
            self.settings_ui.lane_drag = Some((to, true, start));
        }
    }

    pub(crate) fn end_lane_drag(&mut self, _: &mut Context<Self>) {
        self.settings_ui.lane_drag = None;
    }
}

impl GitVolt {
    pub(super) fn open_floating_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_ui.floating = true;
        let filter = match self.settings_ui.float_filter.clone() {
            Some(filter) => filter,
            None => {
                let filter =
                    cx.new(|cx| crate::ui::input::TextInput::new(cx).placeholder("Find a colour").claim_escape());
                // Once, with the field: a second subscription would close the editor on the Esc that clears the text.
                cx.subscribe(&filter, |this, input, e: &crate::ui::input::InputEvent, cx| match e {
                    crate::ui::input::InputEvent::Changed => cx.notify(),
                    crate::ui::input::InputEvent::Escape => {
                        if input.read(cx).text().is_empty() {
                            this.floating_done(cx);
                        } else {
                            input.update(cx, |i, cx| i.set_text("", cx));
                            cx.notify();
                        }
                    }
                    _ => {}
                })
                .detach();
                self.settings_ui.float_filter = Some(filter.clone());
                filter
            }
        };
        let f = filter.read(cx).focus.clone();
        window.focus(&f, cx);
        cx.notify();
    }

    /// Back to Settings, the keyboard on Edit mode, what opened it.
    pub(super) fn floating_done(&mut self, cx: &mut Context<Self>) {
        self.settings_ui.floating = false;
        self.settings_ui.page = "theme".into();
        self.settings_ui.focus.get_or_insert_with(|| cx.focus_handle());
        self.focus_next_frame = Some(self.settings_stop(super::view::EDIT_MODE, cx));
        cx.notify();
    }

    pub(crate) fn on_float_drag(&mut self, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        let viewport = size(px(self.window_width), px(self.window_height));
        let Some((from, at)) = self.settings_ui.float_drag else { return };
        if e.pressed_button != Some(MouseButton::Left) {
            self.settings_ui.float_drag = None;
            return;
        }
        let (dx, dy) = ((e.position.x - from.x).as_f32(), (e.position.y - from.y).as_f32());
        self.settings_ui.float_at = in_window(at.0 + dx, at.1 + dy, viewport);
        cx.notify();
    }
}
