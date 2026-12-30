use super::*;
use notify::event::{CreateKind, EventKind, Flag, ModifyKind, RenameMode};
use std::sync::Mutex;

/// Stands in for `notify`'s FSEvents watcher, one stream: what it watches, and a test sends events
/// through its handler. It starts once: a second batch would restart it.
struct Fake {
    handler: Box<dyn EventHandler>,
    watched: BTreeSet<PathBuf>,
    started: bool,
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
    fn remove(&mut self, _: &Path) -> Result<()> {
        unreachable!("a stream's folders stay as it started")
    }
    fn commit(self: Box<Self>) -> Result<()> {
        assert!(!self.0.started, "a restart loses what's queued");
        self.0.started = true;
        Ok(())
    }
}

impl Watcher for Fake {
    fn new<F: EventHandler>(handler: F, _config: Config) -> Result<Self> {
        Ok(Self { handler: Box::new(handler), watched: BTreeSet::new(), started: false })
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

/// What each running stream watches, oldest first.
fn streams(w: &Covered<Fake>) -> Vec<BTreeSet<PathBuf>> {
    w.streams.iter().map(|s| s.inner.watched.clone()).collect()
}

/// An event of the oldest stream's.
fn fire(w: &mut Covered<Fake>, ev: Event) {
    w.streams[0].inner.handler.handle_event(Ok(ev));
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

/// Thousands of flat folders become one recursive watch of the worktree, new or gone untracked
/// folders under it change nothing, and a worktree added later gets a stream of its own, ended
/// with it: the first one goes on, and loses nothing.
#[test]
fn a_stream_watches_the_outermost_folders_and_later_ones_get_their_own() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, linked) = (tmp.path().join("repo"), tmp.path().join("linked"));
    let flat = RecursiveMode::NonRecursive;
    let tracked: Vec<String> = (0..2000).map(|i| format!("pkg{}/src{}", i / 50, i % 50)).collect();
    let tracked = dirs(&root, &tracked.iter().map(String::as_str).collect::<Vec<_>>());
    let [git, refs, scratch] = dirs(&root, &[".git", ".git/refs", "pkg3/scratch"]).try_into().unwrap();
    let mut w: Covered<Fake> = Covered::new(|_: Result<Event>| {}, Config::default()).unwrap();
    let mut add: Vec<(&Path, RecursiveMode)> = vec![(&root, flat), (&git, flat), (&refs, RecursiveMode::Recursive)];
    add.extend(tracked.iter().map(|d| (d.as_path(), flat)));
    sync(&mut w, &add, &[]);
    let first = BTreeSet::from([root.clone()]);
    assert_eq!(streams(&w), std::slice::from_ref(&first));

    sync(&mut w, &[(&scratch, flat)], &[]);
    sync(&mut w, &[], &[&scratch, &tracked[7]]);
    assert_eq!(streams(&w), std::slice::from_ref(&first), "folders under the worktree change nothing");

    std::fs::create_dir_all(&linked).unwrap();
    sync(&mut w, &[(&linked, flat)], &[]);
    assert_eq!(streams(&w), [first.clone(), BTreeSet::from([linked.clone()])], "a new worktree is watched");
    sync(&mut w, &[], &[&linked]);
    assert_eq!(streams(&w), std::slice::from_ref(&first));
    sync(&mut w, &[(&linked, flat)], &[]);
    assert_eq!(streams(&w), [first, BTreeSet::from([linked.clone()])], "and again once it's back");
    assert!(matches!(
        w.paths_mut().add(&root.join("missing"), flat),
        Err(Error { kind: notify::ErrorKind::PathNotFound, .. })
    ));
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
    let mut w: Covered<Fake> =
        Covered::new(move |res: Result<Event>| got.lock().unwrap().push(res.unwrap()), Config::default()).unwrap();
    let flat = RecursiveMode::NonRecursive;
    sync(&mut w, &[(&root, flat), (&src, flat), (&git, flat), (&refs, RecursiveMode::Recursive)], &[]);
    let at = |p: PathBuf| Event::new(EventKind::Create(CreateKind::File)).add_path(p);
    for p in [
        src.join("a.rs"),
        root.join("README.md"),
        src.clone(),
        git.join("HEAD"),
        refs.join("heads/main"),
        refs.join("remotes/origin/main"),
    ] {
        fire(&mut w, at(p));
    }
    for p in [
        root.join("node_modules/pkg/index.js"),
        root.join("target/debug/out.o"),
        git.join("objects/ab/cdef"),
        git.join("logs/HEAD"),
    ] {
        fire(&mut w, at(p));
    }
    fire(
        &mut w,
        Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::Any)))
            .add_path(root.join("ignored/x"))
            .add_path(src.join("moved.rs")),
    );
    fire(&mut w, Event::new(EventKind::Other).set_flag(Flag::Rescan).add_path(root.join("target")));
    let seen = seen.lock().unwrap();
    let paths: Vec<PathBuf> =
        seen.iter().filter(|e| !e.need_rescan()).map(|e| e.paths.last().unwrap().clone()).collect();
    assert_eq!(
        paths,
        vec![
            src.join("a.rs"),
            root.join("README.md"),
            src.clone(),
            git.join("HEAD"),
            refs.join("heads/main"),
            refs.join("remotes/origin/main"),
            src.join("moved.rs")
        ]
    );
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
    let mut w: Covered<Fake> =
        Covered::new(move |res: Result<Event>| got.lock().unwrap().push(res.unwrap()), Config::default()).unwrap();
    let flat = RecursiveMode::NonRecursive;
    sync(&mut w, &[(&root, flat), (&src, flat), (&deep, flat), (&git, flat), (&refs, RecursiveMode::Recursive)], &[]);
    let kept = |w: &mut Covered<Fake>, ev: Event| {
        let before = seen.lock().unwrap().len();
        fire(w, ev);
        seen.lock().unwrap().len() > before
    };
    for p in [
        root.join("target/debug/build/x"),
        root.join("node_modules/pkg/lib"),
        git.join("objects/ab"),
        src.join("ignored/deeper"),
    ] {
        assert!(!kept(&mut w, rescan(p.clone())), "{}", p.display());
    }
    for p in [
        src.clone(),
        src.join("a"),
        tmp.path().to_path_buf(),
        root.join("target"),
        refs.join("heads/feature"),
        git.clone(),
    ] {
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
    let mut w: Covered<Fake> =
        Covered::new(move |res: Result<Event>| got.lock().unwrap().push(res.unwrap()), Config::default()).unwrap();
    w.plan.write().unwrap().fold = true;
    let flat = RecursiveMode::NonRecursive;
    // As git spells it: composed (NFC).
    let cafe = root.join("Caf\u{e9}");
    std::fs::create_dir_all(&cafe).unwrap();
    sync(&mut w, &[(&root, flat), (&docs, flat), (&cafe, flat)], &[]);
    // As the disk may: decomposed (NFD), in another case.
    fire(&mut w, Event::new(EventKind::Create(CreateKind::File)).add_path(root.join("CAFE\u{301}/menu.txt")));
    assert_eq!(seen.lock().unwrap().len(), 1, "a decomposed spelling");
    fire(&mut w, Event::new(EventKind::Create(CreateKind::File)).add_path(root.join("docs/guide.md")));
    fire(&mut w, Event::new(EventKind::Create(CreateKind::File)).add_path(root.join("docs/sub/deep.md")));
    assert_eq!(seen.lock().unwrap().len(), 2);
    sync(&mut w, &[], &[&docs]);
    fire(&mut w, Event::new(EventKind::Create(CreateKind::File)).add_path(root.join("docs/guide.md")));
    assert_eq!(seen.lock().unwrap().len(), 2, "unwatched again");
}

