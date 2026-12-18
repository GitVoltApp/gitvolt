//! Settings › Branch presets (`presets/settings/`): the list on the left, the selected preset's editor on the right, and
//! `edit.ts`'s edits over the settings and the open repository's settings.

use super::{ALL_ID, CUSTOM_ID, PresetEntry, current_preset, preset_colour, preset_list};
use crate::app::{GitVolt, icon};
use crate::settings::array_at;
use crate::settings::frame::input_box;
use crate::settings::pages::Def;
use crate::settings::themes::{parse_share, to_share, unique_name};
use crate::theme;
use crate::ui::controls::{self, OnSelect};
use crate::ui::{arm, toast};
use gpui::prelude::*;
use gpui::*;
use serde_json::{Value, json};
use std::rc::Rc;

type OnAction = Rc<dyn Fn(&mut GitVolt, &str, &mut Context<GitVolt>)>;
type SetRule = Rc<dyn Fn(&mut GitVolt, Value, &mut Context<GitVolt>)>;

const GROUP_COLORS: [&str; 9] = ["blue", "purple", "cyan", "orange", "yellow", "pink", "green", "gray", "red"];
const MATCHERS: [(&str, &str); 8] = [
    ("trunk", "is the trunk"),
    ("checkedOut", "is checked out"),
    ("commitsBy", "has commits by"),
    ("nameMatches", "name matches"),
    ("remote", "is remote"),
    ("local", "is local"),
    ("olderThan", "last commit older than"),
    ("mergedIntoTrunk", "is merged into the trunk"),
];

#[derive(Default)]
pub(crate) struct PageState {
    selected: Option<String>,
    preview: Option<(String, Value)>,
    asked: String,
    /// A row or rule being dragged: its group (or `rule`) and where it is now.
    pub(crate) drag: Option<(&'static str, usize)>,
    /// Where it started, and a rule's preset.
    pub(crate) drag_from: (usize, String),
    /// The drag has moved something at some point, if back where it started: its release's click doesn't select.
    pub(crate) travelled: bool,
    /// A drag moved something: the release's click doesn't also select it.
    pub(crate) swallow_click: bool,
    /// A new preset's Name takes the keyboard when it's drawn (`focusName`).
    focus_name: Option<String>,
}

pub(crate) fn defs() -> Vec<Def> {
    vec![Def {
        id: "branchPresets",
        label: "Branch presets",
        page: "branch-presets",
        group: "Presets",
        keywords: "hide collapse fold branches preset view filter cycle mine custom rules picked ghost lines stub hidden fork",
        description: "Named views of the graph: their rules, colours and which ones the button steps through.".into(),
        control: crate::settings::pages::Ctl::OpenPage,
        binding: crate::settings::pages::Binding::None,
    }]
}

fn new_id() -> String {
    crate::settings::themes::new_custom_id().replace("custom-", "preset-")
        + &format!("{:x}", crate::format::now() as u64)
}

/// `homeOf`.
fn home_of(settings: &Value, repo: &Value, id: &str) -> Option<&'static str> {
    if id == ALL_ID || super::is_builtin(id) {
        return Some("builtin");
    }
    if settings["branchPresets"].as_array().is_some_and(|l| l.iter().any(|p| p["id"] == id)) {
        return Some("all");
    }
    if repo["branchPresets"].as_array().is_some_and(|l| l.iter().any(|p| p["id"] == id)) {
        return Some("repo");
    }
    (repo["customPreset"]["id"] == id).then_some("custom")
}

/// A pasted rule's matcher, only what makes it (web: `matcher`).
fn parse_matcher(v: &Value) -> Option<Value> {
    let kind = v.as_object()?.get("kind")?.as_str()?;
    match kind {
        "trunk" | "checkedOut" | "remote" | "local" | "mergedIntoTrunk" => Some(json!({ "kind": kind })),
        "commitsBy" => {
            let a = v["author"].as_object()?;
            let author = match a.get("kind")?.as_str()? {
                "me" => json!({ "kind": "me" }),
                "person" => {
                    let who = a.get("who")?.as_str().filter(|w| !w.trim().is_empty())?;
                    json!({ "kind": "person", "who": who })
                }
                _ => return None,
            };
            Some(json!({ "kind": kind, "author": author }))
        }
        "nameMatches" => Some(json!({ "kind": kind, "patterns": v["patterns"].as_str()? })),
        "olderThan" => {
            let days = v["days"].as_f64().filter(|d| d.fract() == 0. && *d >= 0.)?;
            Some(json!({ "kind": kind, "days": days as u64 }))
        }
        _ => None,
    }
}

/// `parsePresetJson`: a pasted preset, checked field by field (it's untrusted text).
fn parse_preset(text: &str) -> Option<Value> {
    let (b, _) = parse_share(text, "branch-preset", 1)?;
    let name = b.get("name")?.as_str()?.trim().to_string();
    let color = b.get("color")?.as_str()?;
    if name.is_empty() || !GROUP_COLORS.contains(&color) {
        return None;
    }
    let is_action = |v: &Value| matches!(v.as_str(), Some("show" | "hide" | "collapse"));
    let otherwise = b.get("otherwise")?;
    if !is_action(otherwise) {
        return None;
    }
    // Absent is off; anything but a boolean isn't a preset.
    let flag = |key: &str| match b.get(key) {
        None => Some(false),
        Some(v) => v.as_bool(),
    };
    let (fold, lines, picks) = (flag("foldMerged")?, flag("ghostLines")?, flag("ghostPicks")?);
    let mut rules = Vec::new();
    for r in b.get("rules")?.as_array()? {
        let action = r.as_object()?.get("action").filter(|a| is_action(a))?;
        rules.push(json!({ "action": action, "matcher": parse_matcher(&r["matcher"])? }));
    }
    Some(
        json!({ "name": name, "color": color, "rules": rules, "otherwise": otherwise, "foldMerged": fold, "ghostLines": lines, "ghostPicks": picks }),
    )
}

/// `presetToJson`.
fn preset_to_json(p: &Value) -> String {
    to_share(
        "branch-preset",
        1,
        &[
            ("name", p["name"].clone()),
            ("color", p["color"].clone()),
            ("rules", p["rules"].clone()),
            ("otherwise", p["otherwise"].clone()),
            ("foldMerged", p["foldMerged"].clone()),
            ("ghostLines", p["ghostLines"].clone()),
            ("ghostPicks", p["ghostPicks"].clone()),
        ],
    )
}

impl GitVolt {
    fn repo_doc(&self) -> Value {
        match self.tabs.get(self.active).filter(|t| !t.is_open_tab()) {
            Some(t) => {
                let r = &self.profile["repos"][&t.settings_key()];
                if r.is_object() { r.clone() } else { json!({}) }
            }
            None => Value::Null,
        }
    }

    /// `save`: what an edit changed, then the graphs whose view it changed (a colour or a name changes none: `editingViews`).
    fn presets_apply(&mut self, settings: Value, repo: Value, cx: &mut Context<Self>) {
        let views = |v: &Self| -> Vec<(u32, Option<Value>)> {
            v.tabs.iter().filter(|t| !t.is_open_tab()).map(|t| (t.id, v.graph_view_spec(t.id))).collect()
        };
        let before = views(self);
        self.presets_store(settings, repo, cx);
        for (id, now) in views(self) {
            if before.iter().find(|(b, _)| *b == id).is_none_or(|(_, was)| *was != now) {
                self.reload(id, cx);
            }
        }
    }

    fn presets_store(&mut self, settings: Value, repo: Value, cx: &mut Context<Self>) {
        if settings != self.settings {
            self.set_settings(move |s| *s = settings, cx);
        }
        if let Some(path) = self.tabs.get(self.active).filter(|t| !t.is_open_tab()).map(|t| t.settings_key())
            && repo.is_object()
            && repo != self.repo_doc()
        {
            self.update_repo(&path, move |r| *r = repo, cx);
        }
    }

    fn preset_names(&self) -> Vec<String> {
        preset_list(&self.settings, &self.repo_doc()).iter().map(|e| e.name().to_string()).collect()
    }

    /// Where it lives; renaming or moving Custom makes it a regular preset (web: `updatePreset`).
    fn preset_edit(&mut self, id: &str, change: impl FnOnce(&mut Value), cx: &mut Context<Self>) {
        let (mut settings, mut repo) = (self.settings.clone(), self.repo_doc());
        match home_of(&settings, &repo, id) {
            Some("all") => {
                if let Some(p) =
                    settings["branchPresets"].as_array_mut().and_then(|l| l.iter_mut().find(|p| p["id"] == id))
                {
                    change(p);
                }
            }
            Some("repo") => {
                let Some(list) = repo["branchPresets"].as_array_mut() else { return };
                let Some(at) = list.iter().position(|p| p["id"] == id) else { return };
                change(&mut list[at]);
                if list[at]["scope"] == "all" {
                    let p = list.remove(at);
                    push_all(&mut settings, p);
                }
            }
            Some("custom") => {
                let before = repo["customPreset"].clone();
                let mut after = before.clone();
                change(&mut after);
                if after["name"] == before["name"] && after["scope"] == before["scope"] {
                    repo["customPreset"] = after;
                } else {
                    let fresh = new_id();
                    after["id"] = json!(fresh);
                    let picks = repo["branchPicks"].as_object_mut().and_then(|m| m.remove(CUSTOM_ID));
                    if let Some(picks) = picks {
                        repo["branchPicks"][&fresh] = picks;
                    }
                    if repo["branchPreset"] == CUSTOM_ID {
                        repo["branchPreset"] = json!(fresh);
                    }
                    repo.as_object_mut().map(|m| m.remove("customPreset"));
                    if after["scope"] == "all" {
                        push_all(&mut settings, after);
                    } else {
                        after["scope"] = json!("repo");
                        push_to(&mut repo, after);
                    }
                    self.settings_ui.presets.selected = Some(fresh);
                }
            }
            _ => return,
        }
        self.presets_apply(settings, repo, cx);
    }

