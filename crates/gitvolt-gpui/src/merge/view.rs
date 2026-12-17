//! The merge tool's panel: the file's header, Current and Incoming over the output, or the buttons of a conflict
//! that isn't text (`MergeTool.tsx`, `mergeTool.css`, `NonTextConflict.tsx`). Each editor is one canvas, with
//! Monaco's metrics: 18 px lines, the hunk column, the numbers and the line buttons' lane; at its right edge a strip
//! like the diff's overview ruler, of where its conflicts and its side's own changes are.

use super::model::*;
use super::*;
use crate::app::{GitVolt, Tab, icon};
use crate::diff::view::DiffState;
use crate::theme;
use crate::ui::tooltip::tip;
use gpui::prelude::*;

mod input;
pub(super) mod paint;

use paint::paint_editor;

const SCROLLBAR_H: f32 = 10.;

fn side_color(side: Side) -> Hsla {
    match side {
        Side::Current => theme::conflict_ours(),
        Side::Incoming => theme::conflict_theirs(),
    }
}

fn tinted(color: Hsla, share: f32) -> Hsla {
    theme::mix(color, share, transparent_black())
}

/// What a line of an editor is drawn with.
#[derive(Clone, Copy, Default)]
pub(super) struct LineDeco {
    pub(super) tint: Option<Hsla>,
    hunk: Option<Hsla>,
    /// A rule where an empty region's lines, or lines a side removed, would go: below this line, or above.
    rule: Option<(bool, Hsla)>,
}

/// A mark on the strip: lines from `first` (none: a rule's place, before it), in lane `lane` of `lanes`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::merge) struct StripMark {
    pub(in crate::merge) first: usize,
    pub(in crate::merge) lines: usize,
    pub(in crate::merge) lane: usize,
    pub(in crate::merge) colour: Hsla,
}

struct Snapshot {
    index: usize,
    lines: Arc<Lines>,
    colours: Vec<Arc<Vec<Vec<TmSpan>>>>,
    decos: HashMap<usize, LineDeco>,
    scroll: f32,
    hscroll: f32,
    widest: usize,
    /// Where the text starts, and the widths from the right.
    gutter: f32,
    pane: bool,
    marks: Vec<StripMark>,
    /// The strip's lanes: a pane's conflicts and its own changes, the output's conflicts alone.
    lanes: usize,
    /// The lines the hunk column and the line buttons' lane take a press on: a pane's regions'.
    pressable: Vec<Range<usize>>,
    drag: PaneDrag,
    hover_button: Option<(usize, bool)>,
    current_line: usize,
    caret: Option<(usize, usize)>,
    selection: Option<((usize, usize), (usize, usize))>,
    /// Find's matches in this editor, in line order, and the current one.
    found: Rc<Vec<crate::find::TextMatch>>,
    found_at: Option<usize>,
    focus: FocusHandle,
    body: Rc<Cell<Bounds<Pixels>>>,
    input: Option<Entity<GitVolt>>,
    weak: WeakEntity<GitVolt>,
}

pub(super) fn pane_decos(tool: &MergeTool, pane: &SidePane) -> HashMap<usize, LineDeco> {
    let Some(file) = tool.file() else { return HashMap::new() };
    let color = side_color(pane.side);
    let count = pane.view.line_count();
    let mut out: HashMap<usize, LineDeco> = HashMap::new();
    // Its own changes besides the conflicts, as the diff tints an added line (Monaco's merge editor's input change
    // decorations); lines it removed, a rule where they were.
    for c in &pane.changes {
        if c.is_empty() {
            let below = c.start > 0;
            let n = if below { c.start - 1 } else { 0 }.min(count - 1);
            out.entry(n).or_default().rule = Some((below, theme::ruler_added()));
        }
        for n in c.clone() {
            out.entry(n).or_default().tint = Some(theme::diff_inserted_line());
        }
    }
    for r in &pane.data.regions {
        if r.lines == 0 {
            // Nothing on this side: a rule where its lines would go.
            let below = r.start > 1;
            let n = if below { r.start - 2 } else { 0 }.min(count - 1);
            out.entry(n).or_default().rule = Some((below, color));
            continue;
        }
        let pick = tool.picks.get(&r.id);
        let seg = file.conflict(r.id);
        let state = match (seg, pick) {
            (Some(s), Some(p)) => hunk_state(s, p, pane.side),
            _ => CheckState::None,
        };
        let hunk = match state {
            CheckState::All => color,
            CheckState::Some => tinted(color, 0.6),
            CheckState::None => tinted(color, 0.35),
        };
        for i in 0..r.lines {
            let on = pick.is_some_and(|p| p.of(pane.side).get(i).copied().unwrap_or(false));
            out.insert(
                r.start - 1 + i,
                LineDeco { tint: Some(tinted(color, if on { 0.34 } else { 0.18 })), hunk: Some(hunk), rule: None },
            );
        }
    }
    out
}

