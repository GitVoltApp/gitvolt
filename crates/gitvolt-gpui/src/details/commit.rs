//! The commit at the panel's top: its ids, people, dates, signature and message, and rewording it in place.

use super::files::Files;
use super::rows::{Origin, file_changes};
use crate::app::{GitVolt, KeyArea, icon};
use crate::model::{SHORT_SHA, initials};
use crate::theme;
use crate::ui::tooltip::tip;
use crate::write::call;
use gitvolt_core::api::Request;
use gpui::prelude::*;
use gpui::*;
use serde_json::{Value, json};

/// What the panel shows for the selected row, read when it's selected.
pub(crate) struct Commit {
    pub(super) id: SharedString,
    pub(crate) full_id: SharedString,
    /// A committer who isn't the author: their row carries the committed date.
    pub(super) committer: Option<(SharedString, String)>,
    /// The author's date (unix seconds), when it differs from the committed one.
    authored: Option<i64>,
    /// Every parent, whole.
    pub(crate) parents: Vec<SharedString>,
    author: SharedString,
    email: String,
    /// The committed date, in unix seconds: shown in the date setting's form when drawn (`DateText`).
    date: i64,
    /// Each `Co-authored-by:` trailer's name and email.
    pub(super) co_authors: Vec<(SharedString, String)>,
    pub(crate) summary: SharedString,
    body: Vec<SharedString>,
    signed: bool,
    /// What checking its signature said: the status's name and the card's lines.
    signature: Option<(String, Vec<String>)>,
    /// When its signature check started: the box stays empty a moment first (`CHECKING_DELAY_MS`).
    checking: Option<std::time::Instant>,
    /// The summary and the body as a page's text, selectable as Chromium's (`TextInput::plain`); made with the panel.
    pub(crate) text: Option<(Entity<crate::ui::input::TextInput>, Entity<crate::ui::input::TextInput>)>,
    /// The message box's scroll, for its scrollbar: a reread of the same commit takes the last one's, so it keeps its place.
    scroll: ScrollHandle,
}

/// A neighbour read whole: what its selection shows at once.
#[derive(Clone)]
pub(crate) struct NearRead {
    details: Value,
    message: Value,
    files: Value,
}

/// The neighbours read ahead of a step (`selectCommit`'s prefetch); a few, the oldest dropped.
#[derive(Default)]
pub(crate) struct Near {
    read: std::collections::VecDeque<(String, std::rc::Rc<NearRead>)>,
    asked: std::collections::HashSet<String>,
    /// Two away, whose people and signature were asked for lately: a step on asks for two new ones, not again.
    people: std::collections::VecDeque<String>,
}

/// Neighbours kept: Up and Down's from the last few selections.
const NEAR_KEPT: usize = 8;

impl Near {
    /// Whether `id` is still to read: not kept, nor asked for already.
    fn ask(&mut self, id: &str) -> bool {
        !self.read.iter().any(|(k, _)| k == id) && self.asked.insert(id.to_string())
    }

    /// Whether `id`'s people are still to ask for: not read whole, nor asked for lately.
    fn ask_people(&mut self, id: &str) -> bool {
        if self.read.iter().any(|(k, _)| k == id) || self.asked.contains(id) || self.people.iter().any(|k| k == id) {
            return false;
        }
        self.people.push_back(id.to_string());
        while self.people.len() > NEAR_KEPT {
            self.people.pop_front();
        }
        true
    }

    fn keep(&mut self, id: String, r: NearRead) {
        self.read.retain(|(k, _)| *k != id);
        self.read.push_back((id, std::rc::Rc::new(r)));
        while self.read.len() > NEAR_KEPT {
            self.read.pop_front();
        }
    }

    fn get(&self, id: &str) -> Option<std::rc::Rc<NearRead>> {
        self.read.iter().find(|(k, _)| k == id).map(|(_, r)| r.clone())
    }
}

/// The commits beside `id` in the graph: one away (read whole), and two away (their people and signatures only).
/// The WIP and collapsed rows are skipped over.
pub(super) fn near_ids(g: &crate::model::GraphView, id: &str) -> (Vec<String>, Vec<String>) {
    let Some(&at) = g.by_sha.get(id) else { return Default::default() };
    let commit = |d: i64| {
        let i = usize::try_from(at as i64 + d).ok()?;
        let r = g.rows.get(i)?;
        matches!(
            r.kind,
            gitvolt_graph::NodeKind::Commit | gitvolt_graph::NodeKind::Merge | gitvolt_graph::NodeKind::Stash
        )
        .then(|| r.id.to_string())
    };
    ([-1, 1].into_iter().filter_map(commit).collect(), [-2, 2].into_iter().filter_map(commit).collect())
}

/// A commit's people, each email once with its first name: the author, a committer who differs, the co-authors.
fn people_of(details: &Value) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let co = details["coAuthors"].as_array().cloned().unwrap_or_default();
    for p in [&details["author"], &details["committer"]].into_iter().chain(co.iter()) {
        let (email, name) = (p["email"].as_str().unwrap_or_default(), p["name"].as_str().unwrap_or_default());
        if !email.is_empty() && !out.iter().any(|(e, _)| e == email) {
            out.push((email.to_string(), name.to_string()));
        }
    }
    out
}

