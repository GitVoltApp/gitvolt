//! Settings › Network, per profile: what GitVolt's own HTTPS (forge APIs, avatars, update checks,
//! downloads) trusts, and which proxy it goes through. `gitvolt-forge` builds its clients from
//! `active()`, and builds them again once its generation moves (a setting changed, another profile).
//!
//! git's own network (push, pull and fetch through the git CLI) keeps git's config: this only
//! reads it (`git_network`), to show it.

use crate::error::GbError;
use crate::git::{GitCli, GitInvocation};
use crate::redact::{Secret, redact};
use crate::settings::Profile;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use ts_rs::TS;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum ProxyMode {
    /// `ALL_PROXY`, `HTTPS_PROXY`, `HTTP_PROXY` (the first set, either case) and `NO_PROXY`.
    #[default]
    Environment,
    None,
    Manual,
}

/// The proxy schemes ureq speaks.
pub const PROXY_SCHEMES: [&str; 6] = ["http", "https", "socks4", "socks4a", "socks5", "socks5h"];
/// What `ProxyMode::Environment` reads, in ureq's order: the first one set wins.
pub const PROXY_VARS: [&str; 6] = ["ALL_PROXY", "all_proxy", "HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProxySetting {
    Environment,
    None,
    Manual { url: String, bypass: Vec<String> },
}

/// A profile's network settings, as the clients use them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkSettings {
    pub system_certificates: bool,
    pub extra_ca_file: Option<PathBuf>,
    pub proxy: ProxySetting,
}

impl Default for NetworkSettings {
    fn default() -> Self {
        Self::of(&Profile::default())
    }
}

impl NetworkSettings {
    pub fn of(p: &Profile) -> Self {
        let extra = p.extra_ca_file.as_deref().map(str::trim).filter(|f| !f.is_empty());
        Self {
            system_certificates: p.system_certificates,
            extra_ca_file: extra.map(PathBuf::from),
            proxy: match p.proxy_mode {
                ProxyMode::Environment => ProxySetting::Environment,
                ProxyMode::None => ProxySetting::None,
                ProxyMode::Manual => ProxySetting::Manual {
                    url: p.proxy_url.as_deref().unwrap_or_default().trim().to_string(),
                    bypass: bypass_list(p.proxy_bypass.as_deref().unwrap_or_default()),
                },
            },
        }
    }
}

/// `NO_PROXY`'s form: comma-separated (spaces too), empty entries dropped.
pub fn bypass_list(s: &str) -> Vec<String> {
    s.split([',', ' ']).map(str::trim).filter(|h| !h.is_empty()).map(str::to_string).collect()
}

/// What's wrong with a bypass list's entry, if anything. ureq takes `10.` and `git*` as prefixes
/// and `*example.com` as a bare suffix, so they'd match other hosts (`10.evil.example`,
/// `evil-example.com`): only the forms below are used.
pub fn bypass_problem(entries: &[String]) -> Option<String> {
    entries.iter().find(|e| !bypass_entry_ok(e)).map(|e| {
        format!(
            "GitVolt can't use \"{e}\" in No proxy for: use a host or IP address (git.example.com, 10.0.0.5), .example.com for its subdomains, or * for all"
        )
    })
}

/// A host or an IP address, `.domain` (or `*.domain`) for its subdomains, or `*`.
pub fn bypass_entry_ok(entry: &str) -> bool {
    if entry == "*" {
        return true;
    }
    let e = entry.strip_prefix('*').filter(|e| e.starts_with('.')).unwrap_or(entry);
    let name = e.strip_prefix('.').unwrap_or(e);
    !name.is_empty() && !name.starts_with('.') && !name.ends_with('.') && !name.contains(['*', '/'])
}

/// What the clients of this process use: the active profile's settings and the manual proxy's password.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActiveNetwork {
    pub settings: NetworkSettings,
    pub proxy_password: Option<Secret>,
}

static ACTIVE: Mutex<Option<Arc<ActiveNetwork>>> = Mutex::new(None);
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// Makes `n` what every client uses from its next request on. The same settings again change nothing.
pub fn set_active(n: ActiveNetwork) {
    let mut active = ACTIVE.lock().expect("network settings poisoned");
    if active.as_deref() != Some(&n) {
        *active = Some(Arc::new(n));
        GENERATION.fetch_add(1, Ordering::SeqCst);
    }
}

