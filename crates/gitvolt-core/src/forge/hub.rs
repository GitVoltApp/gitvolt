//! The forge hub:
//! - the active profile's accounts;
//! - a provider per account, built from the token store on first use and kept until the account
//!   changes;
//! - each account's last known status.
//!
//! It also holds the remote → project mapping and forge avatars.

use crate::error::{ErrorDetail, GbError, GbErrorKind};
use crate::forge::accounts::{AccountStatus, ForgeAccount, ForgeAccountView, check_kind_host, normalize_host};
use crate::forge::{
    AccountKey, ForgeConnector, ForgeKind, ForgeProvider, TokenStorage, TokenStore, WriteAccess, is_forbidden,
};
use crate::journal::Clock;
use crate::redact::Secret;
use crate::settings::{Profile, SettingsStore};
use crate::snapshot::ForkFacts;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// GitLab's version is read again once it's this old ("refreshed daily").
pub const VERSION_MAX_AGE_SECS: i64 = 24 * 3600;

/// A token read that failed, kept for the account record it was read for (`added_at`,
/// `storage`): a dismissed keyring prompt doesn't come back on every avatar.
struct FailedRead {
    added_at: i64,
    storage: TokenStorage,
    error: GbError,
}

pub struct ForgeHub {
    connector: Arc<dyn ForgeConnector>,
    tokens: Arc<dyn TokenStore>,
    providers: Mutex<HashMap<AccountKey, Arc<dyn ForgeProvider>>>,
    status: Mutex<HashMap<AccountKey, AccountStatus>>,
    /// One per account: held across a token read and the provider build (single flight), and
    /// across an add or remove.
    locks: Mutex<HashMap<AccountKey, Arc<tokio::sync::Mutex<()>>>>,
    failed: Mutex<HashMap<AccountKey, FailedRead>>,
    /// Unix milliseconds (`journal::Clock`).
    clock: Clock,
    /// Projects by cache key, until a refresh or the account changes.
    projects: Mutex<HashMap<crate::forge::cache::CacheKey, crate::forge::ForgeProject>>,
    /// A move to the keyring failed this run: no other account tries until the next (one
    /// unlock prompt, one warning). Cleared on `reset`.
    keyring_away: AtomicBool,
    /// Per project: the badges' lookups and what the last poll saw, kept across restarts once
    /// `set_cache_dir` names where (`forge::cache`).
    pub(crate) cache: Arc<crate::forge::cache::ForgeCache>,
    /// The projects whose kept answers went to their provider this run (`restore_responses`).
    pub(crate) restored: Mutex<std::collections::HashSet<crate::forge::cache::CacheKey>>,
}

impl ForgeHub {
    pub fn new(connector: Arc<dyn ForgeConnector>, tokens: Arc<dyn TokenStore>, clock: Clock) -> Self {
        Self {
            connector,
            tokens,
            providers: Mutex::default(),
            status: Mutex::default(),
            locks: Mutex::default(),
            failed: Mutex::default(),
            clock: clock.clone(),
            projects: Mutex::default(),
            keyring_away: AtomicBool::new(false),
            cache: Arc::new(crate::forge::cache::ForgeCache::new(clock.clone())),
            restored: Mutex::default(),
        }
    }

    pub(crate) fn now(&self) -> i64 {
        (self.clock)() / 1000
    }

    /// The key of the account a host had first (its id is the host: `ForgeAccount::id`).
    pub fn key(profile: &str, host: &str) -> AccountKey {
        Self::key_with(profile, host, host)
    }

    pub fn key_with(profile: &str, host: &str, id: &str) -> AccountKey {
        AccountKey { profile: profile.to_string(), host: host.to_string(), id: id.to_string() }
    }

    pub fn key_for(profile: &str, account: &ForgeAccount) -> AccountKey {
        Self::key_with(profile, &account.host, &account.id)
    }

    fn lock_for(&self, key: &AccountKey) -> Arc<tokio::sync::Mutex<()>> {
        self.locks.lock().expect("locks poisoned").entry(key.clone()).or_default().clone()
    }

    /// The active profile's accounts, with what their last requests said (no request now).
    pub fn accounts(&self, store: &SettingsStore) -> Vec<ForgeAccountView> {
        let profile = store.profile_accounts();
        let now = self.now();
        profile
            .forge_accounts
            .iter()
            .map(|a| {
                let key = Self::key_for(&profile.id, a);
                let limited = self
                    .providers
                    .lock()
                    .expect("providers poisoned")
                    .get(&key)
                    .and_then(|p| p.rate_limit().limited_until)
                    .filter(|u| *u > now);
                let status = match limited {
                    Some(until) => AccountStatus::RateLimited { until },
                    None => self
                        .status
                        .lock()
                        .expect("status poisoned")
                        .get(&key)
                        .cloned()
                        .filter(|s| !matches!(s, AccountStatus::RateLimited { until } if *until <= now))
                        .unwrap_or(AccountStatus::Ok),
                };
                ForgeAccountView { account: a.clone(), status }
            })
            .collect()
    }

