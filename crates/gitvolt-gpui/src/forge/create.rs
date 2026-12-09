//! Create an MR/PR (`ui/src/forge/create`): the flyout, its prefill, its resumable drafts, and what comes back. Only Ctrl+Enter and the
//! Create button create: it's an irreversible write on a forge.

use crate::md::field::MarkdownField;
use crate::ui::input::TextInput;
use gitvolt_core::forge::create::CreateContext;
use gitvolt_core::forge::types::ForgeUser;
use gpui::*;
use std::collections::HashMap;

mod actions;
mod draft;
pub(crate) mod view;

use draft::{MrDraft, Route, create_blocked, pushed_as, source_branch_of, unpushed_count};
pub(crate) use view::create_flyout;

const NO_FORGE: &str = "No forge account for this repository's remotes: add one in Settings › Accounts";
const MAX_MR_DRAFTS: usize = 50;
const MR_DRAFT_MAX_AGE_SECS: f64 = 90. * 24. * 60. * 60.;
/// Past this, a browser or the forge may refuse the link.
const MAX_URL_LENGTH: usize = 8000;

/// A flyout's state, while it's open in its tab.
pub(crate) struct CreateUi {
    pub(super) branch: String,
    heading: String,
    pub(super) problem: Option<String>,
    choices: Vec<String>,
    route: Option<Route>,
    loaded: Option<Route>,
    good_route: Option<Route>,
    ctx: Option<CreateContext>,
    pub(super) draft: Option<MrDraft>,
    saved: bool,
    pub(super) busy: bool,
    pub(super) error: Option<String>,
    route_error: Option<String>,
    me: Option<ForgeUser>,
    colors: HashMap<String, Option<String>>,
    title: Option<Entity<TextInput>>,
    description: Option<Entity<MarkdownField>>,
    stats: Option<(u64, u64, u64)>,
    /// The counts are being read: `stats` is the last answer's.
    counting: bool,
    commits: Vec<(String, String)>,
    /// More than `MAX_WALK`: `commits` are the newest of them.
    commits_more: bool,
    commits_open: bool,
    stats_for: Option<(String, String)>,
    limits: Option<gitvolt_core::forge::types::PeopleLimits>,
    template_arm: Option<String>,
    pub(super) scroll: ScrollHandle,
    /// Which open it is: a create still going closes only the flyout it was started from.
    seq: u64,
    _keep: Vec<Subscription>,
    save_task: Option<Task<()>>,
}

thread_local! {
    static SEQ: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// What the draft and the sidebar come to.
struct CreateState {
    source_branch: String,
    on_remote: bool,
    unpushed: Option<u32>,
    push_elsewhere: bool,
    blocked: Option<String>,
}

fn create_state(t: &crate::app::Tab, ui: &CreateUi, d: &MrDraft, c: &CreateContext) -> CreateState {
    let names: Vec<String> = t.remote_groups().into_iter().map(|g| g.0).collect();
    let local = t.local_branch(&ui.branch);
    let pushed = pushed_as(local.as_ref().and_then(|l| l.push_target.as_deref()), &names);
    let source_branch = source_branch_of(
        &ui.branch,
        pushed.as_ref(),
        &d.source_remote,
        &d.target_branch,
        c.source_project == c.project.path,
    );
    let on_source = t.side.sections.iter().flat_map(|s| &s.items).find_map(|i| match &i.kind {
        crate::sidebar::ItemKind::Remote { remote, full, .. }
            if *remote == d.source_remote && i.name == source_branch =>
        {
            Some((i.target.clone().unwrap_or_default(), full.clone()))
        }
        _ => None,
    });
    let on_remote = on_source.is_some();
    let unpushed = unpushed_count(
        local.as_ref().map(|l| (l.target.as_str(), l.upstream.as_deref(), l.ahead)),
        on_source.as_ref().map(|r| (r.0.as_str(), r.1.as_str())),
    );
    let push_elsewhere = pushed.as_ref().is_some_and(|p| p.0 != d.source_remote || p.1 != source_branch);
    let push_note = create_blocked(d, &source_branch, on_remote, &c.source_project, &c.project.path);
    let loading = ui.loaded != ui.route;
    let blocked = if loading { Some("Loading…".to_string()) } else { push_note.clone() };
    CreateState { source_branch, on_remote, unpushed, push_elsewhere, blocked }
}
