//! The diff panel: its header, toolbar, and the rows, drawn with Monaco's metrics from the web UI
//! (`ui/src/diff/{DiffPanel,DiffToolbar,options}`). Each row is shaped and painted when it's on
//! screen; GPUI keeps what it shaped from frame to frame.

use super::hex::hex_body;
use super::image::{IMAGE_TOOLBAR_H, image_body};
use super::model::*;
use crate::app::{GitVolt, KeyArea, Tab, icon};
use crate::details::{UNCHANGED, segment, segmented, status_icon};
use crate::format::format_bytes;
use crate::history::{NO_BINARY_BLAME, NO_HISTORY, NO_LFS_BLAME};
use crate::theme;
use gpui::prelude::*;
use gpui::*;
use serde_json::Value;
use std::cell::Cell;

mod actions;
mod bands;
mod caret;
#[cfg(test)]
mod changelog_tests;
#[cfg(test)]
mod cursor_tests;
mod data;
#[cfg(test)]
mod hscroll_tests;
#[cfg(test)]
mod keys_tests;
mod layout;
#[cfg(test)]
mod lopsided_tests;
mod mouse;
mod occurrences;
#[cfg(test)]
mod occurrences_tests;
mod paint;
#[cfg(test)]
mod reference_tests;
#[cfg(test)]
mod scroll_tests;
mod selection;
mod state;
mod strip;

pub(crate) use caret::{CaretMove, TextKey, text_key};
pub(crate) use data::{DiffData, Texts, ViewKind, load_saved_prefs};
pub(crate) use mouse::{text_menu_key, word_at};
pub(crate) use occurrences::word_at as word_touching;
pub(crate) use paint::runs;
use paint::text_area;
pub(crate) use paint::{mono, num_w};
pub(crate) use state::{DiffState, Drag, HPane, MONACO_WHEEL, Notice, ReviewState, Selection, TextPos, ToolbarKind};
pub(crate) use strip::{left_edge, strip_drag, strip_events};
use strip::{minimap, minimap_width, ruler, scrollbar};

const SIGN_W: f32 = 18.;

/// A part of a frame, timed in test builds for `scroll_tests`' bench; in the app's, only `f`.
#[inline(always)]
fn timed<R>(stage: &'static str, f: impl FnOnce() -> R) -> R {
    #[cfg(test)]
    let at = std::time::Instant::now();
    let out = f();
    #[cfg(test)]
    scroll_tests::note(stage, at.elapsed());
    #[cfg(not(test))]
    let _ = stage;
    out
}

thread_local! {
    /// The diff's mode, Ignore whitespace and Word wrap as last picked, for the next diff opened with none open (the web
    /// keeps them app-wide in `diffPrefs`). Read from and saved to the layout file's `prefs` (`GitVolt::remember_diff_prefs`).
    static SAVED_PREFS: Cell<(Mode, bool, bool)> = const { Cell::new((Mode::Inline, false, false)) };
}

/// File View's column between the numbers and the text: the fold chevrons.
const FOLD_W: f32 = 26.;
/// JetBrains Mono's advance at `crate::metrics::editor_font_size()`; lines wrap by it.
/// Monaco's hidden-lines row.
const HIDDEN_H: f32 = 24.;
/// The minimap's scale: a character is 1 px wide, a line 2 px high.
const MINIMAP_LINE: f32 = 2.;
const MINIMAP_MAX: f32 = 120.;
const SCROLLBAR_W: f32 = 10.;
pub(crate) const RULER_W: f32 = 30.;
/// A split's left pane has more margin before its text than the right one (Monaco's).
pub(crate) const SPLIT_LEFT_MARGIN: f32 = 18.;
const TOOLBAR_H: f32 = 33.;
const TOOLBAR_NARROW: f32 = 900.;
/// The core's ceiling for a forced read (`MAX_FORCED_BYTES`): a side over it stays too large.
const FORCED_CEILING: &str = "64 MB";
/// The disabled Inline button's tooltip over a binary.
const BINARY_MODE_TIP: &str = "A binary file always shows side by side: hex and text, old and new";
pub(crate) const FONT: &str = "JetBrains Mono";

