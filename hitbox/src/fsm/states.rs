//! FSM state types and resolved state structs.
//!
//! Each state struct represents resolved async data and has a `.transition()` method
//! that returns the appropriate transition enum. The transition enum then has
//! `.into_state()` to convert to the outer `State` enum.
//!
//! Flow: poll future → create state struct → `.transition()` → `.into_state()`

use std::collections::HashMap;
use std::fmt::{self, Debug};
use std::future::ready;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Instant;

use chrono::{DateTime, Utc};
use futures::future::{BoxFuture, join};
use futures::ready;
use hitbox_backend::BackendError;
use hitbox_core::tag::{CacheTag, CacheTags};
use hitbox_core::{
    BoxContext, CacheContext, CachePolicy, CacheValue, Cacheable, CacheablePolicyData,
    EntityPolicyConfig, NonCacheableReason, NonCacheableRequest, Predicate, ReadMode,
    RequestCachePolicy, ResponseCachePolicy, ResponseSource, Upstream, finalize_context,
};
use pin_project::pin_project;
use tracing::{Instrument, Level, Span, debug, field, instrument::Instrumented, span, warn};

use crate::backend::CacheBackend;
use crate::concurrency::{Awaited, ConcurrencyDecision, ConcurrencyManager, ConcurrencyPermit};
use crate::fsm::transitions::{
    AwaitResponseTransition, CheckRequestCachePolicyTransition, CheckResponseCachePolicyTransition,
    ConvertResponseTransition, HandleStaleTransition, InitialTransition, PollCacheTransition,
    PollUpstreamTransition, UpdateCacheTransition,
};
use crate::policy::{EnabledCacheConfig, PolicyConfig, StalePolicy};
use crate::{CacheKey, CacheState, CacheStatus, CacheableRequest, CacheableResponse, Extractor};
use hitbox_core::tag::TagExtractor;

// =============================================================================
// Helper Types
// =============================================================================

/// Wrapper for `Option<&CacheKey>` that implements `Display` without allocation.
struct OptionalKey<'a>(Option<&'a CacheKey>);

impl fmt::Display for OptionalKey<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Some(key) => fmt::Display::fmt(key, f),
            None => Ok(()),
        }
    }
}

// =============================================================================
// Type Aliases
// =============================================================================

pub type CacheResult<T> = Result<Option<CacheValue<T>>, BackendError>;
/// Future that polls the cache and returns (result, context).
pub type PollCacheFuture<T> = BoxFuture<'static, (CacheResult<T>, BoxContext)>;
/// Future that updates the cache and returns (backend_result, response, context).
pub type UpdateCacheFuture<T> = BoxFuture<'static, (Result<(), BackendError>, T, BoxContext)>;
pub type AwaitResponseFuture<T> = BoxFuture<'static, Awaited<T>>;
/// Permit of a request that leads the upstream call, if the policy limits concurrency.
pub type Permit<T> = Option<Box<dyn ConcurrencyPermit<T>>>;
/// Future that checks request cache policy and extracts request tags
pub type RequestCachePolicyFuture<'a, T> = BoxFuture<'a, (RequestCachePolicy<T>, Vec<CacheTag>)>;

/// Result of querying tag invalidation timestamps from the backend.
pub type TagInvalidationResult = Result<HashMap<CacheTag, DateTime<Utc>>, BackendError>;

// =============================================================================
// PollCacheWithTagsFuture - parallel cache + tag fetch
// =============================================================================

/// What a request found for its key, and whether its tags are still valid.
pub struct CacheLookup<T> {
    pub result: CacheResult<T>,
    /// The invalidation times of the request tags and of the tags of the entry.
    pub tag_invalidation: Option<TagInvalidationResult>,
    /// The tags of the request, for the next lookup.
    pub request_tags: Vec<CacheTag>,
    pub ctx: BoxContext,
}

/// Future that polls the cache read together with tag-invalidation checks.
///
/// Request-side tag invalidation (tags known before the read) runs
/// concurrently with the cache read. Response-side tag invalidation is
/// *lazy*: only after a cache hit, and only if the stored entry carries
/// response tags, a second `invalidated()` query runs for them — its
/// timestamps are merged into the same map the FSM scans. Both sides are
/// skipped entirely when `tag_invalidation_enabled` is false (no
/// `invalidated()` round-trips at all).
///
/// On a cache miss the response-tag query is never issued (nothing to
/// check); a request-tag query already in flight still resolves.
pub struct PollCacheWithTagsFuture<T> {
    inner: BoxFuture<'static, CacheLookup<T>>,
}

impl<T> PollCacheWithTagsFuture<T>
where
    T: Send + 'static,
{
    /// Build the combined cache-read + tag-invalidation future.
    ///
    /// `tag_invalidation_enabled` gates both sides: when false, no tag
    /// queries are issued and the cache read is returned as-is.
    pub fn build<Res, B>(
        backend: Arc<B>,
        cache_key: CacheKey,
        mut ctx: BoxContext,
        request_tags: Vec<CacheTag>,
        tag_invalidation_enabled: bool,
    ) -> Self
    where
        Res: CacheableResponse<Cached = T> + Send + 'static,
        B: CacheBackend + Send + Sync + 'static,
        // `Cacheable` on `T` itself (not just `Res::Cached`) keeps the
        // `Cached = T` binding well-formed when `rkyv_format` adds bounds.
        T: Cacheable,
    {
        let inner = Box::pin(async move {
            let read = backend.get::<Res>(&cache_key, &mut ctx);
            let (result, tag_invalidation) =
                with_tags(read, &*backend, &request_tags, tag_invalidation_enabled).await;
            CacheLookup {
                result,
                tag_invalidation,
                request_tags,
                ctx,
            }
        });
        Self { inner }
    }

    /// Checks the tags of a response that another request stores now, as
    /// [`build`](Self::build) does for an entry that the cache has.
    pub fn in_flight<B>(
        backend: Arc<B>,
        cache_value: CacheValue<T>,
        mut ctx: BoxContext,
        request_tags: Vec<CacheTag>,
        tag_invalidation_enabled: bool,
    ) -> Self
    where
        B: CacheBackend + Send + Sync + 'static,
    {
        // No backend has it yet
        ctx.set_source(ResponseSource::Upstream);
        let inner = Box::pin(async move {
            let read = ready(Ok(Some(cache_value)));
            let (result, tag_invalidation) =
                with_tags(read, &*backend, &request_tags, tag_invalidation_enabled).await;
            CacheLookup {
                result,
                tag_invalidation,
                request_tags,
                ctx,
            }
        });
        Self { inner }
    }
}