/// The settings in use and their generation (it moves with each change).
pub fn active() -> (u64, Arc<ActiveNetwork>) {
    let active = ACTIVE.lock().expect("network settings poisoned");
    (GENERATION.load(Ordering::SeqCst), active.clone().unwrap_or_default())
}

/// The user info of what follows a URL's `://`, and the rest from the host on. It ends at the
/// last `@`: a typed password may hold `/`, `?` or `#`, which a URL's user info can't, and it
/// mustn't be taken for the path (and kept, saved in the profile).
fn userinfo_of(rest: &str) -> Option<(&str, &str)> {
    rest.rsplit_once('@')
}

/// A URL's password taken out: `http://ada:secret@proxy.example.com` is
/// `http://ada@proxy.example.com` and `secret`. A URL without one comes back as it is.
pub fn split_password(url: &str) -> (String, Option<String>) {
    let Some((scheme, rest)) = url.split_once("://") else { return (url.to_string(), None) };
    let Some((userinfo, host)) = userinfo_of(rest) else { return (url.to_string(), None) };
    let Some((user, password)) = userinfo.split_once(':') else { return (url.to_string(), None) };
    let user = if user.is_empty() { String::new() } else { format!("{user}@") };
    (format!("{scheme}://{user}{host}"), Some(password.to_string()))
}

/// What's wrong with a manual proxy's URL, if anything.
pub fn proxy_url_problem(url: &str) -> Option<String> {
    let url = url.trim();
    if url.is_empty() {
        return Some("Enter the proxy's URL, like http://proxy.example.com:3128".into());
    }
    let (scheme, rest) = url.split_once("://").unwrap_or(("http", url));
    if !PROXY_SCHEMES.contains(&scheme.to_ascii_lowercase().as_str()) {
        return Some(format!("GitVolt can't use a {scheme} proxy: use http, https, socks4, socks5 or socks5h"));
    }
    let after = userinfo_of(rest).map_or(rest, |(_, h)| h);
    let host = after.split(['/', '?', '#']).next().unwrap_or_default();
    let (name, port) = match host.rsplit_once(':').filter(|(_, p)| !p.contains(']')) {
        Some((n, p)) => (n, Some(p)),
        None => (host, None),
    };
    if name.is_empty() || name.contains(char::is_whitespace) || port.is_some_and(|p| p.parse::<u16>().is_err()) {
        return Some(format!(
            "{} isn't a proxy URL: it needs a host, like http://proxy.example.com:3128",
            hide_userinfo(url)
        ));
    }
    None
}

/// What a proxy password can't hold: ureq sends the URL's userinfo as it is, so these would end it.
pub fn proxy_password_problem(password: &str) -> Option<String> {
    password
        .contains(['@', '/', '?', '#', '%', ' '])
        .then(|| "GitVolt can't send a proxy password with @, /, ?, #, % or a space in it".into())
}

/// The proxy the environment names (`PROXY_VARS`, `get` reads a variable), as `VAR: value`, its
/// userinfo hidden.
pub fn environment_proxy(get: impl Fn(&str) -> Option<String>) -> Option<String> {
    PROXY_VARS
        .iter()
        .find_map(|v| get(v).filter(|x| !x.trim().is_empty()).map(|x| format!("{v}: {}", hide_userinfo(x.trim()))))
}

/// A proxy URL with any userinfo shown as `***` (a lone user name in a proxy URL is as private).
fn hide_userinfo(url: &str) -> String {
    let (scheme, rest) = url.split_once("://").map_or(("", url), |(s, r)| (s, r));
    let shown = match userinfo_of(rest) {
        Some((_, host)) => format!("***@{host}"),
        None => rest.to_string(),
    };
    if scheme.is_empty() { shown } else { format!("{scheme}://{shown}") }
}

