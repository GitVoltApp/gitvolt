//! People's pictures (`ui/src/avatars`): asked of the core once per email, when a row or a panel first
//! shows it; initials until one arrives, and when there's none. Everything here stays on the UI thread.
//!
//! Each is drawn from a copy resampled to the device pixels it's drawn at: the GPU scales a picture by sampling it
//! bilinearly, with no mipmaps, so an 80 or 460 px one drawn at 20 aliased (the browser downsamples it with a filter).

use crate::app::GitVolt;
use gitvolt_core::api::Request;
use gpui::*;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

enum Avatar {
    Loading,
    Image(Picture),
}

/// A picture as the core gave it, and its copies at each size it's drawn at.
struct Picture {
    source: image::RgbaImage,
    /// When it arrived: what it counts as in the cache until a copy is drawn.
    at: u64,
    copies: Vec<Resampled>,
}

struct Resampled {
    /// Its side in device pixels.
    side: u32,
    image: Arc<RenderImage>,
    /// When it was last drawn: the least recent goes past `CACHE_ENTRIES`.
    at: u64,
}

impl Picture {
    fn entries(&self) -> usize {
        self.copies.len().max(1)
    }

    /// Its least recently drawn copy (`None`: the picture itself, with none drawn yet) and when.
    fn oldest(&self) -> (u64, Option<u32>) {
        self.copies.iter().map(|c| (c.at, Some(c.side))).min().unwrap_or((self.at, None))
    }
}

/// At most this many asked of the core at once (web: the avatar store's `Loader`).
const CONCURRENCY: usize = 4;
/// Past the limit, slots only a panel's or a card's may use: their people never wait behind the graph's rows already
/// asked (`URGENT_SLOTS`).
const URGENT_SLOTS: usize = 2;
/// Pictures kept, each size drawn counting as one; the least recently drawn is dropped beyond it, and a picture with no
/// size left is asked again when it's back (`AVATAR_CACHE_ENTRIES`).
const CACHE_ENTRIES: usize = 512;

/// One picture to ask for: an email's (with the person's name) or a forge URL's (`url:…`).
struct Job {
    key: String,
    name: String,
    repo: Option<u32>,
    /// A graph row's: dropped if the row scrolls away before it's asked.
    row: bool,
    /// A panel's or a card's: first in the queue, with slots of its own.
    urgent: bool,
}

#[derive(Default)]
struct Queue {
    /// The keys waiting, in order; their jobs by key in `jobs`, so a frame's rows find theirs without a scan.
    waiting: std::collections::VecDeque<String>,
    jobs: HashMap<String, Job>,
    running: usize,
    /// The keys still waiting that the last frame drew.
    seen: HashSet<String>,
}

thread_local! {
    static STORE: RefCell<HashMap<String, Avatar>> = RefCell::new(HashMap::new());
    /// "No picture" answers, by repository: another repository's forge may have one.
    static MISSING: RefCell<HashSet<(String, Option<u32>)>> = RefCell::new(HashSet::new());
    static QUEUE: RefCell<Queue> = RefCell::new(Queue::default());
    /// The active tab's core repository: what the rows drawn now belong to.
    static REPO: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
    /// Counts the pictures drawn, for the least recent.
    static TICK: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// The window's scale factor this frame: a size's device pixels.
    static SCALE: std::cell::Cell<f32> = const { std::cell::Cell::new(1.) };
    /// Copies dropped from the cache, to drop from the window's atlas too.
    static RETIRED: RefCell<Vec<Arc<RenderImage>>> = const { RefCell::new(Vec::new()) };
}

/// At the start of a frame: the scale factor its pictures are resampled for (moved to another screen, or zoomed, they're
/// resampled again), and the copies dropped since the last let go of.
pub(crate) fn frame_start(window: &mut Window) {
    SCALE.set(window.scale_factor());
    for image in RETIRED.with_borrow_mut(std::mem::take) {
        window.drop_image(image).ok();
    }
}

/// `size` logical pixels in device pixels, as the frame draws them.
pub(crate) fn device_px(size: f32) -> u32 {
    (size * SCALE.get()).round().max(1.) as u32
}

