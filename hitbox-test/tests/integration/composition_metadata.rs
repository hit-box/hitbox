//! A two-layer backend behind a trait object, as the configuration builds it,
//! keeps the tags, the expiry and the stale time of an entry: a real request sees
//! an invalidated, an expired and a stale entry for what it is.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, TimeDelta, Utc};
use hitbox::concurrency::NoopConcurrencyManager;
use hitbox::fsm::CacheFuture;
use hitbox::policy::{PolicyConfig, StalePolicy};
use hitbox::tag::{CacheTag, NeutralTagExtractor, TagExtractor};
use hitbox::{CacheContext, CacheKey, CacheStatus, CacheValue, ExtractorRejected, Neutral};
use hitbox_backend::composition::Compose;
use hitbox_backend::{Backend, CacheBackend, SyncBackend};
use hitbox_core::DisabledOffload;
use hitbox_moka::MokaBackend;
use hitbox_test::fsm::world::{
    ConfigurableUpstream, FixedKeyExtractor, SimpleRequest, SimpleResponse, TestOffload,
};

const TAG: &str = "product=8";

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

/// Two Moka layers, and their composition behind a trait object.
struct Layers {
    l1: MokaBackend,
    l2: MokaBackend,
    backend: Arc<Arc<SyncBackend>>,
    /// How often the upstream ran.
    calls: Arc<AtomicUsize>,
}

impl Layers {
    fn new() -> Self {
        let l1 = MokaBackend::builder().max_entries(100).build();
        let l2 = MokaBackend::builder().max_entries(100).build();
        let backend: Arc<SyncBackend> = Arc::new(l1.clone().compose(l2.clone(), TestOffload));
        Self {
            l1,
            l2,
            backend: Arc::new(backend),
            calls: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// Sends a request that the upstream answers with `value`. Returns the answer
    /// and what the cache said about its entry.
    async fn ask(&self, value: u32) -> (u32, CacheStatus) {
        let policy = PolicyConfig::builder()
            .ttl(Duration::from_secs(60))
            .stale(Duration::from_secs(30))
            .stale_policy(StalePolicy::Revalidate)
            .build();
        let (response, ctx) = CacheFuture::new_with_tags(
            self.backend.clone(),
            SimpleRequest(value),
            ConfigurableUpstream::new(self.calls.clone(), 0),
            Neutral::new(),
            Neutral::new(),
            FixedKeyExtractor { reject: false },
            NeutralTagExtractor::default(),
            ProductTag,
            Arc::new(policy),
            DisabledOffload,
            NoopConcurrencyManager,
        )
        .await;
        (response.0, ctx.status)
    }

    /// Stores `value` with `expire` and `stale`, through the trait object.
    async fn store(&self, value: u32, expire: DateTime<Utc>, stale: DateTime<Utc>) {
        let created = Utc::now() - TimeDelta::seconds(120);
        let value = CacheValue::with_created(value, created, Some(expire), Some(stale));
        self.backend
            .set::<SimpleResponse>(&key(), &value, &mut CacheContext::default().boxed())
            .await
            .unwrap();
    }

    /// The values in the first and the second layer.
    async fn stored(&self) -> [Option<u32>; 2] {
        let mut values = [None, None];
        for (value, layer) in values.iter_mut().zip([&self.l1, &self.l2]) {
            *value = layer
                .get::<SimpleResponse>(&key(), &mut CacheContext::default().boxed())
                .await
                .unwrap()
                .map(CacheValue::into_inner);
        }
        values
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

/// The key that [`FixedKeyExtractor`] gives every request.
fn key() -> CacheKey {
    CacheKey::from_str("fixed_key", "value")
}

#[tokio::test]
async fn an_invalidated_response_tag_replaces_the_entry_in_both_layers() {
    let layers = Layers::new();
    assert_eq!(layers.ask(8).await.0, 8);
    assert_eq!(layers.stored().await, [Some(8), Some(8)]);
    assert_eq!(layers.calls(), 1);

    // An invalidation outdates the entries created before it
    tokio::time::sleep(Duration::from_millis(5)).await;
    layers
        .backend
        .invalidate(&CacheTag::new(TAG))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(5)).await;

    assert_eq!(layers.ask(9).await.0, 9);
    assert_eq!(layers.ask(9).await, (9, CacheStatus::Hit));
    assert_eq!(
        layers.calls(),
        2,
        "one upstream call after the invalidation"
    );
    assert_eq!(layers.stored().await, [Some(9), Some(9)]);
}

#[tokio::test]
async fn an_expired_entry_is_a_miss() {
    let layers = Layers::new();
    let past = Utc::now() - TimeDelta::seconds(1);
    layers.store(8, past, past).await;

    assert_eq!(layers.ask(9).await.0, 9);
    assert_eq!(layers.calls(), 1);
    assert_eq!(layers.stored().await, [Some(9), Some(9)]);
}

#[tokio::test]
async fn a_stale_entry_is_revalidated() {
    let layers = Layers::new();
    let now = Utc::now();
    layers
        .store(8, now + TimeDelta::seconds(60), now - TimeDelta::seconds(1))
        .await;

    assert_eq!(layers.ask(9).await.0, 9);
    assert_eq!(layers.calls(), 1);
    assert_eq!(layers.stored().await, [Some(9), Some(9)]);
}
