//! The agent's folder on the remote: `/tmp/gitvolt-<uid>/` or `$XDG_RUNTIME_DIR/gitvolt/`, which
//! the bootstrap made (mode 0700) and streamed the agent into, one subfolder per version:
//! `<folder>/agent-<version>-<sha256 prefix>/gitvolt-agent`. The agent keeps its data there
//! (`data/`: the journal, temp index files, remote tags) and its askpass socket, so nothing
//! outlives the folder.
//!
//! Each running agent holds a shared lock on its own subfolder's `.lock`, whose time says when it
//! last started. On start an agent removes the other versions' subfolders that no agent holds and
//! that haven't started for [`STALE_AFTER`]: an old version's agent, kept after a disconnect, then
//! left behind by an update. One that wasn't to be kept (`.remove`: it was killed before it could
//! remove itself) goes at once.
//!
//! The bootstrap holds the same shared lock while it checks and sends the agent (when the remote
//! has `flock`), and leaves a `.boot-<pid>` mark meanwhile: an agent ending never removes a folder
//! another connection is starting from.
//!
//! On Windows (`%LOCALAPPDATA%\Temp\gitvolt-agent`, an ACL of the user, the administrators and the
//! system) the open handle is the lock: an agent and its bootstrap hold `.lock` open without sharing
//! deletion, and whoever removes a subfolder first opens it for itself alone. A running program
//! can't remove its own file there, so the bootstrap, which waits for the agent, removes it.

#[cfg(windows)]
mod win;
#[cfg(windows)]
pub use win::Stop;

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// An agent subfolder unused for this long, and not running, goes.
pub const STALE_AFTER: Duration = Duration::from_secs(24 * 60 * 60);
/// A bootstrap's mark this recent says it's starting from the subfolder (an older one was killed).
const BOOTING: Duration = Duration::from_secs(10 * 60);
const LOCK: &str = ".lock";
const PREFIX: &str = "agent-";
/// The bootstrap's mark while it starts from a subfolder: `.boot-<its pid>`, which the agent it execs has.
const BOOT: &str = ".boot-";
/// In a subfolder whose agent wasn't to be kept: a next agent removes it if that one couldn't.
const REMOVE: &str = ".remove";

pub struct Folder {
    root: PathBuf,
    own: Option<PathBuf>,
    /// The shared lock on `own`'s `.lock`, held for the agent's life.
    _lock: Option<File>,
}

impl Folder {
    /// Opens `root`, refusing one that isn't this user's private folder (a directory, not a link,
    /// this user's, mode 0700): it's never repaired, as the bootstrap never reuses one. `own` is the
    /// subfolder this agent runs from, if it's one of `root`'s.
    pub fn open(root: &Path, own: Option<&Path>) -> io::Result<Folder> {
        Self::open_as(root, own, false)
    }

    /// [`Folder::open`], for an agent that removes its subfolder when it ends (`remove`): if it can't (killed), the
    /// next agent there does. Its bootstrap's mark goes once it holds the lock itself.
    pub fn open_as(root: &Path, own: Option<&Path>, remove: bool) -> io::Result<Folder> {
        check_private(root)?;
        // The binary's path is the real one (`/proc/self/exe`); `root` may be under a link (`$HOME`).
        let real = root.canonicalize()?;
        let own = own.filter(|o| o.parent().and_then(|p| p.canonicalize().ok()) == Some(real)).map(Path::to_path_buf);
        let lock = match &own {
            Some(own) => {
                let f = hold(&own.join(LOCK))?;
                f.set_modified(SystemTime::now())?;
                match remove {
                    true => drop(File::create(own.join(REMOVE))),
                    false => drop(std::fs::remove_file(own.join(REMOVE))),
                }
                let _ = std::fs::remove_file(own.join(format!("{BOOT}{}", std::process::id())));
                Some(f)
            }
            None => None,
        };
        Ok(Folder { root: root.to_path_buf(), own, _lock: lock })
    }

    /// The folder an agent binary at `exe` runs from, given its root: `<root>/agent-…/`.
    pub fn own_of(root: &Path, exe: &Path) -> Option<PathBuf> {
        let dir = exe.parent()?;
        let named = dir.file_name()?.to_str()?.starts_with(PREFIX);
        let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
        (named && dir.parent().map(real) == Some(real(root))).then(|| dir.to_path_buf())
    }

