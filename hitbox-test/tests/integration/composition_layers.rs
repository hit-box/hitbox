//! A layered backend through real requests. A valid hit on a lower layer refills the
//! layers above it once, when their policy says so, and writes no other layer. An entry
//! of a lower layer that is not served as it is gives way to the response of the
//! upstream in every layer. The same holds for a backend used directly, behind a trait
//! object, and with a layered backend as the first layer, as the second, or as both.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{TimeDelta, Utc};
use hitbox::concurrency::NoopConcurrencyManager;
use hitbox::fsm::CacheFuture;
use hitbox::policy::{PolicyConfig, StalePolicy};
use hitbox::tag::{CacheTag, NeutralTagExtractor, TagExtractor};
use hitbox::{CacheContext, CacheKey, CacheStatus, CacheValue, ExtractorRejected, Neutral, Raw};
use hitbox_backend::composition::Compose;
use hitbox_backend::composition::policy::RefillPolicy;
use hitbox_backend::{Backend, BackendResult, CacheBackend, DeleteStatus, SyncBackend};
use hitbox_core::{BackendLabel, DisabledOffload};
use hitbox_test::fsm::world::{
    ConfigurableUpstream, FixedKeyExtractor, SimpleRequest, SimpleResponse, TestOffload,
};

const TAG: &str = "product=1";

/// Gives each response the tag [`TAG`].
struct ProductTag;

#[async_trait]
impl TagExtractor for ProductTag {
    type Subject = SimpleResponse;

    async fn extract_tags(
        &self,
        subject: SimpleResponse,
    ) -> Result<(SimpleResponse, Vec<CacheTag>), ExtractorRejected<SimpleResponse>> {
        Ok((subject, vec![CacheTag::new(TAG)]))
    }
}

/// The key that [`FixedKeyExtractor`] gives every request.
fn key() -> CacheKey {
    CacheKey::from_str("fixed_key", "value")
}

/// An in-memory layer that counts the writes of the entry.
#[derive(Clone)]
struct Layer {
    label: &'static str,
    store: Arc<Mutex<HashMap<CacheKey, CacheValue<Raw>>>>,
    writes: Arc<AtomicUsize>,
}

impl Layer {
    fn new(label: &'static str) -> Self {
        Self {
            label,
            store: Arc::default(),
            writes: Arc::default(),
        }
    }

    /// The value of the entry in this layer.
    async fn value(&self) -> Option<u32> {
        self.get::<SimpleResponse>(&key(), &mut CacheContext::default().boxed())
            .await
            .unwrap()
            .map(CacheValue::into_inner)
    }

    /// Stores `value` as a stale entry. The counter starts again.
    async fn store_stale(&self, value: u32) {
        let now = Utc::now();
        let entry = CacheValue::new(
            value,
            Some(now + TimeDelta::hours(1)),
            Some(now - TimeDelta::seconds(1)),
        );
        self.set::<SimpleResponse>(&key(), &entry, &mut CacheContext::default().boxed())
            .await
            .unwrap();
        self.writes.store(0, Ordering::SeqCst);
    }

    fn evict(&self) {
        self.store.lock().unwrap().remove(&key());
    }
}

#[async_trait]
impl Backend for Layer {
    async fn read(&self, key: &CacheKey) -> BackendResult<Option<CacheValue<Raw>>> {
        Ok(self.store.lock().unwrap().get(key).cloned())
    }

    async fn write(&self, cache_key: &CacheKey, value: CacheValue<Raw>) -> BackendResult<()> {
        if *cache_key == key() {
            self.writes.fetch_add(1, Ordering::SeqCst);
        }
        self.store.lock().unwrap().insert(cache_key.clone(), value);
        Ok(())
    }

    async fn remove(&self, key: &CacheKey) -> BackendResult<DeleteStatus> {
        Ok(match self.store.lock().unwrap().remove(key) {
            Some(_) => DeleteStatus::Deleted(1),
            None => DeleteStatus::Missing,
        })
    }

    fn label(&self) -> BackendLabel {
        BackendLabel::new_static(self.label)
    }
}

impl CacheBackend for Layer {}

/// A layered backend and its layers, from the first to the last.
struct Layered<B> {
    backend: Arc<B>,
    layers: Vec<Layer>,
    /// How often the upstream ran.
    calls: Arc<AtomicUsize>,
    policy: Arc<PolicyConfig>,
}

