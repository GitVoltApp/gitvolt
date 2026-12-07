//! The forge's side of a stack (`ui/src/forge/stack/`): the chain through an MR/PR, what's left after its bottom merged, the Stack panel, and
//! creating a stack's MRs/PRs. The chain is shape only and only shown; a retarget, a write, also needs a Stack table for evidence.

use super::mrview::header::{fact_k, mr_button};
use super::section::{mr_marks, state_icon};
use super::text::{mr_noun, mr_ref};
use crate::app::{GitVolt, Tab};
use crate::stacks::{Stack, join_names};
use crate::theme;
use crate::ui::arm::Origin;
use crate::ui::tooltip::tip;
use gitvolt_core::forge::ForgeKind;
use gitvolt_core::forge::stack::StackView;
use gitvolt_core::forge::types::{AutoMerge, ForgeMr, ForgePipeline, MrState};
use gpui::prelude::*;
use gpui::*;
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};

mod actions;

/// GitLab's native stacks hold at most 20; a longer walk is a loop.
const MAX_CHAIN: usize = 20;

fn is_open(m: &ForgeMr) -> bool {
    matches!(m.state, MrState::Open | MrState::Draft)
}

fn state_word(s: MrState) -> &'static str {
    match s {
        MrState::Open => "Open",
        MrState::Draft => "Draft",
        MrState::Merged => "Merged",
        MrState::Merging => "Merging",
        MrState::Closed => "Closed",
    }
}

#[derive(Debug, Clone, PartialEq)]
struct MrChain {
    /// Bottom → top.
    mrs: Vec<ForgeMr>,
    index: usize,
}

type MrOf = Box<dyn Fn(&str) -> Option<ForgeMr>>;
type StackOf = Box<dyn Fn(&str) -> Option<Stack>>;
type TipOf = Box<dyn Fn(&str) -> Option<String>>;

/// What the chain and after-merge read, built once per pass.
struct StackEnv {
    mr_of: MrOf,
    locals: BTreeSet<String>,
    default_branch: String,
    /// The stack base as a forge branch.
    base: Option<String>,
    stack_of: StackOf,
    tip_of: TipOf,
}

impl StackEnv {
    fn trunk(&self, b: &str) -> bool {
        b == self.default_branch || self.base.as_deref() == Some(b)
    }
}

/// `above` sits on `below`: it targets `below`'s source in the same project, `below` isn't a trunk's, and goes onto a trunk or a member (web: `stackEdge`).
fn stack_edge(below: &ForgeMr, above: &ForgeMr, env: &StackEnv, member: &dyn Fn(&str) -> bool) -> bool {
    if above.target_branch != below.source_branch
        || above.target_project != below.target_project
        || env.trunk(&below.source_branch)
    {
        return false;
    }
    if !env.trunk(&below.target_branch) && !member(&below.target_branch) {
        return false;
    }
    env.locals.contains(&below.source_branch) || (is_open(above) && member(&above.source_branch))
}

fn stacked_edge(below: &ForgeMr, above: &ForgeMr) -> bool {
    below.stacked || above.stacked
}

/// The stack through `mr`; `None`: just `mr` (web: `mrChain`).
fn mr_chain(mr: &ForgeMr, env: &StackEnv) -> Option<MrChain> {
    let mut seen: HashSet<String> = HashSet::from([mr.source_branch.clone()]);
    let mut down: Vec<ForgeMr> = Vec::new();
    let mut above = mr.clone();
    while !env.trunk(&above.target_branch) && !seen.contains(&above.target_branch) && down.len() + 1 < MAX_CHAIN {
        let Some(below) = (env.mr_of)(&above.target_branch) else { break };
        if !stack_edge(&below, &above, env, &|_| true) {
            break;
        }
        seen.insert(below.source_branch.clone());
        down.insert(0, below.clone());
        above = below;
    }
    // The walk ended off the base: nothing below `mr` is a stack.
    if down.first().is_some_and(|m| !env.trunk(&m.target_branch)) {
        for m in &down {
            seen.remove(&m.source_branch);
        }
        down.clear();
    }
    let mut members: HashSet<String> = down.iter().map(|m| m.source_branch.clone()).collect();
    members.insert(mr.source_branch.clone());
    let mut up: Vec<ForgeMr> = Vec::new();
    let mut top = mr.clone();
    while down.len() + 1 + up.len() < MAX_CHAIN {
        let member = |b: &str| members.contains(b);
        let next = env
            .locals
            .iter()
            .filter(|b| !env.trunk(b) && !seen.contains(*b))
            .filter_map(|b| (env.mr_of)(b))
            .filter(|m| is_open(m) && m.target_project == mr.target_project && stack_edge(&top, m, env, &member))
            .max_by_key(|m| m.updated_at);
        let Some(next) = next else { break };
        seen.insert(next.source_branch.clone());
        members.insert(next.source_branch.clone());
        up.push(next.clone());
        top = next;
    }
    let index = down.len();
    let mrs: Vec<ForgeMr> = down.into_iter().chain([mr.clone()]).chain(up).collect();
    (mrs.len() >= 2).then_some(MrChain { mrs, index })
}

