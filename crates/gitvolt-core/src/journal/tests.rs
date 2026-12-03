use super::*;
use sha2::Digest;
use std::path::Path;

fn store(data: &Path) -> JournalStore {
    JournalStore::new(data, Path::new("/r/.git"), Path::new("/r"))
}

fn head(oid: &str) -> HeadState {
    HeadState { branch: Some("main".into()), oid: Some(oid.into()) }
}

fn new_entry(label: &str, undo: UndoKind) -> NewEntry {
    NewEntry { label: label.into(), kind: OpKind::Commit, head_before: head("a"), undo }
}

/// Begins and finalizes one entry that moved `main`.
fn record(j: &mut Journal, label: &str, now: i64) -> u64 {
    let id = j.begin(new_entry(label, UndoKind::MoveRefs), now);
    j.entry_mut(id).unwrap().refs.push(RefMove {
        name: "refs/heads/main".into(),
        old: Some("a".into()),
        new: Some("b".into()),
    });
    assert!(j.finalize(id));
    id
}

#[test]
fn the_file_is_per_worktree_hashed_and_private() {
    let data = tempfile::tempdir().unwrap();
    let s = store(data.path());
    let want = format!("{}.json", &JournalStore::hex(&sha2::Sha256::digest(b"/r/.git"))[..16]);
    assert_eq!(s.path(), data.path().join("journal").join(want));
    s.update(|j| record(j, "commit \"x\"", 1)).unwrap();
    if cfg!(unix) {
        // (Windows: private by the profile's ACL.)
        let mode = |p: &Path| crate::platform::fs::mode(&std::fs::metadata(p).unwrap()) & 0o777;
        assert_eq!(mode(&data.path().join("journal")), 0o700);
        assert_eq!(mode(s.path()), 0o600);
    }
    let other = JournalStore::new(data.path(), Path::new("/r/.git/worktrees/wt"), Path::new("/wt"));
    assert_ne!(other.path(), s.path(), "a linked worktree has its own journal");
}

#[test]
fn it_persists_across_stores_and_carries_its_schema_version() {
    let data = tempfile::tempdir().unwrap();
    store(data.path()).update(|j| record(j, "commit \"x\"", 1)).unwrap();
    let j = store(data.path()).load().unwrap();
    assert_eq!((j.version, j.undo.len(), j.undo[0].label.as_str()), (JOURNAL_VERSION, 1, "commit \"x\""));
    let raw: serde_json::Value = serde_json::from_slice(&std::fs::read(store(data.path()).path()).unwrap()).unwrap();
    assert_eq!(raw["version"], JOURNAL_VERSION);
}

#[test]
fn an_entry_is_written_ahead_then_finalized_dropped_if_nothing_changed() {
    let mut j = Journal::empty("/r");
    let id = j.begin(new_entry("commit \"x\"", UndoKind::MoveRefs), 1);
    assert_eq!(j.undo[0].state, EntryState::Pending);
    assert!(!j.finalize(id), "no ref moved, nothing snapshotted: dropped");
    assert!(j.undo.is_empty());
    let barrier = j.begin(new_entry("push main to origin/main", UndoKind::Barrier), 2);
    assert!(j.finalize(barrier), "a barrier is kept though nothing local changed");
}

/// A write whose verify step failed is kept, flagged, and blocks undo.
#[test]
fn an_unverified_entry_is_kept_and_blocks_undo() {
    let mut j = Journal::empty("/r");
    record(&mut j, "older", 1);
    let id = j.begin(new_entry("commit \"x\"", UndoKind::MoveRefs), 2);
    j.entry_mut(id).unwrap().blocked = Some(UNVERIFIED.into());
    assert!(j.finalize(id), "nothing recorded as moved, but it's kept");
    let s = j.state(None);
    assert_eq!((s.undo.map(|t| t.entry), s.undo_blocked.as_deref()), (Some(id), Some(UNVERIFIED)));
}

#[test]
fn a_new_operation_clears_redo() {
    let mut j = Journal::empty("/r");
    let id = record(&mut j, "one", 1);
    let e = j.undo.pop().unwrap();
    assert_eq!(e.id, id);
    j.redo.push(e);
    record(&mut j, "two", 2);
    assert!(j.redo.is_empty());
}

