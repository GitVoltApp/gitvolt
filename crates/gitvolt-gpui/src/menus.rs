//! What each right-click shows (`ui/src/menu/builders.ts`, `menuEnv.ts`, each feature's `menus.ts`):
//! labels, groups and order as in the web UI. Rows whose action isn't ported yet (interactive rebase,
//! worktrees, LFS, file colours, presets) stay in their place, disabled (`MenuRow::pending`). No forge
//! rows: there's no forge layer here yet.

use crate::app::{GitVolt, Tab};
use crate::commands::display_chord;
use crate::details::{FileChange, Origin};
use crate::model::{Chip, RowView, SHORT_SHA};
use crate::open_in::folder::{FolderTarget, open_in_editor_row};
use crate::open_in::{
    Opener, RUNS_AS_PROGRAM, menu_rows, opener_icon, opener_label, opener_tip, opens_stored, row_disabled,
};
use crate::ui::menu::{MenuRow, Variant, grouped};
use crate::ui::modal::PanelAt;
use gitvolt_graph::{NodeKind, TagRemoteState};
use gpui::prelude::*;
use gpui::*;
use std::rc::Rc;

/// The menu key, or Shift+F10, with no Ctrl, Alt or Super: a right-click from the keyboard.
pub(crate) fn is_menu_key(k: &Keystroke) -> bool {
    let m = &k.modifiers;
    !m.control && !m.alt && !m.platform && (k.key == "menu" || (k.key == "f10" && m.shift))
}

/// A commit row's key while its menu is open (`menu::is_target`): by its commit, so the outline follows it to another
/// row when the graph reloads, and a reveal panel's row and the graph's for the same commit share it (web: `contextRow`).
pub(crate) fn row_target(id: &str) -> String {
    format!("row:{id}")
}

/// The menu key's menu for a list's active row (`row`, its bounds on screen): at the row's left (`indent` in) and
/// under it, as the web's lists hand `openContextMenu` the row's rect. `target` is the row's key: it's outlined
/// while the menu's open, as a right-click's is.
pub(crate) fn open_for_row(
    target: impl Into<SharedString>,
    rows: Vec<MenuRow>,
    row: Bounds<Pixels>,
    indent: Pixels,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    crate::ui::tooltip::hide(cx);
    crate::ui::menu::open_context_for(target, rows, point(row.left() + indent, row.bottom()), window, cx)
}

/// Which WIP list a file's row is in; a commit's list has none.
fn file_section(file: &FileChange) -> Option<crate::wip::Which> {
    match &file.origin {
        Origin::Wip { staged: true, .. } => Some(crate::wip::Which::Staged),
        Origin::Wip { .. } if file.conflict.is_some() => Some(crate::wip::Which::Conflicted),
        Origin::Wip { .. } => Some(crate::wip::Which::Unstaged),
        Origin::Commit { .. } => None,
    }
}

/// The commit a file's version is in, and the commit whose branch its forge link goes by. A deleted file's
/// version is in the parent; a working tree's isn't committed, and its branch is its HEAD's (web: `commitsOf`).
fn file_commits(file: &FileChange, tab: Option<&crate::app::Tab>) -> (Option<String>, Option<String>) {
    let g = tab.and_then(|t| t.graph.as_ref());
    match &file.origin {
        Origin::Commit { id } => (
            if file.status == 'D' { tab.and_then(|t| t.old_commit_of(id)) } else { Some(id.clone()) },
            Some(id.clone()),
        ),
        Origin::Wip { worktree, .. } => {
            let row = g.and_then(|g| g.rows.iter().find(|r| r.worktree.as_deref() == Some(worktree.as_str())));
            (None, row.and_then(|r| r.parents.first().cloned()))
        }
    }
}

/// The commit a file row restores from, and whether the file isn't in it; `None`: no Restore (web: `restoreSource`).
/// A compare's file (no commit of its own) restores from the compare's `to`, or against the working tree from its
/// `from`, a rename not at all.
fn restore_source(file: &FileChange, tab: &crate::app::Tab) -> Option<(String, bool)> {
    let Origin::Commit { id } = &file.origin else { return None };
    if !id.is_empty() {
        return Some((id.clone(), file.new["kind"] == "absent"));
    }
    let c = tab.compare.as_ref()?;
    match &c.to {
        crate::selection::CompareTo::Commit(to) => Some((to.clone(), file.new["kind"] == "absent")),
        crate::selection::CompareTo::Worktree(_) => {
            (file.status != 'R').then(|| (c.from.clone(), file.old["kind"] == "absent"))
        }
    }
}

fn short(sha: &str) -> String {
    sha.chars().take(SHORT_SHA).collect()
}

/// What View's File shows, said for the list it's in (`builders.ts`'s `viewTooltip`). A deleted file shows its last
/// version: the commit's parent's (a commit), the compare's "from" side (a compare, or one with the working tree).
fn view_file_tip(file: &FileChange, compare: Option<&crate::selection::Compare>) -> String {
    use crate::selection::CompareTo;
    let deleted = file.new["kind"] == "absent";
    // A compare's list has no commit of its own (`Origin::Commit` with none).
    let compare = match &file.origin {
        Origin::Commit { id } if id.is_empty() => compare,
        _ => None,
    };
    if !deleted {
        let at_commit = match &file.origin {
            Origin::Commit { id } => !id.is_empty() || compare.is_some_and(|c| matches!(c.to, CompareTo::Commit(_))),
            Origin::Wip { .. } => false,
        };
        return if at_commit {
            "Show the whole file as it was in this commit"
        } else {
            "Show the whole file, this version"
        }
        .to_string();
    }
    let from = |or: &str| compare.map(|c| short(&c.from)).filter(|s| !s.is_empty()).unwrap_or_else(|| or.to_string());
    match (&file.origin, compare.map(|c| &c.to)) {
        (Origin::Commit { id }, _) if !id.is_empty() => {
            "Show the whole file as it was before this commit deleted it".to_string()
        }
        (_, Some(CompareTo::Worktree(_))) => format!(
            "Show the whole file as it was at {}, before it was deleted from the working tree",
            from("the compared commit")
        ),
        (_, Some(CompareTo::Commit(_))) => {
            format!("Show the whole file as it was at {}, before it was deleted", from("the older commit"))
        }
        _ => "Show the whole file as it was before it was deleted".to_string(),
    }
}

fn short7(sha: &str) -> String {
    sha.chars().take(7).collect()
}

fn variant(
    id: &str,
    label: &str,
    tooltip: impl Into<SharedString>,
    run: impl Fn(&mut Window, &mut App) + 'static,
) -> Variant {
    Variant {
        id: id.to_string().into(),
        label: Some(label.to_string().into()),
        icon: None,
        tooltip: tooltip.into(),
        run: Rc::new(run),
        disabled: None,
    }
}

fn copier(this: &WeakEntity<GitVolt>, text: String) -> impl Fn(&mut Window, &mut App) + 'static {
    let this = this.clone();
    move |_, cx| {
        let text = text.clone();
        this.update(cx, |v, cx| v.copy_text(text, cx)).ok();
    }
}

/// A file list's Create file…: the inline input on top of that list. `prefill`: a folder's path.
/// Disabled, with its reason, in a tab without a working tree.
pub(crate) fn create_file_row(
    tab: Option<&crate::app::Tab>,
    section: Option<crate::wip::Which>,
    prefill: Option<String>,
    this: &WeakEntity<GitVolt>,
) -> MenuRow {
    let weak = this.clone();
    MenuRow::action(
        "files.createFile",
        "Create file…",
        "file-plus",
        "Create a new, empty file in the working tree (you can undo this)",
        move |_, cx| {
            let prefill = prefill.clone();
            weak.update(cx, |v, cx| v.open_create_file_inline(section, prefill, cx)).ok();
        },
    )
    .disabled_if(crate::manage::create_file_blocked(tab))
}

pub(crate) fn copy_sha_row(id: &str, sha: &str, this: &WeakEntity<GitVolt>) -> MenuRow {
    MenuRow::action(id.to_string(), "Copy SHA", "hash", "Copy the full commit id", copier(this, sha.to_string()))
        .variants(
            vec![
                variant("short", "Short", format!("Copy the short id ({})", short(sha)), copier(this, short(sha))),
                variant("full", "Full", "Copy the full id", copier(this, sha.to_string())),
            ],
            None,
        )
}

