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
    /// `loose`: one relative name with no folder, which could as well be any word.
    Path {
        path: String,
        absolute: bool,
        line: Option<u32>,
        loose: bool,
        ref_name: Option<String>,
    },
    Ref(String),
    Forge(crate::forge::goto::ForgeTarget),
    None,
}

fn is_hash(s: &str) -> bool {
    (7..=40).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit())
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

fn path_of(s: &str) -> Option<Target> {
    let (mut p, mut line) = (s, None);
    if let Some((rest, n)) = s.rsplit_once(':')
        && let Ok(n) = n.split('-').next().unwrap_or(n).trim_start_matches('L').parse::<u32>()
        && n >= 1
    {
        p = rest;
        line = Some(n);
    } else if let Some((rest, n)) = s.rsplit_once("#L")
        && let Ok(n) = n.split('-').next().unwrap_or(n).parse::<u32>()
    {
        p = rest;
        line = Some(n);
    }
    if p.is_empty() || p.chars().any(|c| "\0<>|\"*?".contains(c)) {
        return None;
    }
    let absolute = p.starts_with('/');
    if !absolute && p.chars().any(char::is_whitespace) {
        return None;
    }
    let trimmed = p.trim_end_matches('/').trim_start_matches("./");
    if trimmed.is_empty() {
        return None;
    }
    let loose = !absolute && !trimmed.contains('/');
    Some(Target::Path {
        path: trimmed.to_string(),
        absolute,
        line,
        loose,
        ref_name: if line.is_none() { ref_name(s) } else { None },
    })
}

