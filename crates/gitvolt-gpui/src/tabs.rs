//! The tab strip's state: the profile's `tabs`, `activeTab`, `closedTabs`, `tabGroups` and `savedGroups`
//! (`ui/src/app/tabs.ts`, `tabGroups.ts`), restored at the start and saved as they change; tab groups' chips and menu. The strip itself is `strip`.

pub(crate) mod strip;

use crate::app::{GitVolt, OpenAs, icon};
use crate::settings::array_at;
use crate::theme;
use crate::ui::input::{InputEvent, TextInput};
use crate::ui::menu::{MenuRow, Variant};
use crate::ui::modal::{self, Modal};
use crate::ui::{arm, controls};
use gpui::prelude::*;
use gpui::*;
use serde_json::{Value, json};
use std::rc::Rc;

/// `MAX_CLOSED` and what `closedTabs` holds.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ClosedTab {
    pub(crate) path: String,
    pub(crate) alias: Option<String>,
    pub(crate) index: usize,
}

pub(crate) const GROUP_COLORS: [&str; 9] =
    ["blue", "purple", "cyan", "orange", "yellow", "pink", "green", "gray", "red"];

pub(crate) fn new_tab_state_id() -> String {
    crate::settings::themes::new_custom_id().replace("custom-", "tab-")
        + &format!("{:x}", crate::format::now() as u64 ^ next())
}

fn new_group_id() -> String {
    new_tab_state_id().replace("tab-", "group-")
}

fn next() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(1);
    N.fetch_add(1, Ordering::Relaxed)
}

/// A group with no name goes by its colour (web: `colorLabel`).
pub(crate) fn color_label(c: &str) -> String {
    let mut s = c.chars();
    s.next().map_or(String::new(), |f| f.to_uppercase().chain(s).collect())
}

fn group_label(g: &Value) -> String {
    let name = g["name"].as_str().unwrap_or_default();
    if name.is_empty() { color_label(g["color"].as_str().unwrap_or("gray")) } else { name.to_string() }
}

/// `normalizeGroups`, on the tabs' ids in strip order: groups list only open tabs, in strip order, each in at most one;
/// empty ones go. Whether anything changed.
fn normalize_groups(groups: &mut Vec<Value>, order: &[String]) {
    let mut taken: Vec<String> = Vec::new();
    groups.retain_mut(|g| {
        let want: Vec<String> = g["tabs"]
            .as_array()
            .map_or(Vec::new(), |t| t.iter().filter_map(|x| x.as_str().map(str::to_string)).collect());
        let tabs: Vec<String> = order.iter().filter(|id| want.contains(id) && !taken.contains(id)).cloned().collect();
        taken.extend(tabs.iter().cloned());
        g["tabs"] = json!(tabs);
        !tabs.is_empty()
    });
}

/// Contiguity: each group's tabs, all at its first tab's place.
fn contiguous(order: &[String], groups: &[Value]) -> Vec<String> {
    let group_of =
        |id: &str| groups.iter().position(|g| g["tabs"].as_array().is_some_and(|t| t.iter().any(|x| x == id)));
    let mut out: Vec<String> = Vec::new();
    let mut done: Vec<usize> = Vec::new();
    for id in order {
        match group_of(id) {
            None => out.push(id.clone()),
            Some(g) if done.contains(&g) => {}
            Some(g) => {
                done.push(g);
                out.extend(order.iter().filter(|x| group_of(x) == Some(g)).cloned());
            }
        }
    }
    out
}

/// The path a saved tab opens. An empty worktree is none: up to 2.3 a tab that couldn't be opened was saved with one.
fn saved_path(t: &Value) -> Option<&str> {
    t["worktree"].as_str().filter(|w| !w.is_empty()).or(t["path"].as_str())
}

impl crate::app::Tab {
    /// The repository and worktree it's saved with; `None` for an Open tab, and a remote repository's, which is saved with
    /// its connection (`GitVolt::connection_of`). One that couldn't be opened (its drive isn't there, say) has the path it
    /// was asked for.
    pub(crate) fn saved_place(&self) -> Option<(&str, Option<&str>)> {
        match &self.unopened {
            _ if self.remote.is_some() => None,
            Some(path) => Some((path, None)),
            None if self.is_open_tab() => None,
            None => Some((&self.repo_path, Some(&self.worktree))),
        }
    }
}

impl GitVolt {
    pub(crate) fn groups(&self) -> Vec<Value> {
        self.profile["tabGroups"].as_array().cloned().unwrap_or_default()
    }

    fn group_of_tab(&self, state_id: &str) -> Option<Value> {
        self.groups().into_iter().find(|g| g["tabs"].as_array().is_some_and(|t| t.iter().any(|x| x == state_id)))
    }

