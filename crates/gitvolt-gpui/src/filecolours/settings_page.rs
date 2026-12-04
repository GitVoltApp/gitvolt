//! Settings › File colours (`fileColours/settings/`): the scopes in order, each with its colour and patterns; the
//! counts over the open commit's or WIP files and the worktree's; try a path; share as JSON.

use crate::app::{GitVolt, icon};
use crate::settings::frame::input_box;
use crate::settings::pages::Def;
use crate::settings::themes::{parse_share_up_to, to_share};
use crate::theme::{self, Col};
use crate::ui::menu::{self, MenuRow, OpenOptions};
use crate::ui::{arm, colour, toast};
use gitvolt_core::api::Request;
use gpui::prelude::*;
use gpui::*;
use serde_json::{Value, json};
use std::rc::Rc;

#[derive(Default)]
pub(crate) struct PageState {
    open: Option<String>,
    /// `(scope id, pattern index or None for a new one)`: the chip being edited.
    chip: Option<(String, Option<usize>)>,
    /// A scope being dragged: `(index, moved)`, and where it started.
    pub(crate) drag: Option<(usize, bool)>,
    drag_from: usize,
    /// A drag moved a scope: the release's click doesn't open or close it.
    pub(crate) swallow_click: bool,
    /// The worktree's tracked files, and the worktree they're of.
    repo_files: Option<(String, Rc<Vec<String>>)>,
    loading_files: bool,
    /// The file list's "Colour …": the strip at the page's top.
    add: Option<AddStrip>,
}

/// `AddStrip`: the pattern, editable, the scope it goes to, what the menu's row said.
struct AddStrip {
    dir: String,
    pub(crate) pattern: Entity<crate::ui::input::TextInput>,
    target: usize,
    via: String,
}

const STARTERS: [(&str, &str, &[&str], bool); 3] = [
    (
        "Tests",
        "green",
        &["**/tests/**", "**/test/**", "**/__tests__/**", "*.test.*", "*.spec.*", "*_test.*", "*.snap"],
        false,
    ),
    (
        "Generated",
        "gray",
        &["**/generated/**", "*.generated.*", "*.pb.*", "*.min.js", "*.lock", "package-lock.json"],
        true,
    ),
    ("Docs", "blue", &["docs/**", "*.md", "*.rst", "*.adoc"], false),
];

pub(crate) fn defs() -> Vec<Def> {
    Vec::new()
}

/// `crypto.randomUUID`'s place: an id only this list reads.
fn new_scope_id() -> String {
    crate::settings::themes::new_custom_id().replace("custom-", "scope-")
        + &format!("{:x}", crate::format::now() as u64)
}

/// `scopesToJson`.
fn scopes_to_json(scopes: &[Value]) -> String {
    let list: Vec<Value> = scopes.iter().map(|s| json!({ "name": s["name"], "tint": s["tint"], "patterns": s["patterns"], "startCollapsed": s["startCollapsed"] })).collect();
    to_share("file-colours", 1, &[("scopes", json!(list))])
}

/// `None` for not JSON, another kind, a newer version, no scopes array, or too big (web: `parseScopesJson`).
fn parse_scopes(text: &str) -> Option<Vec<Value>> {
    // A scope list may run to 1 MB (`json.ts`).
    let (body, _) = parse_share_up_to(text, "file-colours", 1, 1_000_000)?;
    let list = body.get("scopes")?.as_array()?;
    if list.len() > 200 {
        return None;
    }
    let mut out = Vec::new();
    for r in list {
        let name = r["name"].as_str().unwrap_or_default().trim().to_string();
        let patterns: Vec<String> = r["patterns"].as_array().map_or(Vec::new(), |p| {
            p.iter()
                .filter_map(|x| x.as_str())
                .map(|x| x.trim().to_string())
                .filter(|x| !x.is_empty())
                .take(200)
                .collect()
        });
        if name.is_empty() || patterns.is_empty() {
            continue;
        }
        let tint = r["tint"].as_str().filter(|t| super::tint_hex(t).is_some()).unwrap_or("gray");
        out.push(
            json!({ "name": name, "tint": tint, "patterns": patterns, "startCollapsed": r["startCollapsed"] == true }),
        );
    }
    Some(out)
}

/// New ids; a taken name takes a suffix (web: `appendScopes`).
fn append_scopes(scopes: &[Value], incoming: &[Value]) -> Vec<Value> {
    let mut out = scopes.to_vec();
    for s in incoming {
        let taken: Vec<String> = out.iter().filter_map(|x| x["name"].as_str().map(str::to_string)).collect();
        let mut v = s.clone();
        v["name"] = json!(crate::settings::themes::unique_name(s["name"].as_str().unwrap_or_default(), &taken));
        v["id"] = json!(new_scope_id());
        out.push(v);
    }
    out
}

/// The repository's folder name (web: `repoLabel`).
fn repo_label(common_dir: &str) -> String {
    let mut parts: Vec<&str> = common_dir.split(['/', '\\']).filter(|p| !p.is_empty()).collect();
    let mut last = parts.pop().unwrap_or_default();
    if last == ".git" {
        last = parts.pop().unwrap_or_default();
    }
    let trimmed = last.strip_suffix(".git").unwrap_or(last);
    if trimmed.is_empty() { common_dir.to_string() } else { trimmed.to_string() }
}

fn plural(n: usize) -> String {
    format!("{n} scope{}", if n == 1 { "" } else { "s" })
}

impl GitVolt {
    /// "Colour …" from a file list's menu: the page, with its strip.
    pub(crate) fn request_colour_pattern(
        &mut self,
        pattern: String,
        via: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(dir) = self.scopes_dir() else { return };
        let input = cx.new(|cx| {
            let mut i = crate::ui::input::TextInput::new(cx).claim_escape();
            i.set_text(&pattern, cx);
            i
        });
        cx.subscribe(&input, |this, _, e: &crate::ui::input::InputEvent, cx| match e {
            crate::ui::input::InputEvent::Escape => this.close_add_strip(cx),
            crate::ui::input::InputEvent::Changed => cx.notify(),
            _ => {}
        })
        .detach();
        let has_scopes = self.scopes_dir().as_deref() == Some(dir.as_str()) && !self.scopes().is_empty();
        self.settings_ui.file_colours.add = Some(AddStrip { dir, pattern: input.clone(), target: 0, via });
        self.show_settings(None, window, cx);
        self.settings_ui.page = "file-colours".to_string();
        // The strip's primary button takes the keyboard: Add, or New scope when there's no scope to add to.
        self.focus_next_frame = Some(self.settings_stop(if has_scopes { "fc-strip-add" } else { "fc-strip-new" }, cx));
        cx.notify();
    }