    /// Checks `token` against `host` and keeps it: the token's user, its write
    /// scope, GitLab's version. `account` replaces that account's token; without it, a token for
    /// the same user replaces theirs, and a different user adds another account on the host.
    pub async fn add_account(
        &self,
        store: &Arc<SettingsStore>,
        host: &str,
        kind: ForgeKind,
        token: Secret,
        account: Option<String>,
    ) -> Result<ForgeAccountView, GbError> {
        let host = normalize_host(host)?;
        check_kind_host(kind, &host)?;
        let token = token.trimmed();
        if token.is_empty() {
            return Err(GbError::new(GbErrorKind::InvalidInput, "Paste a token first"));
        }
        let provider = self.connector.connect(kind, &host, token.clone())?;
        let check = provider.check_token().await.map_err(|e| match e.kind {
            // A 403: the token is good, its scope isn't.
            // An organization's own policy (e.g. a fine-grained token lifetime cap) says why: keep its words.
            GbErrorKind::AuthFailed if is_forbidden(&e) && e.message.contains("forbids access via a fine-grained") => e,
            GbErrorKind::AuthFailed if is_forbidden(&e) => GbError::new(GbErrorKind::AuthFailed, format!("{host} accepted the token but it can't read your user: give it the api scope (GitLab), read access (GitHub) or read:user (Forgejo)")),
            GbErrorKind::AuthFailed => GbError::new(GbErrorKind::AuthFailed, format!("{host} rejected this token: check that you copied all of it")),
            _ => e,
        })?;
        if let WriteAccess::No { missing } = &check.write {
            return Err(GbError::new(
                GbErrorKind::InvalidInput,
                format!("This token can't make changes: create one with the {missing} scope"),
            ));
        }
        let version = match kind {
            ForgeKind::GitLab | ForgeKind::Forgejo => provider.version().await.ok().flatten(),
            ForgeKind::GitHub => None,
        };
        let profile = store.profile_accounts();
        let now = self.now();
        // Replacing the account the UI named (its user's token only), else the one this user
        // already has on the host: its id stays, and with it the token's name in the store.
        let existing = match account.as_deref() {
            Some(id) => {
                let a = profile
                    .forge_accounts
                    .iter()
                    .find(|a| a.host == host && a.id == id)
                    .ok_or_else(|| gone_account(&host))?;
                if a.user.id != check.user.id {
                    return Err(GbError::new(
                        GbErrorKind::InvalidInput,
                        format!("This token is @{}'s; use Add account to add it", check.user.username),
                    ));
                }
                Some(a)
            }
            None => profile.forge_accounts.iter().find(|a| a.host == host && a.user.id == check.user.id),
        };
        let id = existing.map_or_else(
            || crate::forge::accounts::new_account_id(&profile.forge_accounts, &host, check.user.id),
            |a| a.id.clone(),
        );
        let key = Self::key_with(&profile.id, &host, &id);
        let lock = self.lock_for(&key);
        let _held = lock.lock().await;
        let (tokens, k, t) = (self.tokens.clone(), key.clone(), token.clone());
        let storage = crate::api::blocking(move || tokens.put(&k, &t)).await?;
        let account = ForgeAccount {
            id,
            host: host.clone(),
            kind,
            user: check.user,
            storage,
            version,
            version_checked_at: now,
            added_at: now,
        };
        store.update_forge_accounts(&profile.id, |accounts| {
            match accounts.iter().position(|a| a.host == host && a.id == account.id) {
                Some(i) => accounts[i] = account.clone(),
                None => accounts.push(account.clone()),
            }
        })?;
        self.drop_account(&key);
        self.providers.lock().expect("providers poisoned").insert(key.clone(), provider);
        self.status.lock().expect("status poisoned").insert(key, AccountStatus::Ok);
        Ok(ForgeAccountView { account, status: AccountStatus::Ok })
    }

    /// Removes one account, its token and its cache: `account` names it; without one, the host's
    /// default (`account_for`). The host's other accounts keep their ids, and with them their
    /// tokens' names.
    pub async fn remove_account(
        &self,
        store: &Arc<SettingsStore>,
        host: &str,
        account: Option<String>,
    ) -> Result<(), GbError> {
        let host = normalize_host(host)?;
        let profile = store.profile_accounts();
        let account = match account {
            Some(id) => {
                profile.forge_accounts.iter().find(|a| a.host == host && a.id == id).cloned().ok_or_else(|| {
                    if profile.forge_accounts.iter().any(|a| a.host == host) {
                        gone_account(&host)
                    } else {
                        no_account(&host)
                    }
                })?
            }
            None => account_for(&profile.forge_accounts, &host).cloned().ok_or_else(|| no_account(&host))?,
        };
        let key = Self::key_for(&profile.id, &account);
        let lock = self.lock_for(&key);
        let _held = lock.lock().await;
        let (tokens, k) = (self.tokens.clone(), key.clone());
        crate::api::blocking(move || tokens.delete(&k)).await?;
        store.update_forge_accounts(&profile.id, |accounts| accounts.retain(|a| a.id != account.id))?;
        self.drop_account(&key);
        Ok(())
    }

    // --- the proxy's password ---
    /// Where a profile's manual proxy password is kept: a host no forge can have.
    fn proxy_key(profile: &str) -> AccountKey {
        AccountKey { profile: profile.to_string(), host: ":proxy".into(), id: String::new() }
    }

    /// Saves (or with `None` deletes) the profile's proxy password in the token store: where it went.
    pub async fn set_proxy_password(
        &self,
        profile: &str,
        password: Option<Secret>,
    ) -> Result<Option<TokenStorage>, GbError> {
        let (tokens, k) = (self.tokens.clone(), Self::proxy_key(profile));
        crate::api::blocking(move || match password {
            Some(p) => tokens.put(&k, &p).map(Some),
            None => tokens.delete(&k).map(|_| None),
        })
        .await
    }

    /// The profile's proxy password, read from where it was saved.
    pub async fn proxy_password(&self, profile: &str, storage: TokenStorage) -> Result<Option<Secret>, GbError> {
        let (tokens, k) = (self.tokens.clone(), Self::proxy_key(profile));
        crate::api::blocking(move || tokens.get(&k, storage)).await
    }
    // --- end the proxy's password ---