    fn preset_set_cycle(&mut self, entry: &PresetEntry, on: bool, cx: &mut Context<Self>) {
        let id = entry.id().to_string();
        let (mut settings, mut repo) = (self.settings.clone(), self.repo_doc());
        match home_of(&settings, &repo, &id) {
            Some("builtin") => {
                let mut slots: Vec<Value> = preset_list(&settings, &Value::Null)
                    .iter()
                    .filter(|e| e.group == "builtin")
                    .map(|e| json!({ "id": e.id(), "inCycle": e.in_cycle }))
                    .collect();
                if let Some(s) = slots.iter_mut().find(|s| s["id"] == id.as_str()) {
                    s["inCycle"] = json!(on);
                }
                settings["builtinPresets"] = json!(slots);
                self.presets_apply(settings, repo, cx);
            }
            Some("custom") => {
                repo["customPreset"]["inCycle"] = json!(on);
                self.presets_apply(settings, repo, cx);
            }
            _ => self.preset_edit(&id, |p| p["inCycle"] = json!(on), cx),
        }
    }

    /// For all repositories, in the cycle, showing everything until it gets rules (web: `newPreset`).
    fn preset_new(&mut self, cx: &mut Context<Self>) {
        let mut settings = self.settings.clone();
        let used: Vec<String> = settings["branchPresets"]
            .as_array()
            .map_or(Vec::new(), |l| l.iter().filter_map(|p| p["color"].as_str().map(str::to_string)).collect());
        let color = GROUP_COLORS.iter().find(|c| **c != "gray" && !used.iter().any(|u| u == *c)).unwrap_or(&"blue");
        let id = new_id();
        push_all(
            &mut settings,
            json!({ "id": id, "name": unique_name("New preset", &self.preset_names()), "color": color, "scope": "all", "rules": [], "otherwise": "show", "foldMerged": false, "ghostLines": true, "ghostPicks": false, "inCycle": true }),
        );
        self.settings_ui.presets.selected = Some(id.clone());
        self.settings_ui.presets.focus_name = Some(id);
        let repo = self.repo_doc();
        self.presets_apply(settings, repo, cx);
    }

    fn preset_duplicate(&mut self, entry: &PresetEntry, cx: &mut Context<Self>) {
        let (mut settings, mut repo) = (self.settings.clone(), self.repo_doc());
        let id = new_id();
        let mut copy = entry.preset.clone();
        copy["id"] = json!(id);
        copy["name"] = json!(unique_name(entry.name(), &self.preset_names()));
        copy["inCycle"] = json!(true);
        if matches!(home_of(&settings, &repo, entry.id()), Some("repo" | "custom")) {
            copy["scope"] = json!("repo");
            push_to(&mut repo, copy);
        } else {
            copy["scope"] = json!("all");
            push_all(&mut settings, copy);
        }
        self.settings_ui.presets.selected = Some(id.clone());
        self.settings_ui.presets.focus_name = Some(id);
        self.presets_apply(settings, repo, cx);
    }

    /// With the open repository's picks for it; a repository on it falls back to All (web: `deletePreset`). The one above
    /// it is selected then.
    fn preset_delete(&mut self, id: &str, cx: &mut Context<Self>) {
        let (mut settings, mut repo) = (self.settings.clone(), self.repo_doc());
        let at = preset_list(&settings, &repo).iter().position(|e| e.id() == id).unwrap_or(0);
        let home = home_of(&settings, &repo, id);
        if home == Some("all")
            && let Some(l) = settings["branchPresets"].as_array_mut()
        {
            l.retain(|p| p["id"] != id);
        }
        if repo.is_object() {
            if let Some(m) = repo["branchPicks"].as_object_mut() {
                m.remove(id);
            }
            if home == Some("repo")
                && let Some(l) = repo["branchPresets"].as_array_mut()
            {
                l.retain(|p| p["id"] != id);
            }
            if home == Some("custom") {
                repo.as_object_mut().map(|m| m.remove("customPreset"));
            }
            if repo["branchPreset"] == id {
                repo.as_object_mut().map(|m| m.remove("branchPreset"));
            }
        }
        self.presets_apply(settings, repo, cx);
        let (settings, repo) = (self.settings.clone(), self.repo_doc());
        if home_of(&settings, &repo, id).is_none() {
            let left = preset_list(&settings, &repo);
            self.settings_ui.presets.selected =
                left.get(at.saturating_sub(1).min(left.len().saturating_sub(1))).map(|e| e.id().to_string());
        }
    }

    /// `importInto`.
    pub(crate) fn paste_preset(&mut self, text: &str, cx: &mut Context<Self>) {
        let Some(mut p) = parse_preset(text) else {
            toast::show("That isn't a GitVolt branch preset", cx);
            return;
        };
        // Taken: a built-in's name or one of the all-repositories list's, where it lands (`importPreset`).
        let taken: Vec<String> =
            preset_list(&self.settings, &Value::Null).iter().map(|e| e.name().to_string()).collect();
        let name = unique_name(p["name"].as_str().unwrap_or_default(), &taken);
        let id = new_id();
        p["name"] = json!(name);
        p["id"] = json!(id);
        p["scope"] = json!("all");
        p["inCycle"] = json!(true);
        let mut settings = self.settings.clone();
        push_all(&mut settings, p);
        self.settings_ui.presets.selected = Some(id);
        let repo = self.repo_doc();
        self.presets_apply(settings, repo, cx);
        toast::show(format!("Added {name}"), cx);
    }

    fn preset_move(&mut self, group: &'static str, from: usize, to: usize, cx: &mut Context<Self>) {
        let (mut settings, mut repo) = (self.settings.clone(), self.repo_doc());
        let swap = |l: &mut Vec<Value>| {
            if from < l.len() && to < l.len() {
                let x = l.remove(from);
                l.insert(to, x);
            }
        };
        match group {
            "builtin" => {
                let mut slots: Vec<Value> = preset_list(&settings, &Value::Null)
                    .iter()
                    .filter(|e| e.group == "builtin")
                    .map(|e| json!({ "id": e.id(), "inCycle": e.in_cycle }))
                    .collect();
                swap(&mut slots);
                settings["builtinPresets"] = json!(slots);
            }
            "all" => {
                if let Some(l) = settings["branchPresets"].as_array_mut() {
                    swap(l);
                }
            }
            _ => {
                if let Some(l) = repo["branchPresets"].as_array_mut() {
                    swap(l);
                }
            }
        }
        self.presets_apply(settings, repo, cx);
    }

