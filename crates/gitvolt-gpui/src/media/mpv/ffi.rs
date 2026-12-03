//! libmpv's C API, the few functions a video needs (`client.h`, `render.h` and `stream_cb.h`, which are ISC-licensed,
//! unlike the library), declared by hand and looked up at run time with `libloading` in the libmpv the system has
//! installed: no link-time dependency, so the binary starts without it and a video falls back to the system's player.
//! Only a video's worker loads it (`serve.rs`). All of the player's `unsafe` but the shared memory's is here.
//!
//! mpv's rules for its render API (`render.h`, "Threading") shape the two halves: `Control` (options, commands, events)
//! and `Render` (frames) each belong to one thread, and the render thread calls nothing but `mpv_render_*`. `Render`
//! holds the core, so its context is freed before the core is destroyed; each callback's closure is freed only once
//! mpv can no longer call it.

use std::ffi::{CStr, CString, c_char, c_int, c_ulong, c_void};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

#[repr(C)]
struct Handle {
    _p: [u8; 0],
}

#[repr(C)]
struct RenderContext {
    _p: [u8; 0],
}

#[repr(C)]
struct RawEvent {
    event_id: c_int,
    error: c_int,
    reply_userdata: u64,
    data: *mut c_void,
}

#[repr(C)]
struct RawProperty {
    name: *const c_char,
    format: c_int,
    data: *mut c_void,
}

/// `mpv_event_end_file`'s first fields: all that's read.
#[repr(C)]
struct RawEndFile {
    reason: c_int,
    error: c_int,
}

#[repr(C)]
struct RenderParam {
    kind: c_int,
    data: *mut c_void,
}

type ReadFn = unsafe extern "C" fn(*mut c_void, *mut c_char, u64) -> i64;
type SeekFn = unsafe extern "C" fn(*mut c_void, i64) -> i64;
type SizeFn = unsafe extern "C" fn(*mut c_void) -> i64;
type CloseFn = unsafe extern "C" fn(*mut c_void);
type OpenFn = unsafe extern "C" fn(*mut c_void, *mut c_char, *mut StreamInfo) -> c_int;
type WakeFn = unsafe extern "C" fn(*mut c_void);

#[repr(C)]
struct StreamInfo {
    cookie: *mut c_void,
    read: Option<ReadFn>,
    seek: Option<SeekFn>,
    size: Option<SizeFn>,
    close: Option<CloseFn>,
    cancel: Option<CloseFn>,
}

const FORMAT_FLAG: c_int = 3;
const FORMAT_INT64: c_int = 4;
const FORMAT_DOUBLE: c_int = 5;
const EVENT_NONE: c_int = 0;
const EVENT_SHUTDOWN: c_int = 1;
const EVENT_END_FILE: c_int = 7;
const EVENT_FILE_LOADED: c_int = 8;
const EVENT_PROPERTY_CHANGE: c_int = 22;
const END_FILE_REASON_ERROR: c_int = 4;
const ERROR_GENERIC: i64 = -20;
const ERROR_LOADING_FAILED: c_int = -13;
const PARAM_INVALID: c_int = 0;
const PARAM_API_TYPE: c_int = 1;
const PARAM_SW_SIZE: c_int = 17;
const PARAM_SW_FORMAT: c_int = 18;
const PARAM_SW_STRIDE: c_int = 19;
const PARAM_SW_POINTER: c_int = 20;
const UPDATE_FRAME: u64 = 1;