/// How many lines are coloured at a time, and held per entry of `Highlight`.
const COLOUR_CHUNK: usize = 128;

/// A press in a view that isn't the code's: the file's keys are the ones that apply, as over the code.
fn takes_keys(body: AnyElement, cx: &mut Context<GitVolt>) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .capture_any_mouse_down(cx.listener(|this, _, _, _| {
            if let Some(tab) = this.tabs.get_mut(this.active) {
                tab.keys = KeyArea::Diff;
            }
        }))
        .child(body)
        .into_any_element()
}

pub(crate) fn edit_keys_of(el: Stateful<Div>, cx: &mut Context<GitVolt>) -> Stateful<Div> {
    GitVolt::editor_keys(el, cx)
}

fn message(diff: &DiffState, cx: &mut Context<GitVolt>) -> impl IntoElement + use<> {
    let base = div()
        .flex()
        .flex_col()
        .flex_1()
        .items_center()
        .justify_center()
        .gap(px(8.))
        .text_color(theme::text_secondary());
    match &diff.notice {
        Some(Notice::Failed(e)) => base.child(e.clone()),
        Some(Notice::TooLarge { old, new, forced }) => {
            let sizes =
                super::image::arrowed(vec![format_bytes(*old), format_bytes(*new)]).text_color(theme::text_disabled());
            if *forced {
                return base.child(format!("Too large to show — over {FORCED_CEILING} per side")).child(sizes);
            }
            base.child("Large file — load anyway?").child(sizes).child(
                div()
                    .id("load-anyway")
                    .px(px(10.))
                    .py(px(3.))
                    .rounded(px(4.))
                    .bg(theme::blue())
                    .text_color(theme::text_on_accent())
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.with_diff(cx, |d| d.notice = Some(Notice::Loading));
                        this.read_contents(true, cx);
                    }))
                    .child("Load anyway"),
            )
        }
        Some(Notice::Held(size)) => base.child("Large file on another machine — load it?").child(
            div()
                .id("load-held")
                .px(px(10.))
                .py(px(3.))
                .rounded(px(4.))
                .bg(theme::blue())
                .text_color(theme::text_on_accent())
                .cursor_pointer()
                .on_click(cx.listener(|this, _, _, cx| this.load_held(cx)))
                .child(held_label(*size)),
        ),
        Some(Notice::Deleted) => base.child(format!("{} was deleted in this commit", diff.file.path)),
        Some(Notice::Lfs(_)) => base,
        Some(Notice::Loading) if diff.slow.1 => base.child("Loading…"),
        _ => base,
    }
}

/// A held preview's button: "Load (2.3 MB)".
pub(crate) fn held_label(size: u64) -> String {
    format!("Load ({})", format_bytes(Some(size)))
}