/// The frame's scale factor.
pub(crate) fn scale() -> f32 {
    SCALE.get()
}

fn retire(p: Picture) {
    RETIRED.with_borrow_mut(|r| r.extend(p.copies.into_iter().map(|c| c.image)));
}

fn tick() -> u64 {
    TICK.set(TICK.get() + 1);
    TICK.get()
}

/// A picture arrived: kept, with no copy yet.
fn keep(s: &mut HashMap<String, Avatar>, k: String, source: image::RgbaImage) {
    if let Some(Avatar::Image(old)) = s.insert(k, Avatar::Image(Picture { source, at: tick(), copies: Vec::new() })) {
        retire(old);
    }
    evict(s);
}

/// Past `CACHE_ENTRIES`, the least recently drawn copies go, and a picture with none left.
fn evict(s: &mut HashMap<String, Avatar>) {
    let entries = |s: &HashMap<String, Avatar>| -> usize {
        s.values()
            .map(|a| match a {
                Avatar::Image(p) => p.entries(),
                Avatar::Loading => 0,
            })
            .sum()
    };
    while entries(s) > CACHE_ENTRIES {
        let Some((_, k, side)) = s
            .iter()
            .filter_map(|(k, a)| match a {
                Avatar::Image(p) => Some((p.oldest(), k)),
                Avatar::Loading => None,
            })
            .min()
            .map(|((at, side), k)| (at, k.clone(), side))
        else {
            return;
        };
        let Some(Avatar::Image(p)) = s.get_mut(&k) else { return };
        if let Some(side) = side
            && p.copies.len() > 1
        {
            let i = p.copies.iter().position(|c| c.side == side).expect("its copy");
            RETIRED.with_borrow_mut(|r| r.push(p.copies.swap_remove(i).image));
        } else if let Some(Avatar::Image(p)) = s.remove(&k) {
            retire(p);
        }
    }
}

/// `source` at `side` × `side` device pixels: a square from its middle (the web's `object-fit: cover`), filtered down
/// (Catmull-Rom: sharp, little ringing) with its alpha premultiplied, so a transparent edge doesn't bleed its hidden
/// colour in.
fn resample(source: &image::RgbaImage, side: u32) -> image::RgbaImage {
    let (w, h) = source.dimensions();
    let square = w.min(h);
    if square == 0 {
        return image::RgbaImage::new(side, side);
    }
    let crop = image::imageops::crop_imm(source, (w - square) / 2, (h - square) / 2, square, square).to_image();
    let premultiplied = image::Rgba32FImage::from_fn(square, square, |x, y| {
        let [r, g, b, a] = crop.get_pixel(x, y).0.map(|c| c as f32 / 255.);
        image::Rgba([r * a, g * a, b * a, a])
    });
    let small = image::imageops::resize(&premultiplied, side, side, image::imageops::FilterType::CatmullRom);
    image::RgbaImage::from_fn(side, side, |x, y| {
        let [r, g, b, a] = small.get_pixel(x, y).0;
        let a = a.clamp(0., 1.);
        let un = |c: f32| if a > 0. { (c / a).clamp(0., 1.) } else { 0. };
        image::Rgba([un(r), un(g), un(b), a].map(|c| (c * 255.).round() as u8))
    })
}

/// The picture under `k` at `side` device pixels: its copy at that size, made the first time it's asked.
fn sized(s: &mut HashMap<String, Avatar>, k: &str, side: u32) -> Option<Arc<RenderImage>> {
    let side = side.max(1);
    let Some(Avatar::Image(p)) = s.get_mut(k) else { return None };
    let at = tick();
    if let Some(c) = p.copies.iter_mut().find(|c| c.side == side) {
        c.at = at;
        return Some(c.image.clone());
    }
    let image = Arc::new(crate::diff::image::render_image(resample(&p.source, side)));
    p.copies.push(Resampled { side, image: image.clone(), at });
    evict(s);
    Some(image)
}

fn key(email: &str) -> String {
    email.trim().to_lowercase()
}

