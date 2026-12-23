//! A Markdown file in the diff panel (`diff/markdownFiles.ts`, `FileBody.tsx`, `DiffTextBody.tsx`): `Source | Rendered`,
//! the rendered view in the editor's place, and in Diff View the rendered diff with its overview ruler (`mdRuler.ts`).

use super::ast::{Flavor, Mark};
use super::boxes::Params;
use super::links::{LinkEnv, MdContext};
use super::view::{Content, DEFAULT_MAX_BYTES, MdEvent, MdOptions, MdView};
use crate::app::GitVolt;
use crate::details::{FileChange, segment, segmented};
use crate::diff::model::Same;
use crate::diff::view::{DiffState, ViewKind};
use crate::theme;
use crate::ui::scrollbar;
use crate::ui::tooltip::tip;
use gpui::prelude::*;
use gpui::*;
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

pub(crate) const TOO_LARGE_TO_RENDER: &str = "Too large to render";
/// Why the text-diff tools are off while the rendered diff shows.
pub(crate) const RENDERED_HUNK_TIP: &str =
    "The rendered diff shows the whole document: pick Inline or Split, or Source for Hunk";
pub(crate) const RENDERED_WHITESPACE_TIP: &str = "The rendered diff already ignores whitespace that doesn't show";
pub(crate) const RENDERED_WRAP_TIP: &str = "Rendered text always wraps";
/// Narrower than this, Split shows as one column (`INLINE_BREAKPOINT_PX`).
const INLINE_BREAKPOINT: f32 = 600.;
/// Monaco's width of a diff's overview ruler.
const RULER_W: f32 = 30.;
const LANE_W: f32 = 15.;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MdPick {
    Rendered,
    Source,
}

pub(crate) struct MdPane {
    pub(crate) view: Entity<MdView>,
    pub(crate) state: Rc<std::cell::RefCell<super::view::MdState>>,
    key: (String, ViewKind, bool, Option<gitvolt_core::forge::ForgeKind>),
    pub(crate) split: bool,
    _events: Subscription,
}

