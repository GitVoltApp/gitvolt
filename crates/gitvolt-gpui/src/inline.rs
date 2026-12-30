//! A single name typed where it goes (`ui/src/names`): a branch's, a tag's or a file's, in place of a dialog. Create branch
//! here, the toolbar's Branch and Create tag here have it over the commit's chips, Rename on the branch it was asked on (its
//! sidebar row, or its commit's), and where there's no row to put it in it's in a small panel (`Place::Float`). One a
//! tab. Enter keeps the name, Esc drops it. Left with nothing typed it goes; a typed name stays to come back to, as leaving
//! it isn't Enter and each of these is a write.

use crate::app::{GitVolt, Tab};
use crate::model::Col;
use crate::refs::{branch_name_error, tag_name_error};
use crate::sidebar::SectionKind;
use crate::ui::arm::Origin;
use crate::ui::input::{InputEvent, TextInput};
use crate::ui::modal::{self, PanelAt};
use crate::write::WriteCtx;
use gitvolt_core::error::{GbError, GbErrorKind};
use gpui::prelude::*;
use gpui::*;
use std::cell::RefCell;
use std::rc::Rc;

mod view;

pub(crate) use view::{row_element, side_element};

/// The panel's dialog.
const PANEL: &str = "name-box";

/// The shown tab's box as this frame has it: the panel draws in the app's own frame, with the app's view in use.
pub(crate) type Shown = Rc<RefCell<Option<NameBox>>>;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Named {
    /// One to make at a commit; the ref a remote-tracking start sets as its upstream.
    Branch {
        sha: String,
        start_ref: Option<String>,
    },
    Tag {
        sha: String,
        annotated: bool,
    },
    /// The local branch `from`, checked to be still at `oid`.
    Rename {
        from: String,
        oid: String,
    },
    File,
}

/// Where the box is.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Place {
    /// Over the chips of the commit's row in the graph.
    Row(String),
    /// In place of the name on a branch's sidebar row, by its panel and key.
    Side(SectionKind, String),
    /// In a panel of its own (`ui/modal/panel.rs`), at what it was asked from.
    Float(PanelAt),
}

#[derive(Clone)]
pub(crate) struct NameBox {
    pub(crate) place: Place,
    what: Named,
    ctx: WriteCtx,
    pub(crate) name: Entity<TextInput>,
    /// An annotated tag's, once it has its name.
    message: Option<Entity<TextInput>>,
    /// The name it opened with: left as that, there's nothing to keep.
    initial: String,
    taken: Vec<String>,
    /// Its write is running.
    busy: bool,
    /// Why its write failed, until something's typed.
    failed: Option<String>,
    has_keys: bool,
    /// What had the keyboard before it.
    return_to: Option<FocusHandle>,
    /// Started from the WIP panel: the selection goes back to it once the box closes.
    pub(crate) back_to_wip: bool,
}

/// The names a branch (or a tag) already has, from the loaded sidebar.
fn taken_of(tab: &Tab, what: &Named) -> Vec<String> {
    match what {
        Named::Branch { .. } => tab.locals().into_iter().map(|b| b.name).collect(),
        Named::Rename { from, .. } => tab.locals().into_iter().map(|b| b.name).filter(|n| n != from).collect(),
        Named::Tag { .. } => tab.sidebar["tags"]
            .as_array()
            .map_or(Vec::new(), |t| t.iter().filter_map(|x| x["name"].as_str().map(str::to_string)).collect()),
        Named::File => Vec::new(),
    }
}

/// A failed write, said in the box (`nameFailure`): its message, after what went wrong where that doesn't say it.
fn failure(err: &GbError) -> Option<String> {
    let (title, message) = crate::write::describe_error(err)?;
    Some(match err.kind {
        GbErrorKind::InvalidInput
        | GbErrorKind::NotFound
        | GbErrorKind::RefMoved
        | GbErrorKind::Io
        | GbErrorKind::Other => message,
        _ => format!("{title}: {message}"),
    })
}

