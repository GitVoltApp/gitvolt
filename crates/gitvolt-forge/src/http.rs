//! One HTTP client per forge account:
//! - bearer auth from the token store;
//! - an ETag cache keyed by URL (`If-None-Match`; a 304 answers from it);
//! - the forges' `Poll-Interval` / `X-Poll-Interval` hints;
//! - rate limits (GitHub `x-ratelimit-*`, GitLab `RateLimit-*`, 429 and `Retry-After`): once
//!   limited, every request fails fast with `RateLimited` until the time the forge gave; a
//!   budget spent to 0 (a 200 whose `remaining` is 0) waits for its reset the same way. Only
//!   GitHub's `core` budget is kept (its GraphQL and search budgets are their own);
//! - timeouts (5 s to resolve, 10 s to connect, 30 s for the answer to start, `ClientConfig.timeout`
//!   in all) and `User-Agent: GitVolt/<version>`; a timeout fails that request only (a request
//!   waiting for one of the `PARALLEL` permits isn't timed);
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
use crate::time::{retry_after_secs, unix_now};
use gitvolt_core::error::{ErrorDetail, GbError, GbErrorKind};
use gitvolt_core::forge::RateLimitState;
use gitvolt_core::redact::{redact, Secret};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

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
        serde_json::from_slice(&self.body).map_err(|e| GbError::other(format!("{host} sent something GitVolt couldn't read: {e}")))
    }
}

/// What one response said about the rate limit.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RateHeaders {
    pub remaining: Option<u32>,
    pub reset_at: Option<i64>,
    pub retry_after_secs: Option<i64>,
    pub limit: Option<u32>,
    /// GitHub's `x-ratelimit-resource` (`core`, `graphql`, `search`…).
    pub resource: Option<String>,
}

/// `get` reads one lowercase header name.
pub fn rate_headers(get: impl Fn(&str) -> Option<String>, now: i64) -> RateHeaders {
    let num = |names: [&str; 2]| names.iter().find_map(|n| get(n)).and_then(|v| v.trim().parse::<i64>().ok());
    RateHeaders {
        remaining: num(["x-ratelimit-remaining", "ratelimit-remaining"]).map(|n| n.max(0) as u32),
        reset_at: num(["x-ratelimit-reset", "ratelimit-reset"]),
        retry_after_secs: get("retry-after").and_then(|v| retry_after_secs(&v, now)),
        limit: num(["x-ratelimit-limit", "ratelimit-limit"]).map(|n| n.max(0) as u32),
        resource: get("x-ratelimit-resource").map(|r| r.trim().to_ascii_lowercase()),
    }
}

/// A 2xx that spent the last of the budget: nothing more until its reset (GitHub answers the next
/// one 403, GitLab 429). `None` when some is left or the reset is past.
pub fn spent_until(h: &RateHeaders, now: i64) -> Option<i64> {
    (h.remaining == Some(0)).then_some(h.reset_at?).filter(|r| *r > now).map(|r| r.min(now.saturating_add(MAX_LIMIT_WAIT_SECS)))
}

/// Until when a response means "rate limited": a 429 always; a 403 only with the limit spent
/// (GitHub's primary limit) or a `Retry-After` (its secondary limits).
pub fn limited_until(status: u16, h: &RateHeaders, now: i64) -> Option<i64> {
    let limited = status == 429 || (status == 403 && (h.remaining == Some(0) || h.retry_after_secs.is_some()));
    if !limited {
        return None;
    }
    let wait = h.retry_after_secs.map(|s| s.clamp(1, MAX_LIMIT_WAIT_SECS)).or(h.reset_at.filter(|r| *r > now).map(|r| r.saturating_sub(now).min(MAX_LIMIT_WAIT_SECS))).unwrap_or(DEFAULT_LIMIT_WAIT_SECS);
    Some(now.saturating_add(wait))
}

pub fn rate_limited_error(host: &str, until: i64, now: i64) -> GbError {
    let mins = (until.saturating_sub(now).clamp(1, MAX_LIMIT_WAIT_SECS) + 59) / 60;
    GbError::new(GbErrorKind::RateLimited, format!("{host} rate limit reached: try again in {mins} min")).with_detail(ErrorDetail::RateLimited { until })
}

