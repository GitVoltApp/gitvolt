//! Minimal, version-proof parser for raw git commit objects.

use crate::error::{GbError, GbErrorKind};
use crate::payload::CommitMessage;
use gix::ObjectId;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Signature {
    pub name: String,
    pub email: String,
    /// Unix timestamp, or 0 if the signature line's timestamp couldn't be parsed.
    pub time: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedCommit {
    pub parents: Vec<ObjectId>,
    pub author: Signature,
    pub committer: Signature,
    pub summary: String,
    pub body: String,
    /// Full message: decoded, CRLF normalized to LF, trailing whitespace trimmed.
    pub message: String,
    pub signed: bool,
}

/// UTF-8 if valid, otherwise Latin-1 (which maps every byte and never fails).
pub fn decode_text(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => bytes.iter().map(|&b| b as char).collect(),
    }
}

fn decode_with(encoding: Option<&str>, bytes: &[u8]) -> String {
    match encoding.map(str::to_ascii_lowercase).as_deref() {
        None | Some("utf-8") | Some("utf8") => decode_text(bytes),
        // A legacy encoding git was told about (Shift_JIS, EUC-KR, KOI8-R, windows-1252, ...).
        // ISO-8859-1 labels decode as windows-1252 (the WHATWG mapping, a superset on printable
        // text); an unknown label falls back to Latin-1, which is lossless per byte.
        // The replacement encoding (iso-2022-kr, hz-gb-2312 ...) would turn the whole text into one
        // U+FFFD, and UTF-16 can't be a byte-oriented commit's encoding: both read as Latin-1.
        Some(label) => match encoding_rs::Encoding::for_label_no_replacement(label.trim().as_bytes()) {
            Some(enc) if enc != encoding_rs::UTF_16LE && enc != encoding_rs::UTF_16BE => {
                enc.decode_without_bom_handling(bytes).0.into_owned()
            }
            _ => bytes.iter().map(|&b| b as char).collect(),
        },
    }
}

/// An author or committer line, decoded in the commit's `encoding` (names can be Shift_JIS too).
fn parse_signature(raw: &[u8], encoding: Option<&str>) -> Signature {
    let text = decode_with(encoding, raw);
    let (Some(lt), Some(gt)) = (text.rfind('<'), text.rfind('>')) else {
        return Signature { name: text.trim().to_string(), ..Default::default() };
    };
    let name = text[..lt].trim().to_string();
    let email = text[lt + 1..gt.max(lt + 1)].to_string();
    let time = text[gt + 1..].split_whitespace().next().and_then(|t| t.parse().ok()).unwrap_or(0);
    Signature { name, email, time }
}

/// A full 40-hex (SHA-1) object id sent by the UI: the only kind this gix build (without its
/// `sha256` feature) can represent. Abbreviations and everything else (for example text starting
/// with `-`, which git would read as an option) are rejected, so a parsed id is always safe to
/// pass to git as an argument.
pub fn parse_oid(s: &str) -> Result<ObjectId, GbError> {
    if s.len() != 40 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(GbError::new(GbErrorKind::InvalidInput, format!("not a full object id: {s:?}")));
    }
    ObjectId::from_hex(s.as_bytes())
        .map_err(|e| GbError::new(GbErrorKind::InvalidInput, format!("bad object id {s:?}: {e}")))
}

pub fn parse_commit(raw: &[u8]) -> Result<ParsedCommit, GbError> {
    let split = raw.windows(2).position(|w| w == b"\n\n");
    let (headers, message) = match split {
        Some(i) => (&raw[..i], &raw[i + 2..]),
        None => (raw, &b""[..]),
    };
    let mut parents = Vec::new();
    // Kept raw until the `encoding` header has been read, wherever it sits among the headers.
    let (mut author_raw, mut committer_raw): (&[u8], &[u8]) = (b"", b"");
    let mut encoding: Option<String> = None;
    let mut signed = false;
    for line in headers.split(|b| *b == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.first() == Some(&b' ') {
            continue; // continuation of a multi-line header (gpgsig, mergetag)
        }
        let (key, value) = match line.iter().position(|b| *b == b' ') {
            Some(i) => (&line[..i], &line[i + 1..]),
            None => (line, &b""[..]),
        };
        match key {
            b"parent" => parents
                .push(ObjectId::from_hex(value).map_err(|e| GbError::other(format!("bad parent id in commit: {e}")))?),
            b"author" => author_raw = value,
            b"committer" => committer_raw = value,
            b"encoding" => encoding = Some(decode_text(value)),
            b"gpgsig" | b"gpgsig-sha256" => signed = true,
            _ => {}
        }
    }
    let author = parse_signature(author_raw, encoding.as_deref());
    let committer = parse_signature(committer_raw, encoding.as_deref());
    let message = decode_with(encoding.as_deref(), message);
    // CRLF normalized and trailing whitespace trimmed before the "\n\n" summary/body split, so no
    // consumer of the body meets a stray '\r' (the graph crate's split, shared with the demo).
    let (message, summary, body) = gitvolt_graph::split_message(&message);
    Ok(ParsedCommit { parents, author, committer, summary, body, message, signed })
}

/// The full message of commit `id` (a full hex object id), read in-process with gix (read-only).
pub fn read_commit_message(repo: &gix::Repository, id: &str) -> Result<CommitMessage, GbError> {
    let oid = parse_oid(id)?;
    let parsed = parse_commit(&crate::details::read_commit(repo, oid)?)?;
    // Everything after the first line: unlike `ParsedCommit::body`, this keeps the other lines of
    // a multi-line first paragraph.
    let body = parsed.message.split_once('\n').map(|(_, rest)| rest.trim()).unwrap_or("");
    Ok(CommitMessage { id: oid.to_string(), body: body.to_string(), summary: parsed.summary })
}

#[cfg(test)]
mod tests;
