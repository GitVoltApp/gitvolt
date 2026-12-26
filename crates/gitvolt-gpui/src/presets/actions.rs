//! The presets' handlers on `GitVolt`: pick a preset, show or hide branches, tags and folders, the expand keys, the preset menu and the pin picker.

use super::{
    ALL_ID, Picks, PresetEntry, branch_state, cannot_hide, current_preset, edit_picks, expand_key, folder_edit,
    folder_pick_hides, next_in_cycle, no_repo, pick_one, preset_colour, preset_list, strs, unit_name, view_spec_of,
};
use crate::app::GitVolt;
use crate::model::{Chip, Ghost};
use crate::ui::menu::{self, MenuRow, OpenOptions};
use gitvolt_core::api::Request;
use gpui::prelude::*;
use gpui::*;
use serde_json::{Value, json};

impl GitVolt {
    pub(super) fn preset_state(&self) -> Option<(Vec<PresetEntry>, PresetEntry)> {
        let tab = self.tabs.get(self.active).filter(|t| !t.is_open_tab())?;
        let repo = tab.repo_settings(&self.profile);
        let list = preset_list(&self.settings, repo);
        let cur = current_preset(&list, repo).clone();
        Some((list, cur))
    }

    /// The view the tab's preset asks of its graph, as the read carries it: `None` under All.
    pub(crate) fn graph_view_spec(&self, repo: u32) -> Option<Value> {
        let tab = self.tabs.iter().find(|t| t.id == repo)?;
        if self.profile.is_null() {
            return None;
        }
        let rs = tab.repo_settings(&self.profile);
        let list = preset_list(&self.settings, rs);
        view_spec_of(current_preset(&list, rs), rs, &tab.expanded, &self.settings["collapsePlacement"])
    }

    /// What the tab's next graph read carries, and its pin.
    pub(crate) fn graph_options(
        &self,
        repo: u32,
    ) -> (Option<gitvolt_graph::ViewSpec>, Option<gitvolt_core::settings::PinSetting>) {
        let Some(tab) = self.tabs.iter().find(|t| t.id == repo) else { return (None, None) };
        if self.profile.is_null() {
            return (None, None);
        }
        let rs = tab.repo_settings(&self.profile);
        let view = self
            .graph_view_spec(repo)
            .and_then(|s| serde_json::from_value(s).map_err(|e| eprintln!("A preset that can't be read: {e}")).ok());
        let pin = rs.get("pin").filter(|p| !p.is_null()).and_then(|p| serde_json::from_value(p.clone()).ok());
        (view, pin)
    }

    /// Changes this tab's repository's settings in the profile, and saves.
    pub(crate) fn update_repo(&mut self, path: &str, change: impl FnOnce(&mut Value), cx: &mut Context<Self>) {
        let path = path.to_string();
        self.update_profile(
            move |p| {
                if !p["repos"].is_object() {
                    p["repos"] = json!({});
                }
                if !p["repos"][&path].is_object() {
                    p["repos"][&path] = no_repo();
                }
                change(&mut p["repos"][&path]);
            },
            cx,
        );
    }

    /// The current preset's id, for the active tab.
    fn current_id(&self) -> Option<String> {
        self.preset_state().map(|(_, c)| c.id().to_string())
    }

    /// The preset is the repository's, so every tab on it reloads; one whose preset changed (`switched`) loses its
    /// expansions, else those `drop` ends go (a branch or folder just hidden by hand) (web: `reload`).
    fn reload_repo(&mut self, path: &str, switched: bool, drop: Option<&str>, cx: &mut Context<Self>) {
        let mut ids = Vec::new();
        for t in self.tabs.iter_mut().filter(|t| t.settings_key() == path && !t.is_open_tab()) {
            if switched {
                t.expanded.clear();
                t.reveal = None;
            } else if let Some(d) = drop {
                t.expanded.retain(|k| k.as_str() != d && !(d.ends_with('/') && k.starts_with(d)));
            }
            ids.push(t.id);
        }
        for id in ids {
            self.reload(id, cx);
        }
    }

