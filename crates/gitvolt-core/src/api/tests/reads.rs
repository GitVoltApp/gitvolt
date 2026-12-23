use super::*;

#[tokio::test]
async fn commit_details_and_remotes_dispatch() {
    let r = TestRepo::new();
    fixtures::details(&r);
    let api = api();
    let id = open(&api, &r).await;
    let rename = r.git(&["rev-parse", "HEAD^1"]);
    let d = api
        .dispatch(req(serde_json::json!({"method": "commitDetails", "params": {"repo": id, "id": rename}})))
        .await
        .unwrap();
    assert_eq!(d["coAuthors"][0]["name"], "Maren Holt");
    assert_eq!(d["committer"]["name"], "Ada Lovelace");
    assert!(d.get("summary").is_none() && d.get("body").is_none(), "the message itself comes from commitMessage");
    let bad = api
        .dispatch(req(serde_json::json!({"method": "commitDetails", "params": {"repo": id, "id": "HEAD"}})))
        .await
        .unwrap_err();
    assert_eq!(bad.kind, GbErrorKind::InvalidInput);
    let remotes = api.dispatch(req(serde_json::json!({"method": "remotes", "params": {"repo": id}}))).await.unwrap();
    assert_eq!(remotes[0]["hostKind"], "gitlab");
    assert_eq!(remotes[0]["path"], "group/project");
}

#[tokio::test]
async fn file_list_dispatch_and_worktree_validation() {
    let r = TestRepo::new();
    fixtures::details(&r);
    let api = api();
    let id = open(&api, &r).await;
    let head = r.git(&["rev-parse", "HEAD"]);
    let list = api.dispatch(req(serde_json::json!({"method": "fileList", "params": {"repo": id, "spec": {"kind": "commit", "id": head, "parent": 1}}}))).await.unwrap();
    assert_eq!(list["files"].as_array().unwrap().len(), 10);
    let wt = r.path().to_string_lossy().into_owned();
    let wip = api.dispatch(req(serde_json::json!({"method": "fileList", "params": {"repo": id, "spec": {"kind": "wip", "worktree": wt, "staged": false}}}))).await.unwrap();
    assert_eq!(wip["files"][1]["new"]["kind"], "worktree");
    let elsewhere = tempfile::tempdir().unwrap();
    let err = api
        .dispatch(req(serde_json::json!({"method": "fileList", "params": {"repo": id, "spec": {"kind": "wip", "worktree": elsewhere.path(), "staged": false}}})))
        .await
        .unwrap_err();
    assert_eq!(err.kind, GbErrorKind::InvalidInput);
}

#[tokio::test]
async fn diff_contents_dispatch_and_worktree_validation() {
    let r = TestRepo::new();
    fixtures::details(&r);
    let api = api();
    let id = open(&api, &r).await;
    let old = r.git(&["rev-parse", "HEAD^1^1:crlf.txt"]);
    let new = r.git(&["rev-parse", "HEAD^1:crlf.txt"]);
    let c = api
        .dispatch(req(serde_json::json!({"method": "diffContents", "params": {"repo": id, "path": "crlf.txt", "old": {"kind": "object", "oid": old}, "new": {"kind": "object", "oid": new}, "force": false}})))
        .await
        .unwrap();
    assert_eq!(c["eolOnly"], true);
    assert_eq!(c["old"]["eol"], "crlf");
    let wt = r.path().to_string_lossy().into_owned();
    let w = api
        .dispatch(req(serde_json::json!({"method": "diffContents", "params": {"repo": id, "path": "notes.txt", "old": {"kind": "absent"}, "new": {"kind": "worktree", "worktree": wt}, "force": false}})))
        .await
        .unwrap();
    assert_eq!(w["new"]["text"], "untracked notes\n");
    let escape = api
        .dispatch(req(serde_json::json!({"method": "diffContents", "params": {"repo": id, "path": "../outside.txt", "old": {"kind": "absent"}, "new": {"kind": "worktree", "worktree": wt}, "force": false}})))
        .await
        .unwrap_err();
    assert_eq!(escape.kind, GbErrorKind::InvalidInput, "the path is checked before git sees it");
    let err = api
        .dispatch(req(serde_json::json!({"method": "diffContents", "params": {"repo": id, "path": "x", "old": {"kind": "absent"}, "new": {"kind": "worktree", "worktree": "/"}, "force": false}})))
        .await
        .unwrap_err();
    assert_eq!(err.kind, GbErrorKind::InvalidInput);
}

