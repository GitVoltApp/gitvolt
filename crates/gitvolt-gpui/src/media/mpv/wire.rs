//! What the app and a video's worker say over its pipes, in `worker.rs`'s frames: the app sends the video, the size it
//! draws it at and the controls' commands; the worker tells what mpv says (its properties, the video loaded or not),
//! where a frame is, and that a command or a size was done. The app doesn't trust what it reads: a message that isn't
//! one ends the worker.

use super::Cmd;
use super::ffi::Value;
use std::io::{Read, Write};

/// The worker's first bytes: what came before them (a test harness's line) is skipped.
pub(super) const MAGIC: &[u8; 8] = b"GVVIDEO1";
/// Past this the app gives up looking for `MAGIC`.
const MAX_PREAMBLE: usize = 64 << 10;
/// The longest message the app takes from a worker: none but a failure's words is more than a few bytes.
pub(super) const MAX_TELL: u64 = 4 << 10;
const MAX_WORDS: usize = 512;

/// The app's.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Ask {
    /// The video, and the shared memory its frames go to: its descriptor (Unix) or handle (Windows) in the worker, and
    /// its length.
    Open {
        shm: u64,
        len: u64,
        bytes: Vec<u8>,
    },
    /// Draw it at `w`×`h` device pixels.
    Size {
        seq: u64,
        w: u32,
        h: u32,
    },
    Cmd {
        seq: u64,
        cmd: Cmd,
    },
    /// The app is done with a slot's frame.
    Release {
        slot: u8,
    },
}

/// The worker's.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Tell {
    /// Whether libmpv loaded.
    Library(bool),
    Loaded,
    /// Why it can't be played.
    Failed(String),
    Prop {
        id: u64,
        value: Value,
    },
    /// A frame in `slot`: `w`×`h`, its rows `stride` bytes apart.
    Frame {
        slot: u8,
        w: u32,
        h: u32,
        stride: u32,
    },
    /// The ask numbered so is done: a command taken, a size drawn.
    Done(u64),
}

const OPEN: u8 = 1;
const SIZE: u8 = 2;
const CMD: u8 = 3;
const RELEASE: u8 = 4;
const LIBRARY: u8 = 10;
const LOADED: u8 = 11;
const FAILED: u8 = 12;
const PROP: u8 = 13;
const FRAME: u8 = 14;
const DONE: u8 = 15;

/// Reads a message's fields in order; `None` past its end.
struct Fields<'a>(&'a [u8]);

impl Fields<'_> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, rest) = self.0.split_first_chunk::<N>()?;
        self.0 = rest;
        Some(*head)
    }

    fn u8(&mut self) -> Option<u8> {
        self.take::<1>().map(|b| b[0])
    }

    fn u32(&mut self) -> Option<u32> {
        self.take().map(u32::from_le_bytes)
    }

    fn u64(&mut self) -> Option<u64> {
        self.take().map(u64::from_le_bytes)
    }

    fn f64(&mut self) -> Option<f64> {
        self.take().map(f64::from_le_bytes)
    }

    /// The message's end: nothing may follow.
    fn end<T>(self, t: T) -> Option<T> {
        self.0.is_empty().then_some(t)
    }
}

fn cmd_bytes(cmd: Cmd) -> [u8; 9] {
    let (kind, arg) = match cmd {
        Cmd::Play => (0, 0.),
        Cmd::Pause => (1, 0.),
        Cmd::Seek(at) => (2, at),
        Cmd::Level(l) => (3, f64::from(l)),
        Cmd::Mute(m) => (4, f64::from(u8::from(m))),
        Cmd::Speed(v) => (5, f64::from(v)),
    };
    let mut out = [kind; 9];
    out[1..].copy_from_slice(&arg.to_le_bytes());
    out
}

fn cmd_of(kind: u8, arg: f64) -> Option<Cmd> {
    Some(match kind {
        0 => Cmd::Play,
        1 => Cmd::Pause,
        2 => Cmd::Seek(arg),
        3 => Cmd::Level(arg as f32),
        4 => Cmd::Mute(arg != 0.),
        5 => Cmd::Speed(arg as f32),
        _ => return None,
    })
}

/// The video goes as it is, its two fields after it: the worker takes them off the end without copying the video.
pub(super) fn send_open(w: &mut impl Write, shm: u64, len: u64, bytes: &[u8]) -> std::io::Result<()> {
    w.write_all(&[OPEN])?;
    w.write_all(&(bytes.len() as u64 + 16).to_le_bytes())?;
    w.write_all(bytes)?;
    w.write_all(&shm.to_le_bytes())?;
    w.write_all(&len.to_le_bytes())?;
    w.flush()
}

