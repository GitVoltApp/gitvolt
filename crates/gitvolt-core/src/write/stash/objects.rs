//! The commits, trees and blobs the stash operations read and make. Read in this process: an object's id is a hash of
//! what it holds, so nothing about it can change between two reads (what can, the index, the files, HEAD and the
//! stash list, is read where it's needed). Written by git, several in one process: each is made here, and what git
//! says it stored is checked against it.

use super::Bytes;
use super::merge::{Change, Entry, Pair};
use crate::error::{GbError, gix_err};
use crate::write::WriteCx;
use gix::ObjectId;
use gix::bstr::ByteSlice;
use gix::objs::tree::{EntryKind, EntryMode};
use std::collections::{BTreeMap, HashSet};

fn id_of(repo: &gix::Repository, hex: &str) -> Result<ObjectId, GbError> {
    crate::oid::full_oid(repo.object_hash(), hex).ok_or_else(|| GbError::other(format!("not an object id: {hex}")))
}

fn entry_of(mode: EntryMode, id: ObjectId) -> Entry {
    (mode.kind().as_octal_str().to_string(), id.to_string())
}

/// A commit's parents (`git show --format=%P`).
pub(super) fn parents(repo: &gix::Repository, commit: &str) -> Result<Vec<String>, GbError> {
    let c = repo.find_commit(id_of(repo, commit)?).map_err(gix_err)?;
    Ok(c.parent_ids().map(|p| p.to_string()).collect())
}

/// The tree of a commit, or a tree itself (`git rev-parse <treeish>^{tree}`).
pub(super) fn tree_of(repo: &gix::Repository, treeish: &str) -> Result<String, GbError> {
    let object = repo.find_object(id_of(repo, treeish)?).map_err(gix_err)?;
    Ok(object.peel_to_tree().map_err(gix_err)?.id.to_string())
}

/// A commit's whole message, as text.
pub(super) fn message(repo: &gix::Repository, commit: &str) -> Result<String, GbError> {
    let c = repo.find_commit(id_of(repo, commit)?).map_err(gix_err)?;
    Ok(String::from_utf8_lossy(header_and_message(&c.data).1).into_owned())
}

/// A blob's bytes (`git cat-file blob`).
pub(super) fn blob(repo: &gix::Repository, id: &str) -> Result<Vec<u8>, GbError> {
    let mut blob = repo.find_blob(id_of(repo, id)?).map_err(gix_err)?;
    Ok(blob.take_data())
}

/// Each file `from` and `to` (commits or trees) differ at, in path order: `git diff-tree -r --no-renames`, but that a
/// submodule the config ignores is listed too.
pub(super) fn pairs(repo: &gix::Repository, from: &str, to: &str) -> Result<Vec<Pair>, GbError> {
    use gix::diff::tree::recorder::Change as C;
    let tree = |t: &str| repo.find_object(id_of(repo, t)?).map_err(gix_err)?.peel_to_tree().map_err(gix_err);
    let (a, b) = (tree(from)?, tree(to)?);
    let mut recorder = gix::diff::tree::Recorder::default();
    gix::diff::tree(
        gix::objs::TreeRefIter::from_bytes(&a.data, a.id.kind()),
        gix::objs::TreeRefIter::from_bytes(&b.data, b.id.kind()),
        &mut gix::diff::tree::State::default(),
        &repo.objects,
        &mut recorder,
    )
    .map_err(gix_err)?;
    // A file in place of a folder (or the other way) is one path's two records: a deletion and an addition.
    let mut out: BTreeMap<Bytes, (Option<Entry>, Option<Entry>)> = BTreeMap::new();
    let side = |mode: EntryMode, id| (!mode.is_tree()).then(|| entry_of(mode, id));
    for c in recorder.records {
        let (path, old, new) = match c {
            C::Addition { entry_mode, oid, path, .. } => (path, None, side(entry_mode, oid)),
            C::Deletion { entry_mode, oid, path, .. } => (path, side(entry_mode, oid), None),
            C::Modification { previous_entry_mode, previous_oid, entry_mode, oid, path } => {
                (path, side(previous_entry_mode, previous_oid), side(entry_mode, oid))
            }
        };
        let at = out.entry(path.into()).or_default();
        at.0 = old.or(at.0.take());
        at.1 = new.or(at.1.take());
    }
    // Trees, and modes that git reads as the same one, leave no difference.
    Ok(out.into_iter().filter(|(_, (old, new))| old != new).map(|(p, (old, new))| (p, old, new)).collect())
}

