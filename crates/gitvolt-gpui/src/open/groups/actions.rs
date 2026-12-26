//! What the Groups view does: its keys, its rows' and a repository's menus (`ui/src/open/groupMenu.ts`), and the lists
//! that choose a group's repositories (`AddRepos.tsx`) and a repository's groups (`GroupsPicker.tsx`).

use super::super::recent_shown;
use super::{
    GroupRow, GroupToOpen, add_group, add_repo_to_group, delete_group, edit_group, group_of_row, group_path,
    group_rows, group_tree, groups_in_order, groups_of, groups_to_open, has_repo, move_group, open_rows_of, repo_count,
    set_repo_in_group, set_row_open,
};
use crate::app::GitVolt;
use crate::tabs::{GROUP_COLORS, color_label};
use crate::theme;
use crate::ui::arm;
use crate::ui::menu::{self, MenuRow};
use crate::ui::modal::{self, PromptRequest};
use crate::ui::picker::{self, PickAction, PickItem, PickRequest};
use crate::ui::toast;
use gitvolt_core::api::Request;
use gitvolt_core::settings::{GroupedRepo, RepoGroup};
use gpui::*;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::rc::Rc;

/// The anchor of the tree's row `key`.
pub(super) fn row_anchor(key: &str) -> String {
    format!("open-group-row:{key}")
}

/// A menu's row that runs `run` on the app.
fn row(
    this: &WeakEntity<GitVolt>,
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    icon: &'static str,
    tooltip: impl Into<SharedString>,
    run: impl Fn(&mut GitVolt, &mut Window, &mut Context<GitVolt>) + 'static,
) -> MenuRow {
    let this = this.clone();
    MenuRow::action(id, label, icon, tooltip, move |window, cx| {
        this.update(cx, |v, cx| run(v, window, cx)).ok();
    })
}

/// A row that changes the profile.
fn edit_row(
    this: &WeakEntity<GitVolt>,
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    icon: &'static str,
    tooltip: impl Into<SharedString>,
    change: impl Fn(&mut Value) + 'static,
) -> MenuRow {
    row(this, id, label, icon, tooltip, move |v, _, cx| v.update_profile(&change, cx))
}

/// Asks for a group's name, then makes `change` with it.
fn ask_name(
    title: &'static str,
    confirm: &'static str,
    initial: String,
    change: impl Fn(&mut Value, &str) + 'static,
    window: &mut Window,
    cx: &mut Context<GitVolt>,
) {
    let req = PromptRequest {
        title: title.into(),
        label: "Group name".into(),
        require_change: !initial.is_empty(),
        initial,
        confirm_label: confirm.into(),
        validate: Some(Rc::new(|v| v.trim().is_empty().then(|| "A group needs a name".to_string()))),
        checkbox: None,
    };
    let this = cx.weak_entity();
    let answered = move |answer: Option<modal::PromptAnswer>, _: &mut Window, cx: &mut App| {
        if let Some(a) = answer {
            this.update(cx, |v, cx| v.update_profile(|p| change(p, &a.value), cx)).ok();
        }
    };
    modal::prompt(req, answered, window, cx);
}

/// Asks for a name, then makes the group in that of `row` (`None`: the top level), with `repo` in it if given (web:
/// `newGroup`).
pub(super) fn new_group(
    row: Option<String>,
    repo: Option<GroupedRepo>,
    window: &mut Window,
    cx: &mut Context<GitVolt>,
) {
    let make = move |p: &mut Value, name: &str| {
        let id = crate::tabs::new_tab_state_id().replace("tab-", "repos-");
        add_group(p, id, name, row.as_deref(), repo.clone());
    };
    ask_name("New group", "Create", String::new(), make, window, cx);
}

/// A repository's row, in Recent, Your repos or (`group`) one of its groups, on Open tab `tab` (web: `repoRowMenu`).
pub(in crate::open) fn repo_row_menu(
    tab: u32,
    repo: &GroupedRepo,
    group: Option<&RepoGroup>,
    this: &WeakEntity<GitVolt>,
) -> Vec<MenuRow> {
    let (opened, chosen, copied) = (repo.path.clone(), repo.clone(), repo.path.clone());
    let mut rows = vec![
        row(this, "openRepo.open", "Open", "folder-open", format!("Open {}", repo.path), move |v, _, cx| {
            v.open_from(tab, opened.clone(), cx);
        }),
        row(
            this,
            "openRepo.groups",
            "Groups…",
            "layers",
            "Choose the groups this repository is in",
            move |v, window, cx| v.choose_groups(chosen.clone(), window, cx),
        ),
        row(this, "openRepo.copyPath", "Copy repo path", "copy", format!("Copy \"{}\"", repo.path), move |v, _, cx| {
            v.copy_text(copied.clone(), cx)
        }),
    ];
    if let Some(g) = group {
        let (id, r) = (g.id.clone(), repo.clone());
        rows.push(MenuRow::Separator);
        rows.push(edit_row(
            this,
            "openRepo.ungroup",
            format!("Remove from {}", g.name),
            "x",
            "Take it out of this group (the repository is untouched)",
            move |p| set_repo_in_group(p, &id, &r, false),
        ));
    }
    rows
}

