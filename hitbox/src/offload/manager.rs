//! OffloadManager implementation for background task execution.

use std::future::Future;
use std::hash::Hash;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};
use std::time::Instant;

use dashmap::DashMap;
use dashmap::mapref::entry::Entry;
use hitbox_core::OffloadKey as CoreOffloadKey;
use pin_project::pin_project;
use smol_str::SmolStr;
use tokio::sync::Notify;
use tokio::task::{AbortHandle, JoinHandle};
use tracing::{Instrument, Span, debug, info_span, warn};

use crate::CacheKey;

use super::policy::{OffloadConfig, TimeoutPolicy};

#[cfg(feature = "metrics")]
use crate::metrics::{
    OFFLOAD_TASK_DURATION, OFFLOAD_TASKS_ACTIVE, OFFLOAD_TASKS_COMPLETED,
    OFFLOAD_TASKS_DEDUPLICATED, OFFLOAD_TASKS_SPAWNED, OFFLOAD_TASKS_TIMEOUT,
};

/// Key for identifying offloaded tasks.
///
/// # Deprecation
///
/// This type will be removed in version 0.3. Use [`hitbox_core::OffloadKey`] instead.
#[deprecated(
    since = "0.2.1",
    note = "use `hitbox_core::OffloadKey` instead, will be removed in 0.3"
)]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum OffloadKey {
    /// Key derived from cache key (enables deduplication for cache operations).
    Cache(CacheKey),
    /// Auto-generated key for non-cache tasks with a kind prefix.
    Generated {
        /// Kind of the task (e.g., "revalidate", "warmup", "cleanup").
        kind: SmolStr,
        /// Unique identifier within the kind.
        id: u64,
    },
}

#[allow(deprecated)]
impl OffloadKey {
    /// Returns the key type for metrics labels.
    ///
    /// For `Cache` keys returns "cache".
    /// For `Generated` keys returns the kind.
    pub fn key_type(&self) -> SmolStr {
        match self {
            Self::Cache(_) => SmolStr::new_static("cache"),
            Self::Generated { kind, .. } => kind.clone(),
        }
    }
}

#[allow(deprecated)]
impl From<CacheKey> for OffloadKey {
    fn from(key: CacheKey) -> Self {
        Self::Cache(key)
    }
}

/// Handle to a spawned offload task.
#[derive(Debug)]
pub struct OffloadHandle {
    handle: JoinHandle<()>,
}

impl OffloadHandle {
    /// Check if the task is finished.
    pub fn is_finished(&self) -> bool {
        self.handle.is_finished()
    }

    /// Abort the task.
    pub fn abort(&self) {
        self.handle.abort();
    }
}

/// Internal state shared across clones.
///
/// Each call to [`OffloadManager::register`] that accepts a task creates one
/// registration with its own id. The registration lives in `tasks` from
/// before the task is spawned until the task's future is dropped:
///
/// 1. `register` takes the key in `dedup_index` (deduplicated keys only) and
///    reserves the registration in `tasks`, without a handle.
/// 2. It creates the task's [`TaskEnd`] and puts it with the task's future
///    in a [`Tracked`] wrapper.
/// 3. It spawns the wrapper with no map lock held, because tokio can drop
///    the wrapper, and `TaskEnd` with it, inside `spawn`.
/// 4. It attaches the handle, unless the registration is already gone; a
///    cancel that came before the handle makes it abort the task instead.
///    A task cancelled before its first poll never starts: the wrapper checks
///    the cancel before it polls the task.
/// 5. When the wrapper is dropped, the task's future is dropped first; then
///    `TaskEnd` removes the registration and the key, and wakes `wait_all`.
///
/// No method holds a lock of one map while it takes a lock of the other.
#[derive(Debug)]
struct OffloadManagerInner {
    config: OffloadConfig,
    /// Every registered task whose future has not been dropped yet.
    tasks: DashMap<u64, Registration>,
    /// The registration id that holds each deduplicated key: a `Keyed` key
    /// when deduplication is on.
    dedup_index: DashMap<CoreOffloadKey, u64>,
    key_counter: AtomicU64,
    registration_counter: AtomicU64,
    task_completed: Notify,
}

/// One registered task.
#[derive(Debug)]
struct Registration {
    key: CoreOffloadKey,
    /// The task's handle, attached once `register` has spawned the task.
    handle: Option<OffloadHandle>,
    /// Set by a cancel; when it comes before the handle, `register` aborts
    /// the task as soon as it has the handle.
    cancelled: bool,
}

