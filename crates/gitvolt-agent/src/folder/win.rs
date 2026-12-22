//! The agent's folder on Windows: its ACL, its locks (open handles), and the event a newer agent stops an older one by.

use super::Held;
use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, ERROR_SUCCESS, LocalFree, WAIT_OBJECT_0};
use windows_sys::Win32::Security::Authorization::{GetNamedSecurityInfoW, SE_FILE_OBJECT};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, EqualSid, GetAce, IsWellKnownSid,
    OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, WinBuiltinAdministratorsSid,
    WinCreatorOwnerRightsSid, WinCreatorOwnerSid, WinLocalSystemSid,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, SetEvent, WaitForSingleObject,
};

/// `ACE_HEADER::AceType`: the plain allowed one, and the three that deny (plain, object, callback).
const ALLOWED: u8 = 0;
const DENIED: [u8; 3] = [1, 6, 10];

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(Some(0)).collect()
}

/// Holds `lock` with the others that run or start from its folder.
pub(super) fn hold(lock: &Path) -> io::Result<File> {
    let share = FILE_SHARE_READ | FILE_SHARE_WRITE;
    File::options().create(true).truncate(false).write(true).share_mode(share).open(lock)
}

pub(super) fn hold_alone(lock: &Path) -> Held {
    match File::options().write(true).share_mode(FILE_SHARE_DELETE).open(lock) {
        Ok(f) => Held::Alone(f),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Held::NoLock,
        Err(_) => Held::InUse,
    }
}

/// Refuses a folder that isn't this user's alone: a link or a junction, one owned by another account, or one whose ACL
/// lets in anyone but the user, the administrators and the system (who can read any file here anyway).
pub(super) fn check_private(root: &Path) -> io::Result<()> {
    let m = std::fs::symlink_metadata(root)?;
    let plain = m.is_dir() && m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0;
    match plain && only_ours(root)? {
        true => Ok(()),
        false => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "{} isn't this user's private folder (a folder of theirs, no other account let in)",
                root.display()
            ),
        )),
    }
}

/// The security descriptor `GetNamedSecurityInfoW` allocated.
struct Descriptor(PSECURITY_DESCRIPTOR);

impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: allocated by GetNamedSecurityInfoW (or null, which it ignores), freed once.
        unsafe { LocalFree(self.0.cast()) };
    }
}

