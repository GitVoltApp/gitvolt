//! What git would make of a worktree's file, worked out in this process where nothing converts it: git's
//! configuration and attributes, read by gix. Only where the answer is sure to be git's: `None` everywhere else, and
//! the caller asks git. What makes it unsure: another environment than git's (`GitCli::reads_alike`), a filter,
//! `ident`, `working-tree-encoding`, line endings that `text` or `eol` ask for, a link, a submodule, an odd name.

use gix::ObjectId;
use gix::attrs::StateRef;
use gix::bstr::ByteSlice;
use gix::objs::tree::EntryKind;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// A larger file is git's to read.
pub(crate) const LARGEST: u64 = 16 * 1024 * 1024;

const ATTRIBUTES: [&str; 7] = ["text", "crlf", "eol", "ident", "filter", "working-tree-encoding", "diff"];

/// An attribute's state, as far as it matters here.
#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Unspecified,
    Unset,
    /// `text=auto`.
    Auto,
    Other,
}

pub(crate) struct Rules {
    /// `core.autocrlf` is `true` or `input`: the same on the way in.
    autocrlf: bool,
    /// `core.safecrlf` may refuse a file.
    safecrlf: bool,
    file_mode: bool,
    pub ignore_case: bool,
    attributes: gix::worktree::Stack,
    outcome: gix::attrs::search::Outcome,
    /// The names in each folder looked up so far (`spelled`).
    names: HashMap<PathBuf, HashSet<std::ffi::OsString>>,
}

/// `key`'s value; `Some("true")` for one without any (`[core] autocrlf`).
fn value(repo: &gix::Repository, key: &str) -> Option<String> {
    let set = repo.config_snapshot().plumbing().string_implicit(key)?;
    Some(set.map_or_else(|| "true".into(), |v| v.to_str_lossy().to_ascii_lowercase()))
}

/// `key` as git reads a boolean; `Err`: it isn't one (git dies).
fn boolean(repo: &gix::Repository, key: &str) -> Result<Option<bool>, ()> {
    match value(repo, key).as_deref() {
        None => Ok(None),
        Some("true" | "yes" | "on" | "1") => Ok(Some(true)),
        Some("false" | "no" | "off" | "0" | "") => Ok(Some(false)),
        Some(_) => Err(()),
    }
}

/// None of `keys` is configured.
pub(crate) fn unset(repo: &gix::Repository, keys: &[&str]) -> bool {
    keys.iter().all(|k| value(repo, k).is_none())
}

impl Rules {
    /// The rules of `repo`, opened just now by a process whose git `reads_alike`, for a git that uses `index`: it has
    /// the `.gitattributes` that aren't in the worktree.
    pub(crate) fn of(repo: &gix::Repository, index: &gix::index::State) -> Option<Self> {
        // Someone else's repository, which git refuses or is told to trust.
        if repo.git_dir_trust() != gix::sec::Trust::Full || repo.workdir().is_none() || !unset(repo, &["attr.tree"]) {
            return None;
        }
        let autocrlf = match value(repo, "core.autocrlf").as_deref() {
            Some("input") => true,
            _ => boolean(repo, "core.autocrlf").ok()?.unwrap_or(false),
        };
        let safecrlf = match value(repo, "core.safecrlf").as_deref() {
            Some("warn") => false,
            _ => boolean(repo, "core.safecrlf").ok()?.unwrap_or(false),
        };
        let source = gix::worktree::stack::state::attributes::Source::WorktreeThenIdMapping;
        let attributes = repo.attributes_only(index, source).ok()?.detach();
        Some(Self {
            autocrlf,
            safecrlf,
            file_mode: boolean(repo, "core.fileMode").ok()?.unwrap_or(true),
            ignore_case: boolean(repo, "core.ignoreCase").ok()?.unwrap_or(false),
            outcome: attributes.selected_attribute_matches(ATTRIBUTES),
            attributes,
            names: HashMap::new(),
        })
    }

    /// The states of `ATTRIBUTES` for the file at `path`.
    fn states(&mut self, repo: &gix::Repository, path: &str) -> Option<[State; 7]> {
        let mode = Some(gix::index::entry::Mode::FILE);
        let at = self.attributes.at_entry(path.as_bytes().as_bstr(), mode, &repo.objects).ok()?;
        at.matching_attributes(&mut self.outcome);
        let mut out = [State::Unspecified; 7];
        for m in self.outcome.iter_selected() {
            let n = ATTRIBUTES.iter().position(|a| *a == m.assignment.name.as_str())?;
            out[n] = match m.assignment.state {
                StateRef::Unspecified => State::Unspecified,
                StateRef::Unset => State::Unset,
                StateRef::Value(v) if v.as_bstr() == "auto" => State::Auto,
                StateRef::Set | StateRef::Value(_) => State::Other,
            };
        }
        Some(out)
    }

    /// The disk spells `path` so, where a file system that ignores case finds it by another spelling too.
    pub(crate) fn spelled(&mut self, repo: &gix::Repository, path: &str) -> bool {
        let Some(mut at) = repo.workdir().map(Path::to_path_buf) else { return false };
        path.split('/').all(|part| {
            let names = self.names.entry(at.clone()).or_insert_with(|| {
                std::fs::read_dir(&at).into_iter().flatten().flatten().map(|e| e.file_name()).collect()
            });
            at.push(part);
            names.contains(std::ffi::OsStr::new(part))
        })
    }