/// `blobBytes` answers with a side's bytes as they are (a stored blob, a working-tree file),
/// the sides `diffContents` marks `raw`, whose size it gives; `dispatch`, for JSON only, refuses it.
#[tokio::test]
async fn blob_bytes_are_each_sides_own_bytes() {
    let r = TestRepo::new();
    fixtures::details(&r);
    let api = api();
    let id = open(&api, &r).await;
    let old = r.git(&["rev-parse", "HEAD^1^1:logo.png"]);
    let wt = r.path().to_string_lossy().into_owned();
    let (old_side, new_side) =
        (serde_json::json!({"kind": "object", "oid": old}), serde_json::json!({"kind": "worktree", "worktree": wt}));
    let c = api
        .dispatch(req(serde_json::json!({"method": "diffContents", "params": {"repo": id, "path": "logo.png", "old": old_side, "new": new_side, "force": false}})))
        .await
        .unwrap();
    assert_eq!(
        (&c["old"]["raw"], &c["new"]["raw"], c["old"].get("base64")),
        (&serde_json::json!(true), &serde_json::json!(true), None),
        "{c}"
    );
    let bytes = |side: &serde_json::Value| {
        let api = &api;
        let request =
            req(serde_json::json!({"method": "blobBytes", "params": {"repo": id, "path": "logo.png", "side": side}}));
        async move {
            match api.call(request).await.unwrap() {
                Reply::Bytes(b) => b,
                Reply::Json(v) => panic!("a JSON reply: {v}"),
            }
        }
    };
    let stored = gix::open(r.path())
        .unwrap()
        .find_object(gix::ObjectId::from_hex(old.as_bytes()).unwrap())
        .unwrap()
        .detach()
        .data;
    assert_eq!(bytes(&old_side).await, stored);
    assert_eq!(bytes(&new_side).await, std::fs::read(r.path().join("logo.png")).unwrap());
    assert_eq!(c["old"]["size"].as_u64(), Some(stored.len() as u64));
    assert_eq!(&stored[..4], b"\x89PNG");
    let refused = api
        .dispatch(req(
            serde_json::json!({"method": "blobBytes", "params": {"repo": id, "path": "logo.png", "side": old_side}}),
        ))
        .await
        .unwrap_err();
    assert_eq!(refused.kind, GbErrorKind::InvalidInput);
    let absent = api.call(req(serde_json::json!({"method": "blobBytes", "params": {"repo": id, "path": "logo.png", "side": {"kind": "absent"}}}))).await.unwrap_err();
    assert_eq!(absent.kind, GbErrorKind::NotFound);
    let escape = api.call(req(serde_json::json!({"method": "blobBytes", "params": {"repo": id, "path": "../outside.txt", "side": new_side}}))).await.unwrap_err();
    assert_eq!(escape.kind, GbErrorKind::InvalidInput);
    assert!(
        api.request_log().entries().iter().any(|e| e.method == "blobBytes" && e.error.is_none()),
        "recorded like any request"
    );
}

#[tokio::test]
async fn tree_files_and_signature_dispatch() {
    let r = TestRepo::new();
    fixtures::details(&r);
    let api = api();
    let id = open(&api, &r).await;
    let head = r.git(&["rev-parse", "HEAD"]);
    let files = api
        .dispatch(req(serde_json::json!({"method": "treeFiles", "params": {"repo": id, "id": head}})))
        .await
        .unwrap();
    assert_eq!(files.as_array().unwrap().len(), 12);
    let before = api.command_log().entries().len();
    let sig = api
        .dispatch(req(serde_json::json!({"method": "signature", "params": {"repo": id, "id": head}})))
        .await
        .unwrap();
    assert_eq!(sig["kind"], "unsigned");
    assert_eq!(api.command_log().entries().len(), before);
}

