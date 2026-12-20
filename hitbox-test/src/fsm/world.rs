use std::collections::HashMap;
use std::future::Ready;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use cucumber::World;
use hitbox::concurrency::BroadcastConcurrencyManager;
use hitbox::fsm::{CacheFuture, SelectiveCacheFuture};
use hitbox::policy::{ConcurrencyLimit, EnabledCacheConfig, PolicyConfig, StalePolicy};
use hitbox::{CacheContext, SelectiveConfig};
use hitbox_backend::composition::CompositionPolicy;
use hitbox_backend::composition::policy::RefillPolicy;
use hitbox_backend::format::Format;
use hitbox_backend::{
    Backend, BackendResult, CacheBackend, CompositionBackend, DeleteStatus, SyncBackend,
};
use hitbox_core::tag::{CacheTag, TagExtractor};
use hitbox_core::{
    CacheKey, CachePolicy, CacheValue, CacheablePolicyData, CacheableRequest, CacheableResponse,
    EntityPolicyConfig, Extractor, ExtractorRejected, ExtractorRejection, KeyPart, KeyParts,
    KeyScope, NonCacheableRequest, Offload, Predicate, PredicateFailed, PredicateFailure,
    PredicateResult, Raw, RequestCachePolicy, ResponseCachePolicy, SmolStr, Upstream, check_error,
};
use hitbox_moka::MokaBackend;
use tokio::time::{sleep, timeout};

use crate::tracing::{SpanCollector, create_span_collector};

// =============================================================================
// Request / Response types
// =============================================================================

#[derive(Clone, Debug)]
pub struct SimpleRequest(pub u32);

impl CacheableRequest for SimpleRequest {
    type CachePolicyFuture<'a, P, E, TE>
        = std::pin::Pin<
        Box<
            dyn std::future::Future<Output = (RequestCachePolicy<Self>, Vec<CacheTag>)> + Send + 'a,
        >,
    >
    where
        Self: 'a,
        P: Predicate<Subject = Self> + Send + Sync + 'a,
        E: Extractor<Subject = Self> + Send + Sync + 'a,
        TE: TagExtractor<Subject = Self> + Send + Sync + 'a;

    fn cache_policy<'a, P, E, TE>(
        self,
        predicates: P,
        extractors: E,
        tag_extractor: Option<TE>,
    ) -> Self::CachePolicyFuture<'a, P, E, TE>
    where
        Self: 'a,
        P: Predicate<Subject = Self> + Send + Sync + 'a,
        E: Extractor<Subject = Self> + Send + Sync + 'a,
        TE: TagExtractor<Subject = Self> + Send + Sync + 'a,
    {
        Box::pin(async move {
            match predicates.check(self).await {
                Ok(PredicateResult::Match(request)) => {
                    let (request, cache_key) = match extractors.get(request).await {
                        Ok(key_parts) => key_parts.into_cache_key(),
                        Err(rejected) => {
                            return (
                                RequestCachePolicy::NonCacheable(
                                    NonCacheableRequest::key_rejected(rejected),
                                ),
                                Vec::new(),
                            );
                        }
                    };
                    let (request, tags) = match tag_extractor {
                        Some(te) => match te.extract_tags(request).await {
                            Ok(tagged) => tagged,
                            Err(rejected) => {
                                return (
                                    RequestCachePolicy::NonCacheable(
                                        NonCacheableRequest::tag_rejected(rejected),
                                    ),
                                    Vec::new(),
                                );
                            }
                        },
                        None => (request, Vec::new()),
                    };
                    (
                        RequestCachePolicy::Cacheable(CacheablePolicyData {
                            key: cache_key,
                            request,
                        }),
                        tags,
                    )
                }
                Ok(PredicateResult::NoMatch(request)) => (
                    RequestCachePolicy::NonCacheable(NonCacheableRequest::by_predicate(request)),
                    Vec::new(),
                ),
                Err(failed) => (
                    RequestCachePolicy::NonCacheable(NonCacheableRequest::predicate_failed(failed)),
                    Vec::new(),
                ),
            }
        })
    }
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SimpleResponse(pub u32);

impl CacheableResponse for SimpleResponse {
    type Cached = u32;
    type Subject = SimpleResponse;
    type IntoCachedFuture = Ready<CachePolicy<Self::Cached, Self>>;
    type FromCachedFuture = Ready<Self>;

