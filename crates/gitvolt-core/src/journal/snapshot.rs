//! A snapshot captures the index and the worktree separately, plus the untracked files the
//! operation destroys, for a path set P. They're stash-shaped commits that stay dangling:
//! W = worktree tree, with parents HEAD, I (the index) and U (untracked). No ref points at them,
//! and git's `gc.pruneExpire` (2 weeks) keeps them as long as the journal does. They're built
//! in this process where the result is sure to be git's (`write::objects`, `rules`), else through temp
//! index files in the data dir's `tmp/`: the real index is never touched either way, and the cost is
//! proportional to P. They never sign (`commit-tree --no-gpg-sign`) and carry GitVolt's own identity.

use crate::error::{GbError, GbErrorKind, gix_err};
use crate::git::{GitCli, GitInvocation};
use crate::journal::Snapshot;
use crate::rules;
use crate::write::WriteToken;
use crate::write::objects::{self, Made};
use gix::ObjectId;
use gix::bstr::{BString, ByteSlice};
use gix::objs::Kind;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::Path;

const WHO: &str = "GitVolt <gitvolt@localhost>";
const IDENTITY: [(&str, &str); 4] = [
    ("GIT_AUTHOR_NAME", "GitVolt"),
    ("GIT_AUTHOR_EMAIL", "gitvolt@localhost"),
    ("GIT_COMMITTER_NAME", "GitVolt"),
    ("GIT_COMMITTER_EMAIL", "gitvolt@localhost"),
];

pub(crate) struct SnapshotCx<'a> {
    pub cli: &'a GitCli,
    pub token: &'a WriteToken,
    /// The worktree (canonical).
    pub root: &'a Path,
    /// The data dir's `tmp/` (0700).
    pub tmp: &'a Path,
}

impl SnapshotCx<'_> {
    fn git<I, S>(&self, args: I) -> GitInvocation
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        // Detached: a clean filter can't block on the terminal the app started from.
        GitInvocation::write(self.token, self.root, args)
            .envs(IDENTITY.iter().map(|(k, v)| (OsString::from(k), OsString::from(v))))
            .env("GIT_LITERAL_PATHSPECS", "1")
            .detach_terminal()
    }

    fn indexed<I, S>(&self, index: &Path, args: I) -> GitInvocation
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        self.git(args).env("GIT_INDEX_FILE", index)
    }

    /// The commit of `tree` on `parents`, made here (stored by `made.store`), or by git.
    async fn commit(&self, made: &mut Made, tree: &str, parents: &[&str], message: &str) -> Result<String, GbError> {
        if made.here()
            && let Some(author) = objects::date(self.cli.child_var("GIT_AUTHOR_DATE").await)
            && let Some(committer) = objects::date(self.cli.child_var("GIT_COMMITTER_DATE").await)
            && let Some(data) = objects::commit(&made.repo, tree, parents, (WHO, &author, &committer), message)
        {
            return Ok(made.put(Kind::Commit, &data)?.to_string());
        }
        // git needs what the commit names.
        made.store()?;
        let mut args = vec!["commit-tree", "--no-gpg-sign", tree];
        for p in parents {
            args.extend(["-p", p]);
        }
        args.extend(["-m", message]);
        self.text(self.git(args)).await
    }

    async fn text(&self, inv: GitInvocation) -> Result<String, GbError> {
        let out = self.cli.run(inv).await?;
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }
}

fn nul_list<'a>(paths: impl IntoIterator<Item = &'a String>) -> Vec<u8> {
    let mut bytes = Vec::new();
    for p in paths {
        bytes.extend_from_slice(p.as_bytes());
        bytes.push(0);
    }
    bytes
}

fn missing() -> GbError {
    GbError::new(GbErrorKind::NotFound, "the snapshot is missing: git has garbage-collected it")
}

fn oid(hex: &str) -> Result<ObjectId, GbError> {
    ObjectId::from_hex(hex.as_bytes()).map_err(|_| missing())
}

/// HEAD's oid (`None` when unborn) and `"<branch>: <short> <subject>"`, as git's stash messages.
fn head_info(repo: &gix::Repository) -> Result<(Option<String>, String), GbError> {
    let head = repo.head().map_err(gix_err)?;
    let branch = head.referent_name().map(|n| n.shorten().to_string()).unwrap_or_else(|| "(no branch)".into());
    let Some(id) = head.id() else { return Ok((None, format!("{branch}: (no commits)"))) };
    let subject = repo
        .find_commit(id.detach())
        .ok()
        .and_then(|c| c.message().ok().map(|m| m.summary().to_string()))
        .unwrap_or_default();
    Ok((Some(id.to_string()), format!("{branch}: {} {subject}", id.to_hex_with_len(7))))
}

