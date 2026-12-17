//! Integration tests for `Args` and a derived request as a `CacheableRequest`,
//! and for a derived `CacheableResponse`.
//!
//! `#[cached]` always passes `Neutral` predicates and `FnExtractor`, and neither
//! makes a request non-cacheable. These tests call `cache_policy` directly to
//! reach the non-cacheable outcomes and the upstream error of a response.

use std::marker::PhantomData;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use hitbox::predicate::{
    Neutral, Not, Predicate, PredicateFailed, PredicateFailure, PredicateResult,
};
use hitbox::tag::{ExtractorExt, NeutralTagExtractor};
use hitbox::{
    CachePolicy, CacheableRequest, CacheableResponse, EntityPolicyConfig, Extractor,
    ExtractorRejected, ExtractorRejection, KeyParts, NonCacheableReason, ResponseCachePolicy,
};
use hitbox_derive::{CacheableRequest, CacheableResponse};
use hitbox_fn::{Args, FnExtractor};
use serde::{Deserialize, Serialize};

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

/// Gives each subject an empty key.
struct Accepting<S>(PhantomData<fn() -> S>);

impl<S> Accepting<S> {
    fn new() -> Self {
        Self(PhantomData)
    }
}

#[async_trait]
impl<S> Extractor for Accepting<S>
where
    S: Send,
{
    type Subject = S;

    async fn get(&self, subject: S) -> Result<KeyParts<S>, ExtractorRejected<S>> {
        Ok(KeyParts::new(subject))
    }
}

/// Gives each subject an empty key and counts its calls.
struct CountingExtractor<S> {
    calls: Arc<AtomicUsize>,
    _subject: PhantomData<fn() -> S>,
}

impl<S> CountingExtractor<S> {
    fn new(calls: Arc<AtomicUsize>) -> Self {
        Self {
            calls,
            _subject: PhantomData,
        }
    }
}

#[async_trait]
impl<S> Extractor for CountingExtractor<S>
where
    S: Send,
{
    type Subject = S;

    async fn get(&self, subject: S) -> Result<KeyParts<S>, ExtractorRejected<S>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(KeyParts::new(subject))
    }
}

// =============================================================================
// Test predicates
// =============================================================================

/// Fails on each subject: it stands for a predicate that cannot evaluate its
/// input, such as a jq predicate on a body that is not JSON.
struct Failing<S>(PhantomData<fn() -> S>);

impl<S> Failing<S> {
    fn new() -> Self {
        Self(PhantomData)
    }
}

#[async_trait]
impl<S> Predicate for Failing<S>
where
    S: Send,
{
    type Subject = S;

    async fn check(&self, subject: S) -> Result<PredicateResult<S>, PredicateFailed<S>> {
        Err(PredicateFailed::new(
            subject,
            PredicateFailure::new("test", "cannot evaluate"),
        ))
    }
}

/// Matches each subject and counts its calls.
struct CountingPredicate<S> {
    calls: Arc<AtomicUsize>,
    _subject: PhantomData<fn() -> S>,
}

impl<S> CountingPredicate<S> {
    fn new(calls: Arc<AtomicUsize>) -> Self {
        Self {
            calls,
            _subject: PhantomData,
        }
    }
}

