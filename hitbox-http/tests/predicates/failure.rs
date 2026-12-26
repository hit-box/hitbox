//! A predicate that cannot evaluate its input fails: the request bypasses the
//! cache, and a response is served and not stored. A failure is not a "no", so
//! `Not` does not turn it into "cacheable".

use std::io::{Error, ErrorKind};

use bytes::Bytes;
use futures::stream::{self, Iter};
use hitbox::predicate::{Never, Predicate, PredicateExt, PredicateFailed, PredicateResult};
use hitbox::tag::NeutralTagExtractor;
use hitbox::{
    CachePolicy, CacheableRequest, CacheableResponse, EntityPolicyConfig, ResponseCachePolicy,
};
use hitbox::{NonCacheableReason, PredicateFailure};
use hitbox_http::extractors::NeutralExtractor;
use hitbox_http::predicates::body::{JqExpression, JqOperation, Operation, PlainOperation};
use hitbox_http::predicates::request::{BodyPredicate, PathPredicate, path};
use hitbox_http::predicates::{NeutralRequestPredicate, NeutralResponsePredicate};
use hitbox_http::{BufferedBody, CacheableHttpRequest, CacheableHttpResponse};
use http::{Request, Response};
use http_body::Frame;
use http_body_util::{BodyExt, Full, StreamBody};
use serde_json::json;

type FailingBody = StreamBody<Iter<std::vec::IntoIter<Result<Frame<Bytes>, Error>>>>;

