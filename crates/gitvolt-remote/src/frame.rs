//! The pipe's frames. One frame: a `u32` length (little endian) of what follows, a kind byte, a
//! `u32` id, the payload. A message (a request, a reply, an event) is one frame, or several when it's
//! over [`CHUNK`]: each but the last has [`MORE`] set, and the writer sends other messages' frames
//! between them ([`crate::outbox`]), so a small reply never waits behind a big one. A message over
//! [`COMPRESS_OVER`] is zstd-compressed whole, before it's cut, when that makes it smaller; each of
//! its frames has [`COMPRESSED`] set.

use std::collections::{HashMap, HashSet};
use std::io::{self, Read};
use tokio::io::{AsyncRead, AsyncReadExt};

/// Length, kind and id.
pub const HEADER: usize = 9;
/// The most payload one frame carries.
pub const CHUNK: usize = 64 * 1024;
/// Smaller messages go as they are.
pub const COMPRESS_OVER: usize = 1024;
/// zstd's level: the graph at 3 is within 20 % of 19's size, at a fraction of the time.
const LEVEL: i32 = 3;
/// Past this a message is refused, reassembled or decompressed: a corrupt stream must not allocate
/// without bound. A `blobBytes` reply is the biggest there is.
pub const MAX_MESSAGE: usize = 1 << 30;

/// The kind byte's flags.
pub const COMPRESSED: u8 = 0x80;
pub const MORE: u8 = 0x40;
const KIND: u8 = 0x3f;

/// What a message is. App → agent: `Welcome`, `Request`, `Control`, `CallJson`, `CallError`;
/// agent → app: `Hello`, `Json`, `Bytes`, `Error`, `Event`, `Call`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Kind {
    /// The agent's first message: `proto::Hello` (id 0).
    Hello = 1,
    /// The app's answer to it: `proto::Welcome` (id 0). Nothing else is read before it.
    Welcome = 2,
    /// A `Request` as JSON, exactly what `Api::call` takes; its reply has the same id.
    Request = 3,
    /// A `proto::Control` (id 0): no reply.
    Control = 4,
    /// A request's JSON reply.
    Json = 5,
    /// A request's bytes reply (`blobBytes`), as they are.
    Bytes = 6,
    /// A request's `GbError`; with id 0, the agent's refusal of the whole connection.
    Error = 7,
    /// An `AppEvent` (id 0).
    Event = 8,
    /// The agent asks the app: a `proto::Call`, with the agent's own id.
    Call = 9,
    /// The app's JSON answer to a call.
    CallJson = 10,
    /// The app's `GbError` for a call.
    CallError = 11,
}

impl Kind {
    pub fn from_byte(b: u8) -> Option<Kind> {
        use Kind::*;
        [Hello, Welcome, Request, Control, Json, Bytes, Error, Event, Call, CallJson, CallError]
            .into_iter()
            .find(|k| *k as u8 == b & KIND)
    }
}

/// One frame as read: its kind byte (flags included), id and payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub kind: u8,
    pub id: u32,
    pub payload: Vec<u8>,
}

/// A whole message: reassembled and decompressed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub kind: Kind,
    pub id: u32,
    pub payload: Vec<u8>,
}

/// The next frame, or `None` at a clean end of the stream (between frames).
pub async fn read_frame<R: AsyncRead + Unpin>(r: &mut R) -> io::Result<Option<Frame>> {
    let mut len = [0u8; 4];
    match r.read_exact(&mut len).await {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let len = u32::from_le_bytes(len) as usize;
    if !(HEADER - 4..=HEADER - 4 + CHUNK).contains(&len) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, format!("bad frame length {len}")));
    }
    let mut head = [0u8; HEADER - 4];
    r.read_exact(&mut head).await?;
    let mut payload = vec![0u8; len - (HEADER - 4)];
    r.read_exact(&mut payload).await?;
    Ok(Some(Frame { kind: head[0], id: u32::from_le_bytes([head[1], head[2], head[3], head[4]]), payload }))
}

/// Appends one frame to `out`.
pub fn put_frame(out: &mut Vec<u8>, kind: u8, id: u32, payload: &[u8]) {
    debug_assert!(payload.len() <= CHUNK);
    out.extend_from_slice(&((HEADER - 4 + payload.len()) as u32).to_le_bytes());
    out.push(kind);
    out.extend_from_slice(&id.to_le_bytes());
    out.extend_from_slice(payload);
}

