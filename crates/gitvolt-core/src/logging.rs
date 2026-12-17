//! Log files: daily rotation, the newest 7 files kept, `info` by default and `debug`
//! switchable at run time from Settings. Only GitVolt's own crates log below `warn`; dependencies
//! (gix, tokio, the CEF runtime's `log` records) stay at `warn` so the file stays readable.
//! Every byte written to a file passes through `redact` (defence in depth: no secret in a log).

use crate::error::GbError;
use crate::log::{STDERR_LOG_LIMIT, truncate_utf8};
use crate::redact::redact;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};
use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, Registry, fmt, reload};
use ts_rs::TS;

pub const KEEP_FILES: usize = 7;
/// A file past this many bytes rolls to `gitvolt.DAY.N.log`; the kept files together stay under `TOTAL_CAP`.
pub const MAX_FILE_BYTES: u64 = 10 * 1024 * 1024;
pub const TOTAL_CAP: u64 = 50 * 1024 * 1024;
pub const FILE_PREFIX: &str = "gitvolt";

/// `~/.cache/gitvolt/logs` (`paths::cache_dir()`, which honours `$XDG_CACHE_HOME`).
pub fn default_log_dir() -> PathBuf {
    crate::paths::cache_dir().join("logs")
}

fn filter(debug: bool) -> EnvFilter {
    // `RUST_LOG` overrides the default until debug logging is switched on from Settings.
    if let Some(f) = std::env::var("RUST_LOG").ok().filter(|_| !debug).and_then(|env| EnvFilter::try_new(env).ok()) {
        return f;
    }
    let level = if debug { "debug" } else { "info" };
    // `gitvolt` is the app binary's crate name and the frontend's target.
    EnvFilter::new(format!("warn,gitvolt={level},gitvolt_core={level},gitvolt_forge={level},gitvolt_harness={level}"))
}

#[derive(Clone)]
pub struct LogHandle {
    reload: reload::Handle<EnvFilter, Registry>,
    dir: PathBuf,
}

impl LogHandle {
    pub fn set_debug(&self, debug: bool) -> Result<(), GbError> {
        self.reload.reload(filter(debug)).map_err(|e| GbError::other(format!("log level: {e}")))
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

/// Keep `guard` alive for the whole process: dropping it flushes and stops the file writer.
pub struct Logging {
    pub handle: LogHandle,
    pub guard: WorkerGuard,
}

/// A writer that redacts each write (tracing's fmt layer writes one event per call), so neither
/// the files nor the terminal ever show a secret.
#[derive(Clone)]
struct RedactingWriter<W: Write>(W);

impl<W: Write> Write for RedactingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let text = String::from_utf8_lossy(buf);
        self.0.write_all(redact(&text).as_bytes())?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}

/// Today's UTC date as `YYYY-MM-DD` (civil-from-days, no date crate needed).
fn today() -> String {
    let days =
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() / 86_400).unwrap_or(0)
            as i64;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Daily files that also roll past `max_file` bytes, with the newest `KEEP_FILES` kept and their
/// total under `total_cap`. The directory is 0700 and the files 0600.
struct RollingFile {
    dir: PathBuf,
    max_file: u64,
    total_cap: u64,
    day: String,
    seq: u32,
    file: Option<std::fs::File>,
    written: u64,
}

fn is_log(name: &str) -> bool {
    name.starts_with(&format!("{FILE_PREFIX}.")) && name.ends_with(".log")
}

impl RollingFile {
    fn new(dir: &Path, max_file: u64, total_cap: u64) -> std::io::Result<Self> {
        use crate::platform::fs as pfs;
        pfs::private_dir_builder(std::fs::DirBuilder::new().recursive(true)).create(dir)?;
        pfs::set_mode(dir, 0o700)?;
        for e in std::fs::read_dir(dir)?.flatten() {
            if is_log(&e.file_name().to_string_lossy()) {
                let _ = pfs::set_mode(e.path(), 0o600);
            }
        }
        let mut me = Self { dir: dir.to_path_buf(), max_file, total_cap, day: today(), seq: 0, file: None, written: 0 };
        me.open_next()?;
        Ok(me)
    }

    /// Opens the first file of `self.day` (from `self.seq` up) that still has room, then prunes.
    fn open_next(&mut self) -> std::io::Result<()> {
        loop {
            let name = if self.seq == 0 {
                format!("{FILE_PREFIX}.{}.log", self.day)
            } else {
                format!("{FILE_PREFIX}.{}.{}.log", self.day, self.seq)
            };
            let path = self.dir.join(name);
            let len = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            if len >= self.max_file {
                self.seq += 1;
                continue;
            }
            self.file = Some(
                crate::platform::fs::private_file(std::fs::OpenOptions::new().create(true).append(true)).open(&path)?,
            );
            self.written = len;
            self.prune(&path);
            return Ok(());
        }
    }

    fn prune(&self, current: &Path) {
        let Ok(rd) = std::fs::read_dir(&self.dir) else { return };
        let mut files: Vec<(std::time::SystemTime, u64, PathBuf)> = rd
            .flatten()
            .filter(|e| is_log(&e.file_name().to_string_lossy()))
            .filter_map(|e| {
                e.metadata().ok().map(|m| (m.modified().unwrap_or(std::time::UNIX_EPOCH), m.len(), e.path()))
            })
            .collect();
        files.sort_by_key(|a| std::cmp::Reverse(a.0)); // newest first
        let mut total = 0;
        for (i, (_, len, path)) in files.iter().enumerate() {
            total += len;
            if path != current && (i >= KEEP_FILES || total > self.total_cap) {
                let _ = std::fs::remove_file(path);
            }
        }
    }
}

impl Write for RollingFile {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let day = today();
        if day != self.day {
            self.day = day;
            self.seq = 0;
            self.open_next()?;
        } else if self.written + buf.len() as u64 > self.max_file && self.written > 0 {
            self.seq += 1;
            self.open_next()?;
        }
        let file = self.file.as_mut().ok_or_else(|| std::io::Error::other("log file closed"))?;
        file.write_all(buf)?;
        self.written += buf.len() as u64;
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.as_mut().map_or(Ok(()), |f| f.flush())
    }
}

