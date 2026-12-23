//! Save a working file from the editable working copy: in the
//! file's loaded encoding, BOM and line endings, atomically (temp + rename in the same folder,
//! mode kept), only if its bytes still hash to the base the editor loaded. Journaled: Undo puts the file back as it was before the save.

use crate::api::Api;
use crate::blob::{decode_blob, safe_join, working_tree_encoding, worktree_id};
use crate::error::{GbError, GbErrorKind};
use crate::events::{ChangeKind, OpKind};
use crate::journal::{UndoKind, snapshot};
use crate::payload::Eol;
use crate::write::types::{Expect, WriteResult};
use crate::write::{Plan, Pre, Staging, WriteClass, WriteCx, WriteIntent, run_write};
use serde::Serialize;
use std::io::Write;
use std::path::Path;
use ts_rs::TS;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SaveOutcome {
    /// The written bytes' `worktree_id`: the editor's next base.
    pub hash: String,
}

/// `text` in `encoding` (as `decode_blob` named it), with the file's line endings (`Mixed` and
/// `None` keep the editor's) and its BOM when it had one.
pub(crate) fn encode(text: &str, encoding: &str, eol: Eol, bom: bool) -> Result<Vec<u8>, GbError> {
    let text = match eol {
        Eol::Crlf => text.replace("\r\n", "\n").replace('\n', "\r\n"),
        Eol::Lf => text.replace("\r\n", "\n"),
        Eol::Mixed | Eol::None => text.to_string(),
    };
    let bad = || GbError::new(GbErrorKind::InvalidInput, format!("This text can't be saved as {encoding}"));
    let utf16 = |le: bool| {
        let mut out = if bom { if le { vec![0xFF, 0xFE] } else { vec![0xFE, 0xFF] } } else { Vec::new() };
        for u in text.encode_utf16() {
            out.extend(if le { u.to_le_bytes() } else { u.to_be_bytes() });
        }
        out
    };
    Ok(match encoding {
        "UTF-8" => text.into_bytes(),
        "UTF-8 BOM" => [b"\xEF\xBB\xBF".as_slice(), text.as_bytes()].concat(),
        "UTF-16LE" => utf16(true),
        "UTF-16BE" => utf16(false),
        // `decode_blob`'s Latin-1 maps each byte to the char of that value; this is its inverse.
        "ISO-8859-1" => {
            text.chars().map(|c| u8::try_from(u32::from(c)).map_err(|_| bad())).collect::<Result<_, _>>()?
        }
        other => {
            let enc = encoding_rs::Encoding::for_label(other.as_bytes()).ok_or_else(bad)?;
            let (out, _, had_errors) = enc.encode(&text);
            if had_errors {
                return Err(bad());
            }
            out.into_owned()
        }
    })
}

/// Temp file in the same folder, the old mode, fsync, rename over.
pub(crate) fn write_atomic(file: &Path, bytes: &[u8]) -> Result<(), GbError> {
    let dir = file.parent().ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, "no folder to save into"))?;
    let perms = std::fs::metadata(file)?.permissions();
    let mut tmp = tempfile::Builder::new().prefix(".gitvolt-save-").tempfile_in(dir)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    std::fs::set_permissions(tmp.path(), perms)?;
    tmp.persist(file).map_err(|e| GbError::from(e.error))?;
    // Make the rename itself durable; best effort (some filesystems can't fsync a directory).
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
    Ok(())
}

/// What `plan` checked under the lock, for `run` to write.
#[derive(Default)]
struct Checked {
    file: Option<std::path::PathBuf>,
    bytes: Vec<u8>,
}

/// An edit of a working-tree file, saved. Journaled: a `before` and an
/// `after` snapshot of its one path, as a discard's, so Undo puts the file back as it was
/// and Redo as saved.
///
/// `suggestion`: a review comment's suggested change applied to the working copy:
/// the same write, under its own label, and never merged into a save before or
/// after it, so Undo takes back the suggestion alone.
struct WriteWorktreeFile {
    path: String,
    text: String,
    base: String,
    suggestion: bool,
    checked: std::sync::Mutex<Checked>,
}

/// A path inside a nested repository (a submodule, an embedded clone): that repository's file,
/// which this one's snapshot can't carry.
fn in_nested_repo(root: &Path, rel: &str) -> bool {
    let parts: Vec<&str> = rel.split('/').collect();
    let mut dir = root.to_path_buf();
    parts[..parts.len().saturating_sub(1)].iter().any(|p| {
        dir.push(p);
        dir.join(".git").symlink_metadata().is_ok()
    })
}

