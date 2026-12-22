//! Pipelines by commit: the listed MRs' and the graph's. Both read the project's recent ones, one request.

use super::{GitLabProvider, json, unreadable};
use crate::http::encode_component;
use crate::pipelines::Mark;
use crate::time::{parse_rfc3339, unix_now};
use gitvolt_core::error::{GbError, GbErrorKind};
use gitvolt_core::forge::*;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;

/// The project's recent pipelines one read has (GitLab's largest page).
pub const RECENT: usize = 100;
/// Commits past the recent ones that one GraphQL query asks for: each costs about 7 points of the 250 a query may have.
pub const OLDER_PER_QUERY: usize = 25;
/// …and the queries one ask of the graph's may take.
pub const OLDER_QUERIES: usize = 4;
/// Without GraphQL, those one ask looks up, a request each.
pub const OLDER_LOOKUPS: usize = 5;

/// A project's recent pipelines by commit.
#[derive(Clone)]
pub(super) struct Recent {
    by_sha: Arc<HashMap<String, CommitPipeline>>,
    /// There may be older ones.
    full: bool,
    mark: Mark,
}

/// The last pipeline of each of `n` commits: an alias each, as `pipelines` takes one `sha`.
pub fn older_query(n: usize) -> String {
    let vars: String = (0..n).map(|i| format!(", $s{i}: String!")).collect();
    let asks: String = (0..n)
        .map(|i| format!(" p{i}: pipelines(sha: $s{i}, first: 1) {{ nodes {{ id status updatedAt }} }}"))
        .collect();
    format!("query($path: ID!{vars}) {{ project(fullPath: $path) {{{asks} }} }}")
}

impl GitLabProvider {
    /// The project's recent pipelines by commit (a project without CI answers an empty list). One read serves the MR
    /// list and the graph a moment later, with or without ETags.
    async fn recent_pipelines(&self, project: &ForgeProject) -> Result<Recent, GbError> {
        let mut kept = self.recent.lock().await;
        if let Some(r) = kept.get(&project.id).filter(|r| self.http.still_fresh(r.mark)) {
            return Ok(r.clone());
        }
        let path = format!("/projects/{}/pipelines?per_page={RECENT}&order_by=updated_at&sort=desc", project.id);
        let v: Value = self.http.get(&path).await?.json(&self.host)?;
        let recent = Recent {
            by_sha: Arc::new(json::pipelines_by_sha(&v)),
            full: v.as_array().is_some_and(|a| a.len() >= RECENT),
            mark: self.http.fresh_mark(),
        };
        kept.insert(project.id, recent.clone());
        Ok(recent)
    }

    /// The listed MRs' heads' pipelines, kept by commit (`PipelineCache`): the project's recent
    /// pipelines are asked only when a head is new, still running, without one and due again
    /// (backing off), or finished and its MR changed. Best effort: a failure keeps what's kept.
    pub(super) async fn refresh_pipelines(&self, project: &ForgeProject, list: &[Value]) {
        let now = unix_now();
        let heads: Vec<(&str, i64)> = list
            .iter()
            .filter_map(|v| {
                Some((v["sha"].as_str()?, v["updated_at"].as_str().and_then(parse_rfc3339).unwrap_or_default()))
            })
            .collect();
        if heads.is_empty() || !self.pipelines.needs(project.id, heads.iter().copied(), now) {
            return;
        }
        match self.recent_pipelines(project).await {
            Ok(recent) => {
                for (sha, stamp) in heads {
                    // One the graph found, too old for this list: it stands.
                    let older = || {
                        self.pipelines.commit(project.id, sha).filter(|p| {
                            recent.full && !matches!(p.status, PipelineStatus::Running | PipelineStatus::Pending)
                        })
                    };
                    let found = recent.by_sha.get(sha).cloned().or_else(older);
                    self.pipelines.put(project.id, sha, found, stamp, now, recent.mark);
                }
            }
            Err(e) => tracing::debug!("pipelines from {}: {}", self.host, e.message),
        }
    }