    async fn cache_policy<P, EP, TE>(
        self,
        predicates: P,
        error_predicates: EP,
        tag_extractor: Option<TE>,
        config: &EntityPolicyConfig,
    ) -> (ResponseCachePolicy<Self>, Vec<CacheTag>)
    where
        P: Predicate<Subject = Self::Subject> + Send + Sync,
        EP: Predicate<Subject = Self::Subject> + Send + Sync,
        TE: TagExtractor<Subject = Self::Subject> + Send + Sync,
    {
        let response = match check_error(self, &error_predicates).await {
            Ok(response) => response,
            // Served, not stored
            Err(response) => return (ResponseCachePolicy::Error(response), Vec::new()),
        };
        match predicates.check(response).await {
            Ok(PredicateResult::Match(response)) => {
                let (response, tags) = match tag_extractor {
                    Some(te) => match te.extract_tags(response).await {
                        Ok(tagged) => tagged,
                        Err(rejected) => {
                            let (response, _rejection) = rejected.into_parts();
                            return (ResponseCachePolicy::NonCacheable(response), Vec::new());
                        }
                    },
                    None => (response, Vec::new()),
                };
                (
                    ResponseCachePolicy::Cacheable(CacheValue::from_config(response.0, config)),
                    tags,
                )
            }
            Ok(PredicateResult::NoMatch(response)) => {
                (ResponseCachePolicy::NonCacheable(response), Vec::new())
            }
            // Served, not stored
            Err(failed) => (
                ResponseCachePolicy::NonCacheable(failed.into_parts().0),
                Vec::new(),
            ),
        }
    }

    fn into_cached(self) -> Self::IntoCachedFuture {
        std::future::ready(CachePolicy::Cacheable(self.0))
    }

    fn from_cached(cached: Self::Cached) -> Self::FromCachedFuture {
        std::future::ready(SimpleResponse(cached))
    }
}

// =============================================================================
// Configurable Predicates
// =============================================================================

/// The answer of a configurable predicate, or a failure when `fails` is set.
fn configured<S>(
    subject: S,
    cacheable: bool,
    fails: bool,
) -> Result<PredicateResult<S>, PredicateFailed<S>> {
    if fails {
        return Err(PredicateFailed::new(
            subject,
            PredicateFailure::new("fixed_predicate", "the scenario fails the predicate"),
        ));
    }
    Ok(if cacheable {
        PredicateResult::Match(subject)
    } else {
        PredicateResult::NoMatch(subject)
    })
}

#[derive(Debug, Clone, Copy)]
pub struct ConfigurableRequestPredicate {
    pub cacheable: bool,
    /// Fails on each request, as a predicate that cannot read it
    pub fails: bool,
}

#[async_trait::async_trait]
impl Predicate for ConfigurableRequestPredicate {
    type Subject = SimpleRequest;

