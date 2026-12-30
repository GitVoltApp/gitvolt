//! The objects a write makes itself: trees, commits and blobs, the bytes git would store, put in the repository's own
//! object folder without a git process. Objects only: refs, the index and the files are git's to write.
//!
//! An object is named by its content, so the same bytes under the same name are git's object whoever stored them. The
//! rest is what `Made::open` checks (this process sees the repository git does, with no setting that has an object
//! stored otherwise) and `store_loose` does (whole or not there, as durable as git's own, what it names first).

use super::WriteToken;
use crate::error::{GbError, gix_err};
use crate::git::GitCli;
use crate::rules::{Rules, unset};
use gix::ObjectId;
use gix::bstr::ByteSlice;
use gix::objs::Kind;
use gix::objs::tree::{EntryKind, EntryMode};
use std::cell::RefCell;
use std::io::{self, Write};
use std::path::Path;

/// A repository to make objects in: held in memory, where the reads of `repo` find them, until `store`.
pub(crate) struct Made {
    pub repo: gix::Repository,
    /// How `git add` to an index of its own reads a worktree's file; `None`: git is to read them, and to store what's made.
    pub rules: Option<Rules>,
    /// `Some`: objects are stored here, flushed to the disk or not.
    flushed: Option<bool>,
    /// What's held, in the order it was made: an object after the ones it names.
    order: RefCell<Vec<ObjectId>>,
    /// How many bytes that is.
    held: std::cell::Cell<usize>,
}

/// Past this much, what's held goes to the disk.
const MOST_HELD: usize = 64 * 1024 * 1024;

impl Made {
    pub(crate) async fn open(cli: &GitCli, _proof: &WriteToken, root: &Path) -> Result<Self, GbError> {
        let alike = cli.reads_alike().await;
        let mut repo = gix::open(root).map_err(gix_err)?;
        // For an index of its own, which has no attributes (`journal::snapshot`).
        let index = gix::index::State::new(repo.object_hash());
        let rules = if alike { Rules::of(&repo, &index) } else { None };
        let flushed = rules.as_ref().and_then(|_| flushed(&repo));
        if flushed.is_some() {
            repo.objects.enable_object_memory();
        }
        Ok(Self { repo, rules, flushed, order: Default::default(), held: Default::default() })
    }

    /// Whether objects are stored here; git is to store them otherwise (a tree put is stored at once then).
    pub(crate) fn here(&self) -> bool {
        self.flushed.is_some()
    }

    /// An object, made but not stored yet.
    pub(crate) fn put(&self, kind: Kind, data: &[u8]) -> Result<ObjectId, GbError> {
        let id = gix::objs::compute_hash(self.repo.object_hash(), kind, data).map_err(gix_err)?;
        if self.repo.has_object(id) {
            // As git does: an old object nothing refers to yet isn't pruned right after.
            if self.here() {
                let file = loose_path(&self.repo, &id);
                let _ = crate::platform::fs::set_modified(file, std::time::SystemTime::now());
            }
            return Ok(id);
        }
        gix::objs::Write::write_buf(&self.repo.objects, kind, data).map_err(gix_err)?;
        self.order.borrow_mut().push(id);
        self.held.set(self.held.get() + data.len());
        Ok(id)
    }

    /// `store`, if much is held.
    pub(crate) fn store_some(&mut self) -> Result<(), GbError> {
        if self.held.get() > MOST_HELD { self.store() } else { Ok(()) }
    }

    /// Stores what was made since. An error leaves whole objects only, each with all it names.
    pub(crate) fn store(&mut self) -> Result<(), GbError> {
        let Some(flushed) = self.flushed else { return Ok(()) };
        let order = std::mem::take(&mut *self.order.borrow_mut());
        self.held.set(0);
        let mut held = self.repo.objects.set_object_memory(Default::default()).unwrap_or_default();
        let objects: Vec<_> =
            order.into_iter().filter_map(|id| held.remove(&id).map(|(kind, data)| (id, kind, data))).collect();
        store_loose(&self.repo, &objects, flushed)
            .map_err(|e| GbError { message: format!("storing git objects: {e}"), ..GbError::from(e) })
    }
}