/// Builds the subscriber without installing it (tests use `tracing::subscriber::with_default`).
/// `also_console`: a redacted copy of every line on stdout.
pub fn build(
    dir: &Path,
    debug: bool,
    also_console: bool,
) -> Result<(impl tracing::Subscriber + Send + Sync + 'static, Logging), GbError> {
    let appender =
        RollingFile::new(dir, MAX_FILE_BYTES, TOTAL_CAP).map_err(|e| GbError::other(format!("log file: {e}")))?;
    let (writer, guard) = tracing_appender::non_blocking(appender);
    let writer = RedactingWriter(writer);
    let (filter_layer, reload) = reload::Layer::new(filter(debug));
    let subscriber = tracing_subscriber::registry()
        .with(filter_layer)
        .with(fmt::layer().with_writer(move || writer.clone()).with_ansi(false).with_target(true))
        .with(also_console.then(|| fmt::layer().with_writer(|| RedactingWriter(std::io::stdout()))));
    Ok((subscriber, Logging { handle: LogHandle { reload, dir: dir.to_path_buf() }, guard }))
}

/// Console-only logging (redacted) for when the log files can't be opened.
pub fn init_console_fallback() {
    let _ = tracing_subscriber::registry()
        .with(filter(false))
        .with(fmt::layer().with_writer(|| RedactingWriter(std::io::stdout())))
        .try_init();
    install_panic_hook();
}

/// Installs the subscriber globally and the panic hook.
pub fn init(dir: &Path, debug: bool, also_console: bool) -> Result<Logging, GbError> {
    let (subscriber, logging) = build(dir, debug, also_console)?;
    subscriber.try_init().map_err(|e| GbError::other(format!("logging init: {e}")))?;
    let _ = CRASH_FILE.set(dir.join(CRASH_FILE_NAME));
    install_panic_hook();
    Ok(logging)
}

/// Logs every panic with its location and a backtrace captured at the panic site, and prints a
/// redacted line to stderr. `api::catch_panics` turns the unwinding request into a `GbError`.
/// The default hook prints the raw message to stderr, which a desktop launch sends
/// to the journal, so it only runs in debug builds (tests rely on its output there); release
/// builds print `panic_stderr_line` instead.
pub fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let backtrace = std::backtrace::Backtrace::force_capture();
        let location = info.location().map(|l| l.to_string()).unwrap_or_default();
        let text = panic_text(info.payload());
        tracing::error!(target: "gitvolt_core::panic", location = %location, "panic: {text}\n{backtrace}");
        // The UI's thread: the app is going down, so the next start says so (`take_crash`). A request's panic is caught
        // and answered as an error (`api::catch_panics`), and the app goes on.
        if std::thread::current().name() == Some("main")
            && let Some(file) = CRASH_FILE.get()
        {
            write_crash(file, &location, &text);
        }
        if cfg!(debug_assertions) {
            previous(info);
        } else {
            eprintln!("{}", panic_stderr_line(&location, &text));
        }
    }));
}

/// Where a crash of the UI's thread is written, beside the logs, for the next start to show.
static CRASH_FILE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
pub const CRASH_FILE_NAME: &str = "last-crash.json";

/// The last crash: when, where and what, redacted as the log is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Crash {
    pub at_ms: u64,
    pub location: String,
    pub message: String,
}

fn write_crash(file: &Path, location: &str, text: &str) {
    let at_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    let crash = Crash { at_ms, location: redact(location), message: redact(truncate_utf8(text, 1000)) };
    if let Ok(json) = serde_json::to_vec(&crash) {
        let _ = std::fs::write(file, json);
    }
}

/// The crash the last run left in `dir`, read once: the file goes with it.
pub fn take_crash(dir: &Path) -> Option<Crash> {
    let file = dir.join(CRASH_FILE_NAME);
    let bytes = std::fs::read(&file).ok()?;
    let _ = std::fs::remove_file(&file);
    serde_json::from_slice(&bytes).ok()
}

/// The stderr line a release build prints for a panic: redacted like every log line.
pub(crate) fn panic_stderr_line(location: &str, text: &str) -> String {
    redact(&format!("GitVolt panicked at {location}: {text}"))
}

pub(crate) fn panic_text(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown panic payload".into())
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum FrontendLevel {
    Error,
    Warn,
    Info,
}

/// A frontend error or notice, redacted and truncated like git stderr.
pub fn log_frontend(level: FrontendLevel, message: &str, stack: Option<&str>) {
    let message = redact(truncate_utf8(message, STDERR_LOG_LIMIT));
    let stack = stack.map(|s| redact(truncate_utf8(s, STDERR_LOG_LIMIT))).unwrap_or_default();
    match level {
        FrontendLevel::Error => tracing::error!(target: "gitvolt::frontend", stack = %stack, "{message}"),
        FrontendLevel::Warn => tracing::warn!(target: "gitvolt::frontend", stack = %stack, "{message}"),
        FrontendLevel::Info => tracing::info!(target: "gitvolt::frontend", "{message}"),
    }
}

#[cfg(test)]
mod tests;