pub(crate) fn header(diff: &DiffState, cx: &mut Context<GitVolt>) -> impl IntoElement + use<> {
    let dirty = diff.editing_dirty();
    let can_save = diff.edit.is_some();
    let path = diff.file.path.as_ref();
    let old_path = diff.file.old_path.as_deref().filter(|o| *o != path);
    // A rename: the folders both share, then `old ⇒ new`, only the new name lit.
    let (crumbs, name) = match old_path {
        Some(old) => {
            let [common, old, new_dir, name] = crate::details::rename_parts(old, path);
            (vec![common, old, " ⇒ ".to_string(), new_dir], name)
        }
        None => match path.rsplit_once('/') {
            Some((d, n)) => (vec![format!("{d}/")], n.to_string()),
            None => (Vec::new(), path.to_string()),
        },
    };
    // Its tooltip: the path, or a rename's card (the file list's).
    let path_tip = |child: Stateful<Div>| match old_path {
        Some(old) => {
            let (path, old) = (path.to_string(), old.to_string());
            crate::ui::tooltip::Anchor::new(child)
                .card(format!("diff-path:{old}:{path}"), move |_, _| crate::details::path_tip(&path, Some(&old), None))
        }
        None => crate::ui::tooltip::tip(path.to_string(), child),
    };
    let (glyph, color) = status_icon(diff.file.status);
    let encoding = diff
        .data
        .as_ref()
        .map(|d| d.encoding.clone())
        .or(diff.pdf.as_ref().map(|p| p.encoding.clone()))
        .unwrap_or_default();
    let file = diff.view == ViewKind::File;
    let binary = diff
        .hex
        .as_ref()
        .filter(|_| diff.image.is_none() && diff.pdf.is_none() && diff.media.is_none())
        .map(|h| (h.data.summary(file), h.data.capped_note(file)));
    let image_cap = diff
        .hex
        .as_ref()
        .filter(|_| diff.image.as_ref().is_some_and(|i| i.source_on))
        .and_then(|h| h.data.capped_note(file));
    let busy = diff.slow.0 && diff.notice == Some(Notice::Loading);
    div()
        .relative()
        .flex()
        .flex_none()
        .h(px(crate::metrics::panel_bar_h()))
        .items_center()
        .gap(px(10.))
        .pl(px(12.))
        .pr(px(8.))
        .bg(theme::file_bar_bg())
        .border_b_1()
        .border_color(theme::section_border())
        .child(icon(glyph, 14., color))
        .child(
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .child(path_tip(
                    div()
                        .id("diff-path")
                        .flex()
                        .flex_none()
                        .whitespace_nowrap()
                        .children(
                            crumbs
                                .into_iter()
                                .filter(|c| !c.is_empty())
                                .map(|c| div().flex_none().text_color(theme::text_normal()).child(c)),
                        )
                        .child(
                            div()
                                .flex_none()
                                .font_weight(FontWeight::BOLD)
                                .text_color(theme::text_selected())
                                .child(name),
                        ),
                ))
                .when(dirty, |d| {
                    d.child(div().flex_none().ml(px(6.)).mr(px(4.)).text_color(theme::orange()).child("●"))
                }),
        )
        .child(div().flex_none().text_size(px(11.)).text_color(theme::text_secondary()).child(encoding))
        .when_some(binary, |d, (sizes, capped)| {
            let mut summary = div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(4.))
                .text_size(px(12.))
                .text_color(theme::text_secondary())
                .child("Binary ·");
            for (i, size) in sizes.into_iter().enumerate() {
                if i > 0 {
                    summary = summary.child(icon("arrow-right", 12., theme::text_secondary()));
                }
                summary = summary.child(size);
            }
            d.child(summary).when_some(capped, |d, note| {
                d.child(div().flex_none().text_size(px(12.)).text_color(theme::text_normal()).child(note))
            })
        })
        .when_some(image_cap, |d, note| {
            d.child(div().flex_none().text_size(px(12.)).text_color(theme::text_normal()).child(note))
        })
        .when(can_save, |d| {
            d.child(crate::ui::tooltip::tip(
                format!("Save ({})", crate::commands::display_chord("Mod+S")),
                div()
                    .id("diff-save")
                    .flex_none()
                    .px(px(10.))
                    .py(px(3.))
                    .rounded(px(4.))
                    .bg(theme::blue())
                    .text_color(theme::text_on_accent())
                    .when(!dirty, |d| d.opacity(0.5))
                    .when(dirty, |d| {
                        d.cursor_pointer().on_click(cx.listener(|this, _, _, cx| this.save_working_copy(None, cx)))
                    })
                    .child("Save"),
            ))
        })
        .child(crate::ui::tooltip::tip(
            "Close (Esc)",
            div()
                .id("diff-close")
                .flex()
                .flex_none()
                .size(px(20.))
                .items_center()
                .justify_center()
                .rounded(px(3.))
                .cursor_pointer()
                .hover(|d| d.bg(theme::control_hover_bg()))
                .on_click(cx.listener(|this, _, _, cx| this.close_file(cx)))
                .child(icon("x", 14., theme::text_secondary())),
        ))
        // Still, as the file list's "Loading all files" line.
        .when(busy, |d| {
            d.child(div().absolute().left_0().right_0().bottom(px(-1.)).h(px(2.)).bg(theme::blue()).opacity(0.5))
        })
}

