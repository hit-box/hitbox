//! Cache future implementation.
//!
//! [`CacheFuture`] drives the FSM through its states, yielding the final response
//! with cache context indicating hit/miss/stale status and response source.

use std::{
    future::Future,
    pin::Pin,
    sync::Arc,
    task::{self, Poll},
    time::Instant,
};

use crate::{CacheContext, CacheStatus, CacheableResponse, ResponseSource};
use futures::ready;
use hitbox_core::tag::{NeutralTagExtractor, TagExtractor};
use hitbox_core::{
    CachePolicy, Cacheable, CacheablePolicyData, DisabledOffload, KeyScope, Offload, OffloadKey,
    Upstream,
};
use pin_project::pin_project;
use tracing::{Level, Span, debug, span, trace, warn};

use crate::{
    CacheKey, CacheableRequest, Extractor, Never, Predicate,
    backend::CacheBackend,
    concurrency::{ConcurrencyManager, NoopConcurrencyManager},
    fsm::states::{self, PollUpstream, State, StateProj},
};

const POLL_AFTER_READY_ERROR: &str = "CacheFuture can't be polled after finishing";

/// Future that executes the cache FSM and returns a response with cache context.
///
/// Drives the state machine through: request predicate check → cache lookup →
/// upstream call (on miss) → error and response predicate check → cache update →
/// response.
#[pin_project(project = CacheFutureProj)]
pub struct CacheFuture<
    'offload,
    B,
    Req,
    Res,
    U,
    ReqP,
    ResP,
    E,
    C,
    O = DisabledOffload,
    ReqTE = NeutralTagExtractor<Req>,
    ResTE = NeutralTagExtractor<<Res as CacheableResponse>::Subject>,
    ErrP = Never<<Res as CacheableResponse>::Subject>,
> where
    U: Upstream<Req, Response = Res>,
    B: CacheBackend,
    Res: CacheableResponse,
    Res::Cached: Send,
    Res: Send,
    Req: CacheableRequest + Send,
    ReqP: Predicate<Subject = Req> + Send + Sync,
    ResP: Predicate<Subject = Res::Subject> + Send + Sync,
    E: Extractor<Subject = Req> + Send + Sync,
    C: ConcurrencyManager<Res>,
    O: Offload<'offload>,
    ReqTE: TagExtractor<Subject = Req> + Send + Sync,
    ResTE: TagExtractor<Subject = Res::Subject> + Send + Sync,
    ErrP: Predicate<Subject = Res::Subject> + Send + Sync,
{
    backend: Arc<B>,
    cache_key: Option<CacheKey>,
    #[pin]
    state: State<'offload, Res, Req, U, ReqP, E, ReqTE>,
    response_predicates: Option<ResP>,
    error_predicates: Option<ErrP>,
    response_tag_extractors: Option<ResTE>,
    policy: Arc<crate::policy::PolicyConfig>,
    /// Offload for background revalidation (SWR).
    /// Use `DisabledOffload` (the default) to disable background revalidation.
    offload: O,
    /// Whether this is a background revalidation task.
    is_revalidation: bool,
    concurrency_manager: C,
    /// Start time for latency measurement.
    start_time: Instant,
    /// Parent span for the entire cache operation (DEBUG level).
    span: Span,
    /// The config scope and version of the cache key, when set with
    /// [`with_key_scope`](Self::with_key_scope); `None` keeps the key as the
    /// request built it.
    key_scope: Option<(KeyScope, u32)>,
    /// Phantom lifetime marker for offload spawning.
    _lifetime: std::marker::PhantomData<&'offload ()>,
}

impl<'offload, B, Req, Res, U, ReqP, ResP, E, C, O>
    CacheFuture<
        'offload,
        B,
        Req,
        Res,
        U,
        ReqP,
        ResP,
        E,
        C,
        O,
        NeutralTagExtractor<Req>,
        NeutralTagExtractor<<Res as CacheableResponse>::Subject>,
    >
