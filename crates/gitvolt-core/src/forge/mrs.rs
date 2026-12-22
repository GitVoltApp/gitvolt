//! A repository's merge requests. Every call goes to the project the
//! repository's MRs/PRs target (`RepoProjects.target`), through its account's provider, and
//! records what the answer says about the account (Settings › Accounts shows it):
//! - `branch_mrs`, the badges: one list of open MRs/PRs, mapped to the remote-tracking refs of the
//!   remotes their source projects are on, then a lookup in any state for each asked ref the list
//!   didn't cover (newest first, at most `BRANCH_LOOKUPS`), kept until the ref moves or the
//!   answer ages out (`forge::cache`); a ref that leaves the open list is asked at once. The target project's default branch
//!   and the stack base are never looked up in any state, and a merged or closed MR/PR badges a ref
//!   only while that ref's tip is still its head (`BadgeRefs`); the others go to `history`;
//! - `mr_list`, the sidebar section (Mine / Review requested / All);
//! - `mr_detail`, `mr_discussions`, the hover card and the MR/PR view;
//! - `commit_pipelines`, the graph's Pipeline status column;
//! - the writes (remote actions, not journaled). Empty text is refused here, before
//!   the forge is asked.

use crate::error::{ErrorDetail, GbError, GbErrorKind};
use crate::forge::cache::{RefLookup, StoredList, cache_key};
use crate::forge::hub::ForgeHub;
use crate::forge::*;
use crate::payload::RemotePayload;
use crate::settings::SettingsStore;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use ts_rs::TS;

/// Refs the open list didn't cover, looked up one by one, at most this many per poll; their
/// answers are kept (`forge::cache`), so a steady poll asks none.
pub const BRANCH_LOOKUPS: usize = 25;

pub const NO_TARGET: &str = "This repository has no remote on a forge account: add one in Settings › Accounts";

/// Where a repository's MRs/PRs are, and the provider to ask.
pub struct MrTarget {
    pub key: AccountKey,
    pub provider: Arc<dyn ForgeProvider>,
    pub project: ForgeProject,
    pub remote: String,
}

/// The sidebar section's list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct MrList {
    pub kind: ForgeKind,
    /// The remote whose project the list is of.
    pub remote: String,
    pub project: ForgeProject,
    pub filter: MrFilter,
    pub mrs: Vec<ForgeMr>,
    #[ts(type = "number")]
    pub fetched_at: i64,
    pub poll_interval_secs: Option<u32>,
    /// The account's rate limit after this list (the poller paces on it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub rate_limit: Option<RateLimitState>,
}

/// One badge: an MR/PR and the remote-tracking ref of its source branch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RefMr {
    /// `refs/remotes/<remote>/<branch>`.
    pub remote_ref: String,
    pub mr: ForgeMr,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct BranchMrs {
    pub kind: ForgeKind,
    pub remote: String,
    /// The badges.
    pub mrs: Vec<RefMr>,
    /// Merged or closed MRs/PRs the lookups found whose ref moved on since (or whose tip isn't
    /// known: its branch is gone here): no badge, but the stack walk and after-merge flow read
    /// them (a stack's merged bottom whose branch was deleted after the merge).
    pub history: Vec<RefMr>,
    #[ts(type = "number")]
    pub fetched_at: i64,
    pub poll_interval_secs: Option<u32>,
}

/// A filter's name in the cache's lists.
pub fn filter_name(f: MrFilter) -> &'static str {
    match f {
        MrFilter::All => "all",
        MrFilter::Mine => "mine",
        MrFilter::ReviewRequested => "reviewRequested",
    }
}

/// Commits one `commit_pipelines` answers for at most: more than a screen has rows.
pub const PIPELINE_SHAS: usize = 200;

/// The graph's pipelines for the commits asked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CommitPipelines {
    /// Commit → its pipeline, for each that has one.
    pub pipelines: std::collections::BTreeMap<String, CommitPipeline>,
    /// Why some couldn't be read now (what's here is the last read).
    pub error: Option<String>,
    /// The budget it came out of (the poller paces on it).
    pub rate_limit: Option<RateLimitState>,
}

/// The commit ids in `shas`, each once and at most `PIPELINE_SHAS`. A remote repository's are its agent's word, and
/// they go into the forge's URLs and queries: anything but a whole hex id is dropped.
fn commit_ids(shas: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    shas.into_iter()
        .filter(|s| matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(|s| s.to_ascii_lowercase())
        .filter(|s| seen.insert(s.clone()))
        .take(PIPELINE_SHAS)
        .collect()
}

/// `refs/remotes/<remote>/<branch>` → (remote, branch), with the longest remote name that fits
/// (a remote's name may hold a `/`).
pub fn split_remote_ref<'a>(full: &'a str, remotes: &[&str]) -> Option<(&'a str, &'a str)> {
    let rest = full.strip_prefix("refs/remotes/")?;
    remotes
        .iter()
        .filter(|r| rest.len() > r.len() + 1 && rest.starts_with(**r) && rest.as_bytes()[r.len()] == b'/')
        .max_by_key(|r| r.len())
        .map(|r| (&rest[..r.len()], &rest[r.len() + 1..]))
}

