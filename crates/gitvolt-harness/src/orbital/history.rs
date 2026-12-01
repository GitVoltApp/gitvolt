//! Orbital's history as one `git fast-import` stream: deduplicated blobs, commits naming their
//! parents, authors, committers and dates, annotated tags, refs. 2,000 commits import in about
//! a second; running `git commit` 2,000 times took close to a minute (measured 2026-10-12).

use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::ffi::OsString;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::rc::Rc;

pub type Mark = u32;

#[derive(Clone, Copy, Debug)]
pub struct Sig<'a> {
    pub name: &'a str,
    pub email: &'a str,
    pub time: i64,
    pub tz_minutes: i32,
}

impl Sig<'_> {
    fn line(&self) -> String {
        format!(
            "{} <{}> {} {}",
            self.name,
            self.email,
            self.time,
            tz(self.tz_minutes)
        )
    }
}

pub fn tz(minutes: i32) -> String {
    let sign = if minutes < 0 { '-' } else { '+' };
    let m = minutes.abs();
    format!("{sign}{:02}{:02}", m / 60, m % 60)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    Put { path: String, mode: u32, blob: Mark },
    Delete(String),
}

/// The branch every commit is written on while the stream runs (each commit names its parents,
/// so this ref only has to exist). The stream deletes it at the end; deleting it again is a
/// no-op.
pub const SCRATCH: &str = "refs/orbital/scratch";

#[derive(Default)]
pub struct History {
    out: Vec<u8>,
    next: Mark,
    blobs: HashMap<[u8; 32], Mark>,
    commits: usize,
}

fn mode_for(path: &str) -> u32 {
    if path.ends_with(".sh") {
        0o100755
    } else {
        0o100644
    }
}

/// fast-import takes a path verbatim to the end of the line unless it starts with a quote or
/// holds a newline.
fn path_arg(path: &str) -> String {
    if path.starts_with('"') || path.contains('\n') {
        format!(
            "\"{}\"",
            path.replace('\\', "\\\\")
                .replace('"', "\\\"")
                .replace('\n', "\\n")
        )
    } else {
        path.to_string()
    }
}

impl History {
    pub fn new() -> History {
        History::default()
    }

    fn mark(&mut self) -> Mark {
        self.next += 1;
        self.next
    }

    fn data(&mut self, bytes: &[u8]) {
        self.out
            .extend_from_slice(format!("data {}\n", bytes.len()).as_bytes());
        self.out.extend_from_slice(bytes);
        self.out.push(b'\n');
    }

    pub fn blob(&mut self, bytes: &[u8]) -> Mark {
        let key: [u8; 32] = Sha256::digest(bytes).into();
        if let Some(&m) = self.blobs.get(&key) {
            return m;
        }
        let m = self.mark();
        self.out
            .extend_from_slice(format!("blob\nmark :{m}\n").as_bytes());
        self.data(bytes);
        self.blobs.insert(key, m);
        m
    }

    /// Each path rendered: a `Put` (`.sh` files executable) or, when it renders to nothing, a
    /// `Delete`.
    pub fn changes(
        &mut self,
        paths: impl IntoIterator<Item = String>,
        render: impl Fn(&str) -> Option<Rc<[u8]>>,
    ) -> Vec<Change> {
        paths
            .into_iter()
            .map(|path| match render(&path) {
                Some(bytes) => Change::Put {
                    mode: mode_for(&path),
                    blob: self.blob(&bytes),
                    path,
                },
                None => Change::Delete(path),
            })
            .collect()
    }

    fn header(&mut self, author: Sig, committer: Sig, message: &str) -> Mark {
        let m = self.mark();
        let head = format!(
            "commit {SCRATCH}\nmark :{m}\nauthor {}\ncommitter {}\n",
            author.line(),
            committer.line()
        );
        self.out.extend_from_slice(head.as_bytes());
        let msg = if message.ends_with('\n') {
            message.to_string()
        } else {
            format!("{message}\n")
        };
        self.data(msg.as_bytes());
        m
    }

    fn body(&mut self, changes: &[Change]) {
        for c in changes {
            let line = match c {
                Change::Put { path, mode, blob } => {
                    format!("M {mode:o} :{blob} {}\n", path_arg(path))
                }
                Change::Delete(path) => format!("D {}\n", path_arg(path)),
            };
            self.out.extend_from_slice(line.as_bytes());
        }
        self.out.push(b'\n');
        self.commits += 1;
    }

