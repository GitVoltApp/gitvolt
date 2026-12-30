//! "Open in…" (`ui/src/openIn`): the diff toolbar's split button, and its menu of every opener.

use crate::app::{GitVolt, Tab, icon};
use crate::details::{FileChange, Origin};
use crate::theme;
use gitvolt_core::api::Request;
use gitvolt_core::redact::Secret;
use gpui::prelude::*;
use gpui::*;
use serde_json::Value;
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

pub(crate) mod folder;

const ROW_H: f32 = 26.;
const MENU_W: f32 = 220.;

/// One entry, as the core's `ListOpenersFor` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Opener {
    pub(crate) id: String,
    pub(crate) name: String,
    /// `editor`, `fileManager`, `chooser` or `defaultApp`.
    pub(crate) kind: String,
    /// It opens a folder too (an editor that opens one as a project, the file manager).
    pub(crate) folders: bool,
}

pub(crate) fn openers_of(v: &Value) -> Vec<Opener> {
    v.as_array()
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .map(|o| {
            let text = |k: &str| o[k].as_str().unwrap_or_default().to_string();
            Opener { id: text("id"), name: text("name"), kind: text("kind"), folders: o["folders"] == true }
        })
        .collect()
}

/// The last used, else VS Code, else the first editor, else the file manager, else "Other…". Never
/// the default app: it stays a menu row, since what it does depends on the file.
pub(crate) fn default_opener<'a>(list: &'a [Opener], last: Option<&str>) -> Option<&'a Opener> {
    let usable = || list.iter().filter(|o| o.kind != "defaultApp");
    usable()
        .find(|o| Some(o.id.as_str()) == last)
        .or_else(|| usable().find(|o| o.id == "vscode"))
        .or_else(|| usable().find(|o| o.kind == "editor"))
        .or_else(|| usable().find(|o| o.kind == "fileManager"))
        .or_else(|| usable().next())
}

pub(crate) fn is_html(path: &str) -> bool {
    let lower = path.to_lowercase();
    [".html", ".htm", ".xhtml"].iter().any(|e| lower.ends_with(e))
}

/// The extensions the core never opens in their default app, since the OS would run the file
/// (`openers::default_app::PROGRAM_EXTENSIONS`; keep the two lists the same).
const PROGRAM_EXTENSIONS: [&str; 41] = [
    "exe",
    "bat",
    "cmd",
    "com",
    "scr",
    "vbs",
    "vbe",
    "js",
    "jse",
    "wsf",
    "wsh",
    "hta",
    "msi",
    "msp",
    "cpl",
    "lnk",
    "url",
    "reg",
    "jar",
    "ps1",
    "psm1",
    "scf",
    "pif",
    "application",
    "appref-ms",
    "desktop",
    "sh",
    "bash",
    "zsh",
    "command",
    "tool",
    "terminal",
    "app",
    "appimage",
    "run",
    "fileloc",
    "inetloc",
    "webloc",
    "scpt",
    "applescript",
    "workflow",
];

/// Whether the OS would run `path` as a program, by its name (trailing dots and spaces dropped).
fn runs_as_program(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or_default().trim_end_matches(['.', ' ']);
    name.rsplit_once('.').is_some_and(|(_, ext)| PROGRAM_EXTENSIONS.contains(&ext.to_lowercase().as_str()))
}

pub(crate) fn opener_label(o: &Opener, path: &str) -> String {
    match o.kind.as_str() {
        "defaultApp" if is_html(path) => "Open in browser".into(),
        "defaultApp" => "Open in default app".into(),
        "chooser" => o.name.clone(),
        "fileManager" => format!("Show in {}", o.name),
        _ => format!("Open in {}", o.name),
    }
}

pub(crate) fn opener_icon(o: &Opener, path: &str) -> &'static str {
    match o.kind.as_str() {
        "defaultApp" if is_html(path) => "globe",
        "defaultApp" => "mouse-pointer-click",
        "chooser" => "app-window",
        "fileManager" => "folder-open",
        _ => "file-code",
    }
}

/// A submodule is a folder too: no default app row.
fn is_submodule(f: &FileChange) -> bool {
    f.old["kind"].as_str() == Some("submodule") || f.new["kind"].as_str() == Some("submodule")
}

/// The menu's rows, in the core's order, with a separator before what isn't an editor.
pub(crate) fn menu_rows(list: &[Opener], file: &FileChange) -> Vec<Option<Opener>> {
    let shown: Vec<&Opener> = list.iter().filter(|o| !(is_submodule(file) && o.kind == "defaultApp")).collect();
    let first_other = shown.iter().position(|o| o.kind != "editor").unwrap_or(0);
    let mut rows = Vec::with_capacity(shown.len() + 1);
    for (i, o) in shown.iter().enumerate() {
        if i == first_other && i > 0 {
            rows.push(None);
        }
        rows.push(Some((*o).clone()));
    }
    rows
}

pub(crate) fn row_disabled(o: &Opener, path: &str) -> bool {
    o.kind == "defaultApp" && runs_as_program(path)
}

