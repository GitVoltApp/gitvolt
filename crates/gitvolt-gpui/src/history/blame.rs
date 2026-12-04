//! Blame in File History: git's hunks grouped per commit, read and cached per row, and the strip
//! left of the line numbers.

use super::{AVATAR_PX, BLAME_CACHE, FileHistory, HistoryView, SEEK_PAGES};
use crate::app::GitVolt;
use crate::details::avatar;
use crate::diff::view::DiffState;
use crate::format::compact_relative_time;
use crate::theme;
use gitvolt_core::api::Request;
use gpui::prelude::*;
use gpui::*;
use serde_json::Value;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct BlameGroup {
    pub(super) sha: SharedString,
    /// The first line, 1-based.
    pub(super) start: u32,
    pub(super) lines: u32,
}

#[derive(Debug, Clone)]
pub(super) struct BlameCommit {
    pub(super) author: SharedString,
    pub(super) email: String,
    pub(super) time: i64,
    pub(super) summary: SharedString,
}

pub(super) struct BlameData {
    pub(super) groups: Vec<BlameGroup>,
    pub(super) commits: HashMap<SharedString, BlameCommit>,
}

/// git's hunks, merged where one commit's lines run on, in line order.
pub(super) fn group_blame(mut hunks: Vec<(String, u32, u32)>) -> Vec<BlameGroup> {
    hunks.sort_by_key(|h| h.1);
    let mut out: Vec<BlameGroup> = Vec::new();
    for (sha, start, lines) in hunks {
        match out.last_mut() {
            Some(last) if last.sha.as_ref() == sha && last.start + last.lines == start => last.lines += lines,
            _ => out.push(BlameGroup { sha: sha.into(), start, lines }),
        }
    }
    out
}

/// The groups that overlap lines `first..=last` (1-based), by binary search.
pub(super) fn visible_groups(groups: &[BlameGroup], first: u32, last: u32) -> Range<usize> {
    if last < first {
        return 0..0;
    }
    let from = groups.partition_point(|g| g.start + g.lines - 1 < first);
    let to = groups.partition_point(|g| g.start <= last);
    from..to.max(from)
}

/// A stable lane-palette index per commit (FNV-1a over the sha).
pub(super) fn color_index(sha: &str, n: usize) -> usize {
    let mut h: u32 = 2166136261;
    for c in sha.encode_utf16() {
        h ^= u32::from(c);
        h = h.wrapping_mul(16777619);
    }
    h as usize % n
}

fn blame_of(v: &Value) -> BlameData {
    let list = |k: &str| v[k].as_array().map_or(Vec::new(), Clone::clone);
    let hunks = list("hunks")
        .iter()
        .map(|h| {
            (
                h["sha"].as_str().unwrap_or_default().to_string(),
                h["start"].as_u64().unwrap_or(0) as u32,
                h["lines"].as_u64().unwrap_or(0) as u32,
            )
        })
        .collect();
    let commits = list("commits")
        .iter()
        .map(|c| {
            let text = |k: &str| SharedString::from(c[k].as_str().unwrap_or_default().to_string());
            (
                text("sha"),
                BlameCommit {
                    author: text("author"),
                    email: c["email"].as_str().unwrap_or_default().to_string(),
                    time: c["time"].as_i64().unwrap_or(0),
                    summary: text("summary"),
                },
            )
        })
        .collect();
    BlameData { groups: group_blame(hunks), commits }
}

pub(super) enum BlameState {
    Idle,
    Loading,
    Ready(Rc<BlameData>),
    Failed(SharedString),
}

