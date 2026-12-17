//! Cacheable request types and traits.
//!
//! This module provides types for determining whether requests should be
//! cached and extracting cache keys from them:
//!
//! - [`CacheableRequest`] - Trait for request types that can participate in caching
//! - [`CacheablePolicyData`] - Request bundled with its cache key
//! - [`RequestCachePolicy`] - Type alias for request cache decisions
//!
//! ## Request Processing Flow
//!
//! When a request is processed:
//!
//! 1. **Predicates** evaluate whether the request should be cached
//! 2. **Extractors** generate the cache key from request components
//! 3. The result is either `Cacheable` (with key) or `NonCacheable` (with the
//!    reason: a predicate declined or failed, an extractor rejected)

use std::future::Future;

use crate::{
    CacheKey, CachePolicy,
    extractor::{Extractor, ExtractorRejected, ExtractorRejection},
    predicate::{Predicate, PredicateFailed, PredicateFailure},
    tag::CacheTag,
    tag::TagExtractor,
};

/// A cacheable request bundled with its generated cache key.
///
/// Created when a request passes predicate evaluation and has its
/// cache key extracted. Contains both the original request and the
/// key used for cache lookup/storage.
pub struct CacheablePolicyData<T> {
    /// The generated cache key for this request.
    pub key: CacheKey,
    /// The original request.
    pub request: T,
}

impl<T> CacheablePolicyData<T> {
    /// Creates a new cacheable policy data with the given key and request.
    pub fn new(key: CacheKey, request: T) -> Self {
        CacheablePolicyData { key, request }
    }
}

/// Why a request is not cached.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum NonCacheableReason {
    /// A request predicate returned `NonCacheable`.
    Predicate,
    /// A request predicate failed: it could not evaluate the request.
    PredicateFailed(PredicateFailure),
    /// A key extractor rejected the request: it could not build a cache key.
    KeyRejected(ExtractorRejection),
    /// A request tag extractor rejected the request: without its tags, the
    /// invalidation check could not see that an entry was invalidated.
    TagRejected(ExtractorRejection),
}

/// A request that is not cached, with the reason.
///
/// Build it with [`by_predicate`](Self::by_predicate) for a request that a predicate
/// declined, with [`predicate_failed`](Self::predicate_failed) for a request that a
/// predicate could not evaluate, with [`key_rejected`](Self::key_rejected) for a request
/// whose key an extractor rejected, or with [`tag_rejected`](Self::tag_rejected) for a
/// request whose tags a tag extractor rejected.
#[derive(Debug)]
#[non_exhaustive]
pub struct NonCacheableRequest<T> {
    /// The original request.
    pub request: T,
    /// Why it is not cached.
    pub reason: NonCacheableReason,
}

impl<T> NonCacheableRequest<T> {
    /// A request that a predicate made non-cacheable.
    pub fn by_predicate(request: T) -> Self {
        NonCacheableRequest {
            request,
            reason: NonCacheableReason::Predicate,
        }
    }

    /// A request that a predicate could not evaluate. The reason keeps the failure,
    /// which the state machine reports.
    pub fn predicate_failed(failed: PredicateFailed<T>) -> Self {
        let (request, failure) = failed.into_parts();
        NonCacheableRequest {
            request,
            reason: NonCacheableReason::PredicateFailed(failure),
        }
    }

    /// A request whose key an extractor rejected. The reason keeps the rejection,
    /// which the state machine reports.
    pub fn key_rejected(rejected: ExtractorRejected<T>) -> Self {
        let (request, rejection) = rejected.into_parts();
        NonCacheableRequest {
            request,
            reason: NonCacheableReason::KeyRejected(rejection),
        }
    }

    /// A request whose tags a request tag extractor rejected. The reason keeps the
    /// rejection, which the state machine reports.
    pub fn tag_rejected(rejected: ExtractorRejected<T>) -> Self {
        let (request, rejection) = rejected.into_parts();
        NonCacheableRequest {
            request,
            reason: NonCacheableReason::TagRejected(rejection),
        }
    }
}

/// Cache policy for requests.
///
/// Type alias that specializes [`CachePolicy`] for request caching:
/// - `Cacheable` variant contains [`CacheablePolicyData`] with the request and its key
/// - `NonCacheable` variant contains [`NonCacheableRequest`]: the original request
///   and the reason
pub type RequestCachePolicy<T> = CachePolicy<CacheablePolicyData<T>, NonCacheableRequest<T>>;

/// Trait for request types that can participate in caching.
///
/// Implementations determine whether a request should be cached by
/// applying predicates and extracting cache keys.
///
/// # Type Requirements
///
/// Request types must be `Sized` to allow ownership transfer through
/// the caching pipeline.
///
/// # Processing
///
/// The `cache_policy` method:
/// 1. Applies predicates to determine if the request is cacheable
/// 2. If cacheable, extracts a cache key using the provided extractors
/// 3. Returns either `Cacheable` with the key or `NonCacheable`
///
/// `NonCacheable` holds a [`NonCacheableRequest`] with the reason:
/// - a predicate declined the request: [`NonCacheableRequest::by_predicate`]
/// - a predicate failed: [`NonCacheableRequest::predicate_failed`], with an empty
///   tag list
/// - an extractor rejected the key: [`NonCacheableRequest::key_rejected`], with an
///   empty tag list
/// - a request tag extractor rejected the tags: [`NonCacheableRequest::tag_rejected`],
///   with an empty tag list
///
/// The state machine reports (span field, event and metric) a failed predicate and
/// the two rejection reasons, not a declined request.
pub trait CacheableRequest: Sized {
    /// The future type returned by `cache_policy`.
    ///
    /// Uses GAT to properly capture the lifetime of `Self`, allowing
    /// request types with non-`'static` references.
    type CachePolicyFuture<'a, P, E, TE>: Future<Output = (RequestCachePolicy<Self>, Vec<CacheTag>)>
        + Send
        + 'a
    where
        Self: 'a,
        P: Predicate<Subject = Self> + Send + Sync + 'a,
        E: Extractor<Subject = Self> + Send + Sync + 'a,
        TE: TagExtractor<Subject = Self> + Send + Sync + 'a;

    /// Determine if this request should be cached, extract its key, and
    /// (optionally) extract request-side cache tags.
    ///
    /// Implementations check the predicates first and run the extractors only
    /// for a request that the predicates accept. An extractor may then reject
    /// an input that it cannot key, and a request that a predicate turned away
    /// is not reported as a rejected key.
    ///
    /// Tag extraction runs only when the request is cacheable **and**
    /// `tag_extractor` is `Some`. When it is `None`, no extractor future is
    /// constructed at all (used to skip extraction entirely via
    /// [`TagInvalidation::Skip`](crate::policy::TagInvalidation)); the
    /// returned tag list is empty. Non-cacheable requests also yield an
    /// empty tag list.
    ///
    /// # Arguments
    ///
    /// * `predicates` - Predicates to evaluate whether the request is cacheable
    /// * `extractors` - Extractors to generate the cache key
    /// * `tag_extractor` - Optional extractor for request-side cache tags;
    ///   `None` skips tag extraction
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
        TE: TagExtractor<Subject = Self> + Send + Sync + 'a;
}