impl<B> Layered<B>
where
    B: CacheBackend + 'static,
{
    fn new(backend: B, layers: &[Layer]) -> Self {
        Self {
            backend: Arc::new(backend),
            layers: layers.to_vec(),
            calls: Arc::default(),
            policy: Arc::new(PolicyConfig::builder().ttl(Duration::from_secs(60)).build()),
        }
    }

    /// Makes each request for a stale entry wait for the upstream.
    fn revalidating(mut self) -> Self {
        let policy = PolicyConfig::builder()
            .ttl(Duration::from_secs(60))
            .stale_policy(StalePolicy::Revalidate);
        self.policy = Arc::new(policy.build());
        self
    }

    /// Sends a request that the upstream answers with `value`. Returns the answer
    /// and what the cache said about its entry.
    async fn ask(&self, value: u32) -> (u32, CacheStatus) {
        let (response, ctx) = CacheFuture::new_with_tags(
            self.backend.clone(),
            SimpleRequest(value),
            ConfigurableUpstream::new(self.calls.clone(), 0),
            Neutral::new(),
            Neutral::new(),
            FixedKeyExtractor { reject: false },
            NeutralTagExtractor::default(),
            ProductTag,
            self.policy.clone(),
            DisabledOffload,
            NoopConcurrencyManager,
        )
        .await;
        (response.0, ctx.status)
    }

    /// Stores `value` through a request, then leaves it only in the layers from `source` on.
    /// The counters start again.
    async fn populate_from(&self, source: usize, value: u32) {
        assert_eq!(self.ask(value).await.0, value);
        for layer in &self.layers[..source] {
            layer.evict();
        }
        for layer in &self.layers {
            layer.writes.store(0, Ordering::SeqCst);
        }
        self.calls.store(0, Ordering::SeqCst);
    }

    fn writes(&self) -> Vec<usize> {
        let writes = self.layers.iter();
        writes
            .map(|layer| layer.writes.load(Ordering::SeqCst))
            .collect()
    }

    async fn values(&self) -> Vec<Option<u32>> {
        let mut values = Vec::new();
        for layer in &self.layers {
            values.push(layer.value().await);
        }
        values
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

/// Collects what differs from the expectation, so that one run shows every difference.
#[derive(Default)]
struct Report(Vec<String>);

impl Report {
    fn check<T: PartialEq + std::fmt::Debug>(&mut self, case: &str, what: &str, got: T, want: T) {
        if got != want {
            self.0
                .push(format!("{case}: {what} is {got:?}, expected {want:?}"));
        }
    }

    fn finish(self) {
        assert!(self.0.is_empty(), "{:#?}", self.0);
    }
}

/// Two requests hit the layer `source`: the layers above it are refilled once by `Always`
/// and stay empty with `Never`, and the layer that answered is not written again.
async fn refills_once<B>(build: impl Fn(RefillPolicy) -> Layered<B>)
where
    B: CacheBackend + 'static,
{
    let mut report = Report::default();
    for refill in [RefillPolicy::Always, RefillPolicy::Never] {
        let count = build(refill).layers.len();
        for source in 1..count {
            let case = format!("{refill:?}, hit on layer {}", source + 1);
            let layered = build(refill);
            layered.populate_from(source, 8).await;

            let first = layered.ask(9).await;
            let second = layered.ask(9).await;

            let refilled = usize::from(refill == RefillPolicy::Always);
            let writes: Vec<_> = (0..count)
                .map(|i| if i < source { refilled } else { 0 })
                .collect();
            report.check(&case, "first answer", first, (8, CacheStatus::Hit));
            report.check(&case, "second answer", second, (8, CacheStatus::Hit));
            report.check(&case, "upstream calls", layered.calls(), 0);
            report.check(&case, "writes per layer", layered.writes(), writes);
        }
    }
    report.finish();
}

/// One case of [`each_level_follows_its_policy`]: the policies of the outer and of the
/// inner backend, the layer that has the entry, and the writes per layer to expect.
type LevelCase = (RefillPolicy, RefillPolicy, usize, [usize; 3]);

/// Two requests hit a layer of a nested backend: each level follows its own policy.
async fn each_level_follows_its_policy<B>(
    build: impl Fn(RefillPolicy, RefillPolicy) -> Layered<B>,
    cases: &[LevelCase],
) where
    B: CacheBackend + 'static,
{
    let mut report = Report::default();
    for &(outer, inner, source, writes) in cases {
        let case = format!(
            "outer {outer:?}, inner {inner:?}, hit on layer {}",
            source + 1
        );
        let layered = build(outer, inner);
        layered.populate_from(source, 8).await;

        report.check(
            &case,
            "first answer",
            layered.ask(9).await,
            (8, CacheStatus::Hit),
        );
        report.check(
            &case,
            "second answer",
            layered.ask(9).await,
            (8, CacheStatus::Hit),
        );
        report.check(&case, "upstream calls", layered.calls(), 0);
        report.check(&case, "writes per layer", layered.writes(), writes.to_vec());
    }
    report.finish();
}

/// The second and the third layer are one backend: the outer policy is for layer 1, the
/// inner policy for layer 2.
const LOWER_NESTED: [LevelCase; 4] = [
    (RefillPolicy::Never, RefillPolicy::Always, 1, [0, 0, 0]),
    (RefillPolicy::Never, RefillPolicy::Always, 2, [0, 1, 0]),
    (RefillPolicy::Always, RefillPolicy::Never, 1, [1, 0, 0]),
    (RefillPolicy::Always, RefillPolicy::Never, 2, [1, 0, 0]),
];

/// The first and the second layer are one backend: the inner policy is for layer 1, and
/// the outer policy for that backend as a whole, so its refill writes both layers.
const UPPER_NESTED: [LevelCase; 4] = [
    (RefillPolicy::Never, RefillPolicy::Always, 1, [1, 0, 0]),
    (RefillPolicy::Never, RefillPolicy::Always, 2, [0, 0, 0]),
    (RefillPolicy::Always, RefillPolicy::Never, 1, [0, 0, 0]),
    (RefillPolicy::Always, RefillPolicy::Never, 2, [1, 1, 0]),
];

/// The entry is only in the last layer and its tag is invalidated: the fresh response
/// replaces it in every layer, with one write each and one upstream call.
async fn fresh_response_replaces_every_layer<B>(build: impl Fn(RefillPolicy) -> Layered<B>)
where
    B: CacheBackend + 'static,
{
    let mut report = Report::default();
    for refill in [RefillPolicy::Always, RefillPolicy::Never] {
        let case = format!("{refill:?}");
        let layered = build(refill);
        let count = layered.layers.len();
        layered.populate_from(count - 1, 8).await;

        // An invalidation outdates the entries created before it
        tokio::time::sleep(Duration::from_millis(5)).await;
        layered
            .backend
            .invalidate(&CacheTag::new(TAG))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(5)).await;

        report.check(
            &case,
            "answer after the invalidation",
            layered.ask(9).await.0,
            9,
        );
        report.check(&case, "upstream calls", layered.calls(), 1);
        report.check(&case, "writes per layer", layered.writes(), vec![1; count]);
        report.check(
            &case,
            "values",
            layered.values().await,
            vec![Some(9); count],
        );

        report.check(
            &case,
            "next answer",
            layered.ask(10).await,
            (9, CacheStatus::Hit),
        );
        layered.layers[0].evict();
        report.check(&case, "answer without layer 1", layered.ask(10).await.0, 9);
        report.check(&case, "upstream calls at the end", layered.calls(), 1);
    }
    report.finish();
}

/// The entry is only in the last layer and is stale: the response of the revalidation
/// replaces it in every layer, with one write each.
async fn revalidated_response_replaces_every_layer<B>(build: impl Fn(RefillPolicy) -> Layered<B>)
where
    B: CacheBackend + 'static,
{
    let mut report = Report::default();
    for refill in [RefillPolicy::Always, RefillPolicy::Never] {
        let case = format!("{refill:?}");
        let layered = build(refill).revalidating();
        let count = layered.layers.len();
        layered.layers[count - 1].store_stale(8).await;

        report.check(&case, "answer", layered.ask(9).await.0, 9);
        report.check(&case, "upstream calls", layered.calls(), 1);
        report.check(&case, "writes per layer", layered.writes(), vec![1; count]);
        report.check(
            &case,
            "values",
            layered.values().await,
            vec![Some(9); count],
        );
    }
    report.finish();
}

fn layers<const N: usize>() -> [Layer; N] {
    ["l1", "l2", "l3", "l4"].map(Layer::new)[..N]
        .to_vec()
        .try_into()
        .ok()
        .unwrap()
}

/// Two layers, used directly.
fn direct(refill: RefillPolicy) -> Layered<impl CacheBackend + 'static> {
    let [l1, l2] = layers();
    let backend = l1.clone().compose(l2.clone(), TestOffload).refill(refill);
    Layered::new(backend, &[l1, l2])
}

