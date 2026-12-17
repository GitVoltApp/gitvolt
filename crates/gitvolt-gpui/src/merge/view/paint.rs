//! The merge editors' canvases: the text with its tints, the hunk column and numbers, the strip, and each area's pointer.

use super::{SCROLLBAR_H, Snapshot};
use crate::diff::model::{mark_span, slider_of};
use crate::diff::view::{HPane, mono, runs};
use crate::merge::{COLOUR_CHUNK, HUNK_W, LANE_W, PaneDrag, STRIP_W, out_gutter, pane_gutter};
use crate::theme;
use crate::ui::cursor;
use crate::ui::scrollbar::{pointer_on, thumb_colour};
use gpui::*;
use std::ops::Range;

/// What an editor's areas are, for their hitboxes: the text's, the strip's, the sideways bar's and the hunk column's and
/// line buttons' cells on a pane's region lines.
pub(super) struct Areas {
    gutter: f32,
    widest: usize,
    scroll: f32,
    pressable: Vec<Range<usize>>,
}

/// The editor's hitboxes: the whole, the text (the I-beam), the strip and the sideways bar (the arrow, as the diff's
/// scrollbars), and the cells a press ticks in (the hand, the web's `.merge-hunk` and `.merge-line-btn`). The numbers keep
/// the arrow, Monaco's.
pub(super) struct Hits {
    body: Hitbox,
    text: Hitbox,
    strip: Hitbox,
    bar: Option<Hitbox>,
    cells: Vec<Hitbox>,
}

impl Areas {
    pub(super) fn of(s: &Snapshot) -> Self {
        Self { gutter: s.gutter, widest: s.widest, scroll: s.scroll, pressable: s.pressable.clone() }
    }

    fn hpane(&self, width: f32) -> HPane {
        HPane {
            left: self.gutter,
            room: width - STRIP_W - self.gutter,
            content: self.widest as f32 * crate::metrics::advance(),
        }
    }

    pub(super) fn hitboxes(&self, b: Bounds<Pixels>, window: &mut Window) -> Hits {
        let (width, height) = (b.size.width.as_f32(), b.size.height.as_f32());
        let view_right = width - STRIP_W;
        let bar = self.hpane(width).max() > 0.;
        let at = |x: f32, y: f32, w: f32, h: f32| {
            Bounds::new(b.origin + point(px(x), px(y)), size(px(w.max(0.)), px(h.max(0.))))
        };
        let normal = HitboxBehavior::Normal;
        let text_h = if bar { height - SCROLLBAR_H } else { height };
        let line_h = crate::metrics::line_h();
        let mut cells = Vec::new();
        for r in &self.pressable {
            let (top, bottom) =
                ((r.start as f32 * line_h - self.scroll).max(0.), (r.end as f32 * line_h - self.scroll).min(height));
            if bottom > top {
                let lane = HUNK_W + crate::diff::view::num_w();
                cells.push(window.insert_hitbox(at(0., top, HUNK_W, bottom - top), normal));
                cells.push(window.insert_hitbox(at(lane, top, LANE_W, bottom - top), normal));
            }
        }
        Hits {
            body: window.insert_hitbox(b, normal),
            text: window.insert_hitbox(at(self.gutter, 0., view_right - self.gutter, text_h), normal),
            strip: window.insert_hitbox(at(view_right, 0., STRIP_W, height), normal),
            bar: bar
                .then(|| window.insert_hitbox(at(self.gutter, text_h, view_right - self.gutter, SCROLLBAR_H), normal)),
            cells,
        }
    }
}

