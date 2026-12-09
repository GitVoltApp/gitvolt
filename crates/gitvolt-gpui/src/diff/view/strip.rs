//! The strips beside the text: the overview ruler, the minimap and the scrollbar, and dragging their sliders.

use super::data::ViewKind;
use super::layout::Layout;
use super::paint::num_w;
use super::state::{DiffState, Drag};
use super::{FOLD_W, MINIMAP_LINE, MINIMAP_MAX, RULER_W, SCROLLBAR_W};
use crate::app::GitVolt;
use crate::diff::model::{Same, Slider, mark_span, minimap_slider, scroll_held, slider_of};
use crate::theme;
use crate::ui::scrollbar::{minimap_slider_colour, pointer_on, thumb_colour};
use gpui::prelude::*;
use gpui::*;
use std::cell::Cell;
use std::rc::Rc;

/// What the overview ruler's pieces were worked out from: its marks ((first row, rows, removed?), `DiffState::ruler`), the
/// layout, the strip's height and the colours.
pub(super) type RulerKey = (Same<Vec<(usize, usize, bool)>>, Same<Layout>, f32, [Hsla; 2]);

impl DiffState {
    fn strip_slider(&self, minimap: bool, strip: f32) -> Option<Slider> {
        let (visible, content) = (self.layout.height, self.layout.total());
        if minimap {
            (content > visible)
                .then(|| minimap_slider(self.scroll, crate::metrics::line_h(), MINIMAP_LINE, strip, visible, content))
        } else {
            slider_of(visible, content, self.scroll, strip)
        }
    }

    /// A strip's slider is held: the minimap's, or the ruler's or scrollbar's.
    pub(crate) fn slider_held(&self, minimap: bool) -> bool {
        self.drag == Drag::Ruler && self.strip_held.is_some_and(|h| h.2 == minimap)
    }

    /// The minimap's first row: `MinimapLayout`'s start line, so the slider lies over the lines it stands for.
    fn minimap_first(&self, slider_top: f32) -> usize {
        self.layout.row_at(self.scroll).saturating_sub((slider_top / MINIMAP_LINE) as usize)
    }
}

/// A pixel wide over a strip's left edge, for the strip's press. At a fractional scale its drawing starts in the device pixel
/// that edge falls in, partly over the text beside it: a press there is the strip's, as all of what's drawn of it is, not a
/// selection's start in the text.
pub(crate) fn left_edge(id: &'static str) -> Stateful<Div> {
    div().id(id).absolute().left(px(-1.)).top_0().w(px(1.)).h_full().occlude()
}

/// A press on a strip: on its slider it holds the point it's on. Off it the view centres there: on the minimap on the line
/// pressed, as Monaco's, elsewhere by how far along. A held slider moves exactly as far as the pointer.
pub(crate) fn strip_events(
    el: Stateful<Div>,
    cell: Rc<Cell<Bounds<Pixels>>>,
    minimap: bool,
    cx: &mut Context<GitVolt>,
) -> Stateful<Div> {
    el.on_mouse_down(
        MouseButton::Left,
        cx.listener(move |this, e: &MouseDownEvent, _, cx| {
            let b = cell.get();
            this.with_diff(cx, |d| {
                let (y, strip) = ((e.position.y - b.origin.y).as_f32(), b.size.height.as_f32());
                let Some(s) = d.strip_slider(minimap, strip) else { return };
                let on_it = y >= s.top && y < s.top + s.height;
                if minimap && !on_it {
                    d.center_on(d.minimap_first(s.top) + (y / MINIMAP_LINE) as usize);
                }
                let s = d.strip_slider(minimap, strip).unwrap_or(s);
                // Off the minimap's slider once the view's centred, the pointer keeps its distance from it: it moves
                // by the pointer's travel, as Monaco's, rather than jumping under it.
                let at = if on_it || minimap { (y - s.top) / s.height.max(1.) } else { 0.5 };
                d.drag = Drag::Ruler;
                d.strip_held = Some((b, at, minimap));
                if !minimap {
                    d.scroll = scroll_held(&s, y, at, d.layout.max_scroll());
                }
            });
            // The strip's alone: nothing under it, the text over which a ruler lies, starts a selection.
            cx.stop_propagation();
        }),
    )
}

