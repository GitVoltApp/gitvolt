//! The request log (Debug → Requests) and the log line of a failed write.

#[cfg(test)]
use super::Request;
use super::{Api, Reply};
use crate::error::{GbError, GbErrorKind};
use std::path::{Path, PathBuf};
use std::time::Instant;

/// A logged request's error message, at most (bytes).
pub(super) const REQUEST_ERROR_LIMIT: usize = 2000;

/// The request's variant name only: its Debug text up to the first non-identifier character, so
/// parameters (paths, an askpass answer) never reach a log line.
#[cfg(test)]
pub(super) fn variant_name(req: &Request) -> String {
    name_in(&format!("{req:?}"))
}

pub(super) fn name_in(debug: &str) -> String {
    debug.split(|c: char| !(c.is_alphanumeric() || c == '_')).next().unwrap_or("?").to_string()
}

// --- failed writes in the log ---
/// A write request's repository id and worktree, read from its Debug text (writes name them
/// `repo: 3` and `worktree: "/abs/path"`): what a failure's message is made relative to.
pub(super) fn write_scope(debug: &str) -> (Option<u32>, Option<PathBuf>) {
    static REPO: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"\brepo: (\d+)").unwrap());
    static WORKTREE: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r#"\bworktree: (?:Some\()?"((?:[^"\\]|\\.)*)""#).unwrap());
    let repo = REPO.captures(debug).and_then(|c| c[1].parse().ok());
    let worktree = WORKTREE.captures(debug).map(|c| PathBuf::from(c[1].replace("\\\"", "\"").replace("\\\\", "\\")));
    (repo, worktree)
}

/// `message` with the absolute paths in it made relative: under a root (the worktree, the
/// repository's) `<root>/a/b` reads `a/b` and `<root>` alone `.`; the git dir reads `.git`;
/// anything else under the home folder starts with `~`. Then redacted.
pub(super) fn relative_message(message: &str, roots: &[PathBuf], git_dir: Option<&Path>) -> String {
    let mut subs: Vec<(String, &str)> = Vec::new();
    if let Some(g) = git_dir {
        subs.push((g.display().to_string(), ".git"));
    }
    subs.extend(roots.iter().map(|r| (r.display().to_string(), ".")));
    if let Some(home) = dirs::home_dir() {
        subs.push((home.display().to_string(), "~"));
    }
    // Longest first: the git dir inside the worktree is `.git`, not `./.git`.
    subs.retain(|(from, _)| from.len() > 1);
    subs.sort_by_key(|(from, _)| std::cmp::Reverse(from.len()));
    let mut out = message.to_string();
    for (from, to) in subs {
        let mut next = String::with_capacity(out.len());
        let mut rest = out.as_str();
        while let Some(i) = rest.find(&from) {
            next.push_str(&rest[..i]);
            let after = &rest[i + from.len()..];
            // A whole path only: `/r` isn't in `/r2`.
            let whole = after.chars().next().is_none_or(|c| !(c.is_alphanumeric() || matches!(c, '-' | '_' | '.')));
            if !whole {
                next.push_str(&from);
                rest = after;
            } else if to == "." && after.starts_with('/') {
                rest = &after[1..];
            } else {
                next.push_str(to);
                rest = after;
            }
        }
        next.push_str(rest);
        out = next;
    }
    crate::redact::redact(&out)
}

/// `CherryPick` → `cherryPick`, as the UI sends it.
pub(super) fn wire_method(variant: &str) -> String {
    let mut chars = variant.chars();
    chars.next().map(|c| c.to_lowercase().chain(chars).collect()).unwrap_or_default()
}

impl Api {
    /// One request in the request log: its method, identifying params (`params_summary`: no
    /// token, body or content), timing, outcome and the git commands it ran.
    pub(super) fn record_request(
        &self,
        variant: &str,
        debug: &str,
        started: Instant,
        started_ms: i64,
        res: &Result<Reply, GbError>,
        commands: Vec<u64>,
    ) {
        let err = res.as_ref().err();
        self.requests.push(crate::log::RequestLogEntry {
            id: self.requests.next_id(),
            method: wire_method(variant),
            params: crate::log::params_summary(debug),
            started_ms,
            duration_ms: started.elapsed().as_micros() as f64 / 1000.0,
            error: err.map(|e| e.kind),
            error_message: err.map(|e| {
                crate::log::truncate_utf8(&crate::redact::redact(&e.message), REQUEST_ERROR_LIMIT).to_string()
            }),
            commands,
        });
    }

    /// One WARN line per failed write, with the method as the UI sends it, the
    /// error's kind and its message (paths relative to the repository, redacted). A Cancel is
    /// the user's own: INFO.
    pub(super) fn log_write_failure(&self, variant: &str, debug: &str, e: &GbError) {
        let (method, kind) = (wire_method(variant), format!("{:?}", e.kind));
        let (repo, worktree) = write_scope(debug);
        let handle = repo.and_then(|id| self.handle(id).ok());
        let roots: Vec<PathBuf> = worktree.into_iter().chain(handle.as_ref().map(|h| h.workdir.clone())).collect();
        let message = relative_message(
            crate::log::truncate_utf8(&e.message, crate::log::STDERR_LOG_LIMIT),
            &roots,
            handle.as_ref().map(|h| h.common_dir.as_path()),
        );
        if e.kind == GbErrorKind::Cancelled {
            tracing::info!(target: "gitvolt_core::write", method = %method, kind = %kind, "write cancelled: {message}");
        } else {
            tracing::warn!(target: "gitvolt_core::write", method = %method, kind = %kind, "write failed: {message}");
        }
    }
}
