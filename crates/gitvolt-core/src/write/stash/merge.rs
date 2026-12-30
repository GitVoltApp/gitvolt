//! One file's 3-way merge (`merged`), and the temp index the parts, an add and an apply read and
//! write the files through.

use super::objects::{blob, write_trees};
use super::parts::{bits_of, keep_bits};
use super::{Bytes, nul_bytes};
use crate::error::{GbError, gix_err};
use crate::git::{GitCli, GitInvocation};
use crate::write::WriteCx;
use crate::write::objects::{Made, index_tree};
use std::ffi::OsString;
use std::path::Path;

/// A file's `(mode, oid)` as git has it.
pub(super) type Entry = (String, String);

/// Why one file's part can't be taken out of it, or put into it, alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Clash {
    /// Edits on or next to the same lines (`merge-file` conflicts).
    Lines,
    Binary,
    Link,
    /// A file on one side, a symbolic link on another.
    Kind,
    Submodule,
    /// One side adds or deletes the file, the other changes it.
    Whole,
}

fn pick<'a, T: PartialEq>(ours: &'a T, base: &'a T, theirs: &'a T) -> Option<&'a T> {
    if ours == base {
        Some(theirs)
    } else if theirs == base || ours == theirs {
        Some(ours)
    } else {
        None
    }
}

/// The 3-way merge of one file's entries (git's blobs, clean filters applied): `ours` with what
/// changed from `base` to `theirs`, the exec bit too. Contents merge with `git merge-file`, so
/// a change lands at its own lines, never at the nearest ones its context also matches, as a
/// patch's hunk may.
pub(super) async fn merged(
    cx: &WriteCx<'_>,
    ours: Option<&Entry>,
    base: Option<&Entry>,
    theirs: Option<&Entry>,
) -> Result<Result<Option<Entry>, Clash>, GbError> {
    if let Some(e) = pick(&ours, &base, &theirs) {
        return Ok(Ok((*e).cloned()));
    }
    let (Some(o), Some(b), Some(t)) = (ours, base, theirs) else { return Ok(Err(Clash::Whole)) };
    let kind = |m: &str| match m {
        "160000" => 2,
        "120000" => 1,
        _ => 0,
    };
    if [o, b, t].iter().any(|e| kind(&e.0) == 2) {
        return Ok(Err(Clash::Submodule));
    }
    if kind(&o.0) != kind(&b.0) || kind(&t.0) != kind(&b.0) {
        return Ok(Err(Clash::Kind));
    }
    let Some(mode) = pick(&o.0, &b.0, &t.0) else { return Ok(Err(Clash::Kind)) };
    let oid = match pick(&o.1, &b.1, &t.1) {
        Some(oid) => oid.clone(),
        None if kind(&b.0) == 1 => return Ok(Err(Clash::Link)),
        None => match merge_file(cx, &o.1, &b.1, &t.1).await? {
            Ok(oid) => oid,
            Err(clash) => return Ok(Err(clash)),
        },
    };
    Ok(Ok(Some((mode.clone(), oid))))
}

/// `git merge-file -p` of three blobs (written out as git stores them), the result stored as a
/// blob as it is (no filters: it's on git's side of them already).
async fn merge_file(cx: &WriteCx<'_>, ours: &str, base: &str, theirs: &str) -> Result<Result<String, Clash>, GbError> {
    let dir = tempfile::Builder::new().prefix("stash-merge-").tempdir_in(&cx.tmp)?;
    let mut args: Vec<OsString> = ["merge-file", "-p", "-q"].into_iter().map(OsString::from).collect();
    for (name, oid) in [("ours", ours), ("base", base), ("theirs", theirs)] {
        let path = dir.path().join(name);
        std::fs::write(&path, blob(&cx.objects()?, oid)?)?;
        args.push(path.into_os_string());
    }
    match cx.api.cli.run(GitInvocation::new(cx.root, args)).await {
        Ok(out) => {
            let mut made = Made::open(&cx.api.cli, &cx.token, cx.root).await?;
            if made.here() {
                let id = made.put(gix::objs::Kind::Blob, &out.stdout)?;
                made.store()?;
                return Ok(Ok(id.to_string()));
            }
            drop(made);
            let stored = cx.api.cli.run(cx.git_stash(["hash-object", "-w", "--stdin"]).stdin(out.stdout)).await?;
            Ok(Ok(String::from_utf8_lossy(&stored.stdout).trim().to_string()))
        }
        // `error: Cannot merge binary files: …`; otherwise its exit code counts the conflicts.
        Err(e) if e.stderr.as_deref().unwrap_or_default().contains("binary") => Ok(Err(Clash::Binary)),
        Err(_) => Ok(Err(Clash::Lines)),
    }
}

/// A copy of the real index, for the files as git reads them (`files_now`) and their writes
/// (`write_files`); the real one isn't touched.
pub(super) struct TempIndex {
    _dir: tempfile::TempDir,
    path: std::path::PathBuf,
}

impl TempIndex {
    pub(super) fn new(cx: &WriteCx<'_>) -> Result<Self, GbError> {
        let dir = tempfile::Builder::new().prefix("stash-files-").tempdir_in(&cx.tmp)?;
        let path = dir.path().join("index");
        let real = gix::open(cx.root).map_err(gix_err)?.index_path();
        if real.is_file() {
            std::fs::copy(&real, &path)?;
        }
        Ok(Self { _dir: dir, path })
    }

