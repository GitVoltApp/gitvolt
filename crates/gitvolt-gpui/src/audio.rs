//! A repository's sounds, played in the diff (the web's `<audio controls>`, `ui/src/media/MediaDiff.tsx`): one at a time, on a thread of its own that
//! holds the system's default output (cpal on ALSA, through rodio) and decodes with Symphonia (WAV, FLAC, MP3, Ogg
//! Vorbis). The output opens on the first Play and stays; nothing runs while nothing plays. The UI reads `state()` and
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
}

enum Cmd {
    Play { id: SoundId, bytes: Arc<Vec<u8>> },
    Pause,
    Resume,
    Stop,
    Seek(Duration),
}

struct Audio {
    send: Sender<Cmd>,
    state: Arc<Mutex<State>>,
}

static AUDIO: OnceLock<Audio> = OnceLock::new();

fn audio() -> &'static Audio {
    AUDIO.get_or_init(|| {
        let (send, recv) = channel();
        let state = Arc::new(Mutex::new(State::default()));
        let shared = state.clone();
        std::thread::Builder::new().name("audio".into()).spawn(move || run(recv, shared)).ok();
        Audio { send, state }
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

pub(crate) fn seek(to: Duration) {
    send(Cmd::Seek(to));
}

fn run(recv: Receiver<Cmd>, state: Arc<Mutex<State>>) {
    let mut sink: Option<rodio::MixerDeviceSink> = None;
    let mut player: Option<rodio::Player> = None;
    let set = |f: &dyn Fn(&mut State)| {
        if let Ok(mut s) = state.lock() {
            f(&mut s);
        }
    };
    loop {
        // Quiet while nothing plays: it waits for the next command.
        let playing = player.as_ref().is_some_and(|p| !p.is_paused() && !p.empty());
        let cmd = if playing {
            match recv.recv_timeout(Duration::from_millis(100)) {
                Ok(c) => Some(c),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
                Err(_) => return,
            }
        } else {
            match recv.recv() {
                Ok(c) => Some(c),
                Err(_) => return,
            }
        };
        match cmd {
            Some(Cmd::Play { id, bytes }) => {
                if let Some(p) = player.take() {
                    p.stop();
                }
                if sink.is_none() {
                    match rodio::DeviceSinkBuilder::open_default_sink() {
                        Ok(mut s) => {
                            s.log_on_drop(false);
                            sink = Some(s);
                        }
                        Err(e) => {
                            set(&|st| {
                                *st = State {
                                    id: Some(id),
                                    error: Some(format!("No sound output: {e}")),
                                    ..State::default()
                                }
                            });
                            continue;
                        }
                    }
                }
                let Some(out) = sink.as_ref() else { continue };
                match rodio::Decoder::try_from(std::io::Cursor::new(SharedBytes(bytes))) {
                    Ok(source) => {
                        use rodio::Source;
                        let total = source.total_duration();
                        let p = rodio::Player::connect_new(out.mixer());
                        p.append(source);
                        player = Some(p);
                        set(&|st| *st = State { id: Some(id), playing: true, pos: Duration::ZERO, total, error: None });
                    }
                    Err(e) => set(&|st| {
                        *st = State {
                            id: Some(id),
                            error: Some(format!("This sound can't play here: {e}")),
                            ..State::default()
                        }
                    }),
                }
                continue;
            }
            Some(Cmd::Pause) => {
                if let Some(p) = &player {
                    p.pause();
                }
            }
            Some(Cmd::Resume) => {
                if let Some(p) = &player {
                    p.play();
                }
            }
            Some(Cmd::Stop) => {
                if let Some(p) = player.take() {
                    p.stop();
                }
                set(&|st| *st = State::default());
                continue;
            }
            Some(Cmd::Seek(to)) => {
                if let Some(p) = &player {
                    p.try_seek(to).ok();
                }
            }
            None => {}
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

/// `m:ss`, as a player's time.
pub(crate) fn clock(d: Duration) -> String {
    let s = d.as_secs();
    format!("{}:{:02}", s / 60, s % 60)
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

    /// A WAV the fixtures make (`scripts/gen-fixture-media.sh`'s kind): Symphonia reads its length, as the player shows it.
    #[test]
    fn a_wav_decodes_with_its_length() {
        let rate = 8000u32;
        let samples = rate as usize / 2;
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
        use rodio::Source;
        let d = rodio::Decoder::try_from(std::io::Cursor::new(SharedBytes(Arc::new(wav)))).unwrap();
        assert_eq!(d.total_duration(), Some(Duration::from_millis(500)));
    }
}
