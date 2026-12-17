//! Selective FSM state types and state structs.
//!
//! Each state struct represents resolved async data and has a `.transition()` method
//! that returns the appropriate transition enum. The transition enum then has
//! `.into_state()` to convert to the outer `SelectiveState` enum.
//!
//! Flow: poll future → create state struct → `.transition()` → `.into_state()`

use std::sync::Arc;
use std::time::Instant;

use futures::future::BoxFuture;
use hitbox_core::tag::{CacheTag, TagExtractor as _};
use hitbox_core::{
    CacheConfigs, CacheKey, Cacheable, Extractor as _, KeyScope, NonCacheableRequest, Offload,
    Predicate as _, PredicateFailed, PredicateResult, Upstream,
};
use pin_project::pin_project;
use tracing::{Level, Span, debug, field, span, trace};

use crate::backend::CacheBackend;
use crate::concurrency::ConcurrencyManager;
use crate::fsm::CacheFuture;
use crate::fsm::states::record_rejection;
use crate::policy::PolicyConfig;
use crate::{CacheConfig, CacheableRequest, CacheableResponse};

use super::transitions::{CheckPredicateTransition, ExtractKeyTransition};
use super::{InnerCacheFuture, ResSubject, TAKE_ERROR};

// =============================================================================
// SelectiveState Enum
// =============================================================================

/// What the extract future of the matched config gives: the request with its cache
/// key and request tags, or the request back with the reason when an extractor
/// rejected the key or the request tags.
pub type Extracted<Req> = Result<(Req, CacheKey, Vec<CacheTag>), NonCacheableRequest<Req>>;

/// What the predicate future of a config gives: the answer of its request
/// predicates, or the request back with the failure when they could not evaluate it.
pub type Checked<Req> = Result<PredicateResult<Req>, PredicateFailed<Req>>;

/// Internal state machine for [`super::SelectiveCacheFuture`].
#[allow(missing_docs)]
#[pin_project(project = SelectiveStateProj)]
pub enum SelectiveState<'a, Inner, Req, UF> {
    /// Checking if current config's request predicates match.
    CheckPredicate {
        #[pin]
        predicate_future: BoxFuture<'a, Checked<Req>>,
        state: Option<CheckPredicate>,
    },
    /// Matched config — extracting cache key and request tags.
    ExtractKey {
        #[pin]
        extract_future: BoxFuture<'a, Extracted<Req>>,
        state: Option<ExtractKey>,
    },
    /// Running inner CacheFuture from PollCache state.
    RunCacheFuture {
        #[pin]
        inner: Inner,
    },
    /// No config matched — calling upstream directly.
    Passthrough {
        #[pin]
        upstream_future: UF,
        state: Option<Passthrough>,
    },
}

// =============================================================================
// CheckPredicate
// =============================================================================

/// Data for CheckPredicate state (non-pinned part).
///
/// The predicate future is stored separately in the `SelectiveState` enum to allow pinning.
/// When the future completes, this data is taken and passed to `transition()`.
pub struct CheckPredicate {
    /// Index of the config being evaluated.
    pub config_index: usize,
    /// Tracing span for this state.
    pub span: Span,
}

impl CheckPredicate {
    /// Create a new CheckPredicate state with its tracing span.
    pub fn new(config_index: usize, parent: &Span) -> Self {
        Self {
            config_index,
            span: span!(
                parent: parent,
                Level::TRACE,
                "fsm.CheckPredicate",
                selective.config_index = config_index,
                selective.matched = field::Empty,
                cache.predicate_failed = field::Empty,
            ),
        }
    }

