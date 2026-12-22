//! Pipelines by commit, per account and project: the MR/PR list's heads and the graph's commits (`commit_pipelines`)
//! share them. A list poll asks the forge for pipelines only when a listed head is new, one of them is still running or
//! pending, a head without one is due again (backing off), or a finished one's MR/PR changed. The graph asks by
//! `PipelineAsk`, and what one of them read answers the other.
//! A finished pipeline on a commit rarely changes (a re-run does), so it's kept a while.

use gitvolt_core::error::{ErrorDetail, GbError};
use gitvolt_core::forge::{CommitPipeline, ForgePipeline, PipelineAsk, PipelineReport, PipelineStatus, RateLimitState};
use std::collections::HashMap;
use std::sync::Mutex;

/// A finished pipeline (success, failed, canceled, skipped, manual) is asked again once its
/// MR/PR's `updated_at` moved, or after this long at most (a re-run moves no `updated_at`).
pub const SETTLED_SECS: i64 = 1800;
/// A commit with no pipeline yet (just pushed: its checks may start any moment) is asked again
/// after this long, then twice as long each time it still has none (2, 4, 8, 16 min)…
pub const NONE_SECS: i64 = 120;
/// …up to this (a repository without CI: twice an hour).
pub const NONE_MAX_SECS: i64 = 1800;
/// Commits kept at most; the oldest go first.
pub const KEPT: usize = 2000;
/// Scrolling onto a running one asks again only once its last answer is this old: following it is the poller's.
pub const RUNNING_SECS: i64 = 20;
/// A commit found without a pipeline less than this ago is asked again by a push's follow-up polls.
pub const PUSHED_SECS: i64 = 60;
/// After a failed read a project's commits aren't asked for this long, twice as long after each failure in a row…
pub const HOLD_SECS: i64 = 60;
/// …up to this.
pub const HOLD_MAX_SECS: i64 = 900;

/// When an answer came, for `HttpClient::still_fresh`.
pub type Mark = (u64, u64);

struct Kept {
    p: Option<CommitPipeline>,
    /// When it was last asked (unix seconds).
    at: i64,
    mark: Mark,
    /// Answers in a row with no pipeline (the back-off's step).
    nones: u32,
    /// The MR/PR's `updated_at` then (unix seconds); `None`: only the graph asked.
    stamp: Option<i64>,
    /// "None" was the commit's own answer, not its absence from GitLab's recent pipelines.
    sure: bool,
}

/// A project not asked until then, after failures in a row.
#[derive(Default)]
struct Hold {
    until: i64,
    failures: u32,
}

type Key = (u64, String);

#[derive(Default)]
pub struct PipelineCache {
    by_sha: Mutex<HashMap<Key, Kept>>,
    holds: Mutex<HashMap<u64, Hold>>,
    /// One graph read at a time: a second tab's wait for the first's, then find them answered.
    turn: tokio::sync::Mutex<()>,
}

fn key(project: u64, sha: &str) -> Key {
    (project, sha.to_ascii_lowercase())
}

fn running(p: &Option<CommitPipeline>) -> bool {
    p.as_ref().is_some_and(|p| matches!(p.status, PipelineStatus::Running | PipelineStatus::Pending))
}

/// How long a head that had no pipeline `nones` times in a row waits before it's asked again.
pub fn none_wait(nones: u32) -> i64 {
    NONE_SECS.saturating_mul(1 << nones.saturating_sub(1).min(16)).min(NONE_MAX_SECS)
}

impl Kept {
    fn due(&self, stamp: i64, now: i64) -> bool {
        let age = now.saturating_sub(self.at);
        match &self.p {
            p if running(p) => true,
            None => age >= none_wait(self.nones),
            // The graph's own answer stands for an MR/PR that hasn't changed since.
            Some(_) => self.stamp.map_or(stamp > self.at, |s| s != stamp) || age >= SETTLED_SECS,
        }
    }

    fn asked(&self, ask: PipelineAsk, now: i64, fresh: &dyn Fn(Mark) -> bool) -> bool {
        let age = now.saturating_sub(self.at);
        match ask {
            PipelineAsk::Refresh => !fresh(self.mark),
            PipelineAsk::Running => running(&self.p) && !fresh(self.mark),
            PipelineAsk::Pushed => {
                (running(&self.p) || (self.p.is_none() && self.nones <= 1 && age < PUSHED_SECS)) && !fresh(self.mark)
            }
            PipelineAsk::Due => match &self.p {
                p if running(p) => age >= RUNNING_SECS,
                None => !self.sure || age >= none_wait(self.nones),
                Some(_) => age >= SETTLED_SECS,
            },
        }
    }
}

