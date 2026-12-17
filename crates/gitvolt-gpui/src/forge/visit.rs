//! "Open in GitLab" (the forge's name; `forge/visit.ts`): a remote's project page and the current branch's page, the URLs the Forge link
//! rows build (the core's `OpenUrl` opens them, nothing is fetched), and the branch's MR/PR; the toolbar's Repository
//! menu's open group, the branch picker's rows and their palette commands.

use super::text::{forge_name, mr_name, mr_noun, mr_ref};
use super::urls;
use crate::app::{GitVolt, Tab};
use crate::open_in::folder::FolderTarget;
use crate::palette::{Choices, Entry, PaletteGroup};
use crate::ui::menu::MenuRow;
use crate::ui::picker::PickAction;
use gpui::*;
use std::rc::Rc;

/// Why the current branch has no page to open, when it has no known upstream (the Forge link's hint).
pub(crate) const NO_UPSTREAM: &str = "The branch has no known upstream";
/// …or its upstream's remote isn't on a known forge.
pub(crate) const NO_FORGE: &str = "The branch's upstream remote has no web page";

/// A remote's project page on its forge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RemotePage {
    pub(crate) remote: String,
    pub(crate) url: String,
    pub(crate) forge: &'static str,
}

/// Each remote with a project page (a known forge), in the repository's order (origin first).
pub(crate) fn remote_pages(tab: &Tab, overrides: &serde_json::Value) -> Vec<RemotePage> {
    let names: Vec<String> = tab.info["remotes"]
        .as_array()
        .map_or(Vec::new(), |l| l.iter().filter_map(|r| r["name"].as_str().map(str::to_string)).collect());
    names
        .into_iter()
        .filter_map(|remote| {
            let p = urls::project_remote(tab, overrides, Some(&remote))?;
            Some(RemotePage { url: urls::repo_url(&p), forge: forge_name(p.kind), remote })
        })
        .collect()
}

