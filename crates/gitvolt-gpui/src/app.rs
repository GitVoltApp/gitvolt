//! The window: title bar, tabs, toolbar, sidebar, graph, details, status bar. Laid out with the web
//! UI's measured sizes (`ui/src/{chrome,tabs,toolbar,sidebar,graph,statusbar}/*.css`).

use crate::details::details_panel;
use crate::diff::view::{body_size, diff_panel};
use crate::history::{HISTORY_H, history_panel};
use crate::open_in::open_in_menu;
use crate::sidebar::{DEFAULT_SIDEBAR_W, NARROW_W, PushCache, SectionKind, SideDrag, narrow_strip, sidebar};
use crate::table::{ColumnDrag, MessageCache, graph_table};
use crate::theme;
use gitvolt_core::api::{Api, Request};
use gitvolt_core::events::AppEvent;
use gpui::prelude::*;
use gpui::*;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

mod bars;
mod lifecycle;
mod nav;
mod older;
mod recheck;
mod tab;

#[cfg(test)]
use bars::resizable_edges;
pub(crate) use bars::{hamburger, icon, repo_menu};
use bars::{resize_cover, resize_handles, status_bar, tab_bar, text_drag_listener, toolbar};
pub(crate) use lifecycle::same_file;
pub(crate) use tab::{HeadWatch, OpenAs, Tab, move_repo_settings, worktree_label};

actions!(
    gitvolt,
    [SelectNext, SelectPrevious, ExtendNext, ExtendPrevious, ClearSelection, Copy, SelectAll, PageDown, PageUp]
);

pub(crate) const TITLE_H: f32 = 30.;
pub(crate) const TAB_H: f32 = 34.;

/// The update state, Install's running, its outcome, the install kind, About's failed check.
/// What the update dialogs read while the app renders them (they're built inside its render, where reading the app's
/// entity panics): the state, running, outcome, install kind, check error, error, and Arch's chosen install method.
pub(crate) type UpdateMirror =
    (serde_json::Value, bool, serde_json::Value, String, Option<String>, Option<String>, Option<String>);
const TOOLBAR_H: f32 = 44.;
const STATUS_H: f32 = 22.;
const RESIZE: f32 = 6.;
pub(crate) const MONO_FONT: &str = "Noto Sans Mono";
const GRAPH_LIMIT: u32 = 2000;

/// The "Commits loaded in the graph" setting: how many a graph reads, and each Load older's step.
pub(crate) fn commit_limit(settings: &serde_json::Value) -> u32 {
    settings["commitLimit"].as_u64().map_or(GRAPH_LIMIT, |n| n.clamp(1, 50_000) as u32)
}

/// A tab's id: the core's repository id, with which of that repository's tabs it is above it. The first tab on a
/// repository is plainly its id. What goes to the core goes through `core_repo`; an event from it goes to every tab on it.
const CORE_BITS: u32 = 20;

#[inline]
pub(crate) fn core_repo(tab_id: u32) -> u32 {
    tab_id & ((1 << CORE_BITS) - 1)
}

/// A read run off the UI thread, its failure as the text to show.
pub(crate) fn answer<T>(
    read: Result<Result<T, gitvolt_core::error::GbError>, tokio::task::JoinError>,
) -> Result<T, SharedString> {
    match read {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => Err(e.message.into()),
        Err(e) => Err(e.to_string().into()),
    }
}

pub(crate) fn bind_keys(cx: &mut App) {
    bind_keys_on(cx, cfg!(target_os = "macos"));
}

/// Copy and Select all with the platform's primary modifier: Cmd on macOS, where Ctrl+A is a text's line start.
pub(crate) fn bind_keys_on(cx: &mut App, mac: bool) {
    cx.bind_keys([
        KeyBinding::new("down", SelectNext, Some("GitVolt")),
        KeyBinding::new("up", SelectPrevious, Some("GitVolt")),
        KeyBinding::new("shift-down", ExtendNext, Some("GitVolt")),
        KeyBinding::new("shift-up", ExtendPrevious, Some("GitVolt")),
        KeyBinding::new("escape", ClearSelection, Some("GitVolt")),
        KeyBinding::new(if mac { "cmd-c" } else { "ctrl-c" }, Copy, Some("GitVolt")),
        KeyBinding::new(if mac { "cmd-a" } else { "ctrl-a" }, SelectAll, Some("GitVolt")),
        KeyBinding::new("pagedown", PageDown, Some("GitVolt")),
        KeyBinding::new("pageup", PageUp, Some("GitVolt")),
    ]);
}

/// Tab and Shift+Tab that nothing under the focus took (a field's, a dialog's and the editor's are bindings; a flyout's
/// ring, a popover's, a page's links are theirs): the window's next or previous tab stop, as a browser moves on from
/// whatever has the focus. A key listener rather than a binding, which would come before those.
fn tab_key(k: &Keystroke, window: &mut Window, cx: &mut App) -> bool {
    let m = &k.modifiers;
    if k.key != "tab" || m.control || m.alt || m.platform || m.function {
        return false;
    }
    if m.shift {
        window.focus_prev(cx);
    } else {
        window.focus_next(cx);
    }
    true
}

/// What the arrow keys move: the area last clicked in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyArea {
    Graph,
    Files,
    History,
    Diff,
}

type FrameHook = Box<dyn FnMut(&mut Tab, &mut Window)>;

