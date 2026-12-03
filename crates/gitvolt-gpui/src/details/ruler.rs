//! "View all files"' ruler (`fileRuler.ts`, `RulerFrame`): in the list's scrollbar lane, a mark where each change is among
//! the rest, in its status icon's colour, and the view's slider. A press centres the view there or holds the slider, a drag
//! goes on, the wheel scrolls the list.

use super::rows::{FileChange, ListRow, UNCHANGED, status_icon};
use crate::diff::model::{RulerCache, RulerPiece, Same, mark_span, scroll_top_at, slider_grab, slider_of};
use crate::theme;
use gpui::prelude::*;
use gpui::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

/// The lane's width: the scrollbar's, whose place it takes.
pub(crate) const RULER_W: f32 = crate::ui::scrollbar::LANE;
/// One wheel "line", in px (`wheelPixels`).
const WHEEL_LINE: f32 = 16.;

/// The kinds a mark can be, as status letters, in the order they're drawn: the last on top.
const KINDS: [char; 5] = ['M', 'R', 'A', 'D', 'U'];

/// What a file's status marks as (`statusKind`): none for an unchanged file.
fn kind_of(status: char) -> Option<char> {
    match status {
        UNCHANGED => None,
        'A' | 'C' => Some('A'),
        'D' => Some('D'),
        'R' => Some('R'),
        'U' | 'X' => Some('U'),
        _ => Some('M'),
    }
}

/// Two kinds in one folder (`folderKind`): conflicted if either is (it needs resolving), else modified.
fn mixed(a: char, b: char) -> char {
    if a == b {
        a
    } else if a == 'U' || b == 'U' {
        'U'
    } else {
        'M'
    }
}

/// A run of rows that changed alike: its first row, how many, and their kind (a status letter of `KINDS`).
pub(crate) type FileMark = (usize, usize, char);

/// The listed rows' marks (`fileMarks`): each changed file's row and each collapsed folder with changes in it, in their kind
/// when it's one, else `mixed`'s; an expanded folder's are its rows'. Rows side by side of one kind make one run. `section`:
/// the files of `changes` the rows list (a WIP section's).
pub(crate) fn file_marks(rows: &[ListRow], changes: &[FileChange], section: Range<usize>) -> Vec<FileMark> {
    let mut folders: HashMap<&str, char> = HashMap::new();
    if rows.iter().any(|r| matches!(r, ListRow::Folder { collapsed: true, .. })) {
        for f in changes.get(section).unwrap_or_default() {
            let Some(kind) = kind_of(f.status) else { continue };
            let path: &str = f.path.as_ref();
            for (i, _) in path.match_indices('/') {
                folders.entry(&path[..i]).and_modify(|k| *k = mixed(*k, kind)).or_insert(kind);
            }
        }
    }
    let mut out: Vec<FileMark> = Vec::new();
    for (i, r) in rows.iter().enumerate() {
        let kind = match r {
            ListRow::File { index, .. } => changes.get(*index).and_then(|f| kind_of(f.status)),
            ListRow::Folder { path, collapsed: true, .. } => folders.get(path.as_ref()).copied(),
            ListRow::Folder { .. } => None,
        };
        let Some(kind) = kind else { continue };
        match out.last_mut() {
            Some((first, n, k)) if *k == kind && *first + *n == i => *n += 1,
            _ => out.push((i, 1, kind)),
        }
    }
    out
}

/// What a list's ruler's pieces were worked out from: its rows and files, the strip's height, a row's, the colours.
pub(crate) type FilesRulerKey = (Same<Vec<ListRow>>, Same<Vec<FileChange>>, f32, f32, [Hsla; 5]);

/// A list's ruler cache, kept with the list.
pub(crate) type FilesRuler = Rc<RefCell<RulerCache<FilesRulerKey>>>;

/// The marks as the strip draws them, each run's rows on a `strip` px strip over the list's (`rh` px a row): (lane, top,
/// height, colour), conflicted last, on top.
pub(crate) fn strip_marks(
    rows: &[ListRow],
    changes: &[FileChange],
    section: Range<usize>,
    strip: f32,
    rh: f32,
) -> Vec<(usize, f32, f32, Hsla)> {
    let mut marks = file_marks(rows, changes, section);
    marks.sort_by_key(|m| KINDS.iter().position(|k| *k == m.2));
    let ratio = strip / (rows.len() as f32 * rh).max(strip);
    marks
        .into_iter()
        .map(|(first, n, kind)| {
            let (top, h) = mark_span(first as f32 * rh, n as f32 * rh, ratio, strip);
            (0, top, h, status_icon(kind).1)
        })
        .collect()
}

/// The strip's pieces, worked out again only when the rows, the files, the sizes or the colours have changed: not as the
/// list scrolls.
pub(crate) fn cached_pieces(
    cache: &FilesRuler,
    rows: &Rc<Vec<ListRow>>,
    changes: &Rc<Vec<FileChange>>,
    section: Range<usize>,
    strip: f32,
) -> Rc<Vec<RulerPiece>> {
    let rh = crate::metrics::file_row_h();
    let key = (Same(rows.clone()), Same(changes.clone()), strip, rh, KINDS.map(|k| status_icon(k).1));
    cache.borrow_mut().pieces(key, || strip_marks(rows, changes, section, strip, rh))
}

