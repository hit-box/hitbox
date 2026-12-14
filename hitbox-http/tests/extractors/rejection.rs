//! An extractor that cannot build a correct key rejects it, and the request is not
//! cached.

use std::io::{Error, ErrorKind};
use std::marker::PhantomData;

use async_trait::async_trait;
use bytes::Bytes;
use futures::stream::{self, Iter};
use hitbox::predicate::{Neutral, Never, Not};
use hitbox::tag::{CacheTag, ExtractorExt, NeutralTagExtractor, TagExtractor};
use hitbox::{
    CacheKey, CachePolicy, CacheableRequest, CacheableResponse, EntityPolicyConfig, Extractor,
    ExtractorRejected, ExtractorRejection, NonCacheableReason, ResponseCachePolicy,
};
use hitbox_http::extractors::NeutralExtractor;
use hitbox_http::extractors::body::{BodyConfig, BodyExtractor};
use hitbox_http::extractors::header::HeaderExtractor;
use hitbox_http::extractors::path::PathExtractor;
use hitbox_http::extractors::query::{NameSelector, QueryConfig, QueryExtractor};
use hitbox_http::{
    BufferedBody, CacheableHttpRequest, CacheableHttpResponse, PartialBufferedBody, Remaining,
};
use http::{Request, Response};
use http_body::Frame;
use http_body_util::{BodyExt, Empty, Full, StreamBody};

type FailingBody = StreamBody<Iter<std::vec::IntoIter<Result<Frame<Bytes>, Error>>>>;

/// A request whose body gives one chunk and then fails.
fn request_with_failing_body() -> CacheableHttpRequest<FailingBody> {
    let frames = vec![
        Ok(Frame::data(Bytes::from_static(b"partial"))),
        Err(Error::new(ErrorKind::ConnectionReset, "connection reset")),
    ];
    let request = Request::builder()
        .method("POST")
        .uri("/upload")
        .body(BufferedBody::Passthrough(StreamBody::new(stream::iter(
            frames,
        ))))
        .unwrap();
    CacheableHttpRequest::from_request(request)
}

#[tokio::test]
async fn body_that_fails_to_read_rejects_the_key() {
    let extractor = NeutralExtractor::new().body(BodyConfig::new().hash());

    let rejected = extractor
        .get(request_with_failing_body())
        .await
        .expect_err("a body that failed to read has no key");

    let (request, rejection) = rejected.into_parts();
    assert_eq!(rejection.source(), "body");
    // The message names the cause, so a dropped connection differs from a size limit
    assert!(
        rejection
            .message()
            .starts_with("the request body failed to read: ")
    );
    assert!(rejection.message().contains("connection reset"));

    // The request comes back for the upstream: its head, and the body as the stream
    // gave it, the bytes read and then the error
    let request = request.into_request();
    assert_eq!(request.method(), "POST");
    assert_eq!(request.uri().path(), "/upload");
    let mut body = request.into_body();
    let read = body.frame().await.unwrap().unwrap().into_data().unwrap();
    assert_eq!(read, Bytes::from_static(b"partial"));
    assert!(body.frame().await.unwrap().is_err());
}

#[tokio::test]
async fn outer_extractor_passes_the_rejection_on() {
    let extractor = NeutralExtractor::new()
        .body(BodyConfig::new().hash())
        .header("x-tenant");

    let rejected = extractor
        .get(request_with_failing_body())
        .await
        .unwrap_err();

    assert_eq!(rejected.rejection().source(), "body");
}

#[tokio::test]
async fn request_with_a_rejected_key_is_not_cacheable() {
    let extractor = NeutralExtractor::new().body(BodyConfig::new().hash());

    let (policy, tags) = request_with_failing_body()
        .cache_policy(Neutral::new(), extractor, None::<NeutralTagExtractor<_>>)
        .await;

    let CachePolicy::NonCacheable(non_cacheable) = policy else {
        panic!("a request with a rejected key must not be cacheable");
    };
    let NonCacheableReason::KeyRejected(rejection) = non_cacheable.reason else {
        panic!("the reason must be the rejected key");
    };
    assert_eq!(rejection.source(), "body");
    assert!(tags.is_empty());
}

#[tokio::test]
async fn request_with_rejected_tags_is_not_cacheable() {
    // The key needs no body; the request tags read it, and the body fails
    let tags_from_body = NeutralExtractor::new()
        .body(BodyConfig::new().hash())
        .into_tag_extractor();

    let (policy, tags) = request_with_failing_body()
        .cache_policy(
            Neutral::new(),
            NeutralExtractor::new(),
            Some(tags_from_body),
        )
        .await;

    let CachePolicy::NonCacheable(non_cacheable) = policy else {
        panic!("a request with rejected tags must not be cacheable");
    };
    let NonCacheableReason::TagRejected(rejection) = non_cacheable.reason else {
        panic!("the reason must be the rejected tags");
    };
    assert_eq!(rejection.source(), "body");
    assert!(tags.is_empty());
    // The request comes back for the upstream
    assert_eq!(non_cacheable.request.into_request().uri().path(), "/upload");
}

