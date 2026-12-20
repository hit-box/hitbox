//! Requests that share one upstream call for a key, through the plain cache future. When
//! the leading request is cancelled, one waiter takes over, and a late leader never
//! touches the requests that came after its own group. A response that the cache stores
//! now is a cache hit: the stale policy, the expiry and the tags apply to it.

use std::collections::HashMap;
use std::future::pending;
use std::marker::PhantomData;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures::future::BoxFuture;
use futures::{FutureExt, poll};
use hitbox::concurrency::BroadcastConcurrencyManager;
use hitbox::fsm::CacheFuture;
use hitbox::policy::{ConcurrencyLimit, PolicyConfig, PolicyConfigBuilder, StalePolicy};
use hitbox::tag::{CacheTag, TagExtractor};
use hitbox::{
    CacheContext, CacheKey, CacheStatus, CacheValue, ExtractorRejected, KeyScope, Neutral,
    Predicate, Raw, ResponseSource, Upstream,
};
use hitbox_backend::{Backend, BackendError, BackendResult, CacheBackend, DeleteStatus};
use hitbox_core::{Offload, PredicateFailed, PredicateResult, SmolStr};
use hitbox_moka::MokaBackend;
use hitbox_test::fsm::world::{
    ConfigurableResponsePredicate, FSM_NAMESPACE, FixedKeyExtractor, SimpleRequest, SimpleResponse,
    fixed_cache_key,
};
use tokio::sync::{Semaphore, oneshot};
use tokio::task::{JoinHandle, yield_now};

const REQUEST_TAG: &str = "request tag";
const RESPONSE_TAG: &str = "response tag";

/// An upstream whose calls the test answers one by one, in the order of the calls.
#[derive(Clone, Default)]
struct ManualUpstream {
    calls: Arc<Mutex<Vec<Option<oneshot::Sender<u32>>>>>,
}

impl ManualUpstream {
    /// How often the upstream was called.
    fn calls(&self) -> usize {
        self.calls.lock().unwrap().len()
    }

    /// Answers the call with this index.
    fn answer(&self, call: usize, value: u32) {
        let sender = self.calls.lock().unwrap()[call].take().unwrap();
        sender.send(value).expect("the call still waits");
    }
}

impl Upstream<SimpleRequest> for ManualUpstream {
    type Response = SimpleResponse;
    type Future = BoxFuture<'static, SimpleResponse>;

    fn call(self, _request: SimpleRequest) -> Self::Future {
        let (sender, receiver) = oneshot::channel();
        self.calls.lock().unwrap().push(Some(sender));
        Box::pin(async move { SimpleResponse(receiver.await.expect("the test answers")) })
    }
}

/// Never finishes its first check, and accepts each later response.
#[derive(Default)]
struct HoldFirst {
    held: AtomicBool,
}

#[async_trait]
impl Predicate for HoldFirst {
    type Subject = SimpleResponse;

    async fn check(
        &self,
        subject: SimpleResponse,
    ) -> Result<PredicateResult<SimpleResponse>, PredicateFailed<SimpleResponse>> {
        if !self.held.swap(true, Ordering::SeqCst) {
            pending::<()>().await;
        }
        Ok(PredicateResult::Match(subject))
    }
}

/// A cache whose writes wait for the test.
struct HeldWrites {
    backend: MokaBackend,
    /// One permit lets one write through. A write fails when the semaphore is closed.
    gate: Semaphore,
}

impl HeldWrites {
    fn new() -> Self {
        Self {
            backend: cache(),
            gate: Semaphore::new(0),
        }
    }
}

#[async_trait]
impl Backend for HeldWrites {
    async fn read(&self, key: &CacheKey) -> BackendResult<Option<CacheValue<Raw>>> {
        self.backend.read(key).await
    }

    async fn write(&self, key: &CacheKey, value: CacheValue<Raw>) -> BackendResult<()> {
        let permit = self.gate.acquire().await;
        permit
            .map_err(|closed| BackendError::InternalError(Box::new(closed)))?
            .forget();
        self.backend.write(key, value).await
    }

    async fn remove(&self, key: &CacheKey) -> BackendResult<DeleteStatus> {
        self.backend.remove(key).await
    }

    async fn invalidate(&self, tag: &CacheTag) -> BackendResult<()> {
        self.backend.invalidate(tag).await
    }

