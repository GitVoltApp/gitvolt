//! A field's GPUI element: shapes and wraps the lines, scrolls to the caret, and paints the selection and caret.

use super::{InputElement, Laid, Prepainted, spelling};
use crate::theme;
use gpui::prelude::*;
use gpui::*;
use std::ops::Range;

impl IntoElement for InputElement {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

/// The visual rows of a shaped line, as index ranges.
pub(super) fn rows_of(line: &WrappedLine) -> Vec<Range<usize>> {
    let mut out = Vec::with_capacity(line.wrap_boundaries.len() + 1);
    let mut start = 0;
    for b in line.wrap_boundaries.iter() {
        let end = line.unwrapped_layout.runs[b.run_ix].glyphs[b.glyph_ix].index;
        out.push(start..end);
        start = end;
    }
    out.push(start..line.len());
    out
}

impl Element for InputElement {
    type RequestLayoutState = ();
    type PrepaintState = Prepainted;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let input = self.input.read(cx);
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        if input.plain && input.multiline {
            // As tall as its lines, wrapped at the width it's given.
            let text = input.buffer.flat_arc().clone();
            let text_style = window.text_style();
            let (font, font_size, line_h) =
                (text_style.font(), text_style.font_size.to_pixels(window.rem_size()), window.line_height());
            let layout = window.request_measured_layout(style, move |known, available, window, _| {
                let width = known.width.or(match available.width {
                    AvailableSpace::Definite(w) => Some(w),
                    _ => None,
                });
                let run = TextRun {
                    len: text.len(),
                    font: font.clone(),
                    color: Hsla::default(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let lines = window
                    .text_system()
                    .shape_text(SharedString::from(text.to_string()), font_size, &[run], width, None)
                    .unwrap_or_default();
                let height = lines.iter().map(|l| l.size(line_h).height).sum::<Pixels>().max(line_h);
                size(width.unwrap_or_default(), height)
            });
            return (layout, ());
        }
        style.size.height = if input.multiline { relative(1.).into() } else { window.line_height().into() };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Prepainted {
        let input = self.input.read(cx);
        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line_h = window.line_height();
        let empty = input.buffer.is_empty();
        let shown: SharedString = if empty {
            input.placeholder.clone()
        } else if input.secret {
            "*".repeat(input.buffer.len()).into()
        } else {
            input.buffer.flat_arc().into()
        };
        let color = if empty {
            input.placeholder_color.unwrap_or_else(theme::text_disabled)
        } else {
            input.text_color.unwrap_or(style.color)
        };
        let run = TextRun {
            len: shown.len(),
            font: style.font(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let runs: Vec<TextRun> = match input.buffer.marked.as_ref().filter(|_| !empty) {
            Some(m) => vec![
                TextRun { len: m.start, ..run.clone() },
                TextRun {
                    len: m.end - m.start,
                    underline: Some(UnderlineStyle { color: Some(run.color), thickness: px(1.), wavy: false }),
                    ..run.clone()
                },
                TextRun { len: shown.len() - m.end, ..run },
            ],
            None => vec![run],
        };
        let wrap = input.multiline.then_some(bounds.size.width);
        let shaped = window.text_system().shape_text(shown.clone(), font_size, &runs, wrap, None).unwrap_or_default();
        let mut lines = Vec::with_capacity(shaped.len());
        let (mut start, mut y) = (0, px(0.));
        for line in shaped {
            let h = line.size(line_h).height;
            let len = line.len();
            lines.push(Laid { start, y, line });
            start += len + 1;
            y += h;
        }
        let total = y;
        let locate = |at: usize| -> Point<Pixels> {
            for l in lines.iter().rev() {
                if at >= l.start {
                    let p = l.line.position_for_index(at - l.start, line_h).unwrap_or_default();
                    return point(p.x, l.y + p.y);
                }
            }
            Point::default()
        };
        let caret_at = if empty { Point::default() } else { locate(input.buffer.caret()) };
        // Keep the caret in view, only when it moved: a wheel over a textarea stays where it went.
        let mut scroll = input.scroll;
        let follow = input.follow_caret || input.last_caret != input.buffer.caret();
        if input.multiline {
            if follow {
                if caret_at.y < scroll {
                    scroll = caret_at.y;
                } else if caret_at.y + line_h > scroll + bounds.size.height {
                    scroll = caret_at.y + line_h - bounds.size.height;
                }
            }
            scroll = scroll.clamp(px(0.), (total - bounds.size.height).max(px(0.)));
        } else {
            let width = lines.first().map_or(px(0.), |l| l.line.size(line_h).width);
            if follow {
                let room = (bounds.size.width - px(1.)).max(px(0.));
                if caret_at.x < scroll {
                    scroll = caret_at.x;
                } else if caret_at.x > scroll + room {
                    scroll = caret_at.x - room;
                }
            }
            scroll = scroll.clamp(px(0.), (width - bounds.size.width + px(1.)).max(px(0.)));
        }
        let shift = if input.multiline { point(px(0.), -scroll) } else { point(-scroll, px(0.)) };
        let mut selection = Vec::new();
        let sel = input.buffer.sel.clone();
        if !sel.is_empty() && !empty {
            for l in &lines {
                let line_end = l.start + l.line.len();
                if sel.end < l.start || sel.start > line_end {
                    continue;
                }
                for (ix, row) in rows_of(&l.line).into_iter().enumerate() {
                    let (a, b) = (sel.start.max(l.start + row.start), sel.end.min(l.start + row.end));
                    if a > b || (a == b && !(b == line_end && sel.end > line_end)) {
                        continue;
                    }
                    let x0 = l.line.unwrapped_layout.x_for_index(row.start);
                    let x_a = l.line.unwrapped_layout.x_for_index(a - l.start) - x0;
                    let x_b = l.line.unwrapped_layout.x_for_index(b - l.start) - x0;
                    // A selected line break shows as a sliver, as a browser draws it.
                    let extra = if sel.end > line_end && b == line_end { px(5.) } else { px(0.) };
                    let top = l.y + line_h * ix as f32;
                    selection.push(Bounds::from_corners(
                        bounds.origin + shift + point(x_a, top),
                        bounds.origin + shift + point(x_b + extra, top + line_h),
                    ));
                }
            }
        }
        // A dragged selection's drop point has a caret of its own, the selection still shown.
        let drop =
            input.drag_text.as_ref().and_then(|d| d.drop).filter(|&at| !empty && at <= input.buffer.len()).map(locate);
        let caret = drop
            .or(sel.is_empty().then_some(caret_at))
            .map(|at| Bounds::new(bounds.origin + shift + at, size(px(1.), line_h)));
        let visible = if input.multiline {
            spelling::visible_lines(&lines, line_h, scroll, bounds.size.height)
        } else {
            0..lines.len()
        };
        let focused = input.focus.is_focused(window);
        let squiggles = self.input.update(cx, |i, cx| {
            i.scroll = scroll;
            i.follow_caret = false;
            i.last_caret = i.buffer.caret();
            i.viewport = bounds.size;
            i.origin = bounds.origin;
            i.line_h = line_h;
            i.spell_refresh(visible, cx);
            spelling::squiggles(&lines, line_h, i.spelling.shown(i.buffer.caret(), focused))
        });
        Prepainted { lines, placeholder: empty, selection, caret, scroll, line_h, squiggles }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        p: &mut Prepainted,
        window: &mut Window,
        cx: &mut App,
    ) {
        let input = self.input.read(cx);
        let (focus, multiline, disabled) = (input.focus.clone(), input.multiline, input.disabled);
        // A press that selects follows the pointer anywhere in the window until it's let go: past the text's edge, the text scrolls.
        if input.selecting {
            let (moved, up) = (self.input.clone(), self.input.clone());
            window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                if phase != DispatchPhase::Capture {
                    return;
                }
                moved.update(cx, |i, cx| {
                    if !i.selecting {
                        return;
                    }
                    if e.pressed_button != Some(MouseButton::Left) {
                        i.selecting = false;
                        i.drag_pos = None;
                        return;
                    }
                    i.drag_pos = Some(e.position);
                    i.drag_to(e.position, cx);
                    if i.past_edge(e.position) {
                        i.drag_scroll(cx);
                    }
                });
            });
            window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture && e.button == MouseButton::Left {
                    up.update(cx, |i, _| {
                        i.selecting = false;
                        i.drag_pos = None;
                    });
                }
            });
        }
        // A dragged selection follows the pointer out of the field, where its drop point goes.
        if input.drag_text.is_some() {
            let moved = self.input.clone();
            window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture {
                    moved.update(cx, |i, cx| i.drag_text_to(e, bounds.contains(&e.position), cx));
                }
            });
        }
        window.handle_input(&focus, ElementInputHandler::new(bounds, self.input.clone()), cx);
        let focused = focus.is_focused(window);
        let shift = if multiline { point(px(0.), -p.scroll) } else { point(-p.scroll, px(0.)) };
        let line_h = p.line_h;
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            if focused {
                for s in &p.selection {
                    window.paint_quad(fill(*s, theme::selection_bg()));
                }
            }
            for l in &p.lines {
                let y = bounds.origin.y + shift.y + l.y;
                if y + l.line.size(line_h).height >= bounds.top() && y <= bounds.bottom() {
                    l.line.paint(point(bounds.origin.x + shift.x, y), line_h, TextAlign::Left, None, window, cx).ok();
                }
            }
            for q in &p.squiggles {
                spelling::paint_squiggle(bounds.origin + shift + q.start, q.width, window);
            }
            // A drop point's caret doesn't blink.
            let input = self.input.read(cx);
            let steady = input.drag_text.as_ref().is_some_and(|d| d.drop.is_some());
            if focused
                && !disabled
                && (!input.plain || steady)
                && let Some(c) = p.caret
            {
                let dark = (!steady).then(|| input.blink_off.clone());
                if !crate::ui::spin::caret(c, theme::text_selected(), dark.clone(), window)
                    && !dark.is_some_and(|d| d.get())
                {
                    window.paint_quad(fill(c, theme::text_selected()));
                }
            }
        });
        let lines = std::mem::take(&mut p.lines);
        let placeholder = p.placeholder;
        let rewrapped = self.input.update(cx, |i, _| {
            let before = i.wrapped_lines();
            i.laid = if placeholder { Vec::new() } else { lines };
            i.wrapped_lines() != before
        });
        // A box that grows with its wrapped lines (`grown_rows`) reads them in the next frame's layout.
        if rewrapped {
            window.on_next_frame(|window, _| window.refresh());
        }
    }
}
