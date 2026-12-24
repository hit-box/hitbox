use bytes::Bytes;
use hitbox::predicate::{Predicate, PredicateExt, PredicateResult};
use hitbox_http::predicates::NeutralRequestPredicate;
use hitbox_http::predicates::request::HeaderPredicate;
use hitbox_http::predicates::request::header::Operation;
use hitbox_http::{BufferedBody, CacheableHttpRequest};
use http::header::AUTHORIZATION;
use http::{HeaderName, HeaderValue, Request};
use http_body_util::Empty;
use regex::bytes::Regex;

/// A request with one header whose value is the given bytes.
fn request_with_header_bytes(name: &str, value: &[u8]) -> CacheableHttpRequest<Empty<Bytes>> {
    let request = Request::builder()
        .header(name, HeaderValue::from_bytes(value).unwrap())
        .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
        .unwrap();
    CacheableHttpRequest::from_request(request)
}

#[cfg(test)]
mod value_bytes_tests {
    use super::*;

    // Before the values were compared as bytes, `Contains` and `Regex` did not
    // match any value with a byte outside visible ASCII
    const DRAFT_UTF8: &[u8] = "draft – café".as_bytes();
    const DRAFT_LATIN1: &[u8] = b"draft caf\xE9";

    #[tokio::test]
    async fn test_contains_matches_a_value_outside_ascii() {
        for value in [DRAFT_UTF8, DRAFT_LATIN1] {
            let predicate = NeutralRequestPredicate::new()
                .header(Operation::contains("x-mode".parse().unwrap(), "draft"));
            let prediction = predicate
                .check(request_with_header_bytes("x-mode", value))
                .await
                .unwrap();
            assert!(matches!(prediction, PredicateResult::Match(_)));
        }
    }

    #[tokio::test]
    async fn test_contains_matches_text_outside_ascii() {
        let predicate = NeutralRequestPredicate::new()
            .header(Operation::contains("x-mode".parse().unwrap(), "café"));
        let prediction = predicate
            .check(request_with_header_bytes("x-mode", DRAFT_UTF8))
            .await
            .unwrap();
        assert!(matches!(prediction, PredicateResult::Match(_)));

        // The Latin-1 `é` is another byte: no match
        let predicate = NeutralRequestPredicate::new()
            .header(Operation::contains("x-mode".parse().unwrap(), "café"));
        let prediction = predicate
            .check(request_with_header_bytes("x-mode", DRAFT_LATIN1))
            .await
            .unwrap();
        assert!(matches!(prediction, PredicateResult::NoMatch(_)));
    }

    #[tokio::test]
    async fn test_regex_matches_a_value_outside_ascii() {
        for value in [DRAFT_UTF8, DRAFT_LATIN1] {
            let predicate = NeutralRequestPredicate::new()
                .header(Operation::regex("x-mode".parse().unwrap(), r"^draft\s").unwrap());
            let prediction = predicate
                .check(request_with_header_bytes("x-mode", value))
                .await
                .unwrap();
            assert!(matches!(prediction, PredicateResult::Match(_)));
        }
    }

    #[tokio::test]
    async fn test_not_still_declines_a_value_outside_ascii() {
        // "Do not cache drafts": a byte outside ASCII must not hide the word
        for value in [DRAFT_UTF8, DRAFT_LATIN1] {
            let predicate = NeutralRequestPredicate::new()
                .header(Operation::contains("x-mode".parse().unwrap(), "draft"))
                .not();
            let prediction = predicate
                .check(request_with_header_bytes("x-mode", value))
                .await
                .unwrap();
            assert!(matches!(prediction, PredicateResult::NoMatch(_)));
        }
    }
}

#[cfg(test)]
mod eq_tests {
    use super::*;

    #[tokio::test]
    async fn test_positive() {
        let request = Request::builder()
            .header("x-test", "test-value")
            .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
            .unwrap();
        let request = CacheableHttpRequest::from_request(request);
        let name: HeaderName = "x-test".to_string().parse().unwrap();
        let value: HeaderValue = "test-value".to_string().parse().unwrap();
        let predicate = NeutralRequestPredicate::new().header(Operation::Eq(name, value));
        let prediction = predicate.check(request).await.unwrap();
        assert!(matches!(prediction, PredicateResult::Match(_)));
    }

