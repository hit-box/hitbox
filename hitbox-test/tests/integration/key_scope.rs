//! Keys carry the scope and version of the config that built them, so
//! configs that share a backend keep their entries apart; the scope keeps the
//! prefix and version that a request set, and tag timestamps have keys of their
//! own kind.

use std::future::{Ready, ready};
use std::slice;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use hitbox::backend::Backend;
use hitbox::concurrency::{BroadcastConcurrencyManager, NoopConcurrencyManager};
use hitbox::config::CacheConfig;
use hitbox::fsm::{CacheFuture, SelectiveCacheFuture};
use hitbox::policy::PolicyConfig;
use hitbox::{
    CacheKey, CacheValue, CacheablePolicyData, CacheableRequest, Config, ConfigBuilder, Extractor,
    ExtractorRejected, KeyPart, KeyParts, KeyScope, Neutral, Never, NotSet, Predicate,
    RequestCachePolicy, SelectiveConfig, Upstream,
};
use hitbox_core::DisabledOffload;
use hitbox_core::tag::{CacheTag, NeutralTagExtractor, TagExtractor};
use hitbox_feoxdb::FeOxDbBackend;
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
    NotSet,
> {
    Config::builder()
        .request_predicate(ConfigurableRequestPredicate {
            cacheable,
            fails: false,
        })
        .response_predicate(ConfigurableResponsePredicate {
            cacheable: true,
            fails: false,
        })
        .extractor(FixedKeyExtractor { reject: false })
        .request_tags(FixedRequestTags { reject: false })
        .response_tags(FixedResponseTags { reject: false })
        .policy(policy())
}

fn policy() -> PolicyConfig {
    PolicyConfig::builder().ttl(Duration::from_secs(60)).build()
}

/// The fixed key in a config scope and version.
fn key(scope: KeyScope, version: u32) -> CacheKey {
    CacheKey::from_str("fixed_key", "value").scoped(scope, version)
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

    assert!(stored(&backend, &key(KeyScope::Position(1), 0)).await);
    assert!(!stored(&backend, &key(KeyScope::Position(0), 0)).await);
    assert!(!stored(&backend, &key(KeyScope::None, 0)).await);
}

#[tokio::test]
async fn a_name_never_reads_the_entries_of_a_position() {
    let backend = Arc::new(MokaBackend::builder().max_entries(10).build());
    // The unnamed second config stores the entry at position 1
    assert_eq!(
        run(vec![config(false).build(), config(true).build()], &backend).await,
        1
    );
    // A config named "1" must not read it
    assert_eq!(
        run(vec![config(true).namespace("1").build()], &backend).await,
        1
    );
    assert!(stored(&backend, &key(KeyScope::Position(1), 0)).await);
    assert!(stored(&backend, &key(KeyScope::name("1"), 0)).await);
}

#[tokio::test]
async fn explicit_namespace_and_version_scope_the_key() {
    let backend = Arc::new(MokaBackend::builder().max_entries(10).build());
    run(
        vec![config(true).namespace("users").version(2).build()],
        &backend,
    )
    .await;

    assert!(stored(&backend, &key(KeyScope::name("users"), 2)).await);
    assert!(!stored(&backend, &key(KeyScope::name("users"), 0)).await);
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

/// A request type of its own, as a custom `CacheableRequest` can be: it keys its
/// tenant in the prefix of the key, with version 2, and ignores the extractors.
struct TenantRequest {
    tenant: &'static str,
    /// What the upstream answers for this tenant.
    answer: u32,
}

impl TenantRequest {
    fn key(tenant: &str) -> CacheKey {
        CacheKey::new(tenant, 2, vec![KeyPart::new("id", Some("1"))])
    }
}

impl CacheableRequest for TenantRequest {
    type CachePolicyFuture<'a, P, E, TE>
        = Ready<(RequestCachePolicy<Self>, Vec<CacheTag>)>
    where
        Self: 'a,
        P: Predicate<Subject = Self> + Send + Sync + 'a,
        E: Extractor<Subject = Self> + Send + Sync + 'a,
        TE: TagExtractor<Subject = Self> + Send + Sync + 'a;

    fn cache_policy<'a, P, E, TE>(
        self,
        _predicates: P,
        _extractors: E,
        _tag_extractor: Option<TE>,
    ) -> Self::CachePolicyFuture<'a, P, E, TE>
    where
        Self: 'a,
        P: Predicate<Subject = Self> + Send + Sync + 'a,
        E: Extractor<Subject = Self> + Send + Sync + 'a,
        TE: TagExtractor<Subject = Self> + Send + Sync + 'a,
    {
        let key = Self::key(self.tenant);
        ready((
            RequestCachePolicy::Cacheable(CacheablePolicyData::new(key, self)),
            Vec::new(),
        ))
    }
}

/// The extractor that `TenantRequest` ignores.
struct NoParts;

#[async_trait]
impl Extractor for NoParts {
    type Subject = TenantRequest;

