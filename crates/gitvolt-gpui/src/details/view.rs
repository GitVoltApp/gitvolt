//! The details panel's views: the commit/files split, the file list with its filter, the segmented
//! controls, and the panel's resizer.

use super::commit::{commit_view, rewordable};
use super::files::{Cursor, Files};
use super::rows::{FileChange, ListMode, ListRow, Origin, UNCHANGED, status_icon};
use super::{DETAILS_W, TREE_BASE, TREE_LEVEL};
use crate::app::{GitVolt, KeyArea, Tab, icon};
use crate::theme;
use crate::ui::input::TextInput;
use crate::ui::scrollbar::OneAxis;
use crate::ui::tooltip::tip;
use gpui::prelude::*;
use gpui::*;
use std::ops::Range;
use std::rc::Rc;

pub(crate) fn segmented(items: Vec<AnyElement>) -> Div {
    div()
        .flex()
        .flex_none()
        .border_1()
        .border_color(theme::section_border())
        .rounded(px(4.))
        .overflow_hidden()
        .children(items)
}

/// `narrow`: a panel at most `NARROW_TOOLBAR` wide, where it's its icon alone, which its tooltip names.
pub(crate) fn segment_with_icon(
    id: impl Into<ElementId>,
    glyph: &'static str,
    label: &'static str,
    on: bool,
    narrow: bool,
) -> Stateful<Div> {
    segment_base(id, on, true)
        .when(narrow, |d| d.px(px(6.)))
        .child(icon(glyph, 12., if on { theme::text_selected() } else { theme::text_secondary() }))
        .when(!narrow, |d| d.child(label))
}

/// The panel width at or under which the toolbars' buttons drop their words for their icons: the web's
/// `@container (max-width: 330px)` is on the toolbar's content box, inside its 12 px sides.
pub(crate) const NARROW_TOOLBAR: f32 = 330. + 2. * 12.;

pub(crate) fn segment(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    on: bool,
    enabled: bool,
) -> Stateful<Div> {
    segment_base(id, on, enabled).child(label.into())
}

/// 1st, 2nd, 3rd, 4th, 11th, 21st (web: `ordinal`).
pub(crate) fn ordinal(n: usize) -> String {
    let suffix = match (n % 10, n % 100) {
        (1, x) if x != 11 => "st",
        (2, x) if x != 12 => "nd",
        (3, x) if x != 13 => "rd",
        _ => "th",
    };
    format!("{n}{suffix}")
}

/// The merge parent picker (web: `ParentPicker`): `vs 1st parent | vs 2nd parent`, each tipped with its parent's hash,
/// over a merge's file list. The pressed one is the parent the list shows.
fn parent_picker(tab: &Tab, cx: &mut Context<GitVolt>) -> Option<AnyElement> {
    tab.merge_shown_id(0)?;
    let shown = tab.files.as_ref().map_or(0, |f| f.parent);
    let items = tab.commit.as_ref()?.parents.iter().enumerate().map(|(i, p)| {
        tip(
            p.clone(),
            segment(("parent-pick", i), format!("vs {} parent", ordinal(i + 1)), i == shown, true)
                .on_click(cx.listener(move |this, _, _, cx| this.pick_parent(i, cx))),
        )
        .into_any_element()
    });
    // `.parent-picker`: 6 px above, 12 px in, as wide as its buttons.
    Some(div().flex().flex_none().pt(px(6.)).px(px(12.)).child(segmented(items.collect())).into_any_element())
}

fn segment_base(id: impl Into<ElementId>, on: bool, enabled: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(4.))
        .px(px(8.))
        .py(px(2.))
        .when(on, |d| d.bg(theme::selected_row()).text_color(theme::text_selected()))
        .when(!on, |d| d.text_color(theme::text_secondary()))
        .when(!on && enabled, |d| d.hover(|d| d.text_color(theme::text_selected())))
        .when(enabled, |d| d.cursor_pointer())
        .when(!enabled, |d| d.opacity(0.4))
}

pub(crate) const PATH_TIP: &str = "Files by path";
pub(crate) const TREE_TIP: &str = "Files in a folder tree";