    async fn check(
        &self,
        subject: Self::Subject,
    ) -> Result<PredicateResult<Self::Subject>, PredicateFailed<Self::Subject>> {
        configured(subject, self.cacheable, self.fails)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ConfigurableResponsePredicate {
    pub cacheable: bool,
    /// Fails on each response, as a predicate that cannot read it
    pub fails: bool,
}

#[async_trait::async_trait]
impl Predicate for ConfigurableResponsePredicate {
    type Subject = SimpleResponse;

    async fn check(
        &self,
        subject: Self::Subject,
    ) -> Result<PredicateResult<Self::Subject>, PredicateFailed<Self::Subject>> {
        configured(subject, self.cacheable, self.fails)
    }
}

/// Detects an upstream error: matches each response when `is_error` is set.
#[derive(Debug, Clone, Copy)]
pub struct ConfigurableErrorPredicate {
    pub is_error: bool,
    /// Fails on each response, as an error predicate that cannot read it
    pub fails: bool,
}

#[async_trait::async_trait]
impl Predicate for ConfigurableErrorPredicate {
    type Subject = SimpleResponse;

    async fn check(
        &self,
        subject: Self::Subject,
    ) -> Result<PredicateResult<Self::Subject>, PredicateFailed<Self::Subject>> {
        configured(subject, self.is_error, self.fails)
    }
}

// =============================================================================
// Extractor
// =============================================================================

/// Gives each request the same key, or rejects the key when `reject` is set.
#[derive(Debug)]
pub struct FixedKeyExtractor {
    pub reject: bool,
}

/// Namespace of the keys in FSM scenarios, for plain and selective futures.
pub const FSM_NAMESPACE: &str = "fsm";

/// The key that [`FixedKeyExtractor`] gives every request, in [`FSM_NAMESPACE`].
pub fn fixed_cache_key() -> CacheKey {
    CacheKey::from_str("fixed_key", "value").scoped(KeyScope::name(FSM_NAMESPACE), 0)
}

#[async_trait::async_trait]
impl Extractor for FixedKeyExtractor {
    type Subject = SimpleRequest;

    async fn get(
        &self,
        subject: Self::Subject,
    ) -> Result<KeyParts<Self::Subject>, ExtractorRejected<Self::Subject>> {
        if self.reject {
            return Err(ExtractorRejected::new(
                subject,
                ExtractorRejection::new("fixed", "the scenario rejects the key"),
            ));
        }
        let mut key_parts = KeyParts::new(subject);
        key_parts.push(KeyPart::new("fixed_key", Some("value")));
        Ok(key_parts)
    }
}

/// Gives each request no tags, or rejects its tags when `reject` is set.
#[derive(Debug)]
pub struct FixedRequestTags {
    pub reject: bool,
}

#[async_trait::async_trait]
impl TagExtractor for FixedRequestTags {
    type Subject = SimpleRequest;

    async fn extract_tags(
        &self,
        subject: Self::Subject,
    ) -> Result<(Self::Subject, Vec<CacheTag>), ExtractorRejected<Self::Subject>> {
        if self.reject {
            return Err(ExtractorRejected::new(
                subject,
                ExtractorRejection::new("fixed_tags", "the scenario rejects the tags"),
            ));
        }
        Ok((subject, Vec::new()))
    }
}

/// Gives each response no tags, or rejects its tags when `reject` is set.
#[derive(Debug)]
pub struct FixedResponseTags {
    pub reject: bool,
}

#[async_trait::async_trait]
impl TagExtractor for FixedResponseTags {
    type Subject = SimpleResponse;

    async fn extract_tags(
        &self,
        subject: Self::Subject,
    ) -> Result<(Self::Subject, Vec<CacheTag>), ExtractorRejected<Self::Subject>> {
        if self.reject {
            return Err(ExtractorRejected::new(
                subject,
                ExtractorRejection::new("fixed_tags", "the scenario rejects the tags"),
            ));
        }
        Ok((subject, Vec::new()))
    }
}

// =============================================================================
// Configurable Upstream
// =============================================================================

pub struct ConfigurableUpstream {
    pub call_count: Arc<AtomicUsize>,
    pub delay_ms: u64,
}

impl ConfigurableUpstream {
    pub fn new(call_count: Arc<AtomicUsize>, delay_ms: u64) -> Self {
        Self {
            call_count,
            delay_ms,
        }
    }
}

impl Upstream<SimpleRequest> for ConfigurableUpstream {
    type Response = SimpleResponse;
    type Future = std::pin::Pin<Box<dyn std::future::Future<Output = SimpleResponse> + Send>>;

    fn call(self, request: SimpleRequest) -> Self::Future {
        let call_count = self.call_count;
        let delay_ms = self.delay_ms;
        let response_value = request.0;
        Box::pin(async move {
            call_count.fetch_add(1, Ordering::SeqCst);
            if delay_ms > 0 {
                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            }
            SimpleResponse(response_value)
        })
    }
}

// =============================================================================
// Test Offload (for composition backend)
// =============================================================================

#[derive(Clone, Debug)]
pub struct TestOffload;

impl Offload<'static> for TestOffload {
    #[allow(deprecated)]
    fn spawn<F>(&self, _kind: impl Into<SmolStr>, future: F)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        tokio::spawn(future);
    }
}

// =============================================================================
// One request of a scenario
// =============================================================================

/// A backend that needs some time to store an entry.
struct SlowWrites {
    backend: MokaBackend,
    delay: Duration,
}

#[async_trait]
impl Backend for SlowWrites {
    async fn read(&self, key: &CacheKey) -> BackendResult<Option<CacheValue<Raw>>> {
        self.backend.read(key).await
    }

    async fn write(&self, key: &CacheKey, value: CacheValue<Raw>) -> BackendResult<()> {
        sleep(self.delay).await;
        self.backend.write(key, value).await
    }

