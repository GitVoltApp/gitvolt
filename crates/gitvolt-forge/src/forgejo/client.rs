//! The token's user, the version, the repository and its forks.

use super::{ForgejoProvider, PER_PAGE, json, unreadable};
use crate::github::GitHubProvider;
use gitvolt_core::error::GbError;
use gitvolt_core::forge::*;
use serde_json::Value;

pub const FORK_PAGES: usize = 3;

/// How long a failed ask of who the user is stands before it's asked again (`me_soft`).
pub const ME_RETRY: std::time::Duration = std::time::Duration::from_secs(600);

impl ForgejoProvider {
    /// `11.0.1+gitea-1.22.0`.
    pub(super) fn version(&self) -> ForgeFuture<'_, Option<String>> {
        Box::pin(async move {
            let r = self.http.get("/version").await?;
            Ok(json::text_of(&r.json::<Value>(&self.host)?["version"]))
        })
    }

    pub(super) fn project<'a>(&'a self, path: &'a str) -> ForgeFuture<'a, Fresh<ForgeProject>> {
        Box::pin(async move {
            let r = self.http.get(&GitHubProvider::repo_url(path)?).await?;
            let p =
                json::project(&self.host, &r.json(&self.host)?).ok_or_else(|| unreadable(&self.host, "repository"))?;
            Ok(Self::fresh(p, &r))
        })
    }

    pub(super) fn project_settings<'a>(&'a self, project: &'a ForgeProject) -> ForgeFuture<'a, ForgeProjectSettings> {
        Box::pin(async move {
            let r = self.http.get(&GitHubProvider::repo_url(&project.path)?).await?;
            Ok(json::settings(&r.json(&self.host)?))
        })
    }

    pub(super) fn forks<'a>(&'a self, project: &'a ForgeProject) -> ForgeFuture<'a, Vec<ForgeProject>> {
        Box::pin(async move {
            let path = format!("{}/forks?limit={PER_PAGE}", GitHubProvider::repo_url(&project.path)?);
            let mut forks: Vec<ForgeProject> = self
                .http
                .get_pages(&path, FORK_PAGES)
                .await?
                .iter()
                .filter_map(|v| json::project(&self.host, v))
                .collect();
            forks.sort_by_key(|f| std::cmp::Reverse(f.updated_at));
            Ok(forks)
        })
    }

    pub(super) fn forks_page<'a>(
        &'a self,
        project: &'a ForgeProject,
        page: u32,
        per_page: u32,
    ) -> ForgeFuture<'a, ForkPage> {
        Box::pin(async move {
            let path = format!("{}/forks?page={page}&limit={per_page}", GitHubProvider::repo_url(&project.path)?);
            let r = self.http.get(&path).await?;
            let items: Vec<Value> = r.json(&self.host)?;
            Ok(ForkPage {
                forks: items.iter().filter_map(|v| json::project(&self.host, v)).collect(),
                next: r.next_page.is_some().then(|| page + 1),
            })
        })
    }
}

impl ForgejoProvider {
    pub(super) async fn user_json(&self) -> Result<ForgeUser, GbError> {
        let r = self.http.get("/user").await?;
        let user = json::user(&r.json(&self.host)?).ok_or_else(|| unreadable(&self.host, "user"))?;
        self.learn(&user);
        Ok(user)
    }

    /// The token's user, asked once.
    pub(super) async fn me(&self) -> Result<ForgeUser, GbError> {
        let cached = self.me.lock().expect("me poisoned").clone();
        if let Some(u) = cached {
            return Ok(u);
        }
        let u = self.user_json().await?;
        *self.me.lock().expect("me poisoned") = Some(u.clone());
        Ok(u)
    }

    /// The token's user's id, or `None` when it can't be asked; a failed ask isn't repeated
    /// before `ME_RETRY`.
    pub(super) async fn me_soft(&self) -> Option<u64> {
        if self.me_failed.lock().expect("me poisoned").is_some_and(|t| t.elapsed() < ME_RETRY) {
            return None;
        }
        match self.me().await {
            Ok(u) => Some(u.id),
            Err(_) => {
                *self.me_failed.lock().expect("me poisoned") = Some(std::time::Instant::now());
                None
            }
        }
    }
}
