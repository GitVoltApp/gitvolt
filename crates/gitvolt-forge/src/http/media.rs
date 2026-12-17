//! Images, videos and downloads: requests outside the API, each with its own redirect rules,
//! the token only where it's scoped.

use super::{
    HttpClient, Inner, MAX_IMAGE, Method, RESPONSE_START, agent, is_redirect, origin, resolve_location, status_error,
    too_large, under,
};
use gitvolt_core::error::{GbError, GbErrorKind};
use gitvolt_core::redact::redact;
use std::sync::Arc;
use std::time::Duration;

/// What `get_image_within` found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageFetch {
    Found {
        content_type: String,
        bytes: Vec<u8>,
    },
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

impl HttpClient {
    /// `get_image` for Markdown images: the token only under `own_origin` or the
    /// API base; one redirect, followed only when `allowed` accepts its target (never https →
    /// http), else `Elsewhere(<host>)` without asking it; 401/403 are `Forbidden` (a signature
    /// that ran out), 404/410 `Missing`.
    pub async fn get_image_within(
        &self,
        url: &str,
        own_origin: &str,
        allowed: &(dyn Fn(&str) -> bool + Sync),
    ) -> Result<ImageFetch, GbError> {
        self.get_media_within(url, own_origin, allowed, MAX_IMAGE).await
    }

    /// `get_image_within` with its own size cap (a video's): a larger answer is `TooLarge`.
    pub async fn get_media_within(
        &self,
        url: &str,
        own_origin: &str,
        allowed: &(dyn Fn(&str) -> bool + Sync),
        limit: u64,
    ) -> Result<ImageFetch, GbError> {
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
                200 => Ok(ImageFetch::Found {
                    content_type: raw.headers.get("content-type").cloned().unwrap_or_default(),
                    bytes: raw.body,
                }),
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
                    return Err(GbError::other(format!(
                        "{} redirected an image to plain http; GitVolt didn't follow it",
                        self.host()
                    )));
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
    pub async fn fetch_within(
        &self,
        url: &str,
        allowed: &(dyn Fn(&str) -> bool + Sync),
        limit: u64,
    ) -> Result<Vec<u8>, GbError> {
        let mut target = url.to_string();
        for _ in 0..=DOWNLOAD_HOPS {
            self.check_download_target(url, &target, allowed)?;
            let raw =
                self.once(Method::Get, &target, None, None, false, limit, Some("application/octet-stream")).await?;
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
    pub async fn download_within(
        &self,
        url: &str,
        allowed: &(dyn Fn(&str) -> bool + Sync),
        limit: u64,
        to: DownloadTo<'_>,
    ) -> Result<u64, GbError> {
        let result = self.download_hops(url, allowed, limit, &to).await;
        if result.is_err() {
            let _ = std::fs::remove_file(to.dest);
        }
        result
    }

    async fn download_hops(
        &self,
        url: &str,
        allowed: &(dyn Fn(&str) -> bool + Sync),
        limit: u64,
        to: &DownloadTo<'_>,
    ) -> Result<u64, GbError> {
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
                Hop::Redirect(location) => {
                    target = resolve_location(&target, &location).ok_or_else(|| {
                        GbError::other(format!("{} sent a redirect GitVolt couldn't follow", self.host()))
                    })?
                }
            }
        }
        Err(GbError::other(format!("{} redirected the download too many times", self.host())))
    }

    /// A download's next address: one `allowed` takes, and never plain http after https.
    fn check_download_target(
        &self,
        first: &str,
        url: &str,
        allowed: &(dyn Fn(&str) -> bool + Sync),
    ) -> Result<(), GbError> {
        if is_https(first) && !is_https(url) {
            return Err(GbError::other("The download was redirected to plain http; GitVolt didn't follow it"));
        }
        if !allowed(url) {
            let host = origin(url).map(|(_, a)| a).unwrap_or_default();
            return Err(GbError::other(format!(
                "The download was sent to {host}, which GitVolt doesn't download updates from"
            )));
        }
        Ok(())
    }
}

/// A download (an update package) may take this long at most.
pub const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(30 * 60);

pub(super) fn agent_for_downloads(net: &crate::net::Parts) -> ureq::Agent {
    agent(net, None, RESPONSE_START, Some(DOWNLOAD_TIMEOUT))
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

fn is_https(url: &str) -> bool {
    url.get(..8).is_some_and(|p| p.eq_ignore_ascii_case("https://"))
}

/// A Markdown image's redirect from `from` to `next` is followed only when it stays on https (or
/// started on plain http: the harness) and `allowed` takes it; otherwise `get_image_within` answers
/// `Elsewhere(<host>)` and the UI offers "Load image from <host>".
pub(super) fn image_redirect_followed(from: &str, next: &str, allowed: &(dyn Fn(&str) -> bool + Sync)) -> bool {
    (is_https(next) || !is_https(from)) && allowed(next)
}

/// `url`'s path is a forge's sign-in page.
fn is_sign_in(url: &str) -> bool {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let path = rest.find('/').map_or("", |i| &rest[i..]);
    let path = path.split(['?', '#']).next().unwrap_or("").trim_end_matches('/').to_ascii_lowercase();
    path.ends_with("/users/sign_in") || path.ends_with("/login")
}

impl Inner {
    /// One download request: a redirect's `Location`, or the body streamed into `dest`.
    fn download_blocking(
        &self,
        url: &str,
        dest: &std::path::Path,
        limit: u64,
        received: &std::sync::atomic::AtomicU64,
        stop: &std::sync::atomic::AtomicBool,
    ) -> Result<Hop, GbError> {
        use std::io::{Read, Write};
        use std::sync::atomic::Ordering;
        let host = origin(url).map(|(_, a)| a).unwrap_or_default();
        let req = ureq::http::Request::builder()
            .method("GET")
            .uri(url)
            .header("Accept", "application/octet-stream")
            .body(())
            .map_err(|e| GbError::other(format!("couldn't build a request to {host}: {e}")))?;
        let mut resp = self
            .agents()?
            .1
            .run(req)
            .map_err(|e| GbError::new(GbErrorKind::Network, super::couldnt_reach(&host, &e)))?;
        let status = resp.status().as_u16();
        if is_redirect(status) {
            let loc = resp
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| GbError::other(format!("{host} redirected the download without saying where")))?;
            return Ok(Hop::Redirect(loc.to_string()));
        }
        if status != 200 {
            let body = resp.body_mut().with_config().limit(64 * 1024).read_to_vec().unwrap_or_default();
            return Err(status_error(&host, status, &body));
        }
        let declared: Option<u64> =
            resp.headers().get("content-length").and_then(|v| v.to_str().ok()?.trim().parse().ok());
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
                Err(e) => {
                    return Err(GbError::new(
                        GbErrorKind::Network,
                        format!("The download from {host} was cut short ({})", redact(&e.to_string())),
                    ));
                }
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
}