/// While a strip is held the pointer counts wherever it goes, off the strip and out of the window, until it's let go.
pub(crate) fn strip_drag(view: WeakEntity<GitVolt>, window: &mut Window) {
    let up = view.clone();
    window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
        if phase != DispatchPhase::Capture {
            return;
        }
        let _ = view.update(cx, |this, cx| {
            let Some(d) = this.tabs.get_mut(this.active).and_then(|t| t.diff.as_mut()) else { return };
            let (Drag::Ruler, Some((b, at, minimap))) = (d.drag, d.strip_held) else { return };
            if e.pressed_button == Some(MouseButton::Left) {
                if let Some(s) = d.strip_slider(minimap, b.size.height.as_f32()) {
                    d.scroll = scroll_held(&s, (e.position.y - b.origin.y).as_f32(), at, d.layout.max_scroll());
                }
            } else {
                d.drag = Drag::None;
                d.strip_held = None;
            }
            cx.notify();
            cx.stop_propagation();
        });
    });
    window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
        if phase != DispatchPhase::Capture || e.button != MouseButton::Left {
            return;
        }
        let _ = up.update(cx, |this, cx| {
            let Some(d) = this.tabs.get_mut(this.active).and_then(|t| t.diff.as_mut()) else { return };
            if d.drag == Drag::Ruler {
                d.drag = Drag::None;
                d.strip_held = None;
                cx.notify();
            }
        });
    });
}

/// The overview ruler: each change's place in the file, and the viewport.
pub(super) fn ruler(diff: &DiffState, cx: &mut Context<GitVolt>) -> impl IntoElement + use<> {
    let marks = diff.ruler.clone();
    let cache = diff.ruler_cache.clone();
    let layout = diff.layout.clone();
    let scroll = diff.scroll;
    let held = diff.slider_held(false);
    let cell = Rc::new(Cell::new(Bounds::<Pixels>::default()));
    let (paint_cell, edge_cell) = (cell.clone(), cell.clone());
    let view = cx.weak_entity();
    let bar = div().id("diff-ruler").relative().flex_none().w(px(RULER_W)).h_full();
    strip_events(bar, cell, false, cx).child(strip_events(left_edge("diff-ruler-edge"), edge_cell, false, cx)).child(
        canvas(
            |_, _, _| {},
            move |b, _, window, _| {
                super::timed("ruler", || {
                    paint_cell.set(b);
                    strip_drag(view.clone(), window);
                    let total = layout.total().max(1.);
                    let strip = b.size.height.as_f32();
                    let half = b.size.width / 2.;
                    // Removed on the left lane, added on the right.
                    let colours = [theme::ruler_removed(), theme::ruler_added()];
                    let pieces =
                        cache.borrow_mut().pieces((Same(marks.clone()), Same(layout.clone()), strip, colours), || {
                            let (ratio, top_of) =
                                (strip / total, |row: usize| layout.offsets.get(row).copied().unwrap_or(0.));
                            marks
                                .iter()
                                .map(|&(first, rows, removed)| {
                                    let (top, h) =
                                        mark_span(top_of(first), top_of(first + rows) - top_of(first), ratio, strip);
                                    (usize::from(!removed), top, h, colours[usize::from(!removed)])
                                })
                                .collect()
                        });
                    for p in pieces.iter() {
                        let x = if p.lane == 0 { b.origin.x } else { b.origin.x + half };
                        window.paint_quad(fill(
                            Bounds::new(point(x, b.origin.y + px(p.top)), size(half, px(p.height))),
                            p.colour,
                        ));
                    }
                    if let Some(s) = slider_of(layout.height, total, scroll, strip) {
                        let at =
                            Bounds::new(point(b.origin.x, b.origin.y + px(s.top)), size(b.size.width, px(s.height)));
                        let colour = thumb_colour(pointer_on(at, window), held);
                        window.paint_quad(fill(at, colour));
                    }
                })
            },
        )
        .size_full(),
    )
}

