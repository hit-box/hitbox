//! Every list of an endpoint runs in the order it is written.
//!
//! A body that is not JSON makes a jq predicate fail, so the outcome shows which
//! predicate ran first: an answer of the cheap predicate, or the failure.

use bytes::Bytes;
use hitbox::predicate::{PredicateFailed, PredicateResult};
use hitbox_configuration::{ConfigEndpoint, Endpoint};
use hitbox_http::{BufferedBody, CacheableHttpRequest, CacheableHttpResponse};
use http::{Request, Response};
use http_body_util::Full;

type Body = Full<Bytes>;

const NOT_JSON: &str = "a=1";

#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Match,
    NoMatch,
    Failed,
}

impl<S> From<Result<PredicateResult<S>, PredicateFailed<S>>> for Outcome {
    fn from(result: Result<PredicateResult<S>, PredicateFailed<S>>) -> Self {
        match result {
            Ok(PredicateResult::Match(_)) => Outcome::Match,
            Ok(PredicateResult::NoMatch(_)) => Outcome::NoMatch,
            Err(_) => Outcome::Failed,
        }
    }
}

/// An endpoint with `section`, one line of YAML.
fn endpoint(section: &str) -> Endpoint<Body, Body> {
    serde_saphyr::from_str::<ConfigEndpoint>(&format!("{section}\npolicy:\n  Enabled: {{}}\n"))
        .expect("the YAML is valid")
        .into_endpoint()
        .expect("the configuration is valid")
}

fn get_request() -> CacheableHttpRequest<Body> {
    CacheableHttpRequest::from_request(
        Request::get("/users/42?page=2")
            .header("x-tenant", "acme")
            .body(BufferedBody::Passthrough(Full::from(NOT_JSON)))
            .unwrap(),
    )
}

/// What the request predicates of `section` say about a GET with a body that is
/// not JSON.
async fn check_request(section: &str) -> Outcome {
    endpoint(section)
        .request_predicates
        .check(get_request())
        .await
        .into()
}

/// What the response predicates of `section` say about a 200 with a body that is
/// not JSON.
async fn check_response(section: &str) -> Outcome {
    let response = CacheableHttpResponse::from_response(Response::new(BufferedBody::Passthrough(
        Full::from(NOT_JSON),
    )));
    endpoint(section)
        .response_predicates
        .check(response)
        .await
        .into()
}

#[tokio::test]
async fn request_list_runs_in_order() {
    let cheap_first = check_request("request: [Method: POST, Body: {jq: .q}]").await;
    assert_eq!(cheap_first, Outcome::NoMatch);

    let body_first = check_request("request: [Body: {jq: .q}, Method: POST]").await;
    assert_eq!(body_first, Outcome::Failed);
}

#[tokio::test]
async fn request_and_runs_in_order() {
    let cheap_first = check_request("request: {And: [Method: POST, Body: {jq: .q}]}").await;
    assert_eq!(cheap_first, Outcome::NoMatch);

    let body_first = check_request("request: {And: [Body: {jq: .q}, Method: POST]}").await;
    assert_eq!(body_first, Outcome::Failed);
}

#[tokio::test]
async fn request_or_runs_in_order() {
    let cheap_first =
        check_request("request: {Or: [Method: POST, Method: GET, Body: {jq: .q}]}").await;
    assert_eq!(cheap_first, Outcome::Match);

    let body_first =
        check_request("request: {Or: [Method: POST, Body: {jq: .q}, Method: GET]}").await;
    assert_eq!(body_first, Outcome::Failed);
}

/// A `Path` list, `Or` and `Not` keep their place in the list too.
#[tokio::test]
async fn request_list_runs_path_lists_or_and_not_in_order() {
    for no_match in [
        "Path: {in: ['/orders/{id}', '/books/{id}']}",
        "Or: [Method: POST, Method: PUT]",
        "Not: {Method: GET}",
    ] {
        let cheap_first =
            check_request(&format!("request: {{And: [{no_match}, Body: {{jq: .q}}]}}")).await;
        assert_eq!(cheap_first, Outcome::NoMatch, "{no_match}");

        let body_first =
            check_request(&format!("request: {{And: [Body: {{jq: .q}}, {no_match}]}}")).await;
        assert_eq!(body_first, Outcome::Failed, "{no_match}");
    }
}

#[tokio::test]
async fn response_list_runs_in_order() {
    let cheap_first = check_response("response: [Status: 201, Body: {jq: .q}]").await;
    assert_eq!(cheap_first, Outcome::NoMatch);

    let body_first = check_response("response: [Body: {jq: .q}, Status: 201]").await;
    assert_eq!(body_first, Outcome::Failed);
}

#[tokio::test]
async fn response_and_runs_in_order() {
    let cheap_first = check_response("response: {And: [Status: 201, Body: {jq: .q}]}").await;
    assert_eq!(cheap_first, Outcome::NoMatch);

    let body_first = check_response("response: {And: [Body: {jq: .q}, Status: 201]}").await;
    assert_eq!(body_first, Outcome::Failed);
}

#[tokio::test]
async fn response_or_runs_in_order() {
    let cheap_first =
        check_response("response: {Or: [Status: 201, Status: 200, Body: {jq: .q}]}").await;
    assert_eq!(cheap_first, Outcome::Match);

    let body_first =
        check_response("response: {Or: [Status: 201, Body: {jq: .q}, Status: 200]}").await;
    assert_eq!(body_first, Outcome::Failed);
}

/// Which extractor rejects a GET of `/users/42` with a body on which the jq
/// filter fails, and whether the body was read.
async fn check_extractors(section: &str) -> (&'static str, bool) {
    let rejected = endpoint(section)
        .extractors
        .get(CacheableHttpRequest::from_request(
            Request::get("/users/42")
                .body(BufferedBody::Passthrough(Full::from("1")))
                .unwrap(),
        ))
        .await
        .expect_err("both extractors reject the request");
    let (request, rejection) = rejected.into_parts();
    let unread = matches!(
        request.into_request().into_body(),
        BufferedBody::Passthrough(_)
    );
    (rejection.source(), !unread)
}

#[tokio::test]
async fn extractors_run_in_order() {
    let path_first = check_extractors("extractors: [Path: '/orders/{id}', Body: {jq: '.[]'}]");
    assert_eq!(path_first.await, ("path", false));
    let body_first = check_extractors("extractors: [Body: {jq: '.[]'}, Path: '/orders/{id}']");
    assert_eq!(body_first.await, ("body", true));
}

/// The parts of a key follow the list of extractors.
#[tokio::test]
async fn extractors_give_the_key_parts_in_order() {
    for (section, expected) in [
        (
            "extractors: [Method: , Path: '/users/{id}', Query: page, Header: x-tenant]",
            ["method", "id", "page", "x-tenant"],
        ),
        (
            "extractors: [Header: x-tenant, Query: page, Path: '/users/{id}', Method: ]",
            ["x-tenant", "page", "id", "method"],
        ),
    ] {
        let (_request, key) = endpoint(section)
            .extractors
            .get(get_request())
            .await
            .unwrap()
            .into_cache_key();
        let parts: Vec<&str> = key.parts().map(|part| part.key()).collect();
        assert_eq!(parts, expected, "{section}");
    }
}