    /// Makes `id` the repository's current preset and reloads; the expansions go. The current one again does
    /// nothing (`setPreset`).
    fn set_preset(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.current_id().is_none_or(|c| c == id) {
            return;
        }
        let Some(tab) = self.tabs.get(self.active) else { return };
        let path = tab.settings_key();
        let id = id.to_string();
        self.update_repo(
            &path,
            move |rs| {
                if id == ALL_ID {
                    rs.as_object_mut().map(|m| m.remove("branchPreset"));
                } else {
                    rs["branchPreset"] = json!(id);
                }
            },
            cx,
        );
        self.reload_repo(&path, true, None, cx);
    }

    /// The button's click: the next ticked preset.
    pub(crate) fn cycle_preset(&mut self, cx: &mut Context<Self>) {
        let Some((list, cur)) = self.preset_state() else { return };
        if let Some(next) = next_in_cycle(&list, cur.id()) {
            let id = next.id().to_string();
            self.set_preset(&id, cx);
        }
    }

    fn edit_current_picks(
        &mut self,
        tags: bool,
        drop: Option<String>,
        edit: impl FnOnce(&Picks) -> Picks,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let path = tab.settings_key();
        let (was, settings) = (self.current_id(), self.settings.clone());
        self.update_repo(
            &path,
            move |rs| {
                let next = edit_picks(&settings, rs, tags, edit);
                *rs = next;
            },
            cx,
        );
        let switched = self.current_id() != was;
        self.reload_repo(&path, switched, drop.as_deref(), cx);
    }

    pub(super) fn pick_branch(&mut self, name: String, show: bool, cx: &mut Context<Self>) {
        let drop = (!show).then(|| format!("branch:{name}"));
        self.edit_current_picks(false, drop, move |p| pick_one(p, &name, show), cx);
    }

    pub(super) fn pick_tag(&mut self, name: String, show: bool, cx: &mut Context<Self>) {
        let drop = (!show).then(|| format!("tag:{name}"));
        self.edit_current_picks(true, drop, move |p| pick_one(p, &name, show), cx);
    }

    pub(crate) fn pick_view_folder(&mut self, folder: String, tags: bool, show: bool, cx: &mut Context<Self>) {
        let what = if tags { "tag" } else { "branch" };
        let drop = (!show).then(|| format!("{what}:{folder}"));
        self.edit_current_picks(tags, drop, move |p| folder_edit(p, &folder, show), cx);
    }

    /// The hidden list's Show all: one save, one reload (web: `showBranches`).
    pub(super) fn show_ghosts(&mut self, ghosts: Vec<Ghost>, cx: &mut Context<Self>) {
        let (branches, tags): (Vec<Ghost>, Vec<Ghost>) = ghosts.into_iter().partition(|g| !g.tag);
        let (was, settings) = (self.current_id(), self.settings.clone());
        let Some(tab) = self.tabs.get(self.active) else { return };
        let path = tab.settings_key();
        self.update_repo(
            &path,
            move |rs| {
                for g in &branches {
                    *rs = edit_picks(&settings, rs, false, |p| pick_one(p, &g.branch, true));
                }
                for g in &tags {
                    *rs = edit_picks(&settings, rs, true, |p| pick_one(p, &g.branch, true));
                }
            },
            cx,
        );
        let switched = self.current_id() != was;
        self.reload_repo(&path, switched, None, cx);
    }

    /// `toggleBranch`, and Alt+click: hides it when it's shown, collapsed or folded; shows it when hidden.
    fn toggle_branch(&mut self, name: String, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let Some(g) = tab.graph.as_ref() else { return };
        let view = g.view.as_ref();
        if branch_state(view, &name).as_deref() == Some("hidden") {
            return self.pick_branch(name, true, cx);
        }
        if cannot_hide(view, &name, tab.head_branch().as_deref(), &g.pinned_refs).is_none() {
            self.pick_branch(name, false, cx);
        }
    }

    fn toggle_tag(&mut self, name: String, cx: &mut Context<Self>) {
        let hidden = self
            .tabs
            .get(self.active)
            .and_then(|t| t.graph.as_ref())
            .and_then(|g| g.view.as_ref())
            .is_some_and(|v| strs(&v["hiddenTags"]).contains(&name));
        self.pick_tag(name, hidden, cx);
    }