/// File View's strip: the file in small, each character a pixel wide, and the viewport over it.
pub(super) fn minimap(diff: &DiffState, width: f32, cx: &mut Context<GitVolt>) -> impl IntoElement + use<> {
    let held = diff.slider_held(true);
    let hover = diff.minimap_hover || held;
    let (data, hl, rows, layout, scroll) =
        (diff.data.clone(), diff.highlight.clone(), diff.rows.clone(), diff.layout.clone(), diff.scroll);
    let bands = diff.minimap_bands.clone();
    let occurrences = diff.occurrences.marks();
    let selection = diff.occurrence_ends();
    let cell = Rc::new(Cell::new(Bounds::<Pixels>::default()));
    let (paint_cell, edge_cell) = (cell.clone(), cell.clone());
    let view = cx.weak_entity();
    let bar = div().id("minimap").relative().flex_none().w(px(width)).h_full().on_hover(cx.listener(
        |this, on: &bool, _, cx| {
            this.with_diff(cx, |d| d.minimap_hover = *on);
        },
    ));
    strip_events(bar, cell, true, cx).child(strip_events(left_edge("minimap-edge"), edge_cell, true, cx)).child(
        canvas(
            |_, _, _| {},
            move |b, _, window, _| {
                super::timed("minimap", || {
                    paint_cell.set(b);
                    strip_drag(view.clone(), window);
                    let Some(data) = &data else { return };
                    let height = b.size.height.as_f32();
                    let shown = (height / MINIMAP_LINE) as usize;
                    let top_row = layout.row_at(scroll);
                    let slider = minimap_slider(
                        scroll,
                        crate::metrics::line_h(),
                        MINIMAP_LINE,
                        height,
                        layout.height,
                        layout.total().max(1.),
                    );
                    // A long file's map moves slower than the file, so it stays under the viewport.
                    let first = top_row.saturating_sub((slider.top / MINIMAP_LINE) as usize);
                    window.with_content_mask(Some(ContentMask { bounds: b }), |window| {
                        let line_of = |r: &crate::diff::model::Row| match (r.new, r.old) {
                            (Some(n), _) => data.new.lines.get(n as usize),
                            (None, Some(n)) => data.old.lines.get(n as usize),
                            _ => None,
                        };
                        let source = super::bands::Source {
                            data: data.clone(),
                            highlight: hl.clone(),
                            rows: rows.clone(),
                            width: width as usize,
                        };
                        bands.borrow_mut().paint(source, first, shown, b.origin, window);
                        // Monaco's decorations over the text (`renderDecorations`): a band across the map at half strength on the
                        // selection's lines, then on each other line with an occurrence of the word, then the selection's
                        // characters and the occurrences', where they are in their lines (`MinimapPosition.Inline`).
                        let e = theme::editor();
                        let scale = window.scale_factor();
                        let snap = |v: f32| px((v * scale).round() / scale);
                        let mark = |i: usize, from: f32, to: f32, colour: Hsla, window: &mut Window| {
                            let y = b.origin.y.as_f32() + i as f32 * MINIMAP_LINE;
                            let x = b.origin.x.as_f32();
                            window.paint_quad(fill(
                                Bounds::from_corners(
                                    point(snap(x + from), snap(y)),
                                    point(snap(x + to), snap(y + MINIMAP_LINE)),
                                ),
                                colour,
                            ));
                        };
                        let half = |c: Hsla| Hsla { a: c.a * 0.5, ..c };
                        let selected = |ix: usize| {
                            selection.is_some_and(|(a, h, _)| (a.row.min(h.row)..=a.row.max(h.row)).contains(&ix))
                        };
                        let words_on = |r: &crate::diff::model::Row| {
                            let n = if occurrences.old_side { r.old } else { r.new };
                            n.map_or(&[][..], |n| super::occurrences::on_line(&occurrences.words, n))
                        };
                        let full = b.size.width.as_f32();
                        for (i, r) in rows.iter().enumerate().skip(first).take(shown) {
                            if selected(i) {
                                mark(i - first, 0., full, half(e.minimap_selection), window);
                            } else if !words_on(r).is_empty() {
                                mark(i - first, 0., full, half(e.minimap_occurrence), window);
                            }
                        }
                        if let Some((anchor, head, _)) = selection.filter(|(a, h, _)| a != h) {
                            let (start, end) = if (anchor.row, anchor.byte) <= (head.row, head.byte) {
                                (anchor, head)
                            } else {
                                (head, anchor)
                            };
                            for ix in start.row.max(first)..=end.row.min((first + shown).saturating_sub(1)) {
                                let len = rows.get(ix).and_then(line_of).map_or(0, |l| l.text.len());
                                let from = if ix == start.row { start.byte } else { 0 };
                                let to = if ix == end.row { end.byte } else { len };
                                let (from, to) = (from.min(width as usize), to.min(width as usize));
                                if from < to {
                                    mark(ix - first, from as f32, to as f32, e.minimap_selection, window);
                                }
                            }
                        }
                        for (i, r) in rows.iter().enumerate().skip(first).take(shown) {
                            for &(_, from, to) in words_on(r) {
                                let (from, to) = (from.min(width as usize), to.min(width as usize));
                                if to <= from {
                                    continue;
                                }
                                mark(i - first, from as f32, to as f32, e.minimap_occurrence, window);
                                #[cfg(test)]
                                super::paint::PAINTED
                                    .with_borrow_mut(|p| p.push(super::paint::Painted::MinimapMark(i, from, to)));
                            }
                        }
                    });
                    // Monaco's `showSlider: mouseover`.
                    if hover {
                        let at = Bounds::new(
                            point(b.origin.x, b.origin.y + px(slider.top)),
                            size(b.size.width, px(slider.height)),
                        );
                        let colour = minimap_slider_colour(pointer_on(at, window), held);
                        window.paint_quad(fill(at, colour));
                    }
                })
            },
        )
        .size_full(),
    )
}

