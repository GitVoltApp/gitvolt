use super::*;
use crate::orbital::corpus::{Corpus, FEATURES, subject_ok};
use crate::orbital::history::{fast_import, read_marks};
use crate::orbital::releases::RELEASES;
use crate::orbital::story::{check, parse_features, plan};
use std::process::Command;

const CORPUS: &str = r#"#file src/lib.rs
#header v1 @start
//! Lib.
#const SPEED v1 @start
pub const SPEED: f32 = 10.0;
#const RANGE v1 @start
pub const RANGE: u32 = 400;
#item a v1 @start "Add a"
pub fn a() {}
#item b v1 @bee "Add b"
pub fn b() {}
#item b v2 @bee "Polish b"
pub fn b() {
    a();
}
#item c v1 @sea "Add c"
pub fn c() {}
#item d v1 @dee "Add d"
pub fn d() {}
#item d v2 @dee "Grow d"
pub fn d() {
    c();
}
#item e v1 @eel "Add e"
pub fn e() {}
#item e v2 @eel "Grow e"
pub fn e() {
    a();
}
#item f v1 @eff "Add f"
pub fn f() {}
#item g v1 @gee "Add g"
pub fn g() {}
#item g v2 @gee "Grow g"
pub fn g() {
    f();
}
#item g v3 @gee "Grow g more"
pub fn g() {
    f();
    e();
}
#item g v4 @gee "Finish g"
pub fn g() {
    f();
    e();
    d();
}
#item h v1 @long "Start h"
pub fn h() {}
#item h v2 @long "Grow h"
pub fn h() {
    a();
}
#item h v3 @long "Grow h again"
pub fn h() {
    a();
    b();
}
#file data/table.csv
#whole v1 @start "Add the table"
id,name,price,mass
fuel,Fuel cells,84,1.0
ice,Water ice,12,2.0
"#;
const FEATURES_T: &str = "start | chore | ilse | 1 | main | direct | Start\nbee | feature | teodor | 2 | main | merged | Add b\nsea | feature | wen | 2 | main | open | Add c\ndee | feature | noor | 3 | main | unpushed:1 | Add d\neel | feature | kasimir | 3 | main | remote-ahead:1 | Add e\neff | feature | rafe | 3 | main | draft | Add f\ngee | feature | wen | 4 | main | diverged | Add g\nlong | experiment | teodor | 2 | main | long-lived | Prototype h\n";

fn git(dir: &std::path::Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .envs(gitvolt_core::testing::isolated_git_env())
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap().trim_end().to_string()
}

fn build(seed: u64) -> (Vec<u8>, Outcome) {
    let corpus = Corpus::from_sources(&[("t.txt", CORPUS)]).unwrap();
    let messages = Messages::parse("[review-up]\nRaise {what} after review\n[review-down]\nLower {what} after review\n[tune-up]\nRaise {what} from {old} to {new}\n[tune-down]\nLower {what} from {old} to {new}\n[tune-cell]\nBalance: {row} {column} {old} → {new}\n[bump-dep]\nBump {dep} to {version}\n").unwrap();
    let mut rng = Rng::new(seed);
    let plans =
        plan(&corpus, &parse_features(FEATURES_T).unwrap(), &messages, &|_: &str, _| Rc::from(&b""[..]), &mut rng)
            .unwrap();
    let mut hist = History::new();
    let outcome = run(
        &plans,
        &Content { corpus: &corpus, sections: Default::default() },
        &messages,
        &mut hist,
        &mut rng,
        &[],
        60,
    );
    (hist.finish(), outcome)
}

fn import(stream: &[u8]) -> (tempfile::TempDir, std::collections::HashMap<u32, String>) {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q", "-b", "main"]);
    let marks = dir.path().join("marks");
    fast_import(&dir.path().join(".git"), stream, Some(&marks)).unwrap();
    let m = read_marks(&marks);
    (dir, m)
}

/// Every commit after its parents and within the two years.
fn assert_dates(dir: &std::path::Path) {
    let log = git(dir, &["log", "--all", "--format=%H %ct %P"]);
    let times: std::collections::HashMap<&str, i64> = log
        .lines()
        .map(|l| {
            let f: Vec<&str> = l.split(' ').collect();
            (f[0], f[1].parse().unwrap())
        })
        .collect();
    for l in log.lines() {
        let f: Vec<&str> = l.split(' ').collect();
        let t: i64 = f[1].parse().unwrap();
        assert!((START..=END).contains(&t), "{l}");
        for p in &f[2..] {
            assert!(times[p] <= t, "{} is older than its parent {p}", f[0]);
        }
    }
}

