//! A commit's or worktree's changed files and the rows they list as: by path, or as a folder tree.

use crate::theme;
use gpui::*;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};

/// A changed file of a commit or a worktree.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FileChange {
    pub(crate) path: SharedString,
    pub(crate) old_path: Option<String>,
    pub(crate) status: char,
    pub(crate) additions: Option<u32>,
    pub(crate) deletions: Option<u32>,
    pub(crate) old: Value,
    pub(crate) new: Value,
    pub(crate) origin: Origin,
    /// An unmerged WIP path's conflict kind.
    pub(crate) conflict: Option<String>,
    /// A submodule row's label, in place of its line counts: "submodule", or what's changed in it (web:
    /// `submoduleStateText`).
    pub(crate) submodule: Option<SharedString>,
}

/// The list a file came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Origin {
    Commit { id: String },
    Wip { worktree: String, staged: bool },
}

impl FileChange {
    /// A submodule's own changes are discarded inside it.
    pub(crate) fn is_submodule(&self) -> bool {
        self.old["kind"] == "submodule" || self.new["kind"] == "submodule"
    }
}

pub(crate) fn file_changes(v: &Value, origin: &Origin) -> Vec<FileChange> {
    v["files"]
        .as_array()
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .map(|f| FileChange {
            path: f["path"].as_str().unwrap_or_default().to_string().into(),
            old_path: f["oldPath"].as_str().map(str::to_string),
            status: f["status"].as_str().and_then(|s| s.chars().next()).unwrap_or('M'),
            additions: f["additions"].as_u64().map(|n| n as u32),
            deletions: f["deletions"].as_u64().map(|n| n as u32),
            old: f["old"].clone(),
            new: f["new"].clone(),
            origin: origin.clone(),
            conflict: f["conflict"].as_str().map(str::to_string),
            submodule: (f["submodule"] == true).then(|| submodule_state_text(&f["submoduleState"]).into()),
        })
        .collect()
}

/// "submodule", and in a WIP list what's changed in `git status`'s words: new commits, which the row stages, before
/// edits inside it (web: `submoduleStateText`).
fn submodule_state_text(s: &Value) -> String {
    if !s.is_object() {
        return "submodule".into();
    }
    if s["uninitialized"] == true {
        return "submodule: not initialised".into();
    }
    if s["newCommits"] == true {
        return "submodule: new commits".into();
    }
    let inside: Vec<&str> = [("modifiedContent", "modified content"), ("untrackedContent", "untracked content")]
        .into_iter()
        .filter(|(k, _)| s[*k] == true)
        .map(|(_, t)| t)
        .collect();
    if inside.is_empty() { "submodule".into() } else { format!("submodule: {}", inside.join(", ")) }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ListMode {
    Path,
    Tree,
}

/// A row of the file list.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ListRow {
    /// `key`: what its collapsed state and the cursor go by, `path` but for a WIP section's own.
    /// `counts`: its changes by kind, while it's collapsed; `lines`: their lines added and deleted, binaries left out
    /// (web: `buildRows`).
    Folder {
        key: SharedString,
        path: SharedString,
        name: SharedString,
        depth: u8,
        collapsed: bool,
        counts: Option<StatusCounts>,
        lines: Option<(u32, u32)>,
    },
    File {
        index: usize,
        name: SharedString,
        dir: SharedString,
        depth: u8,
    },
}

/// Changes by kind, in the header's order: modified, added, deleted, renamed, conflicted (web: `countByStatus`).
pub(crate) type StatusCounts = [u32; 5];

pub(crate) fn count_by_status<'a>(files: impl IntoIterator<Item = &'a FileChange>) -> StatusCounts {
    let mut c = [0; 5];
    for f in files.into_iter().filter(|f| f.status != UNCHANGED) {
        c[match f.status {
            'A' | 'C' => 1,
            'D' => 2,
            'R' => 3,
            'U' | 'X' => 4,
            _ => 0,
        }] += 1;
    }
    c
}

/// A folder's changed files, however deep (the unchanged ones of View all files don't count).
fn subtree_changes<'a>(node: &Node, files: &'a [FileChange], out: &mut Vec<&'a FileChange>) {
    out.extend(node.files.iter().map(|&i| &files[i]).filter(|f| f.status != UNCHANGED));
    for child in node.folders.values() {
        subtree_changes(child, files, out);
    }
}

#[derive(Default)]
struct Node {
    folders: BTreeMap<String, Node>,
    files: Vec<usize>,
}

