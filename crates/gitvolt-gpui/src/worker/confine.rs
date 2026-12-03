//! Linux: what a worker (a video's, or the PDF and Mermaid one) can't do once it's started, beyond its memory limit.
//! Landlock, best effort: a kernel without it (before 5.13, or with it left out of the LSMs) gets the limit and the rest
//! of this only. Called first thing, while the process has one thread: Landlock holds the thread that asks and the
//! threads it starts after.
//!
//! It may write no file but under `/dev` (the sound and GPU devices, `/dev/shm`), open no TCP connection and bind no
//! port (kernel 6.7 on), and signal no process outside itself (6.12 on). It still reads what the user can, and reaches
//! local sockets (the sound server's; an X server's too): a seccomp filter fine enough for mpv, FFmpeg and every sound
//! and GPU stack isn't one to keep working blind.

use std::ffi::c_long;
use std::os::fd::{AsRawFd, FromRawFd};

const CREATE_RULESET_VERSION: u32 = 1;
const RULE_PATH_BENEATH: c_long = 1;

const FS_WRITE_FILE: u64 = 1 << 1;
const FS_REMOVE_DIR: u64 = 1 << 4;
const FS_REMOVE_FILE: u64 = 1 << 5;
const FS_MAKE_CHAR: u64 = 1 << 6;
const FS_MAKE_DIR: u64 = 1 << 7;
const FS_MAKE_REG: u64 = 1 << 8;
const FS_MAKE_SOCK: u64 = 1 << 9;
const FS_MAKE_FIFO: u64 = 1 << 10;
const FS_MAKE_BLOCK: u64 = 1 << 11;
const FS_MAKE_SYM: u64 = 1 << 12;
const FS_REFER: u64 = 1 << 13;
const FS_TRUNCATE: u64 = 1 << 14;
const NET_BIND_TCP: u64 = 1 << 0;
const NET_CONNECT_TCP: u64 = 1 << 1;
const SCOPE_SIGNAL: u64 = 1 << 1;

/// `struct landlock_ruleset_attr`: a kernel that knows fewer fields takes it whole while the ones it doesn't are 0.
#[repr(C)]
struct RulesetAttr {
    handled_access_fs: u64,
    handled_access_net: u64,
    scoped: u64,
}

/// `struct landlock_path_beneath_attr`, packed as the kernel's.
#[repr(C, packed)]
struct PathBeneath {
    allowed_access: u64,
    parent_fd: i32,
}

/// What's handled, by the kernel's Landlock ABI: each version adds rights it can take away.
fn handled(abi: i64) -> RulesetAttr {
    let mut fs = FS_WRITE_FILE
        | FS_REMOVE_DIR
        | FS_REMOVE_FILE
        | FS_MAKE_CHAR
        | FS_MAKE_DIR
        | FS_MAKE_REG
        | FS_MAKE_SOCK
        | FS_MAKE_FIFO
        | FS_MAKE_BLOCK
        | FS_MAKE_SYM;
    if abi >= 2 {
        fs |= FS_REFER;
    }
    if abi >= 3 {
        fs |= FS_TRUNCATE;
    }
    RulesetAttr {
        handled_access_fs: fs,
        handled_access_net: if abi >= 4 { NET_BIND_TCP | NET_CONNECT_TCP } else { 0 },
        scoped: if abi >= 6 { SCOPE_SIGNAL } else { 0 },
    }
}

/// The worker's confinement: its memory limit, no core dump, killed when the app goes (even hung, its pipe unread),
/// no new privileges, and Landlock's rules where the kernel has them. Whether Landlock took.
pub(crate) fn confine() -> bool {
    super::limit_memory();
    rustix::process::set_parent_process_death_signal(Some(rustix::process::Signal::KILL)).ok();
    // Landlock asks for it, and a setuid program run from here gains nothing.
    if rustix::thread::set_no_new_privs(true).is_err() {
        return false;
    }
    landlock().is_ok()
}

