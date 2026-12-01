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
        self.flat_keys.contains_key(&*key) || key.parent().is_some_and(|d| self.flat_keys.contains_key(d)) || self.recursive_keys.keys().any(|r| key.starts_with(r))
    }

    /// A rescan (`MustScanSubDirs`) of `path` matters if a planned folder is there, under it,
    /// or its parent: one deep in ignored build output doesn't. Dropped events (the kernel's
    /// or this process's queue overflowed) say nothing about where, and always matter.
    fn wants_rescan(&self, ev: &Event) -> bool {
        if ev.info().is_some_and(|i| i.contains("dropped")) || ev.paths.is_empty() {
            return true;
        }
        let under = |keys: &BTreeMap<PathBuf, usize>, key: &Path| keys.range::<Path, _>((Bound::Included(key), Bound::Unbounded)).next().is_some_and(|(p, _)| p.starts_with(key));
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
        tracing::debug!("FSEvents stream restarted on {} folders: {}", roots.len(), roots.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", "));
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
        if self.0.plan.write().expect("plan poisoned").remove(path) { Ok(()) } else { Err(Error::watch_not_found().add_path(path.to_path_buf())) }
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
mod tests {
    use super::*;
    use notify::event::{CreateKind, EventKind, ModifyKind, RenameMode};
    use std::sync::Mutex;

    /// Stands in for `notify`'s FSEvents watcher: records each restart (a committed batch) with
    /// what it then watches, and lets a test send events through the handler.
    struct Fake {
        handler: Box<dyn EventHandler>,
        watched: BTreeSet<PathBuf>,
        restarts: Arc<Mutex<Vec<BTreeSet<PathBuf>>>>,
    }