    /// Alt+click on a chip: its tag, or its branch.
    pub(crate) fn alt_click_chip(&mut self, c: &Chip, cx: &mut Context<Self>) {
        if c.tag {
            self.toggle_tag(c.name.to_string(), cx);
        } else if let Some(n) = unit_name(c) {
            self.toggle_branch(n, cx);
        }
    }

    /// Unfolds `key` until the tab switches presets, or Collapse folds it again.
    pub(super) fn expand_view(&mut self, key: &str, cx: &mut Context<Self>) {
        let k = expand_key(key);
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        if !tab.expanded.contains(&k) {
            tab.expanded.push(k);
            let repo = tab.id;
            tab.reveal = None;
            self.reload(repo, cx);
        }
    }

    /// Selects commit `sha` in the active tab's graph, also when the branch preset hides it: the collapsed run, folded
    /// merge or hidden branch holding it unfolds for the session, and it's selected once the graph has reloaded (web:
    /// `presets/reveal.ts`, `loadCommit`). Below the loaded window, `deep` (the window that holds it) loads first.
    /// `record`: a place for Back and Forward. `missing`: what's said when it can't be shown.
    pub(crate) fn reveal_commit(
        &mut self,
        sha: String,
        deep: Option<u32>,
        record: bool,
        missing: String,
        cx: &mut Context<Self>,
    ) {
        if self.in_graph(&sha) {
            return if record { self.go_to_sha_place(&sha, cx) } else { self.go_to_sha(&sha, cx) };
        }
        let Some(tab) = self.tabs.get(self.active).filter(|t| !t.is_open_tab()) else { return };
        let (repo, worktree) = (tab.id, tab.worktree.clone());
        let limit = self.graph_limit(repo);
        let (view, pin) = self.graph_options(repo);
        let api = self.api.clone();
        let (asked, hidden) = (sha.clone(), view.is_some());
        let owner = self.rt.spawn(async move {
            let view = view?;
            let active = (!worktree.is_empty()).then_some(worktree);
            let req = Request::GraphHiddenOwner {
                repo: crate::app::core_repo(repo),
                limit: Some(limit),
                pin,
                active,
                view,
                sha: asked,
            };
            api.dispatch(req).await.ok()?.as_str().map(str::to_string)
        });
        cx.spawn(async move |this, cx| {
            let key = if hidden && !cfg!(test) { owner.await.ok().flatten() } else { None };
            this.update(cx, |this, cx| {
                if this.tabs.get(this.active).is_none_or(|t| t.id != repo) {
                    return;
                }
                if let Some(key) = key {
                    let Some(tab) = this.tabs.get_mut(this.active) else { return };
                    let k = expand_key(&key);
                    if !tab.expanded.contains(&k) {
                        tab.expanded.push(k);
                    }
                    tab.reveal = None;
                    this.reload(repo, cx);
                    return this.after_graph(repo, move |v, cx| match v.in_graph(&sha) {
                        true if record => v.go_to_sha_place(&sha, cx),
                        true => v.go_to_sha(&sha, cx),
                        false => v.show_toast(missing, cx),
                    });
                }
                match deep.filter(|d| *d > limit) {
                    Some(d) => {
                        this.load_deep(repo, d, None, cx);
                        this.after_graph(repo, move |v, cx| {
                            if v.in_graph(&sha) {
                                return if record { v.go_to_sha_place(&sha, cx) } else { v.go_to_sha(&sha, cx) };
                            }
                            v.reveal_commit(sha, None, record, missing, cx);
                        });
                    }
                    None => this.show_toast(missing, cx),
                }
            })
            .ok();
        })
        .detach();
    }