#[async_trait]
impl<S> Predicate for CountingPredicate<S>
where
    S: Send,
{
    type Subject = S;

    async fn check(&self, subject: S) -> Result<PredicateResult<S>, PredicateFailed<S>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(PredicateResult::Match(subject))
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
// Rejected tags
// =============================================================================

// Without its tags, the read could not see that the entry was invalidated

#[tokio::test]
async fn test_zero_args_with_rejected_tags_are_not_cacheable() {
    let (policy, tags) = Args(())
        .cache_policy(
            Neutral::new(),
            Accepting::<Args<()>>::new(),
            Some(Rejecting::<Args<()>>::new().into_tag_extractor()),
        )
        .await;

    let CachePolicy::NonCacheable(non_cacheable) = policy else {
        panic!("arguments with rejected tags must not be cacheable");
    };
    let NonCacheableReason::TagRejected(rejection) = non_cacheable.reason else {
        panic!("the reason must be the rejected tags");
    };
    assert_eq!(rejection.source(), "test");
    assert!(tags.is_empty());
}

#[tokio::test]
async fn test_args_with_rejected_tags_are_not_cacheable() {
    let (policy, tags) = Args((42u64,))
        .cache_policy(
            Neutral::new(),
            Accepting::<Args<(u64,)>>::new(),
            Some(Rejecting::<Args<(u64,)>>::new().into_tag_extractor()),
        )
        .await;

    let CachePolicy::NonCacheable(non_cacheable) = policy else {
        panic!("arguments with rejected tags must not be cacheable");
    };
    // The arguments come back, so the function can still be called
    assert_eq!(non_cacheable.request.into_inner(), (42,));
    let NonCacheableReason::TagRejected(rejection) = non_cacheable.reason else {
        panic!("the reason must be the rejected tags");
    };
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

// A request that a predicate declines or cannot evaluate bypasses the cache, so
// the extractor must not build a key for it

#[tokio::test]
async fn test_zero_args_declined_by_predicate_skip_the_extractor() {
    let extractions = Arc::new(AtomicUsize::new(0));

    let (policy, tags) = Args(())
        .cache_policy(
            Not::new(Neutral::<Args<()>>::new()),
            CountingExtractor::<Args<()>>::new(Arc::clone(&extractions)),
            None::<NeutralTagExtractor<_>>,
        )
        .await;

    assert_eq!(
        extractions.load(Ordering::SeqCst),
        0,
        "no key must be built"
    );
    let CachePolicy::NonCacheable(non_cacheable) = policy else {
        panic!("arguments that a predicate declines must not be cacheable");
    };
    assert_eq!(non_cacheable.reason, NonCacheableReason::Predicate);
    assert!(tags.is_empty());
}

#[tokio::test]
async fn test_args_declined_by_predicate_skip_the_extractor() {
    let extractions = Arc::new(AtomicUsize::new(0));

    let (policy, tags) = Args((42u64,))
        .cache_policy(
            Not::new(Neutral::<Args<(u64,)>>::new()),
            CountingExtractor::<Args<(u64,)>>::new(Arc::clone(&extractions)),
            None::<NeutralTagExtractor<_>>,
        )
        .await;

    assert_eq!(
        extractions.load(Ordering::SeqCst),
        0,
        "no key must be built"
    );
    let CachePolicy::NonCacheable(non_cacheable) = policy else {
        panic!("arguments that a predicate declines must not be cacheable");
    };
    assert_eq!(non_cacheable.reason, NonCacheableReason::Predicate);
    assert_eq!(non_cacheable.request.into_inner(), (42,));
    assert!(tags.is_empty());
}

// =============================================================================
// Failed predicate
// =============================================================================

// A failure is not a "yes": the arguments go to the function, and the cache is
// not read or written

#[tokio::test]
async fn test_zero_args_with_failed_predicate_are_not_cacheable() {
    let extractions = Arc::new(AtomicUsize::new(0));

    let (policy, tags) = Args(())
        .cache_policy(
            Failing::<Args<()>>::new(),
            CountingExtractor::<Args<()>>::new(Arc::clone(&extractions)),
            None::<NeutralTagExtractor<_>>,
        )
        .await;

    assert_eq!(
        extractions.load(Ordering::SeqCst),
        0,
        "no key must be built"
    );
    let CachePolicy::NonCacheable(non_cacheable) = policy else {
        panic!("arguments that a predicate cannot evaluate must not be cacheable");
    };
    // The failure is kept apart from a "no" and from a rejected key
    assert_eq!(
        non_cacheable.reason,
        NonCacheableReason::PredicateFailed(PredicateFailure::new("test", "cannot evaluate"))
    );
    assert!(tags.is_empty());
}

#[tokio::test]
async fn test_args_with_failed_predicate_are_not_cacheable() {
    let extractions = Arc::new(AtomicUsize::new(0));

    let (policy, tags) = Args((42u64,))
        .cache_policy(
            Failing::<Args<(u64,)>>::new(),
            CountingExtractor::<Args<(u64,)>>::new(Arc::clone(&extractions)),
            None::<NeutralTagExtractor<_>>,
        )
        .await;

    assert_eq!(
        extractions.load(Ordering::SeqCst),
        0,
        "no key must be built"
    );
    let CachePolicy::NonCacheable(non_cacheable) = policy else {
        panic!("arguments that a predicate cannot evaluate must not be cacheable");
    };
    assert_eq!(
        non_cacheable.reason,
        NonCacheableReason::PredicateFailed(PredicateFailure::new("test", "cannot evaluate"))
    );
    // The arguments come back, so the function can still be called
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
async fn test_derived_request_with_rejected_tags_is_not_cacheable() {
    let request = SearchRequest {
        query: "rust".into(),
        page: 1,
    };

    let (policy, tags) = request
        .cache_policy(
            Neutral::new(),
            Accepting::<SearchRequest>::new(),
            Some(Rejecting::<SearchRequest>::new().into_tag_extractor()),
        )
        .await;

    let CachePolicy::NonCacheable(non_cacheable) = policy else {
        panic!("a request with rejected tags must not be cacheable");
    };
    assert_eq!(non_cacheable.request.query, "rust");
    let NonCacheableReason::TagRejected(rejection) = non_cacheable.reason else {
        panic!("the reason must be the rejected tags");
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

#[tokio::test]
async fn test_derived_request_declined_by_predicate_skips_the_extractor() {
    let extractions = Arc::new(AtomicUsize::new(0));
    let request = SearchRequest {
        query: "rust".into(),
        page: 1,
    };

    let (policy, tags) = request
        .cache_policy(
            Not::new(Neutral::<SearchRequest>::new()),
            CountingExtractor::<SearchRequest>::new(Arc::clone(&extractions)),
            None::<NeutralTagExtractor<_>>,
        )
        .await;

    assert_eq!(
        extractions.load(Ordering::SeqCst),
        0,
        "no key must be built"
    );
    let CachePolicy::NonCacheable(non_cacheable) = policy else {
        panic!("a request that a predicate declines must not be cacheable");
    };
    assert_eq!(non_cacheable.reason, NonCacheableReason::Predicate);
    assert!(tags.is_empty());
}

#[tokio::test]
async fn test_derived_request_with_failed_predicate_is_not_cacheable() {
    let extractions = Arc::new(AtomicUsize::new(0));
    let request = SearchRequest {
        query: "rust".into(),
        page: 1,
    };

    let (policy, tags) = request
        .cache_policy(
            Failing::<SearchRequest>::new(),
            CountingExtractor::<SearchRequest>::new(Arc::clone(&extractions)),
            None::<NeutralTagExtractor<_>>,
        )
        .await;

    assert_eq!(
        extractions.load(Ordering::SeqCst),
        0,
        "no key must be built"
    );
    let CachePolicy::NonCacheable(non_cacheable) = policy else {
        panic!("a request that a predicate cannot evaluate must not be cacheable");
    };
    assert_eq!(
        non_cacheable.reason,
        NonCacheableReason::PredicateFailed(PredicateFailure::new("test", "cannot evaluate"))
    );
    // The request comes back for the upstream
    assert_eq!(non_cacheable.request.query, "rust");
    assert_eq!(non_cacheable.request.page, 1);
    assert!(tags.is_empty());
}

// =============================================================================
// Derived CacheableResponse: upstream errors
// =============================================================================

// The error predicates run first. An error is served and not stored, and the
// response predicates are not asked about it; a response that is not an error
// goes on to them.

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, CacheableResponse)]
struct Quote {
    symbol: String,
    price: u64,
}

fn quote() -> Quote {
    Quote {
        symbol: "HBX".into(),
        price: 42,
    }
}

/// A skipped field gives the response a separate cached type.
#[derive(Debug, PartialEq, Serialize, Deserialize, CacheableResponse)]
struct SignedQuote {
    symbol: String,
    price: u64,
    #[cacheable_response(skip)]
    signature: Option<String>,
}

fn signed_quote() -> SignedQuote {
    SignedQuote {
        symbol: "HBX".into(),
        price: 42,
        signature: Some("signed".into()),
    }
}

#[tokio::test]
async fn test_derived_response_matched_by_error_predicate_is_an_error() {
    let error_checks = Arc::new(AtomicUsize::new(0));
    let response_checks = Arc::new(AtomicUsize::new(0));

    let (policy, tags) = quote()
        .cache_policy(
            CountingPredicate::<Quote>::new(Arc::clone(&response_checks)),
            CountingPredicate::<Quote>::new(Arc::clone(&error_checks)),
            None::<NeutralTagExtractor<_>>,
            &EntityPolicyConfig::default(),
        )
        .await;

    assert_eq!(error_checks.load(Ordering::SeqCst), 1);
    assert_eq!(
        response_checks.load(Ordering::SeqCst),
        0,
        "an error must not reach the response predicates"
    );
    let ResponseCachePolicy::Error(response) = policy else {
        panic!("a response that the error predicates match must be an error");
    };
    // The error is served as the upstream returned it
    assert_eq!(response, quote());
    assert!(tags.is_empty());
}

#[tokio::test]
async fn test_derived_response_with_failed_error_predicate_is_an_error() {
    let response_checks = Arc::new(AtomicUsize::new(0));

    let (policy, tags) = quote()
        .cache_policy(
            CountingPredicate::<Quote>::new(Arc::clone(&response_checks)),
            Failing::<Quote>::new(),
            None::<NeutralTagExtractor<_>>,
            &EntityPolicyConfig::default(),
        )
        .await;

    assert_eq!(
        response_checks.load(Ordering::SeqCst),
        0,
        "an error must not reach the response predicates"
    );
    // A response that the error predicates cannot evaluate is not stored
    let ResponseCachePolicy::Error(response) = policy else {
        panic!("a response that the error predicates cannot evaluate must be an error");
    };
    assert_eq!(response, quote());
    assert!(tags.is_empty());
}

#[tokio::test]
async fn test_derived_response_not_matched_by_error_predicate_is_stored() {
    let error_checks = Arc::new(AtomicUsize::new(0));
    let response_checks = Arc::new(AtomicUsize::new(0));

    let (policy, tags) = quote()
        .cache_policy(
            CountingPredicate::<Quote>::new(Arc::clone(&response_checks)),
            Not::new(CountingPredicate::<Quote>::new(Arc::clone(&error_checks))),
            None::<NeutralTagExtractor<_>>,
            &EntityPolicyConfig::default(),
        )
        .await;

    assert_eq!(error_checks.load(Ordering::SeqCst), 1);
    assert_eq!(response_checks.load(Ordering::SeqCst), 1);
    let ResponseCachePolicy::Cacheable(value) = policy else {
        panic!("a response that is not an error and that the predicates accept must be stored");
    };
    assert_eq!(value.into_inner(), quote());
    assert!(tags.is_empty());
}

#[tokio::test]
async fn test_derived_response_with_skipped_field_matched_by_error_predicate_is_an_error() {
    let error_checks = Arc::new(AtomicUsize::new(0));
    let response_checks = Arc::new(AtomicUsize::new(0));

    let (policy, tags) = signed_quote()
        .cache_policy(
            CountingPredicate::<SignedQuote>::new(Arc::clone(&response_checks)),
            CountingPredicate::<SignedQuote>::new(Arc::clone(&error_checks)),
            None::<NeutralTagExtractor<_>>,
            &EntityPolicyConfig::default(),
        )
        .await;

    assert_eq!(error_checks.load(Ordering::SeqCst), 1);
    assert_eq!(
        response_checks.load(Ordering::SeqCst),
        0,
        "an error must not reach the response predicates"
    );
    let ResponseCachePolicy::Error(response) = policy else {
        panic!("a response that the error predicates match must be an error");
    };
    // The skipped field is served too: only a stored entry drops it
    assert_eq!(response, signed_quote());
    assert!(tags.is_empty());
}

#[tokio::test]
async fn test_derived_response_with_skipped_field_and_failed_error_predicate_is_an_error() {
    let response_checks = Arc::new(AtomicUsize::new(0));

    let (policy, tags) = signed_quote()
        .cache_policy(
            CountingPredicate::<SignedQuote>::new(Arc::clone(&response_checks)),
            Failing::<SignedQuote>::new(),
            None::<NeutralTagExtractor<_>>,
            &EntityPolicyConfig::default(),
        )
        .await;

    assert_eq!(
        response_checks.load(Ordering::SeqCst),
        0,
        "an error must not reach the response predicates"
    );
    let ResponseCachePolicy::Error(response) = policy else {
        panic!("a response that the error predicates cannot evaluate must be an error");
    };
    assert_eq!(response, signed_quote());
    assert!(tags.is_empty());
}

#[tokio::test]
async fn test_derived_response_with_skipped_field_not_matched_by_error_predicate_is_stored() {
    let error_checks = Arc::new(AtomicUsize::new(0));
    let response_checks = Arc::new(AtomicUsize::new(0));

    let (policy, tags) = signed_quote()
        .cache_policy(
            CountingPredicate::<SignedQuote>::new(Arc::clone(&response_checks)),
            Not::new(CountingPredicate::<SignedQuote>::new(Arc::clone(
                &error_checks,
            ))),
            None::<NeutralTagExtractor<_>>,
            &EntityPolicyConfig::default(),
        )
        .await;

    assert_eq!(error_checks.load(Ordering::SeqCst), 1);
    assert_eq!(response_checks.load(Ordering::SeqCst), 1);
    let ResponseCachePolicy::Cacheable(value) = policy else {
        panic!("a response that is not an error and that the predicates accept must be stored");
    };
    let cached = value.into_inner();
    assert_eq!(cached.symbol, "HBX");
    assert_eq!(cached.price, 42);
    assert!(tags.is_empty());
}