    /// No `diff` attribute says how `path` compares: it's binary if it has a NUL near its start, text otherwise.
    pub(crate) fn plain_diff(&mut self, repo: &gix::Repository, path: &str) -> bool {
        self.states(repo, path).is_some_and(|s| s[6] == State::Unspecified)
    }

    /// `bytes`, the file at `path`, as `git add` stores it and `git diff` compares it; `indexed`: the blob the index
    /// has for it. As they are, or, with `autocrlf` or `text=auto`, each CRLF an LF (convert.c, `crlf_to_git`): not in
    /// a binary file, nor in one that has CRs in the index, which are git's to tell.
    pub(crate) fn stored(
        &mut self,
        repo: &gix::Repository,
        path: &str,
        bytes: Vec<u8>,
        indexed: Option<ObjectId>,
    ) -> Option<Vec<u8>> {
        let [text, crlf, eol, ident, filter, encoding, _] = self.states(repo, path)?;
        let none = |s: State| matches!(s, State::Unspecified | State::Unset);
        if !(none(ident) && none(filter) && none(encoding)) || self.safecrlf {
            return None;
        }
        if text == State::Unset || !bytes.contains(&b'\r') {
            return Some(bytes);
        }
        let unsaid = [text, crlf, eol].iter().all(|s| *s == State::Unspecified);
        if unsaid && !self.autocrlf {
            return Some(bytes);
        }
        if !(unsaid || (text == State::Auto && crlf == State::Unspecified)) {
            return None;
        }
        let plain = bytes.iter().enumerate().all(|(n, b)| match b {
            b'\r' => bytes.get(n + 1) == Some(&b'\n'),
            b'\n' | b'\t' => true,
            b => *b >= b' ' && *b != 0x7f,
        });
        if !plain {
            return None;
        }
        if let Some(id) = indexed
            && blob(repo, id, LARGEST)?.contains(&b'\r')
        {
            return None;
        }
        Some(bytes.into_iter().filter(|b| *b != b'\r').collect())
    }

    /// The regular file at `path` as `git add` would stage it: its kind and content. `entry`: what the index it's
    /// added to has there.
    pub(crate) fn file(
        &mut self,
        repo: &gix::Repository,
        path: &str,
        entry: Option<(EntryKind, ObjectId)>,
    ) -> Option<(EntryKind, Vec<u8>)> {
        // Windows has no exec bit to go by.
        if !plain_name(path) || (cfg!(windows) && self.file_mode) {
            return None;
        }
        let mut at = repo.workdir()?.to_path_buf();
        let mut parts = path.split('/').peekable();
        while let Some(part) = parts.next() {
            at.push(part);
            let folder = parts.peek().is_some();
            // Beyond a link, or in another repository.
            if folder && !(at.symlink_metadata().ok()?.is_dir() && at.join(".git").symlink_metadata().is_err()) {
                return None;
            }
        }
        let meta = at.symlink_metadata().ok()?;
        if !meta.is_file() || meta.len() > LARGEST {
            return None;
        }
        let kind = match entry {
            Some((EntryKind::Blob | EntryKind::BlobExecutable, _)) | None if self.file_mode => {
                if crate::platform::fs::mode(&meta) & 0o100 != 0 {
                    EntryKind::BlobExecutable
                } else {
                    EntryKind::Blob
                }
            }
            Some((kind @ (EntryKind::Blob | EntryKind::BlobExecutable), _)) => kind,
            None => EntryKind::Blob,
            Some(_) => return None,
        };
        let bytes = std::fs::read(&at).ok()?;
        Some((kind, self.stored(repo, path, bytes, entry.map(|(_, id)| id))?))
    }
}

/// A blob's content; `None` when it's larger than `limit`, or not to be read.
pub(crate) fn blob(repo: &gix::Repository, id: ObjectId, limit: u64) -> Option<Vec<u8>> {
    let header = repo.find_header(id).ok()?;
    if header.kind() != gix::objs::Kind::Blob || header.size() > limit {
        return None;
    }
    Some(repo.find_blob(id).ok()?.take_data())
}

/// A path every git takes as it is: none of the names it refuses, or that a file system spells otherwise.
fn plain_name(path: &str) -> bool {
    !path.contains(['\\', ':', char::REPLACEMENT_CHARACTER])
        && (path.is_ascii() || !cfg!(target_os = "macos"))
        && path.split('/').all(|part| {
            let lower = part.to_ascii_lowercase();
            let git = lower.strip_prefix(".git").is_some_and(|rest| !rest.starts_with(|c: char| c.is_alphanumeric()));
            !matches!(part, "" | "." | "..") && !git && !lower.starts_with("git~")
        })
}

/// Two of `paths` are the same but for their case, or are in folders that are: an index that ignores case takes the
/// second one's spelling from the first.
pub(crate) fn spelled_twice<'a>(paths: impl IntoIterator<Item = &'a String>) -> bool {
    let mut seen: HashMap<String, &str> = HashMap::new();
    paths.into_iter().any(|p| {
        let ends = p.match_indices('/').map(|(n, _)| n).chain([p.len()]);
        ends.into_iter().any(|n| *seen.entry(p[..n].to_ascii_lowercase()).or_insert(&p[..n]) != &p[..n])
    })
}

/// A regular file's content; `None` when it's larger than `limit`, or not to be read.
pub(crate) fn read(file: &Path, limit: u64) -> Option<Vec<u8>> {
    let meta = file.symlink_metadata().ok()?;
    if meta.is_file() && meta.len() <= limit { std::fs::read(file).ok() } else { None }
}

#[cfg(test)]
mod tests;