#[allow(clippy::too_many_arguments)]
fn add_rows(
    node: &Node,
    prefix: &str,
    depth: u8,
    files: &[FileChange],
    collapsed: &HashSet<String>,
    scope: &str,
    offset: usize,
    out: &mut Vec<ListRow>,
) {
    for (name, child) in &node.folders {
        // A folder whose only child is a folder merges into one row (`a/b/c`), as the web's file tree does.
        let (mut name, mut child) = (name.clone(), child);
        while child.files.is_empty() && child.folders.len() == 1 {
            let (next, grand) = child.folders.iter().next().expect("len is 1");
            name = format!("{name}/{next}");
            child = grand;
        }
        let path = if prefix.is_empty() { name.clone() } else { format!("{prefix}/{name}") };
        let key = folder_key(scope, &path);
        let closed = collapsed.contains(&key);
        let mut changes = Vec::new();
        subtree_changes(child, files, &mut changes);
        let lines = changes
            .iter()
            .filter_map(|c| Some((c.additions?, c.deletions.unwrap_or(0))))
            .reduce(|a, b| (a.0 + b.0, a.1 + b.1));
        out.push(ListRow::Folder {
            key: key.into(),
            path: path.clone().into(),
            name: name.into(),
            depth,
            collapsed: closed,
            counts: closed.then(|| count_by_status(changes)),
            lines,
        });
        if !closed {
            add_rows(child, &path, depth.saturating_add(1), files, collapsed, scope, offset, out);
        }
    }
    for &index in &node.files {
        let name = files[index].path.rsplit('/').next().unwrap_or_default().to_string();
        out.push(ListRow::File { index: index + offset, name: name.into(), dir: SharedString::default(), depth });
    }
}

/// A folder's key: two WIP sections can both have a `src`, each with its own collapsed state.
fn folder_key(scope: &str, path: &str) -> String {
    if scope.is_empty() { path.to_string() } else { format!("{scope}\0{path}") }
}

/// What a folder's key says of its path.
pub(super) fn folder_path(key: &str) -> &str {
    key.rsplit('\0').next().unwrap_or(key)
}

pub(super) fn list_rows(files: &[FileChange], mode: ListMode, collapsed: &HashSet<String>) -> Vec<ListRow> {
    list_rows_in(files, mode, collapsed, "", 0)
}

/// The rows of `files`; their indexes count from `offset`, in the whole list a section is part of.
pub(crate) fn list_rows_in(
    files: &[FileChange],
    mode: ListMode,
    collapsed: &HashSet<String>,
    scope: &str,
    offset: usize,
) -> Vec<ListRow> {
    if mode == ListMode::Path {
        return files
            .iter()
            .enumerate()
            .map(|(index, f)| {
                let (dir, name) = f.path.rsplit_once('/').unwrap_or(("", &f.path));
                ListRow::File {
                    index: index + offset,
                    name: name.to_string().into(),
                    dir: dir.to_string().into(),
                    depth: 0,
                }
            })
            .collect();
    }
    let mut root = Node::default();
    for (i, f) in files.iter().enumerate() {
        let mut parts: Vec<&str> = f.path.split('/').collect();
        parts.pop();
        let mut node = &mut root;
        for p in parts {
            node = node.folders.entry(p.to_string()).or_default();
        }
        node.files.push(i);
    }
    let mut out = Vec::new();
    add_rows(&root, "", 0, files, collapsed, scope, offset, &mut out);
    out
}

pub(crate) fn all_folders(files: &[FileChange]) -> HashSet<String> {
    list_rows(files, ListMode::Tree, &HashSet::new())
        .into_iter()
        .filter_map(|r| match r {
            ListRow::Folder { key, .. } => Some(key.to_string()),
            ListRow::File { .. } => None,
        })
        .collect()
}

pub(crate) fn status_icon(status: char) -> (&'static str, Hsla) {
    match status {
        'A' | 'C' => ("status-added", theme::status_added()),
        'D' => ("status-deleted", theme::status_deleted()),
        'R' => ("status-renamed", theme::blue()),
        'U' | 'X' => ("status-conflicted", theme::status_conflicted()),
        _ => ("status-modified", theme::status_modified()),
    }
}

/// A file only "View all files" lists: it has nothing to diff against.
pub(crate) const UNCHANGED: char = ' ';

const STATUS_ORDER: &str = "AMTRCDUX";

/// An unchanged file of commit `id`, as File View opens it.
fn unchanged_file(path: &str, id: &str) -> FileChange {
    FileChange {
        path: path.to_string().into(),
        old_path: None,
        status: UNCHANGED,
        additions: None,
        deletions: None,
        old: serde_json::json!({ "kind": "absent" }),
        new: serde_json::json!({ "kind": "atCommit", "commit": id }),
        conflict: None,
        submodule: None,
        origin: Origin::Commit { id: id.to_string() },
    }
}

/// A file as it is at a commit, opened by name (the palette's `/`).
pub(crate) fn file_at_commit(path: &str, id: &str) -> FileChange {
    unchanged_file(path, id)
}

