//! The Open screen's groups of repositories (`ui/src/open/groupModel.ts`): the profile's flat list, each group naming the
//! one it's in, as the tree the Groups view draws. A repository can be in any number of them.

use gitvolt_core::settings::{GroupedRepo, RepoGroup};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;

mod actions;
mod changes;
#[cfg(test)]
mod tests;
mod view;

pub(super) use actions::repo_row_menu;
pub(crate) use changes::GroupChanges;
pub(super) use view::groups_view;

pub(crate) fn groups_of(profile: &Value) -> Vec<RepoGroup> {
    Vec::deserialize(&profile["repoGroups"]).unwrap_or_default()
}

/// The keys of the rows open (`Profile::open_repo_groups`).
fn open_rows_of(profile: &Value) -> HashSet<String> {
    HashSet::deserialize(&profile["openRepoGroups"]).unwrap_or_default()
}

/// The groups right inside `parent` (`None`: the top level), by name.
fn children_of<'a>(groups: &'a [RepoGroup], parent: Option<&str>) -> Vec<&'a RepoGroup> {
    let mut list: Vec<&RepoGroup> = groups.iter().filter(|g| g.parent.as_deref() == parent).collect();
    list.sort_by_cached_key(|g| crate::settings::search::fold(&g.name));
    list
}

/// `id` and every group under it (web: `groupTree`).
pub(crate) fn group_tree(groups: &[RepoGroup], id: &str) -> HashSet<String> {
    let mut out = HashSet::from([id.to_string()]);
    let mut left = vec![id.to_string()];
    while let Some(at) = left.pop() {
        for g in groups.iter().filter(|g| g.parent.as_ref() == Some(&at)) {
            if out.insert(g.id.clone()) {
                left.push(g.id.clone());
            }
        }
    }
    out
}

/// "Work / Backend": the group's name after those it's in.
fn group_path(groups: &[RepoGroup], id: &str) -> String {
    let mut names = Vec::new();
    let mut at = groups.iter().find(|g| g.id == id);
    while let Some(g) = at {
        names.push(g.name.as_str());
        at = groups.iter().find(|x| Some(&x.id) == g.parent.as_ref());
    }
    names.reverse();
    names.join(" / ")
}

/// Every group in the order the tree shows them all open.
fn groups_in_order(groups: &[RepoGroup]) -> Vec<&RepoGroup> {
    fn under<'a>(groups: &'a [RepoGroup], parent: Option<&str>, out: &mut Vec<&'a RepoGroup>) {
        for g in children_of(groups, parent) {
            out.push(g);
            under(groups, Some(&g.id), out);
        }
    }
    let mut out = Vec::with_capacity(groups.len());
    under(groups, None, &mut out);
    out
}

/// A group "Open all" makes a tab group of, and the repositories in it.
type GroupToOpen<'a> = (&'a RepoGroup, Vec<&'a GroupedRepo>);

/// What "Open all" on group `id` opens: it and the groups under it, each after the one it's in, with its repositories by
/// name. One in several of them is in the first alone; a group left with none isn't listed (web: `groupsToOpen`).
fn groups_to_open<'a>(groups: &'a [RepoGroup], id: &str) -> Vec<GroupToOpen<'a>> {
    fn under<'a>(
        groups: &'a [RepoGroup],
        g: &'a RepoGroup,
        seen: &mut HashSet<&'a str>,
        out: &mut Vec<GroupToOpen<'a>>,
    ) {
        let mut repos: Vec<&GroupedRepo> = g.repos.iter().filter(|r| seen.insert(&r.path)).collect();
        repos.sort_by_cached_key(|r| crate::settings::search::fold(&r.name));
        if !repos.is_empty() {
            out.push((g, repos));
        }
        for child in children_of(groups, Some(&g.id)) {
            under(groups, child, seen, out);
        }
    }
    let mut out = Vec::new();
    if let Some(g) = groups.iter().find(|g| g.id == id) {
        under(groups, g, &mut HashSet::new(), &mut out);
    }
    out
}