/// Two layers behind a trait object.
fn boxed(refill: RefillPolicy) -> Layered<Arc<SyncBackend>> {
    let [l1, l2] = layers();
    let backend = l1.clone().compose(l2.clone(), TestOffload).refill(refill);
    Layered::new(Arc::new(backend), &[l1, l2])
}

/// Three layers, used directly: the second and the third are one backend.
fn nested(refill: RefillPolicy) -> Layered<impl CacheBackend + 'static> {
    nested_with(refill, refill)
}

/// [`nested`] with a policy for the first layer, and one for the second.
fn nested_with(outer: RefillPolicy, inner: RefillPolicy) -> Layered<impl CacheBackend + 'static> {
    let [l1, l2, l3] = layers();
    let lower = l2.clone().compose(l3.clone(), TestOffload).refill(inner);
    let backend = l1.clone().compose(lower, TestOffload).refill(outer);
    Layered::new(backend, &[l1, l2, l3])
}

/// Three layers, used directly: the first and the second are one backend, as a chain of
/// `compose` calls builds them.
fn chained(refill: RefillPolicy) -> Layered<impl CacheBackend + 'static> {
    chained_with(refill, refill)
}

/// [`chained`] with a policy for the outer backend, and one for the backend of the first
/// two layers.
fn chained_with(outer: RefillPolicy, inner: RefillPolicy) -> Layered<impl CacheBackend + 'static> {
    let [l1, l2, l3] = layers();
    let upper = l1.clone().compose(l2.clone(), TestOffload).refill(inner);
    let backend = upper.compose(l3.clone(), TestOffload).refill(outer);
    Layered::new(backend, &[l1, l2, l3])
}

