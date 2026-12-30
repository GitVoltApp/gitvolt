//! A group named in place: the box in its row, for a new one a row where it will be (`ui/src/open/useNaming.tsx`). As a
//! tab's Rename: Enter keeps the name, Esc drops it, and leaving the box keeps it, unless there's none.

use super::{GroupRow, add_group, edit_group, group_rows, groups_of, open_groups_of};
use crate::app::GitVolt;
use crate::open::view::stop;
use crate::theme;
use crate::ui::input::{InputEvent, TextInput};
use gpui::prelude::*;
use gpui::*;
use serde_json::Value;
use std::collections::HashSet;

/// The anchor of the row being named.
const ROW: &str = "open-group-naming";
/// The box's widest: a longer name scrolls in it.
const BOX_W: f32 = 320.;

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Named {
    /// One to make in `parent` (`None`: the top level).
    New {
        parent: Option<String>,
    },
    Group(String),
}

pub(in crate::open) struct Naming {
    what: Named,
    pub(super) input: Entity<TextInput>,
    /// A press on the tree waits for its release: the rows move once the box is gone, and its click must be on the row
    /// that was pressed.
    held: bool,
}

/// Where the box is drawn, in the tree's rows.
pub(super) enum Place {
    /// In a row of its own before row `at`, `depth` deep.
    New { at: usize, depth: usize },
    /// Row `at`'s name.
    Name { at: usize },
}

impl Naming {
    /// `None`: the group it's in, or that it names, isn't shown any more.
    pub(super) fn place(&self, rows: &[GroupRow]) -> Option<Place> {
        let row = |id: &str| rows.iter().position(|r| r.key() == id);
        match &self.what {
            Named::New { parent: None } => Some(Place::New { at: 0, depth: 1 }),
            Named::New { parent: Some(id) } => row(id).map(|i| Place::New { at: i + 1, depth: rows[i].depth() + 1 }),
            Named::Group(id) => row(id).map(|at| Place::Name { at }),
        }
    }
}

/// The groups open in the tree: the profile's, and the one a new group is being named in.
pub(super) fn opened_for(profile: &Value, naming: Option<&Naming>) -> HashSet<String> {
    let mut opened = open_groups_of(profile);
    if let Some(Named::New { parent: Some(id) }) = naming.map(|n| &n.what) {
        opened.insert(id.clone());
    }
    opened
}

/// The box, in a name's place: its text starts where the name's did.
pub(super) fn name_box(input: &Entity<TextInput>) -> impl IntoElement {
    div()
        .id("open-group-name")
        .role(Role::TextInput)
        .aria_label("Group name")
        .flex()
        .flex_1()
        .items_center()
        .min_w_0()
        .max_w(px(BOX_W))
        .h(px(22.))
        .ml(px(-5.))
        .px(px(4.))
        .border_1()
        .border_color(theme::blue())
        .rounded(px(3.))
        .bg(theme::app_bg())
        .text_color(theme::text_selected())
        .child(input.clone())
}

/// The row being named, on Open tab `tab`. A press on it beside the box leaves the box the keyboard, and one anywhere
/// else ends it, on what takes no focus too (the tab strip).
pub(super) fn naming_row(tab: u32, row: Stateful<Div>, cx: &mut Context<GitVolt>) -> AnyElement {
    let this = cx.weak_entity();
    let presses = canvas(
        |_, _, _| {},
        move |_, _, window, _| {
            let (down, up) = (this.clone(), this);
            window.on_mouse_event(move |e: &MouseDownEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture {
                    down.update(cx, |v, cx| v.naming_press(tab, e.position, window, cx)).ok();
                }
            });
            window.on_mouse_event(move |_: &MouseUpEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture {
                    up.update(cx, |v, cx| v.naming_release(tab, window, cx)).ok();
                }
            });
        },
    );
    let row = row
        .cursor_default()
        .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
        .child(presses.absolute().top_0().left_0().size_0());
    crate::ui::anchor(ROW, row).into_any_element()
}

impl GitVolt {
    /// Puts the box in the tree of Open tab `tab`, with the keyboard; one there already ends as if left.
    pub(super) fn start_naming(&mut self, tab: u32, what: Named, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_naming(tab, cx);
        let groups = groups_of(&self.profile);
        let name = match &what {
            Named::New { .. } => "",
            Named::Group(id) => groups.iter().find(|g| &g.id == id).map_or("", |g| &g.name),
        };
        let input = cx.new(|cx| {
            let mut i = TextInput::new(cx).placeholder("Group name").claim_escape().spell_check(true);
            i.set_text(name, cx);
            i.select_all_text(cx);
            i
        });
        cx.subscribe_in(&input, window, move |this, input, e: &InputEvent, window, cx| match e {
            InputEvent::Submit { .. } if input.read(cx).text().trim().is_empty() => {}
            InputEvent::Submit { .. } => {
                let row = this.leave_naming(tab, cx);
                this.focus_groups(tab, row, window, cx);
            }
            InputEvent::Escape => {
                if let Some(s) = this.open_tab_mut(tab) {
                    s.naming = None;
                }
                this.focus_groups(tab, None, window, cx);
            }
            InputEvent::Blurred if this.open_tab(tab).and_then(|s| s.naming.as_ref()).is_some_and(|n| !n.held) => {
                this.leave_naming(tab, cx);
            }
            _ => {}
        })
        .detach();
        window.focus(&input.read(cx).focus.clone(), cx);
        let Some(screen) = self.open_tab_mut(tab) else { return };
        screen.naming = Some(Naming { what, input, held: false });
        let (rows, _) = self.group_rows_shown(&groups, tab, cx);
        if let Some(s) = self.open_tab(tab)
            && let Some(Place::New { at, .. } | Place::Name { at }) = s.naming.as_ref().and_then(|n| n.place(&rows))
        {
            s.groups_scroll.scroll_to_item(at);
        }
        cx.notify();
    }

