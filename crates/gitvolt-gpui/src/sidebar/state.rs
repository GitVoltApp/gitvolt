//! A tab's sidebar state, its collapsed and sorted panels kept in the profile, and the MR/PR section.

use super::model::{FlatRow, ItemKind, Panel, Section, SectionKind, SideItem, build_panels, default_recent};
use crate::app::{GitVolt, Tab};
use crate::ui::input::{InputEvent, TextInput};
use gpui::prelude::*;
use gpui::*;
use serde_json::Value;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// A tab's sidebar: the filter, the sort and collapse states, the panels they make.
pub(crate) struct SideState {
    pub(crate) filter: Entity<TextInput>,
    pub(crate) sections: Vec<Section>,
    pub(super) recent: HashSet<SectionKind>,
    pub(crate) collapsed: HashSet<String>,
    pub(super) panels: Rc<Vec<Panel>>,
    pub(crate) scroll: HashMap<SectionKind, UniformListScrollHandle>,
    /// The keyboard's row, per panel.
    pub(super) cursor: HashMap<SectionKind, usize>,
    /// The panel with the keyboard, after `Alt+1` or a click.
    pub(crate) keys: Option<SectionKind>,
    /// Counts the relists: what's derived from the sections and panels is read again after one.
    pub(crate) generation: u64,
    /// Each panel's folders the preset hides, for a relist and the picks it was read with (`hidden_folders`).
    pub(crate) hidden_memo: RefCell<HashMap<SectionKind, HiddenRead>>,
    /// The branch panels' multi-selection, by row key (a branch's or a folder's), in the order picked (`picks.rs`).
    pub(crate) picks: HashMap<SectionKind, Vec<String>>,
    /// Where a Shift+click's or Shift+arrow's range starts: the row last clicked or toggled, per panel.
    pub(super) anchor: HashMap<SectionKind, String>,
}

/// `SideState::hidden_memo`'s: the relist and picks it was read for, and the folder keys.
pub(crate) type HiddenRead = (u64, crate::presets::Picks, Rc<HashSet<String>>);

impl SideState {
    pub(crate) fn new(repo: u32, cx: &mut Context<GitVolt>) -> Self {
        let filter = cx.new(|cx| {
            TextInput::new(cx)
                .placeholder(format!("Filter ({})", crate::commands::display_chord("Mod+Alt+F")))
                .claim_escape()
                .claim_arrows()
                .spell_check(true)
        });
        cx.subscribe(&filter, move |this, input, e: &InputEvent, cx| match e {
            InputEvent::Changed => this.relist_sidebar(repo, cx),
            InputEvent::Escape => {
                input.update(cx, |i, cx| i.set_text("", cx));
                this.relist_sidebar(repo, cx);
                this.focus_sidebar_body(repo, cx);
            }
            InputEvent::Arrow { down: true, .. } => this.focus_sidebar_body(repo, cx),
            _ => {}
        })
        .detach();
        Self {
            filter,
            sections: Vec::new(),
            recent: default_recent(),
            collapsed: HashSet::new(),
            panels: Rc::new(Vec::new()),
            scroll: HashMap::new(),
            cursor: HashMap::new(),
            keys: None,
            generation: 0,
            hidden_memo: RefCell::default(),
            picks: HashMap::new(),
            anchor: HashMap::new(),
        }
    }

    pub(crate) fn relist(&mut self, cx: &App) {
        let filter = self.filter.read(cx).text().to_string();
        self.panels = Rc::new(build_panels(&self.sections, &filter, &self.recent, &self.collapsed));
        self.generation += 1;
        // A list keeps its scroll in its handle, so each panel's lasts as long as the tab.
        for s in &self.sections {
            self.scroll.entry(s.kind).or_default();
        }
    }

    pub(super) fn toggle(&mut self, key: String, cx: &App) {
        if !self.collapsed.remove(&key) {
            self.collapsed.insert(key);
        }
        self.relist(cx);
    }

    /// Takes the repository's collapsed panels and folders and its sorts from the profile; whether that changed anything.
    pub(crate) fn adopt_prefs(&mut self, rs: &Value) -> bool {
        let (collapsed, recent) = side_prefs(rs);
        let changed = collapsed != self.collapsed || recent != self.recent;
        self.collapsed = collapsed;
        self.recent = recent;
        changed
    }

    /// The key of the branch's row (`full`: its ref) in `kind`'s panel, scrolled to; `None` where a folded panel or folder, or
    /// the filter, leaves it out.
    pub(crate) fn show_branch(&mut self, kind: SectionKind, full: &str) -> Option<String> {
        let panels = self.panels.clone();
        let panel = panels.iter().find(|p| p.kind == kind && !p.collapsed)?;
        let at = panel.rows.iter().position(|r| {
            matches!(r, FlatRow::Item { item, .. } if matches!(&item.kind, ItemKind::Local { full: f, .. } if f == full))
        })?;
        self.scroll_of(kind).scroll_to_item(at, ScrollStrategy::Nearest);
        Some(panel.rows[at].key().to_string())
    }

    pub(super) fn scroll_of(&mut self, kind: SectionKind) -> UniformListScrollHandle {
        self.scroll.entry(kind).or_default().clone()
    }
}

