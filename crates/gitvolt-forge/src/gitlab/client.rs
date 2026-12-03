//! The token's user, the version, the project and its forks, and GraphQL.

use super::{GitLabProvider, json, unreadable};
use crate::http::Method;
use gitvolt_core::error::{GbError, GbErrorKind};
use gitvolt_core::forge::*;
use serde_json::Value;

pub const FORKS_PER_PAGE: u32 = 100;
pub const FORK_PAGES: usize = 3;

impl GitLabProvider {
    pub(super) fn current_user(&self) -> ForgeFuture<'_, ForgeUser> {
        Box::pin(async move {
            let r = self.http.get("/user").await?;
            let user = json::user(&r.json(&self.host)?).ok_or_else(|| unreadable(&self.host, "user"))?;
            self.names.learn(&user);
            Ok(user)
        })
    }

    pub(super) fn check_token(&self) -> ForgeFuture<'_, TokenCheck> {
        Box::pin(async move {
            let user = self.current_user().await?;
            // GitLab ≥ 15.5 describes the token itself. An older one (404), or a token that isn't
            // a personal one (401), can't say: accepted, and a write says so later.
            let write = match self.http.get("/personal_access_tokens/self").await {
                Ok(r) => json::token_write(&r.json(&self.host)?),
                Err(e) if matches!(e.kind, GbErrorKind::NotFound | GbErrorKind::AuthFailed) => WriteAccess::Unknown,
                Err(e) => return Err(e),
            };
            Ok(TokenCheck { user, write })
        })
    }

    pub(super) fn version(&self) -> ForgeFuture<'_, Option<String>> {
        Box::pin(async move {
            let r = self.http.get("/version").await?;
            Ok(r.json::<Value>(&self.host)?["version"].as_str().map(str::to_string))
        })
    }

    pub(super) fn project<'a>(&'a self, path: &'a str) -> ForgeFuture<'a, Fresh<ForgeProject>> {
        Box::pin(async move {
            let r = self.http.get(&Self::project_url(path)).await?;
            let p = json::project(&self.host, &r.json(&self.host)?).ok_or_else(|| unreadable(&self.host, "project"))?;
            Ok(Self::fresh(p, &r))
        })
    }

    pub(super) fn project_settings<'a>(&'a self, project: &'a ForgeProject) -> ForgeFuture<'a, ForgeProjectSettings> {
        Box::pin(async move {
            let r = self.http.get(&Self::project_url(&project.id.to_string())).await?;
            Ok(json::settings(&r.json(&self.host)?))
        })
    }

    pub(super) fn forks<'a>(&'a self, project: &'a ForgeProject) -> ForgeFuture<'a, Vec<ForgeProject>> {
        Box::pin(async move {
            let path =
                format!("/projects/{}/forks?per_page={FORKS_PER_PAGE}&order_by=last_activity_at&sort=desc", project.id);
            Ok(self
                .http
                .get_pages(&path, FORK_PAGES)
                .await?
                .iter()
                .filter_map(|v| json::project(&self.host, v))
                .collect())
        })
    }

    // --- forks paging ---
    pub(super) fn forks_page<'a>(
        &'a self,
        project: &'a ForgeProject,
        page: u32,
        per_page: u32,
    ) -> ForgeFuture<'a, ForkPage> {
        Box::pin(async move {
            let path = format!(
                "/projects/{}/forks?order_by=last_activity_at&sort=desc&per_page={per_page}&page={page}",
                project.id
            );
            let r = self.http.get(&path).await?;
            let items: Vec<Value> = r.json(&self.host)?;
            Ok(ForkPage {
                forks: items.iter().filter_map(|v| json::project(&self.host, v)).collect(),
                next: r.next_page.is_some().then(|| page + 1),
            })
        })
    }
    // --- end forks paging ---
}

impl GitLabProvider {
    /// The token's user, asked once.
    pub(super) async fn me(&self) -> Result<ForgeUser, GbError> {
        let cached = self.me.lock().expect("me poisoned").clone();
        if let Some(u) = cached {
            return Ok(u);
        }
        let u = self.current_user().await?;
        *self.me.lock().expect("me poisoned") = Some(u.clone());
        Ok(u)
    }

    /// One GraphQL request (`/api/graphql`); the answer, `errors` and all.
    pub(super) async fn graphql(&self, query: &str, variables: Value) -> Result<Value, GbError> {
        self.gql
            .send_json(Method::Post, &self.gql_url, &json!({ "query": query, "variables": variables }))
            .await?
            .json(&self.host)
    }
}