/// A message on its way out: compressed if that pays, then sent a chunk at a time.
pub struct Outgoing {
    pub(crate) kind: Kind,
    pub(crate) id: u32,
    data: Vec<u8>,
    compressed: bool,
    sent: usize,
    /// Messages with the same key replace each other while queued (`Outbox::send_latest`).
    pub(crate) key: Option<u64>,
}

impl Outgoing {
    pub fn new(kind: Kind, id: u32, payload: Vec<u8>) -> Self {
        let (data, compressed) = match payload.len() > COMPRESS_OVER {
            true => match zstd::bulk::compress(&payload, LEVEL) {
                Ok(z) if z.len() < payload.len() => (z, true),
                _ => (payload, false),
            },
            false => (payload, false),
        };
        Outgoing { kind, id, data, compressed, sent: 0, key: None }
    }

    /// Bytes on the wire, headers included.
    pub fn wire_len(&self) -> usize {
        self.data.len() + self.data.len().div_ceil(CHUNK).max(1) * HEADER
    }

    pub(crate) fn started(&self) -> bool {
        self.sent > 0
    }

    /// Appends its next frame to `out`; `true` once that was the last.
    pub fn next_frame(&mut self, out: &mut Vec<u8>) -> bool {
        let end = (self.sent + CHUNK).min(self.data.len());
        let last = end == self.data.len();
        let flags = if self.compressed { COMPRESSED } else { 0 } | if last { 0 } else { MORE };
        put_frame(out, self.kind as u8 | flags, self.id, &self.data[self.sent..end]);
        // An empty message still sends its one frame: `sent` moves past the end to say so.
        self.sent = end.max(1);
        last
    }
}

/// Puts chunked messages back together: frames of different messages may come between a
/// message's own. The agent's end takes what the app sends up to [`MAX_MESSAGE`]; the app's end,
/// which doesn't trust the agent, bounds each message by what it is ([`Inbox::push_within`]), and
/// the messages begun and their bytes ([`Inbox::bounded`]).
pub struct Inbox {
    partial: HashMap<(Kind, u32), Vec<u8>>,
    /// The bytes of `partial`'s messages, together.
    held: usize,
    max_partial: usize,
    max_held: usize,
    /// Messages dropped part way ([`Inbox::push_or_drop`]): their next frames are skipped as they come.
    skipping: HashSet<(Kind, u32)>,
}

impl Default for Inbox {
    fn default() -> Self {
        Inbox {
            partial: HashMap::new(),
            held: 0,
            max_partial: usize::MAX,
            max_held: usize::MAX,
            skipping: HashSet::new(),
        }
    }
}

/// What a frame did ([`Inbox::push_or_drop`]).
#[derive(Debug, PartialEq, Eq)]
pub enum Pushed {
    /// Part of a message still coming, or of one dropped.
    Partial,
    Whole(Message),
    /// A message past its limit, or past what the messages begun may hold together: dropped, its frames still to come
    /// skipped. `why` says which.
    Dropped {
        kind: Kind,
        id: u32,
        why: String,
    },
}

impl Inbox {
    /// At most `messages` begun and not finished at once, holding `bytes` together.
    pub fn bounded(messages: usize, bytes: usize) -> Self {
        Inbox { max_partial: messages, max_held: bytes, ..Inbox::default() }
    }

    /// The message this frame completes, if it does.
    pub fn push(&mut self, frame: Frame) -> io::Result<Option<Message>> {
        self.push_within(frame, MAX_MESSAGE)
    }

    /// [`Inbox::push`], refusing a message over `limit` bytes, reassembled or decompressed.
    pub fn push_within(&mut self, frame: Frame, limit: usize) -> io::Result<Option<Message>> {
        match self.push_or_drop(frame, limit)? {
            Pushed::Partial => Ok(None),
            Pushed::Whole(m) => Ok(Some(m)),
            Pushed::Dropped { why, .. } => Err(bad(why)),
        }
    }

