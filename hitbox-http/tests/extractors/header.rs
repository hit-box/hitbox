use bytes::Bytes;
use hitbox::predicate::{Predicate, PredicateResult};
use hitbox::{Extractor, ExtractorRejection};
use hitbox_http::extractors::NeutralExtractor;
use hitbox_http::extractors::header::{
    HeaderConfig, HeaderExtractor, NameSelector, ValueExtractor,
};
use hitbox_http::extractors::transform::Transform;
use hitbox_http::predicates::NeutralRequestPredicate;
use hitbox_http::predicates::request::HeaderPredicate;
use hitbox_http::predicates::request::header::Operation;
use hitbox_http::{BufferedBody, CacheableHttpRequest};
use http::{HeaderName, HeaderValue, Request};
use http_body_util::Empty;
use regex::bytes::Regex;

#[tokio::test]
async fn test_request_header_extractor_some() {
    let request = Request::builder()
        .header("x-test", "test-value")
        .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
        .unwrap();
    let request = CacheableHttpRequest::from_request(request);
    let extractor = NeutralExtractor::new().header("x-test");
    let parts = extractor.get(request).await.unwrap();
    let (_subject, cache_key) = parts.into_cache_key();
    let key_parts: Vec<_> = cache_key.parts().collect();
    let header_part = key_parts.iter().find(|p| p.key() == "x-test").unwrap();
    assert_eq!(header_part.value_str(), Some("test-value"));
}

/// The key parts of a request with the given headers, in order.
async fn parts_of(headers: &[(&str, &str)], config: HeaderConfig) -> Vec<(String, Option<String>)> {
    let mut builder = Request::builder();
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let request = builder
        .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
        .unwrap();
    let (_subject, key) = NeutralExtractor::new()
        .header(config)
        .get(CacheableHttpRequest::from_request(request))
        .await
        .unwrap()
        .into_cache_key();
    key.parts()
        .map(|part| (part.key().to_owned(), part.value_str().map(str::to_owned)))
        .collect()
}

fn part(name: &str, value: Option<&str>) -> (String, Option<String>) {
    (name.to_owned(), value.map(str::to_owned))
}

#[tokio::test]
async fn test_request_header_extractor_keys_every_value_of_a_repeated_header() {
    let config = || HeaderConfig::name(NameSelector::exact("x-format"));

    let both = parts_of(&[("x-format", "json"), ("x-format", "xml")], config()).await;
    assert_eq!(
        both,
        [
            part("x-format", Some("json")),
            part("x-format", Some("xml"))
        ]
    );

    // Keying only the first value would give these two requests one key
    let first_only = parts_of(&[("x-format", "json")], config()).await;
    assert_ne!(both, first_only);

    // The order of the request is kept
    let reversed = parts_of(&[("x-format", "xml"), ("x-format", "json")], config()).await;
    assert_eq!(
        reversed,
        [
            part("x-format", Some("xml")),
            part("x-format", Some("json"))
        ]
    );
}

#[tokio::test]
async fn test_request_header_extractor_absent_header_gives_a_part_without_a_value() {
    let parts = parts_of(
        &[("x-other", "1")],
        HeaderConfig::name(NameSelector::exact("x-format")),
    )
    .await;
    assert_eq!(parts, [part("x-format", None)]);
}

#[tokio::test]
async fn test_request_header_extractor_regex_and_transforms_apply_to_each_value() {
    let config = HeaderConfig::name(NameSelector::exact("x-version"))
        .value(ValueExtractor::Regex(Regex::new(r"(?i)v(\d+)").unwrap()))
        .transform(Transform::Uppercase);
    let parts = parts_of(&[("x-version", "v1"), ("x-version", "V2")], config).await;
    assert_eq!(
        parts,
        [part("x-version", Some("1")), part("x-version", Some("2"))]
    );
}

/// Asks the extractor for a key and returns the rejection.
async fn rejection_of(headers: &[(&str, &str)], config: HeaderConfig) -> ExtractorRejection {
    let mut builder = Request::builder();
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let request = builder
        .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
        .unwrap();
    let (_request, rejection) = NeutralExtractor::new()
        .header(config)
        .get(CacheableHttpRequest::from_request(request))
        .await
        .expect_err("a value the regex does not match has no key")
        .into_parts();
    rejection
}