/// Refuses what a snapshot can't carry: a conflicted path of `paths` (stages 1-3) or a
/// skip-worktree one. Intent-to-add entries are carried as absent from the index (a snapshot
/// restores them as plain untracked files; their content is in W).
fn check_index(root: &Path, paths: &[&String]) -> Result<(), GbError> {
    check_index_with(&gix::open(root).map_err(gix_err)?, paths, false).map(|_| ())
}

/// `check_index`, but with `unmerged_ok` a conflicted path of `paths` is returned instead
/// of refused (the Undo of a stopped "without committing" pick clears its stages).
fn check_index_with(repo: &gix::Repository, paths: &[&String], unmerged_ok: bool) -> Result<BTreeSet<String>, GbError> {
    use gix::index::entry::Flags;
    let mut unmerged = BTreeSet::new();
    let index = repo.index_or_empty().map_err(gix_err)?;
    let want: BTreeSet<&[u8]> = paths.iter().map(|p| p.as_bytes()).collect();
    for e in index.entries() {
        let path = e.path(&index);
        if !want.contains(path.as_bytes()) {
            continue;
        }
        if e.stage_raw() != 0 {
            if unmerged_ok {
                unmerged.insert(path.to_str_lossy().into_owned());
                continue;
            }
            return Err(GbError::new(
                GbErrorKind::InProgress,
                format!("{path} has merge conflicts: resolve conflicts first"),
            ));
        }
        if e.flags.contains(Flags::SKIP_WORKTREE) {
            return Err(GbError::new(
                GbErrorKind::InvalidInput,
                format!("{path} is skip-worktree: a snapshot can't carry it"),
            ));
        }
    }
    Ok(unmerged)
}

/// One stage-0 index entry, as a tree holds it.
type Entry = (gix::objs::tree::EntryKind, ObjectId);

/// The stage-0 entries of `paths` (`under`: and of every path under one of them) in the index
/// file `index` (`repo`'s worktree's real one when `None`), intent-to-add ones left out.
fn index_entries(
    repo: &gix::Repository,
    index: Option<&Path>,
    paths: &[&String],
    under: bool,
) -> Result<BTreeMap<String, Entry>, GbError> {
    use gix::index::entry::Flags;
    let file;
    let index: &gix::index::File = match index {
        None => {
            file = repo.index_or_empty().map_err(gix_err)?;
            &file
        }
        Some(path) if !path.exists() => return Ok(BTreeMap::new()),
        Some(path) => &gix::index::File::at(path, repo.object_hash(), false, Default::default()).map_err(gix_err)?,
    };
    let want: BTreeSet<&str> = paths.iter().map(|p| p.as_str()).collect();
    let wanted =
        |path: &str| want.contains(path) || (under && path.match_indices('/').any(|(i, _)| want.contains(&path[..i])));
    let mut out = BTreeMap::new();
    for e in index.entries() {
        let path = e.path(index).to_str_lossy();
        if e.stage_raw() != 0 || e.flags.contains(Flags::INTENT_TO_ADD) || !wanted(path.as_ref()) {
            continue;
        }
        if let Some(mode) = e.mode.to_tree_entry_mode() {
            out.insert(path.into_owned(), (mode.kind(), e.id));
        }
    }
    Ok(out)
}

/// `tree` with `remove`'s files taken out (a folder at one stays, as `update-index` leaves it),
/// then `set`'s written in, replacing a file or a folder in their way as git's index does: the
/// tree a temp index of `tree` would write after the same changes. Only the trees on those paths
/// are read and written, so it costs what they do, not a pass over every file of `tree`.
fn edit_tree<'a>(
    made: &Made,
    tree: ObjectId,
    remove: impl IntoIterator<Item = &'a String>,
    set: &BTreeMap<String, Entry>,
) -> Result<String, GbError> {
    let tree = made.repo.find_tree(tree).map_err(|_| missing())?;
    let mut editor = tree.edit().map_err(gix_err)?.detach();
    for p in remove {
        editor.remove_if_leaf(p.split('/')).map_err(gix_err)?;
    }
    for (p, (kind, id)) in set {
        editor.upsert(p.split('/'), *kind, *id).map_err(gix_err)?;
    }
    let id = editor.write(|t| made.put(Kind::Tree, &objects::tree_bytes(t)?))?;
    Ok(id.to_string())
}

