//! Opening, reloading and closing tabs (`ui/src/tabs/*`, `ui/src/open/*`).

use super::tab::{OpenAs, Stale, Tab};
use super::{CORE_BITS, GitVolt, commit_limit, core_repo};
use crate::model::{GraphView, graph_view};
use crate::sidebar::{Section, sections_of};
use gitvolt_core::api::Request;
use gpui::prelude::*;
use gpui::*;
use std::rc::Rc;

impl GitVolt {
    /// The tabs on one of the core's repositories.
    pub(crate) fn tabs_on(&self, repo: u32) -> Vec<u32> {
        self.tabs.iter().filter(|t| !t.is_open_tab() && core_repo(t.id) == repo).map(|t| t.id).collect()
    }

    /// A tab id free on `repo`: the first tab is plainly the repository's id.
    /// Tab `holder` (its state id) shows `repo`: the core lets go of a repository no tab holds, with its caches and
    /// its watcher (`ui/src/app/watch.ts`'s `holdRepo`). A lost hold only keeps the handle until a later one.
    pub(crate) fn hold_repo(&self, holder: String, repo: u32) {
        if cfg!(test) {
            self.sent
                .borrow_mut()
                .push(crate::write::call("holdRepo", serde_json::json!({ "holder": holder, "repo": repo })));
            return;
        }
        let api = self.api.clone();
        self.rt.spawn(async move { api.dispatch(Request::HoldRepo { holder, repo }).await });
    }

    /// Tab `holder` closed: the last tab holding its repository lets go of it (`releaseRepo`).
    pub(crate) fn release_repo(&self, holder: String) {
        if cfg!(test) {
            self.sent.borrow_mut().push(crate::write::call("releaseRepo", serde_json::json!({ "holder": holder })));
            return;
        }
        let api = self.api.clone();
        self.rt.spawn(async move { api.dispatch(Request::ReleaseRepo { holder }).await });
    }

    /// Tab `holder` went while `repo` was being opened for it: with no other tab on it, the core lets go of it.
    pub(crate) fn let_go_repo(&self, holder: String, repo: u32) {
        if cfg!(test) {
            self.hold_repo(holder.clone(), repo);
            return self.release_repo(holder);
        }
        let api = self.api.clone();
        self.rt.spawn(async move {
            api.dispatch(Request::HoldRepo { holder: holder.clone(), repo }).await.ok();
            api.dispatch(Request::ReleaseRepo { holder }).await
        });
    }

    fn free_tab_id(&self, repo: u32) -> u32 {
        (0..).map(|n| repo | (n << CORE_BITS)).find(|id| !self.tabs.iter().any(|t| t.id == *id)).unwrap_or(repo)
    }

    /// Opens a path; an active Open tab takes it (a fresh start opens the folder in its only tab).
    pub(crate) fn open(&mut self, path: String, cx: &mut Context<Self>) {
        // One waiting to be connected isn't blank: it's another repository's.
        let here = self.tabs.get(self.active).filter(|t| t.is_open_tab() && t.reconnect.is_none()).map(|t| t.id);
        self.open_in(path, here, cx);
    }

    /// `in_tab`: the Open tab the repository takes the place of.
    pub(crate) fn open_in(&mut self, path: String, in_tab: Option<u32>, cx: &mut Context<Self>) {
        self.open_as(OpenAs { path, in_tab, new_tab: false, alias: None, at: None, activate: true, from: None }, cx);
    }

    /// "Open in a new tab": a second tab on the same repository (`from`'s, on its machine), whichever worktree this
    /// path is.
    fn open_new_tab(&mut self, from: u32, path: String, cx: &mut Context<Self>) {
        let from = Some(core_repo(from));
        self.open_as(OpenAs { path, in_tab: None, new_tab: true, alias: None, at: None, activate: true, from }, cx);
    }

    /// The tab already showing it, else one of its own on the same repository (web: `openWorktreeTab`). `from`: the
    /// tab (or repository) it's opened from: a worktree of a remote repository is a path on that machine.
    pub(crate) fn open_worktree_tab(&mut self, from: u32, path: String, cx: &mut Context<Self>) {
        let conn = self.api.remote_key(core_repo(from));
        let same = |t: &Tab| !t.is_open_tab() && t.worktree == path && t.conn.as_deref() == conn.as_deref();
        if let Some(i) = self.tabs.iter().position(same) {
            self.active = i;
            self.save_tabs(cx);
            cx.notify();
            return;
        }
        self.open_new_tab(from, path, cx);
    }

