//! A number in a jq `eq` read from YAML gives the same expected value in every
//! build of `serde_json`: an integer that fits 64 bits stays exact, any other
//! number is read as an `f64`.

use bytes::Bytes;
use hitbox::predicate::{Predicate, PredicateResult};
use hitbox_configuration::RequestPredicate;
use hitbox_configuration::predicates::request::Expression;
use hitbox_http::predicates::NeutralRequestPredicate;
use hitbox_http::{BufferedBody, CacheableHttpRequest};
use http::Request;
use http_body_util::Full;

/// Whether `eq: {expected}` on `.n` matches the body `{"n": {body}}`.
async fn matches(expected: &str, body: &str) -> bool {
    let yaml = format!("Body:\n  jq:\n    expression: .n\n    eq: {expected}\n");
    let expression: Expression = serde_saphyr::from_str(&yaml).unwrap();
    let inner = Box::new(NeutralRequestPredicate::new()) as RequestPredicate<_>;
    let predicate = expression.into_predicates(inner).unwrap();
    let body = Bytes::from(format!(r#"{{"n": {body}}}"#));
    let request = CacheableHttpRequest::from_request(
        Request::builder()
            .body(BufferedBody::Passthrough(Full::new(body)))
            .unwrap(),
    );
    matches!(
        predicate.check(request).await.unwrap(),
        PredicateResult::Cacheable(_)
    )
}

#[tokio::test]
async fn jq_eq_numbers_from_yaml_are_the_same_in_every_build() {
    for (expected, body, equal) in [
        // 64-bit integers stay exact.
        ("18446744073709551615", "18446744073709551615", true),
        ("18446744073709551615", "18446744073709551614", false),
        ("-9223372036854775808", "-9223372036854775808", true),
        // Other numbers are an f64: exact to 15 significant digits.
        ("1.23456789012345", "1.23456789012345", true),
        ("0.1", "0.1", true),
        ("1.0000000000000001", "1", true),
        ("1.0000000000000001", "1.0000000000000001", false),
        ("18446744073709551617", "18446744073709551617", false),
    ] {
        assert_eq!(
            matches(expected, body).await,
            equal,
            "eq: {expected} on the body {body}"
        );
    }
}