impl<T> Future for PollCacheWithTagsFuture<T> {
    type Output = CacheLookup<T>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        self.get_mut().inner.as_mut().poll(cx)
    }
}

/// Runs `read`, and asks the backend when the tags of the request and of the entry
/// were invalidated.
async fn with_tags<T, B>(
    read: impl Future<Output = CacheResult<T>>,
    backend: &B,
    request_tags: &[CacheTag],
    enabled: bool,
) -> (CacheResult<T>, Option<TagInvalidationResult>)
where
    B: CacheBackend,
{
    if !enabled {
        return (read.await, None);
    }
    // Cache read + (optional) request-tag query, concurrently.
    let (result, request) = if request_tags.is_empty() {
        (read.await, None)
    } else {
        let (result, request) = join(read, backend.invalidated(request_tags)).await;
        (result, Some(request))
    };
    // Lazy response-tag check: only on a hit, and only if the entry
    // actually carries response tags.
    let response_tags = match &result {
        Ok(Some(cache_value)) => cache_value.tags().and_then(|tags| tags.response.clone()),
        _ => None,
    };
    let tag_invalidation = match response_tags {
        Some(tags) if !tags.is_empty() => {
            let response = backend.invalidated(&tags).await;
            Some(merge_tag_results(request, response))
        }
        _ => request,
    };
    (result, tag_invalidation)
}

/// Merge request-side and response-side tag-invalidation results.
///
/// Any backend error propagates — the FSM treats an errored invalidation
/// check as a forced miss. Otherwise the timestamp maps are unioned,
/// keeping the latest timestamp per tag.
fn merge_tag_results(
    request: Option<TagInvalidationResult>,
    response: TagInvalidationResult,
) -> TagInvalidationResult {
    let mut map = match request {
        None => HashMap::new(),
        Some(Ok(m)) => m,
        Some(Err(e)) => return Err(e),
    };
    match response {
        Ok(resp_map) => {
            for (tag, ts) in resp_map {
                map.entry(tag)
                    .and_modify(|e| {
                        if ts > *e {
                            *e = ts;
                        }
                    })
                    .or_insert(ts);
            }
            Ok(map)
        }
        Err(e) => Err(e),
    }
}

/// Whether any tag invalidation time expires an entry created at `created`.
///
/// Compared at millisecond granularity with `>=`. Backends may store either
/// timestamp truncated to milliseconds (the default tag encoding does, and
/// Redis stores entry creation times that way), and truncation must never let
/// an invalidation issued at or after creation look older than the entry.
/// Truncating both sides preserves that ordering; the cost is that an
/// invalidation issued earlier within the same millisecond as the creation
/// also expires the entry, causing one extra miss.
fn expired_by_tags(
    created: DateTime<Utc>,
    invalidated_at: impl IntoIterator<Item = DateTime<Utc>>,
) -> bool {
    let created = created.timestamp_millis();
    invalidated_at
        .into_iter()
        .any(|ts| ts.timestamp_millis() >= created)
}

#[cfg(test)]
#[allow(clippy::items_after_test_module)]
mod tag_expiry_tests {
    use super::*;

    fn at(rfc3339: &str) -> DateTime<Utc> {
        rfc3339.parse().unwrap()
    }

    #[test]
    fn truncated_invalidation_in_same_millisecond_expires_entry() {
        // Default tag encoding truncates to ms; the entry keeps nanoseconds.
        let created = at("2026-10-12T18:50:22.960601955Z");
        let invalidated = at("2026-10-12T18:50:22.960Z");
        assert!(expired_by_tags(created, [invalidated]));
    }

    #[test]
    fn equal_millisecond_timestamps_expire_entry() {
        // Redis stores both timestamps in ms, so they can compare equal.
        let ts = at("2026-10-12T18:50:22.960Z");
        assert!(expired_by_tags(ts, [ts]));
    }

    #[test]
    fn later_invalidation_expires_entry() {
        let created = at("2026-10-12T18:50:22.960Z");
        assert!(expired_by_tags(created, [at("2026-10-12T18:50:22.961Z")]));
    }

    #[test]
    fn invalidation_in_an_earlier_millisecond_keeps_entry() {
        let created = at("2026-10-12T18:50:22.960601955Z");
        assert!(!expired_by_tags(
            created,
            [at("2026-10-12T18:50:22.959999999Z")]
        ));
    }

    #[test]
    fn no_invalidations_keep_entry() {
        let created = at("2026-10-12T18:50:22.960Z");
        assert!(!expired_by_tags(created, []));
    }
}

// =============================================================================
// ConvertResponseFuture - Zero-cost wrapper using GAT
// =============================================================================

/// Future that converts cached value to response using the GAT `FromCachedFuture`.
///
/// This wrapper avoids boxing by directly using the response type's `FromCachedFuture`.
/// For types where `FromCachedFuture = Ready<Self>` (like `CacheableHttpResponse`),
/// this provides zero-cost cache hits with no allocation.
#[pin_project]
pub struct ConvertResponseFuture<Res: CacheableResponse> {
    #[pin]
    inner: Res::FromCachedFuture,
    ctx: Option<BoxContext>,
}

impl<Res: CacheableResponse> ConvertResponseFuture<Res> {
    /// Create a new ConvertResponseFuture from a cached value and context.
    pub fn new(cached: Res::Cached, ctx: BoxContext) -> Self {
        Self {
            inner: Res::from_cached(cached),
            ctx: Some(ctx),
        }
    }
}

impl<Res: CacheableResponse> std::future::Future for ConvertResponseFuture<Res> {
    type Output = (Res, BoxContext);

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.project();
        let response = ready!(this.inner.poll(cx));
        Poll::Ready((response, this.ctx.take().expect("polled after completion")))
    }
}

