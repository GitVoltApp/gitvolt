//! A video played in its pane by libmpv (`mpv/ffi.rs`), in a worker process of its own (`mpv/serve.rs`): there mpv
//! decodes, plays the sound and scales, and its software renderer draws each frame at the size the pane shows it into
//! memory the app maps too (`mpv/frames.rs`); the pane paints that as an image, so there's no GPU context to share with
//! GPUI's renderer. The app never loads libmpv. Here, three threads a video, each asleep until the worker or the pane
//! wakes it: one starts the worker and reads what it says, one writes what the pane asks, one watches for a worker
//! that's stopped answering. libmpv is mpv's library, as the system has it installed: nothing of mpv's is shipped
//! (docs/decisions/gpui-rewrite.md, "Sounds and videos"). Without one, or when the worker fails, crashes or hangs, a
//! video opens in the system's player, as before.

mod ffi;
mod frames;
mod serve;
mod wire;

pub(crate) use serve::run_if_worker;

use gpui::RenderImage;
use std::collections::BTreeMap;
use std::io::{BufReader, BufWriter, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use wire::{Ask, Tell};

/// The scheme mpv reads a video's bytes by (`mpv_stream_cb_add_ro`).
const PROTOCOL: &str = "gitvolt";

/// No config, scripts or input of mpv's own, no network, and nothing but the bytes given: no playlist, reference,
/// linked segment, nested URL or file beside it is followed.
const OPTIONS: &[(&str, &str)] = &[
    ("vo", "libmpv"),
    ("config", "no"),
    ("load-scripts", "no"),
    ("ytdl", "no"),
    ("osc", "no"),
    ("input-default-bindings", "no"),
    ("input-vo-keyboard", "no"),
    ("terminal", "no"),
    ("idle", "yes"),
    // The last frame stays at the end, as a `<video>`'s does.
    ("keep-open", "yes"),
    ("pause", "yes"),
    ("hwdec", "auto-copy"),
    ("audio-client-name", "GitVolt"),
    // The sound opens at the first Play: a video shown, not played, holds no output.
    ("aid", "no"),
    ("sid", "no"),
    ("demuxer", "lavf"),
    ("demuxer-lavf-o", "protocol_whitelist=gitvolt"),
    ("load-unsafe-playlists", "no"),
    ("access-references", "no"),
    ("ordered-chapters", "no"),
    ("sub-auto", "no"),
    ("audio-file-auto", "no"),
    ("cover-art-auto", "no"),
];

/// mpv's own scripts, which `load-scripts` leaves on: a libmpv built with Lua (most are) has them, and their names
/// change between versions.
const OPTIONAL: &[(&str, &str)] = &[
    ("load-stats-overlay", "no"),
    ("load-console", "no"),
    ("load-osd-console", "no"),
    ("load-auto-profiles", "no"),
    ("load-select", "no"),
    ("load-positioning", "no"),
    ("load-context-menu", "no"),
    ("load-commands", "no"),
];

const TIME_POS: u64 = 1;
const DURATION: u64 = 2;
const PAUSE: u64 = 3;
const EOF: u64 = 4;
const VOLUME: u64 = 5;
const MUTE: u64 = 6;
const SPEED: u64 = 7;
const WIDTH: u64 = 8;
const HEIGHT: u64 = 9;
const OBSERVED: [(u64, &str, ffi::Format); 9] = [
    (TIME_POS, "time-pos", ffi::Format::Double),
    (DURATION, "duration", ffi::Format::Double),
    (PAUSE, "pause", ffi::Format::Flag),
    (EOF, "eof-reached", ffi::Format::Flag),
    (VOLUME, "volume", ffi::Format::Double),
    (MUTE, "mute", ffi::Format::Flag),
    (SPEED, "speed", ffi::Format::Double),
    // The picture's size with its aspect applied, as a `<video>`'s intrinsic size.
    (WIDTH, "dwidth", ffi::Format::Int),
    (HEIGHT, "dheight", ffi::Format::Int),
];

/// Where an installed libmpv is looked for, in order: the loader's own search (by name), then where it's installed
/// but not searched. macOS: Homebrew's folders, which an app started from the Dock isn't given. Windows: each folder on
/// `path` that has it, by its full path (so the DLLs it needs are taken from beside it, as mpv's Windows builds come);
/// `path` is the PATH saved now too, so a folder added since the app started counts. `is_file` says whether a file's
/// there.
pub(super) fn library_paths(os: &str, path: Option<&str>, is_file: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
    match os {
        "macos" => ["libmpv.2.dylib", "libmpv.dylib"]
            .into_iter()
            .map(PathBuf::from)
            .chain(
                ["/opt/homebrew/lib", "/usr/local/lib"]
                    .into_iter()
                    .flat_map(|d| ["libmpv.2.dylib", "libmpv.dylib"].map(|n| Path::new(d).join(n))),
            )
            .collect(),
        "windows" => {
            let names = ["libmpv-2.dll", "mpv-2.dll"];
            let mut dirs: Vec<&str> = Vec::new();
            for d in path.into_iter().flat_map(|p| p.split(';')).map(|d| d.trim_end_matches(['\\', '/'])) {
                if !d.is_empty() && !dirs.iter().any(|seen| seen.eq_ignore_ascii_case(d)) {
                    dirs.push(d);
                }
            }
            let found = dirs.into_iter().flat_map(|d| names.map(|n| Path::new(d).join(n))).filter(|p| is_file(p));
            names.into_iter().map(PathBuf::from).chain(found).collect()
        }
        _ => ["libmpv.so.2", "libmpv.so"].into_iter().map(PathBuf::from).collect(),
    }
}

/// How long a worker may take before it's taken as hung, killed, and its video offered to the system's player: to load
/// the video, to take a command or draw at a new size, and, while it plays, between two messages (its time moves on
/// many times a second).
#[derive(Debug, Clone, Copy)]
struct Patience {
    load: Duration,
    reply: Duration,
    playing: Duration,
}

const PATIENCE: Patience =
    Patience { load: Duration::from_secs(20), reply: Duration::from_secs(10), playing: Duration::from_secs(10) };

/// How often libmpv, not found, may be looked for again unasked (`look`, `recheck`).
const RECHECK: Duration = Duration::from_secs(3);

/// Whether libmpv is here, as a worker last said. Found, it's kept for the run; not found, it's remembered, and asked
/// again only while someone's trying to watch a video (one about to show, the window coming to the front with the
/// advice on screen, its Check again), so installing it makes videos play without a restart and an app with no video
/// on screen never looks.
#[derive(Default)]
struct Lookup {
    found: Option<bool>,
    asked: Option<Instant>,
}

impl Lookup {
    fn get(&mut self, now: Instant, probe: impl FnOnce() -> bool) -> bool {
        if let Some(found) = self.found {
            return found;
        }
        self.asked = Some(now);
        *self.found.insert(probe())
    }

    /// For a video about to show: looked for the first time, or again if it wasn't found a while ago.
    fn look(&mut self, now: Instant, probe: impl FnOnce() -> bool) -> bool {
        if self.found.is_none() { self.get(now, probe) } else { self.recheck(now, probe) }
    }

    /// Looked for and not found, a while ago: looked for again. Whether it's here now.
    fn recheck(&mut self, now: Instant, probe: impl FnOnce() -> bool) -> bool {
        match self.found {
            Some(true) => true,
            Some(false) if self.asked.is_none_or(|t| now.duration_since(t) >= RECHECK) => {
                self.found = None;
                self.get(now, probe)
            }
            _ => false,
        }
    }
}

static LIBRARY: Mutex<Lookup> = Mutex::new(Lookup { found: None, asked: None });
/// `found`, without `LIBRARY`'s lock, which a probe holds while a worker starts: a frame never waits on one.
static FOUND: AtomicBool = AtomicBool::new(false);

fn lookup(f: impl FnOnce(&mut Lookup) -> bool) -> bool {
    let here = LIBRARY.lock().is_ok_and(|mut l| f(&mut l));
    if here {
        FOUND.store(true, Ordering::Relaxed);
    }
    here
}

fn ask_worker() -> bool {
    worker_command().is_ok_and(|c| probe(c, PATIENCE.load))
}

/// Whether libmpv is here, for a video about to show: a worker's asked the first time (the app itself never loads it),
/// and again if it wasn't found a few seconds ago or more. Blocks while one is asked: not on the UI thread.
pub(crate) fn look() -> bool {
    lookup(|l| l.look(Instant::now(), ask_worker))
}

/// The advice's Check again: a worker's asked now. Blocks: not on the UI thread.
pub(crate) fn recheck_now() -> bool {
    lookup(|l| {
        if l.found == Some(false) {
            l.found = None;
        }
        l.get(Instant::now(), ask_worker)
    })
}

/// libmpv was looked for and found.
pub(crate) fn found() -> bool {
    FOUND.load(Ordering::Relaxed)
}

/// The window came to the front with the advice on screen: a worker's asked again, at most every few seconds. Whether
/// it's here now. Blocks while one is asked: not on the UI thread.
pub(crate) fn recheck() -> bool {
    lookup(|l| l.recheck(Instant::now(), ask_worker))
}

/// A worker that only says whether libmpv loads, then is ended.
fn probe(mut command: Command, patience: Duration) -> bool {
    let Ok(mut child) = command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn() else {
        return false;
    };
    let stdout = child.stdout.take();
    let child = Arc::new(Mutex::new(child));
    let (done, wait) = channel::<()>();
    let watchdog = {
        let child = child.clone();
        std::thread::spawn(move || {
            if wait.recv_timeout(patience).is_err()
                && let Ok(mut c) = child.lock()
            {
                c.kill().ok();
            }
        })
    };
    let found = stdout.is_some_and(|out| {
        let mut r = BufReader::new(out);
        wire::find_magic(&mut r) && wire::next_tell(&mut r) == Some(Tell::Library(true))
    });
    done.send(()).ok();
    watchdog.join().ok();
    if let Ok(mut c) = child.lock() {
        c.kill().ok();
        c.wait().ok();
    }
    found
}

#[cfg(not(test))]
fn worker_command() -> std::io::Result<Command> {
    crate::worker::command(serve::ARG)
}

/// Tests: the test binary is the worker, by a test of its own (`the_worker_in_a_child`).
#[cfg(test)]
fn worker_command() -> std::io::Result<Command> {
    let mut command = Command::new(std::env::current_exe()?);
    command
        .args(["--exact", "media::mpv::tests::the_worker_in_a_child", "--nocapture"])
        .env("GITVOLT_TEST_VIDEO_WORKER", "1");
    Ok(command)
}

/// Whether a video plays in its pane: libmpv is here and the video didn't fail to load. Otherwise the pane offers the
/// system's player.
pub(super) fn plays_here(library: bool, failed: bool) -> bool {
    library && !failed
}

/// What the pane shows of a video.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct VideoState {
    pub(crate) loaded: bool,
    /// Why it can't play here.
    pub(crate) failed: Option<String>,
    pub(crate) pos: f64,
    pub(crate) duration: Option<f64>,
    pub(crate) paused: bool,
    pub(crate) ended: bool,
    /// The volume as a `<video>`'s, 0 to 1.
    pub(crate) level: f32,
    pub(crate) muted: bool,
    pub(crate) speed: f32,
    /// Its picture's size, aspect applied.
    pub(crate) size: Option<(u32, u32)>,
    /// Played once: its controls stay, as the web's `VideoPlayer`'s.
    pub(crate) played: bool,
}