/// A pane's strip: its conflicts in its side's colour on the left, its own changes in the diff's added colour on the right
/// (the diff's ruler has removed lines left, added right).
pub(super) fn pane_marks(pane: &SidePane) -> Vec<StripMark> {
    let color = side_color(pane.side);
    let conflict =
        |r: &PaneRegion| StripMark { first: r.start.saturating_sub(1), lines: r.lines, lane: 0, colour: color };
    let change = |c: &Range<usize>| StripMark { first: c.start, lines: c.len(), lane: 1, colour: theme::ruler_added() };
    pane.data.regions.iter().map(conflict).chain(pane.changes.iter().map(change)).collect()
}

/// The output's strip: each region in the base colour, dimmer once it's resolved.
pub(super) fn output_marks(tool: &MergeTool, o: &Output) -> Vec<StripMark> {
    let base = theme::conflict_base();
    o.regions
        .iter()
        .map(|r| {
            let resolved = o.edited.contains(&r.id) || tool.picks.get(&r.id).is_some_and(Pick::any);
            let colour = if resolved { Hsla { a: 0.5, ..base } } else { base };
            StripMark { first: r.start.saturating_sub(1), lines: r.lines, lane: 0, colour }
        })
        .collect()
}

fn output_decos(tool: &MergeTool, o: &Output) -> HashMap<usize, LineDeco> {
    let base = theme::conflict_base();
    let mut out: HashMap<usize, LineDeco> = HashMap::new();
    for r in &o.regions {
        let pick = tool.picks.get(&r.id);
        let edited = o.edited.contains(&r.id);
        if r.lines == 0 {
            let below = r.start > 1;
            let n = if below { r.start - 2 } else { 0 };
            out.entry(n).or_default().rule = Some((below, base));
            continue;
        }
        for (i, tint) in tint_kinds(pick, r.lines, edited).into_iter().enumerate() {
            let color = match tint {
                OutputTint::From(s) => side_color(s),
                OutputTint::Edited => base,
            };
            out.entry(r.start - 1 + i).or_default().tint = Some(tinted(color, 0.18));
        }
    }
    out
}