#[test]
fn it_keeps_the_last_50() {
    let mut j = Journal::empty("/r");
    for n in 0..55 {
        record(&mut j, &format!("op {n}"), n);
    }
    assert_eq!(j.undo.len(), MAX_ENTRIES);
    assert_eq!(j.undo[0].label, "op 5");
    assert_eq!(j.undo.last().unwrap().label, "op 54");
}

#[test]
fn snapshots_expire_after_14_days_with_every_older_entry() {
    let day = 24 * 60 * 60 * 1000;
    let mut j = Journal::empty("/r");
    record(&mut j, "old plain", 0);
    let snap = j.begin(new_entry("discard a.php", UndoKind::Restore), day);
    j.entry_mut(snap).unwrap().before =
        Some(Snapshot { commit: "w".into(), paths: vec!["a.php".into()], untracked: vec![], ..Default::default() });
    assert!(j.finalize(snap));
    record(&mut j, "recent", 10 * day);
    assert!(j.expire(14 * day).is_empty(), "13 days old: kept");
    let gone = j.expire(15 * day + 1);
    assert_eq!(
        gone,
        vec!["old plain".to_string(), "discard a.php".to_string()],
        "undo is linear: the older entry goes too"
    );
    assert_eq!(
        j.undo.iter().map(|e| e.label.as_str()).collect::<Vec<_>>(),
        ["recent"],
        "an entry without objects ages out only through the cap"
    );
}

#[test]
fn a_pending_entry_at_load_becomes_a_recovery_banner() {
    let mut j = Journal::empty("/r");
    let id = j.begin(new_entry("discard a.php", UndoKind::Restore), 1);
    j.entry_mut(id).unwrap().before =
        Some(Snapshot { commit: "w".into(), paths: vec!["a.php".into()], untracked: vec![], ..Default::default() });
    let bare = j.begin(new_entry("commit \"y\"", UndoKind::MoveRefs), 2);
    j.recover();
    assert!(j.undo.is_empty(), "pending entries leave the undo stack");
    assert_eq!(j.recovery.len(), 1, "only one with something to restore stays");
    let b = &j.state(None).banners[0];
    assert_eq!((b.kind, b.entry, b.label.as_str(), b.snapshot), (BannerKind::Recovery, id, "discard a.php", true));
    assert!(j.entry_mut(bare).is_none());
}

#[test]
fn the_state_names_the_top_and_why_it_cant_run() {
    let mut j = Journal::empty("/r");
    let s = j.state(None);
    assert_eq!(
        (s.undo, s.undo_blocked.as_deref(), s.redo_blocked.as_deref()),
        (None, Some("Nothing to undo"), Some("Nothing to redo"))
    );
    let id = record(&mut j, "commit \"Fix x\"", 1);
    let s = j.state(None);
    assert_eq!(s.undo, Some(JournalTop { entry: id, label: "commit \"Fix x\"".into(), kind: OpKind::Commit }));
    assert_eq!(s.undo_blocked, None);
    assert_eq!(j.state(Some("rebase")).undo_blocked.as_deref(), Some("Finish or abort the rebase first"));
    let barrier = j.begin(new_entry("push main to origin/main", UndoKind::Barrier), 2);
    j.finalize(barrier);
    assert_eq!(j.state(None).undo_blocked.as_deref(), Some("Push can't be undone"));
    let pending = j.begin(new_entry("commit \"later\"", UndoKind::MoveRefs), 3);
    assert_eq!(j.state(None).undo.unwrap().entry, barrier, "a running op isn't the top");
    j.drop_entry(pending);
}

fn kept(oid: &str, reason: KeptReason) -> KeptStash {
    KeptStash {
        id: 0,
        oid: Some(oid.into()),
        stash_before: None,
        message: format!("autostash before checkout {oid}"),
        label: format!("checkout {oid}"),
        target: Some("feature/x".into()),
        reason,
        created_ms: 1,
        owner: None,
    }
}

