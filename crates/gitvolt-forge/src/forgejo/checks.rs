//! A commit's statuses, Forgejo's checks.

use super::{ForgejoProvider, json};
use crate::github::GitHubProvider;
use crate::http::encode_component;
use gitvolt_core::error::{GbError, GbErrorKind};
use gitvolt_core::forge::*;

impl ForgejoProvider {
    /// A commit's statuses as one pipeline; a token that can't read them has none.
    pub(super) async fn status_soft(
        &self,
        project: &ForgeProject,
        sha: &str,
    ) -> Result<(Option<ForgePipeline>, bool), GbError> {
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
