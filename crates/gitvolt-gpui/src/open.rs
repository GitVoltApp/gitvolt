//! The Open Repository screen (`ui/src/open/`), the whole page of an Open tab, in two tabs. Repositories: recent ones, opening a
//! directory, cloning, a repository on another machine (`remote`) and "Your repos". Groups: groups of repositories
//! (`groups`). What it keeps lasts in the profile, as the web UI's does: `recent`, `reposFolder`, `reposFolders`,
//! `repoGroups`.

use crate::app::{GitVolt, Tab};
use crate::ui::input::{InputEvent, TextInput};
use gpui::prelude::*;
use gpui::*;
use serde_json::{Value, json};
use std::collections::HashMap;

mod actions;
mod groups;
pub(crate) mod remote;
mod view;

pub(crate) use groups::{GroupChanges, keep_tab_group};
pub(crate) use view::open_screen;

/// Pinned entries are all kept; the rest fill what's left of this many.
const MAX_RECENT: usize = 50;
/// An Open tab has no repository: its id comes from a range none has.
const OPEN_TAB_IDS: u32 = 0x7000_0000;

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ScannedRepo {
    path: String,
    pub(crate) name: String,
    branch: Option<String>,
    modified: i64,
    worktree_of: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum RepoOrder {
    #[default]
    Recent,
    Alpha,
}

/// The page's two views, a tab each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum OpenView {
    #[default]
    Repositories,
    Groups,
}

/// One Open tab's own state.
pub(crate) struct OpenScreen {
    filter: Entity<TextInput>,
    repos_filter: Entity<TextInput>,
    groups_filter: Entity<TextInput>,
    view: OpenView,
    /// The Groups tree's row the keyboard is on, by its key: it stays itself as others fold.
    groups_row: Option<String>,
    groups_scroll: ScrollHandle,
    /// The group being named in the tree.
    naming: Option<groups::Naming>,
    pub(crate) url: Entity<TextInput>,
    pub(crate) dest: Entity<TextInput>,
    dest_edited: bool,
    pub(crate) busy: bool,
    /// The clone's op is labelled with its destination.
    cloning_to: Option<String>,
    pub(crate) error: Option<String>,
    pub(crate) clone_error: Option<String>,
    /// The recent entry whose open just failed: the error offers to drop it.
    failed_recent: Option<String>,
    suggestion: Option<String>,
    banner_error: Option<String>,
    pub(crate) repos: Option<Vec<ScannedRepo>>,
    scan_error: Option<String>,
    /// The folders `repos` was scanned for.
    scanned: Vec<String>,
    focus: HashMap<String, FocusHandle>,
    /// The remote form.
    pub(crate) remote: remote::RemoteForm,
}

impl OpenScreen {
    pub(crate) fn new(id: u32, cx: &mut Context<GitVolt>) -> Self {
        let filter = cx.new(|cx| TextInput::new(cx).placeholder("Filter recent repositories").claim_escape_with_text());
        let repos_filter =
            cx.new(|cx| TextInput::new(cx).placeholder("Filter your repositories").claim_escape_with_text());
        let groups_filter = cx.new(|cx| TextInput::new(cx).placeholder("Filter groups").claim_escape_with_text());
        let url = cx.new(|cx| TextInput::new(cx).placeholder("git@gitlab.example.com:group/project.git"));
        let dest = cx.new(|cx| TextInput::new(cx).placeholder(crate::os_path::example_path("repos/project")));
        let clear_on_escape =
            |this: &mut GitVolt, input: Entity<TextInput>, e: &InputEvent, cx: &mut Context<GitVolt>| {
                if matches!(e, InputEvent::Escape) {
                    input.update(cx, |i, cx| i.set_text("", cx));
                }
                if matches!(e, InputEvent::Changed | InputEvent::Escape) {
                    this.notify_open(cx);
                }
            };
        cx.subscribe(&filter, clear_on_escape).detach();
        cx.subscribe(&repos_filter, clear_on_escape).detach();
        cx.subscribe(&groups_filter, clear_on_escape).detach();
        cx.subscribe(&url, move |this, _, e: &InputEvent, cx| match e {
            InputEvent::Changed => this.clone_url_changed(id, cx),
            InputEvent::Submit { .. } => this.start_clone(id, cx),
            _ => {}
        })
        .detach();
        cx.subscribe(&dest, move |this, _, e: &InputEvent, cx| match e {
            InputEvent::Changed => this.clone_dest_changed(id, cx),
            InputEvent::Submit { .. } => this.start_clone(id, cx),
            _ => {}
        })
        .detach();
        Self {
            filter,
            repos_filter,
            groups_filter,
            view: OpenView::default(),
            groups_row: None,
            groups_scroll: ScrollHandle::new(),
            naming: None,
            url,
            dest,
            dest_edited: false,
            busy: false,
            cloning_to: None,
            error: None,
            clone_error: None,
            failed_recent: None,
            suggestion: None,
            banner_error: None,
            repos: None,
            scan_error: None,
            scanned: Vec::new(),
            focus: HashMap::new(),
            remote: remote::RemoteForm::new(id, cx),
        }
    }
}

