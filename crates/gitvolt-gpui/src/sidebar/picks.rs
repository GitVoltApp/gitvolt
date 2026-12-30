//! The branch panels' multi-selection (web: `sidebar/picks.ts`): Ctrl/Cmd+click toggles a branch or a folder,
//! Shift+click and Shift+↑/↓ take the range from the anchor in the list's order, Ctrl/Cmd+Space toggles the keyboard's
//! row; Esc or a plain click clears it. A folder stands for every branch under it. The selection's menu, Delete and the
//! palette's "Delete selected branches" open the bulk delete (`refs/bulk_delete.rs`).

use super::model::{FlatRow, ItemKind, Section, SectionKind, SideItem};
use crate::app::GitVolt;
use crate::selection::SelectMods;
use crate::ui::menu::MenuRow;
use gpui::*;
use std::collections::HashSet;

/// The panels whose rows multi-select: the branch ones.
pub(super) fn picks_in(kind: SectionKind) -> bool {
    matches!(kind, SectionKind::Local | SectionKind::Remote | SectionKind::Gitflow)
}

/// A row a selection can hold: a branch or a folder.
pub(super) fn pickable(row: &FlatRow) -> bool {
    match row {
        FlatRow::Folder { .. } => true,
        FlatRow::Item { item, .. } => matches!(item.kind, ItemKind::Local { .. } | ItemKind::Remote { .. }),
    }
}

/// Ctrl/Cmd+click or Ctrl/Cmd+Space: `key` in or out. The first toggle takes the anchor (the row last clicked) along, as a
/// list's click, then Ctrl+click, picks both.
pub(super) fn toggle(picks: &mut Vec<String>, anchor: Option<&str>, key: &str) {
    if picks.is_empty()
        && let Some(a) = anchor.filter(|a| *a != key)
    {
        picks.push(a.to_string());
    }
    match picks.iter().position(|k| k == key) {
        Some(at) => {
            picks.remove(at);
        }
        None => picks.push(key.to_string()),
    }
}

/// Shift: the rows from the anchor's to `to`, in the list's order (`to` alone without an anchor in the list).
pub(super) fn range(rows: &[FlatRow], anchor: Option<&str>, to: usize) -> Vec<String> {
    let Some(last) = rows.len().checked_sub(1) else { return Vec::new() };
    let to = to.min(last);
    let from = anchor.and_then(|a| rows.iter().position(|r| r.key() == a)).unwrap_or(to);
    rows[from.min(to)..=from.max(to)].iter().filter(|r| pickable(r)).map(|r| r.key().to_string()).collect()
}

/// The rows that show as picked: the picked ones, and every row under a picked folder.
pub(super) fn shown(rows: &[FlatRow], picks: &[String]) -> HashSet<usize> {
    let mut out = HashSet::new();
    if picks.is_empty() {
        return out;
    }
    let mut under: Option<u8> = None;
    for (i, r) in rows.iter().enumerate() {
        let depth = match r {
            FlatRow::Folder { depth, .. } | FlatRow::Item { depth, .. } => *depth,
        };
        if under.is_some_and(|d| depth <= d) {
            under = None;
        }
        if under.is_some() {
            out.insert(i);
        } else if picks.iter().any(|k| k == r.key()) {
            out.insert(i);
            if matches!(r, FlatRow::Folder { .. }) {
                under = Some(depth);
            }
        }
    }
    out
}

/// What a selection or a folder stands for: its local branches and its remote ones `(remote, branch)`, each once.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Picked {
    pub(crate) locals: Vec<String>,
    pub(crate) remotes: Vec<(String, String)>,
}