// =============================================================================
// State Enum
// =============================================================================

#[allow(missing_docs)]
#[pin_project(project = StateProj)]
pub enum State<'req, Res, Req, U, ReqP, E, ReqTE>
where
    Res: CacheableResponse,
    Req: CacheableRequest + 'req,
    U: Upstream<Req, Response = Res> + 'req,
    ReqP: Predicate<Subject = Req>,
    E: Extractor<Subject = Req>,
    ReqTE: TagExtractor<Subject = Req>,
{
    /// Initial state - all data needed for the first transition
    Initial(Option<Initial<Req, ReqP, E, U, ReqTE>>),
    /// Checking if request should be cached (also extracts request tags)
    CheckRequestCachePolicy {
        #[pin]
        cache_policy_future: RequestCachePolicyFuture<'req, Req>,
        state: Option<CheckRequestCachePolicy<U>>,
    },
    /// Polling the cache backend and tag invalidation in parallel
    PollCache {
        #[pin]
        poll_cache: PollCacheWithTagsFuture<Res::Cached>,
        state: Option<PollCache<Req, U>>,
    },
    /// Converting cached value to response (cache hit, no refill needed)
    ConvertResponse {
        #[pin]
        response_future: ConvertResponseFuture<Res>,
        state: Option<ConvertResponse>,
    },
    /// Handling stale cache hit - convert to response then apply stale policy
    HandleStale {
        #[pin]
        response_future: ConvertResponseFuture<Res>,
        state: Option<HandleStale<Req, U>>,
    },
    /// Awaiting response from another concurrent request
    AwaitResponse {
        #[pin]
        await_response_future: AwaitResponseFuture<Res>,
        state: Option<AwaitResponse<Req, U>>,
    },
    /// Polling upstream service
    PollUpstream {
        #[pin]
        upstream_future: Instrumented<U::Future>,
        state: Option<PollUpstream<Res::Cached>>,
    },
    /// Checking if response should be cached
    CheckResponseCachePolicy {
        #[pin]
        cache_policy: BoxFuture<'static, (ResponseCachePolicy<Res>, Option<Vec<CacheTag>>)>,
        state: Option<CheckResponseCachePolicy<Res::Cached>>,
    },
    /// Updating cache with response - context is captured in the future
    UpdateCache {
        #[pin]
        update_cache_future: UpdateCacheFuture<Res>,
        state: Option<UpdateCache>,
    },
    /// Final state with response
    Response(Option<Response<Res>>),
}

impl<Res, Req, U, ReqP, E, ReqTE> Debug for State<'_, Res, Req, U, ReqP, E, ReqTE>
where
    Res: CacheableResponse,
    Req: CacheableRequest,
    U: Upstream<Req, Response = Res>,
    ReqP: Predicate<Subject = Req>,
    E: Extractor<Subject = Req>,
    ReqTE: TagExtractor<Subject = Req>,
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            State::Initial(_) => f.write_str("State::Initial"),
            State::CheckRequestCachePolicy { .. } => f.write_str("State::CheckRequestCachePolicy"),
            State::PollCache { .. } => f.write_str("State::PollCache"),
            State::ConvertResponse { .. } => f.write_str("State::ConvertResponse"),
            State::HandleStale { .. } => f.write_str("State::HandleStale"),
            State::AwaitResponse { .. } => f.write_str("State::AwaitResponse"),
            State::CheckResponseCachePolicy { .. } => {
                f.write_str("State::CheckResponseCachePolicy")
            }
            State::PollUpstream { .. } => f.write_str("State::PollUpstream"),
            State::UpdateCache { .. } => f.write_str("State::UpdateCache"),
            State::Response(_) => f.write_str("State::Response"),
        }
    }
}

// =============================================================================
// Initial
// =============================================================================

/// Data gathered from Initial state (synchronous).
pub struct Initial<Req, ReqP, E, U, ReqTE> {
    pub request: Req,
    pub predicates: ReqP,
    pub extractors: E,
    pub tag_extractor: ReqTE,
    pub ctx: BoxContext,
    pub upstream: U,
    /// Tracing span for this state.
    pub span: Span,
}

impl<Req, ReqP, E, U, ReqTE> Initial<Req, ReqP, E, U, ReqTE> {
    /// Create a new Initial state with its tracing span.
    pub fn new(
        request: Req,
        predicates: ReqP,
        extractors: E,
        tag_extractor: ReqTE,
        ctx: BoxContext,
        upstream: U,
        parent: &Span,
    ) -> Self {
        Self {
            request,
            predicates,
            extractors,
            tag_extractor,
            ctx,
            upstream,
            span: span!(parent: parent, Level::TRACE, "fsm.Initial"),
        }
    }
}

impl<Req, ReqP, E, U, ReqTE> Initial<Req, ReqP, E, U, ReqTE>
where
    Req: CacheableRequest + Send,
    ReqP: Predicate<Subject = Req> + Send + Sync,
    E: Extractor<Subject = Req> + Send + Sync,
    U: Upstream<Req>,
    ReqTE: TagExtractor<Subject = Req> + Send + Sync,
{
    /// Transition from Initial state.
    ///
    /// Based on policy configuration:
    /// - Enabled: create CheckRequestCachePolicy future (runs cache_policy + tag extraction)
    /// - Disabled: call upstream directly
    pub fn transition<'req>(self, policy: &PolicyConfig) -> InitialTransition<'req, Req, U>
    where
        Req: 'req,
        ReqP: 'req,
        E: 'req,
        U: 'req,
        ReqTE: 'req,
    {
        match policy {
            PolicyConfig::Enabled(_) => {
                let request = self.request;
                let predicates = self.predicates;
                let extractors = self.extractors;
                // `None` skips request-tag extraction entirely (no extractor
                // future is constructed) when invalidation is disabled.
                let tag_extractor = policy
                    .tag_invalidation_enabled()
                    .then_some(self.tag_extractor);
                // Box the GAT future directly rather than awaiting it inside an
                // async block: proving such a block `Send` makes rustc 1.91
                // (the MSRV) require `'static` request types.
                let cache_policy_future: RequestCachePolicyFuture<'req, Req> = Box::pin(
                    request.cache_policy::<'req, _, _, _>(predicates, extractors, tag_extractor),
                );
                InitialTransition::CheckRequestCachePolicy {
                    cache_policy_future,
                    ctx: self.ctx,
                    upstream: self.upstream,
                }
            }
            PolicyConfig::Disabled => {
                let upstream_future = self.upstream.call(self.request);
                InitialTransition::PollUpstream {
                    upstream_future,
                    ctx: self.ctx,
                }
            }
        }
    }
}

