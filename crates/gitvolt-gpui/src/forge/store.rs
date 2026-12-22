//! One tab's forge state (`mrStore.ts`), kept in memory: the poller fills it. Answers go in only when they differ, so a poll
//! that found nothing new draws nothing.

use crate::model::Chip;
use gitvolt_core::forge::ForgeKind;
use gitvolt_core::forge::types::{ForgeDiscussion, ForgeMr, ForgeMrDetail, ForgeProject, MrFilter, RateLimitState};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MrList {
    kind: ForgeKind,
    remote: String,
    project: ForgeProject,
    pub(crate) filter: MrFilter,
    pub(crate) mrs: Vec<ForgeMr>,
    fetched_at: i64,
    pub(crate) poll_interval_secs: Option<u32>,
    #[serde(default)]
    pub(crate) rate_limit: Option<RateLimitState>,
}

impl MrList {
    /// The same list, whatever it says about when it was read.
    pub(crate) fn same_as(&self, other: &MrList) -> bool {
        self.kind == other.kind
            && self.remote == other.remote
            && self.project == other.project
            && self.filter == other.filter
            && self.mrs == other.mrs
            && self.poll_interval_secs == other.poll_interval_secs
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RefMr {
    pub(crate) remote_ref: String,
    pub(crate) mr: ForgeMr,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BranchMrs {
    kind: ForgeKind,
    remote: String,
    pub(crate) mrs: Vec<RefMr>,
    #[serde(default)]
    pub(crate) history: Vec<RefMr>,
    #[serde(default)]
    pub(crate) poll_interval_secs: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CachedMrs {
    pub(crate) kind: ForgeKind,
    pub(crate) remote: String,
    pub(crate) project: ForgeProject,
    pub(crate) list: Option<MrList>,
    pub(crate) badges: Option<BranchMrs>,
    pub(crate) saved_at: i64,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RemoteProject {
    pub(crate) remote: String,
    pub(crate) host: Option<String>,
    pub(crate) path: Option<String>,
    pub(crate) account: Option<ForgeKind>,
    /// Which of the host's accounts is used (`ForgeAccount.id`).
    pub(crate) account_id: Option<String>,
    pub(crate) project: Option<ForgeProject>,
    pub(crate) error: Option<String>,
    /// A remote repository's: the forge isn't asked until the user agrees (`ForgeAsk`).
    #[serde(default)]
    pub(crate) confirm: bool,
}

/// A remote repository's target project the forge hasn't been asked about: its remotes are the agent's word, so the
/// section asks first whether the user's account may be used for it on that machine (`remoteForgeProjects`).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ForgeAsk {
    pub(crate) kind: ForgeKind,
    pub(crate) host: String,
    pub(crate) path: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RepoProjects {
    pub(crate) remotes: Vec<RemoteProject>,
    pub(crate) target: Option<String>,
    pub(crate) target_chosen: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct Fresh<T> {
    pub(crate) value: T,
}

/// What a refresh button is fetching now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Refreshing {
    List,
    Mr(u64),
}

/// A file, and where in it: `note_line`.
type NoteAt = (String, Option<(bool, u32, Option<u32>)>);

pub(crate) struct TabForge {
    /// The kind of the account behind the repo's target project; `None`: no MR/PR UI for this repo.
    pub(crate) kind: Option<ForgeKind>,
    /// Asking before the forge is asked about a remote repository's project (`ForgeAsk`).
    pub(crate) confirm: Option<ForgeAsk>,
    pub(crate) remote: Option<String>,
    pub(crate) project: Option<ForgeProject>,
    /// The remotes with a project on the target's host.
    pub(crate) mapped: Vec<String>,
    pub(crate) target: Option<String>,
    pub(crate) target_chosen: bool,
    pub(crate) remote_errors: HashMap<String, String>,
    pub(crate) owner_avatars: HashMap<String, String>,
    /// When an expired signed picture last asked for the bodies again.
    pub(crate) signed_refreshed_at: Option<i64>,
    pub(crate) me: Option<String>,
    /// The account behind the target project (`ForgeAccount.id`): the repository's chosen one on the host, else the host's default.
    pub(crate) account_id: Option<String>,
    /// Remote-tracking ref → its MR/PR: the badges. Shared, as are `details` and `discussions`: what a frame copies of
    /// them (the sidebar's rows, the cards) is a pointer; a change copies them once (`Rc::make_mut`).
    pub(crate) by_ref: Rc<BTreeMap<String, ForgeMr>>,
    /// Merged or closed ones that badge nothing: a stack's walk reads them.
    pub(crate) history: BTreeMap<String, ForgeMr>,
    /// Local branch ref → its upstream, as the badges were read.
    pub(crate) upstreams: BTreeMap<String, String>,
    pub(crate) filter: MrFilter,
    pub(crate) filter_read: bool,
    pub(crate) list: Option<MrList>,
    pub(crate) details: Rc<HashMap<u64, ForgeMrDetail>>,
    pub(crate) detail_errors: HashMap<u64, String>,
    pub(crate) discussions: Rc<HashMap<u64, Vec<ForgeDiscussion>>>,
    /// When a detail was last read or failed, ms: a hover card asks again once it's old.
    pub(crate) fresh_at: HashMap<u64, i64>,
    pub(crate) loading: Vec<u64>,
    /// GitVolt's forge writes answered so far: a read that began before one may predate it.
    pub(crate) write_epoch: u64,
    pub(crate) activated_at: Option<i64>,
    /// The next poll asks the forges again (an account was added or removed).
    pub(crate) recheck: bool,
    /// The MR/PR the tab's view shows.
    pub(crate) open_mr: Option<u64>,
    /// When the last poll's list answered, ms.
    pub(crate) updated_at: Option<i64>,
    /// The last poll's failure; what's shown stays.
    pub(crate) error: Option<String>,
    /// The badges' own failure (the poll's list still answered): their next answer clears it, a poll that doesn't ask
    /// them (a fast one) leaves it.
    pub(crate) badges_error: Option<String>,
    pub(crate) limited_until: Option<i64>,
    pub(crate) cached_at: Option<i64>,
    pub(crate) failures: u32,
    pub(crate) refreshing: Vec<Refreshing>,
    pub(crate) review: Option<super::review::ReviewSession>,
    /// The refs a review's diff was last read for.
    pub(crate) review_refs: Option<String>,
    /// After-merge flows running now: merged MRs/PRs' numbers.
    pub(crate) stack_running: std::collections::HashSet<u64>,
    /// The compare last looked at, for `forge_watch_compare`.
    pub(crate) compare_seen: Option<(String, Option<String>)>,
    /// A head Compare fetched into a ref of its own: the MR/PR, the head, and whether its compare has shown.
    pub(crate) compare_ref: Option<(u64, String, bool)>,
    /// The project's merge settings by remote; a failure is asked again after the next poll.
    pub(crate) settings: HashMap<String, gitvolt_core::forge::types::ForgeProjectSettings>,
    pub(crate) settings_asked: HashMap<String, Option<i64>>,
    pub(crate) settings_error: Option<String>,
    /// Behind its target, as the commits say, by target tip and head: `None`: asked, no answer yet; `Some(None)`: can't
    /// tell.
    pub(crate) behind: HashMap<String, Option<Option<bool>>>,
    /// How many reviewers and assignees the target's MRs may have.
    pub(crate) limits: Option<gitvolt_core::forge::types::PeopleLimits>,
    pub(crate) limits_asked: bool,
    pub(crate) people_queue: std::collections::VecDeque<super::mrview::actions::PeopleWrite>,
    pub(crate) people_busy: bool,
    /// Each note's reaction writes, by MR/PR and note, the first one sent.
    pub(crate) react_queues: HashMap<(u64, String), std::collections::VecDeque<super::mrview::thread::ReactWrite>>,
    /// A note's `file:line` asked to open once the compare's files are read.
    pub(crate) note_after_compare: Option<NoteAt>,
    pub(crate) review_ui: super::review::zones::ReviewUi,
    /// The graph's Pipeline status column.
    pub(crate) pipelines: super::pipelines::Pipelines,
    pub(crate) lent_merge: Option<u64>,
    pub(crate) lent_update: Option<u64>,
}

impl Default for TabForge {
    fn default() -> Self {
        Self {
            stack_running: Default::default(),
            compare_seen: None,
            account_id: None,
            kind: None,
            confirm: None,
            remote: None,
            project: None,
            mapped: Vec::new(),
            target: None,
            target_chosen: false,
            remote_errors: HashMap::new(),
            owner_avatars: HashMap::new(),
            signed_refreshed_at: None,
            me: None,
            by_ref: Rc::default(),
            history: BTreeMap::new(),
            upstreams: BTreeMap::new(),
            filter: MrFilter::All,
            filter_read: false,
            list: None,
            details: Rc::default(),
            detail_errors: HashMap::new(),
            discussions: Rc::default(),
            fresh_at: HashMap::new(),
            loading: Vec::new(),
            write_epoch: 0,
            activated_at: None,
            recheck: false,
            open_mr: None,
            updated_at: None,
            error: None,
            badges_error: None,
            limited_until: None,
            cached_at: None,
            failures: 0,
            refreshing: Vec::new(),
            review: None,
            review_refs: None,
            compare_ref: None,
            settings: HashMap::new(),
            settings_asked: HashMap::new(),
            settings_error: None,
            behind: HashMap::new(),
            limits: None,
            limits_asked: false,
            people_queue: Default::default(),
            people_busy: false,
            react_queues: HashMap::new(),
            note_after_compare: None,
            review_ui: Default::default(),
            pipelines: Default::default(),
            lent_merge: None,
            lent_update: None,
        }
    }
}

/// `v`, set if it differs; whether it did.
pub(crate) fn put<T: PartialEq>(at: &mut T, v: T) -> bool {
    if *at == v {
        false
    } else {
        *at = v;
        true
    }
}

impl TabForge {
    /// A chip's or a branch's MR/PR: through one of its remote refs (`via` that ref), else through its local branch's
    /// upstream (`via` "local"). The badge takes the place of that ref's icon.
    pub(crate) fn mr_for_chip(&self, c: &Chip) -> Option<(&ForgeMr, String)> {
        for (_, full) in &c.remotes {
            if let Some(mr) = self.by_ref.get(full) {
                return Some((mr, full.clone()));
            }
        }
        if c.local {
            let local = format!("refs/heads/{}", c.name);
            if let Some(mr) = self.upstreams.get(&local).and_then(|u| self.by_ref.get(u)) {
                return Some((mr, "local".to_string()));
            }
        }
        None
    }

    /// An MR/PR by number from what's loaded: its detail, the list, a badge.
    pub(crate) fn known_mr(&self, n: u64) -> Option<&ForgeMr> {
        self.details
            .get(&n)
            .map(|d| &d.mr)
            .or_else(|| self.list.as_ref()?.mrs.iter().find(|m| m.number == n))
            .or_else(|| self.by_ref.values().find(|m| m.number == n))
    }
}

/// The local branches' upstreams, newest tip first; first of all, the target branches of open MRs/PRs from
/// local branches that have no local branch (a stack's merged bottom whose branch was deleted after the merge) (web: `upstreamRefsOf`).
pub(crate) fn upstream_refs_of(sidebar: &Value, f: Option<&TabForge>) -> (Vec<String>, BTreeMap<String, String>) {
    let locals = sidebar["locals"].as_array().map_or(&[][..], Vec::as_slice);
    let asked = |l: &Value| {
        l["upstream"]
            .as_str()
            .map(str::to_string)
            .or_else(|| l["pushTarget"].as_str().map(|p| format!("refs/remotes/{p}")))
    };
    let mut with_ref: Vec<(&Value, String)> = locals.iter().filter_map(|l| Some((l, asked(l)?))).collect();
    with_ref.sort_by_key(|(l, _)| std::cmp::Reverse(l["tipTime"].as_i64().unwrap_or(0)));
    let mut refs: Vec<String> = Vec::new();
    if let Some(f) = f
        && let Some(remote) = &f.remote
    {
        for l in locals {
            let name = l["name"].as_str().unwrap_or_default();
            let full = l["fullName"].as_str().unwrap_or_default();
            let mr = f
                .upstreams
                .get(full)
                .and_then(|u| f.by_ref.get(u))
                .or_else(|| f.by_ref.get(&format!("refs/remotes/{remote}/{name}")));
            let Some(mr) = mr.filter(|m| {
                matches!(
                    m.state,
                    gitvolt_core::forge::types::MrState::Open | gitvolt_core::forge::types::MrState::Draft
                )
            }) else {
                continue;
            };
            let t = &mr.target_branch;
            let has_local = locals.iter().any(|x| x["name"].as_str() == Some(t));
            if !has_local && f.project.as_ref().and_then(|p| p.default_branch.as_ref()) != Some(t) {
                refs.push(format!("refs/remotes/{remote}/{t}"));
            }
        }
    }
    for (_, r) in &with_ref {
        if !refs.contains(r) {
            refs.push(r.clone());
        }
    }
    let upstreams =
        with_ref.iter().map(|(l, r)| (l["fullName"].as_str().unwrap_or_default().to_string(), r.clone())).collect();
    (refs, upstreams)
}

impl TabForge {
    /// A poll's list answered: what's shown is fresh, and the poll's failure, if one was said, is over.
    pub(crate) fn polled(&mut self, now_ms: i64, limited_until: Option<i64>) {
        self.updated_at = Some(now_ms);
        self.limited_until = limited_until;
        self.cached_at = None;
        self.error = None;
        self.failures = 0;
    }
}

/// Why what's shown may be old; `None` when the last poll worked (web: `staleText`). `badges`: the section's note, which
/// says the badges failed too; the MR/PR view's doesn't (they aren't the view's).
pub(crate) fn stale_text(f: &TabForge, now_ms: i64, badges: bool) -> Option<String> {
    let ago = |ms: i64| crate::format::relative_time(ms / 1000, now_ms as f64 / 1000.);
    let updated = f.updated_at.map_or(String::new(), |u| format!(" Last updated {}", ago(u)));
    if let Some(until) = f.limited_until.filter(|u| *u > now_ms) {
        use chrono::TimeZone;
        let hhmm =
            chrono::Local.timestamp_millis_opt(until).single().map_or(String::new(), |t| t.format("%H:%M").to_string());
        return Some(format!("Rate limited until {hhmm}.{updated}"));
    }
    if let Some(e) = &f.error {
        return Some(format!("Couldn't refresh: {e}.{updated}"));
    }
    if let Some(e) = f.badges_error.as_ref().filter(|_| badges) {
        let kind = f.kind.unwrap_or(ForgeKind::GitLab);
        return Some(format!("Couldn't refresh the branches' {}s: {e}.", super::text::mr_long_noun(kind)));
    }
    f.cached_at.map(|c| format!("Updated {}", ago(c)))
}

/// A section's words when it has no rows.
pub(crate) fn empty_text(kind: ForgeKind, f: &TabForge) -> String {
    if f.list.is_none() {
        return f.error.as_ref().map_or("Loading…".to_string(), |e| format!("Couldn't load: {e}"));
    }
    match f.filter {
        MrFilter::Mine => "None of yours are open".to_string(),
        MrFilter::ReviewRequested => "No reviews requested from you".to_string(),
        MrFilter::All => format!("No open {}", super::text::mr_section_label(kind).to_lowercase()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::prelude::v1::test;

    #[test]
    fn the_badges_ask_for_upstreams_newest_first_and_a_pushed_branch_too() {
        let sidebar = json!({ "locals": [
            { "name": "old", "fullName": "refs/heads/old", "upstream": "refs/remotes/origin/old", "tipTime": 1 },
            { "name": "new", "fullName": "refs/heads/new", "upstream": "refs/remotes/origin/new", "tipTime": 9 },
            { "name": "pushed", "fullName": "refs/heads/pushed", "pushTarget": "origin/pushed", "tipTime": 5 },
            { "name": "alone", "fullName": "refs/heads/alone", "tipTime": 7 },
        ] });
        let (refs, up) = upstream_refs_of(&sidebar, None);
        assert_eq!(refs, ["refs/remotes/origin/new", "refs/remotes/origin/pushed", "refs/remotes/origin/old"]);
        assert_eq!(up["refs/heads/pushed"], "refs/remotes/origin/pushed");
        assert!(!up.contains_key("refs/heads/alone"));
    }

    #[test]
    fn a_stale_note_says_why_or_nothing() {
        let mut f = TabForge::default();
        assert_eq!(stale_text(&f, 1000, true), None);
        f.error = Some("down".into());
        f.updated_at = Some(0);
        assert!(stale_text(&f, 120_000, true).unwrap().starts_with("Couldn't refresh: down. Last updated"));
        f.error = None;
        f.cached_at = Some(0);
        assert!(stale_text(&f, 120_000, true).unwrap().starts_with("Updated "));
    }

    #[test]
    fn a_poll_whose_list_answers_ends_its_note_and_failed_badges_say_only_theirs() {
        let mut f = TabForge { kind: Some(ForgeKind::GitHub), ..Default::default() };
        f.error = Some("Couldn't reach git.example.com: timeout: resolve".into());
        f.failures = 2;
        f.updated_at = Some(0);
        // The next poll: its badges failed, its list answered.
        f.badges_error = Some("timed out".into());
        f.polled(120_000, None);
        assert_eq!((f.error.as_deref(), f.failures, f.updated_at), (None, 0, Some(120_000)));
        // Not "Couldn't refresh: …. Last updated just now": the list did refresh.
        assert_eq!(
            stale_text(&f, 120_000, true).as_deref(),
            Some("Couldn't refresh the branches' pull requests: timed out.")
        );
        assert_eq!(stale_text(&f, 120_000, false), None, "the badges aren't the MR/PR view's");
        f.badges_error = None;
        assert_eq!(stale_text(&f, 120_000, true), None);
    }
}
