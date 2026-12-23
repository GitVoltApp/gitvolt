//! Branch presets and Hide (`ui/src/presets/`, `ui/src/graph/reveal/`): the button beside the sidebar's filter, what a graph
//! request carries for the current preset, hiding by hand (a branch, a tag, a folder; on a built-in, in the repository's
//! Custom), the ⋮ rows' reveal panel and the hidden list. The presets live in the settings and the profile; "Edit presets…"
//! opens Settings' Branch presets page (`settings_page`).

mod actions;
mod reveal;
pub(crate) mod settings_page;

use crate::app::{GitVolt, Tab, icon};
use crate::model::{Chip, Ghost, RowView};
use crate::theme;
use crate::ui::tooltip::tip;
use gpui::prelude::*;
use gpui::*;
use serde_json::{Value, json};
use std::rc::Rc;

pub(crate) use reveal::reveal_panel;

const ALL_ID: &str = "all";
const CUSTOM_ID: &str = "custom";
/// The rest of a ⋮ row opens its panel after this long.
const REVEAL_HOVER_MS: u64 = 400;
/// Above the row only when the title and this many rows (fewer for a shorter run) fit there.
const REVEAL_MIN_ROWS: f32 = 8.;

pub(crate) fn no_repo() -> Value {
    json!({ "pin": null, "columns": null, "hiddenColumns": [], "sidebarSort": {}, "collapsed": [], "editor": null, "mrFilter": null, "forgeTargetRemote": null, "forkTrunkNoticeDismissed": false })
}

fn builtin_presets() -> Vec<Value> {
    let builtin = |id: &str, name: &str, color: &str, rules: Value, otherwise: &str, ghost: bool| json!({ "id": id, "name": name, "color": color, "scope": "all", "rules": rules, "otherwise": otherwise, "foldMerged": false, "ghostLines": ghost, "ghostPicks": false, "inCycle": true });
    vec![
        builtin("all", "All", "gray", json!([]), "show", false),
        builtin(
            "all-collapsed",
            "All, collapsed",
            "cyan",
            json!([{ "action": "show", "matcher": { "kind": "trunk" } }, { "action": "show", "matcher": { "kind": "checkedOut" } }]),
            "collapse",
            true,
        ),
        builtin(
            "mine",
            "Mine",
            "green",
            json!([{ "action": "show", "matcher": { "kind": "trunk" } }, { "action": "show", "matcher": { "kind": "checkedOut" } }, { "action": "show", "matcher": { "kind": "commitsBy", "author": { "kind": "me" } } }]),
            "hide",
            true,
        ),
    ]
}

fn is_builtin(id: &str) -> bool {
    builtin_presets().iter().any(|b| b["id"] == id)
}

#[derive(Debug, Clone, PartialEq)]
struct PresetEntry {
    preset: Value,
    /// `builtin`, `all` or `repo`.
    group: &'static str,
    in_cycle: bool,
    read_only: bool,
}

impl PresetEntry {
    pub(crate) fn id(&self) -> &str {
        self.preset["id"].as_str().unwrap_or_default()
    }

    pub(crate) fn name(&self) -> &str {
        self.preset["name"].as_str().unwrap_or_default()
    }
}

/// The built-ins in the settings' order, the presets for all repositories, this repository's, then its Custom (web: `presetList`).
fn preset_list(settings: &Value, repo: &Value) -> Vec<PresetEntry> {
    let all = builtin_presets();
    let mut out = Vec::new();
    let slots = settings["builtinPresets"].as_array().cloned().unwrap_or_default();
    for s in &slots {
        if let Some(b) = all.iter().find(|b| b["id"] == s["id"]) {
            out.push(PresetEntry {
                preset: b.clone(),
                group: "builtin",
                in_cycle: s["inCycle"] != false,
                read_only: true,
            });
        }
    }
    for b in &all {
        if !slots.iter().any(|s| s["id"] == b["id"]) {
            out.push(PresetEntry { preset: b.clone(), group: "builtin", in_cycle: true, read_only: true });
        }
    }
    let own = |p: &Value, group: &'static str| PresetEntry {
        preset: p.clone(),
        group,
        in_cycle: p["inCycle"] != false,
        read_only: false,
    };
    out.extend(settings["branchPresets"].as_array().map_or(&[][..], Vec::as_slice).iter().map(|p| own(p, "all")));
    out.extend(repo["branchPresets"].as_array().map_or(&[][..], Vec::as_slice).iter().map(|p| own(p, "repo")));
    if repo["customPreset"].is_object() {
        out.push(own(&repo["customPreset"], "repo"));
    }
    out
}

