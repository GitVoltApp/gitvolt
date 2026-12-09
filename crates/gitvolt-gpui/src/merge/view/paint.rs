//! The merge editors' canvases: the text with its tints, the hunk column and numbers, the minimap and the ruler.

use super::{MIN_RULER_MARK, MINIMAP_GUTTER, SCROLLBAR_H, Snapshot};
use crate::diff::model::slider_of;
use crate::diff::view::{HPane, mono, runs};
use crate::merge::{
    COLOUR_CHUNK, HUNK_W, LANE_W, MINIMAP_LINE, PaneDrag, RULER_W, minimap_first, minimap_slider, minimap_width,
    out_gutter, pane_gutter,
};
use crate::theme;
use crate::ui::scrollbar::{minimap_slider_colour, pointer_on, thumb_colour};
use gpui::*;

pub(super) fn paint_editor(s: &Snapshot, b: Bounds<Pixels>, hitbox: Hitbox, window: &mut Window, cx: &mut App) {
    s.body.set(b);
    if let Some(entity) = &s.input {
        window.handle_input(&s.focus, ElementInputHandler::new(b, entity.clone()), cx);
    }
    let focused = s.focus.is_focused(window);
    let (width, height) = (b.size.width.as_f32(), b.size.height.as_f32());
    let view_right = width - RULER_W - s.minimap;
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
        paint_minimap(s, b, view_right, window);
        paint_ruler(s, b, hovered_pointer, window);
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
                let content = v.widest as f32 * crate::metrics::advance();
                let gutter = if index < 2 { pane_gutter() } else { out_gutter() };
                let track = v.width - RULER_W - minimap_width(v.width, gutter) - gutter;
                v.hscroll = (v.hscroll - dx.as_f32()).clamp(0., (content - track).max(0.));
                m.sync_scroll(index);
            });
        })
        .ok();
    });
}

/// The file in small, each character a pixel wide, a region's lines marked across.
fn paint_minimap(s: &Snapshot, b: Bounds<Pixels>, view_right: f32, window: &mut Window) {
    if s.minimap <= 0. {
        return;
    }
    let (height, x) = (b.size.height.as_f32(), b.origin.x + px(view_right + MINIMAP_GUTTER));
    let count = s.lines.lines.len().max(1);
    let shown = (height / MINIMAP_LINE) as usize;
    let slider = minimap_slider(s.scroll, count, height, height);
    let first = minimap_first(s.scroll, slider.top);
    let width = s.minimap - MINIMAP_GUTTER;
    let area = Bounds::new(point(x, b.origin.y), size(px(width), b.size.height));
    let held = s.drag == PaneDrag::Strip { minimap: true };
    if s.minimap_hover || held {
        let at = Bounds::new(point(x, b.origin.y + px(slider.top)), size(px(width), px(slider.height)));
        let colour = minimap_slider_colour(pointer_on(at, window), held);
        window.paint_quad(fill(at, colour));
    }
    window.with_content_mask(Some(ContentMask { bounds: area }), |window| {
        for (i, n) in (first..count.min(first + shown)).enumerate() {
            let y = b.origin.y + px(i as f32 * MINIMAP_LINE);
            if let Some(mark) = s.decos.get(&n).and_then(|d| d.mark) {
                window.paint_quad(fill(Bounds::new(point(x, y), size(px(width), px(MINIMAP_LINE))), mark));
            }
            let Some(line) = s.lines.lines.get(n) else { continue };
            let text = line.text.as_bytes();
            let cols = width as usize;
            let mut paint = |from: usize, to: usize, color: Hsla| {
                let to = to.min(cols);
                let mut at = from;
                while at < to {
                    if text.get(at) == Some(&b' ') {
                        at += 1;
                        continue;
                    }
                    let end = (at..to).find(|k| text.get(*k) == Some(&b' ')).unwrap_or(to);
                    window.paint_quad(fill(
                        Bounds::new(point(x + px(at as f32), y), size(px((end - at) as f32), px(MINIMAP_LINE - 0.5))),
                        color,
                    ));
                    at = end;
                }
            };
            let spans =
                s.colours.get(n / COLOUR_CHUNK).and_then(|p| p.get(n % COLOUR_CHUNK)).map_or(&[][..], Vec::as_slice);
            if spans.is_empty() {
                paint(0, text.len(), Hsla { a: 0.6, ..theme::editor().foreground });
            } else {
                for t in spans {
                    paint(t.start as usize, (t.end as usize).min(text.len()), Hsla { a: 0.75, ..theme::c(t.color) });
                }
            }
        }
    });
}

/// The 10 px ruler: each region's mark, and the thumb while the pointer's over the editor.
fn paint_ruler(s: &Snapshot, b: Bounds<Pixels>, hovered: bool, window: &mut Window) {
    let height = b.size.height.as_f32();
    let x = b.origin.x + b.size.width - px(RULER_W);
    let count = s.lines.lines.len().max(1) as f32;
    let scale = (height / (count * crate::metrics::line_h()).max(height)) * crate::metrics::line_h();
    let mut lines: Vec<(usize, Hsla)> = s.decos.iter().filter_map(|(n, d)| d.mark.map(|m| (*n, m))).collect();
    lines.sort_by_key(|l| l.0);
    let mut at = 0;
    while at < lines.len() {
        let (first, color) = lines[at];
        let mut end = at + 1;
        while end < lines.len() && lines[end].0 == lines[end - 1].0 + 1 {
            end += 1;
        }
        let rows = (end - at) as f32;
        let h = (rows * scale).max(MIN_RULER_MARK);
        let y = first as f32 * scale + (rows * scale - h) / 2.;
        window.paint_quad(fill(Bounds::new(point(x, b.origin.y + px(y.max(0.))), size(px(RULER_W), px(h))), color));
        at = end;
    }
    let held = s.drag == PaneDrag::Strip { minimap: false };
    if (hovered || held)
        && let Some(thumb) = slider_of(height, count * crate::metrics::line_h(), s.scroll, height)
    {
        let at = Bounds::new(point(x, b.origin.y + px(thumb.top)), size(px(RULER_W), px(thumb.height)));
        let colour = thumb_colour(pointer_on(at, window), held);
        window.paint_quad(fill(at, colour));
    }
}