    /// The live counts, asked 150 ms after the last edit, never polled; the last answer stays up meanwhile.
    fn ask_preset_preview(&mut self, entry: &PresetEntry, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active).filter(|t| !t.is_open_tab()) else { return };
        let repo_id = tab.id;
        // The tab's loaded window: deeper once Load older asked for more.
        let limit = self.graph_limit(repo_id);
        let rs = self.repo_doc();
        let p = &entry.preset;
        let picks = &rs["branchPicks"][entry.id()];
        let spec = json!({ "rules": p["rules"], "otherwise": p["otherwise"], "picks": if picks.is_object() { picks.clone() } else { json!({ "shown": [], "hidden": [] }) }, "foldMerged": p["foldMerged"], "ghostLines": p["ghostLines"], "ghostPicks": p["ghostPicks"], "trunkPatterns": rs.get("trunkPatterns").filter(|t| t.is_array()).cloned().unwrap_or(json!([])), "expanded": [], "placement": self.settings["collapsePlacement"] });
        let key = format!("{}|{}|{limit}|{}", entry.id(), spec, rs["pin"]);
        if self.settings_ui.presets.asked == key || cfg!(test) {
            return;
        }
        self.settings_ui.presets.asked = key.clone();
        let id = entry.id().to_string();
        let api = self.api.clone();
        let pin = rs.get("pin").filter(|p| p.is_object()).cloned();
        let timer = cx.background_executor().timer(std::time::Duration::from_millis(150));
        cx.spawn(async move |this, cx| {
            timer.await;
            let Ok(Some(rt)) = this.update(cx, |v, _| (v.settings_ui.presets.asked == key).then(|| v.rt.clone()))
            else {
                return;
            };
            let body = crate::write::call(
                "branchPresetPreview",
                json!({ "repo": crate::app::core_repo(repo_id), "limit": limit, "pin": pin, "view": spec }),
            );
            let read = rt.spawn(async move {
                match crate::write::request_of(body) {
                    Ok(req) => api.dispatch(req).await,
                    Err(e) => Err(e),
                }
            });
            let answer = read.await;
            this.update(cx, |v, cx| {
                // One asked before the last edit answers late: the newer one's count stays.
                if let Ok(Ok(p)) = answer
                    && v.settings_ui.presets.asked == key
                {
                    v.settings_ui.presets.preview = Some((id, p));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }
}

fn rule_grip_key(pid: &str, i: usize) -> String {
    format!("bp-rule-grip:{pid}:{i}")
}

impl GitVolt {
    /// Alt+↑/↓ on rule `from` of preset `pid`: one place up or down, the keyboard on its grip there.
    fn move_rule(&mut self, pid: &str, from: usize, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        let n = preset_list(&self.settings, &self.repo_doc())
            .iter()
            .find(|e| e.id() == pid)
            .and_then(|e| e.preset["rules"].as_array().map(Vec::len))
            .unwrap_or(0);
        let Some(to) = from.checked_add_signed(step).filter(|t| *t < n) else { return };
        self.preset_edit(
            pid,
            move |p| {
                if let Some(l) = p["rules"].as_array_mut() {
                    let r = l.remove(from);
                    l.insert(to, r);
                }
            },
            cx,
        );
        let f = self.settings_stop(&rule_grip_key(pid, to), cx);
        window.focus(&f, cx);
    }
}

fn push_all(settings: &mut Value, p: Value) {
    array_at(&mut settings["branchPresets"]).push(p);
}

fn push_to(repo: &mut Value, p: Value) {
    array_at(&mut repo["branchPresets"]).push(p);
}

fn link(id: impl Into<ElementId>, label: &'static str) -> Stateful<Div> {
    div().id(id).py(px(2.)).text_color(theme::link()).cursor_pointer().child(label)
}

fn hint(text: &str) -> Div {
    // It can narrow to its line and wrap there, as the web's span does in a wrapping row.
    div()
        .min_w_0()
        .text_size(px(12.))
        .font_weight(FontWeight::NORMAL)
        .text_color(theme::text_secondary())
        .child(text.to_string())
}

fn section_head(title: &str, note: Option<&str>) -> Div {
    div()
        .flex()
        .items_baseline()
        .gap(px(6.))
        .mb(px(6.))
        .text_size(px(13.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::text_selected())
        .child(title.to_string())
        .children(note.map(hint))
}

/// Show / Hide / Collapse.
fn action_choice(key: String, value: &str, read_only: bool, on: OnAction, cx: &mut Context<GitVolt>) -> Div {
    // Its buttons own their presses: a rule row doesn't drag from them.
    let mut seg = div()
        .flex()
        .flex_none()
        .rounded(px(4.))
        .border_1()
        .border_color(theme::section_border())
        .overflow_hidden()
        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default());
    for (a, text) in [("show", "Show"), ("hide", "Hide"), ("collapse", "Collapse")] {
        let on_now = value == a;
        let handler = on.clone();
        seg = seg.child(crate::ui::anchor(
            format!("{key}:{a}"),
            div()
                .id(ElementId::Name(format!("{key}-{a}").into()))
                .px(px(8.))
                .py(px(3.))
                .when(on_now, |d| {
                    d.bg(theme::selected_row()).text_color(match a {
                        "show" => theme::green(),
                        "hide" => theme::red(),
                        _ => theme::blue(),
                    })
                })
                .when(!on_now, |d| d.text_color(theme::text_secondary()))
                .when(!read_only, |d| d.cursor_pointer().hover(|d| d.bg(theme::hover_row())))
                .on_click(cx.listener(move |v, _, _, cx| {
                    if !read_only {
                        handler(v, a, cx);
                    }
                }))
                .child(text),
        ));
    }
    seg
}

/// A control in a rule row: its press is its own, never the row's drag (`useSortable`'s `OWN_PRESS`).
fn own_press(control: impl IntoElement) -> Div {
    div().flex().flex_none().on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default()).child(control)
}

fn count_text(n: Option<u64>) -> String {
    n.map_or(String::new(), |n| format!("{n} branch{}", if n == 1 { "" } else { "es" }))
}

#[allow(clippy::too_many_arguments)]
fn rule_row(
    this: &mut GitVolt,
    pid: &str,
    i: usize,
    rule: &Value,
    count: Option<u64>,
    read_only: bool,
    window: &Window,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    let n = i + 1;
    let set_rule = |pid: String, i: usize| -> SetRule {
        Rc::new(move |v, next, cx| {
            let pid = pid.clone();
            v.preset_edit(&pid, move |p| p["rules"][i] = next, cx);
        })
    };
    let set = set_rule(pid.to_string(), i);
    let kind = rule["matcher"]["kind"].as_str().unwrap_or_default().to_string();
    let (s1, r1) = (set.clone(), rule.clone());
    let action = action_choice(
        format!("rule:{n}"),
        rule["action"].as_str().unwrap_or_default(),
        read_only,
        Rc::new(move |v, a, cx| {
            let mut next = r1.clone();
            next["action"] = json!(a);
            s1(v, next, cx);
        }),
        cx,
    );
    let label = MATCHERS.iter().find(|m| m.0 == kind).map_or(kind.clone(), |m| m.1.to_string());
    let mut what = div().flex().flex_1().min_w_0().flex_wrap().items_center().gap(px(6.));
    if read_only {
        what = what.child(label);
    } else {
        let options: Vec<(String, SharedString, Option<SharedString>)> =
            MATCHERS.iter().map(|m| (m.0.to_string(), m.1.into(), None)).collect();
        let (weak, s2, r2) = (cx.weak_entity(), set.clone(), rule.clone());
        let on_change: OnSelect<String> = Rc::new(move |k, _, cx| {
            let mut next = r2.clone();
            next["matcher"] = match k.as_str() {
                x if r2["matcher"]["kind"] == x => r2["matcher"].clone(),
                "commitsBy" => json!({ "kind": k, "author": { "kind": "me" } }),
                "nameMatches" => json!({ "kind": k, "patterns": "" }),
                "olderThan" => json!({ "kind": k, "days": 90 }),
                _ => json!({ "kind": k }),
            };
            let s2 = s2.clone();
            weak.update(cx, |v, cx| s2(v, next, cx)).ok();
        });
        what = what.child(own_press(controls::select_fit(
            format!("rule-kind:{n}"),
            kind.clone(),
            Rc::new(options),
            None,
            on_change,
            cx,
        )));
    }
    match kind.as_str() {
        "checkedOut" => what = what.child(hint("in any worktree; always shown, even when a rule hides it")),
        "nameMatches" => {
            let patterns = rule["matcher"]["patterns"].as_str().unwrap_or_default().to_string();
            if read_only {
                what = what.child(div().font_family("monospace").child(patterns));
            } else {
                let (s3, r3) = (set.clone(), rule.clone());
                let input = this.settings_field_reverting(
                    &format!("rule-pat:{pid}:{i}"),
                    &patterns,
                    "dependabot/*, renovate/*",
                    Rc::new(move |v, text, cx| {
                        let t = text.trim().to_string();
                        if r3["matcher"]["patterns"] != t.as_str() {
                            let mut next = r3.clone();
                            next["matcher"]["patterns"] = json!(t);
                            s3(v, next, cx);
                        }
                    }),
                    None,
                    window,
                    cx,
                );
                what = what.child(
                    input_box(ElementId::Name(format!("rule-pat-{n}").into()), input, false, window, cx).h(px(24.)),
                );
            }
        }
        "olderThan" => {
            let days = rule["matcher"]["days"].as_u64().unwrap_or(90).to_string();
            if read_only {
                what = what.child(days);
            } else {
                let (s3, r3) = (set.clone(), rule.clone());
                let input = this.settings_field_reverting(
                    &format!("rule-days:{pid}:{i}"),
                    &days,
                    "",
                    Rc::new(move |v, text, cx| {
                        if let Ok(d) = text.trim().parse::<f64>().map(|d| d.round())
                            && d.is_finite()
                            && d >= 0.
                            && r3["matcher"]["days"].as_f64() != Some(d)
                        {
                            let mut next = r3.clone();
                            next["matcher"]["days"] = json!(d as u64);
                            s3(v, next, cx);
                        }
                    }),
                    None,
                    window,
                    cx,
                );
                what = what.child(div().flex().flex_none().w(px(60.)).child(
                    input_box(ElementId::Name(format!("rule-days-{n}").into()), input, false, window, cx).h(px(24.)),
                ));
            }
            what = what.child("days").child(hint("in the loaded commits"));
        }
        "commitsBy" => {
            let who = rule["matcher"]["author"]["who"].as_str().unwrap_or_default().to_string();
            let person = rule["matcher"]["author"]["kind"] == "person";
            if read_only {
                what = what.child(if person { who } else { "me".to_string() });
            } else {
                let (weak, s3, r3, w3) = (cx.weak_entity(), set.clone(), rule.clone(), who.clone());
                let on_change: OnSelect<String> = Rc::new(move |k, _, cx| {
                    let mut next = r3.clone();
                    next["matcher"]["author"] =
                        if k == "me" { json!({ "kind": "me" }) } else { json!({ "kind": "person", "who": w3 }) };
                    let s3 = s3.clone();
                    weak.update(cx, |v, cx| s3(v, next, cx)).ok();
                });
                let options: Vec<(String, SharedString, Option<SharedString>)> =
                    vec![("me".to_string(), "me".into(), None), ("person".to_string(), "someone".into(), None)];
                what = what.child(own_press(controls::select_fit(
                    format!("rule-who:{n}"),
                    if person { "person" } else { "me" }.to_string(),
                    Rc::new(options),
                    None,
                    on_change,
                    cx,
                )));
                if person {
                    let (s3, r3) = (set.clone(), rule.clone());
                    let input = this.settings_field_reverting(
                        &format!("rule-person:{pid}:{i}"),
                        &who,
                        "name or email",
                        Rc::new(move |v, text, cx| {
                            let t = text.trim().to_string();
                            if r3["matcher"]["author"]["who"] != t.as_str() {
                                let mut next = r3.clone();
                                next["matcher"]["author"] = json!({ "kind": "person", "who": t });
                                s3(v, next, cx);
                            }
                        }),
                        None,
                        window,
                        cx,
                    );
                    what = what.child(
                        input_box(ElementId::Name(format!("rule-person-{n}").into()), input, false, window, cx)
                            .h(px(24.)),
                    );
                }
            }
            what = what.child(hint("in the loaded commits"));
        }
        _ => {}
    }
    let pid2 = pid.to_string();
    let drag_pid = pid.to_string();
    let grip = if read_only {
        div().flex_none().size(px(20.)).into_any_element()
    } else {
        let focus = this.settings_stop(&rule_grip_key(pid, i), cx);
        crate::settings::frame::focus_ring(
            div()
                .id(ElementId::Name(format!("rule-grip-{n}").into()))
                .flex()
                .flex_none()
                .size(px(20.))
                .items_center()
                .justify_center()
                .rounded(px(3.))
                .cursor_grab()
                .hover(|d| d.bg(theme::hover_row()))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |v, _, _, cx| {
                        cx.stop_propagation();
                        v.start_preset_drag("rule", i, &drag_pid);
                    }),
                )
                .child(icon("grip-vertical", 14., theme::text_secondary())),
            &focus,
            3.,
            window,
        )
        .into_any_element()
    };
    let (key_pid, press_pid) = (pid.to_string(), pid.to_string());
    crate::ui::anchor(
        format!("bp-rule:{i}"),
        div()
            // A press anywhere on it but its controls drags it, as its grip does (`useSortable`'s item).
            .when(!read_only, |d| {
                d.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |v, _, window, cx| {
                        if !window.default_prevented() && !crate::ui::menu::is_open(cx) {
                            v.start_preset_drag("rule", i, &press_pid);
                        }
                    }),
                )
            })
            // Alt+↑/↓ anywhere in it moves it, and the keyboard goes to its grip at its new place.
            .when(!read_only, |d| {
                d.on_key_down(cx.listener(move |v, e: &KeyDownEvent, window, cx| {
                    let Some(step) = crate::settings::frame::reorder_step(e, true) else { return };
                    cx.stop_propagation();
                    v.move_rule(&key_pid, i, step, window, cx);
                }))
            })
            .flex()
            .items_center()
            .gap(px(8.))
            // `.bp-rule`'s min-height is its content's (content-box), its padding and border on top.
            .min_h(px(if i > 0 { 39. } else { 38. }))
            .pl(px(4.))
            .pr(px(8.))
            .py(px(4.))
            .bg(theme::panel_bg())
            .when(i > 0, |d| d.border_t_1().border_color(theme::section_border()))
            .child(grip)
            .child(
                div()
                    .flex_none()
                    .w(px(14.))
                    .text_size(px(12.))
                    .text_color(theme::text_secondary())
                    .child(n.to_string()),
            )
            .child(action)
            .child(what)
            .child(
                div()
                    .flex_none()
                    .min_w(px(66.))
                    .flex()
                    .justify_end()
                    .text_size(px(12.))
                    .text_color(theme::text_secondary())
                    .child(count_text(count)),
            )
            .child(if read_only {
                div().flex_none().size(px(20.)).into_any_element()
            } else {
                crate::ui::anchor(
                    format!("rule-x:{i}"),
                    div()
                        .id(ElementId::Name(format!("rule-x-{n}").into()))
                        .flex()
                        .flex_none()
                        .size(px(20.))
                        .items_center()
                        .justify_center()
                        .rounded(px(3.))
                        .text_color(theme::text_secondary())
                        .cursor_pointer()
                        .hover(|d| d.bg(theme::hover_row()).text_color(theme::text_selected()))
                        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                        .on_click(cx.listener(move |v, _, _, cx| {
                            let pid2 = pid2.clone();
                            v.preset_edit(
                                &pid2,
                                move |p| {
                                    if let Some(l) = p["rules"].as_array_mut() {
                                        l.remove(i);
                                    }
                                },
                                cx,
                            );
                        }))
                        .child("✕"),
                )
                .into_any_element()
            }),
    )
    .into_any_element()
}

