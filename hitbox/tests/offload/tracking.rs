//! Tests that `OffloadManager` tracks each registered task on its own, from
//! `register` until the task's future is dropped.

use std::future::pending;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hitbox::offload::{OffloadConfig, OffloadManager, TimeoutPolicy};
use hitbox_core::{CacheKey, OffloadKey};
use tokio::runtime::Builder;
use tokio::sync::oneshot;
use tokio::time::{sleep, timeout};

/// Long enough for a task that has ended to wake `wait_all`, short enough
/// for a test that fails.
const WAIT: Duration = Duration::from_secs(2);

/// How long a test waits to show that `wait_all` keeps waiting.
const SHORT: Duration = Duration::from_millis(100);

/// The key that the tests register their tasks under.
fn key() -> OffloadKey {
    OffloadKey::keyed(CacheKey::from_str("tracking", "key"), "revalidate")
}

/// A second key, for tasks that a cancel of [`key`] must not reach.
fn other_key() -> OffloadKey {
    OffloadKey::keyed(CacheKey::from_str("tracking", "other"), "revalidate")
}

fn without_deduplication() -> OffloadManager {
    OffloadManager::new(OffloadConfig::builder().deduplicate(false).build())
}

/// A task started by [`start`].
struct Started {
    /// Ends the task.
    end: oneshot::Sender<()>,
    /// Resolves, with an error, when the task's future is dropped.
    dropped: oneshot::Receiver<()>,
}

/// Registers a task under `key` that runs until it is cancelled or
/// [`Started::end`] is sent, and returns once the task runs.
async fn start(manager: &OffloadManager, key: OffloadKey) -> Started {
    let (runs, has_started) = oneshot::channel();
    let (end, ends) = oneshot::channel::<()>();
    let (alive, dropped) = oneshot::channel::<()>();
    let registered = manager.register(key, async move {
        let _alive = alive;
        runs.send(()).unwrap();
        ends.await.ok();
    });
    assert!(registered, "the task was not registered");
    has_started.await.unwrap();
    Started { end, dropped }
}

/// Whether a task's future is dropped within [`WAIT`].
async fn ended(dropped: oneshot::Receiver<()>) -> bool {
    timeout(WAIT, dropped).await.is_ok()
}

/// A task that replaces a cancelled task under the same key stays tracked
/// after the cancelled task ends.
#[tokio::test]
async fn a_task_that_replaces_a_cancelled_task_stays_tracked() {
    let manager = without_deduplication();
    let first = start(&manager, key()).await;
    assert!(manager.cancel(&key()));
    // Registered before this test yields, so before the cancelled task ends.
    let second = start(&manager, key()).await;
    assert!(ended(first.dropped).await, "the cancelled task did not end");

    assert!(
        !manager.wait_all_timeout(SHORT).await,
        "wait_all returned while the replacement runs"
    );
    assert!(
        manager.is_in_flight(&key()),
        "the replacement is not in flight"
    );
    assert!(
        manager.cancel(&key()),
        "cancel did not find the replacement"
    );
    assert!(
        manager.wait_all_timeout(WAIT).await,
        "wait_all missed the cancelled replacement"
    );
    assert!(ended(second.dropped).await);
}

/// Without deduplication, `wait_all` waits for every task under a key, not
/// only for the one registered last.
#[tokio::test]
async fn wait_all_waits_for_every_task_under_one_key_without_deduplication() {
    let manager = without_deduplication();
    let first = start(&manager, key()).await;
    let second = start(&manager, key()).await;

    first.end.send(()).unwrap();
    assert!(ended(first.dropped).await, "the first task did not end");

    assert!(
        !manager.wait_all_timeout(SHORT).await,
        "wait_all returned while the second task runs"
    );
    assert!(
        manager.is_in_flight(&key()),
        "the second task is not in flight"
    );
    assert_eq!(manager.active_task_count(), 1);
    assert_eq!(manager.total_task_count(), 1);

    second.end.send(()).unwrap();
    assert!(
        manager.wait_all_timeout(WAIT).await,
        "wait_all missed the end of the second task"
    );
}

/// Without deduplication, `cancel` cancels every task under the key.
#[tokio::test]
async fn cancel_cancels_every_task_under_one_key_without_deduplication() {
    let manager = without_deduplication();
    let first = start(&manager, key()).await;
    let second = start(&manager, key()).await;
    assert_eq!(manager.active_task_count(), 2);
    assert_eq!(manager.total_task_count(), 2);

    assert!(manager.cancel(&key()));

    assert!(
        ended(first.dropped).await,
        "the first task was not cancelled"
    );
    assert!(
        ended(second.dropped).await,
        "the second task was not cancelled"
    );
    assert!(manager.wait_all_timeout(WAIT).await);
    assert!(!manager.is_in_flight(&key()));
}

/// Registers a task when it is dropped.
struct RegisterOnDrop(OffloadManager);

impl Drop for RegisterOnDrop {
    fn drop(&mut self) {
        self.0
            .register(OffloadKey::auto("registered at shutdown"), pending::<()>());
    }
}

/// A runtime that shuts down drops a task that was never polled, and drops
/// a task registered during the shutdown inside `tokio::spawn`; the manager
/// tracks neither afterwards.
#[test]
fn runtime_shutdown_leaves_no_task_tracked() {
    let manager = OffloadManager::with_defaults();
    let runtime = Builder::new_current_thread().build().unwrap();
    let register_on_drop = RegisterOnDrop(manager.clone());

    // `block_on` returns before the runtime polls the task.
    let registered = runtime.block_on(async {
        manager.register(OffloadKey::auto("never polled"), async move {
            let _register_on_drop = register_on_drop;
            pending::<()>().await;
        })
    });
    assert!(registered);
    drop(runtime);

    assert_eq!(manager.total_task_count(), 0);
}

