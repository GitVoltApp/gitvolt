//! Paste anywhere to go to it (`ui/src/goto`): Ctrl+V outside a text field reads the clipboard and goes
//! to the commit, file, folder, branch, forge page or MR/PR number it names. Forge targets are in `forge::goto`.

use crate::app::GitVolt;
use crate::model::SHORT_SHA;
use gitvolt_core::api::Request;
use gpui::*;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Target {
    /// `loose`: all digits or all letters; not found, it's ignored.
    Commit {
        sha: String,
        ref_name: Option<String>,
        loose: bool,
    },
    /// `/`-separated, no trailing one; relative to the repository's root unless `absolute` (a Windows one keeps its
    /// drive, `C:/…`). `lines`: 1-based, in order. `loose`: one relative name with no folder, which could as well be
    /// any word.
    Path {
        path: String,
        absolute: bool,
        lines: Option<(u32, u32)>,
        loose: bool,
        ref_name: Option<String>,
    },
    Ref(String),
    Forge(crate::forge::goto::ForgeTarget),
    None,
}

/// `sha256`: a repository with 64-digit ids is open; without one, a longer run of digits names a file.
fn is_hash(s: &str, sha256: bool) -> bool {
    (7..=if sha256 { 64 } else { 40 }).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The hash of `abc1234`, `commit abc1234`, or `git log`'s `commit abc1234 (HEAD -> main)`.
fn hash_of(s: &str, sha256: bool) -> Option<&str> {
    let rest = match s.get(..6) {
        Some(w) if w.eq_ignore_ascii_case("commit") && s[6..].starts_with(char::is_whitespace) => s[6..].trim_start(),
        _ => s,
    };
    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    let (word, tail) = rest.split_at(end);
    let tail = tail.trim_start();
    let decorated =
        tail.is_empty() || (tail.starts_with('(') && tail.ends_with(')') && !tail[1..tail.len() - 1].contains(')'));
    (is_hash(word, sha256) && decorated).then_some(word)
}

fn ref_name(s: &str) -> Option<String> {
    let bad = s.len() > 255
        || s.chars().any(|c| c.is_whitespace() || c.is_control() || "~^:?*[\\".contains(c))
        || s.contains("..")
        || s.contains("@{")
        || s.contains("//")
        || s.starts_with(['-', '/', '.'])
        || s.ends_with(['/', '.'])
        || s.ends_with(".lock")
        || s == "@";
    (!bad).then(|| s.to_string())
}

/// `path` without its lines: `#L12`, `#L12-L20`, `:12`, `:12-20`, or `:12:5` (the column is ignored).
fn split_lines(s: &str) -> (&str, Option<(u32, u32)>) {
    let digits = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
    if let Some(i) = s.rfind('#')
        && let Some(n) = s[i + 1..].strip_prefix(['L', 'l'])
        && n.split_once('-').map_or(digits(n), |(a, b)| digits(a) && digits(b.strip_prefix(['L', 'l']).unwrap_or(b)))
    {
        return (&s[..i], crate::forge::goto::anchor_lines(&s[i..]));
    }
    let Some((rest, last)) = s.rsplit_once(':').filter(|(_, n)| !n.is_empty()) else { return (s, None) };
    // `:12:5`: a line and its column.
    if let Some((p, line)) = rest.rsplit_once(':').filter(|(_, l)| digits(l) && digits(last)) {
        return (p, crate::forge::goto::line_range(line, None));
    }
    let (a, b) = last.split_once('-').map_or((last, None), |(a, b)| (a, Some(b)));
    match crate::forge::goto::line_range(a, b) {
        Some(lines) => (rest, Some(lines)),
        // Not a number: no lines, and not stripped (a path can hold a colon).
        None if digits(a) && b.is_none_or(digits) => (rest, None),
        None => (s, None),
    }
}

/// `.` and `..` resolved, `//` and a trailing `/` dropped; `None` when a relative path climbs above its root.
fn normalize(p: &str, absolute: bool) -> Option<String> {
    let unc = p.starts_with("//");
    let drive = match p.as_bytes() {
        [d, b':', ..] if d.is_ascii_alphabetic() => &p[..2],
        _ => "",
    };
    let mut out: Vec<&str> = Vec::new();
    for seg in p[drive.len()..].split('/') {
        match seg {
            "" | "." => {}
            ".." if out.is_empty() && absolute => {}
            ".." if out.is_empty() => return None,
            ".." => {
                out.pop();
            }
            s => out.push(s),
        }
    }
    if !absolute {
        return (!out.is_empty()).then(|| out.join("/"));
    }
    if !drive.is_empty() {
        return Some(format!("{}/{}", drive.to_ascii_uppercase(), out.join("/")));
    }
    Some(format!("{}{}", if unc { "//" } else { "/" }, out.join("/")))
}

/// A path, with its lines; `None` when `s` can't be one (web: `classifyPath`).
fn path_of(s: &str) -> Option<Target> {
    let (p, lines) = split_lines(s);
    if p.is_empty() || p.chars().any(|c| "\0<>|\"*?".contains(c)) {
        return None;
    }
    let windows =
        p.starts_with("\\\\") || matches!(p.as_bytes(), [d, b':', b'/' | b'\\', ..] if d.is_ascii_alphabetic());
    let absolute = windows || p.starts_with('/');
    let p = p.replace('\\', "/");
    // A relative path with spaces is more likely a sentence (an absolute one often has them).
    if !absolute && p.chars().any(char::is_whitespace) {
        return None;
    }
    let path = normalize(&p, absolute)?;
    Some(Target::Path {
        path,
        absolute,
        lines,
        loose: !absolute && !p.contains('/'),
        ref_name: if lines.is_none() { ref_name(s) } else { None },
    })
}

/// `file:///home/x/a%20b.txt`, `file:///C:/x/a.txt`: the path, decoded; the host and query dropped, as a URL's
/// pathname has them.
fn file_url(s: &str) -> Target {
    let rest = &s["file://".len()..];
    let (rest, hash) = rest.split_once('#').map_or((rest, ""), |(a, h)| (a, h));
    let rest = rest.split_once('?').map_or(rest, |p| p.0);
    let pathname = rest.find('/').map_or("/", |i| &rest[i..]);
    let decoded = crate::forge::goto::decode(pathname);
    let p = match decoded.as_bytes() {
        [b'/', d, b':', b'/', ..] if d.is_ascii_alphabetic() => &decoded[1..],
        _ => decoded.as_str(),
    };
    let anchor = if hash.is_empty() { String::new() } else { format!("#{hash}") };
    path_of(&format!("{p}{anchor}")).unwrap_or(Target::None)
}

/// `scheme://` at the start (web: `^[a-z][a-z0-9+.-]*:\/\/`).
fn url_scheme(s: &str) -> Option<&str> {
    let (scheme, _) = s.split_once("://")?;
    let mut chars = scheme.chars();
    (chars.next()?.is_ascii_alphabetic() && chars.all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c)))
        .then_some(scheme)
}