/// `pairs`' new sides.
pub(super) fn changes(repo: &gix::Repository, from: &str, to: &str) -> Result<Vec<Change>, GbError> {
    Ok(pairs(repo, from, to)?.into_iter().map(|(p, _, new)| (p, new)).collect())
}

/// Every file of `treeish` (`git ls-tree -r`).
pub(super) fn files(repo: &gix::Repository, treeish: &str) -> Result<BTreeMap<Bytes, Entry>, GbError> {
    let tree = repo.find_object(id_of(repo, treeish)?).map_err(gix_err)?.peel_to_tree().map_err(gix_err)?;
    let mut rec = gix::traverse::tree::Recorder::default();
    tree.traverse().breadthfirst(&mut rec).map_err(gix_err)?;
    Ok(rec
        .records
        .into_iter()
        .filter(|r| !r.mode.is_tree())
        .map(|r| (r.filepath.into(), entry_of(r.mode, r.oid)))
        .collect())
}

/// A tree to make: `base`'s (a commit's or a tree) with the changes made, a later one of a path over an earlier one.
pub(super) type Edited<'a> = (&'a str, Vec<&'a Change>);

/// A tree object, and its lines as `git mktree -z` takes them.
struct NewTree {
    id: ObjectId,
    lines: Vec<u8>,
}

/// `edited`'s tree: what a temp index of `base` would write (`git update-index --replace --index-info`, `write-tree`),
/// and the trees to store for it, a folder's before the one that holds it.
fn edited_tree(repo: &gix::Repository, (base, changes): &Edited<'_>) -> Result<(String, Vec<NewTree>), GbError> {
    let tree = repo.find_object(id_of(repo, base)?).map_err(gix_err)?.peel_to_tree().map_err(gix_err)?;
    let base = tree.id;
    let last: BTreeMap<&Bytes, &Option<Entry>> = changes.iter().map(|(p, e)| (p, e)).collect();
    if last.is_empty() {
        return Ok((base.to_string(), Vec::new()));
    }
    let mut editor = tree.edit().map_err(gix_err)?.detach();
    let parts = |p: &'_ Bytes| p.split(|b| *b == b'/').map(|c| c.as_bstr().to_owned()).collect::<Vec<_>>();
    // Removed first: a folder's files leave before the file that takes its place comes, and the other way.
    for (p, e) in &last {
        if e.is_none() {
            editor.remove_if_leaf(parts(p)).map_err(gix_err)?;
        }
    }
    for (p, e) in &last {
        let Some((mode, id)) = e else { continue };
        let kind = match mode.as_str() {
            "100644" => EntryKind::Blob,
            "100755" => EntryKind::BlobExecutable,
            "120000" => EntryKind::Link,
            "160000" => EntryKind::Commit,
            m => return Err(GbError::other(format!("{}: a file of mode {m}", p.as_bstr()))),
        };
        editor.upsert(parts(p), kind, id_of(repo, id)?).map_err(gix_err)?;
    }
    let mut new = Vec::new();
    let id = editor.write(|t| {
        use gix::objs::WriteTo;
        let mut data = Vec::new();
        t.write_to(&mut data).map_err(GbError::from)?;
        let id = gix::objs::compute_hash(repo.object_hash(), gix::objs::Kind::Tree, &data).map_err(gix_err)?;
        let mut lines = Vec::new();
        for e in &t.entries {
            let kind = match e.mode.kind() {
                EntryKind::Tree => "tree",
                EntryKind::Commit => "commit",
                _ => "blob",
            };
            lines.extend_from_slice(format!("{:o} {kind} {}\t", e.mode.value(), e.oid).as_bytes());
            lines.extend_from_slice(&e.filename);
            lines.push(0);
        }
        new.push(NewTree { id, lines });
        Ok::<_, GbError>(id)
    })?;
    Ok((id.to_string(), new))
}

/// Trees to store in one go.
pub(super) struct NewTrees {
    /// Each wanted tree's id.
    pub ids: Vec<String>,
    /// The ids `git mktree --batch -z` prints for `input`, a folder's before the one that holds it.
    pub stored: Vec<String>,
    pub input: Vec<u8>,
}

