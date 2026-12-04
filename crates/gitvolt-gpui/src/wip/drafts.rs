//! Commit drafts: one per worktree, on the graph's WIP rows and in the commit box, kept in `drafts.json`, and a
//! merge's message set aside.

use super::commit::{Draft, MergeAside, with_merge_message};
use crate::app::GitVolt;
use crate::theme;
use crate::ui::arm::{self, ArmRequest, Origin as ArmOrigin};
use crate::ui::input::{InputEvent, TextInput};
use gpui::prelude::*;
use serde_json::{Value, json};
use std::path::PathBuf;

impl GitVolt {
    /// The tab's draft boxes follow the graph's WIP rows: one per worktree.
    pub(crate) fn sync_row_drafts(&mut self, repo: u32, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter().find(|t| t.id == repo) else { return };
        let worktrees: Vec<String> =
            tab.graph.as_ref().map_or(Vec::new(), |g| g.rows.iter().filter_map(|r| r.worktree.clone()).collect());
        let missing: Vec<String> = worktrees.into_iter().filter(|w| !tab.row_drafts.contains_key(w)).collect();
        for worktree in missing {
            let text = self.drafts.get(&worktree).map_or(String::new(), |d| d.summary.clone());
            let input = cx.new(|cx| {
                let mut i = TextInput::new(cx)
                    .placeholder("// WIP")
                    .placeholder_color(theme::wip_input_placeholder())
                    .claim_escape();
                i.set_text(&text, cx);
                i
            });
            let key = worktree.clone();
            cx.subscribe(&input, move |this, input, e: &InputEvent, cx| match e {
                InputEvent::Changed => {
                    let text = input.read(cx).text().to_string();
                    this.row_draft_changed(repo, &key, text, cx);
                }
                InputEvent::Escape | InputEvent::Submit { .. } => {
                    this.flush_drafts();
                    this.focus_next_frame = Some(this.focus.clone());
                    cx.notify();
                }
                InputEvent::Blurred => this.flush_drafts(),
                _ => {}
            })
            .detach();
            if let Some(tab) = self.wip_tab_mut(repo) {
                tab.row_drafts.insert(worktree, input);
            }
        }
    }

    fn row_draft_changed(&mut self, repo: u32, worktree: &str, text: String, cx: &mut Context<Self>) {
        let d = self.drafts.entry(worktree.to_string()).or_default();
        d.summary = text.clone();
        self.touch_drafts(cx);
        // The commit box shows it too, unless it's HEAD's message there.
        if let Some(tab) = self.tabs.iter().find(|t| t.id == repo)
            && tab.wip_worktree() == Some(worktree)
            && tab.wip.amend.is_none()
        {
            tab.wip.summary.clone().update(cx, |i, cx| i.set_text(&text, cx));
        }
        cx.notify();
    }

    /// Puts a worktree's draft (or what's being amended) in the commit box.
    pub(crate) fn show_draft(&mut self, repo: u32, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter().find(|t| t.id == repo) else { return };
        let Some(worktree) = tab.wip_worktree() else {
            // No WIP row: what the box holds is nobody's now.
            let (summary, description) = (tab.wip.summary.clone(), tab.wip.description.clone());
            summary.update(cx, |i, cx| i.set_text("", cx));
            description.update(cx, |i, cx| i.set_text("", cx));
            return;
        };
        let op_box = tab.box_state().op_box();
        let d = match (&tab.wip.amend, tab.wip.stop.as_ref().filter(|_| op_box)) {
            (Some((text, _)), _) => text.clone(),
            (None, Some(stop)) => stop.text.clone(),
            (None, None) => self.drafts.get(worktree).cloned().unwrap_or_default(),
        };
        let (summary, description) = (tab.wip.summary.clone(), tab.wip.description.clone());
        summary.update(cx, |i, cx| i.set_text(&d.summary, cx));
        description.update(cx, |i, cx| i.set_text(&d.description, cx));
    }