#[test]
fn branches_merge_like_gitlab_and_end_as_their_fates_say() {
    let (stream, outcome) = build(7);
    let (dir, _) = import(&stream);
    let d = dir.path();
    let merge = git(d, &["log", "--merges", "--first-parent", "--format=%B", "main", "--grep=feature/bee"]);
    assert!(merge.starts_with("Merge branch 'feature/bee' into 'main'\n\nAdd b\n\n"), "{merge}");
    assert!(merge.contains("See merge request orbital/orbital!"), "{merge}");
    let heads = git(d, &["for-each-ref", "--format=%(refname)", "refs/heads", "refs/remotes"]);
    assert!(!heads.contains("feature/bee"), "merged branches are deleted");
    for b in ["feature/sea", "feature/dee", "feature/eel", "feature/eff", "feature/gee", "experiment/long"] {
        assert!(
            heads.contains(&format!("refs/heads/{b}")) && heads.contains(&format!("refs/remotes/origin/{b}")),
            "{b}"
        );
    }
    let lr = |b: &str| git(d, &["rev-list", "--left-right", "--count", &format!("{b}...origin/{b}")]);
    assert_eq!(lr("main"), "0\t0");
    assert_eq!(lr("feature/sea"), "0\t0");
    assert_eq!(lr("feature/dee"), "1\t0", "unpushed");
    assert_eq!(lr("feature/eel"), "0\t1", "teammate pushed");
    assert_eq!(lr("feature/gee"), "1\t2", "diverged");
    assert!(git(d, &["log", "--format=%s", "experiment/long"]).contains("Merge branch 'main' into experiment/long"));
    let states: Vec<(String, MrState)> = outcome.mrs.iter().map(|m| (m.source.clone(), m.state)).collect();
    assert!(states.contains(&("feature/bee".into(), MrState::Merged)));
    assert!(states.contains(&("feature/eff".into(), MrState::Draft)));
    assert!(states.contains(&("feature/gee".into(), MrState::Opened)));
    assert!(!states.iter().any(|(s, _)| s == "experiment/long" || s == "chore/start"));
    let iids: Vec<u32> = outcome.mrs.iter().map(|m| m.iid).collect();
    assert_eq!(iids, (1..=iids.len() as u32).collect::<Vec<_>>());
}

#[test]
fn fillers_tune_constants_and_cells_on_main_and_the_count_is_met() {
    let (stream, outcome) = build(7);
    let (dir, _) = import(&stream);
    let d = dir.path();
    assert_eq!(outcome.commits, git(d, &["rev-list", "--all", "--count"]).parse::<usize>().unwrap());
    assert!((55..=70).contains(&outcome.commits), "{} commits for a target of 60", outcome.commits);
    let subjects = git(d, &["log", "--format=%s", "main"]);
    assert!(subjects.lines().any(|s| s.starts_with("Raise the ") || s.starts_with("Lower the ")), "{subjects}");
    assert!(subjects.lines().any(|s| s.starts_with("Balance: ")), "{subjects}");
    let table = git(d, &["log", "-p", "--format=", "main", "--", "data/table.csv"]);
    assert!(table.contains("-fuel,") || table.contains("-ice,"), "a cell changed: {table}");
}

#[test]
fn every_commit_is_dated_after_its_parents_and_within_the_two_years() {
    let (stream, _) = build(3);
    let (dir, _) = import(&stream);
    assert_dates(dir.path());
}

#[test]
fn the_same_seed_gives_the_same_stream() {
    assert_eq!(build(11).0, build(11).0);
    assert_ne!(build(11).0, build(12).0);
}

/// `token` in `text` as a whole number or word: `300.0` in `due(300.0)`, not in `1300.0`.
fn has_token(text: &str, token: &str) -> bool {
    let b = text.as_bytes();
    let part = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b'.';
    text.match_indices(token).any(|(s, _)| {
        let e = s + token.len();
        (s == 0 || !part(b[s - 1])) && (e >= b.len() || !part(b[e]))
    })
}

fn stub(path: &str, v: u16) -> Rc<[u8]> {
    Rc::from(format!("{path} v{v}\n").into_bytes())
}