impl NameBox {
    fn text<'a>(&self, cx: &'a App) -> &'a str {
        self.name.read(cx).text()
    }

    /// Why what's typed can't be used; an empty box says nothing.
    pub(crate) fn error(&self, cx: &App) -> Option<String> {
        let v = self.text(cx);
        if v.is_empty() {
            return None;
        }
        let taken =
            |noun: &str| self.taken.iter().any(|t| t == v).then(|| format!("A {noun} named {v} already exists"));
        match &self.what {
            Named::Branch { .. } => branch_name_error(v).or_else(|| taken("branch")),
            Named::Rename { from, .. } if v == from => None,
            Named::Rename { .. } => branch_name_error(v).or_else(|| taken("branch")),
            Named::Tag { .. } => tag_name_error(v).or_else(|| taken("tag")),
            Named::File => crate::manage::file_path_error(v).map(str::to_string),
        }
    }

    /// Nothing typed, and nothing on its way: leaving it drops it.
    fn untouched(&self, cx: &App) -> bool {
        self.message.is_none() && !self.busy && self.failed.is_none() && {
            let v = self.text(cx);
            v.is_empty() || v == self.initial
        }
    }

    /// What it names, over the panel.
    fn title(&self) -> String {
        let short = |sha: &str| sha.chars().take(crate::model::SHORT_SHA).collect::<String>();
        match &self.what {
            Named::Branch { start_ref: Some(r), .. } => {
                format!(
                    "Create a branch from {}",
                    r.trim_start_matches("refs/heads/").trim_start_matches("refs/remotes/")
                )
            }
            Named::Branch { sha, .. } => format!("Create a branch at {}", &sha[..sha.len().min(7)]),
            Named::Tag { sha, .. } => format!("Create a tag at {}", short(sha)),
            Named::Rename { from, .. } => format!("Rename {from}"),
            Named::File => "Create a file".into(),
        }
    }

    fn label(&self) -> &'static str {
        match self.what {
            Named::Branch { .. } => "Branch name",
            Named::Tag { .. } => "Tag name",
            Named::Rename { .. } => "New name",
            Named::File => "New file path",
        }
    }
}

impl GitVolt {
    fn name_box_mut(&mut self, repo: u32) -> Option<&mut NameBox> {
        self.tabs.iter_mut().find(|t| t.id == repo)?.name_box.as_mut()
    }

    /// The panel asked for from a menu's row goes in the menu's place, from a control under it.
    fn asked_from(&self, cx: &App) -> Place {
        Place::Float(match self.name_from {
            _ if Origin::current(cx) == Origin::MenuRow => PanelAt::menu(cx),
            Some(key) => PanelAt::Control(key.into()),
            None => PanelAt::Top,
        })
    }

    /// `ask`, from the control anchored as `key`: a name with no row to be on goes under it.
    pub(crate) fn name_under(&mut self, key: &'static str, ask: impl FnOnce(&mut Self)) {
        self.name_from = Some(key);
        ask(self);
        self.name_from = None;
    }

    /// The commit's row, if the graph can show a box on it. An open file isn't closed for it.
    fn row_place(&self, sha: &str) -> Option<Place> {
        let t = self.tabs.get(self.active)?;
        let shown = t.diff.is_none()
            && t.history.is_none()
            && !t.rebase_open()
            && !t.hidden_columns.contains(&Col::Labels)
            && t.graph.as_ref().is_some_and(|g| g.by_sha.contains_key(sha));
        shown.then(|| Place::Row(sha.to_string()))
    }

    /// The branch's sidebar row, in `panel` first, if it's there without opening anything: scrolled to.
    fn side_place(&mut self, branch: &str, panel: Option<SectionKind>) -> Option<Place> {
        let narrow = self.sidebar_narrow;
        let tab = self.tabs.get_mut(self.active)?;
        if narrow || tab.rebase_open() || ((tab.diff.is_some() || tab.history.is_some()) && !tab.sidebar_open) {
            return None;
        }
        let full = format!("refs/heads/{branch}");
        [panel, Some(SectionKind::Local), Some(SectionKind::Gitflow)].into_iter().flatten().find_map(|kind| {
            let key = tab.side.show_branch(kind, &full)?;
            Some(Place::Side(kind, key))
        })
    }

