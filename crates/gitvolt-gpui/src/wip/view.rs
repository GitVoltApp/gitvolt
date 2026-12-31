//! The WIP panel's views (`ui/src/details/{WipHeader,WipSections}.tsx`): the sections with their rows' actions,
//! the staging Undo and Redo, and the panel.

use super::lists::{files_under, paths_of};
use super::{COMMIT_QUEUED, DISCARDING, SPLIT_CHROME, SPLIT_DEFAULT, SPLIT_MIN_ROWS, VIEW_BAR_H, Which};
use crate::app::{GitVolt, KeyArea, Tab, icon};
use crate::details::{FileChange, ListMode, ListRow, ListView, file_list, segment_with_icon, segmented};
use crate::theme;
use crate::ui::arm::Origin as ArmOrigin;
use crate::ui::menu;
use crate::ui::tooltip::tip;
use crate::write::WriteCtx;
use gitvolt_core::write::types::StagingUndoState;
use gpui::prelude::*;
use gpui::*;
use std::rc::Rc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tone {
    Plain,
    Danger,
    Positive,
}

/// `.row-action[data-pending]`: its write runs: the spinner in the icon's box, at full strength, taking no click.
fn action_pending(id: impl Into<ElementId>, tooltip: impl Into<SharedString>, color: Hsla) -> impl IntoElement {
    tip(
        tooltip.into(),
        div()
            .id(id.into())
            .flex()
            .flex_none()
            .size(px(22.))
            .items_center()
            .justify_center()
            .rounded(px(3.))
            .border_1()
            .border_color(color)
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(crate::commit_box::spinner("row-action-pending", 13., color)),
    )
}

/// `.row-action`: an icon button in a row, a press never selecting the row; with `text`, an outlined one.
fn action_icon(
    id: impl Into<ElementId>,
    tooltip: impl Into<SharedString>,
    glyph: &'static str,
    tone: Tone,
    text: Option<SharedString>,
    disabled: bool,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    action_sized(id, tooltip, glyph, tone, text, disabled, (22., 22.), on_click)
}

/// `.row-action`'s sizes where it isn't a row's: `(icon button's width, height)`; a text one has the height.
#[allow(clippy::too_many_arguments)]
fn action_sized(
    id: impl Into<ElementId>,
    tooltip: impl Into<SharedString>,
    glyph: &'static str,
    tone: Tone,
    text: Option<SharedString>,
    disabled: bool,
    sized: (f32, f32),
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let color = match tone {
        Tone::Plain => theme::text_secondary(),
        Tone::Danger => theme::red(),
        Tone::Positive => theme::green(),
    };
    let hover_fill = match tone {
        Tone::Plain => theme::control_hover_bg(),
        Tone::Danger => theme::red(),
        Tone::Positive => theme::green(),
    };
    let hover_text = match tone {
        Tone::Plain => theme::text_normal(),
        Tone::Danger => theme::text_selected(),
        Tone::Positive => theme::app_bg(),
    };
    let id: ElementId = id.into();
    let group: SharedString = format!("act-{id:?}").into();
    let has_text = text.is_some();
    let bordered = tone != Tone::Plain || has_text;
    let glyph_el = icon(glyph, if has_text { 14. } else { 13. }, color)
        .when(!disabled, |s| s.group_hover(group.clone(), move |s| s.text_color(hover_text)));
    tip(
        tooltip.into(),
        div()
            .id(id)
            .group(group)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .gap(px(5.))
            .rounded(px(if has_text { 4. } else { 3. }))
            .text_size(px(12.))
            .whitespace_nowrap()
            .text_color(color)
            .when(has_text, |d| d.h(px(sized.1)).px(px(10.)))
            .when(!has_text, |d| d.w(px(sized.0)).h(px(sized.1)))
            .when(bordered, |d| d.border_1().border_color(color))
            .when(disabled, |d| d.opacity(0.4))
            .when(!disabled, |d| {
                d.cursor_pointer().hover(move |d| d.bg(hover_fill).text_color(hover_text).border_color(hover_fill))
            })
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                if !disabled {
                    on_click(window, cx);
                }
            })
            .child(glyph_el)
            .children(text),
    )
}