impl GitVolt {
    /// Reads the panel for commit `id`. What lands for a commit no longer shown (another one selected meanwhile, or this
    /// one in a compare) is dropped; a read that fails says so where its part would be (`DetailsPanel`'s alerts).
    pub(crate) fn read_commit(&mut self, repo: u32, id: String, cx: &mut Context<Self>) {
        let parent = self.tabs.iter().find(|t| t.id == repo).map_or(0, |t| t.parent);
        // A neighbour read ahead shows at once.
        let ahead = self.tabs.iter().find(|t| t.id == repo).filter(|_| parent == 0).and_then(|t| t.near.get(&id));
        if let Some(r) = ahead {
            let NearRead { details, message, files } = (*r).clone();
            self.land_commit(repo, parent, Ok((details, message)), Ok(files), id.clone(), cx);
            self.read_near(repo, &id, cx);
            return;
        }
        let api = self.api.clone();
        let slow_id = id.clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(150)).await;
            this.update(cx, |this, cx| {
                if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == repo).filter(|t| {
                    t.panel_key().as_deref() == Some(slow_id.as_str())
                        && t.commit.is_none()
                        && t.details_error.is_none()
                }) {
                    tab.panel_slow = true;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        let read = self.rt.spawn(async move {
            let (header, files) = crate::reads::commit(&*api, crate::app::core_repo(repo), &id, parent as u32).await;
            (header, files, id)
        });
        // A test waits for the read here, as `reload_with` does: its answer waking the task below from the runtime's
        // thread is what GPUI's test scheduler refuses.
        #[cfg(test)]
        let read = std::future::ready(self.rt.block_on(read));
        cx.spawn(async move |this, cx| {
            let Ok((header, files, id)) = read.await else { return };
            this.update(cx, |this, cx| {
                this.land_commit(repo, parent, header, files, id.clone(), cx);
                this.read_near(repo, &id, cx);
            })
            .ok();
        })
        .detach();
    }

    /// The selected commit's reads, in the panel.
    fn land_commit(
        &mut self,
        repo: u32,
        parent: usize,
        header: Result<(Value, Value), gitvolt_core::error::GbError>,
        files: Result<Value, gitvolt_core::error::GbError>,
        id: String,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo) else { return };
        if tab.panel_key().as_deref() != Some(id.as_str()) {
            return;
        }
        tab.panel_slow = false;
        match header {
            Ok((details, message)) => {
                let mut commit = commit_of(&details, &message);
                commit.text = Some(message_text(&commit, cx));
                tab.details_error = None;
                if commit.signed {
                    commit.checking = Some(std::time::Instant::now());
                    self.check_signature(repo, id.clone(), cx);
                    cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(CHECKING_DELAY).await;
                        this.update(cx, |_, cx| cx.notify()).ok();
                    })
                    .detach();
                }
                let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo) else { return };
                if let Some(last) = tab.commit.as_ref().filter(|c| c.full_id == commit.full_id) {
                    commit.scroll = last.scroll.clone();
                }
                tab.commit = Some(commit);
            }
            Err(e) => tab.details_error = Some((id.clone(), e.message.into())),
        }
        match files {
            Ok(files) => {
                if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo) {
                    tab.files_error = None;
                }
                self.show_commit_files(repo, &files, id.clone(), parent, cx);
                self.settle_carry(repo, &id, cx);
            }
            Err(e) => {
                if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo) {
                    tab.files_error = Some((id.clone(), e.message.into()));
                }
                self.settle_carry(repo, &id, cx);
            }
        }
        cx.notify();
    }

    /// `selectCommit`'s prefetch: the commits a row or two away, so Up and Down then show theirs at once. The next
    /// ones are read whole; two away, only their people's pictures and their signatures (kept by the core) are asked.
    fn read_near(&mut self, repo: u32, id: &str, cx: &mut Context<Self>) {
        if cfg!(test) {
            return;
        }
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo) else { return };
        let Some(g) = tab.graph.as_ref() else { return };
        let (whole, people) = near_ids(g, id);
        let whole: Vec<String> = whole.into_iter().filter(|n| tab.near.ask(n)).collect();
        let people: Vec<String> = people.into_iter().filter(|n| tab.near.ask_people(n)).collect();
        for (n, read_whole) in whole.into_iter().map(|n| (n, true)).chain(people.into_iter().map(|n| (n, false))) {
            let api = self.api.clone();
            let asked = n.clone();
            let read = self
                .rt
                .spawn(async move { crate::reads::near(&*api, crate::app::core_repo(repo), &asked, read_whole).await });
            cx.spawn(async move |this, cx| {
                let got = read.await.ok().flatten();
                this.update(cx, |this, _| {
                    let Some(tab) = this.tabs.iter_mut().find(|t| t.id == repo) else { return };
                    tab.near.asked.remove(&n);
                    let Some((details, rest)) = got else { return };
                    for (email, name) in people_of(&details) {
                        crate::avatars::prefetch(&email, &name);
                    }
                    if let Some((message, files)) = rest {
                        tab.near.keep(n, NearRead { details, message, files });
                    }
                })
                .ok();
            })
            .detach();
        }
    }
}

