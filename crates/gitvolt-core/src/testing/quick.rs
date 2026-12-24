//! The steps most fixtures are made of (`rev-parse`, `config`, `add`, `commit`, `switch`, `branch`, `remote add`, a
//! `push` to the bare repository beside), done in this process with gix: a git process costs 10 to 60 ms on Windows
//! and a test runs dozens, for steps whose own behaviour is seldom what it checks.
//!
//! `run` answers only what it does exactly as git would, down to the ids, the reflogs and the config's bytes (the
//! tests below compare the two). Anything else, or anything unusual in the repository (an operation in progress, an
//! unmerged or sparse index, attributes, ignore rules, line-ending or filter config), is `None`: git does it, and a
//! step git refuses is always refused by git itself.
//!
//! `GITVOLT_TEST_REAL_GIT=1` leaves every step to git.

use gix::ObjectId;
use gix::bstr::{BStr, ByteSlice};
use gix::index::entry::{Flags, Mode, Stage, Stat};
use gix::refs::transaction::{PreviousValue, RefEdit};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const NAME: &str = "Ada Lovelace";
const EMAIL: &str = "ada@example.com";

/// What `git <args>` prints in `dir` at `time`, when it can be done here. A step given up halfway has at most
/// written objects or staged what git will stage again.
pub(super) fn run(dir: &Path, args: &[&str], time: i64) -> Option<String> {
    static REAL_GIT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *REAL_GIT.get_or_init(|| std::env::var_os("GITVOLT_TEST_REAL_GIT").is_some_and(|v| v != "0")) {
        return None;
    }
    match args {
        ["rev-parse", rev] => rev_parse(dir, rev),
        ["config", key, value] | ["config", "--local", key, value] => config(dir, key, value),
        ["add", "-A" | "."] => add_all(dir),
        ["add", "--", paths @ ..] | ["add", paths @ ..] if !paths.is_empty() => add(dir, paths),
        ["commit", args @ ..] => commit(dir, args, time),
        ["switch", "-q", "-c", name] => switch_new(dir, name, time),
        ["switch", "-q", name] => switch(dir, name, time),
        ["remote", "add", name, url] => remote_add(dir, name, url),
        ["push", "-q", "-u", "origin", name] => push(dir, name, true, time),
        ["push", "-q", "origin", name] => push(dir, name, false, time),
        ["branch", name] | ["branch", "-q", name] => branch(dir, name, time),
        _ => None,
    }
}

/// The repository whose worktree is `dir` (not one above it), read with its own config alone, as the isolated
/// environment leaves it.
fn open(dir: &Path) -> Option<gix::Repository> {
    let repo = gix::open_opts(dir, gix::open::Options::isolated().with_trust(gix::sec::Trust::Full)).ok()?;
    (repo.workdir() == Some(dir) && !has(&repo, "extensions.refStorage")).then_some(repo)
}

fn has(repo: &gix::Repository, key: &str) -> bool {
    repo.config_snapshot().string(key).is_some()
}

fn rev_parse(dir: &Path, rev: &str) -> Option<String> {
    let plain = !rev.is_empty()
        && !rev.starts_with(['-', '^'])
        && !rev.contains("..")
        && !rev.contains([':', '@', ' ', '*', '?', '[', '\\']);
    if !plain {
        return None;
    }
    Some(open(dir)?.rev_parse_single(rev).ok()?.to_string())
}

fn config(dir: &Path, key: &str, value: &str) -> Option<String> {
    if key.starts_with('-') || value.contains(['\n', '\r', '\t', '\x08']) {
        return None;
    }
    let (section, name) = (key.split_once('.')?.0, key.rsplit_once('.')?.1);
    let subsection = key.get(section.len() + 1..key.len() - name.len() - 1).filter(|s| !s.is_empty());
    set(&open(dir)?, section, subsection, &[(name, value)])?;
    Some(String::new())
}

fn set(repo: &gix::Repository, section: &str, subsection: Option<&str>, values: &[(&str, &str)]) -> Option<()> {
    let mut file = repo.config_file_mut(repo.common_dir().join("config")).ok()?;
    let subsection = subsection.map(BStr::new);
    for (name, value) in values {
        if file.raw_values_by(section, subsection, name).is_ok_and(|v| v.len() > 1) {
            return None; // git refuses to choose
        }
        file.set_raw_value_by(section, subsection, *name, *value).ok()?;
    }
    file.commit().ok()
}

