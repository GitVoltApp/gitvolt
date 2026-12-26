//! What isn't committed yet in the groups' repositories (`ui/src/open/GroupChanges.tsx`).

use super::{GroupRow, groups_of};
use crate::app::GitVolt;
use crate::details::StatusCounts;
use crate::open::OpenView;
use crate::theme;
use crate::ui::tooltip::tip;
use gitvolt_core::api::Request;
use gitvolt_core::settings::GroupedRepo;
use gitvolt_core::status::WipCounts;
use gpui::prelude::*;
use gpui::*;
use std::collections::{BTreeSet, HashMap};

#[derive(Default)]
pub(crate) struct GroupChanges {
    /// The Open tab showing its Groups view, and the repositories in them.
    shown: Option<(u32, BTreeSet<String>)>,
    /// By the repository's path; one git can't read isn't there.
    counts: HashMap<String, StatusCounts>,
    /// The newest read: its answer is the one shown.
    newest: u64,
}

impl GroupChanges {
    /// A row's: a repository's own, a group's added up over all it opens; nothing with none.
    pub(super) fn of(&self, row: &GroupRow) -> Option<AnyElement> {
        let text = match row {
            GroupRow::Repo { repo, .. } => self.added_up(&[repo]),
            GroupRow::Group { opens, .. } => {
                self.added_up(&opens.iter().flat_map(|(_, repos)| repos.iter().copied()).collect::<Vec<_>>())
            }
        };
        let (sum, text) = text?;
        let items = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .pr(px(6.))
            .text_size(px(11.))
            .text_color(theme::text_secondary())
            .children(crate::wip::status_count_items(sum, 12.));
        Some(tip(text, items).into_any_element())
    }

    /// `repos`' changes by kind, and what the tooltip says of them.
    pub(super) fn added_up(&self, repos: &[&GroupedRepo]) -> Option<(StatusCounts, String)> {
        let changed: Vec<&StatusCounts> =
            repos.iter().filter_map(|r| self.counts.get(&r.path)).filter(|c| c.iter().any(|n| *n > 0)).collect();
        if changed.is_empty() {
            return None;
        }
        let sum: StatusCounts = std::array::from_fn(|kind| changed.iter().map(|c| c[kind]).sum());
        let kinds = ["modified", "added", "deleted", "renamed", "conflicted"];
        let said: Vec<String> =
            sum.iter().zip(kinds).filter(|(n, _)| **n > 0).map(|(n, kind)| format!("{n} {kind}")).collect();
        let whole = match repos.len() {
            1 => String::new(),
            n => format!(" in {} of {n} repositories", changed.len()),
        };
        Some((sum, format!("Not committed yet{whole}: {}", said.join(" · "))))
    }
}

impl GitVolt {
    /// Each frame: reads the changes as the Groups view is shown and as its repositories change. Nothing polls.
    pub(crate) fn sync_group_changes(&mut self, cx: &mut Context<Self>) {
        let tab = self.tabs.get(self.active);
        let on = tab.filter(|t| t.open_screen.as_ref().is_some_and(|s| s.view == OpenView::Groups)).map(|t| t.id);
        let now = on.map(|id| {
            (id, groups_of(&self.profile).into_iter().flat_map(|g| g.repos).map(|r| r.path).collect::<BTreeSet<_>>())
        });
        if self.group_changes.shown != now {
            self.group_changes.shown = now;
            self.read_group_changes(cx);
        }
    }

    /// The window got the focus back, or the view was just shown.
    pub(crate) fn read_group_changes(&mut self, cx: &mut Context<Self>) {
        let Some((_, paths)) = self.group_changes.shown.as_ref().filter(|(_, paths)| !paths.is_empty()) else { return };
        let paths = paths.iter().cloned().collect();
        self.group_changes.newest += 1;
        let (api, n) = (self.api.clone(), self.group_changes.newest);
        let read = self.rt.spawn(async move { api.dispatch(Request::WipCounts { paths }).await });
        // A test waits for the read here, as `open_as` does.
        #[cfg(test)]
        let read = std::future::ready(self.rt.block_on(read));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(answer)) = read.await else { return };
            let Ok(counts) = serde_json::from_value::<HashMap<String, WipCounts>>(answer) else { return };
            this.update(cx, |this, cx| {
                if this.group_changes.newest == n {
                    let by_kind = |c: WipCounts| [c.modified, c.added, c.deleted, c.renamed, c.conflicted];
                    this.group_changes.counts = counts.into_iter().map(|(path, c)| (path, by_kind(c))).collect();
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }
}
