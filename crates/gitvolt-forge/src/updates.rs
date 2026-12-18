//! GitVolt's own releases on GitHub (core's `UpdateSource`): the list from the REST API, and the
//! assets from the release download URLs, through the forge clients' `HttpClient`, with no token.
//!
//! A download may start only under `<web>/GitVoltApp/gitvolt/releases/download/` (owner and repo
//! in any case, as GitHub takes them), and follow redirects only
//! to GitHub's asset storage hosts (`objects.githubusercontent.com`, and
//! `release-assets.githubusercontent.com`, where GitHub moved them in 2025); all https. The remote agent's release
//! line downloads the same way, from its own tag (`releases/download/agent/v0.1.0/…`); the list has its releases too,
//! which core's update check skips (only `v<version>` tags are the app's).

use crate::http::{ClientConfig, DownloadTo, HttpClient, REQUEST_TIMEOUT, under};
use gitvolt_core::forge::ForgeFuture;
use gitvolt_core::updates::release::GhRelease;
use gitvolt_core::updates::{DownloadProgress, RELEASES_REPO, UpdateSource};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

/// GitHub's API, web and asset storage.
pub const GITHUB_API: &str = "https://api.github.com";
pub const GITHUB_WEB: &str = "https://github.com";
pub const ASSET_HOSTS: [&str; 2] =
    ["https://objects.githubusercontent.com", "https://release-assets.githubusercontent.com"];
/// The largest package GitVolt downloads.
pub const MAX_PACKAGE: u64 = 1024 * 1024 * 1024;
/// `SHA256SUMS` at most.
pub const MAX_SUMS: u64 = 64 * 1024;
/// Releases listed per check (the newest first).
const PER_PAGE: u32 = 30;

pub struct GitHubReleases {
    http: HttpClient,
    /// Asked for the list; a download may start under its release downloads.
    repo: String,
    web: String,
    /// Where a download may redirect: the asset storage hosts.
    asset_hosts: Vec<String>,
}

impl GitHubReleases {
    /// github.com's.
    pub fn github() -> Self {
        Self::new(GITHUB_API, GITHUB_WEB, ASSET_HOSTS.iter().map(|h| h.to_string()).collect())
    }

    /// At other endpoints (the harness's fake GitHub); `asset_hosts`: where downloads may redirect.
    pub fn new(api: &str, web: &str, asset_hosts: Vec<String>) -> Self {
        let http = HttpClient::new(ClientConfig {
            host: "github.com".into(),
            api_base: api.trim_end_matches('/').into(),
            token: None,
            headers: crate::github::GITHUB_HEADERS.to_vec(),
            timeout: REQUEST_TIMEOUT,
        })
        // Every check asks (a cheap 304 when nothing changed): never a moments-old answer.
        .with_fresh_window(std::time::Duration::ZERO);
        let asset_hosts = asset_hosts.into_iter().map(|h| h.trim_end_matches('/').to_string()).collect();
        Self { http, repo: RELEASES_REPO.into(), web: web.trim_end_matches('/').into(), asset_hosts }
    }

    fn allowed(&self, url: &str) -> bool {
        self.release_download(url) || self.asset_hosts.iter().any(|b| under(url, b))
    }

    /// `<web>/<owner>/<repo>/releases/download/<…>` of the repo: the scheme, host and
    /// `/releases/download/` exactly, the owner and repo in any case. Never a path with `.` or `..`
    /// in it, or an encoded `/`, `\` or `.`, which could lead elsewhere once a server decodes it.
    fn release_download(&self, url: &str) -> bool {
        let Some(rest) = url.strip_prefix(&format!("{}/", self.web)).filter(|_| under(url, &self.web)) else {
            return false;
        };
        let path = rest.split(['?', '#']).next().unwrap_or_default();
        let lower = path.to_ascii_lowercase();
        if path.split('/').any(|p| p == "." || p == "..")
            || path.contains('\\')
            || ["%2f", "%5c", "%2e", "%25"].iter().any(|e| lower.contains(e))
        {
            return false;
        }
        let mut parts = path.splitn(3, '/');
        let (Some(owner), Some(repo), Some(rest)) = (parts.next(), parts.next(), parts.next()) else { return false };
        let repo = format!("{owner}/{repo}");
        rest.strip_prefix("releases/download/").is_some_and(|r| !r.is_empty()) && self.repo.eq_ignore_ascii_case(&repo)
    }
}

impl UpdateSource for GitHubReleases {
    fn releases(&self) -> ForgeFuture<'_, Vec<GhRelease>> {
        Box::pin(async move {
            self.http.get(&format!("/repos/{}/releases?per_page={PER_PAGE}", self.repo)).await?.json(self.http.host())
        })
    }

    fn fetch<'a>(&'a self, url: &'a str) -> ForgeFuture<'a, Vec<u8>> {
        Box::pin(async move { self.http.fetch_within(url, &|u: &str| self.allowed(u), MAX_SUMS).await })
    }

    fn download<'a>(
        &'a self,
        url: &'a str,
        dest: &'a Path,
        progress: DownloadProgress,
        cancel: Arc<AtomicBool>,
    ) -> ForgeFuture<'a, u64> {
        Box::pin(async move {
            let report = move |n: u64| progress(n);
            self.http
                .download_within(
                    url,
                    &|u: &str| self.allowed(u),
                    MAX_PACKAGE,
                    DownloadTo { dest, progress: &report, cancel: &cancel },
                )
                .await
        })
    }
}

#[cfg(test)]
mod tests;