/// A name for a branch or a remote that git reads as nothing else.
fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && name != "HEAD"
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"/_-.".contains(&b))
        && !name.starts_with(['-', '/', '.'])
}

fn remote_add(dir: &Path, name: &str, url: &str) -> Option<String> {
    let repo = open(dir)?;
    let taken = repo
        .config_snapshot()
        .sections_by_name("remote")
        .is_some_and(|mut s| s.any(|s| s.header().subsection_name().is_none_or(|n| n == name)));
    if taken || !plain_name(name) || name.contains('/') || url.starts_with('-') || url.contains(['\n', '\t']) {
        return None;
    }
    let fetch = format!("+refs/heads/*:refs/remotes/{name}/*");
    set(&repo, "remote", Some(name), &[("url", url), ("fetch", &fetch)])?;
    Some(String::new())
}

/// No conversion or ignore rule could apply to a file of this worktree, and it's no odd kind of index.
fn plain_index(repo: &gix::Repository) -> Option<gix::index::File> {
    let keys = [
        "core.autocrlf",
        "core.eol",
        "core.safecrlf",
        "core.attributesFile",
        "core.excludesFile",
        "core.sparseCheckout",
        "core.sharedRepository",
        "core.untrackedCache",
        "core.fsmonitor",
        "core.splitIndex",
        "index.version",
        "index.skipHash",
        "index.sparse",
    ];
    if keys.iter().any(|k| has(repo, k))
        || (cfg!(unix) && repo.config_snapshot().boolean("core.fileMode") == Some(false))
    {
        return None;
    }
    if repo.config_snapshot().sections_by_name("filter").is_some_and(|mut s| s.next().is_some()) {
        return None;
    }
    let info = repo.common_dir().join("info");
    let rules = |f: &str| {
        std::fs::read_to_string(info.join(f)).is_ok_and(|s| s.lines().any(|l| !l.is_empty() && !l.starts_with('#')))
    };
    if rules("exclude") || rules("attributes") || info.join("sparse-checkout").exists() {
        return None;
    }
    let path = repo.index_path();
    let index = if path.exists() {
        repo.open_index().ok()?
    } else {
        gix::index::File::from_state(gix::index::State::new(repo.object_hash()), path)
    };
    let odd = Flags::EXTENDED | Flags::ASSUME_VALID | Flags::INTENT_TO_ADD | Flags::SKIP_WORKTREE;
    let plain = !index.is_sparse()
        && index.link().is_none()
        && index.untracked().is_none()
        && index.fs_monitor().is_none()
        && index.resolve_undo().is_none()
        && index.entries().iter().all(|e| {
            let p = e.path(&index);
            e.stage() == Stage::Unconflicted
                && !e.flags.intersects(odd)
                && !p.ends_with(b".gitattributes")
                && !p.ends_with(b".gitignore")
        });
    plain.then_some(index)
}

/// `HEAD`'s reflog is kept, and there's no operation `commit` or `switch` would finish, refuse or clean up after.
fn at_rest(repo: &gix::Repository) -> bool {
    let under_way = [
        "MERGE_HEAD",
        "MERGE_MSG",
        "MERGE_AUTOSTASH",
        "SQUASH_MSG",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "BISECT_LOG",
        "sequencer",
        "rebase-merge",
        "rebase-apply",
    ];
    let exists = |f: &str| repo.git_dir().join(f).exists();
    !under_way.into_iter().any(exists) && (exists("logs/HEAD") || repo.head().is_ok_and(|h| h.is_unborn()))
}

