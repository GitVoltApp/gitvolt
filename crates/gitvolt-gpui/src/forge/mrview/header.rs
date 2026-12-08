//! The view's header (`MrHeader.tsx`) and where it goes (`BranchFlow.tsx`, `rangeStats.ts`): the status line, the branch card with what it brings
//! and its commits, the facts, and the people.

use super::{Mode, MrUi, RangeState};
use crate::app::{GitVolt, Tab, core_repo, icon};
use crate::forge::card::{forge_avatar, state_chip};
use crate::forge::section::pipeline_icon;
use crate::forge::text::{mr_long_noun, owner_of, pipeline_word, review_text};
use crate::theme;
use crate::ui::tooltip::tip;
use gitvolt_core::api::Request;
use gitvolt_core::forge::ForgeKind;
use gitvolt_core::forge::types::{ForgeMr, ForgeMrDetail, MrState, PipelineStatus, ReviewDecision};

/// The MR's commit list, by its anchor: its rows are Tab's stops only while they show in it. Not an `mr-` key: it's no stop.
pub(crate) const COMMIT_LIST: &str = "mrlist-commits";
use gpui::prelude::*;
use gpui::*;
use serde_json::{Value, json};

/// A remote branch's tip, as the sidebar has it.
pub(crate) fn remote_tip(t: &Tab, remote: &str, branch: &str) -> Option<String> {
    t.sidebar["remotes"].as_array()?.iter().find(|g| g["name"].as_str() == Some(remote))?["branches"]
        .as_array()?
        .iter()
        .find(|b| {
            let n = b["name"].as_str().unwrap_or_default();
            n == branch || n.strip_prefix(remote).and_then(|x| x.strip_prefix('/')) == Some(branch)
        })?["target"]
        .as_str()
        .map(str::to_string)
}

/// `.mr-button`.
pub(crate) fn mr_button(id: impl Into<ElementId>, enabled: bool) -> Stateful<Div> {
    mr_button_unhovered(id, enabled).when(enabled, |d| d.hover(|d| d.bg(theme::control_hover_bg())))
}

/// `mr_button` without its hover, for a button whose hover is its own: an element takes one `.hover` (GPUI asserts
/// it in a debug build).
pub(crate) fn mr_button_unhovered(id: impl Into<ElementId>, enabled: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .px(px(10.))
        .py(px(3.))
        .rounded(px(4.))
        .border_1()
        .border_color(theme::section_border())
        .bg(theme::control_bg())
        .text_size(px(12.))
        .text_color(if enabled { theme::text_normal() } else { theme::text_disabled() })
        .whitespace_nowrap()
        .when(enabled, |d| d.cursor_pointer())
}

/// `.mr-button.primary`.
pub(crate) fn mr_primary(id: impl Into<ElementId>, enabled: bool) -> Stateful<Div> {
    // The web's disabled primary stays blue: `.mr-button.primary`'s colours outrank `:disabled`'s.
    mr_button_unhovered(id, enabled)
        .bg(theme::button_primary())
        .border_color(theme::button_primary())
        .text_color(theme::text_on_accent())
        .when(enabled, |d| d.hover(|d| d.bg(theme::button_primary())))
}

/// `.card-btn`.
pub(crate) fn card_btn(id: impl Into<ElementId>) -> Stateful<Div> {
    card_btn_unhovered(id).hover(|d| d.bg(theme::control_hover_bg()))
}

/// `card_btn` without its hover, for a button whose hover is its own (`.mr-approve`).
pub(crate) fn card_btn_unhovered(id: impl Into<ElementId>) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .h(px(22.))
        .min_w(px(22.))
        .rounded(px(4.))
        .border_1()
        .border_color(theme::section_border())
        .bg(theme::control_bg())
        .cursor_pointer()
}

/// `.mr-fact`: a card's box.
pub(crate) fn fact(id: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .min_h(px(52.))
        .pt(px(6.))
        .pb(px(8.))
        .px(px(10.))
        .rounded(px(6.))
        .border_1()
        .border_color(theme::section_border())
        .bg(theme::panel_bg1())
}