fn editor(s: Snapshot, cx: &mut Context<GitVolt>) -> AnyElement {
    let (index, focus, pane) = (s.index, s.focus.clone(), s.pane);
    let id: SharedString = format!("merge-editor-{index}").into();
    let el = div().id(id).relative().flex_1().min_h_0().w_full().overflow_hidden().track_focus(&focus);
    let el =
        if pane {
            el.key_context("MergePane")
                .on_action(cx.listener(move |this, _: &crate::app::SelectNext, _, cx| {
                    this.merge_pane_key(index, "down", false, cx)
                }))
                .on_action(cx.listener(move |this, _: &crate::app::SelectPrevious, _, cx| {
                    this.merge_pane_key(index, "up", false, cx)
                }))
                .on_action(cx.listener(move |this, _: &crate::app::ExtendNext, _, cx| {
                    this.merge_pane_key(index, "down", true, cx)
                }))
                .on_action(cx.listener(move |this, _: &crate::app::ExtendPrevious, _, cx| {
                    this.merge_pane_key(index, "up", true, cx)
                }))
                .on_action(cx.listener(move |this, _: &crate::app::PageDown, _, cx| {
                    this.merge_pane_key(index, "pagedown", false, cx)
                }))
                .on_action(cx.listener(move |this, _: &crate::app::PageUp, _, cx| {
                    this.merge_pane_key(index, "pageup", false, cx)
                }))
                .on_key_down(cx.listener(move |this, e: &KeyDownEvent, _, cx| {
                    let k = &e.keystroke;
                    if k.modifiers.control || k.modifiers.alt || k.modifiers.platform {
                        if this.merge_pane_chord(index, k, cx) {
                            cx.stop_propagation();
                        }
                        return;
                    }
                    if matches!(k.key.as_str(), "left" | "right" | "up" | "down" | "home" | "end" | "space")
                        || k.modifiers.shift && matches!(k.key.as_str(), "pageup" | "pagedown")
                    {
                        this.merge_pane_key(index, &k.key, k.modifiers.shift, cx);
                        cx.stop_propagation();
                    }
                }))
        } else {
            crate::diff::view::edit_keys_of(el, cx)
        };
    el.on_mouse_down(
        MouseButton::Middle,
        cx.listener(move |this, e: &MouseDownEvent, window, cx| {
            if index != 2 {
                return;
            }
            this.merge_press(index, e, window, cx);
            this.end_merge_drag(cx);
            if let Some(text) = crate::ui::read_primary(cx) {
                this.merge_paste(&text, cx);
            }
        }),
    )
    .on_mouse_down(
        MouseButton::Left,
        cx.listener(move |this, e: &MouseDownEvent, window, cx| this.merge_press(index, e, window, cx)),
    )
    .on_mouse_down(
        MouseButton::Right,
        cx.listener(move |this, e: &MouseDownEvent, window, cx| this.merge_text_menu(index, e, window, cx)),
    )
    .on_mouse_move(cx.listener(move |this, e: &MouseMoveEvent, _, cx| this.merge_hover(index, e, cx)))
    .on_hover(cx.listener(move |this, over: &bool, _, cx| {
        let over = *over;
        this.with_merge(cx, |m, _| {
            if index < m.editor_count() {
                let v = m.view_mut(index);
                v.pointer_in = over;
                if !over {
                    v.hover = None;
                }
            }
        });
    }))
    .child(
        canvas(
            {
                let areas = paint::Areas::of(&s);
                move |bounds, window, _| areas.hitboxes(bounds, window)
            },
            move |bounds, hits, window, cx| paint_editor(&s, bounds, hits, window, cx),
        )
        .size_full(),
    )
    .into_any_element()
}

/// The merge tool's own checkbox: a 14 px rounded square outlined in its side's colour, filled with a tick when
/// taken, a dash when partly.
fn check_box(side: Side, state: CheckState, disabled: bool) -> Div {
    let color = side_color(side);
    let tick = theme::app_bg();
    let on = state != CheckState::None;
    let mut d = div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(14.))
        .rounded(px(3.))
        .border(px(1.5))
        .border_color(color)
        .bg(if on { color } else { theme::app_bg() });
    if on {
        d = d.shadow(vec![BoxShadow {
            color: theme::app_bg(),
            offset: point(px(0.), px(0.)),
            blur_radius: px(0.),
            spread_radius: px(1.),
            inset: false,
        }]);
    }
    d = d.when(disabled, |d| d.opacity(0.5));
    match state {
        CheckState::All => d.child(icon("check", 12., tick)),
        CheckState::Some => d.child(icon("minus", 12., tick)),
        CheckState::None => d,
    }
}

fn pane_header(
    tool: &MergeTool,
    file: &ConflictFile,
    side: Side,
    cx: &mut Context<GitVolt>,
) -> impl IntoElement + use<> {
    let (label, stripe) = match side {
        Side::Current => (format!("Current: {}", file.label_current), theme::conflict_ours()),
        Side::Incoming => (format!("Incoming: {}", file.label_incoming), theme::conflict_theirs()),
    };
    let has = side_has_lines(&file.segments, side);
    let state = if has { side_state(&file.segments, &tool.picks, side) } else { CheckState::None };
    let key: SharedString = format!("merge-take-all-{}", side.index()).into();
    div()
        .relative()
        .flex()
        .flex_none()
        .h(px(BAR_H))
        .items_center()
        .gap(px(10.))
        .px(px(10.))
        .bg(theme::file_bar_bg())
        .border_b_1()
        .border_color(theme::section_border())
        .text_size(px(12.))
        .text_color(theme::text_normal())
        .child(div().absolute().left_0().top_0().bottom_0().w(px(3.)).bg(stripe))
        .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(label))
        .child(crate::ui::anchor(
            key.clone(),
            div()
                .id(ElementId::Name(key))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(4.))
                .whitespace_nowrap()
                .text_color(theme::text_secondary())
                .when(!has, |d| d.opacity(0.5))
                .when(has, |d| {
                    d.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| this.merge_take_all(side, cx)))
                })
                .child(check_box(side, state, false))
                .child("Take all from this side"),
        ))
}