pub(super) fn send(w: &mut impl Write, ask: &Ask) -> std::io::Result<()> {
    let mut b = Vec::with_capacity(24);
    let op = match ask {
        Ask::Open { shm, len, bytes } => return send_open(w, *shm, *len, bytes),
        Ask::Size { seq, w, h } => {
            b.extend_from_slice(&seq.to_le_bytes());
            b.extend_from_slice(&w.to_le_bytes());
            b.extend_from_slice(&h.to_le_bytes());
            SIZE
        }
        Ask::Cmd { seq, cmd } => {
            b.extend_from_slice(&seq.to_le_bytes());
            b.extend_from_slice(&cmd_bytes(*cmd));
            CMD
        }
        Ask::Release { slot } => {
            b.push(*slot);
            RELEASE
        }
    };
    crate::worker::write_frame(w, op, &b)
}

pub(super) fn ask_of(op: u8, mut payload: Vec<u8>) -> Option<Ask> {
    if op == OPEN {
        let at = payload.len().checked_sub(16)?;
        let mut f = Fields(&payload[at..]);
        let (shm, len) = (f.u64()?, f.u64()?);
        payload.truncate(at);
        return Some(Ask::Open { shm, len, bytes: payload });
    }
    let mut f = Fields(&payload);
    match op {
        SIZE => {
            let ask = Ask::Size { seq: f.u64()?, w: f.u32()?, h: f.u32()? };
            f.end(ask)
        }
        CMD => {
            let (seq, kind, arg) = (f.u64()?, f.u8()?, f.f64()?);
            f.end(Ask::Cmd { seq, cmd: cmd_of(kind, arg)? })
        }
        RELEASE => {
            let slot = f.u8()?;
            f.end(Ask::Release { slot })
        }
        _ => None,
    }
}

pub(super) fn tell(w: &mut impl Write, tell: &Tell) -> std::io::Result<()> {
    let mut b = Vec::with_capacity(24);
    let op = match tell {
        Tell::Library(ok) => {
            b.push(u8::from(*ok));
            LIBRARY
        }
        Tell::Loaded => LOADED,
        Tell::Failed(why) => {
            b.extend_from_slice(words(why).as_bytes());
            FAILED
        }
        Tell::Prop { id, value } => {
            b.extend_from_slice(&id.to_le_bytes());
            let (kind, bits) = match *value {
                Value::None => (0, 0),
                Value::Flag(v) => (1, u64::from(v)),
                Value::Int(v) => (2, v as u64),
                Value::Double(v) => (3, v.to_bits()),
            };
            b.push(kind);
            b.extend_from_slice(&bits.to_le_bytes());
            PROP
        }
        Tell::Frame { slot, w, h, stride } => {
            b.push(*slot);
            for v in [w, h, stride] {
                b.extend_from_slice(&v.to_le_bytes());
            }
            FRAME
        }
        Tell::Done(seq) => {
            b.extend_from_slice(&seq.to_le_bytes());
            DONE
        }
    };
    crate::worker::write_frame(w, op, &b)
}

/// A failure's words, cut to what's worth showing.
fn words(why: &str) -> &str {
    match why.char_indices().nth(MAX_WORDS) {
        Some((at, _)) => &why[..at],
        None => why,
    }
}

pub(super) fn tell_of(op: u8, payload: &[u8]) -> Option<Tell> {
    let mut f = Fields(payload);
    match op {
        LIBRARY => {
            let ok = f.u8()?;
            f.end(Tell::Library(ok != 0))
        }
        LOADED => f.end(Tell::Loaded),
        FAILED => Some(Tell::Failed(words(&String::from_utf8_lossy(payload)).to_string())),
        PROP => {
            let (id, kind, bits) = (f.u64()?, f.u8()?, f.u64()?);
            let value = match kind {
                0 => Value::None,
                1 => Value::Flag(bits != 0),
                2 => Value::Int(bits as i64),
                3 => Value::Double(f64::from_bits(bits)),
                _ => return None,
            };
            f.end(Tell::Prop { id, value })
        }
        FRAME => {
            let tell = Tell::Frame { slot: f.u8()?, w: f.u32()?, h: f.u32()?, stride: f.u32()? };
            f.end(tell)
        }
        DONE => {
            let seq = f.u64()?;
            f.end(Tell::Done(seq))
        }
        _ => None,
    }
}

/// The worker's next message, `None` at its pipe's end or at one that isn't a message.
pub(super) fn next_tell(r: &mut impl Read) -> Option<Tell> {
    let (op, payload) = crate::worker::read_frame_within(r, MAX_TELL).ok()?;
    tell_of(op, &payload)
}

