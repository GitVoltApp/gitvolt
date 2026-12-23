//! File contents for the diff viewer. Each side's bytes come from the
//! object database, a commit's tree, a submodule pointer or a worktree file. They're decoded to
//! text with the detected encoding, or, for images, PDFs and media (audio, video, fonts), marked
//! `raw`: the UI reads those bytes as they are (`raw_bytes`).

use crate::commit::decode_text;
use crate::diff::{BINARY_SNIFF_BYTES, LARGE_FILE_BYTES, LARGE_PREVIEW_BYTES, MAX_FORCED_BYTES};
use crate::error::{GbError, GbErrorKind, gix_err};
use crate::git::{GitCli, GitInvocation};
use crate::oid::full_oid;
use crate::payload::{BlobPayload, DiffContentsPayload, Eol};
use gix::ObjectId;
use gix::bstr::ByteSlice;
use std::path::{Component, Path, PathBuf};

const IMAGE_EXTENSIONS: [&str; 8] = ["png", "jpg", "jpeg", "gif", "webp", "avif", "bmp", "ico"];
/// Audio, video and fonts: the UI plays or previews a binary side's bytes (ui/src/media).
const MEDIA_EXTENSIONS: [&str; 18] = [
    "mp3", "wav", "flac", "ogg", "oga", "opus", "m4a", "aac", "weba", "webm", "ogv", "mp4", "m4v", "mov", "ttf", "otf",
    "woff", "woff2",
];