thread_local! {
    /// One path shows its source whatever the picks say, until another file shows or a view is picked: a file just made
    /// (it's to be typed into) or a pasted path with lines (web: `markdownOverride.ts`). The app-wide picks stay.
    static SOURCE_FOR: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// `path` shows Source (a Markdown file) or its text (a CSV or TSV file) for now.
pub(crate) fn show_source_for(path: &str) {
    SOURCE_FOR.with(|s| *s.borrow_mut() = Some(path.to_string()));
}

/// Whether `path` is the one showing its source whatever the picks say.
pub(crate) fn source_for(path: &str) -> bool {
    SOURCE_FOR.with(|s| s.borrow().as_deref() == Some(path))
}

/// The override ends: `shown` is another file now (`None`: a view was picked).
pub(crate) fn end_source_for(shown: Option<&str>) {
    SOURCE_FOR.with(|s| {
        let mut s = s.borrow_mut();
        if s.as_deref().is_some_and(|p| Some(p) != shown) {
            *s = None;
        }
    });
}

pub(crate) fn is_markdown_path(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    match name.rsplit_once('.') {
        Some((stem, ext)) => !stem.is_empty() && ["md", "markdown", "mdx"].contains(&ext.to_ascii_lowercase().as_str()),
        None => false,
    }
}

/// Either side's path: a rename to or from a Markdown name still renders.
pub(crate) fn is_markdown(file: &FileChange) -> bool {
    is_markdown_path(&file.path) || file.old_path.as_deref().is_some_and(is_markdown_path)
}

/// A side's own commit when it names one (or the working tree, or nothing); `None` for a blob, whose commit the
/// selection says.
fn own_commit(side: &serde_json::Value) -> Option<Option<String>> {
    match side["kind"].as_str() {
        Some("atCommit") => Some(side["commit"].as_str().map(str::to_string)),
        Some("worktree") => Some(Some("worktree".to_string())),
        Some("absent") => Some(None),
        _ => None,
    }
}

/// The commits the two sides' links and images resolve against: the old a commit's shown parent, a compare's FROM, a
/// WIP's HEAD; the new the commit, a compare's TO, the working tree (web: `oldCommitOf`, `fileCommitOf`).
fn side_commits(
    tab: &crate::app::Tab,
    file: &FileChange,
    old: &serde_json::Value,
    new: &serde_json::Value,
) -> (Option<String>, Option<String>) {
    use crate::details::Origin;
    let compare = tab.compare.as_ref().filter(|_| matches!(&file.origin, Origin::Commit { id } if id.is_empty()));
    let old = own_commit(old).unwrap_or_else(|| match (&file.origin, compare) {
        (_, Some(c)) => Some(c.from.clone()),
        (Origin::Commit { id }, None) => tab.old_commit_of(id),
        (Origin::Wip { worktree, .. }, None) => tab
            .graph
            .as_ref()
            .and_then(|g| g.worktrees.iter().find(|w| w.path == *worktree))
            .and_then(|w| w.head.clone())
            .or_else(|| tab.head_sha()),
    });
    let new = own_commit(new).unwrap_or_else(|| match (&file.origin, compare) {
        (_, Some(c)) => Some(match &c.to {
            crate::selection::CompareTo::Commit(to) => to.clone(),
            crate::selection::CompareTo::Worktree(_) => "worktree".to_string(),
        }),
        (Origin::Commit { id }, None) => Some(id.clone()),
        (Origin::Wip { .. }, None) => Some("worktree".to_string()),
    });
    (old, new)
}

/// Split shows side by side, unless the pane's too narrow.
pub(crate) fn wants_split(diff: &DiffState) -> bool {
    diff.mode == crate::diff::model::Mode::Split
        && diff.view == ViewKind::Diff
        && diff.md_width.is_none_or(|w| w >= INLINE_BREAKPOINT)
}

impl DiffState {
    /// The rendered view's on: not while it's too large, an image or a binary.
    pub(crate) fn shows_rendered(&self, cx: &App) -> bool {
        self.markdown == MdPick::Rendered
            && is_markdown(&self.file)
            && self.md.as_ref().is_some_and(|m| !m.view.read(cx).too_large())
            && self.hex.is_none()
            && self.image.is_none()
            && self.notice.is_none()
    }
}

impl GitVolt {
    /// The tab's rendered view, while it's what shows.
    pub(crate) fn shown_md(&self) -> Option<Entity<MdView>> {
        let diff = self.tabs.get(self.active)?.diff.as_ref()?;
        (diff.markdown == MdPick::Rendered && diff.hex.is_none() && diff.image.is_none() && diff.notice.is_none())
            .then(|| diff.md.as_ref().map(|m| m.view.clone()))
            .flatten()
    }

    fn reading_params(&self) -> (Params, Option<String>, Option<f32>) {
        let size = self.settings["readingFontSize"].as_f64().unwrap_or(13.).clamp(8., 32.) as f32;
        let lh = self.settings["readingLineHeight"].as_f64().unwrap_or(1.55).clamp(1.2, 2.4) as f32;
        let family = self.settings["readingFontFamily"].as_str().unwrap_or("");
        let reading = crate::settings::fonts::families_of(family).into_iter().next();
        // Whole `ch` within 20-240; 0, or anything not above it, is none (web: `clampReadingWidth`).
        let width = self.settings["readingLineWidth"].as_f64().unwrap_or(0.);
        let width = (width > 0.).then(|| width.round().clamp(20., 240.) as f32);
        (Params { font_px: size, line_height: lh, editor_code: true }, reading, width)
    }

    /// The open file's rendered view follows what's read and what's picked.
    pub(crate) fn sync_markdown(&mut self, cx: &mut Context<Self>) {
        let (params, reading, measure) = self.reading_params();
        let (api, rt, retired) = (self.api.clone(), self.rt.clone(), self.retired_images.clone());
        let picked_source = self.prefs["markdownView"] == "source";
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let (id, worktree) = (tab.id, tab.worktree.clone());
        let by_sha: Rc<Vec<String>> =
            Rc::new(tab.graph.as_ref().map_or(Vec::new(), |g| g.by_sha.keys().map(|k| k.to_string()).collect()));
        let sha256 = tab.graph.as_ref().is_some_and(|g| g.sha256());
        let forge = tab.forge.kind.map(|k| (crate::forge::mrview::link_env(tab), k));
        let commits = tab.diff.as_ref().map(|d| {
            let (old, new) = crate::diff::edit::sides_for(&d.file, d.view);
            side_commits(tab, &d.file, &old, &new)
        });
        let Some(diff) = tab.diff.as_mut() else { return };
        diff.markdown = if picked_source || source_for(&diff.file.path) { MdPick::Source } else { MdPick::Rendered };
        if !is_markdown(&diff.file) || diff.markdown != MdPick::Rendered {
            return;
        }
        let Some((old, new)) = diff.data.as_ref().and_then(|d| d.raw.clone()) else { return };
        // What's shown of a file being edited is its buffer, unsaved typing included.
        let new: Arc<str> = diff.edit.as_ref().map_or(new, |e| e.buffer.flat().into());
        let file_view = diff.view == ViewKind::File;
        let (old_commit, new_commit) = commits.unwrap_or_default();
        let path = diff.file.path.to_string();
        let old_path = diff.file.old_path.clone().unwrap_or_else(|| path.clone());
        let repo = crate::app::core_repo(id);
        let ctx = MdContext::File {
            repo,
            commit: new_commit.clone().or(old_commit.clone()).unwrap_or_else(|| "worktree".into()),
            path: path.clone(),
        };
        let old_ctx = MdContext::File {
            repo,
            commit: old_commit.or(new_commit).unwrap_or_else(|| "worktree".into()),
            path: old_path,
        };
        let split = wants_split(diff);
        let key = (path.clone(), diff.view, split, forge.as_ref().map(|f| f.1));
        let content = if file_view {
            let shown = if new.is_empty() && !old.is_empty() { old } else { new };
            Content::Text(shown)
        } else {
            Content::Diff { old, new, split }
        };
        let env = LinkEnv {
            users: None,
            kind: None,
            project: None,
            full_sha: Some(Rc::new(move |prefix: &str| {
                let p = prefix.to_ascii_lowercase();
                by_sha.iter().find(|s| s.starts_with(&p)).cloned()
            })),
            sha256,
        };
        // On a forge, a file's references and flavour are its; loaded commits as ever.
        let (env, flavor) = match forge {
            Some((forge_env, kind)) => {
                (LinkEnv { full_sha: env.full_sha.clone(), ..forge_env }, crate::forge::mrview::flavor_of(kind))
            }
            None => (env, Flavor::Github),
        };
        let opts = MdOptions {
            ctx,
            old_ctx: Some(old_ctx),
            env,
            flavor,
            frontmatter: true,
            params,
            pane: true,
            base: None,
            worktree,
            reading_font: reading,
            max_bytes: DEFAULT_MAX_BYTES,
            measure_ch: measure,
            ruled: !file_view,
            split,
            inset: None,
        };
        let same_place = diff.md.as_ref().is_some_and(|m| m.key == key);
        let keep = same_place;
        if !same_place {
            let view = cx.new(|cx| MdView::new(opts, api, rt, retired, cx));
            let events = cx.subscribe(&view, |this, _, e: &MdEvent, cx| this.on_md_event(e, cx));
            let state = view.read(cx).state.clone();
            diff.md = Some(MdPane { view, state, key, split, _events: events });
        }
        let anchor = diff.md_anchor.take();
        let restore = diff.md_scroll.take();
        if let Some(m) = diff.md.as_ref() {
            let reveal = !file_view && !keep && restore.is_none();
            m.view.update(cx, |v, cx| {
                v.state.borrow_mut().reveal_first_change = reveal;
                if restore.is_some() {
                    v.state.borrow_mut().pending_scroll = restore;
                }
                v.set_content(content, keep, cx);
                if let Some(a) = anchor {
                    v.go_to_anchor(&a, cx);
                }
            });
        }
        cx.notify();
    }

    /// The settings' reading rows, on what's open.
    pub(crate) fn apply_reading_settings(&mut self, cx: &mut Context<Self>) {
        let (params, reading, measure) = self.reading_params();
        let (comment, comment_font) = self.comment_reading();
        for tab in &mut self.tabs {
            if let Some(m) = tab.diff.as_ref().and_then(|d| d.md.as_ref()) {
                m.view.update(cx, |v, cx| v.set_params(params, reading.clone(), measure, cx));
            }
            for body in tab.mr_views.values().flat_map(|u| u.bodies()) {
                body.update(cx, |v, cx| v.set_params(comment, comment_font.clone(), None, cx));
            }
        }
    }

    /// An MR/PR's bodies and a comment box's preview (`.md` outside a pane): the reading font, its size less 1, its line
    /// height (markdown.css).
    fn comment_reading(&self) -> (Params, Option<String>) {
        let (p, reading, _) = self.reading_params();
        (Params { font_px: (p.font_px - 1.).max(8.), line_height: p.line_height, editor_code: false }, reading)
    }

    pub(crate) fn comment_md(&self, repo: u32, env: LinkEnv, flavor: Flavor) -> MdOptions {
        let (params, font) = self.comment_reading();
        let mut opts = MdOptions::for_comment(repo, env, flavor, params);
        opts.reading_font = font;
        opts
    }

    fn on_md_event(&mut self, e: &MdEvent, cx: &mut Context<Self>) {
        match e {
            MdEvent::OpenFile { path, commit, anchor } => {
                self.open_file_checked(path, commit, anchor.clone(), cx);
            }
            MdEvent::ShowCommit { sha } => self.go_to_sha_place(sha, cx),
            MdEvent::OpenMr { number, web_url } => self.forge_open_or_browse(*number, web_url.clone(), cx),
            MdEvent::TooLarge => cx.notify(),
            MdEvent::ImageExpired => {}
            MdEvent::Zoom(dir) => {
                let dir = *dir;
                self.reading_zoom(dir, cx);
            }
        }
    }

    /// Ctrl+wheel and Ctrl+= / - / 0 over a rendered pane: the reading size (`nextReadingFont`).
    pub(crate) fn reading_zoom(&mut self, dir: i32, cx: &mut Context<Self>) {
        let now = self.settings["readingFontSize"].as_f64().unwrap_or(13.);
        let next = if dir == 0 { 13. } else { (now + dir as f64).clamp(8., 32.) };
        if next != now {
            self.set_settings(move |s| s["readingFontSize"] = serde_json::json!(next as u32), cx);
        }
        self.apply_reading_settings(cx);
        crate::ui::toast::show(format!("Reading text {} px", next as u32), cx);
    }

    /// `GITVOLT_SHOW`'s and a script's `mdfield`: a field in a dialog, as a comment box has it.
    pub(crate) fn open_field_demo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use super::complete::Person;
        use super::field::{FieldOptions, MarkdownField, PeopleSource};
        let repo = self.tabs.get(self.active).map_or(0, |t| crate::app::core_repo(t.id));
        let md = MdOptions::for_comment(repo, LinkEnv::default(), Flavor::Github, Params::default());
        let people = PeopleSource {
            participants: vec![
                Person { id: 1, username: "ada".into(), name: "Ada Fixture".into() },
                Person { id: 2, username: "ben".into(), name: "Ben Harbour".into() },
            ],
            search: None,
            avatar: None,
        };
        let opts = FieldOptions {
            md,
            label: "Write a comment".into(),
            placeholder: "Leave a comment".into(),
            rows: 6,
            grow_preview: false,
            people: Some(people),
        };
        let (api, rt, retired) = (self.api.clone(), self.rt.clone(), self.retired_images.clone());
        let field = cx.new(|cx| MarkdownField::new(opts, api, rt, retired, cx));
        self.field_demo = Some(field.clone());
        let focus = field.read(cx).input.read(cx).focus.clone();
        let shown = field.clone();
        crate::ui::modal::open(
            crate::ui::modal::Modal::new("md-field-demo", move |_, _| {
                div().w(px(560.)).child(shown.clone()).into_any_element()
            })
            .width(600.)
            .focus(focus),
            window,
            cx,
        );
    }

    /// Whether the open file has a Source and a Rendered (or Table) view to switch between.
    pub(crate) fn can_toggle_rendered(&self) -> bool {
        self.tabs
            .get(self.active)
            .and_then(|t| t.diff.as_ref())
            .is_some_and(|d| is_markdown(&d.file) || crate::delimited::delimiter_of(&d.file.path).is_some())
    }

    /// Ctrl+Shift+V: the open Markdown file between Source and Rendered, a CSV or TSV between Source and Table
    /// (web: `diff.toggleRendered`).
    pub(crate) fn toggle_rendered(&mut self, cx: &mut Context<Self>) {
        let Some(d) = self.tabs.get(self.active).and_then(|t| t.diff.as_ref()) else { return };
        if is_markdown(&d.file) {
            let pick = if d.markdown == MdPick::Source { MdPick::Rendered } else { MdPick::Source };
            self.pick_markdown(pick, cx);
        } else if crate::delimited::delimiter_of(&d.file.path).is_some() {
            let source = !d.table_source;
            self.pick_table(source, cx);
        }
    }

    fn pick_markdown(&mut self, pick: MdPick, cx: &mut Context<Self>) {
        end_source_for(None);
        self.prefs["markdownView"] = serde_json::json!(if pick == MdPick::Rendered { "rendered" } else { "source" });
        self.save_layout();
        self.with_diff(cx, |d| d.markdown = pick);
        self.sync_markdown(cx);
    }
}

