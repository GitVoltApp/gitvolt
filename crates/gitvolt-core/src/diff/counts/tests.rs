use super::*;
use crate::diff::{status, unstaged_raw, wip_lists, wip_staged, wip_unstaged};
use crate::git::GitCli;
use crate::payload::FileChange;
use crate::testing::{TestRepo, isolated_git_env};

fn cli() -> GitCli {
    GitCli::new(std::sync::Arc::new(crate::log::CommandLog::new(100))).with_env(isolated_git_env())
}

/// A small generator (xorshift), so a failure comes back.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % sides.max(1) as u64) as usize
    }

    /// A line: one of a few that come often (braces, blanks), or one of `kinds`.
    fn line(&mut self, kinds: usize) -> String {
        match self.roll(4) {
            0 => ["", "}", "    }", "  end"][self.roll(4)].to_string(),
            _ => format!("line {}", self.roll(kinds)),
        }
    }

    fn edited(&mut self, lines: &[String], kinds: usize) -> Vec<String> {
        let mut out = lines.to_vec();
        for _ in 0..1 + self.roll(5) {
            let at = self.roll(out.len() + 1);
            let end = (at + self.roll(4)).min(out.len());
            let new: Vec<String> = (0..self.roll(6)).map(|_| self.line(kinds)).collect();
            out.splice(at..end, new);
        }
        out
    }
}

fn text(lines: &[String], ended: bool, eol: &str) -> String {
    let mut t = lines.join(eol);
    if ended && !lines.is_empty() {
        t.push_str(eol);
    }
    t
}

/// The two lists as git gives them, and as they're made here, with how many files here did.
async fn both(r: &TestRepo) -> (Vec<Vec<FileChange>>, Vec<Vec<FileChange>>, [usize; 2]) {
    let repo = gix::ThreadSafeRepository::open(r.path()).unwrap();
    let wt = crate::platform::fs::canonicalize(r.path()).unwrap();
    let (cli, none) = (cli(), HashMap::new());
    let entries = status(&cli, &wt).await.unwrap();
    let all = (Vec::new(), Rest::All);
    let gits = vec![
        wip_staged(&repo, &cli, &wt).await.unwrap(),
        wip_unstaged(&repo, &cli, &wt, entries.clone(), all, &none, None).await.unwrap(),
    ];
    let here = [Side::Staged, Side::Unstaged].map(|s| records(&wt, &entries, s, true).0.len());
    let (staged, unstaged) = wip_lists(&repo, &cli, &wt, entries, &none, None).await.unwrap();
    (gits, vec![staged.files, unstaged.files], here)
}

async fn same(r: &TestRepo, what: &str) -> [usize; 2] {
    let (gits, ours, here) = both(r).await;
    for (g, o) in gits.iter().zip(&ours) {
        let names = |l: &[FileChange]| l.iter().map(|f| f.path.clone()).collect::<Vec<_>>();
        assert_eq!(names(o), names(g), "{what}");
        for (o, g) in o.iter().zip(g) {
            assert_eq!(o, g, "{what}");
        }
    }
    here
}

/// Files edited at random, short and long, with lines that come often: every count is git's, most of them made here.
#[tokio::test]
async fn counts_made_here_are_gits() {
    for (r, seed) in TestRepo::both().into_iter().zip([0x9e37_79b9_7f4a_7c15u64, 0x2545_f491_4f6c_dd1d]) {
        let mut dice = Dice(seed);
        let mut files = Vec::new();
        for n in 0..400 {
            let kinds = [3, 12, 60, 100_000][n % 4];
            let len = [0, 3, 12, 40, 90, 400][dice.roll(6)];
            let lines: Vec<String> = (0..len).map(|_| dice.line(kinds)).collect();
            let path = format!("d{}/{n}.txt", n % 7);
            r.write(&path, &text(&lines, dice.roll(5) > 0, "\n"));
            files.push((path, lines, kinds));
        }
        r.git(&["add", "."]);
        r.git(&["commit", "-q", "-m", "one"]);
        for step in 0..2 {
            for (path, lines, kinds) in &mut files {
                *lines = if dice.roll(12) == 0 {
                    (0..dice.roll(500)).map(|_| dice.line(*kinds)).collect()
                } else {
                    dice.edited(lines, *kinds)
                };
                r.write(path, &text(lines, dice.roll(5) > 0, "\n"));
            }
            if step == 0 {
                r.git(&["add", "."]);
            }
        }
        let here = same(&r, "random edits").await;
        assert!(here.iter().all(|n| *n > 200), "most are made here: {here:?} of 400");
    }
}