/// All when it names none, or one that's gone (web: `currentPreset`).
fn current_preset<'a>(list: &'a [PresetEntry], repo: &Value) -> &'a PresetEntry {
    let id = repo["branchPreset"].as_str().unwrap_or(ALL_ID);
    list.iter().find(|e| e.id() == id).or_else(|| list.iter().find(|e| e.id() == ALL_ID)).expect("All is always listed")
}

/// The ticked preset after `current` in list order, wrapping (web: `nextInCycle`).
fn next_in_cycle<'a>(list: &'a [PresetEntry], current: &str) -> Option<&'a PresetEntry> {
    let at = list.iter().position(|e| e.id() == current).unwrap_or(0);
    (1..=list.len()).map(|i| &list[(at + i) % list.len()]).find(|e| e.in_cycle && e.id() != current)
}

/// What a graph request carries: nothing for All, so its graph is the plain one (web: `viewSpecOf`).
fn view_spec_of(entry: &PresetEntry, repo: &Value, expanded: &[String], placement: &Value) -> Option<Value> {
    let p = &entry.preset;
    if entry.id() == ALL_ID {
        return None;
    }
    let picks = &repo["branchPicks"][entry.id()];
    Some(json!({
        "rules": p["rules"], "otherwise": p["otherwise"],
        "picks": if picks.is_object() { picks.clone() } else { json!({ "shown": [], "hidden": [] }) },
        "foldMerged": p["foldMerged"], "ghostLines": p["ghostLines"], "ghostPicks": p["ghostPicks"],
        "trunkPatterns": repo.get("trunkPatterns").filter(|t| t.is_array()).cloned().unwrap_or_else(|| json!([])),
        "expanded": expanded, "placement": if placement.is_null() { json!("hide") } else { placement.clone() },
    }))
}

fn strs(v: &Value) -> Vec<String> {
    v.as_array().map_or(Vec::new(), |a| a.iter().filter_map(|s| s.as_str().map(str::to_string)).collect())
}

/// Shown and hidden, as lists.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Picks {
    shown: Vec<String>,
    hidden: Vec<String>,
}

/// The nearest folder with a pick, from `folder` itself up, decides (web: `folderPickHides`).
fn folder_pick_hides(p: &Picks, folder: &str) -> bool {
    let mut end = folder.len();
    while end > 0 {
        let f = &folder[..end];
        if p.shown.iter().any(|x| x == f) {
            return false;
        }
        if p.hidden.iter().any(|x| x == f) {
            return true;
        }
        end = folder[..end - 1].rfind('/').map_or(0, |i| i + 1);
    }
    false
}

fn pick_one(old: &Picks, name: &str, show: bool) -> Picks {
    let without = |l: &[String]| l.iter().filter(|n| *n != name).cloned().collect::<Vec<_>>();
    if show {
        let mut shown = without(&old.shown);
        shown.push(name.to_string());
        return Picks { shown, hidden: without(&old.hidden) };
    }
    let mut rest = Picks { shown: without(&old.shown), hidden: without(&old.hidden) };
    let folder = &name[..name.rfind('/').map_or(0, |i| i + 1)];
    if !folder_pick_hides(&rest, folder) {
        rest.hidden.push(name.to_string());
    }
    rest
}