/// A file of the working tree, opened by name (a pasted path).
pub(crate) fn file_in_worktree(path: &str, worktree: &str) -> FileChange {
    FileChange {
        path: path.to_string().into(),
        old_path: None,
        status: UNCHANGED,
        additions: None,
        deletions: None,
        old: serde_json::json!({ "kind": "absent" }),
        new: serde_json::json!({ "kind": "worktree", "worktree": worktree }),
        conflict: None,
        submodule: None,
        origin: Origin::Wip { worktree: worktree.to_string(), staged: false },
    }
}

/// What's listed: the changed files and, with `tree`, the others; narrowed by `query` (lower case).
/// Path mode can sort by status, then path, the unchanged last.
pub(super) fn listed_files(
    changed: &[FileChange],
    tree: Option<(&[String], &str)>,
    query: &str,
    by_status: bool,
) -> Vec<FileChange> {
    let mut all: Vec<FileChange> = changed.to_vec();
    if let Some((paths, id)) = tree {
        all.extend(
            paths
                .iter()
                .filter(|p| !changed.iter().any(|c| c.path.as_ref() == p.as_str()))
                .map(|p| unchanged_file(p, id)),
        );
    }
    if !query.is_empty() {
        all.retain(|f| f.path.to_lowercase().contains(query));
    }
    let rank = |f: &FileChange| if by_status { STATUS_ORDER.find(f.status).unwrap_or(STATUS_ORDER.len()) } else { 0 };
    if tree.is_some() || by_status {
        all.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| a.path.cmp(&b.path)));
    }
    all
}

/// A rename's path in the diff's header (`renameParts`): the folders both paths share, the old path after them, and the new
/// one's folders and name, `[common, old, new_dir, new_name]`.
pub(crate) fn rename_parts(old: &str, new: &str) -> [String; 4] {
    let (a, b): (Vec<&str>, Vec<&str>) = (old.split('/').collect(), new.split('/').collect());
    let mut n = 0;
    while n + 1 < a.len() && n + 1 < b.len() && a[n] == b[n] {
        n += 1;
    }
    let dirs = |s: &[&str]| s.iter().map(|d| format!("{d}/")).collect::<String>();
    let rest = &b[n..];
    let (name, new_dir) = rest.split_last().map_or(("", &[][..]), |(l, r)| (*l, r));
    [dirs(&a[..n]), a[n..].join("/"), dirs(new_dir), name.to_string()]
}

/// A path of a rename as `[the prefix both share, what changed, the suffix both share]` (`renameHighlight`): by
/// character, so the change can be a folder in the middle or part of a name, each cut widened to whole words, so
/// `Dspn_3uo.js` → `DYuKwOSt.js` marks `Dspn_3uo` and `DYuKwOSt`, never `spn_3uo`.
pub(crate) fn rename_highlight(old: &str, new: &str) -> ([String; 3], [String; 3]) {
    let (a, b): (Vec<char>, Vec<char>) = (old.chars().collect(), new.chars().collect());
    let min = a.len().min(b.len());
    let mut pre = 0;
    while pre < min && a[pre] == b[pre] {
        pre += 1;
    }
    let mut suf = 0;
    while pre + suf < min && a[a.len() - 1 - suf] == b[b.len() - 1 - suf] {
        suf += 1;
    }
    let splits = |s: &[char], i: usize| i > 0 && i < s.len() && s[i - 1].is_alphanumeric() && s[i].is_alphanumeric();
    // Both paths share the cuts, so one that splits a word in either moves for both.
    while pre > 0 && (splits(&a, pre) || splits(&b, pre)) {
        pre -= 1;
    }
    while suf > 0 && (splits(&a, a.len() - suf) || splits(&b, b.len() - suf)) {
        suf -= 1;
    }
    let parts = |p: &[char]| {
        [p[..pre].iter().collect(), p[pre..p.len() - suf].iter().collect(), p[p.len() - suf..].iter().collect()]
    };
    (parts(&a), parts(&b))
}

/// An image's format by its extension, as people name it.
fn image_format(path: &str) -> Option<&'static str> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let dot = name.rfind('.').filter(|d| *d > 0)?;
    Some(match name[dot + 1..].to_lowercase().as_str() {
        "png" => "PNG",
        "jpg" | "jpeg" => "JPEG",
        "gif" => "GIF",
        "webp" => "WebP",
        "avif" => "AVIF",
        "bmp" => "BMP",
        "ico" => "ICO",
        "svg" => "SVG",
        _ => return None,
    })
}

/// An image converted to another format (`PNG → WebP`), a rename the core pairs from a deleted and an added image.
pub(crate) fn format_change(old: &str, new: &str) -> Option<String> {
    let (from, to) = (image_format(old)?, image_format(new)?);
    (from != to).then(|| format!("{from} → {to}"))
}