    async fn invalidated(
        &self,
        tags: &[CacheTag],
    ) -> BackendResult<HashMap<CacheTag, DateTime<Utc>>> {
        self.backend.invalidated(tags).await
    }
}

impl CacheBackend for HeldWrites {}

/// Gives each request or response one tag.
struct OneTag<S> {
    tag: CacheTag,
    subject: PhantomData<fn() -> S>,
}

impl<S> OneTag<S> {
    fn new(tag: &str) -> Self {
        Self {
            tag: CacheTag::new(tag),
            subject: PhantomData,
        }
    }
}

#[async_trait]
impl<S: Send + 'static> TagExtractor for OneTag<S> {
    type Subject = S;

    async fn extract_tags(&self, subject: S) -> Result<(S, Vec<CacheTag>), ExtractorRejected<S>> {
        Ok((subject, vec![self.tag.clone()]))
    }
}

/// Counts the background refreshes and runs none.
#[derive(Clone, Default)]
struct CountRefreshes(Arc<AtomicUsize>);

impl Offload<'static> for CountRefreshes {
    fn spawn<F>(&self, _kind: impl Into<SmolStr>, _future: F)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

fn cache() -> MokaBackend {
    MokaBackend::builder().max_entries(10).build()
}

/// Requests for one key that share a cache, an upstream and a concurrency limit.
struct Requests<P, B = MokaBackend> {
    backend: Arc<B>,
    upstream: ManualUpstream,
    manager: Arc<BroadcastConcurrencyManager<SimpleResponse>>,
    response_predicate: Arc<P>,
    policy: Arc<PolicyConfig>,
    refreshes: CountRefreshes,
}

impl<P> Requests<P>
where
    P: Predicate<Subject = SimpleResponse> + Send + Sync + 'static,
{
    fn new(limit: u8, response_predicate: P) -> Self {
        Self::with_backend(cache(), limit, response_predicate)
    }
}

impl<P, B> Requests<P, B>
where
    P: Predicate<Subject = SimpleResponse> + Send + Sync + 'static,
    B: CacheBackend + 'static,
{
    fn with_backend(backend: B, limit: u8, response_predicate: P) -> Self {
        let limit = ConcurrencyLimit::new(limit).unwrap();
        Self {
            backend: Arc::new(backend),
            upstream: ManualUpstream::default(),
            manager: Arc::new(BroadcastConcurrencyManager::new()),
            response_predicate: Arc::new(response_predicate),
            policy: Arc::new(PolicyConfig::builder().concurrency(limit).build()),
            refreshes: CountRefreshes::default(),
        }
    }

    /// A request that runs only when the test polls it.
    fn request(&self) -> BoxFuture<'static, u32> {
        let request = self.request_with_context();
        Box::pin(async move { request.await.0 })
    }

    /// Returns what the cache said about the response too.
    fn request_with_context(&self) -> BoxFuture<'static, (u32, CacheContext)> {
        let future = CacheFuture::new_with_tags(
            self.backend.clone(),
            SimpleRequest(1),
            self.upstream.clone(),
            Neutral::<SimpleRequest>::new(),
            self.response_predicate.clone(),
            FixedKeyExtractor { reject: false },
            OneTag::<SimpleRequest>::new(REQUEST_TAG),
            OneTag::<SimpleResponse>::new(RESPONSE_TAG),
            self.policy.clone(),
            self.refreshes.clone(),
            self.manager.clone(),
        )
        .with_key_scope(KeyScope::name(FSM_NAMESPACE), 0);
        Box::pin(async move {
            let (response, context) = future.await;
            (response.0, context)
        })
    }

    /// Starts a request and runs it until it waits.
    async fn start(&self) -> JoinHandle<u32> {
        let request = tokio::spawn(self.request());
        settle().await;
        request
    }

    /// Removes the stored entry, so that the next request is a miss.
    async fn evict(&self) {
        self.backend.remove(&fixed_cache_key()).await.unwrap();
    }
}

fn stored() -> ConfigurableResponsePredicate {
    ConfigurableResponsePredicate {
        cacheable: true,
        fails: false,
    }
}

/// Runs every other task until it waits: the tests use one thread and no timers.
async fn settle() {
    for _ in 0..50 {
        yield_now().await;
    }
}