/// What "Open all" does on group `name`, where it opens `opens` (web: `openAllText`).
pub(super) fn open_all_text(name: &str, opens: &[GroupToOpen]) -> String {
    let within = if opens.len() > 1 { "each group in its own tab group" } else { "in a tab group" };
    match repo_count(opens) {
        1 => format!("Open the repository in {name}"),
        n => format!("Open all {n} repositories in {name}, {within}"),
    }
}

/// Group `g`'s row `key` on Open tab `tab` (web: `groupRowMenu`).
fn group_row_menu(
    groups: &[RepoGroup],
    tab: u32,
    (key, g): (&str, &RepoGroup),
    this: &WeakEntity<GitVolt>,
) -> Vec<MenuRow> {
    let (name, opens) = (&g.name, groups_to_open(groups, &g.id));
    let id = || g.id.clone();
    let (all, add, parent, renamed, was) = (id(), key.to_string(), key.to_string(), id(), name.clone());
    vec![
        row(this, "repoGroup.openAll", "Open all", "folder-open", open_all_text(name, &opens), move |v, _, cx| {
            v.open_group(tab, &all, cx);
        })
        .disabled_if(opens.is_empty().then(|| format!("{name} has no repositories yet"))),
        row(
            this,
            "repoGroup.addRepos",
            "Add repositories…",
            "folder-git-2",
            format!("Choose the repositories in {name}"),
            move |v, window, cx| v.choose_repos(tab, &add, (None, picker::in_menus_place(cx)), window, cx),
        ),
        row(
            this,
            "repoGroup.newInside",
            "New group inside…",
            "folder-plus",
            format!("Make a group in {name}"),
            move |_, window, cx| new_group(Some(parent.clone()), None, window, cx),
        ),
        row(this, "repoGroup.rename", "Rename…", "pencil", "Give this group another name", move |_, window, cx| {
            let id = renamed.clone();
            let rename = move |p: &mut Value, to: &str| edit_group(p, &id, |g| g.name = to.trim().to_string());
            ask_name("Rename group", "Rename", was.clone(), rename, window, cx);
        }),
        MenuRow::submenu("repoGroup.colour", "Colour", "palette", "Choose the group's colour", colour_rows(g, this)),
        MenuRow::submenu(
            "repoGroup.move",
            "Move to",
            "folder-tree",
            "Put this group in another, or at the top level",
            move_rows(groups, g, this),
        ),
        MenuRow::Separator,
        delete_row(groups, g, this),
    ]
}

fn colour_rows(g: &RepoGroup, this: &WeakEntity<GitVolt>) -> Vec<MenuRow> {
    let colour = |c: &'static str| {
        let id = g.id.clone();
        let paint = move |p: &mut Value| edit_group(p, &id, |g| g.color = c.to_string());
        edit_row(this, format!("repoGroup.colour.{c}"), color_label(c), "palette", format!("Make the group {c}"), paint)
            .swatch(theme::tag_group(c))
            .disabled_if((g.color == c).then(|| format!("{} is already {c}", g.name)))
    };
    GROUP_COLORS.into_iter().map(colour).collect()
}

/// The places `g` can go: the top level, and every group but those in it.
fn move_rows(groups: &[RepoGroup], g: &RepoGroup, this: &WeakEntity<GitVolt>) -> Vec<MenuRow> {
    let to_place = |to: Option<&RepoGroup>| {
        let (id, parent) = (g.id.clone(), to.map(|t| t.id.clone()));
        let (key, there) = (parent.clone().unwrap_or("top".into()), parent == g.parent);
        let (label, icon, tip) = match to {
            Some(t) => {
                let path = group_path(groups, &t.id);
                (path.clone(), "layers", format!("Put {} in {path}", g.name))
            }
            None => ("Top level".into(), "folder-tree", format!("Take {} out of the group it's in", g.name)),
        };
        let go = move |p: &mut Value| move_group(p, &id, parent.clone());
        let row = edit_row(this, format!("repoGroup.move.{key}"), label, icon, tip, go)
            .disabled_if(there.then(|| format!("{} is already there", g.name)));
        match to {
            Some(t) => row.swatch(theme::tag_group(&t.color)),
            None => row,
        }
    };
    let inside = group_tree(groups, &g.id);
    let others = groups_in_order(groups).into_iter().filter(|x| !inside.contains(&x.id));
    std::iter::once(None).chain(others.map(Some)).map(to_place).collect()
}

