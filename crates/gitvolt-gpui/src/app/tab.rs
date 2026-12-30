//! A repository tab's state (`ui/src/tabs/*`): what's open, selected and loaded in it.

use super::{GitVolt, KeyArea};
use crate::details::{Commit, Files};
use crate::diff::view::DiffState;
use crate::history::FileHistory;
use crate::model::{Col, ColumnPrefs, GraphView};
use crate::open_in::OpenIn;
use crate::sidebar::SideState;
use crate::ui::input::{InputEvent, TextInput};
use gpui::prelude::*;
use gpui::*;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// How `open_with` opens a path.
pub(crate) struct OpenAs {
    pub(crate) path: String,
    /// The Open tab the repository takes the place of.
    pub(crate) in_tab: Option<u32>,
    /// A tab of its own, even with one on that worktree already.
    pub(crate) new_tab: bool,
    pub(crate) alias: Option<String>,
    pub(crate) at: Option<usize>,
    pub(crate) activate: bool,
    /// The repository it's opened from (a tab's worktree, a submodule): the path is on that one's machine.
    pub(crate) from: Option<u32>,
}

type AfterReload = Box<dyn FnOnce(&mut GitVolt, &mut Context<GitVolt>)>;
/// A write moving a worktree's HEAD: its id, the worktree, the branch it lands on (`None`: the one it's on) and the
/// commit, when known.
pub(crate) type HeadMove = (u64, String, Option<Option<String>>, Option<String>);

/// A write the user started is running (`watchHeadMove`). Once it's `done`, the first of the next two graphs whose HEAD
/// differs from `from` brings the new tip into view: a rebase moves HEAD many times on the way, only its end counts. A
/// passive reload (a fetch, the watcher, another process) never does.
pub(crate) struct HeadWatch {
    pub(crate) from: Option<String>,
    pub(crate) done: bool,
    left: u8,
}

impl HeadWatch {
    pub(crate) fn new(from: Option<String>) -> Self {
        Self { from, done: false, left: 2 }
    }

    /// A graph arrived with HEAD at `tip`: whether it's the move to reveal. Ends the watch once that's settled.
    pub(crate) fn saw(watch: &mut Option<HeadWatch>, tip: Option<&str>) -> bool {
        let Some(w) = watch.as_mut().filter(|w| w.done) else { return false };
        let moved = tip.is_some_and(|t| w.from.as_deref() != Some(t));
        w.left -= 1;
        if moved || w.left == 0 {
            *watch = None;
        }
        moved
    }
}

/// A tab's name without its alias, the web's `tabLabel`: a linked worktree's folder, else the repository's name.
/// `None` when neither is known (a repository not open yet).
pub(crate) fn worktree_label(repo_name: &str, worktree: &str, repo_path: &str) -> Option<String> {
    if !worktree.is_empty() && worktree != repo_path {
        return Some(crate::os_path::basename(worktree).to_string());
    }
    (!repo_name.is_empty()).then(|| repo_name.to_string())
}

