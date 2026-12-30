//! The MR/PR view (`ui/src/forge/mrview/`): the tab's left flyout, over the graph or docked beside it. It shows what's loaded at once, loads the rest,
//! and the poller keeps it fresh. What a body says goes through `crate::md`.

pub(crate) mod actions;
pub(crate) mod checkout;
mod compare;
pub(crate) mod header;
mod merge;
pub(crate) mod people;
mod system_note;
pub(crate) mod thread;

use super::section::state_icon;
use super::store::Refreshing;
use super::text::{mr_name, mr_ref};
use crate::app::{GitVolt, Tab, core_repo, icon};
use crate::md::field::{FieldEvent, FieldOptions, MarkdownField, PeopleSource};
use crate::md::links::{LinkEnv, Project};
use crate::md::view::{Content, MdEvent, MdView};
use crate::theme;
use crate::ui::tooltip::tip;
use gitvolt_core::forge::ForgeKind;
use gitvolt_core::forge::types::{ForgeMr, ForgeMrDetail};
use gpui::prelude::*;
use gpui::*;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

pub(crate) const FLYOUT_MIN: f32 = 360.;
const FLYOUT_DEFAULT: f32 = 560.;
pub(crate) const FLYOUT_MAX: f32 = 760.;
const CENTER_KEEP: f32 = 240.;
const DOCK_DEFAULT: f32 = 480.;
const DOCK_KEEP: f32 = 640.;

/// Within its bounds and leaving `CENTER_KEEP` beside it (web: `flyoutWidth`).
pub(crate) fn flyout_width(preferred: Option<f32>, room: f32) -> f32 {
    let want = preferred.unwrap_or(FLYOUT_DEFAULT).clamp(FLYOUT_MIN, FLYOUT_MAX);
    want.min(room - CENTER_KEEP).max(FLYOUT_MIN.min(room)).round()
}

fn can_dock(room: f32) -> bool {
    room - DOCK_KEEP >= FLYOUT_MIN
}

/// A flyout's edge being dragged: where it started, the width then, docked, the room it fits in, and the width it has now,
/// kept once on release (`FlyoutHost`'s `startResize`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct FlyoutDrag {
    pub(crate) x: f32,
    pub(crate) w: f32,
    pub(crate) docked: bool,
    pub(crate) room: f32,
    pub(crate) live: f32,
}

