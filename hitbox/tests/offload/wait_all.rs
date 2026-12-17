//! Tests that `OffloadManager::wait_all` returns once the last task ends,
//! however the task ends.

use std::future::pending;
use std::time::Duration;

use hitbox::offload::OffloadManager;
use hitbox_core::{CacheKey, OffloadKey};
use tokio::sync::oneshot;
use tokio::task::{JoinHandle, yield_now};
use tokio::time::sleep;

/// Long enough for a task that has ended to wake `wait_all`, short enough
/// for a test that fails.
const WAIT: Duration = Duration::from_secs(2);

/// Rounds of the multi-thread test; before the fix it lost a task within
/// the first few dozen rounds.
const ROUNDS: usize = 20_000;

/// How long one round of the multi-thread test may wait.
const ROUND_WAIT: Duration = Duration::from_millis(500);

/// Starts `wait_all` in its own task and lets it reach its wait.
async fn waiter(manager: &OffloadManager) -> JoinHandle<bool> {
    let manager = manager.clone();
    let waiter = tokio::spawn(async move { manager.wait_all_timeout(WAIT).await });
    sleep(Duration::from_millis(20)).await;
    waiter
}

/// A task that panics while `wait_all` waits still ends the wait.
#[tokio::test]
async fn wait_all_returns_when_a_task_panics() {
    let manager = OffloadManager::with_defaults();
    let (start, started) = oneshot::channel::<()>();
    manager.register(OffloadKey::auto("panics"), async move {
        started.await.ok();
        panic!("the offloaded task fails");
    });
    let waiter = waiter(&manager).await;

    start.send(()).unwrap();

    assert!(
        waiter.await.unwrap(),
        "wait_all missed a task that panicked"
    );
    assert_eq!(manager.total_task_count(), 0);
}

/// A task that is cancelled while `wait_all` waits still ends the wait.
#[tokio::test]
async fn wait_all_returns_when_its_tasks_are_cancelled() {
    let manager = OffloadManager::with_defaults();
    manager.register(OffloadKey::auto("never ends"), pending::<()>());
    let waiter = waiter(&manager).await;

    manager.cancel_all();

    assert!(waiter.await.unwrap(), "wait_all missed a cancelled task");
    assert_eq!(manager.total_task_count(), 0);
}

/// A task cancelled before its first poll still ends the wait, and its key
/// can be registered again.
#[tokio::test]
async fn wait_all_returns_when_a_task_is_cancelled_before_its_first_poll() {
    let manager = OffloadManager::with_defaults();
    let key = OffloadKey::keyed(CacheKey::from_str("wait_all", "unpolled"), "revalidate");
    assert!(manager.register(key.clone(), pending::<()>()));

    // A current-thread runtime can't poll the task before this test yields.
    manager.cancel_all();

    assert!(
        manager.wait_all_timeout(WAIT).await,
        "wait_all missed a task cancelled before its first poll"
    );
    assert_eq!(manager.total_task_count(), 0);
    assert!(
        manager.register(key, async {}),
        "the key of the cancelled task is still taken"
    );
}

/// On a multi-thread runtime the last task can end while `wait_all` checks
/// for tasks; `wait_all` must still return.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn wait_all_returns_when_the_last_task_ends_during_the_check() {
    let manager = OffloadManager::with_defaults();
    for round in 0..ROUNDS {
        manager.register(OffloadKey::auto("short"), async {
            yield_now().await;
        });
        assert!(
            manager.wait_all_timeout(ROUND_WAIT).await,
            "wait_all missed the last task in round {round}"
        );
    }
}
