use super::*;
use std::sync::mpsc;

const T1: &str = "glpat-FAKE-handoff-token";
const T2: &str = "ghp_FAKEhandofftoken000000000000000000";

/// One end of an in-memory socket pair.
struct End {
    rx: mpsc::Receiver<Vec<u8>>,
    tx: Option<mpsc::Sender<Vec<u8>>>,
    buf: Vec<u8>,
}

fn pair() -> (End, End) {
    let (a_tx, b_rx) = mpsc::channel();
    let (b_tx, a_rx) = mpsc::channel();
    (End { rx: a_rx, tx: Some(a_tx), buf: Vec::new() }, End { rx: b_rx, tx: Some(b_tx), buf: Vec::new() })
}

impl Read for End {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if self.buf.is_empty() {
            match self.rx.recv() {
                Ok(chunk) => self.buf = chunk,
                Err(_) => return Ok(0),
            }
        }
        let n = out.len().min(self.buf.len());
        out[..n].copy_from_slice(&self.buf[..n]);
        self.buf.drain(..n);
        Ok(n)
    }
}

impl Write for End {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        let tx = self.tx.as_ref().ok_or(std::io::ErrorKind::BrokenPipe)?;
        tx.send(b.to_vec()).map_err(|_| std::io::ErrorKind::BrokenPipe)?;
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A receiver's end fed `bytes` then closed, and what it answered.
fn receive_from(bytes: &[u8], sender_ok: Result<(), String>) -> (Result<usize, String>, Vec<u8>, Option<u64>) {
    let (mut theirs, mut ours) = pair();
    theirs.write_all(bytes).unwrap();
    theirs.tx = None;
    let mut saved = None;
    let r = receive(
        &mut ours,
        || sender_ok,
        |g, _| {
            saved = Some(g);
            Ok(())
        },
    );
    let mut answer = Vec::new();
    while let Ok(chunk) = theirs.rx.try_recv() {
        answer.extend(chunk);
    }
    (r, answer, saved)
}

fn tokens() -> BTreeMap<String, String> {
    [("default/gitlab.example.com", T1), ("work/github.com#42", T2)]
        .iter()
        .map(|(a, t)| (a.to_string(), t.to_string()))
        .collect()
}

fn frame(payload: &[u8]) -> Vec<u8> {
    let mut f = MAGIC.to_vec();
    f.extend((payload.len() as u32).to_be_bytes());
    f.extend(payload);
    f
}

#[test]
fn the_tokens_go_over_and_are_saved_once_both_ends_check() {
    let (mut sender, mut receiver) = pair();
    let got = std::thread::spawn(move || {
        let mut saved = None;
        let n = receive(
            &mut receiver,
            || Ok(()),
            |g, t| {
                saved = Some((g, t));
                Ok(())
            },
        );
        (n, saved)
    });
    send(&mut sender, 5, &tokens(), || Ok(())).unwrap();
    let (n, saved) = got.join().unwrap();
    assert_eq!(n, Ok(2));
    assert_eq!(saved, Some((5, tokens())));
}

#[test]
fn a_receiver_that_isnt_gitvolt_gets_nothing() {
    let (mut sender, mut receiver) = pair();
    let e = send(&mut sender, 0, &tokens(), || Err("its code doesn't satisfy the requirement".into())).unwrap_err();
    assert_eq!(e, "the new build isn't GitVolt's: its code doesn't satisfy the requirement");
    drop(sender);
    let mut sent = Vec::new();
    receiver.read_to_end(&mut sent).unwrap();
    assert!(sent.is_empty(), "not a byte written");
}

#[test]
fn a_sender_that_isnt_gitvolt_plants_nothing() {
    let payload = serde_json::to_vec(&Payload { generation: 9, tokens: tokens() }).unwrap();
    let (r, answer, saved) = receive_from(&frame(&payload), Err("pid 4242's code doesn't satisfy it".into()));
    assert_eq!(r.unwrap_err(), "the sender isn't GitVolt: pid 4242's code doesn't satisfy it");
    assert_eq!((answer.as_slice(), saved), (REFUSED.as_slice(), None));
}

#[test]
fn a_receiver_that_doesnt_save_them_fails_the_hand_off() {
    let (mut sender, mut receiver) = pair();
    let got =
        std::thread::spawn(move || receive(&mut receiver, || Ok(()), |_, _| Err("the keychain is locked".into())));
    assert_eq!(send(&mut sender, 1, &tokens(), || Ok(())).unwrap_err(), "the new build didn't save them");
    assert_eq!(got.join().unwrap().unwrap_err(), "the keychain is locked");
    // Gone without answering.
    let (mut sender, receiver) = pair();
    drop(receiver);
    assert!(send(&mut sender, 1, &tokens(), || Ok(())).unwrap_err().starts_with("the new build stopped reading"));
}

#[test]
fn a_malformed_or_oversized_stream_saves_nothing_and_never_shows_what_came() {
    let good = serde_json::to_vec(&Payload { generation: 1, tokens: tokens() }).unwrap();
    let mut big = MAGIC.to_vec();
    big.extend((MAX_PAYLOAD + 1).to_be_bytes());
    let not_json = format!("{{\"generation\":1,\"tokens\":{{\"default/gitlab.example.com\":{T1}}}}}");
    let wrong_type = format!("{{\"generation\":\"{T1}\",\"tokens\":{{}}}}");
    let cases: Vec<(&str, Vec<u8>, &str)> = vec![
        ("nothing", vec![], "no hand-off came: unexpected end of file"),
        ("another protocol", b"GET / HTTP/1.1\r\n\r\n".to_vec(), "not a hand-off of GitVolt's tokens"),
        ("oversized", big, "the hand-off is too big (1048577 bytes)"),
        ("cut short", frame(&good)[..20].to_vec(), "the hand-off stopped: unexpected end of file"),
        ("not JSON", frame(not_json.as_bytes()), "the hand-off isn't readable"),
        ("a token where a number goes", frame(wrong_type.as_bytes()), "the hand-off isn't readable"),
        ("no tokens", frame(br#"{"generation":1,"tokens":{}}"#), "the hand-off has 0 tokens"),
        (
            "an item's own name",
            frame(format!("{{\"generation\":1,\"tokens\":{{\":tokens.3\":\"{T1}\"}}}}").as_bytes()),
            "the hand-off has a token GitVolt doesn't keep",
        ),
        (
            "a token over two lines",
            frame(format!("{{\"generation\":1,\"tokens\":{{\"default/github.com\":\"{T1}\\n{T2}\"}}}}").as_bytes()),
            "the hand-off has a token GitVolt doesn't keep",
        ),
    ];
    for (what, bytes, want) in cases {
        let (r, answer, saved) = receive_from(&bytes, Ok(()));
        let e = r.unwrap_err();
        assert_eq!(e, want, "{what}");
        assert!(!e.contains(T1) && !e.contains(T2), "{what}: {e}");
        assert_eq!((answer.as_slice(), saved), (REFUSED.as_slice(), None), "{what}");
    }
}

#[test]
fn a_hand_off_too_big_isnt_sent() {
    let huge: BTreeMap<String, String> = (0..40).map(|i| (format!("p/h{i}"), "x".repeat(30_000))).collect();
    let (mut sender, _receiver) = pair();
    assert_eq!(send(&mut sender, 0, &huge, || Ok(())).unwrap_err(), "too many tokens to hand over");
}