impl GitVolt {
    /// The blame of the selected row's file, from the cache if it's there.
    pub(super) fn read_blame(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let repo = tab.id;
        let Some(h) = tab.history.as_mut() else { return };
        if !h.blame_on || h.view != HistoryView::File || cfg!(test) {
            return;
        }
        let Some(row) = h.selected_row() else { return };
        let (rev, path) = (row.sha.to_string(), row.path.clone());
        let key = (rev.clone(), path.clone());
        if let Some(hit) = h.blame_cache.iter().find(|(k, _)| *k == key) {
            h.blame = BlameState::Ready(hit.1.clone());
            return;
        }
        h.blame = BlameState::Loading;
        let worktree = h.worktree.clone();
        let api = self.api.clone();
        let read = self.rt.spawn(async move {
            api.dispatch(Request::Blame { repo: crate::app::core_repo(repo), worktree, rev, path }).await
        });
        cx.spawn(async move |this, cx| {
            let result = read.await;
            this.update(cx, |this, cx| {
                let Some(h) = this.tabs.iter_mut().find(|t| t.id == repo).and_then(|t| t.history.as_mut()) else {
                    return;
                };
                let shown = h.selected_row().is_some_and(|r| r.sha.as_ref() == key.0 && r.path == key.1);
                match result {
                    Ok(Ok(v)) => {
                        let data = Rc::new(blame_of(&v));
                        if shown {
                            h.blame = BlameState::Ready(data.clone());
                        }
                        h.blame_cache.push((key, data));
                        if h.blame_cache.len() > BLAME_CACHE {
                            h.blame_cache.remove(0);
                        }
                    }
                    Ok(Err(e)) if shown => h.blame = BlameState::Failed(e.message.into()),
                    Err(e) if shown => h.blame = BlameState::Failed(e.to_string().into()),
                    _ => {}
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// A blame group's commit opens in this list, pages loading until it shows; Alt+click selects it
    /// in the graph, which the view closes to show.
    fn pick_blame(&mut self, sha: SharedString, in_graph: bool, cx: &mut Context<Self>) {
        if in_graph {
            self.close_history(cx);
            let at = self.tabs.get(self.active).and_then(|t| t.graph.as_ref()?.by_sha.get(sha.as_ref()).copied());
            match at {
                Some(at) => self.select(at, cx),
                None => self.show_toast("Not in the loaded history", cx),
            }
            return;
        }
        let Some(h) = self.tabs.get_mut(self.active).and_then(|t| t.history.as_mut()) else { return };
        h.seek = Some((sha.to_string(), SEEK_PAGES));
        self.continue_seek(cx);
    }
}

/// Where a group lies in the rows' layout: its first line's top and its last's bottom, wherever the
/// lines are folded or wrapped.
fn group_span(diff: &DiffState, g: &BlameGroup) -> (f32, f32) {
    let line = |r: &crate::diff::model::Row| r.new.map_or(0, |n| n + 1);
    let top = diff.rows.partition_point(|r| line(r) < g.start);
    let end = diff.rows.partition_point(|r| line(r) < g.start + g.lines);
    let at = |i: usize| diff.layout.offsets.get(i).copied().unwrap_or_else(|| diff.layout.content());
    (at(top), at(end))
}

/// The gutter, left of the line numbers: per line group a colour bar, the avatar, the summary and the
/// date, on the code's line box. It's reserved while `blame` loads.
pub(super) fn blame_strip(
    h: &FileHistory,
    diff: &DiffState,
    width: f32,
    window: &Window,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    let mut strip = div()
        .id("blame-strip")
        .relative()
        .flex_none()
        .w(px(width))
        .h_full()
        .overflow_hidden()
        .bg(theme::app_bg())
        .on_scroll(cx.listener(|this, e: &ScrollEvent, window, cx| {
            let dy = e.delta.pixel_delta(window.line_height()).y.as_f32();
            this.with_diff(cx, |d| d.scroll_by(-dy));
        }));
    if let BlameState::Ready(data) = &h.blame
        && !diff.rows.is_empty()
    {
        let (first, last) = (diff.layout.row_at(diff.scroll), diff.layout.row_at(diff.scroll + diff.layout.height));
        let line = |i: usize| diff.rows.get(i).and_then(|r| r.new).map_or(0, |n| n + 1);
        let now = crate::format::now();
        for g in &data.groups[visible_groups(&data.groups, line(first), line(last))] {
            let (top, bottom) = group_span(diff, g);
            if bottom <= top {
                continue;
            }
            let c = data.commits.get(&g.sha);
            let sha = g.sha.clone();
            let id: SharedString = format!("blame-{}", g.start).into();
            let tip_key = format!("blame:{}:{}", g.sha, g.start);
            let card = c.map(|c| (c.summary.clone(), c.author.clone(), c.time));
            // A Tab stop: Enter or Space picks its commit, Alt+Enter in the graph; a press doesn't take the keyboard.
            let focus = diff.stop(&format!("blame:{}", g.start), cx);
            let keyed = focus.is_focused(window) && window.last_input_was_keyboard();
            let s2 = sha.clone();
            let weak = cx.weak_entity();
            strip = strip.child(
                crate::ui::tooltip::Anchor::new(
                    div()
                        .id(id)
                        .role(Role::Button)
                        .track_focus(&focus)
                        .on_key_down(move |e: &KeyDownEvent, _, cx| {
                            let (m, k) = (&e.keystroke.modifiers, e.keystroke.key.as_str());
                            if !m.control && !m.shift && !m.platform && (k == "enter" || (k == "space" && !m.alt)) {
                                cx.stop_propagation();
                                let (sha, alt) = (s2.clone(), m.alt);
                                weak.update(cx, |this, cx| this.pick_blame(sha, alt, cx)).ok();
                            }
                        })
                        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                        .absolute()
                        .top(px(top - diff.scroll))
                        .left_0()
                        .right_0()
                        .h(px(bottom - top))
                        .flex()
                        .gap(px(6.))
                        .pr(px(6.))
                        .overflow_hidden()
                        .bg(theme::panel_bg())
                        .text_color(theme::text_secondary())
                        .line_height(px(crate::metrics::line_h()))
                        .cursor_pointer()
                        .hover(|d| d.bg(theme::hover_row()).text_color(theme::text_normal()))
                        .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                            this.pick_blame(sha.clone(), e.modifiers().alt, cx)
                        }))
                        .child(div().flex_none().w(px(3.)).h_full().bg(theme::lane(color_index(&g.sha, 10))))
                        .child(
                            div()
                                .flex()
                                .flex_1()
                                .min_w_0()
                                .items_center()
                                .gap(px(6.))
                                .h(px(crate::metrics::line_h()))
                                .when_some(c, |d, c| d.child(avatar(&c.author, &c.email, AVATAR_PX)))
                                .child(
                                    div().flex_1().min_w_0().truncate().when_some(c, |d, c| d.child(c.summary.clone())),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_none()
                                        .w(px(45.5))
                                        .justify_end()
                                        .when_some(c, |d, c| d.child(compact_relative_time(c.time, now))),
                                ),
                        )
                        // The separator is a line on top, so it doesn't push the row down.
                        .child(div().absolute().top_0().left_0().right_0().h(px(1.)).bg(theme::section_border()))
                        // `:focus-visible`: 1 px inside it.
                        .when(keyed, |d| {
                            d.child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .left_0()
                                    .size_full()
                                    .border_1()
                                    .border_color(theme::focus_outline()),
                            )
                        }),
                )
                .card(tip_key, move |_, _| match &card {
                    Some((summary, author, time)) => blame_tip(summary, author, *time),
                    None => div().into_any_element(),
                })
                .placement(crate::ui::tooltip::Placement::Pointer),
            );
        }
    }
    strip.into_any_element()
}

/// The commit's summary; who and when under it (web: `BlameTip`).
fn blame_tip(summary: &SharedString, author: &SharedString, time: i64) -> AnyElement {
    let when = format!(
        "{author} · {} · {}",
        crate::format::relative_time(time, crate::format::now()),
        crate::model::format_date(time)
    );
    div()
        .flex()
        .flex_col()
        .flex_none()
        .max_w(px(320.))
        .px(px(8.))
        .py(px(5.))
        .rounded(px(4.))
        .border_1()
        .border_color(theme::section_border())
        .bg(theme::panel_bg1())
        .text_color(theme::text_selected())
        .text_size(px(12.))
        .line_height(px(16.8))
        .shadow(crate::ui::shadow(theme::shadow_tooltip(), 2., 8.))
        .child(summary.clone())
        .child(div().text_color(theme::text_secondary()).child(when))
        .into_any_element()
}
