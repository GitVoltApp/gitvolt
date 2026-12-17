//! Gravatar avatars with a disk cache: `<dir>/<sha256(email)>.<ext>` plus
//! `<dir>/index.json` recording when each key was fetched. Found avatars stay fresh for 7 days,
//! "not found" answers for 1 day. Network errors are never cached.
//!
//! Privacy: a request carries only the SHA-256 key in its URL and the
//! generic `USER_AGENT`; never the email itself.
//!
//! The same cache, in `<dir>/github/`, serves GitHub's public picture for the user id of a
//! `<id>+<login>@users.noreply.github.com` email (`AvatarProvider::github_noreply_avatar`): the
//! URL carries only the id, and no token or cookie is ever sent.

use base64::Engine as _;
use gitvolt_core::avatar::{AvatarFuture, AvatarPayload, AvatarProvider};
use gitvolt_core::error::GbError;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::Semaphore;

pub const FOUND_TTL_SECS: i64 = 7 * 24 * 3600;
pub const MISSING_TTL_SECS: i64 = 24 * 3600;
pub const DEFAULT_BASE_URL: &str = "https://gravatar.com/avatar";
/// GitHub's avatar host: `/u/<id>` is a user's picture, public and without an account.
pub const GITHUB_AVATARS_URL: &str = "https://avatars.githubusercontent.com";
/// Generic on purpose: identifies the app and version, nothing about the user.
pub const USER_AGENT: &str = concat!("GitVolt/", env!("CARGO_PKG_VERSION"));
const MAX_AVATAR_BYTES: u64 = 1024 * 1024;
const PARALLEL_REQUESTS: usize = 4;
/// Index entries older than this are dropped (with their image) when the index loads.
pub const PRUNE_AFTER_SECS: i64 = 30 * 24 * 3600;
/// After a connect or timeout error, no further requests for this long: a dropped
/// network would otherwise make each of the graph's avatars wait the full timeout in turn.
pub const NETWORK_BACKOFF: Duration = Duration::from_secs(3 * 60);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct IndexEntry {
    /// The cached image's extension, or `None` for a cached "not found".
    ext: Option<String>,
    fetched: i64,
}

pub fn email_key(email: &str) -> String {
    Sha256::digest(email.trim().to_lowercase().as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

pub(crate) fn mime_for(ext: &str) -> &'static str {
    match ext {
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        _ => "image/jpeg",
    }
}

/// The cache extension for an image content type. `None` for anything else (for example a
/// captive portal's HTML page), which is a transient failure and never cached.
pub(crate) fn ext_for(content_type: &str) -> Option<&'static str> {
    match content_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase().as_str() {
        "image/png" => Some("png"),
        "image/gif" => Some("gif"),
        "image/webp" => Some("webp"),
        "image/jpeg" | "image/jpg" => Some("jpg"),
        _ => None,
    }
}

/// `ext_for`, or for a generic binary type (or none) the image its first bytes say it is: GitLab's
/// uploads API sends every file as an `application/octet-stream` attachment. Only PNG, GIF, JPEG
/// and WebP signatures count, so an SVG or a page is still refused.
pub(crate) fn image_ext(content_type: &str, bytes: &[u8]) -> Option<&'static str> {
    if let Some(ext) = ext_for(content_type) {
        return Some(ext);
    }
    let base = content_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    if !matches!(base.as_str(), "" | "application/octet-stream" | "binary/octet-stream") {
        return None;
    }
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("gif")
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some("jpg")
    } else if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        Some("webp")
    } else {
        None
    }
}

/// Creates the cache directory (and parents) owner-only, and tightens one that already exists:
/// the index lists which hashed authors the user browsed.
pub(crate) fn ensure_private_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
        if std::fs::metadata(dir)?.permissions().mode() & 0o077 != 0 {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
    }
}

