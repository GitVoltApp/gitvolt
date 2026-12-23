//! What the GPUI views draw, from the core's payloads: pure, so it's tested without a window. Ports
//! `ui/src/graph/{segments,geometry,columns}.ts`, `ui/src/avatars/color.ts`, `ui/src/format/*.ts`
//! and the sidebar's branch tree.

use chrono::{Datelike, Local, TimeZone, Timelike};
use gitvolt_graph::{GraphPayload, NodeKind, RefLabel, RowPayload};
use gpui::SharedString;
use std::collections::HashMap;
use std::sync::Arc;

mod order;
pub(crate) use order::ColumnOrder;

pub(crate) const LINE_W: f32 = 2.;
pub(crate) const RAIL_W: f32 = 2.;
pub(crate) const BAND_ALPHA: f32 = 0.18;
pub(crate) const SELECTED_BAND_ALPHA: f32 = 0.5;
pub(crate) const CONNECTOR_ALPHA: f32 = 0.25;
const ZONE_GAP: f32 = 3.;
pub(crate) const SHORT_SHA: usize = 6;

const LABELS_W: f32 = 200.;
const AUTHOR_W: f32 = 160.;
const DATE_W: f32 = 170.;
const SHA_W: f32 = 60.;
const MESSAGE_MIN: f32 = 160.;
const GRAPH_MIN: f32 = 48.;

pub(crate) const HALF_TOP: u8 = 0;
#[cfg(test)]
pub(crate) const HALF_BOTTOM: u8 = 1;
pub(crate) const HALF_FULL: u8 = 2;

/// `graph::Segment::pack` unpacked. Bits: from 0-9, to 10-19, half 20-21, color 22-25, dashed 26, dotted 27.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Seg {
    pub(crate) from: u16,
    pub(crate) to: u16,
    pub(crate) half: u8,
    pub(crate) color: u8,
    pub(crate) dashed: bool,
    pub(crate) dotted: bool,
}

pub(crate) fn decode_segment(p: u32) -> Seg {
    Seg {
        from: (p & 0x3ff) as u16,
        to: ((p >> 10) & 0x3ff) as u16,
        half: ((p >> 20) & 0x3) as u8,
        color: ((p >> 22) & 0xf) as u8,
        dashed: (p >> 26) & 1 == 1,
        dotted: (p >> 27) & 1 == 1,
    }
}

pub(crate) fn lane_x(lane: u16) -> f32 {
    crate::metrics::pad_x() + f32::from(lane) * crate::metrics::lane_w() + crate::metrics::lane_w() / 2.
}

/// The picks a person's initials avatar: FNV-1a over the UTF-16 of the trimmed, lowercased email
/// (the name when there's none), as `avatarLane`, so a person has the same colour in both UIs.
pub(crate) fn avatar_lane(name: &str, email: &str, lanes: usize) -> usize {
    let key = email.trim().to_lowercase();
    let text = if key.is_empty() { name } else { &key };
    let mut h: u32 = 2_166_136_261;
    for unit in text.encode_utf16() {
        h ^= u32::from(unit);
        h = h.wrapping_mul(16_777_619);
    }
    h as usize % lanes
}

pub(crate) fn initials(name: &str) -> String {
    let words: Vec<&str> = name.split_whitespace().collect();
    if words.is_empty() {
        return "?".into();
    }
    words.iter().take(2).filter_map(|w| w.chars().next()).flat_map(char::to_uppercase).collect()
}

/// `formatDate`, in the setting's preset, local time.
pub(crate) fn format_date(unix_seconds: i64) -> String {
    let Some(d) = Local.timestamp_opt(unix_seconds, 0).single() else { return String::new() };
    format_date_parts(d.year(), d.month(), d.day(), d.hour(), d.minute(), crate::metrics::date_format())
}

fn format_date_parts(y: i32, mo: u32, day: u32, hour: u32, mi: u32, preset: u32) -> String {
    let h12 = format!(
        "{}:{mi:02} {}",
        if hour.is_multiple_of(12) { 12 } else { hour % 12 },
        if hour < 12 { "AM" } else { "PM" }
    );
    match preset {
        1 => format!("{y}-{mo:02}-{day:02} {hour:02}:{mi:02}"),
        2 => format!("{day:02}/{mo:02}/{y} {hour:02}:{mi:02}"),
        3 => format!("{day:02}.{mo:02}.{y} {hour:02}:{mi:02}"),
        4 => format!("{mo:02}/{day:02}/{y} {h12}"),
        _ => format!("{y}-{mo:02}-{day:02} @ {h12}"),
    }
}

/// A date as `DateText` shows it, and its other form, for the tooltip: relative under Show relative dates, with the
/// exact one (and its time zone) on hover; else the exact one, "5 minutes ago" on hover.
pub(crate) fn date_forms(unix_seconds: i64) -> (String, String) {
    let now = crate::format::now();
    let relative = crate::format::relative_time(unix_seconds, now);
    if crate::metrics::relative_dates() {
        crate::format::relative_drawn(unix_seconds, now);
        (relative, crate::format::date_with_zone(unix_seconds, ""))
    } else {
        (format_date(unix_seconds), relative)
    }
}

/// What the date column shows: relative under its setting, the exact format on hover.
pub(crate) fn date_cell(unix_seconds: i64) -> String {
    if crate::metrics::relative_dates() {
        let now = crate::format::now();
        crate::format::relative_drawn(unix_seconds, now);
        crate::format::relative_time(unix_seconds, now)
    } else {
        format_date(unix_seconds)
    }
}

/// The graph's column widths at `total` px of row, and whether its lanes need more than they get.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Columns {
    pub(crate) labels: f32,
    pub(crate) graph: f32,
    pub(crate) pipeline: f32,
    pub(crate) message: f32,
    pub(crate) author: f32,
    pub(crate) date: f32,
    pub(crate) sha: f32,
    /// The widest SHA gets: a whole id of the repository's.
    sha_max: f32,
    total: f32,
    pub(crate) clipped: bool,
    pub(crate) order: ColumnOrder,
}