fn repo_count(opens: &[GroupToOpen]) -> usize {
    opens.iter().map(|(_, repos)| repos.len()).sum()
}

fn has_repo(g: &RepoGroup, path: &str) -> bool {
    g.repos.iter().any(|r| r.path == path)
}

enum GroupRow<'a> {
    /// `opens`: what "Open all" on it opens. `inside`: on a nested group's own row at the top level, the path of the group
    /// it's in.
    Group {
        key: String,
        depth: usize,
        group: &'a RepoGroup,
        open: bool,
        opens: Vec<GroupToOpen<'a>>,
        inside: Option<String>,
    },
    /// The same repository has a row in each of its groups.
    Repo { key: String, depth: usize, group: &'a RepoGroup, repo: &'a GroupedRepo },
}

impl GroupRow<'_> {
    fn key(&self) -> &str {
        match self {
            GroupRow::Group { key, .. } | GroupRow::Repo { key, .. } => key,
        }
    }

    fn depth(&self) -> usize {
        match self {
            GroupRow::Group { depth, .. } | GroupRow::Repo { depth, .. } => *depth,
        }
    }
}

/// The tree's rows, groups before repositories and each by name, as VS Code's explorer; a nested group is at the top
/// level too, by itself. With a filter: a group whose name matches with all that's in it, and each matching repository
/// with the groups it's in, all of it open, whatever `open_rows` has (web: `groupRows`).
fn group_rows<'a>(groups: &'a [RepoGroup], open_rows: &HashSet<String>, filter: &str) -> Vec<GroupRow<'a>> {
    /// `at` starts the keys of what's under a nested group's own row: those in its place have them without.
    fn rows_of<'a>(
        (groups, open_rows): (&'a [RepoGroup], &HashSet<String>),
        group: &'a RepoGroup,
        depth: usize,
        q: &str,
        all: bool,
        at: &str,
    ) -> Vec<GroupRow<'a>> {
        let whole = all || group.name.to_lowercase().contains(q);
        let key = format!("{at}{}", group.id);
        let open = !q.is_empty() || open_rows.contains(&key);
        let mut under = Vec::new();
        if open {
            for child in children_of(groups, Some(&group.id)) {
                under.extend(rows_of((groups, open_rows), child, depth + 1, q, whole, at));
            }
            let mut repos: Vec<&GroupedRepo> = group
                .repos
                .iter()
                .filter(|r| whole || r.name.to_lowercase().contains(q) || r.path.to_lowercase().contains(q))
                .collect();
            repos.sort_by_cached_key(|r| crate::settings::search::fold(&r.name));
            let row = |repo: &'a GroupedRepo| GroupRow::Repo {
                key: format!("{key}:{}", repo.path),
                depth: depth + 1,
                group,
                repo,
            };
            under.extend(repos.into_iter().map(row));
        }
        if !whole && under.is_empty() {
            return under;
        }
        let inside = group.parent.as_ref().filter(|_| depth == 1).map(|p| group_path(groups, p));
        let opens = groups_to_open(groups, &group.id);
        let mut rows = vec![GroupRow::Group { key, depth, group, open, opens, inside }];
        rows.extend(under);
        rows
    }
    let q = filter.trim().to_lowercase();
    let mut top: Vec<&RepoGroup> = groups.iter().collect();
    top.sort_by_cached_key(|g| crate::settings::search::fold(&g.name));
    let row = |g: &'a RepoGroup| {
        let at = g.parent.as_ref().map_or(String::new(), |_| format!("{}/", g.id));
        rows_of((groups, open_rows), g, 1, &q, q.is_empty(), &at)
    };
    top.into_iter().flat_map(row).collect()
}

fn edit_groups(profile: &mut Value, change: impl FnOnce(&mut Vec<RepoGroup>)) {
    let mut groups = groups_of(profile);
    change(&mut groups);
    profile["repoGroups"] = json!(groups);
}