/// The real history, the special branches included: every commit on every branch builds (the
/// story's check, so main builds after every merge), dates hold (after the parents, within the
/// two years, each devlog entry on or after its own date) and subjects keep the house style.
#[test]
fn the_real_schedule_builds_at_every_commit_and_keeps_its_dates() {
    let corpus = Corpus::load();
    let messages = Messages::load();
    // The build's own stream of choices, so this is the history `orbital::build` writes.
    let mut rng = crate::orbital::history_rng();
    let mut plans = plan(&corpus, &parse_features(FEATURES).unwrap(), &messages, &stub, &mut rng).unwrap();
    crate::orbital::specials::apply(&mut plans, &corpus).unwrap();
    let renders = check::Renders::default();
    let mut problems: BTreeMap<String, String> = BTreeMap::new();
    let mut hist = History::new();
    let content = Content { corpus: &corpus, sections: Default::default() };
    // The story's own steps, main's side of the special branches included: only fillers and
    // the reviews' tunes are held to the pins (the specials' tunes are designed to keep their
    // tests).
    let review =
        |s: &Step| s.edits.iter().any(|e| e.key.contains("#const:") && matches!(e.value, Some(Value::Tuned(..))));
    let subjects: BTreeSet<String> = plans
        .iter()
        .flat_map(|p| {
            p.steps
                .iter()
                .filter(|s| !review(s))
                .chain(p.forced_main.as_ref().map(|f| &f.2))
                .map(|s| s.message.lines().next().unwrap_or("").to_string())
        })
        .collect();
    let mut last: BTreeMap<String, Snapshot> = BTreeMap::new();
    let mut pinned_tunes: Vec<String> = Vec::new();
    let outcome = run_observed(
        &plans,
        &content,
        &messages,
        &mut hist,
        &mut rng,
        &RELEASES,
        TARGET_COMMITS,
        &mut |branch, snap, message| {
            // A filler never retunes a constant whose value a test in effect writes (in the
            // crate's test modules, before the tune), nor one a test in effect names (in any
            // crate's).
            let subject = message.lines().next().unwrap_or("");
            if !subjects.contains(subject)
                && !subject.starts_with("Merge branch ")
                && let Some(prev) = last.get(branch).or_else(|| last.get("main"))
            {
                let tests: Vec<(String, String)> = prev
                    .paths()
                    .into_iter()
                    .filter(|p| p.ends_with(".rs"))
                    .filter_map(|p| {
                        let text = String::from_utf8_lossy(&content.render(&p, prev)?).into_owned();
                        let at = text.find("#[cfg(test)]")?;
                        Some((p, text[at..].to_string()))
                    })
                    .collect();
                for (k, v) in snap.keys().filter(|(k, _)| k.contains("#const:")) {
                    let Some((_, old)) = const_literal(&content, k, prev).filter(|_| prev.get(k) != Some(v)) else {
                        continue;
                    };
                    let (krate, name) = (crate_dir(path_of(k)), k.rsplit_once("#const:").map_or("", |x| x.1));
                    if tests.iter().any(|(p, t)| p.starts_with(krate) && has_token(t, &old)) {
                        pinned_tunes.push(format!("{subject:?} on {branch}: {k} was {old}"));
                    }
                    if let Some((p, _)) = tests.iter().find(|(_, t)| has_token(t, name)) {
                        pinned_tunes.push(format!("{subject:?} on {branch}: {k}, named by a test in {p}"));
                    }
                }
            }
            last.insert(branch.to_string(), snap.clone());
            for p in check::problems(&corpus, snap, &renders, None) {
                problems.entry(p).or_insert_with(|| branch.to_string());
            }
            // The workspace lists exactly the dependencies its crates take from it.
            if snap.get("Cargo.toml#version").is_some() {
                let used: BTreeSet<String> = snap
                    .paths()
                    .iter()
                    .filter(|p| releases::is_member_manifest(p))
                    .flat_map(|p| releases::workspace_deps(&String::from_utf8_lossy(&content.render(p, snap).unwrap())))
                    .collect();
                let listed: BTreeSet<String> =
                    snap.keys().filter_map(|(k, _)| k.strip_prefix("Cargo.toml#dep:")).map(str::to_string).collect();
                if used != listed {
                    problems
                        .entry(format!("DEPS the workspace lists {listed:?}, its crates use {used:?}"))
                        .or_insert_with(|| branch.to_string());
                }
            }
        },
    );
    assert!(pinned_tunes.is_empty(), "fillers retuned constants a test asserts:\n  {}", pinned_tunes.join("\n  "));
    let found: Vec<String> = problems.iter().map(|(p, b)| format!("{p} (first on {b})")).collect();
    assert!(found.is_empty(), "commits that don't build ({}):\n  {}", found.len(), found.join("\n  "));

    let (dir, shas) = import(&hist.finish());
    let d = dir.path();
    assert_eq!(outcome.commits, git(d, &["rev-list", "--all", "--count"]).parse::<usize>().unwrap());
    assert_dates(d);

    // The special branches, as git sees them. Merging the fuel rework into main conflicts in a
    // text, a table and a binary file, and only there.
    let merge_tree = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(d)
            .args(["merge-tree", "--write-tree", "--name-only", "--no-messages"])
            .args(args)
            .envs(gitvolt_core::testing::isolated_git_env())
            .output()
            .unwrap();
        assert!(
            out.status.code().is_some_and(|c| c < 2),
            "git merge-tree {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let text = String::from_utf8(out.stdout).unwrap();
        let mut lines = text.lines().filter(|l| !l.is_empty()).map(String::from);
        (out.status.code() == Some(1), lines.next().unwrap(), lines.collect::<Vec<_>>())
    };
    let (conflicts, _, paths) = merge_tree(&["main", "balance/fuel-rework"]);
    assert!(conflicts);
    assert_eq!(
        paths,
        ["assets/data/economy/commodities.csv", "assets/ui/icons/fuel.png", "crates/orbital-core/src/ship.rs"]
    );
    // Rebasing the HUD polish onto main: its first commit applies as it is, and the WIP then
    // stops on the margin main changed under it. Moving the colour tweak above the WIP stops
    // too; the fixup moves up cleanly.
    let c: Vec<String> =
        git(d, &["rev-list", "--reverse", "main..feature/hud-polish"]).lines().map(String::from).collect();
    assert_eq!(c.len(), 7);
    let pick = |onto: &str, commit: &str| {
        let (conflicts, tree, paths) = merge_tree(&["--merge-base", &format!("{commit}^"), onto, commit]);
        (conflicts.then_some(paths), tree)
    };
    let (stops, tree) = pick("main", &c[0]);
    assert_eq!(stops, None, "the first commit onto main");
    let first = git(d, &["commit-tree", &tree, "-p", "main", "-m", "Draw the HUD gauges with a shared frame"]);
    assert_eq!(pick(&first, &c[1]).0, Some(vec!["crates/orbital-game/src/hud.rs".to_string()]), "the WIP after it");
    assert_eq!(
        pick(&c[0], &c[5]).0,
        Some(vec!["crates/orbital-game/src/hud_gauges.rs".to_string()]),
        "the colour tweak above the WIP"
    );
    assert_eq!(pick(&c[0], &c[3]).0, None, "the fixup after the commit it fixes");
    for s in git(d, &["log", "--all", "--format=%s"]).lines() {
        subject_ok(s).unwrap_or_else(|e| panic!("{e}"));
    }
    let added = git(
        d,
        &["log", "--all", "--diff-filter=A", "--date=short", "--format=@%H %ad", "--name-only", "--", "docs/devlog/"],
    );
    let mut entries = 0;
    let mut at = ("", "");
    for l in added.lines().filter(|l| !l.is_empty()) {
        if let Some(c) = l.strip_prefix('@') {
            at = c.split_once(' ').unwrap();
            continue;
        }
        let text = git(d, &["show", &format!("{}:{l}", at.0)]);
        let Some(date) = text.lines().find_map(|x| x.strip_prefix("date: ")).filter(|x| !x.trim().is_empty()) else {
            continue;
        };
        let day = |s: &str| {
            let f: Vec<u32> = s.trim().split('-').map(|x| x.parse().unwrap()).collect();
            unix(i64::from(f[0]), f[1], f[2], 0, 0) / 86_400
        };
        assert!(date.trim() <= at.1, "{l} is dated {date} but added on {}", at.1);
        assert!(day(at.1) - day(date) <= 14, "{l} is dated {date} but added on {}, more than two weeks later", at.1);
        entries += 1;
    }
    assert!(entries >= 24, "{entries} devlog entries checked");

    // Fillers (commits no feature plans): at most a quarter of main's first-parent line, two a
    // day at most, mostly in the playtests before releases.
    let releases: Vec<String> = RELEASES.iter().map(|r| format!("Release v{}", r.version)).collect();
    let planned: BTreeSet<&str> = plans
        .iter()
        .flat_map(|p| p.steps.iter().map(|s| s.message.lines().next().unwrap_or("")))
        .chain(releases.iter().map(String::as_str))
        .collect();
    let fillers: Vec<(i64, String)> = git(d, &["log", "--all", "--no-merges", "--format=%ct %s"])
        .lines()
        .filter_map(|l| l.split_once(' '))
        .filter(|(_, s)| !planned.contains(s))
        .map(|(t, s)| (t.parse().unwrap(), s.to_string()))
        .collect();
    let main_line = git(d, &["log", "--first-parent", "--no-merges", "--format=%s", "main"]);
    let direct = main_line.lines().filter(|s| !planned.contains(s)).count();
    let first_parent_all = git(d, &["rev-list", "--count", "--first-parent", "main"]).parse::<usize>().unwrap();
    let mut per_day: BTreeMap<i64, usize> = BTreeMap::new();
    for (t, _) in &fillers {
        *per_day.entry(t.div_euclid(86_400)).or_default() += 1;
    }
    let busiest = per_day.values().max().copied().unwrap_or(0);
    let windows = playtests(&RELEASES);
    let in_playtests =
        fillers.iter().filter(|(t, _)| windows.iter().any(|&(a, b)| (a - 86_400..=b + 86_400).contains(t))).count();
    let balance = outcome.mrs.iter().filter(|m| m.source.starts_with("balance/playtest-")).count();
    eprintln!(
        "{} fillers: {direct} on main ({first_parent_all} first-parent), {} in {balance} balance passes; {in_playtests} in the playtests; at most {busiest} a day",
        fillers.len(),
        fillers.len() - direct
    );
    assert!(direct * 4 <= first_parent_all, "{direct} fillers of {first_parent_all} first-parent commits");
    assert!(busiest <= 2, "{busiest} fillers on one day");
    assert!(in_playtests * 2 >= fillers.len(), "{in_playtests} of {} fillers in the playtests", fillers.len());
    assert!(balance >= 2 * windows.len() - 2, "{balance} balance passes for {} playtests", windows.len());

    // A branch's own commits are at least half an hour apart, even near the end. (A release
    // branch's merge back brings several fix branches' commits, side by side.)
    for m in outcome.mrs.iter().filter(|m| !m.source.starts_with("release/")) {
        let range = match m.merged {
            Some((_, mark)) => format!("{0}^1..{0}^2", shas[&mark]),
            None => format!("main..{}", m.source),
        };
        let mut times: Vec<i64> =
            git(d, &["log", "--no-merges", "--format=%ct", &range]).lines().map(|x| x.parse().unwrap()).collect();
        times.sort_unstable();
        for w in times.windows(2) {
            assert!(w[1] - w[0] >= 1_800, "{}: two commits {} minutes apart", m.source, (w[1] - w[0]) / 60);
        }
    }

    // The shape, for the record.
    let main = git(d, &["rev-list", "--count", "main"]).parse::<usize>().unwrap();
    let first_parent = git(d, &["rev-list", "--count", "--first-parent", "main"]).parse::<usize>().unwrap();
    let merges = git(d, &["rev-list", "--count", "--merges", "--first-parent", "main"]).parse::<usize>().unwrap();
    let branches = git(d, &["for-each-ref", "--format=%(refname)", "refs/heads"]).lines().count();
    let span = git(d, &["log", "--all", "--format=%cs"]);
    let (first, last) = (span.lines().min().unwrap().to_string(), span.lines().max().unwrap().to_string());
    let mut edges: Vec<(i64, i32)> = Vec::new();
    for m in &outcome.mrs {
        edges.push((m.created, 1));
        edges.push((m.merged.map_or(END, |x| x.0), -1));
    }
    edges.sort_unstable();
    let mut open = 0;
    let in_flight = edges.iter().map(|e| {
        open += e.1;
        open
    });
    let most = in_flight.max().unwrap_or(0);
    let merged = outcome.mrs.iter().filter(|m| m.state == MrState::Merged).count();
    eprintln!(
        "{} commits; main {main} ({first_parent} first-parent, {merges} merges); {} MRs ({merged} merged), at most {most} open at once; {branches} local branches; {first} to {last}",
        outcome.commits,
        outcome.mrs.len()
    );
    assert!(merges >= 100 && first_parent > merges, "merge commits and direct commits on main");
    assert!(most >= 3, "branches run alongside each other ({most} at most)");
    // Waiting on each other, features start late; not so late the roadmap stops making sense.
    let mut late: Vec<(i64, &str)> = outcome
        .mrs
        .iter()
        .filter_map(|m| {
            let p = plans.iter().find(|p| p.feature.branch() == m.source)?;
            Some(((m.created - milestone_start(p.feature.milestone + 1)) / 86_400, m.source.as_str()))
        })
        .collect();
    late.sort_unstable();
    let worst = *late.last().unwrap();
    eprintln!(
        "MRs opened after their milestone ended: {} of {}, the latest {} days ({})",
        late.iter().filter(|l| l.0 > 0).count(),
        late.len(),
        worst.0,
        worst.1
    );
    assert!(worst.0 <= 45, "{} opens {} days after its milestone", worst.1, worst.0);
}

