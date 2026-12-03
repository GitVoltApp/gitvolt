//! People: avatars (by email, and a commit author's by name), the member search and the
//! project's people limits.

use super::{GitLabProvider, json};
use crate::avatar_cache::{Lookup, payload_of};
use crate::http::{encode_component, under};
use crate::known_names::{NameMatch, normalize};
use gitvolt_core::avatar::AvatarPayload;
use gitvolt_core::error::GbError;
use gitvolt_core::forge::*;
use serde_json::Value;
use std::collections::HashMap;

pub const USERS_PER_PAGE: u32 = 20;

/// The project's people limits, from any one of its MRs (the flags are the namespace's tier's).
pub const PEOPLE_LIMITS_QUERY: &str = "query($path: ID!) { project(fullPath: $path) { mergeRequests(first: 1) { nodes { allowsMultipleReviewers allowsMultipleAssignees } } } }";

// --- commit-author avatars by name ---
/// A name search asks for this many users: an exact match ranks among the first.
pub const NAME_SEARCH_PER_PAGE: u32 = 5;
/// No name search while fewer API requests than this are left: avatars are the least of what the
/// account's budget is for.
pub const NAME_SEARCH_FLOOR: u32 = 100;

impl GitLabProvider {
    /// `/users?search=<name>` once a session per name (`avatar_for_name`), its users learned; who
    /// among them is exactly `key` (normalized). A search answered with no single match is "none"
    /// on disk for the misses' TTL; one that couldn't be asked (rate floor, already asked) is
    /// `Unknown`.
    async fn search_name(&self, key: &str) -> Result<NameMatch, GbError> {
        let miss_key = format!("name-search:{key}");
        if let Some(cache) = &self.avatars
            && let Lookup::Missing = cache.lookup(&miss_key)
        {
            return Ok(NameMatch::Unknown);
        }
        let low = |s: &Self| s.http.rate_limit().remaining.is_some_and(|n| n < NAME_SEARCH_FLOOR);
        if low(self) || self.names_asked.lock().expect("names poisoned").contains_key(&key.to_string()) {
            return Ok(self.names.find(key));
        }
        let _turn = self.name_turn.lock().await;
        // Checked again in turn: the search before this one may have spent the budget, or asked this name.
        if low(self) || !self.names_asked.lock().expect("names poisoned").insert_new(key.to_string(), ()) {
            return Ok(self.names.find(key));
        }
        let path = format!("/users?search={}&per_page={NAME_SEARCH_PER_PAGE}", encode_component(key));
        let found: Vec<ForgeUser> = self
            .http
            .get_uncached(&path)
            .await?
            .json::<Vec<Value>>(&self.host)?
            .iter()
            .filter_map(json::user)
            .collect();
        let exact: HashMap<u64, Option<String>> = found
            .iter()
            .filter(|u| normalize(&u.name) == key || normalize(&u.username) == key)
            .map(|u| (u.id, u.avatar_url.clone()))
            .collect();
        self.names.learn_all(&found);
        if exact.len() == 1 {
            return Ok(NameMatch::One(exact.into_values().next().flatten()));
        }
        if let Some(cache) = &self.avatars {
            cache.store_missing(&miss_key);
        }
        Ok(if exact.is_empty() { NameMatch::Unknown } else { NameMatch::Many })
    }
}
// --- end commit-author avatars by name ---