/// `group_index`: its group, its place there and how many the group has, when it can move.
fn list_row(
    this: &mut GitVolt,
    entry: &PresetEntry,
    selected: bool,
    group_index: Option<(&'static str, usize, usize)>,
    window: &Window,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    let id = entry.id().to_string();
    let custom = id == CUSTOM_ID;
    let (sel_id, e2, tick) = (id.clone(), entry.clone(), entry.in_cycle);
    let grip_key = format!("bp-grip:{id}");
    let grip = this.settings_stop(&grip_key, cx);
    crate::ui::anchor(
        format!("bp-item:{id}"),
        div()
            .id(ElementId::Name(format!("bp-item-{id}").into()))
            .when_some(group_index, |d, (g, i, n)| {
                d.on_key_down(cx.listener(move |v, e: &KeyDownEvent, window, cx| {
                    let Some(step) = crate::settings::frame::reorder_step(e, true) else { return };
                    cx.stop_propagation();
                    if let Some(to) = i.checked_add_signed(step).filter(|t| *t < n) {
                        v.preset_move(g, i, to, cx);
                    }
                    let f = v.settings_stop(&grip_key, cx);
                    window.focus(&f, cx);
                }))
            })
            .flex()
            .items_center()
            .gap(px(6.))
            .min_h(px(26.))
            .pl(px(2.))
            .pr(px(6.))
            .rounded(px(4.))
            .cursor_pointer()
            .when(selected, |d| d.bg(theme::selected_row()))
            .when(!selected, |d| d.hover(|d| d.bg(theme::hover_row())))
            // A press anywhere on it but its name and tick drags it, as its grip does (`useSortable`'s item).
            .when_some(group_index, |d, (g, i, _)| {
                d.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |v, _, window, cx| {
                        if !window.default_prevented() && !crate::ui::menu::is_open(cx) {
                            v.start_preset_drag(g, i, "");
                        }
                    }),
                )
            })
            .on_click(cx.listener(move |v, _, _, cx| {
                if std::mem::take(&mut v.settings_ui.presets.swallow_click) {
                    return;
                }
                v.settings_ui.presets.selected = Some(sel_id.clone());
                cx.notify();
            }))
            .child(match group_index {
                Some((g, i, _)) => crate::settings::frame::focus_ring(
                    div()
                        .id(ElementId::Name(format!("bp-grip-{id}").into()))
                        .flex()
                        .flex_none()
                        .size(px(20.))
                        .items_center()
                        .justify_center()
                        .rounded(px(3.))
                        .cursor_grab()
                        .hover(|d| d.bg(theme::hover_row()))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |v, _, _, cx| {
                                cx.stop_propagation();
                                v.start_preset_drag(g, i, "");
                            }),
                        )
                        .child(icon("grip-vertical", 14., theme::text_secondary())),
                    &grip,
                    3.,
                    window,
                )
                .into_any_element(),
                None => div().flex_none().size(px(20.)).into_any_element(),
            })
            .child(
                div()
                    .flex_none()
                    .size(px(9.))
                    .rounded_full()
                    .bg(preset_colour(entry.preset["color"].as_str().unwrap_or("gray"))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .py(px(2.))
                    // Its own press, as the web's `.bp-name` button: it selects, never drags.
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                    .when(custom, |d| d.italic())
                    .text_color(if selected { theme::text_selected() } else { theme::text_normal() })
                    .child(entry.name().to_string()),
            )
            .when(entry.read_only, |d| {
                d.child(crate::ui::tooltip::tip(
                    "Built in: Duplicate it to change it",
                    icon("lock", 11., theme::text_secondary()),
                ))
            })
            .child(crate::ui::anchor(
                format!("bp-tick:{id}"),
                div()
                    .id(ElementId::Name(format!("bp-tick-{id}").into()))
                    .flex_none()
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                    .on_click(cx.listener(move |v, _, _, cx| {
                        cx.stop_propagation();
                        v.preset_set_cycle(&e2, !tick, cx);
                    }))
                    .child(controls::check_box(tick, 13.).mt_0()),
            )),
    )
    .into_any_element()
}

