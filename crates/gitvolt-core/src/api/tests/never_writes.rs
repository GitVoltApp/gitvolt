use super::*;

/// Every file under `.git` but objects: what a read must never change. An index counts by
/// its entries (path, mode, blob, stage): a read may refresh its stat info, as git does.
fn repo_bytes(r: &TestRepo) -> Vec<(String, Vec<u8>)> {
    fn index_entries(p: &Path) -> Vec<u8> {
        let index = gix::index::File::at(p, gix::hash::Kind::Sha1, false, Default::default()).unwrap();
        let mut out = Vec::new();
        for e in index.entries() {
            out.extend(format!("{:o} {} {} {}\n", e.mode.bits(), e.id, e.stage_raw(), e.path(&index)).into_bytes());
        }
        out
    }
    fn walk(dir: &Path, base: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        let mut entries: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()).collect();
        entries.sort();
        for p in entries {
            let rel = p.strip_prefix(base).unwrap().display().to_string();
            if rel == "objects" || rel.ends_with(".lock") {
                continue;
            }
            if p.is_dir() {
                walk(&p, base, out);
            } else if rel == "index" || rel.ends_with("/index") {
                out.push((rel, index_entries(&p)));
            } else {
                out.push((rel, std::fs::read(&p).unwrap()));
            }
        }
    }
    let git = r.path().join(".git");
    let mut out = Vec::new();
    walk(&git, &git, &mut out);
    out
}

/// Every path under `.git/objects`, which `repo_bytes` leaves out: a read that writes an
/// object (a tree, a commit) adds one.
fn object_files(r: &TestRepo) -> Vec<String> {
    fn walk(dir: &Path, base: &Path, out: &mut Vec<String>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            out.push(p.strip_prefix(base).unwrap().display().to_string());
            if p.is_dir() {
                walk(&p, base, out);
            }
        }
    }
    let objects = r.path().join(".git/objects");
    let mut out = Vec::new();
    walk(&objects, &objects, &mut out);
    out.sort();
    out
}