impl<Req, ReqP, E, U, ReqTE> std::fmt::Debug for Initial<Req, ReqP, E, U, ReqTE> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Initial").finish_non_exhaustive()
    }
}

// =============================================================================
// Response
// =============================================================================

/// Terminal state with final response.
pub struct Response<Res> {
    pub response: Res,
    pub ctx: BoxContext,
    /// Tracing span for this state (created on entry, entered on each poll).
    pub span: Span,
}

impl<Res> Response<Res> {
    /// Create a new Response state with its tracing span.
    ///
    /// The `status` and `source` fields will be recorded when the response is finalized.
    pub fn new(response: Res, ctx: BoxContext, parent: &Span) -> Self {
        Self {
            response,
            ctx,
            span: span!(
                parent: parent,
                Level::TRACE,
                "fsm.Response",
                cache.status = field::Empty,
                cache.source = field::Empty
            ),
        }
    }
}

impl<Res> std::fmt::Debug for Response<Res> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Response").finish_non_exhaustive()
    }
}

// =============================================================================
// PollUpstream
// =============================================================================

/// Data for PollUpstream state (non-pinned part).
///
/// The upstream future is stored separately in the State enum to allow pinning.
/// When the future completes, this data is taken and passed to transition().
pub struct PollUpstream<T> {
    pub permit: Permit<T>,
    pub ctx: BoxContext,
    pub cache_key: Option<CacheKey>,
    /// Start time for measuring upstream call duration.
    pub upstream_start: Instant,
    /// Wall-clock time the upstream call started; becomes the cached entry's
    /// creation time (see [`PollUpstream::transition`]).
    pub upstream_started_at: DateTime<Utc>,
    /// Tracing span for this state (created on entry, entered on each poll).
    pub span: Span,
}

impl<T> PollUpstream<T> {
    /// Create a new PollUpstream state with its tracing span, instrumenting the provided future.
    ///
    /// Returns both the state and the instrumented future, since the future needs to be
    /// instrumented with the same span that's stored in the state.
    pub fn with_future<F: Sized>(
        permit: Permit<T>,
        ctx: BoxContext,
        cache_key: Option<CacheKey>,
        future: F,
        parent: &Span,
    ) -> (Self, Instrumented<F>) {
        let has_permit = permit.is_some();
        let span = span!(
            parent: parent,
            Level::TRACE,
            "fsm.PollUpstream",
            cache.key = %OptionalKey(cache_key.as_ref()),
            concurrency.permit = has_permit
        );
        (
            Self {
                permit,
                ctx,
                cache_key,
                upstream_start: Instant::now(),
                upstream_started_at: Utc::now(),
                span: span.clone(),
            },
            future.instrument(span),
        )
    }

    /// Transition from PollUpstream state after future completes.
    ///
    /// This merges the old PollUpstream → UpstreamPolled → next state transitions
    /// into a single step, since UpstreamPolled was a synchronous state.
    ///
    /// `response_tag_extractor` is passed into `cache_policy` so tags are
    /// extracted on `Res::Subject` (the same value the predicate checks).
    /// All `CacheFuture` constructors materialize a concrete extractor
    /// (defaulting to [`NeutralTagExtractor`] when none is configured), so
    /// this is always present.
    ///
    /// A cacheable value is stamped with the time the upstream call
    /// *started*, not when its response was processed. Otherwise a tag
    /// invalidated while the upstream was still reading the old data would
    /// predate the entry and never expire it.
    pub fn transition<Res, ResP, ErrP, ResTE>(
        self,
        upstream_result: Res,
        predicates: ResP,
        error_predicates: ErrP,
        response_tag_extractor: ResTE,
        policy: &PolicyConfig,
    ) -> PollUpstreamTransition<Res>
    where
        Res: CacheableResponse<Cached = T> + Send + 'static,
        ResP: Predicate<Subject = Res::Subject> + Send + Sync + 'static,
        ErrP: Predicate<Subject = Res::Subject> + Send + Sync + 'static,
        ResTE: TagExtractor<Subject = Res::Subject> + Send + Sync + 'static,
    {
        // Record upstream duration metric
        crate::metrics::record_upstream_duration(self.upstream_start.elapsed());

        match self.cache_key {
            Some(cache_key) => {
                let entity_config = match policy {
                    PolicyConfig::Enabled(config) => EntityPolicyConfig {
                        ttl: config.ttl,
                        stale_ttl: config.stale,
                    },
                    PolicyConfig::Disabled => EntityPolicyConfig::default(),
                };
                // `None` skips response-tag extraction entirely (no extractor
                // future is constructed) when invalidation is disabled.
                let response_tag_extractor = policy
                    .tag_invalidation_enabled()
                    .then_some(response_tag_extractor);
                let upstream_started_at = self.upstream_started_at;
                PollUpstreamTransition::CheckResponseCachePolicy {
                    cache_policy_future: Box::pin(async move {
                        let (policy, tags) = upstream_result
                            .cache_policy(
                                predicates,
                                error_predicates,
                                response_tag_extractor,
                                &entity_config,
                            )
                            .await;
                        let policy = match policy {
                            ResponseCachePolicy::Cacheable(value) => {
                                ResponseCachePolicy::Cacheable(
                                    value.with_creation_time(upstream_started_at),
                                )
                            }
                            not_stored => not_stored,
                        };
                        (policy, Some(tags))
                    }),
                    permit: self.permit,
                    ctx: self.ctx,
                    cache_key,
                }
            }
            None => PollUpstreamTransition::Response(Response {
                response: upstream_result,
                ctx: self.ctx,
                span: Span::none(),
            }),
        }
    }
}

