//! An upstream error is served and not stored: a 5xx by itself, or a response
//! that the error predicates match or cannot evaluate.

use std::io::{self, ErrorKind};
use std::time::Duration;
use std::vec;

use bytes::Bytes;
use futures::StreamExt;
use futures::stream::{self, Chain, Iter, Pending};
use hitbox::predicate::{Neutral, Never, Predicate, PredicateExt};
use hitbox::tag::NeutralTagExtractor;
use hitbox::{CacheableResponse, EntityPolicyConfig, ResponseCachePolicy};
use hitbox_http::predicates::NeutralResponsePredicate;
use hitbox_http::predicates::body::{JqExpression, JqOperation, Operation};
use hitbox_http::predicates::header::Operation as HeaderOperation;
use hitbox_http::predicates::response::status::Operation as StatusOp;
use hitbox_http::predicates::response::{
    self, BodyPredicate, HeaderPredicate, StatusCodePredicate,
};
use hitbox_http::{BufferedBody, CacheableHttpResponse};
use http::header::CONTENT_TYPE;
use http::{Response, StatusCode};
use http_body::Frame;
use http_body_util::{BodyExt, Full, StreamBody};
use tokio::time::timeout;

type TestResponse = CacheableHttpResponse<Full<Bytes>>;

fn response(status: u16, body: &'static str) -> TestResponse {
    let response = Response::builder()
        .status(status)
        .body(BufferedBody::Passthrough(Full::new(Bytes::from_static(
            body.as_bytes(),
        ))))
        .unwrap();
    CacheableHttpResponse::from_response(response)
}

fn jq(expression: &str, operation: JqOperation) -> Operation {
    Operation::Jq {
        filter: JqExpression::compile(expression).unwrap(),
        operation,
    }
}

async fn policy<EP>(
    response: TestResponse,
    error_predicates: EP,
) -> ResponseCachePolicy<TestResponse>
where
    EP: Predicate<Subject = TestResponse> + Send + Sync,
{
    let (policy, _tags) = response
        .cache_policy(
            Neutral::new(),
            error_predicates,
            Some(NeutralTagExtractor::default()),
            &EntityPolicyConfig::default(),
        )
        .await;
    policy
}

async fn body_of(response: TestResponse) -> Bytes {
    let Ok(collected) = response.into_response().into_body().collect().await else {
        panic!("the body must read");
    };
    collected.data
}