fn merge_nav_button(
    id: &'static str,
    glyph: &'static str,
    label: String,
    forward: bool,
    cx: &mut Context<GitVolt>,
) -> impl IntoElement + use<> {
    tip(
        label,
        crate::ui::anchor(
            id,
            div()
                .id(id)
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .w(px(32.))
                .h(px(28.))
                .rounded(px(4.))
                .border_1()
                .border_color(theme::section_border())
                .bg(theme::control_bg())
                .cursor_pointer()
                .hover(|d| d.bg(theme::control_hover_bg()))
                .on_click(cx.listener(move |this, _, _, cx| this.merge_step(forward, cx)))
                .child(icon(glyph, 14., theme::text_normal())),
        ),
    )
}

fn plain_button(id: impl Into<ElementId>, label: impl Into<SharedString>, off: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .px(px(10.))
        .py(px(3.))
        .rounded(px(4.))
        .border_1()
        .border_color(theme::section_border())
        .bg(theme::control_bg())
        .text_color(theme::text_normal())
        .when(off, |d| d.opacity(0.5))
        .when(!off, |d| d.cursor_pointer().hover(|d| d.bg(theme::control_hover_bg())))
        .child(label.into())
}

fn output_bar(
    tool: &MergeTool,
    file: &ConflictFile,
    path: &str,
    cx: &mut Context<GitVolt>,
) -> impl IntoElement + use<> {
    let deleted = tool.base.is_none();
    let saving = tool.saving;
    let mut start = div()
        .flex()
        .flex_1()
        .min_w_0()
        .items_center()
        .gap(px(10.))
        .child(div().flex_none().font_weight(FontWeight::SEMIBOLD).child("Output"));
    if file.eol == "mixed" {
        start = start.child(
            div()
                .min_w_0()
                .truncate()
                .text_color(theme::text_secondary())
                .child("Mixed line endings: lines you type get one ending"),
        );
    }
    if deleted {
        start = start
            .child(div().min_w_0().truncate().text_color(theme::red()).child(format!("{path} was deleted on disk: copy the output, restore the file (Take current or Take incoming), then paste it in")))
            .child(plain_button("merge-copy-output", "Copy output", false).py(px(2.)).on_click(cx.listener(|this, _, _, cx| this.merge_copy_output(cx))));
    }
    let save_tip = if deleted {
        format!("{path} was deleted on disk")
    } else {
        format!("Save ({})", crate::commands::display_chord("Mod+S"))
    };
    let off = deleted || saving;
    let hover = Hsla { l: (theme::green().l * 1.12).min(1.), ..theme::green() };
    let save = div()
        .id("merge-save-button")
        .flex()
        .flex_none()
        .items_center()
        .h(px(22.))
        .px(px(10.))
        .rounded(px(4.))
        .border_1()
        .border_color(theme::green())
        .bg(theme::green())
        .text_color(theme::text_on_accent())
        .font_weight(FontWeight::SEMIBOLD)
        .when(off, |d| d.opacity(0.5))
        .when(!off, |d| d.cursor_pointer().hover(move |d| d.bg(hover)))
        .on_click(cx.listener(move |this, _, _, cx| {
            if !off {
                this.merge_save(false, cx);
            }
        }))
        .child("Save and mark resolved");
    div()
        .flex()
        .flex_none()
        .h(px(BAR_H))
        .items_center()
        .gap(px(10.))
        .px(px(10.))
        .bg(theme::file_bar_bg())
        .border_b_1()
        .border_color(theme::section_border())
        .text_size(px(12.))
        .text_color(theme::text_normal())
        .child(start)
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(2.))
                .child(
                    div()
                        .w(px(126.))
                        .flex()
                        .justify_center()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_color(theme::text_secondary())
                        .child(tool.count_text()),
                )
                .child(merge_nav_button(
                    "merge-prev",
                    "chevron-up",
                    format!("Previous conflict ({})", crate::commands::display_chord("Shift+F7")),
                    false,
                    cx,
                ))
                .child(merge_nav_button(
                    "merge-next",
                    "chevron-down",
                    format!("Next conflict ({})", crate::commands::display_chord("F7")),
                    true,
                    cx,
                )),
        )
        .child(
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .justify_end()
                .child(tip(save_tip, crate::ui::anchor("merge-save", save))),
        )
}