    pub(super) fn commit_field_event(&mut self, repo: u32, is_summary: bool, e: &InputEvent, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter().find(|t| t.id == repo) else { return };
        let (summary, description) = (tab.wip.summary.clone(), tab.wip.description.clone());
        match e {
            InputEvent::Changed => {
                let d = Draft {
                    summary: summary.read(cx).text().to_string(),
                    description: description.read(cx).text().to_string(),
                };
                let Some(worktree) = tab.wip_worktree().map(str::to_string) else { return };
                let row = tab.row_drafts.get(&worktree).cloned();
                let amending = tab.wip.amend.is_some();
                let stopped = tab.wip.stop.is_some() && tab.box_state().op_box();
                if amending || stopped {
                    if let Some(tab) = self.wip_tab_mut(repo) {
                        match (tab.wip.amend.as_mut(), tab.wip.stop.as_mut()) {
                            (Some(a), _) => a.0 = d,
                            (None, Some(s)) => s.text = d,
                            _ => {}
                        }
                    }
                } else {
                    let text = d.summary.clone();
                    self.drafts.insert(worktree, d);
                    self.touch_drafts(cx);
                    if let Some(row) = row {
                        row.update(cx, |i, cx| i.set_text(&text, cx));
                    }
                }
                cx.notify();
            }
            // Enter or Down in the summary: the description, caret at its start.
            InputEvent::Submit { ctrl: false, .. } if is_summary => self.focus_description(repo, cx),
            InputEvent::Arrow { down: true, .. } if is_summary => self.focus_description(repo, cx),
            // Up in the summary: its start, as Chromium's field.
            InputEvent::Arrow { down: false, shift } if is_summary => {
                summary.update(cx, |i, cx| i.arrow_home(*shift, cx))
            }
            // Up on the description's first line: the summary's end.
            InputEvent::Arrow { down: false, .. } if !is_summary => {
                let at = summary.read(cx).text().len();
                let focus = summary.read(cx).focus.clone();
                summary.update(cx, |i, cx| {
                    i.buffer.move_to(at);
                    cx.notify();
                });
                self.focus_next_frame = Some(focus);
                cx.notify();
            }
            InputEvent::Submit { ctrl: true, .. } => self.submit_commit(cx),
            InputEvent::Escape => {
                self.flush_drafts();
                self.focus_next_frame = Some(self.focus.clone());
                cx.notify();
            }
            InputEvent::Blurred => self.flush_drafts(),
            _ => {}
        }
    }

    fn focus_description(&mut self, repo: u32, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter().find(|t| t.id == repo) else { return };
        let description = tab.wip.description.clone();
        let focus = description.read(cx).focus.clone();
        description.update(cx, |i, cx| {
            i.buffer.move_to(0);
            cx.notify();
        });
        self.focus_next_frame = Some(focus);
        cx.notify();
    }

    /// The keyboard goes in the commit box's summary.
    pub(super) fn focus_commit_box(&mut self, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get(self.active) {
            self.focus_next_frame = Some(tab.wip.summary.read(cx).focus.clone());
            cx.notify();
        }
    }