    /// A deleted profile's tokens (no secret outlives its account). Best effort.
    pub async fn forget_profile(&self, profile: &Profile) {
        if profile.proxy_password.is_some()
            && let Err(e) = self.set_proxy_password(&profile.id, None).await
        {
            tracing::warn!("proxy password not deleted with its profile: {}", e.message);
        }
        for a in &profile.forge_accounts {
            let key = Self::key_for(&profile.id, a);
            let (tokens, k) = (self.tokens.clone(), key.clone());
            if let Err(e) = crate::api::blocking(move || tokens.delete(&k)).await {
                tracing::warn!("forge token for {} not deleted with its profile: {}", a.host, e.message);
            }
            self.drop_account(&key);
        }
    }

    /// The first account for `host` in the active profile and its provider; `Ok(None)` without
    /// one. The first use reads the token (once, however many ask at the same time); a read that
    /// failed answers the same until the account changes.
    pub async fn provider_for_host(
        &self,
        store: &Arc<SettingsStore>,
        host: &str,
    ) -> Result<Option<(ForgeAccount, Arc<dyn ForgeProvider>)>, GbError> {
        self.provider_for_selected(store, host, None).await
    }

    /// The account `selected` (`RepoSettings::forge_account`), else the host's first, and its
    /// provider; `Ok(None)` without an account.
    pub async fn provider_for_selected(
        &self,
        store: &Arc<SettingsStore>,
        host: &str,
        selected: Option<&str>,
    ) -> Result<Option<(ForgeAccount, Arc<dyn ForgeProvider>)>, GbError> {
        let profile = store.profile_accounts();
        let Some(account) = account_for_selected(&profile.forge_accounts, host, selected).cloned() else {
            return Ok(None);
        };
        Ok(Some(self.provider_for_account(store, account).await?))
    }

    /// `account`'s provider, built from its token on first use (see `provider_for_host`), and the
    /// account as it is after a move to the keyring and a version check.
    pub async fn provider_for_account(
        &self,
        store: &Arc<SettingsStore>,
        account: ForgeAccount,
    ) -> Result<(ForgeAccount, Arc<dyn ForgeProvider>), GbError> {
        let profile = store.profile_accounts();
        let key = Self::key_for(&profile.id, &account);
        if let Some(p) = self.providers.lock().expect("providers poisoned").get(&key).cloned() {
            return Ok((account, p));
        }
        let lock = self.lock_for(&key);
        let held = lock.lock().await;
        // Another caller may have built it, or failed, while this one waited.
        if let Some(p) = self.providers.lock().expect("providers poisoned").get(&key).cloned() {
            return Ok((account, p));
        }
        if let Some(f) = self
            .failed
            .lock()
            .expect("failed poisoned")
            .get(&key)
            .filter(|f| f.added_at == account.added_at && f.storage == account.storage)
        {
            return Err(f.error.clone());
        }
        let account = self.move_to_keyring(store, &key, account).await;
        let (tokens, k, storage) = (self.tokens.clone(), key.clone(), account.storage);
        let host = account.host.clone();
        let token = match crate::api::blocking(move || tokens.get(&k, storage)).await {
            Ok(Some(token)) => token,
            Ok(None) => {
                self.status.lock().expect("status poisoned").insert(key.clone(), AccountStatus::TokenMissing);
                return Err(self.fail(
                    key,
                    &account,
                    GbError::new(
                        GbErrorKind::AuthFailed,
                        format!("The token for {host} is missing: replace it in Settings › Accounts."),
                    ),
                ));
            }
            // The keyring refused or is away: Settings shows it, not OK.
            Err(e) => {
                self.status
                    .lock()
                    .expect("status poisoned")
                    .insert(key.clone(), AccountStatus::AuthFailed { message: e.message.clone() });
                return Err(self.fail(key, &account, e));
            }
        };
        let provider = self.connector.connect(account.kind, &host, token)?;
        self.providers.lock().expect("providers poisoned").insert(key, provider.clone());
        drop(held);
        let account = self.refresh_version(store, &profile.id, account, &provider).await;
        Ok((account, provider))
    }

    fn fail(&self, key: AccountKey, account: &ForgeAccount, error: GbError) -> GbError {
        self.failed
            .lock()
            .expect("failed poisoned")
            .insert(key, FailedRead { added_at: account.added_at, storage: account.storage, error: error.clone() });
        error
    }

    /// A token kept in the file goes to the system keyring once it's there (the
    /// file is the fallback, and Settings says a restart secures it). A failure keeps the file,
    /// and no account tries again this run.
    async fn move_to_keyring(
        &self,
        store: &Arc<SettingsStore>,
        key: &AccountKey,
        account: ForgeAccount,
    ) -> ForgeAccount {
        if account.storage != TokenStorage::File || self.keyring_away.load(Ordering::SeqCst) {
            return account;
        }
        let (tokens, k) = (self.tokens.clone(), key.clone());
        match crate::api::blocking(move || tokens.migrate_to_keyring(&k)).await {
            Ok(Some(storage)) => self
                .update_account(store, &key.profile, &account, |a| a.storage = storage)
                .unwrap_or(ForgeAccount { storage, ..account }),
            Ok(None) => account,
            Err(_) => {
                self.keyring_away.store(true, Ordering::SeqCst);
                tracing::warn!("forge token for {} stays in the file: the system keyring didn't take it", key.host);
                account
            }
        }
    }

    /// Changes `account`'s stored record, only if it's still the one read (same `added_at`): a
    /// re-add in the meantime wins, and a change to another account at the same time stays. The
    /// record as changed, or `None`.
    fn update_account(
        &self,
        store: &Arc<SettingsStore>,
        profile: &str,
        account: &ForgeAccount,
        change: impl FnOnce(&mut ForgeAccount),
    ) -> Option<ForgeAccount> {
        let changed = store.update_forge_accounts(profile, |accounts| {
            let a = accounts
                .iter_mut()
                .find(|a| a.host == account.host && a.id == account.id && a.added_at == account.added_at)?;
            change(a);
            Some(a.clone())
        });
        match changed {
            Ok(changed) => changed,
            Err(e) => {
                tracing::warn!("forge account {} not updated: {}", account.host, e.message);
                None
            }
        }
    }