fn show_in_graph(sha: Option<&str>, loaded: bool, this: &WeakEntity<GitVolt>) -> Vec<MenuRow> {
    let Some(sha) = sha else { return Vec::new() };
    let (sha, weak) = (sha.to_string(), this.clone());
    vec![
        MenuRow::action(
            "sidebar.showInGraph",
            "Show in graph",
            "git-graph",
            "Select this commit in the graph",
            move |_, cx| {
                let sha = sha.clone();
                weak.update(cx, |v, cx| v.go_to_sha(&sha, cx)).ok();
            },
        )
        .disabled_if((!loaded).then_some("Not in the loaded history")),
    ]
}

/// The branch a commit's menu is about: the clicked chip, else its primary one.
fn primary_chip(row: &RowView) -> Option<&Chip> {
    row.chips.iter().find(|c| c.head).or_else(|| row.chips.iter().find(|c| !c.tag))
}

impl GitVolt {
    /// A commit's menu (a graph row, a branch chip, a sidebar branch).
    pub(crate) fn commit_rows(&self, row_ix: usize, chip: Option<&Chip>, this: &WeakEntity<GitVolt>) -> Vec<MenuRow> {
        let row = self.tabs.get(self.active).and_then(|t| t.graph.as_ref()).and_then(|g| g.rows.get(row_ix));
        row.map_or_else(Vec::new, |row| self.commit_rows_of(row, chip, this))
    }

    /// A commit's menu from its row, the graph's or a reveal panel's (a commit the graph hides).
    pub(crate) fn commit_rows_of(
        &self,
        row: &RowView,
        chip: Option<&Chip>,
        this: &WeakEntity<GitVolt>,
    ) -> Vec<MenuRow> {
        self.commit_rows_in(row, chip, None, this)
    }

    /// `commit_rows_of`; `panel`: the sidebar panel of the branch's row, when the menu is that row's.
    pub(crate) fn commit_rows_in(
        &self,
        row: &RowView,
        chip: Option<&Chip>,
        panel: Option<crate::sidebar::SectionKind>,
        this: &WeakEntity<GitVolt>,
    ) -> Vec<MenuRow> {
        let Some(tab) = self.tabs.get(self.active) else { return Vec::new() };
        let Some(graph) = tab.graph.as_ref() else { return Vec::new() };
        if row.kind == NodeKind::Wip {
            return self.wip_rows(this, row);
        }
        let sha = row.id.to_string();
        let head_sha = graph.head_row.and_then(|i| graph.rows.get(i)).map(|r| r.id.to_string());
        let is_head_commit = head_sha.as_deref() == Some(sha.as_str());
        let stash = row.kind == NodeKind::Stash;
        let branch = chip.or_else(|| primary_chip(row)).filter(|c| !c.tag && !stash);
        let local = branch.filter(|c| c.local);
        let (s6, s7) = (short(&sha), short7(&sha));
        let summary = row.summary.to_string();
        let target = branch.map_or(s6.clone(), |b| b.name.to_string());

        let ctx = tab.write_target();
        let local_b = local.and_then(|c| tab.local_branch(&c.name));
        let head_for = tab.head_branch();
        let head = head_for.clone().unwrap_or_else(|| "HEAD".to_string());
        let head_sha_now = tab.head_sha();
        let is_head_commit = head_sha_now.as_deref() == Some(sha.as_str()) || is_head_commit;
        let busy = tab.busy_reason();

        let mut sync = Vec::new();
        if let Some(b) = &local_b {
            sync.extend(crate::sync::sync_rows(self, b, this));
            sync.extend(self.push_stack_row(&b.name, this));
            sync.extend(self.stack_create_rows(&b.name, this));
            let (weak, c, name) = (this.clone(), ctx.clone(), b.name.clone());
            sync.push(MenuRow::action(
                "branch.setUpstream",
                "Set upstream",
                "arrow-up-right",
                format!("Choose the remote branch {name} tracks"),
                move |_, cx| {
                    let (c, name) = (c.clone(), name.clone());
                    weak.update(cx, |v, cx| v.pick_upstream(c, name, cx)).ok();
                },
            ));
        }
        if !stash && !is_head_commit {
            let reset = |mode: &'static str| -> crate::ui::Action {
                let (weak, to) = (this.clone(), sha.clone());
                Rc::new(move |_: &mut Window, cx: &mut App| {
                    let to = to.clone();
                    let origin = crate::ui::arm::Origin::None;
                    weak.update(cx, |v, cx| v.reset_to(to, mode, origin, cx)).ok();
                })
            };
            let v = |id: &str, label: &str, tip: &str, run: crate::ui::Action| Variant {
                id: id.to_string().into(),
                label: Some(label.to_string().into()),
                icon: None,
                tooltip: tip.to_string().into(),
                run,
                disabled: busy.clone().map(Into::into),
            };
            let mixed = reset("mixed");
            sync.push(
                MenuRow::action(
                    "commit.reset",
                    format!("Reset {head} to this commit"),
                    "rotate-ccw",
                    format!("Move {head} to {s7}, keeping the working copy but resetting the index"),
                    move |w, cx| mixed(w, cx),
                )
                .variants(
                    vec![
                        v("soft", "Soft", "keep all changes", reset("soft")),
                        v("mixed", "Mixed", "keep working copy but reset index", reset("mixed")),
                        v("hard", "Hard", "discard all changes", reset("hard")),
                    ],
                    Some("mixed"),
                )
                .disabled_if(busy.clone()),
            );
        }

        let mut integrate = Vec::new();
        if let Some(b) = branch {
            let why = busy.clone().or_else(|| head_for.is_none().then(|| "Check out a branch first".to_string()));
            let env =
                crate::refs::IntegrateEnv { head_branch: head_for.clone(), head_sha: head_sha_now.clone(), busy: why };
            let checked_out = local_b.as_ref().is_some_and(|l| l.checked_out.is_some());
            integrate = crate::refs::integrate_rows(&sha, b, checked_out, graph, &env, this, &ctx);
            integrate.extend(self.rebase_onto_rows(&sha, b, None, this));
            if b.local {
                integrate.extend(self.rebase_stack_row(&b.name, this));
                integrate.extend(self.stack_after_merge_rows(&b.name, this));
                integrate.extend(self.gitflow_finish_row(&b.name, this));
            }
        }

