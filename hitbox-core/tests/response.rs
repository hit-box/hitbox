use std::marker::PhantomData;

use async_trait::async_trait;
use chrono::Utc;
use hitbox_core::tag::{CacheTag, NeutralTagExtractor, TagExtractor};
use hitbox_core::{
    CachePolicy, CacheValue, CacheableResponse, EntityPolicyConfig, ExtractorRejected,
    ExtractorRejection, Neutral, Never, Predicate, PredicateFailed, PredicateFailure,
    PredicateResult, ResponseCachePolicy, check_error,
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

    /// A response that reports an upstream error itself, as an HTTP 5xx does.
    pub fn error() -> Self {
        Self {
            field1: "error".to_owned(),
            field2: 42,
        }
    }
}

impl CacheableResponse for TestResponse {
    type Cached = Self;
    type Subject = Self;
    type IntoCachedFuture = std::future::Ready<CachePolicy<Self::Cached, Self>>;
    type FromCachedFuture = std::future::Ready<Self>;

    async fn cache_policy<P, EP, TE>(
        self,
        predicates: P,
        error_predicates: EP,
        tag_extractor: Option<TE>,
        _config: &EntityPolicyConfig,
    ) -> (ResponseCachePolicy<Self>, Vec<CacheTag>)
    where
        P: Predicate<Subject = Self::Subject> + Send + Sync,
        EP: Predicate<Subject = Self::Subject> + Send + Sync,
        TE: TagExtractor<Subject = Self::Subject> + Send + Sync,
    {
        let response = match check_error(self, &error_predicates).await {
            Ok(response) => response,
            Err(response) => return (ResponseCachePolicy::Error(response), Vec::new()),
        };
        match predicates.check(response).await {
            Ok(PredicateResult::Cacheable(cacheable)) => {
                let (cacheable, tags) = match tag_extractor {
                    Some(te) => match te.extract_tags(cacheable).await {
                        Ok(tagged) => tagged,
                        Err(rejected) => {
                            let (response, _rejection) = rejected.into_parts();
                            return (ResponseCachePolicy::NonCacheable(response), Vec::new());
                        }
                    },
                    None => (cacheable, Vec::new()),
                };
                match cacheable.into_cached().await {
                    CachePolicy::Cacheable(res) => (
                        ResponseCachePolicy::Cacheable(CacheValue::new(
                            res,
                            Some(Utc::now()),
                            Some(Utc::now()),
                        )),
                        tags,
                    ),
                    CachePolicy::NonCacheable(res) => {
                        (ResponseCachePolicy::NonCacheable(res), tags)
                    }
                }
            }
            Ok(PredicateResult::NonCacheable(res)) => {
                (ResponseCachePolicy::NonCacheable(res), Vec::new())
            }
            Err(failed) => (
                ResponseCachePolicy::NonCacheable(failed.into_parts().0),
                Vec::new(),
            ),
        }
    }

    fn is_error(&self) -> bool {
        self.field1 == "error"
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
            Never::new(),
            Some(NeutralTagExtractor::default()),
            &EntityPolicyConfig::default(),
        )
        .await;
    assert!(matches!(policy, (ResponseCachePolicy::Cacheable(_), _)));

    let response: Result<TestResponse, ()> = Err(());
    let policy = response
        .cache_policy(
            NeuralPredicate::new(),
            Never::new(),
            Some(NeutralTagExtractor::default()),
            &EntityPolicyConfig::default(),
        )
        .await;
    // A Rust `Err` is an upstream error: served, not stored
    assert!(matches!(policy, (ResponseCachePolicy::Error(Err(())), _)));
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
            Never::new(),
            Some(RejectingTags::new()),
            &EntityPolicyConfig::default(),
        )
        .await;
    assert!(matches!(policy, ResponseCachePolicy::NonCacheable(42)));
    assert!(tags.is_empty());
}

#[tokio::test]
async fn test_vec_with_rejected_tags_is_not_stored() {
    let (policy, tags) = vec![1u32, 2]
        .cache_policy(
            Neutral::new(),
            Never::new(),
            Some(RejectingTags::new()),
            &EntityPolicyConfig::default(),
        )
        .await;
    assert!(matches!(policy, ResponseCachePolicy::NonCacheable(ref values) if values == &[1, 2]));
    assert!(tags.is_empty());
}

#[tokio::test]
async fn test_result_with_rejected_tags_is_not_stored() {
    let response: Result<TestResponse, ()> = Ok(TestResponse::new());
    let (policy, tags) = response
        .cache_policy(
            NeuralPredicate::new(),
            Never::new(),
            Some(RejectingTags::new()),
            &EntityPolicyConfig::default(),
        )
        .await;
    assert!(matches!(policy, ResponseCachePolicy::NonCacheable(Ok(_))));
    assert!(tags.is_empty());
}