    /// GitLab's or Forgejo's version, once it's a day old (best effort: a failure keeps the old one).
    async fn refresh_version(
        &self,
        store: &Arc<SettingsStore>,
        profile: &str,
        account: ForgeAccount,
        provider: &Arc<dyn ForgeProvider>,
    ) -> ForgeAccount {
        if account.kind == ForgeKind::GitHub || self.now() - account.version_checked_at <= VERSION_MAX_AGE_SECS {
            return account;
        }
        let Ok(version) = provider.version().await else { return account };
        let now = self.now();
        self.update_account(store, profile, &account, |a| {
            a.version = version.clone();
            a.version_checked_at = now;
        })
        .unwrap_or(ForgeAccount { version, version_checked_at: now, ..account })
    }

    /// Notes what a provider call said about its account: auth, reachability, rate limit.
    /// Anything else (a project not found) says nothing about the account.
    pub fn record<T>(&self, key: &AccountKey, result: &Result<T, GbError>) {
        let status = match result {
            Ok(_) => AccountStatus::Ok,
            Err(e) => match (e.kind, &e.detail) {
                (GbErrorKind::AuthFailed, _) => AccountStatus::AuthFailed { message: e.message.clone() },
                (GbErrorKind::Network, _) => AccountStatus::Unreachable { message: e.message.clone() },
                (GbErrorKind::RateLimited, Some(ErrorDetail::RateLimited { until })) => {
                    AccountStatus::RateLimited { until: *until }
                }
                _ => return,
            },
        };
        self.status.lock().expect("status poisoned").insert(key.clone(), status);
    }

    /// Harness reset: every cached provider, status and project.
    pub fn reset(&self) {
        self.providers.lock().expect("providers poisoned").clear();
        self.status.lock().expect("status poisoned").clear();
        self.failed.lock().expect("failed poisoned").clear();
        self.keyring_away.store(false, Ordering::SeqCst);
        self.projects.lock().expect("projects poisoned").clear();
        self.cache.clear();
        self.restored.lock().expect("restored poisoned").clear();
    }

    /// Keeps the MR/PR cache in `dir` (`<data dir>/forge-cache`) across restarts.
    pub fn set_cache_dir(&self, dir: std::path::PathBuf) {
        self.cache.set_dir(dir);
    }

    fn drop_account(&self, key: &AccountKey) {
        self.providers.lock().expect("providers poisoned").remove(key);
        self.status.lock().expect("status poisoned").remove(key);
        self.failed.lock().expect("failed poisoned").remove(key);
        self.projects.lock().expect("projects poisoned").retain(|k, _| !crate::forge::cache::of_account(k, key));
        self.cache.drop_account(key);
        self.restored.lock().expect("restored poisoned").retain(|k| !crate::forge::cache::of_account(k, key));
    }
}

pub(crate) fn no_account(host: &str) -> GbError {
    GbError::new(GbErrorKind::NotFound, format!("No account for {host}: add one in Settings › Accounts"))
}

/// The account named isn't there any more (removed meanwhile), though the host has others.
fn gone_account(host: &str) -> GbError {
    GbError::new(
        GbErrorKind::NotFound,
        format!("That account on {host} was removed: Settings › Accounts shows the ones left"),
    )
}

// --- remotes → projects, forks, settings, avatars ---
use crate::avatar::AvatarPayload;
use crate::forge::{ForgeProject, ForgeProjectSettings, ForkPage};
use crate::payload::RemotePayload;
use serde::Serialize;
use ts_rs::TS;

/// One remote and the forge project behind it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RemoteProject {
    pub remote: String,
    pub host: Option<String>,
    pub path: Option<String>,
    /// The kind of the profile's account for `host`; `None` without one.
    pub account: Option<ForgeKind>,
    /// Which of the host's accounts is used (`ForgeAccount.id`); `None` without one.
    pub account_id: Option<String>,
    pub project: Option<ForgeProject>,
    /// Why there's no project although there's an account (not found, rejected, unreachable).
    pub error: Option<String>,
    /// A remote repository's remote whose project the forge hasn't been asked about: the user says first whether their
    /// account may be used for it (`Profile::remote_forge_projects`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(optional, as = "Option<bool>")]
    pub confirm: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RepoProjects {
    pub remotes: Vec<RemoteProject>,
    /// The remote whose project the repo's MRs/PRs target (`target_remote`).
    pub target: Option<String>,
    /// The target is the user's choice (`RepoSettings::forge_target_remote`), not the automatic pick.
    pub target_chosen: bool,
}

impl RepoProjects {
    /// Every remote, none mapped (a build without forges).
    pub fn without_accounts(remotes: &[RemotePayload]) -> Self {
        Self {
            remotes: remotes
                .iter()
                .map(|r| RemoteProject {
                    remote: r.name.clone(),
                    host: r.host.clone(),
                    path: r.path.clone(),
                    account: None,
                    account_id: None,
                    project: None,
                    error: None,
                    confirm: false,
                })
                .collect(),
            target: None,
            target_chosen: false,
        }
    }
}

