//! The sidebar's handlers: relisting, focus, keys, jumps, row menus, drags and the last-push read.

use super::model::{FlatRow, ItemKind, Panel, PanelSpec, SectionKind, SideItem, resize_pair, section_key};
use super::state::SideDrag;
use super::{DEFAULT_SIDEBAR_W, Edge, MAX_W, MIN_W, ROW_H};
use crate::app::GitVolt;
use crate::ui::menu;
use gitvolt_core::api::Request;
use gpui::prelude::*;
use gpui::*;

impl GitVolt {
    /// The forge said something about the tab's list or its target.
    pub(crate) fn forge_list_changed(&mut self, repo: u32, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo) {
            tab.sync_mr_section(cx);
            tab.forge.pipelines.changed();
        }
        cx.notify();
    }

    pub(crate) fn relist_sidebar(&mut self, repo: u32, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo) {
            tab.side.relist(cx);
            cx.notify();
        }
    }

    /// Esc or ↓ in the filter: the keyboard goes to the first open panel.
    pub(super) fn focus_sidebar_body(&mut self, repo: u32, cx: &mut Context<Self>) {
        let focus = self.focus.clone();
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo) {
            tab.side.keys = tab.side.panels.iter().find(|p| !p.collapsed).map(|p| p.kind);
        }
        self.focus_next_frame = Some(focus);
        cx.notify();
    }

    pub(crate) fn focus_sidebar_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar_narrow = false;
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        tab.sidebar_open = true;
        let input = tab.side.filter.clone();
        input.update(cx, |i, cx| i.select_all_text(cx));
        window.focus(&input.read(cx).focus.clone(), cx);
        cx.notify();
    }

    pub(crate) fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        let open_file = self.tabs.get(self.active).is_some_and(|t| t.diff.is_some() || t.history.is_some());
        if open_file {
            if let Some(tab) = self.tabs.get_mut(self.active) {
                tab.sidebar_open = !tab.sidebar_open;
            }
        } else {
            self.sidebar_narrow = !self.sidebar_narrow;
        }
        cx.notify();
    }

    pub(crate) fn focus_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar_narrow = false;
        self.strip_keys_off();
        window.focus(&self.focus, cx);
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.sidebar_open = true;
            tab.side.keys = tab.side.panels.iter().find(|p| !p.collapsed).map(|p| p.kind);
        }
        cx.notify();
    }

    /// ↑, ↓ and the page keys are bound to the graph's actions, which GPUI runs before any key listener: while the sidebar
    /// has the keyboard, they're its.
    pub(crate) fn sidebar_takes(&mut self, key: &'static str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.tabs.get(self.active).is_none_or(|t| t.side.keys.is_none()) {
            return false;
        }
        Keystroke::parse(key).is_ok_and(|k| self.sidebar_key(&k, window, cx))
    }

    /// A key while the sidebar has the keyboard. Whether it took it.
    pub(crate) fn sidebar_key(&mut self, k: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let menu_key = crate::menus::is_menu_key(k);
        if let Some(kind) = self.tabs.get(self.active).and_then(|t| t.side.keys)
            && self.pick_key(k, kind, cx)
        {
            return true;
        }
        if k.modifiers.modified() && !menu_key {
            return false;
        }
        let Some(tab) = self.tabs.get_mut(self.active) else { return false };
        let tab_id = tab.id;
        let Some(kind) = tab.side.keys else { return false };
        let Some(panel) = tab.side.panels.iter().find(|p| p.kind == kind).cloned() else { return false };
        let count = panel.rows.len();
        let cursor = tab.side.cursor.get(&kind).copied().unwrap_or(0).min(count.saturating_sub(1));
        let list = tab.side.scroll_of(kind).0.borrow().base_handle.clone();
        if menu_key {
            // The active row's menu, below that row.
            let Some(row) = panel.rows.get(cursor) else { return true };
            let weak = cx.weak_entity();
            let rows = self.side_row_menu(kind, cursor, row, &weak, cx);
            let (bounds, top) = (list.bounds(), list.bounds().top() + list.offset().y);
            let y = (top + px(ROW_H) * cursor as f32).clamp(bounds.top(), bounds.bottom() - px(ROW_H));
            let at = Bounds::new(point(bounds.left(), y), size(bounds.size.width, px(ROW_H)));
            crate::menus::open_for_row(row.key().to_string(), rows, at, px(0.), window, cx);
            return true;
        }
        let page = page_rows(list.bounds().size.height.as_f32());
        let to = match k.key.as_str() {
            "down" => cursor + 1,
            "up" => cursor.saturating_sub(1),
            "home" => 0,
            "end" => count.saturating_sub(1),
            "pagedown" => cursor + page,
            "pageup" => cursor.saturating_sub(page),
            "enter" | "space" => {
                match panel.rows.get(cursor) {
                    Some(FlatRow::Item { item, .. }) => {
                        if let ItemKind::Mr { mr, .. } = &item.kind {
                            let n = mr.number;
                            self.forge_open_mr(tab_id, n, cx);
                            return true;
                        }
                        // A submodule has no commit here to go to: Enter opens it, as its double click does.
                        if let ItemKind::Submodule { .. } = &item.kind {
                            let item = item.clone();
                            self.side_double_click(&item, cx);
                            return true;
                        }
                        let target = item.target.clone();
                        // Found, the keyboard goes to the graph with the selection.
                        let found = target
                            .as_ref()
                            .is_some_and(|sha| tab.graph.as_ref().is_some_and(|g| g.by_sha.contains_key(sha.as_str())));
                        self.jump_to(target, cx);
                        if found && let Some(tab) = self.tabs.get_mut(self.active) {
                            tab.side.keys = None;
                        }
                    }
                    Some(FlatRow::Folder { key, .. }) => {
                        let key = key.clone();
                        tab.side.toggle(key, cx);
                        self.save_side_prefs(&[], cx);
                    }
                    None => {}
                }
                return true;
            }
            "left" | "right" => {
                if let Some(FlatRow::Folder { key, collapsed, .. }) = panel.rows.get(cursor)
                    && *collapsed == (k.key == "right")
                {
                    let key = key.clone();
                    tab.side.toggle(key, cx);
                    self.save_side_prefs(&[], cx);
                }
                return true;
            }
            // The row's eye: hides or shows its branch or tag.
            "h" => {
                match panel.rows.get(cursor) {
                    Some(FlatRow::Item { item, .. }) => self.toggle_side_item(item, cx),
                    // A branch or tag folder's: what's under it, as Alt+click.
                    Some(FlatRow::Folder { key, remote: None, .. }) => {
                        let prefix = super::view::folder_prefix(kind, key);
                        let hidden = self.folder_looks_hidden(kind, &prefix);
                        self.pick_view_folder(prefix, kind == SectionKind::Tags, hidden, cx);
                    }
                    _ => {}
                }
                return true;
            }
            "tab" | "escape" => {
                tab.side.keys = None;
                cx.notify();
                return k.key == "escape";
            }
            _ => return false,
        };
        let to = to.min(count.saturating_sub(1));
        tab.side.cursor.insert(kind, to);
        tab.side.scroll_of(kind).scroll_to_item(to, ScrollStrategy::Nearest);
        // The list's arrow keys swap the view's MR/PR.
        let next_mr = match panel.rows.get(to) {
            Some(FlatRow::Item { item, .. }) if to != cursor => match &item.kind {
                ItemKind::Mr { mr, .. } => Some(mr.number),
                _ => None,
            },
            _ => None,
        };
        if let Some(n) = next_mr {
            self.forge_open_mr_as(tab_id, n, true, cx);
        }
        cx.notify();
        true
    }

    /// A row's commit, selected; or says it's not there.
    pub(crate) fn jump_to(&mut self, target: Option<String>, cx: &mut Context<Self>) {
        match target {
            Some(sha) => self.go_to_sha(&sha, cx),
            None => self.show_toast("Not in the loaded history", cx),
        }
    }

    /// A row's double-click: a branch is checked out (a checked-out one does nothing; one checked out in another worktree
    /// makes that worktree the tab's), a worktree becomes the tab's active one.
    pub(crate) fn side_double_click(&mut self, item: &SideItem, cx: &mut Context<Self>) {
        match &item.kind {
            ItemKind::Local { .. } => {
                let tab = self.tabs.get(self.active);
                let elsewhere = tab.and_then(|t| t.local_branch(&item.name)?.checked_out.filter(|w| *w != t.worktree));
                match elsewhere {
                    Some(w) => self.switch_worktree(w, cx),
                    None => self.checkout_local(&item.name, cx),
                }
            }
            ItemKind::Remote { remote, full, .. } => {
                let branch = full.trim_start_matches(&format!("refs/remotes/{remote}/")).to_string();
                self.checkout_remote(remote, &branch, item.target.as_deref().unwrap_or_default(), cx);
            }
            ItemKind::Submodule { status, .. } => self.activate_submodule(item.name.clone(), status, cx),
            ItemKind::Worktree { path, .. } => self.switch_worktree(path.clone(), cx),
            _ => {}
        }
    }

    pub(crate) fn go_to_sha(&mut self, sha: &str, cx: &mut Context<Self>) {
        let at = self.tabs.get(self.active).and_then(|t| t.graph.as_ref()?.by_sha.get(sha).copied());
        match at {
            Some(at) => {
                if let Some(tab) = self.tabs.get_mut(self.active) {
                    tab.history = None;
                    tab.diff = None;
                }
                self.select(at, cx);
            }
            // The branch preset may hide it: what hides it unfolds.
            None => self.reveal_commit(sha.to_string(), None, false, "Not in the loaded history".into(), cx),
        }
    }

    /// A folder row's menu: a remote's, or hiding or showing what's under a branch or tag folder.
    pub(super) fn side_folder_menu(
        &self,
        kind: SectionKind,
        key: &str,
        remote: Option<&str>,
        this: &WeakEntity<GitVolt>,
    ) -> Vec<menu::MenuRow> {
        match remote {
            Some(r) => self.remote_rows(r, this),
            None => {
                let prefix = super::view::folder_prefix(kind, key);
                let hidden = self.folder_looks_hidden(kind, &prefix);
                vec![self.preset_folder_row(&prefix, kind == SectionKind::Tags, hidden, this)]
            }
        }
    }

    pub(super) fn side_item_menu(&self, item: &SideItem, this: &WeakEntity<GitVolt>) -> Vec<menu::MenuRow> {
        match &item.kind {
            ItemKind::Local { .. } | ItemKind::Remote { .. } => {
                let row = item
                    .target
                    .as_ref()
                    .and_then(|t| self.tabs.get(self.active)?.graph.as_ref()?.by_sha.get(t).copied());
                let Some(row) = row else {
                    return vec![
                        menu::MenuRow::pending("sidebar.showInGraph", "Show in graph", "git-graph")
                            .disabled("Not in the loaded history"),
                    ];
                };
                let chip = self.tabs.get(self.active).and_then(|t| t.graph.as_ref()).and_then(|g| {
                    g.rows[row]
                        .chips
                        .iter()
                        .find(|c| c.name.as_ref() == item.name.as_str() || c.name.as_ref() == item.full_name())
                        .cloned()
                });
                let fallback = crate::model::Chip {
                    name: item.full_name().into(),
                    head: matches!(item.kind, ItemKind::Local { is_head: true, .. }),
                    local: matches!(item.kind, ItemKind::Local { .. }),
                    remote: matches!(item.kind, ItemKind::Remote { .. }),
                    tag: false,
                    remotes: Vec::new(),
                    worktree: None,
                    mismatch: None,
                    ..Default::default()
                };
                let mut rows = self.commit_rows(row, Some(chip.as_ref().unwrap_or(&fallback)), this);
                rows.push(menu::MenuRow::Separator);
                let (weak, sha) = (this.clone(), item.target.clone().unwrap_or_default());
                rows.push(menu::MenuRow::action(
                    "sidebar.showInGraph",
                    "Show in graph",
                    "git-graph",
                    "Select this commit in the graph",
                    move |_, cx| {
                        let sha = sha.clone();
                        weak.update(cx, |v, cx| v.go_to_sha(&sha, cx)).ok();
                    },
                ));
                rows
            }
            ItemKind::Worktree { path, branch, head, .. } => {
                self.worktree_rows(path, branch.as_deref(), head.as_deref(), this)
            }
            ItemKind::Stash { message, .. } => {
                self.stash_rows(item.target.as_deref().unwrap_or_default(), message, this)
            }
            ItemKind::Tag { .. } => self.tag_rows(&item.name, item.target.as_deref(), true, this),
            ItemKind::Submodule { status, url, recorded, .. } => {
                self.sidebar_submodule_rows(&item.name, status, url.as_deref(), recorded, this)
            }
            ItemKind::Mr { mr, forge } => self.mr_rows(mr, *forge, this),
        }
    }

    pub(crate) fn on_side_drag(&mut self, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        if let Some(d) = self.mr_drag.as_mut() {
            if e.pressed_button != Some(MouseButton::Left) {
                return self.end_resize_drag(cx);
            }
            d.live = crate::forge::mrview::fitted_width(d.w + e.position.x.as_f32() - d.x, d.docked, d.room);
            cx.notify();
            return;
        }
        match self.side_drag {
            SideDrag::None => {}
            SideDrag::Details { x, w } => {
                if e.pressed_button != Some(MouseButton::Left) {
                    return self.end_side_drag(cx);
                }
                self.details_w = (w + x - e.position.x.as_f32())
                    .round()
                    .clamp(crate::details::DETAILS_MIN, crate::details::details_max(self.details_room));
                cx.notify();
            }
            SideDrag::WipSplit { y, ratio } => {
                if e.pressed_button != Some(MouseButton::Left) {
                    return self.end_side_drag(cx);
                }
                let height = crate::ui::Ui::get(cx).anchor("wip-split").map_or(0., |b| b.size.height.as_f32());
                if height > 0. {
                    let (lo, hi) = crate::wip::split_bounds(height);
                    self.wip_ratio = (ratio + (e.position.y.as_f32() - y) / height).clamp(lo, hi);
                    cx.notify();
                }
            }
            SideDrag::Width { x, w } => {
                if e.pressed_button != Some(MouseButton::Left) {
                    return self.end_side_drag(cx);
                }
                self.sidebar_w = (w + e.position.x.as_f32() - x).round().clamp(MIN_W, MAX_W);
                cx.notify();
            }
            SideDrag::Divider { y, upper, lower, up_h, low_h } => {
                if e.pressed_button != Some(MouseButton::Left) {
                    return self.end_side_drag(cx);
                }
                let (u, l) = resize_pair(up_h, low_h, e.position.y.as_f32() - y);
                if let Some(tab) = self.tabs.get(self.active) {
                    let (a, b) = (tab.side.panels[upper].kind, tab.side.panels[lower].kind);
                    self.side_weights.insert(a, u);
                    self.side_weights.insert(b, l);
                    cx.notify();
                }
            }
        }
    }

    /// A key on a panel's edge, as the web's `PanelResizer`: ←/→ 16 px, Home and End the narrowest and the widest,
    /// Enter the default width. Whether it took it.
    pub(crate) fn edge_key(&mut self, edge: Edge, k: &Keystroke, cx: &mut Context<Self>) -> bool {
        if k.modifiers.modified() {
            return false;
        }
        // The details panel grows to the left.
        let (width, min, max, default, sign) = match edge {
            Edge::Sidebar => (self.sidebar_w, MIN_W, MAX_W, DEFAULT_SIDEBAR_W, 1.),
            Edge::Details => (
                self.details_w.min(crate::details::details_max(self.details_room)),
                crate::details::DETAILS_MIN,
                crate::details::details_max(self.details_room),
                crate::details::DETAILS_W,
                -1.,
            ),
            Edge::History => {
                let Some(h) = self.tabs.get(self.active).and_then(|t| t.history.as_ref()) else { return false };
                (h.list_w, crate::history::LIST_MIN, crate::history::LIST_MAX, crate::history::LIST_W, 1.)
            }
        };
        let next = match k.key.as_str() {
            "left" => width - sign * 16.,
            "right" => width + sign * 16.,
            "home" => min,
            "end" => max,
            "enter" => default,
            _ => return false,
        };
        let next = next.round().clamp(min, max);
        match edge {
            Edge::Sidebar => self.sidebar_w = next,
            Edge::Details => self.details_w = next,
            Edge::History => {
                if let Some(h) = self.tabs.get_mut(self.active).and_then(|t| t.history.as_mut()) {
                    h.list_w = next;
                }
                self.keep_list_w();
                cx.notify();
                return true;
            }
        }
        self.save_layout();
        cx.notify();
        true
    }

    /// The cursor of the edge being dragged, while one is: the sidebar's, a panel's, a split's, a column's, the flyout's;
    /// and that of a column being moved.
    pub(crate) fn resizing(&self) -> Option<CursorStyle> {
        let history = self.tabs.get(self.active).and_then(|t| t.history.as_ref()).is_some_and(|h| h.resizing.is_some());
        if history {
            Some(CursorStyle::ResizeColumn)
        } else if self.mr_drag.is_some()
            || self.column_drag.is_some()
            || matches!(self.side_drag, SideDrag::Width { .. } | SideDrag::Details { .. })
        {
            Some(CursorStyle::ResizeLeftRight)
        } else if self.split_drag.is_some()
            || matches!(self.side_drag, SideDrag::WipSplit { .. } | SideDrag::Divider { .. })
        {
            Some(CursorStyle::ResizeUpDown)
        } else if self.head_drag.as_ref().is_some_and(|d| d.dragging()) {
            Some(CursorStyle::ClosedHand)
        } else {
            None
        }
    }

    /// A move during any edge's drag.
    pub(crate) fn on_resize_drag(&mut self, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        self.on_split_drag(e, cx);
        self.on_side_drag(e, cx);
        self.on_column_drag(e, cx);
        self.on_head_drag(e, cx);
        self.on_list_resize(e, cx);
    }

    /// The release that ends any edge's drag, which keeps where it got to.
    pub(crate) fn end_resize_drag(&mut self, cx: &mut Context<Self>) {
        let was = self.resizing().is_some();
        self.end_split_drag();
        self.end_side_drag(cx);
        self.end_column_drag(cx);
        self.end_head_drag(cx);
        self.end_list_resize();
        if let Some(d) = self.mr_drag.take()
            && d.live != d.w
        {
            self.mr_set_width(Some(d.live), d.docked, cx);
        }
        if was {
            cx.notify();
        }
    }

    pub(crate) fn end_side_drag(&mut self, cx: &mut Context<Self>) {
        if self.side_drag != SideDrag::None {
            self.side_drag = SideDrag::None;
            self.save_layout();
            cx.notify();
        }
    }

    pub(super) fn side_specs(&self, panels: &[Panel]) -> Vec<PanelSpec> {
        panels
            .iter()
            .map(|p| PanelSpec { collapsed: p.collapsed, weight: self.side_weights.get(&p.kind).copied() })
            .collect()
    }
}

