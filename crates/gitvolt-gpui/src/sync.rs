//! The toolbar's writes (`ui/src/sync/*`, `ui/src/undo/feature.ts`, `ui/src/stash/*`, `ui/src/toolbar/*`):
//! Undo and Redo with their history, Fetch or Pull in the button's mode, Push with its panel and force with
//! lease, and Stash and Pop. Pure views of what each button says, so they're tested without a window.

use crate::app::GitVolt;
use crate::ui::arm::Origin;
use crate::ui::toast::{self, Options, ToastAction};
use gpui::prelude::*;
use gpui::*;
use serde_json::Value;
use std::rc::Rc;

mod branches;
mod fetch;
mod labels;
mod push;
mod stash;
mod undo;
mod view;

pub(crate) use branches::LocalBranch;
pub(crate) use labels::{ButtonView, SyncMode, nothing_to_push, push_view, rewrote_since_push, sync_view, undo_view};
pub(crate) use push::PushOpts;
pub(crate) use stash::{StashOn, StashPart, stash_paths_blocked};
pub(crate) use view::{push_menu_rows, sync_menu_rows, sync_rows};

fn commits_word(n: u64) -> String {
    format!("{n} {}", if n == 1 { "commit" } else { "commits" })
}

impl GitVolt {
    /// The same action on the same target isn't started twice.
    fn run_once(&mut self, repo: u32, key: String) -> bool {
        self.tabs.iter_mut().find(|t| t.id == repo).is_some_and(|t| t.in_flight.insert(key))
    }

    pub(crate) fn end_once(&mut self, repo: u32, key: &str) {
        if let Some(t) = self.tabs.iter_mut().find(|t| t.id == repo) {
            t.in_flight.remove(key);
        }
    }

    pub(crate) fn start_pending(&mut self, repo: u32, refs: &[String], action: &'static str) {
        if let Some(t) = self.tabs.iter_mut().find(|t| t.id == repo) {
            for r in refs {
                t.pending.insert(r.clone(), action);
            }
        }
    }

    pub(crate) fn end_pending(&mut self, repo: u32, refs: &[String], action: &'static str) {
        if let Some(t) = self.tabs.iter_mut().find(|t| t.id == repo) {
            for r in refs {
                if t.pending.get(r) == Some(&action) {
                    t.pending.remove(r);
                }
            }
        }
    }

    /// A push or fetch finished: with a warning from the server, a toast that stays, quoting it.
    pub(crate) fn show_server_result(
        &mut self,
        done: &str,
        problem: &str,
        server: &Value,
        op: u64,
        extra: Vec<ToastAction>,
        cx: &mut Context<Self>,
    ) {
        let mut actions = extra;
        actions.extend(self.server_actions(server, op, cx));
        if let Some(w) = server["warning"].as_str() {
            toast::show_with(
                problem.to_string(),
                Options {
                    warning: true,
                    sticky: true,
                    detail: Some(format!("“{w}”").into()),
                    actions,
                    ..Default::default()
                },
                cx,
            );
        } else {
            toast::show_with(done.to_string(), Options { actions, ..Default::default() }, cx);
        }
    }

    /// "Server output (N lines)", when the server said anything (`serverActions`).
    pub(crate) fn server_actions(&self, server: &Value, op: u64, cx: &mut Context<Self>) -> Vec<ToastAction> {
        let lines = server["lines"].as_u64().unwrap_or(0);
        if lines == 0 {
            return Vec::new();
        }
        let this = cx.weak_entity();
        vec![ToastAction {
            label: format!("Server output ({lines} {})", if lines == 1 { "line" } else { "lines" }).into(),
            run: Rc::new(move |window, cx| {
                this.update(cx, |v, cx| v.open_activity(Some(op), window, cx)).ok();
            }),
        }]
    }

    /// What an answer's popover is placed against.
    fn origin_rect(&self, origin: &Origin, cx: &App) -> Option<Bounds<Pixels>> {
        match origin {
            Origin::Control { key, .. } => crate::ui::Ui::get(cx).anchor(key),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests;