/// The repo's target remote. The user's choice (`preferred`, when that remote
/// exists) first. Else `origin` when mapped (unless it's a fork of another remote's project:
/// then that remote); else the remote hosting the parent of a mapped fork (the fork layout: a
/// contributor's fork is mapped, `origin` isn't); else `origin` when it's on a forge host with an
/// account (its lookup failed: say so rather than pick another); else the first mapped one.
pub fn target_remote(list: &[RemoteProject], preferred: Option<&str>) -> Option<String> {
    if let Some(p) = preferred.and_then(|p| list.iter().find(|r| r.remote == p)) {
        return Some(p.remote.clone());
    }
    let mapped: Vec<&RemoteProject> = list.iter().filter(|r| r.project.is_some()).collect();
    if let Some(first) = mapped.iter().find(|r| r.remote == "origin") {
        let project = first.project.as_ref()?;
        if let Some(parent) = &project.fork_of
            && let Some(up) =
                mapped.iter().find(|r| r.project.as_ref().is_some_and(|p| &p.path == parent && p.host == project.host))
        {
            return Some(up.remote.clone());
        }
        return Some(first.remote.clone());
    }
    for m in &mapped {
        let Some(parent) = m.project.as_ref().and_then(|p| p.fork_of.as_ref()) else { continue };
        if let Some(up) =
            list.iter().find(|r| r.path.as_ref() == Some(parent) && r.host == m.host && r.remote != m.remote)
        {
            return Some(up.remote.clone());
        }
    }
    if let Some(o) =
        list.iter().find(|r| r.remote == "origin" && r.account.is_some() && r.host.is_some() && r.path.is_some())
    {
        return Some(o.remote.clone());
    }
    mapped.first().map(|r| r.remote.clone())
}

/// The accounts' host a remote's host maps to. The host itself first: an https
/// remote keeps a non-default port (`h:8443`, `remotes::forge_host`). A host without a port (an
/// SSH remote, whose port says nothing about the web's) also maps to the one host of that name
/// with accounts, whatever its port, however many accounts it has. Two such hosts (`h:8443`,
/// `h:9443`) are ambiguous: none. With `h` and `h:8443`, the port-less `h` is an exact match and wins.
pub fn account_host<'a>(accounts: &'a [ForgeAccount], host: &str) -> Option<&'a str> {
    if let Some(a) = accounts.iter().find(|a| a.host == host) {
        return Some(&a.host);
    }
    if host.contains(':') {
        return None;
    }
    let mut same_name =
        accounts.iter().map(|a| a.host.as_str()).filter(|h| h.split_once(':').is_some_and(|(name, _)| name == host));
    let first = same_name.next()?;
    same_name.all(|h| h == first).then_some(first)
}

/// The profile's account for a remote's host: the default (the first) of the accounts on the host
/// it maps to (`account_host`). Automatic, in Settings › Repository › Forge account.
pub fn account_for<'a>(accounts: &'a [ForgeAccount], host: &str) -> Option<&'a ForgeAccount> {
    let host = account_host(accounts, host)?;
    accounts.iter().find(|a| a.host == host)
}

/// The account a repository chose (`RepoSettings::forge_account`, `RemotePayload::account`) when
/// it's on the host a remote's `host` maps to, else that host's default (`account_for`): a choice
/// for another host, or one since removed, is ignored.
pub fn account_for_selected<'a>(
    accounts: &'a [ForgeAccount],
    host: &str,
    selected: Option<&str>,
) -> Option<&'a ForgeAccount> {
    let host = account_host(accounts, host)?;
    selected
        .and_then(|id| accounts.iter().find(|a| a.id == id && a.host == host))
        .or_else(|| accounts.iter().find(|a| a.host == host))
}

/// The account a provider key belongs to.
pub fn account_by_key<'a>(accounts: &'a [ForgeAccount], key: &AccountKey) -> Option<&'a ForgeAccount> {
    accounts.iter().find(|a| a.id == key.name())
}

impl ForgeHub {
    /// The project at `path` on `host` (a remote's) with its provider, using `selected`
    /// (`RemotePayload::account`) when it names an account on that host; `Ok(None)` without one.
    async fn project_on(
        &self,
        store: &Arc<SettingsStore>,
        host: &str,
        path: &str,
        selected: Option<&str>,
        refresh: bool,
    ) -> Result<Option<(Arc<dyn ForgeProvider>, ForgeProject)>, GbError> {
        let profile = store.profile_accounts();
        let Some(account) = account_for_selected(&profile.forge_accounts, host, selected).cloned() else {
            return Ok(None);
        };
        let key = Self::key_for(&profile.id, &account);
        let (_, provider) = self.provider_for_account(store, account).await?;
        let cache_key = crate::forge::cache::cache_key(&key, path);
        if !refresh && let Some(p) = self.projects.lock().expect("projects poisoned").get(&cache_key).cloned() {
            return Ok(Some((provider, p)));
        }
        let result = provider.project(path).await;
        self.record(&key, &result);
        let project = result?.value;
        self.projects.lock().expect("projects poisoned").insert(cache_key.clone(), project.clone());
        // Kept across restarts: the next launch picks the target (a fork's parent) without asking.
        if self.cache.with(&cache_key, |c| {
            (c.project.as_ref() != Some(&project)).then(|| c.project = Some(project.clone())).is_some()
        }) {
            self.cache.save(&cache_key);
        }
        Ok(Some((provider, project)))
    }