impl<T> std::fmt::Debug for PollUpstream<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PollUpstream")
            .field("has_permit", &self.permit.is_some())
            .field("cache_key", &self.cache_key)
            .finish_non_exhaustive()
    }
}

// =============================================================================
// CheckResponseCachePolicy
// =============================================================================

/// Data for CheckResponseCachePolicy state (non-pinned part).
///
/// The cache policy future is stored separately in the State enum to allow pinning.
/// When the future completes, this data is taken and passed to transition().
pub struct CheckResponseCachePolicy<T> {
    pub permit: Permit<T>,
    pub ctx: BoxContext,
    pub cache_key: CacheKey,
    /// Tracing span for this state (created on entry, entered on each poll).
    pub span: Span,
}

impl<T> CheckResponseCachePolicy<T> {
    /// Create a new CheckResponseCachePolicy state with its tracing span.
    ///
    /// The `cacheable` field will be recorded after the policy check completes.
    pub fn new(permit: Permit<T>, ctx: BoxContext, cache_key: CacheKey, parent: &Span) -> Self {
        let has_permit = permit.is_some();
        Self {
            permit,
            ctx,
            cache_key: cache_key.clone(),
            span: span!(
                parent: parent,
                Level::TRACE,
                "fsm.CheckResponseCachePolicy",
                cache.key = %cache_key,
                concurrency.permit = has_permit,
                cache.cacheable = field::Empty,
                upstream.error = field::Empty
            ),
        }
    }

    /// Transition from CheckResponseCachePolicy state after future completes.
    ///
    /// `response_tags` carries tags extracted from the upstream response by
    /// the response tag extractor (if configured). When `Some`, the tags are
    /// attached to the `CacheValue` before write so they can be checked for
    /// invalidation on future reads.
    ///
    /// An upstream error is served and not written, as a non-cacheable response
    /// is: an entry that the key already has stays as it is.
    pub fn transition<Res, B>(
        self,
        policy: ResponseCachePolicy<Res>,
        response_tags: Option<Vec<CacheTag>>,
        backend: Arc<B>,
    ) -> CheckResponseCachePolicyTransition<Res>
    where
        Res: CacheableResponse<Cached = T> + Send + 'static,
        T: Cacheable + Send + 'static,
        B: CacheBackend + Send + Sync + 'static,
    {
        // Record cacheable decision to span
        self.span.record(
            "cache.cacheable",
            matches!(&policy, ResponseCachePolicy::Cacheable(_)),
        );

        match policy {
            ResponseCachePolicy::Cacheable(cache_value) => {
                let cache_key = self.cache_key;
                let mut ctx = self.ctx;
                // Attach response tags, if any were extracted, before the response is
                // shared and written.
                let cache_value = match response_tags {
                    Some(response_tags) => {
                        cache_value.with_tags(CacheTags::response_only(response_tags))
                    }
                    None => cache_value,
                };
                let mut permit = self.permit;
                if let Some(permit) = &mut permit {
                    permit.resolve(&cache_value);
                }
                let update_cache_future = Box::pin(async move {
                    let update_cache_result =
                        backend.set::<Res>(&cache_key, &cache_value, &mut ctx).await;
                    // Until now a new request got the response from the permit
                    drop(permit);
                    let upstream_result = Res::from_cached(cache_value.into_inner()).await;
                    (update_cache_result, upstream_result, ctx)
                });
                CheckResponseCachePolicyTransition::UpdateCache {
                    update_cache_future,
                }
            }
            ResponseCachePolicy::NonCacheable(response) => {
                if let Some(permit) = self.permit {
                    permit.close();
                }
                CheckResponseCachePolicyTransition::Response(Response {
                    response,
                    ctx: self.ctx,
                    span: Span::none(),
                })
            }
            ResponseCachePolicy::Error(response) => {
                self.span.record("upstream.error", true);
                debug!(
                    parent: &self.span,
                    cache.key = %self.cache_key,
                    "Upstream error, the response is not stored"
                );
                if let Some(permit) = self.permit {
                    permit.close();
                }
                CheckResponseCachePolicyTransition::Response(Response {
                    response,
                    ctx: self.ctx,
                    span: Span::none(),
                })
            }
        }
    }
}

impl<T> std::fmt::Debug for CheckResponseCachePolicy<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CheckResponseCachePolicy")
            .field("has_permit", &self.permit.is_some())
            .field("cache_key", &self.cache_key)
            .finish_non_exhaustive()
    }
}

// =============================================================================
// CheckRequestCachePolicy
// =============================================================================

/// Data for CheckRequestCachePolicy state (non-pinned part).
///
/// The cache policy future is stored separately in the State enum to allow pinning.
/// When the future completes, this data is taken and passed to transition().
pub struct CheckRequestCachePolicy<U> {
    pub ctx: BoxContext,
    pub upstream: U,
    /// Tracing span for this state (created on entry, entered on each poll).
    pub span: Span,
}

impl<U> CheckRequestCachePolicy<U> {
    /// Create a new CheckRequestCachePolicy state with its tracing span.
    ///
    /// The `cacheable` field will be recorded after the policy check completes.
    pub fn new(ctx: BoxContext, upstream: U, parent: &Span) -> Self {
        Self {
            ctx,
            upstream,
            span: span!(parent: parent, Level::TRACE, "fsm.CheckRequestCachePolicy", cache.cacheable = field::Empty, cache.predicate_failed = field::Empty, cache.key_rejected = field::Empty, cache.tag_rejected = field::Empty),
        }
    }