    /// Removes this agent's own subfolder, the binary in it included, unless another agent runs
    /// from it too (its shared lock): `--remove-on-exit`, the "don't keep the agent" setting. The
    /// folder's data stays. Not on Windows, where a running program's file can't go: the bootstrap removes it once
    /// the agent ended, or else the next agent's start (`.remove`).
    pub fn remove_own(mut self) -> bool {
        let Some(own) = self.own.take() else { return false };
        drop(self._lock.take());
        if cfg!(windows) {
            return false;
        }
        // Exclusive, kept until it's gone: a bootstrap's shared lock waits, and finds the folder gone.
        let Held::Alone(_lock) = hold_alone(&own.join(LOCK)) else { return false };
        !booting(&own) && std::fs::remove_dir_all(&own).is_ok()
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Lets go of the lock the bootstrap took on this agent's subfolder (`--boot-lock <fd>`), now that the agent holds
    /// its own: kept, it would stop the agent removing its subfolder when it ends. If `fd` is that lock it's closed;
    /// any other is at least never inherited by git or the login shell. Read through the fd itself, not `/proc` (a
    /// container may have none).
    #[cfg(unix)]
    pub fn release_boot_lock(&self, fd: i32) {
        use std::os::fd::{BorrowedFd, FromRawFd, OwnedFd};
        use std::os::unix::fs::MetadataExt;
        if fd <= 2 {
            return;
        }
        // SAFETY: the bootstrap opened `fd` for this agent and nothing in this process opened it or closes it but this,
        // so it stays open while borrowed here; one that isn't open fails the calls (EBADF).
        let borrowed = unsafe { BorrowedFd::borrow_raw(fd) };
        let Ok(held) = borrowed.try_clone_to_owned().map(File::from).and_then(|f| f.metadata()) else { return };
        let lock = self.own.as_ref().and_then(|own| std::fs::metadata(own.join(LOCK)).ok());
        if lock.is_some_and(|lock| (held.dev(), held.ino()) == (lock.dev(), lock.ino())) {
            // SAFETY: as above, and it's the bootstrap's lock on our `.lock`: closing it closes nothing else.
            drop(unsafe { OwnedFd::from_raw_fd(fd) });
        } else {
            use nix::fcntl::{FcntlArg, FdFlag, fcntl};
            let _ = fcntl(borrowed, FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC));
        }
    }

    /// The connection `session` names (the app's, the same each time it reconnects): an agent of it still running
    /// here (the link dropped without the remote noticing, so its stdin never closed) is asked to stop, and this one
    /// is noted in its place. The pid of the one stopped: this user's `gitvolt-agent` started with `--session
    /// <session>`, so a pid the note names that's since another program's, or another session's agent, is left alone.
    #[cfg(unix)]
    pub fn take_session(&self, session: &str) -> Option<i32> {
        use nix::sys::signal::{Signal, kill};
        use nix::unistd::Pid;
        let file = self.session_file(session)?;
        let me = std::process::id() as i32;
        let old = std::fs::read_to_string(&file).ok().and_then(|s| s.trim().parse::<i32>().ok());
        // Noted before the old one is asked: ending, it removes the note while it's still its own.
        note_session(&file, &me.to_string());
        old.filter(|p| *p != me && *p > 1 && is_agent(*p) && runs_session(*p, session))
            .filter(|p| kill(Pid::from_raw(*p), Signal::SIGTERM).is_ok())
    }

    /// As on Unix, but asked through the event the noted agent waits on ([`Stop`]), whose name the note tells: no other
    /// program has one. `stop` is this agent's; without one, no one can ask it.
    #[cfg(windows)]
    pub fn take_session(&self, session: &str, stop: Option<&Stop>) -> Option<u32> {
        let file = self.session_file(session)?;
        let old = std::fs::read_to_string(&file).ok().and_then(|s| win::Note::parse(&s));
        note_session(&file, &stop.map_or_else(|| std::process::id().to_string(), Stop::note));
        old.filter(|n| n.pid != std::process::id() && win::ask_to_stop(session, n)).map(|n| n.pid)
    }