/// Writes a temp file, then renames it, so a crash never leaves a half-written file. The temp
/// name is unique per call (`.<name>.<pid>.<counter>.tmp`), so concurrent writers of the same
/// path never share, truncate or steal each other's temp file.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp =
        path.with_file_name(format!(".{name}.{}.{}.tmp", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let written = std::fs::write(&tmp, bytes).and_then(|_| std::fs::rename(&tmp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

pub(crate) fn payload(ext: &str, bytes: &[u8]) -> AvatarPayload {
    AvatarPayload { mime: mime_for(ext).into(), base64: base64::engine::general_purpose::STANDARD.encode(bytes) }
}

pub struct GravatarCache {
    dir: PathBuf,
    base_url: String,
    /// Built for one generation of Settings › Network (`net.rs`), again for the next.
    agent: Mutex<Option<(u64, ureq::Agent)>>,
    index: Mutex<Option<HashMap<String, IndexEntry>>>,
    /// While set and in the future, network requests are skipped.
    backoff_until: Mutex<Option<Instant>>,
    backoff: Duration,
}

impl GravatarCache {
    pub fn new(dir: PathBuf, base_url: impl Into<String>) -> Self {
        Self {
            dir,
            base_url: base_url.into(),
            agent: Mutex::new(None),
            index: Mutex::new(None),
            backoff_until: Mutex::new(None),
            backoff: NETWORK_BACKOFF,
        }
    }

    /// How long a network error silences further requests (tests shorten it).
    pub fn with_backoff(mut self, backoff: Duration) -> Self {
        self.backoff = backoff;
        self
    }

    fn with_index<T>(&self, f: impl FnOnce(&mut HashMap<String, IndexEntry>) -> T) -> T {
        let mut guard = self.index.lock().expect("avatar index poisoned");
        let index = guard.get_or_insert_with(|| self.load_pruned());
        f(index)
    }

    /// Reads the index, dropping entries (and their images) older than `PRUNE_AFTER_SECS`.
    fn load_pruned(&self) -> HashMap<String, IndexEntry> {
        let mut index: HashMap<String, IndexEntry> = std::fs::read(self.dir.join("index.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let cutoff = now() - PRUNE_AFTER_SECS;
        let stale: Vec<String> = index.iter().filter(|(_, e)| e.fetched < cutoff).map(|(k, _)| k.clone()).collect();
        for key in &stale {
            if let Some(ext) = index.remove(key).and_then(|e| e.ext) {
                let _ = std::fs::remove_file(self.dir.join(format!("{key}.{ext}")));
            }
        }
        index
    }

    /// Records a fetch and saves the index. The file is written while the index lock is held,
    /// so snapshots reach the disk in the order they were taken: an older one never overwrites
    /// a newer one.
    fn remember(&self, key: &str, ext: Option<&str>) {
        let saved = self.with_index(|index| {
            index.insert(key.to_string(), IndexEntry { ext: ext.map(str::to_string), fetched: now() });
            let json = serde_json::to_vec(index).expect("index serializes");
            ensure_private_dir(&self.dir).and_then(|_| write_atomic(&self.dir.join("index.json"), &json))
        });
        if let Err(e) = saved {
            tracing::warn!("avatar index not saved: {e}");
        }
    }

    /// Blocking: call it from `spawn_blocking`. `Ok(None)` means no avatar.
    pub fn get_blocking(&self, email: &str) -> Result<Option<AvatarPayload>, String> {
        match self.cached_blocking(email) {
            Some(known) => Ok(known),
            None => {
                let key = email_key(email);
                let url = format!("{}/{key}?s=80&d=404", self.base_url.trim_end_matches('/'));
                self.fetch(&key, &url)
            }
        }
    }

    /// `get_blocking` for a cache whose base is GitHub's avatar host: the picture of the user id
    /// in a `<id>+<login>@users.noreply.github.com` email, cached under the email's key. Any
    /// other email is `Ok(None)`, without a request.
    pub fn github_blocking(&self, email: &str) -> Result<Option<AvatarPayload>, String> {
        let Some(id) = gitvolt_core::avatar::github_noreply_id(email) else { return Ok(None) };
        match self.cached_blocking(email) {
            Some(known) => Ok(known),
            None => self.fetch(&email_key(email), &format!("{}/u/{id}?s=80&v=4", self.base_url.trim_end_matches('/'))),
        }
    }

    /// Blocking, and never the network: `Some(answer)` when the disk cache knows this email
    /// (`Some(None)`: no avatar, or a blank email), `None` when only a request can tell.
    pub fn cached_blocking(&self, email: &str) -> Option<Option<AvatarPayload>> {
        if email.trim().is_empty() {
            return Some(None);
        }
        let key = email_key(email);
        let entry = self.with_index(|index| index.get(&key).cloned())?;
        let ttl = if entry.ext.is_some() { FOUND_TTL_SECS } else { MISSING_TTL_SECS };
        if now() - entry.fetched >= ttl {
            return None;
        }
        match entry.ext {
            None => Some(None),
            Some(ext) => {
                std::fs::read(self.dir.join(format!("{key}.{ext}"))).ok().map(|bytes| Some(payload(&ext, &bytes)))
            }
        }
    }

    /// The agent for the network settings in use now; a change also ends the backoff.
    fn agent(&self) -> Result<ureq::Agent, String> {
        let net = crate::net::current();
        let mut agent = self.agent.lock().expect("avatar agent poisoned");
        if let Some((g, a)) = agent.as_ref()
            && *g == net.generation
        {
            return Ok(a.clone());
        }
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(5)))
            .http_status_as_error(false)
            .user_agent(USER_AGENT);
        let a =
            net.parts().map_err(|e| e.message)?.agent(config, ureq::unversioned::resolver::DefaultResolver::default());
        *self.backoff_until.lock().expect("backoff poisoned") = None;
        if crate::net::replaces(agent.as_ref().map(|a| a.0), net.generation) {
            *agent = Some((net.generation, a.clone()));
        }
        Ok(a)
    }

    fn fetch(&self, key: &str, url: &str) -> Result<Option<AvatarPayload>, String> {
        let agent = self.agent()?;
        if self.backoff_until.lock().expect("backoff poisoned").is_some_and(|until| Instant::now() < until) {
            return Err("avatar network backoff: a recent request failed".into());
        }
        let mut resp = agent.get(url).call().map_err(|e| {
            *self.backoff_until.lock().expect("backoff poisoned") = Some(Instant::now() + self.backoff);
            format!("avatar request failed: {e}")
        })?;
        match resp.status().as_u16() {
            200 => {
                let content_type = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("");
                let ext = ext_for(content_type)
                    .ok_or_else(|| format!("avatar server answered a non-image ({content_type:?})"))?;
                let bytes = resp
                    .body_mut()
                    .with_config()
                    .limit(MAX_AVATAR_BYTES)
                    .read_to_vec()
                    .map_err(|e| format!("avatar body: {e}"))?;
                ensure_private_dir(&self.dir).map_err(|e| e.to_string())?;
                write_atomic(&self.dir.join(format!("{key}.{ext}")), &bytes).map_err(|e| e.to_string())?;
                self.remember(key, Some(ext));
                Ok(Some(payload(ext, &bytes)))
            }
            404 => {
                self.remember(key, None);
                Ok(None)
            }
            other => Err(format!("avatar server answered HTTP {other}")),
        }
    }
}

/// The `AvatarProvider`: at most 4 requests at a time, and network failures show initials
/// rather than error toasts.
pub struct Gravatar {
    cache: Arc<GravatarCache>,
    /// GitHub's avatar host, for noreply user ids; its own index and network backoff.
    github: Arc<GravatarCache>,
    enabled: AtomicBool,
    permits: Semaphore,
}

impl Gravatar {
    pub fn new(dir: PathBuf, base_url: impl Into<String>) -> Self {
        let github = Arc::new(GravatarCache::new(dir.join("github"), GITHUB_AVATARS_URL));
        Self {
            cache: Arc::new(GravatarCache::new(dir, base_url)),
            github,
            enabled: AtomicBool::new(true),
            permits: Semaphore::new(PARALLEL_REQUESTS),
        }
    }

    /// Another GitHub avatar host (tests).
    pub fn with_github_base(mut self, base_url: impl Into<String>) -> Self {
        self.github = Arc::new(GravatarCache::new(self.github.dir.clone(), base_url));
        self
    }

    /// Off: `None` at once. A cached answer never waits for a permit: those are for requests, and
    /// a cached answer (the details panel's committer) mustn't queue behind the graph's rows
    /// waiting on the network. Network failures are `None` too (the UI shows initials).
    async fn lookup(
        &self,
        cache: &Arc<GravatarCache>,
        email: &str,
        fetch: fn(&GravatarCache, &str) -> Result<Option<AvatarPayload>, String>,
    ) -> Result<Option<AvatarPayload>, GbError> {
        if !self.enabled.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let (known, mail) = (cache.clone(), email.to_string());
        if let Ok(Some(known)) = tokio::task::spawn_blocking(move || known.cached_blocking(&mail)).await {
            return Ok(known);
        }
        let _permit = self.permits.acquire().await.map_err(|e| GbError::other(e.to_string()))?;
        let (cache, email) = (cache.clone(), email.to_string());
        match tokio::task::spawn_blocking(move || fetch(&cache, &email)).await {
            Ok(Ok(found)) => Ok(found),
            Ok(Err(e)) => {
                tracing::warn!("{e}");
                Ok(None)
            }
            Err(e) => Err(GbError::other(format!("avatar task failed: {e}"))),
        }
    }
}

impl AvatarProvider for Gravatar {
    /// The "Gravatar on/off" setting.
    fn set_enabled(&self, on: bool) {
        self.enabled.store(on, Ordering::Relaxed);
    }

    fn avatar<'a>(&'a self, email: &'a str) -> AvatarFuture<'a> {
        Box::pin(self.lookup(&self.cache, email, GravatarCache::get_blocking))
    }

    fn github_noreply_avatar<'a>(&'a self, email: &'a str) -> AvatarFuture<'a> {
        Box::pin(async move {
            if gitvolt_core::avatar::github_noreply_id(email).is_none() {
                return Ok(None);
            }
            self.lookup(&self.github, email, GravatarCache::github_blocking).await
        })
    }
}

#[cfg(test)]
mod tests;