impl Registration {
    /// Whether the task has not finished. A task without a handle is not
    /// spawned yet, so it has not finished either.
    fn is_running(&self) -> bool {
        self.handle
            .as_ref()
            .is_none_or(|handle| !handle.is_finished())
    }

    /// Marks the task cancelled and returns the handle to abort it with.
    ///
    /// The caller aborts after it releases its map lock, so that no lock is
    /// held if the task's future is dropped during the abort.
    fn cancel(&mut self) -> Option<AbortHandle> {
        self.cancelled = true;
        self.handle
            .as_ref()
            .map(|handle| handle.handle.abort_handle())
    }
}

/// Ends one registration when the task's future is dropped: when the task
/// completes, panics or is cancelled, and also when tokio drops the future
/// without a poll (an abort before the first poll, a runtime shutdown, a
/// spawn on a runtime that is shutting down).
///
/// `register` creates it before it spawns the task and puts it in the task's
/// [`Tracked`] wrapper, which drops it after the task's future.
struct TaskEnd {
    inner: Arc<OffloadManagerInner>,
    id: u64,
    key: CoreOffloadKey,
    /// Whether the registration holds its key in the deduplication index.
    deduplicated: bool,
}

impl Drop for TaskEnd {
    fn drop(&mut self) {
        // Free the key before the registration: once `wait_all` sees no
        // registrations, the same key must be accepted again.
        if self.deduplicated {
            self.inner
                .dedup_index
                .remove_if(&self.key, |_, id| *id == self.id);
        }
        self.inner.tasks.remove(&self.id);
        self.inner.task_completed.notify_waiters();
    }
}

impl TaskEnd {
    /// Whether the registration was cancelled.
    fn is_cancelled(&self) -> bool {
        self.inner
            .tasks
            .get(&self.id)
            .is_none_or(|registration| registration.cancelled)
    }
}

/// A spawned task: its future and its end guard.
///
/// Fields drop in declaration order, so the task's future is dropped before
/// `end`: `wait_all` and a new registration of the key see the end only once
/// the task's state is gone, also when the task never ran.
#[pin_project]
struct Tracked<F> {
    #[pin]
    task: F,
    end: TaskEnd,
    started: bool,
}

impl<F: Future<Output = ()>> Future for Tracked<F> {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let this = self.project();
        if !*this.started {
            // A cancel can come after the spawn but before `register` has the
            // handle to abort with, and a worker can poll the task in that
            // time. A task cancelled before this point never starts; a cancel
            // after it aborts the task like any running task.
            if this.end.is_cancelled() {
                return Poll::Ready(());
            }
            *this.started = true;
        }
        this.task.poll(cx)
    }
}

/// Manager for offloading tasks to background execution.
///
/// Supports task deduplication, timeout policies, and metrics collection.
#[derive(Clone, Debug)]
pub struct OffloadManager {
    inner: Arc<OffloadManagerInner>,
}

impl OffloadManager {
    /// Create a new OffloadManager with the given configuration.
    pub fn new(config: OffloadConfig) -> Self {
        Self {
            inner: Arc::new(OffloadManagerInner {
                config,
                tasks: DashMap::new(),
                dedup_index: DashMap::new(),
                key_counter: AtomicU64::new(0),
                registration_counter: AtomicU64::new(0),
                task_completed: Notify::new(),
            }),
        }
    }

    /// Create a new OffloadManager with default configuration.
    pub fn with_defaults() -> Self {
        Self::new(OffloadConfig::default())
    }

    /// Generate next auto-incrementing id.
    fn next_id(&self) -> u64 {
        self.inner.key_counter.fetch_add(1, Ordering::Relaxed)
    }

