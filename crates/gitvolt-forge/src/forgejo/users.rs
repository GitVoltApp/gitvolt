//! People: avatars (seen in API data, or by name), the user search, and a PR's reviewers and
//! assignees.

use super::{ForgejoProvider, json};
use crate::avatar_cache::{Lookup, payload_of};
use crate::github::GitHubProvider;
use crate::http::{Method, encode_component};
use crate::known_names::NameMatch;
use gitvolt_core::avatar::AvatarPayload;
use gitvolt_core::error::{GbError, GbErrorKind};
use gitvolt_core::forge::*;
use serde_json::Value;

pub const PEOPLE_SHOWN: usize = 20;

impl ForgejoProvider {
    /// Forgejo can't look a picture up by email: only an email → avatar seen in API data (a
    /// user's public email), on the host's own avatar paths, fetched without the token.
    pub(super) fn avatar_for_email<'a>(&'a self, email: &'a str) -> ForgeFuture<'a, Option<AvatarPayload>> {
        Box::pin(async move {
            let email = email.trim().to_ascii_lowercase();
            let bases = self.avatar_bases();
            let learned = self.learned.lock().expect("learned avatars poisoned").get(&email).cloned();
            let Some(url) = learned
                .and_then(|u| avatar_fetch_url(&u, &[bases[0].as_str(), bases[1].as_str()]))
                .filter(|u| !is_gravatar_url(u))
            else {
                return Ok(None);
            };
            if let Some(cache) = &self.cache {
                match cache.lookup(&email) {
                    Lookup::Found(p) => return Ok(Some(p)),
                    Lookup::Missing => return Ok(None),
                    Lookup::Unknown => {}
                }
            }
            Ok(match (self.http.get_image(&url, &self.api_base).await?, &self.cache) {
                (Some((ct, bytes)), Some(cache)) => cache.store_found(&email, &ct, &bytes),
                (Some((ct, bytes)), None) => payload_of(&ct, &bytes),
                (None, Some(cache)) => {
                    cache.store_missing(&email);
                    None
                }
                (None, None) => None,
            })
        })
    }

    /// Only `known_names` (free): the one person seen with exactly that name or login.
    pub(super) fn avatar_for_name<'a>(
        &'a self,
        email: &'a str,
        name: &'a str,
    ) -> ForgeFuture<'a, Option<AvatarPayload>> {
        Box::pin(async move {
            let email = email.trim().to_ascii_lowercase();
            if email.is_empty() {
                return Ok(None);
            }
            if let Some(cache) = &self.cache
                && let Lookup::Found(p) = cache.lookup(&email)
            {
                return Ok(Some(p));
            }
            let NameMatch::One(Some(url)) = self.names.find(name) else { return Ok(None) };
            let bases = self.avatar_bases();
            let Some(url) =
                avatar_fetch_url(&url, &[bases[0].as_str(), bases[1].as_str()]).filter(|u| !is_gravatar_url(u))
            else {
                return Ok(None);
            };
            self.learned.lock().expect("learned avatars poisoned").insert(email.clone(), url.clone());
            Ok(match (self.http.get_image(&url, &self.api_base).await?, &self.cache) {
                (Some((ct, bytes)), Some(cache)) => cache.store_found(&email, &ct, &bytes),
                (Some((ct, bytes)), None) => payload_of(&ct, &bytes),
                (None, _) => None,
            })
        })
    }

    pub(super) fn search_users<'a>(
        &'a self,
        _project: &'a ForgeProject,
        query: &'a str,
    ) -> ForgeFuture<'a, Vec<ForgeUser>> {
        Box::pin(async move {
            let v: Value = self
                .http
                .get(&format!("/users/search?q={}&limit={PEOPLE_SHOWN}", encode_component(query.trim())))
                .await?
                .json(&self.host)?;
            let users: Vec<ForgeUser> = json::users(&v["data"]).into_iter().take(PEOPLE_SHOWN).collect();
            self.names.learn_all(&users);
            Ok(users)
        })
    }
}

impl ForgejoProvider {
    /// Forgejo's reviewers and assignees are logins; GitVolt's are ids (`/users/search?uid=`).
    async fn logins(&self, ids: &[u64]) -> Result<Vec<String>, GbError> {
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            let v: Value = self.http.get(&format!("/users/search?uid={id}")).await?.json(&self.host)?;
            let u = v["data"]
                .as_array()
                .and_then(|a| a.iter().find_map(json::user))
                .ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, format!("{} has no user {id}", self.host)))?;
            out.push(u.username);
        }
        Ok(out)
    }

    /// The assignees after `change`, as the whole list Forgejo's edit takes.
    pub(super) async fn change_assignees(
        &self,
        project: &ForgeProject,
        number: u64,
        change: &PeopleEdit,
    ) -> Result<(), GbError> {
        self.http.expire_fresh();
        let pr = self.pull_json(project, number).await?;
        let current = json::users(&pr["assignees"]);
        let ids = change.apply(&current.iter().map(|u| u.id).collect::<Vec<_>>());
        let mut logins = Vec::with_capacity(ids.len());
        for id in ids {
            match current.iter().find(|u| u.id == id) {
                Some(u) => logins.push(u.username.clone()),
                None => logins.extend(self.logins(&[id]).await?),
            }
        }
        let path = format!("{}/pulls/{number}", GitHubProvider::repo_url(&project.path)?);
        self.http.send_json(Method::Patch, &path, &json!({ "assignees": logins })).await?;
        Ok(())
    }

    pub(super) async fn change_reviewers(
        &self,
        project: &ForgeProject,
        number: u64,
        change: &PeopleEdit,
    ) -> Result<(), GbError> {
        let path = format!("{}/pulls/{number}/requested_reviewers", GitHubProvider::repo_url(&project.path)?);
        if !change.remove.is_empty() {
            self.http
                .send_json(Method::Delete, &path, &json!({ "reviewers": self.logins(&change.remove).await? }))
                .await?;
        }
        if !change.add.is_empty() {
            self.http.send_json(Method::Post, &path, &json!({ "reviewers": self.logins(&change.add).await? })).await?;
        }
        Ok(())
    }
}
