//! One HTTP client per forge account:
//! - bearer auth from the token store;
//! - an ETag cache keyed by URL (`If-None-Match`; a 304 answers from it);
//! - the forges' `Poll-Interval` / `X-Poll-Interval` hints;
//! - rate limits (GitHub `x-ratelimit-*`, GitLab `RateLimit-*`, 429 and `Retry-After`): once
//!   limited, every request fails fast with `RateLimited` until the time the forge gave; a
//!   budget spent to 0 (a 200 whose `remaining` is 0) waits for its reset the same way. Only
//!   GitHub's `core` budget is kept (its GraphQL and search budgets are their own);
//! - timeouts (10 s to resolve, 10 s to connect, 30 s for the answer to start,
//!   `ClientConfig.timeout` in all) and `User-Agent: GitVolt/<version>`; a timeout fails that
//!   request only (a request waiting for one of the `PARALLEL` permits isn't timed);
//! - a host's name resolved once serves its next requests (`resolve.rs`);
//! - a GET answered (or revalidated) less than `FRESH_SECS` ago answers from the cache without a
//!   request (a poll's badges and list read the same list once); any write ends that at once (a
//!   GraphQL query isn't a write, only a mutation is);
//! - a lookup that has its own cache (`get_uncached`: an avatar by email, a user search) neither
//!   reads nor fills the ETag cache, so a burst of them never pushes out the poll's validators;
//! - an unreachable API (no connection could be made: DNS, refused, connect timeout, TLS
//!   handshake): its requests fail fast with the same `Network` error for
//!   `NETWORK_COOLDOWN_SECS`, until one gets an answer. A slow API (a read timeout, an answer
//!   cut short) fails only that request.
//!
//! Blocking ureq on the blocking pool, as `gravatar.rs`. The token only leaves in the
//! `Authorization` header: never in a URL, a log line or an error. Redirects never carry it
//! (ureq's `RedirectAuthHeaders::Never`, the default).

use crate::gravatar::USER_AGENT;
use crate::time::unix_now;
use gitvolt_core::error::{GbError, GbErrorKind};
use gitvolt_core::forge::RateLimitState;
use gitvolt_core::redact::{Secret, redact};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

mod media;
mod resolve;
mod response;

pub use media::{DownloadTo, ImageFetch};
pub use response::{
    RateHeaders, body_message, limited_until, parse_link, parse_next_link, rate_headers, rate_limited_error,
    spent_until, status_error,
};

pub const ETAG_ENTRIES: usize = 256;
pub const MAX_BODY: u64 = 8 * 1024 * 1024;
/// The largest answer kept for its ETag: any answer (`MAX_BODY`). A long list of MRs with long
/// descriptions passes a megabyte; `ETAG_BYTES` bounds them all.
pub const MAX_CACHED_BODY: usize = MAX_BODY as usize;
pub const MAX_IMAGE: u64 = 1024 * 1024;
/// A video a Markdown body embeds (GitLab's `![clip](/uploads/…/clip.webm)`).
pub const MAX_VIDEO: u64 = 100 * 1024 * 1024;
/// Requests in flight per account (per host and profile).
pub const PARALLEL: usize = 4;
/// A name's lookup at most. glibc's resolver asks again after 5 s (`RES_TIMEOUT`) when a query got
/// no answer: a 5 s limit failed exactly the lookups its second try would have answered.
pub const RESOLVE_TIMEOUT: Duration = Duration::from_secs(10);
/// The answer must start within this long (the whole request has `ClientConfig.timeout`).
pub const RESPONSE_START: Duration = Duration::from_secs(30);
/// A whole API request at most (a big list from a slow self-hosted forge).
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(45);
/// A GET answered this recently answers again from the cache, without a request.
pub const FRESH_SECS: u64 = 5;
/// A rate limit that gives no time waits this long.
pub const DEFAULT_LIMIT_WAIT_SECS: i64 = 60;
/// No limit makes GitVolt wait longer than this, whatever the forge says.
pub const MAX_LIMIT_WAIT_SECS: i64 = 3600;
/// The ETag cache's body budget per account.
pub const ETAG_BYTES: usize = 32 * 1024 * 1024;
/// After a request to the API's origin can't reach it, its requests fail fast for this long: an
/// unreachable forge mustn't hold every avatar for the connect timeout.
pub const NETWORK_COOLDOWN_SECS: i64 = 60;

pub type SecsClock = Arc<dyn Fn() -> i64 + Send + Sync>;
/// A count that grows whenever the forge's data changed behind GitVolt's back (the harness).
pub type ChangeCounter = Arc<dyn Fn() -> u64 + Send + Sync>;
#[cfg(test)]
type LinkRewrite = Arc<dyn Fn(&str) -> String + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    Put,
    Patch,
    Delete,
}

impl Method {
    fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Patch => "PATCH",
            Self::Delete => "DELETE",
        }
    }
}

pub struct ClientConfig {
    /// The forge host as the user knows it: messages name it.
    pub host: String,
    pub api_base: String,
    pub token: Option<Secret>,
    /// Sent on every request (GitHub's `Accept` and API version).
    pub headers: Vec<(&'static str, &'static str)>,
    pub timeout: Duration,
}