fn edit_group(profile: &mut Value, id: &str, change: impl FnOnce(&mut RepoGroup)) {
    edit_groups(profile, |groups| {
        if let Some(g) = groups.iter_mut().find(|g| g.id == id) {
            change(g);
        }
    });
}

/// The group whose row's key is `row`.
fn group_of_row(row: &str) -> &str {
    row.rsplit('/').next().unwrap_or(row)
}

/// Opens or closes one row: a nested group's other one stays as it is.
fn set_row_open(profile: &mut Value, row: &str, open: bool) {
    let mut rows = Vec::<String>::deserialize(&profile["openRepoGroups"]).unwrap_or_default();
    rows.retain(|r| r != row);
    if open {
        rows.push(row.to_string());
    }
    profile["openRepoGroups"] = json!(rows);
}

/// Every group in its place and, nested, its own row with those under it.
fn set_all_open(profile: &mut Value, open: bool) {
    let groups = groups_of(profile);
    let mut rows = Vec::new();
    for g in groups.iter().filter(|_| open) {
        rows.push(g.id.clone());
        if g.parent.is_some() {
            // In the groups' order: the set's changes from run to run.
            let inside = group_tree(&groups, &g.id);
            rows.extend(groups.iter().filter(|x| inside.contains(&x.id)).map(|x| format!("{}/{}", g.id, x.id)));
        }
    }
    profile["openRepoGroups"] = json!(rows);
}

/// A new group, open, in that of `row`, which opens to show it (`None`: the top level), with the first colour no group
/// uses, and `repo` in it if given.
fn add_group(profile: &mut Value, id: String, name: &str, row: Option<&str>, repo: Option<GroupedRepo>) {
    use crate::tabs::GROUP_COLORS;
    edit_groups(profile, |groups| {
        let color = GROUP_COLORS
            .iter()
            .find(|c| !groups.iter().any(|g| g.color == **c))
            .unwrap_or(&GROUP_COLORS[groups.len() % GROUP_COLORS.len()]);
        groups.push(RepoGroup {
            id: id.clone(),
            name: name.trim().to_string(),
            color: color.to_string(),
            parent: row.map(|r| group_of_row(r).to_string()),
            repos: repo.into_iter().collect(),
        });
    });
    // Beside `row`'s others: under a nested group's own row, their keys start with that group's.
    let at = row.and_then(|r| r.rfind('/').map(|i| &r[..=i])).unwrap_or_default();
    set_row_open(profile, &format!("{at}{id}"), true);
    if let Some(row) = row {
        set_row_open(profile, row, true);
    }
}

/// `id` into `parent` (`None`: the top level); into itself or a group under it, nothing changes.
fn move_group(profile: &mut Value, id: &str, parent: Option<String>) {
    let inside = group_tree(&groups_of(profile), id);
    if !parent.as_ref().is_some_and(|p| inside.contains(p)) {
        edit_group(profile, id, |g| g.parent = parent);
    }
}

/// The group and those under it go; the repositories themselves are untouched.
fn delete_group(profile: &mut Value, id: &str) {
    edit_groups(profile, |groups| {
        let gone = group_tree(groups, id);
        groups.retain(|g| !gone.contains(&g.id));
    });
}

/// `repo` in the group of `row`, which opens to show it.
fn add_repo_to_group(profile: &mut Value, row: &str, repo: &GroupedRepo) {
    set_repo_in_group(profile, group_of_row(row), repo, true);
    set_row_open(profile, row, true);
}

/// `repo` in group `id` or out of it; its other groups keep it.
fn set_repo_in_group(profile: &mut Value, id: &str, repo: &GroupedRepo, on: bool) {
    edit_group(profile, id, |g| {
        g.repos.retain(|r| r.path != repo.path);
        if on {
            g.repos.push(repo.clone());
        }
    });
}