    #[tokio::test]
    async fn test_negative() {
        let request = Request::builder()
            .header("x-test", "test-value")
            .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
            .unwrap();
        let request = CacheableHttpRequest::from_request(request);
        let name: HeaderName = "x-test".to_string().parse().unwrap();
        let value: HeaderValue = "wrong-value".to_string().parse().unwrap();
        let predicate = NeutralRequestPredicate::new().header(Operation::Eq(name, value));
        let prediction = predicate.check(request).await.unwrap();
        assert!(matches!(prediction, PredicateResult::NoMatch(_)));
    }

    #[tokio::test]
    async fn test_name_not_found() {
        let request = Request::builder()
            .header("x-test", "test-value")
            .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
            .unwrap();
        let request = CacheableHttpRequest::from_request(request);
        let name: HeaderName = "wrong-name".to_string().parse().unwrap();
        let value: HeaderValue = "test-value".to_string().parse().unwrap();
        let predicate = NeutralRequestPredicate::new().header(Operation::Eq(name, value));
        let prediction = predicate.check(request).await.unwrap();
        assert!(matches!(prediction, PredicateResult::NoMatch(_)));
    }
}

#[cfg(test)]
mod exist_tests {
    use super::*;

    #[tokio::test]
    async fn test_positive() {
        let request = Request::builder()
            .header("x-test", "test-value")
            .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
            .unwrap();
        let request = CacheableHttpRequest::from_request(request);
        let name: HeaderName = "x-test".to_string().parse().unwrap();
        let predicate = NeutralRequestPredicate::new().header(Operation::Exist(name));
        let prediction = predicate.check(request).await.unwrap();
        assert!(matches!(prediction, PredicateResult::Match(_)));
    }

    #[tokio::test]
    async fn test_negative() {
        let request = Request::builder()
            .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
            .unwrap();
        let request = CacheableHttpRequest::from_request(request);
        let name: HeaderName = "x-test".to_string().parse().unwrap();
        let predicate = NeutralRequestPredicate::new().header(Operation::Exist(name));
        let prediction = predicate.check(request).await.unwrap();
        assert!(matches!(prediction, PredicateResult::NoMatch(_)));
    }
}

#[tokio::test]
async fn absent_matches_only_without_the_header() {
    let absent = || NeutralRequestPredicate::new().header(Operation::Absent(AUTHORIZATION));

    let result = absent()
        .check(request_with_header_bytes("x-test", b"1"))
        .await;
    assert!(matches!(result, Ok(PredicateResult::Match(_))));

    for value in [b"Bearer x".as_slice(), b""] {
        let request = request_with_header_bytes("authorization", value);
        let result = absent().check(request).await;
        assert!(
            matches!(result, Ok(PredicateResult::NoMatch(_))),
            "{value:?}"
        );
    }
}

#[cfg(test)]
mod in_tests {
    use super::*;

    #[tokio::test]
    async fn test_positive() {
        let request = Request::builder()
            .header("x-test", "test-value")
            .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
            .unwrap();
        let request = CacheableHttpRequest::from_request(request);
        let name: HeaderName = "x-test".to_string().parse().unwrap();
        let values = vec![
            "value-1".to_string().parse().unwrap(),
            "test-value".to_string().parse().unwrap(),
        ];
        let predicate = NeutralRequestPredicate::new().header(Operation::In(name, values));
        let prediction = predicate.check(request).await.unwrap();
        assert!(matches!(prediction, PredicateResult::Match(_)));
    }

    #[tokio::test]
    async fn test_negative() {
        let request = Request::builder()
            .header("x-test", "wrong-value")
            .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
            .unwrap();
        let request = CacheableHttpRequest::from_request(request);
        let name: HeaderName = "x-test".to_string().parse().unwrap();
        let values = vec![
            "value-1".to_string().parse().unwrap(),
            "test-value".to_string().parse().unwrap(),
        ];
        let predicate = NeutralRequestPredicate::new().header(Operation::In(name, values));
        let prediction = predicate.check(request).await.unwrap();
        assert!(matches!(prediction, PredicateResult::NoMatch(_)));
    }
}

#[cfg(test)]
mod contains_tests {
    use super::*;

    #[tokio::test]
    async fn test_positive() {
        let request = Request::builder()
            .header("content-type", "application/json; charset=utf-8")
            .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
            .unwrap();
        let request = CacheableHttpRequest::from_request(request);
        let predicate = NeutralRequestPredicate::new()
            .header(Operation::contains("content-type".parse().unwrap(), "json"));
        let prediction = predicate.check(request).await.unwrap();
        assert!(matches!(prediction, PredicateResult::Match(_)));
    }