/// A row's hover actions: unstaged rows Discard and Stage, staged rows Unstage; a folder acts on every file
/// under it; a Conflicted row's is Mark resolved.
#[allow(clippy::too_many_arguments)]
pub(crate) fn row_actions(
    v: &GitVolt,
    which: Which,
    row: &ListRow,
    changes: &Rc<Vec<FileChange>>,
    group: &SharedString,
    on: bool,
    panel_w: f32,
    cx: &mut Context<GitVolt>,
) -> Option<AnyElement> {
    let this = cx.weak_entity();
    let tab = v.tabs.get(v.active)?;
    let ctx = tab.wip_ctx()?;
    let section = tab.files.as_ref()?.wip.as_ref().map(|w| w.section(which)).map(|s| s.start..s.start + s.count);
    let files = files_under(row, changes, which, section.clone());
    if files.is_empty() {
        return None;
    }
    // A folder's files, read when a button's pressed: every frame only looks.
    let under = {
        let (row, changes) = (row.clone(), changes.clone());
        move |submodules: bool| -> Vec<FileChange> {
            files_under(&row, &changes, which, section.clone())
                .into_iter()
                .filter(|f| submodules || !f.is_submodule())
                .cloned()
                .collect()
        }
    };
    let committing = tab.wip.committing;
    let name = match row {
        ListRow::File { name, .. } => name.to_string(),
        ListRow::Folder { path, .. } => path.to_string(),
    };
    let key: SharedString = match row {
        ListRow::File { index, .. } => format!("row-actions:{}:{}", which.scope(), changes[*index].path).into(),
        ListRow::Folder { path, .. } => format!("row-actions:{}:{path}/", which.scope()).into(),
    };
    let queued = |t: &str| if committing { COMMIT_QUEUED.to_string() } else { t.to_string() };
    let bg = theme::over(if on { theme::selected_row() } else { theme::hover_row() }, theme::panel_bg());
    let narrow = panel_w <= 280.;
    // Its files are being discarded: the Discard shows it runs, neither button sends another write, and they stay up while it does.
    let discarding = which == Which::Unstaged
        && (tab.wip.discarding
            || (!tab.wip.discarding_paths.is_empty()
                && tab.wip.discarding_any(&paths_of(files.iter().copied().filter(|f| !f.is_submodule())))));
    let busy = |t: &str| {
        if committing {
            COMMIT_QUEUED.to_string()
        } else if discarding {
            DISCARDING.to_string()
        } else {
            t.to_string()
        }
    };
    let mut bar = div()
        .absolute()
        .right(px(8.))
        .top_0()
        .bottom_0()
        .flex()
        .items_center()
        .gap(px(4.))
        .pl(px(6.))
        .bg(bg)
        .when(!on && !discarding, |d| d.invisible().group_hover(group.clone(), |d| d.visible()));
    match which {
        Which::Conflicted => {
            let path = files[0].path.to_string();
            let (weak, ctx, k) = (this.clone(), ctx.clone(), key.clone());
            if !matches!(row, ListRow::File { .. }) {
                return None;
            }
            let control: SharedString = format!("{key}:resolve").into();
            let merging = tab.merge_dirty_on(&path);
            let resolve_tip = if merging && !committing {
                crate::merge::MERGE_SAVE_FIRST.to_string()
            } else {
                queued(&format!("Mark {path} resolved"))
            };
            bar = bar.child(crate::ui::anchor(
                control.clone(),
                action_icon(
                    ElementId::Name(control.clone()),
                    resolve_tip,
                    "check-check",
                    Tone::Plain,
                    None,
                    committing || merging,
                    move |_, cx| {
                        let (path, ctx) = (path.clone(), ctx.clone());
                        let origin = ArmOrigin::Control {
                            key: format!("{k}:resolve").into(),
                            cover: None,
                            grow_right: Some(false),
                        };
                        weak.update(cx, |v, cx| v.mark_resolved(&ctx, path, origin, cx)).ok();
                    },
                ),
            ));
        }
        Which::Unstaged => {
            if files.iter().any(|f| !f.is_submodule()) {
                let (weak, ctx, list, nm, k) = (this.clone(), ctx.clone(), under.clone(), name.clone(), key.clone());
                let control: SharedString = format!("{key}:discard").into();
                if discarding && !committing {
                    bar = bar.child(crate::ui::anchor(
                        control.clone(),
                        action_pending(ElementId::Name(control.clone()), DISCARDING, theme::red()),
                    ));
                } else {
                    bar = bar.child(crate::ui::anchor(
                        control.clone(),
                        action_icon(
                            ElementId::Name(control.clone()),
                            queued("Discard changes"),
                            "trash-2",
                            Tone::Danger,
                            None,
                            committing,
                            move |window, cx| {
                                let origin = ArmOrigin::Control {
                                    key: format!("{k}:discard").into(),
                                    cover: Some(k.clone()),
                                    grow_right: Some(false),
                                };
                                let (ctx, list, nm) = (ctx.clone(), list(false), nm.clone());
                                weak.update(cx, |v, cx| v.discard_files(ctx, list, nm, origin, window, cx)).ok();
                            },
                        ),
                    ));
                }
            }
            let (weak, ctx, list) = (this.clone(), ctx.clone(), under.clone());
            bar = bar.child(action_icon(
                ElementId::Name(format!("{key}:stage").into()),
                busy("Stage"),
                "plus",
                Tone::Positive,
                (!narrow).then(|| "Stage File".into()),
                committing || discarding,
                move |_, cx| {
                    let (ctx, paths) = (ctx.clone(), paths_of(&list(true)));
                    weak.update(cx, |v, cx| v.stage_paths(&ctx, paths, cx)).ok();
                },
            ));
        }
        Which::Staged => {
            let (weak, ctx, list) = (this.clone(), ctx.clone(), under);
            bar = bar.child(action_icon(
                ElementId::Name(format!("{key}:unstage").into()),
                queued("Unstage"),
                "minus",
                Tone::Danger,
                (!narrow).then(|| "Unstage File".into()),
                committing,
                move |_, cx| {
                    let (ctx, list) = (ctx.clone(), list(true));
                    weak.update(cx, |v, cx| v.unstage_files(&ctx, list, cx)).ok();
                },
            ));
        }
    }
    Some(crate::ui::anchor(key, bar).into_any_element())
}

