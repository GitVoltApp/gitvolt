//! The listed MRs' pipelines: the project's recent ones, kept by commit.

use super::{GitLabProvider, json};
use crate::time::{parse_rfc3339, unix_now};
use gitvolt_core::forge::*;
use serde_json::Value;
use std::collections::HashMap;

impl GitLabProvider {
    /// The project's recent pipelines by commit; `None` when they couldn't be read (a project
    /// without CI answers an empty list).
    async fn fetch_pipelines(&self, project: &ForgeProject) -> Option<HashMap<String, ForgePipeline>> {
        match self
            .http
            .get(&format!("/projects/{}/pipelines?per_page=100&order_by=updated_at&sort=desc", project.id))
            .await
        {
            Ok(r) => r.json::<Value>(&self.host).ok().map(|v| json::pipelines_by_sha(&v)),
            Err(e) => {
                tracing::debug!("pipelines from {}: {}", self.host, e.message);
                None
            }
        }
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
        if heads.is_empty() || !self.pipelines.needs(heads.iter().copied(), now) {
            return;
        }
        if let Some(found) = self.fetch_pipelines(project).await {
            for (sha, stamp) in heads {
                self.pipelines.put(sha, found.get(sha).cloned(), stamp, now);
            }
        }
    }
}