#[tokio::test]
async fn test_request_header_extractor_regex_miss_rejects_the_key() {
    // A placeholder would give `beta` and `gamma` one key; in either order
    let exact = || {
        HeaderConfig::name(NameSelector::exact("x-version"))
            .value(ValueExtractor::Regex(Regex::new(r"^v(\d+)$").unwrap()))
    };
    for headers in [
        &[("x-version", "v1"), ("x-version", "beta")][..],
        &[("x-version", "beta"), ("x-version", "v1")][..],
        &[("x-version", "beta")][..],
    ] {
        let rejection = rejection_of(headers, exact()).await;
        assert_eq!(rejection.source(), "header");
        assert!(
            rejection.message().contains("x-version"),
            "{}",
            rejection.message()
        );
    }

    let prefix = HeaderConfig::name(NameSelector::starts(HeaderName::from_static("x-v")))
        .value(ValueExtractor::Regex(Regex::new(r"^v(\d+)$").unwrap()));
    let rejection = rejection_of(&[("x-v1", "v1"), ("x-v2", "beta")], prefix).await;
    assert!(
        rejection.message().contains("x-v2"),
        "{}",
        rejection.message()
    );
}

#[tokio::test]
async fn test_request_header_extractor_absent_header_is_not_a_regex_miss() {
    let config = HeaderConfig::name(NameSelector::exact("x-version"))
        .value(ValueExtractor::Regex(Regex::new(r"^v(\d+)$").unwrap()));
    let parts = parts_of(&[("x-other", "1")], config).await;
    assert_eq!(parts, [part("x-version", None)]);
}

#[tokio::test]
async fn test_request_header_regex_matches_the_bytes_the_predicate_matches() {
    // The predicate and the extractor read the same bytes: a UTF-8 pattern that
    // the predicate matches also captures, and different values stay apart
    let regex = r"^café-([0-9]+)$";
    let predicate = || {
        NeutralRequestPredicate::new()
            .header(Operation::regex("x-item".parse().unwrap(), regex).unwrap())
    };
    let config = || {
        HeaderConfig::name(NameSelector::exact("x-item"))
            .value(ValueExtractor::Regex(Regex::new(regex).unwrap()))
    };
    for (value, captured) in [("café-1", "1"), ("café-2", "2")] {
        let request = || {
            let request = Request::builder()
                .header("x-item", HeaderValue::from_bytes(value.as_bytes()).unwrap())
                .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
                .unwrap();
            CacheableHttpRequest::from_request(request)
        };
        let prediction = predicate().check(request()).await.unwrap();
        assert!(matches!(prediction, PredicateResult::Match(_)), "{value}");
        let (_subject, key) = NeutralExtractor::new()
            .header(config())
            .get(request())
            .await
            .unwrap()
            .into_cache_key();
        let parts: Vec<_> = key.parts().map(|p| (p.key(), p.value_str())).collect();
        assert_eq!(parts, [("x-item", Some(captured))], "{value}");
    }
}

#[tokio::test]
async fn test_request_header_extractor_prefix_keeps_the_order_of_repeated_values() {
    let parts = parts_of(
        &[
            ("x-custom-b", "2"),
            ("x-custom-a", "second"),
            ("x-custom-b", "1"),
            ("x-custom-a", "first"),
        ],
        HeaderConfig::name(NameSelector::starts(HeaderName::from_static("x-custom"))),
    )
    .await;
    assert_eq!(
        parts,
        [
            part("x-custom-a", Some("second")),
            part("x-custom-a", Some("first")),
            part("x-custom-b", Some("2")),
            part("x-custom-b", Some("1")),
        ]
    );
}

#[tokio::test]
async fn test_request_header_extractor_from_string() {
    let request = Request::builder()
        .header("x-api-key", "secret123")
        .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
        .unwrap();
    let request = CacheableHttpRequest::from_request(request);
    let extractor = NeutralExtractor::new().header(String::from("x-api-key"));
    let parts = extractor.get(request).await.unwrap();
    let (_subject, cache_key) = parts.into_cache_key();
    let key_parts: Vec<_> = cache_key.parts().collect();
    let header_part = key_parts.iter().find(|p| p.key() == "x-api-key").unwrap();
    assert_eq!(header_part.value_str(), Some("secret123"));
}

#[tokio::test]
async fn test_request_header_extractor_starts_with() {
    let request = Request::builder()
        .header("x-custom-one", "val1")
        .header("x-custom-two", "val2")
        .header("x-other", "val3")
        .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
        .unwrap();
    let request = CacheableHttpRequest::from_request(request);
    let prefix = NameSelector::starts(HeaderName::from_static("x-custom"));
    let extractor = NeutralExtractor::new().header(HeaderConfig::name(prefix));
    let parts = extractor.get(request).await.unwrap();
    let (_subject, cache_key) = parts.into_cache_key();
    let key_parts: Vec<_> = cache_key.parts().collect();
    // Should match x-custom-one and x-custom-two, but not x-other
    assert_eq!(key_parts.len(), 2);
    assert!(key_parts.iter().any(|p| p.key() == "x-custom-one"));
    assert!(key_parts.iter().any(|p| p.key() == "x-custom-two"));
}

