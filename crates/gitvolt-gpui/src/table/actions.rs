//! The table's handlers: a chip's branch hover, a message's read, and the columns' drag, reset and menu.

use super::BRANCH_FOCUS_DELAY;
use crate::app::GitVolt;
use crate::model::*;
use crate::ui::menu::MenuRow;
use gitvolt_core::api::Request;
use gpui::prelude::*;
use gpui::*;
use std::rc::Rc;

impl GitVolt {
    /// A chip hovered: after a rest, every row outside its branch dims; leaving it undims at once.
    pub(super) fn hover_branch(&mut self, refs: Option<Vec<String>>, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        tab.branch_hover = tab.branch_hover.wrapping_add(1);
        let (generation, repo) = (tab.branch_hover, tab.id);
        let Some(refs) = refs else {
            if tab.branch_keep.take().is_some() {
                cx.notify();
            }
            return;
        };
        let timer = cx.background_executor().timer(BRANCH_FOCUS_DELAY);
        cx.spawn(async move |this, cx| {
            timer.await;
            this.update(cx, |this, cx| {
                let Some(tab) = this.tabs.iter_mut().find(|t| t.id == repo).filter(|t| t.branch_hover == generation)
                else {
                    return;
                };
                let Some(graph) = tab.graph.clone() else { return };
                tab.branch_keep = Some(Rc::new(focus_rows(&graph, &refs)));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Asks for a row's whole message, for its tooltip.
    pub(super) fn read_message(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(repo) = self.tabs.get(self.active).map(|t| t.id) else { return };
        if cfg!(test) {
            return;
        }
        let api = self.api.clone();
        let at = id.clone();
        let done = self.rt.spawn(async move {
            api.dispatch(Request::CommitMessage { repo: crate::app::core_repo(repo), id: at }).await
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(v)) = done.await else { return };
            let (summary, body) =
                (v["summary"].as_str().unwrap_or_default(), v["body"].as_str().unwrap_or_default().trim());
            let text: SharedString =
                if body.is_empty() { summary.to_string().into() } else { format!("{summary}\n\n{body}").into() };
            this.update(cx, |this, cx| {
                this.messages.borrow_mut().insert(id, Ok(text));
                cx.refresh_windows();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn on_column_drag(&mut self, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(drag) = self.column_drag.clone() else { return };
        if e.pressed_button != Some(MouseButton::Left) {
            return self.end_column_drag(cx);
        }
        let prefs = resize_column(
            drag.col,
            &drag.start,
            &drag.prefs,
            e.position.x.as_f32() - drag.x,
            drag.available,
            drag.graph_max,
        );
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.column_prefs = prefs;
            cx.notify();
        }
    }

    pub(crate) fn end_column_drag(&mut self, cx: &mut Context<Self>) {
        if let Some(drag) = self.column_drag.take() {
            // A Graph ending at its lanes' width is "auto" again: more lanes fit themselves (`endResize`).
            if drag.col == Col::Graph
                && let Some(tab) = self.tabs.get_mut(self.active)
                && tab.column_prefs != drag.prefs
                && tab.column_prefs.graph.is_some_and(|w| w >= drag.graph_max)
            {
                tab.column_prefs.graph = None;
            }
            self.save_layout();
            cx.notify();
        }
    }

    pub(super) fn reset_column(&mut self, col: Col, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let d = ColumnPrefs::default();
        match col {
            Col::Labels => tab.column_prefs.labels = d.labels,
            Col::Graph => tab.column_prefs.graph = None,
            Col::Pipeline => {}
            Col::Message => tab.column_prefs.message = None,
            Col::Author => tab.column_prefs.author = d.author,
            Col::Date => tab.column_prefs.date = d.date,
            Col::Sha => tab.column_prefs.sha = d.sha,
        }
        self.save_layout();
        cx.notify();
    }

    /// A hidden column shows again.
    pub(crate) fn show_column(&mut self, col: Col, cx: &mut Context<Self>) {
        if self.tabs.get(self.active).is_some_and(|t| t.hidden_columns.contains(&col)) {
            self.toggle_column(col, cx);
        }
    }

    fn toggle_column(&mut self, col: Col, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        if !tab.hidden_columns.remove(&col) {
            tab.hidden_columns.insert(col);
        }
        self.save_layout();
        cx.notify();
    }

    /// `column` menu: every column but Graph and Message can be hidden, per repository; then `under`, the column under
    /// the pointer, moved a place; then which time the Date column shows, and which commits' pipelines, the chosen one
    /// checked.
    pub(super) fn column_rows(&self, this: &WeakEntity<GitVolt>, cols: &Columns, under: Option<Col>) -> Vec<MenuRow> {
        let hidden = self.tabs.get(self.active).map(|t| t.hidden_columns.clone()).unwrap_or_default();
        let date_name = date_column_name().0;
        let pipelines = self.pipeline_mode_rows(this);
        // Without a forge, or switched off, there's no column to hide.
        let none =
            pipelines.is_empty() || crate::forge::pipelines::mode(&self.settings) == crate::forge::pipelines::Mode::Off;
        let columns = HIDEABLE
            .iter()
            .filter(|(col, _)| *col != Col::Pipeline || !none)
            .map(|(col, name)| {
                let name = if *col == Col::Date { date_name } else { name };
                let off = hidden.contains(col);
                let (col, weak) = (*col, this.clone());
                MenuRow::action(
                    format!("column.{name}"),
                    format!("{} {name}", if off { "Show" } else { "Hide" }),
                    if off { "eye" } else { "eye-off" },
                    format!("{} the {name} column for this repository", if off { "Show" } else { "Hide" }),
                    move |_, cx| {
                        weak.update(cx, |v, cx| v.toggle_column(col, cx)).ok();
                    },
                )
            })
            .collect();
        let author = crate::metrics::date_column_author();
        let times = [
            ("commit", "Date shows commit time", "The Date column shows when each commit was committed", !author),
            ("author", "Date shows author time", "The Date column shows when each commit was authored", author),
        ]
        .into_iter()
        .map(|(time, label, tip, on)| {
            let weak = this.clone();
            MenuRow::action(
                format!("column.dateTime.{time}"),
                label,
                if on { "check" } else { "clock" },
                tip,
                move |_, cx| {
                    weak.update(cx, |v, cx| v.set_settings(|s| s["dateColumnTime"] = time.into(), cx)).ok();
                },
            )
        })
        .collect();
        crate::ui::menu::grouped(vec![columns, self.move_rows(this, cols, under), times, pipelines])
    }
}