/// Why the default app's row is disabled for such a file: the core's own refusal.
pub(crate) const RUNS_AS_PROGRAM: &str = "Runs as a program: open it in an editor, or use Other…";

/// Whether a row opens a stored version (a commit's), which is the file itself when it hasn't changed since and a
/// read-only copy when it has; a WIP list's opens the working-tree file.
pub(crate) fn opens_stored(file: &FileChange) -> bool {
    match &file.origin {
        Origin::Wip { .. } => false,
        Origin::Commit { .. } => {
            stored(if file.new["kind"].as_str() == Some("absent") { &file.old } else { &file.new })
        }
    }
}

/// A row's tooltip (`openerRows`); a disabled one's is why.
pub(crate) fn opener_tip(o: &Opener, path: &str, copy: bool) -> String {
    if row_disabled(o, path) {
        return RUNS_AS_PROGRAM.into();
    }
    let what = if copy { "this version (the file, or a read-only copy if it has changed since)" } else { "the file" };
    match o.kind.as_str() {
        "fileManager" => format!("Show the file's directory in {}", o.name),
        // A copy is a temporary file: the app it opens in may not say so.
        "defaultApp" => format!(
            "Open {} in {}{}",
            if copy { "this version" } else { "the file" },
            if is_html(path) { "the default browser" } else { "its default application" },
            if copy { ": the file itself, or a temporary read-only copy if it has changed since" } else { "" },
        ),
        "chooser" => format!("Choose another application to open {what} with"),
        _ => format!("Open {what} in {}", o.name),
    }
}

fn stored(side: &Value) -> bool {
    matches!(side["kind"].as_str(), Some("object" | "atCommit"))
}

/// The click's activation token (`App::request_activation_token`), for the app an open starts:
/// without one, GNOME on Wayland leaves that app behind GitVolt's window. Asked for while the
/// click is handled; a display server that hasn't answered in half a second gives none, so the
/// open never waits on it.
pub(crate) fn activation_token(cx: &App) -> impl Future<Output = Option<Secret>> + use<> {
    let token = cx.request_activation_token();
    let timeout = cx.background_executor().timer(Duration::from_millis(500));
    async move {
        match futures::future::select(token, std::pin::pin!(timeout)).await {
            futures::future::Either::Left((Ok(Some(token)), _)) => Some(Secret::new(token.as_str())),
            _ => None,
        }
    }
}

/// `request` (an `OpenIn` or `OpenFolder`) with the click's activation token.
pub(crate) fn with_activation(mut request: Request, token: Option<Secret>) -> Request {
    if let Request::OpenIn { activation, .. } | Request::OpenFolder { activation, .. } = &mut request {
        *activation = token;
    }
    request
}

/// What needs a remote repository's files on this machine (an editor, the file manager, the default app) says instead.
pub(crate) const NOT_HERE: &str = "This repository is on another machine: its files can't be opened here";

impl GitVolt {
    /// Why tab `tab` can't open its files with this machine's programs: it's on another machine (`Tab::remote`), connected
    /// or not.
    pub(crate) fn not_here(&self, tab: u32) -> Option<&'static str> {
        let tab = self.tabs.iter().find(|t| t.id == tab)?;
        (tab.remote.is_some() || tab.reconnect.is_some()).then_some(NOT_HERE)
    }

    /// Dispatches an open (`OpenIn`, `OpenFolder`) with the click's activation token, asked for
    /// now; a failure shows as a toast.
    pub(crate) fn dispatch_open(&self, request: Request, cx: &mut Context<Self>) {
        let token = activation_token(cx);
        let (api, rt) = (self.api.clone(), self.rt.clone());
        cx.spawn(async move |this, cx| {
            let request = with_activation(request, token.await);
            let failure = match rt.spawn(async move { api.dispatch(request).await }).await {
                Ok(Ok(_)) => None,
                Ok(Err(e)) => Some(e.message),
                Err(e) => Some(e.to_string()),
            };
            if let Some(failure) = failure {
                this.update(cx, |this, cx| this.show_toast(failure, cx)).ok();
            }
        })
        .detach();
    }
}

/// The version it opens: in a WIP list the working-tree file, which is what gets edited, or if it's
/// gone the list's stored one; elsewhere the version shown, the new side or a deleted file's old one.
fn open_request(repo: u32, tab_worktree: &str, file: &FileChange, opener: &str) -> Result<Request, serde_json::Error> {
    let (worktree, source, fallback) = match &file.origin {
        Origin::Wip { worktree, .. } => (
            worktree.clone(),
            serde_json::json!({ "kind": "worktree", "worktree": worktree }),
            [&file.new, &file.old].into_iter().find(|s| stored(s)).cloned(),
        ),
        Origin::Commit { .. } => {
            let side = if file.new["kind"].as_str() == Some("absent") { &file.old } else { &file.new };
            (tab_worktree.to_string(), side.clone(), None)
        }
    };
    Ok(Request::OpenIn {
        repo: crate::app::core_repo(repo),
        worktree,
        path: file.path.to_string(),
        line: None,
        opener: opener.to_string(),
        source: Some(serde_json::from_value(source)?),
        fallback: fallback.map(serde_json::from_value).transpose()?,
        activation: None,
    })
}