fn status_counts<'a>(files: impl IntoIterator<Item = &'a FileChange>, size: f32) -> Vec<AnyElement> {
    status_count_items(crate::details::count_by_status(files), size)
}

/// Each kind's icon and number, the non-zero ones (web: `StatusCountsView`).
pub(crate) fn status_count_items(counts: crate::details::StatusCounts, size: f32) -> Vec<AnyElement> {
    let kinds = [
        ("status-modified", theme::status_modified()),
        ("status-added", theme::status_added()),
        ("status-deleted", theme::status_deleted()),
        ("status-renamed", theme::blue()),
        ("status-conflicted", theme::status_conflicted()),
    ];
    kinds
        .into_iter()
        .zip(counts)
        .filter(|(_, n)| *n > 0)
        .map(|((name, color), n)| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(3.))
                .child(icon(name, size, color))
                .child(n.to_string())
                .into_any_element()
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn section_view(
    which: Which,
    tab: &Tab,
    keys_here: bool,
    selected: Option<FileChange>,
    panel_w: f32,
    closed: bool,
    basis: Option<f32>,
    conflicted_h: Option<f32>,
    cx: &mut Context<GitVolt>,
) -> Option<AnyElement> {
    let files = tab.files.as_ref();
    let section = files.and_then(|f| f.wip.as_ref()).map(|w| w.section(which));
    let shown = files.map_or(Vec::new(), |f| f.section_shown(which));
    if which == Which::Conflicted && section.is_none_or(|s| s.total == 0) {
        return None;
    }
    let filtering = files.is_some_and(|f| !f.filter.trim().is_empty());
    let count = section
        .map(|s| if filtering { format!(" ({} of {})", shown.len(), s.total) } else { format!(" ({})", shown.len()) });
    let ctx = tab.wip_ctx();
    let committing = tab.wip.committing;
    let queued = |t: &str| if committing { COMMIT_QUEUED.to_string() } else { t.to_string() };
    let weak = cx.weak_entity();
    let head_actions = ctx.clone().filter(|_| !shown.is_empty() && which != Which::Conflicted).map(|ctx| {
        // Full label, then short under 460 px, then the icon alone under 340 px.
        let label = |full: &'static str, short: &'static str| {
            if panel_w > 460. {
                Some(SharedString::from(full))
            } else if panel_w > 340. {
                Some(SharedString::from(short))
            } else {
                None
            }
        };
        let mut row = div()
            .id(("wip-head-actions", which.index()))
            .flex()
            .flex_none()
            .ml_auto()
            .gap(px(6.))
            .on_click(|_, _, cx| cx.stop_propagation());
        if which == Which::Unstaged {
            if !shown.iter().all(|f| f.is_submodule()) {
                let (w, c) = (weak.clone(), ctx.clone());
                let discarding = tab.wip.discarding;
                let tip_text =
                    if discarding && !committing { DISCARDING.to_string() } else { queued("Discard unstaged changes") };
                row = row.child(action_sized(
                    "wip-discard-unstaged",
                    tip_text,
                    "trash-2",
                    Tone::Danger,
                    None,
                    committing || discarding,
                    (24., 24.),
                    move |_, cx| {
                        let c = c.clone();
                        w.update(cx, |v, cx| v.discard_unstaged(&c, cx)).ok();
                    },
                ));
            }
            let (w, c) = (weak.clone(), ctx.clone());
            row = row.child(action_sized(
                "wip-stage-all",
                queued("Stage all changes"),
                "list-plus",
                Tone::Positive,
                label("Stage All Changes", "Stage all"),
                committing,
                (24., 24.),
                move |_, cx| {
                    let c = c.clone();
                    w.update(cx, |v, cx| v.stage_all_guarded(&c, cx)).ok();
                },
            ));
        } else {
            let (w, c) = (weak.clone(), ctx.clone());
            row = row.child(action_sized(
                "wip-unstage-all",
                queued("Unstage all changes"),
                "list-minus",
                Tone::Danger,
                label("Unstage All Changes", "Unstage all"),
                committing,
                (24., 24.),
                move |_, cx| {
                    let c = c.clone();
                    w.update(cx, |v, cx| v.unstage_all(&c, cx)).ok();
                },
            ));
        }
        row
    });
    let head = div()
        .id(("wip-section-head", which.index()))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .pl(px(9.))
        .pr(px(8.))
        // Its line's on top of its height; with both open the handle's line is the one above Staged.
        .when(which != Which::Conflicted && (basis.is_none() || which != Which::Staged), |d| {
            d.h(px(crate::metrics::file_row_h() + 1.)).border_t_1().border_color(theme::section_border())
        })
        .when(which == Which::Conflicted || (basis.is_some() && which == Which::Staged), |d| {
            d.h(px(crate::metrics::file_row_h()))
        })
        .cursor_pointer()
        .on_click(cx.listener(move |this, _, _, cx| this.toggle_wip_section(which, cx)))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                if which == Which::Conflicted {
                    return;
                }
                cx.stop_propagation();
                let weak = cx.weak_entity();
                let rows = this.section_menu(which, &weak);
                menu::open_context(rows, e.position, window, cx);
            }),
        )
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(4.))
                .font_features(crate::glyphs::spacing(0.04))
                .text_size(px(11.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text_secondary())
                .child(icon(if closed { "chevron-right" } else { "chevron-down" }, 12., theme::text_secondary()))
                .child(format!("{}{}", which.label().to_uppercase(), count.unwrap_or_default())),
        )
        .child(
            div()
                .flex()
                .flex_shrink(1.)
                .min_w_0()
                .overflow_hidden()
                .gap(px(8.))
                .items_center()
                .text_color(theme::text_secondary())
                .children(status_counts(shown.iter().copied(), 12.)),
        )
        .children(head_actions);
    // The lists' read failed: why, in their place (`WipSections`' alert).
    let failed = tab.shown_error(&tab.files_error).filter(|_| !closed && which != Which::Conflicted).cloned();
    let failed = failed.map(|e| crate::details::read_error(e).into_any_element());
    let body = section.filter(|_| !closed && failed.is_none()).map(|s| {
        let f = files.expect("a section has its files");
        // Unstaged lists the worktree's other files too, with View all files: its ruler shows where the changes are.
        let all_files = which == Which::Unstaged && f.wip.as_ref().is_some_and(|w| w.all_paths.is_some());
        let (mode, by_status) = (f.mode, f.by_status);
        let expanded = f.all_expanded(Some(which));
        let has_folders = s.rows.iter().any(|r| matches!(r, ListRow::Folder { .. }));
        let tool = |id: &'static str, glyph: &'static str, label: &'static str, on: bool, off: bool| {
            div()
                .id(id)
                .flex()
                .flex_none()
                .items_center()
                .gap(px(4.))
                .px(px(4.))
                .py(px(1.))
                .rounded(px(3.))
                .text_size(px(11.))
                .line_height(px(15.))
                .text_color(if on { theme::text_selected() } else { theme::text_secondary() })
                .when(off, |d| d.opacity(0.5))
                .when(!off, |d| {
                    d.cursor_pointer().hover(|d| d.text_color(theme::text_selected()).bg(theme::control_hover_bg()))
                })
                .child(icon(glyph, 12., if on { theme::text_selected() } else { theme::text_secondary() }))
                .child(label)
        };
        let lead = match mode {
            ListMode::Tree => tool(
                if which == Which::Unstaged {
                    "wip-collapse-u"
                } else if which == Which::Staged {
                    "wip-collapse-s"
                } else {
                    "wip-collapse-c"
                },
                if expanded { "chevrons-down-up" } else { "chevrons-up-down" },
                if expanded { "Collapse all" } else { "Expand all" },
                false,
                !has_folders,
            )
            .when(has_folders, |d| {
                d.on_click(cx.listener(move |this, _, _, cx| this.with_files(cx, |f| f.toggle_all_in(Some(which)))))
            }),
            ListMode::Path => tool(
                if which == Which::Unstaged {
                    "wip-sort-u"
                } else if which == Which::Staged {
                    "wip-sort-s"
                } else {
                    "wip-sort-c"
                },
                "arrow-down-wide-narrow",
                "Sort by status",
                f.by_status,
                false,
            )
            .on_click(cx.listener(move |this, _, _, cx| this.set_list_prefs(None, Some(!by_status), cx))),
        };
        let totals = (s.added > 0 || s.deleted > 0).then(|| {
            div()
                .ml_auto()
                .flex()
                .flex_none()
                .gap(px(4.))
                .text_size(px(12.))
                .when(s.added > 0, |d| {
                    d.child(div().text_color(theme::stats_added_bright()).child(format!("+{}", s.added)))
                })
                .when(s.deleted > 0, |d| {
                    d.child(div().text_color(theme::stats_deleted_bright()).child(format!("−{}", s.deleted)))
                })
        });
        let tool_line = (!s.rows.is_empty()).then(|| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .pl(px(5.))
                .pr(px(8.))
                .pt(px(2.))
                .pb(px(4.))
                .child(lead)
                .children(totals)
        });
        let id: &'static str = match which {
            Which::Conflicted => "wip-list-c",
            Which::Unstaged => "wip-list-u",
            Which::Staged => "wip-list-s",
        };
        let query = f.filter.trim().to_lowercase();
        let list = file_list(
            id,
            ListView {
                rows: s.rows.clone(),
                changes: f.changes.clone(),
                cursor: f.cursor.clone(),
                keys_here,
                selected: selected.clone(),
                query,
                panel_w,
                section: Some(which),
            },
            &s.list,
            cx,
        );
        div()
            .id(("wip-section-body", which.index()))
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    if which == Which::Conflicted {
                        return;
                    }
                    let weak = cx.weak_entity();
                    let rows = this.section_menu(which, &weak);
                    menu::open_context(rows, e.position, window, cx);
                }),
            )
            .children(tool_line)
            .children(
                tab.create_file
                    .as_ref()
                    .filter(|c| c.section == Some(which))
                    .map(|c| crate::manage::create_file_input(c, cx)),
            )
            .child(div().flex().flex_1().min_h_0().child(list).child(if all_files {
                let view = crate::details::FilesRulerView {
                    rows: s.rows.clone(),
                    changes: f.changes.clone(),
                    section: s.start..s.start + s.count,
                    cache: s.ruler.clone(),
                };
                crate::details::files_ruler(("wip-list-ruler", which.index()), view, &s.list)
            } else {
                crate::ui::scrollbar::vertical(("wip-list-bar", which.index()), &s.list.0.borrow().base_handle)
            }))
    });
    let el = div().flex().flex_col().min_h_0().overflow_hidden().child(head).children(body).children(failed);
    let el = match (closed, basis, conflicted_h) {
        (true, _, _) => el.flex_none(),
        // The split is Unstaged's share; Staged has the rest.
        (false, Some(b), _) if which != Which::Staged => el.flex_grow(0.).flex_shrink_0().flex_basis(relative(b)),
        (false, None, Some(h)) => el.flex_none().h(px(h)),
        _ => el.flex_1(),
    };
    Some(el.into_any_element())
}