    /// [`Inbox::push_within`], dropping a message over `limit` (or one that would take the messages begun past what
    /// they may hold) rather than failing: the reader says so to whoever waits for it, and goes on. More messages begun
    /// at once than allowed still fail, as a malformed stream does.
    pub fn push_or_drop(&mut self, frame: Frame, limit: usize) -> io::Result<Pushed> {
        let kind = Kind::from_byte(frame.kind).ok_or_else(|| bad(format!("unknown frame kind {}", frame.kind)))?;
        let limit = limit.min(MAX_MESSAGE);
        let compressed = frame.kind & COMPRESSED != 0;
        let more = frame.kind & MORE != 0;
        let key = (kind, frame.id);
        if self.skipping.contains(&key) {
            if !more {
                self.skipping.remove(&key);
            }
            return Ok(Pushed::Partial);
        }
        let dropped = |inbox: &mut Inbox, why: String| {
            if more {
                inbox.skipping.insert(key);
            }
            Ok(Pushed::Dropped { kind, id: frame.id, why })
        };
        let payload = match self.partial.remove(&key) {
            None if !more => frame.payload,
            so_far => {
                let begun = so_far.is_some();
                let mut whole = so_far.unwrap_or_default();
                self.held -= whole.len();
                whole.extend_from_slice(&frame.payload);
                if whole.len() > limit {
                    return dropped(self, format!("a {kind:?} message over {limit} bytes"));
                }
                if more {
                    if !begun && self.partial.len() + self.skipping.len() >= self.max_partial {
                        return Err(bad(format!("more than {} messages begun at once", self.max_partial)));
                    }
                    if self.held + whole.len() > self.max_held {
                        return dropped(self, format!("messages begun holding over {} bytes", self.max_held));
                    }
                    self.held += whole.len();
                    self.partial.insert(key, whole);
                    return Ok(Pushed::Partial);
                }
                whole
            }
        };
        if compressed {
            return Ok(match decompress(&payload, limit) {
                Ok(payload) => Pushed::Whole(Message { kind, id: frame.id, payload }),
                Err(e) => Pushed::Dropped { kind, id: frame.id, why: e.to_string() },
            });
        }
        Ok(Pushed::Whole(Message { kind, id: frame.id, payload }))
    }

    /// Forgets a message begun: its frames go nowhere (a reply no request waits for).
    pub fn discard(&mut self, kind: Kind, id: u32) {
        if let Some(gone) = self.partial.remove(&(kind, id)) {
            self.held -= gone.len();
        }
        self.skipping.remove(&(kind, id));
    }

    /// Messages begun and not finished.
    pub fn pending(&self) -> usize {
        self.partial.len()
    }
}

/// zstd's output, never past `limit`: a small frame may claim to unpack to gigabytes.
fn decompress(data: &[u8], limit: usize) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    zstd::stream::read::Decoder::new(data)?.take(limit as u64 + 1).read_to_end(&mut out)?;
    if out.len() > limit {
        return Err(bad(format!("a message over {limit} bytes once unpacked")));
    }
    Ok(out)
}