    /// Its tree (`git write-tree`).
    async fn tree(&self, cx: &WriteCx<'_>) -> Result<String, GbError> {
        let mut made = Made::open(&cx.api.cli, &cx.token, cx.root).await?;
        if made.here()
            && let Ok(index) = gix::index::File::at(&self.path, made.repo.object_hash(), false, Default::default())
            && let Some(tree) = index_tree(&made, &index)?
        {
            made.store()?;
            return Ok(tree.to_string());
        }
        drop(made);
        let out = cx.api.cli.run(cx.git_stash(["write-tree"]).env("GIT_INDEX_FILE", &self.path)).await?;
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    /// Its entries, the unmerged ones left out.
    pub(super) async fn entries(&self, cx: &WriteCx<'_>) -> Result<std::collections::HashMap<Bytes, Entry>, GbError> {
        if !self.path.is_file() {
            return Ok(Default::default());
        }
        let listed = index_records(&cx.api.cli, cx.root, &self.path).await?;
        Ok(listed.into_iter().filter(|r| r.stage == 0).map(|r| (r.path, r.entry)).collect())
    }
}

/// Each of `paths`' files as git reads it (its blob, clean filters applied, and mode), through
/// the temp index (its stat data fresh then); `None`: no file there.
pub(super) async fn files_now(
    cx: &WriteCx<'_>,
    temp: &TempIndex,
    paths: &[Bytes],
) -> Result<std::collections::HashMap<Bytes, Entry>, GbError> {
    // Removed, then added: hashed whatever their stat data says (the copy's own mtime would hide a
    // same-size edit made in the second the real index was written: git's racy check).
    cx.api
        .cli
        .run(
            cx.git_stash(["update-index", "--force-remove", "-z", "--stdin"])
                .env("GIT_INDEX_FILE", &temp.path)
                .stdin(nul_bytes(paths)),
        )
        .await?;
    let there: Vec<Bytes> = paths
        .iter()
        .filter(|p| std::fs::symlink_metadata(cx.root.join(crate::platform::osstr::from_bytes(p))).is_ok())
        .cloned()
        .collect();
    cx.api
        .cli
        .run(
            cx.git_stash(["update-index", "--add", "-z", "--stdin"])
                .env("GIT_INDEX_FILE", &temp.path)
                .stdin(nul_bytes(&there)),
        )
        .await?;
    let wanted: std::collections::HashSet<&[u8]> = paths.iter().map(Vec::as_slice).collect();
    let listed = index_records(&cx.api.cli, cx.root, &temp.path).await?;
    Ok(listed.into_iter().filter(|r| wanted.contains(r.path.as_slice())).map(|r| (r.path, r.entry)).collect())
}

/// An index entry.
pub(super) struct Record {
    pub path: Bytes,
    pub entry: Entry,
    pub stage: u32,
}

/// Every entry of the temp index at `index` (`git ls-files -s`), read in this process; by git when it's one gix
/// doesn't read whole there: a sparse index's folders, a split one's shared part.
pub(super) async fn index_records(cli: &GitCli, root: &Path, index: &Path) -> Result<Vec<Record>, GbError> {
    if let Some(hash) = crate::oid::hash_of(root)
        && let Ok(i) = gix::index::File::at(index, hash, false, Default::default())
        && !i.is_sparse()
    {
        return Ok(i
            .entries()
            .iter()
            .map(|e| Record {
                path: e.path(&i).to_vec(),
                entry: (format!("{:06o}", e.mode.bits()), e.id.to_string()),
                stage: e.stage_raw(),
            })
            .collect());
    }
    let inv = GitInvocation::new(root, ["ls-files", "-s", "-z"]).env("GIT_INDEX_FILE", index);
    // `<mode> <oid> <stage>\t<path>`.
    Ok(cli
        .run(inv)
        .await?
        .stdout
        .split(|b| *b == 0)
        .filter_map(|r| {
            let tab = r.iter().position(|b| *b == b'\t')?;
            let meta = String::from_utf8_lossy(&r[..tab]);
            let mut f = meta.split(' ');
            let entry = (f.next()?.to_string(), f.next()?.to_string());
            Some(Record { path: r[tab + 1..].to_vec(), entry, stage: f.next()?.parse().ok()? })
        })
        .collect())
}

/// The files of `results` written as they say (`None`: deleted), filters and exec bits as git
/// writes them, through a two-way `read-tree -m -u` on the temp index: it refuses a file that
/// changed since `files_now` read it. The other permission bits are kept.
pub(super) async fn write_files(cx: &mut WriteCx<'_>, temp: &TempIndex, results: &[Change]) -> Result<(), GbError> {
    let old = temp.tree(cx).await?;
    let new = write_trees(cx, &[(&old, results.iter().collect())]).await?.remove(0);
    move_files(cx, temp, results, &old, &new).await
}

/// `write_files` from the temp index's tree `old` to `new`, the one with `results`. A path where `old` isn't what the
/// temp index holds is refused where the two differ, and left as it is where they don't.
pub(super) async fn move_files(
    cx: &mut WriteCx<'_>,
    temp: &TempIndex,
    results: &[Change],
    old: &str,
    new: &str,
) -> Result<(), GbError> {
    let paths: Vec<Bytes> = results.iter().map(|(p, _)| p.clone()).collect();
    let bits = bits_of(cx.root, &paths);
    let inv = cx.git_stash(["read-tree", "-m", "-u", old, new]).env("GIT_INDEX_FILE", &temp.path);
    cx.run_git(inv).await?;
    keep_bits(cx.root, &bits);
    Ok(())
}

/// A changed file: the path, and its new `(mode, oid)` (`None`: deleted).
pub(super) type Change = (Bytes, Option<(String, String)>);

/// A change with both sides: the path, its old and its new `(mode, oid)` (`None`: absent).
pub(super) type Pair = (Bytes, Option<Entry>, Option<Entry>);
