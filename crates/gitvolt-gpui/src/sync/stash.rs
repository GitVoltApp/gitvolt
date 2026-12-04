//! Stash and Pop (`ui/src/stash/*`), a WIP file's or folder's Stash and Add to the latest stash, and a kept
//! stash's banner.

use crate::app::{GitVolt, Tab};
use crate::ui::arm::{self, ArmRequest, Origin};
use crate::ui::menu::MenuRow;
use crate::ui::toast::{self, Options};
use crate::write::{Write, WriteCtx, call};
use futures::FutureExt;
use futures::future::{BoxFuture, Shared};
use gitvolt_core::api::Request;
use gitvolt_core::error::GbError;
use gpui::prelude::*;
use gpui::*;
use serde_json::json;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// A stash's paths, read once for whoever awaits them.
type RestoredPaths = Shared<BoxFuture<'static, Option<Arc<HashSet<String>>>>>;

/// How long a restored file is waited for in the WIP's lists before the first file opens instead (`WIP_WAIT_MS`).
const RESTORED_WAIT: Duration = Duration::from_secs(3);

/// The part of a WIP file's changes its list's Stash takes: the list's own (`StashPart`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StashPart {
    Staged,
    Unstaged,
}

impl StashPart {
    pub(crate) fn of(staged: bool) -> Self {
        if staged { Self::Staged } else { Self::Unstaged }
    }

    fn key(self) -> &'static str {
        match self {
            Self::Staged => "staged",
            Self::Unstaged => "unstaged",
        }
    }

    /// What it leaves: the other list's changes.
    fn other(self) -> &'static str {
        match self {
            Self::Staged => "unstaged",
            Self::Unstaged => "staged",
        }
    }
}