struct Api {
    _lib: libloading::Library,
    error_string: unsafe extern "C" fn(c_int) -> *const c_char,
    create: unsafe extern "C" fn() -> *mut Handle,
    initialize: unsafe extern "C" fn(*mut Handle) -> c_int,
    terminate_destroy: unsafe extern "C" fn(*mut Handle),
    set_option_string: unsafe extern "C" fn(*mut Handle, *const c_char, *const c_char) -> c_int,
    command: unsafe extern "C" fn(*mut Handle, *mut *const c_char) -> c_int,
    observe_property: unsafe extern "C" fn(*mut Handle, u64, *const c_char, c_int) -> c_int,
    wait_event: unsafe extern "C" fn(*mut Handle, f64) -> *mut RawEvent,
    set_wakeup_callback: unsafe extern "C" fn(*mut Handle, Option<WakeFn>, *mut c_void),
    stream_cb_add_ro: unsafe extern "C" fn(*mut Handle, *const c_char, *mut c_void, OpenFn) -> c_int,
    render_context_create: unsafe extern "C" fn(*mut *mut RenderContext, *mut Handle, *mut RenderParam) -> c_int,
    render_context_set_update_callback: unsafe extern "C" fn(*mut RenderContext, Option<WakeFn>, *mut c_void),
    render_context_update: unsafe extern "C" fn(*mut RenderContext) -> u64,
    render_context_render: unsafe extern "C" fn(*mut RenderContext, *mut RenderParam) -> c_int,
    render_context_free: unsafe extern "C" fn(*mut RenderContext),
}

static API: OnceLock<Option<Api>> = OnceLock::new();

/// Loads libmpv from the first of `paths` that has every function and a client API of 2.0 or later, once; it stays
/// loaded for the process's life. Whether there is one.
pub(super) fn load(paths: impl FnOnce() -> Vec<PathBuf>) -> bool {
    API.get_or_init(|| paths().into_iter().find_map(|p| open(&p))).is_some()
}

fn api() -> Option<&'static Api> {
    API.get().and_then(Option::as_ref)
}

fn open(path: &std::path::Path) -> Option<Api> {
    // SAFETY: loading runs the library's initialisers; libmpv's (and FFmpeg's) are plain C with no requirements of us.
    let lib = unsafe { open_library(path) }.ok()?;
    // SAFETY: each symbol is declared with its type in mpv's headers; the pointers are copied out and `_lib` keeps
    // them valid, for good (the `Api` lives in a static).
    unsafe {
        macro_rules! sym {
            ($name:literal) => {
                *lib.get(concat!($name, "\0").as_bytes()).ok()?
            };
        }
        let version: unsafe extern "C" fn() -> c_ulong = sym!("mpv_client_api_version");
        if version() >> 16 < 2 {
            return None;
        }
        Some(Api {
            error_string: sym!("mpv_error_string"),
            create: sym!("mpv_create"),
            initialize: sym!("mpv_initialize"),
            terminate_destroy: sym!("mpv_terminate_destroy"),
            set_option_string: sym!("mpv_set_option_string"),
            command: sym!("mpv_command"),
            observe_property: sym!("mpv_observe_property"),
            wait_event: sym!("mpv_wait_event"),
            set_wakeup_callback: sym!("mpv_set_wakeup_callback"),
            stream_cb_add_ro: sym!("mpv_stream_cb_add_ro"),
            render_context_create: sym!("mpv_render_context_create"),
            render_context_set_update_callback: sym!("mpv_render_context_set_update_callback"),
            render_context_update: sym!("mpv_render_context_update"),
            render_context_render: sym!("mpv_render_context_render"),
            render_context_free: sym!("mpv_render_context_free"),
            _lib: lib,
        })
    }
}

#[cfg(not(windows))]
unsafe fn open_library(path: &std::path::Path) -> Result<libloading::Library, libloading::Error> {
    // SAFETY: as `open`'s.
    unsafe { libloading::Library::new(path) }
}

/// One found beside `mpv.exe` takes the DLLs it needs from there too.
#[cfg(windows)]
unsafe fn open_library(path: &std::path::Path) -> Result<libloading::Library, libloading::Error> {
    use libloading::os::windows::{LOAD_WITH_ALTERED_SEARCH_PATH, Library};
    let flags = if path.is_absolute() { LOAD_WITH_ALTERED_SEARCH_PATH } else { 0 };
    // SAFETY: as `open`'s.
    unsafe { Library::load_with_flags(path, flags) }.map(Into::into)
}