    fn open_name_box(
        &mut self,
        place: Place,
        what: Named,
        (initial, placeholder): (&str, &'static str),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focused = window.focused(cx);
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        // The one it replaces had the keyboard: it goes back to where that one's would.
        let was = tab.name_box.take();
        let return_to = match &was {
            Some(was) if was.has_keys => was.return_to.clone(),
            _ => focused,
        };
        tab.create_file = None;
        let (repo, ctx, taken) = (tab.id, tab.write_target(), taken_of(tab, &what));
        let name = cx.new(|cx| {
            let mut i = TextInput::new(cx).placeholder(placeholder).claim_escape();
            i.set_text(initial, cx);
            i.select_all_text(cx);
            i
        });
        cx.subscribe(&name, move |this, name, e: &InputEvent, cx| {
            if this.name_box_mut(repo).is_some_and(|b| b.name == name) {
                this.name_event(repo, e, false, cx);
            }
        })
        .detach();
        self.focus_next_frame = Some(name.read(cx).focus.clone());
        self.tabs[self.active].name_box = Some(NameBox {
            place,
            what,
            ctx,
            name,
            message: None,
            initial: initial.to_string(),
            taken,
            busy: false,
            failed: None,
            has_keys: true,
            return_to,
            back_to_wip: false,
        });
        if let Some(was) = &was {
            self.hide_name_panel(was, cx);
        }
        self.show_name_panel(repo, cx);
        cx.notify();
    }

    /// Create branch here and the toolbar's Branch: on the commit's row, which is selected.
    pub(crate) fn create_branch_at(
        &mut self,
        sha: String,
        start_ref: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let place = self.commit_place(&sha, cx);
        self.open_name_box(place, Named::Branch { sha, start_ref }, ("", "enter branch name"), window, cx);
    }

    /// Create tag here.
    pub(crate) fn create_tag_at(&mut self, sha: String, annotated: bool, window: &mut Window, cx: &mut Context<Self>) {
        let place = self.commit_place(&sha, cx);
        let placeholder = if annotated { "enter annotated tag name" } else { "enter tag name" };
        self.open_name_box(place, Named::Tag { sha, annotated }, ("", placeholder), window, cx);
    }

    fn commit_place(&mut self, sha: &str, cx: &mut Context<Self>) -> Place {
        let Some(place) = self.row_place(sha) else { return self.asked_from(cx) };
        if let Some(tab) = self.tabs.get(self.active)
            && let Some(i) = tab.graph.as_ref().and_then(|g| g.by_sha.get(sha).copied())
            && tab.selected != Some(i)
        {
            self.select(i, cx);
        }
        place
    }

    /// Rename: on the branch it was asked on, `panel` the sidebar panel of the row whose menu it was, else its commit's row.
    pub(crate) fn rename_branch(
        &mut self,
        name: String,
        oid: String,
        panel: Option<SectionKind>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let row = self.row_place(&oid);
        let place = match row {
            Some(row) if panel.is_none() => Some(row),
            row => self.side_place(&name, panel).or(row),
        };
        let place = place.unwrap_or_else(|| self.asked_from(cx));
        if let Place::Row(sha) = &place
            && let Some(tab) = self.tabs.get(self.active)
            && let Some(i) = tab.graph.as_ref().and_then(|g| g.by_sha.get(sha).copied())
        {
            tab.list.scroll_to_item(i, ScrollStrategy::Nearest);
        }
        let initial = name.clone();
        self.open_name_box(place, Named::Rename { from: name, oid }, (&initial, "enter branch name"), window, cx);
    }

    /// Create file… with no file list to put its box in.
    pub(crate) fn create_file_box(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_name_box(self.asked_from(cx), Named::File, ("", "path/to/new-file"), window, cx);
    }

    /// Puts the tab's box in its panel, if that's its place.
    fn show_name_panel(&mut self, repo: u32, cx: &mut Context<Self>) {
        let Some(b) = self.name_box_mut(repo).cloned() else { return };
        let Place::Float(at) = b.place.clone() else { return };
        let (of, focus, title) = (b.name.entity_id(), b.name.read(cx).focus.clone(), SharedString::from(b.title()));
        *self.name_box_shown.borrow_mut() = Some(b);
        let (shown, typed) = (self.name_box_shown.clone(), self.name_box_shown.clone());
        let this = cx.weak_entity();
        let panel =
            modal::Modal::new(PANEL, move |window, cx| view::panel_element(shown.borrow().as_ref(), window, cx))
                .panel(at, move || title.clone(), move |cx| typed.borrow().as_ref().is_some_and(|b| !b.untouched(cx)))
                .width(380.)
                .focus(focus)
                .on_close(move |_, cx| {
                    this.update(cx, |v, cx| v.name_kept(repo, of, cx)).ok();
                });
        self.with_window(cx, |window, cx| modal::open(panel, window, cx));
    }

    fn hide_name_panel(&self, b: &NameBox, cx: &mut Context<Self>) {
        if matches!(b.place, Place::Float(_)) {
            self.with_window(cx, |window, cx| modal::close(PANEL, window, cx));
        }
    }

    pub(crate) fn close_name_box(&mut self, repo: u32, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == repo) else { return };
        let Some(b) = tab.name_box.take() else { return };
        self.hide_name_panel(&b, cx);
        // Not from what's been pressed or opened since.
        if b.has_keys && self.tabs.get(self.active).is_some_and(|t| t.id == repo) {
            self.focus_next_frame = Some(b.return_to.filter(|_| !b.back_to_wip).unwrap_or_else(|| self.focus.clone()));
        }
        if b.back_to_wip {
            self.reveal_wip(repo, cx);
        }
        cx.notify();
    }