impl PipelineCache {
    /// Some head in `heads` (its sha and its MR/PR's `updated_at`) needs asking at `now`.
    pub fn needs<'a>(&self, project: u64, heads: impl IntoIterator<Item = (&'a str, i64)>, now: i64) -> bool {
        let m = self.by_sha.lock().expect("pipelines poisoned");
        heads.into_iter().any(|(s, stamp)| m.get(&key(project, s)).is_none_or(|k| k.due(stamp, now)))
    }

    /// What the forge answered for `sha` (of an MR/PR updated at `stamp`). A head that still has
    /// none, answered again before it was due (another head asked for every one), keeps its
    /// back-off as it was.
    pub fn put(&self, project: u64, sha: &str, p: Option<CommitPipeline>, stamp: i64, now: i64, mark: Mark) {
        let mut m = self.by_sha.lock().expect("pipelines poisoned");
        let kept = m.get(&key(project, sha));
        if p.is_none() && kept.is_some_and(|k| k.p.is_none() && !k.due(stamp, now)) {
            return;
        }
        // An answer of its own stays one.
        let sure = p.is_some() || kept.is_some_and(|k| k.sure);
        store(&mut m, key(project, sha), p, Some(stamp), sure, now, mark);
    }

    /// What the forge answered for a commit of the graph. `sure`: it was asked by itself.
    pub fn put_commit(&self, project: u64, sha: &str, p: Option<CommitPipeline>, sure: bool, now: i64, mark: Mark) {
        let mut m = self.by_sha.lock().expect("pipelines poisoned");
        let kept = m.get(&key(project, sha));
        let stamp = kept.and_then(|k| k.stamp);
        let sure = sure || kept.is_some_and(|k| k.sure);
        store(&mut m, key(project, sha), p, stamp, sure, now, mark);
    }

    /// The commits of `shas` that `ask` lets through to the forge now, in their order: none while the project's held
    /// after a failure, but for the refresh button.
    pub fn due(
        &self,
        project: u64,
        shas: &[String],
        ask: PipelineAsk,
        now: i64,
        fresh: impl Fn(Mark) -> bool,
    ) -> Vec<String> {
        let held = self.holds.lock().expect("holds poisoned").get(&project).is_some_and(|h| h.until > now);
        if held && ask != PipelineAsk::Refresh {
            return Vec::new();
        }
        let m = self.by_sha.lock().expect("pipelines poisoned");
        shas.iter()
            .filter(|s| m.get(&key(project, s)).map_or(ask != PipelineAsk::Running, |k| k.asked(ask, now, &fresh)))
            .cloned()
            .collect()
    }

    pub async fn turn(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.turn.lock().await
    }

    /// Nothing more is asked about `project`'s commits before `until` (a budget spent).
    pub fn hold(&self, project: u64, until: i64) {
        let mut holds = self.holds.lock().expect("holds poisoned");
        let h = holds.entry(project).or_default();
        h.until = h.until.max(until);
    }

    /// The answer for `shas` from what's kept, after `read` (what asking the due ones came to; `None`: none was due): a
    /// failure holds the project's next asks.
    pub fn report(
        &self,
        project: u64,
        shas: &[String],
        read: Option<Result<(), GbError>>,
        rate_limit: RateLimitState,
        now: i64,
    ) -> PipelineReport {
        let mut holds = self.holds.lock().expect("holds poisoned");
        match &read {
            None => {}
            Some(Ok(())) => {
                if holds.get(&project).is_some_and(|h| h.until <= now) {
                    holds.remove(&project);
                }
            }
            Some(Err(e)) => {
                let h = holds.entry(project).or_default();
                h.failures += 1;
                let wait = HOLD_SECS.saturating_mul(1 << (h.failures - 1).min(8)).min(HOLD_MAX_SECS);
                h.until = match e.detail {
                    Some(ErrorDetail::RateLimited { until }) => until.max(now + 1),
                    _ => now + wait,
                };
            }
        }
        drop(holds);
        let m = self.by_sha.lock().expect("pipelines poisoned");
        let found = shas.iter().filter_map(|s| Some((s.clone(), m.get(&key(project, s))?.p.clone()?))).collect();
        PipelineReport { found, error: read.and_then(Result::err), rate_limit: Some(rate_limit) }
    }

    /// What's kept for `sha`, however old (a failed refresh keeps the last one shown).
    pub fn get(&self, project: u64, sha: &str) -> Option<ForgePipeline> {
        self.commit(project, sha).map(|p| p.brief())
    }

    pub fn commit(&self, project: u64, sha: &str) -> Option<CommitPipeline> {
        self.by_sha.lock().expect("pipelines poisoned").get(&key(project, sha)).and_then(|k| k.p.clone())
    }

    /// Whether `sha` has an answer kept (a pipeline or none).
    pub fn has(&self, project: u64, sha: &str) -> bool {
        self.by_sha.lock().expect("pipelines poisoned").contains_key(&key(project, sha))
    }
}