    /// Drafts are written debounced, and at once on a blur.
    pub(super) fn touch_drafts(&mut self, cx: &mut Context<Self>) {
        self.drafts_dirty += 1;
        let at = self.drafts_dirty;
        let timer = cx.background_executor().timer(std::time::Duration::from_millis(300));
        cx.spawn(async move |this, cx| {
            timer.await;
            this.update(cx, |this, _| {
                if this.drafts_dirty == at {
                    this.flush_drafts();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Drafts of worktrees that are gone (web: `pruneWipDrafts`). `drafts.json` keys them by path alone, so these are
    /// the worktrees a graph read stopped listing; the main worktree is never one.
    pub(crate) fn prune_drafts(&mut self, gone: &[String]) {
        let before = self.drafts.len();
        self.drafts.retain(|k, _| !gone.contains(k));
        if self.drafts.len() != before {
            self.drafts_dirty += 1;
            self.flush_drafts();
        }
    }

    pub(crate) fn flush_drafts(&mut self) {
        if self.drafts_saved == self.drafts_dirty {
            return;
        }
        self.drafts_saved = self.drafts_dirty;
        let Some(path) = drafts_file() else { return };
        let mut all = drafts_json(&self.drafts);
        all[ASIDES_KEY] = asides_json(&self.merge_asides);
        let text = all.to_string();
        self.rt.spawn(async move {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir).ok();
            }
            std::fs::write(path, text).ok();
        });
    }

    pub(crate) fn load_drafts(&mut self) {
        let Some(v) =
            drafts_file().and_then(|f| std::fs::read(f).ok()).and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        else {
            return;
        };
        self.drafts = drafts_of(&v);
        self.merge_asides = asides_of(&v);
    }

    /// The worktree's draft is now `d`, wherever it shows.
    fn set_draft(&mut self, repo: u32, worktree: &str, d: Draft, cx: &mut Context<Self>) {
        let row = self.tabs.iter().find(|t| t.id == repo).and_then(|t| t.row_drafts.get(worktree).cloned());
        if let Some(row) = row {
            let text = d.summary.clone();
            row.update(cx, |i, cx| i.set_text(&text, cx));
        }
        self.drafts.insert(worktree.to_string(), d);
        self.touch_drafts(cx);
        self.show_draft(repo, cx);
    }

    /// Once per stopped merge, its message joins the draft, never replacing what's typed. A merge that
    /// ended without Abort (a commit, a terminal): an untouched message gives way to the old draft.
    pub(super) fn sync_merge_drafts(&mut self, repo: u32, cx: &mut Context<Self>) {
        let Some(g) = self.tabs.iter().find(|t| t.id == repo).and_then(|t| t.graph.clone()) else { return };
        for w in &g.worktrees {
            let merge = match g.in_progress.get(&w.path) {
                Some(gitvolt_graph::InProgress::Merge { merge_head, message, .. }) => {
                    Some((merge_head.clone(), message.clone()))
                }
                _ => None,
            };
            match merge {
                Some((head, message)) => {
                    if self.merge_asides.get(&w.path).is_some_and(|a| a.head == head) {
                        continue;
                    }
                    let draft = self.drafts.get(&w.path).cloned().unwrap_or_default();
                    let applied = with_merge_message(&draft, &message);
                    self.merge_asides.insert(w.path.clone(), MergeAside { head, draft, applied: applied.clone() });
                    self.set_draft(repo, &w.path, applied, cx);
                }
                None if self.merge_aborting.contains(&w.path) => {}
                None => {
                    if let Some(a) = self.merge_asides.remove(&w.path) {
                        self.drafts_dirty += 1;
                        if self.drafts.get(&w.path).cloned().unwrap_or_default() == a.applied {
                            self.set_draft(repo, &w.path, a.draft, cx);
                        }
                    }
                }
            }
        }
    }

    /// Abort puts the draft back as it was; if the merge message has since been edited, it asks first.
    pub(crate) fn restore_draft_after_abort(&mut self, repo: u32, worktree: String, cx: &mut Context<Self>) {
        let Some(a) = self.merge_asides.remove(&worktree) else { return };
        self.drafts_dirty += 1;
        let current = self.drafts.get(&worktree).cloned().unwrap_or_default();
        if current == a.applied || current == Draft::default() {
            return self.set_draft(repo, &worktree, a.draft, cx);
        }
        let mut req = ArmRequest::new(
            arm::Tone::Positive,
            "Click again to restore your earlier message",
            "Restore your earlier message?",
            "Restore",
        );
        req.body = "You edited the merge message. Replace it with the commit message you had before the merge?".into();
        let this = cx.weak_entity();
        self.with_window(cx, move |window, cx| {
            arm::request(
                req,
                ArmOrigin::None,
                move |answer, _, cx| {
                    if answer.ok {
                        let (d, w) = (a.draft.clone(), worktree.clone());
                        this.update(cx, |v, cx| v.set_draft(repo, &w, d, cx)).ok();
                    }
                },
                window,
                cx,
            );
        });
    }
}

pub(crate) fn drafts_file() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    Some(gitvolt_core::paths::data_base().join(crate::APP_DIR).join("drafts.json"))
}

pub(super) fn drafts_json(drafts: &std::collections::HashMap<String, Draft>) -> Value {
    let map: serde_json::Map<String, Value> = drafts
        .iter()
        .filter(|(_, d)| !d.summary.is_empty() || !d.description.is_empty())
        .map(|(k, d)| (k.clone(), json!({ "summary": d.summary, "description": d.description })))
        .collect();
    Value::Object(map)
}

pub(super) fn asides_json(asides: &std::collections::HashMap<String, MergeAside>) -> Value {
    let part = |d: &Draft| json!({ "summary": d.summary, "description": d.description });
    Value::Object(
        asides
            .iter()
            .map(|(k, a)| (k.clone(), json!({ "head": a.head, "draft": part(&a.draft), "applied": part(&a.applied) })))
            .collect(),
    )
}

pub(super) fn asides_of(v: &Value) -> std::collections::HashMap<String, MergeAside> {
    let part = |d: &Value| Draft {
        summary: d["summary"].as_str().unwrap_or_default().to_string(),
        description: d["description"].as_str().unwrap_or_default().to_string(),
    };
    v[ASIDES_KEY].as_object().map_or_else(Default::default, |m| {
        m.iter()
            .map(|(k, a)| {
                (
                    k.clone(),
                    MergeAside {
                        head: a["head"].as_str().unwrap_or_default().to_string(),
                        draft: part(&a["draft"]),
                        applied: part(&a["applied"]),
                    },
                )
            })
            .collect()
    })
}

/// In `drafts.json`, beside the worktrees' drafts: no worktree's path starts so.
pub(crate) const ASIDES_KEY: &str = "#mergeAsides";

pub(super) fn drafts_of(v: &Value) -> std::collections::HashMap<String, Draft> {
    v.as_object().map_or_else(Default::default, |m| {
        m.iter()
            .filter(|(k, _)| k.as_str() != ASIDES_KEY)
            .map(|(k, d)| {
                (
                    k.clone(),
                    Draft {
                        summary: d["summary"].as_str().unwrap_or_default().to_string(),
                        description: d["description"].as_str().unwrap_or_default().to_string(),
                    },
                )
            })
            .collect()
    })
}