    fn name_event(&mut self, repo: u32, e: &InputEvent, in_message: bool, cx: &mut Context<Self>) {
        let Some(b) = self.name_box_mut(repo) else { return };
        match e {
            InputEvent::Changed => b.failed = None,
            InputEvent::Escape => self.close_name_box(repo, cx),
            InputEvent::Focused => b.has_keys = true,
            InputEvent::Blurred => {
                b.has_keys = false;
                if !in_message && self.name_box_mut(repo).is_some_and(|b| b.untouched(cx)) {
                    self.close_name_box(repo, cx);
                }
            }
            InputEvent::Submit { shift: true, .. } if in_message => {}
            InputEvent::Submit { ctrl, .. } => self.submit_name(repo, *ctrl, in_message, cx),
            _ => {}
        }
        cx.notify();
    }

    /// Enter: the write, the box staying until it's done; an annotated tag's message first.
    fn submit_name(&mut self, repo: u32, ctrl: bool, in_message: bool, cx: &mut Context<Self>) {
        let Some(b) = self.name_box_mut(repo).filter(|b| !b.busy) else { return };
        let name = b.text(cx).to_string();
        if name.is_empty() || b.error(cx).is_some() {
            return;
        }
        if name == b.initial {
            return self.close_name_box(repo, cx);
        }
        let message = b.message.as_ref().map(|m| m.read(cx).text().to_string());
        if matches!(b.what, Named::Tag { annotated: true, .. })
            && !(in_message && message.as_ref().is_some_and(|m| !m.trim().is_empty()))
        {
            return self.ask_message(repo, cx);
        }
        b.busy = true;
        b.failed = None;
        let (ctx, what, of) = (b.ctx.clone(), b.what.clone(), Some(b.name.entity_id()));
        self.set_name_disabled(repo, true, cx);
        match what {
            Named::Branch { sha, start_ref } => self.send_create(ctx, sha, start_ref, name, !ctrl, of, cx),
            Named::Tag { sha, .. } => self.create_tag(ctx, sha, name, message, of, cx),
            Named::Rename { from, oid } => self.send_rename(ctx, from, name, oid, of, cx),
            Named::File => self.create_file(ctx, name, of, cx),
        }
    }