/// An OpenPGP signature costs one gpg run (no git), for two asks at once too, and asking again
/// runs nothing.
#[cfg(unix)] // signing: the test's gpg/ssh-keygen wrappers are sh scripts (not yet on Windows)
#[tokio::test]
async fn a_gpg_signature_is_checked_by_one_gpg_run_then_cached() {
    if let Some(reason) = crate::testing::gpg_signing_unavailable() {
        eprintln!("{reason}; skipping");
        return;
    }
    let gpg = crate::testing::GpgHome::new();
    if !gpg
        .gpg(&["--quick-generate-key", "Ada Lovelace <ada@example.com>", "ed25519", "sign", "never"])
        .status
        .success()
    {
        eprintln!("gpg can't make a key here; skipping");
        return;
    }
    let r = TestRepo::new();
    r.commit("base");
    r.git(&["config", "gpg.program", gpg.program.to_str().unwrap()]);
    r.git(&["config", "user.signingkey", "ada@example.com"]);
    r.write("signed.txt", "signed\n");
    r.git(&["add", "-A"]);
    r.git(&["commit", "-q", "-S", "-m", "signed"]);
    let head = r.git(&["rev-parse", "HEAD"]);
    let api = api();
    let id = open(&api, &r).await;
    let ask = || api.dispatch(req(serde_json::json!({"method": "signature", "params": {"repo": id, "id": head}})));
    let before = api.command_log().entries().len();
    let (first, second) = futures_util::future::join(ask(), ask()).await;
    assert_eq!(
        (first.unwrap()["kind"].clone(), second.unwrap()["kind"].clone()),
        ("verified".into(), "verified".into())
    );
    let runs = api.command_log().entries()[before..].to_vec();
    assert_eq!(runs.len(), 1, "one check for both: {runs:?}");
    assert_eq!(runs[0].args[0], gpg.program.to_str().unwrap(), "gpg, not git");
    let before = api.command_log().entries().len();
    assert_eq!(ask().await.unwrap()["kind"], "verified");
    assert_eq!(api.command_log().entries().len(), before, "the second ask spawns nothing");
}

/// An `unknownKey` verdict (no allowed-signers file configured yet) only means "couldn't
/// verify with what's configured right now": it is reused briefly, but never past a config
/// change; a `verified` verdict, once git can actually check it, is definitive and is served
/// from the cache.
#[cfg(unix)] // signing: the test's gpg/ssh-keygen wrappers are sh scripts (not yet on Windows)
#[tokio::test]
async fn signature_cache_drops_unknown_key_on_a_config_change_and_keeps_a_verified_result() {
    if let Some(reason) = crate::testing::ssh_signing_unavailable() {
        eprintln!("{reason}; skipping");
        return;
    }
    let r = TestRepo::new();
    r.commit("base");
    r.git(&["config", "gpg.format", "ssh"]);
    let key = r.root().join("key");
    let out = std::process::Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-C", "trusted", "-f"])
        .arg(&key)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    r.git(&["config", "user.signingkey", key.to_str().unwrap()]);
    r.write("signed.txt", "signed\n");
    r.git(&["add", "-A"]);
    r.git(&["commit", "-q", "-S", "-m", "signed"]);
    let head = r.git(&["rev-parse", "HEAD"]);

    let api = api();
    let id = open(&api, &r).await;

    let before = api.command_log().entries().len();
    let unknown = api
        .dispatch(req(serde_json::json!({"method": "signature", "params": {"repo": id, "id": head}})))
        .await
        .unwrap();
    assert_eq!(unknown["kind"], "unknownKey");
    let after_first = api.command_log().entries().len();
    assert!(after_first > before, "git ran to try to verify");

    // Queried again with nothing changed: served from the cache, nothing runs.
    let unknown_again = api
        .dispatch(req(serde_json::json!({"method": "signature", "params": {"repo": id, "id": head}})))
        .await
        .unwrap();
    assert_eq!(unknown_again["kind"], "unknownKey");
    let after_second = api.command_log().entries().len();
    assert_eq!(after_second, after_first, "reused while the config is unchanged");
    // mtimes can be coarse: make sure the config edit below is seen as one.
    std::thread::sleep(std::time::Duration::from_millis(20));

    // Now the user fixes their config; the very next call must re-verify rather than serve a
    // stale unknownKey from a cache, and this time it succeeds.
    let allowed = r.root().join("allowed_signers");
    std::fs::write(
        &allowed,
        format!("ada@example.com {}", std::fs::read_to_string(key.with_extension("pub")).unwrap()),
    )
    .unwrap();
    r.git(&["config", "gpg.ssh.allowedSignersFile", allowed.to_str().unwrap()]);
    let verified = api
        .dispatch(req(serde_json::json!({"method": "signature", "params": {"repo": id, "id": head}})))
        .await
        .unwrap();
    assert_eq!(verified["kind"], "verified");
    let after_third = api.command_log().entries().len();
    assert!(after_third > after_second, "verified re-queries git; the prior unknownKey wasn't cached");

    // A definitive verdict, once reached, is cached: no further git invocation.
    let before_cached = api.command_log().entries().len();
    let cached = api
        .dispatch(req(serde_json::json!({"method": "signature", "params": {"repo": id, "id": head}})))
        .await
        .unwrap();
    assert_eq!(cached["kind"], "verified");
    assert_eq!(api.command_log().entries().len(), before_cached, "a verified verdict is served from the cache");
}

