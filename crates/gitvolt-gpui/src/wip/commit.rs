//! The commit box's state: its button, the draft and its merge aside, the stop box, and the panel's UI state.

use super::{STAGING_BUSY, TYPE_A_MESSAGE, files_word};
use crate::app::{GitVolt, Tab};
use crate::details::Files;
use crate::theme;
use crate::ui::input::{InputEvent, TextInput};
use gpui::prelude::*;
use gpui::*;

/// The commit button: its label, why it's disabled, and whether it stages everything first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CommitView {
    pub(crate) label: String,
    pub(crate) reason: Option<String>,
    pub(crate) stage_all: bool,
}

pub(super) struct CommitState<'a> {
    pub(super) staged: usize,
    pub(super) unstaged: usize,
    pub(super) conflicted: usize,
    pub(super) amend: bool,
    pub(super) in_merge: bool,
    pub(super) summary: &'a str,
    pub(super) staging: bool,
}

/// "Resolve 2 conflicted files first".
pub(crate) fn resolve_first(n: usize) -> String {
    format!("Resolve {n} conflicted {} first", if n == 1 { "file" } else { "files" })
}

pub(super) fn commit_button(s: &CommitState) -> CommitView {
    let stage_all = !s.amend && !s.in_merge && s.staged == 0 && s.unstaged > 0;
    let action = if s.amend {
        "Amend previous commit".to_string()
    } else if s.in_merge {
        "Commit and merge".to_string()
    } else if stage_all {
        "Stage all & commit".to_string()
    } else {
        format!("Commit changes to {}", files_word(s.staged))
    };
    let empty = s.summary.trim().is_empty();
    let reason = if s.staging {
        Some(STAGING_BUSY.to_string())
    } else if s.conflicted > 0 {
        Some(resolve_first(s.conflicted))
    } else if !s.amend && !s.in_merge && s.staged == 0 && s.unstaged == 0 {
        Some("Nothing to commit".to_string())
    } else if empty {
        Some("Write a commit summary".to_string())
    } else {
        None
    };
    CommitView { label: if empty { TYPE_A_MESSAGE.to_string() } else { action }, reason, stage_all }
}

/// The WIP draft: one per worktree, shown in the WIP row's box and the commit box.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Draft {
    pub(crate) summary: String,
    pub(crate) description: String,
}

fn lf(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n")
}

impl Draft {
    /// A whole message (HEAD's) as the two fields; CRLF and a description's leading blank lines go.
    pub(crate) fn of_message(message: &str) -> Self {
        let text = lf(message);
        let text = text.trim_end_matches('\n');
        match text.split_once('\n') {
            None => Draft { summary: text.to_string(), description: String::new() },
            Some((s, rest)) => {
                let mut d = rest;
                while let Some((first, more)) = d.split_once('\n') {
                    if !first.trim().is_empty() {
                        break;
                    }
                    d = more;
                }
                Draft { summary: s.to_string(), description: d.to_string() }
            }
        }
    }

    /// The commit or stash message.
    pub(crate) fn message(&self) -> String {
        if self.description.trim().is_empty() {
            self.summary.clone()
        } else {
            format!("{}\n\n{}", self.summary, self.description)
        }
    }
}

/// What the tab keeps of its WIP panel.
/// What the box holds at a stop: git's message for it (`original`), and the user's edits.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct StopBox {
    pub(super) key: String,
    pub(super) original: Draft,
    pub(super) text: Draft,
}

impl StopBox {
    /// What Continue sends: the box's message, only when the user edited it (`continueMessage`).
    pub(crate) fn edited_message(&self) -> Option<String> {
        (self.text != self.original && !self.text.summary.trim().is_empty()).then(|| self.text.message())
    }
}

/// `CONFLICT_LABEL`: a conflicted row's short status.
pub(crate) fn conflict_label(kind: &str) -> &'static str {
    match kind {
        "bothAdded" => "added in both",
        "bothDeleted" => "deleted in both",
        "addedByUs" => "added in current",
        "addedByThem" => "added in incoming",
        "deletedByUs" => "deleted in current",
        "deletedByThem" => "deleted in incoming",
        _ => "changed in both",
    }
}

/// A stopped merge's draft, set aside: `head` the merge, `applied` what the merge wrote to the box.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct MergeAside {
    pub(super) head: String,
    pub(super) draft: Draft,
    pub(super) applied: Draft,
}

/// MERGE_MSG goes below what's typed: the summary stays, and an empty one takes its first line.
pub(super) fn with_merge_message(d: &Draft, merge_msg: &str) -> Draft {
    let text: String = lf(merge_msg).split('\n').filter(|l| !l.starts_with('#')).collect::<Vec<_>>().join("\n");
    let m = Draft::of_message(&text);
    let join = |a: &str, b: &str| [a, b].into_iter().filter(|p| !p.trim().is_empty()).collect::<Vec<_>>().join("\n\n");
    if d.summary.trim().is_empty() {
        Draft { summary: m.summary, description: join(&d.description, &m.description) }
    } else {
        Draft { summary: d.summary.clone(), description: join(&d.description, &m.message()) }
    }
}