    async fn get(
        &self,
        subject: TenantRequest,
    ) -> Result<KeyParts<TenantRequest>, ExtractorRejected<TenantRequest>> {
        Ok(KeyParts::new(subject))
    }
}

/// Answers each tenant with its own value.
struct TenantUpstream;

impl Upstream<TenantRequest> for TenantUpstream {
    type Response = SimpleResponse;
    type Future = Ready<SimpleResponse>;

    fn call(self, request: TenantRequest) -> Self::Future {
        ready(SimpleResponse(request.answer))
    }
}

/// Runs one tenant request through a plain cache future, in `scope` when given,
/// and returns the answer.
async fn ask(backend: &Arc<MokaBackend>, tenant: TenantRequest, scope: Option<KeyScope>) -> u32 {
    let future = CacheFuture::new(
        backend.clone(),
        tenant,
        TenantUpstream,
        Neutral::new(),
        Neutral::new(),
        NoParts,
        Arc::new(policy()),
        DisabledOffload,
        NoopConcurrencyManager,
    );
    let future = match scope {
        Some(scope) => future.with_key_scope(scope, 0),
        None => future,
    };
    let (response, _) = future.await;
    backend.cache().run_pending_tasks().await;
    response.0
}

/// A config scope, or none, keeps the prefix and the version that the request
/// set: two tenants never share an entry.
#[tokio::test]
async fn a_tenant_in_the_request_prefix_stays_apart() {
    for scope in [None, Some(KeyScope::name("users"))] {
        let backend = Arc::new(MokaBackend::builder().max_entries(10).build());
        let aa = || TenantRequest {
            tenant: "aa",
            answer: 1,
        };
        let bb = TenantRequest {
            tenant: "bb",
            answer: 2,
        };
        assert_eq!(ask(&backend, aa(), scope.clone()).await, 1);
        assert_eq!(
            ask(&backend, bb, scope.clone()).await,
            2,
            "bb must not read the entry of aa ({scope:?})"
        );
        let stored_key = match &scope {
            Some(scope) => TenantRequest::key("aa").scoped(scope.clone(), 0),
            None => TenantRequest::key("aa"),
        };
        assert!(stored(&backend, &stored_key).await, "{scope:?}");
    }
}

/// A refresh future of the FSM scenario types.
type Refresh<'a> = CacheFuture<
    'a,
    MokaBackend,
    SimpleRequest,
    SimpleResponse,
    ConfigurableUpstream,
    Neutral<SimpleRequest>,
    ConfigurableResponsePredicate,
    FixedKeyExtractor,
    NoopConcurrencyManager,
    DisabledOffload,
    NeutralTagExtractor<SimpleRequest>,
    NeutralTagExtractor<SimpleResponse>,
>;

/// A refresh writes the key that it was given, in the scope that was set on it.
#[tokio::test]
async fn a_refresh_writes_its_key_in_its_scope() {
    let backend = Arc::new(MokaBackend::builder().max_entries(10).build());
    let calls = Arc::new(AtomicUsize::new(0));
    let refresh: Refresh<'_> = CacheFuture::revalidate(
        backend.clone(),
        key(KeyScope::None, 0),
        SimpleRequest(7),
        ConfigurableUpstream::new(calls.clone(), 0),
        ConfigurableResponsePredicate {
            cacheable: true,
            fails: false,
        },
        Never::new(),
        NeutralTagExtractor::default(),
        Arc::new(policy()),
    );
    let (response, _) = refresh.with_key_scope(KeyScope::name("users"), 3).await;
    backend.cache().run_pending_tasks().await;

    assert_eq!(response.0, 7);
    assert!(stored(&backend, &key(KeyScope::name("users"), 3)).await);
    assert!(!stored(&backend, &key(KeyScope::None, 0)).await);
}

/// On a backend that keeps tag timestamps among its entries, a data key with the
/// prefix and the parts of a tag key is another entry.
#[tokio::test]
async fn a_data_key_with_the_parts_of_a_tag_key_is_another_entry() {
    let backend = FeOxDbBackend::in_memory().unwrap();
    let tag = CacheTag::new("product");
    let data_key = CacheKey::new(
        backend.tag_key_prefix(),
        0,
        vec![KeyPart::new("tag", Some("product"))],
    );

    backend.invalidate(&tag).await.unwrap();
    // The timestamp is not readable as data
    assert!(backend.read(&data_key).await.unwrap().is_none());

    let data = Bytes::from_static(b"application data");
    backend
        .write(&data_key, CacheValue::new(data.clone(), None, None))
        .await
        .unwrap();
    // The data did not overwrite the timestamp, nor the timestamp the data
    let invalidated = backend.invalidated(slice::from_ref(&tag)).await.unwrap();
    assert!(invalidated.contains_key(&tag));
    assert_eq!(
        backend.read(&data_key).await.unwrap().unwrap().data(),
        &data
    );
}