async fn cancel(request: JoinHandle<u32>) {
    request.abort();
    assert!(request.await.unwrap_err().is_cancelled());
    settle().await;
}

#[tokio::test]
async fn one_waiter_takes_over_from_a_cancelled_leader() {
    let requests = Requests::new(1, stored());
    let leader = requests.start().await;
    let waiters = [
        requests.start().await,
        requests.start().await,
        requests.start().await,
    ];
    assert_eq!(requests.upstream.calls(), 1);

    cancel(leader).await;
    assert_eq!(requests.upstream.calls(), 2, "one new leader");

    requests.upstream.answer(1, 7);
    settle().await;
    for waiter in waiters {
        assert!(waiter.is_finished());
        assert_eq!(waiter.await.unwrap(), 7);
    }
    assert_eq!(requests.upstream.calls(), 2, "the limit still holds");
}

#[tokio::test]
async fn a_waiter_takes_over_again_and_again() {
    let requests = Requests::new(1, stored());
    let mut leader = requests.start().await;
    for call in 0..2 {
        let waiter = requests.start().await;
        assert_eq!(requests.upstream.calls(), call + 1);
        cancel(leader).await;
        leader = waiter;
    }
    assert_eq!(requests.upstream.calls(), 3);
    requests.upstream.answer(2, 9);
    settle().await;
    assert!(leader.is_finished());
    assert_eq!(leader.await.unwrap(), 9);
}

#[tokio::test]
async fn a_waiter_takes_over_when_the_response_check_is_cancelled() {
    let requests = Requests::new(1, HoldFirst::default());
    let leader = requests.start().await;
    let waiter = requests.start().await;

    requests.upstream.answer(0, 1);
    settle().await;
    assert!(!leader.is_finished(), "its response predicate holds");

    cancel(leader).await;
    assert_eq!(requests.upstream.calls(), 2);
    requests.upstream.answer(1, 2);
    settle().await;
    assert!(waiter.is_finished());
    assert_eq!(waiter.await.unwrap(), 2);
}

#[tokio::test]
async fn the_other_leader_still_answers() {
    let requests = Requests::new(2, stored());
    let first = requests.start().await;
    let second = requests.start().await;
    let waiter = requests.start().await;
    assert_eq!(requests.upstream.calls(), 2);

    cancel(first).await;
    assert_eq!(requests.upstream.calls(), 2, "the waiter keeps waiting");
    assert!(!waiter.is_finished());

    // The slot of the cancelled leader is free
    let third = requests.start().await;
    assert_eq!(requests.upstream.calls(), 3);

    requests.upstream.answer(1, 5);
    settle().await;
    assert!(waiter.is_finished());
    assert_eq!(waiter.await.unwrap(), 5);
    assert_eq!(second.await.unwrap(), 5);
    requests.upstream.answer(2, 6);
    assert_eq!(third.await.unwrap(), 6);
}

/// Two leaders, the first answers; then two new leaders and a waiter for the same key.
/// Returns the late leader of the old group and the waiter of the new one.
async fn late_leader<P>(requests: &Requests<P>) -> (JoinHandle<u32>, JoinHandle<u32>)
where
    P: Predicate<Subject = SimpleResponse> + Send + Sync + 'static,
{
    let first = requests.start().await;
    let late = requests.start().await;
    requests.upstream.answer(0, 1);
    assert_eq!(first.await.unwrap(), 1);
    requests.evict().await;

    for _ in 0..2 {
        // Dropping a handle does not cancel the request
        drop(requests.start().await);
    }
    let waiter = requests.start().await;
    assert_eq!(requests.upstream.calls(), 4);
    assert!(!waiter.is_finished());
    (late, waiter)
}

#[tokio::test]
async fn a_late_answer_does_not_reach_a_newer_group() {
    let requests = Requests::new(2, stored());
    let (late, waiter) = late_leader(&requests).await;

    requests.upstream.answer(1, 2);
    settle().await;
    assert_eq!(late.await.unwrap(), 2);
    assert!(!waiter.is_finished(), "it waits for its own group");

    requests.upstream.answer(2, 3);
    settle().await;
    assert!(waiter.is_finished());
    assert_eq!(waiter.await.unwrap(), 3);
}