/// Each of `paths` in `tree`: its `--index-info` line (a removal where it's absent), and which are there.
fn tree_info(root: &Path, tree: &str, paths: &[&String]) -> Result<(Vec<u8>, BTreeSet<String>), GbError> {
    let repo = gix::open(root).map_err(gix_err)?;
    let tree = repo.find_tree(oid(tree)?).map_err(|_| missing())?;
    let mut info = Vec::new();
    let mut present = BTreeSet::new();
    for p in paths {
        match tree.lookup_entry_by_path(p.as_str()).map_err(gix_err)? {
            Some(e) if !e.mode().is_tree() => {
                // --- a gitlink's commit is the submodule's, never in this repository ---
                if !e.mode().is_commit() && !repo.has_object(e.object_id()) {
                    return Err(missing());
                }
                info.extend_from_slice(
                    format!("{} {}\t{p}\0", e.mode().kind().as_octal_str(), e.object_id()).as_bytes(),
                );
                present.insert((*p).clone());
            }
            _ => info.extend_from_slice(format!("0 {}\t{p}\0", repo.object_hash().null()).as_bytes()),
        }
    }
    Ok((info, present))
}

/// Which of `paths` are in `tree`, as a file or a directory.
fn tree_present(root: &Path, tree: &str, paths: &[&String]) -> Result<BTreeSet<String>, GbError> {
    let repo = gix::open(root).map_err(gix_err)?;
    let tree = repo.find_tree(oid(tree)?).map_err(|_| missing())?;
    let mut present = BTreeSet::new();
    for p in paths {
        if tree.lookup_entry_by_path(p.as_str()).map_err(gix_err)?.is_some() {
            present.insert((*p).clone());
        }
    }
    Ok(present)
}

/// P as files only. A directory entry would escape the "changed since" check, which
/// compares exact paths, so a Restore could overwrite a file edited inside it with no autostash.
/// An untracked directory stands for every untracked file under it, ignored ones included
/// (`ls-files --others`); a tracked one for its index entries. A tracked entry that is neither
/// in the index nor holds any of it is a worktree-only directory the op doesn't touch: dropped.
/// Every untracked path is in P. A path that isn't a directory stays as given.
async fn files_only(
    cx: &SnapshotCx<'_>,
    made: &mut Made,
    paths: &[String],
    untracked: &[String],
) -> Result<(Vec<String>, Vec<String>), GbError> {
    let indexed: BTreeSet<String> = {
        let index = made.repo.index_or_empty().map_err(gix_err)?;
        index.entries().iter().map(|e| e.path(&index).to_str_lossy().into_owned()).collect()
    };
    let is_dir = |p: &str| cx.root.join(p).symlink_metadata().is_ok_and(|m| m.is_dir());
    // --- a file of HEAD stays in P ---
    // A HEAD file the index no longer has (a staged deletion, a rename's source) is a path the op
    // touches even when a folder stands there now: its index state ("absent") must come back.
    let head_files: BTreeSet<String> = {
        match made.repo.head_commit().ok().and_then(|c| c.tree().ok()) {
            Some(tree) => paths
                .iter()
                .filter(|p| tree.lookup_entry_by_path(p.as_str()).ok().flatten().is_some_and(|e| !e.mode().is_tree()))
                .cloned()
                .collect(),
            None => BTreeSet::new(),
        }
    };
    let (mut p_out, mut u_out, mut seen) = (Vec::new(), Vec::new(), BTreeSet::new());
    for p in untracked {
        let files = if is_dir(p) {
            let args = ["ls-files", "-z", "--others", "--"].into_iter().map(String::from).chain([p.clone()]);
            let out = cx.cli.run(GitInvocation::new(cx.root, args).env("GIT_LITERAL_PATHSPECS", "1")).await?;
            out.stdout
                .split(|b| *b == 0)
                .filter(|s| !s.is_empty())
                .map(|s| String::from_utf8_lossy(s).into_owned())
                .collect()
        } else {
            vec![p.clone()]
        };
        for f in files {
            if seen.insert(f.clone()) {
                u_out.push(f.clone());
                p_out.push(f);
            }
        }
    }
    for p in paths.iter().filter(|p| !untracked.contains(p)) {
        let prefix = format!("{p}/");
        let exact = indexed.contains(p);
        let under: Vec<&String> = indexed.range(prefix.clone()..).take_while(|q| q.starts_with(&prefix)).collect();
        let files: Vec<String> = match (exact, under.is_empty()) {
            (false, false) => under.into_iter().cloned().chain(head_files.contains(p).then(|| p.clone())).collect(),
            (false, true) if is_dir(p) && !head_files.contains(p) => Vec::new(),
            _ => vec![p.clone()],
        };
        for f in files {
            if seen.insert(f.clone()) {
                p_out.push(f);
            }
        }
    }
    Ok((p_out, u_out))
}