/// What the repository says about the refs the badges are for. Serde: a remote agent's (`FactsAsk::BadgeRefs`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BadgeRefs {
    /// A remote-tracking ref's current tip: its own commit, or when it's gone (its branch deleted
    /// after a merge), those of the local branches that track it or push to it.
    pub tips: HashMap<String, Vec<String>>,
    /// The stack base, `refs/remotes/<remote>/<branch>`: never looked up in any state.
    pub stack_base: Option<String>,
}

impl BadgeRefs {
    /// An open MR/PR badges its ref; a merged or closed one only while its head is that ref's tip.
    fn badges(&self, remote_ref: &str, mr: &ForgeMr) -> bool {
        if matches!(mr.state, MrState::Open | MrState::Draft) {
            return true;
        }
        let Some(head) = mr.head_sha.as_deref() else { return false };
        self.tips.get(remote_ref).is_some_and(|tips| tips.iter().any(|t| t.eq_ignore_ascii_case(head)))
    }
}

/// The trunk branches `stackBase` (ui/src/stacks/detect.ts) falls back to.
const TRUNKS: [&str; 3] = ["main", "master", "trunk"];

/// `BadgeRefs` for `asked` (the remote-tracking refs the badges are asked for), read from the repository.
pub fn badge_refs(repo: &gix::Repository, asked: &[String]) -> Result<BadgeRefs, GbError> {
    use crate::refs::RefKind;
    let rr = crate::refs::read_refs(repo)?;
    let remote_tips: HashMap<&str, String> = rr
        .refs
        .iter()
        .filter(|r| matches!(r.kind, RefKind::Remote { .. }))
        .map(|r| (r.full_name.as_str(), r.target.to_hex().to_string()))
        .collect();
    let locals: Vec<&crate::refs::RefInfo> = rr.refs.iter().filter(|r| r.kind == RefKind::Local).collect();
    // Each local branch's push target, read once and only when an asked ref has no remote tip.
    let pushes = std::cell::OnceCell::new();
    let push_of = || -> &Vec<Option<String>> {
        pushes.get_or_init(|| {
            locals
                .iter()
                .map(|l| {
                    crate::write::sync::push_target(repo, &l.short_name)
                        .map(|t| format!("refs/remotes/{}/{}", t.remote, t.branch))
                })
                .collect()
        })
    };
    let mut tips = HashMap::new();
    for want in asked {
        let found = match remote_tips.get(want.as_str()) {
            Some(tip) => vec![tip.clone()],
            None => locals
                .iter()
                .zip(push_of())
                .filter(|(l, push)| {
                    l.upstream.as_deref() == Some(want.as_str()) || push.as_deref() == Some(want.as_str())
                })
                .map(|(l, _)| l.target.to_hex().to_string())
                .collect(),
        };
        tips.insert(want.clone(), found);
    }
    // `stackBase`: a remote's default branch, origin first; else `<remote>/main|master|trunk`.
    use gix::bstr::ByteSlice;
    let mut names: Vec<String> = repo.remote_names().into_iter().map(|n| n.to_str_lossy().into_owned()).collect();
    names.sort_by(|a, b| (a != "origin").cmp(&(b != "origin")).then_with(|| a.cmp(b)));
    let stack_base = names
        .iter()
        .find_map(|n| rr.remote_heads.get(n).filter(|d| remote_tips.contains_key(d.as_str())).cloned())
        .or_else(|| {
            names.iter().find_map(|n| {
                TRUNKS.iter().map(|b| format!("refs/remotes/{n}/{b}")).find(|r| remote_tips.contains_key(r.as_str()))
            })
        });
    Ok(BadgeRefs { tips, stack_base })
}

/// The badges' placement, without a request: which refs the open list covers, which it doesn't
/// (`wanted`: their lookups in any state answer for them), and where each MR/PR goes.
struct BadgePlan {
    /// The open list's refs.
    covered: HashSet<String>,
    /// (ref, remote, branch) for each asked ref the open list doesn't cover, but the trunks.
    wanted: Vec<(String, String, String)>,
    on_host: Vec<(String, String)>,
}