pub(crate) fn body(this: &mut GitVolt, window: &mut Window, cx: &mut Context<GitVolt>) -> Vec<AnyElement> {
    let repo = this.repo_doc();
    let has_repo = repo.is_object();
    let entries = preset_list(&this.settings, &repo);
    let selected = this.settings_ui.presets.selected.clone();
    let entry = selected
        .as_deref()
        .and_then(|s| entries.iter().find(|e| e.id() == s))
        .unwrap_or_else(|| current_preset(&entries, &repo))
        .clone();
    let p = entry.preset.clone();
    let pid = entry.id().to_string();
    let read_only = entry.read_only;
    let repo_name = this.tabs.get(this.active).filter(|t| !t.is_open_tab()).map(|t| t.name.to_string());
    if has_repo {
        this.ask_preset_preview(&entry, cx);
    }
    let preview = this.settings_ui.presets.preview.clone().filter(|x| x.0 == pid).map(|x| x.1);
    // The left column.
    let mut side = div()
        .flex()
        .flex_col()
        .flex_none()
        .gap(px(10.))
        .w(px(236.))
        .px(px(8.))
        .py(px(12.))
        .border_r_1()
        .border_color(theme::section_border());
    let group = |title: &str, detail: Option<&str>, head: bool| {
        div()
            .flex()
            .justify_between()
            .items_baseline()
            .mb(px(4.))
            .px(px(6.))
            .font_features(crate::glyphs::spacing(0.06))
            .text_size(px(11.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme::text_secondary())
            .child(
                div()
                    .flex()
                    .child(title.to_uppercase())
                    .children(detail.map(|d| div().font_weight(FontWeight::NORMAL).child(format!(" · {d}")))),
            )
            .when(head, |d| {
                d.child(
                    div()
                        .font_features(crate::glyphs::spacing(0.))
                        .text_size(px(10.))
                        .font_weight(FontWeight::NORMAL)
                        .child("in the cycle"),
                )
            })
    };
    for (g, title) in [("builtin", "Built in"), ("all", "All repositories"), ("repo", "This repository")] {
        if g == "repo" && !has_repo {
            continue;
        }
        let list: Vec<&PresetEntry> = entries.iter().filter(|e| e.group == g).collect();
        let mut col = div().child(group(title, if g == "repo" { repo_name.as_deref() } else { None }, g == "builtin"));
        let mut rows = div().flex().flex_col();
        let n = list.len();
        for (i, e) in list.iter().enumerate() {
            let draggable = e.id() != CUSTOM_ID;
            rows = rows.child(list_row(this, e, e.id() == pid, draggable.then_some((g, i, n)), window, cx));
        }
        if list.is_empty() {
            rows = rows.child(
                div().px(px(6.)).py(px(2.)).text_size(px(12.)).text_color(theme::text_secondary()).child("None yet"),
            );
        }
        col = col.child(rows);
        side = side.child(col);
    }
    side = side
        .child(div().flex().gap(px(14.)).px(px(6.)).child(crate::ui::anchor("bp-new", link("bp-new", "+ New preset").on_click(cx.listener(|v, _, _, cx| v.preset_new(cx))))).child(crate::ui::anchor("bp-paste", link("bp-paste", "Paste preset").on_click(cx.listener(|v, _, _, cx| {
            if let Some(text) = crate::settings::clipboard_text(cx) {
                v.paste_preset(&text, cx);
            }
        })))))
        .child(div().mt_auto().px(px(6.)).pt(px(10.)).border_t_1().border_color(theme::section_border()).text_size(px(11.)).line_height(relative(1.45)).text_color(theme::text_secondary()).child("Drag to set the order. The button's click steps through the ticked presets; the ▾ menu always lists them all."));
    // The editor.
    let mut editor = div().flex().flex_col().flex_1().min_w_0().gap(px(14.)).px(px(16.)).pt(px(14.)).pb(px(16.));
    let label = |t: &str| div().mb(px(4.)).text_size(px(12.)).text_color(theme::text_secondary()).child(t.to_string());
    let name_field: AnyElement = if read_only {
        div()
            .flex()
            .items_center()
            .h(px(28.))
            .px(px(8.))
            .w_full()
            .rounded(px(4.))
            .bg(theme::app_bg())
            .border_1()
            .border_color(theme::section_border())
            .text_color(theme::text_selected())
            .child(entry.name().to_string())
            .into_any_element()
    } else {
        let id2 = pid.clone();
        let input = this.settings_field_reverting(
            &format!("bp-name:{pid}"),
            entry.name(),
            "",
            Rc::new(move |v, text, cx| {
                let name = text.trim().to_string();
                let id = id2.clone();
                if !name.is_empty()
                    && preset_list(&v.settings, &v.repo_doc())
                        .iter()
                        .find(|e| e.id() == id)
                        .is_some_and(|e| e.name() != name)
                {
                    v.preset_edit(&id, move |p| p["name"] = json!(name), cx);
                }
            }),
            None,
            window,
            cx,
        );
        if this.settings_ui.presets.focus_name.as_deref() == Some(pid.as_str()) {
            this.settings_ui.presets.focus_name = None;
            input.update(cx, |i, cx| i.select_all_text(cx));
            // Once this frame's drawn: nothing else may draw the next one soon.
            let (focus, win) = (input.read(cx).focus.clone(), window.window_handle());
            cx.defer(move |cx| {
                win.update(cx, |_, window, cx| window.focus(&focus, cx)).ok();
            });
        }
        div().flex().w_full().child(input_box("bp-name", input, false, window, cx).h(px(26.))).into_any_element()
    };
    let scope_el: AnyElement = if read_only {
        div()
            .h(px(26.))
            .flex()
            .items_center()
            .text_color(theme::text_secondary())
            .child("Built in, everywhere")
            .into_any_element()
    } else {
        let mut seg = div().flex().rounded(px(4.)).border_1().border_color(theme::section_border()).overflow_hidden();
        let on_scope = p["scope"].as_str().unwrap_or("all").to_string();
        let mut choices: Vec<(&'static str, String)> = vec![("all", "All repositories".to_string())];
        if let Some(n) = &repo_name {
            choices.push(("repo", format!("{n} only")));
        }
        for (s, text) in choices {
            let (on, id2) = (on_scope == s, pid.clone());
            seg = seg.child(crate::ui::anchor(
                format!("bp-scope:{s}"),
                div()
                    .id(ElementId::Name(format!("bp-scope-{s}").into()))
                    .px(px(8.))
                    .py(px(3.))
                    .when(on, |d| d.bg(theme::selected_row()).text_color(theme::text_selected()))
                    .when(!on, |d| d.cursor_pointer().hover(|d| d.bg(theme::hover_row())))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        if !on {
                            v.preset_scope(&id2, s, cx);
                        }
                    }))
                    .child(text),
            ));
        }
        seg.into_any_element()
    };
    editor = editor.child(
        div()
            .flex()
            .flex_wrap()
            .items_end()
            .gap(px(16.))
            .child(div().flex_1().min_w(px(180.)).child(label("Name")).child(name_field))
            .child(div().child(label("Available in")).child(scope_el)),
    );
    let mut colours = div().flex().gap(px(8.));
    for c in GROUP_COLORS {
        let (on, id2) = (p["color"] == c, pid.clone());
        colours = colours.child(crate::ui::tooltip::tip(
            c,
            crate::ui::anchor(
                format!("bp-colour:{c}"),
                div()
                    .id(ElementId::Name(format!("bp-colour-{c}").into()))
                    .relative()
                    .size(px(20.))
                    .rounded_full()
                    .bg(preset_colour(c))
                    .border_2()
                    .border_color(if on { theme::text_selected() } else { preset_colour(c) })
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full()
                            .rounded_full()
                            .border_1()
                            .border_color(theme::panel_bg()),
                    )
                    .when(!read_only, |d| d.cursor_pointer())
                    .on_click(cx.listener(move |v, _, _, cx| {
                        if !read_only && !on {
                            v.preset_edit(&id2, move |p| p["color"] = json!(c), cx);
                        }
                    })),
            ),
        ));
    }
    editor = editor.child(div().child(label("Colour")).child(colours));
    // Rules.
    let rules = p["rules"].as_array().cloned().unwrap_or_default();
    let counts = preview.as_ref().and_then(|v| v["rules"].as_array()).filter(|c| c.len() == rules.len() + 1).cloned();
    let mut rule_list = div().flex().flex_col().border_1().border_color(theme::section_border()).rounded(px(6.));
    for (i, r) in rules.iter().enumerate() {
        rule_list = rule_list.child(rule_row(
            this,
            &pid,
            i,
            r,
            counts.as_ref().and_then(|c| c[i].as_u64()),
            read_only,
            window,
            cx,
        ));
    }
    let id3 = pid.clone();
    rule_list = rule_list.child(
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .min_h(px(if rules.is_empty() { 38. } else { 39. }))
            .pl(px(4.))
            .pr(px(8.))
            .py(px(4.))
            .when(!rules.is_empty(), |d| d.border_t_1().border_color(theme::section_border()))
            .child(div().flex_none().size(px(20.)))
            .child(div().flex_none().w(px(14.)))
            .child(action_choice(
                "rule:else".into(),
                p["otherwise"].as_str().unwrap_or("show"),
                read_only,
                Rc::new(move |v, a, cx| {
                    let (id, a) = (id3.clone(), a.to_string());
                    v.preset_edit(&id, move |p| p["otherwise"] = json!(a), cx);
                }),
                cx,
            ))
            .child(div().flex_1().min_w_0().child("Everything else"))
            .child(
                div()
                    .flex_none()
                    .min_w(px(66.))
                    .flex()
                    .justify_end()
                    .text_size(px(12.))
                    .text_color(theme::text_secondary())
                    .child(count_text(counts.as_ref().and_then(|c| c[rules.len()].as_u64()))),
            )
            .child(div().flex_none().size(px(20.))),
    );
    let mut rules_section =
        div().child(section_head("Rules", Some("top to bottom; the first that matches a branch decides"))).child(
            rule_list
                .on_mouse_move(cx.listener({
                    let pid = pid.clone();
                    move |v, e: &MouseMoveEvent, _, cx| v.bp_rule_drag(&pid, e, cx)
                }))
                .on_mouse_up(MouseButton::Left, cx.listener(|v, _, _, _| v.settings_ui.presets.drag = None)),
        );
    if !read_only {
        let id4 = pid.clone();
        rules_section = rules_section.child(crate::ui::anchor(
            "bp-add-rule",
            link("bp-add-rule", "+ Add rule").on_click(cx.listener(move |v, _, _, cx| {
                let id = id4.clone();
                v.preset_edit(
                    &id,
                    |p| {
                        array_at(&mut p["rules"])
                            .push(json!({ "action": "hide", "matcher": { "kind": "nameMatches", "patterns": "" } }));
                    },
                    cx,
                );
            })),
        ));
    }
    editor = editor.child(rules_section);
    // Picked by hand.
    if let (false, Some(name)) = (read_only, repo_name.as_deref()) {
        let picks = repo["branchPicks"][&pid].clone();
        let list = |k: &str| {
            picks[k]
                .as_array()
                .map_or(Vec::new(), |a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect::<Vec<_>>())
        };
        let mut section = div().child(section_head(
            "Picked by hand",
            Some("alt+click a branch or tag chip, or a sidebar folder; these come before the rules"),
        ));
        let mut any = false;
        for (title, branch, tag) in
            [("Always hidden:", "hidden", "hiddenTags"), ("Always shown:", "shown", "shownTags")]
        {
            let (b, t) = (list(branch), list(tag));
            if b.is_empty() && t.is_empty() {
                continue;
            }
            any = true;
            let mut chips = div().flex().flex_wrap().items_center().gap(px(6.)).mb(px(4.)).child(hint(title));
            for (which, names, is_tag) in [(branch, b, false), (tag, t, true)] {
                for n in names {
                    let (id5, n2) = (pid.clone(), n.clone());
                    chips = chips.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .px(px(6.))
                            .py(px(1.))
                            .text_size(px(12.))
                            .rounded(px(3.))
                            .bg(theme::app_bg())
                            .border_1()
                            .border_color(theme::section_border())
                            .when(is_tag, |d| d.child(icon("tag", 11., theme::text_secondary())))
                            .child(n.clone())
                            .child(
                                div()
                                    .id(ElementId::Name(format!("bp-forget-{which}-{n}").into()))
                                    .text_size(px(10.))
                                    .text_color(theme::text_secondary())
                                    .cursor_pointer()
                                    // A reload only where the view changed (`apply(forgetPick)`).
                                    .on_click(cx.listener(move |v, _, _, cx| {
                                        let mut repo = v.repo_doc();
                                        if let Some(l) = repo["branchPicks"][id5.as_str()][which].as_array_mut() {
                                            l.retain(|x| x != n2.as_str());
                                        }
                                        v.presets_apply(v.settings.clone(), repo, cx);
                                    }))
                                    .child("✕"),
                            ),
                    );
                }
            }
            section = section.child(chips);
        }
        if !any {
            section = section.child(hint(&format!("None in {name}.")));
        }
        editor = editor.child(section);
    }
    // Options.
    let opt = |this: &mut GitVolt,
               id: &'static str,
               key: &'static str,
               label: &'static str,
               desc: Option<&'static str>,
               on: bool,
               off: bool,
               pid: String,
               cx: &mut Context<GitVolt>| {
        let weak = cx.weak_entity();
        let focus = this.settings_stop(id, cx);
        crate::ui::anchor(
            format!("bp-opt:{key}"),
            controls::switch(id, on, label, desc.map(SharedString::from), off, Some(&focus), move |v, _, cx| {
                let pid = pid.clone();
                weak.update(cx, |t, cx| t.preset_edit(&pid, move |p| p[key] = json!(v), cx)).ok();
            }),
        )
    };
    let ghost = p["ghostLines"] == true;
    editor = editor.child(
        div().child(section_head("Options", None)).child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(opt(
                    this,
                    "bp-fold",
                    "foldMerged",
                    "Fold branches merged into the trunk",
                    Some("into their merge commit; hover it to see them"),
                    p["foldMerged"] == true,
                    read_only,
                    pid.clone(),
                    cx,
                ))
                .child(opt(
                    this,
                    "bp-ghost",
                    "ghostLines",
                    "Mark where hidden branches fork",
                    Some("those the rules hide; hover the mark to see them"),
                    ghost,
                    read_only,
                    pid.clone(),
                    cx,
                ))
                .child(div().pl(px(40.)).child(opt(
                    this,
                    "bp-ghost-picks",
                    "ghostPicks",
                    "Also for branches and tags hidden by hand",
                    None,
                    p["ghostPicks"] == true,
                    read_only || !ghost,
                    pid.clone(),
                    cx,
                ))),
        ),
    );
    // The summary.
    let num = |k: &str| preview.as_ref().and_then(|v| v[k].as_u64()).map_or("–".to_string(), |n| n.to_string());
    editor = editor.child(match &repo_name {
        Some(n) => summary_line(n, num),
        None => hint("Open a repository to see what this preset decides in it."),
    });
    let (e2, copy, del_id, del_name, del_key) =
        (entry.clone(), p.clone(), pid.clone(), entry.name().to_string(), "bp-delete");
    use crate::settings::frame::plain_action;
    let duplicate =
        plain_action(this, "bp-duplicate", "Duplicate", true, move |v, _, cx| v.preset_duplicate(&e2, cx), window, cx);
    let copy_json = plain_action(
        this,
        "bp-copy",
        "Copy as JSON",
        true,
        move |_, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(preset_to_json(&copy)));
            toast::show(format!("Copied {}", copy["name"].as_str().unwrap_or_default()), cx);
        },
        window,
        cx,
    );
    let delete = (!read_only).then(|| {
        let run = move |_: &mut GitVolt, window: &mut Window, cx: &mut Context<GitVolt>| {
            let (weak, id) = (cx.weak_entity(), del_id.clone());
            let req = arm::ArmRequest {
                body: "Repositories on it go back to All.".into(),
                ..arm::ArmRequest::danger(
                    format!("Delete {del_name}"),
                    format!("Delete {del_name}?"),
                    format!("Delete {del_name}"),
                )
            };
            arm::request(
                req,
                arm::Origin::control(del_key),
                move |answer, _, cx| {
                    if answer.ok {
                        let id = id.clone();
                        weak.update(cx, |v, cx| v.preset_delete(&id, cx)).ok();
                    }
                },
                window,
                cx,
            );
        };
        plain_action(this, "bp-delete", "Delete preset", true, run, window, cx).text_color(theme::status_deleted())
    });
    editor = editor.child(
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(crate::ui::anchor("bp-duplicate", duplicate))
            .child(crate::ui::anchor("bp-copy", copy_json))
            .child(div().flex_1())
            .when_some(delete, |d, del| d.child(crate::ui::anchor(del_key, del))),
    );
    let page = div()
        .flex()
        .mt(px(16.))
        .bg(theme::panel_bg())
        .border_1()
        .border_color(theme::section_border())
        .rounded(px(6.))
        .overflow_hidden()
        .child(
            side.on_mouse_move(cx.listener(move |v, e: &MouseMoveEvent, _, cx| v.bp_list_drag(e, cx)))
                .on_mouse_up(MouseButton::Left, cx.listener(|v, _, _, _| v.settings_ui.presets.drag = None)),
        )
        .child(editor);
    vec![page.into_any_element()]
}