/// The checked-out branch's page on its upstream's forge (its URL and tooltip), or why there's none; `None` off a
/// branch.
pub(crate) fn branch_page(
    tab: &Tab,
    overrides: &serde_json::Value,
) -> Option<Result<(String, String, &'static str), &'static str>> {
    let local = tab.local_branch(&tab.head_branch()?)?;
    let Some(upstream) = local.upstream.filter(|_| !local.gone) else { return Some(Err(NO_UPSTREAM)) };
    // The longest remote name the upstream starts with: a remote's name may hold a `/`.
    let remote = tab.info["remotes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| r["name"].as_str())
        .filter(|n| upstream.starts_with(&format!("refs/remotes/{n}/")))
        .max_by_key(|n| n.len());
    let Some(remote) = remote else { return Some(Err(NO_UPSTREAM)) };
    let branch = &upstream[format!("refs/remotes/{remote}/").len()..];
    Some(match urls::project_remote(tab, overrides, Some(remote)) {
        Some(p) => Ok((
            urls::branch_url(&p, branch),
            format!("Open the branch's page on {} in the browser ({remote}/{branch})", forge_name(p.kind)),
            forge_name(p.kind),
        )),
        None => Err(NO_FORGE),
    })
}

/// A remote's open row's label: `Open in GitLab`, or with several remotes `Open 'origin' in GitLab`.
pub(crate) fn open_remote_label(remote: &str, forge: &str, several: bool) -> String {
    if several { format!("Open '{remote}' in {forge}") } else { format!("Open in {forge}") }
}

impl GitVolt {
    /// The branch picker's rows under its list: Open branch in GitLab (greyed, saying why, without a page), and
    /// Open MR !N when the branch has one. Nothing off a branch.
    pub(crate) fn branch_actions(&self, this: &WeakEntity<GitVolt>) -> Vec<PickAction> {
        let Some(tab) = self.tabs.get(self.active) else { return Vec::new() };
        let Some(page) = branch_page(tab, &self.profile["hostOverrides"]) else { return Vec::new() };
        let mut out = vec![match page {
            Ok((url, tooltip, forge)) => {
                let w = this.clone();
                PickAction {
                    id: "branch.visit".into(),
                    label: format!("Open branch in {forge}").into(),
                    icon: "globe",
                    tooltip: tooltip.into(),
                    run: Rc::new(move |_, cx| {
                        let url = url.clone();
                        w.update(cx, |v, _| v.forge_open_url(url)).ok();
                    }),
                    disabled: None,
                }
            }
            Err(why) => PickAction {
                id: "branch.visit".into(),
                label: "Open branch in browser".into(),
                icon: "globe",
                tooltip: why.into(),
                run: Rc::new(|_, _| {}),
                disabled: Some(why.into()),
            },
        }];
        if let (Some((tab_id, number)), Some(kind)) = (self.current_branch_mr(), tab.forge.kind) {
            let title =
                tab.forge.by_ref.values().find(|m| m.number == number).map_or(String::new(), |m| m.title.clone());
            let r = mr_ref(kind, number);
            let w = this.clone();
            out.push(PickAction {
                id: "branch.openMr".into(),
                label: format!("Open {} {r}", mr_noun(kind)).into(),
                icon: "git-pull-request",
                tooltip: format!("Show {} {r} ({title}) in GitVolt", mr_name(kind).to_lowercase()).into(),
                run: Rc::new(move |_, cx| {
                    w.update(cx, |v, cx| v.forge_open_mr(tab_id, number, cx)).ok();
                }),
                disabled: None,
            });
        }
        out
    }

    /// The Repository menu's open group: the file manager, an editor, each remote's page in the browser.
    pub(crate) fn repo_open_rows(&self, this: &WeakEntity<GitVolt>) -> Vec<MenuRow> {
        let Some(tab) = self.tabs.get(self.active) else { return Vec::new() };
        let folder = FolderTarget { repo: tab.id, worktree: tab.worktree.clone(), path: None };
        let (w, f) = (this.clone(), folder.clone());
        let mut rows = vec![
            MenuRow::action(
                "repoMenu.openFolder",
                "Open in file manager",
                "folder-open",
                "Open the tab's worktree directory in the file manager",
                move |_, cx| {
                    let f = f.clone();
                    w.update(cx, |v, cx| v.open_folder(f, None, cx)).ok();
                },
            )
            .disabled_if(self.not_here(tab.id)),
            self.open_in_editor(Some(tab), "repoMenu.openEditor", "the tab's worktree directory", folder, this),
        ];
        let pages = remote_pages(tab, &self.profile["hostOverrides"]);
        for p in &pages {
            let w = this.clone();
            let url = p.url.clone();
            rows.push(MenuRow::action(
                format!("repoMenu.visit:{}", p.remote),
                open_remote_label(&p.remote, p.forge, pages.len() > 1),
                "globe",
                format!("Open the project page on {} in the browser ({})", p.forge, p.url),
                move |_, cx| {
                    let url = url.clone();
                    w.update(cx, |v, _| v.forge_open_url(url)).ok();
                },
            ));
        }
        rows
    }

    /// The active tab's remotes with a page (`repo.visitRemote`'s `when`).
    pub(crate) fn remote_pages_now(&self) -> Vec<RemotePage> {
        self.tabs.get(self.active).map_or(Vec::new(), |t| remote_pages(t, &self.profile["hostOverrides"]))
    }

    /// The current branch's page, when it has one (`repo.visitBranch`).
    pub(crate) fn branch_url_now(&self) -> Option<String> {
        let tab = self.tabs.get(self.active)?;
        branch_page(tab, &self.profile["hostOverrides"])?.ok().map(|(url, ..)| url)
    }

    /// `repo.visitRemote`: one remote's page at once; several, the palette lists them.
    pub(crate) fn visit_remote(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pages = self.remote_pages_now();
        match pages.as_slice() {
            [] => {}
            [one] => self.forge_open_url(one.url.clone()),
            many => {
                let weak = cx.weak_entity();
                let entries = many
                    .iter()
                    .map(|p| {
                        let (w, url) = (weak.clone(), p.url.clone());
                        Entry {
                            group: PaletteGroup::Choice,
                            label: open_remote_label(&p.remote, p.forge, true).into(),
                            detail: Some(p.url.clone().into()),
                            run: Rc::new(move |_, cx| {
                                let url = url.clone();
                                w.update(cx, |v, _| v.forge_open_url(url)).ok();
                            }),
                            alt: None,
                        }
                    })
                    .collect();
                self.choose(
                    Choices { title: "Remotes".into(), placeholder: "Open a remote in its forge".into(), entries },
                    window,
                    cx,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn a_remote_label_names_it() {
        assert_eq!(open_remote_label("origin", "GitLab", true), "Open 'origin' in GitLab");
        assert_eq!(open_remote_label("origin", "GitLab", false), "Open in GitLab");
    }

    /// origin on GitLab, a mirror on an unknown host, upstream on GitHub; HEAD on `feat/x`, tracking `upstream`.
    fn fixture(t: &mut Tab, upstream: Option<&str>) {
        t.info = serde_json::json!({ "remotes": [
            { "name": "origin", "host": "gitlab.example.com", "hostKind": "gitlab", "path": "acme/shop" },
            { "name": "mirror", "host": "git.example.org", "hostKind": "generic", "path": "shop" },
            { "name": "upstream", "host": "github.com", "hostKind": "github", "path": "acme/shop" },
        ] });
        // HEAD on `feat/x` as a queued checkout says it is.
        t.head_moves = vec![(1, t.worktree.clone(), Some(Some("feat/x".into())), None)];
        t.sidebar = Rc::new(serde_json::json!({ "locals": [
            { "name": "feat/x", "fullName": "refs/heads/feat/x", "target": "a", "upstream": upstream, "isHead": true }
        ], "remotes": [] }));
    }

    #[gpui::test]
    fn visit_rows_open_the_forge_links_pages(cx: &mut TestAppContext) {
        use crate::ui::menu::labels;
        let (window, mut cx, _runtime) = crate::app::tests::with_rows(cx, 1);
        window
            .update(&mut cx, |v, _, cx| {
                let weak = cx.weak_entity();
                fixture(&mut v.tabs[0], Some("refs/remotes/origin/feat/x"));
                let pages = v.remote_pages_now();
                assert_eq!(
                    pages.iter().map(|p| (p.remote.as_str(), p.url.as_str())).collect::<Vec<_>>(),
                    [("origin", "https://gitlab.example.com/acme/shop"), ("upstream", "https://github.com/acme/shop")],
                    "a generic host has no page"
                );
                assert_eq!(v.branch_url_now().as_deref(), Some("https://gitlab.example.com/acme/shop/-/tree/feat/x"));

                // The Repository menu: the worktrees, a separator, then the open group.
                let menu = crate::app::repo_menu(v, &weak);
                let shown = labels(&menu);
                let at = shown.iter().position(|l| l == "Open in file manager").expect("Open in file manager");
                assert_eq!(
                    shown[at..],
                    [
                        "Open in file manager".to_string(),
                        "Open in editor [Still looking for the installed editors]".into(),
                        "Open 'origin' in GitLab".into(),
                        "Open 'upstream' in GitHub".into(),
                    ]
                );
                assert!(at == 0 || matches!(menu[at - 1], MenuRow::Separator), "after a separator");

                // The branch picker's rows: Visit branch; Open MR !12 once the branch has one.
                let rows = |v: &GitVolt| {
                    v.branch_actions(&weak)
                        .iter()
                        .map(|a| (a.label.to_string(), a.disabled.as_ref().map(|d| d.to_string())))
                        .collect::<Vec<_>>()
                };
                assert_eq!(rows(v), [("Open branch in GitLab".to_string(), None)]);
                let mr: gitvolt_core::forge::types::ForgeMr = serde_json::from_value(serde_json::json!({
                    "number": 12, "title": "Login form", "state": "open", "sourceBranch": "feat/x", "targetBranch": "main",
                    "sourceProject": "acme/shop", "targetProject": "acme/shop",
                    "author": {"id": 1, "username": "ada", "name": "Ada", "avatarUrl": null, "email": null, "webUrl": ""},
                    "webUrl": "", "updatedAt": 0, "createdAt": 0, "labels": [], "labelColors": {}, "headSha": null,
                    "review": {"decision": "none", "approvals": 0, "approvalsRequired": null, "reviews": []},
                    "pipeline": null, "conflicts": null, "stacked": false,
                }))
                .unwrap_or_else(|e| panic!("an MR fixture: {e}"));
                v.tabs[0].forge.kind = Some(gitvolt_core::forge::ForgeKind::GitLab);
                Rc::make_mut(&mut v.tabs[0].forge.by_ref).insert("refs/remotes/origin/feat/x".into(), mr);
                assert_eq!(
                    rows(v).into_iter().map(|r| r.0).collect::<Vec<_>>(),
                    ["Open branch in GitLab", "Open MR !12"]
                );

                // No upstream, or one on a host with no page: greyed, saying why.
                fixture(&mut v.tabs[0], None);
                assert_eq!(rows(v)[0], ("Open branch in browser".to_string(), Some(NO_UPSTREAM.to_string())));
                assert_eq!(v.branch_url_now(), None);
                fixture(&mut v.tabs[0], Some("refs/remotes/mirror/feat/x"));
                assert_eq!(rows(v)[0].1.as_deref(), Some(NO_FORGE));
            })
            .unwrap();
    }

    #[test]
    fn the_palette_has_the_open_and_visit_commands() {
        for (id, label) in [
            ("repo.openFolder", "Open repository in file manager"),
            ("repo.openEditor", "Open repository in editor"),
            ("repo.visitRemote", "Open repository on its forge…"),
            ("repo.visitBranch", "Open branch on its forge"),
            ("forge.openMr", "Open MR/PR for the current branch"),
        ] {
            assert_eq!(crate::commands::get(id).map(|c| c.label.to_string()).as_deref(), Some(label), "{id}");
        }
    }
}