impl BadgePlan {
    /// `on_host`: the remotes on the target's host whose project is known, (remote, project path).
    fn new(
        target: &ForgeProject,
        open: &[ForgeMr],
        on_host: &[(String, String)],
        refs: &[String],
        repo: &BadgeRefs,
    ) -> Self {
        // Never looked up in any state: the target project's default branch (on each remote of
        // that project) and the stack base. An open MR/PR from one still badges it (the open list:
        // a contributor's PR from their fork's `main`, which is their stack base).
        let mut trunks: HashSet<String> = repo.stack_base.iter().cloned().collect();
        if let Some(d) = &target.default_branch {
            trunks.extend(
                on_host.iter().filter(|(_, path)| *path == target.path).map(|(r, _)| format!("refs/remotes/{r}/{d}")),
            );
        }
        let covered: HashSet<String> = open
            .iter()
            .flat_map(|mr| {
                on_host
                    .iter()
                    .filter(|(_, path)| *path == mr.source_project)
                    .map(|(remote, _)| format!("refs/remotes/{remote}/{}", mr.source_branch))
            })
            .collect();
        let names: Vec<&str> = on_host.iter().map(|(r, _)| r.as_str()).collect();
        let wanted = refs
            .iter()
            .filter(|r| !covered.contains(*r) && !trunks.contains(*r))
            .filter_map(|r| {
                split_remote_ref(r, &names).map(|(remote, branch)| (r.clone(), remote.to_string(), branch.to_string()))
            })
            .collect();
        Self { covered, wanted, on_host: on_host.to_vec() }
    }

    /// The badges and the history: the open list's, then the wanted refs' lookups.
    fn place(
        &self,
        open: &[ForgeMr],
        known: &std::collections::BTreeMap<String, RefLookup>,
        repo: &BadgeRefs,
    ) -> (Vec<RefMr>, Vec<RefMr>) {
        let (mut out, mut history) = (Vec::new(), Vec::new());
        let mut put = |remote_ref: String, mr: ForgeMr| {
            let to = if repo.badges(&remote_ref, &mr) { &mut out } else { &mut history };
            to.push(RefMr { remote_ref, mr });
        };
        for mr in open {
            for (remote, _) in self.on_host.iter().filter(|(_, path)| *path == mr.source_project) {
                put(format!("refs/remotes/{remote}/{}", mr.source_branch), mr.clone());
            }
        }
        for (full, _, _) in &self.wanted {
            if let Some(mr) = known.get(full).and_then(|l| l.mr.clone()) {
                put(full.clone(), mr);
            }
        }
        (out, history)
    }
}

/// What the last session saw (`ForgeHub::cached_mrs`): shown at once on launch, marked stale,
/// until the first poll revalidates it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CachedMrs {
    pub kind: ForgeKind,
    pub remote: String,
    pub project: ForgeProject,
    pub list: Option<MrList>,
    pub badges: Option<BranchMrs>,
    /// Unix seconds: when the oldest of them was read.
    #[ts(type = "number")]
    pub saved_at: i64,
}

fn refuse(message: &str) -> GbError {
    GbError::new(GbErrorKind::InvalidInput, message)
}

impl ForgeHub {
    /// The repository's target project. Without a target, the first remote with an account says
    /// why (its project wasn't found, its token was refused…); without one, `NO_TARGET`.
    pub async fn mr_target(&self, store: &Arc<SettingsStore>, remotes: &[RemotePayload]) -> Result<MrTarget, GbError> {
        let rp = self.repo_projects(store, remotes, false).await;
        let remote = rp
            .target
            .clone()
            .or_else(|| rp.remotes.iter().find(|r| r.account.is_some()).map(|r| r.remote.clone()))
            .ok_or_else(|| refuse(NO_TARGET))?;
        let (key, provider, project) = self.project_for_remote(store, remotes, &remote).await?;
        self.restore_responses(&key, &provider, &project);
        Ok(MrTarget { key, provider, project, remote })
    }

    /// The first use of a project this run: its provider gets the answers the last run kept, so
    /// its first requests are conditional (`If-None-Match`).
    fn restore_responses(&self, key: &AccountKey, provider: &Arc<dyn ForgeProvider>, project: &ForgeProject) {
        let ck = cache_key(key, &project.path);
        if self.restored.lock().expect("restored poisoned").insert(ck.clone()) {
            let entries = self.cache.with(&ck, |c| c.responses.clone());
            if !entries.is_empty() {
                provider.import_responses(entries);
            }
        }
    }

