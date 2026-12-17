//! One end's writer: everything it sends goes through one queue, drained by one writer. Each message
//! goes out a frame at a time, round robin, so a small reply waits behind at most one 64 KB chunk of
//! a big one. A message sent with a key (an op's progress) replaces the one with the same key still
//! queued: when the pipe falls behind, only the latest progress goes.
//!
//! That only holds if the queue is the only buffer: a writer that takes megabytes before the pipe
//! does (tokio's `Stdout` keeps up to 2 MiB) would put a small reply behind all of them. The agent
//! writes its stdout with [`Outbox::run_blocking`], on a thread of its own, straight into the pipe.

use crate::frame::{CHUNK, HEADER, Kind, Outgoing};
use std::collections::VecDeque;
use std::io::{self, Write};
use std::sync::{Arc, Condvar, Mutex};
use tokio::io::{AsyncWrite, AsyncWriteExt, BufWriter};
use tokio::sync::Notify;

#[derive(Default)]
pub struct Outbox {
    state: Mutex<State>,
    ready: Notify,
    /// The same, for `run_blocking`.
    ready_blocking: Condvar,
}

/// What the writer does next.
enum Next {
    /// Write this frame (in the buffer given).
    Frame,
    /// Flush, then wait.
    Idle,
    /// Flush, then end.
    Closed,
}

#[derive(Default)]
struct State {
    queue: VecDeque<Outgoing>,
    /// `close`d, or the writer failed: nothing more is queued.
    closed: bool,
}