impl Default for VideoState {
    fn default() -> Self {
        Self {
            loaded: false,
            failed: None,
            pos: 0.,
            duration: None,
            paused: true,
            ended: false,
            level: 1.,
            muted: false,
            speed: 1.,
            size: None,
            played: false,
        }
    }
}

/// An observed property's new value, into the state; whether it changed.
fn apply(state: &mut VideoState, id: u64, value: ffi::Value) -> bool {
    use ffi::Value::{Double, Flag, Int};
    let was = state.clone();
    match (id, value) {
        (TIME_POS, Double(v)) => state.pos = v.max(0.),
        (TIME_POS, _) => state.pos = 0.,
        (DURATION, Double(v)) => state.duration = (v.is_finite() && v > 0.).then_some(v),
        (DURATION, _) => state.duration = None,
        (PAUSE, Flag(v)) => state.paused = v,
        (EOF, Flag(v)) => state.ended = v,
        (VOLUME, Double(v)) => state.level = level_of(v),
        (MUTE, Flag(v)) => state.muted = v,
        (SPEED, Double(v)) => state.speed = v as f32,
        (WIDTH, Int(w)) => state.size = Some((w.max(0) as u32, state.size.map_or(0, |s| s.1))),
        (HEIGHT, Int(h)) => state.size = Some((state.size.map_or(0, |s| s.0), h.max(0) as u32)),
        _ => {}
    }
    *state != was
}