    /// The list for `filter` and the badges as the last session (or poll) left them, for the
    /// repository's target as it's chosen now: no request at all (projects, accounts and lists
    /// from the cache; `None` without them). The badges are placed for the refs' tips now.
    pub fn cached_mrs(
        &self,
        store: &Arc<SettingsStore>,
        remotes: &[RemotePayload],
        refs: &[String],
        repo: &BadgeRefs,
        filter: MrFilter,
    ) -> Option<CachedMrs> {
        let profile = store.profile_accounts();
        let known = |r: &RemotePayload| -> Option<(AccountKey, ForgeProject)> {
            let account = crate::forge::hub::account_for_selected(
                &profile.forge_accounts,
                r.host.as_deref()?,
                r.account.as_deref(),
            )?;
            let key = Self::key_for(&profile.id, account);
            let project = self.cache.with(&cache_key(&key, r.path.as_deref()?), |c| c.project.clone())?;
            Some((key, project))
        };
        let list: Vec<crate::forge::hub::RemoteProject> = remotes
            .iter()
            .map(|r| {
                let account = r.host.as_deref().and_then(|h| {
                    crate::forge::hub::account_for_selected(&profile.forge_accounts, h, r.account.as_deref())
                });
                crate::forge::hub::RemoteProject {
                    remote: r.name.clone(),
                    host: r.host.clone(),
                    path: r.path.clone(),
                    account: account.map(|a| a.kind),
                    account_id: account.map(|a| a.id.clone()),
                    project: account.and_then(|_| known(r)).map(|(_, p)| p),
                    error: None,
                    confirm: false,
                }
            })
            .collect();
        let remote = crate::forge::hub::target_remote(&list, remotes.iter().find(|r| r.main).map(|r| r.name.as_str()))?;
        let (key, project) = known(remotes.iter().find(|r| r.name == remote)?)?;
        let on_host: Vec<(String, String)> = list
            .iter()
            .filter_map(|r| {
                r.project.as_ref().filter(|p| p.host == project.host).map(|p| (r.remote.clone(), p.path.clone()))
            })
            .collect();
        let ck = cache_key(&key, &project.path);
        let (stored, open, lookups, saved_at) = self
            .cache
            .with(&ck, |c| (c.lists.get(filter_name(filter)).cloned(), c.open.clone(), c.lookups.clone(), c.saved_at));
        if stored.is_none() && open.is_none() {
            return None;
        }
        let list = stored.map(|l| MrList {
            kind: project.kind,
            remote: remote.clone(),
            project: project.clone(),
            filter,
            mrs: l.mrs,
            fetched_at: l.fetched_at,
            poll_interval_secs: None,
            rate_limit: None,
        });
        let badges = open.map(|o| {
            let plan = BadgePlan::new(&project, &o.mrs, &on_host, refs, repo);
            let (mrs, history) = plan.place(&o.mrs, &lookups, repo);
            BranchMrs {
                kind: project.kind,
                remote: remote.clone(),
                mrs,
                history,
                fetched_at: o.fetched_at,
                poll_interval_secs: None,
            }
        });
        let oldest =
            list.iter().map(|l| l.fetched_at).chain(badges.iter().map(|b| b.fetched_at)).min().unwrap_or(saved_at);
        Some(CachedMrs { kind: project.kind, remote, project, list, badges, saved_at: oldest })
    }

    /// After a write to the target: what the cache keeps of its lists may predate it.
    pub(crate) fn wrote(&self, t: &MrTarget) {
        self.cache.forget_lists(&cache_key(&t.key, &t.project.path));
    }

    pub async fn mr_list(
        &self,
        store: &Arc<SettingsStore>,
        remotes: &[RemotePayload],
        filter: MrFilter,
    ) -> Result<MrList, GbError> {
        let t = self.mr_target(store, remotes).await?;
        let r = t.provider.open_mrs(&t.project, filter).await;
        self.record(&t.key, &r);
        // Each poll ends with its list: what it cost, since the last one (no token: URLs only).
        let stats = t.provider.take_request_stats();
        let rate = t.provider.rate_limit();
        tracing::debug!(target: "gitvolt::forge::poll", host = %t.key.host, project = %t.project.path, requests = stats.sent, not_modified = stats.not_modified, from_memory = stats.fresh, rate_remaining = ?rate.remaining, rate_limit = ?rate.limit, ok = r.is_ok(), "forge poll");
        let f = r?;
        let key = cache_key(&t.key, &t.project.path);
        let responses = self.responses_to_keep(&t, &key);
        let changed = self.cache.with(&key, |c| {
            let name = filter_name(filter);
            let changed = responses.is_some()
                || c.project.as_ref() != Some(&t.project)
                || c.lists.get(name).is_none_or(|l| l.mrs != f.value);
            c.lists.insert(name.to_string(), StoredList { mrs: f.value.clone(), fetched_at: f.fetched_at });
            c.project = Some(t.project.clone());
            if let Some((r, version)) = responses {
                c.responses = r;
                c.exported = Some(version);
            }
            changed
        });
        self.keep(key, changed).await;
        Ok(MrList {
            kind: t.project.kind,
            remote: t.remote,
            project: t.project,
            filter,
            mrs: f.value,
            fetched_at: f.fetched_at,
            poll_interval_secs: f.poll_interval_secs,
            rate_limit: Some(t.provider.rate_limit()),
        })
    }