/// The picture under `k` at `side` device pixels (`None`: only asked for, not drawn).
fn picture(k: String, name: &str, side: Option<u32>, row: bool, urgent: bool) -> Option<Arc<RenderImage>> {
    let repo = REPO.get();
    let found = STORE.with_borrow_mut(|s| match s.get(&k) {
        Some(Avatar::Image(_)) => Some(Some(side.and_then(|side| sized(s, &k, side)))),
        Some(Avatar::Loading) => Some(None),
        None => None,
    });
    match found {
        Some(Some(here)) => return here,
        // Still waiting: a later ask's name and repository are what it's looked up by (web: `noteRepo`).
        Some(None) if !name.trim().is_empty() => QUEUE.with_borrow_mut(|q| {
            if let Some(j) = q.jobs.get_mut(&k) {
                j.name = name.trim().to_string();
                if repo.is_some() {
                    j.repo = repo;
                }
            }
        }),
        Some(None) => {}
        None => {
            if MISSING.with_borrow(|m| m.contains(&(k.clone(), repo))) {
                return None;
            }
            STORE.with_borrow_mut(|s| s.insert(k.clone(), Avatar::Loading));
            let job = Job { key: k.clone(), name: name.to_string(), repo, row, urgent };
            // A panel's or a card's goes before the graph's rows.
            QUEUE.with_borrow_mut(|q| {
                if urgent {
                    q.waiting.push_front(k.clone());
                } else {
                    q.waiting.push_back(k.clone());
                }
                q.jobs.insert(k.clone(), job);
            });
        }
    }
    QUEUE.with_borrow_mut(|q| q.seen.insert(k));
    None
}

/// The picture for `email` at `side` device pixels (`device_px`), if it's here; the first ask queues it.
pub(crate) fn image_for(email: &str, name: &str, side: u32) -> Option<Arc<RenderImage>> {
    let k = key(email);
    if k.is_empty() {
        return None;
    }
    picture(k, name, Some(side), false, true)
}

/// A neighbour commit's person, read ahead of its selection (`prefetchOne`): behind what's drawn, and kept in the
/// queue until it's asked.
pub(crate) fn prefetch(email: &str, name: &str) {
    let k = key(email);
    if !k.is_empty() {
        picture(k, name, None, false, false);
    }
}

/// A graph row's: as `image_for`, but dropped from the queue once the row is scrolled away (web: `requestVisible`).
pub(crate) fn image_for_row(email: &str, name: &str, side: u32) -> Option<Arc<RenderImage>> {
    let k = key(email);
    if k.is_empty() {
        return None;
    }
    picture(k, name, Some(side), true, false)
}

/// A forge user's or project owner's picture by the address the forge gave; asked of the core once. The core fetches it only from
/// an account's own host or its forge's avatar host, and not at all with the setting off.
pub(crate) fn image_for_url(url: &str, side: u32) -> Option<Arc<RenderImage>> {
    picture(format!("url:{url}"), "", Some(side), false, true)
}

/// What to ask for now: a row's job the last frame didn't draw goes (asked again when it's back), then the first
/// ones waiting, as slots allow; the urgent ones, first, have two more.
fn next_jobs(q: &mut Queue) -> (Vec<Job>, Vec<String>) {
    let seen = std::mem::take(&mut q.seen);
    let mut dropped = Vec::new();
    if q.waiting.is_empty() {
        return (Vec::new(), dropped);
    }
    let Queue { waiting, jobs: all, .. } = q;
    waiting.retain(|k| {
        let keep = all.get(k).is_none_or(|j| !j.row) || seen.contains(k);
        if !keep {
            all.remove(k);
            dropped.push(k.clone());
        }
        keep
    });
    let mut jobs = Vec::new();
    while let Some(k) = q.waiting.front() {
        let urgent = q.jobs.get(k).is_some_and(|j| j.urgent);
        if q.running >= CONCURRENCY + if urgent { URGENT_SLOTS } else { 0 } {
            break;
        }
        let k = q.waiting.pop_front().expect("a front");
        if let Some(j) = q.jobs.remove(&k) {
            q.running += 1;
            jobs.push(j);
        }
    }
    (jobs, dropped)
}