    /// The strip goes; the keyboard stays in Settings.
    fn close_add_strip(&mut self, cx: &mut Context<Self>) {
        self.settings_ui.file_colours.add = None;
        self.focus_next_frame = self.settings_ui.focus.clone();
        cx.notify();
    }

    fn scopes_dir(&self) -> Option<String> {
        self.tabs
            .get(self.active)
            .filter(|t| !t.is_open_tab())
            .and_then(|t| t.info["commonDir"].as_str().map(str::to_string))
    }

    fn scopes(&self) -> Vec<Value> {
        self.scopes_dir().and_then(|d| self.profile["fileColours"][&d].as_array().cloned()).unwrap_or_default()
    }

    fn set_scopes(&mut self, next: Vec<Value>, cx: &mut Context<Self>) {
        let Some(dir) = self.scopes_dir() else { return };
        self.update_profile(
            move |p| {
                if !p["fileColours"].is_object() {
                    p["fileColours"] = json!({});
                }
                p["fileColours"][dir] = json!(next);
            },
            cx,
        );
    }

    fn change_scope(&mut self, id: &str, change: impl FnOnce(&mut Value), cx: &mut Context<Self>) {
        let mut list = self.scopes();
        if let Some(s) = list.iter_mut().find(|s| s["id"] == id) {
            change(s);
        }
        self.set_scopes(list, cx);
    }

    /// Appends the scopes in `text`; anything else only says so (web: `pasteScopes`).
    pub(crate) fn paste_file_colours(&mut self, text: &str, cx: &mut Context<Self>) {
        match parse_scopes(text) {
            Some(incoming) if !incoming.is_empty() => {
                let n = incoming.len();
                let next = append_scopes(&self.scopes(), &incoming);
                self.set_scopes(next, cx);
                toast::show(format!("Added {}", plural(n)), cx);
            }
            _ => toast::show("That isn't GitVolt file colours", cx),
        }
    }