/// What a WIP list's Stash row is on: a file, or a folder (and whether a file under it is conflicted).
pub(crate) enum StashOn<'a> {
    File(&'a str),
    Folder(&'a str, bool),
}

/// A stash's name in a menu row: its own message, a long one cut short (web: `shortStashName`).
pub(crate) fn short_stash_name(message: &str) -> String {
    let text = crate::sidebar::stash_label(message).0;
    if text.chars().count() > 32 {
        format!("{}…", text.chars().take(31).collect::<String>().trim_end())
    } else {
        text
    }
}

/// Why a WIP file's or folder's Stash can't run now: a queued commit, or a merge, rebase… in its worktree
/// (the write refuses then), as its neighbours say (web: `stashPathsBlocked`).
pub(crate) fn stash_paths_blocked(tab: &Tab, worktree: &str) -> Option<String> {
    if tab.wip.committing {
        return Some(crate::wip::COMMIT_QUEUED.to_string());
    }
    let op = match tab.graph.as_ref()?.in_progress.get(worktree)? {
        gitvolt_graph::InProgress::Merge { .. } => "merge",
        gitvolt_graph::InProgress::Rebase { .. } => "rebase",
        gitvolt_graph::InProgress::CherryPick { .. } => "cherry-pick",
        gitvolt_graph::InProgress::Revert { .. } => "revert",
        gitvolt_graph::InProgress::Other { .. } => "operation",
    };
    Some(format!("Finish or abort the {op} first"))
}

/// The newest stash in the tab's sidebar: its oid and message.
pub(crate) fn newest_stash(tab: &Tab) -> Option<(String, String)> {
    let s = tab.sidebar["stashes"].as_array()?.first()?;
    Some((s["id"].as_str()?.to_string(), s["message"].as_str().unwrap_or_default().to_string()))
}

impl GitVolt {
    /// A WIP file's or folder's Stash, then Add to the latest stash when there is one (web: the `file.stash` and
    /// `folder.stash` menus): the part of its changes in its list, the rest left as it is.
    pub(crate) fn stash_part_rows(
        &self,
        tab: &Tab,
        ctx: &WriteCtx,
        on: StashOn,
        part: StashPart,
        this: &WeakEntity<GitVolt>,
    ) -> Vec<MenuRow> {
        let (key, other) = (part.key(), part.other());
        let (path, conflicted) = match on {
            StashOn::File(p) => (p, None),
            StashOn::Folder(p, c) => (p, c.then(|| format!("Resolve the conflicted files in {p}/ first"))),
        };
        let blocked = conflicted.or_else(|| stash_paths_blocked(tab, &ctx.worktree));
        let folder = matches!(on, StashOn::Folder(..));
        let (id, label, tooltip) = if folder {
            let what =
                if part == StashPart::Staged { "staged changes" } else { "unstaged changes and untracked files" };
            (
                "folder.stash",
                format!("Stash {key} changes in {path}/"),
                format!(
                    "Stash the {what} in {path}/; their {other} changes and the other files stay as they are (you can undo this)"
                ),
            )
        } else {
            (
                "file.stash",
                format!("Stash {key} changes"),
                format!(
                    "Stash this file’s {key} changes; its {other} changes and the other files stay as they are (you can undo this)"
                ),
            )
        };
        let run = |into: Option<String>| {
            let (weak, c, paths) = (this.clone(), ctx.clone(), vec![path.to_string()]);
            move |_: &mut Window, cx: &mut App| {
                let (c, paths, into) = (c.clone(), paths.clone(), into.clone());
                weak.update(cx, |v, cx| v.stash_paths(c, paths, part, into, cx)).ok();
            }
        };
        let mut rows = vec![MenuRow::action(id, label, "archive", tooltip, run(None)).disabled_if(blocked.clone())];
        if let Some((oid, message)) = newest_stash(tab) {
            let name = crate::sidebar::stash_label(&message).0;
            let (id, what, tip) = if folder {
                let what =
                    if part == StashPart::Staged { "staged changes" } else { "unstaged changes and untracked files" };
                ("folder.stashAdd", format!("{key} changes in {path}/"), format!("Add the {what} in {path}/"))
            } else {
                ("file.stashAdd", format!("{key} changes"), format!("Add this file’s {key} changes"))
            };
            let tooltip = format!(
                "{tip} to the latest stash, \"{name}\", which keeps its name and its place (you can undo this)"
            );
            rows.push(
                MenuRow::action(
                    id,
                    format!("Add {what} to \"{}\"", short_stash_name(&message)),
                    "package-plus",
                    tooltip,
                    run(Some(oid)),
                )
                .disabled_if(blocked),
            );
        }
        rows
    }

    /// A WIP file's or folder's Stash: those paths only, the part of their changes in the list it was started
    /// from, named from them by the core; with `into`, Add to stash: the part joins that stash (the latest,
    /// as shown), which keeps its name and its place. The WIP draft is the rest's, so it's neither used nor cleared.
    pub(crate) fn stash_paths(
        &mut self,
        ctx: WriteCtx,
        paths: Vec<String>,
        part: StashPart,
        into: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let (repo, worktree) = (ctx.repo, ctx.worktree.clone());
        let w = Write::new(&ctx, move |_| {
            let mut params = json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "message": "", "paths": paths, "part": part.key() });
            if let Some(oid) = &into {
                params["into"] = json!(oid);
            }
            call("stashPush", params)
        })
        .on_success(|_, out, cx| {
            if out["status"] == "nothingToStash" {
                toast::show("No changes to stash", cx);
            }
        });
        self.write(w, cx);
    }

    /// Ctrl+Alt+Shift+S: the open WIP file's part, the list's it was opened from.
    pub(crate) fn stash_open_file(&mut self, cx: &mut Context<Self>) {
        let Some((file, staged)) = self.open_wip_file() else { return };
        let crate::details::Origin::Wip { worktree, .. } = &file.origin else { return };
        let Some(tab) = self.tabs.get(self.active) else { return };
        if stash_paths_blocked(tab, worktree).is_some() {
            return;
        }
        let ctx = WriteCtx { repo: tab.id, worktree: worktree.clone() };
        self.stash_paths(ctx, vec![file.path.to_string()], StashPart::of(staged == Some(true)), None, cx);
    }

    /// A full stash: the WIP draft is its message, cleared after a stash that happened.
    pub(crate) fn stash_push(&mut self, ctx: WriteCtx, cx: &mut Context<Self>) {
        let message = self.drafts.get(&ctx.worktree).map_or(String::new(), |d| d.message().trim().to_string());
        let (repo, worktree) = (ctx.repo, ctx.worktree.clone());
        let done_worktree = worktree.clone();
        let w = Write::new(&ctx, move |_| {
            call("stashPush", json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "message": message }))
        })
        .on_success(move |this, out, cx| match out["status"].as_str() {
            Some("nothingToStash") => toast::show("No changes to stash", cx),
            Some("stashed") => this.clear_draft(repo, &done_worktree, cx),
            _ => {}
        });
        self.write(w, cx);
    }

    /// Apply or Pop, by the stash's oid; then the WIP row, and the first file it brought back unless it conflicted.
    pub(crate) fn apply_stash(&mut self, ctx: WriteCtx, oid: String, pop: bool, cx: &mut Context<Self>) {
        let (repo, worktree) = (ctx.repo, ctx.worktree.clone());
        // Asked first: a Pop deletes the stash.
        let paths = self.restored_paths(repo, Some(oid.clone()));
        let w = Write::new(&ctx, move |asked| call("stashApply", json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "oid": oid, "pop": pop, "withoutIndex": asked.without_index }))).on_success(move |this, out, cx| {
            let conflicts = out["status"] == "conflicts";
            if conflicts {
                let n = out["files"].as_u64().unwrap_or(0);
                toast::show_with(format!("The stash conflicts in {n} {}; resolve them in Conflicted. The stash is kept.", if n == 1 { "file" } else { "files" }), Options { error: true, ..Default::default() }, cx);
            }
            this.reveal_wip(repo, cx);
            // Conflicted, the WIP's Conflicted list is where to go.
            if !conflicts {
                this.reveal_restored(repo, paths.clone(), cx);
            }
        });
        self.write(w, cx);
    }

    /// Delete: it arms in place first.
    pub(crate) fn drop_stash(
        &mut self,
        ctx: WriteCtx,
        oid: String,
        name: Option<String>,
        origin: Origin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let arm_label = name.map_or("Click again to delete the stash".to_string(), |n| {
            format!("Click again to delete the stash \"{n}\"")
        });
        let mut req = ArmRequest::danger(arm_label, "Delete the stash?", "Delete");
        req.body = "You can undo this.".into();
        let this = cx.weak_entity();
        arm::request(
            req,
            origin,
            move |a, _, cx| {
                if a.ok {
                    let (repo, worktree, oid, ctx) = (ctx.repo, ctx.worktree.clone(), oid.clone(), ctx.clone());
                    this.update(cx, |v, cx| {
                        v.write(
                            Write::new(&ctx, move |_| {
                                call(
                                    "stashDrop",
                                    json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "oid": oid }),
                                )
                            }),
                            cx,
                        )
                    })
                    .ok();
                }
            },
            window,
            cx,
        );
    }

    /// What came back: the WIP row, once the graph that has it arrives.
    pub(crate) fn reveal_wip(&mut self, repo: u32, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo) {
            tab.reveal_wip = true;
        }
        self.reload(repo, cx);
    }

    /// The paths a stash holds (its commit against its first parent), asked for before it's applied (`stashPaths`);
    /// `None` when they can't be read.
    fn restored_paths(&self, repo: u32, oid: Option<String>) -> RestoredPaths {
        let api = self.api.clone();
        let read = self.rt.spawn(async move {
            let spec = gitvolt_core::diff::DiffSpec::Commit { id: oid?, parent: 0 };
            let list = api.dispatch(Request::FileList { repo: crate::app::core_repo(repo), spec }).await.ok()?;
            let paths = list["files"].as_array()?.iter().filter_map(|f| f["path"].as_str().map(str::to_string));
            Some(Arc::new(paths.collect::<HashSet<_>>()))
        });
        async move { read.await.ok().flatten() }.boxed().shared()
    }

    /// After an Apply or Pop (`revealRestored`): once the stash's paths are read, the first file it brought back opens
    /// from the WIP's lists, as they come in (`open_restored`).
    fn reveal_restored(&mut self, repo: u32, paths: RestoredPaths, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let paths = paths.await;
            this.update(cx, |this, cx| {
                if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == repo) {
                    tab.open_restored = Some((paths, Instant::now() + RESTORED_WAIT));
                    this.open_restored(repo, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// The first file a stash brought back, in the WIP lists' order (the first WIP file when its paths are unknown, or
    /// none of them shows after `RESTORED_WAIT`), opened with the keyboard in the file list. Not over a file already
    /// open, nor once another row's selected; a worktree that was dirty shows its old lists until the new ones come.
    pub(crate) fn open_restored(&mut self, repo: u32, cx: &mut Context<Self>) {
        let active = self.tabs.get(self.active).is_some_and(|t| t.id == repo);
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo) else { return };
        let Some((paths, until)) = tab.open_restored.clone() else { return };
        // What opens a file acts on the tab in front.
        if !active {
            tab.open_restored = None;
            return;
        }
        if !tab.is_wip_selected() || tab.wip_worktree() != Some(tab.worktree.as_str()) {
            // Not there yet, or the user went elsewhere.
            if !tab.reveal_wip {
                tab.open_restored = None;
            }
            return;
        }
        if tab.diff.is_some() {
            tab.open_restored = None;
            return;
        }
        let Some(files) = tab.files.as_ref().filter(|f| f.wip.is_some()) else { return };
        let order = files.wip_order();
        let first_restored =
            paths.as_ref().and_then(|p| order.iter().copied().find(|&i| p.contains(files.changes[i].path.as_ref())));
        let at = match first_restored {
            Some(at) => at,
            None if paths.is_some() && Instant::now() < until => return,
            None => match order.first() {
                Some(&at) => at,
                None => return,
            },
        };
        tab.open_restored = None;
        self.open_file(at, cx);
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.keys = crate::app::KeyArea::Files;
        }
    }

    /// The draft's gone: both its boxes empty.
    fn clear_draft(&mut self, repo: u32, worktree: &str, cx: &mut Context<Self>) {
        self.drafts.remove(worktree);
        self.drafts_dirty += 1;
        self.flush_drafts();
        if let Some(row) = self.tabs.iter().find(|t| t.id == repo).and_then(|t| t.row_drafts.get(worktree).cloned()) {
            row.update(cx, |i, cx| i.set_text("", cx));
        }
        self.show_draft(repo, cx);
    }

    /// A kept stash's Apply or Restore, from a banner: the same reveal as Apply's.
    pub(crate) fn apply_kept_stash(&mut self, ctx: WriteCtx, entry: u64, oid: Option<String>, cx: &mut Context<Self>) {
        let (repo, worktree) = (ctx.repo, ctx.worktree.clone());
        let paths = self.restored_paths(repo, oid);
        let w = Write::new(&ctx, move |asked| call("applyKeptStash", json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "entry": entry, "withoutIndex": asked.without_index, "confirmAutostash": asked.autostash }))).on_success(move |this, _, cx| {
            this.reveal_wip(repo, cx);
            this.reveal_restored(repo, paths.clone(), cx);
        });
        self.write(w, cx);
    }

    /// Dismisses a banner, the stash kept or dropped.
    pub(crate) fn dismiss_banner(&mut self, ctx: WriteCtx, entry: u64, drop_stash: bool, cx: &mut Context<Self>) {
        let body = call(
            "dismissBanner",
            json!({ "repo": crate::app::core_repo(ctx.repo), "worktree": ctx.worktree, "entry": entry, "dropStash": drop_stash }),
        );
        if cfg!(test) {
            self.sent.borrow_mut().push(body);
            return;
        }
        let api = self.api.clone();
        let done = self.rt.spawn(async move { api.dispatch(crate::write::request_of(body)?).await });
        cx.spawn(async move |this, cx| {
            let answer = done.await.unwrap_or_else(|e| Err(GbError::other(e.to_string())));
            this.update(cx, |this, cx| {
                match answer {
                    Ok(state) => {
                        if let Ok(state) = serde_json::from_value(state) {
                            this.ops.journals.insert((crate::app::core_repo(ctx.repo), ctx.worktree.clone()), state);
                        }
                    }
                    Err(e) => this.toast_error(&e, Some(ctx.repo), None, None, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}