/// The destination's folder name for a clone URL (web: `repoNameFromUrl`).
fn repo_name_from_url(url: &str) -> String {
    let s = url.trim().trim_end_matches(['/', '\\']);
    let cut = s.len().saturating_sub(4);
    let s = if s.get(cut..).is_some_and(|t| t.eq_ignore_ascii_case(".git")) { &s[..cut] } else { s };
    let last = s.rsplit(['/', ':', '\\']).next().unwrap_or("");
    // `\w` is ASCII: an accented letter drops, as the web's does.
    last.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '.' || *c == '-').collect()
}

fn scheme_url(u: &str) -> bool {
    let Some((scheme, rest)) = u.split_once("://") else { return false };
    matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https" | "ssh" | "git" | "file")
        && !rest.is_empty()
        && !rest.chars().any(char::is_whitespace)
}

fn scp_style(u: &str) -> bool {
    let Some((who, rest)) = u.split_once('@') else { return false };
    let word = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '.' || c == '-');
    let Some((host, path)) = rest.split_once(':') else { return false };
    word(who) && word(host) && !path.is_empty() && !path.chars().any(char::is_whitespace)
}

/// An absolute path on the OS that wrote it: `/…`, or Windows' `C:\…` / `C:/…` and `\\server\share` (a
/// drive-relative `C:foo` isn't). The core checks again with the real OS's rules (web: `isAbsolutePath`).
fn is_absolute_path(p: &str) -> bool {
    let b = p.as_bytes();
    p.starts_with('/')
        || (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/'))
        || (b.len() >= 3 && b[0] == b'\\' && b[1] == b'\\' && b[2] != b'\\')
}

/// Why `url` can't be cloned: http(s), ssh, git and file URLs, scp-style `user@host:path` and absolute
/// paths, each with a name to give the folder (web: `cloneUrlProblem`).
fn clone_url_problem(url: &str) -> Option<&'static str> {
    clone_url_problem_on(url, cfg!(windows))
}

/// A Windows path only on Windows: elsewhere git would read `C:\x` as ssh's `host:path`.
fn clone_url_problem_on(url: &str, windows: bool) -> Option<&'static str> {
    let u = url.trim();
    if u.is_empty() {
        return None;
    }
    let ok = scheme_url(u) || scp_style(u) || u.starts_with('/') || (windows && is_absolute_path(u));
    (!ok || repo_name_from_url(u).is_empty())
        .then_some("Not a repository URL: use https://, ssh://, git@host:path, file:// or an absolute path")
}

/// It must be an absolute path (web: `cloneDestProblem`).
fn clone_dest_problem(dest: &str) -> Option<&'static str> {
    let d = dest.trim();
    (!d.is_empty() && !is_absolute_path(d)).then_some("The destination must be an absolute path")
}

fn segments(p: &str) -> Vec<&str> {
    p.split(['/', '\\']).filter(|s| !s.is_empty()).collect()
}

/// Short names for the scanned directories, each one's shortest trailing path no other shares (web: `folderLabels`).
fn folder_labels(folders: &[String]) -> HashMap<String, String> {
    let segs: Vec<Vec<&str>> = folders.iter().map(|f| segments(f)).collect();
    let mut out = HashMap::new();
    for (i, f) in folders.iter().enumerate() {
        let suffix = |s: &[&str], k: usize| s[s.len().saturating_sub(k)..].join("/");
        let mut n = 1;
        while n < segs[i].len() && segs.iter().enumerate().any(|(j, s)| j != i && suffix(s, n) == suffix(&segs[i], n)) {
            n += 1;
        }
        let label = suffix(&segs[i], n);
        out.insert(f.clone(), if label.is_empty() { f.clone() } else { label });
    }
    out
}