/// Hiding replaces every pick under the folder with the folder itself; showing drops the hidden picks under
/// it, and adds it to `shown` only when that can't bring it back another way (web: `folderEdit`).
fn folder_edit(old: &Picks, folder: &str, show: bool) -> Picks {
    let outside = |l: &[String]| l.iter().filter(|n| !n.starts_with(folder)).cloned().collect::<Vec<_>>();
    if !show {
        let mut rest = Picks { shown: outside(&old.shown), hidden: outside(&old.hidden) };
        if !folder_pick_hides(&rest, folder) {
            rest.hidden.push(folder.to_string());
        }
        return rest;
    }
    let hidden = outside(&old.hidden);
    let pin = hidden.len() == old.hidden.len()
        || folder_pick_hides(&Picks { shown: old.shown.clone(), hidden: hidden.clone() }, folder);
    if pin {
        let mut shown = outside(&old.shown);
        shown.push(folder.to_string());
        Picks { shown, hidden }
    } else {
        Picks { shown: old.shown.clone(), hidden }
    }
}

/// Changes the current preset's picks; on a read-only preset, switches to Custom (made from it if none) (web: `editPicks`).
fn edit_picks(settings: &Value, repo_in: &Value, tags: bool, edit: impl FnOnce(&Picks) -> Picks) -> Value {
    let mut repo = if repo_in.is_object() { repo_in.clone() } else { no_repo() };
    let list = preset_list(settings, &repo);
    let cur = current_preset(&list, &repo).clone();
    let mut id = cur.id().to_string();
    if cur.read_only {
        id = CUSTOM_ID.to_string();
        if !repo["customPreset"].is_object() {
            let mut custom = cur.preset.clone();
            custom["id"] = json!(CUSTOM_ID);
            custom["name"] = json!("Custom");
            custom["scope"] = json!("repo");
            custom["inCycle"] = json!(true);
            repo["customPreset"] = custom;
            if let Some(m) = repo["branchPicks"].as_object_mut() {
                m.remove(CUSTOM_ID);
            }
        }
        repo["branchPreset"] = json!(CUSTOM_ID);
    }
    if !repo["branchPicks"].is_object() {
        repo["branchPicks"] = json!({});
    }
    let old = repo["branchPicks"][&id].clone();
    let (s, h) = if tags { ("shownTags", "hiddenTags") } else { ("shown", "hidden") };
    let before = Picks { shown: strs(&old[s]), hidden: strs(&old[h]) };
    let after = edit(&before);
    let mut next = if old.is_object() { old } else { json!({ "shown": [], "hidden": [] }) };
    if tags {
        for (key, list) in [(s, &after.shown), (h, &after.hidden)] {
            if list.is_empty() {
                next.as_object_mut().map(|m| m.remove(key));
            } else {
                next[key] = json!(list);
            }
        }
    } else {
        next["shown"] = json!(after.shown);
        next["hidden"] = json!(after.hidden);
    }
    repo["branchPicks"][&id] = next;
    repo
}

/// The short branch name, remote prefix stripped. A tag or a detached HEAD has none (web: `unitNameOf`).
fn unit_name(c: &Chip) -> Option<String> {
    if c.tag {
        return None;
    }
    if c.local {
        return Some(c.name.to_string());
    }
    c.remotes.first().map(|(remote, full)| full.trim_start_matches(&format!("refs/remotes/{remote}/")).to_string())
}

/// The trunk's the view's; under All, the graph's pinned refs (web: `cannotHide`).
fn cannot_hide(view: Option<&Value>, name: &str, head: Option<&str>, pinned: &[String]) -> Option<&'static str> {
    let trunk = match view {
        Some(v) => strs(&v["trunk"]).iter().any(|t| t == name),
        None => pinned.iter().any(|r| {
            r == &format!("refs/heads/{name}")
                || r.strip_prefix("refs/remotes/").and_then(|x| x.split_once('/')).is_some_and(|x| x.1 == name)
        }),
    };
    if trunk {
        return Some("The trunk is always shown");
    }
    (head == Some(name)).then_some("Checked out: always shown")
}