where
    U: Upstream<Req, Response = Res>,
    B: CacheBackend,
    Res: CacheableResponse,
    Res::Cached: Send,
    Res: Send,
    Req: CacheableRequest + Send,
    ReqP: Predicate<Subject = Req> + Send + Sync,
    ResP: Predicate<Subject = Res::Subject> + Send + Sync,
    E: Extractor<Subject = Req> + Send + Sync,
    C: ConcurrencyManager<Res>,
    O: Offload<'offload>,
{
    /// Creates a new cache future with no tag invalidation.
    ///
    /// Uses [`NeutralTagExtractor`] for both request and response tags. Use
    /// [`new_with_tags`] to enable tag invalidation.
    ///
    /// [`new_with_tags`]: Self::new_with_tags
    pub fn new(
        backend: Arc<B>,
        request: Req,
        upstream: U,
        request_predicates: ReqP,
        response_predicates: ResP,
        key_extractors: E,
        policy: Arc<crate::policy::PolicyConfig>,
        offload: O,
        concurrency_manager: C,
    ) -> Self {
        Self::new_with_tags(
            backend,
            request,
            upstream,
            request_predicates,
            response_predicates,
            key_extractors,
            NeutralTagExtractor::default(),
            NeutralTagExtractor::default(),
            policy,
            offload,
            concurrency_manager,
        )
    }
}

impl<'offload, B, Req, Res, U, ReqP, ResP, E, C, O, ReqTE, ResTE>
    CacheFuture<'offload, B, Req, Res, U, ReqP, ResP, E, C, O, ReqTE, ResTE>
where
    U: Upstream<Req, Response = Res>,
    B: CacheBackend,
    Res: CacheableResponse,
    Res::Cached: Send,
    Res: Send,
    Req: CacheableRequest + Send,
    ReqP: Predicate<Subject = Req> + Send + Sync,
    ResP: Predicate<Subject = Res::Subject> + Send + Sync,
    E: Extractor<Subject = Req> + Send + Sync,
    C: ConcurrencyManager<Res>,
    O: Offload<'offload>,
    ReqTE: TagExtractor<Subject = Req> + Send + Sync,
    ResTE: TagExtractor<Subject = Res::Subject> + Send + Sync,
{
    /// Creates a new cache future with explicit request and response tag extractors.
    #[allow(clippy::too_many_arguments)]
    pub fn new_with_tags(
        backend: Arc<B>,
        request: Req,
        upstream: U,
        request_predicates: ReqP,
        response_predicates: ResP,
        key_extractors: E,
        request_tag_extractors: ReqTE,
        response_tag_extractors: ResTE,
        policy: Arc<crate::policy::PolicyConfig>,
        offload: O,
        concurrency_manager: C,
    ) -> Self {
        let parent_span = span!(Level::DEBUG, "hitbox.cache");
        let initial_state = states::Initial::new(
            request,
            request_predicates,
            key_extractors,
            request_tag_extractors,
            CacheContext::default().boxed(),
            upstream,
            &parent_span,
        );
        CacheFuture {
            backend,
            cache_key: None,
            state: State::Initial(Some(initial_state)),
            response_predicates: Some(response_predicates),
            error_predicates: Some(Never::new()),
            response_tag_extractors: Some(response_tag_extractors),
            policy,
            offload,
            is_revalidation: false,
            concurrency_manager,
            start_time: Instant::now(),
            span: parent_span,
            key_scope: None,
            _lifetime: std::marker::PhantomData,
        }
    }
}

impl<'offload, B, Req, Res, U, ReqP, ResP, E, ResTE, ErrP>
    CacheFuture<
        'offload,
        B,
        Req,
        Res,
        U,
        ReqP,
        ResP,
        E,
        NoopConcurrencyManager,
        hitbox_core::DisabledOffload,
        NeutralTagExtractor<Req>,
        ResTE,
        ErrP,
    >