/// Whether the index tracks `path`. A conflicted entry is the merge tool's, and an intent-to-add
/// one can't come back on Undo (as a discard's): both refused.
fn tracked(root: &Path, path: &str) -> Result<bool, GbError> {
    use gix::index::entry::Flags;
    let gix_err = |e: &dyn std::fmt::Display| GbError::other(e.to_string());
    let repo = gix::open(root).map_err(|e| gix_err(&e))?;
    let index = repo.index_or_empty().map_err(|e| gix_err(&e))?;
    let mut found = false;
    for e in index.entries().iter().filter(|e| e.path(&index) == path.as_bytes()) {
        if e.stage_raw() != 0 {
            return Err(GbError::new(
                GbErrorKind::InProgress,
                format!("{path} has merge conflicts: resolve it in the merge tool"),
            ));
        }
        if e.flags.contains(Flags::INTENT_TO_ADD) {
            return Err(GbError::new(
                GbErrorKind::InvalidInput,
                format!("{path} is intent-to-add (git add -N): stage it or unstage it first"),
            ));
        }
        found = true;
    }
    Ok(found)
}

impl WriteWorktreeFile {
    fn changed(&self) -> GbError {
        GbError::stale(format!("{} changed on disk", self.path))
    }
}

impl WriteIntent for WriteWorktreeFile {
    type Outcome = SaveOutcome;
    fn kind(&self) -> OpKind {
        OpKind::Save
    }
    fn label(&self) -> String {
        if self.suggestion { format!("apply the suggestion to {}", self.path) } else { format!("save {}", self.path) }
    }
    fn class(&self) -> WriteClass {
        WriteClass::Immediate
    }
    fn undo(&self) -> Option<UndoKind> {
        Some(UndoKind::Restore)
    }
    /// An Edit stop is where editing a file matters most.
    fn allowed_in_progress(&self) -> bool {
        true
    }
    fn staging(&self) -> Staging {
        Staging::Keep
    }
    /// Saves of one file in a row are one entry: Undo goes back to before the first.
    fn coalesces(&self) -> bool {
        !self.suggestion
    }
    /// Every refusal comes before the snapshot, so a refused save leaves no journal entry: a path
    /// outside the worktree (`..`, absolute, through a symlinked folder, into `.git` or a nested
    /// repository), anything but a regular, writable text file, a base that no longer matches
    /// (Stale), text the file's encoding can't hold.
    async fn plan(&self, pre: &Pre<'_>) -> Result<Plan, GbError> {
        let file = safe_join(pre.root, &self.path)?;
        if in_nested_repo(pre.root, &self.path) {
            return Err(GbError::new(
                GbErrorKind::InvalidInput,
                format!("{} is in a nested repository: edit it there", self.path),
            ));
        }
        let meta = std::fs::symlink_metadata(&file).map_err(|_| self.changed())?;
        if !meta.file_type().is_file() {
            return Err(GbError::new(
                GbErrorKind::InvalidInput,
                format!("{} isn't a regular file: edit it in your editor", self.path),
            ));
        }
        if crate::platform::fs::mode(&meta) & 0o200 == 0 {
            return Err(GbError::new(
                GbErrorKind::InvalidInput,
                format!("{} is read-only: make it writable first", self.path),
            ));
        }
        let bytes = std::fs::read(&file)?;
        if worktree_id(pre.h.object_hash(), &bytes) != self.base {
            return Err(self.changed());
        }
        let declared = working_tree_encoding(&pre.api.cli, pre.root, &self.path).await?;
        let loaded = decode_blob(&bytes, declared.as_deref());
        if loaded.binary {
            return Err(GbError::new(
                GbErrorKind::InvalidInput,
                format!("{} is binary: edit it in your editor", self.path),
            ));
        }
        let bom = encoding_rs::Encoding::for_bom(&bytes).is_some();
        let out = encode(&self.text, &loaded.encoding, loaded.eol, bom)?;
        let untracked = if tracked(pre.root, &self.path)? { Vec::new() } else { vec![self.path.clone()] };
        *self.checked.lock().map_err(|_| GbError::other("the save's plan is poisoned"))? =
            Checked { file: Some(file), bytes: out };
        Ok(Plan { snapshot: Some((vec![self.path.clone()], untracked)), ..Plan::default() })
    }
    async fn run(&self, cx: &mut WriteCx<'_>) -> Result<SaveOutcome, GbError> {
        let snap = cx.snapshot.clone().ok_or_else(|| GbError::other("the save has no snapshot"))?;
        let Checked { file, bytes } =
            std::mem::take(&mut *self.checked.lock().map_err(|_| GbError::other("the save's plan is poisoned"))?);
        let file = file.ok_or_else(|| GbError::other("the save has no plan"))?;
        // Changed since the plan (another program): the snapshot may not hold what the user
        // loaded, so nothing is written.
        if std::fs::read(&file).map(|b| worktree_id(cx.h.object_hash(), &b) != self.base).unwrap_or(true) {
            return Err(self.changed());
        }
        cx.partial = true;
        write_atomic(&file, &bytes)?;
        cx.after = Some(snapshot::create(&cx.snapshots(), &self.label(), &snap.paths, &snap.untracked).await?);
        cx.touch(ChangeKind::Worktree);
        Ok(SaveOutcome { hash: worktree_id(cx.h.object_hash(), &bytes) })
    }
}