pub(super) fn paint_editor(s: &Snapshot, b: Bounds<Pixels>, hits: Hits, window: &mut Window, cx: &mut App) {
    s.body.set(b);
    if let Some(entity) = &s.input {
        window.handle_input(&s.focus, ElementInputHandler::new(b, entity.clone()), cx);
    }
    let focused = s.focus.is_focused(window);
    let (width, height) = (b.size.width.as_f32(), b.size.height.as_f32());
    let view_right = width - STRIP_W;
    // A held slider keeps the arrow wherever the pointer goes, as the diff's; else each area its own.
    if matches!(s.drag, PaneDrag::Strip | PaneDrag::Horizontal) {
        cursor::held(window, CursorStyle::Arrow);
    } else {
        cursor::over(window, CursorStyle::IBeam, &hits.text);
        cursor::over(window, CursorStyle::Arrow, &hits.strip);
        if let Some(bar) = &hits.bar {
            cursor::over(window, CursorStyle::Arrow, bar);
        }
        for c in &hits.cells {
            cursor::over(window, CursorStyle::PointingHand, c);
        }
    }
    let hitbox = hits.body;
    let font = mono();
    let lines = &s.lines.lines;
    let count = lines.len().max(1);
    let first = (s.scroll / crate::metrics::line_h()).max(0.) as usize;
    let last = (((s.scroll + height) / crate::metrics::line_h()).ceil() as usize).min(count);
    let text_x = b.origin.x + px(s.gutter);
    let hovered_pointer = b.contains(&window.mouse_position());
    window.with_content_mask(Some(ContentMask { bounds: b }), |window| {
        let view_w = px(view_right - s.gutter);
        for n in first..last {
            let y = b.origin.y + px(n as f32 * crate::metrics::line_h() - s.scroll);
            let deco = s.decos.get(&n).copied().unwrap_or_default();
            if let Some(t) = deco.tint {
                window.paint_quad(fill(Bounds::new(point(text_x, y), size(view_w, px(crate::metrics::line_h()))), t));
            }
            if let Some((below, color)) = deco.rule {
                let at = if below { y + px(crate::metrics::line_h() - 2.) } else { y };
                window.paint_quad(fill(Bounds::new(point(text_x, at), size(view_w, px(2.))), color));
            }
            if let Some(h) = deco.hunk {
                window.paint_quad(fill(Bounds::new(point(b.origin.x, y), size(px(HUNK_W), px(crate::metrics::line_h()))), h));
            }
            // Monaco's current line: a border the width of the text.
            if n == s.current_line {
                let o = Bounds::new(point(text_x, y), size(view_w, px(crate::metrics::line_h())));
                if let Some(c) = theme::editor().line_highlight {
                    window.paint_quad(fill(o, c));
                }
                if let Some(c) = theme::editor().line_highlight_border {
                    window.paint_quad(outline(o, c, BorderStyle::Solid));
                }
            }
            let number: SharedString = (n + 1).to_string().into();
            // A file's last, empty line: its number dimmed, as Monaco's `renderFinalNewline`.
            let last_empty = n + 1 == count && count > 1 && lines.get(n).is_some_and(|l| l.text.is_empty());
            let color = if n == s.current_line { theme::editor().line_number_active } else { theme::editor().line_number };
            let color = if last_empty && n != s.current_line { Hsla { a: 0.3, ..color } } else { color };
            let shaped = window.text_system().shape_line(number.clone(), px(crate::metrics::editor_font_size()), &[TextRun { len: number.len(), font: font.clone(), color, background_color: None, underline: None, strikethrough: None }], None);
            let num_right = b.origin.x + px(if s.pane { HUNK_W + crate::diff::view::num_w() } else { crate::diff::view::num_w() });
            shaped.paint(point(num_right - shaped.width, y), px(crate::metrics::line_h()), TextAlign::Left, None, window, cx).ok();
            let Some(line) = lines.get(n) else { continue };
            let clip = Bounds::from_corners(point(text_x, y), point(b.origin.x + px(view_right), y + px(crate::metrics::line_h())));
            window.with_content_mask(Some(ContentMask { bounds: clip }), |window| {
                let start = text_x - px(s.hscroll);
                let spans = s.colours.get(n / COLOUR_CHUNK).and_then(|p| p.get(n % COLOUR_CHUNK)).map_or(&[][..], Vec::as_slice);
                let shaped = window.text_system().shape_line(line.text.clone(), px(crate::metrics::editor_font_size()), &runs(&line.text, spans, &font), None);
                for level in 1..=line.guides {
                    let gx = start + px(crate::metrics::advance() * ((usize::from(level) - 1) * crate::metrics::tab_size()) as f32);
                    window.paint_quad(fill(Bounds::new(point(gx, y), size(px(1.), px(crate::metrics::line_h()))), theme::editor().indent_guide));
                }
                // Find's matches, Monaco's colours, as the diff's.
                let first = s.found.partition_point(|m| m.row < n);
                for (k, m) in s.found.iter().enumerate().skip(first).take_while(|(_, m)| m.row == n) {
                    let (a, z) = (m.from.min(line.text.len()), m.to.min(line.text.len()));
                    if z > a {
                        let color = if s.found_at == Some(k) { theme::editor().find_match } else { theme::editor().find_highlight };
                        window.paint_quad(fill(Bounds::from_corners(point(start + shaped.x_for_index(a), y), point(start + shaped.x_for_index(z), y + px(crate::metrics::line_h()))), color));
                    }
                }
                if let Some((from, to)) = s.selection
                    && from.0 <= n
                    && n <= to.0
                {
                    let l = if n == from.0 { from.1.min(line.text.len()) } else { 0 };
                    let r = if n == to.0 { to.1.min(line.text.len()) } else { line.text.len() };
                    let (lx, mut rx) = (shaped.x_for_index(l), shaped.x_for_index(r));
                    if n != to.0 {
                        rx += px(crate::metrics::advance());
                    }
                    if rx > lx {
                        window.paint_quad(fill(Bounds::from_corners(point(start + lx, y), point(start + rx, y + px(crate::metrics::line_h()))), theme::selection_bg()));
                    }
                }
                if !line.text.is_empty() {
                    shaped.paint(point(start, y), px(crate::metrics::line_h()), TextAlign::Left, None, window, cx).ok();
                }
                if focused
                    && let Some((cn, cb)) = s.caret
                    && cn == n
                {
                    window.paint_quad(fill(Bounds::new(point(start + shaped.x_for_index(cb.min(line.text.len())), y), size(px(2.), px(crate::metrics::line_h()))), theme::editor().cursor));
                }
            });
            // A line's button, under the pointer: a green + takes it, a red − drops it once taken.
            if let Some((hn, on)) = s.hover_button
                && hn == n
            {
                let box_ = Bounds::new(point(b.origin.x + px(HUNK_W + crate::diff::view::num_w() + (LANE_W - 15.) / 2.), y + px((crate::metrics::line_h() - 15.) / 2.)), size(px(15.), px(15.)));
                window.paint_quad(quad(box_, px(3.), if on { theme::red() } else { theme::green() }, px(0.), transparent_black(), BorderStyle::default()));
                let glyph = Bounds::new(box_.origin + point(px(1.5), px(1.5)), size(px(12.), px(12.)));
                window.paint_svg(glyph, if on { "icons/minus.svg" } else { "icons/plus.svg" }.into(), None, TransformationMatrix::unit(), theme::text_on_accent(), cx).ok();
            }
        }
        paint_strip(s, b, window);
        // Sideways: only while the pointer is over the text, or it's scrolled.
        let pane = HPane {
            left: s.gutter,
            room: view_right - s.gutter,
            content: s.widest as f32 * crate::metrics::advance(),
        };
        let held = s.drag == PaneDrag::Horizontal;
        if pane.max() > 0. && (s.hscroll > 0. || hovered_pointer || held) {
            let (thumb, start) = pane.thumb(s.hscroll);
            let x = text_x + px(start);
            let at = Bounds::new(point(x, b.origin.y + px(height - SCROLLBAR_H)), size(px(thumb), px(SCROLLBAR_H)));
            let colour = thumb_colour(pointer_on(at, window), held);
            window.paint_quad(fill(at, colour));
        }
    });
    let (weak, index) = (s.weak.clone(), s.index);
    window.on_mouse_event(move |e: &ScrollEvent, phase, window, cx| {
        if phase != DispatchPhase::Capture || !hitbox.should_handle_scroll(window) {
            return;
        }
        cx.stop_propagation();
        let delta = e.delta.pixel_delta(window.line_height());
        let (dx, dy) = (delta.x * crate::diff::view::MONACO_WHEEL, delta.y * crate::diff::view::MONACO_WHEEL);
        weak.update(cx, |this, cx| {
            this.with_merge(cx, |m, _| {
                if index >= m.editor_count() {
                    return;
                }
                let v = m.view_mut(index);
                v.scroll = (v.scroll - dy.as_f32()).clamp(0., v.max_scroll());
                let reach = v.hpane(if index < 2 { pane_gutter() } else { out_gutter() }).max();
                v.hscroll = (v.hscroll - dx.as_f32()).clamp(0., reach);
                m.sync_scroll(index);
            });
        })
        .ok();
    });
}

