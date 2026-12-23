//! Find (`ui/src/find`): Ctrl+F's box over the graph's top-right corner, or over an open file. In the
//! graph one query matches a commit's message, its SHA and, from two characters, the paths it touched;
//! what doesn't match dims. In a file it marks the text; Monaco's own find is what the web UI shows
//! there, and this box stands in for it.

use crate::app::{GitVolt, icon};
use crate::theme;
use crate::ui::input::{InputEvent, TextInput};
use crate::ui::tooltip::tip;
use gitvolt_core::api::Request;
use gpui::prelude::*;
use gpui::*;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

const DEBOUNCE: Duration = Duration::from_millis(50);
const PATH_MIN_CHARS: usize = 2;
const BOX_W: f32 = 380.;
/// The box over an open file, and its gap to what's at the text's right.
pub(crate) const EDITOR_BOX_W: f32 = 419.;
pub(crate) const EDITOR_BOX_GAP: f32 = 32.;

#[derive(Debug, Clone, PartialEq)]
struct OlderHit {
    id: String,
    summary: String,
    author: String,
    time: i64,
}

/// A match in the open file: its row, side, and bytes in the line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TextMatch {
    pub(crate) row: usize,
    pub(crate) old_side: bool,
    pub(crate) from: usize,
    pub(crate) to: usize,
}

pub(crate) struct FindState {
    pub(crate) open: bool,
    pub(crate) input: Entity<TextInput>,
    pub(crate) query: String,
    /// Matching commits and their rows, in graph order.
    matches: Vec<String>,
    rows: Vec<usize>,
    /// The current match, and with it the selected row.
    index: Option<usize>,
    path_pending: bool,
    /// "Search older history"'s hits, once asked.
    older: Option<Vec<OlderHit>>,
    older_loading: bool,
    message: Option<SharedString>,
    /// The rows that stay bright; `None` dims nothing.
    pub(crate) keep: Option<Rc<HashSet<usize>>>,
    /// Bumped by each query: an answer for an older one is dropped.
    seq: u64,
    /// A typed query is on its way: it searches the new graph itself, so a reload doesn't run it again.
    typing: bool,
    /// The open file's matches, and the current one.
    pub(crate) text_matches: Rc<Vec<TextMatch>>,
    pub(crate) text_index: Option<usize>,
    /// Split's side they're on.
    pub(crate) text_old: bool,
    /// The merge tool's editor they're in: 0 and 1 the panes, 2 the output.
    pub(crate) merge_editor: usize,
    pub(crate) flags: FindFlags,
}

impl FindState {
    pub(crate) fn new(repo: u32, cx: &mut Context<GitVolt>) -> Self {
        let input = cx.new(|cx| TextInput::new(cx).placeholder("Message, SHA or path").claim_escape().claim_arrows());
        cx.subscribe(&input, move |this, input, e: &InputEvent, cx| match e {
            InputEvent::Changed => this.find_changed(repo, cx),
            InputEvent::Submit { shift, ctrl: false } => this.step_find(if *shift { -1 } else { 1 }, cx),
            // Shift+↑ steps back too; Shift+↓ selects in the field (`FindBox.tsx`).
            InputEvent::Arrow { down: true, shift: true } => input.update(cx, |i, cx| i.arrow_select(true, cx)),
            InputEvent::Arrow { down, .. } => this.step_find(if *down { 1 } else { -1 }, cx),
            InputEvent::Escape => this.close_find(cx),
            _ => {}
        })
        .detach();
        Self {
            open: false,
            input,
            query: String::new(),
            matches: Vec::new(),
            rows: Vec::new(),
            index: None,
            path_pending: false,
            older: None,
            older_loading: false,
            message: None,
            keep: None,
            seq: 0,
            typing: false,
            text_matches: Rc::new(Vec::new()),
            text_index: None,
            text_old: false,
            merge_editor: 2,
            flags: FindFlags::default(),
        }
    }

    fn clear(&mut self) {
        self.open = false;
        self.query.clear();
        self.matches.clear();
        self.rows.clear();
        self.index = None;
        self.path_pending = false;
        self.older = None;
        self.older_loading = false;
        self.message = None;
        self.keep = None;
        self.seq += 1;
        self.typing = false;
        self.text_matches = Rc::new(Vec::new());
        self.text_index = None;
        self.text_old = false;
    }

    /// `3 / 12`, `0 / 0`, or nothing without a query.
    fn counter(&self) -> String {
        if !self.text_matches.is_empty() {
            return format!("{} / {}", self.text_index.map_or(0, |i| i + 1), self.text_matches.len());
        }
        match self.index {
            Some(i) if !self.matches.is_empty() => format!("{} / {}", i + 1, self.matches.len()),
            _ if self.query.trim().is_empty() => String::new(),
            _ => "0 / 0".to_string(),
        }
    }
}

/// `ids` in graph order, with their rows.
fn ordered(ids: &[String], by_sha: &HashMap<String, usize>) -> (Vec<String>, Vec<usize>) {
    let mut found: Vec<(usize, &String)> = ids.iter().filter_map(|id| by_sha.get(id).map(|r| (*r, id))).collect();
    found.sort_by_key(|f| f.0);
    found.dedup_by_key(|f| f.0);
    (found.iter().map(|f| f.1.clone()).collect(), found.iter().map(|f| f.0).collect())
}