    /// Every remote with its project. `refresh` asks the forge again (a cheap
    /// conditional request); otherwise a project seen this session answers from memory.
    pub async fn repo_projects(
        &self,
        store: &Arc<SettingsStore>,
        remotes: &[RemotePayload],
        refresh: bool,
    ) -> RepoProjects {
        let accounts = store.profile_accounts().forge_accounts;
        let mut out = Vec::with_capacity(remotes.len());
        for r in remotes {
            let account =
                r.host.as_deref().and_then(|host| account_for_selected(&accounts, host, r.account.as_deref()));
            let mut rp = RemoteProject {
                remote: r.name.clone(),
                host: r.host.clone(),
                path: r.path.clone(),
                account: None,
                account_id: None,
                project: None,
                error: None,
                confirm: false,
            };
            if let (Some(host), Some(path)) = (&r.host, &r.path) {
                rp.account = account.map(|a| a.kind);
                rp.account_id = account.map(|a| a.id.clone());
                if rp.account.is_some() {
                    match self.project_on(store, host, path, r.account.as_deref(), refresh).await {
                        Ok(found) => rp.project = found.map(|(_, p)| p),
                        Err(e) => {
                            tracing::warn!(host = %host, path = %path, kind = ?e.kind, "forge project lookup for remote {} failed: {}", r.name, e.message);
                            rp.error = Some(e.message);
                        }
                    }
                }
            }
            out.push(rp);
        }
        let target = target_remote(&out, remotes.iter().find(|r| r.main).map(|r| r.name.as_str()));
        RepoProjects { remotes: out, target, target_chosen: remotes.iter().any(|r| r.main) }
    }

    /// What the forge says about the remotes' forks, from what's known without a request: this
    /// session's projects, else the cross-session cache (`project_on` keeps each one seen). Each
    /// remote whose project forks another remote's, the remotes whose project is known not to be
    /// a fork, and those an account covers. The graph's default trunk follows the root, and tells
    /// a fork, from these (`snapshot::default_pair`, `snapshot::fork_of`).
    pub fn cached_forks(&self, store: &SettingsStore, remotes: &[RemotePayload]) -> ForkFacts {
        let profile = store.profile_accounts();
        if profile.forge_accounts.is_empty() {
            return ForkFacts::default();
        }
        let cached = |account: &ForgeAccount, path: &str| -> Option<crate::forge::ForgeProject> {
            let key = crate::forge::cache::cache_key(&Self::key_for(&profile.id, account), path);
            if let Some(p) = self.projects.lock().expect("projects poisoned").get(&key) {
                return Some(p.clone());
            }
            self.cache.with(&key, |c| c.project.clone())
        };
        let mut out = ForkFacts::default();
        for r in remotes {
            let (Some(host), Some(path)) = (&r.host, &r.path) else { continue };
            let Some(account) = account_for_selected(&profile.forge_accounts, host, r.account.as_deref()) else {
                continue;
            };
            out.covered.insert(r.name.clone());
            let Some(project) = cached(account, path) else { continue };
            let Some(parent) = project.fork_of else {
                out.roots.insert(r.name.clone());
                continue;
            };
            if let Some(up) = remotes.iter().find(|u| {
                u.name != r.name
                    && u.host.as_ref() == Some(host)
                    && u.path.as_ref().is_some_and(|p| p.eq_ignore_ascii_case(&parent))
            }) {
                out.parents.insert(r.name.clone(), up.name.clone());
            }
        }
        out
    }

    /// `remote`'s project and the provider to ask about it (the door to MRs).
    pub async fn project_for_remote(
        &self,
        store: &Arc<SettingsStore>,
        remotes: &[RemotePayload],
        remote: &str,
    ) -> Result<(AccountKey, Arc<dyn ForgeProvider>, ForgeProject), GbError> {
        let r = remotes
            .iter()
            .find(|r| r.name == remote)
            .ok_or_else(|| GbError::new(GbErrorKind::NotFound, format!("No remote {remote}")))?;
        let (Some(host), Some(path)) = (&r.host, &r.path) else {
            return Err(GbError::new(GbErrorKind::InvalidInput, format!("{remote} isn't on a forge")));
        };
        let (provider, project) =
            self.project_on(store, host, path, r.account.as_deref(), false).await?.ok_or_else(|| no_account(host))?;
        let profile = store.profile_accounts();
        let account = account_for_selected(&profile.forge_accounts, host, r.account.as_deref());
        let key = account.map_or_else(|| Self::key(&profile.id, host), |a| Self::key_for(&profile.id, a));
        Ok((key, provider, project))
    }

    /// The SSH clone URL the forge gives for an https remote `url`'s project (a credential
    /// prompt's "Use SSH instead"): it knows a self-hosted instance's SSH host and
    /// port. `None` without an account for the host, or when the lookup fails.
    pub async fn ssh_clone_url(&self, store: &Arc<SettingsStore>, url: &str) -> Option<String> {
        let host = crate::remotes::forge_host(url)?;
        let path = crate::remotes::parse_remote_url(url)?.path;
        let profile = store.profile_accounts();
        let on = account_host(&profile.forge_accounts, &host)?;
        // The project may be visible to only one of the host's accounts: try each.
        for account in profile.forge_accounts.iter().filter(|a| a.host == on) {
            let Ok(Some((_, project))) = self.project_on(store, &host, &path, Some(&account.id), false).await else {
                continue;
            };
            let ssh = project.clone_ssh.trim();
            if crate::write::remotes::remote_url_error(ssh).is_none() {
                return Some(ssh.to_string());
            }
        }
        None
    }

    /// `remote`'s project's forks, newest activity first, each naming its parent.
    pub async fn forks(
        &self,
        store: &Arc<SettingsStore>,
        remotes: &[RemotePayload],
        remote: &str,
    ) -> Result<Vec<ForgeProject>, GbError> {
        let (key, provider, project) = self.project_for_remote(store, remotes, remote).await?;
        let result = provider.forks(&project).await;
        self.record(&key, &result);
        let mut forks = result?;
        for f in &mut forks {
            f.fork_of.get_or_insert_with(|| project.path.clone());
        }
        forks.sort_by_key(|f| std::cmp::Reverse(f.updated_at));
        Ok(forks)
    }