fn delete_row(groups: &[RepoGroup], g: &RepoGroup, this: &WeakEntity<GitVolt>) -> MenuRow {
    let (id, title) = (g.id.clone(), format!("Delete {}?", g.name));
    let (arm, also) = match group_tree(groups, &g.id).len() - 1 {
        0 => ("Click again to delete the group".to_string(), String::new()),
        n => {
            let subgroups = format!("{n} group{}", if n == 1 { "" } else { "s" });
            (format!("Click again to delete it and {subgroups} in it"), format!("Deletes {subgroups} in it too. "))
        }
    };
    let tip = "Delete this group and those in it (the repositories are untouched)";
    row(this, "repoGroup.delete", "Delete group", "trash-2", tip, move |_, window, cx| {
        let req = arm::ArmRequest {
            body: format!("{also}The repositories are untouched.").into(),
            ..arm::ArmRequest::danger(arm.clone(), title.clone(), "Delete group")
        };
        let (this, id) = (cx.weak_entity(), id.clone());
        let answered = move |a: arm::ArmAnswer, _: &mut Window, cx: &mut App| {
            if a.ok {
                this.update(cx, |v, cx| v.update_profile(|p| delete_group(p, &id), cx)).ok();
            }
        };
        arm::request(req, arm::Origin::current(cx), answered, window, cx);
    })
}

/// The repositories to put in a group: `had` (those in it as the list opened, so one taken out keeps its row), those in
/// Recent and under Your repos' directories, by name.
fn known_repos(v: &GitVolt, tab: u32, had: &[GroupedRepo]) -> Vec<GroupedRepo> {
    let recent = recent_shown(&v.profile, "").into_iter().map(|(path, name, _)| GroupedRepo { path, name });
    let scanned = v.open_tab(tab).and_then(|s| s.repos.as_ref()).into_iter().flatten();
    let scanned = scanned.map(|r| GroupedRepo { path: r.path.clone(), name: r.name.clone() });
    let mut seen = HashSet::new();
    let mut list: Vec<GroupedRepo> =
        had.iter().cloned().chain(recent).chain(scanned).filter(|r| seen.insert(r.path.clone())).collect();
    list.sort_by_cached_key(|r| (crate::settings::search::fold(&r.name), r.path.clone()));
    list
}

/// The folder a repository is in, to tell two of the same name apart.
fn folder_name(path: &str) -> Option<SharedString> {
    path.split(['/', '\\']).filter(|p| !p.is_empty()).rev().nth(1).map(|p| p.to_string().into())
}

impl GitVolt {
    /// Opens a list with a check on what's in, at (`key`, `anchor`): a pick makes `change`, and the list stays for the
    /// next, its `items` read again. `action` is under them.
    fn open_checks(
        &self,
        (key, anchor): (Option<SharedString>, Bounds<Pixels>),
        items: impl Fn(&GitVolt) -> Vec<PickItem> + 'static,
        change: impl Fn(&mut Value, &PickItem) + 'static,
        (placeholder, action): (String, PickAction),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (now, this, picked) = (items(self), cx.weak_entity(), cx.weak_entity());
        let req = PickRequest {
            key,
            anchor,
            items: now,
            build: Some(Rc::new(move |cx| this.upgrade().map_or_else(Vec::new, |v| items(v.read(cx))))),
            placeholder: placeholder.into(),
            toggle: None,
            on_pick: Rc::new(move |item, _, cx| {
                picked.update(cx, |v, cx| v.update_profile(|p| change(p, item), cx)).ok();
            }),
            actions: vec![action],
        };
        picker::open(req, window, cx);
    }