    async fn remove(&self, key: &CacheKey) -> BackendResult<DeleteStatus> {
        self.backend.remove(key).await
    }

    fn value_format(&self) -> &dyn Format {
        self.backend.value_format()
    }
}

impl CacheBackend for SlowWrites {}

/// What one request of [`FsmWorld::run_requests`] needs, apart from the backend.
struct OneRequest {
    value: u32,
    upstream: ConfigurableUpstream,
    request_pred: Arc<ConfigurableRequestPredicate>,
    response_pred: Arc<ConfigurableResponsePredicate>,
    error_pred: Arc<ConfigurableErrorPredicate>,
    extractor: Arc<FixedKeyExtractor>,
    request_tags: Arc<FixedRequestTags>,
    response_tags: Arc<FixedResponseTags>,
    policy: Arc<PolicyConfig>,
    concurrency_manager: Arc<BroadcastConcurrencyManager<SimpleResponse>>,
}

impl OneRequest {
    /// Sends the request through the cache with this backend.
    async fn send<B>(self, backend: Arc<B>) -> (SimpleResponse, CacheContext)
    where
        B: CacheBackend + 'static,
    {
        CacheFuture::new_with_tags(
            backend,
            SimpleRequest(self.value),
            self.upstream,
            self.request_pred,
            self.response_pred,
            self.extractor,
            self.request_tags,
            self.response_tags,
            self.policy,
            hitbox_core::DisabledOffload, // No offload for tests
            self.concurrency_manager,
        )
        .with_key_scope(KeyScope::name(FSM_NAMESPACE), 0)
        .with_error_predicates(self.error_pred)
        .await
    }
}

// =============================================================================
// FSM Configuration
// =============================================================================

#[derive(Debug, Clone, Default)]
pub struct FsmConfig {
    pub cache_enabled: bool,
    pub request_cacheable: bool,
    /// The request predicate fails on each request
    pub request_predicate_fails: bool,
    /// The key extractor rejects the key of each request
    pub key_rejected: bool,
    /// The request tag extractor rejects the tags of each request
    pub request_tags_rejected: bool,
    /// The response tag extractor rejects the tags of each response
    pub response_tags_rejected: bool,
    pub response_cacheable: bool,
    /// The response predicate fails on each response
    pub response_predicate_fails: bool,
    /// The error predicate matches each response: the upstream failed
    pub upstream_error: bool,
    /// The error predicate fails on each response
    pub error_predicate_fails: bool,
    pub stale_policy: StalePolicy,
    pub concurrency: Option<ConcurrencyLimit>,
    pub ttl: Option<Duration>,
    pub stale: Option<Duration>,
}

impl FsmConfig {
    /// The cache policy of this configuration.
    pub fn policy(&self) -> PolicyConfig {
        if !self.cache_enabled {
            return PolicyConfig::Disabled;
        }
        let mut config = EnabledCacheConfig::default();
        config.ttl = self.ttl;
        config.stale = self.stale;
        config.concurrency = self.concurrency;
        config.policy.stale = self.stale_policy;
        PolicyConfig::Enabled(config)
    }
}

// =============================================================================
// Composition Configuration
// =============================================================================

#[derive(Debug, Clone, Default)]
pub struct CompositionConfig {
    /// Whether to use CompositionBackend instead of single MokaBackend
    pub enabled: bool,
    /// Whether the CompositionBackend is behind a trait object, as the configuration
    /// builds it
    pub trait_object: bool,
    /// Refill policy for composition backend
    pub refill_policy: RefillPolicy,
    /// Cache state for L1 (when composition is enabled)
    pub l1_state: CacheState,
    /// Cache state for L2 (when composition is enabled)
    pub l2_state: CacheState,
}

// =============================================================================
// Cache Pre-population State
// =============================================================================

#[derive(Debug, Clone, Default)]
pub enum CacheState {
    #[default]
    Empty,
    Fresh(u32),
    Stale(u32),
    Expired(u32),
}

// =============================================================================
// Test Results
// =============================================================================

#[derive(Debug, Default)]
pub struct TestResults {
    pub responses: Vec<(SimpleResponse, CacheContext)>,
    pub upstream_call_count: usize,
    /// Requests that were cancelled before they had a response
    pub cancelled: usize,
}

impl TestResults {
    pub fn upstream_call_count(&self) -> usize {
        self.upstream_call_count
    }