fn request_with_uri(uri: &str) -> CacheableHttpRequest<Empty<Bytes>> {
    let request = Request::builder()
        .uri(uri)
        .body(BufferedBody::Passthrough(Empty::new()))
        .unwrap();
    CacheableHttpRequest::from_request(request)
}

#[tokio::test]
async fn selected_query_value_that_is_not_utf8_is_keyed_as_bytes() {
    // A lossy reading would give `%FF` and `%FE` one key. The values keep their
    // bytes, and every value of a repeated name counts
    let mut keys = Vec::new();
    for uri in ["/search?q=%FF", "/search?q=%FE", "/search?q=rust&q=%C3%28"] {
        let parts = NeutralExtractor::new()
            .query("q")
            .get(request_with_uri(uri))
            .await
            .unwrap_or_else(|_| panic!("{uri} has a key"));
        let (_, key) = parts.into_cache_key();
        keys.push(key);
    }
    let values = |key: &CacheKey| -> Vec<Vec<u8>> {
        key.parts()
            .filter_map(|part| part.value().map(<[u8]>::to_vec))
            .collect()
    };
    assert_eq!(values(&keys[0]), [b"\xff".to_vec()]);
    assert_eq!(values(&keys[1]), [b"\xfe".to_vec()]);
    assert_eq!(values(&keys[2]), [b"rust".to_vec(), b"\xc3(".to_vec()]);
    assert_ne!(keys[0], keys[1]);
}

#[tokio::test]
async fn selected_query_name_that_is_not_utf8_rejects_the_key() {
    // A prefix selects names, so a name can hold the bytes. Names are text
    let uri = "/search?filter%FF=1";
    let rejected = NeutralExtractor::new()
        .query(QueryConfig::name(NameSelector::starts("filter")))
        .get(request_with_uri(uri))
        .await
        .expect_err("a selected name that is not UTF-8 has no key");

    let (request, rejection) = rejected.into_parts();
    assert_eq!(rejection.source(), "query");
    assert_eq!(
        rejection.message(),
        "a selected query parameter name is not UTF-8 after percent-decoding"
    );
    // The request comes back unchanged for the upstream
    assert_eq!(request.into_request().uri(), uri);
}

#[tokio::test]
async fn query_parameter_that_is_not_selected_does_not_reject_the_key() {
    let extractor = NeutralExtractor::new().query("q");

    for uri in [
        "/search?q=rust&lang=%C3%28",
        "/search?q=rust&%FF=1",
        "/search?%FF=1&q=rust",
    ] {
        let (_, key) = extractor
            .get(request_with_uri(uri))
            .await
            .expect("the selected parameter is UTF-8")
            .into_cache_key();
        let parts: Vec<_> = key.parts().map(|p| (p.key(), p.value_str())).collect();
        assert_eq!(parts, [("q", Some("rust"))], "{uri}");
    }
}

#[tokio::test]
async fn query_with_nested_or_repeated_names_is_not_rejected() {
    let extractor = NeutralExtractor::new().query("q");

    for uri in [
        "/search?q=rust&x[a][b][c][d][e][f]=1",
        "/search?q=rust&page[number]=2",
        "/search?q=rust&tag=a&tag=b",
        "/search?q=rust&[]",
    ] {
        let parts = extractor
            .get(request_with_uri(uri))
            .await
            .unwrap_or_else(|_| panic!("{uri} has a key"));
        let (_, key) = parts.into_cache_key();
        let q: Vec<_> = key.parts().filter(|part| part.key() == "q").collect();
        assert_eq!(q.len(), 1, "{uri}");
        assert_eq!(q[0].value_str(), Some("rust"), "{uri}");
    }
}

#[tokio::test]
async fn request_without_a_query_is_not_rejected() {
    let extractor = NeutralExtractor::new().query("q");

    let parts = extractor
        .get(request_with_uri("/search"))
        .await
        .expect("a request without a query has a key");

    let (_, key) = parts.into_cache_key();
    assert!(key.parts().all(|part| part.key() != "q"));
}

#[tokio::test]
async fn request_with_a_key_is_cacheable() {
    let extractor = NeutralExtractor::new().query("q");

    let (policy, tags) = request_with_uri("/search?q=rust")
        .cache_policy(Neutral::new(), extractor, None::<NeutralTagExtractor<_>>)
        .await;

    let CachePolicy::Cacheable(cacheable) = policy else {
        panic!("a request with a key that no predicate declines must be cacheable");
    };
    let parts: Vec<_> = cacheable.key.parts().collect();
    assert_eq!(parts.len(), 1);
    assert_eq!(parts[0].key(), "q");
    assert_eq!(parts[0].value_str(), Some("rust"));
    assert_eq!(cacheable.request.into_request().uri(), "/search?q=rust");
    assert!(tags.is_empty());
}

