//! An upstream error is served and not stored: a 5xx by itself, or a response
//! that the error predicates match or cannot evaluate.

use bytes::Bytes;
use hitbox::predicate::{Neutral, Never, Predicate};
use hitbox::tag::NeutralTagExtractor;
use hitbox::{CacheableResponse, EntityPolicyConfig, ResponseCachePolicy};
use hitbox_http::predicates::NeutralResponsePredicate;
use hitbox_http::predicates::body::{JqExpression, JqOperation, Operation};
use hitbox_http::predicates::response::status::Operation as StatusOp;
use hitbox_http::predicates::response::{BodyPredicate, StatusCodePredicate};
use hitbox_http::{BufferedBody, CacheableHttpResponse};
use http::{Response, StatusCode};
use http_body_util::Full;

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