    /// `then` once tab `repo`'s graph read lands, the last of any on their way, if the tab's still in front.
    fn after_graph(&mut self, repo: u32, then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static) {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo) else { return };
        tab.after_reload.push(Box::new(move |v, cx| {
            if v.tabs.iter().any(|t| t.id == repo && t.loading) {
                return v.after_graph(repo, then);
            }
            if v.tabs.get(v.active).is_some_and(|t| t.id == repo) {
                then(v, cx);
            }
        }));
    }

    fn collapse_view(&mut self, key: &str, cx: &mut Context<Self>) {
        let k = expand_key(key);
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let before = tab.expanded.len();
        tab.expanded.retain(|x| *x != k);
        if tab.expanded.len() != before {
            let repo = tab.id;
            self.reload(repo, cx);
        }
    }

    /// The commit menu's View rows: Hide or Show branch, Collapse branch, Fold merged branch.
    pub(crate) fn preset_branch_rows(
        &self,
        sha: &str,
        chip: Option<&Chip>,
        this: &WeakEntity<GitVolt>,
    ) -> Vec<MenuRow> {
        let Some(tab) = self.tabs.get(self.active) else { return Vec::new() };
        let Some(g) = tab.graph.as_ref() else { return Vec::new() };
        let mut rows = Vec::new();
        if let Some(name) = chip.and_then(unit_name) {
            let view = g.view.as_ref();
            let (w, n) = (this.clone(), name.clone());
            if branch_state(view, &name).as_deref() == Some("hidden") {
                rows.push(MenuRow::action(
                    "presets.showBranch",
                    "Show branch",
                    "eye",
                    format!("Show {name} in the graph again"),
                    move |_, cx| {
                        let n = n.clone();
                        w.update(cx, |v, cx| v.pick_branch(n, true, cx)).ok();
                    },
                ));
            } else {
                let why = cannot_hide(view, &name, tab.head_branch().as_deref(), &g.pinned_refs);
                rows.push(
                    MenuRow::action(
                        "presets.hideBranch",
                        "Hide branch",
                        "eye-off",
                        why.map_or_else(|| format!("Hide {name}'s commits from the graph"), str::to_string),
                        move |_, cx| {
                            let n = n.clone();
                            w.update(cx, |v, cx| v.pick_branch(n, false, cx)).ok();
                        },
                    )
                    .disabled_if(why),
                );
            }
            if tab.expanded.contains(&format!("branch:{name}")) {
                let (w, k) = (this.clone(), format!("branch:{name}"));
                rows.push(MenuRow::action(
                    "presets.collapseBranch",
                    "Collapse branch",
                    "chevrons-down-up",
                    format!("Show {name} as the branch preset has it again"),
                    move |_, cx| {
                        let k = k.clone();
                        w.update(cx, |v, cx| v.collapse_view(&k, cx)).ok();
                    },
                ));
            }
        }
        let fold = format!("fold:{sha}");
        if tab.expanded.contains(&fold) {
            let w = this.clone();
            rows.push(MenuRow::action(
                "presets.foldMerge",
                "Fold merged branch",
                "fold-vertical",
                "Fold the branch this commit merged back into it",
                move |_, cx| {
                    let k = fold.clone();
                    w.update(cx, |v, cx| v.collapse_view(&k, cx)).ok();
                },
            ));
        }
        rows
    }

    /// A tag's Hide or Show.
    pub(crate) fn preset_tag_row(&self, name: &str, this: &WeakEntity<GitVolt>) -> MenuRow {
        let hidden = self
            .tabs
            .get(self.active)
            .and_then(|t| t.graph.as_ref())
            .and_then(|g| g.view.as_ref())
            .is_some_and(|v| strs(&v["hiddenTags"]).iter().any(|t| t == name));
        let (w, n) = (this.clone(), name.to_string());
        let run = move |_: &mut Window, cx: &mut App| {
            let n = n.clone();
            w.update(cx, |v, cx| v.pick_tag(n, hidden, cx)).ok();
        };
        if hidden {
            MenuRow::action("presets.showTag", "Show tag", "eye", format!("Show {name} in the graph again"), run)
        } else {
            MenuRow::action(
                "presets.hideTag",
                "Hide tag",
                "eye-off",
                format!("Hide {name}'s label from the graph, and the commits only it keeps"),
                run,
            )
        }
    }

    /// A sidebar folder's Hide or Show. `hidden`: it looks hidden.
    pub(crate) fn preset_folder_row(
        &self,
        folder: &str,
        tags: bool,
        hidden: bool,
        this: &WeakEntity<GitVolt>,
    ) -> MenuRow {
        let (what, all) = if tags { ("tag", "tags") } else { ("branch", "branches") };
        let (w, f) = (this.clone(), folder.to_string());
        let run = move |_: &mut Window, cx: &mut App| {
            let f = f.clone();
            w.update(cx, |v, cx| v.pick_view_folder(f, tags, hidden, cx)).ok();
        };
        if hidden {
            MenuRow::action(
                "presets.showFolder",
                "Show folder",
                "eye",
                format!("Show the {all} under {folder} in the graph again"),
                run,
            )
        } else {
            MenuRow::action(
                "presets.hideFolder",
                "Hide folder",
                "eye-off",
                format!("Hide every {what} under {folder} from the graph, also those created later"),
                run,
            )
        }
    }

    /// `hidden` of a folder: its folder pick, or every branch or tag under it, hides.
    pub(crate) fn folder_looks_hidden(&self, kind: crate::sidebar::SectionKind, folder: &str) -> bool {
        let Some(tab) = self.tabs.get(self.active) else { return false };
        if folder_pick_hides(&self.folder_picks(kind), folder) {
            return true;
        }
        let Some(section) = tab.side.sections.iter().find(|x| x.kind == kind) else { return false };
        let under: Vec<_> = section.items.iter().filter(|i| i.name.starts_with(folder)).collect();
        !under.is_empty() && under.iter().all(|i| i.state.as_deref() == Some("hidden"))
    }

    /// The open preset's picks of branches, or of tags.
    fn folder_picks(&self, kind: crate::sidebar::SectionKind) -> Picks {
        let Some(tab) = self.tabs.get(self.active) else { return Picks::default() };
        let rs = tab.repo_settings(&self.profile);
        let list = preset_list(&self.settings, rs);
        let picks = &rs["branchPicks"][current_preset(&list, rs).id()];
        let (s, h) =
            if kind == crate::sidebar::SectionKind::Tags { ("shownTags", "hiddenTags") } else { ("shown", "hidden") };
        Picks { shown: strs(&picks[s]), hidden: strs(&picks[h]) }
    }

    /// `folder_looks_hidden` of each of a panel's folders, `(key, folder)`, read once for the items and picks they have:
    /// the sidebar draws it each frame. The keys of those hidden.
    pub(crate) fn hidden_folders<'a>(
        &self,
        kind: crate::sidebar::SectionKind,
        folders: impl Iterator<Item = (&'a str, String)>,
    ) -> std::rc::Rc<std::collections::HashSet<String>> {
        let Some(tab) = self.tabs.get(self.active) else { return Default::default() };
        let picks = self.folder_picks(kind);
        let mut memo = tab.side.hidden_memo.borrow_mut();
        if let Some((generation, p, keys)) = memo.get(&kind)
            && *generation == tab.side.generation
            && *p == picks
        {
            return keys.clone();
        }
        // Each folder's items at once: whether any are under it, and whether all of those are hidden.
        let mut under: std::collections::HashMap<&str, bool> = std::collections::HashMap::new();
        for i in tab.side.sections.iter().filter(|x| x.kind == kind).flat_map(|x| &x.items) {
            let hidden = i.state.as_deref() == Some("hidden");
            for (at, _) in i.name.match_indices('/') {
                *under.entry(&i.name[..=at]).or_insert(true) &= hidden;
            }
        }
        let keys: std::collections::HashSet<String> = folders
            .filter(|(_, folder)| folder_pick_hides(&picks, folder) || under.get(folder.as_str()) == Some(&true))
            .map(|(key, _)| key.to_string())
            .collect();
        let keys = std::rc::Rc::new(keys);
        memo.insert(kind, (tab.side.generation, picks, keys.clone()));
        keys
    }

    /// The sidebar's eye, and H: hides or shows a branch or a tag. `None`: it can't be hidden.
    pub(crate) fn side_item_toggle(&self, item: &crate::sidebar::SideItem) -> Option<bool> {
        use crate::sidebar::ItemKind;
        let tab = self.tabs.get(self.active)?;
        let g = tab.graph.as_ref()?;
        match &item.kind {
            ItemKind::Tag { .. } => Some(item.state.as_deref() == Some("hidden")),
            ItemKind::Local { .. } | ItemKind::Remote { .. } => {
                let hidden = item.state.as_deref() == Some("hidden");
                if !hidden
                    && cannot_hide(g.view.as_ref(), &item.name, tab.head_branch().as_deref(), &g.pinned_refs).is_some()
                {
                    return None;
                }
                Some(hidden)
            }
            _ => None,
        }
    }

    pub(crate) fn toggle_side_item(&mut self, item: &crate::sidebar::SideItem, cx: &mut Context<Self>) {
        use crate::sidebar::ItemKind;
        let Some(hidden) = self.side_item_toggle(item) else { return };
        match item.kind {
            ItemKind::Tag { .. } => self.pick_tag(item.name.clone(), hidden, cx),
            _ => self.pick_branch(item.name.clone(), hidden, cx),
        }
    }

    /// The ▾ menu: every preset by group, its colour and name, a check on the current one.
    /// Choose branch preset: its list at the button beside the sidebar filter. With the sidebar folded, or a file view
    /// over it, the full sidebar comes back first and the list opens once the button is drawn (web: `presets.choose`).
    pub(crate) fn choose_preset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if crate::ui::Ui::get(cx).drawn("preset-caret") {
            self.open_preset_menu(window, cx);
            return;
        }
        let Some(tab) = self.tabs.get(self.active) else { return };
        // `leaveFileView`: a file or File History that folds the sidebar closes.
        if (tab.diff.is_some() || tab.history.is_some()) && !tab.sidebar_open {
            if tab.history.is_some() {
                self.close_history(cx);
            } else {
                self.close_file(cx);
            }
        }
        self.sidebar_narrow = false;
        self.preset_menu_due = true;
        cx.notify();
    }

    /// At a frame's start: Choose branch preset's list, at its button once this frame has drawn it (or not at all).
    pub(crate) fn preset_menu_when_drawn(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.preset_menu_due) {
            return;
        }
        // Once this frame is painted: its button's place.
        cx.defer_in(window, |v, window, cx| {
            if crate::ui::Ui::get(cx).drawn("preset-caret") {
                v.open_preset_menu(window, cx);
            }
        });
    }

    pub(crate) fn open_preset_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((list, cur)) = self.preset_state() else { return };
        let weak = cx.weak_entity();
        let mut rows: Vec<MenuRow> = Vec::new();
        for (group, label) in [("builtin", "Built in"), ("all", "All repositories"), ("repo", "This repository")] {
            let entries: Vec<&PresetEntry> = list.iter().filter(|e| e.group == group).collect();
            if entries.is_empty() {
                continue;
            }
            if !rows.is_empty() {
                rows.push(MenuRow::Separator);
            }
            rows.push(MenuRow::header(format!("presets.group.{group}"), label));
            for e in entries {
                let (id, name) = (e.id().to_string(), e.name().to_string());
                let on = e.id() == cur.id();
                let tooltip =
                    if on { format!("The graph shows \"{name}\"") } else { format!("Show the graph as \"{name}\"") };
                let (w, i) = (weak.clone(), id.clone());
                rows.push(
                    MenuRow::action(
                        format!("preset.{id}"),
                        name,
                        if on { "check" } else { "" },
                        tooltip,
                        move |_, cx| {
                            let i = i.clone();
                            w.update(cx, |v, cx| v.set_preset(&i, cx)).ok();
                        },
                    )
                    .swatch(preset_colour(e.preset["color"].as_str().unwrap_or("gray"))),
                );
            }
        }
        rows.push(MenuRow::Separator);
        let w = weak.clone();
        rows.push(MenuRow::action(
            "presets.edit",
            "Edit presets…",
            "settings-2",
            "Open Settings › Branch presets",
            move |window, cx| {
                w.update(cx, |v, cx| v.open_presets_page(window, cx)).ok();
            },
        ));
        menu::open_below(
            "preset-caret",
            rows,
            OpenOptions { label: Some("Branch presets".into()), ..Default::default() },
            window,
            cx,
        );
    }

    /// The Graph header's pin picker: Default, None and every branch. Picking stores the repository's pin and reloads.
    pub(crate) fn open_pin_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        const AUTO: &str = "\u{0}auto";
        const OFF: &str = "\u{0}off";
        let Some(tab) = self.tabs.get(self.active) else { return };
        let Some(g) = tab.graph.as_ref() else { return };
        let (repo, path) = (tab.id, tab.settings_key());
        let setting = tab.repo_settings(&self.profile)["pin"].clone();
        let kind = setting["kind"].as_str().unwrap_or("auto").to_string();
        let current = if kind == "ref" {
            setting["name"].as_str().unwrap_or_default().to_string()
        } else if kind == "off" {
            OFF.to_string()
        } else {
            AUTO.to_string()
        };
        let short = |r: &str| crate::stacks::short_ref(r);
        let pair_label = |refs: &[String]| refs.iter().map(|r| short(r)).collect::<Vec<_>>().join(" ↔ ");
        let locals = tab.locals();
        let tip_of = |r: &str, branch: Option<&str>| {
            let pair: Vec<String> = if let Some(l) = locals.iter().find(|b| b.full_name == r) {
                match l.upstream.as_ref().filter(|_| !l.gone) {
                    Some(u) => vec![r.to_string(), u.clone()],
                    None => vec![r.to_string()],
                }
            } else {
                let mut tracking: Vec<&crate::sync::LocalBranch> =
                    locals.iter().filter(|b| b.upstream.as_deref() == Some(r)).collect();
                tracking.sort_by_key(|b| (Some(b.name.as_str()) != branch, b.name.to_lowercase()));
                tracking.first().map_or(vec![r.to_string()], |t| vec![t.full_name.clone(), r.to_string()])
            };
            if pair.len() > 1 {
                format!("Pin {}: both stay at the left", pair_label(&pair))
            } else {
                format!("Pin {} as the trunk", short(r))
            }
        };
        let mut branches: Vec<crate::ui::picker::PickItem> = locals
            .iter()
            .map(|b| crate::ui::picker::PickItem {
                id: b.full_name.clone().into(),
                label: b.name.clone().into(),
                detail: Some("local".into()),
                icon: Some("git-branch"),
                checked: None,
                current: false,
                tooltip: Some(tip_of(&b.full_name, None).into()),
            })
            .collect();
        for (remote, list) in tab.remote_groups() {
            for (name, full, _) in list {
                branches.push(crate::ui::picker::PickItem {
                    id: full.clone().into(),
                    label: format!("{remote}/{name}").into(),
                    detail: Some("remote".into()),
                    icon: Some("git-branch"),
                    checked: None,
                    current: false,
                    tooltip: Some(tip_of(&full, Some(&name)).into()),
                });
            }
        }
        branches.sort_by_key(|b| b.label.to_lowercase());
        let auto_detail =
            (kind == "auto" && !g.pinned_refs.is_empty()).then(|| SharedString::from(pair_label(&g.pinned_refs)));
        let mut items = vec![
            crate::ui::picker::PickItem {
                id: AUTO.into(),
                label: "Default".into(),
                detail: auto_detail,
                icon: Some("rotate-ccw"),
                checked: None,
                current: false,
                tooltip: Some(default_tip(g.fork.as_ref()).into()),
            },
            crate::ui::picker::PickItem {
                id: OFF.into(),
                label: "None".into(),
                detail: None,
                icon: Some("pin-off"),
                checked: None,
                current: false,
                tooltip: Some("No trunk: every branch lays out freely".into()),
            },
        ];
        items.extend(branches);
        for i in &mut items {
            i.current = i.id.as_ref() == current;
        }
        let weak = cx.weak_entity();
        crate::ui::picker::open_below(
            "graph-pin",
            items,
            "Pin a branch as trunk",
            None,
            move |item, _, cx| {
                let pin = match item.id.as_ref() {
                    AUTO => json!({ "kind": "auto" }),
                    OFF => json!({ "kind": "off" }),
                    id => json!({ "kind": "ref", "name": id }),
                };
                let path = path.clone();
                weak.update(cx, |v, cx| {
                    v.update_repo(&path, move |rs| rs["pin"] = pin, cx);
                    v.reload(repo, cx);
                })
                .ok();
            },
            window,
            cx,
        );
    }
}