pub(crate) fn toolbar(
    diff: &DiffState,
    kind: ToolbarKind,
    width: f32,
    cx: &mut Context<GitVolt>,
) -> impl IntoElement + use<> {
    use crate::ui::tooltip::tip;
    let in_diff = diff.view == ViewKind::Diff;
    // An added file's Diff View shows every line added; an unchanged one has nothing to diff against.
    let can_diff = diff.file.status != UNCHANGED;
    let view_button =
        |id: &'static str, label: &'static str, kind: ViewKind, on: bool, enabled: bool, cx: &mut Context<GitVolt>| {
            segment(id, label, on, enabled)
                .when(enabled, |d| {
                    d.on_click(cx.listener(move |this, _, _, cx| {
                        let before = this
                            .tabs
                            .get(this.active)
                            .and_then(|t| t.diff.as_ref())
                            .map(|d| super::edit::sides_for(&d.file, d.view));
                        this.with_diff(cx, |d| {
                            d.view = kind;
                            d.hscroll = 0.;
                            d.relayout();
                        });
                        let after = this
                            .tabs
                            .get(this.active)
                            .and_then(|t| t.diff.as_ref())
                            .map(|d| super::edit::sides_for(&d.file, d.view));
                        if before != after {
                            this.with_diff(cx, |d| {
                                d.generation += 1;
                                d.keep_scroll();
                            });
                            this.read_contents(false, cx);
                        }
                        this.sync_markdown(cx);
                    }))
                })
                .into_any_element()
        };
    let rendered_now = diff.shows_rendered(cx);
    let table_now = in_diff && diff.shows_table();
    let mode_button = |id: &'static str, label: &'static str, mode: Mode, cx: &mut Context<GitVolt>| {
        let enabled = in_diff && diff.hex.is_none();
        // A binary always shows side by side: Inline says so.
        if diff.hex.is_some() && mode == Mode::Inline {
            return tip(BINARY_MODE_TIP, segment(id, label, diff.mode == mode, false)).into_any_element();
        }
        // A table diff lines rows up in one column: no mode is on, and each says why it's off.
        if table_now {
            return tip(crate::delimited::TABLE_MODE_TIP, segment(id, label, false, false)).into_any_element();
        }
        // A rendered diff is Split or one column: a Hunk pick shows it as Inline, and Hunk says why it's off.
        if rendered_now && mode == Mode::Hunk {
            return tip(crate::md::files::RENDERED_HUNK_TIP, segment(id, label, false, false)).into_any_element();
        }
        let on = if rendered_now && diff.mode == Mode::Hunk { mode == Mode::Inline } else { diff.mode == mode };
        segment(id, label, on, enabled)
            .when(enabled, |d| {
                d.on_click(cx.listener(move |this, _, _, cx| {
                    this.with_diff(cx, |d| {
                        d.mode = mode;
                        d.hscroll = 0.;
                        d.relayout();
                    });
                    this.sync_markdown(cx);
                }))
            })
            .into_any_element()
    };
    let icon_button = |id: &'static str, name: &'static str, pressed: bool, enabled: bool| {
        let color = if pressed { theme::text_selected() } else { theme::text_secondary() };
        div()
            .id(id)
            .flex()
            .flex_none()
            .size(px(22.))
            .items_center()
            .justify_center()
            .rounded(px(3.))
            .when(pressed, |d| d.bg(theme::selected_row()))
            .when(enabled, |d| d.cursor_pointer().hover(|d| d.bg(theme::hover_row())))
            .when(!enabled, |d| d.opacity(0.4))
            .child(icon(name, 14., color))
    };
    let rendered = diff.shows_rendered(cx);
    let md_changes = diff.md.as_ref().is_some_and(|m| !m.view.read(cx).state.borrow().laid_marks().0.is_empty());
    let table_changes = table_now
        && diff.table_shown().is_some_and(|s| matches!(&*s, crate::delimited::Shown::Diff(d) if !d.changes.is_empty()));
    let can_step = in_diff
        && if table_now {
            table_changes
        } else if rendered {
            md_changes
        } else {
            !diff.changes.is_empty()
        };
    let binary = diff.shows_binary();
    let (blame_tip, history_tip) = match has_history_of(&kind) {
        false => (NO_HISTORY.to_string(), NO_HISTORY.to_string()),
        true => (
            if diff.lfs {
                NO_LFS_BLAME.to_string()
            } else if binary {
                NO_BINARY_BLAME.to_string()
            } else {
                format!("Show who last changed each line of {}", diff.file.path)
            },
            format!("Show the commits that changed {}", diff.file.path),
        ),
    };
    let can_blame = has_history_of(&kind) && !binary && !diff.lfs;
    let (panel, has_history) = match &kind {
        ToolbarKind::Panel { has_history, .. } => (true, *has_history),
        ToolbarKind::History(_) => (false, false),
    };
    let (views, open_in, staging) = match kind {
        ToolbarKind::History(views) => (views, None, None),
        ToolbarKind::Panel { open_in, staging, .. } => (
            segmented(vec![
                view_button("view-file", "File View", ViewKind::File, !in_diff, true, cx),
                view_button("view-diff", "Diff View", ViewKind::Diff, in_diff, can_diff, cx),
            ])
            .into_any_element(),
            open_in,
            staging,
        ),
    };
    // File View hides what never applies there; File History keeps it in place, off.
    let diff_tools = in_diff || !panel;
    let hex = diff.hex.is_some();
    // Not for an image, unless it's an SVG's Source, which is a text diff.
    let text_tools = diff.image.as_ref().is_none_or(|i| i.source_on) && diff.pdf.is_none() && diff.media.is_none();
    div()
        .flex()
        .flex_none()
        .h(px(TOOLBAR_H))
        .items_center()
        .gap(px(6.))
        .px(px(8.))
        .bg(theme::app_bg())
        .border_b_1()
        .border_color(theme::section_border())
        // Too narrow for three columns, the view switch isn't centred.
        .child(div().flex().when(width > TOOLBAR_NARROW, |d| d.flex_1()).children(open_in))
        .child(views)
        .child(
            div()
                .flex()
                .flex_1()
                .justify_end()
                .items_center()
                .gap(px(10.))
                .when(crate::md::files::is_markdown(&diff.file), |d| d.child(crate::md::files::view_toggle(diff, cx)))
                .when(crate::delimited::delimiter_for(&diff.file, diff.view).is_some(), |d| {
                    d.child(crate::delimited::view_toggle(diff, cx))
                })
                .children(staging)
                .when(panel, |d| {
                    d.child(segmented(vec![
                        tip(
                            blame_tip,
                            segment("blame", "Blame", false, can_blame).when(can_blame, |d| {
                                d.on_click(cx.listener(|this, _, _, cx| this.open_history(true, cx)))
                            }),
                        )
                        .into_any_element(),
                        tip(
                            history_tip,
                            segment("history", "History", false, has_history).when(has_history, |d| {
                                d.on_click(cx.listener(|this, _, _, cx| this.open_history(false, cx)))
                            }),
                        )
                        .into_any_element(),
                    ]))
                })
                .when(diff_tools && text_tools, |d| {
                    d.child(
                        div()
                            .flex()
                            .gap(px(2.))
                            .child(tip(
                                if can_step { "Previous change (Shift+F7)" } else { "" },
                                icon_button("change-prev", "arrow-up", false, can_step).when(can_step, |d| {
                                    d.on_click(cx.listener(|this, _, _, cx| this.step_change(false, cx)))
                                }),
                            ))
                            .child(tip(
                                if can_step { "Next change (F7)" } else { "" },
                                icon_button("change-next", "arrow-down", false, can_step).when(can_step, |d| {
                                    d.on_click(cx.listener(|this, _, _, cx| this.step_change(true, cx)))
                                }),
                            )),
                    )
                    .child(segmented(vec![
                        mode_button("mode-hunk", "Hunk", Mode::Hunk, cx),
                        mode_button("mode-inline", "Inline", Mode::Inline, cx),
                        mode_button("mode-split", "Split", Mode::Split, cx),
                    ]))
                })
                .when(text_tools, |d| {
                    d.child(
                        div()
                            .flex()
                            .gap(px(2.))
                            .when(diff_tools && table_now, |d| {
                                d.child(tip(
                                    crate::delimited::TABLE_WHITESPACE_TIP,
                                    icon_button("ignore-ws", "pilcrow", diff.ignore_whitespace, false),
                                ))
                            })
                            .when(diff_tools && rendered && !table_now, |d| {
                                d.child(tip(
                                    crate::md::files::RENDERED_WHITESPACE_TIP,
                                    icon_button("ignore-ws", "pilcrow", diff.ignore_whitespace, false),
                                ))
                            })
                            .when(diff_tools && !rendered && !table_now, |d| {
                                d.child(tip(
                                    if in_diff && !hex { "Ignore leading and trailing whitespace" } else { "" },
                                    icon_button("ignore-ws", "pilcrow", diff.ignore_whitespace, in_diff && !hex)
                                        .when(in_diff && !hex, |d| {
                                            d.on_click(cx.listener(|this, _, _, cx| this.toggle_whitespace(cx)))
                                        }),
                                ))
                            })
                            .when(table_now, |d| {
                                d.child(tip(
                                    crate::delimited::TABLE_WRAP_TIP,
                                    icon_button("wrap", "text-wrap", diff.wrap, false),
                                ))
                            })
                            .when(rendered && !table_now, |d| {
                                d.child(tip(
                                    crate::md::files::RENDERED_WRAP_TIP,
                                    icon_button("wrap", "text-wrap", diff.wrap, false),
                                ))
                            })
                            .when(!rendered && !table_now, |d| {
                                d.child(tip(
                                    if hex { "" } else { "Word wrap" },
                                    icon_button("wrap", "text-wrap", diff.wrap, !hex).when(!hex, |d| {
                                        d.on_click(cx.listener(|this, _, _, cx| {
                                            this.with_diff(cx, |d| {
                                                d.keep_place();
                                                d.wrap = !d.wrap;
                                                d.hscroll = 0.;
                                            });
                                        }))
                                    }),
                                ))
                            }),
                    )
                }),
        )
}

