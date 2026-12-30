//! A video's worker: this same binary with `--video-worker`, a process to each video playing, as `src/worker.rs`'s for
//! PDFs. Only here is libmpv loaded and a repository's video decoded, its sound played and its frames rendered, so a
//! crafted video that takes FFmpeg over has this process, not the app: no more memory than its limit, and on Linux no
//! writing files, no network and no signals out of it (`worker/confine.rs`). The app sends the video and the controls'
//! commands over the pipe (`wire.rs`), and reads mpv's properties and frames back, the frames through memory both map
//! (`frames.rs`). Three threads, as in the app before: one reads the pipe, one sends commands and reads events, one
//! renders; each sleeps until mpv or the app wakes it, so a paused video's worker costs nothing.

use super::frames::{self, Frames};
use super::wire::{self, Ask, Tell};
use super::{Cmd, EOF, OBSERVED, OPTIONAL, OPTIONS, PROTOCOL, ffi};
use std::io::Write;
use std::path::Path;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex};

pub(super) const ARG: &str = "--video-worker";

/// The pipe to the app, for the threads that tell it things.
type Out = Arc<Mutex<Box<dyn Write + Send>>>;

fn tell(out: &Out, t: &Tell) {
    if let Ok(mut w) = out.lock() {
        wire::tell(&mut *w, t).ok();
    }
}

/// In `main`, first thing: `true` when this process is a video's worker, and has done.
pub(crate) fn run_if_worker() -> bool {
    if std::env::args().nth(1).as_deref() != Some(ARG) {
        return false;
    }
    serve();
    true
}

/// The pipe to the app, the process's standard output; what anything else would print there goes nowhere, so it can't
/// be taken for a message.
#[cfg(unix)]
fn pipe_out() -> Box<dyn Write + Send> {
    let Ok(pipe) = rustix::io::fcntl_dupfd_cloexec(rustix::stdio::stdout(), 3) else {
        return Box::new(std::io::stdout());
    };
    if let Ok(null) = rustix::fs::open("/dev/null", rustix::fs::OFlags::WRONLY, rustix::fs::Mode::empty()) {
        rustix::stdio::dup2_stdout(&null).ok();
    }
    Box::new(std::io::BufWriter::new(std::fs::File::from(pipe)))
}

#[cfg(not(unix))]
fn pipe_out() -> Box<dyn Write + Send> {
    Box::new(std::io::stdout())
}

