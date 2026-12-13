//! Keys carry the namespace and version of the config that built them, so
//! configs that share a backend keep their entries apart.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use hitbox::backend::Backend;
use hitbox::concurrency::BroadcastConcurrencyManager;
use hitbox::config::CacheConfig;
use hitbox::fsm::SelectiveCacheFuture;
use hitbox::policy::PolicyConfig;
use hitbox::{CacheKey, Config, ConfigBuilder, SelectiveConfig};
use hitbox_core::DisabledOffload;
use hitbox_moka::MokaBackend;
use hitbox_test::fsm::world::{
    ConfigurableRequestPredicate, ConfigurableResponsePredicate, ConfigurableUpstream,
    FixedKeyExtractor, FixedRequestTags, FixedResponseTags, SimpleRequest, SimpleResponse,
};

/// A config that keys every request with the fixed key, and caches it when
/// `cacheable` is set.
fn config(
    cacheable: bool,
) -> ConfigBuilder<
    ConfigurableRequestPredicate,
    ConfigurableResponsePredicate,
    FixedKeyExtractor,
    FixedRequestTags,
    FixedResponseTags,
> {
    Config::builder()
        .request_predicate(ConfigurableRequestPredicate { cacheable })
        .response_predicate(ConfigurableResponsePredicate { cacheable: true })
        .extractor(FixedKeyExtractor { reject: false })
        .request_tags(FixedRequestTags { reject: false })
        .response_tags(FixedResponseTags { reject: false })
        .policy(PolicyConfig::builder().ttl(Duration::from_secs(60)).build())
}

/// The fixed key in a namespace and version.
fn key(namespace: &str, version: u32) -> CacheKey {
    CacheKey::from_str("fixed_key", "value").scoped(namespace, version)
}

/// Runs one request through `configs` and returns how often the upstream ran.
async fn run<C>(configs: Vec<C>, backend: &Arc<MokaBackend>) -> usize
where
    C: CacheConfig<SimpleRequest, SimpleResponse> + Send + Sync + 'static,
{
    let calls = Arc::new(AtomicUsize::new(0));
    SelectiveCacheFuture::new(
        SelectiveConfig::new(configs),
        backend.clone(),
        SimpleRequest(1),
        ConfigurableUpstream::new(calls.clone(), 0),
        DisabledOffload,
        Arc::new(BroadcastConcurrencyManager::new()),
    )
    .await;
    backend.cache().run_pending_tasks().await;
    calls.load(Ordering::SeqCst)
}

async fn stored(backend: &MokaBackend, key: &CacheKey) -> bool {
    backend.read(key).await.unwrap().is_some()
}

#[tokio::test]
async fn config_without_a_namespace_gets_its_position() {
    let backend = Arc::new(MokaBackend::builder().max_entries(10).build());
    // The first config does not cache the request, so the second one keys it
    run(vec![config(false).build(), config(true).build()], &backend).await;

    assert!(stored(&backend, &key("1", 0)).await);
    assert!(!stored(&backend, &key("0", 0)).await);
    assert!(!stored(&backend, &key("", 0)).await);
}

#[tokio::test]
async fn explicit_namespace_and_version_scope_the_key() {
    let backend = Arc::new(MokaBackend::builder().max_entries(10).build());
    run(
        vec![config(true).namespace("users").version(2).build()],
        &backend,
    )
    .await;

    assert!(stored(&backend, &key("users", 2)).await);
    assert!(!stored(&backend, &key("users", 0)).await);
}

#[tokio::test]
async fn configs_with_the_same_parts_do_not_share_entries() {
    let backend = Arc::new(MokaBackend::builder().max_entries(10).build());
    // Two layers on one backend whose extractors give the same parts
    let users = || vec![config(true).namespace("users").build()];
    let orders = || vec![config(true).namespace("orders").build()];

    assert_eq!(run(users(), &backend).await, 1);
    assert_eq!(
        run(orders(), &backend).await,
        1,
        "orders must not hit users"
    );
    assert_eq!(run(users(), &backend).await, 0);
}

#[tokio::test]
async fn bumping_the_version_makes_old_entries_miss() {
    let backend = Arc::new(MokaBackend::builder().max_entries(10).build());
    let versioned = |version| vec![config(true).namespace("users").version(version).build()];

    assert_eq!(run(versioned(1), &backend).await, 1);
    assert_eq!(run(versioned(1), &backend).await, 0);
    assert_eq!(run(versioned(2), &backend).await, 1);
}