    /// This agent ends: the session's note goes, unless a newer agent of it took its place.
    pub fn end_session(&self, session: &str) {
        let Some(file) = self.session_file(session) else { return };
        let me = std::process::id().to_string();
        let mine = std::fs::read_to_string(&file).is_ok_and(|s| s.split_whitespace().next() == Some(me.as_str()));
        if mine {
            let _ = std::fs::remove_file(&file);
        }
    }

    fn session_file(&self, session: &str) -> Option<PathBuf> {
        let fine = !session.is_empty() && session.len() <= 32 && session.bytes().all(|b| b.is_ascii_hexdigit());
        fine.then(|| self.root.join(format!("session-{session}.pid")))
    }

    /// The core's data dir: the journal lasts as long as the folder.
    pub fn data_dir(&self) -> PathBuf {
        self.root.join("data")
    }

    /// Removes the other agent subfolders no agent holds and none started for `older_than`; the
    /// ones removed. A subfolder without a `.lock` (an upload that never ran) counts from its own
    /// time.
    pub fn remove_stale(&self, older_than: Duration) -> Vec<PathBuf> {
        let Ok(entries) = std::fs::read_dir(&self.root) else { return Vec::new() };
        let mut removed = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            let named = entry.file_name().to_str().is_some_and(|n| n.starts_with(PREFIX));
            let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
            if !named || !is_dir || self.own.as_deref() == Some(path.as_path()) {
                continue;
            }
            let lock = path.join(LOCK);
            let held = match hold_alone(&lock) {
                // Kept until the folder is gone, so no agent starts in it meanwhile.
                Held::Alone(f) => Some(f),
                Held::InUse => continue,
                Held::NoLock => None,
            };
            let used = std::fs::metadata(if held.is_some() { &lock } else { &path }).and_then(|m| m.modified());
            let stale = used.is_ok_and(|t| t.elapsed().is_ok_and(|age| age >= older_than));
            let unkept = held.is_some() && path.join(REMOVE).exists();
            if (stale || unkept) && !booting(&path) && std::fs::remove_dir_all(&path).is_ok() {
                removed.push(path);
            }
            drop(held);
        }
        removed
    }
}

/// This agent is its session's now: `note` says how to ask it to stop, its pid first.
fn note_session(file: &Path, note: &str) {
    let next = file.with_extension(format!("pid.{}", std::process::id()));
    if std::fs::write(&next, note).is_ok() && std::fs::rename(&next, file).is_err() {
        let _ = std::fs::remove_file(&next);
    }
}

/// An agent subfolder's `.lock`, asked for alone.
enum Held {
    Alone(File),
    InUse,
    NoLock,
}

/// Holds `lock` with the others that run or start from its folder.
#[cfg(unix)]
fn hold(lock: &Path) -> io::Result<File> {
    let f = File::options().create(true).truncate(false).write(true).open(lock)?;
    f.lock_shared()?;
    Ok(f)
}

#[cfg(unix)]
fn hold_alone(lock: &Path) -> Held {
    match File::options().write(true).open(lock) {
        Ok(f) if f.try_lock().is_ok() => Held::Alone(f),
        Ok(_) => Held::InUse,
        Err(_) => Held::NoLock,
    }
}

#[cfg(windows)]
use win::{check_private, hold, hold_alone};

/// Whether `pid` is this user's GitVolt agent (another user's isn't readable).
#[cfg(unix)]
fn is_agent(pid: i32) -> bool {
    std::fs::read_link(format!("/proc/{pid}/exe"))
        .is_ok_and(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("gitvolt-agent")))
}

/// Whether `pid` was started with `--session <session>`: its command line (this user's process's is readable).
#[cfg(unix)]
fn runs_session(pid: i32, session: &str) -> bool {
    let Ok(cmdline) = std::fs::read(format!("/proc/{pid}/cmdline")) else { return false };
    let args: Vec<&[u8]> = cmdline.split(|b| *b == 0).collect();
    args.windows(2).any(|w| w[0] == b"--session" && w[1] == session.as_bytes())
}