/// The line between the commit and its files, which moves: by a drag, or ↑/↓ while it has the keyboard.
fn split_resizer(
    panel_h: f32,
    header: f32,
    dragging: bool,
    focus: &FocusHandle,
    cx: &mut Context<GitVolt>,
) -> impl IntoElement + use<> {
    div().relative().flex_none().h(px(1.)).bg(theme::section_border()).child(crate::ui::tooltip::resize_tip(
        div()
            .id("details-split")
            .role(Role::Splitter)
            .aria_label("Resize commit details")
            .absolute()
            .left_0()
            .right_0()
            .top(px(-2.))
            .h(px(5.))
            .cursor(CursorStyle::ResizeUpDown)
            .hover(|d| d.bg(theme::resize_edge()))
            .when(dragging, |d| d.bg(theme::resize_edge()))
            .track_focus(focus)
            .focus_visible(|d| d.bg(theme::resize_edge()))
            .on_key_down(cx.listener(move |this, e: &KeyDownEvent, _, cx| {
                if this.details_split_key(&e.keystroke, panel_h, header, cx) {
                    cx.stop_propagation();
                }
            }))
            // ↑ and ↓ are the app's actions before they're keys.
            .on_action(cx.listener(move |this, _: &crate::app::SelectNext, _, cx| {
                this.details_split_key(&Keystroke::parse("down").expect("a key"), panel_h, header, cx);
            }))
            .on_action(cx.listener(move |this, _: &crate::app::SelectPrevious, _, cx| {
                this.details_split_key(&Keystroke::parse("up").expect("a key"), panel_h, header, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    window.focus(&this.edge_focus[3], cx);
                    if e.click_count == 2 {
                        this.details_split = SPLIT_DEFAULT;
                        this.save_layout();
                        return cx.notify();
                    }
                    this.split_drag =
                        Some(SplitDrag { y: e.position.y.as_f32(), ratio: this.details_split, panel_h, header });
                }),
            ),
    ))
}

/// The commit's share of the panel, dragged: the top keeps its header and a couple of message lines, the files 160 px.
pub(crate) const SPLIT_DEFAULT: f32 = 0.25;

/// A key on a split's line (`SplitResizer`): ↓ and ↑ a `step` of the share, Home and End the bounds, Enter the default.
pub(crate) fn split_key(now: f32, (lo, hi): (f32, f32), step: f32, default: f32, k: &Keystroke) -> Option<f32> {
    if k.modifiers.modified() {
        return None;
    }
    let next = match k.key.as_str() {
        "down" => now + step,
        "up" => now - step,
        "home" => lo,
        "end" => hi,
        "enter" => default,
        _ => return None,
    };
    Some(next.max(lo).min(hi))
}

fn split_bounds(panel: f32, header: f32) -> (f32, f32) {
    if panel <= 0. {
        return (0.1, 0.75);
    }
    let hi = (1. - 160. / panel).min(0.75);
    let lo = ((header + 56.) / panel).max(0.1);
    (lo.min(hi), hi)
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct SplitDrag {
    y: f32,
    ratio: f32,
    panel_h: f32,
    header: f32,
}

impl GitVolt {
    pub(crate) fn on_split_drag(&mut self, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(d) = self.split_drag else { return };
        if e.pressed_button != Some(MouseButton::Left) {
            return self.end_split_drag();
        }
        let (lo, hi) = split_bounds(d.panel_h, d.header);
        self.details_split = (d.ratio + (e.position.y.as_f32() - d.y) / d.panel_h).clamp(lo, hi);
        cx.notify();
    }

    /// A key on the commit/files split. Whether it took it.
    fn details_split_key(&mut self, k: &Keystroke, panel_h: f32, header: f32, cx: &mut Context<Self>) -> bool {
        let (lo, hi) = split_bounds(panel_h, header);
        let now = self.details_split.max(lo).min(hi);
        let Some(r) = split_key(now, (lo, hi), 0.02, SPLIT_DEFAULT, k) else { return false };
        self.details_split = r;
        self.save_layout();
        cx.notify();
        true
    }

    pub(crate) fn end_split_drag(&mut self) {
        if self.split_drag.take().is_some() {
            self.save_layout();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn files_view(
    files: &Files,
    picker: Option<AnyElement>,
    creating: Option<&crate::manage::CreateFile>,
    input: &Entity<TextInput>,
    selected: Option<&FileChange>,
    all_files: bool,
    keys_here: bool,
    panel_w: f32,
    window: &Window,
    cx: &mut Context<GitVolt>,
) -> impl IntoElement + use<> {
    let [changed, added, gone, renamed, conflicted] = crate::details::count_by_status(files.changed.iter());
    let count = |name: &'static str, n: u32, color: Hsla| {
        (n > 0).then(|| div().flex().items_center().gap(px(4.)).child(icon(name, 14., color)).child(n.to_string()))
    };
    let summary = div()
        .flex()
        .flex_none()
        .h(px(30.))
        .items_center()
        .gap(px(8.))
        .px(px(12.))
        .text_color(theme::text_secondary())
        .when(files.changed.is_empty(), |d| d.child("No changes"))
        .children(count("status-modified", changed, theme::status_modified()))
        .children(count("status-added", added, theme::status_added()))
        .children(count("status-deleted", gone, theme::status_deleted()))
        .children(count("status-renamed", renamed, theme::blue()))
        .children(count("status-conflicted", conflicted, theme::status_conflicted()))
        .child(div().flex_1())
        .child(
            div()
                .flex()
                .flex_none()
                .gap(px(4.))
                .child(div().text_color(theme::status_added()).child(format!("+{}", files.added)))
                .child(div().text_color(theme::status_deleted()).child(format!("−{}", files.deleted))),
        );
    let (mode, by_status) = (files.mode, files.by_status);
    // The layout switches once the whole tree is here (or its error is): until then the list stays as it was, under a
    // line once it's slow, so there's never a half-switched list.
    let all_on = all_files && files.commit.is_some() && (files.tree.is_some() || files.tree_error.is_some());
    let loading = all_files && files.commit.is_some() && !all_on && files.tree_slow;
    let narrow = panel_w <= NARROW_TOOLBAR;
    let lead_button = |id: &'static str, glyph: &'static str, label: &'static str, on: bool, enabled: bool| {
        div()
            .id(id)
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
            .text_color(if on { theme::text_selected() } else { theme::text_secondary() })
            .when(on, |d| d.bg(theme::selected_row()))
            .when(enabled, |d| d.cursor_pointer().hover(|d| d.text_color(theme::text_selected())))
            .when(!enabled, |d| d.opacity(0.5))
            .child(icon(glyph, 12., if on { theme::text_selected() } else { theme::text_secondary() }))
            .when(!narrow, |d| d.child(label))
    };
    let start = match mode {
        ListMode::Tree => {
            let expanded = files.all_expanded(None);
            let has_folders = files.rows.iter().any(|r| matches!(r, ListRow::Folder { .. }));
            tip(
                if expanded { "Collapse every folder" } else { "Expand every folder" },
                lead_button(
                    "collapse-all",
                    if expanded { "chevrons-down-up" } else { "chevrons-up-down" },
                    if expanded { "Collapse all" } else { "Expand all" },
                    false,
                    has_folders,
                )
                .when(has_folders, |d| {
                    d.on_click(cx.listener(|this, _, _, cx| this.with_files(cx, Files::toggle_all)))
                }),
            )
        }
        ListMode::Path => tip(
            "Sort by status, then path",
            lead_button("sort-status", "arrow-down-wide-narrow", "Sort by status", files.by_status, true)
                .on_click(cx.listener(move |this, _, _, cx| this.set_list_prefs(None, Some(!by_status), cx))),
        ),
    };
    let tools = div()
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .px(px(12.))
        .pb(px(6.))
        .child(div().flex().flex_1().min_w_0().child(start))
        .child(segmented(vec![
            tip(
                PATH_TIP,
                segment_with_icon("list-path", "list", "Path", mode == ListMode::Path, narrow)
                    .on_click(cx.listener(|this, _, _, cx| this.set_list_prefs(Some(ListMode::Path), None, cx))),
            )
            .into_any_element(),
            tip(
                TREE_TIP,
                segment_with_icon("list-tree", "list-tree", "Tree", mode == ListMode::Tree, narrow)
                    .on_click(cx.listener(|this, _, _, cx| this.set_list_prefs(Some(ListMode::Tree), None, cx))),
            )
            .into_any_element(),
        ]))
        .child(div().flex().flex_1().min_w_0().justify_end().when(files.commit.is_some(), |d| {
            d.child(tip(
                "Every file of the commit, not only the changed ones",
                lead_button("view-all", "folder-open", "View all files", all_files, true)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_all_files(cx))),
            ))
        }))
        // "Loading all files": the web's line as it is with reduced motion, still: a sweep would repaint the window at
        // the display's rate for as long as it ran.
        .when(loading, |d| {
            d.child(div().absolute().left_0().right_0().bottom(px(-1.)).h(px(2.)).bg(theme::blue()).opacity(0.5))
        });
    let filter_row = all_on.then(|| filter_row(files, input, window, cx));
    let tree_error = files.tree_error.clone().filter(|_| all_on).map(|e| {
        div()
            .id("tree-error")
            .role(Role::Alert)
            .flex()
            .flex_none()
            .gap(px(6.))
            .px(px(12.))
            .pb(px(6.))
            .text_color(theme::text_secondary())
            .child(format!("Couldn't list all files: {e}"))
            .child(div().id("tree-retry").cursor_pointer().text_color(theme::blue()).child("Retry").on_click(
                cx.listener(|this, _, _, cx| {
                    let Some(repo) = this.tabs.get(this.active).map(|t| t.id) else { return };
                    this.read_tree(repo, cx);
                }),
            ))
    });
    let query = if all_on { files.filter.trim().to_lowercase() } else { String::new() };
    let view = ListView {
        rows: files.rows.clone(),
        changes: files.changes.clone(),
        cursor: files.cursor.clone(),
        keys_here,
        selected: selected.cloned(),
        query,
        panel_w,
        section: None,
    };
    let list = file_list("file-list", view, &files.list, cx);
    let creating = creating.map(|c| crate::manage::create_file_input(c, cx));
    div()
        .id("files-body")
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(|v, e: &MouseDownEvent, window, cx| {
                let weak = cx.weak_entity();
                let rows = vec![crate::menus::create_file_row(v.tabs.get(v.active), None, None, &weak)];
                crate::ui::menu::open_context(rows, e.position, window, cx);
            }),
        )
        .children(picker)
        .child(summary)
        .child(tools)
        .children(filter_row)
        .children(tree_error)
        .children(creating)
        // Chromium's lane beside the rows, as the sidebar's: the web's list scrolls with one.
        .child(div().flex().flex_1().min_h_0().child(list).child(if all_on {
            let view = super::FilesRulerView {
                rows: files.rows.clone(),
                changes: files.changes.clone(),
                section: 0..files.changes.len(),
                cache: files.ruler.clone(),
            };
            super::files_ruler("file-list-ruler", view, &files.list)
        } else {
            crate::ui::scrollbar::vertical("file-list-bar", &files.list.0.borrow().base_handle)
        }))
}