/// `branchViewOf`'s state: `shown`, `hidden`, `collapsed`, `folded`.
fn branch_state(view: Option<&Value>, name: &str) -> Option<String> {
    view?["branches"].as_array()?.iter().find(|b| b["name"] == name)?["state"].as_str().map(str::to_string)
}

/// A collapsed run's own key unfolds its whole branch (web: `expandKeyOf`).
fn expand_key(key: &str) -> String {
    if key.starts_with("branch:")
        && let Some(i) = key.rfind('@')
        && matches!(key.len() - i - 1, 40 | 64)
        && key[i + 1..].chars().all(|c| c.is_ascii_hexdigit())
    {
        return key[..i].to_string();
    }
    key.to_string()
}

/// Above when the space above the row fits the title and min(count, 8) rows; a fold's always below (web: `revealPlacement`).
fn reveal_below(row_top: f32, view_top: f32, row_h: f32, count: f32, fold: bool) -> bool {
    fold || row_top - view_top < (1. + count.min(REVEAL_MIN_ROWS)) * row_h
}

/// The panel on one side of the row: rows and the title row, as many as fit, at least one (web: `panelBox`).
fn panel_box(below: bool, row_top: f32, view_top: f32, view_bottom: f32, row_h: f32, rows: f32) -> (f32, f32) {
    let room = if below { view_bottom - (row_top + row_h) } else { row_top - view_top };
    let fit = (room / row_h).floor() - 1.;
    let n = rows.min(fit).max(rows.min(1.));
    let height = (n + 1.) * row_h;
    (if below { row_top + row_h } else { row_top - height }, height)
}

/// The reveal key a graph row opens a panel for, its count, and whether it's a folded merge (web: `revealKeyOf`).
fn reveal_key(row: &RowView) -> Option<(&str, u32, bool)> {
    match (&row.collapsed, &row.fold) {
        (Some(c), _) => Some((&c.key, c.count, false)),
        (_, Some(f)) => Some((&f.key, f.count, true)),
        _ => None,
    }
}

/// Where a panel sits once fitted (its row, rows and the viewport's height then) and its box, in the graph's content.
type Fit = ((usize, usize, f32), (f32, f32));

/// An open reveal panel.
pub(crate) struct Reveal {
    key: String,
    row: usize,
    below: bool,
    pinned: bool,
    branch: String,
    count: u32,
    rows: Rc<Vec<RowView>>,
    tags: Vec<(u32, String)>,
    list: UniformListScrollHandle,
    /// Fitted to the viewport as it was when it opened: scrolling the graph moves it with its row, never resizes it.
    fit: std::cell::Cell<Option<Fit>>,
}

impl Reveal {
    /// The row it's open on.
    pub(crate) fn row(&self) -> usize {
        self.row
    }

    /// A new graph: it follows its key's row, or goes with it (web: `revealGraphChanged`). Whether it stays.
    pub(crate) fn follow(&mut self, rows: &[RowView]) -> bool {
        let at = |i: usize| rows.get(i).and_then(reveal_key).is_some_and(|k| k.0 == self.key);
        match if at(self.row) { Some(self.row) } else { (0..rows.len()).find(|i| at(*i)) } {
            Some(i) => {
                self.row = i;
                true
            }
            None => false,
        }
    }

    /// For the real-input flows (`bench::start_debug_pipe`).
    pub(crate) fn dump(&self) -> Value {
        json!({ "row": self.row, "pinned": self.pinned, "branch": self.branch })
    }
}

impl Tab {
    pub(crate) fn repo_settings<'a>(&self, profile: &'a Value) -> &'a Value {
        &profile["repos"][self.settings_key().as_str()]
    }
}

