use super::*;
use std::sync::Arc;
use std::time::Duration;

fn queue() -> (Arc<WriteQueue>, Arc<Mutex<Vec<QueueStatePayload>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    (Arc::new(WriteQueue::new(Box::new(move |s: &QueueStatePayload| log.lock().unwrap().push(s.clone())))), seen)
}

fn token() -> CancellationToken {
    CancellationToken::new()
}

#[tokio::test]
async fn items_run_in_click_order_and_a_second_push_is_queued_not_dropped() {
    let (q, _) = queue();
    let a = q.enqueue("push dev", OpKind::Push, 1);
    let b = q.enqueue("push dev", OpKind::Push, 2);
    let c = q.enqueue("commit \"x\"", OpKind::Commit, 3);
    assert_eq!(
        q.state().queued.iter().map(|i| i.op).collect::<Vec<_>>(),
        [1, 2, 3],
        "the second push is queued, not dropped"
    );
    let order = Mutex::new(Vec::new());
    let run = |t, n: u64| {
        let (q, order) = (&q, &order);
        async move {
            let s = q.turn(t).await.unwrap();
            order.lock().unwrap().push(n);
            tokio::time::sleep(Duration::from_millis(20)).await;
            s.finish(None, &[]);
        }
    };
    // Polled in reverse: the queue alone decides the order.
    tokio::join!(run(c, 3), run(b, 2), run(a, 1));
    assert_eq!(*order.lock().unwrap(), [1, 2, 3]);
}

#[tokio::test]
async fn removing_a_queued_item_cancels_only_it() {
    let (q, _) = queue();
    let a = q.enqueue("a", OpKind::Commit, 1);
    let b = q.enqueue("b", OpKind::Commit, 2);
    let c = q.enqueue("c", OpKind::Commit, 3);
    let sa = q.turn(a).await.unwrap();
    let b_id = q.state().queued[0].id;
    assert!(q.remove(b_id));
    assert!(!q.remove(b_id), "once");
    let s = q.state();
    assert_eq!(s.queued.iter().map(|i| i.op).collect::<Vec<_>>(), [3], "gone at once");
    assert_eq!(s.running.map(|i| i.op), Some(1), "the running one carries on");
    assert_eq!(q.turn(b).await.err().map(|e| e.kind), Some(GbErrorKind::Cancelled));
    assert!(q.state().stopped.is_none(), "a removal stops nothing");
    sa.finish(None, &[]);
    q.turn(c).await.unwrap().finish(None, &[]);
    assert!(q.lock().dropped.is_empty());
    // Removed, then dropped without its turn: nothing is left behind either.
    let d = q.enqueue("d", OpKind::Commit, 4);
    assert!(q.remove(q.state().queued[0].id));
    drop(d);
    assert!(q.lock().dropped.is_empty(), "no leak");
}

#[tokio::test]
async fn a_waiter_cancelled_before_its_turn_leaves_at_once_and_stops_nothing() {
    let (q, seen) = queue();
    let a = q.enqueue("a", OpKind::Commit, 1);
    let cancel = token();
    let b = q.enqueue("fetch repo", OpKind::Fetch, 2).cancel_on(cancel.clone());
    let c = q.enqueue("c", OpKind::Commit, 3);
    let sa = q.turn(a).await.unwrap();
    let (b_turn, ()) = tokio::join!(q.turn(b), async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        seen.lock().unwrap().clear();
        cancel.cancel();
    });
    assert_eq!(b_turn.err().map(|e| e.kind), Some(GbErrorKind::Cancelled), "no waiting for a's end");
    let s = q.state();
    assert_eq!(s.queued.iter().map(|i| i.op).collect::<Vec<_>>(), [3]);
    assert_eq!(s.running.map(|i| i.op), Some(1));
    assert!(s.stopped.is_none());
    assert_eq!(seen.lock().unwrap().last().map(|s| s.queued.len()), Some(1), "announced");
    sa.finish(None, &[]);
    q.turn(c).await.unwrap().finish(None, &[]);
    assert_eq!(q.state(), QueueStatePayload::default());
}

#[tokio::test]
async fn a_failure_stops_the_rest_until_resume_and_clear_drops_them() {
    let (q, _) = queue();
    let a = q.enqueue("push dev", OpKind::Push, 1);
    let b = q.enqueue("b", OpKind::Commit, 2);
    let c = q.enqueue("c", OpKind::Commit, 3);
    q.turn(a).await.unwrap().finish(Some(&GbError::other("rejected")), &[]);
    let s = q.state();
    assert_eq!(s.stopped, Some(QueueStop { label: "push dev".into(), message: "rejected".into() }));
    assert_eq!(s.queued.len(), 2, "not run, still listed");
    let (b_turn, ()) = tokio::join!(q.turn(b), async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(q.state().running.is_none(), "b waits while stopped");
        q.resume();
    });
    b_turn.unwrap().finish(None, &[]);
    q.turn(c).await.unwrap().finish(None, &[]);
    // Stopped again, then Clear drops what's behind.
    let e = q.enqueue("e", OpKind::Commit, 5);
    let d = q.enqueue("d", OpKind::Commit, 4);
    q.turn(e).await.unwrap().finish(Some(&GbError::other("hook failed")), &[]);
    assert_eq!(q.state().stopped.map(|s| s.label), Some("e".into()));
    q.clear();
    assert_eq!(q.turn(d).await.err().map(|e| e.kind), Some(GbErrorKind::Cancelled));
    assert_eq!(q.state(), QueueStatePayload::default());
}