/// One side of a diff, resolved by the API layer: worktrees are already validated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Side {
    Absent,
    Object(ObjectId),
    Submodule(String),
    AtCommit(ObjectId),
    /// A working-tree file. `converts`: a `text`, `eol`, `crlf`, `ident` or `filter` attribute is
    /// set, so git's clean conversion may change its bytes (as may `core.autocrlf`, read when the
    /// file is): a diff against a stored version then compares its clean form (`clean_bytes`).
    /// `lfs`: its `filter` is `lfs` (stored with Git LFS).
    Worktree {
        root: PathBuf,
        encoding: Option<String>,
        converts: bool,
        lfs: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decoded {
    pub text: Option<String>,
    pub binary: bool,
    pub encoding: String,
    pub eol: Eol,
}

/// Decoding order:
/// 1. a byte-order mark
/// 2. the declared `working-tree-encoding` (worktree files only; blobs in the object database
///    are UTF-8 by that attribute's definition)
/// 3. git's NUL heuristic for binary
/// 4. UTF-8
/// 5. Latin-1, which maps every byte
pub fn decode_blob(bytes: &[u8], declared: Option<&str>) -> Decoded {
    if let Some((enc, bom_len)) = encoding_rs::Encoding::for_bom(bytes) {
        let (text, _) = enc.decode_without_bom_handling(&bytes[bom_len..]);
        let name = if enc == encoding_rs::UTF_8 { "UTF-8 BOM".to_string() } else { enc.name().to_string() };
        return text_result(text.into_owned(), name);
    }
    if let Some(enc) = declared.and_then(|l| encoding_rs::Encoding::for_label(l.trim().as_bytes()))
        && enc != encoding_rs::UTF_8
    {
        let (text, _) = enc.decode_without_bom_handling(bytes);
        return text_result(text.into_owned(), enc.name().to_string());
    }
    if bytes[..bytes.len().min(BINARY_SNIFF_BYTES)].contains(&0) {
        return Decoded { text: None, binary: true, encoding: String::new(), eol: Eol::None };
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => text_result(s.to_string(), "UTF-8".to_string()),
        Err(_) => text_result(decode_text(bytes), "ISO-8859-1".to_string()),
    }
}

/// `decode_blob`'s binary verdict from a file's first bytes alone (at least
/// `BINARY_SNIFF_BYTES` of them, or all there are): no byte-order mark, no declared non-UTF-8
/// encoding, and a NUL among the first `BINARY_SNIFF_BYTES` (git's rule).
pub fn is_binary_head(head: &[u8], declared: Option<&str>) -> bool {
    if encoding_rs::Encoding::for_bom(head).is_some() {
        return false;
    }
    if declared
        .and_then(|l| encoding_rs::Encoding::for_label(l.trim().as_bytes()))
        .is_some_and(|e| e != encoding_rs::UTF_8)
    {
        return false;
    }
    head[..head.len().min(BINARY_SNIFF_BYTES)].contains(&0)
}

/// The blob id of these bytes in a repository whose hash is `kind`, as `hash-object` gives it with
/// no filters: the working copy's save base and `WipBase.worktree`.
pub fn worktree_id(kind: gix::hash::Kind, bytes: &[u8]) -> String {
    gix::objs::compute_hash(kind, gix::objs::Kind::Blob, bytes).map(|id| id.to_string()).unwrap_or_default()
}

fn text_result(text: String, encoding: String) -> Decoded {
    let eol = detect_eol(&text);
    Decoded { text: Some(text), binary: false, encoding, eol }
}

pub fn detect_eol(text: &str) -> Eol {
    let crlf = text.matches("\r\n").count();
    let lf = text.matches('\n').count() - crlf;
    match (crlf, lf) {
        (0, 0) => Eol::None,
        (0, _) => Eol::Lf,
        (_, 0) => Eol::Crlf,
        _ => Eol::Mixed,
    }
}

/// The two texts differ only in CRLF vs LF line endings.
pub fn eol_only_change(old: &str, new: &str) -> bool {
    old != new && old.replace("\r\n", "\n") == new.replace("\r\n", "\n")
}

fn has_extension(path: &str, list: &[&str]) -> bool {
    path.rsplit_once('.').is_some_and(|(_, ext)| list.contains(&ext.to_ascii_lowercase().as_str()))
}

pub fn is_image_path(path: &str) -> bool {
    has_extension(path, &IMAGE_EXTENSIONS)
}

pub fn is_media_path(path: &str) -> bool {
    has_extension(path, &MEDIA_EXTENSIONS)
}

pub fn is_pdf_path(path: &str) -> bool {
    has_extension(path, &["pdf"])
}

/// A PDF's bytes: its `%PDF-` header within the first KiB (where readers look for it), so a Git
/// LFS pointer named `.pdf` isn't one.
fn is_pdf_bytes(bytes: &[u8]) -> bool {
    bytes[..bytes.len().min(1024)].windows(5).any(|w| w == b"%PDF-")
}

/// Whether a path component names the git directory on some filesystem. This is the same idea
/// as git's `is_ntfs_dotgit`/`is_hfs_dotgit`:
/// - `.git` in any case (case-insensitive filesystems)
/// - `.git` with trailing dots or spaces (NTFS drops them)
/// - `.git` with HFS+-ignorable code points
/// - the 8.3 short name `git~1`
pub(crate) fn is_dotgit(name: &str) -> bool {
    const HFS_IGNORABLE: [std::ops::RangeInclusive<char>; 4] =
        ['\u{200C}'..='\u{200F}', '\u{202A}'..='\u{202E}', '\u{206A}'..='\u{206F}', '\u{FEFF}'..='\u{FEFF}'];
    let n: String = name.chars().filter(|c| !HFS_IGNORABLE.iter().any(|r| r.contains(c))).collect();
    let n = n.trim_end_matches(['.', ' ']).to_ascii_lowercase();
    n == ".git" || n == "git~1"
}

/// Returns the real path of `rel` inside `root`. It refuses anything that could leave `root` or
/// reach the git directory:
/// - an empty path, a NUL byte, or an empty, `.` or `..` segment (so no leading, trailing or
///   doubled `/`)
/// - any `.git` alias (see `is_dotgit`)
/// - a parent directory that resolves, through symlinks, outside `root` or into a `.git`
///   directory (for example, a committed `x -> .git` link)
///
/// The returned path is the canonical parent joined with the file name, so the read walks real
/// directories. The last component may itself be a symlink; callers read the link, never its
/// target, as git does.
pub fn safe_join(root: &Path, rel: &str) -> Result<PathBuf, GbError> {
    let bad = || GbError::new(GbErrorKind::InvalidInput, format!("path is outside the worktree: {rel:?}"));
    check_relative(rel)?;
    let (dir, name) = rel.rsplit_once('/').unwrap_or(("", rel));
    let root_real = crate::platform::fs::canonicalize(root)?;
    let parent_real = if dir.is_empty() {
        root_real.clone()
    } else {
        crate::platform::fs::canonicalize(root_real.join(dir))
            .map_err(|_| GbError::new(GbErrorKind::NotFound, format!("{rel} not found in the worktree")))?
    };
    let inside = parent_real.strip_prefix(&root_real).map_err(|_| bad())?;
    if !inside.components().all(|c| matches!(c, Component::Normal(n) if !is_dotgit(&n.to_string_lossy()))) {
        return Err(bad());
    }
    Ok(parent_real.join(name))
}

/// `safe_join`'s checks on the path alone, before anything touches the disk: relative, no
/// empty, `.`, `..` or `.git` segment, no NUL.
pub fn check_relative(rel: &str) -> Result<(), GbError> {
    let bad = || GbError::new(GbErrorKind::InvalidInput, format!("path is outside the worktree: {rel:?}"));
    let malformed = |s: &str| s.is_empty() || s == "." || s == ".." || is_dotgit(s);
    if rel.is_empty() || rel.contains('\0') || rel.split('/').any(malformed) {
        return Err(bad());
    }
    let rel_path = Path::new(rel);
    if rel_path.is_absolute() || !rel_path.components().all(|c| matches!(c, Component::Normal(_))) {
        return Err(bad());
    }
    Ok(())
}

/// The raw bytes of `path` on a repository side (a blob, or the file at a commit), as stored:
/// what "Open in…" copies for an old version. Over `limit` bytes it's refused
/// before anything is read.
pub fn side_bytes(repo: &gix::Repository, path: &str, side: &Side, limit: u64) -> Result<Vec<u8>, GbError> {
    match side {
        Side::Object(_) | Side::AtCommit(_) => {}
        _ => {
            return Err(GbError::new(
                GbErrorKind::InvalidInput,
                format!("{path}: only a stored version can be copied"),
            ));
        }
    }
    read_side(repo, path, side, limit, "open")
}

/// The raw bytes of `path` on any side, an LFS pointer's as its real file's (`blobBytes`: the
/// sides `diff_contents` marks `raw`, which the UI shows from their bytes). A working-tree
/// file's are the file's own, before any clean conversion. Over `limit` bytes it's refused
/// before anything is read.
pub fn raw_bytes(repo: &gix::Repository, path: &str, side: &Side, limit: u64) -> Result<Vec<u8>, GbError> {
    read_side(repo, path, side, limit, "read")
}

fn read_side(repo: &gix::Repository, path: &str, side: &Side, limit: u64, verb: &str) -> Result<Vec<u8>, GbError> {
    let resolved = resolve(repo, path, side)?.ok_or_else(|| not_found(format!("{path} has no file on that side")))?;
    if let Resolved::LfsMissing { .. } = resolved {
        return Err(not_found(format!("{path} is stored with Git LFS and isn't downloaded")));
    }
    let size = resolved.size(repo)?;
    let mib = |n: u64| n.div_ceil(1024 * 1024);
    if size > limit {
        return Err(GbError::new(
            GbErrorKind::InvalidInput,
            format!("{path} is too large to {verb} ({} MiB; the limit is {} MiB)", mib(size), mib(limit)),
        ));
    }
    Ok(resolved
        .bytes(repo, limit)?
        .ok_or_else(|| {
            GbError::new(
                GbErrorKind::InvalidInput,
                format!("{path} is too large to {verb} (the limit is {} MiB)", mib(limit)),
            )
        })?
        .0)
}

/// `git check-attr -z working-tree-encoding -- <path>` output: `path NUL attr NUL value NUL`.
pub fn parse_check_attr(out: &[u8]) -> Option<String> {
    let value = out.split(|b| *b == 0).nth(2)?;
    let value = String::from_utf8_lossy(value).trim().to_string();
    (!matches!(value.as_str(), "" | "unspecified" | "unset" | "set")).then_some(value)
}

pub async fn working_tree_encoding(cli: &GitCli, root: &Path, path: &str) -> Result<Option<String>, GbError> {
    let out = cli.run(GitInvocation::new(root, ["check-attr", "-z", "working-tree-encoding", "--", path])).await?;
    Ok(parse_check_attr(&out.stdout))
}

/// The attributes that make git's clean conversion change a file's bytes (`-text` turns it off).
const CONVERTING_ATTRS: [&str; 5] = ["text", "eol", "crlf", "ident", "filter"];

/// What `git check-attr -z working-tree-encoding text eol crlf ident filter -- <path>` says
/// (`path NUL attr NUL value NUL`, per attribute): the declared encoding, and whether any
/// converting attribute is set to something other than `unset`. `filter=lfs` isn't one here:
/// its clean form is the pointer, and the stored side reads as the real file (`lfs_real`), so
/// the file is compared as it is (and git-lfs isn't run to hash it on every read); the third
/// value says it's set.
pub fn parse_worktree_attrs(out: &[u8]) -> (Option<String>, bool, bool) {
    let fields: Vec<&[u8]> = out.split(|b| *b == 0).collect();
    let (mut encoding, mut converts, mut lfs) = (None, false, false);
    for triple in fields.chunks(3).filter(|t| t.len() == 3) {
        let value = String::from_utf8_lossy(triple[2]).trim().to_string();
        match &*String::from_utf8_lossy(triple[1]) {
            "working-tree-encoding" => {
                encoding = (!matches!(value.as_str(), "" | "unspecified" | "unset" | "set")).then_some(value)
            }
            "filter" if value == "lfs" => lfs = true,
            attr if CONVERTING_ATTRS.contains(&attr) => {
                converts |= !matches!(value.as_str(), "" | "unspecified" | "unset")
            }
            _ => {}
        }
    }
    (encoding, converts, lfs)
}

/// A worktree path's declared `working-tree-encoding`, whether a converting attribute is set
/// (`Side::Worktree`'s `converts`), and whether LFS stores it. One `check-attr` for all three.
pub async fn worktree_attrs(cli: &GitCli, root: &Path, path: &str) -> Result<(Option<String>, bool, bool), GbError> {
    let args = ["check-attr", "-z", "working-tree-encoding"].into_iter().chain(CONVERTING_ATTRS).chain(["--", path]);
    let out = cli.run(GitInvocation::new(root, args)).await?;
    Ok(parse_worktree_attrs(&out.stdout))
}

/// `core.autocrlf` is `true` or `input` in `repo`'s config.
fn autocrlf_on(repo: &gix::Repository) -> bool {
    repo.config_snapshot()
        .string("core.autocrlf")
        .is_some_and(|v| matches!(v.to_string().to_ascii_lowercase().as_str(), "true" | "yes" | "on" | "1" | "input"))
}

/// `bytes`, a worktree file at `path`, as `git add` would store it: git's clean conversion (end of
/// line per `core.autocrlf` and the `text`/`eol` attributes, `ident`, `working-tree-encoding`, a
/// `filter` driver's clean command). `None` when nothing changes them.
///
/// gix's filter pipeline, a port of git's own (`convert.c`), run on the worktree's repository so
/// its index and attributes apply. Unlike `git hash-object --path`, it leaves a file alone whose
/// index copy already has CRs, as `git diff` and `git status` do; and it reads nothing back from
/// the object database, where `hash-object` would have to write the result to return it.
pub fn clean_bytes(repo: &gix::Repository, path: &str, bytes: &[u8]) -> Result<Option<Vec<u8>>, GbError> {
    use std::io::Read as _;
    let (mut pipeline, index) = repo.filter_pipeline(None).map_err(gix_err)?;
    let mut out = pipeline.convert_to_git(bytes, Path::new(path), &index).map_err(gix_err)?;
    if !out.is_changed() {
        return Ok(None);
    }
    let mut clean = Vec::new();
    out.read_to_end(&mut clean)?;
    Ok(Some(clean))
}

/// A worktree file's decoded `text` as git compares it: decoded from its clean form, when an
/// attribute (`converts`) or `core.autocrlf` (read now, from the worktree's own repository) can
/// make one. `true` when that differs from the file by more than line endings (the side is then
/// read-only). A conversion that fails (a filter command that exits non-zero, …) keeps the file's
/// own text.
fn clean_text(root: &Path, converts: bool, path: &str, bytes: &[u8], text: String) -> (String, bool) {
    let clean = match gix::open(root)
        .map_err(gix_err)
        .and_then(|repo| if converts || autocrlf_on(&repo) { clean_bytes(&repo, path, bytes) } else { Ok(None) })
    {
        // An LFS file cleans to its pointer, while the other side shows the real file (`lfs_real`).
        Ok(Some(clean)) if crate::lfs::parse_pointer(&clean).is_some() => return (text, false),
        Ok(Some(clean)) => clean,
        Ok(None) => return (text, false),
        Err(e) => {
            tracing::warn!("a worktree file's clean conversion failed, so its diff shows it as it is: {}", e.message);
            return (text, false);
        }
    };
    match decode_blob(&clean, None).text {
        Some(clean) => {
            let lf = |t: &str| t.replace("\r\n", "\n");
            let filtered = lf(&clean) != lf(&text);
            (clean, filtered)
        }
        None => (text, false),
    }
}

fn not_found(msg: String) -> GbError {
    GbError::new(GbErrorKind::NotFound, msg)
}

/// A gitlink's side as git shows it, `Subproject commit <oid>`, then the commit's subject when
/// the submodule's own repository has that commit.
fn submodule_text(repo: &gix::Repository, path: &str, oid: &str) -> String {
    match submodule_subject(repo, path, oid) {
        Some(subject) => format!("Subproject commit {oid}\n{subject}\n"),
        None => format!("Subproject commit {oid}\n"),
    }
}

/// The repository of the submodule at `path`: the one `.gitmodules` registers (its checkout, or
/// `.git/modules/<name>` when the folder is empty), else a repository checked out at `path`. Never
/// the superproject: `gix::open` doesn't search upward. Only that last fallback refuses a symlinked
/// folder (`safe_join` and the `is_dir` check); gix opens a registered submodule's repository
/// where git keeps it, through whatever its folder is. Either way, only a commit's subject is read.
fn open_submodule(repo: &gix::Repository, path: &str) -> Option<gix::Repository> {
    let registered = repo
        .submodules()
        .ok()
        .flatten()
        .and_then(|mut subs| subs.find(|s| s.path().is_ok_and(|p| p.as_slice() == path.as_bytes())));
    if let Some(sub) = registered.and_then(|s| s.open().ok().flatten()) {
        return Some(sub);
    }
    let dir = safe_join(repo.workdir()?, path).ok()?;
    std::fs::symlink_metadata(&dir).ok()?.is_dir().then(|| gix::open(&dir).ok()).flatten()
}

fn submodule_subject(repo: &gix::Repository, path: &str, oid: &str) -> Option<String> {
    let sub = open_submodule(repo, path)?;
    let id = full_oid(sub.object_hash(), oid)?;
    let commit = sub.find_commit(id).ok()?;
    let summary = commit.message().ok()?.summary().to_str_lossy().trim().to_string();
    (!summary.is_empty()).then_some(summary)
}

/// A side reduced to where its bytes live.
pub(crate) enum Resolved {
    Blob(ObjectId),
    Text(String),
    File {
        path: PathBuf,
        encoding: Option<String>,
    },
    Link(PathBuf),
    /// An LFS pointer (a blob, or a working-tree file checked out as one) whose real file is in
    /// the local LFS store: the side reads as that file. `raw`: the pointer's bytes.
    Lfs {
        file: PathBuf,
        pointer: crate::lfs::Pointer,
        raw: Vec<u8>,
    },
    /// An LFS pointer whose real file isn't downloaded: the side has no contents to show.
    LfsMissing {
        pointer: crate::lfs::Pointer,
        raw: Vec<u8>,
    },
}

/// `side` reduced to where its bytes live; an LFS pointer, to its real file (`lfs_real`).
pub(crate) fn resolve(repo: &gix::Repository, path: &str, side: &Side) -> Result<Option<Resolved>, GbError> {
    resolve_stored(repo, path, side)?.map(|r| lfs_real(repo, r)).transpose()
}

/// A small blob or regular file that is an LFS pointer, as its real file in the local store
/// (`Lfs`) or as missing (`LfsMissing`); anything else as it is. Only sides under
/// `lfs::POINTER_MAX` are read for this, so a repository without LFS pays one header read per
/// small blob (and `uses_lfs` only for a blob that parses as a pointer).
fn lfs_real(repo: &gix::Repository, r: Resolved) -> Result<Resolved, GbError> {
    let raw = match &r {
        Resolved::Blob(oid) => {
            let Ok(h) = repo.find_header(*oid) else { return Ok(r) };
            if h.kind() != gix::object::Kind::Blob || h.size() >= crate::lfs::POINTER_MAX {
                return Ok(r);
            }
            repo.find_object(*oid).map_err(gix_err)?.detach().data
        }
        Resolved::File { path, .. } => match read_bounded(path, crate::lfs::POINTER_MAX - 1) {
            Ok(Some(bytes)) => bytes,
            _ => return Ok(r),
        },
        _ => return Ok(r),
    };
    let Some(pointer) = crate::lfs::parse_pointer(&raw) else { return Ok(r) };
    // Only in a repository that uses LFS: elsewhere a pointer is a file like any other (a sample
    // in git-lfs's own docs, a test fixture), shown as its text.
    if !crate::lfs::uses_lfs(repo) {
        return Ok(r);
    }
    Ok(match crate::lfs::cached(repo, &pointer) {
        Some(file) => Resolved::Lfs { file, pointer, raw },
        None => Resolved::LfsMissing { pointer, raw },
    })
}

fn resolve_stored(repo: &gix::Repository, path: &str, side: &Side) -> Result<Option<Resolved>, GbError> {
    Ok(Some(match side {
        Side::Absent => return Ok(None),
        Side::Object(oid) => Resolved::Blob(*oid),
        Side::Submodule(oid) => Resolved::Text(submodule_text(repo, path, oid)),
        Side::AtCommit(commit) => {
            let tree = repo
                .find_commit(*commit)
                .map_err(|_| not_found(format!("commit {commit} not found")))?
                .tree()
                .map_err(gix_err)?;
            let entry = tree
                .lookup_entry_by_path(path)
                .map_err(gix_err)?
                .ok_or_else(|| not_found(format!("{path} does not exist at {commit}")))?;
            if entry.mode().is_commit() {
                Resolved::Text(submodule_text(repo, path, &entry.object_id().to_string()))
            } else {
                Resolved::Blob(entry.object_id())
            }
        }
        Side::Worktree { root, encoding, .. } => {
            let file = safe_join(root, path)?;
            let meta =
                std::fs::symlink_metadata(&file).map_err(|_| not_found(format!("{path} not found in the worktree")))?;
            if meta.file_type().is_symlink() {
                Resolved::Link(file)
            } else if meta.is_file() {
                Resolved::File { path: file, encoding: encoding.clone() }
            } else {
                return Err(GbError::new(GbErrorKind::InvalidInput, format!("{path} is not a file")));
            }
        }
    }))
}

/// A side's bytes and its declared `working-tree-encoding`.
type Loaded = (Vec<u8>, Option<String>);

impl Resolved {
    pub(crate) fn size(&self, repo: &gix::Repository) -> Result<u64, GbError> {
        Ok(match self {
            Resolved::Blob(oid) => {
                let h = repo.find_header(*oid).map_err(|_| not_found(format!("object {oid} not found")))?;
                if h.kind() != gix::object::Kind::Blob {
                    return Err(not_found(format!("{oid} is not a file")));
                }
                h.size()
            }
            Resolved::Text(t) => t.len() as u64,
            Resolved::File { path, .. } => std::fs::metadata(path)?.len(),
            Resolved::Link(path) => std::fs::read_link(path)?.as_os_str().len() as u64,
            Resolved::Lfs { file, .. } => std::fs::metadata(file)?.len(),
            // What's loaded is the pointer: no large-file prompt stands before "not downloaded".
            Resolved::LfsMissing { raw, .. } => raw.len() as u64,
        })
    }

    /// The side's LFS object, for `BlobPayload::lfs`.
    pub(crate) fn lfs_side(&self) -> Option<crate::lfs::LfsSide> {
        let (pointer, raw, downloaded) = match self {
            Resolved::Lfs { pointer, raw, .. } => (pointer, raw, true),
            Resolved::LfsMissing { pointer, raw } => (pointer, raw, false),
            _ => return None,
        };
        Some(crate::lfs::LfsSide {
            oid: pointer.oid.clone(),
            size: pointer.size,
            downloaded,
            pointer: String::from_utf8_lossy(raw).into_owned(),
        })
    }

    /// The bytes and declared encoding; `None` if a working-tree file has grown past `limit` since
    /// `size` checked it (it's read through `take`, never whole).
    fn bytes(self, repo: &gix::Repository, limit: u64) -> Result<Option<Loaded>, GbError> {
        Ok(Some(match self {
            Resolved::Blob(oid) => (repo.find_object(oid).map_err(gix_err)?.detach().data, None),
            Resolved::Text(t) => (t.into_bytes(), None),
            Resolved::File { path, encoding } => match read_bounded(&path, limit)? {
                Some(bytes) => (bytes, encoding),
                None => return Ok(None),
            },
            Resolved::Link(path) => (std::fs::read_link(path)?.to_string_lossy().into_owned().into_bytes(), None),
            Resolved::Lfs { file, .. } => match read_bounded(&file, limit)? {
                Some(bytes) => (bytes, None),
                None => return Ok(None),
            },
            Resolved::LfsMissing { raw, .. } => (raw, None),
        }))
    }
}

/// Reads `path` whole if it's at most `limit` bytes, `None` if it's longer (at most `limit + 1`
/// bytes are read either way): a size check followed by an unbounded read lets a
/// file that grows in between through.
pub(crate) fn read_bounded(path: &Path, limit: u64) -> std::io::Result<Option<Vec<u8>>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)?.take(limit.saturating_add(1)).read_to_end(&mut bytes)?;
    Ok((bytes.len() as u64 <= limit).then_some(bytes))
}