    /// One page of `remote`'s forks (see `forks`).
    pub async fn forks_page(
        &self,
        store: &Arc<SettingsStore>,
        remotes: &[RemotePayload],
        remote: &str,
        page: u32,
        per_page: u32,
    ) -> Result<ForkPage, GbError> {
        let (key, provider, project) = self.project_for_remote(store, remotes, remote).await?;
        let result = provider.forks_page(&project, page.max(1), per_page.clamp(1, 100)).await;
        self.record(&key, &result);
        let mut out = result?;
        for f in &mut out.forks {
            f.fork_of.get_or_insert_with(|| project.path.clone());
        }
        Ok(out)
    }

    pub async fn project_settings(
        &self,
        store: &Arc<SettingsStore>,
        remotes: &[RemotePayload],
        remote: &str,
    ) -> Result<ForgeProjectSettings, GbError> {
        let (key, provider, project) = self.project_for_remote(store, remotes, remote).await?;
        let result = provider.project_settings(&project).await;
        self.record(&key, &result);
        result
    }

    /// The first avatar for `email` from the accounts on the repo's own forge hosts: an account
    /// whose host is one of `remotes`' (`account_for`). The email never goes to the profile's
    /// other accounts; without such an account no forge is asked. Failures are quiet: Gravatar,
    /// then initials, come next.
    pub async fn avatar(
        &self,
        store: &Arc<SettingsStore>,
        remotes: &[RemotePayload],
        email: &str,
    ) -> Option<AvatarPayload> {
        if email.trim().is_empty() {
            return None;
        }
        let profile = store.profile_accounts();
        let mut chosen: Vec<ForgeAccount> = Vec::new();
        for r in remotes {
            let Some(host) = r.host.as_deref() else { continue };
            if let Some(a) = account_for_selected(&profile.forge_accounts, host, r.account.as_deref())
                && !chosen.iter().any(|c| c.host == a.host && c.id == a.id)
            {
                chosen.push(a.clone());
            }
        }
        for account in chosen {
            let host = account.host.clone();
            let key = Self::key_for(&profile.id, &account);
            let Ok((_, provider)) = self.provider_for_account(store, account).await else { continue };
            match provider.avatar_for_email(email).await {
                Ok(Some(found)) => return Some(found),
                Ok(None) => {}
                Err(e) => {
                    tracing::debug!("forge avatar from {host}: {}", e.message);
                    // Settings shows an unreachable forge (its client then skips it a while).
                    if e.kind == GbErrorKind::Network {
                        self.record::<()>(&key, &Err(e));
                    }
                }
            }
        }
        None
    }

    // --- GitHub commit-author avatars ---
    /// The last avatar steps, after `avatar` and Gravatar found nothing, both asked of the repo's
    /// forge target (`target_remote`) when it's a project with an account: on GitHub, who
    /// `email`'s commits belong to (`ForgeProvider::avatar_for_email_in`); then, given the commit
    /// author's `name`, the one person that account knows by that name
    /// (`ForgeProvider::avatar_for_name`). The email and the name only go to that project's
    /// account. Failures are quiet: the UI keeps the initials.
    pub async fn author_avatar(
        &self,
        store: &Arc<SettingsStore>,
        remotes: &[RemotePayload],
        email: &str,
        name: Option<&str>,
    ) -> Option<AvatarPayload> {
        let email = email.trim();
        // GitHub's web-flow committer is everyone's. Its users.noreply addresses go on: the
        // provider knows what its forge can do with them (a GitLab project's name step).
        if email.is_empty() || email.eq_ignore_ascii_case(crate::avatar::GITHUB_WEB_FLOW) {
            return None;
        }
        let name = name.map(str::trim).filter(|n| !n.is_empty());
        // Cheap first: no request at all without an account that has a step to take.
        if !store.profile_accounts().forge_accounts.iter().any(|a| a.kind == ForgeKind::GitHub || name.is_some()) {
            return None;
        }
        let rp = self.repo_projects(store, remotes, false).await;
        let target = rp.target.as_deref()?;
        let mapped = rp.remotes.iter().find(|r| r.remote == target)?;
        let kind = mapped.account?;
        if mapped.project.is_none() || (kind != ForgeKind::GitHub && name.is_none()) {
            return None;
        }
        let (key, provider, project) = self.project_for_remote(store, remotes, target).await.ok()?;
        let quiet = |result: Result<Option<AvatarPayload>, GbError>| match result {
            Ok(found) => Some(found),
            Err(e) => {
                // Never the email or the name: the message names the host only.
                tracing::debug!("commit-author avatar from {}: {}", project.host, e.message);
                if e.kind == GbErrorKind::Network {
                    self.record::<()>(&key, &Err(e));
                }
                None
            }
        };
        if kind == ForgeKind::GitHub
            && let Some(found) = quiet(provider.avatar_for_email_in(&project, email).await)?
        {
            return Some(found);
        }
        quiet(provider.avatar_for_name(email, name?).await)?
    }
    // --- end GitHub commit-author avatars ---

    /// The picture a forge linked to (`ForgeUser.avatar_url`, a project owner's): fetched by the
    /// first of the active profile's accounts that serves `url` (`ForgeProvider::avatar_at`: its
    /// own host's uploads or its forge's avatar host, so never an arbitrary address), Gravatar's
    /// only when `gravatar` (the user's setting). An address whose shape could resolve elsewhere on
    /// the host (`avatar_url_is_clean`: dot segments, encodings, userinfo…) never reaches an account.
    /// Failures are quiet: the UI keeps the initials.
    pub async fn avatar_at(&self, store: &Arc<SettingsStore>, url: &str, gravatar: bool) -> Option<AvatarPayload> {
        let url = url.trim();
        // The providers check again, with their own bases (`avatar_fetch_url`).
        if !crate::forge::avatar_url_is_clean(url) {
            return None;
        }
        if !gravatar && crate::forge::is_gravatar_url(url) {
            return None;
        }
        let profile = store.profile_accounts();
        for account in profile.forge_accounts {
            let host = account.host.clone();
            let Ok((_, provider)) = self.provider_for_account(store, account).await else { continue };
            let Some(fetch) = provider.avatar_at(url) else { continue };
            return match fetch.await {
                Ok(found) => found,
                Err(e) => {
                    tracing::debug!("forge avatar from {host}: {}", e.message);
                    None
                }
            };
        }
        None
    }
}