/// Stop-on-failure protects what was queued behind the failed item: with nothing behind it,
/// the queue stays open and the next action runs at once.
#[tokio::test]
async fn a_failure_with_nothing_queued_leaves_the_queue_open() {
    let (q, _) = queue();
    let a = q.enqueue("fetch repo", OpKind::Fetch, 1);
    q.turn(a).await.unwrap().finish(Some(&GbError::other("Could not resolve host")), &[]);
    assert_eq!(q.state(), QueueStatePayload::default(), "no Stopped chip");
    let b = q.enqueue("fetch repo", OpKind::Fetch, 2);
    tokio::time::timeout(Duration::from_secs(1), q.turn(b)).await.expect("runs at once").unwrap().finish(None, &[]);
}

/// A Cancel is a choice about the one item, not a failure: the items behind it run.
#[tokio::test]
async fn cancelling_the_running_item_lets_the_next_one_run() {
    let (q, _) = queue();
    let a = q.enqueue("push dev", OpKind::Push, 1);
    let b = q.enqueue("b", OpKind::Commit, 2);
    q.turn(a).await.unwrap().finish(Some(&GbError::new(GbErrorKind::Cancelled, "Cancelled")), &[]);
    assert!(q.state().stopped.is_none());
    tokio::time::timeout(Duration::from_secs(1), q.turn(b)).await.expect("runs at once").unwrap().finish(None, &[]);
}

#[tokio::test]
async fn expect_is_carried_forward_by_the_moves_ahead_only() {
    let (q, _) = queue();
    let a = q.enqueue("commit", OpKind::Commit, 1);
    let b = q.enqueue("push", OpKind::Push, 2);
    let mv =
        |name: &str, old: &str, new: &str| RefMove { name: name.into(), old: Some(old.into()), new: Some(new.into()) };
    q.turn(a).await.unwrap().finish(None, &[mv("refs/heads/main", "x", "y"), mv("HEAD", "x", "y")]);
    let sb = q.turn(b).await.unwrap();
    let shown = Expect {
        head: Some("x".into()),
        refs: [
            ("refs/heads/main".to_string(), Some("x".to_string())),
            ("refs/heads/other".to_string(), Some("z".to_string())),
        ]
        .into(),
    };
    let carried = sb.carry(&shown);
    assert_eq!(carried.head.as_deref(), Some("y"));
    assert_eq!(carried.refs["refs/heads/main"].as_deref(), Some("y"), "the commit ahead moved it");
    assert_eq!(
        carried.refs["refs/heads/other"].as_deref(),
        Some("z"),
        "anything else stays: an outside move is RefMoved"
    );
    sb.finish(None, &[]);
    // A later item enqueued after the commit ran sees no carry: what it was shown is current.
    let c = q.enqueue("c", OpKind::Commit, 3);
    assert_eq!(q.turn(c).await.unwrap().carry(&shown), shown);
}

#[tokio::test]
async fn a_background_slot_runs_only_when_idle_and_an_enqueue_cancels_it() {
    let (q, _) = queue();
    let bg = token();
    let slot = q.try_background(bg.clone()).expect("idle");
    assert!(q.try_background(token()).is_none(), "one at a time");
    let a = q.enqueue("commit", OpKind::Commit, 1);
    assert!(bg.is_cancelled(), "a user op cancels the background fetch");
    let (a_turn, ()) = tokio::join!(q.turn(a), async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(q.state().running.is_none(), "it waits until the fetch has stopped");
        drop(slot);
    });
    a_turn.unwrap().finish(None, &[]);
    let busy = q.enqueue("b", OpKind::Commit, 2);
    assert!(q.try_background(token()).is_none(), "not while anything is queued");
    q.turn(busy).await.unwrap().finish(None, &[]);
    assert!(q.try_background(token()).is_some());
}

#[tokio::test]
async fn a_dropped_ticket_or_slot_never_blocks_the_queue() {
    let (q, _) = queue();
    let a = q.enqueue("a", OpKind::Commit, 1);
    let b = q.enqueue("b", OpKind::Commit, 2);
    let c = q.enqueue("c", OpKind::Commit, 3);
    drop(a);
    let sb = q.turn(b).await.unwrap();
    drop(sb);
    assert_eq!(
        q.state().stopped.map(|s| s.message),
        Some("Interrupted".into()),
        "a dropped running item counts as failed"
    );
    drop(c);
}

#[tokio::test]
async fn every_change_is_announced() {
    let (q, seen) = queue();
    let a = q.enqueue("a", OpKind::Commit, 1);
    q.turn(a).await.unwrap().finish(None, &[]);
    let states = seen.lock().unwrap().clone();
    assert_eq!(states.len(), 3, "queued, running, done");
    assert_eq!(states[0].queued.len(), 1);
    assert!(states[1].running.is_some());
    assert_eq!(states[2], QueueStatePayload::default());
}