/// Those of `paths` whose file is stored as it is on disk, or with its line endings converted as git's rules say for
/// sure, as entries, their blobs made; and the rest, for `git add`. `over`: the index they'd be added to, `None` for an
/// empty one (untracked files, by the names the disk has).
fn read_plain<'a>(
    made: &mut Made,
    paths: &[&'a String],
    over: Option<&BTreeMap<String, Entry>>,
) -> Result<(BTreeMap<String, Entry>, Vec<&'a String>), GbError> {
    let mut read = BTreeMap::new();
    let mut rest = Vec::new();
    // git may spell two names alike as one of them.
    let alike = made.rules.as_ref().is_some_and(|r| r.ignore_case) && rules::spelled_twice(paths.iter().copied());
    let plain = made.here() && !alike;
    for p in paths {
        let entry = over.and_then(|o| o.get(*p)).copied();
        let file = match made.rules.as_mut() {
            Some(rules) if plain => {
                // git finds a file it doesn't have by the name the disk gives it.
                let found = rules.ignore_case && over.is_some() && entry.is_none();
                if found && !rules.spelled(&made.repo, p) { None } else { rules.file(&made.repo, p, entry) }
            }
            _ => None,
        };
        match file {
            Some((kind, bytes)) => {
                read.insert((*p).clone(), (kind, made.put(Kind::Blob, &bytes)?));
                made.store_some()?;
            }
            None => rest.push(*p),
        }
    }
    Ok((read, rest))
}

/// Snapshots P (`paths`), `untracked` being the ones the op deletes. Directory entries are
/// expanded to their files ([`files_only`]): the returned `paths` and `untracked` are what the
/// snapshot holds, and an `after` snapshot takes the `before` one's `paths`, so both name the
/// same files.
pub(crate) async fn create(
    cx: &SnapshotCx<'_>,
    label: &str,
    paths: &[String],
    untracked: &[String],
) -> Result<Snapshot, GbError> {
    create_with(cx, label, paths, untracked, None).await
}

/// What an operation left at `before`'s paths: `create`, with `before`'s own index commit where the index and HEAD
/// are still what it holds (a discard changes files only).
pub(crate) async fn create_after(
    cx: &SnapshotCx<'_>,
    label: &str,
    before: &Snapshot,
    untracked: &[String],
) -> Result<Snapshot, GbError> {
    create_with(cx, label, &before.paths, untracked, Some(before)).await
}

/// `snap`'s index commit, when it's the one `create` would make: `tree` on `base`, named the same.
fn same_index(repo: &gix::Repository, snap: &Snapshot, base: &str, tree: &str, message: &str) -> Option<String> {
    let w = repo.find_commit(ObjectId::from_hex(snap.commit.as_bytes()).ok()?).ok()?;
    let i = repo.find_commit(w.parent_ids().nth(1)?.detach()).ok()?;
    let on: Vec<String> = i.parent_ids().map(|p| p.to_string()).collect();
    (on == [base] && i.tree_id().ok()? == oid(tree).ok()? && i.message_raw().ok()?.trim_end() == message.as_bytes())
        .then(|| i.id.to_string())
}

