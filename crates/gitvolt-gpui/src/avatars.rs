//! People's pictures (`ui/src/avatars`): asked of the core once per email, when a row or a panel first
//! shows it; initials until one arrives, and when there's none. Everything here stays on the UI thread.

use crate::app::GitVolt;
use gitvolt_core::api::Request;
use gpui::*;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

#[derive(Clone)]
enum Avatar {
    Loading,
    /// With when it was last drawn: the least recent goes past `CACHE_ENTRIES`.
    Image(Arc<RenderImage>, u64),
}

/// At most this many asked of the core at once (web: the avatar store's `Loader`).
const CONCURRENCY: usize = 4;
/// Past the limit, slots only a panel's or a card's may use: their people never wait behind the graph's rows already
/// asked (`URGENT_SLOTS`).
const URGENT_SLOTS: usize = 2;
/// Pictures kept; the least recently drawn is dropped beyond it, and asked again when it's back (`AVATAR_CACHE_ENTRIES`).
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
}

fn tick() -> u64 {
    TICK.set(TICK.get() + 1);
    TICK.get()
}

/// A picture arrived: kept, and the least recently drawn dropped past `CACHE_ENTRIES`.
fn keep(s: &mut HashMap<String, Avatar>, k: String, image: Arc<RenderImage>) {
    s.insert(k, Avatar::Image(image, tick()));
    let kept = s.values().filter(|a| matches!(a, Avatar::Image(..))).count();
    if kept > CACHE_ENTRIES
        && let Some(oldest) = s
            .iter()
            .filter_map(|(k, a)| match a {
                Avatar::Image(_, at) => Some((*at, k.clone())),
                Avatar::Loading => None,
            })
            .min()
            .map(|(_, k)| k)
    {
        s.remove(&oldest);
    }
}

fn key(email: &str) -> String {
    email.trim().to_lowercase()
}