/// The graph table's columns, in their default order (`ui/src/graph/columns.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Col {
    Labels,
    Graph,
    Message,
    Author,
    Date,
    Pipeline,
    Sha,
}

pub(crate) const HIDEABLE: [(Col, &str); 5] = [
    (Col::Labels, "Branch / Tag"),
    (Col::Author, "Author"),
    (Col::Date, "Commit date / time"),
    (Col::Pipeline, "Pipeline status"),
    (Col::Sha, "SHA"),
];

/// The Pipeline status column: an icon, never resized.
pub(crate) const PIPELINE_W: f32 = 26.;

/// The Date column's name and title, by the time it shows.
pub(crate) fn date_column_name() -> (&'static str, &'static str) {
    if crate::metrics::date_column_author() {
        ("Author date / time", "AUTHOR DATE / TIME")
    } else {
        ("Commit date / time", "COMMIT DATE / TIME")
    }
}
const MIN_LABELS: f32 = 80.;
const MIN_AUTHOR: f32 = 60.;
const MIN_DATE: f32 = 90.;

/// A whole id: 40 characters, or a SHA-256 repository's 64 (web: `shaMax`).
fn sha_max(sha256: bool) -> f32 {
    if sha256 { 514. } else { 326. }
}

const AUTHOR_DATE_MAX: f32 = 800.;
const MESSAGE_MAX: f32 = 4000.;

fn col_min(col: Col) -> f32 {
    match col {
        Col::Labels => MIN_LABELS,
        Col::Graph => GRAPH_MIN,
        Col::Pipeline => PIPELINE_W,
        Col::Message => MESSAGE_MIN,
        Col::Author => MIN_AUTHOR,
        Col::Date => MIN_DATE,
        Col::Sha => SHA_W,
    }
}

/// The user's widths. `graph`: `None` fits the lanes; `message`: `None` fills the table.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ColumnPrefs {
    pub(crate) labels: f32,
    pub(crate) graph: Option<f32>,
    pub(crate) author: f32,
    pub(crate) date: f32,
    pub(crate) sha: f32,
    pub(crate) message: Option<f32>,
}

impl Default for ColumnPrefs {
    fn default() -> Self {
        Self { labels: LABELS_W, graph: None, author: AUTHOR_W, date: DATE_W, sha: SHA_W, message: None }
    }
}

/// A column at its minimum shows an icon instead of its title (web: `isCollapsed`).
pub(crate) fn is_collapsed(col: Col, width: f32) -> bool {
    col != Col::Sha && width <= col_min(col)
}

fn lanes_width(max_lanes: u16) -> f32 {
    crate::metrics::lane_w() * (f32::from(max_lanes) + 1.)
}

/// A graph of one lane still has room for its header's name and the pin (web: `autoGraphWidth`).
pub(crate) fn auto_graph_width(max_lanes: u16) -> f32 {
    lanes_width(max_lanes).max(64.)
}

/// Branch/Tag, Graph and SHA always get their width; Message fills what's left, and
/// at its minimum squeezes Author and Date in proportion; a hand-set Message squeezes nothing, and the
/// table runs past the window. With no hand-set width, the Graph fits its lanes (`GraphView`'s `graphW`): a narrow table
/// squeezes Author and Date, then scrolls, and never cuts lanes off (web: `allocateColumns`).
pub(crate) fn allocate_columns(
    prefs: &ColumnPrefs,
    available: f32,
    hidden: &std::collections::HashSet<Col>,
    max_lanes: u16,
    sha256: bool,
) -> Columns {
    let off = |c: Col| hidden.contains(&c);
    let sha_max = sha_max(sha256);
    let labels = if off(Col::Labels) { 0. } else { prefs.labels.max(MIN_LABELS) };
    let pipeline = if off(Col::Pipeline) { 0. } else { PIPELINE_W };
    let sha = if off(Col::Sha) { 0. } else { prefs.sha.clamp(SHA_W, sha_max) };
    let mut author = if off(Col::Author) { 0. } else { prefs.author.max(MIN_AUTHOR) };
    let mut date = if off(Col::Date) { 0. } else { prefs.date.max(MIN_DATE) };
    let wanted = auto_graph_width(max_lanes);
    let graph = match prefs.graph {
        // Never wider than its lanes need: the chosen width is kept, and only clamped while it exceeds this graph's.
        Some(g) => g.min(wanted).max(GRAPH_MIN),
        None => wanted,
    };
    let clipped = graph < lanes_width(max_lanes);
    let order = ColumnOrder::default();
    if let Some(m) = prefs.message {
        let message = m.max(MESSAGE_MIN);
        return Columns {
            labels,
            graph,
            pipeline,
            message,
            author,
            date,
            sha,
            sha_max,
            total: labels + graph + pipeline + message + author + date + sha,
            clipped,
            order,
        };
    }
    let leftover = available - (labels + graph + pipeline + author + date + sha);
    if leftover >= MESSAGE_MIN {
        return Columns {
            labels,
            graph,
            pipeline,
            message: leftover,
            author,
            date,
            sha,
            sha_max,
            total: available,
            clipped,
            order,
        };
    }
    let deficit = MESSAGE_MIN - leftover;
    let room_a = if off(Col::Author) { 0. } else { author - MIN_AUTHOR };
    let room_d = if off(Col::Date) { 0. } else { date - MIN_DATE };
    if deficit >= room_a + room_d {
        if !off(Col::Author) {
            author = MIN_AUTHOR;
        }
        if !off(Col::Date) {
            date = MIN_DATE;
        }
    } else {
        let from_a = (deficit * room_a / (room_a + room_d)).round();
        author -= from_a;
        date -= deficit - from_a;
    }
    Columns {
        labels,
        graph,
        pipeline,
        message: MESSAGE_MIN,
        author,
        date,
        sha,
        sha_max,
        total: labels + graph + pipeline + MESSAGE_MIN + author + date + sha,
        clipped,
        order,
    }
}