/// A picture's side past which it's shrunk as it's decoded, off the UI thread: a frame resamples each size drawn from
/// at most this (the largest drawn is 28 px, 168 at 300 % zoom on a 2x screen). Forges send up to 460 px.
const MAX_SIDE: u32 = 256;

/// What the core gave, decoded; a picture from a stranger's forge has a bound on its size.
fn decode(base64_text: &str) -> Option<image::RgbaImage> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD.decode(base64_text).ok()?;
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let mut rgba = reader.decode().ok()?.to_rgba8();
    if rgba.width().min(rgba.height()) > MAX_SIDE {
        // A huge one is box-filtered first, quickly, so its float copy stays small.
        if rgba.width().max(rgba.height()) > 4 * MAX_SIDE {
            rgba = image::imageops::thumbnail(&rgba, 4 * MAX_SIDE, 4 * MAX_SIDE);
        }
        rgba = resample(&rgba, MAX_SIDE);
    }
    Some(rgba)
}

impl GitVolt {
    /// What the frame before asked for.
    /// `resetAvatars`: a setting changed what the core answers, so everyone's asked again.
    pub(crate) fn reset_avatars(&mut self, cx: &mut Context<Self>) {
        for (_, a) in STORE.with_borrow_mut(std::mem::take) {
            if let Avatar::Image(p) = a {
                retire(p);
            }
        }
        MISSING.with_borrow_mut(|m| m.clear());
        QUEUE.with_borrow_mut(|q| {
            q.waiting.clear();
            q.jobs.clear();
            q.seen.clear();
        });
        cx.notify();
    }