/// What a file list shows: all of it, or a WIP section's part of it.
pub(crate) struct ListView {
    pub(crate) rows: Rc<Vec<ListRow>>,
    pub(crate) changes: Rc<Vec<FileChange>>,
    pub(crate) cursor: Option<Cursor>,
    pub(crate) keys_here: bool,
    /// The open file.
    pub(crate) selected: Option<FileChange>,
    /// The filter, marked in the names.
    pub(crate) query: String,
    pub(crate) panel_w: f32,
    /// The WIP section it is, for its rows' actions.
    pub(crate) section: Option<crate::wip::Which>,
}

/// The rows: whichever are in view, each with what its hover and right-click do.
pub(crate) fn file_list(
    id: &'static str,
    view: ListView,
    handle: &UniformListScrollHandle,
    cx: &mut Context<GitVolt>,
) -> UniformList {
    let ListView { rows, changes, cursor, keys_here: on_keys, selected, query, panel_w, section } = view;
    let count = rows.len();
    uniform_list(
        id,
        count,
        cx.processor(move |this, range: Range<usize>, window, cx| {
            let left_of = window.viewport_size().width.as_f32() - panel_w;
            let review = crate::forge::review::zones::badge_placements(this);
            range
                .map(|i| {
                    let base = div().id(i).relative().flex().cursor_pointer().w_full().h(px(crate::metrics::file_row_h())).items_center().gap(px(6.)).pr(px(8.));
                    let group: SharedString = format!("{id}-{i}").into();
                    let tipped;
                    let row = match &rows[i] {
                        ListRow::Folder { key, path, name, depth, collapsed, counts, lines } => {
                            let on = on_keys && cursor.as_ref() == Some(&Cursor::Folder(key.clone()));
                            // Its full path only while its name doesn't fit: the name's box as the last frame laid it out.
                            let name_key: SharedString = format!("{id}:name:{key}").into();
                            let cut = crate::ui::Ui::get(cx).anchor(&name_key).is_some_and(|b| {
                                crate::ui::text_width(name, 13., FontWeight::NORMAL, cx) > b.size.width.as_f32() + 0.5
                            });
                            tipped = Tip::Text(if cut { path.clone() } else { SharedString::default() });
                            let menu_at = cursor.as_ref() == Some(&Cursor::Folder(key.clone()));
                            let cursor_key = key.clone();
                            let menu_path = path.clone();
                            let actions = section.and_then(|w| crate::wip::row_actions(this, w, &rows[i], &changes, &group, on, panel_w, cx));
                            base.group(group.clone())
                                .pl(px(TREE_BASE + f32::from(*depth) * TREE_LEVEL))
                                .when(on, |d| d.bg(theme::selected_row()))
                                .when(!on, |d| d.hover(|d| d.bg(theme::hover_row())))
                                .on_mouse_down(MouseButton::Left, cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                                    if let Some(tab) = this.tabs.get_mut(this.active) {
                                        tab.keys = KeyArea::Files;
                                    }
                                    this.with_files(cx, |f| {
                                        f.cursor = Some(Cursor::Folder(cursor_key.clone()));
                                        f.toggle_folder(&cursor_key);
                                    });
                                }))
                                .on_mouse_down(MouseButton::Right, cx.listener({
                                    let path = menu_path.clone();
                                    move |this, e: &MouseDownEvent, window, cx| {
                                        cx.stop_propagation();
                                        let weak = cx.weak_entity();
                                        let rows = this.file_folder_rows(&path, section, &weak);
                                        crate::ui::menu::open_context_for(format!("folder:{path}"), rows, e.position, window, cx);
                                    }
                                }))
                                .when_some(this.colours().and_then(|m| m.folder_tint(&menu_path)), |d, t| d.bg(t))
                                .when(crate::ui::menu::is_target(&format!("folder:{menu_path}"), cx), |d| d.child(crate::ui::outline()))
                                .child(icon(if *collapsed { "chevron-right" } else { "chevron-down" }, 14., theme::text_secondary()))
                                .child(crate::ui::anchor(name_key, div().flex_initial().min_w_0().truncate().child(name.clone())))
                                // Right after the name; the line totals at the right edge, on hover or under the cursor.
                                .when_some(counts.filter(|c| c.iter().any(|n| *n > 0)), |d, c| d.child(div().flex().flex_none().items_center().gap(px(6.)).text_size(px(11.)).text_color(theme::text_secondary()).children(crate::wip::status_count_items(c, 10.))))
                                .child(div().flex_1())
                                .when_some(lines.filter(|_| actions.is_none()), |d, (added, deleted)| {
                                    d.child(
                                        div()
                                            .flex()
                                            .flex_none()
                                            .gap(px(4.))
                                            .text_size(px(11.))
                                            .when(!on, |d| d.invisible().group_hover(group.clone(), |d| d.visible()))
                                            .child(div().text_color(theme::status_added()).child(format!("+{added}")))
                                            .child(div().text_color(theme::status_deleted()).child(format!("−{deleted}"))),
                                    )
                                })
                                .children(actions)
                                .when(menu_at, |d| d.child(menu_anchor(*depth)))
                        }
                        ListRow::File { index, name, dir, depth } => {
                            let change = &changes[*index];
                            let (glyph, color) = status_icon(change.status);
                            let on = selected.as_ref().is_some_and(|s| s.path == change.path && (section.is_none() || s.origin == change.origin)) && cursor.as_ref().is_none_or(|c| !matches!(c, Cursor::File(i) if changes[*i].path == change.path && *i != *index && section.is_none()));
                            let index = *index;
                            let unchanged = change.status == UNCHANGED;
                            let stat = |text: String, c: Hsla| div().text_size(px(11.)).text_color(c).child(text);
                            let actions = section.and_then(|w| crate::wip::row_actions(this, w, &rows[i], &changes, &group, on, panel_w, cx));
                            let tint = this.colours().and_then(|m| m.file_tint(&change.path));
                            let conflict = match (&change.origin, change.conflict.as_deref()) {
                                (Origin::Wip { worktree, .. }, Some(kind)) => {
                                    this.tabs.get(this.active).map(|tab| this.conflict_tip(tab, worktree, kind))
                                }
                                _ => None,
                            };
                            tipped = match (&change.old_path, conflict) {
                                (None, None) => Tip::Text(change.path.clone()),
                                (old, conflict) => Tip::Card(change.path.to_string(), old.clone(), conflict),
                            };
                            let menu_at = cursor.as_ref() == Some(&Cursor::File(index));
                            base.group(group.clone())
                                .pl(px(TREE_BASE + f32::from(*depth) * TREE_LEVEL))
                                .when_some(tint.filter(|_| !on), |d, t| d.bg(t))
                                .when(on, |d| d.bg(theme::selected_row()).text_color(theme::text_selected()))
                                .when(!on, |d| d.hover(|d| d.bg(theme::hover_row())))
                                .on_mouse_down(MouseButton::Left, cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                                    if let Some(tab) = this.tabs.get_mut(this.active) {
                                        tab.keys = KeyArea::Files;
                                    }
                                    this.with_files(cx, |f| f.cursor = Some(Cursor::File(index)));
                                    // The open file's row closes it, as a toggle; the row keeps the cursor.
                                    if this.file_is_open(index) {
                                        this.close_file(cx);
                                        if let Some(tab) = this.tabs.get_mut(this.active).filter(|t| t.diff.is_none()) {
                                            tab.keys = KeyArea::Files;
                                            if let Some(files) = tab.files.as_mut() {
                                                files.cursor = Some(Cursor::File(index));
                                            }
                                        }
                                    } else {
                                        this.open_file(index, cx);
                                    }
                                }))
                                .on_mouse_down(MouseButton::Right, cx.listener({
                                    let file = change.clone();
                                    move |this, e: &MouseDownEvent, window, cx| {
                                        cx.stop_propagation();
                                        let weak = cx.weak_entity();
                                        let rows = this.file_rows(&file, &weak);
                                        crate::ui::menu::open_context_for(format!("file:{}", file.path), rows, e.position, window, cx);
                                    }
                                }))
                                .when(crate::ui::menu::is_target(&format!("file:{}", change.path), cx), |d| d.child(crate::ui::outline()))
                                .child(if unchanged { div().flex_none().size(px(14.)).into_any_element() } else { icon(glyph, 14., color).into_any_element() })
                                .when(!dir.is_empty(), |d| d.child(div().flex().flex_none().max_w(relative(0.6)).overflow_hidden().text_color(theme::text_secondary()).children(marked(dir, &query)).child("/")))
                                .child(div().flex().flex_initial().min_w_0().overflow_hidden().when(unchanged && !on, |d| d.text_color(theme::text_secondary())).children(marked(name, &query)))
                                .children(this.lfs_mark(&change.path, cx).map(crate::lfs::lfs_mark_element))
                                .child(div().flex_1())
                                .when_some(change.conflict.as_deref().map(crate::wip::conflict_label), |d, label| d.child(div().flex_none().ml_auto().text_size(px(11.)).text_color(theme::status_conflicted()).child(label)))
                                .when_some(change.submodule.clone().filter(|_| change.conflict.is_none()), |d, label| d.child(div().flex_initial().min_w_0().truncate().pl(px(8.)).text_size(px(11.)).text_color(theme::status_modified()).child(label)))
                                .when(!unchanged && actions.is_none() && change.conflict.is_none() && change.submodule.is_none(), |d| {
                                    d.child(
                                        div()
                                            .flex()
                                            .flex_none()
                                            .gap(px(4.))
                                            .when(!on, |d| d.invisible().group_hover(group.clone(), |d| d.visible()))
                                            .when(change.additions.is_none(), |d| d.child(stat("binary".to_string(), theme::text_normal())))
                                            .when_some(change.additions, |d, n| d.child(stat(format!("+{n}"), theme::status_added())).child(stat(format!("−{}", change.deletions.unwrap_or(0)), theme::status_deleted()))),
                                    )
                                })
                                // After the counts, as the web's `renderActions`.
                                .children(crate::forge::review::zones::row_badge(this, review.as_ref(), &change.path, cx))
                                .children(actions)
                                .when(menu_at, |d| d.child(menu_anchor(*depth)))
                        }
                    };
                    let anchor = crate::ui::tooltip::Anchor::new(row);
                    match tipped {
                        Tip::Text(text) => anchor.tip(text),
                        Tip::Card(path, old, conflict) => {
                            let key = format!("filetip:{}\0{path}\0{}", old.as_deref().unwrap_or_default(), conflict.as_deref().unwrap_or_default());
                            anchor.card(key, move |_, _| path_tip(&path, old.as_deref(), conflict.as_deref()))
                        }
                    }
                    .placement(crate::ui::tooltip::Placement::LeftOf(left_of))
                })
                .collect()
        }),
    )
    .track_scroll(handle)
    .one_axis()
    .flex_1()
    .min_h_0()
}