fn only_ours(path: &Path) -> io::Result<bool> {
    let mut own = gitvolt_core::platform::ipc::own_sid()?;
    let own: PSID = own.as_mut_ptr().cast();
    let name = wide(path.as_os_str());
    let (mut owner, mut dacl): (PSID, *mut ACL) = (std::ptr::null_mut(), std::ptr::null_mut());
    let mut sd = Descriptor(std::ptr::null_mut());
    // SAFETY: a NUL-terminated path and out-pointers; `owner` and `dacl` point into `sd`, which outlives their use.
    let e = unsafe {
        GetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            std::ptr::null_mut(),
            &mut dacl,
            std::ptr::null_mut(),
            &mut sd.0,
        )
    };
    if e != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(e as i32));
    }
    // SAFETY: `sid` is a valid SID (the owner's, or an entry's below); `own` is this process's.
    let trusted = |sid: PSID| unsafe {
        EqualSid(sid, own) != 0
            || IsWellKnownSid(sid, WinBuiltinAdministratorsSid) != 0
            || IsWellKnownSid(sid, WinLocalSystemSid) != 0
    };
    // No DACL at all lets everyone in.
    if owner.is_null() || dacl.is_null() || !trusted(owner) {
        return Ok(false);
    }
    // SAFETY: a valid ACL of this descriptor.
    let count = unsafe { (*dacl).AceCount };
    for i in 0..u32::from(count) {
        let mut ace = std::ptr::null_mut();
        // SAFETY: `i` is under the ACL's count; `ace` then points at an entry in it.
        if unsafe { GetAce(dacl, i, &mut ace) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: every entry starts with its header.
        let kind = unsafe { (*ace.cast::<ACE_HEADER>()).AceType };
        if DENIED.contains(&kind) {
            continue;
        }
        if kind != ALLOWED {
            return Ok(false);
        }
        // SAFETY: an allowed entry, whose SID starts at `SidStart`.
        let sid: PSID = unsafe { (&raw mut (*ace.cast::<ACCESS_ALLOWED_ACE>()).SidStart).cast() };
        // The creator's SIDs stand for whoever makes a file in it, which only the trusted ones can.
        // SAFETY: the entry's SID, valid as above.
        let creator = unsafe {
            IsWellKnownSid(sid, WinCreatorOwnerSid) != 0 || IsWellKnownSid(sid, WinCreatorOwnerRightsSid) != 0
        };
        if !creator && !trusted(sid) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn event_name(session: &str, note: &Note) -> Vec<u16> {
    wide(OsStr::new(&format!("Global\\gitvolt-agent-{session}-{}-{}", note.pid, note.nonce)))
}

/// What a session's note says of its agent: `<pid> <nonce>`, the nonce random and in its event's name, so no other
/// account can make the event first: they can't read the note.
pub(super) struct Note {
    pub pid: u32,
    nonce: String,
}

impl Note {
    pub fn parse(s: &str) -> Option<Note> {
        let (pid, nonce) = s.trim().split_once(' ')?;
        let fine = nonce.len() == 32 && nonce.bytes().all(|b| b.is_ascii_hexdigit());
        Some(Note { pid: pid.parse().ok().filter(|_| fine)?, nonce: nonce.to_string() })
    }
}

/// A new event only this user may open; one of that name already there is an error, whoever's it is.
fn new_event(name: &[u16]) -> io::Result<OwnedHandle> {
    let sd = gitvolt_core::platform::ipc::UserOnly::new()?;
    let attrs = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.descriptor(),
        bInheritHandle: 0,
    };
    // SAFETY: a NUL-terminated name and valid security attributes, alive for the call.
    let h = unsafe { CreateEventW(&attrs, 1, 0, name.as_ptr()) };
    let e = io::Error::last_os_error();
    if h.is_null() {
        return Err(e);
    }
    // SAFETY: a fresh handle nothing else owns.
    let h = unsafe { OwnedHandle::from_raw_handle(h) };
    match e.raw_os_error() == Some(ERROR_ALREADY_EXISTS as i32) {
        true => Err(e),
        false => Ok(h),
    }
}

/// What a newer agent of this connection asks this one to stop by, as SIGTERM on Unix: an event only this user may set,
/// whose name the session's note tells ([`Note`]).
pub struct Stop {
    event: OwnedHandle,
    note: Note,
}

impl Stop {
    pub fn new(session: &str) -> io::Result<Stop> {
        let mut random = [0u8; 16];
        gitvolt_core::platform::random::fill(&mut random);
        let nonce = random.iter().map(|b| format!("{b:02x}")).collect();
        let note = Note { pid: std::process::id(), nonce };
        Ok(Stop { event: new_event(&event_name(session, &note))?, note })
    }

    /// The session's note while this agent is its own.
    pub(super) fn note(&self) -> String {
        format!("{} {}", self.note.pid, self.note.nonce)
    }

    /// Ready once it's asked; never if the wait fails.
    pub async fn asked(self) {
        let (tx, rx) = tokio::sync::oneshot::channel();
        // A thread of its own: the runtime's end doesn't wait for it.
        std::thread::spawn(move || {
            // SAFETY: the event's handle, owned here.
            if unsafe { WaitForSingleObject(self.event.as_raw_handle(), INFINITE) } == WAIT_OBJECT_0 {
                let _ = tx.send(());
            }
        });
        if rx.await.is_err() {
            std::future::pending::<()>().await
        }
    }
}

/// Asks the agent `session`'s note names to stop; false when it's gone.
pub(super) fn ask_to_stop(session: &str, note: &Note) -> bool {
    let name = event_name(session, note);
    // SAFETY: a NUL-terminated name.
    let h = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, name.as_ptr()) };
    if h.is_null() {
        return false;
    }
    // SAFETY: a fresh handle nothing else owns, closed on drop after the call.
    let event = unsafe { OwnedHandle::from_raw_handle(h) };
    // SAFETY: a valid event handle.
    unsafe { SetEvent(event.as_raw_handle()) != 0 }
}

#[cfg(test)]
mod tests {
    use super::super::{Folder, REMOVE, STALE_AFTER};
    use super::*;
    use std::path::PathBuf;
    use std::time::SystemTime;

    /// A folder only this user, the system and the administrators are let into.
    fn private() -> tempfile::TempDir {
        let t = tempfile::tempdir().unwrap();
        let whoami = std::process::Command::new("whoami").output().unwrap();
        let user = format!("{}:(OI)(CI)F", String::from_utf8_lossy(&whoami.stdout).trim());
        icacls(t.path(), &["/inheritance:r", "/grant:r", &user, "*S-1-5-18:(OI)(CI)F", "*S-1-5-32-544:(OI)(CI)F"]);
        t
    }

    fn icacls(path: &Path, args: &[&str]) {
        let out = std::process::Command::new("icacls").arg(path).args(args).output().unwrap();
        assert!(out.status.success(), "{out:?}");
    }

    fn agent_dir(root: &Path, name: &str) -> PathBuf {
        let d = root.join(name);
        std::fs::create_dir(&d).unwrap();
        std::fs::write(d.join("gitvolt-agent.exe"), b"").unwrap();
        d
    }