    /// The box's second step: the tag's message under its name.
    fn ask_message(&mut self, repo: u32, cx: &mut Context<Self>) {
        let Some(b) = self.name_box_mut(repo) else { return };
        let had = b.message.clone();
        let message = had.clone().unwrap_or_else(|| {
            cx.new(|cx| {
                TextInput::multiline(cx).placeholder("tag message").claim_escape().enter_submits().spell_check(true)
            })
        });
        self.focus_next_frame = Some(message.read(cx).focus.clone());
        if had.is_some() {
            return;
        }
        cx.subscribe(&message, move |this, message, e: &InputEvent, cx| {
            if this.name_box_mut(repo).is_some_and(|b| b.message.as_ref() == Some(&message)) {
                this.name_event(repo, e, true, cx);
            }
        })
        .detach();
        if let Some(b) = self.name_box_mut(repo) {
            b.message = Some(message);
        }
        cx.notify();
    }

    fn set_name_disabled(&mut self, repo: u32, on: bool, cx: &mut Context<Self>) {
        let Some(b) = self.name_box_mut(repo) else { return };
        for input in [Some(b.name.clone()), b.message.clone()].into_iter().flatten() {
            input.update(cx, |i, cx| i.set_disabled(on, cx));
        }
        cx.notify();
    }

    /// Box `of`'s write succeeded, or its panel closed: it goes. One opened since stays.
    pub(crate) fn name_kept(&mut self, repo: u32, of: EntityId, cx: &mut Context<Self>) {
        if self.name_box_mut(repo).is_some_and(|b| b.name.entity_id() == of) {
            self.close_name_box(repo, cx);
        }
    }

    /// Box `of`'s write ended without its name kept (`err`; `None`: a question it asked was declined). Whether the box
    /// says so: not when it's gone, nor for a held index lock, whose way out is the toast's.
    pub(crate) fn name_refused(
        &mut self,
        repo: u32,
        of: EntityId,
        err: Option<&GbError>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(b) = self.name_box_mut(repo).filter(|b| b.name.entity_id() == of) else { return false };
        b.busy = false;
        b.failed = err.and_then(failure);
        self.set_name_disabled(repo, false, cx);
        err.is_none_or(|e| e.kind != GbErrorKind::IndexLocked)
    }

    /// A new read of the repository: the names taken, and where the commit or the branch is now. What's typed stays; a
    /// branch being renamed that's gone takes the box with it, and says so.
    pub(crate) fn recheck_name_box(&mut self, repo: u32, cx: &mut Context<Self>) {
        // A tab in the background reads again once it's shown.
        let Some(tab) = self.tabs.get_mut(self.active).filter(|t| t.id == repo) else { return };
        let Some(mut b) = tab.name_box.take() else { return };
        b.taken = taken_of(tab, &b.what);
        let mut gone = None;
        // While its write runs, the old name going is its own doing.
        if let Named::Rename { from, oid } = &mut b.what
            && !b.busy
        {
            match tab.local_branch(from) {
                Some(l) => *oid = l.target,
                None => gone = Some(from.clone()),
            }
        }
        let sha = match &b.what {
            Named::Branch { sha, .. } | Named::Tag { sha, .. } | Named::Rename { oid: sha, .. } => sha.clone(),
            Named::File => String::new(),
        };
        let mut off_the_graph = false;
        if let Place::Row(at) = &mut b.place {
            if tab.graph.as_ref().is_some_and(|g| g.by_sha.contains_key(&sha)) {
                *at = sha;
            } else {
                off_the_graph = true;
                b.place = Place::Float(PanelAt::Top);
            }
        }
        tab.name_box = Some(b);
        if off_the_graph && gone.is_none() {
            self.show_name_panel(repo, cx);
        }
        if let Some(from) = gone {
            self.close_name_box(repo, cx);
            self.show_toast(format!("{from} no longer exists: nothing was renamed"), cx);
        }
    }
}

#[cfg(test)]
mod tests;