fn error(api: &Api, code: c_int) -> String {
    // SAFETY: mpv_error_string returns a static string for any code.
    unsafe { CStr::from_ptr((api.error_string)(code)) }.to_string_lossy().into_owned()
}

fn cstr(s: &str) -> Result<CString, String> {
    CString::new(s).map_err(|_| format!("{s:?} has a NUL"))
}

type Callback = Box<dyn Fn() + Send + Sync>;

unsafe extern "C" fn call_back(data: *mut c_void) {
    // SAFETY: `data` is the `Callback` boxed when it was set, freed only after mpv can no longer call it.
    unsafe { (*(data as *const Callback))() }
}

/// The core: destroyed once both halves are gone.
struct Core {
    api: &'static Api,
    handle: *mut Handle,
    wake: *mut Callback,
    source: *mut Arc<Vec<u8>>,
}

// SAFETY: mpv's client API may be called from any thread; `Control` and `Render` keep each thread to its own functions.
unsafe impl Send for Core {}
unsafe impl Sync for Core {}

impl Drop for Core {
    fn drop(&mut self) {
        // SAFETY: the render context is already freed (`Render` holds the core); after this no callback runs, so what
        // they point at can go.
        unsafe {
            (self.api.terminate_destroy)(self.handle);
            drop(Box::from_raw(self.wake));
            drop(Box::from_raw(self.source));
        }
    }
}

/// A property's value, as observed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Value {
    None,
    Flag(bool),
    Int(i64),
    Double(f64),
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Event {
    /// The queue's empty.
    None,
    Shutdown,
    FileLoaded,
    /// The file ended or stopped; `error` when it couldn't be played.
    EndFile {
        error: Option<String>,
    },
    Property {
        id: u64,
        value: Value,
    },
    Other,
}

#[derive(Debug, Clone, Copy)]
pub(super) enum Format {
    Flag,
    Int,
    Double,
}

/// What the control thread may do: options before `start`, then commands, observations and events.
pub(super) struct Control {
    core: Arc<Core>,
}

/// What the render thread may do: frames.
pub(super) struct Render {
    core: Arc<Core>,
    ctx: *mut RenderContext,
    update: *mut Callback,
}

// SAFETY: each belongs to one thread at a time (neither is `Sync` or `Clone`), as mpv requires of its render context and
// of `mpv_wait_event`.
unsafe impl Send for Control {}
unsafe impl Send for Render {}

impl Drop for Render {
    fn drop(&mut self) {
        // SAFETY: freed on its own thread, before the core (held here) can be destroyed; no update callback after it.
        unsafe {
            (self.core.api.render_context_free)(self.ctx);
            drop(Box::from_raw(self.update));
        }
    }
}

/// A player for `bytes`, served to mpv from memory as `gitvolt://…` (no file, no path from the repository), with
/// `options` set before it starts. `wake` runs (on one of mpv's threads) when events wait; `frame` when there's a frame
/// to render. Both must be quick and must not call mpv. An option of `optional` that this libmpv doesn't have is skipped.
pub(super) fn create(
    options: &[(&str, &str)],
    optional: &[(&str, &str)],
    bytes: Arc<Vec<u8>>,
    wake: Callback,
    frame: Callback,
) -> Result<(Control, Render), String> {
    let api = api().ok_or("libmpv isn't loaded")?;
    // SAFETY: a fresh handle, used as client.h says; every pointer handed to mpv outlives it (freed in `Core::drop`).
    unsafe {
        let handle = (api.create)();
        if handle.is_null() {
            return Err("mpv_create failed".into());
        }
        let core =
            Arc::new(Core { api, handle, wake: Box::into_raw(Box::new(wake)), source: Box::into_raw(Box::new(bytes)) });
        for (name, value) in options {
            let (n, v) = (cstr(name)?, cstr(value)?);
            let r = (api.set_option_string)(handle, n.as_ptr(), v.as_ptr());
            if r < 0 {
                return Err(format!("{name}={value}: {}", error(api, r)));
            }
        }
        for (name, value) in optional {
            let (n, v) = (cstr(name)?, cstr(value)?);
            (api.set_option_string)(handle, n.as_ptr(), v.as_ptr());
        }
        let r = (api.initialize)(handle);
        if r < 0 {
            return Err(error(api, r));
        }
        let protocol = cstr(super::PROTOCOL)?;
        let r = (api.stream_cb_add_ro)(handle, protocol.as_ptr(), core.source as *mut c_void, open_stream);
        if r < 0 {
            return Err(error(api, r));
        }
        (api.set_wakeup_callback)(handle, Some(call_back), core.wake as *mut c_void);
        let sw = c"sw";
        let mut params = [
            RenderParam { kind: PARAM_API_TYPE, data: sw.as_ptr() as *mut c_void },
            RenderParam { kind: PARAM_INVALID, data: std::ptr::null_mut() },
        ];
        let mut ctx = std::ptr::null_mut();
        let r = (api.render_context_create)(&mut ctx, handle, params.as_mut_ptr());
        if r < 0 {
            return Err(error(api, r));
        }
        let update = Box::into_raw(Box::new(frame));
        (api.render_context_set_update_callback)(ctx, Some(call_back), update as *mut c_void);
        Ok((Control { core: core.clone() }, Render { core, ctx, update }))
    }
}