    /// The badges for `refs` (the local branches' upstreams, newest first) and for every open
    /// MR/PR whose source project is one of the repository's remotes. The target project's
    /// default branch and the stack base are never looked up in any state (a long-lived branch's
    /// ancient MR/PR, say an old `main → legacy` one, is no badge); an open one from them still
    /// badges. A merged or closed MR/PR badges
    /// a ref only while that ref's tip (`repo`) is its head; else it goes to `history`.
    pub async fn branch_mrs(
        &self,
        store: &Arc<SettingsStore>,
        remotes: &[RemotePayload],
        refs: &[String],
        repo: &BadgeRefs,
    ) -> Result<BranchMrs, GbError> {
        let t = self.mr_target(store, remotes).await?;
        // Without pipelines: a badge never shows one, and GitHub's checks are two requests per PR.
        let open = t.provider.open_mrs_light(&t.project, MrFilter::All).await;
        self.record(&t.key, &open);
        let open = open?;
        // The remotes on the target's host whose project is known: (remote, project path).
        let rp = self.repo_projects(store, remotes, false).await;
        let on_host: Vec<(String, String)> = rp
            .remotes
            .iter()
            .filter_map(|r| {
                r.project.as_ref().filter(|p| p.host == t.project.host).map(|p| (r.remote.clone(), p.path.clone()))
            })
            .collect();
        let plan = BadgePlan::new(&t.project, &open.value, &on_host, refs, repo);
        // Asked: a ref the last open list badged and this one doesn't (just merged or closed),
        // then one never asked, moved since, or whose answer is too old (`RefLookup::fresh`).
        // Everything else answers from the cache: no request per branch per poll.
        let key = cache_key(&t.key, &t.project.path);
        let (was_open, mut known) =
            self.cache.with(&key, |c| (std::mem::take(&mut c.open_refs), std::mem::take(&mut c.lookups)));
        let known_before = known.clone();
        let now = self.now();
        let tips_of = |r: &str| repo.tips.get(r).cloned().unwrap_or_default();
        let mut ask: Vec<&(String, String, String)> = plan
            .wanted
            .iter()
            .filter(|(full, _, _)| {
                was_open.contains(full) || !known.get(full).is_some_and(|l| l.fresh(&tips_of(full), now))
            })
            .collect();
        ask.sort_by_key(|(full, _, _)| !was_open.contains(full));
        ask.truncate(BRANCH_LOOKUPS);
        for (full, remote, branch) in ask {
            let Some((_, path)) = on_host.iter().find(|(r, _)| r == remote) else { continue };
            let source = SourceRef { project: path.clone(), branch: branch.clone() };
            let found = t.provider.mr_for_branch(&t.project, &source).await;
            self.record(&t.key, &found);
            match found {
                Ok(f) => {
                    let tips = tips_of(full);
                    // Another "none" for the same tips: asked less often (`LOOKUP_NONE_MAX_SECS`).
                    let nones = known
                        .get(full)
                        .filter(|l| f.value.is_none() && l.mr.is_none() && l.tips == tips)
                        .map_or(0, |l| l.nones + 1);
                    known.insert(full.clone(), RefLookup { tips, mr: f.value, at: now, nones });
                }
                // A limit or a refused token ends the lookups (the list says so); the rest keep
                // what they had. One that timed out or failed is skipped: only that branch waits.
                Err(e) if matches!(e.kind, GbErrorKind::AuthFailed | GbErrorKind::RateLimited) => break,
                Err(e) => tracing::debug!("forge badges: {full}: {}", e.message),
            }
        }
        // Only the refs asked about now are kept (a deleted branch's lookup goes with it).
        let asked: HashSet<&String> = plan.wanted.iter().map(|(f, _, _)| f).collect();
        known.retain(|r, _| asked.contains(r));
        let (mrs, history) = plan.place(&open.value, &known, repo);
        let responses = self.responses_to_keep(&t, &key);
        let changed = self.cache.with(&key, |c| {
            let open_refs: std::collections::BTreeSet<String> = plan.covered.into_iter().collect();
            let changed = responses.is_some()
                || open_refs != was_open
                || known != known_before
                || c.project.as_ref() != Some(&t.project)
                || c.open.as_ref().is_none_or(|o| o.mrs != open.value);
            c.open_refs = open_refs;
            c.lookups = known;
            c.open = Some(StoredList { mrs: open.value.clone(), fetched_at: open.fetched_at });
            c.project = Some(t.project.clone());
            if let Some((r, version)) = responses {
                c.responses = r;
                c.exported = Some(version);
            }
            changed
        });
        self.keep(key, changed).await;
        Ok(BranchMrs {
            kind: t.project.kind,
            remote: t.remote,
            mrs,
            history,
            fetched_at: open.fetched_at,
            poll_interval_secs: open.poll_interval_secs,
        })
    }

