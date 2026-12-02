//! The sidebar's model (`ui/src/sidebar/model.ts`, `layout.ts`): sections from the repository's refs, the
//! panels and tree rows a filter makes of them, and how the column's height is shared.

use super::{DEFAULT_WEIGHT, HEADER_H, MIN_PANEL_H};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum SectionKind {
    Gitflow,
    Local,
    Remote,
    Worktrees,
    Stashes,
    Tags,
    Submodules,
    /// A forge's open MRs/PRs: `forge::store`.
    Mrs,
}

impl SectionKind {
    pub(crate) fn key(self) -> &'static str {
        match self {
            SectionKind::Gitflow => "gitflow",
            SectionKind::Local => "local",
            SectionKind::Remote => "remote",
            SectionKind::Worktrees => "worktrees",
            SectionKind::Stashes => "stashes",
            SectionKind::Tags => "tags",
            SectionKind::Submodules => "submodules",
            SectionKind::Mrs => "mrs",
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            SectionKind::Local => "Local",
            SectionKind::Gitflow => "Git Flow",
            SectionKind::Remote => "Remote",
            SectionKind::Worktrees => "Worktrees",
            SectionKind::Stashes => "Stashes",
            SectionKind::Tags => "Tags",
            SectionKind::Submodules => "Submodules",
            SectionKind::Mrs => "Merge requests",
        }
    }

    pub(super) fn icon(self) -> &'static str {
        match self {
            SectionKind::Local => "laptop",
            SectionKind::Gitflow => "workflow",
            SectionKind::Remote => "cloud",
            SectionKind::Worktrees => "tree-pine",
            SectionKind::Stashes => "archive",
            SectionKind::Tags => "tag",
            SectionKind::Submodules => "boxes",
            SectionKind::Mrs => "git-pull-request",
        }
    }

    pub(super) fn nests(self) -> bool {
        matches!(self, SectionKind::Gitflow | SectionKind::Local | SectionKind::Remote | SectionKind::Tags)
    }

    pub(super) fn empty(self) -> &'static str {
        if self == SectionKind::Gitflow { "No feature, release or hotfix branches" } else { "Nothing here" }
    }
}

