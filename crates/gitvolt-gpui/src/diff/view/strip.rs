//! The strips beside the text: the overview ruler, the minimap and the scrollbar, and dragging their sliders.

use super::layout::Layout;
use super::paint::{num_w, spans_of};
use super::state::{DiffState, Drag};
use super::{FOLD_W, MINIMAP_LINE, MINIMAP_MAX, RULER_W, SCROLLBAR_W};
use crate::app::GitVolt;
use crate::diff::model::{Same, Slider, mark_span, minimap_slider, scroll_held, slider_of};
use crate::theme;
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

    /// The minimap's first row: `MinimapLayout`'s start line, so the slider lies over the lines it stands for.
    fn minimap_first(&self, slider_top: f32) -> usize {
        self.layout.row_at(self.scroll).saturating_sub((slider_top / MINIMAP_LINE) as usize)
    }
}

/// A press on a strip: on its slider it holds the point it's on. Off it the view centres there: on the minimap on the line
/// pressed, as Monaco's, elsewhere by how far along.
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
                let at = if on_it || minimap { ((y - s.top) / s.height).clamp(0., 1.) } else { 0.5 };
                d.drag = Drag::Ruler;
                d.strip_held = Some((b, at, minimap));
                if !minimap {
                    d.scroll = scroll_held(&s, y, at, d.layout.max_scroll());
                }
            });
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

/// A slider's colour: Monaco's on hover and while it's held.
fn slider_tint(diff_hover: bool, held: bool) -> Hsla {
    if diff_hover || held { theme::scroll_thumb_hover() } else { theme::scroll_thumb() }
}

/// The overview ruler: each change's place in the file, and the viewport.
pub(super) fn ruler(diff: &DiffState, cx: &mut Context<GitVolt>) -> impl IntoElement + use<> {
    let marks = diff.ruler.clone();
    let cache = diff.ruler_cache.clone();
    let layout = diff.layout.clone();
    let scroll = diff.scroll;
    let tint = slider_tint(diff.ruler_hover, diff.drag == Drag::Ruler);
    let cell = Rc::new(Cell::new(Bounds::<Pixels>::default()));
    let paint_cell = cell.clone();
    let view = cx.weak_entity();
    let bar = div()
        .id("diff-ruler")
        .flex_none()
        .w(px(RULER_W))
        .h_full()
        .on_hover(cx.listener(|this, on: &bool, _, cx| this.with_diff(cx, |d| d.ruler_hover = *on)));
    strip_events(bar, cell, false, cx).child(
        canvas(
            |_, _, _| {},
            move |b, _, window, _| {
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
                    window.paint_quad(fill(
                        Bounds::new(point(b.origin.x, b.origin.y + px(s.top)), size(b.size.width, px(s.height))),
                        tint,
                    ));
                }
            },
        )
        .size_full(),
    )
}

/// File View's strip: the file in small, each character a pixel wide, and the viewport over it.
pub(super) fn minimap(diff: &DiffState, width: f32, cx: &mut Context<GitVolt>) -> impl IntoElement + use<> {
    let hover = diff.minimap_hover || diff.strip_held.is_some_and(|h| h.2);
    let (data, hl, rows, layout, scroll) =
        (diff.data.clone(), diff.highlight.clone(), diff.rows.clone(), diff.layout.clone(), diff.scroll);
    let cell = Rc::new(Cell::new(Bounds::<Pixels>::default()));
    let paint_cell = cell.clone();
    let view = cx.weak_entity();
    let bar = div().id("minimap").flex_none().w(px(width)).h_full().on_hover(cx.listener(|this, on: &bool, _, cx| {
        this.with_diff(cx, |d| d.minimap_hover = *on);
    }));
    strip_events(bar, cell, true, cx).child(
        canvas(
            |_, _, _| {},
            move |b, _, window, _| {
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
                    for (i, r) in rows.iter().skip(first).take(shown).enumerate() {
                        let (side, pieces, n) = match (r.new, r.old) {
                            (Some(n), _) => (&data.new, &hl.new, n),
                            (None, Some(n)) => (&data.old, &hl.old, n),
                            _ => continue,
                        };
                        let text = side.lines[n as usize].text.as_bytes();
                        let y = b.origin.y + px(i as f32 * MINIMAP_LINE);
                        let mut paint = |from: usize, to: usize, color: Hsla| {
                            let to = to.min(width as usize);
                            let mut at = from;
                            while at < to {
                                if text.get(at) == Some(&b' ') {
                                    at += 1;
                                    continue;
                                }
                                let end = (at..to).find(|k| text.get(*k) == Some(&b' ')).unwrap_or(to);
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(b.origin.x + px(at as f32), y),
                                        size(px((end - at) as f32), px(MINIMAP_LINE - 0.5)),
                                    ),
                                    color,
                                ));
                                at = end;
                            }
                        };
                        let spans = spans_of(pieces, n);
                        if spans.is_empty() {
                            paint(0, text.len(), Hsla { a: 0.6, ..theme::editor().foreground });
                        } else {
                            for s in spans {
                                paint(
                                    s.start as usize,
                                    (s.end as usize).min(text.len()),
                                    Hsla { a: 0.75, ..theme::c(s.color) },
                                );
                            }
                        }
                    }
                });
                // Monaco's `showSlider: mouseover`.
                if hover {
                    window.paint_quad(fill(
                        Bounds::new(
                            point(b.origin.x, b.origin.y + px(slider.top)),
                            size(b.size.width, px(slider.height)),
                        ),
                        theme::scroll_thumb(),
                    ));
                }
            },
        )
        .size_full(),
    )
}

/// File View's scrollbar: a thumb, with no track.
pub(super) fn scrollbar(diff: &DiffState, cx: &mut Context<GitVolt>) -> impl IntoElement + use<> {
    let (layout, scroll) = (diff.layout.clone(), diff.scroll);
    let tint = slider_tint(diff.ruler_hover, diff.drag == Drag::Ruler);
    let cell = Rc::new(Cell::new(Bounds::<Pixels>::default()));
    let paint_cell = cell.clone();
    let view = cx.weak_entity();
    let bar = div()
        .id("diff-scrollbar")
        .flex_none()
        .w(px(SCROLLBAR_W))
        .h_full()
        .on_hover(cx.listener(|this, on: &bool, _, cx| this.with_diff(cx, |d| d.ruler_hover = *on)));
    strip_events(bar, cell, false, cx).child(
        canvas(
            |_, _, _| {},
            move |b, _, window, _| {
                paint_cell.set(b);
                strip_drag(view.clone(), window);
                let Some(s) = slider_of(layout.height, layout.total().max(1.), scroll, b.size.height.as_f32()) else {
                    return;
                };
                window.paint_quad(fill(
                    Bounds::new(point(b.origin.x, b.origin.y + px(s.top)), size(b.size.width, px(s.height))),
                    tint,
                ));
            },
        )
        .size_full(),
    )
}

pub(super) fn minimap_width(width: f32) -> f32 {
    if !crate::metrics::editor_style().minimap {
        return 0.;
    }
    // Monaco's layout: what's left beside the margin and the scrollbar, at a character's width and two.
    ((width - num_w() - FOLD_W - SCROLLBAR_W) / (crate::metrics::advance() + 2.)).min(MINIMAP_MAX).floor()
}