    /// Transition from CheckPredicate state after predicate future completes.
    ///
    /// Based on predicate result:
    /// - Cacheable: proceed to ExtractKey for this config
    /// - NonCacheable + next enabled config exists: check next config
    /// - NonCacheable + no more configs: passthrough to upstream
    /// - failure: passthrough to upstream, later configs are not tried
    ///
    /// A failure does not fall through to the next config: config order is a
    /// priority, and a later config with a broader key could store the response of
    /// a request that this config would have keyed apart.
    pub fn transition<'a, Req, Res, CC, U>(
        self,
        result: Checked<Req>,
        configs: &CC,
        upstream: &mut Option<U>,
    ) -> CheckPredicateTransition<'a, Req, U::Future>
    where
        Req: CacheableRequest + Send + 'a,
        Res: CacheableResponse,
        CC: CacheConfigs<Req, ResSubject<Res>>,
        U: Upstream<Req, Response = Res>,
    {
        let result = match result {
            Ok(result) => result,
            Err(failed) => {
                let NonCacheableRequest {
                    request, reason, ..
                } = NonCacheableRequest::predicate_failed(failed);
                record_rejection(&self.span, &reason);
                let upstream = upstream.take().expect(TAKE_ERROR);
                let upstream_future = upstream.call(request);
                return CheckPredicateTransition::Failed { upstream_future };
            }
        };
        match result {
            PredicateResult::Cacheable(request) => {
                self.span.record("selective.matched", true);
                trace!(
                    parent: &self.span,
                    config_index = self.config_index,
                    "Config matched, extracting cache key and request tags"
                );
                let config = &configs.configs()[self.config_index];
                let ext = config.extractors();
                // `None` skips request-tag extraction entirely (no extractor
                // future is constructed) when the selected config disables
                // tag invalidation, matching the regular cache future.
                let tag_ext = config
                    .policy()
                    .tag_invalidation_enabled()
                    .then(|| config.request_tag_extractors());
                // The key carries the config's scope (its name, or its position
                // when it has none) and version, so configs that share a backend
                // do not share keys; a name never equals a position
                let scope = match config.namespace() {
                    "" => KeyScope::Position(
                        u32::try_from(self.config_index).expect("fewer than 2^32 configs"),
                    ),
                    namespace => KeyScope::name(namespace),
                };
                let version = config.version();
                let extract_future = Box::pin(async move {
                    let (request, cache_key) = ext
                        .get(request)
                        .await
                        .map_err(NonCacheableRequest::key_rejected)?
                        .into_cache_key();
                    // The key is new, so it is scoped in place
                    let cache_key = cache_key.scoped(scope, version);
                    let (request, request_tags) = match tag_ext {
                        Some(tag_ext) => tag_ext
                            .extract_tags(request)
                            .await
                            .map_err(NonCacheableRequest::tag_rejected)?,
                        None => (request, Vec::new()),
                    };
                    Ok((request, cache_key, request_tags))
                });
                CheckPredicateTransition::ExtractKey {
                    extract_future,
                    config_index: self.config_index,
                }
            }
            PredicateResult::NonCacheable(request) => {
                self.span.record("selective.matched", false);
                trace!(
                    parent: &self.span,
                    config_index = self.config_index,
                    "Config did not match, trying next"
                );
                let next = configs
                    .configs()
                    .iter()
                    .enumerate()
                    .skip(self.config_index + 1)
                    .find(|(_, c)| matches!(*c.policy(), PolicyConfig::Enabled(_)))
                    .map(|(i, _)| i);

                match next {
                    Some(next_idx) => {
                        let pred = configs.configs()[next_idx].request_predicates();
                        let predicate_future = Box::pin(async move { pred.check(request).await });
                        CheckPredicateTransition::NextConfig {
                            predicate_future,
                            config_index: next_idx,
                        }
                    }
                    None => {
                        debug!(
                            parent: &self.span,
                            "No configs matched, passing through to upstream"
                        );
                        let upstream = upstream.take().expect(TAKE_ERROR);
                        let upstream_future = upstream.call(request);
                        CheckPredicateTransition::Passthrough { upstream_future }
                    }
                }
            }
        }
    }
}

// =============================================================================
// ExtractKey
// =============================================================================

/// Data for ExtractKey state (non-pinned part).
///
/// The extract future is stored separately in the `SelectiveState` enum to allow pinning.
/// When the future completes, this data is taken and passed to `transition()`.
pub struct ExtractKey {
    /// Index of the matched config.
    pub config_index: usize,
    /// Tracing span for this state.
    pub span: Span,
}

impl ExtractKey {
    /// Create a new ExtractKey state with its tracing span.
    pub fn new(config_index: usize, parent: &Span) -> Self {
        Self {
            config_index,
            span: span!(
                parent: parent,
                Level::TRACE,
                "fsm.ExtractKey",
                selective.config_index = config_index,
                cache.key = field::Empty,
                cache.key_rejected = field::Empty,
                cache.tag_rejected = field::Empty,
            ),
        }
    }