/// The default widths' columns for a table `total` px wide.
#[cfg(test)]
fn columns(total: f32, max_lanes: u16) -> Columns {
    allocate_columns(&ColumnPrefs::default(), total, &no_pipelines(), max_lanes, false)
}

/// The columns of a repository without a forge.
#[cfg(test)]
pub(crate) fn no_pipelines() -> std::collections::HashSet<Col> {
    std::iter::once(Col::Pipeline).collect()
}

/// How far a column's right edge may go (web: `handleRange`).
fn handle_range(col: Col, w: &Columns, available: f32, graph_max: f32) -> (f32, f32) {
    let total_min = MIN_LABELS + GRAPH_MIN + w.pipeline + MESSAGE_MIN + MIN_AUTHOR + MIN_DATE + SHA_W;
    match col {
        Col::Labels => (MIN_LABELS, (available - (total_min - MIN_LABELS)).max(MIN_LABELS).max(w.labels)),
        Col::Graph => {
            (GRAPH_MIN, (available - (total_min - GRAPH_MIN)).max(GRAPH_MIN).max(w.graph).min(graph_max.max(GRAPH_MIN)))
        }
        Col::Pipeline => (PIPELINE_W, PIPELINE_W),
        Col::Message => (MESSAGE_MIN, w.message.max(MESSAGE_MAX)),
        Col::Author => (MIN_AUTHOR, w.author.max(AUTHOR_DATE_MAX)),
        Col::Date => (MIN_DATE, w.date.max(AUTHOR_DATE_MAX)),
        Col::Sha => (SHA_W, w.sha.max(w.sha_max)),
    }
}

/// The prefs after moving `col`'s edge `dx` px from where a drag started (web: `resizeColumn`).
pub(crate) fn resize_column(
    col: Col,
    start: &Columns,
    prefs: &ColumnPrefs,
    dx: f32,
    available: f32,
    graph_max: f32,
) -> ColumnPrefs {
    let (min, max) = handle_range(col, start, available, graph_max);
    let width_of = |w: f32| (w + dx.round()).max(min).min(max);
    let mut out = prefs.clone();
    match col {
        Col::Labels => out.labels = width_of(start.labels),
        Col::Graph => out.graph = Some(width_of(start.graph)),
        Col::Pipeline => {}
        Col::Message => {
            out.author = start.author;
            out.date = start.date;
            out.message = Some(width_of(start.message));
        }
        Col::Author | Col::Date | Col::Sha => {
            let was = match col {
                Col::Author => start.author,
                Col::Date => start.date,
                _ => start.sha,
            };
            let width = width_of(was);
            let grow = width - was;
            let fill = prefs.message.is_none();
            out.author = start.author;
            out.date = start.date;
            out.message = if !fill || grow < 0. {
                Some(start.message)
            } else if grow <= start.message - MESSAGE_MIN {
                None
            } else {
                Some(MESSAGE_MIN)
            };
            match col {
                Col::Author => out.author = width,
                Col::Date => out.date = width,
                _ => out.sha = width,
            }
        }
    }
    out
}

/// The branch a commit belongs to: shown as a dimmed chip on a hovered or selected row that isn't that branch's tip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Membership {
    pub(crate) name: SharedString,
    pub(crate) color: u8,
    pub(crate) full_ref: String,
}

/// The branch refs a chip stands for: its local branch and every remote one it carries. A tag or a detached HEAD: none.
pub(crate) fn chip_refs(c: &Chip) -> Vec<String> {
    if c.tag {
        return Vec::new();
    }
    let mut refs = Vec::new();
    if c.local {
        refs.push(format!("refs/heads/{}", c.name));
    }
    refs.extend(c.remotes.iter().map(|r| r.1.clone()));
    refs
}