fn has_history_of(kind: &ToolbarKind) -> bool {
    matches!(kind, ToolbarKind::Panel { has_history: true, .. })
}

/// The text's body in a panel `width` by `height` px: what `ensure_layout` lays out.
pub(crate) fn body_size(diff: &DiffState, width: f32, height: f32) -> (f32, f32) {
    // `height`: what's under the panel's header.
    if diff.pdf.is_some() || diff.media.is_some() {
        let bar = if diff.pdf.is_some() { crate::pdf::TOOLBAR_H } else { crate::media::TOOLBAR_H };
        if diff.pdf.as_ref().is_some_and(|p| p.source_on) || diff.media.as_ref().is_some_and(|m| m.source_on) {
            return (width - RULER_W, height - TOOLBAR_H - bar);
        }
        return (width, height - TOOLBAR_H - bar);
    }
    if let Some(image) = diff.image.as_ref().filter(|i| !i.source_on) {
        let _ = image;
        return (width, height - TOOLBAR_H - IMAGE_TOOLBAR_H);
    }
    let height = height - if diff.image.is_some() { IMAGE_TOOLBAR_H } else { 0. };
    if diff.hex.is_some() {
        return (width - RULER_W, height - TOOLBAR_H);
    }
    let right = match diff.view {
        ViewKind::File => minimap_width(width) + SCROLLBAR_W,
        ViewKind::Diff if diff.split() => RULER_W,
        ViewKind::Diff => RULER_W + SCROLLBAR_W,
    };
    (
        width - right,
        height - TOOLBAR_H - if diff.data.as_ref().is_some_and(|d| d.eol_only.is_some()) { 26. } else { 0. },
    )
}