/// A bootstrap is starting from `dir`: its mark is there, and recent.
fn booting(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else { return false };
    entries.flatten().any(|e| {
        e.file_name().to_str().is_some_and(|n| n.starts_with(BOOT))
            && e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|age| age < BOOTING))
    })
}

#[cfg(unix)]
fn check_private(root: &Path) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::symlink_metadata(root)?;
    let ok = m.file_type().is_dir() && m.uid() == nix::unistd::getuid().as_raw() && m.mode() & 0o777 == 0o700;
    match ok {
        true => Ok(()),
        false => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} isn't this user's private folder (a directory of theirs, mode 0700)", root.display()),
        )),
    }
}

/// Whether programs run from `dir`: false on a file system mounted `noexec`.
#[cfg(target_os = "linux")]
pub fn runs_programs(dir: &Path) -> bool {
    nix::sys::statvfs::statvfs(dir).is_ok_and(|s| !s.flags().contains(nix::sys::statvfs::FsFlags::ST_NOEXEC))
}

/// Windows has no such mount, and the agent isn't built for macOS.
#[cfg(not(target_os = "linux"))]
pub fn runs_programs(_dir: &Path) -> bool {
    true
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs::FileTimes;
    use std::os::unix::fs::PermissionsExt;

    fn root() -> tempfile::TempDir {
        let t = tempfile::tempdir().unwrap();
        std::fs::set_permissions(t.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        t
    }

    fn age(path: &Path, by: Duration) {
        let t = SystemTime::now() - by;
        File::open(path).unwrap().set_times(FileTimes::new().set_modified(t)).unwrap();
    }

    fn agent_dir(root: &Path, name: &str) -> PathBuf {
        let d = root.join(name);
        std::fs::create_dir(&d).unwrap();
        std::fs::write(d.join("gitvolt-agent"), b"").unwrap();
        d
    }

    #[test]
    fn a_folder_that_isnt_private_is_refused() {
        let t = root();
        std::fs::set_permissions(t.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        let err = Folder::open(t.path(), None).err().unwrap();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        let link = t.path().join("link");
        let real = root();
        std::os::unix::fs::symlink(real.path(), &link).unwrap();
        assert!(Folder::open(&link, None).is_err(), "a link to a private folder");
    }

    #[test]
    fn its_own_folder_is_found_from_the_binary() {
        let t = root();
        let exe = t.path().join("agent-2.1.0-ab12cd34").join("gitvolt-agent");
        assert_eq!(Folder::own_of(t.path(), &exe), exe.parent().map(Path::to_path_buf));
        assert_eq!(Folder::own_of(t.path(), &t.path().join("bin").join("gitvolt-agent")), None);
        assert_eq!(Folder::own_of(t.path(), Path::new("/usr/bin/gitvolt-agent")), None);
    }

    #[test]
    fn stale_agents_go_and_running_or_recent_ones_stay() {
        let t = root();
        let own = agent_dir(t.path(), "agent-2.1.0-aaaa");
        let folder = Folder::open(t.path(), Some(&own)).unwrap();
        assert!(own.join(LOCK).exists());

        let old = agent_dir(t.path(), "agent-2.0.0-bbbb");
        std::fs::write(old.join(LOCK), b"").unwrap();
        age(&old.join(LOCK), 2 * STALE_AFTER);

        let running = agent_dir(t.path(), "agent-2.0.5-cccc");
        let held = File::options().create(true).truncate(false).write(true).open(running.join(LOCK)).unwrap();
        held.lock_shared().unwrap();
        age(&running.join(LOCK), 2 * STALE_AFTER);

        let recent = agent_dir(t.path(), "agent-2.0.9-dddd");
        std::fs::write(recent.join(LOCK), b"").unwrap();

        let never_ran = agent_dir(t.path(), "agent-1.9.0-eeee");
        age(&never_ran, 2 * STALE_AFTER);

        let data = t.path().join("data");
        std::fs::create_dir(&data).unwrap();
        age(&data, 2 * STALE_AFTER);

        let mut removed = folder.remove_stale(STALE_AFTER);
        removed.sort();
        assert_eq!(removed, [never_ran, old]);
        assert!(own.exists() && running.exists() && recent.exists() && data.exists());
        drop(held);
    }

    #[test]
    fn its_own_folder_goes_on_exit_unless_another_agent_runs_from_it() {
        let t = root();
        let own = agent_dir(t.path(), "agent-2.1.0-aaaa");
        let first = Folder::open(t.path(), Some(&own)).unwrap();
        let second = Folder::open(t.path(), Some(&own)).unwrap();
        assert!(!first.remove_own(), "the second still runs from it");
        assert!(own.join("gitvolt-agent").exists());
        assert!(second.remove_own());
        assert!(!own.exists() && t.path().exists());
        assert!(!Folder::open(t.path(), None).unwrap().remove_own(), "no subfolder of its own");
    }

    /// `--remove-on-exit` racing a second connection's start: while its bootstrap's mark is there (or it holds the
    /// lock), the agent ending leaves the folder; the agent it starts takes the mark away.
    #[test]
    fn an_agent_ending_leaves_a_folder_another_connection_starts_from() {
        let t = root();
        let own = agent_dir(t.path(), "agent-2.1.0-aaaa");
        let first = Folder::open_as(t.path(), Some(&own), true).unwrap();
        let mark = own.join(format!("{BOOT}4242"));
        std::fs::write(&mark, b"").unwrap();
        assert!(!first.remove_own(), "a bootstrap is starting from it");
        assert!(own.join("gitvolt-agent").exists());

        // Its shared lock, with no mark (the remote has flock).
        std::fs::remove_file(&mark).unwrap();
        let boot = File::options().append(true).open(own.join(LOCK)).unwrap();
        boot.lock_shared().unwrap();
        let second = Folder::open_as(t.path(), Some(&own), true).unwrap();
        assert!(!second.remove_own());
        drop(boot);

        // The agent a bootstrap execs has its pid: its mark goes once it holds the lock.
        let mine = own.join(format!("{BOOT}{}", std::process::id()));
        std::fs::write(&mine, b"").unwrap();
        let third = Folder::open_as(t.path(), Some(&own), true).unwrap();
        assert!(!mine.exists());
        assert!(third.remove_own());
        assert!(!own.exists());
    }

    /// An agent that wasn't to be kept and was killed (its `.remove` there, its lock free) goes at the next start,
    /// however recent; a kept one, or one a bootstrap starts from, stays.
    #[test]
    fn an_unkept_agent_killed_before_removing_itself_goes_at_the_next_start() {
        let t = root();
        let killed = agent_dir(t.path(), "agent-2.0.0-bbbb");
        drop(Folder::open_as(t.path(), Some(&killed), true).unwrap());
        assert!(killed.join(REMOVE).exists());
        let kept = agent_dir(t.path(), "agent-2.0.1-cccc");
        drop(Folder::open_as(t.path(), Some(&kept), false).unwrap());
        let starting = agent_dir(t.path(), "agent-2.0.2-dddd");
        drop(Folder::open_as(t.path(), Some(&starting), true).unwrap());
        std::fs::write(starting.join(format!("{BOOT}77")), b"").unwrap();
        let own = agent_dir(t.path(), "agent-2.1.0-aaaa");
        let folder = Folder::open(t.path(), Some(&own)).unwrap();
        assert_eq!(folder.remove_stale(STALE_AFTER), [killed]);
        assert!(kept.exists() && starting.exists());
    }

    /// A session's note: a pid that isn't an agent is never signalled; the note is this agent's until it ends, and a
    /// newer agent's isn't removed by an older one ending.
    #[test]
    fn a_session_notes_its_agent_and_never_signals_another_program() {
        let t = root();
        let folder = Folder::open(t.path(), None).unwrap();
        let mut sleeper = std::process::Command::new("sleep").arg("30").spawn().unwrap();
        std::fs::write(t.path().join("session-ab12.pid"), sleeper.id().to_string()).unwrap();
        assert_eq!(folder.take_session("ab12"), None, "sleep isn't an agent");
        assert!(sleeper.try_wait().unwrap().is_none(), "and still runs");
        let _ = sleeper.kill();
        let note = std::fs::read_to_string(t.path().join("session-ab12.pid")).unwrap();
        assert_eq!(note, std::process::id().to_string());
        assert_eq!(folder.take_session("../x"), None, "not a session");
        std::fs::write(t.path().join("session-ab12.pid"), "1").unwrap();
        folder.end_session("ab12");
        assert!(t.path().join("session-ab12.pid").exists(), "a newer agent's");
        std::fs::write(t.path().join("session-ab12.pid"), std::process::id().to_string()).unwrap();
        folder.end_session("ab12");
        assert!(!t.path().join("session-ab12.pid").exists());
    }

    /// A note naming an agent of another session (its pid reused, or the note stale) never stops it; one of this
    /// session's is.
    #[test]
    fn a_session_stops_only_its_own_agent() {
        use std::os::unix::process::ExitStatusExt;
        let t = root();
        let folder = Folder::open(t.path(), None).unwrap();
        // An "agent": `sh` under the agent's name, its command line saying its session.
        let agent = t.path().join("gitvolt-agent");
        std::fs::copy("/bin/sh", &agent).unwrap();
        let spawn = |session: &str| {
            std::process::Command::new(&agent)
                .args(["-c", "while :; do sleep 1; done", "sh", "--session", session])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
        };
        let (mut other, mut ours) = (spawn("cd34").unwrap(), spawn("ab12").unwrap());
        std::fs::write(t.path().join("session-ab12.pid"), other.id().to_string()).unwrap();
        assert_eq!(folder.take_session("ab12"), None, "another session's agent");
        assert!(other.try_wait().unwrap().is_none(), "and still runs");
        std::fs::write(t.path().join("session-ab12.pid"), ours.id().to_string()).unwrap();
        assert_eq!(folder.take_session("ab12"), Some(ours.id() as i32));
        assert!(ours.wait().unwrap().signal().is_some(), "stopped");
        let _ = other.kill();
        let _ = other.wait();
    }

    /// The bootstrap's lock fd: closed when it's the lock on this agent's own `.lock`, else kept but no longer
    /// inherited; neither needs `/proc`.
    #[test]
    fn the_boot_lock_is_closed_or_at_least_not_inherited() {
        use nix::fcntl::{FcntlArg, FdFlag, fcntl};
        use std::os::fd::{BorrowedFd, FromRawFd, IntoRawFd, OwnedFd};
        // SAFETY: only the test's own fds, open or just closed by it (then EBADF).
        let flags = |fd: i32| fcntl(unsafe { BorrowedFd::borrow_raw(fd) }, FcntlArg::F_GETFD);
        let t = root();
        let own = agent_dir(t.path(), "agent-2.1.0-aaaa");
        let folder = Folder::open(t.path(), Some(&own)).unwrap();
        // As the bootstrap's `exec 9>…` leaves it: not closed on exec.
        let lock = File::options().append(true).open(own.join(LOCK)).unwrap();
        let fd = nix::unistd::dup(&lock).unwrap().into_raw_fd();
        assert_eq!(flags(fd).unwrap() & FdFlag::FD_CLOEXEC.bits(), 0);
        folder.release_boot_lock(fd);
        assert!(flags(fd).is_err(), "closed");

        let elsewhere = File::create(t.path().join("other.lock")).unwrap();
        let fd = nix::unistd::dup(&elsewhere).unwrap().into_raw_fd();
        Folder::open(t.path(), None).unwrap().release_boot_lock(fd);
        assert_ne!(flags(fd).unwrap() & FdFlag::FD_CLOEXEC.bits(), 0, "kept, not inherited");
        // SAFETY: the test's own dup, still open.
        drop(unsafe { OwnedFd::from_raw_fd(fd) });
    }

    #[test]
    fn a_root_under_a_link_still_finds_its_own_folder() {
        let t = root();
        let real = t.path().join("real");
        std::fs::create_dir(&real).unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o700)).unwrap();
        let link = t.path().join("home");
        std::os::unix::fs::symlink(t.path(), &link).unwrap();
        let root = link.join("real");
        let own = agent_dir(&real, "agent-2.1.0-aaaa");
        let exe = own.join("gitvolt-agent").canonicalize().unwrap();
        let found = Folder::own_of(&root, &exe).expect("found through the link");
        let folder = Folder::open(&root, Some(&found)).unwrap();
        assert!(found.join(LOCK).exists());
        assert!(folder.remove_own());
    }
}