impl GitVolt {
    /// Commit `id`'s file list (`FileList`'s answer) against its `parent`, in the panel.
    pub(super) fn show_commit_files(
        &mut self,
        repo: u32,
        files: &Value,
        id: String,
        parent: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.iter().find(|t| t.id == repo) else { return };
        let count = |k: &str| files[k].as_u64().unwrap_or(0) as u32;
        let mut list =
            Files::new(file_changes(files, &Origin::Commit { id: id.clone() }), count("added"), count("deleted"));
        list.commit = Some(id);
        list.parent = parent;
        list.follow_prefs(self.list_prefs());
        let all_files = tab.all_files;
        self.seed_start_collapsed(&mut list);
        list.recall_folders(self.folder_memory.get(&tab.repo_path));
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo) else { return };
        tab.files = Some(list);
        if all_files {
            self.read_tree(repo, cx);
        }
        cx.notify();
    }

    /// The merge parent picker's choice (web: `setParent`): the open file closes at once, and the list is read again
    /// against that parent; the one shown stays, its button pressed, until the new one's here.
    pub(crate) fn pick_parent(&mut self, parent: usize, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let Some(id) = tab.merge_shown_id(parent) else { return };
        tab.parent = parent;
        tab.files_error = None;
        tab.diff = None;
        tab.put_merge(None);
        tab.history = None;
        if matches!(tab.keys, KeyArea::Diff | KeyArea::History) {
            tab.keys = KeyArea::Files;
        }
        let repo = tab.id;
        cx.notify();
        let api = self.api.clone();
        let asked = id.clone();
        let read = self.rt.spawn(async move {
            api.dispatch(Request::FileList {
                repo: crate::app::core_repo(repo),
                spec: gitvolt_core::diff::DiffSpec::Commit { id: asked, parent: parent as u32 },
            })
            .await
        });
        cx.spawn(async move |this, cx| {
            let answer = read.await;
            this.update(cx, |this, cx| {
                let Some(tab) = this.tabs.iter_mut().find(|t| t.id == repo) else { return };
                // Another commit or parent since: its own read shows it.
                if tab.parent != parent || tab.commit.as_ref().is_none_or(|c| c.full_id.as_ref() != id) {
                    return;
                }
                let error: SharedString = match answer {
                    Ok(Ok(files)) => return this.show_commit_files(repo, &files, id, parent, cx),
                    Ok(Err(e)) => e.message.into(),
                    Err(e) => e.to_string().into(),
                };
                // Said under the list, which stays the last parent's, its button pressed (web: the section's error).
                tab.files_error = Some((id, error));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

impl GitVolt {
    /// The parent picker's keyboard way, as the palette's: its buttons as choices, the shown one marked.
    pub(crate) fn choose_parent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let Some(commit) = tab.commit.as_ref().filter(|_| tab.merge_shown_id(0).is_some()) else { return };
        let shown = tab.files.as_ref().map_or(0, |f| f.parent);
        let weak = cx.weak_entity();
        let entries = commit
            .parents
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let weak = weak.clone();
                let short: String = p.chars().take(SHORT_SHA).collect();
                crate::palette::Entry {
                    group: crate::palette::PaletteGroup::Choice,
                    label: format!("vs {} parent", super::view::ordinal(i + 1)).into(),
                    detail: Some(if i == shown { format!("{short} · shown") } else { short }.into()),
                    run: std::rc::Rc::new(move |_, cx| {
                        weak.update(cx, |v, cx| v.pick_parent(i, cx)).ok();
                    }),
                    alt: None,
                }
            })
            .collect();
        let choices = crate::palette::Choices {
            title: "Diff against parent".into(),
            placeholder: "Pick the parent to diff the merge against".into(),
            entries,
        };
        self.choose(choices, window, cx);
    }
}

impl crate::app::Tab {
    /// The selected merge's id when it has a parent `parent` and its list shows (web: `ParentPicker`'s single commit
    /// with two parents or more).
    pub(crate) fn merge_shown_id(&self, parent: usize) -> Option<String> {
        let commit = self.commit.as_ref().filter(|c| c.parents.len() >= 2 && parent < c.parents.len())?;
        let single = self.compare.is_none() && self.picks.rows.is_empty();
        let list = self.files.as_ref().is_some_and(|f| f.commit.as_deref() == Some(commit.full_id.as_ref()));
        (single && list).then(|| commit.full_id.to_string())
    }
}

impl GitVolt {
    /// The signature's verdict, as `SignatureBadge` asks it once a commit's selected.
    fn check_signature(&mut self, repo: u32, id: String, cx: &mut Context<Self>) {
        if cfg!(test) {
            return;
        }
        let api = self.api.clone();
        let asked = id.clone();
        let read = self.rt.spawn(async move {
            api.dispatch(Request::Signature { repo: crate::app::core_repo(repo), id: asked }).await
        });
        cx.spawn(async move |this, cx| {
            let answer = read.await;
            this.update(cx, |this, cx| {
                let Some(tab) = this.tabs.iter_mut().find(|t| t.id == repo) else { return };
                let Some(commit) = tab.commit.as_mut().filter(|c| c.full_id.as_ref() == id) else { return };
                commit.signature = Some(match answer {
                    Ok(Ok(s)) => {
                        let line = |k: &str, label: &str| {
                            s[k].as_str().filter(|v| !v.is_empty()).map(|v| format!("{label}{v}"))
                        };
                        let lines = [
                            line("signer", "Signer: "),
                            line("key", "Key: "),
                            (s["fingerprint"] != s["key"]).then(|| line("fingerprint", "Fingerprint: ")).flatten(),
                            line("trust", "Trust: "),
                            line("detail", ""),
                        ];
                        (s["kind"].as_str().unwrap_or("unknownKey").to_string(), lines.into_iter().flatten().collect())
                    }
                    Ok(Err(e)) => ("error".to_string(), vec![e.message]),
                    Err(_) => ("error".to_string(), Vec::new()),
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

impl Commit {
    /// Its whole message: the summary and the body's lines.
    pub(crate) fn message(&self) -> String {
        std::iter::once(self.summary.to_string())
            .chain(self.body.iter().map(|l| l.to_string()))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

pub(super) fn commit_of(details: &Value, message: &Value) -> Commit {
    let short = |s: &str| s.chars().take(SHORT_SHA).collect::<String>();
    let (who, by) = (&details["author"], &details["committer"]);
    let differs = who["name"] != by["name"] || who["email"] != by["email"];
    Commit {
        id: short(details["id"].as_str().unwrap_or_default()).into(),
        full_id: details["id"].as_str().unwrap_or_default().to_string().into(),
        committer: differs.then(|| {
            (
                by["name"].as_str().unwrap_or_default().to_string().into(),
                by["email"].as_str().unwrap_or_default().to_string(),
            )
        }),
        authored: (who["time"] != by["time"]).then(|| who["time"].as_i64().unwrap_or(0)),
        parents: details["parents"]
            .as_array()
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .filter_map(|p| p.as_str())
            .map(|p| p.to_string().into())
            .collect(),
        author: details["author"]["name"].as_str().unwrap_or_default().to_string().into(),
        email: details["author"]["email"].as_str().unwrap_or_default().to_string(),
        date: details["committer"]["time"].as_i64().unwrap_or(0),
        co_authors: details["coAuthors"]
            .as_array()
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .filter_map(|c| {
                Some((c["name"].as_str()?.to_string().into(), c["email"].as_str().unwrap_or_default().to_string()))
            })
            .collect(),
        summary: message["summary"].as_str().unwrap_or_default().to_string().into(),
        body: message["body"]
            .as_str()
            .unwrap_or_default()
            .trim()
            .split('\n')
            .filter(|_| message["body"].as_str().is_some_and(|b| !b.trim().is_empty()))
            .map(|l| l.to_string().into())
            .collect(),
        signed: details["signed"].as_bool() == Some(true),
        signature: None,
        checking: None,
        text: None,
        scroll: ScrollHandle::new(),
    }
}

/// The message's selectable text: the summary, and the body's lines.
pub(crate) fn message_text(
    c: &Commit,
    cx: &mut App,
) -> (Entity<crate::ui::input::TextInput>, Entity<crate::ui::input::TextInput>) {
    use crate::ui::input::TextInput;
    let body = c.body.iter().map(|l| l.to_string()).collect::<Vec<_>>().join("\n");
    let summary = c.summary.to_string();
    (
        cx.new(|cx| {
            // Multiline, so a long summary wraps as the web's does.
            let mut i = TextInput::multiline(cx).plain();
            i.set_text(&summary, cx);
            i
        }),
        cx.new(|cx| {
            let mut i = TextInput::multiline(cx).plain();
            i.set_text(&body, cx);
            i
        }),
    )
}

/// `personLabel`.
pub(crate) fn person_label(name: &str, email: &str) -> String {
    if email.is_empty() { name.to_string() } else { format!("{name} <{email}>") }
}

pub(crate) fn avatar(name: &SharedString, email: &str, size: f32) -> Div {
    if let Some(picture) = crate::avatars::image_for(email, name, crate::avatars::device_px(size)) {
        return div()
            .flex_none()
            .size(px(size))
            .rounded_full()
            .overflow_hidden()
            .bg(theme::avatar_backdrop())
            .child(img(picture).size(px(size)).rounded_full());
    }
    initials_avatar(name, email, size)
}

/// Initials on the lane colour the email picks.
pub(crate) fn initials_avatar(name: &SharedString, email: &str, size: f32) -> Div {
    let lane = crate::model::avatar_lane(name, email, 10);
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(size))
        .rounded_full()
        .bg(theme::lane(lane))
        .text_color(theme::lane_text(lane))
        .text_size(px((size * 0.4).round().max(7.)))
        .font_weight(FontWeight::SEMIBOLD)
        .child(initials(name))
}

/// A date as the settings have it (exact, or "5 minutes ago" under Show relative dates), the other form on hover (web: `DateText`).
pub(super) fn date_text(at: i64, prefix: Option<&str>) -> crate::ui::tooltip::Anchor {
    let (shown, other) = crate::model::date_forms(at);
    let text = match prefix {
        Some(p) => format!("{p} {shown}"),
        None => shown,
    };
    tip(other, div().child(text))
}

/// How long a pending check keeps its box empty before the dim "checking" shield shows (`CHECKING_DELAY_MS`).
const CHECKING_DELAY: std::time::Duration = std::time::Duration::from_millis(300);

/// A shield per verdict, in a box of its own; a bare dim one when it's not signed or not checked yet (web: `SignatureBadge`).
/// A Tab stop: the keyboard on it shows its tooltip.
fn signature_badge(c: &Commit, focus: &FocusHandle, window: &Window, cx: &mut App) -> AnyElement {
    let kind = if !c.signed { "unsigned" } else { c.signature.as_ref().map_or("loading", |s| s.0.as_str()) };
    let (name, color, title): (&'static str, Hsla, &str) = match kind {
        "verified" => ("sig-verified", theme::status_added(), "Verified"),
        "unverified" => ("sig-unverified", theme::status_modified(), "Unverified"),
        "bad" => ("sig-bad", theme::status_deleted(), "Bad signature"),
        "expired" => ("sig-expired", theme::status_modified(), "Expired"),
        "unknownKey" => ("sig-unknownKey", theme::status_modified(), "Unknown key"),
        "error" => ("sig-error", theme::status_deleted(), "Signature check failed"),
        "loading" => ("sig-loading", theme::text_disabled(), "Checking signature…"),
        _ => ("sig-unsigned", theme::text_disabled(), "Not signed"),
    };
    let mut text = title.to_string();
    if let Some((_, lines)) = &c.signature {
        for l in lines {
            text.push('\n');
            text.push_str(l);
        }
    }
    const KEY: &str = "signature-badge";
    let keyed = focus.is_focused(window) && window.last_input_was_keyboard();
    let up = crate::ui::tooltip::shown_from_code(cx).is_some_and(|t| t.as_ref() == text);
    if keyed && !up {
        if let Some(b) = crate::ui::Ui::get(cx).anchor(KEY) {
            crate::ui::tooltip::show_at(text.clone(), b, crate::ui::tooltip::Placement::Below, cx);
        }
    } else if !keyed && up {
        crate::ui::tooltip::hide(cx);
    }
    // Most checks are in before the "checking" shield would show: the verdict then simply appears in its box.
    let pending = kind == "loading" && c.checking.is_some_and(|t| t.elapsed() < CHECKING_DELAY);
    let badge = div()
        .id(KEY)
        .role(Role::Image)
        .aria_label(title.to_string())
        .track_focus(focus)
        .child(div().when(pending, |d| d.invisible()).child(icon(name, 16., color)));
    crate::ui::anchor(KEY, crate::ui::tooltip::tip(text, badge)).into_any_element()
}

/// A hash in the commit's bar: white monospace, underlined under the pointer.
fn hash_button(
    id: impl Into<ElementId>,
    hash: &SharedString,
    tooltip: &'static str,
    cx: &mut Context<GitVolt>,
    run: impl Fn(&mut GitVolt, &mut Context<GitVolt>) + 'static,
) -> AnyElement {
    let short: String = hash.chars().take(SHORT_SHA).collect();
    crate::ui::tooltip::tip(
        tooltip,
        div()
            .id(id)
            .font_family("JetBrains Mono")
            .text_color(theme::text_selected())
            .cursor_pointer()
            .hover(|d| d.underline())
            .on_click(cx.listener(move |this, _, _, cx| run(this, cx)))
            .child(short),
    )
    .into_any_element()
}

/// The commit's header and message: the split's share of the panel, the header fixed and only the message scrolling.
/// `HeadMessageEditor`: the message as two fields in place, Save (Ctrl+Enter) and Cancel (Esc). HEAD's is an amend of the message
/// only; an older commit's is a reword, an interactive rebase.
pub(crate) struct MessageEdit {
    id: String,
    pub(crate) summary: Entity<crate::ui::input::TextInput>,
    pub(crate) body: Entity<crate::ui::input::TextInput>,
    older: bool,
    upstream: Option<String>,
    /// An older commit's: HEAD's upstream, when it has the commit already.
    pushed: Option<String>,
    /// An older commit's: the stacked branches the reword would move, from the plan at its parent, and Rebase's
    /// checkbox ("Also move N stacked branches"); `None`: none, or the plan's not in yet.
    pub(crate) stacked: Option<(Vec<String>, bool)>,
    /// The checkbox's Tab stop.
    stacked_focus: FocusHandle,
    busy: bool,
}

/// The stacked branches a plan's chips would move (not locked), and the checkbox's default; `None`: none.
pub(crate) fn plan_stacked(plan: &Value) -> Option<(Vec<String>, bool)> {
    let names: Vec<String> = plan["chips"]
        .as_array()?
        .iter()
        .filter(|c| c["locked"].is_null())
        .filter_map(|c| c["branch"].as_str().map(str::to_string))
        .collect();
    (!names.is_empty()).then(|| (names, plan["updateRefsDefault"].as_bool() != Some(false)))
}

/// `rewordable_older`, kept on the graph: the panel asks it each frame while a commit is selected, and its walks are the
/// graph's length.
pub(super) fn rewordable(g: &crate::model::GraphView, origin_head: Option<&str>, id: &str) -> bool {
    let mut memo = g.reword.borrow_mut();
    if let Some((i, o, h, yes)) = memo.as_ref()
        && i == id
        && o.as_deref() == origin_head
        && *h == g.head_sha
    {
        return *yes;
    }
    let yes = rewordable_older(g, origin_head, id);
    *memo = Some((id.to_string(), origin_head.map(str::to_string), g.head_sha.clone(), yes));
    yes
}

/// An older commit of HEAD's branch "Edit message" can reword: one parent, under HEAD, and not what the trunk has (web: `rewordableOlder`).
/// The trunk is the core's: `origin_head` (origin's default branch, a full ref), else the first of main, master,
/// origin/main, origin/master; among the loaded refs.
pub(super) fn rewordable_older(g: &crate::model::GraphView, origin_head: Option<&str>, id: &str) -> bool {
    let (Some(target), branch) = (g.head_sha.as_deref(), g.head_branch.as_ref()) else { return false };
    if branch.is_empty() || target == id {
        return false;
    }
    let Some(row) = g.by_sha.get(id).and_then(|i| g.rows.get(*i)) else { return false };
    if row.parents.len() != 1 || crate::refs::is_ancestor(g, id, target) != Some(true) {
        return false;
    }
    let trunk = origin_head
        .into_iter()
        .chain(["refs/heads/main", "refs/heads/master", "refs/remotes/origin/main", "refs/remotes/origin/master"])
        .find_map(|t| crate::stacks::find_base(g, t).map(|f| (t, f)));
    if let Some((trunk, (at, name))) = trunk
        && branch != trunk
        && branch != format!("refs/heads/{name}").as_str()
        && branch != name.as_str()
        && let Some(tip) = g.rows.get(at)
        && crate::refs::is_ancestor(g, id, &tip.id) == Some(true)
    {
        return false;
    }
    true
}

/// `rewordableOlder`'s `pushed`: HEAD's upstream, short, when it already has `id` (the force-push note).
pub(super) fn pushed_on(g: &crate::model::GraphView, upstream: Option<&str>, id: &str) -> Option<String> {
    let upstream = upstream?;
    let tip = crate::stacks::find_base(g, upstream).and_then(|(row, _)| g.rows.get(row))?;
    (crate::refs::is_ancestor(g, id, &tip.id) == Some(true))
        .then(|| upstream.trim_start_matches("refs/remotes/").to_string())
}

impl GitVolt {
    fn start_message_edit(&mut self, older: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let Some(c) = tab.commit.as_ref() else { return };
        let upstream = tab.head_branch().and_then(|b| tab.local_branch(&b)).and_then(|l| l.upstream);
        let pushed = tab.graph.as_ref().filter(|_| older).and_then(|g| pushed_on(g, upstream.as_deref(), &c.full_id));
        let branch = tab.head_branch();
        let (id, summary_text, body_text, repo, worktree) = (
            c.full_id.to_string(),
            c.summary.to_string(),
            c.body.iter().map(|l| l.to_string()).collect::<Vec<_>>().join("\n"),
            tab.id,
            tab.worktree.clone(),
        );
        let summary = cx.new(|cx| {
            let mut i = crate::ui::input::TextInput::new(cx)
                .spell_check(true)
                .placeholder("Summary")
                .placeholder_color(theme::wip_input_placeholder())
                .claim_escape()
                .claim_arrows()
                .emoji_completion(crate::ui::input::EmojiPick::Glyph);
            i.set_text(&summary_text, cx);
            i
        });
        let body = cx.new(|cx| {
            let mut i = crate::ui::input::TextInput::multiline(cx)
                .spell_check(true)
                .placeholder("Description")
                .placeholder_color(theme::wip_input_placeholder())
                .claim_escape()
                .claim_arrows()
                .emoji_completion(crate::ui::input::EmojiPick::Glyph);
            i.set_text(&body_text, cx);
            i
        });
        for input in [&summary, &body] {
            let first = input == &summary;
            let (down, up, repo_) = (body.clone(), summary.clone(), repo);
            cx.subscribe(input, move |this, _, e: &crate::ui::input::InputEvent, cx| match e {
                crate::ui::input::InputEvent::Escape => {
                    if let Some(t) = this.tabs.iter_mut().find(|t| t.id == repo_) {
                        t.message_edit = None;
                    }
                    cx.notify();
                }
                crate::ui::input::InputEvent::Submit { ctrl: true, .. } => this.save_message_edit(repo_, cx),
                // Enter or Down in the summary: the description, caret at its start; Up on the description's first line:
                // the summary's end (`CommitFields.tsx`).
                crate::ui::input::InputEvent::Submit { .. }
                | crate::ui::input::InputEvent::Arrow { down: true, .. }
                    if first =>
                {
                    down.update(cx, |i, cx| {
                        i.buffer.move_to(0);
                        cx.notify();
                    });
                    this.focus_next_frame = Some(down.read(cx).focus.clone());
                    cx.notify();
                }
                crate::ui::input::InputEvent::Arrow { down: false, shift } if first => {
                    up.update(cx, |i, cx| i.arrow_home(*shift, cx));
                }
                crate::ui::input::InputEvent::Arrow { down: false, .. } => {
                    up.update(cx, |i, cx| {
                        let end = i.text().len();
                        i.buffer.move_to(end);
                        cx.notify();
                    });
                    this.focus_next_frame = Some(up.read(cx).focus.clone());
                    cx.notify();
                }
                _ => cx.notify(),
            })
            .detach();
        }
        let first_focus = summary.read(cx).focus.clone();
        window.focus(&first_focus, cx);
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let stacked_focus = cx.focus_handle().tab_stop(true);
        tab.message_edit = Some(MessageEdit {
            id: id.clone(),
            summary,
            body,
            older,
            upstream: None,
            pushed,
            stacked: None,
            stacked_focus,
            busy: false,
        });
        if cfg!(test) {
            return;
        }
        if older && let Some(branch) = branch {
            self.read_message_edit_plan(repo, worktree.clone(), branch, id, cx);
        }
        let api = self.api.clone();
        let read = self.rt.spawn(async move {
            api.dispatch(Request::HeadOnUpstream { repo: crate::app::core_repo(repo), worktree }).await
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(v)) = read.await {
                this.update(cx, |this, cx| {
                    if let Some(e) = this.tabs.iter_mut().find(|t| t.id == repo).and_then(|t| t.message_edit.as_mut()) {
                        e.upstream = v.as_str().map(String::from);
                        cx.notify();
                    }
                })
                .ok();
            }
        })
        .detach();
        cx.notify();
    }

    /// An older commit's plan from its parent: which stacked branches the reword would move.
    fn read_message_edit_plan(
        &mut self,
        repo: u32,
        worktree: String,
        branch: String,
        id: String,
        cx: &mut Context<Self>,
    ) {
        let api = self.api.clone();
        let base = format!("{id}^");
        let read = self.rt.spawn(async move {
            api.dispatch(Request::RebasePlan { repo: crate::app::core_repo(repo), worktree, branch, base }).await
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(plan)) = read.await {
                this.update(cx, |this, cx| this.message_edit_planned(repo, &id, &plan, cx)).ok();
            }
        })
        .detach();
    }

    /// The plan came: the checkbox shows when the reword would move stacked branches.
    pub(crate) fn message_edit_planned(&mut self, repo: u32, id: &str, plan: &Value, cx: &mut Context<Self>) {
        let Some(e) = self.tabs.iter_mut().find(|t| t.id == repo).and_then(|t| t.message_edit.as_mut()) else { return };
        if e.id == id {
            e.stacked = plan_stacked(plan);
            cx.notify();
        }
    }

    fn toggle_message_edit_stacked(&mut self, repo: u32, cx: &mut Context<Self>) {
        let Some(e) = self.tabs.iter_mut().find(|t| t.id == repo).and_then(|t| t.message_edit.as_mut()) else { return };
        if let Some((_, on)) = e.stacked.as_mut() {
            *on = !*on;
            cx.notify();
        }
    }

    fn save_message_edit(&mut self, repo: u32, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter().find(|t| t.id == repo) else { return };
        let Some(e) = tab.message_edit.as_ref().filter(|e| !e.busy) else { return };
        let (summary, body) = (e.summary.read(cx).text().trim().to_string(), e.body.read(cx).text().trim().to_string());
        if summary.is_empty() {
            return;
        }
        // The tab's worktree: the selected row is the commit, never the WIP row.
        let ctx = tab.write_target();
        let message = if body.is_empty() { summary } else { format!("{summary}\n\n{body}") };
        let (id, older, worktree) = (e.id.clone(), e.older, ctx.worktree.clone());
        let refs = e.stacked.as_ref().map(|(_, on)| *on);
        let head = tab.graph.as_ref().and_then(|g| g.head_sha.clone()).unwrap_or_else(|| id.clone());
        if let Some(e) = self.tabs.iter_mut().find(|t| t.id == repo).and_then(|t| t.message_edit.as_mut()) {
            e.busy = true;
        }
        let w = crate::write::Write::new(&ctx, move |asked| {
            if older {
                let mut params = json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "oid": id, "message": message, "expect": { "head": head, "refs": {} }, "confirm": { "autostash": asked.autostash } });
                if let Some(u) = refs {
                    params["updateRefs"] = json!(u);
                }
                call("rewordCommit", params)
            } else {
                call("editHeadMessage", json!({ "repo": crate::app::core_repo(repo), "worktree": worktree, "message": message, "expect": { "head": head, "refs": {} } }))
            }
        })
        .on_success(move |this, out, cx| {
            // The reworded commit, not its old (now unreachable) oid; none when the rebase above it stopped. Selected
            // once the graph that holds it lands: the one shown now doesn't, and going there said it wasn't loaded.
            let oid = out["oid"].as_str().or(out["rewritten"].as_str().filter(|_| out["status"] == "done"));
            if let Some(t) = this.tabs.iter_mut().find(|t| t.id == repo) {
                t.message_edit = None;
                if let Some(oid) = oid {
                    t.select_after_load = Some(oid.to_string());
                }
            }
            if older {
                this.toast_rebase_outcome(out, cx);
            }
            this.reload(repo, cx);
        })
        .on_end(move |this, _, cx| {
            if let Some(e) = this.tabs.iter_mut().find(|t| t.id == repo).and_then(|t| t.message_edit.as_mut()) {
                e.busy = false;
            }
            cx.notify();
        });
        self.write(w, cx);
    }
}

fn message_editor(e: &MessageEdit, repo: u32, window: &Window, cx: &mut Context<GitVolt>) -> AnyElement {
    use crate::ui::controls::{ButtonKind, button};
    let can = !e.busy && !e.summary.read(cx).text().trim().is_empty();
    // The commit box's one text box; the description from two lines, growing to eight (`.head-message-editor`).
    // Dragged taller, it fills the section: the description takes what the split gives, its rows the least.
    let rows = crate::commit_box::grown_rows(e.body.read(cx), 2, 8);
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .gap(px(6.))
        .mb(px(8.))
        .p(px(2.))
        .child(crate::commit_box::message_fields_sized(&e.summary, &e.body, rows, true, window, cx))
        .when_some(e.upstream.clone().or_else(|| e.pushed.clone()), |d, u| {
            d.child(
                div()
                    .text_size(px(12.))
                    .text_color(theme::status_modified())
                    .child(format!("This commit is on {u}; you'll need to force push.")),
            )
        })
        .when(e.older, |d| {
            d.child(
                div()
                    .text_size(px(12.))
                    .text_color(theme::status_modified())
                    .child("Saving rebases the commits above it."),
            )
        })
        .child(
            div()
                .flex()
                .justify_end()
                .items_center()
                .gap(px(6.))
                .children(
                    e.stacked
                        .as_ref()
                        .filter(|_| e.older)
                        .map(|(names, on)| stacked_check(names, *on, &e.stacked_focus, repo, cx)),
                )
                .child(crate::ui::anchor(
                    "message-cancel",
                    button("message-cancel", "Cancel", ButtonKind::Plain, true).on_click(cx.listener(
                        move |this, _, _, cx| {
                            if let Some(t) = this.tabs.iter_mut().find(|t| t.id == repo) {
                                t.message_edit = None;
                            }
                            cx.notify();
                        },
                    )),
                ))
                .child(crate::ui::anchor(
                    "message-save",
                    button("message-save", "Save", ButtonKind::Positive, can)
                        .on_click(cx.listener(move |this, _, _, cx| this.save_message_edit(repo, cx))),
                )),
        )
        .into_any_element()
}

/// Rebase's checkbox in the actions row's free left side, so nothing shifts when the plan comes: off, the stacked
/// branches stay where they are.
fn stacked_check(names: &[String], on: bool, focus: &FocusHandle, repo: u32, cx: &mut Context<GitVolt>) -> AnyElement {
    let el = div()
        .id("message-stacked")
        .flex()
        .flex_1()
        .min_w_0()
        .items_center()
        .gap(px(6.))
        .border_1()
        .border_color(transparent_black())
        .rounded(px(3.))
        .focus_visible(|d| d.border_color(theme::focus_outline()))
        .cursor_pointer()
        .text_size(px(12.))
        .whitespace_nowrap()
        .on_click(cx.listener(move |this, _, _, cx| this.toggle_message_edit_stacked(repo, cx)))
        .child(crate::ui::controls::check_box(on, 13.).mt_0())
        .child(div().flex_none().child(crate::irebase::model::move_stacked_label(names.len())))
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .text_color(theme::text_secondary())
                .child(format!("({})", names.join(", "))),
        );
    let weak = cx.weak_entity();
    let el = crate::ui::controls::tabbable_bare(el, focus, move |_, cx| {
        weak.update(cx, |this, cx| this.toggle_message_edit_stacked(repo, cx)).ok();
    });
    tip(names.join(", "), el).key("message-stacked").into_any_element()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn commit_view(
    c: &Commit,
    height: f32,
    edit: Option<(&MessageEdit, u32)>,
    editable: Option<bool>,
    mr_buttons: Vec<(String, String)>,
    v_badge: &FocusHandle,
    window: &Window,
    cx: &mut Context<GitVolt>,
) -> impl IntoElement + use<> {
    let parents = c.parents.iter().enumerate().map(|(i, p)| {
        let sha = p.clone();
        hash_button(("parent", i), p, "Go to parent commit", cx, move |this, cx| this.go_to_commit(sha.clone(), cx))
    });
    let parents: Vec<AnyElement> = parents.collect();
    let parent_label = match c.parents.len() {
        0 => None,
        1 => Some("parent:"),
        _ => Some("parents:"),
    };
    let full = c.full_id.clone();
    let date_col = |top: Option<i64>, authored: Option<i64>| {
        div()
            .flex()
            .flex_col()
            .flex_none()
            .ml_auto()
            .items_end()
            .text_size(px(12.))
            .line_height(px(15.6))
            .text_color(theme::text_normal())
            .children(top.map(|at| date_text(at, None)))
            .children(authored.map(|at| {
                div().text_size(px(11.)).text_color(theme::text_disabled()).child(date_text(at, Some("authored")))
            }))
    };
    // Hovering shows their full `Name <email>` (`Person` in `DetailsPanel.tsx`).
    let person = |name: &SharedString, email: &str, size: f32| {
        tip(
            person_label(name, email),
            div()
                .flex()
                .min_w_0()
                .items_center()
                .gap(px(6.))
                .child(avatar(name, email, size))
                .child(div().min_w_0().truncate().text_color(theme::text_selected()).child(name.clone())),
        )
    };
    let author = div()
        .flex()
        .flex_none()
        .min_h(px(32.))
        .items_center()
        .gap(px(8.))
        .min_w_0()
        .child(person(&c.author, &c.email, 28.))
        .child(date_col(c.committer.is_none().then_some(c.date), c.authored));
    let committer = c.committer.as_ref().map(|(name, email)| {
        div()
            .flex()
            .flex_none()
            .min_h(px(32.))
            .items_center()
            .gap(px(8.))
            .min_w_0()
            .child(person(name, email, 20.))
            .child(div().text_color(theme::text_disabled()).child("committed"))
            .child(date_col(Some(c.date), None))
    });
    // Editing, it takes the editor's whole height, at least its own (the web's `min-height: max-content`): the files
    // below give way rather than the editor's lines and buttons being cut off.
    let editing = edit.is_some_and(|(e, _)| e.id == c.full_id.as_ref());
    div()
        .flex()
        .flex_col()
        .flex_none()
        .when(!editing, |d| d.h(px(height)).min_h(px(72.)))
        .when(editing, |d| d.min_h(px(height.max(72.))))
        .overflow_hidden()
        .px(px(12.))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_none()
                .gap(px(4.))
                .mb(px(6.))
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .h(px(37.))
                        .mx(px(-12.))
                        .px(px(12.))
                        .items_center()
                        .bg(theme::file_bar_bg())
                        .border_b_1()
                        .border_color(theme::section_border())
                        .gap(px(10.))
                        .child(div().flex().flex_1().min_w_0().child(signature_badge(c, v_badge, window, cx)))
                        .child(
                            div()
                                .flex()
                                .flex_none()
                                .gap(px(8.))
                                .text_color(theme::text_secondary())
                                .child("commit:")
                                .child(hash_button("commit-sha", &c.id, "Copy full SHA", cx, move |this, cx| {
                                    this.copy_text(full.to_string(), cx)
                                })),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_1()
                                .justify_end()
                                .gap(px(8.))
                                .whitespace_nowrap()
                                .text_color(theme::text_secondary())
                                .children(parent_label)
                                .child(div().flex().flex_none().gap(px(6.)).children(parents)),
                        ),
                )
                .child(author)
                .children(committer)
                .when(!c.co_authors.is_empty(), |d| {
                    d.child(div().flex().flex_none().gap(px(6.)).children(c.co_authors.iter().map(|(n, email)| {
                        tip(
                            person_label(n, email),
                            div()
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .pr(px(6.))
                                .pl(px(1.))
                                .py(px(1.))
                                .rounded(px(10.))
                                .bg(theme::panel_bg1())
                                .child(avatar(n, email, 18.))
                                .child(n.clone()),
                        )
                    })))
                }),
        )
        .map(|d| match edit.filter(|(e, _)| e.id == c.full_id.as_ref()) {
            Some((e, repo)) => d.child(message_editor(e, repo, window, cx)),
            // The box's own scrollbar, inside its right edge, as `overflow: auto` draws Chromium's.
            None => d.child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .mb(px(8.))
                    .rounded(px(4.))
                    .bg(theme::app_bg())
                    .overflow_hidden()
                    .child(message_box(c, editable, mr_buttons, cx))
                    .child(crate::ui::scrollbar::vertical("message-bar", &c.scroll)),
            ),
        })
}

/// The message, scrolling in its box: the pencil, the summary, the body and the MR/PR buttons (`.commit-message.message-box`).
fn message_box(
    c: &Commit,
    editable: Option<bool>,
    mr_buttons: Vec<(String, String)>,
    cx: &mut Context<GitVolt>,
) -> impl IntoElement + use<> {
    div()
        // Its scroll is the commit's: another commit's message opens at its top, a refresh keeps the place.
        .id(ElementId::Name(format!("message-{}", c.full_id).into()))
        .relative()
        .flex_1()
        .min_w_0()
        .overflow_y_scroll()
        .restrict_scroll_to_axis()
        .track_scroll(&c.scroll)
        .px(px(10.))
        .pt(px(6.))
        .pb(px(8.))
        // The pencil comes first in the web's box, so the summary keeps its 4 px top margin.
        .when_some(editable, |d, older| {
            d.child(crate::ui::anchor(
                "message-edit",
                tip(
                    if older {
                        "Edit the commit message (rebases the commits above it)"
                    } else {
                        "Edit the commit message"
                    },
                    div()
                        .id("message-edit")
                        .absolute()
                        .top(px(4.))
                        .right(px(4.))
                        .flex()
                        .size(px(22.))
                        .items_center()
                        .justify_center()
                        .rounded(px(4.))
                        .cursor_pointer()
                        .hover(|d| d.bg(theme::hover_row()))
                        .on_click(cx.listener(move |this, _, window, cx| this.start_message_edit(older, window, cx)))
                        .child(icon("pencil", 13., theme::text_secondary())),
                ),
            ))
        })
        .child(
            div()
                // Only the summary sits beside the pencil; the description below takes the whole width.
                .when(editable.is_some(), |d| d.mt(px(4.)).pr(px(20.)))
                .text_size(px(14.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text_selected())
                .mb(px(6.))
                .map(|d| match &c.text {
                    Some((summary, _)) => d.child(summary.clone()),
                    None => d.child(c.summary.clone()),
                }),
        )
        .map(|d| match &c.text {
            Some((_, body)) if !c.body.is_empty() => d.child(div().line_height(px(18.2)).child(body.clone())),
            _ => d.children(c.body.iter().map(|l| div().min_h(px(18.2)).child(l.clone()))),
        })
        // One `Open !12` per MR/PR the message names, opened in the browser (`.mr-buttons`).
        .when(!mr_buttons.is_empty(), |d| {
            d.child(div().flex().flex_wrap().gap(px(6.)).mt(px(8.)).children(mr_buttons.into_iter().enumerate().map(
                |(i, (label, url))| {
                    div()
                        .id(("mr-button", i))
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .px(px(8.))
                        .py(px(2.))
                        .rounded(px(4.))
                        .border_1()
                        .border_color(theme::section_border())
                        .text_color(theme::text_normal())
                        .cursor_pointer()
                        .hover(|d| d.bg(theme::hover_row()))
                        .on_click(cx.listener(move |this, _, _, _| this.forge_open_url(url.clone())))
                        .child(icon("git-pull-request", 12., theme::text_normal()))
                        .child(label)
                },
            )))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[gpui::test]
    fn a_reread_keeps_the_messages_scroll_and_another_commit_starts_at_its_top(cx: &mut TestAppContext) {
        let (window, mut cx, _runtime) = crate::app::tests::with_rows(cx, 2);
        let read = |i: usize| NearRead {
            details: json!({ "id": format!("{i:040}"), "parents": [], "author": { "name": "Ada" }, "committer": { "time": 0 } }),
            message: json!({ "summary": "Change", "body": "A long description" }),
            files: json!({ "files": [], "added": 0, "deleted": 0 }),
        };
        let offset = |v: &GitVolt| v.tabs[0].commit.as_ref().map(|c| c.scroll.offset().y);
        window
            .update(&mut cx, |v, _, cx| {
                v.tabs[0].selected = Some(0);
                v.tabs[0].near.keep(format!("{:040}", 0), read(0));
                v.read_commit(1, format!("{:040}", 0), cx);
                v.tabs[0].commit.as_ref().unwrap().scroll.set_offset(point(px(0.), px(-40.)));
                v.read_commit(1, format!("{:040}", 0), cx);
                assert_eq!(offset(v), Some(px(-40.)), "a refresh keeps the place");
                v.tabs[0].selected = Some(1);
                v.tabs[0].near.keep(format!("{:040}", 1), read(1));
                v.read_commit(1, format!("{:040}", 1), cx);
                assert_eq!(v.tabs[0].commit.as_ref().unwrap().full_id.as_ref(), format!("{:040}", 1));
                assert_eq!(offset(v), Some(px(0.)), "another commit opens at its top");
            })
            .unwrap();
    }

    /// The panel's three reads (asked together, `reads::commit`) land for the commit still shown, each failure in its
    /// own place; for one left meanwhile, nothing lands.
    #[gpui::test]
    fn a_commits_reads_land_only_while_it_is_shown(cx: &mut TestAppContext) {
        let (window, mut cx, _runtime) = crate::app::tests::with_rows(cx, 2);
        let errors = |v: &GitVolt| (v.tabs[0].details_error.clone(), v.tabs[0].files_error.clone());
        // No repository 1 in this core: every read fails.
        window
            .update(&mut cx, |v, _, cx| {
                v.tabs[0].selected = Some(0);
                v.read_commit(1, format!("{:040}", 0), cx);
                v.tabs[0].selected = Some(1);
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(window.read_with(&cx, |v, _| errors(v)).unwrap(), (None, None), "left meanwhile: dropped");
        window.update(&mut cx, |v, _, cx| v.read_commit(1, format!("{:040}", 1), cx)).unwrap();
        cx.run_until_parked();
        let (details, files) = window.read_with(&cx, |v, _| errors(v)).unwrap();
        assert_eq!(details.map(|d| d.0), Some(format!("{:040}", 1)));
        assert_eq!(files.map(|f| f.0), Some(format!("{:040}", 1)));
    }
}
