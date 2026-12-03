//! The open PRs' checks: one GraphQL query for the list, REST's check runs and statuses per
//! commit.

use super::{GitHubProvider, json};
use crate::http::{Method, is_forbidden};
use crate::time::unix_now;
use gitvolt_core::error::{GbError, GbErrorKind};
use gitvolt_core::forge::*;
use serde_json::Value;
use std::collections::HashMap;

/// Without GraphQL, the open PRs whose checks are read per list (two requests each).
pub const PIPELINE_LOOKUPS: usize = 20;
/// The open PRs' head checks (`refresh_checks`): one query for up to 100 PRs.
pub const ROLLUP_QUERY: &str = "query($owner: String!, $name: String!) { repository(owner: $owner, name: $name) { pullRequests(states: OPEN, first: 100, orderBy: {field: UPDATED_AT, direction: DESC}) { nodes { number commits(last: 1) { nodes { commit { oid statusCheckRollup { contexts(first: 100) { nodes { __typename ... on CheckRun { status conclusion } ... on StatusContext { state } } } } } } } } } } }";

impl GitHubProvider {
    /// The listed PRs' checks, kept by head (`PipelineCache`): asked only when a head is new,
    /// still running, without checks and due again (backing off), or settled and its PR changed.
    /// One GraphQL query answers every open PR's; without it
    /// (an error that isn't a limit), REST's two requests per head, for the first PIPELINE_LOOKUPS.
    /// Best effort: a failure keeps what's kept (only those pipelines wait), never the list.
    pub(super) async fn refresh_checks(&self, project: &ForgeProject, mrs: &[ForgeMr]) {
        let now = unix_now();
        let heads: Vec<(&str, i64)> = mrs.iter().filter_map(|m| Some((m.head_sha.as_deref()?, m.updated_at))).collect();
        if heads.is_empty() || !self.checks.needs(heads.iter().copied(), now) {
            return;
        }
        match self.rollups(project).await {
            Ok(found) => {
                for (sha, stamp) in &heads {
                    self.checks.put(sha, found.get(&sha.to_ascii_lowercase()).cloned().flatten(), *stamp, now);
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
                for (sha, stamp) in heads.into_iter().filter(|h| self.checks.needs([*h], now)).take(PIPELINE_LOOKUPS) {
                    match self.checks_soft(project, sha).await {
                        Ok((p, _)) => self.checks.put(sha, p, stamp, now),
                        Err(e) if e.kind == GbErrorKind::RateLimited => break,
                        Err(e) => tracing::debug!("checks of {sha}: {}", e.message),
                    }
                }
            }
        }
    }

    /// Every open PR's checks in one GraphQL query: head commit → its pipeline (`None`: none).
    async fn rollups(&self, project: &ForgeProject) -> Result<HashMap<String, Option<ForgePipeline>>, GbError> {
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

    /// `checks`, but a token that can't read them (a 403 without a rate limit, or a 404) just has
    /// no pipeline; rate limits, a rejected token (401) and network errors still fail.
    pub(super) async fn checks_soft(
        &self,
        project: &ForgeProject,
        sha: &str,
    ) -> Result<(Option<ForgePipeline>, bool), GbError> {
        match self.checks(project, sha).await {
            Err(e) if e.kind == GbErrorKind::NotFound || crate::http::is_forbidden(&e) => Ok((None, false)),
            r => r,
        }
    }

    /// A commit's checks and statuses as one pipeline, and whether both answered 304.
    async fn checks(&self, project: &ForgeProject, sha: &str) -> Result<(Option<ForgePipeline>, bool), GbError> {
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