    pub(crate) fn open_as(&mut self, how: OpenAs, cx: &mut Context<Self>) {
        let OpenAs { path, in_tab, new_tab, alias, at: place, activate, from } = how;
        let asked = path.clone();
        let api = self.api.clone();
        let opened = self.rt.spawn(async move {
            let shown = api.clone();
            let v = api
                .open_beside(from, path, |repo, worktree| {
                    if activate {
                        // Its watch reads the worktree shown first, the others' after.
                        shown.show_worktree(repo, worktree);
                    }
                })
                .await?;
            let id = v["id"].as_u64().unwrap_or(0) as u32;
            Ok::<_, gitvolt_core::error::GbError>((
                id,
                v["name"].as_str().unwrap_or_default().to_string(),
                v["worktree"].as_str().unwrap_or_default().to_string(),
                v["path"].as_str().unwrap_or_default().to_string(),
            ))
        });
        // A test waits for the read here, as `open_remote_tab` does: a tokio thread never wakes the test's scheduler.
        #[cfg(test)]
        let opened = std::future::ready(self.rt.block_on(opened));
        cx.spawn(async move |this, cx| {
            let result = opened.await;
            this.update(cx, |this, cx| match result {
                Ok(Ok((id, name, worktree, repo_path))) => {
                    crate::bench::mark("repo_open");
                    this.note_recent(&repo_path, &name);
                    let spot = in_tab.and_then(|t| this.tabs.iter().position(|x| x.id == t));
                    // Already showing that worktree: there it goes, unless a tab of its own was asked for.
                    let already = this
                        .tabs
                        .iter()
                        .position(|t| core_repo(t.id) == id && !t.is_open_tab() && t.worktree == worktree)
                        .filter(|_| !new_tab);
                    if let Some(i) = already {
                        if activate {
                            this.active = i;
                        }
                        if let Some(s) = spot {
                            let on = this.tabs[i].id;
                            let gone = this.tabs.remove(s);
                            if !gone.is_open_tab() {
                                this.release_repo(gone.state_id);
                            }
                            this.active = this.tabs.iter().position(|t| t.id == on).unwrap_or(0);
                        }
                    } else {
                        let opened = crate::tabs::Opened {
                            id,
                            name: name.clone(),
                            worktree: worktree.clone(),
                            path: repo_path.clone(),
                        };
                        match spot {
                            Some(s) => {
                                let state = this.tabs[s].state_id.clone();
                                this.tabs.remove(s);
                                this.add_opened_tab(opened, alias.clone(), Some(state), s, cx);
                                if activate {
                                    this.active = s;
                                }
                            }
                            None => {
                                let at = place
                                    .unwrap_or(if this.tabs.is_empty() {
                                        0
                                    } else {
                                        (this.active + 1).min(this.tabs.len())
                                    })
                                    .min(this.tabs.len());
                                this.add_opened_tab(opened, alias.clone(), None, at, cx);
                                if activate {
                                    this.active = at;
                                }
                            }
                        }
                    }
                    this.save_tabs(cx);
                    cx.notify();
                }
                Ok(Err(e)) => this.open_failed(in_tab, &asked, e.message, cx),
                Err(e) => this.open_failed(in_tab, &asked, e.to_string(), cx),
            })
            .ok();
        })
        .detach();
    }

