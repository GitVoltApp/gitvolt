//! A repository's sounds, played in the diff (the web's `<audio controls>`, `ui/src/media/MediaDiff.tsx`): one at a time, on a thread of its own that
//! holds the system's default output (cpal on ALSA, through rodio) and decodes with Symphonia (WAV, FLAC, MP3, Ogg
//! Vorbis). The output is open only while a sound plays, and for `GRACE` after: nothing runs while nothing plays. The UI reads `state()` and
//! redraws while a sound plays (`GitVolt::follow_audio`), and only then.

use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

/// Which sound: the bytes' address and the side, so another file's or side's Play starts its own.
pub(crate) type SoundId = (usize, usize);

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct State {
    pub(crate) id: Option<SoundId>,
    pub(crate) playing: bool,
    pub(crate) pos: Duration,
    pub(crate) total: Option<Duration>,
    /// Why the last Play didn't (no output device, a format Symphonia doesn't read).
    pub(crate) error: Option<String>,
    /// The sound itself can't be read: its pane says so, as the web's player's `onError`.
    pub(crate) unreadable: bool,
}

/// The player's level and pace, kept from one sound to the next (a browser keeps them per element; one plays at a time
/// here).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Controls {
    /// 0 to 1.
    pub(crate) volume: f32,
    pub(crate) muted: bool,
    /// Playback speed: 1 is normal.
    pub(crate) speed: f32,
}

impl Default for Controls {
    fn default() -> Self {
        Self { volume: 1., muted: false, speed: 1. }
    }
}

enum Cmd {
    Play {
        id: SoundId,
        bytes: Arc<Vec<u8>>,
    },
    Pause,
    Resume,
    Stop,
    /// Goes to `at` in `id`'s sound; one not loaded (or played to its end) loads there, paused.
    Seek {
        id: SoundId,
        bytes: Arc<Vec<u8>>,
        at: Duration,
    },
    Controls(Controls),
}

struct Audio {
    send: Sender<Cmd>,
    state: Arc<Mutex<State>>,
    controls: Mutex<Controls>,
}

static AUDIO: OnceLock<Audio> = OnceLock::new();

fn audio() -> &'static Audio {
    AUDIO.get_or_init(|| {
        let (send, recv) = channel();
        let state = Arc::new(Mutex::new(State::default()));
        let shared = state.clone();
        std::thread::Builder::new().name("audio".into()).spawn(move || run(recv, shared)).ok();
        Audio { send, state, controls: Mutex::default() }
    })
}

pub(crate) fn state() -> State {
    AUDIO.get().and_then(|a| a.state.lock().ok().map(|s| s.clone())).unwrap_or_default()
}

fn send(cmd: Cmd) {
    audio().send.send(cmd).ok();
}

/// Plays `bytes` from the start, or carries on with it if it's the one paused.
pub(crate) fn play(id: SoundId, bytes: Arc<Vec<u8>>) {
    let s = state();
    if s.id == Some(id) && !s.playing && s.error.is_none() && s.total.is_none_or(|t| s.pos < t) {
        return send(Cmd::Resume);
    }
    send(Cmd::Play { id, bytes });
}

pub(crate) fn pause() {
    send(Cmd::Pause);
}

/// Stops what plays, when the file it's from goes.
pub(crate) fn stop() {
    if AUDIO.get().is_some() {
        send(Cmd::Stop);
    }
}

pub(crate) fn seek(id: SoundId, bytes: Arc<Vec<u8>>, at: Duration) {
    send(Cmd::Seek { id, bytes, at });
}

pub(crate) fn controls() -> Controls {
    AUDIO.get().and_then(|a| a.controls.lock().ok().map(|c| *c)).unwrap_or_default()
}

/// Changes the level or the pace, for what plays and what plays next.
pub(crate) fn set_controls(f: impl FnOnce(&mut Controls)) {
    let Ok(mut c) = audio().controls.lock() else { return };
    f(&mut c);
    c.volume = c.volume.clamp(0., 1.);
    send(Cmd::Controls(*c));
}

