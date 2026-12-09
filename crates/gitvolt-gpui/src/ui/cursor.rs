//! The pointer's shape where an element paints its own (a canvas, a custom element; a div's `.cursor(…)` is already this).
//! GPUI picks the shape again on every move from the last frame's asks: one over a hitbox holds while that hitbox is
//! hovered, one for the whole window holds everywhere until a frame paints again. A hover's shape goes on a hitbox, so it
//! ends where the pointer leaves even when nothing there paints (the top bar); only a held drag, which paints as it ends,
//! takes the whole window. Every ask goes through here (`asks_go_through_here`).

use gpui::*;

/// `style` while the pointer is over `hitbox`.
pub(crate) fn over(window: &mut Window, style: CursorStyle, hitbox: &Hitbox) {
    #[cfg(test)]
    ASKED.with_borrow_mut(|a| a.push((window.window_handle(), Some(hitbox.clone()), style)));
    window.set_cursor_style(style, hitbox);
}

/// `style` wherever the pointer goes while a drag is held: the drag's end has to paint a frame, or it stays.
pub(crate) fn held(window: &mut Window, style: CursorStyle) {
    #[cfg(test)]
    ASKED.with_borrow_mut(|a| a.push((window.window_handle(), None, style)));
    window.set_window_cursor_style(style);
}

/// An ask: its window, its hitbox (none for the whole window) and its shape.
#[cfg(test)]
type Ask = (AnyWindowHandle, Option<Hitbox>, CursorStyle);

#[cfg(test)]
thread_local! {
    static ASKED: std::cell::RefCell<Vec<Ask>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Forgets the asks so far: the frames after are the ones `shown_at` reads.
#[cfg(test)]
pub(crate) fn forget() {
    ASKED.take();
}

/// The shape the app's own asks give with the pointer at `at` and nothing painted since, as GPUI picks it
/// (`Frame::cursor_style`): the last ask for the whole window, or else the last over a hitbox hovered there. `None` is
/// the arrow, or a div's own.
#[cfg(test)]
pub(crate) fn shown_at(at: Point<Pixels>, window: &Window) -> Option<CursorStyle> {
    ASKED.with_borrow(|asked| {
        // A hitbox's id is its window's count: another window's asks aren't this one's.
        let asked = || asked.iter().rev().filter(|(w, ..)| *w == window.window_handle());
        let whole = asked().find(|(_, hitbox, _)| hitbox.is_none());
        whole
            .or_else(|| asked().find(|(_, hitbox, _)| hitbox.as_ref().is_some_and(|h| h.is_hovered_at(at, window))))
            .map(|(.., style)| *style)
    })
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::prelude::v1::test;

    /// A window-wide ask outside a drag is the cursor that stuck after the pointer left: none goes around `held`.
    #[test]
    fn asks_go_through_here() {
        fn walk(dir: &Path, out: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(&path, out);
                } else if path.extension().is_some_and(|e| e == "rs") && !path.ends_with("ui/cursor.rs") {
                    let text = std::fs::read_to_string(&path).unwrap();
                    for (n, line) in text.lines().enumerate() {
                        if line.contains("set_window_cursor_style") || line.contains("window.set_cursor_style") {
                            out.push(format!("{}:{}", path.display(), n + 1));
                        }
                    }
                }
            }
        }
        let mut found = Vec::new();
        walk(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut found);
        assert!(found.is_empty(), "ask through `ui::cursor::over` (a hover) or `held` (a drag): {found:?}");
    }
}