pub(crate) struct GitVolt {
    /// The core here and the remote agents: each request goes to its repository's (`backend.rs`).
    pub(crate) api: Arc<crate::backend::Backends>,
    pub(crate) rt: tokio::runtime::Handle,
    pub(crate) tabs: Vec<Tab>,
    pub(crate) active: usize,
    pub(crate) focus: FocusHandle,
    pub(crate) font: SharedString,
    /// What `system-ui` is here: an unset UI font.
    pub(crate) base_font: SharedString,
    pub(crate) settings_ui: crate::settings::SettingsUi,
    /// Remote repositories' "Download and enable", while it runs and how it ended (Open's Remote box, Settings).
    pub(crate) remote_optin: crate::open::remote::optin::OptIn,
    /// What the web UI keeps in localStorage: density, the file list's preferences, the zoom.
    pub(crate) prefs: serde_json::Value,
    pub(crate) settings_openers: Option<Rc<Vec<crate::open_in::Opener>>>,
    /// `UpdateState`, as the core says it.
    pub(crate) update_state: serde_json::Value,
    /// Install and restart is under way: a second press does nothing.
    pub(crate) update_running: bool,
    /// What the install answered (`InstallOutcome`), while the dialog shows it.
    pub(crate) update_outcome: serde_json::Value,
    /// Install and restart, or Cancel, failed: why, in the dialog, until the next try.
    pub(crate) update_error: Option<String>,
    /// How this GitVolt was installed (`AppInfo`'s `installKind`): what Install and restart does.
    pub(crate) install_kind: String,
    /// What the update dialog shows, copied before each frame: the dialog draws while this view does, and can't read it then.
    pub(crate) update_mirror: Rc<std::cell::RefCell<UpdateMirror>>,
    /// About's last Check for updates failed: why, until the next check.
    pub(crate) update_check_error: Option<String>,
    /// Git can't be run, or is too old: nothing works, and this says why (`GitTooOldScreen`).
    pub(crate) git_problem: Option<(bool, SharedString)>,
    /// Retry's check is running: the screen stays, its button off (`GitTooOldScreen`'s `busy`).
    pub(crate) git_retrying: bool,
    /// The profile couldn't be read at the start: the window says why, and nothing else (`App`'s boot error).
    pub(crate) boot_error: Option<SharedString>,
    /// `ProfileMeta[]`: the switcher's list.
    pub(crate) profiles: serde_json::Value,
    /// The profile's tabs are coming up: nothing saves over them meanwhile.
    pub(crate) restoring_tabs: bool,
    /// The repository info reads on their way, by core repository, one for all its tabs; `true`: one more after.
    pub(crate) info_reads: HashMap<u32, bool>,
    /// Each core repository's changes seen (`repoChanged`, `refsUpdated`), counted: what a cached sidebar is good for.
    pub(crate) repo_changes: HashMap<u32, u64>,
    /// Each core repository's last sidebar as the core sent it, and its `repo_changes` count then: a tab shown again
    /// with nothing changed since takes it rather than asking again (the sidebar is the repository's, not the tab's).
    pub(crate) sidebars: HashMap<u32, (u64, Rc<serde_json::Value>)>,
    /// The core repository and worktree the watcher was last told are shown (`show_worktree`).
    pub(crate) shown_worktree: Option<(u32, String)>,
    /// The background tabs' repository infos were asked for, after the first graph.
    pub(crate) asked_infos: bool,
    /// A start's shown tab hasn't its first graph yet: the other tabs' watches wait for it (`restore_tabs`).
    pub(crate) restore_graph: Option<futures::channel::oneshot::Sender<()>>,
    /// What the start was asked to open, once the profile's read.
    pub(crate) start_path: Option<String>,
    pub(crate) state_loaded: bool,
    /// How each machine connected to was reached (`RemoteConnection`, its path aside), by connection key: what the profile
    /// and a saved group keep its tabs with.
    pub(crate) reached: std::collections::HashMap<String, serde_json::Value>,
    /// The tab waiting to be connected that's shown, and its Connect (`waiting_focus`).
    pub(crate) waiting_shown: Option<(u32, FocusHandle)>,
    pub(crate) fetch_schedule: Option<(u32, Task<()>)>,
    pub(crate) relative_clock: Option<Task<()>>,
    pub(crate) editor_font_dirty: bool,
    /// A minimized window: the background fetch waits.
    pub(crate) window_hidden: bool,
    /// The desktop draws the title bar: the setting, as it was when the window was made.
    /// What the window was built with: Settings › Appearance › Title bar takes effect on a restart.
    pub(crate) chrome: crate::chrome::WindowChrome,
    /// What may become a window move.
    pub(crate) window_press: Option<crate::chrome::WindowPress>,
    /// The press now going down closed the bell's menu: its click doesn't open it again.
    pub(crate) bell_press_closed: bool,
    pub(crate) fetch_missed: bool,
    /// The tab whose background fetch the busy queue skipped (a user's change cancels one): it runs again once that
    /// repo's queue is idle, not an interval later.
    pub(crate) fetch_owed: Option<u32>,
    /// The shown tab's fetch waiting for it to settle (a switch, a first graph): dropped, so cancelled, when another tab shows.
    pub(crate) fetch_settle: Option<(u32, Task<()>)>,
    pub(crate) window_width: f32,
    pub(crate) window_height: f32,
    pub(crate) git_version: SharedString,
    pub(crate) dragging_scrollbar: bool,
    /// Where on the thumb the press took it.
    pub(crate) scrollbar_grab: f32,
    /// The closed tabs' paths, newest last, for Reopen closed tab.
    pub(crate) closed_tabs: Vec<crate::tabs::ClosedTab>,
    pub(crate) sidebar_w: f32,
    /// The icon strip, by hand (Ctrl+B); a file on top folds it too, by itself.
    pub(crate) sidebar_narrow: bool,
    /// The panels' dragged heights.
    pub(crate) side_weights: HashMap<SectionKind, f32>,
    pub(crate) side_drag: SideDrag,
    pub(crate) last_pushes: PushCache,
    /// The profile and the settings, as the core says them; `Null` until they're read.
    pub(crate) lfs: crate::lfs::Lfs,
    /// Each repository's file colours, compiled, until the profile changes.
    pub(crate) colours_cache: std::cell::RefCell<HashMap<String, Rc<crate::filecolours::Matcher>>>,
    pub(crate) profile: serde_json::Value,
    pub(crate) settings: serde_json::Value,
    /// What opened before the profile was read.
    pub(crate) pending_recent: Vec<(String, String)>,
    pub(crate) open_tabs_made: u32,
    /// A script's answer to the next directory picker.
    pub(crate) script_folder: Option<String>,
    pub(crate) repo_order: crate::open::RepoOrder,
    pub(crate) repo_grouped: bool,
    /// The view the next Open page opens on: the last chosen.
    pub(crate) open_view: crate::open::OpenView,
    pub(crate) group_changes: crate::open::GroupChanges,
    /// The branch picker's order: the newest tip first, else by name.
    pub(crate) branch_order_recent: bool,
    pub(crate) details_w: f32,
    /// What the last frame had right of the sidebar: the details panel's widest leaves the centre its room of it.
    pub(crate) details_room: f32,
    /// The last frame's room for the centre and a docked MR/PR view: whether one docks.
    pub(crate) center_room: f32,
    /// The commit's share of the details panel, and its divider being dragged.
    pub(crate) details_split: f32,
    pub(crate) split_drag: Option<crate::details::SplitDrag>,
    pub(crate) column_drag: Option<ColumnDrag>,
    /// `columnOrder`, as the settings said last.
    pub(crate) column_order: crate::model::ColumnOrder,
    pub(crate) head_drag: Option<crate::table::HeadDrag>,
    pub(crate) messages: MessageCache,
    /// A tab being dragged along the strip.
    /// What the primary selection last took from a view, so a click elsewhere doesn't take it back from another program.
    pub(crate) last_primary: Option<String>,
    /// What an editor's Copy with nothing selected took, a whole line: its paste goes above the caret's line.
    pub(crate) line_copy: Option<String>,
    /// A text selection's drag past its pane's edge: where the pointer is, while the text comes to it.
    pub(crate) text_drag_at: Option<Point<Pixels>>,
    pub(crate) strip_ui: crate::tabs::strip::StripState,
    /// The strip's order when the press went down, for Esc during a drag.
    /// What the layout file says of repositories' columns, until their tabs open.
    pub(crate) saved_columns: serde_json::Value,
    /// Where the keyboard goes next frame: a subscription has no window to move it with.
    pub(crate) focus_next_frame: Option<FocusHandle>,
    /// Choose branch preset's list, once the sidebar that was folded draws its button.
    pub(crate) preset_menu_due: bool,
    /// The window's focus rechecks.
    recheck: recheck::FocusRecheck,
    /// The sidebar's, the details panel's and the MR/PR flyout's edges, which take ←/→ and Enter (`crate::sidebar::Edge`;
    /// the flyout's, `mrview::flyout_resizer`); then the commit/files and the Unstaged/Staged splits, Tab stops that take
    /// ↑/↓ (`crate::details::split_key`); then File History's list edge, a Tab stop that takes ←/→.
    pub(crate) edge_focus: [FocusHandle; 6],
    /// The commit's signature badge, a Tab stop that shows its tooltip.
    pub(crate) badge_focus: FocusHandle,
    pub(crate) mr_focus: crate::forge::mrview::MrFocus,
    /// Folders opened (true) or closed by hand, by repository, for the session (web: `folderMemory`).
    pub(crate) folder_memory: HashMap<String, HashMap<String, bool>>,
    /// A pasted folder put the file lists in Tree until Path or Tree is picked again, the pref untouched (web:
    /// `treeForSession`).
    pub(crate) tree_for_session: bool,
    pub(crate) activity_shown: Rc<std::cell::RefCell<crate::feedback::ActivityShown>>,
    /// By worktree: the drafts stopped merges set aside.
    pub(crate) merge_asides: std::collections::HashMap<String, crate::wip::MergeAside>,
    /// Worktrees whose merge Abort is running: Abort's handler restores their drafts.
    pub(crate) merge_aborting: HashSet<String>,
    /// The opener used last, "Open in…"'s default for this session.
    pub(crate) last_opener: Option<String>,
    /// Images no longer shown: the frame after they go, the window drops them from its atlas.
    pub(crate) retired_images: Rc<std::cell::RefCell<Vec<Arc<RenderImage>>>>,
    /// After an update: the bell's "Updated to GitVolt …" and Help › What's new.
    pub(crate) whats_new: crate::whats_new::WhatsNew,
    /// Measuring (`GITVOLT_BENCH`, bench.rs): called once per frame.
    pub(crate) frame_hook: Option<FrameHook>,
    /// The shown tab's forge poller.
    pub(crate) forge_poller: Option<crate::forge::poll::Poller>,
    pub(crate) after_stack_push: Option<crate::stacks::AfterPush>,
    /// The control Tab is on in a flyout.
    pub(crate) flyout_kb: Option<String>,
    /// The MR/PR view's edge being dragged.
    pub(crate) mr_drag: Option<crate::forge::mrview::FlyoutDrag>,
    /// A Markdown field on its own, for a script: the forge views will hold theirs.
    pub(crate) field_demo: Option<Entity<crate::md::field::MarkdownField>>,
    /// The window, for what an answer from the core has to ask or open.
    pub(crate) window: Option<AnyWindowHandle>,
    /// What the core's events say is going on.
    pub(crate) ops: crate::ops::Ops,
    /// The WIP draft of each worktree, and how far they're saved.
    pub(crate) drafts: HashMap<String, crate::wip::Draft>,
    pub(crate) drafts_dirty: u64,
    pub(crate) drafts_saved: u64,
    /// The WIP lists' split, and which sections are collapsed.
    pub(crate) wip_ratio: f32,
    pub(crate) wip_closed: [bool; 3],
    /// The Fetch/Pull button's default.
    pub(crate) sync_mode: crate::sync::SyncMode,
    /// The activity log's own state.
    pub(crate) activity: crate::feedback::ActivityUi,
    /// The perf overlay, while it's on.
    pub(crate) perf: Option<crate::feedback::perf::Perf>,
    /// The credential prompt on screen.
    pub(crate) auth_shown: Option<u64>,
    /// Repos whose last fetch failed, with how many in a row: a background failure reaches the bell only when it starts,
    /// and the schedule backs off.
    pub(crate) failing_fetch: HashMap<u32, u32>,
    pub(crate) next_move: u64,
    pub(crate) branch_drag: Option<crate::refs::BranchDrag>,
    /// A split button's main part held down: which, and whether its menu opened.
    hold: Option<(&'static str, bool)>,
    /// For a test: what was sent, and what's not been answered yet.
    pub(crate) sent: Rc<std::cell::RefCell<Vec<serde_json::Value>>>,
    pub(crate) unanswered: Vec<(Rc<crate::write::Write>, crate::write::Asked, Vec<gitvolt_core::askpass::SshOffer>)>,
    /// A newer conflict read replaces what an older one was going to show.
    pub(crate) merge_generation: u64,
    /// The newest colouring: an older one stops at its next piece.
    pub(crate) merge_colour_stop: Arc<std::sync::atomic::AtomicU64>,
    /// What the unsaved question's Save goes on to, once that file's resolved.
    pub(crate) merge_after_save: Option<(String, crate::write::After)>,
    /// Bumped by every paste to go to: an older one still resolving gives way (web: `pasteSeq`).
    pub(crate) paste_seq: u64,
    /// The latest "Submodules: Open in a tab…": a newer one supersedes a list still loading.
    pub(crate) submodule_pick: u64,
}

impl GitVolt {
    pub(crate) fn new(api: Arc<Api>, rt: tokio::runtime::Handle, font: SharedString, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        let weak = cx.weak_entity();
        crate::ui::Ui::get_mut(cx).app_keys =
            Some(Rc::new(move |k, window, cx| weak.update(cx, |v, cx| v.app_key(k, window, cx)).unwrap_or(false)));
        let weak = cx.weak_entity();
        crate::ui::Ui::get_mut(cx).row_runner = Some(Rc::new(move |id, label, run, window, cx| {
            let began = weak.update(cx, |v, _| v.begin_action(id, label, true)).ok();
            run(window, cx);
            if let Some(outer) = began {
                weak.update(cx, |v, _| v.end_action(outer)).ok();
            }
        }));
        Self {
            update_mirror: Default::default(),
            update_check_error: None,
            update_running: false,
            update_outcome: serde_json::Value::Null,
            update_error: None,
            install_kind: "none".into(),
            whats_new: Default::default(),
            flyout_kb: None,
            after_stack_push: None,
            forge_poller: None,
            mr_drag: None,
            base_font: font.clone(),
            settings_ui: Default::default(),
            remote_optin: Default::default(),
            prefs: serde_json::json!({ "density": "standard", "advanceAfterStage": true }),
            settings_openers: None,
            update_state: serde_json::Value::Null,
            git_problem: None,
            git_retrying: false,
            boot_error: None,
            profiles: serde_json::json!([]),
            restoring_tabs: false,
            info_reads: HashMap::new(),
            repo_changes: HashMap::new(),
            sidebars: HashMap::new(),
            shown_worktree: None,
            asked_infos: false,
            restore_graph: None,
            start_path: None,
            state_loaded: false,
            reached: Default::default(),
            waiting_shown: None,
            fetch_schedule: None,
            relative_clock: None,
            editor_font_dirty: false,
            window_hidden: false,
            chrome: Default::default(),
            window_press: None,
            bell_press_closed: false,
            fetch_missed: false,
            fetch_owed: None,
            fetch_settle: None,
            window_width: 1600.,
            window_height: 900.,
            activity_shown: Default::default(),
            perf: None,
            merge_asides: HashMap::new(),
            merge_aborting: HashSet::new(),
            api: Arc::new(crate::backend::Backends::new(api)),
            rt,
            tabs: Vec::new(),
            active: 0,
            focus,
            font,
            git_version: SharedString::default(),
            dragging_scrollbar: false,
            scrollbar_grab: 0.,
            closed_tabs: Vec::new(),
            sidebar_w: DEFAULT_SIDEBAR_W,
            sidebar_narrow: false,
            side_weights: HashMap::new(),
            side_drag: SideDrag::None,
            last_pushes: Rc::default(),
            lfs: Default::default(),
            colours_cache: Default::default(),
            profile: serde_json::Value::Null,
            settings: serde_json::Value::Null,
            pending_recent: Vec::new(),
            open_tabs_made: 0,
            script_folder: None,
            repo_order: Default::default(),
            repo_grouped: false,
            open_view: Default::default(),
            group_changes: Default::default(),
            branch_order_recent: false,
            details_w: crate::details::DETAILS_W,
            details_room: f32::INFINITY,
            center_room: f32::INFINITY,
            details_split: crate::details::SPLIT_DEFAULT,
            split_drag: None,
            column_drag: None,
            column_order: Default::default(),
            head_drag: None,
            messages: Rc::default(),
            last_primary: None,
            line_copy: None,
            text_drag_at: None,
            strip_ui: Default::default(),
            saved_columns: serde_json::Value::Null,
            focus_next_frame: None,
            preset_menu_due: false,
            last_opener: None,
            retired_images: Rc::default(),
            frame_hook: None,
            field_demo: None,
            window: None,
            ops: Default::default(),
            drafts: HashMap::new(),
            drafts_dirty: 0,
            drafts_saved: 0,
            wip_ratio: crate::wip::SPLIT_DEFAULT,
            wip_closed: [false; 3],
            sync_mode: crate::sync::SyncMode::FetchAll,
            activity: Default::default(),
            auth_shown: None,
            failing_fetch: HashMap::new(),
            next_move: 0,
            branch_drag: None,
            hold: None,
            sent: Rc::default(),
            unanswered: Vec::new(),
            merge_generation: 0,
            merge_colour_stop: Arc::default(),
            merge_after_save: None,
            paste_seq: 0,
            submodule_pick: 0,
            recheck: Default::default(),
            edge_focus: [
                cx.focus_handle(),
                cx.focus_handle(),
                cx.focus_handle(),
                cx.focus_handle().tab_stop(true),
                cx.focus_handle().tab_stop(true),
                cx.focus_handle().tab_stop(true),
            ],
            badge_focus: cx.focus_handle().tab_stop(true),
            mr_focus: crate::forge::mrview::MrFocus::new(cx),
            folder_memory: HashMap::new(),
            tree_for_session: false,
        }
    }