pub(crate) struct Tab {
    pub(crate) id: u32,
    pub(crate) name: SharedString,
    /// Rename's display name, kept in the profile; `name` shows it.
    pub(crate) alias: Option<String>,
    pub(crate) repo_name: SharedString,
    /// The profile's id for this tab.
    pub(crate) state_id: String,
    /// The worktree this tab shows, as the core's answer to opening it names it.
    pub(crate) worktree: String,
    /// The repository's main path (on its machine, for a remote one).
    pub(crate) repo_path: String,
    /// On a remote agent's machine: its name (`backend::Connection::label`). What needs the repository's files on this
    /// machine (an editor, the file manager) says it can't, and a start doesn't connect it by itself (`reconnect`).
    pub(crate) remote: Option<SharedString>,
    /// And the connection it's reached through (`backend::Connection::key`): two machines may show the same name.
    pub(crate) conn: Option<SharedString>,
    /// What's unfolded this session under its preset, until it switches.
    pub(crate) expanded: Vec<String>,
    /// The reveal panel open, and the hover that may open one.
    pub(crate) reveal: Option<crate::presets::Reveal>,
    pub(crate) reveal_hover: u64,
    pub(crate) reveal_over: bool,
    /// A hidden commit selected in a reveal panel: the details panel shows it, no row does.
    pub(crate) revealed: Option<String>,
    /// The hidden commits of the reveal panels clicked in, by id: what the picks' hidden spots are.
    pub(crate) hidden_picks: HashMap<SharedString, crate::selection::HiddenPick>,
    pub(crate) graph: Option<Rc<GraphView>>,
    /// The payload `graph` was made from and its version: the next read asks for what changed since.
    pub(crate) held_graph: Option<crate::reads::Held>,
    pub(crate) side: SideState,
    /// Each MR/PR view's own state, by number: it outlives closing the view.
    pub(crate) mr_views: HashMap<u64, crate::forge::mrview::MrUi>,
    /// What waits for the next reload to land.
    /// The Create MR/PR flyout, while it's open.
    pub(crate) create: Option<crate::forge::create::CreateUi>,
    pub(crate) after_reload: Vec<AfterReload>,
    /// The tab's forge state, in memory.
    pub(crate) forge: crate::forge::store::TabForge,
    pub(crate) selected: Option<usize>,
    pub(crate) commit: Option<Commit>,
    /// The Create branch dialog's taken names, while it's open: each sidebar read renews them.
    pub(crate) dialog_taken: Option<std::rc::Rc<std::cell::RefCell<Vec<String>>>>,
    /// The selected commit's neighbours, read ahead.
    pub(crate) near: crate::details::Near,
    /// The parent a selected merge is diffed against, as last picked (web: `parent`); 0 for any new selection.
    pub(crate) parent: usize,
    pub(crate) message_edit: Option<crate::details::MessageEdit>,
    pub(crate) files: Option<Files>,
    /// A panel read that failed, with what it was for (`Tab::panel_key`): the commit's details, or the file lists.
    pub(crate) details_error: Option<(String, SharedString)>,
    pub(crate) files_error: Option<(String, SharedString)>,
    /// The selected commit's read has taken over 150 ms: the panel's thin busy line shows until it lands (`panel-busy`).
    pub(crate) panel_slow: bool,
    /// The WIP's open file, kept while the commit that took the WIP row's place (this one) lists its files
    /// (`carryToCommit`).
    pub(crate) carry: Option<String>,
    pub(crate) diff: Option<DiffState>,
    /// The merge tool, while `diff` is a conflicted file.
    pub(crate) merge: Option<crate::merge::MergeTool>,
    /// Where the reader was in each conflicted file's tool, by worktree and path (`put_merge`).
    pub(crate) merge_views: HashMap<(String, String), crate::merge::MergeView>,
    /// The interactive rebase's session: its view stands in the graph's place.
    pub(crate) rebase: Option<crate::irebase::RebaseSession>,
    /// File History in the diff's and the graph's place; `diff` then is the file it shows.
    pub(crate) history: Option<FileHistory>,
    /// Back and Forward's places in this tab.
    pub(crate) nav: crate::nav::NavHistory,
    pub(crate) keys: KeyArea,
    /// The file list's View all files holds from commit to commit.
    pub(crate) all_files: bool,
    /// A file or folder to show in the file list once the list it's in has all its files (a pasted path).
    pub(crate) pending_reveal: Option<crate::details::Reveal>,
    /// A pasted file turned View all files on (`true`: the WIP row's): off again once the file closes.
    pub(crate) all_files_restore: Option<bool>,
    pub(crate) open_in: OpenIn,
    /// The sidebar stays open beside a file (it folds to its strip by default).
    pub(crate) sidebar_open: bool,
    /// "View all files"' filter.
    pub(crate) file_filter: Entity<TextInput>,
    /// An image's zoom, while a number's being typed.
    pub(crate) zoom_input: Entity<TextInput>,
    pub(crate) list: UniformListScrollHandle,
    /// A compare in the details panel: from and to, as its bar names them.
    /// Create file…'s inline input, on top of the list it was asked from.
    pub(crate) create_file: Option<crate::manage::CreateFile>,
    /// A file just made: it opens in File View once the WIP lists hold it.
    pub(crate) open_after_wip: Option<String>,
    /// The file open when Go to working directory changes ran, and its view: once the WIP's lists are in, it opens on
    /// the WIP's side if the WIP changes it (`jumpToWip`).
    pub(crate) wip_follow: Option<(crate::details::FileChange, crate::diff::view::ViewKind)>,
    /// A stash just applied: the paths it holds (`None` unknown), and until when the WIP's lists are waited on to
    /// show one of them (`GitVolt::open_restored`).
    pub(crate) open_restored: Option<(Option<std::sync::Arc<HashSet<String>>>, std::time::Instant)>,
    /// The inline editor open on a row of the graph.
    pub(crate) row_editor: Option<crate::inline::RowEditor>,
    /// An Open tab's screen: it has no repository, and `id` isn't one.
    pub(crate) open_screen: Option<Box<crate::open::OpenScreen>>,
    /// A restored tab whose repository could not be opened: its path, which stays in the profile.
    pub(crate) unopened: Option<String>,
    /// And one of "Open all" (`GitVolt::open_all`) while its repository is being opened.
    pub(crate) opening: bool,
    /// An Open tab for a repository on another machine, until it's connected: how it's reached (`RemoteConnection`). A
    /// reopened group's connects by itself, any other once the user presses Connect (`open::remote::waiting`).
    pub(crate) reconnect: Option<serde_json::Value>,
    pub(crate) compare: Option<crate::selection::Compare>,
    /// A compare's or multi-selection's rows; `selected` is then the keyboard's row among them.
    pub(crate) picks: crate::selection::Picks,
    pub(crate) find: crate::find::FindState,
    /// The WIP panel's own state.
    pub(crate) wip: crate::wip::WipUi,
    /// The WIP rows' draft boxes, by worktree.
    pub(crate) row_drafts: HashMap<String, Entity<TextInput>>,
    /// The journal's paused operation, as of the last look: what the operation's status names.
    pub(crate) paused: Option<gitvolt_core::journal::PausedInfo>,
    /// Each stop selects the WIP row once; a paused entry that ended outside GitVolt settles once.
    pub(super) stops_shown: HashSet<String>,
    pub(super) settled: HashSet<u64>,
    /// `repoInfo`, as the core says it: the remotes' URLs, the worktrees' submodule support.
    pub(crate) info: serde_json::Value,
    /// The sidebar's read, as the core says it: what the writes go by.
    pub(crate) sidebar: Rc<serde_json::Value>,
    /// Writes queued or running that move a worktree's HEAD: `(id, worktree, branch, commit)`, folded into what's shown
    /// for that worktree.
    pub(crate) head_moves: Vec<HeadMove>,
    /// Actions queued or running: the same one on the same target isn't started twice.
    pub(crate) in_flight: HashSet<String>,
    /// What a ref is being put through: its chip and row show a spinner meanwhile.
    pub(crate) pending: HashMap<String, &'static str>,
    /// The WIP row, once the graph that has it arrives.
    pub(crate) reveal_wip: bool,
    /// An LFS download since its open file's sides were read: they're read again once the tab shows.
    pub(crate) reread_contents: bool,
    /// Its LFS status and the openers were asked for: once it's shown and its graph is in, so they never hold up a
    /// startup's graph reads, and a background tab asks as it's shown (the web reads them for the shown tab).
    pub(crate) asked_side_reads: bool,
    pub(crate) head_watch: Option<HeadWatch>,
    pub(crate) last_fetch: Option<std::time::Instant>,
    /// When its first graph read landed (or failed): a tab that never fetched waits `FIRST_FETCH_SETTLE` after it.
    pub(crate) first_graph_at: Option<std::time::Instant>,
    /// "Fetch skipped: authentication required", until a fetch succeeds.
    pub(crate) fetch_skipped: Option<String>,
    /// The remotes whose last fetch failed: the reason and when (unix seconds), until their next fetch works.
    pub(crate) remote_fetch_errors: HashMap<String, (String, i64)>,
    pub(crate) column_prefs: ColumnPrefs,
    pub(crate) hidden_columns: HashSet<Col>,
    /// The rows of the branch whose chip the pointer rests on; the others dim.
    pub(crate) branch_keep: Option<Rc<HashSet<usize>>>,
    pub(crate) branch_hover: u64,
    /// The commit whose dimmed branch chip the pointer's hover shows.
    pub(crate) hover_chip: Option<SharedString>,
    /// What floats over the hovered chip: its copy, or its row's stack of labels.
    pub(crate) chip_hover: crate::table::ChipHover,
    /// The keyboard's on Load older commits: ↓ from the last row took it there (`GraphView.tsx`'s `olderBtn`).
    pub(crate) older_focus: bool,
    /// How deep the graph reads once a jump or Load older asked for more than the commit limit setting; `None` reads
    /// the setting (the web's `rt.limit`).
    pub(crate) limit: Option<u32>,
    /// The older commits a raised `limit` loaded, while they're watched for going again.
    pub(crate) older: Option<super::older::Older>,
    /// What to select once the graph that's loading holds it.
    pub(crate) select_after_load: Option<String>,
    pub(crate) error: Option<SharedString>,
    /// A reload is on its way; a change meanwhile asks for one more after it.
    pub(crate) loading: bool,
    pub(super) again: bool,
    /// Its reads wait until it's shown (`show_stale`): restored in the background, or its repository changed while it
    /// was. `journal`: its journal wasn't read yet either.
    pub(crate) stale: Option<Stale>,
    /// The WIP panel's read on its way, for that worktree; `true`: a change meanwhile asks for one more after it.
    pub(crate) wip_read: Option<(String, bool)>,
    /// Its buttons' Tab stops (the commit box's, the MR/PR section's filter), by their element's key.
    stops: std::cell::RefCell<HashMap<&'static str, FocusHandle>>,
}