    pub(crate) fn fetch_avatars(&mut self, cx: &mut Context<Self>) {
        REPO.set(self.tabs.get(self.active).map(|t| crate::app::core_repo(t.id)));
        if cfg!(test) {
            return;
        }
        let (jobs, dropped) = QUEUE.with_borrow_mut(next_jobs);
        STORE.with_borrow_mut(|s| {
            for k in dropped {
                s.remove(&k);
            }
        });
        for job in jobs {
            let api = self.api.clone();
            let Job { key: asked, name, repo, .. } = job;
            let email = asked.clone();
            let done = self.rt.spawn(async move {
                let v = match asked.strip_prefix("url:") {
                    Some(url) => api.dispatch(Request::ForgeAvatarImage { url: url.to_string() }).await.ok()?,
                    None => api.dispatch(Request::Avatar { email: asked, repo, name: Some(name) }).await.ok()?,
                };
                decode(v["base64"].as_str()?)
            });
            cx.spawn(async move |this, cx| {
                let picture = done.await.ok().flatten();
                this.update(cx, |_, cx| {
                    QUEUE.with_borrow_mut(|q| q.running -= 1);
                    match picture {
                        Some(rgba) => STORE.with_borrow_mut(|s| keep(s, email, rgba)),
                        None => {
                            STORE.with_borrow_mut(|s| s.remove(&email));
                            MISSING.with_borrow_mut(|m| m.insert((email, repo)));
                        }
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::prelude::v1::test;

    /// `email`'s picture, as if the core had given it.
    pub(crate) fn put(email: &str, picture: image::RgbaImage) {
        STORE.with_borrow_mut(|s| keep(s, key(email), picture));
    }

    fn waiting() -> Vec<String> {
        QUEUE.with_borrow(|q| q.waiting.iter().cloned().collect())
    }

    fn entries() -> usize {
        STORE.with_borrow(|s| {
            s.values()
                .map(|a| match a {
                    Avatar::Image(p) => p.entries(),
                    Avatar::Loading => 0,
                })
                .sum()
        })
    }

    fn sides(email: &str) -> Vec<u32> {
        STORE.with_borrow(|s| match s.get(email) {
            Some(Avatar::Image(p)) => p.copies.iter().map(|c| c.side).collect(),
            _ => Vec::new(),
        })
    }

    #[test]
    fn an_email_is_asked_for_once_in_any_case() {
        assert!(image_for("  Ada@Example.com ", "Ada", 20).is_none());
        assert!(image_for("ada@example.com", "Ada", 20).is_none());
        assert_eq!(waiting().len(), 1);
        assert!(image_for("", "Nobody", 20).is_none());
        assert_eq!(waiting().len(), 1);
    }

    #[test]
    fn four_at_a_time_and_a_row_scrolled_away_is_dropped() {
        for n in 0..6 {
            image_for_row(&format!("p{n}@example.com"), "P", 20);
        }
        image_for("panel@example.com", "Panel", 20);
        let (jobs, dropped) = QUEUE.with_borrow_mut(next_jobs);
        let asked: Vec<_> = jobs.iter().map(|j| j.key.as_str()).collect();
        assert_eq!(asked, ["panel@example.com", "p0@example.com", "p1@example.com", "p2@example.com"]);
        assert!(dropped.is_empty());
        // The next frame draws p4 alone: p3 and p5 were scrolled away, and wait no more.
        image_for_row("p4@example.com", "P", 20);
        QUEUE.with_borrow_mut(|q| q.running = 3);
        let (jobs, dropped) = QUEUE.with_borrow_mut(next_jobs);
        assert_eq!(jobs.iter().map(|j| j.key.as_str()).collect::<Vec<_>>(), ["p4@example.com"]);
        assert_eq!(dropped, ["p3@example.com", "p5@example.com"]);
    }

    #[test]
    fn a_panels_picture_has_slots_past_the_rows_and_a_prefetch_waits_behind_them() {
        for n in 0..3 {
            image_for_row(&format!("p{n}@example.com"), "P", 20);
        }
        prefetch("near@example.com", "Near");
        QUEUE.with_borrow_mut(|q| q.running = 4);
        image_for("panel@example.com", "Panel", 20);
        let (jobs, _) = QUEUE.with_borrow_mut(next_jobs);
        assert_eq!(jobs.iter().map(|j| j.key.as_str()).collect::<Vec<_>>(), ["panel@example.com"]);
        QUEUE.with_borrow_mut(|q| q.running = 0);
        image_for_row("p0@example.com", "P", 20);
        image_for_row("p1@example.com", "P", 20);
        image_for_row("p2@example.com", "P", 20);
        let (jobs, _) = QUEUE.with_borrow_mut(next_jobs);
        let asked: Vec<_> = jobs.iter().map(|j| j.key.as_str()).collect();
        assert_eq!(asked, ["p0@example.com", "p1@example.com", "p2@example.com", "near@example.com"]);
    }

    #[test]
    fn past_the_cap_the_least_recently_drawn_picture_goes() {
        for n in 0..CACHE_ENTRIES {
            put(&format!("p{n}@example.com"), image::RgbaImage::new(1, 1));
        }
        assert!(image_for("p0@example.com", "P", 20).is_some(), "drawn again: the most recent now");
        put("new@example.com", image::RgbaImage::new(1, 1));
        assert!(image_for("p0@example.com", "P", 20).is_some());
        assert!(image_for("p1@example.com", "P", 20).is_none(), "the least recent went, and is asked again");
        assert_eq!(waiting(), ["p1@example.com"]);
    }

    #[test]
    fn a_picture_is_resampled_once_to_each_size_its_drawn_at() {
        put("ada@example.com", image::RgbaImage::from_pixel(200, 200, image::Rgba([9, 99, 199, 255])));
        let small = image_for("ada@example.com", "Ada", 19).expect("here");
        let big = image_for("ada@example.com", "Ada", 38).expect("here");
        assert_eq!(small.size(0), size(DevicePixels(19), DevicePixels(19)));
        assert_eq!(big.size(0), size(DevicePixels(38), DevicePixels(38)));
        assert!(Arc::ptr_eq(&small, &image_for("ada@example.com", "Ada", 19).expect("here")), "made once");
        assert!(Arc::ptr_eq(&big, &image_for("ada@example.com", "Ada", 38).expect("here")), "made once");
        assert_eq!(sides("ada@example.com"), [19, 38]);
        // RenderImage is BGRA; a flat picture stays its colour.
        assert_eq!(&small.as_bytes(0).expect("a frame")[..4], [199, 99, 9, 255]);
    }

    #[test]
    fn the_cache_counts_each_size_drawn_and_the_least_recently_drawn_goes() {
        put("ada@example.com", image::RgbaImage::new(200, 200));
        image_for("ada@example.com", "Ada", 19);
        image_for("ada@example.com", "Ada", 38);
        for n in 0..CACHE_ENTRIES - 2 {
            put(&format!("p{n}@example.com"), image::RgbaImage::new(1, 1));
            image_for(&format!("p{n}@example.com"), "P", 20);
        }
        assert_eq!(entries(), CACHE_ENTRIES, "Ada's two sizes count as two");
        image_for("ada@example.com", "Ada", 19);
        image_for("ada@example.com", "Ada", 57);
        assert_eq!(entries(), CACHE_ENTRIES);
        assert_eq!(sides("ada@example.com"), [19, 57], "her 38 was the least recently drawn");
        assert_eq!(RETIRED.with_borrow(|r| r.len()), 1, "and is let go of by the window's atlas");
        image_for("p0@example.com", "P", 20);
        put("new@example.com", image::RgbaImage::new(1, 1));
        assert!(sides("p1@example.com").is_empty(), "with its one size gone, the picture's asked again");
        assert!(image_for("p1@example.com", "P", 20).is_none());
    }

    #[test]
    fn a_transparent_edges_hidden_colour_doesnt_bleed_in() {
        // Opaque red beside fully transparent green: filtered straight, the edge would turn olive.
        let picture = image::RgbaImage::from_fn(200, 200, |x, _| {
            if x < 100 { image::Rgba([255, 0, 0, 255]) } else { image::Rgba([0, 255, 0, 0]) }
        });
        let small = resample(&picture, 19);
        assert_eq!(small.dimensions(), (19, 19));
        for p in small.pixels().filter(|p| p.0[3] > 0) {
            assert!(p.0[1] <= 1, "no green in {p:?}");
        }
        assert!(small.pixels().any(|p| p.0[3] > 0 && p.0[3] < 255), "an edge between");
    }

    #[test]
    fn a_wide_picture_is_cropped_square_from_its_middle() {
        let picture = image::RgbaImage::from_fn(300, 100, |x, _| {
            if (100..200).contains(&x) { image::Rgba([0, 0, 255, 255]) } else { image::Rgba([255, 0, 0, 255]) }
        });
        assert!(resample(&picture, 20).pixels().all(|p| p.0 == [0, 0, 255, 255]));
    }

    #[test]
    fn a_big_picture_is_shrunk_as_its_decoded_and_a_frames_resample_takes_little() {
        use base64::Engine;
        let picture = |side: u32| {
            image::RgbaImage::from_fn(side, side, |x, y| image::Rgba([(x % 256) as u8, (y % 256) as u8, 7, 255]))
        };
        let mut png = Vec::new();
        picture(460).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let decoded = decode(&base64::engine::general_purpose::STANDARD.encode(&png)).expect("decodes");
        assert_eq!(decoded.dimensions(), (MAX_SIDE, MAX_SIDE));
        let start = std::time::Instant::now();
        let small = resample(&decoded, 72);
        eprintln!("{MAX_SIDE} px to 72: {:?}", start.elapsed());
        assert_eq!(small.dimensions(), (72, 72));
    }

    #[test]
    fn no_picture_is_remembered_per_repository() {
        REPO.set(Some(1));
        MISSING.with_borrow_mut(|m| m.insert(("ada@example.com".into(), Some(1))));
        image_for("ada@example.com", "Ada", 20);
        assert!(waiting().is_empty(), "known to have none here");
        REPO.set(Some(2));
        image_for("ada@example.com", "Ada", 20);
        assert_eq!(waiting(), ["ada@example.com"], "another repository's forge may have one");
    }

    #[test]
    fn what_doesnt_decode_is_no_picture() {
        assert!(decode("not base64!").is_none());
        assert!(decode("aGVsbG8=").is_none());
    }
}