/// Walks each branch's first parents, in claimant order, claiming what's unclaimed. Order: the
/// trunk's local branch; the other pinned refs; the other local branches, newest tip first; remote branches with no local
/// one of that name; the remaining remote ones. Tags and a detached HEAD never claim. A tip isn't a member of its own (web: `branchMembership`).
fn branch_membership(rows: &[RowView], pinned_refs: &[String]) -> Vec<Option<Arc<Membership>>> {
    struct Local {
        name: SharedString,
        full: String,
        tip: usize,
        head: bool,
    }
    struct Remote {
        name: String,
        branch: String,
        full: String,
        tip: usize,
    }
    let index: HashMap<&str, usize> = rows.iter().enumerate().map(|(i, r)| (r.id.as_ref(), i)).collect();
    let parent: Vec<Option<usize>> =
        rows.iter().map(|r| r.parents.first().and_then(|p| index.get(p.as_str()).copied())).collect();
    let (mut locals, mut remotes) = (Vec::new(), Vec::new());
    for (tip, row) in rows.iter().enumerate() {
        for c in row.chips.iter().filter(|c| !c.tag) {
            if c.local {
                locals.push(Local { name: c.name.clone(), full: format!("refs/heads/{}", c.name), tip, head: c.head });
            }
            for (remote, full) in &c.remotes {
                remotes.push(Remote {
                    name: full.trim_start_matches("refs/remotes/").to_string(),
                    branch: full.trim_start_matches(&format!("refs/remotes/{remote}/")).to_string(),
                    full: full.clone(),
                    tip,
                });
            }
        }
    }
    let local_names: std::collections::HashSet<&str> = locals.iter().map(|l| l.name.as_ref()).collect();
    let pinned: Vec<&String> =
        pinned_refs.iter().filter(|r| r.starts_with("refs/heads/") || r.starts_with("refs/remotes/")).collect();
    let pinned_local = pinned.iter().find(|r| r.starts_with("refs/heads/")).map(|r| r.as_str());
    let trunk: Option<String> = if let Some(p) = pinned_local {
        Some(p.to_string())
    } else if let Some(first) = pinned.first() {
        let branch = remotes.iter().find(|r| &&r.full == first).map_or_else(
            || first.trim_start_matches("refs/remotes/").split_once('/').map_or(String::new(), |x| x.1.to_string()),
            |r| r.branch.clone(),
        );
        Some(locals.iter().find(|l| l.name.as_ref() == branch).map_or_else(|| first.to_string(), |l| l.full.clone()))
    } else {
        locals.iter().find(|l| l.head).map(|l| l.full.clone())
    };
    let mut ranked1: std::collections::HashSet<String> =
        pinned.iter().filter(|r| Some(r.as_str()) != trunk.as_deref()).map(|r| r.to_string()).collect();
    if pinned.len() == 1
        && let Some(name) = pinned_local.and_then(|p| locals.iter().find(|l| l.full == p)).map(|l| l.name.clone())
    {
        ranked1.extend(remotes.iter().filter(|r| r.branch == name.as_ref()).map(|r| r.full.clone()));
    }
    let top = |full: &str| {
        if trunk.as_deref() == Some(full) {
            Some(0)
        } else if ranked1.contains(full) {
            Some(1)
        } else {
            None
        }
    };
    let mut claimants: Vec<(u8, usize, Arc<Membership>)> = Vec::new();
    for l in &locals {
        claimants.push((
            top(&l.full).unwrap_or(2),
            l.tip,
            Arc::new(Membership { name: l.name.clone(), color: rows[l.tip].color, full_ref: l.full.clone() }),
        ));
    }
    for r in &remotes {
        let rank = top(&r.full).unwrap_or(if local_names.contains(r.branch.as_str()) { 4 } else { 3 });
        claimants.push((
            rank,
            r.tip,
            Arc::new(Membership { name: r.name.clone().into(), color: rows[r.tip].color, full_ref: r.full.clone() }),
        ));
    }
    claimants.sort_by_key(|c| (c.0, c.1));
    let mut claim: Vec<Option<(usize, Arc<Membership>)>> = vec![None; rows.len()];
    for (_, tip, m) in &claimants {
        let mut at = Some(*tip);
        while let Some(i) = at {
            if claim[i].is_some() {
                break;
            }
            claim[i] = Some((*tip, m.clone()));
            at = parent[i];
        }
    }
    claim.into_iter().enumerate().map(|(i, c)| c.and_then(|(tip, m)| (tip != i).then_some(m))).collect()
}

/// The rows "in" the branches `refs`: what membership claimed for them, and their tips. Not all reachable
/// history: a commit a higher-ranked branch claimed isn't in (web: `branchRows`).
pub(crate) fn focus_rows(g: &GraphView, refs: &[String]) -> std::collections::HashSet<usize> {
    let mut out = std::collections::HashSet::new();
    for (i, row) in g.rows.iter().enumerate() {
        if row.chips.iter().any(|c| chip_refs(c).iter().any(|r| refs.contains(r))) {
            out.insert(i);
        }
        if g.membership.get(i).is_some_and(|m| m.as_ref().is_some_and(|m| refs.contains(&m.full_ref))) {
            out.insert(i);
        }
    }
    out
}

/// The collapse zone's width: a node, a gap either side and the rail.
pub(crate) fn zone_width() -> f32 {
    (2. * crate::metrics::node_r()).ceil() + 2. * ZONE_GAP + RAIL_W
}

/// A row's node x in a graph column `width` wide: `None` while its lane is past the lane area
/// (`clipped`), when it's packed into the zone. As `laneNodeX`, by the lane's centre.
pub(crate) fn node_x(lane: u16, width: f32, clipped: bool) -> Option<f32> {
    let x = lane_x(lane);
    (!clipped || x < width - zone_width()).then_some(x)
}

/// The packed column's centre x: mid-zone, left of the rail.
pub(crate) fn packed_x(width: f32) -> f32 {
    width - zone_width() + (zone_width() - RAIL_W) / 2.
}

/// A branch or tag chip on a row.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Chip {
    pub(crate) name: SharedString,
    pub(crate) head: bool,
    pub(crate) local: bool,
    pub(crate) remote: bool,
    pub(crate) tag: bool,
    /// Its remote branches: `(remote, full ref)`.
    pub(crate) remotes: Vec<(String, String)>,
    /// The other worktree that has it checked out.
    pub(crate) worktree: Option<SharedString>,
    /// A local branch's upstream when its branch name isn't this one's (`origin/develop`): a warning, first in the chip.
    pub(crate) mismatch: Option<SharedString>,
    /// The worktree whose HEAD it is: on a worktree's detached-HEAD chip (no branch, remote or tag), that worktree.
    pub(crate) checked_out: Option<SharedString>,
    /// An annotated tag's message and tagger.
    pub(crate) annotation: Option<std::sync::Arc<gitvolt_graph::TagAnnotation>>,
    /// A tag's standing on each remote whose tags are known; `None` while none is.
    pub(crate) tag_remotes: Option<std::sync::Arc<[gitvolt_graph::TagRemoteLabel]>>,
}

/// One graph row, ready to draw: nothing here is formatted during a frame.
pub(crate) struct RowView {
    pub(crate) id: SharedString,
    pub(crate) kind: NodeKind,
    pub(crate) lane: u16,
    pub(crate) color: u8,
    pub(crate) segments: Vec<Seg>,
    pub(crate) summary: SharedString,
    pub(crate) author: SharedString,
    pub(crate) date: SharedString,
    /// The commit time (web: `committerTime`).
    pub(crate) time: i64,
    pub(crate) author_time: i64,
    pub(crate) sha: SharedString,
    pub(crate) initials: SharedString,
    pub(crate) avatar: usize,
    pub(crate) chips: Vec<Chip>,
    /// A WIP row's worktree.
    pub(crate) worktree: Option<String>,
    pub(crate) email: String,
    pub(crate) parents: Vec<String>,
    /// A stash's branch, dimmed after its text.
    pub(crate) stash_branch: Option<SharedString>,
    /// References in its message (`!12`, `group/project#3`): the menu's `Open !12`.
    pub(crate) mr_refs: Vec<String>,
    /// The first line of its body, dimmed after the summary.
    pub(crate) body: SharedString,
    pub(crate) wip: Option<WipCounts>,
    /// A ⋮ row's run, a folded merge's mark, the hidden branches that fork here.
    pub(crate) collapsed: Option<Collapsed>,
    pub(crate) fold: Option<Fold>,
    pub(crate) ghosts: Vec<Ghost>,
}