/// What the profile keeps of a repository's sidebar (`RepoSettings.collapsed`, `sidebarSort`): the collapsed panels' and
/// folders' keys, and the panels sorted newest first (`defaultSort` where none's been picked).
pub(super) fn side_prefs(rs: &Value) -> (HashSet<String>, HashSet<SectionKind>) {
    let collapsed = rs["collapsed"]
        .as_array()
        .map_or(HashSet::new(), |a| a.iter().filter_map(|k| k.as_str().map(str::to_string)).collect());
    let mut recent = default_recent();
    for kind in [SectionKind::Gitflow, SectionKind::Local, SectionKind::Remote, SectionKind::Tags] {
        match rs["sidebarSort"][kind.key()].as_str() {
            Some("recent") => {
                recent.insert(kind);
            }
            Some("tree") => {
                recent.remove(&kind);
            }
            _ => {}
        }
    }
    (collapsed, recent)
}

/// The profile's repository settings with the sidebar's state written in: the keys it had stay in their order.
pub(super) fn write_side_prefs(rs: &mut Value, collapsed: &HashSet<String>, sorts: &[(SectionKind, bool)]) {
    let had: Vec<String> = rs["collapsed"]
        .as_array()
        .map_or(Vec::new(), |a| a.iter().filter_map(|k| k.as_str().map(str::to_string)).collect());
    let mut keys: Vec<String> = had.iter().filter(|k| collapsed.contains(*k)).cloned().collect();
    let mut added: Vec<&String> = collapsed.iter().filter(|k| !had.contains(k)).collect();
    added.sort();
    keys.extend(added.into_iter().cloned());
    rs["collapsed"] = serde_json::json!(keys);
    for (kind, recent) in sorts {
        if !rs["sidebarSort"].is_object() {
            rs["sidebarSort"] = serde_json::json!({});
        }
        rs["sidebarSort"][kind.key()] = serde_json::json!(if *recent { "recent" } else { "tree" });
    }
}

impl GitVolt {
    /// The profile's sidebar state, into every tab on that repository.
    pub(crate) fn sync_side_prefs(&mut self, cx: &App) {
        for tab in self.tabs.iter_mut().filter(|t| !t.repo_path.is_empty()) {
            if tab.side.adopt_prefs(&self.profile["repos"][tab.settings_key().as_str()]) {
                tab.side.relist(cx);
            }
        }
    }

    /// The active tab's collapsed keys and `sorted` panels' sorts, into the profile, as the web UI keeps them per repository.
    pub(super) fn save_side_prefs(&mut self, sorted: &[SectionKind], cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active).filter(|t| !t.repo_path.is_empty()) else { return };
        let collapsed = tab.side.collapsed.clone();
        let sorts: Vec<(SectionKind, bool)> = sorted.iter().map(|k| (*k, tab.side.recent.contains(k))).collect();
        let path = tab.settings_key();
        self.update_repo(&path, move |rs| write_side_prefs(rs, &collapsed, &sorts), cx);
    }
}

/// A panel's edge that the keyboard can resize: the sidebar's right one, the details panel's left one, File History's
/// list's right one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Edge {
    Sidebar,
    Details,
    History,
}

/// What a drag on the sidebar is moving.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum SideDrag {
    /// The WIP lists' divider.
    WipSplit {
        y: f32,
        ratio: f32,
    },
    None,
    /// The width: where it started, and the width then.
    Width {
        x: f32,
        w: f32,
    },
    /// A divider: where it started and the two panels' heights then.
    Divider {
        y: f32,
        upper: usize,
        lower: usize,
        up_h: f32,
        low_h: f32,
    },
    /// The details panel's width, which grows as the edge goes left.
    Details {
        x: f32,
        w: f32,
    },
}

/// Last pushes for the hover card, by `push_key` (the tab's repository and the remote ref).
pub(crate) type PushCache = Rc<RefCell<HashMap<String, LastPush>>>;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum LastPush {
    Loading,
    /// The core's `LastPushPayload`; null: never seen on the remote.
    Known(Value),
    /// The ask failed while the card was shown that time (`tooltip::generation`): it says so until another showing asks again.
    Failed(u64),
}

pub(crate) fn push_key(repo: u32, remote_ref: &str) -> String {
    format!("{repo}\0{remote_ref}")
}

impl Tab {
    /// The section with the tab's MRs/PRs for the filter, below the worktrees and stashes (`withMrSection`); none without a forge
    /// target. A poll rebuilds only this.
    pub(crate) fn sync_mr_section(&mut self, cx: &App) {
        let section = self.forge.kind.map(|kind| Section {
            kind: SectionKind::Mrs,
            trunks: HashMap::new(),
            items: self
                .forge
                .list
                .iter()
                .flat_map(|l| l.mrs.iter())
                .map(|mr| SideItem {
                    state: None,
                    key: format!("mr:{}", mr.number),
                    name: format!("{} {}", crate::forge::text::mr_ref(kind, mr.number), mr.title),
                    target: mr.head_sha.clone(),
                    time: mr.updated_at,
                    kind: ItemKind::Mr { mr: Box::new(mr.clone()), forge: kind },
                })
                .collect(),
        });
        let sections = &mut self.side.sections;
        let at = sections.iter().position(|s| s.kind == SectionKind::Mrs);
        if at.is_some() == section.is_some() && at.map(|i| &sections[i]) == section.as_ref() {
            return;
        }
        if let Some(i) = at {
            sections.remove(i);
        }
        if let Some(section) = section {
            let i = sections
                .iter()
                .rposition(|s| {
                    matches!(
                        s.kind,
                        SectionKind::Local | SectionKind::Remote | SectionKind::Worktrees | SectionKind::Stashes
                    )
                })
                .map_or(0, |i| i + 1);
            sections.insert(i, section);
        }
        self.side.relist(cx);
    }
}