where
    U: Upstream<Req, Response = Res>,
    U::Future: Send + 'offload,
    B: CacheBackend,
    Res: CacheableResponse,
    Res::Cached: Send,
    Res: Send,
    Req: CacheableRequest + Send,
    ReqP: Predicate<Subject = Req> + Send + Sync,
    ResP: Predicate<Subject = Res::Subject> + Send + Sync,
    E: Extractor<Subject = Req> + Send + Sync,
    ResTE: TagExtractor<Subject = Res::Subject> + Send + Sync,
    ErrP: Predicate<Subject = Res::Subject> + Send + Sync,
{
    /// Create a CacheFuture for background revalidation (Stale-While-Revalidate).
    ///
    /// This constructor initializes the FSM at `PollUpstream` state, skipping
    /// the cache lookup phase. Use this when you want to refresh a stale cache
    /// entry in the background.
    ///
    /// # Arguments
    /// * `backend` - Cache backend for storing the refreshed value
    /// * `cache_key` - Key to update in the cache
    /// * `request` - Request to send to upstream
    /// * `upstream` - Upstream service to call
    /// * `response_predicates` - Predicates to check if response should be cached
    /// * `error_predicates` - Predicates that detect an upstream error; an error
    ///   is not written, so the stale entry stays
    /// * `response_tag_extractors` - Response tag extractor; the refreshed entry
    ///   is re-tagged with it, so response-tag invalidation keeps working
    /// * `policy` - Cache policy configuration (TTL, stale TTL)
    ///
    /// Note: `request_predicates` and `key_extractors` are not needed for revalidation
    /// since the FSM starts at `PollUpstream` state, skipping the initial request check.
    pub fn revalidate(
        backend: Arc<B>,
        cache_key: CacheKey,
        request: Req,
        upstream: U,
        response_predicates: ResP,
        error_predicates: ErrP,
        response_tag_extractors: ResTE,
        policy: Arc<crate::policy::PolicyConfig>,
    ) -> Self {
        let upstream_future = upstream.call(request);
        let parent_span = span!(Level::DEBUG, "hitbox.cache.revalidate");
        let (state, instrumented_future) = PollUpstream::with_future(
            None,
            CacheContext::default().boxed(),
            Some(cache_key.clone()),
            upstream_future,
            &parent_span,
        );

        CacheFuture {
            backend,
            cache_key: Some(cache_key),
            state: State::PollUpstream {
                upstream_future: instrumented_future,
                state: Some(state),
            },
            response_predicates: Some(response_predicates),
            error_predicates: Some(error_predicates),
            response_tag_extractors: Some(response_tag_extractors),
            policy,
            // Revalidation tasks don't spawn further revalidation
            offload: DisabledOffload,
            is_revalidation: true,
            // Revalidation tasks don't need concurrency control
            concurrency_manager: NoopConcurrencyManager,
            start_time: Instant::now(),
            span: parent_span,
            key_scope: None,
            _lifetime: std::marker::PhantomData,
        }
    }
}

impl<'offload, B, Req, Res, U, ReqP, ResP, E, C, O, ReqTE, ResTE, ErrP>
    CacheFuture<'offload, B, Req, Res, U, ReqP, ResP, E, C, O, ReqTE, ResTE, ErrP>