/// Run against `fixtures::basic` (feature/login, v1.0).
fn read_samples(id: u32, r: &TestRepo) -> Vec<serde_json::Value> {
    let login = r.git(&["rev-parse", "feature/login"]);
    let head = r.git(&["rev-parse", "HEAD"]);
    let wt = crate::platform::fs::canonicalize(r.path()).unwrap().display().to_string();
    let root = r.root().display().to_string();
    use serde_json::json;
    let review_comment = json!({"anchor": {"path": "a.txt", "oldPath": "a.txt", "start": null, "end": {"kind": "added", "oldLine": 1, "newLine": 1}}, "body": "x", "refs": {"baseSha": "b", "startSha": "b", "headSha": "h"}});
    vec![
        json!({"method": "forgeMrList", "params": {"repo": id, "filter": "all"}}),
        json!({"method": "forgeBranchMrs", "params": {"repo": id, "refs": ["refs/remotes/origin/main"]}}),
        json!({"method": "forgeCommitPipelines", "params": {"repo": id, "shas": [head], "ask": "due"}}),
        json!({"method": "forgeCachedMrs", "params": {"repo": id, "refs": ["refs/remotes/origin/main"], "filter": "all"}}),
        json!({"method": "forgeMrDetail", "params": {"repo": id, "number": 1}}),
        json!({"method": "forgeMrCard", "params": {"repo": id, "number": 1}}),
        json!({"method": "forgeRefresh", "params": {"repo": id}}),
        json!({"method": "forgeMrDiscussions", "params": {"repo": id, "number": 1}}),
        json!({"method": "forgeProjectByPath", "params": {"repo": id, "path": "group/project"}}),
        json!({"method": "forgeReply", "params": {"repo": id, "number": 1, "discussion": null, "body": "x"}}),
        json!({"method": "forgeApprove", "params": {"repo": id, "number": 1}}),
        json!({"method": "forgeRequestChanges", "params": {"repo": id, "number": 1, "body": "x"}}),
        json!({"method": "forgeMerge", "params": {"repo": id, "number": 1, "options": {"method": null, "squash": null, "deleteSourceBranch": null, "expectedSha": null}}}),
        json!({"method": "forgeEditMr", "params": {"repo": id, "number": 1, "edit": {"title": "t", "description": null, "labels": null}}}),
        json!({"method": "forgeSetDraft", "params": {"repo": id, "number": 1, "draft": true}}),
        json!({"method": "forgeSetAutoMerge", "params": {"repo": id, "number": 1, "options": {"method": null, "squash": null, "deleteSourceBranch": null, "expectedSha": null}}}),
        json!({"method": "forgeCancelAutoMerge", "params": {"repo": id, "number": 1}}),
        json!({"method": "forgeUpdateBranch", "params": {"repo": id, "number": 1, "how": "rebaseSkipCi", "expectedSha": null}}),
        json!({"method": "forgeReview", "params": {"repo": id, "number": 1, "review": {"event": "comment", "body": "x"}}}),
        json!({"method": "forgePeopleLimits", "params": {"repo": id, "remote": "origin"}}),
        json!({"method": "forgeSetSubscribed", "params": {"repo": id, "number": 1, "on": true}}),
        json!({"method": "forgeReact", "params": {"repo": id, "number": 1, "note": {"discussion": "d1", "note": "1"}, "name": "thumbsup", "on": true}}),
        json!({"method": "forgeEditNote", "params": {"repo": id, "number": 1, "note": {"discussion": "d1", "note": "1"}, "body": "x"}}),
        json!({"method": "forgeDeleteNote", "params": {"repo": id, "number": 1, "note": {"discussion": "d1", "note": "1"}}}),
        json!({"method": "forgeResolve", "params": {"repo": id, "number": 1, "discussion": "d1", "resolved": true}}),
        json!({"method": "mergeBase", "params": {"repo": id, "a": r.git(&["rev-parse", "HEAD"]), "b": r.git(&["rev-parse", "HEAD~1"])}}),
        json!({"method": "rangeCommits", "params": {"repo": id, "base": r.git(&["rev-parse", "HEAD~1"]), "tip": r.git(&["rev-parse", "HEAD"]), "limit": 1000}}),
        // --- review comments ---
        json!({"method": "forgeReviewDiff", "params": {"repo": id, "number": 1}}),
        json!({"method": "forgeReviewDrafts", "params": {"repo": id, "number": 1}}),
        json!({"method": "forgeAddDraft", "params": {"repo": id, "number": 1, "comment": review_comment.clone()}}),
        json!({"method": "forgeEditDraft", "params": {"repo": id, "number": 1, "id": "1", "body": "x"}}),
        json!({"method": "forgeDeleteDraft", "params": {"repo": id, "number": 1, "id": "1"}}),
        json!({"method": "forgeSubmitReview", "params": {"repo": id, "number": 1, "review": {"event": "comment", "body": "x"}}}),
        json!({"method": "forgeDiscardReview", "params": {"repo": id, "number": 1}}),
        json!({"method": "forgeCommentNow", "params": {"repo": id, "number": 1, "comment": review_comment}}),
        // --- end review comments ---
        json!({"method": "forgeImage", "params": {"repo": id, "url": "https://github.com/user-attachments/assets/1b2c3d4e-0000-4000-8000-00000000abcd", "userAllowed": false}}),
        json!({"method": "forgeVideo", "params": {"repo": id, "url": "https://github.com/user-attachments/assets/1b2c3d4e-0000-4000-8000-00000000abcd", "userAllowed": false}}),
        json!({"method": "forgeOpenVideo", "params": {"repo": id, "url": "https://github.com/user-attachments/assets/1b2c3d4e-0000-4000-8000-00000000abcd", "userAllowed": false}}),
        json!({"method": "forgeCreateContext", "params": {"repo": id, "remote": "origin", "sourceRemote": "origin", "branch": "main", "target": "main"}}),
        json!({"method": "forgeSearchUsers", "params": {"repo": id, "remote": "origin", "query": ""}}),
        json!({"method": "forgeLabels", "params": {"repo": id, "remote": "origin", "query": ""}}),
        json!({"method": "forgeCreateMr", "params": {"repo": id, "remote": "origin", "req": {"source": {"project": "p", "branch": "main"}, "targetBranch": "main", "title": "t", "description": "", "draft": false, "reviewers": [], "assignees": [], "labels": [], "squash": null, "deleteSourceBranch": null}}}),
        json!({"method": "forgeCompleteCreate", "params": {"repo": id, "remote": "origin", "number": 1, "req": {"source": {"project": "p", "branch": "main"}, "targetBranch": "main", "title": "t", "description": "", "draft": false, "reviewers": [], "assignees": [], "labels": [], "squash": null, "deleteSourceBranch": null}, "parts": ["labels"]}}),
        json!({"method": "forgeStack", "params": {"repo": id, "branches": ["feature/login"], "base": "main", "baseRef": "refs/heads/main"}}),
        json!({"method": "forgeSyncStack", "params": {"repo": id, "branches": ["feature/login"], "base": "main"}}),
        json!({"method": "forgeRetarget", "params": {"repo": id, "number": 1, "target": "main"}}),
        json!({"method": "forgeAccounts"}),
        json!({"method": "addForgeAccount", "params": {"host": "gitlab.example.com", "kind": "gitlab", "token": "glpat-FAKE-never-sent"}}),
        json!({"method": "removeForgeAccount", "params": {"host": "gitlab.example.com"}}),
        json!({"method": "forgeTokenPage", "params": {"host": "gitlab.example.com", "kind": "gitlab"}}),
        json!({"method": "detectForge", "params": {"host": "https://codeberg.org/"}}),
        json!({"method": "forgeRepoProjects", "params": {"repo": id, "refresh": false}}),
        json!({"method": "forgeProjectSettings", "params": {"repo": id, "remote": "origin"}}),
        json!({"method": "forgeForks", "params": {"repo": id, "remote": "origin"}}),
        json!({"method": "openRepo", "params": {"path": wt}}),
        json!({"method": "logFrontend", "params": {"level": "info", "message": "x", "stack": null}}),
        json!({"method": "setDebugLogging", "params": {"debug": false}}),
        json!({"method": "logsDir"}),
        json!({"method": "fontFamilies", "params": {"refresh": false}}),
        json!({"method": "stagingState", "params": {"repo": id, "worktree": wt}}),
        json!({"method": "diagnostics", "params": {"ui": {"userAgent": "t", "settings": {}}}}),
        json!({"method": "openLogsFolder"}),
        json!({"method": "graph", "params": {"repo": id, "limit": null}}),
        // --- branch presets ---
        json!({"method": "graph", "params": {"repo": id, "limit": null, "view": {"rules": [], "otherwise": "collapse", "foldMerged": true, "ghostLines": true}}}),
        json!({"method": "graphReveal", "params": {"repo": id, "limit": null, "view": {"rules": [], "otherwise": "collapse", "foldMerged": true, "ghostLines": true}, "key": "branch:feature/login", "below": false}}),
        json!({"method": "branchPresetPreview", "params": {"repo": id, "limit": null, "view": {"rules": [{"action": "hide", "matcher": {"kind": "commitsBy", "author": {"kind": "me"}}}], "otherwise": "show", "foldMerged": false, "ghostLines": false}}}),
        json!({"method": "graphHiddenOwner", "params": {"repo": id, "limit": null, "view": {"rules": [], "otherwise": "hide", "foldMerged": false, "ghostLines": true}, "sha": login}}),
        // --- end branch presets ---
        json!({"method": "commandLog"}),
        json!({"method": "requestLog"}),
        json!({"method": "launchRepo"}),
        json!({"method": "takeOpenRequests"}),
        json!({"method": "commitMessage", "params": {"repo": id, "id": head}}),
        json!({"method": "commitDetails", "params": {"repo": id, "id": head}}),
        json!({"method": "remotes", "params": {"repo": id}}),
        json!({"method": "forgeFacts", "params": {"repo": id, "ask": {"fact": "badgeRefs", "refs": ["refs/heads/main"]}}}),
        json!({"method": "forgeFacts", "params": {"repo": id, "ask": {"fact": "filesHere", "base": "HEAD~1", "head": "HEAD"}}}),
        json!({"method": "fileList", "params": {"repo": id, "spec": {"kind": "wip", "worktree": wt, "staged": false}}}),
        json!({"method": "fileList", "params": {"repo": id, "spec": {"kind": "wip", "worktree": wt, "staged": true}}}),
        json!({"method": "diffContents", "params": {"repo": id, "path": "file_1.txt", "old": {"kind": "absent"}, "new": {"kind": "worktree", "worktree": wt}, "force": false}}),
        json!({"method": "hexDump", "params": {"repo": id, "path": "file_1.txt", "old": {"kind": "absent"}, "new": {"kind": "worktree", "worktree": wt}}}),
        json!({"method": "blobBytes", "params": {"repo": id, "path": "file_1.txt", "side": {"kind": "worktree", "worktree": wt}}}),
        json!({"method": "treeFiles", "params": {"repo": id, "id": head}}),
        json!({"method": "worktreeFiles", "params": {"repo": id, "worktree": wt}}),
        json!({"method": "worktreePathKind", "params": {"repo": id, "worktree": wt, "path": "a.txt"}}),
        json!({"method": "peekRepo", "params": {"path": wt}}),
        json!({"method": "signature", "params": {"repo": id, "id": head}}),
        json!({"method": "avatar", "params": {"email": "ada@example.com"}}),
        // --- GitHub commit-author avatars ---
        json!({"method": "avatar", "params": {"email": "ada@example.com", "repo": id}}),
        // --- end GitHub commit-author avatars ---
        json!({"method": "forgeAvatarImage", "params": {"url": "https://avatars.githubusercontent.com/u/1?v=4"}}),
        json!({"method": "openUrl", "params": {"url": "https://example.com"}}),
        json!({"method": "listOpeners"}),
        json!({"method": "listOpenersFor", "params": {"repo": id}}),
        // git: a program every machine running these tests has (`code` may be missing).
        json!({"method": "validateEditorTemplate", "params": {"template": "git {file}"}}),
        json!({"method": "openIn", "params": {"repo": id, "worktree": wt, "path": "file_1.txt", "line": null, "opener": "none", "source": null, "fallback": null}}),
        json!({"method": "openFolder", "params": {"repo": id, "worktree": wt, "path": null, "opener": "none"}}),
        json!({"method": "loadState"}),
        json!({"method": "saveSettings", "params": {"settings": {}}}),
        json!({"method": "saveProfile", "params": {"profile": {}}}),
        json!({"method": "createProfile", "params": {"name": "p", "color": "#336699"}}),
        json!({"method": "switchProfile", "params": {"id": "none"}}),
        json!({"method": "deleteProfile", "params": {"id": "none"}}),
        json!({"method": "authAnswer", "params": {"prompt": 1, "answer": null}}),
        json!({"method": "authUseSsh", "params": {"prompt": 1}}),
        json!({"method": "cancelOp", "params": {"op": 1}}),
        json!({"method": "repoInfo", "params": {"repo": id}}),
        json!({"method": "submodules", "params": {"repo": id, "worktree": wt}}),
        json!({"method": "commitIdentity", "params": {"repo": id, "worktree": wt}}),
        json!({"method": "sidebar", "params": {"repo": id}}),
        json!({"method": "gitflowFinishedTag", "params": {"repo": id, "branch": "release/1.0"}}),
        json!({"method": "lastPush", "params": {"repo": id, "remoteRef": "refs/remotes/origin/main"}}),
        json!({"method": "appInfo"}),
        // Updates: no source in a test `Api`, so all but status and cancel refuse.
        json!({"method": "updateStatus"}),
        json!({"method": "updateCheck"}),
        json!({"method": "updateDownload"}),
        json!({"method": "updateCancel"}),
        json!({"method": "updateInstall"}),
        json!({"method": "updateRestart"}),
        json!({"method": "relaunchApp"}),
        json!({"method": "pickFolder", "params": {"start": null}}),
        // No picker in a test `Api`: nothing is picked, nothing written.
        json!({"method": "saveExport", "params": {"suggestedName": "t.json", "contents": "{}"}}),
        json!({"method": "gitIdentity", "params": {"repo": id, "worktree": wt}}),
        json!({"method": "gitIdentity", "params": {"repo": null, "worktree": null}}),
        json!({"method": "networkStatus", "params": {"repo": id, "worktree": wt}}),
        json!({"method": "networkStatus", "params": {"repo": null, "worktree": null}}),
        json!({"method": "setProxyPassword", "params": {"password": null}}),
        json!({"method": "scanRepos", "params": {"root": root, "refresh": true}}),
        json!({"method": "scanFolders", "params": {"roots": [root], "refresh": true}}),
        json!({"method": "suggestReposFolder"}),
        json!({"method": "listFolders", "params": {"path": root}}),
        json!({"method": "watchRepo", "params": {"repo": id}}),
        json!({"method": "recheckRepo", "params": {"repo": id}}),
        json!({"method": "unwatchRepo", "params": {"repo": id}}),
        json!({"method": "unwatchAll"}),
        json!({"method": "findText", "params": {"repo": id, "query": "x"}}),
        json!({"method": "findPaths", "params": {"repo": id, "query": "file"}}),
        json!({"method": "locateCommit", "params": {"repo": id, "sha": head}}),
        json!({"method": "searchHistory", "params": {"repo": id, "query": "x"}}),
        json!({"method": "queueState", "params": {"repo": id}}),
        json!({"method": "queueRemove", "params": {"repo": id, "id": 1}}),
        json!({"method": "queueResume", "params": {"repo": id}}),
        json!({"method": "queueClear", "params": {"repo": id}}),
        // Undo / redo.
        json!({"method": "journalState", "params": {"repo": id, "worktree": wt}}),
        json!({"method": "journalHistory", "params": {"repo": id, "worktree": wt}}),
        // Autostash banners.
        json!({"method": "dismissBanner", "params": {"repo": id, "worktree": wt, "entry": 999}}),
        json!({"method": "headOnUpstream", "params": {"repo": id, "worktree": wt}}),
        json!({"method": "suggestWorktreePath", "params": {"repo": id, "branch": "feature/x"}}),
        json!({"method": "branchDeletePlan", "params": {"repo": id, "worktree": wt, "locals": ["feature/login", "main"], "remotes": [{"remote": "origin", "branch": "main"}]}}),
        // --- integrate ---
        // `hotfix` is ahead of main, so the conflict prediction runs (in its quarantine).
        json!({"method": "integratePreview", "params": {"repo": id, "worktree": wt, "kind": "merge", "target": "hotfix"}}),
        json!({"method": "conflictFile", "params": {"repo": id, "worktree": wt, "path": "file_0.txt"}}),
        json!({"method": "wipHunks", "params": {"repo": id, "worktree": wt, "path": "file_1.txt", "staged": false}}),
        json!({"method": "selectionLines", "params": {"repo": id, "worktree": wt, "path": "file_1.txt", "staged": false, "selection": {"kind": "hunks", "hunks": [0]}}}),
        json!({"method": "rebasePlan", "params": {"repo": id, "worktree": wt, "branch": "feature/login", "base": "v1.0"}}),
        json!({"method": "fileHistory", "params": {"repo": id, "worktree": wt, "path": "file_1.txt", "skip": 0, "limit": 200}}),
        json!({"method": "fileHistoryClose", "params": {"repo": id, "worktree": wt, "path": "file_1.txt"}}),
        json!({"method": "blame", "params": {"repo": id, "worktree": wt, "rev": head, "path": "file_0.txt"}}),
        json!({"method": "lfsStatus", "params": {"repo": id}}),
        json!({"method": "lfsTracked", "params": {"repo": id, "worktree": wt, "paths": ["file_0.txt"]}}),
        json!({"method": "predictRebase", "params": {"repo": id, "worktree": wt, "base": "v1.0", "rows": [{"oid": login, "action": "pick"}]}}),
        // Last: letting go drops the handle, and the find samples need its snapshot.
        json!({"method": "holdRepo", "params": {"holder": "sample", "repo": id}}),
        json!({"method": "releaseRepo", "params": {"holder": "sample"}}),
        json!({"method": "releaseAll"}),
    ]
}