    /// The pipelines of `shas`, commits the target's forge has: `ask` says which may cost a request
    /// (`ForgeProvider::commit_pipelines`).
    pub async fn commit_pipelines(
        &self,
        store: &Arc<SettingsStore>,
        remotes: &[RemotePayload],
        shas: Vec<String>,
        ask: PipelineAsk,
    ) -> Result<CommitPipelines, GbError> {
        let shas = commit_ids(shas);
        let t = self.mr_target(store, remotes).await?;
        let r = t.provider.commit_pipelines(&t.project, &shas, ask).await?;
        // A project whose pipelines the token may not read says nothing of the account.
        if let Some(e) = r.error.as_ref().filter(|e| !is_forbidden(e)) {
            self.record::<()>(&t.key, &Err(e.clone()));
        }
        Ok(CommitPipelines { pipelines: r.found, error: r.error.map(|e| e.message), rate_limit: r.rate_limit })
    }

    /// The provider's responses to keep, with its `responses_version`: `None` when nothing new
    /// was kept since the last export (every request a 304), so nothing is copied.
    fn responses_to_keep(
        &self,
        t: &MrTarget,
        key: &crate::forge::cache::CacheKey,
    ) -> Option<(Vec<crate::forge::StoredResponse>, u64)> {
        let version = t.provider.responses_version();
        let exported = self.cache.with(key, |c| c.exported);
        (exported != Some(version)).then(|| (t.provider.export_responses(&t.project), version))
    }

    /// Saves the project's state when a poll `changed` it; else only renews an old file. Serializing and writing (up to
    /// `MAX_FILE_BYTES`) run on a blocking thread, not the async worker.
    async fn keep(&self, key: crate::forge::cache::CacheKey, changed: bool) {
        if !changed && !self.cache.renew_due(&key) {
            return;
        }
        let cache = self.cache.clone();
        let save = move || cache.save(&key);
        if tokio::runtime::Handle::try_current().is_ok() {
            let _ = tokio::task::spawn_blocking(save).await;
        } else {
            save();
        }
    }

    /// A refresh (the button, not a poll): the target's provider forgets what it kept a moment
    /// ago, so the reads that follow (the list, the badges, an MR/PR's detail and discussion) ask
    /// the forge. Nothing is sent here; a spent rate limit still refuses those reads.
    pub async fn expire_fresh(&self, store: &Arc<SettingsStore>, remotes: &[RemotePayload]) -> Result<(), GbError> {
        let t = self.mr_target(store, remotes).await?;
        t.provider.expire_fresh();
        Ok(())
    }

    pub async fn mr_detail(
        &self,
        store: &Arc<SettingsStore>,
        remotes: &[RemotePayload],
        number: u64,
    ) -> Result<Fresh<ForgeMrDetail>, GbError> {
        let t = self.mr_target(store, remotes).await?;
        let r = t.provider.mr_detail(&t.project, number).await;
        self.record(&t.key, &r);
        r
    }

    /// A hover card's detail (`ForgeProvider::mr_card`).
    pub async fn mr_card(
        &self,
        store: &Arc<SettingsStore>,
        remotes: &[RemotePayload],
        number: u64,
    ) -> Result<Fresh<ForgeMrDetail>, GbError> {
        let t = self.mr_target(store, remotes).await?;
        let r = t.provider.mr_card(&t.project, number).await;
        self.record(&t.key, &r);
        r
    }

    pub async fn mr_discussions(
        &self,
        store: &Arc<SettingsStore>,
        remotes: &[RemotePayload],
        number: u64,
    ) -> Result<Fresh<Vec<ForgeDiscussion>>, GbError> {
        let t = self.mr_target(store, remotes).await?;
        let r = t.provider.discussions(&t.project, number).await;
        self.record(&t.key, &r);
        r
    }

    /// A project on the target's forge by path (an MR's fork, to add it as a remote).
    pub async fn project_by_path(
        &self,
        store: &Arc<SettingsStore>,
        remotes: &[RemotePayload],
        path: &str,
    ) -> Result<ForgeProject, GbError> {
        let t = self.mr_target(store, remotes).await?;
        let r = t.provider.project(path).await;
        self.record(&t.key, &r);
        Ok(r?.value)
    }