/// `CollapsedRow`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Collapsed {
    pub(crate) key: String,
    pub(crate) branch: String,
    pub(crate) count: u32,
    pub(crate) authors: u32,
}

/// `FoldMark`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Fold {
    pub(crate) key: String,
    branch: String,
    pub(crate) count: u32,
}

/// `GhostBranch`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Ghost {
    pub(crate) branch: String,
    pub(crate) tag: bool,
    pub(crate) color: u8,
    pub(crate) summary: String,
    pub(crate) author_name: String,
    pub(crate) author_time: i64,
}

/// A reveal panel's rows, drawn as the graph's.
pub(crate) fn graph_rows(rows: &[RowPayload]) -> Vec<RowView> {
    rows.iter().map(|r| row_view(r, Vec::new())).collect()
}

/// A WIP row's change counts, and its worktree's name when it isn't the main one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct WipCounts {
    pub(crate) name: Option<SharedString>,
    pub(crate) modified: u32,
    pub(crate) added: u32,
    pub(crate) deleted: u32,
    pub(crate) renamed: u32,
    pub(crate) conflicted: u32,
}

/// `✎n +n −n ⚠n`, zeros left out (web: `wipCountsText`).
pub(crate) fn wip_counts_text(w: &WipCounts) -> String {
    [(w.modified, '✎'), (w.added, '+'), (w.deleted, '−'), (w.renamed, '➜'), (w.conflicted, '⚠')]
        .iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, s)| format!("{s}{n}"))
        .collect::<Vec<_>>()
        .join(" ")
}

impl WipCounts {
    pub(crate) fn files(&self) -> u32 {
        self.modified + self.added + self.deleted + self.renamed + self.conflicted
    }
}

pub(crate) struct GraphView {
    pub(crate) rows: Vec<RowView>,
    pub(crate) max_lanes: u16,
    pub(crate) head_row: Option<usize>,
    pub(crate) head_branch: SharedString,
    /// More history than this window holds.
    pub(crate) truncated: bool,
    pub(crate) by_sha: HashMap<String, usize>,
    /// HEAD's commit.
    pub(crate) head_sha: Option<String>,
    /// Each worktree's branch and HEAD.
    pub(crate) worktrees: Vec<gitvolt_graph::GraphWorktree>,
    /// A worktree's merge, rebase or other operation.
    pub(crate) in_progress: std::collections::BTreeMap<String, gitvolt_graph::InProgress>,
    /// Each row's branch, when it isn't that branch's tip.
    pub(crate) membership: Vec<Option<Arc<Membership>>>,
    pub(crate) pinned_refs: Vec<String>,
    /// The tab's own worktree, when it has one (not a bare repository, not a worktree that's gone).
    pub(crate) open_worktree: Option<String>,
    /// `ViewPayload`, under a preset; and the fork's facts, as the core says them.
    pub(crate) view: Option<serde_json::Value>,
    pub(crate) fork: Option<serde_json::Value>,
    /// Whether a commit's message can be edited, as last asked (`details::commit::rewordable`): the commit, the trunk
    /// and HEAD it was asked for.
    pub(crate) reword: std::cell::RefCell<Option<RewordAsked>>,
}

/// `GraphView::reword`'s: the commit, the trunk and HEAD, and the answer.
pub(crate) type RewordAsked = (String, Option<String>, Option<String>, bool);

impl GraphView {
    /// The repository's ids are SHA-256's, 64 digits long (web: `shaLengthOf`).
    pub(crate) fn sha256(&self) -> bool {
        let hex = |id: &&str| id.bytes().all(|b| b.is_ascii_hexdigit());
        self.head_sha
            .as_deref()
            .or_else(|| self.rows.iter().map(|r| r.id.as_ref()).find(hex))
            .is_some_and(|id| id.len() == 64)
    }

    /// The commit that took `worktree`'s WIP row's place across a reload (`commitAfterWip`): its HEAD moved on, on the
    /// same branch, to a commit whose parent was the old HEAD (a commit) or the old HEAD's parent (an amend). Its row in
    /// `next`. `open`: the tab's own worktree, whose HEAD is the graph's for a graph that lists no worktrees.
    pub(crate) fn commit_after_wip(&self, next: &GraphView, worktree: &str, open: &str) -> Option<usize> {
        let wt = |g: &GraphView| g.worktrees.iter().find(|w| w.path == worktree).cloned();
        let head_of = |g: &GraphView| {
            wt(g).and_then(|w| w.head).or_else(|| (worktree == open).then(|| g.head_sha.clone()).flatten())
        };
        let from = self
            .rows
            .iter()
            .find(|r| r.worktree.as_deref() == Some(worktree))
            .and_then(|r| r.parents.first().cloned())
            .or_else(|| head_of(self))?;
        let to = head_of(next)?;
        if from == to || wt(self).map(|w| w.branch) != wt(next).map(|w| w.branch) {
            return None;
        }
        let i = *next.by_sha.get(&to)?;
        let row = next.rows.get(i)?;
        if !matches!(row.kind, NodeKind::Commit | NodeKind::Merge) {
            return None;
        }
        let parent = row.parents.first()?;
        let from_parent = self.by_sha.get(&from).and_then(|&j| self.rows.get(j)?.parents.first());
        (*parent == from || from_parent == Some(parent)).then_some(i)
    }

    /// A worktree's own branch, short.
    pub(crate) fn worktree_branch(&self, worktree: &str) -> Option<SharedString> {
        match self.worktrees.iter().find(|w| w.path == worktree) {
            Some(w) => w.branch.as_deref().map(|b| b.trim_start_matches("refs/heads/").to_string().into()),
            None => (self.head_branch.as_ref() != "detached").then(|| self.head_branch.clone()),
        }
    }
}

