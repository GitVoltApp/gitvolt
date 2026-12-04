//! The image diff's handlers on `GitVolt`: Difference and crisp copies, Hex or Source, Match sizes, the slider, the drag and the zoom field.

use super::pixels::{crisp, difference};
use super::state::{ImageDrag, ImageView, Mode, image_key};
use super::{AMPLIFY_MAX, MODE_START, SWIPE_KEY_STEP, ZOOM_STEPS, range_key, slider_frac};
use crate::app::GitVolt;
use crate::diff::view::ViewKind;
use crate::ui::menu::MenuRow;
use gpui::prelude::*;
use gpui::*;
use std::sync::Arc;

impl GitVolt {
    /// The image's right-click menu: Copy Image, or Copy Old and New Image with the side pressed first.
    pub(super) fn image_menu(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.tabs.get(self.active).and_then(|t| t.diff.as_ref()) else { return };
        let Some(img) = d.image.as_ref() else { return };
        let rows: Vec<MenuRow> = img
            .copy_choices(d.view == ViewKind::File, e.position.x.as_f32())
            .into_iter()
            .map(|(id, label, image)| {
                MenuRow::action(id, label, "copy", format!("{label} to the clipboard as a PNG"), move |_, cx| {
                    crate::lightbox::copy_png(image.clone(), cx)
                })
            })
            .collect();
        if !rows.is_empty() {
            crate::ui::menu::open_context(rows, e.position, window, cx);
        }
    }