        let mut branch_rows = Vec::new();
        let mut commit_rows = Vec::new();
        if !stash {
            let mut checkout = Vec::new();
            let mut worktree = Vec::new();
            for c in row.chips.iter().filter(|c| !c.tag) {
                if c.local && !c.head {
                    let (weak, name, id) = (this.clone(), c.name.to_string(), sha.clone());
                    let (wctx, h) = (ctx.clone(), head_sha_now.clone());
                    // Checked out in another worktree, the core's refusal offers to go there (unlike the chip's
                    // double-click, which goes).
                    checkout.push(
                        MenuRow::action(
                            format!("checkout:{}", c.name),
                            c.name.clone(),
                            "git-branch",
                            format!("Check out {}", c.name),
                            move |_, cx| {
                                let full = format!("refs/heads/{name}");
                                let target = serde_json::json!({ "kind": "branch", "name": name });
                                let expect = serde_json::json!({ "head": h, "refs": { full: id } });
                                let origin = crate::ui::arm::Origin::None;
                                weak.update(cx, |v, cx| {
                                    v.checkout(wctx.clone(), target, expect, None, origin, None, cx)
                                })
                                .ok();
                            },
                        )
                        .disabled_if(busy.clone()),
                    );
                    let (weak, name) = (this.clone(), c.name.to_string());
                    // A branch checked out in a worktree can't get another one: not listed.
                    worktree.extend(c.worktree.is_none().then(|| {
                        MenuRow::action(
                            format!("wt:{}", c.name),
                            c.name.clone(),
                            "folder-plus",
                            format!("A worktree on {}", c.name),
                            move |window, cx| {
                                let name = name.clone();
                                weak.update(cx, |v, cx| {
                                    v.open_create_worktree(
                                        serde_json::json!({ "kind": "existing", "name": name }),
                                        PanelAt::menu(cx),
                                        window,
                                        cx,
                                    )
                                })
                                .ok();
                            },
                        )
                    }));
                } else if !c.local && !c.remotes.is_empty() {
                    let r =
                        c.remotes.iter().find(|x| x.0 == "origin").or(c.remotes.first()).cloned().unwrap_or_default();
                    let branch_name = r.1.trim_start_matches(&format!("refs/remotes/{}/", r.0)).to_string();
                    let (weak, chip, id) = (this.clone(), c.clone(), sha.clone());
                    checkout.push(
                        MenuRow::action(
                            format!("checkout:{}", r.1),
                            format!("{}/{branch_name}", r.0),
                            "git-branch",
                            format!("Check out {branch_name}, tracking {}/{branch_name}", r.0),
                            move |_, cx| {
                                let (chip, id) = (chip.clone(), id.clone());
                                weak.update(cx, |v, cx| v.checkout_chip(&id, &chip, cx)).ok();
                            },
                        )
                        .disabled_if(busy.clone()),
                    );
                    let (weak, remote) = (this.clone(), r.0.clone());
                    worktree.push(MenuRow::action(
                        format!("wt:{}", r.1),
                        format!("{remote}/{branch_name}"),
                        "folder-plus",
                        format!("A worktree on a new {branch_name} tracking {remote}/{branch_name}"),
                        move |window, cx| {
                            let b = serde_json::json!({ "kind": "remote", "remote": remote, "branch": branch_name, "name": branch_name });
                            weak.update(cx, |v, cx| v.open_create_worktree(b, PanelAt::menu(cx), window, cx)).ok();
                        },
                    ));
                }
            }
            if !checkout.is_empty() {
                checkout.push(MenuRow::Separator);
            }
            if !worktree.is_empty() {
                worktree.push(MenuRow::Separator);
            }
            let (weak, id, c, h) = (this.clone(), sha.clone(), ctx.clone(), head_sha_now.clone());
            checkout.push(
                MenuRow::action(
                    "checkout:detached",
                    format!("Detached HEAD at {s7}"),
                    "git-commit-vertical",
                    "Check out this commit without a branch",
                    move |_, cx| {
                        let (id, c, h) = (id.clone(), c.clone(), h.clone());
                        weak.update(cx, |v, cx| {
                            v.checkout(
                                c,
                                serde_json::json!({ "kind": "detached", "oid": id }),
                                serde_json::json!({ "head": h, "refs": {} }),
                                None,
                                crate::ui::arm::Origin::None,
                                None,
                                cx,
                            )
                        })
                        .ok();
                    },
                )
                .disabled_if(busy.clone()),
            );
            let (weak, at) = (this.clone(), sha.clone());
            worktree.push(MenuRow::action(
                "wt:new",
                "New branch here…",
                "folder-plus",
                format!("A worktree on a new branch at {s7}"),
                move |window, cx| {
                    let at = at.clone();
                    weak.update(cx, |v, cx| {
                        let branch = serde_json::json!({ "kind": "new", "name": "", "at": at });
                        v.open_create_worktree(branch, PanelAt::menu(cx), window, cx)
                    })
                    .ok();
                },
            ));
            branch_rows.push(MenuRow::submenu(
                "branch.checkout",
                "Checkout",
                "git-branch",
                "Check out a branch at this commit, or the commit itself",
                checkout,
            ));
            branch_rows.push(MenuRow::submenu(
                "branch.createWorktree",
                "Create worktree from",
                "folder-plus",
                "Check out a branch in a new directory",
                worktree,
            ));
            let (weak, id, start) = (
                this.clone(),
                sha.clone(),
                branch
                    .map(|b| {
                        if b.local {
                            format!("refs/heads/{}", b.name)
                        } else {
                            b.remotes.first().map_or(String::new(), |r| r.1.clone())
                        }
                    })
                    .filter(|s| !s.is_empty()),
            );
            branch_rows.push(MenuRow::action(
                "branch.createHere",
                "Create branch here",
                "git-branch-plus",
                format!("Create a branch at {}", branch.map_or(s7.clone(), |b| b.name.to_string())),
                move |window, cx| {
                    let (id, start) = (id.clone(), start.clone());
                    weak.update(cx, |v, cx| v.create_branch_at(id, start, window, cx)).ok();
                },
            ));

            let one = crate::selection::CommitRef {
                oid: sha.clone(),
                summary: summary.clone(),
                merge: row.parents.len() > 1,
            };
            commit_rows.extend(self.pick_rows(&[one], this));
            let tag = |annotated: bool| -> crate::ui::Action {
                let (weak, id) = (this.clone(), sha.clone());
                Rc::new(move |window: &mut Window, cx: &mut App| {
                    let id = id.clone();
                    weak.update(cx, |v, cx| v.create_tag_at(id, annotated, window, cx)).ok();
                })
            };
            let plain = tag(false);
            commit_rows.push(
                MenuRow::action(
                    "tag.createHere",
                    "Create tag here",
                    "tag",
                    format!("Create a lightweight tag at {s6}"),
                    move |w, cx| plain(w, cx),
                )
                .variants(
                    vec![
                        Variant {
                            id: "lightweight".into(),
                            label: Some("Lightweight".into()),
                            icon: None,
                            tooltip: format!("A tag that only names {s6}").into(),
                            run: tag(false),
                            disabled: None,
                        },
                        Variant {
                            id: "annotated".into(),
                            label: Some("Annotated".into()),
                            icon: None,
                            tooltip: "A tag with its own message, author and date".into(),
                            run: tag(true),
                            disabled: None,
                        },
                    ],
                    None,
                ),
            );
            commit_rows.extend(self.rebase_commit_rows(&sha, &row.parents, this));
        }
        let _ = &target;

        let mut stash_rows = Vec::new();
        if stash {
            stash_rows = self.stash_action_rows(&sha, Some(&summary), this);
        }

        let mut manage = Vec::new();
        if let Some(b) = branch {
            if let Some(l) = &local_b {
                let (weak, name, oid) = (this.clone(), l.name.clone(), l.target.clone());
                manage.push(MenuRow::action(
                    "branch.rename",
                    format!("Rename {}", l.name),
                    "pencil-line",
                    format!("Rename the local branch {}", l.name),
                    move |window, cx| {
                        let (name, oid) = (name.clone(), oid.clone());
                        weak.update(cx, |v, cx| v.rename_branch(name, oid, panel, window, cx)).ok();
                    },
                ));
            }
            manage.extend(crate::refs::delete_row(tab, b, this));
            manage.extend(local_b.as_ref().and_then(|l| self.remove_with_worktree_row(l, this)));
        }

        let mut copy = Vec::new();
        if let Some(b) = branch {
            let name = b.name.to_string();
            let mut variants = Vec::new();
            if b.local {
                variants.push(variant(
                    "local",
                    "Local",
                    format!("Copy the local branch name ({name})"),
                    copier(this, name.clone()),
                ));
            }
            // Its remote-tracking ref: origin's first (`remoteBranch`).
            if let Some((remote, full)) = b.remotes.iter().find(|(r, _)| r == "origin").or(b.remotes.first()) {
                let label = format!("{remote}/{}", full.trim_start_matches(&format!("refs/remotes/{remote}/")));
                variants.push(variant("remote", "Remote", format!("Copy \"{label}\""), copier(this, label.clone())));
            }
            copy.push(
                MenuRow::action(
                    "commit.copyBranch",
                    "Copy branch name",
                    "git-branch",
                    format!("Copy \"{name}\""),
                    copier(this, name.clone()),
                )
                .variants(variants, None),
            );
        }
        copy.push(copy_sha_row("commit.copySha", &sha, this));
        {
            let (weak, id) = (this.clone(), sha.clone());
            copy.push(MenuRow::action(
                "commit.copyMessage",
                "Copy message",
                "message-square",
                "Copy the full commit message",
                move |_, cx| {
                    let id = id.clone();
                    weak.update(cx, |v, cx| v.copy_message(id, cx)).ok();
                },
            ));
        }

        copy.extend(self.commit_forge_row(&sha, branch, this));
        let forge = {
            let chips: Vec<Chip> = branch.map_or_else(|| row.chips.clone(), |b| vec![b.clone()]);
            let mut rows = if stash { Vec::new() } else { self.commit_mr_rows(&chips, this) };
            rows.extend(self.commit_ref_rows(&row.mr_refs, this));
            rows.extend(self.pipeline_row(&sha, this));
            if !stash {
                rows.extend(self.create_mr_rows(branch, this));
            }
            rows
        };