impl Control {
    /// A command, as mpv's `input.conf` names it: waits for the core to take it.
    pub(super) fn command(&self, args: &[&str]) -> Result<(), String> {
        let owned = args.iter().map(|a| cstr(a)).collect::<Result<Vec<_>, _>>()?;
        let mut ptrs: Vec<*const c_char> =
            owned.iter().map(|a| a.as_ptr()).chain(std::iter::once(std::ptr::null())).collect();
        // SAFETY: a NULL-terminated array of strings that outlive the call.
        let r = unsafe { (self.core.api.command)(self.core.handle, ptrs.as_mut_ptr()) };
        if r < 0 { Err(error(self.core.api, r)) } else { Ok(()) }
    }

    pub(super) fn observe(&self, id: u64, name: &str, format: Format) -> Result<(), String> {
        let n = cstr(name)?;
        let f = match format {
            Format::Flag => FORMAT_FLAG,
            Format::Int => FORMAT_INT64,
            Format::Double => FORMAT_DOUBLE,
        };
        // SAFETY: mpv copies the name.
        let r = unsafe { (self.core.api.observe_property)(self.core.handle, id, n.as_ptr(), f) };
        if r < 0 { Err(error(self.core.api, r)) } else { Ok(()) }
    }

    /// The next event, without waiting: `Event::None` when there's none.
    pub(super) fn next_event(&mut self) -> Event {
        let api = self.core.api;
        // SAFETY: only this thread waits on events (`&mut self`); the event and what it points at are valid until the
        // next call, and everything is copied out before then.
        unsafe {
            let e = &*(api.wait_event)(self.core.handle, 0.);
            match e.event_id {
                EVENT_NONE => Event::None,
                EVENT_SHUTDOWN => Event::Shutdown,
                EVENT_FILE_LOADED => Event::FileLoaded,
                EVENT_END_FILE => {
                    let end = &*(e.data as *const RawEndFile);
                    Event::EndFile { error: (end.reason == END_FILE_REASON_ERROR).then(|| error(api, end.error)) }
                }
                EVENT_PROPERTY_CHANGE => {
                    let p = &*(e.data as *const RawProperty);
                    let value = match p.format {
                        _ if p.data.is_null() => Value::None,
                        FORMAT_FLAG => Value::Flag(*(p.data as *const c_int) != 0),
                        FORMAT_INT64 => Value::Int(*(p.data as *const i64)),
                        FORMAT_DOUBLE => Value::Double(*(p.data as *const f64)),
                        _ => Value::None,
                    };
                    Event::Property { id: e.reply_userdata, value }
                }
                _ => Event::Other,
            }
        }
    }
}

