use super::*;

/// How many git commands each operation may start, git's own children not counted. One costs 10 to 60 ms on Windows, and
/// these run on a click: a read asked twice shows here. Each row is one repository's steps, in order.
const CEILINGS: &[&[(&str, usize)]] = &[
    &[("push all", 3), ("undo", 5), ("redo", 3), ("pop", 14), ("undo", 6), ("redo", 15)],
    &[("push two lines", 5), ("apply", 5), ("drop", 4), ("undo", 4), ("redo", 4)],
    &[("push paths", 9), ("undo", 8), ("redo", 10)],
    &[("push staged", 14), ("undo", 13), ("redo", 15)],
    &[("push unstaged", 10), ("undo", 6), ("redo", 11), ("add staged", 22), ("undo", 13), ("redo", 23)],
    &[("push other", 10), ("add unstaged", 18), ("undo", 7), ("redo", 19), ("pop", 17)],
    &[("stage", 6), ("unstage", 5), ("discard", 13), ("commit", 4)],
];

#[tokio::test(flavor = "multi_thread")]
async fn a_stash_starts_few_git_processes() {
    let ran = CEILINGS.iter().map(|steps| tokio::spawn(run(steps)));
    let over: Vec<String> = futures_util::future::join_all(ran).await.into_iter().flat_map(Result::unwrap).collect();
    assert!(over.is_empty(), "more git processes than allowed:\n{}", over.join("\n"));
}

/// The steps that started more than they may, with what they started.
async fn run(steps: &[(&str, usize)]) -> Vec<String> {
    let env = WriteEnv::new();
    let api = &env.api;
    let r = mixed();
    let id = open(api, &r).await;
    let at = |mut params: serde_json::Value| {
        params["repo"] = json!(id);
        params["worktree"] = json!(wt(&r));
        params
    };
    let mut over = Vec::new();
    for (n, (step, max)) in steps.iter().enumerate() {
        let latest = r.try_git(&["rev-parse", "refs/stash"]).unwrap_or_default();
        let (method, params) = match *step {
            "push all" => ("stashPush", json!({"message": ""})),
            "push two lines" => ("stashPush", json!({"message": "one\n\ntwo"})),
            "push paths" => ("stashPush", json!({"message": "", "paths": ["m.txt", "s.txt", "n.txt"]})),
            "push staged" => ("stashPush", json!({"message": "", "paths": ["m.txt", "s.txt"], "part": "staged"})),
            "push unstaged" => ("stashPush", json!({"message": "", "paths": ["m.txt", "n.txt"], "part": "unstaged"})),
            "push other" => ("stashPush", json!({"message": "", "paths": ["o.txt", "d"], "part": "unstaged"})),
            "add staged" => ("stashPush", json!({"message": "", "paths": ["m.txt"], "part": "staged", "into": latest})),
            "add unstaged" => {
                ("stashPush", json!({"message": "", "paths": ["m.txt", "n.txt"], "part": "unstaged", "into": latest}))
            }
            "pop" | "apply" => ("stashApply", json!({"oid": latest, "pop": *step == "pop"})),
            "drop" => ("stashDrop", json!({"oid": latest})),
            "undo" | "redo" => (*step, json!({"entry": journal(api, id, &r).await[step]["entry"]})),
            "stage" => (*step, json!({"paths": ["u.txt"]})),
            "unstage" => (*step, json!({"paths": ["s.txt"]})),
            "discard" => (*step, json!({"scope": {"kind": "paths", "paths": ["d/x.txt"]}})),
            "commit" => {
                (*step, json!({"summary": "two", "description": "", "amend": false, "stageAll": false, "expect": {}}))
            }
            _ => unreachable!("{step}"),
        };
        let first = api.cli.log().next_id();
        let sent = send(api, json!({"method": method, "params": at(params)})).await;
        sent.unwrap_or_else(|e| panic!("{step} after {:?}: {e:?}", &steps[..n]));
        let ran: Vec<String> = api
            .cli
            .log()
            .entries()
            .iter()
            .filter(|e| e.id > first)
            .map(|e| format!("  {} ms  {}", e.duration_ms, e.args.join(" ")))
            .collect();
        if ran.len() > *max {
            let done: Vec<&str> = steps[..=n].iter().map(|(s, _)| *s).collect();
            over.push(format!("{}: {} of {max}\n{}", done.join(", "), ran.len(), ran.join("\n")));
        }
    }
    over
}
