//! People: commit-author avatars (by noreply email, by commit, by name), the user search, and a
//! PR's reviewers and assignees.

use super::{GitHubProvider, json, unreadable};
use crate::avatar_cache::{Lookup, payload_of};
use crate::http::{Method, encode_component};
use crate::known_names::NameMatch;
use gitvolt_core::avatar::AvatarPayload;
use gitvolt_core::error::{GbError, GbErrorKind};
use gitvolt_core::forge::*;
use serde_json::Value;

// --- GitHub commit-author avatars ---
/// No commit-author lookup while fewer API requests than this are left this hour: avatars are
/// the least of what the account's budget is for.
pub const AUTHOR_LOOKUP_FLOOR: u32 = 500;
// --- end GitHub commit-author avatars ---

/// The user id in a `<id>+<login>@users.noreply.github.com` email.
pub fn noreply_id(email: &str) -> Option<u64> {
    gitvolt_core::avatar::github_noreply_id(email)
}

/// The login in an older `<login>@users.noreply.github.com` email (no id): a GitHub login, 1–39
/// letters, digits or single inner hyphens.
pub fn noreply_login(email: &str) -> Option<&str> {
    let email = email.trim();
    let at = email.len().checked_sub("@users.noreply.github.com".len())?;
    let (local, domain) = (email.get(..at)?, email.get(at..)?);
    let ok = domain.eq_ignore_ascii_case("@users.noreply.github.com")
        && (1..=39).contains(&local.len())
        && local.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && !local.starts_with('-')
        && !local.ends_with('-')
        && !local.contains("--");
    ok.then_some(local)
}

pub const PEOPLE_PAGES: usize = 3;
pub const PEOPLE_SHOWN: usize = 20;

impl GitHubProvider {
    pub(super) fn avatar_for_email<'a>(&'a self, email: &'a str) -> ForgeFuture<'a, Option<AvatarPayload>> {
        Box::pin(async move {
            let email = email.trim();
            // The avatar host also serves a picture by login (a redirect to its `/u/<id>`).
            let url = match (noreply_id(email), noreply_login(email)) {
                (Some(id), _) => Some(format!("{}/u/{id}?s=80", self.avatars_base)),
                (None, Some(login)) => Some(format!("{}/{login}?s=80", self.avatars_base)),
                (None, None) => {
                    self.learned.lock().expect("learned avatars poisoned").get(&email.to_ascii_lowercase()).cloned()
                }
            };
            let Some(url) = url else { return Ok(None) };
            if let Some(cache) = &self.cache {
                match cache.lookup(email) {
                    Lookup::Found(p) => return Ok(Some(p)),
                    Lookup::Missing => return Ok(None),
                    Lookup::Unknown => {}
                }
            }
            // `own_origin` is the API's: the avatar host is another origin, so no token goes there.
            let found = self.http.get_image(&url, &self.api_base).await?;
            Ok(match (found, &self.cache) {
                (Some((ct, bytes)), Some(cache)) => cache.store_found(email, &ct, &bytes),
                (Some((ct, bytes)), None) => payload_of(&ct, &bytes),
                (None, Some(cache)) => {
                    cache.store_missing(email);
                    None
                }
                (None, None) => None,
            })
        })
    }

