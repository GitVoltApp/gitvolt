//! A folder's "Open in…" (`openFolderWith`, `openInEditorRow`): the worktree, a submodule or a
//! file-list folder in the file manager or in an editor that opens folders (the core's `OpenFolder`).

use super::{Opener, default_opener};
use crate::app::GitVolt;
use crate::ui::menu::MenuRow;
use gitvolt_core::api::Request;
use gpui::*;
use std::rc::Rc;

/// The file manager's opener id.
pub(crate) const FILE_MANAGER: &str = "file-manager";

/// Why "Open in editor" is greyed when the openers are listed but none opens a folder.
pub(crate) const NO_FOLDER_EDITOR: &str = "No editor that opens folders was found on this machine";

/// What a folder opener opens: `path` (repository-relative) in tab `repo`'s worktree `worktree`,
/// or the worktree itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FolderTarget {
    pub(crate) repo: u32,
    pub(crate) worktree: String,
    pub(crate) path: Option<String>,
}

/// The editors that open a folder, in the core's order.
pub(crate) fn folder_editors(list: &[Opener]) -> Vec<Opener> {
    list.iter().filter(|o| o.kind == "editor" && o.folders).cloned().collect()
}

pub(crate) fn folder_request(folder: &FolderTarget, opener: &str) -> Request {
    Request::OpenFolder {
        repo: crate::app::core_repo(folder.repo),
        worktree: folder.worktree.clone(),
        path: folder.path.clone(),
        opener: opener.to_string(),
        activation: None,
    }
}

/// "Open in editor", beside a folder's "Open in file manager": the one editor as a plain row,
/// several as a submenu on the default, or greyed with why there's none (`what`: the folder, for
/// the tooltips).
pub(crate) fn open_in_editor_row(
    list: Option<&[Opener]>,
    error: Option<&str>,
    last: Option<&str>,
    id: &str,
    what: &str,
    folder: FolderTarget,
    this: &WeakEntity<GitVolt>,
) -> MenuRow {
    let status =
        |why: String| MenuRow::action(id.to_string(), "Open in editor", "code", why.clone(), |_, _| {}).disabled(why);
    let Some(list) = list else {
        return status(match error {
            Some(e) => format!("Couldn't list editors: {e}"),
            None => "Still looking for the installed editors".into(),
        });
    };
    let row = |o: &Opener, id: String, glyph: &'static str| {
        let (weak, folder, opener) = (this.clone(), folder.clone(), o.clone());
        MenuRow::action(id, format!("Open in {}", o.name), glyph, format!("Open {what} in {}", o.name), move |_, cx| {
            let (f, o) = (folder.clone(), opener.clone());
            weak.update(cx, |v, cx| v.open_folder(f, Some(o), cx)).ok();
        })
    };
    match folder_editors(list).as_slice() {
        [] => status(NO_FOLDER_EDITOR.into()),
        [one] => row(one, id.to_string(), "code"),
        many => MenuRow::Submenu {
            id: id.to_string().into(),
            label: "Open in editor".into(),
            icon: "code",
            tooltip: format!("Open {what} in an editor").into(),
            rows: Rc::new(many.iter().map(|o| row(o, format!("opener.{}", o.id), "file-code")).collect()),
            initial: default_opener(many, last).map(|o| format!("opener.{}", o.id).into()),
        },
    }
}

impl GitVolt {
    /// Opens `folder` in `opener` (the file manager when none); an editor is remembered as the
    /// default, as a file's is. A failure shows as a toast.
    pub(crate) fn open_folder(&mut self, folder: FolderTarget, opener: Option<Opener>, cx: &mut Context<Self>) {
        if let Some(why) = self.not_here(folder.repo) {
            return self.show_toast(why, cx);
        }
        if let Some(o) = opener.as_ref().filter(|o| o.kind == "editor") {
            self.last_opener = Some(o.id.clone());
            self.prefs["openIn"] = serde_json::json!(o.id);
            self.save_layout();
        }
        let request = folder_request(&folder, opener.as_ref().map_or(FILE_MANAGER, |o| o.id.as_str()));
        if cfg!(test) {
            return;
        }
        self.dispatch_open(request, cx);
    }