/// The certificates in a PEM file, each as DER. The error says what's wrong with it: the
/// settings page and every request that needs them show it.
pub fn read_extra_ca(path: &Path) -> Result<Vec<Vec<u8>>, String> {
    use base64::Engine;
    let shown = path.display();
    let text = std::fs::read(path).map_err(|e| format!("Couldn't read the extra CA certificates in {shown}: {e}"))?;
    let text = String::from_utf8_lossy(&text);
    let mut certs = Vec::new();
    let mut lines = text.lines().map(str::trim);
    while let Some(line) = lines.next() {
        if line != "-----BEGIN CERTIFICATE-----" {
            continue;
        }
        let mut b64 = String::new();
        loop {
            match lines.next() {
                Some("-----END CERTIFICATE-----") => break,
                Some(l) => b64.push_str(l),
                None => return Err(format!("{shown} isn't a valid PEM file: a certificate has no END line")),
            }
        }
        let der = base64::engine::general_purpose::STANDARD
            .decode(b64.as_bytes())
            .map_err(|_| format!("{shown} isn't a valid PEM file: a certificate isn't base64"))?;
        // A certificate is a DER SEQUENCE.
        if der.first() != Some(&0x30) || der.len() < 64 {
            return Err(format!("{shown} isn't a valid PEM file: a block isn't a certificate"));
        }
        certs.push(der);
    }
    if certs.is_empty() {
        return Err(format!("{shown} has no certificate (a PEM file's -----BEGIN CERTIFICATE----- blocks)"));
    }
    Ok(certs)
}

/// One of git's own network settings, read-only (Settings › Network).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GitConfigValue {
    pub key: String,
    /// `None`: not set. A URL's userinfo is hidden.
    pub value: Option<String>,
}

/// What Settings › Network shows besides the settings: their problems, the environment's proxy,
/// and git's own network config.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct NetworkStatus {
    /// The extra CA file's problem, as requests report it.
    pub extra_ca_error: Option<String>,
    /// How many certificates it has, once read.
    pub extra_ca_count: Option<u32>,
    /// The manual proxy's problem.
    pub proxy_error: Option<String>,
    /// A manual bypass list's problem (`bypass_problem`).
    pub bypass_error: Option<String>,
    /// The proxy the environment names (`VAR: url`), whatever the mode.
    pub environment_proxy: Option<String>,
    /// `http.proxy`, `http.sslCAInfo`, and on Windows `http.sslBackend`.
    pub git: Vec<GitConfigValue>,
}

/// The keys `git_network` reads.
pub fn git_keys() -> Vec<&'static str> {
    let mut keys = vec!["http.proxy", "http.sslCAInfo"];
    if cfg!(windows) {
        keys.push("http.sslBackend");
    }
    keys
}

/// The settings' problems and the environment's proxy (`get` reads a variable), without git's.
pub fn check(p: &Profile, get: impl Fn(&str) -> Option<String>) -> NetworkStatus {
    let s = NetworkSettings::of(p);
    let ca = s.extra_ca_file.as_deref().map(read_extra_ca);
    NetworkStatus {
        extra_ca_error: ca.as_ref().and_then(|r| r.as_ref().err().cloned()),
        extra_ca_count: ca.as_ref().and_then(|r| r.as_ref().ok()).map(|c| c.len() as u32),
        proxy_error: match &s.proxy {
            ProxySetting::Manual { url, .. } => proxy_url_problem(url),
            _ => None,
        },
        bypass_error: match &s.proxy {
            ProxySetting::Manual { bypass, .. } => bypass_problem(bypass),
            _ => None,
        },
        environment_proxy: environment_proxy(get),
        git: Vec::new(),
    }
}

/// git's own `http.*` network settings where it would read them: in `root` (a worktree), else
/// the global and system config and the profile's extra config (as `identity::git_identity`).
pub(crate) async fn git_network(cli: &GitCli, root: Option<&Path>) -> Result<Vec<GitConfigValue>, GbError> {
    let (dir, ceiling) = crate::identity::config_dir(root)?;
    let mut out = Vec::new();
    for key in git_keys() {
        let mut inv = GitInvocation::new(&dir, ["config", "--get", key]).ok_exit(1);
        if let Some(c) = &ceiling {
            inv = inv.env("GIT_CEILING_DIRECTORIES", c);
        }
        let value = cli
            .run(inv)
            .await
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|s| !s.is_empty())
            .map(|v| if key == "http.proxy" { hide_userinfo(&v) } else { redact(&v) });
        out.push(GitConfigValue { key: key.to_string(), value });
    }
    Ok(out)
}

#[cfg(test)]
mod tests;
