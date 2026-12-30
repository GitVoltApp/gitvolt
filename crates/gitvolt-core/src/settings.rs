//! App-wide settings and per-profile state: JSON files under the config
//! dir, written atomically (temp file, fsync, rename), debounced 500 ms, each with a schema
//! version. An unreadable or newer-version file is set aside (renamed), never overwritten.
//!
//! View preferences that must apply before the first paint (zoom, density, diff mode and its
//! toggles, the last opener, file-list prefs, the details split) stay in the UI's localStorage
//! behind seams, so `AppSettings` has no fields for them. The editors' display
//! settings (font, tab width, whitespace, minimap, sticky scroll) are here: no editor shows before
//! the settings load. The UI moved sticky scroll here from its localStorage once.
//!
//! Host-type overrides are per profile, keyed by host.

use crate::error::{GbError, GbErrorKind};
use crate::random::random_hex;
use crate::remotes::HostKind;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use ts_rs::TS;

/// 2: "Push tags with branches" is turned on once for files written before it defaulted to on.
pub const SETTINGS_VERSION: u32 = 2;
pub const PROFILE_VERSION: u32 = 1;
pub const DEFAULT_PROFILE_ID: &str = "default";
pub const MAX_CLOSED_TABS: usize = 20;
pub const MAX_RECENT: usize = 50;
pub const SAVE_DEBOUNCE: Duration = Duration::from_millis(500);
/// Retries of a failed flush before it waits for the next change.
pub const MAX_SAVE_RETRIES: u32 = 5;
const MAX_RETRY_DELAY: Duration = Duration::from_secs(30);

/// 1 s, 2 s, 4 s, … up to `MAX_RETRY_DELAY`.
fn retry_delay(attempt: u32) -> Duration {
    Duration::from_secs(1u64 << attempt.min(16)).min(MAX_RETRY_DELAY)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum DateFormat {
    /// `2026-09-26 @ 3:14 PM`
    #[default]
    Ymd12h,
    /// `2026-09-26 15:14`
    Ymd24h,
    /// `26/09/2026 15:14`
    Dmy24h,
    /// `26.09.2026 15:14`, as German writes it
    DmyDot24h,
    /// `09/26/2026 3:14 PM`
    Mdy12h,
}

/// Which of a commit's times the graph's Date column shows. The commit time by default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum DateColumnTime {
    #[default]
    Commit,
    Author,
}

/// Which commits the graph's Pipeline status column asks the repository's forge about: commits a remote has only, and
/// only those on screen. `Off`: no column, and no request.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum PipelineColumn {
    Off,
    /// The tips of local and remote branches, and open MRs'/PRs' heads.
    #[default]
    BranchTips,
    /// Every commit (on Forgejo, which has a request per commit, the tips still).
    All,
}

/// `AppSettings::column_order`. Whatever the file holds is read for the names in it: a damaged one never costs the other
/// settings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ColumnNames(pub Vec<String>);

impl<'de> Deserialize<'de> for ColumnNames {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let serde_json::Value::Array(names) = serde_json::Value::deserialize(d)? else { return Ok(Self::default()) };
        Ok(Self(names.into_iter().filter_map(|n| n.as_str().map(str::to_string)).collect()))
    }
}

/// What the toolbar's Fetch/Pull button runs. Fetch All by default: the least
/// surprising. Within pull, ff-only is the preferred mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum SyncButtonMode {
    #[default]
    FetchAll,
    PullFfOrMerge,
    PullFfOnly,
    PullRebase,
}

/// Settings › Diffs and editors › "Show whitespace": Monaco's `renderWhitespace`. None by default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum EditorWhitespace {
    #[default]
    None,
    /// All but single spaces between words.
    Boundary,
    /// Only within the selected text.
    Selection,
    /// Only after a line's last other character; a blank line's all.
    Trailing,
    All,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", default)]