/// The panel for `tab`'s open file, `width` px wide.
pub(crate) fn diff_panel(
    tab: &Tab,
    width: f32,
    last_opener: Option<&str>,
    undo: Option<&gitvolt_core::write::types::StagingUndoState>,
    window: &Window,
    cx: &mut Context<GitVolt>,
) -> Option<AnyElement> {
    let diff = tab.diff.as_ref()?;
    diff.has_keys.set(tab.keys == KeyArea::Diff);
    if crate::merge::is_conflict(&diff.file) {
        return Some(crate::merge::view::merge_panel(tab, diff, tab.merge.as_ref(), window, cx));
    }
    let staging = tab.wip_ctx().map(|ctx| {
        crate::wip::staging_buttons(("diff-staging-undo", "diff-staging-redo"), ctx, undo, tab.wip.committing, cx)
            .into_any_element()
    });
    let open_in = crate::open_in::open_in_button(tab, last_opener, cx);
    let media_open_in = if diff.media.is_some() { crate::open_in::open_in_button(tab, last_opener, cx) } else { None };
    let find = tab.find.open.then(|| {
        // Over the side it searches, as Monaco's widget is over its editor: Split's old side ends mid-body.
        let right = match diff.view {
            ViewKind::File => minimap_width(width),
            _ if diff.find_old_side() => (RULER_W + (width - RULER_W) / 2.)
                .min(width - crate::find::EDITOR_BOX_W - crate::find::EDITOR_BOX_GAP)
                .max(RULER_W),
            _ => RULER_W,
        };
        crate::find::editor_find(&tab.find, 74., right, window, cx)
    });
    Some(
        div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .bg(theme::app_bg())
            .child(header(diff, cx))
            .child(toolbar(
                diff,
                ToolbarKind::Panel {
                    has_history: crate::history::start_of(tab, &diff.file).is_some(),
                    open_in,
                    staging,
                },
                width,
                cx,
            ))
            .child(diff_body(diff, width, &tab.zoom_input, media_open_in, cx))
            .children(find)
            .into_any_element(),
    )
}