/// What a background tab reads once shown, beside its graph, sidebar and WIP panel.
#[derive(Clone, Copy, Default)]
pub(crate) struct Stale {
    pub(crate) journal: bool,
}

/// Moves a repository's settings in the profile (`Profile::repos`) from the key `from` to `to`, unless `to` has some.
pub(crate) fn move_repo_settings(profile: &mut serde_json::Value, from: &str, to: &str) -> bool {
    let Some(repos) = profile["repos"].as_object_mut() else { return false };
    if repos.contains_key(to) {
        return false;
    }
    match repos.remove(from) {
        Some(v) => {
            repos.insert(to.to_string(), v);
            true
        }
        None => false,
    }
}

impl Tab {
    /// What the profile's settings for its repository go by (`Profile::repos`): its path, or for a remote one its
    /// connection's key and its path there (`backend::profile_key`), never a path of this machine's.
    pub(crate) fn settings_key(&self) -> String {
        match &self.conn {
            Some(conn) => crate::backend::profile_key(conn, &self.repo_path),
            None => self.repo_path.clone(),
        }
    }

    /// The strip's label, the web's `tabLabel`: the alias, else the worktree's folder or the repository's name.
    pub(crate) fn relabel(&mut self) {
        if let Some(a) = &self.alias {
            self.name = a.clone().into();
        } else if let Some(path) = self.waiting_path() {
            self.name = crate::os_path::basename(path).to_string().into();
        } else if let Some(n) = worktree_label(&self.repo_name, &self.worktree, &self.repo_path) {
            self.name = n.into();
        }
    }