        let mut view = Vec::new();
        let (weak, from) = (this.clone(), sha.clone());
        if let (Some(b), Some(h)) = (branch, head_sha.filter(|h| *h != sha)) {
            view.push(MenuRow::action(
                "commit.compareHead",
                "Compare with HEAD",
                "git-compare",
                format!(
                    "Compare {} with HEAD ({})",
                    b.name,
                    Some(graph.head_branch.as_ref()).filter(|h| *h != "detached").unwrap_or("HEAD")
                ),
                move |_, cx| {
                    let (from, to) = (from.clone(), h.clone());
                    weak.update(cx, |v, cx| v.compare_commits(from, to, cx)).ok();
                },
            ));
        } else {
            view.push(MenuRow::action(
                "commit.compareWorktree",
                "Compare with working tree",
                "git-compare",
                "Compare this commit with the files on disk",
                move |_, cx| {
                    let from = from.clone();
                    weak.update(cx, |v, cx| v.compare_with_worktree(from, cx)).ok();
                },
            ));
        }
        view.extend(self.preset_branch_rows(&sha, branch, this));
        grouped(vec![sync, integrate, branch_rows, commit_rows, stash_rows, forge, manage, copy, view])
    }

    fn wip_rows(&self, this: &WeakEntity<GitVolt>, row: &RowView) -> Vec<MenuRow> {
        let Some(tab) = self.tabs.get(self.active) else { return Vec::new() };
        let worktree = row.worktree.clone().unwrap_or_else(|| tab.worktree.clone());
        let name = row.wip.as_ref().and_then(|w| w.name.clone()).map_or("this worktree".to_string(), |n| n.to_string());
        let (weak, ctx) = (this.clone(), crate::write::WriteCtx { repo: tab.id, worktree });
        let stash = MenuRow::action(
            "wip.stash",
            "Stash changes",
            "archive",
            format!("Stash every change in {name}, named from its WIP message"),
            move |_, cx| {
                let ctx = ctx.clone();
                weak.update(cx, |v, cx| v.stash_push(ctx, cx)).ok();
            },
        );
        let mut rows = vec![stash, self.discard_all_row(this)];
        let path = row.worktree.clone().unwrap_or_else(|| tab.worktree.clone());
        let mut worktree = Vec::new();
        if path != tab.worktree {
            let (weak, p, shown) = (this.clone(), path.clone(), self.worktree_shown(&path));
            worktree.push(MenuRow::action(
                "wip.switch",
                "Switch to this worktree",
                "arrow-right-left",
                format!("Make {shown} this tab's worktree (its WIP, commit box and Undo)"),
                move |_, cx| {
                    let p = p.clone();
                    weak.update(cx, |v, cx| v.switch_worktree(p, cx)).ok();
                },
            ));
        }
        worktree.extend(self.open_tab_row("wip.openTab", &path, this));
        worktree.extend(self.remove_worktree_rows("wip.remove", &path, None, this));
        if !worktree.is_empty() {
            rows.push(MenuRow::Separator);
            rows.extend(worktree);
        }
        rows
    }

    /// A stash's Apply, Pop and Delete.
    fn stash_action_rows(&self, sha: &str, message: Option<&str>, this: &WeakEntity<GitVolt>) -> Vec<MenuRow> {
        let Some(tab) = self.tabs.get(self.active) else { return Vec::new() };
        let ctx = tab.write_target();
        let apply = |pop: bool| {
            let (weak, c, oid) = (this.clone(), ctx.clone(), sha.to_string());
            move |_: &mut Window, cx: &mut App| {
                let (c, oid) = (c.clone(), oid.clone());
                weak.update(cx, |v, cx| v.apply_stash(c, oid, pop, cx)).ok();
            }
        };
        let (weak, oid, name) = (this.clone(), sha.to_string(), message.map(str::to_string));
        vec![
            MenuRow::action(
                "stash.apply",
                "Apply",
                "package-open",
                "Apply the stash and keep it (staged changes come back staged)",
                apply(false),
            ),
            MenuRow::action(
                "stash.pop",
                "Pop",
                "archive-restore",
                "Apply the stash, then delete it (you can undo this)",
                apply(true),
            ),
            MenuRow::action(
                "stash.drop",
                "Delete",
                "trash-2",
                "Delete the stash (you can undo this)",
                move |window, cx| {
                    let (c, oid, name) = (ctx.clone(), oid.clone(), name.clone());
                    let origin = crate::ui::arm::Origin::current(cx);
                    weak.update(cx, |v, cx| v.drop_stash(c, oid, name, origin, window, cx)).ok();
                },
            ),
        ]
    }

    /// A tag's menu.
    pub(crate) fn tag_rows(
        &self,
        name: &str,
        sha: Option<&str>,
        in_sidebar: bool,
        this: &WeakEntity<GitVolt>,
    ) -> Vec<MenuRow> {
        let loaded = sha.is_some_and(|s| self.in_graph(s));
        let remotes: Vec<String> =
            self.tabs.get(self.active).map_or(Vec::new(), |t| t.remote_groups().into_iter().map(|g| g.0).collect());
        // Its standing on each remote, as its graph chip has it (none outside the loaded window: unknown).
        let known = sha.and_then(|s| self.tag_remotes(name, s));
        let on = |r: &str| known.as_deref().and_then(|k| k.iter().find(|x| x.remote == r));
        let state = |r: &str| on(r).map(|x| x.state);
        // Delete ▸ Remote: origin, else the first, of the remotes known to have the tag or not known either way.
        let may: Vec<&String> = remotes.iter().filter(|r| state(r) != Some(TagRemoteState::Missing)).collect();
        let remote = may.iter().find(|r| **r == "origin").or(may.first()).map(|r| (*r).clone());
        // Push: all but the remotes known to have it at this commit; one whose tag of that name is another commit
        // refuses it (no force).
        let push_to: Vec<String> = remotes.iter().filter(|r| state(r) != Some(TagRemoteState::Same)).cloned().collect();
        let push_tip = |r: &str| match on(r) {
            Some(x) if x.state == TagRemoteState::Other => format!(
                "{r} has another {name}{}: it refuses the push",
                x.commit.as_deref().map_or(String::new(), |c| format!(" (at {})", short(c)))
            ),
            _ => format!("Send the tag {name} to {r}"),
        };
        let del = |local: bool, r: Option<String>| -> crate::ui::Action {
            let (weak, tag) = (this.clone(), name.to_string());
            Rc::new(move |window: &mut Window, cx: &mut App| {
                let (tag, r) = (tag.clone(), r.clone());
                let origin = crate::ui::arm::Origin::current(cx);
                weak.update(cx, |v, cx| v.delete_tag(tag, local, r, origin, window, cx)).ok();
            })
        };
        let vr = |id: &str, label: &str, tip: String, run: crate::ui::Action| Variant {
            id: id.to_string().into(),
            label: Some(label.to_string().into()),
            icon: None,
            tooltip: tip.into(),
            run,
            disabled: None,
        };
        let mut variants =
            vec![vr("local", "Local", format!("Delete the tag {name} here (you can undo this)"), del(true, None))];
        if let Some(r) = &remote {
            variants.push(vr(
                "remote",
                "Remote",
                format!("Delete {name} from {r} (a push: can't be undone)"),
                del(false, Some(r.clone())),
            ));
            variants.push(vr("both", "Both", format!("Delete {name} from {r}, then here"), del(true, Some(r.clone()))));
        }
        let plain = del(true, None);
        let push: Vec<MenuRow> = match push_to.len() {
            0 => Vec::new(),
            1 => {
                let (weak, r, tag) = (this.clone(), push_to[0].clone(), name.to_string());
                vec![MenuRow::action(
                    "tag.push",
                    format!("Push {name} to {r}"),
                    "upload",
                    push_tip(&r),
                    move |_, cx| {
                        let (r, tag) = (r.clone(), tag.clone());
                        weak.update(cx, |v, cx| v.push_tags(r, Some(tag), cx)).ok();
                    },
                )]
            }
            _ => vec![MenuRow::submenu(
                "tag.push",
                format!("Push {name} to"),
                "upload",
                format!("Send the tag {name} to a remote"),
                push_to
                    .iter()
                    .map(|r| {
                        let (weak, r2, tag) = (this.clone(), r.clone(), name.to_string());
                        MenuRow::action(format!("tag.push.{r}"), r.clone(), "upload", push_tip(r), move |_, cx| {
                            let (r2, tag) = (r2.clone(), tag.clone());
                            weak.update(cx, |v, cx| v.push_tags(r2, Some(tag), cx)).ok();
                        })
                    })
                    .collect(),
            )],
        };
        grouped(vec![
            push,
            vec![
                MenuRow::action(
                    "tag.delete",
                    "Delete",
                    "trash-2",
                    format!("Delete the tag {name} here"),
                    move |w, cx| plain(w, cx),
                )
                .variants(variants, Some("local")),
            ],
            vec![MenuRow::action(
                "tag.copyName",
                "Copy tag name",
                "copy",
                format!("Copy \"{name}\""),
                copier(this, name.to_string()),
            )],
            self.tag_forge_rows(name, this),
            vec![self.preset_tag_row(name, this)],
            if in_sidebar { show_in_graph(sha, loaded, this) } else { Vec::new() },
        ])
    }

    /// Tag `name`'s standing on the remotes, from its chip on `sha`'s row; `None` while none is known.
    fn tag_remotes(&self, name: &str, sha: &str) -> Option<std::sync::Arc<[gitvolt_graph::TagRemoteLabel]>> {
        let g = self.tabs.get(self.active)?.graph.as_ref()?;
        let row = g.rows.get(*g.by_sha.get(sha)?)?;
        row.chips.iter().find(|c| c.tag && c.name.as_ref() == name)?.tag_remotes.clone()
    }

    pub(crate) fn in_graph(&self, sha: &str) -> bool {
        self.tabs.get(self.active).and_then(|t| t.graph.as_ref()).is_some_and(|g| g.by_sha.contains_key(sha))
    }

    /// A worktree as the menus name it: `../name` beside the main one (web: `env.worktreeShown`).
    fn worktree_shown(&self, path: &str) -> String {
        let main = self
            .tabs
            .get(self.active)
            .and_then(|t| t.graph.as_ref())
            .and_then(|g| g.worktrees.iter().find(|w| w.is_main).map(|w| w.path.clone()));
        main.map_or_else(|| path.to_string(), |main| crate::manage::worktree_shown(&main, path))
    }

    /// A worktree in the sidebar.
    /// Open in a new tab: none for this tab's own worktree; "Go to its tab" when another tab already shows it.
    fn open_tab_row(&self, id: &'static str, path: &str, this: &WeakEntity<GitVolt>) -> Option<MenuRow> {
        let tab = self.tabs.get(self.active)?;
        if tab.worktree == path {
            return None;
        }
        let other =
            self.tabs.iter().any(|t| t.id != tab.id && !t.is_open_tab() && t.worktree == path && t.conn == tab.conn);
        let (weak, p, shown, from) = (this.clone(), path.to_string(), self.worktree_shown(path), tab.id);
        let tooltip = if other {
            format!("Switch to the tab already showing {shown}")
        } else {
            format!("Open {shown} in its own tab (the same repository, already loaded)")
        };
        Some(MenuRow::action(
            id,
            if other { "Go to its tab" } else { "Open in a new tab" },
            "square-plus",
            tooltip,
            move |_, cx| {
                let p = p.clone();
                weak.update(cx, |v, cx| v.open_worktree_tab(from, p, cx)).ok();
            },
        ))
    }

    pub(crate) fn worktree_rows(
        &self,
        path: &str,
        branch: Option<&str>,
        head: Option<&str>,
        this: &WeakEntity<GitVolt>,
    ) -> Vec<MenuRow> {
        let mut copy = vec![MenuRow::action(
            "sidebar.copyPath",
            "Copy path",
            "copy",
            format!("Copy \"{path}\""),
            copier(this, path.to_string()),
        )];
        if let Some(b) = branch {
            copy.push(MenuRow::action(
                "sidebar.copyBranch",
                "Copy branch name",
                "git-branch",
                format!("Copy \"{b}\""),
                copier(this, b.to_string()),
            ));
        }
        if let Some(h) = head {
            copy.push(copy_sha_row("sidebar.copySha", h, this));
        }
        let tab = self.tabs.get(self.active);
        let folder = FolderTarget { repo: tab.map_or(0, |t| t.id), worktree: path.to_string(), path: None };
        let (weak, f) = (this.clone(), folder.clone());
        let open = vec![
            MenuRow::action(
                "sidebar.openFolder",
                "Open in file manager",
                "folder-open",
                "Show the worktree's directory in the file manager",
                move |_, cx| {
                    let f = f.clone();
                    weak.update(cx, |v, cx| v.open_folder(f, None, cx)).ok();
                },
            )
            .disabled_if(tab.and_then(|t| self.not_here(t.id))),
            self.open_in_editor(tab, "sidebar.openEditor", "the worktree's directory", folder, this),
        ];
        let manage = {
            let mut rows = Vec::new();
            if tab.is_some_and(|t| t.worktree != path) {
                let (weak, p) = (this.clone(), path.to_string());
                let shown = self.worktree_shown(path);
                rows.push(MenuRow::action(
                    "sidebar.worktree.switch",
                    "Switch to",
                    "arrow-right-left",
                    format!("Make {shown} this tab's worktree (its WIP, commit box and Undo)"),
                    move |_, cx| {
                        let p = p.clone();
                        weak.update(cx, |v, cx| v.switch_worktree(p, cx)).ok();
                    },
                ));
            }
            rows.extend(self.open_tab_row("sidebar.worktree.openTab", path, this));
            rows.extend(self.remove_worktree_rows("sidebar.worktree.remove", path, branch, this));
            rows
        };
        grouped(vec![manage, copy, open, show_in_graph(head, head.is_some_and(|h| self.in_graph(h)), this)])
    }

    /// A branch checked out in a linked worktree, whose Delete is greyed: this removes that worktree, then deletes it.
    fn remove_with_worktree_row(&self, l: &crate::sync::LocalBranch, this: &WeakEntity<GitVolt>) -> Option<MenuRow> {
        let tab = self.tabs.get(self.active)?;
        let path = l.checked_out.clone()?;
        let g = tab.graph.as_ref()?;
        let main = g.worktrees.iter().find(|w| w.is_main).map_or(String::new(), |w| w.path.clone());
        if path == main || g.worktrees.iter().any(|w| w.is_main && w.path == path) {
            return None;
        }
        let shown = crate::manage::worktree_shown(&main, &path);
        let locked = tab.sidebar["worktrees"]
            .as_array()
            .and_then(|w| w.iter().find(|x| x["path"] == path.as_str()))
            .is_some_and(|x| x["locked"].as_bool() == Some(true));
        let (weak, name) = (this.clone(), l.name.clone());
        Some(
            MenuRow::action(
                "branch.removeWorktree",
                "Delete with its worktree",
                "folder-x",
                format!("Remove {shown}, then delete {name} (you can undo deleting the branch)"),
                move |window, cx| {
                    let (p, b, origin) = (path.clone(), name.clone(), crate::ui::arm::Origin::current(cx));
                    weak.update(cx, |v, cx| v.remove_worktree(p, Some(b), true, origin, window, cx)).ok();
                },
            )
            .disabled_if(locked.then(|| format!("{shown} is locked: unlock it first"))),
        )
    }

    /// `Remove worktree | Worktree | With branch |`: the variant also deletes its local branch (none when detached). Never
    /// the main worktree's; greyed for a locked one.
    fn remove_worktree_rows(
        &self,
        id: &'static str,
        path: &str,
        branch: Option<&str>,
        this: &WeakEntity<GitVolt>,
    ) -> Vec<MenuRow> {
        let Some(tab) = self.tabs.get(self.active) else { return Vec::new() };
        let Some(g) = tab.graph.as_ref() else { return Vec::new() };
        let main = g.worktrees.iter().find(|w| w.is_main).map_or(String::new(), |w| w.path.clone());
        let w = g.worktrees.iter().find(|w| w.path == path);
        if w.is_some_and(|w| w.is_main) || path == main {
            return Vec::new();
        }
        let shown = crate::manage::worktree_shown(&main, path);
        let name = w
            .and_then(|w| w.branch.clone())
            .or_else(|| branch.map(str::to_string))
            .map(|b| b.trim_start_matches("refs/heads/").to_string());
        let local = name.as_deref().and_then(|n| tab.local_branch(n));
        let locked = tab.sidebar["worktrees"]
            .as_array()
            .and_then(|l| l.iter().find(|x| x["path"] == path))
            .is_some_and(|x| x["locked"].as_bool() == Some(true))
            .then_some("Locked: unlock it first");
        let tooltip = format!("Delete {shown}'s directory (its branch stays)");
        let go = |with: bool| -> crate::ui::Action {
            let (weak, p, b) = (this.clone(), path.to_string(), name.clone());
            Rc::new(move |window: &mut Window, cx: &mut App| {
                let (p, b, origin) = (p.clone(), b.clone(), crate::ui::arm::Origin::current(cx));
                weak.update(cx, |v, cx| v.remove_worktree(p, b, with, origin, window, cx)).ok();
            })
        };
        let run = go(false);
        let mut row = MenuRow::action(id, "Remove worktree", "folder-x", tooltip.clone(), move |w, cx| run(w, cx));
        if let Some(l) = local {
            let off: Option<SharedString> = locked.map(Into::into);
            row = row.variants(
                vec![
                    Variant {
                        id: "worktree".into(),
                        label: Some("Worktree".into()),
                        icon: None,
                        tooltip: tooltip.into(),
                        run: go(false),
                        disabled: off.clone(),
                    },
                    Variant {
                        id: "branch".into(),
                        label: Some("With branch".into()),
                        icon: None,
                        tooltip: format!(
                            "Remove {shown} and delete its branch {} (you can undo deleting the branch)",
                            l.name
                        )
                        .into(),
                        run: go(true),
                        disabled: off,
                    },
                ],
                Some("worktree"),
            );
        }
        vec![row.disabled_if(locked)]
    }

    /// A stash in the sidebar.
    pub(crate) fn stash_rows(&self, sha: &str, message: &str, this: &WeakEntity<GitVolt>) -> Vec<MenuRow> {
        grouped(vec![
            self.stash_action_rows(sha, Some(message), this),
            vec![
                copy_sha_row("sidebar.copySha", sha, this),
                MenuRow::action(
                    "sidebar.copyStash",
                    "Copy message",
                    "message-square",
                    "Copy the stash's message",
                    copier(this, message.to_string()),
                ),
            ],
            show_in_graph(Some(sha), self.in_graph(sha), this),
        ])
    }

    /// A remote's folder in the sidebar.
    pub(crate) fn remote_rows(&self, name: &str, this: &WeakEntity<GitVolt>) -> Vec<MenuRow> {
        // The tab's repo info, read when it opened and when its refs change.
        let url = self.tabs.get(self.active).and_then(|t| {
            t.info["remotes"].as_array()?.iter().find(|r| r["name"] == name)?["url"].as_str().map(str::to_string)
        });
        grouped(vec![
            vec![{
                let (weak, r) = (this.clone(), name.to_string());
                MenuRow::action(
                    "remote.pushTags",
                    format!("Push all tags to {name}"),
                    "upload",
                    format!("Send every local tag {name} doesn't have"),
                    move |_, cx| {
                        let r = r.clone();
                        weak.update(cx, |v, cx| v.push_tags(r, None, cx)).ok();
                    },
                )
            }],
            vec![
                MenuRow::action(
                    "sidebar.copyRemote",
                    "Copy remote name",
                    "copy",
                    format!("Copy \"{name}\""),
                    copier(this, name.to_string()),
                ),
                MenuRow::action(
                    "sidebar.copyUrl",
                    "Copy URL",
                    "square-arrow-out-up-right",
                    url.as_ref().map_or("The remote's URL isn't loaded yet".to_string(), |u| {
                        format!("Copy the remote's URL ({u})")
                    }),
                    copier(this, url.clone().unwrap_or_default()),
                )
                .disabled_if(url.is_none().then_some("Not loaded yet")),
            ]
            .into_iter()
            .chain(self.visit_remote_row(name, this))
            .collect::<Vec<_>>(),
            self.remote_forge_rows(name, this),
            vec![{
                let (weak, r) = (this.clone(), name.to_string());
                MenuRow::action(
                    "sidebar.removeRemote",
                    "Remove remote…",
                    "trash-2",
                    format!(
                        "Remove {name} with its remote branches; branches tracking it lose their upstream (you can undo this)"
                    ),
                    move |window, cx| {
                        let (r, origin) = (r.clone(), crate::ui::arm::Origin::current(cx));
                        weak.update(cx, |v, cx| v.remove_remote(r, origin, window, cx)).ok();
                    },
                )
            }],
        ])
    }

    /// A tab.
    pub(crate) fn tab_rows(&self, ix: usize, this: &WeakEntity<GitVolt>) -> Vec<MenuRow> {
        let Some(tab) = self.tabs.get(ix) else { return Vec::new() };
        let only = self.tabs.len() == 1;
        let last = ix + 1 == self.tabs.len();
        // A repository tab's (one that couldn't open or isn't connected too, by its path): the repository's path, its
        // worktree's folder.
        let unopened = tab.unopened.as_deref().or(tab.waiting_path());
        let repo_path = unopened.unwrap_or(&tab.repo_path).to_string();
        let is_repo = !tab.is_open_tab() || unopened.is_some();
        let (path, repo) = (tab.worktree.clone(), tab.id);
        let close = |id: &'static str,
                     label: &'static str,
                     ico: &'static str,
                     tooltip: &'static str,
                     run: fn(&mut GitVolt, usize, &mut Context<GitVolt>)| {
            let weak = this.clone();
            MenuRow::action(id, label, ico, tooltip, move |_, cx| {
                weak.update(cx, |v, cx| run(v, ix, cx)).ok();
            })
        };
        let (weak, rename_ix) = (this.clone(), ix);
        let groups = self.tab_group_rows(ix, this);
        let folder = FolderTarget { repo, worktree: path.clone(), path: None };
        let (weak2, open_folder) = (this.clone(), folder.clone());
        let (weak3, reopen_weak) = (this.clone(), this.clone());
        let _ = weak3;
        grouped(vec![
            vec![MenuRow::action(
                "tab.rename",
                "Rename…",
                "pencil",
                "Give this tab a display name (the repository is unchanged)",
                move |window, cx| {
                    weak.update(cx, |v, cx| v.start_tab_rename(rename_ix, window, cx)).ok();
                },
            )],
            groups,
            vec![
                close("tab.close", "Close", "x", "Close this tab", |v, i, cx| v.close_tab(i, cx))
                    .shortcut(display_chord("Mod+W")),
                close("tab.closeOthers", "Close others", "square-x", "Close every other tab", |v, i, cx| {
                    v.close_other_tabs(i, cx)
                })
                .disabled_if(only.then_some("This is the only tab")),
                close(
                    "tab.closeRight",
                    "Close to the right",
                    "arrow-right-to-line",
                    "Close the tabs to the right of this one",
                    |v, i, cx| v.close_tabs_right(i, cx),
                )
                .disabled_if(last.then_some("No tabs to the right")),
            ],
            tab.remote.clone().zip(tab.conn.clone()).map_or(Vec::new(), |(label, key)| {
                let weak = this.clone();
                vec![MenuRow::action(
                    "tab.closeConnection",
                    format!("Close connection to {label}"),
                    "log-out",
                    "Close every tab on that machine and end GitVolt's agent there",
                    move |_, cx| {
                        let key = key.to_string();
                        weak.update(cx, |v, cx| v.close_connection(key, cx)).ok();
                    },
                )]
            }),
            vec![
                MenuRow::action(
                    "tab.reopen",
                    "Reopen closed tab",
                    "rotate-ccw",
                    "Reopen the most recently closed tab",
                    move |_, cx| {
                        reopen_weak.update(cx, |v, cx| v.reopen_tab(cx)).ok();
                    },
                )
                .shortcut(display_chord("Mod+Shift+T"))
                .disabled_if(self.closed_tabs.is_empty().then_some("No recently closed tabs")),
            ],
            if is_repo {
                vec![
                    MenuRow::action(
                        "tab.copyPath",
                        "Copy repo path",
                        "copy",
                        format!("Copy \"{repo_path}\""),
                        copier(this, repo_path.clone()),
                    ),
                    MenuRow::action(
                        "tab.openFolder",
                        "Open in file manager",
                        "folder-open",
                        "Open the tab's worktree directory in the file manager",
                        move |_, cx| {
                            let f = open_folder.clone();
                            weak2.update(cx, |v, cx| v.open_folder(f, None, cx)).ok();
                        },
                    )
                    .disabled_if(tab.unopened.is_some().then_some("Still loading").or(self.not_here(tab.id))),
                    match unopened {
                        Some(_) => MenuRow::action("tab.openEditor", "Open in editor", "code", "", |_, _| {})
                            .disabled(self.not_here(tab.id).unwrap_or("Still loading")),
                        None => self.open_in_editor(
                            Some(tab),
                            "tab.openEditor",
                            "the tab's worktree directory",
                            folder.clone(),
                            this,
                        ),
                    },
                ]
            } else {
                Vec::new()
            },
        ])
    }

    /// The tab bar's empty space.
    pub(crate) fn tabbar_rows(&self, this: &WeakEntity<GitVolt>) -> Vec<MenuRow> {
        let (a, b, c, d) = (this.clone(), this.clone(), this.clone(), this.clone());
        let last = self.closed_tabs.last();
        let reopen_label = last.map_or("Reopen closed tab".to_string(), |l| {
            format!("Reopen {}", l.alias.clone().unwrap_or_else(|| crate::os_path::basename(&l.path).to_string()))
        });
        let saved = self.saved_group_rows(this);
        grouped(vec![
            vec![
                MenuRow::action(
                    "tabbar.reopen",
                    reopen_label,
                    "rotate-ccw",
                    "Reopen the most recently closed tab",
                    move |_, cx| {
                        a.update(cx, |v, cx| v.reopen_tab(cx)).ok();
                    },
                )
                .shortcut(display_chord("Mod+Shift+T"))
                .disabled_if(self.closed_tabs.is_empty().then_some("No recently closed tabs")),
            ],
            saved,
            vec![
                MenuRow::action(
                    "tabbar.openRepo",
                    "Open repository…",
                    "folder-plus",
                    "Open the Open Repository screen in a new tab",
                    move |_, cx| {
                        b.update(cx, |v, cx| {
                            v.open_blank_tab_at(v.tabs.len(), cx);
                        })
                        .ok();
                    },
                )
                .shortcut(display_chord("Mod+O")),
                MenuRow::action(
                    "tabbar.clone",
                    "Clone repository…",
                    "copy-plus",
                    "Clone a repository into a new tab",
                    move |_, cx| {
                        c.update(cx, |v, cx| v.open_clone_tab(Some(v.tabs.len()), cx)).ok();
                    },
                ),
                MenuRow::action(
                    "tabbar.openRemote",
                    "Open remote repository…",
                    "server",
                    crate::open::remote::optin::OPEN_TOOLTIP,
                    move |_, cx| {
                        d.update(cx, |v, cx| v.open_remote_form_tab(Some(v.tabs.len()), cx)).ok();
                    },
                ),
            ],
        ])
    }

    /// A file of the file list (or a diff's).
    pub(crate) fn file_rows(&self, file: &FileChange, this: &WeakEntity<GitVolt>) -> Vec<MenuRow> {
        let Some(tab) = self.tabs.get(self.active) else { return Vec::new() };
        let path = file.path.to_string();
        let abs = format!("{}/{path}", tab.worktree.trim_end_matches('/'));
        let stage = self.file_stage_rows(file, this);
        // Mid-operation the write refuses, so it isn't offered.
        let source = restore_source(file, tab).filter(|_| tab.in_progress_name().is_none());
        let restore = match source {
            Some((sha, absent)) if file.status != crate::details::UNCHANGED => {
                let at = short(&sha);
                let (weak, p) = (this.clone(), path.clone());
                let (label, glyph, tooltip) = if absent {
                    (
                        format!("Delete {path}"),
                        "trash-2",
                        format!("{path} isn't in {at}: delete it from the working tree (you can undo this)"),
                    )
                } else {
                    (
                        "Restore from this commit".to_string(),
                        "rotate-ccw",
                        format!("Write {path} as it is in {at} into the working tree, unstaged (you can undo this)"),
                    )
                };
                vec![MenuRow::action("file.restore", label, glyph, tooltip, move |_, cx| {
                    let (sha, p) = (sha.clone(), p.clone());
                    let origin = crate::ui::arm::Origin::None;
                    weak.update(cx, |v, cx| v.restore_file(sha, p, absent, origin, cx)).ok();
                })]
            }
            _ => Vec::new(),
        };
        let colour = self.file_colour_rows(&path, this);
        let copy = vec![
            MenuRow::action(
                "file.copyPath",
                "Copy path",
                "copy",
                format!("Copy \"{path}\""),
                copier(this, path.clone()),
            )
            .variants(
                vec![
                    variant(
                        "rel",
                        "Rel",
                        format!("Copy the repository-relative path ({path})"),
                        copier(this, path.clone()),
                    ),
                    variant("abs", "Abs", format!("Copy the absolute path on disk ({abs})"), copier(this, abs.clone())),
                ],
                None,
            ),
        ];
        let open = self.open_in_rows(file, this, "file.openIn", "Open the file in another application", true);
        let (a, b, c, d) = (this.clone(), this.clone(), this.clone(), this.clone());
        let (fa, fb, fc, fd) = (file.clone(), file.clone(), file.clone(), file.clone());
        // An unchanged file ("View all files") has no diff: View opens the file, and Diff says why it can't.
        let unchanged = file.status == crate::details::UNCHANGED;
        let diff_tip = "Show this file's changes in the center panel";
        let file_tip = view_file_tip(file, tab.compare.as_ref());
        let view = vec![
            MenuRow::action(
                "file.view",
                "View",
                if unchanged { "file-text" } else { "file-diff" },
                if unchanged { file_tip.clone() } else { diff_tip.to_string() },
                move |_, cx| {
                    let f = fa.clone();
                    a.update(cx, |v, cx| if unchanged { v.open_change_as_file(f, cx) } else { v.open_change(f, cx) })
                        .ok();
                },
            )
            .variants(
                vec![
                    Variant {
                        id: "diff".into(),
                        label: None,
                        icon: Some("file-diff"),
                        tooltip: diff_tip.into(),
                        run: Rc::new(move |_, cx| {
                            let f = fb.clone();
                            b.update(cx, |v, cx| v.open_change(f, cx)).ok();
                        }),
                        disabled: unchanged.then(|| "Unchanged in this commit".into()),
                    },
                    Variant {
                        id: "file".into(),
                        label: None,
                        icon: Some("file-text"),
                        tooltip: file_tip.into(),
                        run: Rc::new(move |_, cx| {
                            let f = fc.clone();
                            c.update(cx, |v, cx| v.open_change_as_file(f, cx)).ok();
                        }),
                        disabled: None,
                    },
                ],
                None,
            ),
        ];
        let (e, fe) = (this.clone(), file.clone());
        // A file with no history to start from (one new in the WIP) offers none (web: `historyStart`).
        let start = crate::history::start_of(tab, file).map(|s| s.path);
        let history = start.map_or(Vec::new(), |start| {
            vec![
                MenuRow::action(
                    "file.fileHistory",
                    "File history",
                    "history",
                    format!("Show the commits that changed {start}"),
                    move |_, cx| {
                        let f = fd.clone();
                        d.update(cx, |v, cx| v.open_change_history(f, false, cx)).ok();
                    },
                ),
                MenuRow::action(
                    "file.blame",
                    "Blame",
                    "user",
                    format!("Show who last changed each line of {start}"),
                    move |_, cx| {
                        let f = fe.clone();
                        e.update(cx, |v, cx| v.open_change_history(f, true, cx)).ok();
                    },
                ),
            ]
        });
        let lfs = self.lfs_rows(file, this);
        let submodule = self.file_submodule_rows(file, this);
        let (sha, at) = file_commits(file, self.tabs.get(self.active));
        let forge = self.file_forge_rows(&path, sha.as_deref(), at.as_deref(), this);
        grouped(vec![
            stage,
            restore,
            submodule,
            colour,
            copy,
            forge,
            vec![open],
            view,
            history,
            lfs,
            vec![create_file_row(self.tabs.get(self.active), file_section(file), None, this)],
        ])
    }

    /// A folder of the file list.
    pub(crate) fn file_folder_rows(
        &self,
        path: &str,
        section: Option<crate::wip::Which>,
        this: &WeakEntity<GitVolt>,
    ) -> Vec<MenuRow> {
        let Some(tab) = self.tabs.get(self.active) else { return Vec::new() };
        let abs = format!("{}/{path}", tab.worktree.trim_end_matches('/'));
        grouped(vec![
            section.map_or(Vec::new(), |which| self.folder_stage_rows(path, which, this)),
            self.folder_colour_rows(path, this),
            vec![
                MenuRow::action(
                    "folder.copyPath",
                    "Copy path",
                    "copy",
                    format!("Copy \"{path}\""),
                    copier(this, path.to_string()),
                )
                .variants(
                    vec![
                        variant(
                            "rel",
                            "Rel",
                            format!("Copy the repository-relative path ({path})"),
                            copier(this, path.to_string()),
                        ),
                        variant(
                            "abs",
                            "Abs",
                            format!("Copy the absolute path on disk ({abs})"),
                            copier(this, abs.clone()),
                        ),
                    ],
                    None,
                ),
            ],
            vec![self.folder_open_in(
                FolderTarget { repo: tab.id, worktree: tab.worktree.clone(), path: Some(path.to_string()) },
                this,
            )],
            vec![create_file_row(Some(tab), section, Some(format!("{path}/")), this)],
        ])
    }

    /// A folder's Open in ▸: the editors that open folders, then the file manager (`openInSubmenuRows`), on the default.
    fn folder_open_in(&self, folder: FolderTarget, this: &WeakEntity<GitVolt>) -> MenuRow {
        let list = self.tabs.get(self.active).and_then(|t| t.open_in.openers.clone());
        let error = self.tabs.get(self.active).and_then(|t| t.open_in.error.as_deref());
        let shown: Vec<Opener> = list
            .iter()
            .flat_map(|l| l.iter())
            .filter(|o| o.kind == "fileManager" || (o.kind == "editor" && o.folders))
            .cloned()
            .collect();
        let initial = crate::open_in::default_opener(&shown, self.default_opener_id().as_deref())
            .map(|o| SharedString::from(format!("opener.{}", o.id)));
        let rows = match list {
            None => vec![crate::open_in::openers_status("openers.loading", error)],
            Some(_) if shown.is_empty() => {
                let why = "No editor or file manager was found on this machine";
                vec![
                    MenuRow::action("openers.none", "No editor or file manager found", "circle-alert", why, |_, _| {})
                        .disabled(why),
                ]
            }
            Some(_) => {
                let first_other = shown.iter().position(|o| o.kind != "editor").unwrap_or(0);
                let mut rows = Vec::with_capacity(shown.len() + 1);
                for (i, o) in shown.into_iter().enumerate() {
                    if i == first_other && i > 0 {
                        rows.push(MenuRow::Separator);
                    }
                    let (weak, f) = (this.clone(), folder.clone());
                    let tip = if o.kind == "editor" {
                        format!("Open the directory in {}", o.name)
                    } else {
                        format!("Show the directory in {}", o.name)
                    };
                    let glyph = if o.kind == "editor" { "file-code" } else { "folder-open" };
                    let label = crate::open_in::opener_label(&o, "");
                    rows.push(MenuRow::action(format!("opener.{}", o.id), label, glyph, tip, move |_, cx| {
                        let (f, o) = (f.clone(), o.clone());
                        weak.update(cx, |v, cx| v.open_folder(f, Some(o), cx)).ok();
                    }));
                }
                rows
            }
        };
        MenuRow::Submenu {
            id: "folder.openIn".into(),
            label: "Open in".into(),
            icon: "folder-open",
            tooltip: "Open the directory in an editor or the file manager".into(),
            rows: Rc::new(rows),
            initial,
        }
    }

    /// "Open in editor" for a folder, from `tab`'s openers (`open_in_editor_row`).
    pub(crate) fn open_in_editor(
        &self,
        tab: Option<&Tab>,
        id: &str,
        what: &str,
        folder: FolderTarget,
        this: &WeakEntity<GitVolt>,
    ) -> MenuRow {
        let list = tab.and_then(|t| t.open_in.openers.clone());
        let error = tab.and_then(|t| t.open_in.error.as_deref());
        let last = self.default_opener_id();
        open_in_editor_row(list.as_deref().map(Vec::as_slice), error, last.as_deref(), id, what, folder, this)
    }

    /// The diff's text.
    pub(crate) fn diff_text_rows(
        &self,
        file: &FileChange,
        selection: Option<String>,
        lines: (u32, u32),
        this: &WeakEntity<GitVolt>,
    ) -> Vec<MenuRow> {
        let Some(tab) = self.tabs.get(self.active) else { return Vec::new() };
        let path = file.path.to_string();
        let location =
            if lines.1 != lines.0 { format!("{path}:{}-{}", lines.0, lines.1) } else { format!("{path}:{}", lines.0) };
        let abs = format!("{}/{location}", tab.worktree.trim_end_matches('/'));
        let has = selection.is_some();
        let (sha, at) = file_commits(file, Some(tab));
        let forge = self.monaco_forge_rows(&path, sha.as_deref(), at.as_deref(), lines, this);
        let copy = MenuRow::action(
            "monaco.copySelection",
            "Copy",
            "copy",
            "Copy the selected text",
            copier(this, selection.unwrap_or_default()),
        )
        .disabled_if((!has).then_some("Nothing selected"));
        grouped(vec![
            vec![
                copy,
                MenuRow::action(
                    "monaco.copyLocation",
                    "Copy location",
                    "copy",
                    format!("Copy \"{location}\""),
                    copier(this, location.clone()),
                )
                .variants(
                    vec![
                        variant(
                            "rel",
                            &location,
                            "Copy the repository-relative location",
                            copier(this, location.clone()),
                        ),
                        variant("abs", "Abs", "Copy the absolute path with the line", copier(this, abs)),
                    ],
                    None,
                ),
            ],
            forge,
            vec![self.open_in_rows(
                file,
                this,
                "monaco.openIn",
                &format!("Open the file in another application at line {}", lines.0),
                false,
            )],
        ])
    }

    /// `copy`: the rows name what a stored version opens as (the file menu's, not the diff text's, as the web's).
    fn open_in_rows(
        &self,
        file: &FileChange,
        this: &WeakEntity<GitVolt>,
        id: &'static str,
        tooltip: &str,
        copy: bool,
    ) -> MenuRow {
        let list = self.tabs.get(self.active).and_then(|t| t.open_in.openers.clone());
        let error = self.tabs.get(self.active).and_then(|t| t.open_in.error.as_deref());
        let path = file.path.to_string();
        let copy = copy && opens_stored(file);
        let rows: Vec<MenuRow> = match list {
            None => vec![crate::open_in::openers_status("open.loading", error)],
            Some(list) if menu_rows(&list, file).is_empty() => {
                let why = "No editor or file manager was found on this machine";
                vec![
                    MenuRow::action("openers.none", "No editor or file manager found", "circle-alert", why, |_, _| {})
                        .disabled(why),
                ]
            }
            Some(list) => menu_rows(&list, file)
                .into_iter()
                .map(|row| match row {
                    None => MenuRow::Separator,
                    Some(o) => opener_row(o, &path, file, copy, this),
                })
                .collect(),
        };
        MenuRow::submenu(id, "Open in", "code", tooltip.to_string(), rows)
    }
}