#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub body: Arc<Vec<u8>>,
    /// A 304: `body` is the cached copy.
    pub not_modified: bool,
    pub poll_interval_secs: Option<u32>,
    /// The `Link: <…>; rel="next"` URL, only on the account's own API origin.
    pub next_page: Option<String>,
    /// The `Link: <…>; rel="last"` URL, as `next_page`.
    pub last_page: Option<String>,
    /// GitHub classic tokens' `X-OAuth-Scopes`.
    pub oauth_scopes: Option<String>,
    /// The answer came with an ETag (its next GET is conditional).
    pub etag: bool,
}

impl HttpResponse {
    pub fn json<T: serde::de::DeserializeOwned>(&self, host: &str) -> Result<T, GbError> {
        serde_json::from_slice(&self.body)
            .map_err(|e| GbError::other(format!("{host} sent something GitVolt couldn't read: {e}")))
    }
}

/// Percent-encodes a path segment or a query value: RFC 3986's unreserved characters stay.
pub fn encode_component(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn origin(u: &str) -> Option<(String, String)> {
    let (scheme, rest) = u.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    Some((scheme.to_ascii_lowercase(), authority.to_ascii_lowercase()))
}

/// Same scheme, host and port; a URL with userinfo is never the same origin.
pub fn same_origin(a: &str, b: &str) -> bool {
    origin(a).is_some() && origin(a) == origin(b)
}

/// `url` is `base` or below it (`base/…`, `base?…`) on the same origin. `<x>/github-avatars`
/// isn't under `<x>/github`.
pub fn under(url: &str, base: &str) -> bool {
    let base = base.trim_end_matches('/');
    same_origin(url, base)
        && (url == base || url.starts_with(&format!("{base}/")) || url.starts_with(&format!("{base}?")))
}

/// A 403 (the token works but isn't allowed this), as opposed to a 401 (the token is rejected).
/// Core's, so the hub tells them apart too.
pub use gitvolt_core::forge::{FORBIDDEN_MARK as REFUSED, is_forbidden};

#[derive(Debug)]
struct Cached {
    etag: String,
    body: Arc<Vec<u8>>,
    poll_interval_secs: Option<u32>,
    next_page: Option<String>,
    last_page: Option<String>,
    oauth_scopes: Option<String>,
    /// When the forge last answered it (a 200 or a 304), in ms since the client's `epoch`, and
    /// the write generation then: fresh while both are recent (`FRESH_SECS`, no write since).
    validated_ms: std::sync::atomic::AtomicU64,
    generation: std::sync::atomic::AtomicU64,
}

/// The newest `ETAG_ENTRIES` bodies by URL; the oldest is dropped first.
#[derive(Default)]
struct EtagCache {
    map: HashMap<String, Arc<Cached>>,
    order: VecDeque<String>,
    bytes: usize,
}

impl EtagCache {
    fn put(&mut self, url: String, c: Cached) {
        if let Some(old) = self.map.remove(&url) {
            self.bytes -= old.body.len();
            self.order.retain(|u| *u != url);
        }
        self.bytes += c.body.len();
        self.map.insert(url.clone(), Arc::new(c));
        self.order.push_back(url);
        while self.order.len() > ETAG_ENTRIES || self.bytes > ETAG_BYTES {
            let Some(old) = self.order.pop_front() else { break };
            if let Some(c) = self.map.remove(&old) {
                self.bytes -= c.body.len();
            }
        }
    }
}

struct Raw {
    status: u16,
    body: Vec<u8>,
    /// Lowercase names.
    headers: HashMap<String, String>,
}

struct Inner {
    cfg: ClientConfig,
    /// The API agent and the download agent (`agent`'s rules without its whole-request timeout:
    /// a download takes as long as it takes, up to `DOWNLOAD_TIMEOUT`), for the network settings'
    /// generation they were built for (`net.rs`): another generation builds them again.
    agents: Mutex<Option<(u64, ureq::Agent, ureq::Agent)>>,
    /// Network settings of the client's own instead of the active profile's (tests).
    #[cfg(test)]
    network: Option<Arc<crate::net::Net>>,
    etags: Mutex<EtagCache>,
    /// A cached GET in flight, by cache key: a second GET of it waits, then answers from what the
    /// first kept (fresh) instead of asking again.
    flights: Mutex<std::collections::HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    rate: Mutex<RateLimitState>,
    /// Until when the API's origin is taken as unreachable, and the error that said so.
    down: Mutex<Option<(i64, String)>>,
    permits: Arc<tokio::sync::Semaphore>,
    clock: SecsClock,
    /// `FRESH_SECS`; zero: every GET asks.
    fresh: Duration,
    epoch: std::time::Instant,
    /// Bumped by every write (and `expire_fresh`): nothing cached before it is fresh.
    generation: std::sync::atomic::AtomicU64,
    /// Changes outside GitVolt's writes (the harness's fake forge reseeded): added to `generation`.
    changes: Option<ChangeCounter>,
    /// Grows whenever a new body is kept (a 200 with an ETag): what `export` gives changed.
    stored: std::sync::atomic::AtomicU64,
    /// Requests sent, 304s, and GETs answered from memory, since `take_stats`.
    sent: std::sync::atomic::AtomicU64,
    not_modified: std::sync::atomic::AtomicU64,
    fresh_hits: std::sync::atomic::AtomicU64,
    #[cfg(test)]
    link_rewrite: Option<LinkRewrite>,
}

#[derive(Clone)]
pub struct HttpClient {
    inner: Arc<Inner>,
}

impl HttpClient {
    pub fn new(cfg: ClientConfig) -> Self {
        Self::with_clock(cfg, Arc::new(unix_now))
    }

    pub fn with_clock(cfg: ClientConfig, clock: SecsClock) -> Self {
        Self {
            inner: Arc::new(Inner {
                cfg,
                agents: Mutex::default(),
                #[cfg(test)]
                network: None,
                etags: Mutex::default(),
                flights: Mutex::default(),
                rate: Mutex::default(),
                down: Mutex::default(),
                permits: Arc::new(tokio::sync::Semaphore::new(PARALLEL)),
                clock,
                fresh: Duration::from_secs(FRESH_SECS),
                epoch: std::time::Instant::now(),
                generation: Default::default(),
                changes: None,
                stored: Default::default(),
                sent: Default::default(),
                not_modified: Default::default(),
                fresh_hits: Default::default(),
                #[cfg(test)]
                link_rewrite: None,
            }),
        }
    }

    #[cfg(test)]
    fn with_link_rewrite(self, f: impl Fn(&str) -> String + Send + Sync + 'static) -> Self {
        let inner = Arc::try_unwrap(self.inner).ok().expect("a fresh client");
        Self { inner: Arc::new(Inner { link_rewrite: Some(Arc::new(f)), ..inner }) }
    }

    /// These network settings instead of the active profile's.
    #[cfg(test)]
    pub(crate) fn with_network(self, net: Arc<crate::net::Net>) -> Self {
        let inner = Arc::try_unwrap(self.inner).ok().expect("a fresh client");
        Self { inner: Arc::new(Inner { network: Some(net), ..inner }) }
    }

    /// `FRESH_SECS` replaced (zero: every GET asks the forge).
    pub fn with_fresh_window(self, fresh: Duration) -> Self {
        let inner = Arc::try_unwrap(self.inner).ok().expect("a fresh client");
        Self { inner: Arc::new(Inner { fresh, ..inner }) }
    }

    /// Fresh answers also end when `changes` grows (the harness: its fake forge was reseeded).
    pub fn with_change_counter(self, changes: ChangeCounter) -> Self {
        let inner = Arc::try_unwrap(self.inner).ok().expect("a fresh client");
        Self { inner: Arc::new(Inner { changes: Some(changes), ..inner }) }
    }

    fn generation(&self) -> u64 {
        self.inner
            .generation
            .load(std::sync::atomic::Ordering::SeqCst)
            .wrapping_add(self.inner.changes.as_ref().map_or(0, |c| c()))
    }

    /// Nothing cached is fresh any more: the next GET of each asks the forge (a write, or a
    /// test that changed the fake forge).
    pub fn expire_fresh(&self) {
        self.inner.generation.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    /// A moment, to ask later whether it's still fresh (`still_fresh`): for answers kept outside
    /// the ETag cache (GitLab's probe without ETags).
    pub fn fresh_mark(&self) -> (u64, u64) {
        (self.generation(), self.now_ms())
    }

    /// Less than `FRESH_SECS` since `mark`, and no write (or outside change) since.
    pub fn still_fresh(&self, mark: (u64, u64)) -> bool {
        !self.inner.fresh.is_zero()
            && mark.0 == self.generation()
            && self.now_ms().saturating_sub(mark.1) < self.inner.fresh.as_millis() as u64
    }

    fn now_ms(&self) -> u64 {
        self.inner.epoch.elapsed().as_millis() as u64
    }

    fn validated(&self, c: &Cached) {
        use std::sync::atomic::Ordering::SeqCst;
        c.validated_ms.store(self.now_ms(), SeqCst);
        c.generation.store(self.generation(), SeqCst);
    }

    fn is_fresh(&self, c: &Cached) -> bool {
        use std::sync::atomic::Ordering::SeqCst;
        !self.inner.fresh.is_zero()
            && c.generation.load(SeqCst) == self.generation()
            && self.now_ms().saturating_sub(c.validated_ms.load(SeqCst)) < self.inner.fresh.as_millis() as u64
    }

    pub fn host(&self) -> &str {
        &self.inner.cfg.host
    }

    /// What this client did since the last call: requests sent, 304s, GETs answered from memory.
    pub fn take_stats(&self) -> gitvolt_core::forge::RequestStats {
        use std::sync::atomic::Ordering::SeqCst;
        gitvolt_core::forge::RequestStats {
            sent: self.inner.sent.swap(0, SeqCst),
            not_modified: self.inner.not_modified.swap(0, SeqCst),
            fresh: self.inner.fresh_hits.swap(0, SeqCst),
        }
    }

    /// Grows whenever a kept answer changes (a new body): `export` would give something new only
    /// once this moved.
    pub fn stored_version(&self) -> u64 {
        self.inner.stored.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The write generation alone (writes and `expire_fresh`, not the harness's outside changes):
    /// a kept answer REST can't revalidate is good while this hasn't moved.
    pub fn writes(&self) -> u64 {
        self.inner.generation.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The kept answers whose cache key `wanted` takes (the cross-session cache's), JSON only.
    pub fn export(&self, wanted: impl Fn(&str) -> bool) -> Vec<gitvolt_core::forge::StoredResponse> {
        let etags = self.inner.etags.lock().expect("etags poisoned");
        etags
            .order
            .iter()
            .filter(|k| wanted(k))
            .filter_map(|k| {
                let c = etags.map.get(k).filter(|c| std::str::from_utf8(&c.body).is_ok())?;
                Some(gitvolt_core::forge::StoredResponse {
                    key: k.clone(),
                    etag: c.etag.clone(),
                    body: c.body.clone(),
                    next_page: c.next_page.clone(),
                    last_page: c.last_page.clone(),
                    poll_interval_secs: c.poll_interval_secs,
                })
            })
            .collect()
    }

    /// Answers a previous run kept, under the API base: each one's next GET is conditional. None
    /// is fresh (`FRESH_SECS`): it's revalidated before it answers.
    pub fn import(&self, entries: Vec<gitvolt_core::forge::StoredResponse>) {
        let mut etags = self.inner.etags.lock().expect("etags poisoned");
        for e in entries {
            let url = e.key.split('\n').next().unwrap_or_default();
            if !under(url, &self.inner.cfg.api_base) || e.body.len() > MAX_CACHED_BODY || etags.map.contains_key(&e.key)
            {
                continue;
            }
            let c = Cached {
                etag: e.etag,
                body: e.body,
                poll_interval_secs: e.poll_interval_secs,
                next_page: e.next_page.filter(|n| under(n, &self.inner.cfg.api_base)),
                last_page: e.last_page.filter(|n| under(n, &self.inner.cfg.api_base)),
                oauth_scopes: None,
                validated_ms: Default::default(),
                generation: std::sync::atomic::AtomicU64::new(u64::MAX),
            };
            etags.put(e.key, c);
        }
    }

    /// `path` (starting with `/`) under the API base, or a full URL (a next page). Anything else
    /// comes back unchanged, and `send` refuses it: a request never leaves the API base.
    pub fn url(&self, path: &str) -> String {
        if path.starts_with('/') && !path.starts_with("//") {
            format!("{}{path}", self.inner.cfg.api_base)
        } else {
            path.to_string()
        }
    }

    pub fn rate_limit(&self) -> RateLimitState {
        self.inner.rate.lock().expect("rate state poisoned").clone()
    }

    /// A conditional GET: a 304 answers from the ETag cache (`not_modified`).
    pub async fn get(&self, path: &str) -> Result<HttpResponse, GbError> {
        self.request(Method::Get, path, None, None).await
    }

    /// A GET outside the ETag cache: never conditional, never kept. For lookups that keep their
    /// own answers (the avatar disk cache, asked-once sets): hundreds of them would otherwise push
    /// the poll's validators out of the cache's `ETAG_ENTRIES`.
    pub async fn get_uncached(&self, path: &str) -> Result<HttpResponse, GbError> {
        self.request_with(Method::Get, path, None, None, false).await
    }

    /// A write: never cached, never conditional.
    pub async fn send_json(
        &self,
        method: Method,
        path: &str,
        body: &serde_json::Value,
    ) -> Result<HttpResponse, GbError> {
        self.request(method, path, Some(body.to_string().into_bytes()), None).await
    }

    /// A DELETE without a body (answered 204 by both forges).
    pub async fn delete(&self, path: &str) -> Result<HttpResponse, GbError> {
        self.request(Method::Delete, path, None, None).await
    }

    /// Every page of a list, following `Link: rel="next"` on the API's own origin, at most `max_pages`.
    pub async fn get_pages(&self, path: &str, max_pages: usize) -> Result<Vec<serde_json::Value>, GbError> {
        self.pages(path, max_pages, None).await
    }

    /// A conditional GET with its own `Accept` (GitHub's `full` media type adds `body_html`).
    pub async fn get_as(&self, path: &str, accept: &'static str) -> Result<HttpResponse, GbError> {
        self.request(Method::Get, path, None, Some(accept)).await
    }

    /// `get_pages` with `get_as`'s `Accept`.
    pub async fn get_pages_as(
        &self,
        path: &str,
        max_pages: usize,
        accept: &'static str,
    ) -> Result<Vec<serde_json::Value>, GbError> {
        self.pages(path, max_pages, Some(accept)).await
    }

    async fn pages(
        &self,
        path: &str,
        max_pages: usize,
        accept: Option<&'static str>,
    ) -> Result<Vec<serde_json::Value>, GbError> {
        let mut out = Vec::new();
        let mut next = Some(path.to_string());
        for _ in 0..max_pages {
            let Some(p) = next.take() else { break };
            let r = self.request(Method::Get, &p, None, accept).await?;
            let page: Vec<serde_json::Value> = r.json(self.host())?;
            out.extend(page);
            next = r.next_page;
        }
        Ok(out)
    }

    fn redirect_target(&self, from: &str, raw: &Raw) -> Result<String, GbError> {
        let loc = raw
            .headers
            .get("location")
            .ok_or_else(|| GbError::other(format!("{} redirected the request without saying where", self.host())))?;
        resolve_location(from, loc)
            .ok_or_else(|| GbError::other(format!("{} sent a redirect GitVolt couldn't follow", self.host())))
    }

    async fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<Vec<u8>>,
        accept: Option<&'static str>,
    ) -> Result<HttpResponse, GbError> {
        self.request_with(method, path, body, accept, true).await
    }

    /// `cached`: a GET answers from (and fills) the ETag cache.
    async fn request_with(
        &self,
        method: Method,
        path: &str,
        body: Option<Vec<u8>>,
        accept: Option<&'static str>,
        cached: bool,
    ) -> Result<HttpResponse, GbError> {
        let url = self.url(path);
        // Another representation (GitHub's `full`) of the same URL has its own ETag and body.
        let key = match accept {
            Some(a) => format!("{url}\n{a}"),
            None => url.clone(),
        };
        // Concurrent GETs of one URL (a view's detail and its discussion both read a PR's reviews)
        // go one at a time, so the later one finds the earlier's answer fresh.
        let flight = if method == Method::Get && cached && !self.inner.fresh.is_zero() {
            let gate = self.inner.flights.lock().expect("flights poisoned").entry(key.clone()).or_default().clone();
            Some((gate.clone().lock_owned().await, gate))
        } else {
            None
        };
        let out = self.request_flight(method, url, key.clone(), body, accept, cached).await;
        if let Some((guard, gate)) = flight {
            drop(guard);
            let mut flights = self.inner.flights.lock().expect("flights poisoned");
            // Only the map and this call hold it: nobody waits.
            if Arc::strong_count(&gate) == 2 {
                flights.remove(&key);
            }
        }
        out
    }

    async fn request_flight(
        &self,
        method: Method,
        url: String,
        key: String,
        body: Option<Vec<u8>>,
        accept: Option<&'static str>,
        cached: bool,
    ) -> Result<HttpResponse, GbError> {
        let snapshot = if method == Method::Get && cached {
            self.inner.etags.lock().expect("etags poisoned").map.get(&key).cloned()
        } else {
            None
        };
        if let Some(c) = snapshot.as_ref().filter(|c| self.is_fresh(c)) {
            self.inner.fresh_hits.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            return Ok(HttpResponse {
                status: 200,
                body: c.body.clone(),
                not_modified: true,
                poll_interval_secs: c.poll_interval_secs,
                next_page: c.next_page.clone(),
                last_page: c.last_page.clone(),
                oauth_scopes: c.oauth_scopes.clone(),
                etag: true,
            });
        }
        // A GraphQL query reads: only a mutation (or a REST write) ends what's fresh.
        let write = method != Method::Get && !body.as_deref().is_some_and(|b| is_graphql_query(&url, b));
        if write {
            self.expire_fresh();
        }
        let etag = snapshot.as_ref().map(|c| c.etag.clone());
        let mut raw = self.send(method, &url, body.clone(), etag, accept).await?;
        self.inner.sent.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // A 304 with no copy to answer from (nothing was cached): ask again, unconditionally, once.
        if raw.status == 304 && snapshot.is_none() {
            raw = self.send(method, &url, body, None, accept).await?;
            self.inner.sent.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        if raw.status == 304 {
            self.inner.not_modified.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        if write {
            // Reads that started before the write's answer cache nothing fresh.
            self.expire_fresh();
        }
        self.finish(method, key, raw, snapshot, cached)
    }

    /// An API request: refused unless under the API base, then redirects handled by hand.
    async fn send(
        &self,
        method: Method,
        url: &str,
        body: Option<Vec<u8>>,
        etag: Option<String>,
        accept: Option<&'static str>,
    ) -> Result<Raw, GbError> {
        if !under(url, &self.inner.cfg.api_base) {
            return Err(GbError::other(format!(
                "GitVolt refused to send {}'s token to an address outside its API",
                self.host()
            )));
        }
        let raw = self.once(method, url, body, etag, true, MAX_BODY, accept).await?;
        if !is_redirect(raw.status) {
            return Ok(raw);
        }
        if method != Method::Get {
            return Err(GbError::other(format!("{} redirected the request; nothing was changed", self.host())));
        }
        let target = self.redirect_target(url, &raw)?;
        if !under(&target, &self.inner.cfg.api_base) {
            return Err(GbError::other(format!(
                "{} redirected the request somewhere else; GitVolt didn't follow it",
                self.host()
            )));
        }
        let again = self.once(Method::Get, &target, None, None, true, MAX_BODY, accept).await?;
        if is_redirect(again.status) {
            return Err(GbError::other(format!("{} redirected the request too many times", self.host())));
        }
        Ok(again)
    }

    /// One request, no redirects: fails fast while limited (checked again once a permit is held),
    /// and keeps the permit until the blocking call is done.
    #[allow(clippy::too_many_arguments)]
    async fn once(
        &self,
        method: Method,
        url: &str,
        body: Option<Vec<u8>>,
        etag: Option<String>,
        auth: bool,
        limit: u64,
        accept: Option<&'static str>,
    ) -> Result<Raw, GbError> {
        // Only the API's own origin: an avatar host that's down says nothing about the forge.
        let api = same_origin(url, &self.inner.cfg.api_base);
        self.gate(api)?;
        let permit = self.inner.permits.clone().acquire_owned().await.map_err(|e| GbError::other(e.to_string()))?;
        self.gate(api)?;
        let (inner, target) = (self.inner.clone(), url.to_string());
        let result = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            inner.send_blocking(method, &target, body, etag, auth, limit, accept)
        })
        .await
        .map_err(|e| GbError::other(format!("request task failed: {e}")))?;
        if api {
            let mut down = self.inner.down.lock().expect("network state poisoned");
            match &result {
                Ok(_) => *down = None,
                // Only a connection that couldn't be made: a slow but live API (a read timeout,
                // an answer cut short) fails that request and leaves the gate open.
                Err(f) if f.unreachable => {
                    *down = Some(((self.inner.clock)().saturating_add(NETWORK_COOLDOWN_SECS), f.error.message.clone()))
                }
                Err(_) => {}
            }
        }
        result.map_err(|f| f.error)
    }

    /// Fails fast while rate limited, and (`api`) while the API's origin is unreachable.
    fn gate(&self, api: bool) -> Result<(), GbError> {
        let now = (self.inner.clock)();
        if let Some(until) = self.inner.rate.lock().expect("rate state poisoned").limited_until.filter(|u| *u > now) {
            return Err(rate_limited_error(self.host(), until, now));
        }
        if api {
            self.inner.forget_down_if_network_changed();
        }
        if api
            && let Some((_, message)) =
                self.inner.down.lock().expect("network state poisoned").as_ref().filter(|(until, _)| *until > now)
        {
            return Err(GbError::new(GbErrorKind::Network, message.clone()));
        }
        Ok(())
    }

    /// Records what a response said about the rate limit; `Err` if it limits us.
    fn observe(&self, raw: &Raw) -> Result<RateHeaders, GbError> {
        let now = (self.inner.clock)();
        let rh = rate_headers(|n| raw.headers.get(n).cloned(), now);
        let mut r = self.inner.rate.lock().expect("rate state poisoned");
        // GitHub's GraphQL (and search) budgets are their own: the poll paces on `core`'s.
        let core = rh.resource.as_deref().is_none_or(|x| x == "core");
        if core {
            r.remaining = rh.remaining.or(r.remaining);
            r.reset_at = rh.reset_at.or(r.reset_at);
            r.limit = rh.limit.or(r.limit);
        }
        let spent = if core && (200..400).contains(&raw.status) { spent_until(&rh, now) } else { None };
        match limited_until(raw.status, &rh, now) {
            Some(until) => {
                r.limited_until = Some(until);
                Err(rate_limited_error(self.host(), until, now))
            }
            None => {
                // A request that started before a 429 may still come back 200: only a limit
                // that's over is cleared. This answer is good; the next waits for the reset.
                r.limited_until = r.limited_until.filter(|u| *u > now).max(spent);
                Ok(rh)
            }
        }
    }

    fn finish(
        &self,
        method: Method,
        key: String,
        raw: Raw,
        snapshot: Option<Arc<Cached>>,
        cached: bool,
    ) -> Result<HttpResponse, GbError> {
        let host = self.host();
        let get = |n: &str| raw.headers.get(n).cloned();
        self.observe(&raw)?;
        let poll_interval_secs =
            get("poll-interval").or_else(|| get("x-poll-interval")).and_then(|v| v.trim().parse().ok());
        #[cfg(test)]
        let link = get("link").map(|l| self.inner.link_rewrite.as_ref().map(|f| f(&l)).unwrap_or(l));
        #[cfg(not(test))]
        let link = get("link");
        let next_page = link.as_deref().and_then(parse_next_link).filter(|n| under(n, &self.inner.cfg.api_base));
        let last_page =
            link.as_deref().and_then(|l| parse_link(l, "last")).filter(|n| under(n, &self.inner.cfg.api_base));
        let oauth_scopes = get("x-oauth-scopes");
        if raw.status == 304 && method == Method::Get {
            let c = snapshot
                .ok_or_else(|| GbError::other(format!("{host} answered 304 for a request GitVolt has no copy of")))?;
            {
                let mut etags = self.inner.etags.lock().expect("etags poisoned");
                if let Some(pos) = etags.order.iter().position(|u| *u == key) {
                    let u = etags.order.remove(pos).expect("position is valid");
                    etags.order.push_back(u);
                }
            }
            self.validated(&c);
            return Ok(HttpResponse {
                status: 200,
                body: c.body.clone(),
                not_modified: true,
                poll_interval_secs: poll_interval_secs.or(c.poll_interval_secs),
                next_page: c.next_page.clone(),
                last_page: last_page.or_else(|| c.last_page.clone()),
                oauth_scopes: oauth_scopes.or_else(|| c.oauth_scopes.clone()),
                etag: true,
            });
        }
        if !(200..300).contains(&raw.status) {
            return Err(status_error(host, raw.status, &raw.body));
        }
        let body = Arc::new(raw.body);
        let etag = get("etag");
        let has_etag = etag.is_some();
        if method == Method::Get
            && cached
            && body.len() <= MAX_CACHED_BODY
            && let Some(etag) = etag
        {
            let c = Cached {
                etag,
                body: body.clone(),
                poll_interval_secs,
                next_page: next_page.clone(),
                last_page: last_page.clone(),
                oauth_scopes: oauth_scopes.clone(),
                validated_ms: Default::default(),
                generation: Default::default(),
            };
            self.validated(&c);
            let mut etags = self.inner.etags.lock().expect("etags poisoned");
            // The same answer again (asked without its ETag): nothing new to export.
            let same = etags.map.get(&key).is_some_and(|old| {
                old.etag == c.etag
                    && old.body == c.body
                    && old.next_page == c.next_page
                    && old.last_page == c.last_page
                    && old.poll_interval_secs == c.poll_interval_secs
            });
            etags.put(key, c);
            if !same {
                self.inner.stored.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        }
        tracing::debug!(target: "gitvolt_forge::http", host, method = method.as_str(), status = raw.status, "forge request");
        Ok(HttpResponse {
            status: raw.status,
            body,
            not_modified: false,
            poll_interval_secs,
            next_page,
            last_page,
            oauth_scopes,
            etag: has_etag,
        })
    }
}

/// The forge clients' agent: connect within 10 s, resolve within `RESOLVE_TIMEOUT` (a name read
/// once is kept, `resolve.rs`), the answer must start within `response_start`; HTTP errors are
/// answers, redirects are followed by hand, and the user agent is GitVolt's. TLS and the proxy
/// are Settings › Network's (`net.rs`).
fn agent(
    net: &crate::net::Parts,
    global: Option<Duration>,
    response_start: Duration,
    body: Option<Duration>,
) -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .timeout_global(global)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_resolve(Some(RESOLVE_TIMEOUT))
        // A slow self-hosted forge may take a while on a big list, but must start answering.
        .timeout_recv_response(Some(response_start))
        .timeout_recv_body(body)
        .http_status_as_error(false)
        .max_redirects(0)
        .max_redirects_will_error(false)
        .user_agent(USER_AGENT);
    net.agent(config, resolve::shared())
}

/// A redirect's `Location` from `from`: absolute http(s), or an absolute path on the same origin.
fn resolve_location(from: &str, loc: &str) -> Option<String> {
    if loc.starts_with("http://") || loc.starts_with("https://") {
        return Some(loc.to_string());
    }
    let (scheme, rest) = from.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    (loc.starts_with('/') && !loc.starts_with("//")).then(|| format!("{scheme}://{authority}{loc}"))
}

/// A POST to a GraphQL endpoint whose document is a query (`query …` or the `{ … }` shorthand),
/// not a mutation: it reads, so it ends nothing fresh.
fn is_graphql_query(url: &str, body: &[u8]) -> bool {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    if !path.ends_with("/graphql") {
        return false;
    }
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else { return false };
    let doc = v["query"].as_str().unwrap_or_default().trim_start();
    doc.starts_with('{')
        || doc.strip_prefix("query").is_some_and(|rest| rest.starts_with(|c: char| !c.is_alphanumeric() && c != '_'))
}

fn is_redirect(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

/// An answer larger than `limit`: its size isn't read past the cap.
fn too_large(host: &str, limit: u64) -> GbError {
    let mb = limit / (1024 * 1024);
    GbError::new(
        GbErrorKind::Network,
        if mb > 0 {
            format!("{host}'s answer is larger than {mb} MB")
        } else {
            format!("{host}'s answer is larger than {limit} bytes")
        },
    )
}

/// "Couldn't reach <host>: <why>", its secrets redacted. A certificate GitVolt doesn't trust
/// says where trust is set.
pub(crate) fn couldnt_reach(host: &str, e: &ureq::Error) -> String {
    let why = redact(&e.to_string());
    if why.contains("invalid peer certificate") {
        format!("Couldn't reach {host}: {why}. Settings › Network sets which certificates GitVolt trusts.")
    } else {
        format!("Couldn't reach {host}: {why}")
    }
}

/// A request that failed, and whether no connection could be made at all.
struct Failed {
    error: GbError,
    unreachable: bool,
}

impl From<GbError> for Box<Failed> {
    fn from(error: GbError) -> Self {
        Box::new(Failed { error, unreachable: false })
    }
}

/// Whether `e` failed before a connection was made: the name didn't resolve, the connection was
/// refused or timed out, or the TLS handshake failed (rustls's handshake errors come back as
/// `InvalidData` I/O errors). A timeout or reset once connected is a slow API, not a down one.
fn connect_failed(e: &ureq::Error) -> bool {
    use std::io::ErrorKind as K;
    match e {
        ureq::Error::HostNotFound | ureq::Error::ConnectionFailed | ureq::Error::Tls(_) => true,
        ureq::Error::Timeout(t) => matches!(t, ureq::Timeout::Resolve | ureq::Timeout::Connect),
        ureq::Error::Io(io) => matches!(
            io.kind(),
            K::ConnectionRefused | K::HostUnreachable | K::NetworkUnreachable | K::AddrNotAvailable | K::InvalidData
        ),
        _ => false,
    }
}

impl Inner {
    fn net(&self) -> Arc<crate::net::Net> {
        #[cfg(test)]
        if let Some(n) = &self.network {
            return n.clone();
        }
        crate::net::current()
    }

    /// The network settings changed since the agents were built: what the old ones couldn't
    /// reach isn't known to be unreachable any more.
    fn forget_down_if_network_changed(&self) {
        let generation = self.net().generation;
        if self.agents.lock().expect("agents poisoned").as_ref().is_some_and(|(g, ..)| *g != generation) {
            *self.down.lock().expect("down poisoned") = None;
        }
    }

    /// The API agent and the download agent for the network settings in use now.
    fn agents(&self) -> Result<(ureq::Agent, ureq::Agent), GbError> {
        let net = self.net();
        let mut agents = self.agents.lock().expect("agents poisoned");
        if let Some((g, api, download)) = agents.as_ref()
            && *g == net.generation
        {
            return Ok((api.clone(), download.clone()));
        }
        // What the old settings couldn't reach, the new ones may.
        if agents.is_some() {
            *self.down.lock().expect("down poisoned") = None;
        }
        let parts = net.parts()?;
        let api = agent(parts, Some(self.cfg.timeout), RESPONSE_START.min(self.cfg.timeout), None);
        let download = media::agent_for_downloads(parts);
        if crate::net::replaces(agents.as_ref().map(|a| a.0), net.generation) {
            *agents = Some((net.generation, api.clone(), download.clone()));
        }
        Ok((api, download))
    }

    #[allow(clippy::too_many_arguments)]
    fn send_blocking(
        &self,
        method: Method,
        url: &str,
        body: Option<Vec<u8>>,
        if_none_match: Option<String>,
        auth: bool,
        limit: u64,
        accept: Option<&'static str>,
    ) -> Result<Raw, Box<Failed>> {
        let host = &self.cfg.host;
        let mut b = ureq::http::Request::builder().method(method.as_str()).uri(url);
        if auth && let Some(t) = &self.cfg.token {
            b = b.header("Authorization", format!("Bearer {}", t.expose()));
        }
        for (k, v) in &self.cfg.headers {
            // A request's own Accept replaces the client's.
            if accept.is_some() && k.eq_ignore_ascii_case("accept") {
                continue;
            }
            b = b.header(*k, *v);
        }
        if let Some(a) = accept {
            b = b.header("Accept", a);
        }
        if let Some(e) = &if_none_match {
            b = b.header("If-None-Match", e.as_str());
        }
        let bad = |e: ureq::http::Error| GbError::other(format!("couldn't build a request to {host}: {e}"));
        let unreachable = |e: ureq::Error| {
            Box::new(Failed {
                unreachable: connect_failed(&e),
                error: GbError::new(GbErrorKind::Network, couldnt_reach(host, &e)),
            })
        };
        let agent = self.agents()?.0;
        let mut resp = match body {
            Some(bytes) => agent
                .run(b.header("Content-Type", "application/json").body(bytes).map_err(bad)?)
                .map_err(unreachable)?,
            None => agent.run(b.body(()).map_err(bad)?).map_err(unreachable)?,
        };
        let status = resp.status().as_u16();
        let headers = resp
            .headers()
            .iter()
            .filter_map(|(k, v)| Some((k.as_str().to_ascii_lowercase(), v.to_str().ok()?.to_string())))
            .collect();
        let declared: Option<u64> =
            resp.headers().get("content-length").and_then(|v| v.to_str().ok()?.trim().parse().ok());
        if declared.is_some_and(|n| n > limit) {
            return Err(Box::new(Failed { unreachable: false, error: too_large(host, limit) }));
        }
        // A 304 or a 204 has no body, whatever its headers say: GitHub labels its 304s
        // `Content-Encoding: gzip`, and unzipping the nothing that follows fails.
        if matches!(status, 204 | 304) {
            return Ok(Raw { status, body: Vec::new(), headers });
        }
        let body = resp.body_mut().with_config().limit(limit).read_to_vec().map_err(|e| match e {
            ureq::Error::BodyExceedsLimit(_) => too_large(host, limit),
            e => GbError::new(
                GbErrorKind::Network,
                format!("Couldn't reach {host}: the answer was cut short ({})", redact(&e.to_string())),
            ),
        })?;
        Ok(Raw { status, body, headers })
    }
}

#[cfg(test)]
mod tests;