/// File View's scrollbar: a thumb, with no track.
pub(super) fn scrollbar(diff: &DiffState, cx: &mut Context<GitVolt>) -> impl IntoElement + use<> {
    let (layout, scroll) = (diff.layout.clone(), diff.scroll);
    let marks = diff.occurrences.word_rows(&diff.rows);
    let held = diff.slider_held(false);
    let cell = Rc::new(Cell::new(Bounds::<Pixels>::default()));
    let paint_cell = cell.clone();
    let view = cx.weak_entity();
    let bar = div().id("diff-scrollbar").flex_none().w(px(SCROLLBAR_W)).h_full();
    strip_events(bar, cell, false, cx).child(
        canvas(
            |_, _, _| {},
            move |b, _, window, _| {
                paint_cell.set(b);
                strip_drag(view.clone(), window);
                // The scrollbar's the editor's overview ruler, under its thumb.
                super::occurrences::paint_ruler_marks(marks.clone(), &layout, b, window);
                let Some(s) = slider_of(layout.height, layout.total().max(1.), scroll, b.size.height.as_f32()) else {
                    return;
                };
                let at = Bounds::new(point(b.origin.x, b.origin.y + px(s.top)), size(b.size.width, px(s.height)));
                let colour = thumb_colour(pointer_on(at, window), held);
                window.paint_quad(fill(at, colour));
            },
        )
        .size_full(),
    )
}

/// Diff View's strip at the right edge of each side's pane, where its editor's overview ruler has the word's occurrences
/// (painted with the text): its editor's scrollbar, so a press there, its left edge's pixel included, scrolls as the ruler's
/// does rather than pressing in the text.
pub(super) fn pane_strips(diff: &DiffState, cx: &mut Context<GitVolt>) -> Vec<AnyElement> {
    if diff.view != ViewKind::Diff {
        return Vec::new();
    }
    let panes: &[(&'static str, &'static str, bool)] = if diff.split() {
        &[("pane-strip-old", "pane-strip-old-edge", true), ("pane-strip", "pane-strip-edge", false)]
    } else {
        &[("pane-strip", "pane-strip-edge", false)]
    };
    panes
        .iter()
        .map(|&(id, edge, old)| {
            let cell = Rc::new(Cell::new(Bounds::<Pixels>::default()));
            let (paint_cell, edge_cell) = (cell.clone(), cell.clone());
            let view = cx.weak_entity();
            let bar = div().id(id).absolute().top_0().h_full().w(px(SCROLLBAR_W)).cursor_default();
            let bar = if old { bar.right(relative(0.5)) } else { bar.right_0() };
            strip_events(bar, cell, false, cx)
                .child(strip_events(left_edge(edge), edge_cell, false, cx))
                .child(
                    canvas(
                        |_, _, _| {},
                        move |b, _, window, _| {
                            paint_cell.set(b);
                            strip_drag(view.clone(), window);
                        },
                    )
                    .size_full(),
                )
                .into_any_element()
        })
        .collect()
}

pub(super) fn minimap_width(width: f32) -> f32 {
    if !crate::metrics::editor_style().minimap {
        return 0.;
    }
    // Monaco's layout: what's left beside the margin and the scrollbar, at a character's width and two.
    ((width - num_w() - FOLD_W - SCROLLBAR_W) / (crate::metrics::advance() + 2.)).min(MINIMAP_MAX).floor()
}