/// A row's tooltip: a path, or a card for a rename or a conflict.
enum Tip {
    Text(SharedString),
    Card(String, Option<String>, Option<String>),
}

/// Where the menu key opens the cursor row's menu (`showMenu` at the row's indent, under it).
pub(crate) const MENU_AT: &str = "files-menu-at";

fn menu_anchor(depth: u8) -> impl IntoElement {
    crate::ui::anchor(MENU_AT, div().absolute().left(px(TREE_BASE + f32::from(depth) * TREE_LEVEL)).bottom_0().size_0())
}

/// A file row's card (`PathTooltip`, `RenamePaths`, `ConflictTip`): its path, or a rename's old path, ↓ and new path with
/// what both share dimmed (and an image's change of format under them); a conflict's sides in a sentence below.
pub(crate) fn path_tip(path: &str, old: Option<&str>, conflict: Option<&str>) -> AnyElement {
    let line = |parts: [String; 3]| {
        let [pre, changed, suf] = parts;
        let text = format!("{pre}{changed}{suf}");
        // A highlight's colour blends over the line's, so the line is the dim one and what changed is lit.
        let lit = HighlightStyle { color: Some(theme::text_selected()), ..Default::default() };
        let changed = pre.len()..pre.len() + changed.len();
        let lit = (!changed.is_empty()).then_some((changed, lit));
        div().text_color(theme::text_secondary()).child(StyledText::new(text).with_highlights(lit))
    };
    let body = match old {
        Some(old) => {
            let (o, n) = super::rows::rename_highlight(old, path);
            div()
                .flex()
                .flex_col()
                .items_start()
                .gap(px(1.))
                .child(line(o))
                .child(
                    div()
                        .self_center()
                        .text_size(px(14.))
                        .line_height(px(15.4))
                        .text_color(theme::text_secondary())
                        .child("↓"),
                )
                .child(line(n))
                .children(super::rows::format_change(old, path).map(|f| {
                    div()
                        .mt(px(3.))
                        .text_size(px(11.))
                        .text_color(theme::text_secondary())
                        .child(format!("Format changed: {f}"))
                }))
        }
        None => div().child(path.to_string()),
    };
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
        .child(body)
        .children(conflict.map(|c| div().mt(px(3.)).text_color(theme::status_conflicted()).child(c.to_string())))
        .into_any_element()
}