const LANES: usize = 10;

fn chip(l: &RefLabel) -> Chip {
    Chip {
        name: l.name.clone().into(),
        head: l.is_head,
        local: l.local.is_some(),
        remote: !l.remotes.is_empty(),
        tag: l.tag,
        remotes: l.remotes.iter().map(|r| (r.remote.clone(), r.full_name.clone())).collect(),
        worktree: l.worktree.clone().map(Into::into),
        mismatch: l.upstream_mismatch.clone().map(Into::into),
        checked_out: l.checked_out.clone().map(Into::into),
        annotation: l.annotation.clone().map(Into::into),
        tag_remotes: l.tag_remotes.as_deref().map(Into::into),
    }
}

impl RowView {
    /// The time the Date column shows: the commit time, or the author time.
    pub(crate) fn column_time(&self) -> i64 {
        if crate::metrics::date_column_author() { self.author_time } else { self.time }
    }
}

fn row_view(r: &RowPayload, chips: Vec<Chip>) -> RowView {
    let (summary, stash_branch) = match r.kind {
        NodeKind::Wip => ("// WIP".to_string(), None),
        NodeKind::Stash => crate::sidebar::stash_label(&r.summary),
        _ => (r.summary.clone(), None),
    };
    RowView {
        id: r.id.clone().into(),
        kind: r.kind,
        lane: r.lane,
        color: r.color,
        segments: r.segments.iter().map(|p| decode_segment(*p)).collect(),
        summary: summary.into(),
        author: r.author_name.clone().into(),
        date: if r.committer_time > 0 { format_date(r.committer_time).into() } else { SharedString::default() },
        time: r.committer_time,
        author_time: r.author_time,
        sha: if r.kind == NodeKind::Commit || r.kind == NodeKind::Merge {
            r.id.chars().take(SHORT_SHA).collect::<String>().into()
        } else {
            SharedString::default()
        },
        initials: initials(&r.author_name).into(),
        avatar: avatar_lane(&r.author_name, &r.author_email, LANES),
        chips,
        worktree: r.wip.as_ref().map(|w| w.worktree_path.clone()),
        email: r.author_email.clone(),
        parents: r.parents.clone(),
        stash_branch: stash_branch.map(Into::into),
        mr_refs: r.mr_refs.clone(),
        body: r.body_first_line.clone().into(),
        collapsed: r.collapsed.as_ref().map(|c| Collapsed {
            key: c.key.clone(),
            branch: c.branch.clone(),
            count: c.count,
            authors: c.authors,
        }),
        fold: r.fold.as_ref().map(|f| Fold { key: f.key.clone(), branch: f.branch.clone(), count: f.count }),
        ghosts: r
            .ghosts
            .iter()
            .map(|g| Ghost {
                branch: g.branch.clone(),
                tag: g.tag,
                color: g.color,
                summary: g.summary.clone(),
                author_name: g.author_name.clone(),
                author_time: g.author_time,
            })
            .collect(),
        wip: r.wip.as_ref().map(|w| WipCounts {
            name: w.worktree_name.clone().map(Into::into),
            modified: w.modified,
            added: w.added,
            deleted: w.deleted,
            renamed: w.renamed,
            conflicted: w.conflicted,
        }),
    }
}