pub(crate) async fn write_worktree_file(
    api: &Api,
    repo: u32,
    worktree: &str,
    path: String,
    text: String,
    base: String,
) -> Result<WriteResult<SaveOutcome>, GbError> {
    run_write(
        api,
        repo,
        worktree,
        Expect::default(),
        WriteWorktreeFile { path, text, base, suggestion: false, checked: Default::default() },
    )
    .await
}

/// A review comment's suggestion applied to the working copy: `text` is the file with the
/// suggested lines in, as the UI made it from the text it loaded (`base`, as a save's); `expect`:
/// HEAD at the MR's head, as the UI checked it.
pub(crate) async fn apply_suggestion(
    api: &Api,
    repo: u32,
    worktree: &str,
    path: String,
    text: String,
    base: String,
    expect: Expect,
) -> Result<WriteResult<SaveOutcome>, GbError> {
    run_write(
        api,
        repo,
        worktree,
        expect,
        WriteWorktreeFile { path, text, base, suggestion: true, checked: Default::default() },
    )
    .await
}

// --- Create file ---
/// A new, empty file in the worktree, with any folders its path names. Journaled
/// as a restore of its path and the folders it made: Undo removes them, Redo makes them again.
struct CreateWorktreeFile {
    path: String,
}

impl CreateWorktreeFile {
    fn bad(&self, why: &str) -> GbError {
        GbError::new(GbErrorKind::InvalidInput, format!("{} {why}", self.path))
    }
}

impl WriteIntent for CreateWorktreeFile {
    type Outcome = SaveOutcome;
    fn kind(&self) -> OpKind {
        OpKind::Save
    }
    /// Not the save's label: a save's coalescing (`coalesces`, run_write) matches the previous
    /// entry's label and kind, so a Ctrl+S right after the create is its own Undo step, never
    /// folded into the create (whose Undo would delete the file and the edits with it).
    fn label(&self) -> String {
        format!("create {}", self.path)
    }
    fn class(&self) -> WriteClass {
        WriteClass::Immediate
    }
    fn undo(&self) -> Option<UndoKind> {
        Some(UndoKind::Restore)
    }
    fn allowed_in_progress(&self) -> bool {
        true
    }
    fn staging(&self) -> Staging {
        Staging::Keep
    }
    /// Every refusal comes before the snapshot: a path that isn't plainly inside the worktree
    /// (absolute, `..`, a `.git` segment, through a symlink, into a nested repository), one under
    /// a file, one that already exists. The snapshot's P is the file, then the folders it makes,
    /// deepest first: the order Undo removes them in.
    async fn plan(&self, pre: &Pre<'_>) -> Result<Plan, GbError> {
        crate::blob::check_relative(&self.path)?;
        let root = crate::platform::fs::canonicalize(pre.root)?;
        let parts: Vec<&str> = self.path.split('/').collect();
        let mut dir = root.clone();
        let mut made = Vec::new();
        for (i, part) in parts[..parts.len() - 1].iter().enumerate() {
            dir.push(part);
            match dir.symlink_metadata() {
                Ok(m) if m.file_type().is_symlink() => return Err(self.bad("goes through a symbolic link")),
                Ok(m) if !m.is_dir() => {
                    return Err(self.bad(&format!("can't be made: {} is a file", parts[..=i].join("/"))));
                }
                Ok(_) if dir.join(".git").symlink_metadata().is_ok() => {
                    return Err(self.bad("is in a nested repository: create it there"));
                }
                Ok(_) => {}
                Err(_) => made.push(parts[..=i].join("/")),
            }
        }
        if root.join(&self.path).symlink_metadata().is_ok() {
            return Err(self.bad("already exists"));
        }
        let mut p = vec![self.path.clone()];
        p.extend(made.into_iter().rev());
        Ok(Plan { snapshot: Some((p.clone(), p)), ..Plan::default() })
    }
    async fn run(&self, cx: &mut WriteCx<'_>) -> Result<SaveOutcome, GbError> {
        let snap = cx.snapshot.clone().ok_or_else(|| GbError::other("the create has no snapshot"))?;
        let file = cx.root.join(&self.path);
        cx.partial = true;
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        // `create_new`: a file made there since the plan is never overwritten.
        std::fs::OpenOptions::new().write(true).create_new(true).open(&file).map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => self.bad("already exists"),
            _ => e.into(),
        })?;
        cx.after = Some(snapshot::create(&cx.snapshots(), &self.label(), &snap.paths, &snap.untracked).await?);
        cx.touch(ChangeKind::Worktree);
        Ok(SaveOutcome { hash: worktree_id(cx.h.object_hash(), b"") })
    }
}

pub(crate) async fn create_worktree_file(
    api: &Api,
    repo: u32,
    worktree: &str,
    path: String,
) -> Result<WriteResult<SaveOutcome>, GbError> {
    run_write(api, repo, worktree, Expect::default(), CreateWorktreeFile { path }).await
}

#[cfg(test)]
mod tests;