#[tokio::test]
async fn test_request_header_extractor_with_regex_value() {
    let request = Request::builder()
        .header("accept", "application/json; version=3")
        .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
        .unwrap();
    let request = CacheableHttpRequest::from_request(request);
    let extractor = NeutralExtractor::new().header(
        HeaderConfig::name(NameSelector::exact("accept"))
            .value(ValueExtractor::Regex(Regex::new(r"version=(\d+)").unwrap())),
    );
    let parts = extractor.get(request).await.unwrap();
    let (_subject, cache_key) = parts.into_cache_key();
    let key_parts: Vec<_> = cache_key.parts().collect();
    let accept_part = key_parts.iter().find(|p| p.key() == "accept").unwrap();
    assert_eq!(accept_part.value_str(), Some("3"));
}

#[tokio::test]
async fn test_request_header_extractor_with_transform() {
    let request = Request::builder()
        .header("x-token", "AbCdEf")
        .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
        .unwrap();
    let request = CacheableHttpRequest::from_request(request);
    let extractor = NeutralExtractor::new()
        .header(HeaderConfig::name(NameSelector::exact("x-token")).transform(Transform::Lowercase));
    let parts = extractor.get(request).await.unwrap();
    let (_subject, cache_key) = parts.into_cache_key();
    let key_parts: Vec<_> = cache_key.parts().collect();
    let token_part = key_parts.iter().find(|p| p.key() == "x-token").unwrap();
    assert_eq!(token_part.value_str(), Some("abcdef"));
}

// --- Values with bytes outside ASCII (`obs-text`, RFC 9110 section 5.5) ---

async fn header_key<E>(value: Option<&'static [u8]>, config: E) -> Option<Vec<u8>>
where
    E: Into<HeaderConfig>,
{
    let mut request = Request::builder();
    if let Some(value) = value {
        request = request.header("x-tenant", HeaderValue::from_bytes(value).unwrap());
    }
    let request = request
        .body(BufferedBody::Passthrough(Empty::<Bytes>::new()))
        .unwrap();
    let request = CacheableHttpRequest::from_request(request);
    let extractor = NeutralExtractor::new().header(config);
    let parts = extractor.get(request).await.unwrap();
    let (_subject, cache_key) = parts.into_cache_key();
    cache_key
        .parts()
        .find(|p| p.key() == "x-tenant")
        .and_then(|p| p.value().map(<[u8]>::to_vec))
}

#[tokio::test]
async fn test_non_ascii_header_values_give_different_key_parts() {
    let first = header_key(Some("тенант-1".as_bytes()), "x-tenant").await;
    let second = header_key(Some("тенант-2".as_bytes()), "x-tenant").await;
    let absent = header_key(None, "x-tenant").await;

    assert_ne!(first, second);
    assert_ne!(first, absent);
    assert_eq!(absent, None);
}

#[tokio::test]
async fn test_non_ascii_header_value_keeps_its_bytes() {
    // 0xE9 is not UTF-8 on its own. The key part holds the byte as it is
    let value = header_key(Some(b"caf\xe9"), "x-tenant").await;
    assert_eq!(value.as_deref(), Some(&b"caf\xe9"[..]));

    // An ASCII value that looks like an escape of the same byte stays different
    let ascii = header_key(Some(b"caf%E9"), "x-tenant").await;
    assert_eq!(ascii.as_deref(), Some(&b"caf%E9"[..]));

    // The UTF-8 form of U+00E9 is a different value too
    let utf8 = header_key(Some("café".as_bytes()), "x-tenant").await;
    assert_ne!(utf8, value);
}

#[tokio::test]
async fn test_non_ascii_header_value_with_regex_and_transforms() {
    let config = HeaderConfig::new(
        NameSelector::Exact("x-tenant".to_owned()),
        // The regex matches bytes: `.` is a UTF-8 character, `(?-u:.)` any byte
        ValueExtractor::Regex(Regex::new(r"^id=((?-u:.)+)$").unwrap()),
        vec![Transform::Truncate(2)],
    );
    // A capture that is not UTF-8 is truncated by bytes
    let value = header_key(Some(b"id=\xff\xfe\xfd"), config).await;
    assert_eq!(value.as_deref(), Some(&b"\xff\xfe"[..]));
}