    pub fn all_responses_eq(&self, expected: u32) -> bool {
        self.responses.iter().all(|(r, _)| r.0 == expected)
    }
}

// =============================================================================
// FsmWorld - Cucumber World for FSM tests
// =============================================================================

use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

static WORLD_ID_COUNTER: AtomicU64 = AtomicU64::new(0);

/// A request that takes longer hangs: the scenario fails instead of blocking the run.
const HANG_LIMIT: Duration = Duration::from_secs(10);

#[derive(World)]
#[world(init = Self::new)]
pub struct FsmWorld {
    pub id: u64,
    pub config: FsmConfig,
    pub cache_state: CacheState,
    pub upstream_delay_ms: u64,
    pub request_delay_ms: u64,
    /// How long the cache needs to store an entry. Not for a composition backend.
    pub cache_write_delay: Option<Duration>,
    /// When to cancel a request, counted from its start. The key is its index, from 0.
    pub cancel_after: HashMap<usize, Duration>,
    pub results: TestResults,
    pub backend: MokaBackend,
    /// Composition backend configuration
    pub composition: CompositionConfig,
    /// L1 backend (for inspection when composition is enabled)
    pub l1_backend: MokaBackend,
    /// L2 backend (for inspection when composition is enabled)
    pub l2_backend: MokaBackend,
    /// Span collector for capturing FSM state transitions
    pub span_collector: SpanCollector,
    /// Configs for SelectiveCacheFuture scenarios
    pub selective_configs: Vec<FsmConfig>,
}

impl FsmWorld {
    pub fn new() -> Self {
        let id = WORLD_ID_COUNTER.fetch_add(1, AtomicOrdering::SeqCst);
        Self {
            id,
            config: FsmConfig {
                cache_enabled: true,
                request_cacheable: true,
                request_predicate_fails: false,
                key_rejected: false,
                request_tags_rejected: false,
                response_tags_rejected: false,
                response_cacheable: true,
                response_predicate_fails: false,
                upstream_error: false,
                error_predicate_fails: false,
                stale_policy: StalePolicy::Return,
                concurrency: ConcurrencyLimit::new(1),
                ttl: Some(Duration::from_secs(60)),
                stale: None,
            },
            cache_state: CacheState::Empty,
            upstream_delay_ms: 100,
            request_delay_ms: 10,
            cache_write_delay: None,
            cancel_after: HashMap::new(),
            results: TestResults::default(),
            backend: MokaBackend::builder().max_entries(100).build(),
            composition: CompositionConfig::default(),
            l1_backend: MokaBackend::builder().max_entries(100).build(),
            l2_backend: MokaBackend::builder().max_entries(100).build(),
            span_collector: create_span_collector(),
            selective_configs: Vec::new(),
        }
    }