    fn next_group_color(&self) -> &'static str {
        let groups = self.groups();
        GROUP_COLORS
            .iter()
            .find(|c| !groups.iter().any(|g| g["color"] == **c))
            .copied()
            .unwrap_or(GROUP_COLORS[groups.len() % GROUP_COLORS.len()])
    }

    /// What the profile says of the tabs: saved as they change, so a restart finds them.
    pub(crate) fn save_tabs(&mut self, cx: &mut Context<Self>) {
        if self.profile.is_null() || self.restoring_tabs {
            return;
        }
        let order: Vec<String> = self.tabs.iter().map(|t| t.state_id.clone()).collect();
        let mut groups = self.groups();
        normalize_groups(&mut groups, &order);
        let want = contiguous(&order, &groups);
        let active_id = self.tabs.get(self.active).map(|t| t.state_id.clone());
        if want != order {
            self.tabs.sort_by_key(|t| want.iter().position(|x| *x == t.state_id));
            self.active = self.tabs.iter().position(|t| Some(&t.state_id) == active_id.as_ref()).unwrap_or(self.active);
        }
        let tabs: Vec<Value> = self.tabs.iter().filter_map(|t| self.saved_tab(t)).collect();
        let closed: Vec<Value> =
            self.closed_tabs.iter().map(|c| json!({ "path": c.path, "alias": c.alias, "index": c.index })).collect();
        self.update_profile(
            move |p| {
                p["tabs"] = json!(tabs);
                p["activeTab"] = json!(active_id);
                p["closedTabs"] = json!(closed);
                p["tabGroups"] = json!(groups);
            },
            cx,
        );
        self.fetch_if_due(cx);
    }

    /// A tab as the profile keeps it (`TabState`). Another machine's has no path outside `remote`: a version that doesn't
    /// know that field shows an Open tab there, not a repository of this machine that happens to be at the same path.
    fn saved_tab(&self, t: &crate::app::Tab) -> Option<Value> {
        if t.remote.is_some() || t.reconnect.is_some() {
            let remote = self.connection_of(t)?;
            return Some(json!({ "id": t.state_id, "kind": "open", "path": null, "alias": t.alias, "remote": remote }));
        }
        Some(match t.saved_place() {
            Some((path, worktree)) => {
                json!({ "id": t.state_id, "kind": "repo", "path": path, "alias": t.alias, "worktree": worktree })
            }
            None => json!({ "id": t.state_id, "kind": "open", "path": null, "alias": t.alias }),
        })
    }

    /// How a tab's machine is reached and the worktree it shows there (`RemoteConnection`); `None` for one of this machine.
    fn connection_of(&self, t: &crate::app::Tab) -> Option<Value> {
        if let Some(c) = &t.reconnect {
            return Some(c.clone());
        }
        let mut c = self.reached.get(t.conn.as_ref()?.as_ref())?.clone();
        c["path"] = json!(t.worktree);
        Some(c)
    }

    /// The profile's tabs, in their order, each opened anew. Another machine's waits for its Connect: nothing contacts the
    /// machine before (`open::remote::waiting`).
    pub(crate) fn restore_tabs(&mut self, extra: Option<String>, cx: &mut Context<Self>) {
        let list = self.profile["tabs"].as_array().cloned().unwrap_or_default();
        let active = self.profile["activeTab"].as_str().map(str::to_string);
        self.closed_tabs = self.profile["closedTabs"].as_array().map_or(Vec::new(), |l| {
            l.iter()
                .filter_map(|c| {
                    Some(ClosedTab {
                        path: c["path"].as_str()?.to_string(),
                        alias: c["alias"].as_str().map(str::to_string),
                        index: c["index"].as_u64().unwrap_or(0) as usize,
                    })
                })
                .collect()
        });
        let wanted: Vec<Wanted> = list
            .iter()
            .map(|t| Wanted {
                id: t["id"].as_str().unwrap_or_default().to_string(),
                kind: t["kind"].as_str().unwrap_or("repo").to_string(),
                path: saved_path(t).map(str::to_string).filter(|_| !t["remote"].is_object()),
                alias: t["alias"].as_str().map(str::to_string),
                remote: Some(t["remote"].clone()).filter(Value::is_object),
            })
            .collect();
        if wanted.is_empty() && extra.is_none() {
            self.open_blank_tab(cx);
            return;
        }
        self.restoring_tabs = true;
        self.asked_infos = false;
        self.shown_worktree = None;
        // The one to show opens first, and alone; the others behind it a few at a time, each in the strip as it
        // opens, in the background until shown (`show_stale`). A path asked for is shown instead, once all are in.
        let shown = if extra.is_some() { None } else { wanted.iter().position(|w| Some(&w.id) == active.as_ref()) };
        for (i, w) in wanted.iter().enumerate() {
            if w.remote.is_some() || (w.path.is_none() && w.kind == "open") {
                self.place_restored(&wanted, i, None, shown, cx);
            }
        }
        // A test opens no repository here.
        if cfg!(test) {
            self.restoring_tabs = false;
            return;
        }
        let mut jobs: Vec<(Option<usize>, String)> =
            wanted.iter().enumerate().filter_map(|(i, w)| Some((Some(i), w.path.clone()?))).collect();
        if let Some(at) = jobs.iter().position(|j| j.0.is_some() && j.0 == shown) {
            let job = jobs.remove(at);
            jobs.insert(0, job);
        }
        if let Some(path) = extra.clone() {
            jobs.insert(0, (None, path));
        }
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        let (graph_tx, graph_rx) = futures::channel::oneshot::channel();
        self.restore_graph = Some(graph_tx);
        let api = self.api.clone();
        self.rt.spawn(async move {
            use futures::StreamExt;
            let (watch_tx, watch_rx) = futures::channel::mpsc::unbounded::<u32>();
            let mut jobs = jobs.into_iter();
            // The shown tab's watch runs alone, and its graph: the others' first passes (a `git status` in each
            // worktree) wait for both.
            let mut first_watch = None;
            if let Some((i, path)) = jobs.next() {
                let opened = open_one(&api, path).await;
                if let Ok(o) = &opened {
                    let api = api.clone();
                    let repo = o.id;
                    // Its watch reads the worktree shown first, the others' after.
                    api.show_worktree(repo, &o.worktree);
                    first_watch = Some((repo, tokio::spawn(async move { watch_one(&api, repo).await })));
                }
                tx.unbounded_send((i, opened)).ok();
            }
            let watcher = {
                let api = api.clone();
                tokio::spawn(async move {
                    let mut seen = std::collections::HashSet::new();
                    if let Some((repo, first)) = first_watch {
                        seen.insert(repo);
                        first.await.ok();
                    }
                    tokio::time::timeout(RESTORE_GRAPH_WAIT, graph_rx).await.ok();
                    watch_rx
                        .filter(move |repo| std::future::ready(seen.insert(*repo)))
                        .map(|repo| {
                            let api = api.clone();
                            async move { watch_one(&api, repo).await }
                        })
                        .buffer_unordered(RESTORE_WATCHES)
                        .for_each(|_| std::future::ready(()))
                        .await;
                })
            };
            futures::stream::iter(jobs)
                .map(|(i, path)| {
                    let api = api.clone();
                    async move { (i, open_one(&api, path).await) }
                })
                .buffer_unordered(RESTORE_OPENS)
                .for_each(|(i, opened)| {
                    if let Ok(o) = &opened {
                        watch_tx.unbounded_send(o.id).ok();
                    }
                    tx.unbounded_send((i, opened)).ok();
                    std::future::ready(())
                })
                .await;
            drop((tx, watch_tx));
            watcher.await.ok();
        });
        cx.spawn(async move |this, cx| {
            use futures::StreamExt;
            let mut extra_opened = None;
            while let Some((i, opened)) = rx.next().await {
                let placed = this.update(cx, |this, cx| match i {
                    Some(i) => this.place_restored(&wanted, i, Some(opened), shown, cx),
                    None => extra_opened = opened.ok(),
                });
                if placed.is_err() {
                    return;
                }
            }
            this.update(cx, |this, cx| {
                if let Some(o) = extra_opened {
                    let existing = this.tabs.iter().position(|t| {
                        !t.is_open_tab() && crate::app::core_repo(t.id) == o.id && t.worktree == o.worktree
                    });
                    this.active = existing.unwrap_or_else(|| {
                        let at = this.tabs.len();
                        this.add_opened_tab(o, None, None, at, cx);
                        at
                    });
                } else if let (Some(path), None) = (extra.as_ref(), shown) {
                    this.open(path.clone(), cx);
                }
                this.restoring_tabs = false;
                if this.tabs.is_empty() {
                    this.open_blank_tab(cx);
                }
                // No graph to wait for.
                if this.tabs.get(this.active).is_none_or(|t| t.is_open_tab()) {
                    this.restore_graph = None;
                }
                this.active = this.active.min(this.tabs.len().saturating_sub(1));
                this.save_tabs(cx);
                crate::bench::mark("tabs_restored");
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Saved tab `i` in the strip, after the saved tabs before it and before those after it that are in already, so
    /// they keep their order whatever order they open in. `opened`: `None` for an Open tab, and another
    /// machine's. The tab shown stays so; `shown` is, once in. The others are in the background, read once shown.
    fn place_restored(
        &mut self,
        wanted: &[Wanted],
        i: usize,
        opened: Option<Result<Opened, String>>,
        shown: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let Wanted { id: state_id, kind, path, alias, remote } = wanted[i].clone();
        let later: std::collections::HashSet<&str> = wanted[i + 1..].iter().map(|w| w.id.as_str()).collect();
        let at = self.tabs.iter().position(|t| later.contains(t.state_id.as_str())).unwrap_or(self.tabs.len());
        let kept = self.tabs.get(self.active).map(|t| t.id);
        match opened {
            _ if remote.is_some() => {
                let mut tab = self.new_waiting_tab(remote.unwrap_or_default(), alias, cx);
                tab.state_id = state_id;
                self.tabs.insert(at, tab);
            }
            Some(Ok(o)) => {
                self.add_tab_on(o, alias, Some(state_id), at, shown != Some(i), cx);
            }
            None if kind == "open" => {
                self.open_blank_tab_at(at, cx);
                self.tabs[at].state_id = state_id;
            }
            // It stays in the strip and the profile, saying why, and comes back if the repository does.
            Some(Err(error)) => {
                let path = path.unwrap_or_default();
                self.open_blank_tab_at(at, cx);
                let name = crate::os_path::basename(&path).to_string();
                let tab = &mut self.tabs[at];
                tab.state_id = state_id;
                tab.name = alias.clone().unwrap_or(name).into();
                tab.alias = alias;
                if let Some(screen) = tab.open_screen.as_mut() {
                    screen.error = Some(format!("Couldn't open {path}: {error}"));
                }
                tab.unopened = Some(path);
            }
            None => return,
        }
        self.active = if shown == Some(i) {
            at
        } else {
            kept.and_then(|id| self.tabs.iter().position(|t| t.id == id)).unwrap_or(at)
        };
        cx.notify();
    }

    /// "Open all" on a group of repositories: each path of `repos` in a tab group with its group's `id`, `name` and
    /// `color` (web: `openAllTabs`). Their tabs are there at once, the first shown, and each opens apart from the others:
    /// one slow to open, or that can't be, holds up none.
    pub(crate) fn open_all(&mut self, from: u32, repos: Vec<(Value, String)>, cx: &mut Context<Self>) {
        use futures::StreamExt;
        let jobs = self.place_all(from, repos, cx);
        let (api, (watch_tx, watch_rx)) = (self.api.clone(), futures::channel::mpsc::unbounded::<u32>());
        self.rt.spawn(async move {
            let watch = |repo| {
                let api = api.clone();
                async move { watch_one(&api, repo).await }
            };
            watch_rx.map(watch).buffer_unordered(RESTORE_WATCHES).for_each(|_| std::future::ready(())).await;
        });
        cx.spawn(async move |this, cx| {
            let open = |(state, path): (String, String)| {
                let (this, mut cx, watch_tx) = (this.clone(), cx.clone(), watch_tx.clone());
                async move {
                    let Ok(Some(read)) = this.update(&mut cx, |v, _| v.open_placed(&state, path)) else { return };
                    let opened = read.await.unwrap_or_else(|e| Err(e.to_string()));
                    if let Ok(Some(repo)) = this.update(&mut cx, |v, cx| v.placed_opened(&state, opened, cx)) {
                        watch_tx.unbounded_send(repo).ok();
                    }
                }
            };
            futures::stream::iter(jobs).map(open).buffer_unordered(RESTORE_OPENS).collect::<()>().await;
        })
        .detach();
    }

    /// `open_all`'s tabs: made where Open tab `from` was or, their tab group open already, going on at its end. A path a
    /// tab shows keeps that tab, which joins the tab group too, unless it's in another. Those to open now, by their state
    /// id: saved as a tab that couldn't be opened is, they're this profile's even if another comes up first.
    fn place_all(&mut self, from: u32, repos: Vec<(Value, String)>, cx: &mut Context<Self>) -> Vec<(String, String)> {
        // Out of the group it's in, which stays before the one opened.
        if let Some(state) = self.tabs.iter().find(|t| t.id == from).map(|t| t.state_id.clone())
            && self.group_of_tab(&state).is_some()
        {
            self.tab_remove_from_group(state, cx);
        }
        let place = |tabs: &[crate::app::Tab]| tabs.iter().position(|t| t.id == from).unwrap_or(tabs.len());
        let (mut jobs, mut first) = (Vec::new(), None);
        for (of, path) in repos {
            let shows = |t: &&mut crate::app::Tab| match &t.unopened {
                Some(p) => *p == path,
                None => !t.is_open_tab() && t.remote.is_none() && t.worktree == path,
            };
            let state = match self.tabs.iter_mut().find(shows) {
                Some(t) => {
                    if t.unopened.is_some() && !t.opening {
                        t.opening = true;
                        jobs.push((t.state_id.clone(), path));
                    }
                    t.state_id.clone()
                }
                None => {
                    let mut tab = self.new_open_tab(cx);
                    tab.name = crate::os_path::basename(&path).to_string().into();
                    tab.unopened = Some(path.clone());
                    tab.opening = true;
                    let state = tab.state_id.clone();
                    self.tabs.insert(place(&self.tabs), tab);
                    jobs.push((state.clone(), path));
                    state
                }
            };
            let id = of["id"].as_str().unwrap_or_default();
            let mut groups = self.groups();
            if self.group_of_tab(&state).is_none() {
                if let Some(last) = self.group_last_tab(id) {
                    self.move_tab_after(&state, &last);
                } else if let Some(at) = self.tabs.iter().position(|t| t.state_id == state && t.id != from) {
                    let tab = self.tabs.remove(at);
                    self.tabs.insert(place(&self.tabs), tab);
                }
                match groups.iter_mut().find(|g| g["id"] == id) {
                    Some(g) => array_at(&mut g["tabs"]).push(json!(state)),
                    None => groups.push(json!({ "id": id, "name": of["name"], "color": of["color"], "tabs": [state] })),
                }
            }
            if let Some(g) = groups.iter_mut().find(|g| g["id"] == id) {
                g["collapsed"] = json!(false);
            }
            self.profile["tabGroups"] = json!(groups);
            first.get_or_insert(state);
        }
        // Unless it was a tab that couldn't be opened, and is one of them.
        self.tabs.retain(|t| t.id != from || t.opening);
        self.active = self.tabs.iter().position(|t| Some(&t.state_id) == first.as_ref()).unwrap_or(0);
        self.save_tabs(cx);
        cx.notify();
        jobs
    }

    /// The tab `state` of `open_all`'s, while it's there and waits for its repository.
    fn placed(&self, state: &str) -> Option<usize> {
        self.tabs.iter().position(|t| t.opening && t.state_id == state)
    }

    /// Opens `path` for `open_all`'s tab `state`, unless it's gone.
    fn open_placed(
        &self,
        state: &str,
        path: String,
    ) -> Option<impl Future<Output = Result<Result<Opened, String>, tokio::task::JoinError>> + use<>> {
        self.placed(state)?;
        let api = self.api.clone();
        let read = self.rt.spawn(async move { open_one(&api, path).await });
        // A test waits for the read here, as `open_as` does.
        #[cfg(test)]
        let read = std::future::ready(self.rt.block_on(read));
        Some(read)
    }

    /// `open_all`'s tab `state` becomes the repository opened, to be watched now, or says why it couldn't be. Closed
    /// meanwhile, or another profile's tabs up, the repository is let go.
    fn placed_opened(&mut self, state: &str, opened: Result<Opened, String>, cx: &mut Context<Self>) -> Option<u32> {
        let Some(at) = self.placed(state) else {
            // Opened by other means meanwhile, the tab holds it.
            if let Ok(o) = opened
                && !self.tabs.iter().any(|t| t.state_id == state)
            {
                self.let_go_repo(state.to_string(), o.id);
            }
            return None;
        };
        let o = match opened {
            Ok(o) => o,
            Err(error) => {
                let tab = &mut self.tabs[at];
                tab.opening = false;
                let path = tab.unopened.clone().unwrap_or_default();
                let id = tab.id;
                if let Some(screen) = tab.open_screen.as_mut() {
                    screen.error = Some(format!("Couldn't open {path}: {error}"));
                }
                self.fill_open_tab(id, cx);
                return None;
            }
        };
        self.note_recent(&o.path, &o.name);
        let (repo, active) = (o.id, self.tabs.get(self.active).map(|t| t.state_id.clone()));
        let gone = self.tabs.remove(at);
        let shows =
            |t: &&crate::app::Tab| !t.is_open_tab() && crate::app::core_repo(t.id) == o.id && t.worktree == o.worktree;
        // By another path to it (a link), a tab may show it already: that one stays, in this one's group unless it's in
        // another.
        let now = match self.tabs.iter().find(shows).map(|t| t.state_id.clone()) {
            Some(other) => {
                if self.group_of_tab(&other).is_none() {
                    let mut groups = self.groups();
                    for t in groups.iter_mut().flat_map(|g| array_at(&mut g["tabs"])).filter(|t| **t == state) {
                        *t = json!(other);
                    }
                    self.profile["tabGroups"] = json!(groups);
                }
                other
            }
            None => self.add_tab_on(o, gone.alias, Some(gone.state_id), at, active.as_deref() != Some(state), cx),
        };
        let active = active.map(|a| if a == state { now } else { a });
        self.active = self.tabs.iter().position(|t| Some(&t.state_id) == active.as_ref()).unwrap_or(0);
        self.save_tabs(cx);
        cx.notify();
        Some(repo)
    }

    /// Every tab closes, asking first where there's unsaved work; the other profile's come up (web: `switchProfile`).
    fn switch_profile(&mut self, id: String, cx: &mut Context<Self>) {
        if self.ask_unsaved(
            {
                let id = id.clone();
                move |v, cx| v.switch_profile(id.clone(), cx)
            },
            cx,
        ) {
            return;
        }
        let api = self.api.clone();
        let read = self.rt.spawn(async move { api.dispatch(gitvolt_core::api::Request::SwitchProfile { id }).await });
        cx.spawn(async move |this, cx| {
            let answer = read.await;
            this.update(cx, |this, cx| match answer {
                Ok(Ok(state)) => this.adopt_state(state, cx),
                Ok(Err(e)) => crate::ui::toast::show(e.message, cx),
                Err(e) => crate::ui::toast::show(e.to_string(), cx),
            })
            .ok();
        })
        .detach();
    }

    /// A profile's state becomes what's on screen.
    pub(crate) fn adopt_state(&mut self, state: Value, cx: &mut Context<Self>) {
        self.flush_drafts();
        // Tabs on repositories the next profile doesn't show stop being watched.
        let api = self.api.clone();
        let ids: Vec<u32> =
            self.tabs.iter().filter(|t| !t.is_open_tab()).map(|t| crate::app::core_repo(t.id)).collect();
        for t in self.tabs.iter().filter(|t| !t.is_open_tab()) {
            self.release_repo(t.state_id.clone());
        }
        self.rt.spawn(async move {
            for repo in ids {
                api.dispatch(gitvolt_core::api::Request::UnwatchRepo { repo }).await.ok();
            }
        });
        // Another machine's connections end with them, and starts in progress.
        for t in &self.tabs {
            t.stop_connecting();
        }
        self.tabs.clear();
        self.active = 0;
        self.drop_idle_connections(cx);
        self.profile = state["profile"].clone();
        self.settings = state["settings"].clone();
        self.profiles = state["profiles"].clone();
        self.settings_profile_switched();
        self.colours_cache.borrow_mut().clear();
        self.apply_profile_layout();
        self.settings_changed(cx);
        self.restore_tabs(None, cx);
        cx.notify();
    }

    fn create_profile(&mut self, name: String, color: String, cx: &mut Context<Self>) {
        let api = self.api.clone();
        let read =
            self.rt.spawn(async move { api.dispatch(gitvolt_core::api::Request::CreateProfile { name, color }).await });
        cx.spawn(async move |this, cx| {
            let answer = read.await;
            this.update(cx, |this, cx| match answer {
                Ok(Ok(meta)) => {
                    let id = meta["id"].as_str().unwrap_or_default().to_string();
                    if let Some(l) = this.profiles.as_array_mut() {
                        l.push(meta);
                    }
                    this.switch_profile(id, cx);
                }
                Ok(Err(e)) => crate::ui::toast::show(e.message, cx),
                Err(e) => crate::ui::toast::show(e.to_string(), cx),
            })
            .ok();
        })
        .detach();
    }

    fn delete_profile(&mut self, id: String, cx: &mut Context<Self>) {
        let api = self.api.clone();
        let read = self.rt.spawn(async move { api.dispatch(gitvolt_core::api::Request::DeleteProfile { id }).await });
        cx.spawn(async move |this, cx| {
            let answer = read.await;
            this.update(cx, |this, cx| match answer {
                Ok(Ok(list)) => {
                    this.profiles = list;
                    cx.notify();
                }
                Ok(Err(e)) => crate::ui::toast::show(e.message, cx),
                Err(e) => crate::ui::toast::show(e.to_string(), cx),
            })
            .ok();
        })
        .detach();
    }

    /// The switcher's menu: each profile, New, Edit, Delete.
    pub(crate) fn profile_rows(&self, this: &WeakEntity<GitVolt>) -> Vec<MenuRow> {
        let current = self.profile["id"].as_str().unwrap_or_default().to_string();
        let list = self.profiles.as_array().cloned().unwrap_or_default();
        let label = |p: &Value| {
            let n = p["name"].as_str().unwrap_or_default().trim();
            if n.is_empty() { "Unnamed profile".to_string() } else { n.to_string() }
        };
        let mut rows: Vec<MenuRow> = list
            .iter()
            .map(|p| {
                let id = p["id"].as_str().unwrap_or_default().to_string();
                let on = id == current;
                let swatch = p["color"].as_str().and_then(theme::Col::parse).map_or(theme::blue(), theme::Col::hsla);
                let weak = this.clone();
                let id2 = id.clone();
                MenuRow::action(format!("profile.{id}"), label(p), "", "", move |_, cx| {
                    let id = id2.clone();
                    weak.update(cx, |v, cx| {
                        if v.profile["id"] != id.as_str() {
                            v.switch_profile(id, cx);
                        }
                    })
                    .ok();
                })
                .dot(swatch, on)
            })
            .collect();
        rows.push(MenuRow::Separator);
        let weak = this.clone();
        rows.push(MenuRow::action(
            "profile.new",
            "New profile…",
            "plus",
            "Create a profile with its own tabs, recent repos and settings",
            move |window, cx| {
                weak.update(cx, |v, cx| v.open_profile_dialog(true, window, cx)).ok();
            },
        ));
        let weak = this.clone();
        rows.push(MenuRow::action(
            "profile.rename",
            "Edit profile…",
            "pencil",
            "Change this profile's name and color",
            move |window, cx| {
                weak.update(cx, |v, cx| v.open_profile_dialog(false, window, cx)).ok();
            },
        ));
        let others: Vec<&Value> = list.iter().filter(|p| p["id"] != current.as_str()).collect();
        if !others.is_empty() {
            let sub: Vec<MenuRow> = others.into_iter().map(|p| {
                let (id, name) = (p["id"].as_str().unwrap_or_default().to_string(), label(p));
                let weak = this.clone();
                let n2 = name.clone();
                MenuRow::action(format!("profile.delete.{id}"), format!("{name}…"), "trash-2", format!("Delete {name} and its tabs"), move |window, cx| {
                    let (weak, id) = (weak.clone(), id.clone());
                    let req = arm::ArmRequest { body: "Its tabs, recent repositories and settings are removed. Your repositories on disk are not touched. This cannot be undone.".into(), ..arm::ArmRequest::danger(format!("Click again to delete {n2} and its tabs"), format!("Delete the profile “{n2}”?"), "Delete profile") };
                    arm::request(req, arm::Origin::current(cx), move |answer, _, cx| {
                        if answer.ok {
                            let id = id.clone();
                            weak.update(cx, |v, cx| v.delete_profile(id, cx)).ok();
                        }
                    }, window, cx);
                })
            }).collect();
            rows.push(MenuRow::submenu(
                "profile.delete",
                "Delete profile",
                "trash-2",
                "Delete another profile (switch away before deleting the current one)",
                sub,
            ));
        }
        rows
    }

    /// New profile… / Edit profile….
    fn open_profile_dialog(&mut self, new: bool, window: &mut Window, cx: &mut Context<Self>) {
        const ID: &str = "profile-dialog";
        const COLORS: [&str; 8] =
            ["#4d88ff", "#2ece9d", "#f2ca33", "#f25d2e", "#d90171", "#8e00c2", "#15a0bf", "#7bd938"];
        let name = if new { String::new() } else { self.profile["name"].as_str().unwrap_or_default().to_string() };
        let color = Rc::new(std::cell::RefCell::new(if new {
            COLORS[1].to_string()
        } else {
            self.profile["color"].as_str().unwrap_or(COLORS[1]).to_string()
        }));
        let input = cx.new(|cx| {
            let mut i = TextInput::new(cx).enter_submits().spell_check(true);
            i.set_text(&name, cx);
            i
        });
        let focus = input.read(cx).focus.clone();
        let weak = cx.weak_entity();
        let submit: crate::ui::Action = {
            let (input, color, weak) = (input.clone(), color.clone(), weak.clone());
            Rc::new(move |window, cx| {
                let name = input.read(cx).text().trim().to_string();
                let c = color.borrow().clone();
                modal::close(ID, window, cx);
                weak.update(cx, |v, cx| {
                    if new {
                        v.create_profile(name, c, cx);
                    } else {
                        v.update_profile(
                            move |p| {
                                p["name"] = json!(name);
                                p["color"] = json!(c);
                            },
                            cx,
                        );
                        v.refresh_profile_meta(cx);
                    }
                })
                .ok();
            })
        };
        let s2 = submit.clone();
        let sub = cx.subscribe_in(&input, window, move |_, _, e: &InputEvent, window, cx| {
            if matches!(e, InputEvent::Submit { .. }) {
                // Out of this view's update: `submit` goes back into it.
                let s2 = s2.clone();
                window.defer(cx, move |window, cx| s2(window, cx));
            }
        });
        let view = input.clone();
        let s3 = submit.clone();
        // The swatches and the buttons are Tab stops, as the web's buttons: Enter or Space presses one.
        let stops: Rc<Vec<FocusHandle>> =
            Rc::new((0..COLORS.len() + 2).map(|_| cx.focus_handle().tab_stop(true)).collect());
        let mut m = Modal::new(ID, move |window, cx| {
            let keyed = |f: &FocusHandle| f.is_focused(window) && window.last_input_was_keyboard();
            let mut swatches = div().flex().gap(px(8.));
            for (k, c) in COLORS.into_iter().enumerate() {
                let (on, col) = (*color.borrow() == c, color.clone());
                let pick = move |_: &mut Window, cx: &mut App| {
                    *col.borrow_mut() = c.to_string();
                    cx.refresh_windows();
                };
                let pick = Rc::new(pick);
                let p2 = pick.clone();
                let swatch = div()
                    .id(c)
                    .role(Role::RadioButton)
                    .aria_label(c)
                    .relative()
                    .size(px(22.))
                    .rounded_full()
                    .bg(theme::Col::parse(c).map_or(theme::blue(), theme::Col::hsla))
                    .border_2()
                    .border_color(if on { theme::text_selected() } else { transparent_black() })
                    .cursor_pointer()
                    .on_click(move |_, window, cx| pick(window, cx))
                    // `:focus-visible`: 2 px, 3 px off it.
                    .when(keyed(&stops[k]), |d| {
                        d.child(
                            div()
                                .absolute()
                                .top(px(-5.))
                                .left(px(-5.))
                                .size(px(32.))
                                .rounded_full()
                                .border_2()
                                .border_color(theme::focus_outline()),
                        )
                    });
                swatches = swatches.child(crate::ui::anchor(
                    format!("profile-color:{c}"),
                    controls::tabbable_bare(swatch, &stops[k], move |window, cx| p2(window, cx)),
                ));
            }
            let (s, s4) = (submit.clone(), submit.clone());
            let focused = view.read(cx).is_focused(window);
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(modal::title(if new { "New profile" } else { "Edit profile" }))
                .child(
                    div().flex().flex_col().gap(px(4.)).child("Name").child(
                        div()
                            .flex()
                            .items_center()
                            .h(px(28.))
                            .px(px(8.))
                            .rounded(px(4.))
                            .bg(theme::app_bg())
                            .border_1()
                            .border_color(if focused { theme::blue() } else { theme::section_border() })
                            .text_color(theme::text_selected())
                            .child(view.clone()),
                    ),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(theme::text_secondary())
                        .child("Leave it empty to show just the color in the tab bar."),
                )
                .child(swatches)
                .child(
                    modal::actions_row()
                        .child(crate::ui::anchor(
                            "profile-cancel",
                            controls::tabbable(
                                controls::button("profile-cancel", "Cancel", controls::ButtonKind::Plain, true)
                                    .on_click(|_, window, cx| modal::close(ID, window, cx)),
                                &stops[COLORS.len()],
                                |window, cx| modal::close(ID, window, cx),
                            ),
                        ))
                        .child(crate::ui::anchor(
                            "profile-save",
                            controls::tabbable(
                                controls::button(
                                    "profile-save",
                                    if new { "Create" } else { "Save" },
                                    controls::ButtonKind::Primary,
                                    true,
                                )
                                .on_click(move |_, window, cx| s(window, cx)),
                                &stops[COLORS.len() + 1],
                                move |window, cx| s4(window, cx),
                            ),
                        )),
                )
                .into_any_element()
        })
        .focus(focus)
        .submit(s3);
        m.keep.push(sub);
        modal::open(m, window, cx);
    }

    /// The list's copy of this profile's name and colour.
    fn refresh_profile_meta(&mut self, _: &mut Context<Self>) {
        let (id, name, color) =
            (self.profile["id"].clone(), self.profile["name"].clone(), self.profile["color"].clone());
        if let Some(p) = self.profiles.as_array_mut().and_then(|l| l.iter_mut().find(|p| p["id"] == id)) {
            p["name"] = name;
            p["color"] = color;
        }
    }

    fn edit_groups(&mut self, change: impl FnOnce(&mut Vec<Value>), cx: &mut Context<Self>) {
        let mut groups = self.groups();
        change(&mut groups);
        self.profile["tabGroups"] = json!(groups);
        self.save_tabs(cx);
        cx.notify();
    }

    fn tab_new_group(&mut self, state_id: String, cx: &mut Context<Self>) {
        let color = self.next_group_color();
        let id = new_group_id();
        self.edit_groups(
            move |g| {
                for x in g.iter_mut() {
                    if let Some(t) = x["tabs"].as_array_mut() {
                        t.retain(|y| y != state_id.as_str());
                    }
                }
                g.push(json!({ "id": id, "name": "", "color": color, "collapsed": false, "tabs": [state_id] }));
            },
            cx,
        );
    }

    /// Tab `state_id` moved in the strip to right after tab `after`, the active tab staying the same one.
    fn move_tab_after(&mut self, state_id: &str, after: &str) {
        let active = self.tabs.get(self.active).map(|t| t.state_id.clone());
        let Some(from) = self.tabs.iter().position(|t| t.state_id == state_id) else { return };
        let tab = self.tabs.remove(from);
        let at = self.tabs.iter().position(|t| t.state_id == after).map_or(from, |i| i + 1);
        self.tabs.insert(at, tab);
        self.active = self.tabs.iter().position(|t| Some(&t.state_id) == active.as_ref()).unwrap_or(self.active);
    }

    /// Where a tab opened from the active one goes: right after it, or after the group it's in, which stays together.
    pub(crate) fn place_after_active(&self) -> usize {
        let Some(t) = self.tabs.get(self.active) else { return self.tabs.len() };
        let group = self.group_of_tab(&t.state_id).and_then(|g| g["id"].as_str().map(str::to_string));
        group.and_then(|g| self.group_id_tabs(&g).last().copied()).unwrap_or(self.active) + 1
    }

    /// The last tab of group `id`, in strip order.
    fn group_last_tab(&self, id: &str) -> Option<String> {
        self.group_id_tabs(id).last().and_then(|i| self.tabs.get(*i)).map(|t| t.state_id.clone())
    }

    /// The tab menu's "Add to group": the tab moves to the group's end (web: `addToGroup`).
    fn tab_add_to_group(&mut self, state_id: String, group: String, cx: &mut Context<Self>) {
        if self.group_state_ids(&group).contains(&state_id) {
            return;
        }
        let Some(last) = self.group_last_tab(&group) else { return };
        self.move_tab_after(&state_id, &last);
        self.edit_groups(
            move |g| {
                for x in g.iter_mut() {
                    if let Some(t) = x["tabs"].as_array_mut() {
                        t.retain(|y| y != state_id.as_str());
                    }
                }
                if let Some(x) = g.iter_mut().find(|x| x["id"] == group.as_str())
                    && let Some(t) = x["tabs"].as_array_mut()
                {
                    t.push(json!(state_id));
                }
            },
            cx,
        );
    }

    /// "Remove from group": the tab moves out, right after the group (web: `removeFromGroup`).
    fn tab_remove_from_group(&mut self, state_id: String, cx: &mut Context<Self>) {
        let own = self.group_of_tab(&state_id).and_then(|g| g["id"].as_str().map(str::to_string));
        if let Some(last) = own.and_then(|g| self.group_last_tab(&g)).filter(|l| *l != state_id) {
            self.move_tab_after(&state_id, &last);
        }
        self.edit_groups(
            move |g| {
                for x in g.iter_mut() {
                    if let Some(t) = x["tabs"].as_array_mut() {
                        t.retain(|y| y != state_id.as_str());
                    }
                }
            },
            cx,
        );
    }

    /// What the tab's menu shows of groups.
    pub(crate) fn tab_group_rows(&self, ix: usize, this: &WeakEntity<GitVolt>) -> Vec<MenuRow> {
        let Some(tab) = self.tabs.get(ix) else { return Vec::new() };
        let state = tab.state_id.clone();
        let own = self.group_of_tab(&state);
        let others: Vec<Value> =
            self.groups().into_iter().filter(|g| Some(&g["id"]) != own.as_ref().map(|o| &o["id"])).collect();
        let mut rows = Vec::new();
        let (w, s) = (this.clone(), state.clone());
        rows.push(MenuRow::action(
            "tab.newGroup",
            "Add to new group",
            "group",
            "Start a new tab group with this tab",
            move |_, cx| {
                let s = s.clone();
                w.update(cx, |v, cx| v.tab_new_group(s, cx)).ok();
            },
        ));
        if !others.is_empty() {
            let sub = others
                .iter()
                .map(|g| {
                    let (w, s, id, label) =
                        (this.clone(), state.clone(), g["id"].as_str().unwrap_or_default().to_string(), group_label(g));
                    MenuRow::action(
                        format!("tab.addToGroup.{id}"),
                        label.clone(),
                        "layers",
                        format!("Move this tab to the end of {label}"),
                        move |_, cx| {
                            let (s, id) = (s.clone(), id.clone());
                            w.update(cx, |v, cx| v.tab_add_to_group(s, id, cx)).ok();
                        },
                    )
                })
                .collect();
            rows.push(MenuRow::submenu(
                "tab.addToGroup",
                "Add to group",
                "layers",
                "Move this tab into a tab group",
                sub,
            ));
        }
        if let Some(o) = own {
            let (w, s) = (this.clone(), state);
            rows.push(MenuRow::action(
                "tab.removeFromGroup",
                "Remove from group",
                "ungroup",
                format!("Take this tab out of {}", group_label(&o)),
                move |_, cx| {
                    let s = s.clone();
                    w.update(cx, |v, cx| v.tab_remove_from_group(s, cx)).ok();
                },
            ));
        }
        rows
    }

    /// The tab bar's menu's saved groups.
    pub(crate) fn saved_group_rows(&self, this: &WeakEntity<GitVolt>) -> Vec<MenuRow> {
        let saved = self.profile["savedGroups"].as_array().cloned().unwrap_or_default();
        if saved.is_empty() {
            return Vec::new();
        }
        let sub = saved
            .iter()
            .map(|s| {
                let name = s["name"]
                    .as_str()
                    .filter(|n| !n.is_empty())
                    .map_or_else(|| color_label(s["color"].as_str().unwrap_or("gray")), str::to_string);
                let n = s["tabs"].as_array().map_or(0, Vec::len);
                let id = s["id"].as_str().unwrap_or_default().to_string();
                let names: Vec<String> = s["tabs"].as_array().map_or(Vec::new(), |l| {
                    l.iter()
                        .map(|t| {
                            t["alias"].as_str().map_or_else(
                                || {
                                    t["path"]
                                        .as_str()
                                        .unwrap_or_default()
                                        .rsplit('/')
                                        .next()
                                        .unwrap_or_default()
                                        .to_string()
                                },
                                str::to_string,
                            )
                        })
                        .collect()
                });
                let (w, w2, i1, i2, n2) = (this.clone(), this.clone(), id.clone(), id.clone(), name.clone());
                MenuRow::action(
                    format!("tabbar.savedGroup.{id}"),
                    format!("{name} ({n} tab{})", if n == 1 { "" } else { "s" }),
                    "layers",
                    format!("Reopen {name}: {}", names.join(", ")),
                    move |_, cx| {
                        let id = i1.clone();
                        w.update(cx, |v, cx| v.reopen_saved_group(&id, cx)).ok();
                    },
                )
                .variants(
                    vec![Variant {
                        id: "delete".into(),
                        label: None,
                        icon: Some("trash-2"),
                        tooltip: format!("Delete the saved group {name}").into(),
                        disabled: None,
                        run: Rc::new(move |window, cx| {
                            let (w2, id) = (w2.clone(), i2.clone());
                            let req = arm::ArmRequest {
                                body: format!("Forgets {n2} and its {n} tab{}.", if n == 1 { "" } else { "s" }).into(),
                                ..arm::ArmRequest::danger(
                                    format!("Click again to delete {n2}"),
                                    "Delete saved group?",
                                    "Delete",
                                )
                            };
                            arm::request(
                                req,
                                arm::Origin::current(cx),
                                move |answer, _, cx| {
                                    if answer.ok {
                                        let id = id.clone();
                                        w2.update(cx, |v, cx| {
                                            v.update_profile(
                                                move |p| {
                                                    if let Some(l) = p["savedGroups"].as_array_mut() {
                                                        l.retain(|g| g["id"] != id.as_str());
                                                    }
                                                },
                                                cx,
                                            )
                                        })
                                        .ok();
                                    }
                                },
                                window,
                                cx,
                            );
                        }),
                    }],
                    None,
                )
            })
            .collect();
        vec![MenuRow::submenu(
            "tabbar.savedGroups",
            "Saved groups",
            "archive",
            "Groups closed with \"Save and close group\"",
            sub,
        )]
    }

    fn group_id_tabs(&self, id: &str) -> Vec<usize> {
        let Some(g) = self.groups().into_iter().find(|g| g["id"] == id) else { return Vec::new() };
        let ids: Vec<String> = g["tabs"]
            .as_array()
            .map_or(Vec::new(), |t| t.iter().filter_map(|x| x.as_str().map(str::to_string)).collect());
        self.tabs.iter().enumerate().filter(|(_, t)| ids.contains(&t.state_id)).map(|(i, _)| i).collect()
    }

    /// Kept in the tab bar's menu (web: `saveAndCloseGroup`), once its tabs' unsaved work is settled.
    fn save_and_close_group(&mut self, id: &str, cx: &mut Context<Self>) {
        let ids = self.group_state_ids(id);
        let id = id.to_string();
        self.guard_tab_close(ids, std::rc::Rc::new(move |v, cx| v.save_and_close_group_now(&id, cx)), cx);
    }

    /// "Save group": its repositories go in the Open screen's Groups, the tabs stay (web: `saveGroup`).
    pub(crate) fn save_group(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(g) = self.groups().into_iter().find(|g| g["id"] == id) else { return };
        let repos = self.group_repos(id);
        if repos.is_empty() {
            return;
        }
        let remote = self
            .group_id_tabs(id)
            .iter()
            .any(|i| self.tabs.get(*i).is_some_and(|t| t.waiting_path().is_some() || t.remote.is_some()));
        let text = |k: &str| g[k].as_str().unwrap_or_default().to_string();
        let (id, name, color) = (id.to_string(), text("name"), text("color"));
        self.update_profile(move |p| crate::open::keep_tab_group(p, &id, &name, &color, &repos), cx);
        let but = if remote { ", without its remote repositories" } else { "" };
        self.show_toast(format!("Saved {} in Groups, on the Open repository screen{but}", group_label(&g)), cx);
    }

    /// The repositories of this machine in the tab group `id`, each by the worktree its tab shows.
    fn group_repos(&self, id: &str) -> Vec<gitvolt_core::settings::GroupedRepo> {
        let place = |t: &crate::app::Tab| t.saved_place().map(|(path, worktree)| worktree.unwrap_or(path).to_string());
        let paths = self.group_id_tabs(id).into_iter().filter_map(|i| place(self.tabs.get(i)?));
        paths
            .map(|path| gitvolt_core::settings::GroupedRepo { name: crate::os_path::basename(&path).to_string(), path })
            .collect()
    }

    /// In the Open screen's Groups as "Save group" does, and as it was, tab by tab, in the tab bar's Saved groups.
    pub(crate) fn save_and_close_group_now(&mut self, id: &str, cx: &mut Context<Self>) {
        self.save_group(id, cx);
        let Some(g) = self.groups().into_iter().find(|g| g["id"] == id) else { return };
        let tabs: Vec<Value> = self
            .group_id_tabs(id)
            .iter()
            .filter_map(|i| self.tabs.get(*i))
            .filter_map(|t| self.saved_in_group(t))
            .collect();
        if !tabs.is_empty() {
            let saved = json!({ "id": g["id"], "name": g["name"], "color": g["color"], "tabs": tabs });
            self.update_profile(
                move |p| {
                    // Saved already, as a group of repositories opened again can be, it takes that one's place.
                    let list = array_at(&mut p["savedGroups"]);
                    list.retain(|s| s["id"] != saved["id"]);
                    list.push(saved);
                },
                cx,
            );
        }
        let ids = self.group_state_ids(id);
        // One still connecting stops, or it would open a tab of its own later.
        let connecting: Vec<u32> =
            self.tabs.iter().filter(|t| t.reconnect.is_some() && ids.contains(&t.state_id)).map(|t| t.id).collect();
        for tab in connecting {
            self.cancel_remote(tab, cx);
        }
        let was = self.tabs.get(self.active).map(|t| t.state_id.clone());
        // Not onto the closed stack: the saved group is how they come back.
        self.drop_tabs(&ids, [was, None], false, cx);
    }

    /// A tab as its saved group keeps it (`SavedTab`): on another machine, with how that one is reached. `None` for an
    /// Open tab.
    fn saved_in_group(&self, t: &crate::app::Tab) -> Option<Value> {
        if t.conn.is_some() || t.reconnect.is_some() {
            let c = self.connection_of(t)?;
            let path = if t.conn.is_some() { json!(t.repo_path) } else { c["path"].clone() };
            return Some(json!({ "path": path, "alias": t.alias, "worktree": c["path"], "remote": c }));
        }
        let (path, worktree) = t.saved_place()?;
        Some(json!({ "path": path, "alias": t.alias, "worktree": worktree }))
    }

    /// "New tab in group": an Open tab at the group's end, active; the group expands (web: `newTabInGroup`).
    fn new_tab_in_group(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(last) = self.group_last_tab(id) else { return };
        let opened = self.open_blank_tab(cx);
        let Some(state) = self.tabs.iter().find(|t| t.id == opened).map(|t| t.state_id.clone()) else { return };
        self.move_tab_after(&state, &last);
        let id = id.to_string();
        self.edit_groups(
            move |g| {
                if let Some(x) = g.iter_mut().find(|x| x["id"] == id.as_str()) {
                    x["collapsed"] = json!(false);
                    array_at(&mut x["tabs"]).push(json!(state));
                }
            },
            cx,
        );
    }

    fn close_group_tabs(&mut self, id: &str, cx: &mut Context<Self>) {
        self.close_tab_ids(self.group_state_ids(id), None, cx);
    }

    fn group_state_ids(&self, id: &str) -> Vec<String> {
        self.group_id_tabs(id).into_iter().filter_map(|i| self.tabs.get(i)).map(|t| t.state_id.clone()).collect()
    }

    fn ungroup(&mut self, id: &str, cx: &mut Context<Self>) {
        let id = id.to_string();
        self.edit_groups(move |g| g.retain(|x| x["id"] != id.as_str()), cx);
    }

    pub(crate) fn reopen_saved_group(&mut self, id: &str, cx: &mut Context<Self>) {
        let saved = self.profile["savedGroups"].as_array().and_then(|l| l.iter().find(|g| g["id"] == id)).cloned();
        let Some(s) = saved else { return };
        let id = id.to_string();
        self.update_profile(
            move |p| {
                if let Some(l) = p["savedGroups"].as_array_mut() {
                    l.retain(|g| g["id"] != id.as_str());
                }
            },
            cx,
        );
        // A worktree open again meanwhile stays where it is: one tab on it (web: `reopenSavedGroup`).
        let fresh: Vec<Value> = s["tabs"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|t| !self.tabs.iter().any(|o| self.shows_saved(o, t)))
            .collect();
        if fresh.is_empty() {
            return;
        }
        // All in at once, in their order, each an Open tab its repository takes the place of: one that can't be opened or
        // reached stays, saying why, and isn't lost with the saved group.
        let mut states = Vec::new();
        let mut opening = Vec::new();
        for t in &fresh {
            let path = saved_path(t).unwrap_or_default().to_string();
            let alias = t["alias"].as_str().map(str::to_string);
            let remote = t["remote"].is_object().then(|| t["remote"].clone());
            let tab = match &remote {
                Some(c) => self.new_waiting_tab(c.clone(), alias.clone(), cx),
                None => {
                    let id = self.next_open_id();
                    let name = alias.clone().unwrap_or_else(|| crate::os_path::basename(&path).to_string());
                    let mut tab = crate::app::Tab::new(id, name.into(), cx);
                    tab.open_screen = Some(Box::new(crate::open::OpenScreen::new(id, cx)));
                    tab.alias = alias.clone();
                    tab.unopened = Some(path.clone());
                    tab
                }
            };
            let id = tab.id;
            states.push(tab.state_id.clone());
            self.tabs.push(tab);
            opening.push((id, path, alias, remote));
        }
        self.active = self.tabs.len() - opening.len();
        let mut groups = self.groups();
        // A group of repositories opened again since has its id.
        let taken = groups.iter().any(|g| g["id"] == s["id"]);
        let id = if taken { json!(new_group_id()) } else { s["id"].clone() };
        groups.push(json!({ "id": id, "name": s["name"], "color": s["color"], "collapsed": false, "tabs": states }));
        self.profile["tabGroups"] = json!(groups);
        self.save_tabs(cx);
        for (i, (id, path, alias, remote)) in opening.into_iter().enumerate() {
            match remote {
                Some(saved) => self.open_saved_connection(id, saved, cx),
                None => self.open_as(
                    OpenAs { path, in_tab: Some(id), new_tab: true, alias, at: None, activate: i == 0, from: None },
                    cx,
                ),
            }
        }
        cx.notify();
    }

    /// Whether `tab` is on what a saved group's `saved` is, or is to open it: the same worktree, on the same machine. The
    /// repository's own path says nothing: one saved before it was open has the worktree's there.
    fn shows_saved(&self, tab: &crate::app::Tab, saved: &Value) -> bool {
        if let Some(waits) = &tab.reconnect {
            return ["transport", "target", "user", "path"].iter().all(|k| waits[*k] == saved["remote"][*k]);
        }
        let reached = tab.conn.as_ref().and_then(|k| self.reached.get(k.as_ref())).unwrap_or(&Value::Null);
        let shown = tab.unopened.as_deref().or((!tab.is_open_tab()).then_some(tab.worktree.as_str()));
        shown.is_some()
            && shown == saved_path(saved)
            && ["transport", "target", "user"].iter().all(|k| reached[*k] == saved["remote"][*k])
    }

    /// `GroupMenu.tsx`: its name and colour, then New tab in group, Save group, Save and close group, Ungroup tabs and
    /// Delete group.
    fn open_group_menu(&mut self, id: String, anchor: SharedString, window: &mut Window, cx: &mut Context<Self>) {
        const ID: &str = "tab-group-menu";
        let Some(g) = self.groups().into_iter().find(|g| g["id"] == id.as_str()) else { return };
        let name = cx.new(|cx| {
            let mut i = TextInput::new(cx).placeholder("Example: Backend").enter_submits().spell_check(true);
            i.set_text(g["name"].as_str().unwrap_or_default(), cx);
            i
        });
        let focus = name.read(cx).focus.clone();
        let weak = cx.weak_entity();
        let id0 = id.clone();
        // It runs inside this view's update: `this`, never a handle to the same view.
        let sub = cx.subscribe(&name, move |this, input, e: &InputEvent, cx| {
            // Enter closes the menu, the keyboard back on the chip (`GroupMenu.tsx`).
            if matches!(e, InputEvent::Submit { .. }) {
                this.with_window(cx, |window, cx| modal::close(ID, window, cx));
            }
            if matches!(e, InputEvent::Changed | InputEvent::Submit { .. }) {
                let (text, id) = (input.read(cx).text().to_string(), id0.clone());
                this.edit_groups(
                    move |g| {
                        if let Some(x) = g.iter_mut().find(|x| x["id"] == id.as_str()) {
                            x["name"] = json!(text.trim());
                        }
                    },
                    cx,
                );
            }
        });
        let bounds = crate::ui::Ui::get(cx).anchor(&anchor);
        let view = name.clone();
        let chosen = Rc::new(std::cell::RefCell::new(g["color"].as_str().unwrap_or("gray").to_string()));
        let n = g["tabs"].as_array().map_or(0, Vec::len);
        let tabs = format!("{n} tab{}", if n == 1 { "" } else { "s" });
        let any = !self.group_repos(&id).is_empty();
        // The swatches and the rows are Tab stops, as the web's buttons: Enter or Space presses one.
        let stops: Rc<Vec<FocusHandle>> =
            Rc::new((0..GROUP_COLORS.len() + 5).map(|_| cx.focus_handle().tab_stop(true)).collect());
        let mut m = Modal::new(ID, move |window, cx| {
            let keyed = |f: &FocusHandle| f.is_focused(window) && window.last_input_was_keyboard();
            let mut swatches = div().flex().gap(px(6.));
            for (k, c) in GROUP_COLORS.into_iter().enumerate() {
                let on = *chosen.borrow() == c;
                let (w, i, ch) = (weak.clone(), id.clone(), chosen.clone());
                let pick = Rc::new(move |_: &mut Window, cx: &mut App| {
                    let i = i.clone();
                    *ch.borrow_mut() = c.to_string();
                    w.update(cx, |v, cx| {
                        v.edit_groups(
                            move |g| {
                                if let Some(x) = g.iter_mut().find(|x| x["id"] == i.as_str()) {
                                    x["color"] = json!(c);
                                }
                            },
                            cx,
                        )
                    })
                    .ok();
                });
                let p2 = pick.clone();
                let swatch = div()
                    .id(c)
                    .role(Role::RadioButton)
                    .aria_label(color_label(c))
                    .relative()
                    .size(px(18.))
                    .rounded_full()
                    .bg(theme::tag_group(c))
                    .border_2()
                    .border_color(if on { theme::text_selected() } else { transparent_black() })
                    .cursor_pointer()
                    .on_click(move |_, window, cx| pick(window, cx))
                    // `:focus-visible`: 2 px, 3 px off it.
                    .when(keyed(&stops[k]), |d| {
                        d.child(
                            div()
                                .absolute()
                                .top(px(-5.))
                                .left(px(-5.))
                                .size(px(28.))
                                .rounded_full()
                                .border_2()
                                .border_color(theme::focus_outline()),
                        )
                    });
                swatches = swatches.child(crate::ui::tooltip::tip(
                    color_label(c),
                    crate::ui::anchor(
                        format!("tg-colour:{c}"),
                        crate::ui::controls::tabbable_bare(swatch, &stops[k], move |window, cx| p2(window, cx)),
                    ),
                ));
            }
            let row = |n: usize, key: &'static str, ico: &'static str, label: &'static str, run: crate::ui::Action| {
                let r2 = run.clone();
                let el = div()
                    .id(key)
                    .role(Role::Button)
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(6.))
                    .py(px(4.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .hover(|d| d.bg(theme::hover_row()))
                    .when(keyed(&stops[GROUP_COLORS.len() + n]), |d| d.bg(theme::hover_row()))
                    .on_click(move |_, window, cx| run(window, cx))
                    .child(icon(ico, 14., theme::text_secondary()))
                    .child(label);
                crate::ui::controls::tabbable_bare(el, &stops[GROUP_COLORS.len() + n], move |window, cx| r2(window, cx))
            };
            let (w1, i1, w2, i2, w3, i3, w4, i4) = (
                weak.clone(),
                id.clone(),
                weak.clone(),
                id.clone(),
                weak.clone(),
                id.clone(),
                weak.clone(),
                id.clone(),
            );
            let focused = view.read(cx).is_focused(window);
            let tabs = tabs.clone();
            let new_tab: crate::ui::Action = Rc::new(move |window, cx| {
                modal::close(ID, window, cx);
                let i = i1.clone();
                w1.update(cx, |v, cx| v.new_tab_in_group(&i, cx)).ok();
            });
            let save: crate::ui::Action = Rc::new(move |window, cx| {
                modal::close(ID, window, cx);
                let i = i2.clone();
                w2.update(cx, |v, cx| v.save_and_close_group(&i, cx)).ok();
            });
            let (w5, i5) = (weak.clone(), id.clone());
            let keep: crate::ui::Action = Rc::new(move |window, cx| {
                modal::close(ID, window, cx);
                let i = i5.clone();
                w5.update(cx, |v, cx| v.save_group(&i, cx)).ok();
            });
            let ungroup: crate::ui::Action = Rc::new(move |window, cx| {
                modal::close(ID, window, cx);
                let i = i3.clone();
                w3.update(cx, |v, cx| v.ungroup(&i, cx)).ok();
            });
            let delete: crate::ui::Action = Rc::new(move |window, cx| {
                let (w, i) = (w4.clone(), i4.clone());
                let req = arm::ArmRequest {
                    body: format!("Closes the group's {tabs}.").into(),
                    ..arm::ArmRequest::danger(format!("Click again to close {tabs}"), "Delete group?", "Delete group")
                };
                arm::request(
                    req,
                    arm::Origin::control("tg-delete"),
                    move |answer, window, cx| {
                        if answer.ok {
                            modal::close(ID, window, cx);
                            let i = i.clone();
                            w.update(cx, |v, cx| v.close_group_tabs(&i, cx)).ok();
                        }
                    },
                    window,
                    cx,
                );
            });
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .w(px(220.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .h(px(26.))
                        .px(px(8.))
                        .mb(px(4.))
                        .rounded(px(4.))
                        .bg(theme::app_bg())
                        .border_1()
                        .border_color(if focused { theme::blue() } else { theme::section_border() })
                        .text_color(theme::text_selected())
                        .child(view.clone()),
                )
                .child(swatches.mb(px(4.)))
                .child(crate::ui::anchor("tg-new-tab", row(0, "tg-new-tab", "plus", "New tab in group", new_tab)))
                // Nothing of it goes in Groups with only Open tabs or remote repositories.
                .when(any, |d| {
                    let tip = "Put its repositories in Groups, on the Open repository screen";
                    let keep = row(1, "tg-keep", "layers", "Save group", keep);
                    d.child(crate::ui::anchor("tg-keep", crate::ui::tooltip::tip(tip, keep)))
                })
                .child(crate::ui::anchor("tg-save", row(2, "tg-save", "archive", "Save and close group", save)))
                .child(crate::ui::anchor("tg-ungroup", row(3, "tg-ungroup", "ungroup", "Ungroup tabs", ungroup)))
                .child(crate::ui::anchor("tg-delete", row(4, "tg-delete", "trash-2", "Delete group", delete)))
                .into_any_element()
        })
        .anchored(bounds)
        .width(250.)
        .focus(focus);
        m.keep.push(sub);
        modal::open(m, window, cx);
    }
}

/// A tab of the profile's, as a start brings it back.
#[derive(Clone, Default)]
struct Wanted {
    id: String,
    kind: String,
    /// What it opens; none for an Open tab, or another machine's.
    path: Option<String>,
    alias: Option<String>,
    /// How its machine is reached (`RemoteConnection`), once Connect is pressed.
    remote: Option<Value>,
}

pub(crate) struct Opened {
    pub(crate) id: u32,
    pub(crate) name: String,
    pub(crate) worktree: String,
    pub(crate) path: String,
}

/// A start opens this many saved tabs at once, and sets up this many watches at once (each a `git status` in every
/// worktree of its repository), behind the shown tab's.
const RESTORE_OPENS: usize = 4;
const RESTORE_WATCHES: usize = 2;
/// The longest the others' watches wait for the shown tab's graph.
const RESTORE_GRAPH_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// A saved tab's repository, opened; its watch is set up apart (`watch_one`): the graph waits for it anyway.
async fn open_one(api: &crate::backend::Backends, path: String) -> Result<Opened, String> {
    let v = api.dispatch(gitvolt_core::api::Request::OpenRepo { path }).await.map_err(|e| e.to_string())?;
    let id = v["id"].as_u64().unwrap_or(0) as u32;
    Ok(Opened {
        id,
        name: v["name"].as_str().unwrap_or_default().to_string(),
        worktree: v["worktree"].as_str().unwrap_or_default().to_string(),
        path: v["path"].as_str().unwrap_or_default().to_string(),
    })
}

/// Watches `repo`; one that can't be is read unwatched, its status read with each graph.
async fn watch_one(api: &crate::backend::Backends, repo: u32) {
    if let Err(e) = api.dispatch(gitvolt_core::api::Request::WatchRepo { repo }).await {
        eprintln!("Couldn't watch repository {repo}: {}", e.message);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn groups_list_open_tabs_in_strip_order_and_empty_ones_go() {
        let order: Vec<String> = ["a", "b", "c"].iter().map(|s| s.to_string()).collect();
        let mut g = vec![
            json!({ "id": "1", "tabs": ["c", "a", "gone"] }),
            json!({ "id": "2", "tabs": ["a"] }),
            json!({ "id": "3", "tabs": [] }),
        ];
        normalize_groups(&mut g, &order);
        assert_eq!(g.len(), 1);
        assert_eq!(g[0]["tabs"], json!(["a", "c"]));
    }

    #[test]
    fn a_groups_tabs_stand_together_at_its_first() {
        let order: Vec<String> = ["a", "x", "b", "y"].iter().map(|s| s.to_string()).collect();
        let g = vec![json!({ "id": "1", "tabs": ["a", "b"] })];
        assert_eq!(contiguous(&order, &g), ["a", "b", "x", "y"]);
    }

    /// Repository tabs `a`, `b` and `c`, the first active; their state ids.
    fn three_tabs(v: &mut GitVolt, cx: &mut Context<GitVolt>) -> Vec<String> {
        v.profile = json!({ "tabs": [], "tabGroups": [], "savedGroups": [] });
        v.tabs.clear();
        for (id, name) in [(1, "a"), (2, "b"), (3, "c")] {
            let mut t = crate::app::Tab::new(id, name.into(), cx);
            t.repo_path = format!("/r/{name}");
            t.worktree = t.repo_path.clone();
            v.tabs.push(t);
        }
        v.active = 0;
        v.tabs.iter().map(|t| t.state_id.clone()).collect()
    }

    fn order(v: &GitVolt) -> Vec<String> {
        v.tabs.iter().map(|t| t.name.to_string()).collect()
    }

    #[gpui::test]
    fn restored_tabs_keep_their_saved_order_and_active_tab(cx: &mut gpui::TestAppContext) {
        let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 0);
        window
            .update(&mut cx, |v, _, cx| {
                v.tabs.clear();
                let repo = |id: u32, name: &str| Opened {
                    id,
                    name: name.into(),
                    worktree: format!("/r/{name}"),
                    path: format!("/r/{name}"),
                };
                let saved = |id: &str, kind: &str| Wanted { id: id.into(), kind: kind.into(), ..Default::default() };
                let wanted = vec![saved("s1", "repo"), saved("s2", "open"), saved("s3", "repo"), saved("s4", "open")];
                let shown = Some(2);
                // As a start places them: the Open tabs at once, then the shown one, then the others as they open.
                v.place_restored(&wanted, 1, None, shown, cx);
                v.place_restored(&wanted, 3, None, shown, cx);
                v.place_restored(&wanted, 2, Some(Ok(repo(2, "b"))), shown, cx);
                assert_eq!(v.tabs[v.active].state_id, "s3", "shown once it's in");
                v.place_restored(&wanted, 0, Some(Ok(repo(1, "a"))), shown, cx);
                let ids: Vec<&str> = v.tabs.iter().map(|t| t.state_id.as_str()).collect();
                assert_eq!(ids, ["s1", "s2", "s3", "s4"]);
                assert_eq!(v.active, 2, "the saved active tab stays shown as the others come in before it");
                assert!(v.tabs[2].stale.is_none(), "the shown tab reads at once");
                assert!(v.tabs[0].stale.is_some_and(|s| s.journal), "a background one once it's shown");
            })
            .unwrap();
    }

    #[gpui::test]
    fn a_tab_added_to_a_group_goes_to_its_end_and_one_taken_out_right_after_it(cx: &mut gpui::TestAppContext) {
        let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 1);
        window
            .update(&mut cx, |v, _, cx| {
                let ids = three_tabs(v, cx);
                v.tab_new_group(ids[1].clone(), cx);
                let g = v.groups()[0]["id"].as_str().unwrap().to_string();
                v.tab_add_to_group(ids[2].clone(), g.clone(), cx);
                v.tab_add_to_group(ids[0].clone(), g.clone(), cx);
                assert_eq!(order(v), ["b", "c", "a"]);
                assert_eq!(v.tabs[v.active].name.as_ref(), "a", "the active tab stays the same one");
                v.tab_remove_from_group(ids[1].clone(), cx);
                assert_eq!(order(v), ["c", "a", "b"]);
                assert_eq!(group_label(&v.groups()[0]), "Blue");
            })
            .unwrap();
    }

    #[gpui::test]
    fn a_tab_from_the_strips_empty_space_opens_at_the_far_right_and_ctrl_o_after_the_active(
        cx: &mut gpui::TestAppContext,
    ) {
        let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 1);
        window
            .update(&mut cx, |v, _, cx| {
                let ids = three_tabs(v, cx);
                v.tab_new_group(ids[1].clone(), cx);
                let g = v.groups()[0]["id"].as_str().unwrap().to_string();
                v.tab_add_to_group(ids[2].clone(), g, cx);
                // Open repository, Clone and Open remote in the empty-space menu, and the double click and the button.
                let ends: [fn(&mut GitVolt, &mut Context<GitVolt>); 3] = [
                    |v, cx| {
                        v.open_blank_tab_at(v.tabs.len(), cx);
                    },
                    |v, cx| v.open_clone_tab(Some(v.tabs.len()), cx),
                    |v, cx| v.open_remote_form_tab(Some(v.tabs.len()), cx),
                ];
                for open in ends {
                    v.active = 0;
                    let n = v.tabs.len();
                    open(v, cx);
                    assert_eq!((v.tabs.len(), v.active), (n + 1, n));
                    assert!(v.tabs[n].is_open_tab());
                }
                assert!(v.groups()[0]["tabs"].as_array().unwrap().len() == 2, "outside the group");
                // Ctrl+O, the menu and Ctrl+P keep to the active tab's right.
                v.active = 0;
                let n = v.tabs.len();
                v.open_blank_tab(cx);
                assert_eq!((v.tabs.len(), v.active), (n + 1, 1));
            })
            .unwrap();
    }

    #[gpui::test]
    fn down_on_a_chip_opens_its_list_whose_keys_wrap_and_switch(cx: &mut gpui::TestAppContext) {
        let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 1);
        window
            .update(&mut cx, |v, window, cx| {
                let ids = three_tabs(v, cx);
                v.tab_new_group(ids[1].clone(), cx);
                let g = v.groups()[0]["id"].as_str().unwrap().to_string();
                v.tab_add_to_group(ids[2].clone(), g.clone(), cx);
                v.active = 0;
                v.strip_ui.keys = Some(format!("chip:{g}"));
                assert!(v.strip_takes("down", window, cx));
                assert_eq!(v.strip_ui.list.as_deref(), Some(g.as_str()));
                assert_eq!(v.strip_ui.list_keys, Some(0), "on its first row");
                v.strip_takes("up", window, cx);
                assert_eq!(v.strip_ui.list_keys, Some(1), "wrapping");
                v.strip_key(&Keystroke::parse("enter").unwrap(), window, cx);
                assert_eq!(v.tabs[v.active].name.as_ref(), "c");
                assert_eq!((v.strip_ui.list.is_none(), v.strip_ui.list_keys), (true, None));
                // Esc goes back to the chip, the list closed.
                v.strip_takes("down", window, cx);
                assert!(v.strip_takes("escape", window, cx));
                assert!(v.strip_ui.list.is_none());
                assert_eq!(v.strip_ui.keys, Some(format!("chip:{g}")));
                // A modified arrow moves among the stops, as a plain one.
                assert!(v.strip_key(&Keystroke::parse("ctrl-right").unwrap(), window, cx));
                assert_ne!(v.strip_ui.keys, Some(format!("chip:{g}")));
            })
            .unwrap();
    }

    #[gpui::test]
    fn new_tab_in_group_opens_at_its_end_and_expands_it(cx: &mut gpui::TestAppContext) {
        let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 1);
        window
            .update(&mut cx, |v, _, cx| {
                let ids = three_tabs(v, cx);
                v.tab_new_group(ids[0].clone(), cx);
                let g = v.groups()[0]["id"].as_str().unwrap().to_string();
                v.tab_add_to_group(ids[1].clone(), g.clone(), cx);
                v.edit_groups(|x| x[0]["collapsed"] = json!(true), cx);
                v.active = 2;
                v.new_tab_in_group(&g, cx);
                assert_eq!(v.tabs.len(), 4);
                assert!(v.tabs[2].is_open_tab(), "after the group's last tab");
                assert_eq!(v.active, 2, "and active");
                let group = &v.groups()[0];
                assert_eq!(
                    (group["collapsed"].as_bool(), group["tabs"].as_array().map(Vec::len)),
                    (Some(false), Some(3))
                );
            })
            .unwrap();
    }

    #[gpui::test]
    fn an_open_tab_from_inside_a_group_goes_after_it(cx: &mut gpui::TestAppContext) {
        let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 1);
        window
            .update(&mut cx, |v, _, cx| {
                let ids = three_tabs(v, cx);
                v.tab_new_group(ids[0].clone(), cx);
                let g = v.groups()[0]["id"].as_str().unwrap().to_string();
                v.tab_add_to_group(ids[1].clone(), g, cx);
                let mut opened_at = |active: usize| {
                    v.active = active;
                    v.open_blank_tab(cx);
                    let at = v.active;
                    v.tabs.remove(at);
                    at
                };
                assert_eq!(opened_at(0), 2, "not between its tabs");
                assert_eq!(opened_at(1), 2);
                assert_eq!(opened_at(2), 3, "in none: right after it");
            })
            .unwrap();
    }

    #[gpui::test]
    fn open_alls_tabs_are_there_at_once_and_each_opens_apart_from_the_others(cx: &mut gpui::TestAppContext) {
        let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 1);
        let sent = |v: &GitVolt| {
            let said = |r: &Value| format!("{} {}", r["method"].as_str().unwrap(), r["params"]["repo"]);
            std::mem::take(&mut *v.sent.borrow_mut()).iter().map(said).collect::<Vec<_>>()
        };
        window
            .update(&mut cx, |v, _, cx| {
                v.profile = json!({ "id": "p", "recent": [] });
                let from = v.open_blank_tab(cx);
                let of = json!({ "id": "w", "name": "Work", "color": "pink" });
                let repos = ["a", "b", "c", "d"].map(|n| (of.clone(), format!("/r/{n}"))).to_vec();
                let jobs = v.place_all(from, repos, cx);
                let strip = |v: &GitVolt| {
                    let tab = |t: &crate::app::Tab| match (t.opening, t.is_open_tab()) {
                        (true, _) => format!("{}…", t.name),
                        (false, true) => format!("{}?", t.name),
                        (false, false) => t.name.to_string(),
                    };
                    v.tabs.iter().map(tab).collect::<Vec<_>>().join(" ")
                };
                assert_eq!((strip(v).as_str(), v.active), ("fixture a… b… c… d…", 1), "in the Open tab's place");
                let ids: Vec<String> = v.tabs[1..].iter().map(|t| t.state_id.clone()).collect();
                assert_eq!(v.groups()[0]["tabs"], json!(ids));
                assert_eq!(v.profile["tabs"][2]["path"], "/r/b", "saved in this profile, by its path");
                assert_eq!(
                    jobs.iter().map(|(_, path)| path.as_str()).collect::<Vec<_>>(),
                    ["/r/a", "/r/b", "/r/c", "/r/d"]
                );

                // The first is slow: the second is in before it, and what's shown stays.
                let opened = |id: u32, name: &str| {
                    let path = format!("/r/{name}");
                    Ok(Opened { id, name: name.into(), worktree: path.clone(), path })
                };
                sent(v);
                assert_eq!(v.placed_opened(&ids[1], opened(7, "b"), cx), Some(7), "to be watched");
                assert_eq!((strip(v).as_str(), v.active), ("fixture a… b c… d…", 1));
                assert!(v.tabs[2].stale.is_some(), "read once shown");
                assert_eq!(sent(v), ["holdRepo 7"]);
                assert_eq!(v.placed_opened(&ids[1], opened(7, "b"), cx), None, "open already");
                assert!(sent(v).is_empty(), "and still held");
                assert_eq!(v.placed_opened(&ids[0], Err("no such folder".into()), cx), None);
                assert_eq!((strip(v).as_str(), v.active), ("fixture a? b c… d…", 1), "it says why, the others go on");
                let said = v.tabs[1].open_screen.as_ref().unwrap().error.clone();
                assert_eq!(said.as_deref(), Some("Couldn't open /r/a: no such folder"));
                assert_eq!(v.groups()[0]["tabs"], json!(ids), "their places in the group kept");

                // Closed while it opens: the repository is let go, and isn't a recent one.
                v.close_tab(3, cx);
                sent(v);
                assert_eq!(v.placed_opened(&ids[2], opened(8, "c"), cx), None);
                assert_eq!(sent(v), ["holdRepo 8", "releaseRepo null"]);
                assert!(v.open_placed(&ids[2], "/r/c".into()).is_none(), "nor opened, if it hadn't been");

                // Another profile comes up: what's left stays in the first one.
                let old = v.profile.clone();
                let next = json!({ "id": "q", "recent": [], "tabs": [], "tabGroups": [] });
                v.adopt_state(json!({ "profile": next, "settings": v.settings, "profiles": [] }), cx);
                let shown = strip(v);
                assert!(v.open_placed(&ids[3], "/r/d".into()).is_none());
                assert_eq!(v.placed_opened(&ids[3], opened(9, "d"), cx), None);
                assert_eq!((strip(v), &v.profile["recent"]), (shown, &json!([])));
                let kept = old["tabs"].as_array().unwrap().iter().map(|t| t["path"].as_str().unwrap_or("-"));
                assert_eq!(kept.skip(1).collect::<Vec<_>>(), ["/r/a", "/r/b", "/r/d"]);
            })
            .unwrap();
    }

    #[gpui::test]
    fn one_of_open_alls_not_open_yet_is_kept_by_its_path_and_a_group_open_again_keeps_its_id(
        cx: &mut gpui::TestAppContext,
    ) {
        let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 1);
        window
            .update(&mut cx, |v, _, cx| {
                v.profile = json!({ "id": "p", "recent": [] });
                let of = json!({ "id": "w", "name": "Work", "color": "pink" });
                let open_all = |v: &mut GitVolt, cx: &mut Context<GitVolt>, paths: &[&str]| {
                    let from = v.open_blank_tab(cx);
                    v.place_all(from, paths.iter().map(|p| (of.clone(), p.to_string())).collect(), cx)
                };
                let paths = |l: &Value| -> Vec<Option<String>> {
                    l.as_array().unwrap().iter().map(|t| saved_path(t).map(str::to_string)).collect()
                };
                let both = [Some("/r/a".to_string()), Some("/r/b".to_string())];

                // The app closed, or another profile's tabs up: the next start opens both.
                let jobs = open_all(v, cx, &["/r/a", "/r/b"]);
                assert_eq!(paths(&v.profile["tabs"])[1..], both);

                // Saved and closed with the group, whose saved copy it replaces.
                let a = Opened { id: 7, name: "a".into(), worktree: "/r/a".into(), path: "/r/a".into() };
                v.placed_opened(&jobs[0].0, Ok(a), cx);
                v.profile["savedGroups"] = json!([{ "id": "w", "tabs": [{ "path": "/r/a" }, { "path": "/r/b" }] }]);
                v.save_and_close_group("w", cx);
                assert_eq!(v.profile["savedGroups"].as_array().unwrap().len(), 1);
                assert_eq!(paths(&v.profile["savedGroups"][0]["tabs"]), both);

                // The group of repositories open again, the saved one comes back as another.
                open_all(v, cx, &["/r/c"]);
                v.reopen_saved_group("w", cx);
                let ids: Vec<Value> = v.groups().iter().map(|g| g["id"].clone()).collect();
                assert!(ids.len() == 2 && ids.iter().filter(|id| **id == "w").count() == 1, "{ids:?}");
            })
            .unwrap();
    }

    #[gpui::test]
    fn a_reopened_group_leaves_a_linked_worktree_where_it_is_open_or_still_opening(cx: &mut gpui::TestAppContext) {
        let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 1);
        window
            .update(&mut cx, |v, _, cx| {
                v.profile = json!({ "id": "p", "recent": [] });
                let of = json!({ "id": "w", "name": "Work", "color": "pink" });
                let from = v.open_blank_tab(cx);
                v.place_all(from, vec![(of.clone(), "/r/link".into())], cx);
                v.save_and_close_group("w", cx);
                let saved = v.profile["savedGroups"].clone();
                assert_eq!(saved[0]["tabs"], json!([{ "path": "/r/link", "alias": null, "worktree": null }]));

                let from = v.open_blank_tab(cx);
                let jobs = v.place_all(from, vec![(of, "/r/link".into())], cx);
                let tabs = v.tabs.len();
                v.reopen_saved_group("w", cx);
                assert_eq!(v.tabs.len(), tabs, "still opening");
                let link = Opened { id: 7, name: "main".into(), worktree: "/r/link".into(), path: "/r/main".into() };
                v.placed_opened(&jobs[0].0, Ok(link), cx);
                v.profile["savedGroups"] = saved;
                v.reopen_saved_group("w", cx);
                assert_eq!((v.tabs.len(), v.groups().len()), (tabs, 1), "open, under its repository's path");
            })
            .unwrap();
    }

    #[gpui::test]
    fn open_all_tries_again_one_that_couldnt_be_opened_and_a_link_to_a_tabs_worktree_is_that_tab(
        cx: &mut gpui::TestAppContext,
    ) {
        let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 1);
        window
            .update(&mut cx, |v, _, cx| {
                v.profile = json!({ "id": "p", "recent": [] });
                v.tabs[0].worktree = "/r/a".into();
                let shown = v.tabs[0].state_id.clone();
                // The page Open all is pressed on is that of a tab that couldn't be opened, one of the group's.
                let from = v.open_blank_tab(cx);
                v.tabs[1].unopened = Some("/r/b".into());
                let failed = v.tabs[1].state_id.clone();
                let of = json!({ "id": "w", "name": "Work", "color": "pink" });
                let jobs = v.place_all(from, vec![(of.clone(), "/r/b".into()), (of.clone(), "/links/a".into())], cx);
                assert_eq!(jobs.len(), 2);
                assert_eq!((v.tabs.len(), jobs[0].0 == failed, v.active), (3, true, 1));
                assert_eq!(v.groups()[0]["tabs"], json!([failed, jobs[1].0]));
                let a = || Opened { id: 1, name: "a".into(), worktree: "/r/a".into(), path: "/r/a".into() };
                v.placed_opened(&jobs[1].0, Ok(a()), cx);
                assert_eq!((v.tabs.len(), &v.groups()[0]["tabs"]), (2, &json!([shown, failed])));
                assert_eq!(v.tabs[v.active].state_id, failed, "what's shown stays");

                // In a group of the user's, it stays there.
                let mine = |id: &str, tab: &str| json!({ "id": id, "name": id, "color": "blue", "tabs": [tab] });
                v.profile["tabGroups"] = json!([mine("w", &failed), mine("mine", &shown)]);
                let from = v.open_blank_tab(cx);
                let jobs = v.place_all(from, vec![(of, "/links/a".into())], cx);
                v.placed_opened(&jobs[0].0, Ok(a()), cx);
                let mut left: Vec<Value> = v.groups().iter().map(|g| json!([g["id"], g["tabs"]])).collect();
                left.sort_by_key(|g| g.to_string());
                assert_eq!(left, [json!(["mine", [shown]]), json!(["w", [failed]])]);
            })
            .unwrap();
    }

    #[gpui::test]
    fn next_tab_skips_a_collapsed_groups_tabs_but_the_active_one(cx: &mut gpui::TestAppContext) {
        let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 1);
        window
            .update(&mut cx, |v, _, cx| {
                let ids = three_tabs(v, cx);
                v.tab_new_group(ids[1].clone(), cx);
                v.edit_groups(|x| x[0]["collapsed"] = json!(true), cx);
                assert_eq!(order(v), ["a", "b", "c"]);
                v.active = 0;
                let name = |v: &GitVolt| v.tabs[v.active].name.to_string();
                v.step_tab(1, cx);
                assert_eq!(name(v), "c", "b is in the collapsed group");
                v.step_tab(1, cx);
                assert_eq!(name(v), "a");
                v.step_tab(-1, cx);
                assert_eq!(name(v), "c");
                v.active = 1;
                v.step_tab(1, cx);
                assert_eq!(name(v), "c", "from the collapsed group's active tab, on");
                v.step_tab(-1, cx);
                assert_eq!(name(v), "a", "and it's left out once it isn't active");
            })
            .unwrap();
    }

    #[gpui::test]
    fn a_held_chord_repeats_logged_once_and_go_to_the_clipboard_doesnt_repeat(cx: &mut gpui::TestAppContext) {
        let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 1);
        window
            .update(&mut cx, |v, window, cx| {
                three_tabs(v, cx);
                v.activity.actions.clear();
                let press =
                    |v: &mut GitVolt, key: &'static str, held: bool, window: &mut Window, cx: &mut Context<GitVolt>| {
                        crate::zoom::set_key_held(held);
                        let ran = v.app_key(&Keystroke::parse(key).unwrap(), window, cx);
                        crate::zoom::set_key_held(false);
                        ran
                    };
                assert!(press(v, "ctrl-tab", false, window, cx));
                assert!(press(v, "ctrl-tab", true, window, cx));
                assert_eq!(v.tabs[v.active].name.as_ref(), "c", "each repeat steps");
                assert_eq!(v.activity.actions.len(), 1, "logged on the press only");
                assert!(
                    press(v, crate::app::tests::by_os("cmd-v", "ctrl-v"), true, window, cx),
                    "a repeat of it is still the app's"
                );
                assert_eq!(v.activity.actions.len(), 1);
                assert!(!crate::commands::get("edit.gotoClipboard").unwrap().repeats);
            })
            .unwrap();
    }

    /// Its repositories are in the Open screen's Groups, its tabs still open; saved again, what's missing is added and
    /// nothing goes. Save and close does it too.
    #[gpui::test]
    fn a_saved_group_is_in_groups_and_its_tabs_stay(cx: &mut gpui::TestAppContext) {
        let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 1);
        window
            .update(&mut cx, |v, _, cx| {
                let ids = three_tabs(v, cx);
                v.tabs[2].remote = Some("devbox".into());
                let group = |name: &str, tabs: &[&String]| json!([{ "id": "g", "name": name, "color": "cyan", "collapsed": false, "tabs": tabs }]);
                let kept = |v: &GitVolt| -> Vec<(String, String, Vec<String>)> {
                    let text = |v: &Value| v.as_str().unwrap().to_string();
                    let repos = |g: &Value| g["repos"].as_array().unwrap().iter().map(|r| text(&r["path"])).collect();
                    let groups = v.profile["repoGroups"].as_array().cloned().unwrap_or_default();
                    groups.iter().map(|g| (text(&g["name"]), text(&g["color"]), repos(g))).collect()
                };
                let said = |name: &str, repos: &[&str]| vec![(name.to_string(), "cyan".to_string(), repos.iter().map(|r| r.to_string()).collect::<Vec<_>>())];
                v.profile["tabGroups"] = group("", &[&ids[0], &ids[2]]);
                v.save_group("g", cx);
                assert_eq!(kept(v), said("Cyan", &["/r/a"]), "by its colour, without the remote one");
                assert_eq!((order(v).len(), v.groups().len()), (3, 1), "still open");
                v.profile["tabGroups"] = group("Shop", &[&ids[1]]);
                v.save_and_close_group_now("g", cx);
                assert_eq!(kept(v), said("Shop", &["/r/a", "/r/b"]));
                assert_eq!((order(v), v.profile["savedGroups"].as_array().map(Vec::len)), (vec!["a".into(), "c".into()], Some(1)));
                v.profile["tabGroups"] = json!([{ "id": "far", "name": "Far", "color": "red", "collapsed": false, "tabs": [ids[2]] }]);
                v.save_group("far", cx);
                assert_eq!(kept(v).len(), 1, "nothing of it goes in Groups");
            })
            .unwrap();
    }

    #[gpui::test]
    fn save_and_close_keeps_no_empty_group_and_nothing_to_reopen(cx: &mut gpui::TestAppContext) {
        let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 1);
        window
            .update(&mut cx, |v, _, cx| {
                let ids = three_tabs(v, cx);
                v.tab_new_group(ids[1].clone(), cx);
                let g = v.groups()[0]["id"].as_str().unwrap().to_string();
                v.save_and_close_group_now(&g, cx);
                assert_eq!(order(v), ["a", "c"]);
                assert!(v.closed_tabs.is_empty(), "the saved group is how they come back");
                assert_eq!(v.profile["savedGroups"].as_array().map(Vec::len), Some(1));
                // A group of Open tabs only: nothing to save.
                let opened = v.open_blank_tab(cx);
                let state = v.tabs.iter().find(|t| t.id == opened).unwrap().state_id.clone();
                v.tab_new_group(state, cx);
                let g = v.groups()[0]["id"].as_str().unwrap().to_string();
                v.save_and_close_group_now(&g, cx);
                assert_eq!(v.profile["savedGroups"].as_array().map(Vec::len), Some(1));
                // Saved again under the same id, as a group of repositories opened twice is: in the other's place.
                let before = v.profile["savedGroups"].clone();
                let id = before[0]["id"].clone();
                let c = v.tabs[1].state_id.clone();
                v.profile["tabGroups"] =
                    json!([{ "id": id, "name": "", "color": "blue", "collapsed": false, "tabs": [c] }]);
                v.save_and_close_group_now(id.as_str().unwrap(), cx);
                let saved = v.profile["savedGroups"].as_array().unwrap().clone();
                assert_eq!((saved.len(), &saved[0]["id"]), (1, &id));
                assert_eq!(saved[0]["tabs"][0]["path"], "/r/c");
                v.profile["savedGroups"] = before;
                // Reopened while its worktree is open again: no second tab, nothing waiting.
                let saved = v.profile["savedGroups"][0]["id"].as_str().unwrap().to_string();
                let mut again = crate::app::Tab::new(9, "b".into(), cx);
                again.repo_path = "/r/b".into();
                again.worktree = "/r/b".into();
                v.tabs.push(again);
                v.reopen_saved_group(&saved, cx);
                assert!(v.groups().is_empty());
                assert_eq!(v.profile["savedGroups"].as_array().map(Vec::len), Some(0));
            })
            .unwrap();
    }

    /// A tab whose repository couldn't be opened isn't an Open tab: it's saved with its group, and closed by itself it can
    /// be reopened.
    #[gpui::test]
    fn save_and_close_loses_no_tab_that_failed_to_open(cx: &mut gpui::TestAppContext) {
        let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 1);
        window
            .update(&mut cx, |v, _, cx| {
                let ids = three_tabs(v, cx);
                let failed = |v: &mut GitVolt, path: &str, cx: &mut Context<GitVolt>| {
                    let (id, path) = ("x".to_string() + path, Some(path.to_string()));
                    let wanted = [Wanted { id, kind: "repo".into(), path, ..Default::default() }];
                    v.place_restored(&wanted, 0, Some(Err("not there".into())), None, cx);
                    let tab = v.tabs.pop().unwrap();
                    v.tabs.insert(1, tab);
                    v.tabs[1].state_id.clone()
                };
                let d = failed(v, "/drive/d", cx);
                v.save_tabs(cx);
                assert_eq!(saved_path(&v.profile["tabs"][1]), Some("/drive/d"), "asked for again at the next start");
                v.profile["tabGroups"] = json!([
                    { "id": "g", "name": "Work", "color": "cyan", "collapsed": false, "tabs": [ids[0], d, ids[1], ids[2]] }
                ]);
                v.save_and_close_group_now("g", cx);
                let saved = v.profile["savedGroups"].as_array().unwrap();
                let paths: Vec<_> = saved[0]["tabs"].as_array().unwrap().iter().map(|t| t["path"].clone()).collect();
                assert_eq!((saved.len(), paths), (1, vec![json!("/r/a"), json!("/drive/d"), json!("/r/b"), json!("/r/c")]));
                assert!(v.groups().is_empty() && v.tabs.iter().all(|t| t.is_open_tab() && t.unopened.is_none()), "all closed");

                three_tabs(v, cx);
                let e = failed(v, "/drive/e", cx);
                v.drop_tabs(&[e], [None, None], true, cx);
                assert_eq!(v.closed_tabs.last().map(|c| c.path.as_str()), Some("/drive/e"));
                assert_eq!(saved_path(&json!({ "path": "/drive/f", "worktree": "" })), Some("/drive/f"), "as 2.3 saved it");
            })
            .unwrap();
    }

    /// All its tabs are there at once, in their order; one that can't be opened stays in it, its path kept.
    #[gpui::test]
    fn a_reopened_group_keeps_its_order_and_a_tab_that_fails(cx: &mut gpui::TestAppContext) {
        let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 1);
        window
            .update(&mut cx, |v, _, cx| {
                three_tabs(v, cx);
                v.profile["savedGroups"] = json!([{ "id": "g", "name": "Work", "color": "cyan", "tabs": [
                    { "path": "/r/a", "alias": null, "worktree": "/r/a" },
                    { "path": "/gone/x", "alias": "X", "worktree": "/gone/x" },
                    { "path": "/gone/y", "alias": null, "worktree": null },
                ] }]);
                v.reopen_saved_group("g", cx);
                assert_eq!(order(v), ["a", "b", "c", "X", "y"], "the one open already stays where it is");
                assert_eq!((v.active, v.groups()[0]["tabs"].as_array().map(Vec::len)), (3, Some(2)));
                assert_eq!(v.profile["savedGroups"], json!([]));
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(&mut cx, |v, _, cx| {
                assert!(v.tabs[3].open_screen.as_ref().unwrap().error.is_some(), "it says why");
                v.save_and_close_group_now("g", cx);
                let saved = v.profile["savedGroups"][0]["tabs"].as_array().unwrap();
                let paths: Vec<_> = saved.iter().map(|t| t["path"].clone()).collect();
                assert_eq!(paths, [json!("/gone/x"), json!("/gone/y")]);
            })
            .unwrap();
    }

    #[test]
    fn a_group_with_no_name_goes_by_its_colour() {
        assert_eq!(group_label(&json!({ "name": "", "color": "cyan" })), "Cyan");
        assert_eq!(group_label(&json!({ "name": "Work", "color": "cyan" })), "Work");
    }
}