/// PATH as it's saved now, the machine's then the user's, expanded: the app's own is the one it started with, and a
/// folder libmpv was put in since is on this one.
#[cfg(windows)]
fn saved_path() -> String {
    use windows::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    use windows::core::{PCWSTR, w};
    let read = |key: HKEY, sub: PCWSTR| -> Option<String> {
        let mut len = 0u32;
        // SAFETY: a size query, with no buffer; `len` outlives the call.
        unsafe { RegGetValueW(key, sub, w!("Path"), RRF_RT_REG_SZ, None, None, Some(&mut len)) }.ok().ok()?;
        let mut buf = vec![0u16; (len as usize).div_ceil(2)];
        // SAFETY: `buf` holds `len` bytes, and both outlive the call.
        unsafe {
            RegGetValueW(key, sub, w!("Path"), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr().cast()), Some(&mut len))
        }
        .ok()
        .ok()?;
        let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..end]))
    };
    [
        read(HKEY_LOCAL_MACHINE, w!(r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment")),
        read(HKEY_CURRENT_USER, w!("Environment")),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(";")
}

/// Keeps the worker out of the Dock. libmpv makes a Touch Bar as it starts, window or not, and the first of its icons has
/// AppKit register the process with LaunchServices as what its bundle says it is: a second GitVolt, which never finishes
/// launching, so its icon bounces until the video's closed. Called background only in the process's own copy of
/// Info.plist, it's registered as that. An activation policy (or `TransformProcessType`) would have it in the Dock first,
/// some 35 ms: enough to push the other icons aside each time a video's opened.
#[cfg(target_os = "macos")]
fn stay_out_of_the_dock() {
    use core_foundation::base::TCFType;
    use core_foundation::boolean::CFBoolean;
    use core_foundation::bundle::CFBundle;
    use core_foundation::string::CFString;
    // SAFETY: the dictionary CFBundle keeps is a mutable one (undocumented: the test below holds it to that), and nothing
    // else in the process reads it yet.
    let mut info = unsafe { CFBundle::main_bundle().info_dictionary().to_mutable() };
    info.set(CFString::from_static_string("LSBackgroundOnly"), CFBoolean::true_value().into_CFType());
}

/// The worker's life: confined, says whether libmpv loads, takes the video, and plays it until the app goes.
pub(super) fn serve() {
    let out: Out = Arc::new(Mutex::new(pipe_out()));
    #[cfg(target_os = "linux")]
    crate::worker::confine();
    #[cfg(not(target_os = "linux"))]
    crate::worker::limit_memory();
    #[cfg(target_os = "macos")]
    stay_out_of_the_dock();
    if out.lock().map(|mut w| w.write_all(wire::MAGIC).and_then(|()| w.flush())).map_or(true, |r| r.is_err()) {
        return;
    }
    let library = ffi::load(|| {
        let path = std::env::var("PATH").ok();
        #[cfg(windows)]
        let path = Some(format!("{};{}", path.unwrap_or_default(), saved_path()));
        super::library_paths(std::env::consts::OS, path.as_deref(), Path::is_file)
    });
    tell(&out, &Tell::Library(library));
    if !library {
        return;
    }
    let mut input = std::io::stdin();
    let Ok((op, payload)) = crate::worker::read_frame(&mut input) else { return };
    let Some(Ask::Open { shm, len, bytes }) = wire::ask_of(op, payload) else { return };
    // SAFETY: the app's mapping, left open across `exec` (Unix) or duplicated into this process (Windows), for this.
    let shm = match unsafe { Frames::open(shm, len as usize) } {
        Ok(f) if f.len() >= frames::LEN => Arc::new(f),
        Ok(_) => return tell(&out, &Tell::Failed("the frames' memory is too small".into())),
        Err(e) => return tell(&out, &Tell::Failed(e.to_string())),
    };
    play(Arc::new(bytes), shm, out, input);
}

enum Msg {
    Events,
    Cmd(u64, Cmd),
    Quit,
}

#[derive(Default)]
struct RenderWake {
    frame: bool,
    size: (u32, u32),
    /// Sizes asked since the last frame, to say done once it's drawn.
    asked: Vec<u64>,
    /// Slots the app holds a frame in, until it says it has copied it out.
    busy: [bool; frames::SLOTS],
    quit: bool,
}

type Wake = Arc<(Mutex<RenderWake>, Condvar)>;

fn wake_render(wake: &Wake, f: impl FnOnce(&mut RenderWake)) {
    if let Ok(mut w) = wake.0.lock() {
        f(&mut w);
        wake.1.notify_one();
    }
}

fn play(bytes: Arc<Vec<u8>>, shm: Arc<Frames>, out: Out, input: std::io::Stdin) {
    let (send, msgs) = channel();
    let render_wake: Wake = Arc::default();
    let created = {
        let (events, frames) = (send.clone(), render_wake.clone());
        ffi::create(
            OPTIONS,
            OPTIONAL,
            bytes,
            Box::new(move || {
                events.send(Msg::Events).ok();
            }),
            Box::new(move || wake_render(&frames, |r| r.frame = true)),
        )
    };
    let (ctl, render) = match created {
        Ok(c) => c,
        Err(e) => return tell(&out, &Tell::Failed(e)),
    };
    let renderer = {
        let (wake, out) = (render_wake.clone(), out.clone());
        std::thread::Builder::new().name("video-render".into()).spawn(move || render_frames(render, wake, shm, out))
    };
    let renderer = match renderer {
        Ok(r) => r,
        Err(e) => return tell(&out, &Tell::Failed(e.to_string())),
    };
    {
        let wake = render_wake.clone();
        std::thread::Builder::new().name("video-asks".into()).spawn(move || read_asks(input, send, wake)).ok();
    }
    control(ctl, &msgs, &out);
    wake_render(&render_wake, |r| r.quit = true);
    renderer.join().ok();
}

/// The app's asks: sizes and released slots to the render thread, commands to the control thread; the pipe's end
/// ends the video.
fn read_asks(mut input: std::io::Stdin, control: Sender<Msg>, render: Wake) {
    while let Ok((op, payload)) = crate::worker::read_frame(&mut input) {
        match wire::ask_of(op, payload) {
            Some(Ask::Size { seq, w, h }) => wake_render(&render, |r| {
                r.size = (w, h);
                r.asked.push(seq);
            }),
            Some(Ask::Release { slot }) => wake_render(&render, |r| {
                if let Some(b) = r.busy.get_mut(slot as usize) {
                    *b = false;
                }
            }),
            Some(Ask::Cmd { seq, cmd }) => {
                if control.send(Msg::Cmd(seq, cmd)).is_err() {
                    break;
                }
            }
            Some(Ask::Open { .. }) | None => {}
        }
    }
    control.send(Msg::Quit).ok();
}

/// The control thread: loads the video, then runs commands and passes mpv's events on until the app goes.
fn control(mut ctl: ffi::Control, msgs: &Receiver<Msg>, out: &Out) {
    for (id, name, format) in OBSERVED {
        ctl.observe(id, name, format).ok();
    }
    if let Err(e) = ctl.command(&["loadfile", &format!("{PROTOCOL}://video")]) {
        tell(out, &Tell::Failed(e));
    }
    let (mut audio, mut ended) = (false, false);
    while let Ok(msg) = msgs.recv() {
        match msg {
            Msg::Quit => break,
            Msg::Events => loop {
                match ctl.next_event() {
                    ffi::Event::None | ffi::Event::Shutdown => break,
                    ffi::Event::FileLoaded => tell(out, &Tell::Loaded),
                    ffi::Event::EndFile { error: Some(e) } => tell(out, &Tell::Failed(e)),
                    ffi::Event::Property { id, value } => {
                        if id == EOF {
                            ended = value == ffi::Value::Flag(true);
                        }
                        tell(out, &Tell::Prop { id, value });
                    }
                    _ => {}
                }
            },
            Msg::Cmd(seq, cmd) => {
                let r = match cmd {
                    Cmd::Play => {
                        if !audio {
                            audio = true;
                            ctl.command(&["set", "aid", "auto"]).ok();
                        }
                        // Played to its end, Play starts it again (it's shown as at the start already).
                        if ended {
                            ctl.command(&["seek", "0", "absolute+exact"]).ok();
                        }
                        ctl.command(&["set", "pause", "no"])
                    }
                    Cmd::Pause => ctl.command(&["set", "pause", "yes"]),
                    Cmd::Seek(at) => ctl.command(&["seek", &format!("{at:.3}"), "absolute+exact"]),
                    Cmd::Level(l) => ctl
                        .command(&["set", "volume", &format!("{:.3}", super::mpv_volume(l))])
                        .and_then(|_| ctl.command(&["set", "mute", if l <= 0. { "yes" } else { "no" }])),
                    Cmd::Mute(m) => ctl.command(&["set", "mute", if m { "yes" } else { "no" }]),
                    Cmd::Speed(v) => ctl.command(&["set", "speed", &format!("{v}")]),
                };
                r.ok();
                tell(out, &Tell::Done(seq));
            }
        }
    }
}

/// The render thread: a frame when mpv has one, or at a new size, into a free slot; a size asked is done once drawn.
fn render_frames(mut render: ffi::Render, wake: Wake, shm: Arc<Frames>, out: Out) {
    let (mut drawn, mut have) = ((0, 0), false);
    loop {
        let (frame, size, asked, slot) = {
            let Ok(mut w) = wake.0.lock() else { return };
            loop {
                let wanted = w.frame || w.size != drawn || !w.asked.is_empty();
                if w.quit || (wanted && w.busy.contains(&false)) {
                    break;
                }
                let Ok(next) = wake.1.wait(w) else { return };
                w = next;
            }
            if w.quit {
                return;
            }
            let slot = w.busy.iter().position(|b| !b).unwrap_or(0);
            (std::mem::take(&mut w.frame), w.size, std::mem::take(&mut w.asked), slot)
        };
        let new = frame && render.has_frame();
        have |= new;
        if !have || size.0 == 0 || size.1 == 0 || (!new && size == drawn) {
            drawn = if have { drawn } else { size };
        } else {
            drawn = size;
            let (w, h) = frames::capped(size.0, size.1);
            let stride = frames::stride_of(w);
            // SAFETY: a free slot (the app copied it out, or never had it), page-aligned, holding any capped frame.
            if unsafe { render.render(w, h, stride as usize, shm.slot(slot)) }.is_ok() {
                if let Ok(mut r) = wake.0.lock() {
                    r.busy[slot] = true;
                }
                tell(&out, &Tell::Frame { slot: slot as u8, w, h, stride });
            }
        }
        for seq in asked {
            tell(&out, &Tell::Done(seq));
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::prelude::v1::test;
    use std::process::Command;

    /// The worker's side of the next test, in a process of its own: registered by the call libmpv's Touch Bar ends in,
    /// and exits with the kind of app it's registered as.
    #[test]
    fn what_the_child_is_registered_as() {
        #[link(name = "ApplicationServices", kind = "framework")]
        unsafe extern "C" {
            fn GetCurrentProcess(psn: *mut [u32; 2]) -> i32;
        }
        let Some(how) = std::env::var_os("GITVOLT_TEST_WORKER_DOCK") else { return };
        if how == "kept out" {
            stay_out_of_the_dock();
        }
        let mut psn = [0; 2];
        // SAFETY: a `ProcessSerialNumber` (two 32-bit halves), written once.
        assert_eq!(unsafe { GetCurrentProcess(&mut psn) }, 0);
        let policy = objc2_app_kit::NSRunningApplication::currentApplication().activationPolicy();
        std::process::exit(10 + policy.0 as i32);
    }

    #[test]
    fn a_worker_in_the_apps_bundle_stays_out_of_the_dock() {
        use objc2_app_kit::NSApplicationActivationPolicy as Policy;
        let dir = std::env::temp_dir().join(format!("gitvolt-dock-{}", std::process::id()));
        let contents = dir.join("Fictional.app/Contents");
        let exe = contents.join("MacOS/fictional");
        std::fs::create_dir_all(contents.join("MacOS")).unwrap();
        let plist = "<plist version=\"1.0\"><dict><key>CFBundleExecutable</key><string>fictional</string>\
            <key>CFBundleIdentifier</key><string>com.example.fictional</string>\
            <key>CFBundlePackageType</key><string>APPL</string></dict></plist>";
        std::fs::write(contents.join("Info.plist"), plist).unwrap();
        let this = std::env::current_exe().unwrap();
        std::fs::hard_link(&this, &exe).or_else(|_| std::fs::copy(&this, &exe).map(drop)).unwrap();
        let registered = |how: &str| {
            let test = "media::mpv::serve::tests::what_the_child_is_registered_as";
            let run = Command::new(&exe).args(["--exact", test]).env("GITVOLT_TEST_WORKER_DOCK", how).output().unwrap();
            run.status.code().map(|c| Policy(c as isize - 10))
        };
        let (as_it_is, kept_out) = (registered("as it is"), registered("kept out"));
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(as_it_is, Some(Policy::Regular), "an app of its own, in the Dock");
        assert_eq!(kept_out, Some(Policy::Prohibited));
    }
}