async fn create_with(
    cx: &SnapshotCx<'_>,
    label: &str,
    paths: &[String],
    untracked: &[String],
    before: Option<&Snapshot>,
) -> Result<Snapshot, GbError> {
    // One opening for all it reads.
    let mut made = Made::open(cx.cli, cx.token, cx.root).await?;
    let (paths, untracked) = files_only(cx, &mut made, paths, untracked).await?;
    let (paths, untracked) = (paths.as_slice(), untracked.as_slice());
    let tracked: Vec<&String> = paths.iter().filter(|p| !untracked.contains(p)).collect();
    check_index_with(&made.repo, &tracked, false)?;
    let (head, title) = head_info(&made.repo)?;
    let base = match head {
        Some(h) => h,
        // Unborn: a parentless empty-tree commit stands in for HEAD.
        None => {
            let empty = made.repo.object_hash().empty_tree().to_string();
            cx.commit(&mut made, &empty, &[], "gitvolt: unborn base").await?
        }
    };
    let base_tree = {
        let commit = made.repo.find_commit(oid(&base)?).map_err(|_| missing())?;
        commit.tree_id().map_err(|_| missing())?.detach()
    };

    // 1. I: the base tree with P's stage-0 entries from the real index (taken out where it has
    //    none). The tree is edited along P's paths only: a temp index of the whole base tree
    //    read and wrote every file's entry several times, for a one-file discard too.
    let in_index = index_entries(&made.repo, None, &tracked, false)?;
    let i_tree = edit_tree(&made, base_tree, tracked.iter().copied(), &in_index)?;
    let i_message = format!("index on {title}");
    let i = match before.and_then(|b| same_index(&made.repo, b, &base, &i_tree, &i_message)) {
        Some(i) => i,
        None => cx.commit(&mut made, &i_tree, &[&base], &i_message).await?,
    };

    // 2. W-tree: I plus P's tracked worktree state (deletions included): read here where nothing
    //    converts it (`read_plain`), else hashed by `add` (filters, line endings, modes) in a temp
    //    index holding I's entries of the paths it adds. Only paths git knows of or that exist, or
    //    `add` fails the pathspec.
    // --- a path with no file is a removal, never an `add` ---
    // No file at it (gone, a file where a folder of it must be) or a folder in its place (not a
    // submodule): W has nothing there. `add` would put the folder's files in W, which then looks
    // changed against every later state, or fail on an ignored file standing in its way.
    let gitlinks: BTreeSet<&String> =
        in_index.iter().filter(|(_, (kind, _))| *kind == gix::objs::tree::EntryKind::Commit).map(|(p, _)| p).collect();
    // Only "not found" and "not a directory" (a file where a folder of it is) mean no file: any
    // other error (permission denied) fails the snapshot, as `add` would have.
    let mut no_file = BTreeSet::new();
    for p in &tracked {
        let none = match cx.root.join(p).symlink_metadata() {
            Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => true,
            Err(e) => return Err(e.into()),
            Ok(m) => m.is_dir() && !gitlinks.contains(p),
        };
        if none {
            no_file.insert((*p).clone());
        }
    }
    let there: Vec<&String> = tracked.iter().copied().filter(|p| !no_file.contains(*p)).collect();
    let (mut added, add) = read_plain(&mut made, &there, Some(&in_index))?;
    if !add.is_empty() {
        let dir = tempfile::Builder::new().prefix("snap-").tempdir_in(cx.tmp)?;
        let ti = dir.path().join("index");
        // `add` takes a file's mode from its entry where the worktree can't tell (`core.fileMode`,
        // `core.symlinks` off), so the entries it updates start as I's.
        let seed: Vec<u8> = add
            .iter()
            .filter_map(|p| in_index.get(*p).map(|(kind, id)| format!("{} {id}\t{p}\0", kind.as_octal_str())))
            .flat_map(String::into_bytes)
            .collect();
        if !seed.is_empty() {
            cx.cli.run(cx.indexed(&ti, ["update-index", "-z", "--index-info"]).stdin(seed)).await?;
        }
        // `-f`: every path is named exactly, so it adds that file, nothing more. Without it, `add`
        // refuses a tracked file inside an ignored folder ("paths are ignored"), and a file at a
        // HEAD path the index doesn't have (a rename's source) that's ignored.
        cx.cli
            .run(
                cx.indexed(&ti, ["add", "-A", "-f", "--pathspec-from-file=-", "--pathspec-file-nul"])
                    .stdin(nul_list(add.iter().copied())),
            )
            .await?;
        added.extend(index_entries(&made.repo, Some(&ti), &add, true)?);
    }
    // W: every path of P taken out of I, then what was read (or `add` left at, or under, the ones it
    // was given) put back, so a path with no file (or one `add` dropped) has nothing in W.
    let w_tree = edit_tree(&made, oid(&i_tree)?, tracked.iter().copied(), &added)?;

    // 3. U: the untracked files the operation deletes, in a fresh temp index.
    let u = if untracked.is_empty() {
        None
    } else {
        let present: Vec<&String> = untracked.iter().filter(|p| cx.root.join(p).symlink_metadata().is_ok()).collect();
        let (files, add) = read_plain(&mut made, &present, None)?;
        let u_tree = if add.is_empty() {
            edit_tree(&made, made.repo.object_hash().empty_tree(), [], &files)?
        } else {
            let dir = tempfile::Builder::new().prefix("snap-").tempdir_in(cx.tmp)?;
            let tu = dir.path().join("untracked");
            cx.cli
                .run(
                    cx.indexed(&tu, ["add", "-f", "--pathspec-from-file=-", "--pathspec-file-nul"])
                        .stdin(nul_list(present)),
                )
                .await?;
            cx.text(cx.indexed(&tu, ["write-tree"])).await?
        };
        Some(cx.commit(&mut made, &u_tree, &[], &format!("untracked files on {title}")).await?)
    };

    // 4. W, the snapshot.
    let message = format!("gitvolt snapshot: {label}");
    let on: Vec<&str> = [&base, &i].into_iter().chain(&u).map(String::as_str).collect();
    let w = cx.commit(&mut made, &w_tree, &on, &message).await?;
    made.store()?;
    // --- permission bits ---
    let modes = paths
        .iter()
        .filter_map(|p| {
            cx.root
                .join(p)
                .symlink_metadata()
                .ok()
                .filter(|m| m.is_file())
                .map(|m| (p.clone(), crate::platform::fs::mode(&m) & 0o7777))
        })
        .collect();
    Ok(Snapshot { commit: w, paths: paths.to_vec(), untracked: untracked.to_vec(), modes })
}