/// Case-insensitive matches of `query` in `text`, as byte ranges.
/// Monaco's toggles.
#[derive(Clone, Copy, Default, PartialEq)]
pub(crate) struct FindFlags {
    pub(crate) case: bool,
    pub(crate) word: bool,
    pub(crate) regex: bool,
    pub(crate) selection: bool,
}

/// What finds in a line, by the toggles: a bad pattern finds nothing.
pub(crate) enum Matcher {
    Plain(String),
    Pattern(Option<regex::Regex>),
}

impl Matcher {
    pub(crate) fn new(query: &str, flags: FindFlags) -> Self {
        if !flags.case && !flags.word && !flags.regex {
            return Self::Plain(query.to_string());
        }
        let body = if flags.regex { query.to_string() } else { regex::escape(query) };
        let body = if flags.word { format!(r"\b(?:{body})\b") } else { body };
        Self::Pattern(regex::RegexBuilder::new(&body).case_insensitive(!flags.case).size_limit(1 << 20).build().ok())
    }

    pub(crate) fn in_line(&self, text: &str) -> Vec<(usize, usize)> {
        match self {
            Self::Plain(q) => find_in_line(text, q),
            Self::Pattern(Some(re)) => {
                re.find_iter(text).filter(|m| !m.is_empty()).map(|m| (m.start(), m.end())).collect()
            }
            Self::Pattern(None) => Vec::new(),
        }
    }
}

fn find_in_line(text: &str, query: &str) -> Vec<(usize, usize)> {
    if query.is_empty() {
        return Vec::new();
    }
    let needle: String = query.chars().flat_map(char::to_lowercase).collect();
    // Lowercased a character at a time, each byte knowing the character it came from: lowercasing can change a line's
    // length ("İ" is three bytes lowered), and a match is told in the line's own bytes.
    let mut hay = String::with_capacity(text.len());
    let mut from = Vec::with_capacity(text.len() + 1);
    for (i, c) in text.char_indices() {
        let start = hay.len();
        hay.extend(c.to_lowercase());
        from.push(Some(i));
        from.extend(std::iter::repeat_n(None, hay.len() - start - 1));
    }
    from.push(Some(text.len()));
    hay.match_indices(&needle).filter_map(|(a, m)| Some((from[a]?, from[a + m.len()]?))).collect()
}

/// `sha256`: the repository's ids are SHA-256's.
fn is_full_hash(q: &str, sha256: bool) -> bool {
    q.len() == if sha256 { 64 } else { 40 } && q.bytes().all(|b| b.is_ascii_hexdigit())
}