    /// The graph's commits' pipelines.
    pub(super) async fn commit_pipelines(
        &self,
        project: &ForgeProject,
        shas: &[String],
        ask: PipelineAsk,
    ) -> PipelineReport {
        let _turn = self.pipelines.turn().await;
        let now = unix_now();
        let due = self.pipelines.due(project.id, shas, ask, now, |m| self.http.still_fresh(m));
        let read = if due.is_empty() { None } else { Some(self.read_pipelines(project, due, ask, now).await) };
        self.pipelines.report(project.id, shas, read, self.http.rate_limit(), now)
    }

    /// The recent ones answer for most, and for commits not asked for yet; what's older is asked by commit.
    async fn read_pipelines(
        &self,
        project: &ForgeProject,
        due: Vec<String>,
        ask: PipelineAsk,
        now: i64,
    ) -> Result<(), GbError> {
        let recent = self.recent_pipelines(project).await?;
        for (sha, p) in recent.by_sha.iter() {
            self.pipelines.put_commit(project.id, sha, Some(p.clone()), true, now, recent.mark);
        }
        let older: Vec<String> = due.into_iter().filter(|s| !recent.by_sha.contains_key(s)).collect();
        // Nothing's older than the list, or it's a commit just pushed: no pipeline yet.
        if !recent.full || ask == PipelineAsk::Pushed {
            for sha in &older {
                self.pipelines.put_commit(project.id, sha, None, !recent.full, now, recent.mark);
            }
            return Ok(());
        }
        for chunk in older.chunks(OLDER_PER_QUERY).take(OLDER_QUERIES) {
            if self.no_pipelines_query.load(Ordering::Relaxed) {
                return self.look_up_pipelines(project, chunk, now).await;
            }
            match self.older_pipelines(project, chunk).await {
                Ok(found) => {
                    let mark = self.http.fresh_mark();
                    for (sha, p) in chunk.iter().zip(found) {
                        self.pipelines.put_commit(project.id, sha, p, true, now, mark);
                    }
                }
                Err(e) if matches!(e.kind, GbErrorKind::RateLimited | GbErrorKind::Network) => return Err(e),
                Err(e) => {
                    tracing::debug!("pipelines from {} by GraphQL: {}; asking REST", self.host, e.message);
                    self.no_pipelines_query.store(true, Ordering::Relaxed);
                    return self.look_up_pipelines(project, chunk, now).await;
                }
            }
        }
        Ok(())
    }

    /// `shas`' pipelines in one GraphQL query, in their order.
    async fn older_pipelines(
        &self,
        project: &ForgeProject,
        shas: &[String],
    ) -> Result<Vec<Option<CommitPipeline>>, GbError> {
        let mut vars = json!({ "path": project.path });
        for (i, sha) in shas.iter().enumerate() {
            vars[format!("s{i}")] = json!(sha);
        }
        let v = self.graphql(&older_query(shas.len()), vars).await?;
        let found = &v["data"]["project"];
        if !found.is_object() {
            return Err(unreadable(&self.host, "list of pipelines"));
        }
        Ok((0..shas.len()).map(|i| json::older_pipeline(&found[format!("p{i}")], &project.web_url)).collect())
    }

    /// The first few of `shas`, a request each: the rest wait for the next ask.
    async fn look_up_pipelines(&self, project: &ForgeProject, shas: &[String], now: i64) -> Result<(), GbError> {
        for sha in shas.iter().take(OLDER_LOOKUPS) {
            let path = format!("/projects/{}/pipelines?sha={}&per_page=20", project.id, encode_component(sha));
            let v: Value = self.http.get_uncached(&path).await?.json(&self.host)?;
            let p = json::pipelines_by_sha(&v).remove(sha);
            self.pipelines.put_commit(project.id, sha, p, true, now, self.http.fresh_mark());
        }
        Ok(())
    }
}
