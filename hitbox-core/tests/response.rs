use std::marker::PhantomData;

use async_trait::async_trait;
use chrono::Utc;
use hitbox_core::tag::{CacheTag, NeutralTagExtractor, TagExtractor};
use hitbox_core::{
    CachePolicy, CacheValue, CacheableResponse, EntityPolicyConfig, ExtractorRejected,
    ExtractorRejection, Neutral, Predicate, PredicateFailed, PredicateFailure, PredicateResult,
    ResponseCachePolicy,
};

#[derive(Clone, Debug)]
struct TestResponse {
    #[allow(dead_code)]
    field1: String,
    #[allow(dead_code)]
    field2: u8,
}

impl TestResponse {
    pub fn new() -> Self {
        Self {
            field1: "nope".to_owned(),
            field2: 42,
        }
    }
}

impl CacheableResponse for TestResponse {
    type Cached = Self;
    type Subject = Self;
    type IntoCachedFuture = std::future::Ready<CachePolicy<Self::Cached, Self>>;
    type FromCachedFuture = std::future::Ready<Self>;

    async fn cache_policy<P, TE>(
        self,
        predicates: P,
        tag_extractor: Option<TE>,
        _config: &EntityPolicyConfig,
    ) -> (ResponseCachePolicy<Self>, Vec<CacheTag>)
    where
        P: Predicate<Subject = Self::Subject> + Send + Sync,
        TE: TagExtractor<Subject = Self::Subject> + Send + Sync,
    {
        match predicates.check(self).await {
            Ok(PredicateResult::Cacheable(cacheable)) => {
                let (cacheable, tags) = match tag_extractor {
                    Some(te) => match te.extract_tags(cacheable).await {
                        Ok(tagged) => tagged,
                        Err(rejected) => {
                            let (response, _rejection) = rejected.into_parts();
                            return (CachePolicy::NonCacheable(response), Vec::new());
                        }
                    },
                    None => (cacheable, Vec::new()),
                };
                match cacheable.into_cached().await {
                    CachePolicy::Cacheable(res) => (
                        CachePolicy::Cacheable(CacheValue::new(
                            res,
                            Some(Utc::now()),
                            Some(Utc::now()),
                        )),
                        tags,
                    ),
                    CachePolicy::NonCacheable(res) => (CachePolicy::NonCacheable(res), tags),
                }
            }
            Ok(PredicateResult::NonCacheable(res)) => (CachePolicy::NonCacheable(res), Vec::new()),
            Err(failed) => (CachePolicy::NonCacheable(failed.into_parts().0), Vec::new()),
        }
    }

    fn into_cached(self) -> Self::IntoCachedFuture {
        std::future::ready(CachePolicy::Cacheable(self))
    }

    fn from_cached(cached: Self::Cached) -> Self::FromCachedFuture {
        std::future::ready(cached)
    }
}

#[derive(Debug)]
struct NeuralPredicate {}

impl NeuralPredicate {
    fn new() -> Self {
        NeuralPredicate {}
    }
}

#[async_trait]
impl Predicate for NeuralPredicate {
    type Subject = TestResponse;

    async fn check(
        &self,
        subject: Self::Subject,
    ) -> Result<PredicateResult<Self::Subject>, PredicateFailed<Self::Subject>> {
        Ok(PredicateResult::Cacheable(subject))
    }
}

#[tokio::test]
async fn test_cacheable_result() {
    let response: Result<TestResponse, ()> = Ok(TestResponse::new());
    let policy = response
        .cache_policy(
            NeuralPredicate::new(),
            Some(NeutralTagExtractor::default()),
            &EntityPolicyConfig::default(),
        )
        .await;
    dbg!(&policy);

    let response: Result<TestResponse, ()> = Err(());
    let policy = response
        .cache_policy(
            NeuralPredicate::new(),
            Some(NeutralTagExtractor::default()),
            &EntityPolicyConfig::default(),
        )
        .await;
    dbg!(&policy);
}

/// Rejects the tags of each subject: it stands for a tag extractor that got bad input.
struct RejectingTags<S>(PhantomData<fn() -> S>);

impl<S> RejectingTags<S> {
    fn new() -> Self {
        Self(PhantomData)
    }
}