    /// Transition from CheckRequestCachePolicy state after future completes.
    ///
    /// `tag_invalidation_enabled` gates the read-time invalidation queries
    /// (request-tag prefetch and the lazy response-tag check). When false,
    /// the cache read is returned without any `invalidated()` round-trips.
    pub fn transition<Req, Res, B>(
        self,
        policy: RequestCachePolicy<Req>,
        request_tags: Vec<CacheTag>,
        backend: Arc<B>,
        tag_invalidation_enabled: bool,
        cache_key_storage: &mut Option<CacheKey>,
    ) -> CheckRequestCachePolicyTransition<Req, Res, U>
    where
        Req: CacheableRequest,
        Res: CacheableResponse,
        Res::Cached: Cacheable + Send,
        U: Upstream<Req, Response = Res>,
        B: CacheBackend + Send + Sync + 'static,
    {
        // Record cacheable decision to span
        self.span.record(
            "cache.cacheable",
            matches!(&policy, CachePolicy::Cacheable(_)),
        );
        match policy {
            CachePolicy::Cacheable(CacheablePolicyData { key, request }) => {
                debug!(?key, "FSM looking up cache key");
                let _ = cache_key_storage.insert(key.clone());
                let poll_cache = PollCacheWithTagsFuture::build::<Res, B>(
                    backend,
                    key.clone(),
                    self.ctx,
                    request_tags,
                    tag_invalidation_enabled,
                );
                CheckRequestCachePolicyTransition::PollCache {
                    poll_cache,
                    request,
                    cache_key: key,
                    upstream: self.upstream,
                }
            }
            CachePolicy::NonCacheable(NonCacheableRequest {
                request, reason, ..
            }) => {
                record_rejection(&self.span, &reason);
                let upstream_future = self.upstream.call(request);
                CheckRequestCachePolicyTransition::PollUpstream {
                    upstream_future,
                    ctx: self.ctx,
                }
            }
        }
    }
}

/// Makes a failed request predicate, a rejected cache key or rejected request tags
/// visible: a span field (`cache.predicate_failed`, `cache.key_rejected` or
/// `cache.tag_rejected`), a debug event and a metric. A declined request is not
/// reported.
///
/// Such a request goes to the upstream on each call, which looks like a permanent
/// miss without this record. The event is at the debug level because a client can
/// cause a rejection with each request, and a warning would fill the log.
pub(crate) fn record_rejection(span: &Span, reason: &NonCacheableReason) {
    let (source, reason, field) = match reason {
        NonCacheableReason::PredicateFailed(failure) => {
            crate::metrics::record_predicate_failed(failure);
            (
                failure.source(),
                failure.message(),
                "cache.predicate_failed",
            )
        }
        NonCacheableReason::KeyRejected(rejection) => {
            crate::metrics::record_key_rejected(rejection);
            (
                rejection.source(),
                rejection.message(),
                "cache.key_rejected",
            )
        }
        NonCacheableReason::TagRejected(rejection) => {
            crate::metrics::record_tag_rejected(rejection);
            (
                rejection.source(),
                rejection.message(),
                "cache.tag_rejected",
            )
        }
        _ => return,
    };
    span.record(field, source);
    // The state spans are at the trace level. A disabled span as the explicit parent
    // makes a root event, which has no request span around it, so the event names
    // the state span only when that span is enabled
    if span.is_disabled() {
        debug!(
            source,
            reason,
            rejected = field,
            "Predicate failed or cache key or tags rejected, the request is not cached"
        );
    } else {
        debug!(
            parent: span,
            source,
            reason,
            rejected = field,
            "Predicate failed or cache key or tags rejected, the request is not cached"
        );
    }
}

impl<U> std::fmt::Debug for CheckRequestCachePolicy<U> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CheckRequestCachePolicy")
            .finish_non_exhaustive()
    }
}

// =============================================================================
// PollCache
// =============================================================================

/// Data for PollCache state (non-pinned part).
///
/// The poll cache future is stored separately in the State enum to allow pinning.
/// When the future completes, this data is taken and passed to transition().
pub struct PollCache<Req, U> {
    pub request: Req,
    pub cache_key: CacheKey,
    pub upstream: U,
    /// Tracing span for this state (created on entry, entered on each poll).
    pub span: Span,
}

/// Drops the request of a layered backend to refill its upper layers.
///
/// The request belongs to the entry that the backend has read. When that entry is not
/// served as it is, the response of the upstream is a new entry for every layer, so the
/// write must not be a refill.
fn without_refill(ctx: BoxContext) -> BoxContext {
    if ctx.read_mode() == ReadMode::Direct {
        return ctx;
    }
    CacheContext {
        read_mode: ReadMode::Direct,
        ..finalize_context(ctx)
    }
    .boxed()
}

impl<Req, U> PollCache<Req, U> {
    /// Create a new PollCache state with its tracing span.
    pub fn new(request: Req, cache_key: CacheKey, upstream: U, parent: &Span) -> Self {
        Self {
            request,
            cache_key: cache_key.clone(),
            upstream,
            span: span!(parent: parent, Level::TRACE, "fsm.PollCache", cache.key = %cache_key, concurrency.decision = field::Empty),
        }
    }