    #[tokio::test]
    async fn test_negative() {
        let request = Request::builder()
            .header("content-type", "text/html")
            .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
            .unwrap();
        let request = CacheableHttpRequest::from_request(request);
        let predicate = NeutralRequestPredicate::new()
            .header(Operation::contains("content-type".parse().unwrap(), "json"));
        let prediction = predicate.check(request).await.unwrap();
        assert!(matches!(prediction, PredicateResult::NoMatch(_)));
    }
}

#[cfg(test)]
mod regex_tests {
    use super::*;

    #[tokio::test]
    async fn test_positive() {
        let request = Request::builder()
            .header("accept", "application/vnd.api+json; version=3")
            .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
            .unwrap();
        let request = CacheableHttpRequest::from_request(request);
        let predicate = NeutralRequestPredicate::new().header(Operation::Regex(
            "accept".parse().unwrap(),
            Regex::new(r"version=\d+").unwrap(),
        ));
        let prediction = predicate.check(request).await.unwrap();
        assert!(matches!(prediction, PredicateResult::Match(_)));
    }

    #[tokio::test]
    async fn test_negative() {
        let request = Request::builder()
            .header("accept", "text/html")
            .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
            .unwrap();
        let request = CacheableHttpRequest::from_request(request);
        let predicate = NeutralRequestPredicate::new().header(Operation::Regex(
            "accept".parse().unwrap(),
            Regex::new(r"version=\d+").unwrap(),
        ));
        let prediction = predicate.check(request).await.unwrap();
        assert!(matches!(prediction, PredicateResult::NoMatch(_)));
    }
}

#[cfg(test)]
mod constructor_and_from_tests {
    use super::*;

    fn request_with_header(name: &str, value: &str) -> CacheableHttpRequest<Empty<Bytes>> {
        let request = Request::builder()
            .header(name, value)
            .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
            .unwrap();
        CacheableHttpRequest::from_request(request)
    }

    #[tokio::test]
    async fn test_constructors() {
        // eq
        let predicate = NeutralRequestPredicate::new()
            .header(Operation::eq("x-test".parse().unwrap(), "test-value").unwrap());
        let prediction = predicate
            .check(request_with_header("x-test", "test-value"))
            .await
            .unwrap();
        assert!(matches!(prediction, PredicateResult::Match(_)));

        // exist
        let predicate =
            NeutralRequestPredicate::new().header(Operation::exist("x-test".parse().unwrap()));
        let prediction = predicate
            .check(request_with_header("x-test", "any"))
            .await
            .unwrap();
        assert!(matches!(prediction, PredicateResult::Match(_)));

        // any
        let predicate = NeutralRequestPredicate::new().header(Operation::any(
            "x-test".parse().unwrap(),
            vec!["val-a".parse().unwrap(), "val-b".parse().unwrap()],
        ));
        let prediction = predicate
            .check(request_with_header("x-test", "val-b"))
            .await
            .unwrap();
        assert!(matches!(prediction, PredicateResult::Match(_)));

        // regex
        let predicate = NeutralRequestPredicate::new()
            .header(Operation::regex("x-version".parse().unwrap(), r"v\d+\.\d+").unwrap());
        let prediction = predicate
            .check(request_with_header("x-version", "v2.1"))
            .await
            .unwrap();
        assert!(matches!(prediction, PredicateResult::Match(_)));
    }

    #[tokio::test]
    async fn test_from_conversions() {
        // From<HeaderName> (exist check)
        let name: HeaderName = "authorization".parse().unwrap();
        let predicate = NeutralRequestPredicate::new().header(Operation::from(name));
        let prediction = predicate
            .check(request_with_header("authorization", "Bearer xyz"))
            .await
            .unwrap();
        assert!(matches!(prediction, PredicateResult::Match(_)));

        // From<(HeaderName, HeaderValue)> (eq check)
        let name: HeaderName = "x-test".parse().unwrap();
        let value: HeaderValue = "exact-value".parse().unwrap();
        let predicate = NeutralRequestPredicate::new().header(Operation::from((name, value)));
        let prediction = predicate
            .check(request_with_header("x-test", "exact-value"))
            .await
            .unwrap();
        assert!(matches!(prediction, PredicateResult::Match(_)));
    }
}
