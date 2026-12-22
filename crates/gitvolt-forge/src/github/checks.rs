//! The open PRs' checks: one GraphQL query for the list, REST's check runs and statuses per
//! commit; and the graph's commits', by GraphQL alone.

use super::{GitHubProvider, json};
use crate::http::{Method, is_forbidden, rate_limited_error};
use crate::time::{parse_rfc3339, unix_now};
use gitvolt_core::error::{GbError, GbErrorKind};
use gitvolt_core::forge::*;
use serde_json::Value;
use std::collections::HashMap;

/// Without GraphQL, the open PRs whose checks are read per list (two requests each).
pub const PIPELINE_LOOKUPS: usize = 20;
/// The open PRs' head checks (`refresh_checks`): one query for up to 100 PRs.
pub const ROLLUP_QUERY: &str = "query($owner: String!, $name: String!) { repository(owner: $owner, name: $name) { pullRequests(states: OPEN, first: 100, orderBy: {field: UPDATED_AT, direction: DESC}) { nodes { number commits(last: 1) { nodes { commit { oid statusCheckRollup { contexts(first: 100) { nodes { __typename ... on CheckRun { status conclusion } ... on StatusContext { state } } } } } } } } } } }";

/// The graph's commits one query asks for: a point of the 5000 an hour, as GitHub counts it (a connection each).
pub const COMMITS_PER_QUERY: usize = 50;

/// The checks of `shas` (whole commit ids), an alias each, and what the query cost.
pub fn commits_query(shas: &[String]) -> String {
    let asks: String =
        shas.iter().enumerate().map(|(i, s)| format!(" c{i}: object(oid: \"{s}\") {{ ...checks }}")).collect();
    format!(
        "query($owner: String!, $name: String!) {{ rateLimit {{ cost limit remaining resetAt }} repository(owner: $owner, name: $name) {{{asks} }} }} fragment checks on Commit {{ statusCheckRollup {{ contexts(first: 100) {{ nodes {{ __typename ... on CheckRun {{ status conclusion }} ... on StatusContext {{ state }} }} }} }} }}"
    )
}

impl GitHubProvider {
    /// The listed PRs' checks, kept by head (`PipelineCache`): asked only when a head is new,
    /// still running, without checks and due again (backing off), or settled and its PR changed.
    /// One GraphQL query answers every open PR's; without it
    /// (an error that isn't a limit), REST's two requests per head, for the first PIPELINE_LOOKUPS.
    /// Best effort: a failure keeps what's kept (only those pipelines wait), never the list.
    pub(super) async fn refresh_checks(&self, project: &ForgeProject, mrs: &[ForgeMr]) {
        let now = unix_now();
        let heads: Vec<(&str, i64)> = mrs.iter().filter_map(|m| Some((m.head_sha.as_deref()?, m.updated_at))).collect();
        if heads.is_empty() || !self.checks.needs(project.id, heads.iter().copied(), now) {
            return;
        }
        match self.rollups(project).await {
            Ok(found) => {
                let mark = self.http.fresh_mark();
                for (sha, stamp) in &heads {
                    let p = found.get(&sha.to_ascii_lowercase()).cloned().flatten();
                    self.checks.put(project.id, sha, p, *stamp, now, mark);
                }
            }
            Err(e)
                if matches!(e.kind, GbErrorKind::RateLimited | GbErrorKind::AuthFailed | GbErrorKind::Network)
                    && !is_forbidden(&e) =>
            {
                tracing::debug!("checks from {}: {}", self.host, e.message);
            }
            Err(e) => {
                tracing::debug!("checks from {} by GraphQL: {}; asking REST", self.host, e.message);
                for (sha, stamp) in
                    heads.into_iter().filter(|h| self.checks.needs(project.id, [*h], now)).take(PIPELINE_LOOKUPS)
                {
                    match self.checks_soft(project, sha).await {
                        Ok((p, _)) => self.checks.put(project.id, sha, p, stamp, now, self.http.fresh_mark()),
                        Err(e) if e.kind == GbErrorKind::RateLimited => break,
                        Err(e) => tracing::debug!("checks of {sha}: {}", e.message),
                    }
                }
            }
        }
    }

    /// Every open PR's checks in one GraphQL query: head commit → its pipeline (`None`: none).
    async fn rollups(&self, project: &ForgeProject) -> Result<HashMap<String, Option<CommitPipeline>>, GbError> {
        let (owner, name) = project.path.split_once('/').ok_or_else(|| {
            GbError::new(GbErrorKind::InvalidInput, format!("{} isn't an owner/repository path", project.path))
        })?;
        let r = self
            .http
            .send_json(
                Method::Post,
                "/graphql",
                &json!({ "query": ROLLUP_QUERY, "variables": { "owner": owner, "name": name } }),
            )
            .await?;
        let v: Value = r.json(&self.host)?;
        let Some(nodes) = v["data"]["repository"]["pullRequests"]["nodes"].as_array() else {
            let said = v["errors"][0]["message"].as_str().unwrap_or("no data");
            return Err(GbError::other(format!("{}: {said}", self.host)));
        };
        let mut out = HashMap::new();
        for pr in nodes {
            for c in pr["commits"]["nodes"].as_array().into_iter().flatten() {
                let Some(sha) = c["commit"]["oid"].as_str() else { continue };
                let web = format!("{}/commit/{sha}", project.web_url);
                out.insert(
                    sha.to_ascii_lowercase(),
                    json::rollup(&c["commit"]["statusCheckRollup"]["contexts"]["nodes"], &web),
                );
            }
        }
        Ok(out)
    }

