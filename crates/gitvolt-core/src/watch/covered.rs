//! The file watcher's macOS backend: FSEvents (through `notify`), given only the outermost
//! folders of the watch plan, the plan itself kept here to sort events by.
//!
//! FSEvents has no flat watch: each path it's given is watched recursively, and `notify`'s
//! backend emulates a flat one by matching every event against every path it was given, in a
//! loop. With a big repository's thousands of tracked folders that's milliseconds per event,
//! and FSEvents reports everything under the worktree (ignored build output, `node_modules`, a
//! busy agent's scratch files, `.git/objects`), so its queue fell minutes behind. And each change
//! of the paths (a new untracked folder) restarted the stream "since now", dropping what was
//! still queued: a commit's ref write could be lost outright. Here the stream watches the few
//! outermost folders (the worktrees, the common dir), restarted only when those change (and
//! followed by a rescan, since a restart loses events), and an event is kept when the plan has
//! its folder (a lookup) or it's under a recursive one.
//!
//! The plan's folders are spelled as the index spells them, which on a case-insensitive volume
//! may differ in case from the disk (a case-only rename in a `core.ignorecase` repository), and
//! FSEvents reports the disk's (decomposed, too, where Finder made the folder): on macOS, events
//! are matched composed and without case. On a case-sensitive
//! volume that only keeps a few events for a folder differing in case alone, which status then
//! finds unchanged.

use notify::event::{EventKind, Flag};
use notify::{Config, Error, Event, EventHandler, PathsMut, RecursiveMode, Result, Watcher, WatcherKind};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

/// `path` composed (NFC) and lowercased: git spells paths composed (`core.precomposeunicode`),
/// a folder made in Finder may be decomposed (NFD) on disk, and FSEvents reports the disk's.
fn folded(path: &Path) -> PathBuf {
    use unicode_normalization::UnicodeNormalization;
    PathBuf::from(path.to_string_lossy().nfc().collect::<String>().to_lowercase())
}

/// The folders asked for, as `notify`'s flat and recursive watches mean them.
#[derive(Debug, Default)]
struct Plan {
    /// As asked: what the stream's folders come from.
    flat: BTreeSet<PathBuf>,
    recursive: BTreeSet<PathBuf>,
    /// The same as events are matched against (`key`), each with how many asked folders it
    /// stands for (two may differ in case alone).
    flat_keys: BTreeMap<PathBuf, usize>,
    recursive_keys: BTreeMap<PathBuf, usize>,
    /// Match without case (macOS).
    fold: bool,
}

impl Plan {
    fn key<'a>(&self, path: &'a Path) -> Cow<'a, Path> {
        if self.fold { Cow::Owned(folded(path)) } else { Cow::Borrowed(path) }
    }

    fn insert(&mut self, path: &Path, mode: RecursiveMode) {
        let (asked, keys) = match mode {
            RecursiveMode::Recursive => (&mut self.recursive, &mut self.recursive_keys),
            RecursiveMode::NonRecursive => (&mut self.flat, &mut self.flat_keys),
        };
        if asked.insert(path.to_path_buf()) {
            let key = if self.fold { folded(path) } else { path.to_path_buf() };
            *keys.entry(key).or_default() += 1;
        }
    }

    fn remove(&mut self, path: &Path) -> bool {
        let key = self.key(path).into_owned();
        let mut removed = false;
        for (asked, keys) in [(&mut self.flat, &mut self.flat_keys), (&mut self.recursive, &mut self.recursive_keys)] {
            if asked.remove(path) {
                removed = true;
                if let Some(n) = keys.get_mut(&key) {
                    *n -= 1;
                    if *n == 0 {
                        keys.remove(&key);
                    }
                }
            }
        }
        removed
    }

    /// A change to `path` is one a watch of the plan reports: in a flat-watched folder (or that
    /// folder itself), or anywhere under a recursive one.
    fn wants(&self, path: &Path) -> bool {
        let key = self.key(path);
        self.flat_keys.contains_key(&*key)
            || key.parent().is_some_and(|d| self.flat_keys.contains_key(d))
            || self.recursive_keys.keys().any(|r| key.starts_with(r))
    }

    /// A rescan (`MustScanSubDirs`) of `path` matters if a planned folder is there, under it,
    /// or its parent: one deep in ignored build output doesn't. Dropped events (the kernel's
    /// or this process's queue overflowed) say nothing about where, and always matter.
    fn wants_rescan(&self, ev: &Event) -> bool {
        if ev.info().is_some_and(|i| i.contains("dropped")) || ev.paths.is_empty() {
            return true;
        }
        let under = |keys: &BTreeMap<PathBuf, usize>, key: &Path| {
            keys.range::<Path, _>((Bound::Included(key), Bound::Unbounded))
                .next()
                .is_some_and(|(p, _)| p.starts_with(key))
        };
        ev.paths.iter().any(|p| {
            let key = self.key(p);
            self.wants(p) || under(&self.flat_keys, &key) || under(&self.recursive_keys, &key)
        })
    }

    fn wants_event(&self, ev: &Event) -> bool {
        if ev.need_rescan() { self.wants_rescan(ev) } else { ev.paths.iter().any(|p| self.wants(p)) }
    }

    /// The folders no other one asked for is above: every planned folder is one of them or
    /// under one. (`Path`'s order sorts a folder's subfolders right after it.)
    fn outermost(&self) -> BTreeSet<PathBuf> {
        let mut all: Vec<&PathBuf> = self.flat.iter().chain(&self.recursive).collect();
        all.sort();
        let mut out: BTreeSet<PathBuf> = BTreeSet::new();
        let mut last: Option<&PathBuf> = None;
        for p in all {
            if last.is_some_and(|l| p.starts_with(l)) {
                continue;
            }
            out.insert(p.clone());
            last = Some(p);
        }
        out
    }
}