/// A v1 file's per-entry autostash becomes a kept record (its banner stays).
#[test]
fn a_v1_journal_migrates_its_autostashes() {
    let data = tempfile::tempdir().unwrap();
    let s = store(data.path());
    std::fs::create_dir_all(data.path().join("journal")).unwrap();
    let entry = |id: u64, outcome: &str| serde_json::json!({"id": id, "atMs": 5, "label": format!("checkout {id}"), "kind": "checkout", "state": "done", "headBefore": {"branch": "main", "oid": "a"}, "headAfter": {"branch": "x", "oid": "a"}, "before": null, "after": null, "indexBefore": null, "undo": "switch", "autostash": {"oid": format!("s{id}"), "message": "autostash before checkout x", "target": "x", "outcome": {"status": outcome}, "dismissed": false}});
    let v1 = serde_json::json!({"version": 1, "worktree": "/r", "nextId": 3, "undo": [entry(1, "refused"), entry(2, "restored")], "redo": [], "recovery": []});
    std::fs::write(s.path(), serde_json::to_vec(&v1).unwrap()).unwrap();
    let j = s.load().unwrap();
    assert_eq!(j.version, JOURNAL_VERSION);
    assert_eq!(j.undo.len(), 2, "the entries stay");
    let b = &j.state(None).banners;
    assert_eq!(b.len(), 1, "only the stash still kept: {b:?}");
    assert_eq!((b[0].kind, b[0].stash.as_deref(), b[0].entry), (BannerKind::AutostashRefused, Some("s1"), 3));
}

/// A record written ahead of a push that never reported back.
#[test]
fn an_unrecorded_push_is_found_by_its_message_or_dropped() {
    let mut j = Journal::empty("/r");
    let mut k = kept("x", KeptReason::Pending);
    (k.oid, k.stash_before, k.owner) = (None, Some("old".into()), Some(Owner { pid: 1, start: 2, instance: 3 }));
    let id = j.keep(k.clone());
    let gone = j.keep(k);
    j.recover_unless(|_| false);
    let stashes = [
        ("new".to_string(), "On main: autostash before checkout x".to_string()),
        ("old".to_string(), "On main: autostash before checkout x".to_string()),
    ];
    j.resolve_unrecorded(&stashes);
    assert_eq!(j.kept.len(), 1, "one stash, one record: the other push stored nothing");
    let b = &j.state(None).banners[0];
    assert_eq!((b.kind, b.entry, b.stash.as_deref()), (BannerKind::Recovery, id, Some("new")));
    assert!(j.kept_mut(gone).is_none());
}

/// An interactive rebase's Abort that never reported back. No banner while
/// its owner runs; found at load, its own banner (the abort may not have run).
#[test]
fn an_abort_that_never_reported_back_gets_its_own_banner() {
    let mut j = Journal::empty("/r");
    let mut k = kept("w", KeptReason::AbortRunning);
    k.owner = Some(Owner { pid: 1, start: 2, instance: 3 });
    let id = j.keep(k);
    assert!(j.state(None).banners.is_empty(), "no banner while it runs");
    j.recover_unless(|_| false);
    let b = &j.state(None).banners[0];
    assert_eq!((b.kind, b.entry, b.stash.as_deref()), (BannerKind::AbortInterrupted, id, Some("w")));
}

#[test]
fn a_kept_stash_shows_its_banner_until_removed() {
    let mut j = Journal::empty("/r");
    let id = j.keep(kept("s", KeptReason::Refused));
    let b = &j.state(None).banners[0];
    assert_eq!(
        (b.kind, b.entry, b.stash.as_deref(), b.target.as_deref()),
        (BannerKind::AutostashRefused, id, Some("s"), Some("feature/x"))
    );
    j.kept_mut(id).unwrap().reason = KeptReason::Conflicts { files: 2, binary: false };
    assert_eq!((j.state(None).banners[0].kind, j.state(None).banners[0].files), (BannerKind::AutostashConflicts, 2));
    j.kept_mut(id).unwrap().reason = KeptReason::Pending;
    assert!(j.state(None).banners.is_empty(), "a running write's stash has no banner");
}

/// Undo, redo, the caps, expiry and drop_through never take a kept stash away.
#[test]
fn stack_maintenance_never_drops_a_kept_stash() {
    let mut j = Journal::empty("/r");
    let first = record(&mut j, "checkout x", 1);
    j.keep(kept("s", KeptReason::Refused));
    j.shift(first, true);
    record(&mut j, "new op", 2); // clears redo
    for n in 0..60 {
        record(&mut j, &format!("op {n}"), 3);
    }
    let last = j.undo_top().unwrap().id;
    j.drop_through(last);
    j.expire(SNAPSHOT_TTL_MS * 10);
    assert_eq!(j.state(None).banners.len(), 1);
}

