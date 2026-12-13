//! Integration tests for `Args` and a derived request as a `CacheableRequest`.
//!
//! `#[cached]` always passes `Neutral` predicates and `FnExtractor`, and neither
//! makes a request non-cacheable. These tests call `cache_policy` directly to
//! reach the two non-cacheable outcomes.

use std::marker::PhantomData;

use async_trait::async_trait;
use hitbox::predicate::{Neutral, Not};
use hitbox::tag::NeutralTagExtractor;
use hitbox::{
    CachePolicy, CacheableRequest, Extractor, ExtractorRejected, ExtractorRejection, KeyParts,
    NonCacheableReason,
};
use hitbox_derive::CacheableRequest;
use hitbox_fn::{Args, FnExtractor};

// =============================================================================
// Test extractor
// =============================================================================

/// Rejects each subject: it stands for an extractor that got bad input.
struct Rejecting<S>(PhantomData<fn() -> S>);

impl<S> Rejecting<S> {
    fn new() -> Self {
        Self(PhantomData)
    }
}

#[async_trait]
impl<S> Extractor for Rejecting<S>
where
    S: Send,
{
    type Subject = S;

    async fn get(&self, subject: S) -> Result<KeyParts<S>, ExtractorRejected<S>> {
        Err(ExtractorRejected::new(
            subject,
            ExtractorRejection::new("test", "bad input"),
        ))
    }
}

// =============================================================================
// Rejected key
// =============================================================================

#[tokio::test]
async fn test_zero_args_with_rejected_key_are_not_cacheable() {
    let (policy, tags) = Args(())
        .cache_policy(
            Neutral::new(),
            Rejecting::<Args<()>>::new(),
            None::<NeutralTagExtractor<_>>,
        )
        .await;

    let CachePolicy::NonCacheable(non_cacheable) = policy else {
        panic!("arguments with a rejected key must not be cacheable");
    };
    let NonCacheableReason::KeyRejected(rejection) = non_cacheable.reason else {
        panic!("the reason must be the rejected key");
    };
    assert_eq!(rejection.source(), "test");
    assert_eq!(rejection.message(), "bad input");
    assert!(tags.is_empty());
}

#[tokio::test]
async fn test_args_with_rejected_key_are_not_cacheable() {
    let (policy, tags) = Args((42u64,))
        .cache_policy(
            Neutral::new(),
            Rejecting::<Args<(u64,)>>::new(),
            None::<NeutralTagExtractor<_>>,
        )
        .await;

    let CachePolicy::NonCacheable(non_cacheable) = policy else {
        panic!("arguments with a rejected key must not be cacheable");
    };
    // The arguments come back, so the function can still be called
    assert_eq!(non_cacheable.request.into_inner(), (42,));
    let NonCacheableReason::KeyRejected(rejection) = non_cacheable.reason else {
        panic!("the reason must be the rejected key");
    };
    assert_eq!(rejection.source(), "test");
    assert_eq!(rejection.message(), "bad input");
    assert!(tags.is_empty());
}

// =============================================================================
// Declined by a predicate
// =============================================================================

#[tokio::test]
async fn test_zero_args_declined_by_predicate_are_not_cacheable() {
    let (policy, tags) = Args(())
        .cache_policy(
            Not::new(Neutral::<Args<()>>::new()),
            FnExtractor::<Args<()>>::new("test::no_args"),
            None::<NeutralTagExtractor<_>>,
        )
        .await;

    let CachePolicy::NonCacheable(non_cacheable) = policy else {
        panic!("arguments that a predicate declines must not be cacheable");
    };
    // No key was rejected: the reason tells the two outcomes apart
    assert_eq!(non_cacheable.reason, NonCacheableReason::Predicate);
    assert!(tags.is_empty());
}

#[tokio::test]
async fn test_args_declined_by_predicate_are_not_cacheable() {
    // The predicate runs before the extractor: the extractor, which would reject
    // the key, is not asked for one
    let (policy, tags) = Args((42u64,))
        .cache_policy(
            Not::new(Neutral::<Args<(u64,)>>::new()),
            Rejecting::<Args<(u64,)>>::new(),
            None::<NeutralTagExtractor<_>>,
        )
        .await;

    let CachePolicy::NonCacheable(non_cacheable) = policy else {
        panic!("arguments that a predicate declines must not be cacheable");
    };
    assert_eq!(non_cacheable.reason, NonCacheableReason::Predicate);
    assert_eq!(non_cacheable.request.into_inner(), (42,));
    assert!(tags.is_empty());
}

// =============================================================================
// Derived CacheableRequest
// =============================================================================

#[derive(CacheableRequest)]
struct SearchRequest {
    query: String,
    page: u32,
}

#[tokio::test]
async fn test_derived_request_with_rejected_key_is_not_cacheable() {
    let request = SearchRequest {
        query: "rust".into(),
        page: 1,
    };

    let (policy, tags) = request
        .cache_policy(
            Neutral::new(),
            Rejecting::<SearchRequest>::new(),
            None::<NeutralTagExtractor<_>>,
        )
        .await;

    let CachePolicy::NonCacheable(non_cacheable) = policy else {
        panic!("a request with a rejected key must not be cacheable");
    };
    // The request comes back for the upstream
    assert_eq!(non_cacheable.request.query, "rust");
    assert_eq!(non_cacheable.request.page, 1);
    let NonCacheableReason::KeyRejected(rejection) = non_cacheable.reason else {
        panic!("the reason must be the rejected key");
    };
    assert_eq!(rejection.source(), "test");
    assert!(tags.is_empty());
}

#[tokio::test]
async fn test_derived_request_declined_by_predicate_is_not_cacheable() {
    let request = SearchRequest {
        query: "rust".into(),
        page: 1,
    };

    // The predicate runs before the extractor, which would reject the key
    let (policy, tags) = request
        .cache_policy(
            Not::new(Neutral::<SearchRequest>::new()),
            Rejecting::<SearchRequest>::new(),
            None::<NeutralTagExtractor<_>>,
        )
        .await;

    let CachePolicy::NonCacheable(non_cacheable) = policy else {
        panic!("a request that a predicate declines must not be cacheable");
    };
    assert_eq!(non_cacheable.reason, NonCacheableReason::Predicate);
    assert_eq!(non_cacheable.request.query, "rust");
    assert_eq!(non_cacheable.request.page, 1);
    assert!(tags.is_empty());
}