/// `MarkdownViewToggle`.
pub(crate) fn view_toggle(diff: &DiffState, cx: &mut Context<GitVolt>) -> AnyElement {
    let too_large = diff.md.as_ref().is_some_and(|m| m.view.read(cx).too_large());
    let source = diff.markdown == MdPick::Source || too_large;
    let rendered = segment("md-rendered", "Rendered", !source, !too_large)
        .when(!too_large, |d| d.on_click(cx.listener(|this, _, _, cx| this.pick_markdown(MdPick::Rendered, cx))));
    let rendered =
        if too_large { tip(TOO_LARGE_TO_RENDER, rendered).into_any_element() } else { rendered.into_any_element() };
    segmented(vec![
        segment("md-source", "Source", source, true)
            .on_click(cx.listener(|this, _, _, cx| this.pick_markdown(MdPick::Source, cx)))
            .into_any_element(),
        rendered,
    ])
    .into_any_element()
}

pub(crate) fn too_large_banner(diff: &DiffState, cx: &App) -> Option<AnyElement> {
    let large = diff.markdown == MdPick::Rendered && diff.md.as_ref().is_some_and(|m| m.view.read(cx).too_large());
    large.then(|| {
        div()
            .flex_none()
            .px(px(12.))
            .py(px(4.))
            .bg(theme::yellow_banner())
            .text_color(theme::text_selected())
            .child(TOO_LARGE_TO_RENDER)
            .into_any_element()
    })
}