/// [`chained`] with a trait object at each level.
fn chained_boxed(refill: RefillPolicy) -> Layered<Arc<SyncBackend>> {
    chained_boxed_with(refill, refill)
}

/// [`chained_boxed`] with a policy for the outer backend, and one for the backend of the
/// first two layers.
fn chained_boxed_with(outer: RefillPolicy, inner: RefillPolicy) -> Layered<Arc<SyncBackend>> {
    let [l1, l2, l3] = layers();
    let upper: Arc<SyncBackend> =
        Arc::new(l1.clone().compose(l2.clone(), TestOffload).refill(inner));
    let backend = upper.compose(l3.clone(), TestOffload).refill(outer);
    Layered::new(Arc::new(backend), &[l1, l2, l3])
}

/// Four layers, used directly: two backends of two layers each.
fn paired(refill: RefillPolicy) -> Layered<impl CacheBackend + 'static> {
    let [l1, l2, l3, l4] = layers();
    let upper = l1.clone().compose(l2.clone(), TestOffload).refill(refill);
    let lower = l3.clone().compose(l4.clone(), TestOffload).refill(refill);
    let backend = upper.compose(lower, TestOffload).refill(refill);
    Layered::new(backend, &[l1, l2, l3, l4])
}

/// [`paired`] with a trait object at each level.
fn paired_boxed(refill: RefillPolicy) -> Layered<Arc<SyncBackend>> {
    let [l1, l2, l3, l4] = layers();
    let upper: Arc<SyncBackend> =
        Arc::new(l1.clone().compose(l2.clone(), TestOffload).refill(refill));
    let lower: Arc<SyncBackend> =
        Arc::new(l3.clone().compose(l4.clone(), TestOffload).refill(refill));
    let backend = upper.compose(lower, TestOffload).refill(refill);
    Layered::new(Arc::new(backend), &[l1, l2, l3, l4])
}

/// Four layers, used directly, as a chain of three `compose` calls builds them: the
/// first layer of each level is the backend of the layers before it.
fn long_chain(refill: RefillPolicy) -> Layered<impl CacheBackend + 'static> {
    let [l1, l2, l3, l4] = layers();
    let backend = l1
        .clone()
        .compose(l2.clone(), TestOffload)
        .refill(refill)
        .compose(l3.clone(), TestOffload)
        .refill(refill)
        .compose(l4.clone(), TestOffload)
        .refill(refill);
    Layered::new(backend, &[l1, l2, l3, l4])
}