/// Whether git flushes a loose object to the disk before it gives it its name (`core.fsync`, by default on Windows
/// only), when nothing else about storing one is configured; `None`: something is, or can't be told.
fn flushed(repo: &gix::Repository) -> Option<bool> {
    let shared = repo.config_snapshot().string("core.sharedRepository").map(|v| v.to_str_lossy().to_ascii_lowercase());
    if !matches!(shared.as_deref(), None | Some("false" | "umask" | "0" | "no" | "off"))
        || !unset(repo, &["extensions.compatObjectFormat"])
        || !repo.common_dir().join("objects").is_dir()
    {
        return None;
    }
    let config = repo.config_snapshot();
    let mut flushed = cfg!(windows);
    if let Some(all) = config.string("core.fsync") {
        let all = all.to_str_lossy();
        let loose = |c: &str| matches!(c, "loose-object" | "objects" | "committed" | "added" | "all");
        let parts: Vec<&str> = all.split([',', ' ']).map(str::trim).filter(|c| !c.is_empty()).collect();
        let without = parts.iter().any(|c| *c == "none" || c.strip_prefix('-').is_some_and(loose));
        flushed = (flushed && !without) || parts.iter().any(|c| loose(c));
    }
    Some(flushed || config.boolean("core.fsyncObjectFiles") == Some(true))
}

fn loose_path(repo: &gix::Repository, id: &ObjectId) -> std::path::PathBuf {
    gix::odb::loose::Store::at(repo.common_dir().join("objects"), repo.object_hash()).object_path(id)
}

/// Each object written whole beside the others (as git's own `tmp_obj_*`, which its `prune` clears after a crash),
/// flushed, and closed; then moved to its name, in their order.
fn store_loose(repo: &gix::Repository, objects: &[(ObjectId, Kind, Vec<u8>)], flushed: bool) -> io::Result<()> {
    let dir = repo.common_dir().join("objects");
    let write = |(_, kind, data): &(ObjectId, Kind, Vec<u8>)| -> io::Result<tempfile::TempPath> {
        let mut builder = tempfile::Builder::new();
        #[cfg(unix)]
        builder.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o444));
        let file = builder.prefix("tmp_obj_").tempfile_in(&dir)?;
        let mut packed = gix::zlib::stream::deflate::Write::new(file, gix::zlib::Compression::BEST_SPEED);
        packed.write_all(&gix::objs::encode::loose_header(*kind, data.len() as u64))?;
        packed.write_all(data)?;
        packed.flush()?;
        let file = packed.into_inner();
        if flushed {
            file.as_file().sync_all()?;
        }
        Ok(file.into_temp_path())
    };
    // Most of an object's time is the disk's.
    let share = objects.len().div_ceil(8).max(1);
    let written: Vec<io::Result<Vec<tempfile::TempPath>>> = std::thread::scope(|s| {
        let parts: Vec<_> = objects.chunks(share).map(|part| s.spawn(|| part.iter().map(&write).collect())).collect();
        parts.into_iter().map(|p| p.join().unwrap_or_else(|_| Err(io::Error::other("a write panicked")))).collect()
    });
    let written = written.into_iter().collect::<io::Result<Vec<_>>>()?;
    for ((id, ..), from) in objects.iter().zip(written.into_iter().flatten()) {
        let to = loose_path(repo, id);
        if let Some(folder) = to.parent()
            && let Err(e) = std::fs::create_dir(folder)
            && e.kind() != io::ErrorKind::AlreadyExists
        {
            return Err(e);
        }
        if let Err(e) = from.persist(&to)
            // Another process stored it meanwhile (Windows doesn't replace a read-only file).
            && !to.is_file()
        {
            return Err(e.error);
        }
    }
    Ok(())
}

/// The commit `git commit-tree --no-gpg-sign <tree> [-p <parent>]... -m <message>` makes, by `who` (`name <email>`) at
/// `author` and `committer` (`<seconds> <zone>`). `None`: git would write the message otherwise.
pub(crate) fn commit(
    repo: &gix::Repository,
    tree: &str,
    parents: &[&str],
    (who, author, committer): (&str, &str, &str),
    message: &str,
) -> Option<Vec<u8>> {
    // It rewrites what it doesn't take for UTF-8 (these code points are none to it), and names another encoding.
    let odd = |c: char| c == '\0' || (c as u32) & 0xfffe == 0xfffe || matches!(c, '\u{fdd0}'..='\u{fdef}');
    if message.is_empty() || message.contains(odd) || !unset(repo, &["i18n.commitEncoding"]) {
        return None;
    }
    let mut data = format!("tree {tree}\n");
    for p in parents {
        data += &format!("parent {p}\n");
    }
    data += &format!("author {who} {author}\ncommitter {who} {committer}\n\n{message}");
    if !message.ends_with('\n') {
        data.push('\n');
    }
    Some(data.into_bytes())
}