fn bad(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames_of(mut m: Outgoing) -> Vec<Frame> {
        let mut wire = Vec::new();
        while !m.next_frame(&mut wire) {}
        let mut r = &wire[..];
        let mut out = Vec::new();
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        while let Some(f) = rt.block_on(read_frame(&mut r)).unwrap() {
            out.push(f);
        }
        out
    }

    fn noise(n: usize) -> Vec<u8> {
        // xorshift: incompressible, and the same every run.
        let mut x = 0x2545_f491_4f6c_dd1du64;
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x as u8
            })
            .collect()
    }

    #[test]
    fn a_small_message_is_one_plain_frame() {
        let frames = frames_of(Outgoing::new(Kind::Json, 7, b"{\"a\":1}".to_vec()));
        assert_eq!(frames, vec![Frame { kind: Kind::Json as u8, id: 7, payload: b"{\"a\":1}".to_vec() }]);
    }

    #[test]
    fn an_empty_message_still_sends_its_frame() {
        let frames = frames_of(Outgoing::new(Kind::Json, 1, Vec::new()));
        assert_eq!(frames.len(), 1);
        let msg = Inbox::default().push(frames[0].clone()).unwrap().unwrap();
        assert_eq!((msg.kind, msg.id, msg.payload.len()), (Kind::Json, 1, 0));
    }

    #[test]
    fn a_compressible_message_over_1_kb_goes_compressed() {
        let json = serde_json::to_vec(&vec!["refs/heads/topic"; 500]).unwrap();
        let out = Outgoing::new(Kind::Json, 3, json.clone());
        assert!(out.wire_len() < json.len() / 10, "{} of {}", out.wire_len(), json.len());
        let frames = frames_of(out);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].kind, Kind::Json as u8 | COMPRESSED);
        let msg = Inbox::default().push(frames[0].clone()).unwrap().unwrap();
        assert_eq!(msg.payload, json);
    }

    #[test]
    fn an_incompressible_message_goes_as_it_is() {
        let bytes = noise(4000);
        let frames = frames_of(Outgoing::new(Kind::Bytes, 3, bytes.clone()));
        assert_eq!(frames[0].kind, Kind::Bytes as u8);
        assert_eq!(frames[0].payload, bytes);
    }

    #[test]
    fn a_big_message_is_cut_in_64_kb_chunks_and_put_back_together() {
        let bytes = noise(3 * CHUNK + 5);
        let frames = frames_of(Outgoing::new(Kind::Bytes, 9, bytes.clone()));
        assert_eq!(frames.iter().map(|f| f.payload.len()).collect::<Vec<_>>(), [CHUNK, CHUNK, CHUNK, 5]);
        assert!(frames[..3].iter().all(|f| f.kind & MORE != 0));
        assert_eq!(frames[3].kind & MORE, 0);
        let mut inbox = Inbox::default();
        for f in &frames[..3] {
            assert_eq!(inbox.push(f.clone()).unwrap(), None);
        }
        assert_eq!(inbox.pending(), 1);
        assert_eq!(inbox.push(frames[3].clone()).unwrap().unwrap().payload, bytes);
        assert_eq!(inbox.pending(), 0);
    }

    #[test]
    fn interleaved_messages_are_each_put_back_together() {
        let big = noise(2 * CHUNK);
        let mut a = frames_of(Outgoing::new(Kind::Bytes, 1, big.clone())).into_iter();
        let small = frames_of(Outgoing::new(Kind::Json, 2, b"null".to_vec()));
        let mut inbox = Inbox::default();
        assert_eq!(inbox.push(a.next().unwrap()).unwrap(), None);
        let s = inbox.push(small[0].clone()).unwrap().unwrap();
        assert_eq!((s.id, s.payload), (2, b"null".to_vec()));
        assert_eq!(inbox.push(a.next().unwrap()).unwrap().unwrap().payload, big);
    }

    #[test]
    fn a_compressed_big_message_is_decompressed_once_whole() {
        // Hex digits: half their size compressed, so still several chunks.
        let hex: Vec<String> =
            noise(200_000).chunks(20).map(|c| c.iter().map(|b| format!("{b:02x}")).collect()).collect();
        let json = serde_json::to_vec(&hex).unwrap();
        let frames = frames_of(Outgoing::new(Kind::Json, 4, json.clone()));
        assert!(frames.len() >= 2 && frames.iter().all(|f| f.kind & COMPRESSED != 0), "{}", frames.len());
        let mut inbox = Inbox::default();
        let mut got = None;
        for f in frames {
            got = inbox.push(f).unwrap();
        }
        assert_eq!(got.unwrap().payload, json);
    }

    #[tokio::test]
    async fn a_clean_end_is_none_and_a_cut_frame_or_bad_length_an_error() {
        let mut empty: &[u8] = &[];
        assert_eq!(read_frame(&mut empty).await.unwrap(), None);
        let mut wire = Vec::new();
        put_frame(&mut wire, Kind::Json as u8, 1, b"abc");
        let mut cut = &wire[..wire.len() - 1];
        assert!(read_frame(&mut cut).await.is_err());
        let mut huge: &[u8] = &[0xff, 0xff, 0xff, 0x7f, 5, 0, 0, 0, 0];
        assert_eq!(read_frame(&mut huge).await.unwrap_err().kind(), io::ErrorKind::InvalidData);
    }

    /// A bomb: one small frame that unpacks past the limit is refused without unpacking it all.
    #[test]
    fn a_compressed_message_unpacking_past_its_limit_is_refused() {
        let big = vec![b'a'; 8 << 20];
        let z = zstd::bulk::compress(&big, LEVEL).unwrap();
        assert!(z.len() < CHUNK, "{}", z.len());
        let frame = Frame { kind: Kind::Event as u8 | COMPRESSED, id: 0, payload: z };
        let err = Inbox::default().push_within(frame.clone(), 1 << 20).unwrap_err();
        assert!(err.to_string().contains("once unpacked"), "{err}");
        assert_eq!(Inbox::default().push(frame).unwrap().unwrap().payload.len(), big.len(), "within the agent's");
    }

    /// Messages begun and never finished: past the count, or the bytes held, the pipe is refused; a discarded one
    /// gives its bytes back.
    #[test]
    fn messages_begun_are_bounded_by_count_and_bytes() {
        let part = |id| Frame { kind: Kind::Json as u8 | MORE, id, payload: vec![0; CHUNK] };
        let mut inbox = Inbox::bounded(3, 4 * CHUNK);
        for id in 1..=3 {
            assert_eq!(inbox.push(part(id)).unwrap(), None);
        }
        assert!(inbox.push(part(4)).unwrap_err().to_string().contains("more than 3 messages"));
        let mut inbox = Inbox::bounded(10, 3 * CHUNK);
        for _ in 0..3 {
            assert_eq!(inbox.push(part(1)).unwrap(), None);
        }
        inbox.discard(Kind::Json, 1);
        assert_eq!(inbox.pending(), 0);
        for id in 1..=3 {
            assert_eq!(inbox.push(part(id)).unwrap(), None);
        }
        assert!(inbox.push(part(1)).unwrap_err().to_string().contains("holding over"));
        let small = Frame { kind: Kind::Event as u8 | MORE, id: 0, payload: vec![0; CHUNK] };
        assert!(Inbox::default().push_within(small.clone(), 100).is_err(), "over its own limit");
    }

    /// `push_or_drop`: a message past its limit, or one that would take the messages begun past their bytes, is
    /// dropped once, its next frames skipped, its bytes given back; the next message of the same id comes whole.
    #[test]
    fn a_message_too_big_is_dropped_and_its_frames_skipped() {
        let part = |kind: Kind, id, more| Frame {
            kind: kind as u8 | if more { MORE } else { 0 },
            id,
            payload: vec![b' '; CHUNK],
        };
        let mut inbox = Inbox::bounded(4, 3 * CHUNK);
        assert_eq!(inbox.push_or_drop(part(Kind::Error, 5, true), CHUNK).unwrap(), Pushed::Partial);
        let Pushed::Dropped { kind, id, .. } = inbox.push_or_drop(part(Kind::Error, 5, true), CHUNK).unwrap() else {
            panic!("dropped")
        };
        assert_eq!((kind, id, inbox.pending()), (Kind::Error, 5, 0));
        assert_eq!(inbox.push_or_drop(part(Kind::Error, 5, true), CHUNK).unwrap(), Pushed::Partial, "skipped");
        assert_eq!(inbox.push_or_drop(part(Kind::Error, 5, false), CHUNK).unwrap(), Pushed::Partial, "its last");
        let next = Frame { kind: Kind::Error as u8, id: 5, payload: b"{}".to_vec() };
        assert!(matches!(inbox.push_or_drop(next, CHUNK).unwrap(), Pushed::Whole(m) if m.payload == b"{}"));

        for id in [1, 2] {
            assert_eq!(inbox.push_or_drop(part(Kind::Bytes, id, true), usize::MAX).unwrap(), Pushed::Partial);
        }
        assert_eq!(inbox.push_or_drop(part(Kind::Bytes, 1, true), usize::MAX).unwrap(), Pushed::Partial);
        let held = inbox.push_or_drop(part(Kind::Bytes, 2, true), usize::MAX).unwrap();
        assert!(matches!(held, Pushed::Dropped { id: 2, ref why, .. } if why.contains("holding over")), "{held:?}");
        let last = Frame { kind: Kind::Bytes as u8, id: 1, payload: b"end".to_vec() };
        assert!(
            matches!(inbox.push_or_drop(last, usize::MAX).unwrap(), Pushed::Whole(m) if m.payload.len() == 2 * CHUNK + 3)
        );
    }

    #[test]
    fn an_unknown_kind_is_refused() {
        let err = Inbox::default().push(Frame { kind: 0x3e, id: 0, payload: Vec::new() }).unwrap_err();
        assert!(err.to_string().contains("unknown frame kind"), "{err}");
    }
}