fn picture(k: String, name: &str, row: bool, urgent: bool) -> Option<Arc<RenderImage>> {
    let repo = REPO.get();
    let found = STORE.with_borrow_mut(|s| match s.get_mut(&k) {
        Some(Avatar::Image(i, at)) => {
            *at = tick();
            Some(Some(i.clone()))
        }
        Some(Avatar::Loading) => Some(None),
        None => None,
    });
    match found {
        Some(Some(i)) => return Some(i),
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

/// The picture for `email`, if it's here; the first ask queues it.
pub(crate) fn image_for(email: &str, name: &str) -> Option<Arc<RenderImage>> {
    let k = key(email);
    if k.is_empty() {
        return None;
    }
    picture(k, name, false, true)
}

/// A neighbour commit's person, read ahead of its selection (`prefetchOne`): behind what's drawn, and kept in the
/// queue until it's asked.
pub(crate) fn prefetch(email: &str, name: &str) {
    let k = key(email);
    if !k.is_empty() {
        picture(k, name, false, false);
    }
}

/// A graph row's: as `image_for`, but dropped from the queue once the row is scrolled away (web: `requestVisible`).
pub(crate) fn image_for_row(email: &str, name: &str) -> Option<Arc<RenderImage>> {
    let k = key(email);
    if k.is_empty() {
        return None;
    }
    picture(k, name, true, false)
}

/// A forge user's or project owner's picture by the address the forge gave; asked of the core once. The core fetches it only from
/// an account's own host or its forge's avatar host, and not at all with the setting off.
pub(crate) fn image_for_url(url: &str) -> Option<Arc<RenderImage>> {
    picture(format!("url:{url}"), "", false, true)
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
    Some(reader.decode().ok()?.to_rgba8())
}

impl GitVolt {
    /// What the frame before asked for.
    /// `resetAvatars`: a setting changed what the core answers, so everyone's asked again.
    pub(crate) fn reset_avatars(&mut self, cx: &mut Context<Self>) {
        STORE.with_borrow_mut(|s| s.clear());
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
                        Some(rgba) => {
                            let i = Arc::new(crate::diff::image::render_image(rgba));
                            STORE.with_borrow_mut(|s| keep(s, email, i));
                        }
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
mod tests {
    use super::*;
    use std::prelude::v1::test;

    fn waiting() -> Vec<String> {
        QUEUE.with_borrow(|q| q.waiting.iter().cloned().collect())
    }

    #[test]
    fn an_email_is_asked_for_once_in_any_case() {
        assert!(image_for("  Ada@Example.com ", "Ada").is_none());
        assert!(image_for("ada@example.com", "Ada").is_none());
        assert_eq!(waiting().len(), 1);
        assert!(image_for("", "Nobody").is_none());
        assert_eq!(waiting().len(), 1);
    }

    #[test]
    fn four_at_a_time_and_a_row_scrolled_away_is_dropped() {
        for n in 0..6 {
            image_for_row(&format!("p{n}@example.com"), "P");
        }
        image_for("panel@example.com", "Panel");
        let (jobs, dropped) = QUEUE.with_borrow_mut(next_jobs);
        let asked: Vec<_> = jobs.iter().map(|j| j.key.as_str()).collect();
        assert_eq!(asked, ["panel@example.com", "p0@example.com", "p1@example.com", "p2@example.com"]);
        assert!(dropped.is_empty());
        // The next frame draws p4 alone: p3 and p5 were scrolled away, and wait no more.
        image_for_row("p4@example.com", "P");
        QUEUE.with_borrow_mut(|q| q.running = 3);
        let (jobs, dropped) = QUEUE.with_borrow_mut(next_jobs);
        assert_eq!(jobs.iter().map(|j| j.key.as_str()).collect::<Vec<_>>(), ["p4@example.com"]);
        assert_eq!(dropped, ["p3@example.com", "p5@example.com"]);
    }

    #[test]
    fn a_panels_picture_has_slots_past_the_rows_and_a_prefetch_waits_behind_them() {
        for n in 0..3 {
            image_for_row(&format!("p{n}@example.com"), "P");
        }
        prefetch("near@example.com", "Near");
        QUEUE.with_borrow_mut(|q| q.running = 4);
        image_for("panel@example.com", "Panel");
        let (jobs, _) = QUEUE.with_borrow_mut(next_jobs);
        assert_eq!(jobs.iter().map(|j| j.key.as_str()).collect::<Vec<_>>(), ["panel@example.com"]);
        QUEUE.with_borrow_mut(|q| q.running = 0);
        image_for_row("p0@example.com", "P");
        image_for_row("p1@example.com", "P");
        image_for_row("p2@example.com", "P");
        let (jobs, _) = QUEUE.with_borrow_mut(next_jobs);
        let asked: Vec<_> = jobs.iter().map(|j| j.key.as_str()).collect();
        assert_eq!(asked, ["p0@example.com", "p1@example.com", "p2@example.com", "near@example.com"]);
    }

    #[test]
    fn past_the_cap_the_least_recently_drawn_picture_goes() {
        let one = || Arc::new(crate::diff::image::render_image(image::RgbaImage::new(1, 1)));
        STORE.with_borrow_mut(|s| {
            for n in 0..CACHE_ENTRIES {
                keep(s, format!("p{n}@example.com"), one());
            }
        });
        assert!(image_for("p0@example.com", "P").is_some(), "drawn again: the most recent now");
        STORE.with_borrow_mut(|s| keep(s, "new@example.com".into(), one()));
        assert!(image_for("p0@example.com", "P").is_some());
        assert!(image_for("p1@example.com", "P").is_none(), "the least recent went, and is asked again");
        assert_eq!(waiting(), ["p1@example.com"]);
    }

    #[test]
    fn no_picture_is_remembered_per_repository() {
        REPO.set(Some(1));
        MISSING.with_borrow_mut(|m| m.insert(("ada@example.com".into(), Some(1))));
        image_for("ada@example.com", "Ada");
        assert!(waiting().is_empty(), "known to have none here");
        REPO.set(Some(2));
        image_for("ada@example.com", "Ada");
        assert_eq!(waiting(), ["ada@example.com"], "another repository's forge may have one");
    }

    #[test]
    fn what_doesnt_decode_is_no_picture() {
        assert!(decode("not base64!").is_none());
        assert!(decode("aGVsbG8=").is_none());
    }
}