#[async_trait]
impl<S: Send> TagExtractor for RejectingTags<S> {
    type Subject = S;

    async fn extract_tags(&self, subject: S) -> Result<(S, Vec<CacheTag>), ExtractorRejected<S>> {
        Err(ExtractorRejected::new(
            subject,
            ExtractorRejection::new("test", "bad input"),
        ))
    }
}

// A response stored without its tags could not be invalidated by them, so a
// response whose tags are rejected is served and not stored

#[tokio::test]
async fn test_scalar_with_rejected_tags_is_not_stored() {
    let (policy, tags) = 42u32
        .cache_policy(
            Neutral::new(),
            Some(RejectingTags::new()),
            &EntityPolicyConfig::default(),
        )
        .await;
    assert!(matches!(policy, CachePolicy::NonCacheable(42)));
    assert!(tags.is_empty());
}

#[tokio::test]
async fn test_vec_with_rejected_tags_is_not_stored() {
    let (policy, tags) = vec![1u32, 2]
        .cache_policy(
            Neutral::new(),
            Some(RejectingTags::new()),
            &EntityPolicyConfig::default(),
        )
        .await;
    assert!(matches!(policy, CachePolicy::NonCacheable(ref values) if values == &[1, 2]));
    assert!(tags.is_empty());
}

#[tokio::test]
async fn test_result_with_rejected_tags_is_not_stored() {
    let response: Result<TestResponse, ()> = Ok(TestResponse::new());
    let (policy, tags) = response
        .cache_policy(
            NeuralPredicate::new(),
            Some(RejectingTags::new()),
            &EntityPolicyConfig::default(),
        )
        .await;
    assert!(matches!(policy, CachePolicy::NonCacheable(Ok(_))));
    assert!(tags.is_empty());
}

#[tokio::test]
async fn test_response_with_rejected_tags_is_not_stored() {
    let (policy, tags) = TestResponse::new()
        .cache_policy(
            NeuralPredicate::new(),
            Some(RejectingTags::new()),
            &EntityPolicyConfig::default(),
        )
        .await;
    assert!(matches!(policy, CachePolicy::NonCacheable(_)));
    assert!(tags.is_empty());
}

/// Fails on each subject: it stands for a response predicate that cannot read the
/// response, such as a jq predicate on an HTML error page.
struct Failing<S>(PhantomData<fn() -> S>);

impl<S> Failing<S> {
    fn new() -> Self {
        Self(PhantomData)
    }
}

#[async_trait]
impl<S: Send> Predicate for Failing<S> {
    type Subject = S;

    async fn check(&self, subject: S) -> Result<PredicateResult<S>, PredicateFailed<S>> {
        Err(PredicateFailed::new(
            subject,
            PredicateFailure::new("test", "bad input"),
        ))
    }
}

// A response that a predicate cannot evaluate is served and not stored

#[tokio::test]
async fn test_scalar_with_failed_predicate_is_not_stored() {
    let (policy, tags) = 42u32
        .cache_policy(
            Failing::new(),
            Some(NeutralTagExtractor::default()),
            &EntityPolicyConfig::default(),
        )
        .await;
    assert!(matches!(policy, CachePolicy::NonCacheable(42)));
    assert!(tags.is_empty());
}

#[tokio::test]
async fn test_vec_with_failed_predicate_is_not_stored() {
    let (policy, tags) = vec![1u32, 2]
        .cache_policy(
            Failing::new(),
            Some(NeutralTagExtractor::default()),
            &EntityPolicyConfig::default(),
        )
        .await;
    assert!(matches!(policy, CachePolicy::NonCacheable(ref values) if values == &[1, 2]));
    assert!(tags.is_empty());
}

#[tokio::test]
async fn test_result_with_failed_predicate_is_not_stored() {
    let response: Result<u32, ()> = Ok(7);
    let (policy, tags) = response
        .cache_policy(
            Failing::new(),
            Some(NeutralTagExtractor::default()),
            &EntityPolicyConfig::default(),
        )
        .await;
    assert!(matches!(policy, CachePolicy::NonCacheable(Ok(7))));
    assert!(tags.is_empty());
}