/// The strip, the diff's overview ruler: each mark in its lane, at least 2 px, where it is in the file (the strip's whole
/// height is the file's, or the view's while the file's shorter), and the viewport's slider over them.
fn paint_strip(s: &Snapshot, b: Bounds<Pixels>, window: &mut Window) {
    let height = b.size.height.as_f32();
    let x = b.origin.x + b.size.width - px(STRIP_W);
    let line_h = crate::metrics::line_h();
    let content = s.lines.lines.len().max(1) as f32 * line_h;
    let ratio = height / content.max(height);
    let lane_w = STRIP_W / s.lanes.max(1) as f32;
    for m in &s.marks {
        let (top, h) = mark_span(m.first as f32 * line_h, m.lines as f32 * line_h, ratio, height);
        let at = Bounds::new(point(x + px(m.lane as f32 * lane_w), b.origin.y + px(top)), size(px(lane_w), px(h)));
        window.paint_quad(fill(at, m.colour));
        #[cfg(test)]
        PAINTED.with_borrow_mut(|p| p.push((s.index, *m, at)));
    }
    if let Some(thumb) = slider_of(height, content, s.scroll, height) {
        let at = Bounds::new(point(x, b.origin.y + px(thumb.top)), size(px(STRIP_W), px(thumb.height)));
        let colour = thumb_colour(pointer_on(at, window), s.drag == PaneDrag::Strip);
        window.paint_quad(fill(at, colour));
    }
}

#[cfg(test)]
thread_local! {
    /// Each strip mark as painted, with its editor and bounds, for the tests.
    pub(in crate::merge) static PAINTED: std::cell::RefCell<Vec<(usize, super::StripMark, Bounds<Pixels>)>> = const { std::cell::RefCell::new(Vec::new()) };
}