where
    U: Upstream<Req, Response = Res>,
    B: CacheBackend,
    Res: CacheableResponse,
    Res::Cached: Send,
    Res: Send,
    Req: CacheableRequest + Send,
    ReqP: Predicate<Subject = Req> + Send + Sync,
    ResP: Predicate<Subject = Res::Subject> + Send + Sync,
    E: Extractor<Subject = Req> + Send + Sync,
    C: ConcurrencyManager<Res>,
    O: Offload<'offload>,
    ReqTE: TagExtractor<Subject = Req> + Send + Sync,
    ResTE: TagExtractor<Subject = Res::Subject> + Send + Sync,
    ErrP: Predicate<Subject = Res::Subject> + Send + Sync,
{
    /// Scopes the cache key of this future to a config: its scope and version,
    /// such as [`KeyScope::name`] of
    /// [`CacheConfig::namespace`](hitbox_core::CacheConfig::namespace) and
    /// [`CacheConfig::version`](hitbox_core::CacheConfig::version).
    ///
    /// The scope replaces the config scope of the key that the request builds,
    /// before the first read; the prefix and the version that the request set
    /// stay, so a request that keys tenants apart keeps them apart. Without it,
    /// the key is used as the request built it. Futures whose configs share a
    /// backend need different scopes.
    ///
    /// A future from [`revalidate`](Self::revalidate) applies the scope to the
    /// key that it refreshes.
    pub fn with_key_scope(mut self, scope: KeyScope, version: u32) -> Self {
        match &mut self.state {
            // The key is scoped when the request has built it
            State::Initial(_) => {}
            // A refresh writes the key that it was given
            State::PollUpstream {
                state: Some(poll_upstream),
                ..
            } => {
                let rescope =
                    |key: Option<CacheKey>| key.map(|key| key.scoped(scope.clone(), version));
                poll_upstream.cache_key = rescope(poll_upstream.cache_key.take());
                self.cache_key = rescope(self.cache_key.take());
            }
            // A future that starts at the read has its key scoped by its caller
            // (crate-private constructors only)
            _ => debug_assert!(
                false,
                "with_key_scope after the cache key was used: {:?}",
                self.state
            ),
        }
        self.key_scope = Some((scope, version));
        self
    }

    /// Sets the predicates that detect an upstream error in a response, the value
    /// of [`CacheConfig::error_predicates`](hitbox_core::CacheConfig::error_predicates).
    ///
    /// They add to the response's own check
    /// ([`CacheableResponse::is_error`], such as an HTTP 5xx). Without them, only
    /// that check applies. An error is served and not stored.
    pub fn with_error_predicates<NewErrP>(
        self,
        error_predicates: NewErrP,
    ) -> CacheFuture<'offload, B, Req, Res, U, ReqP, ResP, E, C, O, ReqTE, ResTE, NewErrP>
    where
        NewErrP: Predicate<Subject = Res::Subject> + Send + Sync,
    {
        CacheFuture {
            backend: self.backend,
            cache_key: self.cache_key,
            state: self.state,
            response_predicates: self.response_predicates,
            error_predicates: Some(error_predicates),
            response_tag_extractors: self.response_tag_extractors,
            policy: self.policy,
            offload: self.offload,
            is_revalidation: self.is_revalidation,
            concurrency_manager: self.concurrency_manager,
            start_time: self.start_time,
            span: self.span,
            key_scope: self.key_scope,
            _lifetime: std::marker::PhantomData,
        }
    }
}

impl<'offload, B, Req, Res, U, ReqP, ResP, E, C, O, ReqTE, ResTE>
    CacheFuture<'offload, B, Req, Res, U, ReqP, ResP, E, C, O, ReqTE, ResTE>