/// The rendered view in the editor's place, when that's what shows. A diff has its overview ruler.
pub(crate) fn rendered_body(diff: &DiffState, cx: &mut Context<GitVolt>) -> Option<AnyElement> {
    if !diff.shows_rendered(cx) {
        return None;
    }
    let pane = diff.md.as_ref()?;
    let view = pane.view.clone();
    // A long file parses off the UI thread: say so over the pane rather than show it empty. The view stays mounted, so
    // its parse landing draws this again.
    let rendering = (!view.read(cx).is_ready()).then(|| {
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme::app_bg())
            .text_color(theme::text_secondary())
            .child("Rendering…")
    });
    if diff.view == ViewKind::File {
        return Some(
            div().flex().flex_1().min_w_0().min_h_0().relative().child(view).children(rendering).into_any_element(),
        );
    }
    Some(ruled(view, pane.split).children(rendering).into_any_element())
}

/// The rendered diff with its overview ruler over its right side. The view's below it: a press anywhere on the ruler, its
/// left edge's pixel included, is the ruler's and goes no further, so it starts no selection in the text.
fn ruled(view: Entity<MdView>, split: bool) -> Div {
    let cell = Rc::new(Cell::new(Bounds::<Pixels>::default()));
    let (paint_cell, rule_view) = (cell.clone(), view.clone());
    let press = |el: Stateful<Div>| {
        let (view, cell) = (view.clone(), cell.clone());
        el.on_mouse_down(MouseButton::Left, move |e, _, cx| {
            ruler_press(&view, cell.get(), e.position.y, cx);
            cx.stop_propagation();
        })
    };
    let bar = div().id("md-ruler").debug_selector(|| "md-ruler".into());
    let ruler = press(bar.absolute().top_0().bottom_0().right_0().w(px(RULER_W)))
        .child(press(crate::diff::view::left_edge("md-ruler-edge")))
        .child(
            canvas(
                |_, _, _| {},
                move |b, _, window, cx| {
                    paint_cell.set(b);
                    paint_ruler(b, &rule_view, split, window, cx)
                },
            )
            .size_full(),
        );
    div().flex().flex_1().min_w_0().min_h_0().relative().child(view).child(ruler)
}