#[tokio::test]
async fn a_late_cancellation_does_not_close_a_newer_group() {
    let requests = Requests::new(2, stored());
    let (late, waiter) = late_leader(&requests).await;

    cancel(late).await;
    assert!(!waiter.is_finished());
    assert_eq!(requests.upstream.calls(), 4);

    requests.upstream.answer(2, 3);
    settle().await;
    assert!(waiter.is_finished());
    assert_eq!(waiter.await.unwrap(), 3);
}

#[tokio::test]
async fn waiters_call_the_upstream_when_the_response_is_not_stored() {
    let not_stored = ConfigurableResponsePredicate {
        cacheable: false,
        fails: false,
    };
    let requests = Requests::new(1, not_stored);
    let leader = requests.start().await;
    let waiters = [requests.start().await, requests.start().await];

    requests.upstream.answer(0, 1);
    settle().await;
    assert_eq!(leader.await.unwrap(), 1);
    assert_eq!(requests.upstream.calls(), 3, "each waiter calls it");
    requests.upstream.answer(1, 2);
    requests.upstream.answer(2, 3);
    let mut values = Vec::new();
    for waiter in waiters {
        values.push(waiter.await.unwrap());
    }
    // The waiters wake in any order
    values.sort();
    assert_eq!(values, [2, 3]);
}

#[tokio::test]
async fn a_waiter_that_wakes_late_gets_the_response_of_the_new_leader() {
    let requests = Requests::new(1, stored());
    let [mut leader, mut waiter, mut late] = [(); 3].map(|()| requests.request());
    for request in [&mut leader, &mut waiter, &mut late] {
        assert!(poll!(request).is_pending());
    }

    drop(leader);
    assert!(poll!(&mut waiter).is_pending());
    requests.upstream.answer(1, 7);
    assert_eq!(waiter.await, 7);

    // It did not run since the leader was cancelled
    assert_eq!(late.now_or_never(), Some(7));
    assert_eq!(requests.upstream.calls(), 2);
}

#[tokio::test]
async fn a_request_during_the_cache_write_gets_the_response() {
    let requests = Requests::with_backend(HeldWrites::new(), 1, stored());
    let leader = requests.start().await;
    let waiter = requests.start().await;
    requests.upstream.answer(0, 7);
    assert_eq!(waiter.await.unwrap(), 7);
    assert!(!leader.is_finished(), "the cache still stores the response");

    let late = requests.start().await;
    assert!(late.is_finished());
    assert_eq!(late.await.unwrap(), 7);

    requests.backend.gate.add_permits(1);
    assert_eq!(leader.await.unwrap(), 7);
    let hit = requests.start().await;
    assert!(hit.is_finished());
    assert_eq!(hit.await.unwrap(), 7);
    assert_eq!(requests.upstream.calls(), 1);
}

/// Requests whose first one, also returned, has the response 1 and stores it now.
async fn during_the_write(
    policy: impl FnOnce(PolicyConfigBuilder) -> PolicyConfigBuilder,
) -> (
    Requests<ConfigurableResponsePredicate, HeldWrites>,
    JoinHandle<u32>,
) {
    let mut requests = Requests::with_backend(HeldWrites::new(), 1, stored());
    let builder = PolicyConfig::builder()
        .concurrency(ConcurrencyLimit::new(1).unwrap())
        .ttl(Duration::from_secs(60));
    requests.policy = Arc::new(policy(builder).build());
    let leader = requests.start().await;
    requests.upstream.answer(0, 1);
    settle().await;
    assert!(!leader.is_finished(), "the cache still stores the response");
    (requests, leader)
}

/// The next request cannot use the response that the cache stores now. It calls the
/// upstream, and the one after it waits for the new response.
async fn the_response_is_refused(
    requests: Requests<ConfigurableResponsePredicate, HeldWrites>,
    old: JoinHandle<u32>,
) {
    let new = requests.start().await;
    assert_eq!(requests.upstream.calls(), 2);
    let waiter = requests.start().await;
    assert!(!waiter.is_finished());
    assert_eq!(requests.upstream.calls(), 2, "the limit still holds");

    requests.upstream.answer(1, 2);
    assert_eq!(waiter.await.unwrap(), 2);
    requests.backend.gate.add_permits(2);
    assert_eq!(old.await.unwrap(), 1);
    assert_eq!(new.await.unwrap(), 2);
}