    /// The worktree's tracked files, once per worktree while the page shows.
    fn read_repo_files(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active).filter(|t| !t.is_open_tab()) else { return };
        let (repo, worktree) = (tab.id, tab.worktree.clone());
        let page = &mut self.settings_ui.file_colours;
        if cfg!(test) || page.loading_files || page.repo_files.as_ref().is_some_and(|f| f.0 == worktree) {
            return;
        }
        page.loading_files = true;
        let api = self.api.clone();
        let wt = worktree.clone();
        let read = self.rt.spawn(async move {
            api.dispatch(Request::WorktreeFiles { repo: crate::app::core_repo(repo), worktree: wt }).await
        });
        cx.spawn(async move |this, cx| {
            let answer = read.await;
            this.update(cx, |v, cx| {
                let page = &mut v.settings_ui.file_colours;
                page.loading_files = false;
                if let Ok(Ok(list)) = answer {
                    let files = list
                        .as_array()
                        .map_or(Vec::new(), |l| l.iter().filter_map(|x| x.as_str().map(str::to_string)).collect());
                    page.repo_files = Some((worktree, Rc::new(files)));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Alt+↑/↓ on scope `from`: one place up or down, its grip keeping the keyboard (`useSortable`'s keys).
    fn move_scope(&mut self, from: usize, step: isize, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let mut list = self.scopes();
        let Some(to) = from.checked_add_signed(step).filter(|t| *t < list.len()) else { return };
        let s = list.remove(from);
        list.insert(to, s);
        self.set_scopes(list, cx);
        let grip = self.settings_stop(&format!("fc-handle:{id}"), cx);
        window.focus(&grip, cx);
    }

    fn start_scope_drag(&mut self, i: usize) {
        let page = &mut self.settings_ui.file_colours;
        (page.drag, page.drag_from, page.swallow_click) = (Some((i, false)), i, false);
    }

    /// Esc in a drag: the scope goes back where it started.
    pub(crate) fn cancel_scope_drag(&mut self, cx: &mut Context<Self>) -> bool {
        let Some((at, true)) = self.settings_ui.file_colours.drag else { return false };
        let page = &mut self.settings_ui.file_colours;
        (page.drag, page.swallow_click) = (None, true);
        let from = page.drag_from;
        let mut list = self.scopes();
        if at != from && at < list.len() && from < list.len() {
            let s = list.remove(at);
            list.insert(from, s);
            self.set_scopes(list, cx);
        }
        cx.notify();
        true
    }

    fn scope_drag(&mut self, y: Pixels, pressed: bool, cx: &mut Context<Self>) {
        let Some((from, _)) = self.settings_ui.file_colours.drag else { return };
        if !pressed {
            self.settings_ui.file_colours.drag = None;
            return;
        }
        // A select's list opened by the press is the pointer's now.
        if crate::ui::menu::is_open(cx) {
            return;
        }
        let n = self.scopes().len();
        let ui = crate::ui::Ui::get(cx);
        let Some(to) = (0..n)
            .find(|i| *i != from && ui.anchor(&format!("fc-row:{i}")).is_some_and(|b| y >= b.top() && y < b.bottom()))
        else {
            return;
        };
        let mut list = self.scopes();
        let s = list.remove(from);
        list.insert(to, s);
        self.settings_ui.file_colours.drag = Some((to, true));
        self.set_scopes(list, cx);
    }
}

fn fc_button(id: impl Into<ElementId>, label: impl Into<SharedString>, enabled: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .px(px(10.))
        .py(px(4.))
        .rounded(px(4.))
        .border_1()
        .border_color(theme::section_border())
        .bg(theme::panel_bg1())
        .text_color(theme::text_normal())
        .when(!enabled, |d| d.opacity(0.5))
        .when(enabled, |d| d.cursor_pointer().hover(|d| d.bg(theme::hover_row())))
        .child(label.into())
}

fn count_text(changed: Option<usize>, repo: Option<usize>) -> String {
    match (changed, repo) {
        (Some(c), Some(r)) => format!("{c} changed · {r} in repo"),
        _ => String::new(),
    }
}

fn chips(this: &mut GitVolt, scope: &Value, open: bool, window: &Window, cx: &mut Context<GitVolt>) -> AnyElement {
    let id = scope["id"].as_str().unwrap_or_default().to_string();
    let patterns: Vec<String> = scope["patterns"]
        .as_array()
        .map_or(Vec::new(), |p| p.iter().filter_map(|x| x.as_str().map(str::to_string)).collect());
    let at = this.settings_ui.file_colours.chip.clone().filter(|c| c.0 == id).map(|c| c.1);
    let mut row = div().flex().flex_1().min_w_0().flex_wrap().items_center().gap(px(6.));
    let edit_field = |this: &mut GitVolt, i: Option<usize>, value: &str, window: &Window, cx: &mut Context<GitVolt>| {
        let key = format!("fc-chip:{id}:{i:?}");
        let (sid, plist) = (id.clone(), patterns.clone());
        let input = this.settings_field_reverting(
            &key,
            value,
            "",
            Rc::new(move |v, text, cx| {
                let t = text.trim().to_string();
                v.settings_ui.file_colours.chip = None;
                let mut list = plist.clone();
                match i {
                    None if !t.is_empty() && !list.contains(&t) => list.push(t),
                    None => return cx.notify(),
                    Some(n) if t.is_empty() => {
                        list.remove(n);
                    }
                    Some(n) if t != list[n] && !list.contains(&t) => list[n] = t,
                    Some(_) => return cx.notify(),
                }
                v.change_scope(&sid, move |s| s["patterns"] = json!(list), cx);
            }),
            Some(Rc::new(|v, cx| {
                v.settings_ui.file_colours.chip = None;
                cx.notify();
            })),
            window,
            cx,
        );
        let f = input.read(cx).focus.clone();
        if !f.contains_focused(window, cx) && this.focus_next_frame.is_none() {
            // Typing replaces the pattern (`FieldInput`'s `autoFocus`).
            input.update(cx, |i, cx| i.select_all_text(cx));
            this.focus_next_frame = Some(f);
        }
        div()
            .flex()
            .flex_none()
            .w(px(140.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(input_box(ElementId::Name(key.into()), input, false, window, cx).h(px(22.)))
    };
    for (i, p) in patterns.iter().enumerate() {
        if open && at == Some(Some(i)) {
            row = row.child(edit_field(this, Some(i), p, window, cx));
            continue;
        }
        let valid = super::compile(p).is_some();
        let (sid, sid2, plist) = (id.clone(), id.clone(), patterns.clone());
        let chip = div()
            .id(ElementId::Name(format!("fc-chip-{id}-{i}").into()))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .px(px(6.))
            .py(px(1.))
            .text_size(px(12.))
            .rounded(px(3.))
            .bg(theme::app_bg())
            .border_1()
            .border_color(if valid { theme::section_border() } else { theme::status_deleted() })
            .text_color(theme::text_normal());
        row = row.child(crate::ui::tooltip::tip(
            if valid { "" } else { "Not a valid pattern" },
            if open {
                chip.child(
                    div()
                        .id(ElementId::Name(format!("fc-chip-text-{id}-{i}").into()))
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.settings_ui.file_colours.chip = Some((sid.clone(), Some(i)));
                            cx.notify();
                        }))
                        .font_family(crate::app::MONO_FONT)
                        .child(p.clone()),
                )
                .child(
                    div()
                        .id(ElementId::Name(format!("fc-chip-x-{id}-{i}").into()))
                        .text_size(px(10.))
                        .text_color(theme::text_secondary())
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .hover(|d| d.text_color(theme::text_selected()))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            let mut list = plist.clone();
                            list.remove(i);
                            v.change_scope(&sid2, move |s| s["patterns"] = json!(list), cx);
                        }))
                        .child("✕"),
                )
            } else {
                chip.font_family("monospace").child(p.clone())
            },
        ));
    }
    if open {
        if at == Some(None) {
            row = row.child(edit_field(this, None, "", window, cx));
        } else {
            let sid = id.clone();
            row = row.child(crate::ui::anchor(
                format!("fc-add-pattern:{id}"),
                div()
                    .id(ElementId::Name(format!("fc-add-{id}").into()))
                    .text_color(theme::link())
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.settings_ui.file_colours.chip = Some((sid.clone(), None));
                        cx.notify();
                    }))
                    .child("+ pattern"),
            ));
        }
    }
    row.into_any_element()
}

fn tint_swatches(this: &mut GitVolt, scope: &Value, cx: &mut Context<GitVolt>) -> AnyElement {
    let id = scope["id"].as_str().unwrap_or_default().to_string();
    let value = scope["tint"].as_str().unwrap_or_default().to_string();
    let mut row = div().flex().items_center().gap(px(6.));
    for (name, hex) in super::TINT_PRESETS {
        let (sid, sid2, weak) = (id.clone(), id.clone(), cx.weak_entity());
        let on = value == name;
        let stop = this.settings_stop(&format!("fc-tint:{id}:{name}"), cx);
        row = row.child(crate::ui::tooltip::tip(
            name,
            crate::ui::anchor(
                format!("fc-tint:{id}:{name}"),
                crate::ui::controls::tabbable(
                    div()
                        .id(ElementId::Name(format!("fc-tint-{id}-{name}").into()))
                        .size(px(20.))
                        .rounded(px(4.))
                        .border_2()
                        .border_color(if on { theme::text_selected() } else { transparent_black() })
                        .bg(Col::of_hex(hex).hsla())
                        .cursor_pointer()
                        .on_click(cx.listener(move |v, _, _, cx| {
                            let sid = sid.clone();
                            v.change_scope(&sid, move |s| s["tint"] = json!(name), cx);
                        })),
                    &stop,
                    move |_, cx| {
                        let sid = sid2.clone();
                        weak.update(cx, |v, cx| v.change_scope(&sid, move |s| s["tint"] = json!(name), cx)).ok();
                    },
                ),
            ),
        ));
    }
    let custom = !super::TINT_PRESETS.iter().any(|(n, _)| *n == value);
    let hex = super::tint_hex(&value).map_or("#8b949e".to_string(), |h| Col::of_hex(h).css());
    let weak = cx.weak_entity();
    let sid = id.clone();
    let swatch = colour::swatch(
        format!("fc-custom:{id}"),
        &hex,
        "Custom colour",
        false,
        20.,
        Rc::new(|_, _, _| {}),
        Rc::new(move |v, _, cx| {
            let (v, sid) = (v.to_lowercase(), sid.clone());
            weak.update(cx, |t, cx| t.change_scope(&sid, move |s| s["tint"] = json!(v), cx)).ok();
        }),
        Rc::new(|_, _| {}),
        cx,
    );
    row.child(
        div()
            .relative()
            .flex()
            .when(custom, |d| d.rounded(px(4.)).border_2().border_color(theme::text_selected()))
            .child(swatch)
            .when(!custom, |d| {
                d.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text_selected())
                        .child("+"),
                )
            }),
    )
    .into_any_element()
}