/// A card's uppercase name.
pub(crate) fn fact_k(text: &str) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .truncate()
        .min_h(px(22.))
        .line_height(px(22.))
        .font_features(crate::glyphs::spacing(0.04))
        .text_size(px(11.))
        .text_color(theme::text_secondary())
        .child(text.to_uppercase())
}

fn fact_v(color: Hsla) -> Div {
    div().flex().flex_1().items_center().gap(px(6.)).pt(px(4.)).text_size(px(12.)).text_color(color)
}

impl GitVolt {
    /// What the branch brings: local reads only (`mergeBase`, then the compare's file list; the commits come from the loaded graph). Read
    /// again when the tip, the base or the tab's commits change.
    pub(crate) fn mr_recount(&mut self, tab: u32, number: u64, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.iter().find(|t| t.id == tab) else { return };
        let Some(mr) = t.forge.details.get(&number).map(|d| &d.mr).or_else(|| t.forge.known_mr(number)) else { return };
        let open = matches!(mr.state, MrState::Open | MrState::Draft);
        let tip = if open { mr.head_sha.clone() } else { None };
        let base_ref =
            t.forge.remote.as_ref().filter(|_| open).map(|r| format!("refs/remotes/{r}/{}", mr.target_branch));
        // What a fetch changes and a status reload doesn't: the commit rows and where the target's ref is (web:
        // `graphFingerprint`).
        let print = {
            let rows = t.graph.as_ref().map(|g| g.rows.iter().filter(|r| r.wip.is_none()));
            let (n, first) = rows.map_or((0, None), |mut r| {
                let first = r.next().map(|r| r.id.clone());
                (r.count() + first.is_some() as usize, first)
            });
            let at = t.forge.remote.as_deref().and_then(|r| remote_tip(t, r, &mr.target_branch));
            format!("{n}\0{}\0{}", first.unwrap_or_default(), at.unwrap_or_default())
        };
        let (Some(tip), Some(base_ref)) = (tip, base_ref) else {
            if let Some(ui) = self.mr_ui(tab, number) {
                ui.stats = RangeState::None;
                ui.stats_for = None;
                ui.rechecking = false;
            }
            return;
        };
        let key = (tip.clone(), base_ref.clone(), print);
        let Some(ui) = self.mr_ui(tab, number) else { return };
        if ui.stats_for.as_ref() == Some(&key) {
            return;
        }
        // The same range asked again (Check again, or the graph changed): what's shown stays until the answer.
        let same = ui.rechecking || ui.stats_for.as_ref().is_some_and(|(t, b, _)| *t == key.0 && *b == key.1);
        ui.stats_for = Some(key);
        if !same {
            ui.stats = RangeState::Loading;
        }
        let (api, rt, repo) = (self.api.clone(), self.rt.clone(), core_repo(tab));
        let t2 = tip.clone();
        let job = rt.spawn(async move {
            let base = api.dispatch(Request::MergeBase { repo, a: base_ref, b: t2.clone() }).await.ok()?;
            let base = base.as_str()?.to_string();
            let spec: gitvolt_core::diff::DiffSpec =
                serde_json::from_value(json!({ "kind": "compare", "from": base, "to": t2 })).ok()?;
            let list = api.dispatch(Request::FileList { repo, spec }).await.ok()?;
            Some((base, list))
        });
        cx.spawn(async move |this, cx| {
            let answer = job.await.ok().flatten();
            this.update(cx, |v, cx| {
                let Some(t) = v.tabs.iter().find(|t| t.id == tab) else { return };
                let state = match answer {
                    None => RangeState::None,
                    Some((base, list)) => {
                        let commits = t.graph.as_ref().and_then(|g| {
                            commits_between(
                                g.rows
                                    .iter()
                                    .filter(|r| r.wip.is_none())
                                    .map(|r| (r.id.as_ref(), r.summary.as_ref(), r.parents.as_slice())),
                                &tip,
                                &base,
                            )
                        });
                        RangeState::Ready {
                            commits,
                            files: list["files"].as_array().map_or(0, |f| f.len() as u64),
                            added: list["added"].as_u64().unwrap_or(0),
                            deleted: list["deleted"].as_u64().unwrap_or(0),
                        }
                    }
                };
                if let Some(ui) = v.mr_ui(tab, number) {
                    ui.rechecking = false;
                    ui.missed = state == RangeState::None;
                    ui.stats = state;
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

const MAX_WALK: usize = 1000;

/// The commits `tip` has that `base` hasn't (git's `base..tip`, what the forge lists), oldest first, so a branch
/// that merged its target in still lists its own; `None` when that range leaves what's loaded or passes `MAX_WALK` commits (web: `commitsBetween`).
pub(crate) fn commits_between<'a>(
    rows: impl Iterator<Item = (&'a str, &'a str, &'a [String])>,
    tip: &str,
    base: &str,
) -> Option<Vec<(String, String)>> {
    use std::collections::{HashMap, HashSet};
    if tip == base {
        return Some(Vec::new());
    }
    let rows: Vec<(&str, &str, &[String])> = rows.collect();
    let by: HashMap<&str, &[String]> = rows.iter().map(|&(id, _, parents)| (id, parents)).collect();
    // What the base reaches, unloaded parents included by name: the tip's walk stops at any of them.
    let mut behind = HashSet::new();
    let mut stack = vec![base];
    while let Some(id) = stack.pop() {
        if behind.insert(id) {
            stack.extend(by.get(id).into_iter().flat_map(|p| p.iter().map(String::as_str)));
        }
    }
    let mut ahead = HashSet::new();
    let mut stack = vec![tip];
    while let Some(id) = stack.pop() {
        if behind.contains(id) || !ahead.insert(id) {
            continue;
        }
        // Unloaded, and not the base's: the range runs past what's loaded.
        let parents = by.get(id)?;
        if ahead.len() > MAX_WALK {
            return None;
        }
        stack.extend(parents.iter().map(String::as_str));
    }
    Some(
        rows.iter()
            .rev()
            .filter(|r| ahead.contains(r.0))
            .map(|&(id, summary, _)| (id.to_string(), summary.to_string()))
            .collect(),
    )
}

/// The branch card's button that opens the MR's changes in review mode, and what its tooltip says (web: `compareTip`).
pub(crate) const COMPARE: &str = "Compare and review";

pub(crate) fn compare_tip(kind: ForgeKind) -> String {
    format!(
        "Open the {}'s changes in the diff view, where you can add inline comments on any line and send them together as a review",
        mr_long_noun(kind)
    )
}

/// Below a 400px bar, its 45% can't hold the label whole (icon, gap, label, padding and border: 158px in a 12px-padded
/// cell, so 379px, and a margin for wider fonts): the button's the icon alone and the counts get the room back (web:
/// `forgeUi.css`'s container query).
pub(crate) fn compare_labelled(bar: f32) -> bool {
    bar >= 400.
}

/// `BranchFlow`, without Create's parts (`create.rs` draws its own ends).
fn flow_ends(from: (String, String), into: (String, String)) -> Div {
    let end = |caption: &'static str, name: String, sub: String| {
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .flex_1()
            .min_w_0()
            .px(px(12.))
            .py(px(10.))
            .child(
                div()
                    .font_features(crate::glyphs::spacing(0.06))
                    .text_size(px(10.5))
                    .text_color(theme::text_disabled())
                    .child(caption.to_uppercase()),
            )
            .child(tip(
                name.clone(),
                div()
                    .min_w_0()
                    .truncate()
                    .font_family(crate::app::MONO_FONT)
                    .text_size(px(12.5))
                    .text_color(theme::text_selected())
                    .child(name),
            ))
            .child(div().min_w_0().truncate().text_size(px(12.)).text_color(theme::text_secondary()).child(sub))
    };
    div()
        .flex()
        .items_stretch()
        .child(end("From", from.0, from.1))
        .child(div().flex().flex_none().w(px(28.)).items_center().justify_center().child(icon(
            "arrow-right",
            16.,
            theme::text_disabled(),
        )))
        .child(end("Into", into.0, into.1))
}

#[allow(clippy::too_many_arguments)]
fn branch_card(
    this: &mut GitVolt,
    tab: u32,
    kind: ForgeKind,
    mr: &ForgeMr,
    detail: Option<&ForgeMrDetail>,
    ui: &MrUi,
    width: f32,
    cx: &mut Context<GitVolt>,
) -> Stateful<Div> {
    let open = matches!(mr.state, MrState::Open | MrState::Draft);
    let number = mr.number;
    let from_fork = !mr.source_project.is_empty() && mr.source_project != mr.target_project;
    let none = match mr.state {
        MrState::Merged => format!("Merged into {}", mr.target_branch),
        MrState::Closed => "Closed".to_string(),
        _ => "Its commits aren't fetched into this repository".to_string(),
    };
    let in_graph = this.tabs.iter().find(|t| t.id == tab).and_then(|t| t.graph.clone());
    let counts = |d: Div| match &ui.stats {
        RangeState::Loading => d.child(div().min_w_0().text_color(theme::text_disabled()).child("Counting…")),
        RangeState::None => d.child(div().min_w_0().text_color(theme::text_disabled()).child(none.clone())),
        RangeState::Ready { commits, files, added, deleted } => {
            let bold = |n: String, word: &str| {
                div()
                    .flex()
                    .flex_none()
                    .gap(px(3.))
                    .child(div().font_weight(FontWeight::SEMIBOLD).text_color(theme::text_normal()).child(n))
                    .child(word.to_string())
            };
            d.when_some(commits.as_ref(), |d, c| {
                d.child(bold(c.len().to_string(), if c.len() == 1 { "commit" } else { "commits" }))
            })
            .child(bold(files.to_string(), if *files == 1 { "file" } else { "files" }))
            .child(div().flex_none().text_color(theme::green()).child(format!("+{added}")))
            .child(div().flex_none().text_color(theme::red()).child(format!("−{deleted}")))
        }
    };
    let has_commits = matches!(&ui.stats, RangeState::Ready { commits: Some(c), .. } if !c.is_empty());
    let has_head = detail.and_then(|d| d.mr.head_sha.as_ref()).or(mr.head_sha.as_ref()).is_some();
    let meta = div()
        .flex()
        .flex_1()
        .min_w_0()
        .items_center()
        .gap(px(if has_head { 10. } else { 12. }))
        .min_h(px(31.))
        .px(px(12.))
        .py(px(6.))
        .text_size(px(12.))
        .text_color(theme::text_secondary());
    // Each control under an `mr-` anchor: Tab's ring in the flyout reaches it (`forge/keys.rs`).
    let meta_el: AnyElement = if has_commits {
        let toggle = counts(meta)
            .child(
                // Squeezed, its words give way first; the chevron stays.
                div()
                    .flex()
                    .min_w_0()
                    .ml_auto()
                    .items_center()
                    .gap(px(4.))
                    .text_color(theme::text_secondary())
                    .child(div().min_w_0().truncate().child(if ui.commits_open {
                        "Hide commits"
                    } else {
                        "Show commits"
                    }))
                    .child(icon(
                        if ui.commits_open { "chevron-up" } else { "chevron-down" },
                        12.,
                        theme::text_secondary(),
                    )),
            )
            .id("mr-flow-toggle")
            .cursor_pointer()
            .hover(|d| d.bg(theme::control_hover_bg()))
            .on_click(cx.listener(move |v, _, _, cx| {
                if let Some(ui) = v.mr_ui(tab, number) {
                    ui.commits_open = !ui.commits_open;
                }
                cx.notify();
            }));
        crate::ui::anchor("mr-flow-toggle", toggle).into_any_element()
    } else if matches!(ui.stats, RangeState::None) && open {
        let text = if ui.missed {
            "Still not in this repository. Fetching the source branch brings them in."
        } else {
            "Check again"
        };
        let recheck = counts(meta)
            .id("mr-flow-recheck")
            .cursor_pointer()
            .when(ui.rechecking, |d| d.child(crate::commit_box::spinner("mr-flow-spin", 12., theme::text_disabled())))
            .on_click(cx.listener(move |v, _, _, cx| {
                let Some(ui) = v.mr_ui(tab, number) else { return };
                if ui.rechecking {
                    return;
                }
                ui.rechecking = true;
                ui.stats_for = None;
                v.mr_recount(tab, number, cx);
                cx.notify();
            }));
        tip(text, crate::ui::anchor("mr-flow-recheck", recheck)).into_any_element()
    } else {
        counts(meta).into_any_element()
    };
    let comparing = ui.comparing;
    let labelled = compare_labelled(width - 2.);
    let (m2, d2) = (mr.clone(), detail.cloned());
    // The bar's right 45%, past a divider; the label kept while it fetches, so it keeps its width.
    let compare = has_head.then(|| {
        let glyph: AnyElement = if comparing {
            crate::commit_box::spinner("mr-compare-spin", 14., theme::text_normal()).into_any_element()
        } else {
            icon("git-compare-arrows", 14., theme::text_normal()).into_any_element()
        };
        let button = mr_button_unhovered("mr-compare", true)
            .justify_center()
            .h(px(24.))
            .py(px(0.))
            .when(labelled, |d| d.flex_1().min_w_0())
            .when(!labelled, |d| d.px(px(8.)))
            .hover(|d| d.bg(theme::control_hover_bg()))
            .on_click(cx.listener(move |v, _, _, cx| {
                if v.mr_ui(tab, number).is_some_and(|u| u.comparing) {
                    return;
                }
                v.mr_comparing(tab, number, true);
                v.mr_compare(tab, kind, m2.clone(), d2.clone(), cx);
                cx.notify();
            }))
            .child(glyph)
            .when(labelled, |d| d.child(div().min_w_0().truncate().child(COMPARE)));
        div()
            .flex()
            .flex_none()
            .items_center()
            .when(labelled, |d| d.w(relative(0.45)))
            .px(px(6.))
            .py(px(3.))
            .border_l_1()
            .border_color(theme::section_border())
            .child(tip(compare_tip(kind), crate::ui::anchor("mr-compare", button)))
    });
    let commit_list = (ui.commits_open).then(|| {
        let commits = if let RangeState::Ready { commits: Some(c), .. } = &ui.stats { c.clone() } else { Vec::new() };
        let mut list = div()
            .id("mr-commits")
            .flex()
            .flex_col()
            .py(px(4.))
            .max_h(px(200.))
            .overflow_y_scroll()
            .restrict_scroll_to_axis()
            .border_t_1()
            .border_color(theme::section_border());
        for (i, (sha, summary)) in commits.into_iter().enumerate() {
            let shown = in_graph.as_ref().is_some_and(|g| g.by_sha.contains_key(&sha));
            let short = sha.chars().take(7).collect::<String>();
            let body = div()
                .flex()
                .items_baseline()
                .gap(px(8.))
                .w_full()
                .px(px(12.))
                .py(px(3.))
                .text_size(px(12.))
                .text_color(if shown { theme::text_normal() } else { theme::text_secondary() })
                .child(
                    div()
                        .flex_none()
                        .font_family(crate::app::MONO_FONT)
                        .text_size(px(11.))
                        .text_color(theme::text_disabled())
                        .child(short.clone()),
                )
                .child(div().min_w_0().truncate().child(summary));
            list = list.child(if shown {
                tip(
                    format!("Show {short} in the graph"),
                    crate::ui::anchor(
                        format!("mr-commit:{i}"),
                        body.id(("mr-commit", i))
                            .cursor_pointer()
                            .hover(|d| d.bg(theme::hover_row()))
                            .on_click(cx.listener(move |v, _, _, cx| v.go_to_sha_place(&sha, cx))),
                    ),
                )
                .into_any_element()
            } else {
                tip("Not in the graph yet: fetch first", body).into_any_element()
            });
        }
        crate::ui::anchor(COMMIT_LIST, list)
    });
    div()
        .id("mr-flow")
        .flex_none()
        .rounded(px(8.))
        .border_1()
        .border_color(theme::section_border())
        .bg(theme::panel_bg1())
        .overflow_hidden()
        .child(flow_ends(
            (
                mr.source_branch.clone(),
                if from_fork { owner_of(&mr.source_project).to_string() } else { mr.target_project.clone() },
            ),
            (mr.target_branch.clone(), mr.target_project.clone()),
        ))
        .child(
            div()
                .flex()
                .items_stretch()
                .border_t_1()
                .border_color(theme::section_border())
                .bg(theme::panel_bg())
                .child(meta_el)
                .children(compare),
        )
        .children(commit_list)
}

/// The header's cards share a grid of `minmax(150px, 1fr)`: as many in a row as fit, each the same width.
fn card_grid(width: f32, cards: Vec<AnyElement>) -> Div {
    let per_row = (((width + 8.) / 158.).floor() as usize).clamp(1, 6);
    let mut col = div().flex().flex_col().gap(px(8.));
    let mut it = cards.into_iter().peekable();
    while it.peek().is_some() {
        let mut row = div().flex().items_stretch().gap(px(8.));
        let mut n = 0;
        for _ in 0..per_row {
            if let Some(c) = it.next() {
                row = row.child(div().flex().flex_1().flex_basis(px(0.)).min_w_0().child(c));
                n += 1;
            }
        }
        // `auto-fit` collapses empty tracks, so a short row stretches too.
        let _ = n;
        col = col.child(row);
    }
    col
}

pub(crate) fn mr_header(
    this: &mut GitVolt,
    tab: u32,
    kind: ForgeKind,
    mr: &ForgeMr,
    detail: Option<&ForgeMrDetail>,
    window: &mut Window,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    let number = mr.number;
    this.mr_recount(tab, number, cx);
    let Some(ui) = this.tabs.iter_mut().find(|t| t.id == tab).and_then(|t| t.mr_views.remove(&number)) else {
        return div().into_any_element();
    };
    let mode = ui.mode;
    let width = this.mr_body_width(window);
    let flow = branch_card(this, tab, kind, mr, detail, &ui, width, cx);
    if let Some(t) = this.tabs.iter_mut().find(|t| t.id == tab) {
        t.mr_views.insert(number, ui);
    }
    let live = matches!(mr.state, MrState::Open | MrState::Draft);
    let editing = live && mode == Mode::Edit;
    let actions = super::actions::status_actions(this, tab, kind, mr, detail, cx);
    let when = crate::format::relative_time(mr.updated_at, crate::format::now());
    let line = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(6.))
        .text_size(px(12.))
        .text_color(theme::text_secondary())
        .child(state_chip(mr.state, 12., 9., 2.))
        .child(forge_avatar(&mr.author, 20.))
        .child(div().text_color(theme::text_normal()).child(mr.author.name.clone()))
        .child(super::thread::rel_time(mr.updated_at, format!("updated {when}"), theme::text_secondary(), 11., this))
        .child(div().flex().flex_none().ml_auto().items_center().gap(px(6.)).children(actions));
    let mut out = div().flex().flex_col().gap(px(8.)).child(line).child(flow);
    if !editing {
        let pipe_color = match mr.pipeline.as_ref().map(|p| p.status) {
            Some(PipelineStatus::Success) => theme::green(),
            Some(PipelineStatus::Failed) => theme::red(),
            Some(PipelineStatus::Pending | PipelineStatus::Running) => theme::orange(),
            _ => theme::text_normal(),
        };
        let word = pipeline_word(mr.pipeline.as_ref());
        let pipe_url = mr.pipeline.as_ref().and_then(|p| p.web_url.clone());
        let pipeline = fact("mr-fact-pipeline")
            .child(fact_k(if kind == ForgeKind::GitLab { "Pipeline" } else { "Checks" }))
            .child(
                fact_v(pipe_color).children(mr.pipeline.as_ref().map(|p| pipeline_icon(p, 12.))).child(
                    match pipe_url {
                        Some(url) => div()
                            .id("mr-pipeline-link")
                            .cursor_pointer()
                            .text_color(theme::link())
                            .hover(|d| d.underline())
                            .child(word)
                            .on_click(cx.listener(move |v, _, _, _| v.forge_open_url(url.clone())))
                            .into_any_element(),
                        None => div().child(word).into_any_element(),
                    },
                ),
            );
        let tone = match detail.map(|d| d.mr.review.decision) {
            Some(ReviewDecision::Approved) => theme::green(),
            Some(ReviewDecision::ChangesRequested) => theme::red(),
            _ => theme::text_normal(),
        };
        let reviews = crate::ui::anchor(
            "mr-fact-reviews",
            fact("mr-fact-reviews")
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(fact_k(if kind == ForgeKind::GitLab { "Approvals" } else { "Reviews" }))
                        .children(super::actions::review_buttons(this, tab, kind, mr, detail, cx)),
                )
                .child(
                    fact_v(tone).child(
                        crate::ui::hanging(div().min_w_0())
                            .child(detail.map_or("Loading…".to_string(), |d| review_text(&d.mr.review))),
                    ),
                ),
        );
        let (conflict_text, conflict_color) = match mr.conflicts {
            None => ("Checking…", theme::text_secondary()),
            Some(true) => ("Yes", theme::red()),
            Some(false) => ("None", theme::green()),
        };
        let conflicts = fact("mr-fact-conflicts")
            .child(fact_k("Conflicts"))
            .child(fact_v(conflict_color).child(div().min_w_0().child(conflict_text)));
        let mut cards = vec![pipeline.into_any_element(), reviews.into_any_element(), conflicts.into_any_element()];
        cards.extend(super::people::people_cards(this, tab, kind, mr, detail, cx));
        out = out.child(card_grid(width, cards));
    }
    out.into_any_element()
}

impl GitVolt {
    /// The view's content width, what the header's grid goes by.
    fn mr_body_width(&self, window: &Window) -> f32 {
        let room = (self.window_width.max(window.viewport_size().width.as_f32()) - self.sidebar_w).max(0.);
        let w = match self.mr_dock_width(room) {
            Some(w) => w,
            None => super::flyout_width(self.flyout_pref(), room),
        };
        (w - 25.).max(100.)
    }
}

/// `Value` of what the core's compare lists.
type _Unused = Value;

#[cfg(test)]
mod tests {
    use super::commits_between;

    fn between(rows: &[(&str, &[&str])], tip: &str, base: &str) -> Option<Vec<String>> {
        let rows: Vec<(String, String, Vec<String>)> = rows
            .iter()
            .map(|(id, p)| (id.to_string(), format!("s-{id}"), p.iter().map(|p| p.to_string()).collect()))
            .collect();
        commits_between(rows.iter().map(|(id, s, p)| (id.as_str(), s.as_str(), p.as_slice())), tip, base)
            .map(|c| c.into_iter().map(|(id, _)| id).collect())
    }

    // Web: forge/ui/BranchFlow.test.tsx.
    #[test]
    fn the_range_is_what_the_tip_has_and_the_base_hasnt() {
        let rows: &[(&str, &[&str])] = &[("t", &["m", "x"]), ("x", &["b"]), ("m", &["b"]), ("b", &["r"]), ("r", &[])];
        assert_eq!(
            between(rows, "t", "b").unwrap(),
            ["m", "x", "t"],
            "oldest first, a merged side branch's commit included, the base left out"
        );
        assert_eq!(between(rows, "b", "b").unwrap(), Vec::<String>::new());
        assert_eq!(between(rows, "gone", "b"), None);
        assert_eq!(between(&[("t", &["u"]), ("b", &[])], "t", "b"), None, "the range runs past what's loaded");
    }

    #[test]
    fn a_branch_that_merged_its_target_in_lists_its_own_commits() {
        // main: o ← b ← n; the branch forked at o, merged b in, then committed on: the merge base is b, a second parent.
        let rows: &[(&str, &[&str])] =
            &[("n", &["b"]), ("t", &["g"]), ("g", &["f", "b"]), ("b", &["o"]), ("f", &["o"]), ("o", &["z"])];
        assert_eq!(between(rows, "t", "b").unwrap(), ["f", "g", "t"]);
    }
}

#[cfg(test)]
mod compare_tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn its_tooltip_says_review_in_the_forges_words_and_the_label_goes_below_a_400px_bar() {
        assert_eq!(
            compare_tip(ForgeKind::GitLab),
            "Open the merge request's changes in the diff view, where you can add inline comments on any line and send them together as a review"
        );
        assert!(compare_tip(ForgeKind::GitHub).starts_with("Open the pull request's changes"));
        assert!(compare_labelled(533.), "the flyout's default");
        assert!(compare_labelled(400.));
        assert!(!compare_labelled(399.), "the narrowest flyout: the icon alone");
    }

    /// Compare and review takes the bar's right part, after the counts (here "not fetched", Check again's button) in
    /// Tab's ring; Enter on it starts it, and its spinner keeps its place and width (web: `BranchFlow.test.tsx`). No
    /// remote: nothing's counted off the test's thread.
    #[gpui::test]
    fn compare_and_review_is_the_bars_right_part_and_tabs_stop_after_the_counts(cx: &mut gpui::TestAppContext) {
        let (window, mut vcx, _rt) = crate::app::tests::with_rows(cx, 1);
        let detail: ForgeMrDetail = serde_json::from_value(serde_json::json!({
            "mr": {
                "number": 7, "title": "T", "state": "open", "sourceBranch": "x", "targetBranch": "main", "sourceProject": "g/p", "targetProject": "g/p",
                "author": {"id": 1, "username": "ada", "name": "Ada"},
                "webUrl": "", "updatedAt": 0, "createdAt": 0, "labels": [], "labelColors": {}, "headSha": "abc",
                "review": {"decision": "none", "approvals": 0, "approvalsRequired": null, "reviews": []}, "pipeline": null, "conflicts": null,
            },
            "description": "", "reviewers": [], "assignees": [],
            "mergeStatus": {"kind": "mergeable"}, "squash": null, "deleteSourceBranch": null,
        }))
        .unwrap();
        window
            .update(&mut vcx, |v, _, cx| {
                let t = &mut v.tabs[0];
                t.forge.kind = Some(ForgeKind::GitLab);
                std::rc::Rc::make_mut(&mut t.forge.details).insert(7, detail);
                t.forge.open_mr = Some(7);
                t.mr_views.insert(7, Default::default());
                cx.notify();
            })
            .unwrap();
        vcx.run_until_parked();
        let at = |vcx: &mut VisualTestContext, key: &str| {
            vcx.update(|_, cx| crate::ui::Ui::get(cx).anchor(key)).unwrap_or_else(|| panic!("{key} drawn"))
        };
        let (counts, compare) = (at(&mut vcx, "mr-flow-recheck"), at(&mut vcx, "mr-compare"));
        let half = counts.left() + (compare.right() - counts.left()) / 2.;
        assert!(counts.right() <= compare.left() && compare.left() > half, "{counts:?} then {compare:?}");
        assert!(compare.size.width > px(150.), "the label shows: {compare:?}");
        let key = |vcx: &mut VisualTestContext, k: &'static str| {
            let k = Keystroke::parse(k).unwrap();
            window
                .update(vcx, |v, window, cx| {
                    v.flyout_key(&k, window, cx);
                    v.flyout_kb.clone()
                })
                .unwrap()
        };
        let mut seen = Vec::new();
        for _ in 0..40 {
            let Some(k) = key(&mut vcx, "tab") else { break };
            if seen.contains(&k) {
                break;
            }
            seen.push(k);
        }
        let pos = |k: &str| seen.iter().position(|s| s == k).unwrap_or_else(|| panic!("{k} in {seen:?}"));
        assert_eq!(pos("mr-compare"), pos("mr-flow-recheck") + 1, "{seen:?}");
        window.update(&mut vcx, |v, _, _| v.flyout_kb = Some("mr-compare".into())).unwrap();
        key(&mut vcx, "enter");
        for _ in 0..4 {
            vcx.executor().advance_clock(std::time::Duration::from_millis(20));
            vcx.run_until_parked();
        }
        assert!(window.update(&mut vcx, |v, _, _| v.tabs[0].mr_views[&7].comparing).unwrap(), "Enter starts it");
        assert_eq!(at(&mut vcx, "mr-compare"), compare, "busy, it keeps its place and width");
    }
}