#[tokio::test]
async fn test_response_with_rejected_tags_is_not_stored() {
    let (policy, tags) = TestResponse::new()
        .cache_policy(
            NeuralPredicate::new(),
            Never::new(),
            Some(RejectingTags::new()),
            &EntityPolicyConfig::default(),
        )
        .await;
    assert!(matches!(policy, ResponseCachePolicy::NonCacheable(_)));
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
            Never::new(),
            Some(NeutralTagExtractor::default()),
            &EntityPolicyConfig::default(),
        )
        .await;
    assert!(matches!(policy, ResponseCachePolicy::NonCacheable(42)));
    assert!(tags.is_empty());
}

#[tokio::test]
async fn test_vec_with_failed_predicate_is_not_stored() {
    let (policy, tags) = vec![1u32, 2]
        .cache_policy(
            Failing::new(),
            Never::new(),
            Some(NeutralTagExtractor::default()),
            &EntityPolicyConfig::default(),
        )
        .await;
    assert!(matches!(policy, ResponseCachePolicy::NonCacheable(ref values) if values == &[1, 2]));
    assert!(tags.is_empty());
}

#[tokio::test]
async fn test_result_with_failed_predicate_is_not_stored() {
    let response: Result<u32, ()> = Ok(7);
    let (policy, tags) = response
        .cache_policy(
            Failing::new(),
            Never::new(),
            Some(NeutralTagExtractor::default()),
            &EntityPolicyConfig::default(),
        )
        .await;
    assert!(matches!(policy, ResponseCachePolicy::NonCacheable(Ok(7))));
    assert!(tags.is_empty());
}

// An upstream error is served and not stored; the response predicates do not run

#[tokio::test]
async fn test_scalar_that_error_predicates_match_is_an_error() {
    // `Failing` response predicates would give `NonCacheable`: they do not run
    let (policy, tags) = 42u32
        .cache_policy(
            Failing::new(),
            Neutral::new(),
            Some(NeutralTagExtractor::default()),
            &EntityPolicyConfig::default(),
        )
        .await;
    assert!(matches!(policy, ResponseCachePolicy::Error(42)));
    assert!(tags.is_empty());
}

#[tokio::test]
async fn test_vec_whose_error_predicates_fail_is_an_error() {
    let (policy, tags) = vec![1u32, 2]
        .cache_policy(
            Neutral::new(),
            Failing::new(),
            Some(NeutralTagExtractor::default()),
            &EntityPolicyConfig::default(),
        )
        .await;
    assert!(matches!(policy, ResponseCachePolicy::Error(ref values) if values == &[1, 2]));
    assert!(tags.is_empty());
}

#[tokio::test]
async fn test_response_that_reports_an_error_is_an_error_without_error_predicates() {
    let (policy, _) = TestResponse::error()
        .cache_policy(
            NeuralPredicate::new(),
            Never::new(),
            Some(NeutralTagExtractor::default()),
            &EntityPolicyConfig::default(),
        )
        .await;
    assert!(matches!(policy, ResponseCachePolicy::Error(_)));
}

#[tokio::test]
async fn test_result_whose_ok_reports_an_error_is_an_error() {
    let response: Result<TestResponse, ()> = Ok(TestResponse::error());
    assert!(response.is_error());
    let (policy, _) = response
        .cache_policy(
            NeuralPredicate::new(),
            Never::new(),
            Some(NeutralTagExtractor::default()),
            &EntityPolicyConfig::default(),
        )
        .await;
    assert!(matches!(policy, ResponseCachePolicy::Error(Ok(_))));
}

#[tokio::test]
async fn test_result_that_error_predicates_match_is_an_error() {
    let response: Result<u32, ()> = Ok(7);
    let (policy, _) = response
        .cache_policy(
            Neutral::new(),
            Neutral::new(),
            Some(NeutralTagExtractor::default()),
            &EntityPolicyConfig::default(),
        )
        .await;
    assert!(matches!(policy, ResponseCachePolicy::Error(Ok(7))));
}

#[tokio::test]
async fn test_error_predicates_cannot_turn_a_reported_error_into_a_success() {
    // `Never` matches nothing, the response reports an error itself
    let response = check_error(TestResponse::error(), &Never::new()).await;
    assert!(response.is_err());
    // Without a reported error, `Never` lets the response through
    let response = check_error(TestResponse::new(), &Never::new()).await;
    assert!(response.is_ok());
}

#[tokio::test]
async fn test_never_matches_no_response() {
    let result = Never::default().check(TestResponse::new()).await;
    assert!(matches!(result, Ok(PredicateResult::NonCacheable(_))));
    assert_eq!(format!("{:?}", Never::<TestResponse>::new()), "Never");
}

#[test]
fn test_response_cache_policy_debug_names_the_variant() {
    let cacheable: ResponseCachePolicy<Vec<u32>> =
        ResponseCachePolicy::Cacheable(CacheValue::new(vec![1], None, None));
    assert!(format!("{cacheable:?}").starts_with("Cacheable(CacheValue"));
    let non_cacheable: ResponseCachePolicy<Vec<u32>> = ResponseCachePolicy::NonCacheable(vec![2]);
    assert_eq!(format!("{non_cacheable:?}"), "NonCacheable([2])");
    let error: ResponseCachePolicy<Vec<u32>> = ResponseCachePolicy::Error(vec![3]);
    assert_eq!(format!("{error:?}"), "Error([3])");
}