/// A preset's colour; a name outside the palette shows gray (web: `presetColour`).
fn preset_colour(name: &str) -> Hsla {
    theme::tag_group(name)
}

/// After the summary of a commit hidden branches or tags fork from (web: `hiddenText`).
pub(crate) fn hidden_text(ghosts: &[Ghost]) -> (String, String) {
    let count = ghosts.len();
    let tags = ghosts.iter().filter(|g| g.tag).count();
    let what = if tags == 0 {
        if count == 1 { "branch" } else { "branches" }
    } else if tags == count {
        if count == 1 { "tag" } else { "tags" }
    } else {
        "branches and tags"
    };
    (format!("⋮ {count} hidden"), format!("{count} hidden {what} {} here", if count == 1 { "starts" } else { "start" }))
}

/// The preset button, right of the sidebar's filter: a click moves to the next preset in the cycle, ▾ lists them all. Its icon
/// carries the current preset's colour as a dot.
pub(crate) fn preset_button(this: &GitVolt, cx: &mut Context<GitVolt>) -> AnyElement {
    let Some((list, cur)) = this.preset_state() else { return div().into_any_element() };
    let next = next_in_cycle(&list, cur.id());
    let tooltip = format!(
        "Branches: {} · {}▾ all presets",
        cur.name(),
        next.map_or(String::new(), |n| format!("click for {} · ", n.name()))
    );
    let has_next = next.is_some();
    let colour = preset_colour(cur.preset["color"].as_str().unwrap_or("gray"));
    tip(
        tooltip,
        div()
            .flex()
            .flex_none()
            .h(px(24.))
            .bg(theme::app_bg())
            .border_1()
            .border_color(theme::section_border())
            .rounded(px(4.))
            .overflow_hidden()
            .child(crate::ui::anchor(
                "preset-main",
                div()
                    .id("preset-main")
                    .relative()
                    .flex()
                    .w(px(26.))
                    .h_full()
                    .items_center()
                    .justify_center()
                    .when(has_next, |d| d.cursor_pointer().hover(|d| d.bg(theme::hover_row())))
                    .when(!has_next, |d| d.opacity(0.6))
                    .on_click(cx.listener(|this, _, _, cx| this.cycle_preset(cx)))
                    .child(icon("git-fork", 13., theme::text_secondary()))
                    .child(
                        div()
                            .absolute()
                            .right(px(4.))
                            .bottom(px(4.))
                            .size(px(6.))
                            .rounded_full()
                            .bg(colour)
                            .border_1()
                            .border_color(theme::app_bg()),
                    ),
            ))
            .child(crate::ui::anchor(
                "preset-caret",
                div()
                    .id("preset-caret")
                    .flex()
                    .w(px(16.))
                    .h_full()
                    .items_center()
                    .justify_center()
                    .border_l_1()
                    .border_color(theme::section_border())
                    .cursor_pointer()
                    .hover(|d| d.bg(theme::hover_row()))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            this.open_preset_menu(window, cx);
                        }),
                    )
                    .child(icon("chevron-down", 11., theme::text_secondary())),
            )),
    )
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    fn p(shown: &[&str], hidden: &[&str]) -> Picks {
        let f = |a: &[&str]| a.iter().map(|s| s.to_string()).collect();
        Picks { shown: f(shown), hidden: f(hidden) }
    }

    #[test]
    fn all_is_there_and_the_cycle_wraps() {
        let list = preset_list(
            &json!({ "builtinPresets": [{ "id": "all", "inCycle": true }, { "id": "mine", "inCycle": false }] }),
            &Value::Null,
        );
        assert_eq!(list.iter().map(PresetEntry::id).collect::<Vec<_>>(), ["all", "mine", "all-collapsed"]);
        assert_eq!(current_preset(&list, &Value::Null).id(), "all");
        assert_eq!(next_in_cycle(&list, "all").map(PresetEntry::id), Some("all-collapsed"), "mine isn't ticked");
        assert_eq!(next_in_cycle(&list, "all-collapsed").map(PresetEntry::id), Some("all"));
        assert_eq!(view_spec_of(&list[0], &Value::Null, &[], &Value::Null), None, "All asks for nothing");
        assert!(view_spec_of(&list[2], &Value::Null, &["branch:x".to_string()], &json!("hide")).is_some());
    }

    #[test]
    fn hiding_on_a_built_in_goes_to_the_repositorys_custom() {
        let repo = edit_picks(&json!({}), &Value::Null, false, |o| pick_one(o, "topic", false));
        assert_eq!(repo["branchPreset"], "custom");
        assert_eq!(repo["customPreset"]["name"], "Custom");
        assert_eq!(repo["branchPicks"]["custom"]["hidden"], json!(["topic"]));
        let repo = edit_picks(&json!({}), &repo, true, |o| pick_one(o, "v1", false));
        assert_eq!(repo["branchPicks"]["custom"]["hiddenTags"], json!(["v1"]));
        assert_eq!(repo["branchPicks"]["custom"]["hidden"], json!(["topic"]), "the branch lists stay");
    }

    #[test]
    fn a_folder_pick_decides_for_what_is_under_it() {
        assert!(folder_pick_hides(&p(&[], &["a/"]), "a/b/"));
        assert!(!folder_pick_hides(&p(&["a/b/"], &["a/"]), "a/b/"));
        assert!(!folder_pick_hides(&p(&[], &[]), "a/"));
        // Hiding one a folder hides only drops its exception.
        assert_eq!(pick_one(&p(&["a/x"], &["a/"]), "a/x", false), p(&[], &["a/"]));
        assert_eq!(folder_edit(&p(&["a/x"], &["a/y"]), "a/", false), p(&[], &["a/"]));
        // Showing drops the picks under it; a pick that hid it is enough.
        assert_eq!(folder_edit(&p(&[], &["a/"]), "a/", true), p(&[], &[]));
        assert_eq!(folder_edit(&p(&[], &[]), "a/", true), p(&["a/"], &[]), "the preset's rules hid it");
    }

    #[test]
    fn the_trunk_and_what_is_checked_out_stay() {
        let view = json!({ "branches": [{ "name": "x", "state": "hidden" }], "trunk": ["main"] });
        assert_eq!(cannot_hide(Some(&view), "main", None, &[]), Some("The trunk is always shown"));
        assert_eq!(cannot_hide(Some(&view), "t", Some("t"), &[]), Some("Checked out: always shown"));
        assert_eq!(
            cannot_hide(None, "main", None, &["refs/remotes/origin/main".to_string()]),
            Some("The trunk is always shown")
        );
        assert_eq!(cannot_hide(None, "t", None, &[]), None);
        assert_eq!(branch_state(Some(&view), "x").as_deref(), Some("hidden"));
    }

    #[test]
    fn a_runs_key_unfolds_its_branch() {
        assert_eq!(expand_key(&format!("branch:x@{}", "a".repeat(40))), "branch:x");
        assert_eq!(expand_key(&format!("branch:x@{}", "a".repeat(64))), "branch:x");
        assert_eq!(expand_key(&format!("branch:x@{}", "a".repeat(41))), format!("branch:x@{}", "a".repeat(41)));
        assert_eq!(expand_key("branch:x"), "branch:x");
        assert_eq!(expand_key("fold:abc"), "fold:abc");
    }

    #[test]
    fn a_panel_opens_above_when_it_fits() {
        assert!(reveal_below(100., 0., 28., 3., true), "a fold's always below");
        assert!(!reveal_below(280., 0., 28., 3., false));
        assert!(reveal_below(28., 0., 28., 3., false));
        let (top, h) = panel_box(true, 28., 0., 280., 28., 100.);
        assert_eq!((top, h), (56., 224.));
        let (top, h) = panel_box(false, 280., 0., 800., 28., 3.);
        assert_eq!((top, h), (168., 112.));
    }
}