/// Reads up to and through `MAGIC`: whether it came.
pub(super) fn find_magic(r: &mut impl Read) -> bool {
    let mut window = [0u8; 8];
    let mut byte = [0u8];
    for _ in 0..MAX_PREAMBLE + MAGIC.len() {
        if r.read_exact(&mut byte).is_err() {
            return false;
        }
        window.copy_within(1.., 0);
        window[7] = byte[0];
        if &window == MAGIC {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    fn ask_round_trip(ask: Ask) {
        let mut buf = Vec::new();
        send(&mut buf, &ask).unwrap();
        let (op, payload) = crate::worker::read_frame(&mut &buf[..]).unwrap();
        assert_eq!(ask_of(op, payload), Some(ask));
    }

    fn tell_round_trip(tell: Tell) {
        let mut buf = Vec::new();
        super::tell(&mut buf, &tell).unwrap();
        assert_eq!(next_tell(&mut &buf[..]), Some(tell));
    }

    #[test]
    fn every_ask_round_trips() {
        ask_round_trip(Ask::Open { shm: 7, len: 1 << 26, bytes: b"\x1aE\xdf\xa3 a video".to_vec() });
        ask_round_trip(Ask::Open { shm: 0, len: 0, bytes: Vec::new() });
        ask_round_trip(Ask::Size { seq: 3, w: 1600, h: 900 });
        for cmd in [
            Cmd::Play,
            Cmd::Pause,
            Cmd::Seek(2.5),
            Cmd::Level(0.25),
            Cmd::Mute(true),
            Cmd::Mute(false),
            Cmd::Speed(1.5),
        ] {
            ask_round_trip(Ask::Cmd { seq: u64::MAX, cmd });
        }
        ask_round_trip(Ask::Release { slot: 1 });
    }

    #[test]
    fn every_tell_round_trips() {
        tell_round_trip(Tell::Library(true));
        tell_round_trip(Tell::Library(false));
        tell_round_trip(Tell::Loaded);
        tell_round_trip(Tell::Failed("unrecognized file format".into()));
        for value in [Value::None, Value::Flag(true), Value::Int(-480), Value::Double(4.008)] {
            tell_round_trip(Tell::Prop { id: 9, value });
        }
        tell_round_trip(Tell::Frame { slot: 0, w: 1600, h: 900, stride: 6400 });
        tell_round_trip(Tell::Done(41));
    }

    #[test]
    fn what_isnt_a_message_is_refused() {
        assert_eq!(tell_of(99, &[]), None, "unknown");
        assert_eq!(tell_of(LOADED, &[0]), None, "something after it");
        assert_eq!(tell_of(DONE, &[1, 2, 3]), None, "cut short");
        assert_eq!(tell_of(PROP, &[0; 17].iter().copied().chain([9]).collect::<Vec<_>>()), None, "too long");
        let mut bad_kind = 1u64.to_le_bytes().to_vec();
        bad_kind.push(7);
        bad_kind.extend_from_slice(&[0; 8]);
        assert_eq!(tell_of(PROP, &bad_kind), None, "no such value");
        assert_eq!(ask_of(CMD, vec![0; 8].into_iter().chain([9]).chain([0; 8]).collect()), None, "no such command");
        assert_eq!(ask_of(OPEN, vec![0; 15]), None, "too short for its fields");
        // A worker claiming a huge message isn't read.
        let mut lie = vec![FAILED];
        lie.extend_from_slice(&(MAX_TELL + 1).to_le_bytes());
        lie.extend_from_slice(&[b'x'; 64]);
        assert_eq!(next_tell(&mut &lie[..]), None);
        assert_eq!(next_tell(&mut &[][..]), None, "the pipe's end");
    }

    #[test]
    fn a_failures_words_are_cut() {
        let long = "é".repeat(MAX_WORDS * 2);
        let Some(Tell::Failed(why)) = tell_of(FAILED, long.as_bytes()) else { panic!() };
        assert_eq!(why.chars().count(), MAX_WORDS);
        let mut buf = Vec::new();
        tell(&mut buf, &Tell::Failed(long)).unwrap();
        assert!(buf.len() < 9 + MAX_WORDS * 2 + 1);
    }

    #[test]
    fn what_comes_before_the_magic_is_skipped() {
        let mut stream = b"\nrunning 1 test\n".to_vec();
        stream.extend_from_slice(MAGIC);
        tell(&mut stream, &Tell::Library(true)).unwrap();
        let mut r = &stream[..];
        assert!(find_magic(&mut r));
        assert_eq!(next_tell(&mut r), Some(Tell::Library(true)));
        assert!(!find_magic(&mut &b"no magic here"[..]));
        assert!(!find_magic(&mut &vec![0u8; MAX_PREAMBLE + 64][..]), "not forever");
    }
}