/// Stages the regular file at `rel`, as it is on disk. `Some(false)`: it already was.
fn stage(repo: &gix::Repository, index: &mut gix::index::File, rel: &str) -> Option<bool> {
    let root = repo.workdir()?;
    let mut above = root.to_path_buf();
    let mut parts = rel.split('/').peekable();
    while let Some(part) = parts.next() {
        if part.is_empty() || part == "." || part == ".." || part.eq_ignore_ascii_case(".git") {
            return None;
        }
        if [".gitattributes", ".gitignore"].iter().any(|f| above.join(f).exists()) {
            return None;
        }
        above.push(part);
        if parts.peek().is_some() && (!std::fs::symlink_metadata(&above).ok()?.is_dir() || above.join(".git").exists())
        {
            return None;
        }
    }
    let meta = gix::index::fs::Metadata::from_path_no_follow(&above).ok()?;
    let name = rel.rsplit('/').next()?;
    if !meta.is_file() || name == ".gitattributes" || name == ".gitignore" {
        return None;
    }
    let path = BStr::new(rel);
    let under = |a: &[u8], b: &[u8]| a.len() > b.len() && a.starts_with(b) && a[b.len()] == b'/';
    let clash = |e: &gix::index::Entry| {
        let p = e.path(index);
        under(p, path) || under(path, p) || (p != path && p.eq_ignore_ascii_case(path))
    };
    if (cfg!(target_os = "macos") && !rel.is_ascii()) || index.entries().iter().any(clash) {
        return None;
    }
    let stat = Stat::from_fs(&meta).ok()?;
    let id = repo.write_blob(std::fs::read(&above).ok()?).ok()?.detach();
    let mode = if meta.is_executable() { Mode::FILE_EXECUTABLE } else { Mode::FILE };
    match index.entry_mut_by_path_and_stage(path, Stage::Unconflicted) {
        // `core.fileMode=false` (Windows) keeps the index's mode, and a link or a submodule becoming a file isn't ours.
        Some(e) if e.mode != mode && (cfg!(windows) || !matches!(e.mode, Mode::FILE | Mode::FILE_EXECUTABLE)) => None,
        Some(e) if (e.id, e.mode, e.stat) == (id, mode, stat) => Some(false),
        Some(e) => {
            (e.id, e.mode, e.stat) = (id, mode, stat);
            Some(true)
        }
        None => {
            index.dangerously_push_entry(stat, id, Flags::empty(), mode, path);
            index.sort_entries();
            Some(true)
        }
    }
}