    /// The tab's worktree in the default editor that opens folders (`repo.openEditor`).
    pub(crate) fn open_repo_in_editor(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let folder = FolderTarget { repo: tab.id, worktree: tab.worktree.clone(), path: None };
        if let Some(why) = self.not_here(tab.id) {
            return self.show_toast(why, cx);
        }
        let Some(list) = tab.open_in.openers.clone() else {
            let why = match &tab.open_in.error {
                Some(e) => format!("Couldn't list editors: {e}"),
                None => "Still looking for the installed editors".into(),
            };
            return self.show_toast(why, cx);
        };
        let editors = folder_editors(&list);
        match default_opener(&editors, self.default_opener_id().as_deref()).cloned() {
            Some(o) => self.open_folder(folder, Some(o), cx),
            None => self.show_toast(NO_FOLDER_EDITOR, cx),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    fn opener(id: &str, kind: &str, folders: bool) -> Opener {
        Opener { id: id.into(), name: id.to_uppercase(), kind: kind.into(), folders }
    }

    #[test]
    fn only_editors_that_open_folders_are_offered() {
        let list = [
            opener("gedit", "editor", false),
            opener("zed", "editor", true),
            opener("default-app", "defaultApp", false),
            opener("files", "fileManager", true),
        ];
        assert_eq!(folder_editors(&list).iter().map(|o| o.id.as_str()).collect::<Vec<_>>(), ["zed"]);
    }

    #[test]
    fn a_folder_opens_with_its_worktree_and_relative_path() {
        let folder = FolderTarget { repo: 1, worktree: "/w".into(), path: Some("vendor/lib".into()) };
        let Request::OpenFolder { worktree, path, opener, .. } = folder_request(&folder, "zed") else {
            panic!("an OpenFolder")
        };
        assert_eq!((worktree.as_str(), path.as_deref(), opener.as_str()), ("/w", Some("vendor/lib"), "zed"));
        let root = FolderTarget { path: None, ..folder };
        let Request::OpenFolder { path, opener, .. } = folder_request(&root, FILE_MANAGER) else { panic!() };
        assert_eq!((path, opener.as_str()), (None, "file-manager"));
    }

    /// The click's activation token rides on the request, for the core to hand the app it starts.
    #[test]
    fn the_activation_token_rides_on_the_open() {
        let folder = FolderTarget { repo: 1, worktree: "/w".into(), path: None };
        let token = || Some(gitvolt_core::redact::Secret::new("click-token"));
        let Request::OpenFolder { activation, .. } =
            crate::open_in::with_activation(folder_request(&folder, "zed"), token())
        else {
            panic!("an OpenFolder")
        };
        assert_eq!(activation, token());
        let Request::OpenFolder { activation, .. } = folder_request(&folder, "zed") else { panic!() };
        assert_eq!(activation, None, "none until the click's is asked for");
    }

    #[gpui::test]
    fn open_in_editor_sits_beside_each_open_in_file_manager(cx: &mut TestAppContext) {
        use crate::ui::menu::{action, labels};
        let (window, mut cx, _runtime) = crate::app::tests::with_rows(cx, 1);
        window
            .update(&mut cx, |v, _, cx| {
                let weak = cx.weak_entity();
                let beside = |rows: &[MenuRow], manager: &str, editor: &str| {
                    let ids: Vec<&str> = rows
                        .iter()
                        .filter_map(|r| match r {
                            MenuRow::Action(a) => Some(a.id.as_ref()),
                            MenuRow::Submenu { id, .. } => Some(id.as_ref()),
                            _ => None,
                        })
                        .collect();
                    let at = ids.iter().position(|i| *i == manager).expect(manager);
                    assert_eq!(ids.get(at + 1), Some(&editor), "{editor} right after {manager}");
                };
                let wt = v.worktree_rows("/r/wt", None, None, &weak);
                beside(&wt, "sidebar.openFolder", "sidebar.openEditor");
                assert!(labels(&wt).contains(&"Open in editor [Still looking for the installed editors]".to_string()));

                v.tabs[0].open_in.openers = Some(Rc::new(vec![
                    opener("zed", "editor", true),
                    opener("gedit", "editor", false),
                    opener("files", "fileManager", true),
                ]));
                let wt = v.worktree_rows("/r/wt", None, None, &weak);
                let one = action(&wt, "sidebar.openEditor").expect("one editor: a plain row");
                assert_eq!(
                    (one.label.to_string(), one.tooltip.to_string()),
                    ("Open in ZED".to_string(), "Open the worktree's directory in ZED".to_string())
                );
                let tab = v.tab_rows(0, &weak);
                beside(&tab, "tab.openFolder", "tab.openEditor");
                let sub = v.sidebar_submodule_rows("lib/vendored", "newCommits", None, &"a1".repeat(20), &weak);
                beside(&sub, "sidebar.submodule.reveal", "sidebar.submodule.openEditor");
                assert_eq!(
                    action(&sub, "sidebar.submodule.openEditor").unwrap().tooltip.as_ref(),
                    "Open the submodule's directory in ZED"
                );
                // A file-list folder's Open in ▸: the editors that open folders, then the file manager.
                let folder = v.file_folder_rows("src", None, &weak);
                let Some(MenuRow::Submenu { rows, initial, .. }) =
                    folder.iter().find(|r| matches!(r, MenuRow::Submenu { id, .. } if id.as_ref() == "folder.openIn"))
                else {
                    panic!("Open in ▸")
                };
                assert_eq!(labels(rows), ["Open in ZED", "Show in FILES"]);
                assert_eq!(initial.as_ref().map(|i| i.to_string()).as_deref(), Some("opener.zed"));

                // Several: a submenu on the default.
                v.tabs[0].open_in.openers = Some(Rc::new(vec![
                    opener("zed", "editor", true),
                    opener("vscode", "editor", true),
                    opener("files", "fileManager", true),
                ]));
                let wt = v.worktree_rows("/r/wt", None, None, &weak);
                let Some(MenuRow::Submenu { rows, initial, .. }) =
                    wt.iter().find(|r| matches!(r, MenuRow::Submenu { id, .. } if id.as_ref() == "sidebar.openEditor"))
                else {
                    panic!("Open in editor ▸")
                };
                assert_eq!(labels(rows), ["Open in ZED", "Open in VSCODE"]);
                assert_eq!(initial.as_ref().map(|i| i.to_string()).as_deref(), Some("opener.vscode"));

                // None that opens a folder: greyed, saying so.
                v.tabs[0].open_in.openers =
                    Some(Rc::new(vec![opener("gedit", "editor", false), opener("files", "fileManager", true)]));
                let wt = v.worktree_rows("/r/wt", None, None, &weak);
                assert_eq!(
                    action(&wt, "sidebar.openEditor").unwrap().disabled.as_ref().map(|d| d.to_string()).as_deref(),
                    Some(NO_FOLDER_EDITOR)
                );
            })
            .unwrap();
    }

    #[gpui::test]
    fn picking_an_editor_for_a_folder_makes_it_the_default(cx: &mut TestAppContext) {
        let (window, mut cx, _runtime) = crate::app::tests::with_rows(cx, 1);
        window
            .update(&mut cx, |v, _, cx| {
                let folder = FolderTarget { repo: v.tabs[0].id, worktree: "/w".into(), path: None };
                v.open_folder(folder.clone(), Some(opener("files", "fileManager", true)), cx);
                assert_eq!(v.last_opener, None, "the file manager isn't the files' default");
                v.open_folder(folder, Some(opener("zed", "editor", true)), cx);
                assert_eq!(v.last_opener.as_deref(), Some("zed"));
                assert_eq!(v.prefs["openIn"], "zed");
            })
            .unwrap();
    }
}
