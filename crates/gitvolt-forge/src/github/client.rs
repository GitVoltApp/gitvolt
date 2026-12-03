//! The token's user, the repository and its forks, and the request helpers: list pages and
//! GraphQL.

use super::{GitHubProvider, json, unreadable};
use crate::http::Method;
use gitvolt_core::error::{GbError, GbErrorKind};
use gitvolt_core::forge::*;
use serde_json::Value;

pub const FORKS_PER_PAGE: u32 = 100;
pub const FORK_PAGES: usize = 3;

/// How long a failed ask of who the user is stands before it's asked again (`me_soft`).
pub const ME_RETRY: std::time::Duration = std::time::Duration::from_secs(600);

impl GitHubProvider {
    pub(super) fn current_user(&self) -> ForgeFuture<'_, ForgeUser> {
        Box::pin(async move {
            let r = self.http.get("/user").await?;
            let user = json::user(&r.json(&self.host)?).ok_or_else(|| unreadable(&self.host, "user"))?;
            if let (Some(email), Some(url)) = (&user.email, &user.avatar_url) {
                self.learn_avatar(email, url);
            }
            self.names.learn(&user);
            Ok(user)
        })
    }

    pub(super) fn check_token(&self) -> ForgeFuture<'_, TokenCheck> {
        Box::pin(async move {
            let r = self.http.get("/user").await?;
            let user = json::user(&r.json(&self.host)?).ok_or_else(|| unreadable(&self.host, "user"))?;
            if let (Some(email), Some(url)) = (&user.email, &user.avatar_url) {
                self.learn_avatar(email, url);
            }
            self.names.learn(&user);
            Ok(TokenCheck { user, write: json::token_write(r.oauth_scopes.as_deref()) })
        })
    }

    pub(super) fn project<'a>(&'a self, path: &'a str) -> ForgeFuture<'a, Fresh<ForgeProject>> {
        Box::pin(async move {
            let r = self.http.get(&Self::repo_url(path)?).await?;
            let p =
                json::project(&self.host, &r.json(&self.host)?).ok_or_else(|| unreadable(&self.host, "repository"))?;
            Ok(Self::fresh(p, &r))
        })
    }

    pub(super) fn project_settings<'a>(&'a self, project: &'a ForgeProject) -> ForgeFuture<'a, ForgeProjectSettings> {
        Box::pin(async move {
            let r = self.http.get(&Self::repo_url(&project.path)?).await?;
            Ok(json::settings(&r.json(&self.host)?))
        })
    }

    pub(super) fn forks<'a>(&'a self, project: &'a ForgeProject) -> ForgeFuture<'a, Vec<ForgeProject>> {
        Box::pin(async move {
            let path = format!("{}/forks?per_page={FORKS_PER_PAGE}&sort=newest", Self::repo_url(&project.path)?);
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
            let path = format!("{}/forks?sort=newest&per_page={per_page}&page={page}", Self::repo_url(&project.path)?);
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

impl GitHubProvider {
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

    /// The token's user's id, for what does without it (a fork's update offer): `None` when it
    /// can't be asked, and a failed ask (a token that can't read `/user`) isn't repeated on every
    /// poll, only after `ME_RETRY`.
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

    /// Every page of a list (`HttpClient::get_pages`, or `get_pages_as` with `accept`), and
    /// whether each page was a 304.
    pub(super) async fn pages_fresh(
        &self,
        path: &str,
        max_pages: usize,
        accept: Option<&'static str>,
    ) -> Result<(Vec<Value>, bool), GbError> {
        let (mut out, mut same) = (Vec::new(), true);
        let mut next = Some(path.to_string());
        for _ in 0..max_pages {
            let Some(p) = next.take() else { break };
            let r = match accept {
                Some(a) => self.http.get_as(&p, a).await?,
                None => self.http.get(&p).await?,
            };
            same &= r.not_modified;
            out.extend(r.json::<Vec<Value>>(&self.host)?);
            next = r.next_page;
        }
        Ok((out, same))
    }

    // --- auto-merge ---
    /// A GraphQL mutation; its first error, said plainly by `refused`.
    pub(super) async fn mutate(&self, body: &Value, refused: impl Fn(&str) -> GbError) -> Result<(), GbError> {
        let r = self.http.send_json(Method::Post, "/graphql", body).await?;
        match r.json::<Value>(&self.host)?["errors"][0]["message"].as_str() {
            Some(message) => Err(refused(message)),
            None => Ok(()),
        }
    }
    // --- end auto-merge ---

    /// A GraphQL request's `data.<field>`; its first error, in GitHub's words, as a refusal.
    pub(super) async fn graphql_data(&self, body: &Value, field: &str) -> Result<Value, GbError> {
        let v: Value = self.http.send_json(Method::Post, "/graphql", body).await?.json(&self.host)?;
        if let Some(m) = v["errors"][0]["message"].as_str() {
            return Err(GbError::new(GbErrorKind::InvalidInput, format!("GitHub: {m}")));
        }
        Ok(v["data"][field].clone())
    }
}