// --- permission bits ---
/// The permission bits the snapshot recorded, on each regular file it checked out (`paths`).
/// Best effort: a file that can't be chmodded keeps git's mode, with a warning.
fn reapply_modes(root: &Path, snap: &Snapshot, paths: &BTreeSet<String>) {
    for p in paths {
        let Some(mode) = snap.modes.get(p) else { continue };
        let full = root.join(p);
        if full.symlink_metadata().is_ok_and(|m| m.is_file())
            && let Err(e) = crate::platform::fs::set_mode(&full, *mode)
        {
            tracing::warn!(target: "gitvolt_core::write", "restoring {p}'s permissions: {e}");
        }
    }
}

/// W's tree, I's tree and U's tree (if any).
pub(crate) fn trees(root: &Path, snap: &Snapshot) -> Result<(String, String, Option<String>), GbError> {
    let repo = gix::open(root).map_err(gix_err)?;
    let tree_of = |id: ObjectId| -> Result<String, GbError> {
        let tree = repo.find_commit(id).map_err(|_| missing())?.tree_id().map_err(|_| missing())?.detach();
        repo.find_tree(tree).map_err(|_| missing())?;
        Ok(tree.to_string())
    };
    let w = repo.find_commit(oid(&snap.commit)?).map_err(|_| missing())?;
    let parents: Vec<ObjectId> = w.parent_ids().map(|p| p.detach()).collect();
    let i = tree_of(*parents.get(1).ok_or_else(missing)?)?;
    let u = parents.get(2).map(|p| tree_of(*p)).transpose()?;
    Ok((tree_of(w.id)?, i, u))
}

pub(crate) fn exists(root: &Path, snap: &Snapshot) -> bool {
    trees(root, snap).is_ok()
}

/// A temp index holding `tree`, checked out for `paths` (filters and line endings round-trip).
async fn checkout_from(cx: &SnapshotCx<'_>, index: &Path, tree: &str, paths: &BTreeSet<String>) -> Result<(), GbError> {
    if paths.is_empty() {
        return Ok(());
    }
    cx.cli.run(cx.indexed(index, ["read-tree", tree])).await?;
    cx.cli.run(cx.indexed(index, ["checkout-index", "-f", "-z", "--stdin"]).stdin(nul_list(paths))).await?;
    Ok(())
}

pub(crate) async fn restore(cx: &SnapshotCx<'_>, snap: &Snapshot) -> Result<(), GbError> {
    restore_with(cx, snap, false).await
}