    /// The box goes, its name kept if there's one: the group made or renamed.
    fn leave_naming(&mut self, tab: u32, cx: &mut Context<Self>) -> Option<String> {
        let naming = self.open_tab_mut(tab)?.naming.take()?;
        cx.notify();
        let name = naming.input.read(cx).text().to_string();
        self.name_group(tab, naming.what, &name, cx)
    }

    /// Makes or renames `what`, which stays in the tree of Open tab `tab`: a filter it doesn't match is cleared.
    fn name_group(&mut self, tab: u32, what: Named, name: &str, cx: &mut Context<Self>) -> Option<String> {
        let name = name.trim();
        if name.is_empty() {
            return None;
        }
        let id = match what {
            Named::New { parent } => {
                let id = new_group_id();
                self.update_profile(|p| add_group(p, id.clone(), name, parent.as_deref(), None), cx);
                id
            }
            Named::Group(id) => {
                if groups_of(&self.profile).iter().any(|g| g.id == id && g.name != name) {
                    self.update_profile(|p| edit_group(p, &id, |g| g.name = name.to_string()), cx);
                }
                id
            }
        };
        let filter = self.open_tab(tab).map(|s| s.groups_filter.clone());
        if let Some(filter) = filter {
            let groups = groups_of(&self.profile);
            let rows = group_rows(&groups, &open_groups_of(&self.profile), filter.read(cx).text());
            if !rows.iter().any(|r| r.key() == id) {
                filter.update(cx, |i, cx| i.set_text("", cx));
            }
        }
        Some(id)
    }

    /// The keyboard to the tree, on `row` if given; with no group, to New group.
    fn focus_groups(&mut self, tab: u32, row: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let groups = groups_of(&self.profile);
        let key = if groups.is_empty() { "groups-new" } else { "groups" };
        let (rows, _) = self.group_rows_shown(&groups, tab, cx);
        let at = row.as_ref().and_then(|id| rows.iter().position(|r| r.key() == id));
        let Some(s) = self.open_tab_mut(tab) else { return };
        if let Some(at) = at {
            s.groups_row = row;
            s.groups_scroll.scroll_to_item(at);
        }
        stop(&mut s.focus, key.into(), cx).focus(window, cx);
        cx.notify();
    }

    fn naming_press(&mut self, tab: u32, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        // The text's own menu (Paste, a spelling) is over the row, or beside it.
        if crate::ui::menu::is_open(cx) || crate::ui::Ui::get(cx).anchor(ROW).is_some_and(|b| b.contains(&at)) {
            return;
        }
        let none = groups_of(&self.profile).is_empty();
        let Some(s) = self.open_tab_mut(tab) else { return };
        let on_tree = !none && s.groups_scroll.bounds().contains(&at);
        let Some(naming) = s.naming.as_mut() else { return };
        naming.held = on_tree;
        if !on_tree {
            self.leave_naming(tab, cx);
            // What's pressed takes it next, if it takes any.
            window.focus(&self.focus, cx);
        }
    }

    fn naming_release(&mut self, tab: u32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(naming) = self.open_tab(tab).and_then(|s| s.naming.as_ref()).filter(|n| n.held) else { return };
        // After the click, which may take the Open tab away.
        let (what, input) = (naming.what.clone(), naming.input.clone());
        cx.defer_in(window, move |this, _, cx| {
            if let Some(s) = this.open_tab_mut(tab)
                && s.naming.as_ref().is_some_and(|n| n.input == input)
            {
                s.naming = None;
            }
            let name = input.read(cx).text().to_string();
            this.name_group(tab, what, &name, cx);
            cx.notify();
        });
    }

    /// Each frame: a box on a page that isn't shown any more (`shown`: the Open tab showing its Groups) is dropped.
    pub(super) fn drop_hidden_naming(&mut self, shown: Option<u32>, window: &Window, cx: &mut Context<Self>) {
        for tab in self.tabs.iter_mut().filter(|t| Some(t.id) != shown) {
            let Some(naming) = tab.open_screen.as_mut().and_then(|s| s.naming.take()) else { continue };
            if naming.input.read(cx).is_focused(window) && self.focus_next_frame.is_none() {
                self.focus_next_frame = Some(self.focus.clone());
            }
        }
    }
}

pub(super) fn new_group_id() -> String {
    crate::tabs::new_tab_state_id().replace("tab-", "repos-")
}