    // --- GitHub commit-author avatars ---
    /// `GET /repos/{o}/{r}/commits?author=<email>&per_page=1`: GitHub's `author` filter matches
    /// the commit author's email, and the first commit's `author` is the account GitHub linked it
    /// to. Its `avatar_url` is fetched without the token and kept under the email (disk cache,
    /// `learned`); no linked account is "none" for a day. Each email is asked once a session, one
    /// at a time, and never while under `AUTHOR_LOOKUP_FLOOR` requests are left. Never the search
    /// API. The email is never logged.
    pub(super) fn avatar_for_email_in<'a>(
        &'a self,
        project: &'a ForgeProject,
        email: &'a str,
    ) -> ForgeFuture<'a, Option<AvatarPayload>> {
        Box::pin(async move {
            let email = email.trim().to_ascii_lowercase();
            if email.is_empty() || noreply_id(&email).is_some() || noreply_login(&email).is_some() {
                return Ok(None);
            }
            let miss_key = format!("author:{email}");
            if let Some(cache) = &self.cache {
                if let Lookup::Found(p) = cache.lookup(&email) {
                    return Ok(Some(p));
                }
                if let Lookup::Missing = cache.lookup(&miss_key) {
                    return Ok(None);
                }
            }
            let low = |s: &Self| s.http.rate_limit().remaining.is_some_and(|n| n < AUTHOR_LOOKUP_FLOOR);
            if low(self) || self.authors_asked.lock().expect("authors poisoned").contains_key(&email) {
                return Ok(None);
            }
            let _turn = self.author_turn.lock().await;
            // Checked again in turn: the request before this one may have spent the budget, or asked for this email.
            if low(self) || !self.authors_asked.lock().expect("authors poisoned").insert_new(email.clone(), ()) {
                return Ok(None);
            }
            let path =
                format!("{}/commits?author={}&per_page=1", Self::repo_url(&project.path)?, encode_component(&email));
            let items: Vec<Value> = self.http.get_uncached(&path).await?.json(&self.host)?;
            let linked = items
                .first()
                .and_then(|c| c["author"]["avatar_url"].as_str())
                .and_then(|u| avatar_fetch_url(u, &[&self.avatars_base]).filter(|u| !is_gravatar_url(u)));
            let Some(url) = linked else {
                if let Some(cache) = &self.cache {
                    cache.store_missing(&miss_key);
                }
                return Ok(None);
            };
            self.learn_avatar(&email, &url);
            // `own_origin` is the API's: the avatar host is another origin, so no token goes there.
            let found = self.http.get_image(&url, &self.api_base).await?;
            Ok(match (found, &self.cache) {
                (Some((ct, bytes)), Some(cache)) => cache.store_found(&email, &ct, &bytes),
                (Some((ct, bytes)), None) => payload_of(&ct, &bytes),
                (None, Some(cache)) => {
                    cache.store_missing(&miss_key);
                    None
                }
                (None, None) => None,
            })
        })
    }
    // --- end GitHub commit-author avatars ---

    // --- commit-author avatars by name ---
    /// Only `known_names` (free): GitHub's user search is its own tight budget, and the commits
    /// lookup above already asks GitHub who an email is. The one person seen whose login (or
    /// name) is exactly `name`: their picture from the avatar host, without the token, kept under
    /// `email` (disk cache, `learned`).
    pub(super) fn avatar_for_name<'a>(
        &'a self,
        email: &'a str,
        name: &'a str,
    ) -> ForgeFuture<'a, Option<AvatarPayload>> {
        Box::pin(async move {
            let email = email.trim().to_ascii_lowercase();
            if email.is_empty() || noreply_id(&email).is_some() || noreply_login(&email).is_some() {
                return Ok(None);
            }
            if let Some(cache) = &self.cache
                && let Lookup::Found(p) = cache.lookup(&email)
            {
                return Ok(Some(p));
            }
            let NameMatch::One(Some(url)) = self.names.find(name) else { return Ok(None) };
            let Some(url) = avatar_fetch_url(&url, &[&self.avatars_base]).filter(|u| !is_gravatar_url(u)) else {
                return Ok(None);
            };
            self.learn_avatar(&email, &url);
            // `own_origin` is the API's: the avatar host is another origin, so no token goes there.
            Ok(match (self.http.get_image(&url, &self.api_base).await?, &self.cache) {
                (Some((ct, bytes)), Some(cache)) => cache.store_found(&email, &ct, &bytes),
                (Some((ct, bytes)), None) => payload_of(&ct, &bytes),
                (None, _) => None,
            })
        })
    }
    // --- end commit-author avatars by name ---

    pub(super) fn search_users<'a>(
        &'a self,
        project: &'a ForgeProject,
        query: &'a str,
    ) -> ForgeFuture<'a, Vec<ForgeUser>> {
        Box::pin(async move {
            let repo = Self::repo_url(&project.path)?;
            let all = self.http.get_pages(&format!("{repo}/assignees?per_page=100"), PEOPLE_PAGES).await?;
            let users: Vec<ForgeUser> =
                all.iter().filter_map(json::user).filter(|u| json::matches(u, query)).take(PEOPLE_SHOWN).collect();
            self.names.learn_all(&users);
            Ok(users)
        })
    }
}

impl GitHubProvider {
    /// Withdraws review requests, then asks the added people. GitHub can't take back a review
    /// already submitted (removing someone only withdraws a pending request; their review stays
    /// on the PR), so removing a reviewer who reviewed is refused, saying so, before any write.
    pub(super) async fn change_reviewers(
        &self,
        project: &ForgeProject,
        number: u64,
        change: &PeopleEdit,
    ) -> Result<(), GbError> {
        let path = format!("{}/pulls/{number}/requested_reviewers", Self::repo_url(&project.path)?);
        if !change.remove.is_empty() {
            // The PR as it is now, not as a GET moments ago saw it.
            self.http.expire_fresh();
            let logins = match json::requested_logins(&self.pull_json(project, number).await?, &change.remove) {
                Ok(logins) => logins,
                Err(reviewed) => {
                    let who = self.logins(&reviewed).await?.join(", ");
                    return Err(GbError::new(
                        GbErrorKind::InvalidInput,
                        format!("{who} already reviewed: GitHub keeps a submitted review, so they stay a reviewer"),
                    ));
                }
            };
            self.http.send_json(Method::Delete, &path, &json!({ "reviewers": logins })).await?;
        }
        if !change.add.is_empty() {
            self.http.send_json(Method::Post, &path, &json!({ "reviewers": self.logins(&change.add).await? })).await?;
        }
        Ok(())
    }

    pub(super) async fn change_assignees(
        &self,
        project: &ForgeProject,
        number: u64,
        change: &PeopleEdit,
    ) -> Result<(), GbError> {
        let path = format!("{}/issues/{number}/assignees", Self::repo_url(&project.path)?);
        if !change.remove.is_empty() {
            self.http
                .send_json(Method::Delete, &path, &json!({ "assignees": self.logins(&change.remove).await? }))
                .await?;
        }
        if !change.add.is_empty() {
            let logins = self.logins(&change.add).await?;
            let r = self.http.send_json(Method::Post, &path, &json!({ "assignees": logins })).await?;
            let missing = json::not_assigned(&r.json(&self.host)?, &logins);
            if !missing.is_empty() {
                return Err(GbError::new(
                    GbErrorKind::InvalidInput,
                    format!("GitHub didn't assign {}: they can't be assigned in {}", missing.join(", "), project.path),
                ));
            }
        }
        Ok(())
    }

    /// GitHub's reviewers and assignees are logins; `CreateMr` carries ids.
    /// `GET /user/{id}` is ETag-cached: a repeat is a 304.
    pub(super) async fn logins(&self, ids: &[u64]) -> Result<Vec<String>, GbError> {
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            let r = self.http.get(&format!("/user/{id}")).await.map_err(|e| match e.kind {
                GbErrorKind::NotFound => {
                    GbError::new(GbErrorKind::InvalidInput, format!("{} has no user {id}", self.host))
                }
                _ => e,
            })?;
            out.push(json::user(&r.json(&self.host)?).ok_or_else(|| unreadable(&self.host, "user"))?.username);
        }
        Ok(out)
    }
}