fn scope_row(
    this: &mut GitVolt,
    i: usize,
    scope: &Value,
    counts: (Option<usize>, Option<usize>),
    window: &Window,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    let id = scope["id"].as_str().unwrap_or_default().to_string();
    let name = scope["name"].as_str().unwrap_or_default().to_string();
    let open = this.settings_ui.file_colours.open.as_deref() == Some(id.as_str());
    let dot = scope["tint"].as_str().and_then(super::tint_hex).map(|h| Col::of_hex(h).hsla());
    let chips_el = chips(this, scope, open, window, cx);
    // A click anywhere on the row but its buttons and fields opens or closes it (`.fc-row-main`): they keep their press.
    let toggle = {
        let id = id.clone();
        cx.listener(move |v: &mut GitVolt, _: &ClickEvent, _: &mut Window, cx: &mut Context<GitVolt>| {
            let page = &mut v.settings_ui.file_colours;
            if std::mem::take(&mut page.swallow_click) {
                return;
            }
            page.open = if page.open.as_deref() == Some(id.as_str()) { None } else { Some(id.clone()) };
            page.chip = None;
            cx.notify();
        })
    };
    let grip = this.settings_stop(&format!("fc-handle:{id}"), cx);
    let name_el: AnyElement = if open {
        let key = format!("fc-name:{id}");
        let (sid, was) = (id.clone(), name.clone());
        let input = this.settings_field_reverting(
            &key,
            &name,
            "",
            Rc::new(move |v, text, cx| {
                let n = text.trim().to_string();
                if !n.is_empty() && n != was {
                    v.change_scope(&sid, move |s| s["name"] = json!(n), cx);
                }
            }),
            None,
            window,
            cx,
        );
        div()
            .flex()
            .flex_none()
            .w(px(140.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(input_box(ElementId::Name(key.into()), input, false, window, cx).h(px(22.)))
            .into_any_element()
    } else {
        crate::ui::anchor(
            format!("fc-name:{name}"),
            div()
                .id(ElementId::Name(format!("fc-name-{id}").into()))
                .flex_none()
                .w(px(140.))
                .truncate()
                .py(px(2.))
                .text_color(theme::text_selected())
                .cursor_pointer()
                // A button in the web's row: its press opens the scope, it doesn't drag it.
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                .child(name.clone()),
        )
        .into_any_element()
    };
    let (del_id, del_name) = (id.clone(), name.clone());
    let del_key: SharedString = format!("fc-del:{name}").into();
    let dk = del_key.clone();
    let delete = crate::ui::tooltip::tip(
        format!("Delete {name}"),
        crate::ui::anchor(
            del_key,
            div()
                .id(ElementId::Name(format!("fc-x-{id}").into()))
                .flex()
                .flex_none()
                .size(px(20.))
                .items_center()
                .justify_center()
                .rounded(px(3.))
                .text_color(theme::text_secondary())
                .cursor_pointer()
                .hover(|d| d.bg(theme::hover_row()).text_color(theme::text_selected()))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |_, _, window, cx| {
                    let (weak, id, name) = (cx.weak_entity(), del_id.clone(), del_name.clone());
                    let req = arm::ArmRequest {
                        body: "Its files stop being coloured.".into(),
                        ..arm::ArmRequest::danger(
                            format!("Delete {name}"),
                            format!("Delete {name}?"),
                            format!("Delete {name}"),
                        )
                    };
                    arm::request(
                        req,
                        arm::Origin::control(dk.clone()),
                        move |answer, _, cx| {
                            if answer.ok {
                                let id = id.clone();
                                weak.update(cx, |v, cx| {
                                    let list: Vec<Value> =
                                        v.scopes().into_iter().filter(|s| s["id"] != id.as_str()).collect();
                                    v.set_scopes(list, cx);
                                })
                                .ok();
                            }
                        },
                        window,
                        cx,
                    );
                }))
                .child("✕"),
        ),
    );
    let dragging = this.settings_ui.file_colours.drag.is_some_and(|d| d.0 == i && d.1);
    let collapsed = scope["startCollapsed"] == true;
    let mut row = div()
        .flex()
        .flex_col()
        .when(i > 0, |d| d.border_t_1().border_color(theme::section_border()))
        .when(dragging, |d| d.bg(theme::selected_row()))
        // A press anywhere on it but its buttons and fields drags it, as its grip does (`useSortable`'s item).
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |v, _, window, cx| {
                if !window.default_prevented() && !crate::ui::menu::is_open(cx) {
                    v.start_scope_drag(i);
                }
            }),
        )
        // Alt+↑/↓ anywhere in it moves it, and the keyboard goes to its grip at its new place.
        .on_key_down(cx.listener({
            let id = id.clone();
            move |v, e: &KeyDownEvent, window, cx| {
                let Some(step) = crate::settings::frame::reorder_step(e, true) else { return };
                cx.stop_propagation();
                v.move_scope(i, step, &id, window, cx);
            }
        }))
        .child(
            div()
                .id(ElementId::Name(format!("fc-main-{id}").into()))
                .flex()
                .items_center()
                .gap(px(10.))
                .px(px(10.))
                .py(px(8.))
                .min_h(px(28.))
                .on_click(toggle)
                .child(crate::ui::tooltip::tip(
                    format!("Reorder {name}"),
                    crate::settings::frame::focus_ring(
                        div()
                            .id(ElementId::Name(format!("fc-handle-{id}").into()))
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
                                    v.start_scope_drag(i);
                                }),
                            )
                            .child(icon("grip-vertical", 14., theme::text_secondary())),
                        &grip,
                        3.,
                        window,
                    ),
                ))
                .child(div().flex_none().size(px(18.)).rounded(px(4.)).when_some(dot, |d, c| d.bg(c)))
                .child(name_el)
                .child(chips_el)
                .when(collapsed, |d| {
                    d.child(
                        div()
                            .flex_none()
                            .text_size(px(11.))
                            .text_color(theme::text_secondary())
                            .child("starts collapsed"),
                    )
                })
                .child(
                    div()
                        .flex_none()
                        .min_w(px(150.))
                        .flex()
                        .justify_end()
                        .text_size(px(12.))
                        .text_color(theme::text_secondary())
                        .child(count_text(counts.0, counts.1)),
                )
                .child(delete),
        );
    if open {
        let sid = id.clone();
        let tints = tint_swatches(this, scope, cx);
        let collapse_stop = this.settings_stop(&format!("fc-collapsed:{id}"), cx);
        row = row.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(14.))
                .pr(px(10.))
                .pb(px(10.))
                .pl(px(58.))
                .child(div().text_color(theme::text_secondary()).child("Colour"))
                .child(tints)
                .child(crate::ui::anchor(
                    format!("fc-collapsed:{id}"),
                    crate::ui::controls::switch(
                        ElementId::Name(format!("fc-collapsed-{id}").into()),
                        collapsed,
                        "Folders start collapsed in tree view",
                        None,
                        false,
                        Some(&collapse_stop),
                        {
                            let weak = cx.weak_entity();
                            move |on, _, cx| {
                                let sid = sid.clone();
                                weak.update(cx, |v, cx| {
                                    v.change_scope(&sid, move |s| s["startCollapsed"] = json!(on), cx)
                                })
                                .ok();
                            }
                        },
                    ),
                )),
        );
    }
    crate::ui::anchor(format!("fc-row:{i}"), row).into_any_element()
}