/// The methods that write (`is_write`), which the never-write test leaves out.
const WRITE_METHODS: &[&str] = &[
    "fetch",
    "dropCompareRefs",
    "clone",
    "testWrite",
    "undo",
    "redo",
    "undoEntry",
    "applyKeptStash",
    "removeIndexLock",
    "stage",
    "unstage",
    "stageAll",
    "unstageAll",
    "stagingUndo",
    "stagingRedo",
    "writeWorktreeFile",
    "createWorktreeFile",
    "applySuggestion",
    "commit",
    "editHeadMessage",
    "settlePaused",
    "worktreeAdd",
    "worktreeRemove",
    "deleteBranch",
    "deleteBranches",
    "stagePatch",
    "createBranch",
    "renameBranch",
    "setUpstream",
    "push",
    "addRemote",
    "removeRemote",
    "switchRemoteToSsh",
    "switchRemoteBack",
    "submoduleUpdate",
    "submoduleSync",
    "submoduleAdd",
    "submoduleRemove",
    // --- checkout ---
    "checkout",
    "stashPush",
    "stashApply",
    "stashDrop",
    // --- reset ---
    "reset",
    "discard",
    "integrate",
    "rebaseControl",
    "fastForward",
    "mergeAbort",
    "pull",
    "resolveFile",
    "markResolved",
    // A cherry-pick or revert's Continue / Skip / Abort
    "pickControl",
    "restoreFile",
    "lfsFetch",
    "lfsPull",
    "lfsDownload",
    "lfsTrack",
    "lfsUntrack",
    "createTag",
    "deleteTag",
    "pushTags",
    "gitflowInit",
    "gitflowFinish",
    "interactiveRebase",
    "rewordCommit",
    "cherryPick",
    "revert",
];