/// Bits of `text`, the filter's match marked.
fn marked(text: &SharedString, query: &str) -> Vec<AnyElement> {
    let found = if query.is_empty() {
        None
    } else {
        text.to_lowercase().find(query).filter(|i| text.is_char_boundary(*i) && text.is_char_boundary(i + query.len()))
    };
    let piece = |t: &str| div().flex_none().whitespace_nowrap().child(t.to_string());
    let Some(at) = found else { return vec![div().min_w_0().truncate().child(text.clone()).into_any_element()] };
    let (before, rest) = text.split_at(at);
    let (hit, after) = rest.split_at(query.len());
    vec![
        piece(before).into_any_element(),
        piece(hit).rounded(px(2.)).bg(theme::filter_match()).into_any_element(),
        piece(after).into_any_element(),
    ]
}

/// "View all files"' filter row: a path filter with its clear button, and the changed-file jumps.
fn filter_row(
    files: &Files,
    input: &Entity<TextInput>,
    window: &Window,
    cx: &mut Context<GitVolt>,
) -> impl IntoElement + use<> {
    let empty = files.filter.is_empty();
    let focused = input.read(cx).is_focused(window);
    let can_step = files
        .rows
        .iter()
        .any(|r| matches!(r, ListRow::File { index, .. } if files.changes[*index].status != UNCHANGED));
    let step = |id: &'static str, glyph: &'static str, down: bool, cx: &mut Context<GitVolt>| {
        let label = if down { "Next changed file" } else { "Previous changed file" };
        let button = div()
            .id(id)
            .flex()
            .flex_none()
            .size(px(22.))
            .items_center()
            .justify_center()
            .rounded(px(3.))
            .when(!can_step, |d| d.opacity(0.4))
            .when(can_step, |d| {
                d.cursor_pointer().hover(|d| d.bg(theme::hover_row())).on_click(cx.listener(move |this, _, _, cx| {
                    let to =
                        this.tabs.get(this.active).and_then(|t| t.files.as_ref()).and_then(|f| f.jump_changed(down));
                    if let Some(index) = to {
                        this.move_to_file(index, cx);
                    }
                }))
            })
            .child(icon(glyph, 13., theme::text_secondary()));
        tip(if can_step { label } else { "" }, button)
    };
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(4.))
        .px(px(12.))
        .pb(px(6.))
        .child(
            div()
                .id("files-filter")
                .relative()
                .flex()
                .flex_1()
                .min_w_0()
                .h(px(26.))
                .items_center()
                .pl(px(8.))
                .pr(px(24.))
                .border_1()
                .border_color(if focused { theme::blue() } else { theme::section_border() })
                .rounded(px(4.))
                .bg(theme::app_bg())
                .text_color(theme::text_selected())
                .child(input.clone())
                .when(!empty, |d| {
                    d.child(
                        div()
                            .id("files-filter-clear")
                            .absolute()
                            .right(px(4.))
                            .flex()
                            .size(px(16.))
                            .items_center()
                            .justify_center()
                            .rounded(px(3.))
                            .cursor_pointer()
                            .hover(|d| d.bg(theme::hover_row()))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let Some(repo) = this.tabs.get(this.active).map(|t| t.id) else { return };
                                this.clear_file_filter(repo, cx);
                            }))
                            .child(icon("x", 12., theme::text_secondary())),
                    )
                }),
        )
        .child(div().flex().flex_none().gap(px(2.)).child(step("files-prev", "arrow-up", false, cx)).child(step(
            "files-next",
            "arrow-down",
            true,
            cx,
        )))
}