    /// The Tab stop of the control `key`.
    pub(crate) fn stop(&self, key: &'static str, cx: &mut App) -> FocusHandle {
        self.stops.borrow_mut().entry(key).or_insert_with(|| cx.focus_handle().tab_stop(true)).clone()
    }

    pub(crate) fn new(id: u32, name: SharedString, cx: &mut Context<GitVolt>) -> Self {
        let file_filter =
            cx.new(|cx| TextInput::new(cx).placeholder("Filter files").claim_escape_with_text().spell_check(true));
        cx.subscribe(&file_filter, move |this, _, e: &InputEvent, cx| match e {
            InputEvent::Changed => this.file_filter_changed(id, cx),
            InputEvent::Escape => this.clear_file_filter(id, cx),
            InputEvent::Focused => {
                if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == id) {
                    tab.keys = KeyArea::Files;
                }
            }
            _ => {}
        })
        .detach();
        let zoom_input = cx.new(|cx| TextInput::new(cx).claim_escape().spell_check(true));
        cx.subscribe(&zoom_input, |this, _, e: &InputEvent, cx| match e {
            InputEvent::Submit { .. } | InputEvent::Blurred => this.end_zoom_edit(true, cx),
            InputEvent::Escape => this.end_zoom_edit(false, cx),
            _ => {}
        })
        .detach();
        Self {
            id,
            name,
            alias: None,
            repo_name: SharedString::default(),
            state_id: crate::tabs::new_tab_state_id(),
            worktree: String::new(),
            repo_path: String::new(),
            remote: None,
            conn: None,
            expanded: Vec::new(),
            reveal: None,
            reveal_hover: 0,
            reveal_over: false,
            revealed: None,
            hidden_picks: HashMap::new(),
            graph: None,
            held_graph: None,
            side: SideState::new(id, cx),
            mr_views: HashMap::new(),
            nav: Default::default(),
            create: None,
            after_reload: Vec::new(),
            forge: Default::default(),
            selected: None,
            commit: None,
            parent: 0,
            files: None,
            details_error: None,
            files_error: None,
            panel_slow: false,
            near: Default::default(),
            dialog_taken: None,
            carry: None,
            diff: None,
            merge: None,
            merge_views: HashMap::new(),
            rebase: None,
            history: None,
            keys: KeyArea::Graph,
            all_files: false,
            pending_reveal: None,
            all_files_restore: None,
            open_in: OpenIn::default(),
            sidebar_open: false,
            file_filter,
            zoom_input,
            list: UniformListScrollHandle::new(),
            create_file: None,
            open_after_wip: None,
            wip_follow: None,
            open_restored: None,
            row_editor: None,
            open_screen: None,
            unopened: None,
            opening: false,
            reconnect: None,
            message_edit: None,
            compare: None,
            picks: Default::default(),
            find: crate::find::FindState::new(id, cx),
            wip: crate::wip::WipUi::new(id, cx),
            row_drafts: HashMap::new(),
            paused: None,
            stops_shown: HashSet::new(),
            settled: HashSet::new(),
            info: serde_json::Value::Null,
            sidebar: Rc::default(),
            head_moves: Vec::new(),
            in_flight: HashSet::new(),
            pending: HashMap::new(),
            reveal_wip: false,
            reread_contents: false,
            asked_side_reads: false,
            stale: None,
            wip_read: None,
            head_watch: None,
            last_fetch: None,
            first_graph_at: None,
            fetch_skipped: None,
            remote_fetch_errors: HashMap::new(),
            column_prefs: ColumnPrefs::default(),
            hidden_columns: HashSet::new(),
            branch_keep: None,
            branch_hover: 0,
            hover_chip: None,
            chip_hover: Default::default(),
            older_focus: false,
            limit: None,
            older: None,
            select_after_load: None,
            error: None,
            loading: false,
            again: false,
            stops: Default::default(),
        }
    }

    /// What the panel shows, as its read errors name it: the compare, the hidden commit, the WIP row's worktree or the
    /// selected commit.
    pub(crate) fn panel_key(&self) -> Option<String> {
        if let Some(c) = &self.compare {
            let to = match &c.to {
                crate::selection::CompareTo::Commit(t) | crate::selection::CompareTo::Worktree(t) => t,
            };
            return Some(format!("{}..{to}", c.from));
        }
        if let Some(id) = &self.revealed {
            return Some(id.clone());
        }
        if !self.picks.rows.is_empty() {
            return None;
        }
        let row = self.graph.as_ref()?.rows.get(self.selected?)?;
        Some(match &row.worktree {
            Some(w) if row.kind == gitvolt_graph::NodeKind::Wip => format!("wip:{w}"),
            _ => row.id.to_string(),
        })
    }

    /// The panel's read error `which`, if it's for what the panel shows.
    pub(crate) fn shown_error<'a>(&self, which: &'a Option<(String, SharedString)>) -> Option<&'a SharedString> {
        let (key, text) = which.as_ref()?;
        (self.panel_key().as_deref() == Some(key.as_str())).then_some(text)
    }

    /// The parent commit `id`'s files are diffed against: the selected merge's picked one (web: `parents[spec.parent]`),
    /// any other commit's first. `None`: a root commit, or one this tab can't tell.
    pub(crate) fn old_commit_of(&self, id: &str) -> Option<String> {
        let shown = self.commit.as_ref().filter(|c| c.full_id.as_ref() == id);
        let at = if shown.is_some() { self.files.as_ref().map_or(self.parent, |f| f.parent) } else { 0 };
        let row = self.graph.as_ref().and_then(|g| g.by_sha.get(id).and_then(|i| g.rows.get(*i)));
        row.and_then(|r| r.parents.get(at).map(|p| p.to_string()))
            .or_else(|| shown.and_then(|c| c.parents.get(at)).map(|p| p.to_string()))
    }
}
