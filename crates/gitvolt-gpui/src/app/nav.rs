//! The graph's selection and the keyboard's moves: arrows, Page Up and Down, Shift+arrows, the scrollbar.

use super::{GitVolt, KeyArea, STATUS_H, TAB_H, TOOLBAR_H};
use gpui::prelude::*;
use gpui::*;

impl GitVolt {
    pub(crate) fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.select_against(ix, 0, cx);
    }

    /// Selects row `ix`, a merge's files against its parent `parent` (the rebase editor puts a selection back so).
    pub(crate) fn select_against(&mut self, ix: usize, parent: usize, cx: &mut Context<Self>) {
        if self.tabs.get(self.active).is_some_and(|t| t.selected != Some(ix))
            && self.ask_unsaved(move |v, cx| v.select_against(ix, parent, cx), cx)
        {
            return;
        }
        self.flush_drafts();
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let Some(row) = tab.graph.as_ref().and_then(|g| g.rows.get(ix)) else { return };
        let (kind, id, worktree) = (row.kind, row.id.to_string(), row.worktree.clone());
        // Another row: the open file closes, as any selection change closes it (`showCommit`). File History stays: it's
        // a view of its own.
        if tab.selected != Some(ix) && tab.history.is_none() {
            tab.diff = None;
            tab.put_merge(None);
        }
        tab.carry = None;
        tab.wip_follow = None;
        tab.details_error = None;
        tab.files_error = None;
        tab.panel_slow = false;
        tab.selected = Some(ix);
        tab.older_focus = false;
        tab.revealed = None;
        tab.compare = None;
        tab.picks = Default::default();
        tab.keys = KeyArea::Graph;
        tab.commit = None;
        tab.parent = parent;
        tab.files = None;
        tab.list.scroll_to_item(ix, ScrollStrategy::Nearest);
        let repo = tab.id;
        cx.notify();
        match (kind, worktree) {
            (gitvolt_graph::NodeKind::Commit | gitvolt_graph::NodeKind::Merge | gitvolt_graph::NodeKind::Stash, _) => {
                self.read_commit(repo, id, cx)
            }
            (gitvolt_graph::NodeKind::Wip, Some(w)) => {
                self.show_draft(repo, cx);
                self.check_amend(repo, cx);
                self.read_wip(repo, w, cx);
            }
            _ => {}
        }
    }

    fn move_selection(&mut self, by: i64, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let Some(count) = tab.graph.as_ref().map(|g| g.rows.len()) else { return };
        if count == 0 {
            return;
        }
        let at = tab.selected.map_or(0, |s| (s as i64 + by).clamp(0, count as i64 - 1) as usize);
        self.select(at, cx);
    }

    /// Page Up and Down, in what was last clicked in.
    pub(super) fn page(&mut self, down: bool, window: &Window, cx: &mut Context<Self>) {
        let height = window.viewport_size().height.as_f32();
        let sign = if down { 1. } else { -1. };
        // In the graph, a page of rows from the keyboard's row.
        if let Some(tab) =
            self.tabs.get(self.active).filter(|t| t.keys == KeyArea::Graph && t.diff.is_none() && t.history.is_none())
        {
            // The list's own height, without the banners above it (web: the scroller's `clientHeight`).
            let list = tab.list.0.borrow().base_handle.bounds().size.height.as_f32();
            let view = if list > 0. {
                list
            } else {
                height - self.chrome.title_h() - TAB_H - TOOLBAR_H - STATUS_H - crate::table::HEADER_H
            };
            let rows = ((view / crate::metrics::row_h()).floor() - 1.).max(1.);
            return self.move_selection((sign * rows) as i64, cx);
        }
        if self.diff_text_keys() {
            use crate::diff::view::CaretMove;
            return self.diff_caret(if down { CaretMove::PageDown } else { CaretMove::PageUp }, false, cx);
        }
        if self.tabs.get(self.active).is_some_and(|t| t.keys == KeyArea::Files && t.files.is_some()) {
            self.page_files(down, cx);
        } else {
            self.scroll_diff(sign * (height / crate::metrics::line_h() - 8.).max(1.), cx);
        }
    }

    /// ↑ / ↓ move what was last clicked in: the graph, the file list, the history's list or the diff.
    pub(super) fn arrow(&mut self, down: bool, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        if tab.open_in.menu.is_some() {
            return self.step_open_in(down, cx);
        }
        let by = if down { 1 } else { -1 };
        match tab.keys {
            KeyArea::History if tab.history.is_some() => self.step_history(down, cx),
            KeyArea::Files if tab.files.is_some() => self.step_files(down, cx),
            _ if self.diff_text_keys() => self.diff_caret(
                if down { crate::diff::view::CaretMove::Down } else { crate::diff::view::CaretMove::Up },
                false,
                cx,
            ),
            _ if self.diff_open() => self.scroll_diff(by as f32, cx),
            _ => {
                if !self.older_key(down, cx) {
                    self.move_selection(by, cx);
                }
            }
        }
    }

    /// ↓ on the last row of a truncated graph takes the keyboard to Load older commits, ↑ there gives it back to the rows,
    /// the selection as it was. True: the arrow was its.
    fn older_key(&mut self, down: bool, cx: &mut Context<Self>) -> bool {
        let Some(tab) = self.tabs.get_mut(self.active) else { return false };
        let Some(g) = tab.graph.as_ref().filter(|g| g.truncated) else {
            tab.older_focus = false;
            return false;
        };
        if tab.keys != KeyArea::Graph {
            return false;
        }
        let last = g.rows.len().checked_sub(1);
        if tab.older_focus {
            if !down {
                tab.older_focus = false;
                cx.notify();
            }
            return true;
        }
        if down && last.is_some() && tab.selected == last {
            tab.older_focus = true;
            tab.list.scroll_to_item(g.rows.len(), ScrollStrategy::Nearest);
            cx.notify();
            return true;
        }
        false
    }

    /// Shift+↑ / ↓: the range from the anchor grows, in the graph. False: they're not the graph's (a file or the rebase
    /// editor is on top, or the keyboard's elsewhere).
    pub(super) fn extend(&mut self, down: bool, cx: &mut Context<Self>) -> bool {
        let Some(tab) = self.tabs.get(self.active) else { return false };
        if tab.keys != KeyArea::Graph || tab.diff.is_some() || tab.history.is_some() || tab.rebase_shown().is_some() {
            return false;
        }
        let Some(count) = tab.graph.as_ref().map(|g| g.rows.len()).filter(|n| *n > 0) else { return false };
        let at = tab.selected.map_or(0, |s| if down { (s + 1).min(count - 1) } else { s.saturating_sub(1) });
        if tab.selected != Some(at) {
            self.select_row(at, crate::selection::SelectMods { ctrl: false, shift: true }, cx);
        }
        true
    }

    /// Rename…: a display name for the tab; the repository is unchanged.
    /// Shift+↓/↑: the graph's selection grows; with a file open, the next or previous change (`changeKeys.ts`). A field
    /// keeps them, extending its own selection.
    pub(super) fn shift_arrow(&mut self, down: bool, window: &mut Window, cx: &mut Context<Self>) {
        if crate::ui::input::is_typing(window) {
            return cx.propagate();
        }
        if self.sidebar_takes(if down { "shift-down" } else { "shift-up" }, window, cx) || self.extend(down, cx) {
            return;
        }
        // In the text, as in Monaco, they select (`changeKeys.ts` leaves them to it).
        if self.diff_text_keys() {
            use crate::diff::view::CaretMove;
            return self.diff_caret(if down { CaretMove::Down } else { CaretMove::Up }, true, cx);
        }
        if self.diff_open() {
            return self.step_change(down, cx);
        }
        cx.propagate();
    }

    pub(super) fn diff_open(&self) -> bool {
        self.tabs.get(self.active).is_some_and(|t| t.diff.is_some())
    }

    pub(crate) fn scroll_to_pointer(&mut self, y: Pixels, top: Pixels, height: Pixels, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let handle = &tab.list.0.borrow().base_handle;
        let max = handle.max_offset().y;
        let Some((thumb, _)) = crate::ui::scrollbar::thumb(height.as_f32(), height.as_f32(), max.as_f32(), 0.) else {
            return;
        };
        let share = (((y - top).as_f32() - self.scrollbar_grab) / (height.as_f32() - thumb).max(1.)).clamp(0., 1.);
        handle.set_offset(point(handle.offset().x, -max * share));
        cx.notify();
    }
}