pub(crate) fn details_panel(
    v: &GitVolt,
    tab: &Tab,
    width: f32,
    height: f32,
    window: &Window,
    cx: &mut Context<GitVolt>,
) -> Option<AnyElement> {
    if tab.selected.is_none() && tab.compare.is_none() && tab.picks.rows.is_empty() && tab.revealed.is_none() {
        return None;
    }
    // A ⋮ row is no commit: there's nothing to show of it.
    if tab.compare.is_none()
        && tab.picks.rows.is_empty()
        && tab.revealed.is_none()
        && tab.files.is_none()
        && tab.commit.is_none()
        && tab
            .selected
            .and_then(|i| tab.graph.as_ref()?.rows.get(i))
            .is_some_and(|r| r.kind == gitvolt_graph::NodeKind::Collapsed)
    {
        return None;
    }
    let selected = tab.diff.as_ref().map(|d| d.file.clone());
    if tab.is_wip_selected() {
        return Some(crate::wip::wip_panel(v, tab, width, height, window, cx));
    }
    let picker = parent_picker(tab, cx);
    let files = tab.files.as_ref().map(|f| {
        files_view(
            f,
            picker,
            tab.create_file.as_ref().filter(|c| c.section.is_none()),
            &tab.file_filter,
            selected.as_ref(),
            tab.all_files,
            tab.keys == KeyArea::Files,
            width,
            window,
            cx,
        )
    });
    // `.commit-header`'s offsetHeight, as the web measures it: its 6 px margin below isn't in it.
    let header = 37.
        + 4.
        + 32.
        + if tab.commit.as_ref().is_some_and(|c| c.committer.is_some()) { 36. } else { 0. }
        + if tab.commit.as_ref().is_some_and(|c| !c.co_authors.is_empty()) { 26. } else { 0. };
    let (lo, hi) = split_bounds(height, header);
    let commit_h = (v.details_split.clamp(lo, hi) * height).round();
    // Hidden mid merge or rebase: the core refuses a reword then.
    let busy = tab.graph.as_ref().is_some_and(|g| {
        g.in_progress.contains_key(&tab.worktree)
            || g.worktrees.iter().any(|w| w.path == tab.worktree && w.in_progress.is_some())
    });
    let editable = tab.commit.as_ref().zip(tab.graph.as_ref()).filter(|_| !busy).and_then(|(c, g)| {
        if g.head_sha.as_deref() == Some(c.full_id.as_ref()) {
            Some(false)
        } else {
            let remotes = tab.sidebar["remotes"].as_array();
            let origin = remotes.and_then(|r| r.iter().find(|x| x["name"] == "origin"));
            rewordable(g, origin.and_then(|o| o["defaultBranch"].as_str()), &c.full_id).then_some(true)
        }
    });
    let commit = tab.commit.as_ref().filter(|_| tab.compare.is_none()).map(|c| {
        let buttons = v.message_mr_buttons(&c.message());
        commit_view(
            c,
            commit_h,
            tab.message_edit.as_ref().map(|e| (e, tab.id)),
            editable,
            buttons,
            &v.badge_focus,
            window,
            cx,
        )
    });
    let split = tab
        .commit
        .as_ref()
        .filter(|_| tab.compare.is_none())
        .map(|_| split_resizer(height, header, v.split_drag.is_some(), &v.edge_focus[3], cx));
    let details_error = tab.shown_error(&tab.details_error).filter(|_| tab.commit.is_none()).cloned().map(read_error);
    // Also a merge's other parent that couldn't be read: the list stays the last one's.
    let files_error = tab
        .shown_error(&tab.files_error)
        .filter(|_| tab.files.as_ref().is_none_or(|f| f.parent != tab.parent))
        .cloned()
        .map(read_error);
    let compare = tab.compare.as_ref().map(|c| crate::selection::compare_header(tab, c, cx));
    let multi = tab.multi_ids().map(|rows| crate::selection::multi_summary(tab, rows, cx));
    Some(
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
            .children(compare)
            .children(commit)
            .children(details_error)
            .children(split)
            .children(multi)
            .children(files)
            .children(files_error)
            .child(details_resizer(
                width,
                matches!(v.side_drag, crate::sidebar::SideDrag::Details { .. }),
                &v.edge_focus[1],
                cx,
            ))
            // The reduced-motion form of the web's sweep: an animation here would repaint the window while it runs.
            .when(tab.panel_slow && tab.compare.is_none(), |d| {
                d.child(div().absolute().top_0().left_0().right_0().h(px(2.)).bg(theme::blue()).opacity(0.6))
            })
            .into_any_element(),
    )
}