    /// `gitCheck.ts`'s retry.
    /// The git screen's Retry (`gitCheck.ts`'s `retry`): the screen stays until the check says git's fine, then every tab
    /// reads its repository again, as the web UI's reload does.
    pub(crate) fn retry_git(&mut self, cx: &mut Context<Self>) {
        if self.git_retrying {
            return;
        }
        self.git_retrying = true;
        cx.notify();
        let api = self.api.clone();
        let info = self.rt.spawn(async move { api.dispatch(Request::AppInfo).await });
        cx.spawn(async move |this, cx| {
            let info = info.await;
            this.update(cx, |this, cx| {
                this.git_retrying = false;
                match info {
                    Ok(Ok(v)) => {
                        this.git_version = v["gitVersion"].as_str().unwrap_or_default().to_string().into();
                        if this.git_problem.take().is_some() {
                            let repos: Vec<u32> = this.tabs.iter().map(|t| t.id).collect();
                            for repo in repos {
                                this.reload(repo, cx);
                            }
                        }
                    }
                    Ok(Err(e)) if crate::feedback::blocks_git(&e) => {
                        let too_old = format!("{:?}", e.kind) == "GitTooOld";
                        this.git_problem = Some((too_old, e.message.clone().into()));
                    }
                    // Anything else says nothing about git: the screen stays as it was.
                    _ => {}
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Follows the core's events and reads the versions the status bar shows.
    pub(crate) fn listen(&mut self, cx: &mut Context<Self>) {
        let (api, rt) = (self.api.clone(), self.rt.clone());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        // The core's here.
        let mut events = api.subscribe();
        rt.spawn(async move {
            loop {
                match events.recv().await {
                    Ok(e) => {
                        if tx.send(e).is_err() {
                            return;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                }
            }
        });
        // The remote agents' (already in the app's ids), bounded: an agent that floods them while the window is busy
        // loses some, as a lagging subscriber of the core's does, rather than growing a queue here.
        let (remote_tx, mut remote_rx) = tokio::sync::mpsc::channel(256);
        let mut remote = api.remote_events();
        rt.spawn(async move {
            loop {
                match remote.recv().await {
                    Ok(e) => {
                        if remote_tx.send(e).await.is_err() {
                            return;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                }
            }
        });
        cx.spawn(async move |this, cx| {
            while let Some(e) = rx.recv().await {
                if this.update(cx, |this, cx| this.on_event(e, cx)).is_err() {
                    return;
                }
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            while let Some(e) = remote_rx.recv().await {
                if this.update(cx, |this, cx| this.on_event(e, cx)).is_err() {
                    return;
                }
            }
        })
        .detach();
        // A remote connection reconnecting, lost or closed: its tabs' banner says so.
        let (changed_tx, mut changed) = tokio::sync::mpsc::unbounded_channel();
        let mut changes = api.state_changes();
        rt.spawn(async move {
            loop {
                match changes.recv().await {
                    Ok(()) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        if changed_tx.send(()).is_err() {
                            return;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                }
            }
        });
        cx.spawn(async move |this, cx| {
            while changed.recv().await.is_some() {
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
        })
        .detach();
        self.load_state(cx);
        let info = rt.spawn({
            let api = api.clone();
            async move { api.dispatch(Request::AppInfo).await }
        });
        self.read_update_state(cx);
        cx.spawn(async move |this, cx| {
            match info.await {
                Ok(Ok(v)) => {
                    let version = v["gitVersion"].as_str().unwrap_or_default().to_string();
                    let kind = v["installKind"].as_str().unwrap_or("none").to_string();
                    this.update(cx, |this, cx| {
                        this.git_version = version.into();
                        if crate::hook("GITVOLT_FAKE_UPDATE").is_none() {
                            this.install_kind = kind;
                        }
                        this.git_problem = None;
                        cx.notify();
                    })
                    .ok();
                }
                // No git at all, or one too old: `gitCheck.ts`.
                Ok(Err(e)) if crate::feedback::blocks_git(&e) => {
                    let too_old = format!("{:?}", e.kind) == "GitTooOld";
                    this.update(cx, |this, cx| {
                        this.git_problem = Some((too_old, e.message.clone().into()));
                        cx.notify();
                    })
                    .ok();
                }
                _ => {}
            }
        })
        .detach();
    }

    /// One event from the core: what's going on, and what to read again.
    pub(crate) fn on_event(&mut self, e: AppEvent, cx: &mut Context<Self>) {
        let stream = matches!(e, AppEvent::OpProgress { .. } | AppEvent::OpOutput { .. });
        let was_idle = match &e {
            AppEvent::QueueChanged { repo, .. } => Some((*repo, crate::ops::queue_idle(self.ops.queues.get(repo)))),
            _ => None,
        };
        self.ops.apply(&e);
        if let Some((repo, false)) = was_idle
            && crate::ops::queue_idle(self.ops.queues.get(&repo))
        {
            self.fetch_on_idle(repo, cx);
        }
        self.lfs_on_event(&e, cx);
        match e {
            // The shown tab reads again; one in the background only once it's shown.
            AppEvent::RepoChanged { repo, worktrees, .. } => {
                *self.repo_changes.entry(repo).or_default() += 1;
                for tab in self.tabs_on(repo) {
                    self.forget_last_pushes(tab);
                    if self.mark_stale(tab) {
                        continue;
                    }
                    self.reload(tab, cx);
                    // A change in another worktree leaves the panel's lists as they are (`worktrees` empty: say
                    // nothing of which, so any).
                    let panel = self.tabs.iter().find(|t| t.id == tab).and_then(|t| t.wip_worktree());
                    if worktrees.is_empty() || panel.is_some_and(|w| worktrees.iter().any(|c| c == w)) {
                        self.reread_wip(tab, cx);
                    }
                    self.reread_open_file(tab, cx);
                }
            }
            AppEvent::RefsUpdated { repo } => {
                *self.repo_changes.entry(repo).or_default() += 1;
                let tabs = self.tabs_on(repo);
                for &tab in &tabs {
                    self.forget_last_pushes(tab);
                    if !self.mark_stale(tab) {
                        self.reload(tab, cx);
                    }
                }
                if let Some(&tab) = tabs.first() {
                    self.read_repo_info(tab, cx);
                }
            }
            AppEvent::UpdateChanged { state } => {
                self.set_update_state(serde_json::to_value(&state).unwrap_or_default())
            }
            AppEvent::OpStarted { .. } => self.after_op_started(cx),
            AppEvent::AuthWaiting { .. } | AppEvent::AuthResolved { .. } | AppEvent::OpFinished { .. } => {
                self.sync_auth_modal(cx)
            }
            _ => {}
        }
        if stream {
            self.draw_op_stream(cx);
        } else {
            cx.notify();
        }
    }

    /// The shown tab's LFS status and openers, asked for once its graph is in: neither holds up a startup's graph reads,
    /// and a background tab's are read as it's shown.
    fn shown_tab_side_reads(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active).filter(|t| !t.asked_side_reads && t.graph.is_some()) else {
            return;
        };
        tab.asked_side_reads = true;
        let id = tab.id;
        self.load_lfs(id, false, false, cx);
        self.list_openers(id, cx);
    }

    /// The restored background tabs' repository infos (their remotes, which a pasted forge link is matched against),
    /// one read for each repository, once they're all in the strip and the shown tab's graph is drawn.
    fn background_infos(&mut self, cx: &mut Context<Self>) {
        if self.asked_infos || self.restoring_tabs || self.tabs.get(self.active).is_none_or(|t| t.graph.is_none()) {
            return;
        }
        self.asked_infos = true;
        let mut seen = HashSet::new();
        let unread: Vec<u32> = self
            .tabs
            .iter()
            .filter(|t| !t.is_open_tab() && t.info.is_null() && seen.insert(core_repo(t.id)))
            .map(|t| t.id)
            .collect();
        for tab in unread {
            self.read_repo_info(tab, cx);
        }
    }

    /// Shows `message` for a few seconds.
    pub(crate) fn show_toast(&mut self, message: impl Into<SharedString>, cx: &mut Context<Self>) {
        crate::ui::toast::show(message, cx);
    }

    /// Esc during a drag that's begun: it ends, and what it moved goes back; the release does nothing.
    pub(crate) fn cancel_drag(&mut self, cx: &mut Context<Self>) -> bool {
        if self.cancel_strip_drag(cx) {
            return true;
        }
        if self.branch_drag.as_ref().is_some_and(|d| d.active) {
            self.branch_drag = None;
            cx.notify();
            return true;
        }
        self.cancel_head_drag(cx)
            || self.cancel_rebase_drag(cx)
            || self.cancel_order_drag(cx)
            || self.cancel_scope_drag(cx)
            || self.cancel_preset_drag(cx)
            || self.cancel_review_drag(cx)
    }
}

impl Render for GitVolt {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.show_stale(cx);
        self.shown_tab_side_reads(cx);
        self.background_infos(cx);
        self.sync_group_changes(window, cx);
        self.mr_focus_frame(window, cx);
        // A file opened over the rebase editor takes the keyboard from it: Esc closes the file.
        if self.tabs.get(self.active).is_some_and(|t| t.rebase_covered_with_keyboard(window, cx)) {
            window.focus(&self.focus, cx);
        }
        self.waiting_focus(window, cx);
        if let Some(handle) = self.focus_next_frame.take() {
            window.focus(&handle, cx);
        }
        crate::zoom::frame_start();
        crate::avatars::frame_start(window);
        crate::media::install::frame_start();
        crate::ui::begin_frame(window, cx);
        self.preset_menu_when_drawn(window, cx);
        self.nav_watch();
        self.restore_all_files(cx);
        self.reread_shown_contents(cx);
        self.older_viewport(cx);
        self.forge_sync_poller(cx);
        self.pipelines_rows();
        self.measure_editor_font(window);
        self.window = Some(window.window_handle());
        if let (Some(hook), Some(tab)) = (self.frame_hook.as_mut(), self.tabs.get_mut(self.active)) {
            hook(tab, window);
        }
        for image in self.retired_images.borrow_mut().drain(..) {
            window.drop_image(image).ok();
        }
        if let Some(error) = self.boot_error.clone() {
            return div()
                .relative()
                .size_full()
                .flex()
                .flex_col()
                .font_family(self.font.clone())
                .text_size(px(13.))
                .bg(theme::app_bg())
                .text_color(theme::text_normal())
                .when(self.chrome.title_h() > 0., |d| d.child(crate::chrome::title_bar(self, window, cx)))
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .items_center()
                        .justify_center()
                        .text_color(theme::text_secondary())
                        .child(error),
                )
                .children(resize_handles(window))
                .into_any_element();
        }
        let viewport = window.viewport_size();
        self.fetch_avatars(cx);
        if let Some(repo) = self.tabs.get(self.active).map(|t| t.id) {
            self.sync_paused(repo);
        }
        let tab = self.tabs.get(self.active);
        let open_file = tab.is_some_and(|t| t.diff.is_some() || t.history.is_some());
        let folded = open_file && !tab.is_some_and(|t| t.sidebar_open);
        let folded = folded || self.sidebar_narrow;
        // The rebase editor takes the sidebar's place too.
        let open_id = tab.filter(|t| t.is_open_tab()).map(|t| t.id);
        let no_sidebar = tab.is_some_and(Tab::rebase_open) || open_id.is_some();
        let left = if no_sidebar {
            0.
        } else if folded {
            NARROW_W
        } else {
            self.sidebar_w + 1.
        };
        // The chosen width, held to what leaves the centre its room: a wider window gives it back.
        let details_w = self.details_w.min(crate::details::details_max(viewport.width.as_f32() - left));
        self.details_room = viewport.width.as_f32() - left;
        let panel_h = viewport.height.as_f32() - self.chrome.title_h() - TAB_H - TOOLBAR_H - STATUS_H;
        let details = self.tabs.get(self.active).and_then(|t| details_panel(self, t, details_w, panel_h, window, cx));
        let center = viewport.width.as_f32() - left - if details.is_some() { details_w + 1. } else { 0. };
        // A docked MR/PR view is a pane beside the graph, which shrinks to fit.
        let center_room = center;
        self.center_room = center_room;
        let center = center - self.mr_dock_width(center_room).unwrap_or(0.);
        let body_h = viewport.height.as_f32() - self.chrome.title_h() - TAB_H - TOOLBAR_H - STATUS_H;
        if let Some(m) = self.tabs.get_mut(self.active).and_then(Tab::merge_shown_mut) {
            m.set_size(center, body_h - crate::metrics::panel_bar_h());
        }
        self.review_sync(window, cx);
        if let Some(tab) = self.tabs.get_mut(self.active) {
            let (width, height) = match &tab.history {
                Some(h) => {
                    let editor = center - h.list_w;
                    (editor - h.margin(tab.diff.as_ref(), editor), body_h - HISTORY_H)
                }
                None => (center, body_h - crate::metrics::panel_bar_h()),
            };
            let committing = tab.wip.committing;
            if let Some(diff) = tab.diff.as_mut() {
                diff.commit_held = committing;
                let (w, h) = body_size(diff, width, height);
                diff.ensure_layout(w, h);
                let file = diff.view == crate::diff::view::ViewKind::File;
                let pdf_resized = diff.pdf.as_mut().is_some_and(|p| {
                    let was_file = p.file;
                    p.set_file(file);
                    if p.source_on {
                        return was_file != file;
                    }
                    let pane = if p.both() { (w - 2.) / 2. } else { w };
                    let dpr = window.scale_factor();
                    let changed = was_file != file || p.pane_size() != (pane, h) || p.dpr != dpr;
                    p.dpr = dpr;
                    p.resize(pane, h);
                    changed
                });
                let media_size = diff.media.as_mut().map(|m| {
                    m.set_file(file);
                    (w, h, m.source_on)
                });
                // The rendered diff's Split gives way to one column when the pane's narrow.
                diff.md_width = Some(width);
                let split_changed = diff.md.as_ref().is_some_and(|m| m.split != crate::md::files::wants_split(diff));
                if split_changed {
                    self.sync_markdown(cx);
                }
                if pdf_resized {
                    self.draw_pdf_pages(cx);
                }
                if let Some((w, h, source_on)) = media_size {
                    if !source_on {
                        self.draw_font_samples(w, h, cx);
                    }
                    self.start_videos(w, h, cx);
                }
            }
        }
        *self.update_mirror.borrow_mut() = (
            self.update_state.clone(),
            self.update_running,
            self.update_outcome.clone(),
            self.install_kind.clone(),
            self.update_check_error.clone(),
            self.update_error.clone(),
            self.settings["updateArchMethod"].as_str().map(str::to_string),
        );
        let submit_popover = crate::forge::review::zones::submit_popover(self, window, cx);
        self.close_open_in_on_resize(window.viewport_size());
        let tab = self.tabs.get(self.active);
        let strip = tab.filter(|_| folded && !no_sidebar).map(|t| narrow_strip(t, cx));
        let menu = tab.and_then(|t| open_in_menu(t, cx));
        let rebase_ghost = tab.and_then(crate::irebase::view::chip_ghost);
        let rebase = tab.and_then(|t| crate::irebase::view::rebase_panel(t, center, window, cx));
        let opener_id = self.default_opener_id();
        let open_page = open_id.map(|id| crate::open::open_screen(self, id, window, cx));
        let tab = self.tabs.get(self.active);
        let main = if let Some(page) = open_page {
            page
        } else if let Some(panel) = rebase {
            panel
        } else {
            match tab.and_then(|t| {
                if t.history.is_some() {
                    history_panel(t, center, &self.edge_focus[5], window, cx)
                } else {
                    diff_panel(
                        t,
                        center,
                        opener_id.as_deref(),
                        t.wip_ctx().and_then(|c| self.ops.staging(c.repo, &c.worktree)),
                        window,
                        cx,
                    )
                }
            }) {
                Some(panel) => panel,
                None => graph_table(self, center, window, cx),
            }
        };
        let main = match crate::forge::mrview::mr_flyout(self, center_room, window, cx) {
            Some((flyout, true)) => {
                div().flex().flex_1().min_w_0().min_h_0().child(flyout).child(main).into_any_element()
            }
            Some((flyout, false)) => div()
                .relative()
                .flex()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .child(main)
                .child(div().absolute().left_0().top_0().bottom_0().flex().child(flyout))
                .into_any_element(),
            None => main,
        };
        let banner_list = self.tabs.get(self.active).map_or(Vec::new(), |t| self.banner_list(t, cx));
        let banners = crate::ui::banner::banners(&banner_list);
        let drag_ghost = self.branch_drag.as_ref().filter(|d| d.active).map(|d| {
            div()
                .absolute()
                .left(d.at.x + px(8.))
                .top(d.at.y + px(8.))
                .flex()
                .items_center()
                .gap(px(4.))
                .h(px(20.))
                .px(px(5.))
                .rounded(px(3.))
                .bg(theme::panel_bg1())
                .border_1()
                .border_color(theme::blue())
                .text_color(theme::text_selected())
                .child(icon("git-branch", 13., theme::text_selected()))
                .child(d.chip.name.clone())
        });
        if self.activity_open(cx) {
            self.sync_activity_shown();
        }
        self.window_width = viewport.width.as_f32();
        self.window_height = viewport.height.as_f32();
        let settings = crate::settings::frame::settings_overlay(self, window, cx);
        let font_picker = crate::settings::fonts::font_picker_overlay(self, window, cx);
        crate::ui::modal::watch_tab(self.tabs.get(self.active).map(|t| t.id), window, cx);
        let overlays = crate::ui::overlays(window, cx);
        crate::zoom::frame_rendered();
        let app = div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .key_context("GitVolt")
            .track_focus(&self.focus)
            .child(crate::ui::first_listeners())
            // A press anywhere takes the keyboard from a panel edge (one on the edge gives it back), as a click
            // elsewhere blurs it in the web UI: a press on a row may stop before the window's own focus.
            .capture_any_mouse_down(cx.listener(|this, _: &MouseDownEvent, window, cx| {
                // A press elsewhere takes the keyboard from the strip and the sidebar; a tab's, a chip's or a row's own click
                // gives it back.
                this.strip_keys_off();
                if let Some(tab) = this.tabs.get_mut(this.active) {
                    tab.side.keys = None;
                }
                if this.edge_focus.iter().any(|h| h.is_focused(window)) {
                    window.focus(&this.focus, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &SelectNext, window, cx| {
                if crate::ui::input::in_field(window) {
                    return cx.propagate();
                }
                if !this.strip_takes("down", window, cx) && !this.sidebar_takes("down", window, cx) {
                    this.arrow(true, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &SelectPrevious, window, cx| {
                if crate::ui::input::in_field(window) {
                    return cx.propagate();
                }
                if !this.strip_takes("up", window, cx) && !this.sidebar_takes("up", window, cx) {
                    this.arrow(false, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ExtendNext, window, cx| this.shift_arrow(true, window, cx)))
            .on_action(cx.listener(|this, _: &ExtendPrevious, window, cx| this.shift_arrow(false, window, cx)))
            .on_action(cx.listener(|this, _: &Copy, _, cx| this.copy_selection(cx)))
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| this.select_all(cx)))
            .on_action(cx.listener(|this, _: &PageDown, window, cx| {
                if crate::ui::input::in_field(window) {
                    return cx.propagate();
                }
                if !this.sidebar_takes("pagedown", window, cx) {
                    this.page(true, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &PageUp, window, cx| {
                if crate::ui::input::in_field(window) {
                    return cx.propagate();
                }
                if !this.sidebar_takes("pageup", window, cx) {
                    this.page(false, window, cx);
                }
            }))
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                let k = &e.keystroke;
                // A field's characters are its own.
                if crate::ui::input::is_typing(window) {
                    return;
                }
                if this.flyout_key(k, window, cx) {
                    cx.stop_propagation();
                    return;
                }
                if (matches!(k.key.as_str(), "home" | "end")
                    && !k.modifiers.modified()
                    && this.edge_open_in(k.key == "end", cx))
                    || this.read_only_edit(k, window, cx)
                    || this.diff_caret_key(k, cx)
                    || (crate::menus::is_menu_key(k) && crate::diff::view::text_menu_key(this, window, cx))
                    || this.strip_key(k, window, cx)
                    || (k.key == "enter" && this.activate_open_in(cx))
                    || this.sidebar_key(k, window, cx)
                    || this.diff_left_to_files(k, window, cx)
                    || this.file_list_key(k, window, cx)
                    || this.graph_key(k, window, cx)
                    || tab_key(k, window, cx)
                {
                    cx.stop_propagation();
                }
            }))
            .on_action(cx.listener(|this, _: &ClearSelection, window, cx| {
                // A text box's Esc is its own (`repo/escape.ts`): the field's owner's, on to its `on_key_down`.
                if crate::ui::input::in_field(window) {
                    cx.propagate();
                } else if this.editor_find_escape(window, cx)
                    || this.strip_takes("escape", window, cx)
                    || this.flyout_escape(window, cx)
                    || this.close_open_in(cx)
                    || this.close_reveal(cx)
                    || this.clear_side_picks(cx)
                {
                } else if this.tabs.get(this.active).is_some_and(|t| t.history.is_some()) {
                    this.close_history(cx);
                } else if this.diff_open() {
                    this.close_file(cx);
                } else if this.exit_compare(cx) {
                } else if let Some(tab) = this.tabs.get_mut(this.active).filter(|t| t.keys == KeyArea::Files) {
                    // From the file list, back to the graph; a single selection stays.
                    tab.keys = KeyArea::Graph;
                    cx.notify();
                }
            }))
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, window, cx| {
                this.on_merge_drag(e, window, cx);
                this.on_rebase_drag(e, cx);
                this.on_resize_drag(e, cx);
                this.on_strip_move(e, cx);
                this.on_branch_drag(e, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.publish_selection(cx);
                    this.end_merge_drag(cx);
                    this.end_rebase_drag(cx);
                    this.end_resize_drag(cx);
                    this.on_strip_release(cx);
                    this.end_branch_drag(window, cx);
                    if this.hold.is_some_and(|h| !h.1) {
                        // A click follows and takes it.
                        let hold = this.hold;
                        cx.defer_in(window, move |this, _, _| {
                            if this.hold == hold {
                                this.hold = None;
                            }
                        });
                    }
                }),
            )
            // The mouse's side buttons: Back and Forward, not while a menu or a dialog is open or a field has the keyboard
            // (web: `nav/input.ts`).
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Back),
                cx.listener(|this, _, window, cx| this.nav_button(-1, window, cx)),
            )
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Forward),
                cx.listener(|this, _, window, cx| this.nav_button(1, window, cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.end_merge_drag(cx);
                    this.end_rebase_drag(cx);
                    this.end_resize_drag(cx);
                    this.on_strip_release(cx);
                    this.end_branch_drag(window, cx);
                    this.hold = None;
                }),
            )
            .when(self.chrome.title_h() > 0., |d| d.child(crate::chrome::title_bar(self, window, cx)))
            .child(tab_bar(self, window, cx))
            .when(open_id.is_none(), |d| d.child(toolbar(self, cx)))
            .children(banners)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .when_some(strip, |d, s| d.child(s))
                    .when(!folded && !no_sidebar, |d| d.child(sidebar(self, body_h, window, cx)))
                    .child(main)
                    .children(details),
            )
            .child(status_bar(self, cx))
            .children(menu)
            .children(drag_ghost)
            .children(rebase_ghost);
        if let Some((too_old, message)) = self.git_problem.clone() {
            return crate::feedback::git_too_old_screen(too_old, message, self.git_retrying, cx).into_any_element();
        }
        // Dialogs and menus float outside the app's key context: no shortcut acts behind them.
        div()
            .relative()
            .size_full()
            .font_family(self.font.clone())
            .text_size(px(13.))
            .line_height(relative(1.4))
            .bg(theme::app_bg())
            .text_color(theme::text_normal())
            .child(crate::ui::wheel::listener())
            .child(app)
            .children(settings)
            .children(font_picker)
            .children(submit_popover)
            .children(self.flyout_ring(cx))
            .children(resize_cover(self, cx))
            .child(text_drag_listener(cx))
            .children(overlays)
            .children(crate::feedback::perf::overlay(self, cx))
            .children(resize_handles(window))
            .into_any_element()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use crate::Opened as _;
    #[test]
    fn a_maximized_or_fullscreen_window_has_no_edge_to_resize_and_a_tiled_edge_neither() {
        let free = Tiling::default();
        let all = |t: Tiling| t.top && t.left && t.right && t.bottom;
        assert!(all(super::resizable_edges(free, true, false)));
        assert!(all(super::resizable_edges(free, false, true)));
        assert!(!super::resizable_edges(free, false, false).top);
        let half = Tiling { left: true, top: true, bottom: true, right: false };
        assert!(!super::resizable_edges(half, false, false).right, "only where it's free");
        assert!(super::resizable_edges(half, false, false).left);
    }

    use super::*;
    use crate::model::{GraphView, RowView};
    use gitvolt_core::git::GitCli;
    use gitvolt_core::log::CommandLog;
    use gitvolt_graph::NodeKind;
    // `gpui::*` above brings its own `test`, which `#[gpui::test]`'s `#[test]` would then expand to.
    use std::prelude::v1::test;

    /// The graph's first row's top: title bar, tab bar, toolbar, table header.
    const ROWS_TOP: f32 = TITLE_H + TAB_H + TOOLBAR_H + crate::table::HEADER_H;

    /// Neither a commit nor WIP: selecting one would read on the runtime, whose wake-up from
    /// another thread GPUI's deterministic test scheduler refuses.
    pub(crate) fn row(i: usize) -> RowView {
        RowView {
            id: format!("{i:040}").into(),
            kind: NodeKind::Collapsed,
            lane: 0,
            color: 0,
            segments: Vec::new(),
            summary: format!("Change {i}").into(),
            author: "Ada".into(),
            date: SharedString::default(),
            time: 0,
            author_time: 0,
            sha: format!("{i:06}").into(),
            initials: "A".into(),
            avatar: 0,
            chips: Vec::new(),
            worktree: None,
            email: String::new(),
            parents: Vec::new(),
            stash_branch: None,
            mr_refs: Vec::new(),
            body: SharedString::default(),
            wip: None,
            collapsed: None,
            fold: None,
            ghosts: Vec::new(),
        }
    }

    /// An open file with typing in it that's not saved.
    pub(crate) fn unsaved_file(cx: &mut App) -> crate::diff::view::DiffState {
        let file = crate::details::FileChange {
            path: "notes.txt".into(),
            old_path: None,
            status: 'M',
            additions: None,
            deletions: None,
            old: serde_json::Value::Null,
            new: serde_json::json!({ "kind": "worktree", "worktree": "/w" }),
            conflict: None,
            submodule: None,
            origin: crate::details::Origin::Wip { worktree: "/w".into(), staged: false },
        };
        let mut d = crate::diff::view::DiffState::new(file);
        let mut e = crate::diff::edit::EditState::new("a\n", None, "h".into(), "/w".into(), cx);
        e.buffer.replace(None, "b", crate::ui::input::EditKind::Other);
        d.edit = Some(e);
        assert!(d.editing_dirty());
        d
    }

    /// A graph of these rows, in one lane.
    pub(crate) fn graph_of(rows: Vec<RowView>) -> GraphView {
        GraphView {
            reword: Default::default(),
            by_sha: rows.iter().enumerate().map(|(i, r)| (r.id.to_string(), i)).collect(),
            rows,
            max_lanes: 1,
            head_row: None,
            head_branch: "main".into(),
            truncated: false,
            head_sha: None,
            worktrees: Vec::new(),
            in_progress: Default::default(),
            membership: Vec::new(),
            pinned_refs: Vec::new(),
            open_worktree: None,
            view: None,
            fork: None,
        }
    }

    /// `mac` on a Mac, else `other`: keys that aren't Cmd there for Ctrl elsewhere (the word moves, the text's ends, a
    /// page's scroll). For those, `simulate_keystrokes` takes `secondary-`; `Keystroke::parse` doesn't.
    pub(crate) fn by_os(mac: &'static str, other: &'static str) -> &'static str {
        if cfg!(target_os = "macos") { mac } else { other }
    }

    pub(crate) fn with_rows(
        cx: &mut TestAppContext,
        count: usize,
    ) -> (WindowHandle<GitVolt>, VisualTestContext, tokio::runtime::Runtime) {
        cx.update(bind_keys);
        cx.update(crate::ui::init);
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let handle = runtime.handle().clone();
        let api = Arc::new(Api::new(GitCli::new(Arc::new(CommandLog::new(10))), None));
        let window = cx
            .update(|cx| {
                let bounds = Bounds::new(point(px(0.), px(0.)), size(px(1600.), px(900.)));
                cx.open_window(
                    WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() },
                    move |window, cx| {
                        cx.new(|cx| {
                            let mut v = GitVolt::new(api, handle, "Noto Sans".into(), cx);
                            let rows: Vec<RowView> = (0..count).map(row).collect();
                            let mut tab = Tab::new(1, "fixture".into(), cx);
                            tab.graph = Some(Rc::new(graph_of(rows)));
                            v.tabs.push(tab);
                            window.focus(&v.focus, cx);
                            v
                        })
                    },
                )
            })
            .opened(cx);
        let visual = VisualTestContext::from_window(window.into(), cx);
        (window, visual, runtime)
    }

    fn selected(window: &WindowHandle<GitVolt>, cx: &mut VisualTestContext) -> Option<usize> {
        window.read_with(cx, |v, _| v.tabs[0].selected).unwrap()
    }

    #[gpui::test]
    fn retry_keeps_the_git_screen_with_its_button_off_until_git_answers(cx: &mut TestAppContext) {
        let (window, mut cx, _runtime) = with_rows(cx, 1);
        window
            .update(&mut cx, |v, _, cx| {
                v.git_problem = Some((true, "git 2.30.1 is too old".into()));
                v.retry_git(cx);
                assert!(v.git_retrying);
                assert!(v.git_problem.is_some(), "the screen stays while the check runs");
                v.retry_git(cx);
            })
            .unwrap();
    }

    #[gpui::test]
    fn a_click_selects_its_row_and_the_arrows_and_esc_move_it(cx: &mut TestAppContext) {
        let (window, mut cx, _runtime) = with_rows(cx, 100);
        cx.run_until_parked();
        cx.simulate_click(point(px(1100.), px(ROWS_TOP + crate::metrics::row_h() * 6.5)), Modifiers::none());
        assert_eq!(selected(&window, &mut cx), Some(6));
        cx.simulate_keystrokes("down down");
        assert_eq!(selected(&window, &mut cx), Some(8));
        cx.simulate_keystrokes("up");
        assert_eq!(selected(&window, &mut cx), Some(7));
        cx.simulate_keystrokes("escape");
        assert_eq!(selected(&window, &mut cx), Some(7), "a single selection stays (`escape.ts`)");
        window.update(&mut cx, |v, _, _| v.tabs[0].keys = KeyArea::Files).unwrap();
        cx.simulate_keystrokes("escape");
        let keys = window.read_with(&cx, |v, _| v.tabs[0].keys).unwrap();
        assert_eq!((selected(&window, &mut cx), keys), (Some(7), KeyArea::Graph), "from the files, to the graph");
        // In a field the keys are its own, as the web's `isEditableTarget` leaves a text box's: the caret moves, not the
        // graph's selection.
        cx.simulate_click(point(px(1100.), px(ROWS_TOP + crate::metrics::row_h() * 6.5)), Modifiers::none());
        window.update(&mut cx, |v, window, cx| v.start_tab_rename(0, window, cx)).unwrap();
        cx.run_until_parked();
        cx.simulate_keystrokes("down pagedown up");
        assert_eq!(selected(&window, &mut cx), Some(6));
        let caret = window
            .read_with(&cx, |v, cx| v.strip_ui.renaming.as_ref().map(|(_, i)| i.read(cx).buffer.caret()))
            .unwrap();
        assert_eq!(caret, Some(0), "Up: the field's start");
    }

    #[gpui::test]
    fn the_wheel_and_the_scrollbar_scroll_the_graph(cx: &mut TestAppContext) {
        let (window, mut cx, _runtime) = with_rows(cx, 1000);
        cx.run_until_parked();
        let offset = |window: &WindowHandle<GitVolt>, cx: &mut VisualTestContext| {
            window.read_with(cx, |v, _| v.tabs[0].list.0.borrow().base_handle.offset().y).unwrap()
        };
        assert_eq!(offset(&window, &mut cx), px(0.));
        cx.simulate_event(ScrollEvent {
            position: point(px(800.), px(500.)),
            delta: ScrollDelta::Pixels(point(px(0.), px(-280.))),
            ..Default::default()
        });
        cx.run_until_parked();
        assert_eq!(offset(&window, &mut cx), px(-280.));
        // Halfway down the track, about halfway down the list.
        let track = ROWS_TOP + (900. - ROWS_TOP - STATUS_H) / 2.;
        cx.simulate_mouse_down(point(px(1595.), px(track)), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(point(px(1595.), px(track)), MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        let halfway = offset(&window, &mut cx);
        assert!(halfway < px(-10_000.) && halfway > px(-20_000.), "{halfway:?}");
    }

    #[gpui::test]
    fn smooth_scrolling_glides_a_wheel_notch_into_place_and_leaves_a_touchpad_as_it_was(cx: &mut TestAppContext) {
        use crate::ui::wheel;
        use std::time::{Duration, Instant};
        let (window, mut cx, _runtime) = with_rows(cx, 1000);
        cx.run_until_parked();
        let offset = |window: &WindowHandle<GitVolt>, cx: &mut VisualTestContext| {
            window.read_with(cx, |v, _| v.tabs[0].list.0.borrow().base_handle.offset().y.as_f32()).unwrap()
        };
        // As `zoom` gives them: a wheel's lines already in pixels (3 a notch, 53 px), with its lines noted.
        let wheel = |cx: &mut VisualTestContext, lines: f32| {
            crate::zoom::set_wheel_lines(Some(point(0., lines)));
            cx.simulate_event(ScrollEvent {
                position: point(px(800.), px(500.)),
                delta: ScrollDelta::Pixels(point(px(0.), px(lines * 53. / 3.))),
                ..Default::default()
            });
        };
        let frame = |cx: &mut VisualTestContext, at: Instant| {
            wheel::set_now(at);
            cx.update(|window, cx| window.simulate_next_frame(cx));
            cx.run_until_parked();
        };
        let t0 = Instant::now();
        wheel::set_now(t0);
        wheel(&mut cx, -3.);
        assert_eq!(offset(&window, &mut cx), -53., "off, as by default: a notch jumps at once");

        window
            .update(&mut cx, |v, _, cx| {
                v.settings["smoothScrolling"] = serde_json::json!(true);
                v.settings_changed(cx);
            })
            .unwrap();
        wheel(&mut cx, -3.);
        assert_eq!(offset(&window, &mut cx), -53., "on: nothing moves before the next frame");
        frame(&mut cx, t0 + Duration::from_millis(30));
        let early = offset(&window, &mut cx);
        frame(&mut cx, t0 + Duration::from_millis(70));
        let later = offset(&window, &mut cx);
        assert!(-106. < later && later < early && early < -53., "on its way: {early}, then {later}");
        frame(&mut cx, t0 + wheel::GLIDE);
        assert!((offset(&window, &mut cx) + 106.).abs() < 1e-3, "in place: {}", offset(&window, &mut cx));
        assert!(!wheel::gliding(), "and it asks for no more frames");

        // A notch on its way takes the next one from where it is.
        let t1 = t0 + Duration::from_secs(1);
        wheel::set_now(t1);
        wheel(&mut cx, -3.);
        frame(&mut cx, t1 + Duration::from_millis(40));
        let mid = offset(&window, &mut cx);
        wheel::set_now(t1 + Duration::from_millis(40));
        wheel(&mut cx, -3.);
        frame(&mut cx, t1 + Duration::from_millis(60));
        assert!(offset(&window, &mut cx) < mid, "it goes on");
        frame(&mut cx, t1 + Duration::from_millis(40) + wheel::GLIDE);
        assert!((offset(&window, &mut cx) + 212.).abs() < 1e-3, "both notches' way: {}", offset(&window, &mut cx));

        crate::zoom::set_wheel_lines(None);
        cx.simulate_event(ScrollEvent {
            position: point(px(800.), px(500.)),
            delta: ScrollDelta::Pixels(point(px(0.), px(-20.))),
            ..Default::default()
        });
        assert!((offset(&window, &mut cx) + 232.).abs() < 1e-3, "a touchpad's pixels go through as they come");
        assert!(!wheel::gliding());

        // A high-resolution wheel spun: an eighth of a notch every 8 ms, each moving at once by its own share.
        let t2 = t1 + Duration::from_secs(1);
        let before = offset(&window, &mut cx);
        let mut was = before;
        for i in 0..20 {
            wheel::set_now(t2 + Duration::from_millis(8 * i));
            wheel(&mut cx, -3. / 8.);
            let now = offset(&window, &mut cx);
            assert!((was - now - 53. / 8.).abs() < 1e-3, "step {i}: {was} to {now}");
            assert!(!wheel::gliding(), "step {i}");
            was = now;
        }
        assert!((before - was - 20. * 53. / 8.).abs() < 1e-2, "the eighths' sum: {before} to {was}");
        // A fast spin's whole notch in one scroll is still the same wheel's.
        wheel::set_now(t2 + Duration::from_millis(500));
        wheel(&mut cx, -3.);
        assert!((was - offset(&window, &mut cx) - 53.).abs() < 1e-3 && !wheel::gliding(), "at once");
        // Once it has rested, a stepped wheel's notch glides again.
        let t3 = t2 + Duration::from_millis(500) + Duration::from_secs(1);
        let rested = offset(&window, &mut cx);
        wheel::set_now(t3);
        wheel(&mut cx, -3.);
        assert_eq!(offset(&window, &mut cx), rested);
        assert!(wheel::gliding(), "gliding again");
        frame(&mut cx, t3 + wheel::GLIDE);
        assert!((rested - offset(&window, &mut cx) - 53.).abs() < 1e-3);
    }

    #[gpui::test]
    fn a_sideways_wheel_never_scrolls_the_graph_down(cx: &mut TestAppContext) {
        let (window, mut cx, _runtime) = with_rows(cx, 1000);
        cx.run_until_parked();
        let offset = |window: &WindowHandle<GitVolt>, cx: &mut VisualTestContext| {
            window.read_with(cx, |v, _| v.tabs[0].list.0.borrow().base_handle.offset()).unwrap()
        };
        cx.simulate_event(ScrollEvent {
            position: point(px(800.), px(500.)),
            delta: ScrollDelta::Pixels(point(px(-120.), px(0.))),
            ..Default::default()
        });
        cx.run_until_parked();
        assert_eq!(
            offset(&window, &mut cx).y,
            px(0.),
            "the columns fit: nothing to scroll sideways, and not down either"
        );
    }

    #[gpui::test]
    fn tab_in_a_dialog_over_the_app_cycles_inside_it(cx: &mut TestAppContext) {
        use crate::ui::modal::{PromptAnswer, PromptRequest, prompt};
        let (_window, mut cx, _runtime) = with_rows(cx, 1);
        cx.run_until_parked();
        let got: Rc<std::cell::RefCell<Vec<Option<PromptAnswer>>>> = Rc::default();
        let log = got.clone();
        cx.update(|window, cx| {
            let req = PromptRequest {
                title: "New".into(),
                label: "Name".into(),
                initial: "a".into(),
                confirm_label: "Make".into(),
                checkbox: Some(("Check out".into(), true)),
                ..Default::default()
            };
            prompt(req, move |a, _, _| log.borrow_mut().push(a), window, cx);
        });
        cx.run_until_parked();
        // The field, the checkbox, Cancel, Make, and round to the field and its checkbox again: none behind it.
        cx.simulate_keystrokes("tab tab tab tab tab");
        crate::ui::controls::press_space(&mut cx);
        cx.simulate_keystrokes("shift-tab shift-tab shift-tab shift-tab shift-tab tab secondary-enter");
        cx.run_until_parked();
        assert_eq!(*got.borrow(), [Some(PromptAnswer { value: "a".into(), checked: false })]);
    }

    #[gpui::test]
    fn ctrl_w_closes_the_tab(cx: &mut TestAppContext) {
        let (window, mut cx, _runtime) = with_rows(cx, 1);
        cx.run_until_parked();
        cx.simulate_keystrokes("secondary-w");
        let shown = window.read_with(&cx, |v, _| v.tabs.iter().map(Tab::is_open_tab).collect::<Vec<_>>()).unwrap();
        assert_eq!(shown, [true], "with no tab open, the Open Repository screen");
    }

    #[gpui::test]
    fn down_on_the_last_row_of_a_truncated_graph_reaches_load_older_commits(cx: &mut TestAppContext) {
        let (window, mut cx, _runtime) = with_rows(cx, 5);
        window
            .update(&mut cx, |v, _, cx| {
                std::rc::Rc::get_mut(v.tabs[0].graph.as_mut().unwrap()).unwrap().truncated = true;
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        let older = |cx: &mut VisualTestContext| window.read_with(cx, |v, _| v.tabs[0].older_focus).unwrap();
        cx.simulate_click(point(px(1100.), px(ROWS_TOP + crate::metrics::row_h() * 3.5)), Modifiers::none());
        cx.simulate_keystrokes("down");
        assert_eq!((selected(&window, &mut cx), older(&mut cx)), (Some(4), false));
        cx.simulate_keystrokes("down");
        assert_eq!((selected(&window, &mut cx), older(&mut cx)), (Some(4), true), "the last row's ↓: the button");
        cx.simulate_keystrokes("down");
        assert!(older(&mut cx), "nothing past it");
        cx.simulate_keystrokes("up");
        assert_eq!((selected(&window, &mut cx), older(&mut cx)), (Some(4), false), "↑: the rows, as they were");
    }

    #[gpui::test]
    fn load_older_steps_by_the_commit_limit_setting(cx: &mut TestAppContext) {
        let (window, mut cx, _runtime) = with_rows(cx, 5);
        let limits = window
            .update(&mut cx, |v, _, cx| {
                let repo = v.tabs[0].id;
                let before = v.graph_limit(repo);
                v.settings = serde_json::json!({ "commitLimit": 300 });
                let setting = v.graph_limit(repo);
                v.load_older(repo, cx);
                let once = v.graph_limit(repo);
                v.load_older(repo, cx);
                (before, setting, once, v.graph_limit(repo))
            })
            .unwrap();
        assert_eq!(limits, (2000, 300, 600, 900), "the setting, then a step of it per Load older");
    }

    #[gpui::test]
    fn a_write_watches_head_until_it_succeeds_and_a_failure_drops_it(cx: &mut TestAppContext) {
        let (window, mut cx, _runtime) = with_rows(cx, 5);
        let watch = |cx: &mut VisualTestContext| {
            window.read_with(cx, |v, _| v.tabs[0].head_watch.as_ref().map(|w| w.done)).unwrap()
        };
        let send = |cx: &mut VisualTestContext| {
            window
                .update(cx, |v, _, cx| {
                    let ctx = v.write_ctx().unwrap();
                    v.write(crate::write::Write::new(&ctx, |_| serde_json::json!({})), cx);
                })
                .unwrap()
        };
        send(&mut cx);
        assert_eq!(watch(&mut cx), Some(false), "running: no graph reveals yet");
        window.update(&mut cx, |v, _, cx| v.answer_write(Ok(serde_json::json!({})), cx)).unwrap();
        assert_eq!(watch(&mut cx), Some(true), "done: the next graph that moved HEAD reveals it");
        send(&mut cx);
        window.update(&mut cx, |v, _, cx| v.answer_write(Err(gitvolt_core::error::GbError::other("no")), cx)).unwrap();
        assert_eq!(watch(&mut cx), None);
    }
}