    pub(crate) fn with_image(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut ImageView, bool)) {
        self.with_diff(cx, |d| {
            let file = d.view == ViewKind::File;
            if let Some(img) = d.image.as_mut() {
                f(img, file);
            }
        });
        self.after_image_change(cx);
    }

    /// What a change may need from off the UI thread: the Difference canvas, and crisp copies.
    pub(super) fn after_image_change(&mut self, cx: &mut Context<Self>) {
        self.request_difference(cx);
        self.request_crisp(cx);
    }

    fn request_difference(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let repo = tab.id;
        let Some(diff) = tab.diff.as_mut() else { return };
        let generation = diff.generation;
        let file = diff.view == ViewKind::File;
        let Some(img) = diff.image.as_mut() else { return };
        if img.active_mode(file) != Mode::Difference || cfg!(test) {
            return;
        }
        let want = (img.amplify, img.matched(file));
        if img.diff_key == Some(want) {
            return;
        }
        img.diff_key = Some(want);
        let (o, n) = img.sides(file);
        let (Some(o), Some(n)) = (o.decoded().cloned(), n.decoded().cloned()) else { return };
        let (w, h) = img.content(file);
        let (rect, amplify) = (img.old_rect(file), img.amplify);
        img.diff_generation += 1;
        let job = img.diff_generation;
        let made = self.rt.spawn_blocking(move || difference(&o, &n, w, h, rect, amplify));
        cx.spawn(async move |this, cx| {
            let Ok(Some(made)) = made.await else { return };
            this.update(cx, |this, cx| {
                let Some(img) = this
                    .tabs
                    .iter_mut()
                    .find(|t| t.id == repo)
                    .and_then(|t| t.diff.as_mut())
                    .filter(|d| d.generation == generation)
                    .and_then(|d| d.image.as_mut())
                else {
                    return;
                };
                if img.diff_generation == job {
                    if let Some(old) = img.diff_image.replace(Arc::new(made)) {
                        img.retire(old);
                    }
                    this.request_crisp(cx);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn request_crisp(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let repo = tab.id;
        let Some(diff) = tab.diff.as_mut() else { return };
        let generation = diff.generation;
        let file = diff.view == ViewKind::File;
        let Some(img) = diff.image.as_mut() else { return };
        if cfg!(test) {
            return;
        }
        let wanted = img.wanted_crisp(file);
        // What this zoom doesn't show any more goes: the copies are large.
        let keep: Vec<(usize, u32)> = wanted.iter().map(|(i, f)| (image_key(i), *f)).collect();
        let stale: Vec<(usize, u32)> = img.crisp.keys().filter(|k| !keep.contains(k)).copied().collect();
        for k in stale {
            if let Some(v) = img.crisp.remove(&k) {
                img.retire(v);
            }
        }
        for (image, factor) in wanted {
            let key = (image_key(&image), factor);
            if img.crisp.contains_key(&key) || img.crisp_pending.contains_key(&key) {
                continue;
            }
            img.crisp_pending.insert(key, ());
            let made = self.rt.spawn_blocking(move || crisp(&image, factor));
            cx.spawn(async move |this, cx| {
                let made = made.await.ok().flatten();
                this.update(cx, |this, cx| {
                    let Some(img) = this
                        .tabs
                        .iter_mut()
                        .find(|t| t.id == repo)
                        .and_then(|t| t.diff.as_mut())
                        .filter(|d| d.generation == generation)
                        .and_then(|d| d.image.as_mut())
                    else {
                        return;
                    };
                    img.crisp_pending.remove(&key);
                    if let Some(made) = made {
                        img.crisp.insert(key, Arc::new(made));
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        }
    }

    /// The Hex or Source toggle. A raster image's dumps load when they're first asked for.
    pub(super) fn toggle_source(&mut self, cx: &mut Context<Self>) {
        let mut load = false;
        self.with_diff(cx, |d| {
            if let Some(img) = d.image.as_mut() {
                img.source_on = !img.source_on;
                load = img.source_on && !img.svg && d.hex.is_none();
            }
            d.layout_again();
        });
        if load {
            self.read_hex(cx);
        }
    }

    pub(super) fn set_match(&mut self, on: bool, cx: &mut Context<Self>) {
        self.with_image(cx, |img, file| {
            img.match_pick = Some(on);
            img.sync(img.stage, file);
        });
        self.with_diff(cx, |d| {
            let path = d.file.path.to_string();
            d.match_picks.borrow_mut().insert(path, on);
        });
    }
}

impl GitVolt {
    pub(super) fn set_slider(&mut self, which: ImageDrag, frac: f32, cx: &mut Context<Self>) {
        self.with_image(cx, |img, file| match which {
            ImageDrag::Zoom => {
                img.apply_step((frac * (ZOOM_STEPS.len() - 1) as f32).round() as usize, None, false, file)
            }
            ImageDrag::Opacity => img.opacity = (frac * 100.).round(),
            ImageDrag::Amplify => img.amplify = 1 + (frac * (AMPLIFY_MAX - 1) as f32).round() as u32,
            _ => {}
        });
    }

    /// A key on a slider that has the keyboard, as on the web's range input. Whether it took it.
    pub(super) fn slider_key(&mut self, which: ImageDrag, k: &Keystroke, cx: &mut Context<Self>) -> bool {
        if k.modifiers.modified() {
            return false;
        }
        let Some(img) = self.tabs.get(self.active).and_then(|t| t.diff.as_ref()).and_then(|d| d.image.as_ref()) else {
            return false;
        };
        let (now, range) = match which {
            ImageDrag::Zoom => (img.step as i64, (0, ZOOM_STEPS.len() as i64 - 1)),
            ImageDrag::Opacity => (img.opacity.round() as i64, (0, 100)),
            ImageDrag::Amplify => (i64::from(img.amplify), (1, i64::from(AMPLIFY_MAX))),
            _ => return false,
        };
        let Some(to) = range_key(now, range, &k.key) else { return false };
        self.with_image(cx, |img, file| match which {
            ImageDrag::Zoom => img.apply_step(to as usize, None, false, file),
            ImageDrag::Opacity => img.opacity = to as f32,
            _ => img.amplify = to as u32,
        });
        true
    }

    /// A key on the swipe handle: ←/→ move it 5% of the box, Enter puts it back in the middle. Whether it took it.
    pub(super) fn swipe_key(&mut self, k: &Keystroke, cx: &mut Context<Self>) -> bool {
        if k.modifiers.modified() || !matches!(k.key.as_str(), "left" | "right" | "enter") {
            return false;
        }
        self.with_image(cx, |img, file| {
            img.swipe = match k.key.as_str() {
                "enter" => MODE_START,
                // From where it shows: a handle held inside the image moves from there.
                key => (img.swipe_pct(file).round() + if key == "left" { -SWIPE_KEY_STEP } else { SWIPE_KEY_STEP })
                    .clamp(0., 100.),
            };
        });
        true
    }
}

impl GitVolt {
    pub(super) fn image_drag_to(&mut self, pos: (f32, f32), pressed: bool, cx: &mut Context<Self>) {
        let Some(img) = self.tabs.get(self.active).and_then(|t| t.diff.as_ref()).and_then(|d| d.image.as_ref()) else {
            return;
        };
        let drag = img.drag;
        if !pressed {
            self.with_image(cx, |img, _| img.drag = ImageDrag::None);
            return;
        }
        match drag {
            ImageDrag::Pan(x, y) => self.with_image(cx, |img, file| {
                img.pan_by(pos.0 - x, pos.1 - y, file);
                img.drag = ImageDrag::Pan(pos.0, pos.1);
            }),
            ImageDrag::Swipe => self.with_image(cx, |img, file| {
                if let Some(left) = img.stage_left.get() {
                    img.swipe = ((pos.0 - left) / img.box_size(file).0.max(1.) * 100.).clamp(0., 100.);
                }
            }),
            which @ (ImageDrag::Zoom | ImageDrag::Opacity | ImageDrag::Amplify) => {
                if let Some(b) = self.slider_track(which) {
                    self.set_slider(which, slider_frac(pos.0, b.0, b.1), cx);
                }
            }
            ImageDrag::None => {}
        }
    }

    /// A click on the zoom %: type an exact one.
    pub(super) fn start_zoom_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut pct = None;
        self.with_image(cx, |img, _| {
            img.zoom_edit = true;
            pct = Some(img.zoom_pct);
        });
        let Some(pct) = pct else { return };
        let Some(zoom_input) = self.tabs.get(self.active).map(|t| t.zoom_input.clone()) else { return };
        zoom_input.update(cx, |input, cx| {
            input.set_text(&pct.to_string(), cx);
            input.select_all_text(cx);
        });
        window.focus(&zoom_input.read(cx).focus.clone(), cx);
    }

    /// Enter or leaving it applies what's typed; Esc doesn't.
    pub(crate) fn end_zoom_edit(&mut self, commit: bool, cx: &mut Context<Self>) {
        let Some(typed) = self.tabs.get(self.active).map(|t| t.zoom_input.read(cx).text().to_string()) else { return };
        let mut was = false;
        self.with_image(cx, |img, file| {
            was = std::mem::take(&mut img.zoom_edit);
            if was
                && commit
                && let Ok(n) = typed.trim().parse::<f32>()
                && n.is_finite()
                && n > 0.
            {
                img.apply_scale(n / 100., file);
            }
        });
        // A video's zoom % takes the same field.
        was |= self.end_media_zoom_edit(&typed, commit, cx);
        if was {
            self.focus_next_frame = Some(self.focus.clone());
        }
    }

    fn slider_track(&self, which: ImageDrag) -> Option<(f32, f32)> {
        let img = self.tabs.get(self.active)?.diff.as_ref()?.image.as_ref()?;
        match which {
            ImageDrag::Zoom => img.zoom_track.get(),
            ImageDrag::Opacity => img.opacity_track.get(),
            ImageDrag::Amplify => img.amplify_track.get(),
            _ => None,
        }
    }
}