/// A long-lived branch and main both add `mod` lines to one header: each pull keeps both
/// sides' lines, even when main hasn't changed since the last pull, and so does a later step
/// on the branch that sets the header again.
#[test]
fn pulls_merge_a_header_both_sides_changed() {
    let text = "#file crates/g/src/main.rs\n#header v1 @x\n//! G.\n\nmod a;\n#header v2 @x \"Add net\"\n//! G.\n\nmod a;\nmod net;\n#header v3 @x \"Add hud\"\n//! G.\n\nmod a;\nmod hud;\n#item main v1 @x \"Start\"\nfn main() {}\n";
    let corpus = Corpus::from_sources(&[("t.txt", text)]).unwrap();
    let content = Content { corpus: &corpus, sections: Default::default() };
    let messages = Messages::parse("[tune-up]\nRaise {what}\n").unwrap();
    let mut hist = History::new();
    let mut tl = Timeline {
        content: &content,
        messages: &messages,
        hist: &mut hist,
        branches: BTreeMap::new(),
        mrs: Vec::new(),
        commits: Vec::new(),
        observe: &mut |_, _, _| {},
        root: Vec::new(),
        pins: Pins::default(),
    };
    let header = |n: u16| Edit::set("crates/g/src/main.rs#header", Value::Version(n));
    let who = person("teodor");
    tl.branches.insert("main".into(), Branch::new(0, Snapshot::default()));
    tl.commit(
        "main",
        &Step::new("Start", vec![header(1), Edit::set("crates/g/src/main.rs#item:main", Value::Version(1))]),
        who,
        START,
    );
    let main = &tl.branches["main"];
    tl.branches.insert("experiment/net".into(), Branch::new(main.tip, main.state.clone()));
    tl.commit("experiment/net", &Step::new("Add net", vec![header(2)]), who, START + 60);
    tl.commit("main", &Step::new("Add hud", vec![header(3)]), who, START + 120);
    let mods = |tl: &Timeline, b: &str| {
        let text =
            String::from_utf8(content.render("crates/g/src/main.rs", &tl.branches[b].state).unwrap().to_vec()).unwrap();
        text.lines().filter(|l| l.starts_with("mod ")).map(str::to_string).collect::<Vec<_>>()
    };
    tl.pull_main("experiment/net", who, START + 180);
    assert_eq!(mods(&tl, "experiment/net"), ["mod a;", "mod hud;", "mod net;"]);
    tl.pull_main("experiment/net", who, START + 240);
    assert_eq!(mods(&tl, "experiment/net"), ["mod a;", "mod hud;", "mod net;"]);
    let more =
        Edit::set("crates/g/src/main.rs#header", Value::Tuned(2, Rc::from("//! G.\n\nmod a;\nmod lobby;\nmod net;\n")));
    tl.commit("experiment/net", &Step::new("Add the lobby", vec![more]), who, START + 300);
    assert_eq!(mods(&tl, "experiment/net"), ["mod a;", "mod hud;", "mod lobby;", "mod net;"]);
    assert_eq!(mods(&tl, "main"), ["mod a;", "mod hud;"]);
}
