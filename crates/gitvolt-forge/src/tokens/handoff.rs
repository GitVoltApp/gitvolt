//! The in-app update's hand-off of the forge tokens, old build to new (macOS, #44).
//!
//! Once the updater has staged the new bundle beside the running one, before it swaps them, the old
//! build, allowed to read its own Keychain item, starts the new binary in a headless receiving mode on
//! one end of a socket pair and sends it the tokens; the new binary saves them as a new item, its own,
//! so it reads them at launch with no prompt; once the swap is done the old build deletes its item
//! (`one_item::OneItem::hand_off`, `finish_hand_off`). Before the swap, so the old build still runs
//! from the bundle on disk, which is what the new one checks it against. Each side
//! checks the other is GitVolt first: the sender its child process before a token goes out, the
//! receiver the process at the socket's other end before it saves anything (`macos`: the running
//! code, by pid or audit token, against GitVolt's designated requirement; never the file on disk,
//! which can be swapped).
//!
//! On the wire: `GVTOKEN1`, the payload's length (4 bytes, big-endian, at most [`MAX_PAYLOAD`]), then
//! the payload, `{"generation":<n>,"tokens":{…}}`. The receiver answers `ok\n` once saved, `no\n`
//! otherwise. Nothing here logs or formats a token: errors say what went wrong, never with the bytes
//! that came in.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{Read, Write};

pub const MAGIC: &[u8; 8] = b"GVTOKEN1";
/// A payload's most: far above any user's tokens, far below anything that would hurt.
pub const MAX_PAYLOAD: u32 = 1 << 20;
/// The most tokens one hand-off carries.
pub const MAX_TOKENS: usize = 4096;
const SAVED: &[u8; 3] = b"ok\n";
const REFUSED: &[u8; 3] = b"no\n";

#[derive(Serialize, Deserialize)]
struct Payload {
    generation: u64,
    tokens: BTreeMap<String, String>,
}

/// The sender's half: `receiver_ok` (the child is GitVolt) before anything is written, then the
/// tokens, then the receiver's answer. `Ok` only once the receiver says they're saved.
pub fn send(
    stream: &mut (impl Read + Write),
    generation: u64,
    tokens: &BTreeMap<String, String>,
    receiver_ok: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    receiver_ok().map_err(|why| format!("the new build isn't GitVolt's: {why}"))?;
    let payload = serde_json::to_vec(&Payload { generation, tokens: tokens.clone() })
        .map_err(|_| "the tokens couldn't be encoded".to_string())?;
    let len = u32::try_from(payload.len()).ok().filter(|n| *n <= MAX_PAYLOAD).ok_or("too many tokens to hand over")?;
    let wrote = stream
        .write_all(MAGIC)
        .and_then(|()| stream.write_all(&len.to_be_bytes()))
        .and_then(|()| stream.write_all(&payload))
        .and_then(|()| stream.flush());
    wrote.map_err(|e| format!("the new build stopped reading: {}", e.kind()))?;
    let mut answer = [0u8; 3];
    stream.read_exact(&mut answer).map_err(|e| format!("the new build didn't answer: {}", e.kind()))?;
    if &answer == SAVED { Ok(()) } else { Err("the new build didn't save them".into()) }
}

/// The receiver's half: the tokens read (bounded), then `sender_ok` (the other end is GitVolt;
/// asked once it has written, so the socket's peer is the writer), then `save`, then the answer.
/// `Ok(n)`: `n` tokens saved. Anything wrong saves nothing and answers `no`.
pub fn receive(
    stream: &mut (impl Read + Write),
    sender_ok: impl FnOnce() -> Result<(), String>,
    save: impl FnOnce(u64, BTreeMap<String, String>) -> Result<(), String>,
) -> Result<usize, String> {
    let result = read_payload(stream).and_then(|p| {
        sender_ok().map_err(|why| format!("the sender isn't GitVolt: {why}"))?;
        let n = p.tokens.len();
        save(p.generation, p.tokens)?;
        Ok(n)
    });
    let answer = if result.is_ok() { SAVED } else { REFUSED };
    // The sender gone by now changes nothing here: what's saved stays (it deletes its own item only on
    // this answer, and the new build reads the highest generation).
    let _ = stream.write_all(answer).and_then(|()| stream.flush());
    result
}

fn read_payload(stream: &mut impl Read) -> Result<Payload, String> {
    let mut magic = [0u8; 8];
    stream.read_exact(&mut magic).map_err(|e| format!("no hand-off came: {}", e.kind()))?;
    if &magic != MAGIC {
        return Err("not a hand-off of GitVolt's tokens".into());
    }
    let mut len = [0u8; 4];
    stream.read_exact(&mut len).map_err(|e| format!("the hand-off stopped: {}", e.kind()))?;
    let len = u32::from_be_bytes(len);
    if len > MAX_PAYLOAD {
        return Err(format!("the hand-off is too big ({len} bytes)"));
    }
    let mut payload = vec![0u8; len as usize];
    stream.read_exact(&mut payload).map_err(|e| format!("the hand-off stopped: {}", e.kind()))?;
    // serde's message can quote what it read: never shown.
    let p: Payload = serde_json::from_slice(&payload).map_err(|_| "the hand-off isn't readable".to_string())?;
    if p.tokens.is_empty() || p.tokens.len() > MAX_TOKENS {
        return Err(format!("the hand-off has {} tokens", p.tokens.len()));
    }
    // The names `OneItem` keeps: `<profile id>/<host>…`, never an item's own; a token is one line.
    let fits = |a: &str, t: &str| {
        a.contains('/')
            && super::one_item::generation_of(a).is_none()
            && !t.is_empty()
            && !t.contains(['\n', '\r', '\0'])
            && !a.contains(['\n', '\r', '\0'])
    };
    if !p.tokens.iter().all(|(a, t)| fits(a, t)) {
        return Err("the hand-off has a token GitVolt doesn't keep".into());
    }
    Ok(p)
}

#[cfg(test)]
mod tests;