/// What's under the toolbar, in an editor `width` px wide.
pub(crate) fn diff_body(
    diff: &DiffState,
    width: f32,
    zoom_input: &Entity<crate::ui::input::TextInput>,
    open_in_el: Option<AnyElement>,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    if let Some(Notice::Lfs(missing)) = &diff.notice {
        return crate::lfs::lfs_placeholder(missing, diff.lfs_pointer, diff.lfs_busy, diff.lfs_no_git, cx);
    }
    let file = diff.view == ViewKind::File;
    if let Some(image) = &diff.image {
        let source = match (image.source_on, image.svg, &diff.hex) {
            (false, ..) => None,
            (_, true, _) => Some(text_body(diff, width, cx)),
            (_, _, Some(hex)) => Some(hex_body(diff, hex, cx)),
            _ => Some(message(diff, cx).into_any_element()),
        };
        return image_body(image, file, source, zoom_input, cx);
    }
    if let Some(pdf) = &diff.pdf {
        let source = diff.hex.as_ref().filter(|_| pdf.source_on).map(|h| hex_body(diff, h, cx));
        return takes_keys(crate::pdf::pdf_body(pdf, source, cx), cx);
    }
    if let Some(media) = &diff.media {
        let source = diff.hex.as_ref().filter(|_| media.source_on).map(|h| hex_body(diff, h, cx));
        return takes_keys(crate::media::media_body(media, source, open_in_el, zoom_input, cx), cx);
    }
    if let Some(hex) = &diff.hex {
        return hex_body(diff, hex, cx);
    }
    if let Some(body) = crate::md::files::rendered_body(diff, cx) {
        return takes_keys(body, cx);
    }
    if let Some(body) = crate::delimited::table_body(diff, width, cx) {
        return takes_keys(body, cx);
    }
    // The source shows: what a rendered view or a table held back is built now.
    if diff.data.as_ref().is_some_and(|d| d.waiting.is_some()) && !diff.source_building {
        let this = cx.entity().downgrade();
        cx.defer(move |cx| {
            this.update(cx, |this, cx| this.build_source(cx)).ok();
        });
    }
    let banner = crate::md::files::too_large_banner(diff, cx);
    if let Some(banner) = banner {
        return div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(banner)
            .child(text_body(diff, width, cx))
            .into_any_element();
    }
    text_body(diff, width, cx)
}

fn text_body(diff: &DiffState, width: f32, cx: &mut Context<GitVolt>) -> AnyElement {
    timed("elements", || text_body_of(diff, width, cx))
}