    pub async fn reply(
        &self,
        store: &Arc<SettingsStore>,
        remotes: &[RemotePayload],
        number: u64,
        note: NewNote,
    ) -> Result<ForgeNote, GbError> {
        if note.body.trim().is_empty() {
            return Err(refuse("Write a reply first"));
        }
        let t = self.mr_target(store, remotes).await?;
        let r = t.provider.reply(&t.project, number, &note).await;
        self.record(&t.key, &r);
        if r.is_ok() {
            self.wrote(&t);
        }
        r
    }

    pub async fn approve(
        &self,
        store: &Arc<SettingsStore>,
        remotes: &[RemotePayload],
        number: u64,
    ) -> Result<(), GbError> {
        let t = self.mr_target(store, remotes).await?;
        let r = t.provider.approve(&t.project, number).await;
        self.record(&t.key, &r);
        if r.is_ok() {
            self.wrote(&t);
        }
        r
    }

    pub async fn request_changes(
        &self,
        store: &Arc<SettingsStore>,
        remotes: &[RemotePayload],
        number: u64,
        body: String,
    ) -> Result<(), GbError> {
        if body.trim().is_empty() {
            return Err(refuse("Say what to change first"));
        }
        let t = self.mr_target(store, remotes).await?;
        let r = t.provider.request_changes(&t.project, number, &body).await;
        self.record(&t.key, &r);
        if r.is_ok() {
            self.wrote(&t);
        }
        r
    }

    pub async fn merge(
        &self,
        store: &Arc<SettingsStore>,
        remotes: &[RemotePayload],
        number: u64,
        opts: MergeOptions,
    ) -> Result<ForgeMr, GbError> {
        let t = self.mr_target(store, remotes).await?;
        let r = t.provider.merge(&t.project, number, &opts).await;
        self.record(&t.key, &r);
        if r.is_ok() {
            self.wrote(&t);
        }
        r
    }

    // --- auto-merge ---
    /// Sets it to merge once its checks pass. No stack guard (`before_merge`): nothing merges
    /// now, and retargeting its dependents early would show them its commits.
    pub async fn set_auto_merge(
        &self,
        store: &Arc<SettingsStore>,
        remotes: &[RemotePayload],
        number: u64,
        opts: MergeOptions,
    ) -> Result<ForgeMr, GbError> {
        let t = self.mr_target(store, remotes).await?;
        let r = t.provider.set_auto_merge(&t.project, number, &opts).await;
        self.record(&t.key, &r);
        if r.is_ok() {
            self.wrote(&t);
        }
        r
    }

    pub async fn cancel_auto_merge(
        &self,
        store: &Arc<SettingsStore>,
        remotes: &[RemotePayload],
        number: u64,
    ) -> Result<ForgeMr, GbError> {
        let t = self.mr_target(store, remotes).await?;
        let r = t.provider.cancel_auto_merge(&t.project, number).await;
        self.record(&t.key, &r);
        if r.is_ok() {
            self.wrote(&t);
        }
        r
    }
    // --- end auto-merge ---

    // --- branch update ---
    /// Brings MR `number`'s source branch up to date with its target on the forge (GitLab's
    /// Rebase, GitHub's Update branch). No stack guard: its dependents keep their target branch.
    pub async fn update_branch(
        &self,
        store: &Arc<SettingsStore>,
        remotes: &[RemotePayload],
        number: u64,
        how: BranchUpdate,
        expected_sha: Option<String>,
    ) -> Result<ForgeMr, GbError> {
        let t = self.mr_target(store, remotes).await?;
        let r = t.provider.update_branch(&t.project, number, how, expected_sha.as_deref()).await;
        self.record(&t.key, &r);
        if r.is_ok() {
            self.wrote(&t);
        }
        r
    }
    // --- end branch update ---

    pub async fn edit_mr(
        &self,
        store: &Arc<SettingsStore>,
        remotes: &[RemotePayload],
        number: u64,
        edit: MrEdit,
    ) -> Result<ForgeMr, GbError> {
        if edit.title.as_deref().is_some_and(|t| t.trim().is_empty()) {
            return Err(refuse("The title can't be empty"));
        }
        let t = self.mr_target(store, remotes).await?;
        let r = t.provider.edit(&t.project, number, &edit).await;
        self.record(&t.key, &r);
        if r.is_ok() {
            self.wrote(&t);
        }
        // --- the forge kept only one: so does the cached limit from now on ---
        if let Err(GbError { detail: Some(ErrorDetail::PeopleLimit { role }), .. }) = &r {
            let key = cache_key(&t.key, &t.project.path);
            let now = self.now();
            self.cache.with(&key, |c| {
                let mut l = c.people_limits.map_or_else(PeopleLimits::default, |(l, _)| l);
                if &**role == "reviewers" {
                    l.max_reviewers = Some(1)
                } else {
                    l.max_assignees = Some(1)
                }
                c.people_limits = Some((l, now));
            });
            self.cache.save(&key);
        }
        r
    }

