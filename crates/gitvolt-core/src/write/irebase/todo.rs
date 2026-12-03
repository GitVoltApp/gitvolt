//! The interactive rebase's todo, built from the editor's plan. Pure: no git and no
//! files. The intent writes `Todo::files` and the todo into the session directory.

use super::types::{ChipAt, ChipPlan, RebaseRowAction as A};
use crate::error::{GbError, GbErrorKind};
use crate::write::names::branch_name_error;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// One row as the intent hands it over: the request's row, plus what the commit says.
#[derive(Debug, Clone)]
pub(crate) struct PlannedRow {
    pub oid: String,
    pub action: A,
    pub message: Option<String>,
    /// The commit's own message (`%B`).
    pub original: String,
    /// The commit's `%ae %at %s`. The reword script checks HEAD against it.
    pub guard: String,
}

#[derive(Debug, Clone)]
pub(crate) struct TodoPlan {
    /// The rebased branch (short): git moves it itself, so its chip gets no line.
    pub branch: String,
    /// The base's oid: a chip there gets its `update-ref` before the first pick.
    pub base: String,
    /// Newest first, as the editor shows them.
    pub rows: Vec<PlannedRow>,
    pub chips: Vec<ChipPlan>,
    /// Every local branch's tip (short → oid).
    pub tips: BTreeMap<String, String>,
    /// Branches that can't move (short → why).
    pub locked: BTreeMap<String, String>,
    /// The session directory the message files and scripts go in.
    pub dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Todo {
    /// `git-rebase-todo`, verbatim.
    pub text: String,
    /// Written before git runs: (path, contents).
    pub files: Vec<(PathBuf, String)>,
    /// Edit rows' new messages: original oid → message file, applied at that stop.
    pub edit_messages: BTreeMap<String, PathBuf>,
    /// Branches (short) git moves or creates with `update-ref` lines, in todo order.
    pub update_refs: Vec<String>,
    /// Branches (short) deleted once the rebase completes.
    pub deletes: Vec<String>,
}

fn invalid(m: impl Into<String>) -> GbError {
    GbError::new(GbErrorKind::InvalidInput, m)
}

fn short(oid: &str) -> &str {
    // Chip oids come over IPC unvalidated: never slice inside a char.
    oid.get(..7).unwrap_or(oid)
}

fn subject(message: &str) -> &str {
    message.lines().next().unwrap_or("").trim()
}

fn norm(m: &str) -> String {
    m.replace("\r\n", "\n").trim_end().to_string()
}

/// `'…'` for sh: each `'` inside becomes `'\''`.
pub(crate) fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// A squash group's default message: the messages, oldest first, separated by blank lines.
/// The UI's `mergedMessage` is the same function.
pub(crate) fn merged(messages: &[&str]) -> String {
    let parts: Vec<String> = messages.iter().map(|m| norm(m)).filter(|m| !m.is_empty()).collect();
    format!("{}\n", parts.join("\n\n"))
}

/// The reword's exec script: the amend runs only while HEAD is still the target. A
/// Skip at the target leaves HEAD on the commit before it, which keeps its message.
fn reword_script(oid: &str, guard: &str, msg: &Path) -> String {
    format!(
        "#!/bin/sh\n# GitVolt: the new message of {short} (interactive rebase)\n[ \"$(git log -1 --no-show-signature --format='%ae %at %s')\" = {guard} ] || exit 0\nexec git commit -q --amend --only --allow-empty -F {msg}\n",
        short = short(oid),
        guard = sh_quote(guard),
        msg = sh_quote(&crate::platform::fs::to_git_path(msg)),
    )
}

/// The rows from one target up to the next: the target, then the rows that fold into it.
struct Group {
    target: usize,
    folded: Vec<usize>,
}

/// The `update-ref` lines at one point of the todo (`None`: before the first pick), by name.
fn refs_at(
    at: &BTreeMap<Option<usize>, Vec<String>>,
    place: Option<usize>,
    text: &mut String,
    update_refs: &mut Vec<String>,
) {
    let mut names = at.get(&place).cloned().unwrap_or_default();
    names.sort();
    for b in names {
        text.push_str(&format!("update-ref refs/heads/{b}\n"));
        update_refs.push(b);
    }
}

fn dropped(r: &PlannedRow) -> String {
    format!("# dropped {} {}\n", r.oid, subject(&r.original))
}

pub(crate) fn build(plan: &TodoPlan) -> Result<Todo, GbError> {
    let mut seen = HashSet::new();
    for r in &plan.rows {
        if !seen.insert(r.oid.as_str()) {
            return Err(invalid(format!("{} is in the plan twice", short(&r.oid))));
        }
    }
    let replay: Vec<&PlannedRow> = plan.rows.iter().rev().collect();
    let mut groups: Vec<Group> = Vec::new();
    // Each row's group, for the chips (None: before the first pick).
    let mut owner: HashMap<&str, Option<usize>> = HashMap::new();
    for (i, r) in replay.iter().enumerate() {
        match r.action {
            A::Drop => {}
            A::Squash | A::Fixup => {
                let Some(g) = groups.last_mut() else {
                    return Err(invalid(format!(
                        "Nothing below {} {} to squash it into",
                        short(&r.oid),
                        subject(&r.original)
                    )));
                };
                let target = replay[g.target];
                if target.action == A::Edit {
                    return Err(invalid(format!(
                        "{} can't fold into {}: an Edit row stops before the commits above it fold in",
                        short(&r.oid),
                        short(&target.oid)
                    )));
                }
                g.folded.push(i);
            }
            A::Pick | A::Reword | A::Edit => groups.push(Group { target: i, folded: Vec::new() }),
        }
        owner.insert(r.oid.as_str(), groups.len().checked_sub(1));
    }

    // Chips: where each `update-ref` goes.
    let mut at: BTreeMap<Option<usize>, Vec<String>> = BTreeMap::new();
    let mut deletes = Vec::new();
    let mut named = HashSet::new();
    // Every row dropped: none, and the branch ends at the base.
    let top = groups.len().checked_sub(1);
    for c in &plan.chips {
        if !named.insert(c.branch.as_str()) {
            return Err(invalid(format!("{} has two chips", c.branch)));
        }
        let place = |oid: &str| -> Result<Option<usize>, GbError> {
            if oid == plan.base {
                return Ok(None);
            }
            owner
                .get(oid)
                .copied()
                .ok_or_else(|| invalid(format!("{}: {} isn't one of the rebased commits", c.branch, short(oid))))
        };
        // The rebased branch: git moves it to the last group's commit itself, so its chip gets no
        // line, and anywhere else is refused rather than ignored.
        if c.branch == plan.branch {
            if matches!(&c.at, ChipAt::Row(o) if place(o)? == top) {
                continue;
            }
            return Err(invalid(format!("{} is the rebased branch: it stays on the top commit", c.branch)));
        }
        let tip = plan.tips.get(&c.branch);
        // Stay: the branch stays where it is, locked or not: no line, never moved.
        if c.at == ChipAt::Stay {
            if tip.is_none() {
                return Err(invalid(format!("{} doesn't exist", c.branch)));
            }
            continue;
        }
        if let Some(why) = plan.locked.get(&c.branch) {
            if matches!(&c.at, ChipAt::Row(o) if Some(o) == tip) {
                continue;
            }
            return Err(invalid(format!("{} can't move: {why}", c.branch)));
        }
        match &c.at {
            ChipAt::Delete | ChipAt::Row(_) if tip.is_none() => {
                return Err(invalid(format!("{} doesn't exist", c.branch)));
            }
            ChipAt::Delete => deletes.push(c.branch.clone()),
            ChipAt::Row(oid) => at.entry(place(oid)?).or_default().push(c.branch.clone()),
            ChipAt::New(_) if tip.is_some() => return Err(invalid(format!("{} already exists", c.branch))),
            ChipAt::New(oid) => {
                if branch_name_error(&c.branch).is_some() {
                    return Err(invalid(format!("\"{}\" isn't a valid branch name", c.branch)));
                }
                at.entry(place(oid)?).or_default().push(c.branch.clone());
            }
            ChipAt::Stay => {} // handled above
        }
    }

    let mut text = format!("# GitVolt: interactive rebase of {} ({} commits)\n", plan.branch, plan.rows.len());
    let mut files = Vec::new();
    let mut edit_messages = BTreeMap::new();
    let mut update_refs = Vec::new();
    let mut n = 0usize;
    for r in &replay[..groups.first().map_or(replay.len(), |g| g.target)] {
        text.push_str(&dropped(r));
    }
    refs_at(&at, None, &mut text, &mut update_refs);
    // Every row dropped: a todo of comments alone is git's "nothing to do", which stops the
    // rebase before it moves anything. `noop` checks the base out and ends the branch there.
    if groups.is_empty() {
        text.push_str("noop\n");
    }
    for (k, g) in groups.iter().enumerate() {
        let t = replay[g.target];
        let verb = if t.action == A::Edit { "edit" } else { "pick" };
        text.push_str(&format!("{verb} {} {}\n", t.oid, subject(&t.original)));
        // The rows up to the next target: this group's folds, and the drops among them. A chip on
        // one of those drops lands after this group's lines: it "moves down".
        let end = groups.get(k + 1).map_or(replay.len(), |next| next.target);
        for r in &replay[g.target + 1..end] {
            match r.action {
                A::Drop => text.push_str(&dropped(r)),
                _ => text.push_str(&format!("fixup {} {}\n", r.oid, subject(&r.original))),
            }
        }
        let mut messages: Vec<&str> = vec![t.original.as_str()];
        messages.extend(
            g.folded
                .iter()
                .map(|&i| replay[i])
                .filter(|r| r.action == A::Squash)
                .map(|r| r.message.as_deref().unwrap_or(&r.original)),
        );
        let wanted = match &t.message {
            Some(m) => Some(m.clone()),
            None if messages.len() > 1 => Some(merged(&messages)),
            None => None,
        };
        if let Some(m) = wanted.filter(|m| norm(m) != norm(&t.original)) {
            if m.trim().is_empty() {
                return Err(invalid(format!("Write a message for {}", short(&t.oid))));
            }
            n += 1;
            let msg = plan.dir.join(format!("{n}.msg"));
            files.push((msg.clone(), format!("{}\n", norm(&m))));
            if t.action == A::Edit {
                edit_messages.insert(t.oid.clone(), msg);
            } else {
                let script = plan.dir.join(format!("{n}.sh"));
                files.push((script.clone(), reword_script(&t.oid, &t.guard, &msg)));
                text.push_str(&format!("exec sh {}\n", sh_quote(&crate::platform::fs::to_git_path(&script))));
            }
        }
        refs_at(&at, Some(k), &mut text, &mut update_refs);
    }
    Ok(Todo { text, files, edit_messages, update_refs, deletes })
}

#[cfg(test)]
mod tests;