    /// Transition from ExtractKey state after extract future completes.
    ///
    /// Receives the request, cache key, and request tags from the extract
    /// future, and delegates to CacheFuture starting at PollCache state with
    /// request tags pre-attached for parallel invalidation prefetch and
    /// the response tag extractor from the matched config.
    ///
    /// When an extractor rejected the key, the request goes to the upstream and
    /// the cache is not used. Later configs are not tried: this config matched.
    #[allow(clippy::type_complexity)]
    pub fn transition<'offload, B, Req, Res, CC, U, CM, O>(
        self,
        extracted: Extracted<Req>,
        configs: &CC,
        backend: Arc<B>,
        upstream: &mut Option<U>,
        offload: &mut Option<O>,
        concurrency_manager: &mut Option<CM>,
    ) -> ExtractKeyTransition<InnerCacheFuture<'offload, B, Req, Res, CC, U, CM, O>, U::Future>
    where
        B: CacheBackend + Send + Sync + 'static,
        Req: CacheableRequest + Send + 'offload,
        Res: CacheableResponse + Send + 'static,
        Res::Cached: Cacheable + Send,
        CC: CacheConfigs<Req, ResSubject<Res>>,
        U: Upstream<Req, Response = Res> + Send + 'offload,
        U::Future: Send + 'offload,
        CM: ConcurrencyManager<Res> + 'static,
        O: Offload<'offload>,
    {
        let (request, cache_key, request_tags) = match extracted {
            Ok(extracted) => extracted,
            Err(NonCacheableRequest {
                request, reason, ..
            }) => {
                record_rejection(&self.span, &reason);
                let upstream = upstream.take().expect(TAKE_ERROR);
                let upstream_future = upstream.call(request);
                return ExtractKeyTransition::Passthrough { upstream_future };
            }
        };
        self.span
            .record("cache.key", cache_key.to_string().as_str());
        debug!(
            parent: &self.span,
            config_index = self.config_index,
            cache.key = %cache_key,
            request_tags = request_tags.len(),
            "Cache key extracted, delegating to CacheFuture"
        );

        let upstream = upstream.take().expect(TAKE_ERROR);
        let config = &configs.configs()[self.config_index];
        let response_predicates = config.response_predicates();
        let error_predicates = config.error_predicates();
        let response_tag_extractor = config.response_tag_extractors();
        let policy = config.policy();
        let offload = offload.take().expect(TAKE_ERROR);
        let concurrency_manager = concurrency_manager.take().expect(TAKE_ERROR);

        let inner = CacheFuture::poll_cache(
            backend,
            cache_key,
            request,
            upstream,
            response_predicates,
            request_tags,
            response_tag_extractor,
            policy,
            offload,
            concurrency_manager,
        )
        .with_error_predicates(error_predicates);

        ExtractKeyTransition::RunCacheFuture { inner }
    }
}

// =============================================================================
// Passthrough
// =============================================================================

/// Data for Passthrough state (non-pinned part).
///
/// The upstream future is stored separately in the `SelectiveState` enum to allow pinning.
/// This is a terminal state — no transition method, the poll loop returns directly.
pub struct Passthrough {
    /// Tracing span for this state.
    pub span: Span,
    /// When the upstream call started, for a request whose key or request tags an
    /// extractor rejected, or that the request predicates of a config could not
    /// evaluate.
    ///
    /// Such a request bypassed the cache of a config, so it is counted as a miss, as
    /// `CacheFuture` counts it. `None` for a request that matched no config: it is
    /// not counted.
    pub rejected_at: Option<Instant>,
}

impl Passthrough {
    /// Create a new Passthrough state for a request that matched no config.
    pub fn new(parent: &Span) -> Self {
        Self {
            span: span!(parent: parent, Level::TRACE, "fsm.Passthrough"),
            rejected_at: None,
        }
    }

    /// Create a new Passthrough state for a request whose key or request tags an
    /// extractor rejected, or that request predicates could not evaluate.
    pub fn rejected(parent: &Span) -> Self {
        Self {
            rejected_at: Some(Instant::now()),
            ..Self::new(parent)
        }
    }
}