    /// A commit on the given parents, the first one's tree plus `changes`. No parents makes a
    /// root commit with only `changes` in its tree.
    pub fn commit(
        &mut self,
        parents: &[Mark],
        author: Sig,
        committer: Sig,
        message: &str,
        changes: &[Change],
    ) -> Mark {
        if parents.is_empty() {
            // Without a `from`, fast-import would build on the scratch branch's current tip.
            self.out
                .extend_from_slice(format!("reset {SCRATCH}\n\n").as_bytes());
        }
        let m = self.header(author, committer, message);
        if let Some(first) = parents.first() {
            self.out
                .extend_from_slice(format!("from :{first}\n").as_bytes());
        }
        for p in parents.iter().skip(1) {
            self.out
                .extend_from_slice(format!("merge :{p}\n").as_bytes());
        }
        self.body(changes);
        m
    }

    /// A commit on top of one already in the repository (a second stream: the teammate's push).
    pub fn commit_after(
        &mut self,
        parent_sha: &str,
        author: Sig,
        committer: Sig,
        message: &str,
        changes: &[Change],
    ) -> Mark {
        let m = self.header(author, committer, message);
        self.out
            .extend_from_slice(format!("from {parent_sha}\n").as_bytes());
        self.body(changes);
        m
    }

    /// An annotated tag; `name` is the short name (`v0.1.0`).
    pub fn tag(&mut self, name: &str, target: Mark, tagger: Sig, message: &str) {
        self.out.extend_from_slice(
            format!("tag {name}\nfrom :{target}\ntagger {}\n", tagger.line()).as_bytes(),
        );
        self.data(message.as_bytes());
    }

    /// Points a ref (in full: `refs/heads/main`) at a commit when the import ends.
    pub fn reset(&mut self, refname: &str, target: Mark) {
        self.out
            .extend_from_slice(format!("reset {refname}\nfrom :{target}\n\n").as_bytes());
    }

    pub fn commits(&self) -> usize {
        self.commits
    }

    pub fn finish(mut self) -> Vec<u8> {
        // A null `from` deletes the scratch branch. Leaving it would also make a second stream
        // into the same repository fail when its last commit doesn't descend from the first's.
        self.out.extend_from_slice(
            format!("reset {SCRATCH}\nfrom {}\n\ndone\n", "0".repeat(40)).as_bytes(),
        );
        self.out
    }
}

/// Runs `git fast-import` on `stream` in `git_dir` (a `.git` directory or a bare repository),
/// with the user's git config kept out. On failure, the error is git's own message.
pub fn fast_import(
    git_dir: &Path,
    stream: &[u8],
    export_marks: Option<&Path>,
) -> Result<(), String> {
    let mut cmd = Command::new("git");
    cmd.arg("--git-dir").arg(git_dir).args([
        "fast-import",
        "--quiet",
        "--done",
        "--date-format=raw",
    ]);
    if let Some(m) = export_marks {
        let mut arg = OsString::from("--export-marks=");
        arg.push(m);
        cmd.arg(arg);
    }
    let mut child = cmd
        .envs(crate::orbital::people::git_env())
        // fast-import writes a reflog entry as the committer, stamped now: pin all three.
        .env("GIT_COMMITTER_NAME", crate::orbital::people::person("rafe").name)
        .env("GIT_COMMITTER_EMAIL", crate::orbital::people::person("rafe").email)
        .env("GIT_COMMITTER_DATE", format!("@{} +0000", crate::orbital::calendar::END))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("run git fast-import: {e}"))?;
    let mut stdin = child.stdin.take().expect("piped stdin");
    // Feed the stream from another thread so a git that fills its stderr pipe can't deadlock us.
    // If git stops early its stderr says why; a broken pipe on our side says nothing useful.
    let (written, out) = std::thread::scope(|s| {
        let writer = s.spawn(move || stdin.write_all(stream));
        let out = child.wait_with_output();
        (writer.join().expect("stream writer"), out)
    });
    let out = out.map_err(|e| format!("wait for git fast-import: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).into_owned());
    }
    written.map_err(|e| format!("write the fast-import stream: {e}"))
}

/// The marks file `fast_import` exported: mark → commit or blob id.
pub fn read_marks(path: &Path) -> HashMap<Mark, String> {
    std::fs::read_to_string(path)
        .expect("read the exported marks")
        .lines()
        .filter_map(|l| {
            let (m, sha) = l.strip_prefix(':')?.split_once(' ')?;
            Some((m.parse().ok()?, sha.to_string()))
        })
        .collect()
}

#[cfg(test)]
mod tests;