pub(crate) fn graph_view(g: &GraphPayload) -> GraphView {
    let mut chips: HashMap<u32, Vec<Chip>> = HashMap::new();
    let mut head_row = None;
    for l in &g.labels {
        chips.entry(l.row).or_default().push(chip(l));
        if l.is_head {
            head_row = Some(l.row as usize);
        }
    }
    for list in chips.values_mut() {
        // The checked-out branch's chip is the one that shows; the rest fold into "+N".
        list.sort_by_key(|c| !c.head);
    }
    let rows: Vec<RowView> =
        g.rows.iter().enumerate().map(|(i, r)| row_view(r, chips.remove(&(i as u32)).unwrap_or_default())).collect();
    let by_sha = rows.iter().enumerate().map(|(i, r)| (r.id.to_string(), i)).collect();
    let membership = branch_membership(&rows, &g.pinned_refs);
    let short = |name: &str| name.trim_start_matches("refs/heads/").trim_start_matches("refs/remotes/").to_string();
    GraphView {
        reword: Default::default(),
        rows,
        max_lanes: g.max_lanes,
        head_row,
        head_branch: g.head.branch.as_deref().map(short).unwrap_or_else(|| "detached".into()).into(),
        truncated: g.truncated,
        by_sha,
        head_sha: g.head.target.clone(),
        worktrees: g.worktrees.clone(),
        in_progress: g.in_progress.clone(),
        membership,
        pinned_refs: g.pinned_refs.clone(),
        open_worktree: g.open_worktree.clone(),
        view: g.view.as_ref().and_then(|v| serde_json::to_value(v).ok()),
        fork: g.fork.as_ref().and_then(|v| serde_json::to_value(v).ok()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_segment_unpacks_as_the_layout_packs_it() {
        let packed = 3 | (5 << 10) | (u32::from(HALF_BOTTOM) << 20) | (7 << 22) | (1 << 26);
        assert_eq!(
            decode_segment(packed),
            Seg { from: 3, to: 5, half: HALF_BOTTOM, color: 7, dashed: true, dotted: false }
        );
        assert!(decode_segment(1 << 27).dotted);
    }

    #[test]
    fn a_person_has_the_web_uis_avatar_colour_and_initials() {
        // `hash('dev1@example.com') % 10` in ui/src/avatars/color.ts, by FNV-1a.
        let mut h: u32 = 2_166_136_261;
        for b in "dev1@example.com".bytes() {
            h ^= u32::from(b);
            h = h.wrapping_mul(16_777_619);
        }
        assert_eq!(avatar_lane("Dev", "  DEV1@example.com ", 10), h as usize % 10, "trimmed and lowercased");
        assert_ne!(avatar_lane("Ada", "", 1000), avatar_lane("Bob", "", 1000), "the name, without an email");
        assert_eq!(initials("Dev Person35"), "DP");
        assert_eq!(initials("  ada  "), "A");
        assert_eq!(initials(""), "?");
        assert_eq!(initials("Ada B Cole"), "AB");
    }

    #[test]
    fn a_graph_of_few_lanes_is_still_64_wide_and_a_chosen_width_stops_at_what_the_lanes_need() {
        assert_eq!(columns(1349., 1).graph, 64.);
        assert!(!columns(1349., 1).clipped);
        let prefs = ColumnPrefs { graph: Some(300.), ..ColumnPrefs::default() };
        let hidden = std::collections::HashSet::new();
        assert_eq!(allocate_columns(&prefs, 1349., &hidden, 1, false).graph, 64.);
        assert_eq!(allocate_columns(&prefs, 1349., &hidden, 22, false).graph, 300.);
    }

    #[test]
    fn the_graph_column_takes_what_its_lanes_want_and_a_narrow_table_scrolls() {
        // The web UI's measured layout: 22 lanes at a 1349 px row.
        let wide = columns(1349., 22);
        assert_eq!((wide.graph, wide.message, wide.clipped), (506., 253., false));
        // Narrower (the commit panel open): Author and Date give way, then the table runs past the view.
        let tight = columns(1000., 22);
        assert_eq!(
            (tight.graph, tight.message, tight.author, tight.date, tight.clipped),
            (506., 160., 60., 90., false)
        );
        assert!(tight.total > 1000.);
    }

    #[test]
    fn a_lane_past_the_lane_area_packs_into_the_zone() {
        assert_eq!(lane_x(0), 22.);
        assert_eq!(node_x(3, 100., false), Some(88.));
        assert_eq!(node_x(0, 100., true), Some(22.));
        assert_eq!(node_x(3, 100., true), None);
        assert!(packed_x(100.) > 100. - zone_width());
    }

    // Web: graph/columnsFit.test.ts and columns.test.ts.
    #[test]
    fn message_fills_then_squeezes_author_and_date_by_their_room() {
        let none = no_pipelines();
        let c = allocate_columns(&ColumnPrefs { graph: Some(100.), ..ColumnPrefs::default() }, 1000., &none, 8, false);
        assert_eq!((c.message, c.author, c.date), (310., 160., 170.));
        let tight =
            allocate_columns(&ColumnPrefs { graph: Some(100.), ..ColumnPrefs::default() }, 700., &none, 8, false);
        assert_eq!(tight.message, 160.);
        assert_eq!(tight.author + tight.date, 180. + 0., "what's left past the fixed columns");
        let floor =
            allocate_columns(&ColumnPrefs { graph: Some(100.), ..ColumnPrefs::default() }, 300., &none, 8, false);
        assert_eq!((floor.author, floor.date), (60., 90.));
    }

    #[test]
    fn a_hidden_column_takes_no_room_and_a_hand_set_message_stays() {
        let mut hidden = no_pipelines();
        hidden.insert(Col::Author);
        hidden.insert(Col::Labels);
        let c =
            allocate_columns(&ColumnPrefs { graph: Some(100.), ..ColumnPrefs::default() }, 1000., &hidden, 8, false);
        assert_eq!((c.labels, c.author, c.message), (0., 0., 670.));
        let set = allocate_columns(
            &ColumnPrefs { message: Some(900.), graph: Some(100.), ..ColumnPrefs::default() },
            800.,
            &no_pipelines(),
            8,
            false,
        );
        assert_eq!(set.message, 900.);
        assert!(set.total > 800., "the table runs past the window");
    }

    #[test]
    fn the_pipeline_status_column_takes_its_icons_room_from_the_message() {
        let without = columns(1400., 2);
        let with = allocate_columns(&ColumnPrefs::default(), 1400., &std::collections::HashSet::new(), 2, false);
        assert_eq!((without.pipeline, with.pipeline, with.total), (0., PIPELINE_W, 1400.));
        assert_eq!(with.message, without.message - PIPELINE_W);
        assert_eq!((with.author, with.date, with.sha), (without.author, without.date, without.sha));
    }

    #[test]
    fn a_drag_stops_at_a_columns_limits() {
        let none = no_pipelines();
        let prefs = ColumnPrefs::default();
        let c = allocate_columns(&prefs, 1400., &none, 2, false);
        assert_eq!(resize_column(Col::Labels, &c, &prefs, 40., 1400., 66.).labels, 240.);
        assert_eq!(resize_column(Col::Labels, &c, &prefs, -500., 1400., 66.).labels, 80.);
        assert_eq!(resize_column(Col::Graph, &c, &prefs, 500., 1400., 88.).graph, Some(88.), "never past its lanes");
        assert_eq!(resize_column(Col::Sha, &c, &prefs, 900., 1400., 66.).sha, 326.);
        let wide = allocate_columns(&prefs, 1400., &none, 2, true);
        assert_eq!(resize_column(Col::Sha, &wide, &prefs, 900., 1400., 66.).sha, 514., "a SHA-256 id's 64 characters");
        let grown = resize_column(Col::Author, &c, &prefs, 30., 1400., 66.);
        assert_eq!((grown.author, grown.message), (190., None), "Message keeps filling");
        assert_eq!(resize_column(Col::Message, &c, &prefs, 10., 1400., 66.).message, Some(c.message + 10.));
    }
}

#[cfg(test)]
mod membership_tests {
    use super::*;

    fn row(id: &str, parents: &[&str], chips: Vec<Chip>) -> RowView {
        RowView {
            id: id.to_string().into(),
            kind: NodeKind::Commit,
            lane: 0,
            color: 1,
            segments: Vec::new(),
            summary: SharedString::default(),
            author: SharedString::default(),
            date: SharedString::default(),
            time: 0,
            author_time: 0,
            sha: SharedString::default(),
            initials: SharedString::default(),
            avatar: 0,
            chips,
            worktree: None,
            email: String::new(),
            parents: parents.iter().map(|p| p.to_string()).collect(),
            stash_branch: None,
            mr_refs: Vec::new(),
            body: SharedString::default(),
            wip: None,
            collapsed: None,
            fold: None,
            ghosts: Vec::new(),
        }
    }

    fn local(name: &str, head: bool) -> Chip {
        Chip {
            name: name.to_string().into(),
            head,
            local: true,
            remote: false,
            tag: false,
            remotes: Vec::new(),
            worktree: None,
            mismatch: None,
            ..Default::default()
        }
    }

    #[test]
    fn the_trunk_claims_its_history_before_a_branch_forked_off_it() {
        // hotfix forked from main's tip and is the newer one: main keeps what's below.
        let rows = vec![
            row("h", &["m"], vec![local("hotfix", false)]),
            row("m", &["a"], vec![local("main", true)]),
            row("a", &["b"], vec![]),
            row("b", &[], vec![]),
        ];
        let m = branch_membership(&rows, &[]);
        assert_eq!(m[0], None, "a tip is no member of its own branch");
        assert_eq!(m[1], None);
        assert_eq!(m[2].as_ref().map(|m| m.name.clone()), Some("main".into()));
        assert_eq!(m[3].as_ref().map(|m| m.full_ref.clone()), Some("refs/heads/main".to_string()));
    }

    #[test]
    fn a_remote_branch_gets_what_nobody_else_claimed() {
        let origin = Chip {
            name: "main".into(),
            head: false,
            local: false,
            remote: true,
            tag: false,
            remotes: vec![("origin".into(), "refs/remotes/origin/main".into())],
            worktree: None,
            mismatch: None,
            ..Default::default()
        };
        let rows =
            vec![row("o", &["l"], vec![origin]), row("l", &["a"], vec![local("main", true)]), row("a", &[], vec![])];
        let m = branch_membership(&rows, &[]);
        assert_eq!(m[2].as_ref().map(|m| m.name.clone()), Some("main".into()), "the local one first");
        assert_eq!(m[0], None);
    }

    #[test]
    fn a_tag_never_claims() {
        let tag = Chip {
            name: "v1".into(),
            head: false,
            local: false,
            remote: false,
            tag: true,
            remotes: Vec::new(),
            worktree: None,
            mismatch: None,
            ..Default::default()
        };
        let rows = vec![row("t", &["a"], vec![tag]), row("a", &[], vec![])];
        assert_eq!(branch_membership(&rows, &[]), vec![None, None]);
    }
}

#[cfg(test)]
mod commit_after_wip_tests {
    use super::*;
    use std::prelude::v1::test;

    fn row(id: &str, kind: NodeKind, parents: &[&str], worktree: Option<&str>) -> RowView {
        RowView {
            id: id.to_string().into(),
            kind,
            lane: 0,
            color: 0,
            segments: Vec::new(),
            summary: SharedString::default(),
            author: SharedString::default(),
            date: SharedString::default(),
            time: 0,
            author_time: 0,
            sha: SharedString::default(),
            initials: SharedString::default(),
            avatar: 0,
            chips: Vec::new(),
            worktree: worktree.map(str::to_string),
            email: String::new(),
            parents: parents.iter().map(|p| p.to_string()).collect(),
            stash_branch: None,
            mr_refs: Vec::new(),
            body: SharedString::default(),
            wip: None,
            collapsed: None,
            fold: None,
            ghosts: Vec::new(),
        }
    }

    fn graph(rows: Vec<RowView>, head: &str, branch: &str) -> GraphView {
        let by_sha: HashMap<String, usize> = rows.iter().enumerate().map(|(i, r)| (r.id.to_string(), i)).collect();
        GraphView {
            reword: Default::default(),
            rows,
            max_lanes: 1,
            head_row: None,
            head_branch: SharedString::default(),
            truncated: false,
            by_sha,
            head_sha: Some(head.to_string()),
            worktrees: vec![gitvolt_graph::GraphWorktree {
                path: "/w".into(),
                branch: Some(branch.into()),
                head: Some(head.into()),
                is_main: true,
                locked: false,
                in_progress: None,
            }],
            in_progress: Default::default(),
            membership: Vec::new(),
            pinned_refs: Vec::new(),
            open_worktree: None,
            view: None,
            fork: None,
        }
    }

    #[test]
    fn a_commit_made_on_the_wips_head_takes_its_place_and_an_amend_too() {
        let before = graph(
            vec![
                row("wip:/w", NodeKind::Wip, &["b"], Some("/w")),
                row("b", NodeKind::Commit, &["a"], None),
                row("a", NodeKind::Commit, &[], None),
            ],
            "b",
            "refs/heads/main",
        );
        let committed = graph(
            vec![
                row("c", NodeKind::Commit, &["b"], None),
                row("b", NodeKind::Commit, &["a"], None),
                row("a", NodeKind::Commit, &[], None),
            ],
            "c",
            "refs/heads/main",
        );
        assert_eq!(before.commit_after_wip(&committed, "/w", "/w"), Some(0));
        let amended = graph(
            vec![row("b2", NodeKind::Commit, &["a"], None), row("a", NodeKind::Commit, &[], None)],
            "b2",
            "refs/heads/main",
        );
        assert_eq!(before.commit_after_wip(&amended, "/w", "/w"), Some(0), "an amend's parent is the old HEAD's");
        let switched = graph(
            vec![row("c", NodeKind::Commit, &["b"], None), row("b", NodeKind::Commit, &["a"], None)],
            "c",
            "refs/heads/other",
        );
        assert_eq!(before.commit_after_wip(&switched, "/w", "/w"), None, "a checkout elsewhere isn't a commit");
        let reset = graph(vec![row("a", NodeKind::Commit, &[], None)], "a", "refs/heads/main");
        assert_eq!(before.commit_after_wip(&reset, "/w", "/w"), None, "a reset back isn't either");
    }
}