/// A read of the panel's that failed, where what it read would be (`.details-error`, `.file-section-status`).
pub(crate) fn read_error(text: SharedString) -> Div {
    div().flex_none().px(px(12.)).py(px(6.)).text_color(theme::text_secondary()).child(text)
}

/// The panel's resizer, on its left edge.
/// Lit while it has the pointer, the keyboard or a drag (`.panel-resizer`); ←/→, Home, End and Enter resize it.
pub(crate) fn details_resizer(
    width: f32,
    dragging: bool,
    focus: &FocusHandle,
    cx: &mut Context<GitVolt>,
) -> impl IntoElement + use<> {
    crate::ui::tooltip::resize_tip(
        div()
            .id("details-resize")
            .absolute()
            .top_0()
            .bottom_0()
            .left(px(-2.))
            .w(px(4.))
            .cursor(CursorStyle::ResizeLeftRight)
            .hover(|d| d.bg(theme::resize_edge()))
            .when(dragging, |d| d.bg(theme::resize_edge()))
            .track_focus(focus)
            .focus_visible(|d| d.bg(theme::resize_edge()))
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                if this.edge_key(crate::sidebar::Edge::Details, &e.keystroke, cx) {
                    cx.stop_propagation();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    window.focus(&this.edge_focus[1], cx);
                    if e.click_count == 2 {
                        this.details_w = DETAILS_W;
                        this.save_layout();
                        cx.notify();
                        return;
                    }
                    this.side_drag = crate::sidebar::SideDrag::Details { x: e.position.x.as_f32(), w: width };
                }),
            ),
    )
}
