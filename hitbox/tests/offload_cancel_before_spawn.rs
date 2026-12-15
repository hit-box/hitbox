//! A cancel that reaches `OffloadManager` between `register` reserving a task
//! and attaching its handle.
//!
//! The test watches the task's span to cancel inside that window. It has a
//! binary of its own: tracing caches per callsite whether a subscriber wants a
//! span, and another test creating the first `offload_task` span on another
//! thread would cache "no" for this one.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use hitbox::offload::OffloadManager;
use hitbox_core::{CacheKey, OffloadKey};
use tokio::runtime::Builder;
use tracing::span::{Attributes, Id, Record};
use tracing::subscriber::with_default;
use tracing::{Event, Metadata, Subscriber};

/// Long enough for a task that has ended to wake `wait_all`, short enough
/// for a test that fails.
const WAIT: Duration = Duration::from_secs(2);

fn key() -> OffloadKey {
    OffloadKey::keyed(CacheKey::from_str("cancel", "key"), "revalidate")
}

/// Cancels [`key`] from inside `register`: `register` creates the task's
/// span after it has reserved the task and before it spawns it.
struct CancelOnSpan {
    manager: OffloadManager,
    /// What the cancel returned; empty while no span has been created.
    found: Arc<OnceLock<bool>>,
}

impl Subscriber for CancelOnSpan {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, span: &Attributes<'_>) -> Id {
        if span.metadata().name() == "offload_task" {
            self.found.get_or_init(|| self.manager.cancel(&key()));
        }
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, _: &Record<'_>) {}

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, _: &Event<'_>) {}

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}

/// A cancel that arrives after `register` has reserved a task but before it
/// has the task's handle still cancels the task.
#[tokio::test]
async fn a_cancel_before_the_task_is_spawned_aborts_the_task() {
    let manager = OffloadManager::with_defaults();
    let found = Arc::new(OnceLock::new());
    let ran = Arc::new(AtomicBool::new(false));
    let canceller = CancelOnSpan {
        manager: manager.clone(),
        found: found.clone(),
    };

    let task_ran = ran.clone();
    let registered = with_default(canceller, || {
        manager.register(key(), async move {
            task_ran.store(true, Ordering::SeqCst);
        })
    });

    assert!(registered);
    let found = found
        .get()
        .copied()
        .expect("the subscriber never saw the span of the task");
    assert!(found, "the cancel did not find the reserved task");
    assert!(
        manager.wait_all_timeout(WAIT).await,
        "wait_all missed the cancelled task"
    );
    assert!(
        !ran.load(Ordering::SeqCst),
        "the task ran though it was cancelled"
    );
    assert_eq!(manager.total_task_count(), 0);
}

/// How many tasks [`a_task_cancelled_before_spawn_never_runs_on_worker_threads`]
/// registers. Without the cancel check on the first poll, a worker ran about
/// 1 in 2,000 of them.
const ROUNDS: usize = 20_000;

/// Like [`CancelOnSpan`], for many registrations: records each cancel.
struct CancelEachSpan {
    manager: OffloadManager,
    found: Arc<Mutex<Option<bool>>>,
}

impl Subscriber for CancelEachSpan {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, span: &Attributes<'_>) -> Id {
        if span.metadata().name() == "offload_task" {
            *self.found.lock().unwrap() = Some(self.manager.cancel(&key()));
        }
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, _: &Record<'_>) {}

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, _: &Event<'_>) {}

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}

/// On a multi-thread runtime a worker can poll a task before `register` has
/// its handle; a task cancelled before that still never runs.
#[test]
fn a_task_cancelled_before_spawn_never_runs_on_worker_threads() {
    let runtime = Builder::new_multi_thread()
        .worker_threads(3)
        .enable_all()
        .build()
        .unwrap();
    let _runtime = runtime.enter();
    let manager = OffloadManager::with_defaults();
    let found = Arc::new(Mutex::new(None));
    let ran = Arc::new(AtomicUsize::new(0));
    let canceller = CancelEachSpan {
        manager: manager.clone(),
        found: found.clone(),
    };

    with_default(canceller, || {
        for _ in 0..ROUNDS {
            *found.lock().unwrap() = None;
            let ran = ran.clone();
            assert!(manager.register(key(), async move {
                ran.fetch_add(1, Ordering::SeqCst);
            }));
            assert_eq!(
                *found.lock().unwrap(),
                Some(true),
                "the cancel did not find the reserved task"
            );
            assert!(runtime.block_on(manager.wait_all_timeout(WAIT)));
        }
    });

    assert_eq!(ran.load(Ordering::SeqCst), 0, "cancelled tasks ran");
}