where
    U: Upstream<Req, Response = Res>,
    B: CacheBackend + Send + Sync + 'static,
    Res: CacheableResponse,
    Res::Cached: Cacheable + Send,
    Req: CacheableRequest + Send,
    ReqP: Predicate<Subject = Req> + Send + Sync,
    ResP: Predicate<Subject = Res::Subject> + Send + Sync,
    E: Extractor<Subject = Req> + Send + Sync,
    C: ConcurrencyManager<Res>,
    O: Offload<'offload>,
    ReqTE: TagExtractor<Subject = Req> + Send + Sync,
    ResTE: TagExtractor<Subject = Res::Subject> + Send + Sync,
{
    /// Create a CacheFuture starting at `PollCache` state, skipping predicate
    /// evaluation and key extraction.
    ///
    /// Used by [`SelectiveCacheFuture`](super::SelectiveCacheFuture) after the
    /// routing FSM has already evaluated request predicates and extracted the
    /// cache key, scoped to the matched config: the read starts here, so a
    /// later [`with_key_scope`](Self::with_key_scope) could not reach it, and
    /// the constructor is private to the crate. Pre-extracted request tags are
    /// checked in parallel with the cache read; the response tag extractor is
    /// applied at write time (see `CheckResponseCachePolicy`).
    ///
    /// For the no-tags case, pass an empty `request_tags` Vec and
    /// [`NeutralTagExtractor`] — the parallel tag fetch is skipped entirely
    /// when tags are empty.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn poll_cache(
        backend: Arc<B>,
        cache_key: CacheKey,
        request: Req,
        upstream: U,
        response_predicates: ResP,
        request_tags: Vec<hitbox_core::tag::CacheTag>,
        response_tag_extractor: ResTE,
        policy: Arc<crate::policy::PolicyConfig>,
        offload: O,
        concurrency_manager: C,
    ) -> Self
    where
        ResTE: 'static,
    {
        let parent_span = span!(Level::DEBUG, "hitbox.cache");
        let ctx = CacheContext::default().boxed();
        let tag_invalidation_enabled = policy.tag_invalidation_enabled();
        let poll_cache = states::PollCacheWithTagsFuture::build::<Res, B>(
            backend.clone(),
            cache_key.clone(),
            ctx,
            request_tags,
            tag_invalidation_enabled,
        );
        let poll_cache_state =
            states::PollCache::new(request, cache_key.clone(), upstream, &parent_span);

        CacheFuture {
            backend,
            cache_key: Some(cache_key),
            state: State::PollCache {
                poll_cache,
                state: Some(poll_cache_state),
            },
            response_predicates: Some(response_predicates),
            error_predicates: Some(Never::new()),
            response_tag_extractors: Some(response_tag_extractor),
            policy,
            offload,
            is_revalidation: false,
            concurrency_manager,
            start_time: Instant::now(),
            span: parent_span,
            key_scope: None,
            _lifetime: std::marker::PhantomData,
        }
    }
}

impl<'offload, B, Req, Res, U, ReqP, ResP, E, C, O, ReqTE, ResTE, ErrP> Future
    for CacheFuture<'offload, B, Req, Res, U, ReqP, ResP, E, C, O, ReqTE, ResTE, ErrP>