impl GitVolt {
    /// A key on the Unstaged/Staged split (`SplitResizer`, `WIP_PANEL.step`). Whether it took it.
    fn wip_split_key(&mut self, k: &Keystroke, shown: f32, bounds: (f32, f32), cx: &mut Context<Self>) -> bool {
        let Some(r) = crate::details::split_key(shown, bounds, 0.05, SPLIT_DEFAULT, k) else { return false };
        self.wip_ratio = r;
        self.save_layout();
        cx.notify();
        true
    }
}

/// `wipSplitBounds`.
pub(crate) fn split_bounds(height: f32) -> (f32, f32) {
    if height <= 0. {
        return (0.1, 0.9);
    }
    let lo = (SPLIT_CHROME + SPLIT_MIN_ROWS * crate::metrics::file_row_h()) / height;
    if lo >= 0.5 { (0.5, 0.5) } else { (lo, 1. - lo) }
}

/// Undo and Redo for the staging log (`StagingUndoButtons`), in the file list's header and a WIP diff's toolbar.
pub(crate) fn staging_buttons(
    ids: (&'static str, &'static str),
    ctx: WriteCtx,
    staging: Option<&StagingUndoState>,
    committing: bool,
    cx: &mut Context<GitVolt>,
) -> Div {
    let view = |which: &str, label: Option<&String>| -> (String, bool) {
        if committing {
            return (COMMIT_QUEUED.to_string(), true);
        }
        if let Some(off) = staging.and_then(|s| s.off.clone()) {
            return (off, true);
        }
        match label {
            None => (format!("Nothing to {which} in staging"), true),
            Some(l) => (
                format!(
                    "{} {l} ({})",
                    if which == "undo" { "Undo" } else { "Redo" },
                    crate::commands::display_chord(if which == "undo" { "Mod+Z" } else { "Mod+Shift+Z" })
                ),
                false,
            ),
        }
    };
    let (u, r) =
        (view("undo", staging.and_then(|s| s.undo.as_ref())), view("redo", staging.and_then(|s| s.redo.as_ref())));
    let weak = cx.weak_entity();
    let (w1, c1, w2, c2) = (weak.clone(), ctx.clone(), weak, ctx);
    div()
        .flex()
        .flex_none()
        .gap(px(2.))
        .child(action_sized(ids.0, u.0, "undo-2", Tone::Plain, None, u.1, (20., 18.), move |_, cx| {
            let c = c1.clone();
            w1.update(cx, |v, cx| v.staging_undo(&c, false, cx)).ok();
        }))
        .child(action_sized(ids.1, r.0, "redo-2", Tone::Plain, None, r.1, (20., 18.), move |_, cx| {
            let c = c2.clone();
            w2.update(cx, |v, cx| v.staging_undo(&c, true, cx)).ok();
        }))
}