pub fn diff_contents(
    repo: &gix::Repository,
    path: &str,
    old: &Side,
    new: &Side,
    force: bool,
) -> Result<DiffContentsPayload, GbError> {
    diff_contents_renamed(repo, path, None, old, new, force)
}

/// `diff_contents` for a rename from `old_path`. A raster image converted to an SVG (a format
/// change, `shot.png` → `shot.svg`) is an image diff too, so its raster side carries its bytes;
/// any other rename is read by its new path alone.
pub fn diff_contents_renamed(
    repo: &gix::Repository,
    path: &str,
    old_path: Option<&str>,
    old: &Side,
    new: &Side,
    force: bool,
) -> Result<DiffContentsPayload, GbError> {
    let to_svg = path.rsplit_once('.').is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("svg"));
    let image = is_image_path(path) || (to_svg && old_path.is_some_and(is_image_path));
    let media = is_media_path(path);
    let pdf = is_pdf_path(path);
    let (old_side, new_side) = (old, new);
    let old = resolve(repo, path, old)?;
    let new = resolve(repo, path, new)?;
    // A working-tree file compared with a stored version is compared as git compares it: in its
    // clean form (a symlink never goes through the filters). Not an LFS file: its clean form is
    // its pointer, and git-lfs's clean would hash it and write it into the store, during a read.
    let clean_at = |side: &Side, this: &Option<Resolved>, other: &Option<Resolved>| match side {
        Side::Worktree { root, converts, lfs: false, .. }
            if matches!(this, Some(Resolved::File { .. })) && other.is_some() =>
        {
            Some((root.clone(), *converts))
        }
        _ => None,
    };
    let (old_clean, new_clean) = (clean_at(old_side, &old, &new), clean_at(new_side, &new, &old));
    let old_size = old.as_ref().map(|r| r.size(repo)).transpose()?;
    let new_size = new.as_ref().map(|r| r.size(repo)).transpose()?;
    // An LFS side is its real file (or, not downloaded, nothing to show). A working-tree file
    // checked out as a pointer then shows text that isn't the file's: read-only (`filtered`).
    let lfs_of = |side: &Side, r: &Option<Resolved>| {
        r.as_ref().and_then(Resolved::lfs_side).map(|l| (l, matches!(side, Side::Worktree { .. })))
    };
    let (old_lfs, new_lfs) = (lfs_of(old_side, &old), lfs_of(new_side, &new));
    // A file shown from its raw bytes waits for "Load anyway" from a larger size than text does;
    // its sides are read up to that size, then a side that turns out to be text is held to the
    // text gate.
    let limit = if force {
        MAX_FORCED_BYTES
    } else if is_image_path(path) || media || pdf {
        LARGE_PREVIEW_BYTES
    } else {
        LARGE_FILE_BYTES
    };
    let mut too_large = [old_size, new_size].into_iter().flatten().any(|s| s > limit);
    // Both sides' bytes first: a working-tree file that grew past `limit` since its size was
    // read makes the whole diff too large, like one that was already.
    // `None`: not read (no such side, or already too large); `Some(None)`: grew past the limit.
    let read = |r: Option<Resolved>| r.filter(|_| !too_large).map(|r| r.bytes(repo, limit)).transpose();
    let (old_bytes, new_bytes) = (read(old)?, read(new)?);
    too_large |= matches!(old_bytes, Some(None)) || matches!(new_bytes, Some(None));
    // Media plays only when every side is binary: against a text side (an LFS pointer that isn't
    // downloaded; a downloaded one was resolved to its real file above) the diff is text or hex,
    // so no side's bytes are sent.
    let text_side = [&old_bytes, &new_bytes]
        .into_iter()
        .any(|b| matches!(b, Some(Some((bytes, declared))) if !is_binary_head(bytes, declared.as_deref())));
    let media_bytes = media && !text_side;
    // A text side of an image or media file (a Git LFS pointer) stays text, without its bytes; a
    // PDF side is read raw when it is one (its `%PDF-` header near the start), even written in
    // plain ASCII.
    let raw_of = |bytes: &[u8], declared: Option<&str>| {
        (is_binary_head(bytes, declared) && (image || media_bytes)) || (pdf && is_pdf_bytes(bytes))
    };
    too_large |= !force
        && [(&old_bytes, old_size), (&new_bytes, new_size)].into_iter().any(|(b, size)| matches!(b, Some(Some((bytes, declared))) if size > Some(LARGE_FILE_BYTES) && !raw_of(bytes, declared.as_deref())));
    let load = |bytes: Option<Option<Loaded>>,
                size: Option<u64>,
                clean: Option<(PathBuf, bool)>,
                lfs: Option<(crate::lfs::LfsSide, bool)>|
     -> Option<BlobPayload> {
        let size = size?;
        let (lfs, pointer_file) = match lfs {
            Some((l, worktree)) => (Some(l), worktree),
            None => (None, false),
        };
        if let Some(l) = lfs.as_ref().filter(|l| !l.downloaded) {
            let hash = match &bytes {
                Some(Some((raw, _))) => Some(worktree_id(repo.object_hash(), raw)),
                _ => None,
            };
            return Some(BlobPayload {
                size: l.size,
                binary: false,
                encoding: String::new(),
                eol: Eol::None,
                text: None,
                raw: false,
                hash,
                filtered: pointer_file,
                lfs,
            });
        }
        let (bytes, declared) = match bytes {
            Some(Some(read)) if !too_large => read,
            // A grown file is at least one byte past the limit now.
            grown_or_skipped => {
                let size = if matches!(grown_or_skipped, Some(None)) { size.max(limit + 1) } else { size };
                return Some(BlobPayload {
                    size,
                    binary: false,
                    encoding: String::new(),
                    eol: Eol::None,
                    text: None,
                    raw: false,
                    hash: None,
                    filtered: pointer_file,
                    lfs,
                });
            }
        };
        let d = decode_blob(&bytes, declared.as_deref());
        let raw = raw_of(&bytes, declared.as_deref());
        // The file's own encoding, line endings and hash (what a save keeps and checks), with the
        // text git compares.
        let (text, filtered) = match (d.text, clean) {
            (Some(text), Some((root, converts))) => {
                let (text, filtered) = clean_text(&root, converts, path, &bytes, text);
                (Some(text), filtered)
            }
            (text, _) => (text, false),
        };
        Some(BlobPayload {
            size,
            binary: d.binary,
            encoding: d.encoding,
            eol: d.eol,
            text,
            raw,
            hash: Some(worktree_id(repo.object_hash(), &bytes)),
            filtered: filtered || pointer_file,
            lfs,
        })
    };
    let old = load(old_bytes, old_size, old_clean, old_lfs);
    let new = load(new_bytes, new_size, new_clean, new_lfs);
    let eol_only = matches!((&old, &new), (Some(BlobPayload { text: Some(a), .. }), Some(BlobPayload { text: Some(b), .. })) if eol_only_change(a, b));
    let lfs = [&old, &new].into_iter().flatten().any(|b| b.lfs.is_some())
        || [old_side, new_side].into_iter().any(|s| matches!(s, Side::Worktree { lfs: true, .. }));
    Ok(DiffContentsPayload { old, new, too_large, eol_only, image, media, pdf, lfs })
}

#[cfg(test)]
mod tests;