#[tokio::test]
async fn a_response_during_the_cache_write_is_a_hit() {
    let (requests, _leader) = during_the_write(|policy| policy).await;
    let (response, context) = requests.request_with_context().await;
    assert_eq!(response, 1);
    assert_eq!(context.status, CacheStatus::Hit);
    assert_eq!(context.source, ResponseSource::Upstream);
    assert_eq!(requests.upstream.calls(), 1);
}

#[tokio::test]
async fn an_expired_response_is_refused_during_the_cache_write() {
    let (requests, leader) = during_the_write(|policy| policy.ttl(Duration::ZERO)).await;
    the_response_is_refused(requests, leader).await;
}

#[tokio::test]
async fn an_invalidated_tag_refuses_the_response_during_the_cache_write() {
    for tag in [REQUEST_TAG, RESPONSE_TAG] {
        let (requests, leader) = during_the_write(|policy| policy).await;
        assert_eq!(requests.request().await, 1, "the tags are valid");

        let tag = CacheTag::new(tag);
        requests.backend.invalidate(&tag).await.unwrap();
        the_response_is_refused(requests, leader).await;
    }
}

#[tokio::test]
async fn the_stale_policy_applies_during_the_cache_write() {
    let stale = |stale_policy| {
        during_the_write(move |policy| policy.stale(Duration::ZERO).stale_policy(stale_policy))
    };

    let (requests, _leader) = stale(StalePolicy::Return).await;
    let (response, context) = requests.request_with_context().await;
    assert_eq!((response, context.status), (1, CacheStatus::Stale));
    assert_eq!(requests.refreshes.0.load(Ordering::SeqCst), 0);
    assert_eq!(requests.upstream.calls(), 1);

    let (requests, _leader) = stale(StalePolicy::OffloadRevalidate).await;
    let (response, context) = requests.request_with_context().await;
    assert_eq!((response, context.status), (1, CacheStatus::Stale));
    assert_eq!(requests.refreshes.0.load(Ordering::SeqCst), 1);

    let (requests, leader) = stale(StalePolicy::Revalidate).await;
    the_response_is_refused(requests, leader).await;
}

/// Starts a request after `end` ended the cache write of the request that leads.
async fn after_the_write(end: impl AsyncFnOnce(&HeldWrites, JoinHandle<u32>)) {
    let requests = Requests::with_backend(HeldWrites::new(), 1, stored());
    let leader = requests.start().await;
    requests.upstream.answer(0, 1);
    settle().await;
    end(&requests.backend, leader).await;

    let next = requests.start().await;
    assert!(!next.is_finished(), "the first response is not stored");
    assert_eq!(requests.upstream.calls(), 2);
}

#[tokio::test]
async fn a_request_cancelled_during_the_cache_write_takes_its_response_away() {
    after_the_write(async |_, leader| cancel(leader).await).await;
}

#[tokio::test]
async fn a_failed_cache_write_takes_the_response_away() {
    after_the_write(async |backend, leader| {
        backend.gate.close();
        assert_eq!(leader.await.unwrap(), 1, "it is served nevertheless");
    })
    .await;
}

#[tokio::test]
async fn the_limit_holds_when_a_stale_entry_is_revalidated() {
    for limit in [1, 2] {
        let mut requests = Requests::new(limit, stored());
        requests.policy = Arc::new(
            PolicyConfig::builder()
                .concurrency(ConcurrencyLimit::new(limit).unwrap())
                .ttl(Duration::from_secs(60))
                .stale(Duration::ZERO)
                .stale_policy(StalePolicy::Revalidate)
                .build(),
        );
        let first = requests.start().await;
        requests.upstream.answer(0, 1);
        assert_eq!(first.await.unwrap(), 1);

        let limit = usize::from(limit);
        let mut waiters = Vec::new();
        for _ in 0..limit + 3 {
            waiters.push(requests.start().await);
        }
        let leaders: Vec<_> = waiters.drain(..limit).collect();
        assert_eq!(requests.upstream.calls(), 1 + limit);

        for call in 1..=limit {
            requests.upstream.answer(call, 2);
        }
        for request in leaders.into_iter().chain(waiters) {
            assert_eq!(request.await.unwrap(), 2, "no request gets the stale entry");
        }
        assert_eq!(requests.upstream.calls(), 1 + limit);
    }
}