/// `classify`: what the clipboard's first line names. `sha256`: as `is_hash`'s.
fn classify(text: &str, sha256: bool) -> Target {
    if text.len() > 4096 {
        return Target::None;
    }
    let Some(s) = text.lines().map(str::trim).find(|l| !l.is_empty()) else { return Target::None };
    if let Some(scheme) = url_scheme(s) {
        if scheme.eq_ignore_ascii_case("file") {
            return file_url(s);
        }
        return crate::forge::goto::classify_url(s).map_or(Target::None, Target::Forge);
    }
    // Another scheme (`mailto:`); not a drive letter (`C:`) nor a line (`Makefile:12`).
    if let Some(scheme) = s.split_once(':').map(|p| p.0)
        && scheme.len() > 1
        && scheme.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c))
        && !s[scheme.len() + 1..].starts_with(|c: char| c.is_ascii_digit())
    {
        return Target::None;
    }
    // `!12`, `#12`, `group/project!12` are MRs.
    if let Some(t) = crate::forge::goto::classify_short(s) {
        return Target::Forge(t);
    }
    if let Some(word) = hash_of(s, sha256) {
        let digits = word.bytes().all(|b| b.is_ascii_digit());
        let letters = word.bytes().all(|b| matches!(b, b'a'..=b'f' | b'A'..=b'F'));
        return Target::Commit { sha: word.to_lowercase(), ref_name: ref_name(s), loose: digits || letters };
    }
    if let Some(t) = path_of(s) {
        return t;
    }
    ref_name(s).map_or(Target::None, Target::Ref)
}