impl Outbox {
    pub fn new() -> Arc<Self> {
        Arc::default()
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn send(&self, kind: Kind, id: u32, payload: Vec<u8>) {
        self.push(Outgoing::new(kind, id, payload));
    }

    /// Sends it, dropping a message with the same `key` that's still queued and not begun: the
    /// newer one goes at the end, so it never overtakes what was sent before it.
    pub fn send_latest(&self, kind: Kind, id: u32, payload: Vec<u8>, key: u64) {
        let mut out = Outgoing::new(kind, id, payload);
        out.key = Some(key);
        {
            let mut state = self.state();
            state.queue.retain(|m| m.key != Some(key) || m.started());
        }
        self.push(out);
    }

    fn push(&self, out: Outgoing) {
        {
            let mut state = self.state();
            if state.closed {
                return;
            }
            state.queue.push_back(out);
        }
        self.ready.notify_one();
        self.ready_blocking.notify_one();
    }

    /// Messages queued and not fully written.
    pub fn queued(&self) -> usize {
        self.state().queue.len()
    }

    /// No more messages: the writer sends what's queued, then ends.
    pub fn close(&self) {
        self.state().closed = true;
        self.ready.notify_one();
        self.ready_blocking.notify_one();
    }

    /// The head message's next frame into `frame`; a message with more to send goes to the back,
    /// so what was queued meanwhile goes first.
    fn next(&self, frame: &mut Vec<u8>) -> Next {
        let mut state = self.state();
        let Some(mut m) = state.queue.pop_front() else {
            return if state.closed { Next::Closed } else { Next::Idle };
        };
        frame.clear();
        if !m.next_frame(frame) {
            state.queue.push_back(m);
        }
        Next::Frame
    }

    /// A failed write: the other end is gone, and nothing more is sent.
    fn fail(&self) {
        let mut state = self.state();
        state.closed = true;
        state.queue.clear();
    }

    /// The writer: writes frames until `close`, then flushes. Flushes whenever the queue is empty,
    /// so a burst of small messages goes out in one write. An error (the other end went away)
    /// ends it and refuses further messages.
    pub async fn run<W: AsyncWrite + Unpin>(self: Arc<Self>, w: W) -> io::Result<()> {
        let mut w = BufWriter::with_capacity(CHUNK + HEADER, w);
        let mut frame = Vec::with_capacity(CHUNK + HEADER);
        let result = loop {
            match self.next(&mut frame) {
                Next::Frame => {
                    if let Err(e) = w.write_all(&frame).await {
                        break Err(e);
                    }
                }
                Next::Idle => {
                    if let Err(e) = w.flush().await {
                        break Err(e);
                    }
                    // `notify_one` keeps a wakeup for a send that came since `next`.
                    self.ready.notified().await;
                }
                Next::Closed => break w.flush().await,
            }
        };
        if result.is_err() {
            self.fail();
        }
        result
    }

    /// `run` for a blocking writer, on the calling thread (one of its own): each frame is in the
    /// pipe before the next is taken from the queue.
    pub fn run_blocking<W: Write>(self: Arc<Self>, w: W) -> io::Result<()> {
        let mut w = io::BufWriter::with_capacity(CHUNK + HEADER, w);
        let mut frame = Vec::with_capacity(CHUNK + HEADER);
        let result = loop {
            let wrote = match self.next(&mut frame) {
                Next::Frame => w.write_all(&frame),
                Next::Idle => w.flush().map(|_| {
                    let state = self.state();
                    let _waited = self
                        .ready_blocking
                        .wait_while(state, |s| s.queue.is_empty() && !s.closed)
                        .unwrap_or_else(|e| e.into_inner());
                }),
                Next::Closed => break w.flush(),
            };
            if let Err(e) = wrote {
                break Err(e);
            }
        };
        if result.is_err() {
            self.fail();
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::{Inbox, read_frame};

    fn noise(n: usize) -> Vec<u8> {
        let mut x = 0x9e37_79b9_7f4a_7c15u64;
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x as u8
            })
            .collect()
    }

    /// Every frame `outbox` writes once closed, as (kind, id, last of its message).
    async fn drained(outbox: Arc<Outbox>) -> Vec<(Kind, u32, bool)> {
        let (w, mut r) = tokio::io::duplex(1 << 24);
        outbox.close();
        outbox.run(w).await.unwrap();
        let mut out = Vec::new();
        let mut inbox = Inbox::default();
        while let Some(f) = read_frame(&mut r).await.unwrap() {
            let id = f.id;
            let kind = Kind::from_byte(f.kind).unwrap();
            out.push((kind, id, inbox.push(f).unwrap().is_some()));
        }
        out
    }

    #[tokio::test]
    async fn a_small_reply_goes_between_a_big_ones_chunks() {
        let outbox = Outbox::new();
        outbox.send(Kind::Bytes, 1, noise(4 * CHUNK));
        outbox.send(Kind::Json, 2, b"{}".to_vec());
        outbox.send(Kind::Event, 0, b"{\"type\":\"refsUpdated\",\"repo\":1}".to_vec());
        let frames = drained(outbox).await;
        let order: Vec<_> = frames.iter().map(|(_, id, last)| (*id, *last)).collect();
        assert_eq!(order, [(1, false), (2, true), (0, true), (1, false), (1, false), (1, true)]);
    }

    #[tokio::test]
    async fn queued_progress_is_replaced_by_the_latest_at_the_end() {
        let outbox = Outbox::new();
        outbox.send_latest(Kind::Event, 0, b"10%".to_vec(), 7);
        outbox.send_latest(Kind::Event, 0, b"other op".to_vec(), 8);
        outbox.send(Kind::Json, 3, b"reply".to_vec());
        outbox.send_latest(Kind::Event, 0, b"40%".to_vec(), 7);
        assert_eq!(outbox.queued(), 3);
        let (w, mut r) = tokio::io::duplex(1 << 20);
        outbox.close();
        outbox.run(w).await.unwrap();
        let mut payloads = Vec::new();
        while let Some(f) = read_frame(&mut r).await.unwrap() {
            payloads.push(String::from_utf8(f.payload).unwrap());
        }
        assert_eq!(payloads, ["other op", "reply", "40%"]);
    }

    #[tokio::test]
    async fn the_writer_waits_for_messages_and_ends_when_closed() {
        let outbox = Outbox::new();
        let (w, mut r) = tokio::io::duplex(1 << 16);
        let writer = tokio::spawn(outbox.clone().run(w));
        outbox.send(Kind::Json, 1, b"1".to_vec());
        assert_eq!(read_frame(&mut r).await.unwrap().unwrap().id, 1);
        outbox.send(Kind::Json, 2, b"2".to_vec());
        assert_eq!(read_frame(&mut r).await.unwrap().unwrap().id, 2);
        outbox.close();
        writer.await.unwrap().unwrap();
        assert_eq!(read_frame(&mut r).await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_gone_reader_ends_the_writer_and_drops_what_comes_after() {
        let outbox = Outbox::new();
        let (w, r) = tokio::io::duplex(64);
        drop(r);
        outbox.send(Kind::Json, 1, b"lost".to_vec());
        assert!(outbox.clone().run(w).await.is_err());
        outbox.send(Kind::Json, 2, b"also lost".to_vec());
        assert_eq!(outbox.queued(), 0);
    }
}