impl GitVolt {
    /// "Available in": all repositories, or the open one only, at the end of the list it goes to.
    fn preset_scope(&mut self, id: &str, scope: &str, cx: &mut Context<Self>) {
        let (mut settings, mut repo) = (self.settings.clone(), self.repo_doc());
        if home_of(&settings, &repo, id) == Some("all") && scope == "repo" && repo.is_object() {
            let Some(l) = settings["branchPresets"].as_array_mut() else { return };
            let Some(at) = l.iter().position(|p| p["id"] == id) else { return };
            let mut p = l.remove(at);
            p["scope"] = json!("repo");
            push_to(&mut repo, p);
            return self.presets_apply(settings, repo, cx);
        }
        let scope = scope.to_string();
        self.preset_edit(id, move |p| p["scope"] = json!(scope), cx);
    }

    fn start_preset_drag(&mut self, group: &'static str, i: usize, pid: &str) {
        let page = &mut self.settings_ui.presets;
        (page.drag, page.drag_from, page.swallow_click, page.travelled) =
            (Some((group, i)), (i, pid.to_string()), false, false);
    }

    /// Esc in a drag that's moved something: it goes back where it started.
    pub(crate) fn cancel_preset_drag(&mut self, cx: &mut Context<Self>) -> bool {
        let page = &mut self.settings_ui.presets;
        let Some((g, at)) = page.drag.filter(|d| d.1 != page.drag_from.0) else { return false };
        let (from, pid) = page.drag_from.clone();
        (page.drag, page.swallow_click) = (None, true);
        if g == "rule" {
            self.preset_edit(
                &pid,
                move |p| {
                    if let Some(l) = p["rules"].as_array_mut().filter(|l| at < l.len() && from < l.len()) {
                        let r = l.remove(at);
                        l.insert(from, r);
                    }
                },
                cx,
            );
        } else {
            self.preset_move(g, at, from, cx);
        }
        cx.notify();
        true
    }

