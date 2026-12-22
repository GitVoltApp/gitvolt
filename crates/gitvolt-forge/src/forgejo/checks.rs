//! A commit's statuses, Forgejo's checks.

use super::{ForgejoProvider, json};
use crate::github::GitHubProvider;
use crate::http::encode_component;
use crate::time::unix_now;
use gitvolt_core::error::{GbError, GbErrorKind};
use gitvolt_core::forge::*;

/// The graph's commits one ask looks up, a request each (the UI asks for branch tips only)…
pub const COMMIT_LOOKUPS: usize = 40;
/// …this many at once: the account's other requests keep half of its `PARALLEL`.
const AT_ONCE: usize = 2;

impl ForgejoProvider {
    /// The graph's commits' statuses.
    pub(super) async fn commit_pipelines(
        &self,
        project: &ForgeProject,
        shas: &[String],
        ask: PipelineAsk,
    ) -> PipelineReport {
        let _turn = self.checks.turn().await;
        let now = unix_now();
        let due = self.checks.due(project.id, shas, ask, now, |m| self.http.still_fresh(m));
        let read = if due.is_empty() { None } else { Some(self.read_statuses(project, &due, now).await) };
        self.checks.report(project.id, shas, read, self.http.rate_limit(), now)
    }

    async fn read_statuses(&self, project: &ForgeProject, due: &[String], now: i64) -> Result<(), GbError> {
        let one = async |sha: Option<&String>| -> Result<(), GbError> {
            let Some(sha) = sha else { return Ok(()) };
            let (p, _) = self.status_soft(project, sha).await?;
            self.checks.put_commit(project.id, sha, p, true, now, self.http.fresh_mark());
            Ok(())
        };
        for pair in due[..due.len().min(COMMIT_LOOKUPS)].chunks(AT_ONCE) {
            let (a, b) = tokio::join!(one(pair.first()), one(pair.get(1)));
            a.and(b)?;
        }
        Ok(())
    }

    /// A commit's statuses as one pipeline; a token that can't read them has none.
    pub(super) async fn status_soft(
        &self,
        project: &ForgeProject,
        sha: &str,
    ) -> Result<(Option<CommitPipeline>, bool), GbError> {
        let repo = GitHubProvider::repo_url(&project.path)?;
        match self.http.get(&format!("{repo}/commits/{}/status", encode_component(sha))).await {
            Ok(r) => {
                Ok((json::status(&r.json(&self.host)?, &format!("{}/commit/{sha}", project.web_url)), r.not_modified))
            }
            Err(e) if e.kind == GbErrorKind::NotFound || crate::http::is_forbidden(&e) => Ok((None, false)),
            Err(e) => Err(e),
        }
    }
}