/// What the counts can't tell, or git tells otherwise: each file's row is git's whoever made it.
#[tokio::test]
async fn awkward_files_are_listed_as_git_lists_them() {
    for r in TestRepo::both() {
        let ten = "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n";
        r.write(".gitattributes", "*.nodiff -diff\n*.drv diff=x\n*.txt2 diff\n*.b binary\n*.auto text=auto\n*.lf eol=lf\n*.flt filter=up\n*.id ident\n");
        for f in [
            "m", "gone", "gone2", "d/x", "e.nodiff", "e.drv", "e.txt2", "e.b", "e.auto", "e.lf", "e.flt", "e.id",
            "back",
        ] {
            r.write(f, ten);
        }
        for f in ["mode", "both", "f2d", "tail", "emptied"] {
            r.write(f, ten);
        }
        r.write("empty", "");
        r.write_bytes("bin", b"\0\x01\x02");
        r.write_bytes("late", &[&[b'x'; 9000][..], b"\0\n"].concat());
        r.write("sub/x", "x\n");
        for a in [&["init", "-q", "-b", "main"][..], &["add", "x"], &["commit", "-q", "-m", "s1"]] {
            r.git_in(&r.path().join("sub"), a);
        }
        r.git(&["config", "filter.up.clean", "sed s/shown/STORED/"]);
        r.git(&["add", "."]);
        r.git(&["commit", "-q", "-m", "one"]);
        // One change of a kind at a time, so that no pair of them sends the whole list to git.
        let steps: &[(&str, &dyn Fn())] = &[
            ("edits", &|| {
                for f in ["m", "d/x", "e.nodiff", "e.drv", "e.txt2", "e.b", "e.auto", "e.lf", "e.id"] {
                    r.write(f, &ten.replace("5\n", "five\n$Id$\n"));
                }
                r.write("e.flt", "shown\n");
                r.write("emptied", "");
                r.write("tail", ten.trim_end());
                r.write_bytes("bin", b"\0\x01\x03");
                r.write_bytes("late", &[&[b'y'; 9000][..], b"\0\n"].concat());
                r.write("back", &ten.replace("5\n", "five\n"));
                r.write("large", &"a line of some length\n".repeat(120_000));
            }),
            ("modes", &|| {
                r.git(&["update-index", "--chmod=+x", "mode", "both"]);
                r.write("both", &ten.replace("5\n", "five\n"));
            }),
            ("put back", &|| r.write("back", ten)),
            ("a submodule", &|| {
                r.git_in(&r.path().join("sub"), &["commit", "-q", "--allow-empty", "-m", "s2"]);
            }),
            ("a folder for a file", &|| {
                std::fs::remove_file(r.path().join("f2d")).unwrap();
                r.write("f2d/in", "in\n");
            }),
            ("deleted", &|| std::fs::remove_file(r.path().join("gone")).unwrap()),
            ("all but a rename", &|| r.git(&["mv", "gone2", "moved"]).clear()),
            ("to be added", &|| {
                r.write("ita", ten);
                r.git(&["add", "-N", "ita"]);
            }),
        ];
        let mut here = [0, 0];
        for (what, step) in steps {
            step();
            let now = same(&r, &format!("{what}, unstaged")).await;
            if *what != "to be added" {
                r.git(&["add", "."]);
            }
            let then = same(&r, &format!("{what}, staged")).await;
            here = [here[0] + then[0], here[1] + now[1]];
            r.git(&["commit", "-q", "-am", what]);
        }
        assert!(here.iter().all(|n| *n > 10), "some are made here: {here:?}");
        same(&r, "clean").await;
    }
}