    /// A tab on `path` on another machine, through the remote agent `connect` starts there (the bootstrap; the built
    /// agent in tests), `label` naming that machine: the connection already open to it, else a new one. The tab
    /// opens after the active one and shows; a failure is a toast. Not a recent, and not saved for the next start, which
    /// needs how the machine is reached: the connection form's tabs have it (`reached`).
    #[cfg_attr(
        not(all(test, unix)),
        allow(dead_code, reason = "the connection form calls it: remote-agent.md's plan, step 3")
    )]
    pub(crate) fn open_remote_tab(
        &mut self,
        label: String,
        connect: crate::backend::Connector,
        path: String,
        cx: &mut Context<Self>,
    ) {
        let api = self.api.clone();
        let asked = path.clone();
        let opened = self.rt.spawn(async move {
            let conn = api.connect(&label, &label, connect).await?;
            let v = api.open_remote(&conn, path).await?;
            let repo = v["id"].as_u64().unwrap_or(0) as u32;
            api.show_worktree(repo, v["worktree"].as_str().unwrap_or_default());
            let watch = api.clone();
            tokio::spawn(async move {
                if let Err(e) = watch.dispatch(Request::WatchRepo { repo }).await {
                    eprintln!("Couldn't watch remote repository {repo}: {}", e.message);
                }
            });
            Ok::<_, gitvolt_core::error::GbError>(crate::tabs::Opened {
                id: repo,
                name: v["name"].as_str().unwrap_or_default().to_string(),
                worktree: v["worktree"].as_str().unwrap_or_default().to_string(),
                path: v["path"].as_str().unwrap_or_default().to_string(),
            })
        });
        // A test waits for the connection here, as `reload_with` waits for its read.
        #[cfg(test)]
        let opened = std::future::ready(self.rt.block_on(opened));
        cx.spawn(async move |this, cx| {
            let result = opened.await;
            this.update(cx, |this, cx| match result {
                Ok(Ok(opened)) => {
                    let at = if this.tabs.is_empty() { 0 } else { (this.active + 1).min(this.tabs.len()) };
                    this.add_opened_tab(opened, None, None, at, cx);
                    this.active = at;
                    this.save_tabs(cx);
                    cx.notify();
                }
                Ok(Err(e)) => this.open_failed(None, &asked, e.message, cx),
                Err(e) => this.open_failed(None, &asked, e.to_string(), cx),
            })
            .ok();
        })
        .detach();
    }

    /// A tab on what the core opened, at `at`; its state id, given or new.
    pub(crate) fn add_opened_tab(
        &mut self,
        o: crate::tabs::Opened,
        alias: Option<String>,
        state_id: Option<String>,
        at: usize,
        cx: &mut Context<Self>,
    ) -> String {
        self.add_tab_on(o, alias, state_id, at, false, cx)
    }

    /// `background`: a restored tab not shown, whose reads wait until it is.
    pub(crate) fn add_tab_on(
        &mut self,
        o: crate::tabs::Opened,
        alias: Option<String>,
        state_id: Option<String>,
        at: usize,
        background: bool,
        cx: &mut Context<Self>,
    ) -> String {
        let id = self.free_tab_id(o.id);
        let mut tab = Tab::new(id, alias.clone().unwrap_or_else(|| o.name.clone()).into(), cx);
        tab.alias = alias;
        tab.repo_name = o.name.into();
        tab.worktree = o.worktree.clone();
        tab.repo_path = o.path;
        tab.remote = self.api.remote_label(o.id).map(Into::into);
        tab.conn = self.api.remote_key(o.id).map(Into::into);
        tab.relabel();
        // A remote repository's settings went by `host:path` before: they move to its key.
        if let Some(label) = tab.remote.clone() {
            let (from, to) = (format!("{label}:{}", tab.repo_path), tab.settings_key());
            if self.profile["repos"][&from].is_object() && !self.profile["repos"][&to].is_object() {
                self.update_profile(
                    move |p| {
                        super::move_repo_settings(p, &from, &to);
                    },
                    cx,
                );
            }
        }
        if let Some(s) = state_id {
            tab.state_id = s;
        }
        let state = tab.state_id.clone();
        self.hold_repo(state.clone(), core_repo(id));
        self.restore_columns(&mut tab);
        if background {
            // Read once it's shown (`show_stale`), so a start reads only the shown tab's graph.
            tab.stale = Some(Stale { journal: true });
        }
        self.tabs.insert(at.min(self.tabs.len()), tab);
        if !background {
            self.reload(id, cx);
            self.read_repo_info(id, cx);
            self.load_journal(id, o.worktree, cx);
        }
        state
    }

    /// A tab not on screen is marked to read again once it's shown (`show_stale`), rather than now: `true`. The shown
    /// one isn't: `false`.
    pub(crate) fn mark_stale(&mut self, id: u32) -> bool {
        if self.tabs.get(self.active).is_some_and(|t| t.id == id) {
            return false;
        }
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) {
            tab.stale.get_or_insert_default();
        }
        true
    }

    /// Each frame: the shown tab reads what waited while it was in the background, and the watcher hears which
    /// worktree is on screen.
    pub(crate) fn show_stale(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active).filter(|t| !t.is_open_tab()) else { return };
        let (id, core) = (tab.id, core_repo(tab.id));
        let stale = tab.stale.take();
        let info = tab.info.is_null();
        if self.shown_worktree.as_ref().is_none_or(|(r, w)| *r != core || *w != tab.worktree) {
            self.shown_worktree = Some((core, tab.worktree.clone()));
            if !cfg!(test) {
                self.api.show_worktree(core, &tab.worktree);
            }
        }
        let Some(stale) = stale else { return };
        self.reload_with(id, true, cx);
        self.reread_wip(id, cx);
        if info {
            self.read_repo_info(id, cx);
        }
        if stale.journal {
            let worktree = self.tabs[self.active].worktree.clone();
            self.load_journal(id, worktree, cx);
        }
    }

    /// Reads the tab's graph and sidebar, parsed and formatted off the UI thread.
    pub(crate) fn reload(&mut self, repo: u32, cx: &mut Context<Self>) {
        self.reload_with(repo, false, cx);
    }

    /// `cached`: the repository's last sidebar does if nothing changed since it was read (a tab shown again).
    fn reload_with(&mut self, repo: u32, cached: bool, cx: &mut Context<Self>) {
        let core = core_repo(repo);
        let changes = self.repo_changes.get(&core).copied().unwrap_or(0);
        let cached = cached
            .then(|| self.sidebars.get(&core).filter(|(n, _)| *n == changes).map(|(_, s)| serde_json::Value::clone(s)))
            .flatten();
        let shown = self.tabs.get(self.active).is_some_and(|t| t.id == repo);
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo) else { return };
        if tab.loading {
            tab.again = true;
            return;
        }
        tab.loading = true;
        let api = self.api.clone();
        let worktree = tab.worktree.clone();
        let asked = worktree.clone();
        let limit = tab.limit.unwrap_or_else(|| commit_limit(&self.settings));
        let held = tab.held_graph.clone();
        let (view, pin) = self.graph_options(repo);
        let read = self.rt.spawn(async move {
            // The tab's own worktree: its HEAD, labels and row-0 WIP, as `withActive` and the core's `active` have them.
            let active = (!worktree.is_empty()).then(|| worktree.clone());
            let ask = crate::reads::GraphAsk { repo: core_repo(repo), limit, pin, active, view, shown, since: 0 };
            let (held, mut sidebar, fresh) = crate::reads::tab(&*api, ask, held, cached).await?;
            crate::sidebar::with_active_sidebar(&mut sidebar, &worktree);
            let view_json = held.1.view.as_ref().and_then(|v| serde_json::to_value(v).ok());
            let sections = SendSections(sections_of(&sidebar, &worktree, view_json.as_ref()));
            Ok::<_, gitvolt_core::error::GbError>((SendGraph(graph_view(&held.1)), sections, sidebar, fresh, held))
        });
        // A test waits for the read here: its answer coming in on the runtime's thread would wake the task below from
        // there, which GPUI's test scheduler refuses as not deterministic, whenever the task got there first.
        #[cfg(test)]
        let read = std::future::ready(self.rt.block_on(read));
        cx.spawn(async move |this, cx| {
            let result = read.await;
            this.update(cx, |this, cx| {
                let Some(tab) = this.tabs.iter_mut().find(|t| t.id == repo) else { return };
                tab.loading = false;
                // Read for the worktree the tab showed before a switch: dropped, and read again for this one.
                if tab.worktree != asked {
                    tab.again = false;
                    return this.reload(repo, cx);
                }
                if tab.first_graph_at.is_none() {
                    tab.first_graph_at = Some(std::time::Instant::now());
                    if shown && let Some(tx) = this.restore_graph.take() {
                        tx.send(()).ok();
                    }
                    if tab.last_fetch.is_none() {
                        this.fetch_after_settle(repo, cx);
                    }
                }
                let Some(tab) = this.tabs.iter_mut().find(|t| t.id == repo) else { return };
                let was_wip = tab.is_wip_selected();
                let was_selected = tab.selected.is_some() || tab.revealed.is_some();
                let mut took_wip_place: Option<usize> = None;
                match result {
                    Ok(Ok((graph, sections, raw, fresh, held))) => {
                        tab.held_graph = Some(held);
                        if let Some(fresh) = fresh {
                            this.sidebars.insert(core, (changes, Rc::new(fresh)));
                        }
                        tab.sidebar = Rc::new(raw);
                        // Worktrees the last read listed and this one doesn't (removed): their drafts go.
                        let gone: Vec<String> = match tab.graph.as_ref() {
                            Some(old) if !graph.0.worktrees.is_empty() => old
                                .worktrees
                                .iter()
                                .map(|w| w.path.clone())
                                .filter(|p| *p != tab.repo_path && !graph.0.worktrees.iter().any(|w| w.path == *p))
                                .collect(),
                            _ => Vec::new(),
                        };
                        // A commit that takes the selected WIP row's place is selected instead (below).
                        let took = was_wip
                            .then(|| {
                                let old = tab.graph.as_ref()?;
                                let wt = tab.selected.and_then(|i| old.rows.get(i)).and_then(|r| r.worktree.clone())?;
                                old.commit_after_wip(&graph.0, &wt, &tab.worktree)
                            })
                            .flatten();
                        took_wip_place = took;
                        // The selection follows its commit across a reload.
                        // What's on screen stays where it was: the selected commit if it shows, else the top row. At
                        // the very top it stays at the top (`anchoredScrollTop`), so a row added above shows.
                        if let Some(old) = tab.graph.as_ref()
                            && -tab.list.0.borrow().base_handle.offset().y.as_f32() >= 1.
                        {
                            let handle = tab.list.0.borrow().base_handle.clone();
                            let (top, view) = (-handle.offset().y.as_f32(), handle.bounds().size.height.as_f32());
                            let on_screen = tab.selected.filter(|i| {
                                (*i as f32 + 1.) * crate::metrics::row_h() > top
                                    && (*i as f32) * crate::metrics::row_h() < top + view
                            });
                            let anchor = on_screen.or(Some((top / crate::metrics::row_h()).floor() as usize));
                            if let Some(a) = anchor
                                && let Some(id) = old.rows.get(a).map(|r| r.id.clone())
                                && let Some(now) = graph.0.by_sha.get(id.as_ref())
                                && *now != a
                            {
                                let to = (top + (*now as f32 - a as f32) * crate::metrics::row_h()).max(0.);
                                handle.set_offset(point(handle.offset().x, px(-to)));
                            }
                        }
                        let selected =
                            tab.selected.and_then(|i| tab.graph.as_ref()?.rows.get(i)).map(|r| r.id.to_string());
                        tab.selected = selected.and_then(|id| graph.0.by_sha.get(&id).copied());
                        // A commit shown from those a preset hides takes its row once it has one; with no preset (All,
                        // every loaded commit a row) one without is gone (`setGraph`).
                        if let Some(id) = tab.revealed.clone() {
                            if let Some(i) = graph.0.by_sha.get(&id).copied() {
                                tab.selected = Some(i);
                                tab.revealed = None;
                            } else if graph.0.view.is_none() {
                                tab.revealed = None;
                            }
                        }
                        let before: Vec<SharedString> = if tab.picks.rows.is_empty() {
                            Vec::new()
                        } else {
                            tab.graph.as_ref().map_or(Vec::new(), |g| g.rows.iter().map(|r| r.id.clone()).collect())
                        };
                        // After the anchor: a write the user started moved HEAD, so its new tip shows.
                        let tip = graph.0.head_sha.clone();
                        if super::HeadWatch::saw(&mut tab.head_watch, tip.as_deref())
                            && let Some(ix) = tip.and_then(|t| graph.0.by_sha.get(&t).copied())
                        {
                            let handle = tab.list.0.borrow().base_handle.clone();
                            let (top, view) = (-handle.offset().y.as_f32(), handle.bounds().size.height.as_f32());
                            let to = reveal_scroll_top(ix, top, view, crate::metrics::row_h(), graph.0.rows.len());
                            if to != top {
                                handle.set_offset(point(handle.offset().x, px(-to)));
                            }
                        }
                        // An open reveal panel follows its row, or goes with it; its rows, laid out on the old graph's
                        // lanes, come again (below).
                        if tab.reveal.as_mut().is_some_and(|r| !r.follow(&graph.0.rows)) {
                            tab.reveal = None;
                        }
                        let reveal = tab.reveal.is_some();
                        tab.graph = Some(Rc::new(graph.0));
                        crate::bench::mark("graph_read");
                        tab.side.sections = sections.0;
                        tab.side.adopt_prefs(&this.profile["repos"][tab.settings_key().as_str()]);
                        tab.sync_mr_section(cx);
                        tab.side.relist(cx);
                        tab.error = None;
                        this.prune_drafts(&gone);
                        this.sync_row_drafts(repo, cx);
                        // An open menu that follows the repository (the Worktrees list) shows what's read now.
                        if crate::ui::menu::is_open(cx) {
                            this.with_window(cx, crate::ui::menu::refresh);
                        }
                        this.sync_paused(repo);
                        this.check_amend(repo, cx);
                        this.after_stop(repo, cx);
                        this.remap_picks(repo, &before, cx);
                        this.rerun_find(repo, cx);
                        this.recheck_name_box(repo, cx);
                        if reveal {
                            this.refresh_reveal(repo, cx);
                        }
                    }
                    // The active worktree is gone (removed elsewhere): the tab falls back to the main one, saved so.
                    Ok(Err(e))
                        if !tab.worktree.is_empty()
                            && tab.worktree != tab.repo_path
                            && e.message.ends_with(WORKTREE_GONE) =>
                    {
                        tab.worktree = tab.repo_path.clone();
                        tab.relabel();
                        tab.again = false;
                        let main = tab.worktree.clone();
                        this.load_journal(repo, main, cx);
                        this.save_tabs(cx);
                        return this.reload(repo, cx);
                    }
                    Ok(Err(e)) => tab.error = Some(e.message.into()),
                    Err(e) => tab.error = Some(e.to_string().into()),
                }
                let active = this.tabs.get(this.active).is_some_and(|t| t.id == repo);
                let Some(tab) = this.tabs.iter_mut().find(|t| t.id == repo) else { return };
                // A WIP row that's gone (the last change committed) leaves the panel with it, and its open file
                // (`clearSelection`); a commit that's gone (undone) too. A commit that took the WIP row's place keeps
                // the WIP's file open until its own list says where it went (`settle_carry`).
                let mut carried = None;
                if (was_wip && !tab.is_wip_selected())
                    || (tab.selected.is_none()
                        && tab.compare.is_none()
                        && tab.picks.rows.is_empty()
                        && tab.revealed.is_none())
                {
                    tab.selected = None;
                    tab.commit = None;
                    tab.files = None;
                    if was_selected && tab.history.is_none() {
                        let wip_file = tab
                            .diff
                            .as_ref()
                            .is_some_and(|d| matches!(d.file.origin, crate::details::Origin::Wip { .. }));
                        if took_wip_place.is_some() && wip_file && tab.merge.is_none() {
                            carried = tab.diff.take().map(|d| (d, tab.keys));
                        }
                        tab.diff = None;
                        tab.put_merge(None);
                        if tab.keys == super::KeyArea::Diff {
                            tab.keys = super::KeyArea::Graph;
                        }
                    }
                }
                let again = std::mem::take(&mut tab.again);
                // What selects a row acts on the tab in front: one in the background keeps its own until it's shown.
                let pending = tab
                    .select_after_load
                    .take_if(|sha| active && tab.graph.as_ref().is_some_and(|g| g.by_sha.contains_key(sha.as_str())));
                // Not in this read, and no other on its way: it won't show (deeper than the limit, or hidden), so it
                // doesn't jump there at some later reload.
                if active && !again {
                    tab.select_after_load = None;
                }
                let wip_row = (active && std::mem::take(&mut tab.reveal_wip))
                    .then(|| {
                        tab.graph.as_ref().and_then(|g| {
                            g.rows.iter().position(|r| r.worktree.as_deref() == Some(tab.worktree.as_str()))
                        })
                    })
                    .flatten();
                if again {
                    this.reload(repo, cx);
                }
                if let Some(row) = took_wip_place.filter(|_| active && wip_row.is_none() && pending.is_none()) {
                    this.select(row, cx);
                    if let Some((open, keys)) = carried
                        && let Some(tab) = this.tabs.iter_mut().find(|t| t.id == repo && t.selected == Some(row))
                    {
                        tab.carry = tab.graph.as_ref().and_then(|g| g.rows.get(row)).map(|r| r.id.to_string());
                        tab.diff = Some(open);
                        tab.keys = keys;
                    }
                }
                if let Some(row) = wip_row {
                    this.select(row, cx);
                }
                if let Some(sha) = pending {
                    this.go_to_sha(&sha, cx);
                }
                let waiting = this
                    .tabs
                    .iter_mut()
                    .find(|t| t.id == repo)
                    .map_or(Vec::new(), |t| std::mem::take(&mut t.after_reload));
                for f in waiting {
                    f(this, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The WIP's file kept open across the commit that took the WIP row's place (`carryToCommit`), once that commit's
    /// files are read: it moves to the same file there (by either path of a rename), in the same view and at the same
    /// place, or closes if the commit doesn't change it. Unsaved edits in it ask first; cancelled, it stays open.
    pub(crate) fn settle_carry(&mut self, repo: u32, id: &str, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo) else { return };
        if tab.carry.as_deref() != Some(id) {
            return;
        }
        let wip_open = tab.diff.as_ref().is_some_and(|d| matches!(d.file.origin, crate::details::Origin::Wip { .. }));
        if !wip_open || self.tabs.get(self.active).is_none_or(|t| t.id != repo) {
            if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo) {
                tab.carry = None;
            }
            return;
        }
        let again = id.to_string();
        if self.ask_unsaved(move |v, cx| v.settle_carry(repo, &again, cx), cx) {
            return;
        }
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo) else { return };
        tab.carry = None;
        let Some(open) = tab.diff.as_ref() else { return };
        let (scroll, md_scroll) = (open.scroll, open.md_scroll);
        let at = tab
            .files
            .as_ref()
            .filter(|f| f.commit.as_deref() == Some(id))
            .and_then(|f| f.changes.iter().position(|c| same_file(c, &open.file)));
        let Some(at) = at else {
            tab.diff = None;
            if tab.keys == super::KeyArea::Diff {
                tab.keys = super::KeyArea::Files;
            }
            return cx.notify();
        };
        self.open_file(at, cx);
        if let Some(d) = self.tabs.iter_mut().find(|t| t.id == repo).and_then(|t| t.diff.as_mut()) {
            d.restore_scroll(scroll, false);
            d.md_scroll = md_scroll;
        }
    }

    /// The journal's pause, where the operation's status reads it.
    pub(super) fn sync_paused(&mut self, repo: u32) {
        let Some(tab) = self.tabs.iter().find(|t| t.id == repo) else { return };
        let worktree = tab.wip_worktree().unwrap_or(tab.worktree.as_str()).to_string();
        let paused = self.ops.journal(repo, &worktree).and_then(|j| j.paused.clone());
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo) {
            tab.paused = paused;
        }
    }

    /// `ConflictBanner`'s watcher, per reload of the tab's worktree: an operation that ended outside GitVolt with its
    /// journal entry paused settles once; a new stop selects the WIP row, which holds the operation. It waits while
    /// a merge, rebase or pull of the repo runs: those states are transient.
    fn after_stop(&mut self, repo: u32, cx: &mut Context<Self>) {
        if self.integrating(repo) {
            return;
        }
        let Some(tab) = self.tabs.iter().find(|t| t.id == repo) else { return };
        let worktree = tab.worktree.clone();
        let Some(g) = tab.graph.clone() else { return };
        let progress = g.in_progress.get(&worktree);
        if progress.is_none() {
            let Some(entry) = self.ops.journal(repo, &worktree).and_then(|j| j.paused.as_ref()).map(|p| p.entry) else {
                return;
            };
            let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo) else { return };
            if tab.settled.insert(entry) {
                let ctx = crate::write::WriteCtx { repo, worktree: worktree.clone() };
                let w = crate::write::Write::new(&ctx, move |_| {
                    crate::write::call(
                        "settlePaused",
                        serde_json::json!({ "repo": crate::app::core_repo(repo), "worktree": worktree }),
                    )
                })
                .on_end(move |this, ok, _| {
                    if !ok && let Some(tab) = this.tabs.iter_mut().find(|t| t.id == repo) {
                        tab.settled.remove(&entry);
                    }
                });
                self.write(w, cx);
            }
            return;
        }
        let Some(p) = progress else { return };
        let stop = crate::commit_box::operation_view(p, None, None, &|_| None, &|_| None).stop;
        let is_active = self.tabs.get(self.active).is_some_and(|t| t.id == repo);
        let Some(wip_row) = g.rows.iter().position(|r| r.worktree.as_deref() == Some(worktree.as_str())) else {
            return;
        };
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo) else { return };
        if !is_active || tab.stops_shown.contains(&stop) {
            return;
        }
        tab.stops_shown.insert(stop);
        // Already there with a file open (a click beat it): leave the view alone.
        if tab.selected == Some(wip_row) && tab.diff.is_some() {
            return;
        }
        if tab.selected != Some(wip_row) {
            self.select(wip_row, cx);
        }
    }

    /// How deep the tab's graph reads: the commit limit setting, or more once a jump or Load older asked for it.
    pub(crate) fn graph_limit(&self, repo: u32) -> u32 {
        let setting = commit_limit(&self.settings);
        self.tabs.iter().find(|t| t.id == repo).and_then(|t| t.limit).unwrap_or(setting)
    }

    /// One more commit-limit step below the loaded ones (the web's `loadOlder`).
    pub(crate) fn load_older(&mut self, repo: u32, cx: &mut Context<Self>) {
        let limit = self.graph_limit(repo) + commit_limit(&self.settings);
        self.load_deep(repo, limit, None, cx);
    }

    /// Reads a deeper window; `select` once it holds that commit.
    pub(crate) fn load_deep(&mut self, repo: u32, limit: u32, select: Option<String>, cx: &mut Context<Self>) {
        let deep = self.graph_limit(repo).max(limit);
        self.begin_older(repo);
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo) else { return };
        tab.limit = Some(deep);
        tab.select_after_load = select;
        self.reload(repo, cx);
    }

    pub(crate) fn close_tab(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(id) = self.tabs.get(ix).map(|t| t.state_id.clone()) else { return };
        self.close_tab_ids(vec![id], None, cx);
    }

    pub(crate) fn close_other_tabs(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(keep) = self.tabs.get(ix).map(|t| t.state_id.clone()) else { return };
        let ids = self.tabs.iter().filter(|t| t.state_id != keep).map(|t| t.state_id.clone()).collect();
        self.close_tab_ids(ids, Some(keep), cx);
    }

    pub(crate) fn close_tabs_right(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(keep) = self.tabs.get(ix).map(|t| t.state_id.clone()) else { return };
        let ids = self.tabs.iter().skip(ix + 1).map(|t| t.state_id.clone()).collect();
        self.close_tab_ids(ids, Some(keep), cx);
    }

    /// Closes the tabs `ids` (state ids) once their unsaved work is settled. The tab that was active stays so if it's
    /// still open, else `keep` takes over (`closeMany`).
    pub(crate) fn close_tab_ids(&mut self, ids: Vec<String>, keep: Option<String>, cx: &mut Context<Self>) {
        let was = self.tabs.get(self.active).map(|t| t.state_id.clone());
        let closing = ids.clone();
        self.guard_tab_close(
            ids,
            Rc::new(move |v, cx| v.drop_tabs(&closing, [was.clone(), keep.clone()], true, cx)),
            cx,
        );
    }

    /// Closing tabs `ids` (the ✕, middle-click, Ctrl+W, the tab menu, a group's close): one with unsaved edits or an
    /// unsaved merge, in the background or not, is shown and asks [Save] [Discard edits] [Cancel]; `go` runs once every
    /// one is settled (web: `guardTabClose`).
    pub(crate) fn guard_tab_close(&mut self, ids: Vec<String>, go: crate::write::After, cx: &mut Context<Self>) {
        let Some(ix) = self.tabs.iter().position(|t| ids.contains(&t.state_id) && t.unsaved()) else {
            return go(self, cx);
        };
        self.set_active_tab(ix, cx);
        let again = go.clone();
        if !self.ask_unsaved(move |v, cx| v.guard_tab_close(ids.clone(), again.clone(), cx), cx) {
            go(self, cx);
        }
    }

    /// Closes the tabs `ids` without asking; the first of `active` still open is the active tab after. `remember`: onto
    /// the closed stack, for Reopen closed tab.
    pub(crate) fn drop_tabs(
        &mut self,
        ids: &[String],
        active: [Option<String>; 2],
        remember: bool,
        cx: &mut Context<Self>,
    ) {
        let mut at: Vec<usize> =
            self.tabs.iter().enumerate().filter(|(_, t)| ids.contains(&t.state_id)).map(|(i, _)| i).collect();
        // From the right, so each closed tab's index is where Reopen puts it back.
        at.sort_unstable_by(|a, b| b.cmp(a));
        for ix in at {
            self.drop_tab(ix, remember, cx);
        }
        let want = active.iter().flatten().find_map(|id| self.tabs.iter().position(|t| &t.state_id == id));
        if let Some(ix) = want.filter(|ix| *ix != self.active) {
            self.active = ix;
            self.save_tabs(cx);
        }
        // A machine's last tab closed: its connection ends.
        self.drop_idle_connections(cx);
    }

    /// The last tab on `repo` went: it isn't watched, and a remote one isn't opened again when its connection reconnects.
    /// Unless a tab opened it again meanwhile: it's kept, and watched again (that tab's watch may have gone first).
    pub(crate) fn stop_watching(&self, repo: u32) {
        let api = self.api.clone();
        let opens = api.remote_opens(repo);
        self.rt.spawn(async move {
            let unwatched = api.dispatch(Request::UnwatchRepo { repo }).await;
            if !api.forget_remote(repo, opens) {
                return api.dispatch(Request::WatchRepo { repo }).await;
            }
            unwatched
        });
    }

    fn drop_tab(&mut self, ix: usize, remember: bool, cx: &mut Context<Self>) {
        if ix >= self.tabs.len() {
            return;
        }
        let tab = self.tabs.remove(ix);
        if let Some(h) = tab.history.as_ref() {
            self.close_history_walk(tab.id, h);
        }
        if let Some((path, worktree)) = tab.saved_place().filter(|_| remember) {
            let path = worktree.unwrap_or(path).to_string();
            self.closed_tabs.push(crate::tabs::ClosedTab { path, alias: tab.alias.clone(), index: ix });
            if self.closed_tabs.len() > 20 {
                self.closed_tabs.remove(0);
            }
        }
        // Closed while it connected: it stops.
        if tab.reconnect.is_some() {
            tab.stop_connecting();
        }
        if !tab.is_open_tab() {
            self.release_repo(tab.state_id.clone());
            if self.tabs_on(core_repo(tab.id)).is_empty() {
                self.sidebars.remove(&core_repo(tab.id));
            }
            if !self.tabs.iter().any(|t| core_repo(t.id) == core_repo(tab.id) && !t.is_open_tab()) {
                crate::forge::forget_picker_answers(core_repo(tab.id));
                self.stop_watching(core_repo(tab.id));
            }
        }
        // A tab on the left closing keeps the active tab the same one.
        if ix < self.active {
            self.active -= 1;
        }
        self.active = self.active.min(self.tabs.len().saturating_sub(1));
        // With no tab open, the Open Repository screen.
        if self.tabs.is_empty() {
            self.open_blank_tab(cx);
        }
        self.save_tabs(cx);
        cx.notify();
    }

    pub(crate) fn reopen_tab(&mut self, cx: &mut Context<Self>) {
        if let Some(c) = self.closed_tabs.pop() {
            let at = Some(c.index);
            let how =
                OpenAs { path: c.path, in_tab: None, new_tab: true, alias: c.alias, at, activate: true, from: None };
            self.open_as(how, cx);
        }
    }
}