pub fn parse_next_link(link: &str) -> Option<String> {
    parse_link(link, "next")
}

/// The URL of a `Link` header's `rel` entry (`next`, `last`).
pub fn parse_link(link: &str, rel: &str) -> Option<String> {
    let want = format!("rel=\"{rel}\"");
    link.split(',').find_map(|part| {
        let (url, params) = part.split_once(';')?;
        let found = params.split(';').any(|p| p.trim().replace(' ', "") == want);
        found.then(|| url.trim().trim_start_matches('<').trim_end_matches('>').to_string())
    })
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
    same_origin(url, base) && (url == base || url.starts_with(&format!("{base}/")) || url.starts_with(&format!("{base}?")))
}

/// The forge's own words from an error body (`error_description`, `message`, `error`),
/// redacted and cut to 200 characters.
pub fn body_message(body: &[u8]) -> Option<String> {
    let v: serde_json::Value = serde_json::from_slice(body).ok()?;
    let said = ["error_description", "message", "error"].iter().find_map(|k| match &v[*k] {
        serde_json::Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
        // --- GitLab's validation messages come as a list of strings ---
        serde_json::Value::Array(a) if a.iter().all(|x| x.is_string()) => {
            let parts: Vec<&str> = a.iter().filter_map(|x| x.as_str()).map(str::trim).filter(|x| !x.is_empty()).collect();
            if parts.is_empty() { None } else { Some(parts.join("; ")) }
        }
        serde_json::Value::Null => None,
        other if !other.is_string() => Some(other.to_string()),
        _ => None,
    })?;
    // --- GitHub's "Validation Failed" says what failed in `errors[].message`, or in
    // `errors[]` itself as plain strings ("User can only have one pending review per pull request") ---
    let detail: Vec<&str> = v["errors"].as_array().map(|a| a.iter().filter_map(|e| e.as_str().or_else(|| e["message"].as_str())).map(str::trim).filter(|m| !m.is_empty()).collect()).unwrap_or_default();
    let said = if detail.is_empty() { said } else { format!("{said}: {}", detail.join("; ")) };
    Some(redact(&said).chars().take(200).collect())
}

/// A 403 (the token works but isn't allowed this), as opposed to a 401 (the token is rejected).
/// Core's, so the hub tells them apart too.
pub use gitvolt_core::forge::{is_forbidden, FORBIDDEN_MARK as REFUSED};

pub fn status_error(host: &str, status: u16, body: &[u8]) -> GbError {
    let said = body_message(body);
    match status {
        401 => GbError::new(GbErrorKind::AuthFailed, format!("{host} rejected the token: replace it in Settings › Accounts.")),
        403 => GbError::new(GbErrorKind::AuthFailed, format!("{host}{REFUSED}{}", said.unwrap_or_else(|| "the token isn't allowed to do this".into()))),
        404 => GbError::new(GbErrorKind::NotFound, format!("Not found on {host}")),
        409 | 422 => GbError::new(GbErrorKind::InvalidInput, format!("{host}: {}", said.unwrap_or_else(|| format!("HTTP {status}")))),
        _ => GbError::other(format!("{host} answered HTTP {status}{}", said.map(|m| format!(": {m}")).unwrap_or_default())),
    }
}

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
    agent: ureq::Agent,
    /// `agent`'s rules (TLS, proxy, no automatic redirects) without its whole-request timeout:
    /// a download takes as long as it takes, up to `DOWNLOAD_TIMEOUT`.
    download_agent: ureq::Agent,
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