    fn bp_list_drag(&mut self, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some((g, from)) = self.settings_ui.presets.drag.filter(|d| d.0 != "rule") else { return };
        if e.pressed_button != Some(MouseButton::Left) {
            self.settings_ui.presets.drag = None;
            return;
        }
        if crate::ui::menu::is_open(cx) {
            return;
        }
        let entries = preset_list(&self.settings, &self.repo_doc());
        // By id: two presets can share a name.
        let group: Vec<String> =
            entries.iter().filter(|x| x.group == g && x.id() != CUSTOM_ID).map(|x| x.id().to_string()).collect();
        let ui = crate::ui::Ui::get(cx);
        let Some(to) = (0..group.len()).find(|i| {
            *i != from
                && ui
                    .anchor(&format!("bp-item:{}", group[*i]))
                    .is_some_and(|b| e.position.y >= b.top() && e.position.y < b.bottom())
        }) else {
            return;
        };
        (self.settings_ui.presets.drag, self.settings_ui.presets.travelled) = (Some((g, to)), true);
        self.preset_move(g, from, to, cx);
    }

    fn bp_rule_drag(&mut self, pid: &str, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(("rule", from)) = self.settings_ui.presets.drag else { return };
        if e.pressed_button != Some(MouseButton::Left) {
            self.settings_ui.presets.drag = None;
            return;
        }
        // A select's list opened by the press is the pointer's now.
        if crate::ui::menu::is_open(cx) {
            return;
        }
        let ui = crate::ui::Ui::get(cx);
        let n = preset_list(&self.settings, &self.repo_doc())
            .iter()
            .find(|x| x.id() == pid)
            .and_then(|x| x.preset["rules"].as_array().map(Vec::len))
            .unwrap_or(0);
        let Some(to) = (0..n).find(|i| {
            *i != from
                && ui
                    .anchor(&format!("bp-rule:{i}"))
                    .is_some_and(|b| e.position.y >= b.top() && e.position.y < b.bottom())
        }) else {
            return;
        };
        (self.settings_ui.presets.drag, self.settings_ui.presets.travelled) = (Some(("rule", to)), true);
        self.preset_edit(
            pid,
            move |p| {
                if let Some(l) = p["rules"].as_array_mut() {
                    let r = l.remove(from);
                    l.insert(to, r);
                }
            },
            cx,
        );
    }

    /// "Edit presets…": Settings › Branch presets, on the shown tab's current preset.
    pub(crate) fn open_presets_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let repo = self.repo_doc();
        let list = preset_list(&self.settings, &repo);
        self.settings_ui.presets.selected = Some(current_preset(&list, &repo).id().to_string());
        self.settings_ui.page = "branch-presets".into();
        self.show_settings(None, window, cx);
    }
}