/// The date git gives a commit made now: `var`'s (`GIT_AUTHOR_DATE`) when it's set, in git's own format, else now.
/// `None`: a date only git reads.
pub(crate) fn date(var: Option<std::ffi::OsString>) -> Option<String> {
    let zone = |z: &str| {
        let sign = z.strip_prefix(['+', '-'])?;
        (sign.len() == 4 && sign.bytes().all(|b| b.is_ascii_digit()) && z != "-0000").then_some(())
    };
    match var {
        None => {
            // Windows' own reading of `TZ` is another one.
            if cfg!(windows) && std::env::var_os("TZ").is_some() {
                return None;
            }
            let now = gix::date::Time::now_local_or_utc();
            let (sign, minutes) = (if now.offset < 0 { '-' } else { '+' }, now.offset.unsigned_abs() / 60);
            Some(format!("{} {sign}{:02}{:02}", now.seconds, minutes / 60, minutes % 60))
        }
        Some(v) => {
            let (seconds, z) = v.to_str()?.strip_prefix('@')?.split_once(' ')?;
            zone(z)?;
            (seconds.len() == 10 && seconds.bytes().all(|b| b.is_ascii_digit())).then(|| format!("{seconds} {z}"))
        }
    }
}

/// The tree `index` would write (`git write-tree`), its intent-to-add entries left out: git's own cached ones where
/// they still stand, the others made in `made`. `None`: git is to say (unmerged entries, a sparse index, a missing
/// object, a file in a folder's place).
pub(crate) fn index_tree(made: &Made, index: &gix::index::State) -> Result<Option<ObjectId>, GbError> {
    if index.is_sparse() {
        return Ok(None);
    }
    let id = folder(made, index, index.entries(), 0, index.tree())?;
    Ok(id.map(|id| id.unwrap_or_else(|| made.repo.object_hash().empty_tree())))
}

/// Whether git wrote `t` and all under it, and they're still there: its ids stand then.
pub(crate) fn whole(repo: &gix::Repository, t: &gix::index::extension::Tree) -> bool {
    t.num_entries.is_some() && repo.has_object(t.id) && t.children.iter().all(|c| whole(repo, c))
}

/// The tree of `entries`, a folder's (its path, with the `/`, is `prefix` bytes long); `Some(None)`: nothing is in it.
fn folder(
    made: &Made,
    index: &gix::index::State,
    entries: &[gix::index::Entry],
    prefix: usize,
    cached: Option<&gix::index::extension::Tree>,
) -> Result<Option<Option<ObjectId>>, GbError> {
    use gix::index::entry::Flags;
    if let Some(t) = cached
        && t.num_entries.is_some_and(|n| n as usize == entries.len())
        && whole(&made.repo, t)
    {
        return Ok(Some(Some(t.id)));
    }
    let mut tree = gix::objs::Tree::empty();
    let mut names = std::collections::HashSet::new();
    let mut at = 0;
    while let Some(e) = entries.get(at) {
        let path = &e.path(index)[prefix..];
        let (name, mode, id) = match path.find_byte(b'/') {
            Some(end) => {
                let under = &e.path(index)[..prefix + end + 1];
                let n = entries[at..].partition_point(|e| e.path(index).starts_with(under));
                let inside = &entries[at..at + n];
                at += n;
                let t = cached.and_then(|t| t.children.iter().find(|c| c.name[..] == path[..end]));
                let Some(id) = folder(made, index, inside, prefix + end + 1, t)? else { return Ok(None) };
                let Some(id) = id else { continue };
                (&path[..end], EntryMode::from(EntryKind::Tree), id)
            }
            None => {
                at += 1;
                if e.stage_raw() != 0 {
                    return Ok(None);
                }
                if e.flags.contains(Flags::INTENT_TO_ADD) {
                    continue;
                }
                let Some(mode) = e.mode.to_tree_entry_mode().filter(|m| !m.is_tree()) else { return Ok(None) };
                if !mode.is_commit() && !made.repo.has_object(e.id) {
                    return Ok(None);
                }
                (path, mode, e.id)
            }
        };
        if name.is_empty() || !names.insert(name) {
            return Ok(None);
        }
        tree.entries.push(gix::objs::tree::Entry { mode, filename: name.into(), oid: id });
    }
    if tree.entries.is_empty() {
        return Ok(Some(None));
    }
    made.put(Kind::Tree, &tree_bytes(&tree)?).map(|id| Some(Some(id)))
}

pub(crate) fn tree_bytes(tree: &gix::objs::Tree) -> Result<Vec<u8>, GbError> {
    let mut data = Vec::new();
    gix::objs::WriteTo::write_to(tree, &mut data).map_err(GbError::from)?;
    Ok(data)
}

#[cfg(test)]
mod tests;