/// A stash whose write died before restoring it raises the recovery banner.
#[test]
fn an_unrestored_stash_at_load_becomes_a_recovery_banner() {
    let mut j = Journal::empty("/r");
    let mut k = kept("s", KeptReason::Pending);
    k.owner = Some(Owner { pid: 1, start: 2, instance: 3 });
    let id = j.keep(k);
    j.recover_unless(|_| true);
    assert!(j.state(None).banners.is_empty(), "its owner still runs");
    j.recover_unless(|_| false);
    let b = &j.state(None).banners[0];
    assert_eq!((b.kind, b.entry, b.stash.as_deref()), (BannerKind::Recovery, id, Some("s")));
}

#[test]
fn a_corrupt_or_newer_journal_is_set_aside() {
    let data = tempfile::tempdir().unwrap();
    let s = store(data.path());
    s.update(|j| record(j, "one", 1)).unwrap();
    std::fs::write(s.path(), b"{ not json").unwrap();
    assert!(s.load().unwrap().undo.is_empty());
    let aside = |tag: &str| {
        std::fs::read_dir(data.path().join("journal"))
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().contains(tag))
    };
    assert!(aside(".corrupt-"), "the unreadable file is kept, renamed");
    std::fs::write(s.path(), br#"{"version": 99, "worktree": "/r"}"#).unwrap();
    s.update(|j| record(j, "two", 2)).unwrap();
    assert!(aside(".v99-"), "a newer GitVolt's journal is never overwritten");
    assert_eq!(s.load().unwrap().undo.len(), 1);
}

