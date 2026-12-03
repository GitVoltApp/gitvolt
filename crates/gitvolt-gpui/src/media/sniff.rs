//! What a sound or a video is, from its extension and its first bytes: WAV, FLAC and MP4 durations, codecs and channels.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Audio,
    Video,
    Font,
}

/// By extension; the core's `MEDIA_EXTENSIONS` is the same list.
pub(crate) fn media_of(path: &str) -> Option<(Kind, &'static str)> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    Some(match ext.as_str() {
        "mp3" => (Kind::Audio, "audio/mpeg"),
        "wav" => (Kind::Audio, "audio/wav"),
        "flac" => (Kind::Audio, "audio/flac"),
        "ogg" | "oga" => (Kind::Audio, "audio/ogg"),
        "opus" => (Kind::Audio, "audio/ogg; codecs=opus"),
        "m4a" => (Kind::Audio, "audio/mp4"),
        "aac" => (Kind::Audio, "audio/aac"),
        "weba" => (Kind::Audio, "audio/webm"),
        "webm" => (Kind::Video, "video/webm"),
        "ogv" => (Kind::Video, "video/ogg"),
        "mp4" | "m4v" => (Kind::Video, "video/mp4"),
        "mov" => (Kind::Video, "video/quicktime"),
        "ttf" => (Kind::Font, "font/ttf"),
        "otf" => (Kind::Font, "font/otf"),
        "woff" => (Kind::Font, "font/woff"),
        "woff2" => (Kind::Font, "font/woff2"),
        _ => return None,
    })
}

const FOURCC: [(&[u8; 4], &str); 6] =
    [(b"avc1", "H.264"), (b"avc3", "H.264"), (b"hvc1", "HEVC"), (b"hev1", "HEVC"), (b"av01", "AV1"), (b"vp09", "VP9")];

const SCAN: usize = 4 << 20;

/// The video codec an MP4 or QuickTime file names, or `None`.
pub(crate) fn video_codec(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() < 12 || &bytes[4..8] != b"ftyp" {
        return None;
    }
    let find = |part: &[u8]| part.windows(4).find_map(|w| FOURCC.iter().find(|(c, _)| *c == w).map(|(_, n)| *n));
    find(&bytes[..bytes.len().min(SCAN)])
        .or_else(|| (bytes.len() > SCAN).then(|| find(&bytes[bytes.len().saturating_sub(SCAN).max(SCAN)..])).flatten())
}

/// What the note names: the codec, else the container.
pub(crate) fn video_format(mime: &str, codec: Option<&str>) -> String {
    if let Some(c) = codec {
        return c.to_string();
    }
    match mime {
        "video/mp4" => "MP4",
        "video/quicktime" => "QuickTime",
        "video/webm" => "WebM",
        "video/ogg" | "audio/ogg" => "Ogg",
        "audio/mpeg" => "MP3",
        "audio/wav" => "WAV",
        "audio/flac" => "FLAC",
        "audio/ogg; codecs=opus" => "Opus",
        "audio/mp4" => "MP4 audio",
        "audio/aac" => "AAC",
        "audio/webm" => "WebM",
        other => other,
    }
    .to_string()
}

fn u16_le(b: &[u8], at: usize) -> Option<u32> {
    Some(u16::from_le_bytes([*b.get(at)?, *b.get(at + 1)?]) as u32)
}

fn u32_le(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

pub(super) fn u32_be(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn seconds(s: f64) -> String {
    if s < 60. { format!("{s:.1} s") } else { format!("{}:{:02}", (s / 60.) as u64, (s % 60.) as u64) }
}

fn channels(n: u32) -> String {
    match n {
        1 => "mono".into(),
        2 => "stereo".into(),
        n => format!("{n} channels"),
    }
}

/// A WAV's rate, channels and length, from its chunks.
fn wav_info(b: &[u8]) -> Option<String> {
    if b.get(..4)? != b"RIFF" || b.get(8..12)? != b"WAVE" {
        return None;
    }
    let (mut at, mut fmt, mut data) = (12usize, None, None);
    // Chunks to the end, at most a few: a file of a million empty chunks isn't walked.
    for _ in 0..64 {
        let (id, len) = (b.get(at..at + 4)?, u32_le(b, at + 4)? as usize);
        match id {
            b"fmt " => fmt = Some((u16_le(b, at + 10)?, u32_le(b, at + 12)?, u32_le(b, at + 16)?)),
            b"data" => data = Some(len),
            _ => {}
        }
        if fmt.is_some() && data.is_some() {
            break;
        }
        at = at.checked_add(8)?.checked_add(len + (len & 1))?;
    }
    let (ch, rate, per_sec) = fmt?;
    let mut parts = vec![format!("{rate} Hz"), channels(ch)];
    if let Some(d) = data.filter(|_| per_sec > 0) {
        parts.insert(0, seconds(d as f64 / per_sec as f64));
    }
    Some(parts.join(" · "))
}

/// A FLAC's STREAMINFO.
fn flac_info(b: &[u8]) -> Option<String> {
    if b.get(..4)? != b"fLaC" {
        return None;
    }
    let s = b.get(8..26)?;
    let rate = ((s[10] as u32) << 12) | ((s[11] as u32) << 4) | ((s[12] as u32) >> 4);
    let ch = ((s[12] as u32 >> 1) & 7) + 1;
    let samples = ((s[13] as u64 & 0xf) << 32)
        | ((s[14] as u64) << 24)
        | ((s[15] as u64) << 16)
        | ((s[16] as u64) << 8)
        | s[17] as u64;
    let mut parts = vec![format!("{rate} Hz"), channels(ch)];
    if rate > 0 && samples > 0 {
        parts.insert(0, seconds(samples as f64 / rate as f64));
    }
    Some(parts.join(" · "))
}

/// An MP4's or QuickTime's length and picture size, from its `mvhd` and `tkhd`.
fn mp4_info(b: &[u8]) -> Option<String> {
    if b.get(4..8)? != b"ftyp" {
        return None;
    }
    let window = &b[..b.len().min(SCAN)];
    let find = |tag: &[u8; 4]| window.windows(4).position(|w| w == tag);
    let mut parts = Vec::new();
    if let Some(at) = find(b"mvhd") {
        let version = *b.get(at + 4)?;
        let (scale, duration) = if version == 1 {
            (u32_be(b, at + 24)?, ((u32_be(b, at + 28)? as u64) << 32) | u32_be(b, at + 32)? as u64)
        } else {
            (u32_be(b, at + 16)?, u32_be(b, at + 20)? as u64)
        };
        if scale > 0 {
            parts.push(seconds(duration as f64 / scale as f64));
        }
    }
    if let Some(at) = find(b"tkhd") {
        let version = *b.get(at + 4)?;
        let base = if version == 1 { at + 4 + 88 } else { at + 4 + 76 };
        let (w, h) = (u32_be(b, base)? >> 16, u32_be(b, base + 4)? >> 16);
        if w > 0 && h > 0 {
            parts.push(format!("{w}×{h}"));
        }
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// What a file's bytes say of it, past its format.
pub(super) fn describe(bytes: &[u8]) -> Option<String> {
    wav_info(bytes).or_else(|| flac_info(bytes)).or_else(|| mp4_info(bytes))
}