impl GitVolt {
    pub(crate) fn go_to_clipboard(&mut self, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) else { return };
        self.go_to_text(&text, cx);
    }

    /// Goes to what `text` names; a newer one meanwhile takes over (each step's answer checks `paste_seq`).
    pub(crate) fn go_to_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.paste_seq += 1;
        let sha256 = self.tabs.iter().filter_map(|t| t.graph.as_ref()).any(|g| g.sha256());
        match classify(text, sha256) {
            Target::None => {}
            Target::Forge(t) => self.go_to_forge(t, cx),
            Target::Ref(name) => {
                if let Some(tip) = self.ref_tip(&name) {
                    self.go_to_sha_place(&tip, cx);
                }
            }
            Target::Commit { sha, ref_name, loose } => self.go_to_commit_text(sha, ref_name, loose, cx),
            Target::Path { path, absolute, lines, loose, ref_name } => {
                self.go_to_path(path, absolute, lines, loose, ref_name, cx)
            }
        }
    }

    /// The commit a local branch, remote branch or tag of the tab points at.
    fn ref_tip(&self, name: &str) -> Option<String> {
        let tab = self.tabs.get(self.active)?;
        tab.side.sections.iter().flat_map(|s| &s.items).find(|i| i.name == name || matches!(&i.kind, crate::sidebar::ItemKind::Remote { remote, .. } if format!("{remote}/{}", i.name) == name)).and_then(|i| i.target.clone())
    }

    /// The open repositories with a graph to look in, the active one first (web: `resolveCommit`), and how many tabs
    /// aren't loaded yet.
    fn searched_tabs(&self) -> (Vec<(u32, String)>, usize) {
        let order = std::iter::once(self.active).chain((0..self.tabs.len()).filter(|i| *i != self.active));
        let repos: Vec<&crate::app::Tab> =
            order.filter_map(|i| self.tabs.get(i)).filter(|t| !t.is_open_tab()).collect();
        let searched: Vec<(u32, String)> =
            repos.iter().filter(|t| t.graph.is_some()).map(|t| (t.id, t.name.to_string())).collect();
        let unloaded = repos.len() - searched.len();
        (searched, unloaded)
    }

    /// A pasted hash: the first open repository (the active one first) that has it, its tab shown; else the active one's
    /// ref of that name.
    fn go_to_commit_text(&mut self, sha: String, ref_name: Option<String>, loose: bool, cx: &mut Context<Self>) {
        let (searched, unloaded) = self.searched_tabs();
        let (api, wanted, order, seq) = (self.api.clone(), sha.clone(), searched.clone(), self.paste_seq);
        let located = self.rt.spawn(async move {
            for (repo, name) in order {
                let asked = Request::LocateCommit { repo: crate::app::core_repo(repo), sha: wanted.clone() };
                // An error is no such commit there.
                if let Ok(v) = api.dispatch(asked).await {
                    return Some((repo, name, v));
                }
            }
            None
        });
        cx.spawn(async move |this, cx| {
            let hit = located.await.ok().flatten();
            this.update(cx, |this, cx| {
                if this.paste_seq != seq {
                    return;
                }
                let Some((repo, name, v)) = hit else {
                    if let Some(tip) = ref_name.as_ref().and_then(|r| this.ref_tip(r)) {
                        return this.go_to_sha_place(&tip, cx);
                    }
                    if !loose && !searched.is_empty() {
                        this.show_toast(no_commit(&sha, &searched, unloaded), cx);
                    }
                    return;
                };
                if v["ambiguous"].as_bool() == Some(true) {
                    return this.show_toast(format!("{sha} is ambiguous in {name}: paste more of the hash"), cx);
                }
                let full = v["id"].as_str().unwrap_or(&sha).to_string();
                if v["found"].as_bool() == Some(true) {
                    if let Some(i) = this.tabs.iter().position(|t| t.id == repo) {
                        this.set_active_tab(i, cx);
                    }
                    let deep = v["limit"].as_u64().map(|l| l as u32);
                    let missing = format!("{} isn't in the loaded history", &full[..SHORT_SHA.min(full.len())]);
                    return this.reveal_commit(full, deep, true, missing, cx);
                }
                this.show_toast(
                    format!(
                        "{} isn't in {name}'s graph (deeper than 10,000 commits, or on no branch)",
                        shown_sha(&full)
                    ),
                    cx,
                );
            })
            .ok();
        })
        .detach();
    }

    /// The tab and worktree holding an absolute path: the deepest worktree that does (a linked one may sit inside the
    /// main one), in any repository tab, the active tab first and in a tab its active worktree first (web:
    /// `resolvePath`). The path inside it too.
    fn worktree_of(&self, path: &str) -> Option<(usize, String, String)> {
        let want = path_key(path);
        let order = std::iter::once(self.active).chain((0..self.tabs.len()).filter(|i| *i != self.active));
        let mut best: Option<(usize, String, usize)> = None;
        for i in order {
            let Some(t) = self.tabs.get(i).filter(|t| !t.is_open_tab()) else { continue };
            let others = t.graph.iter().flat_map(|g| g.worktrees.iter().map(|w| w.path.clone()));
            for w in std::iter::once(t.worktree.clone()).chain(others.filter(|w| *w != t.worktree)) {
                let k = path_key(&w);
                let inside = want == k || want.starts_with(&format!("{k}/"));
                if inside && best.as_ref().is_none_or(|b| k.len() > b.2) {
                    best = Some((i, w, k.len()));
                }
            }
        }
        let (i, w, depth) = best?;
        let rel = path.get(depth..).unwrap_or_default().trim_start_matches(['/', '\\']).to_string();
        Some((i, w, rel))
    }

    /// A pasted path (web: `resolvePath`): a tracked file, then a tracked folder, then (a relative path) the ref of that
    /// name, then an untracked file or folder. The tab and its worktree change only once it's found.
    fn go_to_path(
        &mut self,
        path: String,
        absolute: bool,
        lines: Option<(u32, u32)>,
        loose: bool,
        ref_name: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let (i, worktree, rel) = if absolute {
            let Some((i, worktree, rel)) = self.worktree_of(&path) else {
                return self.show_toast(format!("{path} isn't in an open repository"), cx);
            };
            if rel.is_empty() {
                let repo = self.tabs[i].id;
                return self.show_worktree(repo, worktree, |_, _| {}, cx);
            }
            (i, worktree, rel)
        } else {
            // An Open tab active: a relative path names nothing (web: `resolvePath`).
            let Some(tab) = self.tabs.get(self.active).filter(|t| !t.is_open_tab()) else { return };
            (self.active, tab.worktree.clone(), path)
        };
        let tab = &self.tabs[i];
        let (repo, name, api) = (tab.id, tab.name.clone(), self.api.clone());
        let caseless = ignores_case(&worktree);
        let tip = if absolute { None } else { ref_name.as_ref().and_then(|r| self.ref_tip(r)) };
        let (at, query, has_tip, seq) = (rel.clone(), worktree.clone(), tip.is_some(), self.paste_seq);
        let found = self.rt.spawn(async move {
            let core = crate::app::core_repo(repo);
            let files = api.dispatch(Request::WorktreeFiles { repo: core, worktree: query.clone() }).await;
            let files: Option<Vec<String>> = files.ok().and_then(|v| serde_json::from_value(v).ok());
            if let Some(hit) = files.as_deref().and_then(|f| tracked(f, &at, caseless)) {
                return hit;
            }
            if has_tip {
                return Found::Ref;
            }
            // Untracked: what the worktree has there, from its metadata.
            match api.dispatch(Request::WorktreePathKind { repo: core, worktree: query, path: at.clone() }).await {
                Ok(v) if v == "file" => Found::File(at),
                Ok(v) if v.is_string() => Found::Folder(at),
                Ok(_) => Found::Nothing { asked: files.is_some() },
                Err(_) => Found::Nothing { asked: false },
            }
        });
        cx.spawn(async move |this, cx| {
            let found = found.await.unwrap_or(Found::Nothing { asked: false });
            this.update(cx, |this, cx| {
                if this.paste_seq != seq {
                    return;
                }
                match found {
                    Found::File(p) => this.show_worktree(
                        repo,
                        worktree,
                        move |v, cx| {
                            if v.paste_seq == seq {
                                v.open_pasted_file(&p, lines, None, cx)
                            }
                        },
                        cx,
                    ),
                    Found::Folder(p) => this.show_worktree(
                        repo,
                        worktree,
                        move |v, cx| {
                            if v.paste_seq == seq {
                                v.reveal_pasted_folder(&p, cx)
                            }
                        },
                        cx,
                    ),
                    Found::Ref => {
                        if let Some(tip) = tip.filter(|_| this.tabs.get(this.active).is_some_and(|t| t.id == repo)) {
                            this.go_to_sha_place(&tip, cx);
                        }
                    }
                    Found::Nothing { asked } => {
                        if asked && !loose {
                            this.show_toast(format!("No file {rel} in {name}"), cx);
                        }
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    /// Tab `repo` in front on `worktree` (a tab already showing it, else this one switched to it), then `then` once its
    /// graph is that worktree's (web: `showTab`, `showWorktree`).
    pub(crate) fn show_worktree(
        &mut self,
        repo: u32,
        worktree: String,
        then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let core = crate::app::core_repo(repo);
        let on = |t: &crate::app::Tab| !t.is_open_tab() && t.worktree == worktree;
        let shown = (self.tabs.iter().position(|t| t.id == repo && on(t)))
            .or_else(|| self.tabs.iter().position(|t| crate::app::core_repo(t.id) == core && on(t)));
        match shown {
            Some(i) => self.set_active_tab(i, cx),
            None => {
                let Some(i) = self.tabs.iter().position(|t| t.id == repo) else { return };
                self.set_active_tab(i, cx);
                self.switch_worktree(worktree.clone(), cx);
            }
        }
        let Some(tab) = self.tabs.get_mut(self.active).filter(|t| t.worktree == worktree) else { return };
        if tab.graph.is_some() && !tab.loading {
            return then(self, cx);
        }
        let id = tab.id;
        tab.after_reload.push(Box::new(move |v, cx| {
            if v.tabs.get(v.active).is_some_and(|t| t.id == id) {
                then(v, cx);
            }
        }));
    }

    /// Opens a file of the working tree, in its File View.
    pub(crate) fn open_worktree_file(&mut self, path: &str, cx: &mut Context<Self>) {
        let Some(worktree) = self.tabs.get(self.active).map(|t| t.worktree.clone()) else { return };
        self.open_worktree_file_in(path, &worktree, cx);
    }

    /// A file of `worktree`, in its File View.
    pub(crate) fn open_worktree_file_in(&mut self, path: &str, worktree: &str, cx: &mut Context<Self>) {
        self.record_file_place(path, "worktree");
        let file = crate::details::file_in_worktree(path, worktree);
        if self.follow_in_history(&file, cx) {
            return;
        }
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        tab.diff = Some(tab.over_history(file));
        if let Some(d) = tab.diff.as_mut() {
            d.view = crate::diff::view::ViewKind::File;
        }
        tab.sidebar_open = false;
        self.read_contents(false, cx);
        cx.notify();
    }
}

/// Paths compare without case where the file system ignores it.
const CASELESS: bool = cfg!(any(windows, target_os = "macos"));

/// Whether the machine `path` is on ignores case in it: this one's rule, or a Windows path's, a remote tab's too.
fn ignores_case(path: &str) -> bool {
    CASELESS || crate::os_path::is_win(path)
}

/// What a pasted path is in its worktree.
#[derive(Debug, PartialEq)]
enum Found {
    File(String),
    Folder(String),
    /// Nothing tracked there, and the active tab has a ref of that name.
    Ref,
    /// `asked`: the worktree was read and said so (else it couldn't be, and nothing's said).
    Nothing {
        asked: bool,
    },
}

/// `rel` among the worktree's tracked files: one of them (its own spelling), or a folder holding some.
fn tracked(files: &[String], rel: &str, caseless: bool) -> Option<Found> {
    let same = |f: &str| f == rel || (caseless && f.to_lowercase() == rel.to_lowercase());
    if let Some(f) = files.iter().find(|f| f.as_str() == rel).or_else(|| files.iter().find(|f| same(f))) {
        return Some(Found::File(f.clone()));
    }
    let inside = format!("{rel}/").to_lowercase();
    let child = files.iter().find(|f| {
        (f.starts_with(rel) && f[rel.len()..].starts_with('/')) || (caseless && f.to_lowercase().starts_with(&inside))
    })?;
    Some(Found::Folder(child.get(..rel.len()).unwrap_or(rel).to_string()))
}

/// A hash as the messages show it: whole up to 12 characters, else short.
fn shown_sha(sha: &str) -> &str {
    if sha.len() <= 12 { sha } else { &sha[..SHORT_SHA] }
}

/// No open repository has it: the active one by name, the rest counted, and the tabs with no graph yet to look in.
fn no_commit(sha: &str, searched: &[(u32, String)], unloaded: usize) -> String {
    let others = searched.len().saturating_sub(1);
    let first = searched.first().map_or("", |s| s.1.as_str());
    let more = match others {
        0 => String::new(),
        1 => " or 1 other open repository".to_string(),
        n => format!(" or {n} other open repositories"),
    };
    let tabs = match unloaded {
        0 => String::new(),
        1 => "; 1 tab not loaded yet".to_string(),
        n => format!("; {n} tabs not loaded yet"),
    };
    format!("No commit {} in {first}{more}{tabs}", shown_sha(sha))
}

/// `/`-separated, a drive letter in capitals, no trailing `/`; without case where the file system ignores it.
fn path_key(p: &str) -> String {
    let mut s = p.replace('\\', "/");
    if s.as_bytes().get(1) == Some(&b':') {
        s[..1].make_ascii_uppercase();
    }
    let s = s.trim_end_matches('/').to_string();
    if ignores_case(p) { s.to_lowercase() } else { s }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    const SHA: &str = "3f2a9c1d4e5b6a7980c1d2e3f4a5b6c7d8e9f001";
    const SHA256: &str = "3f2a9c1d4e5b6a7980c1d2e3f4a5b6c7d8e9f0013f2a9c1d4e5b6a7980c1d2e3";

    /// With SHA-1 repositories open.
    fn classify(text: &str) -> Target {
        super::classify(text, false)
    }

    /// The path `classify` reads in `text`, and its lines.
    fn path(text: &str) -> (String, bool, Option<(u32, u32)>) {
        match classify(text) {
            Target::Path { path, absolute, lines, .. } => (path, absolute, lines),
            t => panic!("{text}: {t:?}"),
        }
    }

    fn rel(p: &str, lines: Option<(u32, u32)>) -> (String, bool, Option<(u32, u32)>) {
        (p.to_string(), false, lines)
    }

    fn abs(p: &str, lines: Option<(u32, u32)>) -> (String, bool, Option<(u32, u32)>) {
        (p.to_string(), true, lines)
    }

    #[test]
    fn it_reads_commit_hashes_of_7_to_40_hex_characters() {
        assert_eq!(
            classify("  3f2a9c1\n"),
            Target::Commit { sha: "3f2a9c1".into(), ref_name: Some("3f2a9c1".into()), loose: false }
        );
        assert!(matches!(classify("1234567"), Target::Commit { loose: true, .. }));
        assert!(matches!(classify("defaced"), Target::Commit { loose: true, .. }));
        assert!(matches!(classify(&SHA.to_uppercase()), Target::Commit { sha, .. } if sha == SHA));
        assert!(matches!(classify(&format!("commit {SHA}")), Target::Commit { sha, ref_name: None, .. } if sha == SHA));
        assert!(matches!(classify(&format!("Commit\t{SHA}")), Target::Commit { sha, .. } if sha == SHA));
        assert!(matches!(
            classify(&format!("commit {SHA} (HEAD -> main, origin/main)")),
            Target::Commit { sha, .. } if sha == SHA
        ));
        assert!(matches!(classify("3f2a9c"), Target::Path { loose: true, .. }), "too short");
        assert!(!matches!(classify(&format!("{SHA}0")), Target::Commit { .. }), "too long");
    }

    #[test]
    fn it_reads_hashes_of_up_to_64_characters_once_a_sha_256_repository_is_open() {
        for n in [7, 40, 41, 63, 64] {
            let text = format!("commit {}", &SHA256[..n]);
            assert!(matches!(super::classify(&text, true), Target::Commit { sha, .. } if sha == SHA256[..n]), "{n}");
        }
        assert!(!matches!(super::classify(&format!("{SHA256}0"), true), Target::Commit { .. }), "too long");
        assert!(matches!(classify(SHA256), Target::Path { loose: true, .. }), "a checksum, or a file named by one");
    }

    #[test]
    fn a_hash_takes_only_a_whole_decoration_after_it() {
        assert_eq!(classify(&format!("{SHA} (HEAD -> main")), Target::None, "unclosed");
        assert_eq!(classify(&format!("{SHA} (a) (b)")), Target::None, "two");
        assert_eq!(classify(&format!("{SHA} fix the bug")), Target::None);
        assert!(!matches!(classify(&format!("commit{SHA}")), Target::Commit { .. }), "no space after commit");
        assert!(matches!(classify(&format!("{SHA}   ()")), Target::Commit { .. }));
    }

    #[test]
    fn it_reads_relative_paths_with_their_lines() {
        assert_eq!(
            classify("src/app.php"),
            Target::Path {
                path: "src/app.php".into(),
                absolute: false,
                lines: None,
                loose: false,
                ref_name: Some("src/app.php".into())
            }
        );
        assert!(matches!(classify("src/app.php:12"), Target::Path { ref_name: None, .. }));
        assert_eq!(path("src/app.php:12"), rel("src/app.php", Some((12, 12))));
        assert_eq!(path("src/app.php:12-20"), rel("src/app.php", Some((12, 20))));
        assert_eq!(path("src/app.php:20-12"), rel("src/app.php", Some((12, 20))));
        assert_eq!(path("src/app.php:12:5"), rel("src/app.php", Some((12, 12))), "a column is no line");
        assert_eq!(path("src/app.php#L12"), rel("src/app.php", Some((12, 12))));
        assert_eq!(path("src/app.php#L12-L20"), rel("src/app.php", Some((12, 20))));
        assert_eq!(path("src/app.php#L20-12"), rel("src/app.php", Some((12, 20))));
        assert_eq!(path("src/app.php:0"), rel("src/app.php", None), "no line 0");
        assert_eq!(path("./src//lib/../app.php"), rel("src/app.php", None));
        assert_eq!(path("src/"), rel("src", None));
        assert!(matches!(classify("src/"), Target::Path { loose: false, .. }));
        assert_eq!(classify("../outside.txt"), Target::None);
        assert!(matches!(classify("README"), Target::Path { loose: true, ref_name: Some(r), .. } if r == "README"));
        assert!(matches!(classify("Makefile:12"), Target::Path { loose: true, lines: Some((12, 12)), .. }));
        assert!(matches!(classify("app.php"), Target::Path { loose: true, .. }));
    }

    #[test]
    fn it_reads_absolute_windows_and_file_url_paths() {
        assert_eq!(path("/home/ada/harbor/src/a.ts:4"), abs("/home/ada/harbor/src/a.ts", Some((4, 4))));
        assert_eq!(path("/home/ada/My Repo/a.ts"), abs("/home/ada/My Repo/a.ts", None));
        assert_eq!(path("/home/ada/harbor/../dock/./a.ts"), abs("/home/ada/dock/a.ts", None));
        assert_eq!(path("c:\\Users\\ada\\harbor\\src\\a.ts"), abs("C:/Users/ada/harbor/src/a.ts", None));
        assert_eq!(
            path("C:\\Users\\ada\\harbor\\src\\a.ts:12-14"),
            abs("C:/Users/ada/harbor/src/a.ts", Some((12, 14)))
        );
        assert_eq!(path("C:/x/a.ts:3:9"), abs("C:/x/a.ts", Some((3, 3))));
        assert_eq!(path("src\\a.ts"), rel("src/a.ts", None));
        assert_eq!(path("\\\\server\\share\\a.ts"), abs("//server/share/a.ts", None));
        assert_eq!(path("file:///home/ada/harbor/a%20b.ts"), abs("/home/ada/harbor/a b.ts", None));
        assert_eq!(path("file:///C:/x/a.ts"), abs("C:/x/a.ts", None));
        assert_eq!(path("file:///home/ada/a.ts#L3-L5"), abs("/home/ada/a.ts", Some((3, 5))));
        assert_eq!(path("FILE:///home/ada/a.ts"), abs("/home/ada/a.ts", None));
    }

    #[test]
    fn it_reads_ref_names_short_mrs_and_ignores_other_text() {
        assert!(matches!(classify("main"), Target::Path { loose: true, ref_name: Some(r), .. } if r == "main"));
        assert!(
            matches!(classify("origin/feature/x"), Target::Path { ref_name: Some(r), .. } if r == "origin/feature/x")
        );
        assert!(matches!(classify("feature..x"), Target::Path { ref_name: None, .. }));
        assert!(matches!(classify("!12"), Target::Forge(_)));
        assert!(matches!(classify("#7"), Target::Forge(_)));
        assert!(matches!(classify("harbor/other!12"), Target::Forge(_)));
        assert!(!matches!(classify("!12a"), Target::Forge(_)));
        assert!(matches!(classify("https://github.com/octo-org/dock/pull/7"), Target::Forge(_)));
        for none in [
            "https://github.com/octo-org/dock",
            "https://example.com/a/b",
            "mailto:a@example.test",
            "ftp://example.test/x",
            "notes:abc",
            "fix the bug in src/a.ts",
            "   \n \n",
            "a sentence here\nsrc/a.ts",
        ] {
            assert_eq!(classify(none), Target::None, "{none}");
        }
        assert_eq!(classify(&format!("src/{}", "a".repeat(5000))), Target::None, "too long");
        assert!(matches!(classify(&format!("\n  {SHA}\nsecond line\n")), Target::Commit { sha, .. } if sha == SHA));
    }

    #[test]
    fn a_tracked_file_comes_before_a_tracked_folder_by_its_own_spelling() {
        let files: Vec<String> = ["README.md", "docs/guide.md", "src/a.rs"].map(String::from).to_vec();
        assert_eq!(tracked(&files, "src/a.rs", false), Some(Found::File("src/a.rs".into())));
        assert_eq!(tracked(&files, "docs", false), Some(Found::Folder("docs".into())));
        assert_eq!(tracked(&files, "doc", false), None, "a name's start is no folder");
        assert_eq!(tracked(&files, "readme.md", false), None);
        assert_eq!(tracked(&files, "readme.md", true), Some(Found::File("README.md".into())));
        assert_eq!(tracked(&files, "DOCS", true), Some(Found::Folder("docs".into())));
        assert_eq!(tracked(&files, "build", true), None);

        // A Windows remote's worktree, whatever this machine is.
        assert!(ignores_case("C:\\repos\\shop"));
        assert_eq!(path_key("c:/Repos/shop/"), path_key("C:\\repos\\shop"));
    }

    #[test]
    fn a_hash_no_open_repository_has_names_the_active_one_and_counts_the_rest() {
        let one = [(1, "harbour".to_string())];
        assert_eq!(no_commit("abcdef0", &one, 0), "No commit abcdef0 in harbour");
        let three = [(1, "harbour".to_string()), (2, "ferry".to_string()), (3, "lights".to_string())];
        assert_eq!(
            no_commit(&"a".repeat(40), &three, 1),
            "No commit aaaaaa in harbour or 2 other open repositories; 1 tab not loaded yet"
        );
        assert_eq!(path_key("/home/x/repo/"), "/home/x/repo");
    }
}