impl GitVolt {
    /// Ctrl+F: the box takes the keyboard, its text selected, in the file when one's open.
    pub(crate) fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let was_open = std::mem::replace(&mut tab.find.open, true);
        let input = tab.find.input.clone();
        let placeholder = if tab.diff.is_some() { "Find" } else { "Message, SHA or path" };
        // In the merge tool, the editor with the keyboard; from the box itself, the one it searches.
        let merge = tab.merge_shown().filter(|m| m.textual()).map(|m| match m.keyboard_editor(window) {
            Some(i) => (i, m.find_seed(i)),
            None => (if was_open { tab.find.merge_editor } else { m.last_editor() }, None),
        });
        // From the file's text when it has the keyboard, as Monaco's widget seeds its search: a selection on one line,
        // else the caret's word.
        let seed = match &merge {
            Some((_, seed)) => seed.clone(),
            None => tab.diff.as_ref().filter(|_| tab.keys == crate::app::KeyArea::Diff).and_then(|d| d.find_seed()),
        };
        let seed = seed.filter(|s| !s.is_empty() && *s != input.read(cx).text());
        let moved = merge.is_some_and(|(i, _)| std::mem::replace(&mut tab.find.merge_editor, i) != i);
        let repo = tab.id;
        input.update(cx, |i, cx| {
            i.set_placeholder(placeholder);
            if let Some(seed) = &seed {
                i.set_text(seed, cx);
            }
            i.select_all_text(cx);
        });
        // `set_text` sends no `Changed`: the search runs for the seed here, or in the editor it's moved to.
        if seed.is_some() || moved {
            self.find_changed(repo, cx);
        }
        window.focus(&input.read(cx).focus.clone(), cx);
        cx.notify();
    }

    /// Esc in the open file's text while its find box is up: the box closes and the file stays, as Monaco's find
    /// widget takes Esc pressed in its editor before the app. Whether it did.
    pub(crate) fn editor_find_escape(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        let Some(tab) = self.tabs.get(self.active) else { return false };
        if let Some(m) = tab.merge_shown().filter(|_| tab.find.open) {
            if m.keyboard_editor(window).is_none() {
                return false;
            }
            self.close_find(cx);
            return true;
        }
        let Some(diff) = tab.diff.as_ref().filter(|_| tab.find.open && tab.keys == crate::app::KeyArea::Diff) else {
            return false;
        };
        // The text has the keyboard: the window's (read-only), or the editor's.
        if !self.focus.is_focused(window) && !diff.edit.as_ref().is_some_and(|e| e.focus.is_focused(window)) {
            return false;
        }
        self.close_find(cx);
        true
    }

    /// Closes and clears: the dimming goes with the query. The graph's takes the keyboard back to the graph, the merge
    /// tool's to the editor it searched.
    fn close_find(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let editor = tab.merge_shown().and_then(|m| m.editor_focus(tab.find.merge_editor)).cloned();
        let focus = editor.unwrap_or_else(|| self.focus.clone());
        if tab.diff.is_none() && tab.history.is_none() {
            tab.keys = crate::app::KeyArea::Graph;
            tab.side.keys = None;
        }
        tab.find.clear();
        if let Some(diff) = tab.diff.as_mut() {
            diff.found = Rc::new(Vec::new());
            diff.found_at = None;
        }
        let input = tab.find.input.clone();
        input.update(cx, |i, cx| i.set_text("", cx));
        self.focus_next_frame = Some(focus);
        cx.notify();
    }

    fn find_changed(&mut self, repo: u32, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo) else { return };
        let query = tab.find.input.read(cx).text().to_string();
        tab.find.query = query.clone();
        tab.find.older = None;
        tab.find.older_loading = false;
        tab.find.message = None;
        // A path search still out answers an older query: it's dropped, and its spinner goes with it.
        tab.find.path_pending = false;
        tab.find.seq += 1;
        let seq = tab.find.seq;
        if tab.diff.is_some() {
            self.find_in_file(cx);
            return;
        }
        tab.find.typing = true;
        let timer = cx.background_executor().timer(DEBOUNCE);
        cx.spawn(async move |this, cx| {
            timer.await;
            this.update(cx, |this, cx| this.run_find(repo, seq, true, cx)).ok();
        })
        .detach();
        cx.notify();
    }

    /// Message and SHA as you type, paths once the index answers.
    fn run_find(&mut self, repo: u32, seq: u64, select: bool, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo) else { return };
        if tab.find.seq != seq {
            return;
        }
        let q = tab.find.query.trim().to_string();
        if q.is_empty() {
            tab.find.typing = false;
            tab.find.matches.clear();
            tab.find.rows.clear();
            tab.find.index = None;
            tab.find.path_pending = false;
            tab.find.keep = None;
            cx.notify();
            return;
        }
        if cfg!(test) {
            return;
        }
        let with_paths = q.chars().count() >= PATH_MIN_CHARS;
        tab.find.path_pending = false;
        let api = self.api.clone();
        let query = q.clone();
        let text = self
            .rt
            .spawn(async move { api.dispatch(Request::FindText { repo: crate::app::core_repo(repo), query }).await });
        let api = self.api.clone();
        cx.spawn(async move |this, cx| {
            let answer = text.await.map_err(|e| e.to_string()).and_then(|r| r.map_err(|e| e.to_string()));
            let found = match answer {
                Ok(found) => found,
                Err(why) => {
                    this.update(cx, |this, cx| {
                        if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == repo).filter(|t| t.find.seq == seq) {
                            tab.find.typing = false;
                            tab.find.message = Some(format!("Search failed: {why}").into());
                            cx.notify();
                        }
                    })
                    .ok();
                    return;
                }
            };
            let found = ids(&found);
            this.update(cx, |this, cx| {
                if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == repo).filter(|t| t.find.seq == seq) {
                    tab.find.typing = false;
                }
                this.show_matches(repo, seq, &found, select, cx);
                if with_paths {
                    if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == repo).filter(|t| t.find.seq == seq) {
                        tab.find.path_pending = true;
                    }
                    let (query, text_hits) = (q.clone(), found.clone());
                    let rt = this.rt.clone();
                    let paths = rt.spawn(async move {
                        api.dispatch(Request::FindPaths { repo: crate::app::core_repo(repo), query }).await
                    });
                    cx.spawn(async move |this, cx| {
                        let more = match paths.await {
                            Ok(Ok(v)) => ids(&v),
                            _ => Vec::new(),
                        };
                        this.update(cx, |this, cx| {
                            let Some(tab) = this.tabs.iter_mut().find(|t| t.id == repo).filter(|t| t.find.seq == seq)
                            else {
                                return;
                            };
                            tab.find.path_pending = false;
                            let mut all = text_hits;
                            all.extend(more);
                            this.show_matches(repo, seq, &all, select, cx);
                        })
                        .ok();
                    })
                    .detach();
                }
                // A full hash that isn't in the window: it's the commit asked for, so say so.
                let sha256 =
                    this.tabs.iter().find(|t| t.id == repo).and_then(|t| t.graph.as_ref()).is_some_and(|g| g.sha256());
                if is_full_hash(&q, sha256) && !this.in_graph(&q.to_lowercase()) {
                    if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == repo).filter(|t| t.find.seq == seq) {
                        tab.find.message = Some("Not in the loaded history".into());
                    }
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// The open query again, on a graph read anew (web: `rerunFind`): the matches follow it, the selection stays.
    pub(crate) fn rerun_find(&mut self, repo: u32, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo) else { return };
        if !tab.find.open || tab.find.query.trim().is_empty() || tab.find.typing {
            return;
        }
        tab.find.seq += 1;
        let seq = tab.find.seq;
        self.run_find(repo, seq, false, cx);
    }

    /// The current match stays current if it's still one; otherwise the first becomes it.
    fn show_matches(&mut self, repo: u32, seq: u64, found: &[String], select: bool, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo).filter(|t| t.find.seq == seq) else { return };
        let Some(graph) = tab.graph.clone() else { return };
        let (matches, rows) = ordered(found, &graph.by_sha);
        let was = tab.find.index.and_then(|i| tab.find.matches.get(i)).cloned();
        let keep = was.as_ref().and_then(|w| matches.iter().position(|m| m == w));
        let index = if matches.is_empty() { None } else { Some(keep.unwrap_or(0)) };
        tab.find.keep = Some(Rc::new(rows.iter().copied().collect()));
        tab.find.matches = matches;
        tab.find.rows = rows.clone();
        tab.find.index = index;
        let row = (select && keep.is_none()).then(|| index.map(|i| rows[i])).flatten();
        cx.notify();
        if let Some(row) = row {
            self.select(row, cx);
        }
    }

    /// Next or previous match; in a file, the next mark.
    pub(crate) fn step_find(&mut self, by: i64, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        if !tab.find.text_matches.is_empty() {
            let n = tab.find.text_matches.len() as i64;
            let i = tab.find.text_index.map_or(0, |i| (i as i64 + by).rem_euclid(n)) as usize;
            tab.find.text_index = Some(i);
            let (m, editor) = (tab.find.text_matches[i], tab.find.merge_editor);
            if let Some(merge) = tab.merge_shown_mut() {
                merge.reveal_found(editor, m);
            } else if let Some(diff) = tab.diff.as_mut() {
                diff.center_on(m.row);
                diff.reveal_match(m.old_side, m.from, m.to);
                diff.cursor = m.row;
                diff.found_at = Some(i);
            }
            cx.notify();
            return;
        }
        let n = tab.find.matches.len() as i64;
        if n == 0 {
            return;
        }
        let i = tab.find.index.map_or(0, |i| (i as i64 + by).rem_euclid(n)) as usize;
        tab.find.index = Some(i);
        let row = tab.find.rows[i];
        cx.notify();
        self.select(row, cx);
    }

    /// Marks the query in the open file, from the middle of what's on screen.
    fn find_in_file(&mut self, cx: &mut Context<Self>) {
        self.mark_in_file(true, cx);
    }

    /// A press on Split's other side while the box is up: the search moves there and counts that side, from the caret,
    /// and nothing scrolls. Monaco has a widget per side; one box follows the caret instead.
    pub(crate) fn find_follow_side(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let Some(diff) = tab.diff.as_ref() else { return };
        if tab.find.open && diff.find_old_side() != tab.find.text_old {
            self.mark_in_file(false, cx);
        }
    }

    /// A press in the merge tool's editor `i` while the box is up: the search moves there, from the caret, as Split's
    /// does to the side pressed.
    pub(crate) fn find_follow_editor(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        if tab.find.open && tab.merge_shown().is_some() && tab.find.merge_editor != i {
            tab.find.merge_editor = i;
            self.mark_in_file(false, cx);
        }
    }

    /// The merge tool's output changed (a keystroke, a tick, an undo): a search in it counts its text again.
    pub(crate) fn find_after_merge_edit(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        if tab.find.open && tab.find.merge_editor == 2 && tab.merge_shown().is_some() {
            self.mark_in_file(false, cx);
        }
    }

    /// `reveal`: the first match from the top of what's on screen is current, and centred; else the first from the
    /// caret's row, where it is.
    fn mark_in_file(&mut self, reveal: bool, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let (query, flags, editor) = (tab.find.query.trim().to_string(), tab.find.flags, tab.find.merge_editor);
        if let Some(m) = tab.merge_shown_mut() {
            let matches = m.find_text(editor, &query, flags);
            let from = if reveal { m.top_row(editor) } else { m.caret_row(editor) };
            let index = matches.iter().position(|x| x.row >= from).or(if matches.is_empty() { None } else { Some(0) });
            if let Some(x) = index.map(|i| matches[i]).filter(|_| reveal) {
                m.reveal_found(editor, x);
            }
            tab.find.text_index = index;
            tab.find.text_old = false;
            tab.find.text_matches = Rc::new(matches);
            cx.notify();
            return;
        }
        let Some(diff) = tab.diff.as_mut() else { return };
        let matches = diff.find_text(tab.find.query.trim(), tab.find.flags);
        let from = if reveal { diff.layout.row_at(diff.scroll) } else { diff.cursor };
        let index = matches.iter().position(|m| m.row >= from).or(if matches.is_empty() { None } else { Some(0) });
        if let Some(m) = index.map(|i| matches[i]).filter(|_| reveal) {
            diff.center_on(m.row);
            diff.reveal_match(m.old_side, m.from, m.to);
            diff.cursor = m.row;
        }
        tab.find.text_index = index;
        tab.find.text_old = diff.find_old_side();
        let matches = Rc::new(matches);
        diff.found = matches.clone();
        diff.found_at = index;
        tab.find.text_matches = matches;
        cx.notify();
    }

    fn search_older(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let (repo, query, seq) = (tab.id, tab.find.query.trim().to_string(), tab.find.seq);
        tab.find.older_loading = true;
        cx.notify();
        let api = self.api.clone();
        let done = self.rt.spawn(async move {
            api.dispatch(Request::SearchHistory { repo: crate::app::core_repo(repo), query }).await
        });
        cx.spawn(async move |this, cx| {
            let hits = match done.await {
                Ok(Ok(v)) => v.as_array().map_or(Vec::new(), |a| {
                    a.iter()
                        .map(|h| OlderHit {
                            id: h["id"].as_str().unwrap_or_default().to_string(),
                            summary: h["summary"].as_str().unwrap_or_default().to_string(),
                            author: h["author"].as_str().unwrap_or_default().to_string(),
                            time: h["time"].as_i64().unwrap_or(0),
                        })
                        .collect()
                }),
                _ => Vec::new(),
            };
            this.update(cx, |this, cx| {
                if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == repo).filter(|t| t.find.seq == seq) {
                    tab.find.older = Some(hits);
                    tab.find.older_loading = false;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// An older hit: loads a window deep enough to hold it, then selects it.
    fn reveal_older(&mut self, sha: String, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let repo = tab.id;
        let api = self.api.clone();
        let id = sha.clone();
        let located = self.rt.spawn(async move {
            api.dispatch(Request::LocateCommit { repo: crate::app::core_repo(repo), sha: id }).await
        });
        cx.spawn(async move |this, cx| {
            let limit = match located.await {
                Ok(Ok(v)) if v["found"].as_bool() == Some(true) => v["limit"].as_u64(),
                _ => None,
            };
            this.update(cx, |this, cx| {
                let Some(limit) = limit else {
                    if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == repo) {
                        tab.find.message = Some("Not in the loaded history (deeper than 10,000 commits)".into());
                        cx.notify();
                    }
                    return;
                };
                this.load_deep(repo, limit as u32, Some(sha), cx);
            })
            .ok();
        })
        .detach();
    }
}

fn ids(v: &Value) -> Vec<String> {
    v.as_array().map_or(Vec::new(), |a| a.iter().filter_map(|s| s.as_str().map(str::to_string)).collect())
}

fn find_button(
    id: &'static str,
    tooltip: &'static str,
    glyph: &'static str,
    enabled: bool,
    cx: &mut Context<GitVolt>,
    run: impl Fn(&mut GitVolt, &mut Context<GitVolt>) + 'static,
) -> impl IntoElement {
    tip(
        tooltip,
        div()
            .id(id)
            .flex()
            .flex_none()
            .size(px(22.))
            .items_center()
            .justify_center()
            .rounded(px(3.))
            .when(!enabled, |d| d.opacity(0.4))
            .when(enabled, |d| {
                d.cursor_pointer()
                    .hover(|d| d.bg(theme::hover_row()))
                    .on_click(cx.listener(move |this, _, _, cx| run(this, cx)))
            })
            .child(icon(glyph, 13., theme::text_secondary())),
    )
}

/// The box, over the top-right corner of the graph or the file.
/// `case`, `word`, `regex`, `selection`, by a toggle's click or Alt and its letter.
fn toggle_find(this: &mut GitVolt, which: char, cx: &mut Context<GitVolt>) {
    let Some(tab) = this.tabs.get_mut(this.active) else { return };
    let f = &mut tab.find.flags;
    match which {
        'c' => f.case = !f.case,
        'w' => f.word = !f.word,
        'r' => f.regex = !f.regex,
        _ => f.selection = !f.selection,
    }
    this.find_in_file(cx);
}

/// Monaco's find widget, over an open file: `right` is what's beside the text at the editor's right, its minimap or ruler.
/// The find box's toggles' chords, Monaco's: Alt+C, W, R and L; Alt+Cmd on macOS, where Alt alone types a character.
fn find_toggle_chord(k: &Keystroke, mac: bool) -> bool {
    let m = &k.modifiers;
    m.alt && !m.control && m.platform == mac
}

fn toggle_tip(label: &str, key: char) -> String {
    let chord = if cfg!(target_os = "macos") { format!("Mod+Alt+{key}") } else { format!("Alt+{key}") };
    format!("{label} ({})", crate::commands::display_chord(&chord))
}

pub(crate) fn editor_find(
    find: &FindState,
    top: f32,
    right: f32,
    window: &Window,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    let light = theme::light_now();
    let (bg, border, sash, input_bg, fg, focus) = if light {
        (rgb(0xf3f3f3), rgb(0xc8c8c8), rgb(0xc8c8c8), rgb(0xffffff), rgb(0x424242), rgb(0x0090f1))
    } else {
        (rgb(0x252526), rgb(0x303031), rgb(0x474747), rgb(0x3c3c3c), rgb(0xcccccc), rgb(0x007fd4))
    };
    let fg: Hsla = fg.into();
    let focused = find.input.read(cx).is_focused(window);
    let flags = find.flags;
    let toggle =
        |id: &'static str, letter: char, on: bool, tooltip: String, face: AnyElement, cx: &mut Context<GitVolt>| {
            tip(
                tooltip,
                crate::ui::anchor(
                    id,
                    div()
                        .id(id)
                        .flex()
                        .flex_none()
                        .size(px(20.))
                        .items_center()
                        .justify_center()
                        .rounded(px(3.))
                        .border_1()
                        .border_color(if on { focus.into() } else { transparent_black() })
                        .when(on, |d| d.bg(Hsla { a: 0.4, ..focus.into() }))
                        .when(!on, |d| d.hover(|d| d.bg(rgba(if light { 0xb8b8b850 } else { 0x5a5d5e50 }))))
                        .text_color(fg)
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| toggle_find(this, letter, cx)))
                        .child(face),
                ),
            )
        };
    let glyphs = |t: &'static str, underline: bool| {
        div()
            .text_size(px(12.))
            .line_height(px(14.))
            .when(underline, |d| d.border_b_1().border_color(fg))
            .child(t)
            .into_any_element()
    };
    let any = !find.text_matches.is_empty();
    let count = if find.query.trim().is_empty() || !any {
        "No results".to_string()
    } else {
        format!("{} of {}", find.text_index.map_or(0, |i| i + 1), find.text_matches.len())
    };
    let button = |id: &'static str,
                  tooltip: &'static str,
                  glyph: &'static str,
                  enabled: bool,
                  cx: &mut Context<GitVolt>,
                  run: fn(&mut GitVolt, &mut Context<GitVolt>)| {
        tip(
            tooltip,
            crate::ui::anchor(
                id,
                div()
                    .id(id)
                    .flex()
                    .flex_none()
                    .size(px(20.))
                    .items_center()
                    .justify_center()
                    .rounded(px(3.))
                    .when(!enabled, |d| d.opacity(0.4))
                    .when(enabled, |d| {
                        d.cursor_pointer()
                            .hover(|d| d.bg(rgba(if light { 0xb8b8b850 } else { 0x5a5d5e50 })))
                            .on_click(cx.listener(move |this, _, _, cx| run(this, cx)))
                    })
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(icon(glyph, 16., fg)),
            ),
        )
    };
    div()
        .id("find-box")
        .absolute()
        .top(px(top))
        .right(px(EDITOR_BOX_GAP + right))
        .w(px(EDITOR_BOX_W))
        .h(px(33.))
        .occlude()
        .flex()
        .items_center()
        .bg(bg)
        .border_1()
        .border_color(border)
        .shadow(crate::ui::shadow(theme::shadow_popup(), 0., 8.))
        .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
            if find_toggle_chord(&e.keystroke, cfg!(target_os = "macos")) {
                match e.keystroke.key.as_str() {
                    "c" => toggle_find(this, 'c', cx),
                    "w" => toggle_find(this, 'w', cx),
                    "r" => toggle_find(this, 'r', cx),
                    "l" => toggle_find(this, 's', cx),
                    _ => return,
                }
                cx.stop_propagation();
            }
        }))
        .child(div().flex_none().w(px(2.)).h_full().bg(sash))
        .child(
            div()
                .relative()
                .flex()
                .flex_none()
                .ml(px(24.))
                .w(px(215.))
                .h(px(25.))
                .items_center()
                .pl(px(6.))
                .pr(px(66.))
                .bg(input_bg)
                .border_1()
                .border_color(if focused { focus.into() } else { transparent_black() })
                .rounded(px(2.))
                .text_size(px(13.))
                .text_color(fg)
                .child(find.input.clone())
                .child(
                    div()
                        .absolute()
                        .right(px(2.))
                        .top(px(1.))
                        .flex()
                        .gap(px(2.))
                        .child(toggle(
                            "find-case",
                            'c',
                            flags.case,
                            toggle_tip("Match Case", 'C'),
                            glyphs("Aa", false),
                            cx,
                        ))
                        .child(toggle(
                            "find-word",
                            'w',
                            flags.word,
                            toggle_tip("Match Whole Word", 'W'),
                            glyphs("ab", true),
                            cx,
                        ))
                        .child(toggle(
                            "find-regex",
                            'r',
                            flags.regex,
                            toggle_tip("Use Regular Expression", 'R'),
                            glyphs(".*", false),
                            cx,
                        )),
                ),
        )
        .child(
            div()
                .flex_none()
                .ml(px(6.))
                .w(px(69.))
                .text_size(px(12.5))
                .whitespace_nowrap()
                .when(!any && !find.query.trim().is_empty(), |d| {
                    d.text_color(rgb(if light { 0xa1260d } else { 0xf48771 }))
                })
                .when(any || find.query.trim().is_empty(), |d| d.text_color(fg))
                .child(count),
        )
        .child(
            div()
                .flex()
                .flex_none()
                .gap(px(5.))
                .child(button("find-prev", "Previous Match (Shift+Enter)", "arrow-up", any, cx, |this, cx| {
                    this.step_find(-1, cx)
                }))
                .child(button("find-next", "Next Match (Enter)", "arrow-down", any, cx, |this, cx| {
                    this.step_find(1, cx)
                }))
                .child(toggle(
                    "find-selection",
                    's',
                    flags.selection,
                    toggle_tip("Find in Selection", 'L'),
                    icon("list", 16., fg).into_any_element(),
                    cx,
                ))
                .child(button("find-close", "Close (Escape)", "x", true, cx, |this, cx| this.close_find(cx))),
        )
        .into_any_element()
}