    /// Transition from PollCache state after future completes.
    ///
    /// An entry whose tags were invalidated after its `created` timestamp is treated as
    /// expired, and so is a stale one with [`StalePolicy::Revalidate`]. Without an entry
    /// that the request can use, the concurrency manager says how the request gets a
    /// response: it calls the upstream, waits for a request that does, or uses a response
    /// that another request stores now. Such a response is polled like an entry, so the
    /// same rules apply to it.
    pub fn transition<Res, B, C>(
        self,
        lookup: CacheLookup<Res::Cached>,
        backend: Arc<B>,
        policy: &PolicyConfig,
        concurrency_manager: &C,
    ) -> PollCacheTransition<Res, Req, U>
    where
        Res: CacheableResponse + Send + 'static,
        Res::Cached: Cacheable + Send,
        B: CacheBackend + Send + Sync + 'static,
        U: Upstream<Req, Response = Res>,
        C: ConcurrencyManager<Res>,
    {
        let CacheLookup {
            result,
            tag_invalidation,
            request_tags,
            mut ctx,
        } = lookup;
        let cached = result
            .inspect_err(|err| warn!("Cache error: {err:?}"))
            .unwrap_or_default();

        // The creation time of an entry that this request cannot use
        let mut refused = None;
        if let Some(cached_value) = cached {
            let created = cached_value.created();
            // Check tag invalidation BEFORE TTL-based cache state.
            let cache_state = if invalidated_by_tags(created, tag_invalidation) {
                CacheState::Expired(cached_value)
            } else {
                match cached_value.cache_state() {
                    CacheState::Stale(value) if revalidates_stale(policy) => {
                        CacheState::Expired(value)
                    }
                    cache_state => cache_state,
                }
            };
            ctx.set_status(CacheStatus::Hit);

            match cache_state {
                CacheState::Actual(value) if ctx.read_mode() == ReadMode::Refill => {
                    let cache_key = self.cache_key;
                    let update_cache_future = Box::pin(async move {
                        let update_result = backend.set::<Res>(&cache_key, &value, &mut ctx).await;
                        let response = Res::from_cached(value.into_inner()).await;
                        (update_result, response, ctx)
                    });
                    return PollCacheTransition::UpdateCache {
                        update_cache_future,
                    };
                }
                CacheState::Actual(value) => {
                    return PollCacheTransition::ConvertResponse {
                        // Zero-cost conversion using GAT - no boxing!
                        response_future: ConvertResponseFuture::new(value.into_inner(), ctx),
                        cache_key: self.cache_key,
                    };
                }
                CacheState::Stale(value) => {
                    // A revalidation writes a new entry
                    let ctx = without_refill(ctx);
                    return PollCacheTransition::HandleStale {
                        // Zero-cost conversion using GAT - no boxing!
                        response_future: ConvertResponseFuture::new(value.into_inner(), ctx),
                        request: self.request,
                        cache_key: self.cache_key,
                        upstream: self.upstream,
                    };
                }
                CacheState::Expired(_) => {
                    ctx = without_refill(ctx);
                    ctx.set_status(CacheStatus::Miss);
                    refused = Some(created);
                }
            }
        }

        let (decision, permit) = match policy {
            PolicyConfig::Enabled(EnabledCacheConfig {
                concurrency: Some(concurrency),
                ..
            }) => match concurrency_manager.check(&self.cache_key, *concurrency, refused) {
                ConcurrencyDecision::Proceed(permit) => ("proceed", Some(permit)),
                ConcurrencyDecision::ProceedWithoutPermit => ("proceed_without_permit", None),
                ConcurrencyDecision::Hit(cache_value) => {
                    self.span.record("concurrency.decision", "hit");
                    return PollCacheTransition::PollCache {
                        poll_cache: PollCacheWithTagsFuture::in_flight(
                            backend,
                            cache_value,
                            ctx,
                            request_tags,
                            policy.tag_invalidation_enabled(),
                        ),
                        request: self.request,
                        cache_key: self.cache_key,
                        upstream: self.upstream,
                    };
                }
                ConcurrencyDecision::Await(await_response_future) => {
                    self.span.record("concurrency.decision", "await");
                    return PollCacheTransition::AwaitResponse {
                        await_response_future,
                        request: self.request,
                        ctx,
                        cache_key: self.cache_key,
                        upstream: self.upstream,
                    };
                }
            },
            PolicyConfig::Enabled(_) | PolicyConfig::Disabled => ("disabled", None),
        };
        self.span.record("concurrency.decision", decision);
        PollCacheTransition::PollUpstream {
            upstream_future: self.upstream.call(self.request),
            permit,
            ctx,
            cache_key: self.cache_key,
        }
    }
}

/// Whether a request waits for a new response when its entry is stale.
fn revalidates_stale(policy: &PolicyConfig) -> bool {
    match policy {
        PolicyConfig::Enabled(EnabledCacheConfig { policy, .. }) => {
            policy.stale == StalePolicy::Revalidate
        }
        PolicyConfig::Disabled => false,
    }
}

/// Whether the tags expire an entry created at `created`. A failed check expires it too.
fn invalidated_by_tags(
    created: DateTime<Utc>,
    tag_invalidation: Option<TagInvalidationResult>,
) -> bool {
    match tag_invalidation {
        None => false,
        Some(Ok(timestamps)) => {
            let invalidated = expired_by_tags(created, timestamps.values().copied());
            if invalidated {
                debug!(
                    "Cache entry invalidated by tag (created={}, latest_tag_ts={:?})",
                    created,
                    timestamps.values().max()
                );
            }
            invalidated
        }
        Some(Err(err)) => {
            warn!("Tag invalidation check failed: {err:?}");
            true
        }
    }
}

impl<Req, U> std::fmt::Debug for PollCache<Req, U> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PollCache")
            .field("cache_key", &self.cache_key)
            .finish_non_exhaustive()
    }
}

// =============================================================================
// ConvertResponse
// =============================================================================

/// Data for ConvertResponse state (non-pinned part).
///
/// The response future is stored separately in the State enum to allow pinning.
/// When the future completes, this data is taken and passed to transition().
pub struct ConvertResponse {
    /// Cache key for logging/tracing purposes.
    pub cache_key: CacheKey,
    /// Tracing span for this state (created on entry, entered on each poll).
    pub span: Span,
}

impl ConvertResponse {
    /// Create a new ConvertResponse state with its tracing span.
    pub fn new(cache_key: CacheKey, parent: &Span) -> Self {
        Self {
            cache_key: cache_key.clone(),
            span: span!(parent: parent, Level::TRACE, "fsm.ConvertResponse", cache.key = %cache_key),
        }
    }

    /// Transition from ConvertResponse state after future completes.
    pub fn transition<Res>(self, response: Res, ctx: BoxContext) -> ConvertResponseTransition<Res> {
        debug!(cache.key = %self.cache_key, "ConvertResponse transition");
        ConvertResponseTransition::Response(Response {
            response,
            ctx,
            span: Span::none(),
        })
    }
}

impl std::fmt::Debug for ConvertResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConvertResponse")
            .field("cache_key", &self.cache_key)
            .finish_non_exhaustive()
    }
}

// =============================================================================
// HandleStale
// =============================================================================

/// Data for HandleStale state (non-pinned part).
///
/// The response future is stored separately in the State enum to allow pinning.
/// When the future completes, this data is taken and passed to transition().
pub struct HandleStale<Req, U> {
    pub request: Req,
    pub cache_key: CacheKey,
    pub upstream: U,
    /// Tracing span for this state (created on entry, entered on each poll).
    pub span: Span,
}

