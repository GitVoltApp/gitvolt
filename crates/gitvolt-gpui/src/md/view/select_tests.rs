//! A rendered document's selection by the pointer, as Chromium's page selection: a double click's word, a triple click's
//! paragraph, and the drags and Shift+clicks after them by the same unit.

use super::*;
use crate::Opened as _;
use gitvolt_core::git::GitCli;
use gitvolt_core::log::CommandLog;
use std::cell::Cell;
use std::prelude::v1::test;

struct Host {
    view: Entity<MdView>,
    top: Rc<Cell<f32>>,
}
impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().w(px(600.)).h(px(400.)).pt(px(self.top.get())).text_size(px(13.)).child(self.view.clone())
    }
}

fn rendered(cx: &mut TestAppContext, text: &str) -> (Entity<MdView>, VisualTestContext, tokio::runtime::Runtime) {
    rendered_at(cx, text, Rc::default())
}

/// The document `top` px down its window.
pub(super) fn rendered_at(
    cx: &mut TestAppContext,
    text: &str,
    top: Rc<Cell<f32>>,
) -> (Entity<MdView>, VisualTestContext, tokio::runtime::Runtime) {
    rendered_in(cx, text, top, false)
}

/// The document `top` px down its window, in a pane (a file's) or as tall as it is (a comment's, an MR's description).
pub(super) fn rendered_in(
    cx: &mut TestAppContext,
    text: &str,
    top: Rc<Cell<f32>>,
    pane: bool,
) -> (Entity<MdView>, VisualTestContext, tokio::runtime::Runtime) {
    cx.update(crate::ui::init);
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
    let handle = runtime.handle().clone();
    let api = Arc::new(crate::backend::Backends::new(Arc::new(gitvolt_core::api::Api::new(
        GitCli::new(Arc::new(CommandLog::new(10))),
        None,
    ))));
    let text: Arc<str> = text.into();
    let window = cx
        .update(|cx| {
            cx.open_window(WindowOptions::default(), move |_, cx| {
                let mut opts =
                    MdOptions::for_comment(0, Default::default(), crate::md::ast::Flavor::Github, Default::default());
                opts.pane = pane;
                let view = cx.new(|cx| {
                    let mut v = MdView::new(opts, api, handle, Rc::default(), cx);
                    v.set_content(Content::Text(text), false, cx);
                    v
                });
                cx.new(|_| Host { view, top })
            })
        })
        .opened(cx);
    let view = window.read_with(cx, |h, _| h.view.clone()).unwrap();
    let visual = VisualTestContext::from_window(window.into(), cx);
    for _ in 0..50 {
        visual.run_until_parked();
        if view.read_with(&visual, |v, _| v.state.borrow().doc.is_some()) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    visual.run_until_parked();
    (view, visual, runtime)
}

/// A point on the stream's byte `at`, found by the view's own hit test.
fn spot(view: &Entity<MdView>, at: usize, cx: &VisualTestContext) -> Point<Pixels> {
    view.read_with(cx, |v, _| v.state.borrow().spot(at)).unwrap_or_else(|| panic!("byte {at} not on screen"))
}

fn sel(view: &Entity<MdView>, cx: &VisualTestContext) -> Option<(usize, usize)> {
    view.read_with(cx, |v, _| v.state.borrow().selection.map(|(a, b)| (a.min(b), a.max(b))))
}

fn press(cx: &mut VisualTestContext, at: Point<Pixels>, clicks: usize, shift: bool) {
    let modifiers = if shift { Modifiers::shift() } else { Modifiers::none() };
    cx.simulate_event(MouseDownEvent {
        position: at,
        button: MouseButton::Left,
        modifiers,
        click_count: clicks,
        first_mouse: false,
    });
}

fn release(cx: &mut VisualTestContext, at: Point<Pixels>) {
    cx.simulate_event(MouseUpEvent {
        position: at,
        button: MouseButton::Left,
        modifiers: Modifiers::none(),
        click_count: 1,
    });
}

#[gpui::test]
fn a_double_or_triple_click_then_a_drag_goes_by_words_or_paragraphs(cx: &mut TestAppContext) {
    let (view, mut cx, _rt) = rendered(cx, "alpha beta gamma\n\ndelta epsilon\n");
    // The stream has Chromium's blank line between two paragraphs.
    let stream = view.read_with(&cx, |v, _| v.state.borrow().doc.as_ref().unwrap().built.stream.clone());
    let (beta, gamma, alpha, delta) =
        (spot(&view, 7, &cx), spot(&view, 12, &cx), spot(&view, 2, &cx), spot(&view, 20, &cx));
    press(&mut cx, beta, 1, false);
    release(&mut cx, beta);
    press(&mut cx, beta, 2, false);
    assert_eq!(sel(&view, &cx), Some((6, 10)));
    cx.simulate_mouse_move(gamma, MouseButton::Left, Modifiers::none());
    assert_eq!(sel(&view, &cx), Some((6, 16)), "Chromium 153: beta kept, gamma whole");
    cx.simulate_mouse_move(alpha, MouseButton::Left, Modifiers::none());
    assert_eq!(sel(&view, &cx), Some((0, 10)), "back past it: alpha whole");
    release(&mut cx, alpha);
    press(&mut cx, delta, 1, true);
    release(&mut cx, delta);
    assert_eq!(
        sel(&view, &cx).map(|(a, b)| &stream[a..b]),
        Some("alpha beta gamma\n\ndelta"),
        "Shift+click by words too"
    );
    // A triple click's paragraph, with its line break; a drag into the next takes it whole.
    press(&mut cx, beta, 3, false);
    assert_eq!(sel(&view, &cx).map(|(a, b)| &stream[a..b]), Some("alpha beta gamma\n"));
    cx.simulate_mouse_move(delta, MouseButton::Left, Modifiers::none());
    assert_eq!(sel(&view, &cx).map(|(a, b)| &stream[a..b]), Some("alpha beta gamma\n\ndelta epsilon\n"));
    release(&mut cx, delta);
    // Shift+click after a single click: by characters.
    press(&mut cx, alpha, 1, false);
    release(&mut cx, alpha);
    press(&mut cx, gamma, 1, true);
    release(&mut cx, gamma);
    assert_eq!(sel(&view, &cx), Some((2, 12)));
}

/// Past the size limit it shows as written, a line a block; a parse that gave up says so under it.
#[gpui::test]
fn a_body_that_wont_render_shows_as_written(cx: &mut TestAppContext) {
    let (view, mut visual, _rt) = rendered(cx, "x");
    let stream = |view: &Entity<MdView>, cx: &VisualTestContext| {
        view.read_with(cx, |v, _| v.state.borrow().doc.as_ref().map(|d| d.built.stream.clone()))
    };
    view.update(&mut visual, |v, cx| {
        v.state.borrow_mut().opts.max_bytes = 10;
        v.set_content(Content::Text("## A heading that is long\nsecond".into()), false, cx);
    });
    visual.run_until_parked();
    assert!(view.read_with(&visual, |v, _| v.too_large() && v.is_ready()));
    assert_eq!(stream(&view, &visual).as_deref(), Some("## A heading that is long\nsecond\n"));
    let plain = view.read_with(&visual, |v, _| {
        let st = v.state.borrow();
        boxes::plain("## Orphan", st.opts.params, Some(crate::md::files::TOO_LARGE_TO_RENDER)).stream
    });
    assert_eq!(plain, "## Orphan\nToo large to render\n");
}
