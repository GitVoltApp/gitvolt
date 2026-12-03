//! One worktree's journal file: read and migrated, updated under its `flock`, written
//! atomically and privately.

use super::{JOURNAL_VERSION, Journal};
use crate::error::GbError;
use crate::platform::fs::private_file;
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// One worktree's journal file.
pub struct JournalStore {
    dir: PathBuf,
    path: PathBuf,
    lock: PathBuf,
    worktree: String,
}

impl JournalStore {
    pub(crate) fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// `git_dir`: the worktree's canonical git dir (the common dir for the main worktree).
    pub fn new(data_dir: &Path, git_dir: &Path, worktree: &Path) -> Self {
        let name = &Self::hex(&Sha256::digest(git_dir.as_os_str().as_encoded_bytes()))[..16];
        let dir = data_dir.join("journal");
        Self {
            path: dir.join(format!("{name}.json")),
            lock: dir.join(format!("{name}.lock")),
            dir,
            worktree: worktree.display().to_string(),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self) -> Result<Journal, GbError> {
        let _lock = self.locked()?;
        self.read()
    }

    /// Runs `f` on the journal under the lock, and writes it back atomically only if `f` changed it
    /// (or the file is an older version).
    pub fn update<T>(&self, f: impl FnOnce(&mut Journal) -> T) -> Result<T, GbError> {
        let _lock = self.locked()?;
        let (mut j, older) = self.read_versioned()?;
        let before = serde_json::to_vec(&j).map_err(|e| GbError::other(format!("journal: {e}")))?;
        let out = f(&mut j);
        if older || serde_json::to_vec(&j).map_err(|e| GbError::other(format!("journal: {e}")))? != before {
            let bytes = serde_json::to_vec_pretty(&j).map_err(|e| GbError::other(format!("journal: {e}")))?;
            write_private(&self.path, &bytes)?;
        }
        Ok(out)
    }

    /// The 0700 directories, then an exclusive `flock` on `<hash>.lock`.
    fn locked(&self) -> Result<std::fs::File, GbError> {
        let data = self.dir.parent().ok_or_else(|| GbError::other("journal dir has no parent"))?;
        if let Some(parent) = data.parent() {
            std::fs::create_dir_all(parent)?;
        }
        crate::paths::private_dir(data)?;
        crate::paths::private_dir(&self.dir)?;
        lock_exclusive(&self.lock)
    }

    /// Missing: empty. Corrupt or from a newer GitVolt: set aside (renamed, never overwritten),
    /// then empty. Unreadable (EACCES, EIO): an error, so nothing writes over it.
    fn read(&self) -> Result<Journal, GbError> {
        self.read_versioned().map(|(j, _)| j)
    }

    /// `read`, and whether the file is an older version (written back at the next `update`).
    fn read_versioned(&self) -> Result<(Journal, bool), GbError> {
        let bytes = match std::fs::read(&self.path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((Journal::empty(&self.worktree), false)),
            Err(e) => return Err(e.into()),
        };
        let Ok(mut value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
            self.set_aside("corrupt");
            return Ok((Journal::empty(&self.worktree), false));
        };
        let version = value.get("version").and_then(|v| v.as_u64()).unwrap_or(0);
        if version > u64::from(JOURNAL_VERSION) {
            self.set_aside(&format!("v{version}"));
            return Ok((Journal::empty(&self.worktree), false));
        }
        if version < 2 {
            migrate_v1(&mut value);
        }
        match serde_json::from_value::<Journal>(value) {
            Ok(mut j) => {
                // v2 has the same shape; it's written back as the current version.
                j.version = JOURNAL_VERSION;
                Ok((j, version < u64::from(JOURNAL_VERSION)))
            }
            Err(_) => {
                self.set_aside("corrupt");
                Ok((Journal::empty(&self.worktree), false))
            }
        }
    }

    fn set_aside(&self, tag: &str) {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let dest = self.path.with_extension(format!("json.{tag}-{now}"));
        match std::fs::rename(&self.path, &dest) {
            Ok(()) => tracing::warn!("set aside unusable journal {} as {}", self.path.display(), dest.display()),
            Err(e) => tracing::warn!("could not set aside {}: {e}", self.path.display()),
        }
    }
}

/// v1 kept an autostash on its entry (`autostash: { oid, message, target, outcome, dismissed }`):
/// each one not restored or dismissed becomes a `kept` record, so its banner survives.
fn migrate_v1(v: &mut serde_json::Value) {
    use serde_json::json;
    let mut next = v.get("nextId").and_then(|n| n.as_u64()).unwrap_or(1).max(1);
    let mut kept = Vec::new();
    for stack in ["undo", "redo", "recovery"] {
        let Some(entries) = v.get_mut(stack).and_then(|s| s.as_array_mut()) else { continue };
        for e in entries {
            let (label, at) =
                (e.get("label").cloned().unwrap_or(json!("")), e.get("atMs").cloned().unwrap_or(json!(0)));
            let Some(a) = e.as_object_mut().and_then(|o| o.remove("autostash")).filter(|a| a.is_object()) else {
                continue;
            };
            let status = a["outcome"]["status"].as_str().unwrap_or("pending");
            if a["dismissed"] == json!(true) || status == "restored" {
                continue;
            }
            let reason = match status {
                "refused" => json!({"status": "refused"}),
                "conflicts" => json!({"status": "conflicts", "files": a["outcome"]["files"], "binary": false}),
                _ => json!({"status": "interrupted"}),
            };
            kept.push(json!({"id": next, "oid": a["oid"], "message": a["message"], "label": label, "target": a["target"], "reason": reason, "createdMs": at}));
            next += 1;
        }
    }
    if let Some(o) = v.as_object_mut() {
        o.insert("kept".into(), json!(kept));
        o.insert("nextId".into(), json!(next));
        o.insert("version".into(), json!(JOURNAL_VERSION));
    }
}

/// `path` opened (created 0600) under an exclusive `flock` (`LockFileEx` on Windows), waiting
/// for it; closing the file releases it.
pub(crate) fn lock_exclusive(path: &Path) -> Result<std::fs::File, GbError> {
    let file =
        private_file(std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false)).open(path)?;
    file.lock()?;
    Ok(file)
}

/// Temp file (0600) + fsync + rename + directory fsync.
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> Result<(), GbError> {
    static SEQ: AtomicU32 = AtomicU32::new(0);
    let dir = path.parent().ok_or_else(|| GbError::other("journal path has no parent"))?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = dir.join(format!(".{name}.{}.{}.tmp", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed)));
    let written = (|| -> std::io::Result<()> {
        let mut f = private_file(std::fs::OpenOptions::new().write(true).create_new(true)).open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    })();
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    crate::platform::fs::sync_dir(dir)?;
    Ok(())
}