/// PageUp and PageDown's step: the rows a list `height` px tall shows, less one (web: `SidebarPanel`'s `page`).
pub(super) fn page_rows(height: f32) -> usize {
    let height = if height > 0. { height } else { 240. };
    ((height / ROW_H).floor() as usize).saturating_sub(1).max(1)
}

impl GitVolt {
    /// The strip's chevron or a panel's icon: leaves a file view for the graph, that panel open.
    pub(super) fn expand_sidebar(&mut self, kind: Option<SectionKind>, cx: &mut Context<Self>) {
        self.sidebar_narrow = false;
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.sidebar_open = true;
            if let Some(kind) = kind {
                tab.side.collapsed.remove(&section_key(kind));
                tab.side.relist(cx);
                // On a file, the strip's click goes back to the graph, as the web UI does.
                tab.history = None;
                tab.diff = None;
                self.save_side_prefs(&[], cx);
            }
        }
        cx.notify();
    }
}

impl GitVolt {
    /// `lastPushCache.ts`: a failure isn't kept, so the card says "Never seen on the remote" this time and the next hover
    /// asks again.
    pub(super) fn read_last_push(&mut self, repo: u32, remote_ref: String, shown: u64, cx: &mut Context<Self>) {
        if cfg!(test) {
            return;
        }
        let (api, r) = (self.api.clone(), remote_ref.clone());
        let done = self.rt.spawn(async move {
            api.dispatch(Request::LastPush { repo: crate::app::core_repo(repo), remote_ref: r }).await
        });
        cx.spawn(async move |this, cx| {
            let answer = done.await;
            this.update(cx, |this, cx| {
                let key = super::push_key(repo, &remote_ref);
                let got = match answer {
                    Ok(Ok(v)) => super::LastPush::Known(v),
                    _ => super::LastPush::Failed(shown),
                };
                this.last_pushes.borrow_mut().insert(key, got);
                cx.refresh_windows();
            })
            .ok();
        })
        .detach();
    }

    /// A push, fetch or prune can change what the card says: the tab's are asked again (`repoChanged`, `refsUpdated`).
    pub(crate) fn forget_last_pushes(&mut self, tab: u32) {
        let prefix = super::push_key(tab, "");
        self.last_pushes.borrow_mut().retain(|k, _| !k.starts_with(&prefix));
    }
}
