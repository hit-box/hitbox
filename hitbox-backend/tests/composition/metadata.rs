//! Every layer of a composition stores the creation time, expiry, stale time and
//! tags of the entry, whichever way the write reaches it: directly, through a
//! trait object, or through an outer composition.

use std::future::Ready;
use std::sync::Arc;

use chrono::{TimeDelta, Utc};
use hitbox_backend::composition::Compose;
use hitbox_backend::{Backend, CacheBackend, SyncBackend, UnsyncBackend};
use hitbox_core::tag::{CacheTag, CacheTags, TagExtractor};
use hitbox_core::{
    CacheContext, CacheKey, CachePolicy, CacheValue, CacheableResponse, EntityPolicyConfig,
    Predicate, ResponseCachePolicy,
};
use serde::{Deserialize, Serialize};

use crate::common::{TestBackend, TestOffloadManager};

#[cfg(feature = "rkyv_format")]
use rkyv::{Archive, Serialize as RkyvSerialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "rkyv_format",
    derive(Archive, RkyvSerialize, rkyv::Deserialize)
)]
struct Payload(String);

impl CacheableResponse for Payload {
    type Cached = Self;
    type Subject = Self;
    type IntoCachedFuture = Ready<CachePolicy<Self::Cached, Self>>;
    type FromCachedFuture = Ready<Self>;

    async fn cache_policy<P, EP, TE>(
        self,
        _predicate: P,
        _error_predicates: EP,
        _tag_extractor: Option<TE>,
        _config: &EntityPolicyConfig,
    ) -> (ResponseCachePolicy<Self>, Vec<CacheTag>)
    where
        P: Predicate<Subject = Self::Subject> + Send + Sync,
        EP: Predicate<Subject = Self::Subject> + Send + Sync,
        TE: TagExtractor<Subject = Self::Subject> + Send + Sync,
    {
        unimplemented!("the tests write values, not responses")
    }

    fn into_cached(self) -> Self::IntoCachedFuture {
        unimplemented!("the tests write values, not responses")
    }

    fn from_cached(_cached: Self::Cached) -> Self::FromCachedFuture {
        unimplemented!("the tests write values, not responses")
    }
}

fn key() -> CacheKey {
    CacheKey::from_str("id", "1")
}

/// An entry created in the past, so that a layer that stamps its own creation
/// time stores another one.
fn entry() -> CacheValue<Payload> {
    let now = Utc::now();
    CacheValue::with_created(
        Payload("value".to_owned()),
        now - TimeDelta::seconds(30),
        Some(now + TimeDelta::seconds(60)),
        Some(now + TimeDelta::seconds(20)),
    )
    .with_tags(CacheTags::new(
        vec![CacheTag::new("tenant=acme")],
        vec![CacheTag::new("product=8")],
    ))
}

async fn set<B: CacheBackend>(backend: &B, value: &CacheValue<Payload>) {
    let mut ctx = CacheContext::default().boxed();
    backend
        .set::<Payload>(&key(), value, &mut ctx)
        .await
        .unwrap();
}

/// Checks that `leaf` stores the payload and all the metadata of `expected`.
async fn assert_stores(leaf: &TestBackend, expected: &CacheValue<Payload>, case: &str) {
    let mut ctx = CacheContext::default().boxed();
    let stored = leaf
        .get::<Payload>(&key(), &mut ctx)
        .await
        .unwrap()
        .unwrap_or_else(|| panic!("{case}: no entry"));
    assert_eq!(stored.data(), expected.data(), "{case}: payload");
    assert_eq!(stored.created(), expected.created(), "{case}: created");
    assert_eq!(stored.expire(), expected.expire(), "{case}: expire");
    assert_eq!(stored.stale(), expected.stale(), "{case}: stale");
    assert_eq!(stored.tags(), expected.tags(), "{case}: tags");
}

/// Writes through `backend` directly and as each kind of trait object, and checks
/// every leaf after each write.
async fn assert_every_write_keeps_metadata<B>(backend: B, leaves: &[TestBackend], shape: &str)
where
    B: CacheBackend + Clone + Send + Sync + 'static,
{
    let boxed: Box<dyn Backend> = Box::new(backend.clone());
    let shared: Arc<SyncBackend> = Arc::new(backend.clone());
    let unsync: Arc<UnsyncBackend> = Arc::new(backend.clone());
    let borrowed: &dyn Backend = &backend;

    for path in [
        "direct",
        "Box",
        "Arc<SyncBackend>",
        "Arc<UnsyncBackend>",
        "&dyn",
    ] {
        for leaf in leaves {
            leaf.clear();
        }
        let value = entry();
        match path {
            "direct" => set(&backend, &value).await,
            "Box" => set(&boxed, &value).await,
            "Arc<SyncBackend>" => set(&shared, &value).await,
            "Arc<UnsyncBackend>" => set(&unsync, &value).await,
            _ => set(&borrowed, &value).await,
        }
        for (index, leaf) in leaves.iter().enumerate() {
            assert_stores(leaf, &value, &format!("{shape}, {path}, leaf {index}")).await;
        }
    }
}

#[tokio::test]
async fn two_layers_store_the_metadata_of_the_entry() {
    let leaves = [TestBackend::new(), TestBackend::new()];
    let [l1, l2] = leaves.clone();
    let backend = l1.compose(l2, TestOffloadManager);
    assert_every_write_keeps_metadata(backend, &leaves, "L1 + L2").await;
}

#[tokio::test]
async fn a_nested_l2_stores_the_metadata_of_the_entry() {
    let leaves = [TestBackend::new(), TestBackend::new(), TestBackend::new()];
    let [l1, l2, l3] = leaves.clone();
    let backend = l1.compose(l2.compose(l3, TestOffloadManager), TestOffloadManager);
    assert_every_write_keeps_metadata(backend, &leaves, "L1 + (L2 + L3)").await;
}

#[tokio::test]
async fn a_nested_l1_stores_the_metadata_of_the_entry() {
    let leaves = [TestBackend::new(), TestBackend::new(), TestBackend::new()];
    let [l1, l2, l3] = leaves.clone();
    let backend = l1
        .compose(l2, TestOffloadManager)
        .compose(l3, TestOffloadManager);
    assert_every_write_keeps_metadata(backend, &leaves, "(L1 + L2) + L3").await;
}
