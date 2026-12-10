//! An extractor that cannot build a correct key rejects it, and the request is not
//! cached.

use std::io::{Error, ErrorKind};

use bytes::Bytes;
use futures::stream::{self, Iter};
use hitbox::predicate::Neutral;
use hitbox::tag::NeutralTagExtractor;
use hitbox::{CachePolicy, CacheableRequest, Extractor, NonCacheableReason};
use hitbox_http::extractors::NeutralExtractor;
use hitbox_http::extractors::body::{BodyConfig, BodyExtractor};
use hitbox_http::extractors::header::HeaderExtractor;
use hitbox_http::extractors::query::QueryExtractor;
use hitbox_http::{BufferedBody, CacheableHttpRequest};
use http::Request;
use http_body::Frame;
use http_body_util::{BodyExt, Empty, StreamBody};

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

    // The request comes back for the upstream: its head, and the body in its error
    // state
    let request = request.into_request();
    assert_eq!(request.method(), "POST");
    assert_eq!(request.uri().path(), "/upload");
    let mut body = request.into_body();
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

fn request_with_uri(uri: &str) -> CacheableHttpRequest<Empty<Bytes>> {
    let request = Request::builder()
        .uri(uri)
        .body(BufferedBody::Passthrough(Empty::new()))
        .unwrap();
    CacheableHttpRequest::from_request(request)
}

#[tokio::test]
async fn query_that_fails_to_parse_rejects_the_key() {
    let extractor = NeutralExtractor::new().query("q");

    // The parser reads no nested key, at any depth. With no rejection, all these
    // requests would get the key of `/search` without a query
    for uri in [
        "/search?q=rust&x[a][b][c][d][e][f]=1",
        "/search?q=go&x[a][b][c][d][e][f]=1",
        "/search?q=rust&page[number]=2",
    ] {
        let rejected = extractor
            .get(request_with_uri(uri))
            .await
            .expect_err("a query that failed to parse has no key");

        let (request, rejection) = rejected.into_parts();
        assert_eq!(rejection.source(), "query");
        assert_eq!(rejection.message(), "the query string failed to parse");
        // The request comes back unchanged for the upstream
        assert_eq!(request.into_request().uri(), uri);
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