pub(crate) struct WipUi {
    pub(super) filter_open: bool,
    pub(super) filter: Entity<TextInput>,
    pub(crate) summary: Entity<TextInput>,
    pub(crate) description: Entity<TextInput>,
    /// Amend: HEAD's message in the box, the draft put aside. Ends with a HEAD move.
    pub(crate) amend: Option<(Draft, String)>,
    /// A rebase, cherry-pick or revert stopped: its message in the box, the draft put aside.
    pub(crate) stop: Option<StopBox>,
    /// A commit for the worktree is queued or running: staging and discards wait.
    pub(crate) committing: bool,
    /// Staging writes sent and not answered: the commit button waits for them.
    pub(crate) staging: u32,
    pub(super) discarding: bool,
    /// The paths a Discard of theirs is running for: until it's answered, it can't be sent again.
    pub(super) discarding_paths: Vec<String>,
    /// `None`: not asked yet. `Some(None)`: git has no identity.
    pub(crate) identity: Option<Option<(String, String)>>,
    pub(crate) all_files: bool,
    /// View all files couldn't list the worktree's files: why, in the list (`FileList`'s alert), with Retry.
    pub(crate) all_files_error: Option<SharedString>,
    /// When Commit's write started: past 30 s the box says so.
    pub(crate) committing_since: Option<std::time::Instant>,
    /// What Abort counted when it armed: a different count disarms it.
    pub(crate) abort_armed_at: Option<String>,
    /// The label of the Discard (a row's, a folder's or Discard all) armed last: while it's still the armed one, a
    /// change to the lists disarms it (web: `useDisarmOnChange`), so the second click never discards a set its label
    /// didn't name.
    pub(crate) discard_armed: Option<SharedString>,
}

impl WipUi {
    /// Everything's being discarded, or one of these paths is (web: `discardingAny`).
    pub(super) fn discarding_any(&self, paths: &[String]) -> bool {
        self.discarding || paths.iter().any(|p| self.discarding_paths.contains(p))
    }

    pub(crate) fn new(id: u32, cx: &mut Context<GitVolt>) -> Self {
        let filter = cx.new(|cx| TextInput::new(cx).placeholder("Filter files").claim_escape().spell_check(true));
        cx.subscribe(&filter, move |this, _, e: &InputEvent, cx| match e {
            InputEvent::Changed => this.wip_filter_changed(id, cx),
            InputEvent::Escape => this.toggle_wip_filter(id, false, cx),
            _ => {}
        })
        .detach();
        let summary = cx.new(|cx| {
            TextInput::new(cx)
                .spell_check(true)
                .placeholder("Summary")
                .placeholder_color(theme::wip_input_placeholder())
                .claim_escape()
                .claim_arrows()
                .emoji_completion(crate::ui::input::EmojiPick::Glyph)
        });
        cx.subscribe(&summary, move |this, _, e: &InputEvent, cx| this.commit_field_event(id, true, e, cx)).detach();
        let description = cx.new(|cx| {
            TextInput::multiline(cx)
                .spell_check(true)
                .placeholder("Description")
                .placeholder_color(theme::wip_input_placeholder())
                .claim_escape()
                .claim_arrows()
                .emoji_completion(crate::ui::input::EmojiPick::Glyph)
        });
        cx.subscribe(&description, move |this, _, e: &InputEvent, cx| this.commit_field_event(id, false, e, cx))
            .detach();
        Self {
            filter_open: false,
            filter,
            summary,
            description,
            amend: None,
            stop: None,
            committing: false,
            staging: 0,
            discarding: false,
            discarding_paths: Vec::new(),
            identity: None,
            all_files: false,
            all_files_error: None,
            committing_since: None,
            abort_armed_at: None,
            discard_armed: None,
        }
    }
}

/// The commit button's state now: the fields' text is read through `cx`.
pub(crate) fn commit_view_of(tab: &Tab, cx: &App) -> CommitView {
    let (staged, unstaged, conflicted) = tab.files.as_ref().map_or((0, 0, 0), Files::counts);
    let summary = tab.wip.summary.read(cx).text().to_string();
    let state = tab.box_state();
    if let Some(op) = &state.box_op {
        return crate::commit_box::continue_button(op, &summary, tab.wip.description.read(cx).text());
    }
    let in_merge = state.operation.is_some_and(|o| o.is_merge());
    commit_button(&CommitState {
        staged,
        unstaged,
        conflicted,
        amend: tab.wip.amend.is_some(),
        in_merge,
        summary: &summary,
        staging: tab.wip.staging > 0,
    })
}