    /// The graph's commits' checks. No REST behind it, which would take two requests a commit: without GraphQL they
    /// have none.
    pub(super) async fn commit_pipelines(
        &self,
        project: &ForgeProject,
        shas: &[String],
        ask: PipelineAsk,
    ) -> PipelineReport {
        let _turn = self.checks.turn().await;
        let now = unix_now();
        let due = self.checks.due(project.id, shas, ask, now, |m| self.http.still_fresh(m));
        let read = if due.is_empty() { None } else { Some(self.read_commits(project, &due, now).await) };
        // The account's limit first; else the budget these came out of.
        let limited = Some(self.http.rate_limit()).filter(|r| r.limited_until.is_some_and(|u| u > now));
        let rate = limited.unwrap_or_else(|| self.graphql_rate.lock().expect("rate poisoned").clone());
        self.checks.report(project.id, shas, read, rate, now)
    }

    async fn read_commits(&self, project: &ForgeProject, due: &[String], now: i64) -> Result<(), GbError> {
        let (owner, name) = project.path.split_once('/').ok_or_else(|| {
            GbError::new(GbErrorKind::InvalidInput, format!("{} isn't an owner/repository path", project.path))
        })?;
        for shas in due.chunks(COMMITS_PER_QUERY) {
            let body = json!({ "query": commits_query(shas), "variables": { "owner": owner, "name": name } });
            let v: Value = self.http.send_json(Method::Post, "/graphql", &body).await?.json(&self.host)?;
            let spent = self.note_graphql_rate(&v["data"]["rateLimit"]);
            let repo = &v["data"]["repository"];
            if !repo.is_object() {
                let e = &v["errors"][0];
                if e["type"].as_str() == Some("RATE_LIMITED") {
                    let reset = self.graphql_rate.lock().expect("rate poisoned").reset_at.filter(|r| *r > now);
                    let until = reset.unwrap_or(now + crate::http::DEFAULT_LIMIT_WAIT_SECS);
                    return Err(rate_limited_error(&self.host, until, now));
                }
                return Err(GbError::other(format!("{}: {}", self.host, e["message"].as_str().unwrap_or("no data"))));
            }
            let mark = self.http.fresh_mark();
            for (i, sha) in shas.iter().enumerate() {
                let web = format!("{}/commit/{sha}", project.web_url);
                let p = json::rollup(&repo[format!("c{i}")]["statusCheckRollup"]["contexts"]["nodes"], &web);
                self.checks.put_commit(project.id, sha, p, true, now, mark);
            }
            if let Some(until) = spent.filter(|u| *u > now) {
                self.checks.hold(project.id, until);
                break;
            }
        }
        Ok(())
    }

    /// Keeps what a query said of GraphQL's budget; when it's spent, until when.
    fn note_graphql_rate(&self, v: &Value) -> Option<i64> {
        let n = |k: &str| v[k].as_u64().and_then(|n| u32::try_from(n).ok());
        let (remaining, limit) = (n("remaining")?, n("limit")?);
        let reset_at = v["resetAt"].as_str().and_then(parse_rfc3339);
        tracing::debug!(host = %self.host, cost = ?n("cost"), remaining, "graph pipelines");
        let until = reset_at.filter(|_| remaining == 0);
        *self.graphql_rate.lock().expect("rate poisoned") =
            RateLimitState { limited_until: until, remaining: Some(remaining), reset_at, limit: Some(limit) };
        until
    }

    /// `checks`, but a token that can't read them (a 403 without a rate limit, or a 404) just has
    /// no pipeline; rate limits, a rejected token (401) and network errors still fail.
    pub(super) async fn checks_soft(
        &self,
        project: &ForgeProject,
        sha: &str,
    ) -> Result<(Option<CommitPipeline>, bool), GbError> {
        match self.checks(project, sha).await {
            Err(e) if e.kind == GbErrorKind::NotFound || crate::http::is_forbidden(&e) => Ok((None, false)),
            r => r,
        }
    }

    /// A commit's checks and statuses as one pipeline, and whether both answered 304.
    async fn checks(&self, project: &ForgeProject, sha: &str) -> Result<(Option<CommitPipeline>, bool), GbError> {
        let repo = Self::repo_url(&project.path)?;
        let runs = self.http.get(&format!("{repo}/commits/{sha}/check-runs?per_page=100")).await?;
        let statuses = self.http.get(&format!("{repo}/commits/{sha}/status")).await?;
        let same = runs.not_modified && statuses.not_modified;
        Ok((
            json::checks(
                &runs.json(&self.host)?,
                &statuses.json(&self.host)?,
                &format!("{}/commit/{sha}", project.web_url),
            ),
            same,
        ))
    }
}
