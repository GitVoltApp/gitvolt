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
use std::time::{Duration, Instant};

/// Read less than this long ago, a repository's changes are shown as they were.
const FRESH: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(crate) struct GroupChanges {
    /// The Open tab showing its Groups view, and the repositories in them.
    shown: Option<(u32, BTreeSet<String>)>,
    /// By the repository's path; one git can't read isn't there.
    counts: HashMap<String, StatusCounts>,
    pub(super) read_at: HashMap<String, Instant>,
    /// Those being read: dropped, a read stops, whether git runs or it waits its turn in the core.
    pub(super) reading: HashMap<String, Reading>,
}

pub(super) struct Reading {
    pub(super) git: tokio::task::AbortHandle,
    pub(super) _shown: Task<()>,
}

impl Drop for Reading {
    fn drop(&mut self) {
        self.git.abort();
    }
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
    /// Each frame: reads the changes as the Groups view is shown and as its repositories change, and stops as it's left.
    /// Nothing polls. A group's name being typed there goes too.
    pub(crate) fn sync_group_changes(&mut self, window: &Window, cx: &mut Context<Self>) {
        let tab = self.tabs.get(self.active).filter(|t| !t.opening && t.reconnect.is_none());
        let on = tab.filter(|t| t.open_screen.as_ref().is_some_and(|s| s.view == OpenView::Groups)).map(|t| t.id);
        self.drop_hidden_naming(on, window, cx);
        let now = on.map(|id| {
            (id, groups_of(&self.profile).into_iter().flat_map(|g| g.repos).map(|r| r.path).collect::<BTreeSet<_>>())
        });
        let changes = &mut self.group_changes;
        if changes.shown != now {
            changes.reading.retain(|path, _| now.as_ref().is_some_and(|(_, paths)| paths.contains(path)));
            changes.shown = now;
            self.read_group_changes(cx);
        }
    }

    /// The window got the focus back, or the view was just shown: each repository not being read, or read a moment ago.
    pub(crate) fn read_group_changes(&mut self, cx: &mut Context<Self>) {
        let GroupChanges { shown, read_at, reading, .. } = &self.group_changes;
        let due = |p: &&String| !reading.contains_key(*p) && read_at.get(*p).is_none_or(|at| at.elapsed() >= FRESH);
        let paths = shown.iter().flat_map(|(_, paths)| paths).filter(due).cloned().collect::<Vec<_>>();
        for path in paths {
            let (api, of) = (self.api.clone(), path.clone());
            let read = self.rt.spawn(async move { api.dispatch(Request::WipCounts { path: of }).await });
            let git = read.abort_handle();
            // A test waits for the read here, as `open_as` does.
            #[cfg(test)]
            let read = std::future::ready(self.rt.block_on(read));
            let of = path.clone();
            let shown = cx.spawn(async move |this, cx| {
                let counts = read.await.ok().and_then(Result::ok).and_then(|v| serde_json::from_value(v).ok());
                this.update(cx, |this, cx| this.group_changes_read(&of, counts, cx)).ok();
            });
            self.group_changes.reading.insert(path, Reading { git, _shown: shown });
        }
    }

    fn group_changes_read(&mut self, path: &str, counts: Option<WipCounts>, cx: &mut Context<Self>) {
        let changes = &mut self.group_changes;
        changes.reading.remove(path);
        changes.read_at.insert(path.to_string(), Instant::now());
        match counts {
            Some(c) => {
                let by_kind = [c.modified, c.added, c.deleted, c.renamed, c.conflicted];
                changes.counts.insert(path.to_string(), by_kind)
            }
            None => changes.counts.remove(path),
        };
        cx.notify();
    }
}