    struct FakeBatch<'a>(&'a mut Fake);

    impl PathsMut for FakeBatch<'_> {
        fn add(&mut self, path: &Path, mode: RecursiveMode) -> Result<()> {
            assert_eq!(mode, RecursiveMode::Recursive, "FSEvents is given recursive watches only");
            if !path.exists() {
                return Err(Error::path_not_found());
            }
            self.0.watched.insert(path.to_path_buf());
            Ok(())
        }
        fn remove(&mut self, path: &Path) -> Result<()> {
            self.0.watched.remove(path);
            Ok(())
        }
        fn commit(self: Box<Self>) -> Result<()> {
            self.0.restarts.lock().unwrap().push(self.0.watched.clone());
            Ok(())
        }
    }

    impl Watcher for Fake {
        fn new<F: EventHandler>(handler: F, _config: Config) -> Result<Self> {
            Ok(Self { handler: Box::new(handler), watched: BTreeSet::new(), restarts: Default::default() })
        }
        fn watch(&mut self, _: &Path, _: RecursiveMode) -> Result<()> {
            unreachable!("batched")
        }
        fn unwatch(&mut self, _: &Path) -> Result<()> {
            unreachable!("batched")
        }
        fn paths_mut<'me>(&'me mut self) -> Box<dyn PathsMut + 'me> {
            Box::new(FakeBatch(self))
        }
        fn kind() -> WatcherKind {
            WatcherKind::Fsevent
        }
    }

    fn sync(w: &mut Covered<Fake>, add: &[(&Path, RecursiveMode)], remove: &[&Path]) {
        let mut b = w.paths_mut();
        for p in remove {
            b.remove(p).unwrap();
        }
        for (p, mode) in add {
            b.add(p, *mode).unwrap();
        }
        b.commit().unwrap();
    }

    fn dirs(root: &Path, rel: &[&str]) -> Vec<PathBuf> {
        rel.iter()
            .map(|r| {
                let d = root.join(r);
                std::fs::create_dir_all(&d).unwrap();
                d
            })
            .collect()
    }

    /// Thousands of flat folders become one recursive watch of the worktree, and new or gone
    /// untracked folders under it never restart the stream (a restart drops queued events).
    #[test]
    fn the_stream_watches_the_outermost_folders_and_restarts_only_when_they_change() {
        let tmp = tempfile::tempdir().unwrap();
        let (root, linked) = (tmp.path().join("repo"), tmp.path().join("linked"));
        let flat = RecursiveMode::NonRecursive;
        let tracked: Vec<String> = (0..2000).map(|i| format!("pkg{}/src{}", i / 50, i % 50)).collect();
        let tracked = dirs(&root, &tracked.iter().map(String::as_str).collect::<Vec<_>>());
        let [git, refs, scratch] = dirs(&root, &[".git", ".git/refs", "pkg3/scratch"]).try_into().unwrap();
        let mut w: Covered<Fake> = Covered::new(|_: Result<Event>| {}, Config::default()).unwrap();
        let restarts = w.inner.restarts.clone();
        let mut add: Vec<(&Path, RecursiveMode)> = vec![(&root, flat), (&git, flat), (&refs, RecursiveMode::Recursive)];
        add.extend(tracked.iter().map(|d| (d.as_path(), flat)));
        sync(&mut w, &add, &[]);
        assert_eq!(*restarts.lock().unwrap(), vec![BTreeSet::from([root.clone()])]);

        sync(&mut w, &[(&scratch, flat)], &[]);
        sync(&mut w, &[], &[&scratch, &tracked[7]]);
        assert_eq!(restarts.lock().unwrap().len(), 1, "folders under the worktree change nothing");

        std::fs::create_dir_all(&linked).unwrap();
        sync(&mut w, &[(&linked, flat)], &[]);
        assert_eq!(restarts.lock().unwrap().last(), Some(&BTreeSet::from([linked.clone(), root.clone()])), "a new worktree is watched");
        sync(&mut w, &[], &[&linked]);
        assert_eq!(restarts.lock().unwrap().last(), Some(&BTreeSet::from([root.clone()])));
        assert!(matches!(w.paths_mut().add(&root.join("missing"), flat), Err(Error { kind: notify::ErrorKind::PathNotFound, .. })));
    }

    /// An event is kept when a flat watch of the plan would report it (in a planned folder, or
    /// that folder itself) or it's under a recursive one; lost events always are.
    #[test]
    fn events_are_kept_as_the_plans_watches_would_report_them() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let [src, git, refs] = dirs(&root, &["src", ".git", ".git/refs"]).try_into().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let got = seen.clone();
        let mut w: Covered<Fake> = Covered::new(move |res: Result<Event>| got.lock().unwrap().push(res.unwrap()), Config::default()).unwrap();
        let flat = RecursiveMode::NonRecursive;
        sync(&mut w, &[(&root, flat), (&src, flat), (&git, flat), (&refs, RecursiveMode::Recursive)], &[]);
        let fire = |w: &mut Covered<Fake>, ev: Event| w.inner.handler.handle_event(Ok(ev));
        let at = |p: PathBuf| Event::new(EventKind::Create(CreateKind::File)).add_path(p);
        for p in [src.join("a.rs"), root.join("README.md"), src.clone(), git.join("HEAD"), refs.join("heads/main"), refs.join("remotes/origin/main")] {
            fire(&mut w, at(p));
        }
        for p in [root.join("node_modules/pkg/index.js"), root.join("target/debug/out.o"), git.join("objects/ab/cdef"), git.join("logs/HEAD")] {
            fire(&mut w, at(p));
        }
        fire(&mut w, Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::Any))).add_path(root.join("ignored/x")).add_path(src.join("moved.rs")));
        fire(&mut w, Event::new(EventKind::Other).set_flag(notify::event::Flag::Rescan).add_path(root.join("target")));
        let seen = seen.lock().unwrap();
        let paths: Vec<PathBuf> = seen.iter().filter(|e| !e.need_rescan()).map(|e| e.paths.last().unwrap().clone()).collect();
        assert_eq!(paths, vec![src.join("a.rs"), root.join("README.md"), src.clone(), git.join("HEAD"), refs.join("heads/main"), refs.join("remotes/origin/main"), src.join("moved.rs")]);
        assert_eq!(seen.iter().filter(|e| e.need_rescan()).count(), 1, "a rescan next to a planned folder");
    }

    fn rescan(p: PathBuf) -> Event {
        Event::new(EventKind::Other).set_flag(Flag::Rescan).add_path(p)
    }

    /// A rescan matters where a planned folder is (there, under it, or its parent), not deep in
    /// ignored build output, where an agent's churn would otherwise make each one a full rescan.
    /// Dropped events always matter.
    #[test]
    fn a_rescan_is_kept_only_where_the_plan_has_folders_or_events_were_dropped() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("repo");
        let [src, deep, git, refs] = dirs(&root, &["src", "src/a/b", ".git", ".git/refs"]).try_into().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let got = seen.clone();
        let mut w: Covered<Fake> = Covered::new(move |res: Result<Event>| got.lock().unwrap().push(res.unwrap()), Config::default()).unwrap();
        let flat = RecursiveMode::NonRecursive;
        sync(&mut w, &[(&root, flat), (&src, flat), (&deep, flat), (&git, flat), (&refs, RecursiveMode::Recursive)], &[]);
        let kept = |w: &mut Covered<Fake>, ev: Event| {
            let before = seen.lock().unwrap().len();
            w.inner.handler.handle_event(Ok(ev));
            seen.lock().unwrap().len() > before
        };
        for p in [root.join("target/debug/build/x"), root.join("node_modules/pkg/lib"), git.join("objects/ab"), src.join("ignored/deeper")] {
            assert!(!kept(&mut w, rescan(p.clone())), "{}", p.display());
        }
        for p in [src.clone(), src.join("a"), tmp.path().to_path_buf(), root.join("target"), refs.join("heads/feature"), git.clone()] {
            assert!(kept(&mut w, rescan(p.clone())), "{}", p.display());
        }
        assert!(kept(&mut w, rescan(root.join("target/debug")).set_info("rescan: user dropped")));
        assert!(kept(&mut w, rescan(root.join("node_modules/x")).set_info("rescan: kernel dropped")));
    }

    /// A folder spelled in the index with another case than on disk (a case-only rename in a
    /// `core.ignorecase` repository): matched without case where the volume is (macOS).
    #[test]
    fn a_folder_spelled_in_another_case_is_matched_without_case() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let [docs] = dirs(&root, &["Docs"]).try_into().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let got = seen.clone();
        let mut w: Covered<Fake> = Covered::new(move |res: Result<Event>| got.lock().unwrap().push(res.unwrap()), Config::default()).unwrap();
        w.plan.write().unwrap().fold = true;
        let flat = RecursiveMode::NonRecursive;
        // As git spells it: composed (NFC).
        let cafe = root.join("Caf\u{e9}");
        std::fs::create_dir_all(&cafe).unwrap();
        sync(&mut w, &[(&root, flat), (&docs, flat), (&cafe, flat)], &[]);
        // As the disk may: decomposed (NFD), in another case.
        w.inner.handler.handle_event(Ok(Event::new(EventKind::Create(CreateKind::File)).add_path(root.join("CAFE\u{301}/menu.txt"))));
        assert_eq!(seen.lock().unwrap().len(), 1, "a decomposed spelling");
        w.inner.handler.handle_event(Ok(Event::new(EventKind::Create(CreateKind::File)).add_path(root.join("docs/guide.md"))));
        w.inner.handler.handle_event(Ok(Event::new(EventKind::Create(CreateKind::File)).add_path(root.join("docs/sub/deep.md"))));
        assert_eq!(seen.lock().unwrap().len(), 2);
        sync(&mut w, &[], &[&docs]);
        w.inner.handler.handle_event(Ok(Event::new(EventKind::Create(CreateKind::File)).add_path(root.join("docs/guide.md"))));
        assert_eq!(seen.lock().unwrap().len(), 2, "unwatched again");
    }

    /// A top folder that couldn't be watched (deleted in between) doesn't restart the stream on
    /// every later sync; a restart that does happen is followed by a rescan (it lost events).
    #[test]
    fn a_folder_that_could_not_be_watched_restarts_nothing_and_a_restart_asks_for_a_rescan() {
        let tmp = tempfile::tempdir().unwrap();
        let (root, linked) = (tmp.path().join("repo"), tmp.path().join("linked"));
        let [src, scratch] = dirs(&root, &["src", "scratch"]).try_into().unwrap();
        std::fs::create_dir_all(&linked).unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let got = seen.clone();
        let mut w: Covered<Fake> = Covered::new(move |res: Result<Event>| got.lock().unwrap().push(res.unwrap()), Config::default()).unwrap();
        let restarts = w.inner.restarts.clone();
        let flat = RecursiveMode::NonRecursive;
        sync(&mut w, &[(&root, flat), (&src, flat)], &[]);
        assert!(seen.lock().unwrap().is_empty(), "the first start loses nothing");
        let mut b = w.paths_mut();
        b.add(&linked, flat).unwrap();
        std::fs::remove_dir(&linked).unwrap();
        assert!(b.commit().is_err());
        assert_eq!(restarts.lock().unwrap().len(), 2);
        assert_eq!(seen.lock().unwrap().iter().filter(|e| e.need_rescan()).count(), 1, "the restart's rescan");
        sync(&mut w, &[(&scratch, flat)], &[]);
        sync(&mut w, &[], &[&scratch]);
        assert_eq!(restarts.lock().unwrap().len(), 2, "no restart per sync for the folder that's gone");
        assert_eq!(seen.lock().unwrap().len(), 1);
    }
}