/// A request whose body gives `first` and then fails.
fn request_with_failing_body(first: &'static [u8]) -> CacheableHttpRequest<FailingBody> {
    let frames = vec![
        Ok(Frame::data(Bytes::from_static(first))),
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

fn request(body: &'static str) -> CacheableHttpRequest<Full<Bytes>> {
    request_bytes(body.as_bytes())
}

fn request_bytes(body: &'static [u8]) -> CacheableHttpRequest<Full<Bytes>> {
    let request = Request::builder()
        .method("POST")
        .uri("/search")
        .body(BufferedBody::Passthrough(Full::new(Bytes::from_static(
            body,
        ))))
        .unwrap();
    CacheableHttpRequest::from_request(request)
}

fn jq(expression: &str, operation: JqOperation) -> Operation {
    Operation::Jq {
        filter: JqExpression::compile(expression).unwrap(),
        operation,
    }
}

/// The failure of `failed`, and the bytes of its request body.
async fn failure_and_body(
    failed: PredicateFailed<CacheableHttpRequest<Full<Bytes>>>,
) -> (PredicateFailure, Bytes) {
    let (request, failure) = failed.into_parts();
    let Ok(body) = request.into_request().into_body().collect().await else {
        panic!("the body must read");
    };
    (failure, body.data)
}

// jq

#[tokio::test]
async fn jq_on_a_body_that_is_not_json_fails() {
    let predicate = NeutralRequestPredicate::new().body(jq(".scope", JqOperation::Exist));

    let failed = predicate.check(request("not json")).await.unwrap_err();

    let (failure, body) = failure_and_body(failed).await;
    assert_eq!(failure.source(), "body");
    assert_eq!(failure.message(), "the body is not JSON");
    // The request comes back with its body for the upstream
    assert_eq!(body, Bytes::from_static(b"not json"));
}

/// A body nested deeper than the reader allows is not JSON. The reader had no
/// limit and ran out of stack on such a body, which stopped the process.
#[tokio::test(flavor = "multi_thread")]
async fn jq_on_a_deeply_nested_body_fails() {
    // 30000 arrays, one in the other, in a field that the filter does not read
    let (open, close) = ("[".repeat(30_000), "]".repeat(30_000));
    let body = format!(r#"{{"user":{{"id":7}},"filter":{open}{close}}}"#);
    let request = CacheableHttpRequest::from_request(
        Request::post("/search")
            .body(BufferedBody::Passthrough(Full::new(Bytes::from(body))))
            .unwrap(),
    );
    let predicate = NeutralRequestPredicate::new().body(jq(".user.id", JqOperation::Exist));

    // The check runs on a worker thread of the runtime, as in a server
    let check = tokio::spawn(async move { predicate.check(request).await });

    let failed = check.await.unwrap().unwrap_err();
    assert_eq!(failed.failure().message(), "the body is not JSON");
}

/// `tonumber`, `toboolean` and `fromjson` also use the body parser's depth limit.
#[tokio::test(flavor = "multi_thread")]
async fn jq_that_reads_a_string_of_brackets_fails() {
    for function in ["tonumber", "toboolean", "fromjson"] {
        let body = format!(r#"{{"user_id":"{}"}}"#, "[".repeat(30_000));
        let request = CacheableHttpRequest::from_request(
            Request::post("/search")
                .body(BufferedBody::Passthrough(Full::new(Bytes::from(body))))
                .unwrap(),
        );
        let expression = format!(".user_id | {function}");
        let predicate = NeutralRequestPredicate::new().body(jq(&expression, JqOperation::Exist));

        let check = tokio::spawn(async move { predicate.check(request).await });

        let failed = check.await.unwrap().unwrap_err();
        let message = format!("the jq expression `{expression}` failed at run time");
        assert_eq!(failed.failure().message(), message);
    }
}

#[tokio::test]
async fn not_jq_on_a_body_that_is_not_json_fails() {
    // With a "no" for the body, `Not` would make the request cacheable
    let predicate = NeutralRequestPredicate::new()
        .body(jq(".scope", JqOperation::Eq(json!("private"))))
        .not();

    let failed = predicate.check(request("<html>")).await.unwrap_err();

    assert_eq!(failed.failure().message(), "the body is not JSON");
}

#[tokio::test]
async fn jq_that_fails_at_run_time_fails() {
    let predicate = NeutralRequestPredicate::new().body(jq(".items[0]", JqOperation::Exist));

    let failed = predicate
        .check(request(r#"{"items": "not an array"}"#))
        .await
        .unwrap_err();

    assert_eq!(
        failed.failure().message(),
        "the jq expression `.items[0]` failed at run time"
    );
}

#[tokio::test]
async fn jq_failure_does_not_copy_body_values() {
    // jaq's own message would be `cannot index "PAYLOAD-MARKER" with 0`, and a
    // failure is logged
    let cases = [
        (".items[0]", r#"{"items": "PAYLOAD-MARKER"}"#),
        (".items | error", r#"{"items": "PAYLOAD-MARKER"}"#),
        (".items + 1", r#"{"items": "PAYLOAD-MARKER"}"#),
        ("error(.items)", r#"{"items": "PAYLOAD-MARKER"}"#),
    ];
    for (expression, body) in cases {
        let predicate = NeutralRequestPredicate::new().body(jq(expression, JqOperation::Exist));

        let failed = predicate.check(request(body)).await.unwrap_err();

        let failure = failed.failure();
        assert!(!failure.message().contains("PAYLOAD"), "{failure}");
        assert!(!failed.to_string().contains("PAYLOAD"), "{failed}");
        assert!(failure.message().contains(expression), "{failure}");
    }
}

// jq values that a comparison cannot read exactly

#[tokio::test]
async fn jq_eq_on_text_that_is_not_utf8_fails() {
    // A lossy copy of either byte is U+FFFD, so both would equal it
    for body in [&b"{\"items\": \"\xFF\"}"[..], &b"{\"items\": \"\xFE\"}"[..]] {
        for operation in [
            JqOperation::Eq(json!("\u{FFFD}")),
            JqOperation::In(vec![json!("\u{FFFD}")]),
        ] {
            let predicate = NeutralRequestPredicate::new().body(jq(".items", operation));

            let failed = predicate.check(request_bytes(body)).await.unwrap_err();

            assert_eq!(
                failed.failure().message(),
                "the jq expression `.items` selected text that is not UTF-8 or a number \
                 that is not finite, so it cannot be compared"
            );
        }
    }
}

#[tokio::test]
async fn jq_eq_on_nested_text_that_is_not_utf8_fails() {
    for (expression, body) in [
        (".", &b"{\"items\": [\"\xFF\"]}"[..]),
        (".", &b"{\"\xFF\": 1}"[..]),
    ] {
        let predicate =
            NeutralRequestPredicate::new().body(jq(expression, JqOperation::Eq(json!({}))));

        let result = predicate.check(request_bytes(body)).await;

        assert!(result.is_err(), "{:?}", String::from_utf8_lossy(body));
    }
}

#[tokio::test]
async fn jq_eq_on_the_replacement_character_itself_matches() {
    let predicate =
        NeutralRequestPredicate::new().body(jq(".items", JqOperation::Eq(json!("\u{FFFD}"))));

    let result = predicate.check(request(r#"{"items": "\ufffd"}"#)).await;

    assert!(matches!(result, Ok(PredicateResult::Match(_))));
}

#[tokio::test]
async fn not_jq_eq_on_text_that_is_not_utf8_fails() {
    let predicate = NeutralRequestPredicate::new()
        .body(jq(".items", JqOperation::Eq(json!("private"))))
        .not();

    let result = predicate
        .check(request_bytes(b"{\"items\": \"\xFF\"}"))
        .await;

    assert!(result.is_err());
}

#[tokio::test]
async fn jq_exist_on_text_that_is_not_utf8_is_a_yes() {
    // Whether a value exists does not depend on its text
    let predicate = NeutralRequestPredicate::new().body(jq(".items", JqOperation::Exist));

    let result = predicate
        .check(request_bytes(b"{\"items\": \"\xFF\"}"))
        .await;

    assert!(matches!(result, Ok(PredicateResult::Match(_))));
}

#[tokio::test]
async fn jq_eq_on_a_number_that_is_not_finite_fails() {
    // NaN and the infinities have no exact decimal value
    for expression in ["nan", "infinite", "-infinite", "[1, nan]"] {
        let predicate = NeutralRequestPredicate::new().body(jq(
            expression,
            JqOperation::In(vec![json!(null), json!([1, null])]),
        ));

        let result = predicate.check(request("{}")).await;

        assert!(result.is_err(), "{expression}");
    }
}

#[tokio::test]
async fn jq_eq_on_a_number_out_of_range_is_not_null() {
    // 1e400 is read as its exact decimal value, in every build of serde_json
    for body in [r#"{"n": 1e400}"#, r#"{"n": -1e400}"#] {
        let predicate = NeutralRequestPredicate::new().body(jq(".n", JqOperation::Eq(json!(null))));

        let result = predicate.check(request(body)).await;

        assert!(matches!(result, Ok(PredicateResult::NoMatch(_))), "{body}");
    }
}

/// `Eq` and `In` compare numbers by exact decimal value, the same in every
/// build of `serde_json`: how a number is written does not matter, its value
/// does.
#[tokio::test]
async fn jq_eq_compares_numbers_by_exact_decimal_value() {
    let big = |text: &str| serde_json::from_str::<serde_json::Value>(text).unwrap();
    for (body, expected, equal) in [
        (r#"{"n": 1}"#, json!(1.0), true),
        (r#"{"n": 1.0}"#, json!(1), true),
        (r#"{"n": 1e2}"#, json!(100), true),
        (r#"{"n": 1.50}"#, json!(1.5), true),
        (r#"{"n": 0.1}"#, json!(0.1), true),
        (r#"{"n": -0.0}"#, json!(0), true),
        (r#"{"n": [1, {"m": 2.0}]}"#, json!([1.0, {"m": 2}]), true),
        (r#"{"n": 1e-400}"#, json!(0.0), false),
        (r#"{"n": 1.00000000000000001}"#, json!(1.0), false),
        (
            r#"{"n": 18446744073709551617}"#,
            big("18446744073709551616"),
            false,
        ),
        (r#"{"n": 1}"#, json!("1"), false),
    ] {
        for operation in [
            JqOperation::Eq(expected.clone()),
            JqOperation::In(vec![json!(false), expected.clone()]),
        ] {
            let predicate = NeutralRequestPredicate::new().body(jq(".n", operation));

            let result = predicate.check(request(body)).await;

            let matched = matches!(result, Ok(PredicateResult::Match(_)));
            assert!(matched == equal && result.is_ok(), "{body} vs {expected}");
        }
    }
}

#[tokio::test]
async fn jq_without_output_is_a_no() {
    // No value is a valid answer, not a failure
    let predicate = NeutralRequestPredicate::new().body(jq(".missing", JqOperation::Exist));

    let result = predicate.check(request(r#"{"field": 1}"#)).await;

    assert!(matches!(result, Ok(PredicateResult::NoMatch(_))));
}

#[tokio::test]
async fn jq_on_an_empty_body_is_a_no() {
    for body in ["", " \n\t"] {
        let exists = NeutralRequestPredicate::new().body(jq(".scope", JqOperation::Exist));
        let result = exists.check(request(body)).await;
        assert!(
            matches!(result, Ok(PredicateResult::NoMatch(_))),
            "{body:?}"
        );

        let equals = NeutralRequestPredicate::new()
            .body(jq(".scope", JqOperation::Eq(json!("private"))))
            .not();
        let result = equals.check(request(body)).await;
        assert!(matches!(result, Ok(PredicateResult::Match(_))), "{body:?}");
    }
}

#[tokio::test]
async fn jq_on_a_body_that_fails_to_read_fails() {
    let predicate = NeutralRequestPredicate::new().body(jq(".scope", JqOperation::Exist));

    let failed = predicate
        .check(request_with_failing_body(b"{\"scope\""))
        .await
        .unwrap_err();

    let (request, failure) = failed.into_parts();
    assert_eq!(failure.source(), "body");
    assert_eq!(failure.message(), "the body failed to read");
    // The upstream gets the body as the stream gave it, as a rejected key leaves
    // it: the bytes read, then the error
    let mut body = request.into_request().into_body();
    let read = body.frame().await.unwrap().unwrap().into_data().unwrap();
    assert_eq!(read, Bytes::from_static(b"{\"scope\""));
    assert!(body.frame().await.unwrap().is_err());
}

// Plain operations and the size limit

#[tokio::test]
async fn plain_eq_on_a_body_that_fails_to_read_fails() {
    let predicate = NeutralRequestPredicate::new().body(Operation::Plain(PlainOperation::Eq(
        Bytes::from_static(b"partial"),
    )));

    let failed = predicate
        .check(request_with_failing_body(b"partial"))
        .await
        .unwrap_err();

    assert_eq!(failed.failure().message(), "the body failed to read");
}

#[tokio::test]
async fn not_contains_on_a_body_that_fails_to_read_fails() {
    let predicate = NeutralRequestPredicate::new()
        .body(Operation::Plain(PlainOperation::Contains(
            Bytes::from_static(b"secret"),
        )))
        .not();

    let result = predicate.check(request_with_failing_body(b"partial")).await;

    assert!(result.is_err());
}

#[tokio::test]
async fn starts_with_a_prefix_that_already_differs_is_a_no() {
    // The bytes read before the error do not start the prefix: the rest cannot
    // change that
    let predicate = NeutralRequestPredicate::new().body(Operation::Plain(PlainOperation::Starts(
        Bytes::from_static(b"{\"long prefix\""),
    )));

    let result = predicate.check(request_with_failing_body(b"partial")).await;

    assert!(matches!(result, Ok(PredicateResult::NoMatch(_))));
}

#[tokio::test]
async fn starts_with_a_prefix_cut_off_by_the_error_fails() {
    let predicate = NeutralRequestPredicate::new().body(Operation::Plain(PlainOperation::Starts(
        Bytes::from_static(b"partial and more"),
    )));

    let result = predicate.check(request_with_failing_body(b"partial")).await;

    assert!(result.is_err());
}

#[tokio::test]
async fn limit_on_a_body_that_fails_to_read_fails() {
    let predicate = NeutralRequestPredicate::new().body(Operation::limit(1024));

    let result = predicate.check(request_with_failing_body(b"partial")).await;

    assert!(result.is_err());
}

#[tokio::test]
async fn body_over_the_limit_is_a_no_before_the_read_error() {
    let predicate = NeutralRequestPredicate::new().body(Operation::limit(3));

    let result = predicate.check(request_with_failing_body(b"partial")).await;

    assert!(matches!(result, Ok(PredicateResult::NoMatch(_))));
}

// The body is read only after the inner predicates accept the subject

#[tokio::test]
async fn body_predicate_after_a_no_leaves_the_body_unread() {
    // The path does not match, so the failing body is not read and cannot fail
    let predicate = NeutralRequestPredicate::new()
        .path(path::Operation::pattern("/search"))
        .body(jq(".scope", JqOperation::Exist));

    let result = predicate.check(request_with_failing_body(b"partial")).await;

    let Ok(PredicateResult::NoMatch(request)) = result else {
        panic!("a request for another path must be declined, not failed");
    };
    let mut body = request.into_request().into_body();
    let first = body.frame().await.unwrap().unwrap().into_data().unwrap();
    assert_eq!(first, Bytes::from_static(b"partial"));
}

// Cache policy

#[tokio::test]
async fn request_that_a_predicate_fails_on_is_not_cacheable() {
    let predicate = NeutralRequestPredicate::new().body(jq(".scope", JqOperation::Exist));

    let (policy, tags) = request("not json")
        .cache_policy(
            predicate,
            NeutralExtractor::new(),
            None::<NeutralTagExtractor<_>>,
        )
        .await;

    let CachePolicy::NonCacheable(non_cacheable) = policy else {
        panic!("a request that a predicate fails on must not be cacheable");
    };
    let NonCacheableReason::PredicateFailed(failure) = non_cacheable.reason else {
        panic!("the reason must be the failed predicate");
    };
    assert_eq!(failure.source(), "body");
    assert!(tags.is_empty());
    assert_eq!(non_cacheable.request.into_request().uri(), "/search");
}

#[tokio::test]
async fn response_that_a_predicate_fails_on_is_served_and_not_stored() {
    // An HTML error page under a jq response predicate
    let response = Response::builder()
        .status(200)
        .body(BufferedBody::Passthrough(Full::new(Bytes::from_static(
            b"<html>error</html>",
        ))))
        .unwrap();
    let predicate = NeutralResponsePredicate::new().body(jq(".items", JqOperation::Exist));

    let (policy, tags) = CacheableHttpResponse::from_response(response)
        .cache_policy(
            predicate,
            Never::new(),
            Some(NeutralTagExtractor::default()),
            &EntityPolicyConfig::default(),
        )
        .await;

    let ResponseCachePolicy::NonCacheable(response) = policy else {
        panic!("a response that a predicate fails on must not be stored");
    };
    assert!(tags.is_empty());
    // The response is still served as it came
    let response = response.into_response();
    assert_eq!(response.status(), 200);
    let Ok(body) = response.into_body().collect().await else {
        panic!("the body must read");
    };
    assert_eq!(body.data, Bytes::from_static(b"<html>error</html>"));
}