/// One request of each write method: the audit checks `is_write` agrees, so a read can't
/// hide in `WRITE_METHODS`.
fn write_samples(id: u32, r: &TestRepo) -> Vec<serde_json::Value> {
    use serde_json::json;
    let wt = crate::platform::fs::canonicalize(r.path()).unwrap().display().to_string();
    vec![
        json!({"method": "fetch", "params": {"repo": id, "background": false}}),
        json!({"method": "dropCompareRefs", "params": {"repo": id}}),
        json!({"method": "addRemote", "params": {"repo": id, "worktree": wt, "name": "x", "url": "/nonexistent/x.git"}}),
        json!({"method": "removeRemote", "params": {"repo": id, "worktree": wt, "name": "nonexistent-remote"}}),
        json!({"method": "switchRemoteToSsh", "params": {"repo": id, "worktree": wt, "remote": "nonexistent-remote", "url": "git@git.example.com:group/project.git"}}),
        json!({"method": "switchRemoteBack", "params": {"repo": id, "worktree": wt, "remote": "nonexistent-remote"}}),
        json!({"method": "submoduleUpdate", "params": {"repo": id, "worktree": wt, "path": "nope"}}),
        json!({"method": "submoduleSync", "params": {"repo": id, "worktree": wt}}),
        json!({"method": "submoduleAdd", "params": {"repo": id, "worktree": wt, "url": "", "path": "vendor/x"}}),
        json!({"method": "submoduleRemove", "params": {"repo": id, "worktree": wt, "path": "nope"}}),
        json!({"method": "clone", "params": {"url": "https://example.com/x.git", "dest": "/nonexistent/x"}}),
        json!({"method": "testWrite", "params": {"repo": id, "worktree": wt, "intent": {"op": "barrier", "label": "x"}}}),
        // Undo / redo.
        json!({"method": "undo", "params": {"repo": id, "worktree": wt, "entry": 1}}),
        json!({"method": "redo", "params": {"repo": id, "worktree": wt, "entry": 1}}),
        json!({"method": "undoEntry", "params": {"repo": id, "worktree": wt, "entry": 1}}),
        // Autostash banners.
        json!({"method": "applyKeptStash", "params": {"repo": id, "worktree": wt, "entry": 1}}),
        // Remove stale lock.
        json!({"method": "removeIndexLock", "params": {"repo": id, "path": "/nonexistent/.git/index.lock", "mtimeMs": 0, "ino": 0, "dev": 0}}),
        // The pause.
        json!({"method": "settlePaused", "params": {"repo": id, "worktree": wt}}),
        json!({"method": "createBranch", "params": {"repo": id, "worktree": wt, "name": "x", "start": "0000000000000000000000000000000000000000", "checkout": false}}),
        json!({"method": "renameBranch", "params": {"repo": id, "worktree": wt, "from": "a", "to": "b"}}),
        json!({"method": "setUpstream", "params": {"repo": id, "worktree": wt, "branch": "main", "upstream": null}}),
        json!({"method": "worktreeAdd", "params": {"repo": id, "worktree": wt, "path": "/nonexistent/x", "branch": {"kind": "existing", "name": "main"}}}),
        json!({"method": "worktreeRemove", "params": {"repo": id, "worktree": wt, "path": "/nonexistent/x"}}),
        // Save a working file: refused as Stale before writing.
        json!({"method": "writeWorktreeFile", "params": {"repo": id, "worktree": wt, "path": "file_1.txt", "text": "x", "base": "0"}}),
        // Refused (it exists) before writing.
        json!({"method": "createWorktreeFile", "params": {"repo": id, "worktree": wt, "path": "file_1.txt"}}),
        // Refused as Stale before writing, as a save.
        json!({"method": "applySuggestion", "params": {"repo": id, "worktree": wt, "path": "file_1.txt", "text": "x", "base": "0", "expect": {"head": null, "refs": {}}}}),
        json!({"method": "stage", "params": {"repo": id, "worktree": wt, "paths": ["file_1.txt"]}}),
        json!({"method": "unstage", "params": {"repo": id, "worktree": wt, "paths": ["file_1.txt"]}}),
        json!({"method": "stageAll", "params": {"repo": id, "worktree": wt}}),
        json!({"method": "unstageAll", "params": {"repo": id, "worktree": wt}}),
        // Both refused as Stale (nothing to undo) before writing.
        json!({"method": "stagingUndo", "params": {"repo": id, "worktree": wt}}),
        json!({"method": "stagingRedo", "params": {"repo": id, "worktree": wt}}),
        // Both refused for the empty summary before writing.
        json!({"method": "commit", "params": {"repo": id, "worktree": wt, "summary": "", "expect": {}}}),
        json!({"method": "editHeadMessage", "params": {"repo": id, "worktree": wt, "message": ""}}),
        // Refused (no such branch) before writing.
        json!({"method": "deleteBranch", "params": {"repo": id, "worktree": wt, "branch": "x", "local": true, "remote": null}}),
        // Refused (nothing to delete) before writing.
        json!({"method": "deleteBranches", "params": {"repo": id, "worktree": wt, "locals": [], "remotes": []}}),
        // --- integrate ---
        json!({"method": "integrate", "params": {"repo": id, "worktree": wt, "kind": "rebase", "target": "main"}}),
        json!({"method": "rebaseControl", "params": {"repo": id, "worktree": wt, "action": "abort"}}),
        // Refused (no cherry-pick or revert in progress) before writing.
        json!({"method": "pickControl", "params": {"repo": id, "worktree": wt, "action": "abort"}}),
        // --- integrate ---
        json!({"method": "fastForward", "params": {"repo": id, "worktree": wt, "branch": "x", "to": "main"}}),
        json!({"method": "mergeAbort", "params": {"repo": id, "worktree": wt}}),
        // Refused as Stale (the empty base) before writing.
        json!({"method": "stagePatch", "params": {"repo": id, "worktree": wt, "path": "file_1.txt", "staged": false, "selection": {"kind": "hunks", "hunks": [0]}, "base": {}}}),
        json!({"method": "discard", "params": {"repo": id, "worktree": wt, "scope": {"kind": "paths", "paths": ["nope.txt"]}}}),
        // Refused (no upstream) before writing.
        json!({"method": "push", "params": {"repo": id, "worktree": wt, "branch": "main"}}),
        json!({"method": "pull", "params": {"repo": id, "worktree": wt, "mode": "ffOnly"}}),
        // --- checkout ---
        json!({"method": "checkout", "params": {"repo": id, "worktree": wt, "target": {"kind": "branch", "name": "main"}}}),
        json!({"method": "stashPush", "params": {"repo": id, "worktree": wt, "message": ""}}),
        json!({"method": "stashApply", "params": {"repo": id, "worktree": wt, "oid": "0000000000000000000000000000000000000000", "pop": false}}),
        json!({"method": "stashDrop", "params": {"repo": id, "worktree": wt, "oid": "0000000000000000000000000000000000000000"}}),
        // --- reset ---
        json!({"method": "reset", "params": {"repo": id, "worktree": wt, "to": "0000000000000000000000000000000000000000", "mode": "soft"}}),
        json!({"method": "resolveFile", "params": {"repo": id, "worktree": wt, "path": "a.txt", "resolution": {"kind": "asIs"}}}),
        json!({"method": "markResolved", "params": {"repo": id, "worktree": wt, "paths": ["a.txt"]}}),
        json!({"method": "restoreFile", "params": {"repo": id, "worktree": wt, "sha": "0000000000000000000000000000000000000000", "path": "file_1.txt"}}),
        // Git LFS (write samples are only parsed, never sent).
        json!({"method": "lfsFetch", "params": {"repo": id, "worktree": wt}}),
        json!({"method": "lfsPull", "params": {"repo": id, "worktree": wt}}),
        json!({"method": "lfsDownload", "params": {"repo": id, "worktree": wt, "path": "file_1.txt", "refs": ["HEAD"], "oids": []}}),
        json!({"method": "lfsTrack", "params": {"repo": id, "worktree": wt, "pattern": "--x"}}),
        json!({"method": "lfsUntrack", "params": {"repo": id, "worktree": wt, "pattern": "--x"}}),
        // Refused (a bad name, no such tag) before writing.
        json!({"method": "createTag", "params": {"repo": id, "worktree": wt, "name": "a..b", "target": "0000000000000000000000000000000000000000"}}),
        json!({"method": "gitflowInit", "params": {"repo": id, "worktree": wt, "config": {"master": "nonexistent", "develop": "develop", "feature": "feature/", "release": "release/", "hotfix": "hotfix/", "versionTag": ""}}}),
        json!({"method": "gitflowFinish", "params": {"repo": id, "worktree": wt, "branch": "feature/nonexistent"}}),
        json!({"method": "deleteTag", "params": {"repo": id, "worktree": wt, "name": "nope", "local": true}}),
        json!({"method": "pushTags", "params": {"repo": id, "worktree": wt, "remote": "origin", "tag": "nope"}}),
        // Refused (x isn't checked out) before writing.
        json!({"method": "interactiveRebase", "params": {"repo": id, "worktree": wt, "branch": "x", "base": "main", "rows": []}}),
        // Refused (an empty message) before writing.
        json!({"method": "rewordCommit", "params": {"repo": id, "worktree": wt, "oid": "0000000000000000000000000000000000000000", "message": ""}}),
        // Refused (nothing to apply) before writing.
        json!({"method": "cherryPick", "params": {"repo": id, "worktree": wt, "oids": []}}),
        json!({"method": "revert", "params": {"repo": id, "worktree": wt, "oids": []}}),
    ]
}