/// [`long_chain`] with a trait object at each level.
fn long_chain_boxed(refill: RefillPolicy) -> Layered<Arc<SyncBackend>> {
    let [l1, l2, l3, l4] = layers();
    let first: Arc<SyncBackend> =
        Arc::new(l1.clone().compose(l2.clone(), TestOffload).refill(refill));
    let second: Arc<SyncBackend> = Arc::new(first.compose(l3.clone(), TestOffload).refill(refill));
    let backend = second.compose(l4.clone(), TestOffload).refill(refill);
    Layered::new(Arc::new(backend), &[l1, l2, l3, l4])
}

/// Three layers, with a trait object at each level, as the configuration builds them.
fn nested_boxed(refill: RefillPolicy) -> Layered<Arc<SyncBackend>> {
    nested_boxed_with(refill, refill)
}

/// [`nested_boxed`] with a policy for the first layer, and one for the second.
fn nested_boxed_with(outer: RefillPolicy, inner: RefillPolicy) -> Layered<Arc<SyncBackend>> {
    let [l1, l2, l3] = layers();
    let lower: Arc<SyncBackend> =
        Arc::new(l2.clone().compose(l3.clone(), TestOffload).refill(inner));
    let backend = l1.clone().compose(lower, TestOffload).refill(outer);
    Layered::new(Arc::new(backend), &[l1, l2, l3])
}

#[tokio::test]
async fn direct_layers_refill_once() {
    refills_once(direct).await;
}

#[tokio::test]
async fn boxed_layers_refill_once() {
    refills_once(boxed).await;
}

#[tokio::test]
async fn nested_layers_refill_once() {
    refills_once(nested).await;
}

#[tokio::test]
async fn nested_boxed_layers_refill_once() {
    refills_once(nested_boxed).await;
}

#[tokio::test]
async fn chained_layers_refill_once() {
    refills_once(chained).await;
}

#[tokio::test]
async fn chained_boxed_layers_refill_once() {
    refills_once(chained_boxed).await;
}

#[tokio::test]
async fn paired_layers_refill_once() {
    refills_once(paired).await;
}

#[tokio::test]
async fn paired_boxed_layers_refill_once() {
    refills_once(paired_boxed).await;
}

#[tokio::test]
async fn long_chain_layers_refill_once() {
    refills_once(long_chain).await;
}

#[tokio::test]
async fn long_chain_boxed_layers_refill_once() {
    refills_once(long_chain_boxed).await;
}

#[tokio::test]
async fn nested_levels_follow_their_own_policy() {
    each_level_follows_its_policy(nested_with, &LOWER_NESTED).await;
}

#[tokio::test]
async fn nested_boxed_levels_follow_their_own_policy() {
    each_level_follows_its_policy(nested_boxed_with, &LOWER_NESTED).await;
}

#[tokio::test]
async fn chained_levels_follow_their_own_policy() {
    each_level_follows_its_policy(chained_with, &UPPER_NESTED).await;
}

#[tokio::test]
async fn chained_boxed_levels_follow_their_own_policy() {
    each_level_follows_its_policy(chained_boxed_with, &UPPER_NESTED).await;
}

#[tokio::test]
async fn direct_layers_take_the_fresh_response() {
    fresh_response_replaces_every_layer(direct).await;
}

#[tokio::test]
async fn boxed_layers_take_the_fresh_response() {
    fresh_response_replaces_every_layer(boxed).await;
}

#[tokio::test]
async fn nested_layers_take_the_fresh_response() {
    fresh_response_replaces_every_layer(nested).await;
}

#[tokio::test]
async fn nested_boxed_layers_take_the_fresh_response() {
    fresh_response_replaces_every_layer(nested_boxed).await;
}

#[tokio::test]
async fn chained_layers_take_the_fresh_response() {
    fresh_response_replaces_every_layer(chained).await;
}

#[tokio::test]
async fn chained_boxed_layers_take_the_fresh_response() {
    fresh_response_replaces_every_layer(chained_boxed).await;
}

#[tokio::test]
async fn direct_layers_take_the_revalidated_response() {
    revalidated_response_replaces_every_layer(direct).await;
}

#[tokio::test]
async fn boxed_layers_take_the_revalidated_response() {
    revalidated_response_replaces_every_layer(boxed).await;
}

#[tokio::test]
async fn nested_layers_take_the_revalidated_response() {
    revalidated_response_replaces_every_layer(nested).await;
}

#[tokio::test]
async fn nested_boxed_layers_take_the_revalidated_response() {
    revalidated_response_replaces_every_layer(nested_boxed).await;
}

#[tokio::test]
async fn chained_layers_take_the_revalidated_response() {
    revalidated_response_replaces_every_layer(chained).await;
}