/// Writes the index, later than every file in it by the clock files are stamped with: a file as young as the index
/// is one git can't tell from one changed since, so its next `status` would read it again and rewrite the index. (One
/// a test dated in the future stays so.)
fn write(index: &mut gix::index::File) -> Option<()> {
    let newest = index.entries().iter().map(|e| (e.stat.mtime.secs, e.stat.mtime.nsecs)).max();
    loop {
        index.write(Default::default(), gix::fs::SharedPermissions::Umask).ok()?;
        let written = std::fs::metadata(index.path()).ok()?.modified().ok()?;
        let [written, now] = [written, std::time::SystemTime::now()].map(|t| {
            let t = t.duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
            (t.as_secs() as u32, t.subsec_nanos())
        });
        if newest.is_none_or(|n| n < written || n > now) {
            return Some(());
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

/// `update-index --refresh`: an entry whose file has its content gets that file's stat info.
pub(super) fn refresh(dir: &Path) -> Option<()> {
    let repo = open(dir)?;
    let mut index = plain_index(&repo)?;
    let mut fresh = Vec::new();
    for (i, e) in index.entries().iter().enumerate() {
        if !matches!(e.mode, Mode::FILE | Mode::FILE_EXECUTABLE) {
            return None;
        }
        let path = dir.join(e.path(&index).to_str().ok()?);
        let Ok(meta) = gix::index::fs::Metadata::from_path_no_follow(&path) else { continue };
        let stat = Stat::from_fs(&meta).ok()?;
        if meta.is_file() && stat != e.stat && blob_id(&repo, &path)? == e.id {
            fresh.push((i, stat));
        }
    }
    for (i, stat) in fresh {
        index.entries_mut()[i].stat = stat;
    }
    write(&mut index)
}

fn add(dir: &Path, paths: &[&str]) -> Option<String> {
    if paths.iter().any(|p| p.starts_with(['-', ':']) || p.contains(['*', '?', '[', '\\'])) {
        return None;
    }
    let repo = open(dir)?;
    let mut index = plain_index(&repo)?;
    let mut changed = false;
    for p in paths {
        changed |= stage(&repo, &mut index, p)?;
    }
    if changed {
        write(&mut index)?;
    }
    Some(String::new())
}

/// Every file under `dir`, `/`-separated from the root. `None`: a link, a repository inside, or a name git may spell
/// otherwise.
fn files(dir: &Path, rel: &str, out: &mut Vec<String>) -> Option<()> {
    for e in std::fs::read_dir(dir).ok()? {
        let e = e.ok()?;
        let name = e.file_name().into_string().ok()?;
        if name == ".git" {
            if rel.is_empty() {
                continue;
            }
            return None;
        }
        let path = if rel.is_empty() { name } else { format!("{rel}/{name}") };
        let kind = e.file_type().ok()?;
        if kind.is_dir() {
            files(&e.path(), &path, out)?;
        } else if kind.is_file() {
            out.push(path);
        } else {
            return None;
        }
    }
    Some(())
}

fn add_all(dir: &Path) -> Option<String> {
    let repo = open(dir)?;
    let mut index = plain_index(&repo)?;
    let mut on_disk = Vec::new();
    files(dir, "", &mut on_disk)?;
    on_disk.sort();
    let regular = |m: Mode| matches!(m, Mode::FILE | Mode::FILE_EXECUTABLE);
    if !index.entries().iter().all(|e| regular(e.mode)) {
        return None;
    }
    let before = index.entries().len();
    index.remove_entries(|_, p, _| p.to_str().is_ok_and(|p| on_disk.binary_search_by(|f| f.as_str().cmp(p)).is_err()));
    let mut changed = index.entries().len() != before;
    for f in &on_disk {
        changed |= stage(&repo, &mut index, f)?;
    }
    if changed {
        write(&mut index)?;
    }
    Some(String::new())
}

/// `commit -a`: every tracked file as it is on disk, the missing ones gone.
fn stage_tracked(repo: &gix::Repository, index: &mut gix::index::File) -> Option<()> {
    let root = repo.workdir()?;
    let mut tracked = Vec::new();
    for e in index.entries() {
        if !matches!(e.mode, Mode::FILE | Mode::FILE_EXECUTABLE) {
            return None;
        }
        tracked.push(e.path(index).to_str().ok()?.to_string());
    }
    let (kept, gone): (Vec<_>, Vec<_>) = tracked.iter().partition(|p| std::fs::symlink_metadata(root.join(p)).is_ok());
    let mut changed = !gone.is_empty();
    index.remove_entries(|_, p, _| gone.iter().any(|g| g.as_bytes() == p.as_bytes()));
    for p in kept {
        changed |= stage(repo, index, p)?;
    }
    if changed {
        write(index)?;
    }
    Some(())
}

/// The index as a tree, its objects written.
fn tree_of(repo: &gix::Repository, index: &gix::index::State) -> Option<ObjectId> {
    let mut tree = repo.edit_tree(ObjectId::empty_tree(repo.object_hash())).ok()?;
    for e in index.entries() {
        tree.upsert(e.path(index), e.mode.to_tree_entry_mode()?.kind(), e.id).ok()?;
    }
    Some(tree.write().ok()?.detach())
}

fn signature<'a>(who: (&'a str, &'a str), when: &'a str) -> gix::actor::SignatureRef<'a> {
    gix::actor::SignatureRef { name: who.0.into(), email: who.1.into(), time: when }
}

fn commit(dir: &Path, args: &[&str], time: i64) -> Option<String> {
    let (mut all, mut empty, mut quiet) = (false, false, false);
    let (mut message, mut author) = (None, (NAME, EMAIL));
    let mut args = args.iter();
    while let Some(a) = args.next() {
        match *a {
            "-q" => quiet = true,
            "-a" => all = true,
            "--allow-empty" => empty = true,
            "-m" | "-qm" | "-am" | "-qam" if message.is_none() => {
                quiet |= a.contains('q');
                all |= a.contains('a');
                message = Some(*args.next()?);
            }
            "--author" => author = args.next()?.strip_suffix('>')?.split_once(" <")?,
            _ => return None,
        }
    }
    let message = message.filter(|_| quiet)?;
    // git's cleanup would leave the message alone, and its reflog line is the subject.
    let clean = !message.is_empty()
        && !message.contains("\n\n\n")
        && !message.contains('\r')
        && message.lines().enumerate().all(|(i, l)| l == l.trim_end() && (i > 1 || l.is_empty() == (i == 1)))
        && !message.ends_with('\n');
    let plain = |s: &str| !s.is_empty() && s.trim() == s && !s.contains(['<', '>', '\n', '"', ',', '.', ';', ':']);
    if !clean || !plain(author.0) || author.1.is_empty() || author.1.contains(['<', '>', ' ', '\n']) {
        return None;
    }
    let repo = open(dir)?;
    if !at_rest(&repo) || ["commit.cleanup", "i18n.commitEncoding"].iter().any(|k| has(&repo, k)) {
        return None;
    }
    let mut index = plain_index(&repo)?;
    if all {
        stage_tracked(&repo, &mut index)?;
    }
    let tree = tree_of(&repo, &index)?;
    let parent = if repo.head().ok()?.is_unborn() { None } else { Some(repo.head_commit().ok()?) };
    let was = match &parent {
        Some(p) => p.tree_id().ok()?.detach(),
        None => ObjectId::empty_tree(repo.object_hash()),
    };
    if tree == was && !empty {
        return None; // "nothing to commit", in git's words
    }
    let text = format!("{message}\n");
    std::fs::write(repo.git_dir().join("COMMIT_EDITMSG"), &text).ok()?;
    let when = format!("{time} +0000");
    let ada = signature((NAME, EMAIL), &when);
    repo.commit_as(ada, signature(author, &when), "HEAD", text, tree, parent.map(|p| p.id)).ok()?;
    Some(String::new())
}

/// A new branch `name` at `HEAD`, its reflog saying it came from `from`. git's refusals (it exists, a bad name, an
/// unborn `HEAD`) are git's.
fn create(repo: &gix::Repository, name: &str, from: &str, time: i64) -> Option<ObjectId> {
    if !plain_name(name) || has(repo, "branch.autoSetupMerge") {
        return None;
    }
    let head = repo.head_id().ok()?.detach();
    let full: gix::refs::FullName = format!("refs/heads/{name}").try_into().ok()?;
    if repo.try_find_reference(&full).ok()?.is_some() {
        return None;
    }
    let edit = RefEdit::update(full, head, PreviousValue::MustNotExist, format!("branch: Created from {from}"));
    let when = format!("{time} +0000");
    repo.edit_references_as([edit], Some(signature((NAME, EMAIL), &when))).ok()?;
    Some(head)
}

/// What `HEAD` is on: a branch's short name, or the commit's id.
fn on(repo: &gix::Repository) -> Option<String> {
    match repo.head_name().ok()? {
        Some(n) => Some(n.as_bstr().strip_prefix(b"refs/heads/")?.to_str().ok()?.to_string()),
        None => Some(repo.head_id().ok()?.to_string()),
    }
}

fn branch(dir: &Path, name: &str, time: i64) -> Option<String> {
    let repo = open(dir)?;
    let from = if repo.head_name().ok()?.is_some() { on(&repo)? } else { "HEAD".into() };
    create(&repo, name, &from, time)?;
    Some(String::new())
}

fn switch_new(dir: &Path, name: &str, time: i64) -> Option<String> {
    let repo = open(dir)?;
    if !at_rest(&repo) {
        return None;
    }
    let from = on(&repo)?;
    let head = create(&repo, name, "HEAD", time)?;
    move_head(&repo, name, (head, head), &from, time);
    Some(String::new())
}

/// `HEAD` onto branch `name`, through its lock as git does (a watcher never sees half a file), and its reflog.
fn move_head(repo: &gix::Repository, name: &str, (old, new): (ObjectId, ObjectId), from: &str, time: i64) {
    use std::io::Write;
    let (file, lock) = (repo.git_dir().join("HEAD"), repo.git_dir().join("HEAD.lock"));
    std::fs::write(&lock, format!("ref: refs/heads/{name}\n")).expect("write HEAD.lock");
    std::fs::rename(&lock, &file).expect("move HEAD into place");
    let line = format!("{old} {new} {NAME} <{EMAIL}> {time} +0000\tcheckout: moving from {from} to {name}\n");
    let log = std::fs::OpenOptions::new().append(true).open(repo.git_dir().join("logs/HEAD"));
    log.expect("HEAD's reflog").write_all(line.as_bytes()).expect("write HEAD's reflog");
}

/// The regular files of a commit. `None`: it has something else too.
fn files_of(repo: &gix::Repository, commit: ObjectId) -> Option<BTreeMap<String, (Mode, ObjectId)>> {
    let tree = repo.find_commit(commit).ok()?.tree_id().ok()?.detach();
    let index = repo.index_from_tree(&tree).ok()?;
    let file = |e: &gix::index::Entry| {
        let regular = matches!(e.mode, Mode::FILE | Mode::FILE_EXECUTABLE);
        regular.then(|| Some((e.path(&index).to_str().ok()?.to_string(), (e.mode, e.id))))?
    };
    index.entries().iter().map(file).collect()
}

/// An existing branch: only when every file that changes is as `HEAD` has it, in the index and on disk (git's to
/// refuse otherwise).
fn switch(dir: &Path, name: &str, time: i64) -> Option<String> {
    let repo = open(dir)?;
    let linked = repo.git_dir() != repo.common_dir() || repo.common_dir().join("worktrees").exists();
    if !plain_name(name) || linked || !at_rest(&repo) {
        return None;
    }
    let full = format!("refs/heads/{name}");
    let new = repo.try_find_reference(full.as_str()).ok()??.try_id()?.detach();
    let (old, from) = (repo.head_id().ok()?.detach(), on(&repo)?);
    let mut index = plain_index(&repo)?;
    let (was, will) = (files_of(&repo, old)?, files_of(&repo, new)?);
    let changed: Vec<&String> = was
        .keys()
        .chain(will.keys().filter(|p| !was.contains_key(*p)))
        .filter(|p| was.get(*p) != will.get(*p))
        .collect();
    for p in &changed {
        let (staged, disk) = (index.entry_by_path(BStr::new(p.as_str())), dir.join(p.as_str()));
        let untouched = match was.get(*p) {
            Some((mode, id)) => {
                staged.is_some_and(|e| (e.mode, e.id) == (*mode, *id))
                    && std::fs::symlink_metadata(&disk).is_ok_and(|m| m.is_file())
                    && blob_id(&repo, &disk)? == *id
            }
            None => staged.is_none() && std::fs::symlink_metadata(&disk).is_err(),
        };
        if !untouched || p.starts_with(".git") || p.contains("/.git") || will.get(*p).is_some_and(|w| w.0 != Mode::FILE)
        {
            return None;
        }
    }
    // A folder where a file goes, or the other way round.
    if changed.iter().any(|p| dir.join(p.as_str()).ancestors().skip(1).take_while(|d| *d != dir).any(|d| d.is_file())) {
        return None;
    }
    for p in &changed {
        let disk = dir.join(p.as_str());
        if !will.contains_key(*p) {
            std::fs::remove_file(&disk).expect("remove a file the branch lacks");
            for d in disk.ancestors().skip(1).take_while(|d| *d != dir) {
                if std::fs::remove_dir(d).is_err() {
                    break; // not empty
                }
            }
        }
    }
    index.remove_entries(|_, p, _| changed.iter().any(|c| c.as_bytes() == p.as_bytes()));
    for p in changed.iter().filter(|p| will.contains_key(**p)) {
        let (disk, (mode, id)) = (dir.join(p.as_str()), will[*p]);
        std::fs::create_dir_all(disk.parent().expect("in the worktree")).expect("create a folder");
        // Not over the old file: git replaces it, so a hard link or an exec bit goes.
        let _ = std::fs::remove_file(&disk);
        std::fs::write(&disk, &repo.find_object(id).expect("the branch's blob").data).expect("write a file");
        let meta = gix::index::fs::Metadata::from_path_no_follow(&disk).expect("stat a file");
        index.dangerously_push_entry(
            Stat::from_fs(&meta).expect("stat"),
            id,
            Flags::empty(),
            mode,
            BStr::new(p.as_str()),
        );
    }
    index.sort_entries();
    if !changed.is_empty() {
        write(&mut index).expect("write the index");
    }
    move_head(&repo, name, (old, new), &from, time);
    Some(String::new())
}

fn blob_id(repo: &gix::Repository, file: &Path) -> Option<ObjectId> {
    gix::objs::compute_hash(repo.object_hash(), gix::objs::Kind::Blob, &std::fs::read(file).ok()?).ok()
}

/// A branch to the bare repository `origin` names by path (`add_origin`), new or fast-forwarded, with nothing there
/// that would have a say (a hook, `receive.*`).
fn push(dir: &Path, name: &str, track: bool, time: i64) -> Option<String> {
    let repo = open(dir)?;
    let config = repo.config_snapshot();
    let section =
        |c: &gix::config::Snapshot<'_>, n: &str| c.sections_by_name(n).is_some_and(|mut s| s.next().is_some());
    let refspec = config.raw_values("remote.origin.fetch").ok()?;
    if !plain_name(name)
        || ["push", "url", "transfer", "protocol"].iter().any(|s| section(&config, s))
        || ["remote.origin.pushurl", "remote.origin.push", "remote.origin.mirror", "branch.autoSetupRebase"]
            .iter()
            .any(|k| has(&repo, k))
        || refspec.len() != 1
        || refspec[0] != "+refs/heads/*:refs/remotes/origin/*"
    {
        return None;
    }
    let url = config.string("remote.origin.url")?.to_str().ok()?.to_string();
    let to = Path::new(&url);
    if !to.is_absolute() {
        return None;
    }
    let origin = gix::open_opts(to, gix::open::Options::isolated().with_trust(gix::sec::Trust::Full)).ok()?;
    let there = origin.config_snapshot();
    let hooks = std::fs::read_dir(to.join("hooks")).into_iter().flatten().flatten();
    if !origin.is_bare()
        || hooks.into_iter().any(|h| !h.file_name().to_string_lossy().ends_with(".sample"))
        || ["receive", "transfer"].iter().any(|s| section(&there, s))
        || has(&origin, "extensions.refStorage")
        || origin.object_hash() != repo.object_hash()
        || to.join("objects/info/alternates").exists()
    {
        return None;
    }
    let full: gix::refs::FullName = format!("refs/heads/{name}").try_into().ok()?;
    let tracking: gix::refs::FullName = format!("refs/remotes/origin/{name}").try_into().ok()?;
    let tip = repo.try_find_reference(&full).ok()??.try_id()?.detach();
    let old = match origin.try_find_reference(&full).ok()? {
        Some(r) => Some(r.try_id()?.detach()),
        None => None,
    };
    let missing = missing(&repo, &origin, tip, old)?;
    if old == Some(tip) || missing.len() >= 100 {
        return None; // up to date, or enough to be kept as a pack
    }
    for id in missing {
        let object = repo.find_object(id).ok()?;
        gix::objs::Write::write_buf(&origin.objects, object.kind, &object.data).ok()?;
    }
    let when = format!("{time} +0000");
    let expected = old.map_or(PreviousValue::MustNotExist, |o| PreviousValue::MustExistAndMatch(o.into()));
    origin
        .edit_references_as([RefEdit::update(full, tip, expected, "push")], Some(signature((NAME, EMAIL), &when)))
        .ok()?;
    let edit = RefEdit::update(tracking, tip, PreviousValue::Any, "update by push");
    repo.edit_references_as([edit], Some(signature((NAME, EMAIL), &when))).expect("move the tracking ref");
    if track {
        let merge = format!("refs/heads/{name}");
        set(&repo, "branch", Some(name), &[("remote", "origin"), ("merge", &merge)]).expect("set the upstream");
    }
    Some(String::new())
}

/// What `tip` reaches that `there` lacks. `None`: `old`, the branch there, isn't among its ancestors.
fn missing(
    here: &gix::Repository,
    there: &gix::Repository,
    tip: ObjectId,
    old: Option<ObjectId>,
) -> Option<BTreeSet<ObjectId>> {
    let (mut out, mut seen, mut todo) = (BTreeSet::new(), BTreeSet::new(), vec![tip]);
    let mut forwards = old.is_none();
    while let Some(id) = todo.pop() {
        if Some(id) == old {
            forwards = true;
            continue;
        }
        if !seen.insert(id) {
            continue;
        }
        let (object, new) = (here.find_object(id).ok()?, !there.has_object(id));
        match object.kind {
            gix::objs::Kind::Commit => {
                let commit = object.into_commit();
                todo.extend(commit.parent_ids().map(|p| p.detach()));
                if new {
                    todo.push(commit.tree_id().ok()?.detach());
                }
            }
            gix::objs::Kind::Tree if new => {
                for e in object.into_tree().iter() {
                    let e = e.ok()?;
                    if !e.mode().is_commit() {
                        todo.push(e.object_id());
                    }
                }
            }
            _ => {}
        }
        if new {
            out.insert(id);
        }
    }
    forwards.then_some(out)
}

#[cfg(test)]
mod tests {
    use super::super::TestRepo;
    use super::*;
    use std::collections::BTreeMap;

    /// One history told twice, by git and by `run`: every step is done here (or left to git, as `ours` says), and what
    /// each leaves in the repository, the index's order and the objects included, is the same to the byte.
    #[test]
    fn a_step_done_here_leaves_what_gits_leaves() {
        for [git, ours] in ["sha1", "sha256"].map(|f| [(); 2].map(|_| TestRepo::new_in(Some(f)))) {
            let step = |args: &[&str], here: bool| {
                let t = git.clock.load(std::sync::atomic::Ordering::SeqCst);
                let expected = git.by_git(git.path(), args, t);
                let got = run(ours.path(), args, t);
                assert_eq!(got.is_some(), here, "{args:?} done here");
                let got = got.map_or_else(|| ours.by_git(ours.path(), args, t), Ok);
                assert_eq!(got, expected, "{args:?}");
                assert_eq!(left(&ours), left(&git), "after {args:?}");
                for r in [&git, &ours] {
                    r.set_clock(t + 60);
                }
            };
            let write = |rel: &str, text: &str| [&git, &ours].into_iter().for_each(|r| r.write(rel, text));
            step(&["config", "user.name", "Grace \"G\" Hopper; #1"], true);
            step(&["config", "branch.a.b.merge", "C:\\x\\y "], true);
            step(&["config", "user.name", "Grace"], true);
            step(&["rev-parse", "HEAD"], false);
            step(&["commit", "-q", "-m", "nothing yet"], false);
            write("z.txt", "z\n");
            write("a/b/c.txt", "c\r\n");
            write("a.txt", "a\n");
            step(&["add", "z.txt", "a/b/c.txt"], true);
            step(&["add", "missing.txt"], false);
            step(&["commit", "-q", "-m", "First"], true);
            step(&["add", "-A"], true);
            step(
                &["commit", "-q", "--author", "Lars Tidemann <lars@example.com>", "-m", "Second\n\nIts # body\n- x"],
                true,
            );
            step(&["commit", "-q", "-m", "nothing new"], false);
            step(&["rev-parse", "HEAD~1"], true);
            step(&["branch", "side"], true);
            step(&["branch", "side"], false);
            step(&["switch", "-q", "-c", "topic/x"], true);
            write("a.txt", "a2\n");
            for r in [&git, &ours] {
                std::fs::remove_file(r.path().join("z.txt")).unwrap();
            }
            step(&["commit", "-qam", "Third"], true);
            step(&["commit", "-q", "--allow-empty", "-m", "Empty"], true);
            write("only/here.txt", "x\n");
            step(&["add", "only/here.txt"], true);
            step(&["commit", "-q", "-m", "A folder"], true);
            write("b.txt", "untracked\n");
            step(&["switch", "-q", "main"], true);
            for r in [&git, &ours] {
                let file = std::fs::File::options().write(true).open(r.path().join("a.txt")).unwrap();
                file.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(3600)).unwrap();
            }
            step(&["add", "a.txt"], true); // dated in the future
            write("a.txt", "edited\n");
            step(&["switch", "-q", "topic/x"], false); // refused: the edit
            write("a.txt", "a\n");
            step(&["switch", "-q", "topic/x"], true);
            for r in [&git, &ours] {
                let origin = r.add_origin();
                assert_eq!(r.git(&["config", "remote.origin.url"]), origin.to_str().unwrap());
            }
            step(&["push", "-q", "-u", "origin", "main"], true);
            step(&["push", "-q", "origin", "topic/x"], true);
            step(&["push", "-q", "origin", "topic/x"], false);
            step(&["switch", "-q", "--detach"], false);
            step(&["branch", "from-detached"], true);
            step(&["commit", "-q", "--allow-empty", "-m", "On no branch"], true);
            step(&["switch", "-q", "-c", "back"], true);
            write("a.txt", "a2 again\n");
            step(&["commit", "-qam", "To push"], true);
            step(&["push", "-q", "origin", "back"], true);
            step(&["remote", "add", "fork", "https://git.example.com/fork.git"], true);
            step(&["remote", "add", "fork", "https://git.example.com/again.git"], false);
            write(".gitignore", "*.log\n");
            write("x.log", "x\n");
            step(&["add", "-A"], false);
            step(&["commit", "-q", "-m", "Ignore"], false);
            write("a.txt", "a3\n");
            step(&["add", "a.txt"], false);
        }
    }

    /// Every file of the repository and its origin, the index as its entries (stat info is each copy's own). Left out:
    /// the caches a git index carries beside its entries, empty folders, and the bytes of the objects, named by their
    /// content.
    fn left(r: &TestRepo) -> BTreeMap<String, String> {
        let (mut out, mut stack) = (BTreeMap::new(), vec![r.root().to_path_buf()]);
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(d).unwrap().map(|e| e.unwrap()) {
                let rel = crate::platform::fs::to_git_path(e.path().strip_prefix(r.root()).unwrap());
                if e.file_type().unwrap().is_dir() {
                    stack.push(e.path());
                } else if rel == "repo/.git/index" {
                    let index = gix::open(r.path()).unwrap().open_index().unwrap();
                    let entry = |e: &gix::index::Entry| format!("{:o} {} {}", e.mode, e.id, e.path(&index));
                    out.insert(rel, index.entries().iter().map(entry).collect::<Vec<_>>().join("\n"));
                } else if rel.contains("/objects/") {
                    out.insert(rel, String::new());
                } else {
                    let text = String::from_utf8_lossy(&std::fs::read(e.path()).unwrap()).into_owned();
                    let root = r.root().to_str().unwrap();
                    out.insert(rel, text.replace(&root.replace('\\', "\\\\"), "<root>").replace(root, "<root>"));
                }
            }
        }
        out
    }
}
