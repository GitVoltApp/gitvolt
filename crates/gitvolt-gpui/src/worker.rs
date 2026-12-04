//! What reads a repository's PDFs and draws its Mermaid: this same binary, in a process of its own, as pdf.js has a Web
//! Worker. Those parsers take untrusted bytes and aren't ours to bound from the inside: a crafted file that loops or
//! allocates without end costs only this process, under its own memory limit, and is killed after a time. The app shows
//! the file couldn't be drawn. One worker to a document; it goes with what holds it. A video's worker
//! (`media/mpv/serve.rs`) is spawned, framed, limited and confined the same way (`worker/confine.rs` on Linux).

#[cfg(target_os = "linux")]
mod confine;
#[cfg(target_os = "linux")]
pub(crate) use confine::confine;

use std::io::{Read, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

const ARG: &str = "--render-worker";
/// The worker's address space, in bytes: room for a big page's canvas and what it holds of the document.
const MEMORY_LIMIT: u64 = 3 << 30;
/// The longest a page or a diagram may take.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const DIAGRAM_TIMEOUT: Duration = Duration::from_secs(10);
/// A diagram's SVG past this isn't a picture anyone reads, and it'd be parsed in the app.
const MAX_SVG_BYTES: usize = 32 << 20;
/// The most pixels a page's canvas gets (web: `maxCanvasPixels`).
const MAX_CANVAS_PIXELS: f64 = 16_777_216.;
/// The longest side of a page's canvas, at any zoom.
const MAX_PAGE_SIDE: f32 = 60_000.;
/// The most a worker's answer to a page can be: its size, then its RGBA, at most a canvas with each side rounded up.
const MAX_PAGE_REPLY: u64 = 8 + 4 * (MAX_CANVAS_PIXELS as u64 + 2 * (MAX_PAGE_SIDE as u64 + 1));
/// An opened PDF's answer: 8 bytes a page, for up to a million pages.
const MAX_OPEN_REPLY: u64 = 8 << 20;
/// Mermaid's `maxTextSize`: a diagram's source past this isn't drawn.
/// mermaid.js's `maxTextSize`, in its UTF-16 units: a longer source is drawn as its own picture saying so.
const MAX_DIAGRAM_UNITS: usize = 50_000;
const TOO_LONG_DIAGRAM: &str = "graph TB;a[Maximum text size in diagram exceeded];style a fill:#faa";

const OP_OPEN_PDF: u8 = 1;
const OP_RENDER_PAGE: u8 = 2;
const OP_MERMAID: u8 = 3;

pub(crate) fn write_frame(w: &mut impl Write, op: u8, payload: &[u8]) -> std::io::Result<()> {
    w.write_all(&[op])?;
    w.write_all(&(payload.len() as u64).to_le_bytes())?;
    w.write_all(payload)?;
    w.flush()
}

pub(crate) fn read_frame(r: &mut impl Read) -> std::io::Result<(u8, Vec<u8>)> {
    // No frame's larger than a canvas, or the largest file the core loads.
    read_frame_within(r, 1 << 30)
}

/// A frame of at most `max` bytes: what the app reads of a worker it doesn't trust to be small.
pub(crate) fn read_frame_within(r: &mut impl Read, max: u64) -> std::io::Result<(u8, Vec<u8>)> {
    let mut head = [0u8; 9];
    r.read_exact(&mut head)?;
    let len = u64::from_le_bytes(head[1..9].try_into().unwrap_or_default());
    if len > max {
        return Err(std::io::Error::other("a frame too large"));
    }
    let mut out = vec![0u8; len as usize];
    r.read_exact(&mut out)?;
    Ok((head[0], out))
}

/// One page's image.
pub(crate) struct PageImage {
    pub(crate) w: u32,
    pub(crate) h: u32,
    /// RGBA, on the paper's white.
    pub(crate) rgba: Vec<u8>,
}

/// The running worker. Each call blocks until its answer: call it off the UI thread, one at a time.
pub(crate) struct Worker {
    child: Arc<Mutex<Child>>,
    stdin: ChildStdin,
    stdout: ChildStdout,
    dead: bool,
}

/// A worker of this binary, of the kind `arg` names; the caller sets its pipes.
pub(crate) fn command(arg: &str) -> std::io::Result<Command> {
    let mut command = Command::new(std::env::current_exe()?);
    command.arg(arg);
    Ok(command)
}

impl Worker {
    pub(crate) fn spawn() -> std::io::Result<Self> {
        Self::of(command(ARG)?)
    }

    /// It past a request's end: killed, or fell over.
    pub(crate) fn is_dead(&self) -> bool {
        self.dead
    }

    pub(crate) fn of(mut command: Command) -> std::io::Result<Self> {
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        let mut child = spawn(command)?;
        let stdin = child.stdin.take().ok_or_else(|| std::io::Error::other("no stdin"))?;
        let stdout = child.stdout.take().ok_or_else(|| std::io::Error::other("no stdout"))?;
        Ok(Self { child: Arc::new(Mutex::new(child)), stdin, stdout, dead: false })
    }

    /// A request and its answer of at most `max` bytes, or the worker's end: past the timeout it's killed, and its pipe
    /// closing ends the read. An answer larger than it can need is a worker that isn't ours any more: killed too.
    fn call(&mut self, op: u8, payload: &[u8], timeout: Duration, max: u64) -> Result<Vec<u8>, String> {
        let (done, wait) = mpsc::channel::<()>();
        let child = self.child.clone();
        let watchdog = std::thread::spawn(move || {
            if wait.recv_timeout(timeout) == Err(mpsc::RecvTimeoutError::Timeout)
                && let Ok(mut c) = child.lock()
            {
                let _ = c.kill();
            }
        });
        let answer = write_frame(&mut self.stdin, op, payload).and_then(|()| read_frame_within(&mut self.stdout, max));
        let _ = done.send(());
        let _ = watchdog.join();
        match answer {
            Ok((0, bytes)) => Ok(bytes),
            Ok((_, why)) => Err(String::from_utf8_lossy(&why).to_string()),
            Err(e) => {
                self.dead = true;
                if let Ok(mut c) = self.child.lock() {
                    let _ = c.kill();
                }
                Err(if e.kind() == std::io::ErrorKind::Other {
                    "its answer was too large".to_string()
                } else {
                    "it took too long or too much memory".to_string()
                })
            }
        }
    }

    /// Opens a PDF: each page's size in points. `Err`: why it can't be.
    pub(crate) fn open_pdf(&mut self, bytes: &[u8]) -> Result<Vec<(f32, f32)>, String> {
        let answer = self.call(OP_OPEN_PDF, bytes, REQUEST_TIMEOUT, MAX_OPEN_REPLY)?;
        Ok(answer
            .as_chunks::<8>()
            .0
            .iter()
            .map(|c| (f32::from_le_bytes([c[0], c[1], c[2], c[3]]), f32::from_le_bytes([c[4], c[5], c[6], c[7]])))
            .collect())
    }

    pub(crate) fn render_page(&mut self, page: u32, scale: f32) -> Result<PageImage, String> {
        let mut req = page.to_le_bytes().to_vec();
        req.extend_from_slice(&scale.to_le_bytes());
        let answer = self.call(OP_RENDER_PAGE, &req, REQUEST_TIMEOUT, MAX_PAGE_REPLY)?;
        if answer.len() < 8 {
            return Err("no page".to_string());
        }
        let w = u32::from_le_bytes([answer[0], answer[1], answer[2], answer[3]]);
        let h = u32::from_le_bytes([answer[4], answer[5], answer[6], answer[7]]);
        Ok(PageImage { w, h, rgba: answer[8..].to_vec() })
    }

    /// A diagram's SVG.
    pub(crate) fn mermaid(&mut self, source: &str, dark: bool) -> Result<String, String> {
        let source = if source.len() > MAX_DIAGRAM_UNITS && source.encode_utf16().nth(MAX_DIAGRAM_UNITS).is_some() {
            TOO_LONG_DIAGRAM
        } else {
            source
        };
        let mut req = vec![u8::from(dark)];
        req.extend_from_slice(source.as_bytes());
        let answer = self.call(OP_MERMAID, &req, DIAGRAM_TIMEOUT, MAX_SVG_BYTES as u64)?;
        String::from_utf8(answer).map_err(|_| "it isn't an SVG".to_string())
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        if let Ok(mut c) = self.child.lock() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// Starts a worker. Linux ends a confined worker with the thread that started it (`PR_SET_PDEATHSIG`), and a pool's
/// threads come and go: there every worker is started from one thread that lasts as long as the app.
fn spawn(mut command: Command) -> std::io::Result<Child> {
    #[cfg(target_os = "linux")]
    {
        type Ask = (Command, mpsc::Sender<std::io::Result<Child>>);
        static SPAWNER: std::sync::OnceLock<Option<mpsc::Sender<Ask>>> = std::sync::OnceLock::new();
        let spawner = SPAWNER.get_or_init(|| {
            let (tx, rx) = mpsc::channel::<Ask>();
            let thread = std::thread::Builder::new().name("worker-spawn".into()).spawn(move || {
                for (mut command, reply) in rx {
                    let _ = reply.send(command.spawn());
                }
            });
            thread.is_ok().then_some(tx)
        });
        if let Some(spawner) = spawner {
            let (reply, answer) = mpsc::channel();
            spawner.send((command, reply)).map_err(|_| std::io::Error::other("no spawner"))?;
            return answer.recv().map_err(|_| std::io::Error::other("no spawner"))?;
        }
    }
    command.spawn()
}

// The child's side.

/// macOS takes the address-space limit but doesn't enforce it: there the worker is bounded by its timeout alone.
#[cfg(unix)]
pub(crate) fn limit_memory() {
    use rustix::process::{Resource, Rlimit, setrlimit};
    // An address space it can't pass, and no core dump.
    setrlimit(Resource::As, Rlimit { current: Some(MEMORY_LIMIT), maximum: Some(MEMORY_LIMIT) }).ok();
    setrlimit(Resource::Core, Rlimit { current: Some(0), maximum: Some(0) }).ok();
}

/// Windows has no address-space limit: a job of the worker's own caps the memory it commits. The job lasts as long as the
/// process; when it can't be had, the worker is bounded by its timeout alone.
#[cfg(windows)]
pub(crate) fn limit_memory() {
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION,
        JOB_OBJECT_LIMIT_PROCESS_MEMORY, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };
    use windows::Win32::System::Threading::GetCurrentProcess;
    use windows::core::PCWSTR;
    // No crash dialog on a fault, as no core dump on Unix.
    let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    info.BasicLimitInformation.LimitFlags =
        JOB_OBJECT_LIMIT_PROCESS_MEMORY | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
    info.ProcessMemoryLimit = MEMORY_LIMIT as usize;
    let size = std::mem::size_of_val(&info) as u32;
    // SAFETY: an unnamed job with the default security, checked; the limits struct is the size given and outlives the call
    // that reads it.
    unsafe {
        let Ok(job) = CreateJobObjectW(None, PCWSTR::null()) else { return };
        if SetInformationJobObject(job, JobObjectExtendedLimitInformation, (&raw const info).cast(), size).is_ok() {
            AssignProcessToJobObject(job, GetCurrentProcess()).ok();
        }
    }
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn limit_memory() {}

/// fontconfig's pattern for a standard font's PostScript name (`Helvetica-BoldOblique`: `Helvetica:bold:italic`), as
/// Chromium asks fontconfig for the family pdf.js names on the canvas; `None` for Symbol and Dingbats, which keep hayro's.
fn system_pattern(postscript: &str) -> Option<String> {
    let (family, style) = postscript.split_once('-').unwrap_or((postscript, ""));
    let family = match family {
        "Helvetica" | "Courier" => family,
        "Times" => "Times",
        _ => return None,
    };
    let mut pattern = family.to_string();
    if style.contains("Bold") {
        pattern.push_str(":bold");
    }
    if style.contains("Italic") || style.contains("Oblique") {
        pattern.push_str(":italic");
    }
    Some(pattern)
}

/// A font the PDF names but doesn't embed: the system's for that name, as pdf.js gets it in Chromium (the web UI bundles
/// no standard fonts, so its canvas asks fontconfig: Helvetica is Nimbus Sans or Liberation Sans on Linux), else hayro's
/// own (Foxit's). Read once a process.
fn resolve_font(
    query: &hayro::hayro_interpret::font::FontQuery,
) -> Option<(hayro::hayro_interpret::font::FontData, u32)> {
    use hayro::hayro_interpret::font::FontQuery;
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    let standard = match query {
        FontQuery::Standard(s) => *s,
        FontQuery::Fallback(f) => f.pick_standard_font(),
    };
    static SYSTEM: OnceLock<Mutex<HashMap<String, Option<hayro::hayro_interpret::font::FontData>>>> = OnceLock::new();
    let found = system_pattern(standard.postscript_name()).and_then(|pattern| {
        let mut cache = SYSTEM.get_or_init(Mutex::default).lock().ok()?;
        cache
            .entry(pattern.clone())
            .or_insert_with(|| {
                system_font(&pattern).map(|bytes| std::sync::Arc::new(bytes) as hayro::hayro_interpret::font::FontData)
            })
            .clone()
    });
    Some(found.map_or_else(|| standard.get_font_data(), |data| (data, 0)))
}

/// fontconfig's file for `pattern`. Windows and macOS have no fontconfig: there the PDF keeps hayro's fonts, which
/// have the standard ones' metrics.
fn system_font(pattern: &str) -> Option<Vec<u8>> {
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    {
        let o = std::process::Command::new("fc-match").args(["-f", "%{file}", pattern]).output().ok()?;
        std::fs::read(String::from_utf8_lossy(&o.stdout).trim()).ok().filter(|b| b.len() < 32 << 20)
    }
    #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
    {
        let _ = pattern;
        None
    }
}

/// A page's pixels at `scale`, kept under what a canvas gets.
fn draw_page(pdf: &hayro::hayro_syntax::Pdf, page: u32, scale: f32) -> Result<Vec<u8>, String> {
    use hayro::vello_cpu::color::palette::css::WHITE;
    let pages = pdf.pages();
    let p = pages.get(page as usize).ok_or("no such page")?;
    let (w, h) = p.render_dimensions();
    let area = (w as f64 * scale as f64) * (h as f64 * scale as f64);
    let fit = if area > MAX_CANVAS_PIXELS { (MAX_CANVAS_PIXELS / area).sqrt() as f32 } else { 1. };
    let scale = (scale * fit).min(MAX_PAGE_SIDE / w.max(h).max(1.));
    let cache = hayro::RenderCache::new();
    let settings = hayro::hayro_interpret::InterpreterSettings {
        font_resolver: std::sync::Arc::new(resolve_font),
        ..Default::default()
    };
    let render = hayro::RenderSettings::default();
    let pix = hayro::PixmapSettings { x_scale: scale, y_scale: scale, bg_color: WHITE };
    let pixmap = hayro::render(p, &cache, &settings, &render, &pix);
    let (pw, ph) = (pixmap.width() as u32, pixmap.height() as u32);
    let mut out = Vec::with_capacity(8 + (pw * ph * 4) as usize);
    out.extend_from_slice(&pw.to_le_bytes());
    out.extend_from_slice(&ph.to_le_bytes());
    out.extend_from_slice(pixmap.data_as_u8_slice());
    Ok(out)
}

/// The web's messages for pdf.js's `PasswordException`, `InvalidPDFException` and the rest.
fn pdf_open_error(e: &hayro::hayro_syntax::LoadPdfError) -> &'static str {
    use hayro::hayro_syntax::{DecryptionError, LoadPdfError};
    match e {
        LoadPdfError::Decryption(DecryptionError::PasswordProtected) => "This PDF is password-protected",
        LoadPdfError::Invalid => "This file isn't a valid PDF",
        LoadPdfError::Decryption(_) => "This PDF couldn't be opened",
    }
}

fn serve(op: u8, payload: Vec<u8>, pdf: &mut Option<hayro::hayro_syntax::Pdf>) -> Result<Vec<u8>, String> {
    match op {
        OP_OPEN_PDF => {
            let opened = hayro::hayro_syntax::Pdf::new(payload).map_err(|e| pdf_open_error(&e).to_string())?;
            let mut out = Vec::new();
            for p in opened.pages().iter() {
                let (w, h) = p.render_dimensions();
                out.extend_from_slice(&w.to_le_bytes());
                out.extend_from_slice(&h.to_le_bytes());
            }
            *pdf = Some(opened);
            Ok(out)
        }
        OP_RENDER_PAGE => {
            let doc = pdf.as_ref().ok_or("no document")?;
            if payload.len() < 8 {
                return Err("a bad request".to_string());
            }
            let page = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
            let scale = f32::from_le_bytes([payload[4], payload[5], payload[6], payload[7]]);
            draw_page(doc, page, scale)
        }
        OP_MERMAID => {
            let (dark, source) = payload.split_first().ok_or("a bad request")?;
            let source = std::str::from_utf8(source).map_err(|e| e.to_string())?;
            let mut options = mermaid_rs_renderer::RenderOptions::mermaid_default();
            if *dark != 0 {
                options.theme = mermaid_rs_renderer::Theme::dark();
            }
            // On the page, as the web's.
            options.theme.background = "transparent".to_string();
            mermaid_rs_renderer::render_with_options(source, options).map(String::into_bytes).map_err(|e| e.to_string())
        }
        _ => Err("an unknown request".to_string()),
    }
}

/// In `main`, first thing: `true` when this process is a worker, and has done its work.
pub(crate) fn run_if_worker() -> bool {
    if std::env::args().nth(1).as_deref() != Some(ARG) {
        return false;
    }
    #[cfg(target_os = "linux")]
    confine();
    #[cfg(not(target_os = "linux"))]
    limit_memory();
    let (mut input, mut output) = (std::io::stdin().lock(), std::io::stdout().lock());
    let mut pdf = None;
    while let Ok((op, payload)) = read_frame(&mut input) {
        let (status, body) = match serve(op, payload, &mut pdf) {
            Ok(b) => (0, b),
            Err(why) => (1, why.into_bytes()),
        };
        if write_frame(&mut output, status, &body).is_err() {
            break;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn a_source_past_mermaids_limit_is_its_picture_saying_so() {
        let svg = serve(OP_MERMAID, [&[0u8][..], TOO_LONG_DIAGRAM.as_bytes()].concat(), &mut None).unwrap();
        // Its label may wrap over lines.
        let svg = String::from_utf8(svg).unwrap();
        assert!(svg.contains("Maximum") && svg.contains("exceeded"), "{svg}");
    }

    #[test]
    fn a_file_that_isnt_a_pdf_says_so() {
        let e = hayro::hayro_syntax::Pdf::new(b"not a PDF at all".to_vec()).err().expect("refused");
        assert_eq!(pdf_open_error(&e), "This file isn't a valid PDF");
    }

    #[test]
    fn a_standard_font_is_asked_of_fontconfig_by_its_family_and_style() {
        assert_eq!(system_pattern("Helvetica").as_deref(), Some("Helvetica"));
        assert_eq!(system_pattern("Helvetica-BoldOblique").as_deref(), Some("Helvetica:bold:italic"));
        assert_eq!(system_pattern("Times-Roman").as_deref(), Some("Times"));
        assert_eq!(system_pattern("Courier-Oblique").as_deref(), Some("Courier:italic"));
        assert_eq!(system_pattern("Symbol"), None, "hayro's own");
    }

    /// A PDF of one blue square, by hand.
    fn small_pdf() -> Vec<u8> {
        let objs = [
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R >>",
            "<< /Length 28 >>\nstream\n0 0 1 rg 10 10 50 50 re f   \nendstream",
        ];
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut offs = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offs.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
        }
        let x = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
        for o in offs {
            out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(
            format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n", objs.len() + 1).as_bytes(),
        );
        out
    }

    #[test]
    fn a_page_draws_on_white() {
        let mut pdf = None;
        let sizes = serve(OP_OPEN_PDF, small_pdf(), &mut pdf).unwrap();
        assert_eq!(sizes.len(), 8, "one page");
        let mut req = 0u32.to_le_bytes().to_vec();
        req.extend_from_slice(&1f32.to_le_bytes());
        let img = serve(OP_RENDER_PAGE, req, &mut pdf).unwrap();
        let (w, h) =
            (u32::from_le_bytes(img[0..4].try_into().unwrap()), u32::from_le_bytes(img[4..8].try_into().unwrap()));
        assert_eq!((w, h), (200, 100));
        let at = |x: usize, y: usize| &img[8 + (y * 200 + x) * 4..8 + (y * 200 + x) * 4 + 3];
        assert_eq!(at(150, 50), [255, 255, 255], "paper");
        assert_eq!(at(30, 60), [0, 0, 255], "the square");
    }

    #[test]
    fn what_is_no_pdf_says_so() {
        let mut pdf = None;
        assert!(serve(OP_OPEN_PDF, b"nothing like one".to_vec(), &mut pdf).is_err());
        assert!(serve(OP_RENDER_PAGE, vec![0; 8], &mut pdf).is_err(), "no document yet");
    }

    #[test]
    fn a_huge_page_stays_within_a_canvas() {
        let pdf_src = String::from_utf8(small_pdf()).unwrap().replace("[0 0 200 100]", "[0 0 14400 14400]");
        let mut pdf = None;
        // The offsets moved: it's read as a damaged file, as pdf.js would. Either it opens or it says so.
        if serve(OP_OPEN_PDF, pdf_src.into_bytes(), &mut pdf).is_ok() {
            let mut req = 0u32.to_le_bytes().to_vec();
            req.extend_from_slice(&10f32.to_le_bytes());
            let img = serve(OP_RENDER_PAGE, req, &mut pdf).unwrap();
            let (w, h) = (
                u32::from_le_bytes(img[0..4].try_into().unwrap()) as u64,
                u32::from_le_bytes(img[4..8].try_into().unwrap()) as u64,
            );
            assert!(w * h <= MAX_CANVAS_PIXELS as u64 + 200_000, "{w}x{h}");
        }
    }

    /// A shell running `script`: `sh` on Unix, PowerShell on Windows.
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

    #[test]
    fn a_worker_that_hangs_is_killed_and_says_so() {
        let command = shell("exec sleep 60", "Start-Sleep 60");
        let mut w = Worker::of(command).unwrap();
        let start = std::time::Instant::now();
        assert!(w.call(OP_MERMAID, b"x", Duration::from_millis(200), 1024).is_err());
        assert!(start.elapsed() < Duration::from_secs(10), "{:?}", start.elapsed());
        assert!(w.is_dead());
    }

    #[test]
    fn a_worker_that_falls_over_says_so() {
        let command = shell("exit 3", "exit 3");
        let mut w = Worker::of(command).unwrap();
        assert!(w.call(OP_MERMAID, b"x", Duration::from_secs(5), 1024).is_err());
        assert!(w.is_dead());
    }

    /// A worker that answers a page with more than a canvas (80 MB, under the old 1 GB bound) and then hangs: refused at
    /// once by its length, and killed.
    #[test]
    #[cfg(unix)]
    fn a_reply_larger_than_a_page_is_refused_and_the_worker_killed() {
        const { assert!(MAX_PAGE_REPLY < 80 << 20) };
        let mut w = Worker::of(shell(r"printf '\000\000\000\000\005\000\000\000\000'; exec sleep 60", "")).unwrap();
        let start = std::time::Instant::now();
        let why = w.render_page(0, 1.).err().unwrap();
        assert!(start.elapsed() < Duration::from_secs(10), "{:?}", start.elapsed());
        assert_eq!(why, "its answer was too large");
        assert!(w.is_dead());
        let mut child = w.child.lock().unwrap();
        assert!(child.wait().is_ok_and(|s| !s.success()), "killed");
    }

    #[test]
    fn a_page_at_the_largest_canvas_fits_its_reply() {
        let side = MAX_CANVAS_PIXELS.sqrt() as u64 + 1;
        assert!(8 + 4 * side * side <= MAX_PAGE_REPLY);
        // The longest page, as thin as a canvas makes it.
        const {
            assert!(
                8 + 4 * (MAX_PAGE_SIDE as u64 + 1) * (MAX_CANVAS_PIXELS as u64 / MAX_PAGE_SIDE as u64 + 1)
                    <= MAX_PAGE_REPLY
            )
        };
    }

    /// The worker's side of the next test, in a process of its own: under the limit, more than it can't be had.
    #[test]
    fn more_than_the_limit_cant_be_had_in_the_child() {
        if std::env::var_os("GITVOLT_TEST_WORKER_LIMIT").is_none() {
            return;
        }
        limit_memory();
        assert!(
            Vec::<u8>::new().try_reserve_exact(MEMORY_LIMIT as usize + (1 << 30)).is_err(),
            "it got past its limit"
        );
    }

    #[test]
    #[cfg(any(target_os = "linux", windows))]
    fn a_worker_cant_take_more_than_its_memory_limit() {
        let out = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "worker::tests::more_than_the_limit_cant_be_had_in_the_child", "--nocapture"])
            .env("GITVOLT_TEST_WORKER_LIMIT", "1")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success() && text.contains("1 passed"), "{text}{}", String::from_utf8_lossy(&out.stderr));
    }

    #[test]
    fn a_frame_round_trips_and_a_lying_length_is_refused() {
        let mut buf = Vec::new();
        write_frame(&mut buf, 7, b"abc").unwrap();
        let (op, body) = read_frame(&mut &buf[..]).unwrap();
        assert_eq!((op, body.as_slice()), (7, &b"abc"[..]));
        let mut lie = vec![1u8];
        lie.extend_from_slice(&u64::MAX.to_le_bytes());
        assert!(read_frame(&mut &lie[..]).is_err());
    }

    #[test]
    fn a_diagram_draws() {
        let mut pdf = None;
        let mut req = vec![1u8];
        req.extend_from_slice(b"graph TD\n  A[Quay] --> B[Gate]\n");
        let svg = String::from_utf8(serve(OP_MERMAID, req, &mut pdf).unwrap()).unwrap();
        assert!(svg.contains("<svg") && svg.contains("Quay"));
    }
}