/// What `get_image_within` found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageFetch {
    Found { content_type: String, bytes: Vec<u8> },
    /// 404/410: the status.
    Missing(u16),
    /// 401/403: the status.
    Forbidden(u16),
    /// It redirected to a sign-in page (GitLab's `/users/sign_in`, GitHub's `/login`): the address
    /// wants a browser session. The page isn't fetched.
    SignIn,
    /// It redirected to an address the allowlist refuses: its host.
    Elsewhere(String),
    /// Larger than the size cap (`get_media_within`'s `limit`): not read past it.
    TooLarge,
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
        let agent = agent(Some(cfg.timeout), RESPONSE_START.min(cfg.timeout), None);
        let download_agent = agent_for_downloads();
        Self {
            inner: Arc::new(Inner {
                cfg,
                agent,
                download_agent,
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
        self.inner.generation.load(std::sync::atomic::Ordering::SeqCst).wrapping_add(self.inner.changes.as_ref().map_or(0, |c| c()))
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
        !self.inner.fresh.is_zero() && mark.0 == self.generation() && self.now_ms().saturating_sub(mark.1) < self.inner.fresh.as_millis() as u64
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
        !self.inner.fresh.is_zero() && c.generation.load(SeqCst) == self.generation() && self.now_ms().saturating_sub(c.validated_ms.load(SeqCst)) < self.inner.fresh.as_millis() as u64
    }

    pub fn host(&self) -> &str {
        &self.inner.cfg.host
    }

    /// What this client did since the last call: requests sent, 304s, GETs answered from memory.
    pub fn take_stats(&self) -> gitvolt_core::forge::RequestStats {
        use std::sync::atomic::Ordering::SeqCst;
        gitvolt_core::forge::RequestStats { sent: self.inner.sent.swap(0, SeqCst), not_modified: self.inner.not_modified.swap(0, SeqCst), fresh: self.inner.fresh_hits.swap(0, SeqCst) }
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
                let c = etags.map.get(k)?;
                Some(gitvolt_core::forge::StoredResponse { key: k.clone(), etag: c.etag.clone(), body: String::from_utf8(c.body.to_vec()).ok()?, next_page: c.next_page.clone(), last_page: c.last_page.clone(), poll_interval_secs: c.poll_interval_secs })
            })
            .collect()
    }

    /// Answers a previous run kept, under the API base: each one's next GET is conditional. None
    /// is fresh (`FRESH_SECS`): it's revalidated before it answers.
    pub fn import(&self, entries: Vec<gitvolt_core::forge::StoredResponse>) {
        let mut etags = self.inner.etags.lock().expect("etags poisoned");
        for e in entries {
            let url = e.key.split('\n').next().unwrap_or_default();
            if !under(url, &self.inner.cfg.api_base) || e.body.len() > MAX_CACHED_BODY || etags.map.contains_key(&e.key) {
                continue;
            }
            let c = Cached { etag: e.etag, body: Arc::new(e.body.into_bytes()), poll_interval_secs: e.poll_interval_secs, next_page: e.next_page.filter(|n| under(n, &self.inner.cfg.api_base)), last_page: e.last_page.filter(|n| under(n, &self.inner.cfg.api_base)), oauth_scopes: None, validated_ms: Default::default(), generation: std::sync::atomic::AtomicU64::new(u64::MAX) };
            etags.put(e.key, c);
        }
    }

    /// `path` (starting with `/`) under the API base, or a full URL (a next page). Anything else
    /// comes back unchanged, and `send` refuses it: a request never leaves the API base.
    pub fn url(&self, path: &str) -> String {
        if path.starts_with('/') && !path.starts_with("//") { format!("{}{path}", self.inner.cfg.api_base) } else { path.to_string() }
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
    pub async fn send_json(&self, method: Method, path: &str, body: &serde_json::Value) -> Result<HttpResponse, GbError> {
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
    pub async fn get_pages_as(&self, path: &str, max_pages: usize, accept: &'static str) -> Result<Vec<serde_json::Value>, GbError> {
        self.pages(path, max_pages, Some(accept)).await
    }

    async fn pages(&self, path: &str, max_pages: usize, accept: Option<&'static str>) -> Result<Vec<serde_json::Value>, GbError> {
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

    /// `get_image` for Markdown images: the token only under `own_origin` or the
    /// API base; one redirect, followed only when `allowed` accepts its target (never https →
    /// http), else `Elsewhere(<host>)` without asking it; 401/403 are `Forbidden` (a signature
    /// that ran out), 404/410 `Missing`.
    pub async fn get_image_within(&self, url: &str, own_origin: &str, allowed: &(dyn Fn(&str) -> bool + Sync)) -> Result<ImageFetch, GbError> {
        self.get_media_within(url, own_origin, allowed, MAX_IMAGE).await
    }

    /// `get_image_within` with its own size cap (a video's): a larger answer is `TooLarge`.
    pub async fn get_media_within(&self, url: &str, own_origin: &str, allowed: &(dyn Fn(&str) -> bool + Sync), limit: u64) -> Result<ImageFetch, GbError> {
        let api = self.inner.cfg.api_base.clone();
        let mut target = url.to_string();
        let mut may_auth = true;
        for hop in 0..2 {
            let auth = may_auth && (under(&target, own_origin) || under(&target, &api));
            may_auth = auth;
            let raw = match self.once(Method::Get, &target, None, None, auth, limit, None).await {
                Err(e) if e.message == too_large(self.host(), limit).message => return Ok(ImageFetch::TooLarge),
                r => r?,
            };
            if auth && under(&target, &api) {
                self.observe(&raw)?;
            }
            if is_redirect(raw.status) && hop == 0 {
                let next = self.redirect_target(&target, &raw)?;
                if is_sign_in(&next) {
                    return Ok(ImageFetch::SignIn);
                }
                // --- https → http is "ask" too, never an error ---
                if !image_redirect_followed(&target, &next, allowed) {
                    return Ok(ImageFetch::Elsewhere(origin(&next).map(|(_, a)| a).unwrap_or_default()));
                }
                target = next;
                continue;
            }
            return match raw.status {
                200 => Ok(ImageFetch::Found { content_type: raw.headers.get("content-type").cloned().unwrap_or_default(), bytes: raw.body }),
                s @ (404 | 410) => Ok(ImageFetch::Missing(s)),
                s @ (401 | 403) => Ok(ImageFetch::Forbidden(s)),
                s => Err(status_error(self.host(), s, &raw.body)),
            };
        }
        Err(GbError::other(format!("{} redirected an image too many times", self.host())))
    }

    /// An image (`Ok(None)` for a 404), with the token only when `url` is under `own_origin` (a
    /// forge's web base) or the API base. Not ETag-cached: the avatar disk cache keeps what it needs.
    /// One redirect is followed, never from https to http; the token only goes where it's scoped.
    pub async fn get_image(&self, url: &str, own_origin: &str) -> Result<Option<(String, Vec<u8>)>, GbError> {
        let api = self.inner.cfg.api_base.clone();
        let mut target = url.to_string();
        let mut may_auth = true;
        for hop in 0..2 {
            let auth = may_auth && (under(&target, own_origin) || under(&target, &api));
            may_auth = auth;
            let raw = self.once(Method::Get, &target, None, None, auth, MAX_IMAGE, None).await?;
            if auth && under(&target, &api) {
                self.observe(&raw)?;
            }
            if is_redirect(raw.status) && hop == 0 {
                let next = self.redirect_target(&target, &raw)?;
                if target.starts_with("https://") && !next.starts_with("https://") {
                    return Err(GbError::other(format!("{} redirected an image to plain http; GitVolt didn't follow it", self.host())));
                }
                target = next;
                continue;
            }
            return match raw.status {
                200 => Ok(Some((raw.headers.get("content-type").cloned().unwrap_or_default(), raw.body))),
                404 => Ok(None),
                s => Err(status_error(self.host(), s, &raw.body)),
            };
        }
        Err(GbError::other(format!("{} redirected an image too many times", self.host())))
    }

    /// A small file (an update's `SHA256SUMS`), never with the token: `url` and every redirect
    /// must pass `allowed`, never from https to http; at most `limit` bytes.
    pub async fn fetch_within(&self, url: &str, allowed: &(dyn Fn(&str) -> bool + Sync), limit: u64) -> Result<Vec<u8>, GbError> {
        let mut target = url.to_string();
        for _ in 0..=DOWNLOAD_HOPS {
            self.check_download_target(url, &target, allowed)?;
            let raw = self.once(Method::Get, &target, None, None, false, limit, Some("application/octet-stream")).await?;
            if is_redirect(raw.status) {
                target = self.redirect_target(&target, &raw)?;
                continue;
            }
            return match raw.status {
                200 => Ok(raw.body),
                s => Err(status_error(self.host(), s, &raw.body)),
            };
        }
        Err(GbError::other(format!("{} redirected the download too many times", self.host())))
    }

    /// Streams `url` into `to.dest`, never with the token, following up to `DOWNLOAD_HOPS`
    /// redirects that `allowed` takes (never https → http). `to.progress` hears the bytes so far;
    /// once `to.cancel` is set it stops (`Cancelled`). On any failure `to.dest` is removed.
    pub async fn download_within(&self, url: &str, allowed: &(dyn Fn(&str) -> bool + Sync), limit: u64, to: DownloadTo<'_>) -> Result<u64, GbError> {
        let result = self.download_hops(url, allowed, limit, &to).await;
        if result.is_err() {
            let _ = std::fs::remove_file(to.dest);
        }
        result
    }

    async fn download_hops(&self, url: &str, allowed: &(dyn Fn(&str) -> bool + Sync), limit: u64, to: &DownloadTo<'_>) -> Result<u64, GbError> {
        use std::sync::atomic::Ordering;
        let mut target = url.to_string();
        for _ in 0..=DOWNLOAD_HOPS {
            self.check_download_target(url, &target, allowed)?;
            self.gate(false)?;
            let permit = self.inner.permits.clone().acquire_owned().await.map_err(|e| GbError::other(e.to_string()))?;
            // The blocking read sees the flag between chunks; the cancel itself answers at once.
            let (inner, at, dest) = (self.inner.clone(), target.clone(), to.dest.to_path_buf());
            let received = Arc::new(std::sync::atomic::AtomicU64::new(0));
            let (seen, stop) = (received.clone(), Arc::new(std::sync::atomic::AtomicBool::new(false)));
            let stopped = stop.clone();
            let mut job = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                let hop = inner.download_blocking(&at, &dest, limit, &seen, &stopped);
                // Its own clean-up too: after a cancel nobody waits for it.
                if hop.is_err() || stopped.load(Ordering::SeqCst) {
                    let _ = std::fs::remove_file(&dest);
                }
                hop
            });
            let mut tick = tokio::time::interval(Duration::from_millis(100));
            let hop = loop {
                tokio::select! {
                    done = &mut job => break done.map_err(|e| GbError::other(format!("download task failed: {e}")))?,
                    _ = tick.tick() => {
                        // A cancel answers at once, even while a read waits on a stalled server:
                        // the blocking read stops at its next chunk and removes the file.
                        if to.cancel.load(Ordering::SeqCst) {
                            stop.store(true, Ordering::SeqCst);
                            return Err(GbError::new(GbErrorKind::Cancelled, "The download was cancelled"));
                        }
                        (to.progress)(received.load(Ordering::SeqCst));
                    }
                }
            };
            match hop? {
                Hop::Done(n) => {
                    (to.progress)(n);
                    return Ok(n);
                }
                Hop::Redirect(location) => target = resolve_location(&target, &location).ok_or_else(|| GbError::other(format!("{} sent a redirect GitVolt couldn't follow", self.host())))?,
            }
        }
        Err(GbError::other(format!("{} redirected the download too many times", self.host())))
    }

    /// A download's next address: one `allowed` takes, and never plain http after https.
    fn check_download_target(&self, first: &str, url: &str, allowed: &(dyn Fn(&str) -> bool + Sync)) -> Result<(), GbError> {
        if is_https(first) && !is_https(url) {
            return Err(GbError::other("The download was redirected to plain http; GitVolt didn't follow it"));
        }
        if !allowed(url) {
            let host = origin(url).map(|(_, a)| a).unwrap_or_default();
            return Err(GbError::other(format!("The download was sent to {host}, which GitVolt doesn't download updates from")));
        }
        Ok(())
    }

    fn redirect_target(&self, from: &str, raw: &Raw) -> Result<String, GbError> {
        let loc = raw.headers.get("location").ok_or_else(|| GbError::other(format!("{} redirected the request without saying where", self.host())))?;
        resolve_location(from, loc).ok_or_else(|| GbError::other(format!("{} sent a redirect GitVolt couldn't follow", self.host())))
    }

    async fn request(&self, method: Method, path: &str, body: Option<Vec<u8>>, accept: Option<&'static str>) -> Result<HttpResponse, GbError> {
        self.request_with(method, path, body, accept, true).await
    }

    /// `cached`: a GET answers from (and fills) the ETag cache.
    async fn request_with(&self, method: Method, path: &str, body: Option<Vec<u8>>, accept: Option<&'static str>, cached: bool) -> Result<HttpResponse, GbError> {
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

    async fn request_flight(&self, method: Method, url: String, key: String, body: Option<Vec<u8>>, accept: Option<&'static str>, cached: bool) -> Result<HttpResponse, GbError> {
        let snapshot = if method == Method::Get && cached { self.inner.etags.lock().expect("etags poisoned").map.get(&key).cloned() } else { None };
        if let Some(c) = snapshot.as_ref().filter(|c| self.is_fresh(c)) {
            self.inner.fresh_hits.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            return Ok(HttpResponse { status: 200, body: c.body.clone(), not_modified: true, poll_interval_secs: c.poll_interval_secs, next_page: c.next_page.clone(), last_page: c.last_page.clone(), oauth_scopes: c.oauth_scopes.clone(), etag: true });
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
    async fn send(&self, method: Method, url: &str, body: Option<Vec<u8>>, etag: Option<String>, accept: Option<&'static str>) -> Result<Raw, GbError> {
        if !under(url, &self.inner.cfg.api_base) {
            return Err(GbError::other(format!("GitVolt refused to send {}'s token to an address outside its API", self.host())));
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
            return Err(GbError::other(format!("{} redirected the request somewhere else; GitVolt didn't follow it", self.host())));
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
    async fn once(&self, method: Method, url: &str, body: Option<Vec<u8>>, etag: Option<String>, auth: bool, limit: u64, accept: Option<&'static str>) -> Result<Raw, GbError> {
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
                Err(f) if f.unreachable => *down = Some(((self.inner.clock)().saturating_add(NETWORK_COOLDOWN_SECS), f.error.message.clone())),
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
        if api && let Some((_, message)) = self.inner.down.lock().expect("network state poisoned").as_ref().filter(|(until, _)| *until > now) {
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

    fn finish(&self, method: Method, key: String, raw: Raw, snapshot: Option<Arc<Cached>>, cached: bool) -> Result<HttpResponse, GbError> {
        let host = self.host();
        let get = |n: &str| raw.headers.get(n).cloned();
        self.observe(&raw)?;
        let poll_interval_secs = get("poll-interval").or_else(|| get("x-poll-interval")).and_then(|v| v.trim().parse().ok());
        #[cfg(test)]
        let link = get("link").map(|l| self.inner.link_rewrite.as_ref().map(|f| f(&l)).unwrap_or(l));
        #[cfg(not(test))]
        let link = get("link");
        let next_page = link.as_deref().and_then(parse_next_link).filter(|n| under(n, &self.inner.cfg.api_base));
        let last_page = link.as_deref().and_then(|l| parse_link(l, "last")).filter(|n| under(n, &self.inner.cfg.api_base));
        let oauth_scopes = get("x-oauth-scopes");
        if raw.status == 304 && method == Method::Get {
            let c = snapshot.ok_or_else(|| GbError::other(format!("{host} answered 304 for a request GitVolt has no copy of")))?;
            {
                let mut etags = self.inner.etags.lock().expect("etags poisoned");
                if let Some(pos) = etags.order.iter().position(|u| *u == key) {
                    let u = etags.order.remove(pos).expect("position is valid");
                    etags.order.push_back(u);
                }
            }
            self.validated(&c);
            return Ok(HttpResponse { status: 200, body: c.body.clone(), not_modified: true, poll_interval_secs: poll_interval_secs.or(c.poll_interval_secs), next_page: c.next_page.clone(), last_page: last_page.or_else(|| c.last_page.clone()), oauth_scopes: oauth_scopes.or_else(|| c.oauth_scopes.clone()), etag: true });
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
            let c = Cached { etag, body: body.clone(), poll_interval_secs, next_page: next_page.clone(), last_page: last_page.clone(), oauth_scopes: oauth_scopes.clone(), validated_ms: Default::default(), generation: Default::default() };
            self.validated(&c);
            self.inner.etags.lock().expect("etags poisoned").put(key, c);
            self.inner.stored.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        tracing::debug!(target: "gitvolt_forge::http", host, method = method.as_str(), status = raw.status, "forge request");
        Ok(HttpResponse { status: raw.status, body, not_modified: false, poll_interval_secs, next_page, last_page, oauth_scopes, etag: has_etag })
    }
}

/// The forge clients' agent: connect within 10 s, resolve within 5 s, the answer must start within
/// `response_start`; HTTP errors are answers, redirects are followed by hand, and the user agent is
/// GitVolt's. ureq's TLS (rustls, the system's roots) and proxy (`*_PROXY` variables) defaults.
fn agent(global: Option<Duration>, response_start: Duration, body: Option<Duration>) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(global)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_resolve(Some(Duration::from_secs(5)))
        // A slow self-hosted forge may take a while on a big list, but must start answering.
        .timeout_recv_response(Some(response_start))
        .timeout_recv_body(body)
        .http_status_as_error(false)
        .max_redirects(0)
        .max_redirects_will_error(false)
        .user_agent(USER_AGENT)
        .build()
        .into()
}

/// A download (an update package) may take this long at most.
pub const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(30 * 60);

fn agent_for_downloads() -> ureq::Agent {
    agent(None, RESPONSE_START, Some(DOWNLOAD_TIMEOUT))
}

/// Redirects a download follows at most (GitHub: the release asset, then its storage host).
const DOWNLOAD_HOPS: usize = 3;

/// Where one download request went.
enum Hop {
    /// Done: the bytes written.
    Done(u64),
    /// A redirect to this URL (not yet checked).
    Redirect(String),
}

/// What `download_within` wrote to, and how it reports.
pub struct DownloadTo<'a> {
    pub dest: &'a std::path::Path,
    pub progress: &'a (dyn Fn(u64) + Sync),
    pub cancel: &'a std::sync::atomic::AtomicBool,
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
    doc.starts_with('{') || doc.strip_prefix("query").is_some_and(|rest| rest.starts_with(|c: char| !c.is_alphanumeric() && c != '_'))
}

fn is_redirect(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

fn is_https(url: &str) -> bool {
    url.get(..8).is_some_and(|p| p.eq_ignore_ascii_case("https://"))
}

/// An answer larger than `limit`: its size isn't read past the cap.
fn too_large(host: &str, limit: u64) -> GbError {
    let mb = limit / (1024 * 1024);
    GbError::new(GbErrorKind::Network, if mb > 0 { format!("{host}'s answer is larger than {mb} MB") } else { format!("{host}'s answer is larger than {limit} bytes") })
}

/// A Markdown image's redirect from `from` to `next` is followed only when it stays on https (or
/// started on plain http: the harness) and `allowed` takes it; otherwise `get_image_within` answers
/// `Elsewhere(<host>)` and the UI offers "Load image from <host>".
fn image_redirect_followed(from: &str, next: &str, allowed: &(dyn Fn(&str) -> bool + Sync)) -> bool {
    (is_https(next) || !is_https(from)) && allowed(next)
}

/// `url`'s path is a forge's sign-in page.
fn is_sign_in(url: &str) -> bool {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let path = rest.find('/').map_or("", |i| &rest[i..]);
    let path = path.split(['?', '#']).next().unwrap_or("").trim_end_matches('/').to_ascii_lowercase();
    path.ends_with("/users/sign_in") || path.ends_with("/login")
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
        ureq::Error::Io(io) => matches!(io.kind(), K::ConnectionRefused | K::HostUnreachable | K::NetworkUnreachable | K::AddrNotAvailable | K::InvalidData),
        _ => false,
    }
}

impl Inner {
    /// One download request: a redirect's `Location`, or the body streamed into `dest`.
    fn download_blocking(&self, url: &str, dest: &std::path::Path, limit: u64, received: &std::sync::atomic::AtomicU64, stop: &std::sync::atomic::AtomicBool) -> Result<Hop, GbError> {
        use std::io::{Read, Write};
        use std::sync::atomic::Ordering;
        let host = origin(url).map(|(_, a)| a).unwrap_or_default();
        let req = ureq::http::Request::builder().method("GET").uri(url).header("Accept", "application/octet-stream").body(()).map_err(|e| GbError::other(format!("couldn't build a request to {host}: {e}")))?;
        let mut resp = self.download_agent.run(req).map_err(|e| GbError::new(GbErrorKind::Network, format!("Couldn't reach {host}: {}", redact(&e.to_string()))))?;
        let status = resp.status().as_u16();
        if is_redirect(status) {
            let loc = resp.headers().get("location").and_then(|v| v.to_str().ok()).ok_or_else(|| GbError::other(format!("{host} redirected the download without saying where")))?;
            return Ok(Hop::Redirect(loc.to_string()));
        }
        if status != 200 {
            let body = resp.body_mut().with_config().limit(64 * 1024).read_to_vec().unwrap_or_default();
            return Err(status_error(&host, status, &body));
        }
        let declared: Option<u64> = resp.headers().get("content-length").and_then(|v| v.to_str().ok()?.trim().parse().ok());
        if declared.is_some_and(|n| n > limit) {
            return Err(too_large(&host, limit));
        }
        let mut reader = resp.body_mut().with_config().limit(limit).reader();
        let mut file = std::fs::File::create(dest)?;
        let mut buf = vec![0u8; 64 * 1024];
        let mut total = 0u64;
        loop {
            if stop.load(Ordering::SeqCst) {
                return Err(GbError::new(GbErrorKind::Cancelled, "The download was cancelled"));
            }
            let n = match reader.read(&mut buf) {
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(GbError::new(GbErrorKind::Network, format!("The download from {host} was cut short ({})", redact(&e.to_string())))),
            };
            if n == 0 {
                break;
            }
            file.write_all(&buf[..n])?;
            total += n as u64;
            received.store(total, Ordering::SeqCst);
        }
        file.sync_all()?;
        Ok(Hop::Done(total))
    }

    #[allow(clippy::too_many_arguments)]
    fn send_blocking(&self, method: Method, url: &str, body: Option<Vec<u8>>, if_none_match: Option<String>, auth: bool, limit: u64, accept: Option<&'static str>) -> Result<Raw, Box<Failed>> {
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
        let unreachable = |e: ureq::Error| Box::new(Failed { unreachable: connect_failed(&e), error: GbError::new(GbErrorKind::Network, format!("Couldn't reach {host}: {}", redact(&e.to_string()))) });
        let mut resp = match body {
            Some(bytes) => self.agent.run(b.header("Content-Type", "application/json").body(bytes).map_err(bad)?).map_err(unreachable)?,
            None => self.agent.run(b.body(()).map_err(bad)?).map_err(unreachable)?,
        };
        let status = resp.status().as_u16();
        let headers = resp.headers().iter().filter_map(|(k, v)| Some((k.as_str().to_ascii_lowercase(), v.to_str().ok()?.to_string()))).collect();
        let declared: Option<u64> = resp.headers().get("content-length").and_then(|v| v.to_str().ok()?.trim().parse().ok());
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
            e => GbError::new(GbErrorKind::Network, format!("Couldn't reach {host}: the answer was cut short ({})", redact(&e.to_string()))),
        })?;
        Ok(Raw { status, body, headers })
    }
}

#[cfg(test)]
mod tests;