fn opener_row(o: Opener, path: &str, file: &FileChange, copy: bool, this: &WeakEntity<GitVolt>) -> MenuRow {
    let label = opener_label(&o, path);
    let glyph = opener_icon(&o, path);
    let disabled = row_disabled(&o, path);
    let tip = opener_tip(&o, path, copy);
    let id = format!("opener.{}", o.id);
    let (weak, file) = (this.clone(), file.clone());
    MenuRow::action(id, label, glyph, tip, move |_, cx| {
        let (o, file) = (o.clone(), file.clone());
        weak.update(cx, |v, cx| v.open_file_with(o, file, cx)).ok();
    })
    .disabled_if(disabled.then_some(RUNS_AS_PROGRAM))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::selection::{Compare, CompareTo};
    use std::prelude::v1::test;

    fn file(origin: Origin, deleted: bool) -> FileChange {
        FileChange {
            path: "a.txt".into(),
            old_path: None,
            status: if deleted { 'D' } else { 'M' },
            additions: None,
            deletions: None,
            old: serde_json::json!({ "kind": "object" }),
            new: serde_json::json!({ "kind": if deleted { "absent" } else { "object" } }),
            origin,
            conflict: None,
            submodule: None,
        }
    }

    #[test]
    fn view_files_tooltip_says_which_version_for_the_list_its_in() {
        let commit = || Origin::Commit { id: "c1".into() };
        let compared = || Origin::Commit { id: String::new() };
        let wip = || Origin::Wip { worktree: "/w".into(), staged: false };
        let commits = Compare { from: "a1b2c3d4e5f6".into(), to: CompareTo::Commit("f6".into()) };
        let worktree = Compare { from: "a1b2c3d4e5f6".into(), to: CompareTo::Worktree("/w".into()) };
        assert_eq!(view_file_tip(&file(commit(), false), None), "Show the whole file as it was in this commit");
        assert_eq!(view_file_tip(&file(wip(), false), None), "Show the whole file, this version");
        assert_eq!(view_file_tip(&file(compared(), false), Some(&worktree)), "Show the whole file, this version");
        assert_eq!(
            view_file_tip(&file(commit(), true), None),
            "Show the whole file as it was before this commit deleted it"
        );
        assert_eq!(
            view_file_tip(&file(compared(), true), Some(&commits)),
            format!("Show the whole file as it was at {}, before it was deleted", short("a1b2c3d4e5f6"))
        );
        assert_eq!(
            view_file_tip(&file(compared(), true), Some(&worktree)),
            format!(
                "Show the whole file as it was at {}, before it was deleted from the working tree",
                short("a1b2c3d4e5f6")
            )
        );
        assert_eq!(view_file_tip(&file(wip(), true), None), "Show the whole file as it was before it was deleted");
    }
}