fn add_strip(
    this: &mut GitVolt,
    dir: &str,
    scopes: &[Value],
    window: &Window,
    cx: &mut Context<GitVolt>,
) -> Option<AnyElement> {
    let add = this.settings_ui.file_colours.add.as_ref().filter(|a| a.dir == dir)?;
    let (input, via) = (add.pattern.clone(), add.via.clone());
    let t = add.target.min(scopes.len().saturating_sub(1));
    let typed = input.read(cx).text().trim().to_string();
    let enabled = !typed.is_empty();
    let files = this.settings_ui.file_colours.repo_files.as_ref().map(|f| f.1.clone());
    let (shadowed, recolours) = match &files {
        Some(paths) if enabled && !scopes.is_empty() => super::plan_add(scopes, t, &typed, paths),
        _ => (None, 0),
    };
    let weak = cx.weak_entity();
    let on_scope: crate::ui::controls::OnSelect<usize> = Rc::new(move |v, _, cx| {
        let v = *v;
        weak.update(cx, |this, cx| {
            if let Some(a) = this.settings_ui.file_colours.add.as_mut() {
                a.target = v;
            }
            cx.notify();
        })
        .ok();
    });
    let options: Vec<(usize, SharedString, Option<SharedString>)> = scopes
        .iter()
        .enumerate()
        .map(|(i, s)| (i, s["name"].as_str().unwrap_or_default().to_string().into(), None))
        .collect();
    let mut row = div()
        .flex()
        .items_center()
        .gap(px(8.))
        .child("Add")
        .child(div().flex().flex_none().w(px(220.)).child(input_box("fc-strip-pattern", input, false, window, cx)));
    if !scopes.is_empty() {
        let swatch = scopes[t]["tint"].as_str().and_then(super::tint_hex).map(|h| Col::of_hex(h).hsla());
        row = row.child("to").child(div().flex().flex_none().min_w(px(120.)).child(
            crate::ui::controls::select_swatched("setting:fc-strip-scope", t, Rc::new(options), swatch, on_scope, cx),
        ));
    }
    // Its buttons are Tab stops; Enter or Space presses the one the keyboard's on.
    type Run = Rc<dyn Fn(&mut Window, &mut App)>;
    let weak = cx.weak_entity();
    let add: Run = {
        let (w, dir, p) = (weak.clone(), dir.to_string(), typed.clone());
        Rc::new(move |_, cx| {
            w.update(cx, |this, cx| {
                this.add_colour_pattern(dir.clone(), Some(t), p.clone(), cx);
                this.close_add_strip(cx);
            })
            .ok();
        })
    };
    let create: Run = {
        let (w, dir, p) = (weak.clone(), dir.to_string(), typed.clone());
        Rc::new(move |_, cx| {
            w.update(cx, |this, cx| {
                this.add_colour_pattern(dir.clone(), None, p.clone(), cx);
                this.close_add_strip(cx);
                // Its colour and options, open at once (`onCreated`).
                this.settings_ui.file_colours.open =
                    this.scopes().last().and_then(|s| s["id"].as_str().map(str::to_string));
            })
            .ok();
        })
    };
    let cancel: Run = Rc::new(move |_, cx| {
        weak.update(cx, |this, cx| this.close_add_strip(cx)).ok();
    });
    let stop = |this: &mut GitVolt, el: Stateful<Div>, key: &str, on: bool, run: Run, cx: &mut Context<GitVolt>| {
        if !on {
            return el;
        }
        let focus = this.settings_stop(key, cx);
        let r2 = run.clone();
        crate::ui::controls::tabbable(el.on_click(move |_, window, cx| run(window, cx)), &focus, move |window, cx| {
            r2(window, cx)
        })
    };
    row = row.child(div().flex_1());
    if !scopes.is_empty() {
        let button =
            crate::ui::controls::button("fc-strip-add", "Add", crate::ui::controls::ButtonKind::Primary, enabled);
        row = row.child(crate::ui::anchor("fc-strip-add", stop(this, button, "fc-strip-add", enabled, add, cx)));
    }
    let new_scope = stop(this, fc_button("fc-strip-new", "New scope", enabled), "fc-strip-new", enabled, create, cx);
    let cancel = stop(this, fc_button("fc-strip-cancel", "Cancel", true), "fc-strip-cancel", true, cancel, cx);
    row = row.child(crate::ui::anchor("fc-strip-new", new_scope)).child(crate::ui::anchor("fc-strip-cancel", cancel));
    let warn = shadowed.and_then(|above| {
        let (higher, target) =
            (scopes.get(above)?["name"].as_str()?.to_string(), scopes.get(t)?["name"].as_str()?.to_string());
        let pattern = typed.clone();
        let label = format!(
            "Move {target} above {higher}{}",
            if recolours > 0 { format!(" (recolours {recolours} other files)") } else { String::new() }
        );
        Some(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .text_color(theme::text_normal())
                .child(format!("{higher} is higher in the list and also matches these files, so they'd stay {higher}."))
                .child(fc_button("fc-strip-move", label, true).on_click(cx.listener(move |this, _, _, cx| {
                    let mut list = this.scopes();
                    if t < list.len() {
                        if let Some(ps) = list[t]["patterns"].as_array_mut()
                            && !ps.iter().any(|x| x == &json!(pattern))
                        {
                            ps.push(json!(pattern));
                        }
                        let moved = list.remove(t);
                        list.insert(above, moved);
                        this.set_scopes(list, cx);
                    }
                    this.settings_ui.file_colours.add = None;
                }))),
        )
    });
    Some(
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .px(px(10.))
            .py(px(8.))
            .bg(theme::panel_bg())
            .border_1()
            .border_color(theme::blue())
            // Esc anywhere in it cancels it, not Settings.
            .on_action(cx.listener(|this, _: &crate::ui::modal::CloseModal, _, cx| this.close_add_strip(cx)))
            .rounded(px(6.))
            .child(row)
            .children(warn)
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(theme::text_secondary())
                    .child(format!("From the file list: {via}")),
            )
            .into_any_element(),
    )
}