fn store(
    m: &mut HashMap<Key, Kept>,
    key: Key,
    p: Option<CommitPipeline>,
    stamp: Option<i64>,
    sure: bool,
    now: i64,
    mark: Mark,
) {
    let nones = match (m.get(&key), &p) {
        (_, Some(_)) => 0,
        (Some(k), None) if k.p.is_none() => k.nones.saturating_add(1),
        (_, None) => 1,
    };
    m.insert(key, Kept { p, at: now, mark, nones, stamp, sure });
    if m.len() > KEPT {
        let mut ats: Vec<i64> = m.values().map(|k| k.at).collect();
        ats.sort_unstable();
        let cut = ats[m.len() - KEPT];
        m.retain(|_, k| k.at >= cut);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: u64 = 7;
    const M: Mark = (0, 0);

    fn p(status: PipelineStatus) -> Option<CommitPipeline> {
        Some(ForgePipeline { status, web_url: None }.into())
    }

    #[test]
    fn a_new_or_running_head_needs_asking_and_a_settled_one_once_its_mr_changed() {
        let c = PipelineCache::default();
        assert!(c.needs(P, [("a", 1)], 0));
        c.put(P, "A", p(PipelineStatus::Success), 1, 0, M);
        c.put(P, "b", p(PipelineStatus::Running), 1, 0, M);
        assert!(!c.needs(P, [("a", 1)], SETTLED_SECS - 1), "the case of a sha doesn't matter; the same MR: kept");
        assert!(c.needs(P, [("a", 2)], 1), "its MR/PR changed: asked again");
        assert!(c.needs(P, [("a", 1)], SETTLED_SECS), "a re-run moves nothing: asked again after a while");
        assert!(c.needs(P, [("b", 1)], 1), "a running one is asked every poll");
        assert_eq!(c.get(P, "a").unwrap().status, PipelineStatus::Success);
    }

    #[test]
    fn a_head_without_a_pipeline_backs_off_2_4_8_16_then_30_minutes() {
        let c = PipelineCache::default();
        let mut now = 0;
        let mut waits = Vec::new();
        for _ in 0..7 {
            c.put(P, "c", None, 1, now, M);
            assert!(c.has(P, "c") && c.get(P, "c").is_none());
            let wait = (1..=NONE_MAX_SECS).find(|s| c.needs(P, [("c", 1)], now + s)).unwrap();
            assert!(!c.needs(P, [("c", 5)], now + wait - 1), "its MR/PR's changes don't hurry it");
            waits.push(wait / 60);
            now += wait;
        }
        assert_eq!(waits, [2, 4, 8, 16, 30, 30, 30]);
        // Answered again before it was due (the roll-up asked for another head): the back-off stays.
        c.put(P, "c", None, 1, now, M);
        c.put(P, "c", None, 1, now + 10, M);
        assert!(c.needs(P, [("c", 1)], now + NONE_MAX_SECS));
        // A pipeline at last, then none again (a new run's gap): the back-off starts over.
        c.put(P, "c", p(PipelineStatus::Success), 1, now, M);
        c.put(P, "c", None, 2, now, M);
        assert!(c.needs(P, [("c", 2)], now + NONE_SECS) && !c.needs(P, [("c", 2)], now + NONE_SECS - 1));
    }

    #[test]
    fn the_oldest_go_past_the_cap() {
        let c = PipelineCache::default();
        for i in 0..KEPT + 10 {
            c.put(P, &format!("{i}"), None, 0, i as i64, M);
        }
        assert!(!c.has(P, "0") && c.has(P, &format!("{}", KEPT + 9)));
    }

    /// Which of `shas` an ask lets through, `now` seconds on, nothing being fresh any more.
    fn due(c: &PipelineCache, ask: PipelineAsk, shas: &[&str], now: i64) -> Vec<String> {
        c.due(P, &shas.iter().map(|s| s.to_string()).collect::<Vec<_>>(), ask, now, |_| false)
    }

    #[test]
    fn a_tick_asks_the_running_ones_alone_and_the_screen_what_is_new_or_due() {
        use PipelineAsk::*;
        let c = PipelineCache::default();
        let all = ["new", "ok", "run", "none", "unsure"];
        c.put_commit(P, "ok", p(PipelineStatus::Success), true, 0, M);
        c.put_commit(P, "run", p(PipelineStatus::Pending), true, 0, M);
        c.put_commit(P, "none", None, true, 0, M);
        c.put_commit(P, "unsure", None, false, 0, M);
        assert_eq!(due(&c, Running, &all, 10), ["run"]);
        assert_eq!(due(&c, Pushed, &all, 10), ["new", "run", "none", "unsure"], "a push's checks may start any moment");
        assert_eq!(due(&c, Pushed, &all, PUSHED_SECS), ["new", "run"]);
        assert_eq!(due(&c, Due, &all, 10), ["new", "unsure"], "following a running one is the tick's");
        assert_eq!(due(&c, Due, &all, RUNNING_SECS), ["new", "run", "unsure"]);
        assert_eq!(due(&c, Due, &all, NONE_SECS), ["new", "run", "none", "unsure"]);
        assert_eq!(due(&c, Due, &all, SETTLED_SECS).len(), 5);
        assert_eq!(due(&c, Refresh, &all, 1).len(), 5);
        let shas: Vec<String> = all.iter().map(|s| s.to_string()).collect();
        assert_eq!(c.due(P, &shas, Running, 10, |_| true), Vec::<String>::new(), "the MR list just read it");
        assert_eq!(c.due(P + 1, &shas, Due, 10, |_| true).len(), 5, "another project's pipelines are its own");
    }

    #[test]
    fn the_graphs_answer_serves_the_mr_list_until_the_mr_changes() {
        let c = PipelineCache::default();
        c.put_commit(P, "a", p(PipelineStatus::Success), true, 100, M);
        assert!(!c.needs(P, [("a", 90)], 110));
        assert!(c.needs(P, [("a", 105)], 110), "its MR changed after the read");
        c.put(P, "a", p(PipelineStatus::Failed), 105, 110, M);
        c.put_commit(P, "a", p(PipelineStatus::Success), true, 120, M);
        assert!(!c.needs(P, [("a", 105)], 130), "the graph's read keeps the MR's stamp");
    }

    #[test]
    fn a_failure_holds_the_projects_asks_longer_each_time() {
        let c = PipelineCache::default();
        let shas = vec!["a".to_string()];
        let fail = |now| c.report(P, &shas, Some(Err(GbError::other("no"))), RateLimitState::default(), now);
        assert!(fail(0).error.is_some());
        assert!(due(&c, PipelineAsk::Due, &["a"], HOLD_SECS - 1).is_empty());
        assert_eq!(due(&c, PipelineAsk::Refresh, &["a"], 1), ["a"], "but for the refresh button");
        assert_eq!(due(&c, PipelineAsk::Due, &["a"], HOLD_SECS), ["a"]);
        fail(HOLD_SECS);
        assert!(due(&c, PipelineAsk::Due, &["a"], 3 * HOLD_SECS - 1).is_empty(), "twice as long");
        assert_eq!(due(&c, PipelineAsk::Due, &["a"], 3 * HOLD_SECS), ["a"]);
        c.report(P, &shas, Some(Ok(())), RateLimitState::default(), 3 * HOLD_SECS);
        fail(1000);
        assert_eq!(due(&c, PipelineAsk::Due, &["a"], 1000 + HOLD_SECS), ["a"], "a read that worked starts over");
    }
}