impl Picked {
    pub(crate) fn len(&self) -> usize {
        self.locals.len() + self.remotes.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn add(&mut self, item: &SideItem) {
        match &item.kind {
            ItemKind::Local { .. } if !self.locals.contains(&item.name) => self.locals.push(item.name.clone()),
            ItemKind::Remote { remote, .. } => {
                let pair = (remote.clone(), item.name.clone());
                if !self.remotes.contains(&pair) {
                    self.remotes.push(pair);
                }
            }
            _ => {}
        }
    }
}

/// The branches `keys` of `kind`'s panel stand for, into `into`: a branch, or every branch under a folder (nested ones too)
/// that the filter shows.
pub(super) fn resolve(sections: &[Section], kind: SectionKind, keys: &[String], filter: &str, into: &mut Picked) {
    let Some(section) = sections.iter().find(|s| s.kind == kind) else { return };
    let q = filter.trim().to_lowercase();
    let shows = |it: &SideItem| q.is_empty() || it.full_name().to_lowercase().contains(&q);
    let folder_prefix = format!("{}:", kind.key());
    for key in keys {
        if let Some(it) = section.items.iter().find(|it| it.key == *key) {
            into.add(it);
            continue;
        }
        let Some(path) = key.strip_prefix(&folder_prefix) else { continue };
        let (remote, prefix) = match kind {
            SectionKind::Remote => match path.split_once('/') {
                Some((r, rest)) => (Some(r), format!("{rest}/")),
                None => (Some(path), String::new()),
            },
            _ => (None, format!("{path}/")),
        };
        for it in section.items.iter().filter(|it| shows(it) && it.name.starts_with(&prefix)) {
            let theirs = match &it.kind {
                ItemKind::Remote { remote: r, .. } => Some(r.as_str()),
                _ => None,
            };
            if theirs == remote {
                into.add(it);
            }
        }
    }
}

impl GitVolt {
    /// A Ctrl/Cmd or Shift click on a branch panel's row: the selection changes, and nothing else. Whether it took it.
    pub(super) fn pick_click(&mut self, kind: SectionKind, i: usize, mods: SelectMods, cx: &mut Context<Self>) -> bool {
        if !(mods.ctrl || mods.shift) || !picks_in(kind) {
            return false;
        }
        let Some(tab) = self.tabs.get_mut(self.active) else { return false };
        let Some(panel) = tab.side.panels.iter().find(|p| p.kind == kind).cloned() else { return false };
        let Some(row) = panel.rows.get(i).filter(|r| pickable(r)) else { return false };
        let key = row.key().to_string();
        let anchor = tab.side.anchor.get(&kind).cloned();
        if mods.shift {
            tab.side.picks.insert(kind, range(&panel.rows, anchor.as_deref(), i));
            tab.side.anchor.entry(kind).or_insert(key);
        } else {
            toggle(tab.side.picks.entry(kind).or_default(), anchor.as_deref(), &key);
            tab.side.anchor.insert(kind, key);
        }
        tab.side.cursor.insert(kind, i);
        tab.side.keys = Some(kind);
        cx.notify();
        true
    }

    /// A plain click on a branch panel's row: the selection goes, and the row's the next range's start.
    pub(super) fn plain_pick(&mut self, kind: SectionKind, key: &str) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        tab.side.picks.clear();
        if picks_in(kind) {
            tab.side.anchor.insert(kind, key.to_string());
        }
    }

    /// Esc: the selection goes. Whether there was one.
    pub(crate) fn clear_side_picks(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(tab) = self.tabs.get_mut(self.active) else { return false };
        if tab.side.picks.values().all(Vec::is_empty) {
            return false;
        }
        tab.side.picks.clear();
        cx.notify();
        true
    }

    /// Every branch the active tab's selection stands for, in the panels' order.
    pub(crate) fn side_picked(&self, cx: &App) -> Picked {
        let mut out = Picked::default();
        let Some(tab) = self.tabs.get(self.active) else { return out };
        let filter = tab.side.filter.read(cx).text().to_string();
        for s in &tab.side.sections {
            if let Some(keys) = tab.side.picks.get(&s.kind) {
                resolve(&tab.side.sections, s.kind, keys, &filter, &mut out);
            }
        }
        out
    }

    /// The branches a folder row stands for.
    fn folder_picked(&self, kind: SectionKind, key: &str, cx: &App) -> Picked {
        let mut out = Picked::default();
        if let Some(tab) = self.tabs.get(self.active) {
            let filter = tab.side.filter.read(cx).text().to_string();
            resolve(&tab.side.sections, kind, &[key.to_string()], &filter, &mut out);
        }
        out
    }