/// Find's matches and the current one, for editor `i`: the box searches one at a time.
fn found_in(find: &crate::find::FindState, i: usize) -> (Rc<Vec<crate::find::TextMatch>>, Option<usize>) {
    if find.open && find.merge_editor == i {
        (find.text_matches.clone(), find.text_index)
    } else {
        (Rc::default(), None)
    }
}

fn snapshot_pane(tool: &MergeTool, i: usize, find: &crate::find::FindState, cx: &mut Context<GitVolt>) -> Snapshot {
    let p = &tool.panes[i];
    let selection = p.anchor.filter(|a| *a != p.caret).map(|a| if a < p.caret { (a, p.caret) } else { (p.caret, a) });
    let (found, found_at) = found_in(find, i);
    let hover_button = p.view.hover.and_then(|n| {
        p.data
            .region_at(n + 1)
            .map(|(id, at)| (n, tool.picks.get(&id).is_some_and(|x| x.of(p.side).get(at).copied().unwrap_or(false))))
    });
    Snapshot {
        index: i,
        lines: p.view.lines.clone(),
        colours: p.view.colours.clone(),
        decos: pane_decos(tool, p),
        scroll: p.view.scroll,
        hscroll: p.view.hscroll,
        widest: p.view.widest,
        gutter: pane_gutter(),
        pane: true,
        marks: pane_marks(p),
        lanes: 2,
        pressable: p
            .data
            .regions
            .iter()
            .map(|r| r.start - 1..r.start - 1 + r.lines)
            .filter(|r| !r.is_empty())
            .collect(),
        drag: p.view.drag,
        hover_button,
        current_line: p.caret.0,
        caret: Some(p.caret),
        selection,
        found,
        found_at,
        focus: p.view.focus.clone(),
        body: p.view.body.clone(),
        input: None,
        weak: cx.weak_entity(),
    }
}

fn snapshot_output(tool: &MergeTool, find: &crate::find::FindState, cx: &mut Context<GitVolt>) -> Option<Snapshot> {
    let o = tool.output.as_ref()?;
    let pos = |at: usize| o.shown(at);
    let caret = pos(o.edit.buffer.caret());
    let sel = &o.edit.buffer.sel;
    let selection = (!sel.is_empty()).then(|| (pos(sel.start), pos(sel.end)));
    let (found, found_at) = found_in(find, 2);
    Some(Snapshot {
        index: 2,
        lines: o.view.lines.clone(),
        colours: o.view.colours.clone(),
        decos: output_decos(tool, o),
        scroll: o.view.scroll,
        hscroll: o.view.hscroll,
        widest: o.view.widest,
        gutter: out_gutter(),
        pane: false,
        marks: output_marks(tool, o),
        lanes: 1,
        pressable: Vec::new(),
        drag: o.view.drag,
        hover_button: None,
        current_line: caret.0,
        caret: Some(caret),
        selection,
        found,
        found_at,
        focus: o.edit.focus.clone(),
        body: o.view.body.clone(),
        input: Some(cx.entity()),
        weak: cx.weak_entity(),
    })
}

/// A hunk's checkbox, over the hunk column, for what's on screen: a control of its own, as in the web UI.
fn hunk_boxes(tool: &MergeTool, i: usize, file: &ConflictFile, cx: &mut Context<GitVolt>) -> Vec<AnyElement> {
    let p = &tool.panes[i];
    let mut out = Vec::new();
    let view_h = p.view.height;
    for (n, r) in p.data.regions.iter().enumerate() {
        let Some(seg) = file.conflict(r.id) else { continue };
        if r.lines == 0 || seg.of(p.side).is_empty() {
            continue;
        }
        let y = (r.start - 1) as f32 * crate::metrics::line_h() - p.view.scroll;
        if y + crate::metrics::line_h() <= 0. || y >= view_h {
            continue;
        }
        let state = tool.picks.get(&r.id).map_or(CheckState::None, |x| hunk_state(seg, x, p.side));
        let (id, side) = (r.id, p.side);
        let key: SharedString = format!("merge-hunk:{}:{}", side.index(), n + 1).into();
        out.push(
            crate::ui::anchor(
                key.clone(),
                div()
                    .id(ElementId::Name(key))
                    .absolute()
                    .left_0()
                    .top(px(y))
                    .w(px(HUNK_W))
                    .h(px(crate::metrics::line_h()))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| this.merge_toggle(id, side, None, cx)))
                    .child(check_box(side, state, false)),
            )
            .into_any_element(),
        );
    }
    out
}