fn text_body_of(diff: &DiffState, width: f32, cx: &mut Context<GitVolt>) -> AnyElement {
    let banner = diff.data.as_ref().and_then(|d| d.eol_only);
    let has_text = diff.data.is_some();
    let file_view = diff.view == ViewKind::File;
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .when_some(diff.hunks.as_ref().and_then(|h| h.refused.clone()), |d, why| {
            d.child(
                div()
                    .flex_none()
                    .px(px(12.))
                    .py(px(4.))
                    .bg(theme::yellow_banner())
                    .text_color(theme::text_selected())
                    .child(why),
            )
        })
        .when_some(banner, |d, (old, new)| {
            d.child(
                div()
                    .flex()
                    .flex_none()
                    .h(px(26.))
                    .items_center()
                    .gap(px(4.))
                    .px(px(12.))
                    .py(px(4.))
                    .bg(theme::yellow_banner())
                    .text_color(theme::text_selected())
                    .child(format!("Only line endings changed ({old}"))
                    .child(icon("arrow-right", 12., theme::text_selected()))
                    .child(format!("{new})")),
            )
        })
        .children(has_text.then(|| page_bar(diff, cx)).flatten())
        .child(
            div()
                .flex()
                .relative()
                .flex_1()
                .min_h_0()
                .child(text_area(diff, cx))
                .when(has_text && file_view, |d| {
                    d.when(crate::metrics::editor_style().minimap, |d| d.child(minimap(diff, minimap_width(width), cx)))
                        .child(scrollbar(diff, cx))
                })
                .when(has_text && !file_view, |d| {
                    d.child(
                        div().absolute().top_0().bottom_0().right(px(RULER_W)).w(px(1.)).bg(theme::section_border()),
                    )
                })
                .when(has_text && !file_view, |d| d.child(crate::ui::anchor("diff-ruler", ruler(diff, cx)))),
        )
        .into_any_element()
}

/// An HTML file's bar: this build doesn't draw pages (the web's rendered view), so each side opens in the browser, the old
/// one's button on the left and the new one's on the right, as the sides are.
fn page_bar(diff: &DiffState, cx: &mut Context<GitVolt>) -> Option<AnyElement> {
    let f = &diff.file;
    if !crate::open_in::is_html(&f.path) && !f.old_path.as_deref().is_some_and(crate::open_in::is_html) {
        return None;
    }
    let present = |v: &Value| !v.is_null() && v["kind"].as_str() != Some("absent");
    let button = |old: bool, label: &'static str, cx: &mut Context<GitVolt>| {
        let id: SharedString = format!("page-open-{}", if old { "old" } else { "new" }).into();
        crate::ui::anchor(
            id.clone(),
            crate::ui::controls::button(id, label, crate::ui::controls::ButtonKind::Plain, true)
                .py(px(2.))
                .px(px(10.))
                .active(|d| d.bg(theme::selected_row()))
                .on_click(cx.listener(move |this, _, _, cx| this.open_side_in_default_app(old, cx))),
        )
        .into_any_element()
    };
    let (left, right) = if diff.view == ViewKind::Diff {
        let old = present(&f.old).then(|| button(true, "Open old preview in browser", cx));
        let new = present(&f.new).then(|| button(false, "Open new preview in browser", cx));
        (old, new)
    } else {
        (Some(button(f.new.is_null() || !present(&f.new), "Open in browser", cx)), None)
    };
    Some(
        div()
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .px(px(12.))
            .py(px(4.))
            .bg(theme::panel_bg1())
            .border_b_1()
            .border_color(theme::section_border())
            .child(left.unwrap_or_else(|| div().into_any_element()))
            .child(right.unwrap_or_else(|| div().into_any_element()))
            .into_any_element(),
    )
}

impl GitVolt {
    fn with_diff_quiet(&mut self, f: impl FnOnce(&mut DiffState)) {
        if let Some(diff) = self.tabs.get_mut(self.active).and_then(|t| t.diff.as_mut()) {
            f(diff);
        }
    }
}

#[cfg(test)]
mod tests;