/// The core's rule (`snapshot::default_pair`, `snapshot::pin_pair`), as `PinButton.tsx` words it.
const DEFAULT_TIP: &str = "The local branch that tracks the main remote's default branch (its HEAD), pinned with that remote branch: both stay at the left. The remote branch alone if no local branch tracks it. The main remote is the one the others are forks of, else upstream, else origin. In a fork, the original project's default branch (upstream/main) with your local main, even when main tracks your fork: your fork's own main is never pinned. With no remote: main, master, dev or develop";

/// The pin picker's Default tooltip: the rule, then what makes this repository a fork (`ForkPayload`), as the core knows it.
fn default_tip(fork: Option<&serde_json::Value>) -> String {
    let Some(f) = fork.filter(|f| f.is_object()) else { return DEFAULT_TIP.to_string() };
    let s = |k: &str| f[k].as_str().unwrap_or_default();
    let short = crate::stacks::short_ref;
    let how = if s("detectedBy") == "forge" {
        format!("the forge says {}'s project is a fork of {}'s", s("fork"), s("original"))
    } else {
        format!("{} is the original project by convention, {} your fork", s("original"), s("fork"))
    };
    let pick = match f["trunk"].as_str() {
        Some(t) => format!(
            "{} is pinned{}",
            short(t),
            f["forkTrunk"].as_str().map_or(String::new(), |o| format!(", not {}", short(o)))
        ),
        None => format!("{} isn't fetched yet, so its default branch can't be pinned", s("original")),
    };
    format!("{DEFAULT_TIP}. This repository is a fork ({how}): {pick}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[gpui::test]
    fn the_current_preset_again_does_nothing_and_a_new_one_reloads_every_tab_of_the_repository(
        cx: &mut gpui::TestAppContext,
    ) {
        let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 3);
        window
            .update(&mut cx, |v, _, cx| {
                let path = v.tabs[0].repo_path.clone();
                v.profile = json!({ "repos": { path.clone(): { "branchPreset": "mine" } } });
                let mut other = crate::app::Tab::new(2, "fixture".into(), cx);
                (other.repo_path, other.worktree) = (path, "/elsewhere".into());
                v.tabs.push(other);
                for t in &mut v.tabs {
                    (t.expanded, t.loading) = (vec!["branch:feature".into()], false);
                }
                v.set_preset("mine", cx);
                assert!(v.tabs.iter().all(|t| t.expanded.len() == 1 && !t.loading), "Expand in graph stays");
                v.set_preset("all-collapsed", cx);
                assert!(v.tabs.iter().all(|t| t.expanded.is_empty() && t.loading), "both of its tabs");
            })
            .unwrap();
    }

    #[gpui::test]
    fn choose_preset_with_the_sidebar_folded_unfolds_it_then_lists_at_the_button(cx: &mut gpui::TestAppContext) {
        let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 3);
        window
            .update(&mut cx, |v, _, cx| {
                v.sidebar_narrow = true;
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        assert!(window.read_with(&cx, |_, cx| !crate::ui::Ui::get(cx).drawn("preset-caret")).unwrap());
        window.update(&mut cx, |v, window, cx| v.choose_preset(window, cx)).unwrap();
        cx.run_until_parked();
        let (narrow, open) =
            window.read_with(&cx, |v, cx| (v.sidebar_narrow, menu::is_open_on("preset-caret", cx))).unwrap();
        assert!(!narrow, "the full sidebar");
        assert!(open, "its list, at the button");
    }

    #[test]
    fn the_default_tooltip_is_the_rule_then_what_makes_the_repository_a_fork() {
        assert_eq!(default_tip(None), DEFAULT_TIP);
        let fork = json!({
            "fork": "origin", "original": "upstream", "detectedBy": "forge",
            "trunk": "refs/remotes/upstream/main", "forkTrunk": "refs/remotes/origin/main",
        });
        assert_eq!(
            default_tip(Some(&fork)),
            format!(
                "{DEFAULT_TIP}. This repository is a fork (the forge says origin's project is a fork of upstream's): \
                 upstream/main is pinned, not origin/main"
            )
        );
        let unfetched =
            json!({ "fork": "origin", "original": "upstream", "detectedBy": "upstreamRemote", "trunk": null });
        assert!(default_tip(Some(&unfetched)).ends_with(
            "(upstream is the original project by convention, origin your fork): upstream isn't fetched yet, so its \
             default branch can't be pinned"
        ));
    }
}