where
    U: Upstream<Req, Response = Res> + Send + 'offload,
    U::Future: Send + 'offload,
    B: CacheBackend + Send + Sync + 'static,
    Res: CacheableResponse + Send + 'static,
    Res::Cached: Cacheable + Send,
    Req: CacheableRequest + Send + 'offload,
    ReqP: Predicate<Subject = Req> + Send + Sync + 'offload,
    ResP: Predicate<Subject = Res::Subject> + Send + Sync + 'static,
    E: Extractor<Subject = Req> + Send + Sync + 'offload,
    C: ConcurrencyManager<Res> + 'static,
    O: Offload<'offload>,
    ReqTE: TagExtractor<Subject = Req> + Send + Sync + 'offload,
    ResTE: TagExtractor<Subject = Res::Subject> + Send + Sync + 'static,
    ErrP: Predicate<Subject = Res::Subject> + Send + Sync + 'static,
{
    type Output = (Res, CacheContext);

    fn poll(self: Pin<&mut Self>, cx: &mut task::Context<'_>) -> Poll<Self::Output> {
        let mut this = self.project();

        loop {
            let state = match this.state.as_mut().project() {
                StateProj::Initial(initial_state) => {
                    let initial = initial_state.take().expect(POLL_AFTER_READY_ERROR);
                    trace!(parent: &initial.span, "FSM state: Initial");
                    initial
                        .transition(this.policy.as_ref())
                        .into_state(&*this.span)
                }
                StateProj::CheckRequestCachePolicy {
                    cache_policy_future,
                    state,
                } => {
                    let state_ref = state.as_ref().expect(POLL_AFTER_READY_ERROR);
                    trace!(parent: &state_ref.span, "FSM state: CheckRequestCachePolicy");
                    let (policy, request_tags) = ready!(cache_policy_future.poll(cx));
                    let check_state = state.take().expect(POLL_AFTER_READY_ERROR);
                    // The key carries the scope and version of this config, set
                    // before the first read
                    let policy = match (policy, this.key_scope.as_ref()) {
                        (CachePolicy::Cacheable(data), Some((scope, version))) => {
                            let key = data.key.scoped(scope.clone(), *version);
                            CachePolicy::Cacheable(CacheablePolicyData::new(key, data.request))
                        }
                        (policy, _) => policy,
                    };

                    let tag_invalidation_enabled = this.policy.tag_invalidation_enabled();
                    check_state
                        .transition(
                            policy,
                            request_tags,
                            this.backend.clone(),
                            tag_invalidation_enabled,
                            this.cache_key,
                        )
                        .into_state(&*this.span)
                }
                StateProj::PollCache { poll_cache, state } => {
                    let state_ref = state.as_ref().expect(POLL_AFTER_READY_ERROR);
                    trace!(parent: &state_ref.span, "FSM state: PollCache");
                    let (cache_result, tag_invalidation, ctx) = ready!(poll_cache.poll(cx));
                    let poll_cache_state = state.take().expect(POLL_AFTER_READY_ERROR);

                    poll_cache_state
                        .transition(
                            cache_result,
                            tag_invalidation,
                            ctx,
                            this.backend.clone(),
                            this.policy.as_ref(),
                            &*this.concurrency_manager,
                        )
                        .into_state(&*this.span)
                }
                StateProj::AwaitResponse {
                    await_response_future,
                    state,
                } => {
                    let state_ref = state.as_ref().expect(POLL_AFTER_READY_ERROR);
                    trace!(parent: &state_ref.span, "FSM state: AwaitResponse");
                    let result = ready!(await_response_future.poll(cx));
                    let await_response_state = state.take().expect(POLL_AFTER_READY_ERROR);

                    await_response_state
                        .transition(result, &*this.concurrency_manager)
                        .into_state(&*this.span)
                }
                StateProj::ConvertResponse {
                    response_future,
                    state,
                } => {
                    let state_ref = state.as_ref().expect(POLL_AFTER_READY_ERROR);
                    trace!(parent: &state_ref.span, "FSM state: ConvertResponse");
                    let (response, ctx) = ready!(response_future.poll(cx));
                    let convert_response_state = state.take().expect(POLL_AFTER_READY_ERROR);
                    convert_response_state
                        .transition(response, ctx)
                        .into_state(&*this.span)
                }
                StateProj::HandleStale {
                    response_future,
                    state,
                } => {
                    let state_ref = state.as_ref().expect(POLL_AFTER_READY_ERROR);
                    trace!(parent: &state_ref.span, "FSM state: HandleStale");
                    let (response, ctx) = ready!(response_future.poll(cx));
                    let handle_stale_state = state.take().expect(POLL_AFTER_READY_ERROR);

                    let result = handle_stale_state.transition(response, ctx, this.policy.as_ref());

                    // Handle offload revalidation if requested
                    // Note: DisabledOffload::register is a no-op, so this does nothing when offload is disabled.
                    // The foreground request returns the stale value without polling upstream,
                    // so the response predicates and tag extractors move to the revalidation.
                    if let Some(offload_data) = result.offload_data
                        && let Some(response_predicates) = this.response_predicates.take()
                        && let Some(error_predicates) = this.error_predicates.take()
                        && let Some(response_tag_extractors) = this.response_tag_extractors.take()
                    {
                        let backend = this.backend.clone();
                        let policy = this.policy.clone();
                        let cache_key = offload_data.cache_key.clone();
                        let request = offload_data.request;
                        let upstream = offload_data.upstream;

                        // Create revalidation future using the existing FSM
                        // ReqP and E are phantom types in revalidation path
                        let revalidate_future: CacheFuture<
                            '_,
                            _,
                            _,
                            _,
                            _,
                            ReqP,
                            _,
                            E,
                            _,
                            _,
                            _,
                            _,
                            _,
                        > = CacheFuture::revalidate(
                            backend,
                            cache_key.clone(),
                            request,
                            upstream,
                            response_predicates,
                            error_predicates,
                            response_tag_extractors,
                            policy,
                        );

                        // Use register with Keyed key for proper deduplication
                        // This ensures only one revalidation task runs per cache key
                        this.offload.register(
                            OffloadKey::keyed(cache_key, "revalidate"),
                            async move {
                                let _ = revalidate_future.await;
                            },
                        );
                    }

                    result.transition.into_state(&*this.span)
                }
                StateProj::PollUpstream {
                    upstream_future,
                    state,
                } => {
                    let state_ref = state.as_ref().expect(POLL_AFTER_READY_ERROR);
                    trace!(parent: &state_ref.span, "FSM state: PollUpstream");
                    let upstream_result = ready!(upstream_future.poll(cx));
                    let poll_upstream = state.take().expect(POLL_AFTER_READY_ERROR);
                    let predicates = this
                        .response_predicates
                        .take()
                        .expect("Response predicates already taken");
                    let error_predicates = this
                        .error_predicates
                        .take()
                        .expect("Error predicates already taken");
                    let response_tag_extractor = this
                        .response_tag_extractors
                        .take()
                        .expect("Response tag extractor already taken");

                    poll_upstream
                        .transition(
                            upstream_result,
                            predicates,
                            error_predicates,
                            response_tag_extractor,
                            this.policy.as_ref(),
                        )
                        .into_state(&*this.span)
                }
                StateProj::CheckResponseCachePolicy {
                    cache_policy,
                    state,
                } => {
                    let state_ref = state.as_ref().expect(POLL_AFTER_READY_ERROR);
                    trace!(parent: &state_ref.span, "FSM state: CheckResponseCachePolicy");
                    let (policy, response_tags) = ready!(cache_policy.poll(cx));
                    let check_state = state.take().expect(POLL_AFTER_READY_ERROR);

                    check_state
                        .transition(
                            policy,
                            response_tags,
                            this.backend.clone(),
                            &*this.concurrency_manager,
                        )
                        .into_state(&*this.span)
                }
                StateProj::UpdateCache {
                    update_cache_future,
                    state,
                } => {
                    let state_ref = state.as_ref().expect(POLL_AFTER_READY_ERROR);
                    trace!(parent: &state_ref.span, "FSM state: UpdateCache");
                    let (backend_result, response, ctx) = ready!(update_cache_future.poll(cx));
                    // The response is served either way, so a failed write must not fail the
                    // request; log it so that a value the backend can't encode or store is seen.
                    if let Err(err) = backend_result {
                        warn!(parent: &state_ref.span, "Cache write error: {err:?}");
                    }
                    let update_cache_state = state.take().expect(POLL_AFTER_READY_ERROR);
                    update_cache_state
                        .transition(response, ctx)
                        .into_state(&*this.span)
                }
                StateProj::Response(response_state) => {
                    let state_ref = response_state.as_ref().expect(POLL_AFTER_READY_ERROR);
                    trace!(parent: &state_ref.span, "FSM state: Response");
                    let mut state = response_state.take().expect(POLL_AFTER_READY_ERROR);
                    // For cache miss, set source to Upstream.
                    // For hit/stale, the backend has already set the correct source.
                    if state.ctx.status() == CacheStatus::Miss {
                        state.ctx.set_source(ResponseSource::Upstream);
                    }
                    let ctx = hitbox_core::finalize_context(state.ctx);
                    // Record final status and source to span
                    state.span.record("cache.status", ctx.status.as_str());
                    state.span.record("cache.source", ctx.source.as_str());
                    let duration = this.start_time.elapsed();
                    crate::metrics::record_context_metrics(&ctx, duration, *this.is_revalidation);
                    debug!(parent: &*this.span, status = ?ctx.status, source = ?ctx.source, "Cache operation completed");
                    return Poll::Ready((state.response, ctx));
                }
            };
            this.state.set(state);
        }
    }
}