/// A sound's length, from its bytes (its header, for most formats): before it plays, as a player's preload of its metadata.
pub(crate) fn length(bytes: &Arc<Vec<u8>>) -> Option<Duration> {
    use rodio::Source;
    rodio::Decoder::try_from(std::io::Cursor::new(SharedBytes(bytes.clone()))).ok()?.total_duration()
}

/// How long the output stays open once nothing plays (paused, or played to its end): a Play soon after starts at
/// once, and an idle app holds no output (cpal's thread and the sound server's wake hundreds of times a second while
/// one is open, playing silence).
const GRACE: Duration = Duration::from_secs(3);

/// The system's sound output while it's open: a mixer the players join.
trait Output {
    fn mixer(&self) -> &rodio::mixer::Mixer;
}

impl Output for rodio::MixerDeviceSink {
    fn mixer(&self) -> &rodio::mixer::Mixer {
        rodio::MixerDeviceSink::mixer(self)
    }
}

fn open_default() -> Result<rodio::MixerDeviceSink, String> {
    let mut s = rodio::DeviceSinkBuilder::open_default_sink().map_err(|e| e.to_string())?;
    s.log_on_drop(false);
    Ok(s)
}

fn run(recv: Receiver<Cmd>, state: Arc<Mutex<State>>) {
    run_with(recv, state, open_default, GRACE);
}

/// The audio thread: the output opens for a Play (or a Resume) and closes `grace` after the sound stops, its place
/// kept; a Resume then opens it again and starts there. A seek with no output open only moves the place.
fn run_with<O: Output>(
    recv: Receiver<Cmd>,
    state: Arc<Mutex<State>>,
    open: impl Fn() -> Result<O, String>,
    grace: Duration,
) {
    let mut output: Option<O> = None;
    let mut player: Option<rodio::Player> = None;
    // The sound loaded (or parked with the output closed), to start again where it was.
    let mut loaded: Option<(SoundId, Arc<Vec<u8>>)> = None;
    let mut controls = Controls::default();
    let set = |f: &dyn Fn(&mut State)| {
        if let Ok(mut s) = state.lock() {
            f(&mut s);
        }
    };
    let get = || state.lock().map(|s| s.clone()).unwrap_or_default();
    let level = |p: &rodio::Player, c: &Controls| {
        p.set_volume(if c.muted { 0. } else { c.volume });
        p.set_speed(c.speed);
    };
    loop {
        let playing = player.as_ref().is_some_and(|p| !p.is_paused() && !p.empty());
        // Quiet while nothing plays: it waits for the next command, after closing the output once the grace is up.
        let wait = if playing {
            Some(Duration::from_millis(100))
        } else if output.is_some() {
            Some(grace)
        } else {
            None
        };
        let cmd = match wait {
            Some(t) => match recv.recv_timeout(t) {
                Ok(c) => Some(c),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
                Err(_) => return,
            },
            None => match recv.recv() {
                Ok(c) => Some(c),
                Err(_) => return,
            },
        };
        if cmd.is_none() && !playing && output.is_some() {
            if let Some(p) = player.take() {
                let ended = p.empty();
                let pos = p.get_pos();
                p.stop();
                if !ended {
                    set(&|st| st.pos = st.total.map_or(pos, |t| pos.min(t)));
                }
            }
            output = None;
            continue;
        }
        // What to load and play, and where to start.
        let load = match cmd {
            Some(Cmd::Play { id, bytes }) => Some((id, bytes, None)),
            Some(Cmd::Seek { id, bytes, at }) => {
                let current = get().id == Some(id);
                match &player {
                    Some(p) if current && !p.empty() => {
                        p.try_seek(at).ok();
                        None
                    }
                    // No output open: only the place moves, and the next Resume starts there.
                    _ => {
                        let total = if current { get().total } else { length(&bytes) };
                        if let Some(p) = player.take() {
                            p.stop();
                        }
                        loaded = Some((id, bytes));
                        let pos = total.map_or(at, |t| at.min(t));
                        set(&|st| *st = State { id: Some(id), pos, total, ..State::default() });
                        None
                    }
                }
            }
            Some(Cmd::Pause) => {
                if let Some(p) = &player {
                    p.pause();
                }
                None
            }
            Some(Cmd::Resume) => match &player {
                Some(p) => {
                    p.play();
                    None
                }
                None => loaded.clone().map(|(id, bytes)| (id, bytes, Some(get().pos))),
            },
            Some(Cmd::Stop) => {
                if let Some(p) = player.take() {
                    p.stop();
                }
                output = None;
                loaded = None;
                set(&|st| *st = State::default());
                continue;
            }
            Some(Cmd::Controls(c)) => {
                controls = c;
                if let Some(p) = &player {
                    level(p, &controls);
                }
                None
            }
            None => None,
        };
        if let Some((id, bytes, at)) = load {
            if let Some(p) = player.take() {
                p.stop();
            }
            loaded = Some((id, bytes.clone()));
            if output.is_none() {
                match open() {
                    Ok(o) => output = Some(o),
                    Err(e) => {
                        set(&|st| {
                            *st =
                                State { id: Some(id), error: Some(format!("No sound output: {e}")), ..State::default() }
                        });
                        continue;
                    }
                }
            }
            let Some(out) = output.as_ref() else { continue };
            match rodio::Decoder::try_from(std::io::Cursor::new(SharedBytes(bytes))) {
                Ok(source) => {
                    use rodio::Source;
                    let total = source.total_duration();
                    let p = rodio::Player::connect_new(out.mixer());
                    level(&p, &controls);
                    p.append(source);
                    if let Some(at) = at.filter(|at| !at.is_zero()) {
                        p.try_seek(at).ok();
                    }
                    let pos = at.map_or(Duration::ZERO, |at| total.map_or(at, |t| at.min(t)));
                    player = Some(p);
                    set(&|st| *st = State { id: Some(id), playing: true, pos, total, ..State::default() });
                }
                Err(e) => set(&|st| {
                    *st = State {
                        id: Some(id),
                        error: Some(format!("This audio file can't play here: {e}")),
                        unreadable: true,
                        ..State::default()
                    }
                }),
            }
            continue;
        }
        if let Some(p) = &player {
            let (pos, playing) = (p.get_pos(), !p.is_paused() && !p.empty());
            set(&|st| {
                st.pos = st.total.map_or(pos, |t| pos.min(t));
                st.playing = playing;
            });
        }
    }
}

