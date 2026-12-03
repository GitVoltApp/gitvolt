//! Deciding each unit from a preset's rules, its picks and the session's expansions.

use crate::payload::DecidedBy;
use crate::presets::{Author, BranchUnit, Decision, Facts, Matcher, PresetAction, UnitFacts, name_matches};
use crate::view::{ViewSpec, branch_key};

/// One decision per unit. The trunk shows; then an expansion this session shows; then a pick of
/// the branch shows or hides; then the pick of its nearest folder (`deployed-commit/`); then the
/// first matching rule decides; then Everything else. A unit checked out
/// in any worktree that a rule or Everything else would hide shows instead (it may still
/// collapse); one hidden by hand hides, unless it's the tab's own worktree's. `rule` is the first
/// rule that matches whatever decided, for the settings page's counts.
pub(crate) fn decide(spec: &ViewSpec, units: &[BranchUnit], facts: &Facts) -> Vec<Decision> {
    units
        .iter()
        .zip(&facts.units)
        .map(|(unit, f)| {
            let rule = spec.rules.iter().position(|r| matches(&r.matcher, unit, f, spec.now)).map(|i| i as u16);
            let (action, by) = if f.trunk {
                (PresetAction::Show, DecidedBy::Trunk)
            } else if spec.expanded.iter().any(|k| branch_key(k).is_some_and(|(name, _)| name == unit.name)) {
                (PresetAction::Show, DecidedBy::Expanded)
            } else if spec.picks.shown.contains(&unit.name) {
                (PresetAction::Show, DecidedBy::Picked)
            } else if spec.picks.hidden.contains(&unit.name) {
                (PresetAction::Hide, DecidedBy::Picked)
            } else if let Some(action) = folder_pick(&spec.picks.shown, &spec.picks.hidden, &unit.name) {
                (action, DecidedBy::Picked)
            } else if let Some(index) = rule {
                (spec.rules[index as usize].action, DecidedBy::Rule { index })
            } else {
                (spec.otherwise, DecidedBy::Otherwise)
            };
            let kept = f.open || (f.checked_out && by != DecidedBy::Picked);
            let (action, by) = if action == PresetAction::Hide && kept {
                (PresetAction::Show, DecidedBy::CheckedOut)
            } else {
                (action, by)
            };
            Decision { action, by, rule }
        })
        .collect()
}

/// Whether hand picks hide tag `name`, as they would a branch: an expansion this session
/// (`"tag:<name>"`) shows it; then its own pick decides; then its nearest folder's (`archive/`).
/// No rule decides a tag, and nothing keeps one: on the trunk or a checked-out commit, only its
/// chip goes.
pub(crate) fn tag_hidden(spec: &ViewSpec, name: &str) -> bool {
    let picks = &spec.picks;
    if spec.expanded.iter().any(|k| k.strip_prefix("tag:") == Some(name)) || picks.shown_tags.iter().any(|t| t == name)
    {
        false
    } else {
        picks.hidden_tags.iter().any(|t| t == name)
            || folder_pick(&picks.shown_tags, &picks.hidden_tags, name) == Some(PresetAction::Hide)
    }
}

/// The pick of `name`'s nearest folder that has one: a folder pick names a prefix with its
/// trailing slash, which no branch or tag name has, and covers the ones created under it later.
fn folder_pick(shown: &[String], hidden: &[String], name: &str) -> Option<PresetAction> {
    name.rmatch_indices('/').find_map(|(i, _)| {
        let folder = &name[..=i];
        if shown.iter().any(|p| p == folder) {
            Some(PresetAction::Show)
        } else {
            hidden.iter().any(|p| p == folder).then_some(PresetAction::Hide)
        }
    })
}

fn matches(matcher: &Matcher, unit: &BranchUnit, f: &UnitFacts, now: i64) -> bool {
    match matcher {
        Matcher::Trunk => f.trunk,
        Matcher::CheckedOut => f.checked_out,
        Matcher::CommitsBy { author: Author::Me } => f.mine,
        Matcher::CommitsBy { author: Author::Person { who } } => f.authors.contains(&who.trim().to_lowercase()),
        Matcher::NameMatches { patterns } => name_matches(patterns, unit),
        Matcher::Remote => !f.local,
        Matcher::Local => f.local,
        // A tip outside the window is older than any N days.
        Matcher::OlderThan { days } => f.tip_time.is_none_or(|t| now - t > i64::from(*days) * 86_400),
        Matcher::MergedIntoTrunk => f.merged,
    }
}

#[cfg(test)]
mod tests;