/// The graph's error for an active worktree that was removed (or never was one of the repository's).
const WORKTREE_GONE: &str = "is not a worktree of this repository";

/// Whether `a` is `b` under either path of a rename (`sameFile`).
pub(crate) fn same_file(a: &crate::details::FileChange, b: &crate::details::FileChange) -> bool {
    [Some(a.path.as_ref()), a.old_path.as_deref()]
        .into_iter()
        .flatten()
        .any(|p| p == b.path.as_ref() || Some(p) == b.old_path.as_deref())
}

/// Built on a worker, moved to the UI thread once.
struct SendGraph(GraphView);

struct SendSections(Vec<Section>);

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    /// A rebase's HEAD poll sends `refsUpdated` as each pick lands (the core's `head_ticker`): one that comes while
    /// the graph is being read reads it again once that read lands, so the last pick always shows.
    #[gpui::test]
    fn a_head_move_during_a_read_reads_the_graph_again(cx: &mut TestAppContext) {
        let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 0);
        window
            .update(&mut cx, |v, _, cx| {
                v.tabs[0].loading = true;
                for _ in 0..3 {
                    v.on_event(gitvolt_core::events::AppEvent::RefsUpdated { repo: 1 }, cx);
                }
                assert!(v.tabs[0].again, "one more read, not three");
            })
            .unwrap();
    }

    /// A change on a repository reads the shown tab again at once; another tab on it only once it's shown, and a tab
    /// on another repository not at all.
    #[gpui::test]
    fn a_change_reads_the_shown_tab_and_marks_the_others_on_its_repository(cx: &mut TestAppContext) {
        let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 0);
        window
            .update(&mut cx, |v, _, cx| {
                let second = 1 | (1 << CORE_BITS);
                v.tabs.push(Tab::new(second, "fixture 2".into(), cx));
                v.tabs.push(Tab::new(2, "other".into(), cx));
                for t in &mut v.tabs {
                    t.loading = true;
                }
                let changed = gitvolt_core::events::AppEvent::RepoChanged {
                    repo: 1,
                    kinds: vec![gitvolt_core::events::ChangeKind::Worktree],
                    worktrees: vec!["/w".into()],
                    versions: Default::default(),
                };
                v.on_event(changed, cx);
                v.on_event(gitvolt_core::events::AppEvent::RefsUpdated { repo: 1 }, cx);
                assert!(v.tabs[0].again && v.tabs[0].stale.is_none(), "the shown tab reads again");
                assert!(!v.tabs[1].again && v.tabs[1].stale.is_some(), "the other waits until it's shown");
                assert!(!v.tabs[2].again && v.tabs[2].stale.is_none(), "another repository's tab isn't touched");
                v.active = 1;
                v.show_stale(cx);
                assert!(v.tabs[1].again && v.tabs[1].stale.is_none(), "shown, it reads");
                assert_eq!(v.shown_worktree.as_ref().map(|s| s.0), Some(1));
            })
            .unwrap();
    }

    /// The panel's lists are read one at a time for a worktree: a change meanwhile reads once more after, not again
    /// beside it; another worktree's read starts at once.
    #[gpui::test]
    fn wip_lists_are_read_one_at_a_time(cx: &mut TestAppContext) {
        let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 0);
        window
            .update(&mut cx, |v, _, cx| {
                v.read_wip(1, "/w".into(), cx);
                assert_eq!(v.tabs[0].wip_read, Some(("/w".into(), false)));
                v.read_wip(1, "/w".into(), cx);
                assert_eq!(v.tabs[0].wip_read, Some(("/w".into(), true)), "one more after");
                assert!(!v.wip_read_done(1, "/x"), "another worktree's answer leaves it");
                assert!(v.wip_read_done(1, "/w"));
                assert_eq!(v.tabs[0].wip_read, None);
                v.read_wip(1, "/w".into(), cx);
                v.read_wip(1, "/x".into(), cx);
                assert_eq!(v.tabs[0].wip_read, Some(("/x".into(), false)), "the panel's new worktree reads at once");
            })
            .unwrap();
    }

    /// Closing a tab in the background whose open file isn't saved shows it and asks, as the active one does; Cancel
    /// closes nothing, and Close others closes every one once it's discarded, back on the tab it was kept for.
    #[gpui::test]
    fn closing_a_background_tab_with_unsaved_edits_asks_first(cx: &mut TestAppContext) {
        let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 0);
        window
            .update(&mut cx, |v, _, cx| {
                for n in [2, 3] {
                    v.tabs.push(Tab::new(n, format!("tab {n}").into(), cx));
                }
                v.tabs[1].diff = Some(crate::app::tests::unsaved_file(cx));
                v.close_tab(1, cx);
            })
            .unwrap();
        cx.run_until_parked();
        let state = |cx: &mut VisualTestContext| {
            window.update(cx, |v, _, cx| (v.tabs.len(), v.active, crate::ui::popover::is_open(cx))).unwrap()
        };
        assert_eq!(state(&mut cx), (3, 1, true), "it's shown, and asks");
        cx.simulate_keystrokes("escape");
        assert_eq!(state(&mut cx), (3, 1, false), "Cancel closes nothing");
        // Each close path goes through the same guard: Ctrl+W, the tab menu's three, a group's.
        window.update(&mut cx, |v, _, cx| v.close_other_tabs(2, cx)).unwrap();
        cx.run_until_parked();
        assert_eq!(state(&mut cx), (3, 1, true));
        // Discard edits arms in place, then goes.
        for _ in 0..2 {
            cx.update(|_, cx| crate::ui::popover::age_for_test(cx));
            let discard = cx.update(|_, cx| crate::ui::Ui::get(cx).anchor("popover:discard")).expect("Discard edits");
            cx.simulate_click(discard.center(), Modifiers::none());
            cx.run_until_parked();
        }
        let left = window.read_with(&cx, |v, _| (v.tabs.len(), v.active, v.tabs[0].id)).unwrap();
        assert_eq!(left, (1, 0, 3), "the kept tab, active");
    }

    #[gpui::test]
    fn a_closed_tab_lets_go_of_its_repository(cx: &mut TestAppContext) {
        let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 0);
        let holder = window.read_with(&cx, |v, _| v.tabs[0].state_id.clone()).unwrap();
        window.update(&mut cx, |v, _, cx| v.close_tab(0, cx)).unwrap();
        let sent = window.read_with(&cx, |v, _| v.sent.borrow().clone()).unwrap();
        assert!(sent.contains(&crate::write::call("releaseRepo", serde_json::json!({ "holder": holder }))), "{sent:?}");
        // The Open tab that takes its place holds nothing, and lets go of nothing when it closes.
        window.update(&mut cx, |v, _, cx| v.close_tab(0, cx)).unwrap();
        let releases = window
            .read_with(&cx, |v, _| v.sent.borrow().iter().filter(|s| s["method"] == "releaseRepo").count())
            .unwrap();
        assert_eq!(releases, 1);
    }
}