/// What [`RecordOnDrop`] saw while the task's future was dropped.
#[derive(Debug, PartialEq)]
struct SeenOnDrop {
    in_flight: bool,
    tracked: usize,
    key_registered_again: bool,
}

/// Records what the manager reports while the task's future is dropped.
struct RecordOnDrop {
    manager: OffloadManager,
    seen: Arc<Mutex<Option<SeenOnDrop>>>,
}

impl Drop for RecordOnDrop {
    fn drop(&mut self) {
        let seen = SeenOnDrop {
            in_flight: self.manager.is_in_flight(&key()),
            tracked: self.manager.total_task_count(),
            key_registered_again: self.manager.register(key(), async {}),
        };
        *self.seen.lock().unwrap() = Some(seen);
    }
}

/// A cancelled task stays tracked, and keeps its key, until its future has
/// been dropped: whether it was cancelled before its first poll or while it
/// waited.
#[tokio::test]
async fn a_task_stays_tracked_until_its_future_is_dropped() {
    for polled in [false, true] {
        let manager = OffloadManager::with_defaults();
        let seen = Arc::new(Mutex::new(None));
        let record_on_drop = RecordOnDrop {
            manager: manager.clone(),
            seen: seen.clone(),
        };
        assert!(manager.register(key(), async move {
            let _record_on_drop = record_on_drop;
            pending::<()>().await;
        }));
        if polled {
            // A current-thread runtime polls the task while this test yields.
            tokio::task::yield_now().await;
        }

        manager.cancel_all();
        assert!(manager.wait_all_timeout(WAIT).await);

        assert_eq!(
            seen.lock().unwrap().take(),
            Some(SeenOnDrop {
                in_flight: true,
                tracked: 1,
                key_registered_again: false,
            }),
            "polled before the cancel: {polled}"
        );
    }
}

/// `cancel` stops a deduplicated task, and its key can be registered again.
#[tokio::test]
async fn cancel_cancels_a_deduplicated_task() {
    let manager = OffloadManager::with_defaults();
    let task = start(&manager, key()).await;

    assert!(manager.cancel(&key()));

    assert!(ended(task.dropped).await, "the cancelled task did not end");
    assert!(manager.wait_all_timeout(WAIT).await);
    assert!(!manager.cancel(&key()), "cancel found the ended task");
    assert!(manager.register(key(), async {}), "the key is still taken");
}

/// Without deduplication, `cancel` stops only the tasks under its own key.
#[tokio::test]
async fn cancel_leaves_tasks_under_other_keys_running() {
    let manager = without_deduplication();
    let cancelled = start(&manager, key()).await;
    let other = start(&manager, other_key()).await;

    assert!(manager.cancel(&key()));

    assert!(
        ended(cancelled.dropped).await,
        "the cancelled task did not end"
    );
    assert!(manager.is_in_flight(&other_key()));
    assert!(
        !manager.wait_all_timeout(SHORT).await,
        "wait_all returned while the other task runs"
    );
    other.end.send(()).unwrap();
    assert!(manager.wait_all_timeout(WAIT).await);
}

/// The timeout of the tests for timeout policies: short, so that a task that
/// waits a few times as long is past it.
const TIMEOUT: Duration = Duration::from_millis(20);

fn with_timeout_policy(policy: TimeoutPolicy) -> OffloadManager {
    OffloadManager::new(OffloadConfig::builder().timeout_policy(policy).build())
}

/// Under `TimeoutPolicy::Cancel`, a task past its timeout is dropped and is no
/// longer tracked.
#[tokio::test]
async fn a_cancel_timeout_drops_a_task_that_runs_too_long() {
    let manager = with_timeout_policy(TimeoutPolicy::Cancel(TIMEOUT));
    let task = start(&manager, key()).await;

    assert!(
        ended(task.dropped).await,
        "the timeout did not drop the task"
    );
    assert!(manager.wait_all_timeout(WAIT).await);
    assert_eq!(manager.total_task_count(), 0);
}

/// Under `TimeoutPolicy::Cancel`, a task within its timeout runs to the end.
#[tokio::test]
async fn a_task_within_its_cancel_timeout_completes() {
    let manager = with_timeout_policy(TimeoutPolicy::Cancel(WAIT));
    let (done, completed) = oneshot::channel();

    assert!(manager.register(key(), async move {
        done.send(()).unwrap();
    }));

    assert_eq!(completed.await, Ok(()), "the task did not complete");
    assert!(manager.wait_all_timeout(WAIT).await);
    assert_eq!(manager.total_task_count(), 0);
}

/// Under `TimeoutPolicy::Warn`, a task past its threshold still runs to the
/// end.
#[tokio::test]
async fn a_warn_timeout_lets_a_slow_task_complete() {
    let manager = with_timeout_policy(TimeoutPolicy::Warn(TIMEOUT));
    let (done, completed) = oneshot::channel();

    assert!(manager.register(key(), async move {
        sleep(TIMEOUT * 3).await;
        done.send(()).unwrap();
    }));

    assert_eq!(completed.await, Ok(()), "the task did not complete");
    assert!(manager.wait_all_timeout(WAIT).await);
    assert_eq!(manager.total_task_count(), 0);
}