/// Samples that fail by design here: the harness-less `Api` has no log folder, URL opener,
/// openers or askpass, and the profile samples name no existing profile. Each refusal comes
/// before any repository access.
const EXPECTED_FAILURES: &[&str] = &[
    "openLogsFolder",
    "openUrl",
    "openIn",
    "openFolder",
    "switchProfile",
    "deleteProfile",
    "authAnswer",
    "authUseSsh",
    "saveProfile",
    "addForgeAccount",
    "removeForgeAccount",
    "setProxyPassword",
    "forgeProjectSettings",
    "forgeForks",
    "forgeMrList",
    "forgeBranchMrs",
    "forgeMrDetail",
    "forgeMrCard",
    "forgeRefresh",
    "forgeMrDiscussions",
    "forgeProjectByPath",
    "forgeReply",
    "forgeApprove",
    "forgeRequestChanges",
    "forgeMerge",
    "forgeEditMr",
    "forgeSetDraft",
    "forgeSetAutoMerge",
    "forgeCancelAutoMerge",
    "forgeUpdateBranch",
    "forgeReview",
    "forgePeopleLimits",
    "forgeSetSubscribed",
    "forgeReact",
    "forgeEditNote",
    "forgeDeleteNote",
    "forgeResolve",
    "forgeReviewDiff",
    "forgeReviewDrafts",
    "forgeAddDraft",
    "forgeEditDraft",
    "forgeDeleteDraft",
    "forgeSubmitReview",
    "forgeDiscardReview",
    "forgeCommentNow",
    "forgeCommitPipelines",
    "forgeCreateContext",
    "forgeSearchUsers",
    "forgeLabels",
    "forgeCreateMr",
    "forgeCompleteCreate",
    "forgeStack",
    "forgeSyncStack",
    "forgeRetarget",
    "forgeImage",
    "forgeVideo",
    "forgeOpenVideo",
    "updateCheck",
    "updateDownload",
    "updateInstall",
    "updateRestart",
    "relaunchApp",
];