/// `restore`; with `unmerged_ok` (the Undo of a stopped "without committing" pick, after
/// its question) a conflicted path of P is restored too: its stages are cleared in the same
/// `update-index` that writes P's entries from I.
pub(crate) async fn restore_with(cx: &SnapshotCx<'_>, snap: &Snapshot, unmerged_ok: bool) -> Result<(), GbError> {
    // Preflight: everything that can be checked without writing is, before anything is written.
    let (w_tree, i_tree, u_tree) = trees(cx.root, snap)?;
    let tracked: Vec<&String> = snap.paths.iter().filter(|p| !snap.untracked.contains(p)).collect();
    let untracked: Vec<&String> = snap.untracked.iter().collect();
    let unmerged = check_index_with(&gix::open(cx.root).map_err(gix_err)?, &tracked, unmerged_ok)?;
    let (index_lines, _) = tree_info(cx.root, &i_tree, &tracked)?;
    // A mode-0 line removes every stage of its path; I's line for it follows.
    let none = "0".repeat(i_tree.len());
    let index_lines: Vec<u8> =
        unmerged.iter().flat_map(|p| format!("0 {none}\t{p}\0").into_bytes()).chain(index_lines).collect();
    let (_, in_w) = tree_info(cx.root, &w_tree, &tracked)?;
    let in_u = match &u_tree {
        Some(u) => tree_present(cx.root, u, &untracked)?,
        None => BTreeSet::new(),
    };
    // A repository standing where a file of W or U goes back would be removed whole by
    // `checkout-index -f`: refused here in words, whatever the caller checked.
    let (root_buf, snap_owned) = (cx.root.to_path_buf(), snap.clone());
    if let Some(p) = crate::api::blocking(move || scan_in_the_way(&root_buf, &snap_owned)).await?.scan.repos.first() {
        return Err(crate::write::precheck::repository_in_the_way(p, "restore"));
    }
    let dir = tempfile::Builder::new().prefix("restore-").tempdir_in(cx.tmp)?;

    // 1. The worktree from W and U, each through a temp index (the likeliest step to fail, so
    //    first: the real index is untouched until it succeeds). U is checked out whole: its
    //    directories were captured recursively.
    checkout_from(cx, &dir.path().join("w"), &w_tree, &in_w).await?;
    if let (Some(u), false) = (&u_tree, in_u.is_empty()) {
        let tu = dir.path().join("u");
        cx.cli.run(cx.indexed(&tu, ["read-tree", u.as_str()])).await?;
        cx.cli.run(cx.indexed(&tu, ["checkout-index", "-f", "-a"])).await?;
    }
    // --- permission bits ---
    reapply_modes(cx.root, snap, &in_w.union(&in_u).cloned().collect());
    // 2. The real index: P's entries from I (a removal line where I has none).
    if !tracked.is_empty() {
        cx.cli.run(cx.git(["update-index", "-z", "--index-info"]).stdin(index_lines)).await?;
    }
    // 3. A path of P in neither W nor U wasn't in the worktree before the operation: its file is
    //    unlinked, the one non-git write. A directory in its place is left alone
    //    (only removed if empty).
    for p in snap.paths.iter().filter(|p| !in_w.contains(*p) && !in_u.contains(*p)) {
        let full = cx.root.join(p);
        let res = match full.symlink_metadata() {
            Ok(m) if m.is_dir() => std::fs::remove_dir(&full)
                .or_else(|e| if e.kind() == std::io::ErrorKind::DirectoryNotEmpty { Ok(()) } else { Err(e) }),
            Ok(_) => std::fs::remove_file(&full),
            Err(_) => Ok(()),
        };
        match res {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
    }
    Ok(())
}

/// What [`restore`] would delete writing a file of W or U where the disk now has a directory:
/// `checkout-index -f` removes the directory whole. A caller refuses over
/// `repos` and autostashes `untracked` first, which asks (the Paths rule).
#[derive(Debug, Default)]
pub(crate) struct DirsInTheWay {
    /// Repositories in such a directory (`.git`, a populated gitlink, a nested clone), sorted.
    pub repos: Vec<String>,
    /// What else the restore would delete that the snapshot doesn't hold, sorted, for the
    /// autostash: the files outside the index in such a directory, the index entries under it
    /// (`checkout-index -f` leaves them `AD` beside the file), and a file or
    /// a symlink standing where one of a restored path's directories must be (`-f` unlinks
    /// it).
    pub untracked: Vec<String>,
}

/// The gix part of [`dirs_in_the_way`]: `scan` is the directories in the way of a file of W or
/// U; `blocked` the rest of what is lost without a git read. One lstat per path of the
/// snapshot, a walk only of a directory found in the way ([`crate::write::precheck::repos_at`]).
pub(crate) struct RestoreScan {
    pub scan: crate::write::precheck::InTheWay,
    pub blocked: Vec<String>,
}

pub(crate) fn scan_in_the_way(root: &Path, snap: &Snapshot) -> Result<RestoreScan, GbError> {
    use crate::write::precheck;
    let (w_tree, _, u_tree) = trees(root, snap)?;
    let repo = gix::open(root).map_err(gix_err)?;
    let index = repo.index_or_empty().map_err(gix_err)?;
    let gitlinks = precheck::index_gitlinks(&index);
    let tracked = snap.paths.iter().filter(|p| !snap.untracked.contains(p));
    let mut files = precheck::files_in(&repo.find_tree(oid(&w_tree)?).map_err(|_| missing())?, tracked)?;
    if let Some(u) = &u_tree {
        files.extend(precheck::files_in(&repo.find_tree(oid(u)?).map_err(|_| missing())?, &snap.untracked)?);
    }
    let scan = precheck::repos_at(root, &gitlinks, files.iter().map(|p| p.as_bstr()));
    let mut blocked = scan.indexed_under(&index);
    // A file (or a symlink) standing where one of a restored path's directories must be.
    for f in &files {
        let parts: Vec<&[u8]> = f.split(|b| *b == b'/').collect();
        let mut lead = BString::default();
        for part in &parts[..parts.len().saturating_sub(1)] {
            if !lead.is_empty() {
                lead.push(b'/');
            }
            lead.extend_from_slice(part);
            match precheck::full_path(root, &lead).symlink_metadata() {
                Ok(m) if m.is_dir() => continue,
                Ok(_) => blocked.push(lead.to_str_lossy().into_owned()),
                Err(_) => {}
            }
            break;
        }
    }
    blocked.retain(|p| !snap.paths.contains(p));
    Ok(RestoreScan { scan, blocked })
}

/// A read: [`scan_in_the_way`], then `ls-files --others` only over the directories it found in
/// the way ([`crate::write::precheck::others_under`]).
pub(crate) async fn dirs_in_the_way(cli: &GitCli, root: &Path, snap: &Snapshot) -> Result<DirsInTheWay, GbError> {
    let (root_buf, snap_owned) = (root.to_path_buf(), snap.clone());
    let RestoreScan { scan, blocked } = crate::api::blocking(move || scan_in_the_way(&root_buf, &snap_owned)).await?;
    let (nested, files) = crate::write::precheck::others_under(cli, root, &scan.dirs).await?;
    let mut repos = scan.repos;
    repos.extend(nested);
    let mut untracked: Vec<String> = files.into_iter().filter(|f| !snap.paths.contains(f)).collect();
    untracked.extend(blocked);
    untracked.sort();
    untracked.dedup();
    Ok(DirsInTheWay { repos: repos.into_iter().collect(), untracked })
}

// --- restore_index ---
/// `restore`'s read-only checks alone (the objects are there, P's index entries can be
/// carried), so a caller can run them before it moves a ref.
pub(crate) fn check_restore(root: &Path, snap: &Snapshot) -> Result<(), GbError> {
    let (w_tree, i_tree, u_tree) = trees(root, snap)?;
    let tracked: Vec<&String> = snap.paths.iter().filter(|p| !snap.untracked.contains(p)).collect();
    check_index(root, &tracked)?;
    tree_info(root, &i_tree, &tracked)?;
    tree_info(root, &w_tree, &tracked)?;
    if let Some(u) = &u_tree {
        tree_present(root, u, &snap.untracked.iter().collect::<Vec<_>>())?;
    }
    Ok(())
}

/// The index part of a restore only (the mixed reset's undo): P's entries from I. The
/// working tree is never touched, so later edits there survive.
pub(crate) async fn restore_index(cx: &SnapshotCx<'_>, snap: &Snapshot) -> Result<(), GbError> {
    let (_, i_tree, _) = trees(cx.root, snap)?;
    let tracked: Vec<&String> = snap.paths.iter().filter(|p| !snap.untracked.contains(p)).collect();
    if tracked.is_empty() {
        return Ok(());
    }
    check_index(cx.root, &tracked)?;
    let (index_lines, _) = tree_info(cx.root, &i_tree, &tracked)?;
    cx.cli.run(cx.git(["update-index", "-z", "--index-info"]).stdin(index_lines)).await?;
    Ok(())
}

#[cfg(test)]
mod tests;