impl<Req, U> HandleStale<Req, U> {
    /// Create a new HandleStale state with its tracing span.
    pub fn new(request: Req, cache_key: CacheKey, upstream: U, parent: &Span) -> Self {
        Self {
            request,
            cache_key: cache_key.clone(),
            upstream,
            span: span!(parent: parent, Level::TRACE, "fsm.HandleStale", cache.key = %cache_key, stale.policy = field::Empty),
        }
    }
}

/// Data needed for background offload revalidation.
pub struct OffloadData<Req, U> {
    pub request: Req,
    pub cache_key: CacheKey,
    pub upstream: U,
}

/// Result of HandleStale transition, including optional offload data.
pub struct HandleStaleResult<Res, Req, U> {
    pub transition: HandleStaleTransition<Res>,
    pub offload_data: Option<OffloadData<Req, U>>,
}

impl<Req, U> HandleStale<Req, U> {
    /// Transition from HandleStale state after future completes.
    ///
    /// Returns a result containing the transition and optional offload data.
    /// For `StalePolicy::OffloadRevalidate`, the caller is responsible for spawning
    /// the background revalidation using the returned `offload_data`.
    /// `StalePolicy::Revalidate` does not get here: `PollCache` takes the entry as expired.
    pub fn transition<Res>(
        self,
        response: Res,
        mut ctx: BoxContext,
        policy: &PolicyConfig,
    ) -> HandleStaleResult<Res, Req, U> {
        let stale_policy = match policy {
            PolicyConfig::Enabled(EnabledCacheConfig { policy, .. }) => policy.stale,
            PolicyConfig::Disabled => StalePolicy::Return,
        };

        match stale_policy {
            StalePolicy::OffloadRevalidate => {
                self.span.record("stale.policy", "offload");
                ctx.set_status(CacheStatus::Stale);
                HandleStaleResult {
                    transition: HandleStaleTransition::Response(Response {
                        response,
                        ctx,
                        span: Span::none(),
                    }),
                    offload_data: Some(OffloadData {
                        request: self.request,
                        cache_key: self.cache_key,
                        upstream: self.upstream,
                    }),
                }
            }
            // `StalePolicy::Return`, and a policy that this version does not know:
            // return the stale value, as the default policy does
            _ => {
                self.span.record("stale.policy", "return");
                ctx.set_status(CacheStatus::Stale);
                HandleStaleResult {
                    transition: HandleStaleTransition::Response(Response {
                        response,
                        ctx,
                        span: Span::none(),
                    }),
                    offload_data: None,
                }
            }
        }
    }
}

impl<Req, U> std::fmt::Debug for HandleStale<Req, U> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HandleStale")
            .field("cache_key", &self.cache_key)
            .finish_non_exhaustive()
    }
}

// =============================================================================
// AwaitResponse
// =============================================================================

/// Data for AwaitResponse state (non-pinned part).
///
/// The await response future is stored separately in the State enum to allow pinning.
/// When the future completes, this data is taken and passed to transition().
pub struct AwaitResponse<Req, U> {
    pub request: Req,
    pub ctx: BoxContext,
    pub cache_key: CacheKey,
    pub upstream: U,
    /// Tracing span for this state (created on entry, entered on each poll).
    pub span: Span,
}

impl<Req, U> AwaitResponse<Req, U> {
    /// Create a new AwaitResponse state with its tracing span.
    pub fn new(
        request: Req,
        ctx: BoxContext,
        cache_key: CacheKey,
        upstream: U,
        parent: &Span,
    ) -> Self {
        Self {
            request,
            ctx,
            cache_key: cache_key.clone(),
            upstream,
            span: span!(parent: parent, Level::TRACE, "fsm.AwaitResponse", cache.key = %cache_key, concurrency.decision = field::Empty),
        }
    }

    /// Transition from AwaitResponse state after future completes.
    ///
    /// Returns the response of a leading request. When the leading requests were
    /// cancelled, or have no response to share, this request calls the upstream.
    pub fn transition<Res>(self, awaited: Awaited<Res>) -> AwaitResponseTransition<Res, Req, U>
    where
        Res: CacheableResponse,
        U: Upstream<Req, Response = Res>,
    {
        let permit = match awaited {
            Awaited::Response(response) => {
                return AwaitResponseTransition::Response(Response {
                    response,
                    ctx: self.ctx,
                    span: Span::none(),
                });
            }
            Awaited::Lead(permit) => {
                debug!("The leading request was cancelled, this request takes over");
                self.span.record("concurrency.decision", "proceed");
                Some(permit)
            }
            Awaited::NotShared => {
                debug!("The leading request has no response to share, falling back to upstream");
                None
            }
        };
        AwaitResponseTransition::PollUpstream {
            upstream_future: self.upstream.call(self.request),
            permit,
            ctx: self.ctx,
            cache_key: self.cache_key,
        }
    }
}

impl<Req, U> std::fmt::Debug for AwaitResponse<Req, U> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AwaitResponse")
            .field("cache_key", &self.cache_key)
            .finish_non_exhaustive()
    }
}

// =============================================================================
// UpdateCache
// =============================================================================

/// Data for UpdateCache state (non-pinned part).
///
/// The update cache future is stored separately in the State enum to allow pinning.
/// When the future completes, this data is taken and passed to transition().
pub struct UpdateCache {
    /// Tracing span for this state (created on entry, entered on each poll).
    pub span: Span,
}

impl UpdateCache {
    /// Create a new UpdateCache state with its tracing span.
    pub fn new(parent: &Span) -> Self {
        Self {
            span: span!(parent: parent, Level::TRACE, "fsm.UpdateCache"),
        }
    }

    /// Transition from UpdateCache state after future completes.
    pub fn transition<Res>(self, response: Res, ctx: BoxContext) -> UpdateCacheTransition<Res> {
        UpdateCacheTransition::Response(Response {
            response,
            ctx,
            span: Span::none(),
        })
    }
}

impl std::fmt::Debug for UpdateCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UpdateCache").finish_non_exhaustive()
    }
}