/// A press at `y` on the ruler `b`: the view moves there, and a drag follows.
fn ruler_press(view: &Entity<MdView>, b: Bounds<Pixels>, y: Pixels, cx: &mut App) {
    let st = view.read(cx).state.clone();
    let mut s = st.borrow_mut();
    let (content, visible, strip) = (s.total_height().max(s.view_height()), s.view_height(), b.size.height.as_f32());
    if content <= 0. || strip <= 0. {
        return;
    }
    let y = (y - b.origin.y).as_f32();
    let at = crate::diff::model::slider_grab(y, visible, content, s.scroll, strip);
    s.ruler_grab = at;
    let top = crate::diff::model::scroll_top_at(y, visible, content, strip, at);
    s.set_scroll(top);
    s.ruler_drag = true;
    drop(s);
    view.update(cx, |_, cx| cx.notify());
}

fn mark_tint(m: Mark) -> Hsla {
    match m {
        Mark::Added => theme::ruler_added(),
        Mark::Removed => theme::ruler_removed(),
        Mark::Changed => Hsla { a: theme::ruler_added().a, ..theme::status_modified() },
    }
}

/// What a diff's ruler's pieces were worked out from: the marks as laid out and the top padding, the content's height, the
/// strip's, split or not, and the colours.
pub(super) type RulerKey = (Same<Vec<(f32, f32, Mark)>>, f32, f32, f32, bool, [Hsla; 3]);

