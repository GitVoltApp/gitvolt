//! What the toolbar's buttons say: Fetch/Pull's mode, Push's label and force, Undo's, and the moved refs.

use super::branches::LocalBranch;
use super::commits_word;
use gitvolt_core::journal::JournalState;
use serde_json::Value;

/// What a toolbar button says now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ButtonView {
    pub(crate) label: String,
    pub(crate) tooltip: String,
    pub(crate) disabled: bool,
}

/// Fetch All, or one of the Pull modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SyncMode {
    FetchAll,
    FfOrMerge,
    FfOnly,
    Rebase,
}

impl SyncMode {
    pub(crate) fn key(self) -> &'static str {
        match self {
            SyncMode::FetchAll => "fetchAll",
            SyncMode::FfOrMerge => "pullFfOrMerge",
            SyncMode::FfOnly => "pullFfOnly",
            SyncMode::Rebase => "pullRebase",
        }
    }

    pub(crate) fn of(key: &str) -> Self {
        match key {
            "pullFfOrMerge" => SyncMode::FfOrMerge,
            "pullFfOnly" => SyncMode::FfOnly,
            "pullRebase" => SyncMode::Rebase,
            _ => SyncMode::FetchAll,
        }
    }

    pub(crate) fn pull_mode(self) -> &'static str {
        match self {
            SyncMode::FfOnly => "ffOnly",
            SyncMode::Rebase => "rebase",
            _ => "ffOrMerge",
        }
    }

    fn text(self) -> &'static str {
        match self {
            SyncMode::FfOrMerge => "fast-forward if possible",
            SyncMode::FfOnly => "fast-forward only",
            SyncMode::Rebase => "rebase",
            SyncMode::FetchAll => "",
        }
    }
}

pub(crate) fn sync_view(mode: SyncMode, b: Option<&LocalBranch>, head: Option<&str>) -> ButtonView {
    let pull = |tooltip: String, disabled| ButtonView { label: "Pull".into(), tooltip, disabled };
    if mode == SyncMode::FetchAll {
        return ButtonView { label: "Fetch".into(), tooltip: "Fetch every remote".into(), disabled: false };
    }
    let (Some(b), Some(_)) = (b, head) else { return pull("HEAD is detached".into(), true) };
    let Some(up) = b.upstream_short() else {
        return pull(format!("{} has no upstream; set one from Push ▾", b.name), true);
    };
    pull(format!("Pull {up} into {} ({})", b.name, mode.text()), false)
}

pub(crate) fn rewrote_since_push(b: &LocalBranch) -> Option<&'static str> {
    let kind = b.rewritten.as_ref().filter(|_| b.push_target.is_some() && b.push_behind.unwrap_or(0) > 0)?;
    Some(if kind.0 == "rebase" { "rebased" } else { "amended" })
}

pub(super) fn push_label(b: &LocalBranch) -> String {
    if let Some(rewrote) = rewrote_since_push(b) {
        let n = b.push_behind.unwrap_or(0);
        return format!(
            "Push (force with lease: {rewrote}, replaces {n} {} on {})",
            if n == 1 { "commit" } else { "commits" },
            b.rewritten.as_ref().map_or("", |r| r.1.as_str())
        );
    }
    match &b.push_target {
        Some(t) => format!("Push {} to {t}", b.name),
        None => format!("Push {} to a remote and track it", b.name),
    }
}

pub(crate) fn push_view(b: Option<&LocalBranch>, head: Option<&str>, remote: &str) -> (String, bool) {
    if head.is_none() {
        return ("HEAD is detached".into(), true);
    }
    match b {
        None => ("Push the current branch".into(), true),
        Some(b) if b.push_target.is_some() => (push_label(b), false),
        Some(b) => (format!("Push {} to {remote} and track it", b.name), false),
    }
}

/// Nothing to push (the menu hides Push): it pushes to its upstream, which has every commit it has.
pub(crate) fn nothing_to_push(b: &LocalBranch) -> bool {
    b.push_target.is_some()
        && b.upstream_short() == b.push_target
        && !b.gone
        && b.ahead == 0
        && rewrote_since_push(b).is_none()
}

pub(super) fn force_text(b: &LocalBranch) -> String {
    let n = b.push_behind.unwrap_or(0);
    let target = b.push_target.as_deref().unwrap_or_default();
    if n == 0 {
        return format!("It may replace commits on the server that aren't in {}. A push can't be undone.", b.name);
    }
    let what = if n == 1 {
        format!("1 commit on {target} that isn't in {}", b.name)
    } else {
        format!("{n} commits on {target} that aren't in {}", b.name)
    };
    format!("It replaces {what}. A push can't be undone.")
}

pub(super) fn force_arm(target: &str, behind: Option<u32>) -> String {
    match behind.unwrap_or(0) {
        0 => format!("Click again to force push to {target}"),
        n => format!("Click again to force push: replaces {n} {}", if n == 1 { "commit" } else { "commits" }),
    }
}

/// Undo or Redo's button.
pub(crate) fn undo_view(s: Option<&JournalState>, undo: bool, key: &str) -> (String, bool) {
    let (top, blocked) = match s {
        Some(s) if undo => (s.undo.as_ref(), s.undo_blocked.as_ref()),
        Some(s) => (s.redo.as_ref(), s.redo_blocked.as_ref()),
        None => (None, None),
    };
    if let Some(why) = blocked {
        return (why.clone(), true);
    }
    match top {
        Some(t) => (format!("{} {} ({key})", if undo { "Undo" } else { "Redo" }, t.label), false),
        None => ((if undo { "Nothing to undo" } else { "Nothing to redo" }).to_string(), true),
    }
}

/// Undo's prompt when refs moved: what moved since, and what undoing it does.
pub(super) fn moved_text(label: &str, refs: &[Value]) -> String {
    let is_ref = |v: Option<&str>| v.is_some_and(|s| s.starts_with("refs/"));
    let short_ref = |n: &str| {
        n.trim_start_matches("refs/heads/")
            .trim_start_matches("refs/remotes/")
            .trim_start_matches("refs/tags/")
            .to_string()
    };
    let short = |v: Option<&str>| match v {
        None => "nothing".to_string(),
        Some(s) if s.starts_with("refs/") => short_ref(s),
        Some(s) => s.chars().take(7).collect(),
    };
    refs.iter()
        .map(|r| {
            let name = r["name"].as_str().unwrap_or_default();
            let actual = r["actual"].as_str();
            let target = r["target"].as_str();
            let where_ = match actual {
                None => "it's gone".to_string(),
                Some(_) => format!("it's {} {}", if is_ref(actual) { "on" } else { "at" }, short(actual)),
            };
            let to = if r["stays"].as_bool() == Some(true) {
                format!("leaves {} there and restores the files over it", short_ref(name))
            } else if target.is_some() {
                format!("moves it to {}", short(target))
            } else {
                "deletes it".to_string()
            };
            let dropped = r["dropped"].as_u64().unwrap_or(0);
            let drops = if dropped > 0 {
                format!(" and drops the {} made since", commits_word(dropped))
            } else {
                String::new()
            };
            format!(
                "{} moved since {label} ({where_}, not {}). Undoing {to}{drops}.",
                short_ref(name),
                short(r["expected"].as_str())
            )
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// A row's tooltip's "touched": "a.txt, src/b.ts and 3 more".
pub(super) fn touched_text(touched: &[String]) -> String {
    let shown = touched.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
    if touched.len() > 3 { format!("{shown} and {} more", touched.len() - 3) } else { shown }
}
