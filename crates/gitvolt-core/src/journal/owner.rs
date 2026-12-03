//! Which instance owns an entry in flight: an `Owner` is alive while it holds the `flock` on its
//! file in `<data>/owners/` (`OwnerLock`).

use crate::error::GbError;
use crate::platform::fs::{FileId, private_file};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

/// A GitVolt instance that writes journals: the process (pid and start time, so a reused pid
/// isn't taken for it) and the `Api` in it. It's alive while it holds the exclusive `flock` on
/// its file in `<data>/owners/` (`OwnerLock`); the kernel releases that when the process dies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Owner {
    pub pid: u32,
    /// `/proc/<pid>/stat`'s start time (clock ticks since boot); 0 where unknown.
    pub start: u64,
    /// Which `Api` of the process (tests run several, one after another).
    pub instance: u64,
}

impl Owner {
    fn file(&self, data_dir: &Path) -> PathBuf {
        data_dir.join("owners").join(format!("{}-{}-{}.lock", self.pid, self.start, self.instance))
    }

    /// Whether the instance still runs: its owner file is still locked.
    pub fn alive(&self, data_dir: &Path) -> bool {
        let Ok(file) = std::fs::OpenOptions::new().read(true).write(true).open(self.file(data_dir)) else {
            return false;
        };
        matches!(file.try_lock(), Err(std::fs::TryLockError::WouldBlock))
    }
}

/// This process's start time, from `/proc/self/stat` (field 22, after the parenthesised name).
fn process_start() -> u64 {
    std::fs::read_to_string("/proc/self/stat")
        .ok()
        .and_then(|s| s.rsplit_once(')').and_then(|(_, rest)| rest.split_whitespace().nth(19)?.parse().ok()))
        .unwrap_or(0)
}

/// An instance's owner `flock` (`LockFileEx` on Windows), held for the `Api`'s life: the file,
/// locked, released when it closes.
pub struct OwnerLock {
    pub owner: Owner,
    _lock: std::fs::File,
}

impl OwnerLock {
    pub fn acquire(data_dir: &Path) -> Result<Self, GbError> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let owner =
            Owner { pid: std::process::id(), start: process_start(), instance: NEXT.fetch_add(1, Ordering::Relaxed) };
        if let Some(parent) = data_dir.parent() {
            std::fs::create_dir_all(parent)?;
        }
        crate::paths::private_dir(data_dir)?;
        crate::paths::private_dir(&data_dir.join("owners"))?;
        // Another instance's `sweep` may unlink the file between our open and our flock (it was
        // still unlocked then): the lock would then be on a file no one can find, and this
        // instance would look dead. Locked, the path must still be our file.
        let path = owner.file(data_dir);
        loop {
            let lock = private_file(std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false))
                .open(&path)?;
            lock.try_lock().map_err(|e| GbError::from(std::io::Error::from(e)))?;
            let (ours, there) = (FileId::of(&lock)?, FileId::of_path(&path));
            if there.is_ok_and(|t| t == ours) {
                return Ok(Self { owner, _lock: lock });
            }
        }
    }

    /// Owner files whose instance is gone (left by a crash), so they don't pile up.
    pub fn sweep(data_dir: &Path) {
        let Ok(entries) = std::fs::read_dir(data_dir.join("owners")) else { return };
        for e in entries.flatten() {
            let p = e.path();
            let Ok(file) = std::fs::OpenOptions::new().read(true).write(true).open(&p) else { continue };
            if file.try_lock().is_ok() {
                let _ = std::fs::remove_file(&p);
                drop(file);
            }
        }
    }
}