/// `Stack 2 of 3 (below: !1, above: !3)`.
fn stack_line_text(c: &MrChain, kind: ForgeKind) -> String {
    let below = c.index.checked_sub(1).and_then(|i| c.mrs.get(i)).map(|m| format!("below: {}", mr_ref(kind, m.number)));
    let above = c.mrs.get(c.index + 1).map(|m| format!("above: {}", mr_ref(kind, m.number)));
    format!(
        "Stack {} of {} ({})",
        c.index + 1,
        c.mrs.len(),
        [below, above].into_iter().flatten().collect::<Vec<_>>().join(", ")
    )
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct AfterMerge {
    merged: ForgeMr,
    next: ForgeMr,
    target: String,
    retarget: bool,
    /// The local branches to rebase, bottom → top.
    branches: Vec<String>,
    /// Drop points, best first.
    drop_from: Vec<String>,
}

fn after_make(merged: &ForgeMr, next: &ForgeMr, branches: Vec<String>, env: &StackEnv) -> AfterMerge {
    let mut drop_from: Vec<String> = merged.head_sha.iter().cloned().collect();
    if let Some(t) = (env.tip_of)(&merged.source_branch).filter(|t| !drop_from.contains(t)) {
        drop_from.push(t);
    }
    AfterMerge {
        merged: merged.clone(),
        next: next.clone(),
        target: merged.target_branch.clone(),
        retarget: next.target_branch != merged.target_branch,
        branches,
        drop_from,
    }
}

/// What's left to do after the stack `branch` is in had its bottom merged (web: `afterMerge`).
fn after_merge(branch: &str, env: &StackEnv) -> Option<AfterMerge> {
    let stack = (env.stack_of)(branch);
    let members: Vec<String> = stack.as_ref().map_or_else(|| vec![branch.to_string()], |s| s.branches.clone());
    let member = |b: &str| members.iter().any(|m| m == b);
    for (i, m) in members.iter().enumerate() {
        let Some(next) = (env.mr_of)(m).filter(is_open) else { continue };
        if let Some(merged) = (env.mr_of)(&next.target_branch)
            && merged.state == MrState::Merged
            && stacked_edge(&merged, &next)
            && stack_edge(&merged, &next, env, &member)
        {
            return Some(after_make(&merged, &next, members[i..].to_vec(), env));
        }
    }
    let s = stack.as_ref().filter(|s| s.branches.len() >= 2)?;
    let merged = (env.mr_of)(&s.branches[0]).filter(|m| m.state == MrState::Merged)?;
    let next = (env.mr_of)(&s.branches[1]).filter(is_open)?;
    // The forge moved `next` onto the merged one's target: test the edge as it was before.
    let before = if next.target_branch == merged.target_branch {
        ForgeMr { target_branch: merged.source_branch.clone(), ..next.clone() }
    } else {
        next.clone()
    };
    if !stack_edge(&merged, &before, env, &member) {
        return None;
    }
    let a = after_make(&merged, &next, s.branches[1..].to_vec(), env);
    (!a.retarget || stacked_edge(&merged, &next)).then_some(a)
}

fn first_after_merge(env: &StackEnv, pick: &dyn Fn(&AfterMerge) -> bool) -> Option<AfterMerge> {
    env.locals.iter().find_map(|b| after_merge(b, env).filter(|a| pick(a)))
}

fn after_merge_label(a: &AfterMerge, kind: ForgeKind) -> String {
    if a.retarget {
        format!("Retarget {} and rebase the stack", mr_ref(kind, a.next.number))
    } else {
        format!("Rebase the stack without the merged {}", mr_ref(kind, a.merged.number))
    }
}

/// The forge branch a stack's base ref names.
fn base_branch(base: &str, remote: &str) -> String {
    if let Some(b) = base.strip_prefix(&format!("refs/remotes/{remote}/")).or(base.strip_prefix("refs/heads/")) {
        return b.to_string();
    }
    base.strip_prefix("refs/remotes/").and_then(|r| r.split_once('/')).map_or(base, |p| p.1).to_string()
}

#[derive(Debug, Clone, PartialEq)]
enum MemberPlan {
    Create { branch: String, target: String, title: String, description: String },
    Retarget { branch: String, target: String, mr: Box<ForgeMr> },
    Ok { branch: String, target: String, mr: Box<ForgeMr> },
    Merged { branch: String, target: String, mr: Box<ForgeMr> },
}

impl MemberPlan {
    fn branch(&self) -> &str {
        match self {
            MemberPlan::Create { branch, .. }
            | MemberPlan::Retarget { branch, .. }
            | MemberPlan::Ok { branch, .. }
            | MemberPlan::Merged { branch, .. } => branch,
        }
    }

    fn target(&self) -> &str {
        match self {
            MemberPlan::Create { target, .. }
            | MemberPlan::Retarget { target, .. }
            | MemberPlan::Ok { target, .. }
            | MemberPlan::Merged { target, .. } => target,
        }
    }
}

fn member_plans(view: &StackView) -> Vec<MemberPlan> {
    view.members
        .iter()
        .map(|m| {
            let (branch, target) = (m.branch.clone(), m.target_branch.clone());
            match &m.mr {
                Some(mr) if mr.state == MrState::Merged => {
                    MemberPlan::Merged { branch, target, mr: Box::new(mr.clone()) }
                }
                Some(mr) if is_open(mr) && mr.target_branch == m.target_branch => {
                    MemberPlan::Ok { branch, target, mr: Box::new(mr.clone()) }
                }
                Some(mr) if is_open(mr) => MemberPlan::Retarget { branch, target, mr: Box::new(mr.clone()) },
                _ => {
                    let title = m
                        .prefill
                        .as_ref()
                        .map(|p| p.title.clone())
                        .filter(|t| !t.is_empty())
                        .unwrap_or_else(|| m.branch.clone());
                    MemberPlan::Create {
                        branch,
                        target,
                        title,
                        description: m.prefill.as_ref().map_or(String::new(), |p| p.description.clone()),
                    }
                }
            }
        })
        .collect()
}

fn count(n: usize, kind: ForgeKind) -> String {
    format!("{n} {}{}", mr_noun(kind), if n == 1 { "" } else { "s" })
}

fn submit_label(plans: &[MemberPlan], kind: ForgeKind) -> Option<String> {
    let c = plans.iter().filter(|p| matches!(p, MemberPlan::Create { .. })).count();
    let r = plans.iter().filter(|p| matches!(p, MemberPlan::Retarget { .. })).count();
    match (c, r) {
        (0, 0) => None,
        (c, 0) => Some(format!("Create {}", count(c, kind))),
        (0, r) => Some(format!("Retarget {}", count(r, kind))),
        (c, r) => Some(format!("Create {} and retarget {r}", count(c, kind))),
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
struct CreateReport {
    created: Vec<u64>,
    retargeted: Vec<u64>,
    /// The branch, whether a create failed (else a retarget), and why.
    failed: Option<(String, bool, String)>,
    rest: Vec<String>,
    /// Number 0: the whole sync failed.
    table: Vec<(u64, String)>,
}

/// The one toast for a Create stack: its message, detail, and whether it's an error or a warning.
fn create_summary(r: &CreateReport, kind: ForgeKind) -> (String, Option<String>, bool, bool) {
    let refs = |ns: &[u64]| join_names(&ns.iter().map(|n| mr_ref(kind, *n)).collect::<Vec<_>>());
    let mut parts: Vec<String> = Vec::new();
    if !r.created.is_empty() {
        parts.push(format!("Created {}", refs(&r.created)));
    }
    if !r.retargeted.is_empty() {
        parts.push(format!(
            "{} {}",
            if r.created.is_empty() { "Retargeted" } else { "retargeted" },
            refs(&r.retargeted)
        ));
    }
    if let Some((b, create, why)) = &r.failed {
        parts.push(format!("{b}'s {} wasn't {}: {why}", mr_noun(kind), if *create { "created" } else { "retargeted" }));
    }
    if !r.rest.is_empty() {
        parts.push(format!("not created: {}", join_names(&r.rest)));
    }
    let detail: Vec<String> = r
        .table
        .iter()
        .map(|(n, m)| {
            if *n != 0 {
                format!("Couldn't update the stack table in {}: {m}", mr_ref(kind, *n))
            } else {
                format!("Couldn't update the stack tables: {m}")
            }
        })
        .collect();
    let warning = !detail.is_empty();
    (parts.join("; "), warning.then(|| detail.join(" ")), r.failed.is_some(), warning)
}

/// The tab's env; `None`: no forge target yet.
fn stack_env_of(t: &Tab) -> Option<StackEnv> {
    let f = &t.forge;
    let project = f.project.as_ref()?;
    let remote = f.remote.clone()?;
    f.kind?;
    let mut by_ref = f.history.clone();
    by_ref.extend(f.by_ref.iter().map(|(k, v)| (k.clone(), v.clone())));
    let upstreams = f.upstreams.clone();
    let locals: BTreeSet<String> = t.locals().into_iter().map(|l| l.name).collect();
    let tips: HashMap<String, String> = t.locals().into_iter().map(|l| (l.name, l.target)).collect();
    let mut remotes: HashMap<String, Vec<String>> = HashMap::new();
    for (g, branches) in t.remote_groups() {
        for b in branches {
            remotes.entry(b.0.clone()).or_default().push(format!("refs/remotes/{g}/{}", b.0));
        }
    }
    // The badges come from the forge's open list without pipelines (no request per MR/PR): a row's marks are the MR
    // list's, as the sidebar's row for it.
    let marks: HashMap<u64, (String, Option<ForgePipeline>, Option<AutoMerge>)> = f
        .list
        .iter()
        .flat_map(|l| l.mrs.iter())
        .map(|m| (m.number, (m.target_project.clone(), m.pipeline.clone(), m.auto_merge.clone())))
        .collect();
    let local_set = locals.clone();
    let r2 = remote.clone();
    let mr_of = Box::new(move |branch: &str| -> Option<ForgeMr> {
        let found = remotes
            .get(branch)
            .into_iter()
            .flatten()
            .find_map(|full| by_ref.get(full))
            .or_else(|| {
                local_set
                    .contains(branch)
                    .then(|| upstreams.get(&format!("refs/heads/{branch}")).and_then(|u| by_ref.get(u)))
                    .flatten()
            })
            .or_else(|| by_ref.get(&format!("refs/remotes/{r2}/{branch}")))?;
        let mut m = found.clone();
        if let Some((_, pipeline, auto_merge)) = marks.get(&m.number).filter(|(p, _, _)| *p == m.target_project) {
            m.pipeline = pipeline.clone();
            m.auto_merge = auto_merge.clone();
        }
        Some(m)
    });
    let stacks: Vec<Stack> = t.all_stacks();
    let head = t.head_branch();
    let base = stacks
        .first()
        .map(|s| base_branch(&s.base, &remote))
        .or_else(|| t.graph_stack_base().map(|b| base_branch(&b, &remote)));
    let stack_of = Box::new(move |b: &str| crate::stacks::stack_for(&stacks, b, head.as_deref()).cloned());
    Some(StackEnv {
        mr_of,
        locals,
        default_branch: project.default_branch.clone().unwrap_or_else(|| "main".to_string()),
        base,
        stack_of,
        tip_of: Box::new(move |b| tips.get(b).cloned()),
    })
}

/// Why it can't run now (web: `afterMergeBlocked`).
fn after_merge_blocked(t: &Tab, a: &AfterMerge) -> Option<String> {
    if let Some(op) = t.in_progress_name() {
        return Some(format!("Finish or abort the {op} first"));
    }
    let top = a.branches.last()?;
    let locals = t.locals();
    if let Some((name, w)) = a
        .branches
        .iter()
        .filter_map(|n| locals.iter().find(|l| l.name == *n))
        .find_map(|b| Some((b.name.clone(), b.worktree.clone()?)))
    {
        return Some(format!("{name} is checked out in {}", crate::manage::worktree_shown(&t.repo_path, &w)));
    }
    (t.head_branch().as_ref() != Some(top)).then(|| format!("Check out {top} first"))
}

/// The card's line. Copied from the frame, since a hover card can't read the app (web: `StackLine`).
pub(crate) fn stack_line(tab: u32, mr: &ForgeMr, _this: &WeakEntity<GitVolt>, _cx: &mut App) -> Option<AnyElement> {
    let text = STACK_LINES
        .with_borrow(|l| l.as_ref().filter(|(t, _)| *t == tab).and_then(|(_, m)| m.get(&mr.number).cloned()))?;
    Some(div().text_size(px(11.)).text_color(theme::text_secondary()).child(text).into_any_element())
}

thread_local! {
    static STACK_LINES: RefCell<Option<(u32, HashMap<u64, String>)>> = const { RefCell::new(None) };
}

/// The lines for the MRs/PRs the sidebar and the badges can hover; made when the store changes.
fn refresh_stack_lines(t: &Tab, env: Option<&StackEnv>) {
    let Some((env, kind)) = env.zip(t.forge.kind) else {
        STACK_LINES.with_borrow_mut(|l| *l = None);
        return;
    };
    // Only one with something below (a target that isn't the base) or above (a local branch's MR/PR onto it) can be in
    // a stack: the walk for each of the rest would read every local branch for nothing.
    let onto: HashSet<String> = env.locals.iter().filter_map(|b| (env.mr_of)(b)).map(|m| m.target_branch).collect();
    let mut lines = HashMap::new();
    let all = t.forge.list.iter().flat_map(|l| l.mrs.iter()).chain(t.forge.by_ref.values());
    for m in all {
        if !lines.contains_key(&m.number)
            && (!env.trunk(&m.target_branch) || onto.contains(&m.source_branch))
            && let Some(c) = mr_chain(m, env)
        {
            lines.insert(m.number, stack_line_text(&c, kind));
        }
    }
    STACK_LINES.with_borrow_mut(|l| *l = Some((t.id, lines)));
}

/// `StackPanel`: a section framed as the view's Branches card, the chain bottom to top as the sidebar draws an MR/PR (its
/// state's icon, the word in its tooltip, its reference and title, its marks), a line joining the icons; this one the
/// selected row, the others opening their own view (under `mr-` anchors: Tab's ring reaches them, Enter and Space press
/// them). After the bottom merged, its footer: the one-click retarget and rebase.
pub(crate) fn stack_panel(
    this: &mut GitVolt,
    tab: u32,
    kind: ForgeKind,
    mr: &ForgeMr,
    cx: &mut Context<GitVolt>,
) -> Option<AnyElement> {
    let t = this.tabs.iter().find(|t| t.id == tab)?;
    let env = stack_env_of(t)?;
    let chain = mr_chain(mr, &env);
    let after = after_merge(&mr.source_branch, &env);
    if chain.is_none() && after.is_none() {
        return None;
    }
    let mut col = div()
        .id("mr-stack")
        .flex()
        .flex_col()
        .flex_none()
        .rounded(px(8.))
        .border_1()
        .border_color(theme::section_border())
        .bg(theme::panel_bg1())
        .overflow_hidden()
        .child(div().flex().pt(px(6.)).pb(px(2.)).px(px(12.)).child(fact_k("Stack")));
    if let Some(c) = &chain {
        let last = c.mrs.len() - 1;
        let mut list = div().flex().flex_col().pb(px(6.));
        for (i, m) in c.mrs.iter().enumerate() {
            let number = m.number;
            // The icon's box spans the row, so the line joining one icon to the next crosses the rows' edges.
            let line = || div().absolute().left(px(6.5)).w(px(1.)).h(px(4.)).bg(theme::text_disabled());
            let state = div()
                .relative()
                .flex()
                .flex_none()
                .w(px(14.))
                .h_full()
                .items_center()
                .justify_center()
                .child(state_icon(m.state, 13.))
                .when(i > 0, |d| d.child(line().top_0()))
                .when(i < last, |d| d.child(line().bottom_0()));
            let row = div()
                .flex()
                .items_center()
                .gap(px(8.))
                .w_full()
                .h(px(26.))
                .px(px(12.))
                .text_size(px(12.))
                .child(tip(state_word(m.state), state))
                .child(div().flex_1().min_w_0().truncate().child(row_text(kind, m)))
                .children(mr_marks(m, kind));
            list = list.child(if i == c.index {
                row.bg(theme::selected_row()).text_color(theme::text_selected()).into_any_element()
            } else {
                crate::ui::anchor(
                    format!("mr-stack:{number}"),
                    row.id(("mr-stack", number as usize))
                        .text_color(theme::text_normal())
                        .cursor_pointer()
                        .hover(|d| d.bg(theme::hover_row()))
                        .on_click(cx.listener(move |v, _, _, cx| v.forge_open_mr(tab, number, cx))),
                )
                .into_any_element()
            });
        }
        col = col.child(list);
    }
    if let Some(a) = after {
        let blocked = after_merge_blocked(t, &a);
        let label = after_merge_label(&a, kind);
        let on = blocked.is_none();
        let btn = crate::ui::anchor(
            "mr-stack-after",
            mr_button("mr-stack-after", on).child(label).when(on, |d| {
                d.on_click(cx.listener(move |v, _, window, cx| {
                    v.stack_retarget_and_rebase(tab, a.clone(), Origin::control("mr-stack-after"), window, cx);
                }))
            }),
        );
        col = col.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_x(px(12.))
                .gap_y(px(6.))
                .px(px(12.))
                .py(px(8.))
                .border_t_1()
                .border_color(theme::section_border())
                .bg(theme::panel_bg())
                .child(btn)
                .children(blocked.map(|b| {
                    div().flex_1().min_w(px(160.)).text_size(px(12.)).text_color(theme::text_secondary()).child(b)
                })),
        );
    }
    Some(col.into_any_element())
}

/// A row's text: `!214 Title`, its emoji shortcodes drawn.
fn row_text(kind: ForgeKind, m: &ForgeMr) -> String {
    format!("{} {}", mr_ref(kind, m.number), crate::md::emoji::emojify(&m.title))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    fn mr(n: u64, src: &str, dst: &str, state: &str, stacked: bool) -> ForgeMr {
        let mut v: ForgeMr = serde_json::from_value(serde_json::json!({
            "number": n, "title": format!("T{n}"), "state": state, "sourceBranch": src, "targetBranch": dst, "sourceProject": "g/p", "targetProject": "g/p",
            "author": {"id": 1, "username": "ada", "name": "Ada", "avatarUrl": null, "email": null, "webUrl": ""},
            "webUrl": "", "updatedAt": n as i64, "createdAt": 0, "labels": [], "labelColors": {}, "headSha": format!("{n}{n}{n}"), "review": {"decision": "none", "approvals": 0, "approvalsRequired": null, "reviews": []}, "pipeline": null, "conflicts": null, "stacked": stacked,
        })).unwrap_or_else(|e| panic!("{e}"));
        v.stacked = stacked;
        v
    }

    /// The forge or its remote gone mid-flow: the after-merge step ends, and can run again.
    #[gpui::test]
    fn an_after_merge_that_cannot_go_on_is_not_left_running(cx: &mut gpui::TestAppContext) {
        let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 1);
        let a = AfterMerge {
            merged: mr(1, "a", "main", "merged", false),
            next: mr(2, "b", "a", "open", true),
            target: "main".into(),
            retarget: false,
            branches: vec!["b".into()],
            drop_from: Vec::new(),
        };
        window
            .update(&mut cx, |v, window, cx| {
                let tab = v.tabs[0].id;
                for kind in [None, Some(ForgeKind::GitLab)] {
                    v.tabs[0].forge.kind = kind;
                    v.stack_retarget_and_rebase(tab, a.clone(), crate::ui::arm::Origin::None, window, cx);
                    assert!(v.tabs[0].forge.stack_running.is_empty(), "{kind:?}");
                }
            })
            .unwrap();
    }

    fn project() -> gitvolt_core::forge::types::ForgeProject {
        serde_json::from_value(serde_json::json!({
            "kind": "gitlab", "id": 42, "host": "gitlab.example.com", "path": "g/p", "name": "p", "owner": "g", "webUrl": "",
            "defaultBranch": "main", "cloneHttps": "", "cloneSsh": "", "forkOf": null, "updatedAt": null, "archived": false,
        }))
        .unwrap()
    }

    /// !1 merged, !2 open and !3 a draft on it, each a local branch's, their badges as the forge's open list has them.
    fn stack_tab(t: &mut Tab) -> [ForgeMr; 3] {
        // No head to count from and the project's settings asked: opening one starts no work off the test's thread.
        let mrs = [mr(1, "a", "main", "merged", true), mr(2, "b", "a", "open", true), mr(3, "c", "b", "draft", true)]
            .map(|m| ForgeMr { head_sha: None, ..m });
        t.forge.kind = Some(ForgeKind::GitLab);
        t.forge.remote = Some("origin".into());
        t.forge.settings_asked.insert("origin".into(), t.forge.updated_at);
        t.forge.project = Some(project());
        let by_ref = std::rc::Rc::make_mut(&mut t.forge.by_ref);
        for m in &mrs {
            by_ref.insert(format!("refs/remotes/origin/{}", m.source_branch), m.clone());
        }
        let branch = |b: &str| serde_json::json!({"name": b, "fullName": format!("refs/heads/{b}"), "target": format!("{b}-tip")});
        t.sidebar =
            std::rc::Rc::new(serde_json::json!({"locals": [branch("a"), branch("b"), branch("c")], "remotes": []}));
        mrs
    }

    /// The badges come without pipelines: !3's row has the failed pipeline and the auto-merge the MR list has for it, as
    /// the sidebar's row.
    #[gpui::test]
    fn a_stack_row_has_the_marks_the_mr_list_has(cx: &mut gpui::TestAppContext) {
        let (window, mut vcx, _rt) = crate::app::tests::with_rows(cx, 1);
        let failed: ForgePipeline =
            serde_json::from_value(serde_json::json!({"status": "failed", "webUrl": null})).unwrap();
        let chain = window
            .update(&mut vcx, |v, _, _| {
                let t = &mut v.tabs[0];
                let mrs = stack_tab(t);
                let listed = ForgeMr {
                    pipeline: Some(failed.clone()),
                    auto_merge: Some(AutoMerge { enabled_by: None, method: None }),
                    ..mrs[2].clone()
                };
                t.forge.list = serde_json::from_value(serde_json::json!({
                    "kind": "gitlab", "remote": "origin", "project": project(), "filter": "all",
                    "mrs": [mrs[1], listed], "fetchedAt": 0, "pollIntervalSecs": null,
                }))
                .unwrap();
                mr_chain(&mrs[1], &stack_env_of(t).expect("a forge target"))
            })
            .unwrap()
            .expect("a stack");
        let top = &chain.mrs[2];
        assert_eq!((top.number, top.pipeline.as_ref(), top.auto_merge.is_some()), (3, Some(&failed), true));
        assert_eq!(mr_marks(top, ForgeKind::GitLab).len(), 2, "its pipeline's mark and auto-merge's");
        assert!(mr_marks(&chain.mrs[0], ForgeKind::GitLab).is_empty(), "!1 isn't in the list: no marks");
    }

    /// The view of !2 in a stack of three: each row its state's icon (the word its tooltip's), reference and title; !2's
    /// the selected row, no control; a click on another, or Enter with Tab's ring on it, opens its view.
    #[gpui::test]
    fn the_stack_rows_open_the_others_by_click_and_by_enter(cx: &mut gpui::TestAppContext) {
        let (window, mut vcx, _rt) = crate::app::tests::with_rows(cx, 1);
        let mut mrs = None;
        window
            .update(&mut vcx, |v, _, cx| {
                let t = &mut v.tabs[0];
                mrs = Some(stack_tab(t));
                t.forge.open_mr = Some(2);
                t.mr_views.insert(2, Default::default());
                cx.notify();
            })
            .unwrap();
        vcx.run_until_parked();
        let mrs = mrs.unwrap();
        let anchor = |vcx: &mut VisualTestContext, key: &str| vcx.update(|_, cx| crate::ui::Ui::get(cx).anchor(key));
        let open = |vcx: &mut VisualTestContext| window.read_with(vcx, |v, _| v.tabs[0].forge.open_mr).unwrap();
        let chain = window
            .read_with(&vcx, |v, _| mr_chain(&mrs[1], &stack_env_of(&v.tabs[0]).expect("a forge target")))
            .unwrap()
            .expect("a stack");
        assert_eq!(
            chain.mrs.iter().map(|m| (state_word(m.state), row_text(ForgeKind::GitLab, m))).collect::<Vec<_>>(),
            [("Merged", "!1 T1".into()), ("Open", "!2 T2".into()), ("Draft", "!3 T3".into())],
        );
        assert!(anchor(&mut vcx, "mr-stack:1").is_some() && anchor(&mut vcx, "mr-stack:3").is_some(), "the others");
        assert!(vcx.update(|_, cx| !crate::ui::Ui::get(cx).drawn("mr-stack:2")), "this one is no control");
        let below = anchor(&mut vcx, "mr-stack:1").unwrap();
        let above = anchor(&mut vcx, "mr-stack:3").unwrap();
        assert!(below.origin.y < above.origin.y, "bottom first, as the Stack table");
        vcx.simulate_click(above.center(), Modifiers::none());
        assert_eq!(open(&mut vcx), Some(3), "a click opens its view");
        window
            .update(&mut vcx, |v, _, cx| {
                v.tabs[0].forge.open_mr = Some(2);
                v.flyout_kb = Some("mr-stack:1".into());
                cx.notify();
            })
            .unwrap();
        vcx.run_until_parked();
        vcx.simulate_keystrokes("enter");
        vcx.executor().advance_clock(std::time::Duration::from_millis(100));
        vcx.run_until_parked();
        assert_eq!(open(&mut vcx), Some(1), "so does Enter on the ring");
    }

    /// !2's view in its stack, the Stack section with its rows and a description with a Markdown table.
    #[cfg(target_os = "linux")]
    #[gpui::test]
    #[ignore = "pixels: just visual"]
    fn golden_an_mr_view_with_its_stack_and_a_table(cx: &mut gpui::TestAppContext) {
        use crate::visual::pixels::{assert_golden, at_scale, region, shot, with_renderer};
        with_renderer(cx, |cx| {
            let (window, mut vcx, _rt) = crate::app::tests::with_rows(cx, 1);
            // Two hours ago, whenever it runs: "updated 2 hours ago" stays the same pixels.
            let when = crate::format::now() as i64 - 7200;
            window
                .update(&mut vcx, |v, _, cx| {
                    let t = &mut v.tabs[0];
                    let mrs = stack_tab(t).map(|m| ForgeMr { updated_at: when, ..m });
                    let mut detail: gitvolt_core::forge::types::ForgeMrDetail =
                        serde_json::from_value(serde_json::json!({
                            "mr": mrs[1], "description": "", "reviewers": [], "assignees": [],
                            "mergeStatus": {"kind": "mergeable"}, "squash": null, "deleteSourceBranch": null,
                        }))
                        .unwrap();
                    detail.description = "Fuel readings per tank.\n\n| Tank | Level | State |\n|---|---:|---|\n\
                        | Port | 40 | low |\n| Starboard | 85 | full |\n"
                        .into();
                    std::rc::Rc::make_mut(&mut t.forge.details).insert(2, detail);
                    t.forge.open_mr = Some(2);
                    t.mr_views.insert(2, Default::default());
                    cx.notify();
                })
                .unwrap();
            // The description is parsed off the UI thread.
            for _ in 0..25 {
                vcx.run_until_parked();
                std::thread::sleep(std::time::Duration::from_millis(20));
                window.update(&mut vcx, |_, _, cx| cx.notify()).unwrap();
            }
            at_scale(&mut vcx);
            // The MR view's column: its header, facts, Stack section and the description's table.
            assert_golden("mr-stack", &region(&shot(&mut vcx), (240., 110., 560., 770.)));
        });
    }

    fn env(mrs: Vec<ForgeMr>, locals: &[&str], stack: Option<Vec<&str>>) -> StackEnv {
        let by: HashMap<String, ForgeMr> = mrs.into_iter().map(|m| (m.source_branch.clone(), m)).collect();
        let s = stack.map(|b| Stack {
            branches: b.iter().map(|x| x.to_string()).collect(),
            base: "refs/remotes/origin/main".into(),
            left_behind: Vec::new(),
            partial: false,
        });
        StackEnv {
            mr_of: Box::new(move |b| by.get(b).cloned()),
            locals: locals.iter().map(|x| x.to_string()).collect(),
            default_branch: "main".into(),
            base: Some("main".into()),
            stack_of: Box::new(move |b| s.clone().filter(|s| s.branches.iter().any(|x| x == b))),
            tip_of: Box::new(|b| Some(format!("tip-{b}"))),
        }
    }

    #[test]
    fn the_chain_goes_down_to_the_base_and_up_through_local_branches() {
        let (a, b, c) =
            (mr(1, "a", "main", "open", false), mr(2, "b", "a", "open", false), mr(3, "c", "b", "open", false));
        let e = env(vec![a.clone(), b.clone(), c], &["a", "b", "c"], None);
        let chain = mr_chain(&b, &e).unwrap();
        assert_eq!(chain.mrs.iter().map(|m| m.number).collect::<Vec<_>>(), [1, 2, 3]);
        assert_eq!(chain.index, 1);
        assert_eq!(stack_line_text(&chain, ForgeKind::GitLab), "Stack 2 of 3 (below: !1, above: !3)");
    }

    #[test]
    fn a_walk_that_ends_off_the_base_isnt_a_stack() {
        let (a, b) = (mr(1, "a", "release", "open", false), mr(2, "b", "a", "open", false));
        let e = env(vec![a, b.clone()], &["a", "b"], None);
        assert_eq!(mr_chain(&b, &e), None);
    }

    #[test]
    fn after_a_merge_a_retarget_needs_evidence() {
        let (a, b, c) =
            (mr(1, "a", "main", "merged", false), mr(2, "b", "a", "open", false), mr(3, "c", "b", "open", false));
        let e = env(vec![a, b, c], &["a", "b", "c"], Some(vec!["a", "b", "c"]));
        assert_eq!(after_merge("c", &e), None);
        let (a, b, c) =
            (mr(1, "a", "main", "merged", true), mr(2, "b", "a", "open", true), mr(3, "c", "b", "open", true));
        let e = env(vec![a, b, c], &["a", "b", "c"], Some(vec!["a", "b", "c"]));
        let got = after_merge("c", &e).unwrap();
        assert!(got.retarget);
        assert_eq!(got.target, "main");
        assert_eq!(got.branches, ["b", "c"]);
        assert_eq!(got.drop_from, ["111", "tip-a"]);
        assert_eq!(after_merge_label(&got, ForgeKind::GitHub), "Retarget #2 and rebase the stack");
    }

    #[test]
    fn a_forge_that_retargeted_leaves_a_rebase_only() {
        let (a, b) = (mr(1, "a", "main", "merged", false), mr(2, "b", "main", "open", false));
        let e = env(vec![a, b], &["a", "b"], Some(vec!["a", "b"]));
        let got = after_merge("b", &e).unwrap();
        assert!(!got.retarget);
        assert_eq!(after_merge_label(&got, ForgeKind::GitLab), "Rebase the stack without the merged !1");
    }

    #[test]
    fn plans_and_their_button() {
        let plans = vec![
            MemberPlan::Create {
                branch: "a".into(),
                target: "main".into(),
                title: "A".into(),
                description: String::new(),
            },
            MemberPlan::Retarget {
                branch: "b".into(),
                target: "a".into(),
                mr: Box::new(mr(2, "b", "main", "open", false)),
            },
        ];
        assert_eq!(submit_label(&plans, ForgeKind::GitLab).as_deref(), Some("Create 1 MR and retarget 1"));
        assert_eq!(submit_label(&plans[..1], ForgeKind::GitHub).as_deref(), Some("Create 1 PR"));
        assert_eq!(submit_label(&[], ForgeKind::GitHub), None);
        assert_eq!(base_branch("refs/remotes/origin/main", "origin"), "main");
        assert_eq!(base_branch("refs/heads/dev", "origin"), "dev");
        assert_eq!(base_branch("refs/remotes/up/x/y", "origin"), "x/y");
    }

    #[test]
    fn the_summary_says_what_happened() {
        let r = CreateReport {
            created: vec![1],
            retargeted: vec![2],
            failed: Some(("c".into(), true, "no".into())),
            rest: vec!["d".into()],
            table: vec![(0, "x".into())],
        };
        let (m, d, error, warning) = create_summary(&r, ForgeKind::GitLab);
        assert_eq!(m, "Created !1; retargeted !2; c's MR wasn't created: no; not created: d");
        assert_eq!(d.as_deref(), Some("Couldn't update the stack tables: x"));
        assert!(error && warning);
    }
}