/// The list's scroll, its room and its height, by the last frame's sizes.
fn read(handle: &ScrollHandle) -> (f32, f32, f32) {
    (-handle.offset().y.as_f32(), handle.max_offset().y.as_f32().max(0.), handle.bounds().size.height.as_f32())
}

fn scroll_to(handle: &ScrollHandle, top: f32) {
    let (_, max, _) = read(handle);
    handle.set_offset(point(handle.offset().x, px(-top.clamp(0., max))));
}

thread_local! {
    /// The ruler held, and the slider's point it holds (`slider_grab`).
    static HELD: RefCell<Option<(ElementId, f32)>> = const { RefCell::new(None) };
}

/// What a list's ruler shows.
pub(crate) struct FilesRulerView {
    pub(crate) rows: Rc<Vec<ListRow>>,
    pub(crate) changes: Rc<Vec<FileChange>>,
    pub(crate) section: Range<usize>,
    pub(crate) cache: FilesRuler,
}

/// The ruler beside a list showing all files, in place of its scrollbar: the lane's always there, so marks never cover a row.
pub(crate) fn files_ruler(
    id: impl Into<ElementId>,
    view: FilesRulerView,
    handle: &UniformListScrollHandle,
) -> AnyElement {
    let id: ElementId = id.into();
    let handle = handle.0.borrow().base_handle.clone();
    let FilesRulerView { rows, changes, section, cache } = view;
    let track = Rc::new(Cell::new(Bounds::<Pixels>::default()));
    let held = HELD.with_borrow(|h| h.as_ref().is_some_and(|h| h.0 == id));
    // The slider where the last frame's sizes put it, as the scrollbar's thumb; a frame more once they've moved.
    let (scroll, max, visible) = read(&handle);
    let slider = slider_of(visible, visible + max, scroll, visible);
    let (down, wheel, paint) = (handle.clone(), handle.clone(), handle);
    let (track_down, track_paint) = (track.clone(), track);
    let (down_id, move_id) = (id.clone(), id.clone());
    div()
        .id(id)
        .relative()
        .flex_none()
        .w(px(RULER_W))
        .h_full()
        .occlude()
        .on_mouse_down(MouseButton::Left, move |e: &MouseDownEvent, window, _| {
            let b = track_down.get();
            let (scroll, max, visible) = read(&down);
            let (y, strip) = ((e.position.y - b.origin.y).as_f32(), b.size.height.as_f32());
            let at = slider_grab(y, visible, visible + max, scroll, strip);
            scroll_to(&down, scroll_top_at(y, visible, visible + max, strip, at));
            HELD.set(Some((down_id.clone(), at)));
            window.refresh();
        })
        .on_scroll(move |e: &ScrollEvent, window, cx| {
            let (scroll, ..) = read(&wheel);
            scroll_to(&wheel, scroll - e.delta.pixel_delta(px(WHEEL_LINE)).y.as_f32());
            cx.stop_propagation();
            window.refresh();
        })
        .child(
            canvas(
                move |b, _, _| track_paint.set(b),
                move |b, _, window, _| {
                    let (scroll, max, visible) = read(&paint);
                    if slider_of(visible, visible + max, scroll, visible) != slider {
                        window.request_animation_frame();
                    }
                    let strip = b.size.height.as_f32();
                    let pieces = cached_pieces(&cache, &rows, &changes, section.clone(), strip);
                    for p in pieces.iter() {
                        window.paint_quad(fill(
                            Bounds::new(point(b.origin.x, b.origin.y + px(p.top)), size(b.size.width, px(p.height))),
                            p.colour,
                        ));
                    }
                    let handle = paint.clone();
                    let id = move_id.clone();
                    window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
                        if phase != DispatchPhase::Capture {
                            return;
                        }
                        let Some(at) = HELD.with_borrow(|h| h.as_ref().filter(|h| h.0 == id).map(|h| h.1)) else {
                            return;
                        };
                        if e.pressed_button == Some(MouseButton::Left) {
                            let (_, max, visible) = read(&handle);
                            let y = (e.position.y - b.origin.y).as_f32();
                            scroll_to(&handle, scroll_top_at(y, visible, visible + max, strip, at));
                            cx.stop_propagation();
                        } else {
                            HELD.set(None);
                        }
                        window.refresh();
                    });
                    window.on_mouse_event(|e: &MouseUpEvent, phase, window, _| {
                        if phase == DispatchPhase::Capture && e.button == MouseButton::Left && HELD.take().is_some() {
                            window.refresh();
                        }
                    });
                },
            )
            .absolute()
            .size_full(),
        )
        .children(slider.map(|s| {
            div()
                .id("slider")
                .absolute()
                .left_0()
                .top(px(s.top))
                .w_full()
                .h(px(s.height))
                .bg(if held { theme::scroll_thumb_hover() } else { theme::scroll_thumb() })
                .hover(|d| d.bg(theme::scroll_thumb_hover()))
        }))
        .into_any_element()
}