#[tokio::test(flavor = "multi_thread")]
async fn no_read_request_writes_to_the_repository() {
    let r = TestRepo::new();
    fixtures::basic(&r);
    let api = api();
    let id = open(&api, &r).await as u32;
    let before = repo_bytes(&r);
    let objects_before = object_files(&r);
    let mut failed = std::collections::BTreeSet::new();
    for sample in read_samples(id, &r) {
        let request: Request = serde_json::from_value(sample.clone()).unwrap_or_else(|e| panic!("{sample}: {e}"));
        assert!(!request.is_write(), "{sample}");
        match api.call(request).await.map(|r| match r {
            Reply::Json(v) => v,
            Reply::Bytes(_) => serde_json::Value::Null,
        }) {
            Err(e) => {
                failed.insert(format!("{}: {}", sample["method"].as_str().unwrap(), e.message));
            }
            // The prediction must really run merge-tree, or the object check below proves nothing.
            Ok(v) if sample["method"] == "predictRebase" => assert!(v["off"].is_null(), "{v}"),
            // The preview's conflict prediction (merge-tree, quarantined) must run too.
            Ok(v) if sample["method"] == "integratePreview" => assert!(v["behind"].as_u64() > Some(0), "{v}"),
            Ok(_) => {}
        }
    }
    api.unwatch_all();
    assert_eq!(repo_bytes(&r), before, "a read changed the repository");
    assert_eq!(object_files(&r), objects_before, "a read wrote to the object store");
    // Exactly the expected ones: any other never exercised its real path, and an expected one
    // that now succeeds should leave the list.
    let methods: std::collections::BTreeSet<&str> = failed.iter().map(|f| f.split(':').next().unwrap()).collect();
    assert_eq!(methods, EXPECTED_FAILURES.iter().copied().collect(), "failed samples: {failed:?}");
    for sample in write_samples(id, &r) {
        let request: Request = serde_json::from_value(sample.clone()).unwrap_or_else(|e| panic!("{sample}: {e}"));
        assert!(request.is_write(), "{sample}");
    }
}

#[test]
fn the_never_write_samples_cover_every_read_request() {
    // From the Rust type itself (not the generated file, which may be stale).
    let ts = <Request as TS>::decl(&ts_rs::Config::default());
    let methods: std::collections::BTreeSet<String> =
        regex::Regex::new(r#""method": "(\w+)""#).unwrap().captures_iter(&ts).map(|c| c[1].to_string()).collect();
    assert!(methods.len() > 40, "{ts}");
    let r = TestRepo::new();
    fixtures::basic(&r);
    let sampled: std::collections::BTreeSet<String> =
        read_samples(1, &r).iter().map(|s| s["method"].as_str().unwrap().to_string()).collect();
    let missing: Vec<&String> =
        methods.iter().filter(|m| !sampled.contains(*m) && !WRITE_METHODS.contains(&m.as_str())).collect();
    assert!(missing.is_empty(), "read requests the never-write test doesn't dispatch: {missing:?}");
    let writes: std::collections::BTreeSet<String> =
        write_samples(1, &r).iter().map(|s| s["method"].as_str().unwrap().to_string()).collect();
    assert_eq!(writes, WRITE_METHODS.iter().map(|m| m.to_string()).collect(), "one sample per write method");
}
