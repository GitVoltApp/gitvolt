//! The diff's handlers on `GitVolt`: open, close and read a file, colour it, and the toggles, steps and copy.

use super::data::{Colours, DiffData, Read, Texts, ViewKind, colourable, contents, mode_key, shows_media, wants_hex};
use super::state::{Binary, DiffState, Notice, Selection, TextPos};
use super::{COLOUR_CHUNK, SAVED_PREFS};
use crate::app::{GitVolt, KeyArea, Tab};
use crate::details::UNCHANGED;
use crate::diff::hex::HexData;
use crate::diff::image::ImageView;
use gitvolt_core::api::Request;
use gitvolt_core::error::GbError;
use gpui::prelude::*;
use gpui::*;
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// How long a file is on its way before the header's line says so (the web's `BUSY_DELAY_MS`).
const BUSY_DELAY_MS: u64 = 150;
/// And before the body says Loading… (the web's `STALE_MS`, how long it holds the last file shown).
const STALE_MS: u64 = 300;

/// Whether colours for `lines` of a side land on what's drawn (`DiffState::drawn_lines`); anything, before that's known.
pub(super) fn shows(drawn: Option<[Option<(u32, u32)>; 2]>, old_side: bool, lines: std::ops::Range<u32>) -> bool {
    drawn
        .is_none_or(|d| d[usize::from(!old_side)].is_some_and(|(first, last)| lines.start <= last && first < lines.end))
}

impl GitVolt {
    /// Opens file `index` of the panel's list in the tab's diff.
    pub(crate) fn open_file(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let Some(file) = tab.files.as_ref().and_then(|f| f.changes.get(index)).cloned() else { return };
        let same = tab.diff.as_ref().is_some_and(|d| d.file.path == file.path && d.file.origin == file.origin);
        if !same && self.ask_unsaved(move |v, cx| v.open_file(index, cx), cx) {
            return;
        }
        if self.follow_in_history(&file, cx) {
            return;
        }
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        // A tool left from a file that closed some other way isn't this one's work.
        if tab.diff.is_none() {
            tab.put_merge(None);
        }
        tab.diff = Some(tab.over_history(file));
        if let Some(files) = tab.files.as_mut() {
            files.cursor = Some(crate::details::Cursor::File(index));
        }
        tab.sidebar_open = false;
        self.read_contents(false, cx);
        cx.notify();
    }

    /// Whether the file list's file at `index` is the one the diff shows.
    pub(crate) fn file_is_open(&self, index: usize) -> bool {
        let Some(tab) = self.tabs.get(self.active) else { return false };
        let Some(file) = tab.files.as_ref().and_then(|f| f.changes.get(index)) else { return false };
        tab.diff.as_ref().is_some_and(|d| d.file.path == file.path && d.file.origin == file.origin)
    }

