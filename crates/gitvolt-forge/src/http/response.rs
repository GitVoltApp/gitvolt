//! Reading an answer: its rate-limit and `Link` headers, and the forge's own words in an error.

use super::{DEFAULT_LIMIT_WAIT_SECS, MAX_LIMIT_WAIT_SECS, REFUSED};
use crate::time::retry_after_secs;
use gitvolt_core::error::{ErrorDetail, GbError, GbErrorKind};
use gitvolt_core::redact::redact;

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
    (h.remaining == Some(0))
        .then_some(h.reset_at?)
        .filter(|r| *r > now)
        .map(|r| r.min(now.saturating_add(MAX_LIMIT_WAIT_SECS)))
}

/// Until when a response means "rate limited": a 429 always; a 403 only with the limit spent
/// (GitHub's primary limit) or a `Retry-After` (its secondary limits).
pub fn limited_until(status: u16, h: &RateHeaders, now: i64) -> Option<i64> {
    let limited = status == 429 || (status == 403 && (h.remaining == Some(0) || h.retry_after_secs.is_some()));
    if !limited {
        return None;
    }
    let wait = h
        .retry_after_secs
        .map(|s| s.clamp(1, MAX_LIMIT_WAIT_SECS))
        .or(h.reset_at.filter(|r| *r > now).map(|r| r.saturating_sub(now).min(MAX_LIMIT_WAIT_SECS)))
        .unwrap_or(DEFAULT_LIMIT_WAIT_SECS);
    Some(now.saturating_add(wait))
}

pub fn rate_limited_error(host: &str, until: i64, now: i64) -> GbError {
    let mins = (until.saturating_sub(now).clamp(1, MAX_LIMIT_WAIT_SECS) + 59) / 60;
    GbError::new(GbErrorKind::RateLimited, format!("{host} rate limit reached: try again in {mins} min"))
        .with_detail(ErrorDetail::RateLimited { until })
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

/// The forge's own words from an error body (`error_description`, `message`, `error`),
/// redacted and cut to 200 characters.
pub fn body_message(body: &[u8]) -> Option<String> {
    let v: serde_json::Value = serde_json::from_slice(body).ok()?;
    let said = ["error_description", "message", "error"].iter().find_map(|k| match &v[*k] {
        serde_json::Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
        // --- GitLab's validation messages come as a list of strings ---
        serde_json::Value::Array(a) if a.iter().all(|x| x.is_string()) => {
            let parts: Vec<&str> =
                a.iter().filter_map(|x| x.as_str()).map(str::trim).filter(|x| !x.is_empty()).collect();
            if parts.is_empty() { None } else { Some(parts.join("; ")) }
        }
        serde_json::Value::Null => None,
        other if !other.is_string() => Some(other.to_string()),
        _ => None,
    })?;
    // --- GitHub's "Validation Failed" says what failed in `errors[].message`, or in
    // `errors[]` itself as plain strings ("User can only have one pending review per pull request") ---
    let detail: Vec<&str> = v["errors"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|e| e.as_str().or_else(|| e["message"].as_str()))
                .map(str::trim)
                .filter(|m| !m.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let said = if detail.is_empty() { said } else { format!("{said}: {}", detail.join("; ")) };
    Some(redact(&said).chars().take(200).collect())
}

pub fn status_error(host: &str, status: u16, body: &[u8]) -> GbError {
    let said = body_message(body);
    match status {
        401 => GbError::new(
            GbErrorKind::AuthFailed,
            format!("{host} rejected the token: replace it in Settings › Accounts."),
        ),
        403 => GbError::new(
            GbErrorKind::AuthFailed,
            format!("{host}{REFUSED}{}", said.unwrap_or_else(|| "the token isn't allowed to do this".into())),
        ),
        404 => GbError::new(GbErrorKind::NotFound, format!("Not found on {host}")),
        409 | 422 => GbError::new(
            GbErrorKind::InvalidInput,
            format!("{host}: {}", said.unwrap_or_else(|| format!("HTTP {status}"))),
        ),
        _ => GbError::other(format!(
            "{host} answered HTTP {status}{}",
            said.map(|m| format!(": {m}")).unwrap_or_default()
        )),
    }
}