/// mpv's volume for a `<video>`'s level: mpv's gain is the cube of its volume, a `<video>`'s is its level.
pub(super) fn mpv_volume(level: f32) -> f64 {
    f64::from(level.clamp(0., 1.)).cbrt() * 100.
}

pub(super) fn level_of(volume: f64) -> f32 {
    (volume / 100.).clamp(0., 1.).powi(3) as f32
}

/// How far in, 0 to 1.
pub(super) fn fraction(pos: f64, duration: Option<f64>) -> f32 {
    duration.filter(|d| *d > 0.).map_or(0., |d| (pos / d).clamp(0., 1.) as f32)
}

/// Where a press at `frac` along the bar goes.
pub(super) fn seek_to(frac: f32, duration: Option<f64>) -> Option<f64> {
    duration.filter(|d| d.is_finite() && *d > 0.).map(|d| f64::from(frac.clamp(0., 1.)) * d)
}

/// A player's time, `m:ss` (`h:mm:ss` past an hour).
pub(super) fn clock(secs: f64) -> String {
    crate::audio::clock(std::time::Duration::from_secs_f64(if secs.is_finite() { secs.max(0.) } else { 0. }))
}

/// The video's box: its own size, made smaller (never larger) to fit `room`, as `max-width` and `max-height` do.
pub(crate) fn fit(natural: (u32, u32), room: (f32, f32)) -> (f32, f32) {
    let (w, h) = (natural.0 as f32, natural.1 as f32);
    if w <= 0. || h <= 0. {
        return (0., 0.);
    }
    let scale = (room.0.max(0.) / w).min(room.1.max(0.) / h).min(1.);
    (w * scale, h * scale)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Cmd {
    Play,
    Pause,
    Seek(f64),
    Level(f32),
    Mute(bool),
    Speed(f32),
}

/// What the app waits for from its worker, and until when.
#[derive(Default)]
struct Watch {
    /// The video loaded, or said it can't be.
    loading: Option<Instant>,
    /// Asks not done yet, by number.
    owed: BTreeMap<u64, Instant>,
    /// Playing: its next message.
    playing: Option<Instant>,
    /// The video's gone, or its worker has.
    closed: bool,
}

impl Watch {
    fn due(&self) -> Option<Instant> {
        self.owed.values().chain(&self.loading).chain(&self.playing).min().copied()
    }
}

struct Shared {
    state: Mutex<VideoState>,
    frame: Mutex<Option<Arc<RenderImage>>>,
    /// Frames replaced, for the window to drop from its atlas.
    retired: Mutex<Vec<Arc<RenderImage>>>,
    /// A change the pane hasn't redrawn for yet: one wake-up for many.
    pending: Arc<AtomicBool>,
    changed: futures::channel::mpsc::UnboundedSender<()>,
    /// The size last asked for.
    size: Mutex<(u32, u32)>,
    seq: AtomicU64,
    watch: (Mutex<Watch>, Condvar),
    child: Mutex<Option<Child>>,
    patience: Patience,
}

impl Shared {
    fn changed(&self) {
        if !self.pending.swap(true, Ordering::AcqRel) {
            self.changed.unbounded_send(()).ok();
        }
    }

    fn update(&self, f: impl FnOnce(&mut VideoState) -> bool) {
        let changed = self.state.lock().is_ok_and(|mut s| f(&mut s));
        if changed {
            self.changed();
        }
    }

    /// It can't play here: the first reason stays.
    fn fail(&self, why: impl Into<String>) {
        self.update(|s| {
            if s.failed.is_some() {
                return false;
            }
            s.failed = Some(why.into());
            true
        });
    }

    fn closed(&self) -> bool {
        self.watch.0.lock().map_or(true, |w| w.closed)
    }

    fn kill(&self) {
        if let Ok(mut c) = self.child.lock()
            && let Some(c) = c.as_mut()
        {
            c.kill().ok();
        }
    }

    fn watch(&self, f: impl FnOnce(&mut Watch)) {
        let Ok(mut w) = self.watch.0.lock() else { return };
        let before = w.due();
        f(&mut w);
        // A later time needs no wake-up: the watchdog looks again at the earlier one.
        if w.closed || w.due().is_some_and(|d| before.is_none_or(|b| d < b)) {
            self.watch.1.notify_one();
        }
    }

    /// Heard from the worker, or asked it to play: playing, its next message is due within its patience.
    fn heard(&self) {
        let playing = self.state.lock().is_ok_and(|s| s.loaded && !s.paused && !s.ended && s.failed.is_none());
        let until = playing.then(|| Instant::now() + self.patience.playing);
        self.watch(|w| w.playing = until);
    }
}

/// The pane's side of a video's player: what it shows, and what it asks.
pub(crate) struct Video {
    shared: Arc<Shared>,
    asks: Sender<Ask>,
}

/// Wakes the pane when its video changed: a new frame, its time, its state.
pub(crate) struct Changes {
    recv: futures::channel::mpsc::UnboundedReceiver<()>,
    pending: Arc<AtomicBool>,
}

impl Changes {
    /// The next change; `false` once the video's gone.
    pub(crate) async fn next(&mut self) -> bool {
        use futures::StreamExt;
        let more = self.recv.next().await.is_some();
        self.pending.store(false, Ordering::Release);
        more
    }
}

impl Drop for Video {
    /// Its worker ends with it: killed, as one that's hung would be.
    fn drop(&mut self) {
        self.shared.watch(|w| w.closed = true);
        self.shared.kill();
    }
}

impl Video {
    /// Starts a player for `bytes`, paused on its first frame.
    pub(crate) fn new(bytes: Arc<Vec<u8>>) -> (Self, Changes) {
        Self::start(worker_command, bytes, PATIENCE)
    }

    fn start(command: fn() -> std::io::Result<Command>, bytes: Arc<Vec<u8>>, patience: Patience) -> (Self, Changes) {
        let (changed, recv) = futures::channel::mpsc::unbounded();
        let pending = Arc::new(AtomicBool::new(false));
        let shared = Arc::new(Shared {
            state: Mutex::default(),
            frame: Mutex::default(),
            retired: Mutex::default(),
            pending: pending.clone(),
            changed,
            size: Mutex::default(),
            seq: AtomicU64::new(0),
            watch: Default::default(),
            child: Mutex::default(),
            patience,
        });
        let (asks, queue) = channel();
        let (s, release) = (shared.clone(), asks.clone());
        let started =
            std::thread::Builder::new().name("video".into()).spawn(move || run(command, bytes, &s, queue, &release));
        if let Err(e) = started {
            shared.fail(e.to_string());
        }
        (Self { shared, asks }, Changes { recv, pending })
    }

    pub(crate) fn state(&self) -> VideoState {
        self.shared.state.lock().map(|s| s.clone()).unwrap_or_default()
    }

    pub(crate) fn frame(&self) -> Option<Arc<RenderImage>> {
        self.shared.frame.lock().ok().and_then(|f| f.clone())
    }

    /// Frames shown and replaced since the last call: the window drops them from its atlas.
    pub(crate) fn take_retired(&self) -> Vec<Arc<RenderImage>> {
        self.shared.retired.lock().map(|mut r| std::mem::take(&mut *r)).unwrap_or_default()
    }

    /// The size the pane draws it at, in device pixels: frames are rendered so, and one is drawn again when it changes.
    pub(crate) fn draw_at(&self, w: u32, h: u32) {
        let differs = self.shared.size.lock().is_ok_and(|mut s| std::mem::replace(&mut *s, (w, h)) != (w, h));
        if differs {
            self.ask(|seq| Ask::Size { seq, w, h });
        }
    }

    /// An ask the worker owes an answer to, within its patience.
    fn ask(&self, ask: impl FnOnce(u64) -> Ask) {
        let seq = self.shared.seq.fetch_add(1, Ordering::Relaxed);
        let due = Instant::now() + self.shared.patience.reply;
        self.shared.watch(|w| {
            if !w.closed {
                w.owed.insert(seq, due);
            }
        });
        self.asks.send(ask(seq)).ok();
    }

    pub(crate) fn send(&self, cmd: Cmd) {
        // What the pane shows follows at once; mpv's events confirm it.
        self.shared.update(|s| {
            let was = s.clone();
            match cmd {
                Cmd::Play => {
                    s.paused = false;
                    s.played = true;
                    if s.ended {
                        s.pos = 0.;
                        s.ended = false;
                    }
                }
                Cmd::Pause => s.paused = true,
                Cmd::Seek(at) => {
                    s.pos = at;
                    s.ended = false;
                }
                Cmd::Level(l) => {
                    s.level = l.clamp(0., 1.);
                    s.muted = l <= 0.;
                }
                Cmd::Mute(m) => s.muted = m,
                Cmd::Speed(v) => s.speed = v,
            }
            *s != was
        });
        self.ask(|seq| Ask::Cmd { seq, cmd });
        self.shared.heard();
    }
}

/// The video's thread: starts its worker (from here, as Linux ends a worker with the thread that started it), and reads
/// what it says until it ends. Ended any other way than by the pane, it fails, and the pane offers the system's player.
fn run(
    command: fn() -> std::io::Result<Command>,
    bytes: Arc<Vec<u8>>,
    shared: &Arc<Shared>,
    asks: Receiver<Ask>,
    release: &Sender<Ask>,
) {
    if let Err(why) = start_and_read(command, bytes, shared, asks, release)
        && !shared.closed()
    {
        shared.fail(why);
    }
    shared.kill();
    if let Ok(mut c) = shared.child.lock()
        && let Some(mut c) = c.take()
    {
        c.wait().ok();
    }
    shared.watch(|w| w.closed = true);
}

fn start_and_read(
    command: fn() -> std::io::Result<Command>,
    bytes: Arc<Vec<u8>>,
    shared: &Arc<Shared>,
    asks: Receiver<Ask>,
    release: &Sender<Ask>,
) -> Result<(), String> {
    let frames = frames::Frames::create().map_err(|e| e.to_string())?;
    let mut command = command().map_err(|e| e.to_string())?;
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    // glibc's malloc reserves 64 MB of address space an arena, an arena a thread up to 8 a core: on 16 cores FFmpeg's
    // threads took the worker to its 3 GB limit with nothing in them.
    command.env("MALLOC_ARENA_MAX", "4");
    #[cfg(unix)]
    if let Some(fd) = frames.fd() {
        use std::os::unix::process::CommandExt;
        // SAFETY: in the forked child before `exec`, only `fcntl` (async-signal-safe) on a descriptor it holds.
        unsafe {
            command.pre_exec(move || {
                let fd = std::os::fd::BorrowedFd::borrow_raw(fd);
                rustix::io::fcntl_setfd(fd, rustix::io::FdFlags::empty()).map_err(std::io::Error::from)
            });
        }
    }
    let mut child = command.spawn().map_err(|e| e.to_string())?;
    let pipes = (child.stdin.take(), child.stdout.take(), frames.share_with(&child));
    if let Ok(mut c) = shared.child.lock() {
        *c = Some(child);
    }
    // The pane went while it started.
    if shared.closed() {
        return Ok(());
    }
    let (Some(stdin), Some(stdout), Ok(shm)) = pipes else { return Err("the player didn't start".into()) };
    let load = Instant::now() + shared.patience.load;
    shared.watch(|w| w.loading = Some(load));
    let s = shared.clone();
    std::thread::Builder::new().name("video-watch".into()).spawn(move || watchdog(&s)).map_err(|e| e.to_string())?;
    std::thread::Builder::new()
        .name("video-asks".into())
        .spawn(move || write_asks(stdin, shm, &bytes, &asks))
        .map_err(|e| e.to_string())?;
    read_tells(BufReader::new(stdout), &frames, shared, release)
}

/// The video, then what the pane asks, as it asks it.
fn write_asks(stdin: ChildStdin, shm: u64, bytes: &[u8], asks: &Receiver<Ask>) {
    let mut w = BufWriter::new(stdin);
    if wire::send_open(&mut w, shm, frames::LEN as u64, bytes).is_err() {
        return;
    }
    while let Ok(ask) = asks.recv() {
        if wire::send(&mut w, &ask).is_err() {
            return;
        }
    }
}

/// What the worker says, until its pipe ends or it says something it shouldn't.
fn read_tells(mut r: impl Read, frames: &frames::Frames, shared: &Shared, release: &Sender<Ask>) -> Result<(), String> {
    if !wire::find_magic(&mut r) {
        return Err("the player didn't start".into());
    }
    while let Some(tell) = wire::next_tell(&mut r) {
        match tell {
            Tell::Library(true) => {}
            Tell::Library(false) => return Err("libmpv isn't here".into()),
            Tell::Loaded => {
                shared.update(|s| !std::mem::replace(&mut s.loaded, true));
                shared.watch(|w| w.loading = None);
            }
            Tell::Failed(why) => return Err(why),
            Tell::Prop { id, value } => shared.update(|s| apply(s, id, value)),
            Tell::Frame { slot, w, h, stride } => {
                let bgra = frames.copy_out(slot, w, h, stride).ok_or("a frame that doesn't fit")?;
                release.send(Ask::Release { slot }).ok();
                let buffer = image::RgbaImage::from_raw(w, h, bgra).ok_or("a frame that doesn't fit")?;
                let image = Arc::new(RenderImage::new(vec![image::Frame::new(buffer)]));
                let old = shared.frame.lock().ok().and_then(|mut f| f.replace(image));
                if let (Some(old), Ok(mut r)) = (old, shared.retired.lock()) {
                    r.push(old);
                }
                shared.changed();
            }
            Tell::Done(seq) => shared.watch(|w| {
                w.owed.remove(&seq);
            }),
        }
        shared.heard();
    }
    Err("the player stopped".into())
}

/// Kills the worker once something it owes is past due; asleep while nothing is.
fn watchdog(shared: &Shared) {
    let Ok(mut w) = shared.watch.0.lock() else { return };
    loop {
        if w.closed {
            return;
        }
        let now = Instant::now();
        let next = match w.due() {
            None => shared.watch.1.wait(w).ok(),
            Some(due) if due <= now => break,
            Some(due) => shared.watch.1.wait_timeout(w, due - now).ok().map(|r| r.0),
        };
        let Some(next) = next else { return };
        w = next;
    }
    drop(w);
    shared.fail("it stopped answering");
    shared.kill();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn a_videos_time_reads_as_a_players() {
        assert_eq!(clock(0.), "0:00");
        assert_eq!(clock(4.008), "0:04");
        assert_eq!(clock(61.9), "1:01");
        assert_eq!(clock(3725.), "1:02:05");
        assert_eq!(clock(f64::NAN), "0:00");
        assert_eq!(clock(-3.), "0:00");
    }

    #[test]
    fn the_bar_goes_where_its_pressed() {
        assert_eq!(seek_to(0.25, Some(4.)), Some(1.));
        assert_eq!(seek_to(1.5, Some(4.)), Some(4.));
        assert_eq!(seek_to(-1., Some(4.)), Some(0.));
        assert_eq!(seek_to(0.5, None), None, "no length yet: nowhere to go");
        assert_eq!(seek_to(0.5, Some(f64::INFINITY)), None);
        assert_eq!(fraction(1., Some(4.)), 0.25);
        assert_eq!(fraction(9., Some(4.)), 1.);
        assert_eq!(fraction(1., None), 0.);
    }

    #[test]
    fn the_volume_sounds_as_a_videos() {
        // mpv's gain is its volume cubed: half a `<video>`'s level is half the gain.
        assert!((mpv_volume(0.5) - 79.37).abs() < 0.01);
        assert_eq!(mpv_volume(1.), 100.);
        assert_eq!(mpv_volume(2.), 100.);
        assert_eq!(mpv_volume(0.), 0.);
        for l in [0., 0.1, 0.5, 0.9, 1.] {
            assert!((level_of(mpv_volume(l)) - l).abs() < 1e-5, "{l}");
        }
        assert_eq!(level_of(130.), 1.);
    }

    #[test]
    fn a_video_fits_its_pane_and_never_grows() {
        assert_eq!(fit((480, 270), (503., 600.)), (480., 270.));
        assert_eq!(fit((480, 270), (240., 600.)), (240., 135.));
        assert_eq!(fit((480, 270), (480., 135.)), (240., 135.));
        assert_eq!(fit((0, 270), (480., 135.)), (0., 0.));
        assert_eq!(fit((480, 270), (-5., 135.)), (0., 0.));
    }

    #[test]
    fn without_libmpv_or_when_it_fails_the_system_player_takes_it() {
        assert!(plays_here(true, false));
        assert!(!plays_here(false, false), "no libmpv");
        assert!(!plays_here(true, true), "libmpv couldn't play it");
    }

    #[test]
    fn libmpv_is_looked_for_where_each_system_installs_it() {
        let none = |_: &Path| false;
        assert_eq!(library_paths("linux", None, none), [PathBuf::from("libmpv.so.2"), PathBuf::from("libmpv.so")]);
        let mac = library_paths("macos", None, none);
        assert_eq!(
            mac[..2],
            [PathBuf::from("libmpv.2.dylib"), PathBuf::from("libmpv.dylib")],
            "the loader's search first"
        );
        assert!(
            mac.contains(&PathBuf::from("/opt/homebrew/lib/libmpv.2.dylib"))
                && mac.contains(&PathBuf::from("/usr/local/lib/libmpv.dylib"))
        );
        // Windows: the DLL search, then each folder on PATH that has it, once, by its full path.
        let dll_here = |p: &Path| p == Path::new("C:/mpv").join("libmpv-2.dll");
        let win = library_paths("windows", Some("C:/Windows;;C:/mpv;C:/MPV/"), dll_here);
        assert_eq!(win, ["libmpv-2.dll", "mpv-2.dll", "C:/mpv/libmpv-2.dll"].map(PathBuf::from));
        assert_eq!(library_paths("windows", None, dll_here).len(), 2);
    }

    #[test]
    fn libmpv_not_found_is_looked_for_again_and_found_is_kept() {
        let asked = std::cell::Cell::new(0);
        let probe = |found: bool| {
            asked.set(asked.get() + 1);
            found
        };
        let t0 = Instant::now();
        let mut l = Lookup::default();
        assert!(!l.recheck(t0, || probe(true)), "nothing asked for it yet: nothing to look again for");
        assert!(!l.get(t0, || probe(false)) && !l.get(t0, || probe(true)), "asked once");
        assert_eq!(asked.get(), 1);
        assert!(!l.recheck(t0 + Duration::from_secs(1), || probe(true)), "not again so soon");
        assert_eq!(asked.get(), 1);
        assert!(l.recheck(t0 + RECHECK, || probe(true)), "installed meanwhile");
        assert!(l.get(t0 + RECHECK, || probe(false)) && l.recheck(t0 + RECHECK * 9, || probe(false)), "kept");
        assert!(l.look(t0 + RECHECK * 9, || probe(false)), "kept");
        assert_eq!(asked.get(), 2);
        let mut l = Lookup::default();
        assert!(!l.look(t0, || probe(false)), "a first video asks");
        assert!(!l.look(t0 + Duration::from_secs(1), || probe(true)), "the next, soon after, doesn't");
        assert!(l.look(t0 + RECHECK, || probe(true)), "a video shown later asks again");
        assert_eq!(asked.get(), 4);
    }

    #[test]
    fn mpvs_properties_become_what_the_pane_shows() {
        use ffi::Value::*;
        let mut s = VideoState::default();
        assert!(apply(&mut s, DURATION, Double(4.008)));
        assert!(apply(&mut s, TIME_POS, Double(1.5)));
        assert!(!apply(&mut s, TIME_POS, Double(1.5)), "the same value isn't a change");
        assert!(apply(&mut s, WIDTH, Int(480)) && apply(&mut s, HEIGHT, Int(270)));
        assert!(apply(&mut s, VOLUME, Double(mpv_volume(0.5))));
        assert!(apply(&mut s, PAUSE, Flag(false)));
        assert!(apply(&mut s, EOF, Flag(true)));
        assert!(apply(&mut s, DURATION, None) && s.duration.is_none(), "unavailable: no length");
        assert_eq!((s.pos, s.size, s.paused, s.ended), (1.5, Some((480, 270)), false, true));
        assert!((s.level - 0.5).abs() < 1e-5);
    }

    /// The worker's side of the tests below, in a process of its own (`worker_command`).
    #[test]
    fn the_worker_in_a_child() {
        if std::env::var_os("GITVOLT_TEST_VIDEO_WORKER").is_some() {
            serve::serve();
        }
    }

    /// A shell running a script: `sh` on Unix, PowerShell on Windows.
    fn shell(unix: &str, windows: &str) -> Command {
        if cfg!(windows) {
            let mut command = Command::new("powershell");
            command.args(["-NoProfile", "-NonInteractive", "-Command", windows]);
            command
        } else {
            let mut command = Command::new("sh");
            command.args(["-c", unix]);
            command
        }
    }

    fn sleeper() -> std::io::Result<Command> {
        Ok(shell("exec sleep 60", "Start-Sleep 60"))
    }

    /// The video's state once `done` says so, or after `secs`.
    fn wait_for(video: &Video, secs: u64, done: impl Fn(&VideoState) -> bool) -> VideoState {
        let deadline = Instant::now() + Duration::from_secs(secs);
        while !done(&video.state()) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        video.state()
    }

    fn wait_for_child(video: &Video) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while video.shared.child.lock().is_ok_and(|c| c.is_none()) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    const QUICK: Patience = Patience {
        load: Duration::from_millis(300),
        reply: Duration::from_millis(300),
        playing: Duration::from_millis(300),
    };

    #[test]
    fn a_worker_that_hangs_is_killed_and_the_system_player_takes_its_video() {
        let start = Instant::now();
        let (video, _changes) = Video::start(sleeper, Arc::new(b"a video".to_vec()), QUICK);
        let st = wait_for(&video, 10, |s| s.failed.is_some());
        assert_eq!(st.failed.as_deref(), Some("it stopped answering"));
        assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
        assert!(!plays_here(true, st.failed.is_some()));
    }

    #[test]
    fn a_worker_that_falls_over_or_is_killed_fails_its_video() {
        let (video, _changes) = Video::start(|| Ok(shell("exit 3", "exit 3")), Arc::new(Vec::new()), PATIENCE);
        assert!(wait_for(&video, 10, |s| s.failed.is_some()).failed.is_some());
        let (video, _changes) = Video::start(sleeper, Arc::new(Vec::new()), PATIENCE);
        wait_for_child(&video);
        assert!(video.state().failed.is_none());
        video.shared.kill();
        assert!(wait_for(&video, 10, |s| s.failed.is_some()).failed.is_some());
    }

    #[test]
    fn a_video_closed_ends_its_worker() {
        let (video, _changes) = Video::start(sleeper, Arc::new(Vec::new()), PATIENCE);
        wait_for_child(&video);
        let shared = video.shared.clone();
        drop(video);
        let deadline = Instant::now() + Duration::from_secs(10);
        while shared.child.lock().is_ok_and(|c| c.is_some()) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(shared.child.lock().unwrap().is_none(), "reaped");
        assert!(shared.closed());
        assert!(shared.state.lock().unwrap().failed.is_none(), "closed, not failed");
    }

    /// A real worker, when libmpv is here (they're skipped where it isn't): a fictional clip made by FFmpeg's own test
    /// source, played from memory, its first frame drawn at a fixed size.
    fn clip() -> Option<Arc<Vec<u8>>> {
        let dir = std::env::var("GITVOLT_TEST_CLIP_DIR").ok()?;
        if !look() {
            return None;
        }
        Some(Arc::new(std::fs::read(Path::new(&dir).join("v1.webm")).expect("the clip")))
    }

    #[test]
    fn a_clip_plays_from_memory_and_draws_its_first_frame() {
        let Some(bytes) = clip() else { return };
        let (video, _changes) = Video::new(bytes);
        video.draw_at(96, 54);
        let deadline = Instant::now() + Duration::from_secs(20);
        while video.frame().is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let state = video.state();
        assert!(state.failed.is_none(), "{state:?}");
        assert_eq!(state.size, Some((480, 270)));
        assert!(state.duration.is_some_and(|d| (d - 4.).abs() < 0.1), "{state:?}");
        let frame = video.frame().expect("a first frame");
        let size = frame.size(0);
        assert_eq!((size.width.0, size.height.0), (96, 54));
        // testsrc2's left column is a bright stripe; the pixels are opaque BGRA.
        let px = &frame.as_bytes(0).unwrap()[(30 * 96 + 4) * 4..][..4];
        assert_eq!(px[3], 255);
        assert!(px[..3].iter().any(|c| *c > 100), "{px:?}");
        // A new size draws again.
        video.draw_at(48, 27);
        let deadline = Instant::now() + Duration::from_secs(10);
        while video.frame().is_some_and(|f| f.size(0).width.0 != 48) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(video.frame().unwrap().size(0).width.0, 48);
        video.send(Cmd::Seek(2.));
        assert!((wait_for(&video, 10, |s| (s.pos - 2.).abs() <= 0.1).pos - 2.).abs() <= 0.1, "{:?}", video.state());
        // Played to its end, Play starts it again. Muted: a test makes no sound.
        video.send(Cmd::Mute(true));
        video.send(Cmd::Seek(3.8));
        video.send(Cmd::Play);
        assert!(wait_for(&video, 10, |s| s.ended).ended, "{:?}", video.state());
        video.send(Cmd::Play);
        let st = wait_for(&video, 10, |s| !s.ended && s.pos > 0.1 && s.pos < 3.);
        assert!(!st.ended && st.pos < 3. && st.failed.is_none(), "{st:?}");
        video.send(Cmd::Pause);
        #[cfg(target_os = "linux")]
        {
            let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
            assert!(!maps.contains("libmpv"), "libmpv is the worker's alone");
        }
        // Killed, it's the system player's.
        video.shared.kill();
        let st = wait_for(&video, 10, |s| s.failed.is_some());
        assert_eq!(st.failed.as_deref(), Some("the player stopped"));
    }

    #[test]
    fn what_mpv_cant_play_is_the_system_players() {
        if clip().is_none() {
            return;
        }
        let (video, _changes) = Video::new(Arc::new(b"\x1aE\xdf\xa3 nothing mpv can read".to_vec()));
        let st = wait_for(&video, 20, |s| s.failed.is_some());
        assert!(st.failed.is_some() && !st.loaded, "{st:?}");
    }

    /// A worker stopped mid-video (as one in a decoder's endless loop) is found out by its silence.
    #[test]
    #[cfg(unix)]
    fn a_playing_worker_that_goes_quiet_is_killed() {
        let Some(bytes) = clip() else { return };
        let patience = Patience { playing: Duration::from_secs(1), ..PATIENCE };
        let (video, _changes) = Video::start(worker_command, bytes, patience);
        video.draw_at(96, 54);
        assert!(wait_for(&video, 20, |s| s.loaded).loaded);
        video.send(Cmd::Mute(true));
        video.send(Cmd::Play);
        assert!(wait_for(&video, 10, |s| s.pos > 0.2).pos > 0.2, "{:?}", video.state());
        let pid = video.shared.child.lock().unwrap().as_ref().map(rustix::process::Pid::from_child).unwrap();
        rustix::process::kill_process(pid, rustix::process::Signal::STOP).unwrap();
        let start = Instant::now();
        let st = wait_for(&video, 10, |s| s.failed.is_some());
        assert_eq!(st.failed.as_deref(), Some("it stopped answering"));
        assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
    }
}