/// Two instances on one file (GITVOLT_MULTI_INSTANCE) never lose each other's entries.
#[test]
fn concurrent_updates_never_interleave() {
    let data = tempfile::tempdir().unwrap();
    let dir = data.path().to_path_buf();
    let threads: Vec<_> = (0..2)
        .map(|t| {
            let dir = dir.clone();
            std::thread::spawn(move || {
                for n in 0..20 {
                    store(&dir).update(|j| record(j, &format!("t{t} {n}"), n)).unwrap();
                }
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
    assert_eq!(store(&dir).load().unwrap().undo.len(), 40);
}

#[test]
fn an_entry_shifts_between_the_stacks() {
    let mut j = Journal::empty("/r");
    let id = record(&mut j, "one", 1);
    j.shift(id, true);
    assert!(j.undo.is_empty());
    assert_eq!(j.redo_top().unwrap().id, id);
    j.shift(id, false);
    assert_eq!(j.undo_top().unwrap().id, id);
    assert!(j.redo.is_empty(), "a redo doesn't clear what's left to redo, but this was the only one");
}

/// A v2 journal loads unchanged and is written back as v3.
#[test]
fn a_v2_journal_loads_and_is_rewritten_as_v3() {
    let data = tempfile::tempdir().unwrap();
    let s = store(data.path());
    s.update(|j| j.version = 2).unwrap();
    assert_eq!(s.load().unwrap().version, JOURNAL_VERSION);
    s.update(|_| ()).unwrap();
    let raw: serde_json::Value = serde_json::from_slice(&std::fs::read(s.path()).unwrap()).unwrap();
    assert_eq!(raw["version"], 3);
}

/// A paused merge, with its autostash kept `Paused`.
fn pause(j: &mut Journal, now: i64) -> (u64, u64) {
    let stash = j.keep(kept("s", KeptReason::Paused));
    let id = j.begin(new_entry("merge feature into main", UndoKind::Rewind), now);
    let e = j.entry_mut(id).unwrap();
    e.state = EntryState::Paused;
    e.paused = Some(PausedOp {
        kind: PausedKind::Merge,
        target: "feature".into(),
        refs_before: Default::default(),
        autostash: Some(stash),
        target_oid: None,
        put_back: Vec::new(),
        picked: Vec::new(),
        irebase: None,
    });
    (id, stash)
}

/// The cap, expiry and drop_through never take a paused entry (its autostash
/// would be left with no banner and no way back).
#[test]
fn a_paused_entry_outlives_the_cap_expiry_and_drop_through() {
    let day = 24 * 60 * 60 * 1000;
    let mut j = Journal::empty("/r");
    let (id, _) = pause(&mut j, 0);
    for n in 0..60 {
        record(&mut j, &format!("op {n}"), n);
    }
    assert_eq!(j.undo.len(), MAX_ENTRIES);
    assert_eq!(j.paused().map(|e| e.id), Some(id), "the cap skips it");
    let snap = j.begin(new_entry("discard a.php", UndoKind::Restore), day);
    j.entry_mut(snap).unwrap().before =
        Some(Snapshot { commit: "w".into(), paths: vec!["a.php".into()], untracked: vec![], ..Default::default() });
    assert!(j.finalize(snap));
    j.expire(20 * day);
    assert_eq!(j.paused().map(|e| e.id), Some(id), "expiry skips it");
    assert_eq!(j.undo.len(), 1, "everything else older than the stale snapshot went");
    let last = record(&mut j, "later", 20 * day);
    j.drop_through(last);
    assert_eq!(j.undo.iter().map(|e| e.id).collect::<Vec<_>>(), [id], "drop_through skips it");
}

/// A paused stash whose entry is gone gets its banner at load.
#[test]
fn an_orphaned_paused_stash_gets_a_banner_at_load() {
    let mut j = Journal::empty("/r");
    let (id, stash) = pause(&mut j, 0);
    j.recover_unless(|_| false);
    assert!(j.state(None).banners.is_empty(), "its entry still waits: no banner");
    j.drop_entry(id);
    j.recover_unless(|_| false);
    let b = &j.state(None).banners[0];
    assert_eq!((b.kind, b.entry), (BannerKind::Recovery, stash));
}

#[test]
fn journal_changed_serializes() {
    let ev = crate::events::AppEvent::JournalChanged {
        repo: 1,
        worktree: "/r".into(),
        state: Journal::empty("/r").state(None),
    };
    let v = serde_json::to_value(&ev).unwrap();
    assert_eq!(v["type"], "journalChanged");
    assert_eq!(v["state"]["undoBlocked"], "Nothing to undo");
}

// --- notes and barriers below ---
#[test]
fn a_barrier_below_sits_under_the_pending_entry_and_clears_redo() {
    let mut j = Journal::empty("/r");
    let old = j.begin(new_entry("commit \"x\"", UndoKind::MoveRefs), 1);
    j.entry_mut(old).unwrap().refs.push(RefMove {
        name: "refs/heads/main".into(),
        old: None,
        new: Some("a".repeat(40)),
    });
    assert!(j.finalize(old));
    j.shift(old, true);
    assert_eq!(j.redo.len(), 1);
    let id = j.begin(new_entry("delete branch x", UndoKind::MoveRefs), 2);
    let barrier =
        j.barrier_before(id, "delete origin/x".into(), OpKind::Push, HeadState::default(), 2).expect("inserted");
    let ids: Vec<u64> = j.undo.iter().map(|e| e.id).collect();
    assert_eq!(ids, [barrier, id], "the barrier is just below the pending entry");
    let b = j.undo.iter().find(|e| e.id == barrier).unwrap();
    assert_eq!((b.state, b.undo, b.label.as_str()), (EntryState::Done, UndoKind::Barrier, "delete origin/x"));
    assert!(j.redo.is_empty(), "a push is a new operation: redo clears");
    assert_eq!(j.barrier_before(999, "x".into(), OpKind::Push, HeadState::default(), 3), None);
}

#[test]
fn an_entry_note_survives_a_round_trip_and_old_files_have_none() {
    let mut j = Journal::empty("/r");
    let id = j.begin(new_entry("delete branch x", UndoKind::MoveRefs), 1);
    j.entry_mut(id).unwrap().note = Some("origin/x stays deleted".into());
    let back: Journal = serde_json::from_str(&serde_json::to_string(&j).unwrap()).unwrap();
    assert_eq!(back.undo[0].note.as_deref(), Some("origin/x stays deleted"));
    let mut v = serde_json::to_value(&j).unwrap();
    v["undo"][0].as_object_mut().unwrap().remove("note");
    let old: Journal = serde_json::from_value(v).unwrap();
    assert_eq!(old.undo[0].note, None);
}