    /// The repositories in the group of `row`, to choose from those known; one that isn't listed comes from a directory (web:
    /// `AddRepos`).
    pub(super) fn choose_repos(
        &mut self,
        tab: u32,
        row: &str,
        at: (Option<SharedString>, Bounds<Pixels>),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(g) = groups_of(&self.profile).into_iter().find(|g| g.id == group_of_row(row)) else { return };
        let (gid, had) = (g.id.clone(), g.repos);
        let items = move |v: &GitVolt| {
            let groups = groups_of(&v.profile);
            let group = groups.iter().find(|g| g.id == gid);
            let item = |r: GroupedRepo| PickItem {
                detail: folder_name(&r.path),
                checked: Some(group.is_some_and(|g| has_repo(g, &r.path))),
                tooltip: Some(r.path.clone().into()),
                id: r.path.into(),
                label: r.name.into(),
                ..Default::default()
            };
            known_repos(v, tab, &had).into_iter().map(item).collect()
        };
        let (gid, to) = (g.id, row.to_string());
        let change = move |p: &mut Value, item: &PickItem| {
            let repo = GroupedRepo { path: item.id.to_string(), name: item.label.to_string() };
            match item.checked {
                Some(true) => set_repo_in_group(p, &gid, &repo, false),
                _ => add_repo_to_group(p, &to, &repo),
            }
        };
        let (this, to) = (cx.weak_entity(), row.to_string());
        let directory = PickAction {
            id: "directory".into(),
            label: "Choose a directory…".into(),
            icon: "folder-open",
            tooltip: "Add a repository that isn't listed here".into(),
            run: Rc::new(move |_, cx| {
                this.update(cx, |v, cx| v.add_directory_to_group(to.clone(), cx)).ok();
            }),
            disabled: None,
        };
        self.open_checks(at, items, change, (format!("Repositories in {}", g.name), directory), window, cx);
    }

    /// The groups `repo` is in, to choose, where its row's menu was (web: `GroupsPicker`).
    fn choose_groups(&mut self, repo: GroupedRepo, window: &mut Window, cx: &mut Context<Self>) {
        let GroupedRepo { path, name } = repo.clone();
        let items = move |v: &GitVolt| {
            let groups = groups_of(&v.profile);
            let item = |g: &RepoGroup| {
                let (label, on) = (group_path(&groups, &g.id), has_repo(g, &path));
                let tip = if on { format!("Take {name} out of {label}") } else { format!("Add {name} to {label}") };
                PickItem {
                    id: g.id.clone().into(),
                    label: label.into(),
                    checked: Some(on),
                    tooltip: Some(tip.into()),
                    ..Default::default()
                }
            };
            groups_in_order(&groups).into_iter().map(item).collect()
        };
        let (r, this) = (repo.clone(), cx.weak_entity());
        let change = move |p: &mut Value, g: &PickItem| set_repo_in_group(p, &g.id, &r, g.checked != Some(true));
        let placeholder = format!("Groups of {}", repo.name);
        let new = PickAction {
            id: "new".into(),
            label: "New group…".into(),
            icon: "folder-plus",
            tooltip: format!("Make a group with {} in it", repo.name).into(),
            run: Rc::new(move |window, cx| {
                this.update(cx, |_, cx| new_group(None, Some(repo.clone()), window, cx)).ok();
            }),
            disabled: None,
        };
        self.open_checks((None, picker::in_menus_place(cx)), items, change, (placeholder, new), window, cx);
    }

    /// The menu of the tree's row `key`, which the keyboard goes to.
    pub(super) fn open_row_menu(
        &mut self,
        id: u32,
        key: &str,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let groups = groups_of(&self.profile);
        let (rows, _) = self.group_rows_shown(&groups, id, cx);
        let this = cx.weak_entity();
        let menu = match rows.iter().find(|r| r.key() == key) {
            Some(GroupRow::Group { group, .. }) => group_row_menu(&groups, id, (key, group), &this),
            Some(GroupRow::Repo { group, repo, .. }) => repo_row_menu(id, repo, Some(group), &this),
            None => return,
        };
        if let Some(s) = self.open_tab_mut(id) {
            s.groups_row = Some(key.to_string());
        }
        menu::open_context_for(key.to_string(), menu, at, window, cx);
    }

    /// A directory from the system's picker: the repository it's in goes in the group of `row`, as Open directory… would
    /// open it.
    fn add_directory_to_group(&mut self, row: String, cx: &mut Context<Self>) {
        let start = super::super::repos_folders(&self.profile).last().cloned();
        let picked = move |this: &mut Self, picked: Option<String>, cx: &mut Context<Self>| {
            let Some(path) = picked else { return };
            let api = this.api.clone();
            let read = this.rt.spawn(async move { api.dispatch(Request::OpenRepo { path }).await });
            // A test waits for the read here, as `open_as` does.
            #[cfg(test)]
            let read = std::future::ready(this.rt.block_on(read));
            cx.spawn(async move |this, cx| {
                let answer = crate::app::answer(read.await);
                this.update(cx, |this, cx| match answer {
                    Ok(v) => {
                        let text = |k: &str| v[k].as_str().unwrap_or_default().to_string();
                        let repo = GroupedRepo { path: text("path"), name: text("name") };
                        this.update_profile(move |p| add_repo_to_group(p, &row, &repo), cx);
                    }
                    Err(e) => toast::show_with(e, toast::Options { error: true, ..Default::default() }, cx),
                })
                .ok();
            })
            .detach();
        };
        self.pick_folder(start, picked, cx);
    }