    /// Whether row `i` of `kind`'s panel shows as picked.
    fn row_picked(&self, kind: SectionKind, i: usize) -> bool {
        let Some(tab) = self.tabs.get(self.active) else { return false };
        let Some(picks) = tab.side.picks.get(&kind).filter(|p| !p.is_empty()) else { return false };
        tab.side.panels.iter().find(|p| p.kind == kind).is_some_and(|p| shown(&p.rows, picks).contains(&i))
    }

    /// A row's menu: the selection's when it's on a picked row, else the row's own, a branch folder's with its bulk delete.
    pub(super) fn side_row_menu(
        &self,
        kind: SectionKind,
        i: usize,
        row: &FlatRow,
        this: &WeakEntity<GitVolt>,
        cx: &App,
    ) -> Vec<MenuRow> {
        if self.row_picked(kind, i) {
            return vec![bulk_row(
                self.side_picked(cx),
                "Delete the selected branches: a dialog lists each first",
                this,
            )];
        }
        match row {
            FlatRow::Item { item, .. } => self.side_item_menu(kind, item, this),
            FlatRow::Folder { key, remote, .. } => {
                let mut rows = self.side_folder_menu(kind, key, remote.as_deref(), this);
                if picks_in(kind) {
                    let picked = self.folder_picked(kind, key, cx);
                    rows.push(MenuRow::Separator);
                    rows.push(bulk_row(picked, "Delete every branch in this folder: a dialog lists each first", this));
                }
                rows
            }
        }
    }

    /// A key on a branch panel's selection: Ctrl/Cmd+Space, Shift+↑/↓, Delete and Backspace. Whether it took it.
    pub(super) fn pick_key(&mut self, k: &Keystroke, kind: SectionKind, cx: &mut Context<Self>) -> bool {
        let m = &k.modifiers;
        let picked_any = self.tabs.get(self.active).is_some_and(|t| t.side.picks.values().any(|p| !p.is_empty()));
        if matches!(k.key.as_str(), "delete" | "backspace") && !m.modified() && picked_any {
            let picked = self.side_picked(cx);
            self.open_bulk_delete(picked, cx);
            return true;
        }
        if !picks_in(kind) {
            return false;
        }
        let Some(tab) = self.tabs.get_mut(self.active) else { return false };
        let Some(panel) = tab.side.panels.iter().find(|p| p.kind == kind).cloned() else { return false };
        let Some(last) = panel.rows.len().checked_sub(1) else { return false };
        let cursor = tab.side.cursor.get(&kind).copied().unwrap_or(0).min(last);
        let ctrl = (m.control || m.platform) && !m.shift && !m.alt;
        if k.key == "space" && ctrl {
            if let Some(row) = panel.rows.get(cursor).filter(|r| pickable(r)) {
                let key = row.key().to_string();
                let anchor = tab.side.anchor.get(&kind).cloned();
                toggle(tab.side.picks.entry(kind).or_default(), anchor.as_deref(), &key);
                tab.side.anchor.insert(kind, key);
                cx.notify();
            }
            return true;
        }
        let shift_only = m.shift && !(m.control || m.platform || m.alt);
        if shift_only && matches!(k.key.as_str(), "up" | "down") {
            let to = if k.key == "down" { (cursor + 1).min(last) } else { cursor.saturating_sub(1) };
            let anchor = tab.side.anchor.entry(kind).or_insert_with(|| panel.rows[cursor].key().to_string()).clone();
            tab.side.picks.insert(kind, range(&panel.rows, Some(&anchor), to));
            tab.side.cursor.insert(kind, to);
            tab.side.scroll_of(kind).scroll_to_item(to, ScrollStrategy::Nearest);
            cx.notify();
            return true;
        }
        false
    }
}

/// `Delete N branches…`, opening the bulk delete's dialog; off with none.
fn bulk_row(picked: Picked, tooltip: &str, this: &WeakEntity<GitVolt>) -> MenuRow {
    let n = picked.len();
    let label = format!("Delete {n} {}…", if n == 1 { "branch" } else { "branches" });
    let weak = this.clone();
    MenuRow::action("branch.deleteSelected", label, "trash-2", tooltip.to_string(), move |_, cx| {
        let picked = picked.clone();
        weak.update(cx, |v, cx| v.open_bulk_delete(picked, cx)).ok();
    })
    .disabled_if((n == 0).then(|| "No branches here".to_string()))
}

#[cfg(test)]
mod tests;