    /// A review from the composer, its message as `check_review_message` needs it.
    pub async fn review(
        &self,
        store: &Arc<SettingsStore>,
        remotes: &[RemotePayload],
        number: u64,
        review: ReviewSubmit,
    ) -> Result<ReviewOutcome, GbError> {
        use crate::forge::review::check_review_message;
        check_review_message(&review, 0, None)?;
        let t = self.mr_target(store, remotes).await?;
        check_review_message(&review, 0, Some(t.provider.kind()))?;
        let r = t.provider.review(&t.project, number, &review).await;
        self.record(&t.key, &r);
        if r.is_ok() {
            self.wrote(&t);
        }
        r
    }

    /// `remote`'s project's people limits: from the forge cache (a day, across restarts), else
    /// asked (one small request) and kept.
    pub async fn people_limits(
        &self,
        store: &Arc<SettingsStore>,
        remotes: &[RemotePayload],
        remote: &str,
    ) -> Result<PeopleLimits, GbError> {
        let (key, provider, project) = self.project_for_remote(store, remotes, remote).await?;
        let ck = cache_key(&key, &project.path);
        let now = self.now();
        if let Some((l, at)) = self.cache.with(&ck, |c| c.people_limits)
            && now.saturating_sub(at) < crate::forge::cache::PEOPLE_LIMITS_SECS
        {
            return Ok(l);
        }
        let r = provider.people_limits(&project).await;
        self.record(&key, &r);
        let l = r?;
        self.cache.with(&ck, |c| c.people_limits = Some((l, now)));
        self.cache.save(&ck);
        Ok(l)
    }

    /// Subscribes to the MR/PR's notifications, or unsubscribes; the state after.
    pub async fn set_subscribed(
        &self,
        store: &Arc<SettingsStore>,
        remotes: &[RemotePayload],
        number: u64,
        on: bool,
    ) -> Result<bool, GbError> {
        let t = self.mr_target(store, remotes).await?;
        let r = t.provider.set_subscribed(&t.project, number, on).await;
        self.record(&t.key, &r);
        r
    }

    // --- comment actions ---
    /// Adds or removes the token's user's reaction on a note; the note's reactions after.
    pub async fn react(
        &self,
        store: &Arc<SettingsStore>,
        remotes: &[RemotePayload],
        number: u64,
        note: NoteRef,
        name: String,
        on: bool,
    ) -> Result<Vec<ForgeReaction>, GbError> {
        if name.is_empty()
            || name.len() > 64
            || !name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_+-".contains(&b))
        {
            return Err(refuse("That isn't an emoji name"));
        }
        let t = self.mr_target(store, remotes).await?;
        let r = t.provider.react(&t.project, number, &note, &name, on).await;
        self.record(&t.key, &r);
        r
    }

    pub async fn edit_note(
        &self,
        store: &Arc<SettingsStore>,
        remotes: &[RemotePayload],
        number: u64,
        note: NoteRef,
        body: String,
    ) -> Result<ForgeNote, GbError> {
        if body.trim().is_empty() {
            return Err(refuse("A comment can't be empty: delete it instead"));
        }
        let t = self.mr_target(store, remotes).await?;
        let r = t.provider.edit_note(&t.project, number, &note, &body).await;
        self.record(&t.key, &r);
        if r.is_ok() {
            self.wrote(&t);
        }
        r
    }

    pub async fn delete_note(
        &self,
        store: &Arc<SettingsStore>,
        remotes: &[RemotePayload],
        number: u64,
        note: NoteRef,
    ) -> Result<(), GbError> {
        let t = self.mr_target(store, remotes).await?;
        let r = t.provider.delete_note(&t.project, number, &note).await;
        self.record(&t.key, &r);
        if r.is_ok() {
            self.wrote(&t);
        }
        r
    }

    pub async fn resolve(
        &self,
        store: &Arc<SettingsStore>,
        remotes: &[RemotePayload],
        number: u64,
        discussion: String,
        resolved: bool,
    ) -> Result<ThreadState, GbError> {
        let t = self.mr_target(store, remotes).await?;
        let r = t.provider.resolve(&t.project, number, &discussion, resolved).await;
        self.record(&t.key, &r);
        r
    }
    // --- end comment actions ---

    pub async fn set_draft(
        &self,
        store: &Arc<SettingsStore>,
        remotes: &[RemotePayload],
        number: u64,
        draft: bool,
    ) -> Result<ForgeMr, GbError> {
        let t = self.mr_target(store, remotes).await?;
        let r = t.provider.set_draft(&t.project, number, draft).await;
        self.record(&t.key, &r);
        if r.is_ok() {
            self.wrote(&t);
        }
        r
    }
}

#[cfg(test)]
mod tests;