    /// Register a task with the given key.
    ///
    /// Returns `false` (task not spawned) when:
    /// - The `max_concurrent_tasks` limit has been reached.
    /// - Deduplication is enabled and a task with the same `Keyed` key is already in flight.
    ///
    /// Returns `true` if the task was spawned.
    ///
    /// # Example
    /// ```ignore
    /// use hitbox_core::OffloadKey;
    ///
    /// // With potential deduplication (Keyed)
    /// manager.register((cache_key, "revalidate"), async { /* ... */ });
    ///
    /// // Without deduplication (Explicit id)
    /// manager.register(OffloadKey::explicit("cleanup", 42), async { /* ... */ });
    ///
    /// // Auto-assigned id
    /// manager.register(OffloadKey::auto("background"), async { /* ... */ });
    /// ```
    pub fn register<K, F>(&self, key: K, task: F) -> bool
    where
        K: Into<CoreOffloadKey>,
        F: Future<Output = ()> + Send + 'static,
    {
        // Check max concurrent tasks limit
        if let Some(max) = self.inner.config.max_concurrent_tasks
            && self.inner.tasks.len() >= max
        {
            warn!(max, "Task rejected - max concurrent tasks reached");
            return false;
        }

        // Convert Auto keys to Explicit with auto-assigned id
        let key = match key.into() {
            CoreOffloadKey::Auto { kind } => CoreOffloadKey::Explicit {
                kind,
                id: self.next_id(),
            },
            other => other,
        };

        let id = self
            .inner
            .registration_counter
            .fetch_add(1, Ordering::Relaxed);
        let deduplicated = self.is_deduplicated(&key);
        if deduplicated && !self.take_key(&key, id) {
            debug!(?key, "Task deduplicated - already in flight");
            #[cfg(feature = "metrics")]
            metrics::counter!(*OFFLOAD_TASKS_DEDUPLICATED, "kind" => key.kind().to_string())
                .increment(1);
            return false;
        }

        // Reserve the registration first, so that `wait_all` and `cancel` see
        // the task from now on.
        self.inner.tasks.insert(
            id,
            Registration {
                key: key.clone(),
                handle: None,
                cancelled: false,
            },
        );
        let end = TaskEnd {
            inner: self.inner.clone(),
            id,
            key,
            deduplicated,
        };

        #[cfg(feature = "metrics")]
        let key_kind = end.key.kind().clone();
        // No map lock is held from here until `attach`.
        let handle = self.spawn_inner(task, end);
        self.attach(id, handle);

        #[cfg(feature = "metrics")]
        {
            metrics::counter!(*OFFLOAD_TASKS_SPAWNED, "kind" => key_kind.to_string()).increment(1);
            metrics::gauge!(*OFFLOAD_TASKS_ACTIVE, "kind" => key_kind.to_string()).increment(1.0);
        }
        true
    }

    /// Whether registrations of `key` go through the deduplication index.
    fn is_deduplicated(&self, key: &CoreOffloadKey) -> bool {
        self.inner.config.deduplicate && matches!(key, CoreOffloadKey::Keyed { .. })
    }

    /// Takes `key` in the deduplication index for registration `id`.
    ///
    /// Returns `false` if another registration holds the key. Check and
    /// insert are one atomic step.
    fn take_key(&self, key: &CoreOffloadKey, id: u64) -> bool {
        match self.inner.dedup_index.entry(key.clone()) {
            Entry::Occupied(_) => false,
            Entry::Vacant(vacant) => {
                vacant.insert(id);
                true
            }
        }
    }

    /// Gives the reserved registration `id` the handle of its spawned task.
    fn attach(&self, id: u64, handle: JoinHandle<()>) {
        let handle = OffloadHandle { handle };
        match self.inner.tasks.get_mut(&id) {
            Some(mut registration) if !registration.cancelled => {
                registration.handle = Some(handle);
                return;
            }
            // Cancelled before it had a handle: abort the task below, once
            // the map lock is released.
            Some(_) => {}
            // The task has already ended and removed its registration.
            None => return,
        }
        handle.abort();
    }