/// The hovered line's button, as a control a script can press too; what it shows is the canvas's.
fn line_button(tool: &MergeTool, i: usize, cx: &mut Context<GitVolt>) -> Option<AnyElement> {
    let p = &tool.panes[i];
    let n = p.view.hover?;
    let (id, at) = p.data.region_at(n + 1)?;
    let side = p.side;
    let y = n as f32 * crate::metrics::line_h() - p.view.scroll;
    let key: SharedString = format!("merge-line:{}", side.index()).into();
    Some(
        crate::ui::anchor(
            key.clone(),
            div()
                .id(ElementId::Name(key))
                .absolute()
                .left(px(HUNK_W + crate::diff::view::num_w()))
                .top(px(y))
                .w(px(LANE_W))
                .h(px(crate::metrics::line_h()))
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| this.merge_toggle(id, side, Some(at), cx))),
        )
        .into_any_element(),
    )
}

fn non_text(tool: &MergeTool, file: &ConflictFile, repo: u32, cx: &mut Context<GitVolt>) -> AnyElement {
    let named = |label: &str, generic: &str| (!label.is_empty() && label != generic).then(|| label.to_string());
    let (cur, inc) = (named(&file.label_current, "Current"), named(&file.label_incoming, "Incoming"));
    let mut sentence = conflict_sentence(&file.kind, cur.as_deref(), inc.as_deref());
    if file.kind == "bothModified" {
        sentence.push_str(" (not text)");
    }
    let busy = tool.busy;
    let (worktree, path, base) = (tool.worktree.clone(), tool.path.clone(), tool.base.clone());
    let button =
        |id: &'static str, label: &'static str, kind: &'static str, danger: bool, cx: &mut Context<GitVolt>| {
            let (worktree, path, base) = (worktree.clone(), path.clone(), base.clone());
            crate::ui::anchor(
                id,
                div()
                    .id(id)
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .h(px(26.))
                    .px(px(10.))
                    .rounded(px(4.))
                    .border_1()
                    .bg(theme::control_bg())
                    .border_color(if danger { theme::red() } else { theme::section_border() })
                    .text_color(if danger { theme::red() } else { theme::text_normal() })
                    .when(busy, |d| d.opacity(0.5))
                    .when(!busy, |d| d.cursor_pointer().hover(|d| d.bg(theme::control_hover_bg())))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if busy {
                            return;
                        }
                        let ctx = WriteCtx { repo, worktree: worktree.clone() };
                        if kind != "delete" {
                            return this.resolve_file(&ctx, path.clone(), kind, base.clone(), ArmOrigin::None, cx);
                        }
                        // Delete file arms in place first.
                        let req = crate::ui::arm::ArmRequest::danger(
                            "Click again to delete the file",
                            format!("Delete {path}?"),
                            "Delete file",
                        );
                        let (this2, path, base) = (cx.weak_entity(), path.clone(), base.clone());
                        crate::ui::arm::request(
                            req,
                            ArmOrigin::control(id),
                            move |a, _, cx| {
                                if a.ok {
                                    this2
                                        .update(cx, |v, cx| v.resolve_file(&ctx, path, kind, base, ArmOrigin::None, cx))
                                        .ok();
                                }
                            },
                            window,
                            cx,
                        );
                    }))
                    .child(label),
            )
        };
    let current = button("merge-take-current", "Take current", "current", false, cx);
    let incoming = button("merge-take-incoming", "Take incoming", "incoming", false, cx);
    let delete = button("merge-delete-file", "Delete file", "delete", true, cx);
    div()
        .flex()
        .flex_col()
        .flex_1()
        .p(px(16.))
        .text_color(theme::text_normal())
        .child(div().mb(px(12.)).child(sentence))
        .child(div().flex().gap(px(8.)).child(current).child(incoming).child(delete))
        .into_any_element()
}

fn message(text: impl Into<SharedString>) -> AnyElement {
    div().flex_1().p(px(16.)).text_color(theme::text_secondary()).child(text.into()).into_any_element()
}