/// The scanned directory a repository was found in: the deepest one containing it (web: `folderOf`).
fn folder_of<'a>(path: &str, folders: &'a [String]) -> Option<&'a String> {
    let mut best: Option<&String> = None;
    for f in folders {
        let root = f.trim_end_matches(['/', '\\']);
        if (path == root || path.starts_with(&format!("{root}/")) || path.starts_with(&format!("{root}\\")))
            && best.is_none_or(|b| root.len() > b.trim_end_matches(['/', '\\']).len())
        {
            best = Some(f);
        }
    }
    best
}

/// To the top of the list, keeping its pin; pinned entries are all kept, the rest fill what's left (web: `addRecent`).
fn add_recent(profile: &mut Value, path: &str, name: &str, now: i64) {
    let list = profile["recent"].as_array().cloned().unwrap_or_default();
    let pinned_before = list.iter().find(|r| r["path"] == path).is_some_and(|r| r["pinned"] == true);
    let mut all = vec![json!({ "path": path, "name": name, "pinned": pinned_before, "openedAt": now })];
    all.extend(list.into_iter().filter(|r| r["path"] != path));
    let pinned = all.iter().filter(|r| r["pinned"] == true).count();
    let mut unpinned = 0;
    all.retain(|r| {
        if r["pinned"] == true {
            return true;
        }
        unpinned += 1;
        unpinned <= MAX_RECENT.saturating_sub(pinned)
    });
    profile["recent"] = Value::Array(all);
}

fn toggle_pin_recent(profile: &mut Value, path: &str) {
    if let Some(list) = profile["recent"].as_array_mut() {
        for r in list.iter_mut().filter(|r| r["path"] == path) {
            r["pinned"] = json!(r["pinned"] != true);
        }
    }
}

fn remove_recent(profile: &mut Value, path: &str) {
    if let Some(list) = profile["recent"].as_array_mut() {
        list.retain(|r| r["path"] != path);
    }
}

/// The recent list as it's shown: pinned first, newest first, what the filter leaves.
fn recent_shown(profile: &Value, filter: &str) -> Vec<(String, String, bool)> {
    let q = filter.trim().to_lowercase();
    let mut list: Vec<(String, String, bool, i64)> = profile["recent"].as_array().map_or(Vec::new(), |a| {
        a.iter()
            .map(|r| {
                (
                    r["path"].as_str().unwrap_or_default().to_string(),
                    r["name"].as_str().unwrap_or_default().to_string(),
                    r["pinned"] == true,
                    r["openedAt"].as_i64().unwrap_or(0),
                )
            })
            .collect()
    });
    list.sort_by_key(|r| (!r.2, -r.3));
    list.into_iter()
        .filter(|r| q.is_empty() || r.1.to_lowercase().contains(&q) || r.0.to_lowercase().contains(&q))
        .map(|r| (r.0, r.1, r.2))
        .collect()
}

/// The directories "Your repos" scans.
fn repos_folders(profile: &Value) -> Vec<String> {
    let strings =
        |v: &Value| v.as_array().map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_string)).collect::<Vec<_>>());
    strings(&profile["reposFolders"])
        .unwrap_or_else(|| profile["reposFolder"].as_str().map(str::to_string).into_iter().collect())
}

fn same_folder(a: &str, b: &str) -> bool {
    a.trim_end_matches('/') == b.trim_end_matches('/')
}

fn scanned_of(v: &Value) -> Vec<ScannedRepo> {
    v.as_array().map_or(Vec::new(), |a| {
        a.iter()
            .map(|r| ScannedRepo {
                path: r["path"].as_str().unwrap_or_default().to_string(),
                name: r["name"].as_str().unwrap_or_default().to_string(),
                branch: r["branch"].as_str().map(str::to_string),
                modified: r["modified"].as_i64().unwrap_or(0),
                worktree_of: r["worktreeOf"].as_str().map(str::to_string),
            })
            .collect()
    })
}

/// `shown`: the filter, then A–Z when asked; the scan's own order is most recently changed first.
fn repos_shown(repos: &[ScannedRepo], filter: &str, order: RepoOrder) -> Vec<ScannedRepo> {
    let q = filter.trim().to_lowercase();
    let mut list: Vec<ScannedRepo> = repos
        .iter()
        .filter(|r| q.is_empty() || r.name.to_lowercase().contains(&q) || r.path.to_lowercase().contains(&q))
        .cloned()
        .collect();
    if order == RepoOrder::Alpha {
        list.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.path.cmp(&b.path)));
    }
    list
}