    /// Spawn a task with auto-generated key and specified kind.
    ///
    /// The kind is used for metrics labels and tracing.
    ///
    /// # Deprecation
    ///
    /// This method will be removed in version 0.3. Use [`register`](Self::register) instead.
    ///
    /// # Example
    /// ```ignore
    /// manager.spawn("revalidate", async { /* ... */ });
    /// manager.spawn("warmup", async { /* ... */ });
    /// ```
    #[deprecated(
        since = "0.2.1",
        note = "use `register` instead, will be removed in 0.3"
    )]
    pub fn spawn<F>(&self, kind: impl Into<SmolStr>, task: F) -> CoreOffloadKey
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let kind = kind.into();
        let id = self.next_id();
        let key = CoreOffloadKey::explicit(kind, id);
        self.register(key.clone(), task);
        key
    }

    /// Spawn a task with a specific cache key.
    ///
    /// # Deprecation
    ///
    /// This method will be removed in version 0.3. Use [`register`](Self::register) instead:
    ///
    /// ```ignore
    /// // Before
    /// manager.spawn_with_key(cache_key, "revalidate", task);
    ///
    /// // After
    /// manager.register((cache_key, "revalidate"), task);
    /// ```
    #[deprecated(
        since = "0.2.1",
        note = "use `register` instead, will be removed in 0.3"
    )]
    pub fn spawn_with_key<F>(&self, key: CacheKey, kind: impl Into<SmolStr>, task: F) -> bool
    where
        F: Future<Output = ()> + Send + 'static,
    {
        self.register((key, kind), task)
    }

    /// Get the number of currently active tasks.
    pub fn active_task_count(&self) -> usize {
        self.inner
            .tasks
            .iter()
            .filter(|registration| registration.is_running())
            .count()
    }

    /// Get the total number of tracked tasks: registered tasks whose future
    /// has not been dropped yet.
    pub fn total_task_count(&self) -> usize {
        self.inner.tasks.len()
    }

    /// Clean up finished task handles.
    ///
    /// A task removes itself when its future is dropped, so this rarely
    /// finds a finished one.
    pub fn cleanup_finished(&self) {
        self.inner
            .tasks
            .retain(|_, registration| registration.is_running());
    }

    /// Cancel all running tasks.
    pub fn cancel_all(&self) {
        self.cancel_where(|_| true);
    }

    /// Cancel every task registered under `key`.
    ///
    /// Returns `true` if there was one. With deduplication off, several
    /// tasks can share a key.
    pub fn cancel(&self, key: &CoreOffloadKey) -> bool {
        if self.is_deduplicated(key) {
            // A deduplicated key has one registration, named by the index.
            return self
                .registration_of(key)
                .is_some_and(|id| self.cancel_registration(id));
        }
        self.cancel_where(|registration| registration.key == *key)
    }

    /// Check if a task with the given key is in flight.
    ///
    /// With deduplication off, several tasks can share a key; this is `true`
    /// while any of them runs.
    pub fn is_in_flight(&self, key: &CoreOffloadKey) -> bool {
        if self.is_deduplicated(key) {
            return self.registration_of(key).is_some_and(|id| {
                self.inner
                    .tasks
                    .get(&id)
                    .is_some_and(|registration| registration.is_running())
            });
        }
        self.inner
            .tasks
            .iter()
            .any(|registration| registration.key == *key && registration.is_running())
    }

    /// The id of the registration that holds a deduplicated `key`.
    fn registration_of(&self, key: &CoreOffloadKey) -> Option<u64> {
        self.inner.dedup_index.get(key).map(|id| *id)
    }

    /// Cancels registration `id`. Returns `false` if it has already ended.
    fn cancel_registration(&self, id: u64) -> bool {
        let abort_handle = match self.inner.tasks.get_mut(&id) {
            Some(mut registration) => registration.cancel(),
            None => return false,
        };
        if let Some(abort_handle) = abort_handle {
            abort_handle.abort();
        }
        true
    }

    /// Cancels every registration that `matches` accepts. Returns `true` if
    /// there was one.
    fn cancel_where(&self, matches: impl Fn(&Registration) -> bool) -> bool {
        let mut found = false;
        let mut abort_handles = Vec::new();
        for mut registration in self.inner.tasks.iter_mut() {
            if matches(registration.value()) {
                found = true;
                abort_handles.extend(registration.cancel());
            }
        }
        for abort_handle in abort_handles {
            abort_handle.abort();
        }
        found
    }

    /// Wait for all currently tracked tasks to complete.
    pub async fn wait_all(&self) {
        loop {
            // Subscribe before the check: `notify_waiters` stores no permit, so
            // a task that ends between the check and the subscription would
            // never wake this loop.
            let task_completed = self.inner.task_completed.notified();
            self.cleanup_finished();
            if self.inner.tasks.is_empty() {
                break;
            }
            task_completed.await;
        }
    }

    /// Wait for all tasks with a timeout.
    ///
    /// Returns `true` if all tasks completed within the timeout,
    /// `false` if the timeout was reached.
    pub async fn wait_all_timeout(&self, timeout: std::time::Duration) -> bool {
        match tokio::time::timeout(timeout, self.wait_all()).await {
            Ok(()) => true,
            Err(_) => false,
        }
    }

    /// Spawns `task` together with its end guard.
    ///
    /// The caller must hold no map lock: tokio can drop the future, and `end`
    /// with it, inside `spawn`, and `end` takes map locks when it is dropped.
    fn spawn_inner<F>(&self, task: F, end: TaskEnd) -> JoinHandle<()>
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let timeout_policy = self.inner.config.timeout_policy.clone();
        let key_kind = end.key.kind().clone();

        let span = info_span!(
            "offload_task",
            kind = %key_kind,
            key = ?end.key,
        );

        match timeout_policy {
            TimeoutPolicy::None => Self::spawn_tracked(
                async move {
                    #[cfg(feature = "metrics")]
                    let start = Instant::now();
                    task.await;
                    #[cfg(feature = "metrics")]
                    Self::record_completion(start, &key_kind);
                },
                end,
                span,
            ),
            TimeoutPolicy::Cancel(duration) => {
                let key = end.key.clone();
                Self::spawn_tracked(
                    async move {
                        #[cfg(feature = "metrics")]
                        let start = Instant::now();
                        match tokio::time::timeout(duration, task).await {
                            Ok(()) => {
                                #[cfg(feature = "metrics")]
                                Self::record_completion(start, &key_kind);
                            }
                            Err(_) => {
                                warn!(?key, "Offload task cancelled due to timeout");
                                #[cfg(feature = "metrics")]
                                Self::record_timeout(start, &key_kind);
                            }
                        }
                    },
                    end,
                    span,
                )
            }
            TimeoutPolicy::Warn(duration) => {
                let key = end.key.clone();
                Self::spawn_tracked(
                    async move {
                        let start = Instant::now();
                        task.await;
                        let elapsed = start.elapsed();
                        if elapsed > duration {
                            warn!(
                                ?key,
                                elapsed_ms = elapsed.as_millis(),
                                threshold_ms = duration.as_millis(),
                                "Offload task exceeded timeout threshold"
                            );
                        }
                        #[cfg(feature = "metrics")]
                        Self::record_completion(start, &key_kind);
                    },
                    end,
                    span,
                )
            }
        }
    }

    /// Spawns `task` in a [`Tracked`] wrapper with its end guard.
    ///
    /// The wrapper polls `task` first after its cancel check, so a timeout in
    /// `task` starts only once the task starts.
    fn spawn_tracked<T>(task: T, end: TaskEnd, span: Span) -> JoinHandle<()>
    where
        T: Future<Output = ()> + Send + 'static,
    {
        tokio::spawn(
            Tracked {
                task,
                end,
                started: false,
            }
            .instrument(span),
        )
    }

    #[cfg(feature = "metrics")]
    fn record_completion(start: Instant, key_kind: &SmolStr) {
        let duration = start.elapsed().as_secs_f64();
        metrics::counter!(*OFFLOAD_TASKS_COMPLETED, "kind" => key_kind.to_string()).increment(1);
        metrics::gauge!(*OFFLOAD_TASKS_ACTIVE, "kind" => key_kind.to_string()).decrement(1.0);
        metrics::histogram!(*OFFLOAD_TASK_DURATION, "kind" => key_kind.to_string())
            .record(duration);
    }

    #[cfg(feature = "metrics")]
    fn record_timeout(start: Instant, key_kind: &SmolStr) {
        let duration = start.elapsed().as_secs_f64();
        metrics::counter!(*OFFLOAD_TASKS_TIMEOUT, "kind" => key_kind.to_string()).increment(1);
        metrics::gauge!(*OFFLOAD_TASKS_ACTIVE, "kind" => key_kind.to_string()).decrement(1.0);
        metrics::histogram!(*OFFLOAD_TASK_DURATION, "kind" => key_kind.to_string())
            .record(duration);
    }
}

impl Default for OffloadManager {
    fn default() -> Self {
        Self::with_defaults()
    }
}

impl hitbox_core::Offload<'static> for OffloadManager {
    #[allow(deprecated)]
    fn spawn<F>(&self, kind: impl Into<SmolStr>, future: F)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        OffloadManager::spawn(self, kind, future);
    }

    fn register<K, F>(&self, key: K, future: F)
    where
        K: Into<CoreOffloadKey>,
        F: Future<Output = ()> + Send + 'static,
    {
        OffloadManager::register(self, key, future);
    }
}