#[tokio::test]
async fn request_that_a_predicate_declines_is_not_cacheable() {
    let extractor = NeutralExtractor::new().query("q");
    let declines = Not::new(Neutral::<CacheableHttpRequest<Empty<Bytes>>>::new());

    let (policy, tags) = request_with_uri("/search?q=rust")
        .cache_policy(declines, extractor, None::<NeutralTagExtractor<_>>)
        .await;

    let CachePolicy::NonCacheable(non_cacheable) = policy else {
        panic!("a request that a predicate declines must not be cacheable");
    };
    assert_eq!(non_cacheable.reason, NonCacheableReason::Predicate);
    // The request comes back unchanged for the upstream
    assert_eq!(non_cacheable.request.into_request().uri(), "/search?q=rust");
    assert!(tags.is_empty());
}

#[tokio::test]
async fn predicate_that_declines_runs_before_an_extractor_that_rejects() {
    // The path does not match the extractor's pattern, which would reject the key
    let extractor = NeutralExtractor::new().path("/orders/{id}");
    let declines = Not::new(Neutral::<CacheableHttpRequest<Empty<Bytes>>>::new());

    let (policy, _tags) = request_with_uri("/health")
        .cache_policy(declines, extractor, None::<NeutralTagExtractor<_>>)
        .await;

    let CachePolicy::NonCacheable(non_cacheable) = policy else {
        panic!("a request that a predicate declines must not be cacheable");
    };
    // The predicate turned it away, so it is not reported as a rejected key
    assert_eq!(non_cacheable.reason, NonCacheableReason::Predicate);
}

#[tokio::test]
async fn predicate_that_declines_leaves_the_body_unread() {
    let extractor = NeutralExtractor::new().body(BodyConfig::new().hash());
    let declines = Not::new(Neutral::<CacheableHttpRequest<FailingBody>>::new());

    let (policy, _tags) = request_with_failing_body()
        .cache_policy(declines, extractor, None::<NeutralTagExtractor<_>>)
        .await;

    let CachePolicy::NonCacheable(non_cacheable) = policy else {
        panic!("a request that a predicate declines must not be cacheable");
    };
    assert_eq!(non_cacheable.reason, NonCacheableReason::Predicate);
    // The body extractor did not run: the upstream gets the body from its start
    let mut body = non_cacheable.request.into_request().into_body();
    let first = body.frame().await.unwrap().unwrap().into_data().unwrap();
    assert_eq!(first, Bytes::from_static(b"partial"));
}

#[tokio::test]
async fn path_that_does_not_match_rejects_the_key() {
    let extractor = NeutralExtractor::new().path("/orders/{id}");

    let (policy, tags) = request_with_uri("/orders")
        .cache_policy(Neutral::new(), extractor, None::<NeutralTagExtractor<_>>)
        .await;

    let CachePolicy::NonCacheable(non_cacheable) = policy else {
        panic!("a path that does not match must not be cacheable");
    };
    let NonCacheableReason::KeyRejected(rejection) = non_cacheable.reason else {
        panic!("the reason must be the rejected key");
    };
    assert_eq!(rejection.source(), "path");
    assert_eq!(
        rejection.message(),
        "the request path does not match the path pattern `/orders/{id}`"
    );
    assert!(tags.is_empty());
    assert_eq!(non_cacheable.request.into_request().uri(), "/orders");
}

#[tokio::test]
async fn body_whose_error_was_already_yielded_rejects_the_key_without_a_cause() {
    // The read error was taken before the extractor ran: no cause is left to name
    let body: BufferedBody<FailingBody> = BufferedBody::Partial(PartialBufferedBody::new(
        Some(Bytes::from_static(b"partial")),
        Remaining::Error(None),
    ));
    let request = Request::builder()
        .method("POST")
        .uri("/upload")
        .body(body)
        .unwrap();
    let extractor = NeutralExtractor::new().body(BodyConfig::new().hash());

    let rejected = extractor
        .get(CacheableHttpRequest::from_request(request))
        .await
        .expect_err("a body that failed to read has no key");

    let (request, rejection) = rejected.into_parts();
    assert_eq!(rejection.source(), "body");
    assert_eq!(rejection.message(), "the request body failed to read");

    // The request comes back for the upstream with the bytes that were buffered
    let mut body = request.into_request().into_body();
    let frame = body.frame().await.unwrap().unwrap();
    assert_eq!(frame.into_data().unwrap(), Bytes::from_static(b"partial"));
    assert!(body.frame().await.is_none());
}

/// Rejects the tags of each subject: it stands for a tag extractor that got bad input.
struct RejectingTags<S>(PhantomData<fn() -> S>);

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

#[tokio::test]
async fn response_with_rejected_tags_is_not_stored() {
    // Stored without its tags, the entry could not be invalidated by them
    let response = Response::builder()
        .status(200)
        .body(BufferedBody::Passthrough(Full::new(Bytes::from_static(
            b"body",
        ))))
        .unwrap();

    let (policy, tags) = CacheableHttpResponse::from_response(response)
        .cache_policy(
            Neutral::new(),
            Never::new(),
            Some(RejectingTags(PhantomData)),
            &EntityPolicyConfig::default(),
        )
        .await;

    let ResponseCachePolicy::NonCacheable(response) = policy else {
        panic!("a response with rejected tags must not be stored");
    };
    // The response is still served as it came
    assert_eq!(response.into_response().status(), 200);
    assert!(tags.is_empty());
}