    pub async fn run_requests(&mut self, num_requests: usize, request_value: u32) {
        // Note: We no longer clear mock time at start because tests may run in parallel
        // and this would clear another test's mock time.
        // Instead, mock time is managed per-scenario in prepopulate_cache.

        let upstream_call_count = Arc::new(AtomicUsize::new(0));

        let request_pred = Arc::new(ConfigurableRequestPredicate {
            cacheable: self.config.request_cacheable,
            fails: self.config.request_predicate_fails,
        });
        let response_pred = Arc::new(ConfigurableResponsePredicate {
            cacheable: self.config.response_cacheable,
            fails: self.config.response_predicate_fails,
        });
        let error_pred = Arc::new(ConfigurableErrorPredicate {
            is_error: self.config.upstream_error,
            fails: self.config.error_predicate_fails,
        });
        let extractor = Arc::new(FixedKeyExtractor {
            reject: self.config.key_rejected,
        });
        let request_tags = Arc::new(FixedRequestTags {
            reject: self.config.request_tags_rejected,
        });
        let response_tags = Arc::new(FixedResponseTags {
            reject: self.config.response_tags_rejected,
        });
        let concurrency_manager = Arc::new(BroadcastConcurrencyManager::<SimpleResponse>::new());

        let policy = Arc::new(self.config.policy());

        // Pre-populate cache if needed
        if self.composition.enabled {
            self.prepopulate_composition_cache().await;
        } else {
            let backend = Arc::new(self.backend.clone());
            self.prepopulate_cache(&backend).await;
        }

        // Clear any previously captured spans
        self.span_collector.clear();

        let mut handles = Vec::new();

        for i in 0..num_requests {
            let request_pred = request_pred.clone();
            let response_pred = response_pred.clone();
            let error_pred = error_pred.clone();
            let extractor = extractor.clone();
            let request_tags = request_tags.clone();
            let response_tags = response_tags.clone();
            let policy = policy.clone();
            let concurrency_manager = concurrency_manager.clone();
            let upstream_call_count = upstream_call_count.clone();
            let upstream_delay_ms = self.upstream_delay_ms;
            let request_delay_ms = self.request_delay_ms;
            let cancel_after = self.cancel_after.get(&i).copied();
            let cache_write_delay = self.cache_write_delay;

            // Create appropriate backend based on composition configuration
            let composition_enabled = self.composition.enabled;
            let composition_trait_object = self.composition.trait_object;
            let refill_policy = self.composition.refill_policy;
            let l1 = self.l1_backend.clone();
            let l2 = self.l2_backend.clone();
            let single_backend = self.backend.clone();

            // Clone the dispatch for use in spawned task
            let dispatch = self.span_collector.dispatch().clone();

            let handle = tokio::spawn(async move {
                if request_delay_ms > 0 && i > 0 {
                    tokio::time::sleep(Duration::from_millis(i as u64 * request_delay_ms)).await;
                }

                let upstream = ConfigurableUpstream::new(upstream_call_count, upstream_delay_ms);

                let request = OneRequest {
                    value: request_value,
                    upstream,
                    request_pred,
                    response_pred,
                    error_pred,
                    extractor,
                    request_tags,
                    response_tags,
                    policy,
                    concurrency_manager,
                };

                // Run the cache future with span capture enabled
                tracing::dispatcher::with_default(&dispatch, || {
                    // Use block_in_place to allow sync closure to await
                    tokio::task::block_in_place(|| {
                        let request = async {
                            if !composition_enabled {
                                // Use single MokaBackend
                                let Some(delay) = cache_write_delay else {
                                    return request.send(Arc::new(single_backend)).await;
                                };
                                let backend = SlowWrites {
                                    backend: single_backend,
                                    delay,
                                };
                                return request.send(Arc::new(backend)).await;
                            }
                            let composition = CompositionBackend::new(l1, l2, TestOffload)
                                .with_policy(CompositionPolicy::new().refill(refill_policy));
                            if composition_trait_object {
                                let backend: Arc<SyncBackend> = Arc::new(composition);
                                request.send(Arc::new(backend)).await
                            } else {
                                request.send(Arc::new(composition)).await
                            }
                        };
                        tokio::runtime::Handle::current().block_on(async {
                            // The timeout drops the future, like a client that disconnects
                            let response =
                                timeout(cancel_after.unwrap_or(HANG_LIMIT), request).await;
                            if response.is_err() && cancel_after.is_none() {
                                panic!("request {} hangs", i + 1);
                            }
                            response.ok()
                        })
                    })
                })
            });

            handles.push(handle);
        }

        let responses: Vec<_> = futures::future::join_all(handles)
            .await
            .into_iter()
            .filter_map(|r| r.expect("Task should not panic"))
            .collect();

        self.results = TestResults {
            cancelled: num_requests - responses.len(),
            responses,
            upstream_call_count: upstream_call_count.load(Ordering::SeqCst),
        };
    }