/// `dockWidth`.
fn dock_width(preferred: Option<f32>, room: f32) -> f32 {
    let want = preferred.unwrap_or(DOCK_DEFAULT).clamp(FLYOUT_MIN, FLYOUT_MAX);
    want.min(room - DOCK_KEEP).max(FLYOUT_MIN).round()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    None,
    Review,
    Edit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActivityTab {
    Activity,
    Comments,
    Diff,
}

#[derive(Debug, Clone, PartialEq, Default)]
enum RangeState {
    #[default]
    Loading,
    Ready {
        commits: Option<Vec<(String, String)>>,
        /// More than `header::MAX_WALK`: `commits` are the newest of them.
        more: bool,
        files: u64,
        added: u64,
        deleted: u64,
    },
    None,
}

/// Where the keyboard goes back to when the flyout closes (web: `flyout.ts`): its frame says whether focus is inside;
/// the opener is what had it the frame the flyout opened.
pub(crate) struct MrFocus {
    frame: FocusHandle,
    opener: Option<FocusHandle>,
    take_opener: bool,
    give_back: bool,
}

impl MrFocus {
    pub(crate) fn new(cx: &mut App) -> Self {
        Self { frame: cx.focus_handle(), opener: None, take_opener: false, give_back: false }
    }
}

/// A view's own state: it outlives closing the view, so a half-written reply stays for the session.
pub(crate) struct MrUi {
    mode: Mode,
    pub(crate) busy: Option<actions::Busy>,
    pub(crate) scroll: ScrollHandle,
    tab: ActivityTab,
    comment: Option<Entity<MarkdownField>>,
    replies: HashMap<String, Entity<MarkdownField>>,
    reply_open: HashSet<String>,
    /// The boxes sending (a thread's id, "" for the new comment's), each with whether its Reply and resolve sent it.
    reply_busy: HashMap<String, bool>,
    note_edit: HashMap<String, Entity<MarkdownField>>,
    note_busy: Option<String>,
    bodies: HashMap<String, (String, Entity<MdView>)>,
    folds: HashMap<String, bool>,
    pub(crate) reaction_picker: Option<thread::PickerAt>,
    stats: RangeState,
    stats_for: Option<(String, String, String)>,
    commits_open: bool,
    comparing: bool,
    rechecking: bool,
    missed: bool,
    pub(crate) review: actions::ReviewUi,
    pub(crate) edit: Option<actions::EditUi>,
    pub(crate) merge: merge::MergeUi,
    pub(crate) picker: Option<people::Pop>,
    /// Where the view was scrolled when Edit opened.
    edit_was: Option<Point<Pixels>>,
}

impl MrUi {
    /// Edit starts at the top (the form); leaving it drops the form and puts the scroll back (web: `MrBody`).
    fn set_mode(&mut self, mode: Mode) {
        if mode == Mode::Edit && self.mode != Mode::Edit {
            self.edit_was = Some(self.scroll.offset());
            self.scroll.set_offset(point(px(0.), px(0.)));
        } else if mode != Mode::Edit && self.mode == Mode::Edit {
            self.edit = None;
            if let Some(at) = self.edit_was.take() {
                self.scroll.set_offset(at);
            }
        }
        self.mode = mode;
    }
}

impl Default for MrUi {
    fn default() -> Self {
        Self {
            mode: Mode::None,
            busy: None,
            scroll: ScrollHandle::new(),
            tab: ActivityTab::Activity,
            comment: None,
            replies: HashMap::new(),
            reply_open: HashSet::new(),
            reply_busy: HashMap::new(),
            note_edit: HashMap::new(),
            note_busy: None,
            bodies: HashMap::new(),
            folds: HashMap::new(),
            reaction_picker: None,
            stats: RangeState::Loading,
            stats_for: None,
            commits_open: false,
            comparing: false,
            rechecking: false,
            missed: false,
            review: Default::default(),
            edit: None,
            merge: Default::default(),
            picker: None,
            edit_was: None,
        }
    }
}

impl MrUi {
    /// Its rendered description and notes, for a change of the reading settings.
    pub(crate) fn bodies(&self) -> impl Iterator<Item = &Entity<MdView>> {
        self.bodies.values().map(|(_, view)| view)
    }
}

/// The project a body's links resolve against.
pub(crate) fn link_env(tab: &Tab) -> LinkEnv {
    let Some(kind) = tab.forge.kind else { return LinkEnv::default() };
    let md_kind = match kind {
        ForgeKind::GitLab => crate::md::links::ForgeKind::Gitlab,
        ForgeKind::GitHub => crate::md::links::ForgeKind::Github,
        ForgeKind::Forgejo => crate::md::links::ForgeKind::Forgejo,
    };
    let project = tab.forge.project.as_ref().map(|p| Project {
        path: p.path.clone(),
        web_url: p.web_url.trim_end_matches('/').to_string(),
        host: p.host.clone(),
        default_branch: p.default_branch.clone(),
        id: Some(p.id),
    });
    let graph = tab.graph.clone();
    let users = tab.forge.remote.clone().map(|r| (crate::app::core_repo(tab.id), r));
    LinkEnv {
        sha256: graph.as_ref().is_some_and(|g| g.sha256()),
        users,
        kind: Some(md_kind),
        project,
        full_sha: Some(std::rc::Rc::new(move |prefix: &str| {
            graph.as_ref()?.by_sha.keys().find(|s| s.starts_with(prefix)).map(|s| s.to_string())
        })),
    }
}

pub(crate) fn flavor_of(kind: ForgeKind) -> crate::md::ast::Flavor {
    match kind {
        ForgeKind::GitLab => crate::md::ast::Flavor::Gitlab,
        ForgeKind::GitHub => crate::md::ast::Flavor::Github,
        ForgeKind::Forgejo => crate::md::ast::Flavor::Forgejo,
    }
}

impl GitVolt {
    /// The tab's view of this MR/PR, on top. Already open on it: left as it is (web: `openMrView`).
    pub(crate) fn forge_open_mr(&mut self, tab: u32, number: u64, cx: &mut Context<Self>) {
        self.forge_open_mr_as(tab, number, false, cx);
    }

    /// `forge_open_mr`, a Back/Forward place recorded first (the view being left keeps its scroll); `replace` (the
    /// sidebar list's arrow keys) swaps the current MR/PR place instead of adding one.
    pub(crate) fn forge_open_mr_as(&mut self, tab: u32, number: u64, replace: bool, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab) else { return };
        if t.forge.open_mr == Some(number) {
            cx.notify();
            return;
        }
        if self.tabs.get(self.active).is_some_and(|t| t.id == tab) {
            self.record_place(crate::nav::Place::Mr { number, scroll: 0. }, replace);
        }
        let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab) else { return };
        match t.forge.open_mr.take() {
            Some(old) => {
                if let Some(ui) = t.mr_views.get_mut(&old) {
                    ui.bodies.clear();
                }
            }
            None => self.mr_focus.take_opener = true,
        }
        t.create = None;
        t.forge.open_mr = Some(number);
        t.mr_views.entry(number).or_default();
        self.flyout_kb = None;
        // A beat of grace: arrowing down the sidebar's list opens each row in turn; only the one it rests on loads.
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(120)).await;
            weak.update(cx, |v, cx| {
                if v.tabs.iter().find(|t| t.id == tab).is_some_and(|t| t.forge.open_mr == Some(number)) {
                    v.forge_refresh_mr(tab, number, cx);
                    v.review_resume(tab, number, cx);
                }
            })
            .ok();
        })
        .detach();
        self.forge_after_open(tab, number, cx);
        cx.notify();
    }

    fn forge_after_open(&mut self, tab: u32, number: u64, cx: &mut Context<Self>) {
        self.mr_recount(tab, number, cx);
        self.merge_load_settings(tab, cx);
    }

    /// Closes the tab's view; a half-written reply stays for the session.
    pub(crate) fn forge_close_mr(&mut self, tab: u32, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab) else { return };
        if let Some(n) = t.forge.open_mr.take()
            && let Some(ui) = t.mr_views.get_mut(&n)
        {
            ui.bodies.clear();
            ui.picker = None;
            ui.reaction_picker = None;
            ui.note_edit.clear();
        }
        self.flyout_kb = None;
        self.mr_release_compare_ref(tab, cx);
        self.mr_focus.give_back = true;
        cx.notify();
    }

    /// At a frame's start, before it's drawn: the opener the flyout just took the keyboard from, or the keyboard back to it
    /// when the flyout closed with focus inside (or lost with what had it); focus outside stays where it is.
    pub(crate) fn mr_focus_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let f = &mut self.mr_focus;
        if std::mem::take(&mut f.take_opener) {
            f.opener = window.focused(cx).filter(|h| !f.frame.contains(h, window));
        }
        if !std::mem::take(&mut f.give_back) {
            return;
        }
        let opener = f.opener.take();
        if window.focused(cx).is_some() && !f.frame.contains_focused(window, cx) {
            return;
        }
        // Not drawn any more (a menu that closed): the app's.
        let to = opener.filter(|o| self.focus.contains(o, window)).unwrap_or_else(|| self.focus.clone());
        window.focus(&to, cx);
    }

    fn mr_ui(&mut self, tab: u32, number: u64) -> Option<&mut MrUi> {
        self.tabs.iter_mut().find(|t| t.id == tab)?.mr_views.get_mut(&number)
    }

    /// The Markdown field of a comment or reply, made the first time.
    fn mr_field(
        &mut self,
        tab: u32,
        number: u64,
        key: FieldKey,
        cx: &mut Context<Self>,
    ) -> Option<Entity<MarkdownField>> {
        let t = self.tabs.iter().find(|t| t.id == tab)?;
        let kind = t.forge.kind?;
        let existing = {
            let ui = t.mr_views.get(&number)?;
            match &key {
                FieldKey::Comment => ui.comment.clone(),
                FieldKey::Reply(d) => ui.replies.get(d).cloned(),
                FieldKey::NoteEdit(n) => ui.note_edit.get(n).cloned(),
            }
        };
        if existing.is_some() {
            return existing;
        }
        let (label, placeholder) = match &key {
            FieldKey::Comment => ("Write a comment", "Write a comment"),
            FieldKey::Reply(_) => ("Reply", "Write a reply"),
            FieldKey::NoteEdit(_) => ("Edit comment", ""),
        };
        let md = self.comment_md(core_repo(tab), link_env(t), flavor_of(kind));
        let people = self.mr_people_source(tab, number);
        let opts = FieldOptions {
            md,
            label: label.into(),
            placeholder: placeholder.into(),
            rows: 4,
            grow_preview: false,
            people: Some(people),
        };
        let (api, rt, retired) = (self.api.clone(), self.rt.clone(), self.retired_images.clone());
        let field = cx.new(|cx| MarkdownField::new(opts, api, rt, retired, cx));
        let sub_key = key.clone();
        cx.subscribe(&field, move |this, _, e: &FieldEvent, cx| match e {
            FieldEvent::Submit { shift } => this.mr_field_submit(tab, number, &sub_key, *shift, cx),
            FieldEvent::Changed => cx.notify(),
            FieldEvent::Blurred => {}
        })
        .detach();
        let ui = self.mr_ui(tab, number)?;
        match key {
            FieldKey::Comment => ui.comment = Some(field.clone()),
            FieldKey::Reply(d) => {
                ui.replies.insert(d, field.clone());
            }
            FieldKey::NoteEdit(n) => {
                ui.note_edit.insert(n, field.clone());
            }
        }
        Some(field)
    }

    /// `@username`: the MR/PR's own people first, then what the forge's search finds.
    pub(crate) fn mr_people_source(&self, tab: u32, number: u64) -> PeopleSource {
        use crate::md::complete::Person;
        let mut participants: Vec<Person> = Vec::new();
        if let Some(t) = self.tabs.iter().find(|t| t.id == tab) {
            let mut add = |u: &gitvolt_core::forge::types::ForgeUser| {
                if !participants.iter().any(|p| p.username == u.username) {
                    participants.push(Person { id: u.id, username: u.username.clone(), name: u.name.clone() });
                }
            };
            if let Some(d) = t.forge.details.get(&number) {
                add(&d.mr.author);
                d.reviewers.iter().for_each(&mut add);
                d.assignees.iter().for_each(&mut add);
            }
            for d in t.forge.discussions.get(&number).into_iter().flatten() {
                d.notes.iter().for_each(|n| add(&n.author));
            }
        }
        let remote = self.tabs.iter().find(|t| t.id == tab).and_then(|t| t.forge.remote.clone());
        let (api, rt) = (self.api.clone(), self.rt.clone());
        let search: Option<crate::md::field::PeopleSearch> = remote.map(|remote| {
            std::rc::Rc::new(move |q: String, cx: &mut App| {
                let (api, rt, remote) = (api.clone(), rt.clone(), remote.clone());
                cx.spawn(async move |_| {
                    let users = super::ask::<Vec<gitvolt_core::forge::types::ForgeUser>>(
                        api,
                        rt,
                        gitvolt_core::api::Request::ForgeSearchUsers { repo: core_repo(tab), remote, query: q },
                    )
                    .await
                    .unwrap_or_default();
                    users.into_iter().map(|u| Person { id: u.id, username: u.username, name: u.name }).collect()
                })
            }) as crate::md::field::PeopleSearch
        });
        PeopleSource { participants, search, avatar: None }
    }

    /// A rendered body, made once per note and its text; what it links to acts through the app.
    pub(crate) fn mr_body(
        &mut self,
        tab: u32,
        number: u64,
        key: &str,
        text: &str,
        cx: &mut Context<Self>,
    ) -> Option<Entity<MdView>> {
        self.mr_body_on(tab, number, key, text, None, cx)
    }

    /// The same, for a note whose suggestions replace known lines.
    pub(crate) fn mr_body_on(
        &mut self,
        tab: u32,
        number: u64,
        key: &str,
        text: &str,
        base: Option<crate::md::SuggestionBase>,
        cx: &mut Context<Self>,
    ) -> Option<Entity<MdView>> {
        let t = self.tabs.iter().find(|t| t.id == tab)?;
        if let Some((seen, view)) = t.mr_views.get(&number)?.bodies.get(key)
            && seen == text
        {
            return Some(view.clone());
        }
        let kind = t.forge.kind?;
        let mut opts = self.comment_md(core_repo(tab), link_env(t), flavor_of(kind));
        opts.base = base;
        let (api, rt, retired) = (self.api.clone(), self.rt.clone(), self.retired_images.clone());
        let content: Arc<str> = Arc::from(text);
        let view = cx.new(|cx| {
            let mut v = MdView::new(opts, api, rt, retired, cx);
            v.set_content(Content::Text(content), false, cx);
            v
        });
        cx.subscribe(&view, move |this, _, e: &MdEvent, cx| this.mr_md_event(tab, e, cx)).detach();
        let ui = self.mr_ui(tab, number)?;
        ui.bodies.insert(key.to_string(), (text.to_string(), view.clone()));
        Some(view)
    }

    fn mr_md_event(&mut self, tab: u32, e: &MdEvent, cx: &mut Context<Self>) {
        match e {
            MdEvent::OpenFile { path, commit, .. } => {
                if commit == "worktree" {
                    self.open_worktree_file(path, cx);
                } else {
                    self.open_path_at(path, commit, false, cx);
                }
            }
            MdEvent::ShowCommit { sha } => self.go_to_sha_place(sha, cx),
            MdEvent::OpenMr { number, web_url } => self.forge_open_or_browse(*number, web_url.clone(), cx),
            MdEvent::TooLarge => cx.notify(),
            MdEvent::ImageExpired => self.mr_refresh_signed(tab, super::poll::now_ms(), cx),
            MdEvent::Zoom(_) => {}
        }
    }

    /// An expired signed picture: the open view's bodies again, for fresh addresses, at most once a minute (web:
    /// `refreshSignedImages`).
    fn mr_refresh_signed(&mut self, tab: u32, now: i64, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab) else { return };
        let Some(number) = t.forge.open_mr else { return };
        if t.forge.signed_refreshed_at.is_some_and(|at| now - at < 60_000) {
            return;
        }
        t.forge.signed_refreshed_at = Some(now);
        self.forge_refresh_mr(tab, number, cx);
    }

    pub(crate) fn mr_dock_width(&self, room: f32) -> Option<f32> {
        let t = self.tabs.get(self.active)?;
        t.forge.open_mr?;
        // Docked, it's a pane beside an open file too; File History takes the centre whole.
        if self.prefs["flyoutDock"]["docked"].as_bool() != Some(true) || !can_dock(room) || t.history.is_some() {
            return None;
        }
        let live = self.mr_drag.filter(|d| d.docked).map(|d| d.live);
        Some(dock_width(live.or_else(|| self.prefs["flyoutDock"]["width"].as_f64().map(|w| w as f32)), room))
    }

    /// The floating flyout's preferred width: a drag's as it goes, else the profile's.
    pub(crate) fn flyout_pref(&self) -> Option<f32> {
        let live = self.mr_drag.filter(|d| !d.docked).map(|d| d.live);
        live.or_else(|| self.profile["flyoutWidth"].as_f64().map(|w| w as f32))
    }

    fn mr_toggle_dock(&mut self, cx: &mut Context<Self>) {
        let on = self.prefs["flyoutDock"]["docked"].as_bool() == Some(true);
        self.prefs["flyoutDock"]["docked"] = serde_json::json!(!on);
        self.save_layout();
        cx.notify();
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum FieldKey {
    Comment,
    Reply(String),
    NoteEdit(String),
}

/// The view's one note for one failure: its own refresh's, when what's shown is older (`known`; else the body says it
/// couldn't load), else the poll's, without the badges' (not the view's).
fn view_note(f: &super::store::TabForge, number: u64, r: &str, known: bool, now_ms: i64) -> Option<String> {
    match f.detail_errors.get(&number) {
        Some(e) => known.then(|| format!("Couldn't refresh {r}: {e}")),
        None => super::store::stale_text(f, now_ms, false),
    }
}

/// A flyout's frame around the view: the header (title, dock, refresh, browser, ×), and its scrolling body.
pub(crate) fn mr_flyout(
    this: &mut GitVolt,
    room: f32,
    window: &mut Window,
    cx: &mut Context<GitVolt>,
) -> Option<(AnyElement, bool)> {
    if this.tabs.get(this.active)?.create.is_some() {
        return crate::forge::create::create_flyout(this, room, window, cx).map(|f| (f, false));
    }
    let t = this.tabs.get(this.active)?;
    let tab = t.id;
    let number = t.forge.open_mr?;
    let kind = t.forge.kind.unwrap_or(ForgeKind::GitLab);
    let docked = this.mr_dock_width(room).is_some();
    if t.history.is_some() || (t.diff.is_some() && !docked) {
        // A file on top of a floating view: it waits under it.
        return None;
    }
    let r = mr_ref(kind, number);
    let label = format!("{} {r}", mr_name(kind));
    let detail: Option<ForgeMrDetail> = t.forge.details.get(&number).cloned();
    let mr: Option<ForgeMr> = detail.as_ref().map(|d| d.mr.clone()).or_else(|| t.forge.known_mr(number).cloned());
    let error = t.forge.detail_errors.get(&number).cloned();
    let note = view_note(&t.forge, number, &r, mr.is_some(), super::poll::now_ms());
    let refreshing = t.forge.refreshing.contains(&Refreshing::Mr(number));
    let width =
        if docked { this.mr_dock_width(room).unwrap_or(DOCK_DEFAULT) } else { flyout_width(this.flyout_pref(), room) };
    let dockable = can_dock(room);
    let web_url = mr.as_ref().map(|m| m.web_url.clone());
    let title = mr.as_ref().map(|m| m.title.clone()).unwrap_or_default();
    let head_btn = |id: &'static str| {
        div()
            .id(id)
            .flex()
            .flex_none()
            .size(px(24.))
            .items_center()
            .justify_center()
            .rounded(px(4.))
            .cursor_pointer()
            .hover(|d| d.bg(theme::hover_row()))
    };
    let spin = |n: &'static str, _key: &'static str| crate::ui::spin::spinner(n, 14., theme::text_secondary());
    let dock_tip = if docked {
        "Undock (float over the graph)"
    } else if dockable {
        "Dock beside the graph"
    } else {
        "The window is too narrow to dock"
    };
    let mut head = div()
        .flex()
        .flex_none()
        .items_start()
        .gap(px(6.))
        .pt(px(8.))
        .pb(px(8.))
        .pl(px(12.))
        .pr(px(8.))
        .border_b_1()
        .border_color(theme::section_border())
        .child(
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .items_start()
                .gap(px(6.))
                .pt(px(2.))
                .text_size(px(14.))
                .line_height(px(18.9))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text_selected())
                .children(mr.as_ref().map(|m| div().mt(px(2.)).flex_none().child(state_icon(m.state, 14.))))
                .child(div().flex_1().min_w_0().child(format!("{r} {}", crate::md::emoji::emojify(&title)))),
        );
    head = head.child(tip(
        dock_tip,
        crate::ui::anchor(
            "mr-dock",
            head_btn("mr-dock")
                .when(dockable || docked, |d| d.on_click(cx.listener(|v, _, _, cx| v.mr_toggle_dock(cx))))
                .child(icon(
                    if docked { "arrow-right-from-line" } else { "arrow-left-to-line" },
                    14.,
                    theme::text_secondary(),
                )),
        ),
    ));
    if let Some(url) = web_url {
        let refresh_icon: AnyElement = if refreshing {
            spin("refresh-cw", "mr-refreshing").into_any_element()
        } else {
            icon("refresh-cw", 14., theme::text_secondary()).into_any_element()
        };
        head = head
            .child(tip(
                format!("Refresh {r}"),
                crate::ui::anchor(
                    "mr-refresh",
                    head_btn("mr-refresh")
                        .on_click(cx.listener(move |v, _, _, cx| v.forge_refresh_mr_now(tab, number, cx)))
                        .child(refresh_icon),
                ),
            ))
            .child(tip(
                "Open in browser",
                crate::ui::anchor(
                    "mr-browser",
                    head_btn("mr-browser")
                        .on_click(cx.listener(move |v, _, _, _| v.forge_open_url(url.clone())))
                        .child(icon("external-link", 14., theme::text_secondary())),
                ),
            ));
    }
    head = head.child(tip(
        "Close (Esc)",
        crate::ui::anchor(
            "mr-close",
            head_btn("mr-close").on_click(cx.listener(move |v, _, _, cx| v.forge_close_mr(tab, cx))).child(icon(
                "x",
                14.,
                theme::text_secondary(),
            )),
        ),
    ));
    let mut body = div()
        .id(ElementId::Name(format!("mr-body:{number}").into()))
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .restrict_scroll_to_axis()
        .gap(px(12.))
        .pt(px(12.))
        .pb(px(12.))
        .pl(px(12.))
        .pr(px(12.));
    if let Some(ui) = this.tabs.get(this.active).and_then(|t| t.mr_views.get(&number)) {
        body = body.track_scroll(&ui.scroll);
    }
    if let Some(s) = note {
        body = body.child(div().text_size(px(11.)).text_color(theme::orange()).child(s));
    }
    match &mr {
        None => {
            body = body.child(
                div()
                    .text_color(theme::text_secondary())
                    .child(error.map_or("Loading…".to_string(), |e| format!("Couldn't load {label}: {e}"))),
            );
        }
        Some(m) => {
            body = body.child(header::mr_header(this, tab, kind, m, detail.as_ref(), window, cx));
            let editing =
                this.tabs.get(this.active).and_then(|t| t.mr_views.get(&number)).is_some_and(|u| u.mode == Mode::Edit)
                    && matches!(
                        m.state,
                        gitvolt_core::forge::types::MrState::Open | gitvolt_core::forge::types::MrState::Draft
                    );
            if !editing {
                // Its place in the column's gaps, with or without a stack.
                body = body.child(
                    super::stack::stack_panel(this, tab, kind, m, cx).unwrap_or_else(|| div().into_any_element()),
                );
            }
            body = body.children(actions::mr_forms(this, tab, kind, m, detail.as_ref(), window, cx));
            if !editing {
                body = body.children(merge::merge_box(this, tab, kind, m, detail.as_ref(), cx));
                body = body.child(thread::description(this, tab, kind, m, detail.as_ref(), cx));
                body = body.child(thread::activity(this, tab, kind, m, detail.as_ref(), window, cx));
                if let Some(field) = this.mr_field(tab, number, FieldKey::Comment, cx) {
                    body = body.child(
                        div()
                            .px(px(12.))
                            .py(px(10.))
                            .rounded(px(8.))
                            .border_1()
                            .border_color(theme::section_border())
                            .bg(theme::panel_bg1())
                            .child(thread::reply_box(this, tab, kind, number, None, field, None, cx)),
                    );
                }
            }
        }
    }
    let bar = this.tabs.get(this.active).and_then(|t| t.mr_views.get(&number)).map(|u| scrollbar(&u.scroll));
    let frame = crate::ui::anchor(
        "flyout-frame",
        div()
            .id("mr-flyout")
            .key_context("MrView")
            .track_focus(&this.mr_focus.frame)
            .occlude()
            .child(crate::ui::spin::cover())
            .relative()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(width))
            .h_full()
            .min_h_0()
            .bg(theme::panel_bg1())
            .text_color(theme::text_normal())
            .border_r_1()
            .border_color(theme::section_border())
            .when(!docked, |d| d.child(crate::ui::flyout_shadow(width)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_key_down(cx.listener(move |v, e: &KeyDownEvent, window, cx| {
                if e.keystroke.key == "escape" && !e.keystroke.modifiers.modified() {
                    let ring = v.flyout_kb.clone();
                    v.mr_escape(tab, number, ring.as_deref(), window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(crate::ui::anchor(format!("{}mr", crate::ui::toast::FLYOUT_HEAD), head))
            .child(crate::ui::arm::bounds("mr-body", body))
            .children(bar)
            .child(crate::ui::tooltip::resize_tip(flyout_resizer("mr-resize", width, docked, room, this, cx))),
    )
    .into_any_element();
    Some((frame, docked))
}

/// A flyout's right edge (`.flyout-resize`): a drag fits the width to `room` as it goes, a double click resets it, and a
/// press gives it the keyboard: ←/→ 16 px, Enter the default.
pub(crate) fn flyout_resizer(
    id: &'static str,
    width: f32,
    docked: bool,
    room: f32,
    this: &GitVolt,
    cx: &mut Context<GitVolt>,
) -> Stateful<Div> {
    div()
        .id(id)
        .absolute()
        .top_0()
        .bottom_0()
        .right(px(-3.))
        .w(px(6.))
        .cursor(CursorStyle::ResizeLeftRight)
        .hover(|d| d.bg(theme::resize_edge()))
        .when(this.mr_drag.is_some(), |d| d.bg(theme::resize_edge()))
        .track_focus(&this.edge_focus[2])
        .focus_visible(|d| d.border_2().border_color(theme::focus_outline()))
        .on_key_down(cx.listener(move |v, e: &KeyDownEvent, _, cx| {
            let k = &e.keystroke;
            if k.modifiers.modified() {
                return;
            }
            match k.key.as_str() {
                "enter" => v.mr_set_width(None, docked, cx),
                "left" | "right" => {
                    let step = if k.key == "right" { 16. } else { -16. };
                    v.mr_set_width(Some((width + step).round().clamp(FLYOUT_MIN, FLYOUT_MAX)), docked, cx);
                }
                _ => return,
            }
            cx.stop_propagation();
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |v, e: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                window.focus(&v.edge_focus[2], cx);
                if e.click_count == 2 {
                    v.mr_set_width(None, docked, cx);
                    return;
                }
                v.mr_drag = Some(FlyoutDrag { x: e.position.x.as_f32(), w: width, docked, room, live: width });
                cx.notify();
            }),
        )
}

/// A dragged edge's width, fitted as the view will show it (`FlyoutHost`'s `fit`).
pub(crate) fn fitted_width(px: f32, docked: bool, room: f32) -> f32 {
    if docked { dock_width(Some(px), room) } else { flyout_width(Some(px), room) }
}

/// The body's scrollbar, the app's: under the head, its thumb dragged and its track paged as the page's.
fn scrollbar(handle: &ScrollHandle) -> AnyElement {
    div()
        .absolute()
        .right_0()
        .bottom_0()
        .top(px(39.))
        .w(px(crate::ui::scrollbar::LANE))
        .child(crate::ui::scrollbar::vertical("mr-scrollbar", handle))
        .into_any_element()
}

impl GitVolt {
    pub(crate) fn mr_set_width(&mut self, w: Option<f32>, docked: bool, cx: &mut Context<Self>) {
        if docked {
            self.prefs["flyoutDock"]["width"] = serde_json::json!(w);
            self.save_layout();
        } else {
            self.update_profile(move |p| p["flyoutWidth"] = serde_json::json!(w), cx);
        }
        cx.notify();
    }

    /// Esc: an open form or popup first, else the view; docked, the view's a pane, and Esc closes it only from inside (it's here).
    /// `ring`: the control Tab's ring was on.
    pub(crate) fn mr_escape(
        &mut self,
        tab: u32,
        number: u64,
        ring: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(ui) = self.mr_ui(tab, number) {
            if ui.reaction_picker.take().is_some() || ui.picker.take().is_some() {
                cx.notify();
                return;
            }
            // Esc in a comment's edit (its field, or Tab's ring on its Cancel or Save) cancels it (`NoteEditor`'s).
            let editing = ui.note_edit.iter().find_map(|(id, f)| {
                let ringed = ring.is_some_and(|k| k.starts_with(&format!("mr-note:{id}:")));
                (ringed || f.read(cx).has_focus(window, cx)).then(|| id.clone())
            });
            if let Some(id) = editing {
                ui.note_edit.remove(&id);
                cx.notify();
                return;
            }
            if ui.mode == Mode::Edit {
                ui.set_mode(Mode::None);
                cx.notify();
                return;
            }
        }
        self.forge_close_mr(tab, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn the_view_says_one_failure_once_as_its_own() {
        let down = "Couldn't reach gitlab.example.com: timeout: resolve";
        let mut f = super::super::store::TabForge { kind: Some(ForgeKind::GitLab), ..Default::default() };
        f.updated_at = Some(0);
        f.error = Some(down.into());
        f.badges_error = Some(down.into());
        f.detail_errors.insert(231, down.into());
        assert_eq!(
            view_note(&f, 231, "!231", true, 1_000).as_deref(),
            Some(format!("Couldn't refresh !231: {down}").as_str())
        );
        assert_eq!(view_note(&f, 231, "!231", false, 1_000), None, "nothing shown yet: the body says it couldn't load");
        f.detail_errors.clear();
        assert!(view_note(&f, 231, "!231", true, 1_000).unwrap().starts_with("Couldn't refresh: "));
        f.error = None;
        assert_eq!(view_note(&f, 231, "!231", true, 1_000), None, "the badges' failure is the section's");
    }

    #[gpui::test]
    fn an_expired_signed_picture_asks_for_the_bodies_at_most_once_a_minute(cx: &mut gpui::TestAppContext) {
        let (window, mut vcx, _rt) = crate::app::tests::with_rows(cx, 1);
        window
            .update(&mut vcx, |v, _, cx| {
                v.mr_refresh_signed(1, 1_000, cx);
                assert_eq!(v.tabs[0].forge.signed_refreshed_at, None, "no view open");
                v.tabs[0].forge.open_mr = Some(7);
                v.mr_refresh_signed(1, 1_000, cx);
                v.mr_refresh_signed(1, 31_000, cx);
                assert_eq!(v.tabs[0].forge.signed_refreshed_at, Some(1_000));
                v.mr_refresh_signed(1, 62_000, cx);
                assert_eq!(v.tabs[0].forge.signed_refreshed_at, Some(62_000));
            })
            .unwrap();
    }

    #[gpui::test]
    fn esc_in_a_comments_edit_cancels_it_and_a_close_takes_the_ring_and_the_edits(cx: &mut gpui::TestAppContext) {
        let (window, mut vcx, _rt) = crate::app::tests::with_rows(cx, 1);
        window
            .update(&mut vcx, |v, window, cx| {
                let edit = FieldKey::NoteEdit("n1".into());
                let editing = |v: &GitVolt| !v.tabs[0].mr_views[&7].note_edit.is_empty();
                v.tabs[0].forge.kind = Some(ForgeKind::GitHub);
                v.tabs[0].forge.open_mr = Some(7);
                v.tabs[0].mr_views.insert(7, Default::default());
                let field = v.mr_field(1, 7, edit.clone(), cx).expect("its field");
                field.update(cx, |f, cx| f.focus(window, cx));
                v.mr_escape(1, 7, None, window, cx);
                assert!(!editing(v), "Esc in its field cancels the edit");
                assert_eq!(v.tabs[0].forge.open_mr, Some(7), "and leaves the view");
                v.mr_field(1, 7, edit.clone(), cx);
                window.focus(&v.focus, cx);
                v.mr_escape(1, 7, Some("mr-note:n1:save"), window, cx);
                assert!(!editing(v), "so does Tab's ring on its Save");
                v.mr_field(1, 7, edit.clone(), cx);
                v.flyout_kb = Some("mr-close".into());
                v.forge_close_mr(1, cx);
                assert_eq!(v.flyout_kb, None, "the ring goes with the view");
                assert!(!editing(v), "and so does the edit");
            })
            .unwrap();
    }

    #[gpui::test]
    fn closing_gives_the_keyboard_back_to_the_opener_only_from_inside(cx: &mut gpui::TestAppContext) {
        let (window, mut vcx, _rt) = crate::app::tests::with_rows(cx, 1);
        let open = |vcx: &mut VisualTestContext| {
            window
                .update(vcx, |v, window, cx| {
                    window.focus(&v.edge_focus[0], cx);
                    v.forge_open_mr(1, 7, cx);
                })
                .unwrap();
        };
        let close = |vcx: &mut VisualTestContext, inside: bool| {
            window
                .update(vcx, |v, window, cx| {
                    assert!(v.mr_focus.opener.as_ref().is_some_and(|o| *o == v.edge_focus[0]), "taken at the open");
                    window.focus(if inside { &v.mr_focus.frame } else { &v.focus }, cx);
                    cx.notify();
                })
                .unwrap();
            window.update(vcx, |v, _, cx| v.forge_close_mr(1, cx)).unwrap();
            window.update(vcx, |v, window, _| (v.edge_focus[0].is_focused(window), v.focus.is_focused(window))).unwrap()
        };
        open(&mut vcx);
        assert_eq!(close(&mut vcx, true), (true, false), "back to the opener");
        open(&mut vcx);
        assert_eq!(close(&mut vcx, false), (false, true), "focus outside stays");
    }

    /// A drag over rendered text then Ctrl+C (Cmd+C on a Mac) copies it, in the description and in a comment alike; the
    /// drag sets Linux's primary selection, and Ctrl+A (Cmd+A) selects all of the view that has the keyboard.
    #[gpui::test]
    fn ctrl_c_copies_what_a_drag_selected_in_the_description_or_a_comment(cx: &mut gpui::TestAppContext) {
        let (window, mut vcx, _rt) = crate::app::tests::with_rows(cx, 1);
        let detail: ForgeMrDetail = serde_json::from_value(serde_json::json!({
            "mr": {
                "number": 7, "title": "T", "state": "open", "sourceBranch": "x", "targetBranch": "main", "sourceProject": "g/p", "targetProject": "g/p",
                "author": {"id": 1, "username": "ada", "name": "Ada"},
                "webUrl": "", "updatedAt": 0, "createdAt": 0, "labels": [], "labelColors": {}, "headSha": "abc",
                "review": {"decision": "none", "approvals": 0, "approvalsRequired": null, "reviews": []}, "pipeline": null, "conflicts": null,
            },
            "description": "Alpha bravo charlie", "reviewers": [], "assignees": [],
            "mergeStatus": {"kind": "mergeable"}, "squash": null, "deleteSourceBranch": null,
        }))
        .unwrap();
        let thread: gitvolt_core::forge::types::ForgeDiscussion = serde_json::from_value(serde_json::json!({
            "id": "d1", "resolvable": false, "resolved": false,
            "notes": [{"id": "n1", "author": {"id": 2, "username": "bo", "name": "Bo"}, "body": "Delta echo foxtrot", "createdAt": 0, "system": false, "position": null}],
        }))
        .unwrap();
        window
            .update(&mut vcx, |v, _, cx| {
                let t = &mut v.tabs[0];
                t.forge.kind = Some(ForgeKind::GitHub);
                std::rc::Rc::make_mut(&mut t.forge.details).insert(7, detail);
                std::rc::Rc::make_mut(&mut t.forge.discussions).insert(7, vec![thread]);
                t.forge.open_mr = Some(7);
                t.mr_views.insert(7, Default::default());
                cx.notify();
            })
            .unwrap();
        let body = |vcx: &mut VisualTestContext, key: &str| {
            for _ in 0..50 {
                vcx.run_until_parked();
                let view =
                    window.update(vcx, |v, _, _| v.tabs[0].mr_views[&7].bodies.get(key).map(|b| b.1.clone())).unwrap();
                if let Some(view) = view.filter(|b| b.read_with(vcx, |b, _| b.state.borrow().spot(0).is_some())) {
                    return view;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
                window.update(vcx, |_, _, cx| cx.notify()).unwrap();
            }
            panic!("{key} not rendered");
        };
        let drag = |vcx: &mut VisualTestContext, view: &Entity<MdView>, from: usize, to: usize| {
            let at = |b: usize| view.read_with(vcx, |v, _| v.state.borrow().spot(b)).expect("on screen");
            let (a, b) = (at(from), at(to));
            vcx.simulate_mouse_down(a, MouseButton::Left, Modifiers::none());
            vcx.simulate_mouse_move(b, MouseButton::Left, Modifiers::none());
            vcx.simulate_mouse_up(b, MouseButton::Left, Modifiers::none());
            vcx.run_until_parked();
        };
        let copied = |vcx: &mut VisualTestContext, keys: &str| {
            vcx.write_to_clipboard(ClipboardItem::new_string("before".into()));
            vcx.simulate_keystrokes(keys);
            vcx.read_from_clipboard().and_then(|i| i.text())
        };
        let description = body(&mut vcx, "description");
        drag(&mut vcx, &description, 6, 11);
        assert_eq!(copied(&mut vcx, "secondary-c").as_deref(), Some("bravo"), "the description's");
        let primary = |vcx: &mut VisualTestContext| vcx.update(|_, cx| crate::ui::written_primary(cx));
        assert_eq!(primary(&mut vcx).as_deref(), Some("bravo"), "the primary selection too");
        let comment = body(&mut vcx, "n1");
        drag(&mut vcx, &comment, 0, 10);
        assert_eq!(copied(&mut vcx, "secondary-c").as_deref(), Some("Delta echo"), "a comment's");
        assert_eq!(
            primary(&mut vcx).as_deref(),
            Some("Delta echo"),
            "the description's, released outside, says nothing"
        );
        let selected = |vcx: &mut VisualTestContext, view: &Entity<MdView>| {
            view.read_with(vcx, |v, _| v.state.borrow().selected_text())
        };
        vcx.simulate_keystrokes("secondary-a");
        assert_eq!(selected(&mut vcx, &comment).as_deref(), Some("Delta echo foxtrot"), "Ctrl+A: the comment's all");
        assert_eq!(selected(&mut vcx, &description).as_deref(), Some("bravo"), "and only the comment's");
        assert_eq!(primary(&mut vcx).as_deref(), Some("Delta echo foxtrot"));
        assert_eq!(copied(&mut vcx, "secondary-c").as_deref(), Some("Delta echo foxtrot"));
        vcx.update(|_, cx| {
            cx.clear_key_bindings();
            crate::app::bind_keys_on(cx, true);
        });
        drag(&mut vcx, &description, 12, 19);
        assert_eq!(copied(&mut vcx, "ctrl-c").as_deref(), Some("before"), "Ctrl+C isn't Copy on a Mac");
        assert_eq!(copied(&mut vcx, "cmd-c").as_deref(), Some("charlie"), "Cmd+C is");
        vcx.simulate_keystrokes("cmd-a");
        assert_eq!(copied(&mut vcx, "cmd-c").as_deref(), Some("Alpha bravo charlie"), "Cmd+A selects all");
    }

    /// The edge's drag shrinks the view as it grows it, the pointer over the view (which blocks the mouse) or past it,
    /// within its bounds; the width's kept once, on release.
    #[gpui::test]
    fn the_edges_drag_shrinks_and_grows_the_view_within_its_bounds(cx: &mut gpui::TestAppContext) {
        let (window, mut vcx, _rt) = crate::app::tests::with_rows(cx, 1);
        window
            .update(&mut vcx, |v, _, cx| {
                v.profile = serde_json::json!({});
                let t = &mut v.tabs[0];
                t.forge.kind = Some(ForgeKind::GitHub);
                t.forge.open_mr = Some(7);
                t.mr_views.insert(7, Default::default());
                cx.notify();
            })
            .unwrap();
        vcx.run_until_parked();
        let key = format!("{}mr", crate::ui::toast::FLYOUT_HEAD);
        let right = |vcx: &mut VisualTestContext| {
            vcx.update(|_, cx| crate::ui::Ui::get(cx).anchor(&key)).expect("the view's head").right()
        };
        let edge = right(&mut vcx);
        let y = px(300.);
        let to = |vcx: &mut VisualTestContext, dx: f32| {
            vcx.simulate_mouse_move(point(edge + px(dx), y), MouseButton::Left, Modifiers::none());
            right(vcx) - edge
        };
        vcx.simulate_mouse_down(point(edge, y), MouseButton::Left, Modifiers::none());
        let FlyoutDrag { w: start, room, .. } = window.read_with(&vcx, |v, _| v.mr_drag.expect("dragging")).unwrap();
        assert_eq!(to(&mut vcx, -150.), px(-150.), "over the view: narrower");
        assert_eq!(to(&mut vcx, -1000.), px(FLYOUT_MIN - start), "no narrower than its least");
        assert_eq!(to(&mut vcx, 100.), px(100.), "past it: wider");
        let widest = flyout_width(Some(start + 1000.), room);
        assert!(widest <= FLYOUT_MAX);
        assert_eq!(to(&mut vcx, 1000.), px(widest - start), "no wider than its most");
        assert_eq!(
            window.read_with(&vcx, |v, _| v.profile.get("flyoutWidth").cloned()).unwrap(),
            None,
            "kept on release"
        );
        to(&mut vcx, -60.);
        vcx.simulate_mouse_up(point(edge - px(60.), y), MouseButton::Left, Modifiers::none());
        let (drag, kept) = window.read_with(&vcx, |v, _| (v.mr_drag, v.profile["flyoutWidth"].as_f64())).unwrap();
        assert_eq!((drag, kept), (None, Some(f64::from(start - 60.))));
        vcx.simulate_mouse_move(point(edge - px(200.), y), None, Modifiers::none());
        assert_eq!(right(&mut vcx) - edge, px(-60.), "released, the pointer moves nothing");
    }

    #[test]
    fn leaving_edit_puts_the_scroll_back() {
        let mut ui = MrUi::default();
        ui.scroll.set_offset(point(px(0.), px(-300.)));
        ui.set_mode(Mode::Edit);
        assert_eq!(ui.scroll.offset().y, px(0.), "the form, at the top");
        ui.set_mode(Mode::None);
        assert_eq!(ui.scroll.offset().y, px(-300.));
        assert!(ui.edit.is_none());
    }

    #[gpui::test]
    fn the_same_range_asked_again_keeps_what_it_says(cx: &mut gpui::TestAppContext) {
        let (window, mut vcx, _rt) = crate::app::tests::with_rows(cx, 1);
        let mr: ForgeMr = serde_json::from_value(serde_json::json!({
            "number": 7, "title": "T", "state": "open", "sourceBranch": "x", "targetBranch": "main", "sourceProject": "g/p", "targetProject": "g/p",
            "author": {"id": 1, "username": "ada", "name": "Ada", "avatarUrl": null, "email": null, "webUrl": ""},
            "webUrl": "", "updatedAt": 0, "createdAt": 0, "labels": [], "labelColors": {}, "headSha": "abc", "review": {"decision": "none", "approvals": 0, "approvalsRequired": null, "reviews": []}, "pipeline": null, "conflicts": null,
        }))
        .unwrap();
        window
            .update(&mut vcx, |v, _, cx| {
                v.tabs[0].forge.remote = Some("origin".into());
                std::rc::Rc::make_mut(&mut v.tabs[0].forge.by_ref).insert("refs/remotes/origin/x".into(), mr);
                v.tabs[0].mr_views.insert(7, MrUi { stats: RangeState::None, ..Default::default() });
                let stats = |v: &mut GitVolt| v.mr_ui(1, 7).unwrap().stats.clone();
                // Check again: the "not in this repository" text stays while it asks.
                v.mr_ui(1, 7).unwrap().rechecking = true;
                v.mr_recount(1, 7, cx);
                assert_eq!(stats(v), RangeState::None);
                // The graph changed under the same range: the same.
                let ui = v.mr_ui(1, 7).unwrap();
                ui.rechecking = false;
                ui.stats_for = ui.stats_for.take().map(|(t, b, _)| (t, b, "before".into()));
                v.mr_recount(1, 7, cx);
                assert_eq!(stats(v), RangeState::None);
                // Another range counts afresh.
                let ui = v.mr_ui(1, 7).unwrap();
                ui.stats_for = ui.stats_for.take().map(|(_, b, p)| ("older".into(), b, p));
                v.mr_recount(1, 7, cx);
                assert_eq!(stats(v), RangeState::Loading);
            })
            .unwrap();
    }

    #[test]
    fn its_width_keeps_the_graph_usable() {
        assert_eq!(flyout_width(None, 1359.), 560.);
        assert_eq!(flyout_width(Some(2000.), 1359.), 760.);
        assert_eq!(flyout_width(None, 700.), 460.);
        assert_eq!(flyout_width(None, 300.), 300.);
        assert!(can_dock(1000.));
        assert!(!can_dock(999.));
        assert_eq!(dock_width(None, 1359.), 480.);
        assert_eq!(dock_width(Some(760.), 1100.), 460.);
    }
}