/// One side of a diff, for "Open old/new in browser" or "Play in the system player": the version shown on that side (a
/// WIP list's new side is the working-tree file), opened by `opener` (the system's default app), a stored version as a
/// read-only copy in the open cache, as Open in… does. `None`: that side has no file.
fn side_request(
    repo: u32,
    tab_worktree: &str,
    file: &FileChange,
    opener: &str,
    old: bool,
) -> Option<Result<Request, serde_json::Error>> {
    let side = if old { &file.old } else { &file.new };
    if side.is_null() || side["kind"].as_str() == Some("absent") {
        return None;
    }
    if !old {
        return Some(open_request(repo, tab_worktree, file, opener));
    }
    let worktree = match &file.origin {
        Origin::Wip { worktree, .. } => worktree.clone(),
        Origin::Commit { .. } => tab_worktree.to_string(),
    };
    let path = file.old_path.as_deref().map_or_else(|| file.path.to_string(), str::to_string);
    Some(serde_json::from_value(side.clone()).map(|source| Request::OpenIn {
        repo: crate::app::core_repo(repo),
        worktree,
        path,
        line: None,
        opener: opener.to_string(),
        source: Some(source),
        fallback: None,
        activation: None,
    }))
}

/// The revision a stored side of a page reads its relative files from (web: the side's `PageSource` commit): the commit
/// it's at; a commit's old side its parent (a merge's picked one), a compare's its from; a WIP list's the working tree, as the web's.
/// `None`: a working-tree side, which opens in place among its files, or a revision this tab can't tell.
pub(crate) fn page_revision(tab: &Tab, file: &FileChange, old: bool) -> Option<gitvolt_core::payload::BlobSource> {
    use gitvolt_core::payload::BlobSource;
    let side = if old { &file.old } else { &file.new };
    let at = |c: &str| (!c.is_empty()).then(|| BlobSource::AtCommit { commit: c.to_string() });
    match side["kind"].as_str() {
        Some("atCommit") => return at(side["commit"].as_str().unwrap_or_default()),
        Some("object") => {}
        _ => return None,
    }
    match &file.origin {
        Origin::Wip { worktree, .. } => Some(BlobSource::Worktree { worktree: worktree.clone() }),
        Origin::Commit { id } if id.is_empty() => match (&tab.compare, old) {
            (Some(c), true) => at(&c.from),
            (Some(crate::selection::Compare { to: crate::selection::CompareTo::Commit(to), .. }), false) => at(to),
            (Some(crate::selection::Compare { to: crate::selection::CompareTo::Worktree(w), .. }), false) => {
                Some(BlobSource::Worktree { worktree: w.clone() })
            }
            (None, _) => None,
        },
        Origin::Commit { id } if !old => at(id),
        Origin::Commit { id } => at(&tab.old_commit_of(id)?),
    }
}

/// The opener a side opens in its own app with (a page in the browser, a video in the player): the system's default
/// app, else its Open With chooser, the web's only one (the decisions doc's "Better than the web UI, on purpose").
fn browser_opener(list: &[Opener]) -> Option<&Opener> {
    list.iter().find(|o| o.kind == "defaultApp").or_else(|| list.iter().find(|o| o.kind == "chooser"))
}

/// A tab's button: its openers, once listed, and its menu.
#[derive(Default)]
pub(crate) struct OpenIn {
    pub(crate) openers: Option<Rc<Vec<Opener>>>,
    /// Why the first listing failed: the menus say so in place of "Looking for editors…".
    pub(crate) error: Option<String>,
    /// The menu is open, on this row.
    pub(crate) menu: Option<usize>,
    /// The window's size when the open menu was first drawn.
    viewport: Option<Size<Pixels>>,
    toggle: Rc<Cell<Bounds<Pixels>>>,
}

impl GitVolt {
    /// `configuredOpenerId`, else the last used: the repository's own editor over the profile's.
    pub(crate) fn default_opener_id(&self) -> Option<String> {
        let path = self.tabs.get(self.active).map(|t| t.settings_key());
        let repo = path.map(|p| &self.profile["repos"][p.as_str()]["editor"]).filter(|c| !c.is_null());
        let choice = repo.unwrap_or(&self.profile["editor"]);
        match choice["kind"].as_str() {
            Some("custom") => Some("custom".to_string()),
            Some(_) => choice["id"].as_str().map(str::to_string),
            None => self.last_opener.clone(),
        }
    }

