//! One file's 3-way merge (`merged`), and the plumbing the parts, an add and an apply share:
//! a temp index, raw diffs, trees and commits made as git's.

use super::parts::{bits_of, keep_bits};
use super::{Bytes, nul_bytes, raw_names};
use crate::error::{GbError, gix_err};
use crate::git::{GitCli, GitInvocation};
use crate::write::WriteCx;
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
        let blob = cx.api.cli.run(GitInvocation::new(cx.root, ["cat-file", "blob", oid])).await?.stdout;
        let path = dir.path().join(name);
        std::fs::write(&path, blob)?;
        args.push(path.into_os_string());
    }
    match cx.api.cli.run(GitInvocation::new(cx.root, args)).await {
        Ok(out) => Ok(Ok(String::from_utf8_lossy(
            &cx.api.cli.run(cx.git_stash(["hash-object", "-w", "--stdin"]).stdin(out.stdout)).await?.stdout,
        )
        .trim()
        .to_string())),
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
    let listed = cx
        .api
        .cli
        .run(GitInvocation::new(cx.root, ["ls-files", "-s", "-z"]).env("GIT_INDEX_FILE", &temp.path))
        .await?
        .stdout;
    // `<mode> <oid> <stage>\t<path>`.
    Ok(listed
        .split(|b| *b == 0)
        .filter_map(|r| {
            let tab = r.iter().position(|b| *b == b'\t')?;
            let path = &r[tab + 1..];
            if !wanted.contains(path) {
                return None;
            }
            let meta = String::from_utf8_lossy(&r[..tab]);
            let mut f = meta.split(' ');
            Some((path.to_vec(), (f.next()?.to_string(), f.next()?.to_string())))
        })
        .collect())
}

/// The files of `results` written as they say (`None`: deleted), filters and exec bits as git
/// writes them, through a two-way `read-tree -m -u` on the temp index: it refuses a file that
/// changed since `files_now` read it. The other permission bits are kept.
pub(super) async fn write_files(cx: &mut WriteCx<'_>, temp: &TempIndex, results: &[Change]) -> Result<(), GbError> {
    let old = String::from_utf8_lossy(
        &cx.api.cli.run(cx.git_stash(["write-tree"]).env("GIT_INDEX_FILE", &temp.path)).await?.stdout,
    )
    .trim()
    .to_string();
    let new = tree_with(cx, &old, &results.iter().collect::<Vec<_>>()).await?;
    let paths: Vec<Bytes> = results.iter().map(|(p, _)| p.clone()).collect();
    let bits = bits_of(cx.root, &paths);
    let inv = cx.git_stash(["read-tree", "-m", "-u", old.as_str(), new.as_str()]).env("GIT_INDEX_FILE", &temp.path);
    cx.run_git(inv).await?;
    keep_bits(cx.root, &bits);
    Ok(())
}

/// A change `changes` lists: the path, and its new `(mode, oid)` (`None`: deleted).
pub(super) type Change = (Bytes, Option<(String, String)>);

/// A change with both sides: the path, its old and its new `(mode, oid)` (`None`: absent).
pub(super) type Pair = (Bytes, Option<Entry>, Option<Entry>);

/// Each file a raw diff (`diff-tree -r -z`, `diff-index -z`) lists as changed.
pub(super) async fn changes(cli: &GitCli, root: &Path, args: &[&str]) -> Result<Vec<Change>, GbError> {
    Ok(pairs(cli, root, args).await?.into_iter().map(|(p, _, new)| (p, new)).collect())
}

/// `changes` with the old side too.
pub(super) async fn pairs(cli: &GitCli, root: &Path, args: &[&str]) -> Result<Vec<Pair>, GbError> {
    let listed = raw_names(cli, root, args).await?;
    // `:<old mode> <new mode> <old oid> <new oid> <status>`, then the path.
    Ok(listed
        .chunks(2)
        .filter_map(|c| {
            let [meta, path] = c else { return None };
            let meta = String::from_utf8_lossy(meta);
            let f: Vec<&str> = meta.trim_start_matches(':').split(' ').collect();
            let (old_mode, mode, old, oid, status) = (f.first()?, f.get(1)?, f.get(2)?, f.get(3)?, f.get(4)?);
            let old = (!status.starts_with('A')).then(|| (old_mode.to_string(), old.to_string()));
            Some((path.clone(), old, (!status.starts_with('D')).then(|| (mode.to_string(), oid.to_string()))))
        })
        .collect())
}

/// `base`'s tree with `changes` made, through a temp index.
pub(super) async fn tree_with(cx: &WriteCx<'_>, base: &str, changes: &[&Change]) -> Result<String, GbError> {
    let dir = tempfile::Builder::new().prefix("stash-").tempdir_in(&cx.tmp)?;
    let temp = dir.path().join("index");
    let mut info = Vec::new();
    for (p, s) in changes {
        let meta = match s {
            Some((mode, oid)) => format!("{mode} {oid}\t"),
            None => format!("0 {}\t", "0".repeat(base.len())),
        };
        info.extend_from_slice(meta.as_bytes());
        info.extend_from_slice(p);
        info.push(0);
    }
    cx.api.cli.run(cx.git_stash(["read-tree", base]).env("GIT_INDEX_FILE", &temp)).await?;
    cx.api
        .cli
        .run(cx.git_stash(["update-index", "--replace", "-z", "--index-info"]).env("GIT_INDEX_FILE", &temp).stdin(info))
        .await?;
    let out = cx.api.cli.run(cx.git_stash(["write-tree"]).env("GIT_INDEX_FILE", &temp)).await?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// `git commit-tree` of `tree` with `of`'s message, author and committer: the identity and
/// dates git chose for the stash (its fallback one too, when none is configured), kept.
pub(super) async fn commit_like(cx: &WriteCx<'_>, of: &str, tree: &str, parents: &[&str]) -> Result<String, GbError> {
    let message = cx.api.cli.run(GitInvocation::new(cx.root, ["show", "-s", "--format=%B", of])).await?.stdout;
    let mut who = cx
        .api
        .cli
        .run(GitInvocation::new(
            cx.root,
            ["show", "-s", "--date=raw", "--format=%an%x00%ae%x00%ad%x00%cn%x00%ce%x00%cd", of],
        ))
        .await?
        .stdout;
    if who.last() == Some(&b'\n') {
        who.pop();
    }
    let fields: Vec<&[u8]> = who.split(|b| *b == 0).collect();
    let [an, ae, ad, cn, ce, cd] = fields.as_slice() else {
        return Err(GbError::other(format!("unreadable identity on {of}")));
    };
    let mut args = vec!["commit-tree", "--no-gpg-sign", tree, "-F", "-"];
    for p in parents {
        args.extend(["-p", p]);
    }
    let mut inv = cx.git_stash(args).stdin(message);
    for (k, v) in [
        ("GIT_AUTHOR_NAME", an),
        ("GIT_AUTHOR_EMAIL", ae),
        ("GIT_AUTHOR_DATE", ad),
        ("GIT_COMMITTER_NAME", cn),
        ("GIT_COMMITTER_EMAIL", ce),
        ("GIT_COMMITTER_DATE", cd),
    ] {
        inv = inv.env(k, crate::platform::osstr::from_vec(v.to_vec()));
    }
    let out = cx.api.cli.run(inv).await?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}