/// The center panel for a conflicted WIP file, in place of the diff.
pub(crate) fn merge_panel(
    tab: &Tab,
    diff: &DiffState,
    tool: Option<&MergeTool>,
    window: &Window,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    let repo = tab.id;
    let mut find = None;
    let body = match tool {
        None => message("Loading the conflict…"),
        Some(tool) => match &tool.loaded {
            Loaded::Loading => message("Loading the conflict…"),
            Loaded::Failed(e) => {
                let (worktree, path) = (tool.worktree.clone(), tool.path.clone());
                div()
                    .flex_1()
                    .p(px(16.))
                    .text_color(theme::text_secondary())
                    .child(format!("Couldn't read the conflict in {path}: {e}"))
                    .child(div().mt(px(8.)).child(plain_button("merge-retry", "Retry", false).on_click(cx.listener(
                        move |this, _, _, cx| this.read_conflict_again(repo, worktree.clone(), path.clone(), false, cx),
                    ))))
                    .into_any_element()
            }
            Loaded::Ready(None) => message(format!("{} isn't conflicted any more.", tool.path)),
            Loaded::Ready(Some(file)) if !file.textual() => non_text(tool, file, repo, cx),
            Loaded::Ready(Some(file)) => {
                let pane = |i: usize, cx: &mut Context<GitVolt>| {
                    let snapshot = snapshot_pane(tool, i, &tab.find, cx);
                    let side = tool.panes[i].side;
                    let boxes = hunk_boxes(tool, i, file, cx);
                    let line = line_button(tool, i, cx);
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .when(i == 1, |d| d.border_l_1().border_color(theme::section_border()))
                        .child(pane_header(tool, file, side, cx))
                        .child(
                            div()
                                .relative()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_h_0()
                                .overflow_hidden()
                                .child(editor(snapshot, cx))
                                .children(boxes)
                                .children(line),
                        )
                };
                let panes_h = tool.panes.first().map_or(0., |p| p.view.height) + BAR_H + 1.;
                let (left, right) = (pane(0, cx), pane(1, cx));
                let output = snapshot_output(tool, &tab.find, cx).map(|s| editor(s, cx));
                if tab.find.open {
                    find = Some(find_box(tool, &tab.find, panes_h, window, cx));
                }
                let bar = output_bar(tool, file, &tool.path, cx);
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .h(px(panes_h))
                            .border_b_1()
                            .border_color(theme::section_border())
                            .child(left)
                            .child(right),
                    )
                    .child(div().flex().flex_col().flex_1().min_h_0().child(bar).children(output))
                    .into_any_element()
            }
        },
    };
    div()
        .relative()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .bg(theme::app_bg())
        .child(crate::diff::view::header(diff, cx))
        .child(body)
        .children(find)
        .into_any_element()
}

/// The find box over the top right of the editor it searches, as Monaco's widget is over its editor, left of its strip.
fn find_box(
    tool: &MergeTool,
    find: &crate::find::FindState,
    panes_h: f32,
    window: &Window,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    let i = find.merge_editor.min(tool.editor_count() - 1);
    let (v, width) = (tool.view(i), tool.view(tool.editor_count() - 1).width);
    // The left pane's right edge is where the right one starts.
    let beside = if i == 0 { width - v.width } else { 0. };
    let right = (beside + STRIP_W).min(width - crate::find::EDITOR_BOX_W - crate::find::EDITOR_BOX_GAP).max(0.);
    // As far into the editor as the diff's box is into its text.
    let top = crate::metrics::panel_bar_h() + if i < tool.panes.len() { BAR_H } else { panes_h + BAR_H } + 4.;
    crate::find::editor_find(find, top, right, window, cx)
}

pub(crate) fn caret_bounds(m: &MergeTool, bounds: Bounds<Pixels>) -> Option<Bounds<Pixels>> {
    let o = m.output.as_ref()?;
    let (n, col) = o.edit.line_col(o.edit.buffer.caret());
    let y = n as f32 * crate::metrics::line_h() - o.view.scroll;
    Some(Bounds::new(
        bounds.origin + point(px(out_gutter() + col as f32 * crate::metrics::advance() - o.view.hscroll), px(y)),
        size(px(1.), px(crate::metrics::line_h())),
    ))
}