/// `classify`: what the clipboard's first line names.
fn classify(text: &str) -> Target {
    if text.len() > 4096 {
        return Target::None;
    }
    let Some(s) = text.lines().map(str::trim).find(|l| !l.is_empty()) else { return Target::None };
    if let Some(p) = s.strip_prefix("file://") {
        return path_of(p).unwrap_or(Target::None);
    }
    if s.contains("://") {
        return crate::forge::goto::classify_url(s).map_or(Target::None, Target::Forge);
    }
    if let Some(scheme) = s.split_once(':').map(|p| p.0)
        && scheme.len() > 1
        && scheme.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c))
        && !s[scheme.len() + 1..].starts_with(|c: char| c.is_ascii_digit())
    {
        return Target::None;
    }
    let rest = s.strip_prefix("commit ").map_or(s, str::trim);
    let word = rest.split_whitespace().next().unwrap_or(rest);
    let tail_ok = rest == word || rest[word.len()..].trim_start().starts_with('(');
    if is_hash(word) && tail_ok {
        let digits = word.bytes().all(|b| b.is_ascii_digit());
        let letters = word.bytes().all(|b| matches!(b, b'a'..=b'f' | b'A'..=b'F'));
        return Target::Commit { sha: word.to_lowercase(), ref_name: ref_name(s), loose: digits || letters };
    }
    // `!12`, `#12`, `group/project!12` are MRs.
    if let Some(t) = crate::forge::goto::classify_short(s) {
        return Target::Forge(t);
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

    pub(crate) fn go_to_text(&mut self, text: &str, cx: &mut Context<Self>) {
        match classify(text) {
            Target::None => {}
            Target::Forge(t) => self.go_to_forge(t, cx),
            Target::Ref(name) => {
                if let Some(tip) = self.ref_tip(&name) {
                    self.go_to_sha_place(&tip, cx);
                }
            }
            Target::Commit { sha, ref_name, loose } => self.go_to_commit_text(sha, ref_name, loose, cx),
            Target::Path { path, absolute, line, loose, ref_name } => {
                self.go_to_path(path, absolute, line, loose, ref_name, cx)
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
        let (api, wanted, order) = (self.api.clone(), sha.clone(), searched.clone());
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
                    if this.in_graph(&full) {
                        return this.go_to_sha_place(&full, cx);
                    }
                    if let Some(limit) = v["limit"].as_u64() {
                        return this.load_deep(repo, limit as u32, Some(full), cx);
                    }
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

    fn go_to_path(
        &mut self,
        path: String,
        absolute: bool,
        line: Option<u32>,
        loose: bool,
        ref_name: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let rel = if absolute {
            let Some((i, worktree, rel)) = self.worktree_of(&path) else {
                return self.show_toast(format!("{path} isn't in an open repository"), cx);
            };
            self.set_active_tab(i, cx);
            self.switch_worktree(worktree, cx);
            if rel.is_empty() {
                return;
            }
            rel
        } else {
            path.clone()
        };
        // An Open tab active: a relative path names nothing (web: `resolvePath`).
        let Some(tab) = self.tabs.get(self.active).filter(|t| !t.is_open_tab()) else { return };
        let worktree = tab.worktree.clone();
        let (repo, name, api, at, query) = (tab.id, tab.name.clone(), self.api.clone(), rel.clone(), worktree.clone());
        let kind = self.rt.spawn(async move {
            api.dispatch(Request::WorktreePathKind { repo: crate::app::core_repo(repo), worktree: query, path: at })
                .await
        });
        cx.spawn(async move |this, cx| {
            let kind = match kind.await {
                Ok(Ok(v)) => v.as_str().map(str::to_string),
                _ => None,
            };
            this.update(cx, |this, cx| match kind.as_deref() {
                Some("file") => this.open_pasted_file(&rel, line, cx),
                Some(_) => this.reveal_pasted_folder(&rel, cx),
                None => {
                    if let Some(tip) = ref_name.as_ref().and_then(|r| this.ref_tip(r)) {
                        return this.go_to_sha_place(&tip, cx);
                    }
                    if !loose {
                        this.show_toast(format!("No file {rel} in {name}"), cx);
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    /// Opens a file of the working tree, in its File View.
    pub(crate) fn open_worktree_file(&mut self, path: &str, cx: &mut Context<Self>) {
        self.record_file_place(path, "worktree");
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let file = crate::details::file_in_worktree(path, &tab.worktree);
        tab.history = None;
        tab.diff = Some(crate::diff::view::DiffState::carrying(file, tab.diff.as_ref()));
        if let Some(d) = tab.diff.as_mut() {
            d.view = crate::diff::view::ViewKind::File;
        }
        tab.sidebar_open = false;
        self.read_contents(false, cx);
        cx.notify();
    }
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
    if cfg!(any(windows, target_os = "macos")) { s.to_lowercase() } else { s }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn it_reads_what_the_clipboard_names() {
        assert_eq!(
            classify("5df155c1"),
            Target::Commit { sha: "5df155c1".into(), ref_name: Some("5df155c1".into()), loose: false }
        );
        assert_eq!(classify("commit ABCDEF0"), Target::Commit { sha: "abcdef0".into(), ref_name: None, loose: false });
        assert!(matches!(classify("deadbeef"), Target::Commit { loose: true, .. }));
        assert!(matches!(classify("1234567"), Target::Commit { loose: true, .. }));
        assert_eq!(
            classify("src/main.rs:12"),
            Target::Path { path: "src/main.rs".into(), absolute: false, line: Some(12), loose: false, ref_name: None }
        );
        assert_eq!(
            classify("feature/x"),
            Target::Path {
                path: "feature/x".into(),
                absolute: false,
                line: None,
                loose: false,
                ref_name: Some("feature/x".into())
            }
        );
        assert!(matches!(classify("README"), Target::Path { loose: true, .. }));
        assert_eq!(classify("https://example.com/a/b"), Target::None);
        assert!(matches!(classify("!12"), Target::Forge(_)));
        assert!(matches!(classify("group/project#3"), Target::Forge(_)));
        assert_eq!(classify("mailto:a@example.com"), Target::None);
        assert_eq!(classify("   \n  "), Target::None);
        assert_eq!(classify("a sentence with words"), Target::None);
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