/// The scroll offset that shows row `index` after a write the user started moved HEAD (`revealScrollTop`): unchanged
/// while the row is fully on screen, else the row with two rows of look-back above it, within the scrollable range.
fn reveal_scroll_top(index: usize, top: f32, view: f32, row_h: f32, rows: usize) -> f32 {
    let row_top = index as f32 * row_h;
    if row_top >= top && row_top + row_h <= top + view {
        return top;
    }
    let max = (rows as f32 * row_h - view).max(0.);
    ((index as f32 - 2.) * row_h).max(0.).min(max)
}

#[cfg(test)]
mod reveal_tests {
    use super::reveal_scroll_top;

    #[test]
    fn a_new_tip_off_screen_shows_with_two_rows_above_it() {
        assert_eq!(reveal_scroll_top(3, 0., 100., 20., 50), 0., "on screen: stays");
        assert_eq!(reveal_scroll_top(10, 0., 100., 20., 50), 160.);
        assert_eq!(reveal_scroll_top(1, 400., 100., 20., 50), 0., "above: down to the top");
        assert_eq!(reveal_scroll_top(49, 0., 100., 20., 50), 900., "the last row: no further than the bottom");
        assert_eq!(reveal_scroll_top(4, 0., 90., 20., 50), 40., "partly shown counts as off screen");
    }

    #[test]
    fn only_a_finished_writes_head_move_reveals() {
        use crate::app::HeadWatch;
        let mut w = Some(HeadWatch::new(Some("a".into())));
        assert!(!HeadWatch::saw(&mut w, Some("b")), "still running: a rebase's steps don't count");
        assert!(w.is_some());
        w.as_mut().unwrap().done = true;
        assert!(HeadWatch::saw(&mut w, Some("b")));
        assert!(w.is_none(), "once per write");
        let mut w = Some(HeadWatch::new(Some("a".into())));
        w.as_mut().unwrap().done = true;
        assert!(!HeadWatch::saw(&mut w, Some("a")));
        assert!(!HeadWatch::saw(&mut w, Some("a")));
        assert!(w.is_none(), "two graphs without a move end it");
    }
}