/// A rename or a copy that the status lists as two files (`status.renames` off, an intent to add) is still one row.
#[tokio::test]
async fn a_rename_the_status_doesnt_pair_is_still_one_row() {
    let r = TestRepo::new();
    let ten = "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n";
    r.write("old", ten);
    r.git(&["add", "."]);
    r.git(&["commit", "-q", "-m", "one"]);
    r.git(&["config", "status.renames", "false"]);
    let rows = async |staged: bool, what: &str| {
        same(&r, what).await;
        let list = both(&r).await.1.remove(usize::from(!staged));
        list.into_iter().map(|f| (f.status, f.old_path, f.path)).collect::<Vec<_>>()
    };
    let one = |status: &str| (status.to_string(), Some("old".to_string()), "new".to_string());
    r.git(&["mv", "old", "new"]);
    assert_eq!(rows(true, "a staged rename").await, [one("R")]);
    r.git(&["reset", "-q", "--hard"]);
    std::fs::rename(r.path().join("old"), r.path().join("new")).unwrap();
    r.git(&["add", "-N", "new"]);
    assert_eq!(rows(false, "an unstaged rename").await, [one("R")]);
    r.write("old", &ten.replace("5\n", "five\n"));
    r.git(&["config", "diff.renames", "copies"]);
    assert_eq!(rows(false, "a copy").await[0], one("C"));
}

/// Line endings under each setting that converts them.
#[tokio::test]
async fn files_with_crlf_count_as_git_counts_them() {
    let r = TestRepo::new();
    r.write(".gitattributes", "*.auto text=auto\n*.raw -text\n*.txt text\n*.crlf text eol=crlf\n");
    let names = ["a", "a.auto", "a.raw", "a.txt", "a.crlf"];
    let lines: Vec<String> = (0..20).map(|n| format!("line {n}")).collect();
    // What the index has, and what the file has then.
    let contents =
        |eol: &str| [text(&lines, true, eol), text(&lines, false, eol), format!("{}\r", text(&lines, true, eol))];
    let mut files = Vec::new();
    r.git(&["config", "core.autocrlf", "false"]);
    for (stored, eol) in ["\n", "\r\n"].iter().enumerate() {
        for (n, c) in contents(eol).iter().enumerate() {
            for name in names {
                let path = format!("{stored}{n}/{name}");
                r.write(&path, c);
                files.push(path);
            }
        }
    }
    r.git(&["add", "."]);
    r.git(&["commit", "-q", "-m", "one"]);
    let mut made = 0;
    for config in ["false", "true", "input"] {
        r.git(&["config", "core.autocrlf", config]);
        for eol in ["\n", "\r\n"] {
            for c in contents(eol) {
                for f in &files {
                    r.write(f, &c.replacen("line 3", "line three", 1));
                }
                made += same(&r, &format!("autocrlf={config}, {c:?}")).await[1];
            }
        }
    }
    assert!(made > 200, "made here: {made}");
}

/// A configuration that changes the counts or the order leaves the lists to git.
#[tokio::test]
async fn a_configured_diff_is_gits() {
    let r = TestRepo::new();
    r.write("a", "1\n");
    r.git(&["add", "."]);
    r.git(&["commit", "-q", "-m", "one"]);
    r.write("a", "2\n");
    assert_eq!(same(&r, "none").await, [0, 1]);
    for (key, v) in [
        ("diff.algorithm", "histogram"),
        ("diff.context", "0"),
        ("core.bigFileThreshold", "1"),
        ("diff.orderFile", "o"),
    ] {
        r.write("o", "z\n");
        r.git(&["config", key, v]);
        assert_eq!(same(&r, key).await, [0, 0]);
        r.git(&["config", "--unset", key]);
    }
    let wt = r.path();
    let entries = status(&cli(), wt).await.unwrap();
    assert_eq!(records(wt, &entries, Side::Unstaged, false), (vec![], Rest::All), "another environment");
    let raw = unstaged_raw(&cli(), wt, &["a".into()], None).await.unwrap();
    assert_eq!(records(wt, &entries, Side::Unstaged, true), (raw, Rest::None));
}

/// The lines git leaves out of its search.
#[test]
fn a_line_that_comes_often_among_new_ones_is_gits_to_count() {
    let often = |times: &[usize]| left_out(times.iter().copied(), 16);
    assert!(often(&[0, 5, 0]) && often(&[0, 5, 6, 0]) && often(&[1, 0, 0, 5, 0]));
    assert!(!often(&[0, 4, 0]), "not often");
    assert!(!often(&[5, 0, 5]) && !often(&[0, 5, 1, 0]) && !often(&[0, 1, 5, 0]) && !often(&[]));
}