    pub async fn run_selective_requests(&mut self, num_requests: usize, request_value: u32) {
        let upstream_call_count = Arc::new(AtomicUsize::new(0));
        let concurrency_manager = Arc::new(BroadcastConcurrencyManager::<SimpleResponse>::new());

        // Build SelectiveConfig from selective_configs
        let configs = SelectiveConfig::new(
            self.selective_configs
                .iter()
                .map(|cfg| {
                    hitbox::Config::builder()
                        .request_predicate(ConfigurableRequestPredicate {
                            cacheable: cfg.request_cacheable,
                            fails: cfg.request_predicate_fails,
                        })
                        .response_predicate(ConfigurableResponsePredicate {
                            cacheable: cfg.response_cacheable,
                            fails: cfg.response_predicate_fails,
                        })
                        .error_predicate(ConfigurableErrorPredicate {
                            is_error: cfg.upstream_error,
                            fails: cfg.error_predicate_fails,
                        })
                        .extractor(FixedKeyExtractor {
                            reject: cfg.key_rejected,
                        })
                        .request_tags(FixedRequestTags {
                            reject: cfg.request_tags_rejected,
                        })
                        .response_tags(FixedResponseTags {
                            reject: cfg.response_tags_rejected,
                        })
                        .policy(cfg.policy())
                        // Every config shares the namespace, so the scenarios
                        // read and write one fixed key whichever config matches
                        .namespace(FSM_NAMESPACE)
                        .build()
                })
                .collect(),
        );

        // Pre-populate cache
        let backend = Arc::new(self.backend.clone());
        self.prepopulate_cache(&backend).await;

        // Clear any previously captured spans
        self.span_collector.clear();

        let mut handles = Vec::new();

        for i in 0..num_requests {
            let configs = configs.clone();
            let backend = backend.clone();
            let concurrency_manager = concurrency_manager.clone();
            let upstream_call_count = upstream_call_count.clone();
            let upstream_delay_ms = self.upstream_delay_ms;
            let request_delay_ms = self.request_delay_ms;
            let dispatch = self.span_collector.dispatch().clone();

            let handle = tokio::spawn(async move {
                if request_delay_ms > 0 && i > 0 {
                    tokio::time::sleep(Duration::from_millis(i as u64 * request_delay_ms)).await;
                }

                let upstream = ConfigurableUpstream::new(upstream_call_count, upstream_delay_ms);

                tracing::dispatcher::with_default(&dispatch, || {
                    tokio::task::block_in_place(|| {
                        tokio::runtime::Handle::current().block_on(async {
                            let selective_future = SelectiveCacheFuture::new(
                                configs,
                                backend,
                                SimpleRequest(request_value),
                                upstream,
                                hitbox_core::DisabledOffload,
                                concurrency_manager,
                            );

                            selective_future.await
                        })
                    })
                })
            });

            handles.push(handle);
        }

        let responses: Vec<_> = futures::future::join_all(handles)
            .await
            .into_iter()
            .map(|r| r.expect("Task should not panic"))
            .collect();

        self.results = TestResults {
            cancelled: 0,
            responses,
            upstream_call_count: upstream_call_count.load(Ordering::SeqCst),
        };
    }

    async fn prepopulate_cache(&self, backend: &Arc<MokaBackend>) {
        let mut ctx = CacheContext::default().boxed();
        let cache_key = fixed_cache_key();

        match &self.cache_state {
            CacheState::Empty => {}
            CacheState::Fresh(value) => {
                // Fresh: expires in the future
                let expire = Some(Utc::now() + chrono::Duration::hours(1));
                let cache_value = CacheValue::new(*value, expire, None);
                let _ = backend
                    .set::<SimpleResponse>(&cache_key, &cache_value, &mut ctx)
                    .await;
            }
            CacheState::Stale(value) => {
                // Stale: expire is in the future, but stale threshold is in the past
                // This means: not expired yet, but past the "fresh" period
                let expire = Some(Utc::now() + chrono::Duration::hours(1));
                let stale = Some(Utc::now() - chrono::Duration::seconds(1));
                let cache_value = CacheValue::new(*value, expire, stale);
                let _ = backend
                    .set::<SimpleResponse>(&cache_key, &cache_value, &mut ctx)
                    .await;
            }
            CacheState::Expired(value) => {
                // Note: With moka backend, expired entries are immediately evicted due to TTL=0.
                // This means the FSM will see a cache miss (None), which also triggers upstream.
                // Both expired-entry and cache-miss paths lead to upstream being called, so
                // functionally this tests the same behavior.
                let expire = Some(Utc::now() - chrono::Duration::hours(1));
                let stale = Some(Utc::now() - chrono::Duration::minutes(30));
                let cache_value = CacheValue::new(*value, expire, stale);
                let _ = backend
                    .set::<SimpleResponse>(&cache_key, &cache_value, &mut ctx)
                    .await;
            }
        }
    }

    /// Pre-populate L1 and L2 caches based on composition configuration.
    async fn prepopulate_composition_cache(&self) {
        let cache_key = fixed_cache_key();

        // Populate L1 based on l1_state
        self.populate_backend(&self.l1_backend, &cache_key, &self.composition.l1_state)
            .await;

        // Populate L2 based on l2_state
        self.populate_backend(&self.l2_backend, &cache_key, &self.composition.l2_state)
            .await;
    }