/// A linked worktree open first, then the repository it's in: the stream of the folder above it
/// starts beside the first one, whose queue may hold changes from before.
#[test]
fn a_folder_above_a_watched_one_leaves_its_stream_running() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let [linked, git] = dirs(&repo, &["worktrees/side", ".git"]).try_into().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let got = seen.clone();
    let mut w: Covered<Fake> =
        Covered::new(move |res: Result<Event>| got.lock().unwrap().push(res.unwrap()), Config::default()).unwrap();
    let flat = RecursiveMode::NonRecursive;
    sync(&mut w, &[(&linked, flat), (&git, flat)], &[]);
    let first = BTreeSet::from([linked.clone(), git.clone()]);
    assert_eq!(streams(&w), std::slice::from_ref(&first));
    sync(&mut w, &[(&repo, flat)], &[]);
    assert_eq!(streams(&w), [first.clone(), BTreeSet::from([repo.clone()])]);
    assert!(seen.lock().unwrap().is_empty(), "nothing lost: no rescan");
    fire(&mut w, Event::new(EventKind::Create(CreateKind::File)).add_path(linked.join("queued.txt")));
    assert_eq!(seen.lock().unwrap().len(), 1);
    // One of a stream's folders gone: it runs for the other.
    sync(&mut w, &[], &[&linked]);
    assert_eq!(streams(&w).len(), 2);
    sync(&mut w, &[], &[&repo, &git]);
    assert!(streams(&w).is_empty());
}

/// A top folder that couldn't be watched (deleted in between) isn't tried again on every later
/// sync, and the others are watched.
#[test]
fn a_folder_that_could_not_be_watched_starts_nothing_more() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, linked) = (tmp.path().join("repo"), tmp.path().join("linked"));
    let [src, scratch] = dirs(&root, &["src", "scratch"]).try_into().unwrap();
    std::fs::create_dir_all(&linked).unwrap();
    let mut w: Covered<Fake> = Covered::new(|_: Result<Event>| {}, Config::default()).unwrap();
    let flat = RecursiveMode::NonRecursive;
    sync(&mut w, &[(&src, flat)], &[]);
    let mut b = w.paths_mut();
    b.add(&linked, flat).unwrap();
    b.add(&scratch, flat).unwrap();
    std::fs::remove_dir(&linked).unwrap();
    assert!(b.commit().is_err());
    let both = [BTreeSet::from([src.clone()]), BTreeSet::from([scratch.clone()])];
    assert_eq!(streams(&w), both);
    std::fs::create_dir_all(src.join("new")).unwrap();
    sync(&mut w, &[(&src.join("new"), flat)], &[]);
    assert_eq!(streams(&w), both, "the folder that's gone isn't tried again");
}