impl Tab {
    pub(crate) fn is_open_tab(&self) -> bool {
        self.open_screen.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn a_name_comes_from_the_url() {
        assert_eq!(repo_name_from_url("git@gitlab.example.com:group/project.git"), "project");
        assert_eq!(repo_name_from_url("https://example.com/a/b/"), "b");
        assert_eq!(repo_name_from_url("/srv/git/thing.GIT"), "thing");
        assert_eq!(repo_name_from_url("  "), "");
        assert_eq!(repo_name_from_url("https://example.com/projét"), "projt");
        assert_eq!(repo_name_from_url("https://example.com/é"), "");
    }

    #[test]
    fn a_url_and_a_destination_are_checked_as_the_web_does() {
        for ok in [
            "https://example.com/a/b.git",
            "ssh://git@example.com/a.git",
            "git://example.com/a",
            "file:///srv/a.git",
            "git@example.com:a/b.git",
            "/srv/a.git",
            "",
        ] {
            assert_eq!(clone_url_problem(ok), None, "{ok}");
        }
        for bad in ["not a url", "ftp://example.com/a", "example.com/a", "https://"] {
            assert!(clone_url_problem(bad).is_some(), "{bad}");
        }
        assert_eq!(clone_dest_problem("/home/x"), None);
        assert_eq!(clone_dest_problem(""), None);
        assert!(clone_dest_problem("x/y").is_some());
        assert!(clone_url_problem("C:repos\\origin").is_some(), "drive-relative");
    }

    #[test]
    fn a_windows_path_is_a_source_on_windows_only_and_a_destination_anywhere() {
        for u in ["C:\\repos\\origin.git", "D:/repos/origin", "\\\\server\\share\\origin.git"] {
            assert_eq!(clone_url_problem_on(u, true), None, "{u}");
            assert!(clone_url_problem_on(u, false).is_some(), "{u}");
        }
        for d in ["F:\\Github_Projects\\anyrpg", "c:/code/r", "\\\\server\\share\\r"] {
            assert_eq!(clone_dest_problem(d), None, "{d}");
        }
        for d in ["F:Github_Projects", "repos\\r", "\\single"] {
            assert!(clone_dest_problem(d).is_some(), "{d}");
        }
    }

    #[test]
    fn folders_get_their_shortest_distinct_names() {
        let f = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let two = f(&["/home/u/repos", "/home/u/work"]);
        let l = folder_labels(&two);
        assert_eq!((l["/home/u/repos"].as_str(), l["/home/u/work"].as_str()), ("repos", "work"));
        let same = f(&["/a/src", "/b/src"]);
        let l = folder_labels(&same);
        assert_eq!((l["/a/src"].as_str(), l["/b/src"].as_str()), ("a/src", "b/src"));
        let nested = f(&["/a", "/a/b/"]);
        assert_eq!(folder_of("/a/b/c", &nested).map(String::as_str), Some("/a/b/"));
        assert_eq!(folder_of("/a/x", &nested).map(String::as_str), Some("/a"));
        assert_eq!(folder_of("/z", &nested), None);
    }

    #[test]
    fn the_recent_list_keeps_its_pins_and_its_length() {
        let mut p = json!({ "recent": [{ "path": "/a", "name": "a", "pinned": true, "openedAt": 1 }, { "path": "/b", "name": "b", "pinned": false, "openedAt": 2 }] });
        add_recent(&mut p, "/a", "a", 3);
        assert_eq!(p["recent"][0]["pinned"], true);
        assert_eq!(p["recent"].as_array().unwrap().len(), 2);
        for i in 0..60 {
            add_recent(&mut p, &format!("/r{i}"), "r", 10 + i);
        }
        let list = p["recent"].as_array().unwrap();
        assert_eq!(list.len(), MAX_RECENT);
        assert!(list.iter().any(|r| r["path"] == "/a"), "pinned stays");
        toggle_pin_recent(&mut p, "/r59");
        assert_eq!(recent_shown(&p, "")[0].0, "/r59", "pinned on top, newest first");
        remove_recent(&mut p, "/r59");
        assert_eq!(recent_shown(&p, "r59").len(), 0);
    }

    #[test]
    fn the_scan_filters_and_sorts() {
        let repo = |name: &str, path: &str| ScannedRepo {
            path: path.into(),
            name: name.into(),
            branch: None,
            modified: 0,
            worktree_of: None,
        };
        let list = vec![repo("zeta", "/x/zeta"), repo("Alpha", "/x/alpha")];
        assert_eq!(repos_shown(&list, "", RepoOrder::Recent)[0].name, "zeta");
        assert_eq!(repos_shown(&list, "", RepoOrder::Alpha)[0].name, "Alpha");
        assert_eq!(repos_shown(&list, "/x/z", RepoOrder::Recent).len(), 1);
    }
}