/// The whole panel for a WIP row.
pub(crate) fn wip_panel(
    v: &GitVolt,
    tab: &Tab,
    width: f32,
    height: f32,
    window: &Window,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    let (ratio, closed) = (v.wip_ratio, v.wip_closed);
    let selected = tab.diff.as_ref().map(|d| d.file.clone());
    let keys_here = tab.keys == KeyArea::Files;
    let count = tab.files.as_ref().filter(|f| f.wip.is_some()).map(|f| f.changed_paths().len());
    let worktree = tab.wip_worktree().unwrap_or_default().to_string();
    let count = count.unwrap_or_else(|| {
        tab.graph
            .as_ref()
            .and_then(|g| g.rows.iter().find(|r| r.worktree.as_deref() == Some(worktree.as_str())))
            .and_then(|r| r.wip.as_ref())
            .map_or(0, |w| w.files() as usize)
    });
    let branch: Option<SharedString> = tab.graph.as_ref().and_then(|g| g.worktree_branch(&worktree));
    // A linked worktree's name, its branch's tooltip.
    let name = tab
        .graph
        .as_ref()
        .and_then(|g| g.rows.iter().find(|r| r.worktree.as_deref() == Some(worktree.as_str())))
        .and_then(|r| r.wip.as_ref()?.name.clone());
    let ctx = tab.wip_ctx();
    let in_progress = tab.operation().is_some();
    let weak = cx.weak_entity();
    let discard_tip = if tab.wip.committing {
        COMMIT_QUEUED
    } else if tab.wip.discarding {
        DISCARDING
    } else if in_progress {
        "Abort instead"
    } else if count == 0 {
        "Nothing to discard"
    } else {
        "Discard all changes"
    };
    let discard_off = tab.wip.committing || tab.wip.discarding || in_progress || count == 0;
    // What the armed label covers dims underneath (`data-arm-dim`).
    let armed = crate::ui::arm::armed_control(cx).is_some_and(|k| k == "wip-discard-all");
    let header = div()
        .flex()
        .flex_none()
        .h(px(crate::metrics::panel_bar_h()))
        .items_center()
        .gap(px(6.))
        .px(px(12.))
        .border_b_1()
        .border_color(theme::section_border())
        .child(div().flex().flex_1().min_w(px(22.)).when_some(ctx.clone(), |d, ctx| {
            let w = weak.clone();
            d.child(crate::ui::anchor(
                "wip-discard-all",
                action_sized(
                    "wip-discard-all-btn",
                    discard_tip,
                    "trash-2",
                    Tone::Danger,
                    None,
                    discard_off,
                    (20., 18.),
                    move |window, cx| {
                        let ctx = ctx.clone();
                        let origin =
                            ArmOrigin::Control { key: "wip-discard-all".into(), cover: None, grow_right: Some(true) };
                        w.update(cx, |v, cx| v.discard_all(ctx, origin, window, cx)).ok();
                    },
                ),
            ))
        }))
        .child(
            // In a narrow panel the branch gives way, with an ellipsis (`.wip-branch`).
            div()
                .flex()
                .min_w_0()
                .items_center()
                .gap(px(4.))
                .whitespace_nowrap()
                .when(armed, |d| d.opacity(0.3))
                .child(
                    div().flex_none().child(format!("{count} file {}", if count == 1 { "change" } else { "changes" })),
                )
                .when_some(branch, |d, b| {
                    d.child(div().flex_none().child("on")).child(tip(
                        name.map_or(SharedString::default(), |n| format!("Worktree {n}").into()),
                        div()
                            .min_w_0()
                            .px(px(6.))
                            .rounded(px(3.))
                            .bg(theme::mix(theme::blue(), 0.3, transparent_black()))
                            .text_color(theme::text_selected())
                            .truncate()
                            .child(b),
                    ))
                }),
        )
        .child(
            div().flex().flex_1().min_w(px(22.)).justify_end().when(armed, |d| d.opacity(0.3)).child(tip(
                "Filter files",
                div()
                    .id("wip-filter-toggle")
                    .flex()
                    .size(px(22.))
                    .items_center()
                    .justify_center()
                    .rounded(px(3.))
                    .cursor_pointer()
                    .when(tab.wip.filter_open, |d| d.bg(theme::selected_row()))
                    .hover(|d| d.bg(theme::hover_row()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let Some(tab) = this.tabs.get(this.active) else { return };
                        let (id, open) = (tab.id, tab.wip.filter_open);
                        this.toggle_wip_filter(id, !open, cx);
                    }))
                    .child(icon("funnel", 14., theme::text_secondary())),
            )),
        );
    let mode = tab.files.as_ref().map_or(ListMode::Tree, |f| f.mode);
    let staging_buttons = ctx.clone().map(|ctx| {
        staging_buttons(
            ("wip-staging-undo", "wip-staging-redo"),
            ctx,
            v.ops.staging(tab.id, tab.wip_worktree().unwrap_or_default()),
            tab.wip.committing,
            cx,
        )
    });
    let all_on = tab.wip.all_files;
    let narrow = width <= crate::details::NARROW_TOOLBAR;
    let view_bar = div()
        .relative()
        .flex()
        .flex_none()
        .h(px(VIEW_BAR_H))
        .items_center()
        .justify_center()
        .px(px(12.))
        .child(
            div().absolute().left(px(12.)).top_0().bottom_0().flex().items_center().child(tip(
                "Every tracked file of the working tree, not only the changed ones",
                div()
                    .id("wip-all-files")
                    .cursor_pointer()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(4.))
                    .when(narrow, |d| d.px(px(6.)))
                    .when(!narrow, |d| d.pl(px(5.)).pr(px(8.)))
                    .py(px(2.))
                    .border_1()
                    .border_color(theme::section_border())
                    .rounded(px(4.))
                    .text_color(if all_on { theme::text_selected() } else { theme::text_secondary() })
                    .when(all_on, |d| d.bg(theme::selected_row()))
                    .hover(|d| d.text_color(theme::text_selected()))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_wip_all_files(cx)))
                    .child(icon(
                        "folder-open",
                        12.,
                        if all_on { theme::text_selected() } else { theme::text_secondary() },
                    ))
                    .when(!narrow, |d| d.child("View all files")),
            )),
        )
        .child(segmented(vec![
            tip(
                crate::details::PATH_TIP,
                segment_with_icon("wip-path", "list", "Path", mode == ListMode::Path, narrow)
                    .on_click(cx.listener(|this, _, _, cx| this.set_list_prefs(Some(ListMode::Path), None, cx))),
            )
            .into_any_element(),
            tip(
                crate::details::TREE_TIP,
                segment_with_icon("wip-tree", "list-tree", "Tree", mode == ListMode::Tree, narrow)
                    .on_click(cx.listener(|this, _, _, cx| this.set_list_prefs(Some(ListMode::Tree), None, cx))),
            )
            .into_any_element(),
        ]))
        .child(div().absolute().right(px(12.)).top_0().bottom_0().flex().items_center().children(staging_buttons));
    let filter_row = tab.wip.filter_open.then(|| {
        let input = tab.wip.filter.clone();
        let clear = input.clone();
        let id = tab.id;
        let w = weak.clone();
        div().flex().flex_none().px(px(8.)).py(px(4.)).child(
            crate::ui::controls::clearable(
                "wip-filter",
                &input,
                move |_, cx| {
                    clear.update(cx, |i, cx| i.set_text("", cx));
                    w.update(cx, |v, cx| v.wip_filter_changed(id, cx)).ok();
                },
                window,
                cx,
            )
            .h(px(24.))
            .text_size(px(12.)),
        )
    });
    let all_files_error = tab.wip.all_files_error.clone().filter(|_| all_on).map(|e| {
        div()
            .id("wip-tree-error")
            .role(Role::Alert)
            .flex()
            .flex_none()
            .gap(px(6.))
            .px(px(12.))
            .py(px(4.))
            .text_size(px(12.))
            .text_color(theme::text_secondary())
            .child(format!("Couldn't list all files: {e}"))
            .child(div().id("wip-tree-retry").cursor_pointer().text_color(theme::blue()).child("Retry").on_click(
                cx.listener(|this, _, _, cx| {
                    let Some(repo) = this.tabs.get(this.active).map(|t| t.id) else { return };
                    if let Some(tab) = this.tabs.get_mut(this.active) {
                        tab.wip.all_files_error = None;
                    }
                    this.read_worktree_paths(repo, cx);
                    cx.notify();
                }),
            ))
    });
    let both = !closed[1] && !closed[2];
    let split_h = crate::ui::Ui::get(cx).anchor("wip-split").map_or(0., |b| b.size.height.as_f32());
    let (lo, hi) = split_bounds(split_h);
    let shown = ratio.clamp(lo, hi);
    let conflicted_rows =
        tab.files.as_ref().and_then(|f| f.wip.as_ref()).map_or(0, |w| w.section(Which::Conflicted).rows.len());
    let conflicted_h = (26. + 25. + conflicted_rows as f32 * crate::metrics::file_row_h())
        .min((height / 3.).max(2. * crate::metrics::file_row_h() + 25.));
    let conflicted = section_view(
        Which::Conflicted,
        tab,
        keys_here,
        selected.clone(),
        width,
        closed[0],
        None,
        Some(conflicted_h),
        cx,
    );
    let unstaged = section_view(
        Which::Unstaged,
        tab,
        keys_here,
        selected.clone(),
        width,
        closed[1],
        both.then_some(shown),
        None,
        cx,
    );
    let split_focus = v.edge_focus[4].clone();
    let lit = split_focus.is_focused(window) && window.last_input_was_keyboard()
        || matches!(v.side_drag, crate::sidebar::SideDrag::WipSplit { .. });
    let resizer = both.then(|| {
        crate::ui::tooltip::resize_tip(
            div()
                .id("wip-split-resizer")
                .role(Role::Splitter)
                .aria_label("Resize unstaged and staged files")
                .relative()
                .flex_none()
                .h(px(5.))
                .my(px(-2.))
                .cursor(CursorStyle::ResizeUpDown)
                .group("wip-split-resizer")
                .track_focus(&split_focus)
                .on_key_down(cx.listener(move |this, e: &KeyDownEvent, _, cx| {
                    if this.wip_split_key(&e.keystroke, shown, (lo, hi), cx) {
                        cx.stop_propagation();
                    }
                }))
                // ↑ and ↓ are the app's actions before they're keys.
                .on_action(cx.listener(move |this, _: &crate::app::SelectNext, _, cx| {
                    this.wip_split_key(&Keystroke::parse("down").expect("a key"), shown, (lo, hi), cx);
                }))
                .on_action(cx.listener(move |this, _: &crate::app::SelectPrevious, _, cx| {
                    this.wip_split_key(&Keystroke::parse("up").expect("a key"), shown, (lo, hi), cx);
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        window.focus(&this.edge_focus[4], cx);
                        if e.click_count == 2 {
                            this.wip_ratio = SPLIT_DEFAULT;
                            this.save_layout();
                            cx.notify();
                            return;
                        }
                        this.side_drag = crate::sidebar::SideDrag::WipSplit { y: e.position.y.as_f32(), ratio: shown };
                    }),
                )
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .top(px(2.))
                        .h(px(1.))
                        .bg(theme::section_border())
                        .when(lit, |d| d.top(px(1.)).h(px(3.)).bg(theme::resize_edge()))
                        .group_hover("wip-split-resizer", |d| d.top(px(1.)).h(px(3.)).bg(theme::resize_edge())),
                ),
        )
    });
    let staged =
        section_view(Which::Staged, tab, keys_here, selected, width, closed[2], both.then_some(shown), None, cx);
    let split = crate::ui::anchor(
        "wip-split",
        div().flex().flex_col().flex_1().min_h_0().children(unstaged).children(resizer).children(staged),
    );
    let commit_box = crate::commit_box::commit_box(v, tab, height, window, cx);
    div()
        .relative()
        .flex()
        .flex_col()
        .flex_none()
        .w(px(width + 1.))
        .h_full()
        .min_h_0()
        .bg(theme::panel_bg())
        .border_l_1()
        .border_color(theme::section_border())
        .child(header)
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .child(view_bar)
                .children(filter_row)
                .children(all_files_error)
                .children(conflicted)
                .child(split),
        )
        .child(commit_box)
        .child(crate::details::details_resizer(
            width,
            matches!(v.side_drag, crate::sidebar::SideDrag::Details { .. }),
            &v.edge_focus[1],
            cx,
        ))
        .into_any_element()
}