    pub(crate) fn close_file(&mut self, cx: &mut Context<Self>) {
        if self.ask_unsaved(|v, cx| v.close_file(cx), cx) {
            return;
        }
        // Over File History: it shows again.
        if self.raise_history(cx) {
            if let Some(files) = self.tabs.get_mut(self.active).and_then(|t| t.files.as_mut()) {
                files.cursor = None;
            }
            return;
        }
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.diff = None;
            tab.put_merge(None);
            tab.history = None;
            tab.keys = KeyArea::Graph;
            if let Some(files) = tab.files.as_mut() {
                files.cursor = None;
            }
            // Over the rebase editor: it shows again, with the keyboard.
            if let Some(focus) = tab.rebase_focus() {
                self.focus_next_frame = Some(focus);
            }
            cx.notify();
        }
    }

    /// "Load" on a remote repository's held preview (`Notice::Held`): the file read again, whole.
    pub(crate) fn load_held(&mut self, cx: &mut Context<Self>) {
        self.with_diff(cx, |d| {
            d.load_held = true;
            d.notice = Some(Notice::Loading);
        });
        self.read_contents(false, cx);
    }

    /// Reads the open file's sides, aligns them off the UI thread, then colours them.
    pub(crate) fn read_contents(&mut self, force: bool, cx: &mut Context<Self>) {
        self.say_when_slow(cx);
        if cfg!(test) {
            return;
        }
        let Some(tab) = self.tabs.get(self.active) else { return };
        let Some(diff) = &tab.diff else { return };
        if crate::merge::is_conflict(&diff.file) && tab.history.is_none() {
            return self.read_conflict(cx);
        }
        let (repo, generation, ignore, history_file, load) =
            (tab.id, diff.generation, diff.ignore_whitespace, diff.history_file, diff.load_held);
        // Shown Rendered or as a table, the source diff waits for Source; once built, a read again builds it again.
        let defer = diff.view == ViewKind::Diff
            && diff.data.as_ref().is_none_or(|d| d.waiting.is_some())
            && self.source_waits(diff);
        let file = diff.file.clone();
        let (old_side, new_side) = crate::diff::edit::sides_for(&file, diff.view);
        let api = self.api.clone();
        let svg = crate::svg::Svg;
        let (unaligned_tx, unaligned_rx) = futures::channel::oneshot::channel::<(Arc<DiffData>, Texts)>();
        // Coloured from the text shown while its lines were compared: the read's own text, so it isn't coloured again.
        let coloured_early = Rc::new(Cell::new(false));
        let read = self.rt.spawn(async move {
            let (old, new) = (serde_json::from_value(old_side.clone()), serde_json::from_value(new_side.clone()));
            let (Ok(old), Ok(new)) = (old, new) else { return Err(GbError::other("This file's sides can't be read")) };
            let c = crate::diff::read_contents(
                &api,
                crate::app::core_repo(repo),
                file.path.to_string(),
                old,
                new,
                force,
                file.old_path.clone(),
                load,
            )
            .await?;
            let v = &c.v;
            let lfs = v["lfs"].as_bool() == Some(true);
            let path = file.path.to_string();
            let old_md = file.old_path.as_deref().is_some_and(crate::md::files::is_markdown_path);
            let editable = crate::diff::edit::is_editable(&file, &new_side, v).then(|| {
                (
                    v["new"]["text"].as_str().unwrap_or_default().to_string(),
                    v["old"]["text"].as_str().map(str::to_string),
                    v["new"]["hash"].as_str().unwrap_or_default().to_string(),
                    new_side["worktree"].as_str().unwrap_or_default().to_string(),
                )
            });
            // A WIP diff's hunks, so its header rows are laid out with it. Not an LFS file's: git's hunks are of its
            // pointers, so it's staged whole.
            let wip_hunks = match &file.origin {
                crate::details::Origin::Wip { worktree, staged }
                    if file.status != UNCHANGED && file.status != 'U' && !lfs =>
                {
                    api.dispatch(Request::WipHunks {
                        repo: crate::app::core_repo(repo),
                        worktree: worktree.clone(),
                        path: path.clone(),
                        staged: *staged,
                    })
                    .await
                    .ok()
                    .map(|h| crate::diff::staging::WipHunks::of(&h))
                }
                _ => None,
            };
            // A binary's dumps load with its contents, so it's ready to show as a text file is.
            let hex = if wants_hex(&c, history_file)
                && !(shows_media(&c) && crate::media::media_of(&path).is_some() && !history_file)
            {
                let (Ok(old), Ok(new)) = (serde_json::from_value(old_side), serde_json::from_value(new_side)) else {
                    return Err(GbError::other("This file's sides can't be read"));
                };
                Some(
                    api.dispatch(Request::HexDump { repo: crate::app::core_repo(repo), path: path.clone(), old, new })
                        .await?,
                )
            } else {
                None
            };
            tokio::task::spawn_blocking(move || match hex {
                Some(hex) => {
                    (Read::Binary(Binary::Hex(Arc::new(HexData::of_contents(&hex, &c.v)))), wip_hunks, editable)
                }
                None => {
                    let unaligned = |d, texts| {
                        let _ = unaligned_tx.send((d, texts));
                    };
                    (contents(&path, old_md, &c, ignore, history_file, defer, &svg, unaligned), wip_hunks, editable)
                }
            })
            .await
            .map(|(read, hunks, editable)| (read, hunks, editable, lfs))
            .map_err(|e| GbError::other(e.to_string()))
        });
        // A long file's text, while its lines are compared: only on a file that shows nothing yet, and not one coming back to
        // a place of its own (Back/Forward), which its plain lines would clamp. Its colours start with it: they don't
        // need its lines compared, which can take a while longer.
        let early = coloured_early.clone();
        cx.spawn(async move |this, cx| {
            let Ok((data, texts)) = unaligned_rx.await else { return };
            this.update(cx, |this, cx| {
                let Some(diff) =
                    this.tabs.iter_mut().find(|t| t.id == repo).and_then(|t| t.diff.as_mut()).filter(|d| {
                        d.generation == generation
                            && d.data.is_none()
                            && d.notice == Some(Notice::Loading)
                            && !d.restored
                    })
                else {
                    return;
                };
                diff.set_unaligned(data.clone());
                diff.stop_colours.store(true, Ordering::Relaxed);
                diff.stop_colours = Arc::default();
                let stop = diff.stop_colours.clone();
                early.set(true);
                this.color(repo, generation, data, texts, stop, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.spawn(async move |this, cx| {
            let result = read.await;
            this.update(cx, |this, cx| {
                let no_git = this.lfs.status.get(&repo).is_some_and(|s| s.version.is_none());
                let Some(diff) = this
                    .tabs
                    .iter_mut()
                    .find(|t| t.id == repo)
                    .and_then(|t| t.diff.as_mut())
                    .filter(|d| d.generation == generation)
                else {
                    return;
                };
                let (result, hunks, editable) = match result {
                    Ok(Ok((read, hunks, editable, lfs))) => {
                        diff.lfs = lfs;
                        (Ok(Ok(read)), hunks, editable)
                    }
                    Ok(Err(e)) => (Ok(Err(e)), None, None),
                    Err(e) => (Err(e), None, None),
                };
                diff.hunks = hunks;
                diff.bar_counts = None;
                // Unsaved typing stays: what's on disk meets it at the save.
                if diff.editing_dirty() {
                    return;
                }
                match (editable, diff.edit.as_mut()) {
                    (Some((text, old, base, _)), Some(edit)) => edit.reload(&text, base, old),
                    (Some((text, old, base, worktree)), None) => {
                        diff.edit = Some(crate::diff::edit::EditState::new(&text, old, base, worktree, cx))
                    }
                    (None, _) => {
                        diff.edit = None;
                        diff.caret = None;
                    }
                }
                match result {
                    Ok(Ok(Read::Text(data, _))) if data.waiting.is_some() => {
                        diff.set_waiting(data);
                        this.sync_markdown(cx);
                    }
                    Ok(Ok(Read::Text(data, texts))) => {
                        diff.set_data(data.clone());
                        diff.sync_selection();
                        if !coloured_early.get() {
                            diff.stop_colours.store(true, Ordering::Relaxed);
                            diff.stop_colours = Arc::default();
                            let stop = diff.stop_colours.clone();
                            this.color(repo, generation, data, texts, stop, cx);
                        }
                        this.sync_markdown(cx);
                    }
                    Ok(Ok(Read::Binary(Binary::Hex(data)))) => diff.set_hex(data),
                    Ok(Ok(Read::Binary(Binary::Image { old, new, svg }))) => {
                        let picked = diff.match_picks.borrow().get(diff.file.path.as_ref()).copied();
                        diff.image = Some(ImageView::new(
                            old,
                            new,
                            svg.is_some(),
                            diff.background,
                            picked,
                            this.retired_images.clone(),
                        ));
                        diff.notice = None;
                        if let Some((data, texts)) = svg {
                            diff.set_data(data.clone());
                            let stop = diff.stop_colours.clone();
                            this.color(repo, generation, data, texts, stop, cx);
                        }
                    }
                    Ok(Ok(Read::Binary(Binary::Pdf { old, new, binary, encoding }))) => {
                        let mut pdf = crate::pdf::PdfView::new(
                            old.as_ref().map(|s| s.1),
                            new.as_ref().map(|s| s.1),
                            diff.view == ViewKind::File,
                            this.retired_images.clone(),
                        );
                        pdf.binary = binary;
                        pdf.encoding = encoding;
                        diff.pdf = Some(pdf);
                        diff.hex = None;
                        diff.notice = None;
                        this.open_pdf_sides(old.map(|s| s.0), new.map(|s| s.0), generation, cx);
                    }
                    Ok(Ok(Read::Binary(Binary::Media(sides)))) => {
                        let (old, new) = *sides;
                        diff.media = Some(crate::media::MediaView::new(
                            old,
                            new,
                            diff.view == ViewKind::File,
                            this.retired_images.clone(),
                        ));
                        diff.hex = None;
                        diff.notice = None;
                    }
                    Ok(Ok(Read::Notice(mut n))) => {
                        if let Notice::TooLarge { forced, .. } = &mut n {
                            *forced = force;
                        }
                        diff.notice = Some(n);
                        diff.lfs_no_git = no_git;
                    }
                    Ok(Err(e)) => diff.notice = Some(Notice::Failed(e.message.into())),
                    Err(e) => diff.notice = Some(Notice::Failed(e.to_string().into())),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// A read that takes a while says so: the header's line, then the body's Loading….
    fn say_when_slow(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let Some(diff) = tab.diff.as_mut() else { return };
        diff.slow = (false, false);
        let (repo, generation, path) = (tab.id, diff.generation, diff.file.path.clone());
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            for (wait, stale) in [(BUSY_DELAY_MS, false), (STALE_MS - BUSY_DELAY_MS, true)] {
                executor.timer(Duration::from_millis(wait)).await;
                let still = this.update(cx, |this, cx| {
                    let Some(diff) =
                        this.tabs.iter_mut().find(|t| t.id == repo).and_then(|t| t.diff.as_mut()).filter(|d| {
                            d.generation == generation && d.file.path == path && d.notice == Some(Notice::Loading)
                        })
                    else {
                        return false;
                    };
                    if stale {
                        diff.slow.1 = true
                    } else {
                        diff.slow.0 = true
                    }
                    cx.notify();
                    true
                });
                if !matches!(still, Ok(true)) {
                    return;
                }
            }
        })
        .detach();
    }

    /// Whether the rendered view or the table is what the open file shows by the picks (web: `DiffTextBody`'s `away`).
    fn source_waits(&self, diff: &DiffState) -> bool {
        let markdown = crate::md::files::is_markdown(&diff.file)
            && self.prefs["markdownView"] != "source"
            && !crate::md::files::source_for(&diff.file.path);
        let table = crate::delimited::delimiter_for(&diff.file, diff.view).is_some() && !diff.table_source;
        markdown || table
    }

    /// The source diff a rendered view or a table held back, built the first time the source shows: Source picked, or
    /// the rendered view or table can't be (too large). Its colours follow, as a read's.
    pub(crate) fn build_source(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let repo = tab.id;
        let Some(diff) = tab.diff.as_mut().filter(|d| !d.source_building) else { return };
        let Some(waiting) = diff.data.clone().filter(|d| d.waiting.is_some()) else { return };
        diff.source_building = true;
        let (generation, ignore, path) = (diff.generation, diff.ignore_whitespace, diff.file.path.to_string());
        let from = waiting.clone();
        let built = self.rt.spawn_blocking(move || from.source(&path, ignore));
        cx.spawn(async move |this, cx| {
            let Ok(Some((data, texts))) = built.await else { return };
            this.update(cx, |this, cx| {
                let Some(diff) =
                    this.tabs.iter_mut().find(|t| t.id == repo).and_then(|t| t.diff.as_mut()).filter(|d| {
                        d.generation == generation && d.data.as_ref().is_some_and(|d| Arc::ptr_eq(d, &waiting))
                    })
                else {
                    return;
                };
                let data = Arc::new(data);
                diff.set_data(data.clone());
                diff.source_building = false;
                diff.sync_selection();
                diff.stop_colours.store(true, Ordering::Relaxed);
                diff.stop_colours = Arc::default();
                let stop = diff.stop_colours.clone();
                this.color(repo, generation, data, texts, stop, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// A raster image's dumps, for its Hex toggle.
    pub(crate) fn read_hex(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let Some(diff) = &tab.diff else { return };
        if cfg!(test) {
            return;
        }
        let (repo, generation) = (tab.id, diff.generation);
        let file = diff.file.clone();
        let api = self.api.clone();
        let read = self.rt.spawn(async move {
            let (Ok(old), Ok(new)) =
                (serde_json::from_value(file.old.clone()), serde_json::from_value(file.new.clone()))
            else {
                return Err(GbError::other("This file's sides can't be read"));
            };
            let v = api
                .dispatch(Request::HexDump { repo: crate::app::core_repo(repo), path: file.path.to_string(), old, new })
                .await?;
            tokio::task::spawn_blocking(move || HexData::of(&v)).await.map_err(|e| GbError::other(e.to_string()))
        });
        cx.spawn(async move |this, cx| {
            let result = read.await;
            this.update(cx, |this, cx| {
                let Some(diff) = this
                    .tabs
                    .iter_mut()
                    .find(|t| t.id == repo)
                    .and_then(|t| t.diff.as_mut())
                    .filter(|d| d.generation == generation)
                else {
                    return;
                };
                match result {
                    Ok(Ok(data)) => diff.set_hex(Arc::new(data)),
                    Ok(Err(e)) => diff.notice = Some(Notice::Failed(e.message.into())),
                    Err(e) => diff.notice = Some(Notice::Failed(e.to_string().into())),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Colours both sides from their tops, taking turns, a piece at a time.
    pub(crate) fn color(
        &mut self,
        repo: u32,
        generation: u64,
        data: Arc<DiffData>,
        texts: Texts,
        stop: Arc<AtomicBool>,
        cx: &mut Context<Self>,
    ) {
        let (keep_old, keep_new) = (texts.old.is_none(), texts.new.is_none());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        self.rt.spawn_blocking(move || {
            let mut sides = [
                (colourable(&texts.path, texts.old.as_deref()), &data.old, true),
                (colourable(&texts.path, texts.new.as_deref()), &data.new, false),
            ];
            while sides.iter().any(|s| s.0.as_ref().is_some_and(|t| t.2 < t.1.len())) {
                for (state, lines, old_side) in &mut sides {
                    let Some((tokenizer, raw, at)) = state.as_mut().filter(|t| t.2 < t.1.len()) else { continue };
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    let end = (*at + COLOUR_CHUNK).min(raw.len());
                    let Some(spans) = tokenizer.lines(&raw[*at..end]) else {
                        *state = None;
                        continue;
                    };
                    if tx.send(Colours { old_side: *old_side, spans: lines.mapped_spans(*at, spans) }).is_err() {
                        return;
                    }
                    *at = end;
                }
            }
        });
        cx.spawn(async move |this, cx| {
            // A read again keeps what was coloured until its new colours come, piece over piece.
            let (mut old_at, mut new_at) = (0, 0);
            loop {
                let piece = rx.recv().await;
                let done = piece.is_none();
                let live = this.update(cx, |this, cx| {
                    let Some(diff) = this
                        .tabs
                        .iter_mut()
                        .find(|t| t.id == repo)
                        .and_then(|t| t.diff.as_mut())
                        .filter(|d| d.generation == generation)
                    else {
                        return false;
                    };
                    diff.coloured = true;
                    // A frame only for colours that land on screen: the rest show when they're scrolled to.
                    let drawn = diff.drawn_lines();
                    let h = Arc::make_mut(&mut diff.highlight);
                    match piece {
                        Some(piece) => {
                            let (list, at) =
                                if piece.old_side { (&mut h.old, &mut old_at) } else { (&mut h.new, &mut new_at) };
                            let lines = (*at * COLOUR_CHUNK) as u32..(*at * COLOUR_CHUNK + piece.spans.len()) as u32;
                            let spans = Arc::new(piece.spans);
                            match list.get_mut(*at) {
                                Some(slot) => *slot = spans,
                                None => list.push(spans),
                            }
                            *at += 1;
                            if shows(drawn, piece.old_side, lines) {
                                cx.notify();
                            }
                        }
                        None => {
                            let had = (h.old.len(), h.new.len());
                            if !keep_old {
                                h.old.truncate(old_at);
                            }
                            if !keep_new {
                                h.new.truncate(new_at);
                            }
                            if had != (h.old.len(), h.new.len()) {
                                cx.notify();
                            }
                        }
                    }
                    true
                });
                if done || !matches!(live, Ok(true)) {
                    return;
                }
            }
        })
        .detach();
    }

    pub(crate) fn with_diff(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut DiffState)) {
        if let Some(diff) = self.tabs.get_mut(self.active).and_then(|t| t.diff.as_mut()) {
            f(diff);
            cx.notify();
        }
        self.remember_diff_prefs();
    }

    /// The open diff's mode, Ignore whitespace and Word wrap, kept for the next diff and the next run when they changed.
    fn remember_diff_prefs(&mut self) {
        let Some(d) = self.tabs.get(self.active).and_then(|t| t.diff.as_ref()) else { return };
        let now = (d.mode, d.ignore_whitespace, d.wrap);
        if SAVED_PREFS.with(Cell::get) == now && self.prefs["diffMode"].is_string() {
            return;
        }
        SAVED_PREFS.with(|s| s.set(now));
        if !self.prefs.is_object() {
            self.prefs = serde_json::json!({});
        }
        self.prefs["diffMode"] = mode_key(now.0).into();
        self.prefs["ignoreWhitespace"] = now.1.into();
        self.prefs["wordWrap"] = now.2.into();
        self.save_layout();
    }

    pub(super) fn toggle_whitespace(&mut self, cx: &mut Context<Self>) {
        self.with_diff(cx, |d| {
            d.keep_place();
            d.ignore_whitespace = !d.ignore_whitespace;
            d.generation += 1;
        });
        self.read_contents(false, cx);
    }

    pub(crate) fn step_change(&mut self, forward: bool, cx: &mut Context<Self>) {
        if self.tabs.get(self.active).and_then(Tab::merge_shown).is_some() {
            return self.merge_step(forward, cx);
        }
        if let Some(view) = self.shown_md() {
            view.update(cx, |v, cx| {
                v.state.borrow_mut().step_change(forward);
                cx.notify();
            });
            return;
        }
        if self.tabs.get(self.active).and_then(|t| t.diff.as_ref()).is_some_and(|d| d.step_table(forward)) {
            cx.notify();
            return;
        }
        self.with_diff(cx, |d| {
            if let Some(hex) = &d.hex {
                if let Some(row) = crate::diff::hex::step(hex, d.cursor, forward) {
                    d.cursor = row;
                    d.scroll = crate::diff::hex::top_of(row).clamp(0., d.layout.max_scroll());
                }
                return;
            }
            d.step(forward);
        });
    }

    pub(crate) fn scroll_diff(&mut self, rows: f32, cx: &mut Context<Self>) {
        if let Some(pdf) = self
            .tabs
            .get_mut(self.active)
            .and_then(|t| t.diff.as_mut())
            .and_then(|d| d.pdf.as_mut())
            .filter(|p| !p.source_on)
        {
            let by = if rows.abs() <= 1. { rows * 40. } else { rows.signum() * (pdf.view_height() - 40.).max(40.) };
            pdf.scroll_by(by);
            self.draw_pdf_pages(cx);
            cx.notify();
            return;
        }
        if self
            .tabs
            .get(self.active)
            .and_then(|t| t.diff.as_ref())
            .and_then(|d| d.media.as_ref())
            .is_some_and(|m| !m.source_on)
        {
            return self.media_scroll(rows * 40., cx);
        }
        if let Some(view) = self.shown_md() {
            // Chromium's arrow step, and a page less a little.
            let by = if rows.abs() <= 1. {
                rows * 40.
            } else {
                rows.signum() * (view.read(cx).state.borrow().view_height() - 40.).max(40.)
            };
            view.update(cx, |v, cx| {
                v.state.borrow_mut().scroll_by(by);
                cx.notify();
            });
            return;
        }
        self.with_diff(cx, |d| d.scroll_by(rows * crate::metrics::line_h()));
    }

    pub(crate) fn copy_selection(&mut self, cx: &mut Context<Self>) {
        if let Some(view) = self.shown_md() {
            if let Some(text) = view.read(cx).state.borrow().selected_text() {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            return;
        }
        let text = self
            .merge_selected_text()
            .or_else(|| self.tabs.get(self.active).and_then(|t| t.diff.as_ref()).and_then(DiffState::selected_text));
        // Nothing selected in the text: Monaco's `emptySelectionClipboard`, the caret's line.
        let line = || {
            self.merge_caret_line().or_else(|| {
                self.diff_text_keys()
                    .then(|| {
                        self.tabs.get(self.active).and_then(|t| t.diff.as_ref()).and_then(DiffState::caret_line_text)
                    })
                    .flatten()
            })
        };
        if let Some(text) = text.or_else(line) {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    /// Linux's primary selection, as Chromium's page and Monaco's `selectionClipboard` keep it: what a press selected in a
    /// diff, a merge editor or rendered Markdown. A field keeps its own (`ui::input`).
    pub(crate) fn publish_selection(&mut self, cx: &mut Context<Self>) {
        let text = if let Some(view) = self.shown_md() {
            view.read(cx).state.borrow().selected_text()
        } else {
            self.merge_selected_text()
                .or_else(|| self.tabs.get(self.active).and_then(|t| t.diff.as_ref()).and_then(DiffState::selected_text))
        };
        if let Some(text) = text.filter(|t| !t.is_empty() && self.last_primary.as_ref() != Some(t)) {
            crate::ui::write_primary(text.clone(), cx);
            self.last_primary = Some(text);
        }
    }

    pub(crate) fn select_all(&mut self, cx: &mut Context<Self>) {
        if let Some(view) = self.shown_md() {
            view.update(cx, |v, cx| {
                v.state.borrow_mut().select_all();
                cx.notify();
            });
            return;
        }
        self.with_diff(cx, |d| {
            let last = d.rows.len().saturating_sub(1);
            // The side the caret's on, as each of Monaco's editors selects its own.
            let old_side = d.selection.is_some_and(|s| s.old_side && d.split());
            d.selection = Some(Selection {
                anchor: TextPos { row: 0, byte: 0 },
                head: TextPos { row: last, byte: usize::MAX },
                old_side,
            });
        });
    }
}