/// `Summary`: "In orbital now: ● 9 shown · ● 9 collapsed · ● 20 hidden · 14 merged branches folded", each count bold, the
/// first three after their state's dot (`.bp-sum-dot`).
fn summary_line(repo: &str, num: impl Fn(&str) -> String) -> Div {
    let dot = |c: Hsla| div().flex_none().size(px(7.)).mr(px(5.)).rounded_full().bg(c);
    let count =
        |k: &str| div().flex_none().font_weight(FontWeight::BOLD).text_color(theme::text_selected()).child(num(k));
    let words = |t: &'static str| div().flex_none().whitespace_nowrap().child(t);
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .px(px(10.))
        .py(px(8.))
        .bg(theme::panel_bg1())
        .border_1()
        .border_color(theme::section_border())
        .rounded(px(6.))
        .text_size(px(12.))
        .text_color(theme::text_secondary())
        .child(div().flex_none().whitespace_nowrap().child(format!("In {repo} now:\u{a0}")))
        .child(dot(theme::green()))
        .child(count("shown"))
        .child(words("\u{a0}shown ·\u{a0}"))
        .child(dot(theme::blue()))
        .child(count("collapsed"))
        .child(words("\u{a0}collapsed ·\u{a0}"))
        .child(dot(theme::red()))
        .child(count("hidden"))
        .child(words("\u{a0}hidden ·\u{a0}"))
        .child(count("folded"))
        .child(words("\u{a0}merged branches folded"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn a_shared_preset_goes_out_and_comes_back_checked() {
        let p = json!({ "name": "Mine", "color": "blue", "rules": [{ "action": "hide", "matcher": { "kind": "remote" } }], "otherwise": "show", "foldMerged": true, "ghostLines": false, "ghostPicks": false });
        let back = parse_preset(&preset_to_json(&p)).unwrap();
        assert_eq!(back["name"], "Mine");
        assert_eq!(back["foldMerged"], true);
        assert_eq!(
            parse_preset(
                "{\"gitvolt\":\"branch-preset\",\"version\":1,\"name\":\"x\",\"color\":\"nope\",\"rules\":[],\"otherwise\":\"show\"}"
            ),
            None
        );
        assert_eq!(
            parse_preset(
                "{\"gitvolt\":\"branch-preset\",\"version\":1,\"name\":\"x\",\"color\":\"red\",\"rules\":[{\"action\":\"x\",\"matcher\":{\"kind\":\"remote\"}}],\"otherwise\":\"show\"}"
            ),
            None
        );
        assert_eq!(parse_preset("nope"), None);
        let body = |extra: Value| {
            let mut b = json!({ "gitvolt": "branch-preset", "version": 1, "name": "x", "color": "red", "rules": [], "otherwise": "show" });
            b.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            b.to_string()
        };
        assert_eq!(parse_preset(&body(json!({ "ghostLines": true }))).unwrap()["ghostPicks"], false, "absent is off");
        assert_eq!(parse_preset(&body(json!({ "ghostPicks": "yes" }))), None);
        let rule = |m: Value| body(json!({ "rules": [{ "action": "hide", "matcher": m }] }));
        assert_eq!(parse_preset(&rule(json!({ "kind": "olderThan", "days": -1 }))), None);
        assert_eq!(parse_preset(&rule(json!({ "kind": "olderThan", "days": 1.5 }))), None);
        assert_eq!(parse_preset(&rule(json!({ "kind": "nameMatches" }))), None);
        assert_eq!(
            parse_preset(&rule(json!({ "kind": "commitsBy", "author": { "kind": "person", "who": " " } }))),
            None
        );
        let kept = parse_preset(&rule(json!({ "kind": "olderThan", "days": 30, "extra": 1 }))).unwrap();
        assert_eq!(kept["rules"], json!([{ "action": "hide", "matcher": { "kind": "olderThan", "days": 30 } }]));
    }

    #[test]
    fn a_home_goes_by_where_a_preset_lives() {
        let s = json!({ "branchPresets": [{ "id": "a" }] });
        let r = json!({ "branchPresets": [{ "id": "b" }], "customPreset": { "id": "custom" } });
        assert_eq!(home_of(&s, &r, "a"), Some("all"));
        assert_eq!(home_of(&s, &r, "b"), Some("repo"));
        assert_eq!(home_of(&s, &r, "zzz"), None);
    }

    fn preset(id: &str, name: &str, rules: Value) -> Value {
        json!({ "id": id, "name": name, "color": "blue", "scope": "all", "rules": rules, "otherwise": "show", "foldMerged": false, "ghostLines": true, "ghostPicks": false, "inCycle": true })
    }

    fn two() -> Value {
        let rules = json!([
            { "action": "hide", "matcher": { "kind": "remote" } },
            { "action": "show", "matcher": { "kind": "local" } },
        ]);
        json!({ "branchPresets": [preset("p-a", "Alpha", rules), preset("p-b", "Beta", json!([]))] })
    }

    fn ids(window: &WindowHandle<GitVolt>, cx: &mut VisualTestContext) -> Vec<String> {
        window
            .read_with(cx, |v, _| {
                v.settings["branchPresets"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|p| p["id"].as_str().unwrap().to_string())
                    .collect()
            })
            .unwrap()
    }

    #[gpui::test]
    fn new_puts_the_keyboard_in_its_name_and_delete_selects_the_one_above(cx: &mut TestAppContext) {
        use crate::settings::test_support::{field, open_on};
        let (window, mut cx, _rt) = open_on("branch-presets", two(), json!({}), cx);
        window.update(&mut cx, |v, _, cx| v.preset_new(cx)).unwrap();
        cx.run_until_parked();
        let id = window.read_with(&cx, |v, _| v.settings_ui.presets.selected.clone().unwrap()).unwrap();
        let name = field(&window, &format!("bp-name:{id}"), &mut cx);
        assert!(window.update(&mut cx, |_, window, cx| name.read(cx).is_focused(window)).unwrap(), "Name has it");
        window.update(&mut cx, |v, _, cx| v.preset_delete(&id, cx)).unwrap();
        cx.run_until_parked();
        let selected = window.read_with(&cx, |v, _| v.settings_ui.presets.selected.clone()).unwrap();
        assert_eq!(selected.as_deref(), Some("p-b"), "the one above, not the current one");
    }

    #[gpui::test]
    fn a_preset_drags_from_its_row_and_esc_puts_it_back(cx: &mut TestAppContext) {
        use crate::settings::test_support::open_on;
        let (window, mut cx, _rt) = open_on("branch-presets", two(), json!({}), cx);
        window
            .update(&mut cx, |v, _, cx| {
                v.settings_ui.presets.selected = Some("p-b".into());
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        let selected =
            |cx: &mut VisualTestContext| window.read_with(cx, |v, _| v.settings_ui.presets.selected.clone()).unwrap();
        // `x`: from the row's left; 32 px is its colour dot, 60 its name.
        let drag_at = |x: f32, from: &str, to: &str, esc: bool, cx: &mut VisualTestContext| {
            let at = |id: &str, cx: &mut VisualTestContext| {
                let b = cx.update(|_, cx| crate::ui::Ui::get(cx).anchor(&format!("bp-item:{id}"))).expect("drawn");
                point(b.left() + px(x), b.center().y)
            };
            let (from, to) = (at(from, cx), at(to, cx));
            cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
            cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
            if esc {
                cx.simulate_keystrokes("escape");
            }
            cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        };
        let drag = |from: &str, to: &str, esc: bool, cx: &mut VisualTestContext| drag_at(32., from, to, esc, cx);
        drag("p-a", "p-b", false, &mut cx);
        assert_eq!(ids(&window, &mut cx), ["p-b", "p-a"]);
        assert_eq!(selected(&mut cx).as_deref(), Some("p-b"), "the release doesn't select it");
        drag("p-a", "p-b", true, &mut cx);
        assert_eq!(ids(&window, &mut cx), ["p-b", "p-a"], "Esc puts it back");
        assert!(window.read_with(&cx, |v, _| v.settings_ui.open).unwrap(), "Settings stays open");
        drag_at(60., "p-a", "p-b", false, &mut cx);
        assert_eq!(ids(&window, &mut cx), ["p-b", "p-a"], "a press on its name never drags");
    }

    #[gpui::test]
    fn two_presets_of_one_name_each_drag_as_itself(cx: &mut TestAppContext) {
        use crate::settings::test_support::open_on;
        let same = json!({ "branchPresets": [preset("p-a", "Alpha", json!([])), preset("p-b", "Alpha", json!([])), preset("p-c", "Gamma", json!([]))] });
        let (window, mut cx, _rt) = open_on("branch-presets", same, json!({}), cx);
        let at = |id: &str, cx: &mut VisualTestContext| {
            let b = cx.update(|_, cx| crate::ui::Ui::get(cx).anchor(&format!("bp-item:{id}"))).expect("drawn");
            point(b.left() + px(32.), b.center().y)
        };
        let (from, to) = (at("p-b", &mut cx), at("p-c", &mut cx));
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        assert_eq!(ids(&window, &mut cx), ["p-a", "p-c", "p-b"]);
    }

    #[gpui::test]
    fn a_pasted_name_is_taken_only_by_a_built_in_or_one_for_all_repositories(cx: &mut TestAppContext) {
        use crate::settings::test_support::open_on;
        let (window, mut cx, _rt) = open_on("branch-presets", two(), json!({}), cx);
        let names = window
            .update(&mut cx, |v, _, cx| {
                let path = v.tabs[0].repo_path.clone();
                v.profile = json!({ "repos": { path: { "branchPresets": [preset("p-r", "Gamma", json!([]))] } } });
                for name in ["Alpha", "Gamma"] {
                    v.paste_preset(&preset_to_json(&preset("x", name, json!([]))), cx);
                }
                v.settings["branchPresets"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|p| p["name"].to_string())
                    .collect::<Vec<_>>()
            })
            .unwrap();
        assert_eq!(
            names,
            ["\"Alpha\"", "\"Beta\"", "\"Alpha (2)\"", "\"Gamma\""],
            "this repository's own doesn't count"
        );
    }

    #[gpui::test]
    fn alt_and_an_arrow_moves_a_preset_or_a_rule_and_its_grip_keeps_the_keyboard(cx: &mut TestAppContext) {
        use crate::settings::test_support::{focus_stop, open_on, stop_focused};
        let (window, mut cx, _rt) = open_on("branch-presets", two(), json!({}), cx);
        focus_stop(&window, "bp-grip:p-a", &mut cx);
        cx.simulate_keystrokes("alt-down");
        assert_eq!(ids(&window, &mut cx), ["p-b", "p-a"]);
        assert!(stop_focused(&window, "bp-grip:p-a", &mut cx));
        cx.simulate_keystrokes("alt-down");
        assert_eq!(ids(&window, &mut cx), ["p-b", "p-a"], "the last stays last");
        window
            .update(&mut cx, |v, _, cx| {
                v.settings_ui.presets.selected = Some("p-a".into());
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        focus_stop(&window, &rule_grip_key("p-a", 0), &mut cx);
        cx.simulate_keystrokes("alt-down");
        let kinds = window
            .read_with(&cx, |v, _| {
                let p =
                    v.settings["branchPresets"].as_array().unwrap().iter().find(|p| p["id"] == "p-a").unwrap().clone();
                p["rules"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|r| r["matcher"]["kind"].as_str().unwrap().to_string())
                    .collect::<Vec<_>>()
            })
            .unwrap();
        assert_eq!(kinds, ["local", "remote"]);
        assert!(stop_focused(&window, &rule_grip_key("p-a", 1), &mut cx), "its grip, at its new place");
    }

    #[gpui::test]
    fn esc_in_a_field_puts_it_back_and_settings_stays_open(cx: &mut TestAppContext) {
        use crate::settings::test_support::{field, open_on};
        let (window, mut cx, _rt) = open_on("branch-presets", two(), json!({}), cx);
        window
            .update(&mut cx, |v, _, cx| {
                v.settings_ui.presets.selected = Some("p-a".into());
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        let name = field(&window, "bp-name:p-a", &mut cx);
        window.update(&mut cx, |_, window, cx| window.focus(&name.read(cx).focus.clone(), cx)).unwrap();
        cx.simulate_input("x");
        cx.simulate_keystrokes("escape");
        assert_eq!(name.read_with(&cx, |i, _| i.text().to_string()), "Alpha");
        assert!(window.read_with(&cx, |v, _| v.settings_ui.open).unwrap());
    }

    #[gpui::test]
    fn an_edit_reloads_the_graph_only_when_it_changes_the_view(cx: &mut TestAppContext) {
        use crate::settings::test_support::open_on;
        let (window, mut cx, _rt) = open_on("branch-presets", two(), json!({}), cx);
        window
            .update(&mut cx, |v, _, cx| {
                let path = v.tabs[0].repo_path.clone();
                v.profile = json!({ "repos": { path: { "branchPreset": "p-a" } } });
                v.tabs[0].loading = false;
                // A colour, a name: not part of the view.
                v.preset_edit("p-a", |p| p["color"] = json!("red"), cx);
                v.preset_edit("p-a", |p| p["name"] = json!("Renamed"), cx);
                assert!(!v.tabs[0].loading, "no reload");
                v.preset_edit("p-a", |p| p["otherwise"] = json!("hide"), cx);
                assert!(v.tabs[0].loading, "the view changed: its graph is read again");
            })
            .unwrap();
    }
}