fn landlock() -> std::io::Result<()> {
    let check = |r: c_long| if r < 0 { Err(std::io::Error::last_os_error()) } else { Ok(r) };
    // SAFETY: Landlock's three system calls, each with what its man page asks: the version query takes no attributes,
    // the attributes and the rule are `repr(C)` and outlive the calls, and the descriptors are this function's own.
    unsafe {
        let abi = check(libc::syscall(
            libc::SYS_landlock_create_ruleset,
            std::ptr::null::<RulesetAttr>(),
            0usize,
            CREATE_RULESET_VERSION,
        ))?;
        let attr = handled(abi);
        let ruleset = check(libc::syscall(
            libc::SYS_landlock_create_ruleset,
            &raw const attr,
            std::mem::size_of::<RulesetAttr>(),
            0u32,
        ))?;
        let ruleset = std::os::fd::OwnedFd::from_raw_fd(ruleset as i32);
        // Writes under /dev: sound and GPU devices are opened for writing, and some sound servers share memory there.
        if let Ok(dev) = std::fs::File::open("/dev") {
            let rule = PathBeneath { allowed_access: attr.handled_access_fs, parent_fd: dev.as_raw_fd() };
            check(libc::syscall(
                libc::SYS_landlock_add_rule,
                ruleset.as_raw_fd(),
                RULE_PATH_BENEATH,
                &raw const rule,
                0u32,
            ))?;
        }
        check(libc::syscall(libc::SYS_landlock_restrict_self, ruleset.as_raw_fd(), 0u32))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn each_landlock_version_takes_away_what_it_can() {
        let v1 = handled(1);
        assert_eq!((v1.handled_access_fs & (FS_REFER | FS_TRUNCATE), v1.handled_access_net, v1.scoped), (0, 0, 0));
        assert_ne!(v1.handled_access_fs & FS_WRITE_FILE, 0);
        let v4 = handled(4);
        assert_eq!(v4.handled_access_net, NET_BIND_TCP | NET_CONNECT_TCP);
        assert_ne!(v4.handled_access_fs & FS_TRUNCATE, 0);
        assert_eq!(handled(6).scoped, SCOPE_SIGNAL);
    }

    /// The child's side of the next test: confined, in a process of its own (it can't be undone).
    #[test]
    fn confined_the_child_writes_nothing() {
        let Some(dir) = std::env::var_os("GITVOLT_TEST_CONFINE") else { return };
        assert!(confine(), "Landlock didn't take");
        let dir = std::path::PathBuf::from(dir);
        // A thread started after has the same rules, as mpv's do.
        let wrote = std::thread::spawn(move || std::fs::write(dir.join("planted"), b"x")).join().unwrap();
        assert_eq!(wrote.unwrap_err().kind(), std::io::ErrorKind::PermissionDenied);
        assert!(std::fs::OpenOptions::new().write(true).open("/dev/null").is_ok(), "devices stay writable");
        if handled(landlock_abi()).handled_access_net != 0 {
            assert!(std::net::TcpListener::bind("127.0.0.1:0").is_err(), "no port");
        }
        println!("confined");
    }

    fn landlock_abi() -> i64 {
        // SAFETY: the version query, as in `landlock`.
        unsafe {
            libc::syscall(
                libc::SYS_landlock_create_ruleset,
                std::ptr::null::<RulesetAttr>(),
                0usize,
                CREATE_RULESET_VERSION,
            )
        }
    }

    #[test]
    fn a_confined_worker_cant_write_files_or_listen() {
        if landlock_abi() < 1 {
            return;
        }
        let dir = std::env::temp_dir().join(format!("gitvolt-confine-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "worker::confine::tests::confined_the_child_writes_nothing", "--nocapture"])
            .env("GITVOLT_TEST_CONFINE", &dir)
            .output()
            .unwrap();
        let planted = dir.join("planted").exists();
        std::fs::remove_dir_all(&dir).ok();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success() && text.contains("confined"), "{text}{}", String::from_utf8_lossy(&out.stderr));
        assert!(!planted);
    }
}