#[tokio::test]
async fn server_error_is_an_error_without_error_predicates() {
    let ResponseCachePolicy::Error(response) =
        policy(response(500, "upstream down"), Never::new()).await
    else {
        panic!("a 5xx must not be stored");
    };
    // The response is served as it came
    assert_eq!(response.parts.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(body_of(response).await, "upstream down");
}

#[tokio::test]
async fn client_error_is_stored_without_error_predicates() {
    let policy = policy(response(404, "not found"), Never::new()).await;
    assert!(matches!(policy, ResponseCachePolicy::Cacheable(_)));
}

#[tokio::test]
async fn error_predicates_add_to_the_server_error_check() {
    // The predicate matches a 404 only: a 503 is still an error
    let error_predicates =
        NeutralResponsePredicate::new().status(StatusOp::eq(StatusCode::NOT_FOUND));
    let policy = policy(response(503, "busy"), error_predicates).await;
    assert!(matches!(policy, ResponseCachePolicy::Error(_)));
}

#[tokio::test]
async fn response_that_error_predicates_match_is_an_error() {
    let error_predicates =
        NeutralResponsePredicate::new().status(StatusOp::eq(StatusCode::NOT_FOUND));
    let policy = policy(response(404, "not found"), error_predicates).await;
    assert!(matches!(policy, ResponseCachePolicy::Error(_)));
}

#[tokio::test]
async fn json_error_body_with_status_200_is_an_error() {
    let error_predicates = NeutralResponsePredicate::new().body(jq(".errors", JqOperation::Exist));
    let ResponseCachePolicy::Error(response) = policy(
        response(200, r#"{"errors": ["timeout"]}"#),
        error_predicates,
    )
    .await
    else {
        panic!("a response with errors must not be stored");
    };
    // The error predicates read the body; it is served unchanged
    assert_eq!(body_of(response).await, r#"{"errors": ["timeout"]}"#);
}

#[tokio::test]
async fn json_body_without_errors_is_stored() {
    let error_predicates = NeutralResponsePredicate::new().body(jq(".errors", JqOperation::Exist));
    let policy = policy(response(200, r#"{"items": [1]}"#), error_predicates).await;
    assert!(matches!(policy, ResponseCachePolicy::Cacheable(_)));
}

#[tokio::test]
async fn response_that_error_predicates_cannot_evaluate_is_an_error() {
    // An HTML error page with status 200 under a jq error predicate
    let error_predicates = NeutralResponsePredicate::new().body(jq(".errors", JqOperation::Exist));
    let ResponseCachePolicy::Error(response) =
        policy(response(200, "<html>error</html>"), error_predicates).await
    else {
        panic!("a response that the error predicates cannot evaluate must not be stored");
    };
    assert_eq!(body_of(response).await, "<html>error</html>");
}

/// The error predicates of the "Upstream Errors" example in the README.
#[tokio::test]
async fn readme_example_marks_only_failures() {
    let json = "application/json; charset=utf-8";
    let large = format!(r#"{{"errors": ["{}"]}}"#, "x".repeat(64 * 1024));
    let cases = [
        // (status, content type, body, is an error)
        (429, "text/plain", "slow down", true),
        (500, "text/plain", "down", true),
        (200, json, r#"{"errors": ["timeout"]}"#, true),
        (
            200,
            json,
            r#"{"data": 1, "errors": [{"message": "no"}]}"#,
            true,
        ),
        (200, json, "{broken", true),
        (200, json, r#"{"data": 1}"#, false),
        (200, json, r#"{"data": 1, "errors": []}"#, false),
        (200, json, r#"{"data": 1, "errors": null}"#, false),
        (200, json, "[1, 2]", false),
        (200, json, "\"text\"", false),
        (200, json, "", false),
        (200, json, &large, false),
        (200, "text/html", "<html>page</html>", false),
        (404, "text/html", "<html>not found</html>", false),
    ];
    for (status, content_type, body, is_error) in cases {
        let response = Response::builder()
            .status(status)
            .header(CONTENT_TYPE, content_type)
            .body(BufferedBody::Passthrough(Full::new(Bytes::from(
                body.to_owned(),
            ))))
            .unwrap();
        let error_predicates = response::predicate()
            .status(StatusCode::TOO_MANY_REQUESTS)
            .or(response::predicate()
                .header(HeaderOperation::contains(CONTENT_TYPE, "json"))
                .body(Operation::limit(64 * 1024))
                .body(Operation::jq(".errors?[]?", JqOperation::Exist).unwrap()));

        let policy = policy(
            CacheableHttpResponse::from_response(response),
            error_predicates,
        )
        .await;
        let start = &body[..body.len().min(40)];
        assert_eq!(
            matches!(policy, ResponseCachePolicy::Error(_)),
            is_error,
            "{status} {content_type} {start}"
        );
        assert_eq!(
            matches!(policy, ResponseCachePolicy::Cacheable(_)),
            !is_error,
            "{status} {content_type} {start}"
        );
    }
}

// A body that fails to read

type FailingBody = StreamBody<Iter<vec::IntoIter<Result<Frame<Bytes>, io::Error>>>>;

/// A status-200 response whose body gives `first` and then fails.
fn failing_response() -> CacheableHttpResponse<FailingBody> {
    let frames = vec![
        Ok(Frame::data(Bytes::from_static(b"first"))),
        Err(io::Error::new(ErrorKind::ConnectionReset, "reset")),
    ];
    let response = Response::builder()
        .status(200)
        .body(BufferedBody::Passthrough(StreamBody::new(stream::iter(
            frames,
        ))))
        .unwrap();
    CacheableHttpResponse::from_response(response)
}

/// What the client gets from the failing response under a two-byte response
/// limit: the data before the first error, and whether the error came.
async fn served_failing_body<EP>(error_predicates: EP) -> (Vec<u8>, bool)
where
    EP: Predicate<Subject = CacheableHttpResponse<FailingBody>> + Send + Sync,
{
    let (policy, _tags) = failing_response()
        .cache_policy(
            NeutralResponsePredicate::new().body(Operation::limit(2)),
            error_predicates,
            Some(NeutralTagExtractor::default()),
            &EntityPolicyConfig::default(),
        )
        .await;
    let response = match policy {
        ResponseCachePolicy::NonCacheable(response) | ResponseCachePolicy::Error(response) => {
            response
        }
        ResponseCachePolicy::Cacheable(_) => panic!("a body that fails must not be stored"),
    };
    let mut body = response.into_response().into_body();
    let mut data = Vec::new();
    while let Some(frame) = body.frame().await {
        match frame {
            Ok(frame) => {
                if let Ok(chunk) = frame.into_data() {
                    data.extend_from_slice(&chunk);
                }
            }
            Err(_) => return (data, true),
        }
    }
    (data, false)
}

#[tokio::test]
async fn body_that_fails_to_read_reaches_the_client_whole() {
    // The jq error predicate reads the body before the response limit: the bytes
    // it read before the error still reach the client, then the error
    let expected = (b"first".to_vec(), true);
    assert_eq!(served_failing_body(Never::new()).await, expected);
    assert_eq!(
        served_failing_body(
            NeutralResponsePredicate::new().body(jq(".errors", JqOperation::Exist))
        )
        .await,
        expected
    );
}

// A size guard in the error chain

type OpenBody = StreamBody<
    Chain<
        Iter<vec::IntoIter<Result<Frame<Bytes>, io::Error>>>,
        Pending<Result<Frame<Bytes>, io::Error>>,
    >,
>;

/// A status-200 response whose body gives `first` and then stays open.
fn open_response() -> CacheableHttpResponse<OpenBody> {
    let frames =
        stream::iter(vec![Ok(Frame::data(Bytes::from_static(b"first")))]).chain(stream::pending());
    let response = Response::builder()
        .status(200)
        .body(BufferedBody::Passthrough(StreamBody::new(frames)))
        .unwrap();
    CacheableHttpResponse::from_response(response)
}

#[tokio::test]
async fn size_guard_bounds_a_jq_error_predicate_on_an_open_stream() {
    // The response limit runs after the error predicates, so the error chain
    // starts with its own: over it, the chain says "not an error" and jq does not
    // wait for the end of the body
    let errors = NeutralResponsePredicate::new()
        .body(Operation::limit(2))
        .body(jq(".errors", JqOperation::Exist));

    let decided = timeout(
        Duration::from_secs(5),
        open_response().cache_policy(
            NeutralResponsePredicate::new().body(Operation::limit(2)),
            errors,
            Some(NeutralTagExtractor::default()),
            &EntityPolicyConfig::default(),
        ),
    )
    .await;

    let Ok((ResponseCachePolicy::NonCacheable(response), _tags)) = decided else {
        panic!("a body over the limit must be served and not stored, without waiting");
    };
    let mut body = response.into_response().into_body();
    let first = body.frame().await.unwrap().unwrap().into_data().unwrap();
    assert_eq!(first, "first");
}