pub(super) fn new_trees(repo: &gix::Repository, wanted: &[Edited<'_>]) -> Result<NewTrees, GbError> {
    let mut out = NewTrees { ids: Vec::new(), stored: Vec::new(), input: Vec::new() };
    let mut seen = HashSet::new();
    for w in wanted {
        let (id, new) = edited_tree(repo, w)?;
        out.ids.push(id);
        for t in new.into_iter().filter(|t| seen.insert(t.id)) {
            out.stored.push(t.id.to_string());
            out.input.extend_from_slice(&t.lines);
            out.input.push(0);
        }
    }
    Ok(out)
}

/// Each of `wanted`'s trees, stored by one `git mktree --batch`, which refuses an entry whose object isn't there.
pub(super) async fn write_trees(cx: &WriteCx<'_>, wanted: &[Edited<'_>]) -> Result<Vec<String>, GbError> {
    let new = new_trees(&cx.objects()?, wanted)?;
    if !new.stored.is_empty() {
        let out = cx.api.cli.run(cx.git_stash(["mktree", "--batch", "-z"]).stdin(new.input)).await?;
        check_stored("tree", &new.stored, &out.stdout)?;
    }
    Ok(new.ids)
}

/// git's `<id>` lines are `ids`.
fn check_stored(what: &str, ids: &[String], printed: &[u8]) -> Result<(), GbError> {
    let printed = String::from_utf8_lossy(printed);
    if printed.lines().map(str::trim).eq(ids.iter().map(String::as_str)) {
        return Ok(());
    }
    Err(GbError::other(format!("git stored another {what} than the one to make")))
}

/// A commit object's header lines, and its message.
fn header_and_message(data: &[u8]) -> (&[u8], &[u8]) {
    match data.find(b"\n\n") {
        Some(at) => (&data[..=at], &data[at + 2..]),
        None => (data, &[]),
    }
}

/// A commit made here, not stored yet (`write_commits`).
pub(super) struct NewCommit {
    pub id: String,
    pub(super) data: Vec<u8>,
}

/// The commit of `tree` on `parents` with `of`'s message, author and committer: the identity and dates git chose for
/// the stash (its fallback one too, when none is configured), kept.
pub(super) fn commit_like(
    repo: &gix::Repository,
    of: &str,
    tree: &str,
    parents: &[&str],
) -> Result<NewCommit, GbError> {
    let c = repo.find_commit(id_of(repo, of)?).map_err(gix_err)?;
    let (header, message) = header_and_message(&c.data);
    let line = |name: &[u8]| header.lines_with_terminator().find(|l| l.starts_with(name)).unwrap_or_default();
    let (author, committer) = (line(b"author "), line(b"committer "));
    if author.is_empty() || committer.is_empty() {
        return Err(GbError::other(format!("unreadable identity on {of}")));
    }
    let mut data = format!("tree {tree}\n").into_bytes();
    for p in parents {
        data.extend_from_slice(format!("parent {p}\n").as_bytes());
    }
    for l in [author, committer, line(b"encoding "), b"\n", message, b"\n"] {
        data.extend_from_slice(l);
    }
    let id = gix::objs::compute_hash(repo.object_hash(), gix::objs::Kind::Commit, &data).map_err(gix_err)?;
    Ok(NewCommit { id: id.to_string(), data })
}

/// Stores `commits`, each after those it names as parents, in one `git hash-object -w`, which checks they're
/// well-formed.
pub(super) async fn write_commits(cx: &WriteCx<'_>, commits: &[&NewCommit]) -> Result<(), GbError> {
    let dir = tempfile::Builder::new().prefix("stash-commits-").tempdir_in(&cx.tmp)?;
    let mut paths = Vec::new();
    for (n, c) in commits.iter().enumerate() {
        let path = dir.path().join(n.to_string());
        std::fs::write(&path, &c.data)?;
        paths.extend_from_slice(path.as_os_str().as_encoded_bytes());
        paths.push(b'\n');
    }
    let inv = cx.git_stash(["hash-object", "-t", "commit", "-w", "--stdin-paths"]).stdin(paths);
    let out = cx.api.cli.run(inv).await?;
    check_stored("commit", &commits.iter().map(|c| c.id.clone()).collect::<Vec<_>>(), &out.stdout)
}