    /// Every repository in group `group` and those under it, from Open tab `tab`.
    pub(super) fn open_group(&mut self, tab: u32, group: &str, cx: &mut Context<Self>) {
        let groups = groups_of(&self.profile);
        let within = |(g, repos): GroupToOpen| {
            let of = json!({ "id": g.id, "name": g.name, "color": g.color });
            repos.into_iter().map(|r| (of.clone(), r.path.clone())).collect::<Vec<_>>()
        };
        self.open_all(tab, groups_to_open(&groups, group).into_iter().flat_map(within).collect(), cx);
    }

    /// The rows of `groups` on Open tab `id`, and whether a filter chose them.
    fn group_rows_shown<'a>(&self, groups: &'a [RepoGroup], id: u32, cx: &App) -> (Vec<GroupRow<'a>>, bool) {
        let filter = self.open_tab(id).map_or("", |s| s.groups_filter.read(cx).text());
        (group_rows(groups, &open_rows_of(&self.profile), filter), !filter.trim().is_empty())
    }

    /// Opens or closes group row `key`. What a filter found stays open: folding would hide it.
    fn fold_group(&mut self, key: &str, open: bool, filtered: bool, cx: &mut Context<Self>) {
        if !filtered {
            self.update_profile(|p| set_row_open(p, key, open), cx);
        }
    }

    /// A click, Enter or Space on a row: the repository opens, the group folds.
    pub(super) fn activate_group_row(&mut self, id: u32, key: &str, cx: &mut Context<Self>) {
        let groups = groups_of(&self.profile);
        let (rows, filtered) = self.group_rows_shown(&groups, id, cx);
        let Some(row) = rows.iter().find(|r| r.key() == key) else { return };
        if let Some(s) = self.open_tab_mut(id) {
            s.groups_row = Some(key.to_string());
        }
        match row {
            GroupRow::Repo { repo, .. } => self.open_from(id, repo.path.clone(), cx),
            GroupRow::Group { open, .. } => self.fold_group(key, !*open, filtered, cx),
        }
        cx.notify();
    }

    /// A key while the Groups tree has the keyboard; whether it took it. ←/→ fold and open, then go to the group a
    /// row is in and to a group's first row, as VS Code's explorer (web: `RepoGroups`' `onKey`).
    pub(super) fn groups_key(&mut self, id: u32, k: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let groups = groups_of(&self.profile);
        let (rows, filtered) = self.group_rows_shown(&groups, id, cx);
        let Some(screen) = self.open_tab_mut(id) else { return false };
        let at = rows.iter().position(|r| Some(r.key()) == screen.groups_row.as_deref()).unwrap_or(0);
        let Some(row) = rows.get(at) else { return false };
        if crate::menus::is_menu_key(k) {
            if let Some(b) = crate::ui::Ui::get(cx).anchor(&row_anchor(row.key())) {
                self.open_row_menu(id, row.key(), point(b.left(), b.bottom()), window, cx);
            }
            return true;
        }
        let m = &k.modifiers;
        if m.control || m.alt || m.platform || m.shift {
            return false;
        }
        let to = match k.key.as_str() {
            "down" => (at + 1).min(rows.len() - 1),
            "up" => at.saturating_sub(1),
            "home" => 0,
            "end" => rows.len() - 1,
            "enter" | "space" => {
                self.activate_group_row(id, row.key(), cx);
                return true;
            }
            "left" => match row {
                GroupRow::Group { open: true, .. } if !filtered => {
                    self.fold_group(row.key(), false, filtered, cx);
                    return true;
                }
                _ => rows[..at].iter().rposition(|r| r.depth() < row.depth()).unwrap_or(at),
            },
            "right" => match row {
                GroupRow::Group { open: false, .. } => {
                    self.fold_group(row.key(), true, filtered, cx);
                    return true;
                }
                GroupRow::Group { .. } if rows.get(at + 1).is_some_and(|r| r.depth() > row.depth()) => at + 1,
                _ => at,
            },
            _ => return false,
        };
        screen.groups_row = Some(rows[to].key().to_string());
        screen.groups_scroll.scroll_to_item(to);
        cx.notify();
        true
    }
}