    #[test]
    fn a_folder_another_account_may_enter_is_refused() {
        let t = private();
        assert!(check_private(t.path()).is_ok());
        let file = t.path().join("file");
        std::fs::write(&file, b"").unwrap();
        assert!(check_private(&file).is_err(), "not a folder");
        // A denial (the guests') lets no one in.
        icacls(t.path(), &["/deny", "*S-1-5-32-546:(R)"]);
        assert!(check_private(t.path()).is_ok());
        // Everyone, only to read.
        icacls(t.path(), &["/grant", "*S-1-1-0:(R)"]);
        assert_eq!(check_private(t.path()).unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    }

    /// As on Unix: one unused for a day goes, or one that wasn't to be kept; one in use (its `.lock` open) stays,
    /// however old, and so does a recent one.
    #[test]
    fn stale_agents_go_and_running_or_recent_ones_stay() {
        let t = private();
        let own = agent_dir(t.path(), "agent-0.2.0-aaaa");
        let folder = Folder::open(t.path(), Some(&own)).unwrap();
        let aged = |name: &str| {
            let d = agent_dir(t.path(), name);
            let lock = hold(&d.join(".lock")).unwrap();
            lock.set_modified(SystemTime::now() - 2 * STALE_AFTER).unwrap();
            (d, lock)
        };
        let (stale, lock) = aged("agent-0.1.0-bbbb");
        drop(lock);
        let (running, _held) = aged("agent-0.1.1-cccc");
        let recent = agent_dir(t.path(), "agent-0.1.2-dddd");
        drop(hold(&recent.join(".lock")).unwrap());
        let unkept = agent_dir(t.path(), "agent-0.1.3-eeee");
        drop(Folder::open_as(t.path(), Some(&unkept), true).unwrap());
        assert!(unkept.join(REMOVE).exists());

        let mut removed = folder.remove_stale(STALE_AFTER);
        removed.sort();
        assert_eq!(removed, [stale, unkept]);
        assert!(own.exists() && running.exists() && recent.exists());
        assert!(!folder.remove_own() && own.exists(), "the bootstrap's to remove");
    }

    /// The noted agent is asked by its own event; a note naming a process without one (its pid reused), or none, asks no
    /// one. The note is this agent's until it ends.
    #[tokio::test]
    async fn a_session_asks_only_its_own_agent() {
        let t = private();
        let folder = Folder::open(t.path(), None).unwrap();
        let file = t.path().join("session-ab12.pid");
        let stop = Stop::new("ab12").unwrap();
        for stale in ["4", "4 0123456789abcdef0123456789abcdef", "4 ../x"] {
            std::fs::write(&file, stale).unwrap();
            assert_eq!(folder.take_session("ab12", Some(&stop)), None, "{stale}");
        }
        let said = std::fs::read_to_string(&file).unwrap();
        assert!(said.starts_with(&format!("{} ", std::process::id())), "{said}");

        let note = Note::parse(&said).unwrap();
        assert!(!ask_to_stop("cd34", &note), "another session's");
        assert!(ask_to_stop("ab12", &note));
        stop.asked().await;

        folder.end_session("ab12");
        assert!(!file.exists());
        assert_eq!(folder.take_session("ab12", None), None);
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            std::process::id().to_string(),
            "no event: nothing to ask by"
        );
    }

    /// Another account that made the event first (here open to all, as it would be) could set it, or keep it from being
    /// set: it's refused, and each agent's name is new, told by its private note alone.
    #[test]
    fn an_event_already_there_is_refused() {
        let note = Note { pid: std::process::id(), nonce: "0123456789abcdef0123456789abcdef".into() };
        let name = event_name("ab12", &note);
        // SAFETY: a NUL-terminated name; the handle is closed on drop.
        let theirs = unsafe { OwnedHandle::from_raw_handle(CreateEventW(std::ptr::null(), 1, 0, name.as_ptr())) };
        assert_eq!(new_event(&name).unwrap_err().raw_os_error(), Some(ERROR_ALREADY_EXISTS as i32));
        drop(theirs);
        let ours = new_event(&name).unwrap();
        assert!(ask_to_stop("ab12", &note));
        drop(ours);
        let (a, b) = (Stop::new("ab12").unwrap(), Stop::new("ab12").unwrap());
        assert_ne!(a.note(), b.note());
    }

    /// What the bootstrap relies on: with `.lock` open, no folder above it is renamed, so what was checked stays there.
    #[test]
    fn an_open_file_keeps_the_folders_above_it_in_place() {
        let t = private();
        let (root, moved) = (t.path().join("agents"), t.path().join("moved"));
        std::fs::create_dir(&root).unwrap();
        let own = agent_dir(&root, "agent-0.2.0-aaaa");
        let lock = hold(&own.join(".lock")).unwrap();
        assert!(std::fs::rename(&root, &moved).is_err() && std::fs::rename(&own, &moved).is_err());
        drop(lock);
        std::fs::rename(&root, &moved).unwrap();
    }
}