pub(crate) fn body(this: &mut GitVolt, window: &mut Window, cx: &mut Context<GitVolt>) -> Vec<AnyElement> {
    let Some(dir) = this.scopes_dir() else {
        return vec![
            div()
                .mt(px(16.))
                .text_color(theme::text_secondary())
                .child("Open a repository to set its file colours.")
                .into_any_element(),
        ];
    };
    this.read_repo_files(cx);
    let scopes = this.scopes();
    let strip = add_strip(this, &dir, &scopes, window, cx);
    let matcher = super::Matcher::new(&json!(scopes));
    let counted = |paths: &[String]| -> Vec<usize> {
        let mut n = vec![0; scopes.len()];
        for p in paths {
            if let Ok(i) = usize::try_from(matcher.scope_of(p))
                && let Some(c) = n.get_mut(i)
            {
                *c += 1;
            }
        }
        n
    };
    let changed: Vec<String> = this
        .tabs
        .get(this.active)
        .and_then(|t| t.files.as_ref())
        .map_or(Vec::new(), |f| f.changes.iter().map(|c| c.path.to_string()).collect());
    let changed_n = counted(&changed);
    let repo_n = this.settings_ui.file_colours.repo_files.as_ref().map(|(_, f)| counted(f));
    let mut page = div().flex().flex_col().gap(px(12.)).mt(px(16.)).children(strip);
    if scopes.is_empty() {
        let mut row = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .p(px(12.))
            .bg(theme::panel_bg())
            .border_1()
            .border_color(theme::section_border())
            .rounded(px(6.))
            .child(div().text_color(theme::text_secondary()).child("No scopes yet. Start from one:"));
        for (i, (name, tint, patterns, collapsed)) in STARTERS.iter().enumerate() {
            row = row.child(crate::ui::anchor(format!("fc-starter:{name}"), fc_button(("fc-starter", i), *name, true).on_click(cx.listener(move |v, _, _, cx| {
                let mut list = v.scopes();
                list.push(json!({ "id": new_scope_id(), "name": name, "tint": tint, "patterns": patterns, "startCollapsed": collapsed }));
                v.set_scopes(list, cx);
            }))));
        }
        page = page.child(row);
    } else {
        let mut list = div()
            .flex()
            .flex_col()
            .bg(theme::panel_bg())
            .border_1()
            .border_color(theme::section_border())
            .rounded(px(6.));
        for (i, s) in scopes.iter().enumerate() {
            list = list.child(scope_row(this, i, s, (Some(changed_n[i]), repo_n.as_ref().map(|r| r[i])), window, cx));
        }
        page = page.child(
            list.on_mouse_move(cx.listener(|v, e: &MouseMoveEvent, _, cx| {
                v.scope_drag(e.position.y, e.pressed_button == Some(MouseButton::Left), cx)
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|v, _, _, _| v.settings_ui.file_colours.drag = None)),
        );
    }
    let new_scope = |v: &mut GitVolt, cx: &mut Context<GitVolt>| {
        let list = v.scopes();
        let tint = super::next_tint(&list);
        let taken: Vec<String> = list.iter().filter_map(|s| s["name"].as_str().map(str::to_string)).collect();
        let id = new_scope_id();
        let mut next = list;
        next.push(json!({ "id": id, "name": crate::settings::themes::unique_name("New scope", &taken), "tint": tint, "patterns": [], "startCollapsed": false }));
        v.settings_ui.file_colours.open = Some(id);
        v.set_scopes(next, cx);
    };
    let new_focus = this.settings_stop("fc-new", cx);
    let weak = cx.weak_entity();
    let new_link = div()
        .id("fc-new")
        .role(Role::Button)
        .flex_none()
        .w_auto()
        .py(px(2.))
        .text_color(theme::link())
        .cursor_pointer()
        .on_click(cx.listener(move |v, _, _, cx| new_scope(v, cx)))
        .child("+ New scope");
    let new_link = crate::ui::controls::tabbable_bare(new_link, &new_focus, move |_, cx| {
        weak.update(cx, |v, cx| new_scope(v, cx)).ok();
    });
    page =
        page.child(crate::ui::anchor("fc-new", crate::settings::frame::focus_ring(new_link, &new_focus, 2., window)));
    // Try a path.
    let weak = cx.weak_entity();
    let try_input = this.settings_field(
        "fc-try",
        "",
        "Try a path, e.g. src/api/user.test.ts",
        Rc::new(|_, _, _| {}),
        Some(Rc::new(|_, _, cx| cx.notify())),
        window,
        cx,
    );
    let _ = weak;
    let path = try_input.read(cx).text().trim().to_string();
    let answer = if path.is_empty() {
        String::new()
    } else {
        match matcher.explain(&path).and_then(|(i, pat)| Some((scopes.get(i)?, pat))) {
            Some((s, pat)) => {
                let at = s["patterns"]
                    .as_array()
                    .and_then(|p| p.iter().position(|x| x.as_str() == Some(pat.as_str())))
                    .map_or(0, |n| n + 1);
                format!("→ {} (pattern {at}, {pat})", s["name"].as_str().unwrap_or_default())
            }
            None => "→ No scope".to_string(),
        }
    };
    page =
        page.child(div().child(input_box("fc-try-box", try_input, false, window, cx)).child(
            div().min_h(px(18.)).pt(px(4.)).text_size(px(12.)).text_color(theme::text_secondary()).child(answer),
        ));
    // Share.
    let others: Vec<(String, usize, Vec<Value>)> = this.profile["fileColours"].as_object().map_or(Vec::new(), |m| {
        m.iter()
            .filter(|(d, l)| **d != dir && l.as_array().is_some_and(|x| !x.is_empty()))
            .map(|(d, l)| (d.clone(), l.as_array().map_or(0, Vec::len), l.as_array().cloned().unwrap_or_default()))
            .collect()
    });
    let has = !scopes.is_empty();
    let copy_list = scopes.clone();
    let others_empty = others.is_empty();
    let share = div()
        .flex()
        .flex_wrap()
        .gap(px(8.))
        .child(crate::ui::anchor(
            "fc-copy",
            fc_button("fc-copy", "Copy as JSON", has).when(has, |d| {
                d.on_click(cx.listener(move |_, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(scopes_to_json(&copy_list)));
                    toast::show(format!("Copied {}", plural(copy_list.len())), cx);
                }))
            }),
        ))
        .child(crate::ui::anchor(
            "fc-paste",
            fc_button("fc-paste", "Paste scopes", true).on_click(cx.listener(|v, _, _, cx| {
                if let Some(text) = crate::settings::clipboard_text(cx) {
                    v.paste_file_colours(&text, cx);
                }
            })),
        ))
        .child(crate::ui::tooltip::tip(
            if others_empty { "No other repository has scopes" } else { "" },
            crate::ui::anchor(
                "fc-from",
                fc_button("fc-from", "Copy from another repository…", !others_empty).when(!others_empty, |d| {
                    d.on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |_, _, window, cx| {
                            cx.stop_propagation();
                            let weak = cx.weak_entity();
                            let rows: Vec<MenuRow> = others
                                .iter()
                                .map(|(d, n, list)| {
                                    let (weak, list, n) = (weak.clone(), list.clone(), *n);
                                    MenuRow::action(
                                        format!("fc.from.{d}"),
                                        format!("{} ({})", repo_label(d), plural(n)),
                                        "check",
                                        format!("Add {}'s scopes to this repository", repo_label(d)),
                                        move |_, cx| {
                                            let list = list.clone();
                                            weak.update(cx, |v, cx| {
                                                let next = append_scopes(&v.scopes(), &list);
                                                v.set_scopes(next, cx);
                                                toast::show(format!("Added {}", plural(n)), cx);
                                            })
                                            .ok();
                                        },
                                    )
                                })
                                .collect();
                            menu::open_below(
                                "fc-from",
                                rows,
                                OpenOptions {
                                    label: Some("Copy from another repository".into()),
                                    ..Default::default()
                                },
                                window,
                                cx,
                            );
                        }),
                    )
                }),
            ),
        ));
    vec![page.child(share).into_any_element()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn scopes_go_out_as_json_and_come_back_checked() {
        let s =
            vec![json!({ "id": "x", "name": "Tests", "tint": "green", "patterns": ["*.rs"], "startCollapsed": true })];
        let text = scopes_to_json(&s);
        assert!(text.starts_with("{\n  \"gitvolt\": \"file-colours\""), "{text}");
        let back = parse_scopes(&text).unwrap();
        assert_eq!(back[0]["name"], "Tests");
        assert_eq!(back[0]["startCollapsed"], true);
        assert_eq!(parse_scopes("{\"gitvolt\":\"theme\",\"version\":1}"), None);
        let odd = parse_scopes("{\"gitvolt\":\"file-colours\",\"version\":1,\"scopes\":[{\"name\":\"\",\"patterns\":[\"a\"]},{\"name\":\"b\",\"tint\":\"nope\",\"patterns\":[\" c \",\"\"]}]}").unwrap();
        assert_eq!(odd.len(), 1);
        assert_eq!(odd[0]["tint"], "gray");
        assert_eq!(odd[0]["patterns"], json!(["c"]));
        let many: Vec<Value> = (0..200)
            .map(|i| json!({ "name": format!("Scope {i}"), "patterns": [format!("{}/**", "x".repeat(400))] }))
            .collect();
        let big = scopes_to_json(&many);
        assert!(big.len() > 65_536);
        assert_eq!(parse_scopes(&big).map(|s| s.len()), Some(200), "up to 1 MB");
    }

    #[test]
    fn appended_scopes_get_free_names_and_new_ids() {
        let s = vec![json!({ "id": "x", "name": "Tests" })];
        let out = append_scopes(&s, &[json!({ "name": "Tests", "tint": "blue", "patterns": ["a"] })]);
        assert_eq!(out[1]["name"], "Tests (2)");
        assert_ne!(out[1]["id"], "x");
    }

    #[test]
    fn a_repositorys_label_is_its_folder() {
        assert_eq!(repo_label("/h/orbital/.git"), "orbital");
        assert_eq!(repo_label("/srv/orbital.git"), "orbital");
        assert_eq!(repo_label("/h/orbital/"), "orbital");
    }

    fn two() -> Value {
        json!({ "fileColours": { "/fixture/.git": [
            { "id": "s-a", "name": "Tests", "tint": "green", "patterns": ["*.snap"], "startCollapsed": false },
            { "id": "s-b", "name": "Docs", "tint": "blue", "patterns": ["*.md"], "startCollapsed": false },
        ] } })
    }

    fn names(window: &WindowHandle<GitVolt>, cx: &mut VisualTestContext) -> Vec<String> {
        window
            .read_with(cx, |v, _| v.scopes().iter().map(|s| s["name"].as_str().unwrap().to_string()).collect())
            .unwrap()
    }

    fn open_id(window: &WindowHandle<GitVolt>, cx: &mut VisualTestContext) -> Option<String> {
        window.read_with(cx, |v, _| v.settings_ui.file_colours.open.clone()).unwrap()
    }

    #[gpui::test]
    fn a_chip_being_edited_has_its_pattern_selected_so_typing_replaces_it(cx: &mut TestAppContext) {
        use crate::settings::test_support::open_on;
        let (window, mut cx, _rt) = open_on("file-colours", json!({}), two(), cx);
        window
            .update(&mut cx, |v, _, cx| {
                v.settings_ui.file_colours.open = Some("s-a".into());
                v.settings_ui.file_colours.chip = Some(("s-a".into(), Some(0)));
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        // The frame after the one that drew the field gives it the keyboard.
        window.update(&mut cx, |_, _, cx| cx.notify()).unwrap();
        cx.run_until_parked();
        cx.simulate_input("*.png");
        cx.simulate_keystrokes("enter");
        let patterns = window.read_with(&cx, |v, _| v.scopes()[0]["patterns"].clone()).unwrap();
        assert_eq!(patterns, json!(["*.png"]));
    }

    #[gpui::test]
    fn a_click_on_the_row_away_from_its_buttons_opens_and_closes_it(cx: &mut TestAppContext) {
        use crate::settings::test_support::open_on;
        let (window, mut cx, _rt) = open_on("file-colours", json!({}), two(), cx);
        let row = cx.update(|_, cx| crate::ui::Ui::get(cx).anchor("fc-row:0")).expect("drawn");
        // The counts' place, left of ✕.
        let at = point(row.right() - px(80.), row.top() + px(18.));
        cx.simulate_click(at, Modifiers::none());
        assert_eq!(open_id(&window, &mut cx).as_deref(), Some("s-a"));
        cx.simulate_click(at, Modifiers::none());
        assert_eq!(open_id(&window, &mut cx), None, "open, its name's a field: the row still closes it");
    }

    #[gpui::test]
    fn a_scope_drags_from_anywhere_on_its_row_and_esc_puts_it_back(cx: &mut TestAppContext) {
        use crate::settings::test_support::open_on;
        let (window, mut cx, _rt) = open_on("file-colours", json!({}), two(), cx);
        let drag = |cx: &mut VisualTestContext, esc: bool| {
            let row = |i: usize, cx: &mut VisualTestContext| {
                let b = cx.update(|_, cx| crate::ui::Ui::get(cx).anchor(&format!("fc-row:{i}"))).expect("drawn");
                point(b.right() - px(80.), b.top() + px(18.))
            };
            let (from, to) = (row(0, cx), row(1, cx));
            cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
            cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
            if esc {
                cx.simulate_keystrokes("escape");
            }
            cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        };
        drag(&mut cx, false);
        assert_eq!(names(&window, &mut cx), ["Docs", "Tests"]);
        assert_eq!(open_id(&window, &mut cx), None, "the release doesn't open it");
        drag(&mut cx, true);
        assert_eq!(names(&window, &mut cx), ["Docs", "Tests"], "Esc puts it back");
        assert_eq!(open_id(&window, &mut cx), None);
        assert!(window.read_with(&cx, |v, _| v.settings_ui.open).unwrap(), "Settings stays open");
    }

    #[gpui::test]
    fn alt_and_an_arrow_moves_a_scope_and_its_grip_keeps_the_keyboard(cx: &mut TestAppContext) {
        use crate::settings::test_support::{focus_stop, open_on, stop_focused};
        let (window, mut cx, _rt) = open_on("file-colours", json!({}), two(), cx);
        focus_stop(&window, "fc-handle:s-a", &mut cx);
        cx.simulate_keystrokes("alt-down");
        assert_eq!(names(&window, &mut cx), ["Docs", "Tests"]);
        assert!(stop_focused(&window, "fc-handle:s-a", &mut cx));
        cx.simulate_keystrokes("alt-up");
        assert_eq!(names(&window, &mut cx), ["Tests", "Docs"]);
    }

    #[gpui::test]
    fn the_add_strip_starts_on_add_esc_cancels_it_and_a_new_scope_opens(cx: &mut TestAppContext) {
        use crate::settings::test_support::{open_on, stop_focused};
        let (window, mut cx, _rt) = open_on("file-colours", json!({}), two(), cx);
        let ask = |window: &WindowHandle<GitVolt>, cx: &mut VisualTestContext| {
            window
                .update(cx, |v, window, cx| {
                    v.request_colour_pattern("*.lock".into(), "Colour *.lock".into(), window, cx)
                })
                .unwrap();
            cx.run_until_parked();
        };
        let strip =
            |cx: &mut VisualTestContext| window.read_with(cx, |v, _| v.settings_ui.file_colours.add.is_some()).unwrap();
        ask(&window, &mut cx);
        assert!(stop_focused(&window, "fc-strip-add", &mut cx), "Add has the keyboard");
        cx.simulate_keystrokes("escape");
        assert!(!strip(&mut cx));
        assert!(window.read_with(&cx, |v, _| v.settings_ui.open).unwrap(), "Settings stays open");
        ask(&window, &mut cx);
        let new = cx.update(|_, cx| crate::ui::Ui::get(cx).anchor("fc-strip-new")).expect("drawn");
        cx.simulate_click(new.center(), Modifiers::none());
        assert!(!strip(&mut cx));
        assert_eq!(names(&window, &mut cx).len(), 3);
        let last = window.read_with(&cx, |v, _| v.scopes()[2]["id"].as_str().unwrap().to_string()).unwrap();
        assert_eq!(open_id(&window, &mut cx), Some(last), "its editor's open");
    }
}