/// The MR/PR view's commit list when the graph doesn't show the branch: git's `base..tip`, oldest first, a merged
/// side's commits included, bounded to the newest `limit`.
#[tokio::test]
async fn range_commits_lists_base_to_tip_oldest_first_and_bounded() {
    let r = TestRepo::new();
    let base = r.commit("Base");
    r.git(&["switch", "-q", "-c", "feature"]);
    let one = r.commit("Build the request");
    r.git(&["switch", "-q", "-c", "side", &base]);
    let side = r.commit("Side work");
    r.git(&["switch", "-q", "feature"]);
    r.git(&["merge", "-q", "--no-ff", "-m", "Merge side", "side"]);
    let merge = r.git(&["rev-parse", "HEAD"]);
    let tip = r.commit("Resolve the currency");
    let api = api();
    let id = open(&api, &r).await as u32;
    let ask = |base: &str, tip: &str, limit: u32| {
        api.dispatch(req(
            serde_json::json!({"method": "rangeCommits", "params": {"repo": id, "base": base, "tip": tip, "limit": limit}}),
        ))
    };
    let shas = |v: &serde_json::Value| -> Vec<String> {
        v["commits"].as_array().unwrap().iter().map(|c| c["sha"].as_str().unwrap().to_string()).collect()
    };
    let all = ask(&base, &tip, 1000).await.unwrap();
    assert_eq!(
        shas(&all),
        [one.clone(), side, merge.clone(), tip.clone()],
        "oldest first, the base left out, the merged side's in"
    );
    assert_eq!(all["commits"][0]["summary"], "Build the request");
    assert_eq!(all["truncated"], false);
    let expected: Vec<String> =
        r.git(&["rev-list", "--reverse", &format!("{base}..{tip}")]).lines().map(String::from).collect();
    assert_eq!(shas(&all), expected, "what git lists");
    let two = ask("refs/heads/main", "refs/heads/feature", 2).await.unwrap();
    assert_eq!(
        (shas(&two), &two["truncated"]),
        (vec![merge.clone(), tip.clone()], &serde_json::json!(true)),
        "the newest two"
    );
    assert_eq!(shas(&ask(&tip, &base, 1000).await.unwrap()), Vec::<String>::new(), "nothing the base lacks");
    assert!(ask(&base, &r.made_up_oid('0'), 1000).await.unwrap().is_null(), "a commit the repository doesn't have");
    assert_eq!(ask("HEAD", &tip, 1000).await.unwrap_err().kind, GbErrorKind::InvalidInput, "no rev-parse expressions");
    assert_eq!(ask("refs/heads/nope", &tip, 1000).await.unwrap_err().kind, GbErrorKind::NotFound);
}

#[tokio::test]
async fn merge_base_answers_the_common_ancestor_or_null() {
    let r = TestRepo::new();
    r.commit("base");
    let base = r.git(&["rev-parse", "HEAD"]);
    r.git(&["switch", "-q", "-c", "side"]);
    r.commit("side");
    let side = r.git(&["rev-parse", "HEAD"]);
    r.git(&["switch", "-q", "-"]);
    r.commit("main");
    let main = r.git(&["rev-parse", "HEAD"]);
    let api = api();
    let id = open(&api, &r).await as u32;
    let ask = |a: &str, b: &str| {
        api.dispatch(req(serde_json::json!({"method": "mergeBase", "params": {"repo": id, "a": a, "b": b}})))
    };
    assert_eq!(ask(&main, &side).await.unwrap(), serde_json::json!(base));
    assert!(ask(&main, &r.made_up_oid('0')).await.unwrap().is_null(), "an object the repository doesn't have");
    assert_eq!(ask("zz", &side).await.unwrap_err().message, "zz isn't a commit id");
    assert_eq!(ask("-x", &side).await.unwrap_err().kind, GbErrorKind::InvalidInput);
    assert_eq!(ask("HEAD", &side).await.unwrap_err().kind, GbErrorKind::InvalidInput, "no rev-parse expressions");
    let head = r.git(&["symbolic-ref", "HEAD"]);
    assert_eq!(ask(&main, &head).await.unwrap(), serde_json::json!(main), "a full ref name resolves");
    assert_eq!(ask(&side, "refs/heads/side").await.unwrap(), serde_json::json!(side));
    assert_eq!(ask("refs/heads/nope", &side).await.unwrap_err().kind, GbErrorKind::NotFound);
}