    /// Helper to populate a single backend with given cache state.
    async fn populate_backend(
        &self,
        backend: &MokaBackend,
        cache_key: &CacheKey,
        state: &CacheState,
    ) {
        let mut ctx = CacheContext::default().boxed();
        match state {
            CacheState::Empty => {}
            CacheState::Fresh(value) => {
                let expire = Some(Utc::now() + chrono::Duration::hours(1));
                let cache_value = CacheValue::new(*value, expire, None);
                let _ = backend
                    .set::<SimpleResponse>(cache_key, &cache_value, &mut ctx)
                    .await;
            }
            CacheState::Stale(value) => {
                let expire = Some(Utc::now() + chrono::Duration::hours(1));
                let stale = Some(Utc::now() - chrono::Duration::seconds(1));
                let cache_value = CacheValue::new(*value, expire, stale);
                let _ = backend
                    .set::<SimpleResponse>(cache_key, &cache_value, &mut ctx)
                    .await;
            }
            CacheState::Expired(value) => {
                // Note: With moka backend, expired entries are immediately evicted.
                // See comment in prepopulate_cache for details.
                let expire = Some(Utc::now() - chrono::Duration::hours(1));
                let stale = Some(Utc::now() - chrono::Duration::minutes(30));
                let cache_value = CacheValue::new(*value, expire, stale);
                let _ = backend
                    .set::<SimpleResponse>(cache_key, &cache_value, &mut ctx)
                    .await;
            }
        }
    }

    pub async fn cache_contains_value(&self, expected: u32) -> bool {
        let cache_key = fixed_cache_key();
        let mut ctx = CacheContext::default().boxed();
        let result = self
            .backend
            .get::<SimpleResponse>(&cache_key, &mut ctx)
            .await;
        if let Ok(Some(cached)) = result {
            let inner = cached.into_inner();
            inner == expected
        } else {
            false
        }
    }

    pub async fn cache_is_empty(&self) -> bool {
        let cache_key = fixed_cache_key();
        let mut ctx = CacheContext::default().boxed();
        self.backend
            .get::<SimpleResponse>(&cache_key, &mut ctx)
            .await
            .ok()
            .flatten()
            .is_none()
    }

    // =========================================================================
    // Composition L1/L2 inspection methods
    // =========================================================================

    /// Check if L1 contains a specific value.
    pub async fn l1_contains_value(&self, expected: u32) -> bool {
        let cache_key = fixed_cache_key();
        let mut ctx = CacheContext::default().boxed();
        if let Ok(Some(cached)) = self
            .l1_backend
            .get::<SimpleResponse>(&cache_key, &mut ctx)
            .await
        {
            cached.into_inner() == expected
        } else {
            false
        }
    }

    /// Check if L1 cache is empty.
    pub async fn l1_is_empty(&self) -> bool {
        let cache_key = fixed_cache_key();
        let mut ctx = CacheContext::default().boxed();
        self.l1_backend
            .get::<SimpleResponse>(&cache_key, &mut ctx)
            .await
            .ok()
            .flatten()
            .is_none()
    }

    /// Check if L2 contains a specific value.
    pub async fn l2_contains_value(&self, expected: u32) -> bool {
        let cache_key = fixed_cache_key();
        let mut ctx = CacheContext::default().boxed();
        if let Ok(Some(cached)) = self
            .l2_backend
            .get::<SimpleResponse>(&cache_key, &mut ctx)
            .await
        {
            cached.into_inner() == expected
        } else {
            false
        }
    }

    /// Check if L2 cache is empty.
    pub async fn l2_is_empty(&self) -> bool {
        let cache_key = fixed_cache_key();
        let mut ctx = CacheContext::default().boxed();
        self.l2_backend
            .get::<SimpleResponse>(&cache_key, &mut ctx)
            .await
            .ok()
            .flatten()
            .is_none()
    }
}

impl Default for FsmWorld {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for FsmWorld {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FsmWorld")
            .field("id", &self.id)
            .field("config", &self.config)
            .field("cache_state", &self.cache_state)
            .field("upstream_delay_ms", &self.upstream_delay_ms)
            .field("request_delay_ms", &self.request_delay_ms)
            .field("results", &self.results)
            .field("composition", &self.composition)
            .field("selective_configs", &self.selective_configs)
            .finish_non_exhaustive()
    }
}