#[ts(export)]
pub struct AppSettings {
    pub version: u32,
    pub active_profile: String,
    /// Theme id.
    pub theme: String,
    /// Off by default. On: the system's light or dark mode picks `light_theme` or `dark_theme`, and `theme` waits
    /// until it's off again.
    pub theme_follows_system: bool,
    /// Theme id, shown while following the system in light mode.
    pub light_theme: String,
    /// Theme id, shown while following the system in dark mode.
    pub dark_theme: String,
    /// The editors' text size in px (Settings › Diffs and editors; the UI clamps it to 8-32).
    pub editor_font_size: u16,
    /// The editors' font: one family's name (the picker's; the UI adds the default's fallbacks
    /// after it) or a CSS font-family list; empty: the bundled JetBrains Mono and its fallbacks.
    pub editor_font_family: String,
    pub editor_font_ligatures: bool,
    /// px; 0: automatic (Monaco's, from the font size).
    pub editor_line_height: u16,
    /// How wide a tab character shows, in columns (the UI clamps it to 1-16). Display only: it
    /// never changes what a file holds.
    pub editor_tab_size: u16,
    pub editor_whitespace: EditorWhitespace,
    pub editor_minimap: bool,
    /// On by default. With no language service its scopes come from indentation, a lone `{`'s
    /// block from the line above that declares it.
    pub editor_sticky_scroll: bool,
    /// Rendered Markdown's prose (Settings › Appearance › Fonts): one family's name (the UI adds the
    /// UI font's stack after it) or a CSS font-family list; empty: the UI font.
    pub reading_font_family: String,
    /// Its size in px in the Markdown view and the rendered diff (the UI clamps it to 8-32); MR/PR
    /// descriptions and comments are 1 px smaller.
    pub reading_font_size: u16,
    /// A multiple of the reading size (the UI clamps it to 1.2-2.4).
    pub reading_line_height: f64,
    /// The Markdown view's and the rendered diff's longest line, in `ch`; 0: none (their own
    /// 880 px column).
    pub reading_line_width: u16,
    /// The app's own text: one family's name (the UI adds the platform UI font's stack after it) or
    /// a CSS font-family list; empty: the platform's UI font.
    pub ui_font_family: String,
    /// Background fetch period in seconds; 0 turns background fetch off.
    pub fetch_interval_secs: u32,
    pub prune: bool,
    /// Commits loaded per graph (`snapshot::DEFAULT_COMMIT_LIMIT` by default).
    pub commit_limit: u32,
    /// A repository on a remote agent's machine: the previews (images, PDFs, videos, sounds, fonts) larger than this
    /// many KB wait for a click ("Load (2.3 MB)") rather than coming over the connection by themselves. The native
    /// app's alone: the web UI opens no remote repository.
    pub remote_preview_kb: u32,
    /// "Remote repositories": off by default. Turned on by "Download and enable" (Open repository's Remote box,
    /// Settings › Remote repositories), once GitVolt's agents are downloaded; until then nothing about remotes is
    /// downloaded, and the Remote box explains the feature instead of its form. The native app's alone.
    pub remote_repositories: bool,
    pub date_format: DateFormat,
    /// Show dates as "5 minutes ago"; the exact format shows on hover.
    pub relative_dates: bool,
    /// The graph's Date column: the commit time or the author time.
    pub date_column_time: DateColumnTime,
    pub pipeline_column: PipelineColumn,
    /// The graph's columns, left to right, in every repository: `labels`, `graph`, `message`, `author`, `date`,
    /// `pipeline`, `sha`; empty: that order, the default. The UI makes sense of a damaged list (a name it doesn't know,
    /// one missing or twice).
    #[ts(type = "Array<string>")]
    pub column_order: ColumnNames,
    pub gravatar: bool,
    /// Writes `debug`-level lines to the log file.
    pub debug_logging: bool,
    /// The toolbar Fetch/Pull button's default operation.
    pub sync_button: SyncButtonMode,
    /// "Push tags with branches": every push adds `--follow-tags`, sending the
    /// annotated tags on the pushed commits that the remote lacks. On by default (a release's
    /// annotated tag goes out with its commit).
    pub push_follow_tags: bool,
    /// "Load avatars from your forge accounts": the forges first, then
    /// Gravatar (its own setting), then initials.
    pub forge_avatars: bool,
    /// "Check for updates automatically": the GitHub releases, at startup and once a day.
    pub update_check: bool,
    /// "Include pre-releases" in the update check (a pre-release build always sees them).
    pub update_prereleases: bool,
    /// Title bar › System (Settings › Appearance): the window manager's decorations instead of
    /// GitVolt's own title bar. Read when the window is built, so a change applies after a
    /// restart. GitVolt has its own title bar on Linux (in a Wayland session), Windows and macOS.
    pub system_title_bar: bool,
    /// Title bar › Combined (Settings › Appearance), compact mode: no title bar row, the tab bar
    /// is the title bar (the window buttons, or macOS's traffic lights, in it), the same on every
    /// platform.
    /// Only under GitVolt's own title bar (not with `system_title_bar`, which wins, nor in an X11
    /// session). Read when the window is built, so a change applies after a restart.
    pub compact_title_bar: bool,
    /// "Smooth scrolling" (Settings › Appearance): a mouse wheel's notch glides to its place
    /// instead of jumping there. Off by default; a touchpad's scrolling is the same either way.
    pub smooth_scrolling: bool,
    /// How an Arch install updates, once the update dialog asked; `None` until then.
    pub update_arch_method: Option<crate::updates::install::ArchMethod>,
    /// The GitVolt version that last ran (`X.Y.Z`, as `app_info` reports it): a newer one at
    /// startup puts "Updated to GitVolt …" in the notification bell. `None` until a version that
    /// knows this setting ran (a first install, or settings from before it).
    pub last_run_version: Option<String>,
    /// Per-theme lane colour overrides: theme id → lane index → `#rrggbb`, or null for
    /// the theme's own colour. The UI validates the entries; an invalid one shows the theme's.
    #[ts(type = "Record<string, (string | null)[]>")]
    pub graph_color_overrides: BTreeMap<String, Vec<Option<String>>>,
    /// The themes the user made; the UI moves `graph_color_overrides` into these once.
    pub custom_themes: Vec<CustomTheme>,
    /// The main window's last normal geometry. Owned by the app shell, not the UI: it's
    /// left out of the TypeScript bindings, and `save_settings` keeps the store's own value
    /// whatever the UI sends back. Absent in files written before it existed.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(skip)]
    pub window: Option<WindowGeometry>,
    // --- branch presets ---
    /// The presets available in all repositories, in list (and cycle) order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub branch_presets: Vec<gitvolt_graph::BranchPreset>,
    /// The built-in presets' order and cycle ticks.
    pub builtin_presets: Vec<gitvolt_graph::PresetSlot>,
    /// Graph › "Open collapsed commits on hover".
    pub collapse_hover_open: bool,
    /// Graph › "Collapsed branches".
    pub collapse_placement: gitvolt_graph::CollapsePlacement,
    // --- end branch presets ---
}

/// All, All collapsed and Mine, each in the cycle.
fn default_builtin_presets() -> Vec<gitvolt_graph::PresetSlot> {
    ["all", "all-collapsed", "mine"]
        .into_iter()
        .map(|id| gitvolt_graph::PresetSlot { id: id.into(), in_cycle: true })
        .collect()
}

/// A theme the user made (Settings › Theme): a built-in base plus the colours they set.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", default)]
#[ts(export)]
pub struct CustomTheme {
    /// `custom-<8 hex>`; `AppSettings.theme` names it when it's the current theme.
    pub id: String,
    pub name: String,
    /// The built-in theme it was made from (its kind, editor theme and unset colours).
    pub base: String,
    /// Colour token → CSS colour, only the tokens the user set. The UI validates them.
    pub colors: BTreeMap<String, String>,
    /// The ten lane colours (`#rrggbb`); empty: the base theme's.
    pub graph: Vec<String>,
}

/// Where the main window was, in logical (DPI-independent) pixels: its last normal (not
/// maximized, not minimized) rect, whether it was maximized on top of that, and the monitor it
/// was on. `x`/`y` are the outer (frame) position and are absent where the platform doesn't
/// report one (Wayland); `width`/`height` are the inner (content) size.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WindowGeometry {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub x: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub y: Option<f64>,
    pub width: f64,
    pub height: f64,
    pub maximized: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub monitor: Option<MonitorIdentity>,
}