/// The bytes, shared with the side that holds them: the decoder reads them without a copy.
struct SharedBytes(Arc<Vec<u8>>);

impl AsRef<[u8]> for SharedBytes {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

thread_local! {
    static FOLLOWING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

impl crate::app::GitVolt {
    /// Redraws a few times a second while a sound plays, for its time and bar; stops once it's paused or done.
    pub(crate) fn follow_audio(&mut self, cx: &mut gpui::Context<Self>) {
        cx.notify();
        if FOLLOWING.with(|f| f.replace(true)) {
            return;
        }
        cx.spawn(async move |this, cx| {
            // The first ticks may come before the audio thread has the command.
            for tick in 0u32.. {
                cx.background_executor().timer(Duration::from_millis(250)).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() || (tick > 2 && !state().playing) {
                    break;
                }
            }
            FOLLOWING.with(|f| f.set(false));
        })
        .detach();
    }
}

/// `m:ss`, as a player's time; `h:mm:ss` past an hour.
pub(crate) fn clock(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn a_players_time_reads_as_minutes_and_seconds() {
        assert_eq!(clock(Duration::from_millis(65_900)), "1:05");
        assert_eq!(clock(Duration::ZERO), "0:00");
    }

    /// An output that's pulled as a device would, counting how many are open.
    struct FakeOutput {
        mixer: rodio::mixer::Mixer,
        live: Arc<std::sync::atomic::AtomicUsize>,
        stop: Arc<std::sync::atomic::AtomicBool>,
    }

    impl Output for FakeOutput {
        fn mixer(&self) -> &rodio::mixer::Mixer {
            &self.mixer
        }
    }

    impl Drop for FakeOutput {
        fn drop(&mut self) {
            self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
            self.live.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    fn wav(ms: u32) -> Vec<u8> {
        let rate = 8000u32;
        let samples = (rate * ms / 1000) as usize;
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + samples as u32 * 2).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&rate.to_le_bytes());
        wav.extend_from_slice(&(rate * 2).to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(samples as u32 * 2).to_le_bytes());
        wav.extend(std::iter::repeat_n(0u8, samples * 2));
        wav
    }

    fn until(what: &str, f: impl Fn() -> bool) {
        let t = std::time::Instant::now();
        while !f() {
            assert!(t.elapsed() < Duration::from_secs(5), "{what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The output is open only while a sound plays and for the grace after: paused, the output closes with the place
    /// kept; a seek then only moves the place, and Resume opens the output again and plays from there.
    #[test]
    fn the_output_closes_once_nothing_plays_and_opens_again_to_play() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        let live = Arc::new(AtomicUsize::new(0));
        let opened = Arc::new(AtomicUsize::new(0));
        let (send, recv) = channel();
        let state = Arc::new(Mutex::new(State::default()));
        let (l, o, st) = (live.clone(), opened.clone(), state.clone());
        std::thread::spawn(move || {
            let open = move || {
                let (mixer, mut source) =
                    rodio::mixer::mixer(std::num::NonZero::new(1).unwrap(), std::num::NonZero::new(8000).unwrap());
                let stop = Arc::new(AtomicBool::new(false));
                let done = stop.clone();
                // The device: 8000 samples a second, in 10 ms steps.
                std::thread::spawn(move || {
                    while !done.load(Ordering::SeqCst) {
                        for _ in 0..80 {
                            source.next();
                        }
                        std::thread::sleep(Duration::from_millis(10));
                    }
                });
                l.fetch_add(1, Ordering::SeqCst);
                o.fetch_add(1, Ordering::SeqCst);
                Ok(FakeOutput { mixer, live: l.clone(), stop })
            };
            run_with(recv, st, open, Duration::from_millis(200));
        });
        let now = || state.lock().unwrap().clone();
        let id = (1, 0);
        let bytes = Arc::new(wav(10_000));
        assert_eq!(live.load(Ordering::SeqCst), 0, "nothing open before a Play");
        send.send(Cmd::Play { id, bytes: bytes.clone() }).unwrap();
        until("playing", || now().playing && live.load(Ordering::SeqCst) == 1);
        until("some way in", || now().pos >= Duration::from_millis(100));
        send.send(Cmd::Pause).unwrap();
        until("paused", || !now().playing);
        until("the output closed after the grace", || live.load(Ordering::SeqCst) == 0);
        let kept = now();
        assert_eq!(kept.id, Some(id));
        assert!(kept.pos >= Duration::from_millis(100), "{:?}", kept.pos);
        send.send(Cmd::Seek { id, bytes: bytes.clone(), at: Duration::from_secs(4) }).unwrap();
        until("moved", || now().pos == Duration::from_secs(4));
        assert_eq!(live.load(Ordering::SeqCst), 0, "a seek opens nothing");
        send.send(Cmd::Resume).unwrap();
        until("playing again", || now().playing && live.load(Ordering::SeqCst) == 1);
        until("from the place", || now().pos > Duration::from_secs(4));
        assert_eq!(opened.load(Ordering::SeqCst), 2);
        send.send(Cmd::Stop).unwrap();
        until("stopped", || live.load(Ordering::SeqCst) == 0 && now().id.is_none());
    }

    /// A WAV the fixtures make (`scripts/gen-fixture-media.sh`'s kind): Symphonia reads its length, as the player shows it.
    #[test]
    fn a_wav_decodes_with_its_length() {
        let wav = wav(500);
        use rodio::Source;
        let d = rodio::Decoder::try_from(std::io::Cursor::new(SharedBytes(Arc::new(wav)))).unwrap();
        assert_eq!(d.total_duration(), Some(Duration::from_millis(500)));
    }
}