    /// Asks the core for the openers: when a tab opens, and again as its menu opens.
    pub(crate) fn list_openers(&mut self, repo: u32, cx: &mut Context<Self>) {
        // A remote repository's tab lists none: its menus say why instead.
        if let Some(why) = self.not_here(repo)
            && let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo)
        {
            (tab.open_in.openers, tab.open_in.error) = (None, Some(why.into()));
            return;
        }
        if cfg!(test) {
            return;
        }
        let api = self.api.clone();
        let read = self
            .rt
            .spawn(async move { api.dispatch(Request::ListOpenersFor { repo: crate::app::core_repo(repo) }).await });
        cx.spawn(async move |this, cx| {
            let answer = read.await;
            this.update(cx, |this, cx| {
                let Some(tab) = this.tabs.iter_mut().find(|t| t.id == repo) else { return };
                match answer {
                    Ok(Ok(v)) => (tab.open_in.openers, tab.open_in.error) = (Some(Rc::new(openers_of(&v))), None),
                    Ok(Err(e)) => tab.open_in.error = Some(e.message),
                    Err(e) => tab.open_in.error = Some(e.to_string()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Opens the open file with `opener`, remembered as the default (not the default app).
    fn open_with(&mut self, opener: Opener, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        tab.open_in.menu = None;
        let Some(diff) = tab.diff.as_ref() else { return };
        // The cursor on the diff's first change, when the new side is text (`DiffPanel`'s `openInLine`).
        let line =
            diff.data.as_ref().filter(|_| diff.file.new["kind"] != "absent").and_then(|d| d.first_changed_line());
        let file = diff.file.clone();
        self.open_file_at(opener, file, line, cx);
    }

    /// One side in the system's default app (`side_request`): "Open old/new in browser" on an HTML diff, a page this build
    /// doesn't draw; "Play in the system player" on a video, which it can't play.
    pub(crate) fn open_side_in_default_app(&mut self, old: bool, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        if let Some(why) = self.not_here(tab.id) {
            return self.show_toast(why, cx);
        }
        let Some(file) = tab.diff.as_ref().map(|d| d.file.clone()) else { return };
        let Some(opener) = tab.open_in.openers.as_deref().and_then(|l| browser_opener(l)).cloned() else {
            return self.show_toast("There's no app to open it with", cx);
        };
        let request = match side_request(tab.id, &tab.worktree, &file, &opener.id, old) {
            Some(Ok(r)) => r,
            Some(Err(e)) => return self.show_toast(format!("Couldn't open {}: {e}", file.path), cx),
            None => return,
        };
        if cfg!(test) {
            return;
        }
        // A stored page takes the files it uses along, beside its copy (`page_export`).
        let page = match &request {
            Request::OpenIn { path, source: Some(source), repo, .. } if is_html(path) => {
                let key = crate::page_export::copy_key(source);
                let revision = page_revision(tab, &file, old);
                key.zip(revision)
                    .zip(crate::page_export::open_cache())
                    .map(|((key, revision), cache)| (*repo, path.clone(), source.clone(), revision, cache, key))
            }
            _ => None,
        };
        let token = activation_token(cx);
        let (api, rt) = (self.api.clone(), self.rt.clone());
        cx.spawn(async move |this, cx| {
            let request = with_activation(request, token.await);
            let done = rt.spawn(async move {
                if let Some((repo, path, source, revision, cache, key)) = page
                    && let Ok(gitvolt_core::api::Reply::Bytes(html)) =
                        api.call(Request::BlobBytes { repo, path: path.clone(), side: source }).await
                {
                    crate::page_export::export_assets(
                        &api,
                        repo,
                        &path,
                        &String::from_utf8_lossy(&html),
                        &revision,
                        &cache,
                        &key,
                    )
                    .await;
                }
                api.dispatch(request).await
            });
            let failure = match done.await {
                Ok(Ok(_)) => None,
                Ok(Err(e)) => Some(e.message),
                Err(e) => Some(e.to_string()),
            };
            if let Some(failure) = failure {
                this.update(cx, |this, cx| this.show_toast(failure, cx)).ok();
            }
        })
        .detach();
    }

    /// Opens `file`, of the active tab's lists, with `opener`.
    pub(crate) fn open_file_with(&mut self, opener: Opener, file: FileChange, cx: &mut Context<Self>) {
        self.open_file_at(opener, file, None, cx);
    }

    /// `open_file_with`, the cursor on `line` (1-based).
    fn open_file_at(&mut self, opener: Opener, file: FileChange, at: Option<u32>, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        if let Some(why) = self.not_here(tab.id) {
            return self.show_toast(why, cx);
        }
        if opener.kind != "defaultApp" {
            self.last_opener = Some(opener.id.clone());
            // The web's `gitvolt.openIn.v1`: the default next run too.
            self.prefs["openIn"] = serde_json::json!(opener.id);
            self.save_layout();
        }
        let tab = &self.tabs[self.active];
        cx.notify();
        let mut request = match open_request(tab.id, &tab.worktree, &file, &opener.id) {
            Ok(r) => r,
            Err(e) => return self.show_toast(format!("Couldn't open {}: {e}", file.path), cx),
        };
        if let Request::OpenIn { line, .. } = &mut request {
            *line = at;
        }
        if cfg!(test) {
            return;
        }
        self.dispatch_open(request, cx);
    }

    fn open_in_menu_rows(&self) -> Option<(Vec<Option<Opener>>, String)> {
        let tab = self.tabs.get(self.active)?;
        let file = &tab.diff.as_ref()?.file;
        Some((menu_rows(tab.open_in.openers.as_ref()?, file), file.path.to_string()))
    }

    /// The toggle, or ↓ on it: the menu opens on the default opener. Pressed again it closes.
    pub(crate) fn toggle_open_in(&mut self, cx: &mut Context<Self>) {
        let Some((rows, _)) = self.open_in_menu_rows() else { return };
        let last = self.default_opener_id();
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        if tab.open_in.menu.take().is_none() {
            let list = tab.open_in.openers.clone().unwrap_or_default();
            let current = default_opener(&list, last.as_deref()).cloned();
            tab.open_in.menu =
                Some(rows.iter().position(|r| *r == current).or(rows.iter().position(Option::is_some)).unwrap_or(0));
            let repo = tab.id;
            self.list_openers(repo, cx);
        }
        cx.notify();
    }

    /// ↑ / ↓ while the menu's open, past the separator.
    pub(crate) fn step_open_in(&mut self, down: bool, cx: &mut Context<Self>) {
        let Some((rows, path)) = self.open_in_menu_rows() else { return };
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let Some(at) = tab.open_in.menu else { return };
        let count = rows.len();
        let mut next = at;
        for _ in 0..count {
            next = if down { (next + 1) % count } else { (next + count - 1) % count };
            if rows[next].as_ref().is_some_and(|o| !row_disabled(o, &path)) {
                break;
            }
        }
        tab.open_in.menu = Some(next);
        cx.notify();
    }

    /// Home / End while the menu's open: its first or last row that can be picked. Whether a menu was open.
    pub(crate) fn edge_open_in(&mut self, end: bool, cx: &mut Context<Self>) -> bool {
        if self.tabs.get(self.active).is_none_or(|t| t.open_in.menu.is_none()) {
            return false;
        }
        let Some((rows, path)) = self.open_in_menu_rows() else { return true };
        let usable = |i: &usize| rows[*i].as_ref().is_some_and(|o| !row_disabled(o, &path));
        let at = if end { (0..rows.len()).rev().find(usable) } else { (0..rows.len()).find(usable) };
        if let (Some(at), Some(tab)) = (at, self.tabs.get_mut(self.active)) {
            tab.open_in.menu = Some(at);
            cx.notify();
        }
        true
    }

    /// A resize closes the menu (web: `ContextMenu`'s), as the app's other menus: where it was put is no longer under its
    /// toggle. Seen as the frame draws.
    pub(crate) fn close_open_in_on_resize(&mut self, viewport: Size<Pixels>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        if tab.open_in.menu.is_none() {
            tab.open_in.viewport = None;
        } else if tab.open_in.viewport.replace(viewport).is_some_and(|was| was != viewport) {
            tab.open_in.menu = None;
            tab.open_in.viewport = None;
        }
    }

    /// Enter on the menu's row. Whether a menu was open.
    pub(crate) fn activate_open_in(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(at) = self.tabs.get(self.active).and_then(|t| t.open_in.menu) else { return false };
        if let Some((rows, path)) = self.open_in_menu_rows()
            && let Some(Some(o)) = rows.get(at)
            && !row_disabled(o, &path)
        {
            self.open_with(o.clone(), cx);
        }
        true
    }

    pub(crate) fn close_open_in(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(tab) = self.tabs.get_mut(self.active) else { return false };
        let open = tab.open_in.menu.take().is_some();
        if open {
            cx.notify();
        }
        open
    }
}

/// What an Open in ▸ list shows before it has openers: the error the listing failed with, or that it's looking
/// (`openInSubmenuRows`).
pub(crate) fn openers_status(id: &str, error: Option<&str>) -> crate::ui::menu::MenuRow {
    let (row, label, glyph, why) = match error {
        Some(NOT_HERE) => ("openers.remote", "Not on this machine".to_string(), "circle-alert", NOT_HERE.to_string()),
        Some(e) => (
            "openers.error",
            "Couldn't list editors".to_string(),
            "circle-alert",
            format!("Couldn't list editors: {e}"),
        ),
        None => (
            id,
            "Looking for editors…".to_string(),
            "loader-circle",
            "Still looking for the installed editors".to_string(),
        ),
    };
    crate::ui::menu::MenuRow::action(row.to_string(), label, glyph, why.clone(), |_, _| {}).disabled(why)
}

/// The split button: "Open in <default>" and the toggle of its menu. Nothing until the openers are
/// listed, or when none were found.
pub(crate) fn open_in_button(tab: &Tab, last: Option<&str>, cx: &mut Context<GitVolt>) -> Option<AnyElement> {
    let list = tab.open_in.openers.clone()?;
    let current = default_opener(&list, last)?.clone();
    let file = &tab.diff.as_ref()?.file;
    let path = file.path.to_string();
    let expanded = tab.open_in.menu.is_some();
    let anchor = tab.open_in.toggle.clone();
    let part = |id: &'static str| {
        div()
            .id(id)
            .cursor_pointer()
            .flex()
            .items_center()
            .gap(px(5.))
            .h_full()
            .text_color(theme::text_secondary())
            .hover(|d| d.bg(theme::hover_row()).text_color(theme::text_selected()))
    };
    let label = opener_label(&current, &path);
    let glyph = opener_icon(&current, &path);
    Some(
        div()
            .flex()
            .flex_none()
            .h(px(22.))
            .border_1()
            .border_color(theme::section_border())
            .rounded(px(4.))
            .overflow_hidden()
            .child(
                part("open-in-main")
                    .pl(px(6.))
                    .pr(px(8.))
                    .on_click(cx.listener(move |this, _, _, cx| this.open_with(current.clone(), cx)))
                    .child(icon(glyph, 14., theme::text_secondary()))
                    .child(label),
            )
            .child(
                part("open-in-toggle")
                    .relative()
                    .px(px(4.))
                    .border_l_1()
                    .border_color(theme::section_border())
                    .when(expanded, |d| d.bg(theme::hover_row()))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.toggle_open_in(cx);
                        }),
                    )
                    .child(icon("chevron-down", 12., theme::text_secondary()))
                    .child(
                        canvas(|_, _, _| {}, move |b, _, _, _| anchor.set(b)).absolute().top_0().left_0().size_full(),
                    ),
            )
            .into_any_element(),
    )
}

/// The menu, on top of everything, under its toggle.
pub(crate) fn open_in_menu(tab: &Tab, cx: &mut Context<GitVolt>) -> Option<impl IntoElement + use<>> {
    let at = tab.open_in.menu?;
    let list = tab.open_in.openers.clone()?;
    let file = &tab.diff.as_ref()?.file;
    let path = file.path.to_string();
    let anchor = tab.open_in.toggle.get();
    let rows = menu_rows(&list, file);
    let copy = opens_stored(file);
    let toggle = tab.open_in.toggle.clone();
    let mut menu = div()
        .id("open-in-menu")
        .flex()
        .flex_col()
        .min_w(px(MENU_W))
        .py(px(4.))
        .bg(theme::panel_bg1())
        .border_1()
        .border_color(theme::section_border())
        .rounded(px(6.))
        .shadow(vec![BoxShadow {
            color: theme::shadow_popup(),
            offset: point(px(0.), px(6.)),
            blur_radius: px(20.),
            spread_radius: px(0.),
            inset: false,
        }])
        .on_mouse_down_out(cx.listener(move |this, e: &MouseDownEvent, _, cx| {
            // A press on the toggle is the toggle's: it closes the menu itself.
            if !toggle.get().contains(&e.position) {
                this.close_open_in(cx);
            }
        }));
    for (i, row) in rows.into_iter().enumerate() {
        let Some(o) = row else {
            menu = menu.child(div().h(px(1.)).my(px(4.)).bg(theme::section_border()));
            continue;
        };
        let disabled = row_disabled(&o, &path);
        let active = at == i && !disabled;
        let glyph = opener_icon(&o, &path);
        let label = opener_label(&o, &path);
        let row_tip = opener_tip(&o, &path, copy);
        menu = menu.child(
            crate::ui::tooltip::tip(
                row_tip,
                div()
                    .id(("open-in-row", i))
                    .flex()
                    .flex_none()
                    .h(px(ROW_H))
                    .items_center()
                    .gap(px(8.))
                    .pl(px(10.))
                    .pr(px(8.))
                    .when(active, |d| d.bg(theme::selected_row()).text_color(theme::text_selected()))
                    .when(disabled, |d| d.text_color(theme::text_disabled()))
                    .when(!disabled, |d| {
                        d.on_mouse_move(cx.listener(move |this, _, _, cx| {
                            if let Some(tab) = this.tabs.get_mut(this.active)
                                && tab.open_in.menu != Some(i)
                            {
                                tab.open_in.menu = Some(i);
                                cx.notify();
                            }
                        }))
                        .on_click(cx.listener(move |this, _, _, cx| this.open_with(o.clone(), cx)))
                    })
                    .child(div().flex_none().opacity(0.85).child(icon(
                        glyph,
                        14.,
                        if active { theme::text_selected() } else { theme::text_normal() },
                    )))
                    .child(label),
            )
            .placement(crate::ui::tooltip::Placement::Right),
        );
    }
    let position = point(anchor.origin.x, anchor.origin.y + anchor.size.height);
    Some(deferred(anchored().position(position).snap_to_window_with_margin(px(4.)).child(menu)).with_priority(1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn a_failed_listing_says_so_where_the_editors_would_be() {
        let shown = |row: crate::ui::menu::MenuRow| match row {
            crate::ui::menu::MenuRow::Action(a) => (a.label.to_string(), a.disabled.map(|d| d.to_string())),
            _ => unreachable!(),
        };
        assert_eq!(
            shown(openers_status("open.loading", Some("no session bus"))),
            ("Couldn't list editors".into(), Some("Couldn't list editors: no session bus".into()))
        );
        assert_eq!(
            shown(openers_status("open.loading", None)),
            ("Looking for editors…".into(), Some("Still looking for the installed editors".into()))
        );
    }

    fn opener(id: &str, kind: &str) -> Opener {
        Opener { id: id.into(), name: id.to_uppercase(), kind: kind.into(), folders: false }
    }

    fn file(path: &str, origin: Origin, old: Value, new: Value) -> FileChange {
        FileChange {
            path: path.to_string().into(),
            old_path: None,
            status: 'M',
            additions: None,
            deletions: None,
            old,
            new,
            conflict: None,
            submodule: None,
            origin,
        }
    }

    fn all() -> Vec<Opener> {
        vec![
            opener("zed", "editor"),
            opener("vscode", "editor"),
            opener("default-app", "defaultApp"),
            opener("files", "fileManager"),
            opener("other", "chooser"),
        ]
    }

    #[test]
    fn the_default_is_the_last_used_then_vs_code_then_the_first_editor_and_never_the_default_app() {
        let list = all();
        assert_eq!(default_opener(&list, Some("zed")).unwrap().id, "zed");
        assert_eq!(default_opener(&list, None).unwrap().id, "vscode");
        assert_eq!(default_opener(&list, Some("gone")).unwrap().id, "vscode");
        assert_eq!(default_opener(&list, Some("default-app")).unwrap().id, "vscode");
        assert_eq!(default_opener(&list[2..], None).unwrap().id, "files");
        assert_eq!(default_opener(&list[..0], None), None);
    }

    #[test]
    fn each_side_of_a_page_opens_its_own_version_in_the_browser() {
        assert_eq!(browser_opener(&all()).unwrap().id, "default-app");
        assert_eq!(browser_opener(&all()[3..]).unwrap().id, "other", "the chooser without a default app");
        let old = serde_json::json!({ "kind": "object", "oid": "a".repeat(40) });
        let new = serde_json::json!({ "kind": "atCommit", "commit": "c".repeat(40) });
        let mut f = file("site/index.html", Origin::Commit { id: "c".into() }, old.clone(), new);
        f.old_path = Some("site/home.html".into());
        let Request::OpenIn { path, source, worktree, opener, .. } =
            side_request(1, "/w", &f, "default-app", true).unwrap().unwrap()
        else {
            panic!("an OpenIn")
        };
        assert_eq!(
            (path.as_str(), worktree.as_str(), opener.as_str()),
            ("site/home.html", "/w", "default-app"),
            "the old side by its old name"
        );
        assert_eq!(serde_json::to_value(source).unwrap(), old);
        let Request::OpenIn { path, .. } = side_request(1, "/w", &f, "default-app", false).unwrap().unwrap() else {
            panic!("an OpenIn")
        };
        assert_eq!(path, "site/index.html");
        let added = file(
            "new.html",
            Origin::Commit { id: "c".into() },
            serde_json::json!({ "kind": "absent" }),
            serde_json::json!({ "kind": "atCommit", "commit": "c".repeat(40) }),
        );
        assert!(side_request(1, "/w", &added, "default-app", true).is_none(), "an added page has no old side");
        assert!(is_html("A.HTM") && !is_html("a.md"));
    }

    #[test]
    fn labels_and_icons_say_what_each_does() {
        assert_eq!(opener_label(&opener("zed", "editor"), "a.rs"), "Open in ZED");
        assert_eq!(opener_label(&opener("files", "fileManager"), "a.rs"), "Show in FILES");
        assert_eq!(opener_label(&opener("other", "chooser"), "a.rs"), "OTHER");
        assert_eq!(opener_label(&opener("d", "defaultApp"), "a.rs"), "Open in default app");
        assert_eq!(opener_label(&opener("d", "defaultApp"), "a.HTML"), "Open in browser");
        assert_eq!(opener_icon(&opener("d", "defaultApp"), "a.html"), "globe");
        assert_eq!(opener_icon(&opener("zed", "editor"), "a.rs"), "file-code");
    }

    #[test]
    fn the_menu_has_a_separator_before_what_isnt_an_editor() {
        let plain = file("a.rs", Origin::Commit { id: "c".into() }, Value::Null, Value::Null);
        let rows = menu_rows(&all(), &plain);
        assert_eq!(
            rows.iter().map(|r| r.as_ref().map(|o| o.id.as_str())).collect::<Vec<_>>(),
            [Some("zed"), Some("vscode"), None, Some("default-app"), Some("files"), Some("other")]
        );
        let module =
            file("m", Origin::Commit { id: "c".into() }, serde_json::json!({ "kind": "submodule" }), Value::Null);
        assert!(
            !menu_rows(&all(), &module).iter().flatten().any(|o| o.kind == "defaultApp"),
            "a submodule has no default app"
        );
        assert_eq!(
            menu_rows(&all()[2..], &plain)[0].as_ref().unwrap().id,
            "default-app",
            "no editors: no separator first"
        );
    }

    #[test]
    fn a_file_the_os_would_run_has_no_default_app() {
        assert!(runs_as_program("dir/tool.SH"));
        assert!(runs_as_program("setup.exe. "));
        assert!(!runs_as_program("a.rs"));
        assert!(!runs_as_program("Makefile"));
        assert!(row_disabled(&opener("d", "defaultApp"), "x.exe"));
        assert!(!row_disabled(&opener("zed", "editor"), "x.exe"));
    }

    #[test]
    fn a_wip_file_opens_from_its_worktree_and_a_commits_as_the_version_shown() {
        let at = |c: &str| serde_json::json!({ "kind": "atCommit", "commit": c });
        let absent = serde_json::json!({ "kind": "absent" });
        let shown = |r: Request| match r {
            Request::OpenIn { worktree, opener, source, fallback, .. } => {
                serde_json::json!({ "worktree": worktree, "opener": opener, "source": source, "fallback": fallback })
            }
            _ => unreachable!(),
        };
        let commit = shown(
            open_request(1, "/tab", &file("a", Origin::Commit { id: "c".into() }, at("p"), at("c")), "zed").unwrap(),
        );
        assert_eq!(
            (commit["worktree"].as_str(), commit["source"]["commit"].as_str(), commit["opener"].as_str()),
            (Some("/tab"), Some("c"), Some("zed"))
        );
        assert!(commit["fallback"].is_null());
        let deleted = shown(
            open_request(1, "/tab", &file("a", Origin::Commit { id: "c".into() }, at("p"), absent.clone()), "zed")
                .unwrap(),
        );
        assert_eq!(deleted["source"]["commit"].as_str(), Some("p"), "a deleted file's old side");
        let wip = shown(
            open_request(
                1,
                "/tab",
                &file("a", Origin::Wip { worktree: "/w".into(), staged: true }, at("p"), at("q")),
                "zed",
            )
            .unwrap(),
        );
        assert_eq!(
            (wip["worktree"].as_str(), wip["source"]["kind"].as_str(), wip["fallback"]["commit"].as_str()),
            (Some("/w"), Some("worktree"), Some("q"))
        );
    }

    #[test]
    fn the_program_list_is_the_cores() {
        let text = include_str!("../../gitvolt-core/src/openers/default_app.rs");
        for ext in PROGRAM_EXTENSIONS {
            assert!(text.contains(&format!("\"{ext}\"")), "{ext}");
        }
    }

    #[gpui::test]
    fn the_keyboard_walks_the_menu_past_its_separator_and_enter_picks(cx: &mut TestAppContext) {
        let (window, mut cx, _runtime) = crate::app::tests::with_rows(cx, 1);
        window
            .update(&mut cx, |v, _, cx| {
                let tab = &mut v.tabs[0];
                tab.open_in.openers = Some(Rc::new(all()));
                tab.diff = Some(crate::diff::view::DiffState::new(file(
                    "a.rs",
                    Origin::Commit { id: "c".into() },
                    Value::Null,
                    Value::Null,
                )));
                v.toggle_open_in(cx);
                assert_eq!(v.tabs[0].open_in.menu, Some(1), "on the default, VS Code");
                v.step_open_in(true, cx);
                assert_eq!(v.tabs[0].open_in.menu, Some(3), "past the separator");
                let last = v.open_in_menu_rows().unwrap().0.len() - 1;
                assert!(v.edge_open_in(true, cx));
                assert_eq!(v.tabs[0].open_in.menu, Some(last), "End: the last row, Other…");
                assert!(v.edge_open_in(false, cx));
                assert_eq!(v.tabs[0].open_in.menu, Some(0), "Home: the first");
                v.step_open_in(true, cx);
                v.step_open_in(false, cx);
                assert_eq!(v.tabs[0].open_in.menu, Some(0));
                // Drawn, then the window resized: it closes.
                v.close_open_in_on_resize(size(px(1600.), px(900.)));
                v.close_open_in_on_resize(size(px(1600.), px(900.)));
                assert_eq!(v.tabs[0].open_in.menu, Some(0));
                v.close_open_in_on_resize(size(px(1200.), px(900.)));
                assert_eq!(v.tabs[0].open_in.menu, None);
                assert!(!v.edge_open_in(true, cx), "no menu");
                v.toggle_open_in(cx);
                v.close_open_in_on_resize(size(px(1200.), px(900.)));
                assert_eq!(v.tabs[0].open_in.menu, Some(1), "open again at the new size");
                v.step_open_in(false, cx);
                assert!(v.activate_open_in(cx));
                assert_eq!(v.tabs[0].open_in.menu, None);
                assert_eq!(v.last_opener.as_deref(), Some("zed"), "remembered as the default");
                assert_eq!(v.prefs["openIn"], "zed", "and kept for the next run");
                assert!(!v.activate_open_in(cx), "no menu");
            })
            .unwrap();
    }
}