/// The ruler's marks as (lane, top, height, kind) on a `strip` px strip, `ratio` of the content's px, in the order they're
/// laid (`Mark::ruler_layer`). Split, lane 0 is the left half and 1 the right, a change across both; else 0 is all of it.
fn ruler_rects(
    marks: &[(f32, f32, Mark)],
    pad: f32,
    ratio: f32,
    strip: f32,
    split: bool,
) -> Vec<(usize, f32, f32, Mark)> {
    let mut laid: Vec<&(f32, f32, Mark)> = marks.iter().collect();
    laid.sort_by_key(|m| m.2.ruler_layer());
    let mut out = Vec::new();
    for &&(top, h, kind) in &laid {
        let top = if pad == 0. { top } else { top + pad };
        let (y1, y2) = ((top * ratio).floor(), ((top + h) * ratio).floor());
        let half = ((y2 - y1) / 2.).max(1.);
        let centre = ((y1 + y2) / 2.).max(half).min(strip - half);
        let lanes: &[usize] = match (split, kind) {
            (false, _) => &[0],
            (true, Mark::Changed) => &[0, 1],
            (true, Mark::Removed) => &[0],
            (true, Mark::Added) => &[1],
        };
        out.extend(lanes.iter().map(|&lane| (lane, centre - half, 2. * half, kind)));
    }
    out
}