/// A monitor as the window saw it: its name (connector, maker, model) and its logical rect.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MonitorIdentity {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            version: SETTINGS_VERSION,
            active_profile: DEFAULT_PROFILE_ID.into(),
            theme: "default-dark".into(),
            theme_follows_system: false,
            light_theme: "light".into(),
            dark_theme: "default-dark".into(),
            editor_font_size: 13,
            editor_font_family: String::new(),
            editor_font_ligatures: false,
            editor_line_height: 0,
            editor_tab_size: 4,
            editor_whitespace: EditorWhitespace::None,
            editor_minimap: true,
            editor_sticky_scroll: true,
            reading_font_family: String::new(),
            reading_font_size: 13,
            reading_line_height: 1.55,
            reading_line_width: 0,
            ui_font_family: String::new(),
            fetch_interval_secs: 60,
            prune: true,
            commit_limit: 2000,
            remote_preview_kb: 500,
            remote_repositories: false,
            date_format: DateFormat::Ymd12h,
            relative_dates: false,
            date_column_time: DateColumnTime::Commit,
            pipeline_column: PipelineColumn::BranchTips,
            column_order: ColumnNames::default(),
            gravatar: true,
            debug_logging: false,
            sync_button: SyncButtonMode::FetchAll,
            push_follow_tags: true,
            forge_avatars: true,
            update_check: true,
            update_prereleases: false,
            system_title_bar: false,
            compact_title_bar: false,
            smooth_scrolling: false,
            update_arch_method: None,
            last_run_version: None,
            graph_color_overrides: BTreeMap::new(),
            custom_themes: Vec::new(),
            window: None,
            // --- branch presets ---
            branch_presets: Vec::new(),
            builtin_presets: default_builtin_presets(),
            collapse_hover_open: true,
            collapse_placement: gitvolt_graph::CollapsePlacement::KeepDateOrder,
            // --- end branch presets ---
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum TabKind {
    #[default]
    Repo,
    /// The Open Repository screen.
    Open,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", default)]
#[ts(export)]
pub struct TabState {
    pub id: String,
    pub kind: TabKind,
    /// Canonical repo path (`RepoSummary.path`); `None` for Open tabs.
    pub path: Option<String>,
    /// Display alias (tab "Rename").
    pub alias: Option<String>,
    /// The tab's active worktree; `None`: the repository's main worktree. A
    /// profile saved before worktree tabs has none, and `path` may be a linked worktree's: opening the tab
    /// rewrites it to the repository's path and this worktree. Optional in TypeScript too: a tab
    /// made before then has none.
    #[ts(optional = nullable)]
    pub worktree: Option<String>,
    /// For a repository on another machine, how it's reached and its path there. The tab is then an Open one with no
    /// `path`, so that nothing (a version before this field too) takes it for a repository of this machine.
    #[ts(optional = nullable)]
    pub remote: Option<RemoteConnection>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", default)]
#[ts(export)]
pub struct ClosedTab {
    pub path: String,
    pub alias: Option<String>,
    pub index: u32,
}

/// A group of tabs in the tab strip (Firefox-style). Its tabs stay next to each other, in the
/// strip's order (`tabs` mirrors it); collapsed, the strip shows only its chip (and the active tab,
/// when it's one of them).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", default)]
#[ts(export)]
pub struct TabGroup {
    pub id: String,
    /// Empty: unnamed (the chip shows only its colour).
    pub name: String,
    /// A palette colour's name (`blue`, `purple`, …): the UI maps it to the theme's colour.
    pub color: String,
    pub collapsed: bool,
    /// Member tab ids, in strip order.
    pub tabs: Vec<String>,
}

/// One tab of a saved group: the repo (and worktree) it showed.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", default)]
#[ts(export)]
pub struct SavedTab {
    pub path: String,
    pub alias: Option<String>,
    pub worktree: Option<String>,
    /// How its machine is reached, for a repository on another one: `path` and `worktree` are paths there.
    #[ts(optional = nullable)]
    pub remote: Option<RemoteConnection>,
}

/// A group closed with "Save and close group", listed in the tab bar's Saved groups menu to reopen.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", default)]
#[ts(export)]
pub struct SavedTabGroup {
    pub id: String,
    pub name: String,
    pub color: String,
    pub tabs: Vec<SavedTab>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", default)]
#[ts(export)]
pub struct RecentRepo {
    pub path: String,
    pub name: String,
    pub pinned: bool,
    /// Unix seconds.
    #[ts(type = "number")]
    pub opened_at: i64,
}

/// A repository in one of the Open Repository screen's groups, kept apart from `recent`: one dropped from there stays in its groups.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", default)]
#[ts(export)]
pub struct GroupedRepo {
    pub path: String,
    pub name: String,
}

/// One of the Open Repository screen's groups of repositories: a folder of its own, not one on disk. A repository can be in
/// several, and a group in another, however deep.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", default)]
#[ts(export)]
pub struct RepoGroup {
    pub id: String,
    pub name: String,
    /// A palette colour's name, as `TabGroup::color`.
    pub color: String,
    /// The group it's in; `None`: the top level. The list is flat, so no nesting meets the JSON reader's depth limit.
    pub parent: Option<String>,
    pub repos: Vec<GroupedRepo>,
}

/// How the remote form reaches another machine (docs/decisions/remote-agent.md).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum RemoteTransport {
    /// The system's `ssh`.
    #[default]
    Ssh,
    /// `docker exec -i`.
    Docker,
    /// `podman exec -i`.
    Podman,
}

/// A repository opened on another machine through the remote form: how it was reached and the agent's options there,
/// kept per profile. Never a password or a key: ssh's own config and agent keep those.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", default)]
#[ts(export)]
pub struct RemoteConnection {
    pub transport: RemoteTransport,
    /// The SSH host (an ssh-config alias, `user@host:port`), or the container's name.
    pub target: String,
    /// A container's user (`docker exec -u`); none for SSH, or the image's own.
    pub user: Option<String>,
    /// The repository's path on that machine.
    pub path: String,
    /// The agent's folder there: `tmp` (`/tmp/gitvolt-<uid>`), `runtime` (`$XDG_RUNTIME_DIR`), `cache`
    /// (`~/.cache/gitvolt-agent`, when the temp folder can't run programs) or an absolute path the user named.
    pub folder: String,
    /// Keep the agent there after disconnecting: the next connection skips the upload.
    pub keep: bool,
    /// Unix seconds.
    #[ts(type = "number")]
    pub opened_at: i64,
}

/// The default external editor: one of the openers, by the id
/// `listOpeners` gives it (`vscode`, `jetbrains-phpstorm`, …), or a custom command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[ts(export)]
pub enum EditorChoice {
    Opener {
        id: String,
    },
    /// A command template with `{file}`, `{line}` and `{repo}`.
    Custom {
        template: String,
    },
}

/// Pinned trunk per repo. Absent means `auto` (the default trunk).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[ts(export)]
pub enum PinSetting {
    Auto,
    Off,
    Ref { name: String },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum SortMode {
    #[default]
    Tree,
    Recent,
}

/// Mirrors `ColumnPrefs` in `ui/src/graph/columns.ts` (graph `None` = fit the lanes).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", default)]
#[ts(export)]
pub struct ColumnPrefsDto {
    pub labels: u32,
    pub graph: Option<u32>,
    pub author: u32,
    pub date: u32,
    pub sha: u32,
    /// The Message column's dragged width; `None` = it fills the table (the default until dragged).
    pub message: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", default)]
#[ts(export)]
pub struct RepoSettings {
    pub pin: Option<PinSetting>,
    pub columns: Option<ColumnPrefsDto>,
    /// Hidden graph columns: `labels` | `author` | `date` | `sha`.
    pub hidden_columns: Vec<String>,
    /// Sidebar section id → sort mode.
    pub sidebar_sort: BTreeMap<String, SortMode>,
    /// Collapsed sidebar sections (`section:<id>`) and folders (`<sectionId>:<folder/path>`).
    pub collapsed: Vec<String>,
    /// Overrides the profile's editor for this repo.
    pub editor: Option<EditorChoice>,
    /// The sidebar MR/PR section's filter; `None` is All.
    pub mr_filter: Option<crate::forge::MrFilter>,
    /// The remote whose forge project the repo's MRs/PRs target; `None` picks automatically.
    pub forge_target_remote: Option<String>,
    /// The forge account (its `ForgeAccount::id`, which names its host) this repository's remotes
    /// on that host use; `None`, or an account since removed: the host's default (its first).
    /// Lets private and work repositories use different accounts on one forge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub forge_account: Option<String>,
    /// How the merge panel last brought an MR's branch up to date (its split button's default);
    /// `None`: the forge's default.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub branch_update: Option<crate::forge::BranchUpdate>,
    /// The commit panel's "committing to main in your fork" notice was dismissed for this repo.
    pub fork_trunk_notice_dismissed: bool,
    // --- branch presets ---
    /// The current branch preset's id; `None`: `"all"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub branch_preset: Option<String>,
    /// This repository's own presets, in list (and cycle) order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub branch_presets: Vec<gitvolt_graph::BranchPreset>,
    /// The repository's Custom preset (id `"custom"`), made by the first hide on a built-in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub custom_preset: Option<gitvolt_graph::BranchPreset>,
    /// Branches hidden or shown by hand, by preset id.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub branch_picks: BTreeMap<String, gitvolt_graph::BranchPicks>,
    /// Extra trunk branches (globs), beside the pinned trunk.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trunk_patterns: Vec<String>,
    // --- end branch presets ---
}

/// One file-colours scope ordered glob patterns that share a tint.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", default)]
#[ts(export)]
pub struct FileScope {
    pub id: String,
    pub name: String,
    /// A preset name or `#rrggbb`.
    pub tint: String,
    pub patterns: Vec<String>,
    pub start_collapsed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", default)]
#[ts(export)]
pub struct Profile {
    pub version: u32,
    pub id: String,
    pub name: String,
    pub color: String,
    pub tabs: Vec<TabState>,
    pub active_tab: Option<String>,
    /// The tab strip's groups; a profile saved before them has none.
    pub tab_groups: Vec<TabGroup>,
    /// Groups closed with "Save and close group", oldest first.
    pub saved_groups: Vec<SavedTabGroup>,
    /// Oldest first; Ctrl+Shift+T pops the last.
    pub closed_tabs: Vec<ClosedTab>,
    /// Newest first.
    pub recent: Vec<RecentRepo>,
    /// The Open Repository screen's groups of repositories, in the order they were made (the screen sorts them by name).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repo_groups: Vec<RepoGroup>,
    /// Those open in the tree of them, by id.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_repo_groups: Vec<String>,
    /// Repositories opened on other machines through the remote form, newest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remote_connections: Vec<RemoteConnection>,
    /// Per remote machine (its connection's key, `ssh://ada@build-01`): the forge projects (`host/path`, the host in
    /// lower case) the user agreed to use their forge accounts for. A remote repository's remotes are its agent's
    /// word, so the forge is asked nothing about one until the user says yes (docs/decisions/remote-agent.md).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub remote_forge_projects: BTreeMap<String, Vec<String>>,
    pub repos_folder: Option<String>,
    /// The folders "Your repos" scans, merged. `None` = never set (see `migrate_repos_folders`).
    pub repos_folders: Option<Vec<String>>,
    pub editor: Option<EditorChoice>,
    /// Added to every git command as `-c include.path=<path>`.
    pub extra_gitconfig: Option<String>,
    /// Host → forge type override.
    pub host_overrides: BTreeMap<String, HostKind>,
    pub sidebar_width: u32,
    pub sidebar_narrow: bool,
    /// Sidebar panel id → its height in px when last resized (the weights the expanded panels share).
    pub sidebar_panels: BTreeMap<String, u32>,
    /// The details panel's width; `None` is the UI's default.
    pub right_panel_width: Option<u32>,
    /// The left flyout's width; `None` is the UI's default.
    pub flyout_width: Option<u32>,
    /// Keyed by canonical repo path.
    pub repos: BTreeMap<String, RepoSettings>,
    /// File colours: each repository's scopes, in order, keyed by its canonical common git dir.
    pub file_colours: BTreeMap<String, Vec<FileScope>>,
    /// Forge accounts: host, kind, user, where the token is (never the token).
    /// Owned by the store (`set_forge_accounts`): left out of the TypeScript bindings, and
    /// `save_profile` keeps the store's copy whatever the UI sends, as `AppSettings.window`.
    #[ts(skip)]
    pub forge_accounts: Vec<crate::forge::accounts::ForgeAccount>,
    // --- network ---
    /// Settings › Network: GitVolt's own HTTPS (forge APIs, avatars, update checks) verifies
    /// certificates with the system's trust store; off: with the roots bundled with GitVolt.
    pub system_certificates: bool,
    /// A PEM file of CA certificates trusted besides, either way.
    pub extra_ca_file: Option<String>,
    pub proxy_mode: crate::network::ProxyMode,
    /// The manual proxy's URL, never with a password (`proxy_password`; `save_profile` drops one).
    pub proxy_url: Option<String>,
    /// Hosts the manual proxy isn't used for, comma-separated as `NO_PROXY`.
    pub proxy_bypass: Option<String>,
    /// Where the manual proxy's password is, when one is saved (the token store). Owned by the
    /// store (`set_proxy_password`): `save_profile` keeps its own, as `forge_accounts`.
    pub proxy_password: Option<crate::forge::TokenStorage>,
    // --- end network ---
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            version: PROFILE_VERSION,
            id: String::new(),
            name: String::new(),
            color: "#4d88ff".into(),
            tabs: Vec::new(),
            active_tab: None,
            tab_groups: Vec::new(),
            saved_groups: Vec::new(),
            closed_tabs: Vec::new(),
            recent: Vec::new(),
            repo_groups: Vec::new(),
            open_repo_groups: Vec::new(),
            remote_connections: Vec::new(),
            remote_forge_projects: BTreeMap::new(),
            repos_folder: None,
            repos_folders: None,
            editor: None,
            extra_gitconfig: None,
            host_overrides: BTreeMap::new(),
            sidebar_width: 240,
            sidebar_narrow: false,
            sidebar_panels: BTreeMap::new(),
            right_panel_width: None,
            flyout_width: None,
            repos: BTreeMap::new(),
            file_colours: BTreeMap::new(),
            forge_accounts: Vec::new(),
            system_certificates: true,
            extra_ca_file: None,
            proxy_mode: crate::network::ProxyMode::Environment,
            proxy_url: None,
            proxy_bypass: None,
            proxy_password: None,
        }
    }
}

impl Profile {
    /// A profile that never chose "Your repos" folders gets its default clone folder, else the
    /// suggested `<home>/repos` when it exists. An explicit (even empty) list is left alone.
    pub fn migrate_repos_folders(&mut self, home: Option<&std::path::Path>) {
        if self.repos_folders.is_none() {
            let first = self.repos_folder.clone().or_else(|| crate::scan::suggest_repos_folder(home));
            self.repos_folders = Some(first.into_iter().collect());
        }
    }

    pub fn new(id: &str, name: &str, color: &str) -> Self {
        Self { id: id.into(), name: name.into(), color: color.into(), ..Default::default() }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ProfileMeta {
    pub id: String,
    pub name: String,
    pub color: String,
}

impl From<&Profile> for ProfileMeta {
    fn from(p: &Profile) -> Self {
        Self { id: p.id.clone(), name: p.name.clone(), color: p.color.clone() }
    }
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct StatePayload {
    pub settings: AppSettings,
    pub profile: Profile,
    pub profiles: Vec<ProfileMeta>,
}

#[derive(Default)]
struct Inner {
    settings: AppSettings,
    profiles: BTreeMap<String, Profile>,
    dirty_settings: bool,
    dirty_profiles: BTreeSet<String>,
    deleted: BTreeSet<String>,
    flush_scheduled: bool,
    /// `settings.json` exists but couldn't be read (EACCES, EIO): never written this session.
    settings_locked: bool,
    /// Profiles whose `profile.json` exists but couldn't be read: never written or removed.
    locked_profiles: BTreeSet<String>,
}

impl Inner {
    fn fresh() -> Self {
        let mut inner = Inner { dirty_settings: true, ..Default::default() };
        inner.ensure_default();
        inner
    }

    fn ensure_default(&mut self) {
        if self.profiles.is_empty() {
            self.profiles.insert(DEFAULT_PROFILE_ID.into(), Profile::new(DEFAULT_PROFILE_ID, "Default", "#4d88ff"));
            self.dirty_profiles.insert(DEFAULT_PROFILE_ID.into());
        }
        if !self.profiles.contains_key(&self.settings.active_profile) {
            self.settings.active_profile = self.profiles.keys().next().cloned().expect("at least one profile");
            self.dirty_settings = true;
        }
    }

    fn state(&self) -> StatePayload {
        StatePayload {
            settings: self.settings.clone(),
            profile: self.profiles[&self.settings.active_profile].clone(),
            profiles: self.profiles.values().map(ProfileMeta::from).collect(),
        }
    }
}

/// `SettingsStore::profile_accounts`.
pub struct ProfileAccounts {
    pub id: String,
    pub forge_accounts: Vec<crate::forge::accounts::ForgeAccount>,
}

pub struct SettingsStore {
    root: Option<PathBuf>,
    inner: Mutex<Inner>,
    /// Held for a whole flush (taking the dirty state and writing it), so two flushes (the
    /// debounce task and the exit flush) never interleave their writes or land out of order.
    writing: Mutex<()>,
    /// Failed flushes in a row (0 once one succeeds).
    save_failures: AtomicU32,
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Renames an unusable file to `<name>.<tag>-<unix>` so the user's data is never lost.
fn set_aside(path: &Path, tag: &str) {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let dest = path.with_file_name(format!("{name}.{tag}-{}", now_secs()));
    match std::fs::rename(path, &dest) {
        Ok(()) => tracing::warn!("set aside unusable settings file {} as {}", path.display(), dest.display()),
        Err(e) => tracing::warn!("could not set aside {}: {e}", path.display()),
    }
}

/// What reading one settings file found.
enum Loaded<T> {
    Found(T),
    /// No file, or an unusable one that was set aside: defaults, and the file is ours to write.
    Absent,
    /// The file exists but couldn't be read (EACCES, EIO, …): defaults, and it's left alone.
    Unreadable,
}

fn load_json<T: DeserializeOwned>(path: &Path, supported: u32) -> Loaded<T> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Loaded::Absent,
        Err(e) => {
            tracing::warn!(
                "cannot read {}: {e}; using defaults and leaving it untouched until restart",
                path.display()
            );
            return Loaded::Unreadable;
        }
    };
    let value: serde_json::Value = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(_) => {
            set_aside(path, "corrupt");
            return Loaded::Absent;
        }
    };
    let version = value.get("version").and_then(|v| v.as_u64()).unwrap_or(0);
    if version > u64::from(supported) {
        set_aside(path, &format!("v{version}"));
        return Loaded::Absent;
    }
    match serde_json::from_value(value) {
        Ok(v) => Loaded::Found(v),
        Err(_) => {
            set_aside(path, "corrupt");
            Loaded::Absent
        }
    }
}

fn write_atomic<T: Serialize>(path: &Path, value: &T) -> Result<(), GbError> {
    let dir = path.parent().ok_or_else(|| GbError::other("settings path has no parent"))?;
    std::fs::create_dir_all(dir)?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    // A unique name per write (pid + counter): two instances (or two stores) on one directory
    // never share a temp inode, so a rename always installs one writer's complete JSON.
    static SEQ: AtomicU32 = AtomicU32::new(0);
    let tmp = dir.join(format!(".{name}.{}.{}.tmp", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed)));
    let json = serde_json::to_vec_pretty(value).map_err(|e| GbError::other(format!("serialize settings: {e}")))?;
    let written = (|| -> Result<(), GbError> {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(&json)?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    })();
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    // The rename is durable only once the directory entry is.
    crate::platform::fs::sync_dir(dir)?;
    Ok(())
}

fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.trim().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out: String = out.trim_end_matches('-').chars().take(24).collect();
    if out.is_empty() { "profile".into() } else { out }
}

fn trim_profile(p: &mut Profile) {
    p.version = PROFILE_VERSION;
    if p.closed_tabs.len() > MAX_CLOSED_TABS {
        let excess = p.closed_tabs.len() - MAX_CLOSED_TABS;
        p.closed_tabs.drain(..excess);
    }
    if p.recent.len() > MAX_RECENT {
        let pinned: Vec<RecentRepo> = p.recent.iter().filter(|r| r.pinned).cloned().collect();
        let room = MAX_RECENT.saturating_sub(pinned.len());
        let mut kept: Vec<RecentRepo> = p.recent.iter().filter(|r| !r.pinned).take(room).cloned().collect();
        kept.extend(pinned);
        kept.sort_by_key(|r| std::cmp::Reverse(r.opened_at));
        p.recent = kept;
    }
    fix_group_parents(&mut p.repo_groups);
    let ids: std::collections::HashSet<&str> = p.repo_groups.iter().map(|g| g.id.as_str()).collect();
    p.open_repo_groups.retain(|id| ids.contains(id.as_str()));
}

/// A group whose parent is gone, or is itself inside the group (a file edited by hand), goes to the top level: every
/// group is reachable from there.
fn fix_group_parents(groups: &mut [RepoGroup]) {
    let parent_of = |groups: &[RepoGroup], id: &str| groups.iter().find(|g| g.id == id).and_then(|g| g.parent.clone());
    for i in 0..groups.len() {
        let missing = groups[i].parent.as_ref().is_some_and(|p| !groups.iter().any(|g| &g.id == p));
        // Up from it, at most once past every group: a chain that comes back to it is a loop.
        let mut at = groups[i].parent.clone();
        let mut looped = false;
        for _ in 0..groups.len() {
            let Some(id) = at else { break };
            looped = id == groups[i].id;
            if looped {
                break;
            }
            at = parent_of(groups, &id);
        }
        if missing || looped {
            groups[i].parent = None;
        }
    }
}

impl SettingsStore {
    fn with(root: Option<PathBuf>, inner: Inner) -> Arc<Self> {
        Arc::new(Self { root, inner: Mutex::new(inner), writing: Mutex::new(()), save_failures: AtomicU32::new(0) })
    }

    /// Never touches the disk (the default for `Api::new`).
    pub fn in_memory() -> Arc<Self> {
        Self::with(None, Inner::fresh())
    }

    pub fn open(root: impl Into<PathBuf>) -> Arc<Self> {
        let root = root.into();
        let mut inner = match load_json::<AppSettings>(&root.join("settings.json"), SETTINGS_VERSION) {
            Loaded::Found(mut settings) => {
                let migrate = settings.version < SETTINGS_VERSION;
                if migrate {
                    settings.push_follow_tags = true;
                    settings.version = SETTINGS_VERSION;
                }
                Inner { settings, dirty_settings: migrate, ..Default::default() }
            }
            Loaded::Absent => Inner { dirty_settings: true, ..Default::default() },
            Loaded::Unreadable => Inner { settings_locked: true, ..Default::default() },
        };
        if let Ok(dir) = std::fs::read_dir(root.join("profiles")) {
            for entry in dir.flatten() {
                // The directory name is the id; trust it over the file's content.
                let id = entry.file_name().to_string_lossy().into_owned();
                match load_json::<Profile>(&entry.path().join("profile.json"), PROFILE_VERSION) {
                    Loaded::Found(mut p) => {
                        p.id = id;
                        fix_group_parents(&mut p.repo_groups);
                        // A profile from 1.5.0 or before: its accounts get ids (their tokens keep
                        // their names, `AccountKey::keyring_account`).
                        if crate::forge::accounts::assign_account_ids(&mut p.forge_accounts) {
                            inner.dirty_profiles.insert(p.id.clone());
                        }
                        inner.profiles.insert(p.id.clone(), p);
                    }
                    Loaded::Absent => {}
                    Loaded::Unreadable => {
                        inner.locked_profiles.insert(id);
                    }
                }
            }
        }
        inner.ensure_default();
        Self::with(Some(root), inner)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().expect("settings store poisoned")
    }

    pub fn state(&self) -> StatePayload {
        self.lock().state()
    }

    pub fn active_profile(&self) -> Profile {
        self.with_profile(Profile::clone)
    }

    /// Reads the active profile under the store's lock, nothing cloned but what `f` returns.
    pub fn with_profile<T>(&self, f: impl FnOnce(&Profile) -> T) -> T {
        let inner = self.lock();
        f(&inner.profiles[&inner.settings.active_profile])
    }

    /// Reads the settings under the store's lock, nothing cloned but what `f` returns.
    pub fn with_settings<T>(&self, f: impl FnOnce(&AppSettings) -> T) -> T {
        f(&self.lock().settings)
    }

    /// The active profile's id and forge accounts, without the rest of it (the forge's every request asks).
    pub fn profile_accounts(&self) -> ProfileAccounts {
        self.with_profile(|p| ProfileAccounts { id: p.id.clone(), forge_accounts: p.forge_accounts.clone() })
    }

    /// An unknown `active_profile` keeps the current one: switching goes through `switch_profile`.
    /// The window geometry is the store's own (see [`Self::save_window`]): the UI's copy is
    /// whatever it loaded at startup, so it never replaces the one saved since.
    pub fn save_settings(self: &Arc<Self>, mut settings: AppSettings) {
        settings.version = SETTINGS_VERSION;
        {
            let mut g = self.lock();
            if !g.profiles.contains_key(&settings.active_profile) {
                settings.active_profile = g.settings.active_profile.clone();
            }
            settings.window = g.settings.window.clone();
            g.settings = settings;
            g.dirty_settings = true;
        }
        self.schedule();
    }

    /// The main window's last saved geometry.
    pub fn window(&self) -> Option<WindowGeometry> {
        self.lock().settings.window.clone()
    }

    /// The main window's geometry, saved debounced like any other change. An unchanged
    /// value doesn't dirty the file.
    pub fn save_window(self: &Arc<Self>, window: WindowGeometry) {
        {
            let mut g = self.lock();
            if g.settings.window.as_ref() == Some(&window) {
                return;
            }
            g.settings.window = Some(window);
            g.dirty_settings = true;
        }
        self.schedule();
    }

    pub fn save_profile(self: &Arc<Self>, mut profile: Profile) -> Result<(), GbError> {
        trim_profile(&mut profile);
        {
            let mut g = self.lock();
            if !g.profiles.contains_key(&profile.id) {
                return Err(GbError::new(GbErrorKind::InvalidInput, format!("unknown profile {}", profile.id)));
            }
            // --- the store's accounts, not the UI's copy ---
            profile.forge_accounts = g.profiles.get(&profile.id).map(|p| p.forge_accounts.clone()).unwrap_or_default();
            // --- the proxy's password: the store's record, never in the file ---
            profile.proxy_password = g.profiles.get(&profile.id).and_then(|p| p.proxy_password);
            if let Some(url) = &profile.proxy_url {
                profile.proxy_url = Some(crate::network::split_password(url).0);
            }
            g.dirty_profiles.insert(profile.id.clone());
            g.profiles.insert(profile.id.clone(), profile);
        }
        self.schedule();
        Ok(())
    }

    pub fn create_profile(self: &Arc<Self>, name: &str, color: &str) -> Result<ProfileMeta, GbError> {
        // An empty name is allowed: the switcher then shows just the profile's colour.
        let name = name.trim();
        let id = format!("{}-{}", slug(name), random_hex(3));
        let profile = Profile::new(&id, name, color);
        let meta = ProfileMeta::from(&profile);
        {
            let mut g = self.lock();
            g.dirty_profiles.insert(id.clone());
            g.deleted.remove(&id);
            g.profiles.insert(id, profile);
        }
        self.schedule();
        Ok(meta)
    }

    pub fn switch_profile(self: &Arc<Self>, id: &str) -> Result<StatePayload, GbError> {
        let state = {
            let mut g = self.lock();
            if !g.profiles.contains_key(id) {
                return Err(GbError::new(GbErrorKind::InvalidInput, format!("unknown profile {id}")));
            }
            g.settings.active_profile = id.to_string();
            g.dirty_settings = true;
            g.state()
        };
        self.schedule();
        Ok(state)
    }

    pub fn delete_profile(self: &Arc<Self>, id: &str) -> Result<Vec<ProfileMeta>, GbError> {
        let left = {
            let mut g = self.lock();
            if g.settings.active_profile == id {
                return Err(GbError::new(
                    GbErrorKind::InvalidInput,
                    "Switch to another profile before deleting this one",
                ));
            }
            if g.profiles.len() <= 1 || !g.profiles.contains_key(id) {
                return Err(GbError::new(GbErrorKind::InvalidInput, "That profile can't be deleted"));
            }
            g.profiles.remove(id);
            g.dirty_profiles.remove(id);
            g.deleted.insert(id.to_string());
            g.profiles.values().map(ProfileMeta::from).collect()
        };
        self.schedule();
        Ok(left)
    }

    /// Records where `profile`'s proxy password is (`None`: there's none).
    pub fn set_proxy_password(
        self: &Arc<Self>,
        profile: &str,
        storage: Option<crate::forge::TokenStorage>,
    ) -> Result<(), GbError> {
        {
            let mut g = self.lock();
            let p = g
                .profiles
                .get_mut(profile)
                .ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, format!("unknown profile {profile}")))?;
            p.proxy_password = storage;
            g.dirty_profiles.insert(profile.to_string());
        }
        self.schedule();
        Ok(())
    }

    // --- forge accounts ---
    /// One profile by id (its accounts, to delete their tokens with it).
    pub fn profile(&self, id: &str) -> Option<Profile> {
        self.lock().profiles.get(id).cloned()
    }

    pub fn forge_accounts(&self, profile: &str) -> Vec<crate::forge::accounts::ForgeAccount> {
        self.lock().profiles.get(profile).map(|p| p.forge_accounts.clone()).unwrap_or_default()
    }

    pub fn set_forge_accounts(
        self: &Arc<Self>,
        profile: &str,
        accounts: Vec<crate::forge::accounts::ForgeAccount>,
    ) -> Result<(), GbError> {
        self.update_forge_accounts(profile, |a| *a = accounts)
    }

    /// Reads, changes and schedules the save of `profile`'s accounts under one lock: two
    /// changes at once both land. `change` runs under the store's lock, so it mustn't call the
    /// store.
    pub fn update_forge_accounts<R>(
        self: &Arc<Self>,
        profile: &str,
        change: impl FnOnce(&mut Vec<crate::forge::accounts::ForgeAccount>) -> R,
    ) -> Result<R, GbError> {
        let r = {
            let mut g = self.lock();
            let p = g
                .profiles
                .get_mut(profile)
                .ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, format!("unknown profile {profile}")))?;
            let r = change(&mut p.forge_accounts);
            g.dirty_profiles.insert(profile.to_string());
            r
        };
        self.schedule();
        Ok(r)
    }

    /// Failed flushes in a row; 0 once one succeeds.
    pub fn save_failures(&self) -> u32 {
        self.save_failures.load(Ordering::SeqCst)
    }

    /// Writes every dirty file now. Called by the debounce task and on app exit. A file that
    /// fails to write stays dirty, so the next flush retries it. A file that couldn't be read
    /// at open is never written or removed.
    pub fn flush_now(&self) -> Result<(), GbError> {
        let result = self.flush_inner();
        match &result {
            Ok(()) => self.save_failures.store(0, Ordering::SeqCst),
            Err(_) => {
                self.save_failures.fetch_add(1, Ordering::SeqCst);
            }
        }
        result
    }

    fn flush_inner(&self) -> Result<(), GbError> {
        let _writing = self.writing.lock().expect("settings writer poisoned");
        let (settings, profiles, deleted) = {
            let mut g = self.lock();
            g.flush_scheduled = false;
            let settings =
                std::mem::take(&mut g.dirty_settings).then(|| g.settings.clone()).filter(|_| !g.settings_locked);
            let ids = std::mem::take(&mut g.dirty_profiles);
            let profiles: Vec<Profile> = ids
                .iter()
                .filter(|id| !g.locked_profiles.contains(*id))
                .filter_map(|id| g.profiles.get(id).cloned())
                .collect();
            let deleted: BTreeSet<String> =
                std::mem::take(&mut g.deleted).into_iter().filter(|id| !g.locked_profiles.contains(id)).collect();
            (settings, profiles, deleted)
        };
        let Some(root) = &self.root else { return Ok(()) };
        let mut first_err = None;
        if let Some(s) = settings
            && let Err(e) = write_atomic(&root.join("settings.json"), &s)
        {
            self.lock().dirty_settings = true;
            first_err.get_or_insert(e);
        }
        for p in profiles {
            if let Err(e) = write_atomic(&root.join("profiles").join(&p.id).join("profile.json"), &p) {
                self.lock().dirty_profiles.insert(p.id.clone());
                first_err.get_or_insert(e);
            }
        }
        for id in deleted {
            let dir = root.join("profiles").join(&id);
            if dir.exists()
                && let Err(e) = std::fs::remove_dir_all(&dir)
            {
                self.lock().deleted.insert(id);
                first_err.get_or_insert(e.into());
            }
        }
        first_err.map_or(Ok(()), Err)
    }

    /// Test harness only: forget everything and start from a fresh default state.
    pub fn reset(self: &Arc<Self>) {
        {
            let _writing = self.writing.lock().expect("settings writer poisoned");
            if let Some(root) = &self.root {
                let _ = std::fs::remove_dir_all(root.join("profiles"));
                let _ = std::fs::remove_file(root.join("settings.json"));
            }
            *self.lock() = Inner::fresh();
        }
        self.schedule();
    }

    fn schedule(self: &Arc<Self>) {
        self.schedule_in(SAVE_DEBOUNCE, 0);
    }

    /// A flush after `delay`. One that fails retries by itself `MAX_SAVE_RETRIES` times, backing
    /// off from 1 s (doubling, at most `MAX_RETRY_DELAY`); after that, the next change
    /// schedules again.
    fn schedule_in(self: &Arc<Self>, delay: Duration, attempt: u32) {
        if self.root.is_none() {
            return;
        }
        {
            let mut g = self.lock();
            if g.flush_scheduled {
                return;
            }
            g.flush_scheduled = true;
        }
        let me = Arc::clone(self);
        match tokio::runtime::Handle::try_current() {
            Ok(rt) => {
                rt.spawn(async move {
                    tokio::time::sleep(delay).await;
                    // Blocking file I/O (fsync): off the async workers.
                    let flusher = me.clone();
                    let failed = match tokio::task::spawn_blocking(move || flusher.flush_now()).await {
                        Ok(Ok(())) => return,
                        Ok(Err(e)) => e.to_string(),
                        Err(e) => e.to_string(),
                    };
                    if attempt < MAX_SAVE_RETRIES {
                        let next = retry_delay(attempt);
                        tracing::warn!("saving settings failed: {failed}; retrying in {next:?}");
                        me.schedule_in(next, attempt + 1);
                    } else {
                        tracing::warn!("saving settings failed: {failed}; giving up until the next change");
                    }
                });
            }
            // No runtime (plain unit tests, app shutdown): write synchronously.
            Err(_) => {
                if let Err(e) = me.flush_now() {
                    tracing::warn!("saving settings failed: {e}");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