impl ForgeHub {
    /// The connector (a clicked Markdown image, `image.rs`).
    pub(crate) fn connector(&self) -> &Arc<dyn ForgeConnector> {
        &self.connector
    }
}

// --- the Create flyout ---
/// What the Create flyout asks about (`forgeCreateContext`).
pub struct CreateAsk<'a> {
    /// The remote whose project the MR/PR goes to.
    pub remote: &'a str,
    /// The remote the branch is pushed to: its project is the source.
    pub source_remote: &'a str,
    /// The local branch: its first commit since `target` prefills the title.
    pub branch: &'a str,
    pub target: &'a str,
}

impl ForgeHub {
    /// The target project and its settings, the source project, the target branch's templates
    /// (the forge's; the local copy's only when the forge can't be asked), and the
    /// branch's first commit since its target.
    pub async fn create_context(
        &self,
        store: &Arc<SettingsStore>,
        repo: &dyn crate::api::RepoFacts,
        remotes: &[RemotePayload],
        ask: CreateAsk<'_>,
    ) -> Result<crate::forge::create::CreateContext, GbError> {
        use crate::forge::create::CreateContext;
        let source = remotes
            .iter()
            .find(|r| r.name == ask.source_remote)
            .ok_or_else(|| GbError::new(GbErrorKind::NotFound, format!("No remote {}", ask.source_remote)))?;
        let source_project = source.path.clone().ok_or_else(|| {
            GbError::new(GbErrorKind::InvalidInput, format!("{} isn't on a forge", ask.source_remote))
        })?;
        let (key, provider, project) = self.project_for_remote(store, remotes, ask.remote).await?;
        // The source must be on the target's forge: a fork elsewhere can't open an MR/PR here.
        // Host names without the port: an SSH remote and an HTTPS one on `h:8443` are the same forge.
        let host = |name: &str| {
            remotes
                .iter()
                .find(|r| r.name == name)
                .and_then(|r| r.host.as_deref())
                .map(|h| h.split(':').next().unwrap_or(h).to_ascii_lowercase())
        };
        if host(ask.source_remote) != host(ask.remote) {
            return Err(GbError::new(
                GbErrorKind::InvalidInput,
                format!("{} isn't on {}: choose a remote on the same forge", ask.source_remote, project.host),
            ));
        }
        let settings = provider.project_settings(&project).await;
        self.record(&key, &settings);
        let settings = settings?;
        let bases = vec![format!("refs/remotes/{}/{}", ask.remote, ask.target), format!("refs/heads/{}", ask.target)];
        let asked = provider.mr_templates(&project, ask.target).await;
        // A token that can't read contents (403) isn't an account problem: the local copy stands in.
        if !matches!(&asked, Err(e) if crate::forge::is_forbidden(e)) {
            self.record(&key, &asked);
        }
        let (templates, templates_local) = match asked {
            Ok(list) => (list, false),
            Err(e) => {
                tracing::debug!("templates from {}: {}", project.host, e.message);
                let mut revs = bases.clone();
                revs.push("HEAD".into());
                (repo.local_templates(project.kind, revs).await?, true)
            }
        };
        let first_commit = repo.first_commit(ask.branch, &bases).await?;
        Ok(CreateContext { project, source_project, settings, templates, templates_local, first_commit })
    }

    pub async fn search_users(
        &self,
        store: &Arc<SettingsStore>,
        remotes: &[RemotePayload],
        remote: &str,
        query: &str,
    ) -> Result<Vec<crate::forge::ForgeUser>, GbError> {
        let (key, provider, project) = self.project_for_remote(store, remotes, remote).await?;
        let result = provider.search_users(&project, query).await;
        self.record(&key, &result);
        result
    }

    pub async fn labels(
        &self,
        store: &Arc<SettingsStore>,
        remotes: &[RemotePayload],
        remote: &str,
        query: &str,
    ) -> Result<Vec<crate::forge::ForgeLabel>, GbError> {
        let (key, provider, project) = self.project_for_remote(store, remotes, remote).await?;
        let result = provider.labels(&project, query).await;
        self.record(&key, &result);
        result
    }

    /// Creates in `remote`'s project. No optimistic state: the outcome is the forge's.
    pub async fn create_mr(
        &self,
        store: &Arc<SettingsStore>,
        remotes: &[RemotePayload],
        remote: &str,
        req: &crate::forge::CreateMr,
    ) -> Result<crate::forge::CreateOutcome, GbError> {
        let (key, provider, project) = self.project_for_remote(store, remotes, remote).await?;
        let result = provider.create_mr(&project, req).await;
        self.record(&key, &result);
        if result.is_ok() {
            self.cache.forget_lists(&crate::forge::cache::cache_key(&key, &project.path));
        }
        result
    }

    pub async fn complete_create(
        &self,
        store: &Arc<SettingsStore>,
        remotes: &[RemotePayload],
        remote: &str,
        number: u64,
        req: &crate::forge::CreateMr,
        parts: &[crate::forge::CreatePart],
    ) -> Result<Vec<crate::forge::PartFailure>, GbError> {
        let (key, provider, project) = self.project_for_remote(store, remotes, remote).await?;
        let result = provider.complete_create(&project, number, req, parts).await;
        self.record(&key, &result);
        result
    }
}

#[cfg(test)]
mod tests;