impl Render {
    /// Whether mpv has a new frame (its update flags), after a `frame` callback.
    pub(super) fn has_frame(&mut self) -> bool {
        // SAFETY: on the render thread, the only one using the context.
        unsafe { (self.core.api.render_context_update)(self.ctx) & UPDATE_FRAME != 0 }
    }

    /// The current frame at `w`×`h`, scaled (and letterboxed) by mpv, as `bgr0` into `dst`, its rows `stride` bytes
    /// apart.
    ///
    /// # Safety
    /// `dst` is 64-byte aligned and holds `stride * h` bytes that nothing else touches during the call; `stride` is a
    /// multiple of 64, at least `w * 4`.
    pub(super) unsafe fn render(&mut self, w: u32, h: u32, stride: usize, dst: *mut u8) -> Result<(), String> {
        let mut size = [w as c_int, h as c_int];
        let mut stride_param = stride;
        let format = c"bgr0";
        let mut params = [
            RenderParam { kind: PARAM_SW_SIZE, data: size.as_mut_ptr() as *mut c_void },
            RenderParam { kind: PARAM_SW_FORMAT, data: format.as_ptr() as *mut c_void },
            RenderParam { kind: PARAM_SW_STRIDE, data: &mut stride_param as *mut usize as *mut c_void },
            RenderParam { kind: PARAM_SW_POINTER, data: dst as *mut c_void },
            RenderParam { kind: PARAM_INVALID, data: std::ptr::null_mut() },
        ];
        // SAFETY: on the render thread; the target is as the caller promises, and the parameters outlive the call.
        let r = unsafe { (self.core.api.render_context_render)(self.ctx, params.as_mut_ptr()) };
        if r < 0 { Err(error(self.core.api, r)) } else { Ok(()) }
    }
}

/// A read position in the bytes `mpv_stream_cb_add_ro` was given.
struct Cursor {
    bytes: Arc<Vec<u8>>,
    at: usize,
}

unsafe extern "C" fn open_stream(user: *mut c_void, _uri: *mut c_char, info: *mut StreamInfo) -> c_int {
    // SAFETY: `user` is the core's `source`, alive as long as the core; `info` is mpv's to fill.
    unsafe {
        let Some(bytes) = (user as *const Arc<Vec<u8>>).as_ref() else { return ERROR_LOADING_FAILED };
        let cookie = Box::into_raw(Box::new(Cursor { bytes: bytes.clone(), at: 0 }));
        *info = StreamInfo {
            cookie: cookie as *mut c_void,
            read: Some(read_stream),
            seek: Some(seek_stream),
            size: Some(size_stream),
            close: Some(close_stream),
            cancel: None,
        };
    }
    0
}

unsafe extern "C" fn read_stream(cookie: *mut c_void, buf: *mut c_char, n: u64) -> i64 {
    // SAFETY: `cookie` is the `Cursor` `open_stream` made, until `close_stream`; `buf` holds `n` bytes.
    unsafe {
        let c = &mut *(cookie as *mut Cursor);
        let left = &c.bytes[c.at.min(c.bytes.len())..];
        let take = left.len().min(usize::try_from(n).unwrap_or(usize::MAX));
        std::ptr::copy_nonoverlapping(left.as_ptr(), buf as *mut u8, take);
        c.at += take;
        take as i64
    }
}

unsafe extern "C" fn seek_stream(cookie: *mut c_void, to: i64) -> i64 {
    // SAFETY: as `read_stream`.
    let c = unsafe { &mut *(cookie as *mut Cursor) };
    match usize::try_from(to) {
        Ok(at) if at <= c.bytes.len() => {
            c.at = at;
            to
        }
        _ => ERROR_GENERIC,
    }
}

unsafe extern "C" fn size_stream(cookie: *mut c_void) -> i64 {
    // SAFETY: as `read_stream`.
    unsafe { (*(cookie as *const Cursor)).bytes.len() as i64 }
}

unsafe extern "C" fn close_stream(cookie: *mut c_void) {
    // SAFETY: the last call on this cookie.
    drop(unsafe { Box::from_raw(cookie as *mut Cursor) });
}
