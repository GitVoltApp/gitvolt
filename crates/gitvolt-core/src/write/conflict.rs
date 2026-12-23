//! The merge tool's data, read-only. Index stages 1/2/3 are merged with
//! `git merge-file --diff3` on temp copies (git's own xdiff, as the autostash
//! prediction does; nothing is written to the repository). The markers carry a per-call nonce at
//! size 48, so file content can't be mistaken for one. The two panes are the full stage-2 and
//! stage-3 texts; each region's place in them comes from a line diff of "every region taken from
//! that side" against the side's text (the region's lines are verbatim in it).
//!
//! Line endings: every line keeps its own terminator in the region data. A
//! `Conflict` line is `"text\n"`, `"text\r\n"`, or `"text"` for a last line with no newline; the
//! merged output is the plain concatenation of common text and ticked lines.

use crate::api::{Api, blocking};
use crate::blob::{decode_blob, worktree_id};
use crate::error::{ErrorDetail, GbError, GbErrorKind, gix_err};
use crate::events::{ChangeKind, OpKind};
use crate::git::GitInvocation;
use crate::journal::{UndoKind, resolve_step};
use crate::payload::{ConflictKind, Eol};
use crate::write::{Staging, WriteClass, WriteCx, WriteIntent};
use gix::bstr::ByteSlice;
use serde::Serialize;
use ts_rs::TS;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
#[ts(export)]
pub enum Segment {
    /// Whole lines, each with its own terminator (the file's last line may have none).
    Common { text: String },
    /// Lines WITH their own terminators (`\n`, `\r\n`, or none on a file's last line).
    Conflict { id: u32, base: Vec<String>, current: Vec<String>, incoming: Vec<String> },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PaneRegion {
    pub id: u32,
    /// 1-based; an empty region sits before this line.
    pub start: u32,
    pub lines: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Pane {
    pub text: String,
    pub regions: Vec<PaneRegion>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ConflictLabels {
    pub current: String,
    pub incoming: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ConflictFilePayload {
    pub path: String,
    pub kind: ConflictKind,
    /// Both sides are text: the panes and the output. Otherwise: Take current / Take incoming /
    /// Delete file.
    pub text: bool,
    pub segments: Vec<Segment>,
    pub current: Option<Pane>,
    pub incoming: Option<Pane>,
    pub labels: ConflictLabels,
    /// The worktree file's, for the save: `UTF-8`, `UTF-8 BOM`, …
    pub encoding: String,
    pub eol: Eol,
    /// The worktree file's hash (`ResolveFile`'s `base`); `None` when there's no file.
    pub base: Option<String>,
}

const MARKER: usize = 48;

/// The marker size for these inputs: 48, or longer until no input line is exactly a marker-sized
/// run of `=` (the middle marker carries no label, so content must not be able to imitate it).
fn marker_size(texts: &[&str]) -> usize {
    let mut size = MARKER;
    while texts.iter().any(|t| t.lines().any(|l| l.trim_end_matches('\r') == "=".repeat(size))) {
        size += 1;
    }
    size
}

/// `git merge-file --diff3` output (markers of size `MARKER`, labels `<nonce>c`, `<nonce>b`,
/// `<nonce>i`) → segments. Lines keep their terminators.
pub(crate) fn parse_markers(text: &str, nonce: &str, size: usize) -> Vec<Segment> {
    let open = format!("{} {nonce}c", "<".repeat(size));
    let base = format!("{} {nonce}b", "|".repeat(size));
    let mid = "=".repeat(size);
    let close = format!("{} {nonce}i", ">".repeat(size));
    #[derive(PartialEq)]
    enum At {
        Common,
        Current,
        Base,
        Incoming,
    }
    let (mut out, mut common, mut at, mut id) = (Vec::new(), String::new(), At::Common, 0u32);
    let (mut cur, mut bas, mut inc): (Vec<String>, Vec<String>, Vec<String>) = (Vec::new(), Vec::new(), Vec::new());
    for line in text.split_inclusive('\n') {
        // Git writes the markers with the file's own line ending.
        let bare = line.strip_suffix('\n').unwrap_or(line);
        let bare = bare.strip_suffix('\r').unwrap_or(bare);
        match (&at, bare) {
            (At::Common, l) if l == open => {
                if !common.is_empty() {
                    out.push(Segment::Common { text: std::mem::take(&mut common) });
                }
                at = At::Current;
            }
            (At::Current, l) if l == base => at = At::Base,
            (At::Current | At::Base, l) if l == mid => at = At::Incoming,
            (At::Incoming, l) if l == close => {
                out.push(Segment::Conflict {
                    id,
                    base: std::mem::take(&mut bas),
                    current: std::mem::take(&mut cur),
                    incoming: std::mem::take(&mut inc),
                });
                id += 1;
                at = At::Common;
            }
            (At::Common, _) => common.push_str(line),
            (At::Current, _) => cur.push(line.to_string()),
            (At::Base, _) => bas.push(line.to_string()),
            (At::Incoming, _) => inc.push(line.to_string()),
        }
    }
    if !common.is_empty() {
        out.push(Segment::Common { text: common });
    }
    out
}

/// `merge-file` terminates a conflict side's last line before its closing marker even when that
/// side's file ends without a newline. A conflict that ends the file gets that line's original
/// (missing) terminator back.
fn restore_missing_final_newline(segs: &mut [Segment], current: &str, incoming: &str, base: &str) {
    let Some(Segment::Conflict { base: b, current: c, incoming: i, .. }) = segs.last_mut() else { return };
    for (lines, text) in [(c, current), (i, incoming), (b, base)] {
        if !text.ends_with('\n')
            && let Some(last) = lines.last_mut()
        {
            // Back to the side's own last line: merge-file added `\n` (`\r\n` in a CRLF file),
            // and a real trailing `\r` is the line's own.
            let tail = text.rsplit('\n').next().unwrap_or_default();
            if last.starts_with(tail) && matches!(&last[tail.len()..], "\n" | "\r\n") {
                *last = tail.to_string();
            }
        }
    }
}

fn line_count(text: &str) -> u32 {
    text.matches('\n').count() as u32 + u32::from(!text.is_empty() && !text.ends_with('\n'))
}

/// Each region's place in one side's full text.
fn pane(segs: &[Segment], current: bool, full: &str) -> Pane {
    use gix::diff::blob::{Algorithm, Diff, InternedInput};
    let mut view = String::new();
    let mut spans = Vec::new();
    let mut line = 0u32;
    for s in segs {
        match s {
            Segment::Common { text } => {
                view.push_str(text);
                line += line_count(text);
            }
            Segment::Conflict { id, current: c, incoming: i, .. } => {
                let lines = if current { c } else { i };
                spans.push((*id, line, lines.len() as u32));
                for l in lines {
                    view.push_str(l);
                }
                line += lines.len() as u32;
            }
        }
    }
    let input = InternedInput::new(view.as_str(), full);
    let diff = Diff::compute(Algorithm::Histogram, &input);
    let total = line as usize;
    let mut map: Vec<Option<u32>> = vec![None; total + 1];
    let (mut i, mut j) = (0u32, 0u32);
    for h in diff.hunks() {
        while i < h.before.start {
            map[i as usize] = Some(j);
            i += 1;
            j += 1;
        }
        i = h.before.end;
        j = h.after.end;
    }
    while (i as usize) < total {
        map[i as usize] = Some(j);
        i += 1;
        j += 1;
    }
    let full_lines = line_count(full);
    let regions = spans
        .into_iter()
        .map(|(id, start, lines)| {
            let at = if lines > 0 { map[start as usize] } else { None };
            let mapped =
                at.or_else(|| map[(start + lines) as usize..].iter().flatten().next().copied()).unwrap_or(full_lines);
            PaneRegion { id, start: mapped + 1, lines }
        })
        .collect();
    Pane { text: full.to_string(), regions }
}

/// The labels: a GitVolt-started op's own target name first, then git's files.
fn labels(
    repo: &gix::Repository,
    state: Option<&crate::in_progress::InProgress>,
    paused_target: Option<String>,
) -> ConflictLabels {
    use crate::in_progress::InProgress;
    let short = |oid: &str| oid.get(..7).unwrap_or(oid).to_string();
    let subject = |oid: &str| {
        crate::oid::resolve(repo, oid)
            .ok()
            .and_then(|id| {
                Some(repo.find_object(id).ok()?.try_into_commit().ok()?.message().ok()?.summary().to_string())
            })
            .unwrap_or_default()
    };
    match state {
        Some(InProgress::Merge { merge_head, message, .. }) => {
            let named = message
                .lines()
                .next()
                .and_then(|l| {
                    l.strip_prefix("Merge branch '").or_else(|| l.strip_prefix("Merge remote-tracking branch '"))
                })
                .and_then(|r| r.split('\'').next())
                .map(str::to_string);
            let current =
                repo.head_name().ok().flatten().map(|n| n.shorten().to_string()).unwrap_or_else(|| "HEAD".into());
            ConflictLabels { current, incoming: paused_target.or(named).unwrap_or_else(|| short(merge_head)) }
        }
        Some(InProgress::Rebase { onto, stopped_at, .. }) => {
            let replayed = stopped_at
                .as_deref()
                .map(|s| format!("{} {}", short(s), subject(s)).trim_end().to_string())
                .unwrap_or_default();
            ConflictLabels { current: paused_target.unwrap_or_else(|| short(onto)), incoming: replayed }
        }
        // A cherry-pick or revert: Current is HEAD's branch, Incoming the commit
        // picked, or for a revert that commit's parent side (git's own marker words).
        Some(InProgress::CherryPick { head, .. } | InProgress::Revert { head, .. }) => {
            let current =
                repo.head_name().ok().flatten().map(|n| n.shorten().to_string()).unwrap_or_else(|| "HEAD".into());
            let named = head.as_deref().map(|h| format!("{} {}", short(h), subject(h)).trim_end().to_string());
            let incoming = match (state, named) {
                (Some(InProgress::Revert { .. }), Some(n)) => format!("parent of {n}"),
                (_, Some(n)) => n,
                (_, None) => "Incoming".into(),
            };
            ConflictLabels { current, incoming }
        }
        _ => ConflictLabels { current: "Current".into(), incoming: "Incoming".into() },
    }
}

pub(crate) fn kind_of(base: bool, current: bool, incoming: bool) -> Option<ConflictKind> {
    Some(match (base, current, incoming) {
        (true, true, true) => ConflictKind::BothModified,
        (false, true, true) => ConflictKind::BothAdded,
        (true, false, true) => ConflictKind::DeletedByUs,
        (true, true, false) => ConflictKind::DeletedByThem,
        (false, true, false) => ConflictKind::AddedByUs,
        (false, false, true) => ConflictKind::AddedByThem,
        (true, false, false) => ConflictKind::BothDeleted,
        (false, false, false) => return None,
    })
}

pub(crate) async fn conflict_file(
    api: &Api,
    repo: u32,
    worktree: &str,
    path: String,
) -> Result<Option<ConflictFilePayload>, GbError> {
    crate::blob::check_relative(&path)?;
    let h = api.handle(repo)?;
    let root = api.worktree_dir(&h, worktree).await?;
    let paused_target = api
        .journal(&root)
        .ok()
        .and_then(|s| s.load().ok())
        .and_then(|j| j.paused().and_then(|e| e.paused.as_ref().map(|p| p.target.clone())));
    let tmp = api.tmp_dir()?;
    let (r, p) = (root.clone(), path.clone());
    let read = blocking(move || {
        let repo = gix::open(&r).map_err(gix_err)?;
        let index = repo.index_or_empty().map_err(gix_err)?;
        let mut stages: [Option<Vec<u8>>; 3] = [None, None, None];
        let mut gitlink = false;
        for e in index.entries().iter().filter(|e| e.path(&index) == p.as_bytes().as_bstr()) {
            let stage = e.stage_raw() as usize;
            if (1..=3).contains(&stage) {
                // A submodule's commit isn't in this repository: present, with no text.
                if e.mode == gix::index::entry::Mode::COMMIT {
                    gitlink = true;
                    stages[stage - 1] = Some(Vec::new());
                } else {
                    stages[stage - 1] = Some(repo.find_object(e.id).map_err(gix_err)?.detach().data);
                }
            }
        }
        let state = crate::in_progress::read(&r)?;
        let labels = labels(&repo, state.as_ref(), paused_target);
        let on_disk = std::fs::read(r.join(&p)).ok();
        let base_hash = on_disk.as_deref().map(|b| worktree_id(repo.object_hash(), b));
        Ok::<_, GbError>((stages, labels, on_disk, base_hash, gitlink))
    })
    .await?;
    let ([base, current, incoming], labels, on_disk, base_hash, gitlink) = read;
    let Some(kind) = kind_of(base.is_some(), current.is_some(), incoming.is_some()) else { return Ok(None) };
    let disk = on_disk.as_deref().map(|b| decode_blob(b, None));
    let (encoding, eol) = disk
        .as_ref()
        .filter(|d| !d.binary)
        .map(|d| (d.encoding.clone(), d.eol))
        .unwrap_or_else(|| ("UTF-8".into(), Eol::Lf));
    let decoded =
        |b: &Option<Vec<u8>>| b.as_deref().map(|b| decode_blob(b, None)).filter(|d| !d.binary).and_then(|d| d.text);
    // A binary base next to text sides can't be merged as text either.
    let base_text = match &base {
        None => Some(String::new()),
        Some(_) => decoded(&base),
    };
    let (false, Some(cur_text), Some(inc_text), Some(base_text)) =
        (gitlink, decoded(&current), decoded(&incoming), base_text)
    else {
        return Ok(Some(ConflictFilePayload {
            path,
            kind,
            text: false,
            segments: Vec::new(),
            current: None,
            incoming: None,
            labels,
            encoding,
            eol,
            base: base_hash,
        }));
    };
    let dir = tempfile::Builder::new().prefix("conflict-").tempdir_in(&tmp)?;
    let (cp, bp, ip) = (dir.path().join("current"), dir.path().join("base"), dir.path().join("incoming"));
    std::fs::write(&cp, cur_text.as_bytes())?;
    std::fs::write(&bp, base_text.as_bytes())?;
    std::fs::write(&ip, inc_text.as_bytes())?;
    let nonce = crate::random::random_hex(8);
    let msize = marker_size(&[&cur_text, &base_text, &inc_text]);
    let size = format!("--marker-size={msize}");
    let (lc, lb, li) = (format!("{nonce}c"), format!("{nonce}b"), format!("{nonce}i"));
    let args: Vec<std::ffi::OsString> =
        ["merge-file", "-q", "--diff3", size.as_str(), "-L", lc.as_str(), "-L", lb.as_str(), "-L", li.as_str()]
            .into_iter()
            .map(Into::into)
            .chain([cp.clone(), bp, ip].map(|p| p.into_os_string()))
            .collect();
    // A positive exit is the number of conflicts; a real failure prints to stderr.
    if let Err(e) = api.cli.run(GitInvocation::new(dir.path(), args)).await
        && e.stderr.as_deref().is_some_and(|s| !s.trim().is_empty())
    {
        return Err(e);
    }
    let merged = std::fs::read_to_string(&cp)?;
    let mut segments = parse_markers(&merged, &nonce, msize);
    restore_missing_final_newline(&mut segments, &cur_text, &inc_text, &base_text);
    let current = Some(pane(&segments, true, &cur_text));
    let incoming = Some(pane(&segments, false, &inc_text));
    Ok(Some(ConflictFilePayload {
        path,
        kind,
        text: true,
        segments,
        current,
        incoming,
        labels,
        encoding,
        eol,
        base: base_hash,
    }))
}

// --- resolving a conflicted file ---

/// How one conflicted file is resolved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
#[ts(export)]
pub enum Resolution {
    /// The merge tool's output, each line with its own terminator, written as
    /// sent. One exception: in a file whose lines all end in CRLF, a bare `\n` becomes `\r\n`
    /// (an `autocrlf` or `eol=crlf` worktree, where the stages, hence the regions, are LF).
    Text {
        text: String,
    },
    /// Stage 2 (git's "ours"): its file checked out and staged, or its submodule commit staged;
    /// removed when that side deleted the path.
    Current,
    /// Stage 3 (git's "theirs"), as `Current`.
    Incoming,
    Delete,
    /// Mark resolved: the file as it is.
    AsIs,
}

pub(crate) struct ResolveIntent {
    pub path: String,
    pub resolution: Resolution,
    /// `conflictFile`'s hash of the worktree file: a `Text` save requires it; for `Current` /
    /// `Incoming`, a file changed since is "Discard your edits?".
    pub base: Option<String>,
    pub confirm_markers: bool,
    /// "Discard your edits to <path>?" answered yes.
    pub confirm_discard: bool,
}

/// One index entry of a conflicted path.
struct Side {
    gitlink: bool,
    oid: String,
}

/// The path's entries at stages 1 (base), 2 (current) and 3 (incoming).
type Stages = [Option<Side>; 3];

fn read_stages(root: &std::path::Path, path: &str) -> Result<Stages, GbError> {
    let repo = gix::open(root).map_err(gix_err)?;
    let index = repo.index_or_empty().map_err(gix_err)?;
    let mut out: Stages = [None, None, None];
    for e in index.entries().iter().filter(|e| e.path(&index) == path.as_bytes().as_bstr()) {
        let stage = e.stage_raw() as usize;
        if (1..=3).contains(&stage) {
            out[stage - 1] = Some(Side { gitlink: e.mode == gix::index::entry::Mode::COMMIT, oid: e.id.to_string() });
        }
    }
    Ok(out)
}

/// git's markers of `size` (7, or the path's `conflict-marker-size`), all three kinds, at line
/// starts: `<<<<<<< label`, `=======`, `>>>>>>> label`.
fn has_markers(text: &str, size: usize) -> bool {
    let is = |c: char, l: &str, labelled: bool| {
        let run = c.to_string().repeat(size);
        l.strip_prefix(run.as_str()).is_some_and(|rest| rest.is_empty() || (labelled && rest.starts_with(' ')))
    };
    let any = |c: char, labelled: bool| text.lines().any(|l| is(c, l, labelled));
    any('<', true) && any('=', false) && any('>', true)
}

/// A user's path for the resolve commands: never a glob (`[id].tsx` is one file).
fn literal(inv: GitInvocation) -> GitInvocation {
    inv.env("GIT_LITERAL_PATHSPECS", "1")
}

/// The worktree file's text, decoded with its `working-tree-encoding` (`None`: no file, or not
/// text), and its marker size.
async fn disk_text(cx: &WriteCx<'_>, path: &str) -> Result<(Option<String>, usize), GbError> {
    let file = crate::blob::safe_join(cx.root, path)?;
    if !std::fs::symlink_metadata(&file).is_ok_and(|m| m.file_type().is_file()) {
        return Ok((None, 7));
    }
    let bytes = std::fs::read(&file)?;
    let declared = crate::blob::working_tree_encoding(&cx.api.cli, cx.root, path).await?;
    let out =
        cx.api.cli.run(GitInvocation::new(cx.root, ["check-attr", "-z", "conflict-marker-size", "--", path])).await?;
    let size = crate::blob::parse_check_attr(&out.stdout)
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|n| *n > 0)
        .unwrap_or(7);
    let d = decode_blob(&bytes, declared.as_deref());
    Ok((d.text.filter(|_| !d.binary), size))
}

/// The labels git wrote on the file's markers (`<<<<<<< HEAD`, `||||||| base`, `>>>>>>> x`),
/// the first of each, and whether it has base (diff3) markers.
fn disk_labels(text: &str, size: usize) -> (String, String, Option<String>) {
    let label = |c: char| {
        let open = format!("{} ", c.to_string().repeat(size));
        text.lines().find_map(|l| l.strip_prefix(open.as_str()).map(str::to_string))
    };
    (label('<').unwrap_or_default(), label('>').unwrap_or_default(), label('|'))
}

/// A blob's bytes look binary to git (a NUL in its first 8000 bytes, `buffer_is_binary`).
fn git_binary(bytes: &[u8]) -> bool {
    bytes[..bytes.len().min(8000)].contains(&0)
}

/// The blob id of the file git left in the worktree for this conflict, in the index's (clean)
/// form; `None` when it can't be told exactly (a submodule side, a merge-file failure).
/// - One side present (modify/delete, a rename's halves): that side's file.
/// - A binary side: git keeps the current side's file.
/// - Both text: `git merge-file` over the raw stages (an empty base for add/add), with the
///   labels read off the file's own markers, its marker size and the configured style.
async fn git_conflicted_id(
    cx: &WriteCx<'_>,
    stages: &Stages,
    text: Option<&str>,
    size: usize,
) -> Result<Option<String>, GbError> {
    if stages.iter().flatten().any(|s| s.gitlink) {
        return Ok(None);
    }
    let (cur, inc) = match (&stages[1], &stages[2]) {
        (Some(c), Some(i)) => (c.oid.clone(), i.oid.clone()),
        (Some(one), None) | (None, Some(one)) => return Ok(Some(one.oid.clone())),
        (None, None) => return Ok(None),
    };
    let base = stages[0].as_ref().map(|s| s.oid.clone());
    let root = cx.root.to_path_buf();
    let (cur_id, inc_id) = (cur.clone(), inc.clone());
    let (blobs, style) = blocking(move || {
        let repo = gix::open(&root).map_err(gix_err)?;
        let read = |oid: &str| -> Result<Vec<u8>, GbError> {
            let id =
                gix::ObjectId::from_hex(oid.as_bytes()).map_err(|e| GbError::new(GbErrorKind::Other, e.to_string()))?;
            Ok(repo.find_object(id).map_err(gix_err)?.detach().data)
        };
        let base = base.as_deref().map(read).transpose()?.unwrap_or_default();
        let style = repo.config_snapshot().string("merge.conflictStyle").map(|s| s.to_string());
        Ok::<_, GbError>(([read(&cur_id)?, base, read(&inc_id)?], style))
    })
    .await?;
    if blobs.iter().any(|b| git_binary(b)) {
        return Ok(Some(cur));
    }
    let (lc, li, lb) = text.map(|t| disk_labels(t, size)).unwrap_or_default();
    let diff3 = lb.is_some();
    let dir = tempfile::Builder::new().prefix("conflict-").tempdir_in(&cx.tmp)?;
    let names = ["current", "base", "incoming"].map(|n| dir.path().join(n));
    for (p, b) in names.iter().zip(&blobs) {
        std::fs::write(p, b)?;
    }
    let mut args: Vec<std::ffi::OsString> =
        vec!["merge-file".into(), "-q".into(), format!("--marker-size={size}").into()];
    if diff3 {
        args.push(if style.as_deref() == Some("zdiff3") { "--zdiff3" } else { "--diff3" }.into());
    }
    for l in [lc, lb.unwrap_or_default(), li] {
        args.extend(["-L".into(), l.into()]);
    }
    args.extend(names.iter().map(|p| p.clone().into_os_string()));
    // A positive exit is the number of conflicts; a real failure prints to stderr.
    if let Err(e) = cx.api.cli.run(GitInvocation::new(dir.path(), args)).await
        && e.stderr.as_deref().is_some_and(|s| !s.trim().is_empty())
    {
        return Ok(None);
    }
    Ok(Some(worktree_id(cx.h.object_hash(), &std::fs::read(&names[0])?)))
}

/// Whether taking a side or deleting would throw away the user's own edits:
/// the file isn't byte for byte what git left (compared in the index's form, so `autocrlf` and
/// `working-tree-encoding` don't count), or that can't be told, or it changed since the caller
/// read it (`base`, the merge tool's). No file: nothing to lose.
async fn hand_edited(cx: &WriteCx<'_>, path: &str, stages: &Stages, base: Option<&str>) -> Result<bool, GbError> {
    let file = crate::blob::safe_join(cx.root, path)?;
    if !std::fs::symlink_metadata(&file).is_ok_and(|m| m.file_type().is_file()) {
        return Ok(false);
    }
    let bytes = std::fs::read(&file)?;
    if base.is_some_and(|b| b != worktree_id(cx.h.object_hash(), &bytes)) {
        return Ok(true);
    }
    let (text, size) = disk_text(cx, path).await?;
    let Some(expected) = git_conflicted_id(cx, stages, text.as_deref(), size).await? else { return Ok(true) };
    // The file as git would store it (its clean filters).
    let args: Vec<std::ffi::OsString> =
        vec!["hash-object".into(), format!("--path={path}").into(), "--".into(), file.into_os_string()];
    let out = cx.api.cli.run(GitInvocation::new(cx.root, args)).await?;
    Ok(String::from_utf8_lossy(&out.stdout).trim() != expected)
}

/// The merge tool's save (the rules of `WriteWorktreeFile`): a regular, writable, text file, only
/// over the bytes `conflictFile` hashed (`Stale` otherwise), in the file's encoding and BOM,
/// atomically. Lines as `Resolution::Text` says.
async fn write_text(cx: &WriteCx<'_>, path: &str, text: &str, base: Option<&str>) -> Result<(), GbError> {
    use crate::write::files::{encode, write_atomic};
    let file = crate::blob::safe_join(cx.root, path)?;
    let changed = || GbError::stale(format!("{path} changed on disk"));
    let meta = std::fs::symlink_metadata(&file).map_err(|_| changed())?;
    if !meta.file_type().is_file() {
        return Err(GbError::new(
            GbErrorKind::InvalidInput,
            format!("{path} isn't a regular file: resolve it in your editor"),
        ));
    }
    if crate::platform::fs::mode(&meta) & 0o200 == 0 {
        return Err(GbError::new(GbErrorKind::InvalidInput, format!("{path} is read-only: make it writable first")));
    }
    let bytes = std::fs::read(&file)?;
    if base != Some(worktree_id(cx.h.object_hash(), &bytes).as_str()) {
        return Err(changed());
    }
    let declared = crate::blob::working_tree_encoding(&cx.api.cli, cx.root, path).await?;
    let loaded = decode_blob(&bytes, declared.as_deref());
    if loaded.binary {
        return Err(GbError::new(GbErrorKind::InvalidInput, format!("{path} is binary: resolve it in your editor")));
    }
    let bom = encoding_rs::Encoding::for_bom(&bytes).is_some();
    let eol = if loaded.eol == Eol::Crlf { Eol::Crlf } else { Eol::None };
    write_atomic(&file, &encode(text, &loaded.encoding, eol, bom)?)
}

/// A checkout or a removal where a repository stands would delete it, `.git` and all.
fn refuse_repo_in_the_way(root: &std::path::Path, path: &str) -> Result<(), GbError> {
    if crate::write::precheck::repo_at(root, path) {
        return Err(GbError::new(
            GbErrorKind::InvalidInput,
            format!("{path} is a repository in the way: move it first"),
        ));
    }
    Ok(())
}

/// A submodule side taken while the submodule is checked out at another commit: a
/// stage-all would stage that commit back. The UI warns; GitVolt never moves the submodule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SubmoduleBehind {
    pub path: String,
    /// The submodule's checked-out commit.
    pub head: String,
    /// The commit staged for it.
    pub taken: String,
}

/// The checked-out commit of the submodule at `path`; `None` when it isn't checked out.
fn submodule_head(root: &std::path::Path, path: &str) -> Option<String> {
    let dir = crate::blob::safe_join(root, path).ok()?;
    if !dir.join(".git").exists() {
        return None;
    }
    Some(gix::open(&dir).ok()?.head_id().ok()?.to_string())
}

impl WriteIntent for ResolveIntent {
    /// `Some` only after a submodule side was taken (`SubmoduleBehind`).
    type Outcome = Option<SubmoduleBehind>;
    fn kind(&self) -> OpKind {
        OpKind::Resolve
    }
    fn label(&self) -> String {
        format!("resolve {}", self.path)
    }
    fn class(&self) -> WriteClass {
        WriteClass::Immediate
    }
    /// Not journaled: the merge's Abort undoes it.
    fn undo(&self) -> Option<UndoKind> {
        None
    }
    fn allowed_in_progress(&self) -> bool {
        true
    }
    /// A resolution is a staging undo step, recorded by `run` itself.
    fn staging(&self) -> Staging {
        Staging::Own
    }
    async fn run(&self, cx: &mut WriteCx<'_>) -> Result<Option<SubmoduleBehind>, GbError> {
        let p = self.path.as_str();
        // Under the lock: a double send, or a row resolved elsewhere, must not act again (a
        // second Take current would `git rm` the resolved file).
        let (r, path) = (cx.root.to_path_buf(), p.to_string());
        let stages = blocking(move || read_stages(&r, &path)).await?;
        if stages.iter().all(Option::is_none) {
            return Err(GbError::stale(format!("{p} isn't conflicted anymore")));
        }
        // The staging undo step: the path's stages and file, kept before anything changes. Best
        // effort: a file that can't be kept (unreadable, say) is still resolved, just not undoable.
        let before = resolve_step::capture(cx, p)
            .await
            .inspect_err(|e| tracing::warn!(target: "gitvolt_core::write", "resolve {p}: not undoable: {e}"));
        let behind = self.act(cx, &stages).await?;
        let after = if before.is_ok() {
            resolve_step::capture(cx, p)
                .await
                .inspect_err(|e| tracing::warn!(target: "gitvolt_core::write", "resolve {p}: not undoable: {e}"))
                .ok()
        } else {
            None
        };
        match (before.ok(), after) {
            (Some(before), Some(after)) => {
                crate::journal::staging::record_resolve(cx, self.undo_label(), p, before, after)
            }
            _ => cx.api.staging.with(cx.root, |l| l.redo.clear()),
        }
        Ok(behind)
    }
}

impl ResolveIntent {
    /// The staging undo log's label: "resolve a.txt with incoming", "mark a.txt resolved".
    fn undo_label(&self) -> String {
        let p = &self.path;
        match self.resolution {
            Resolution::Text { .. } => format!("resolve {p}"),
            Resolution::Current => format!("resolve {p} with current"),
            Resolution::Incoming => format!("resolve {p} with incoming"),
            Resolution::Delete => format!("resolve {p} by deleting it"),
            Resolution::AsIs => format!("mark {p} resolved"),
        }
    }

    async fn act(&self, cx: &mut WriteCx<'_>, stages: &Stages) -> Result<Option<SubmoduleBehind>, GbError> {
        let p = self.path.as_str();
        let mut behind = None;
        let root = cx.root;
        // A submodule's conflict is resolved in the index alone: its files are never touched.
        let gitlink = stages.iter().flatten().any(|s| s.gitlink);
        let add = |cx: &WriteCx<'_>| literal(cx.git(["add", "--", p]));
        let rm = |cx: &WriteCx<'_>| literal(cx.git(["rm", "-q", "--", p]));
        // Out of the index only (every stage); the submodule's folder stays as it is.
        let unlink = |cx: &WriteCx<'_>| literal(cx.git(["update-index", "--force-remove", "--", p]));
        match &self.resolution {
            Resolution::Text { text } => {
                write_text(cx, p, text, self.base.as_deref()).await?;
                cx.touch(ChangeKind::Worktree);
                let inv = add(cx);
                cx.run_git(inv).await?;
            }
            Resolution::Current | Resolution::Incoming => {
                let (stage, flag) =
                    if self.resolution == Resolution::Current { (2, "--ours") } else { (3, "--theirs") };
                match &stages[stage - 1] {
                    // The side's commit, staged as is (initialized or not).
                    Some(side) if side.gitlink => {
                        let inv = literal(cx.git(["update-index", "--cacheinfo", "160000", side.oid.as_str(), p]));
                        cx.run_git(inv).await?;
                        let (r, path) = (root.to_path_buf(), p.to_string());
                        if let Some(head) = blocking(move || Ok::<_, GbError>(submodule_head(&r, &path))).await?
                            && head != side.oid
                        {
                            behind = Some(SubmoduleBehind { path: p.to_string(), head, taken: side.oid.clone() });
                        }
                    }
                    None if gitlink => {
                        let inv = unlink(cx);
                        cx.run_git(inv).await?;
                    }
                    side => {
                        refuse_repo_in_the_way(root, p)?;
                        self.ask_before_discarding(cx, stages).await?;
                        if side.is_some() {
                            let inv = literal(cx.git(["checkout", flag, "--", p]));
                            cx.run_git(inv).await?;
                            let inv = add(cx);
                            cx.run_git(inv).await?;
                        } else {
                            // That side deleted the file.
                            let inv = rm(cx);
                            cx.run_git(inv).await?;
                        }
                    }
                }
            }
            Resolution::Delete => {
                let inv = if gitlink {
                    unlink(cx)
                } else {
                    refuse_repo_in_the_way(root, p)?;
                    // A Delete loses hand edits as surely as a Take.
                    self.ask_before_discarding(cx, stages).await?;
                    rm(cx)
                };
                cx.run_git(inv).await?;
            }
            Resolution::AsIs => {
                let (text, size) = disk_text(cx, p).await?;
                if !self.confirm_markers && text.is_some_and(|t| has_markers(&t, size)) {
                    return Err(GbError::new(GbErrorKind::Conflict, format!("{p} still has conflict markers"))
                        .with_detail(ErrorDetail::MarkersRemain { path: p.into() }));
                }
                let inv = add(cx);
                cx.run_git(inv).await?;
            }
        }
        cx.touch(ChangeKind::Index);
        cx.touch(ChangeKind::Worktree);
        Ok(behind)
    }

    /// "Discard your edits to <path>?" unless answered yes already.
    async fn ask_before_discarding(&self, cx: &WriteCx<'_>, stages: &Stages) -> Result<(), GbError> {
        let p = self.path.as_str();
        if !self.confirm_discard && hand_edited(cx, p, stages, self.base.as_deref()).await? {
            return Err(GbError::new(GbErrorKind::Conflict, format!("Discard your edits to {p}?"))
                .with_detail(ErrorDetail::DiscardEdits { path: p.into() }));
        }
        Ok(())
    }
}

/// Mark resolved on several files at once (a folder's in the Conflicted section): each as it is,
/// as `Resolution::AsIs` does one. The markers are checked across them all before anything is
/// staged, so one question covers the lot, and they're one staging undo step ("mark gen/
/// resolved (2 files)"): one Undo puts them all back.
pub(crate) struct MarkResolvedIntent {
    pub paths: Vec<String>,
    pub confirm_markers: bool,
}

impl MarkResolvedIntent {
    /// The staging undo step's label: "mark a.txt resolved", "mark gen/ resolved (2 files)" (their
    /// common folder), "mark 3 files resolved".
    fn undo_label(&self, paths: &[String]) -> String {
        if let [p] = paths {
            return format!("mark {p} resolved");
        }
        let dir = |p: &str| p.rsplit_once('/').map_or(String::new(), |(d, _)| format!("{d}/"));
        let mut common = dir(&paths[0]);
        for p in &paths[1..] {
            while !p.starts_with(&common) {
                common = dir(common.trim_end_matches('/'));
            }
        }
        if common.is_empty() {
            format!("mark {} files resolved", paths.len())
        } else {
            format!("mark {common} resolved ({} files)", paths.len())
        }
    }
}

impl WriteIntent for MarkResolvedIntent {
    type Outcome = ();
    fn kind(&self) -> OpKind {
        OpKind::Resolve
    }
    fn label(&self) -> String {
        match self.paths.as_slice() {
            [p] => format!("resolve {p}"),
            ps => format!("resolve {} files", ps.len()),
        }
    }
    fn class(&self) -> WriteClass {
        WriteClass::Immediate
    }
    /// Not journaled, as `ResolveIntent`: the merge's Abort undoes it.
    fn undo(&self) -> Option<UndoKind> {
        None
    }
    fn allowed_in_progress(&self) -> bool {
        true
    }
    fn staging(&self) -> Staging {
        Staging::Own
    }
    async fn run(&self, cx: &mut WriteCx<'_>) -> Result<(), GbError> {
        // Under the lock: the paths still conflicted (one resolved since the menu opened is left).
        let mut paths = Vec::new();
        for p in &self.paths {
            let (r, path) = (cx.root.to_path_buf(), p.clone());
            if blocking(move || read_stages(&r, &path)).await?.iter().any(Option::is_some) {
                paths.push(p.clone());
            }
        }
        if paths.is_empty() {
            return Err(GbError::stale(match self.paths.as_slice() {
                [p] => format!("{p} isn't conflicted anymore"),
                _ => "These files aren't conflicted anymore".to_string(),
            }));
        }
        if !self.confirm_markers {
            let mut marked = Vec::new();
            for p in &paths {
                let (text, size) = disk_text(cx, p).await?;
                if text.is_some_and(|t| has_markers(&t, size)) {
                    marked.push(p.clone());
                }
            }
            if !marked.is_empty() {
                let n = marked.len();
                let what = if n == 1 { format!("{} still has", marked[0]) } else { format!("{n} files still have") };
                return Err(GbError::new(GbErrorKind::Conflict, format!("{what} conflict markers"))
                    .with_detail(ErrorDetail::MarkersRemainIn { paths: marked }));
            }
        }
        // The staging undo steps: each path's stages and file, kept before anything changes (best
        // effort, as `ResolveIntent::run`).
        let mut before = Vec::new();
        for p in &paths {
            before.push(
                resolve_step::capture(cx, p)
                    .await
                    .inspect_err(|e| tracing::warn!(target: "gitvolt_core::write", "resolve {p}: not undoable: {e}"))
                    .ok(),
            );
        }
        let inv = literal(cx.git(["add", "--pathspec-from-file=-", "--pathspec-file-nul"]))
            .stdin(crate::write::stage::nul_list(&paths));
        cx.run_git(inv).await?;
        cx.touch(ChangeKind::Index);
        cx.touch(ChangeKind::Worktree);
        // One undo step for them all; a path that couldn't be kept is resolved, just not in it.
        let mut steps = Vec::new();
        for (p, before) in paths.iter().zip(before) {
            let Some(before) = before else { continue };
            if let Ok(after) = resolve_step::capture(cx, p)
                .await
                .inspect_err(|e| tracing::warn!(target: "gitvolt_core::write", "resolve {p}: not undoable: {e}"))
            {
                steps.push(crate::journal::staging::ResolvedPath { path: p.clone(), before, after });
            }
        }
        crate::journal::staging::record_resolves(cx, self.undo_label(&paths), steps);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