impl GitLabProvider {
    pub(super) fn avatar_for_email<'a>(&'a self, email: &'a str) -> ForgeFuture<'a, Option<AvatarPayload>> {
        Box::pin(async move {
            let email = email.trim();
            if email.is_empty() {
                return Ok(None);
            }
            if let Some(cache) = &self.avatars {
                match cache.lookup(email) {
                    Lookup::Found(p) => return Ok(Some(p)),
                    Lookup::Missing => return Ok(None),
                    Lookup::Unknown => {}
                }
            }
            // A commit author found by name (`avatar_for_name`) whose picture wasn't kept on disk.
            let learned = self.learned.lock().expect("learned avatars poisoned").get(&email.to_lowercase()).cloned();
            let url = match learned {
                Some(u) => Some(u),
                None => {
                    let r =
                        self.http.get_uncached(&format!("/avatar?email={}&size=80", encode_component(email))).await?;
                    r.json::<Value>(&self.host)?["avatar_url"].as_str().map(str::to_string)
                }
            };
            // Only an image the forge itself hosts. A Gravatar URL falls through to GitVolt's own
            // Gravatar lookup, which follows the user's Gravatar setting.
            let found = match url.filter(|u| under(u, &self.web)) {
                Some(u) => self.http.get_image(&u, &self.web).await?,
                None => None,
            };
            Ok(match (found, &self.avatars) {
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

    // --- commit-author avatars by name ---
    /// `known_names` first (free); a name nobody seen has is searched once a session
    /// (`/users?search=<name>`, which matches names and usernames: never an email, which only an
    /// admin may search by), one search at a time and none while under `NAME_SEARCH_FLOOR`
    /// requests are left. Only the one user whose name or username is exactly `name` counts, and
    /// only a picture of the account's own uploads. Found: kept under `email` (disk, `learned`), so
    /// `avatar_for_email` answers it next time; a search with no single match is "none" for the
    /// misses' TTL. Neither the email nor the name is logged.
    pub(super) fn avatar_for_name<'a>(
        &'a self,
        email: &'a str,
        name: &'a str,
    ) -> ForgeFuture<'a, Option<AvatarPayload>> {
        Box::pin(async move {
            let email = email.trim().to_lowercase();
            let key = normalize(name);
            if email.is_empty() || key.is_empty() {
                return Ok(None);
            }
            if let Some(cache) = &self.avatars
                && let Lookup::Found(p) = cache.lookup(&email)
            {
                return Ok(Some(p));
            }
            let url = match self.names.find(&key) {
                NameMatch::One(url) => url,
                NameMatch::Many => return Ok(None),
                NameMatch::Unknown => match self.search_name(&key).await? {
                    NameMatch::One(url) => url,
                    _ => None,
                },
            };
            let uploads = format!("{}/uploads", self.web);
            let Some(url) = url.and_then(|u| avatar_fetch_url(&u, &[&uploads])).filter(|u| !is_gravatar_url(u)) else {
                return Ok(None);
            };
            self.learned.lock().expect("learned avatars poisoned").insert(email.clone(), url.clone());
            Ok(match (self.http.get_image(&url, &self.web).await?, &self.avatars) {
                (Some((ct, bytes)), Some(cache)) => cache.store_found(&email, &ct, &bytes),
                (Some((ct, bytes)), None) => payload_of(&ct, &bytes),
                (None, _) => None,
            })
        })
    }
    // --- end commit-author avatars by name ---

    pub(super) fn people_limits<'a>(&'a self, project: &'a ForgeProject) -> ForgeFuture<'a, PeopleLimits> {
        Box::pin(async move {
            let v = self.graphql(PEOPLE_LIMITS_QUERY, json!({ "path": project.path })).await?;
            Ok(json::people_limits(&v))
        })
    }

    pub(super) fn search_users<'a>(
        &'a self,
        project: &'a ForgeProject,
        query: &'a str,
    ) -> ForgeFuture<'a, Vec<ForgeUser>> {
        Box::pin(async move {
            let path = format!(
                "/projects/{}/members/all?query={}&per_page={USERS_PER_PAGE}",
                project.id,
                encode_component(query.trim())
            );
            let r = self.http.get(&path).await?;
            let users: Vec<ForgeUser> = r.json::<Vec<Value>>(&self.host)?.iter().filter_map(json::user).collect();
            self.names.learn_all(&users);
            Ok(users)
        })
    }
}