/// Each change at least 2 px, centred on it and kept on the strip; split, removed on the left lane, added on
/// the right, changed across. The slider's Monaco's `ScrollbarState`. A drag from a press (`ruler_press`) follows (web: `markRects`).
/// The marks are read here, after the view's prepaint has laid it out: read while rendering, a document laid out in its first
/// frame left the strip empty until something else drew again.
fn paint_ruler(b: Bounds<Pixels>, view: &Entity<MdView>, split: bool, window: &mut Window, cx: &mut App) {
    let st = view.read(cx).state.clone();
    let (content, visible, scroll, max, (marks, pad), held) = {
        let s = st.borrow();
        (s.total_height().max(s.view_height()), s.view_height(), s.scroll, s.max_scroll(), s.laid_marks(), s.ruler_drag)
    };
    let strip = b.size.height.as_f32();
    if content <= 0. || strip <= 0. {
        return;
    }
    let ratio = strip / content;
    let tints = [mark_tint(Mark::Added), mark_tint(Mark::Removed), mark_tint(Mark::Changed)];
    let pieces = st.borrow_mut().ruler.pieces((Same(marks.clone()), pad, content, strip, split, tints), || {
        ruler_rects(&marks, pad, ratio, strip, split)
            .into_iter()
            .map(|(lane, top, h, kind)| (lane, top, h, mark_tint(kind)))
            .collect()
    });
    for p in pieces.iter() {
        let (x, w) = if split { (p.lane as f32 * LANE_W, LANE_W) } else { (0., RULER_W) };
        window.paint_quad(fill(
            Bounds::new(point(b.origin.x + px(x), b.origin.y + px(p.top)), size(px(w), px(p.height))),
            p.colour,
        ));
    }
    if let Some(s) = crate::diff::model::slider_of(visible, content, scroll, strip) {
        let at = Bounds::new(point(b.origin.x, b.origin.y + px(s.top)), size(px(RULER_W), px(s.height)));
        let colour = scrollbar::thumb_colour(scrollbar::pointer_on(at, window), held);
        window.paint_quad(fill(at, colour));
    }
    let to_scroll = move |y: f32, at: f32| crate::diff::model::scroll_top_at(y, visible, content, strip, at).min(max);
    let (v2, v3) = (view.clone(), view.clone());
    let (s2, s3) = (st.clone(), st);
    window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
        if phase != DispatchPhase::Bubble {
            return;
        }
        let drag = s2.borrow().ruler_drag;
        if drag {
            if e.pressed_button == Some(MouseButton::Left) {
                let at = s2.borrow().ruler_grab;
                s2.borrow_mut().set_scroll(to_scroll((e.position.y - b.origin.y).as_f32(), at));
            } else {
                s2.borrow_mut().ruler_drag = false;
            }
            v2.update(cx, |_, cx| cx.notify());
        }
    });
    window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
        if phase == DispatchPhase::Capture && e.button == MouseButton::Left && s3.borrow().ruler_drag {
            s3.borrow_mut().ruler_drag = false;
            v3.update(cx, |_, cx| cx.notify());
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Opened as _;
    use std::prelude::v1::test;

    #[gpui::test]
    fn a_diffs_sides_resolve_against_their_own_commits(cx: &mut gpui::TestAppContext) {
        use crate::details::Origin;
        let (window, mut vcx, _rt) = crate::app::tests::with_rows(cx, 1);
        let blob = serde_json::json!({ "kind": "object", "id": "b10b" });
        let file = |origin: Origin| FileChange {
            path: "README.md".into(),
            old_path: None,
            status: 'M',
            additions: None,
            deletions: None,
            old: blob.clone(),
            new: blob.clone(),
            origin,
            conflict: None,
            submodule: None,
        };
        let id = format!("{:040}", 0);
        let s = |o: &str| Some(o.to_string());
        window
            .update(&mut vcx, |v, _, _| {
                let g = std::rc::Rc::get_mut(v.tabs[0].graph.as_mut().unwrap()).unwrap();
                g.rows[0].parents = vec!["fa".into()];
                let t = &v.tabs[0];
                assert_eq!(side_commits(t, &file(Origin::Commit { id: id.clone() }), &blob, &blob), (s("fa"), s(&id)));
                let wip = file(Origin::Wip { worktree: t.worktree.clone(), staged: true });
                assert_eq!(side_commits(t, &wip, &blob, &blob).1, s("worktree"));
                let absent = serde_json::json!({ "kind": "absent" });
                assert_eq!(side_commits(t, &wip, &absent, &blob).0, None, "an added file has no old side");
                v.tabs[0].compare = Some(crate::selection::Compare {
                    from: "f0".into(),
                    to: crate::selection::CompareTo::Commit("70".into()),
                });
                let t = &v.tabs[0];
                assert_eq!(
                    side_commits(t, &file(Origin::Commit { id: String::new() }), &blob, &blob),
                    (s("f0"), s("70"))
                );
            })
            .unwrap();
    }

    struct Pane {
        view: Entity<MdView>,
        ruled: bool,
    }

    impl Render for Pane {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let view = self.view.clone();
            let body = if self.ruled { ruled(view, false) } else { div().flex().flex_1().relative().child(view) };
            div().w(px(1200.)).h(px(900.)).flex().text_size(px(13.)).child(body)
        }
    }

    /// A long document's diff (`ruled`) or File View, 1200 by 900 at `scale`, all of it selected.
    fn long_pane(
        cx: &mut gpui::TestAppContext,
        ruled: bool,
        scale: f32,
    ) -> (Entity<MdView>, gpui::VisualTestContext, tokio::runtime::Runtime) {
        use gitvolt_core::api::Api;
        use gitvolt_core::git::GitCli;
        use gitvolt_core::log::CommandLog;
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let handle = runtime.handle().clone();
        let api = Arc::new(crate::backend::Backends::new(Arc::new(Api::new(
            GitCli::new(Arc::new(CommandLog::new(10))),
            None,
        ))));
        let para =
            |i: usize, word: &str| format!("Paragraph {i} of the orchard's {word} notes, on pruning and grafting.\n\n");
        let old: String = (0..300).map(|i| para(i, "spring")).collect();
        let new: String = (0..300).map(|i| para(i, if i % 40 == 7 { "autumn" } else { "spring" })).collect();
        let content = if ruled {
            Content::Diff { old: old.into(), new: new.into(), split: false }
        } else {
            Content::Text(new.into())
        };
        let window = cx
            .update(|cx| {
                cx.open_window(WindowOptions::default(), move |_, cx| {
                    let mut opts = MdOptions::for_comment(0, Default::default(), Flavor::Github, Default::default());
                    opts.ctx = MdContext::File { repo: 0, commit: "worktree".into(), path: "docs/orchard.md".into() };
                    opts.pane = true;
                    opts.ruled = ruled;
                    opts.max_bytes = DEFAULT_MAX_BYTES;
                    let view = cx.new(|cx| {
                        let mut v = MdView::new(opts, api, handle, Rc::default(), cx);
                        v.set_content(content, false, cx);
                        v
                    });
                    cx.new(|_| Pane { view, ruled })
                })
            })
            .opened(cx);
        let view = window.read_with(cx, |p, _| p.view.clone()).unwrap();
        let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
        visual.simulate_scale_factor_change(scale);
        for _ in 0..100 {
            visual.update(|window, _| window.refresh());
            visual.run_until_parked();
            if view.read_with(&visual, |v, _| v.is_ready() && v.state.borrow().max_scroll() > 1000.) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        view.update(&mut visual, |v, _| v.state.borrow_mut().select_all());
        (view, visual, runtime)
    }

    /// A press at the strip beside rendered Markdown, in the device pixel its drawing starts in at a fractional scale (left of
    /// its box, over the text), just inside it or in its middle, and a drag from there, scroll the view; the text's selection
    /// stays. A diff's overview ruler lies over the view; File View's scrollbar is the view's own.
    #[gpui::test]
    fn a_drag_from_the_strips_left_edge_scrolls_and_keeps_the_selection(app: &mut gpui::TestAppContext) {
        app.update(crate::ui::init);
        for ruled in [true, false] {
            for scale in [1., 1.2, 1.25] {
                let (view, mut cx, _rt) = long_pane(app, ruled, scale);
                let selected = view.read_with(&cx, |v, _| v.state.borrow().selected_text());
                assert!(selected.is_some());
                let xs = if ruled {
                    let r = cx.debug_bounds("md-ruler").expect("the ruler drawn");
                    [r.left() - px(0.4), r.left() + px(0.1), r.center().x]
                } else {
                    [px(1190.1), px(1192.), px(1195.)]
                };
                for x in xs {
                    view.update(&mut cx, |v, cx| {
                        v.state.borrow_mut().set_scroll(0.);
                        cx.notify();
                    });
                    cx.run_until_parked();
                    let y = px(300.);
                    cx.simulate_event(MouseDownEvent {
                        position: point(x, y),
                        button: MouseButton::Left,
                        modifiers: Modifiers::none(),
                        click_count: 1,
                        first_mouse: false,
                    });
                    cx.simulate_mouse_move(point(x, y + px(150.)), MouseButton::Left, Modifiers::none());
                    cx.simulate_event(MouseUpEvent {
                        position: point(x, y + px(150.)),
                        button: MouseButton::Left,
                        modifiers: Modifiers::none(),
                        click_count: 1,
                    });
                    let (scroll, now, held, dragging) = view.read_with(&cx, |v, _| {
                        let st = v.state.borrow();
                        (st.scroll, st.selected_text(), st.ruler_drag, st.text_dragging())
                    });
                    let at = format!("ruled {ruled} at {scale}, x {x:?}");
                    assert!(scroll > 0., "{at}: the view scrolls");
                    assert!(now == selected, "{at}: the selection stays");
                    assert!(!held && !dragging, "{at}: let go");
                }
            }
        }
    }

    #[test]
    fn a_markdown_file_is_told_by_its_extension() {
        assert!(is_markdown_path("docs/READ.ME.MD"));
        assert!(is_markdown_path("a.mdx"));
        assert!(!is_markdown_path(".md"), "a dot file's name, not an extension");
        assert!(!is_markdown_path("a.md.txt"));
    }

    #[test]
    fn the_ruler_lays_changed_under_removed_under_added() {
        // In document order: added, changed over it, removed, changed again.
        let marks =
            [(0., 10., Mark::Added), (4., 10., Mark::Changed), (8., 10., Mark::Removed), (12., 4., Mark::Changed)];
        let kinds: Vec<Mark> = ruler_rects(&marks, 0., 1., 100., false).into_iter().map(|r| r.3).collect();
        assert_eq!(kinds, [Mark::Changed, Mark::Changed, Mark::Removed, Mark::Added], "the web's `RulerFrame` order");
        let split = ruler_rects(&marks, 0., 1., 100., true);
        assert_eq!(split.iter().map(|r| (r.0, r.3)).collect::<Vec<_>>()[..2], [(0, Mark::Changed), (1, Mark::Changed)]);
    }
}