pub struct Covered<W: Watcher> {
    inner: W,
    plan: Arc<RwLock<Plan>>,
    handler: Arc<Mutex<dyn EventHandler>>,
    /// The plan's outermost folders as of the last commit: what `inner` was asked to watch.
    wanted: BTreeSet<PathBuf>,
    /// What `inner` watches (recursively): `wanted`, less any it couldn't (gone meanwhile).
    roots: BTreeSet<PathBuf>,
}

impl<W: Watcher> Covered<W> {
    /// Brings `inner`'s watches in line with the plan's outermost folders: one restart of its
    /// stream, and only if they changed. A restart (after the first start) loses what was
    /// queued, so a rescan follows it.
    fn apply(&mut self) -> Result<()> {
        let next = self.plan.read().expect("plan poisoned").outermost();
        if next == self.wanted {
            return Ok(());
        }
        let restart = !self.wanted.is_empty();
        self.wanted = next.clone();
        let mut res = Ok(());
        let mut paths = self.inner.paths_mut();
        for p in self.roots.difference(&next) {
            let _ = paths.remove(p);
        }
        let mut roots: BTreeSet<PathBuf> = self.roots.intersection(&next).cloned().collect();
        for p in next.difference(&self.roots) {
            match paths.add(p, RecursiveMode::Recursive) {
                Ok(()) => {
                    roots.insert(p.clone());
                }
                Err(e) => res = Err(e),
            }
        }
        paths.commit()?;
        tracing::debug!(
            "FSEvents stream restarted on {} folders: {}",
            roots.len(),
            roots.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ")
        );
        self.roots = roots;
        if restart {
            let lost = Event::new(EventKind::Other).set_flag(Flag::Rescan).set_info("rescan: stream restarted");
            self.handler.lock().expect("handler poisoned").handle_event(Ok(lost));
        }
        res
    }
}

struct Batch<'a, W: Watcher>(&'a mut Covered<W>);

impl<W: Watcher> PathsMut for Batch<'_, W> {
    fn add(&mut self, path: &Path, mode: RecursiveMode) -> Result<()> {
        if !path.is_dir() {
            return Err(Error::path_not_found().add_path(path.to_path_buf()));
        }
        self.0.plan.write().expect("plan poisoned").insert(path, mode);
        Ok(())
    }

    fn remove(&mut self, path: &Path) -> Result<()> {
        if self.0.plan.write().expect("plan poisoned").remove(path) {
            Ok(())
        } else {
            Err(Error::watch_not_found().add_path(path.to_path_buf()))
        }
    }

    fn commit(self: Box<Self>) -> Result<()> {
        self.0.apply()
    }
}

impl<W: Watcher> Watcher for Covered<W> {
    fn new<F: EventHandler>(handler: F, config: Config) -> Result<Self> {
        let plan = Arc::new(RwLock::new(Plan { fold: cfg!(target_os = "macos"), ..Plan::default() }));
        let handler: Arc<Mutex<dyn EventHandler>> = Arc::new(Mutex::new(handler));
        let (sorting, passing) = (plan.clone(), handler.clone());
        let inner = W::new(
            move |res: Result<Event>| {
                if let Ok(ev) = &res
                    && !sorting.read().expect("plan poisoned").wants_event(ev)
                {
                    return;
                }
                passing.lock().expect("handler poisoned").handle_event(res);
            },
            config,
        )?;
        Ok(Self { inner, plan, handler, wanted: BTreeSet::new(), roots: BTreeSet::new() })
    }

    fn watch(&mut self, path: &Path, mode: RecursiveMode) -> Result<()> {
        let mut batch = self.paths_mut();
        batch.add(path, mode)?;
        batch.commit()
    }

    fn unwatch(&mut self, path: &Path) -> Result<()> {
        let mut batch = self.paths_mut();
        batch.remove(path)?;
        batch.commit()
    }

    fn paths_mut<'me>(&'me mut self) -> Box<dyn PathsMut + 'me> {
        Box::new(Batch(self))
    }

    fn kind() -> WatcherKind {
        W::kind()
    }
}

#[cfg(test)]
mod tests;