/// What a row is, with what its menu and card need.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ItemKind {
    /// `mismatch`: the upstream's short name when its branch name isn't this one's (`origin/develop`), often a mistake.
    Local {
        full: String,
        is_head: bool,
        upstream: Option<String>,
        mismatch: Option<String>,
        ahead: u32,
        behind: u32,
        gone: bool,
        summary: String,
        author: String,
    },
    Remote {
        remote: String,
        full: String,
        summary: String,
        author: String,
    },
    Worktree {
        path: String,
        branch: Option<String>,
        head: Option<String>,
        is_main: bool,
        is_current: bool,
    },
    Stash {
        index: u32,
        message: String,
    },
    Tag {
        annotated: bool,
        message: Option<String>,
        tagger: Option<String>,
    },
    Submodule {
        url: Option<String>,
        recorded: String,
        head: Option<String>,
        branch: Option<String>,
        status: String,
        real_name: String,
    },
    Mr {
        mr: Box<gitvolt_core::forge::types::ForgeMr>,
        forge: gitvolt_core::forge::ForgeKind,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SideItem {
    /// `hidden`, `collapsed` or `folded` under the open preset.
    pub(crate) state: Option<String>,
    pub(super) key: String,
    pub(crate) name: String,
    pub(crate) target: Option<String>,
    pub(super) time: i64,
    pub(crate) kind: ItemKind,
}

impl SideItem {
    /// What the filter matches against: a remote branch carries its remote's name.
    pub(super) fn full_name(&self) -> String {
        match &self.kind {
            ItemKind::Remote { remote, .. } => format!("{remote}/{}", self.name),
            _ => self.name.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Section {
    pub(crate) kind: SectionKind,
    pub(crate) items: Vec<SideItem>,
    /// A branch panel's trunk branches, by key, and their ranks (`trunk_ranker`): in `tree` sort, they lead their level.
    pub(super) trunks: HashMap<String, u8>,
}

fn text(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap_or_default().to_string()
}

fn opt(v: &Value, key: &str) -> Option<String> {
    v[key].as_str().map(str::to_string)
}

const PRODUCTION: [&str; 3] = ["main", "master", "trunk"];

const DEVELOPMENT: [&str; 2] = ["develop", "dev"];

/// The trunk branches lead the Local and Remote panels' levels, so folders (`backup/`, `ci/`) don't push them
/// down. 0, production (a remote's default branch; git flow's master; main, master, trunk), then 1, development (git flow's
/// develop; develop, dev), which wins over the default branch. Full names only: `backup/main` isn't one. A remote branch counts
/// its own remote's default, a local one any remote's (web: `trunkRanker`).
fn trunk_ranker(v: &Value) -> impl Fn(&SideItem) -> Option<u8> {
    let flow = crate::gitflow::Flow::of(&v["gitflow"]);
    let develop: HashSet<String> =
        DEVELOPMENT.iter().map(|s| s.to_string()).chain(flow.as_ref().map(|f| f.develop.clone())).collect();
    let production: HashSet<String> =
        PRODUCTION.iter().map(|s| s.to_string()).chain(flow.as_ref().map(|f| f.master.clone())).collect();
    let defaults: HashMap<String, String> = v["remotes"]
        .as_array()
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .filter_map(|g| {
            let name = text(g, "name");
            let short = g["defaultBranch"].as_str()?.strip_prefix(&format!("refs/remotes/{name}/"))?.to_string();
            Some((name, short))
        })
        .collect();
    move |it: &SideItem| {
        let default = match &it.kind {
            ItemKind::Remote { remote, .. } => defaults.get(remote) == Some(&it.name),
            ItemKind::Local { .. } => defaults.values().any(|d| *d == it.name),
            _ => return None,
        };
        if develop.contains(&it.name) {
            Some(1)
        } else if production.contains(&it.name) || default {
            Some(0)
        } else {
            None
        }
    }
}

/// The sidebar's sections, in their fixed order.
/// What each row is under the open preset (web: `sectionsOf`).
fn mark_preset_states(out: &mut [Section], view: Option<&Value>) {
    let Some(view) = view else { return };
    let states: HashMap<&str, &str> = view["branches"].as_array().map_or(HashMap::new(), |b| {
        b.iter().filter_map(|x| Some((x["name"].as_str()?, x["state"].as_str()?))).collect()
    });
    let hidden_tags: HashSet<&str> =
        view["hiddenTags"].as_array().map_or(HashSet::new(), |t| t.iter().filter_map(Value::as_str).collect());
    for s in out {
        for it in &mut s.items {
            it.state = match s.kind {
                SectionKind::Local | SectionKind::Remote | SectionKind::Gitflow => {
                    states.get(it.name.as_str()).filter(|x| **x != "shown").map(|x| x.to_string())
                }
                SectionKind::Tags => hidden_tags.contains(it.name.as_str()).then(|| "hidden".to_string()),
                _ => None,
            };
        }
    }
}

/// The sidebar marks the tab's own current branch and worktree. The core reads it once for every tab (web: `withActiveSidebar`).
pub(crate) fn with_active_sidebar(v: &mut Value, active: &str) {
    if active.is_empty() {
        return;
    }
    for b in v["locals"].as_array_mut().into_iter().flatten() {
        let checked_out = b["checkedOut"].as_str().map(str::to_string);
        b["isHead"] = Value::Bool(checked_out.as_deref() == Some(active));
        b["worktree"] = checked_out.filter(|c| c != active).map_or(Value::Null, Value::String);
    }
    for w in v["worktrees"].as_array_mut().into_iter().flatten() {
        w["isCurrent"] = Value::Bool(w["path"].as_str() == Some(active));
    }
}

pub(crate) fn sections_of(v: &Value, worktree: &str, view: Option<&Value>) -> Vec<Section> {
    let list = |key: &str| v[key].as_array().cloned().unwrap_or_default();
    let n = |b: &Value, key: &str| b[key].as_u64().unwrap_or(0) as u32;
    let locals = list("locals")
        .iter()
        .map(|b| SideItem {
            state: None,
            key: text(b, "fullName"),
            name: text(b, "name"),
            target: opt(b, "target"),
            time: b["tipTime"].as_i64().unwrap_or(0),
            kind: ItemKind::Local {
                full: text(b, "fullName"),
                is_head: b["isHead"].as_bool() == Some(true),
                upstream: opt(b, "upstream"),
                mismatch: opt(b, "upstreamMismatch"),
                ahead: n(b, "ahead"),
                behind: n(b, "behind"),
                gone: b["gone"].as_bool() == Some(true),
                summary: text(b, "summary"),
                author: text(b, "author"),
            },
        })
        .collect();
    let mut remotes = Vec::new();
    for r in list("remotes") {
        let remote = text(&r, "name");
        for b in r["branches"].as_array().map_or(&[][..], Vec::as_slice) {
            remotes.push(SideItem {
                state: None,
                key: text(b, "fullName"),
                name: text(b, "name").trim_start_matches(&format!("{remote}/")).to_string(),
                target: opt(b, "target"),
                time: b["tipTime"].as_i64().unwrap_or(0),
                kind: ItemKind::Remote {
                    remote: remote.clone(),
                    full: text(b, "fullName"),
                    summary: text(b, "summary"),
                    author: text(b, "author"),
                },
            });
        }
    }
    let worktrees = list("worktrees")
        .iter()
        .map(|w| SideItem {
            state: None,
            key: format!("wt:{}", text(w, "path")),
            name: text(w, "name"),
            target: opt(w, "head"),
            time: 0,
            kind: ItemKind::Worktree {
                path: text(w, "path"),
                branch: opt(w, "branch"),
                head: opt(w, "head"),
                is_main: w["isMain"].as_bool() == Some(true),
                is_current: w["isCurrent"].as_bool() == Some(true),
            },
        })
        .collect();
    let stashes = list("stashes")
        .iter()
        .map(|s| SideItem {
            state: None,
            key: format!("stash:{}", n(s, "index")),
            name: text(s, "message"),
            target: opt(s, "id"),
            time: s["time"].as_i64().unwrap_or(0),
            kind: ItemKind::Stash { index: n(s, "index"), message: text(s, "message") },
        })
        .collect();
    let tags = list("tags")
        .iter()
        .map(|t| SideItem {
            state: None,
            key: text(t, "fullName"),
            name: text(t, "name"),
            target: opt(t, "target"),
            time: t["time"].as_i64().unwrap_or(0),
            kind: ItemKind::Tag {
                annotated: t.get("annotation").is_some_and(|a| !a.is_null()),
                message: t["annotation"]["message"].as_str().map(str::to_string),
                tagger: t["annotation"]["tagger"]["name"]
                    .as_str()
                    .or_else(|| t["annotation"]["taggerName"].as_str())
                    .map(str::to_string),
            },
        })
        .collect();
    let subs: Vec<SideItem> = v["submodules"][worktree]
        .as_array()
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .map(|m| SideItem {
            state: None,
            key: format!("submodule:{}", text(m, "path")),
            name: text(m, "path"),
            target: None,
            time: 0,
            kind: ItemKind::Submodule {
                url: opt(m, "url"),
                recorded: text(m, "recorded"),
                head: opt(m, "head"),
                branch: opt(m, "branch"),
                status: text(m, "status"),
                real_name: text(m, "name"),
            },
        })
        .collect();
    let flow = crate::gitflow::Flow::of(&v["gitflow"]);
    let locals: Vec<SideItem> = locals;
    let flow_section = flow.map(|f| Section {
        kind: SectionKind::Gitflow,
        // Keyed apart from the Local panel's rows of the same branches.
        items: locals
            .iter()
            .filter(|b| f.classify(&b.name).is_some())
            .map(|b| SideItem { key: format!("gitflow:{}", b.key), ..b.clone() })
            .collect(),
        trunks: HashMap::new(),
    });
    let rank = trunk_ranker(v);
    let trunks = |items: &[SideItem]| items.iter().filter_map(|it| Some((it.key.clone(), rank(it)?))).collect();
    let plain = |kind, items| Section { kind, items, trunks: HashMap::new() };
    let mut out: Vec<Section> = flow_section.into_iter().collect();
    out.extend([
        Section { kind: SectionKind::Local, trunks: trunks(&locals), items: locals },
        Section { kind: SectionKind::Remote, trunks: trunks(&remotes), items: remotes },
        plain(SectionKind::Worktrees, worktrees),
        plain(SectionKind::Stashes, stashes),
        plain(SectionKind::Tags, tags),
    ]);
    if !subs.is_empty() {
        out.push(plain(SectionKind::Submodules, subs));
    }
    mark_preset_states(&mut out, view);
    out
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum FlatRow {
    Folder { key: String, name: String, depth: u8, collapsed: bool, remote: Option<String> },
    Item { key: String, item: Rc<SideItem>, depth: u8, label: String },
}

impl FlatRow {
    pub(super) fn key(&self) -> &str {
        match self {
            FlatRow::Folder { key, .. } | FlatRow::Item { key, .. } => key,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Panel {
    pub(super) kind: SectionKind,
    pub(super) collapsed: bool,
    /// What the filter leaves; the count the header shows.
    pub(super) matched: usize,
    pub(super) recent: bool,
    pub(super) filtering: bool,
    pub(super) rows: Vec<FlatRow>,
}

pub(crate) fn section_key(kind: SectionKind) -> String {
    format!("section:{}", kind.key())
}

fn folder_key(kind: SectionKind, path: &str) -> String {
    format!("{}:{path}", kind.key())
}

/// Case-insensitive, as the web UI's `localeCompare` with `sensitivity: 'base'` sorts names.
fn by_name(a: &str, b: &str) -> std::cmp::Ordering {
    a.to_lowercase().cmp(&b.to_lowercase())
}

#[derive(Default)]
struct Node<'a> {
    folders: BTreeMap<String, Node<'a>>,
    items: Vec<&'a SideItem>,
}

fn walk(
    n: &Node<'_>,
    depth: u8,
    prefix: &str,
    s: &Section,
    filtering: bool,
    collapsed: &HashSet<String>,
    out: &mut Vec<FlatRow>,
) {
    let kind = s.kind;
    enum Entry<'b, 'a> {
        Folder(&'b str, &'b Node<'a>),
        Leaf(&'a SideItem, &'a str),
    }
    let mut entries: Vec<Entry<'_, '_>> = n.folders.iter().map(|(k, v)| Entry::Folder(k, v)).collect();
    entries.extend(n.items.iter().map(|i| Entry::Leaf(i, i.name.rsplit('/').next().unwrap_or(&i.name))));
    // One alphabetical list per level, folders and branches mixed; the trunk branches lead it.
    let name_of = |e: &Entry<'_, '_>| match e {
        Entry::Folder(f, _) => f.to_string(),
        Entry::Leaf(_, n) => n.to_string(),
    };
    let rank = |e: &Entry<'_, '_>| match e {
        Entry::Leaf(it, _) => s.trunks.get(&it.key).copied().unwrap_or(u8::MAX),
        Entry::Folder(..) => u8::MAX,
    };
    entries.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| by_name(&name_of(a), &name_of(b))));
    for e in entries {
        match e {
            Entry::Leaf(item, name) => out.push(FlatRow::Item {
                key: item.key.clone(),
                item: Rc::new(item.clone()),
                depth,
                label: name.to_string(),
            }),
            Entry::Folder(folder, child) => {
                let path = if prefix.is_empty() { folder.to_string() } else { format!("{prefix}/{folder}") };
                let key = folder_key(kind, &path);
                let closed = !filtering && collapsed.contains(&key);
                let remote = (kind == SectionKind::Remote && depth == 1).then(|| folder.to_string());
                out.push(FlatRow::Folder { key, name: folder.to_string(), depth, collapsed: closed, remote });
                if !closed {
                    walk(child, depth + 1, &path, s, filtering, collapsed, out);
                }
            }
        }
    }
}

/// The panels that start newest first, Tags alone (the latest release on top); the rest start as a tree (web: `defaultSort`).
pub(super) fn default_recent() -> HashSet<SectionKind> {
    HashSet::from([SectionKind::Tags])
}

/// A case-insensitive substring filter over every panel, forcing open the parents of a
/// match. `tree` sort nests by `/`; `recent` is flat, newest first (a remote's stays grouped) (web: `buildPanels`).
pub(super) fn build_panels(
    sections: &[Section],
    filter: &str,
    recent: &HashSet<SectionKind>,
    collapsed: &HashSet<String>,
) -> Vec<Panel> {
    let q = filter.trim().to_lowercase();
    sections
        .iter()
        .map(|s| {
            let matched: Vec<&SideItem> = if q.is_empty() {
                s.items.iter().collect()
            } else {
                s.items.iter().filter(|i| i.full_name().to_lowercase().contains(&q)).collect()
            };
            let is_recent = s.kind.nests() && recent.contains(&s.kind);
            let closed = collapsed.contains(&section_key(s.kind));
            let mut panel = Panel {
                kind: s.kind,
                collapsed: closed,
                matched: matched.len(),
                recent: is_recent,
                filtering: !q.is_empty(),
                rows: Vec::new(),
            };
            if closed {
                return panel;
            }
            let item = |it: &SideItem, depth: u8, label: String| FlatRow::Item {
                key: it.key.clone(),
                item: Rc::new(it.clone()),
                depth,
                label,
            };
            if !s.kind.nests() {
                panel.rows = matched.iter().map(|it| item(it, 1, it.name.clone())).collect();
                return panel;
            }
            let newest = |a: &&SideItem, b: &&SideItem| b.time.cmp(&a.time).then_with(|| by_name(&a.name, &b.name));
            if is_recent && s.kind == SectionKind::Remote {
                let mut groups: BTreeMap<String, Vec<&SideItem>> = BTreeMap::new();
                for it in &matched {
                    if let ItemKind::Remote { remote, .. } = &it.kind {
                        groups.entry(remote.clone()).or_default().push(it);
                    }
                }
                let mut ordered: Vec<(String, Vec<&SideItem>)> = groups.into_iter().collect();
                let top = |items: &[&SideItem]| items.iter().map(|i| i.time).max().unwrap_or(0);
                ordered.sort_by(|a, b| top(&b.1).cmp(&top(&a.1)).then_with(|| by_name(&a.0, &b.0)));
                for (remote, mut items) in ordered {
                    let key = folder_key(s.kind, &remote);
                    let fc = q.is_empty() && collapsed.contains(&key);
                    panel.rows.push(FlatRow::Folder {
                        key,
                        name: remote.clone(),
                        depth: 1,
                        collapsed: fc,
                        remote: Some(remote),
                    });
                    if fc {
                        continue;
                    }
                    items.sort_by(newest);
                    panel.rows.extend(items.iter().map(|it| item(it, 2, it.name.clone())));
                }
                return panel;
            }
            if is_recent {
                let mut items = matched.clone();
                items.sort_by(newest);
                panel.rows = items.iter().map(|it| item(it, 1, it.full_name())).collect();
                return panel;
            }
            let mut root = Node::default();
            for it in &matched {
                let mut parts: Vec<&str> = it.name.split('/').collect();
                parts.pop();
                let mut n = &mut root;
                if let ItemKind::Remote { remote, .. } = &it.kind {
                    n = n.folders.entry(remote.clone()).or_default();
                }
                for p in parts {
                    n = n.folders.entry(p.to_string()).or_default();
                }
                n.items.push(it);
            }
            walk(&root, 1, "", s, !q.is_empty(), collapsed, &mut panel.rows);
            panel
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct PanelSpec {
    pub(super) collapsed: bool,
    pub(super) weight: Option<f32>,
}

/// Heights for `avail` px. A collapsed panel is its header; the open ones share the
/// rest by weight, none under the minimum; too short for the minimums, they share it evenly (web: `layoutPanels`).
pub(super) fn layout_panels(avail: f32, panels: &[PanelSpec]) -> Vec<f32> {
    let open: Vec<usize> = (0..panels.len()).filter(|i| !panels[*i].collapsed).collect();
    let space = (avail - (panels.len() - open.len()) as f32 * HEADER_H).max(0.);
    let known: Vec<f32> = open.iter().filter_map(|i| panels[*i].weight).collect();
    let fallback = if known.is_empty() { DEFAULT_WEIGHT } else { known.iter().sum::<f32>() / known.len() as f32 };
    let w = |i: usize| panels[i].weight.unwrap_or(fallback);
    let mut heights = vec![HEADER_H; panels.len()];
    if open.is_empty() {
        return heights;
    }
    if space <= open.len() as f32 * MIN_PANEL_H {
        let mut left = space;
        for (k, i) in open.iter().enumerate() {
            let h = if k + 1 == open.len() {
                HEADER_H.max(left)
            } else {
                HEADER_H.max((left / (open.len() - k) as f32).floor())
            };
            left -= h;
            heights[*i] = h;
        }
        return heights;
    }
    let mut free = open;
    let mut left = space;
    loop {
        let total: f32 = free.iter().map(|i| w(*i)).sum();
        let small: Vec<usize> = free.iter().copied().filter(|i| left * w(*i) / total < MIN_PANEL_H).collect();
        if small.is_empty() {
            let mut used = 0.;
            let count = free.len();
            for (k, i) in free.iter().enumerate() {
                let h = if k + 1 == count { left - used } else { (left * w(*i) / total).floor() };
                used += h;
                heights[*i] = h;
            }
            return heights;
        }
        for i in &small {
            heights[*i] = MIN_PANEL_H;
            left -= MIN_PANEL_H;
        }
        free.retain(|i| !small.contains(i));
        if free.is_empty() {
            return heights;
        }
    }
}

/// The panel a panel's bottom divider trades height with: the next open one, when it's open itself.
pub(super) fn divider_targets(panels: &[PanelSpec]) -> Vec<Option<usize>> {
    panels
        .iter()
        .enumerate()
        .map(|(i, p)| {
            if p.collapsed {
                None
            } else {
                panels.iter().enumerate().skip(i + 1).find(|(_, q)| !q.collapsed).map(|(j, _)| j)
            }
        })
        .collect()
}

/// A divider moved by `delta` px: neither panel goes under the minimum.
pub(super) fn resize_pair(upper: f32, lower: f32, delta: f32) -> (f32, f32) {
    let d = delta.round().min(lower - MIN_PANEL_H).max(MIN_PANEL_H - upper);
    (upper + d, lower - d)
}

/// Git's "On <branch>: " or "WIP on <branch>: " split off, the branch dimmed after it (web: `stashLabel`).
pub(crate) fn stash_label(message: &str) -> (String, Option<String>) {
    let rest = message.strip_prefix("WIP on ").or_else(|| message.strip_prefix("On "));
    match rest.and_then(|r| r.split_once(": ")) {
        Some((branch, text)) if !branch.contains(':') && !branch.is_empty() => {
            (if text.is_empty() { message.to_string() } else { text.to_string() }, Some(branch.to_string()))
        }
        _ => (message.to_string(), None),
    }
}