#[tokio::test]
async fn chained_boxed_layers_take_the_revalidated_response() {
    revalidated_response_replaces_every_layer(chained_boxed).await;
}

/// A refill of two copies under a race write policy. One destination waits until the
/// test lets it finish, so each layer can win the race.
mod race_write_policy {
    use super::*;
    use hitbox_backend::composition::policy::{RaceWriteLoserPolicy, RaceWritePolicy};
    use tokio::sync::Notify;

    /// One refill destination pauses until the test lets it finish.
    #[derive(Clone)]
    struct Destination {
        layer: Layer,
        gate: Option<Arc<Notify>>,
    }

    #[async_trait]
    impl Backend for Destination {
        async fn read(&self, key: &CacheKey) -> BackendResult<Option<CacheValue<Raw>>> {
            self.layer.read(key).await
        }

        async fn write(&self, key: &CacheKey, value: CacheValue<Raw>) -> BackendResult<()> {
            if let Some(gate) = &self.gate {
                gate.notified().await;
            }
            self.layer.write(key, value).await
        }

        async fn remove(&self, key: &CacheKey) -> BackendResult<DeleteStatus> {
            self.layer.remove(key).await
        }
    }

    impl CacheBackend for Destination {}

    /// One hit refills the race winner. The loser follows the loser policy, the source
    /// is not written, and the next hit is served from the highest layer that has the
    /// entry.
    async fn check<B: CacheBackend + 'static>(
        cache: Layered<B>,
        gate: Arc<Notify>,
        winner: usize,
        policy: RaceWriteLoserPolicy,
    ) {
        assert_eq!(cache.ask(9).await, (8, CacheStatus::Hit));
        let mut writes = vec![0, 0, 0];
        writes[winner] = 1;
        assert_eq!(cache.writes(), writes);
        // Opens the gate. A dropped write does not wait, so the permit stays for the next
        // write to the held layer: the refill of A after B won with `Drop`
        gate.notify_one();
        if policy == RaceWriteLoserPolicy::Offload {
            writes = vec![1, 1, 0];
            while cache.writes() != writes {
                tokio::task::yield_now().await;
            }
        }
        assert_eq!(cache.writes(), writes);
        // Sequential reads stop at A. A miss followed by a B hit asks for A once.
        assert_eq!(cache.ask(10).await, (8, CacheStatus::Hit));
        writes[0] = 1;
        assert_eq!(cache.writes(), writes);
        assert_eq!(cache.calls(), 0);
    }

    /// `A + (B + C)` with `Always` on both levels, only C populated, and a race write
    /// policy on the outer level. `winner` is the layer, A or B, that is not held.
    async fn run(boxed: bool, winner: usize, policy: RaceWriteLoserPolicy) {
        let [a, b, c] = layers();
        c.set::<SimpleResponse>(
            &key(),
            &CacheValue::new(8u32, None, None),
            &mut CacheContext::default().boxed(),
        )
        .await
        .unwrap();
        c.writes.store(0, Ordering::SeqCst);
        let gate = Arc::new(Notify::new());
        let dest = |layer: &Layer, index| Destination {
            layer: layer.clone(),
            gate: (winner != index).then(|| gate.clone()),
        };
        let inner = dest(&b, 1)
            .compose(c.clone(), TestOffload)
            .refill(RefillPolicy::Always);
        let outer = dest(&a, 0)
            .compose(inner, TestOffload)
            .refill(RefillPolicy::Always)
            .write(RaceWritePolicy::new().loser_policy(policy));
        let layers = [a, b, c];
        if boxed {
            let backend: Arc<SyncBackend> = Arc::new(outer);
            check(Layered::new(backend, &layers), gate, winner, policy).await;
        } else {
            check(Layered::new(outer, &layers), gate, winner, policy).await;
        }
    }

    #[tokio::test]
    async fn both_race_winners_respect_the_loser_policy_and_leave_the_source_alone() {
        for boxed in [false, true] {
            for winner in [0, 1] {
                for policy in [RaceWriteLoserPolicy::Drop, RaceWriteLoserPolicy::Offload] {
                    tokio::time::timeout(Duration::from_secs(2), run(boxed, winner, policy))
                        .await
                        .unwrap_or_else(|_| {
                            panic!(
                                "timed out for boxed={boxed}, winner={winner}, policy={policy:?}"
                            )
                        });
                }
            }
        }
    }
}