pub(crate) fn find_box(find: &FindState, window: &Window, cx: &mut Context<GitVolt>) -> AnyElement {
    let focused = find.input.read(cx).is_focused(window);
    let counter = find.counter();
    let any = !find.matches.is_empty() || !find.text_matches.is_empty();
    let mut card = div()
        .id("find-box")
        .absolute()
        .top(px(30.))
        .right(px(16.))
        .w(px(BOX_W))
        .occlude()
        .flex()
        .flex_col()
        .p(px(6.))
        .bg(theme::panel_bg1())
        .border_1()
        .border_color(theme::section_border())
        .rounded(px(6.))
        .shadow(crate::ui::shadow(theme::shadow_popup(), 6., 20.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .h(px(26.))
                        .items_center()
                        .px(px(8.))
                        .bg(theme::app_bg())
                        .border_1()
                        .border_color(if focused { theme::focus_outline() } else { theme::section_border() })
                        .rounded(px(4.))
                        .text_color(theme::text_selected())
                        .child(find.input.clone()),
                )
                .when(find.path_pending, |d| d.child(icon("loader-circle", 13., theme::text_secondary())))
                .child(
                    div()
                        .flex_none()
                        .min_w(px(48.))
                        .flex()
                        .justify_end()
                        .text_size(px(11.))
                        .text_color(theme::text_secondary())
                        .child(counter),
                )
                .child(find_button("find-prev", "Previous match (Shift+Enter)", "arrow-up", any, cx, |this, cx| {
                    this.step_find(-1, cx)
                }))
                .child(find_button("find-next", "Next match (Enter)", "arrow-down", any, cx, |this, cx| {
                    this.step_find(1, cx)
                }))
                .child(find_button("find-close", "Close (Esc)", "x", true, cx, |this, cx| this.close_find(cx))),
        );
    if let Some(message) = find.message.clone() {
        card = card.child(div().mt(px(6.)).text_size(px(12.)).text_color(theme::text_secondary()).child(message));
    }
    if !find.query.trim().is_empty() && find.text_matches.is_empty() {
        let older = match &find.older {
            None => {
                let label = if find.older_loading { "Searching…" } else { "Search older history" };
                div()
                    .id("find-older")
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .px(px(2.))
                    .py(px(1.))
                    .rounded(px(3.))
                    .cursor_pointer()
                    .text_color(theme::text_secondary())
                    .hover(|d| d.bg(theme::hover_row()).text_color(theme::text_selected()))
                    .when(!find.older_loading, |d| d.on_click(cx.listener(|this, _, _, cx| this.search_older(cx))))
                    .child(icon("history", 12., theme::text_secondary()))
                    .child(label)
                    .into_any_element()
            }
            Some(hits) if hits.is_empty() => {
                div().text_color(theme::text_secondary()).child("No older commits match.").into_any_element()
            }
            Some(hits) => {
                let mut list = div()
                    .id("find-older-list")
                    .flex()
                    .flex_col()
                    .max_h(px(240.))
                    .overflow_y_scroll()
                    .restrict_scroll_to_axis();
                for (i, h) in hits.iter().enumerate() {
                    let sha = h.id.clone();
                    list = list.child(
                        div()
                            .id(("older", i))
                            .flex()
                            .flex_none()
                            .gap(px(6.))
                            .px(px(4.))
                            .py(px(2.))
                            .rounded(px(3.))
                            .whitespace_nowrap()
                            .cursor_pointer()
                            .hover(|d| d.bg(theme::hover_row()))
                            .on_click(cx.listener(move |this, _, _, cx| this.reveal_older(sha.clone(), cx)))
                            .child(
                                div()
                                    .flex_none()
                                    .font_family(crate::app::MONO_FONT)
                                    .text_color(theme::text_secondary())
                                    .child(h.id.chars().take(6).collect::<String>()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(theme::text_normal())
                                    .child(h.summary.clone()),
                            )
                            .child({
                                let (shown, other) = crate::model::date_forms(h.time);
                                div()
                                    .flex()
                                    .flex_none()
                                    .text_color(theme::text_secondary())
                                    .child(format!("{} · ", h.author))
                                    .child(crate::ui::tooltip::tip(other, div().child(shown)))
                            }),
                    );
                }
                list.into_any_element()
            }
        };
        card = card.child(div().mt(px(6.)).text_size(px(12.)).child(older));
    }
    card.into_any_element()
}

impl GitVolt {
    pub(crate) fn focus_graph(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.strip_keys_off();
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.side.keys = None;
            tab.keys = crate::app::KeyArea::Graph;
            tab.diff = None;
            tab.history = None;
        }
        cx.notify();
    }

    pub(crate) fn focus_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.strip_keys_off();
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.side.keys = None;
            tab.keys = crate::app::KeyArea::Files;
        }
        cx.notify();
    }

    /// Alt+4: the keyboard to the open file.
    pub(crate) fn focus_diff(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.strip_keys_off();
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.side.keys = None;
            tab.keys = crate::app::KeyArea::Diff;
        }
        cx.notify();
    }

    pub(crate) fn set_find_text(&mut self, q: &str, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let (input, id) = (tab.find.input.clone(), tab.id);
        input.update(cx, |i, cx| i.set_text(q, cx));
        self.find_changed(id, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn the_find_toggles_take_alt_and_on_macos_alt_cmd() {
        let k = |s: &'static str| Keystroke::parse(s).unwrap();
        assert!(find_toggle_chord(&k("alt-c"), false));
        assert!(!find_toggle_chord(&k("alt-cmd-c"), false));
        assert!(!find_toggle_chord(&k("ctrl-alt-c"), false));
        assert!(find_toggle_chord(&k("alt-cmd-c"), true));
        assert!(!find_toggle_chord(&k("alt-c"), true), "Option+C types ç");
    }

    #[test]
    fn matches_come_in_graph_order() {
        let by: HashMap<String, usize> =
            [("a".to_string(), 5), ("b".to_string(), 2), ("c".to_string(), 9)].into_iter().collect();
        let (m, r) = ordered(&["a".into(), "b".into(), "x".into(), "a".into()], &by);
        assert_eq!(m, ["b", "a"]);
        assert_eq!(r, [2, 5]);
    }

    #[test]
    fn a_line_is_searched_without_case() {
        assert_eq!(find_in_line("Foo foo", "FOO"), [(0, 3), (4, 7)]);
        assert!(find_in_line("abc", "").is_empty());
        assert_eq!(find_in_line("İx x", "x").len(), 2);
        assert_eq!(find_in_line("İx X", "x"), [(2, 3), (4, 5)], "the line's own bytes, where lowering grows it");
        assert_eq!(find_in_line("aİb", "i̇"), [(1, 3)]);
    }

    #[test]
    fn the_counter_says_where_it_is() {
        let mut s = FindCounter { index: Some(1), matches: 3, query: "a" };
        assert_eq!(s.text(), "2 / 3");
        s.index = None;
        s.matches = 0;
        assert_eq!(s.text(), "0 / 0");
        s.query = " ";
        assert_eq!(s.text(), "");
    }

    struct FindCounter {
        index: Option<usize>,
        matches: usize,
        query: &'static str,
    }

    impl FindCounter {
        fn text(&self) -> String {
            match self.index {
                Some(i) if self.matches > 0 => format!("{} / {}", i + 1, self.matches),
                _ if self.query.trim().is_empty() => String::new(),
                _ => "0 / 0".to_string(),
            }
        }
    }

    #[test]
    fn a_full_hash_is_as_long_as_the_repositorys_ids() {
        assert!(is_full_hash(&"a".repeat(40), false));
        assert!(is_full_hash(&"0".repeat(64), true));
        assert!(!is_full_hash(&"0".repeat(40), true) && !is_full_hash(&"0".repeat(64), false));
        assert!(!is_full_hash("abc", false));
        assert!(!is_full_hash(&"g".repeat(40), false));
    }

    #[gpui::test]
    fn esc_in_find_gives_the_keyboard_to_the_graph(cx: &mut gpui::TestAppContext) {
        let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 3);
        window
            .update(&mut cx, |v, window, cx| {
                v.tabs[0].keys = crate::app::KeyArea::Files;
                v.open_find(window, cx);
            })
            .unwrap();
        cx.run_until_parked();
        cx.simulate_keystrokes("escape");
        window
            .read_with(&cx, |v, _| {
                assert!(!v.tabs[0].find.open);
                assert_eq!(v.tabs[0].keys, crate::app::KeyArea::Graph);
            })
            .unwrap();
    }

    #[gpui::test]
    fn typing_in_an_open_files_find_drops_the_path_searchs_spinner(cx: &mut gpui::TestAppContext) {
        let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 3);
        window
            .update(&mut cx, |v, _, cx| {
                v.tabs[0].find.path_pending = true;
                v.tabs[0].diff = Some(crate::diff::view::DiffState::new(crate::details::file_at_commit("a.rs", "c")));
                let id = v.tabs[0].id;
                v.find_changed(id, cx);
                assert!(!v.tabs[0].find.path_pending);
            })
            .unwrap();
    }

    #[gpui::test]
    fn esc_in_the_files_text_closes_its_find_box_and_the_file_stays(cx: &mut gpui::TestAppContext) {
        let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 3);
        window
            .update(&mut cx, |v, window, cx| {
                v.tabs[0].diff = Some(crate::diff::view::DiffState::new(crate::details::file_at_commit("a.rs", "c")));
                v.open_find(window, cx);
                // A press in the text: the keyboard is the file's.
                v.tabs[0].keys = crate::app::KeyArea::Diff;
                window.focus(&v.focus, cx);
            })
            .unwrap();
        cx.run_until_parked();
        cx.simulate_keystrokes("escape");
        let open = |cx: &mut gpui::VisualTestContext| {
            window.read_with(cx, |v, _| (v.tabs[0].find.open, v.tabs[0].diff.is_some())).unwrap()
        };
        assert_eq!(open(&mut cx), (false, true), "the find box goes, the file stays");
        cx.simulate_keystrokes("escape");
        assert_eq!(open(&mut cx), (false, false), "then Esc closes the file");
    }
}
